//! Operations: the log of every change to HEAD, with a way to restore any
//! entry. Built over HEAD's reflog until working-tree snapshots land under
//! `refs/gitten/undo`; the restore verb is drawn but waits on that backend.

use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_core::refs::{REDO_MESSAGE, ReflogEntry, UNDO_MESSAGE};
use rune::{Color, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text_input};

use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button};

const FILTERS: [&str; 6] = ["All", "Commits", "Discards", "Rebases", "Sync", "Branches"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// What this screen keeps between frames.
pub struct Model {
    rows: Vec<Row>,
    loading: bool,
    rx: Option<Receiver<Result<Vec<ReflogEntry>, String>>>,
    loaded: bool,
    was_on: bool,
    was_pending: bool,
    filter: usize,
    /// Index into the rows the filter and search leave visible.
    selected: usize,
    query: TextEdit,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            rows: Vec::new(),
            loading: false,
            rx: None,
            loaded: false,
            was_on: false,
            was_pending: false,
            filter: 0,
            selected: 0,
            query: TextEdit::new(""),
        }
    }
}

// ------------------------------------------------------------------- parsing

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Commit,
    Amend,
    Checkout,
    Reset,
    Rebase,
    Merge,
    Pull,
    CherryPick,
    Revert,
    Undo,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Op {
    kind: Kind,
    title: String,
    detail: Option<String>,
}

/// What one reflog subject describes, as a title and an optional detail.
fn parse(entry: &ReflogEntry) -> Op {
    let msg = entry.message.as_str();
    if msg == UNDO_MESSAGE {
        return Op {
            kind: Kind::Undo,
            title: "Undo".into(),
            detail: None,
        };
    }
    if msg == REDO_MESSAGE {
        return Op {
            kind: Kind::Undo,
            title: "Redo".into(),
            detail: None,
        };
    }
    if let Some(subject) = msg.strip_prefix("commit (amend): ") {
        return Op {
            kind: Kind::Amend,
            title: "Amend".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some(subject) = msg.strip_prefix("commit (merge): ") {
        return Op {
            kind: Kind::Merge,
            title: "Merge".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some(subject) = msg.strip_prefix("commit (cherry-pick): ") {
        return Op {
            kind: Kind::CherryPick,
            title: "Cherry-pick".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some(subject) = msg
        .strip_prefix("commit (initial): ")
        .or_else(|| msg.strip_prefix("commit: "))
    {
        return Op {
            kind: Kind::Commit,
            title: "Commit".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some(rest) = msg.strip_prefix("checkout: moving from ") {
        if let Some((from, to)) = rest.split_once(" to ") {
            return Op {
                kind: Kind::Checkout,
                title: format!("Checkout {}", short_rev(to)),
                detail: Some(format!("from {}", short_rev(from))),
            };
        }
        return Op {
            kind: Kind::Checkout,
            title: "Checkout".into(),
            detail: Some(rest.into()),
        };
    }
    if let Some(target) = msg.strip_prefix("reset: moving to ") {
        return Op {
            kind: Kind::Reset,
            title: "Reset".into(),
            detail: Some(short_rev(target).into()),
        };
    }
    if let Some(rest) = msg.strip_prefix("rebase: ") {
        return Op {
            kind: Kind::Rebase,
            title: "Rebase".into(),
            detail: (!rest.is_empty()).then(|| rest.into()),
        };
    }
    if let Some(rest) = msg.strip_prefix("rebase ") {
        let rest = rest.strip_prefix("-i ").unwrap_or(rest);
        if let Some(inner) = rest.strip_prefix('(') {
            if let Some((tag, tail)) = inner.split_once("): ") {
                return match tag {
                    "start" => {
                        let target = tail.strip_prefix("checkout ").unwrap_or(tail);
                        Op {
                            kind: Kind::Rebase,
                            title: format!("Rebase onto {}", short_rev(target)),
                            detail: None,
                        }
                    }
                    "finish" => {
                        let branch = short_ref(tail.strip_prefix("returning to ").unwrap_or(tail));
                        Op {
                            kind: Kind::Rebase,
                            title: "Rebase".into(),
                            detail: Some(format!("returning to {branch}")),
                        }
                    }
                    "abort" => {
                        let branch = short_ref(tail.strip_prefix("returning to ").unwrap_or(tail));
                        Op {
                            kind: Kind::Rebase,
                            title: "Rebase".into(),
                            detail: Some(format!("aborted at {branch}")),
                        }
                    }
                    other => Op {
                        kind: Kind::Rebase,
                        title: "Rebase".into(),
                        detail: Some(format!("{other} {tail}")),
                    },
                };
            }
        }
        return Op {
            kind: Kind::Rebase,
            title: "Rebase".into(),
            detail: (!rest.is_empty()).then(|| rest.into()),
        };
    }
    if let Some(rest) = msg.strip_prefix("merge ") {
        let (branch, detail) = match rest.split_once(": ") {
            Some((branch, detail)) => (branch, (!detail.is_empty()).then(|| detail.to_string())),
            None => (rest, None),
        };
        return Op {
            kind: Kind::Merge,
            title: format!("Merge {branch}"),
            detail,
        };
    }
    if let Some((head, tail)) = msg.split_once(": ") {
        let detail = (!tail.is_empty()).then(|| tail.to_string());
        if head == "pull" || head.starts_with("pull ") {
            return Op {
                kind: Kind::Pull,
                title: "Pull".into(),
                detail,
            };
        }
        if head == "cherry-pick" || head.starts_with("cherry-pick ") {
            return Op {
                kind: Kind::CherryPick,
                title: "Cherry-pick".into(),
                detail,
            };
        }
        if head == "revert" || head.starts_with("revert ") {
            return Op {
                kind: Kind::Revert,
                title: "Revert".into(),
                detail,
            };
        }
    }
    if msg == "pull" || msg == "cherry-pick" || msg == "revert" {
        let (kind, title) = match msg {
            "pull" => (Kind::Pull, "Pull"),
            "cherry-pick" => (Kind::CherryPick, "Cherry-pick"),
            _ => (Kind::Revert, "Revert"),
        };
        return Op {
            kind,
            title: title.into(),
            detail: None,
        };
    }
    Op {
        kind: Kind::Other,
        title: "Other".into(),
        detail: (!msg.is_empty()).then(|| msg.into()),
    }
}

fn short_ref(s: &str) -> &str {
    s.strip_prefix("refs/heads/").unwrap_or(s)
}

/// A full object id as a short sha; a branch name or `HEAD~1` is left alone.
fn short_rev(s: &str) -> &str {
    if s.len() >= 12 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        &s[..7]
    } else {
        s
    }
}

// --------------------------------------------------------------------- rows

#[derive(Clone, Debug)]
struct Row {
    kind: Kind,
    title: String,
    detail: Option<String>,
    time: Option<i64>,
    commit: String,
    old: Option<String>,
    message: String,
    desk: Option<String>,
}

/// Parse the entries once and attach the facts the columns derive: the
/// previous entry's sha and the branch each operation happened on.
fn build_rows(entries: &[ReflogEntry], current_branch: Option<&str>) -> Vec<Row> {
    let desks = desks(entries, current_branch);
    entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let op = parse(entry);
            Row {
                kind: op.kind,
                title: op.title,
                detail: op.detail,
                time: entry.time,
                commit: entry.commit.clone(),
                old: entries.get(i + 1).map(|older| older.commit.clone()),
                message: entry.message.clone(),
                desk: desks[i].clone(),
            }
        })
        .collect()
}

/// Walk the reflog newest to oldest carrying the branch HEAD was on. A
/// checkout names both sides: the row itself lands on `to`, and everything
/// older happened on `from`. A detached sha is not a branch.
fn desks(entries: &[ReflogEntry], current: Option<&str>) -> Vec<Option<String>> {
    let mut out = vec![None; entries.len()];
    let mut branch = current.and_then(branch_name).map(str::to_string);
    for (i, entry) in entries.iter().enumerate() {
        if let Some(rest) = entry.message.strip_prefix("checkout: moving from ") {
            if let Some((from, to)) = rest.split_once(" to ") {
                out[i] = branch_name(to).map(str::to_string);
                branch = branch_name(from).map(str::to_string);
                continue;
            }
        }
        out[i] = branch.clone();
    }
    out
}

fn branch_name(name: &str) -> Option<&str> {
    let detached = name.len() >= 7 && name.bytes().all(|b| b.is_ascii_hexdigit());
    (!detached).then_some(name)
}

fn kind_matches(kind: Kind, filter: usize) -> bool {
    match filter {
        0 => true,
        1 => matches!(
            kind,
            Kind::Commit | Kind::Amend | Kind::CherryPick | Kind::Revert | Kind::Undo
        ),
        2 => kind == Kind::Reset,
        3 => kind == Kind::Rebase,
        4 => matches!(kind, Kind::Pull | Kind::Merge),
        5 => kind == Kind::Checkout,
        _ => true,
    }
}

fn row_matches(row: &Row, filter: usize, query: &str) -> bool {
    kind_matches(row.kind, filter)
        && (query.is_empty()
            || contains_ci(&row.commit, query)
            || row
                .old
                .as_deref()
                .is_some_and(|old| contains_ci(old, query))
            || contains_ci(&row.message, query)
            || row
                .desk
                .as_deref()
                .is_some_and(|desk| contains_ci(desk, query)))
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let needle = needle.as_bytes();
    haystack.as_bytes().windows(needle.len()).any(|window| {
        window
            .iter()
            .zip(needle)
            .all(|(a, b)| a.to_ascii_lowercase() == b.to_ascii_lowercase())
    })
}

// ------------------------------------------------------------------- screen

/// Folds in this screen's background answers; true while one is pending.
pub fn poll(s: &mut State) -> bool {
    let on = s.screen == Screen::Operations;
    let entering = on && !s.operations.was_on;
    let pending_now = s.pending_jobs > 0;
    let finished_write = s.operations.was_pending && !pending_now;
    s.operations.was_on = on;
    s.operations.was_pending = pending_now;

    let mut changed = false;
    let answer = match s.operations.rx.as_ref().map(|rx| rx.try_recv()) {
        Some(Ok(answer)) => Some(Some(answer)),
        Some(Err(TryRecvError::Disconnected)) => Some(None),
        Some(Err(TryRecvError::Empty)) | None => None,
    };
    if let Some(answer) = answer {
        s.operations.rx = None;
        s.operations.loading = false;
        match answer {
            Some(Ok(entries)) => {
                let current = s.head_branch().map(|b| b.display().into_owned());
                s.operations.rows = build_rows(&entries, current.as_deref());
                s.operations.loaded = true;
                changed = true;
            }
            Some(Err(error)) => {
                s.notice = Some(error);
                s.operations.loaded = true;
                changed = true;
            }
            None => s.operations.loaded = true,
        }
    }

    let need =
        on && s.operations.rx.is_none() && (entering || !s.operations.loaded || finished_write);
    if need {
        let rx = s.spawn_read(|repo| repo.reflog(200));
        s.operations.rx = Some(rx);
        s.operations.loading = true;
        s.operations.loaded = true;
        changed = true;
    }
    changed || s.operations.loading
}

pub fn body(s: &State) -> El {
    col()
        .key("operations")
        .w_full()
        .h_full()
        .child(header(s))
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .child(table(s))
                        .child(footer(s)),
                )
                .child(detail_rail(s)),
        )
}

fn visible_count(s: &State) -> usize {
    let query = s.operations.query.text.trim();
    s.operations
        .rows
        .iter()
        .filter(|row| row_matches(row, s.operations.filter, query))
        .count()
}

fn filter_pick(s: &mut State, i: usize) {
    s.operations.filter = i;
    s.operations.selected = 0;
}

fn header(s: &State) -> El {
    let n = visible_count(s);
    let search = row()
        .key("ops-search-box")
        .w(240.0)
        .h(28.0)
        .px(10.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(t::card_head())
        .border(1.0, t::line_control())
        .child(
            text_input(&s.operations.query, t::ui())
                .key("ops-search")
                .on_edit(|s: &mut State| &mut s.operations.query)
                .on_input_change(|s: &mut State, _tx: &mut Tx| {
                    s.operations.selected = 0;
                })
                .single_line()
                .label_static("Search operations")
                .placeholder("Search by file, branch or sha", t::muted())
                .w_full()
                .min_w(0.0)
                .color(t::text())
                .no_focus_ring(),
        );
    row()
        .key("ops-header")
        .w_full()
        .h(48.0)
        .px(16.0)
        .gap(14.0)
        .items_center()
        .fill(t::strip())
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .child(ui::words("Operations", t::title(), t::text_strong()))
        .child(ui::segmented(
            "ops-filter",
            &FILTERS,
            s.operations.filter,
            filter_pick,
        ))
        .child(ui::muted(ui::count(n, "operation")))
        .child(ui::spring())
        .child(search)
}

fn table(s: &State) -> El {
    let query = s.operations.query.text.trim();
    let filter = s.operations.filter;
    let visible = s
        .operations
        .rows
        .iter()
        .filter(|row| row_matches(row, filter, query))
        .count();
    let selected = (visible > 0).then(|| s.operations.selected.min(visible - 1));
    let now = now_secs();
    let mut list = col().key("op-rows").w_full();
    let mut shown = 0usize;
    for (i, op) in s.operations.rows.iter().enumerate() {
        if !row_matches(op, filter, query) {
            continue;
        }
        let is_selected = Some(shown) == selected;
        list = list.child(op_row(i, shown, op, is_selected, now));
        shown += 1;
    }
    if shown == 0 {
        let empty = if s.operations.loading {
            "loading"
        } else {
            "no operations"
        };
        list = list.child(el().px(12.0).py(12.0).child(ui::muted(empty)));
    }
    col()
        .key("op-table")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .on_key(table_key)
        .child(column_header())
        .child(list.scroll(Default::default()).grow(1.0).min_h(0.0))
}

fn column_header() -> El {
    row()
        .key("op-columns")
        .w_full()
        .px(12.0)
        .py(9.0)
        .items_center()
        .fill(t::strip())
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .child(column_label("op-col-time", "Time", COL_TIME))
        .child(column_label("op-col-operation", "Operation", COL_OPERATION))
        .child(column_label("op-col-desk", "Desk", COL_DESK))
        .child(column_label("op-col-change", "Change", COL_CHANGE))
}

/// Column widths as fractions of the table. The board has a fifth, By, for
/// who ran an operation; the reflog cannot say, so it waits for gitten's own
/// operation log rather than printing "reflog" on every row.
const COL_TIME: f32 = 0.08;
const COL_OPERATION: f32 = 0.44;
const COL_DESK: f32 = 0.20;
const COL_CHANGE: f32 = 0.28;

fn column_label(key: &str, label: &str, frac: f32) -> El {
    el().key(key.to_string())
        .w_frac(frac)
        .min_w(0.0)
        .pr(8.0)
        .child(ui::section(label))
}

fn op_row(raw: usize, shown: usize, op: &Row, selected: bool, now: i64) -> El {
    let (fill, op_fg, muted_fg) = if selected {
        (t::selected(), t::text_strong(), t::selected_text())
    } else {
        (Color::TRANSPARENT, t::text(), t::muted())
    };
    // The verb is the one word a row cannot lose: the detail after it is
    // what gives way.
    let title = ui::words(op.title.clone(), t::ui(), op_fg).shrink_by(0.0);
    let mut operation = row()
        .w_full()
        .gap(5.0)
        .min_w(0.0)
        .items_center()
        .clip_x()
        .child(title);
    if let Some(detail) = &op.detail {
        let style = match op.kind {
            Kind::Checkout | Kind::Reset => t::mono_small(),
            _ if detail.starts_with('-') => t::mono_small(),
            _ => t::ui(),
        };
        let detail_fg = if selected { op_fg } else { muted_fg };
        operation = operation.child(
            ui::words(format!("· {detail}"), style, detail_fg)
                .shrink()
                .min_w(0.0)
                .truncate(),
        );
    }
    let change = match &op.old {
        Some(old) => format!("{} → {}", short_sha(old), short_sha(&op.commit)),
        None => format!("— → {}", short_sha(&op.commit)),
    };
    let desk = op.desk.clone().unwrap_or_else(|| "—".into());
    row()
        .key(format!("op-{raw}"))
        .w_full()
        .py(9.0)
        .px(12.0)
        .items_center()
        .fill(fill)
        .hover_fill(if selected { t::selected() } else { t::row_on() })
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line_row())
        .focusable(true)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.operations.selected = shown;
            tx.focus(format!("op-{raw}"), false);
        })
        .child(
            el().w_frac(COL_TIME).min_w(0.0).pr(8.0).child(
                ui::words(format_time(op.time, now), t::mono(), muted_fg)
                    .w_full()
                    .truncate(),
            ),
        )
        .child(
            el().w_frac(COL_OPERATION)
                .min_w(0.0)
                .pr(8.0)
                .clip_x()
                .child(operation),
        )
        .child(
            el().w_frac(COL_DESK)
                .min_w(0.0)
                .pr(8.0)
                .child(ui::words(desk, t::ui(), muted_fg).w_full().truncate()),
        )
        .child(
            el().w_frac(COL_CHANGE).min_w(0.0).pr(8.0).child(
                ui::words(change, t::mono_small(), muted_fg)
                    .w_full()
                    .truncate(),
            ),
        )
}

fn table_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    let delta: isize = match ev.key {
        Key::Down => 1,
        Key::Up => -1,
        _ => return false,
    };
    let n = visible_count(s);
    if n == 0 {
        s.operations.selected = 0;
        return true;
    }
    let current = s.operations.selected.min(n - 1) as isize;
    let next = (current + delta).clamp(0, (n - 1) as isize) as usize;
    s.operations.selected = next;
    true
}

fn footer(s: &State) -> El {
    let n = s.operations.rows.len();
    row()
        .key("ops-footer")
        .w_full()
        .px(12.0)
        .py(12.0)
        .items_center()
        .child(ui::words(
            format!("source: HEAD reflog · {}", ui::count(n, "entry")),
            t::caption(),
            t::muted(),
        ))
}

fn detail_rail(s: &State) -> El {
    let query = s.operations.query.text.trim();
    let filter = s.operations.filter;
    let visible = visible_count(s);
    let selected = (visible > 0).then(|| {
        let at = s.operations.selected.min(visible - 1);
        s.operations
            .rows
            .iter()
            .filter(|row| row_matches(row, filter, query))
            .nth(at)
    });
    let rail = ui::rail("op-rail", 360.0, false)
        .px(16.0)
        .py(16.0)
        .gap(14.0);
    let Some(entry) = selected.flatten() else {
        return rail.child(ui::muted("no operation selected"));
    };
    let old = entry
        .old
        .as_deref()
        .map(short_sha)
        .unwrap_or("—")
        .to_string();
    let new = short_sha(&entry.commit).to_string();
    let when = entry.time.map(time_hhmm).unwrap_or_else(|| "—".into());
    let mut heading = row()
        .w_full()
        .gap(6.0)
        .min_w(0.0)
        .items_center()
        .clip_x()
        .child(
            ui::words(entry.title.clone(), t::heading(), t::text_strong())
                .truncate()
                .shrink_by(0.0),
        );
    if let Some(detail) = &entry.detail {
        heading = heading.child(
            ui::words(detail.clone(), t::mono(), t::text_soft())
                .shrink()
                .truncate(),
        );
    }
    let head = col()
        .key("op-rail-head")
        .w_full()
        .gap(4.0)
        .child(ui::words(
            format!("{when} · reflog"),
            t::caption(),
            t::muted(),
        ))
        .child(heading);
    let facts = ui::facts(
        &[
            ("Before", ui::mono(old.clone())),
            ("After", ui::mono(new)),
            (
                "Message",
                ui::words(entry.message.clone(), t::ui(), t::text_soft()).wrap(),
            ),
        ],
        80.0,
    );
    let option = col()
        .key("restore-this")
        .w_full()
        .gap(3.0)
        .px(10.0)
        .py(10.0)
        .radius(t::RADIUS_CONTROL)
        .fill(t::accent_well())
        .border(1.0, t::accent_line())
        .child(ui::words("This entry", t::ui_strong(), t::text_strong()))
        .child(ui::words(
            format!("HEAD back at {old}"),
            t::caption(),
            t::muted(),
        ));
    let restore_group = col()
        .key("op-restore")
        .w_full()
        .gap(8.0)
        .child(ui::section("Restore"))
        .child(option);
    let command = format!("git reset --keep {old}");
    let runs = col()
        .key("op-runs")
        .w_full()
        .gap(6.0)
        .child(ui::section("Runs"))
        .child(ui::command("restore-cmd", &command));
    let restore = Button::new("restore-entry", "Restore entry")
        .primary()
        .keys("⌘⇧Z")
        .unavailable("Not built yet")
        .build()
        .w_full()
        .h(34.0);
    rail.child(head)
        .child(facts)
        .child(restore_group)
        .child(runs)
        .child(ui::spring())
        .child(ui::words(
            "Restore: logged as a new operation",
            t::caption(),
            t::muted(),
        ))
        .child(restore)
}

fn short_sha(sha: &str) -> &str {
    let n = sha.len().min(7);
    &sha[..n]
}

// --------------------------------------------------------------------- time

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// POSIX `struct tm` as both macOS and 64-bit Linux lay it out. Only the
/// leading fields are read; the trailing zone fields are here for its size.
#[repr(C)]
struct Tm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    tm_gmtoff: i64,
    tm_zone: *const u8,
}

unsafe extern "C" {
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
}

fn local_time(secs: i64) -> Option<Tm> {
    let mut tm: Tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !localtime_r(&secs, &mut tm).is_null() };
    ok.then_some(tm)
}

/// `HH:MM` for today, `Dec 18` before, `—` when the reader had no date.
fn format_time(time: Option<i64>, now: i64) -> String {
    let Some(when) = time.and_then(local_time) else {
        return "—".into();
    };
    if let Some(today) = local_time(now) {
        if (when.tm_year, when.tm_mon, when.tm_mday) == (today.tm_year, today.tm_mon, today.tm_mday)
        {
            return format!("{:02}:{:02}", when.tm_hour, when.tm_min);
        }
    }
    let month = usize::try_from(when.tm_mon)
        .ok()
        .and_then(|m| MONTHS.get(m))
        .copied()
        .unwrap_or("—");
    format!("{month} {}", when.tm_mday)
}

fn time_hhmm(secs: i64) -> String {
    match local_time(secs) {
        Some(tm) => format!("{:02}:{:02}", tm.tm_hour, tm.tm_min),
        None => "—".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(message: &str) -> ReflogEntry {
        ReflogEntry {
            commit: "abc1234".into(),
            selector: "HEAD@{0}".into(),
            message: message.into(),
            time: None,
        }
    }

    fn op(message: &str) -> Op {
        parse(&entry(message))
    }

    #[test]
    fn a_commit_is_titled_commit_with_its_subject_as_detail() {
        let got = op("commit: second");
        assert_eq!(got.kind, Kind::Commit);
        assert_eq!(got.title, "Commit");
        assert_eq!(got.detail.as_deref(), Some("second"));
    }

    #[test]
    fn an_initial_commit_is_a_commit() {
        let got = op("commit (initial): first");
        assert_eq!(got.kind, Kind::Commit);
        assert_eq!(got.title, "Commit");
        assert_eq!(got.detail.as_deref(), Some("first"));
    }

    #[test]
    fn an_amend_is_titled_amend() {
        let got = op("commit (amend): fix the parser");
        assert_eq!(got.kind, Kind::Amend);
        assert_eq!(got.title, "Amend");
        assert_eq!(got.detail.as_deref(), Some("fix the parser"));
    }

    #[test]
    fn a_merge_commit_is_a_merge() {
        let got = op("commit (merge): Merge branch 'feature'");
        assert_eq!(got.kind, Kind::Merge);
        assert_eq!(got.title, "Merge");
        assert_eq!(got.detail.as_deref(), Some("Merge branch 'feature'"));
    }

    #[test]
    fn a_checkout_names_the_branch_it_landed_on_and_where_it_came_from() {
        let got = op("checkout: moving from main to feature");
        assert_eq!(got.kind, Kind::Checkout);
        assert_eq!(got.title, "Checkout feature");
        assert_eq!(got.detail.as_deref(), Some("from main"));
    }

    #[test]
    fn a_reset_is_titled_reset_with_its_target() {
        let got = op("reset: moving to HEAD~1");
        assert_eq!(got.kind, Kind::Reset);
        assert_eq!(got.title, "Reset");
        assert_eq!(got.detail.as_deref(), Some("HEAD~1"));
    }

    #[test]
    fn a_rebase_start_names_its_onto_target() {
        let got = op("rebase (start): checkout main");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase onto main");
        assert_eq!(got.detail, None);
    }

    #[test]
    fn a_fast_forward_rebase_is_still_a_rebase() {
        let got = op("rebase: fast-forward");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase");
        assert_eq!(got.detail.as_deref(), Some("fast-forward"));
    }

    #[test]
    fn a_rebase_pick_carries_the_picked_subject() {
        let got = op("rebase (pick): feat commit");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase");
        assert_eq!(got.detail.as_deref(), Some("pick feat commit"));
    }

    #[test]
    fn a_rebase_finish_names_the_branch_it_returned_to() {
        let got = op("rebase (finish): returning to refs/heads/feature");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase");
        assert_eq!(got.detail.as_deref(), Some("returning to feature"));
    }

    #[test]
    fn a_merge_names_the_branch_and_its_message() {
        let got = op("merge feature: Merge made by the 'ort' strategy.");
        assert_eq!(got.kind, Kind::Merge);
        assert_eq!(got.title, "Merge feature");
        assert_eq!(
            got.detail.as_deref(),
            Some("Merge made by the 'ort' strategy.")
        );
    }

    #[test]
    fn a_pull_is_titled_pull_with_its_result() {
        let got = op("pull: Fast-forward");
        assert_eq!(got.kind, Kind::Pull);
        assert_eq!(got.title, "Pull");
        assert_eq!(got.detail.as_deref(), Some("Fast-forward"));
    }

    #[test]
    fn a_cherry_pick_is_titled_cherry_pick() {
        let got = op("cherry-pick: feat commit");
        assert_eq!(got.kind, Kind::CherryPick);
        assert_eq!(got.title, "Cherry-pick");
        assert_eq!(got.detail.as_deref(), Some("feat commit"));
        let committed = op("commit (cherry-pick): feat commit");
        assert_eq!(committed.kind, Kind::CherryPick);
        assert_eq!(committed.title, "Cherry-pick");
        assert_eq!(committed.detail.as_deref(), Some("feat commit"));
    }

    #[test]
    fn a_full_sha_in_a_checkout_or_rebase_is_shortened() {
        let sha = "106679a9b3551b10d5da4f66ec9c19a6c4b50e4a";
        let checkout = op(&format!("checkout: moving from main to {sha}"));
        assert_eq!(checkout.title, "Checkout 106679a");
        let rebase = op(&format!("rebase (start): checkout {sha}"));
        assert_eq!(rebase.title, "Rebase onto 106679a");
        let reset = op(&format!("reset: moving to {sha}"));
        assert_eq!(reset.detail.as_deref(), Some("106679a"));
    }

    #[test]
    fn a_revert_is_titled_revert() {
        let got = op("revert: Revert \"feat commit\"");
        assert_eq!(got.kind, Kind::Revert);
        assert_eq!(got.title, "Revert");
        assert_eq!(got.detail.as_deref(), Some("Revert \"feat commit\""));
    }

    #[test]
    fn our_own_undo_and_redo_are_undo_operations() {
        let undo = op(UNDO_MESSAGE);
        assert_eq!(undo.kind, Kind::Undo);
        assert_eq!(undo.title, "Undo");
        assert_eq!(undo.detail, None);
        let redo = op(REDO_MESSAGE);
        assert_eq!(redo.kind, Kind::Undo);
        assert_eq!(redo.title, "Redo");
    }

    #[test]
    fn an_unknown_message_is_other_with_the_raw_message_as_detail() {
        let got = op("Branch: renamed refs/heads/a to refs/heads/b");
        assert_eq!(got.kind, Kind::Other);
        assert_eq!(got.title, "Other");
        assert_eq!(
            got.detail.as_deref(),
            Some("Branch: renamed refs/heads/a to refs/heads/b")
        );
        assert_eq!(op("").detail, None);
    }

    #[test]
    fn desks_follow_checkouts_from_newest_to_oldest() {
        let entries = vec![
            entry("commit: after feature"),
            entry("checkout: moving from main to feature"),
            entry("commit: on main"),
        ];
        assert_eq!(
            desks(&entries, Some("feature")),
            vec![
                Some("feature".into()),
                Some("feature".into()),
                Some("main".into())
            ]
        );
        // A detached checkout has no branch; the older side keeps `from`.
        let detached = vec![
            entry("commit: detached"),
            entry("checkout: moving from main to abc1234"),
            entry("commit: on main"),
        ];
        assert_eq!(
            desks(&detached, None),
            vec![None, None, Some("main".into())]
        );
    }
}
