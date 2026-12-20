//! Review: a branch's changes against its selected base — grouped by kind,
//! file, commit or topic, marked reviewed as you go, with the comments and
//! destination for them in the right rail.
//!
//! The reviewed set lives in this screen's [`Model`] for now; later it will be
//! keyed by patch-id so it survives a rebase, and the AI summary and claims
//! slot into the `In view` block.

use gitten_core::notes::{self as ai_notes, Note, NoteKind};
use gitten_core::topics::{self, Topic};
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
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
use gitten_core::theme::Theme;
use gitten_core::tree::{self, RowKind, Tree};
use rune::{
    Align, Anim, AnimExt, El, GrowthSpec, Key, KeyEvent, ScrollPos, ScrollSource, Side, TextEdit,
    Tx, WakeKey, col, el, icon, row, text_input,
};

use crate::diff;
use crate::shell;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Tone};

mod notes_ui;

/// The left rail's width on this screen.
const LEFT_W: f32 = 286.0;
/// The right rail's width on this screen.
const RIGHT_W: f32 = 300.0;
/// The strip's progress bar.
const BAR_W: f32 = 110.0;
const BAR_H: f32 = 4.0;
/// The cards pane's top padding, and the inset a top placement
/// measures its header from: where a placed card's header sits.
const MAIN_PT: f32 = 16.0;
/// The keyed wakes the mark slide and the next card's rise run on: one
/// replaces and cancels cleanly, so a rapid `v` re-arms the same key rather
/// than stacking timers.
const LEAVE_KEY: WakeKey = WakeKey::new(0x5245_4c41);
const RISE_KEY: WakeKey = WakeKey::new(0x5249_5345);

/// A draft comment attached to the hunk it was written on.
#[derive(Clone, Debug)]
struct Comment {
    path: String,
    line: u32,
    text: String,
}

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
}

/// A marked hunk sliding away: already reviewed and regrouped (the rail
/// and the counts have moved on), but its card stays mounted one extra
/// row, at its old place and its old height, while it slides left and
/// fades. The next card keeps its place below it meanwhile, so the two
/// never share a place; when the slide lands the row goes and the next
/// header is placed at the top. `due` is the `Tx::clock` the slide ends,
/// `token` the animation-completion token that can land it sooner (it does
/// at once under Reduce Motion, when the travel track collapses).
struct Leaving {
    item: HunkItem,
    pos: usize,
    group: GroupKey,
    token: u64,
    due: f64,
}

/// The next card rising into the top place the leaving card vacated:
/// first held at its start pose (`going == false`, one frame), then let
/// go to its place on the rise curves. `placed` is the clock that placed
/// it; the flip waits for a later clock, because the follow-up poll of
/// the same frame runs at the same clock and must not let it go before
/// it has been drawn low.
struct Rise {
    id: HunkId,
    going: bool,
    placed: f64,
    due: f64,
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
    base: String,
    candidates: Vec<(String, u32)>,
    files: Arc<Vec<FileDiff>>,
    fingerprint: u64,
    topics: Vec<Topic>,
    topics_at: Option<u64>,
    topic_rx: Option<Receiver<(u64, TopicBatch)>>,
    topic_error: Option<String>,
    /// The ✦ notes for `fingerprint`'s diff, and the generation in
    /// flight for them. Asked for by the In view rail's button (or the
    /// `review.notes` key), cached beside the topics by diff.
    notes: Vec<Note>,
    notes_at: Option<u64>,
    notes_rx: Option<Receiver<(u64, NoteBatch)>>,
    notes_error: Option<String>,
    /// Notes the reader dismissed, by identity. Session state like the
    /// reviewed set: a fresh diff starts un-dismissed, and a regenerate
    /// clears the set with the answer it replaces.
    notes_dismissed: HashSet<String>,
    commits: usize,
    commit_diffs: Vec<CommitDiff>,
    commit_rx: Option<Receiver<CommitBatch>>,
    commit_error: Option<&'static str>,
    loaded: bool,
    loaded_head: Option<HeadState>,
    requested_head: Option<HeadState>,
    rx: Option<Receiver<Loaded>>,
    groups: Vec<Group>,
    reviewed: HashSet<HunkId>,
    by: By,
    selected: Option<GroupKey>,
    current: usize,
    /// Moved hunks the person opened with `Show`.
    shown: HashSet<HunkId>,
    comments: Vec<Comment>,
    comment: TextEdit,
    target: Target,
    /// What the cards draw: the loaded files coloured by the theme, and
    /// where each hunk sits in them.
    width: f32,
    painted: Vec<diff::File>,
    painted_at: HashMap<HunkId, (usize, usize)>,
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
    /// Bumped only when the selected group's card sequence changes, so
    /// the cards list skips re-deriving its row keys while it stands, and
    /// a mark that leaves the sequence alone (every mark by file) does
    /// not rekey the list at all.
    rows_version: u64,
    /// The left rail flattened into one indexable sequence for its virtual
    /// list, rebuilt only when the groups or the selection change.
    rail: RefCell<RailCache>,
    /// Groups whose rail rows are folded away to their heading, by slug
    /// (`GroupKey` has no `Hash`; the slug is its stable rail identity).
    collapsed: HashSet<String>,
    /// Bumped when a group collapses or expands, so the rail cache knows
    /// its flattened sequence changed without a regroup.
    collapsed_version: u64,
    /// File view's tree over the groups (leaf `i` is group `i`), rebuilt
    /// with the groups in [`Model::rebuild`]; the rail folds it through
    /// `core::tree` rather than repeating each file's directory.
    tree: Tree,
    /// File-view folders folded in the rail, by their tree id.
    tree_collapsed: HashSet<String>,
    /// Bumped when a tree folder folds or opens, as `collapsed_version`
    /// is for kind groups.
    tree_collapsed_version: u64,
    /// A marked card still sliding away, and the next card rising into
    /// its place. At most one of each, and never for long.
    leaving: Option<Leaving>,
    rise: Option<Rise>,
    /// Marks handed out so far; a leaving card's completion token.
    mark_gen: u64,
    /// Reduce Motion as the view sees it (`Cx::is_reduced_motion`): the
    /// shell records it here (a `Cell`, because the view takes `&State`),
    /// and marking checks it before keeping any card mounted on a timer.
    /// Until that line lands with the Motion setting, the system setting
    /// still reaches the slide through Rune's own track reduction: the
    /// travel lands at once and its completion lands the card with it.
    reduced_motion: Cell<bool>,
}

/// Cached card-row tops (see [`Model::row_tops`]): `tops[i]` is where
/// row `i` starts in the cards content, before the pane's top padding.
#[derive(Default)]
struct RowTops {
    version: u64,
    selected: Option<GroupKey>,
    tops: Vec<f32>,
}

/// One row of the left rail's virtual list: a kind-group header, a
/// file-tree folder or file header (File view), a hunk under the
/// selected group, or one of the detail lines a Renamed/Generated group
/// carries. Indices point into [`Model::groups`]; a tree file's `group`
/// is its tree leaf. `Group`'s flag says its detail lines are in the
/// flattened rows under it.
#[derive(Clone)]
enum RailRow {
    Group(usize, bool),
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
    for_collapsed: u64,
    for_tree_collapsed: u64,
    selected: Option<GroupKey>,
    rows: Vec<RailRow>,
}

impl Model {
    pub(crate) fn reflow(&mut self, host: &gitten_core::host::Host) {
        for f in &mut self.painted {
            f.reflow(self.width, host);
        }
        self.estimates_version = self.estimates_version.wrapping_add(1);
        self.rows_version = self.rows_version.wrapping_add(1);
    }
    pub(crate) fn invalidate_paint(&mut self) {
        self.rx = None;
        self.commit_rx = None;
        self.loaded = false;
    }

    /// Records Reduce Motion for the mark paths; the shell calls this
    /// from the view with `Cx::is_reduced_motion()`.
    pub fn set_reduced_motion(&self, on: bool) {
        self.reduced_motion.set(on);
    }

    fn motion_reduced(&self) -> bool {
        self.reduced_motion.get()
    }

    /// The leaving card, while the group it left is still the one shown.
    /// Selection changes land it first (see the handlers), so this is the
    /// belt to that brace.
    fn leaving_here(&self) -> Option<&Leaving> {
        self.leaving
            .as_ref()
            .filter(|l| self.selected.as_ref() == Some(&l.group))
    }

    fn apply(&mut self, loaded: Loaded, host: &gitten_core::host::Host) {
        // A fresh load supersedes a slide or a rise in flight: the card
        // they named may not mean the same thing in the new files.
        self.leaving = None;
        self.rise = None;
        self.base = loaded.base;
        self.candidates = loaded.candidates;
        self.menu = false;
        self.commit_diffs.clear();
        self.painted.clear();
        self.painted_at.clear();
        self.append_paint(&loaded.files, &loaded.prepared, None, host);
        if self.fingerprint != loaded.fingerprint {
            self.topic_error = None;
            // A new diff's notes are not yet asked for, and the old
            // diff's notes anchored to lines that may mean something
            // else here — they go with the old fingerprint.
            self.notes_error = None;
            self.notes.clear();
            self.notes_at = None;
            self.notes_dismissed.clear();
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
        prepared: &Prepared,
        commit: Option<&str>,
        host: &gitten_core::host::Host,
    ) {
        let base = self.painted.len();
        self.painted.extend(diff::paint(prepared, host, self.width));
        for (f, file) in files.iter().enumerate() {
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
            && cache.for_collapsed == self.collapsed_version
            && cache.for_tree_collapsed == self.tree_collapsed_version
            && cache.selected == self.selected
        {
            return;
        }
        cache.version = cache.version.wrapping_add(1);
        cache.for_version = self.estimates_version;
        cache.for_collapsed = self.collapsed_version;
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
                        if selected {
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
            // A collapsed group contributes only its heading: its hunk and
            // detail rows fold away until it is opened again.
            let folded = self.collapsed.contains(&slug_of(&group.key));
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
            rows.push(RailRow::Group(gi, !details.is_empty()));
            if folded {
                continue;
            }
            if self.selected.as_ref() == Some(&group.key) {
                for ii in 0..group.items.len() {
                    rows.push(RailRow::Hunk(gi, ii, 26.0));
                }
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

    /// A note's identity for the dismissed set: where it anchors, what
    /// kind it is and what it says. The same note regenerated for the
    /// same diff dismisses again; a reworded one is a new note.
    fn note_key(note: &Note) -> String {
        format!(
            "{}:{}-{}:{:?}:{}",
            note.path, note.start, note.end, note.kind, note.body
        )
    }

    /// The notes still showing on `item`, by their index in `notes` —
    /// the index is the inline row's key, stable while the answer stands.
    fn visible_notes<'a>(&'a self, item: &HunkItem) -> Vec<(usize, &'a Note)> {
        self.notes
            .iter()
            .enumerate()
            .filter(|(_, note)| {
                !self.notes_dismissed.contains(&Self::note_key(note))
                    && ai_notes::on_hunk(note, &item.path, item.line_start, item.line_end)
            })
            .collect()
    }

    /// Every note not dismissed, whatever hunk it anchors to.
    fn visible_note_count(&self) -> usize {
        self.notes
            .iter()
            .filter(|note| !self.notes_dismissed.contains(&Self::note_key(note)))
            .count()
    }

    /// Roughly what `item`'s notes add to its card, for the height
    /// estimate a card is measured by before it mounts: a head row and
    /// a body line or two per note, which is what `note_row` draws.
    fn notes_height(&self, item: &HunkItem) -> f32 {
        self.visible_notes(item)
            .iter()
            .map(|(_, note)| 44.0 + (note.body.chars().count() / 52) as f32 * 17.0)
            .sum()
    }

    /// Dismisses one note and re-measures the cards it stood on.
    fn dismiss_note(&mut self, key: String) {
        if self.notes_dismissed.insert(key) {
            self.estimates_version = self.estimates_version.wrapping_add(1);
            self.rows_version = self.rows_version.wrapping_add(1);
        }
    }

    /// The settled head, cached visual rows and trailing gap. The same
    /// painted rows supply both the virtual estimate and mounted layout.
    fn card_height(&self, item: &HunkItem) -> f32 {
        self.height_of(item, self.reviewed.contains(&item.id))
    }

    /// [`Self::card_height`] as a card in the given reviewed state
    /// measures: the leaving snapshot is drawn unreviewed, at the height
    /// it occupied the frame before the mark.
    fn height_of(&self, item: &HunkItem, reviewed: bool) -> f32 {
        let lines = self
            .painted_at
            .get(&item.id)
            .map(|&(f, h)| self.painted[f].hunks[h].height())
            .unwrap_or_else(|| item.lines.len() as f32 * t::LINE_H);
        let (head, shown) = if item.kind == Kind::Moved {
            // `py(10)` over a small button: 44 pt of head, lines only when
            // the person opened it and it is not reviewed.
            let expanded = self.shown.contains(&item.id) && !reviewed;
            (44.0, expanded.then_some(lines))
        } else {
            (t::CARD_HEAD_H, (!reviewed).then_some(lines))
        };
        // Notes ride inside the body the lines fold with, so they add
        // their height only while the body is showing.
        let notes = if shown.is_some() {
            self.notes_height(item)
        } else {
            0.0
        };
        head + shown.unwrap_or_default() + notes + 12.0
    }

    /// Rebuilds the cached row tops when the heights or the shown group
    /// moved under them ([`Model::row_tops`]).
    fn sync_row_tops(&self) {
        {
            let cache = self.row_tops.borrow();
            if cache.version == self.estimates_version && cache.selected == self.selected {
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
            version: self.estimates_version,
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

    /// Opens a group in the rail (a no-op when it is already open). In
    /// File view the group is a file, so this opens every tree folder
    /// holding it: landing on a file inside a folded folder opens the
    /// folder, as landing on a folded group opens the group.
    fn expand(&mut self, key: &GroupKey) {
        if self.collapsed.remove(&slug_of(key)) {
            self.collapsed_version = self.collapsed_version.wrapping_add(1);
        }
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

    /// Folds a group's rail rows away to its heading, or opens them again.
    fn toggle_collapsed(&mut self, key: GroupKey) {
        let slug = slug_of(&key);
        if !self.collapsed.remove(&slug) {
            self.collapsed.insert(slug);
        }
        self.collapsed_version = self.collapsed_version.wrapping_add(1);
    }

    fn select_group(&mut self, key: GroupKey) {
        if self.groups.iter().any(|g| g.key == key) {
            // Choosing a group chooses its first hunk, and a hunk the
            // reader is on is never folded away.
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
        if !self.reviewed.remove(&id) {
            self.reviewed.insert(id.clone());
        }
        self.rebuild();
        // Marking a hunk whose group is folded in the rail opens it, so
        // the row the reader just acted on is where they left it.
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
        // Marking lands the reader on a hunk again: its group opens.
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

    fn add_comment(&mut self) {
        let text = self.comment.text.trim().to_string();
        if text.is_empty() {
            return;
        }
        let Some(item) = self.current_item() else {
            return;
        };
        let comment = Comment {
            path: item.path.clone(),
            line: item.line_start,
            text,
        };
        self.comments.push(comment);
        self.comment.clear();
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
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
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
        if let Some(loaded) = answer {
            s.review.apply(loaded, &s.host);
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
                        m.append_paint(&commit.files, &prepared, Some(&commit.sha), &s.host);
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
                Ok(notes) => {
                    m.notes = notes;
                    m.notes_at = Some(id);
                    m.notes_dismissed.clear();
                    // The cards grew (or shrank) by their notes, so the
                    // height estimates and row keys are owed a rebuild.
                    m.estimates_version = m.estimates_version.wrapping_add(1);
                    m.rows_version = m.rows_version.wrapping_add(1);
                }
                Err(e) if id == m.fingerprint => m.notes_error = Some(e),
                Err(_) => {}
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
    // The mark slide's backstop deadline (its animation completion
    // usually lands it first), and the rise's two beats: let go on the
    // first frame after the one that placed it low, clear when its
    // curves have run. Both are fixed spans from the mark, never from
    // the leaving hunk's height.
    if s.review
        .leaving
        .as_ref()
        .is_some_and(|l| tx.clock() >= l.due)
    {
        finalize_leaving(s, tx, true);
        changed = true;
    }
    let rise_flip = s
        .review
        .rise
        .as_ref()
        .is_some_and(|r| !r.going && tx.clock() > r.placed);
    let rise_done = s
        .review
        .rise
        .as_ref()
        .is_some_and(|r| r.going && tx.clock() >= r.due);
    if rise_flip {
        if let Some(rise) = &mut s.review.rise {
            rise.going = true;
            rise.due = tx.clock() + f64::from(t::motion::MARK_RISE_S);
        }
        tx.wake_after_key(RISE_KEY, Duration::from_secs_f32(t::motion::MARK_RISE_S));
        // A poll commit nothing prompted lands its changes at once;
        // the rise is a change the mark prompted, one frame removed.
        tx.animated();
        changed = true;
    } else if rise_done {
        s.review.rise = None;
        changed = true;
    }
    if s.screen == Screen::Review {
        let need = s.review.rx.is_none() && (!s.review.loaded || s.review.loaded_head != s.head);
        if need {
            s.review.requested_head = s.head.clone();
            let host = s.host.clone();
            let overrides = s.changes.overrides.clone();
            let choice = branch(&s.head)
                .and_then(|key| s.review.choices.get(key))
                .cloned();
            let (tx, rx) = std::sync::mpsc::channel();
            let wake = s.waker.clone();
            s.review.commit_error = None;
            s.review.commit_rx = Some(s.spawn_read(move |repo| {
                let candidates = gitten_app::acquire::review_bases(repo, &host.review_bases);
                let base = choice
                    .filter(|c| candidates.iter().any(|(b, _)| b == c))
                    .or_else(|| gitten_core::refs::pick_base(&candidates).map(str::to_owned))
                    .unwrap_or_default();
                let combined = load_review(repo, &host, &overrides, base.clone(), candidates);
                let count = combined.commits;
                tx.send(combined).map_err(|_| "Review closed")?;
                if let Some(wake) = wake {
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
    changed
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
    let mut batch = Vec::new();
    for commit in log.into_iter().rev().filter(|c| c.parents.len() <= 1) {
        let sha = commit.sha;
        let reload = Reload::Diff {
            source: DiffSource::Commit { sha: sha.clone() },
        };
        let Ok(Reloaded::Diff { files, .. }) = refresh::load(&reload, repo, host, overrides) else {
            return Err("Commit load failed");
        };
        let prepared = diff::prepare(&files, host);
        batch.push((
            CommitDiff {
                sha,
                subject: commit.subject,
                files,
            },
            prepared,
        ));
    }
    Ok(batch)
}

fn load_review(
    repo: &dyn gitten_git::Repo,
    host: &Host,
    overrides: &Overrides,
    base: String,
    candidates: Vec<(String, u32)>,
) -> Loaded {
    let diff = Reload::Diff {
        source: DiffSource::Revspec {
            arg: format!("{base}...HEAD"),
        },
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
    Loaded {
        fingerprint: topics::fingerprint(&files),
        base,
        candidates,
        files,
        prepared,
        commits,
    }
}

// ------------------------------------------------------------------ strip

/// Mount before the strip so Rune lifts the menu over the diff cards.
pub fn base_overlay(mut root: El, m: &Model) -> El {
    if m.menu {
        let mut list = col().w_full();
        for (i, (base, count)) in m.candidates.iter().enumerate() {
            let chosen = base == &m.base;
            let value = base.clone();
            list = list.child(
                row()
                    .key(format!("review-base-{i}"))
                    .w_full()
                    .h(32.0)
                    .px(8.0)
                    .items_center()
                    .radius(t::RADIUS_ROW)
                    .hover_fill(t::row_on())
                    .focusable(true)
                    .on_press(move |s: &mut State, _: &mut Tx| {
                        let m = &mut s.review;
                        m.menu = false;
                        if let Some(key) = branch(&m.loaded_head) {
                            m.choices.insert(key.to_vec(), value.clone());
                            m.loaded = false;
                        }
                    })
                    .child(ui::ui(format!(
                        "{base} · {}",
                        ui::count(*count as usize, "commit")
                    )))
                    .child(ui::spring())
                    .child(ui::words(
                        if chosen { "✓" } else { "" },
                        t::ui(),
                        t::accent_text(),
                    )),
            );
        }
        root = root
            .child(
                el().key("review-base-backdrop")
                    .w_full()
                    .h_full()
                    .anchored_backdrop("review-base")
                    .on_press(|s: &mut State, _: &mut Tx| s.review.menu = false),
            )
            .child(
                ui::floating("review-base-menu")
                    .anchored_fit("review-base", Side::Bottom, Align::Start, 6.0)
                    .w(280.0)
                    .px(6.0)
                    .py(6.0)
                    .on_escape(|s: &mut State, _: &mut Tx| s.review.menu = false)
                    .child(ui::bar(list.scroll(Default::default()).max_h(320.0))),
            );
    }
    root
}

pub fn strip(s: &State) -> El {
    let m = &s.review;
    let total = m.total_hunks();
    let reviewed = m.reviewed_hunks();
    let ratio = if total == 0 {
        0.0
    } else {
        reviewed as f32 / total as f32
    };
    let counts = format!(
        "{} · {}",
        ui::count(m.commits, "commit"),
        ui::count(m.files.len(), "file")
    );
    let strip = shell::strip(s, false);
    let trigger = if m.candidates.is_empty() || branch(&m.loaded_head).is_none() || m.rx.is_some() {
        ui::muted(format!("into {}", m.base_name()))
    } else {
        Button::new("review-base", format!("into {} ⌄", m.base))
            .small()
            .ghost()
            .build()
            .on_press(|s: &mut State, _: &mut Tx| s.review.menu = !s.review.menu)
    };
    strip
        .child(trigger)
        .child(ui::muted(counts))
        .child(ui::spring())
        .child(diff::controls(s))
        .child(ui::muted("reviewed"))
        .child(progress(ratio))
        .child(ui::ui(format!("{reviewed} / {}", ui::count(total, "hunk"))).key("review-progress"))
}

fn progress(ratio: f32) -> El {
    let filled = BAR_W * ratio.clamp(0.0, 1.0);
    row()
        .key("review-progress-bar")
        .w(BAR_W)
        .h(BAR_H)
        .radius(t::RADIUS_KEY)
        .clip_rounded(t::RADIUS_KEY)
        .fill(t::line_card())
        .child(
            el().w(filled)
                .h(BAR_H)
                .radius(t::RADIUS_KEY)
                .fill(t::accent()),
        )
}

// ------------------------------------------------------------------- body

pub fn body(s: &State) -> El {
    row()
        .key("review")
        .w_full()
        .h_full()
        .focusable(true)
        .on_key(review_key)
        .child(left_rail(s))
        .child(main_pane(s))
        .child(right_rail(s))
}

fn set_document(m: &mut Model, f: usize, h: usize, rendered: bool) {
    m.painted[f].hunks[h].rendering = rendered;
    m.estimates_version = m.estimates_version.wrapping_add(1);
    m.rows_version = m.rows_version.wrapping_add(1);
}

fn presentation(m: &Model, item: &HunkItem, inert: bool) -> Option<El> {
    let &(f, h) = m.painted_at.get(&item.id)?;
    let file = &m.painted[f];
    file.markdown().then(|| {
        ui::document_switch(
            &format!("document-{}", item.index),
            file.hunks[h].rendering,
            !inert,
            move |s, on| set_document(&mut s.review, f, h, on),
        )
    })
}

fn review_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if diff::key(s, ev) {
        return true;
    }
    if crate::keys::command(s, "diff", ev) == Some("document.flip")
        && let Some(&(f, h)) = s
            .review
            .current_item()
            .and_then(|i| s.review.painted_at.get(&i.id))
        && s.review.painted[f].markdown()
    {
        finalize_leaving(s, tx, false);
        let on = !s.review.painted[f].hunks[h].rendering;
        set_document(&mut s.review, f, h, on);
        return true;
    }
    let Some(command) = crate::keys::command(s, "review", ev) else {
        return false;
    };
    let command = command.to_string();
    // A slide still running when anything else happens lands first: the
    // press is never blocked or queued behind it, and the state it acts
    // on is the settled one. A mark then starts the next slide at once.
    finalize_leaving(s, tx, false);
    // A mark or a group change puts the reader on a new hunk: its header
    // takes the top of the viewport, the place the last one sat. `view.down`
    // and `view.up` only reveal the neighbouring hunk, scrolling just far
    // enough to show it. The mark arm places its own card (see
    // `begin_mark`) and returns ahead of the shared placement below.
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
            tx.focus("review-comment", true);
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

/// `v` on the current hunk: marking it starts the slide (or the instant
/// placement, below); unmarking it stays as it always was — the hunk
/// reopens where the reader stands, header settled at the top.
fn mark_pressed(s: &mut State, tx: &mut Tx) {
    let Some(id) = s.review.current_item().map(|item| item.id.clone()) else {
        return;
    };
    if s.review.reviewed.contains(&id) {
        s.review.toggle_current();
        scroll_current(s, tx, true);
    } else {
        begin_mark(s, tx, id);
    }
}

/// Marks `id` reviewed and sets the slide in motion. The regroup happens
/// now — rail row, counts and all — so nothing about the mark lingers
/// while its card slides. What the slide is depends on where the card
/// goes:
///
/// - It leaves the shown group (the usual `By::Kind` mark): its card
///   stays mounted one extra row at its old place and height, sliding
///   left and fading on fixed curves, while the next card keeps its
///   place below it. No scroll in this commit: the snapshot holds the
///   layout exactly, so nothing moves but the leaving card. When the
///   slide lands (`finalize_leaving`), the row goes and the next header
///   is placed at the top and rises.
/// - It stays (by file, or a kind that wins over the reviewed state):
///   there is no card to slide away — the reviewed stub stays to be
///   read — so the mark folds it in place as before, settled, steps to
///   the next hunk and places it at the top; that card rises.
/// - Its whole group went with it (the last hunk of a kind): likewise
///   settled placement of whatever group is now shown, rising.
///
/// Under Reduce Motion none of it slides or rises: the settled instant
/// placement, exactly as before the slide existed. The slide's own
/// landing also arrives at once under Reduce Motion through its
/// animation completion, there being no travel left to run.
fn begin_mark(s: &mut State, tx: &mut Tx, id: HunkId) {
    let Some(group) = s.review.group() else {
        return;
    };
    let Some(pos) = group.items.iter().position(|item| item.id == id) else {
        return;
    };
    let item = group.items[pos].clone();
    let group_key = group.key.clone();
    s.review.rise = None;
    s.review.toggle(id.clone());
    if let Some(key) = s.review.selected.clone() {
        s.review.expand(&key);
    }
    let reduced = s.review.motion_reduced();
    let shown_group = s.review.selected.as_ref() == Some(&group_key);
    let stays = shown_group
        && (s.review.by.stays_on_mark()
            || s.review
                .group()
                .is_some_and(|g| g.items.iter().any(|i| i.id == id)));
    if !reduced && shown_group && !stays {
        s.review.mark_gen = s.review.mark_gen.wrapping_add(1);
        let token = if s.review.mark_gen == 0 {
            1
        } else {
            s.review.mark_gen
        };
        s.review.mark_gen = token;
        s.review.leaving = Some(Leaving {
            item,
            pos,
            group: group_key,
            token,
            due: tx.clock() + f64::from(t::motion::MARK_EXIT_S),
        });
        tx.wake_after_key(LEAVE_KEY, Duration::from_secs_f32(t::motion::MARK_EXIT_S));
        return;
    }
    // The settled instant placement: a staying card steps the reader to
    // the next hunk (as `toggle_current` always has), then the current
    // header takes the top.
    if stays
        && let Some(group) = s.review.group()
        && let Some(pos) = group.items.iter().position(|item| item.id == id)
    {
        s.review.current = (pos + 1).min(group.items.len() - 1);
    }
    let Some(current) = s
        .review
        .current_item()
        .map(|item| (item.id.clone(), item.index))
    else {
        return;
    };
    tx.settle();
    tx.scroll_key_to(format!("hunk-{}", current.1), MAIN_PT);
    if !reduced && current.0 != id {
        place_rise(s, tx, current.0);
    }
}

/// Holds `id`'s card at the rise's start pose for this frame; the flip to
/// its place happens next frame (see `poll`).
fn place_rise(s: &mut State, tx: &mut Tx, id: HunkId) {
    s.review.rise = Some(Rise {
        id,
        going: false,
        placed: tx.clock(),
        due: 0.0,
    });
    tx.wake_after_key(RISE_KEY, Duration::ZERO);
}

/// Lands a running slide: its snapshot row goes and, when `rise` is set,
/// the current card's header is placed at the top of the viewport and
/// rises. The placement settles first, as it always has, so the header
/// is exactly at the top in this frame however tall the leaving hunk
/// was — the snapshot row's space pops with instant presence rather
/// than gliding shut, and settling lands what fold might still be
/// running elsewhere. Returns false when nothing was sliding.
///
/// With `rise` unset the caller is about to act (a rapid `v`, a
/// navigation key, a selection change) and makes its own placement;
/// the snapshot still goes now, so the press is never queued behind
/// the slide.
fn finalize_leaving(s: &mut State, tx: &mut Tx, rise: bool) -> bool {
    let Some(leaving) = s.review.leaving.take() else {
        return false;
    };
    s.review.rise = None;
    s.review.rows_version = s.review.rows_version.wrapping_add(1);
    s.review.estimates_version = s.review.estimates_version.wrapping_add(1);
    tx.cancel_wake(LEAVE_KEY);
    if rise
        && let Some(current) = s
            .review
            .current_item()
            .map(|item| (item.id.clone(), item.index))
    {
        tx.settle();
        tx.scroll_key_to(format!("hunk-{}", current.1), MAIN_PT);
        if current.0 != leaving.item.id {
            place_rise(s, tx, current.0);
        }
    }
    true
}

fn scroll_current(s: &State, tx: &mut Tx, top: bool) {
    let Some(item) = s.review.current_item() else {
        return;
    };
    let key = format!("hunk-{}", item.index);
    if top {
        // Put the current card's header at the top of the viewport, at
        // once: a reveal would be computed against the heights of the
        // commit that is leaving (the marked hunk still occupying its
        // card's height), land mid-hunk, and keep following the row as
        // its neighbours settle. Addressed to the card itself
        // (`scroll_key_to`) so it lands whether or not the current card
        // is mounted yet — the next hunk is usually below the window —
        // and resolves from the layout this commit lays out, re-resolving
        // against the settled heights once the rows it mounts are
        // measured, at any window size or text scale. The commit settles
        // first (`tx.settle()`): a leaving card's space closes on its
        // fold spring over a span-dependent glide, and settling the
        // tracks lands that space at its settled height in the same
        // commit, so the header is at the top at once however tall the
        // leaving hunk was, instead of sliding up as the space shuts.
        // (The mark slide revisits this settle in `finalize_leaving` and
        // `begin_mark`: its snapshot row pops with instant presence, so
        // there is no glide left to land, and the settle there only
        // lands the rise's start pose and any fold still running.) Where
        // the whole group fits the viewport the offset clamps to 0 and
        // every card simply shows.
        tx.settle();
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

// -------------------------------------------------------------- left rail

fn left_rail(s: &State) -> El {
    let m = &s.review;
    m.sync_rail();
    let (count, version) = {
        let cache = m.rail.borrow();
        (cache.rows.len(), cache.version)
    };
    // The list's 10 pt inset rides inside the scroll viewport, so the
    // viewport itself spans the rail edge to edge and its scroll bar
    // hugs the pane's border instead of sitting inside the padding.
    let list = col()
        .key("review-group-rows")
        .w_full()
        .px(10.0)
        .growth(GrowthSpec::default())
        .virtual_rows::<State>(count, 32.0, rail_key, rail_row)
        .virtual_row_estimates(rail_estimate)
        .virtual_row_estimates_version(version)
        .virtual_rows_version(version);
    let viewport = col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .scroll(Default::default())
        .child(list);
    let mut rail = ui::rail("review-groups", LEFT_W, true).py(12.0).child(
        el().w_full()
            .px(10.0)
            .child(kind_switcher(m, !s.host.topics.is_empty())),
    );
    let mut content = ui::bar(viewport);
    if m.by == By::Topic {
        let status = col().w_full().px(16.0).py(10.0).gap(8.0);
        let button = |label| {
            Button::new("review-topics-run", label)
                .small()
                .build()
                .on_press(|s: &mut State, _: &mut Tx| start_topics(s))
        };
        if m.topic_rx.is_some() || (m.topics_at.is_none() && m.topic_error.is_none()) {
            content =
                status
                    .grow(1.0)
                    .child(ui::words("Generating topics", t::caption(), t::muted()));
        } else if let Some(error) = &m.topic_error {
            content = status
                .grow(1.0)
                .child(
                    ui::words(error.clone(), t::caption(), t::muted())
                        .w_full()
                        .wrap_anywhere(),
                )
                .child(button("Retry"));
        } else if m.topics_at != Some(m.fingerprint) {
            rail = rail.child(status.child(button("Regenerate")));
        }
    }
    rail.child(content)
        .child(el().w_full().px(10.0).child(hints(s)))
}

/// The rail row `i`'s key, read from the flattened cache.
fn rail_key<'a>(s: &'a State, i: usize) -> Cow<'a, str> {
    let m = &s.review;
    let cache = m.rail.borrow();
    match cache.rows.get(i) {
        Some(RailRow::Group(gi, _)) => match m.groups.get(*gi) {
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
        Some(RailRow::Group(..) | RailRow::Folder { .. } | RailRow::File { .. }) => 34.0,
        Some(RailRow::Hunk(..)) => 33.0,
        Some(RailRow::Detail { .. }) => 23.0,
        None => 32.0,
    }
}

/// Builds rail row `i` from the flattened cache; the 2 pt gap the plain
/// column used to space rows with rides inside the row.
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
        RailRow::Group(gi, has_detail) => {
            let Some(group) = m.groups.get(gi) else {
                return el().w_full().h(32.0);
            };
            let selected = m.selected.as_ref() == Some(&group.key);
            let folded = m.collapsed.contains(&slug_of(&group.key));
            // The chevron says whether this group's rows are actually
            // showing under it: its hunks when it is the selected group,
            // its detail lines whenever they were flattened in. A group
            // that is neither shows neither, chevron right.
            let showing = !folded && (selected || has_detail);
            group_row(group, &m.topics, selected, showing)
        }
        RailRow::Hunk(gi, pos, indent) => {
            let Some(group) = m.groups.get(gi) else {
                return el().w_full().h(32.0);
            };
            match group.items.get(pos) {
                Some(item) => hunk_row(group.key.clone(), item, pos == m.current, indent),
                None => return el().w_full().h(32.0),
            }
        }
    };
    // No presence fade here either, for the same reason as the cards: the
    // marked row leaves this list in the commit the next row takes the
    // selection, and a fading exit would read as the old selection lingering.
    // The row's space still folds on the fold spring, as the cards' does,
    // so a group folding away (or a marked row leaving) closes smoothly
    // instead of snapping the rows below up.
    el().w_full()
        .pb(2.0)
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

/// `Kind · File · Commit · ✦ Topic`, the same segmented look as
/// `ui::segmented` with the topic's star in the AI hue. It follows
/// `segmented`'s pill structure rather than calling it: these slots grow to
/// fill the rail, use the caption style, and Topic's label is two colours —
/// none of which the shared control's plain text items carry.
///
/// Commit becomes available after the branch's individual diffs land.
/// Topic is offered when `gitten.toml` names a topics command.
fn kind_switcher(m: &Model, topics: bool) -> El {
    let by = m.by;
    let commit = if !m.loaded || m.commit_rx.is_some() {
        (None, Some("Loading commits"))
    } else if let Some(reason) = m.commit_error {
        (None, Some(reason))
    } else if m.commit_diffs.is_empty() {
        (None, Some("No commits on this branch"))
    } else {
        (Some(By::Commit), None)
    };
    // Two rows laid out alike: the pill's behind, the labels' in front. One
    // pill per switcher, matched across slots, so picking Kind or File slides
    // it there; in a row of its own it flies under every label. The slots
    // grow, so the pills row is pinned between the well's padding edges to
    // take exactly the width the labels row grows into.
    let label = |i: usize, main: rune::Color, star: rune::Color| match i {
        3 => row()
            .gap(4.0)
            .items_center()
            .child(ui::words("✦", t::caption(), star))
            .child(ui::words("Topic", t::caption(), main)),
        2 => ui::words("Commit", t::caption(), main),
        1 => ui::words("File", t::caption(), main),
        _ => ui::words("Kind", t::caption(), main),
    };
    let slot = |key: String, content: El| {
        el().key(key)
            .h(t::SEGMENT_H)
            .grow(1.0)
            .px(12.0)
            .items_center()
            .justify_center()
            .child(content)
    };
    let mut pills =
        row()
            .key("review-kind-pills")
            .gap(2.0)
            .pin(Some(2.0), Some(2.0), Some(2.0), None);
    let mut labels = row().key("review-kind-labels").gap(2.0).grow(1.0);
    let choices: [(Option<By>, Option<&str>); 4] = [
        (Some(By::Kind), None),
        (Some(By::File), None),
        commit,
        if topics {
            (Some(By::Topic), None)
        } else {
            (None, Some("No topics command in gitten.toml"))
        },
    ];
    for (i, (choice, help)) in choices.into_iter().enumerate() {
        let on = choice == Some(by);
        let mut under = slot(
            format!("review-kind-slot-{i}"),
            label(i, rune::Color::TRANSPARENT, rune::Color::TRANSPARENT),
        );
        if on {
            under = under.child(
                el().key("review-kind-pill")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .radius(t::RADIUS_SEGMENT)
                    .fill(t::on())
                    .matched("review-kind-pill")
                    .matched_in_place()
                    .matched_motion(t::motion::SLIDE),
            );
        }
        pills = pills.child(under);
        let main = match choice {
            Some(_) if on => t::text_strong(),
            Some(_) => t::idle(),
            None => t::faint(),
        };
        let mut segment = slot(
            format!("review-kind-{i}"),
            label(i, main, t::ai().alpha(0.5)),
        )
        .radius(t::RADIUS_SEGMENT);
        if let Some(choice) = choice {
            segment = segment
                .hover_fill(if on { t::on() } else { t::row_on() })
                .focusable(true)
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    finalize_leaving(s, tx, false);
                    s.review.group_by(choice)
                });
        }
        if let Some(help) = help {
            segment = segment.help(help);
        }
        labels = labels.child(segment);
    }
    row()
        .key("review-kind")
        .mx(2.0)
        .mb(10.0)
        .px(2.0)
        .py(2.0)
        .radius(t::RADIUS_CONTROL)
        .fill(t::well())
        .border(1.0, t::line())
        .child(pills)
        .child(labels)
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
        .on_press(move |s: &mut State, tx: &mut Tx| {
            // Showing, or selected-but-folded: flipping the fold flips
            // what shows. Otherwise nothing of the group's is showing
            // because it is not chosen, so the chevron chooses it (which
            // also unfolds it) rather than folding a state already shut.
            if showing || selected {
                s.review.toggle_collapsed(toggle_key.clone());
            } else {
                finalize_leaving(s, tx, false);
                s.review.select_group(toggle_key.clone());
            }
        });
    row()
        .key(format!("group-{slug}"))
        .w_full()
        .px(10.0)
        .py(7.0)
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
        .on_press(move |s: &mut State, tx: &mut Tx| {
            finalize_leaving(s, tx, false);
            s.review.select_group(key.clone())
        })
        .child(chevron)
        .child(label)
        .child(ui::words(group.items.len().to_string(), t::caption(), t::key_text()).shrink_by(0.0))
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
        ui::words(text, t::caption(), t::key_text()).shrink_by(0.0)
    };
    row()
        .key(format!("tree-folder-{id}"))
        .w_full()
        .pl(10.0 + depth as f32 * t::TREE_INDENT)
        .pr(10.0)
        .py(7.0)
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
        ui::words(total.to_string(), t::caption(), t::key_text()).shrink_by(0.0)
    };
    row()
        .key(format!("group-file-{path}"))
        .w_full()
        // Indented past a folder's chevron and gap, so the name aligns
        // with the folder names at this depth.
        .pl(10.0 + depth as f32 * t::TREE_INDENT + 26.0)
        .pr(10.0)
        .py(7.0)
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
        .on_press(move |s: &mut State, tx: &mut Tx| {
            finalize_leaving(s, tx, false);
            s.review.select_group(key.clone())
        })
        .child(
            ui::words(name.to_string(), t::mono_small(), t::text())
                .min_w(0.0)
                .truncate()
                .help(path.to_string()),
        )
        .child(ui::spring())
        .child(trailing)
}

fn hunk_row(group: GroupKey, item: &HunkItem, current: bool, indent: f32) -> El {
    let path_color = if current {
        t::selected_text()
    } else {
        t::text()
    };
    // The file name and line are what tell two rows apart, so a narrow rail
    // cuts the directory first: `desktop/src/scr… review.rs :12`.
    let (dir, name) = match item.path.rfind('/') {
        Some(i) => item.path.split_at(i + 1),
        None => ("", item.path.as_str()),
    };
    let mut label = row()
        .grow(1.0)
        .min_w(0.0)
        .help(item.path.clone())
        .items_center()
        .child(
            ui::words(dir.to_string(), t::mono_small(), t::muted())
                .shrink_by(60000.0)
                .truncate(),
        )
        .child(ui::words(name.to_string(), t::mono_small(), path_color).truncate());
    if item.line_start > 0 {
        label = label.child(
            ui::words(format!(":{}", item.line_start), t::mono_small(), t::muted()).shrink_by(0.0),
        );
    }
    let stat_color = if current {
        t::selected_text()
    } else {
        t::key_text()
    };
    let mut stats = row().gap(4.0).items_center().shrink_by(0.0);
    if item.added > 0 {
        stats = stats.child(ui::words(
            format!("+{}", item.added),
            t::caption(),
            stat_color,
        ));
    }
    if item.removed > 0 {
        stats = stats.child(ui::words(
            format!("−{}", item.removed),
            t::caption(),
            stat_color,
        ));
    }
    let id = item.id.clone();
    row()
        .key(format!("hunk-row-{}", item.index))
        // Marking it reviewed moves the row to the Reviewed group.
        .matched(format!("hunk-row-{}", item.index))
        .matched_motion(t::motion::MOVE)
        .w_full()
        .pl(indent)
        .pr(10.0)
        .py(7.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if current {
            t::selected()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t::row_on())
        .focusable(true)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            finalize_leaving(s, tx, false);
            s.review.select_item(group.clone(), &id)
        })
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

fn hints(s: &State) -> El {
    let cap = |command| crate::keys::cap(s, "review", command);
    col()
        .w_full()
        .gap(6.0)
        .px(10.0)
        .pt(8.0)
        .pb(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t::line())
        .child(hint_row(
            "Next / previous group",
            &[cap("review.next-group"), cap("review.prev-group")],
        ))
        .child(hint_row("Mark hunk reviewed", &[cap("review.mark")]))
        .child(hint_row("Comment", &[cap("review.comment")]))
        .child(hint_row("AI notes", &[cap("review.notes")]))
}

fn hint_row(label: &str, keys: &[String]) -> El {
    let mut r = row()
        .w_full()
        .gap(4.0)
        .items_center()
        .child(ui::words(label, t::caption(), t::muted()))
        .child(ui::spring());
    for key in keys.iter().filter(|k| !k.is_empty()) {
        r = r.child(ui::kbd(key));
    }
    r
}

// -------------------------------------------------------------- main pane

/// The cards viewport scrolled: the current hunk follows, so `v`, `c`,
/// the Reviewed button and the rails all name the card at the top of
/// the pane the reader is looking at.
///
/// Only a hand scroll moves the selection — wheel and trackpad input
/// (`Direct`) and its coasting (`Momentum`). A `Programmatic` move is a
/// placement the keyboard asked for (`scroll_current`'s top placements
/// and reveals, the mark slide's landing in `finalize_leaving`): it
/// glides to the selection those keys already set, and following it
/// mid-glide would flip the selection to whatever card the glide is
/// passing through. The landing agrees for a top placement, and for a
/// reveal the keyboard's hunk stays current even though it lands at
/// the viewport's edge — the next hand scroll takes over from there.
/// `None` (first layout, a resize) and `EdgeReturn` (rubber-band
/// settling back into range) likewise leave the selection alone.
///
/// While a marked card's leaving snapshot is mounted the rows are
/// shifted by one and the scroll itself is held by the slide, so
/// following is ignored outright; the landing placement that removes
/// the snapshot is programmatic and settles the selection itself.
///
/// Commits only when the in-view card actually changes: a frame the
/// probe stays inside the current card changes nothing the view reads
/// and says so with `live_only`, so a scroll runs no view commits but
/// at the boundaries it crosses. Following never scrolls this pane —
/// it only re-points the selection (and, in the rail, reveals the
/// selected row if it has scrolled out of view there).
fn cards_scrolled(s: &mut State, pos: ScrollPos, tx: &mut Tx) {
    if !matches!(pos.source, ScrollSource::Direct | ScrollSource::Momentum) {
        tx.live_only();
        return;
    }
    let m = &mut s.review;
    if m.leaving_here().is_some() {
        tx.live_only();
        return;
    }
    let Some(candidate) = m.in_view_pos(pos.offset[1]) else {
        tx.live_only();
        return;
    };
    if candidate == m.current {
        tx.live_only();
        return;
    }
    m.current = candidate;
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
            let width = r[2] - t::DIFF_INSET;
            if m.width != width {
                m.width = width;
                m.reflow(&s.host);
            }
        })
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .px(20.0)
        .py(MAIN_PT);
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
        // One extra row while a marked card slides away: the snapshot
        // holds its old place (see `card_row`).
        let count = group.items.len() + usize::from(m.leaving_here().is_some());
        let version = m.estimates_version;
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
            .virtual_rows_version(rows_version);
        main = main.child(list);
    }
    ui::bar(
        main.scroll(Default::default())
            .on_scroll_offset_state(cards_scrolled),
    )
}

/// Row `i` of the cards column is the current group's `i`-th hunk, keyed as
/// `scroll_current` already addressed it — plus, while a marked card is
/// sliding away, that card's snapshot one row at its old position, every
/// row after it shifted one place down. The keys per position are exactly
/// what they were before the mark, so every mounted row keeps its node
/// (and its slide wrapper keeps its track) across the regroup.
fn card_key<'a>(s: &'a State, i: usize) -> Cow<'a, str> {
    match row_item(&s.review, i) {
        Some(item) => format!("hunk-{}", item.index).into(),
        None => Cow::Borrowed("hunk-?"),
    }
}

/// The hunk row `i` draws: the leaving snapshot at its old position,
/// else the shown group's item at `i` (shifted past the snapshot).
fn row_item(m: &Model, i: usize) -> Option<&HunkItem> {
    if let Some(leaving) = m.leaving_here() {
        if i == leaving.pos {
            return Some(&leaving.item);
        }
        let j = if i > leaving.pos { i - 1 } else { i };
        return m.group()?.items.get(j);
    }
    m.group()?.items.get(i)
}

/// Wraps a card in the element that carries its slide and rise: present
/// on every card at identity, so a mark or a placement only changes this
/// element's offset and opacity on the same node, and the change travels
/// on the motions set here. The leaving card's travel carries the
/// completion token that lands it (see `begin_mark`). Full width, or
/// the wrapper would size to the widest line and carry the card's head
/// (and its Reviewed button) off the pane's right edge.
fn card_wrapper(m: &Model, item: &HunkItem, leaving_token: Option<u64>, inner: El) -> El {
    if let Some(token) = leaving_token {
        return el()
            .w_full()
            .offset(t::motion::MARK_EXIT_X, 0.0)
            .offset_motion(t::motion::MARK_EXIT.completion(token))
            .opacity(0.0)
            .opacity_motion(t::motion::MARK_EXIT_OPACITY)
            .on_anim_complete(
                move |s: &mut State, token: u64, _finished: bool, tx: &mut Tx| {
                    if s.review.leaving.as_ref().is_some_and(|l| l.token == token) {
                        finalize_leaving(s, tx, true);
                    }
                },
            )
            .child(inner);
    }
    match &m.rise {
        Some(rise) if !rise.going && rise.id == item.id => el()
            .w_full()
            .offset(0.0, t::motion::MARK_RISE_Y)
            .offset_motion(Anim::INSTANT)
            .opacity(t::motion::MARK_RISE_OPACITY_FROM)
            .opacity_motion(Anim::INSTANT)
            .child(inner),
        _ => el()
            .w_full()
            .offset(0.0, 0.0)
            .offset_motion(t::motion::MARK_RISE)
            .opacity(1.0)
            .opacity_motion(t::motion::MARK_RISE_OPACITY)
            .child(inner),
    }
}

/// Row `i`: that hunk's card, with the gap to the next card in its padding.
fn card_row(s: &State, i: usize) -> El {
    let m = &s.review;
    let mark = crate::keys::cap(s, "review", "review.mark");
    // The leaving snapshot: the marked card as it was drawn the frame
    // before the mark (unreviewed, inert), one extra row at its old
    // place and height, sliding away inside `card_wrapper`. No
    // `fold_glide` here: when the slide lands the row's space pops with
    // instant presence, in the same commit that places the next header
    // at the top, so no card ever draws over another's lines.
    if let Some(leaving) = m.leaving_here()
        && i == leaving.pos
    {
        let inner = hunk_card(m, &leaving.item, &mark, &s.host.theme, false, true);
        return el()
            .w_full()
            .pb(12.0)
            .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
            .child(card_wrapper(m, &leaving.item, Some(leaving.token), inner));
    }
    let Some(item) = row_item(m, i) else {
        return el().w_full();
    };
    // Presence is instant and the row folds on the fold spring. Marking a
    // hunk regroups it out of this list; where it leaves, its snapshot
    // row above keeps this row's place until the slide lands, and where
    // it stays (by file, or a kind group) its body folds on the same
    // spring, ink clipped inside it. Rune's default exit/enter crossfade
    // would paint both cards' lines in the one place for a few frames,
    // and its growth-stack closing pace would hold a leaving row's
    // space, empty, for over a second; instant presence leaves no ghost.
    // A placement lands the tracks at their settled heights (see
    // `scroll_current` and `finalize_leaving`), so the next card is at
    // the top at once.
    let reviewed = m.reviewed.contains(&item.id);
    let inner = hunk_card(m, item, &mark, &s.host.theme, reviewed, false);
    el().w_full()
        .pb(12.0)
        .fold_glide(t::motion::FOLD)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .child(card_wrapper(m, item, None, inner))
}

/// What row `i` will measure, before it mounts ([`Model::card_height`]).
/// A mounted card's own measurement takes over; this only has to be close
/// for the scrollbar and for jumps to land near the card.
fn card_estimate(s: &State, i: usize) -> f32 {
    let m = &s.review;
    // The snapshot measures unreviewed, at the height it held its place
    // by the frame before the mark.
    if let Some(leaving) = m.leaving_here()
        && i == leaving.pos
    {
        return m.height_of(&leaving.item, false);
    }
    match row_item(m, i) {
        Some(item) => m.card_height(item),
        None => 180.0,
    }
}

/// A hunk's card drawn in the given reviewed state. The leaving
/// snapshot passes `reviewed = false, inert = true`: it is the card as
/// it was drawn before the mark, sliding away, and nothing on it acts.
fn hunk_card(
    m: &Model,
    item: &HunkItem,
    mark: &str,
    theme: &Theme,
    reviewed: bool,
    inert: bool,
) -> El {
    if item.kind == Kind::Moved {
        return moved_card(m, item, reviewed, mark, theme, inert);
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
    let card = ui::card(format!("hunk-{}", item.index)).child(
        // The head sticks while its card scrolls through the viewport: a
        // card taller than the pane keeps its path, range, tag and
        // Reviewed button at the viewport's top until the card's bottom
        // pushes it off. Flush with the top, so no line sliver shows in
        // the pane's padding above it; the head's own fill is opaque, so
        // lines pass under it, not through it.
        ui::card_head()
            .sticky_top(0.0)
            .child(label)
            .child(ui::tag(item.kind.tag(), tone(item.kind)))
            .child(ui::spring())
            .children(presentation(m, item, inert))
            .child(reviewed_button(item, reviewed, mark, inert)),
    );
    // The lines fold away rather than vanish, so the card shrinks to its
    // head where the eye already is.
    card.child(
        col()
            .key(format!("hunk-{}-body", item.index))
            .w_full()
            .animated_height_auto(!reviewed, t::motion::FOLD)
            .children(painted_lines(m, item, theme, inert)),
    )
}

fn moved_card(
    m: &Model,
    item: &HunkItem,
    reviewed: bool,
    mark: &str,
    theme: &Theme,
    inert: bool,
) -> El {
    let expanded = m.shown.contains(&item.id) && !reviewed;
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
    let head = row()
        .w_full()
        .fill(t::card_head())
        .sticky_top(0.0)
        .px(14.0)
        .py(10.0)
        .gap(10.0)
        .items_center()
        .child(icon(&ui::ICON_MOVED, 14.0).color(t::info()).shrink_by(0.0))
        .child(label)
        .child(ui::spring())
        .children(presentation(m, item, inert))
        .child(
            Button::new(
                format!("hunk-{}-show", item.index),
                if expanded { "Hide" } else { "Show" },
            )
            .small()
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                // Inert on a leaving snapshot, like its Reviewed button.
                if s.review.leaving.as_ref().is_some_and(|l| l.item.id == id) {
                    return;
                }
                if !s.review.shown.remove(&id) {
                    s.review.shown.insert(id.clone());
                }
                // The card's height estimate follows what it now shows.
                s.review.estimates_version = s.review.estimates_version.wrapping_add(1);
            }),
        )
        .child(reviewed_button(item, reviewed, mark, inert));
    // The lines fold like a hunk card's body rather than appearing: the body
    // is always in the tree, keyed, and its height animates.
    ui::card(format!("hunk-{}", item.index)).child(head).child(
        col()
            .key(format!("hunk-{}-body", item.index))
            .w_full()
            .animated_height_auto(expanded, t::motion::FOLD)
            .children(painted_lines(m, item, theme, inert)),
    )
}

/// The line number a painted row names, for anchoring notes between
/// rows: a split row names two, and either side's number places the
/// note after the pair.
fn row_number(row: &diff::Row) -> Option<u32> {
    match row {
        diff::Row::Unified(line) => line.number(),
        diff::Row::Split(pair) => {
            let (left, right) = &**pair;
            left.as_ref()
                .and_then(|l| l.number())
                .or_else(|| right.as_ref().and_then(|l| l.number()))
        }
    }
}

/// A hunk's rows, coloured, with its notes interleaved at their anchors:
/// a note follows the last row of the range it names, so a range note
/// lands under the lines it is about, and a note naming lines the card
/// does not show (a deletion's old numbers, a wrapped row's number)
/// lands at the card's end rather than vanishing.
fn painted_lines(m: &Model, item: &HunkItem, theme: &Theme, inert: bool) -> Vec<El> {
    let Some(&(f, h)) = m.painted_at.get(&item.id) else {
        return Vec::new();
    };
    let rows = m.painted[f].hunks[h].lines();
    let notes = m.visible_notes(item);
    let mut out = Vec::with_capacity(rows.len() + notes.len());
    let mut inserted = vec![false; notes.len()];
    let mut last_no: Option<u32> = None;
    for row in rows {
        if let Some(no) = row_number(row) {
            last_no = Some(no);
        }
        out.push(diff::line(row, theme, false));
        if let Some(no) = last_no {
            for (k, (gi, note)) in notes.iter().enumerate() {
                if !inserted[k] && note.end <= no {
                    inserted[k] = true;
                    out.push(notes_ui::note_row(*gi, note, inert));
                }
            }
        }
    }
    for (k, (gi, note)) in notes.iter().enumerate() {
        if !inserted[k] {
            out.push(notes_ui::note_row(*gi, note, inert));
        }
    }
    out
}

fn reviewed_button(item: &HunkItem, reviewed: bool, mark: &str, inert: bool) -> El {
    let id = item.id.clone();
    let mut button = Button::new(format!("hunk-{}-reviewed", item.index), "Reviewed").small();
    if !mark.is_empty() {
        button = button.keys(mark);
    }
    let button = if reviewed { button.primary() } else { button };
    let button = button.build();
    if inert {
        // The leaving snapshot: drawn as it was, acted on by nothing.
        return button.focusable(false);
    }
    button.on_press(move |s: &mut State, tx: &mut Tx| {
        // The same slide as `v`, from the card itself. A slide already
        // running lands first (this card's own snapshot is inert, so
        // that branch is only a guard); unmarking stays as it was.
        if s.review.leaving.as_ref().is_some_and(|l| l.item.id == id) {
            finalize_leaving(s, tx, true);
            return;
        }
        finalize_leaving(s, tx, false);
        if s.review.reviewed.contains(&id) {
            s.review.toggle(id.clone());
        } else {
            begin_mark(s, tx, id.clone());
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

// -------------------------------------------------------------- right rail

fn right_rail(s: &State) -> El {
    let m = &s.review;
    let mut rail = ui::rail("review-side", RIGHT_W, false).px(16.0).py(14.0);
    rail = rail.child(
        row()
            .w_full()
            .gap(8.0)
            .items_baseline()
            .child(ui::section("In view"))
            .child(ui::words("✦ Claude", t::small(), t::ai()))
            .child(ui::spring())
            .child(ui::words("follows scroll", t::small(), t::muted())),
    );
    // The hunk the summary would be about: the current one, which the
    // scroll now keeps in step with the card at the pane's top.
    if let Some(item) = m.current_item() {
        let place = if item.line_start > 0 {
            format!("{}:{}", item.path, item.line_start)
        } else {
            item.path.clone()
        };
        rail = rail.child(
            el().key("review-inview-hunk").w_full().pt(10.0).child(
                ui::words(place.clone(), t::mono_small(), t::text_soft())
                    .min_w(0.0)
                    .truncate()
                    .help(place),
            ),
        );
    }
    rail = rail.child(notes_ui::inview_block(s));
    rail = rail.child(
        row()
            .w_full()
            .pt(22.0)
            .pb(8.0)
            .child(ui::section("Comments")),
    );
    if !m.comments.is_empty() {
        let mut comments = col().w_full().gap(8.0);
        for (i, comment) in m.comments.iter().enumerate() {
            comments = comments.child(comment_card(i, comment));
        }
        rail = rail.child(comments);
    }
    let input = text_input(&m.comment, t::ui())
        .key("review-comment")
        .on_edit(|s: &mut State| &mut s.review.comment)
        .single_line()
        .placeholder("Comment on this hunk", t::muted())
        .w_full()
        .color(t::text_strong())
        .no_focus_ring()
        .on_input_key(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Enter && !ev.mods.cmd {
                s.review.add_comment();
                return true;
            }
            false
        });
    rail = rail.child(
        row().w_full().pt(8.0).child(
            row()
                .w_full()
                .px(10.0)
                .py(7.0)
                .radius(t::RADIUS_CONTROL)
                .fill(t::well())
                .border(1.0, t::line_control())
                .child(input),
        ),
    );
    rail = rail.child(ui::spring());
    rail = rail.child(row().w_full().pb(8.0).child(ui::section("Send to")));
    let mut options = col().w_full().gap(6.0);
    options = options
        .child(option_card(m.target, Target::Claude, "Claude", "its desk"))
        .child(option_card(
            m.target,
            Target::GitHub,
            "GitHub",
            "pull request",
        ))
        .child(option_card(
            m.target,
            Target::Merge,
            &format!(
                "Merge into {}",
                m.base_name()
                    .strip_prefix("origin/")
                    .unwrap_or(m.base_name())
            ),
            "undoable",
        ));
    rail = rail.child(options);
    let send_label = format!("Send {}", ui::count(m.comments.len(), "comment"));
    rail.child(
        row().w_full().pt(10.0).child(
            Button::new("review-send", send_label)
                .primary()
                .unavailable("Not built yet")
                .build()
                .w_full()
                .h(32.0),
        ),
    )
}

fn comment_card(i: usize, comment: &Comment) -> El {
    let place = if comment.line == 0 {
        comment.path.clone()
    } else {
        format!("{}:{}", comment.path, comment.line)
    };
    col()
        .key(format!("comment-{i}"))
        .w_full()
        .px(10.0)
        .py(9.0)
        .gap(3.0)
        .radius(t::RADIUS_CONTROL)
        .fill(rune::Color::TRANSPARENT)
        .border(1.0, t::line_card())
        .child(
            ui::words(place.clone(), t::mono_small(), t::muted())
                .min_w(0.0)
                .truncate()
                .help(place),
        )
        .child(ui::words(comment.text.clone(), t::ui(), t::text_soft()))
        .child(ui::words("draft", t::small(), t::muted()))
}

fn option_card(chosen: Target, target: Target, title: &str, subtitle: &str) -> El {
    let on = chosen == target;
    row()
        .key(format!("send-to-{}", target.slug()))
        .w_full()
        .px(10.0)
        .py(9.0)
        .gap(9.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(if on {
            t::accent_well()
        } else {
            rune::Color::TRANSPARENT
        })
        .border(1.0, if on { t::accent_line() } else { t::line_card() })
        .hover_fill(if on { t::accent_well() } else { t::row_on() })
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| s.review.target = target)
        .child(if on {
            ui::dot(t::accent(), 14.0)
        } else {
            ui::ring(t::line_control(), 14.0)
        })
        .child(ui::ui(title))
        .child(ui::spring())
        .child(ui::words(subtitle, t::caption(), t::muted()))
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
        // No painted lines, so each card measures its head plus the
        // 12 pt gap: 52 pt a row, tops at 0, 52, 104 in prefix points.
        // The probe sits a head (40) below the offset, less the pane's
        // 16 pt top padding, so it crosses into row 1 at offset 28 —
        // exactly when row 0 has a headful left above the fold.
        let m = model(vec![item(0, 0), item(1, 0), item(2, 0)]);
        assert_eq!(m.in_view_pos(0.0), Some(0));
        assert_eq!(m.in_view_pos(27.0), Some(0));
        assert_eq!(m.in_view_pos(28.0), Some(1));
        assert_eq!(m.in_view_pos(80.0), Some(2));
    }

    #[test]
    fn in_view_stays_inside_a_tall_card_and_clamps_at_the_bottom() {
        // A 10-line card measures 40 + 10*22 + 12 = 272 pt.
        let m = model(vec![item(0, 10), item(1, 0)]);
        assert_eq!(m.in_view_pos(0.0), Some(0));
        assert_eq!(m.in_view_pos(247.0), Some(0));
        assert_eq!(m.in_view_pos(248.0), Some(1));
        assert_eq!(m.in_view_pos(999_999.0), Some(1));
        assert_eq!(m.in_view_pos(-50.0), Some(0));
    }

    #[test]
    fn in_view_is_none_without_a_group() {
        assert_eq!(Model::default().in_view_pos(0.0), None);
    }
}
