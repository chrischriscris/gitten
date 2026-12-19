use super::*;

/// One row's worth of a line, without copying the line when it is all of it.
///
/// The common case by far — most lines fit — and it is a refcount bump twice
/// over: the `Arc` is cloned and GPUI's `SharedString` adopts it as its own
/// heap representation. Only the shortest lines (23 bytes or fewer) are copied,
/// inline into the string itself. A row that *did* wrap cannot borrow — GPUI's
/// elements are `'static`, so `StyledText` only ever takes owned text — but it
/// goes in by reference all the same: `SharedString::from(&str)` copies into
/// the inline representation for a window-width slice of 23 bytes or less and
/// heap-allocates exactly once past that, where the `to_string()` it replaced
/// allocated twice (the `String`, then the `Arc` adopted from it).
pub(crate) fn slice(text: &std::sync::Arc<str>, at: &Range<usize>) -> SharedString {
    match at.start == 0 && at.end == text.len() {
        true => SharedString::from(text.clone()),
        false => SharedString::from(&text[at.clone()]),
    }
}

/// The frame every row in the list is drawn in: exactly [`ROW_H`] tall, and
/// never narrower than the window.
///
/// The width is what makes a row's background the *row's* — a line's colour runs
/// to the right edge of the view instead of stopping after its last character,
/// which is what every diff viewer worth reading does and what makes a run of
/// additions read as a block rather than as a ragged margin.
///
/// `min_w_full` and not a measured width, because `uniform_list` lays each
/// visible row out as its own root against the viewport's width — so 100% is "to
/// the right edge of the window" and the fill costs nothing to compute. A
/// *minimum* and not a width, because the one row the list measures to decide its
/// item height is laid out against `MaxContent`, where a percentage has no parent
/// width to resolve against: `w_full` there is zero, and a row of zero height is a
/// list that draws nothing.
///
/// What a line wider than the window does is *not* make the row wider — the row
/// is the viewport, always, and the text is clipped inside it by [`scrolled`].
/// See the module note on scrolling sideways.
pub(crate) fn row_frame() -> Div {
    div().flex().h(px(ROW_H)).min_w_full()
}

/// The window a presentation's text is drawn in, `shift` pixels to the left of
/// where it would otherwise start.
///
/// This is `Pen::scroll`: whatever the presentation drew before it — the line
/// numbers, the sign, a quote bar, the other column — stays where it is, and the
/// text moves under it. Two properties do the work and both are load-bearing.
/// **`overflow_x_hidden`**, so a line pulled left is clipped at this window's
/// edge instead of painting over the numbers it slid under; the row is not the
/// clip, because the row is what contains the numbers. It masks the window's
/// whole box and not only its x axis — `Style::overflow_mask` gives the same
/// rectangle either way — so the window is exactly as tall as what it holds, and
/// a row with something to place against its *bottom* edge, like a Markdown
/// table's rule, passes in a `ROW_H` box of its own. And **`min_w(0)`**, because
/// a flex item
/// is otherwise at least as wide as its content, and a 2000-character line would
/// make this window that wide and push the whole row past the viewport.
///
/// A negative margin and not a slice of the text: the syntax tokens and the
/// intraline spans address the *line*, so cutting the string before
/// [`Scratch::merged`] pairs styling with the wrong bytes. The same reason the
/// terminal swallows columns in the pen rather than slicing.
/// The presentation picker for one diff: a segmented control over the entries
/// that view published, each one loading a layout straight onto the view that
/// named it.
///
/// A pure function of a list and an index — the same reason a picker is not a
/// registry — and here rather than at either call site because both the
/// workspace center and the History detail show this component: the file diff
/// in one destination, the commit's in the other. A second copy of the control
/// is a second place for the two to disagree about what the registry holds.
///
/// The click reads the host *then*, not the one captured at build time, so a
/// `gitten.toml` reload between frame and click reaches the rebuild it asks
/// for. `surface` is what it is drawn on, because the quiet segment's ink is
/// resolved against it — the workspace's toolbar and the History detail's
/// heading are two different grounds.
pub(crate) fn layout_toggle(
    view: &Entity<Diff>,
    names: Vec<&'static str>,
    current: usize,
    host: &Host,
    surface: Surface,
) -> AnyElement {
    let c = host.theme.chrome;
    div()
        // The wrapper carries the view's identity, so the per-entry ids below
        // are unique per diff and two of these can never cross-drive each
        // other's hover — the named half of the identity rule, not a name
        // string allocated per frame to fake it.
        .id(("ws-layout", view.entity_id()))
        .debug_selector(|| "layout-toggle".to_string())
        .flex_none()
        .flex()
        .flex_row()
        .p(px(2.0))
        .rounded(px(6.0))
        .border_1()
        .border_color(rgb(c.border))
        .bg(rgb(c.bg))
        .children(
            names
                .into_iter()
                .enumerate()
                .map(|(i, name)| {
                    let chosen = i == current;
                    div()
                        .id(("ws-layout", i))
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(4.0))
                        .cursor_pointer()
                        .bg(rgb(match chosen {
                            true => c.title_bg,
                            false => c.bg,
                        }))
                        .text_color(rgb(match chosen {
                            true => c.fg,
                            false => host.theme.dim_on(surface),
                        }))
                        .child(title_case(name))
                        .on_click({
                            let view = view.clone();
                            move |_, _, cx| {
                                let host = crate::config::host(cx);
                                view.update(cx, |v, cx| v.set_layout(i, &host, cx));
                            }
                        })
                        .into_any_element()
                })
                .collect::<Vec<_>>(),
        )
        .into_any_element()
}

/// A registry name as a control spells it: `unified` -> `Unified`. The
/// registry's own name is the identity `gitten.toml` and `[keys]` use and is
/// never rewritten — this is presentation, applied where the name is drawn.
pub(crate) fn title_case(name: &str) -> SharedString {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => SharedString::from(format!("{}{}", first.to_uppercase(), chars.as_str())),
        None => SharedString::from(""),
    }
}

pub(crate) fn scrolled(shift: f32, text: Div) -> Div {
    div()
        .flex()
        .flex_grow(1.)
        .min_w(px(0.))
        .overflow_x_hidden()
        .child(text.flex_none().ml(px(-shift)))
}

/// The bytes of `text` that a selection covers, or nothing at all when the
/// selection is in another of the row's parts — or is not there, which is the
/// case on nearly every row of nearly every frame.
pub(crate) fn selected(sel: Option<Selected>, part: u16, text: &str) -> Range<usize> {
    match sel.filter(|s| s.part() == part) {
        Some(s) => s.range(text),
        None => 0..0,
    }
}

/// Where a click landed in a file header.
///
/// Shared for the same reason the header itself is: whoever owns the lines
/// beneath it, a file header is drawn by [`file_header`] and its text starts at
/// the page padding. Three presentations working that out separately is three
/// places for the caret to be a gutter's width off.
pub(crate) fn header_hit(text: &str, x: f32, host: &Host, shift: f32) -> Hit {
    Hit {
        part: 0,
        off: column_at(text, into_text(x, PAD, shift), host.font.size, host),
    }
}

/// Where a click landed in a hunk header, whose text [`hunk_header`] draws at
/// [`HUNK_INDENT`] — the code column — rather than at the page padding. The same
/// constant on both sides, or the caret is two gutters off.
pub(crate) fn hunk_hit(text: &str, x: f32, host: &Host, shift: f32) -> Hit {
    Hit {
        part: 0,
        off: column_at(text, into_text(x, HUNK_INDENT, shift), host.font.size, host),
    }
}

/// How far into a row's text a click landed: `x` is from the left edge of the
/// window, `chrome` is where the text starts and `shift` is how far it has been
/// scrolled under everything in front of it.
///
/// The `max(0)` is **before** the shift and not after, which is the terminal's
/// arithmetic in `TextRows::hit` and matters as soon as anything is scrolled: a
/// click on a line number is a caret at the first character there is to *see*,
/// not at one somewhere off the left edge, and not at a byte the row cannot
/// address.
pub(crate) fn into_text(x: f32, chrome: f32, shift: f32) -> f32 {
    (x - chrome).max(0.0) + shift
}

/// A header's text, with whatever a selection covers lit up behind it.
///
/// One run and not the token sweep: a header has no syntax and no changed words,
/// so the only thing that can be true of a stretch of it is that it is selected.
/// The unselected case stays a bare string child — a `StyledText` on every header
/// of every frame is a shaped line for a highlight nobody asked for.
pub(crate) fn header_text(text: SharedString, sel: Range<usize>, theme: &Theme) -> AnyElement {
    if sel.is_empty() {
        return text.into_any_element();
    }
    StyledText::new(text)
        .with_highlights([(
            sel,
            HighlightStyle {
                background_color: Some(rgb(theme.chrome.selected_bg).into()),
                ..Default::default()
            },
        )])
        .into_any_element()
}

/// A file's header row. Identical whichever presentation owns the lines beneath
/// it — a `.md` file is still a file — so it is drawn here and shared.
///
/// Two things carry the boundary, because the background alone could not: a rule
/// along the top, and a `file_bg` that is now a real step off a context row
/// rather than the 1.048:1 it was. This is the most important edge in a diff and
/// it was invisible.
///
/// The **directory recedes and the file name does not**. A forty-file diff is
/// scanned by name, and `src/views/` is the same eleven characters on most of
/// them; drawn at one weight the names are the part that has to be hunted for.
///
/// The path arrives as the row's own handle and is borrowed, not copied: the
/// directory/name split below is two subslices of one string, and only what a
/// header actually draws is handed to GPUI — inline for any piece under 23
/// bytes, which is nearly all of them.
#[allow(clippy::too_many_arguments)]
pub(crate) fn file_header(
    path: &std::sync::Arc<str>,
    adds: usize,
    dels: usize,
    theme: &Theme,
    font: &Font,
    sel: Option<Selected>,
    state: RowState,
    shift: f32,
) -> AnyElement {
    let p = &theme.diff;
    let (dir, name) = split_path(path);
    // One range over the whole path, split between the two elements below.
    let sel = selected(sel, 0, path);
    let cut = dir.as_ref().map_or(0, |d| d.len());
    header_gutter(row_frame(), state, p.file_bg, theme)
        // A column, so the rule is part of the row's own 22 pixels rather than
        // added to them: every row in this list is exactly `ROW_H` tall and the
        // list is what makes 714k of them scroll.
        .flex_col()
        .bg(rgb(row_background(state.current, p.file_bg, theme)))
        .child(div().flex_none().h(px(1.)).bg(rgb(p.rule)))
        // A path longer than the window is reached the same way a line is: it is
        // the row's text, and the only thing in front of it is the page padding —
        // which is why the padding is out here and the scroll is inside it.
        .child(
            div().flex().flex_grow(1.0).px(px(PAD)).child(scrolled(
                shift,
                div()
                    .flex()
                    .items_center()
                    .gap(gap_l(font))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .children(dir.map(|d| {
                                // The furniture colour, resolved against the header's
                                // own background rather than a row's — a header is not
                                // a `Surface`, and `gutter_fg` raw is 1.7:1 on it.
                                // Twice a frame at most: one header per file.
                                let fg = gitten_core::theme::readable(
                                    p.gutter_fg,
                                    p.file_bg,
                                    theme.min_furniture,
                                );
                                let at = clipped(&sel, 0..cut);
                                div().flex_none().text_color(rgb(fg)).child(header_text(
                                    SharedString::from(d),
                                    at,
                                    theme,
                                ))
                            }))
                            .child(div().flex_none().text_color(rgb(p.file_fg)).child(
                                header_text(
                                    match dir {
                                        // A bare name *is* the whole path: adopt the
                                        // row's own handle rather than copying it.
                                        None => SharedString::from(std::sync::Arc::clone(path)),
                                        Some(_) => SharedString::from(name),
                                    },
                                    clipped(&sel, cut..path.len()),
                                    theme,
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(p.adds_fg))
                            .child(format!("+{adds}")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_color(rgb(p.dels_fg))
                            .child(format!("−{dels}")),
                    ),
            )),
        )
        .into_any_element()
}

/// The part of `sel` that falls inside `at`, rebased to the start of it.
///
/// A file header draws its path as two elements — the directory dim, the name
/// bright — and a selection knows nothing about where that boundary is: it is one
/// range over the whole path, because that is the one string `header_hit` measures
/// a click against. So each element takes the slice of it that it actually covers.
/// Empty for the common case, which is a selection somewhere else entirely.
pub(crate) fn clipped(sel: &Range<usize>, at: Range<usize>) -> Range<usize> {
    let clamp = |i: usize| i.clamp(at.start, at.end) - at.start;
    clamp(sel.start)..clamp(sel.end)
}

/// `src/views/diff.rs` -> (`src/views/`, `diff.rs`). `None` for a bare name.
///
/// Borrows, and is allowed to be that cheap: a header is one row per *file*, so
/// at most a couple are ever on screen, where a line is one of fifty — but the
/// two pieces are subslices of the row's own handle, so there is nothing to
/// allocate for until GPUI is handed a piece it must own.
pub(crate) fn split_path(path: &str) -> (Option<&str>, &str) {
    match path.rfind('/') {
        Some(i) => (Some(&path[..=i]), &path[i + 1..]),
        None => (None, path),
    }
}

/// A hunk's header row: `@@ -41,9 +41,11 @@ fn dispatch() {`.
///
/// Drawn as two things, because it is two things — the split is
/// [`gitten_core::hunk_parts`], so every client agrees where it is. The
/// coordinates are furniture and take the gutter's colour, which is what they
/// are: a line number with a range around it. The declaration git appends is the
/// half a reader wants, and keeps `hunk_fg`.
///
/// The band itself recedes now. It used to be the more prominent of the two
/// headers, which had the hierarchy backwards: a hunk is a place inside a file,
/// and the file is the boundary that matters.
///
/// Its text starts at [`HUNK_INDENT`], where a code line's does, and not at the
/// gutter: the `@@` is a coordinate *of the lines under it*, and flush left it
/// read as a heading over them. Lined up with the code it is a quiet rule
/// between two runs of it. [`hunk_hit`] measures a click from the same place.
pub(crate) fn hunk_header(
    header: &std::sync::Arc<str>,
    theme: &Theme,
    sel: Option<Selected>,
    state: RowState,
    shift: f32,
) -> AnyElement {
    let p = &theme.diff;
    let (marker, _) = gitten_core::hunk_parts(header);
    header_gutter(row_frame(), state, p.hunk_bg, theme)
        .items_center()
        .pl(px(HUNK_INDENT))
        .pr(px(PAD))
        .bg(rgb(row_background(state.current, p.hunk_bg, theme)))
        .text_color(rgb(p.hunk_fg))
        .child(scrolled(
            shift,
            div().child(
                // The row's own handle, adopted rather than copied.
                StyledText::new(SharedString::from(std::sync::Arc::clone(header)))
                    .with_highlights(hunk_runs(marker.len(), selected(sel, 0, header), theme)),
            ),
        ))
        .into_any_element()
}

/// The two colours of a hunk header, and whatever a selection covers, as one run
/// list.
///
/// **One `StyledText` over the whole string**, not two elements side by side,
/// which is how the two-tone version started: `header_hit` maps a click to a byte
/// offset in that one string measured from the page padding, so any gap between
/// two elements puts the caret characters off for everything after it — and a
/// selection spanning the boundary would be two highlights that have to agree
/// about where it is.
///
/// The declaration git appends gets no run at all: it is the row's own
/// `hunk_fg`, and a run that repeats the default is a run to merge for nothing.
pub(crate) fn hunk_runs(
    marker: usize,
    sel: Range<usize>,
    theme: &Theme,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let fg = theme.gutter_on(Surface::Context);
    let bg = theme.chrome.selected_bg;
    // Four edges at most, so this is a sort of four rather than a sweep.
    let mut edges = vec![0, marker, sel.start, sel.end];
    edges.sort_unstable();
    edges.dedup();
    let mut out = Vec::with_capacity(edges.len());
    for w in edges.windows(2) {
        let (start, end) = (w[0], w[1]);
        let in_marker = start < marker;
        let in_sel = sel.contains(&start);
        if !in_marker && !in_sel {
            continue;
        }
        out.push((
            start..end,
            HighlightStyle {
                color: in_marker.then(|| rgb(fg).into()),
                background_color: in_sel.then(|| rgb(bg).into()),
                ..Default::default()
            },
        ));
    }
    out
}

// Which background a line is drawn on, and the foreground and sign that go with
// it, is [`DiffPalette::line_colors`]'s answer — the palette owns the policy so
// no presentation or client can drift on what "added" looks like.

/// The background a row paints: its own kind's, unless the keyboard is on it —
/// then the one bar every presentation shares. Every `render` in this crate
/// goes through here for exactly that reason: a visible cursor that some rows
/// honour and others ignore is a cursor that lies about where it is.
pub(crate) fn row_background(current: bool, base: Rgb, theme: &Theme) -> Rgb {
    match current {
        true => theme.chrome.selection_bg,
        false => base,
    }
}

/// The ink on the bar down a row's left edge, on every row: accent while the
/// row's pane holds the keyboard, faint when the selection is remembered and
/// the keyboard is elsewhere, and the row's own background when the row is not
/// the cursor's — which is what keeps the text from shifting a pixel when the
/// cursor moves. The same rule [`chrome::list_row`] runs; a cursor that some
/// rows honour and others ignore is a cursor that lies about where it is.
pub(crate) fn row_bar(state: RowState, base: Rgb, theme: &Theme) -> Rgb {
    match (state.current, state.focused) {
        (true, true) => theme.chrome.accent,
        (true, false) => theme.chrome.faint,
        (false, _) => base,
    }
}

/// The ink the extent hairline takes on a row: `diff.rule` when the row is in
/// the keyboard's hunk and the keyboard is elsewhere; the row's own background
/// when it is not — the ink the element always carries when it says nothing,
/// which is what keeps a cursor moving between hunks from shifting any row a
/// pixel; and the bar's ink on the keyboard's row, where the 2px bar wins and
/// the hairline hides inside it.
pub(crate) fn extent_ink(state: RowState, base: Rgb, theme: &Theme) -> Rgb {
    match (state.current, state.in_hunk) {
        (true, _) => row_bar(state, base, theme),
        (false, true) => theme.diff.rule,
        (false, false) => base,
    }
}

/// The hairline down a row's left edge that says where the keyboard's hunk
/// starts and ends: one pixel, inside the bar's own 2px column, in
/// [`extent_ink`]'s ink.
///
/// A hairline and not a second tint, because the row backgrounds already
/// spend their tint saying add and remove — a second tint would compete. And
/// in `diff.rule`'s ink specifically because that is the ink a 1px line
/// already proves itself in: the file header's top rule, and the split
/// layout's divider, draw it against the same backgrounds at the same width.
pub(crate) fn extent_line(frame: Div, state: RowState, base: Rgb, theme: &Theme) -> Div {
    frame.relative().child(
        div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(1.))
            .bg(rgb(extent_ink(state, base, theme))),
    )
}

/// A header row's gutter edge: the 2px bar the line rows carry as a border —
/// same [`row_bar`] ink, so the cursor is one shape on a header and on a line
/// — with the extent hairline inside it. Both out of the flow, because a
/// header's geometry was measured to the pixel: the file header's rule across
/// its top, the indent its text starts at — a border would move them both.
pub(crate) fn header_gutter(frame: Div, state: RowState, base: Rgb, theme: &Theme) -> Div {
    extent_line(
        frame.child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(ROW_BAR))
                .bg(rgb(row_bar(state, base, theme))),
        ),
        state,
        base,
        theme,
    )
}

/// A hunk, as the rows address it once per frame: which presentation owns it
/// and the logical rows it spans there — [`HunkMap::span`]'s shape. The
/// keyboard's hunk and the armed one are computed like this at the top of a
/// frame, and every row then reads its membership as two integer compares —
/// one `u16` for every row of another file, two `u32` for the owner's own —
/// never a string compare, and never a search per row.
#[derive(Clone, Copy)]
pub(crate) struct HunkExtent {
    owner: u16,
    /// First logical row of the hunk, its header included, and one past its
    /// last.
    span: (u32, u32),
}

impl HunkExtent {
    /// Whether a row of the order table is inside this hunk. The owner first:
    /// it is the compare every row of every other file pays, which is all of
    /// them but the hunk's own.
    pub(crate) fn contains(&self, owner: u16, index: u32) -> bool {
        self.owner == owner && self.span.0 <= index && index < self.span.1
    }
}

/// The hunk standing over one row of the order table, as its presentation
/// holds it. Once per frame, not once per row.
pub(crate) fn extent_of(renderers: &[Box<dyn Rows>], owner: u16, index: u32) -> Option<HunkExtent> {
    let span = renderers.get(owner as usize)?.hunk_span(index as usize)?;
    Some(HunkExtent { owner, span })
}

/// Where each hunk starts, as a fraction of the order table — the scrollbar
/// ticks' whole input.
///
/// Computed where the order table is — load, reflow, a layout change — and
/// never per frame. It walks the flat order once, asking each renderer's
/// [`Rows::hunk_span`] for the hunk a row belongs to (the input 051's
/// [`HunkMap`] already serves; nothing here re-derives hunks) and recording
/// `hunk_start_row / total_rows` for a hunk's own first visual row. That is
/// the row a `scroll_to_item` to the hunk's start lands the viewport on, and
/// therefore where the thumb's top sits — a uniform list normalizes a row to
/// a track offset by plain division, which is exactly what a fraction of the
/// row count is.
///
/// Mark data, not hunk data: a fraction per hunk and nothing else. The
/// painter takes offsets and an ink — [`crate::views::track_marks`] — so
/// search marks later are another caller, not another painter.
pub(crate) fn hunk_marks(order: &[RowRef], renderers: &[Box<dyn Rows>]) -> Vec<f32> {
    let total = order.len();
    let mut marks = Vec::new();
    if total == 0 {
        return marks;
    }
    // The hunk the walk is inside of, per owner: the compare every row pays
    // before it may ask its renderer, so the walk is linear in the rows and
    // a search only per hunk.
    let mut open: Option<(u16, u32, u32)> = None;
    for (i, r) in order.iter().enumerate() {
        let span = match open {
            Some((owner, span, end)) if owner == r.owner && r.index < end => (span, end),
            _ => match renderers
                .get(r.owner as usize)
                .and_then(|rows| rows.hunk_span(r.index as usize))
            {
                Some(s) => {
                    open = Some((r.owner, s.0, s.1));
                    s
                }
                None => {
                    open = None;
                    continue;
                }
            },
        };
        // The hunk's header row is its first, and its first visual row is
        // that row's first segment: one tick per hunk, not one per segment.
        if r.seg == 0 && span.0 == r.index {
            marks.push(i as f32 / total as f32);
        }
    }
    marks
}

/// One line-number column.
///
/// **Right-aligned**, which is the whole reason this is a flex row and not a
/// `div` with text in it. A column of left-aligned numbers puts the units digit
/// of `9` and of `1234` four characters apart, so the one thing the eye does with
/// this column — run down it — is the one thing it cannot do. Every diff tool
/// aligns it the other way.
///
/// `fg` comes from [`Theme::gutter_on`] and not from `diff.gutter_fg` directly,
/// because a number is drawn on whatever background its line has and that grey
/// is 2.05:1 on a context row and 1.60:1 on a moved one.
pub(crate) fn num(n: SharedString, fg: Rgb) -> Div {
    div()
        .flex()
        .flex_none()
        .justify_end()
        .w(px(GUTTER_W))
        .pr(px(GUTTER_PAD))
        .text_color(rgb(fg))
        .child(n)
}

/// What drawing borrows: the buffers a presentation reuses across the visible
/// rows of a frame.
///
/// The render path allocates nothing per row. Gutter numbers are formatted
/// into `no` and adopted inline by reference; the run list is swept into
/// `runs` by `core`'s buffer-passing merge and resolved into `hl`. Both clear
/// per cell and grow once ever — after the first frame nothing here touches
/// the heap, which is rule 3 and the reason this replaced an edges-`Vec` plus
/// an output-`Vec` per visible row per frame.
#[derive(Default)]
pub(crate) struct Scratch {
    /// One gutter number at a time.
    pub(crate) no: String,
    /// The sweep's output, in line coordinates.
    pub(crate) runs: Vec<Run>,
    /// The same runs theme-resolved and rebased into row coordinates.
    pub(crate) hl: Vec<(Range<usize>, HighlightStyle)>,
}

impl Scratch {
    /// A number as the row draws it: formatted into the scratch string and
    /// handed over by reference, so GPUI copies it straight into its own
    /// inline representation. Numbers are far under the 23-byte inline
    /// capacity, so this is a stack-format and a short memcpy — never a heap
    /// allocation, which is what pre-rendering them at load cost instead:
    /// forty-eight bytes of string per line of a 714k-line diff to describe
    /// two integers.
    ///
    /// Right-alignment is [`num`]'s (`justify_end` in a fixed-width column)
    /// and padding is no part of that, so a formatted digit reads exactly
    /// where a stored one did.
    pub(crate) fn number(&mut self, n: Option<u32>, blank: bool) -> SharedString {
        match n.filter(|_| !blank) {
            Some(n) => {
                use std::fmt::Write as _;
                self.no.clear();
                let _ = write!(self.no, "{n}");
                SharedString::from(self.no.as_str())
            }
            None => SharedString::default(),
        }
    }

    /// The merged style list one row draws with: `core`'s single sweep — the
    /// same implementation the terminal uses, selection folded in — produces
    /// the runs, and resolving each against the theme is all that is left
    /// here. Plain stretches are dropped, which is exactly what the
    /// edge-sorting version this replaced emitted: only bytes carrying a
    /// colour or a background are listed.
    ///
    /// The returned slice borrows `self.hl`; bind the borrow at the call site
    /// so it outlives `with_highlights`'s copy into its own element.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn merged(
        &mut self,
        at: Range<usize>,
        tokens: &[Token],
        spans: &[Span],
        theme: &Theme,
        kind: LineKind,
        moved: bool,
        current: bool,
        sel: Range<usize>,
    ) -> &[(Range<usize>, HighlightStyle)] {
        runs::runs_selected(at.clone(), tokens, spans, kind, moved, sel, &mut self.runs);
        let selected_bg = rgb(theme.background(Surface::Selected));
        self.hl.clear();
        self.hl.extend(self.runs.iter().filter_map(|r| {
            let on_sel = r.surface == Surface::Selected;
            if r.kind.is_none() && !r.word && !on_sel {
                return None;
            }
            // A token resolves against the surface it lands on, so a selected
            // or changed byte gets a foreground that reads on that background.
            // On the keyboard's row the plain one is the wash — the row paints
            // `selection_bg` over whatever the line was, so a token resolved
            // for it was resolved against a background it never lands on. A
            // changed word keeps its own: the wash is a bar *under* the row and
            // the word is the thing being read on it.
            let surface = match (current, r.word) {
                (true, false) => Surface::Cursor,
                _ => r.surface,
            };
            let style = r.kind.map(|k| theme.syntax_on(k, surface));
            Some((
                r.at.start - at.start..r.at.end - at.start,
                HighlightStyle {
                    color: style.map(|s| rgb(s.fg).into()),
                    background_color: match (on_sel, r.word) {
                        (true, _) => Some(selected_bg.into()),
                        (false, true) => Some(rgb(theme.background(r.surface)).into()),
                        (false, false) => None,
                    },
                    font_weight: style.filter(|s| s.bold).map(|_| FontWeight::BOLD),
                    font_style: style.filter(|s| s.italic).map(|_| FontStyle::Italic),
                    ..Default::default()
                },
            ))
        }));
        &self.hl
    }
}
