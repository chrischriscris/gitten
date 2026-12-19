//! The working tree, as a sectioned list — shared by every client.
//!
//! One model under both files panes: [`Status`] flattened into section
//! headings and file rows once per refresh, a cursor that never rests on a
//! heading and anchors by `(section, path)` across a refresh and a filter, a
//! `/` filter that keeps the non-empty section headings over its matches, a
//! two-press discard arm, and the target getters the shared repository verbs
//! ask for. Each row carries the raw [`PathBytes`] a verb aims at beside the
//! display strings and the directory split computed once at flatten.
//!
//! The stage fractions, the per-path hunk counts, the staged summary and the
//! optional directory-grouped projection are pure data derived here too, so
//! a client that draws them does not derive a second answer. Colours and
//! wording stay in the clients: the terminal inks a row by its mark and the
//! window by its section.

use gitten_core::groups::StageFraction;
use gitten_core::list::{self, conflict_letters, Armed, Mark};
use gitten_core::search::TextIndex;
use gitten_core::status::{PathBytes, Status};
use gitten_core::view::Viewport;
use std::collections::{HashMap, HashSet};

/// One flat row of the pane: a section heading or one file.
///
/// Flattened once per refresh — never per frame. Everything a draw needs that
/// costs allocation (the lossy path text, the directory split, the rename
/// arrow, the spelled-out count) is computed at flatten time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// A group heading, drawn only because the group under it is non-empty.
    Heading {
        /// Which group.
        section: Section,
        /// How many files are in the group, spelled out once.
        count: String,
    },
    /// One file of the working tree.
    File(FileEntry),
}

impl Entry {
    /// Whether this row is furniture — a heading over rows, not a place a
    /// verb can aim or the cursor can rest.
    pub fn is_heading(&self) -> bool {
        matches!(self, Entry::Heading { .. })
    }
}

/// One file of the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Which group it sits under — what a verb needs to know where its work
    /// goes, and half of the refresh anchor.
    pub section: Section,
    /// The addressing form, byte for byte. Never decoded in place.
    pub path: PathBytes,
    /// The display form, decoded lossily once at flatten.
    pub path_text: String,
    /// The display form cut at its last slash — directory (with the slash)
    /// and filename — so a client draws the two inks without splitting or
    /// copying per frame. [`gitten_core::path::split_dir_name`]'s cut, the
    /// same one the diff header makes.
    pub dir: String,
    pub name: String,
    /// What a rename moved it from, arrow baked in once; `None` otherwise.
    pub renamed_from: Option<String>,
    /// What happened to it — the letter's meaning; the colour is the client's.
    pub mark: Mark,
    /// The letter(s) themselves, git's own spelling: `A`, `M`, `UU`, `?`.
    pub letters: &'static str,
    /// How much of this path the index holds, decided once at flatten from
    /// the hunk counts the refresh read — never per frame. Staged rows are
    /// `Full` by section; unstaged twins read their `(staged, total)`; rows
    /// with no count behind them are `Unstaged`, the file-level truth the
    /// counts refine.
    pub fraction: StageFraction,
    /// Where this row sits among the pane's files, from one — what a status
    /// line can say without counting anything per frame.
    pub n: usize,
}

/// One staged path for the inspector's summary: where it is, what to call
/// it, and how many of its hunks the index holds out of how many the refresh
/// counted. `(0, 0)` is a skipped side read, not an empty stage — the row
/// still lists, because the status read said the file is staged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedFile {
    pub dir: String,
    pub name: String,
    pub path_text: String,
    pub hunks: (u32, u32),
}

/// The four questions a status panel asks, in draw order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Staged,
    Unstaged,
    Untracked,
    Conflicts,
}

impl Section {
    /// The lowercase spelling the tests outline rows with.
    #[cfg(test)]
    pub fn name(self) -> &'static str {
        match self {
            Section::Staged => "staged",
            Section::Unstaged => "unstaged",
            Section::Untracked => "untracked",
            Section::Conflicts => "conflicts",
        }
    }

    /// The heading drawn over the group, in the caps the design gives it.
    /// Static, so the row's frame spells nothing.
    pub fn label(self) -> &'static str {
        match self {
            Section::Staged => "STAGED",
            Section::Unstaged => "UNSTAGED",
            Section::Untracked => "UNTRACKED",
            Section::Conflicts => "CONFLICTS",
        }
    }

    /// Draw order — [`Status`]'s own listing order, oldest question first.
    pub fn all() -> [Section; 4] {
        [
            Section::Staged,
            Section::Unstaged,
            Section::Untracked,
            Section::Conflicts,
        ]
    }
}

/// The whole working tree flattened to rows, plus the title-strip line. Pure —
/// this is the unit-tested half of a refresh.
pub struct Prepared {
    pub rows: Vec<Entry>,
    /// The title-strip line: who we are and how much changed.
    pub label: String,
    /// The distinct-path count the label spells, kept so the pane can hand it
    /// to the header without recounting.
    pub changed: usize,
    /// Per-path `(staged, total)` hunk counts, by raw path bytes — the
    /// inspector's staged summary and the status bar's staged total read
    /// this rather than re-reading the repository.
    pub counts: HashMap<Vec<u8>, (u32, u32)>,
}

/// Flattens a status into display rows: one heading per non-empty section,
/// then that section's files, in [`Section::all`] order.
///
/// `counts` is the refresh's per-path `(staged, total)` hunk map — see
/// [`Prepared::counts`]. A staged row is `Full` by section (the row *is* the
/// staged side); an unstaged twin reads its pair and derives
/// [`StageFraction`]; anything without a count behind it is file-level
/// `Unstaged`, which is the truth before any side was read.
pub fn flatten(status: &Status, counts: &HashMap<Vec<u8>, (u32, u32)>) -> Vec<Entry> {
    use Entry::*;
    let fraction = |section: Section, path: &PathBytes| match section {
        Section::Staged => match counts.get(path.as_bytes()) {
            Some(&(staged, _)) => StageFraction::Full { total: staged },
            None => StageFraction::Full { total: 0 },
        },
        Section::Unstaged => match counts.get(path.as_bytes()) {
            Some(&(staged, total)) => gitten_core::groups::stage_fraction(staged, total),
            None => StageFraction::Unstaged { total: 0 },
        },
        Section::Untracked | Section::Conflicts => StageFraction::Unstaged { total: 0 },
    };
    let mut rows = Vec::new();
    for section in Section::all() {
        let files: Vec<FileEntry> = match section {
            Section::Staged => status
                .staged
                .iter()
                .map(|e| {
                    let mark = Mark::of(e.change);
                    file(
                        section,
                        &e.path,
                        e.old_path.as_ref(),
                        mark,
                        mark.letter(),
                        fraction(section, &e.path),
                    )
                })
                .collect(),
            Section::Unstaged => status
                .unstaged
                .iter()
                .map(|e| {
                    let mark = Mark::of(e.change);
                    file(
                        section,
                        &e.path,
                        None,
                        mark,
                        mark.letter(),
                        fraction(section, &e.path),
                    )
                })
                .collect(),
            Section::Untracked => status
                .untracked
                .iter()
                .map(|e| {
                    file(
                        section,
                        &e.path,
                        None,
                        Mark::Untracked,
                        "?",
                        fraction(section, &e.path),
                    )
                })
                .collect(),
            Section::Conflicts => status
                .conflicts
                .iter()
                .map(|e| {
                    file(
                        section,
                        &e.path,
                        None,
                        Mark::Conflict,
                        conflict_letters(e.state),
                        fraction(section, &e.path),
                    )
                })
                .collect(),
        };
        if files.is_empty() {
            continue;
        }
        rows.push(Heading {
            section,
            count: files.len().to_string(),
        });
        rows.extend(files.into_iter().map(File));
    }
    let mut n = 0;
    for row in &mut rows {
        if let Entry::File(f) = row {
            n += 1;
            f.n = n;
        }
    }
    rows
}

fn file(
    section: Section,
    path: &PathBytes,
    old_path: Option<&PathBytes>,
    mark: Mark,
    letters: &'static str,
    fraction: StageFraction,
) -> FileEntry {
    let path_text = path.to_string_lossy().into_owned();
    let (dir, name) = gitten_core::path::split_dir_name(&path_text);
    FileEntry {
        section,
        path: path.clone(),
        dir: dir.to_string(),
        name: name.to_string(),
        path_text,
        renamed_from: old_path.map(|p| format!("← {}", p.to_string_lossy())),
        mark,
        letters,
        fraction,
        n: 0,
    }
}

/// [`flatten`] plus what the title strip says about it.
///
/// The count is **distinct paths**: one file edited, staged and edited again
/// sits in two lists and is still one change to a person.
pub fn prepare(status: &Status, describe: &str, counts: HashMap<Vec<u8>, (u32, u32)>) -> Prepared {
    let rows = flatten(status, &counts);
    let mut seen = HashSet::new();
    let changed = rows
        .iter()
        .filter_map(|r| match r {
            Entry::File(f) => Some(f),
            _ => None,
        })
        .filter(|f| seen.insert(&f.path))
        .count();
    Prepared {
        rows,
        label: list::label(describe, [format!("{changed} changed")]),
        changed,
        counts,
    }
}

fn is_heading(e: &Entry) -> bool {
    e.is_heading()
}

/// What a query can match: a file's whole shown path — dir plus name, the
/// string the row draws. A heading folds to empty so a non-empty query never
/// names one; it survives a filter only while a file under it does.
fn entry_text(e: &Entry) -> &str {
    match e {
        Entry::File(f) => &f.path_text,
        Entry::Heading { .. } => "",
    }
}

fn settle_view(rows: &[Entry], visible: &[usize], view: &mut Viewport, from: usize) {
    view.settle(from, |i| {
        list::selectable_shown(rows, visible, is_heading, i)
    });
}

/// One row of the directory-grouped projection: a directory heading, or one
/// file addressed by its position in the pane's `visible` index — the same
/// space the cursor, the anchor and the filter already address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GroupedRow {
    /// A directory label, drawn once over its files, with the file count
    /// spelled out at build time like every other heading.
    Heading { dir: String, count: String },
    /// One file: its position in `visible`.
    File { visible: usize },
}

/// The directory-grouped projection of the shown rows: directory headings
/// with one row per file beneath, built once per refresh or filter change —
/// never per frame.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct GroupedRows {
    pub rows: Vec<GroupedRow>,
    /// Visible position to grouped row, for the cursor follow. `None` on
    /// heading positions, which own no cursor.
    pub by_visible: Vec<Option<usize>>,
}

impl GroupedRows {
    /// The grouped row holding the cursor's visible position, if it names a
    /// file — what a sidebar scrolls to after a keyboard move.
    pub fn cursor_row(&self, visible_cursor: usize) -> Option<usize> {
        self.by_visible.get(visible_cursor).copied().flatten()
    }
}

/// Builds the grouped projection: the visible files gathered under their
/// directory in first-appearance order. Section order inside a directory
/// falls out of `visible`'s own order, and a path sitting in staged *and*
/// unstaged keeps both rows under the one heading — twins stay distinct
/// because every row still names its `(section, path)`.
///
/// The cut is [`gitten_core::path::split_dir_name`]'s, made once at flatten
/// into [`FileEntry::dir`] — nothing is re-split here.
fn build_grouped(rows: &[Entry], visible: &[usize]) -> GroupedRows {
    let mut order: Vec<&str> = Vec::new();
    let mut members: Vec<Vec<usize>> = Vec::new();
    for (vp, &d) in visible.iter().enumerate() {
        let Some(Entry::File(f)) = rows.get(d) else {
            continue;
        };
        match order.iter().position(|dir| *dir == f.dir.as_str()) {
            Some(i) => members[i].push(vp),
            None => {
                order.push(&f.dir);
                members.push(vec![vp]);
            }
        }
    }
    let mut out = Vec::new();
    let mut by_visible: Vec<Option<usize>> = vec![None; visible.len()];
    for (dir, vps) in order.into_iter().zip(members) {
        out.push(GroupedRow::Heading {
            dir: dir.to_string(),
            count: vps.len().to_string(),
        });
        for vp in vps {
            by_visible[vp] = Some(out.len());
            out.push(GroupedRow::File { visible: vp });
        }
    }
    GroupedRows {
        rows: out,
        by_visible,
    }
}

fn derive_summary(
    rows: &[Entry],
    counts: &HashMap<Vec<u8>, (u32, u32)>,
) -> (Vec<StagedFile>, (u32, u32)) {
    let staged = rows
        .iter()
        .filter_map(|row| match row {
            Entry::File(f) if f.section == Section::Staged => Some(StagedFile {
                dir: f.dir.clone(),
                name: f.name.clone(),
                path_text: f.path_text.clone(),
                hunks: counts.get(f.path.as_bytes()).copied().unwrap_or((0, 0)),
            }),
            _ => None,
        })
        .collect();
    let (mut staged_hunks, mut total_hunks) = (0u32, 0u32);
    for &(staged, total) in counts.values() {
        staged_hunks = staged_hunks.saturating_add(staged);
        total_hunks = total_hunks.saturating_add(total);
    }
    (staged, (staged_hunks, total_hunks))
}

/// The working-tree pane model: flattened rows, a viewport, the standing
/// filter, the discard arm and the pure derived data a client draws beside
/// the rows.
pub struct Files {
    rows: Vec<Entry>,
    /// Every row's search text, folded once at load — headings fold to the
    /// empty text, so a non-empty query can never name one.
    search: TextIndex,
    query: Option<String>,
    /// Which source rows the viewport can see, ascending. Unfiltered it is
    /// `0..len`; filtered it is the matching files plus the heading of every
    /// group that still has one.
    visible: Vec<usize>,
    /// Whether the rows came from a successful status read. `false` after a
    /// failed read: the pane opens anyway and draws as unavailable, and the
    /// next successful refresh replaces it outright.
    available: bool,
    /// The cursor, the top row and the height. Shared with every client.
    pub view: Viewport,
    /// The target awaiting its second press. One slot — the shared [`Armed`];
    /// arming a different row moves the question, never queues two.
    pub armed: Armed<(Section, PathBytes)>,
    changed: usize,
    total_files: usize,
    shown_files: usize,
    counts: HashMap<Vec<u8>, (u32, u32)>,
    staged: Vec<StagedFile>,
    hunks: (u32, u32),
    grouped: Option<GroupedRows>,
}

impl Files {
    /// A successfully read tree. Empty is a state, not a failure.
    pub fn new(prepared: Prepared) -> Self {
        Self::build(prepared, false)
    }

    /// A successfully read tree with the directory-grouped projection built
    /// beside the rows — for a client whose sidebar draws it.
    pub fn with_grouped(prepared: Prepared) -> Self {
        Self::build(prepared, true)
    }

    fn build(prepared: Prepared, want_grouped: bool) -> Self {
        let Prepared {
            rows,
            label: _,
            changed,
            counts,
        } = prepared;
        let total_files = rows.iter().filter(|r| matches!(r, Entry::File(_))).count();
        let (staged, hunks) = derive_summary(&rows, &counts);
        let search = TextIndex::new(rows.iter().map(entry_text));
        let mut this = Self {
            rows,
            search,
            query: None,
            visible: Vec::new(),
            available: true,
            view: Viewport::new(),
            armed: Armed::new(),
            changed,
            total_files,
            shown_files: total_files,
            counts,
            staged,
            hunks,
            grouped: want_grouped.then(GroupedRows::default),
        };
        this.refilter();
        settle_view(&this.rows, &this.visible, &mut this.view, 0);
        this
    }

    /// The pane a failed read registers: honest emptiness that is *not* the
    /// clean-tree state, no row to act on, and recoverable — the next
    /// successful refresh replaces it outright.
    pub fn unavailable() -> Self {
        Self {
            rows: Vec::new(),
            search: TextIndex::new(Vec::<String>::new()),
            query: None,
            visible: Vec::new(),
            available: false,
            view: Viewport::new(),
            armed: Armed::new(),
            changed: 0,
            total_files: 0,
            shown_files: 0,
            counts: HashMap::new(),
            staged: Vec::new(),
            hunks: (0, 0),
            grouped: None,
        }
    }

    /// Whether the tree was read at all.
    pub fn available(&self) -> bool {
        self.available
    }

    /// Whether the tree was read and had nothing to say. A failed read is
    /// *not* clean, however empty its rows are.
    pub fn is_clean(&self) -> bool {
        self.available && self.rows.is_empty()
    }

    /// Whether there is no row at all.
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// How many rows the standing filter shows, headings included.
    pub fn visible_len(&self) -> usize {
        self.visible.len()
    }

    /// Shown positions into the source rows, in draw order.
    pub fn visible(&self) -> &[usize] {
        &self.visible
    }

    /// The source row at a shown position — through the visible table, so a
    /// filtered list addresses what is on screen.
    pub fn row_at(&self, shown: usize) -> Option<&Entry> {
        list::shown(&self.rows, &self.visible, shown)
    }

    /// How many files the tree holds, headings excluded.
    pub fn total_files(&self) -> usize {
        self.total_files
    }

    /// How many distinct paths changed as of the last refresh.
    pub fn changed(&self) -> usize {
        self.changed
    }

    /// The cursor's position in the visible table.
    pub fn cursor(&self) -> usize {
        self.view.cursor()
    }

    /// The first drawn row's position in the visible table.
    pub fn top(&self) -> usize {
        self.view.top()
    }

    /// The refresh's per-path `(staged, total)` hunk counts.
    pub fn counts(&self) -> &HashMap<Vec<u8>, (u32, u32)> {
        &self.counts
    }

    /// Staged files with their `(staged, total)` hunk counts, in flatten
    /// order: the inspector's staged summary, sharing the rows' own numbers
    /// rather than re-deriving them.
    pub fn staged_summary(&self) -> &[StagedFile] {
        &self.staged
    }

    /// Staged hunks across every staged path — the status bar's count and the
    /// inspector's total.
    pub fn staged_hunks(&self) -> u32 {
        self.hunks.0
    }

    /// `(staged, total)` hunks across every counted path, for the sidebar's
    /// footer sentence.
    pub fn hunk_totals(&self) -> (u32, u32) {
        self.hunks
    }

    /// The directory-grouped projection, when this pane was constructed with
    /// one (`with_grouped`).
    pub fn grouped(&self) -> Option<&GroupedRows> {
        self.grouped.as_ref()
    }

    fn rebuild_grouped(&mut self) {
        if self.grouped.is_some() {
            self.grouped = Some(build_grouped(&self.rows, &self.visible));
        }
    }

    // ----------------------------------------------------------------- search

    pub fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// The filter note while one stands: hits over loaded files, headings
    /// excluded. `None` unfiltered.
    pub fn filter_note(&self) -> Option<String> {
        list::filter_note(self.query.as_deref(), self.shown_files, self.total_files)
    }

    /// Rebuilds the folded search texts against the rows as they stand.
    fn reindex(&mut self) {
        self.search = TextIndex::new(self.rows.iter().map(entry_text));
        self.refilter();
    }

    /// Rebuilds the visible table against the standing query, keeping the
    /// heading above every group that still has a matching file, and
    /// re-clamps the viewport.
    fn refilter(&mut self) {
        let (visible, shown) = match self.query.as_deref() {
            None => (list::identity(&self.rows), self.total_files),
            Some(q) => {
                let hits = self.search.indices(q);
                let shown = hits.len();
                let mut hits = hits.into_iter();
                let mut next = hits.next();
                let mut out = Vec::with_capacity(shown);
                let mut pending = None;
                for (i, row) in self.rows.iter().enumerate() {
                    if is_heading(row) {
                        pending = Some(i);
                        continue;
                    }
                    if next == Some(i) {
                        if let Some(heading) = pending.take() {
                            out.push(heading);
                        }
                        out.push(i);
                        next = hits.next();
                    }
                }
                (out, shown)
            }
        };
        self.visible = visible;
        self.shown_files = shown;
        self.view.set_len(self.visible.len());
        self.rebuild_grouped();
    }

    /// Moves the cursor off a heading it landed on, onward from `from`.
    pub fn settle(&mut self, from: usize) {
        settle_view(&self.rows, &self.visible, &mut self.view, from);
    }

    /// Sets the filter — once per keystroke, and never anywhere else. The
    /// keyboard stays on its file, anchored by section and path into the
    /// next result set wherever it survives, clamped when it does not, and
    /// settled off any heading the fallback left it on. A changed filter
    /// disarms a standing discard.
    pub fn apply_query(&mut self, query: &str) {
        let next = list::normalize_query(query);
        if self.query == next {
            return;
        }
        self.armed.disarm();
        let anchored = match self.row_at(self.view.cursor()) {
            Some(Entry::File(f)) => Some((f.section, f.path.clone())),
            _ => None,
        };
        self.query = next;
        self.refilter();
        let cursor = anchored
            .and_then(|(section, path)| {
                self.visible.iter().position(|&r| {
                    matches!(
                        self.rows.get(r),
                        Some(Entry::File(f)) if f.section == section && f.path == path
                    )
                })
            })
            .unwrap_or_else(|| self.view.cursor().min(self.visible.len().saturating_sub(1)));
        self.view.go_to(cursor);
        let from = self.view.cursor();
        settle_view(&self.rows, &self.visible, &mut self.view, from);
    }

    /// The next — or previous — matching file, wrapping. Headings in the
    /// visible table are skipped: a match jump lands on a file. With no
    /// filter standing this says so by doing nothing.
    pub fn next_match(&mut self, by: isize) {
        if self.query.is_none() || self.visible.is_empty() {
            return;
        }
        let files: Vec<usize> = self
            .visible
            .iter()
            .enumerate()
            .filter_map(|(i, &d)| match self.rows.get(d) {
                Some(Entry::File(_)) => Some(i),
                _ => None,
            })
            .collect();
        if files.is_empty() {
            return;
        }
        let at = match files.iter().position(|&i| i == self.view.cursor()) {
            Some(idx) => files[list::wrap_index(idx, by, files.len())],
            None if by.is_negative() => files[files.len() - 1],
            None => files[0],
        };
        self.armed.disarm();
        self.view.go_to(at);
    }

    /// Takes the filter off.
    pub fn clear_search(&mut self) {
        self.apply_query("");
    }

    // -------------------------------------------------------------- refresh

    /// Swaps in refreshed rows, keeping the cursor anchored to its file by
    /// section and path together — read through the visible table, so a
    /// filtered list anchors to the file actually under the cursor.
    ///
    /// A refresh is the repository saying things moved: the arm dies here
    /// first. The standing filter survives, and the anchor is found in the
    /// filtered table. A vanished anchor clamps and settles off a heading in
    /// the direction the cursor was travelling.
    pub fn replace(&mut self, prepared: Prepared) {
        self.armed.disarm();
        let old = self.view;
        let anchored = match self.row_at(old.cursor()) {
            Some(Entry::File(f)) => Some((f.section, f.path.clone())),
            _ => None,
        };
        let Prepared {
            rows,
            label: _,
            changed,
            counts,
        } = prepared;
        self.rows = rows;
        self.changed = changed;
        self.counts = counts;
        self.available = true;
        let (staged, hunks) = derive_summary(&self.rows, &self.counts);
        self.staged = staged;
        self.hunks = hunks;
        self.total_files = self
            .rows
            .iter()
            .filter(|r| matches!(r, Entry::File(_)))
            .count();
        self.reindex();
        let cursor = anchored
            .and_then(|(section, path)| {
                self.visible.iter().position(|&r| {
                    matches!(
                        self.rows.get(r),
                        Some(Entry::File(f)) if f.section == section && f.path == path
                    )
                })
            })
            .unwrap_or(old.cursor());
        let mut view = old;
        view.set_len(self.visible.len());
        view.go_to(cursor);
        settle_view(&self.rows, &self.visible, &mut view, old.cursor());
        self.view = view;
    }

    // ------------------------------------------------------------------ verbs

    /// Whether a section holds a path — what a side toggle consults before
    /// it switches.
    pub fn has_row(&self, section: Section, path: &PathBytes) -> bool {
        self.rows.iter().any(|row| match row {
            Entry::File(file) => file.section == section && &file.path == path,
            Entry::Heading { .. } => false,
        })
    }

    /// What the keyboard is on: the whole file entry — section and path
    /// together. `None` on an empty or unavailable tree, and never a heading.
    pub fn current_file(&self) -> Option<&FileEntry> {
        if !self.available {
            return None;
        }
        match self.row_at(self.view.cursor()) {
            Some(Entry::File(f)) => Some(f),
            _ => None,
        }
    }

    /// Which section the keyboard sits *in* — a heading answers for its
    /// section too, though the cursor never rests on one.
    pub fn cursor_section(&self) -> Option<Section> {
        match self.row_at(self.view.cursor()) {
            Some(Entry::Heading { section, .. }) => Some(*section),
            Some(Entry::File(f)) => Some(f.section),
            None => None,
        }
    }

    /// Every path flattened under one section, in draw order — what a
    /// whole-section verb acts on. Bytes throughout.
    pub fn paths_in(&self, section: Section) -> Vec<PathBytes> {
        self.rows
            .iter()
            .filter_map(|e| match e {
                Entry::File(f) if f.section == section => Some(f.path.clone()),
                _ => None,
            })
            .collect()
    }

    /// Arms — or confirms — a discard of this exact row.
    pub fn confirm_or_arm_discard(&mut self, section: Section, path: &PathBytes) -> bool {
        self.armed.confirm_or_arm((section, path.clone()))
    }

    /// Whether a discard is waiting for its second press.
    pub fn armed_row(&self) -> Option<(Section, PathBytes)> {
        self.armed.get().cloned()
    }

    /// The shown position the armed discard sits on, found once per frame.
    pub fn armed_position(&self) -> Option<usize> {
        let (section, path) = self.armed.get()?;
        self.visible.iter().position(|&d| {
            matches!(
                self.rows.get(d),
                Some(Entry::File(f)) if f.section == *section && f.path == *path
            )
        })
    }

    /// Drops the question, whatever it was about.
    pub fn disarm(&mut self) {
        self.armed.disarm();
    }

    /// What `copy.selection` copies here: the row the keyboard is on, as git
    /// would spell it — letters, then path.
    pub fn cursor_text(&self) -> String {
        match self.current_file() {
            Some(f) => format!("{} {}", f.letters, f.path),
            None => String::new(),
        }
    }

    /// No drag selection over a file list yet; `select.all` is inert here.
    pub fn select_all(&mut self) -> bool {
        false
    }

    pub fn select_none(&mut self) -> bool {
        false
    }

    // ------------------------------------------------------------- the viewport

    pub fn set_scrolloff(&mut self, rows: usize) {
        self.view.set_scrolloff(rows);
    }

    pub fn set_height(&mut self, height: usize) {
        self.view.set_height(height);
    }

    pub fn move_by(&mut self, by: isize) {
        let from = self.view.cursor();
        self.view.move_by(by);
        settle_view(&self.rows, &self.visible, &mut self.view, from);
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
        settle_view(&self.rows, &self.visible, &mut self.view, from);
        self.armed.disarm();
    }

    /// Scrolls the viewport without moving the cursor — the wheel. Also a
    /// move of attention, and it disarms like one.
    pub fn scroll_y(&mut self, by: isize) {
        self.view.pan_by(by);
        self.armed.disarm();
    }

    pub fn to_top(&mut self) {
        self.view.to_top();
        settle_view(&self.rows, &self.visible, &mut self.view, 0);
        self.armed.disarm();
    }

    pub fn to_bottom(&mut self) {
        self.view.to_bottom();
        settle_view(
            &self.rows,
            &self.visible,
            &mut self.view,
            self.visible.len().saturating_sub(1),
        );
        self.armed.disarm();
    }

    /// Moves the cursor to a shown position and settles it off a heading.
    pub fn go_to(&mut self, shown: usize) {
        self.view.go_to(shown);
        let from = self.view.cursor();
        settle_view(&self.rows, &self.visible, &mut self.view, from);
        self.armed.disarm();
    }

    /// A click on a shown row: moves the cursor there and settles off a
    /// heading like a keyboard move. A click on the row already armed keeps
    /// its question standing; a click on any other row — another file or a
    /// section label — disarms.
    pub fn press(&mut self, shown: usize) {
        let clicked = match self.row_at(shown) {
            Some(Entry::File(f)) => Some((f.section, f.path.clone())),
            _ => None,
        };
        self.view.go_to(shown);
        settle_view(&self.rows, &self.visible, &mut self.view, shown);
        self.armed.disarm_unless(clicked.as_ref());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::status::{
        Change, ConflictEntry, ConflictKind, Kind, StagedEntry, Submodule, UnstagedEntry,
        UntrackedEntry,
    };

    fn staged(path: &str, change: Change) -> StagedEntry {
        StagedEntry {
            path: PathBytes::from(path),
            change,
            old_path: None,
            kind: Kind::File,
            submodule: Submodule::default(),
        }
    }

    fn renamed(path: &str, from: &str, change: Change) -> StagedEntry {
        StagedEntry {
            old_path: Some(PathBytes::from(from)),
            ..staged(path, change)
        }
    }

    fn unstaged(path: &str, change: Change) -> UnstagedEntry {
        UnstagedEntry {
            path: PathBytes::from(path),
            change,
            kind: Kind::File,
            submodule: Submodule::default(),
        }
    }

    fn untracked(path: &str) -> UntrackedEntry {
        UntrackedEntry {
            path: PathBytes::from(path),
        }
    }

    fn conflict(path: &str, state: ConflictKind) -> ConflictEntry {
        ConflictEntry {
            path: PathBytes::from(path),
            state,
            kind: Kind::File,
            submodule: Submodule::default(),
        }
    }

    fn sample_status() -> Status {
        Status {
            staged: vec![
                staged("src/main.rs", Change::Modified),
                staged("gone.txt", Change::Deleted),
            ],
            unstaged: vec![unstaged("src/main.rs", Change::Modified)],
            untracked: vec![untracked("notes.md")],
            conflicts: vec![conflict("merged.rs", ConflictKind::BothModified)],
            ignored: vec![],
        }
    }

    /// Every `Change`, all seven conflict states, a rename, a path in two
    /// sections at once, an untracked file, and a path no encoding claims.
    fn full_status() -> Status {
        Status {
            staged: vec![
                staged("added.rs", Change::Added),
                staged("gone.rs", Change::Deleted),
                renamed("moved.rs", "before.rs", Change::Renamed),
                staged("typed.rs", Change::TypeChanged),
                renamed("copied.rs", "origin.rs", Change::Copied),
            ],
            unstaged: vec![
                unstaged("gone.rs", Change::Deleted),
                unstaged("edited.rs", Change::Modified),
            ],
            untracked: vec![
                untracked("notes.md"),
                UntrackedEntry {
                    path: PathBytes::from_bytes(b"caf\xe9.txt"),
                },
            ],
            conflicts: vec![
                conflict("dd.rs", ConflictKind::BothDeleted),
                conflict("au.rs", ConflictKind::AddedByUs),
                conflict("ud.rs", ConflictKind::DeletedByThem),
                conflict("ua.rs", ConflictKind::AddedByThem),
                conflict("du.rs", ConflictKind::DeletedByUs),
                conflict("aa.rs", ConflictKind::BothAdded),
                conflict("uu.rs", ConflictKind::BothModified),
            ],
            ignored: vec![],
        }
    }

    fn files(status: &Status) -> Files {
        Files::new(prepare(status, "", HashMap::new()))
    }

    fn outline(rows: &[Entry]) -> Vec<String> {
        rows.iter()
            .map(|e| match e {
                Entry::Heading { section, count } => format!("[{}·{count}]", section.label()),
                Entry::File(f) => format!("{} {}", f.letters, f.path_text),
            })
            .collect()
    }

    fn under(f: &Files) -> (Section, PathBytes) {
        let current = f.current_file().expect("a file under the cursor");
        (current.section, current.path.clone())
    }

    #[test]
    fn sections_flatten_in_order_with_counts_and_skip_empty_ones() {
        let full = prepare(&full_status(), "repo (main)", HashMap::new());
        assert_eq!(
            outline(&full.rows),
            vec![
                "[STAGED·5]",
                "A added.rs",
                "D gone.rs",
                "R moved.rs",
                "T typed.rs",
                "R copied.rs",
                "[UNSTAGED·2]",
                "D gone.rs",
                "M edited.rs",
                "[UNTRACKED·2]",
                "? notes.md",
                "? caf\u{FFFD}.txt",
                "[CONFLICTS·7]",
                "DD dd.rs",
                "AU au.rs",
                "UD ud.rs",
                "UA ua.rs",
                "DU du.rs",
                "AA aa.rs",
                "UU uu.rs",
            ],
            "one heading per non-empty section, then its files, git's letters"
        );
        assert_eq!(
            full.label, "repo (main) · 15 changed",
            "distinct paths: the twin gone.rs counts once"
        );
        // A lone section draws no neighbours; an empty tree is no rows.
        let lone = prepare(
            &Status {
                untracked: vec![untracked("a.txt")],
                ..Default::default()
            },
            "",
            HashMap::new(),
        );
        assert_eq!(outline(&lone.rows), vec!["[UNTRACKED·1]", "? a.txt"]);
        let clean = prepare(&Status::default(), "repo (main)", HashMap::new());
        assert!(clean.rows.is_empty());
        assert_eq!(clean.label, "repo (main) · 0 changed");
        assert_eq!(clean.changed, 0);
    }

    #[test]
    fn marks_and_conflict_letters_follow_gits_spelling() {
        assert_eq!(Mark::of(Change::Added).letter(), "A");
        assert_eq!(Mark::of(Change::Modified).letter(), "M");
        assert_eq!(Mark::of(Change::Deleted).letter(), "D");
        assert_eq!(Mark::of(Change::Renamed).letter(), "R");
        assert_eq!(Mark::of(Change::Copied).letter(), "R");
        assert_eq!(Mark::of(Change::TypeChanged).letter(), "T");
        assert_eq!(Mark::Untracked.letter(), "?");
        for (state, letters) in [
            (ConflictKind::BothDeleted, "DD"),
            (ConflictKind::AddedByUs, "AU"),
            (ConflictKind::DeletedByThem, "UD"),
            (ConflictKind::AddedByThem, "UA"),
            (ConflictKind::DeletedByUs, "DU"),
            (ConflictKind::BothAdded, "AA"),
            (ConflictKind::BothModified, "UU"),
        ] {
            assert_eq!(conflict_letters(state), letters);
        }
    }

    #[test]
    fn a_rename_keeps_its_arrow_and_paths_keep_raw_bytes_and_split_once() {
        let rows = flatten(&full_status(), &HashMap::new());
        let by_path = |path: &str| {
            rows.iter()
                .find_map(|e| match e {
                    Entry::File(f) if f.path_text == path => Some(f),
                    _ => None,
                })
                .expect("the row exists")
        };
        let moved = by_path("moved.rs");
        assert_eq!(moved.renamed_from.as_deref(), Some("← before.rs"));
        assert_eq!(
            by_path("copied.rs").renamed_from.as_deref(),
            Some("← origin.rs")
        );
        assert!(by_path("edited.rs").renamed_from.is_none());
        // The directory and name are cut once at flatten.
        assert_eq!((moved.dir.as_str(), moved.name.as_str()), ("", "moved.rs"));

        let nested = flatten(
            &Status {
                unstaged: vec![unstaged("internal/extension/host.go", Change::Modified)],
                ..Default::default()
            },
            &HashMap::new(),
        );
        let Entry::File(f) = &nested[1] else {
            panic!("row 1 is the file under the heading");
        };
        assert_eq!(f.dir, "internal/extension/");
        assert_eq!(f.name, "host.go");
        assert_eq!(f.path_text, "internal/extension/host.go");

        // Latin-1: addressing keeps the raw bytes, display decodes lossily.
        let caf = flatten(&full_status(), &HashMap::new())
            .into_iter()
            .find_map(|e| match e {
                Entry::File(f) if f.path.as_bytes() == b"caf\xe9.txt" => Some(f),
                _ => None,
            })
            .expect("the raw path was flattened by bytes, not by text");
        assert!(caf.path_text.contains('\u{FFFD}'));
        assert_eq!(caf.letters, "?");
        assert_eq!(caf.mark, Mark::Untracked);
    }

    #[test]
    fn a_conflict_row_carries_its_two_letter_state_and_raw_bytes() {
        let rows = flatten(&sample_status(), &HashMap::new());
        let f = rows
            .iter()
            .find_map(|e| match e {
                Entry::File(f) if f.section == Section::Conflicts => Some(f),
                _ => None,
            })
            .expect("the conflicted file was flattened");
        assert_eq!(f.letters, "UU");
        assert_eq!(f.mark, Mark::Conflict);
        assert_eq!(f.path.as_bytes(), b"merged.rs");
    }

    #[test]
    fn rows_are_numbered_from_one_in_draw_order() {
        let rows = flatten(&sample_status(), &HashMap::new());
        let numbers: Vec<usize> = rows
            .iter()
            .filter_map(|e| match e {
                Entry::File(f) => Some(f.n),
                _ => None,
            })
            .collect();
        assert_eq!(numbers, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn navigation_moves_across_sections_skips_headings_and_clamps_at_both_ends() {
        let mut f = files(&sample_status());
        f.set_height(4);
        let last = f.visible_len() - 1;
        // Row 0 is the staged heading; the pane opens on the file under it.
        assert_eq!(f.cursor(), 1);
        assert_eq!(f.cursor_text(), "M src/main.rs");
        f.to_top();
        let mut visited = vec![f.cursor_text()];
        for _ in 0..8 {
            f.down();
            assert!(
                f.current_file().is_some(),
                "landed on a heading at row {}",
                f.cursor()
            );
            visited.push(f.cursor_text());
        }
        visited.dedup();
        assert_eq!(
            visited,
            vec![
                "M src/main.rs",
                "D gone.txt",
                "M src/main.rs",
                "? notes.md",
                "UU merged.rs",
            ]
        );
        assert_eq!(f.cursor(), last, "the last row clamps rather than wrapping");
        f.down();
        assert_eq!(f.cursor(), last);
        f.to_top();
        assert_eq!(f.cursor(), 1, "`gg` walks off the heading");
        f.to_bottom();
        assert_eq!(f.cursor(), last);
        f.up();
        assert_eq!(f.cursor(), last - 2, "up crosses the conflicts heading");
        for command in ["page", "top", "bottom", "scroll"] {
            match command {
                "page" => f.page(1),
                "top" => f.to_top(),
                "bottom" => f.to_bottom(),
                "scroll" => f.scroll_y(3),
                _ => unreachable!(),
            }
            assert!(f.current_file().is_some(), "{command} parked on a heading");
        }
    }

    #[test]
    fn copy_spells_the_row_and_selection_stays_inert() {
        let mut f = files(&sample_status());
        f.set_height(8);
        assert_eq!(f.cursor_text(), "M src/main.rs");
        f.up();
        assert_eq!(f.cursor_text(), "M src/main.rs");
        f.down();
        assert_eq!(f.cursor_text(), "D gone.txt");
        assert_eq!(files(&Status::default()).cursor_text(), "");
        assert!(!f.select_all());
        assert!(!f.select_none());
    }

    #[test]
    fn refresh_anchors_by_section_and_path_and_clamps_vanished_anchors() {
        let mut f = files(&sample_status());
        f.set_height(9);
        f.to_top();
        for _ in 0..3 {
            f.down();
        }
        assert_eq!(f.cursor_text(), "? notes.md");
        let mut next = sample_status();
        next.untracked.insert(0, untracked("aaa.md"));
        f.replace(prepare(&next, "", HashMap::new()));
        assert_eq!(
            f.cursor_text(),
            "? notes.md",
            "an addition above moves the cursor with its file"
        );

        // `src/main.rs` sits in staged and unstaged: never cross to the twin.
        f.replace(prepare(&sample_status(), "", HashMap::new()));
        f.to_top();
        f.down();
        f.down();
        let before = f.current_file().expect("a file under the cursor");
        assert_eq!(
            (before.section, before.path.as_bytes()),
            (Section::Unstaged, &b"src/main.rs"[..])
        );
        let mut next = sample_status();
        next.staged.insert(0, staged("aaa.rs", Change::Added));
        f.replace(prepare(&next, "", HashMap::new()));
        let after = f.current_file().expect("still a file");
        assert_eq!(after.section, Section::Unstaged);
        assert_eq!(after.path.as_bytes(), b"src/main.rs");

        // A vanished anchor leaving a heading under the cursor walks on.
        f.replace(prepare(&sample_status(), "", HashMap::new()));
        f.to_top();
        f.down();
        assert_eq!(f.cursor_text(), "D gone.txt");
        let mut next = sample_status();
        next.staged.remove(1);
        f.replace(prepare(&next, "", HashMap::new()));
        let current = f.current_file().expect("never a heading");
        assert_eq!(
            (current.section, current.path.as_bytes()),
            (Section::Unstaged, &b"src/main.rs"[..])
        );

        // Every file gone: clean and parked; back again opens on the first file.
        f.to_bottom();
        f.replace(prepare(&Status::default(), "", HashMap::new()));
        assert!(f.is_clean());
        assert_eq!((f.cursor(), f.top()), (0, 0));
        f.replace(prepare(&sample_status(), "", HashMap::new()));
        assert_eq!(f.cursor(), 1);
        assert!(f.current_file().is_some());
    }

    #[test]
    fn a_filter_keeps_section_headings_above_matches_and_counts_only_files() {
        let mut f = files(&sample_status());
        f.set_height(9);
        let anchored = f.current_file().expect("a file").path.clone();
        f.apply_query("  main  ");
        assert_eq!(
            f.visible_len(),
            4,
            "two matching files plus the headings of their sections"
        );
        assert_eq!(f.filter_note().as_deref(), Some("2/5"));
        assert_eq!(
            f.changed(),
            4,
            "the filter narrows what is shown, not loaded"
        );
        assert!(matches!(f.row_at(0), Some(Entry::Heading { .. })));
        assert!(matches!(f.row_at(1), Some(Entry::File(_))));
        assert_eq!(
            f.current_file().map(|f| f.path.clone()),
            Some(anchored.clone())
        );
        assert_eq!(f.query(), Some("main"));

        // The same trimmed query is a no-op.
        let before = f.visible().to_vec();
        f.apply_query("main ");
        assert_eq!(f.visible(), before.as_slice());

        // A changed query disarms and narrows to nothing.
        assert!(!f.confirm_or_arm_discard(Section::Staged, &anchored));
        f.apply_query("nothing matches this");
        assert_eq!(f.visible_len(), 0);
        assert_eq!(f.filter_note().as_deref(), Some("0/5"));
        assert!(f.current_file().is_none());
        assert_eq!(f.armed_row(), None);

        // Clearing restores every row under the same file.
        f.apply_query("");
        assert_eq!(f.visible_len(), 9);
        assert_eq!(f.query(), None);
        assert_eq!(f.filter_note(), None);
        assert_eq!(f.current_file().map(|f| f.path.clone()), Some(anchored));
    }

    #[test]
    fn apply_query_settles_off_a_heading_after_its_fallback() {
        let mut f = files(&sample_status());
        f.set_height(9);
        f.apply_query("nothing matches this");
        assert_eq!(f.visible_len(), 0);
        // Clearing leaves the fallback on row 0 — the staged heading — and
        // the settle walks it onto the first file below.
        f.clear_search();
        assert_eq!(f.cursor(), 1);
        assert!(f.current_file().is_some());
        assert!(!matches!(f.row_at(f.cursor()), Some(Entry::Heading { .. })));
    }

    #[test]
    fn refreshing_a_filtered_list_anchors_through_the_visible_table() {
        let status = Status {
            staged: vec![
                staged("other.txt", Change::Modified),
                staged("a.rs", Change::Modified),
                staged("c.rs", Change::Modified),
            ],
            ..Default::default()
        };
        let mut f = Files::new(prepare(&status, "", HashMap::new()));
        f.set_height(9);
        f.apply_query("rs");
        // Visible: [STAGED heading, a.rs, c.rs]. Move onto c.rs.
        f.down();
        assert_eq!(f.current_file().map(|f| f.path_text.as_str()), Some("c.rs"));
        // Reading the raw row at the cursor's visible position would name
        // a.rs (source row 2, the same number as c.rs's shown position), so
        // the old terminal anchoring jumped to the wrong file here.
        f.replace(prepare(&status, "", HashMap::new()));
        assert_eq!(
            f.current_file().map(|f| f.path_text.as_str()),
            Some("c.rs"),
            "a refresh under a filter must anchor to the file actually under the cursor"
        );
    }

    #[test]
    fn next_match_walks_matching_files_wrapping_and_clearing_removes_the_query() {
        let mut f = files(&sample_status());
        f.set_height(9);
        f.apply_query("main");
        assert_eq!(
            f.current_file().map(|f| f.path_text.as_str()),
            Some("src/main.rs")
        );
        assert_eq!(f.cursor(), 1);
        let (section, path) = under(&f);
        assert!(!f.confirm_or_arm_discard(section, &path));

        f.next_match(1);
        assert_eq!(f.cursor(), 3);
        let file = f.current_file().unwrap();
        assert_eq!(file.section, Section::Unstaged);
        assert_eq!(f.armed_row(), None, "a match jump disarms");
        f.next_match(1);
        assert_eq!(f.cursor(), 1, "next wraps around to the first match");
        f.next_match(-1);
        assert_eq!(f.cursor(), 3, "previous wraps back to the last match");
        assert!(matches!(f.current_file(), Some(f) if f.section == Section::Unstaged));

        f.clear_search();
        assert_eq!(f.query(), None);
        assert_eq!(f.visible_len(), 9);
        // No filter standing: next_match does nothing.
        let cursor = f.cursor();
        f.next_match(1);
        assert_eq!(f.cursor(), cursor);
    }

    #[test]
    fn availability_distinguishes_unavailable_from_clean_and_recovers() {
        let mut f = Files::unavailable();
        assert!(!f.available());
        assert!(!f.is_clean(), "a failed read is not a clean tree");
        assert!(f.is_empty());
        assert!(f.current_file().is_none());
        assert!(f.cursor_section().is_none());
        assert_eq!(f.cursor_text(), "");

        f.replace(prepare(&Status::default(), "", HashMap::new()));
        assert!(f.available());
        assert!(f.is_clean());
        assert_eq!((f.cursor(), f.top()), (0, 0));
        assert!(f.current_file().is_none());
        assert_eq!(f.cursor_text(), "");

        f.replace(prepare(&sample_status(), "", HashMap::new()));
        assert!(f.available());
        assert!(!f.is_clean());
        assert_eq!(f.cursor(), 1);
        assert!(f.current_file().is_some());
    }

    #[test]
    fn a_discard_arms_then_confirms_and_moves_with_the_target() {
        let mut f = files(&sample_status());
        f.set_height(9);
        f.to_top();
        f.down();
        f.down();
        let (section, path) = under(&f);
        assert_eq!(section, Section::Unstaged);
        assert!(!f.confirm_or_arm_discard(section, &path));
        assert_eq!(
            f.armed_row(),
            Some((Section::Unstaged, PathBytes::from("src/main.rs")))
        );
        assert!(f.confirm_or_arm_discard(section, &path));
        assert_eq!(f.armed_row(), None);
        assert!(!f.confirm_or_arm_discard(section, &path));

        // The same path under staged is a different row and question.
        let staged_path = PathBytes::from("src/main.rs");
        assert!(!f.confirm_or_arm_discard(Section::Staged, &staged_path));
        assert!(!f.confirm_or_arm_discard(Section::Unstaged, &path));
        assert_eq!(f.armed_row(), Some((Section::Unstaged, path.clone())));

        // A keyboard move, a scroll and a refresh all disarm.
        f.down();
        assert_eq!(f.armed_row(), None);
        assert!(!f.confirm_or_arm_discard(section, &path));
        f.scroll_y(2);
        assert_eq!(f.armed_row(), None);
        assert!(!f.confirm_or_arm_discard(section, &path));
        f.page(1);
        assert_eq!(f.armed_row(), None);
        assert!(!f.confirm_or_arm_discard(section, &path));
        f.replace(prepare(&sample_status(), "", HashMap::new()));
        assert_eq!(f.armed_row(), None, "a refresh disarms even unchanged");
    }

    #[test]
    fn an_armed_discard_dies_when_its_file_vanishes_and_byte_paths_confirm_raw() {
        let mut f = files(&Status {
            untracked: vec![UntrackedEntry {
                path: PathBytes::from_bytes(b"caf\xe9.txt"),
            }],
            ..Default::default()
        });
        f.set_height(4);
        f.to_bottom();
        let (section, path) = under(&f);
        assert_eq!(path.as_bytes(), b"caf\xe9.txt");
        assert!(!f.confirm_or_arm_discard(section, &path));
        assert!(
            f.confirm_or_arm_discard(Section::Untracked, &PathBytes::from_bytes(b"caf\xe9.txt"))
        );
        assert_eq!(f.armed_row(), None);
        assert!(!f.confirm_or_arm_discard(section, &path));
        f.replace(prepare(&Status::default(), "", HashMap::new()));
        assert_eq!(f.armed_row(), None, "the vanish took the question with it");
        assert!(f.current_file().is_none());
    }

    #[test]
    fn a_mouse_press_keeps_the_arm_only_on_the_armed_row() {
        let mut f = files(&sample_status());
        f.set_height(20);
        // Cursor opens on row 1 (staged src/main.rs).
        let first = (Section::Staged, PathBytes::from("src/main.rs"));
        assert!(!f.confirm_or_arm_discard(first.0, &first.1));
        f.press(1);
        assert_eq!(f.armed_row(), Some(first.clone()), "same row keeps the arm");
        assert_eq!(f.cursor(), 1);

        // Another file disarms and moves the cursor there.
        f.press(2);
        assert_eq!(f.armed_row(), None);
        assert_eq!(f.cursor(), 2);

        // A section label is another row: it disarms and snaps to a file.
        let second = (Section::Staged, PathBytes::from("gone.txt"));
        assert!(!f.confirm_or_arm_discard(second.0, &second.1));
        f.press(0);
        assert_eq!(f.armed_row(), None);
        assert_eq!(f.cursor(), 1);

        // Under a filter the arm compares the row pressed, not a source index.
        f.apply_query("main");
        let staged_main = (Section::Staged, PathBytes::from("src/main.rs"));
        assert!(!f.confirm_or_arm_discard(staged_main.0, &staged_main.1));
        assert_eq!(f.cursor(), 1);
        f.press(3);
        assert_eq!(f.armed_row(), None);
        assert_eq!(f.cursor(), 3);
    }

    #[test]
    fn stage_fractions_counts_staged_summary_and_label_move_with_the_model() {
        let mut counts = HashMap::new();
        counts.insert(b"src/main.rs".to_vec(), (1, 3));
        counts.insert(b"gone.txt".to_vec(), (2, 2));
        let prepared = prepare(&sample_status(), "gitten (main)", counts);
        assert_eq!(prepared.label, "gitten (main) · 4 changed");
        assert_eq!(prepared.changed, 4);
        let fraction = |prepared: &Prepared, section: Section, path: &str| {
            prepared
                .rows
                .iter()
                .find_map(|row| match row {
                    Entry::File(f)
                        if f.section == section && f.path.as_bytes() == path.as_bytes() =>
                    {
                        Some(f.fraction)
                    }
                    _ => None,
                })
                .expect("the row exists")
        };
        assert_eq!(
            fraction(&prepared, Section::Staged, "src/main.rs"),
            StageFraction::Full { total: 1 }
        );
        assert_eq!(
            fraction(&prepared, Section::Unstaged, "src/main.rs"),
            StageFraction::Partial {
                staged: 1,
                total: 3
            }
        );
        assert_eq!(
            fraction(&prepared, Section::Staged, "gone.txt"),
            StageFraction::Full { total: 2 }
        );

        let bare = prepare(&sample_status(), "gitten (main)", HashMap::new());
        assert_eq!(
            fraction(&bare, Section::Staged, "src/main.rs"),
            StageFraction::Full { total: 0 }
        );
        assert_eq!(
            fraction(&bare, Section::Unstaged, "src/main.rs"),
            StageFraction::Unstaged { total: 0 }
        );

        let pane = Files::new(prepared);
        assert_eq!(pane.changed(), 4);
        assert_eq!(pane.total_files(), 5);
        assert_eq!(pane.staged_hunks(), 3);
        assert_eq!(pane.hunk_totals(), (3, 5));
        assert_eq!(pane.counts().get(b"src/main.rs".as_slice()), Some(&(1, 3)));
        let summary = pane.staged_summary();
        assert_eq!(summary.len(), 2);
        assert_eq!(summary[0].name, "main.rs");
        assert_eq!(summary[0].dir, "src/");
        assert_eq!(summary[0].hunks, (1, 3));
        assert!(!pane.is_clean());
    }

    #[test]
    fn whole_section_verbs_enumerate_their_own_side_in_draw_order() {
        let mut f = files(&sample_status());
        f.set_height(9);
        assert_eq!(f.paths_in(Section::Staged).len(), 2);
        assert_eq!(
            f.paths_in(Section::Unstaged)
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec!["src/main.rs"]
        );
        assert_eq!(
            f.paths_in(Section::Untracked)
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect::<Vec<_>>(),
            vec!["notes.md"]
        );
        assert_eq!(f.paths_in(Section::Conflicts).len(), 1);
        assert!(f.has_row(Section::Unstaged, &PathBytes::from("src/main.rs")));
        assert!(!f.has_row(Section::Staged, &PathBytes::from("notes.md")));
        f.to_top();
        assert_eq!(f.cursor_section(), Some(Section::Staged));
        f.to_bottom();
        assert_eq!(f.cursor_section(), Some(Section::Conflicts));
    }

    #[test]
    fn grouped_projection_gathers_directories_and_keeps_twins_distinct() {
        // Only built when a client asks for it.
        let plain = files(&sample_status());
        assert!(plain.grouped().is_none());

        let mut model = Files::with_grouped(prepare(&sample_status(), "", HashMap::new()));
        let grouped = model.grouped().expect("requested at construction");
        let outline: Vec<String> = grouped
            .rows
            .iter()
            .map(|row| match row {
                GroupedRow::Heading { dir, count } => format!("<{dir}·{count}>"),
                GroupedRow::File { visible } => {
                    let Entry::File(f) = model.row_at(*visible).expect("a grouped file") else {
                        panic!("a grouped file row names a file")
                    };
                    format!("{}:{}", f.section.name(), f.path_text)
                }
            })
            .collect();
        assert_eq!(
            outline,
            vec![
                "<src/·2>",
                "staged:src/main.rs",
                "unstaged:src/main.rs",
                "<·3>",
                "staged:gone.txt",
                "untracked:notes.md",
                "conflicts:merged.rs",
            ],
            "one heading per directory, twins under it with their sides"
        );
        for vp in 0..model.visible_len() {
            match model.row_at(vp) {
                Some(Entry::File(_)) => {
                    let at = grouped.cursor_row(vp).expect("a file has a row");
                    assert!(matches!(
                        grouped.rows[at],
                        GroupedRow::File { visible } if visible == vp
                    ));
                }
                Some(Entry::Heading { .. }) => assert_eq!(grouped.cursor_row(vp), None),
                None => unreachable!(),
            }
        }
        // Grouping follows the shown table across a filter.
        model.apply_query("main");
        let grouped = model.grouped().expect("still grouped");
        let headings: Vec<&str> = grouped
            .rows
            .iter()
            .filter_map(|row| match row {
                GroupedRow::Heading { dir, .. } => Some(dir.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(headings, vec!["src/"]);
        assert_eq!(grouped.rows.len(), 3, "heading plus the two twins");
        assert_eq!(
            Files::with_grouped(prepare(&Status::default(), "", HashMap::new()))
                .grouped()
                .unwrap()
                .rows
                .len(),
            0
        );
    }
}
