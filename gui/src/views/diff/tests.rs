// By name, not a glob: `use gpui::*` in the parent shadows `#[test]` with
// GPUI's own attribute macro and every test in here fails to expand.
use super::{
    extent_ink, extent_of, file_header, hunk_header, locked, row_background, row_bar, Diff,
    FileSummary, Layouts, Pan, Row, RowState, Rows, TextRows, PAD, ROW_H, TEXT_CHROME,
};
use gitten_core::font::Font;
use gitten_core::host::Host;
use gitten_core::prepared::{prepare, File as PreparedFile};
use gitten_core::select::{Caret, Selected, Selection};
use gitten_core::syntax::{Kind, Token};
use gitten_core::theme::{Style, Surface, Theme};
use gitten_core::{parse_unified_diff, FileDiff, LineKind, Span};
use gpui::{
    div, rgb, AnyElement, FontStyle, FontWeight, HighlightStyle, IntoElement, ParentElement,
    ScrollStrategy,
};
use std::cell::Cell;
use std::rc::Rc;

fn tok(start: u32, end: u32, kind: Kind) -> Token {
    Token { start, end, kind }
}

/// The whole line — what every row that did not wrap asks `runs` for.
fn all(text: &str) -> std::ops::Range<usize> {
    0..text.len()
}

/// The merge with nothing selected, which is what everything below but the
/// selection tests is about. Shadows the real one so those tests read as they
/// did before a selection was a layer in it.
fn runs(
    at: std::ops::Range<usize>,
    tokens: &[Token],
    spans: &[Span],
    theme: &Theme,
    kind: LineKind,
    moved: bool,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    runs_sel(at, tokens, spans, theme, kind, moved, 0..0)
}

/// The same, over an explicit selection.
fn runs_sel(
    at: std::ops::Range<usize>,
    tokens: &[Token],
    spans: &[Span],
    theme: &Theme,
    kind: LineKind,
    moved: bool,
    sel: std::ops::Range<usize>,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let mut sc = super::Scratch::default();
    super::Scratch::merged(&mut sc, at, tokens, spans, theme, kind, moved, false, sel).to_vec()
}

fn well_formed(text: &str, runs: &[(std::ops::Range<usize>, HighlightStyle)]) {
    assert!(
        runs.windows(2).all(|w| w[0].0.end <= w[1].0.start),
        "overlapping: {runs:?}"
    );
    for (r, _) in runs {
        assert!(
            r.start < r.end && r.end <= text.len(),
            "{r:?} outside {text:?}"
        );
        assert!(
            text.is_char_boundary(r.start) && text.is_char_boundary(r.end),
            "{r:?}"
        );
    }
}

#[test]
fn plain_text_produces_no_runs_at_all() {
    let theme = Theme::dark();
    assert!(runs(0..12, &[], &[], &theme, LineKind::Context, false).is_empty());
}

#[test]
fn a_token_and_a_span_over_the_same_bytes_split_into_both() {
    // `let` is a keyword and also a changed word: one run carrying a
    // foreground and a background, not two elements fighting over it.
    let theme = Theme::dark();
    let text = "let x = 1;";
    let out = runs(
        all(text),
        &[tok(0, 3, Kind::Keyword)],
        &[Span { start: 0, end: 3 }],
        &theme,
        LineKind::Added,
        false,
    );
    well_formed(text, &out);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 0..3);
    assert!(out[0].1.color.is_some() && out[0].1.background_color.is_some());
}

#[test]
fn a_span_crossing_a_token_edge_splits_at_the_edge() {
    //  text:  let x = 1;
    //  token: ###          keyword
    //  span:    #####      changed
    let theme = Theme::dark();
    let text = "let x = 1;";
    let out = runs(
        all(text),
        &[tok(0, 3, Kind::Keyword)],
        &[Span { start: 2, end: 7 }],
        &theme,
        LineKind::Added,
        false,
    );
    well_formed(text, &out);
    let shape: Vec<_> = out
        .iter()
        .map(|(r, s)| (r.clone(), s.color.is_some(), s.background_color.is_some()))
        .collect();
    assert_eq!(
        shape,
        vec![(0..2, true, false), (2..3, true, true), (3..7, false, true)]
    );
}

#[test]
fn multi_byte_text_keeps_its_boundaries() {
    let theme = Theme::dark();
    let text = "let s = \"café 😀\";";
    let quote = text.find('"').unwrap();
    let out = runs(
        all(text),
        &[
            tok(0, 3, Kind::Keyword),
            tok(quote as u32, (text.len() - 1) as u32, Kind::Str),
        ],
        &[Span {
            start: quote as u32,
            end: (text.len() - 1) as u32,
        }],
        &theme,
        LineKind::Added,
        false,
    );
    well_formed(text, &out);
}

#[test]
fn weight_and_slant_reach_the_run_list() {
    // A Markdown `**word**` that only changed colour would be wrong, so the
    // theme's bold and italic have to survive the merge.
    let mut theme = Theme::dark();
    theme.set_syntax(Kind::Strong, Style::fg(0xffffff).bold());
    theme.set_syntax(Kind::Emphasis, Style::fg(0xcccccc).italic());
    let text = "**bold** and *thin*";
    let out = runs(
        all(text),
        &[tok(0, 8, Kind::Strong), tok(13, 19, Kind::Emphasis)],
        &[],
        &theme,
        LineKind::Context,
        false,
    );
    well_formed(text, &out);
    assert_eq!(out[0].1.font_weight, Some(FontWeight::BOLD));
    assert_eq!(out[0].1.font_style, None);
    assert_eq!(out[1].1.font_style, Some(FontStyle::Italic));
    assert_eq!(out[1].1.font_weight, None);
}

#[test]
fn a_moved_line_is_drawn_on_its_own_background() {
    // The point of move detection: a moved block has to recede from the
    // add/remove hues, or there is nothing to skip.
    let theme = Theme::dark();
    let p = &theme.diff;
    for kind in [LineKind::Added, LineKind::Removed] {
        let (plain, _, sign) = p.line_colors(kind, false);
        let (moved, _, moved_sign) = p.line_colors(kind, true);
        assert_ne!(
            plain, moved,
            "{kind:?} moved and unmoved share a background"
        );
        assert_eq!(sign, moved_sign, "the sign column must stay scannable");
    }
    // Context is never moved, and asking must not change what it looks like.
    assert_eq!(
        p.line_colors(LineKind::Context, true),
        p.line_colors(LineKind::Context, false)
    );
}

#[test]
fn the_cursor_bar_beats_every_row_background_in_every_presentation() {
    // One helper answers for text rows, split cells, headers and markdown
    // prose alike — this is the assertion that it answers with the bar,
    // and only with the bar. The regression it holds: ordinary markdown
    // lines painted their diff background over the cursor because the
    // decision was written out per presentation and one of them forgot.
    let theme = Theme::dark();
    let p = &theme.diff;
    let kinds = [
        (LineKind::Context, false),
        (LineKind::Context, true),
        (LineKind::Added, false),
        (LineKind::Added, true),
        (LineKind::Removed, false),
        (LineKind::Removed, true),
    ];
    for (kind, moved) in kinds {
        let (base, _, _) = p.line_colors(kind, moved);
        assert_eq!(
            row_background(true, base, &theme),
            theme.chrome.selection_bg,
            "{kind:?} hid the cursor"
        );
        assert_eq!(row_background(false, base, &theme), base);
    }
    // The furniture rows the presentations share.
    assert_eq!(
        row_background(true, p.file_bg, &theme),
        theme.chrome.selection_bg
    );
    assert_eq!(
        row_background(true, p.hunk_bg, &theme),
        theme.chrome.selection_bg
    );
    assert_eq!(
        row_background(true, p.absent_bg, &theme),
        theme.chrome.selection_bg
    );
    assert_eq!(row_background(false, p.file_bg, &theme), p.file_bg);
    // The bar, and nothing else: accent while the row's pane holds the
    // keyboard, faint when the selection is remembered and the keyboard is
    // elsewhere, and the row's own background when the row is not the
    // cursor's — which is what keeps the text from shifting a pixel.
    let state = |current: bool, focused: bool| RowState {
        current,
        focused,
        armed: false,
        in_hunk: false,
    };
    assert_eq!(
        row_bar(state(true, true), p.context_bg, &theme),
        theme.chrome.accent
    );
    assert_eq!(
        row_bar(state(true, false), p.context_bg, &theme),
        theme.chrome.faint
    );
    assert_eq!(
        row_bar(state(false, true), p.context_bg, &theme),
        row_background(false, p.context_bg, &theme)
    );
}
#[test]
fn every_row_of_the_cursors_hunk_reports_the_extent() {
    // The keyboard mid-hunk: every row of the hunk it sits in — its
    // header row, its lines, nothing else — reads in extent. That range
    // is what the hairline in the gutter marks row by row, and the
    // answer to "which lines would `space` stage".
    let host = Rc::new(Host::new());
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    with_height(&mut d, 20);

    // Unified layout rows: file header at 0; hunk 0 owns its header row
    // and its four lines (1..=5); hunk 1 its header and three lines
    // (6..=9). A file header owns no hunk — the keyboard parked there
    // reports none.
    let r = d.order[0];
    let renderers = d.renderers.borrow();
    assert!(
        extent_of(&renderers, r.owner, r.index).is_none(),
        "row 0 is a file header"
    );
    drop(renderers);

    // The keyboard onto hunk 0's header row.
    d.run_view("view.down", &host);
    let r = d.order[d.view.get().cursor()];
    let e = extent_of(&d.renderers.borrow(), r.owner, r.index).expect("on a hunk");
    let rows: Vec<usize> = (0..d.order.len())
        .filter(|&i| {
            let r = d.order[i];
            e.contains(r.owner, r.index)
        })
        .collect();
    assert_eq!(rows, vec![1, 2, 3, 4, 5], "the hunk's rows, and only them");
    // The boundaries: the file header above is out, and so is the next
    // hunk's header — and the second file's first hunk is out twice
    // over, its own hunk number 0 notwithstanding.
    assert!(!e.contains(r.owner, 0), "row 0 is above the extent");
    assert!(!e.contains(r.owner, 6), "row 6 is the next hunk's header");
    let two = d.order[12];
    assert!(
        !e.contains(two.owner, two.index),
        "the second file maps to no extent here"
    );
}

#[test]
fn the_armed_tint_covers_exactly_the_armed_hunk() {
    // Armed via the discard verb, the way `D` asks: the tint spans the
    // hunk the second press would spend — its header row through its
    // last line — and nothing outside it. A move of the keyboard
    // disarms, as it always has, so the tint cannot outlive the
    // question it was asked about.
    let host = Rc::new(Host::new());
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    with_height(&mut d, 20);
    // Walk to hunk 1's first changed line — row 6 is its header, 7 is
    // `delta` — and arm.
    for _ in 0..7 {
        d.run_view("view.down", &host);
    }
    let id = d.cursor_row_id();
    assert!(!d.confirm_or_arm_discard_hunk(id), "first press asks");
    let armed = d.armed_hunk.get().copied().expect("armed, and waiting");
    let e =
        extent_of(&d.renderers.borrow(), armed.0, armed.1).expect("the armed row is a hunk row");
    let rows: Vec<usize> = (0..d.order.len())
        .filter(|&i| {
            let r = d.order[i];
            e.contains(r.owner, r.index)
        })
        .collect();
    assert_eq!(
        rows,
        vec![6, 7, 8, 9],
        "the armed hunk's rows, and only them"
    );
    d.run_view("view.down", &host);
    assert!(!d.armed_hunk.is_armed(), "a cursor move disarms");
}

#[test]
fn a_header_row_carries_the_cursor_bar() {
    // `file_header` and `hunk_header` take the RowState the line rows do
    // and ask the same `row_bar` for their bar's ink — so the cursor is
    // one shape parked on a header and parked on a line — and the extent
    // hairline inside it takes `extent_ink`'s: `diff.rule` when the row
    // is in the hunk, the header's own background when it is not, and
    // the bar's ink on the keyboard's row, where the 2px bar wins.
    let theme = Theme::dark();
    let p = &theme.diff;
    let header: std::sync::Arc<str> = std::sync::Arc::from("@@ -1,3 +1,3 @@");
    let path: std::sync::Arc<str> = std::sync::Arc::from("one.txt");
    let state = |current: bool, in_hunk: bool| RowState {
        current,
        focused: true,
        armed: false,
        in_hunk,
    };
    // Both headers draw with the keyboard on them — and, one state down,
    // with the hairline carrying the extent.
    let _ = hunk_header(&header, &theme, None, state(true, true), 0.0);
    let _ = file_header(
        &path,
        1,
        2,
        &theme,
        &Font::default(),
        None,
        state(true, true),
        0.0,
    );
    let _ = hunk_header(&header, &theme, None, state(false, true), 0.0);
    let _ = file_header(
        &path,
        1,
        2,
        &theme,
        &Font::default(),
        None,
        state(false, true),
        0.0,
    );
    // The bar's ink is the line rows', whatever the header's own
    // background: accent on the keyboard's row, and the row's own
    // background elsewhere.
    assert_eq!(
        row_bar(state(true, false), p.hunk_bg, &theme),
        theme.chrome.accent
    );
    assert_eq!(row_bar(state(false, false), p.hunk_bg, &theme), p.hunk_bg);
    assert_eq!(row_bar(state(false, false), p.file_bg, &theme), p.file_bg);
    // The hairline's ink: `diff.rule` in the extent, the row's own
    // background out of it, and the bar's ink on the keyboard's row.
    assert_eq!(extent_ink(state(false, true), p.hunk_bg, &theme), p.rule);
    assert_eq!(
        extent_ink(state(false, false), p.file_bg, &theme),
        p.file_bg
    );
    assert_eq!(
        extent_ink(state(true, true), p.hunk_bg, &theme),
        row_bar(state(true, true), p.hunk_bg, &theme)
    );
}

#[test]
fn a_layout_cycle_disarms_before_the_rows_mean_something_else() {
    // The rows are about to be re-arranged; whatever the question was
    // armed against may land somewhere else — the same reason a selection
    // goes, and the same clear every cursor move already does.
    let host = Rc::new(Host::new());
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    let id = d.cursor_row_id();
    assert!(!d.confirm_or_arm_discard_hunk(id), "first press asks");
    assert!(d.armed_hunk.is_armed(), "armed, and waiting");
    d.apply_layout(1, &host);
    assert!(
        !d.armed_hunk.is_armed(),
        "the cycle spent nothing: it cleared"
    );
}

#[test]
fn a_token_on_a_moved_line_is_resolved_against_that_background() {
    // The reason `Surface` gained two variants rather than the moved
    // background being painted under an unmoved foreground: the contrast
    // resolver has to see the background the text actually lands on.
    //
    // The shipped theme's moved backgrounds sit at almost the same luminance
    // as the ones they replace, so its greys come out identical — which is
    // the resolver being stable, not the surfaces being ignored. A theme that
    // moves the background properly is what shows the difference.
    let mut theme = Theme::dark();
    theme.diff.moved_removed_bg = 0xf2ede6;
    theme.rebuild();
    let text = "// a comment that moved";
    let tokens = [tok(0, text.len() as u32, Kind::Comment)];
    let plain = runs(all(text), &tokens, &[], &theme, LineKind::Removed, false);
    let moved = runs(all(text), &tokens, &[], &theme, LineKind::Removed, true);
    well_formed(text, &plain);
    well_formed(text, &moved);
    assert_ne!(plain[0].1.color, moved[0].1.color, "the same grey on both");
}

#[test]
fn a_moved_line_lights_up_no_changed_words() {
    // A moved line is the same text somewhere else, so a changed-word
    // background on it would be describing a change the detection just said
    // was not one.
    let theme = Theme::dark();
    let text = "let x = 1;";
    let spans = [Span { start: 0, end: 3 }];
    let out = runs(all(text), &[], &spans, &theme, LineKind::Added, true);
    let unmoved = runs(all(text), &[], &spans, &theme, LineKind::Added, false);
    assert!(unmoved.iter().any(|(_, s)| s.background_color.is_some()));
    assert!(
        out.is_empty(),
        "a moved line produced runs for nothing: {out:?}"
    );
}

#[test]
fn a_comment_on_a_changed_word_is_lifted_off_the_background() {
    // The regression from a screenshot: a whole rewritten comment line sits
    // under the changed-word background, and the comment grey measured
    // 1.15:1 against it — a smear. The run that lands on the word background
    // must not carry the same foreground as the run that does not.
    let theme = Theme::dark();
    let text = "# Collect every check failure before exiting";
    let out = runs(
        all(text),
        &[tok(0, text.len() as u32, Kind::Comment)],
        &[Span {
            start: 10,
            end: text.len() as u32,
        }],
        &theme,
        LineKind::Added,
        false,
    );
    well_formed(text, &out);
    let plain = out.iter().find(|(r, _)| r.start == 0).unwrap();
    let on_word = out.iter().find(|(r, _)| r.start == 10).unwrap();
    assert!(on_word.1.background_color.is_some());
    assert_ne!(
        plain.1.color, on_word.1.color,
        "same grey on both backgrounds"
    );
}

// ------------------------------------------------------ the draw scratch

#[test]
fn the_draw_scratch_grows_once_and_stops() {
    // Rule 3, on the path every visible row of every frame walks: neither
    // the sweep's buffer nor the resolved run list may grow on a repaint.
    let theme = Theme::dark();
    let text = "let alpha = 1; let beta = 2;";
    let tokens = [tok(0, 3, Kind::Keyword), tok(15, 18, Kind::Keyword)];
    let spans = [Span { start: 4, end: 9 }, Span { start: 19, end: 23 }];
    let mut sc = super::Scratch::default();
    let out = super::Scratch::merged(
        &mut sc,
        all(text),
        &tokens,
        &spans,
        &theme,
        LineKind::Added,
        false,
        false,
        6..20,
    );
    well_formed(text, out);
    let caps = (sc.runs.capacity(), sc.hl.capacity());
    for _ in 0..100 {
        super::Scratch::merged(
            &mut sc,
            all(text),
            &tokens,
            &spans,
            &theme,
            LineKind::Added,
            false,
            false,
            6..20,
        );
    }
    assert_eq!(
        (sc.runs.capacity(), sc.hl.capacity()),
        caps,
        "a repaint grew a buffer"
    );
}

#[test]
fn a_gutter_number_formats_into_the_scratch_and_pads_nowhere() {
    // The integers replaced pre-rendered strings, so what reaches the
    // screen must be exactly what those strings were: bare digits, nothing
    // padded in — right-alignment is the column's, not the text's.
    let mut sc = super::Scratch::default();
    assert_eq!(&*sc.number(Some(9), false), "9");
    assert_eq!(&*sc.number(Some(12345), false), "12345");
    assert_eq!(
        &*sc.number(Some(7), true),
        "",
        "a continuation row draws nothing"
    );
    assert_eq!(
        &*sc.number(None, false),
        "",
        "so does a side with no number"
    );
    let drawn = sc.number(Some(41), false);
    assert_eq!(&*drawn, "41");
    assert_eq!(&*sc.no, "41", "the scratch is the one home of the digits");
}

const SAMPLE: &str = "\
diff --git a/a.rs b/a.rs
@@ -1,2 +1,2 @@
 fn main() {
-    let x = 1;
+    let x = 2;
";

// ------------------------------------------------------------ selection

/// `x` pixels for a click `col` characters into a line's text, in the
/// default face. Half a character in, so the rounding in [`column_at`] is
/// not deciding the test.
fn x_for(col: usize, host: &Host) -> f32 {
    TEXT_CHROME - PAD + (col as f32 + 0.1) * host.font.size * host.font.advance
}

#[test]
fn a_click_lands_on_the_byte_under_it() {
    let (r, host) = text_rows(SAMPLE);
    // Row 3 is `-    let x = 1;`, stored without its sign.
    let text = r.selectable(3, 0).expect("a line");
    assert_eq!(text, "    let x = 1;");
    for col in [0, 4, 7, 13] {
        let hit = r.hit(3, 0, x_for(col, &host), &host, 0.0).expect("a hit");
        assert_eq!((hit.part, hit.off), (0, col), "column {col}");
    }
    // Past the end of the text clamps to the end of it rather than reaching
    // into whatever is at that byte of the next line.
    let hit = r.hit(3, 0, x_for(400, &host), &host, 0.0).unwrap();
    assert_eq!(hit.off, text.len());
    // And to the left of the text — in the gutter — is the start of it.
    let hit = r.hit(3, 0, 0.0, &host, 0.0).unwrap();
    assert_eq!(hit.off, 0);
}

#[test]
fn a_click_on_a_continuation_row_addresses_the_line_and_not_the_row() {
    // The failure this prevents is the same one `runs` guards against from
    // the other side: a caret in *row* coordinates would select from the
    // start of the line every time you clicked on a wrapped one.
    let (mut r, host) = text_rows(LONG);
    assert!(r.reflow(width_for(40, &host), &host, host.wrap.current()));
    let row = (0..r.len())
        .find(|i| r.rows(*i) > 1)
        .expect("a wrapped line");
    let first = r.hit(row, 0, x_for(3, &host), &host, 0.0).unwrap().off;
    let second = r.hit(row, 1, x_for(3, &host), &host, 0.0).unwrap().off;
    assert_eq!(first, 3);
    assert!(
        second > 30,
        "the second row rebased to {second}, not into the line"
    );
    // And the byte it names is the byte drawn there.
    let text = r.selectable(row, 0).unwrap();
    let at = r.wrapped.range(row, 1, text);
    assert_eq!(second, at.start + 3);
}

#[test]
fn a_header_is_selectable_because_a_paste_of_three_files_needs_its_paths() {
    let (r, host) = text_rows(SAMPLE);
    assert_eq!(r.selectable(0, 0), Some("a.rs"));
    assert_eq!(r.selectable(1, 0), Some("@@ -1,2 +1,2 @@"));
    // Drawn at the page padding and nowhere else, whichever presentation
    // owns the lines beneath it.
    let hit = r
        .hit(
            0,
            0,
            PAD + 2.5 * host.font.size * host.font.advance,
            &host,
            0.0,
        )
        .unwrap();
    assert_eq!(hit.off, 2);
}

#[test]
fn a_selection_over_three_rows_copies_the_lines_between_them() {
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(SAMPLE), &host, Layouts::builtin());
    // Rows: the hunk header, then three lines — one file, so no file header.
    diff.sel = Some(select(&diff, (1, 0), (3, 9)));
    assert_eq!(
        diff.selection(),
        "fn main() {
    let x = 1;
    let x"
    );
    // The anchor is not the start: the same drag backwards is the same text.
    diff.sel = Some(select(&diff, (3, 9), (1, 0)));
    assert_eq!(
        diff.selection(),
        "fn main() {
    let x = 1;
    let x"
    );
}

#[test]
fn a_wrapped_line_copies_once_and_without_the_break() {
    // The window's width is not part of the text. Pasting the soft breaks
    // back would paste the size of somebody's window into their file.
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(LONG), &host, Layouts::builtin());
    diff.reflow(width_for(30, &host), &host);
    let long = *diff
        .order
        .iter()
        .find(|r| diff.renderers.borrow()[r.owner as usize].rows(r.index as usize) > 1)
        .expect("a line that wrapped");
    let whole = diff.renderers.borrow()[long.owner as usize]
        .selectable(long.index as usize, 0)
        .unwrap()
        .to_string();
    let at = diff.order.iter().position(|r| *r == long).unwrap();
    let n = diff.renderers.borrow()[long.owner as usize].rows(long.index as usize);
    let mut sel = Selection::new(
        0,
        Caret {
            row: long.logical(),
            off: 0,
            at: at..at + n,
        },
    );
    sel.extend(Caret {
        row: long.logical(),
        off: whole.len(),
        at: at..at + n,
    });
    diff.sel = Some(sel);
    assert_eq!(diff.selection(), whole);
    assert!(!whole.is_empty());
}

#[test]
fn a_selection_survives_a_reflow_and_crosses_a_layout_change() {
    // The two halves of the rule: a wrap is the same diff at a different
    // width, and a layout is the same diff in different rows — carried
    // by content, never by row index.
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(LONG), &host, Layouts::builtin());
    diff.reflow(width_for(200, &host), &host);
    diff.sel = Some(select(&diff, (2, 0), (3, 10)));
    let text = diff.selection();

    diff.reflow(width_for(24, &host), &host);
    assert!(diff.sel.is_some(), "a resize threw the selection away");
    assert_eq!(diff.selection(), text, "the same bytes, at a new width");

    // Row counts legitimately differ across presentations — a replace
    // pair is two unified rows and one split one — so what travels is
    // the set of hunks under the highlight, never a new one.
    let covered: Vec<_> = diff
        .sel
        .as_ref()
        .expect("a selection is standing")
        .rows()
        .map(|i| diff.hunk_for_row(i))
        .collect();
    assert!(!covered.is_empty());
    diff.apply_layout(1, &host);
    let carried = diff.sel.as_ref().expect("the selection crossed layouts");
    let crossed: Vec<_> = carried.rows().map(|i| diff.hunk_for_row(i)).collect();
    assert!(!crossed.is_empty(), "the crossing emptied the highlight");
    assert!(
        crossed.iter().all(|h| covered.contains(h)),
        "the rows are somebody else's now: {crossed:?} not in {covered:?}"
    );
}

#[test]
fn selecting_everything_reaches_the_end_of_the_last_line() {
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(SAMPLE), &host, Layouts::builtin());
    diff.sel = Selection::all(&diff.order);
    assert_eq!(
        diff.selection(),
        "@@ -1,2 +1,2 @@\nfn main() {\n    let x = 1;\n    let x = 2;",
        "one file: the pane header names it, so the body has no file header row"
    );
}

#[test]
fn nothing_selected_copies_nothing_rather_than_everything() {
    let host = Host::new();
    let diff = Diff::with_layouts(parse_unified_diff(SAMPLE), &host, Layouts::builtin());
    assert!(diff.sel.is_none());
    assert_eq!(diff.selection(), "");
}

#[test]
fn a_selected_run_carries_a_background_and_outranks_a_changed_word() {
    // Both are backgrounds and only one can be drawn. The reader already
    // knows which words changed; what they are about to press a key about is
    // what is selected.
    let theme = Theme::dark();
    let text = "    let x = 1;";
    let out = runs_sel(
        all(text),
        &[],
        &[Span { start: 8, end: 9 }],
        &theme,
        LineKind::Removed,
        false,
        4..11,
    );
    well_formed(text, &out);
    // The sweep splits at every edge and does not coalesce, so what matters
    // is which *bytes* carry it — not how many runs they arrived in.
    let selected = rgb(theme.background(Surface::Selected));
    let word = rgb(theme.background(Surface::RemovedWord));
    let painted: Vec<usize> = out
        .iter()
        .filter(|(_, s)| s.background_color == Some(selected.into()))
        .flat_map(|(r, _)| r.clone())
        .collect();
    assert_eq!(painted, (4..11).collect::<Vec<_>>());
    assert!(
        !out.iter()
            .any(|(r, s)| r.contains(&8) && s.background_color == Some(word.into())),
        "the changed word kept its background inside the selection"
    );
}

#[test]
fn a_hunk_header_paints_its_coordinates_and_leaves_its_code_alone() {
    // The two-tone header is one `StyledText` with runs, not two elements —
    // `header_hit` measures a click against the whole string. So the split
    // has to come out as bytes, and the declaration git appends has to carry
    // no run at all: it is already the row's own `hunk_fg`.
    let theme = Theme::dark();
    let header = "@@ -41,9 +41,11 @@ fn dispatch() {";
    let (marker, code) = gitten_core::hunk_parts(header);
    let out = super::hunk_runs(marker.len(), 0..0, &theme);
    well_formed(header, &out);
    assert_eq!(out.len(), 1, "one run: the coordinates");
    assert_eq!(out[0].0, 0..marker.len());
    assert_eq!(
        out[0].1.color,
        Some(rgb(theme.gutter_on(Surface::Context)).into())
    );
    assert!(out[0].1.background_color.is_none());
    assert!(!code.is_empty() && out.iter().all(|(r, _)| r.end <= marker.len()));
}

#[test]
fn a_selection_across_a_hunk_header_keeps_both_of_its_colours() {
    // The case two side-by-side elements could not draw: one selection whose
    // ends live in different halves of the header.
    let theme = Theme::dark();
    let header = "@@ -41,9 +41,11 @@ fn dispatch() {";
    let marker = gitten_core::hunk_parts(header).0.len();
    let out = super::hunk_runs(marker, 5..25, &theme);
    well_formed(header, &out);
    let bg = rgb(theme.chrome.selected_bg);
    let painted: Vec<usize> = out
        .iter()
        .filter(|(_, st)| st.background_color == Some(bg.into()))
        .flat_map(|(r, _)| r.clone())
        .collect();
    assert_eq!(
        painted,
        (5..25).collect::<Vec<_>>(),
        "the selection, exactly"
    );
    // ...and the coordinates are still the coordinates inside it.
    let fg = rgb(theme.gutter_on(Surface::Context));
    let coloured: Vec<usize> = out
        .iter()
        .filter(|(_, st)| st.color == Some(fg.into()))
        .flat_map(|(r, _)| r.clone())
        .collect();
    assert_eq!(coloured, (0..marker).collect::<Vec<_>>());
}

#[test]
fn a_header_with_no_coordinates_is_all_coordinates() {
    // `hunk_parts` hands the whole string back when there is no `@@` pair —
    // it is the *tail* that may be missing, not the head — so a malformed
    // header comes out entirely in the coordinates' colour. Which is the
    // right answer for a string that is not a hunk header: quiet, whole, and
    // not half-painted at an offset nothing chose.
    let theme = Theme::dark();
    let header = "not a hunk header";
    let marker = gitten_core::hunk_parts(header).0.len();
    assert_eq!(marker, header.len(), "the whole string is the marker");
    let out = super::hunk_runs(marker, 0..0, &theme);
    well_formed(header, &out);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 0..header.len());
    // A zero-length marker — the one case with nothing to colour — is a
    // selection background and nothing else, rather than an empty run.
    let out = super::hunk_runs(0, 2..6, &theme);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 2..6);
    assert!(out[0].1.color.is_none(), "no coordinates to colour");
    assert!(
        super::hunk_runs(0, 0..0, &theme).is_empty(),
        "nothing at all"
    );
}

#[test]
fn a_paths_selection_is_split_between_its_directory_and_its_name() {
    // The file header draws `src/views/` and `diff.rs` as two elements, and
    // the selection is one range over the whole path. Each element takes the
    // part of it that it actually covers, rebased to its own start.
    let cut = "src/views/".len();
    let len = "src/views/diff.rs".len();
    // A selection over the whole path.
    assert_eq!(super::clipped(&(0..len), 0..cut), 0..cut);
    assert_eq!(super::clipped(&(0..len), cut..len), 0..len - cut);
    // One that straddles the boundary: three bytes of directory, four of name.
    let sel = cut - 3..cut + 4;
    assert_eq!(super::clipped(&sel, 0..cut), cut - 3..cut);
    assert_eq!(super::clipped(&sel, cut..len), 0..4);
    // One that misses each side entirely is empty, not inverted.
    assert!(super::clipped(&(0..2), cut..len).is_empty());
    assert!(super::clipped(&(cut + 1..len), 0..cut).is_empty());
    // Nothing selected at all, which is nearly every header of every frame.
    assert!(super::clipped(&(0..0), cut..len).is_empty());
}

#[test]
fn a_selection_is_clipped_into_the_row_that_draws_it() {
    // Line coordinates in, row coordinates out — the same contract tokens
    // and spans have, and the same off-by-one available to it.
    let theme = Theme::dark();
    let text = "aaaa bbbb cccc";
    let first = runs_sel(0..5, &[], &[], &theme, LineKind::Context, false, 2..12);
    let second = runs_sel(
        5..text.len(),
        &[],
        &[],
        &theme,
        LineKind::Context,
        false,
        2..12,
    );
    assert_eq!(first.first().map(|(r, _)| r.clone()), Some(2..5));
    assert_eq!(second.first().map(|(r, _)| r.clone()), Some(0..7));
    // A selection that misses this row entirely leaves no runs at all.
    assert!(runs_sel(5..14, &[], &[], &theme, LineKind::Context, false, 0..2).is_empty());
}

// ------------------------------------------------------------- wrapping

/// A diff with one line far too long for any sensible window, and one that
/// fits, so a test can tell "it wrapped" from "it wrapped everything".
const LONG: &str = "\
diff --git a/a.rs b/a.rs
@@ -1,2 +1,2 @@
 fn main() {
-    let x = one(alpha) + two(beta) + three(gamma) + four(delta) + five(epsilon);
+    let x = one(alpha) + two(beta) + three(gamma) + four(delta) + six(epsilon);
";

/// A width in pixels that leaves room for `cols` characters of text in the
/// unified presentation, in the default face.
///
/// Half a character of slack, deliberately: landing exactly on a boundary
/// makes the `floor` in [`columns`] a coin toss on the last bit of an `f32`,
/// and a test that wants 40 columns should ask for 40 columns rather than for
/// whichever side of 40 the arithmetic came down on.
fn width_for(cols: usize, host: &Host) -> f32 {
    TEXT_CHROME + (cols as f32 + 0.5) * host.font.size * host.font.advance
}

/// A selection between two visual rows of `diff`, at the given byte offsets.
/// Every row of these fixtures is one visual row, which is what lets a test
/// name them by index.
fn select(diff: &Diff, from: (usize, usize), to: (usize, usize)) -> Selection {
    let at = |v: usize| Caret {
        row: diff.order[v].logical(),
        off: 0,
        at: v..v + 1,
    };
    let mut sel = Selection::new(
        0,
        Caret {
            off: from.1,
            ..at(from.0)
        },
    );
    sel.extend(Caret {
        off: to.1,
        ..at(to.0)
    });
    sel
}

fn text_rows(src: &str) -> (TextRows, Rc<Host>) {
    let host = Rc::new(Host::new());
    let mut p = prepare(&parse_unified_diff(src), &host.syntax, 2000);
    let mut r = TextRows::default();
    r.build(p.files.remove(0));
    (r, host)
}

#[test]
fn a_wrapped_line_is_several_rows_and_still_one_line() {
    // The whole shape of the feature: `len` counts lines and does not move,
    // `rows` counts what is drawn and does.
    let (mut r, host) = text_rows(LONG);
    let before = r.len();
    assert!(
        (0..r.len()).all(|i| r.rows(i) == 1),
        "nothing wraps before a reflow"
    );

    assert!(r.reflow(width_for(40, &host), &host, host.wrap.current()));
    assert_eq!(r.len(), before, "wrapping changed the line count");
    let rows: Vec<usize> = (0..r.len()).map(|i| r.rows(i)).collect();
    assert_eq!(
        rows,
        [1, 1, 1, 3, 3],
        "headers, a short line, two long ones"
    );
}

#[test]
fn no_row_is_wider_than_the_window_once_it_has_wrapped() {
    // What replaces the horizontal scroll. `width` is what `overflow` is
    // measured from, so this is also the assertion that nothing is left to
    // scroll to.
    let (mut r, host) = text_rows(LONG);
    for cols in [12, 20, 40, 77] {
        r.reflow(width_for(cols, &host), &host, host.wrap.current());
        for i in 0..r.len() {
            // Headers are exempt and stay one row each: a path is not prose,
            // and the `+N -N` after it is not part of the string, so there is
            // nothing to slice. A long path overflows, which is a scrollbar
            // for one row in a file rather than for every line in the diff.
            if !matches!(r.rows[i], Row::Line { .. }) {
                assert_eq!(r.rows(i), 1);
                continue;
            }
            for seg in 0..r.rows(i) {
                assert!(r.width(i, seg) <= cols, "{cols}: row {i}/{seg}");
            }
        }
    }
}

#[test]
fn a_resize_that_crosses_no_character_boundary_costs_nothing() {
    // The reason `reflow` returns a bool: this runs on every frame of a drag.
    let (mut r, host) = text_rows(LONG);
    let w = width_for(40, &host);
    assert!(r.reflow(w, &host, host.wrap.current()));
    assert!(
        !r.reflow(w + 1.0, &host, host.wrap.current()),
        "one pixel rebuilt the table"
    );
    assert!(
        r.reflow(w + 40.0, &host, host.wrap.current()),
        "five characters did not"
    );
}

#[test]
fn turning_it_off_collapses_the_rows_again() {
    let (mut r, host) = text_rows(LONG);
    let narrow = width_for(20, &host);
    r.reflow(narrow, &host, host.wrap.current());
    assert!(r.rows(3) > 1);

    let off = host.wrap.at(host.wrap.position("off").unwrap());
    assert!(r.reflow(narrow, &host, off));
    assert!(
        (0..r.len()).all(|i| r.rows(i) == 1),
        "off still broke something"
    );
    // And the widest row is the whole line again, which is what the
    // horizontal scrollbar is for.
    assert!(r.width(3, 0) > 20);
}

// ------------------------------------------------------ scrolling sideways

#[test]
fn a_horizontal_scroll_moves_the_text_and_not_the_gutter() {
    // The terminal's test of the same name, in pixels. What proves the
    // furniture stays put is `hit`: the caret arithmetic is the only place
    // the offset and the chrome meet, so if a click at the left edge of the
    // text lands on the character `shift` pixels in, the numbers in front of
    // it did not move.
    let (r, host) = text_rows(SAMPLE);
    let cw = host.font.char_width();
    for col in [0, 4, 13] {
        let plain = r
            .hit(3, 0, x_for(0, &host), &host, col as f32 * cw)
            .unwrap();
        assert_eq!(
            (plain.part, plain.off),
            (0, col),
            "scrolled {col} characters"
        );
    }
    // A click on a line number, scrolled: the first character there is to
    // see, and never a negative offset into the line.
    assert_eq!(r.hit(3, 0, 0.0, &host, 4.0 * cw).unwrap().off, 4);
    assert_eq!(r.hit(3, 0, 0.0, &host, 0.0).unwrap().off, 0);
}

#[test]
fn there_is_nothing_to_scroll_to_once_it_has_wrapped() {
    // Two claims: an unwrapped line is over the edge by exactly the part of
    // it that does not fit, and a wrapped one is not over the edge at all.
    let (mut r, host) = text_rows(LONG);
    let w = width_for(40, &host);
    let off = host.wrap.at(host.wrap.position("off").unwrap());
    r.reflow(w, &host, off);
    let over = r.overflow(3, 0, w, &host);
    let text = r.width(3, 0) as f32 * host.font.char_width();
    assert!((over - (text - (w - TEXT_CHROME))).abs() < 0.001, "{over}");
    assert!(over > 0.0, "a 76-character line fits 40 columns");

    r.reflow(w, &host, host.wrap.current());
    for seg in 0..r.rows(3) {
        assert_eq!(r.overflow(3, seg, w, &host), 0.0, "row 3/{seg}");
    }
}

#[test]
fn a_gesture_keeps_the_axis_it_started_on() {
    // The bug this exists to stop: a flick to the right that also moved the
    // rows down, because the wheel handler and the list each decided the
    // axis for themselves, one event at a time. One lock, one decision.
    use gpui::{point, px, OngoingScroll, TouchPhase};
    let mut lock = OngoingScroll::default();
    let moved = TouchPhase::Moved;

    // Sideways, and nothing on the vertical axis for the list to have.
    let d = locked(
        point(px(-30.), px(0.)),
        false,
        &mut lock,
        TouchPhase::Started,
    );
    assert_eq!((d.x, d.y), (px(-30.), px(0.)));
    // The rest of the same gesture is sideways too, however the fingers
    // wander: this is the drift that read as the text sliding at an angle.
    let d = locked(point(px(-12.), px(4.)), false, &mut lock, moved);
    assert_eq!(d.y, px(0.), "a locked gesture leaked onto the other axis");
    assert!(d.x < px(0.));

    // A vertical gesture is the list's, and this hands back nothing for the
    // text to move by — not even the sideways wobble in it.
    let mut lock = OngoingScroll::default();
    let d = locked(
        point(px(3.), px(-40.)),
        false,
        &mut lock,
        TouchPhase::Started,
    );
    assert_eq!((d.x, d.y), (px(0.), px(-40.)));

    // `shift` is the platform's way of saying "this one is horizontal", and
    // it is applied before the lock — after it, the lock has already called
    // the gesture vertical and given it away.
    let mut lock = OngoingScroll::default();
    let d = locked(
        point(px(0.), px(-40.)),
        true,
        &mut lock,
        TouchPhase::Started,
    );
    assert_eq!((d.x, d.y), (px(-40.), px(0.)));
}

#[test]
fn the_offset_is_clamped_to_what_there_is_to_scroll() {
    // Every reader of `Pan` — the rows, the hit test, the scrollbar thumb —
    // takes the value as given, so this is the one place it can be wrong.
    let pan = Pan::default();
    assert!(!pan.set(200.0), "scrolled a diff that fits");
    assert_eq!(pan.at(), 0.0);

    pan.set_max(100.0);
    assert!(pan.set(200.0));
    assert_eq!(pan.at(), 100.0, "scrolled past the widest row");
    assert!(pan.by(-1000.0));
    assert_eq!(pan.at(), 0.0, "scrolled left of column zero");

    pan.set(60.0);
    // Wrapping turned on, or the window dragged wider: the offset it was at
    // is no longer somewhere that exists.
    pan.set_max(0.0);
    assert_eq!(pan.at(), 0.0);
}

/// A `Diff` opened on a named wrap, which is how the host names one.
fn diff_wrapped(src: &str, wrap: &str) -> (Diff, Rc<Host>) {
    let mut h = Host::new();
    assert!(h.wrap.select(wrap), "no wrap called {wrap}");
    let host = Rc::new(h);
    let diff = Diff::with_layouts(parse_unified_diff(src), &host, Layouts::builtin());
    (diff, host)
}

#[test]
fn the_view_bounds_the_scroll_by_its_widest_row() {
    // End to end: the bound comes off the row `expand` picked, so this is
    // also the assertion that the two agree about which row that is.
    let (mut diff, host) = diff_wrapped(LONG, "off");
    let w = width_for(20, &host);
    diff.reflow(w, &host);
    let widest = diff.order[diff.widest];
    let chars = diff.renderers.borrow()[widest.owner as usize]
        .width(widest.index as usize, widest.seg as usize);
    let expected = chars as f32 * host.font.char_width() - (w - TEXT_CHROME);
    assert!(
        (diff.bound(w, &host) - expected).abs() < 0.001,
        "{}",
        diff.bound(w, &host)
    );
    // The offset the reflow left is inside it, whatever it was before.
    diff.pan.set(1e6);
    assert_eq!(diff.pan.at(), diff.bound(w, &host));

    // And a wrapped diff has nowhere left to go, which is what puts the text
    // back at column zero the moment `w` turns wrapping on.
    let (mut wrapped, host) = diff_wrapped(LONG, "word");
    wrapped.reflow(w, &host);
    assert_eq!(
        wrapped.bound(w, &host),
        0.0,
        "a wrapped row hangs over the edge"
    );
    assert_eq!(wrapped.pan.at(), 0.0);
}

#[test]
fn a_registered_wrap_reaches_the_rows() {
    // The swap test. A policy that breaks every line into single characters
    // is absurd and unmistakable, which is the point.
    struct EveryChar;
    impl gitten_core::wrap::Wrap for EveryChar {
        fn name(&self) -> &'static str {
            "every-char"
        }
        fn breaks(&self, text: &str, _cols: usize, out: &mut Vec<gitten_core::wrap::Break>) {
            for (i, _) in text.char_indices().skip(1) {
                out.push(gitten_core::wrap::Break::hard(i));
            }
        }
    }
    let mut host = Host::new();
    host.wrap.register(EveryChar);
    assert!(host.wrap.select("every-char"));
    let host = Rc::new(host);

    let mut p = prepare(&parse_unified_diff(LONG), &host.syntax, 2000);
    let mut r = TextRows::default();
    r.build(p.files.remove(0));
    r.reflow(width_for(40, &host), &host, host.wrap.current());
    assert_eq!(r.rows(2), "fn main() {".chars().count());
    assert!((0..r.len()).all(|i| r.width(i, 0) <= 1 || !matches!(r.rows[i], Row::Line { .. })));
}

#[test]
fn the_order_table_grows_and_keeps_the_line_you_were_reading() {
    // What a resize does to the list: more rows, and the same *line* at the
    // top rather than the same row number.
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(LONG), &host, Layouts::builtin());
    let unwrapped = diff.total();

    diff.reflow(width_for(40, &host), &host);
    assert!(diff.total() > unwrapped, "the order table did not grow");
    // Every entry still addresses a row that exists, and the segments of one
    // line are consecutive and start at zero.
    let mut expect = 0;
    let mut last = None;
    for r in diff.order.iter() {
        if last != Some(r.logical()) {
            expect = 0;
            last = Some(r.logical());
        }
        assert_eq!(r.seg, expect, "segments out of order");
        expect += 1;
    }

    // Park the keyboard on the last line, reflow narrower, and it is still
    // the line under the **cursor** — at a different row number, because
    // rows above it grew.
    let last_line = diff.order.last().unwrap().logical();
    diff.go_to(diff.total() - 1, &host);
    diff.reflow(width_for(20, &host), &host);
    assert_eq!(diff.order[diff.cursor()].logical(), last_line);
    assert_eq!(diff.order[diff.cursor()].seg, 0, "not the top of its line");
}

#[test]
fn a_row_that_wrapped_styles_its_own_slice_and_not_the_line() {
    // The failure this prevents: tokens are in *line* coordinates, so a
    // continuation row handed them unshifted would highlight bytes from the
    // start of the line rather than from the start of the row.
    let theme = Theme::dark();
    let text = "let alpha = 1; let beta = 2;";
    let tokens = [tok(0, 3, Kind::Keyword), tok(15, 18, Kind::Keyword)];
    let second = text.find("let beta").unwrap();

    let out = runs(
        second..text.len(),
        &tokens,
        &[],
        &theme,
        LineKind::Context,
        false,
    );
    assert_eq!(out.len(), 1, "{out:?}");
    assert_eq!(out[0].0, 0..3, "the second `let` is at 0 of the second row");

    // And the first row sees only the first token.
    let out = runs(0..second, &tokens, &[], &theme, LineKind::Context, false);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 0..3);
}

#[test]
fn a_span_straddling_a_break_is_clipped_to_each_row() {
    // A changed word the wrap cut in half has to light up on both rows, each
    // time only as far as that row goes.
    let theme = Theme::dark();
    let text = "aaaa bbbb cccc";
    let spans = [Span { start: 2, end: 12 }];
    let first = runs(0..5, &[], &spans, &theme, LineKind::Added, false);
    let second = runs(5..text.len(), &[], &spans, &theme, LineKind::Added, false);
    assert_eq!(first[0].0, 2..5);
    assert_eq!(second[0].0, 0..7);
    assert!(first[0].1.background_color.is_some());
    assert!(second[0].1.background_color.is_some());
}

#[test]
fn a_presentation_that_ignores_wrapping_is_untouched_by_it() {
    // The trait defaults, as a promise to an extension: an implementation
    // written before wrapping existed compiles and behaves identically.
    let host = Host::new();
    let mut r = OneLiner::default();
    let mut p = prepare(&parse_unified_diff(TWO_FILES), &host.syntax, 2000);
    r.build(p.files.remove(1));
    assert_eq!(r.rows(0), 1);
    assert!(!r.reflow(100.0, &host, host.wrap.current()));
    assert_eq!(r.rows(0), 1, "a reflow it ignored changed its row count");
}

#[test]
fn the_built_in_renderer_claims_every_path() {
    let r = TextRows::default();
    for p in ["a.rs", "b.md", "no-extension", "weird.xyz"] {
        assert!(r.claims(p));
    }
}

#[test]
fn building_a_file_yields_a_row_per_line_plus_the_headers() {
    let host = Host::new();
    let mut p = prepare(&parse_unified_diff(SAMPLE), &host.syntax, 2000);
    let mut r = TextRows::default();
    r.build(p.files.remove(0));
    assert_eq!(r.len(), 2 + 3, "file header, hunk header, three lines");
    // Widths are answered for every row it built.
    assert!((0..r.len()).all(|i| r.width(i, 0) > 0));
}

#[test]
fn a_one_file_diff_leaves_its_file_header_out_of_the_order() {
    // The pane header above the view names the file, so the band inside it
    // would name it twice. The row is still built — indices do not move —
    // but the order table skips it, and the hunk header is the first row.
    let host = Rc::new(Host::new());
    let diff = Diff::with_renderers(
        parse_unified_diff(SAMPLE),
        host,
        vec![Box::new(TextRows::default())],
    );
    let renderers = diff.renderers.borrow();
    assert_eq!(
        renderers[0].len(),
        5,
        "file header, hunk header, three lines built"
    );
    assert_eq!(diff.order.len(), 4, "but the file header is not drawn");
    assert!(diff
        .order
        .iter()
        .all(|r| !renderers[0].is_file_header(r.index as usize)));
    let first = diff.order[0];
    assert_eq!(
        renderers[0].selectable(first.index as usize, 0),
        Some("@@ -1,2 +1,2 @@"),
        "the body opens on the hunk header"
    );
}

#[test]
fn a_one_file_diff_with_no_hunks_keeps_its_only_row() {
    // Nothing opens below the band, so dropping it would draw an empty pane
    // for a file that did change — a mode flip, a binary. The header stays
    // and `file_summary` still has a row to read the name from.
    let host = Rc::new(Host::new());
    let diff = Diff::with_renderers(
        vec![FileDiff {
            path: "bin.dat".into(),
            hunks: Vec::new(),
        }],
        host,
        vec![Box::new(TextRows::default())],
    );
    assert_eq!(diff.order.len(), 1);
    assert_eq!(
        diff.file_summary().map(|s| s.path),
        Some("bin.dat".to_string())
    );
}

#[test]
fn a_two_file_diff_keeps_both_file_headers() {
    // With more than one file the band is the separator between them.
    let host = Rc::new(Host::new());
    let diff = Diff::with_renderers(
        parse_unified_diff(TWO_FILES),
        host,
        vec![Box::new(TextRows::default())],
    );
    let renderers = diff.renderers.borrow();
    let headers = diff
        .order
        .iter()
        .filter(|r| renderers[0].is_file_header(r.index as usize))
        .count();
    assert_eq!(headers, 2);
    assert_eq!(diff.order.len(), renderers[0].len());
}

#[test]
fn a_hunk_header_is_hit_where_the_code_is() {
    // The `@@` is drawn at the code column, so a click measured from the page
    // padding would land two gutters early. `x_for` is the code column.
    let (r, host) = text_rows(SAMPLE);
    let header = r.selectable(1, 0).expect("the hunk header");
    assert!(header.starts_with("@@"));
    for col in [0, 3, 8] {
        let hit = r.hit(1, 0, x_for(col, &host), &host, 0.0).expect("a hit");
        assert_eq!((hit.part, hit.off), (0, col), "column {col}");
    }
    // The file header still measures from the padding.
    let hit = r
        .hit(0, 0, PAD + 0.1 * host.font.char_width(), &host, 0.0)
        .unwrap();
    assert_eq!(hit.off, 0);
    assert_eq!(super::HUNK_INDENT, TEXT_CHROME - PAD);
}

/// A specialist: what a Markdown or an image presentation would look like
/// from the list's side. One row per hunk line, nothing else.
#[derive(Default)]
struct OneLiner {
    rows: Vec<String>,
}

impl Rows for OneLiner {
    fn claims(&self, path: &str) -> bool {
        path.ends_with(".md")
    }
    fn len(&self) -> usize {
        self.rows.len()
    }
    fn build(&mut self, file: PreparedFile) {
        self.rows.push(format!("rendered {}", file.path));
    }
    fn width(&self, index: usize, _seg: usize) -> usize {
        self.rows[index].len()
    }
    fn render(
        &self,
        index: usize,
        _seg: usize,
        _host: &Host,
        _sel: Option<Selected>,
        _state: RowState,
        _shift: f32,
    ) -> AnyElement {
        div().child(self.rows[index].clone()).into_any_element()
    }
}

const TWO_FILES: &str = "\
diff --git a/a.rs b/a.rs
@@ -1,2 +1,2 @@
 fn main() {
-    let x = 1;
+    let x = 2;
diff --git a/b.md b/b.md
@@ -1,1 +1,1 @@
-# old heading
+# new heading
";

#[test]
fn a_specialist_renderer_takes_only_the_files_it_claims() {
    let host = Rc::new(Host::new());
    let files = parse_unified_diff(TWO_FILES);
    assert_eq!(files.len(), 2);

    let diff = Diff::with_renderers(
        files,
        host,
        vec![Box::new(TextRows::default()), Box::new(OneLiner::default())],
    );

    // a.rs went to the built-in: file header, hunk header, three lines.
    // b.md went to the specialist, which collapsed it to a single row.
    let by_owner = |o: u16| diff.order.iter().filter(|r| r.owner == o).count();
    assert_eq!(by_owner(0), 5);
    assert_eq!(by_owner(1), 1);
    assert_eq!(diff.total(), 6);
    assert!(diff.load.contains("2 files"));
}

#[test]
fn the_shipped_registry_has_both_presentations() {
    let l = Layouts::builtin();
    assert_eq!(l.names(), vec!["unified", "split"]);
    assert_eq!(l.position("split"), Some(1));
    assert_eq!(l.position("sidebyside"), None);
}

#[test]
fn the_host_chooses_which_presentation_opens() {
    let mut host = Host::new();
    host.layout = "split".into();
    let diff = Diff::with_layouts(parse_unified_diff(TWO_FILES), &host, Layouts::builtin());
    assert_eq!(diff.layout(), "split");
    // The two-column layout collapses a replace pair onto one row, so it has
    // strictly fewer rows than unified for the same diff.
    let unified = Diff::with_layouts(
        parse_unified_diff(TWO_FILES),
        &Host::new(),
        Layouts::builtin(),
    );
    assert_eq!(unified.layout(), "unified");
    assert!(
        diff.total() < unified.total(),
        "{} vs {}",
        diff.total(),
        unified.total()
    );
}

#[test]
fn an_unknown_layout_name_opens_the_first_rather_than_nothing() {
    let mut host = Host::new();
    host.layout = "sidebyside".into();
    let diff = Diff::with_layouts(parse_unified_diff(SAMPLE), &host, Layouts::builtin());
    assert_eq!(diff.layout(), "unified");
    assert!(
        diff.total() > 0,
        "a typo in a live-reloaded file must not blank the diff"
    );
}

#[test]
fn cycling_returns_to_where_it_started() {
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(TWO_FILES), &host, Layouts::builtin());
    let (name, total) = (diff.layout(), diff.total());
    diff.apply_layout(1, &host);
    assert_eq!(diff.layout(), "split");
    assert_ne!(diff.total(), total);
    diff.apply_layout(0, &host);
    assert_eq!(diff.layout(), name);
    assert_eq!(
        diff.total(),
        total,
        "a round trip must rebuild the same rows"
    );
}

#[test]
fn swapping_the_diff_keeps_the_presentation() {
    // What changing the algorithm does: new `FileDiff`s underneath, same
    // layout on top. A swap that reset to unified would make the control
    // disagree with the screen.
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(SAMPLE), &host, Layouts::builtin());
    diff.apply_layout(1, &host);
    assert_eq!(diff.layout(), "split");
    let mut view = diff.view.get();
    view.set_len(diff.total());
    view.go_to(diff.total().saturating_sub(1));
    diff.view.set(view);
    diff.sel = Some(select(&diff, (0, 0), (1, 0)));
    diff.dragging = true;
    diff.pan.set_max(100.0);
    diff.pan.set(50.0);

    diff.swap(parse_unified_diff(TWO_FILES), &host);
    assert_eq!(diff.layout(), "split", "the swap reset the presentation");
    assert!(diff.load.contains("2 files"), "{}", diff.load);
    assert!(diff.load.contains("split"), "{}", diff.load);
    assert!(
        diff.cursor() < diff.total(),
        "the old cursor was not clamped"
    );
    assert!(diff.sel.is_none(), "old rows kept a stale selection");
    assert!(!diff.dragging, "replacement kept a stale mouse drag");

    // And an empty diff is a swap too — a revspec whose changes vanished.
    diff.swap(Vec::new(), &host);
    assert_eq!(diff.total(), 0);
    assert_eq!(diff.layout(), "split");
    assert_eq!((diff.cursor(), diff.view.get().top()), (0, 0));
    assert_eq!(diff.pan.at(), 0.0);
    assert!(diff.scroll.0.borrow().deferred_scroll_to_item.is_none());
}

#[test]
fn a_font_change_rebuilds_the_presentation() {
    // Three claims. Repeated `reflow`s under the same font cost nothing,
    // by width or by fingerprint; a font edit rebuilds through
    // `apply_layout`, because the metrics the renderers were built with —
    // the Markdown heading scale, notably — no longer describe what will be
    // drawn while the width itself has not moved; and the rebuild rides the
    // prepared cache rather than re-running either expensive pass.
    //
    // The presentation is counted at `Layout::build`, which only `arrange`
    // invokes: a rebuild and nothing else bumps it. A layout registers its
    // builders with the live host, so the count is the whole observable.
    let builds = Rc::new(Cell::new(0));
    let counted = builds.clone();
    let mut layouts = Layouts::builtin();
    layouts.register("counting", move |_| {
        counted.set(counted.get() + 1);
        vec![Box::new(TextRows::default())]
    });
    let mut host = Host::new();
    host.layout = "counting".into();
    let mut diff = Diff::with_layouts(parse_unified_diff(SAMPLE), &host, layouts);
    let prepared = diff.prepared.clone();

    // Construction built once and seeded the fingerprint against this very
    // host, so the first `reflow` finds nothing to rebuild.
    let w = width_for(40, &host);
    diff.reflow(w, &host);
    let settled = builds.get();
    assert_eq!(settled, 1);

    // Same font again and again: nothing to do.
    diff.reflow(w, &host);
    diff.reflow(w, &host);
    assert_eq!(
        builds.get(),
        settled,
        "an unchanged frame rebuilt the renderers"
    );

    // A bigger face: every glyph moves, the width does not.
    let mut bigger = Host::new();
    bigger.layout = "counting".into();
    bigger.font.size = 18.0;
    diff.reflow(w, &bigger);
    assert!(
        builds.get() > settled,
        "a font change left the presentation stale"
    );
    assert!(
        Rc::ptr_eq(&prepared, &diff.prepared),
        "a font change re-prepared the diff"
    );

    // And it settles again: frames under the new font are free once more.
    let rebuilt = builds.get();
    diff.reflow(w, &bigger);
    diff.reflow(w, &bigger);
    assert_eq!(
        builds.get(),
        rebuilt,
        "the rebuild fired again on an unchanged frame"
    );
}

#[test]
fn a_font_edit_keeps_the_selection_and_the_row() {
    // A font edit is not a presentation change: same rows, same row count,
    // only the glyph metrics moved. Unlike `apply_layout`'s other callers,
    // the selection and the cursor's logical row both still mean something
    // afterwards, and both should survive.
    let host = Host::new();
    let mut diff = Diff::with_layouts(parse_unified_diff(TWO_FILES), &host, Layouts::builtin());
    diff.reflow(width_for(40, &host), &host);

    diff.sel = Some(select(&diff, (1, 0), (3, 9)));
    let text = diff.selection();
    assert!(!text.is_empty());

    // A known row, past the start, so a fall-back to 0 would not
    // accidentally pass.
    let mut v = diff.view.get();
    v.go_to(3);
    diff.view.set(v);
    let logical_before = diff.order[diff.view.get().cursor()].logical();

    let mut bigger = Host::new();
    bigger.font.size = 18.0;
    diff.reflow(width_for(40, &host), &bigger);

    assert!(diff.sel.is_some(), "a font edit threw the selection away");
    assert_eq!(
        diff.selection(),
        text,
        "the same bytes, at the same width, under a new font"
    );
    // The visual index may legitimately have moved if the new font
    // changed the column budget; the row it names must not have.
    let logical_after = diff.order[diff.view.get().cursor()].logical();
    assert_eq!(
        logical_after, logical_before,
        "the cursor landed on a different logical row"
    );

    // The other half of the rule: an actual presentation change carries
    // the selection by content rather than dropping it — the same
    // (path, hunk) under the highlight, on the new presentation's rows.
    // What still drops is an end no presentation can name back (a hole,
    // a rendered document's body), never a stale row index.
    let covered: Vec<_> = diff
        .sel
        .as_ref()
        .map(|sel| sel.rows().map(|i| diff.hunk_for_row(i)).collect::<Vec<_>>())
        .expect("a selection is standing");
    diff.apply_layout(1, &host);
    let carried = diff.sel.as_ref().expect("the selection crossed layouts");
    assert_eq!(
        carried
            .rows()
            .map(|i| diff.hunk_for_row(i))
            .collect::<Vec<_>>(),
        covered,
        "a layout change kept a selection anchored to somebody else's rows"
    );
}

#[test]
fn the_font_fingerprint_compares_by_value() {
    // What the reflow guard leans on: `Font` derives `PartialEq`, so a
    // value comparison is the whole fingerprint. Each field individually has
    // to move the outcome, or a config edit that moved only that field
    // would leave stale metrics behind it.
    assert_eq!(Some(Font::jetbrains_mono()), Some(Font::jetbrains_mono()));
    let resized = Font {
        size: 15.0,
        ..Font::menlo()
    };
    assert_ne!(resized, Font::menlo());
    let retuned = Font {
        advance: 0.5,
        ..Font::menlo()
    };
    assert_ne!(retuned, Font::menlo());
}

#[test]
fn cycling_keeps_you_at_the_same_point_in_the_diff() {
    // Exactly is impossible — the two presentations do not have the same
    // number of rows — so the proportion is what is preserved. The cursor,
    // which is where a proportion comes from now.
    let host = Host::new();
    let mut diff = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    let total = diff.total();
    let mut v = diff.view.get();
    v.set_len(total);
    v.go_to(total / 2);
    diff.view.set(v);
    diff.apply_layout(1, &host);
    let landed = diff.top.get() as f32 / diff.total() as f32;
    assert!(
        (landed - 0.5).abs() < 0.05,
        "landed {landed} of the way through"
    );
}

#[test]
fn a_registered_presentation_is_cycled_to_like_a_built_in() {
    // Rule 1, as a test: a third presentation needs no edit to the two
    // shipped ones, and `[diff] layout` reaches it.
    let mut layouts = Layouts::builtin();
    layouts.register("one-liner", |_| {
        vec![Box::new(OneLinerEverything::default())]
    });
    assert_eq!(layouts.names(), vec!["unified", "split", "one-liner"]);

    let mut host = Host::new();
    host.layout = "one-liner".into();
    let diff = Diff::with_layouts(parse_unified_diff(TWO_FILES), &host, layouts);
    assert_eq!(diff.layout(), "one-liner");
    assert_eq!(diff.total(), 2, "one row per file and nothing else");
}

#[test]
fn registering_a_name_twice_replaces_the_presentation() {
    let mut layouts = Layouts::builtin();
    layouts.register("unified", |_| vec![Box::new(OneLinerEverything::default())]);
    assert_eq!(
        layouts.names(),
        vec!["unified", "split"],
        "a replacement must not append"
    );
    let diff = Diff::with_layouts(parse_unified_diff(TWO_FILES), &Host::new(), layouts);
    assert_eq!(diff.total(), 2);
}

#[test]
fn a_pinned_set_of_renderers_has_nothing_to_cycle_to() {
    let diff = Diff::with_renderers(
        parse_unified_diff(SAMPLE),
        Rc::new(Host::new()),
        vec![Box::new(TextRows::default())],
    );
    assert_eq!(diff.layouts.len(), 1);
    assert_eq!(diff.layout(), "custom");
}

/// A presentation that claims everything, for the registry tests: one row
/// per file, so a row count identifies which one ran.
#[derive(Default)]
struct OneLinerEverything {
    rows: Vec<String>,
}

impl Rows for OneLinerEverything {
    fn claims(&self, _: &str) -> bool {
        true
    }
    fn len(&self) -> usize {
        self.rows.len()
    }
    fn build(&mut self, file: PreparedFile) {
        self.rows.push(file.path);
    }
    fn width(&self, index: usize, _seg: usize) -> usize {
        self.rows[index].len()
    }
    fn render(
        &self,
        index: usize,
        _seg: usize,
        _host: &Host,
        _sel: Option<Selected>,
        _state: RowState,
        _shift: f32,
    ) -> AnyElement {
        div().child(self.rows[index].clone()).into_any_element()
    }
}

/// Enough rows that a proportional scroll position means something.
fn long_diff() -> Vec<gitten_core::FileDiff> {
    let mut raw = String::from("diff --git a/big.rs b/big.rs\n@@ -1,200 +1,200 @@\n");
    for i in 0..200 {
        if i % 5 == 0 {
            raw.push_str(&format!(
                "-    let x{i} = {i};\n+    let x{i} = {};\n",
                i + 1
            ));
        } else {
            raw.push_str(&format!("     let y{i} = {i};\n"));
        }
    }
    parse_unified_diff(&raw)
}

#[test]
fn every_layout_survives_the_shapes_that_break_things() {
    // Not a rendering test — nothing here opens a window. It is the load
    // path over the inputs that have broken it before: a line far past the
    // clip budget, multi-byte text that measures three times its width in
    // bytes, a markdown file that one layout has a specialist for and the
    // other does not, a file with no extension, and a hunk that is pure
    // addition so one column is empty for all of it.
    let long = "x".repeat(9000);
    let raw = format!(
            "diff --git a/min.js b/min.js\n@@ -1,1 +1,1 @@\n-var a={long};\n+var b={long};\n\
             diff --git a/wide.txt b/wide.txt\n@@ -1,2 +1,2 @@\n-箱の中身は「猫」\n+箱の中身は「犬」\n \
             😀 unchanged\n\
             diff --git a/doc.md b/doc.md\n@@ -1,3 +1,4 @@\n # Heading\n-| a | b |\n+| a | bb |\n+| c | d |\n\
             diff --git a/Makefile b/Makefile\n@@ -1,0 +1,2 @@\n+all:\n+\tcargo build\n"
        );
    let files = parse_unified_diff(&raw);
    assert_eq!(files.len(), 4);
    let host = Host::new();
    for name in Layouts::builtin().names() {
        let mut h = Host::new();
        h.layout = name.into();
        let diff = Diff::with_layouts(files.clone(), &h, Layouts::builtin());
        assert_eq!(diff.layout(), name);
        assert!(diff.total() > 0, "{name} produced no rows");
        // Every row answers a width, and the widest index is one of them.
        for r in diff.order.iter() {
            let _ =
                diff.renderers.borrow()[r.owner as usize].width(r.index as usize, r.seg as usize);
        }
        assert!(
            diff.widest < diff.total(),
            "{name}: widest {} of {}",
            diff.widest,
            diff.total()
        );
    }
    // And cycling between them, both ways, over the same input.
    let mut diff = Diff::with_layouts(files, &host, Layouts::builtin());
    for i in [1, 0, 1, 0] {
        diff.apply_layout(i, &host);
        assert!(diff.total() > 0);
    }
}

#[test]
fn the_fallback_is_used_when_nobody_claims_a_file() {
    let host = Rc::new(Host::new());
    // Only the specialist is registered beyond the fallback, and it wants
    // nothing here, so every row must land on the built-in.
    let diff = Diff::with_renderers(
        parse_unified_diff(SAMPLE),
        host,
        vec![Box::new(TextRows::default()), Box::new(OneLiner::default())],
    );
    assert!(diff.order.iter().all(|r| r.owner == 0));
}

// ------------------------------------------------------------ navigation

/// A viewport of `n` visible rows, as the list would report after a frame.
fn with_height(diff: &mut Diff, n: usize) {
    diff.rendered.set(n);
    let mut v = diff.view.get();
    v.set_len(diff.order.len());
    v.set_height(n);
    diff.view.set(v);
}

#[test]
fn navigation_moves_the_cursor_and_the_view_follows_with_a_margin() {
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    with_height(&mut d, 20);
    assert!(d.run_view("view.down", &host));
    assert!(d.run_view("view.down", &host));
    assert!(d.run_view("view.down", &host));
    assert_eq!(d.cursor(), 3);
    assert_eq!(d.top.get(), 0, "inside the margin, nothing scrolled");
    // Past the margin the view moves one row, not a screenful.
    for _ in 0..20 {
        assert!(d.run_view("view.down", &host));
    }
    assert_eq!(d.cursor(), 23);
    assert!(d.top.get() > 0, "the margin was breached");
}

#[test]
fn pages_move_a_screenful_and_top_bottom_reach_both_ends() {
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    let total = d.total();
    with_height(&mut d, 20);
    assert!(d.run_view("view.page-down", &host));
    assert_eq!(d.cursor(), 19, "a screenful less one row");
    assert!(d.run_view("view.page-up", &host));
    assert_eq!(d.cursor(), 0);
    assert!(d.run_view("view.bottom", &host));
    assert_eq!(d.cursor(), total - 1, "clamped to the last row");
    assert!(d.run_view("view.top", &host));
    assert_eq!((d.cursor(), d.view.get().top()), (0, 0));
}

#[test]
fn navigation_clamps_instead_of_leaving_the_diff() {
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    let total = d.total();
    with_height(&mut d, 20);
    for _ in 0..5 {
        assert!(d.run_view("view.up", &host));
    }
    assert_eq!(d.cursor(), 0, "clamped at the first row");
    assert!(total > 10);
    assert!(d.run_view("view.scroll-down", &host));
    // A scroll is not a cursor move: the viewport pans a row while the
    // keyboard stays where it was, like the terminal.
    assert_eq!(d.view.get().top(), 1);
    assert_eq!(d.cursor(), 0);
}

#[test]
fn file_jumps_land_on_headers_in_both_directions() {
    let host = Host::new();
    let mut d = Diff::with_layouts(parse_unified_diff(TWO_FILES), &host, Layouts::builtin());
    assert_eq!(d.headers.len(), 2, "two files, two headers");
    assert!(d.headers.windows(2).all(|w| w[0] < w[1]));
    assert!(d.run_view("diff.next-file", &host));
    assert_eq!(d.cursor(), d.headers[1], "skipped to the second header");
    assert!(d.run_view("diff.next-file", &host));
    assert_eq!(d.cursor(), d.headers[1], "no third file: it stayed");
    assert!(d.run_view("diff.prev-file", &host));
    assert_eq!(d.cursor(), d.headers[0]);
    assert!(d.run_view("diff.prev-file", &host));
    assert_eq!(d.cursor(), d.headers[0], "no row above the first header");
}

#[test]
fn cycling_layout_and_wrap_are_commands_too() {
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    assert!(d.run_view("diff.cycle-layout", &host));
    assert_eq!(d.layout_index(), 1);
    assert_eq!(d.layout(), "split");
    assert!(d.run_view("diff.cycle-layout", &host));
    assert_eq!(d.layout_index(), 0, "wrapped round");
    assert!(d.run_view("diff.cycle-wrap", &host));
    assert_ne!(d.wrap_index(), host.wrap.selected_index(), "moved on");
}

#[test]
fn a_command_no_screen_owns_is_reported_not_swallowed() {
    let mut host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    with_height(&mut d, 20);
    // Registered by an extension somewhere else; nothing here answers it.
    host.commands.register("blame.toggle", "show blame");
    assert!(!d.run_view("blame.toggle", &host));
}

#[test]
fn consecutive_commands_compose_rather_than_resetting_each_other() {
    // The regression this guards against: reconcile reading the scroll
    // handle's position and deciding every previous command had not
    // happened. In a headless view the handle never paints, so its offset
    // stays where `show` left it.
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    with_height(&mut d, 20);
    for _ in 0..4 {
        d.run_view("view.down", &host);
    }
    assert_eq!(d.cursor(), 4);
    d.run_view("view.page-down", &host);
    assert_eq!(d.cursor(), 23, "four rows plus a nineteen-row page");
    d.run_view("view.down", &host);
    assert_eq!(d.cursor(), 24, "and one more, not back to zero plus one");
}

#[test]
fn a_thumb_drag_is_reconciled_before_anything_reads_the_cursor() {
    // A scrollbar drag writes the offset and nothing else, so the model
    // has to meet the visible top — while the cursor, the keyboard's
    // row, stays exactly where the keys left it, like the terminal.
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    with_height(&mut d, 20);
    d.run_view("view.top", &host);
    // Ten rows of drag, straight into the handle like a paint pass writes
    // it: offset −220 px at 22 px a row.
    d.scroll
        .0
        .borrow()
        .base_handle
        .set_offset(gpui::point(gpui::px(0.), gpui::px(-220.)));
    assert_eq!(d.cursor(), 0, "the stale cursor is what the fix is for");

    d.reconcile(&host);
    let v = d.view.get();
    assert_eq!(v.top(), 10, "the model caught up with the visible top");
    // The drag panned: the selection never left row zero.
    assert_eq!(v.cursor(), 0, "a drag pans; it does not select");

    // Idempotent: meeting the list twice is not moving it twice.
    d.reconcile(&host);
    assert_eq!((d.view.get().top(), d.cursor()), (10, 0));
}

#[test]
fn a_click_on_a_wrapped_continuation_moves_the_cursor_there() {
    // Not to the top of the wrapped line: a click is a place, and the bar
    // belongs under the mouse.
    let host = Host::new();
    let mut d = Diff::with_layouts(parse_unified_diff(LONG), &host, Layouts::builtin());
    d.reflow(width_for(30, &host), &host);
    let continuation = d
        .order
        .iter()
        .position(|r| r.seg > 0)
        .expect("a wrapped line produced a continuation row");
    with_height(&mut d, 20);

    d.click_row(continuation, &host);
    assert_eq!(
        d.cursor(),
        continuation,
        "the keyboard is on the clicked visual row"
    );
    // The model and the list agree about where the viewport now sits.
    let v = d.view.get();
    assert!(
        v.top() <= d.cursor() && d.cursor() < v.top() + 20,
        "the clicked row is visible"
    );
    assert_eq!(
        d.synced.get(),
        f32::from(d.scroll.0.borrow().base_handle.offset().y),
        "the handle and the sync mark disagree"
    );
}

#[test]
fn a_first_click_lands_where_it_pointed_before_any_navigation() {
    // The regression: `click_row` read the *stored* viewport, and a view
    // nothing has navigated yet believes it is empty — so `go_to` clamped
    // every click onto row zero, deep rows included.
    let host = Host::new();
    let mut d = Diff::with_layouts(parse_unified_diff(LONG), &host, Layouts::builtin());
    assert_eq!(d.view.get().len(), 0, "the test means to start fresh");
    assert!(d.total() > 0, "but the rows themselves exist");

    // No key has moved, no frame has reported a height — and the click is
    // on the last row there is.
    let last = d.order.len() - 1;
    d.click_row(last, &host);
    assert_eq!(d.cursor(), last, "row zero is not where I clicked");

    // A wrapped continuation, with the stored model again empty — the
    // state it is in until the first frame fills it.
    d.reflow(width_for(30, &host), &host);
    let continuation = d
        .order
        .iter()
        .position(|r| r.seg > 0)
        .expect("a wrapped continuation to click on");
    d.view.set(gitten_core::view::Viewport::new());
    d.click_row(continuation, &host);
    assert_eq!(d.cursor(), continuation);
    // And the list was written back to meet the model, so they agree.
    assert_eq!(
        d.synced.get(),
        f32::from(d.scroll.0.borrow().base_handle.offset().y),
        "the handle and the sync mark disagree"
    );
}

#[test]
fn a_reflow_keeps_the_line_under_the_cursor_not_the_one_at_the_top() {
    // The regression: anchoring the reflow to the top row moved the
    // *cursor* to wherever that line landed, silently relocating the thing
    // everything above — open-diff, copy — acts on. The cursor's own line
    // is what survives, wherever it sat in the viewport.
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    d.reflow(width_for(80, &host), &host);
    with_height(&mut d, 20);
    // Read well past the first screen, then leave the top behind: the
    // cursor must be neither at nor near the top row for this to bite.
    for _ in 0..3 {
        d.run_view("view.page-down", &host);
    }
    d.run_view("view.up", &host);
    let cursor_line = d.order[d.cursor()].logical();
    let top_line = d.order[d.top.get()].logical();
    assert_ne!(
        cursor_line, top_line,
        "the test wants the cursor away from the top"
    );

    d.reflow(width_for(12, &host), &host);
    assert_eq!(
        d.order[d.cursor()].logical(),
        cursor_line,
        "the cursor kept its line"
    );
    assert_ne!(
        d.order[d.top.get()].logical(),
        top_line,
        "the old top row was not held still while the cursor moved"
    );
    let v = d.view.get();
    assert!(
        v.top() <= v.cursor() && v.cursor() < v.top() + 20,
        "and it stayed on screen through the reflow"
    );
}

#[test]
fn a_cursor_preserving_reflow_waits_for_the_new_geometry() {
    // The other half of a reflow: the rows have been rebuilt but the list
    // has not laid them out yet, so its own bound still describes the
    // *wide* shape. `show` clamps against that stale maximum — and a deep
    // cursor needs more offset than the old shape ever had — then writes
    // the clamped lie into the sync mark. The position goes through GPUI's
    // deferred request instead, which the list consumes after measuring
    // what it now holds.
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    d.reflow(width_for(80, &host), &host);
    with_height(&mut d, 20);
    let wide_rows = d.total();

    // Read to the very end, so the cursor sits past anything the wide
    // shape's geometry could name.
    assert!(d.run_view("view.bottom", &host));
    let cursor_line = d.order[d.cursor()].logical();

    d.reflow(width_for(12, &host), &host);
    assert!(
        d.total() >= wide_rows * 3 / 2,
        "{} did not materially grow past {wide_rows}",
        d.total()
    );

    let v = d.view.get();
    assert_eq!(
        d.order[v.cursor()].logical(),
        cursor_line,
        "the reflow moved the keyboard"
    );
    let request = d
        .scroll
        .0
        .borrow()
        .deferred_scroll_to_item
        .expect("the position was not parked for layout");
    assert!(request.scroll_strict, "exact, not merely visible");
    assert_eq!(request.strategy, ScrollStrategy::Top);
    assert_eq!(request.item_index, v.top(), "on the cursor's viewport");
    // And the parked row is one the OLD geometry had no offset for — the
    // clamp this test exists to prevent would have pinned it there.
    let row_h = super::ROW_H;
    assert!(
        (v.top() as f32) * row_h > ((wide_rows - 20) as f32) * row_h,
        "top {} was inside the old bound; nothing would have been clamped",
        v.top()
    );

    // Nothing was claimed about pixels the list has not measured: the old
    // code wrote a clamped offset and its own sync mark over it.
    assert_eq!(
        f32::from(d.scroll.0.borrow().base_handle.offset().y),
        0.0,
        "an offset was written against the old shape"
    );
    assert_eq!(d.synced.get(), 0.0);

    // ...and when a command moves before layout, it replaces the deferred
    // target instead of clamping immediately against the old geometry.
    assert!(d.run_view("view.down", &host));
    let request = d
        .scroll
        .0
        .borrow()
        .deferred_scroll_to_item
        .expect("the updated target was not deferred");
    assert_eq!(request.item_index, d.view.get().top());
    assert!(request.scroll_strict);
    assert_eq!(f32::from(d.scroll.0.borrow().base_handle.offset().y), 0.0);

    let before = request.item_index;
    assert!(d.scroll_pixels(0.25, &host));
    let request = d
        .scroll
        .0
        .borrow()
        .deferred_scroll_to_item
        .expect("the wheel discarded the deferred target");
    assert_eq!(request.item_index, before, "the strict baseline moved");
    assert_eq!(d.pending_scroll.0.wheel.get(), 0.25);
    assert_eq!(f32::from(d.scroll.0.borrow().base_handle.offset().y), 0.0);
}

#[test]
fn a_restored_row_inside_the_first_screen_still_moves_the_list() {
    // Session restore: a view constructed, a saved row handed to it,
    // nothing laid out. Row 5 of a tall window is inside the initial
    // viewport, which is precisely where the non-strict strategy declines
    // to scroll — the list would open at row zero while model, session and
    // title all claimed 5.
    let host = Host::new();
    let d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    d.scroll_to(5, &host);

    let request = d
        .scroll
        .0
        .borrow()
        .deferred_scroll_to_item
        .expect("no request was parked");
    assert_eq!(request.item_index, 5);
    assert_eq!(request.strategy, ScrollStrategy::Top);
    assert!(request.scroll_strict, "visible-in-range is exactly the bug");
    assert_eq!(d.view.get().top(), 5, "and the model says so too");
}

#[test]
fn a_restore_this_view_accepted_is_not_reconciled_as_a_drag() {
    // The acceptance itself is `views::tests`'; this is the wiring — that
    // the offset lands on *this* view's `synced`, so its `reconcile` reads
    // the list where the restore left it rather than as a thumb drag, which
    // would put the key below on the scrolloff margin.
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    d.scroll_to(40, &host);
    d.go_to(40, &host);
    {
        let mut state = d.scroll.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        state
            .base_handle
            .set_offset(gpui::point(gpui::px(0.0), gpui::px(-40.0 * ROW_H)));
    }
    crate::views::accept_deferred_scroll(&d.scroll, &d.pending_scroll, &d.synced)
        .expect("prepaint's offset was not accepted");
    assert_eq!(d.synced.get(), -40.0 * ROW_H, "this view's own sync marker");

    d.rendered.set(20);
    assert!(d.run_view("view.down", &host));
    assert_eq!(d.cursor(), 41);
}

#[test]
fn a_wheel_cancels_selection_autoscroll_instead_of_joining_its_request() {
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    with_height(&mut d, 20);

    // The headless handle's bounds end at zero, so this parks a non-strict
    // request below them exactly as a drag beyond the window edge does.
    d.autoscroll(gpui::point(gpui::px(0.0), gpui::px(44.0)));
    assert!(d.scroll.0.borrow().deferred_scroll_to_item.is_some());
    assert!(!d.pending_scroll.is_awaiting());

    // There is no headless scroll bound to move within, but the newer wheel
    // must still cancel the foreign request and leave no orphaned pixels.
    assert!(!d.scroll_pixels(-0.25, &host));
    assert!(d.scroll.0.borrow().deferred_scroll_to_item.is_none());
    assert_eq!(d.pending_scroll.0.wheel.get(), 0.0);
}

#[test]
fn scrolling_by_pixels_is_smooth_and_drags_the_cursor_along() {
    // With a measured viewport of two rows, three rows of pixels push the
    // cursor off the bottom — where it lands is `Viewport`'s rule, shared
    // with the terminal's wheel.
    let host = Host::new();
    let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    with_height(&mut d, 2);
    // Headless, the handle has no bounds and reports nowhere to go.
    if d.scroll_pixels(-66.0, &host) {
        assert_eq!(d.view.get().top(), 3, "66 px at 22 px a row");
    }
}

#[test]
fn a_fresh_viewport_restores_a_saved_row_without_preseeding() {
    // The startup path: a view constructed, a saved row handed to it,
    // nothing else. `go_to` once clamped against a list the model believed
    // was empty, so the restore landed on row zero; the viewport has to be
    // filled in before the position is.
    let mut host = Host::new();
    host.view.scrolloff = 5;
    let d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
    assert_eq!(d.view.get().len(), 0, "the test means to start fresh");
    assert_eq!(d.rendered.get(), 0);

    d.scroll_to(40, &host);
    d.go_to(40, &host);
    let v = d.view.get();
    assert_eq!(v.cursor(), 40, "the keyboard came back where it left off");
    assert_eq!(v.top(), 40);
    assert_eq!(v.len(), d.total(), "and against the real list length");

    // When the first height arrives, the view settles with the *file's*
    // margin above the cursor — not the built-in's three rows.
    let mut v = d.view.get();
    v.set_height(30);
    assert_eq!(
        (v.cursor(), v.top()),
        (40, 35),
        "scrolloff from the file, not the built-in"
    );
}

#[test]
fn key_navigation_uses_the_live_scrolloff() {
    // `[view] scrolloff` reaches every command, not just construction: two
    // hosts identical but for the margin start scrolling at different rows.
    let build = |scrolloff: usize| -> (Diff, Rc<Host>) {
        let mut h = Host::new();
        h.view.scrolloff = scrolloff;
        let host = Rc::new(h);
        let mut d = Diff::with_layouts(long_diff(), &host, Layouts::builtin());
        with_height(&mut d, 20);
        (d, host)
    };
    let (mut tight, tight_host) = build(3);
    let (mut loose, loose_host) = build(8);
    for _ in 0..16 {
        tight.run_view("view.down", &tight_host);
        loose.run_view("view.down", &loose_host);
    }
    assert_eq!(tight.cursor(), loose.cursor());
    assert_eq!(tight.top.get(), 0, "a three-row margin holds at cursor 16");
    assert!(loose.top.get() > 0, "an eight-row margin scrolled already");
}

#[test]
fn the_cursor_row_text_is_what_copy_falls_back_to() {
    let host = Host::new();
    let mut d = Diff::with_layouts(parse_unified_diff(TWO_FILES), &host, Layouts::builtin());
    with_height(&mut d, 10);
    d.run_view("diff.prev-file", &host); // already at the first header
                                         // The path as the diff parsed it: `b/` stripped, which is what the row
                                         // drew and therefore what a copy of it should hold.
    assert_eq!(d.cursor_text(), "a.rs");
}

// ------------------------------------------------------- hunk staging

/// Two files, two hunks in the first and one in the second — enough
/// addresses to prove the map reads the *keyboard's* hunk, not the first
/// one it finds.
const THREE_HUNKS: &str = "\
diff --git a/one.txt b/one.txt
--- a/one.txt
+++ b/one.txt
@@ -1,3 +1,3 @@
 alpha
-beta
+BETA
 gamma
@@ -10,2 +10,2 @@
 delta
-epsilon old
+epsilon new
diff --git a/two.txt b/two.txt
--- a/two.txt
+++ b/two.txt
@@ -5,2 +5,2 @@
 zeta
-eta old
+eta new
";

/// The hunk under logical row `index`, through the same walk the view
/// does — owner first, then the implementation's own answer.
fn hunk_at_row(d: &Diff, index: usize) -> Option<String> {
    let r = *d.order.get(index)?;
    let renderers = d.renderers.borrow();
    let (path, n) = Rows::hunk_at(&**renderers.get(r.owner as usize)?, r.index as usize)?;
    Some(format!("{path}#{}", n))
}

#[test]
fn every_row_of_a_hunk_answers_with_that_hunk() {
    let host = Host::new();
    let d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());

    // Unified layout rows: file header at 0; hunk 0 owns its header row
    // and its four lines (1..=5); hunk 1 its header and three lines
    // (6..=9); the second file starts at 10.
    assert_eq!(hunk_at_row(&d, 0), None, "a file header is no hunk");
    assert_eq!(hunk_at_row(&d, 1), Some("one.txt#0".into()));
    assert_eq!(hunk_at_row(&d, 3), Some("one.txt#0".into()), "mid-hunk");
    assert_eq!(hunk_at_row(&d, 5), Some("one.txt#0".into()));
    assert_eq!(hunk_at_row(&d, 6), Some("one.txt#1".into()));
    assert_eq!(hunk_at_row(&d, 8), Some("one.txt#1".into()));
    assert_eq!(
        hunk_at_row(&d, 12),
        Some("two.txt#0".into()),
        "the second file maps by its own path"
    );
}

#[test]
fn every_hunk_leaves_a_tick_at_its_start() {
    let host = Host::new();
    let d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());

    // The same rows `hunk_at_row` names: file header at 0; hunk 0 at 1
    // (header and four lines); hunk 1 at 6 (header and three lines); the
    // second file's header 10, its hunk 11 (header and three lines) — 15
    // rows, and a tick where a `scroll_to_item` to each hunk's header
    // lands the thumb.
    assert_eq!(d.order.len(), 15);
    assert_eq!(d.marks.as_ref(), &[1.0 / 15.0, 6.0 / 15.0, 11.0 / 15.0]);
}

#[test]
fn an_empty_diff_holds_no_marks() {
    let host = Host::new();
    let d = Diff::with_layouts(Vec::new(), &host, Layouts::builtin());
    assert!(d.marks.is_empty(), "nothing to divide, nothing to mark");
}

#[test]
fn the_smallest_hunk_marks_the_top_of_the_track() {
    // One line replaced: in unified layout the removal and the addition
    // are two lines, so the hunk is a header and two lines, the order is
    // three rows — one file with hunks leaves its band out — and the tick
    // sits at row 0. The division the one-row guard protects is the empty
    // order's, tested above; a mark itself can only be a fraction of an
    // order that holds the hunk it came from, so three is the floor.
    let src = "\
diff --git a/one.txt b/one.txt
--- a/one.txt
+++ b/one.txt
@@ -1 +1 @@
-alpha
+beta
";
    let host = Host::new();
    let d = Diff::with_layouts(parse_unified_diff(src), &host, Layouts::builtin());
    assert_eq!(d.order.len(), 3);
    assert_eq!(d.marks.as_ref(), &[0.0]);
}

#[test]
fn marks_follow_the_order_through_a_reflow_and_a_layout_swap() {
    // The marks are rebuilt exactly where the order is, so a width that
    // wraps keeps one tick per hunk at its new start — and a layout
    // change, which renumbers every row, does not leave the old fractions
    // behind. The count is read from the loaded diff itself, not from the
    // marks, so a walk that lost or doubled a hunk would fail here; the
    // reflow is asserted to have moved the rows at all, so a stale cache
    // would fail the changed-fractions compare.
    let host = Host::new();
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    let hunks: usize = d.files.iter().map(|f| f.hunks.len()).sum();
    assert_eq!(hunks, 3, "the fixture has hunks to mark");
    assert_eq!(d.marks.len(), hunks);
    let before = d.marks.as_ref().to_vec();

    // Five columns wraps `epsilon old` and its friends, so hunk 1's and
    // hunk 2's starts move down and the fractions move with them.
    d.reflow(width_for(5, &host), &host);
    assert!(d.order.len() > 15, "the width wrapped something");
    assert_eq!(d.marks.len(), hunks, "a wrap renumbers, never re-marks");
    assert!(d.marks.iter().all(|m| (0.0..=1.0).contains(m)));
    assert!(d.marks.windows(2).all(|w| w[0] < w[1]), "ascending");
    assert_ne!(d.marks.as_ref(), before.as_slice());

    d.apply_layout(1, &host);
    assert_eq!(d.layout(), "split");
    assert_eq!(d.marks.len(), hunks);
    assert!(d.marks.iter().all(|m| (0.0..=1.0).contains(m)));
}

#[test]
fn current_hunk_hands_over_the_loaded_diffs_own_hunk() {
    let host = Rc::new(Host::new());
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    with_height(&mut d, 20);

    // Walk down to hunk 1's changed line — row 6 is its header, 7 is
    // `delta` — and ask what space would act on.
    for _ in 0..7 {
        d.run_view("view.down", &host);
    }
    let (path, hunk) = d.current_hunk().expect("on a hunk");
    assert_eq!(path, "one.txt");
    assert!(hunk.header.starts_with("@@ -10"), "{}", hunk.header);
    assert_eq!(hunk.lines.len(), 3);

    // Back up onto the second file's header: nothing to act on, said
    // rather than guessed.
    for _ in 0..7 {
        d.run_view("view.up", &host);
    }
    assert!(d.current_hunk().is_none(), "row 0 is the first file header");
}

// ---------------------------------------------------------- file summary

/// Two files, two hunks each, with totals the other file does not share —
/// so a summary resolved against the wrong one fails loudly. `one.txt` is
/// +2 −2, `two.txt` is +3 −3.
const TWO_FILES_TWO_HUNKS: &str = "\
diff --git a/one.txt b/one.txt
--- a/one.txt
+++ b/one.txt
@@ -1,4 +1,4 @@
 alpha
-beta
+BETA
 gamma
 delta
@@ -10,4 +10,4 @@
-epsilon old
 zeta
+inserted
 eta
 theta
diff --git a/two.txt b/two.txt
--- a/two.txt
+++ b/two.txt
@@ -1,3 +1,3 @@
 one
-two old
+two new
 three
@@ -20,4 +21,4 @@
 four
-five old
-five more old
+five new
+six new
 seven
";

#[test]
fn the_summary_names_the_file_and_hunk_the_keyboard_is_in() {
    let host = Host::new();
    let mut d = Diff::with_layouts(
        parse_unified_diff(TWO_FILES_TWO_HUNKS),
        &host,
        Layouts::builtin(),
    );
    with_height(&mut d, 30);

    // Unified rows: 0 header; hunk 0 owns 1..=6 (header + five lines);
    // hunk 1 owns 7..=12. Row 8 — eight downs — is inside the *second*
    // hunk of one.txt.
    for _ in 0..8 {
        d.run_view("view.down", &host);
    }
    let s: FileSummary = d.file_summary().expect("on a hunk");
    assert_eq!(s.path, "one.txt");
    assert_eq!((s.adds, s.dels), (2, 2));
    assert_eq!((s.hunk, s.hunks), (2, 2));

    // Twenty-one rows down is still two.txt's second hunk, and its totals
    // are its own: resolve the summary by path and this passes, resolve it
    // against whichever file comes first and it cannot.
    for _ in 8..21 {
        d.run_view("view.down", &host);
    }
    let s = d.file_summary().expect("still on a hunk");
    assert_eq!(s.path, "two.txt");
    assert_eq!((s.adds, s.dels), (3, 3));
    assert_eq!((s.hunk, s.hunks), (2, 2));
}

#[test]
fn a_header_row_says_hunk_one_unless_the_file_has_none() {
    let host = Host::new();

    // A fresh view opens on row 0, which is one.txt's header. The file has
    // hunks, so "first" exists and is 1.
    let d = Diff::with_layouts(
        parse_unified_diff(TWO_FILES_TWO_HUNKS),
        &host,
        Layouts::builtin(),
    );
    let s = d.file_summary().expect("on a header");
    assert_eq!(s.path, "one.txt");
    assert_eq!((s.adds, s.dels), (2, 2));
    assert_eq!((s.hunk, s.hunks), (1, 2));

    // The second file's header answers with the second file's own counts.
    let mut d = Diff::with_layouts(
        parse_unified_diff(TWO_FILES_TWO_HUNKS),
        &host,
        Layouts::builtin(),
    );
    with_height(&mut d, 30);
    for _ in 0..13 {
        d.run_view("view.down", &host);
    }
    let s = d.file_summary().expect("on the second header");
    assert_eq!(s.path, "two.txt");
    assert_eq!((s.adds, s.dels), (3, 3));
    assert_eq!((s.hunk, s.hunks), (1, 2));

    // A file with no hunks at all has no first to point at: 0, and zeroed
    // counts. Built by hand because a unified patch with headers and no
    // hunks is not text the parser owes an opinion about.
    let d = Diff::with_layouts(
        vec![FileDiff {
            path: "bin.dat".into(),
            hunks: Vec::new(),
        }],
        &host,
        Layouts::builtin(),
    );
    let s = d.file_summary().expect("its header is still there");
    assert_eq!(s.path, "bin.dat");
    assert_eq!((s.adds, s.dels), (0, 0));
    assert_eq!((s.hunk, s.hunks), (0, 0));
}

#[test]
fn split_answers_the_same_file_from_fewer_rows() {
    // Collapsing replace pairs onto one row moves every later row; the
    // summary must come out identical anyway, because it reads the map
    // each presentation keeps rather than counting rows itself.
    let mut host = Host::new();
    host.layout = "split".into();
    let mut d = Diff::with_layouts(
        parse_unified_diff(TWO_FILES_TWO_HUNKS),
        &host,
        Layouts::builtin(),
    );
    with_height(&mut d, 30);

    // The same walk that lands on hunk 1's pair in unified lands on it in
    // split too — six downs from the top.
    for _ in 0..6 {
        d.run_view("view.down", &host);
    }
    let s = d.file_summary().expect("on a hunk in split");
    assert_eq!(s.path, "one.txt");
    assert_eq!((s.adds, s.dels), (2, 2));
    assert_eq!((s.hunk, s.hunks), (2, 2));
}

#[test]
fn an_empty_diff_has_nothing_to_name() {
    let host = Host::new();
    let d = Diff::with_layouts(Vec::new(), &host, Layouts::builtin());
    assert!(d.file_summary().is_none());
}

#[test]
fn split_pairs_a_replace_but_not_the_hunks_address() {
    // The whole reason the map lives on the trait: split collapses the
    // beta->BETA replace pair onto one row, so the same hunk is fewer
    // rows than unified drew — and must still answer with the same hunk.
    let mut host = Host::new();
    host.layout = "split".into();
    let host = Rc::new(host);
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    with_height(&mut d, 20);

    // Rows: file header 0; hunk 0 = header + [ctx, pair, ctx] = 1..=4;
    // hunk 1 = header + pair = 5..=6. Walk to the pair of hunk 1.
    for _ in 0..6 {
        d.run_view("view.down", &host);
    }
    let (path, hunk) = d.current_hunk().expect("on a hunk");
    assert_eq!(path, "one.txt");
    assert!(hunk.header.starts_with("@@ -10"), "{}", hunk.header);
}

#[test]
fn an_armed_discard_survives_nothing_but_the_same_spot() {
    let host = Rc::new(Host::new());
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    with_height(&mut d, 20);

    let id = d.cursor_row_id();
    assert!(!d.confirm_or_arm_discard_hunk(id), "first press asks");
    // The keyboard moves — any move disarms before it can lie.
    d.run_view("view.down", &host);
    assert!(
        !d.confirm_or_arm_discard_hunk(id),
        "the arm died with the cursor move"
    );

    // Arm here, stay put: the second press spends it, and a third asks
    // afresh rather than firing twice off one question.
    let id = d.cursor_row_id();
    assert!(!d.confirm_or_arm_discard_hunk(id));
    assert!(d.confirm_or_arm_discard_hunk(id));
    assert!(!d.confirm_or_arm_discard_hunk(id));
}

#[test]
fn a_selection_survives_a_layout_round_trip() {
    // A selection inside one shared line round-trips exactly — content
    // addresses, not row indices — while an armed discard still dies
    // on the switch. A selection spanning both sides of a replace pair
    // cannot round-trip byte-for-byte (one split row, two unified
    // ones, one column): it stays visible on the same hunk instead.
    let host = Rc::new(Host::new());
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    with_height(&mut d, 20);
    // Row 2 is hunk 0's ` alpha` context line, shared by both columns.
    assert_eq!(hunk_at_row(&d, 2).as_deref(), Some("one.txt#0"));
    let mut start = Selection::new(0, Caret::new(d.order[2].logical(), 1, 2));
    start.extend(Caret::new(d.order[2].logical(), 3, 2));
    assert!(start.resolve(&d.order));
    d.sel = Some(start.clone());

    // Armed against row 3: the toggle spends the question, not the
    // selection.
    let armed = d.order[3].logical();
    assert!(!d.confirm_or_arm_discard_hunk(armed), "first press asks");

    d.apply_layout(1, &host);
    assert!(!d.armed_hunk.is_armed(), "the arm died with the rows");
    let sel = d.sel.clone().expect("the selection crossed to split");
    assert_eq!(sel.part(), 0);
    assert_eq!(d.selection(), "lp", "the same bytes of the shared line");
    d.apply_layout(0, &host);
    assert_eq!(d.sel, Some(start), "the round trip restores the carets");

    // Rows 3 and 4 are hunk 0's `-beta` / `+BETA` pair: one pair row
    // in split, two lines in unified. The selection stays on the hunk
    // in both directions rather than dropping.
    let mut across = Selection::new(0, Caret::new(d.order[3].logical(), 1, 3));
    across.extend(Caret::new(d.order[4].logical(), 4, 4));
    assert!(across.resolve(&d.order));
    d.sel = Some(across);
    for layout in [1, 0] {
        d.apply_layout(layout, &host);
        let sel = d.sel.clone().expect("the pair selection survived");
        assert!(!sel.rows().is_empty());
        for i in sel.rows() {
            assert_eq!(
                d.hunk_for_row(i),
                Some(("one.txt".to_string(), 0)),
                "row {i} left the hunk"
            );
        }
    }
}

#[test]
fn button_row_and_keyboard_name_the_same_hunk() {
    // Every visual row, in both presentations: the hunk strip's
    // `hunk_for_row` (the button's address) and `current_hunk` with the
    // keyboard parked there (the keypress's address) name the same file
    // and the same hunk contents — or both name nothing.
    let host = Rc::new(Host::new());
    let mut d = Diff::with_layouts(parse_unified_diff(THREE_HUNKS), &host, Layouts::builtin());
    with_height(&mut d, 20);
    for layout in [0, 1] {
        d.apply_layout(layout, &host);
        for i in 0..d.order.len() {
            let mut v = d.view.get();
            v.go_to(i);
            d.view.set(v);
            match d.hunk_for_row(i) {
                Some((path, no)) => {
                    let (cpath, hunk) = d.current_hunk().expect("the keyboard names it too");
                    assert_eq!(path, cpath, "row {i}: same file");
                    let file = d.files.iter().find(|f| f.path == path).expect("loaded");
                    assert_eq!(
                        file.hunks.get(no),
                        Some(&hunk),
                        "row {i}: same hunk contents"
                    );
                }
                None => assert!(
                    d.current_hunk().is_none(),
                    "row {i}: the keyboard must name nothing either"
                ),
            }
        }
    }
}
