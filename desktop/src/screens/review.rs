//! Review: a branch's changes before they go into main — grouped by what kind
//! of change each hunk is, marked reviewed as you go, with the comments and
//! destination for them in the right rail.
//!
//! The reviewed set lives in this screen's [`Model`] for now; later it will be
//! keyed by patch-id so it survives a rebase, and the AI summary and claims
//! slot into the `In view` block.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_core::FileDiff;
use gitten_core::differ::Overrides;
use gitten_core::host::Host;
use gitten_core::prepared::Prepared;
use gitten_core::refs::HeadState;
use gitten_core::review::{self, By, Group, GroupKey, HunkId, HunkItem, Kind};
use gitten_core::source::DiffSource;
use gitten_core::theme::Theme;
use rune::{El, GrowthSpec, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text_input};

use crate::diff;
use crate::shell;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Tone};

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

/// What the background read brings back.
struct Loaded {
    trunk: String,
    files: Vec<FileDiff>,
    /// The same files through core's syntax and intraline passes, made on
    /// the worker.
    prepared: Prepared,
    commits: usize,
}

/// What this screen keeps between frames. Its loads and selection live here,
/// not in `State`.
#[derive(Default)]
pub struct Model {
    trunk: String,
    files: Vec<FileDiff>,
    commits: usize,
    loaded: bool,
    loaded_head: Option<String>,
    requested_head: Option<String>,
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
    painted: Vec<diff::File>,
    painted_at: HashMap<HunkId, (usize, usize)>,
    /// Bumped whenever a card's settled height may have changed (load,
    /// mark, regroup, a moved card opened), so the cards list can skip
    /// re-deriving its height estimates while it stands.
    estimates_version: u64,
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
}

/// One row of the left rail's virtual list: a group header, a hunk under the
/// selected group, or one of the detail lines a Renamed/Generated group
/// carries. Indices point into [`Model::groups`].
enum RailRow {
    Group(usize),
    Hunk(usize, usize),
    Detail { key: String, text: String },
}

/// The flattened rail and what it was flattened from: the groups version and
/// the selected group, since only those change the sequence.
#[derive(Default)]
struct RailCache {
    version: u64,
    for_version: u64,
    for_collapsed: u64,
    selected: Option<GroupKey>,
    rows: Vec<RailRow>,
}

impl Model {
    fn apply(&mut self, loaded: Loaded, theme: &Theme) {
        self.trunk = loaded.trunk;
        self.painted = diff::paint(&loaded.prepared, theme);
        self.painted_at = loaded
            .files
            .iter()
            .enumerate()
            .flat_map(|(f, file)| {
                file.hunks.iter().enumerate().map(move |(h, hunk)| {
                    let id = HunkId {
                        path: file.path.clone(),
                        header: hunk.header.clone(),
                    };
                    (id, (f, h))
                })
            })
            .collect();
        self.files = loaded.files;
        self.commits = loaded.commits;
        self.loaded = true;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let before = self.card_sequence();
        self.estimates_version = self.estimates_version.wrapping_add(1);
        let groups = review::classify(&self.files, &self.reviewed);
        self.groups = match self.by {
            By::Kind => groups,
            By::File => review::by_file(groups),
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

    /// Refreshes the flattened rail when the groups or the selection moved:
    /// the hunk rows exist only under the selected group, and the detail
    /// lines follow their group either way.
    fn sync_rail(&self) {
        let mut cache = self.rail.borrow_mut();
        if cache.for_version == self.estimates_version
            && cache.for_collapsed == self.collapsed_version
            && cache.selected == self.selected
        {
            return;
        }
        cache.version = cache.version.wrapping_add(1);
        cache.for_version = self.estimates_version;
        cache.for_collapsed = self.collapsed_version;
        cache.selected = self.selected.clone();
        let mut rows = Vec::new();
        for (gi, group) in self.groups.iter().enumerate() {
            rows.push(RailRow::Group(gi));
            // A collapsed group contributes only its heading: its hunk and
            // detail rows fold away until it is opened again.
            if self.collapsed.contains(&slug_of(&group.key)) {
                continue;
            }
            if self.selected.as_ref() == Some(&group.key) {
                for ii in 0..group.items.len() {
                    rows.push(RailRow::Hunk(gi, ii));
                }
            }
            let slug = slug_of(&group.key);
            match group.kind() {
                Some(Kind::Renamed) => {
                    let mut seen: Vec<&str> = Vec::new();
                    for item in &group.items {
                        if let Some(detail) = item.detail.as_deref()
                            && review::is_one_identifier(detail)
                            && !seen.contains(&detail)
                        {
                            seen.push(detail);
                            rows.push(RailRow::Detail {
                                key: format!("detail-{slug}-{}", seen.len() - 1),
                                text: detail.to_string(),
                            });
                        }
                    }
                }
                Some(Kind::Generated) => {
                    let mut seen: Vec<&str> = Vec::new();
                    for item in &group.items {
                        if !seen.contains(&item.path.as_str()) {
                            seen.push(&item.path);
                        }
                    }
                    if !seen.is_empty() {
                        rows.push(RailRow::Detail {
                            key: format!("detail-{slug}-0"),
                            text: seen.join(" · "),
                        });
                    }
                }
                _ => {}
            }
        }
        cache.rows = rows;
    }

    fn trunk_name(&self) -> &str {
        if self.trunk.is_empty() {
            "main"
        } else {
            &self.trunk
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

    /// What `item`'s card row measures at its settled height: the head
    /// (the card's border rides inside it) plus one [`t::LINE_H`] per
    /// painted line the body shows (none folded away), and the 12 pt gap
    /// in its padding. Every part is a fixed token, so this is the
    /// settled height at any window size or text scale; the virtual list
    /// estimates its rows by it, and a mounted card's own measurement
    /// takes over from there.
    fn card_height(&self, item: &HunkItem) -> f32 {
        let lines = self
            .painted_at
            .get(&item.id)
            .map(|&(f, h)| self.painted[f].hunks[h].lines.len())
            .unwrap_or_else(|| item.lines.len());
        let (head, shown) = if item.kind == Kind::Moved {
            // `py(10)` over a small button: 44 pt of head, lines only when
            // the person opened it and it is not reviewed.
            let expanded = self.shown.contains(&item.id) && !self.reviewed.contains(&item.id);
            (44.0, expanded.then_some(lines))
        } else {
            let folded = self.reviewed.contains(&item.id);
            (t::CARD_HEAD_H, (!folded).then_some(lines))
        };
        head + shown.map_or(0.0, |n| n as f32 * t::LINE_H) + 12.0
    }

    /// Regroups by kind or by file, keeping the hunk the person was on.
    fn group_by(&mut self, by: By) {
        if self.by == by {
            return;
        }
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

    /// Opens a group in the rail (a no-op when it is already open).
    fn expand(&mut self, key: &GroupKey) {
        if self.collapsed.remove(&slug_of(key)) {
            self.collapsed_version = self.collapsed_version.wrapping_add(1);
        }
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

/// Folds in this screen's background answers; true only when visible state
/// changed. A read still in flight needs no polling: its waker wakes the loop
/// when the answer lands.
pub fn poll(s: &mut State) -> bool {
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
            s.review.apply(loaded, &s.host.theme);
        }
        s.review.loaded_head = s.review.requested_head.take();
        changed = true;
    }
    if s.screen == Screen::Review {
        let head = head_commit(s);
        let need = s.review.rx.is_none() && (!s.review.loaded || s.review.loaded_head != head);
        if need {
            s.review.requested_head = head;
            let host = s.host.clone();
            let trunk = s.trunk.clone().unwrap_or_else(|| "main".into());
            let rx = s.spawn_read(move |repo| load_review(repo, &host, trunk));
            s.review.rx = Some(rx);
            changed = true;
        }
    }
    changed
}

fn head_commit(s: &State) -> Option<String> {
    match s.head.as_ref()? {
        HeadState::Branch { commit, .. } => commit.clone(),
        HeadState::Detached { commit } => Some(commit.clone()),
    }
}

fn load_review(repo: &dyn gitten_git::Repo, host: &Host, trunk: String) -> Loaded {
    let diff = Reload::Diff {
        source: DiffSource::Revspec {
            arg: format!("{trunk}...HEAD"),
        },
    };
    let files = match refresh::load(&diff, repo, host, &Overrides::default()) {
        Ok(Reloaded::Diff { files, .. }) => files,
        _ => Vec::new(),
    };
    let commits = repo
        .ahead_behind(trunk.as_bytes(), b"HEAD")
        .map(|(ahead, _)| ahead as usize)
        .unwrap_or(0);
    let prepared = diff::prepare(&files, host);
    Loaded {
        trunk,
        files,
        prepared,
        commits,
    }
}

// ------------------------------------------------------------------ strip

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
    shell::strip(s, false)
        .child(
            row()
                .gap(5.0)
                .child(ui::muted("into"))
                .child(ui::mono(m.trunk_name().to_string())),
        )
        .child(ui::muted(counts))
        .child(ui::spring())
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

fn review_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(command) = crate::keys::command(s, "review", ev) else {
        return false;
    };
    // A mark or a group change puts the reader on a new hunk: its header
    // takes the top of the viewport, the place the last one sat. `view.down`
    // and `view.up` only reveal the neighbouring hunk, scrolling just far
    // enough to show it.
    let top = match command {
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
            s.review.toggle_current();
            true
        }
        "review.comment" => {
            tx.focus("review-comment", true);
            return true;
        }
        _ => return false,
    };
    scroll_current(s, tx, top);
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
        // leaving hunk was, instead of sliding up as the space shuts. The
        // fold itself is untouched (`fold_glide` in `card_row`); when its
        // motion is replaced, this settle is the line to revisit. Where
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
    ui::rail("review-groups", LEFT_W, true)
        .py(12.0)
        .child(el().w_full().px(10.0).child(kind_switcher(m.by)))
        .child(ui::bar(viewport))
        .child(el().w_full().px(10.0).child(hints(s)))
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
        Some(RailRow::Hunk(gi, ii)) => match m.groups.get(*gi).and_then(|g| g.items.get(*ii)) {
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
        Some(RailRow::Group(_)) => 34.0,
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
        match cache.rows.get(i) {
            Some(RailRow::Group(gi)) => Some((*gi, None)),
            Some(RailRow::Hunk(gi, ii)) => Some((*gi, Some(*ii))),
            Some(RailRow::Detail { text, .. }) => {
                return el().w_full().pb(2.0).child(detail_line(text.clone()));
            }
            None => None,
        }
    };
    let Some((gi, ii)) = entry else {
        return el().w_full().h(32.0);
    };
    let Some(group) = m.groups.get(gi) else {
        return el().w_full().h(32.0);
    };
    let inner = match ii {
        None => group_row(
            group,
            m.selected.as_ref() == Some(&group.key),
            &m.reviewed,
            m.collapsed.contains(&slug_of(&group.key)),
        ),
        Some(pos) => match group.items.get(pos) {
            Some(item) => hunk_row(group.key.clone(), item, pos == m.current),
            None => return el().w_full().h(32.0),
        },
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
/// Commit and Topic are drawn but not offered: grouping by commit needs each
/// commit's own diff, and Topic needs an AI extension. They read as
/// unavailable and say why on hover, rather than taking a click and doing
/// nothing.
fn kind_switcher(by: By) -> El {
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
        (None, Some("Needs per-commit diffs: not built yet")),
        (None, Some("Needs an AI extension: not built yet")),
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
                .on_press(move |s: &mut State, _tx: &mut Tx| s.review.group_by(choice));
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

fn group_row(group: &Group, selected: bool, reviewed: &HashSet<HunkId>, collapsed: bool) -> El {
    let (slug, label, mark) = match &group.key {
        GroupKey::Kind(kind) => (
            kind.slug().to_string(),
            kind.name().to_string(),
            marker(*kind),
        ),
        GroupKey::File(path) => {
            let done = group.items.iter().all(|item| reviewed.contains(&item.id));
            let mark = if done {
                marker(Kind::Reviewed)
            } else {
                marker(Kind::Unreviewed)
            };
            (format!("file-{path}"), path.clone(), mark)
        }
    };
    let label = match &group.key {
        GroupKey::Kind(_) => ui::words(label, t::ui(), t::text()),
        GroupKey::File(path) => ui::path(path).shrink().min_w(0.0),
    };
    let key = group.key.clone();
    // The chevron folds the group away to this heading; pressing the
    // heading itself chooses the group (and opens it, in `select_group`).
    let toggle_key = group.key.clone();
    let chevron = ui::disclosure(format!("group-{slug}-toggle"), !collapsed)
        .focusable(true)
        .help(if collapsed { "Expand" } else { "Fold" })
        .on_press(move |s: &mut State, _tx: &mut Tx| s.review.toggle_collapsed(toggle_key.clone()));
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
        .on_press(move |s: &mut State, _tx: &mut Tx| s.review.select_group(key.clone()))
        .child(chevron)
        .child(mark)
        .child(label)
        .child(ui::spring())
        .child(ui::words(group.items.len().to_string(), t::caption(), t::key_text()).shrink_by(0.0))
}

fn hunk_row(group: GroupKey, item: &HunkItem, current: bool) -> El {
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
        .pl(26.0)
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

fn main_pane(s: &State) -> El {
    let m = &s.review;
    let mut main = col()
        .key("review-main")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .px(20.0)
        .py(MAIN_PT);
    if !m.loaded {
        main = main
            .items_center()
            .justify_center()
            .child(ui::muted("loading"));
    } else if m.groups.is_empty() {
        main = main
            .items_center()
            .justify_center()
            .child(ui::muted(format!("no changes against {}", m.trunk_name())));
    } else if let Some(group) = m.group() {
        let count = group.items.len();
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
    ui::bar(main.scroll(Default::default()))
}

/// Row `i` of the cards column is the current group's `i`-th hunk, keyed as
/// `scroll_current` already addressed it.
fn card_key<'a>(s: &'a State, i: usize) -> Cow<'a, str> {
    match s.review.group().and_then(|group| group.items.get(i)) {
        Some(item) => format!("hunk-{}", item.index).into(),
        None => Cow::Borrowed("hunk-?"),
    }
}

/// Row `i`: that hunk's card, with the gap to the next card in its padding.
fn card_row(s: &State, i: usize) -> El {
    let m = &s.review;
    let Some(item) = m.group().and_then(|group| group.items.get(i)) else {
        return el().w_full();
    };
    let mark = crate::keys::cap(s, "review", "review.mark");
    // Presence is instant and the row folds on the fold spring. Marking a
    // hunk regroups it out of this list in the same commit the next card
    // takes its place: Rune's default exit/enter crossfade would paint both
    // cards' lines in the one place for a few frames, and its growth-stack
    // closing pace would hold the leaving row's space, empty, for over a
    // second. Instant presence leaves no ghost; `fold_glide` shuts the
    // row's space on the fold spring where a staying row was in view. A
    // placement lands the tracks at their settled heights (see
    // `scroll_current`), so the next card is at the top at once
    // whether the space has shut yet or not. A card that
    // stays in the list (by file, or a kind group) folds by its body's own
    // height animation, on the same spring, ink clipped inside it.
    el().w_full()
        .pb(12.0)
        .fold_glide(t::motion::FOLD)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .child(hunk_card(m, item, &mark, &s.host.theme))
}

/// What row `i` will measure, before it mounts ([`Model::card_height`]).
/// A mounted card's own measurement takes over; this only has to be close
/// for the scrollbar and for jumps to land near the card.
fn card_estimate(s: &State, i: usize) -> f32 {
    let m = &s.review;
    match m.group().and_then(|group| group.items.get(i)) {
        Some(item) => m.card_height(item),
        None => 180.0,
    }
}

fn hunk_card(m: &Model, item: &HunkItem, mark: &str, theme: &Theme) -> El {
    let reviewed = m.reviewed.contains(&item.id);
    if item.kind == Kind::Moved {
        return moved_card(m, item, reviewed, mark, theme);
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
            .child(reviewed_button(item, reviewed, mark)),
    );
    // The lines fold away rather than vanish, so the card shrinks to its
    // head where the eye already is.
    card.child(
        col()
            .key(format!("hunk-{}-body", item.index))
            .w_full()
            .animated_height_auto(!reviewed, t::motion::FOLD)
            .children(painted_lines(m, item, theme)),
    )
}

fn moved_card(m: &Model, item: &HunkItem, reviewed: bool, mark: &str, theme: &Theme) -> El {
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
        .child(
            Button::new(
                format!("hunk-{}-show", item.index),
                if expanded { "Hide" } else { "Show" },
            )
            .small()
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                if !s.review.shown.remove(&id) {
                    s.review.shown.insert(id.clone());
                }
                // The card's height estimate follows what it now shows.
                s.review.estimates_version = s.review.estimates_version.wrapping_add(1);
            }),
        )
        .child(reviewed_button(item, reviewed, mark));
    // The lines fold like a hunk card's body rather than appearing: the body
    // is always in the tree, keyed, and its height animates.
    ui::card(format!("hunk-{}", item.index)).child(head).child(
        col()
            .key(format!("hunk-{}-body", item.index))
            .w_full()
            .animated_height_auto(expanded, t::motion::FOLD)
            .children(painted_lines(m, item, theme)),
    )
}

/// A hunk's rows, coloured: the painted lines of the hunk `item` names.
fn painted_lines(m: &Model, item: &HunkItem, theme: &Theme) -> Vec<El> {
    let Some(&(f, h)) = m.painted_at.get(&item.id) else {
        return Vec::new();
    };
    m.painted[f].hunks[h]
        .lines
        .iter()
        .map(|line| diff::line(line, theme, false))
        .collect()
}

fn reviewed_button(item: &HunkItem, reviewed: bool, mark: &str) -> El {
    let id = item.id.clone();
    let mut button = Button::new(format!("hunk-{}-reviewed", item.index), "Reviewed").small();
    if !mark.is_empty() {
        button = button.keys(mark);
    }
    let button = if reviewed { button.primary() } else { button };
    button.build().on_press(move |s: &mut State, _tx: &mut Tx| {
        s.review.toggle(id.clone());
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
    rail = rail.child(
        el().w_full()
            .pt(10.0)
            .child(ui::words("no summary", t::ui(), t::muted())),
    );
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
            "Merge into main",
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
