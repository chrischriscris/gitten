//! Review: a branch's changes against its selected base — grouped by kind,
//! file, commit or topic. Inline conversations persist per branch and base.
//! Reviewed marks are local to the screen.

use gitten_core::notes::{self as ai_notes, Note, NoteKind};
use gitten_core::topics::{self, Topic};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_core::FileDiff;
use gitten_core::differ::Overrides;
use gitten_core::host::Host;
use gitten_core::prepared::Prepared;
use gitten_core::refs::HeadState;
use gitten_core::review::{self, By, CommitDiff, Group, GroupKey, HunkId, HunkItem, Kind};
use gitten_core::source::DiffSource;
use gitten_core::status::PathBytes;
use gitten_core::theme::Theme;
use gitten_core::tree::{self, RowKind, Tree};
use rune::{
    Align, El, GrowthSpec, Key, KeyEvent, ScrollPos, ScrollSource, Side, TextEdit, Tx, WakeKey,
    col, el, icon, row, text_input,
};

use crate::diff;
use crate::media::{self, Media, Of};
use crate::screens::changes::card::stats;
use crate::screens::facts;
use crate::shell;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Segment, Segmented, Tone};

mod lay;
mod notes_ui;
use notes_ui::painted_lines;

/// How tall the progress line of the review box is.
const BAR_H: f32 = 4.0;
/// The cards pane's top padding, and the inset a top placement
/// measures its header from: where a placed card's header sits.
const MAIN_PT: f32 = t::PAGE_PT;

use gitten_core::threads::{
    Anchor, Author, Message, Origin, Side as Face, State as Status, Thread,
};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Target {
    #[default]
    Claude,
    GitHub,
    Merge,
}

impl Target {
    fn slug(self) -> &'static str {
        match self {
            Target::Claude => "claude",
            Target::GitHub => "github",
            Target::Merge => "merge",
        }
    }

    fn name(self, m: &Model) -> String {
        match self {
            Target::Claude => "Claude".into(),
            Target::GitHub => "GitHub".into(),
            Target::Merge => {
                let base = m.base_name();
                format!(
                    "Merge into {}",
                    base.strip_prefix("origin/").unwrap_or(base)
                )
            }
        }
    }
}

/// What the background read brings back.
struct Loaded {
    fingerprint: u64,
    base: String,
    candidates: Vec<(String, u32)>,
    files: Vec<FileDiff>,
    /// The same files through core's syntax and intraline passes, made on
    /// the worker.
    prepared: Prepared,
    /// Its layout at the pane's width, made there too.
    laid: diff::Prelaid,
    commits: usize,
}

const COMMIT_LIMIT: usize = 100;
type CommitBatch = Result<Vec<(CommitDiff, Prepared)>, &'static str>;
type TopicBatch = Result<Vec<Topic>, String>;
type NoteBatch = Result<Vec<Note>, String>;

/// What this screen keeps between frames. Its loads and selection live here,
/// not in `State`.
#[derive(Default)]
pub struct Model {
    choices: HashMap<Vec<u8>, String>,
    menu: bool,
    target_menu: bool,
    base: String,
    candidates: Vec<(String, u32)>,
    files: Arc<Vec<FileDiff>>,
    fingerprint: u64,
    topics: Vec<Topic>,
    topics_at: Option<u64>,
    topic_rx: Option<Receiver<(u64, TopicBatch)>>,
    topic_error: Option<String>,
    discussion: notes_ui::Discussion,
    notes_at: Option<u64>,
    notes_rx: Option<Receiver<(u64, NoteBatch)>>,
    notes_error: Option<String>,
    commits: usize,
    commit_diffs: Vec<CommitDiff>,
    commit_rx: Option<Receiver<CommitBatch>>,
    commit_error: Option<&'static str>,
    loaded: bool,
    loaded_head: Option<HeadState>,
    requested_head: Option<HeadState>,
    rx: Option<Receiver<(Loaded, notes_ui::Stored)>>,
    groups: Vec<Group>,
    reviewed: HashSet<HunkId>,
    by: By,
    selected: Option<GroupKey>,
    current: usize,
    /// Moved hunks the person opened with `Show`.
    shown: HashSet<HunkId>,
    /// Unreviewed hunks folded to their heads.
    folded: HashSet<HunkId>,
    /// The panel of groups and comments on the right.
    panes: Panes,

    comment: TextEdit,
    target: Target,
    /// What the cards draw: the loaded files coloured by the theme, and
    /// where each hunk sits in them.
    width: f32,
    /// [`Self::width`] as the loader reads it, to lay a diff out before it
    /// lands. Bits of an `f32`.
    shared_width: Arc<AtomicU32>,
    painted: Vec<diff::File>,
    painted_at: HashMap<HunkId, (usize, usize)>,
    /// The files with no lines, which show what they hold instead.
    pictures: HashMap<HunkId, Of>,
    media: Media,
    /// Bumped whenever a card's settled height may have changed (load,
    /// mark, regroup, a moved card opened), so the cards list can skip
    /// re-deriving its height estimates while it stands.
    estimates_version: u64,
    /// Where each shown card's row starts, prefix-summed from the same
    /// settled heights the estimates use, cached behind
    /// `estimates_version` and the selected group: the scroll-follow
    /// handler reads one top per frame instead of re-deriving every
    /// card's height to find the one at the viewport's top.
    row_tops: RefCell<RowTops>,
    /// The newest layout among the hunks asked for so far: it moves when a
    /// width or a wrap change reaches a card's height.
    laid: Cell<u64>,
    /// Some shown hunk is still at an old width; [`poll`] asks for another
    /// frame to lay more.
    pending: Cell<bool>,
    /// The cards column's scroll offset and height, which decide what is laid
    /// first.
    scroll_y: Cell<f32>,
    view_h: Cell<f32>,
    /// Bumped only when the selected group's card sequence changes, so
    /// the cards list skips re-deriving its row keys while it stands, and
    /// a mark that leaves the sequence alone (every mark by file) does
    /// not rekey the list at all.
    rows_version: u64,
    /// The left rail flattened into one indexable sequence for its virtual
    /// list, rebuilt only when the groups or the selection change.
    rail: RefCell<RailCache>,
    /// Groups opened onto their hunks in the rail, by slug (`GroupKey` has
    /// no `Hash`; the slug is its stable rail identity). A group starts as
    /// its heading alone: a list of every hunk would push the comments
    /// below it out of the panel.
    unfolded: HashSet<String>,
    /// Bumped when a group folds or opens, so the rail cache knows its
    /// flattened sequence changed without a regroup.
    unfolded_version: u64,
    /// File view's tree over the groups (leaf `i` is group `i`), rebuilt
    /// with the groups in [`Model::rebuild`]; the rail folds it through
    /// `core::tree` rather than repeating each file's directory.
    tree: Tree,
    /// File-view folders folded in the rail, by their tree id.
    tree_collapsed: HashSet<String>,
    /// Bumped when a tree folder folds or opens, as `unfolded_version`
    /// is for kind groups.
    tree_collapsed_version: u64,
    /// Reduce Motion as the last view recorded it (`Cx::is_reduced_motion`).
    reduced_motion: Cell<bool>,
}

/// The panel, at this screen's sizes. Its own type so `Model` keeps deriving
/// `Default`.
pub struct Panes(ui::SidePanes);

impl Default for Panes {
    fn default() -> Self {
        Self(ui::SidePanes::new(
            None,
            Some(ui::side_pane(t::PANEL_W, t::PANEL_MIN_W, t::PANEL_MAX_W)),
        ))
    }
}

/// Where this screen's panes live in `State`, for the shared drag and
/// toggle handlers in [`crate::ui`].
pub fn panes_of(s: &mut State) -> &mut ui::SidePanes {
    &mut s.review.panes.0
}

/// Cached card-row tops (see [`Model::row_tops`]): `tops[i]` is where
/// row `i` starts in the cards content, before the pane's top padding.
#[derive(Default)]
struct RowTops {
    version: (u64, u64),
    selected: Option<GroupKey>,
    tops: Vec<f32>,
}

/// One row of the left rail's virtual list: a kind-group header, a
/// file-tree folder or file header (File view), a hunk under an opened
/// group, or one of the detail lines a Renamed/Generated group carries.
/// Indices point into [`Model::groups`]; a tree file's `group` is its
/// tree leaf.
#[derive(Clone)]
enum RailRow {
    Group(usize),
    Folder {
        id: String,
        name: String,
        depth: usize,
        total: usize,
        done: usize,
        collapsed: bool,
    },
    File {
        group: usize,
        depth: usize,
        name: String,
        path: String,
        total: usize,
        done: usize,
    },
    Hunk(usize, usize, f32),
    Detail {
        key: String,
        text: String,
    },
}

/// The flattened rail and what it was flattened from: the groups version and
/// the selected group, since only those change the sequence.
#[derive(Default)]
struct RailCache {
    version: u64,
    for_version: u64,
    for_unfolded: u64,
    for_tree_collapsed: u64,
    selected: Option<GroupKey>,
    rows: Vec<RailRow>,
}

impl Model {
    pub(crate) fn reflow(&mut self, host: &gitten_core::host::Host) {
        // Widths only: a hunk is laid out when its card is next shown, and
        // [`Model::lay_shown`] tells whether any height moved.
        for f in &mut self.painted {
            f.set_width(self.width, host);
        }
    }
    pub(crate) fn invalidate_paint(&mut self) {
        self.rx = None;
        self.commit_rx = None;
        self.loaded = false;
    }

    /// Records Reduce Motion; the shell calls this from the view.
    pub fn set_reduced_motion(&self, on: bool) {
        self.reduced_motion.set(on);
    }

    /// Reduce Motion as the last view recorded it, for the shell's own
    /// motion decisions (a desk tab's rename roll).
    pub fn is_reduced_motion(&self) -> bool {
        self.reduced_motion.get()
    }

    /// The grouping the rail is on.
    pub fn by(&self) -> By {
        self.by
    }

    /// Restores a remembered grouping (the desk section memory): before
    /// the first load it only sets the field the rebuild will read;
    /// loaded, it regroups like the rail's own switcher.
    pub fn set_by(&mut self, by: By) {
        if self.loaded {
            self.group_by(by);
        } else {
            self.by = by;
        }
    }

    fn apply(&mut self, loaded: Loaded, host: &gitten_core::host::Host) {
        self.base = loaded.base;
        self.candidates = loaded.candidates;
        self.menu = false;
        self.target_menu = false;
        self.commit_diffs.clear();
        self.painted.clear();
        self.painted_at.clear();
        self.pictures.clear();
        // The same names, at wherever the branch is now.
        self.media.stale();
        self.append_paint(&loaded.files, loaded.prepared, None, host);
        diff::install(&mut self.painted, loaded.laid);
        if self.fingerprint != loaded.fingerprint {
            self.topic_error = None;
            // A new diff's notes are not yet asked for, and the old
            // diff's notes anchored to lines that may mean something
            // else here — they go with the old fingerprint.
            self.notes_error = None;

            self.notes_at = None;
        }
        self.fingerprint = loaded.fingerprint;
        self.files = Arc::new(loaded.files);
        self.commits = loaded.commits;
        self.loaded = true;
        self.rebuild();
    }

    fn append_paint(
        &mut self,
        files: &[FileDiff],
        prepared: Prepared,
        commit: Option<&str>,
        host: &gitten_core::host::Host,
    ) {
        let base = self.painted.len();
        self.painted.extend(diff::adopt(prepared, host, self.width));
        let source = || match commit {
            Some(sha) => DiffSource::Commit { sha: sha.into() },
            None => compared(&self.base),
        };
        for (f, file) in files.iter().enumerate() {
            if file.hunks.is_empty() {
                let path = PathBytes::from(file.path.as_str());
                self.pictures.insert(
                    HunkId {
                        path: file.path.clone(),
                        header: String::new(),
                        commit: commit.map(str::to_owned),
                    },
                    Of::named(source(), &path),
                );
            }
            for (h, hunk) in file.hunks.iter().enumerate() {
                self.painted_at.insert(
                    HunkId {
                        path: file.path.clone(),
                        header: hunk.header.clone(),
                        commit: commit.map(str::to_owned),
                    },
                    (base + f, h),
                );
            }
        }
    }

    fn rebuild(&mut self) {
        let before = self.card_sequence();
        self.estimates_version = self.estimates_version.wrapping_add(1);
        let groups = || review::classify(&self.files, &self.reviewed);
        self.groups = match self.by {
            By::Kind => groups(),
            By::Commit => review::by_commit(&self.commit_diffs, &self.reviewed),
            By::File => review::by_file(groups()),
            By::Topic => review::by_topic(groups(), &self.topics),
        };
        self.tree = match self.by {
            By::Kind | By::Commit | By::Topic => Tree::default(),
            By::File => {
                let paths: Vec<&str> = self
                    .groups
                    .iter()
                    .map(|g| match &g.key {
                        GroupKey::File(path) => path.as_str(),
                        GroupKey::Kind(_) | GroupKey::Commit { .. } | GroupKey::Topic { .. } => "",
                    })
                    .collect();
                Tree::build(&paths)
            }
        };
        self.normalize();
        if self.card_sequence() != before {
            self.rows_version = self.rows_version.wrapping_add(1);
        }
    }

    /// The selected group's hunks, as the cards list keys them: what a
    /// rows-version bump is owed to.
    fn card_sequence(&self) -> Vec<usize> {
        match self.group() {
            Some(group) => group.items.iter().map(|item| item.index).collect(),
            None => Vec::new(),
        }
    }

    fn normalize(&mut self) {
        if let Some(key) = &self.selected
            && let Some(group) = self.groups.iter().find(|g| &g.key == key)
        {
            self.current = self.current.min(group.items.len().saturating_sub(1));
            return;
        }
        match self.groups.first() {
            Some(group) => {
                self.selected = Some(group.key.clone());
                self.current = 0;
            }
            None => {
                self.selected = None;
                self.current = 0;
            }
        }
    }

    /// Refreshes the flattened rail when the groups, the selection or a
    /// fold moved: the hunk rows exist only under the selected group, and
    /// the detail lines follow their group either way. In File view the
    /// sequence is the tree's rows instead: folders, then each file with
    /// the selected file's hunks under it. Nothing here runs on a frame
    /// the cache already covers.
    fn sync_rail(&self) {
        let mut cache = self.rail.borrow_mut();
        if cache.for_version == self.estimates_version
            && cache.for_unfolded == self.unfolded_version
            && cache.for_tree_collapsed == self.tree_collapsed_version
            && cache.selected == self.selected
        {
            return;
        }
        cache.version = cache.version.wrapping_add(1);
        cache.for_version = self.estimates_version;
        cache.for_unfolded = self.unfolded_version;
        cache.for_tree_collapsed = self.tree_collapsed_version;
        cache.selected = self.selected.clone();
        let mut rows = Vec::new();
        if self.by == By::File {
            let counts: Vec<tree::Counts> = self
                .groups
                .iter()
                .map(|g| tree::Counts {
                    total: g.items.len(),
                    done: g
                        .items
                        .iter()
                        .filter(|item| self.reviewed.contains(&item.id))
                        .count(),
                })
                .collect();
            for row in self.tree.flatten(&self.tree_collapsed, &counts) {
                match row.kind {
                    RowKind::Folder => rows.push(RailRow::Folder {
                        collapsed: self.tree_collapsed.contains(&row.id),
                        id: row.id,
                        name: row.name,
                        depth: row.depth,
                        total: row.total,
                        done: row.done,
                    }),
                    RowKind::File => {
                        let Some(gi) = row.leaf else { continue };
                        let selected = self
                            .groups
                            .get(gi)
                            .is_some_and(|g| self.selected.as_ref() == Some(&g.key));
                        rows.push(RailRow::File {
                            group: gi,
                            depth: row.depth,
                            name: row.name,
                            path: row.id,
                            total: row.total,
                            done: row.done,
                        });
                        if selected && self.groups[gi].items.len() > 1 {
                            // The file's hunks sit one level past its name:
                            // the row's base inset and chevron slot, plus a
                            // level per depth and one more for the hunks.
                            let indent = 10.0 + (row.depth as f32 + 1.0) * t::TREE_INDENT + 26.0;
                            for ii in 0..self.groups[gi].items.len() {
                                rows.push(RailRow::Hunk(gi, ii, indent));
                            }
                        }
                    }
                }
            }
            cache.rows = rows;
            return;
        }
        for (gi, group) in self.groups.iter().enumerate() {
            // A folded group contributes only its heading: its hunk and
            // detail rows are there once it is opened.
            let folded = !self.unfolded.contains(&slug_of(&group.key));
            let details: Vec<String> = if folded {
                Vec::new()
            } else {
                match group.kind() {
                    Some(Kind::Renamed) => {
                        let mut seen: Vec<&str> = Vec::new();
                        for item in &group.items {
                            if let Some(detail) = item.detail.as_deref()
                                && review::is_one_identifier(detail)
                                && !seen.contains(&detail)
                            {
                                seen.push(detail);
                            }
                        }
                        seen.iter().map(|s| s.to_string()).collect()
                    }
                    Some(Kind::Generated) => {
                        let mut seen: Vec<&str> = Vec::new();
                        for item in &group.items {
                            if !seen.contains(&item.path.as_str()) {
                                seen.push(&item.path);
                            }
                        }
                        if seen.is_empty() {
                            Vec::new()
                        } else {
                            vec![seen.join(" · ")]
                        }
                    }
                    _ => Vec::new(),
                }
            };
            rows.push(RailRow::Group(gi));
            if folded {
                continue;
            }
            for ii in 0..group.items.len() {
                rows.push(RailRow::Hunk(gi, ii, 26.0));
            }
            let slug = slug_of(&group.key);
            for (di, text) in details.into_iter().enumerate() {
                rows.push(RailRow::Detail {
                    key: format!("detail-{slug}-{di}"),
                    text,
                });
            }
        }
        cache.rows = rows;
    }

    fn base_name(&self) -> &str {
        if self.base.is_empty() {
            "—"
        } else {
            &self.base
        }
    }

    fn total_hunks(&self) -> usize {
        self.groups.iter().map(|g| g.items.len()).sum()
    }

    fn reviewed_hunks(&self) -> usize {
        self.groups
            .iter()
            .flat_map(|g| &g.items)
            .filter(|item| self.reviewed.contains(&item.id))
            .count()
    }

    fn group(&self) -> Option<&Group> {
        let key = self.selected.as_ref()?;
        self.groups.iter().find(|g| &g.key == key)
    }

    fn current_item(&self) -> Option<&HunkItem> {
        self.group()?.items.get(self.current)
    }

    /// The settled head, cached visual rows and trailing gap. The same
    /// painted rows supply both the virtual estimate and mounted layout.
    fn card_height(&self, item: &HunkItem) -> f32 {
        let open = self.open(item, self.reviewed.contains(&item.id));
        if let Some(of) = self.pictures.get(&item.id) {
            let shown = if open {
                self.media.height(of, self.width)
            } else {
                0.0
            };
            return t::CARD_HEAD_H + shown + t::CARD_GAP;
        }
        let lines = self
            .painted_at
            .get(&item.id)
            .map(|&(f, h)| self.painted[f].hunks[h].height())
            .unwrap_or_else(|| item.lines.len() as f32 * t::LINE_H);
        let head = t::CARD_HEAD_H;
        let shown = if item.kind == Kind::Moved {
            // Lines only when the person opened it and it is not reviewed.
            (self.shown.contains(&item.id) && open).then_some(lines + t::CARD_PB)
        } else {
            let band = if self.band(item).is_some() {
                t::BAND_H
            } else {
                0.0
            };
            open.then_some(band + lines + t::CARD_PB)
        };
        // Notes ride inside the body the lines fold with, so they add
        // their height only while the body is showing.
        let notes = if shown.is_some() {
            self.notes_height(item)
        } else {
            0.0
        };
        head + shown.unwrap_or_default() + notes + t::CARD_GAP
    }

    /// Whether a card in the given reviewed state shows its lines.
    fn open(&self, item: &HunkItem, reviewed: bool) -> bool {
        if reviewed {
            self.peek(item)
        } else {
            !self.folded.contains(&item.id)
        }
    }

    /// Folds a card to its head, or opens it again.
    fn toggle_card(&mut self, id: &HunkId) {
        if self.reviewed.contains(id) {
            let peek = &mut self.discussion.peek;
            *peek = (peek.as_ref() != Some(id)).then(|| id.clone());
        } else if !self.folded.remove(id) {
            self.folded.insert(id.clone());
        }
        self.estimates_version = self.estimates_version.wrapping_add(1);
    }

    /// The function a hunk is in, for the band over its lines. Its place in
    /// the file is in the card's head already.
    fn band(&self, item: &HunkItem) -> Option<&str> {
        let &(f, h) = self.painted_at.get(&item.id)?;
        let hunk = &self.painted[f].hunks[h];
        hunk.named.then_some(hunk.band.as_str())
    }

    /// Hunks nobody has marked yet.
    pub fn unreviewed(&self) -> usize {
        self.total_hunks() - self.reviewed_hunks()
    }

    /// Rebuilds the cached row tops when the heights or the shown group
    /// moved under them ([`Model::row_tops`]).
    fn sync_row_tops(&self) {
        {
            let cache = self.row_tops.borrow();
            if cache.version == self.heights_version() && cache.selected == self.selected {
                return;
            }
        }
        let mut tops = Vec::new();
        let mut acc = 0.0;
        if let Some(group) = self.group() {
            for item in &group.items {
                tops.push(acc);
                acc += self.card_height(item);
            }
        }
        let mut cache = self.row_tops.borrow_mut();
        *cache = RowTops {
            version: self.heights_version(),
            selected: self.selected.clone(),
            tops,
        };
    }

    /// The shown group's hunk at a cards-viewport offset: the card under
    /// a probe one card-head below the viewport's top edge, in content
    /// points (the pane's top padding rides above row 0). The head's
    /// worth of threshold hands over early: once only a head-height
    /// sliver of the top card remains above the fold, the pinned head
    /// the reader is looking at is the next card's, not the sliver's.
    /// The probe clamps into the last row, so at the bottom of the scroll
    /// the current card is still the one at the top — the last card
    /// becomes current when the top edge reaches it, and stays it, never
    /// jumping ahead to a card whose head has only just peeked in at the
    /// bottom while another card's head is pinned at the top.
    fn in_view_pos(&self, offset_y: f32) -> Option<usize> {
        self.sync_row_tops();
        let cache = self.row_tops.borrow();
        if cache.tops.is_empty() {
            return None;
        }
        let probe = offset_y + t::CARD_HEAD_H - MAIN_PT;
        let crossed = cache.tops.partition_point(|&top| top <= probe);
        Some(crossed.saturating_sub(1).min(cache.tops.len() - 1))
    }

    /// Regroups, keeping the hunk the person was on.
    fn group_by(&mut self, by: By) {
        if self.by == by {
            return;
        }
        self.regroup(by);
    }

    fn regroup(&mut self, by: By) {
        let at = self.current_item().map(|item| item.id.clone());
        self.by = by;
        self.selected = None;
        self.rebuild();
        if let Some(id) = at
            && let Some(group) = self
                .groups
                .iter()
                .find(|g| g.items.iter().any(|i| i.id == id))
        {
            let key = group.key.clone();
            self.select_item(key, &id);
        }
    }

    /// Opens the tree folders holding a file, in File view, so landing on
    /// a file inside a folded folder shows it. A group of any other view
    /// opens by its own chevron and never by being landed on.
    fn expand(&mut self, key: &GroupKey) {
        if self.by == By::File
            && let Some(gi) = self.groups.iter().position(|g| &g.key == key)
        {
            let mut opened = false;
            for id in self.tree.ancestors_of(gi) {
                opened |= self.tree_collapsed.remove(&id);
            }
            if opened {
                self.tree_collapsed_version = self.tree_collapsed_version.wrapping_add(1);
            }
        }
    }

    /// Folds a file-tree folder away to its heading, or opens it again.
    fn toggle_tree_folder(&mut self, id: String) {
        if !self.tree_collapsed.remove(&id) {
            self.tree_collapsed.insert(id);
        }
        self.tree_collapsed_version = self.tree_collapsed_version.wrapping_add(1);
    }

    /// Opens a group's rail rows under its heading, or folds them away.
    fn toggle_unfolded(&mut self, key: GroupKey) {
        let slug = slug_of(&key);
        if !self.unfolded.remove(&slug) {
            self.unfolded.insert(slug);
        }
        self.unfolded_version = self.unfolded_version.wrapping_add(1);
    }

    fn select_group(&mut self, key: GroupKey) {
        if self.groups.iter().any(|g| g.key == key) {
            // Choosing a group chooses its first hunk.
            self.expand(&key);
            self.selected = Some(key);
            self.current = 0;
            self.estimates_version = self.estimates_version.wrapping_add(1);
            self.rows_version = self.rows_version.wrapping_add(1);
        }
    }

    fn select_item(&mut self, key: GroupKey, id: &HunkId) {
        if let Some(group) = self.groups.iter().find(|g| g.key == key)
            && let Some(pos) = group.items.iter().position(|item| &item.id == id)
        {
            self.expand(&key);
            self.selected = Some(key);
            self.current = pos;
        }
    }

    fn toggle(&mut self, id: HunkId) {
        self.discussion.peek = None;
        if !self.reviewed.remove(&id) {
            self.reviewed.insert(id.clone());
        }
        self.rebuild();
        // Marking a hunk opens the folders its file is in, so the row the
        // reader just acted on is where they left it.
        let key = self
            .groups
            .iter()
            .find(|g| g.items.iter().any(|item| item.id == id))
            .map(|g| g.key.clone());
        if let Some(key) = key {
            self.expand(&key);
        }
    }

    fn toggle_current(&mut self) {
        let Some(id) = self.current_item().map(|item| item.id.clone()) else {
            return;
        };
        // Marking moves on to the next hunk. The numeric index already does
        // that when the hunk leaves this group (an unreviewed hunk joining
        // the Reviewed group): the next hunk slides into its place. Where
        // the hunk stays — by file, or a moved/renamed/generated group,
        // whose kind wins over the reviewed state — the index must step
        // itself, or `v` would toggle the same hunk off again. Unmarking
        // stays put, to re-read the hunk just reopened.
        let marking = !self.reviewed.contains(&id);
        self.toggle(id.clone());
        // Marking lands the reader on a hunk again: its folders open.
        if let Some(key) = self.selected.clone() {
            self.expand(&key);
        }
        if marking
            && let Some(group) = self.group()
            && let Some(pos) = group.items.iter().position(|item| item.id == id)
        {
            self.current = (pos + 1).min(group.items.len() - 1);
        }
    }

    fn move_group(&mut self, step: isize) {
        if self.groups.is_empty() {
            return;
        }
        if self.by == By::File {
            // j/k walk the files in tree order, folded or not; selecting
            // the file opens its folders (`expand`, through `select_group`).
            let order = self.tree.leaves_in_order();
            if order.is_empty() {
                return;
            }
            let cur = self
                .selected
                .as_ref()
                .and_then(|key| self.groups.iter().position(|g| &g.key == key))
                .and_then(|gi| order.iter().position(|leaf| *leaf == gi))
                .unwrap_or(0);
            let next = if step >= 0 {
                (cur + 1).min(order.len() - 1)
            } else {
                cur.saturating_sub(1)
            };
            if next != cur {
                let key = self.groups[order[next]].key.clone();
                self.select_group(key);
            }
            return;
        }
        let cur = self
            .selected
            .as_ref()
            .and_then(|key| self.groups.iter().position(|g| &g.key == key))
            .unwrap_or(0);
        let next = if step >= 0 {
            (cur + 1).min(self.groups.len() - 1)
        } else {
            cur.saturating_sub(1)
        };
        if next != cur {
            // j/k land on the group's first hunk, folded or not, so the
            // group opens rather than hiding the row they landed on.
            self.expand(&self.groups[next].key.clone());
            self.selected = Some(self.groups[next].key.clone());
            self.current = 0;
        }
    }

    fn move_hunk(&mut self, step: isize) {
        let Some(group) = self.group() else {
            return;
        };
        let len = group.items.len();
        // The arrows step hunks: the group they step in is open, even when
        // its heading was folded after it was selected.
        self.expand(&group.key.clone());
        if len == 0 {
            return;
        }
        self.current = if step >= 0 {
            (self.current + 1).min(len - 1)
        } else {
            self.current.saturating_sub(1)
        };
    }
}

fn start_topics(s: &mut State) {
    let m = &s.review;
    if m.topic_rx.is_some() || !m.loaded || s.host.topics.is_empty() {
        return;
    }
    let files = m.files.clone();
    let fingerprint = m.fingerprint;
    let argv = s.host.topics.clone();
    let root = s.repo_path.clone();
    s.review.topic_error = None;
    s.review.topic_rx = Some(s.spawn_read(move |_| {
        (
            fingerprint,
            gitten_app::topics::for_repo(&root, &argv, &topics::prompt(&files), fingerprint),
        )
    }));
}

/// Asks the configured notes command for this diff's notes, on a worker
/// thread like the topics. `force` is Regenerate: it bypasses the cache
/// the plain ask reads, because asking again to be handed the cached
/// answer is not regenerating.
fn start_notes(s: &mut State, force: bool) {
    let m = &s.review;
    if m.notes_rx.is_some() || !m.loaded || s.host.notes.is_empty() {
        return;
    }
    let files = m.files.clone();
    let fingerprint = m.fingerprint;
    let argv = s.host.notes.clone();
    let root = s.repo_path.clone();
    s.review.notes_error = None;
    s.review.notes_rx = Some(s.spawn_read(move |_| {
        (
            fingerprint,
            gitten_app::notes::for_repo(
                &root,
                &argv,
                &ai_notes::prompt(&files),
                fingerprint,
                force,
            ),
        )
    }));
}

/// Folds in this screen's background answers; true only when visible state
/// changed. A read still in flight needs no polling: its waker wakes the loop
/// when the answer lands.
fn shelf(s: &State) -> &Media {
    &s.review.media
}

pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = notes_ui::poll(s, tx) | media::poll(s, tx, shelf);
    let answer = match &s.review.rx {
        Some(rx) => match rx.try_recv() {
            Ok(loaded) => Some(Some(loaded)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        },
        None => None,
    };
    if let Some(answer) = answer {
        s.review.rx = None;
        if let Some((loaded, stored)) = answer {
            s.review.apply(loaded, &s.host);
            notes_ui::restore(s, stored);
        }
        s.review.loaded_head = s.review.requested_head.take();
        changed = true;
    }
    if s.review.rx.is_none()
        && let Some(rx) = &s.review.commit_rx
    {
        let batch = match rx.try_recv() {
            Ok(batch) => Some(batch),
            Err(TryRecvError::Disconnected) => Some(Err("Commit load failed")),
            Err(TryRecvError::Empty) => None,
        };
        if let Some(batch) = batch {
            let m = &mut s.review;
            m.commit_rx = None;
            match batch {
                Ok(diffs) => {
                    for (commit, prepared) in diffs {
                        m.append_paint(&commit.files, prepared, Some(&commit.sha), &s.host);
                        m.commit_diffs.push(commit);
                    }
                }
                Err(reason) => m.commit_error = Some(reason),
            }
            if m.by == By::Commit {
                if m.commit_diffs.is_empty() {
                    m.by = By::Kind;
                }
                m.rebuild();
            }
            changed = true;
        }
    }
    if let Some(rx) = &s.review.topic_rx {
        let result = match rx.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some((s.review.fingerprint, Err("Topics command stopped".into())))
            }
        };
        if let Some((id, answer)) = result {
            let m = &mut s.review;
            m.topic_rx = None;
            match answer {
                Ok(topics) => {
                    m.topics = topics;
                    m.topics_at = Some(id);
                    if m.by == By::Topic {
                        m.regroup(By::Topic)
                    }
                }
                Err(e) if id == m.fingerprint => m.topic_error = Some(e),
                Err(_) => {}
            }
            changed = true;
        }
    }
    if let Some(rx) = &s.review.notes_rx {
        let result = match rx.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                Some((s.review.fingerprint, Err("Notes command stopped".into())))
            }
        };
        if let Some((id, answer)) = result {
            let m = &mut s.review;
            m.notes_rx = None;
            match answer {
                Ok(notes) if id == m.fingerprint => {
                    m.merge_notes(notes);
                    m.notes_at = Some(id);
                    // The cards grew (or shrank) by their notes, so the
                    // height estimates and row keys are owed a rebuild.
                    m.estimates_version = m.estimates_version.wrapping_add(1);
                    m.rows_version = m.rows_version.wrapping_add(1);
                }
                Err(e) if id == m.fingerprint => m.notes_error = Some(e),
                _ => {}
            }
            changed = true;
        }
    }
    if s.review.by == By::Topic && s.host.topics.is_empty() {
        s.review.group_by(By::Kind);
        changed = true;
    }
    if s.screen == Screen::Review
        && s.review.by == By::Topic
        && s.review.topics_at.is_none()
        && s.review.topic_error.is_none()
        && s.review.topic_rx.is_none()
        && s.review.loaded
        && !s.host.topics.is_empty()
    {
        start_topics(s);
        changed = true;
    }
    if s.screen == Screen::Review {
        // Not before HEAD is known: the load would be keyed to no branch and
        // run again when it lands.
        let need = s.answered("branches")
            && s.review.rx.is_none()
            && (!s.review.loaded || s.review.loaded_head != s.head);
        if need {
            s.review.requested_head = s.head.clone();
            let host = s.host.clone();
            let overrides = s.changes.overrides.clone();
            let choice = branch(&s.head)
                .and_then(|key| s.review.choices.get(key))
                .cloned();
            let (tx, rx) = std::sync::mpsc::channel();
            let waker = s.waker.clone();
            let width = s.review.shared_width.clone();
            let root = s.repo_path.clone();
            let branch_id = match &s.head {
                Some(HeadState::Detached { commit }) => format!("detached:{commit}").into_bytes(),
                head => branch(head).unwrap_or_default().to_vec(),
            };
            s.review.commit_error = None;
            s.review.commit_rx = Some(s.spawn_read(move |repo| {
                let candidates = gitten_app::acquire::review_bases(repo, &host.review_bases);
                let base = choice
                    .filter(|c| candidates.iter().any(|(b, _)| b == c))
                    .or_else(|| gitten_core::refs::pick_base(&candidates).map(str::to_owned))
                    .unwrap_or_default();
                let combined =
                    load_review(repo, &host, &overrides, base.clone(), candidates, &width);
                let count = combined.commits;
                let stored = notes_ui::load(&root, &branch_id, &base);
                tx.send((combined, stored)).map_err(|_| "Review closed")?;
                if let Some(wake) = waker.get() {
                    wake();
                }
                if base.is_empty() {
                    return Ok(Vec::new());
                }
                if count > COMMIT_LIMIT {
                    return Err("More than 100 commits");
                }
                load_commits(repo, &host, &overrides, &base)
            }));
            s.review.rx = Some(rx);
            changed = true;
        }
    }
    changed || s.review.wants_frame(s.screen)
}

fn branch(head: &Option<HeadState>) -> Option<&[u8]> {
    match head.as_ref()? {
        HeadState::Branch { name, .. } => Some(name.as_bytes()),
        HeadState::Detached { .. } => None,
    }
}

fn load_commits(
    repo: &dyn gitten_git::Repo,
    host: &Host,
    overrides: &Overrides,
    base: &str,
) -> CommitBatch {
    let log = repo
        .log_at(format!("{base}..HEAD").as_bytes(), COMMIT_LIMIT + 1)
        .map_err(|_| "Commit load failed")?;
    if log.len() > COMMIT_LIMIT {
        return Err("More than 100 commits");
    }
    let commits: Vec<gitten_core::Commit> = log
        .into_iter()
        .rev()
        .filter(|c| c.parents.len() <= 1)
        .collect();
    gitten_core::par::map(&commits, 4, |commit| {
        let sha = commit.sha.clone();
        let reload = Reload::Diff {
            source: DiffSource::Commit { sha: sha.clone() },
        };
        let Ok(Reloaded::Diff { files, .. }) = refresh::load(&reload, repo, host, overrides) else {
            return Err("Commit load failed");
        };
        let prepared = diff::prepare(&files, host);
        Ok((
            CommitDiff {
                sha,
                subject: commit.subject.clone(),
                files,
            },
            prepared,
        ))
    })
    .into_iter()
    .collect()
}

/// What a branch holds that its base does not.
fn compared(base: &str) -> DiffSource {
    DiffSource::Revspec {
        arg: format!("{base}...HEAD"),
    }
}

fn load_review(
    repo: &dyn gitten_git::Repo,
    host: &Host,
    overrides: &Overrides,
    base: String,
    candidates: Vec<(String, u32)>,
    width: &AtomicU32,
) -> Loaded {
    let diff = Reload::Diff {
        source: compared(&base),
    };
    let files = if base.is_empty() {
        Vec::new()
    } else {
        match refresh::load(&diff, repo, host, overrides) {
            Ok(Reloaded::Diff { files, .. }) => files,
            _ => Vec::new(),
        }
    };
    let commits = candidates
        .iter()
        .find(|(b, _)| b == &base)
        .map_or(0, |(_, n)| *n as usize);
    let prepared = diff::prepare(&files, host);
    let width = f32::from_bits(width.load(Ordering::Relaxed));
    let laid = diff::prelay(&prepared, host, width);
    Loaded {
        laid,
        fingerprint: topics::fingerprint(&files),
        base,
        candidates,
        files,
        prepared,
        commits,
    }
}

// ------------------------------------------------------------------ strip

/// Mount before the strip so Rune lifts the menus over the diff cards.
pub fn menus(root: El, m: &Model) -> El {
    if m.menu {
        let rows = m.candidates.iter().enumerate().map(|(i, (base, count))| {
            let value = base.clone();
            let label = format!("{base} · {}", ui::count(*count as usize, "commit"));
            menu_row(format!("review-base-{i}"), label, base == &m.base).on_press(
                move |s: &mut State, _: &mut Tx| {
                    let m = &mut s.review;
                    m.menu = false;
                    if let Some(key) = branch(&m.loaded_head) {
                        m.choices.insert(key.to_vec(), value.clone());
                        m.loaded = false;
                    }
                },
            )
        });
        return menu(root, "review-base", Side::Bottom, rows, |s| {
            s.review.menu = false
        });
    }
    if m.target_menu {
        let targets = [Target::Claude, Target::GitHub, Target::Merge];
        let rows = targets.into_iter().map(|target| {
            menu_row(
                format!("send-to-{}", target.slug()),
                target.name(m),
                m.target == target,
            )
            .on_press(move |s: &mut State, _: &mut Tx| {
                s.review.target = target;
                s.review.target_menu = false;
            })
        });
        return menu(root, "review-target", Side::Top, rows, |s| {
            s.review.target_menu = false
        });
    }
    root
}

fn menu_row(key: String, label: String, chosen: bool) -> El {
    row()
        .key(key)
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .hover_fill(t::row_on())
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .child(ui::ui(label).min_w(0.0).truncate())
        .child(ui::spring())
        .children(chosen.then(|| icon(&ui::ICON_TICK, 14.0).color(t::accent_text())))
}

/// A menu hanging from `anchor`, closed by a press outside it.
fn menu(
    root: El,
    anchor: &str,
    side: Side,
    rows: impl Iterator<Item = El>,
    close: fn(&mut State),
) -> El {
    let list = col().w_full().children(rows);
    root.child(
        el().key(format!("{anchor}-backdrop"))
            .w_full()
            .h_full()
            .anchored_backdrop(anchor)
            .on_press(move |s: &mut State, _: &mut Tx| close(s)),
    )
    .child(
        ui::floating(format!("{anchor}-menu"))
            .anchored_fit(anchor, side, Align::Start, 6.0)
            .w(280.0)
            .px(6.0)
            .py(6.0)
            .on_escape(move |s: &mut State, _: &mut Tx| close(s))
            .child(ui::bar(list.scroll(Default::default()).max_h(320.0))),
    )
}

pub fn strip(s: &State) -> El {
    shell::strip(s).child(ui::pane_toggle(
        &s.review.panes.0,
        panes_of,
        ui::Side::Right,
        "toggle-review-side",
        "Panel",
        "Toggle the panel",
    ))
}

// ------------------------------------------------------------------- body

pub fn body(s: &State) -> El {
    row()
        .key("review")
        .w_full()
        .h_full()
        .focusable(true)
        .on_key(review_key)
        .child(shell::page(s, "review-page", main_pane(s), send_box(s)))
        .child(panel(s))
}

// ---------------------------------------------------------- the review box

/// How far the review got, what it says, and where it goes.
fn send_box(s: &State) -> Option<El> {
    let m = &s.review;
    let total = m.total_hunks();
    if !m.loaded || total == 0 {
        return None;
    }
    let reviewed = m.reviewed_hunks();
    let progress = row()
        .w_full()
        .gap(12.0)
        .items_center()
        .child(progress(reviewed as f32 / total as f32))
        .child(
            ui::words(
                format!("{reviewed} of {} reviewed", ui::count(total, "hunk")),
                t::caption(),
                t::text_soft(),
            )
            .key("review-progress")
            .shrink_by(0.0),
        );
    let comments = m.discussion.threads.iter().filter(|t| t.pending).count();
    let foot = row()
        .w_full()
        .gap(6.0)
        .items_center()
        .child(
            row()
                .shrink_by(0.0)
                .gap(8.0)
                .items_center()
                .child(icon(&ui::ICON_CHAT, 15.0).color(t::idle()))
                .child(ui::ui(ui::count(comments, "comment"))),
        )
        .children(notes_ui::notes_button(s))
        .child(ui::spring())
        .child(
            row()
                .key("review-target")
                .h(t::BUTTON_H)
                .shrink_by(0.0)
                .px(9.0)
                .gap(6.0)
                .items_center()
                .radius(t::RADIUS_CONTROL)
                .fill(if m.target_menu {
                    t::row_on()
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover_fill(t::row_on())
                .focusable(true)
                .focus_ring(2.0, -2.0, t::accent())
                .child(ui::muted("to"))
                .child(ui::ui(m.target.name(m)))
                .child(icon(&ui::ICON_CHEVRON, 12.0).color(t::muted()))
                .on_press(|s: &mut State, _: &mut Tx| s.review.target_menu = !s.review.target_menu),
        )
        .child(
            Button::new("review-send", "Send")
                .primary()
                .unavailable("Not built yet")
                .build(),
        );
    Some(
        ui::dock_box("review-box").child(
            col()
                .w_full()
                .pl(18.0)
                .pr(12.0)
                .pt(14.0)
                .pb(10.0)
                .gap(12.0)
                .child(progress.pr(4.0))
                .child(foot),
        ),
    )
}

fn progress(ratio: f32) -> El {
    let ratio = ratio.clamp(0.0, 1.0);
    let part = |grow: f32| {
        el().h(BAR_H)
            .flex_basis(0.0)
            .grow(grow)
            .radius(t::RADIUS_KEY)
    };
    row()
        .key("review-progress-bar")
        .grow(1.0)
        .min_w(0.0)
        .h(BAR_H)
        .radius(t::RADIUS_KEY)
        .clip_rounded(t::RADIUS_KEY)
        .fill(t::line_card())
        .child(part(ratio).fill(t::accent()))
        .child(part(1.0 - ratio))
}

fn set_document(m: &mut Model, f: usize, h: usize, rendered: bool) {
    m.painted[f].hunks[h].rendering = rendered;
    m.estimates_version = m.estimates_version.wrapping_add(1);
    m.rows_version = m.rows_version.wrapping_add(1);
}

fn presentation(s: &State, item: &HunkItem) -> Option<El> {
    let m = &s.review;
    let &(f, h) = m.painted_at.get(&item.id)?;
    let file = &m.painted[f];
    file.markdown().then(|| {
        ui::document_switch(
            &s.pills,
            &format!("document-{}", item.index),
            file.hunks[h].rendering,
            true,
            move |s, on| set_document(&mut s.review, f, h, on),
        )
    })
}

fn review_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if tx.text_focused() {
        return false;
    }
    if diff::key(s, ev, tx) {
        return true;
    }
    if crate::keys::command(s, "diff", ev) == Some("document.flip")
        && let Some(&(f, h)) = s
            .review
            .current_item()
            .and_then(|i| s.review.painted_at.get(&i.id))
        && s.review.painted[f].markdown()
    {
        let on = !s.review.painted[f].hunks[h].rendering;
        set_document(&mut s.review, f, h, on);
        return true;
    }
    let Some(command) = crate::keys::command(s, "review", ev) else {
        return false;
    };
    let command = command.to_string();
    // A mark or a group change puts the reader on a new hunk: its header
    // takes the top of the viewport, the place the last one sat. `view.down`
    // and `view.up` only reveal the neighbouring hunk, scrolling just far
    // enough to show it. The mark arm places its own card (see
    // `mark_reviewed`) and returns ahead of the shared placement below.
    let top = match command.as_str() {
        "review.next-group" => {
            s.review.move_group(1);
            true
        }
        "review.prev-group" => {
            s.review.move_group(-1);
            true
        }
        "view.down" => {
            s.review.move_hunk(1);
            false
        }
        "view.up" => {
            s.review.move_hunk(-1);
            false
        }
        "review.mark" => {
            mark_pressed(s, tx);
            return true;
        }
        "review.comment" => {
            notes_ui::compose(s, tx);
            return true;
        }
        "review.next-thread" | "review.prev-thread" => {
            notes_ui::step(s, tx, command == "review.next-thread");
            return true;
        }
        "review.notes" => {
            start_notes(s, false);
            return true;
        }
        _ => return false,
    };
    scroll_current(s, tx, top);
    true
}

/// `v` on the current hunk. Unmarking reopens it where the reader stands,
/// its header at the top.
fn mark_pressed(s: &mut State, tx: &mut Tx) {
    let Some(id) = s.review.current_item().map(|item| item.id.clone()) else {
        return;
    };
    if s.review.reviewed.contains(&id) {
        s.review.toggle_current();
        scroll_current(s, tx, true);
    } else {
        mark_reviewed(s, tx, id);
    }
}

/// Marks `id` reviewed and puts the next hunk's header at the top, in the one
/// frame: the reader's eyes are on these cards, so nothing travels. A card
/// that leaves the shown group is replaced by the one after it; one that stays
/// (by file, or a kind that wins over the reviewed state) folds, and the
/// reader is stepped past it.
fn mark_reviewed(s: &mut State, tx: &mut Tx, id: HunkId) {
    let Some(group) = s.review.group().map(|g| g.key.clone()) else {
        return;
    };
    s.review.toggle(id.clone());
    if let Some(key) = s.review.selected.clone() {
        s.review.expand(&key);
    }
    if s.review.selected.as_ref() == Some(&group)
        && let Some(group) = s.review.group()
        && let Some(pos) = group.items.iter().position(|item| item.id == id)
    {
        s.review.current = (pos + 1).min(group.items.len() - 1);
    }
    scroll_current(s, tx, true);
}

fn scroll_current(s: &State, tx: &mut Tx, top: bool) {
    s.review.lay_to_current(&s.host);
    let Some(item) = s.review.current_item() else {
        return;
    };
    let key = format!("hunk-{}", item.index);
    // At once: the code under the reader's eyes is not to slide by.
    tx.settle();
    if top {
        // Addressed to the card itself, so it lands whether or not that card
        // is mounted yet. Where the whole group fits the
        // viewport the offset clamps to 0 and every card simply shows.
        tx.scroll_key_to(key, MAIN_PT);
    } else {
        tx.scroll_into_view(key);
    }
}

/// A group's slug inside its row key: the kind's name, or its file path.
fn slug_of(key: &GroupKey) -> String {
    match key {
        GroupKey::Kind(kind) => kind.slug().to_string(),
        GroupKey::Commit { sha, .. } => format!("commit-{sha}"),
        GroupKey::Topic { index, .. } => {
            index.map_or_else(|| "topic-other".into(), |i| format!("topic-{i}"))
        }
        GroupKey::File(path) => format!("file-{path}"),
    }
}

// ------------------------------------------------------------------ panel

fn panel(s: &State) -> El {
    let m = &s.review;
    let cards = [facts::card(s, Some(base_row(s))), groups_card(s)];
    let panel = ui::panel(
        "review-panel",
        m.panes.0.width(ui::Side::Right),
        cards.into_iter().chain(notes_ui::comments_card(s)),
    );
    ui::side_slot(
        &m.panes.0,
        panes_of,
        ui::Side::Right,
        "review-side-slot",
        "review-side-grip",
        "Resize the panel",
        panel,
    )
}

/// The branch these are the changes since, which another can be picked for.
fn base_row(s: &State) -> El {
    let m = &s.review;
    let fixed = m.candidates.is_empty() || branch(&m.loaded_head).is_none() || m.rx.is_some();
    let name = ui::words(m.base_name().to_string(), t::ui(), t::text())
        .min_w(0.0)
        .truncate();
    let counts = ui::words(ui::count(m.commits, "commit"), t::caption(), t::muted());
    let row = facts::fact(
        "review-into",
        &ui::ICON_BRANCH,
        row()
            .gap(5.0)
            .items_center()
            .child(name)
            .child(counts.shrink_by(0.0)),
    );
    if fixed {
        return row;
    }
    row.child(
        Button::new("review-base", "Change")
            .medium()
            .ghost()
            .build()
            .help("Compare with another branch")
            .on_press(|s: &mut State, _: &mut Tx| s.review.menu = !s.review.menu),
    )
}

/// The hunks by kind, file, commit or topic: which are shown, and how many
/// there are of each.
fn groups_card(s: &State) -> El {
    let m = &s.review;
    m.sync_rail();
    let (count, version) = {
        let cache = m.rail.borrow();
        (cache.rows.len(), cache.version)
    };
    let list = col()
        .key("review-group-rows")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows::<State>(count, t::PANEL_ROW_H, rail_key, rail_row)
        .virtual_row_estimates(rail_estimate)
        .virtual_row_estimates_version(version)
        .virtual_rows_version(version)
        .virtual_overscan(0.5, 0.25);
    let card = ui::panel_card("review-groups").child(kind_switcher(s));
    if m.by != By::Topic {
        return card.child(list);
    }
    let status = col().w_full().px(10.0).py(8.0).gap(8.0);
    let button = |label| {
        Button::new("review-topics-run", label)
            .medium()
            .build()
            .on_press(|s: &mut State, _: &mut Tx| start_topics(s))
    };
    if m.topic_rx.is_some() || (m.topics_at.is_none() && m.topic_error.is_none()) {
        card.child(status.child(ui::muted("Generating topics")))
    } else if let Some(error) = &m.topic_error {
        card.child(
            status
                .child(ui::muted(error.clone()).w_full().wrap_anywhere())
                .child(button("Retry")),
        )
    } else if m.topics_at != Some(m.fingerprint) {
        card.child(status.child(button("Regenerate"))).child(list)
    } else {
        card.child(list)
    }
}

/// The rail row `i`'s key, read from the flattened cache.
fn rail_key<'a>(s: &'a State, i: usize) -> Cow<'a, str> {
    let m = &s.review;
    let cache = m.rail.borrow();
    match cache.rows.get(i) {
        Some(RailRow::Group(gi)) => match m.groups.get(*gi) {
            Some(group) => format!("group-{}", slug_of(&group.key)).into(),
            None => Cow::Borrowed("group-?"),
        },
        Some(RailRow::Folder { id, .. }) => format!("tree-folder-{id}").into(),
        Some(RailRow::File { path, .. }) => format!("group-file-{path}").into(),
        Some(RailRow::Hunk(gi, ii, _)) => match m.groups.get(*gi).and_then(|g| g.items.get(*ii)) {
            Some(item) => format!("hunk-row-{}", item.index).into(),
            None => Cow::Borrowed("hunk-row-?"),
        },
        Some(RailRow::Detail { key, .. }) => key.clone().into(),
        None => Cow::Borrowed("row-?"),
    }
}

/// Roughly what each rail row measures, bottom padding included, so the
/// scrollbar and jumps are close before a row has been mounted. A mounted
/// row's own measurement takes over from there.
fn rail_estimate(s: &State, i: usize) -> f32 {
    let cache = s.review.rail.borrow();
    match cache.rows.get(i) {
        Some(RailRow::Group(..) | RailRow::Folder { .. } | RailRow::File { .. }) => t::PANEL_ROW_H,
        Some(RailRow::Hunk(..)) => t::PANEL_ROW_H,
        Some(RailRow::Detail { .. }) => 23.0,
        None => 32.0,
    }
}

/// Builds rail row `i` from the flattened cache.
fn rail_row(s: &State, i: usize) -> El {
    let m = &s.review;
    let entry = {
        let cache = m.rail.borrow();
        cache.rows.get(i).cloned()
    };
    let Some(entry) = entry else {
        return el().w_full().h(32.0);
    };
    let inner = match entry {
        RailRow::Detail { text, .. } => detail_line(text),
        RailRow::Folder {
            id,
            name,
            depth,
            total,
            done,
            collapsed,
        } => tree_folder_row(&id, &name, depth, total, done, collapsed),
        RailRow::File {
            group: gi,
            depth,
            name,
            path,
            total,
            done,
        } => {
            let Some(group) = m.groups.get(gi) else {
                return el().w_full().h(32.0);
            };
            tree_file_row(
                group.key.clone(),
                &name,
                &path,
                depth,
                total,
                done,
                m.selected.as_ref() == Some(&group.key),
            )
        }
        RailRow::Group(gi) => {
            let Some(group) = m.groups.get(gi) else {
                return el().w_full().h(32.0);
            };
            let selected = m.selected.as_ref() == Some(&group.key);
            let showing = m.unfolded.contains(&slug_of(&group.key));
            group_row(group, &m.topics, selected, showing)
        }
        RailRow::Hunk(gi, pos, indent) => {
            let Some(group) = m.groups.get(gi) else {
                return el().w_full().h(32.0);
            };
            match group.items.get(pos) {
                Some(item) => {
                    let current = pos == m.current && m.selected.as_ref() == Some(&group.key);
                    hunk_row(group.key.clone(), item, current, indent)
                }
                None => return el().w_full().h(32.0),
            }
        }
    };
    // No presence fade: a marked row leaves this list in the commit the next
    // one takes the selection, and a fading exit would read as the old
    // selection lingering. A group folding still closes on the fold spring.
    el().w_full()
        .fold_glide(t::motion::FOLD)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .child(inner)
}

/// The tone a kind's card tag is drawn in. A colour choice, so it stays with
/// the window rather than in `core`.
fn tone(kind: Kind) -> Tone {
    match kind {
        Kind::Moved | Kind::Renamed => Tone::Info,
        Kind::Reviewed => Tone::Good,
        Kind::Generated | Kind::Unreviewed => Tone::Plain,
    }
}

/// `Kind · File · Commit · ✦ Topic`, across the rail.
///
/// Commit becomes available after the branch's individual diffs land.
/// Topic is offered when `gitten.toml` names a topics command.
fn kind_switcher(s: &State) -> El {
    const BY: [By; 4] = [By::Kind, By::File, By::Commit, By::Topic];
    let m = &s.review;
    let commit = if !m.loaded || m.commit_rx.is_some() {
        Some("Loading commits")
    } else if let Some(reason) = m.commit_error {
        Some(reason)
    } else if m.commit_diffs.is_empty() {
        Some("No commits on this branch")
    } else {
        None
    };
    let topic = s
        .host
        .topics
        .is_empty()
        .then_some("No topics command in gitten.toml");
    let segments = vec![
        Segment::new("Kind"),
        Segment::new("File"),
        Segment::new("Commit").unavailable(commit),
        Segment::new("Topic").ai().unavailable(topic),
    ];
    Segmented::new(
        "review-kind",
        segments,
        BY.iter().position(|by| *by == m.by),
    )
    .fill()
    .build(&s.pills, |s, i, _tx| s.review.group_by(BY[i]))
    .mx(2.0)
    .mt(2.0)
    .mb(6.0)
}

fn marker(kind: Kind) -> El {
    match kind {
        Kind::Unreviewed => ui::dot(t::text(), 8.0),
        Kind::Moved => ui::ring(t::info(), 8.0),
        Kind::Renamed => ui::ring(t::muted(), 8.0),
        Kind::Generated => ui::dot(t::line_float(), 8.0),
        Kind::Reviewed => el()
            .size(8.0, 8.0)
            .items_center()
            .justify_center()
            .child(ui::words("✓", t::caption(), t::accent_text())),
    }
}

/// A kind, commit or topic group's heading. Its chevron reflects what is actually
/// showing under it (`showing`: the group's hunks when selected, its
/// detail lines whenever flattened in, neither while folded) — a group
/// that is not selected shows no hunks, so its chevron points right
/// until choosing it makes them show. Pressing the chevron folds what
/// shows, or chooses the group when nothing shows; pressing the heading
/// itself chooses the group (and opens it, in `select_group`).
fn group_row(group: &Group, topics: &[Topic], selected: bool, showing: bool) -> El {
    let slug = slug_of(&group.key);
    let label = match &group.key {
        GroupKey::Kind(kind) => row()
            .grow(1.0)
            .items_center()
            .gap(8.0)
            .child(marker(*kind))
            .child(ui::words(kind.name().to_string(), t::ui(), t::text())),
        GroupKey::Topic { index, title } => {
            let mut label = col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(ui::words(title.clone(), t::ui(), t::text()).w_full().wrap());
            if let Some(topic) = index.and_then(|i| topics.get(i))
                && !topic.why.is_empty()
            {
                label = label.child(
                    ui::words(topic.why.clone(), t::caption(), t::faint())
                        .w_full()
                        .wrap(),
                );
            }
            label
        }
        GroupKey::Commit { sha, subject } => row()
            .grow(1.0)
            .min_w(0.0)
            .items_center()
            .gap(8.0)
            .child(
                ui::words(subject.clone(), t::ui(), t::text())
                    .w(0.0)
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate()
                    .help(subject.clone()),
            )
            .child(
                ui::words(
                    sha.chars().take(7).collect::<String>(),
                    t::caption(),
                    t::faint(),
                )
                .shrink_by(0.0),
            ),
        GroupKey::File(_) => unreachable!("file headings use the tree"),
    };
    let key = group.key.clone();
    let toggle_key = group.key.clone();
    let chevron = ui::disclosure(format!("group-{slug}-toggle"), showing)
        .focusable(true)
        .help(if showing { "Fold" } else { "Expand" })
        .on_press(move |s: &mut State, _: &mut Tx| {
            s.review.toggle_unfolded(toggle_key.clone());
        });
    row()
        .key(format!("group-{slug}"))
        .w_full()
        .px(10.0)
        .min_h(t::PANEL_ROW_H)
        .py(5.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if selected {
            t::row_on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t::row_on())
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| s.review.select_group(key.clone()))
        .child(chevron)
        .child(label)
        .child(ui::words(group.items.len().to_string(), t::caption(), t::muted()).shrink_by(0.0))
}

/// A File-view folder heading: chevron, the (compacted) folder name and
/// its reviewed/total hunk count, or a ✓ when everything under it is
/// reviewed. The chevron and the row alike fold and open it.
fn tree_folder_row(
    id: &str,
    name: &str,
    depth: usize,
    total: usize,
    done: usize,
    collapsed: bool,
) -> El {
    let row_id = id.to_string();
    let chevron_id = id.to_string();
    let chevron = ui::disclosure(format!("tree-folder-{id}-toggle"), !collapsed)
        .focusable(true)
        .help(if collapsed { "Expand" } else { "Fold" })
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            s.review.toggle_tree_folder(chevron_id.clone())
        });
    let trailing = if total > 0 && done == total {
        marker(Kind::Reviewed)
    } else {
        let text = if done == 0 {
            total.to_string()
        } else {
            format!("{done}/{total}")
        };
        ui::words(text, t::caption(), t::muted()).shrink_by(0.0)
    };
    row()
        .key(format!("tree-folder-{id}"))
        .w_full()
        .pl(10.0 + depth as f32 * t::TREE_INDENT)
        .pr(10.0)
        .min_h(t::PANEL_ROW_H)
        .py(5.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(rune::Color::TRANSPARENT)
        .hover_fill(t::row_on())
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| s.review.toggle_tree_folder(row_id.clone()))
        .child(chevron)
        .child(
            ui::words(name.to_string(), t::ui(), t::text())
                .min_w(0.0)
                .truncate()
                .help(id.to_string()),
        )
        .child(ui::spring())
        .child(trailing)
}

/// A File-view file row: the file name only (its folders are the rows
/// above), its hunk count, or a ✓ when every hunk is reviewed. No
/// chevron: the hunks under a file show because the file is selected,
/// not because anyone folded them open, so a chevron here would point
/// down for the selected file and right for every other — the same lie
/// the kind groups had. Pressing the row selects the file, as a
/// File-view group heading did.
fn tree_file_row(
    key: GroupKey,
    name: &str,
    path: &str,
    depth: usize,
    total: usize,
    done: usize,
    selected: bool,
) -> El {
    let trailing = if total > 0 && done == total {
        marker(Kind::Reviewed)
    } else {
        ui::words(total.to_string(), t::caption(), t::muted()).shrink_by(0.0)
    };
    row()
        .key(format!("group-file-{path}"))
        .w_full()
        // Indented past a folder's chevron and gap, so the name aligns
        // with the folder names at this depth.
        .pl(10.0 + depth as f32 * t::TREE_INDENT + 26.0)
        .pr(10.0)
        .min_h(t::PANEL_ROW_H)
        .py(5.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if selected {
            t::row_on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t::row_on())
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| s.review.select_group(key.clone()))
        .child(
            ui::words(name.to_string(), t::ui(), t::text())
                .min_w(0.0)
                .truncate()
                .help(path.to_string()),
        )
        .child(ui::spring())
        .child(trailing)
}

/// One hunk, named by its file and line, or by its line alone under a
/// heading that already names the file.
fn hunk_row(group: GroupKey, item: &HunkItem, current: bool, indent: f32) -> El {
    let label = match (&group, item.line_start) {
        (_, 0) => ui::name_and_dir(&item.path, current),
        (GroupKey::File(_), line) => {
            let ink = if current { t::text_strong() } else { t::text() };
            ui::words(format!("Line {line}"), t::ui(), ink)
                .grow(1.0)
                .min_w(0.0)
                .truncate()
        }
        (_, line) => ui::name_and_dir(&format!("{}:{line}", item.path), current),
    };
    let stats = crate::screens::changes::card::stats(item.added, item.removed, 0);
    let id = item.id.clone();
    row()
        .key(format!("hunk-row-{}", item.index))
        // Marking it reviewed moves the row to the Reviewed group.
        .w_full()
        .pl(indent)
        .pr(10.0)
        .min_h(t::PANEL_ROW_H)
        .py(5.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if current {
            t::row_on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t::row_on())
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| s.review.select_item(group.clone(), &id))
        .child(label)
        .child(stats)
}

fn detail_line(text: String) -> El {
    el().w_full().pl(26.0).pr(10.0).pb(4.0).child(
        ui::words(text.clone(), t::mono_small(), t::muted())
            .min_w(0.0)
            .truncate()
            .help(text),
    )
}

// -------------------------------------------------------------- main pane

/// The cards viewport scrolled: the current hunk follows, so `v`, `c`,
/// the Reviewed button and the rails all name the card at the top of
/// the pane the reader is looking at.
///
/// Only a hand scroll moves the selection — wheel and trackpad input
/// (`Direct`) and its coasting (`Momentum`). A `Programmatic` move is a
/// placement the keyboard asked for (`scroll_current`): it goes to the
/// selection those keys already set. The landing agrees for a top
/// placement, and for a reveal the keyboard's hunk stays current even
/// though it lands at the viewport's edge — the next hand scroll takes
/// over from there.
/// `None` (first layout, a resize) and `EdgeReturn` (rubber-band
/// settling back into range) likewise leave the selection alone.
///
/// Commits only when the in-view card actually changes: a frame the
/// probe stays inside the current card changes nothing the view reads
/// and says so with `live_only`, so a scroll runs no view commits but
/// at the boundaries it crosses. Following never scrolls this pane —
/// it only re-points the selection (and, in the rail, reveals the
/// selected row if it has scrolled out of view there).
fn cards_scrolled(s: &mut State, pos: ScrollPos, tx: &mut Tx) {
    s.review.scroll_y.set(pos.offset[1]);
    if !matches!(pos.source, ScrollSource::Direct | ScrollSource::Momentum) {
        tx.live_only();
        return;
    }
    let m = &mut s.review;
    let Some(candidate) = m.in_view_pos(pos.offset[1]) else {
        tx.live_only();
        return;
    };
    if candidate == m.current {
        tx.live_only();
        return;
    }
    m.current = candidate;
    notes_ui::follow(m, tx);
    // The hunk the reader landed on shows in the rail, folded or not,
    // as it does for a pressed row (`select_item` opens its group the
    // same way; in File view `expand` opens the file's folders).
    if let Some(key) = m.selected.clone() {
        m.expand(&key);
    }
    let Some(item) = m.current_item() else {
        return;
    };
    // Reveal, not place: `scroll_into_view` moves the rail viewport
    // only as far as putting the row on screen takes, and not at all
    // while it is already showing.
    tx.scroll_into_view(format!("hunk-row-{}", item.index));
}

fn main_pane(s: &State) -> El {
    let m = &s.review;
    let mut main = col()
        .key("review-main")
        .on_layout(|s: &mut State, r| {
            let m = &mut s.review;
            m.view_h.set(r[3]);
            let width = r[2] - t::DIFF_INSET;
            if m.width != width {
                m.width = width;
                m.shared_width.store(width.to_bits(), Ordering::Relaxed);
                m.reflow(&s.host);
            }
        })
        .w_full()
        .h_full()
        .pl(t::PAGE_PL)
        .pr(t::PAGE_PR)
        .pt(MAIN_PT)
        .pb(t::PAGE_PB);
    // Only laying cards out can leave some behind: with none shown, asking
    // for frames would never end.
    m.pending.set(false);
    if !m.loaded || (m.by == By::Commit && m.commit_rx.is_some()) {
        main = main
            .items_center()
            .justify_center()
            .child(ui::muted("loading"));
    } else if m.groups.is_empty() {
        main = main
            .items_center()
            .justify_center()
            .child(ui::muted(if m.base.is_empty() {
                "No review base".to_owned()
            } else {
                format!("no changes against {}", m.base_name())
            }));
    } else if let Some(group) = m.group() {
        m.lay_shown(&s.host);
        let count = group.items.len();
        let version = m.heights_version();
        let rows_version = m.rows_version;
        // One virtual row per item of the current group: only the cards near
        // the viewport are built, laid out and shaped, however many hunks the
        // branch carries. The 12 pt gap between cards rides inside each row
        // as bottom padding, since virtual rows stack without one.
        let list = col()
            .key("review-cards")
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows::<State>(count, 180.0, card_key, card_row)
            .virtual_row_estimates(card_estimate)
            .virtual_row_estimates_version(version)
            .virtual_rows_version(rows_version)
            .virtual_overscan(0.5, 0.25);
        main = main.child(list);
    }
    ui::bar(
        main.scroll(Default::default())
            .on_scroll_offset_state(cards_scrolled),
    )
}

/// Row `i` of the cards column is the current group's `i`-th hunk, keyed as
/// `scroll_current` addresses it.
fn card_key<'a>(s: &'a State, i: usize) -> Cow<'a, str> {
    match s.review.group().and_then(|g| g.items.get(i)) {
        Some(item) => format!("hunk-{}", item.index).into(),
        None => Cow::Borrowed("hunk-?"),
    }
}

/// Row `i`: that hunk's card, with the gap to the next card in its padding.
/// It comes, goes and folds at once.
fn card_row(s: &State, i: usize) -> El {
    let m = &s.review;
    let mark = crate::keys::cap(s, "review", "review.mark");
    let Some(item) = m.group().and_then(|g| g.items.get(i)) else {
        return el().w_full();
    };
    let reviewed = m.reviewed.contains(&item.id);
    el().w_full()
        .pb(t::CARD_GAP)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .child(hunk_card(s, item, &mark, reviewed))
}

/// What row `i` will measure, before it mounts ([`Model::card_height`]).
/// A mounted card's own measurement takes over; this only has to be close
/// for the scrollbar and for jumps to land near the card.
fn card_estimate(s: &State, i: usize) -> f32 {
    let m = &s.review;
    match m.group().and_then(|g| g.items.get(i)) {
        Some(item) => m.card_height(item),
        None => 180.0,
    }
}

/// A hunk's card drawn in the given reviewed state.
fn hunk_card(s: &State, item: &HunkItem, mark: &str, reviewed: bool) -> El {
    let (m, theme) = (&s.review, &s.host.theme);
    if item.kind == Kind::Moved {
        return moved_card(s, item, reviewed, mark);
    }
    // One shrinking row for the path and its range, the rail's hunk row
    // flattened the same way: the directory truncates first, then the
    // range (`shrink_by(1000)` against the name's `truncate` at 1), and the
    // file name only once it alone is wider than the room left. The tag
    // and the Reviewed button never shrink; the spring after the tag
    // still takes whatever room is left.
    let (dir, name) = ui::path_parts(&item.path);
    let mut label = row()
        .shrink()
        .min_w(0.0)
        .items_center()
        .child(dir)
        .child(name);
    if let Some(text) = range_text(item) {
        label = label.child(ui::muted(text).truncate().shrink_by(1000.0).ml(10.0));
    }
    let open = m.open(item, reviewed);
    let picture = m.pictures.get(&item.id).filter(|_| open);
    let key = format!("hunk-{}", item.index);
    let card = ui::card(format!("hunk-{}", item.index)).child(
        // The head sticks while its card scrolls through the viewport: a
        // card taller than the pane keeps its path, range, tag and
        // Reviewed button at the viewport's top until the card's bottom
        // pushes it off. Flush with the top, so no line sliver shows in
        // the pane's padding above it; the head's own fill is opaque, so
        // lines pass under it, not through it.
        ui::card_head()
            .sticky_top(0.0)
            .child(fold_chevron(item, open))
            .child(label)
            .children(
                (item.kind != Kind::Unreviewed).then(|| ui::tag(item.kind.tag(), tone(item.kind))),
            )
            .child(ui::spring())
            .children(presentation(s, item))
            .children(picture.and_then(|of| media::open_button(s, shelf, &key, of)))
            .child(stats(item.added, item.removed, 0))
            .child(reviewed_button(item, reviewed, mark)),
    );
    if !open {
        return card;
    }
    if let Some(of) = picture {
        return card.child(m.media.view(s, shelf, &key, of, m.width));
    }
    card.child(
        col()
            .key(format!("hunk-{}-body", item.index))
            .w_full()
            .pb(t::CARD_PB)
            .children(m.band(item).map(diff::band))
            .children(painted_lines(m, item, theme)),
    )
}

fn fold_chevron(item: &HunkItem, open: bool) -> El {
    let id = item.id.clone();
    ui::disclosure(format!("hunk-{}-fold", item.index), open)
        .focusable(true)
        .help(if open { "Fold" } else { "Expand" })
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.settle();
            s.review.toggle_card(&id);
        })
}

fn moved_card(s: &State, item: &HunkItem, reviewed: bool, mark: &str) -> El {
    let (m, theme) = (&s.review, &s.host.theme);
    let expanded = m.shown.contains(&item.id) && m.open(item, reviewed);
    let id = item.id.clone();
    let lines_text = format!("moved, unchanged · {}", ui::count(item.lines.len(), "line"));
    // The hunk card's flattened row, with the detail and the line count as
    // the matter that shrinks between the directory and the name. Show
    // and Reviewed never shrink.
    let (dir, name) = ui::path_parts(&item.path);
    let mut label = row()
        .shrink()
        .min_w(0.0)
        .items_center()
        .child(dir)
        .child(name);
    if let Some(detail) = &item.detail {
        label = label.child(
            ui::words(detail.clone(), t::mono_small(), t::text())
                .truncate()
                .shrink_by(1000.0)
                .ml(10.0),
        );
    }
    label = label.child(ui::muted(lines_text).truncate().shrink_by(1000.0).ml(10.0));
    // Stuck like a hunk card's head, and filled like it so the lines
    // scrolling under it stay covered.
    let head = ui::card_head()
        .sticky_top(0.0)
        .child(icon(&ui::ICON_MOVED, 14.0).color(t::info()).shrink_by(0.0))
        .child(label)
        .child(ui::spring())
        .children(presentation(s, item))
        .child(
            Button::new(
                format!("hunk-{}-show", item.index),
                if expanded { "Hide" } else { "Show" },
            )
            .medium()
            .ghost()
            .build()
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.settle();
                if !s.review.shown.remove(&id) {
                    s.review.shown.insert(id.clone());
                }
                // The card's height estimate follows what it now shows.
                s.review.estimates_version = s.review.estimates_version.wrapping_add(1);
            }),
        )
        .child(reviewed_button(item, reviewed, mark));
    let card = ui::card(format!("hunk-{}", item.index)).child(head);
    if !expanded {
        return card;
    }
    card.child(
        col()
            .key(format!("hunk-{}-body", item.index))
            .w_full()
            .pb(t::CARD_PB)
            .children(painted_lines(m, item, theme)),
    )
}

fn reviewed_button(item: &HunkItem, reviewed: bool, mark: &str) -> El {
    let id = item.id.clone();
    let mut button = Button::new(format!("hunk-{}-reviewed", item.index), "Reviewed").medium();
    if !mark.is_empty() {
        button = button.keys(mark);
    }
    let button = if reviewed {
        button.ghost().icon(&ui::ICON_TICK, t::accent())
    } else {
        button
    };
    button.build().on_press(move |s: &mut State, tx: &mut Tx| {
        if s.review.reviewed.contains(&id) {
            tx.settle();
            s.review.toggle(id.clone());
        } else {
            mark_reviewed(s, tx, id.clone());
        }
    })
}

fn range_text(item: &HunkItem) -> Option<String> {
    if item.line_start == 0 {
        return None;
    }
    if item.line_end <= item.line_start {
        Some(format!("line {}", item.line_start))
    } else {
        Some(format!("lines {}–{}", item.line_start, item.line_end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(index: usize, lines: usize) -> HunkItem {
        HunkItem {
            index,
            id: HunkId {
                commit: None,
                path: format!("f{index}.rs"),
                header: format!("@@ {index}"),
            },
            kind: Kind::Unreviewed,
            path: format!("f{index}.rs"),
            header: String::new(),
            lines: (0..lines)
                .map(|_| gitten_core::DiffLine {
                    kind: gitten_core::LineKind::Context,
                    old_no: None,
                    new_no: None,
                    text: "".into(),
                    moved: false,
                })
                .collect(),
            line_start: 0,
            line_end: 0,
            added: 0,
            removed: 0,
            detail: None,
        }
    }

    fn model(items: Vec<HunkItem>) -> Model {
        let mut m = Model::default();
        let key = GroupKey::Kind(Kind::Unreviewed);
        m.groups = vec![Group {
            key: key.clone(),
            items,
        }];
        m.selected = Some(key);
        m
    }

    #[test]
    fn in_view_hands_over_when_only_a_headful_remains() {
        // No painted lines, so each card measures its head, its foot and the
        // gap: 60 pt a row, tops at 0, 60, 120 in prefix points. The probe
        // sits a head (40) below the offset, less the pane's 2 pt top
        // padding, so it crosses into row 1 at offset 22 — exactly when row
        // 0 has a headful left above the fold.
        let m = model(vec![item(0, 0), item(1, 0), item(2, 0)]);
        assert_eq!(m.in_view_pos(0.0), Some(0));
        assert_eq!(m.in_view_pos(21.0), Some(0));
        assert_eq!(m.in_view_pos(22.0), Some(1));
        assert_eq!(m.in_view_pos(82.0), Some(2));
    }

    #[test]
    fn in_view_stays_inside_a_tall_card_and_clamps_at_the_bottom() {
        // A 10-line card measures 40 + 10*21 + 8 + 12 = 270 pt.
        let m = model(vec![item(0, 10), item(1, 0)]);
        assert_eq!(m.in_view_pos(0.0), Some(0));
        assert_eq!(m.in_view_pos(231.0), Some(0));
        assert_eq!(m.in_view_pos(232.0), Some(1));
        assert_eq!(m.in_view_pos(999_999.0), Some(1));
        assert_eq!(m.in_view_pos(-50.0), Some(0));
    }

    #[test]
    fn in_view_is_none_without_a_group() {
        assert_eq!(Model::default().in_view_pos(0.0), None);
    }
}
