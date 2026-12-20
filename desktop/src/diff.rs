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
}

pub struct Hunk {
    pub header: String,
    pub lines: Vec<Line>,
}

/// One row's worth of drawing, resolved against the theme.
pub struct Line {
    pub kind: LineKind,
    pub moved: bool,
    pub old_no: Option<u32>,
    pub new_no: Option<u32>,
    text: Rc<str>,
    spans: Rc<[Span]>,
    /// The row's background; `None` on a context row, which shows the card.
    fill: Option<Color>,
    /// Line numbers, legible on `fill` (`Theme::gutter_on`).
    gutter: Color,
}

/// Colours a prepared diff with `theme`. On the UI thread, once per diff
/// and theme: `Rc` text and spans are what make a row free to redraw.
pub fn paint(prepared: &Prepared, theme: &Theme) -> Vec<File> {
    let mut buf: Vec<Run> = Vec::new();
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
            File {
                path: file.path.clone(),
                adds: file.adds,
                dels: file.dels,
                moved,
                hunks: file
                    .hunks
                    .iter()
                    .map(|hunk| Hunk {
                        header: hunk.header.clone(),
                        lines: hunk
                            .lines
                            .iter()
                            .map(|line| paint_line(line, theme, &mut buf))
                            .collect(),
                    })
                    .collect(),
            }
        })
        .collect()
}

fn paint_line(line: &prepared::Line, theme: &Theme, buf: &mut Vec<Run>) -> Line {
    let (surface, _) = surfaces(line.kind, line.moved);
    let (_, plain, _) = theme.diff.line_colors(line.kind, line.moved);
    runs::runs(
        0..line.text.len(),
        &line.tokens,
        &line.spans,
        line.kind,
        line.moved,
        buf,
    );
    let spans: Vec<Span> = buf
        .iter()
        .map(|r| {
            let style = r.kind.map(|k| theme.syntax_on(k, r.surface));
            let mut span =
                Span::new(r.at.start, r.at.end).color(color(style.map_or(plain, |s| s.fg)));
            if style.is_some_and(|s| s.bold) {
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
        old_no: line.old_no,
        new_no: line.new_no,
        text: Rc::from(&*line.text),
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
pub fn line(l: &Line, theme: &Theme, selected: bool) -> El {
    let num = |n: Option<u32>| {
        el().w(44.0).pr(10.0).justify_end().child(ui::words(
            n.map(|n| n.to_string()).unwrap_or_default(),
            t::code(),
            l.gutter,
        ))
    };
    let (glyph, ink) = sign(l.kind, theme);
    let mut row = row()
        .w_full()
        .h(t::LINE_H)
        .items_center()
        .child(num(l.old_no))
        .child(num(l.new_no))
        .child(el().w(18.0).child(ui::words(glyph, t::code(), ink)))
        .child(
            rich_shared(l.text.clone(), l.spans.clone())
                .font(t::code())
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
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
