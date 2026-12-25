//! History: the desk's commit graph. The log with lanes on the left, the
//! cursor commit's facts and files on the right.
//!
//! The commit list is the shared [`gitten_app::panes::commits::Commits`] model;
//! this file owns only what the window adds — the planned graph, the relative
//! and absolute clocks, and the one commit diff the detail rail is showing.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_core::differ::Overrides;
use gitten_core::graph::{Draw, MAX_LANES, plan};
use gitten_core::prepared::Prepared;
use gitten_core::source::DiffSource;
use gitten_core::status::PathBytes;
use gitten_core::theme::Theme;
use gitten_core::{Commit, FileDiff, LineKind, assign_lanes};
use rune::{
    Color, El, GrowthSpec, Key, KeyEvent, LineCap, Path, ScrollPos, ScrollSpec, Shape, Tx, canvas,
    col, el, row,
};

use crate::diff;
use crate::media::{self, Media, Of};
use crate::notice::run;
use crate::place::{Stand, Stands};
use crate::screens::changes::card::{self, Cards};
use crate::shell;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Tone};

// ------------------------------------------------------------------- the row

/// The fixed height of one commit row.
const ROW_H: f32 = 34.0;

/// Lane geometry, copied from `gui/src/graph.rs` / the Rune spike.
const LANE_W: f32 = 14.0;
const STROKE: f32 = 2.0;
const DOT_R: f32 = 4.0;
const MERGE_R: f32 = 5.0;
const RING: f32 = 0.45;
const OVERSHOOT: f32 = 0.5;

// ----------------------------------------------------------------- the strip

pub fn strip(s: &State) -> El {
    shell::strip(s).child(ui::pane_toggle(
        &s.history.panes,
        panes_of,
        ui::Side::Right,
        "toggle-commit-detail",
        "Panel",
        "Toggle the panel",
    ))
}

/// Where this screen's panes live in `State`, for the shared drag and
/// toggle handlers in [`crate::ui`].
pub fn panes_of(s: &mut State) -> &mut ui::SidePanes {
    &mut s.history.panes
}

// ---------------------------------------------------------------- the screen

/// What the History screen keeps between frames: the commit diff on its way
/// or shown, and the viewport's height in rows.
pub struct Model {
    files: Option<Vec<CommitFile>>,
    /// The commit the loaded files belong to.
    files_for: Option<String>,
    files_rx: Option<Receiver<Read>>,
    /// The commit a read in flight belongs to.
    files_pending: Option<String>,
    files_error: Option<String>,
    /// The commit's body, read with its files.
    body: String,
    /// The file whose diff stands where the commit list was.
    open: Option<Open>,
    media: Media,
    rows: usize,
    /// Too narrow for the author column.
    tight: bool,
    focus_pending: bool,
    /// The commit-detail rail on the right; the commit list is the main
    /// pane, so there is no left pane to toggle.
    panes: ui::SidePanes,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            files: None,
            files_for: None,
            files_rx: None,
            files_pending: None,
            files_error: None,
            body: String::new(),
            open: None,
            media: Default::default(),
            rows: 30,
            tight: false,
            focus_pending: true,
            panes: ui::SidePanes::new(
                None,
                Some(ui::side_pane(t::PANEL_W, t::PANEL_MIN_W, t::PANEL_MAX_W)),
            ),
        }
    }
}

/// The planned graph for the loaded commit list. Built on the reload's worker
/// thread and swapped into `State` with the commits it was planned from: on a
/// long history it is far too much work for a frame.
#[derive(Default)]
pub struct Graph {
    pub draws: Vec<Draw>,
    /// The clock the rows' relative dates are measured from, read once.
    pub now: i64,
    /// Bumped when the commits change, so the rows are keyed again.
    pub version: u64,
}

impl Graph {
    pub fn build(commits: &[Commit]) -> Graph {
        let rows = assign_lanes(commits);
        Graph {
            draws: plan(commits, &rows),
            now: gitten_app::clock::now(),
            version: 0,
        }
    }
}

/// A commit's files with its body.
type Read = Result<(Vec<CommitFile>, String), String>;

struct CommitFile {
    diff: Arc<FileDiff>,
    added: usize,
    removed: usize,
}

/// A commit's file, open in the main pane.
struct Open {
    sha: String,
    path: String,
    /// Its colours, on their way from a worker.
    rx: Option<Receiver<Prepared>>,
    painted: Option<diff::File>,
    /// The file itself, for a card that shows more than its lines.
    of: Of,
    width: f32,
    /// How far it is scrolled, and how much of it is seen.
    at: Rc<Cell<[f32; 2]>>,
}

/// How the card finds the open file.
const OPEN: Cards = Cards {
    key: "history",
    get: |s, _| s.history.open.as_ref()?.painted.as_ref(),
    get_mut: |s, _| s.history.open.as_mut()?.painted.as_mut(),
    over: |s, i, h| match (OPEN.get)(s, i).and_then(|file| file.hunks.get(h)) {
        Some(hunk) => diff::band(&hunk.band),
        None => el(),
    },
    wash: |_, _, _| None,
    shelf,
};

fn shelf(s: &State) -> &Media {
    &s.history.media
}

impl Model {
    /// A file's diff stands where the commits were.
    pub fn shows_file(&self) -> bool {
        self.open.is_some()
    }

    /// Lays the open file out again, for a layout or a wrap that changed.
    pub fn reflow(&mut self, host: &gitten_core::host::Host) {
        if let Some(open) = &mut self.open
            && let Some(file) = &mut open.painted
        {
            file.reflow(open.width, host);
        }
    }

    /// Where the open file stands.
    pub fn stands(&self) -> Option<Stands> {
        let open = self.open.as_ref()?;
        let file = open.painted.as_ref()?;
        let [scroll, view] = open.at.get();
        let over = card::bands(file);
        let shown = card::pictured(&self.media, file, Some(&open.of)).is_none();
        let hunks = 0..if shown { file.hunks.len() } else { 0 };
        let named = (0, "history-file-0".to_string(), 0.0);
        Some(Stands {
            cards: vec![Stand::new(named, file, hunks, |h| over[h])],
            scroll: scroll - t::PAGE_PT,
            pad: t::PAGE_PT,
            view,
            end: t::CARD_HEAD_H + card::height(file, &over) + 24.0,
        })
    }

    /// The file `by` places from the open one, among the commit's.
    fn beside(&self, by: isize) -> Option<String> {
        let open = self.open.as_ref()?;
        let files = self.files.as_ref()?;
        let at = files.iter().position(|f| f.diff.path == open.path)?;
        let next = at.checked_add_signed(by)?;
        Some(files.get(next)?.diff.path.clone())
    }
}

/// Opens one of the current commit's files where the list was.
fn open_file(s: &mut State, path: &str) {
    let m = &s.history;
    let Some(sha) = m.files_for.clone() else {
        return;
    };
    let file = m
        .files
        .iter()
        .flatten()
        .find(|f| f.diff.path == path)
        .map(|f| f.diff.clone());
    let Some(file) = file else {
        return;
    };
    let host = s.host.clone();
    let rx = s.spawn_read(move |_| diff::prepare(std::slice::from_ref(&*file), &host));
    let width = s.history.open.as_ref().map_or(0.0, |o| o.width);
    let source = DiffSource::Commit { sha: sha.clone() };
    s.history.open = Some(Open {
        of: Of::named(source, &PathBytes::from(path)),
        sha,
        path: path.to_string(),
        rx: Some(rx),
        painted: None,
        width,
        at: Default::default(),
    });
}

/// Back to the commit list, where it was left.
fn close_file(s: &mut State) {
    s.history.open = None;
    s.history.focus_pending = true;
}

/// Selects a commit from outside the list, and brings it into view.
pub fn select(s: &mut State, sha: &str, tx: &mut Tx) {
    let at = (0..s.commits.visible_len()).find(|&i| s.commits.at(i).is_some_and(|c| c.sha == sha));
    if let Some(at) = at {
        left_commit(s);
        s.commits.go_to(at);
        // The list may not be mounted yet; when it is, it goes there itself.
        s.history.focus_pending = true;
        tx.scroll_to_instant("history-list", 0.0, s.commits.top() as f32 * ROW_H);
    }
}

/// Moves the commit cursor, and with it whatever was open or being asked of
/// the commit it leaves.
fn left_commit(s: &mut State) {
    s.history.open = None;
    s.drop_question();
}

/// Folds in this screen's background answers; true when something visible
/// changed.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = media::poll(s, tx, shelf);
    if let Some(open) = &mut s.history.open
        && let Some(rx) = &open.rx
    {
        match rx.try_recv() {
            Ok(prepared) => {
                open.painted = diff::paint(&prepared, &s.host, open.width)
                    .into_iter()
                    .next();
                open.rx = None;
                changed = true;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                s.history.open = None;
                changed = true;
            }
        }
    }
    if let Some(rx) = s.history.files_rx.take() {
        match rx.try_recv() {
            Ok(result) => {
                let sha = s.history.files_pending.take();
                changed = true;
                let current = s.commits.current().map(|c| c.sha.clone());
                if let (Some(sha), Some(current)) = (sha, current)
                    && current == sha
                {
                    match result {
                        Ok((files, body)) => {
                            s.history.files = Some(files);
                            s.history.body = body;
                            s.history.files_error = None;
                        }
                        Err(error) => {
                            s.history.files = Some(Vec::new());
                            s.history.body.clear();
                            s.history.files_error = Some(error);
                        }
                    }
                    s.history.files_for = Some(sha);
                }
            }
            Err(TryRecvError::Empty) => {
                s.history.files_rx = Some(rx);
            }
            Err(TryRecvError::Disconnected) => {
                changed = true;
                if let Some(sha) = s.history.files_pending.take() {
                    let current = s.commits.current().map(|c| c.sha.clone());
                    if current.as_deref() == Some(sha.as_str()) {
                        s.history.files = Some(Vec::new());
                        s.history.files_error = Some("the read stopped".into());
                        s.history.files_for = Some(sha);
                    }
                }
            }
        }
    }
    if s.screen == Screen::History {
        if let Some(current) = s.commits.current().map(|c| c.sha.clone()) {
            let have = s.history.files_for.as_deref() == Some(current.as_str());
            let in_flight = s.history.files_pending.as_deref() == Some(current.as_str());
            if !have && !in_flight {
                start_files_read(s, current);
                changed = true;
            }
        }
    } else {
        s.history.focus_pending = true;
    }
    changed
}

fn start_files_read(s: &mut State, sha: String) {
    let host = s.host.clone();
    let request = sha.clone();
    let rx = s.spawn_read(move |repo| {
        // A body that cannot be read is a body not shown; the files still are.
        let body = repo
            .commit_message(&request)
            .ok()
            .and_then(|m| Some(m.split_once("\n\n")?.1.trim().to_string()))
            .unwrap_or_default();
        let reload = Reload::Diff {
            source: DiffSource::Commit { sha: request },
        };
        refresh::load(&reload, repo, &host, &Overrides::default()).map(|loaded| match loaded {
            Reloaded::Diff { files, .. } => (files.into_iter().map(count_file).collect(), body),
            _ => (Vec::new(), body),
        })
    });
    s.history.files_rx = Some(rx);
    s.history.files_pending = Some(sha);
    s.history.files_error = None;
}

fn count_file(file: gitten_core::FileDiff) -> CommitFile {
    let (mut added, mut removed) = (0, 0);
    for line in file.hunks.iter().flat_map(|h| &h.lines) {
        match line.kind {
            LineKind::Added => added += 1,
            LineKind::Removed => removed += 1,
            LineKind::Context => {}
        }
    }
    CommitFile {
        diff: Arc::new(file),
        added,
        removed,
    }
}

// ------------------------------------------------------------------- the body

pub fn body(s: &State) -> El {
    row()
        .key("history")
        .w_full()
        .h_full()
        .fill(t::bg())
        .child(match &s.history.open {
            Some(open) => shell::page(s, "history-file-page", file_pane(s, open), None),
            None => shell::page(s, "history-page", commit_list(s), None),
        })
        .child(panel(s))
}

// -------------------------------------------------------------- open file

/// One of the commit's files, where the list was. The rail beside it keeps
/// listing the rest.
fn file_pane(s: &State, open: &Open) -> El {
    let subject = s
        .commits
        .current()
        .map(|c| c.subject.clone())
        .unwrap_or_default();
    let step = |key: &str, label: &str, by: isize| {
        let button = Button::new(key, label);
        match s.history.beside(by) {
            Some(path) => button
                .build()
                .on_press(move |s: &mut State, _tx: &mut Tx| open_file(s, &path)),
            None => button.unavailable("No more files").build(),
        }
    };
    let bar = row()
        .key("history-file-bar")
        .w_full()
        .gap(8.0)
        .items_center()
        .child(
            Button::new("history-back", "‹ Commits")
                .keys("Esc")
                .build()
                .on_press(|s: &mut State, _tx: &mut Tx| close_file(s)),
        )
        .child(ui::mono_muted(gitten_core::short_sha(&open.sha)).shrink_by(0.0))
        .child(
            ui::words(subject, t::ui(), t::text_soft())
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(step("history-prev-file", "Previous", -1))
        .child(step("history-next-file", "Next", 1));
    let card = match &open.painted {
        Some(file) => {
            let shown = card::pictured(&s.history.media, file, Some(&open.of));
            let stats = card::stats(file.adds, file.dels, file.moved);
            ui::card("history-file-0")
                .child(
                    ui::sticky_card_head()
                        .child(ui::path(&file.path))
                        .child(ui::spring())
                        .children(card::document(s, 0, file, Some(&open.of), OPEN))
                        .child(stats)
                        .children(
                            shown.and_then(|of| media::open_button(s, shelf, "history-file", of)),
                        ),
                )
                .child(match shown {
                    Some(of) => {
                        let media = &s.history.media;
                        media.view(s, shelf, "history-file", of, open.width)
                    }
                    None => card::rows(s, 0, file, card::bands(file), OPEN),
                })
        }
        None => ui::muted("loading").enter_delay(t::motion::LOADING_DELAY),
    };
    let pane = col()
        // Keyed by the file, so the next one opens at its top.
        .key(format!("history-file-{}", open.path))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .pl(t::PAGE_PL)
        .pr(t::PAGE_PR)
        .pt(t::PAGE_PT)
        .pb(24.0 - t::CARD_GAP)
        .child(ui::card_row(card))
        .scroll(ScrollSpec::default())
        .on_scroll_offset({
            let at = open.at.clone();
            move |pos| at.set([pos.offset[1], pos.viewport[1]])
        });
    col()
        .key("history-file")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .focusable(true)
        .no_focus_ring()
        .on_key(file_key)
        .on_escape(|s: &mut State, _tx: &mut Tx| close_file(s))
        .on_layout_tx(|s: &mut State, r: [f32; 4], tx: &mut Tx| {
            let width = r[2] - t::DIFF_INSET;
            let Some(open) = &mut s.history.open else {
                return;
            };
            if open.width == 0.0 {
                tx.focus("history-file", false);
            }
            if width != open.width {
                open.width = width;
                s.history.reflow(&s.host);
            }
        })
        .child(
            el().w_full()
                .pl(t::PAGE_PL)
                .pr(t::PAGE_PR)
                .pt(t::PAGE_PT)
                .pb(12.0)
                .child(bar),
        )
        .child(ui::bar(pane))
}

fn file_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let by = match crate::keys::command(s, "diff", ev) {
        Some("diff.next-file") => 1,
        Some("diff.prev-file") => -1,
        _ => return diff::key(s, ev, tx),
    };
    if let Some(path) = s.history.beside(by) {
        open_file(s, &path);
    }
    true
}

// ------------------------------------------------------------- commit list

fn commit_list(s: &State) -> El {
    let count = s.commits.visible_len();
    let list = col()
        .key("history-rows")
        .w_full()
        .pl(10.0)
        .pr(8.0)
        .growth(GrowthSpec::default())
        .virtual_rows_key_with::<State>(
            count,
            ROW_H,
            |s: &State, i, emit| {
                if let Some(c) = s.commits.at(i) {
                    emit(&format!("history-row-{}", c.short));
                }
            },
            commit_row,
        )
        .virtual_rows_version(s.graph.version);
    let viewport = col()
        .key("history-list")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .focusable(true)
        // The current row is where the keys are.
        .no_focus_ring()
        .on_key(list_key)
        .on_layout_tx(|s: &mut State, rect: [f32; 4], tx: &mut Tx| {
            let rows = ((rect[3] / ROW_H).floor() as usize).max(1);
            s.history.rows = rows;
            s.history.tight = rect[2] < t::HISTORY_TIGHT_W;
            s.commits.set_height(rows);
            if s.screen == Screen::History && s.history.focus_pending {
                s.history.focus_pending = false;
                tx.focus("history-list", false);
                let y = s.commits.top() as f32 * ROW_H;
                tx.scroll_to_instant("history-list", 0.0, y);
            }
        })
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut State, pos: ScrollPos, tx: &mut Tx| {
            let top = (pos.offset[1] / ROW_H).round().max(0.0) as usize;
            s.commits.view.pan_to(top);
            tx.live_only();
        })
        .child(list);
    ui::bar(viewport)
}

fn commit_row(s: &State, shown: usize) -> El {
    let Some(c) = s.commits.at(shown) else {
        return el().w_full().h(ROW_H);
    };
    let source = s.commits.visible().get(shown).copied().unwrap_or(shown);
    let Some(d) = s.graph.draws.get(source) else {
        return el().w_full().h(ROW_H);
    };
    let current = shown == s.commits.cursor();
    let (fill, subject_color) = if current {
        (t::row_on(), t::text_strong())
    } else {
        (Color::TRANSPARENT, t::text())
    };
    let lanes = d.lanes.max(1);
    let graph = canvas(graph_shape(d, &s.host.theme))
        .key(format!("commit-graph-{}", c.short))
        .size(lanes as f32 * LANE_W, ROW_H)
        .fill(Color::TRANSPARENT);
    let date = gitten_core::time::ago(c.timestamp, s.graph.now);
    let refs = ref_names(s, &c.sha);
    let mut r = row()
        .key(format!("history-row-{}", c.short))
        .w_full()
        .h(ROW_H)
        .pl(5.0)
        .pr(10.0)
        .gap(10.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(fill)
        .hover_fill(if current { t::row_on() } else { t::row_hover() })
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            if s.commits.cursor() != shown {
                left_commit(s);
            }
            s.commits.go_to(shown);
        })
        .child(graph)
        .child(
            ui::words(
                gitten_core::short_sha(&c.sha).to_string(),
                t::mono_small(),
                t::muted(),
            )
            .shrink_by(0.0),
        );
    let more = refs.len().saturating_sub(MAX_TAGS);
    for name in refs.into_iter().take(MAX_TAGS) {
        r = r.child(ui::tag(name, Tone::Info));
    }
    if more > 0 {
        r = r.child(ui::tag(format!("+{more}"), Tone::Plain));
    }
    let author = (!s.history.tight).then(|| {
        ui::words(c.author.to_string(), t::caption(), t::muted())
            .w(t::HISTORY_AUTHOR_W)
            .shrink_by(0.0)
            .truncate()
            .help_when_truncated(c.author.to_string())
    });
    r.child(
        ui::words(c.subject.clone(), t::ui(), subject_color)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    )
    .children(author)
    .child(row().w(36.0).shrink_by(0.0).justify_end().child(ui::words(
        date,
        t::caption(),
        t::muted(),
    )))
}

/// Branch tags a row shows before folding the rest into `+N`, so the subject
/// keeps its room on a commit half the remote's branches point at.
const MAX_TAGS: usize = 2;

/// The local branch heads on this commit. `gitten_core::Commit` carries no ref
/// names and the window loads no tags, so branches are the ref data there is.
fn ref_names(s: &State, sha: &str) -> Vec<String> {
    s.heads.get(sha).cloned().unwrap_or_default()
}

/// Keys while the commit list has focus: cursor movement by row and page,
/// keeping the cursor in view.
fn list_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.commits.visible_len() == 0 {
        return false;
    }
    if crate::keys::command(s, "commits", ev) == Some("commits.open-diff") && ev.key == Key::Enter {
        let first = s
            .history
            .files
            .iter()
            .flatten()
            .next()
            .map(|f| f.diff.path.clone());
        if let Some(path) = first {
            open_file(s, &path);
        }
        return true;
    }
    s.commits.set_height(s.history.rows.max(1));
    let moved = match crate::keys::command(s, "commits", ev) {
        Some("view.down") => {
            s.commits.move_by(1);
            true
        }
        Some("view.up") => {
            s.commits.move_by(-1);
            true
        }
        Some("view.page-down") => {
            s.commits.page(1);
            true
        }
        Some("view.page-up") => {
            s.commits.page(-1);
            true
        }
        Some("view.top") => {
            s.commits.to_top();
            true
        }
        Some("view.bottom") => {
            s.commits.to_bottom();
            true
        }
        _ => false,
    };
    if moved {
        left_commit(s);
        let y = s.commits.top() as f32 * ROW_H;
        tx.scroll_to_instant("history-list", 0.0, y);
    }
    moved
}

// ------------------------------------------------------------------ the graph

fn graph_shape(d: &Draw, theme: &Theme) -> Shape {
    let mut shape = Shape::new();
    let lane_x =
        |lane: u16| -> f32 { (lane as usize).min(MAX_LANES - 1) as f32 * LANE_W + LANE_W / 2.0 };
    let top = 0.0;
    let mid = ROW_H / 2.0;
    let bot = ROW_H;
    let overflowed = |lane: u16| d.capped && lane as usize == MAX_LANES - 1;
    let lane_color = |overflow: bool, hue: u16| -> Color {
        if overflow {
            Color::srgb(theme.lane_overflow)
        } else {
            Color::srgb(theme.lane(hue as usize))
        }
    };

    // Straight halves are rectangles — a quad costs a fraction of a stroked path.
    for l in &d.lines {
        let (y0, y1) = (if l.up { top } else { mid }, if l.down { bot } else { mid });
        if y0 == y1 {
            continue;
        }
        let lx = lane_x(l.lane) - STROKE / 2.0;
        shape = shape.rect(
            [lx, y0, STROKE, y1 - y0],
            lane_color(overflowed(l.lane), l.hue),
        );
    }

    // Half an S: de Casteljau's half of the symmetric cubic, with a 0.5px
    // tangent overshoot so adjacent rows meet without a crease.
    for c in &d.curves {
        let over = overflowed(c.lane.max(c.partner));
        let col = lane_color(over, c.hue);
        let x0 = lane_x(c.lane);
        let x1 = lane_x(c.partner);
        let dx = (x1 - x0) / 2.0;
        let dy = if c.down { ROW_H / 2.0 } else { -ROW_H / 2.0 };
        let path = Path::new().move_to([x0, mid]).cubic_to(
            [x0, mid + dy * 0.5],
            [x0 + dx * 0.5, mid + dy * 0.75],
            [x0 + dx, mid + dy],
        );
        let (tx, ty) = (dx * 0.5, dy * 0.25);
        let len = (tx * tx + ty * ty).sqrt();
        let path = if len > 0.0 {
            let s = OVERSHOOT / len;
            path.line_to([x0 + dx + tx * s, mid + dy + ty * s])
        } else {
            path
        };
        shape = shape.stroke_path(&path, STROKE, LineCap::Butt, col);
    }

    // The node last: opaque, punching through whatever passes behind it.
    let r = if d.merge { MERGE_R } else { DOT_R };
    let cx = lane_x(d.lane);
    let col = lane_color(overflowed(d.lane), d.hue);
    shape = shape.rounded_rect([cx - r, mid - r, r * 2.0, r * 2.0], r, col);
    let inner = r * (1.0 - RING);
    shape = shape.rounded_rect(
        [cx - inner, mid - inner, inner * 2.0, inner * 2.0],
        inner,
        t::bg(),
    );
    shape
}

// ------------------------------------------------------------------ panel

fn panel(s: &State) -> El {
    let cards = match s.commits.current() {
        Some(commit) => vec![commit_card(s, commit), files_card(s, commit)],
        None => {
            let empty = if s.answered("commits") {
                "No commits"
            } else {
                "loading"
            };
            vec![ui::panel_card("commit-empty").child(ui::muted(empty).mx(10.0).my(8.0))]
        }
    };
    let panel = ui::panel(
        "commit-detail",
        s.history.panes.width(ui::Side::Right),
        cards,
    );
    ui::side_slot(
        &s.history.panes,
        panes_of,
        ui::Side::Right,
        "commit-detail-slot",
        "commit-detail-grip",
        "Resize the panel",
        panel,
    )
}

fn loaded(s: &State, commit: &Commit) -> bool {
    s.history.files_for.as_deref() == Some(commit.sha.as_str())
}

/// The commit under the cursor: what it says, who made it and when, and what
/// can be done with it.
fn commit_card(s: &State, commit: &Commit) -> El {
    let short = |sha: &str| gitten_core::short_sha(sha).to_string();
    let when = gitten_core::time::date_time(
        commit.timestamp,
        gitten_app::clock::local_offset(commit.timestamp),
    );
    let mut card = ui::panel_card("commit")
        .px(16.0)
        .py(16.0)
        .gap(8.0)
        .child(
            ui::words(commit.subject.clone(), t::heading(), t::text_strong())
                .key("commit-subject")
                .w_full()
                .wrap(),
        )
        .child(
            row()
                .key("commit-facts")
                .w_full()
                .gap(5.0)
                .items_center()
                .child(ui::mono_muted(short(&commit.sha)).shrink_by(0.0))
                .child(ui::muted("·"))
                .child(
                    ui::muted(commit.author.to_string())
                        .min_w(0.0)
                        .truncate()
                        .help_when_truncated(commit.author.to_string()),
                )
                .child(ui::muted("·"))
                .child(ui::muted(when).shrink_by(0.0)),
        );
    if commit.parents.len() > 1 {
        let parents: Vec<String> = commit.parents.iter().map(|p| short(p)).collect();
        card = card.child(ui::mono_muted(format!("merge of {}", parents.join(" "))));
    }
    if loaded(s, commit) && !s.history.body.is_empty() {
        card = card.child(
            ui::words(s.history.body.clone(), t::prose(), t::text_soft())
                .key("commit-body")
                .w_full()
                .wrap(),
        );
    }
    let act = |key: &str, label: &str| Button::new(key, label).medium().build();
    card.child(
        row()
            .key("commit-actions")
            .w_full()
            .pt(4.0)
            .gap(6.0)
            .child(
                act("revert", "Revert")
                    .on_press(|s: &mut State, _tx: &mut Tx| run(s, "commits.revert")),
            )
            .child(
                act("cherry-pick", "Cherry-pick")
                    .on_press(|s: &mut State, _tx: &mut Tx| run(s, "commits.cherry-pick")),
            )
            .child(
                act("copy-sha", "Copy sha").on_press(|s: &mut State, tx: &mut Tx| {
                    let Some(commit) = s.commits.current() else {
                        return;
                    };
                    let sha = commit.sha.clone();
                    let short = commit.short.clone();
                    tx.copy(sha);
                    s.say_done(&format!("{short} copied"));
                }),
            ),
    )
}

fn files_card(s: &State, commit: &Commit) -> El {
    let files = s.history.files.as_deref().filter(|_| loaded(s, commit));
    let count = files.map_or(String::new(), |files| files.len().to_string());
    let card = ui::panel_card("commit-files").child(ui::panel_head("Files", count));
    let line = |text: String| ui::muted(text).mx(10.0).mb(8.0).wrap_anywhere();
    let Some(files) = files else {
        return card.child(line("loading".into()));
    };
    if let Some(error) = &s.history.files_error {
        return card.child(line(error.clone()));
    }
    if files.is_empty() {
        return card.child(line("No files".into()));
    }
    let open = s.history.open.as_ref().map(|o| o.path.as_str());
    let rows = files
        .iter()
        .map(|file| file_row(file, open == Some(file.diff.path.as_str())));
    card.children(rows)
}

/// One of the commit's files: pressing it opens its diff.
fn file_row(file: &CommitFile, current: bool) -> El {
    let path = file.diff.path.clone();
    let (fill, hover) = if current {
        (t::row_on(), t::row_on())
    } else {
        (Color::TRANSPARENT, t::row_hover())
    };
    row()
        .key(format!("commit-file-{path}"))
        .w_full()
        .h(32.0)
        .shrink_by(0.0)
        .px(10.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(fill)
        .hover_fill(hover)
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .child(ui::name_and_dir(&path, current))
        .child(card::stats(file.added, file.removed, 0))
        .on_press(move |s: &mut State, _tx: &mut Tx| open_file(s, &path))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(sha: &str, parents: &[&str]) -> Commit {
        Commit {
            sha: sha.into(),
            short: sha.into(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            author: "a".into(),
            timestamp: 0,
            subject: sha.into(),
        }
    }

    #[test]
    fn the_graph_is_the_one_core_plans() {
        let commits = [
            commit("merge", &["main", "side"]),
            commit("main", &["base"]),
            commit("side", &["base"]),
            commit("base", &[]),
        ];
        let graph = Graph::build(&commits);
        let rows = assign_lanes(&commits);
        assert_eq!(graph.draws, plan(&commits, &rows));
        assert!(graph.draws[0].merge);
    }
}
