//! The one list model under every list pane — shared by every client.
//!
//! A pane is the same list underneath: rows flattened once per refresh, a
//! cursor that anchors by the row's identity across a refresh and a filter,
//! a `/` filter over a visible table, a two-press arm, paging and scrolling,
//! and the mouse gestures that move the cursor or the scrollbar but never
//! build a range. Written once here rather than once per pane per client:
//! each pane supplies its row type, the identity and arm target a row names,
//! and the text the filter indexes, and the model does the rest.
//!
//! A sectioned pane is the same list with headings: a heading is furniture
//! (no key, no arm target, never under the cursor), a filter keeps the
//! heading of every group that still has a match, and the counts a filter
//! note spells exclude headings. A section a row type marks foldable (its
//! heading and entries answering one [`Item::fold_id`]) folds away to its
//! heading for the session; every client of the list then navigates,
//! filters and anchors over the folded table without knowing a fold exists.

use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};

use gitten_core::list::{self, Armed};
use gitten_core::search::TextIndex;
use gitten_core::view::Viewport;

static NEXT_VERSION: AtomicU64 = AtomicU64::new(1);

/// One row of a pane list, and the arm type its pane confirms over.
pub trait Item<A> {
    /// What the keyboard follows across a refresh and a filter change.
    type Key: PartialEq;

    /// Whether this row is furniture — a heading over rows, not a place a
    /// verb can aim or the cursor can rest. Flat panes never have one.
    fn is_heading(&self) -> bool {
        false
    }

    /// The stable identity of the foldable section this row heads or
    /// belongs to: a heading and every entry under it answer the same id,
    /// so folding the section folds away all but its heading. `None` — the
    /// default, and every flat pane's answer — means the row can never be
    /// folded away. The id is a pane-local slug the list only ever compares
    /// and stores; what the sections *are* is the pane's business.
    fn fold_id(&self) -> Option<Cow<'_, str>> {
        None
    }

    /// This row's identity, owned so it can outlive the row it came from.
    /// Headings have none.
    fn key(&self) -> Option<Self::Key>;

    /// Whether this row carries `key` — the per-row half of the anchor search.
    fn has_key(&self, key: &Self::Key) -> bool;

    /// The plain text the filter indexes: every field a person reads,
    /// separated the way a row spells it. A client formats its own drawing
    /// from the raw row fields. Headings fold to the empty text.
    fn search_text(&self) -> Cow<'_, str>;

    /// The arm target a mouse landing on this row leaves standing, given
    /// whatever is armed now. Headings leave nothing standing.
    fn arm_target(&self, standing: Option<&A>) -> Option<A>;

    /// Whether the standing arm names this row, found per frame by borrow —
    /// no clone on the render path. Only sectioned panes ask.
    fn matches_arm(&self, _target: &A) -> bool {
        false
    }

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

/// A pane list: rows in sections or flat, the filter, the viewport and the
/// arm; knows nothing about keys or drawing.
pub struct List<R, A> {
    rows: Vec<R>,
    search: TextIndex,
    query: Option<String>,
    visible: Vec<usize>,
    /// Whether the loaded rows carry headings. A flat list stays on the
    /// plain indexed match path and never pays for heading retention.
    headings: bool,
    /// How many rows are selectable (not headings), and how many of those
    /// survive the standing filter. The status line and filter note read
    /// these without recounting per frame.
    total: usize,
    shown: usize,
    /// Whether the list was read at all. `false` after a failed read: the
    /// pane opens anyway and draws as unavailable, and the next successful
    /// refresh replaces it outright.
    available: bool,
    /// Fold identities whose entries are folded away to their heading, for
    /// the session of this list: a refresh keeps them, a filter respects
    /// them, and landing on a folded row (a match jump, a programmatic
    /// move) opens its section rather than resting somewhere invisible.
    collapsed: HashSet<String>,
    /// What [`List::version`] answers; 0 until the first read.
    version: u64,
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
    /// a state, not a failure. The cursor opens on the first row a verb can
    /// act on.
    pub fn from_rows(rows: Vec<R>) -> Self {
        let mut view = Viewport::new();
        view.set_len(rows.len());
        let mut this = Self {
            rows,
            search: TextIndex::new(Vec::<String>::new()),
            query: None,
            visible: Vec::new(),
            headings: false,
            total: 0,
            shown: 0,
            available: true,
            collapsed: HashSet::new(),
            version: 0,
            view,
            armed: Armed::new(),
            dragging: false,
        };
        this.reindex();
        this.settle(0);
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
            headings: false,
            total: 0,
            shown: 0,
            available: false,
            collapsed: HashSet::new(),
            version: 0,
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

    /// The shown positions as source indices, ascending.
    pub fn visible(&self) -> &[usize] {
        &self.visible
    }

    /// The shown positions as source indices, ascending — the branches
    /// pane's spelling of [`List::visible`].
    pub fn visible_indices(&self) -> &[usize] {
        &self.visible
    }

    fn reindex(&mut self) {
        self.search = TextIndex::new(self.rows.iter().map(Item::search_text));
        self.headings = self.rows.iter().any(Item::is_heading);
        self.total = self.rows.iter().filter(|row| !row.is_heading()).count();
        self.refilter();
    }

    /// Rebuilds the visible table from the rows, the standing filter and
    /// the folded sections — one walk for flat and sectioned lists alike.
    /// An entry shows when it matches the filter (every entry does, with
    /// none standing) and its section is not folded. A heading shows when
    /// an entry under it shows; a folded section with matches under it
    /// keeps its heading too, folded away to exactly that heading, so
    /// there is always a handle left to open it by. With no filter an
    /// entry-less heading shows as it always has.
    fn refilter(&mut self) {
        let has_query = self.query.is_some();
        let mut hits = match &self.query {
            None => Vec::new(),
            Some(q) => self.search.indices(q),
        }
        .into_iter();
        let mut next_hit = hits.next();
        let mut out = Vec::new();
        let mut shown = 0;
        let mut pending: Option<usize> = None;
        let mut pending_folded_match = false;
        let mut pending_had_entry = false;
        for (i, row) in self.rows.iter().enumerate() {
            if row.is_heading() {
                if let Some(heading) = pending.take() {
                    if pending_folded_match || (!has_query && !pending_had_entry) {
                        out.push(heading);
                    }
                }
                pending = Some(i);
                pending_folded_match = false;
                pending_had_entry = false;
                continue;
            }
            pending_had_entry = true;
            let matches = if has_query {
                let hit = next_hit == Some(i);
                if hit {
                    next_hit = hits.next();
                }
                hit
            } else {
                true
            };
            if !matches {
                continue;
            }
            if self.is_collapsed_row(row) {
                pending_folded_match = true;
                continue;
            }
            if let Some(heading) = pending.take() {
                out.push(heading);
            }
            out.push(i);
            shown += 1;
        }
        if let Some(heading) = pending.take() {
            if pending_folded_match || (!has_query && !pending_had_entry) {
                out.push(heading);
            }
        }
        self.visible = out;
        self.shown = shown;
        self.version = NEXT_VERSION.fetch_add(1, Ordering::Relaxed);
        self.view.set_len(self.visible.len());
    }

    /// Moves whenever the shown rows may have, and is never another list's:
    /// what a client keeps something it worked out from them by.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// Whether `row` sits in a section folded away to its heading.
    fn is_collapsed_row(&self, row: &R) -> bool {
        row.fold_id()
            .is_some_and(|id| self.collapsed.contains::<str>(id.as_ref()))
    }

    /// Whether the section named `fold_id` is folded away to its heading.
    pub fn fold_collapsed(&self, fold_id: &str) -> bool {
        self.collapsed.contains(fold_id)
    }

    /// Folds the section named `fold_id` away to its heading, or opens it
    /// again. The cursor stays on its row when the row survives, and walks
    /// to the next visible entry — or back to the previous one — when its
    /// own section folds away under it: the cursor is never left resting
    /// on a row nobody can see. An armed question over a row in the folded
    /// section dies with the fold.
    pub fn toggle_fold(&mut self, fold_id: &str) {
        let anchored = self.row_at(self.view.cursor()).and_then(Item::key);
        let source = self.visible.get(self.view.cursor()).copied();
        if !self.collapsed.remove(fold_id) {
            self.collapsed.insert(fold_id.to_string());
        }
        self.refilter();
        let drop_arm = self.armed.get().is_some_and(|target| {
            self.rows
                .iter()
                .any(|row| row.matches_arm(target) && self.is_collapsed_row(row))
        });
        if drop_arm {
            self.armed.disarm();
        }
        self.restore_cursor(anchored, source);
    }

    /// Opens a folded section, keeping the cursor on its row. A no-op when
    /// the section is open already.
    pub fn expand_fold(&mut self, fold_id: &str) {
        if !self.collapsed.remove(fold_id) {
            return;
        }
        let anchored = self.row_at(self.view.cursor()).and_then(Item::key);
        let source = self.visible.get(self.view.cursor()).copied();
        self.refilter();
        self.restore_cursor(anchored, source);
    }

    /// Opens `fold_id`'s section if it is folded, refiltering so its rows
    /// show; true when it was folded. The caller moving the cursor
    /// (`next_match`, `go_to_key`) places it afterwards, so no cursor
    /// restore happens here.
    fn expand_fold_id(&mut self, fold_id: &str) -> bool {
        if self.collapsed.remove(fold_id) {
            self.refilter();
            true
        } else {
            false
        }
    }

    /// Puts the cursor back on the row `key` names in the rebuilt visible
    /// table — the row the fold kept or took — or, when that row is gone
    /// from view, on the next entry after `source`, else the previous one,
    /// else wherever a settle from the top lands.
    fn restore_cursor(&mut self, key: Option<R::Key>, source: Option<usize>) {
        if let Some(key) = &key {
            let pos = self
                .visible
                .iter()
                .position(|&r| self.rows.get(r).is_some_and(|row| row.has_key(key)));
            if let Some(pos) = pos {
                self.view.go_to(pos);
                return;
            }
        }
        if let Some(src) = source {
            if let Some(pos) = self
                .visible
                .iter()
                .position(|&r| r > src && !self.rows[r].is_heading())
            {
                self.view.go_to(pos);
                return;
            }
            if let Some(pos) = self
                .visible
                .iter()
                .rposition(|&r| r < src && !self.rows[r].is_heading())
            {
                self.view.go_to(pos);
                return;
            }
        }
        if !self.visible.is_empty() {
            self.view.go_to(0);
            let from = self.view.cursor();
            self.settle(from);
        }
    }

    /// Whether the list was read at all.
    pub fn available(&self) -> bool {
        self.available
    }

    /// Whether there is no row at all.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many rows survive the standing filter, headings included.
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    /// How many selectable rows (not headings) the loaded list holds.
    pub fn total(&self) -> usize {
        self.total
    }

    // ----------------------------------------------------------------- search

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    pub fn filter_note(&self) -> Option<String> {
        list::filter_note(self.query.as_deref(), self.shown, self.total)
    }

    /// Sets the filter — once per keystroke, never anywhere else. The
    /// keyboard stays on its row: anchored by identity into the next result
    /// set wherever it survives, clamped when it does not, and settled off
    /// any heading the fallback left it on. A changed filter disarms a
    /// standing question.
    pub fn apply_query(&mut self, query: &str) {
        let next = list::normalize_query(query);
        if self.query == next {
            return;
        }
        let anchored = self.row_at(self.view.cursor()).and_then(Item::key);
        self.query = next;
        self.refilter();
        // The row the keyboard stays on is never folded away: a search
        // that keeps it in a folded section opens that section.
        if let Some(key) = &anchored {
            let fid = self
                .rows
                .iter()
                .find(|row| row.has_key(key))
                .and_then(|row| row.fold_id())
                .map(|id| id.into_owned());
            if let Some(fid) = fid {
                self.expand_fold_id(&fid);
            }
        }
        self.armed.disarm();
        let cursor = anchored
            .and_then(|key| {
                self.visible
                    .iter()
                    .position(|&r| self.rows.get(r).is_some_and(|row| row.has_key(&key)))
            })
            .unwrap_or_else(|| self.view.cursor().min(self.visible.len().saturating_sub(1)));
        self.view.go_to(cursor);
        let from = self.view.cursor();
        self.settle(from);
    }

    /// The next — or previous — matching row, wrapping over the matches
    /// (never a heading). A match in a folded section opens that section
    /// as the jump lands on it, so a search reaches rows a fold hid.
    /// With no filter standing it does nothing.
    pub fn next_match(&mut self, by: isize) {
        let Some(query) = self.query.clone() else {
            return;
        };
        let hits = self.search.indices(&query);
        if hits.is_empty() {
            return;
        }
        let cursor_source = self.visible.get(self.view.cursor()).copied();
        let idx = match hits.iter().position(|&r| Some(r) == cursor_source) {
            Some(i) => list::wrap_index(i, by, hits.len()),
            None if by.is_negative() => hits.len() - 1,
            None => 0,
        };
        let target = hits[idx];
        let fid = self.rows[target].fold_id().map(|id| id.into_owned());
        if let Some(fid) = fid {
            self.expand_fold_id(&fid);
        }
        let Some(at) = self.visible.iter().position(|&r| r == target) else {
            return;
        };
        self.armed.disarm();
        self.view.go_to(at);
    }

    /// Moves the cursor onto the row carrying `key`, opening its section
    /// first when the row is folded away — a selection placed on a row is
    /// never left invisible. False when no row carries the key, or the
    /// standing filter keeps it out of view even opened.
    pub fn go_to_key(&mut self, key: &R::Key) -> bool {
        let Some(source) = self.rows.iter().position(|row| row.has_key(key)) else {
            return false;
        };
        let fid = self.rows[source].fold_id().map(|id| id.into_owned());
        if let Some(fid) = fid {
            self.expand_fold_id(&fid);
        }
        let Some(at) = self.visible.iter().position(|&r| r == source) else {
            return false;
        };
        self.go_to(at);
        true
    }

    pub fn clear_search(&mut self) {
        self.apply_query("");
    }

    /// Swaps in a refreshed list, keeping the keyboard on its row by
    /// identity through the visible table. A refresh also says things moved:
    /// the arm is kept only while the row type says it still means something,
    /// and dies otherwise. A vanished anchor clamps and settles off any
    /// heading in the direction the cursor was travelling.
    pub fn replace_rows(&mut self, rows: Vec<R>) {
        self.armed.keep_if(|armed| R::arm_survives(armed, &rows));
        self.dragging = false;
        self.available = true;
        let old = self.view;
        let anchored = self.row_at(old.cursor()).and_then(Item::key);
        self.rows = rows;
        self.reindex();
        self.view.scroll_to(old.top());
        // The anchored row survives but folded away: opening its section
        // keeps the keyboard on a row it can see.
        if let Some(key) = &anchored {
            let hidden = !self
                .visible
                .iter()
                .any(|&r| self.rows.get(r).is_some_and(|row| row.has_key(key)));
            if hidden {
                let fid = self
                    .rows
                    .iter()
                    .find(|row| row.has_key(key))
                    .and_then(|row| row.fold_id())
                    .map(|id| id.into_owned());
                if let Some(fid) = fid {
                    self.expand_fold_id(&fid);
                }
            }
        }
        let cursor = anchored
            .and_then(|key| {
                self.visible
                    .iter()
                    .position(|&r| self.rows.get(r).is_some_and(|row| row.has_key(&key)))
            })
            .unwrap_or_else(|| old.cursor().min(self.visible.len().saturating_sub(1)));
        self.view.go_to(cursor);
        self.settle(old.cursor());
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

    /// The row the keyboard is on — `None` on an empty list, and on an
    /// unavailable one, which exposes no row to act on at all.
    pub fn current_row(&self) -> Option<&R> {
        if !self.available {
            return None;
        }
        self.row_at(self.view.cursor())
    }

    /// Moves the cursor off a heading it landed on, continuing from `from`'s
    /// side like [`Viewport::settle`]. A flat list has nothing to settle.
    pub fn settle(&mut self, from: usize) {
        if !self.headings || self.visible.is_empty() {
            return;
        }
        let at = self.view.cursor();
        let dir = if at >= from { 1 } else { -1 };
        let settled = list::settle_shown(&self.rows, &self.visible, R::is_heading, at, dir);
        if settled != at {
            self.view.go_to(settled);
        }
    }

    pub fn move_by(&mut self, by: isize) {
        let from = self.view.cursor();
        self.view.move_by(by);
        self.settle(from);
        self.armed.disarm();
    }

    pub fn down(&mut self) {
        self.move_by(1);
    }

    pub fn up(&mut self) {
        self.move_by(-1);
    }

    pub fn page(&mut self, pages: isize) {
        let from = self.view.cursor();
        self.view.page(pages);
        self.settle(from);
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
        self.settle(0);
        self.armed.disarm();
    }

    pub fn to_bottom(&mut self) {
        self.view.to_bottom();
        self.settle(self.visible.len().saturating_sub(1));
        self.armed.disarm();
    }

    /// Moves the cursor to a shown position and settles it off a heading.
    pub fn go_to(&mut self, shown: usize) {
        self.view.go_to(shown);
        let from = self.view.cursor();
        self.settle(from);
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
        let mut settled = self.view.cursor();
        if self.headings {
            let dir = if shown >= from { 1 } else { -1 };
            let at = self.view.cursor();
            settled = list::settle_shown(&self.rows, &self.visible, R::is_heading, at, dir);
            if settled != at {
                self.view.go_to(settled);
            }
        }
        self.disarm_if_row_moved(settled);
    }

    /// A click at a shown position — the files pane's spelling: the clicked
    /// row is compared with the arm by identity before a heading snaps the
    /// cursor to a neighbouring row, so a label click disarms and a file
    /// click keeps its own question.
    pub fn press_shown(&mut self, shown: usize) {
        let clicked = self
            .row_at(shown)
            .and_then(|row| row.arm_target(self.armed.get()));
        self.view.go_to(shown);
        if self.headings {
            let at = self.view.cursor();
            let settled = list::settle_shown(&self.rows, &self.visible, R::is_heading, at, 1);
            if settled != at {
                self.view.go_to(settled);
            }
        }
        self.armed.disarm_unless(clicked.as_ref());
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

    fn disarm_if_row_moved(&mut self, shown: usize) {
        let at = self
            .row_at(shown)
            .and_then(|row| row.arm_target(self.armed.get()));
        self.armed.disarm_unless(at.as_ref());
    }

    // ------------------------------------------------------------------ the arm

    pub fn armed(&self) -> Option<A>
    where
        A: Clone,
    {
        self.armed.get().cloned()
    }

    /// Whether a question is waiting for its second press, and what it names.
    pub fn armed_row(&self) -> Option<A>
    where
        A: Clone,
    {
        self.armed.get().cloned()
    }

    /// The shown position of the armed row, found per frame by borrow.
    pub fn armed_position(&self) -> Option<usize> {
        self.armed.position_in(
            self.visible.iter().map(|&d| &self.rows[d]),
            |row, target| row.matches_arm(target),
        )
    }

    /// The branches pane's spelling of [`List::armed_position`].
    pub fn armed_shown(&self) -> Option<usize> {
        self.armed_position()
    }

    /// The source position of the armed row, for a paint that walks rows.
    pub fn armed_source(&self) -> Option<usize> {
        self.armed
            .position_in(self.rows.iter(), |row, target| row.matches_arm(target))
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

        fn key(&self) -> Option<String> {
            Some(self.key.clone())
        }

        fn has_key(&self, key: &String) -> bool {
            &self.key == key
        }

        fn search_text(&self) -> Cow<'_, str> {
            Cow::Owned(format!("{}  {}", self.key, self.text))
        }

        fn arm_target(&self, _standing: Option<&String>) -> Option<String> {
            Some(self.key.clone())
        }
    }

    /// A sectioned row: `Heading` rows are furniture, entries searchable by
    /// their text and keyed by it.
    enum TestItem {
        Heading,
        Entry(&'static str),
    }

    impl Item<String> for TestItem {
        type Key = String;

        fn is_heading(&self) -> bool {
            matches!(self, TestItem::Heading)
        }

        fn key(&self) -> Option<String> {
            match self {
                TestItem::Heading => None,
                TestItem::Entry(key) => Some((*key).into()),
            }
        }

        fn has_key(&self, key: &String) -> bool {
            matches!(self, TestItem::Entry(k) if *k == key)
        }

        fn search_text(&self) -> Cow<'_, str> {
            match self {
                TestItem::Heading => Cow::Borrowed(""),
                TestItem::Entry(text) => Cow::Borrowed(*text),
            }
        }

        fn arm_target(&self, _standing: Option<&String>) -> Option<String> {
            match self {
                TestItem::Heading => None,
                TestItem::Entry(key) => Some((*key).into()),
            }
        }

        fn matches_arm(&self, target: &String) -> bool {
            matches!(self, TestItem::Entry(key) if *key == target)
        }
    }

    fn sectioned() -> List<TestItem, String> {
        List::from_rows(vec![
            TestItem::Heading,
            TestItem::Entry("alpha"),
            TestItem::Entry("beta"),
            TestItem::Heading,
            TestItem::Entry("origin/gamma"),
        ])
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

    #[test]
    fn headings_are_furniture_filter_keeps_them_and_counts_only_entries() {
        let mut v = sectioned();
        v.set_height(6);
        assert_eq!(v.cursor(), 1, "opens past the first heading");
        assert_eq!(
            v.current_row().map(TestItem::key),
            Some(Some("alpha".into()))
        );
        v.down();
        assert_eq!(v.cursor(), 2);
        v.down();
        assert_eq!(v.cursor(), 4, "skipped the REMOTE heading");
        v.up();
        assert_eq!(v.cursor(), 2, "skipped it upward too");
        v.to_top();
        assert_eq!(v.cursor(), 1);
        v.to_bottom();
        assert_eq!(v.cursor(), 4);
        v.page(-1);
        v.page(1);
        v.scroll_y(2);
        assert!(!v.current_row().is_some_and(TestItem::is_heading));

        v.to_top();
        v.apply_query("gamma");
        assert_eq!(v.visible(), &[3, 4]);
        assert_eq!(v.filter_note().as_deref(), Some("1/3"));
        assert_eq!(v.total(), 3);
        assert_eq!(
            v.cursor(),
            1,
            "the heading is kept but never under the cursor"
        );
        assert_eq!(
            v.current_row().map(TestItem::key),
            Some(Some("origin/gamma".into()))
        );
        v.clear_search();
        assert_eq!(v.visible_len(), 5);
        assert_eq!(v.query(), None);
    }

    #[test]
    fn a_sectioned_refresh_anchors_through_the_visible_table() {
        let mut v = sectioned();
        v.set_height(6);
        v.apply_query("o"); // alpha? no; origin/gamma yes; beta no? beta has no o
                            // Only origin/gamma matches, with its REMOTE heading shown first.
        assert_eq!(v.visible(), &[3, 4]);
        v.down();
        assert_eq!(v.cursor(), 1);
        assert_eq!(
            v.current_row().map(TestItem::key),
            Some(Some("origin/gamma".into()))
        );
        v.replace_rows(vec![
            TestItem::Heading,
            TestItem::Entry("alpha"),
            TestItem::Entry("beta"),
            TestItem::Heading,
            TestItem::Entry("origin/gamma"),
        ]);
        assert_eq!(
            v.current_row().map(TestItem::key),
            Some(Some("origin/gamma".into()))
        );
    }

    /// A foldable row: a heading and its entries answering one fold id.
    enum FoldItem {
        Heading(&'static str),
        Entry(&'static str, &'static str),
    }

    impl Item<String> for FoldItem {
        type Key = String;

        fn is_heading(&self) -> bool {
            matches!(self, FoldItem::Heading(_))
        }

        fn fold_id(&self) -> Option<Cow<'_, str>> {
            match self {
                FoldItem::Heading(section) => Some(Cow::Borrowed(section)),
                FoldItem::Entry(section, _) => Some(Cow::Borrowed(section)),
            }
        }

        fn key(&self) -> Option<String> {
            match self {
                FoldItem::Heading(_) => None,
                FoldItem::Entry(_, key) => Some((*key).into()),
            }
        }

        fn has_key(&self, key: &String) -> bool {
            matches!(self, FoldItem::Entry(_, k) if *k == key.as_str())
        }

        fn search_text(&self) -> Cow<'_, str> {
            match self {
                FoldItem::Heading(_) => Cow::Borrowed(""),
                FoldItem::Entry(_, text) => Cow::Borrowed(text),
            }
        }

        fn arm_target(&self, _standing: Option<&String>) -> Option<String> {
            match self {
                FoldItem::Heading(_) => None,
                FoldItem::Entry(_, key) => Some((*key).into()),
            }
        }

        fn matches_arm(&self, target: &String) -> bool {
            matches!(self, FoldItem::Entry(_, key) if *key == target.as_str())
        }
    }

    fn foldable() -> List<FoldItem, String> {
        List::from_rows(vec![
            FoldItem::Heading("a"),
            FoldItem::Entry("a", "alpha"),
            FoldItem::Entry("a", "beta"),
            FoldItem::Heading("b"),
            FoldItem::Entry("b", "gamma"),
        ])
    }

    fn on_key(v: &List<FoldItem, String>) -> Option<String> {
        v.current_row().and_then(FoldItem::key)
    }

    #[test]
    fn folding_a_section_leaves_its_heading_and_moves_a_cursor_it_held() {
        let mut v = foldable();
        v.set_height(6);
        assert_eq!(on_key(&v).as_deref(), Some("alpha"));

        // Folding the section under the cursor walks it to the next entry.
        v.toggle_fold("a");
        assert!(v.fold_collapsed("a"));
        assert_eq!(v.visible(), &[0, 3, 4], "folded to its heading");
        assert_eq!(on_key(&v).as_deref(), Some("gamma"));
        // Navigation skips the folded rows entirely.
        v.to_top();
        assert_eq!(on_key(&v).as_deref(), Some("gamma"));
        v.up();
        assert_eq!(
            on_key(&v).as_deref(),
            Some("gamma"),
            "no way up into a fold"
        );

        // Folding the last section walks the cursor back to what shows.
        v.toggle_fold("b");
        assert_eq!(v.visible(), &[0, 3]);
        assert_eq!(v.current_row().map(FoldItem::is_heading), Some(true));

        // Opening again keeps the cursor where it can rest.
        v.expand_fold("a");
        assert!(!v.fold_collapsed("a"));
        assert_eq!(v.visible(), &[0, 1, 2, 3]);
        assert!(!v.current_row().is_some_and(FoldItem::is_heading));
    }

    #[test]
    fn landing_on_a_folded_row_opens_its_section() {
        let mut v = foldable();
        v.set_height(6);
        v.toggle_fold("a");
        assert_eq!(on_key(&v).as_deref(), Some("gamma"));

        // A programmatic move onto a folded row opens its section.
        assert!(v.go_to_key(&"beta".to_string()));
        assert!(!v.fold_collapsed("a"));
        assert_eq!(on_key(&v).as_deref(), Some("beta"));
        assert!(!v.go_to_key(&"absent".to_string()));
        assert_eq!(on_key(&v).as_deref(), Some("beta"));

        // A search jump onto a folded match opens its section too: the
        // folded match still hides its row but keeps its heading.
        v.toggle_fold("a");
        v.apply_query("alph");
        assert_eq!(v.visible(), &[0], "the folded heading over a hidden match");
        v.next_match(1);
        assert!(!v.fold_collapsed("a"));
        assert_eq!(v.visible(), &[0, 1]);
        assert_eq!(on_key(&v).as_deref(), Some("alpha"));
    }

    #[test]
    fn folding_disarms_a_question_over_a_folded_row_and_survives_refresh() {
        let mut v = foldable();
        v.set_height(6);
        assert!(!v.confirm_or_arm("alpha".to_string()));
        v.toggle_fold("a");
        assert_eq!(v.armed_row(), None, "the armed row folded away");

        v.replace_rows(vec![
            FoldItem::Heading("a"),
            FoldItem::Entry("a", "alpha"),
            FoldItem::Entry("a", "beta"),
            FoldItem::Heading("b"),
            FoldItem::Entry("b", "gamma"),
        ]);
        assert!(v.fold_collapsed("a"), "a refresh keeps the fold");
        assert_eq!(v.visible(), &[0, 3, 4]);
        assert_eq!(on_key(&v).as_deref(), Some("gamma"));
    }
}
