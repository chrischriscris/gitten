//! A diff as this window draws it: core's prepared lines, coloured by the
//! active theme, ready to become rows.
//!
//! Every screen that shows a diff goes through here, so a diff looks the same
//! in Changes and Review and the same as in the other clients: the syntax
//! pass, the changed words and the moved blocks all come from
//! `gitten_core::prepared`, and every colour from `gitten_core::theme`. A
//! `gitten.toml` theme reaches these rows exactly as it reaches the GPUI
//! window's.
//!
//! A row is coloured once, when it is first drawn, not per frame: after that
//! it is a refcount bump on text and spans that already exist.

use crate::state::State;
use gitten_core::align::{Slot, align};
use gitten_core::markdown::{Bar, DocRow, Document, Furniture, Layout};
use gitten_core::wrap::{Word, Wrap, Wrapped};
use rune::{GrowthSpec, KeyEvent, Tx, col};
use std::rc::Rc;

use gitten_core::host::Host;
use gitten_core::prepared::{self, Prepared};
use gitten_core::runs::{self, Run, surfaces};
use gitten_core::theme::{Rgb, Surface, Theme};
use gitten_core::{FileDiff, LineKind};
use rune::{Color, El, Span, el, rich_shared, row};
use std::cell::{OnceCell, Ref, RefCell};
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use crate::place;
use crate::tokens as t;
use crate::ui;

/// The widest a line is shown, in characters; past it the prepared text is
/// clipped. A rendering budget, as `prepared::prepare` says, not a diff fact.
pub const MAX_LINE_CHARS: usize = 2_000;

/// Runs the shared syntax and intraline passes. Off the UI thread: this is
/// the expensive part, and it is `Send`.
pub fn prepare(files: &[FileDiff], host: &Host) -> Prepared {
    prepared::prepare(files, &host.syntax, MAX_LINE_CHARS)
}

/// Past this many rows a hunk (Review) or a file (Changes) is windowed: only
/// the rows near the viewport are built.
pub const VIRTUAL_ABOVE: usize = 200;

/// One file, laid out and coloured on demand.
///
/// Layout (where lines wrap, how many rows, how tall) needs no colours and is
/// cheap, so a resize pays only that. A row is painted when it is first built
/// and kept until its layout goes; a new theme reloads the file.
pub struct File {
    pub path: String,
    pub adds: usize,
    pub dels: usize,
    pub moved: usize,
    pub hunks: Vec<Hunk>,
    /// Shown in one column whatever the setting: a conflict's sides are
    /// already one under the other.
    unified: bool,
    spec: Spec,
    width: f32,
    markdown: bool,
    document: RefCell<Option<Rendered>>,
}

/// What a source layout depends on.
#[derive(Clone, Copy, Default, PartialEq)]
struct Spec {
    split: bool,
    cols: usize,
    wrap: &'static str,
}

impl Spec {
    fn new(width: f32, host: &Host) -> Self {
        let wrap = host.wrap.current();
        let split = host.layout == "split";
        let space = if split {
            width * 0.5 - t::NUMBER_W - t::SIGN_W
        } else {
            width - t::CODE_X
        };
        let cols = if width <= 0. || !wrap.breaks_lines() {
            0
        } else {
            ((space - 6.) / t::md_cell(t::code().size)).max(1.) as usize
        };
        Self {
            split,
            cols,
            wrap: wrap.name(),
        }
    }
}

/// A Markdown file's own layout, and the width it was last asked for.
struct Rendered {
    document: Document,
    width: f32,
    version: u64,
}

pub struct Hunk {
    pub header: String,
    /// What the band over it says: the function it is in, or its first line.
    pub band: String,
    /// The band says more than a line number.
    pub named: bool,
    raw: Vec<prepared::Line>,
    pub rendering: bool,
    laid: RefCell<Laid>,
    cells: RefCell<[Cells; 2]>,
}

/// A hunk's rows as last laid out, both presentations. Plain data, so a
/// worker can make it and a resize can make many at once.
#[derive(Default)]
struct Laid {
    spec: Option<Spec>,
    document: u64,
    slots: Vec<Slot>,
    wrapped: Wrapped,
    /// The longest line in bytes, which bounds its columns.
    longest: usize,
    source: Shown,
    rendered: Shown,
}

#[derive(Default)]
struct Shown {
    at: Vec<At>,
    height: f32,
    version: u64,
}

/// The rows painted so far, and which layout they belong to.
#[derive(Default)]
struct Cells {
    version: u64,
    rows: Vec<OnceCell<Box<Row>>>,
}

/// Which lines a visual row shows: `left` is the only one outside split.
#[derive(Clone, Copy)]
struct At {
    left: u32,
    right: u32,
    seg: u32,
    height: f32,
}

const NO_LINE: u32 = u32::MAX;

/// Layouts are told apart across files too, so a list's height cache never
/// takes one diff's rows for another's.
fn next_version() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub enum Row {
    Unified(Line),
    // Boxed: two `Line`s are 400+ bytes, a pointer is not; a split row is
    // painted once, never per frame, so the allocation is off the hot path.
    Split(Box<(Option<Line>, Option<Line>)>),
}

/// One row's worth of drawing, resolved against the theme.
pub struct Line {
    pub kind: LineKind,
    pub moved: bool,
    old_no: Option<Rc<str>>,
    new_no: Option<Rc<str>>,
    text: Rc<str>,
    furniture: Furniture,
    continuation: bool,
    rule_after: bool,
    style: rune::tok::TextStyle,
    spans: Rc<[Span]>,
    /// The row's background; `None` on a context row, which shows the card.
    fill: Option<Color>,
    /// Line numbers, legible on `fill` (`Theme::gutter_on`).
    gutter: Color,
}

fn is_markdown(path: &str) -> bool {
    matches!(
        path.rsplit_once('.').map(|(_, ext)| ext),
        Some("md" | "markdown" | "mdx")
    )
}

/// Takes a prepared diff's lines over, not yet laid out.
pub fn adopt(prepared: Prepared, host: &Host, width: f32) -> Vec<File> {
    prepared
        .files
        .into_iter()
        .map(|file| {
            let moved = file
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(|l| l.moved && l.kind != LineKind::Context)
                .count();
            let markdown = is_markdown(&file.path);
            let mut adopted = File {
                unified: false,
                spec: Spec::default(),
                width: 0.,
                markdown,
                document: RefCell::new(None),
                path: file.path,
                adds: file.adds,
                dels: file.dels,
                moved,
                hunks: file
                    .hunks
                    .into_iter()
                    .map(|hunk| {
                        let (band, named) = band_of(&hunk.header, &hunk.lines);
                        Hunk {
                            band,
                            named,
                            header: hunk.header,
                            raw: hunk.lines,
                            rendering: markdown,
                            laid: RefCell::default(),
                            cells: RefCell::default(),
                        }
                    })
                    .collect(),
            };
            adopted.set_width(width, host);
            adopted
        })
        .collect()
}

/// What a hunk's header says to a reader, and whether that is a name.
fn band_of(header: &str, lines: &[prepared::Line]) -> (String, bool) {
    let name = header.splitn(3, "@@").nth(2).unwrap_or("").trim();
    if !name.is_empty() {
        return (name.to_string(), true);
    }
    let first = lines.iter().find_map(|l| l.new_no.or(l.old_no));
    let text = first.map_or(String::new(), |n| format!("Line {n}"));
    (text, false)
}

/// A diff's layout made ahead of its files, which cannot leave the UI thread.
pub struct Prelaid(Vec<(Option<Rendered>, Vec<Laid>)>);

/// Lays out what [`adopt`] would show at `width`, off the UI thread.
pub fn prelay(prepared: &Prepared, host: &Host, width: f32) -> Prelaid {
    // The face is per thread, and every wrap budget is measured in it.
    t::use_font(&host.font);
    let spec = Spec::new(width, host);
    let wrap = host.wrap.current();
    Prelaid(
        prepared
            .files
            .iter()
            .map(|file| {
                let mut document = None;
                let markdown = is_markdown(&file.path);
                if markdown && width > 0. {
                    let hunks: Vec<_> = file
                        .hunks
                        .iter()
                        .map(|h| (h.header.as_str(), h.lines.as_slice()))
                        .collect();
                    lay_document(
                        &mut document,
                        (&file.path, file.adds, file.dels),
                        &hunks,
                        width,
                    );
                }
                let mut first = FIRST_DOC_ROW;
                let hunks = file
                    .hunks
                    .iter()
                    .map(|hunk| {
                        let mut laid = Laid::default();
                        if markdown {
                            if let Some(rendered) = &document {
                                lay_rendered(&mut laid, hunk.lines.len(), first, rendered);
                            }
                        } else {
                            lay_source(&mut laid, &hunk.lines, spec, wrap);
                        }
                        first += hunk.lines.len() + 1;
                        laid
                    })
                    .collect();
                (document, hunks)
            })
            .collect(),
    )
}

/// Hands [`prelay`]'s work to the files adopted from the same diff. A layout
/// made for another width is found stale and redone by [`lay`].
pub fn install(files: &mut [File], prelaid: Prelaid) {
    for (file, (document, hunks)) in files.iter_mut().zip(prelaid.0) {
        *file.document.get_mut() = document;
        for (hunk, laid) in file.hunks.iter_mut().zip(hunks) {
            *hunk.laid.get_mut() = laid;
        }
    }
}

/// The document row of a file's first line: past its header and the first
/// hunk's.
const FIRST_DOC_ROW: usize = 2;

fn source_stale(laid: &mut Laid, spec: Spec) -> bool {
    if let Some(old) = laid.spec
        && old != spec
        && old.split == spec.split
        && old.wrap == spec.wrap
        // Nothing wrapped, and nothing will: the same rows, so they and
        // what was painted on them stand.
        && laid.wrapped.total() == laid.wrapped.lines()
        && (spec.cols == 0 || laid.longest <= spec.cols)
    {
        laid.spec = Some(spec);
    }
    laid.spec != Some(spec)
}

fn lay_source(laid: &mut Laid, lines: &[prepared::Line], spec: Spec, wrap: &dyn Wrap) {
    if laid.spec.is_none() {
        laid.longest = lines.iter().map(|l| l.text.len()).max().unwrap_or(0);
    }
    if !source_stale(laid, spec) {
        return;
    }
    laid.spec = Some(spec);
    laid.wrapped = if spec.cols == 0 {
        Wrapped::default()
    } else {
        // A line that fits in bytes fits in columns, and a budget of zero is
        // how to say it needs no walk.
        Wrapped::build(
            lines.iter().map(|l| {
                let cols = if l.text.len() <= spec.cols {
                    0
                } else {
                    spec.cols
                };
                (l.text.as_ref(), cols)
            }),
            wrap,
        )
    };
    let wrapped = &laid.wrapped;
    let at = |left, right, seg| At {
        left,
        right,
        seg,
        height: t::LINE_H,
    };
    let mut rows = Vec::with_capacity(lines.len());
    if spec.split {
        if laid.slots.is_empty() {
            laid.slots = align(&lines.iter().map(|l| l.kind).collect::<Vec<_>>());
        }
        for slot in &laid.slots {
            let left = slot.left();
            let right = slot.right();
            let count = |i: Option<u32>| i.map_or(0, |i| wrapped.rows(i as usize));
            for seg in 0..count(left).max(count(right)) {
                let side = |i: Option<u32>| {
                    i.filter(|&i| seg < wrapped.rows(i as usize))
                        .unwrap_or(NO_LINE)
                };
                rows.push(at(side(left), side(right), seg as u32));
            }
        }
    } else {
        for i in 0..lines.len() {
            for seg in 0..wrapped.rows(i) {
                rows.push(at(i as u32, NO_LINE, seg as u32));
            }
        }
    }
    laid.source = Shown {
        height: rows.len() as f32 * t::LINE_H,
        at: rows,
        version: next_version(),
    };
}

/// Builds the file's document on first use, and reflows it for `width`.
fn lay_document(
    slot: &mut Option<Rendered>,
    (path, adds, dels): (&str, usize, usize),
    hunks: &[(&str, &[prepared::Line])],
    width: f32,
) {
    let rendered = slot.get_or_insert_with(|| {
        let mut document = Document::new(Layout::monospaced());
        document.push(prepared::File {
            path: path.to_string(),
            adds,
            dels,
            hunks: hunks
                .iter()
                .map(|(header, lines)| prepared::Hunk {
                    header: header.to_string(),
                    lines: lines.to_vec(),
                })
                .collect(),
            rejected: 0,
        });
        Rendered {
            document,
            width: 0.,
            version: 0,
        }
    });
    if rendered.width == width {
        return;
    }
    rendered.width = width;
    let changed = rendered.document.reflow(
        &|block| {
            let f = block.furniture();
            ((width - t::MD_GUTTER - t::md_indent(f) - t::MD_STEP)
                / t::md_cell(t::md_style(f).size))
            .max(1.) as usize
        },
        &Word,
    );
    if changed {
        rendered.version = next_version();
    }
}

fn lay_rendered(laid: &mut Laid, lines: usize, first: usize, rendered: &Rendered) {
    if laid.document == rendered.version {
        return;
    }
    laid.document = rendered.version;
    let doc = &rendered.document;
    let mut rows = Vec::with_capacity(lines);
    let mut height = 0.;
    for i in 0..lines {
        let style = t::md_style(doc.block(first + i).unwrap().furniture());
        for seg in 0..doc.rows(first + i) {
            height += style.line_height;
            rows.push(At {
                left: i as u32,
                right: NO_LINE,
                seg: seg as u32,
                height: style.line_height,
            });
        }
    }
    laid.rendered = Shown {
        at: rows,
        height,
        version: next_version(),
    };
}

/// Below this many lines, waking other cores costs more than the layout.
const PARALLEL_ABOVE: usize = 8_000;

enum Job<'a> {
    Source(&'a mut Laid, &'a [prepared::Line], Spec),
    Document(
        &'a mut Option<Rendered>,
        (&'a str, usize, usize),
        Vec<(&'a str, &'a [prepared::Line])>,
        f32,
    ),
}

impl Job<'_> {
    fn run(self, wrap: &dyn Wrap) {
        match self {
            Job::Source(laid, lines, spec) => lay_source(laid, lines, spec, wrap),
            Job::Document(slot, file, hunks, width) => lay_document(slot, file, &hunks, width),
        }
    }
}

/// Lays the named hunks (file, hunk) out for their files' widths, each in the
/// presentation it shows. Free for one that nothing has changed for; a lot of
/// stale ones are shared between cores.
///
/// The first `must` are always laid. The rest are too, in order, until
/// `deadline`, which is looked at between hunks and lets at least one through
/// so a caller that comes back always finishes. True while any is left stale.
pub fn lay(
    files: &[File],
    hunks: &[(usize, usize)],
    must: usize,
    deadline: Option<Instant>,
    host: &Host,
) -> bool {
    let wrap = host.wrap.current();
    let mut sources = Vec::new();
    let mut documents = Vec::new();
    let mut weight = 0;
    for (n, &(f, h)) in hunks.iter().enumerate() {
        let file = &files[f];
        let hunk = &file.hunks[h];
        if hunk.rendering {
            // A worker may finish before the first layout callback. Avoid
            // materializing a visual row per character while width is unknown.
            // A second hunk of the same file finds it borrowed already.
            if file.width > 0.
                && let Ok(slot) = file.document.try_borrow_mut()
                && slot.as_ref().is_none_or(|r| r.width != file.width)
            {
                weight += file.hunks.iter().map(|h| h.raw.len()).sum::<usize>();
                documents.push((n, slot, file));
            }
        } else if let Ok(mut laid) = hunk.laid.try_borrow_mut()
            && (laid.spec.is_none() || source_stale(&mut laid, file.spec))
        {
            weight += hunk.raw.len();
            sources.push((n, laid, hunk.raw.as_slice(), file.spec));
        }
    }
    let mut jobs: Vec<(usize, Job)> = sources
        .iter_mut()
        .map(|(n, laid, lines, spec)| (*n, Job::Source(laid, lines, *spec)))
        .chain(documents.iter_mut().map(|(n, slot, file)| {
            let job = Job::Document(
                slot,
                (&file.path, file.adds, file.dels),
                file.hunks
                    .iter()
                    .map(|h| (h.header.as_str(), h.raw.as_slice()))
                    .collect(),
                file.width,
            );
            (*n, job)
        }))
        .collect();
    // Popped from the back, so the first asked for goes first.
    jobs.sort_by_key(|job| std::cmp::Reverse(job.0));
    let queue = Mutex::new((jobs, false));
    let work = || {
        loop {
            let job = {
                let (jobs, spared) = &mut *queue.lock().unwrap();
                let Some(&(n, _)) = jobs.last() else { break };
                if n >= must && *spared && deadline.is_some_and(|d| Instant::now() >= d) {
                    break;
                }
                *spared |= n >= must;
                jobs.pop()
            };
            if let Some((_, job)) = job {
                job.run(wrap);
            }
        }
    };
    if weight < PARALLEL_ABOVE {
        work();
    } else {
        static CORES: OnceLock<usize> = OnceLock::new();
        let cores = *CORES.get_or_init(|| {
            std::thread::available_parallelism()
                .map_or(1, |n| n.get())
                .min(8)
        });
        std::thread::scope(|scope| {
            for _ in 1..cores {
                // As in `prelay`: budgets are measured in the thread's face.
                scope.spawn(|| {
                    t::use_font(&host.font);
                    work();
                });
            }
            work();
        });
    }
    drop(queue);
    drop((sources, documents));
    // Rendered rows only count what the documents decided.
    let mut stale = false;
    for &(f, h) in hunks {
        let file = &files[f];
        let hunk = &file.hunks[h];
        if !hunk.rendering {
            stale |= hunk.laid.borrow().spec != Some(file.spec);
        } else if file.width > 0. {
            match file.document.borrow().as_ref() {
                Some(rendered) if rendered.width == file.width => lay_rendered(
                    &mut hunk.laid.borrow_mut(),
                    hunk.raw.len(),
                    file.first_doc_row(h),
                    rendered,
                ),
                _ => stale = true,
            }
        }
    }
    stale
}

/// [`adopt`] on a copy, with every hunk laid out.
pub fn paint(prepared: &Prepared, host: &Host, width: f32) -> Vec<File> {
    let mut files = adopt(prepared.clone(), host, width);
    for file in &mut files {
        file.reflow(width, host);
    }
    files
}

impl Line {
    /// The line number this row names on one side — a continuation
    /// row names none, since its number already showed on the row above.
    #[cfg(test)]
    pub fn number(&self, old: bool) -> Option<u32> {
        let parse = |s: &Option<Rc<str>>| s.as_ref().and_then(|s| s.parse().ok());
        if old {
            parse(&self.old_no)
        } else {
            parse(&self.new_no)
        }
    }
}

impl Hunk {
    /// It starts where the file does.
    pub fn at_the_top(&self) -> bool {
        let first = self.raw.first().and_then(|l| l.new_no.or(l.old_no));
        first.is_none_or(|n| n == 1)
    }

    fn shown<R>(&self, read: impl FnOnce(&Shown) -> R) -> R {
        let laid = self.laid.borrow();
        read(if self.rendering {
            &laid.rendered
        } else {
            &laid.source
        })
    }
    /// Rows in the shown presentation.
    pub fn len(&self) -> usize {
        self.shown(|s| s.at.len())
    }
    /// The last layout's, however old; a row a line before there is one.
    /// Never lays anything out.
    pub fn height(&self) -> f32 {
        self.shown(|s| {
            if s.version == 0 {
                self.raw.len() as f32 * t::LINE_H
            } else {
                s.height
            }
        })
    }
    pub fn row_height(&self, i: usize) -> Option<f32> {
        self.shown(|s| s.at.get(i).map(|at| at.height))
    }
    /// Where each line starts, the first of them at `y`. `NAN` for one that
    /// has not been laid out.
    pub fn places(&self, mut y: f32) -> Vec<f32> {
        let mut places = vec![f32::NAN; self.raw.len()];
        self.shown(|s| {
            for at in &s.at {
                for line in [at.left, at.right] {
                    if at.seg == 0
                        && let Some(place) = places.get_mut(line as usize)
                    {
                        *place = y;
                    }
                }
                y += at.height;
            }
        });
        places
    }
    /// Changes whenever this hunk's rows do.
    pub fn version(&self) -> u64 {
        self.shown(|s| s.version)
    }
    /// The line number row `i` names on one side, without painting it. A
    /// continuation row names none.
    pub fn number(&self, i: usize, old: bool) -> Option<u32> {
        let split = !self.rendering && self.laid.borrow().spec.is_some_and(|s| s.split);
        let at = self.shown(|s| s.at.get(i).copied())?;
        if at.seg > 0 {
            // A split row's sides wrap apart: the shorter one is absent, and
            // the longer one continues. Neither names a number again.
            return None;
        }
        let line = if split && !old { at.right } else { at.left };
        let line = self.raw.get(line as usize)?;
        if old { line.old_no } else { line.new_no }
    }
}

impl File {
    pub fn markdown(&self) -> bool {
        self.markdown
    }

    /// Shows a Markdown file as it reads, or as it is written.
    pub fn render(&mut self, on: bool) {
        for hunk in &mut self.hunks {
            hunk.rendering = on;
        }
    }

    /// Records the width the file is shown at. No layout: a hunk is laid out
    /// when [`lay`] next asks for it.
    pub fn set_width(&mut self, width: f32, host: &Host) {
        self.width = width;
        self.spec = Spec::new(width, host);
        if self.unified && self.spec.split {
            let mut one = host.clone();
            one.layout = "unified".into();
            self.spec = Spec::new(width, &one);
        }
    }

    /// Keeps it in one column, and as its source: how a conflict is shown.
    pub fn keep_unified(&mut self, host: &Host) {
        self.unified = true;
        self.markdown = false;
        for hunk in &mut self.hunks {
            hunk.rendering = false;
        }
        self.set_width(self.width, host);
    }

    /// [`File::set_width`], and every hunk laid out at once in both
    /// presentations, so switching between them needs no host.
    pub fn reflow(&mut self, width: f32, host: &Host) {
        self.set_width(width, host);
        if self.markdown && width > 0. {
            let hunks: Vec<_> = self
                .hunks
                .iter()
                .map(|h| (h.header.as_str(), h.raw.as_slice()))
                .collect();
            lay_document(
                self.document.get_mut(),
                (&self.path, self.adds, self.dels),
                &hunks,
                width,
            );
        }
        let rendered = self.document.borrow();
        for (h, hunk) in self.hunks.iter().enumerate() {
            let laid = &mut hunk.laid.borrow_mut();
            lay_source(laid, &hunk.raw, self.spec, host.wrap.current());
            if let Some(rendered) = rendered.as_ref() {
                lay_rendered(laid, hunk.raw.len(), self.first_doc_row(h), rendered);
            }
        }
    }

    /// The document row holding hunk `h`'s first line.
    fn first_doc_row(&self, h: usize) -> usize {
        FIRST_DOC_ROW
            + self.hunks[..h]
                .iter()
                .map(|h| h.raw.len() + 1)
                .sum::<usize>()
    }

    /// Row `i` of hunk `h` in the shown presentation, painted on first use.
    /// The hunk must have been laid out.
    pub fn row(&self, h: usize, i: usize, theme: &Theme) -> Ref<'_, Row> {
        let hunk = &self.hunks[h];
        let which = usize::from(hunk.rendering);
        let (version, len) = hunk.shown(|s| (s.version, s.at.len()));
        if hunk.cells.borrow()[which].version != version {
            let cells = &mut hunk.cells.borrow_mut()[which];
            cells.version = version;
            cells.rows.clear();
            cells.rows.resize_with(len, OnceCell::new);
        }
        Ref::map(hunk.cells.borrow(), |cells| {
            &**cells[which].rows[i].get_or_init(|| {
                let at = hunk.shown(|s| s.at[i]);
                Box::new(self.paint_row(h, &hunk.laid.borrow(), at, theme))
            })
        })
    }

    fn paint_row(&self, h: usize, laid: &Laid, at: At, theme: &Theme) -> Row {
        let hunk = &self.hunks[h];
        let mut buf = Vec::new();
        let seg = at.seg as usize;
        if hunk.rendering {
            let slot = self.document.borrow();
            let doc = &slot.as_ref().expect("laid rendered rows").document;
            let index = self.first_doc_row(h) + at.left as usize;
            let Some(DocRow::Line { line, .. }) = doc.row(index) else {
                unreachable!()
            };
            return Row::Unified(paint_line(
                line,
                theme,
                &mut buf,
                Segment::Document(doc, index, seg),
            ));
        }
        let mut cell = |i: u32| {
            let l = &hunk.raw[i as usize];
            let range = laid.wrapped.range(i as usize, seg, &l.text);
            paint_line(l, theme, &mut buf, Segment::Source(range, seg))
        };
        if laid.spec.is_some_and(|s| s.split) {
            let mut side = |i: u32| (i != NO_LINE).then(|| cell(i));
            Row::Split(Box::new((side(at.left), side(at.right))))
        } else {
            Row::Unified(cell(at.left))
        }
    }
}

enum Segment<'a> {
    Source(std::ops::Range<usize>, usize),
    Document(&'a Document, usize, usize),
}

fn paint_line(
    line: &prepared::Line,
    theme: &Theme,
    buf: &mut Vec<Run>,
    segment: Segment<'_>,
) -> Line {
    let (surface, _) = surfaces(line.kind, line.moved);
    let (_, plain, _) = theme.diff.line_colors(line.kind, line.moved);
    let rendered = matches!(segment, Segment::Document(..));
    let (text, at, tokens, spans, furniture, continuation, rule_after) = match segment {
        Segment::Document(doc, i, seg) => (
            doc.text(i).unwrap(),
            doc.range(i, seg),
            doc.tokens(i),
            doc.spans(i),
            doc.block(i).unwrap().furniture(),
            seg > 0,
            doc.rule_after(i, seg),
        ),
        Segment::Source(range, seg) => (
            line.text.as_ref(),
            range,
            line.tokens.as_ref(),
            line.spans.as_ref(),
            Furniture::default(),
            seg > 0,
            false,
        ),
    };
    runs::runs(at.clone(), tokens, spans, line.kind, line.moved, buf);
    let spans: Vec<Span> = buf
        .iter()
        .map(|r| {
            let style = r.kind.map(|k| theme.syntax_on(k, r.surface));
            let mut span = Span::new(r.at.start - at.start, r.at.end - at.start)
                .color(color(style.map_or(plain, |s| s.fg)));
            if furniture.heading.is_some()
                || r.kind == Some(gitten_core::syntax::Kind::Strong)
                || style.is_some_and(|s| s.bold)
            {
                span = span.bold();
            }
            if style.is_some_and(|s| s.italic) {
                span = span.italic();
            }
            if r.word {
                span.bg = Some(color(theme.background(r.surface)));
            }
            span
        })
        .collect();
    Line {
        kind: line.kind,
        moved: line.moved,
        old_no: line
            .old_no
            .filter(|_| !continuation)
            .map(|n| Rc::from(n.to_string())),
        new_no: line
            .new_no
            .filter(|_| !continuation)
            .map(|n| Rc::from(n.to_string())),
        text: Rc::from(&text[at]),
        furniture,
        continuation,
        rule_after,
        style: if rendered {
            t::md_style(furniture)
        } else {
            t::code()
        },
        spans: spans.into(),
        fill: (line.kind != LineKind::Context).then(|| color(theme.background(surface))),
        gutter: color(theme.gutter_on(surface)),
    }
}

fn color(rgb: Rgb) -> Color {
    Color::srgb(rgb)
}

/// The sign column's ink: the theme's add and delete colours.
fn sign(kind: LineKind, theme: &Theme) -> (&'static str, Color) {
    match kind {
        LineKind::Added => ("+", color(theme.diff.adds_fg)),
        LineKind::Removed => ("−", color(theme.diff.dels_fg)),
        LineKind::Context => ("", color(theme.diff.context_fg)),
    }
}

/// One diff row on the design's grid: old number, new number, sign, text.
/// `selected` draws the bar the selection toolbar hangs from.
/// One row. `selected` is its old side and its new one: a unified row is
/// both, and a split one lights only the pane that is.
pub fn line(l: &Row, theme: &Theme, selected: [bool; 2]) -> El {
    match l {
        Row::Unified(l) => cell(l, theme, selected != [false; 2], None),
        Row::Split(pair) => {
            let (left, right) = &**pair;
            let pane = |line: &Option<Line>, old: bool| {
                el().flex_basis(0.)
                    .grow(1.)
                    .min_w(0.)
                    .h_full()
                    .children(line.as_ref().map(|l| {
                        let selected = selected[usize::from(!old)];
                        cell(l, theme, selected, Some(old))
                    }))
            };
            row()
                .w_full()
                .h(t::LINE_H)
                .child(pane(left, true))
                .child(el().w(1.).h_full().fill(t::line()))
                .child(pane(right, false))
        }
    }
}
fn cell(l: &Line, theme: &Theme, selected: bool, old: Option<bool>) -> El {
    let num = |n: &Option<Rc<str>>| {
        el().w(t::NUMBER_W).pr(6.0).justify_end().children(
            n.as_ref()
                .map(|n| rune::text(n.clone()).font(t::number()).color(l.gutter)),
        )
    };
    let (glyph, ink) = sign(l.kind, theme);
    let f = l.furniture;
    let mut content = row().grow(1.).min_w(0.).h_full().items_center();
    let indent = t::md_indent(f);
    if indent > 0. {
        let mut slot = el().w(indent).h_full().items_center().justify_center();
        if f.bullet && !l.continuation {
            slot = slot.child(rune::text("•").font(t::code()).color(t::muted()));
        }
        if f.bar.is_some() {
            slot = slot.border_sides([0., 0., 0., t::MD_BAR], t::accent());
        }
        content = content.child(slot);
    }
    if f.bar == Some(Bar::Code) && l.fill.is_none() {
        content = content.fill(t::md_fill());
    }
    let mut body = rich_shared(l.text.clone(), l.spans.clone())
        .font(l.style)
        .min_w(0.)
        .truncate();
    if l.rule_after || f.rule {
        body = body.border_sides([0., 0., 1., 0.], t::line());
    }
    if f.rule {
        body = body.grow(1.);
    }
    let mut row = row()
        .w_full()
        .h(l.style.line_height)
        .items_center()
        .children((old != Some(false)).then(|| num(&l.old_no)))
        .children((old != Some(true)).then(|| num(&l.new_no)))
        .child(
            el().w(t::SIGN_W).child(
                rune::text(if l.continuation { "" } else { glyph })
                    .font(t::code())
                    .color(ink),
            ),
        )
        .child(content.child(body));
    if let Some(fill) = l.fill {
        row = row.fill(fill);
    }
    if selected {
        row = row
            .fill(color(theme.background(Surface::Selected)))
            .border_sides([0.0, 0.0, 0.0, 3.0], t::selected_bar());
    }
    row
}

/// Rows built only near the viewport, whatever their number, inside the
/// scroll the card is in. `height` must be exact for what the layout knows;
/// `version` moves whenever a name or a height does.
pub fn windowed(
    key: String,
    count: usize,
    version: u64,
    name: impl Fn(usize, &mut dyn FnMut(&str)) + 'static,
    height: impl Fn(&State, usize) -> Option<f32> + 'static,
    build: impl Fn(&State, usize) -> El + 'static,
) -> El {
    col()
        .key(key)
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows_key_with::<State>(
            count,
            t::LINE_H,
            move |_, i, emit| name(i, emit),
            move |s, i| {
                // A row arrives as part of its card, never on its own.
                build(s, i).transition_motion(t::motion::INSTANT, t::motion::INSTANT)
            },
        )
        .virtual_row_heights(height)
        .virtual_row_heights_version(version)
        .virtual_rows_version(version)
        .virtual_overscan(0.5, 0.25)
}

/// `{prefix}{n}` without an allocation: one is asked for per row of a list.
pub fn numbered(prefix: &str, n: usize, emit: &mut dyn FnMut(&str)) {
    let mut buf = [0u8; 32];
    let mut rest = &mut buf[..];
    let _ = write!(rest, "{prefix}{n}");
    let used = 32 - rest.len();
    emit(std::str::from_utf8(&buf[..used]).unwrap_or(prefix));
}

/// The band over a hunk, saying where in the file it is.
pub fn band(text: &str) -> El {
    row()
        .w_full()
        .h(t::BAND_H)
        .items_center()
        .pl(t::CODE_X - 6.0)
        .pr(6.0)
        .gap(2.0)
        .fill(t::card_head())
        .child(
            ui::words(text.to_string(), t::mono_small(), t::muted())
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
}

fn refresh(s: &mut State) {
    s.review.reflow(&s.host);
    s.history.reflow(&s.host);
    s.changes.page.reflow(&s.host);
}

pub fn reload(s: &mut State) {
    s.review.invalidate_paint();
    s.changes.page.forget();
}

pub fn key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let name = match crate::keys::command(s, "diff", ev) {
        Some("diff.cycle-layout") => "diff.cycle-layout",
        Some("diff.cycle-wrap") => "diff.cycle-wrap",
        _ => return false,
    };
    cycle(s, name, tx);
    true
}

/// Moves the layout or the wrap on to its next value, by command name.
pub fn cycle(s: &mut State, name: &str, tx: &mut Tx) {
    match name {
        "diff.cycle-layout" => place::hold(s, tx, |s| {
            let split = s.host.layout == "split";
            s.host.layout = if split { "unified" } else { "split" }.into();
            refresh(s);
        }),
        "diff.cycle-wrap" => place::hold(s, tx, |s| {
            let w = &mut s.host.wrap;
            w.select(w.names()[(w.selected_index() + 1) % w.len()]);
            refresh(s);
        }),
        _ => {}
    }
}

/// The header's one view option: a diff in one column or in two.
pub fn layout_button(s: &State) -> El {
    let split = s.host.layout == "split";
    let (glyph, help) = if split {
        (&ui::ICON_SPLIT, "Unified diff")
    } else {
        (&ui::ICON_UNIFIED, "Split diff")
    };
    ui::icon_button("diff-layout", glyph, false)
        .help(help)
        .help_keys([crate::keys::cap(s, "diff", "diff.cycle-layout")])
        .label(help)
        .on_press(|s: &mut State, tx: &mut Tx| cycle(s, "diff.cycle-layout", tx))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn split_wrap_keeps_pairs_in_sync_through_resize() {
        let files = gitten_core::parse_unified_diff(
            "diff --git a/a.rs b/a.rs\n@@ -1,2 +1,2 @@\n-let old = 1;\n+let updated = some_very_long_function_call_with_a_long_argument(42);\n end\n",
        );
        let mut host = Host::new();
        host.layout = "split".into();
        host.wrap.select("word");
        let mut painted = paint(&prepare(&files, &host), &host, 500.);
        let file = &mut painted[0];
        let len = file.hunks[0].len();
        assert!(len > 2);
        let row = file.row(0, 0, &host.theme);
        let Row::Split(pair) = &*row else { panic!() };
        let (Some(old), Some(new)) = &**pair else {
            panic!()
        };
        assert!(old.old_no.is_some() && new.new_no.is_some());
        drop(row);
        for i in 1..len - 1 {
            let row = file.row(0, i, &host.theme);
            let Row::Split(pair) = &*row else { panic!() };
            let (None, Some(new)) = &**pair else { panic!() };
            assert!(new.new_no.is_none());
        }
        file.reflow(2000., &host);
        assert_eq!(file.hunks[0].len(), 2);
        file.reflow(500., &host);
        host.wrap.select("off");
        file.reflow(500., &host);
        assert_eq!(file.hunks[0].len(), 2);
    }

    #[test]
    fn a_line_is_found_in_one_column_and_in_two() {
        let files = gitten_core::parse_unified_diff(
            "diff --git a/a.rs b/a.rs\n@@ -1,3 +1,3 @@\n one\n-two\n+2\n three\n",
        );
        let mut host = Host::new();
        let mut painted = paint(&prepare(&files, &host), &host, 900.);
        let at = |file: &File| {
            file.hunks[0]
                .places(0.)
                .iter()
                .map(|y| (y / t::LINE_H).round() as usize)
                .collect::<Vec<_>>()
        };
        assert_eq!(at(&painted[0]), [0, 1, 2, 3]);
        host.layout = "split".into();
        painted[0].reflow(900., &host);
        // The change is one row, its two lines side by side.
        assert_eq!(at(&painted[0]), [0, 1, 1, 2]);
    }

    fn unified(r: &Row) -> &Line {
        let Row::Unified(l) = r else { panic!() };
        l
    }
    #[test]
    fn markdown_height_tracks_the_painted_segments_and_source_switch() {
        let files = gitten_core::parse_unified_diff(
            "diff --git a/a.md b/a.md\n@@ -0,0 +1,2 @@\n+## A **change**\n+- a long list item with enough words to wrap at a narrow width\n",
        );
        let mut host = Host::new();
        host.wrap.select("off");
        let mut painted = paint(&prepare(&files, &host), &host, 800.);
        let file = &mut painted[0];
        let wide = file.hunks[0].height();
        assert_eq!(&*unified(&file.row(0, 0, &host.theme)).text, "A change");
        assert!(wide > 2. * t::LINE_H);
        file.reflow(290., &host);
        let h = &file.hunks[0];
        assert!(h.height() > wide);
        let rows = h.len();
        assert_eq!(
            h.height(),
            (0..rows)
                .map(|i| unified(&file.row(0, i, &host.theme)).style.line_height)
                .sum::<f32>()
        );
        assert!(
            unified(&file.row(0, rows - 1, &host.theme))
                .new_no
                .is_none()
        );
        file.hunks[0].rendering = false;
        assert_eq!(file.hunks[0].height(), 2. * t::LINE_H);
        assert_eq!(
            &*unified(&file.row(0, 0, &host.theme)).text,
            "## A **change**"
        );
    }

    #[test]
    fn painted_rows_are_kept_until_the_layout_changes() {
        let files = gitten_core::parse_unified_diff(
            "diff --git a/a.rs b/a.rs\n@@ -0,0 +1,2 @@\n+fn a_function_name_long_enough_to_wrap() {}\n+short\n",
        );
        let host = Host::new();
        let mut painted = adopt(prepare(&files, &host), &host, 2000.);
        let file = &mut painted[0];
        assert_eq!(file.hunks[0].len(), 0, "adopting lays nothing out");
        lay(std::slice::from_ref(file), &[(0, 0)], 1, None, &host);
        let at = |f: &File| std::ptr::from_ref(unified(&f.row(0, 1, &host.theme)));
        let long = unified(&file.row(0, 0, &host.theme)).text.len();
        let (first, version) = (at(file), file.hunks[0].version());
        // Same columns: the layout, and what was painted, stand.
        file.reflow(2001., &host);
        assert_eq!((at(file), file.hunks[0].version()), (first, version));
        file.reflow(200., &host);
        let h = &file.hunks[0];
        assert!(h.version() != version);
        assert!(h.len() > 2);
        assert_eq!(h.height(), h.len() as f32 * t::LINE_H);
        assert_eq!((h.number(0, false), h.number(1, false)), (Some(1), None));
        assert_eq!(h.number(h.len() - 1, false), Some(2));
        assert_eq!(unified(&file.row(0, 0, &host.theme)).number(false), Some(1));
        // The rows painted before went with their layout.
        assert!(unified(&file.row(0, 0, &host.theme)).text.len() < long);
    }

    #[test]
    fn a_layout_made_ahead_matches_one_made_in_place() {
        let files = gitten_core::parse_unified_diff(
            "diff --git a/a.md b/a.md\n@@ -0,0 +1,1 @@\n+a long paragraph of words that has to wrap somewhere\ndiff --git a/b.rs b/b.rs\n@@ -0,0 +1,1 @@\n+fn a_function_name_long_enough_to_wrap_too() {}\n",
        );
        let mut host = Host::new();
        host.font.size = 20.;
        t::use_font(&host.font);
        let prepared = prepare(&files, &host);
        // On a thread of its own, as the loader runs it.
        let ahead =
            std::thread::scope(|s| s.spawn(|| prelay(&prepared, &host, 300.)).join().unwrap());
        let mut early = adopt(prepared.clone(), &host, 300.);
        install(&mut early, ahead);
        let late = adopt(prepared, &host, 300.);
        assert!(!lay(&late, &[(0, 0), (1, 0)], 2, None, &host));
        for f in 0..2 {
            let (a, b) = (&early[f].hunks[0], &late[f].hunks[0]);
            assert!(a.len() > 1);
            assert_eq!((a.len(), a.height()), (b.len(), b.height()));
        }
    }
}
