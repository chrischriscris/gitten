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
//! The colouring is done once, when a diff lands (`paint`), not per frame:
//! a row on screen is a refcount bump on text and spans that already exist.

use crate::state::State;
use gitten_core::align::{Slot, align};
use gitten_core::markdown::{Bar, DocRow, Document, Furniture, Layout};
use gitten_core::wrap::{Word, Wrapped};
use rune::{Align, KeyEvent, Side, Tx, col};
use std::rc::Rc;

use gitten_core::host::Host;
use gitten_core::prepared::{self, Prepared};
use gitten_core::runs::{self, Run, surfaces};
use gitten_core::theme::{Rgb, Surface, Theme};
use gitten_core::{FileDiff, LineKind};
use rune::{Color, El, Span, el, rich_shared, row};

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

/// One file, coloured.
pub struct File {
    pub path: String,
    pub adds: usize,
    pub dels: usize,
    pub moved: usize,
    pub hunks: Vec<Hunk>,
    flow: Option<(bool, usize, &'static str)>,
    document: Option<Document>,
}

pub struct Hunk {
    pub header: String,
    raw: Vec<prepared::Line>,
    slots: Vec<Slot>,
    source: Vec<Row>,
    rendered: Vec<Row>,
    pub rendering: bool,
    height: f32,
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

/// Colours a prepared diff with `theme`. On the UI thread, once per diff
/// and theme: `Rc` text and spans are what make a row free to redraw.
pub fn paint(prepared: &Prepared, host: &Host, width: f32) -> Vec<File> {
    prepared
        .files
        .iter()
        .map(|file| {
            let moved = file
                .hunks
                .iter()
                .flat_map(|h| &h.lines)
                .filter(|l| l.moved && l.kind != LineKind::Context)
                .count();
            let markdown = matches!(
                file.path.rsplit_once('.').map(|(_, ext)| ext),
                Some("md" | "markdown" | "mdx")
            );
            let mut painted = File {
                flow: None,
                document: markdown.then(|| {
                    let mut doc = Document::new(Layout::monospaced());
                    doc.push(file.clone());
                    doc
                }),
                path: file.path.clone(),
                adds: file.adds,
                dels: file.dels,
                moved,
                hunks: file
                    .hunks
                    .iter()
                    .map(|hunk| Hunk {
                        header: hunk.header.clone(),
                        rendered: Vec::new(),
                        rendering: markdown,
                        height: 0.,
                        raw: hunk.lines.clone(),
                        slots: Vec::new(),
                        source: Vec::new(),
                    })
                    .collect(),
            };
            painted.reflow(width, host);
            painted
        })
        .collect()
}

impl Line {
    /// The line number this row names on one side — a continuation
    /// row names none, since its number already showed on the row above.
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
    pub fn lines(&self) -> &[Row] {
        if self.rendering {
            &self.rendered
        } else {
            &self.source
        }
    }
    pub fn height(&self) -> f32 {
        if self.rendering {
            self.height
        } else {
            self.source.len() as f32 * t::LINE_H
        }
    }
}
impl File {
    pub fn markdown(&self) -> bool {
        self.document.is_some()
    }
    pub fn reflow(&mut self, width: f32, host: &Host) {
        let theme = &host.theme;
        let wrap = host.wrap.current();
        let split = host.layout == "split";
        let space = if split {
            width * 0.5 - 62.
        } else {
            width - 106.
        };
        let cols = if width <= 0. || !wrap.breaks_lines() {
            0
        } else {
            ((space - 6.) / t::md_cell(t::code().size)).max(1.) as usize
        };
        let key = (split, cols, wrap.name());
        if self.flow != Some(key) {
            self.flow = Some(key);
            let mut buf = Vec::new();
            for h in &mut self.hunks {
                let lines = &h.raw;
                let wrapped = if cols == 0 {
                    Wrapped::default()
                } else {
                    Wrapped::build(lines.iter().map(|l| (l.text.as_ref(), cols)), wrap)
                };
                h.source.clear();
                let mut cell = |i: usize, seg: usize| {
                    let l = &lines[i];
                    paint_line(
                        l,
                        theme,
                        &mut buf,
                        Segment::Source(wrapped.range(i, seg, &l.text), seg),
                    )
                };
                if split {
                    if h.slots.is_empty() {
                        h.slots = align(&lines.iter().map(|l| l.kind).collect::<Vec<_>>());
                    }
                    for slot in &h.slots {
                        let left = slot.left().map(|i| i as usize);
                        let right = slot.right().map(|i| i as usize);
                        let count = |i: Option<usize>| i.map_or(0, |i| wrapped.rows(i));
                        for seg in 0..count(left).max(count(right)) {
                            let mut side = |i: Option<usize>| {
                                i.filter(|&i| seg < wrapped.rows(i)).map(|i| cell(i, seg))
                            };
                            h.source
                                .push(Row::Split(Box::new((side(left), side(right)))));
                        }
                    }
                } else {
                    for i in 0..lines.len() {
                        for seg in 0..wrapped.rows(i) {
                            h.source.push(Row::Unified(cell(i, seg)));
                        }
                    }
                }
            }
        }
        let Some(doc) = &mut self.document else {
            return;
        };
        // A worker may finish before the first layout callback. Avoid
        // materializing a visual row per character while width is unknown.
        if width <= 0. {
            return;
        }
        if !doc.reflow(
            &|block| {
                let f = block.furniture();
                ((width - t::MD_GUTTER - t::md_indent(f) - t::MD_STEP)
                    / t::md_cell(t::md_style(f).size))
                .max(1.) as usize
            },
            &Word,
        ) {
            return;
        }
        let mut buf = Vec::new();
        let mut index = 1;
        for h in &mut self.hunks {
            index += 1; // hunk header
            h.rendered.clear();
            h.height = 0.;
            for _ in &h.raw {
                let Some(DocRow::Line { line, .. }) = doc.row(index) else {
                    unreachable!()
                };
                for seg in 0..doc.rows(index) {
                    let row = paint_line(line, theme, &mut buf, Segment::Document(doc, index, seg));
                    h.height += row.style.line_height;
                    h.rendered.push(Row::Unified(row));
                }
                index += 1;
            }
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
pub fn line(l: &Row, theme: &Theme, selected: bool) -> El {
    match l {
        Row::Unified(l) => cell(l, theme, selected, None),
        Row::Split(pair) => {
            let (left, right) = &**pair;
            let pane = |line: &Option<Line>, old| {
                el().flex_basis(0.)
                    .grow(1.)
                    .min_w(0.)
                    .h_full()
                    .children(line.as_ref().map(|l| cell(l, theme, selected, Some(old))))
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
        el().w(44.0).pr(10.0).justify_end().children(
            n.as_ref()
                .map(|n| rune::text(n.clone()).font(t::code()).color(l.gutter)),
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
            el().w(18.).child(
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

/// A muted row between hunks or under a clipped file: `⋯ 76 more lines`, a
/// hunk header.
pub fn fold(text: &str, theme: &Theme) -> El {
    row().w_full().h(t::LINE_H).items_center().pl(106.0).child(
        ui::words(text.to_string(), t::code(), color(theme.diff.hunk_fg))
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    )
}

fn refresh(s: &mut State) {
    s.review.reflow(&s.host);
    if let Some(d) = &mut s.diff {
        for file in &mut d.painted {
            file.reflow(s.changes.width, &s.host);
        }
    }
}

pub fn reload(s: &mut State) {
    s.review.invalidate_paint();
    s.diff = None;
    s.show_current_file();
}

fn layout(s: &mut State, i: usize) {
    s.host.layout = if i == 1 { "split" } else { "unified" }.into();
    refresh(s);
}

pub fn key(s: &mut State, ev: &KeyEvent) -> bool {
    match crate::keys::command(s, "diff", ev) {
        Some("diff.cycle-layout") => layout(s, usize::from(s.host.layout != "split")),
        Some("diff.cycle-wrap") => {
            let w = &mut s.host.wrap;
            w.select(w.names()[(w.selected_index() + 1) % w.len()]);
            refresh(s);
        }
        _ => return false,
    }
    true
}

pub fn controls(s: &State) -> El {
    let on = s.host.wrap.current().breaks_lines();
    row()
        .items_center()
        .gap(6.)
        .child(ui::segmented(
            "diff-layout",
            &["Unified", "Split"],
            usize::from(s.host.layout == "split"),
            layout,
        ))
        .child(
            ui::chip("Wrap", on)
                .key("diff-wrap")
                .focusable(true)
                .on_press(|s: &mut State, _: &mut Tx| {
                    let w = &mut s.host.wrap;
                    if w.current().breaks_lines() {
                        s.changes.last_wrap = Some(w.selected());
                        w.select("off");
                    } else {
                        w.select(s.changes.last_wrap.unwrap_or("word"));
                    }
                    refresh(s);
                }),
        )
        .child(
            ui::Button::new("diff-algorithm", format!("{} ⌄", s.host.differ.selected()))
                .small()
                .ghost()
                .build()
                .on_press(|s: &mut State, _: &mut Tx| {
                    s.changes.algorithm_menu = !s.changes.algorithm_menu
                }),
        )
}

pub fn overlay(root: El, s: &State) -> El {
    if !s.changes.algorithm_menu {
        return root;
    }
    let mut list = col().w_full();
    for name in s.host.differ.names() {
        list = list.child(
            row()
                .key(format!("diff-algorithm-{name}"))
                .w_full()
                .h(32.)
                .px(8.)
                .items_center()
                .radius(t::RADIUS_ROW)
                .hover_fill(t::row_on())
                .focusable(true)
                .child(ui::ui(name))
                .child(ui::spring())
                .children(
                    (name == s.host.differ.selected())
                        .then(|| ui::words("✓", t::ui(), t::accent_text())),
                )
                .on_press(move |s: &mut State, _: &mut Tx| {
                    s.changes.algorithm_menu = false;
                    if s.changes.overrides.algorithm.as_deref() != Some(name)
                        && s.host.differ.select(name)
                    {
                        s.changes.overrides = gitten_core::differ::Overrides::algorithm(name);
                        reload(s);
                    }
                }),
        );
    }
    root.child(
        el().key("diff-algorithm-backdrop")
            .w_full()
            .h_full()
            .anchored_backdrop("diff-algorithm")
            .on_press(|s: &mut State, _: &mut Tx| s.changes.algorithm_menu = false),
    )
    .child(
        ui::floating("diff-algorithm-menu")
            .anchored_fit("diff-algorithm", Side::Bottom, Align::Start, 6.)
            .w(180.)
            .px(6.)
            .py(6.)
            .on_escape(|s: &mut State, _: &mut Tx| s.changes.algorithm_menu = false)
            .child(ui::bar(list.scroll(Default::default()).max_h(320.))),
    )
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
        let rows = file.hunks[0].lines();
        assert!(rows.len() > 2);
        let Row::Split(pair) = &rows[0] else { panic!() };
        let (Some(old), Some(new)) = &**pair else {
            panic!()
        };
        assert!(old.old_no.is_some() && new.new_no.is_some());
        for row in &rows[1..rows.len() - 1] {
            let Row::Split(pair) = row else { panic!() };
            let (None, Some(new)) = &**pair else { panic!() };
            assert!(new.new_no.is_none());
        }
        file.reflow(2000., &host);
        assert_eq!(file.hunks[0].lines().len(), 2);
        file.reflow(500., &host);
        host.wrap.select("off");
        file.reflow(500., &host);
        assert_eq!(file.hunks[0].lines().len(), 2);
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
        assert_eq!(&*unified(&file.hunks[0].lines()[0]).text, "A change");
        assert!(wide > 2. * t::LINE_H);
        file.reflow(290., &host);
        let h = &mut file.hunks[0];
        assert!(h.height() > wide);
        assert_eq!(
            h.height(),
            h.lines()
                .iter()
                .map(|l| unified(l).style.line_height)
                .sum::<f32>()
        );
        assert!(unified(h.lines().last().unwrap()).new_no.is_none());
        h.rendering = false;
        assert_eq!(h.height(), 2. * t::LINE_H);
        assert_eq!(&*unified(&h.lines()[0]).text, "## A **change**");
    }
}
