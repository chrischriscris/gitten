//! Colour, as data.
//!
//! Every colour the app draws lives here, and nothing here knows what a window
//! is: a theme is a struct of `0xRRGGBB` numbers plus two booleans for weight
//! and slant. The GPUI shell turns them into `Hsla`, the ANSI painter turns the
//! same numbers into escape codes, and a terminal frontend would too. That is
//! the test — a palette that only one frontend can read is a palette living in
//! the wrong crate.
//!
//! Swapping a theme is therefore building one of these. Nothing is `const` and
//! nothing is private except the syntax array, which is indexed rather than
//! matched so a lookup on the render path is one load.

use crate::syntax::Kind;
use crate::LineKind;

/// Which background ink is drawn on. A single colour per class is not
/// enough: the same grey that reads as a quiet comment on the
///
/// Diff rows for tokens, chrome strips for the text drawn on them — `dim`
/// as text is below the floor on both strips in every shipped theme, and a
/// strip's background is as static as a row's is to whoever paints it.
/// near-black context row is illegible on the lighter background a changed word
/// carries, which was measured at 1.15:1 before this existed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surface {
    Context,
    Added,
    Removed,
    AddedWord,
    RemovedWord,
    /// The two halves of a block that moved. Their own surfaces because their
    /// backgrounds are their own colours, and a token's foreground has to be
    /// resolved against whatever it actually lands on — that is the whole reason
    /// this enum exists.
    MovedRemoved,
    MovedAdded,
    /// Text the mouse has selected.
    ///
    /// A surface and not a colour the frontend applies itself, because a
    /// selection covers a comment as readily as a keyword and the whole point of
    /// this enum is that a token's foreground is resolved against whatever it
    /// actually lands on. Without it, `comment` on the selection background is
    /// the one run in the diff nobody can read.
    Selected,
    /// The row the keyboard is on.
    ///
    /// Its background is `chrome.selection_bg`, which a frontend substitutes for
    /// the line kind's own — and that substitution is exactly why this has to be
    /// a surface: a token resolved for the near-black context row and then
    /// painted onto the cursor's wash was resolved against a background it never
    /// landed on. Measured that way, the dark theme's context gutter lands at
    /// 2.78:1 — under the furniture floor, on the one row being read.
    Cursor,
    /// The strip a pane starts with — `1 FILES` and its neighbours.
    ///
    /// A surface for the same reason Cursor is one: chrome text is read off
    /// both strips, and raw `dim` is under the text floor there — 3.37 on the
    /// title strip, 3.40 on the bar, in the shipped themes — while a
    /// strip's background is as static as a row's: whoever paints it knows
    /// which one it is.
    Title,
    /// The bar across the bottom, where the keyboard says where it is.
    ///
    /// Same reason: raw `dim` measures 3.40:1 on `status_bg`, under the text
    /// floor in the shipped themes, and the bar's background is static.
    Status,
}

impl Surface {
    pub const ALL: [Surface; 11] = [
        Surface::Context,
        Surface::Added,
        Surface::Removed,
        Surface::AddedWord,
        Surface::RemovedWord,
        Surface::MovedRemoved,
        Surface::MovedAdded,
        Surface::Selected,
        Surface::Cursor,
        Surface::Title,
        Surface::Status,
    ];
    pub const COUNT: usize = Self::ALL.len();

    pub const fn index(self) -> usize {
        self as usize
    }
}

/// `0xRRGGBB`. Core does not know what a colour is beyond this.
pub type Rgb = u32;

/// How one token class is drawn. Weight and slant are here because emphasis in
/// prose is not a colour — a Markdown `**word**` that only changed hue would be
/// wrong, and the highlighter has no way to say so otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Style {
    pub fg: Rgb,
    pub bold: bool,
    pub italic: bool,
}

impl Style {
    pub const fn fg(fg: Rgb) -> Self {
        Self {
            fg,
            bold: false,
            italic: false,
        }
    }
    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }
    pub const fn italic(mut self) -> Self {
        self.italic = true;
        self
    }
}

/// The diff view's own colours: two backgrounds per line kind (the line and the
/// changed words inside it), plus the furniture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffPalette {
    pub file_bg: Rgb,
    pub file_fg: Rgb,
    pub adds_fg: Rgb,
    pub dels_fg: Rgb,
    pub hunk_bg: Rgb,
    /// The part of a hunk header that is *not* the `@@ … @@` — the enclosing
    /// function git puts after it, which is the half worth reading. The markers
    /// themselves are drawn in the gutter's colour, because a coordinate is
    /// furniture in exactly the way a line number is.
    pub hunk_fg: Rgb,
    /// Line numbers, and the base for every furniture colour resolved against a
    /// row background — see [`Theme::gutter_on`], which is what is actually
    /// drawn.
    pub gutter_fg: Rgb,
    /// A hairline *inside* a diff: the rule between the two halves of a
    /// side-by-side row, and the one above a file header.
    ///
    /// Its own colour and not `gutter_fg`, which it was: that one has to stay
    /// legible as text against five different row backgrounds, and a 1px rule
    /// held to a text floor is a bright line down the middle of the window.
    pub rule: Rgb,
    pub context_bg: Rgb,
    pub context_fg: Rgb,
    pub added_bg: Rgb,
    pub added_fg: Rgb,
    pub added_word_bg: Rgb,
    pub removed_bg: Rgb,
    pub removed_fg: Rgb,
    pub removed_word_bg: Rgb,
    /// The two halves of a block that moved rather than changed.
    ///
    /// Blue-grey rather than a paler red and green, and that is the point: a
    /// moved block is the one thing in a diff you are allowed to *skip*, so it
    /// has to recede from the add/remove hues instead of joining them. The `+`
    /// and `-` stay, so the columns still scan.
    pub moved_removed_bg: Rgb,
    pub moved_added_bg: Rgb,
    /// The half of a side-by-side row with no line in it.
    ///
    /// Its own colour and not `context_bg`, because those two mean opposite
    /// things: context is a line that did not change, and this is the absence of
    /// a line.
    ///
    /// The comparison that decides the value is not the one against a context
    /// row — on a near-black theme *nothing* is more than 1.08:1 darker than
    /// that, so darkness alone could never carry it. It is the comparison
    /// against the row **opposite**, which is the only place an absent cell ever
    /// appears: 1.25:1 against an addition and 1.20:1 against a removal, which
    /// is the same step the changed rows themselves get against context.
    pub absent_bg: Rgb,
}

impl DiffPalette {
    /// Which background a line is drawn on, and the foreground and sign that
    /// go with it. Shared by every presentation and every client so they
    /// cannot drift on what "added" looks like.
    ///
    /// `moved` swaps the background and nothing else. The `+` and `-` stay, so
    /// a column of signs is still scannable, and the foreground stays so a
    /// moved block reads as ordinary text — which it is. Only the hue says
    /// "you may skip this", which is how git's `--color-moved` does it too.
    pub fn line_colors(&self, kind: LineKind, moved: bool) -> (Rgb, Rgb, &'static str) {
        match (kind, moved) {
            (LineKind::Added, false) => (self.added_bg, self.added_fg, "+"),
            (LineKind::Added, true) => (self.moved_added_bg, self.added_fg, "+"),
            (LineKind::Removed, false) => (self.removed_bg, self.removed_fg, "-"),
            (LineKind::Removed, true) => (self.moved_removed_bg, self.removed_fg, "-"),
            // Context is never moved: a line that did not change did not go
            // anywhere, and `mark_moved` says so.
            (LineKind::Context, _) => (self.context_bg, self.context_fg, " "),
        }
    }
}

/// The furniture a rendered Markdown row draws in place of the markers it hides.
///
/// Bars rather than backgrounds, deliberately. A row's background in a diff means
/// added, removed or unchanged, and that is the one thing a diff may never give
/// up — so a fenced block and a blockquote are marked by a rule down their left
/// edge instead, which groups a run of rows without touching what the row already
/// says about itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkdownPalette {
    /// The rule down the left of a fenced code block.
    pub code_bar: Rgb,
    /// The rule down the left of a blockquote.
    pub quote_bar: Rgb,
    /// Bullet glyphs, table pipes, a fence's language label: the punctuation the
    /// renderer draws itself, which should read as structure and not as text.
    ///
    /// The base for a furniture colour resolved against a row background, exactly
    /// like [`DiffPalette::gutter_fg`] — see [`Theme::marker_on`], which is what
    /// is actually drawn.
    pub marker: Rgb,
    /// A thematic break, and a table's separator row.
    pub rule: Rgb,
}

/// Window furniture: the things that are neither a diff nor a graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChromePalette {
    pub bg: Rgb,
    pub fg: Rgb,
    pub dim: Rgb,
    pub faint: Rgb,
    pub accent: Rgb,
    pub title_bg: Rgb,
    pub status_bg: Rgb,
    /// The hairline between one chrome surface and the next.
    ///
    /// Needed because the surfaces cannot carry the boundary themselves: `bg`,
    /// `title_bg` and `status_bg` are within 1.05:1 of each other in the shipped
    /// theme — a tint that quiet is invisible as an edge, and one loud enough to
    /// be seen would be three competing panels instead of one dark window. A rule
    /// is one pixel and reads at any tint.
    pub border: Rgb,
    /// A surface lifted one visible step above the strip it sits on: the fill
    /// of a chip or pill, and the focused pane's header band.
    ///
    /// The one deliberate exception to the quiet-surfaces rule `border`
    /// describes. A chip is furniture *on* a strip, not a region of the
    /// window, and the focused header is the one band that has to be findable
    /// without reading — so both take a step the regions themselves are
    /// denied. One step, not a colour: loud enough to see against `title_bg`,
    /// quiet enough never to read as a panel of its own.
    pub raised: Rgb,
    /// The face of a keycap — the `1` in `1 FILES`. One step above
    /// [`ChromePalette::raised`], because the focused pane's header band *is*
    /// `raised` and the key sitting on it still has to read as a key.
    pub keycap: Rgb,
    /// The row the keyboard is on.
    ///
    /// A background bar and not a foreground change, because the row underneath
    /// already spends its foreground saying what it is — an added line, an
    /// author, a lane colour — and a selection that repainted text would erase
    /// that. Its own field and not `title_bg`: those are the same colour in the
    /// shipped theme and mean unrelated things, and a palette where one colour
    /// means two things is a palette a theme cannot retune.
    pub selection_bg: Rgb,
    /// The text a drag has selected.
    ///
    /// Its own colour and not `selection_bg`: that one is a full-width bar under
    /// a row nobody picked out, and this one has to read as *chosen text* on top
    /// of all six diff backgrounds at once. So it is cool where the diff palette
    /// is warm, and brighter than any row it can land on — a selection you have
    /// to look for is a selection you will keep re-making.
    pub selected_bg: Rgb,
    /// Something the app tried and could not do — a diff that failed to
    /// re-acquire, say. Its own colour and not `diff.dels_fg`: that red means
    /// "this line was removed", and a palette where one colour means two things
    /// is a palette a theme cannot retune.
    pub error: Rgb,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Theme {
    pub name: String,
    /// What a picker calls this theme. The name is the identity a config file
    /// and a keymap use; the label is the words a person reads, so the two are
    /// separate — `github-dark` is not a label anybody wants in a menu.
    ///
    /// Empty for a palette defined in `gitten.toml`, which the picker falls
    /// back to [`name`](Self::name) for.
    pub label: String,
    /// The family a picker groups the theme under — `GitHub`, `JetBrains`,
    /// `Catppuccin`. Empty when a palette has no house, which is most of them.
    pub family: String,
    /// Contrast floor for token text against whatever it is drawn on, as a WCAG
    /// 2.1 ratio. 4.5 is the standard for body text; a diff wants its comments to
    /// recede, so the shipped themes sit at 3.5 — legible, still quiet. A colour
    /// that already clears the floor is never touched.
    pub min_contrast: f32,
    /// Contrast floor for the furniture — line numbers and the hunk markers —
    /// against whatever row background they land on.
    ///
    /// Lower than [`Theme::min_contrast`] on purpose, and it is the difference
    /// between reading and glancing: body text is read continuously and takes
    /// the 3.5 floor, whereas a line number is looked up once and should recede
    /// the rest of the time. 3.0 is the WCAG floor for non-body text, and it is
    /// what stops the previous state of this: `gutter_fg` measured **2.05:1** on
    /// a context row and **1.60:1** on a moved one, because the resolution ran
    /// for syntax tokens and nothing else.
    pub min_furniture: f32,
    /// Indexed by [`Kind::index`], not matched: the render path does this per
    /// token run.
    syntax: [Style; Kind::COUNT],
    pub diff: DiffPalette,
    pub markdown: MarkdownPalette,
    pub chrome: ChromePalette,
    /// Cycled per graph lane, and per author for the initials column. Any
    /// length; the drawing code takes them modulo.
    pub lanes: Vec<Rgb>,
    pub lane_overflow: Rgb,
    pub authors: Vec<Rgb>,
    /// `syntax` resolved against every [`Surface`], filled by [`Theme::rebuild`].
    /// Resolving costs a handful of `powf` per entry and `render` asks for one of
    /// these per run per visible row per frame, so it is computed once.
    resolved: Vec<Style>,
    /// `diff.gutter_fg` resolved against every [`Surface`], for the same reason
    /// and by the same code. Indexed by [`Surface::index`].
    gutter: [Rgb; Surface::COUNT],
    /// `markdown.marker` resolved against every [`Surface`], for the same reason
    /// again: a bullet is furniture drawn on whichever row the prose landed on,
    /// and the raw value measured **2.27:1** on a changed word in the shipped
    /// dark theme — a glyph standing in for a marker that is no longer there,
    /// and now not there either. Indexed by [`Surface::index`].
    marker: [Rgb; Surface::COUNT],
    /// `chrome.dim` resolved against every [`Surface`], for the reason the
    /// strips are surfaces at all: raw, `dim` is chrome *text* — a picker's
    /// value, a pane's name, the hints' labels — and it clears the text floor
    /// on `chrome.bg` alone (3.53 in the shipped dark theme, 3.55 in the
    /// light, 3.52 in slate). On the title strip it measures 3.37, on the
    /// status bar 3.40, on a selected row 2.97, and a strip's background is
    /// as static as a row's: whoever paints it knows which one it is.
    /// Indexed by [`Surface::index`].
    dim: [Rgb; Surface::COUNT],
}

impl Default for Theme {
    fn default() -> Self {
        Self::dark()
    }
}

/// One guide-v2 palette, exactly as the reference defines it.
///
/// The reference names a theme with these twenty-two colours and no more; see
/// [`Theme::from_guide`] for the one place they become a [`Theme`]. A palette
/// is data, so adding one is a function that fills this in and one line in
/// [`Themes::builtin`].
#[derive(Debug, Clone, Copy)]
pub struct GuidePalette {
    pub name: &'static str,
    pub label: &'static str,
    pub family: &'static str,
    /// The window's main ground — the diff, the inspector, the sidebar and the
    /// modal fill. The reference tints its sidebar a hair off the surface; the
    /// desktop's sidebar is the surface, so that tint is not carried.
    pub surface: Rgb,
    /// The title strip and the status bar.
    pub toolbar: Rgb,
    /// A chip or pill one step above the strip it sits on.
    pub raised: Rgb,
    /// Every hairline.
    pub line: Rgb,
    /// Primary text.
    pub text: Rgb,
    /// Secondary text, placeholders and the hunk marker.
    pub muted: Rgb,
    /// Selection ink and the primary action's fill.
    pub accent: Rgb,
    /// The row the keyboard is on.
    pub selected: Rgb,
    /// Unchanged diff text.
    pub code: Rgb,
    /// An added line's background.
    pub add: Rgb,
    /// A removed line's background.
    pub del: Rgb,
    /// Added text, and the `+` counts.
    pub green: Rgb,
    /// Removed text, and the `−` counts.
    pub red: Rgb,
    /// The third signal colour: constants, numbers, warnings.
    pub warn: Rgb,
    /// The hunk header's band.
    pub hunk: Rgb,
    /// Line numbers.
    pub gutter: Rgb,
    /// The one token colour the reference highlights with.
    pub syntax: Rgb,
}

impl Theme {
    /// The warm, low-contrast dark theme the app opens in. Desaturated on
    /// purpose: the add/remove background already says a line changed, so
    /// syntax colour is here to give the eye structure, not to compete.
    pub fn dark() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0xa39c93); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x615a52).italic());
        set(Str, Style::fg(0x9aab7d));
        set(Number, Style::fg(0xc2a06a));
        set(Keyword, Style::fg(0xa88fb5));
        set(Type, Style::fg(0x86a6bd));
        set(Constant, Style::fg(0xd0b48a));
        set(Func, Style::fg(0xd9c98f));
        set(Property, Style::fg(0xb5aea5));
        set(Heading, Style::fg(0xe8e3dc).bold());
        set(Strong, Style::fg(0xd8d2ca).bold());
        set(Emphasis, Style::fg(0xc9c2b9).italic());
        set(Link, Style::fg(0x7fa2bd));

        Self {
            name: "dark".into(),
            label: "Dark".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0x231e1a,
                file_fg: 0xe8e3dc,
                adds_fg: 0x6fbf73,
                dels_fg: 0xd4736b,
                hunk_bg: 0x15181d,
                hunk_fg: 0x7d8fa8,
                gutter_fg: 0x4a4540,
                rule: 0x332c28,
                context_bg: 0x0e0d0c,
                context_fg: 0xa39c93,
                added_bg: 0x16241a,
                added_fg: 0x9dc79b,
                // The word-level emphasis is roughly double the line tint's
                // step, on purpose: the line says "changed", the word says
                // "here", and when the two whisper at the same volume the
                // intraline pass may as well not have run. The resolver
                // re-lightens any token that lands on these.
                added_word_bg: 0x385b37,
                removed_bg: 0x2a1917,
                removed_fg: 0xd4a09a,
                removed_word_bg: 0x63322c,
                moved_removed_bg: 0x191d28,
                moved_added_bg: 0x1d2636,
                absent_bg: 0x070605,
            },
            // Quieter than the syntax palette on purpose: this is punctuation
            // the reader should be able to ignore, standing in for punctuation
            // that is no longer on the row.
            markdown: MarkdownPalette {
                code_bar: 0x35302b,
                quote_bar: 0x4d5f6b,
                marker: 0x6e6862,
                rule: 0x3a352f,
            },
            chrome: ChromePalette {
                bg: 0x0e0d0c,
                fg: 0xe8e3dc,
                dim: 0x6e6862,
                faint: 0x4a4540,
                accent: 0xdfa851,
                title_bg: 0x151312,
                status_bg: 0x131211,
                border: 0x282320,
                raised: 0x1c1a18,
                keycap: 0x2c2925,
                selection_bg: 0x241f1a,
                selected_bg: 0x2f3b4a,
                error: 0xd4736b,
            },
            lanes: vec![0xdfa851, 0x6f9ecf, 0xa983c9, 0x5fa8a0, 0xc97d6f, 0x8fb35e],
            lane_overflow: 0x453f39,
            // Muted enough to stay out of the graph's way — these sit inches
            // from the lane colours and must not be mistaken for them.
            authors: vec![0x9c8a6b, 0x6f8296, 0x8b7a96, 0x6b8f88, 0x9c7f75, 0x7d8a6b],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// The same theme on paper.
    ///
    /// Not an inversion — a palette that reads well on near-black inverts into a
    /// set of pastels nothing can be drawn on. What is carried across is the
    /// *ratios*: every background here sits the same WCAG step from its context
    /// row as the dark theme's does, and every foreground the same step from what
    /// it lands on, so the hierarchy a reader learns in one is the hierarchy they
    /// get in the other. `docs/measurements.md` has the table both were built to.
    ///
    /// Two numbers are deliberately not carried across, and both are the same
    /// point about a light background:
    ///
    /// - **The accent is 5.2:1, not 9.1:1.** Contrast against paper is darkness,
    ///   and an amber taken to 9:1 is a brown. Loud enough to find, saturated
    ///   enough to still be the accent.
    /// - **`absent_bg` is 1.51:1 from the context row**, where the dark theme's
    ///   is 1.04:1. The comparison that decides it is the one against the row
    ///   *opposite* — 1.25:1 on an addition, in both themes — and on paper there
    ///   is no room left above the background, so it has to come from below.
    pub fn light() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0x58524c); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x9b9186).italic());
        set(Str, Style::fg(0x26662f));
        set(Number, Style::fg(0x814e0c));
        set(Keyword, Style::fg(0x734ca2));
        set(Type, Style::fg(0x245e87));
        set(Constant, Style::fg(0x754c16));
        set(Func, Style::fg(0x644c0e));
        set(Property, Style::fg(0x514c44));
        set(Heading, Style::fg(0x2a2722).bold());
        set(Strong, Style::fg(0x3c3730).bold());
        set(Emphasis, Style::fg(0x474138).italic());
        set(Link, Style::fg(0x245e87));

        Self {
            name: "light".into(),
            label: "Light".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0xe9e5dc,
                file_fg: 0x23201c,
                adds_fg: 0x26642f,
                dels_fg: 0xaa3623,
                hunk_bg: 0xf3f2ed,
                hunk_fg: 0x4c627b,
                gutter_fg: 0xb4afa7,
                rule: 0xd8d0c5,
                context_bg: 0xfaf7f1,
                context_fg: 0x58524c,
                added_bg: 0xdde5d7,
                added_fg: 0x1a4520,
                added_word_bg: 0xb8cfb5,
                removed_bg: 0xf3e4dc,
                removed_fg: 0x82291a,
                removed_word_bg: 0xecd0c7,
                // Lavender, for the reason the dark theme's are blue-grey: the
                // two hues a diff already owns are green and red, and a moved
                // block has to recede from both rather than join one.
                moved_removed_bg: 0xe9e6ed,
                moved_added_bg: 0xdcdaea,
                absent_bg: 0xd0cbc3,
            },
            markdown: MarkdownPalette {
                code_bar: 0xd3ccc0,
                quote_bar: 0x6a97b6,
                marker: 0x89827a,
                rule: 0xcec5b8,
            },
            chrome: ChromePalette {
                bg: 0xfaf7f1,
                fg: 0x23201c,
                dim: 0x89827a,
                faint: 0xb4afa7,
                accent: 0x9a5809,
                title_bg: 0xf5f1eb,
                status_bg: 0xf6f3ec,
                border: 0xe4ded5,
                // Raised goes *darker* on paper — elevation on a light ground
                // is a shadow, not a shine.
                raised: 0xece7dd,
                keycap: 0xe0dacd,
                selection_bg: 0xede4d0,
                selected_bg: 0xaac2e4,
                error: 0xab3623,
            },
            lanes: vec![0x9a5c0e, 0x2c709f, 0x7e5aaa, 0x29776e, 0xa6533b, 0x57732c],
            lane_overflow: 0xbbb7b0,
            authors: vec![0x8a7040, 0x577891, 0x816b99, 0x447e73, 0x95695b, 0x6a7a40],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// Cool where [`Theme::dark`] is warm, and built to the same ratios.
    ///
    /// It exists because "warm dark" is a taste and not a default, and because a
    /// registry with one dark theme in it proves nothing. The one structural
    /// difference is the moved block: blue-grey is what the *background* is here,
    /// so a moved row that borrowed it would be invisible, and it is violet
    /// instead. That is the whole argument for a theme being data — the hue a
    /// colour has to avoid is a property of the theme, not of the diff.
    pub fn slate() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0x95a2ae); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x555f6c).italic());
        set(Str, Style::fg(0x79b692));
        set(Number, Style::fg(0xc4a377));
        set(Keyword, Style::fg(0xb08dd1));
        set(Type, Style::fg(0x7babcf));
        set(Constant, Style::fg(0xd5b88a));
        set(Func, Style::fg(0xcbd393));
        set(Property, Style::fg(0xaab3bd));
        set(Heading, Style::fg(0xe3e9ef).bold());
        set(Strong, Style::fg(0xcfd8e0).bold());
        set(Emphasis, Style::fg(0xbfc8d2).italic());
        set(Link, Style::fg(0x78a6ca));

        Self {
            name: "slate".into(),
            label: "Slate".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0x1d242b,
                file_fg: 0xe3e9ef,
                adds_fg: 0x39ae7a,
                dels_fg: 0xf06671,
                hunk_bg: 0x131820,
                hunk_fg: 0x7d92ab,
                gutter_fg: 0x404a54,
                rule: 0x2a313b,
                context_bg: 0x0f1319,
                context_fg: 0x95a2ae,
                added_bg: 0x152826,
                added_fg: 0x78d2aa,
                added_word_bg: 0x1b3d33,
                removed_bg: 0x2c1d23,
                removed_fg: 0xf4969d,
                removed_word_bg: 0x42252b,
                moved_removed_bg: 0x1e1e32,
                moved_added_bg: 0x282542,
                absent_bg: 0x0b0f13,
            },
            markdown: MarkdownPalette {
                code_bar: 0x2c353e,
                quote_bar: 0x36657f,
                marker: 0x616d79,
                rule: 0x303944,
            },
            chrome: ChromePalette {
                bg: 0x0f1319,
                fg: 0xe3e9ef,
                dim: 0x616d79,
                faint: 0x404a54,
                accent: 0x77bfdf,
                title_bg: 0x14181f,
                status_bg: 0x13171e,
                border: 0x212730,
                raised: 0x1c232e,
                keycap: 0x29323f,
                selection_bg: 0x18252e,
                selected_bg: 0x20405b,
                error: 0xef6470,
            },
            lanes: vec![0x77bfdf, 0x66ab87, 0xaa88ca, 0x55ada7, 0xf06873, 0xa9af78],
            lane_overflow: 0x3a444d,
            authors: vec![0x6d94b1, 0x658b84, 0x887f9f, 0x619494, 0xa28087, 0x798f6c],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// The desktop window's own palette: the v3 design's cool neutral greys,
    /// one teal accent, and a desaturated syntax set that sits under the diff
    /// tints rather than competing with them.
    ///
    /// The design's diff rows are tinted, not coloured: the text on an added or
    /// removed line stays the body grey, and the syntax pass and the changed
    /// word carry the emphasis. So `added_fg` and `removed_fg` are the context
    /// ink, and the word backgrounds are the step that says "here".
    pub fn studio() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0xc9ccd0); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x6f757c).italic());
        set(Str, Style::fg(0xa6cf98));
        set(Number, Style::fg(0xe3b07a));
        set(Keyword, Style::fg(0x9db4f5));
        set(Type, Style::fg(0x7cc7c4));
        set(Constant, Style::fg(0xe3b07a));
        set(Func, Style::fg(0xe6cf9a));
        set(Property, Style::fg(0xc0c4c9));
        set(Heading, Style::fg(0xf4f5f6).bold());
        set(Strong, Style::fg(0xe6e7e8).bold());
        set(Emphasis, Style::fg(0xc9ccd0).italic());
        set(Link, Style::fg(0x9db4f5));

        Self {
            name: "studio".into(),
            label: "Studio".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0x222428,
                file_fg: 0xe6e7e8,
                adds_fg: 0x7fd19b,
                dels_fg: 0xf0938a,
                hunk_bg: 0x15161a,
                hunk_fg: 0x9ba0a6,
                gutter_fg: 0x666b71,
                rule: 0x25272b,
                context_bg: 0x111214,
                context_fg: 0xc9ccd0,
                added_bg: 0x13281f,
                added_fg: 0xc9ccd0,
                added_word_bg: 0x245a40,
                removed_bg: 0x2c1719,
                removed_fg: 0xc9ccd0,
                removed_word_bg: 0x5e2a28,
                moved_removed_bg: 0x1b2030,
                moved_added_bg: 0x1d2a3d,
                absent_bg: 0x0c0d0e,
            },
            markdown: MarkdownPalette {
                code_bar: 0x2e3135,
                quote_bar: 0x2a3550,
                marker: 0x6b7076,
                rule: 0x25272b,
            },
            chrome: ChromePalette {
                bg: 0x0c0d0e,
                fg: 0xe6e7e8,
                dim: 0x9ba0a6,
                faint: 0x666b71,
                accent: 0x5cbfa9,
                title_bg: 0x111214,
                status_bg: 0x0f1012,
                border: 0x222427,
                raised: 0x1a1c1f,
                keycap: 0x2a2d31,
                selection_bg: 0x1d1f22,
                selected_bg: 0x1b2c40,
                error: 0xf0938a,
            },
            lanes: vec![0x5cbfa9, 0x9db4f5, 0xb8adff, 0xe8b878, 0xf0938a, 0x7fd19b],
            lane_overflow: 0x3a3d42,
            authors: vec![0x6fa89a, 0x8193c4, 0x9a90c9, 0xb89a72, 0xb87d78, 0x74a888],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// Gruvbox dark: warm retro groove.
    ///
    /// The same ratios as [`Theme::dark`], hue for hue — `file_bg` a visible
    /// step above context, the hunk a smaller one, the changed-word background
    /// roughly double the line tint's step. The one place upstream's numbers
    /// could not be kept is the error ink: bright gruvbox red clears the text
    /// floor on the chrome strips but not on the lighter cursor row, so it is
    /// the lightened red, while the diff rows keep the canonical one.
    pub fn gruvbox() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0xa89984); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x928374).italic());
        set(Str, Style::fg(0xb8bb26));
        set(Number, Style::fg(0xfe8019));
        set(Keyword, Style::fg(0xfb4934));
        set(Type, Style::fg(0xfabd2f));
        set(Constant, Style::fg(0xd3869b));
        set(Func, Style::fg(0x8ec07c));
        set(Property, Style::fg(0x83a598));
        set(Heading, Style::fg(0xebdbb2).bold());
        set(Strong, Style::fg(0xd5c4a1).bold());
        set(Emphasis, Style::fg(0xa89984).italic());
        set(Link, Style::fg(0x83a598));

        Self {
            name: "gruvbox".into(),
            label: "Gruvbox".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0x3c3836,
                file_fg: 0xebdbb2,
                adds_fg: 0xb8bb26,
                dels_fg: 0xfb4934,
                hunk_bg: 0x2c2826,
                hunk_fg: 0x83a598,
                gutter_fg: 0x665c54,
                rule: 0x504945,
                context_bg: 0x282828,
                context_fg: 0xa89984,
                added_bg: 0x333a29,
                added_fg: 0xb8bb26,
                added_word_bg: 0x5b6337,
                removed_bg: 0x3d2a26,
                removed_fg: 0xfb4934,
                removed_word_bg: 0x6b3a32,
                moved_removed_bg: 0x2c2f3a,
                moved_added_bg: 0x323949,
                absent_bg: 0x1d2021,
            },
            markdown: MarkdownPalette {
                code_bar: 0x504945,
                quote_bar: 0x458588,
                marker: 0x928374,
                rule: 0x504945,
            },
            chrome: ChromePalette {
                bg: 0x282828,
                fg: 0xebdbb2,
                dim: 0x928374,
                faint: 0x665c54,
                accent: 0xfabd2f,
                title_bg: 0x2e2a26,
                status_bg: 0x2b2825,
                border: 0x504945,
                raised: 0x3c3836,
                keycap: 0x504945,
                selection_bg: 0x32302c,
                selected_bg: 0x3c4a55,
                error: 0xfb4934,
            },
            lanes: vec![0xfb4934, 0xb8bb26, 0xfabd2f, 0x83a598, 0xd3869b, 0x8ec07c],
            lane_overflow: 0x665c54,
            authors: vec![0xa89984, 0x928374, 0xb0a090, 0x8a9a7b, 0x9a8a7a, 0x7b8a6d],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// Catppuccin Mocha: cool lavender dark.
    ///
    /// Ported the same way — dark's ratios, Mocha's hues. `crust` is the absent
    /// cell, `surface0` the file step, `surface1` the text selection: the
    /// palette already names the hierarchy, so the mapping is mostly reading.
    pub fn catppuccin() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0xa6adc8); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x6c7086).italic());
        set(Str, Style::fg(0xa6e3a1));
        set(Number, Style::fg(0xfab387));
        set(Keyword, Style::fg(0xcba6f7));
        set(Type, Style::fg(0x89dceb));
        set(Constant, Style::fg(0xf9e2af));
        set(Func, Style::fg(0x89b4fa));
        set(Property, Style::fg(0x94e2d5));
        set(Heading, Style::fg(0xcdd6f4).bold());
        set(Strong, Style::fg(0xbac2de).bold());
        set(Emphasis, Style::fg(0xa6adc8).italic());
        set(Link, Style::fg(0x74c7ec));

        Self {
            name: "catppuccin-mocha".into(),
            label: "Catppuccin Mocha".into(),
            family: "Catppuccin".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0x313244,
                file_fg: 0xcdd6f4,
                adds_fg: 0xa6e3a1,
                dels_fg: 0xf38ba8,
                hunk_bg: 0x23232f,
                hunk_fg: 0x7f849c,
                gutter_fg: 0x585b70,
                rule: 0x45475a,
                context_bg: 0x1e1e2e,
                context_fg: 0xa6adc8,
                added_bg: 0x243028,
                added_fg: 0xa6e3a1,
                added_word_bg: 0x3d5a47,
                removed_bg: 0x30232e,
                removed_fg: 0xf38ba8,
                removed_word_bg: 0x5c3547,
                moved_removed_bg: 0x23273f,
                moved_added_bg: 0x2a3049,
                absent_bg: 0x11111b,
            },
            markdown: MarkdownPalette {
                code_bar: 0x45475a,
                quote_bar: 0x74c7ec,
                marker: 0x7f849c,
                rule: 0x313244,
            },
            chrome: ChromePalette {
                bg: 0x1e1e2e,
                fg: 0xcdd6f4,
                dim: 0x7f849c,
                faint: 0x585b70,
                accent: 0xfab387,
                title_bg: 0x232336,
                status_bg: 0x201f31,
                border: 0x2a2b3f,
                raised: 0x313244,
                keycap: 0x45475a,
                selection_bg: 0x313244,
                selected_bg: 0x45475a,
                error: 0xf38ba8,
            },
            lanes: vec![0xfab387, 0xa6e3a1, 0x89b4fa, 0xcba6f7, 0xf5c2e7, 0x94e2d5],
            lane_overflow: 0x585b70,
            authors: vec![0x9399b2, 0x7f849c, 0xa6adc8, 0xbac2de, 0xeba0ac, 0xf2cdcd],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// Tokyo Night: deep blue dark.
    ///
    /// Same port. The background is already blue, so the moved blocks lean
    /// violet rather than borrowing it — the reason `slate`'s are violet too.
    /// Upstream's comment grey is the chrome `dim`, and raw it sits under the
    /// furniture floor on the strips — `rebuild` lifts it toward white there
    /// and it keeps the hue, which is what the resolver is for.
    pub fn tokyo_night() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0xa9b1d6); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x565f89).italic());
        set(Str, Style::fg(0x9ece6a));
        set(Number, Style::fg(0xff9e64));
        set(Keyword, Style::fg(0xbb9af7));
        set(Type, Style::fg(0x7dcfff));
        set(Constant, Style::fg(0xe0af68));
        set(Func, Style::fg(0x7aa2f7));
        set(Property, Style::fg(0x73daca));
        set(Heading, Style::fg(0xc0caf5).bold());
        set(Strong, Style::fg(0xa9b1d6).bold());
        set(Emphasis, Style::fg(0x9aa5ce).italic());
        set(Link, Style::fg(0x7aa2f7));

        Self {
            name: "tokyo-night".into(),
            label: "Tokyo Night".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0x27283b,
                file_fg: 0xc0caf5,
                adds_fg: 0x9ece6a,
                dels_fg: 0xf7768e,
                hunk_bg: 0x1e202e,
                hunk_fg: 0x565f89,
                gutter_fg: 0x3b4261,
                rule: 0x292e42,
                context_bg: 0x1a1b26,
                context_fg: 0xa9b1d6,
                added_bg: 0x213026,
                added_fg: 0x9ece6a,
                added_word_bg: 0x385239,
                removed_bg: 0x2c2129,
                removed_fg: 0xf7768e,
                removed_word_bg: 0x4f2d3a,
                moved_removed_bg: 0x23233d,
                moved_added_bg: 0x2b2a4a,
                absent_bg: 0x16161e,
            },
            markdown: MarkdownPalette {
                code_bar: 0x3b4261,
                quote_bar: 0x7aa2f7,
                marker: 0x565f89,
                rule: 0x292e42,
            },
            chrome: ChromePalette {
                bg: 0x1a1b26,
                fg: 0xc0caf5,
                dim: 0x565f89,
                faint: 0x3b4261,
                accent: 0x7aa2f7,
                title_bg: 0x1f2030,
                status_bg: 0x1e1f2d,
                border: 0x24283b,
                raised: 0x292e42,
                keycap: 0x3b4261,
                selection_bg: 0x292e42,
                selected_bg: 0x283457,
                error: 0xf7768e,
            },
            lanes: vec![0x7aa2f7, 0x7dcfff, 0x9ece6a, 0xbb9af7, 0xf7768e, 0xe0af68],
            lane_overflow: 0x3b4261,
            authors: vec![0x737aa2, 0x5d6390, 0x4e5579, 0x6f7bb5, 0x7d7fa8, 0x5a6b8a],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// Rosé Pine: dark plum.
    ///
    /// Same port. `pine` is the keyword hue upstream, but at full strength it
    /// sits under the text floor on this ground — `rebuild` lifts it toward
    /// white and it keeps the hue, which is what the resolver is for.
    pub fn rose_pine() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0x908caa); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x6e6a86).italic());
        set(Str, Style::fg(0xf6c177));
        set(Number, Style::fg(0xebbcba));
        set(Keyword, Style::fg(0x31748f));
        set(Type, Style::fg(0x9ccfd8));
        set(Constant, Style::fg(0xc4a7e7));
        set(Func, Style::fg(0xeb6f92));
        set(Property, Style::fg(0x908caa));
        set(Heading, Style::fg(0xe0def4).bold());
        set(Strong, Style::fg(0xebbcba).bold());
        set(Emphasis, Style::fg(0x908caa).italic());
        set(Link, Style::fg(0x31748f));

        Self {
            name: "rose-pine".into(),
            label: "Rosé Pine".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0x2a2837,
                file_fg: 0xe0def4,
                adds_fg: 0x9ccfd8,
                dels_fg: 0xeb6f92,
                hunk_bg: 0x1d1b2a,
                hunk_fg: 0x6e6a86,
                gutter_fg: 0x6e6a86,
                rule: 0x26233a,
                context_bg: 0x191724,
                context_fg: 0x908caa,
                added_bg: 0x1e2a2e,
                added_fg: 0x9ccfd8,
                added_word_bg: 0x2f4a4e,
                removed_bg: 0x2a1f2a,
                removed_fg: 0xeb6f92,
                removed_word_bg: 0x523044,
                moved_removed_bg: 0x232033,
                moved_added_bg: 0x2c2a44,
                absent_bg: 0x12111c,
            },
            markdown: MarkdownPalette {
                code_bar: 0x403d52,
                quote_bar: 0x9ccfd8,
                marker: 0x6e6a86,
                rule: 0x26233a,
            },
            chrome: ChromePalette {
                bg: 0x191724,
                fg: 0xe0def4,
                dim: 0x908caa,
                faint: 0x6e6a86,
                accent: 0xf6c177,
                title_bg: 0x1f1d2e,
                status_bg: 0x1c1a2b,
                border: 0x26233a,
                raised: 0x2a2837,
                keycap: 0x403d52,
                selection_bg: 0x26233a,
                selected_bg: 0x403d52,
                error: 0xeb6f92,
            },
            lanes: vec![0xeb6f92, 0xf6c177, 0xebbcba, 0x9ccfd8, 0xc4a7e7, 0x31748f],
            lane_overflow: 0x6e6a86,
            authors: vec![0x908caa, 0x6e6a86, 0xa8a3b8, 0x7d7a99, 0x9c8a9c, 0x8a8296],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// The guide-v2 workspace on paper: subdued neutral surfaces, green
    /// selection, teal accent.
    ///
    /// Built like [`Theme::light`] — what carries across is the *ratios*, not
    /// the hues. The guide reference names its own hexes
    /// (`artifacts/guide-v2/src/style.css`: `--surface #fff`,
    /// `--sidebar #f5f5f3`, `--toolbar #fafaf9`, `--line #e5e7e6`,
    /// `--text #282d31`, `--muted #737b7e`, `--accent #216e61`,
    /// `--selected #e3eee9`, `--add #edf6ee`, `--del #fbefed`,
    /// `--hunk #f5f7f8`); those are design targets, and every value below is
    /// the nearest colour that also clears the floors — `min_contrast` 3.5
    /// for text, `min_furniture` 3.0 — via `readable()` on all 11 surfaces.
    /// The token hues are light()'s, proven on paper: the reference specifies
    /// chrome and diff grounds but no syntax palette, and inventing eleven
    /// unmeasured token colours is how a theme ships illegible.
    ///
    /// Two deliberate carries from the reference:
    ///
    /// - **Green selection.** `selection_bg` is the guide's `--selected`
    ///   `#e3eee9` — the keyboard row reads green, which is the workspace's
    ///   signature. Mouse-selected *text* keeps a cool blue
    ///   (`selected_bg`), because a green wash over green added rows would
    ///   erase what the row says about itself.
    /// - **Teal accent.** `--accent #216e61` clears the text floor raw on
    ///   every chrome ground including the green selection, so branch and
    ///   status ink needs no lifting.
    pub fn guide() -> Self {
        use Kind::*;
        let mut syntax = [Style::fg(0x3a4045); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(0x8a9294).italic());
        set(Str, Style::fg(0x26662f));
        set(Number, Style::fg(0x814e0c));
        set(Keyword, Style::fg(0x1f5f55));
        set(Type, Style::fg(0x245e87));
        set(Constant, Style::fg(0x754c16));
        set(Func, Style::fg(0x644c0e));
        set(Property, Style::fg(0x514c44));
        set(Heading, Style::fg(0x282d31).bold());
        set(Strong, Style::fg(0x33383c).bold());
        set(Emphasis, Style::fg(0x3f4448).italic());
        set(Link, Style::fg(0x245e87));

        Self {
            name: "guide".into(),
            label: "Guide".into(),
            family: "gitten".into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: 0xececea,
                file_fg: 0x282d31,
                adds_fg: 0x367448,
                dels_fg: 0xa84d45,
                hunk_bg: 0xf5f7f8,
                hunk_fg: 0x5a6b70,
                gutter_fg: 0xb9bcba,
                rule: 0xe5e7e6,
                context_bg: 0xffffff,
                context_fg: 0x3a4045,
                added_bg: 0xedf6ee,
                added_fg: 0x1f5233,
                // Double the line tint's step, like every shipped theme:
                // the line says "changed", the word says "here".
                added_word_bg: 0xc4e2c9,
                removed_bg: 0xfbefed,
                removed_fg: 0x7e322b,
                removed_word_bg: 0xf2d2cd,
                // Lavender, for light()'s reason: the two hues a diff owns
                // are green and red, and a moved block must recede from both.
                moved_removed_bg: 0xe9e6ed,
                moved_added_bg: 0xdcdaea,
                absent_bg: 0xd8d8d4,
            },
            markdown: MarkdownPalette {
                code_bar: 0xd5d8d5,
                quote_bar: 0x4d8a7d,
                marker: 0x737b7e,
                rule: 0xe0e2e0,
            },
            chrome: ChromePalette {
                bg: 0xf5f5f3,
                fg: 0x282d31,
                dim: 0x737b7e,
                faint: 0xb9bcba,
                accent: 0x216e61,
                title_bg: 0xfafaf9,
                status_bg: 0xf6f6f4,
                border: 0xe5e7e6,
                // Raised goes *darker* on paper — elevation on a light
                // ground is a shadow, not a shine.
                raised: 0xececea,
                keycap: 0xe0e0dc,
                selection_bg: 0xe3eee9,
                selected_bg: 0xaec6e6,
                error: 0xa84d45,
            },
            lanes: vec![0x1f5f55, 0x2c709f, 0x7e5aaa, 0x29776e, 0xa6533b, 0x57732c],
            lane_overflow: 0xbbb7b0,
            authors: vec![0x8a7040, 0x577891, 0x816b99, 0x447e73, 0x95695b, 0x6a7a40],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// A theme from one guide-v2 palette.
    ///
    /// The reference (`artifacts/guide-v2`) defines a theme as a flat table of
    /// CSS variables and nothing else. [`GuidePalette`] is that table as `core`
    /// data; this is the one mapping onto the desktop's richer [`Theme`], so a
    /// palette is added by writing twenty-two colours rather than by copying the
    /// derivation below.
    ///
    /// The chrome and diff surfaces are the reference's own hexes. Everything
    /// the reference does not name — the word-level row tints, the moved blocks,
    /// the absent half of a split row, the resolved syntax and dim tables — is
    /// derived here with the same ratios the hand-built themes use, because a
    /// theme that only a browser can read is a theme the window cannot open.
    pub fn from_guide(p: GuidePalette) -> Self {
        use Kind::*;
        let dark = luminance(p.surface) < 0.35;
        let toward = match dark {
            true => 0xffffff,
            false => 0x000000,
        };
        // One step off the ground, in the direction elevation goes: lighter on
        // a dark theme, darker on paper.
        let step = |from: Rgb, t: f32| mix(from, toward, t);

        // The chrome inks the contrast floors are measured on. Resolving here
        // — rather than at every render — keeps a palette's raw accent from
        // shipping illegible on its own selection wash.
        let chrome_bgs = [p.surface, p.toolbar, p.toolbar, p.selected];
        let clear = |c: Rgb| chrome_bgs.iter().fold(c, |c, bg| readable(c, *bg, 3.5));
        let fg = clear(p.text);
        let accent = clear(p.accent);
        let error = clear(p.red);

        // A palette may legitimately use pure black ink (VS Code Light+, IntelliJ
        // Light). `Style::fg(0)` is also what an unset entry looks like, so the
        // one-bit nudge keeps the "every class was assigned" sentinel honest
        // without a visible change.
        let ink = |c: Rgb| c.max(1);
        let mut syntax = [Style::fg(ink(p.code)); Kind::COUNT];
        let mut set = |k: Kind, s: Style| syntax[k.index()] = s;
        set(Comment, Style::fg(ink(p.muted)).italic());
        set(Str, Style::fg(ink(p.green)));
        set(Number, Style::fg(ink(p.warn)));
        set(Keyword, Style::fg(ink(p.syntax)));
        set(Type, Style::fg(ink(p.accent)));
        set(Constant, Style::fg(ink(p.warn)));
        set(Func, Style::fg(ink(p.accent)));
        set(Property, Style::fg(ink(p.code)));
        set(Heading, Style::fg(ink(p.text)).bold());
        set(Strong, Style::fg(ink(p.text)).bold());
        set(Emphasis, Style::fg(ink(p.code)).italic());
        set(Link, Style::fg(ink(p.accent)));

        // The word tint is roughly double the line tint's step, the same
        // reading-vs-glancing split every hand-built theme keeps.
        let added_word_bg = mix(p.add, p.green, 0.22);
        let removed_word_bg = mix(p.del, p.red, 0.22);
        let moved_removed_bg = mix(p.surface, p.accent, 0.10);
        let moved_added_bg = mix(p.surface, p.accent, 0.16);
        let absent_bg = step(
            p.surface,
            match dark {
                true => 0.45,
                false => 0.15,
            },
        );
        let added_fg = readable(readable(p.green, p.add, 3.5), moved_added_bg, 3.5);
        let removed_fg = readable(readable(p.red, p.del, 3.5), moved_removed_bg, 3.5);
        let context_fg = readable(p.code, p.surface, 3.5);

        Self {
            name: p.name.into(),
            label: p.label.into(),
            family: p.family.into(),
            min_contrast: 3.5,
            min_furniture: 3.0,
            syntax,
            diff: DiffPalette {
                file_bg: step(p.surface, 0.10),
                file_fg: p.text,
                adds_fg: p.green,
                dels_fg: p.red,
                hunk_bg: p.hunk,
                hunk_fg: p.muted,
                gutter_fg: p.gutter,
                rule: p.line,
                context_bg: p.surface,
                context_fg,
                added_bg: p.add,
                added_fg,
                added_word_bg,
                removed_bg: p.del,
                removed_fg,
                removed_word_bg,
                moved_removed_bg,
                moved_added_bg,
                absent_bg,
            },
            markdown: MarkdownPalette {
                code_bar: p.line,
                quote_bar: p.accent,
                marker: p.muted,
                rule: p.line,
            },
            chrome: ChromePalette {
                bg: p.surface,
                fg,
                dim: p.muted,
                faint: p.gutter,
                accent,
                title_bg: p.toolbar,
                status_bg: p.toolbar,
                border: p.line,
                raised: p.raised,
                keycap: mix(p.raised, p.line, 0.5),
                selection_bg: p.selected,
                selected_bg: mix(p.surface, p.accent, 0.30),
                error,
            },
            lanes: vec![
                p.accent,
                p.green,
                p.warn,
                p.syntax,
                p.red,
                mix(p.accent, p.green, 0.5),
            ],
            lane_overflow: p.gutter,
            authors: vec![
                mix(p.text, p.surface, 0.35),
                mix(p.accent, p.surface, 0.35),
                mix(p.green, p.surface, 0.35),
                mix(p.red, p.surface, 0.35),
                mix(p.warn, p.surface, 0.35),
                mix(p.syntax, p.surface, 0.35),
            ],
            resolved: Vec::new(),
            gutter: [0; Surface::COUNT],
            marker: [0; Surface::COUNT],
            dim: [0; Surface::COUNT],
        }
        .rebuilt()
    }

    /// Vercel's Geist dark: true black ground, blue accent, magenta syntax.
    pub fn vercel() -> Self {
        Self::from_guide(GuidePalette {
            name: "vercel",
            label: "Vercel",
            family: "Geist",
            surface: 0x0b0b0b,
            toolbar: 0x0a0a0a,
            raised: 0x1a1a1a,
            line: 0x2a2a2a,
            text: 0xededed,
            muted: 0x888888,
            accent: 0x3b82f6,
            selected: 0x0d2847,
            code: 0xd4d4d4,
            add: 0x0e2318,
            del: 0x2a1414,
            green: 0x4ade80,
            red: 0xf87171,
            warn: 0xf5a623,
            hunk: 0x131313,
            gutter: 0x666666,
            syntax: 0xff0080,
        })
    }

    /// Dracula Pro: the plum-and-violet house palette.
    pub fn dracula_pro() -> Self {
        Self::from_guide(GuidePalette {
            name: "dracula-pro",
            label: "Dracula Pro",
            family: "Dracula",
            surface: 0x282a36,
            toolbar: 0x21222c,
            raised: 0x343746,
            line: 0x44475a,
            text: 0xf8f8f2,
            muted: 0xa8b0d6,
            accent: 0xbd93f9,
            selected: 0x44475a,
            code: 0xf8f8f2,
            add: 0x2d4a34,
            del: 0x4a2a34,
            green: 0x50fa7b,
            red: 0xff5555,
            warn: 0xf1fa8c,
            hunk: 0x21222c,
            gutter: 0x7c88b8,
            syntax: 0xff79c6,
        })
    }

    /// Catppuccin Latte: Mocha's cool palette on paper.
    pub fn catppuccin_latte() -> Self {
        Self::from_guide(GuidePalette {
            name: "catppuccin-latte",
            label: "Catppuccin Latte",
            family: "Catppuccin",
            surface: 0xeff1f5,
            toolbar: 0xe6e9ef,
            raised: 0xccd0da,
            line: 0xbcc0cc,
            text: 0x4c4f69,
            muted: 0x6c6f85,
            accent: 0x8839ef,
            selected: 0xdce0e8,
            code: 0x4c4f69,
            add: 0xd8ead9,
            del: 0xf3d9dd,
            green: 0x2e7d1f,
            red: 0xd20f39,
            warn: 0xb06e00,
            hunk: 0xe6e9ef,
            gutter: 0x7c7f93,
            syntax: 0x8839ef,
        })
    }

    /// GitHub Dark: GitHub's own night palette.
    pub fn github_dark() -> Self {
        Self::from_guide(GuidePalette {
            name: "github-dark",
            label: "GitHub Dark",
            family: "GitHub",
            surface: 0x0d1117,
            toolbar: 0x161b22,
            raised: 0x21262d,
            line: 0x30363d,
            text: 0xe6edf3,
            muted: 0x8b949e,
            accent: 0x58a6ff,
            selected: 0x1f3a5f,
            code: 0xc9d1d9,
            add: 0x12261e,
            del: 0x25171c,
            green: 0x3fb950,
            red: 0xf85149,
            warn: 0xd29922,
            hunk: 0x161b22,
            gutter: 0x6e7681,
            syntax: 0xff7b72,
        })
    }

    /// GitHub Light: GitHub's own daylight palette.
    pub fn github_light() -> Self {
        Self::from_guide(GuidePalette {
            name: "github-light",
            label: "GitHub Light",
            family: "GitHub",
            surface: 0xffffff,
            toolbar: 0xf6f8fa,
            raised: 0xeaeef2,
            line: 0xd0d7de,
            text: 0x1f2328,
            muted: 0x656d76,
            accent: 0x0969da,
            selected: 0xddf4ff,
            code: 0x1f2328,
            add: 0xe6ffec,
            del: 0xffebe9,
            green: 0x1a7f37,
            red: 0xcf222e,
            warn: 0x9a6700,
            hunk: 0xf6f8fa,
            gutter: 0x8c959f,
            syntax: 0xcf222e,
        })
    }

    /// Bitbucket Dark: Atlassian's blue-on-charcoal palette.
    pub fn bitbucket_dark() -> Self {
        Self::from_guide(GuidePalette {
            name: "bitbucket-dark",
            label: "Bitbucket Dark",
            family: "Atlassian",
            surface: 0x161a1d,
            toolbar: 0x1d2125,
            raised: 0x22272b,
            line: 0x38414a,
            text: 0xb6c2cf,
            muted: 0x9fadbc,
            accent: 0x579dff,
            selected: 0x1c2b41,
            code: 0xb6c2cf,
            add: 0x1c3329,
            del: 0x42271d,
            green: 0x7ee787,
            red: 0xf87168,
            warn: 0xf5cd47,
            hunk: 0x1d2125,
            gutter: 0x738496,
            syntax: 0x579dff,
        })
    }

    /// Bitbucket Light: Atlassian's blue-on-paper palette.
    pub fn bitbucket_light() -> Self {
        Self::from_guide(GuidePalette {
            name: "bitbucket-light",
            label: "Bitbucket Light",
            family: "Atlassian",
            surface: 0xffffff,
            toolbar: 0xf7f8f9,
            raised: 0xf1f2f4,
            line: 0xdfe1e6,
            text: 0x172b4d,
            muted: 0x626f86,
            accent: 0x0052cc,
            selected: 0xe9f2ff,
            code: 0x172b4d,
            add: 0xe3fcef,
            del: 0xffedeb,
            green: 0x1a7f52,
            red: 0xc9372c,
            warn: 0xb38600,
            hunk: 0xf7f8f9,
            gutter: 0x8590a2,
            syntax: 0x0052cc,
        })
    }

    /// VS Code Dark+: the editor's own night palette.
    pub fn vscode_dark() -> Self {
        Self::from_guide(GuidePalette {
            name: "vscode-dark",
            label: "VS Code Dark+",
            family: "Visual Studio Code",
            surface: 0x1e1e1e,
            toolbar: 0x333333,
            raised: 0x2d2d30,
            line: 0x3c3c3c,
            text: 0xd4d4d4,
            muted: 0x858585,
            accent: 0x569cd6,
            selected: 0x1a3557,
            code: 0xd4d4d4,
            add: 0x203021,
            del: 0x3a2121,
            green: 0x89d185,
            red: 0xf14c4c,
            warn: 0xdcdcaa,
            hunk: 0x252526,
            gutter: 0x858585,
            syntax: 0x569cd6,
        })
    }

    /// VS Code Light+: the editor's own daylight palette.
    pub fn vscode_light() -> Self {
        Self::from_guide(GuidePalette {
            name: "vscode-light",
            label: "VS Code Light+",
            family: "Visual Studio Code",
            surface: 0xffffff,
            toolbar: 0xe7e7e7,
            raised: 0xe8e8e8,
            line: 0xe5e5e5,
            text: 0x000000,
            muted: 0x6a6a6a,
            accent: 0x005fb8,
            selected: 0xadd6ff,
            code: 0x000000,
            add: 0xe6ffed,
            del: 0xffeef0,
            green: 0x008000,
            red: 0xe51400,
            warn: 0x795e26,
            hunk: 0xf3f3f3,
            gutter: 0x6a6a6a,
            syntax: 0x0000ff,
        })
    }

    /// IntelliJ Darcula: JetBrains' dark editor palette.
    pub fn intellij_darcula() -> Self {
        Self::from_guide(GuidePalette {
            name: "intellij-darcula",
            label: "IntelliJ Darcula",
            family: "JetBrains",
            surface: 0x2b2b2b,
            toolbar: 0x3c3f41,
            raised: 0x3c3f41,
            line: 0x323232,
            text: 0xa9b7c6,
            muted: 0x808080,
            accent: 0x6ba7e0,
            selected: 0x214283,
            code: 0xa9b7c6,
            add: 0x2f4032,
            del: 0x40292c,
            green: 0x8fbc6f,
            red: 0xe06c68,
            warn: 0xcc7832,
            hunk: 0x313335,
            gutter: 0x7a7d7f,
            syntax: 0xcc7832,
        })
    }

    /// IntelliJ Light: JetBrains' daylight editor palette.
    pub fn intellij_light() -> Self {
        Self::from_guide(GuidePalette {
            name: "intellij-light",
            label: "IntelliJ Light",
            family: "JetBrains",
            surface: 0xffffff,
            toolbar: 0xebebeb,
            raised: 0xe6e6e6,
            line: 0xd1d1d1,
            text: 0x000000,
            muted: 0x808080,
            accent: 0x2f6fa8,
            selected: 0xa6d2ff,
            code: 0x000000,
            add: 0xe6ffec,
            del: 0xffecec,
            green: 0x008000,
            red: 0xd00000,
            warn: 0x9e880d,
            hunk: 0xf2f2f2,
            gutter: 0x909090,
            syntax: 0x0033b3,
        })
    }

    /// Recompute the resolved table. Required after changing `syntax`, `diff` or
    /// `min_contrast` directly; [`Theme::set_syntax`] does it for you.
    pub fn rebuild(&mut self) {
        self.resolved = vec![Style::default(); Kind::COUNT * Surface::COUNT];
        for kind in Kind::ALL {
            for surface in Surface::ALL {
                let base = self.syntax[kind.index()];
                let bg = self.background(surface);
                self.resolved[kind.index() * Surface::COUNT + surface.index()] = Style {
                    fg: readable(base.fg, bg, self.min_contrast),
                    ..base
                };
            }
        }
        for surface in Surface::ALL {
            let bg = self.background(surface);
            self.gutter[surface.index()] = readable(self.diff.gutter_fg, bg, self.min_furniture);
            self.marker[surface.index()] = readable(self.markdown.marker, bg, self.min_furniture);
            self.dim[surface.index()] = readable(self.chrome.dim, bg, self.min_contrast);
        }
    }

    fn rebuilt(mut self) -> Self {
        self.rebuild();
        self
    }

    pub fn background(&self, surface: Surface) -> Rgb {
        match surface {
            Surface::Context => self.diff.context_bg,
            Surface::Added => self.diff.added_bg,
            Surface::Removed => self.diff.removed_bg,
            Surface::AddedWord => self.diff.added_word_bg,
            Surface::RemovedWord => self.diff.removed_word_bg,
            Surface::MovedRemoved => self.diff.moved_removed_bg,
            Surface::MovedAdded => self.diff.moved_added_bg,
            Surface::Selected => self.chrome.selected_bg,
            Surface::Cursor => self.chrome.selection_bg,
            Surface::Title => self.chrome.title_bg,
            Surface::Status => self.chrome.status_bg,
        }
    }

    /// The style to draw `kind` in when it lands on `surface`. One index; the
    /// contrast work happened in [`Theme::rebuild`].
    #[inline]
    pub fn syntax_on(&self, kind: Kind, surface: Surface) -> Style {
        self.resolved[kind.index() * Surface::COUNT + surface.index()]
    }

    /// The colour to draw a line number in on `surface`. One index; the contrast
    /// work happened in [`Theme::rebuild`].
    ///
    /// Per surface and not one value, for the reason [`Surface`] exists at all: a
    /// grey that recedes politely on a near-black context row is 1.6:1 on the
    /// blue-grey of a moved block, and the number stops being there.
    #[inline]
    pub fn gutter_on(&self, surface: Surface) -> Rgb {
        self.gutter[surface.index()]
    }

    /// The colour to draw a Markdown marker in on `surface` — a bullet glyph, a
    /// fence's language label. One index; the contrast work happened in
    /// [`Theme::rebuild`].
    ///
    /// The gutter's argument, for the same class of thing: a marker stands in for
    /// punctuation the row no longer carries, and a rendered prose row lands on
    /// every diff background there is. Raw, `markdown.marker` measured 2.27:1 on
    /// a changed word in the shipped dark theme and 2.07:1 on a text selection —
    /// a bullet that is furniture on a context row and absent everywhere else.
    /// The *furniture* floor and not the text one, because a bullet is glanced at
    /// exactly once, like a line number.
    #[inline]
    pub fn marker_on(&self, surface: Surface) -> Rgb {
        self.marker[surface.index()]
    }

    /// The colour to draw chrome text in when it is drawn dim: a picker's
    /// disabled value, a pane's name, the hints' labels. One index; the
    /// contrast work happened in [`Theme::rebuild`], against every surface the
    /// strips sit on and every row a list can paint.
    ///
    /// The gutter's argument, and the same floor: raw `dim` clears the text
    /// floor on `chrome.bg` alone — 3.53:1 in the shipped dark theme, 3.55 in
    /// the light, 3.52 in slate — and fails it everywhere else it is drawn.
    /// Resolved, it is still the quietest ink on every surface, and never
    /// louder than the rows it sits among.
    #[inline]
    pub fn dim_on(&self, surface: Surface) -> Rgb {
        self.dim[surface.index()]
    }

    /// `chrome.faint` made legible against the chrome background it is drawn on.
    ///
    /// The split this exists to make: `faint` **as a border** has no legibility
    /// floor and keeps none — a hairline in a near-black palette cannot be held
    /// to a text ratio without becoming a bright line, which is the whole
    /// argument of `docs/decisions/0020-furniture-has-its-own-floor.md`. But
    /// `faint` **as text** — a section label, a pane's count, a rename's old
    /// path, the empty state — is read, and raw it measures 2.05:1 on
    /// `chrome.bg` and 1.95:1 on the title strip: below the furniture floor, so
    /// "dim and inert" was in practice removed. Text goes through here; a border
    /// keeps reading `chrome.faint` directly.
    ///
    /// Takes a background rather than a [`Surface`]: quiet has one floor — the
    /// furniture one, everywhere it is drawn, and a handful of labels per frame
    /// to resolve. `dim` fails the *text* floor on the strips, and it is text
    /// there: the strips took the enum and the table instead, and
    /// [`Theme::dim_on`] resolves against whichever one it lands on.
    pub fn quiet_on(&self, bg: Rgb) -> Rgb {
        readable(self.chrome.faint, bg, self.min_furniture)
    }

    #[inline]
    pub fn syntax(&self, kind: Kind) -> Style {
        self.syntax[kind.index()]
    }

    pub fn set_syntax(&mut self, kind: Kind, style: Style) {
        self.syntax[kind.index()] = style;
        self.rebuild();
    }

    /// Cycles, so a theme may ship any number of lane colours.
    pub fn lane(&self, i: usize) -> Rgb {
        if self.lanes.is_empty() {
            return self.chrome.fg;
        }
        self.lanes[i % self.lanes.len()]
    }

    /// Stable per name, over the lane palette: the fold every name-keyed ink
    /// shares with [`Theme::author`], so a branch's dot survives refreshes,
    /// re-orders and whatever order another pane lists it in.
    pub fn name_lane(&self, name: &[u8]) -> Rgb {
        if self.lanes.is_empty() {
            return self.chrome.fg;
        }
        self.lanes[name_hash(name) as usize % self.lanes.len()]
    }

    /// Stable per author name, so one person's commits clump visibly in a long
    /// list without anyone assigning colours by hand.
    pub fn author(&self, author: &str) -> Rgb {
        if self.authors.is_empty() {
            return self.chrome.dim;
        }
        self.authors[name_hash(author.as_bytes()) as usize % self.authors.len()]
    }
}

/// The fold behind every name-keyed colour — [`Theme::author`]'s original, made
/// shared when the branches pane needed its branch dots to follow names too.
/// Byte-wise, because a ref may carry bytes no UTF-8 string can hold.
fn name_hash(name: &[u8]) -> u32 {
    name.iter()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(*b as u32))
}

/// Every theme that exists, and what a picker lists.
///
/// A catalogue and nothing else: unlike [`Differs`](crate::differ::Differs) and
/// [`Wraps`](crate::wrap::Wraps) it holds no selection, because a theme is the
/// one seam whose implementation is *data the config file edits*. What is on
/// screen is [`Host::theme`](crate::host::Host::theme) — a copy taken from here
/// and then given whatever `gitten.toml` said on top of it — and two answers to
/// "which theme" would be one too many.
///
/// So a file that names a theme nobody registered is not an error: it is a theme
/// *definition*, and the config layer registers it, which is what puts a palette
/// somebody wrote by hand in the same menu as the shipped ones.
#[derive(Debug, Clone, PartialEq)]
pub struct Themes(Vec<Theme>);

impl Default for Themes {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Themes {
    /// The shipped palettes, in the order a picker shows them: gitten's own
    /// hand-tuned set first, then the guide-v2 reference's, which is the design
    /// the window was built to.
    pub fn builtin() -> Self {
        Self(vec![
            Theme::dark(),
            Theme::light(),
            Theme::slate(),
            Theme::studio(),
            Theme::gruvbox(),
            Theme::catppuccin(),
            Theme::tokyo_night(),
            Theme::rose_pine(),
            Theme::guide(),
            Theme::vercel(),
            Theme::dracula_pro(),
            Theme::catppuccin_latte(),
            Theme::github_dark(),
            Theme::github_light(),
            Theme::bitbucket_dark(),
            Theme::bitbucket_light(),
            Theme::vscode_dark(),
            Theme::vscode_light(),
            Theme::intellij_darcula(),
            Theme::intellij_light(),
        ])
    }

    pub fn empty() -> Self {
        Self(Vec::new())
    }

    /// Adds one, replacing any already registered under the same name — so a
    /// built-in can be *corrected* rather than only added to, exactly as a
    /// differ or a highlighter can. That is what a `[theme]` block naming
    /// `"dark"` does: it is not a second dark, it is this one.
    pub fn register(&mut self, theme: Theme) {
        match self.0.iter().position(|t| t.name == theme.name) {
            Some(i) => self.0[i] = theme,
            None => self.0.push(theme),
        }
    }

    pub fn get(&self, name: &str) -> Option<&Theme> {
        self.0.iter().find(|t| t.name == name)
    }

    pub fn at(&self, i: usize) -> Option<&Theme> {
        self.0.get(i)
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.0.iter().position(|t| t.name == name)
    }

    /// Every registered name, for a picker and for an error message that says
    /// what the options actually are rather than what they were when it was
    /// written.
    pub fn names(&self) -> Vec<&str> {
        self.0.iter().map(|t| t.name.as_str()).collect()
    }

    /// The one after `name`, wrapping — what a `theme.cycle` key runs. Falls to
    /// the first when the name is not registered, which is what a theme defined
    /// in the file and then renamed leaves behind.
    pub fn after(&self, name: &str) -> Option<&Theme> {
        match self.index_of(name) {
            Some(i) => self.0.get((i + 1) % self.0.len()),
            None => self.0.first(),
        }
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Relative luminance, WCAG 2.1.
pub fn luminance(c: Rgb) -> f32 {
    let channel = |shift: u32| {
        let v = ((c >> shift) & 0xff) as f32 / 255.0;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG 2.1 contrast ratio, 1.0 (identical) to 21.0 (black on white).
pub fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// `a` moved `t` of the way to `b`, channel by channel: `0.0` is `a`, `1.0`
/// is `b`. How a client derives the surfaces a theme does not name (a rail a
/// step off the background, an accent's well) in that theme's own terms.
pub fn mix(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let ch = |shift: u32| {
        let (x, y) = (((a >> shift) & 0xff) as f32, ((b >> shift) & 0xff) as f32);
        ((x + (y - x) * t).round() as u32).min(255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

/// `fg` if it already clears `target` against `bg`, otherwise `fg` blended
/// toward white on a dark background or black on a light one until it does.
///
/// Blending rather than picking a new colour keeps the hue: a lifted comment is
/// still the same grey-brown, just far enough off the background to read. Themes
/// therefore only have to be *tasteful*, not to enumerate a colour per surface.
pub fn readable(fg: Rgb, bg: Rgb, target: f32) -> Rgb {
    if contrast(fg, bg) >= target {
        return fg;
    }
    let toward = if luminance(bg) < 0.35 {
        0xffffff
    } else {
        0x000000
    };
    const STEPS: u32 = 24;
    for i in 1..=STEPS {
        let candidate = mix(fg, toward, i as f32 / STEPS as f32);
        if contrast(candidate, bg) >= target {
            return candidate;
        }
    }
    toward
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_kind_has_a_style() {
        for t in Themes::builtin().0 {
            for kind in Kind::ALL {
                assert_ne!(t.syntax(kind).fg, 0, "{}: {kind:?} was never set", t.name);
            }
        }
    }

    #[test]
    fn every_token_is_legible_on_every_surface() {
        // The regression this exists for: a comment on a changed word measured
        // 1.15:1, which is a grey smear on green. Nothing may sit below the
        // theme's own floor, on any background it can be drawn on.
        //
        // Over the whole registry, and that is the point of running it there: a
        // fourth palette cannot ship illegible, and neither can a third one
        // somebody tuned by hand this afternoon.
        for t in Themes::builtin().0 {
            for kind in Kind::ALL {
                for surface in Surface::ALL {
                    let style = t.syntax_on(kind, surface);
                    let got = contrast(style.fg, t.background(surface));
                    assert!(
                        got >= t.min_contrast - 0.01,
                        "{}: {kind:?} on {surface:?} is {got:.2}:1, floor is {:.2}",
                        t.name,
                        t.min_contrast
                    );
                }
            }
        }
    }

    #[test]
    fn chrome_text_inks_clear_the_text_floor_where_they_are_drawn() {
        // The strips are surfaces now, and `dim` is resolved like the gutter:
        // what a theme ships is the one grey, and the table is what `rebuild`
        // made of it. Raw, `dim` failed the text floor on the title strip
        // (3.37), the status bar (3.40) and a selected row (2.97) in every
        // shipped theme — tuned against `bg` alone. This pins the table, so a
        // fourth palette cannot ship a dim label at 2.97:1 on the row the
        // keyboard is reading.
        for t in Themes::builtin().0 {
            let c = t.chrome;
            for (ink_name, ink) in [("fg", c.fg), ("accent", c.accent), ("error", c.error)] {
                for (bg_name, bg) in [
                    ("bg", c.bg),
                    ("title_bg", c.title_bg),
                    ("status_bg", c.status_bg),
                    ("selection_bg", c.selection_bg),
                ] {
                    let got = contrast(ink, bg);
                    assert!(
                        got >= t.min_contrast - 0.01,
                        "{}: {ink_name} on {bg_name} is {got:.2}:1, floor is {:.2}",
                        t.name,
                        t.min_contrast
                    );
                }
            }
            for surface in Surface::ALL {
                let bg = t.background(surface);
                let dim = contrast(t.dim_on(surface), bg);
                assert!(
                    dim >= t.min_contrast - 0.01,
                    "{}: dim on {surface:?} is {dim:.2}:1, floor is {:.2}",
                    t.name,
                    t.min_contrast
                );
                let marker = contrast(t.marker_on(surface), bg);
                assert!(
                    marker >= t.min_furniture - 0.01,
                    "{}: marker on {surface:?} is {marker:.2}:1, floor is {:.2}",
                    t.name,
                    t.min_furniture
                );
            }
        }
    }

    #[test]
    fn a_colour_that_already_reads_is_left_exactly_alone() {
        // Lifting everything would flatten the palette. Only the failures move.
        let t = Theme::dark();
        assert_eq!(t.syntax_on(Kind::Str, Surface::Context).fg, 0x9aab7d);
        assert_eq!(t.syntax_on(Kind::Heading, Surface::AddedWord).fg, 0xe8e3dc);
        // ...and the one that does not read is lifted, not replaced.
        let lifted = t.syntax_on(Kind::Comment, Surface::AddedWord).fg;
        assert_ne!(lifted, t.syntax_on(Kind::Comment, Surface::Context).fg);
        assert!(lifted > 0x615a52, "lifted toward white on a dark surface");
        assert!(
            t.syntax_on(Kind::Comment, Surface::AddedWord).italic,
            "style survives"
        );
    }

    #[test]
    fn lifting_goes_the_other_way_on_a_light_theme() {
        // The shipped light theme, not a synthetic one: every surface in it has
        // to sit above the luminance where `readable` turns around, and a
        // palette with one surface on the wrong side of that line has its
        // comments lifted *toward* the background they are drawn on.
        let t = Theme::light();
        let base = t.syntax(Kind::Comment).fg;
        let fg = t.syntax_on(Kind::Comment, Surface::AddedWord).fg;
        assert!(
            fg < base,
            "text should darken on paper, got {fg:06x} from {base:06x}"
        );
        assert!(contrast(fg, t.background(Surface::AddedWord)) >= t.min_contrast);
        assert!(
            t.syntax_on(Kind::Comment, Surface::AddedWord).italic,
            "style survives"
        );
    }

    #[test]
    fn a_theme_is_registered_by_name_and_replaced_by_it() {
        let mut r = Themes::builtin();
        assert_eq!(
            r.names(),
            vec![
                "dark",
                "light",
                "slate",
                "studio",
                "gruvbox",
                "catppuccin-mocha",
                "tokyo-night",
                "rose-pine",
                "guide",
                "vercel",
                "dracula-pro",
                "catppuccin-latte",
                "github-dark",
                "github-light",
                "bitbucket-dark",
                "bitbucket-light",
                "vscode-dark",
                "vscode-light",
                "intellij-darcula",
                "intellij-light",
            ]
        );
        assert_eq!(r.get("light").map(|t| t.chrome.bg), Some(0xfaf7f1));

        // What a `[theme]` block naming a built-in does: correct it, rather than
        // add a second entry called the same thing.
        let mut mine = Theme::dark();
        mine.chrome.bg = 0x010203;
        r.register(mine);
        assert_eq!(r.len(), 20, "registering a known name added an entry");
        assert_eq!(r.get("dark").map(|t| t.chrome.bg), Some(0x010203));

        // And one nobody shipped is simply another theme.
        let mut theirs = Theme::slate();
        theirs.name = "solarized-ish".into();
        r.register(theirs);
        assert_eq!(r.len(), 21);
        assert_eq!(r.names().last().copied(), Some("solarized-ish"));
    }

    #[test]
    fn cycling_wraps_and_survives_a_name_nobody_registered() {
        let r = Themes::builtin();
        assert_eq!(r.after("dark").map(|t| t.name.as_str()), Some("light"));
        assert_eq!(r.after("slate").map(|t| t.name.as_str()), Some("studio"));
        assert_eq!(r.after("studio").map(|t| t.name.as_str()), Some("gruvbox"));
        assert_eq!(r.after("rose-pine").map(|t| t.name.as_str()), Some("guide"));
        assert_eq!(r.after("guide").map(|t| t.name.as_str()), Some("vercel"));
        assert_eq!(
            r.after("intellij-light").map(|t| t.name.as_str()),
            Some("dark")
        );
        // A theme defined in the file and then renamed leaves this behind, and
        // the answer has to be a theme rather than nothing.
        assert_eq!(r.after("gone").map(|t| t.name.as_str()), Some("dark"));
        assert_eq!(Themes::empty().after("dark"), None);
    }

    #[test]
    fn raising_the_floor_is_one_field_and_a_rebuild() {
        let mut t = Theme::dark();
        t.min_contrast = 7.0;
        t.rebuild();
        for kind in Kind::ALL {
            for surface in Surface::ALL {
                assert!(contrast(t.syntax_on(kind, surface).fg, t.background(surface)) >= 6.99);
            }
        }
    }

    #[test]
    fn a_sign_and_its_line_are_legible_on_every_row_they_can_land_on() {
        // `line_colors` draws the `+` and the unhighlighted text of a row in
        // one of three foregrounds, and two of those land on *two* backgrounds
        // each — a moved addition keeps `added_fg` on `moved_added_bg`. None of
        // it goes through `rebuild`, because none of it is a token, so this is
        // the only thing standing between a theme and a `+` nobody can see.
        for t in Themes::builtin().0 {
            let d = &t.diff;
            for (what, fg, bgs) in [
                ("added_fg", d.added_fg, [d.added_bg, d.moved_added_bg]),
                (
                    "removed_fg",
                    d.removed_fg,
                    [d.removed_bg, d.moved_removed_bg],
                ),
                ("context_fg", d.context_fg, [d.context_bg, d.context_bg]),
            ] {
                for bg in bgs {
                    let got = contrast(fg, bg);
                    assert!(
                        got >= t.min_contrast,
                        "{}: {what} on {bg:06x} is {got:.2}:1, floor is {:.2}",
                        t.name,
                        t.min_contrast
                    );
                }
            }
        }
    }

    #[test]
    fn an_absent_cell_is_read_against_the_row_opposite_it() {
        // The comparison that decides `absent_bg` is never the one against a
        // context row: on a near-black theme nothing is more than 1.08:1 darker
        // than that, and on paper nothing is lighter. An absent cell only ever
        // appears *beside* a change, so that is what it has to differ from —
        // and this is the number both shipped directions were built to.
        for t in Themes::builtin().0 {
            let d = &t.diff;
            for (what, bg) in [("added", d.added_bg), ("removed", d.removed_bg)] {
                let got = contrast(d.absent_bg, bg);
                assert!(
                    got >= 1.15,
                    "{}: absent is {got:.2}:1 against {what}",
                    t.name
                );
            }
        }
    }

    #[test]
    fn a_line_number_clears_the_furniture_floor_on_every_surface() {
        // The regression this exists for: `gutter_fg` was 2.05:1 on a context
        // row and 1.60:1 on a moved one, because `rebuild` resolved syntax
        // tokens and nothing else. A line number nobody can read is a column of
        // pixels wide enough to matter and no use at all.
        for t in Themes::builtin().0 {
            for surface in Surface::ALL {
                let got = contrast(t.gutter_on(surface), t.background(surface));
                assert!(
                    got >= t.min_furniture - 0.01,
                    "{}: the gutter on {surface:?} is {got:.2}:1, floor is {:.2}",
                    t.name,
                    t.min_furniture
                );
            }
        }
    }

    #[test]
    fn furniture_recedes_further_than_body_text() {
        // Both floors exist because they are different jobs. If the furniture
        // ever came out as loud as the text it labels, one of them is wrong.
        for t in Themes::builtin().0 {
            assert!(t.min_furniture < t.min_contrast);
            let gutter = contrast(t.gutter_on(Surface::Context), t.diff.context_bg);
            let body = contrast(t.diff.context_fg, t.diff.context_bg);
            assert!(
                gutter < body,
                "{}: gutter {gutter:.2} is not quieter than text {body:.2}",
                t.name
            );
        }
    }

    #[test]
    fn a_file_header_is_a_step_and_a_hunk_header_is_not() {
        // The hierarchy this fixes was inverted: `file_bg` was 1.048:1 against a
        // context row — invisible — while the hunk header, which matters less,
        // was the more prominent band of the two. A file boundary is the most
        // important edge in a diff.
        for t in Themes::builtin().0 {
            let file = contrast(t.diff.file_bg, t.diff.context_bg);
            let hunk = contrast(t.diff.hunk_bg, t.diff.context_bg);
            assert!(
                file > hunk,
                "{}: file {file:.3} does not out-read hunk {hunk:.3}",
                t.name
            );
            assert!(
                file >= 1.15,
                "{}: a file header at {file:.3} is not a boundary",
                t.name
            );
            assert_ne!(
                t.diff.file_bg, t.chrome.title_bg,
                "{}: one colour, two meanings",
                t.name
            );
        }
    }

    #[test]
    fn contrast_matches_the_wcag_reference_values() {
        assert!((contrast(0xffffff, 0x000000) - 21.0).abs() < 0.01);
        assert!((contrast(0x777777, 0xffffff) - 4.48).abs() < 0.05);
        assert!((contrast(0x123456, 0x123456) - 1.0).abs() < 0.001);
    }

    #[test]
    fn a_theme_can_be_rewritten_field_by_field() {
        // What an extension does: take a theme, change what it likes, hand it
        // back. Nothing here is const and nothing needs a window.
        let mut t = Theme::dark();
        t.name = "solarized-ish".into();
        t.set_syntax(Kind::Comment, Style::fg(0x93a1a1));
        t.diff.added_bg = 0x073642;
        t.diff.moved_added_bg = 0x002b36;
        t.lanes = vec![0xb58900];
        assert_eq!(t.syntax(Kind::Comment).fg, 0x93a1a1);
        assert!(
            !t.syntax(Kind::Comment).italic,
            "the whole style is replaced"
        );
        assert_eq!(t.lane(0), 0xb58900);
        assert_eq!(t.lane(97), 0xb58900, "lane colours cycle");
    }

    #[test]
    fn author_colour_is_stable_and_in_range() {
        let t = Theme::dark();
        assert_eq!(t.author("Junio C Hamano"), t.author("Junio C Hamano"));
        assert!(t.authors.contains(&t.author("anyone at all")));
    }

    #[test]
    fn a_name_lane_is_stable_and_in_range() {
        let t = Theme::dark();
        assert_eq!(t.name_lane(b"main"), t.name_lane(b"main"));
        assert!(t.lanes.contains(&t.name_lane(b"feature/one")));
    }

    #[test]
    fn an_empty_palette_falls_back_instead_of_panicking() {
        let mut t = Theme::dark();
        t.lanes.clear();
        t.authors.clear();
        assert_eq!(t.lane(3), t.chrome.fg);
        assert_eq!(t.author("x"), t.chrome.dim);
        assert_eq!(t.name_lane(b"x"), t.chrome.fg);
    }
}
