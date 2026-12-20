//! Review: a branch's changes before they go into main — grouped by what kind
//! of change each hunk is, marked reviewed as you go, with the comments and
//! destination for them in the right rail.
//!
//! The reviewed set lives in this screen's [`Model`] for now; later it will be
//! keyed by patch-id so it survives a rebase, and the AI summary and claims
//! slot into the `In view` block.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_core::differ::Overrides;
use gitten_core::host::Host;
use gitten_core::refs::HeadState;
use gitten_core::source::DiffSource;
use gitten_core::{DiffLine, FileDiff, Hunk, LineKind};
use rune::{El, Key, KeyEvent, TextEdit, Tx, col, el, icon, row, text_input};

use crate::shell;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Line, Tone};

/// The left rail's width on this screen.
const LEFT_W: f32 = 286.0;
/// The right rail's width on this screen.
const RIGHT_W: f32 = 300.0;
/// The strip's progress bar.
const BAR_W: f32 = 110.0;
const BAR_H: f32 = 4.0;

/// A hunk's identity across reloads: its file and its header.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct HunkId {
    path: String,
    header: String,
}

/// The one group a hunk belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Kind {
    Moved,
    Renamed,
    Generated,
    Reviewed,
    Unreviewed,
}

/// The order groups are drawn in: work first, then the special kinds, then
/// what is done.
const DISPLAY_ORDER: [Kind; 5] = [
    Kind::Unreviewed,
    Kind::Moved,
    Kind::Renamed,
    Kind::Generated,
    Kind::Reviewed,
];

impl Kind {
    fn slug(self) -> &'static str {
        match self {
            Kind::Moved => "moved",
            Kind::Renamed => "renamed",
            Kind::Generated => "generated",
            Kind::Reviewed => "reviewed",
            Kind::Unreviewed => "unreviewed",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Moved => "Moved, unchanged",
            Kind::Renamed => "Renamed",
            Kind::Generated => "Generated",
            Kind::Reviewed => "Reviewed",
            Kind::Unreviewed => "Unreviewed",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Kind::Moved => "moved",
            Kind::Renamed => "renamed",
            Kind::Generated => "generated",
            Kind::Reviewed => "reviewed",
            Kind::Unreviewed => "unreviewed",
        }
    }

    fn tone(self) -> Tone {
        match self {
            Kind::Moved | Kind::Renamed => Tone::Info,
            Kind::Reviewed => Tone::Good,
            Kind::Generated | Kind::Unreviewed => Tone::Plain,
        }
    }
}

/// One classified hunk, ready to draw.
#[derive(Clone, Debug)]
struct HunkItem {
    /// Stable position across the loaded diff.
    index: usize,
    id: HunkId,
    kind: Kind,
    /// The file's current path, for display.
    path: String,
    header: String,
    lines: Vec<DiffLine>,
    /// First and last line numbers the card names.
    line_start: u32,
    line_end: u32,
    added: usize,
    removed: usize,
    /// `fn x 88 → 118`, or `old → new` for a renamed file or identifier.
    detail: Option<String>,
}

/// How the left rail groups the hunks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum By {
    #[default]
    Kind,
    File,
}

/// What a group is: one kind of change, or one file.
#[derive(Clone, Debug, PartialEq, Eq)]
enum GroupKey {
    Kind(Kind),
    File(String),
}

#[derive(Clone, Debug)]
struct Group {
    key: GroupKey,
    items: Vec<HunkItem>,
}

impl Group {
    fn kind(&self) -> Option<Kind> {
        match self.key {
            GroupKey::Kind(kind) => Some(kind),
            GroupKey::File(_) => None,
        }
    }
}

/// The classified hunks again, one group per file in diff order. Each hunk
/// keeps its kind, so its card still says moved or renamed.
fn by_file(groups: Vec<Group>) -> Vec<Group> {
    let mut items: Vec<HunkItem> = groups.into_iter().flat_map(|g| g.items).collect();
    items.sort_by_key(|item| item.index);
    let mut out: Vec<Group> = Vec::new();
    for item in items {
        match out.last_mut() {
            Some(group) if group.key == GroupKey::File(item.path.clone()) => group.items.push(item),
            _ => out.push(Group {
                key: GroupKey::File(item.path.clone()),
                items: vec![item],
            }),
        }
    }
    out
}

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
}

impl Model {
    fn apply(&mut self, loaded: Loaded) {
        self.trunk = loaded.trunk;
        self.files = loaded.files;
        self.commits = loaded.commits;
        self.loaded = true;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        let groups = classify(&self.files, &self.reviewed);
        self.groups = match self.by {
            By::Kind => groups,
            By::File => by_file(groups),
        };
        self.normalize();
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

    fn select_group(&mut self, key: GroupKey) {
        if self.groups.iter().any(|g| g.key == key) {
            self.selected = Some(key);
            self.current = 0;
        }
    }

    fn select_item(&mut self, key: GroupKey, id: &HunkId) {
        if let Some(group) = self.groups.iter().find(|g| g.key == key)
            && let Some(pos) = group.items.iter().position(|item| &item.id == id)
        {
            self.selected = Some(key);
            self.current = pos;
        }
    }

    fn toggle(&mut self, id: HunkId) {
        if !self.reviewed.remove(&id) {
            self.reviewed.insert(id);
        }
        self.rebuild();
    }

    fn toggle_current(&mut self) {
        if let Some(id) = self.current_item().map(|item| item.id.clone()) {
            self.toggle(id);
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
            self.selected = Some(self.groups[next].key.clone());
            self.current = 0;
        }
    }

    fn move_hunk(&mut self, step: isize) {
        let Some(group) = self.group() else {
            return;
        };
        let len = group.items.len();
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

/// Folds in this screen's background answers; true while one is pending.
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
            s.review.apply(loaded);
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
            let rx = s.spawn_read(move |repo| load_review(repo, &host));
            s.review.rx = Some(rx);
            changed = true;
        }
    }
    changed || s.review.rx.is_some()
}

fn head_commit(s: &State) -> Option<String> {
    match s.head.as_ref()? {
        HeadState::Branch { commit, .. } => commit.clone(),
        HeadState::Detached { commit } => Some(commit.clone()),
    }
}

fn load_review(repo: &dyn gitten_git::Repo, host: &Host) -> Loaded {
    let trunk = match repo.branches() {
        Ok(branches) if branches.iter().any(|b| b.name.as_bytes() == b"main") => "main",
        _ => "master",
    };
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
        .log_at(format!("{trunk}..HEAD").as_bytes(), 500)
        .map(|commits| commits.len())
        .unwrap_or(0);
    Loaded {
        trunk: trunk.to_string(),
        files,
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
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    match &ev.key {
        Key::Text(text) if text.eq_ignore_ascii_case("j") => {
            s.review.move_group(1);
            scroll_current(s, tx);
            true
        }
        Key::Text(text) if text.eq_ignore_ascii_case("k") => {
            s.review.move_group(-1);
            scroll_current(s, tx);
            true
        }
        Key::Down => {
            s.review.move_hunk(1);
            scroll_current(s, tx);
            true
        }
        Key::Up => {
            s.review.move_hunk(-1);
            scroll_current(s, tx);
            true
        }
        Key::Text(text) if text.eq_ignore_ascii_case("v") => {
            s.review.toggle_current();
            scroll_current(s, tx);
            true
        }
        Key::Text(text) if text.eq_ignore_ascii_case("c") => {
            tx.focus("review-comment", true);
            true
        }
        _ => false,
    }
}

fn scroll_current(s: &State, tx: &mut Tx) {
    if let Some(item) = s.review.current_item() {
        tx.scroll_into_view(format!("hunk-{}", item.index));
    }
}

// -------------------------------------------------------------- left rail

fn left_rail(s: &State) -> El {
    let m = &s.review;
    let mut list = col().w_full().gap(2.0);
    for group in &m.groups {
        let selected = m.selected.as_ref() == Some(&group.key);
        list = list.child(group_row(group, selected, &m.reviewed));
        if selected {
            for (pos, item) in group.items.iter().enumerate() {
                let current = pos == m.current;
                list = list.child(hunk_row(group.key.clone(), item, current));
            }
        }
        match group.kind() {
            Some(Kind::Renamed) => {
                let mut seen: Vec<&str> = Vec::new();
                for item in &group.items {
                    if let Some(detail) = item.detail.as_deref()
                        && is_one_identifier(detail)
                        && !seen.contains(&detail)
                    {
                        seen.push(detail);
                        list = list.child(detail_line(detail.to_string()));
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
                    list = list.child(detail_line(seen.join(" · ")));
                }
            }
            _ => {}
        }
    }
    ui::rail("review-groups", LEFT_W, true)
        .px(10.0)
        .py(12.0)
        .child(kind_switcher(m.by))
        .child(list.scroll(Default::default()).grow(1.0).min_h(0.0))
        .child(hints())
}

/// Whether a rename detail is a single identifier (`row_height → height_of`),
/// not a pair of file paths.
fn is_one_identifier(detail: &str) -> bool {
    let Some((old, new)) = detail.split_once(" → ") else {
        return false;
    };
    let ident = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    ident(old) && ident(new)
}

/// `Kind · File · Commit · ✦ Topic`, the same segmented look as
/// `ui::segmented` with the topic's star in the AI hue.
///
/// Commit and Topic are drawn but not offered: grouping by commit needs each
/// commit's own diff, and Topic needs an AI extension. They read as
/// unavailable and say why on hover, rather than taking a click and doing
/// nothing.
fn kind_switcher(by: By) -> El {
    let mut well = row()
        .key("review-kind")
        .mx(2.0)
        .mb(10.0)
        .gap(2.0)
        .px(2.0)
        .py(2.0)
        .radius(t::RADIUS_CONTROL)
        .fill(t::well())
        .border(1.0, t::line());
    let segment = |i: usize| {
        el().key(format!("review-kind-{i}"))
            .h(t::SEGMENT_H)
            .grow(1.0)
            .px(12.0)
            .items_center()
            .justify_center()
            .radius(t::RADIUS_SEGMENT)
    };
    for (i, (label, choice)) in [("Kind", By::Kind), ("File", By::File)]
        .into_iter()
        .enumerate()
    {
        let on = by == choice;
        well = well.child(
            segment(i)
                .fill(if on {
                    t::on()
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover_fill(if on { t::on() } else { t::row_on() })
                .focusable(true)
                .on_press(move |s: &mut State, _tx: &mut Tx| s.review.group_by(choice))
                .child(ui::words(
                    label,
                    t::caption(),
                    if on { t::text_strong() } else { t::idle() },
                )),
        );
    }
    well.child(
        segment(2)
            .help("Needs per-commit diffs: not built yet")
            .child(ui::words("Commit", t::caption(), t::faint())),
    )
    .child(
        segment(3)
            .help("Needs an AI extension: not built yet")
            .child(
                row()
                    .gap(4.0)
                    .items_center()
                    .child(ui::words("✦", t::caption(), t::ai().alpha(0.5)))
                    .child(ui::words("Topic", t::caption(), t::faint())),
            ),
    )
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

fn group_row(group: &Group, selected: bool, reviewed: &HashSet<HunkId>) -> El {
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
        .child(mark)
        .child(label)
        .child(ui::spring())
        .child(ui::words(
            group.items.len().to_string(),
            t::caption(),
            t::key_text(),
        ))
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
        .items_center()
        .child(
            ui::words(dir.to_string(), t::mono_small(), t::muted())
                .shrink_by(1000.0)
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
    el().w_full()
        .pl(26.0)
        .pr(10.0)
        .pb(4.0)
        .child(ui::words(text, t::mono_small(), t::muted()))
}

fn hints() -> El {
    col()
        .w_full()
        .gap(6.0)
        .px(10.0)
        .pt(8.0)
        .pb(8.0)
        .border_sides([1.0, 0.0, 0.0, 0.0], t::line())
        .child(hint_row("Next / previous group", &["J", "K"]))
        .child(hint_row("Mark hunk reviewed", &["V"]))
        .child(hint_row("Comment", &["C"]))
}

fn hint_row(label: &str, keys: &[&str]) -> El {
    let mut r = row()
        .w_full()
        .gap(4.0)
        .items_center()
        .child(ui::words(label, t::caption(), t::muted()))
        .child(ui::spring());
    for keys in keys {
        r = r.child(ui::kbd(keys));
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
        .py(16.0)
        .gap(12.0);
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
        for item in &group.items {
            main = main.child(hunk_card(m, item));
        }
    }
    main.scroll(Default::default())
}

fn hunk_card(m: &Model, item: &HunkItem) -> El {
    let reviewed = m.reviewed.contains(&item.id);
    if item.kind == Kind::Moved {
        return moved_card(m, item, reviewed);
    }
    let mut card = ui::card(format!("hunk-{}", item.index)).child(
        ui::card_head()
            .child(ui::path(&item.path))
            .child(
                range_text(item)
                    .map(|text| ui::muted(text))
                    .unwrap_or_else(ui::spring),
            )
            .child(ui::tag(item.kind.tag(), item.kind.tone()))
            .child(ui::spring())
            .child(reviewed_button(item, reviewed)),
    );
    if !reviewed {
        for line in &item.lines {
            let kind = match line.kind {
                LineKind::Context => Line::Context,
                LineKind::Added => Line::Added,
                LineKind::Removed => Line::Removed,
            };
            card = card.child(ui::diff_line(
                line.old_no,
                line.new_no,
                kind,
                &line.text,
                false,
            ));
        }
    }
    card
}

fn moved_card(m: &Model, item: &HunkItem, reviewed: bool) -> El {
    let expanded = m.shown.contains(&item.id) && !reviewed;
    let id = item.id.clone();
    let lines_text = format!("moved, unchanged · {}", ui::count(item.lines.len(), "line"));
    let head = row()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(10.0)
        .items_center()
        .child(icon(&ui::ICON_MOVED, 14.0).color(t::info()))
        .child(ui::path(&item.path).min_w(0.0))
        .child(
            item.detail
                .as_ref()
                .map(|detail| ui::words(detail.clone(), t::mono_small(), t::text()))
                .unwrap_or_else(ui::spring),
        )
        .child(ui::muted(lines_text))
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
            }),
        )
        .child(reviewed_button(item, reviewed));
    let mut card = ui::card(format!("hunk-{}", item.index)).child(head);
    if expanded {
        for line in &item.lines {
            let kind = match line.kind {
                LineKind::Context => Line::Context,
                LineKind::Added => Line::Added,
                LineKind::Removed => Line::Removed,
            };
            card = card.child(ui::diff_line(
                line.old_no,
                line.new_no,
                kind,
                &line.text,
                false,
            ));
        }
    }
    card
}

fn reviewed_button(item: &HunkItem, reviewed: bool) -> El {
    let id = item.id.clone();
    let button = Button::new(format!("hunk-{}-reviewed", item.index), "Reviewed")
        .small()
        .keys("V");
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
        .child(ui::words(place, t::mono_small(), t::muted()))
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

// -------------------------------------------------------------- classifier

/// Splits a pair label (`old → new`) into its two paths.
fn split_rename_path(path: &str) -> Option<(&str, &str)> {
    path.split_once(" → ")
}

fn is_generated_path(path: &str) -> bool {
    let check = |part: &str| {
        let name = part.rsplit('/').next().unwrap_or(part);
        if name == "Cargo.lock"
            || name == "package-lock.json"
            || name == "bun.lock"
            || name.ends_with(".lock")
        {
            return true;
        }
        part.split('/').any(|segment| segment == "generated")
    };
    path.split(" → ").any(check)
}

fn all_changed_moved(hunk: &Hunk) -> bool {
    let mut changed = 0;
    for line in &hunk.lines {
        if matches!(line.kind, LineKind::Added | LineKind::Removed) {
            changed += 1;
            if !line.moved {
                return false;
            }
        }
    }
    changed > 0
}

/// The one differing whitespace word between two lines, if exactly one
/// changed, cut down to the part that differs: `foo(x),` against `bar(x),`
/// is `foo` → `bar`.
fn one_word_change(old: &str, new: &str) -> Option<(String, String)> {
    let old_words: Vec<&str> = old.split_whitespace().collect();
    let new_words: Vec<&str> = new.split_whitespace().collect();
    if old_words.len() != new_words.len() {
        return None;
    }
    let mut found = None;
    for (a, b) in old_words.iter().zip(new_words.iter()) {
        if a != b {
            if found.is_some() {
                return None;
            }
            found = Some(differing_core(a, b));
        }
    }
    found
}

/// Two tokens with their common prefix and suffix taken off.
fn differing_core(a: &str, b: &str) -> (String, String) {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut start = 0;
    while start < a.len() && start < b.len() && a[start] == b[start] {
        start += 1;
    }
    let mut end = 0;
    while end < a.len() - start
        && end < b.len() - start
        && a[a.len() - 1 - end] == b[b.len() - 1 - end]
    {
        end += 1;
    }
    let core = |v: &[char]| v[start..v.len() - end].iter().collect::<String>();
    (core(&a), core(&b))
}

/// A name, not a value: letters, digits, `_` and `-`, starting with a
/// letter or `_`. `30` → `60` is a change of behaviour and stays in review.
fn is_identifier(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(chars.next(), Some(c) if c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

/// The identifier swap a hunk makes on every changed line, if it makes
/// exactly one. Not yet a rename: [`classify`] also wants the same swap in
/// more than one hunk, because a single `enabled` → `disabled` is a change
/// of meaning that happens to be one word.
fn rename_pass(hunk: &Hunk) -> Option<(String, String)> {
    let mut removed: Vec<&str> = Vec::new();
    let mut added: Vec<&str> = Vec::new();
    for line in &hunk.lines {
        match line.kind {
            LineKind::Removed => removed.push(&line.text),
            LineKind::Added => added.push(&line.text),
            LineKind::Context => {}
        }
    }
    if removed.is_empty() || removed.len() != added.len() {
        return None;
    }
    let mut swap: Option<(String, String)> = None;
    for (old, new) in removed.iter().zip(added.iter()) {
        let pair = one_word_change(old, new)?;
        if !is_identifier(&pair.0) || !is_identifier(&pair.1) {
            return None;
        }
        match &swap {
            None => swap = Some(pair),
            Some(existing) if existing != &pair => return None,
            _ => {}
        }
    }
    swap
}

/// The least number of hunks a swap must appear in to read as a rename.
const RENAME_MIN_HUNKS: usize = 2;

#[derive(Clone, Copy, Debug)]
struct Coords {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
}

fn parse_range(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split(',');
    let start = parts.next()?.parse().ok()?;
    let count = match parts.next() {
        Some(count) => count.parse().ok()?,
        None => 1,
    };
    Some((start, count))
}

fn hunk_coords(header: &str) -> Option<Coords> {
    let (coords, _) = gitten_core::hunk_parts(header);
    let mut old = None;
    let mut new = None;
    for token in coords.split_whitespace() {
        if let Some(rest) = token.strip_prefix('-') {
            if let Some(range) = parse_range(rest) {
                old = Some(range);
            }
        } else if let Some(rest) = token.strip_prefix('+')
            && let Some(range) = parse_range(rest)
        {
            new = Some(range);
        }
    }
    let (old_start, old_count) = old?;
    let (new_start, new_count) = new?;
    Some(Coords {
        old_start,
        old_count,
        new_start,
        new_count,
    })
}

fn moved_detail(header: &str) -> Option<String> {
    let coords = hunk_coords(header)?;
    if coords.old_start == coords.new_start {
        return None;
    }
    let (_, tail) = gitten_core::hunk_parts(header);
    let tail = tail.trim().trim_end_matches('{').trim_end();
    let span = format!("{} → {}", coords.old_start, coords.new_start);
    if tail.is_empty() {
        Some(span)
    } else {
        Some(format!("{tail} {span}"))
    }
}

fn line_range(header: &str, hunk: &Hunk) -> (u32, u32) {
    if let Some(coords) = hunk_coords(header) {
        let (start, count) = if coords.new_count > 0 {
            (coords.new_start, coords.new_count)
        } else {
            (coords.old_start, coords.old_count)
        };
        if count > 1 {
            return (start, start + count - 1);
        }
        if count == 1 {
            return (start, start);
        }
    }
    // Fallback for a hand-made or odd hunk: take the line numbers present.
    let numbers: Vec<u32> = hunk
        .lines
        .iter()
        .filter_map(|line| line.new_no.or(line.old_no))
        .collect();
    match (numbers.first(), numbers.last()) {
        (Some(first), Some(last)) => (*first, *last),
        _ => (0, 0),
    }
}

/// Classifies every hunk (and a rename with no content hunks) into exactly one
/// group. Kind-specific groups win over the reviewed state.
fn classify(files: &[FileDiff], reviewed: &HashSet<HunkId>) -> Vec<Group> {
    let mut buckets: Vec<Vec<HunkItem>> = vec![Vec::new(); DISPLAY_ORDER.len()];
    let mut index = 0usize;
    let mut swaps: std::collections::HashMap<(String, String), usize> = Default::default();
    for hunk in files.iter().flat_map(|f| &f.hunks) {
        if let Some(swap) = rename_pass(hunk) {
            *swaps.entry(swap).or_default() += 1;
        }
    }

    for file in files {
        let (old_path, display_path) = match split_rename_path(&file.path) {
            Some((old, new)) => (Some(old), new.to_string()),
            None => (None, file.path.clone()),
        };
        if file.hunks.is_empty() {
            if let Some(old) = old_path {
                let id = HunkId {
                    path: file.path.clone(),
                    header: String::new(),
                };
                let detail = format!("{old} → {display_path}");
                let item = HunkItem {
                    index,
                    id,
                    kind: Kind::Renamed,
                    path: display_path,
                    header: String::new(),
                    lines: Vec::new(),
                    line_start: 0,
                    line_end: 0,
                    added: 0,
                    removed: 0,
                    detail: Some(detail),
                };
                let slot = kind_slot(Kind::Renamed);
                buckets[slot].push(item);
                index += 1;
            }
            continue;
        }
        for hunk in &file.hunks {
            let id = HunkId {
                path: file.path.clone(),
                header: hunk.header.clone(),
            };
            let rename = rename_pass(hunk)
                .filter(|swap| swaps.get(swap).copied().unwrap_or(0) >= RENAME_MIN_HUNKS);
            let kind = if all_changed_moved(hunk) {
                Kind::Moved
            } else if rename.is_some() {
                Kind::Renamed
            } else if is_generated_path(&file.path) {
                Kind::Generated
            } else if reviewed.contains(&id) {
                Kind::Reviewed
            } else {
                Kind::Unreviewed
            };
            let detail = match kind {
                Kind::Moved => moved_detail(&hunk.header),
                Kind::Renamed => rename
                    .as_ref()
                    .map(|(old, new)| format!("{old} → {new}"))
                    .or_else(|| old_path.map(|old| format!("{old} → {display_path}"))),
                _ => None,
            };
            let mut added = 0;
            let mut removed = 0;
            for line in &hunk.lines {
                match line.kind {
                    LineKind::Added => added += 1,
                    LineKind::Removed => removed += 1,
                    LineKind::Context => {}
                }
            }
            let (line_start, line_end) = line_range(&hunk.header, hunk);
            let item = HunkItem {
                index,
                id,
                kind,
                path: display_path.clone(),
                header: hunk.header.clone(),
                lines: hunk.lines.clone(),
                line_start,
                line_end,
                added,
                removed,
                detail,
            };
            let slot = kind_slot(kind);
            buckets[slot].push(item);
            index += 1;
        }
    }

    let mut groups = Vec::new();
    for slot in 0..DISPLAY_ORDER.len() {
        if !buckets[slot].is_empty() {
            groups.push(Group {
                key: GroupKey::Kind(DISPLAY_ORDER[slot]),
                items: std::mem::take(&mut buckets[slot]),
            });
        }
    }
    groups
}

fn kind_slot(kind: Kind) -> usize {
    DISPLAY_ORDER
        .iter()
        .position(|candidate| *candidate == kind)
        .unwrap_or(DISPLAY_ORDER.len() - 1)
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn line(kind: LineKind, text: &str, moved: bool) -> DiffLine {
        DiffLine {
            kind,
            old_no: None,
            new_no: None,
            text: Arc::from(text),
            moved,
        }
    }

    fn hunk(header: &str, lines: Vec<DiffLine>) -> Hunk {
        Hunk {
            header: header.to_string(),
            lines,
        }
    }

    fn file(path: &str, hunks: Vec<Hunk>) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            hunks,
        }
    }

    fn kinds(groups: &[Group]) -> Vec<(Kind, usize)> {
        groups
            .iter()
            .map(|g| (g.kind().expect("grouped by kind"), g.items.len()))
            .collect()
    }

    #[test]
    fn moved_only_when_every_changed_line_moved() {
        let h = hunk(
            "@@ -1,2 +10,2 @@",
            vec![
                line(LineKind::Removed, "let a = 1;", true),
                line(LineKind::Removed, "let b = 2;", true),
                line(LineKind::Added, "let a = 1;", true),
                line(LineKind::Added, "let b = 2;", true),
                line(LineKind::Context, "let c = 3;", false),
            ],
        );
        let groups = classify(&[file("a.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Moved, 1)]);
        assert_eq!(groups[0].items[0].detail.as_deref(), Some("1 → 10"));

        let mixed = hunk(
            "@@ -1,1 +10,1 @@",
            vec![
                line(LineKind::Removed, "x", true),
                line(LineKind::Added, "y", true),
                line(LineKind::Added, "z", false),
            ],
        );
        let groups = classify(&[file("a.rs", vec![mixed])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn a_consistent_identifier_swap_is_renamed() {
        let h = hunk(
            "@@ -1,2 +1,2 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Removed, "foo += 2;", false),
                line(LineKind::Added, "let bar = 1;", false),
                line(LineKind::Added, "bar += 2;", false),
            ],
        );
        let elsewhere = hunk(
            "@@ -9,1 +9,1 @@",
            vec![
                line(LineKind::Removed, "call(foo);", false),
                line(LineKind::Added, "call(bar);", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h, elsewhere])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Renamed, 2)]);
        assert_eq!(groups[0].items[0].detail.as_deref(), Some("foo → bar"));
        assert_eq!(groups[0].items[1].detail.as_deref(), Some("foo → bar"));
    }

    #[test]
    fn by_file_regroups_in_diff_order_and_keeps_each_kind() {
        let moved = hunk(
            "@@ -1,1 +10,1 @@",
            vec![
                line(LineKind::Removed, "x", true),
                line(LineKind::Added, "x", true),
            ],
        );
        let plain = |h: &str| {
            hunk(
                h,
                vec![
                    line(LineKind::Removed, "a", false),
                    line(LineKind::Added, "b c", false),
                ],
            )
        };
        let files = [
            file("b.rs", vec![plain("@@ -1 +1 @@"), moved]),
            file("a.rs", vec![plain("@@ -2 +2 @@")]),
        ];
        let groups = by_file(classify(&files, &HashSet::new()));
        let shape: Vec<(GroupKey, Vec<Kind>)> = groups
            .iter()
            .map(|g| (g.key.clone(), g.items.iter().map(|i| i.kind).collect()))
            .collect();
        assert_eq!(
            shape,
            vec![
                (
                    GroupKey::File("b.rs".into()),
                    vec![Kind::Unreviewed, Kind::Moved]
                ),
                (GroupKey::File("a.rs".into()), vec![Kind::Unreviewed]),
            ]
        );
    }

    #[test]
    fn a_swap_in_one_hunk_alone_stays_in_review() {
        // `enabled` → `disabled` once is a change of meaning, not a rename.
        let h = hunk(
            "@@ -1,1 +1,1 @@",
            vec![
                line(LineKind::Removed, "if enabled {", false),
                line(LineKind::Added, "if disabled {", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn a_changed_value_is_never_a_rename() {
        // The same number changed in two places is a behaviour change twice.
        let one = |header: &str| {
            hunk(
                header,
                vec![
                    line(LineKind::Removed, "timeout = 30", false),
                    line(LineKind::Added, "timeout = 60", false),
                ],
            )
        };
        let groups = classify(
            &[file("a.toml", vec![one("@@ -1 +1 @@"), one("@@ -9 +9 @@")])],
            &HashSet::new(),
        );
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 2)]);
    }

    #[test]
    fn different_swaps_on_one_hunks_lines_stay_in_review() {
        let h = hunk(
            "@@ -1,2 +1,2 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Removed, "let baz = 2;", false),
                line(LineKind::Added, "let bar = 1;", false),
                line(LineKind::Added, "let qux = 2;", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h.clone(), h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 2)]);
    }

    #[test]
    fn two_word_changes_are_not_renamed() {
        let h = hunk(
            "@@ -1,1 +1,1 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Added, "let bar = 2;", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn uneven_line_counts_are_not_renamed() {
        let h = hunk(
            "@@ -1,1 +1,2 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Added, "let bar = 1;", false),
                line(LineKind::Added, "let bar = 2;", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn a_rename_with_no_content_hunks_is_renamed() {
        let groups = classify(
            &[file("src/old.rs → src/new.rs", Vec::new())],
            &HashSet::new(),
        );
        assert_eq!(kinds(&groups), vec![(Kind::Renamed, 1)]);
        assert_eq!(groups[0].items[0].path, "src/new.rs");
        assert_eq!(
            groups[0].items[0].detail.as_deref(),
            Some("src/old.rs → src/new.rs")
        );
    }

    fn ordinary_hunk(header: &str) -> Hunk {
        hunk(
            header,
            vec![
                line(LineKind::Removed, "let value = 1;", false),
                line(LineKind::Added, "let other = 2;", false),
            ],
        )
    }

    #[test]
    fn generated_paths_are_lockfiles_and_generated_dirs() {
        for path in [
            "Cargo.lock",
            "desktop/Cargo.lock",
            "package-lock.json",
            "bun.lock",
            "web/yarn.lock",
            "crates/foo/generated/parser.rs",
            "generated/schema.json",
        ] {
            let groups = classify(
                &[file(path, vec![ordinary_hunk("@@ -1,1 +1,1 @@")])],
                &HashSet::new(),
            );
            assert_eq!(
                kinds(&groups),
                vec![(Kind::Generated, 1)],
                "{path} should be generated"
            );
        }
        let groups = classify(
            &[file("src/main.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")])],
            &HashSet::new(),
        );
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn reviewed_id_moves_an_ordinary_hunk_to_reviewed() {
        let files = vec![file("src/main.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")])];
        let mut reviewed = HashSet::new();
        reviewed.insert(HunkId {
            path: "src/main.rs".into(),
            header: "@@ -1,1 +1,1 @@".into(),
        });
        let groups = classify(&files, &reviewed);
        assert_eq!(kinds(&groups), vec![(Kind::Reviewed, 1)]);
    }

    #[test]
    fn the_id_is_path_and_header() {
        let files = vec![
            file("a.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")]),
            file("b.rs", vec![ordinary_hunk("@@ -10,1 +10,1 @@")]),
        ];
        let mut reviewed = HashSet::new();
        reviewed.insert(HunkId {
            path: "a.rs".into(),
            header: "@@ -1,1 +1,1 @@".into(),
        });
        let groups = classify(&files, &reviewed);
        assert_eq!(
            kinds(&groups),
            vec![(Kind::Unreviewed, 1), (Kind::Reviewed, 1)]
        );
        assert_eq!(groups[0].items[0].path, "b.rs");
        assert_eq!(groups[1].items[0].path, "a.rs");
    }

    #[test]
    fn groups_are_non_empty_in_display_order() {
        let files = vec![
            file("Cargo.lock", vec![ordinary_hunk("@@ -1,1 +1,1 @@")]),
            file("src/lib.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")]),
        ];
        let groups = classify(&files, &HashSet::new());
        assert_eq!(
            groups.iter().filter_map(Group::kind).collect::<Vec<_>>(),
            vec![Kind::Unreviewed, Kind::Generated]
        );
    }

    #[test]
    fn line_ranges_follow_the_hunk_header() {
        let h = hunk(
            "@@ -12,7 +12,8 @@ fn thing()",
            vec![
                line(LineKind::Context, "a word", false),
                line(LineKind::Added, "b word", false),
            ],
        );
        assert_eq!(line_range(&h.header, &h), (12, 19));
        let deleted = hunk(
            "@@ -4,3 +0,0 @@",
            vec![
                line(LineKind::Removed, "a word", false),
                line(LineKind::Removed, "b word", false),
            ],
        );
        assert_eq!(line_range(&deleted.header, &deleted), (4, 6));
    }
}
