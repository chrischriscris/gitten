//! The commit log, as one flat list — shared by every client.
//!
//! One row per commit, newest first, with the full sha as the row's identity
//! across a refresh and a filter. The list model holds the loaded commits,
//! the folded three-field search index [`gitten_core::search::Index`], the
//! standing [`query`](Commits::query) and the visible table every reader goes
//! through, the [`Viewport`], and the state a commit list carries between
//! presses: the two-press history-verb arm keyed by `(command, sha)`, the
//! dragged range and `select.all`/`select.none`, the durable marked range, the
//! copied shas the client's cherry-pick clipboard shows, the marked rebase base
//! and the pending fixup-creation kind.
//!
//! The search is deliberately not [`crate::panes::list::List`]: a commit is
//! three separately matched fields and a needle cannot straddle an author's
//! tail and a subject's head, which is what [`gitten_core::search::Index`]
//! pins; folding one joined string per row would both allow that straddle and
//! add an allocation and a copy to every commit at load. The graph stays in
//! `core::graph` and each client keeps its own drawing, glyphs, inks, column
//! budgets and clock; this module holds only the data those draw.

use gitten_core::list::{self, Armed};
use gitten_core::rebase::FixupKind;
use gitten_core::search;
use gitten_core::view::Viewport;
use gitten_core::Commit;
use std::ops::Range;
use std::rc::Rc;

/// The history-verb arm's target: the command that asked and the commit it
/// was asked about. A soft reset never spends a hard one's question, and a
/// reword never spends a drop's.
pub type Arm = (String, String);

/// Repository data with the folded search index already built beside it —
/// what a refresh prepares off the main thread before [`Commits::from_prepared`]
/// swaps it in.
pub struct Prepared {
    commits: Vec<Commit>,
    search: search::Index,
}

impl Prepared {
    /// The commits this prepared load holds, newest first — for a client's own
    /// graph plan, initials cache or build accounting.
    pub fn commits(&self) -> &[Commit] {
        &self.commits
    }
}

/// Folds the search index once per load, beside the rest of what prepare
/// derives. Pure and UI-free: the client can run it on a background thread.
pub fn prepare(commits: Vec<Commit>) -> Prepared {
    let search = search::Index::new(&commits);
    Prepared { commits, search }
}

/// The commit list model.
pub struct Commits {
    commits: Rc<Vec<Commit>>,
    search: search::Index,
    query: Option<String>,
    visible: Rc<Vec<usize>>,
    /// The cursor, the top row, the height and the margin. Shared by every
    /// client.
    pub view: Viewport,
    /// The destructive history verb, keyed by `(command, sha)` so the same
    /// question on the same commit is the same verb: arming soft and pressing
    /// hard asks again, and moving the keyboard, a moving wheel, a changed
    /// filter or a refresh drops the question.
    pub armed: Armed<Arm>,
    /// The dragged range's anchor and free end, while there is one. Rows of
    /// the visible table; `None` is "just the cursor row".
    sel: Option<(usize, usize)>,
    dragging: bool,
    /// The durable marked range for the next action — lazygit's `v`.
    marks: Option<(usize, usize)>,
    marking: bool,
    /// Shas on the cherry-pick clipboard, for the copied-row ink. Stored by
    /// sha so a refresh that renumbers every row keeps the mark on the commit.
    copied: Vec<String>,
    /// The short sha of the commit marked as a rebase base, when one is.
    base: Option<String>,
    /// What the fixup-creation key writes next.
    fixup_kind: FixupKind,
}

impl Commits {
    /// A model from a prepared load.
    pub fn from_prepared(prepared: Prepared) -> Self {
        let Prepared { commits, search } = prepared;
        let commits = Rc::new(commits);
        let visible = Rc::new(list::identity(commits.as_slice()));
        let mut view = Viewport::new();
        view.set_len(visible.len());
        Self {
            commits,
            search,
            query: None,
            visible,
            view,
            armed: Armed::new(),
            sel: None,
            dragging: false,
            marks: None,
            marking: false,
            copied: Vec::new(),
            base: None,
            fixup_kind: FixupKind::default(),
        }
    }

    /// A successfully loaded history. Empty is a state, not a failure.
    pub fn new(commits: Vec<Commit>) -> Self {
        Self::from_prepared(prepare(commits))
    }

    /// The loaded commits, newest first.
    pub fn commits(&self) -> &[Commit] {
        self.commits.as_slice()
    }

    /// A cheap snapshot of the loaded commits for a client's render closure.
    pub fn commits_snapshot(&self) -> Rc<Vec<Commit>> {
        Rc::clone(&self.commits)
    }

    /// The shown positions as source indices, ascending.
    pub fn visible(&self) -> &[usize] {
        self.visible.as_slice()
    }

    /// A cheap snapshot of the visible table for a client's render closure.
    pub fn visible_snapshot(&self) -> Rc<Vec<usize>> {
        Rc::clone(&self.visible)
    }

    /// How many commits were loaded, whatever a filter shows.
    pub fn len(&self) -> usize {
        self.commits.len()
    }

    /// The alias the window's stats and headers spell.
    pub fn total(&self) -> usize {
        self.commits.len()
    }

    /// Whether the loaded history is empty.
    pub fn is_empty(&self) -> bool {
        self.commits.is_empty()
    }

    /// How many rows survive the standing filter.
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    pub fn cursor(&self) -> usize {
        self.view.cursor()
    }

    pub fn top(&self) -> usize {
        self.view.top()
    }

    /// The commit at a *visible* row — through the indirection, so a filter
    /// cannot make a reader name a different commit than the screen shows.
    pub fn at(&self, row: usize) -> Option<&Commit> {
        list::shown(self.commits.as_slice(), self.visible.as_slice(), row)
    }

    /// The commit under the keyboard.
    pub fn current(&self) -> Option<&Commit> {
        self.at(self.view.cursor())
    }

    /// The loaded window, newest first, and the source index of the keyboard —
    /// the straight window a history rewrite composes its plan over. `None`
    /// under a query or past the end: a filtered list is not a straight window.
    pub fn history_window(&self) -> Option<(&[Commit], usize)> {
        if self.query.is_some() {
            return None;
        }
        let cursor = self.view.cursor();
        (cursor < self.commits.len()).then_some((self.commits.as_slice(), cursor))
    }

    /// The commit an object id names, from the rows this model holds — the
    /// subject a preview's label borrows.
    pub fn with_sha(&self, sha: &str) -> Option<&Commit> {
        self.commits.iter().find(|c| c.sha == sha)
    }

    // ----------------------------------------------------------------- search

    /// The live query, for pre-filling an edit. `None` when unfiltered.
    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// The filter while one stands: hits over loaded, `"15/30"`.
    pub fn filter_note(&self) -> Option<String> {
        list::filter_note(
            self.query.as_deref(),
            self.visible.len(),
            self.commits.len(),
        )
    }

    fn recompute_visible(&mut self) {
        self.visible = Rc::new(match &self.query {
            Some(q) => self.search.indices(q),
            None => list::identity(self.commits.as_slice()),
        });
        let len = self.visible.len();
        self.view.set_len(len);
    }

    /// Sets the filter — once per keystroke, never anywhere else. The keyboard
    /// stays on its commit by sha through the next visible table, clamped when
    /// it does not survive, and a changed filter drops the range, the marks and
    /// any standing history arm. Returns whether the query actually changed.
    pub fn apply_query(&mut self, query: &str) -> bool {
        let next = list::normalize_query(query);
        if self.query.as_deref() == next.as_deref() {
            return false;
        }
        // Anchor before the visible table changes under the cursor.
        let anchored = self.current().map(|c| c.sha.clone());
        self.query = next;
        self.recompute_visible();
        self.sel = None;
        self.dragging = false;
        self.marks = None;
        self.marking = false;
        self.armed.disarm();
        let cursor = anchored
            .and_then(|sha| {
                self.visible
                    .iter()
                    .position(|&i| self.commits.get(i).is_some_and(|c| c.sha == sha))
            })
            .unwrap_or_else(|| self.view.cursor().min(self.visible.len().saturating_sub(1)));
        self.view.go_to(cursor);
        true
    }

    /// The next — or previous — row of the visible list, wrapping. With no
    /// filter standing it does nothing.
    pub fn next_match(&mut self, by: isize) {
        if self.query.is_none() || self.visible.is_empty() {
            return;
        }
        let at = list::wrap_index(self.view.cursor(), by, self.visible.len());
        self.sel = None;
        self.view.go_to(at);
        self.extend_marks();
        self.armed.disarm();
    }

    /// Takes the filter off.
    pub fn clear_search(&mut self) {
        self.apply_query("");
    }

    // ---------------------------------------------------------------- refresh

    /// Swaps in a refreshed history, keeping both the cursor and the top row on
    /// their commits by sha through the standing filter; a vanished anchor
    /// clamps, and a refresh drops the range, marks and any standing arm.
    pub fn replace_prepared(&mut self, prepared: Prepared) {
        let Prepared { commits, search } = prepared;
        self.armed.disarm();
        self.sel = None;
        self.dragging = false;
        self.marks = None;
        self.marking = false;
        let old = self.view;
        let cursor_sha = self.at(old.cursor()).map(|c| c.sha.clone());
        let top_sha = self.at(old.top()).map(|c| c.sha.clone());
        self.commits = Rc::new(commits);
        self.search = search;
        self.visible = Rc::new(match &self.query {
            Some(q) => self.search.indices(q),
            None => list::identity(self.commits.as_slice()),
        });
        let find = |sha: &str| {
            self.visible
                .iter()
                .position(|&i| self.commits.get(i).is_some_and(|c| c.sha == sha))
        };
        let len = self.visible.len();
        let cursor = cursor_sha
            .as_deref()
            .and_then(find)
            .unwrap_or_else(|| old.cursor().min(len.saturating_sub(1)));
        let top = top_sha
            .as_deref()
            .and_then(find)
            .unwrap_or_else(|| old.top().min(len.saturating_sub(1)));
        let mut view = old;
        view.set_len(len);
        view.scroll_to(top);
        view.go_to(cursor);
        self.view = view;
    }

    /// The convenience constructor a client without a background prepare uses:
    /// folds the search index and swaps the list in one call.
    pub fn replace(&mut self, commits: Vec<Commit>) {
        self.replace_prepared(prepare(commits));
    }

    // -------------------------------------------------------------- the viewport

    pub fn set_scrolloff(&mut self, rows: usize) {
        self.view.set_scrolloff(rows);
    }

    pub fn set_height(&mut self, height: usize) {
        self.view.set_height(height);
    }

    pub fn move_by(&mut self, by: isize) {
        self.sel = None;
        self.view.move_by(by);
        self.extend_marks();
        self.armed.disarm();
    }

    pub fn down(&mut self) {
        self.move_by(1);
    }

    pub fn up(&mut self) {
        self.move_by(-1);
    }

    pub fn page(&mut self, pages: isize) {
        self.sel = None;
        self.view.page(pages);
        self.extend_marks();
        self.armed.disarm();
    }

    /// Scrolls the viewport without moving the cursor — the wheel.
    pub fn scroll_y(&mut self, by: isize) {
        let before = self.view.top();
        self.view.pan_by(by);
        if self.view.top() != before {
            self.armed.disarm();
        }
    }

    pub fn to_top(&mut self) {
        self.sel = None;
        self.view.to_top();
        self.extend_marks();
        self.armed.disarm();
    }

    pub fn to_bottom(&mut self) {
        self.sel = None;
        self.view.to_bottom();
        self.extend_marks();
        self.armed.disarm();
    }

    /// Puts the cursor on a row, clear of any dragged range, and extends an
    /// armed mark over it.
    pub fn go_to(&mut self, row: usize) {
        self.sel = None;
        self.view.go_to(row);
        self.extend_marks();
        self.armed.disarm();
    }

    // ------------------------------------------------------------- the mouse

    /// A press in the list: the cursor moves there and a range starts; `extend`
    /// keeps the existing range's anchor and moves its free end.
    pub fn press(&mut self, row: usize, extend: bool) {
        let Some(index) = self.view.row_at(row) else {
            return;
        };
        let anchor = match (extend, self.sel) {
            (true, Some((a, _))) => a,
            _ => index,
        };
        self.view.go_to(index);
        self.sel = Some((anchor, index));
        self.dragging = true;
        self.armed.disarm();
    }

    /// A drag to a signed row offset, scrolling past either edge of the body.
    pub fn drag(&mut self, row: isize) {
        if !self.dragging {
            return;
        }
        let height = self.view.height() as isize;
        let row = match row {
            r if r < 0 => {
                self.view.scroll_by(r);
                0
            }
            r if r >= height => {
                self.view.scroll_by(r - height + 1);
                height.saturating_sub(1).max(0)
            }
            r => r,
        };
        let Some(index) = self.view.row_at(row as usize) else {
            return;
        };
        self.view.go_to(index);
        self.sel = Some((self.sel.map_or(index, |(a, _)| a), index));
        self.armed.disarm();
    }

    pub fn release(&mut self) {
        self.dragging = false;
    }

    /// `select.all`.
    pub fn select_all(&mut self) {
        if self.visible.is_empty() {
            return;
        }
        let last = self.visible.len() - 1;
        self.view.go_to(last);
        self.sel = Some((0, last));
        self.armed.disarm();
    }

    /// `select.none`. Whether there was a range to drop.
    pub fn select_none(&mut self) -> bool {
        self.sel.take().is_some()
    }

    /// Whether a dragged range is held — what a paint lights beyond the cursor.
    pub fn has_range(&self) -> bool {
        self.sel.is_some()
    }

    /// The rows spanned by the range, or the cursor row when none is held.
    pub fn selected(&self) -> Range<usize> {
        if self.visible.is_empty() {
            return 0..0;
        }
        let cursor = self.view.cursor();
        let (a, b) = self.sel.unwrap_or((cursor, cursor));
        a.min(b)..a.max(b) + 1
    }

    /// What the mouse has selected: empty for a single click, the range for a
    /// drag.
    pub fn selection(&self) -> String {
        match self.sel {
            Some((a, b)) if a != b => self.lines(self.selected()),
            _ => String::new(),
        }
    }

    /// What `copy.selection` copies: the dragged range, or the commit the
    /// cursor is on.
    pub fn copy_text(&self) -> String {
        self.lines(self.selected())
    }

    /// One line per commit — sha and subject, no graph or initials.
    fn lines(&self, rows: Range<usize>) -> String {
        let len = self.visible.len();
        let start = rows.start.min(len);
        let end = rows.end.min(len).max(start);
        self.visible[start..end]
            .iter()
            .map(|&i| {
                let c = &self.commits[i];
                format!("{} {}", c.short, c.subject)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    // ---------------------------------------------------------------- marks

    /// `select.mark`: arm a range at the cursor, or drop a standing mark.
    pub fn select_mark(&mut self) {
        if self.marks.is_some() {
            self.marks = None;
            self.marking = false;
            return;
        }
        let at = self.view.cursor();
        self.marks = Some((at, at));
        self.marking = true;
    }

    /// The marked range, normalized — `None` when nothing is marked.
    pub fn marks(&self) -> Option<(usize, usize)> {
        self.marks.map(|(a, b)| (a.min(b), a.max(b)))
    }

    /// Whether a mark is armed and moves extend it.
    pub fn is_marking(&self) -> bool {
        self.marking
    }

    /// How many rows are marked, for a status line.
    pub fn mark_note(&self) -> Option<String> {
        self.marks().map(|(a, b)| format!("{} marked", b - a + 1))
    }

    /// The cursor moved; an armed mark grows to cover it, a standing one stays.
    fn extend_marks(&mut self) {
        if !self.marking {
            return;
        }
        let at = self.view.cursor();
        self.marks = Some(match self.marks {
            Some((anchor, _)) => (anchor, at),
            None => (at, at),
        });
    }

    // -------------------------------------------------------- copied and base

    /// Tells the model which commits are on the cherry-pick clipboard, for the
    /// copied-row ink. Called when the client's clipboard changes, never per
    /// frame.
    pub fn set_copied(&mut self, shas: &[Vec<u8>]) {
        self.copied.clear();
        self.copied.extend(
            shas.iter()
                .map(|sha| String::from_utf8_lossy(sha).into_owned()),
        );
    }

    /// Whether the commit at a *source* index is on the cherry-pick clipboard.
    pub fn is_copied(&self, index: usize) -> bool {
        self.commits
            .get(index)
            .is_some_and(|c| self.copied.contains(&c.sha))
    }

    /// The commit marked as the rebase base, when one is.
    pub fn base(&self) -> Option<&str> {
        self.base.as_deref()
    }

    /// Tells the model which commit is the marked rebase base.
    pub fn set_base(&mut self, short: Option<String>) {
        self.base = short;
    }

    /// What the fixup-creation key writes next.
    pub fn fixup_kind(&self) -> FixupKind {
        self.fixup_kind
    }

    /// Cycles the fixup-creation kind and returns the one now standing.
    pub fn cycle_fixup_kind(&mut self) -> FixupKind {
        self.fixup_kind = self.fixup_kind.cycle();
        self.fixup_kind
    }

    // -------------------------------------------------------------- the arm

    /// Whether a history question stands, whatever it asked.
    pub fn armed(&self) -> bool {
        self.armed.is_armed()
    }

    /// The commit the standing question names.
    pub fn armed_sha(&self) -> Option<String> {
        self.armed.get().map(|(_, sha)| sha.clone())
    }

    /// The command the standing question was asked by.
    pub fn armed_command(&self) -> Option<String> {
        self.armed.get().map(|(command, _)| command.clone())
    }

    /// Whether the standing question is exactly `(command, sha)`.
    pub fn armed_is(&self, command: &str, sha: &str) -> bool {
        self.armed
            .get()
            .is_some_and(|(c, s)| c == command && s == sha)
    }

    /// Arms — or spends — the history question on `(command, sha)`. First call
    /// on a pair stores it and returns false: ask, don't act. A second call on
    /// the same pair clears it and returns true: act. Another command on the
    /// same commit, or the same command on another commit, re-arms and asks
    /// again rather than spending a question that was not answered.
    pub fn confirm_or_arm(&mut self, command: &str, sha: &str) -> bool {
        self.armed
            .confirm_or_arm((command.to_string(), sha.to_string()))
    }

    /// Drops a standing question.
    pub fn disarm(&mut self) {
        self.armed.disarm();
    }

    /// The visible position of the armed row, found per frame by borrow.
    pub fn armed_position(&self) -> Option<usize> {
        let (_, sha) = self.armed.get()?;
        self.visible
            .iter()
            .position(|&i| self.commits.get(i).is_some_and(|c| c.sha == *sha))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::Commit;
    use std::sync::Arc;

    /// One commit with everything the model reads.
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

    /// Thirty commits alternating author and subject: even rows Ada/engine,
    /// odd rows Grace/compiler.
    fn mixed_history() -> Vec<Commit> {
        (0..30usize)
            .map(|n| {
                let even = n.is_multiple_of(2);
                Commit {
                    author: Arc::from(if even { "ada" } else { "grace" }),
                    subject: if even {
                        format!("engine note {n}")
                    } else {
                        format!("compiler pass {n}")
                    },
                    ..commit(n)
                }
            })
            .collect()
    }

    fn with_height(c: &mut Commits, n: usize) {
        c.set_height(n);
    }

    #[test]
    fn navigation_moves_the_cursor_and_the_view_follows_with_a_margin() {
        let mut c = Commits::new(commits(100));
        with_height(&mut c, 20);
        c.down();
        assert_eq!(c.cursor(), 1);
        for _ in 0..19 {
            c.down();
        }
        assert_eq!(c.cursor(), 20);
        assert!(c.top() > 0, "the margin pushed the viewport");
    }

    #[test]
    fn top_and_bottom_reach_both_ends_and_clamp() {
        let mut c = Commits::new(commits(100));
        with_height(&mut c, 20);
        c.to_bottom();
        assert_eq!(c.cursor(), 99);
        assert_eq!(c.top(), 80, "no screen of blank rows below");
        for _ in 0..3 {
            c.up();
        }
        assert_eq!(c.cursor(), 96);
        c.to_top();
        assert_eq!((c.cursor(), c.top()), (0, 0));
        assert_eq!(c.total(), 100);
        c.go_to(9999);
        assert_eq!(c.cursor(), 99);
        c.page(-1);
        assert!(c.cursor() < 99);
    }

    #[test]
    fn copy_falls_back_to_the_cursor_row_and_select_all_spans_the_list() {
        let mut c = Commits::new(commits(30));
        with_height(&mut c, 20);
        c.down();
        c.down();
        let text = c.copy_text();
        assert!(
            text.contains("abc002") && text.contains("the 2th change"),
            "{text:?}"
        );
        assert_eq!(c.selection(), "", "a keypress selected no range");

        c.select_all();
        assert_eq!(c.selected(), 0..30);
        assert_eq!(c.cursor(), 29);
        assert!(!c.copy_text().is_empty());
        assert!(c.select_none());
        assert_eq!(c.selected(), 29..30, "the cursor is still a row");
        assert!(!c.select_none());
    }

    #[test]
    fn a_press_moves_the_cursor_and_a_drag_selects_the_commits_between() {
        let mut c = Commits::new(commits(10));
        with_height(&mut c, 4);
        c.press(2, false);
        assert_eq!(c.cursor(), 2);
        assert_eq!(c.selection(), "", "a click is not a range");
        assert_eq!(c.copy_text(), "abc002 the 2th change");
        c.drag(4);
        c.release();
        assert_eq!(c.selected(), 2..5);
        assert_eq!(c.selection().lines().count(), 3);
        // Shift keeps the anchor; an ordinary press starts over.
        c.press(6, true);
        assert_eq!(c.selected().start, 2);
        assert_eq!(c.cursor(), 7);
        c.press(0, false);
        let cursor = c.cursor();
        assert_eq!(c.selected(), cursor..cursor + 1);
    }

    #[test]
    fn a_drag_past_the_edge_scrolls_and_keeps_selecting() {
        let mut c = Commits::new(commits(30));
        with_height(&mut c, 5);
        c.press(1, false);
        c.drag(4);
        assert_eq!(c.top(), 0);
        c.drag(7);
        let top = c.top();
        assert!(top > 0, "the drag scrolled the body");
        c.release();
        assert!(c.selected().end > 5);
    }

    #[test]
    fn the_wheel_keeps_a_dragged_range_and_a_keyboard_move_drops_it() {
        let mut c = Commits::new(commits(50));
        with_height(&mut c, 6);
        c.press(0, false);
        c.drag(2);
        c.release();
        let range = c.selected();
        assert_eq!(range, 0..3);
        c.scroll_y(20);
        assert_eq!(c.selected(), range, "scrolling changed no selection");
        c.down();
        assert_eq!(c.selected().len(), 1);
        assert_eq!(c.selection(), "");
    }

    #[test]
    fn marks_arm_extend_normalize_and_drop() {
        let mut c = Commits::new(commits(10));
        with_height(&mut c, 6);
        assert_eq!(c.marks(), None);
        c.select_mark();
        assert!(c.is_marking());
        assert_eq!(c.marks(), Some((0, 0)));
        assert_eq!(c.mark_note().as_deref(), Some("1 marked"));
        c.down();
        c.down();
        assert_eq!(c.marks(), Some((0, 2)));
        assert_eq!(c.mark_note().as_deref(), Some("3 marked"));
        c.up();
        assert_eq!(c.marks(), Some((0, 1)));
        c.select_mark();
        assert!(!c.is_marking());
        assert_eq!(c.marks(), None);
        assert_eq!(c.mark_note(), None);
    }

    #[test]
    fn copied_base_and_fixup_state_live_on_the_model() {
        let mut c = Commits::new(commits(4));
        assert!(!c.is_copied(1));
        c.set_copied(&[b"0000000000000000000000000000000000000001".to_vec()]);
        assert!(c.is_copied(1));
        assert!(!c.is_copied(0));
        let sha = c.commits()[2].sha.clone();
        c.replace(commits(4));
        assert!(c.is_copied(1), "a refresh renumbers rows, not shas");
        assert_eq!(c.with_sha(&sha).map(|x| x.sha.as_str()), Some(sha.as_str()));
        c.set_base(Some("abc0002".into()));
        assert_eq!(c.base(), Some("abc0002"));
        c.set_base(None);
        assert_eq!(c.base(), None);
        let first = c.fixup_kind();
        let next = c.cycle_fixup_kind();
        assert_ne!(first, next);
    }

    #[test]
    fn a_query_filters_all_three_fields_in_source_order() {
        let mut c = Commits::new(mixed_history());
        with_height(&mut c, 10);
        // Author, subject and sha separately; fields never straddle.
        c.apply_query("  ENGINE  ");
        assert_eq!(c.query(), Some("ENGINE"));
        assert_eq!(c.filter_note().as_deref(), Some("15/30"));
        assert_eq!(c.visible_len(), 15);
        assert_eq!(
            c.current().map(|x| x.sha.as_str()),
            Some("0000000000000000000000000000000000000000")
        );
        c.apply_query("ada");
        assert_eq!(c.filter_note().as_deref(), Some("15/30"));
        let sha = c.commits()[1].sha.clone();
        c.apply_query(&sha);
        assert_eq!(c.visible_len(), 1, "a sha hit");
        assert_eq!(c.current().map(|x| x.sha.as_str()), Some(sha.as_str()));
        c.apply_query("lovelace fix");
        assert_eq!(c.visible_len(), 0, "a needle cannot straddle fields");
    }

    #[test]
    fn a_query_filters_live_and_the_keyboard_stays_on_its_commit() {
        let mut c = Commits::new(mixed_history());
        with_height(&mut c, 10);
        for _ in 0..4 {
            c.down();
        }
        let anchored = c.current().expect("a commit under the cursor").sha.clone();
        c.apply_query("engine");
        assert_eq!(c.visible_len(), 15);
        assert_eq!(
            c.current().map(|cm| cm.sha.as_str()),
            Some(anchored.as_str())
        );
        assert!(c.copy_text().contains("engine note"));
        // A miss clamps instead of pointing past the list.
        c.to_bottom();
        c.apply_query("compiler");
        assert!(c.cursor() < c.visible_len());
        assert!(c.current().is_some());
        // Zero matches empties the visible list, not the loaded one.
        c.apply_query("nothing matches this");
        assert_eq!(c.total(), 30);
        assert_eq!(c.visible_len(), 0);
        assert_eq!(c.cursor(), 0);
        assert!(c.current().is_none());
        assert_eq!(c.filter_note().as_deref(), Some("0/30"));
        c.apply_query("");
        assert_eq!(c.visible_len(), 30);
        assert_eq!(c.query(), None);
        assert_eq!(c.filter_note(), None);
    }

    #[test]
    fn clearing_restores_every_row_and_copy_uses_visible_rows() {
        let mut c = Commits::new(mixed_history());
        with_height(&mut c, 10);
        c.apply_query("engine");
        c.press(0, false);
        c.drag(2);
        c.release();
        let text = c.selection();
        assert_eq!(text.lines().count(), 3, "{text:?}");
        assert!(text.contains("engine note 0"));
        assert!(!text.contains("compiler"));
        let under = c.current().map(|x| x.sha.clone());
        c.apply_query("   ");
        assert_eq!(c.query(), None);
        assert_eq!(c.view.len(), 30);
        assert_eq!(c.current().map(|x| x.sha.as_str()), under.as_deref());
        assert_eq!(c.copy_text(), "abc004 engine note 4");
    }

    #[test]
    fn a_second_search_finds_the_query_standing_and_a_noop_changes_nothing() {
        let mut c = Commits::new(mixed_history());
        with_height(&mut c, 10);
        assert!(c.apply_query("compiler "));
        assert_eq!(c.query(), Some("compiler"));
        let before = Rc::as_ptr(&c.visible_snapshot());
        assert!(
            !c.apply_query("compiler"),
            "same trimmed query is no change"
        );
        assert_eq!(Rc::as_ptr(&c.visible_snapshot()), before);
    }

    #[test]
    fn next_match_walks_the_filtered_rows_and_wraps() {
        let mut c = Commits::new(mixed_history());
        with_height(&mut c, 10);
        c.next_match(1);
        assert_eq!(c.cursor(), 0, "no filter standing is a no-op");
        c.apply_query("engine");
        c.next_match(1);
        assert_eq!(c.cursor(), 1);
        c.next_match(-1);
        assert_eq!(c.cursor(), 0);
        c.next_match(-1);
        assert_eq!(c.cursor(), 14, "wrapped to the last hit");
    }

    #[test]
    fn replacement_follows_cursor_and_top_identity_across_insertions() {
        let mut c = Commits::new(commits(30));
        with_height(&mut c, 10);
        let mut view = c.view;
        view.scroll_to(8);
        view.go_to(12);
        c.view = view;
        let selected = c.commits()[12].sha.clone();
        let visible = c.commits()[8].sha.clone();

        let mut refreshed = vec![commit(99)];
        refreshed.extend(commits(30));
        c.replace(refreshed);
        assert_eq!(c.commits()[c.cursor()].sha, selected);
        assert_eq!(c.commits()[c.top()].sha, visible);
        assert!(!c.armed());

        // Removal above moves rows up and both anchors hold.
        let mut removed = commits(30);
        removed.remove(0);
        c.replace(removed);
        assert_eq!(c.current().map(|x| x.sha.as_str()), Some(selected.as_str()));
        assert_eq!(
            c.at(c.top()).map(|x| x.sha.clone()),
            Some(visible),
            "the top row followed its commit too"
        );
    }

    #[test]
    fn replacement_clamps_missing_anchors_and_accepts_empty_history() {
        let mut c = Commits::new(commits(30));
        with_height(&mut c, 10);
        c.go_to(25);
        c.replace(commits(3));
        assert_eq!(c.cursor(), 2);
        assert_eq!(c.top(), 0);
        c.replace(Vec::new());
        assert_eq!(c.total(), 0);
        assert_eq!((c.cursor(), c.top()), (0, 0));
    }

    #[test]
    fn a_refresh_keeps_the_filter_and_reanchors_within_it() {
        let mut c = Commits::new(mixed_history());
        with_height(&mut c, 10);
        c.apply_query("engine");
        let anchored = c.current().map(|cm| cm.sha.clone()).unwrap();
        let mut refreshed = mixed_history();
        refreshed.insert(
            0,
            Commit {
                subject: "engine note fresh".into(),
                ..commit(99)
            },
        );
        c.replace(refreshed);
        assert_eq!(c.visible_len(), 16);
        assert_eq!(
            c.current().map(|cm| cm.sha.as_str()),
            Some(anchored.as_str())
        );
        assert_eq!(c.filter_note().as_deref(), Some("16/31"));
    }

    #[test]
    fn a_streamed_replace_rebuilds_the_visible_table_and_search_it_grew() {
        let mut c = Commits::new(mixed_history()[..1].to_vec());
        with_height(&mut c, 10);
        c.replace(mixed_history());
        assert_eq!(c.len(), 30);
        assert_eq!(c.view.len(), 30);
        c.to_bottom();
        assert_eq!(c.copy_text(), "abc0029 compiler pass 29");

        let mut c = Commits::new(mixed_history()[..1].to_vec());
        with_height(&mut c, 10);
        c.apply_query("engine");
        c.replace(mixed_history());
        assert_eq!(c.filter_note().as_deref(), Some("15/30"));
        assert_eq!(c.copy_text(), "abc000 engine note 0");
    }

    #[test]
    fn a_changed_query_or_refresh_drops_the_range_and_marks() {
        let mut c = Commits::new(commits(20));
        with_height(&mut c, 10);
        c.press(0, false);
        c.drag(2);
        c.select_mark();
        c.apply_query("abc");
        assert!(!c.select_none(), "the dragged range died");
        assert_eq!(c.marks(), None);
        assert!(!c.is_marking());

        c.press(0, false);
        c.drag(2);
        c.select_mark();
        c.replace(commits(20));
        assert!(!c.select_none());
        assert_eq!(c.marks(), None);
        assert!(!c.is_marking());
    }

    #[test]
    fn the_history_arm_is_keyed_by_command_and_sha() {
        let mut c = Commits::new(commits(4));
        let first = c.commits()[0].sha.clone();
        let second = c.commits()[1].sha.clone();

        assert!(!c.confirm_or_arm("commits.reset-soft", &first));
        assert_eq!(c.armed_sha(), Some(first.clone()));
        assert!(c.armed());
        // A different verb on the same commit asks again instead of running.
        assert!(!c.confirm_or_arm("commits.reset-hard", &first));
        assert_eq!(c.armed_sha(), Some(first.clone()));
        assert!(c.confirm_or_arm("commits.reset-hard", &first));
        assert_eq!(c.armed_sha(), None, "the second press spent the question");
        assert!(!c.armed());

        // A different commit moves the slot.
        assert!(!c.confirm_or_arm("commits.reset-hard", &first));
        assert!(!c.confirm_or_arm("commits.reset-hard", &second));
        assert_eq!(c.armed_sha(), Some(second.clone()));
        assert!(!c.confirm_or_arm("commits.reset-hard", &first));
        assert_eq!(
            c.armed_sha(),
            Some(first.clone()),
            "one slot: the question moved"
        );
    }

    #[test]
    fn a_cursor_move_a_wheel_and_a_refresh_disarm_the_history_arm() {
        let mut c = Commits::new(commits(20));
        with_height(&mut c, 5);
        let sha0 = c.commits()[0].sha.clone();

        assert!(!c.confirm_or_arm("commits.reset-hard", &sha0));
        c.down();
        assert!(!c.armed(), "a cursor move disarms");
        assert!(!c.confirm_or_arm("commits.reset-hard", &sha0));
        c.scroll_y(1);
        assert!(!c.armed(), "a moving wheel disarms");
        // A wheel at the edge moves nothing, so it spends nothing.
        c.to_top();
        assert!(!c.confirm_or_arm("commits.reset-hard", &sha0));
        c.scroll_y(-1);
        assert!(c.armed(), "a wheel at the edge did not move the list");
        c.replace(mixed_history());
        assert!(!c.armed(), "a refresh disarms");
        assert!(!c.confirm_or_arm("commits.reset-hard", &sha0));
        c.apply_query("engine");
        assert!(!c.armed(), "a changed filter disarms");
    }

    #[test]
    fn an_armed_commit_off_the_filtered_table_has_no_visible_position() {
        let mut c = Commits::new(mixed_history());
        with_height(&mut c, 10);
        let odd = c.commits()[1].sha.clone();
        c.apply_query("engine");
        assert_eq!(c.armed_position(), None);
        assert!(!c.confirm_or_arm("commits.reset-hard", &odd));
        assert_eq!(c.armed_position(), None, "filtered out: nowhere to tint");
        let even = c.commits()[0].sha.clone();
        assert!(!c.confirm_or_arm("commits.reset-hard", &even));
        assert_eq!(c.armed_position(), Some(0));
    }
}
