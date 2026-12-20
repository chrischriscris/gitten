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

use gitten_core::markdown::{Bar, DocRow, Document, Furniture, Layout};
use gitten_core::wrap::Word;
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
    document: Option<Document>,
}

pub struct Hunk {
    pub header: String,
    source: Vec<Line>,
    rendered: Vec<Line>,
    pub rendering: bool,
    height: f32,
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
pub fn paint(prepared: &Prepared, theme: &Theme, width: f32) -> Vec<File> {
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
            let markdown = matches!(
                file.path.rsplit_once('.').map(|(_, ext)| ext),
                Some("md" | "markdown" | "mdx")
            );
            let mut painted = File {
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
                        source: hunk
                            .lines
                            .iter()
                            .map(|line| paint_line(line, theme, &mut buf, None))
                            .collect(),
                    })
                    .collect(),
            };
            painted.reflow(width, theme);
            painted
        })
        .collect()
}

impl Hunk {
    pub fn lines(&self) -> &[Line] {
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
    pub fn reflow(&mut self, width: f32, theme: &Theme) {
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
            for _ in &h.source {
                let Some(DocRow::Line { line, .. }) = doc.row(index) else {
                    unreachable!()
                };
                for seg in 0..doc.rows(index) {
                    let row = paint_line(line, theme, &mut buf, Some((doc, index, seg)));
                    h.height += row.style.line_height;
                    h.rendered.push(row);
                }
                index += 1;
            }
        }
    }
}

fn paint_line(
    line: &prepared::Line,
    theme: &Theme,
    buf: &mut Vec<Run>,
    segment: Option<(&Document, usize, usize)>,
) -> Line {
    let (surface, _) = surfaces(line.kind, line.moved);
    let (_, plain, _) = theme.diff.line_colors(line.kind, line.moved);
    let (text, at, tokens, spans, furniture, continuation, rule_after) = match segment {
        Some((doc, i, seg)) => (
            doc.text(i).unwrap(),
            doc.range(i, seg),
            doc.tokens(i),
            doc.spans(i),
            doc.block(i).unwrap().furniture(),
            seg > 0,
            doc.rule_after(i, seg),
        ),
        None => (
            line.text.as_ref(),
            0..line.text.len(),
            line.tokens.as_ref(),
            line.spans.as_ref(),
            Furniture::default(),
            false,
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
        style: if segment.is_some() {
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
pub fn line(l: &Line, theme: &Theme, selected: bool) -> El {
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
        .child(num(&l.old_no))
        .child(num(&l.new_no))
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn markdown_height_tracks_the_painted_segments_and_source_switch() {
        let files = gitten_core::parse_unified_diff(
            "diff --git a/a.md b/a.md\n@@ -0,0 +1,2 @@\n+## A **change**\n+- a long list item with enough words to wrap at a narrow width\n",
        );
        let host = Host::new();
        let mut painted = paint(&prepare(&files, &host), &host.theme, 800.);
        let file = &mut painted[0];
        let wide = file.hunks[0].height();
        assert_eq!(&*file.hunks[0].lines()[0].text, "A change");
        assert!(wide > 2. * t::LINE_H);
        file.reflow(290., &host.theme);
        let h = &mut file.hunks[0];
        assert!(h.height() > wide);
        assert_eq!(
            h.height(),
            h.lines().iter().map(|l| l.style.line_height).sum::<f32>()
        );
        assert!(h.lines().last().unwrap().new_no.is_none());
        h.rendering = false;
        assert_eq!(h.height(), 2. * t::LINE_H);
        assert_eq!(&*h.lines()[0].text, "## A **change**");
    }
}
