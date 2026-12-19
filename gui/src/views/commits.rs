use super::ref_list::RefListUi;
use super::{vertical_scrollbar, DeferredScrollbar};
use crate::chrome;
use crate::graph;
use gitten_app::panes::commits::Commits as Model;
use gitten_core::host::Host;
use gitten_core::theme;
use gitten_core::view::Viewport;
use gitten_core::{assign_lanes, initials, Commit};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;

/// The commit column between the sha and the graph, resolved once at load: two
/// letters. Not the colour: that follows the live theme like everything else
/// on the row.
struct Who {
    initials: SharedString,
}

/// The window's per-load drawing cache. The commits, the search index, the
/// filter, the visible table, the cursor, the range, the marks and the arm
/// live in the shared model; this holds only what the window derived for its
/// own paint — the graph plan and the author initials — and the harness keeps
/// it aligned with the model's source rows.
struct Data {
    draws: Vec<graph::Draw>,
    /// The sha column's width, in *characters*: the longest `%h` this
    /// repository actually produced plus one of air. Twelve was the constant —
    /// `%h` is seven in a young repository and eleven in git/git — but the
    /// air a constant carries is dead space everywhere else: four blank
    /// characters between every hash and its initials here, for a repo nobody
    /// was looking at. Still fixed within a load, unlike the graph: the eye
    /// scans it vertically, so it has to *be* a column.
    sha_chars: usize,
    /// The two-letter author initials per commit, solved once at load — see
    /// [`Who`]. The colour beside them reads the theme per frame on purpose.
    who: Vec<Who>,
}

/// Repository data with every view-independent graph derivation and the
/// shared model's folded search index already completed. Pane refresh builds
/// this on the background executor; applying it only restores semantic
/// viewport anchors and swaps one `Rc`.
pub(crate) struct Prepared {
    model: gitten_app::panes::commits::Prepared,
    data: Data,
    load: String,
}

/// The commit list in the window.
pub struct Commits {
    model: Model,
    data: Rc<Data>,
    list: RefListUi,
    /// Instrumentation the view owns and anyone may read. The view does not
    /// know the stats overlay exists.
    pub rendered: Rc<Cell<usize>>,
    /// First visible row, for the session — see the note in the diff view.
    pub top: Rc<Cell<usize>>,
    pub load: String,
    /// The age column, one string per commit, re-derived from the loaded
    /// commits at load and whenever the re-band timer sees a band move — see
    /// [`REBAND`]. Behind the same kind of `Rc` as `data`, so a re-band swaps
    /// one refcount instead of mutating what a frame reads.
    ages: Rc<Vec<SharedString>>,
    /// The clock the ages in [`Commits::ages`] were banded against, in Unix
    /// seconds. The timer compares each visible stamp's band against this
    /// one — the coarsest boundary, integer arithmetic, no strings.
    banded_at: i64,
    /// Whether the re-band timer is already running. Spawned once, from the
    /// first render; it dies with the view.
    clock_armed: bool,
    /// Whether this pane holds the keyboard, as the shell last told it. A
    /// row's bar is accent only when its pane is focused, and the view cannot
    /// ask the shell during render — so the shell writes it here when focus
    /// moves, and render reads a flag.
    focused: bool,
}

impl Commits {
    /// Told by the shell whenever the keyboard moves — never decided here.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// Whether this pane holds the keyboard. The rows read it for the bar.
    #[allow(dead_code)]
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// The viewport model with everything live folded in: the list's length,
    /// the height last measured, and `[view] scrolloff` as the file has it
    /// *now* — see the diff view's `live_view`.
    fn live_view(&self, host: &Host) -> Viewport {
        let mut v = self.model.view;
        v.set_len(self.model.visible_len());
        v.set_height(self.rendered.get());
        v.set_scrolloff(host.view.scrolloff);
        v
    }

    /// Puts a saved row back at the top of the viewport. Clamped — see the
    /// diff view's note: the model is filled in first, because a restore lands
    /// on a view that has never been laid out and must not clamp a saved row
    /// against a list it believes is empty.
    ///
    /// Strict, like the diff view's: the non-strict strategy skips a row that
    /// is already inside the initial viewport, which is exactly where a saved
    /// row near the top of the graph lands — GPUI would stay at row zero while
    /// everything else claims the restore worked.
    pub fn scroll_to(&mut self, row: usize, host: &Host) {
        if self.model.visible_len() == 0 {
            return;
        }
        let row = row.min(self.model.visible_len() - 1);
        let mut v = self.live_view(host);
        v.scroll_to(row);
        self.model.view = v;
        self.defer_show();
    }

    /// Every commit loaded — the filter narrows what is *shown*, never what
    /// the repository holds. What the stats overlay calls total.
    pub fn total(&self) -> usize {
        self.model.total()
    }

    /// Rows the list draws right now: [`Commits::total`] until a query
    /// narrows it, and what every viewport number addresses.
    ///
    /// Read by tests and, one day, by a second client's status line; nothing
    /// in this window needs it yet.
    #[allow(dead_code)]
    pub fn rows(&self) -> usize {
        self.model.visible_len()
    }

    /// The commit under the keyboard, for whatever opens a diff from it.
    ///
    /// Through the indirection and not `data.commits[cursor]`: the cursor is
    /// a row of the *visible* list, and under a query those are not the same
    /// vector position. Everything that acts on "this commit" — open-diff,
    /// copy — reads through here, which is why filtering cannot desync them.
    pub fn current(&self) -> Option<&Commit> {
        self.model.current()
    }

    /// The whole loaded window, newest first, and the source index of the
    /// cursor — what a history rewrite composes its plan over. `None` under
    /// a query or past the list's end: a filtered list is not a straight
    /// window, and a plan built from one would not cover what the rebase
    /// touches.
    pub(crate) fn history_window(&self) -> Option<(&[Commit], usize)> {
        self.model.history_window()
    }

    /// The commit at a *visible* row — the History timeline's read. Through
    /// the indirection like [`Commits::current`], so a filter cannot make the
    /// timeline name a different commit than the keyboard is on.
    pub(crate) fn commit_at(&self, row: usize) -> Option<&Commit> {
        self.model.at(row)
    }

    /// The relative age at a visible row, derived at load and re-banded by
    /// the clock — the timeline's dim half, read by the same row index.
    pub(crate) fn age_at(&self, row: usize) -> Option<&SharedString> {
        let source = *self.model.visible().get(row)?;
        self.ages.get(source)
    }

    /// The graph plan at a *visible* row — the History timeline's read, through
    /// the indirection like [`Commits::commit_at`], so a filtered list draws the
    /// topology of the commits it is actually showing.
    pub(crate) fn draw_at(&self, row: usize) -> Option<&graph::Draw> {
        let source = *self.model.visible().get(row)?;
        self.data.draws.get(source)
    }

    /// The visible cursor row — what the History timeline tints as selected.
    pub(crate) fn cursor(&self) -> usize {
        self.model.cursor()
    }

    /// The live query, for pre-filling an edit of it. Empty means none.
    pub fn query(&self) -> Option<&str> {
        self.model.query()
    }

    /// What the pane's label appends while filtered: shown over loaded,
    /// `"12/4173"`. `None` unfiltered — the label then stays exactly what
    /// acquisition named it. Test-only: the workspace reads the files pane's
    /// note; the old stack's headers were the last production reader.
    #[cfg(any(test, feature = "verify"))]
    pub fn filter_note(&self) -> Option<String> {
        self.model.filter_note()
    }

    /// Meets the list where it actually is: a scrollbar drag moves the offset
    /// without touching the selection, and the next key acts from the offset
    /// now on screen. [`RefListUi::synced`] separates "the list moved under us"
    /// from "we moved the list" — see the diff view's `reconcile`.
    pub fn reconcile(&mut self, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        if self
            .list
            .scroll
            .0
            .borrow()
            .deferred_scroll_to_item
            .is_some()
        {
            return;
        }
        let shown_y = f32::from(self.list.scroll.0.borrow().base_handle.offset().y);
        if (shown_y - self.list.synced.get()).abs() < 0.5 {
            return;
        }
        self.list.synced.set(shown_y);
        let shown = (-shown_y / graph::ROW_H).round().max(0.0) as usize;
        let mut v = self.live_view(host);
        if v.top() == shown {
            return;
        }
        v.pan_to(shown);
        self.model.view = v;
    }

    /// Runs one of the `view.*` commands. The same names the terminal
    /// dispatches, onto the same [`Viewport`] arithmetic — a key scrolls every
    /// list this app has, which is what makes them bindable in `GLOBAL`.
    ///
    /// False is "not one of mine", and the caller says so: an unknown command
    /// that resolves is worth naming rather than swallowing.
    pub fn run_view(&mut self, command: &str, host: &Host) -> bool {
        self.reconcile(host);
        if matches!(command, "view.left" | "view.right") {
            return true;
        }
        self.model.view = self.live_view(host);
        match command {
            "view.down" => self.model.down(),
            "view.up" => self.model.up(),
            "view.page-down" => self.model.page(1),
            "view.page-up" => self.model.page(-1),
            "view.scroll-down" => self.model.scroll_y(host.view.rows as isize),
            "view.scroll-up" => self.model.scroll_y(-(host.view.rows as isize)),
            "view.top" => self.model.to_top(),
            "view.bottom" => self.model.to_bottom(),
            // No sideways half: see `pan_pixels`. Answered without moving
            // anything, so an armed reset stands.
            _ => return false,
        }
        self.show();
        true
    }

    /// Where a click lands the keyboard: onto the row the mouse hit, with
    /// exactly the side effects a key move has — see [`Self::run_view`]. The
    /// row clamps like [`Viewport::go_to`] does; this list has no headings.
    pub fn select_row(&mut self, index: usize, host: &Host) {
        self.reconcile(host);
        self.model.view = self.live_view(host);
        self.model.go_to(index);
        self.show();
    }

    /// Puts the model's top row at the top of the viewport, exactly. If the
    /// list still has a deferred position, its geometry is not current yet;
    /// replace that target instead of clamping against stale bounds.
    fn show(&self) {
        self.list.show(&self.model.view);
        self.top.set(self.model.view.top());
    }

    fn defer_show(&self) {
        self.list.defer_show(&self.model.view);
        self.top.set(self.model.view.top());
    }

    /// What `copy.selection` copies here: the dragged range or, until this view
    /// grows a drag of its own, the commit the keyboard is on — sha and subject,
    /// the two fields that name the commit to git and to a person. Through the
    /// indirection, like [`Commits::current`].
    pub fn cursor_text(&self) -> String {
        self.model.copy_text()
    }

    /// Whether this view took part in `select.all` / `select.none`. It did not:
    /// there is no selection model over a commit graph yet, and a command that
    /// does nothing here is said, not swallowed.
    pub fn select_all(&mut self) -> bool {
        false
    }

    pub fn select_none(&mut self) -> bool {
        false
    }

    /// Arms — or spends — the history question aimed at `sha` by `command`.
    /// The model keys the slot on `(command, sha)`: a soft reset and a hard
    /// reset are different questions even on the same commit.
    pub(crate) fn confirm_or_arm_reset(&mut self, command: &str, sha: &str) -> bool {
        self.model.confirm_or_arm(command, sha)
    }

    /// The same dance for the history rewrites — squash-up, fixup-up,
    /// drop-commit — over the one arm slot the model holds. Arming anything
    /// else moves the question rather than queueing a second one.
    pub(crate) fn confirm_or_arm_rewrite(&mut self, command: &str, sha: &str) -> bool {
        self.model.confirm_or_arm(command, sha)
    }

    pub(crate) fn confirm_or_arm_commit(&mut self, command: &str, sha: &str) -> bool {
        self.model.confirm_or_arm(command, sha)
    }

    /// Whether a history question is waiting for its second press — the
    /// render's tint of the row the question is about, and the shell's signal
    /// that the question's mode is live.
    pub fn armed(&self) -> bool {
        self.model.armed()
    }

    /// Drops the question — what `esc` and every disarm path reach. Idempotent.
    pub fn disarm(&mut self) {
        self.model.disarm();
    }

    pub(crate) fn armed_sha(&self) -> Option<String> {
        self.model.armed_sha()
    }

    pub(crate) fn armed_is(&self, command: &str, sha: &str) -> bool {
        self.model.armed_is(command, sha)
    }

    // ----------------------------------------------------------------- search

    /// Sets the filter — once per keystroke, and never anywhere else. The
    /// visible-index vec is rebuilt here and read everywhere else.
    ///
    /// The keyboard stays on the same commit it was on: anchored by sha into
    /// the next result set wherever that commit survives the narrower query,
    /// clamped to a neighbouring row when it does not. An empty query (a
    /// trimmed-empty one too) is no query: identity indices, so clearing
    /// restores exactly what was on screen before.
    ///
    /// A strict deferred scroll parks the viewport the way every other jump
    /// does — the list's geometry still describes the previous length until
    /// the next prepaint, and writing an offset against it would clamp in the
    /// wrong place.
    pub fn apply_query(&mut self, query: &str) {
        if !self.model.apply_query(query) {
            return;
        }
        if self.model.visible_len() == 0 {
            // Nothing survives the query; park nothing and leave no stale
            // offset for a later keystroke to reconcile against.
            self.list.reset();
            self.top.set(0);
        } else {
            self.defer_show();
        }
    }
}

/// One row's reach, roughly: the graph gutter plus the subject. An estimate,
/// because this number only decides which single row `uniform_list` measures
/// to learn the true scrollable width — see the note in `Data`.
///
/// Characters, never `.len()`: a byte-lengthed CJK subject counted itself
/// three times too wide and could dethrone a genuinely wider ASCII row,
/// leaving that row clipped past the last reachable column forever.
///
impl Commits {
    pub fn new(commits: Vec<Commit>, host: Rc<Host>) -> Self {
        let Prepared { model, data, load } = prepare(commits, &host);
        let model = Model::from_prepared(model);
        let banded_at = unix_now();
        let ages = Rc::new(
            model
                .commits()
                .iter()
                .map(|c| rel_time(c.timestamp, banded_at).into())
                .collect(),
        );
        let list = RefListUi::new();
        let rendered = list.rendered.clone();
        Self {
            model,
            data: Rc::new(data),
            list,
            rendered,
            top: Rc::new(Cell::new(0)),
            load,
            ages,
            banded_at,
            clock_armed: false,
            focused: false,
        }
    }

    pub(crate) fn replace_prepared(&mut self, prepared: Prepared, host: &Host) {
        self.reconcile(host);
        let Prepared { model, data, load } = prepared;
        self.model.replace_prepared(model);
        self.data = Rc::new(data);
        self.load = load;
        // A refresh is a fresh load: the ages re-band against the clock it
        // read, the same rule the first load followed.
        self.banded_at = unix_now();
        self.ages = Rc::new(
            self.model
                .commits()
                .iter()
                .map(|c| rel_time(c.timestamp, self.banded_at).into())
                .collect(),
        );
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        if len == 0 {
            self.list.reset();
            self.top.set(0);
        } else {
            self.defer_show();
        }
    }

    /// Puts the keyboard on a row, as a restore does: the row at the top of the
    /// viewport when you left it, which is where the cursor belongs too.
    pub fn go_to(&mut self, row: usize, host: &Host) {
        let mut v = self.live_view(host);
        v.go_to(row);
        self.model.view = v;
    }
}

/// The host rides along for the day a load-time derivation reads the font or
/// the theme again; nothing does today, since the widest-row measurement
/// went with the sideways scroll.
pub(crate) fn prepare(commits: Vec<Commit>, _host: &Host) -> Prepared {
    // Folds the three-field search index once, beside the rest of the load; it
    // runs on the background thread during a refresh, never per frame.
    prepare_loaded(gitten_app::panes::commits::prepare(commits))
}

/// [`prepare`] over the shared model's already-prepared load — what a refresh
/// receives from `gitten_app::refresh`, so the search index is folded once.
pub(crate) fn prepare_loaded(model: gitten_app::panes::commits::Prepared) -> Prepared {
    let commits = model.commits();
    let t = std::time::Instant::now();
    let rows = assign_lanes(commits);
    let t_lanes = t.elapsed();

    let t = std::time::Instant::now();
    let draws = graph::row_draws(commits, &rows);
    let lanes = graph::lane_count(&rows);
    let t_draws = t.elapsed();

    let load = format!(
        "{} commits · {} lanes · lanes {:.0?} draws {:.0?}",
        commits.len(),
        lanes,
        t_lanes,
        t_draws
    );
    if crate::stats::enabled() {
        eprintln!("{load}");
    }

    // The sha column hugs what this history produces — see [`Data::sha_chars`]
    // — and characters, never bytes: the width is paid in cells of `char_width`.
    let sha_chars = commits
        .iter()
        .map(|c| c.short.chars().count())
        .max()
        .unwrap_or(0)
        + 1;

    let data = Data {
        who: commits
            .iter()
            .map(|c| Who {
                initials: initials(&c.author).into(),
            })
            .collect(),
        sha_chars,
        draws,
    };
    Prepared { model, data, load }
}

impl Render for Commits {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // No visible rows is a sentence, not a blank: with a standing query
        // the query itself is what makes the state legible — the header's
        // `0/4173` says how many survived, this says why nothing is drawn —
        // and without one it is simply a repository with no commits. Either
        // way [`chrome::empty_line`], like every other quiet pane.
        if self.model.visible_len() == 0 {
            let text = match self.model.query() {
                Some(q) => SharedString::from(format!("no commits match \"{q}\"")),
                None => SharedString::from("no commits"),
            };
            return chrome::empty_line(&crate::config::host(cx), text);
        }
        self.list.apply_pending(&mut self.model.view);
        // The re-band timer is armed on the first render, when the view is an
        // entity with a context to spawn from — never at construction.
        self.arm_clock(cx);
        let data = self.data.clone();
        let ages = self.ages.clone();
        // Read per batch, not captured at construction — see the note in the
        // diff view: this is what makes a saved config apply on the next frame.
        //
        // The list's length is the *visible* length, and every row goes through
        // the indirection before it touches a commit: under a query, row
        // numbers are positions in `visible`, not in `commits`.
        let commits = self.model.commits_snapshot();
        let visible = self.model.visible_snapshot();
        let rendered = self.rendered.clone();
        let top = self.top.clone();
        let list = self.list.clone();
        // The row an armed reset is waiting on, found once per frame — the
        // same tint a discard and a drop wear.
        let armed = self.model.armed_position();
        let focused = self.focused;
        let cursor = self.model.cursor();
        // A click on a row is the keyboard coming back — see [`Self::select_row`].
        // Built as a plain handle, not `cx.listener`: the rows are drawn in the
        // list's closure over `&mut App`, where no listener can be minted.
        let this = cx.entity().downgrade();
        let uniform = uniform_list("commits", visible.len(), move |range, _, cx| {
            rendered.set(range.len());
            top.set(range.start);
            list.accept_scroll(cx);
            let host = crate::config::host(cx);
            range
                .map(|i| {
                    // `visible` is ascending into the full vec, so the arrays
                    // derived at load index directly by it.
                    let source = visible[i];
                    let this = this.clone();
                    let look = RowLook {
                        current: i == cursor,
                        focused,
                        armed: Some(i) == armed,
                    };
                    row(source, &commits, &data, &ages, &host, look)
                        .id(("row", i))
                        // Hover says clickable — but the selection tint outranks it,
                        // so the cursor row keeps its own background. `hover` needs
                        // identity, so it rides this id (plan 045); `chrome::list_row`
                        // has none.
                        .cursor_pointer()
                        .when(i != cursor, |r| {
                            r.hover(|s| s.bg(rgb(host.theme.chrome.fg).alpha(0.03)))
                        })
                        .on_mouse_down(MouseButton::Right, {
                            let this = this.clone();
                            move |_: &MouseDownEvent, _, cx| {
                                let Some(this) = this.upgrade() else { return };
                                let host = crate::config::host(cx);
                                this.update(cx, |v, cx| {
                                    v.select_row(i, &host);
                                    cx.notify();
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
                            let Some(this) = this.upgrade() else { return };
                            let host = crate::config::host(cx);
                            this.update(cx, |v, cx| {
                                v.select_row(i, &host);
                                cx.notify();
                            });
                        })
                        .into_any_element()
                })
                .collect()
        })
        // Rows are exactly the viewport's width — no `Unconstrained` sizing
        // and no widest-row measurement. The column is a list, not a diff: a
        // subject that does not fit ends in an ellipsis, and the clock at the
        // right edge is always on screen. No padding on the list either:
        // `ROW_PAD` is the row's own, so the cursor bar sits on the region's
        // edge.
        .track_scroll(&self.list.scroll)
        .size_full();

        // The scrollbar overlays the list, so the container must be positioned.
        // `[view] scrollbar` is read per frame like every other setting: the
        // terminal draws its own bar from the same flag, and a knob that means
        // two things in two clients is a knob nobody trusts.
        let bars = crate::config::host(cx).view.scrollbar;
        div()
            .relative()
            .size_full()
            .child(uniform)
            .when(bars, |d| {
                d.child(vertical_scrollbar(&DeferredScrollbar::new(
                    &self.list.scroll,
                    &self.list.pending_scroll,
                )))
            })
            .into_any_element()
    }
}

/// Compact relative age, the way a list glances at it: `now`, `5m`, `3h`,
/// `2d`, `4w`, `6mo`, `1y`.
///
/// Pure on purpose: the caller owns what "now" is, and here that caller is
/// the load path and the re-band timer, each of which reads the clock once
/// per pass — a read per row would disagree with itself down the list. A
/// timestamp in the future still reads as `now`: a committer's clock running
/// ahead of ours must not print a minus sign into a column meant to be
/// glanced at. The bands are what the eye already groups — minutes until
/// they stop mattering, hours until a day starts it, days until a week
/// does, then thirty to the month and three hundred sixty-five to the
/// year, each folded with integer division because rough is the point:
/// the alternative is a calendar.
fn rel_time(timestamp: i64, now: i64) -> String {
    let (n, unit) = band(now - timestamp);
    if unit == "now" {
        return "now".to_string();
    }
    format!("{n}{unit}")
}

/// Which band an age falls in — the number the eye reads plus its unit, one
/// pair per band of [`rel_time`]'s vocabulary. The one home for the
/// boundaries, so the strings the rows draw and the comparison the re-band
/// timer makes cannot drift into two different ideas of "the same band":
/// the timer compares this, integer against integer, and never the strings
/// themselves.
///
/// Pure like [`rel_time`], and future timestamps read as `now` here too —
/// a negative age is still under the minute band.
fn band(age_secs: i64) -> (i64, &'static str) {
    if age_secs < 60 {
        return (0, "now");
    }
    let mins = age_secs / 60;
    if mins < 60 {
        return (mins, "m");
    }
    let hours = mins / 60;
    if hours < 24 {
        return (hours, "h");
    }
    let days = hours / 24;
    if days < 7 {
        return (days, "d");
    }
    if days < 30 {
        return (days / 7, "w");
    }
    if days < 365 {
        return (days / 30, "mo");
    }
    (days / 365, "y")
}

/// How often the commits view re-bands its age column: thirty seconds,
/// because a column that reads `5m` and `3h` cannot mean anything a
/// half-minute sharper, and a timer that woke per row of vocabulary would
/// spend frames on pixels that did not ask.
const REBAND: std::time::Duration = std::time::Duration::from_secs(30);

/// The clock the ages are banded against right now, in Unix seconds.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Commits {
    /// Starts [`REBAND`]'s interval, once per view, from the first render —
    /// the view is only an entity with a context to spawn from there. The
    /// loop dies with the view: `update` fails and the future ends.
    fn arm_clock(&mut self, cx: &mut Context<Self>) {
        if self.clock_armed {
            return;
        }
        self.clock_armed = true;
        cx.spawn(async move |view, cx| loop {
            cx.background_executor().timer(REBAND).await;
            let live = view.update(cx, |view, cx| view.reband(cx));
            if live.is_err() {
                break;
            }
        })
        .detach();
    }

    /// Re-bands the age column when time has actually moved a row across a
    /// band boundary, and not otherwise. The check is [`band`] — the
    /// coarsest boundary, integer arithmetic over the *visible* rows —
    /// never per-row strings, and never any frame work: the clock is read
    /// once per wake, and only a moved band reformats the column and
    /// notifies.
    fn reband(&mut self, cx: &mut Context<Self>) {
        let now = unix_now();
        let moved = self.model.visible().iter().any(|&i| {
            let ts = self.model.commits()[i].timestamp;
            band(now - ts) != band(self.banded_at - ts)
        });
        if !moved {
            return;
        }
        self.ages = Rc::new(
            self.model
                .commits()
                .iter()
                .map(|c| rel_time(c.timestamp, now).into())
                .collect(),
        );
        self.banded_at = now;
        cx.notify();
    }
}

/// Two letters of initials beside the sha — see [`Who`].
const WHO_CHARS: f32 = 3.0;

/// The clock column, in *characters*: four covers the whole vocabulary —
/// thirteen months still labels itself at most `12mo` — and right-alignment
/// within it keeps a column of ages running straight down the screen instead
/// of trailing their subjects' ragged ends. Fixed like the sha, for the same
/// reason.
const TIME_CHARS: f32 = 4.0;

/// The mock's order — graph, sha, subject, clock — with lazygit's spacing kept
/// where it earned its place: the subject follows its own row's graph
/// immediately, so a commit on the trunk reads from the left instead of
/// starting behind the widest merge in the repository.
///
/// On [`chrome::list_row`]'s furniture, so the cursor bar sits left of the
/// graph like every other list's. The subject is the one thing that gives:
/// `min_w_0` and `truncate` end it in an ellipsis, so the clock — a fixed
/// four-character cell, right-aligned inside it and pushed to the row's
/// edge by `ml_auto` — is always on screen and the ages sit in one vertical
/// line no matter where their subjects stop.
///
/// `current` is the keyboard's row and `focused` picks its bar's ink.
/// `armed` tints the sha, subject and clock toward `chrome.error`, so the
/// commit a second press would reset to is named by its own colour and not
/// only by the band above it.
/// The three per-row states a paint decides — the cursor, the pane's focus
/// and the standing history arm.
#[derive(Clone, Copy)]
struct RowLook {
    current: bool,
    focused: bool,
    armed: bool,
}

fn row(
    i: usize,
    commits: &[Commit],
    data: &Data,
    ages: &[SharedString],
    host: &Rc<Host>,
    look: RowLook,
) -> Div {
    let RowLook {
        current,
        focused,
        armed,
    } = look;
    // Every per-commit answer indexes straight into what load derived — see
    // `visible`'s comment: no lookup, no hashing, one array read each.
    let c = &commits[i];
    let time = &ages[i];
    let who = &data.who[i];
    let d = &data.draws[i];
    let ch = host.font.char_width();
    chrome::list_row(host, current, focused, graph::ROW_H)
        .child(graph::row_canvas(d.clone(), host.clone()))
        .child(
            div()
                .flex_none()
                .w(px(data.sha_chars as f32 * ch))
                // The error colour is already this palette's "this row ends
                // work" foreground — conflicts and armed destructions draw
                // with it — so the tint spends nothing new.
                .text_color(rgb(match armed {
                    true => host.theme.chrome.error,
                    // The sha is read on the row it ends; raw dim fails on a
                    // selected row, so it resolves against the row's bg.
                    false => host.theme.dim_on(if current {
                        theme::Surface::Cursor
                    } else {
                        theme::Surface::Context
                    }),
                }))
                .child(c.short.clone()),
        )
        .child(
            div()
                .flex_none()
                .w(px(WHO_CHARS * ch))
                // The colour resolves here, not at construction, so it reads
                // the live theme like the dim sha and the character width
                // beside it. Deliberate cost: one byte-fold hash of the author
                // name per visible row per frame. A memo HashMap arrives only
                // if profiling ever demands one.
                .text_color(rgb(host.theme.author(&c.author)))
                .child(who.initials.clone()),
        )
        .child(
            div()
                .min_w_0()
                .flex_shrink(1.0)
                .truncate()
                // Unarmed keeps the inherited ink; only the question
                // repaints the row.
                .when(armed, |d| d.text_color(rgb(host.theme.chrome.error)))
                .child(c.subject.clone()),
        )
        .child(
            div()
                .flex_none()
                .ml_auto()
                // A character of air before the cell is the floor under the
                // auto margin — what a squeezed subject still leaves. The
                // right reserve is the scrollbar's track, which overlays
                // this edge.
                .pl(px(ch))
                .pr(px(super::SCROLLBAR_TRACK_W))
                .w(px((TIME_CHARS + 1.0) * ch))
                .flex()
                .justify_end()
                // Faint rather than dim, and below it in the palette on
                // purpose: furniture looked up once per glance and not text
                // to be read — the same floor reasoning that lets the diff's
                // gutter recede. The furniture *floor* still applies, though,
                // so it resolves through `quiet_on` rather than reading raw.
                // Armed reaches here too, so the whole row asks together.
                .text_color(rgb(match armed {
                    true => host.theme.chrome.error,
                    false => host.theme.quiet_on(host.theme.chrome.bg),
                }))
                .child(time.clone()),
        )
}

#[cfg(test)]
mod tests {
    // By name, not a glob: `use gpui::*` in the parent shadows `#[test]` with
    // GPUI's own attribute macro and every test in here fails to expand.
    use super::Commits;
    use super::{band, rel_time};
    use gitten_core::host::Host;
    use gitten_core::Commit;
    use std::rc::Rc;

    /// One commit with everything the view needs, and nothing it reads.
    fn commit(n: usize) -> Commit {
        Commit {
            sha: format!("{n:040x}"),
            short: format!("abc00{n}"),
            parents: Box::new([]),
            author: "someone".into(),
            timestamp: 1_700_000_000 + n as i64,
            subject: format!("the {n}th change"),
        }
    }

    fn commits(n: usize) -> Vec<Commit> {
        (0..n).map(commit).collect()
    }

    fn with_height(c: &mut Commits, n: usize) {
        c.rendered.set(n);
        let mut v = c.model.view;
        v.set_len(c.model.visible_len());
        v.set_height(n);
        c.model.view = v;
    }

    #[test]
    fn sideways_commands_are_answered_without_doing_anything() {
        // A commit graph has nothing off the left edge to reach; `h` and `l`
        // are still answered — a command that resolves must not read as one
        // that failed.
        let mut c = Commits::new(commits(10), Rc::new(Host::new()));
        with_height(&mut c, 5);
        assert!(c.run_view("view.left", &Host::new()));
        assert!(c.run_view("view.right", &Host::new()));
    }

    #[test]
    fn copy_falls_back_to_the_row_the_keyboard_is_on() {
        let mut c = Commits::new(commits(30), Rc::new(Host::new()));
        with_height(&mut c, 20);
        c.run_view("view.down", &Host::new());
        c.run_view("view.down", &Host::new());
        let text = c.cursor_text();
        assert!(
            text.contains("abc002") && text.contains("the 2th change"),
            "{text:?}"
        );
        // And what it copies is what `select.all` would have to work from,
        // which here is nothing: no selection model over a graph yet.
        assert!(!c.select_all());
        assert!(!c.select_none());
    }

    #[test]
    fn a_fresh_viewport_restores_a_saved_row_without_preseeding() {
        // The startup path on this screen too: a view constructed, a saved row
        // handed over, nothing measured yet.
        let mut host = Host::new();
        host.view.scrolloff = 5;
        let host = Rc::new(host);
        let mut c = Commits::new(commits(100), host.clone());
        assert_eq!(c.model.view.len(), 100);

        c.scroll_to(40, &host);
        c.go_to(40, &host);
        let v = c.model.view;
        assert_eq!(v.cursor(), 40, "the keyboard came back where it left off");
        assert_eq!(v.top(), 40);
        assert_eq!(v.len(), 100);
        // First real height settles with the file's margin above the cursor,
        // not the built-in's.
        let mut v = c.model.view;
        v.set_height(30);
        assert_eq!((v.cursor(), v.top()), (40, 35));
    }

    #[test]
    fn a_restore_this_view_accepted_is_not_reconciled_as_a_drag() {
        // `accept_deferred_scroll` and what it means are `views::tests`'; what
        // is this view's is that its own `synced` is the one the acceptance
        // writes, so the next `reconcile` sees the list where the restore left
        // it. Missing that, the key below lands on the scrolloff margin instead
        // of one row down, because row 40 reads as a thumb drag.
        let host = Rc::new(Host::new());
        let mut c = Commits::new(commits(100), host.clone());
        c.scroll_to(40, &host);
        c.go_to(40, &host);
        {
            let mut state = c.list.scroll.0.borrow_mut();
            state.deferred_scroll_to_item = None;
            state
                .base_handle
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(-40.0 * 22.0)));
        }
        crate::views::accept_deferred_scroll(
            &c.list.scroll,
            &c.list.pending_scroll,
            &c.list.synced,
        )
        .expect("prepaint's offset was not accepted");
        assert_eq!(
            c.list.synced.get(),
            -40.0 * 22.0,
            "this view's own sync marker"
        );

        c.rendered.set(20);
        assert!(c.run_view("view.down", &host));
        assert_eq!(c.model.view.cursor(), 41);
    }

    #[test]
    fn key_navigation_uses_the_live_scrolloff() {
        let build = |scrolloff: usize| -> (Commits, Rc<Host>) {
            let mut h = Host::new();
            h.view.scrolloff = scrolloff;
            let host = Rc::new(h);
            let mut c = Commits::new(commits(100), host.clone());
            with_height(&mut c, 20);
            (c, host)
        };
        let (mut tight, tight_host) = build(3);
        let (mut loose, loose_host) = build(8);
        for _ in 0..16 {
            tight.run_view("view.down", &tight_host);
            loose.run_view("view.down", &loose_host);
        }
        assert_eq!(tight.model.view.cursor(), loose.model.view.cursor());
        assert_eq!(tight.top.get(), 0, "a three-row margin holds at cursor 16");
        assert!(loose.top.get() > 0, "an eight-row margin scrolled already");
    }

    #[test]
    fn a_thumb_drag_is_reconciled_before_anything_reads_the_cursor() {
        // A scrollbar drag moves the viewport and never the selection — the
        // terminal's contract — so `current` still names the commit the
        // keyboard is on while `top` caught up with what is on screen.
        let host = Rc::new(Host::new());
        let mut c = Commits::new(commits(100), host.clone());
        with_height(&mut c, 20);
        // Ten rows of drag, written straight into the handle the way a paint
        // pass writes it: −220 px at 22 px a row.
        c.list
            .scroll
            .0
            .borrow()
            .base_handle
            .set_offset(gpui::point(gpui::px(0.), gpui::px(-220.)));
        assert_eq!(c.model.view.cursor(), 0, "the stale cursor is the bug");

        c.reconcile(&host);
        let v = c.model.view;
        assert_eq!(v.top(), 10);
        assert_eq!(v.cursor(), 0, "a drag pans; it does not select");
        // And the commit under that cursor is the one open/copy now name.
        let text = c.cursor_text();
        assert!(text.contains("abc000"), "{text:?}");
        assert_eq!(c.current().map(|cm| cm.short.as_str()), Some("abc000"));

        // Meeting the list twice is not moving it twice.
        c.reconcile(&host);
        assert_eq!((c.model.view.top(), c.model.view.cursor()), (10, 0));
    }

    #[test]
    fn an_empty_list_is_a_state_the_render_reads_with_the_query_standing() {
        let host = Rc::new(Host::new());
        let mut c = Commits::new(commits(20), host.clone());
        assert!(c.rows() > 0);
        // The empty pane renders from this state — no visible rows — and the
        // sentence it draws echoes the query, so the state must still hold it.
        c.apply_query("only staged files");
        assert_eq!(c.rows(), 0);
        assert_eq!(c.query(), Some("only staged files"));
        // And the other honest blank: a repository with no commits at all.
        let none = Commits::new(Vec::new(), host);
        assert_eq!(none.rows(), 0);
        assert!(none.query().is_none());
    }

    // ----------------------------------------------------------------- clock

    /// A fixed "now", so every age under test is a function of seconds alone
    /// — the same purity [`rel_time`]'s caller hands it a timestamp for.
    const NOW: i64 = 1_700_000_000;

    #[test]
    fn rel_time_reads_now_for_the_recent_and_the_future_alike() {
        assert_eq!(rel_time(NOW, NOW), "now");
        assert_eq!(rel_time(NOW - 59, NOW), "now", "59 seconds is still now");
        assert_eq!(
            rel_time(NOW + 120, NOW),
            "now",
            "a committer's clock ahead of ours prints no minus sign"
        );
    }

    #[test]
    fn rel_time_climbs_through_minutes_hours_and_days() {
        assert_eq!(
            rel_time(NOW - 60, NOW),
            "1m",
            "the minute band opens at 60s"
        );
        assert_eq!(
            rel_time(NOW - 3_599, NOW),
            "59m",
            "the last minute before an hour"
        );
        assert_eq!(rel_time(NOW - 3_600, NOW), "1h");
        assert_eq!(rel_time(NOW - 86_400, NOW), "1d");
        assert_eq!(
            rel_time(NOW - 6 * 86_400, NOW),
            "6d",
            "the last day inside the week band"
        );
    }

    #[test]
    fn rel_time_folds_weeks_months_and_years_to_whole_numbers() {
        assert_eq!(
            rel_time(NOW - 7 * 86_400, NOW),
            "1w",
            "the week band opens at 7d"
        );
        assert_eq!(
            rel_time(NOW - 29 * 86_400, NOW),
            "4w",
            "the last week inside the month band"
        );
        assert_eq!(
            rel_time(NOW - 30 * 86_400, NOW),
            "1mo",
            "the month band opens at 30d"
        );
        assert_eq!(
            rel_time(NOW - 364 * 86_400, NOW),
            "12mo",
            "and `12mo` is four characters wide"
        );
        assert_eq!(
            rel_time(NOW - 365 * 86_400, NOW),
            "1y",
            "the year band opens at 365d"
        );
        assert_eq!(
            rel_time(NOW - 800 * 86_400, NOW),
            "2y",
            "past three hundred sixty-five days the calendar stops being consulted"
        );
    }

    #[test]
    fn an_age_crosses_a_band_when_time_passes() {
        // The re-band timer's whole decision, driven by hand: the same
        // commit seen at two instants — the pure functions, [`band`] for
        // the compare and [`rel_time`] for what the row then draws.
        let ts = NOW - 59 * 60;
        assert_eq!(rel_time(ts, NOW), "59m", "one minute short of an hour");
        assert_ne!(
            band(NOW - ts),
            band(NOW + 120 - ts),
            "two minutes later the boundary has moved"
        );
        assert_eq!(rel_time(ts, NOW + 120), "1h", "and the column re-bands");
    }

    #[test]
    fn a_click_moves_the_cursor_to_the_row_it_hit() {
        let host = Rc::new(Host::new());
        let mut c = Commits::new(commits(100), host.clone());
        with_height(&mut c, 20);

        // Deep in the history, not where the keyboard happened to be: the
        // click is a place, and the list follows the model the way a key
        // move does.
        c.select_row(42, &host);
        assert_eq!(
            c.model.view.cursor(),
            42,
            "the keyboard is on the clicked row"
        );

        // The list was written back to meet the model, so they agree.
        let v = c.model.view;
        assert!(
            v.top() <= 42 && 42 < v.top() + 20,
            "the clicked row is visible"
        );
    }
}
