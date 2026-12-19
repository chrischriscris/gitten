//! The one flat-list model under every list pane — shared by every client.
//!
//! A pane is the same list underneath: rows flattened once per refresh, a
//! cursor that anchors by the row's identity across a refresh and a filter,
//! a `/` filter over a visible table, a two-press arm, paging and scrolling,
//! and the mouse gestures that move the cursor or the scrollbar but never
//! build a range. Written once here rather than once per pane per client:
//! each pane supplies its row type, the identity and arm target a row names,
//! and the text the filter indexes, and the model does the rest.

use gitten_core::list::{self, Armed};
use gitten_core::search::TextIndex;
use gitten_core::view::Viewport;

/// One row of a flat pane list, and the arm type its pane confirms over.
pub trait Item<A> {
    /// What the keyboard follows across a refresh and a filter change.
    type Key: PartialEq;

    /// This row's identity, owned so it can outlive the row it came from.
    fn key(&self) -> Self::Key;

    /// Whether this row carries `key` — the per-row half of the anchor search.
    fn has_key(&self, key: &Self::Key) -> bool;

    /// The plain text the filter indexes: every field a person reads,
    /// separated the way a row spells it. A client formats its own drawing
    /// from the raw row fields.
    fn search_text(&self) -> String;

    /// The arm target a mouse landing on this row leaves standing, given
    /// whatever is armed now.
    fn arm_target(&self, standing: Option<&A>) -> A;

    /// Whether a standing arm survives a refresh that produced `rows`. A
    /// refresh disarms by default; the worktrees pane keeps a force upgrade
    /// while its row does.
    fn arm_survives(_armed: &A, _rows: &[Self]) -> bool
    where
        Self: Sized,
    {
        false
    }
}

/// A flat pane list.
///
/// Holds the rows, the filter, the viewport and the arm; knows nothing about
/// keys or drawing.
pub struct List<R, A> {
    rows: Vec<R>,
    search: TextIndex,
    query: Option<String>,
    visible: Vec<usize>,
    /// Whether the list was read at all. `false` after a failed read: the
    /// pane opens anyway and draws as unavailable, and the next successful
    /// refresh replaces it outright.
    available: bool,
    /// The cursor, the top row and the height. Shared with every client.
    pub view: Viewport,
    /// The target awaiting its second press. One slot — the shared [`Armed`];
    /// arming a different row moves the question, never queues two. Killed by
    /// any cursor move, any moving scroll, any mouse row change and any
    /// refresh (unless the row type says the arm survives one).
    pub armed: Armed<A>,
    dragging: bool,
}

impl<R: Item<A>, A: PartialEq> List<R, A> {
    /// A successfully read list. An empty vector is one too — emptiness is
    /// a state, not a failure.
    pub fn from_rows(rows: Vec<R>) -> Self {
        let mut view = Viewport::new();
        view.set_len(rows.len());
        let mut this = Self {
            rows,
            search: TextIndex::new(Vec::<String>::new()),
            query: None,
            visible: Vec::new(),
            available: true,
            view,
            armed: Armed::new(),
            dragging: false,
        };
        this.reindex();
        this
    }

    /// The pane after a failed read: honest emptiness that is *not* the empty
    /// line, no row to act on, and recoverable — the next successful refresh
    /// replaces it outright.
    pub fn unavailable() -> Self {
        Self {
            rows: Vec::new(),
            search: TextIndex::new(Vec::<String>::new()),
            query: None,
            visible: Vec::new(),
            available: false,
            view: Viewport::new(),
            armed: Armed::new(),
            dragging: false,
        }
    }

    /// The row at a shown position — through the visible table, so a filtered
    /// list addresses what is on screen.
    pub fn row_at(&self, shown: usize) -> Option<&R> {
        list::shown(&self.rows, &self.visible, shown)
    }

    /// Every row as loaded, unfiltered — what a pane-wide lookup by a
    /// stable identity (a commit, a path) reads.
    pub fn rows(&self) -> &[R] {
        &self.rows
    }

    fn reindex(&mut self) {
        self.search = TextIndex::new(self.rows.iter().map(|row| row.search_text()));
        self.refilter();
    }

    fn refilter(&mut self) {
        self.visible = match &self.query {
            Some(q) => self.search.indices(q),
            None => list::identity(&self.rows),
        };
        self.view.set_len(self.visible.len());
    }

    /// Whether the list was read at all.
    pub fn available(&self) -> bool {
        self.available
    }

    /// Whether there is no row at all.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many rows survive the standing filter.
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    // ----------------------------------------------------------------- search

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    pub fn filter_note(&self) -> Option<String> {
        list::filter_note(self.query.as_deref(), self.visible.len(), self.rows.len())
    }

    /// Sets the filter — once per keystroke, never anywhere else. The
    /// keyboard stays on its row: anchored by identity into the next result
    /// set wherever it survives, clamped when it does not. An arm dies with a
    /// result set that changed, like any other refresh.
    pub fn apply_query(&mut self, query: &str) {
        let next = list::normalize_query(query);
        if self.query == next {
            return;
        }
        let anchored = self.row_at(self.view.cursor()).map(Item::key);
        self.query = next;
        self.refilter();
        self.armed.disarm();
        let cursor = anchored
            .and_then(|key| {
                self.visible
                    .iter()
                    .position(|&r| self.rows.get(r).is_some_and(|row| row.has_key(&key)))
            })
            .unwrap_or_else(|| self.view.cursor());
        self.view.go_to(cursor);
    }

    pub fn next_match(&mut self, by: isize) {
        if self.query.is_none() || self.visible.is_empty() {
            return;
        }
        let at = list::wrap_index(self.view.cursor(), by, self.visible.len());
        self.armed.disarm();
        self.view.go_to(at);
    }

    pub fn clear_search(&mut self) {
        self.apply_query("");
    }

    /// Swaps in a refreshed list, keeping the keyboard on its row by
    /// identity. A refresh also says things moved: the arm is kept only while
    /// the row type says it still means something, and dies otherwise.
    pub fn replace_rows(&mut self, rows: Vec<R>) {
        self.armed.keep_if(|armed| R::arm_survives(armed, &rows));
        self.dragging = false;
        self.available = true;
        let (cursor, top) = (self.view.cursor(), self.view.top());
        let anchored = self.rows.get(cursor).map(Item::key);
        self.rows = rows;
        self.reindex();
        self.view.scroll_to(top);
        let at = anchored
            .and_then(|key| {
                self.visible
                    .iter()
                    .position(|&r| self.rows.get(r).is_some_and(|row| row.has_key(&key)))
            })
            .unwrap_or_else(|| cursor.min(self.visible.len().saturating_sub(1)));
        self.view.go_to(at);
    }

    // ------------------------------------------------------------- the viewport

    pub fn set_scrolloff(&mut self, rows: usize) {
        self.view.set_scrolloff(rows);
    }

    pub fn set_height(&mut self, height: usize) {
        self.view.set_height(height);
    }

    /// The row the keyboard is on — `None` on an empty list, and on an
    /// unavailable one, which exposes no row to act on at all.
    pub fn current_row(&self) -> Option<&R> {
        if !self.available {
            return None;
        }
        self.row_at(self.view.cursor())
    }

    pub fn move_by(&mut self, by: isize) {
        self.armed.disarm();
        self.view.move_by(by);
    }

    pub fn down(&mut self) {
        self.move_by(1);
    }

    pub fn up(&mut self) {
        self.move_by(-1);
    }

    pub fn page(&mut self, pages: isize) {
        self.armed.disarm();
        self.view.page(pages);
    }

    pub fn scroll_y(&mut self, by: isize) {
        let before = self.view.top();
        self.view.pan_by(by);
        if self.view.top() != before {
            self.armed.disarm();
        }
    }

    pub fn to_top(&mut self) {
        self.armed.disarm();
        self.view.to_top();
    }

    pub fn to_bottom(&mut self) {
        self.armed.disarm();
        self.view.to_bottom();
    }

    // ---------------------------------------------------------------- the mouse

    /// A press at a row offset inside the pane.
    pub fn press(&mut self, row: usize) {
        let Some(index) = self.view.row_at(row) else {
            return;
        };
        self.view.go_to(index);
        self.disarm_if_row_moved(index);
    }

    /// A drag to a signed row offset inside the pane.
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
        self.disarm_if_row_moved(index);
    }

    pub fn release(&mut self) {
        self.dragging = false;
    }

    fn disarm_if_row_moved(&mut self, index: usize) {
        let at = self
            .row_at(index)
            .map(|row| row.arm_target(self.armed.get()));
        self.armed.disarm_unless(at.as_ref());
    }

    // ------------------------------------------------------------------ the arm

    pub fn armed(&self) -> Option<A>
    where
        A: Clone,
    {
        self.armed.get().cloned()
    }

    /// Arms — or spends — the question on `target`. First call stores and
    /// returns false: ask, don't act. A second call on the same target clears
    /// the arm and returns true: act.
    pub fn confirm_or_arm(&mut self, target: A) -> bool
    where
        A: PartialEq,
    {
        self.armed.confirm_or_arm(target)
    }

    /// Arms `target` unconditionally — the worktrees pane's force upgrade.
    pub fn arm(&mut self, target: A) {
        self.armed.arm(target);
    }

    /// Drops the question, whatever it was about.
    pub fn disarm(&mut self) {
        self.armed.disarm();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq)]
    struct TestRow {
        key: String,
        text: String,
    }

    impl TestRow {
        fn new(key: &str, text: &str) -> Self {
            Self {
                key: key.into(),
                text: text.into(),
            }
        }
    }

    impl Item<String> for TestRow {
        type Key = String;

        fn key(&self) -> String {
            self.key.clone()
        }

        fn has_key(&self, key: &String) -> bool {
            &self.key == key
        }

        fn search_text(&self) -> String {
            format!("{}  {}", self.key, self.text)
        }

        fn arm_target(&self, _standing: Option<&String>) -> String {
            self.key.clone()
        }
    }

    #[test]
    fn a_refresh_that_removes_the_selected_row_keeps_the_cursor_in_range() {
        let mut v = List::<TestRow, String>::from_rows(vec![
            TestRow::new("origin", "one.example"),
            TestRow::new("fork", "two.example"),
            TestRow::new("mirror", "three.example"),
        ]);
        v.set_height(6);
        v.view.go_to(2);
        v.replace_rows(vec![TestRow::new("origin", "one.example")]);
        assert_eq!(v.view.cursor(), 0);
        assert_eq!(
            v.current_row().map(|r| r.key.as_str()),
            Some("origin"),
            "the cursor clamps onto what survives"
        );
        v.replace_rows(Vec::new());
        assert_eq!(v.view.cursor(), 0);
        assert_eq!(v.current_row(), None);
        assert_eq!(v.visible_len(), 0);
    }
}
