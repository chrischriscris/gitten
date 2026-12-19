//! The repository's branches, as a flat list with sections — shared by every
//! client.
//!
//! Detached HEAD first as its own row, then a `LOCAL` heading with its
//! branches, then a `REMOTE` heading with the tracking copies; a group draws
//! its heading only when it has something in it. Each local row carries the
//! name bytes verbs aim at, its lossy display text, the tracking distance
//! (each non-zero side spelled once, or `gone` when an upstream exists but
//! cannot be compared), whether HEAD sits on it, its lane, its selectable
//! ordinal and whether git has it checked out in another worktree. Inks,
//! glyphs and title-strip state stay in the clients.
//!
//! The row's identity across a refresh is the [`Target`] a verb aims at —
//! raw bytes, never display text. Headings are furniture: the cursor never
//! rests on one, and a refresh or filter that strands it on a heading steps
//! off it. An armed delete is keyed on the same target and dies on every
//! refresh — a yes addressed to yesterday's ref namespace is the accident
//! the double press exists to prevent.
//!
//! A query keeps the heading of every group that still has a match, the
//! group-aware filter the shared list primitives define; detached HEAD's
//! text is searchable too, so a query naming it keeps it.

use gitten_core::list::{self, Armed};
pub use gitten_core::refs::Target;
use gitten_core::refs::{Branch, HeadState, RefName, RemoteBranch, Upstream};
use gitten_core::view::Viewport;
use std::cell::Cell;
use std::collections::HashSet;

/// Which group a row sits under — the two halves of the ref namespace a
/// panel draws.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Local,
    Remote,
}

impl Section {
    /// The heading drawn over the group, in caps. Static, so the row's frame
    /// spells nothing.
    pub fn label(self) -> &'static str {
        match self {
            Section::Local => "LOCAL",
            Section::Remote => "REMOTE",
        }
    }
}

/// One flat row of the branches pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// Detached HEAD, its own top row: the honest state, not hidden.
    Detached {
        /// `(detached at abc12345…)` — abbreviated once, at flatten.
        text: String,
        /// Where this row sits among the pane's selectable rows, from one.
        n: usize,
    },
    /// A group heading, drawn only because the group under it is non-empty.
    Heading {
        /// How many branches are in the group, spelled out once.
        count: String,
        section: Section,
    },
    Local(LocalRow),
    Remote(RemoteRow),
}

/// One local branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalRow {
    /// The addressing form, byte for byte. Never decoded in place.
    pub name: RefName,
    /// The display form, decoded lossily once at flatten.
    pub text: String,
    /// `↑2`, absent at zero and when there is no upstream.
    pub ahead: Option<String>,
    /// `↓3`, absent at zero and when there is no upstream.
    pub behind: Option<String>,
    /// True when a pair exists but cannot be compared — the state the word
    /// *gone* names, drawn faint so it never reads as "in sync".
    pub gone: bool,
    /// HEAD is attached here. Exactly one row carries this in a normal
    /// session, none while detached.
    pub current: bool,
    /// Where this branch sits among the locals, from zero.
    pub lane: usize,
    /// Where this row sits among the selectable rows, from one — the
    /// status line's ordinal without counting per frame.
    pub n: usize,
    /// True when git has this branch checked out in **another** worktree.
    pub worktree: bool,
}

/// One remote-tracking branch, as the last fetch left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteRow {
    /// The remote it came from, as named locally.
    pub remote: RefName,
    /// The branch name on that remote.
    pub branch: RefName,
    /// `origin/main` — the display form, joined once at flatten. The two
    /// halves above stay separate because the join loses information: a
    /// remote's name may contain a slash.
    pub label: String,
    /// Where this row sits among the selectable rows, from one.
    pub n: usize,
}

impl Row {
    /// Whether this row is furniture — the heading no verb can aim at and
    /// the cursor never rests on.
    pub fn is_heading(&self) -> bool {
        matches!(self, Row::Heading { .. })
    }

    /// A row's verb target, when it has one — headings do not.
    pub fn target(&self) -> Option<Target> {
        match self {
            Row::Detached { .. } => Some(Target::Detached),
            Row::Local(l) => Some(Target::Local(l.name.clone())),
            Row::Remote(r) => Some(Target::Remote {
                remote: r.remote.clone(),
                branch: r.branch.clone(),
            }),
            Row::Heading { .. } => None,
        }
    }

    /// What a query can match: a local's display name, a remote's
    /// `origin/main`, or the detached row's abbreviated state. Headings
    /// match nothing.
    pub fn search_text(&self) -> Option<&str> {
        match self {
            Row::Detached { text, .. } => Some(text),
            Row::Local(l) => Some(&l.text),
            Row::Remote(r) => Some(&r.label),
            Row::Heading { .. } => None,
        }
    }

    /// Whether this row is the one `target` names — by borrow, so the
    /// per-frame arm lookup allocates nothing.
    pub fn matches_target(&self, target: &Target) -> bool {
        match (self, target) {
            (Row::Detached { .. }, Target::Detached) => true,
            (Row::Local(l), Target::Local(name)) => l.name == *name,
            (Row::Remote(r), Target::Remote { remote, branch }) => {
                r.remote == *remote && r.branch == *branch
            }
            _ => false,
        }
    }
}

/// [`Branch`]/[`RemoteBranch`]/[`HeadState`] flattened to rows, plus the
/// header label.
pub struct Prepared {
    pub rows: Vec<Row>,
    /// The header strip: whose repository, and how much of each group there
    /// is.
    pub label: String,
}

/// Flattens the repository's refs into rows: detached HEAD first, then the
/// local group, then the remote group — each heading only when its group is
/// non-empty. Pure, and theme-free: the inks and marks are the clients'.
pub fn prepare(
    local: &[Branch],
    remotes: &[RemoteBranch],
    head: Option<&HeadState>,
    taken: &[String],
    describe: &str,
) -> Prepared {
    let mut rows: Vec<Row> = Vec::new();
    let mut n = 0;
    if let Some(HeadState::Detached { commit }) = head {
        // Eight characters is what `git log --oneline` abbreviates to and
        // what every git UI shows; the full OID stays in the model.
        n += 1;
        rows.push(Row::Detached {
            text: format!("(detached at {}…)", &commit[..commit.len().min(8)]),
            n,
        });
    }
    if !local.is_empty() {
        rows.push(Row::Heading {
            count: local.len().to_string(),
            section: Section::Local,
        });
        let taken: HashSet<&str> = taken.iter().map(|s| s.as_str()).collect();
        for (lane, b) in local.iter().enumerate() {
            n += 1;
            let (ahead, behind, gone) = b
                .upstream
                .as_ref()
                .map_or((None, None, false), upstream_counts);
            let worktree = !b.head && taken.contains(b.name.to_string_lossy().as_ref());
            rows.push(Row::Local(LocalRow {
                name: b.name.clone(),
                text: b.display().into_owned(),
                ahead,
                behind,
                gone,
                current: b.head,
                lane,
                n,
                worktree,
            }));
        }
    }
    if !remotes.is_empty() {
        rows.push(Row::Heading {
            count: remotes.len().to_string(),
            section: Section::Remote,
        });
        for r in remotes {
            n += 1;
            rows.push(Row::Remote(RemoteRow {
                remote: r.remote.clone(),
                branch: r.branch.clone(),
                label: format!(
                    "{}/{}",
                    r.remote.to_string_lossy(),
                    r.branch.to_string_lossy()
                ),
                n,
            }));
        }
    }
    Prepared {
        rows,
        label: list::label(
            describe,
            [
                format!("{} local", local.len()),
                format!("{} remote", remotes.len()),
            ],
        ),
    }
}

/// What an armed delete asks, once, on the status line — the window's exact
/// sentence, because the confirmation pattern is the window's too.
pub fn delete_question(shown: &str) -> String {
    list::question(&format!("delete branch {shown}"))
}

/// A branch's distance from its upstream, as nonzero arrows spelled once,
/// or gone when the pair exists but cannot be compared. Zeros stay silent.
fn upstream_counts(u: &Upstream) -> (Option<String>, Option<String>, bool) {
    match (u.ahead, u.behind) {
        (Some(ahead), Some(behind)) => (
            (ahead > 0).then(|| format!("↑{ahead}")),
            (behind > 0).then(|| format!("↓{behind}")),
            false,
        ),
        _ => (None, None, true),
    }
}

fn settle_shown(rows: &[Row], visible: &[usize], at: usize, dir: isize) -> usize {
    list::settle_shown(rows, visible, Row::is_heading, at, dir)
}

/// The branches pane: flattened rows, a viewport, a filter and the delete
/// waiting for its second press.
///
/// Its sections and its cursor's refusal to rest on a heading are why this is
/// a model of its own beside [`List`], not a `List` bent out of shape.
pub struct Branches {
    rows: Vec<Row>,
    query: Option<String>,
    visible: Vec<usize>,
    pub view: Viewport,
    pub armed: Armed<Target>,
    /// How many of the rows are selectable — the status line's denominator
    /// and the filter note's total.
    total: usize,
    /// A degraded read's account, parked until the wave that produced it has
    /// landed. Behind a cell because the window reads it off `&Branches`.
    warning: Cell<Option<String>>,
}

impl Branches {
    /// A pane over flattened rows — a successful read, empty included, which
    /// is a state and not a failure. The cursor opens on the first row a
    /// verb can act on.
    pub fn from_rows(rows: Vec<Row>) -> Self {
        let total = rows.iter().filter(|r| !r.is_heading()).count();
        let visible = list::identity(&rows);
        let mut view = Viewport::new();
        view.set_len(rows.len());
        if let Some(first) = rows.iter().position(|r| !r.is_heading()) {
            view.go_to(first);
        }
        Self {
            rows,
            query: None,
            visible,
            view,
            armed: Armed::new(),
            total,
            warning: Cell::new(None),
        }
    }

    /// A pane built from a repository read in one step, for tests and simple
    /// callers.
    pub fn new(
        local: &[Branch],
        remotes: &[RemoteBranch],
        head: Option<&HeadState>,
        taken: &[String],
        describe: &str,
    ) -> Self {
        Self::from_rows(prepare(local, remotes, head, taken, describe).rows)
    }

    /// Every row as loaded, unfiltered.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The shown positions as source indices, ascending.
    pub fn visible_indices(&self) -> &[usize] {
        &self.visible
    }

    /// The row at a shown position — through the visible table, so a filtered
    /// list addresses what is on screen.
    pub fn row_at(&self, shown: usize) -> Option<&Row> {
        list::shown(&self.rows, &self.visible, shown)
    }

    /// Whether there is no row at all.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many rows survive the standing filter, headings included.
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    /// How many selectable rows the loaded list holds.
    pub fn total(&self) -> usize {
        self.total
    }

    pub fn filter_note(&self) -> Option<String> {
        let shown = self
            .visible
            .iter()
            .filter(|&&d| self.rows.get(d).is_some_and(|r| !r.is_heading()))
            .count();
        list::filter_note(self.query.as_deref(), shown, self.total)
    }

    // ----------------------------------------------------------------- search

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    fn refilter(&mut self) {
        self.visible = match &self.query {
            Some(q) => list::search_rows(&self.rows, q, Row::is_heading, Row::search_text),
            None => list::identity(&self.rows),
        };
        self.view.set_len(self.visible.len());
    }

    /// Sets the filter — once per keystroke, and never anywhere else. The
    /// keyboard stays on the same branch it was on: anchored by the row's
    /// verb target into the next result set wherever that branch survives,
    /// clamped to a neighbouring row when it does not, and settled off a
    /// heading. An empty (or whitespace-only) query is no query.
    pub fn apply_query(&mut self, query: &str) {
        let next = list::normalize_query(query);
        if self.query == next {
            return;
        }
        let anchored = self.current_row().and_then(Row::target);
        self.query = next;
        self.refilter();
        self.armed.disarm();
        let cursor = anchored
            .and_then(|target| {
                self.visible
                    .iter()
                    .position(|&d| self.rows.get(d).is_some_and(|r| r.matches_target(&target)))
            })
            .unwrap_or_else(|| self.view.cursor().min(self.visible.len().saturating_sub(1)));
        let settled = settle_shown(&self.rows, &self.visible, cursor, 1);
        self.view.go_to(settled);
    }

    /// The next — or previous — matching row, wrapping over the entries of
    /// the filtered list (never a heading). With no filter standing it does
    /// nothing.
    pub fn next_match(&mut self, by: isize) {
        if self.query.is_none() || self.visible.is_empty() {
            return;
        }
        let matches: Vec<usize> = self
            .visible
            .iter()
            .copied()
            .filter(|&d| self.rows.get(d).is_some_and(|r| !r.is_heading()))
            .collect();
        if matches.is_empty() {
            return;
        }
        let at = self.view.cursor();
        let pos = matches
            .iter()
            .position(|&m| m == at)
            .or_else(|| matches.iter().position(|&m| m > at))
            .unwrap_or(0);
        let next = list::wrap_index(pos, by, matches.len());
        self.armed.disarm();
        self.view.go_to(matches[next]);
    }

    /// Takes the filter off. The one door `search.clear` opens.
    pub fn clear_search(&mut self) {
        self.apply_query("");
    }

    /// Swaps in refreshed rows, keeping the keyboard on its branch by verb
    /// target (raw bytes, never display text). A refresh disarms any delete
    /// first, and a vanished anchor settles off a heading.
    pub fn replace_rows(&mut self, rows: Vec<Row>) {
        self.armed.disarm();
        let old = self.view;
        let anchored = self
            .visible
            .get(old.cursor())
            .and_then(|&d| self.rows.get(d))
            .and_then(Row::target);
        self.rows = rows;
        self.total = self.rows.iter().filter(|r| !r.is_heading()).count();
        self.refilter();
        self.view.scroll_to(old.top());
        let cursor = anchored
            .and_then(|target| {
                self.visible
                    .iter()
                    .position(|&d| self.rows.get(d).is_some_and(|r| r.matches_target(&target)))
            })
            .unwrap_or_else(|| old.cursor().min(self.visible.len().saturating_sub(1)));
        let settled = settle_shown(&self.rows, &self.visible, cursor, 1);
        self.view.go_to(settled);
    }

    /// Swaps in a refreshed repository read.
    pub fn replace(
        &mut self,
        local: &[Branch],
        remotes: &[RemoteBranch],
        head: Option<&HeadState>,
        taken: &[String],
    ) {
        self.replace_rows(prepare(local, remotes, head, taken, "").rows);
    }

    // ------------------------------------------------------------- the viewport

    pub fn set_scrolloff(&mut self, rows: usize) {
        self.view.set_scrolloff(rows);
    }

    pub fn set_height(&mut self, height: usize) {
        self.view.set_height(height);
    }

    pub fn cursor(&self) -> usize {
        self.view.cursor()
    }

    pub fn top(&self) -> usize {
        self.view.top()
    }

    /// The row the keyboard is on, through the visible table.
    pub fn current_row(&self) -> Option<&Row> {
        self.row_at(self.view.cursor())
    }

    /// What the keyboard is on, as verbs aim at it.
    pub fn current(&self) -> Option<Target> {
        self.current_row().and_then(Row::target)
    }

    /// One move of the cursor, past whatever heading it lands on, and the arm
    /// it drops.
    pub fn move_by(&mut self, by: isize) {
        self.view.move_by(by);
        if by != 0 {
            let at = self.view.cursor();
            let settled = settle_shown(&self.rows, &self.visible, at, by.signum());
            if settled != at {
                self.view.go_to(settled);
            }
        }
        self.armed.disarm();
    }

    pub fn down(&mut self) {
        self.move_by(1);
    }

    pub fn up(&mut self) {
        self.move_by(-1);
    }

    pub fn page(&mut self, pages: isize) {
        self.view.page(pages);
        if pages != 0 {
            let at = self.view.cursor();
            let settled = settle_shown(&self.rows, &self.visible, at, pages.signum());
            if settled != at {
                self.view.go_to(settled);
            }
        }
        self.armed.disarm();
    }

    /// Scrolls the viewport without moving the cursor — the wheel. Disarms
    /// when the list actually moved.
    pub fn scroll_y(&mut self, by: isize) {
        let before = self.view.top();
        self.view.pan_by(by);
        if self.view.top() != before {
            self.armed.disarm();
        }
    }

    pub fn to_top(&mut self) {
        self.view.to_top();
        let at = self.view.cursor();
        let settled = settle_shown(&self.rows, &self.visible, at, 1);
        if settled != at {
            self.view.go_to(settled);
        }
        self.armed.disarm();
    }

    pub fn to_bottom(&mut self) {
        self.view.to_bottom();
        let at = self.view.cursor();
        let settled = settle_shown(&self.rows, &self.visible, at, -1);
        if settled != at {
            self.view.go_to(settled);
        }
        self.armed.disarm();
    }

    // ---------------------------------------------------------------- the mouse

    /// A press at a row offset inside the pane. A press on another row takes
    /// the armed question's row out from under it; a press on the same row
    /// leaves the question standing.
    pub fn press(&mut self, row: usize) {
        let Some(shown) = self.view.row_at(row) else {
            return;
        };
        let from = self.view.cursor();
        self.view.go_to(shown);
        let dir = if shown >= from { 1 } else { -1 };
        let at = self.view.cursor();
        let settled = settle_shown(&self.rows, &self.visible, at, dir);
        if settled != at {
            self.view.go_to(settled);
        }
        self.disarm_if_row_moved(settled);
    }

    /// A click at a shown position (the window's list closure has the shown
    /// index, not a row offset). Always drops the arm — every click is a
    /// movement of attention — and snaps a heading forward like a key.
    pub fn select_row(&mut self, shown: usize) {
        self.view.go_to(shown);
        let at = self.view.cursor();
        let settled = settle_shown(&self.rows, &self.visible, at, 1);
        if settled != at {
            self.view.go_to(settled);
        }
        self.armed.disarm();
    }

    fn disarm_if_row_moved(&mut self, shown: usize) {
        let at = self.row_at(shown).and_then(Row::target);
        self.armed.disarm_unless(at.as_ref());
    }

    // ------------------------------------------------------------------ the arm

    /// Arms — or confirms — a delete of this exact target. First call asks
    /// (returns false); second call on the same target spends the arm and
    /// acts (returns true); anything else re-arms and asks again.
    pub fn confirm_or_arm_delete(&mut self, target: &Target) -> bool {
        self.armed.confirm_or_arm(target.clone())
    }

    /// The same dance for `commits.rebase-onto`, over the one arm slot the
    /// pane holds: arming anything else moves the question.
    pub fn confirm_or_arm_rebase(&mut self, target: &Target) -> bool {
        self.armed.confirm_or_arm(target.clone())
    }

    /// Drops the question, whatever it was about.
    pub fn disarm(&mut self) {
        self.armed.disarm();
    }

    /// Whether a delete is waiting for its second press.
    pub fn armed_row(&self) -> Option<Target> {
        self.armed.get().cloned()
    }

    /// The shown position of the armed row, found per frame by borrow.
    pub fn armed_shown(&self) -> Option<usize> {
        self.armed.position_in(
            self.visible.iter().map(|&d| &self.rows[d]),
            |row, target| row.matches_target(target),
        )
    }

    /// The source position of the armed row, for a paint that walks rows.
    pub fn armed_source(&self) -> Option<usize> {
        self.armed
            .position_in(self.rows.iter(), |row, target| row.matches_target(target))
    }

    // ------------------------------------------------------------------ the copy

    /// What `copy.selection` copies here: the row the keyboard is on, as git
    /// would spell it — the bare refname, or the joined `remote/branch`. A
    /// heading and the detached row copy nothing, which is what makes the
    /// empty result skip the clipboard entirely.
    pub fn cursor_text(&self) -> String {
        match self.current() {
            Some(Target::Local(name)) => name.to_string_lossy().into_owned(),
            Some(Target::Remote { remote, branch }) => {
                format!("{}/{}", remote.to_string_lossy(), branch.to_string_lossy())
            }
            Some(Target::Detached) | None => String::new(),
        }
    }

    // ------------------------------------------------------------------ warning

    /// Parks a degraded read's account until the wave has landed.
    pub fn set_warning(&mut self, warning: Option<String>) {
        self.warning.set(warning);
    }

    /// The parked account, drained — every take is the status line's one
    /// chance to say it.
    pub fn take_warning(&self) -> Option<String> {
        self.warning.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha() -> String {
        "0123456789abcdef0123456789abcdef01234567".to_string()
    }

    fn local(name: &str, head: bool) -> Branch {
        Branch {
            name: RefName::from(name),
            commit: sha(),
            upstream: None,
            head,
        }
    }

    fn tracked(name: &str, head: bool, ahead: Option<u32>, behind: Option<u32>) -> Branch {
        Branch {
            upstream: Some(Upstream {
                remote: RefName::from("origin"),
                branch: RefName::from(name),
                ahead,
                behind,
            }),
            ..local(name, head)
        }
    }

    fn remote(name: &str) -> RemoteBranch {
        RemoteBranch {
            remote: RefName::from("origin"),
            branch: RefName::from(name),
            commit: sha(),
        }
    }

    fn fixture() -> (Vec<Branch>, Vec<RemoteBranch>, HeadState) {
        (
            vec![
                tracked("held", true, Some(2), Some(3)),
                Branch {
                    name: RefName::from_bytes(b"f\xe9ature"),
                    ..local("unused", false)
                },
            ],
            vec![remote("main"), remote("wip")],
            HeadState::Detached { commit: sha() },
        )
    }

    fn outline(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Detached { text, .. } => format!("[detached {text}]"),
                Row::Heading { count, section } => {
                    format!(
                        "[{}·{count}]",
                        match section {
                            Section::Local => "local",
                            Section::Remote => "remote",
                        }
                    )
                }
                Row::Local(l) => {
                    let mut s = l.text.clone();
                    if l.gone {
                        s.push_str(" (gone)");
                    } else {
                        let arrows: Vec<&str> = [l.ahead.as_deref(), l.behind.as_deref()]
                            .into_iter()
                            .flatten()
                            .collect();
                        if !arrows.is_empty() {
                            s.push(' ');
                            s.push_str(&arrows.join(" "));
                        }
                    }
                    s
                }
                Row::Remote(r) => r.label.clone(),
            })
            .collect()
    }

    #[test]
    fn prepares_sections_detached_current_remote_and_tracking_once() {
        let (locals, remotes, head) = fixture();
        let prepared = prepare(&locals, &remotes, Some(&head), &[], "fake (main)");
        assert_eq!(
            outline(&prepared.rows),
            vec![
                "[detached (detached at 01234567…)]",
                "[local·2]",
                "held ↑2 ↓3",
                "f\u{FFFD}ature",
                "[remote·2]",
                "origin/main",
                "origin/wip",
            ]
        );
        assert_eq!(prepared.label, "fake (main) · 2 local · 2 remote");

        // Display decodes lossily; addressing keeps the bytes.
        let Row::Local(f) = &prepared.rows[3] else {
            panic!("the Latin-1 local row expected");
        };
        assert_eq!(f.name.as_bytes(), b"f\xe9ature");
        assert!(f.text.contains('\u{FFFD}'));
        assert_eq!(f.lane, 1);
        assert_eq!(f.n, 3);
        let Row::Remote(wip) = &prepared.rows[6] else {
            panic!("the remote row expected");
        };
        assert_eq!(wip.remote.as_bytes(), b"origin");
        assert_eq!(wip.branch.as_bytes(), b"wip");
        assert_eq!(wip.n, 5);

        // An attached HEAD draws no detached row.
        let attached = HeadState::Branch {
            name: RefName::from("held"),
            commit: Some(sha()),
        };
        let rows = prepare(&locals, &remotes, Some(&attached), &[], "").rows;
        assert!(!rows.iter().any(|r| matches!(r, Row::Detached { .. })));
        let current = rows.iter().find_map(|r| match r {
            Row::Local(l) if l.current => Some(l.name.as_bytes()),
            _ => None,
        });
        assert_eq!(current, Some(b"held".as_slice()));
    }

    #[test]
    fn tracking_zeroes_stay_silent_gone_is_named_and_worktrees_are_marked() {
        let rows = prepare(
            &[
                tracked("synced", false, Some(0), Some(0)),
                tracked("ahead", false, Some(2), Some(0)),
                tracked("behind", true, Some(0), Some(3)),
                tracked("both", false, Some(1), Some(4)),
                tracked("old", false, None, None),
            ],
            &[],
            None,
            &["both".to_string()],
            "",
        )
        .rows;
        assert_eq!(
            outline(&rows),
            vec![
                "[local·5]",
                "synced",
                "ahead ↑2",
                "behind ↓3",
                "both ↑1 ↓4",
                "old (gone)",
            ]
        );
        let synced = rows.iter().find_map(|r| match r {
            Row::Local(l) if l.text == "synced" => Some(l),
            _ => None,
        });
        assert_eq!(
            synced.map(|l| (&l.ahead, &l.behind, l.gone)),
            Some((&None, &None, false))
        );
        let old = rows.iter().find_map(|r| match r {
            Row::Local(l) if l.text == "old" => Some(l),
            _ => None,
        });
        assert!(old.is_some_and(|l| l.gone && l.ahead.is_none() && l.behind.is_none()));

        let worktree = |name: &str| {
            rows.iter().find_map(|r| match r {
                Row::Local(l) if l.text == name => Some(l.worktree),
                _ => None,
            })
        };
        assert_eq!(
            worktree("behind"),
            Some(false),
            "HEAD's own branch is this checkout"
        );
        assert_eq!(
            worktree("both"),
            Some(true),
            "a branch checked out elsewhere is named"
        );

        let empty = prepare(&[], &[], None, &[], "gitten");
        assert_eq!(empty.label, "gitten · 0 local · 0 remote");
        assert!(empty.rows.is_empty());
    }

    #[test]
    fn targets_are_bytes_and_copy_text_spells_refnames() {
        let mut b = Branches::from_rows(
            prepare(
                &[local("main", true)],
                &[remote("main")],
                Some(&HeadState::Detached { commit: sha() }),
                &[],
                "",
            )
            .rows,
        );
        b.set_height(8);
        assert_eq!(b.current(), Some(Target::Detached));
        assert_eq!(b.cursor_text(), "");
        b.down();
        assert_eq!(b.current(), Some(Target::Local(RefName::from("main"))));
        assert_eq!(b.cursor_text(), "main");
        assert!(b.rows[0].matches_target(&Target::Detached));
        b.down();
        assert_eq!(
            b.current(),
            Some(Target::Remote {
                remote: RefName::from("origin"),
                branch: RefName::from("main"),
            })
        );
        assert_eq!(b.cursor_text(), "origin/main");

        let latin = Branches::from_rows(
            prepare(
                &[Branch {
                    name: RefName::from_bytes(b"f\xe9ature"),
                    ..local("unused", false)
                }],
                &[],
                None,
                &[],
                "",
            )
            .rows,
        );
        assert_eq!(
            latin.current(),
            Some(Target::Local(RefName::from_bytes(b"f\xe9ature")))
        );
        assert!(latin.cursor_text().contains('\u{FFFD}'));
    }

    #[test]
    fn cursor_opens_on_first_branch_and_never_rests_on_a_heading() {
        let mut b = Branches::from_rows(
            prepare(
                &[local("a", true), local("b", false)],
                &[remote("a")],
                None,
                &[],
                "",
            )
            .rows,
        );
        b.set_height(3);
        assert_eq!(b.cursor(), 1);
        assert_eq!(b.current(), Some(Target::Local(RefName::from("a"))));

        b.down();
        assert_eq!(b.cursor(), 2);
        b.down();
        assert_eq!(b.cursor(), 4, "skipped the REMOTE heading");
        b.up();
        assert_eq!(b.cursor(), 2, "skipped it upward too");
        b.to_top();
        assert_eq!(b.cursor(), 1);
        b.to_bottom();
        assert_eq!(b.cursor(), 4);
        b.page(-1);
        b.page(1);
        b.scroll_y(2);
        assert!(b.current().is_some(), "a scroll parked on a heading");

        // Remote-only opens past its heading; detached-only opens on the
        // detached row; empty has none.
        let only_remote = Branches::from_rows(prepare(&[], &[remote("a")], None, &[], "").rows);
        assert_eq!(
            only_remote.current(),
            Some(Target::Remote {
                remote: RefName::from("origin"),
                branch: RefName::from("a")
            })
        );
        let detached = HeadState::Detached { commit: sha() };
        let only_detached = Branches::from_rows(prepare(&[], &[], Some(&detached), &[], "").rows);
        assert_eq!(only_detached.current(), Some(Target::Detached));
        let empty = Branches::from_rows(Vec::new());
        assert_eq!(empty.current(), None);
        assert!(empty.is_empty());
    }

    #[test]
    fn filtering_keeps_group_headings_and_anchors_by_target() {
        let mut b = Branches::from_rows(
            prepare(
                &[local("a", true), local("b", false)],
                &[remote("a")],
                None,
                &[],
                "",
            )
            .rows,
        );
        b.set_height(3);
        let anchored = b.current().expect("a branch under the keyboard");
        assert_eq!(anchored, Target::Local(RefName::from("a")));

        b.apply_query("  A  ");
        assert_eq!(b.query(), Some("A"));
        assert_eq!(
            b.visible_len(),
            4,
            "the two matches plus the two headings of their groups"
        );
        assert_eq!(b.filter_note().as_deref(), Some("2/3"));
        assert_eq!(b.current(), Some(anchored.clone()));
        assert_eq!(
            b.rows().iter().filter(|r| !r.is_heading()).count(),
            3,
            "the filter narrows what is shown, never what is loaded"
        );

        // A changed filter is a movement of attention: an armed delete dies.
        assert!(!b.confirm_or_arm_delete(&anchored));
        b.apply_query("nothing matches this");
        assert_eq!(b.visible_len(), 0);
        assert!(b.current().is_none());
        assert_eq!(b.filter_note().as_deref(), Some("0/3"));
        assert_eq!(b.armed_row(), None);

        b.clear_search();
        assert_eq!(b.visible_len(), 5);
        assert_eq!(b.query(), None);
        assert_eq!(b.filter_note(), None);
        assert_eq!(b.current(), Some(anchored));

        // Next-match walks entries, not the headings the filter keeps.
        b.apply_query("a");
        b.next_match(1);
        assert!(b.current().is_some());
    }

    #[test]
    fn filtering_also_matches_detached_text() {
        let detached = HeadState::Detached { commit: sha() };
        let mut b = Branches::from_rows(
            prepare(&[local("main", true)], &[], Some(&detached), &[], "").rows,
        );
        assert_eq!(b.current(), Some(Target::Detached));
        b.apply_query("detached");
        assert_eq!(b.visible_len(), 1);
        assert_eq!(b.current(), Some(Target::Detached));
    }

    #[test]
    fn refresh_anchors_raw_target_and_disarms() {
        let (locals, remotes, head) = fixture();
        let mut b = Branches::from_rows(prepare(&locals, &remotes, Some(&head), &[], "").rows);
        b.set_height(8);
        b.down();
        b.down();
        let Some(Target::Local(raw)) = b.current() else {
            panic!("the Latin-1 branch is under the keyboard");
        };
        assert_eq!(raw.as_bytes(), b"f\xe9ature");
        assert!(!b.confirm_or_arm_delete(&Target::Local(raw.clone())));
        assert_eq!(b.armed_row().as_ref(), Some(&Target::Local(raw.clone())));

        // A refresh that reorders the locals keeps the keyboard on the bytes.
        let reordered = vec![
            local("other", false),
            local("main", false),
            Branch {
                name: RefName::from_bytes(b"f\xe9ature"),
                ..local("unused", false)
            },
            tracked("held", true, None, None),
        ];
        let mut remotes = remotes.clone();
        remotes.reverse();
        let detached = HeadState::Detached { commit: sha() };
        b.replace(&reordered, &remotes, Some(&detached), &[]);
        assert_eq!(
            b.current(),
            Some(Target::Local(RefName::from_bytes(b"f\xe9ature")))
        );
        assert_eq!(b.armed_row(), None, "the arm did not survive its refresh");

        // A vanished anchor clamps and settles onto a selectable row.
        b.replace(&[local("main", true)], &[], None, &[]);
        assert_eq!(b.current(), Some(Target::Local(RefName::from("main"))));
        assert_eq!(b.row_at(b.cursor()).map(|r| r.is_heading()), Some(false));

        // Emptied wholesale: cursor and viewport come home.
        b.replace(&[], &[], None, &[]);
        assert_eq!((b.cursor(), b.top()), (0, 0));
        assert_eq!(b.current(), None);
        assert_eq!(b.cursor_text(), "");
    }

    #[test]
    fn a_refresh_that_strands_the_cursor_on_a_heading_steps_off_it() {
        let mut b = Branches::from_rows(
            prepare(
                &[local("a", true), local("b", false)],
                &[remote("a")],
                None,
                &[],
                "",
            )
            .rows,
        );
        b.set_height(3);
        b.down();
        b.replace(&[local("a", true)], &[remote("a"), remote("b")], None, &[]);
        assert!(b.current().is_some(), "the cursor rests on a heading");
    }

    #[test]
    fn delete_arms_confirms_and_attention_or_refresh_disarms() {
        let mut b = Branches::from_rows(
            prepare(
                &[local("main", true), local("feature", false)],
                &[],
                None,
                &[],
                "",
            )
            .rows,
        );
        b.set_height(8);
        b.down();
        let target = b.current().expect("a branch under the keyboard");

        assert!(!b.confirm_or_arm_delete(&target));
        assert_eq!(b.armed_row(), Some(target.clone()));
        assert!(b.confirm_or_arm_delete(&target));
        assert_eq!(b.armed_row(), None, "the arm did not spend");
        assert!(!b.confirm_or_arm_delete(&target));

        // A different row re-arms through the same slot; a keyboard move
        // disarms; a click disarms unconditionally.
        b.down();
        assert_eq!(b.armed_row(), None, "a keyboard move kept the arm");
        b.up();
        let at = b.current().unwrap();
        assert_ne!(at, target);
        assert!(!b.confirm_or_arm_rebase(&at));
        assert_eq!(b.armed_row(), Some(at.clone()));
        assert!(!b.confirm_or_arm_delete(&target));
        assert_eq!(b.armed_row(), Some(target.clone()), "one slot, moved");

        b.to_top();
        b.down();
        let at_armed = b.cursor();
        assert!(!b.confirm_or_arm_delete(&b.current().unwrap()));
        b.select_row(at_armed);
        assert_eq!(b.armed_row(), None, "a click disarms");

        // A press on another row disarms; on the same row leaves it standing.
        b.to_top();
        b.down();
        b.scroll_y(-1);
        b.set_height(1);
        b.to_top();
        b.down();
        b.set_height(4);
        b.press(0);
        let at = b.current().unwrap();
        assert!(!b.confirm_or_arm_delete(&at));
        b.press(b.cursor());
        assert_eq!(b.armed_row(), Some(at));

        // A refresh unconditionally disarms.
        b.replace(
            &[local("main", true), local("feature", false)],
            &[],
            None,
            &[],
        );
        assert_eq!(b.armed_row(), None, "a refresh disarms");

        assert_eq!(
            delete_question("feature"),
            "delete branch feature? press again to confirm"
        );
    }

    #[test]
    fn click_on_a_heading_snaps_to_a_selectable_row() {
        let mut b = Branches::from_rows(
            prepare(
                &[local("feature", false), local("main", true)],
                &[],
                None,
                &[],
                "",
            )
            .rows,
        );
        b.set_height(3);
        b.select_row(2);
        assert_eq!(b.cursor(), 2);
        assert_eq!(b.current(), Some(Target::Local(RefName::from("main"))));
        b.select_row(0);
        assert_eq!(b.cursor(), 1);
        assert_eq!(b.current(), Some(Target::Local(RefName::from("feature"))));
    }

    #[test]
    fn warning_is_parked_and_taken_once() {
        let mut b = Branches::from_rows(Vec::new());
        assert_eq!(b.take_warning(), None);
        b.set_warning(Some("head failed".into()));
        assert_eq!(b.take_warning().as_deref(), Some("head failed"));
        assert_eq!(b.take_warning(), None);
    }
}
