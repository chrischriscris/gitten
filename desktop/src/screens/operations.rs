//! Operations: the log of every change to HEAD, with a way to restore any
//! entry. Built over HEAD's reflog until working-tree snapshots land under
//! `refs/gitten/undo`, so Restore moves the branch and keeps every change:
//! `reflog.recover`, a soft reset that asks first.

use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::clock;
use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_core as core;
use gitten_core::differ::Overrides;
use gitten_core::host::Host;
use gitten_core::oplog::{Filter, Kind, Log, Row};
use gitten_core::refs::ReflogEntry;
use gitten_core::time;
use rune::{Color, El, GrowthSpec, KeyEvent, TextEdit, Tx, col, el, row, text_input};

use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button};

const FILTERS: [&str; 6] = ["All", "Commits", "Discards", "Rebases", "Sync", "Branches"];

/// The fixed height of one operation row, for the virtual list: 9 pt of
/// padding above and below a 12.5 pt line at Rune's 1.25 line height. Its
/// bottom border is drawn inside that and takes no room.
const ROW_H: f32 = 33.625;

/// What this screen keeps between frames.
pub struct Model {
    log: Log,
    loading: bool,
    rx: Option<Receiver<Result<Vec<ReflogEntry>, String>>>,
    loaded: bool,
    was_on: bool,
    was_pending: bool,
    /// `State::refreshes` as of the last read: more since means the
    /// repository was read again and this log is from before.
    refreshes: u64,
    /// Index into [`Filter::ALL`], the segmented control's selection.
    filter: usize,
    /// Index into the rows the filter and search leave visible.
    selected: usize,
    query: TextEdit,
    /// Indices into the log's rows that the filter and search leave, kept by
    /// [`Model::refilter`] rather than searched again by every reader.
    visible: Vec<usize>,
    /// Bumped with `visible`, so the virtual rows are keyed again.
    version: u64,
    /// The Restore section folded away to its heading.
    restore_collapsed: bool,
    /// The Runs section folded away to its heading.
    runs_collapsed: bool,
    /// The detail rail on the right; the table is the main pane, so
    /// there is no left pane to toggle.
    panes: ui::SidePanes,
}

/// Where this screen's panes live in `State`, for the shared drag and
/// toggle handlers in [`crate::ui`].
pub fn panes_of(s: &mut State) -> &mut ui::SidePanes {
    &mut s.operations.panes
}

impl Default for Model {
    fn default() -> Self {
        Model {
            log: Log::default(),
            loading: false,
            rx: None,
            loaded: false,
            was_on: false,
            was_pending: false,
            refreshes: 0,
            filter: 0,
            selected: 0,
            query: TextEdit::new(""),
            visible: Vec::new(),
            version: 0,
            restore_collapsed: false,
            runs_collapsed: false,
            panes: ui::SidePanes::new(
                None,
                Some(ui::side_pane(
                    t::OPERATIONS_RAIL_RIGHT_W,
                    t::OPERATIONS_RAIL_RIGHT_MIN_W,
                    t::OPERATIONS_RAIL_RIGHT_MAX_W,
                )),
            ),
        }
    }
}

impl Model {
    /// The selected operation, in the log's own order.
    fn selected(&self) -> Option<(usize, &Row)> {
        let at = self.selected.min(self.visible.len().saturating_sub(1));
        let &i = self.visible.get(at)?;
        Some((i, self.log.row(i)?))
    }

    /// Where Restore puts the branch: the entry under the selected one, which
    /// is where HEAD was before it.
    pub fn target(&self) -> Option<ReflogEntry> {
        let (i, row) = self.selected()?;
        Some(ReflogEntry {
            commit: row.old.clone()?,
            selector: format!("HEAD@{{{}}}", i + 1),
            message: self.log.row(i + 1)?.message.clone(),
            time: None,
        })
    }

    fn refilter(&mut self) {
        self.visible = self
            .log
            .visible(Filter::at(self.filter), self.query.text.trim());
        self.version = self.version.wrapping_add(1);
    }
}

fn load_reflog(repo: &dyn gitten_git::Repo, host: &Host) -> Result<Vec<ReflogEntry>, String> {
    match refresh::load(&Reload::Reflog, repo, host, &Overrides::default())? {
        Reloaded::Reflog { entries, .. } => Ok(entries),
        _ => Ok(Vec::new()),
    }
}

// ------------------------------------------------------------------- screen

/// Folds in this screen's background answers; true when something visible
/// changed.
pub fn poll(s: &mut State) -> bool {
    let on = s.screen == Screen::Operations;
    let entering = on && !s.operations.was_on;
    let pending_now = s.pending_jobs > 0;
    let finished_write = s.operations.was_pending && !pending_now;
    s.operations.was_on = on;
    s.operations.was_pending = pending_now;

    let moved = s.operations.refreshes != s.refreshes;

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
                s.operations.log = Log::new(&entries, current.as_deref());
                s.operations.refilter();
                s.operations.loaded = true;
                changed = true;
            }
            Some(Err(error)) => {
                s.say_failed(&error);
                s.operations.loaded = true;
                changed = true;
            }
            None => {
                s.operations.loaded = true;
                changed = true;
            }
        }
    }

    // The rows name the current branch: not before the branches are in.
    let need = on
        && s.answered("branches")
        && s.operations.rx.is_none()
        && (entering || !s.operations.loaded || finished_write || moved);
    if need {
        let host = s.host.clone();
        let rx = s.spawn_read(move |repo| load_reflog(repo, &host));
        s.operations.rx = Some(rx);
        s.operations.refreshes = s.refreshes;
        s.operations.loading = true;
        s.operations.loaded = true;
        changed = true;
    }
    changed
}

pub fn body(s: &State) -> El {
    let visible = &s.operations.visible;
    col()
        .key("operations")
        .w_full()
        .h_full()
        .child(header(s, visible.len()))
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

fn filter_pick(s: &mut State, i: usize) {
    s.operations.filter = i;
    s.operations.selected = 0;
    s.operations.refilter();
}

fn header(s: &State, n: usize) -> El {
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
                    s.operations.refilter();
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
            &s.pills,
            "ops-filter",
            &FILTERS,
            s.operations.filter,
            filter_pick,
        ))
        .child(ui::muted(ui::count(n, "operation")))
        .child(ui::spring())
        .child(search)
        // Operations has no shell strip and no left rail, so its header
        // carries the one toggle, at the far right.
        .child(ui::pane_toggle(
            &s.operations.panes,
            panes_of,
            ui::Side::Right,
            "toggle-op-rail",
            "Operation detail",
            "Toggle operation detail",
        ))
}

fn table(s: &State) -> El {
    let count = s.operations.visible.len();
    let list = if count == 0 {
        let empty = if s.operations.loading || !s.answered("branches") {
            "loading"
        } else {
            "no operations"
        };
        el().px(12.0).py(12.0).child(ui::muted(empty))
    } else {
        col()
            .key("op-list")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows_key_with::<State>(
                count,
                ROW_H,
                |s: &State, i, emit| {
                    if let Some(raw) = s.operations.visible.get(i) {
                        emit(&format!("op-{raw}"));
                    }
                },
                visible_row,
            )
            .virtual_rows_version(s.operations.version)
    };
    col()
        .key("op-table")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .focusable(true)
        .on_key(table_key)
        .child(column_header())
        .child(ui::bar(
            col()
                .key("op-rows")
                .w_full()
                .scroll(Default::default())
                .grow(1.0)
                .min_h(0.0)
                .child(list),
        ))
}

fn visible_row(s: &State, shown: usize) -> El {
    let visible = &s.operations.visible;
    let found = visible
        .get(shown)
        .and_then(|&raw| Some((raw, s.operations.log.row(raw)?)));
    let Some((raw, op)) = found else {
        return el().w_full().h(ROW_H);
    };
    let selected = shown == s.operations.selected.min(visible.len() - 1);
    op_row(raw, shown, op, selected, clock::now())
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
        Some(old) => format!("{} → {}", core::short_sha(old), core::short_sha(&op.commit)),
        None => format!("— → {}", core::short_sha(&op.commit)),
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
        // The table takes the focus, not the row: a row scrolled out of the
        // mounted window would take view.down with it.
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.operations.selected = shown;
            tx.focus("op-table", false);
        })
        .child(
            el().w_frac(COL_TIME).min_w(0.0).pr(8.0).child(
                ui::words(op_time(op.time, now), t::mono(), muted_fg)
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
    let delta: isize = match crate::keys::command(s, "reflog", ev) {
        Some("view.down") => 1,
        Some("view.up") => -1,
        _ => return false,
    };
    let n = s.operations.visible.len();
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
    let n = s.operations.log.rows().len();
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
    let rail = ui::rail("op-rail", s.operations.panes.width(ui::Side::Right), false)
        .px(16.0)
        .py(16.0)
        .gap(14.0);
    let wrap = |rail: El| {
        ui::side_slot(
            &s.operations.panes,
            panes_of,
            ui::Side::Right,
            "op-rail-slot",
            "op-rail-grip",
            "Resize operation detail",
            rail,
        )
    };
    let Some((_, entry)) = s.operations.selected() else {
        return wrap(rail.child(ui::muted("no operation selected")));
    };
    let old = entry
        .old
        .as_deref()
        .map(core::short_sha)
        .unwrap_or("—")
        .to_string();
    let new = core::short_sha(&entry.commit).to_string();
    let when = entry.time.map_or_else(
        || "—".into(),
        |at| {
            let c = time::civil(at, clock::local_offset(at));
            format!("{:02}:{:02}", c.hour, c.minute)
        },
    );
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
    let rail = rail.child(head).child(facts);
    if let Some(why) = no_restore(s, entry) {
        return wrap(
            rail.child(ui::spring())
                .child(ui::words(why.clone(), t::caption(), t::muted()))
                .child(
                    Button::new("restore-entry", "Restore")
                        .unavailable(why)
                        .build()
                        .w_full()
                        .h(34.0),
                ),
        );
    }
    let branch = s
        .head_branch()
        .map_or_else(|| "HEAD".into(), |b| b.display().into_owned());
    let effect = ui::facts(
        &[
            (
                "Moves",
                ui::mono(format!("{branch} → {old}"))
                    .truncate()
                    .help(old.clone()),
            ),
            ("Changes", ui::ui("kept, staged")),
        ],
        80.0,
    );
    let restore_collapsed = s.operations.restore_collapsed;
    let runs_collapsed = s.operations.runs_collapsed;
    let mut restore_group = col().key("op-restore").w_full().gap(8.0).child(
        row()
            .w_full()
            .gap(4.0)
            .items_center()
            .child(
                ui::disclosure("ops-restore-toggle", !restore_collapsed)
                    .focusable(true)
                    .help(if restore_collapsed { "Expand" } else { "Fold" })
                    .on_press(|s: &mut State, _tx: &mut Tx| {
                        s.operations.restore_collapsed = !s.operations.restore_collapsed;
                    }),
            )
            .child(ui::section("Restore")),
    );
    if !restore_collapsed {
        restore_group = restore_group.child(
            effect
                .fold_glide(t::motion::FOLD)
                .transition_motion(t::motion::INSTANT, t::motion::INSTANT),
        );
    }
    let command = format!("git reset --soft {old}");
    let mut runs = col().key("op-runs").w_full().gap(6.0).child(
        row()
            .w_full()
            .gap(4.0)
            .items_center()
            .child(
                ui::disclosure("ops-runs-toggle", !runs_collapsed)
                    .focusable(true)
                    .help(if runs_collapsed { "Expand" } else { "Fold" })
                    .on_press(|s: &mut State, _tx: &mut Tx| {
                        s.operations.runs_collapsed = !s.operations.runs_collapsed;
                    }),
            )
            .child(ui::section("Runs")),
    );
    if !runs_collapsed {
        runs = runs.child(
            ui::command("restore-cmd", &command)
                .fold_glide(t::motion::FOLD)
                .transition_motion(t::motion::INSTANT, t::motion::INSTANT),
        );
    }
    wrap(
        rail.child(restore_group)
            .child(runs)
            .child(ui::spring())
            .child(
                Button::new("restore-entry", "Restore")
                    .primary()
                    .keys("⇧⌘Z")
                    .build()
                    .w_full()
                    .h(34.0)
                    .on_press(|s: &mut State, _tx: &mut Tx| restore(s)),
            ),
    )
}

/// Why the selected entry has nothing to restore, when it has not. Restore
/// moves the branch HEAD is on, so an entry that moved another branch, or
/// none, has nothing for it to undo.
fn no_restore(s: &State, entry: &Row) -> Option<String> {
    let Some(old) = &entry.old else {
        return Some("First entry".into());
    };
    if *old == entry.commit {
        return Some("No change".into());
    }
    if entry.kind == Kind::Checkout {
        return Some("A checkout moves no branch".into());
    }
    let here = s.head_branch().map(|b| b.display().into_owned());
    match (&entry.desk, here) {
        (Some(on), Some(here)) if *on != here => Some(format!("Made on {on}")),
        (Some(on), None) => Some(format!("Made on {on}")),
        _ => None,
    }
}

/// Puts the branch back where it was before the selected entry, through the
/// shared verb, which asks first.
pub fn restore(s: &mut State) {
    let refused = match s.operations.selected() {
        Some((_, entry)) => no_restore(s, entry),
        None => Some("No operation selected".into()),
    };
    match refused {
        Some(why) => s.say_plain(&why),
        None => crate::notice::run(s, "reflog.recover"),
    }
}

/// `HH:MM` today, `Dec 18` before, `—` when the reader had no date.
fn op_time(at: Option<i64>, now: i64) -> String {
    at.map_or_else(
        || "—".into(),
        |at| time::clock_or_date(at, now, clock::local_offset(at)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(commit: &str, message: &str) -> ReflogEntry {
        ReflogEntry {
            commit: commit.into(),
            selector: "HEAD@{0}".into(),
            message: message.into(),
            time: None,
        }
    }

    #[test]
    fn refilter_keeps_what_the_filter_and_search_leave() {
        let mut model = Model {
            log: Log::new(
                &[
                    entry("aaa1111", "commit: tidy the parser"),
                    entry("bbb2222", "checkout: moving from main to topic"),
                    entry("ccc3333", "commit: add a test"),
                ],
                None,
            ),
            ..Model::default()
        };
        model.refilter();
        assert_eq!(model.visible, [0, 1, 2]);

        model.filter = Filter::ALL
            .iter()
            .position(|f| *f == Filter::Commits)
            .unwrap();
        model.refilter();
        assert_eq!(model.visible, [0, 2]);

        model.query = TextEdit::new("parser");
        let before = model.version;
        model.refilter();
        assert_eq!(model.visible, [0]);
        assert!(model.version > before);
    }
}
