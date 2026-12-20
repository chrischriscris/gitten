//! History: the desk's commit graph. The log with lanes on the left, the
//! cursor commit's facts and files on the right.
//!
//! The commit list is the shared [`gitten_app::panes::commits::Commits`] model;
//! this file owns only what the window adds — the planned graph, the relative
//! and absolute clocks, and the one commit diff the detail rail is showing.

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

use gitten_app::dispatch::{Dispatched, dispatch};
use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_core::differ::Overrides;
use gitten_core::graph::{Draw, MAX_LANES, lane_count, plan};
use gitten_core::source::DiffSource;
use gitten_core::theme::Theme;
use gitten_core::{Commit, LineKind, assign_lanes};
use rune::{
    Color, El, GrowthSpec, Key, KeyEvent, LineCap, Path, ScrollPos, ScrollSpec, Shape, Tx, canvas,
    col, el, row,
};

use crate::shell;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Tone};

// ------------------------------------------------------------------- the row

/// The fixed height of one commit row.
const ROW_H: f32 = 28.0;

/// Lane geometry, copied from `gui/src/graph.rs` / the Rune spike.
const LANE_W: f32 = 14.0;
const STROKE: f32 = 2.0;
const DOT_R: f32 = 4.0;
const MERGE_R: f32 = 5.0;
const RING: f32 = 0.45;
const OVERSHOOT: f32 = 0.5;

// ----------------------------------------------------------------- the strip

pub fn strip(s: &State) -> El {
    let mut strip = shell::strip(s, false);
    if let Some(branch) = s.head_branch() {
        strip = strip.child(ui::fact("branch", &branch.display()));
    }
    let loaded = s.commits.commits().len();
    strip = strip.child(ui::muted(ui::count(loaded, "commit")));
    strip.child(ui::spring())
}

// ---------------------------------------------------------------- the screen

/// What the History screen keeps between frames: the planned graph, the
/// commit diff on its way or shown, and the viewport's height in rows.
pub struct Model {
    graph: RefCell<GraphCache>,
    files: Option<Vec<CommitFile>>,
    /// The commit the loaded files belong to.
    files_for: Option<String>,
    files_rx: Option<Receiver<Result<Vec<CommitFile>, String>>>,
    /// The commit a read in flight belongs to.
    files_pending: Option<String>,
    files_error: Option<String>,
    rows: usize,
    focus_pending: bool,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            graph: RefCell::new(GraphCache::default()),
            files: None,
            files_for: None,
            files_rx: None,
            files_pending: None,
            files_error: None,
            rows: 30,
            focus_pending: true,
        }
    }
}

/// The planned graph for the loaded commit list: one pass of lane assignment
/// and planning, keyed on the list's length and newest sha so a refresh that
/// changes history rebuilds it and nothing else does.
#[derive(Default)]
struct GraphCache {
    len: usize,
    first: String,
    version: u64,
    draws: Vec<Draw>,
    /// How many lanes the topology actually uses, uncapped.
    lanes: usize,
    dates: Vec<String>,
}

impl GraphCache {
    fn sync(&mut self, commits: &[Commit]) {
        let first = commits.first().map(|c| c.sha.as_str()).unwrap_or("");
        if self.len == commits.len() && self.first == first {
            return;
        }
        self.len = commits.len();
        self.first.clear();
        self.first.push_str(first);
        self.version = self.version.wrapping_add(1);
        if commits.is_empty() {
            self.draws.clear();
            self.lanes = 0;
            self.dates.clear();
            return;
        }
        let rows = assign_lanes(commits);
        self.lanes = lane_count(&rows);
        self.draws = plan(commits, &rows);
        let now = unix_now();
        self.dates = commits.iter().map(|c| rel_time(c.timestamp, now)).collect();
    }
}

#[derive(Clone)]
struct CommitFile {
    path: String,
    added: usize,
    removed: usize,
}

/// Folds in this screen's background answers; true while one is pending.
pub fn poll(s: &mut State) -> bool {
    let mut changed = false;
    if let Some(rx) = s.history.files_rx.take() {
        match rx.try_recv() {
            Ok(result) => {
                let sha = s.history.files_pending.take();
                changed = true;
                let current = s.commits.current().map(|c| c.sha.clone());
                if let (Some(sha), Some(current)) = (sha, current) {
                    if current == sha {
                        match result {
                            Ok(files) => {
                                s.history.files = Some(files);
                                s.history.files_error = None;
                            }
                            Err(error) => {
                                s.history.files = Some(Vec::new());
                                s.history.files_error = Some(error);
                            }
                        }
                        s.history.files_for = Some(sha);
                    }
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
    changed || s.history.files_rx.is_some()
}

fn start_files_read(s: &mut State, sha: String) {
    let host = s.host.clone();
    let request = sha.clone();
    let rx = s.spawn_read(move |repo| {
        let reload = Reload::Diff {
            source: DiffSource::Commit { sha: request },
        };
        refresh::load(&reload, repo, &host, &Overrides::default()).map(|loaded| match loaded {
            Reloaded::Diff { files, .. } => files.into_iter().map(count_file).collect(),
            _ => Vec::new(),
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
        path: file.path,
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
        .child(commit_list(s))
        .child(detail_rail(s))
}

// ------------------------------------------------------------- commit list

fn commit_list(s: &State) -> El {
    s.history.graph.borrow_mut().sync(s.commits.commits());
    let count = s.commits.visible_len();
    let version = s.history.graph.borrow().version;
    let list = col()
        .key("history-rows")
        .w_full()
        .px(6.0)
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
        .virtual_rows_version(version);
    let viewport = col()
        .key("history-list")
        .w_full()
        .grow(1.0)
        .min_w(0.0)
        .min_h(0.0)
        .h_full()
        .focusable(true)
        .focus_ring(2.0, 1.0, t::accent())
        .on_key(list_key)
        .on_layout_tx(|s: &mut State, rect: [f32; 4], tx: &mut Tx| {
            let rows = ((rect[3] / ROW_H).floor() as usize).max(1);
            s.history.rows = rows;
            s.commits.set_height(rows);
            if s.screen == Screen::History && s.history.focus_pending {
                s.history.focus_pending = false;
                tx.focus("history-list", false);
            }
        })
        .scroll(ScrollSpec::default())
        .on_scroll_offset_state(|s: &mut State, pos: ScrollPos, tx: &mut Tx| {
            let top = (pos.offset[1] / ROW_H).round().max(0.0) as usize;
            s.commits.view.pan_to(top);
            tx.live_only();
        })
        .child(list);
    viewport
}

fn commit_row(s: &State, shown: usize) -> El {
    let Some(c) = s.commits.at(shown) else {
        return el().w_full().h(ROW_H);
    };
    let cache = s.history.graph.borrow();
    let source = s.commits.visible().get(shown).copied().unwrap_or(shown);
    let Some(d) = cache.draws.get(source) else {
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
    let date = cache.dates.get(source).cloned().unwrap_or_default();
    let refs = ref_names(s, &c.sha);
    let mut r = row()
        .key(format!("history-row-{}", c.short))
        .w_full()
        .h(ROW_H)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(fill)
        .hover_fill(t::row_on())
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| s.commits.go_to(shown))
        .child(graph)
        .child(ui::words(short_sha(&c.sha), t::mono_small(), t::muted()).w(56.0));
    let more = refs.len().saturating_sub(MAX_TAGS);
    for name in refs.into_iter().take(MAX_TAGS) {
        r = r.child(ui::tag(name, Tone::Info));
    }
    if more > 0 {
        r = r.child(ui::tag(format!("+{more}"), Tone::Plain));
    }
    r.child(
        ui::words(c.subject.clone(), t::ui(), subject_color)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
    )
    .child(
        ui::words(c.author.to_string(), t::ui(), t::muted())
            .w(140.0)
            .truncate(),
    )
    .child(
        row()
            .w(48.0)
            .justify_end()
            .child(ui::words(date, t::ui(), t::muted())),
    )
}

/// Branch tags a row shows before folding the rest into `+N`, so the subject
/// keeps its room on a commit half the remote's branches point at.
const MAX_TAGS: usize = 2;

/// Seven characters, whatever `git log` abbreviated to: the column is sized
/// for it, and git/git's ten would run into the subject.
fn short_sha(sha: &str) -> String {
    sha.chars().take(7).collect()
}

/// The local branch heads on this commit. `gitten_core::Commit` carries no ref
/// names and the window loads no tags, so branches are the ref data there is.
fn ref_names(s: &State, sha: &str) -> Vec<String> {
    s.local
        .iter()
        .filter(|b| b.commit == sha)
        .map(|b| b.display().into_owned())
        .collect()
}

/// Keys while the commit list has focus: cursor movement by row and page,
/// keeping the cursor in view.
fn list_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.commits.visible_len() == 0 {
        return false;
    }
    s.commits.set_height(s.history.rows.max(1));
    let moved = match ev.key {
        Key::Down => {
            s.commits.move_by(1);
            true
        }
        Key::Up => {
            s.commits.move_by(-1);
            true
        }
        Key::PageDown => {
            s.commits.page(1);
            true
        }
        Key::PageUp => {
            s.commits.page(-1);
            true
        }
        Key::Home => {
            s.commits.to_top();
            true
        }
        Key::End => {
            s.commits.to_bottom();
            true
        }
        _ => false,
    };
    if moved {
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

// --------------------------------------------------------------- detail rail

fn detail_rail(s: &State) -> El {
    let mut rail = ui::rail("commit-detail", t::RAIL_RIGHT_W, false)
        .px(16.0)
        .pt(16.0)
        .pb(16.0)
        .gap(12.0);
    let Some(commit) = s.commits.current() else {
        return rail.child(ui::muted("no commits"));
    };
    let sha = commit.sha.clone();
    let parents = if commit.parents.is_empty() {
        "—".to_string()
    } else {
        commit
            .parents
            .iter()
            .map(|p| p.chars().take(7).collect::<String>())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let facts = ui::facts(
        &[
            (
                "Sha",
                ui::words(commit.sha.clone(), t::mono(), t::text_soft()).truncate(),
            ),
            ("Author", ui::ui(commit.author.to_string())),
            ("Date", ui::ui(format_date(commit.timestamp))),
            (
                "Parents",
                ui::words(parents, t::mono_small(), t::text_soft()),
            ),
        ],
        58.0,
    );
    let mut content = col()
        .key("commit-detail-content")
        .w_full()
        .gap(12.0)
        .child(ui::words(commit.subject.clone(), t::heading(), t::text_strong()).w_full())
        .child(facts)
        .child(ui::section("Files"));
    let loaded = s.history.files_for.as_deref() == Some(sha.as_str());
    if !loaded {
        content = content.child(ui::muted("loading"));
    } else if let Some(error) = &s.history.files_error {
        content = content
            .child(ui::muted("unavailable"))
            .child(ui::muted(error.clone()));
    } else if let Some(files) = &s.history.files {
        if files.is_empty() {
            content = content.child(ui::muted("no files"));
        } else {
            for file in files {
                content = content.child(file_row(file));
            }
        }
    }
    let scroll = col()
        .key("commit-detail-scroll")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(Default::default())
        .child(content);
    rail = rail.child(scroll);

    let actions = row()
        .key("commit-actions")
        .w_full()
        .gap(8.0)
        .child(Button::new("copy-sha", "Copy sha").build().on_press(
            |s: &mut State, tx: &mut Tx| {
                let Some(commit) = s.commits.current() else {
                    return;
                };
                let sha = commit.sha.clone();
                let short = commit.short.clone();
                tx.copy(sha);
                s.notice = Some(format!("{short} copied"));
            },
        ))
        .child(
            Button::new("revert", "Revert")
                .build()
                .on_press(|s: &mut State, _tx: &mut Tx| run(s, "commits.revert")),
        )
        .child(
            Button::new("cherry-pick", "Cherry-pick")
                .build()
                .on_press(|s: &mut State, _tx: &mut Tx| run(s, "commits.cherry-pick")),
        );
    rail.child(actions)
}

fn file_row(file: &CommitFile) -> El {
    row()
        .key(format!("commit-file-{}", file.path))
        .w_full()
        .gap(8.0)
        .py(2.0)
        .items_center()
        .child(ui::path(&file.path).grow(1.0).min_w(0.0))
        .child(if file.added > 0 {
            ui::words(format!("+{}", file.added), t::caption(), t::good())
        } else {
            el()
        })
        .child(if file.removed > 0 {
            ui::words(format!("−{}", file.removed), t::caption(), t::bad())
        } else {
            el()
        })
}

/// Runs a shared verb by name, exactly as a key would.
fn run(s: &mut State, command: &str) {
    if dispatch(s, command) == Dispatched::NotMine {
        s.notice = Some(format!("{command} is not available here"));
    }
}

// ------------------------------------------------------------------ the clock

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Compact relative age with a space before its unit: `now`, `3 h`, `2 d`,
/// `5 w`, `1 y`. Future timestamps read as `now`.
fn rel_time(timestamp: i64, now: i64) -> String {
    let age = now - timestamp;
    let (n, unit) = if age < 60 {
        (0, "now")
    } else {
        let mins = age / 60;
        if mins < 60 {
            (mins, "m")
        } else {
            let hours = mins / 60;
            if hours < 24 {
                (hours, "h")
            } else {
                let days = hours / 24;
                if days < 7 {
                    (days, "d")
                } else if days < 30 {
                    (days / 7, "w")
                } else if days < 365 {
                    (days / 30, "mo")
                } else {
                    (days / 365, "y")
                }
            }
        }
    };
    if unit == "now" {
        "now".into()
    } else {
        format!("{n} {unit}")
    }
}

/// Absolute timestamp in UTC as `YYYY-MM-DD HH:MM`.
fn format_date(timestamp: i64) -> String {
    let secs = timestamp.max(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Howard Hinnant's `civil_from_days`: Unix day count to Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}
