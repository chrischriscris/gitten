//! The diff view.
//!
//! Everything is flattened to a uniform row list up front — file headers, hunk
//! headers and lines all the same height — so the whole thing virtualizes
//! through one `uniform_list` regardless of how large the diff is.
//!
//! Word-level spans come from `gitten_core::intraline` and syntax tokens from
//! whichever `Highlighter` the host routed the file to, both computed once at
//! load. Nothing here re-diffs, re-lexes or re-merges during render or scroll.
//!
//! A row is one `StyledText`, not a box per span. Syntax highlighting puts about
//! five tokens on an average line and intraline diffing adds more; as separate
//! elements that is ten boxes a row to lay out and shape, where a run list is
//! one shaped line with colours applied to byte ranges.
//!
//! Rows themselves come from a [`Rows`] implementation chosen per file, so the
//! presentation of a `.md` or a `.png` is a new implementation rather than
//! another arm of a match in here. [`TextRows`] is the built-in one, and it
//! claims every path, which is what makes it the fallback.
//!
//! # Layouts
//!
//! A named set of those implementations is a [`Layout`], and `s` cycles them
//! live. Unified and side-by-side are two entries in a registry, not two
//! branches: the second one is `SplitRows` claiming every path in place of
//! `TextRows`, and nothing in here knows which of them is loaded.
//!
//! Switching rebuilds the rows, which means running `prepare` again — the parsed
//! diff is kept for exactly that. It is not free on a 700k-line diff and it is
//! not on the render path either; see [`Diff::cycle_layout`] for the trade and
//! what the alternative would cost.
//!
//! # Wrapping
//!
//! A line too wide for the window is drawn on several rows rather than on one
//! tall one, because `uniform_list` needs them all the same height. So there are
//! two row counts in here: [`Rows::len`] counts lines and [`Rows::rows`] counts
//! what is drawn, and the order table carries which of a line's rows an entry is.
//!
//! The budget is this view's own measured width — see [`Diff::probe`] — so it
//! changes on a resize, and [`Diff::reflow`] is what re-expands the rows when it
//! crosses a character boundary. That runs stages 4c and 5 of the pipeline and
//! nothing above them: no clip, no intraline, no syntax. Where a line breaks is
//! `gitten_core::wrap`, which is a registry on `Host` and has `w` and a title-bar
//! control like everything else that is one.
//!
//! # Scrolling sideways
//!
//! With wrapping off a line wider than the window is reached by scrolling, and
//! the line numbers, the sign column and whatever else a presentation drew in
//! front of its text **stay where they are** while the text moves under them.
//! That is what the terminal does with `Pen::scroll`, and it is the same thing
//! here: a row is always exactly as wide as the viewport, the furniture is drawn
//! first, and the text goes in a [`scrolled`] window that clips it.
//!
//! Which is why the offset is this view's — [`Pan`] — and not `uniform_list`'s.
//! The list scrolls a *row*, and a row is the gutter and the text together;
//! nothing outside it can hold one of them still. What the list keeps is the
//! vertical axis, which is the one that has to virtualize.

use super::{
    accept_deferred_scroll, horizontal_scrollbar, track_marks, vertical_scrollbar,
    DeferredScrollbar, PendingScroll,
};
use crate::chrome::gap_l;
pub(crate) use crate::chrome::ROW_BAR;
use gitten_core::font::Font;
use gitten_core::host::Host;
use gitten_core::list::Armed;
use gitten_core::prepared::{prepare, Prepared};
use gitten_core::rows::{expand, Ordered, Present, RowRef};
use gitten_core::runs::{self, surfaces, Run};
use gitten_core::select::{self, Caret, RowId, Selected, Selection, Text as _};
use gitten_core::syntax::Token;
use gitten_core::theme::{Rgb, Surface, Theme};
use gitten_core::view::Viewport;
use gitten_core::wrap::{Wrap, Wrapped};
use gitten_core::{FileDiff, LineKind, Span};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::scroll::ScrollbarHandle;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

pub(crate) const ROW_H: f32 = 22.0;
/// One line-number column, including the air after the digits.
///
/// 56 and not 52 because the digits are right-aligned now and the air is part of
/// the column: 48 pixels of digits is six of them in the shipped face, which is
/// a million-line file, and 8 pixels of gap is what stops a number touching the
/// next column.
const GUTTER_W: f32 = 56.0;
/// The air between the last digit of a gutter and whatever is next to it.
const GUTTER_PAD: f32 = 8.0;
/// The `+`/`-` column.
pub(crate) const SIGN_W: f32 = 16.0;
/// The page padding, at each edge.
pub(crate) const PAD: f32 = 16.0;

/// Everything a text row draws besides its text: the padding at both edges, the
/// two line-number gutters and the sign column. What the wrap budget is measured
/// against — see [`columns`].
pub(crate) const TEXT_CHROME: f32 = 2.0 * PAD + 2.0 * GUTTER_W + SIGN_W;

/// Where a hunk header's text starts: the same x as a code line's text, so the
/// `@@` sits over the code it addresses rather than under the line numbers.
/// `TEXT_CHROME` less the right-hand padding, which is what a line has in front
/// of its first character.
pub(crate) const HUNK_INDENT: f32 = TEXT_CHROME - PAD;

/// Narrowest wrap budget worth having. A window dragged narrower than its own
/// gutters would otherwise ask for one character a row, which is a diff turned
/// into a column of letters; overflowing is the better failure.
pub(crate) const MIN_WRAP_COLS: usize = 8;

/// How many characters fit in `width` pixels once `chrome` is taken out, in the
/// host's face at `size` pixels.
///
/// From `font.advance` rather than a measured glyph, which is what that field is
/// for and is exact in a monospaced face. In a proportional one it is an average,
/// so a row may come out a little short or a little over — the same
/// approximation [`Rows::overflow`] and the Markdown table padding already make,
/// and the reason `Font::monospaced` exists to be asked.
pub(crate) fn columns(width: f32, chrome: f32, size: f32, host: &Host) -> usize {
    let advance = size * host.font.advance;
    if advance <= 0.0 || !width.is_finite() {
        return MIN_WRAP_COLS;
    }
    (((width - chrome) / advance).floor().max(0.0) as usize).max(MIN_WRAP_COLS)
}

/// How wide a row may get before it is clipped — a rendering budget, which is
/// why it is the frontend that owns the number and `core` that applies it. Text
/// layout is linear in length and a 9.6-million-character line was measured in
/// the wild; nobody reads past column 2000 either way.
const MAX_LINE_CHARS: usize = 2000;

/// The expensive client-independent half of building diff rows. Exposed to the
/// shell so repository refresh can run clipping, intraline and syntax work on
/// its background load task before GPUI applies the result.
pub(crate) fn prepare_files(files: &[FileDiff], host: &Host) -> Prepared {
    prepare(files, &host.syntax, MAX_LINE_CHARS)
}

/// Where a click landed inside a row — see [`Rows::hit`].
///
/// `core`'s, since the terminal asks its presentations the same question in
/// cells and got the same answer back.
pub use gitten_core::select::Hit;

/// Which byte of `text` a click `x` pixels into it landed on.
///
/// Characters, not bytes and not graphemes, and from `font.advance` rather than a
/// measured glyph: exactly the approximation `columns` and [`Rows::overflow`]
/// already make, and exact in a monospaced face. In a proportional one a caret
/// drifts along a long line, which is the price of not shaping the text twice —
/// and `Font::monospaced` exists to be asked when that matters.
///
/// **Rounds rather than truncates.** A click on the right half of a character
/// puts the caret after it, which is what every text field does and what makes a
/// drag include the character it started on.
pub(crate) fn column_at(text: &str, x: f32, size: f32, host: &Host) -> usize {
    let advance = size * host.font.advance;
    if advance <= 0.0 || !x.is_finite() {
        return 0;
    }
    let col = (x / advance).round().max(0.0) as usize;
    text.char_indices()
        .nth(col)
        .map(|(i, _)| i)
        .unwrap_or(text.len())
}

// ------------------------------------------------------------------ the seam

/// Everything a presentation needs to know about one row's relationship to
/// the keyboard, beyond what the row itself holds.
///
/// One argument and not three bools because this trait is a documented seam —
/// `docs/extending.md` — and a presentation after the next must not change the
/// signature twice.
#[derive(Clone, Copy, Default)]
pub struct RowState {
    /// The keyboard's row.
    pub current: bool,
    /// Whether this pane holds the keyboard at all: [`row_bar`] picks the
    /// cursor bar's ink by it — accent while the pane holds the keyboard,
    /// faint where the selection is remembered and the keyboard is not.
    pub focused: bool,
    /// An armed destructive question stands over this row's hunk: the gutter
    /// and the sign read it, and tint toward `chrome.error`, so the line a
    /// second press would destroy is named by its own colour and not only by
    /// the band above it.
    pub armed: bool,
    /// The row is inside the hunk the keyboard is on — its header, its lines
    /// and the rows a wrapped line spilled onto. The extent a hunk verb acts
    /// on: the gutter's hairline marks it, row by row, so a hunk that starts
    /// above the viewport is still shown. Computed against the hunk's span
    /// once per frame; a row reads it as two integer compares — see
    /// [`HunkExtent`].
    pub in_hunk: bool,
}

/// Turns one file's diff into rows, and draws them.
///
/// Row height is fixed for the whole list because `uniform_list` is what makes a
/// 700k-row diff scroll at all, so an implementation may draw anything it likes
/// within [`ROW_H`] but cannot ask for more. A presentation that genuinely needs
/// variable height — a rendered Markdown preview, an image diff — is a different
/// plug point: its own view in its own pane, not a row in this list.
///
/// # Rows, and the rows a row is drawn on
///
/// A wrapped line is *n rows of [`ROW_H`]*, never one tall one, for exactly that
/// reason. So there are two indices in here and they are not the same thing:
/// [`Rows::len`] and [`Rows::build`] count **logical** rows — a line, a hunk
/// header, a file header — and `render`/`width` are additionally handed which
/// **visual** row of that logical one they are drawing. `seg` is 0 for
/// everything that fits, which is nearly everything.
///
// A presentation is empty when it has no logical rows; `len() == 0` is the
// only meaning `is_empty` would have, so the seam does not add one.
#[allow(clippy::len_without_is_empty)]
pub trait Rows {
    /// Whether this implementation wants the file. The built-in claims
    /// everything; the last registered claimant wins, so a specialist can take
    /// `.md` without the generalist having to know it exists.
    fn claims(&self, path: &str) -> bool;

    /// How many rows this implementation currently holds. The list uses it to
    /// address the rows `build` is about to append.
    fn len(&self) -> usize;

    /// Appends the rows for `file`, which arrives clipped, intraline-diffed and
    /// highlighted — see `gitten_core::prepared`. An implementation draws; it does
    /// not redo any of that.
    fn build(&mut self, file: gitten_core::prepared::File);

    /// Whether logical row `index` is a file header — the `path +n -m` band
    /// [`file_header`] draws.
    ///
    /// Asked so the list can leave it out: a diff of exactly one file is named by
    /// the pane header above it, and a second copy of the name two rows down is
    /// furniture. With two files or more the band is the separator and stays.
    /// The row itself is still built and still addressable — only the order
    /// table skips it — so nothing an implementation indexes by row moves.
    /// Defaults to `false`, which is "keep everything" for a presentation that
    /// draws no such row.
    fn is_file_header(&self, _index: usize) -> bool {
        false
    }

    /// How many visual rows logical row `index` occupies at the current wrap.
    /// More than one only when its text wraps.
    fn rows(&self, _index: usize) -> usize {
        1
    }

    /// A new width, in pixels, for everything this presentation draws.
    ///
    /// Returns whether its row expansion changed, which is what tells the list
    /// whether to rebuild its order table — so a resize that does not cross a
    /// character boundary costs a float comparison and nothing else. The
    /// implementation owns the conversion from pixels to columns because it owns
    /// what it draws around the text: see [`columns`] and [`TEXT_CHROME`].
    fn reflow(&mut self, _width: f32, _host: &Host, _wrap: &dyn Wrap) -> bool {
        false
    }

    /// The rule a two-column presentation draws, as an x within the row —
    /// `None` for anything single-column, which is most of them. `Diff` asks
    /// it for the drag probe's hit test and the cursor strip, so the answer
    /// must be where the rule is *drawn*, floors and all.
    fn divider(&self) -> Option<f32> {
        None
    }

    /// Re-aims the rule at a fraction of the row's drawable width. A
    /// presentation with no rule ignores it; one with a rule clamps and
    /// remembers it. Implementations come and go — `arrange` rebuilds them —
    /// so `Diff` keeps the fraction and hands it to each fresh set.
    fn set_divider(&mut self, _fraction: f32) {}

    /// Draws one visual row. `sel` is the part of it the mouse has selected, in
    /// the row's own byte coordinates — `None` for the overwhelming majority of
    /// rows on the overwhelming majority of frames. `state` is the row's
    /// relationship to the keyboard: whether it is the row the keyboard is on,
    /// drawn as a background bar so navigation has a visible cursor — see
    /// [`gitten_core::view::Viewport`] — whether the pane holding it holds the
    /// keyboard, and whether an armed question stands over it.
    ///
    /// `shift` is how many pixels of text a horizontal scroll has pulled off the
    /// left edge. A row is as wide as the viewport whatever it holds, so an
    /// implementation draws its furniture at the left as usual and puts its text
    /// in a [`scrolled`] window: the numbers stay put, the text moves. Ignoring
    /// it draws a presentation that simply does not scroll sideways, which is the
    /// right answer for one whose rows always fit.
    fn render(
        &self,
        index: usize,
        seg: usize,
        host: &Host,
        sel: Option<Selected>,
        state: RowState,
        shift: f32,
    ) -> AnyElement;

    /// Whether logical row `index` is a file header. What `]` and `[` jump
    /// between; the default is no, because only an implementation knows what it
    /// drew as one.
    fn is_header(&self, _index: usize) -> bool {
        false
    }

    /// Which diff hunk logical row `index` belongs to: `(path, hunk)`, where
    /// `hunk` indexes that file's hunks in the loaded diff. The keyboard's
    /// address for hunk-level staging — what space, u and D act on.
    ///
    /// On the trait rather than computed outside because a hunk's row shape
    /// is the implementation's own: split pairs a removal with the addition
    /// that replaced it onto one row, so the same hunk spans a different
    /// number of rows in each presentation. The default is none, which is
    /// what makes "the keyboard is not on a hunk" the honest answer from
    /// anything that draws no hunks — a rendered document, a graph.
    fn hunk_at(&self, _index: usize) -> Option<(&str, usize)> {
        None
    }

    /// The logical rows the hunk under logical row `index` spans — its header
    /// row through its last line, the same address [`Rows::hunk_at`] names but
    /// as a range: what the extent mark and the armed tint are computed
    /// against, once per frame, so a row reads its membership as integer
    /// compares against a precomputed key and never a search apiece. The
    /// default is none, which is what makes "no hunk, no extent" the honest
    /// answer from anything that draws no hunks — a rendered document, a graph.
    fn hunk_span(&self, _index: usize) -> Option<(u32, u32)> {
        None
    }

    /// Width of a visual row in characters. What the widest-row search ranks
    /// rows by, and therefore which row [`Rows::overflow`] is asked about.
    fn width(&self, index: usize, seg: usize) -> usize;

    /// How far the text of one visual row reaches past the right edge of a
    /// `width`-pixel window, in pixels: what bounds the horizontal scroll.
    ///
    /// The presentation answers because only it knows what it drew in front of
    /// the text, how large the text is drawn and — in a two-column layout — which
    /// window the text is even in. Zero when the row fits, which is every row of
    /// a wrapped diff, and the default: a presentation that never overflows never
    /// scrolls sideways and needs no code for it.
    fn overflow(&self, _index: usize, _seg: usize, _width: f32, _host: &Host) -> f32 {
        0.0
    }

    /// Which text a click `x` pixels into this row landed in, and which byte of
    /// it.
    ///
    /// The frontend half of a selection, and the only half that needs pixels:
    /// where the text starts depends on the gutters, the bars and the indents
    /// this presentation drew in front of it, and how wide a character is depends
    /// on the face and — in a rendered document — on the row. Nobody outside an
    /// implementation can know either, which is why this is on the trait rather
    /// than a division in the view.
    ///
    /// `x` is from the left edge of the *window*, and `shift` is how far the text
    /// has been scrolled sideways under the furniture — so the arithmetic is the
    /// terminal's, `(x - chrome).max(0) + shift`, and a click on a line number
    /// lands on the first character there is to see rather than on one scrolled
    /// out of the window.
    ///
    /// The offset is into the **logical** row's text, not the visual row's, so a
    /// caret on the third row of a wrapped line is the same kind of thing as one
    /// on an unwrapped line — see [`gitten_core::select`]. `None` means the row
    /// takes no part in a selection, and defaults to it: an extension's
    /// presentation compiles unchanged and is simply not selectable until it says
    /// where its text is.
    fn hit(&self, _index: usize, _seg: usize, _x: f32, _host: &Host, _shift: f32) -> Option<Hit> {
        None
    }

    /// The text of one of this row's parts: what a selection over it copies.
    ///
    /// `None` for a part that is not there — the empty side of a two-column row,
    /// a row that draws no text — and a copy *skips* those rather than pasting a
    /// blank line for them. The line coordinates are the ones [`Rows::hit`]
    /// returns offsets into.
    fn selectable(&self, _index: usize, _part: u16) -> Option<&str> {
        None
    }

    /// Whatever this implementation wants to say on the stats overlay.
    fn report(&self) -> String {
        String::new()
    }
}

// ---------------------------------------------------------------- the layouts

/// A named set of [`Rows`] implementations: one way of presenting a whole diff.
///
/// `build` is a closure rather than a `Vec` because a layout has to be
/// *rebuildable*. Switching re-runs the pipeline and hands each implementation
/// its files again, and a `Vec` that has already been consumed cannot be handed
/// anything. It takes the `Host` because a presentation is entitled to depend on
/// the font — `MarkdownRows` derives its whole heading scale from it.
pub struct Layout {
    pub name: &'static str,
    #[allow(clippy::type_complexity)]
    pub build: Box<dyn Fn(&Host) -> Vec<Box<dyn Rows>>>,
}

/// Every presentation the diff view can be in, in the order `s` cycles them.
///
/// This registry and the one inside it are both here rather than on `Host` for
/// the same structural reason: a `Rows` implementation returns an `AnyElement`,
/// `Host` lives in `core`, and `core` never knows a UI exists. What *is* on
/// `Host` is `layout` — the name of the one to open in, which is data and
/// therefore configurable.
pub struct Layouts(Vec<Layout>);

impl Default for Layouts {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Layouts {
    /// The two shipped presentations. Both go through `register`, so the shipped
    /// configuration uses the seam rather than going around it.
    pub fn builtin() -> Self {
        let mut l = Self(Vec::new());
        l.register("unified", |host| {
            vec![
                Box::new(TextRows::default()),
                // The Markdown metrics come from the host's font: it decides
                // whether tables can be padded into a grid, and the heading
                // scale is relative to the body size rather than a set of pixel
                // constants.
                Box::new(super::markdown::MarkdownRows::new(
                    super::markdown::Metrics::for_font(&host.font),
                    &["md", "markdown", "mdx"],
                )),
            ]
        });
        // No Markdown specialist here on purpose: a rendered document in a
        // 44-character column is worse than its source, and the two-column
        // presentation is already the answer to "show me both versions".
        l.register("split", |_| {
            vec![Box::new(super::split::SplitRows::default())]
        });
        l
    }

    /// Adds a presentation, replacing any already registered under the same
    /// name — so `unified` can be corrected rather than only added to.
    pub fn register(
        &mut self,
        name: &'static str,
        build: impl Fn(&Host) -> Vec<Box<dyn Rows>> + 'static,
    ) {
        let layout = Layout {
            name,
            build: Box::new(build),
        };
        match self.0.iter().position(|l| l.name == name) {
            Some(i) => self.0[i] = layout,
            None => self.0.push(layout),
        }
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.0.iter().map(|l| l.name).collect()
    }

    pub fn position(&self, name: &str) -> Option<usize> {
        self.0.iter().position(|l| l.name == name)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

// The order table's row reference, the table itself and the pass that builds
// it are `gitten_core::rows`': 8 bytes a row, `logical()` for what survives a
// reflow, and the `widest`/`anchor`/`headers` a walk of it computes. What is
// this client's is the `Rows` trait — `expand` only needs the half of it that
// is not drawing, which is what this impl hands the shared pass.

/// [`Present`] for the trait object, so [`gitten_core::rows::expand`] walks
/// this client's renderers directly. Everything the order table's walk asks —
/// claims, row counts, widths, where the file headers are — is a method
/// `Rows` already has; the rest of `Present` is UI-free answers this trait
/// does not keep (its `hunk_at` speaks in paths, not `files` indices, and the
/// default file list is none).
impl Present for dyn Rows {
    fn claims(&self, path: &str) -> bool {
        Rows::claims(self, path)
    }
    fn len(&self) -> usize {
        Rows::len(self)
    }
    fn build(&mut self, file: gitten_core::prepared::File) {
        Rows::build(self, file)
    }
    fn rows(&self, index: usize) -> usize {
        Rows::rows(self, index)
    }
    fn width(&self, index: usize, seg: usize) -> usize {
        Rows::width(self, index, seg)
    }
    fn is_header(&self, index: usize) -> bool {
        Rows::is_header(self, index)
    }
}

/// This wheel event's delta with the gesture's axis lock applied: what is left on
/// the x axis is the text's to move, and what is left on the y axis is the list's.
///
/// Two rules, and both are what a browser does.
///
/// **A gesture has one axis for its whole life.** `OngoingScroll` is `gpui`'s own
/// lock — the same one `div` uses for a scroll container — and it holds the axis
/// a flick started on until the fingers lift or the deltas turn hard the other
/// way. Without it a diagonal trackpad swipe is horizontal on some of its events
/// and vertical on others, which is the drift that reads as the text sliding at
/// an angle. Deciding per event instead is a coin flip fifty times a second.
///
/// **`shift` means "this one is horizontal"**, and it is applied *before* the
/// lock rather than after: the delta is on the vertical axis, so a lock that saw
/// it first would call the gesture vertical and hand it to the list. Only when
/// the platform has not already done the swap itself, which macOS does for some
/// mice.
pub(crate) fn locked(
    mut delta: Point<Pixels>,
    shift: bool,
    ongoing: &mut OngoingScroll,
    phase: TouchPhase,
) -> Point<Pixels> {
    if shift && delta.x.is_zero() {
        delta = point(delta.y, px(0.));
    }
    ongoing.filter(&mut delta, phase);
    delta
}

/// How far the text has been scrolled sideways, in pixels, and how far it may go.
///
/// The window's `Pen::scroll`. A handle rather than a field on the view because
/// two things write it from outside `render`: a wheel event, which arrives with
/// no `&mut Diff` in reach of the closure that draws a row, and the scrollbar
/// thumb, which is dragged during paint. One `Cell`, copied in and out — the
/// shape `UniformListScrollHandle` already has for the axis it owns.
///
/// `at` is clamped on the way in, so every reader — the rows, the hit test, the
/// scrollbar — sees a value that exists without having to ask.
#[derive(Clone, Default)]
pub struct Pan(Rc<Cell<Panned>>);

#[derive(Clone, Copy, Default)]
struct Panned {
    at: f32,
    max: f32,
    /// The box the rows are drawn in, so the scrollbar knows where to put itself
    /// and how long the thumb is. Written per frame from the list's own bounds,
    /// which is the only element here that has any.
    viewport: Bounds<Pixels>,
}

impl Pan {
    /// Pixels of text off the left edge of the window.
    pub fn at(&self) -> f32 {
        self.0.get().at
    }

    /// Scrolls to an absolute offset. Returns whether it moved, which is what
    /// decides a redraw: a trackpad delivers events long after the text has
    /// stopped being able to move.
    pub fn set(&self, at: f32) -> bool {
        let mut s = self.0.get();
        let at = at.clamp(0.0, s.max);
        if at == s.at {
            return false;
        }
        s.at = at;
        self.0.set(s);
        true
    }

    pub fn by(&self, dx: f32) -> bool {
        self.set(self.0.get().at + dx)
    }

    /// A new bound, and a re-clamp with it: turning wrapping on, or dragging the
    /// window wider, leaves the text scrolled to somewhere that is no longer
    /// there.
    pub fn set_max(&self, max: f32) {
        let mut s = self.0.get();
        s.max = max.max(0.0);
        s.at = s.at.clamp(0.0, s.max);
        self.0.set(s);
    }

    fn set_viewport(&self, viewport: Bounds<Pixels>) {
        let mut s = self.0.get();
        s.viewport = viewport;
        self.0.set(s);
    }
}

/// What the horizontal scrollbar reads and what its thumb writes. The offset is
/// negative in `gpui`'s convention — content pulled left of its origin — and
/// positive in ours, which is the whole of the conversion.
impl ScrollbarHandle for Pan {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.get().viewport
    }

    fn offset(&self) -> Point<Pixels> {
        point(px(-self.0.get().at), px(0.))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.set(-f32::from(offset.x));
    }

    fn content_size(&self) -> Size<Pixels> {
        let s = self.0.get();
        size(s.viewport.size.width + px(s.max), s.viewport.size.height)
    }
}

/// What the pane header says about the file the keyboard is in: its path, the
/// change counts its own header row printed, and which hunk of it holds the
/// cursor — the mock's `5 internal/extension/host.go   +18 −6   hunk 1/3`.
///
/// One shape rather than three arguments because the header redraws whole every
/// frame and wants one question answered. The counts are the loaded diff's own,
/// computed by [`prepare`](gitten_core::prepared::prepare) out of `LineKind`
/// before anything here ran — which is also why they can never disagree with
/// what the file's drawn header shows: there is one copy of the numbers, and
/// both places read it.
///
/// `PartialEq`, because the shell memoises the header's spelled-out strings
/// against the last summary it drew: equal means nothing to re-spell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSummary {
    /// As the loaded diff spells it — the same string hunk staging resolves
    /// by, so a header that copies it acts on exactly what it names.
    pub path: String,
    pub adds: u64,
    pub dels: u64,
    /// 1-based index of the hunk under the keyboard, within its file.
    /// `0` when the file has no hunks.
    pub hunk: usize,
    pub hunks: usize,
}

/// A hunk-header control: the hunk's 1-based number and the app to act on.
/// Named so the field's type reads as a contract rather than a nested
/// generic, and so the workspace and the view share one spelling.
pub(crate) type HunkAction = Rc<dyn Fn(usize, &mut App)>;

pub struct Diff {
    /// Optional hunk-header control, supplied by the containing workspace.
    pub(crate) hunk_action: Option<HunkAction>,
    pub(crate) hunk_action_label: &'static str,
    /// The parsed diff, kept so a layout change can rebuild the rows.
    ///
    /// This is the memory cost of a live toggle, and it is a real one: on the
    /// 714k-line fixture it is a second copy of every line. The alternatives are
    /// worse — cloning the *prepared* diff pays the same memory plus the clone at
    /// load, whether or not anybody ever presses the key, and re-acquiring means
    /// the view needs a repository, which it does not have and should not.
    files: Rc<Vec<FileDiff>>,
    /// The expensive half, run once per diff and kept: clip, intraline and
    /// syntax behind an `Rc`, so a layout toggle pays [`arrange`] — renderer
    /// selection, the order table, one clone per drawn file — and not the two
    /// passes over every line. Rebuilt only where the diff itself changes:
    /// [`Diff::swap`] and [`Diff::replace_prepared`].
    prepared: Rc<Prepared>,
    layouts: Rc<Layouts>,
    current: usize,
    /// Which entry of `host.wrap` is in use.
    ///
    /// The view's own pick, not the host's, for the same reason `current` is:
    /// `Host` is rebuilt from defaults on every save of the config file, so a
    /// field on it would be reset by an unrelated edit. What the file says is
    /// what this *opens* on — see [`Diff::with_layouts`].
    wrap: usize,
    /// The width and wrap the rows were last expanded for. A resize that does
    /// not cross a character boundary compares equal here and stops.
    applied: (f32, &'static str),
    /// The side-by-side rule's stand as a fraction of the row — remembered
    /// here rather than on the renderer, because `arrange` hands the rows to
    /// a *new* `SplitRows` on every layout cycle, file reload and fresh diff,
    /// and a preference that died with the old one would snap the rule back
    /// to the middle. Pushed into each fresh set.
    divider: f32,
    /// The font the row tables were built against, seeded at construction with
    /// the host the renderers were arranged against — the first settled frame
    /// therefore has nothing to rebuild. `Font` is plain data deriving PartialEq,
    /// so a value comparison is the fingerprint; a mismatch means the metrics
    /// the renderers were built with no longer describe what will be drawn.
    font_applied: Option<Font>,
    /// The view's own width in pixels, written during paint by the probe in
    /// [`Diff::render`] and read on the frame after. There is no way to know it
    /// earlier: a view is handed its box by whatever assembled it, and this one
    /// does not assume it owns the window.
    measured: Rc<Cell<f32>>,
    /// Mutable because a resize reflows in place. `RefCell` and not `Rc::get_mut`
    /// because the render closure holds a clone for as long as the element tree
    /// does; one borrow per *batch* of rows, not per row.
    renderers: Rc<RefCell<Vec<Box<dyn Rows>>>>,
    order: Rc<Vec<RowRef>>,
    /// Where each hunk starts, as a fraction of the row order — the diff
    /// scrollbar's ticks. Computed beside the order table it indexes and
    /// rebuilt exactly where the order is: load, reflow, a layout swap and a
    /// reload. See [`hunk_marks`].
    marks: Rc<Vec<f32>>,
    /// What the mouse has selected, or nothing.
    ///
    /// The model is `gitten_core::select` and this is the only state the window
    /// keeps: a caret is a logical row and a byte, so it survives a reflow, and
    /// the render path turns it into a byte range per visible row in two
    /// comparisons. Cleared by a layout change and by a new diff, because the
    /// rows it was anchored to are then somebody else's.
    sel: Option<Selection>,
    /// True between mouse-down and mouse-up, so a move extends the selection
    /// rather than doing nothing at all.
    dragging: bool,
    /// Index into `order` of the widest visual row: the one row the horizontal
    /// bound is taken from, because it is the one there is furthest to scroll to.
    widest: usize,
    /// The logical row an armed hunk-discard was aimed at, if a question is
    /// standing. Any move of the keyboard, wheel or refresh of the diff
    /// clears it — see [`Diff::confirm_or_arm_discard_hunk`] — so a press
    /// can never spend an arm on a hunk it was not asked about.
    armed_hunk: Armed<(u16, u32)>,
    /// Whether this pane holds the keyboard, as the shell last told it. A
    /// row's cursor bar is accent only when its pane is focused, and the view
    /// cannot ask the shell during render — so the shell writes it here when
    /// focus moves, and render reads a flag.
    focused: bool,
    /// Where every file header is, in visual rows — what `]` and `[` jump
    /// between. Collected by [`gitten_core::rows::expand`] while it builds the
    /// order table, so it costs one branch per row at rebuild and nothing per
    /// frame.
    headers: Rc<Vec<usize>>,
    scroll: UniformListScrollHandle,
    /// The horizontal axis, which is this view's and not the list's — see the
    /// module note. Bounded from `widest` on every reflow.
    pan: Pan,
    /// The cursor, the top row and the height, and nothing else about them. The
    /// keyboard's position in this diff, from [`gitten_core::view::Viewport`] —
    /// the same model the terminal holds, so a key means the same thing in both.
    ///
    /// Behind a shared cell because the render closure reads it per batch, which
    /// is also why it is not folded into [`Diff::top`]: that one is written *by*
    /// the list, this one is what moves the list.
    view: Rc<Cell<Viewport>>,
    /// The vertical offset this view last wrote. A scrollbar thumb writes the
    /// same offset without coming through here, and that mismatch — not the
    /// position itself — is what [`Diff::reconcile`] treats as "the list moved".
    synced: Rc<Cell<f32>>,
    /// A strict row waiting for prepaint, plus exact wheel pixels meanwhile.
    pending_scroll: PendingScroll,
    pub rendered: Rc<Cell<usize>>,
    /// Rows that exist, live: wrapping changes it on every resize, so an
    /// overlay reading a number taken at load would be describing the diff as it
    /// was one window ago.
    pub total: Rc<Cell<usize>>,
    /// What wrapping is currently doing, for the overlay. Written on reflow.
    pub note: Rc<RefCell<SharedString>>,
    /// First visible row, written on every batch the list asks for. Read by the
    /// session so a restart can put you back on it — see `session.rs`.
    pub top: Rc<Cell<usize>>,
    pub load: String,
}

impl Diff {
    /// Rows that exist right now. The overlay reads [`Diff::total`] through a
    /// cell instead, because wrapping moves this on every resize and nothing
    /// pushes a new number at it; this is for the tests and for anything that
    /// asks once.
    #[allow(dead_code)]
    pub fn total(&self) -> usize {
        self.order.len()
    }

    /// Every wrap registered, in the order `w` cycles them, and which one is on.
    /// What the title-bar control lists — the same shape as the layout picker,
    /// because it is the same control.
    pub fn wrap_names(&self, host: &Host) -> Vec<&'static str> {
        host.wrap.names()
    }

    pub fn wrap_index(&self) -> usize {
        self.wrap
    }

    /// Loads a wrap by index. Out of range is ignored rather than clamped, for
    /// the same reason [`Diff::set_layout`] ignores one.
    pub fn set_wrap(&mut self, index: usize, host: &Host, cx: &mut Context<Self>) {
        if index >= host.wrap.len() || index == self.wrap {
            return;
        }
        self.wrap = index;
        cx.notify();
    }

    /// Re-expands the rows for a new width, keeping the line you were reading at
    /// the top.
    ///
    /// Called from `render` with the width measured on the previous frame, so it
    /// runs on a resize and on a wrap change and at no other time. Two ways out
    /// before it does any work, in increasing cost: nothing moved, and no
    /// implementation's row count actually changed.
    ///
    /// A presentation is told the width **whatever the wrap is doing**, and the
    /// cheap path for a wrap that never breaks lines is the implementation's —
    /// see `TextRows::reflow`. It has to be: with wrapping off the width is still
    /// what decides how wide a side-by-side column is, how long a Markdown rule
    /// is, and how far there is to scroll, and a presentation told nothing
    /// answers all three from the window it had two resizes ago.
    ///
    /// What it costs when it does run is a rescan of the text — 1–3 ms on the
    /// real fixtures and 26 ms on the 714k-line one, at 36–52 ns a line — plus a
    /// new order table. It deliberately does *not* re-run `prepare`: that is
    /// 241 ms on the same fixture, and a resize drag would be a slideshow. See
    /// `docs/measurements.md`.
    fn reflow(&mut self, width: f32, host: &Host) {
        // Before the width exit, not beside it: a font edit reshapes every
        // glyph without moving the width, and would otherwise survive until the
        // next resize happened to cross a boundary. The price is one
        // `Option<Font>` compare — still O(1) on the common path, which is what
        // the resize test below pins.
        if self.font_applied.as_ref() != Some(&host.font) {
            self.font_applied = Some(host.font.clone());
            // Reset first: arrange() has already been given today's host, and the
            // width half of `applied` must re-fire on the rebuilt renderers.
            self.applied = (0.0, "");
            // Same presentation before and after — only the glyph metrics moved — so
            // unlike a layout *change* the selection and the exact cursor row both
            // still mean something. `apply_layout` is written for the change and
            // drops both (a fraction of the old row count, no selection); stash them
            // and hand them back. Sound only because `apply_layout` leaves fresh
            // renderers with `applied` reset, so the `changed` branch below always
            // runs in this same call and re-resolves both against the rebuilt order
            // table — this is not restoring stale state.
            //
            // `armed_hunk` is not carried the same way: it is a pending
            // *destructive* action, and making someone re-arm a discard after a
            // config reload is the safe direction to be wrong in, unlike a
            // selection.
            let keep = self.sel.take();
            let cursor = self.view.get().cursor();
            self.apply_layout(self.current, host);
            let mut v = self.view.get();
            v.go_to(cursor.min(self.order.len().saturating_sub(1)));
            self.view.set(v);
            self.defer_show(v);
            self.sel = keep;
        }
        let wrap = host.wrap.at(self.wrap);
        if (width, wrap.name()) == self.applied || width <= 0.0 {
            return;
        }
        self.applied = (width, wrap.name());

        let changed = {
            let mut rs = self.renderers.borrow_mut();
            rs.iter_mut()
                .fold(false, |acc, r| r.reflow(width, host, wrap) | acc)
        };
        if changed {
            // Anchored to the logical row under the **cursor**, not to a
            // proportion and not to whatever happens to be at the top: a reflow
            // is the same diff at a different width, so every line still exists,
            // and the one being read is the cursor's. A layout change has no
            // such correspondence, which is why it uses a fraction instead.
            let anchor = self.order.get(self.view.get().cursor()).copied();
            let built = expand(&self.order, &self.renderers.borrow(), anchor);
            let logical = self
                .renderers
                .borrow()
                .iter()
                .map(|r| r.len())
                .sum::<usize>();
            self.order = Rc::new(built.order);
            self.widest = built.widest;
            self.headers = Rc::new(built.headers);
            self.marks = Rc::new(hunk_marks(&self.order, &self.renderers.borrow()));
            self.total.set(self.order.len());
            // The line you were reading is wherever the cursor now is — its row
            // number moved with the wrapping, which is what `built.anchor`
            // found — and the viewport follows it, exactly as any cursor move
            // does.
            let mut v = self.view.get();
            v.set_len(self.order.len());
            v.go_to(built.anchor);
            self.view.set(v);
            // Deferred, not written: the list has not laid out the new row
            // count, and its bound is the old shape's. See `defer_show`.
            self.defer_show(v);
            // After the order table, because the bound is the widest row's and
            // that is what just moved. Said out loud when it is not zero: "the
            // diff fits" and "there is a kilometre of it off the right of the
            // screen" look identical until something scrolls.
            let bound = self.bound(width, host);
            *self.note.borrow_mut() = format!(
                "{} · {:.0} px · {} rows / {logical} lines{}",
                wrap.name(),
                width,
                self.order.len(),
                match bound > 0.0 {
                    true => format!(" · {bound:.0} px right"),
                    false => String::new(),
                }
            )
            .into();
            // The rows are the same rows at different heights, so the selection
            // survives — but every visual row it cached has moved, which is what
            // `resolve` rebuilds. A drag *through* a reflow cannot happen: the
            // width only changes when the mouse is on the window's edge.
            if let Some(sel) = &mut self.sel {
                if !sel.resolve(&self.order) {
                    self.sel = None;
                }
            }
        }
        // Last, and on every path: the bound is a function of the width, of the
        // wrap and of which row came out widest, and the row count changing is
        // only one of the three.
        self.pan.set_max(self.bound(width, host));
    }

    /// How far the text may be scrolled sideways, in pixels.
    ///
    /// The widest row and no other, which is the same row `expand` already found
    /// while walking the order table: once its last character is on screen there
    /// is nothing left anywhere in the diff to scroll to.
    fn bound(&self, width: f32, host: &Host) -> f32 {
        let rs = self.renderers.borrow();
        self.order.get(self.widest).map_or(0.0, |r| {
            rs[r.owner as usize].overflow(r.index as usize, r.seg as usize, width, host)
        })
    }

    // -------------------------------------------------------------- commands

    /// The box the row list is drawn in — what a wheel event over the window is
    /// hit-tested against. Zero until the first paint.
    pub fn list_bounds(&self) -> Bounds<Pixels> {
        self.scroll.0.borrow().base_handle.bounds()
    }

    /// Moves the text sideways by `dx` pixels. The wheel's horizontal half,
    /// routed through [`crate::main`]'s axis lock; `h` and `l` arrive as columns
    /// via [`Diff::pan_columns`].
    ///
    /// Returns whether anything moved, which is what decides a redraw.
    pub fn pan_pixels(&self, dx: f32) -> bool {
        self.pan.by(dx)
    }

    /// Moves the text sideways by `columns` characters. `view.left`,
    /// `view.right` — the terminal's eight columns, in this client's unit.
    pub fn pan_columns(&mut self, columns: isize, host: &Host) {
        self.pan_pixels(columns as f32 * host.font.char_width());
    }

    /// The viewport model with everything live folded in: the list's length,
    /// the height last measured, and `[view] scrolloff` as the file has it
    /// *now*. Every path that moves or reads the view starts from here, so a
    /// reloaded config reaches the next keypress instead of the next launch.
    fn live_view(&self, host: &Host) -> Viewport {
        let mut v = self.view.get();
        v.set_len(self.order.len());
        v.set_height(self.rendered.get());
        v.set_scrolloff(host.view.scrolloff);
        v
    }

    /// Moves the list by `dy` pixels without translating it into rows first.
    ///
    /// The wheel reports pixels, not rows, and this is what keeps it *smooth*:
    /// the command it resolves to (`view.scroll-up`, from `[keys]`) says what the
    /// wheel does; the event's own delta says how far. A key repeat has no delta
    /// and uses [`Diff::run_view`] like every other command.
    ///
    /// A glance, not a commitment: the viewport pans and the keyboard
    /// selection stays where it was, exactly as the terminal's `pan_by`
    /// does — the selected row is not necessarily in view.
    pub fn scroll_pixels(&mut self, dy: f32, host: &Host) -> bool {
        let deferred = self.scroll.0.borrow().deferred_scroll_to_item;
        if let Some(request) = deferred {
            if self.pending_scroll.is_awaiting() {
                let pixels = self.pending_scroll.wheel(dy);
                let mut v = self.live_view(host);
                let y = -(request.item_index as f32 * ROW_H) + pixels;
                v.pan_to((-y / ROW_H).round().max(0.0) as usize);
                self.view.set(v);
                self.top.set(v.top());
                // The wheel is also a move of attention.
                self.armed_hunk.disarm();
                return true;
            }
            // Selection autoscroll parks its own non-strict request. A newer
            // wheel cancels it and follows the ordinary live-pixel path rather
            // than accumulating into state that does not own that request.
            self.scroll.0.borrow_mut().deferred_scroll_to_item = None;
        }
        let (offset, max) = {
            let s = self.scroll.0.borrow();
            (s.base_handle.offset(), s.base_handle.max_offset())
        };
        let y = (f32::from(offset.y) + dy).clamp(-f32::from(max.y), 0.0);
        if y == f32::from(offset.y) {
            return false;
        }
        self.scroll
            .0
            .borrow()
            .base_handle
            .set_offset(point(offset.x, px(y)));
        // The top row the pixels landed on, panned to — the selection stays.
        let mut v = self.live_view(host);
        v.pan_to((-y / ROW_H).round().max(0.0) as usize);
        self.view.set(v);
        self.synced.set(y);
        // The wheel is also a move of attention — same rule the arrow keys keep.
        self.armed_hunk.disarm();
        true
    }

    /// Meets the list where it actually is: a scrollbar drag moves the offset
    /// without touching the selection, and the next key acts from the offset
    /// now on screen.
    ///
    /// [`Diff::synced`] is what separates "the list moved under us" from "we
    /// moved the list": only a mismatch counts, so two commands in a row do not
    /// fight each other through this method.
    pub fn reconcile(&mut self, host: &Host) {
        if self.scroll.0.borrow().deferred_scroll_to_item.is_some() {
            return;
        }
        let shown_y = f32::from(self.scroll.0.borrow().base_handle.offset().y);
        if (shown_y - self.synced.get()).abs() < 0.5 {
            return;
        }
        self.synced.set(shown_y);
        let shown = (-shown_y / ROW_H).round().max(0.0) as usize;
        let mut v = self.live_view(host);
        if v.top() == shown {
            return;
        }
        v.pan_to(shown);
        self.view.set(v);
    }

    /// Runs one of the `view.*` commands against the viewport, keeping the list
    /// and the saved position honest afterwards. The same names the terminal
    /// dispatches; [`Viewport`] is the part that must not differ. The `diff.*`
    /// family rides the same method: one screen, one place its commands live.
    ///
    /// False is "not one of mine", and the caller says so.
    pub fn run_view(&mut self, command: &str, host: &Host) -> bool {
        // First, meet the list where it actually is: a scrollbar drag moved the
        // offset without touching the cursor, and the next key should act on
        // what is on screen now.
        self.reconcile(host);
        let mut v = self.live_view(host);
        match command {
            "view.down" => v.down(),
            "view.up" => v.up(),
            "view.page-down" => v.page(1),
            "view.page-up" => v.page(-1),
            "view.scroll-down" => v.pan_by(host.view.rows as isize),
            "view.scroll-up" => v.pan_by(-(host.view.rows as isize)),
            "view.top" => v.to_top(),
            "view.bottom" => v.to_bottom(),
            "view.left" => {
                let _ = v;
                self.pan_columns(-8, host);
                return true;
            }
            "view.right" => {
                let _ = v;
                self.pan_columns(8, host);
                return true;
            }
            "diff.next-file" => {
                let _ = v;
                self.jump_file(1, host);
                return true;
            }
            "diff.prev-file" => {
                let _ = v;
                self.jump_file(-1, host);
                return true;
            }
            "diff.cycle-layout" => {
                let _ = v;
                // A single-presentation registry has nothing to cycle to, which
                // is what [`Layouts::len`] says.
                if self.layouts.len() >= 2 {
                    self.apply_layout((self.current + 1) % self.layouts.len(), host);
                }
                // The rows are about to be re-arranged; whatever the question
                // was armed against may land somewhere else in them.
                self.armed_hunk.disarm();
                return true;
            }
            "diff.cycle-wrap" => {
                let _ = v;
                if host.wrap.len() >= 2 {
                    self.wrap = (self.wrap + 1) % host.wrap.len();
                }
                // The rows are about to re-expand; whatever the question was
                // armed against may land somewhere else in them.
                self.armed_hunk.disarm();
                return true;
            }
            _ => return false,
        }
        // The keyboard moved. Whatever an armed discard was asked about was
        // where the keyboard used to be — same rule as the working-tree pane.
        self.armed_hunk.disarm();
        self.view.set(v);
        self.show(v);
        true
    }

    /// Puts row `v.top()` at the top of the viewport — exactly, not "if it is
    /// already visible": the margin arithmetic is [`Viewport::follow`]'s, and
    /// re-doing it here would be doing it differently.
    ///
    /// Direct offset when geometry exists; when a deferred request is still
    /// parked, replace its target instead. Clearing it and writing immediately
    /// would clamp against the old row count that made deferral necessary.
    fn show(&self, v: Viewport) {
        let target = v.top();
        if self.scroll.0.borrow().deferred_scroll_to_item.is_some() {
            self.defer_show(v);
            return;
        }
        let s = self.scroll.0.borrow();
        let cur = s.base_handle.offset();
        let y = -(target as f32 * ROW_H).clamp(0.0, f32::from(s.base_handle.max_offset().y));
        s.base_handle.set_offset(point(cur.x, px(y)));
        self.synced.set(y);
        self.top.set(target);
    }

    /// [`Diff::show`] against geometry that does not exist yet.
    ///
    /// A cursor-preserving reflow has just changed how many rows there are,
    /// which means the list's own bound — what [`Diff::show`] clamps against —
    /// still describes the *old* shape: narrower rows means more of them, and
    /// a deep cursor needs more offset than the old maximum allows, so writing
    /// now would clamp it back on screen-edge and record the wrong place in
    /// [`Diff::synced`]. GPUI's deferred request is the fix: it is consumed by
    /// the list's own prepaint, after it has measured the new row count, and
    /// **strict**, so it lands exactly where the model says even if that row
    /// would have been visible somewhere else.
    ///
    /// The offset itself is deliberately left alone until then; [`Diff::top`]
    /// says where the list is about to sit, and [`Diff::reconcile`] meets the
    /// real number once prepaint has written it.
    fn defer_show(&self, v: Viewport) {
        let target = v.top();
        self.pending_scroll.begin();
        self.scroll
            .scroll_to_item_strict(target, ScrollStrategy::Top);
        self.top.set(target);
    }

    /// The header of the next or previous file. `]` and `[`, tab and backtab.
    pub fn jump_file(&mut self, by: isize, host: &Host) {
        let mut v = self.live_view(host);
        let cursor = v.cursor();
        // Binary search rather than a scan: a 5,953-file diff is a realistic
        // input and this is a keypress. Same walk as the terminal's.
        let target = match by.is_negative() {
            true => self
                .headers
                .partition_point(|&h| h < cursor)
                .checked_sub(1)
                .and_then(|i| self.headers.get(i))
                .copied(),
            false => self
                .headers
                .get(self.headers.partition_point(|&h| h <= cursor))
                .copied(),
        };
        if let Some(t) = target {
            v.go_to(t);
            self.view.set(v);
            // A file jump is a move of the keyboard; see `run_view`'s tail.
            self.armed_hunk.disarm();
            self.show(v);
        }
    }

    /// Where the keyboard is. What `copy.selection` falls back to and the tests
    /// assert against.
    ///
    /// `dead_code` for the binary — dispatch reads the cursor through the shared
    /// viewport cell — and live in the tests, which is what it is here for. A
    /// binary crate does not count a test as a use.
    #[allow(dead_code)]
    pub fn cursor(&self) -> usize {
        self.view.get().cursor()
    }

    /// The logical row the keyboard is on: `(owner, index)`, the identity a
    /// question is armed against.
    pub(crate) fn cursor_row_id(&self) -> (u16, u32) {
        self.order
            .get(self.view.get().cursor())
            .map(|r| r.logical())
            .unwrap_or((u16::MAX, u32::MAX))
    }

    /// The hunk under the keyboard, as the loaded diff holds it: its file's
    /// path and the [`Hunk`](gitten_core::Hunk) itself, with every line and
    /// both sides' numbers — exactly what patch synthesis needs. `None` when
    /// the keyboard sits on a file header or an empty diff; a presentation
    /// that draws no hunks answers none for the whole view.
    ///
    /// The caller meets the list where the last drag left it first — see
    /// [`Diff::reconcile`].
    pub fn current_hunk(&self) -> Option<(String, gitten_core::Hunk)> {
        let r = *self.order.get(self.view.get().cursor())?;
        let renderers = self.renderers.borrow();
        // `Rows::`, spelled out: `Box<dyn Rows>` also answers
        // `Present::hunk_at`, which names a file by index rather than path.
        let (path, hunk_no) = Rows::hunk_at(&**renderers.get(r.owner as usize)?, r.index as usize)?;
        let file = self.files.iter().find(|f| f.path == path)?;
        Some((path.to_string(), file.hunks.get(hunk_no)?.clone()))
    }

    /// The hunk visual row `visual` belongs to: `(path, hunk)`, resolved
    /// through the same [`Rows::hunk_at`] map [`Diff::current_hunk`] reads —
    /// so a per-hunk button bound to its row and a keypress on that row
    /// always name the same hunk. `None` for headers, split holes and rows
    /// past the end. The workspace's hunk strip enumerates the loaded
    /// file's hunks directly (an order scan per frame is what the strip
    /// must never pay); this is the address space those buttons live in,
    /// pinned by test, and live in the tests, which is what it is here
    /// for. A binary crate does not count a test as a use.
    pub fn hunk_for_row(&self, visual: usize) -> Option<(String, usize)> {
        let r = *self.order.get(visual)?;
        let renderers = self.renderers.borrow();
        let (path, hunk_no) = Rows::hunk_at(&**renderers.get(r.owner as usize)?, r.index as usize)?;
        Some((path.to_string(), hunk_no))
    }

    /// The hunk itself for an explicit address — what the workspace's hunk
    /// strip stages without touching the keyboard. The button's row resolved
    /// through [`Diff::hunk_for_row`], looked up here: the same file list
    /// [`Diff::current_hunk`] reads, so both doors stage the same bytes.
    /// `None` when the file or the hunk number is gone — a staging write
    /// landed between the strip's frame and the click.
    pub fn hunk_content(&self, path: &str, hunk_no: usize) -> Option<gitten_core::Hunk> {
        self.files
            .iter()
            .find(|f| f.path == path)?
            .hunks
            .get(hunk_no)
            .cloned()
    }

    /// Where the keyboard is, as the pane header names it. `None` when nothing
    /// on screen answers: an empty diff, a cursor past the end, or a row the
    /// presentation drew outside both vocabularies — a rendered document's
    /// body rows are nobody's hunk and nobody's header.
    ///
    /// A hunk row answers through [`Rows::hunk_at`], the same address `space`
    /// stages against, so the header and the staging question can never point
    /// at different hunks. A file-header row owns no hunk — the spans open
    /// below it — but it still names its file, through [`Rows::selectable`]:
    /// a header's copyable text *is* its path (that is what makes a selection
    /// across files paste readable), so the accessor every presentation already
    /// implements for copying is the one place they all spell the path. One
    /// lookup against the prepared diff either way; once per frame, not per row.
    pub fn file_summary(&self) -> Option<FileSummary> {
        let r = *self.order.get(self.view.get().cursor())?;
        let index = r.index as usize;
        let renderers = self.renderers.borrow();
        let rows = renderers.get(r.owner as usize)?;

        // Which file the keyboard is over, and which of its hunks is under it.
        // The latter stays absent when no hunk is under it: whether such a
        // file has any first hunk to name is the file's own fact, read below.
        let located = match Rows::hunk_at(&**rows, index) {
            Some((path, n)) => Some((path, Some(n))),
            None if rows.is_header(index) => {
                // Wrapping adds visual rows and never changes the logical one
                // `index` names, so this covers the wrapped tail of a hunk
                // line exactly as it does the line itself.
                rows.selectable(index, 0).map(|p| (p, None))
            }
            _ => None,
        }?;
        let f = self.prepared.files.iter().find(|f| f.path == located.0)?;
        Some(FileSummary {
            path: located.0.to_string(),
            adds: f.adds as u64,
            dels: f.dels as u64,
            // The map addresses hunks from zero because that is how the
            // presentations enumerate them; people count from one.
            hunk: located
                .1
                .map_or_else(|| usize::from(!f.hunks.is_empty()), |n| n + 1),
            hunks: f.hunks.len(),
        })
    }

    /// Arms — or confirms — a discard of the hunk on logical row `id`. The
    /// first call stores it and returns false: ask, don't act. A second call
    /// carrying the same id has the keyboard still sitting where the question
    /// was asked, and spends the arm.
    pub(crate) fn confirm_or_arm_discard_hunk(&mut self, id: (u16, u32)) -> bool {
        self.armed_hunk.confirm_or_arm(id)
    }

    /// Told by the shell whenever the keyboard moves — never decided here.
    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// Whether this pane holds the keyboard. The rows read it for the bar.
    #[allow(dead_code)]
    pub(crate) fn focused(&self) -> bool {
        self.focused
    }

    /// The text of the row the keyboard is on, or nothing past either end. The
    /// fallback half of `copy.selection`.
    pub fn cursor_text(&self) -> String {
        let v = self.view.get();
        let r = self.order.get(v.cursor()).copied();
        let renderers = self.renderers.borrow();
        r.and_then(|r| {
            renderers
                .get(r.owner as usize)
                .and_then(|rows| rows.selectable(r.index as usize, 0).map(str::to_string))
        })
        .unwrap_or_default()
    }

    /// Which presentation is loaded. Read by the tests and by anything that
    /// wants to name it; the control strip asks for the index and the list.
    #[allow(dead_code)]
    pub fn layout(&self) -> &'static str {
        self.layouts
            .names()
            .get(self.current)
            .copied()
            .unwrap_or("custom")
    }

    /// Every presentation registered, in the order `s` cycles them. What a
    /// control strip lists.
    pub fn layout_names(&self) -> Vec<&'static str> {
        self.layouts.names()
    }

    pub fn layout_index(&self) -> usize {
        self.current
    }

    /// Loads a presentation by index, keeping the reading position. Out of range
    /// is ignored rather than clamped: the index came from a list this view
    /// published, so a stale one means the list moved and picking a neighbour
    /// would be a guess.
    pub fn set_layout(&mut self, index: usize, host: &Host, cx: &mut Context<Self>) {
        if index >= self.layouts.len() || index == self.current {
            return;
        }
        self.apply_layout(index, host);
        cx.notify();
    }

    /// The two-column rule's x within the row, while the rows are a
    /// presentation that has one — `None` for the single-column layouts. The
    /// drag probe's hit test and the cursor strip both read it.
    pub fn divider(&self) -> Option<f32> {
        self.renderers.borrow().iter().find_map(|r| r.divider())
    }

    /// A drag on the two-column rule, answered in fractions. Remembered on
    /// the view so a layout cycle or a fresh diff does not forget it, pushed
    /// into the live renderers, and re-wrapped in place — the same work a
    /// window resize pays, at drag granularity.
    pub fn set_divider(&mut self, fraction: f32, host: &Host, cx: &mut Context<Self>) {
        if fraction == self.divider {
            return;
        }
        self.divider = fraction;
        for r in self.renderers.borrow_mut().iter_mut() {
            r.set_divider(fraction);
        }
        // `reflow`'s early exit reads `applied`, which still names the last
        // width — clearing it asks for the re-wrap the drag moved.
        let width = self.applied.0;
        self.applied = (0.0, "");
        self.reflow(width, host);
        cx.notify();
    }

    /// Swaps the diff itself, keeping the presentation and the reading position.
    ///
    /// What changing the algorithm does. The rows are rebuilt from stage 3 the
    /// same way a layout change rebuilds them; the only difference is that the
    /// `FileDiff`s underneath are new ones.
    pub fn replace(&mut self, files: Vec<FileDiff>, host: &Host, cx: &mut Context<Self>) {
        self.reconcile(host);
        if self.files.as_slice() == files.as_slice() {
            return;
        }
        let prepared = prepare_files(&files, host);
        self.swap_prepared(files, prepared, host);
        cx.notify();
    }

    /// [`Diff::replace`] with the pure preparation already completed off the
    /// GPUI thread by a pane refresh.
    pub(crate) fn replace_prepared(
        &mut self,
        files: Vec<FileDiff>,
        prepared: Prepared,
        host: &Host,
        cx: &mut Context<Self>,
    ) {
        self.reconcile(host);
        if self.files.as_slice() == files.as_slice() {
            return;
        }
        self.swap_prepared(files, prepared, host);
        cx.notify();
    }

    /// The half of [`Diff::replace`] that needs no window, and therefore the
    /// half with tests.
    #[cfg(test)]
    fn swap(&mut self, files: Vec<FileDiff>, host: &Host) {
        let prepared = prepare_files(&files, host);
        self.swap_prepared(files, prepared, host);
    }

    fn swap_prepared(&mut self, files: Vec<FileDiff>, prepared: Prepared, host: &Host) {
        let old = self.view.get();
        let cursor = old.cursor();
        let top = old.top();
        let pan = self.pan.at();
        self.files = Rc::new(files);
        self.sel = None;
        self.dragging = false;
        // A refresh is the repository saying things moved; an armed discard
        // was a promise about how they were, so it dies here first.
        self.armed_hunk.disarm();
        self.prepared = Rc::new(prepared);
        let built = arrange(
            &self.prepared,
            host,
            &self.layouts,
            self.current,
            self.divider,
        );
        self.order = Rc::new(built.order);
        *self.renderers.borrow_mut() = built.renderers;
        self.widest = built.widest;
        self.headers = Rc::new(built.headers);
        self.marks = Rc::new(built.marks);
        self.load = built.load;
        self.total.set(self.order.len());
        self.applied = (0.0, "");

        let mut view = old;
        view.set_len(self.order.len());
        view.go_to(cursor);
        view.scroll_to(top);
        self.view.set(view);
        self.pan.set_max(self.bound(self.measured.get(), host));
        self.pan.set(pan);
        if self.order.is_empty() {
            self.pending_scroll.cancel();
            let mut state = self.scroll.0.borrow_mut();
            state.deferred_scroll_to_item = None;
            state.base_handle.set_offset(point(px(0.0), px(0.0)));
            self.synced.set(0.0);
            self.top.set(0);
        } else {
            self.defer_show(view);
        }
    }

    /// Puts a saved row back at the top of the viewport, with the keyboard on
    /// it. Clamped rather than validated: the diff may be shorter than it was
    /// when the position was taken — a rebuild is usually a code change, but
    /// nothing stops the working tree having moved too.
    ///
    /// The viewport model is filled in **first** — length, measured height, and
    /// the live `[view] scrolloff` — because a restore lands on a view that has
    /// never been laid out: without it, `go_to` would clamp a saved row 4,102
    /// against a list the model still believes is empty, and the first frame
    /// would open at row zero no matter what was restored.
    ///
    /// And **strict**, deferred to the list's own prepaint: the non-strict
    /// strategy skips scrolling for a row already inside the initial viewport,
    /// so a saved row 5 of a tall window would leave GPUI parked at row zero
    /// while the model and the session both claimed 5 — and every later
    /// reconcile would then read that lie back as the truth. Strict puts row
    /// `row` at the top, whatever was there.
    pub fn scroll_to(&self, row: usize, host: &Host) {
        if self.order.is_empty() {
            return;
        }
        let row = row.min(self.order.len() - 1);
        let mut v = self.live_view(host);
        v.scroll_to(row);
        self.view.set(v);
        self.defer_show(v);
    }

    pub fn go_to(&self, row: usize, host: &Host) {
        let mut v = self.live_view(host);
        v.go_to(row);
        self.view.set(v);
    }

    /// The shipped set: the registry of presentations, opened on whichever one
    /// the host names. An unknown name falls back to the first rather than
    /// failing — the config layer is what reports it, because it is the layer
    /// that knows it came from a file somebody is editing.
    pub fn new(files: Vec<FileDiff>, host: Rc<Host>, _cx: &mut Context<Self>) -> Self {
        Self::with_layouts(files, &host, Layouts::builtin())
    }

    /// One presentation, pinned: no registry, so nothing to cycle to.
    ///
    /// `renderers[0]` is the fallback and must claim every path; later entries
    /// are specialists and win over earlier ones. This is the entry point an
    /// extension uses to install its own set — see `docs/extending.md`.
    ///
    /// `dead_code` because nothing in the binary calls it: the shipped
    /// configuration goes through `Layouts`, and this is the seam plus the tests
    /// that prove a second set fits. A binary crate does not count a test as a
    /// use.
    #[allow(dead_code)]
    pub fn with_renderers(
        files: Vec<FileDiff>,
        host: Rc<Host>,
        renderers: Vec<Box<dyn Rows>>,
    ) -> Self {
        let mut layouts = Layouts(Vec::new());
        // Moved into the closure through a cell, because `build` may be called
        // more than once in general and here can only be called once. A pinned
        // presentation has nothing to switch to, so once is all it gets — and if
        // it is somehow asked twice, the fallback rather than an empty list,
        // because `assemble` indexes `renderers[0]`.
        let once = std::cell::RefCell::new(Some(renderers));
        layouts.register("custom", move |_| {
            once.borrow_mut()
                .take()
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| vec![Box::new(TextRows::default()) as Box<dyn Rows>])
        });
        Self::with_layouts(files, &host, layouts)
    }

    /// The general form: a registry, and the host's chosen entry out of it.
    pub fn with_layouts(files: Vec<FileDiff>, host: &Host, layouts: Layouts) -> Self {
        // Reported here and not by the config layer, because this is the layer
        // that holds the registry: `core` cannot see a `Rows` implementation and
        // an extension may have registered a name the config layer never heard
        // of. Falling back rather than failing — a typo in a live-reloaded file
        // must not leave you with no diff.
        let current = match layouts.position(&host.layout) {
            Some(i) => i,
            None => {
                if crate::stats::enabled() {
                    eprintln!(
                        "gitten: unknown diff.layout {:?}; registered: {}",
                        host.layout,
                        layouts.names().join(", ")
                    );
                }
                0
            }
        };
        let files = Rc::new(files);
        let prepared = Rc::new(prepare_files(&files, host));
        let built = arrange(&prepared, host, &layouts, current, super::split::SPLIT_HALF);
        // The host names the wrap this opens on, exactly as it names the layout.
        // An unknown name is reported by the config layer, which is the layer
        // that knows it came from a file somebody is editing.
        let wrap = host.wrap.selected_index();
        let total = Rc::new(Cell::new(built.order.len()));
        let view = Viewport::new();
        Self {
            files,
            prepared,
            layouts: Rc::new(layouts),
            current,
            wrap,
            applied: (0.0, ""),
            divider: super::split::SPLIT_HALF,
            // Arranged above against this very host, so its font is already
            // on the rows — recording anything else makes the first settled
            // reflow pay a redundant second arrange.
            font_applied: Some(host.font.clone()),
            measured: Rc::new(Cell::new(0.0)),
            renderers: Rc::new(RefCell::new(built.renderers)),
            order: Rc::new(built.order),
            marks: Rc::new(built.marks),
            sel: None,
            dragging: false,
            widest: built.widest,
            armed_hunk: Armed::new(),
            hunk_action: None,
            hunk_action_label: "+ Stage hunk",
            focused: false,
            headers: Rc::new(built.headers),
            scroll: UniformListScrollHandle::new(),
            pan: Pan::default(),
            view: Rc::new(Cell::new(view)),
            synced: Rc::new(Cell::new(0.0)),
            pending_scroll: PendingScroll::default(),
            rendered: Rc::new(Cell::new(0)),
            total,
            note: Rc::new(RefCell::new(SharedString::default())),
            top: Rc::new(Cell::new(0)),
            load: built.load,
        }
    }

    /// Rebuilds the rows for `index`, keeping the reading position. The half of
    /// a layout cycle and [`Diff::replace`] that needs no window, and therefore
    /// the half with tests.
    fn apply_layout(&mut self, index: usize, host: &Host) {
        let fraction = self.view.get().progress();
        // Snapshot the selection as content before the rows it addresses die:
        // row indices belong to the presentation being replaced, but the
        // hunk a caret sat in survives it.
        let carried = self
            .sel
            .clone()
            .and_then(|sel| snapshot_selection(&sel, &self.renderers.borrow()));
        self.current = index;
        self.sel = None;
        // An armed discard rides the same logic: the row it was asked about
        // is about to have a different meaning.
        self.armed_hunk.disarm();
        let built = arrange(&self.prepared, host, &self.layouts, index, self.divider);
        // Resolve-or-drop: a carried end that names no row in the new order
        // — a hole, a single-text presentation asked for a second column —
        // takes the whole selection with it rather than half a highlight.
        // Costs one order scan on a toggle, never per frame.
        self.sel = carried.and_then(|c| restore_selection(&c, &built.renderers, &built.order));
        self.order = Rc::new(built.order);
        *self.renderers.borrow_mut() = built.renderers;
        self.widest = built.widest;
        self.marks = Rc::new(built.marks);

        self.load = built.load;
        self.total.set(self.order.len());
        // Fresh implementations hold no wrap, so the next frame reflows them.
        // Left to that rather than done here, because the width belongs to the
        // window and this half of a layout change is the half with no window.
        self.applied = (0.0, "");
        let mut v = self.view.get();
        v.set_len(self.order.len());
        v.go_to_fraction(fraction);
        self.view.set(v);
        // A presentation swap is a new row count too — split merges a replace
        // pair onto one row — so the same rule as a reflow: the position lands
        // when the list has measured what it now holds.
        self.defer_show(v);
    }
}

/// One end of a selection carried across a layout change as content, not
/// rows: row indices die with the presentation that numbered them, but the
/// hunk a caret sat in survives it — the same change, whatever shape its
/// rows took. A replace pair is one split row and two unified ones, so a
/// within-hunk offset cannot travel; the row's own text can, and does.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CarriedCaret {
    kind: CarriedRow,
    /// Byte offset into the row's own text. Clamped into the found row on
    /// restore — the new presentation may draw the same line shorter.
    off: usize,
}

/// What a carried caret stood on: a hunk row, or a file-header row.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CarriedRow {
    /// The file, the hunk number, and the row's own text — the line's
    /// identity when two presentations shape one hunk differently.
    Hunk {
        path: String,
        hunk: usize,
        text: String,
    },
    /// A file header: nobody's hunk, but it still names its file — what a
    /// select-all's ends stand on in a multi-file diff.
    Header { path: String },
}

/// A whole selection as content addresses, both ends plus the single part
/// they share — a selection never spans a split divider (see
/// [`gitten_core::select`]), so ends that would land in different parts
/// drop it rather than half a highlight.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CarriedSelection {
    part: u16,
    anchor: CarriedCaret,
    head: CarriedCaret,
}

/// The selection as content addresses, or `None` when there is no honest
/// way back: an end on a row no presentation can name — a rendered
/// document's body, a split hole, a gap between hunks. Snapshot against
/// the renderers being replaced; restore against the ones replacing them.
/// Snapshot-time only, never per frame: two trait calls per end.
fn snapshot_selection(sel: &Selection, renderers: &[Box<dyn Rows>]) -> Option<CarriedSelection> {
    fn caret(at: &Caret, part: u16, renderers: &[Box<dyn Rows>]) -> Option<CarriedCaret> {
        let (owner, index) = at.row;
        let rows = renderers.get(owner as usize)?;
        let index = index as usize;
        let kind = match Rows::hunk_at(&**rows, index) {
            Some((path, hunk)) => CarriedRow::Hunk {
                path: path.to_string(),
                hunk,
                text: rows.selectable(index, part).unwrap_or("").to_string(),
            },
            None if rows.is_header(index) => CarriedRow::Header {
                path: rows.selectable(index, 0).unwrap_or("").to_string(),
            },
            None => return None,
        };
        Some(CarriedCaret { kind, off: at.off })
    }
    Some(CarriedSelection {
        part: sel.part(),
        anchor: caret(sel.anchor(), sel.part(), renderers)?,
        head: caret(sel.head(), sel.part(), renderers)?,
    })
}

/// The carried ends back onto rows of the new order, or `None` when either
/// end names nothing there. One order scan per end on a toggle, never per
/// frame: [`Selection::resolve`] rebuilds the visual cache the render path
/// reads, so a failed resolve drops rather than leaves stale ranges.
fn restore_selection(
    carried: &CarriedSelection,
    renderers: &[Box<dyn Rows>],
    order: &[RowRef],
) -> Option<Selection> {
    /// The row a carried end lands on: the first row in draw order whose
    /// hunk (or header path) matches and which holds the carried line in
    /// *any* part. The caret itself never leaves the selection's column —
    /// a unified addition lives in split's right cell, but a part-0
    /// selection over that pair row still covers its left cell, so the
    /// row is found by line presence and read in the carried part. The
    /// one remap: a non-zero part into a row whose parts all read the
    /// same text is a single-text presentation, which highlights part 0
    /// only (see [`selected`]) — landing in part 1 would select nothing.
    fn find(
        target: &CarriedCaret,
        part: u16,
        renderers: &[Box<dyn Rows>],
        order: &[RowRef],
    ) -> Option<(u16, RowId, usize)> {
        for r in order {
            let (owner, index) = r.logical();
            let rows = renderers.get(owner as usize)?;
            let index = index as usize;
            let matches = match &target.kind {
                CarriedRow::Hunk { path, hunk, .. } => {
                    Rows::hunk_at(&**rows, index).is_some_and(|(p, n)| p == path && n == *hunk)
                }
                CarriedRow::Header { path } => {
                    rows.is_header(index) && rows.selectable(index, 0) == Some(path.as_str())
                }
            };
            if !matches {
                continue;
            }
            let want = match &target.kind {
                CarriedRow::Hunk { text, .. } => text.as_str(),
                CarriedRow::Header { path } => path.as_str(),
            };
            // Either cell holding the line finds the row: a shared context
            // line reads the same in both, so this only matters when the
            // cells differ — a unified addition lives in split's right cell
            // while the caret never leaves the selection's column.
            // (Presentations draw at most two columns; 0 and 1 cover every
            // row either door can build.)
            if [0, 1]
                .iter()
                .any(|&p| rows.selectable(index, p) == Some(want))
            {
                let single = part != 0 && rows.selectable(index, 0) == rows.selectable(index, part);
                let landed = match single {
                    true => 0,
                    false => part,
                };
                return Some((landed, (owner, index as u32), target.off));
            }
        }
        None
    }
    /// The carried offset into the found row's text: clamped into it and
    /// backed up to a character boundary, the same snap
    /// [`Selected::range`] applies on the way out — the new presentation
    /// may draw the same line shorter, or its characters may have moved.
    fn clamp(off: usize, text: &str) -> usize {
        let mut off = off.min(text.len());
        while off > 0 && !text.is_char_boundary(off) {
            off -= 1;
        }
        off
    }
    let text_of = |row: RowId, part: u16| -> &str {
        let (owner, index) = row;
        renderers
            .get(owner as usize)
            .and_then(|r| r.selectable(index as usize, part))
            .unwrap_or("")
    };
    let (apart, arow, aoff) = find(&carried.anchor, carried.part, renderers, order)?;
    let (hpart, hrow, hoff) = find(&carried.head, carried.part, renderers, order)?;
    if apart != hpart {
        return None;
    }
    let mut sel = Selection::new(
        apart,
        Caret {
            row: arow,
            off: clamp(aoff, text_of(arow, apart)),
            at: 0..0,
        },
    );
    sel.extend(Caret {
        row: hrow,
        off: clamp(hoff, text_of(hrow, hpart)),
        at: 0..0,
    });
    sel.resolve(order).then_some(sel)
}

/// What one pass of stages 3–5 produces.
struct Built {
    renderers: Vec<Box<dyn Rows>>,
    order: Vec<RowRef>,
    widest: usize,
    /// Where each file header landed in visual rows — what jump-to-file and
    /// the widest-row search read. Produced by the same
    /// [`gitten_core::rows::expand`] that built `order`, so it can never
    /// disagree with it.
    headers: Vec<usize>,
    /// Where each hunk starts, as a fraction of the order — [`Diff::marks`]'s
    /// source. Produced beside the order it indexes, by the same
    /// [`gitten_core::rows::expand`] pass, so the two can never disagree.
    marks: Vec<f32>,
    load: String,
}

///
/// Takes the [`Prepared`] by reference on purpose: the expensive half ran once,
/// somewhere else, and sits behind an `Rc` on the view — this is the cheap half
/// a layout toggle pays, and it must not consume what the toggle wants kept.
fn arrange(
    prepared: &Prepared,
    host: &Host,
    layouts: &Layouts,
    current: usize,
    divider: f32,
) -> Built {
    let t = std::time::Instant::now();
    let mut renderers = match layouts.0.get(current) {
        Some(layout) => (layout.build)(host),
        None => Vec::new(),
    };
    // `renderers[0]` is indexed unconditionally below, so an empty list from a
    // registered builder is a panic rather than an empty diff. The fallback is
    // the built-in, which claims everything.
    if renderers.is_empty() {
        renderers.push(Box::new(TextRows::default()));
    }
    // The remembered rule goes to whichever fresh renderer draws one — a
    // one-column set ignores it, and a two-column set draws where the pointer
    // left it rather than back in the middle.
    for r in &mut renderers {
        r.set_divider(divider);
    }
    let name = layouts.names().get(current).copied().unwrap_or("custom");
    let mut order: Vec<RowRef> = Vec::new();

    let file_count = prepared.files.len();

    for f in &prepared.files {
        let owner = renderers
            .iter()
            .enumerate()
            .rev()
            .find(|(_, r)| r.claims(&f.path))
            .map_or(0, |(i, _)| i);
        // Cloned out of the shared cache: an allocation and refcount bumps, but
        // neither the intraline diff nor the syntax scan — which is exactly why
        // those two live behind the `Rc` and this pass does not.
        let r = &mut renderers[owner];
        let first = r.len();
        r.build(f.clone());
        for index in first..r.len() {
            // One file: the pane header names it, so its own band is noise. The
            // row stays built — hunk numbering, wrapping and the cursor address
            // rows by index — and only the order table leaves it out. A file
            // with no hunks keeps it: the band is then the only row there is,
            // and an empty pane says less than the name does.
            if file_count == 1 && !f.hunks.is_empty() && r.is_file_header(index) {
                continue;
            }
            order.push(RowRef {
                owner: owner as u16,
                seg: 0,
                index: index as u32,
            });
        }
    }

    // One entry per logical row so far, which is what `expand` wants. Nothing
    // wraps yet — no implementation has been given a width — so this pass only
    // finds the widest row and the file headers; the first frame reflows and
    // runs it again.
    let Ordered {
        order,
        widest,
        headers,
        ..
    } = expand(&order, &renderers, None);

    // `cpu across N` when the pass fanned out, because these are summed across
    // workers and `build` beside them is wall clock — without the note the two
    // numbers read as a contradiction rather than as a speed-up.
    let cpu = match prepared.threads > 1 {
        true => format!(" cpu across {}", prepared.threads),
        false => String::new(),
    };
    let mut reports: Vec<String> = vec![format!(
        "intraline {:.0?} · syntax {:.0?}{cpu}",
        prepared.intraline, prepared.syntax
    )];
    // Distinct from a renderer's own "invalid breaks" report below: this counts
    // spans and tokens `prepare` threw away at the `Line` boundary — a bad
    // `Differ` or `Highlighter`, not a bad `Wrap`.
    if prepared.rejected() > 0 {
        reports.push(format!("{} spans/tokens rejected", prepared.rejected()));
    }
    reports.extend(
        renderers
            .iter()
            .map(|r| r.report())
            .filter(|s| !s.is_empty()),
    );
    let load = format!(
        "{} rows · {} files · {name} · build {:.0?} ({})",
        order.len(),
        file_count,
        t.elapsed(),
        reports.join(" · "),
    );
    if crate::stats::enabled() {
        eprintln!("{load}");
    }
    let marks = hunk_marks(&order, &renderers);
    Built {
        renderers,
        order,
        widest,
        headers,
        marks,
        load,
    }
}

impl Diff {
    /// A zero-height canvas whose only job is to report how wide this view is.
    ///
    /// Only when it *changes*, and only by half a pixel or more: a redraw per
    /// frame that re-measured the same width would be an animation loop with
    /// nothing animating in it.
    fn probe(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let measured = self.measured.clone();
        let me = cx.entity().downgrade();
        canvas(
            move |bounds, _window, cx| {
                let w = f32::from(bounds.size.width);
                if (w - measured.get()).abs() >= 0.5 {
                    measured.set(w);
                    _ = me.update(cx, |_, cx| cx.notify());
                }
            },
            |_, _, _, _| {},
        )
        // Left and right pinned rather than `w_full`, so the width comes from the
        // parent's box directly instead of from a percentage basis. Absolute, so
        // it takes no part in the layout it is measuring, and zero height so it
        // could not if it wanted to.
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(0.))
    }
}

// -------------------------------------------------------------- the selection

/// Where every row's selectable text comes from, for `gitten_core::select`.
///
/// A wrapper rather than an impl on the vector, because the trait and the vector
/// both belong to somebody else. Three lines is what this seam costs.
struct Selectable<'a>(&'a [Box<dyn Rows>]);

impl select::Text for Selectable<'_> {
    fn text(&self, row: RowId, part: u16) -> Option<&str> {
        self.0.get(row.0 as usize)?.selectable(row.1 as usize, part)
    }
}

impl Diff {
    /// Which row and which byte of it a point in the window landed on.
    ///
    /// This is the one piece of a selection that cannot be a presentation's job
    /// and cannot be `core`'s either: `uniform_list` puts row *i* at
    /// `origin + offset + i * ROW_H`, and this is that arithmetic run backwards
    /// against the box and the scroll offset the list wrote during paint.
    ///
    /// **Not clamped to the viewport.** A drag 200 pixels below the window lands
    /// on the row 9 further down, which exists and is exactly what should be
    /// selected — the same as dragging past the bottom of a page in a browser.
    /// Clamped to the *diff*, so it cannot address a row that is not there.
    ///
    /// The third element is the **visual** row clicked — which of a wrapped
    /// line's rows it was — because a cursor lands where the mouse did, not at
    /// the top of whatever line that was.
    fn locate(&self, pos: Point<Pixels>, host: &Host) -> Option<(u16, Caret, usize)> {
        if self.order.is_empty() {
            return None;
        }
        let (bounds, offset) = {
            let s = self.scroll.0.borrow();
            (s.base_handle.bounds(), s.base_handle.offset())
        };
        // Zero before the list has ever been painted, and a click cannot have
        // happened inside something that was never drawn.
        if bounds.size.width <= px(0.) {
            return None;
        }
        let y = f32::from(pos.y - bounds.origin.y - offset.y);
        let visual = ((y / ROW_H).floor().max(0.0) as usize).min(self.order.len() - 1);
        // Not `- offset.x`, because there is none: a row is as wide as the
        // viewport and the horizontal offset is inside it, applied to the text
        // and not to the row. So this is a window coordinate and `hit` is handed
        // the scroll separately — the same two numbers the terminal passes.
        let x = f32::from(pos.x - bounds.origin.x);
        let r = self.order[visual];

        let renderers = self.renderers.borrow();
        let rows = renderers.get(r.owner as usize)?;
        let hit = rows.hit(r.index as usize, r.seg as usize, x, host, self.pan.at())?;
        // The visual rows this logical row occupies. The caret caches them so the
        // render path never searches the order table for them, and they are free
        // here: this row is `seg` into the run and the presentation knows how long
        // the run is.
        let first = visual - r.seg as usize;
        let n = rows.rows(r.index as usize).max(1);
        Some((
            hit.part,
            Caret {
                row: r.logical(),
                off: hit.off,
                at: first..first + n,
            },
            visual,
        ))
    }

    /// A selection over one byte range of one row: what a double or a triple
    /// click makes.
    fn span(&self, part: u16, at: &Caret, bytes: Range<usize>) -> Selection {
        let mut sel = Selection::new(
            part,
            Caret {
                off: bytes.start,
                ..at.clone()
            },
        );
        sel.extend(Caret {
            off: bytes.end,
            ..at.clone()
        });
        sel
    }

    /// The text of one row, for a word or a whole-row selection.
    fn row_text(&self, row: RowId, part: u16) -> Option<String> {
        Selectable(&self.renderers.borrow())
            .text(row, part)
            .map(str::to_string)
    }

    /// Moves the keyboard onto a clicked **visual** row, and keeps the list and
    /// the model agreeing about where that leaves the viewport.
    ///
    /// A click is a place: everything a key does next — copy, jump, open — acts
    /// on the row the cursor is on. On a wrapped line that is the *continuation*
    /// the mouse actually hit, not the top of the line it belongs to; and since
    /// [`Viewport::go_to`] may drag the top for its margin, [`Diff::show`]
    /// writes the list back to where the model now says it is — one write, so
    /// the two cannot disagree about who moved.
    ///
    /// Through [`Diff::live_view`], and not the stored one: a click can be the
    /// first thing that ever happens to this view — no key has navigated, no
    /// frame has reported a height — and against a model that still believes
    /// the list is empty, `go_to` clamps every row onto zero.
    fn click_row(&mut self, visual: usize, host: &Host) {
        let mut v = self.live_view(host);
        v.go_to(visual);
        self.view.set(v);
        self.show(v);
    }

    /// Mouse down: a new selection, a widened one on a repeat click, or an
    /// extension of the existing one when shift is held.
    ///
    /// A press on nothing selectable *clears*, which is the whole reason a fresh
    /// [`Selection`] is empty until something extends it: a click has to be able
    /// to mean "no longer selected".
    fn press(&mut self, ev: &MouseDownEvent, cx: &mut Context<Self>) {
        let host = crate::config::host(cx);
        let Some((part, caret, visual)) = self.locate(ev.position, &host) else {
            self.sel = None;
            cx.notify();
            return;
        };
        self.click_row(visual, &host);
        self.dragging = true;
        // Shift extends whatever is already there, which is how a selection
        // longer than the window gets made without a drag that has to scroll.
        // Only within the same part: across the divider it means nothing.
        let extend = ev.modifiers.shift && self.sel.as_ref().is_some_and(|s| s.part() == part);
        self.sel = match (extend, ev.click_count) {
            (true, _) => {
                let mut sel = self.sel.take().expect("extend implies a selection");
                sel.extend(caret);
                Some(sel)
            }
            // Two clicks take the word under the caret, three take the row. The
            // classes a word is made of are `core`'s: a terminal and a window
            // must not disagree about what `foo(bar,` is.
            (_, 2) => {
                let text = self.row_text(caret.row, part).unwrap_or_default();
                Some(self.span(part, &caret, select::word_at(&text, caret.off)))
            }
            (_, n) if n >= 3 => {
                let len = self.row_text(caret.row, part).map_or(0, |t| t.len());
                Some(self.span(part, &caret, 0..len))
            }
            _ => Some(Selection::new(part, caret)),
        };
        cx.notify();
    }

    /// Mouse move with the button down: moves the free end.
    ///
    /// The **anchor's** part wins. A drag that crosses the divider of a
    /// side-by-side diff stays in the column it started in and runs to that
    /// column's edge — because the alternative is a paste with the old and the
    /// new file interleaved, which is not a thing anybody wants.
    fn drag(&mut self, ev: &MouseMoveEvent, cx: &mut Context<Self>) {
        if !self.dragging || !ev.dragging() {
            return;
        }
        let host = crate::config::host(cx);
        self.autoscroll(ev.position);
        let Some((part, mut caret, _)) = self.locate(ev.position, &host) else {
            return;
        };
        let Some(sel) = &self.sel else { return };
        if part != sel.part() {
            // Parts are laid out left to right, so a part further along than the
            // anchor's means the mouse is past the end of the anchor's text.
            caret.off = match part > sel.part() {
                true => self.row_text(caret.row, sel.part()).map_or(0, |t| t.len()),
                false => 0,
            };
        }
        if let Some(sel) = &mut self.sel {
            sel.extend(caret);
        }
        cx.notify();
    }

    /// Pulls the diff along when a drag reaches an edge, a row per row of
    /// overshoot.
    ///
    /// Deliberately not a clock. Holding the mouse still outside the window does
    /// not keep scrolling, because that needs a timer running for as long as a
    /// button is held and this needs nothing at all — and the selection already
    /// extends past the last visible row without it, so what this buys is being
    /// able to *see* where it got to.
    fn autoscroll(&self, pos: Point<Pixels>) {
        if self.order.is_empty() {
            return;
        }
        let bounds = self.scroll.0.borrow().base_handle.bounds();
        let over = if pos.y < bounds.top() {
            pos.y - bounds.top()
        } else if pos.y > bounds.bottom() {
            pos.y - bounds.bottom()
        } else {
            return;
        };
        // At least one row: an overshoot of three pixels is still an overshoot,
        // and truncating it to nothing is a drag that will not leave the edge.
        let over = f32::from(over);
        let by = match (over / ROW_H) as i64 {
            0 => over.signum() as i64,
            rows => rows,
        };
        let last = self.order.len() as i64 - 1;
        let to = (self.top.get() as i64 + by).clamp(0, last) as usize;
        self.scroll.scroll_to_item(to, ScrollStrategy::Top);
    }

    /// Whatever the mouse is holding, as text. Empty when nothing is selected.
    pub fn selection(&self) -> String {
        match &self.sel {
            Some(sel) => sel.text(&self.order, &Selectable(&self.renderers.borrow())),
            None => String::new(),
        }
    }

    /// `copy.selection`. The selection, or the row the keyboard is on when there
    /// is none — "copy this line" should not need the mouse. A no-op with
    /// neither, rather than a cleared clipboard: losing what somebody copied
    /// elsewhere is worse than a key that did nothing.
    pub fn copy(&self, cx: &mut Context<Self>) {
        let mut text = self.selection();
        if text.is_empty() {
            text = self.cursor_text();
        }
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// `select.all`.
    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.sel = Selection::all(&self.order);
        cx.notify();
    }

    /// `select.none`. Whether there was one, which is what `back` wants to know.
    pub fn select_none(&mut self, cx: &mut Context<Self>) -> bool {
        let had = self.sel.take().is_some();
        if had {
            cx.notify();
        }
        had
    }

    /// While a drag is live the mouse belongs to it, wherever the pointer is.
    ///
    /// An element's own `on_mouse_move` fires only while the pointer is inside
    /// its box, so a selection dragged up into the title bar — or off the side of
    /// the window — would silently stop extending halfway through. A
    /// window-level listener has no box; it has to be registered during *paint*,
    /// which is what the zero-height canvas is for. Registered only while
    /// dragging, so a listener is not walked on every mouse move of every frame.
    fn drag_probe(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.dragging {
            return div().into_any_element();
        }
        let me = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let me = me.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        _ = me.update(cx, |this, cx| this.drag(ev, cx));
                    }
                });
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .h(px(0.))
        .into_any_element()
    }
}

impl Render for Diff {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Zero rows is a sentence, not a bare rectangle: nothing selected, a
        // clean tree and an empty projection are indistinguishable from out
        // here, and [`chrome::empty_line`] says so the same way every quiet
        // pane does. The pane header above already names what was selected.
        // A one-file diff with no hunks still keeps its header row — only an
        // empty *order* lands here.
        if self.order.is_empty() {
            return crate::chrome::empty_line(
                &crate::config::host(cx),
                "no changes to show".into(),
            );
        }
        // Whatever the last frame measured this view to be. Reflowing here and
        // not in the probe itself keeps every mutation of the row tables on the
        // one path, and costs one frame of unwrapped rows at startup.
        self.reflow(self.measured.get(), &crate::config::host(cx));

        let pending_scroll = self.pending_scroll.clone();
        let renderers = self.renderers.clone();
        let order = self.order.clone();
        let rendered = self.rendered.clone();
        let top = self.top.clone();
        // Cloned per frame and not held behind a cell: it is two carets, the
        // closure lives for one element tree, and every path that changes a
        // selection notifies — so the copy in here is never the stale one.
        let sel = self.sel.clone();
        // Where the keyboard is, read per batch: commands run between frames and
        // this cell is what they move.
        let view = self.view.clone();
        let scroll = self.scroll.clone();
        let synced = self.synced.clone();
        // The same flag the shell last wrote, copied into the rows with the rest
        // of the frame's reads — a view cannot ask the shell during render.
        let focused = self.focused;
        // The question the shell is holding, if any, copied so the rows of one
        // frame all answer it at the same state of the arm.
        let armed = self.armed_hunk.get().copied();
        // The hunk ticks' two per-frame reads, taken here like every other
        // setting the frame is drawn from: the offsets, computed at load and
        // rebuilt where the order was, and the ink they are drawn in. A
        // refcount bump and a u32 — nothing per frame.
        let marks = self.marks.clone();
        let ink = crate::config::host(cx).theme.diff.hunk_fg;
        // Where the scrollbar draws itself and how long its thumb is. Last
        // frame's box, like everything else measured here — a view is handed
        // one and cannot ask before.
        self.pan
            .set_viewport(self.scroll.0.borrow().base_handle.bounds());
        // Read once per frame and copied into the rows, so every row of the
        // frame is drawn at the same offset. Reading it per row would be the
        // same number and one `Cell` load each.
        let shift = self.pan.at();

        // The host is read here, per batch, rather than cloned in once when the
        // view was built. That is the whole of what makes a saved config file
        // appear on the next frame instead of the next launch.
        let hunk_action = self.hunk_action.clone();
        let hunk_action_label = self.hunk_action_label;
        let list = uniform_list("diff", order.len(), move |range, _, cx| {
            rendered.set(range.len());
            top.set(range.start);
            let host = crate::config::host(cx);
            if let Some(accepted) = accept_deferred_scroll(&scroll, &pending_scroll, &synced) {
                if accepted.wheeled {
                    let mut v = view.get();
                    v.set_len(order.len());
                    v.set_height(range.len());
                    v.set_scrolloff(host.view.scrolloff);
                    v.pan_to((-accepted.y / ROW_H).round().max(0.0) as usize);
                    view.set(v);
                    top.set(v.top());
                    cx.refresh_windows();
                }
            }
            let cursor = view.get().cursor();
            // Once per batch of rows, not once per row.
            let renderers = renderers.borrow();
            // The keyboard's hunk and the armed one, as the rows address them:
            // one presentation lookup each, per frame — a row then reads its
            // extent and its arm as integer compares against the two ranges,
            // and never a search apiece. `armed` keys the logical row the
            // question was asked on — see [`Diff::confirm_or_arm_discard_hunk`]
            // — and no cursor move has moved it, so the rows are the same ones
            // the arm was spent on.
            let extent = order
                .get(cursor)
                .and_then(|r| extent_of(&renderers, r.owner, r.index));
            let armed_extent = armed.and_then(|(o, i)| extent_of(&renderers, o, i));
            range
                .map(|i| {
                    let r = order[i];
                    // Two integer comparisons on a row with no selection, which
                    // is every row of every frame until somebody drags.
                    let at = sel.as_ref().and_then(|s| s.at(i, r.logical()));
                    let row = renderers[r.owner as usize].render(
                        r.index as usize,
                        r.seg as usize,
                        &host,
                        at,
                        RowState {
                            current: i == cursor,
                            focused,
                            armed: armed_extent.is_some_and(|e| e.contains(r.owner, r.index)),
                            in_hunk: extent.is_some_and(|e| e.contains(r.owner, r.index)),
                        },
                        shift,
                    );
                    if r.seg == 0
                        && hunk_action.is_some()
                        && renderers[r.owner as usize]
                            .hunk_span(r.index as usize)
                            .is_some_and(|(start, _)| start == r.index)
                    {
                        let action = hunk_action.clone().unwrap();
                        div()
                            .relative()
                            .w_full()
                            .h(px(ROW_H))
                            .child(row)
                            .child(
                                div()
                                    .id(("hunk-action", i))
                                    .absolute()
                                    .right(px(16.0))
                                    .top_0()
                                    .h(px(ROW_H))
                                    .flex()
                                    .items_center()
                                    .px(px(8.0))
                                    .bg(rgb(host.theme.diff.hunk_bg))
                                    .font_family(host.chrome_family.clone())
                                    .text_size(px(10.0))
                                    .text_color(rgb(host.theme.chrome.accent))
                                    .cursor_pointer()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(move |_, _, cx| action(i, cx))
                                    .child(hunk_action_label),
                            )
                            .into_any_element()
                    } else {
                        row
                    }
                })
                .collect()
        })
        .track_scroll(&self.scroll)
        // Constrained, which is the default: a row is exactly as wide as the
        // viewport whatever it holds, and what overflows is clipped inside it by
        // `scrolled` rather than scrolled to by the list. That is what lets the
        // gutter stay put, and it takes the one measured row with it — the list
        // no longer shapes a 2000-character line every frame to decide a
        // scrollable width nothing scrolls.
        .size_full();

        let root = div()
            .relative()
            .size_full()
            // Text, because it is: the whole view is selectable, headers
            // included, and an arrow over a wall of code says it is not.
            .cursor_text()
            // Down starts a selection, up ends the drag, and move extends it —
            // but only the down needs to be on this element. Move is registered
            // on the *window* while a drag is live, so it does not stop at the
            // edge of the box (see `drag_probe`), and `on_mouse_up_out` is what
            // catches a button released somewhere else entirely.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| this.press(ev, cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.dragging = false),
            )
            .child(list)
            .child(self.drag_probe(cx))
            // How wide this view actually is, which is the wrap budget. A view
            // is handed its box by whatever assembled it and cannot know it
            // during `render`, so it is read off the paint pass and used on the
            // frame after — the same one-frame trade every measured layout
            // makes. Zero height, so it takes part in nothing.
            .child(self.probe(cx))
            // `[view] scrollbar`, read per frame like every other setting — the
            // terminal draws its own bar from the same flag.
            .when(crate::config::host(cx).view.scrollbar, |d| {
                // Two handles, because there are two axes and they belong to
                // different things now: the rows to the list, the text to `Pan`.
                d.child(vertical_scrollbar(&DeferredScrollbar::new(
                    &self.scroll,
                    &self.pending_scroll,
                )))
                .child(horizontal_scrollbar(&self.pan))
                // The hunk ticks, last so they share the scrollbar's strip and
                // remain visible above its overlaid thumb. Only when there is a
                // track to mark: a diff that fits the pane is one the widget
                // draws no bar on.
                .when(
                    self.scroll.0.borrow().base_handle.max_offset().y > px(0.),
                    |d| d.child(track_marks(marks, ink)),
                )
            });
        root.into_any_element()
    }
}

// --------------------------------------------------------------- the built-in

/// Rows hold [`Arc<str>`] text and exact-size boxed ranges, not owned copies.
///
/// The text is the *same* allocation `prepare` clipped into — a row takes a
/// refcount bump at load and hands back another one at draw time, which is why
/// cycling layouts on a 714k-line diff costs no second copy of every line.
/// `render` runs for every visible row on every frame that redraws, so what it
/// hands GPUI is `SharedString::from(Arc::clone(..))`: a refcount bump (or an
/// inline copy for the shortest lines), never a heap allocation — see [`slice`].
///
/// The same handle shape for the strings the parsed diff already retains: a
/// file's path and a hunk's header are one [`Arc<str>`] built at load and
/// cloned by handle into the row, not a second copy of a string somebody else
/// is keeping. And the gutter numbers are stored as the [`u32`]s they always
/// were, formatted at draw time — see [`Scratch::number`] — because
/// pre-rendering them put forty-eight bytes of string on every line of a
/// 714k-line diff to describe an integer.
enum Row {
    File {
        path: std::sync::Arc<str>,
        adds: usize,
        dels: usize,
    },
    Hunk(std::sync::Arc<str>),
    Line {
        kind: LineKind,
        moved: bool,
        old: Option<u32>,
        new: Option<u32>,
        text: std::sync::Arc<str>,
        spans: Box<[Span]>,
        tokens: Box<[Token]>,
    },
}

/// Which hunk each drawn row belongs to.
///
/// One entry per hunk — not per row, which is the difference between a table
/// that grows with a 714k-line diff and one that grows with its hunk count.
/// Both shipped presentations build their rows in hunk order (a file header,
/// then each hunk's header and lines), so recording a span at build time is
/// one push per hunk; reading it back is a binary search. The path travels
/// as the loaded diff spells it, which is the key the staging verbs aim
/// [`gitten_core::patch::emit`] with.
#[derive(Default)]
pub(crate) struct HunkMap {
    spans: Vec<SpanEntry>,
}

struct SpanEntry {
    /// First logical row of the hunk, inclusive — its header row.
    start: u32,
    /// How many logical rows the hunk spans, header included.
    rows: u32,
    path: std::sync::Arc<str>,
    hunk: u16,
}

impl HunkMap {
    /// Records one hunk occupying logical rows `at..at+rows`. The path is
    /// interned once per hunk — hunks number in the hundreds where rows
    /// number in the hundreds of thousands.
    pub(crate) fn record(&mut self, at: usize, rows: usize, path: &str, hunk: usize) {
        self.spans.push(SpanEntry {
            start: at as u32,
            rows: rows as u32,
            path: std::sync::Arc::from(path),
            hunk: hunk as u16,
        });
    }

    /// The hunk under logical row `index`, or nothing for the gaps between
    /// hunks — today only the file headers.
    pub(crate) fn at(&self, index: usize) -> Option<(&str, usize)> {
        let i = self.spans.partition_point(|s| s.start as usize <= index);
        let s = self.spans.get(i.checked_sub(1)?)?;
        if index < s.start as usize + s.rows as usize {
            Some((s.path.as_ref(), s.hunk as usize))
        } else {
            None
        }
    }

    /// The logical rows the hunk under `index` spans — first through last,
    /// header included, [`HunkMap::at`]'s own answer as a range. What the
    /// extent mark and the armed tint are computed against, once per frame:
    /// a row then reads its membership as two integer compares against this
    /// range and never a binary search apiece.
    pub(crate) fn span(&self, index: usize) -> Option<(u32, u32)> {
        let i = self.spans.partition_point(|s| s.start as usize <= index);
        let s = self.spans.get(i.checked_sub(1)?)?;
        (index < s.start as usize + s.rows as usize).then_some((s.start, s.start + s.rows))
    }
}

/// The default presentation: one line of text per row, behind a line-number
/// gutter, coloured by the host's theme.
#[derive(Default)]
pub struct TextRows {
    rows: Vec<Row>,
    /// Which hunk every row belongs to — the staging verbs' map from the
    /// keyboard's row back to the loaded diff. One entry per hunk.
    hunks: HunkMap,
    /// How many rows are part of a block that moved, for the overlay. Reported
    /// because move detection is otherwise invisible when it finds nothing, and
    /// "it found nothing" and "it is switched off" look identical on screen.
    moved: usize,
    /// Where each row's text breaks, indexed by row. Headers are in it too, with
    /// no breaks, so nothing has to translate between two numbering schemes.
    wrapped: Wrapped,
    /// The budget and the policy `wrapped` was built for, so a resize that
    /// changes neither costs a comparison.
    cols: usize,
    wrap: &'static str,
    /// What drawing borrows. Cleared per cell, grown once ever — see [`Scratch`].
    scratch: RefCell<Scratch>,
}

impl Rows for TextRows {
    fn claims(&self, _path: &str) -> bool {
        true
    }

    fn report(&self) -> String {
        let mut out = match self.moved {
            0 => String::new(),
            n => format!("{n} moved"),
        };
        // Never silently: a wrap whose breaks were all thrown away looks exactly
        // like a wrap that found nothing to do.
        if self.wrapped.rejected() > 0 {
            out.push_str(&format!(
                "{}{} invalid breaks from {}",
                if out.is_empty() { "" } else { " · " },
                self.wrapped.rejected(),
                self.wrap
            ));
        }
        out
    }

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn is_file_header(&self, index: usize) -> bool {
        matches!(self.rows.get(index), Some(Row::File { .. }))
    }

    fn rows(&self, index: usize) -> usize {
        self.wrapped.rows(index)
    }

    /// The whole of what a presentation owes wrapping: turn its own width into a
    /// column budget, and hand `core` the text.
    ///
    /// The one thing in here that is not about wrapping is the early exit for a
    /// wrap that breaks nothing. The width still has to land — it is what bounds
    /// the horizontal scroll — but there is nothing to scan for: an unbroken
    /// table is the default one, and building it from 714k lines to be told so
    /// again is 26 ms on every five characters of a resize drag.
    fn reflow(&mut self, width: f32, host: &Host, wrap: &dyn Wrap) -> bool {
        let cols = columns(width, TEXT_CHROME, host.font.size, host);
        if cols == self.cols && wrap.name() == self.wrap {
            return false;
        }
        self.cols = cols;
        self.wrap = wrap.name();
        if !wrap.breaks_lines() {
            let broken = self.wrapped.total() > self.wrapped.lines();
            self.wrapped = Wrapped::default();
            return broken;
        }
        self.wrapped = Wrapped::build(self.rows.iter().map(|r| (wrappable(r), cols)), wrap);
        true
    }

    fn build(&mut self, f: gitten_core::prepared::File) {
        // Kept beside the rows, which consume the hunks: the hunk map needs
        // to spell each file the loaded diff spells it.
        let path = std::sync::Arc::from(f.path.as_str());
        self.rows.push(Row::File {
            path: std::sync::Arc::clone(&path),
            adds: f.adds,
            dels: f.dels,
        });
        for (n, h) in f.hunks.into_iter().enumerate() {
            // The hunk's span opens on its header row and closes after its
            // last line, so a cursor anywhere inside it — header included —
            // reads as being *on* the hunk.
            let at = self.rows.len();
            self.rows.push(Row::Hunk(h.header.into()));
            let mut moved = 0;
            for l in h.lines {
                moved += l.moved as usize;
                self.rows.push(Row::Line {
                    kind: l.kind,
                    moved: l.moved,
                    old: l.old_no,
                    new: l.new_no,
                    text: l.text,
                    spans: l.spans,
                    tokens: l.tokens,
                });
            }
            self.moved += moved;
            self.hunks.record(at, self.rows.len() - at, &path, n);
        }
    }

    fn hunk_at(&self, index: usize) -> Option<(&str, usize)> {
        self.hunks.at(index)
    }

    fn hunk_span(&self, index: usize) -> Option<(u32, u32)> {
        self.hunks.span(index)
    }

    /// Characters, not bytes, and after `trim_end`: a line of box drawing is a
    /// third as many columns as it is bytes, and whitespace at the end of a row
    /// is not ink. Both were wrong here in the direction of a scrollable width
    /// wider than anything on screen.
    fn width(&self, index: usize, seg: usize) -> usize {
        match &self.rows[index] {
            Row::Line { text, .. } => text[self.wrapped.range(index, seg, text)]
                .trim_end()
                .chars()
                .count(),
            Row::Hunk(h) => h.chars().count(),
            Row::File { path, .. } => path.chars().count(),
        }
    }

    /// Characters of text past the window, at this presentation's one size.
    ///
    /// `TEXT_CHROME` and not the window's whole width, because the gutters and
    /// the sign do not scroll: what has to reach the right edge is the text, and
    /// the furniture in front of it is space the text never had.
    fn overflow(&self, index: usize, seg: usize, width: f32, host: &Host) -> f32 {
        let text = self.width(index, seg) as f32 * host.font.char_width();
        (text - (width - TEXT_CHROME)).max(0.0)
    }

    /// The gutters and the sign column, then the text — and for a file header,
    /// the page padding and nothing else, because that is what it draws. A hunk
    /// header's text sits where the code does, so it measures from there.
    fn hit(&self, index: usize, seg: usize, x: f32, host: &Host, shift: f32) -> Option<Hit> {
        Some(match self.rows.get(index)? {
            Row::Hunk(h) => hunk_hit(h, x, host, shift),
            Row::File { path, .. } => header_hit(path, x, host, shift),
            Row::Line { text, .. } => {
                let at = self.wrapped.range(index, seg, text);
                // Rebased into the line: a caret addresses the line, and this row
                // is one of the rows the line wrapped onto.
                let off = at.start
                    + column_at(
                        &text[at.clone()],
                        into_text(x, TEXT_CHROME - PAD, shift),
                        host.font.size,
                        host,
                    );
                Hit { part: 0, off }
            }
        })
    }

    /// One part, and it is what the row draws. A header's text is its own — a
    /// selection dragged across three files copies their paths with them, which
    /// is what makes the paste readable.
    fn selectable(&self, index: usize, _part: u16) -> Option<&str> {
        Some(match self.rows.get(index)? {
            Row::Line { text, .. } => text.as_ref(),
            Row::Hunk(h) => h.as_ref(),
            Row::File { path, .. } => path.as_ref(),
        })
    }

    fn is_header(&self, index: usize) -> bool {
        matches!(self.rows.get(index), Some(Row::File { .. }))
    }

    fn render(
        &self,
        index: usize,
        seg: usize,
        host: &Host,
        sel: Option<Selected>,
        state: RowState,
        shift: f32,
    ) -> AnyElement {
        let theme = &host.theme;
        let p = &theme.diff;
        match &self.rows[index] {
            Row::File { path, adds, dels } => {
                file_header(path, *adds, *dels, theme, &host.font, sel, state, shift)
            }

            Row::Hunk(header) => hunk_header(header, theme, sel, state, shift),

            Row::Line {
                kind,
                moved,
                old,
                new,
                text,
                spans,
                tokens,
            } => {
                let (bg, fg, sign) = p.line_colors(*kind, *moved);
                // The keyboard's row is a bar across the whole line, whatever
                // kind of line it is — the same background the terminal draws,
                // so the cursor reads as one thing in both.
                let bg = row_background(state.current, bg, theme);
                // Which background this row's furniture lands on, so the line
                // numbers are resolved against it — see `Theme::gutter_on`. On
                // the keyboard's row that is the wash, and not the line kind's:
                // the row paints `selection_bg` over both, so a number resolved
                // for the line it is sits on a background it never lands on.
                let (plain, _) = surfaces(*kind, *moved);
                let gutter = theme.gutter_on(match state.current {
                    true => Surface::Cursor,
                    false => plain,
                });
                // The question stands over the hunk the second press will
                // spend, and the column that says which hunk that is — the
                // line numbers and the sign — name it in the colour a conflict
                // does: the palette's own "this row ends work" foreground,
                // which a conflict's letters already draw.
                let gutter = match state.armed {
                    true => theme.chrome.error,
                    false => gutter,
                };
                let at = self.wrapped.range(index, seg, text);
                let piece = slice(text, &at);
                // A continuation carries no number and no sign. The background
                // is what says which line it belongs to, and an empty gutter is
                // what says it is not a line of its own — every real line has at
                // least one number, so there is nothing to confuse it with.
                let blank = seg > 0;
                // One borrow per row, held while the row's pieces are built:
                // numbers are formatted into it and the run list swept into it,
                // both copied out by the elements as they take them.
                let mut sc = self.scratch.borrow_mut();
                extent_line(row_frame().items_center().px(px(PAD)), state, bg, theme)
                    // The bar on every row, in the row's own background when
                    // the cursor is elsewhere: the padding gives back what the
                    // border takes, so the text starts where it started and a
                    // move of the cursor shifts no line a pixel — the same
                    // frame the sidebar's rows sit in.
                    .border_l(px(ROW_BAR))
                    .border_color(rgb(row_bar(state, bg, theme)))
                    .pl(px(PAD - ROW_BAR))
                    .bg(rgb(bg))
                    .child(num(sc.number(*old, blank), gutter))
                    .child(num(sc.number(*new, blank), gutter))
                    .child(
                        div()
                            .flex_none()
                            .w(px(SIGN_W))
                            .text_color(rgb(match state.armed {
                                true => theme.chrome.error,
                                false => fg,
                            }))
                            .child(if blank { " " } else { sign }),
                    )
                    .child(scrolled(
                        shift,
                        div().text_color(rgb(fg)).child(
                            StyledText::new(piece).with_highlights(
                                sc.merged(
                                    at.clone(),
                                    tokens,
                                    spans,
                                    theme,
                                    *kind,
                                    *moved,
                                    state.current,
                                    selected(sel, 0, text),
                                )
                                .iter()
                                .cloned(),
                            ),
                        ),
                    ))
                    .into_any_element()
            }
        }
    }
}

/// The text of a row that may wrap. A header does not, and passing an empty
/// string is how [`Wrapped`] is told so — cheaper and less error-prone than a
/// parallel table of which rows are lines.
fn wrappable(row: &Row) -> &str {
    match row {
        Row::Line { text, .. } => text,
        _ => "",
    }
}

mod draw;
pub(crate) use draw::*;

#[cfg(test)]
mod tests;
