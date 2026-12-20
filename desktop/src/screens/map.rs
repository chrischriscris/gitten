//! Map: every branch as a line leaving the main line where it forked, so the
//! stacking, the agent work, a teammate's work and what has gone stale read at
//! a glance. Left rail filters and ordering, canvas in the middle, the
//! selected branch's facts and actions on the right.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{SystemTime, UNIX_EPOCH};

use gitten_core::Commit;
use gitten_git::Repo;
use rune::tok::TextStyle;
use rune::{Color, El, LineCap, Path, Shape, Tx, canvas, col, el, row};

use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button};

const RAIL_LEFT_W: f32 = 220.0;
const RAIL_RIGHT_W: f32 = 300.0;
const TRUNK_GAP: f32 = 55.0;
const LANE_GAP: f32 = 100.0;
const FORK_OUT: f32 = 30.0;
const FORK_END: f32 = 60.0;
const CANVAS_W: f32 = 920.0;
const CANVAS_H: f32 = 854.0;
const TRUNK_HEAD_X: f32 = 620.0;
const GRID_GAP: f32 = 22.0;
const MAX_BRANCH_COMMITS: usize = 30;
const STALE_AFTER_DAYS: i64 = 30;
const DAY_SECS: i64 = 86_400;

// -------------------------------------------------------------------- data

/// What a branch is, before its commits are read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Mine,
    Agent,
    Teammate,
    OriginOnly,
}

impl Kind {
    fn index(self) -> usize {
        match self {
            Kind::Mine => 0,
            Kind::Agent => 1,
            Kind::Teammate => 2,
            Kind::OriginOnly => 3,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::Mine => "Mine",
            Kind::Agent => "Agents",
            Kind::Teammate => "Teammates",
            Kind::OriginOnly => "Only on origin",
        }
    }

    fn fact(self) -> &'static str {
        match self {
            Kind::Mine => "yours",
            Kind::Agent => "agent",
            Kind::Teammate => "teammate",
            Kind::OriginOnly => "origin only",
        }
    }

    fn color(self) -> Color {
        match self {
            Kind::Mine => t::accent(),
            Kind::Agent => t::ai(),
            Kind::Teammate => t::teammate(),
            Kind::OriginOnly => t::neutral(),
        }
    }

    fn filter(self) -> Filter {
        match self {
            Kind::Mine => Filter::Mine,
            Kind::Agent => Filter::Agent,
            Kind::Teammate => Filter::Teammate,
            Kind::OriginOnly => Filter::OriginOnly,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Mine,
    Agent,
    Teammate,
    OriginOnly,
    Stale,
}

impl Filter {
    const ALL: [Filter; 5] = [
        Filter::Mine,
        Filter::Agent,
        Filter::Teammate,
        Filter::OriginOnly,
        Filter::Stale,
    ];

    fn key(self) -> &'static str {
        match self {
            Filter::Mine => "filter-mine",
            Filter::Agent => "filter-agent",
            Filter::Teammate => "filter-teammate",
            Filter::OriginOnly => "filter-origin",
            Filter::Stale => "filter-stale",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Filter::Mine => "Mine",
            Filter::Agent => "Agents'",
            Filter::Teammate => "Teammates'",
            Filter::OriginOnly => "Only on origin",
            Filter::Stale => "Stale, 30+ days",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceBy {
    Order,
    Date,
}

/// One commit as the map and the detail rail show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitView {
    pub sha: String,
    pub short: String,
    pub subject: String,
    pub author: String,
    pub timestamp: i64,
}

impl From<&Commit> for CommitView {
    fn from(c: &Commit) -> Self {
        CommitView {
            sha: c.sha.clone(),
            short: c.short.clone(),
            subject: c.subject.clone(),
            author: c.author.to_string(),
            timestamp: c.timestamp,
        }
    }
}

/// The trunk line: `main` (or `master`) and its newest commits, newest first.
#[derive(Clone, Debug, Default)]
pub struct Trunk {
    pub name: String,
    pub commits: Vec<CommitView>,
    /// The remote name when the trunk is level with its upstream (`origin`).
    pub equals_upstream: Option<String>,
}

/// One branch on the map.
#[derive(Clone, Debug)]
pub struct BranchView {
    pub name: String,
    pub kind: Kind,
    pub stale: bool,
    pub age_days: i64,
    pub commits: Vec<CommitView>,
    /// The parent of the branch's oldest commit not on trunk: where it forked.
    pub fork: Option<String>,
    /// How far trunk has moved past its fork, capped at 99.
    pub behind: u32,
    /// Commits not on trunk (up to what was read).
    pub ahead: u32,
    pub last_author: String,
    pub last_timestamp: i64,
    /// Another branch's name when this branch forks from that branch's commit.
    pub stacked_on: Option<String>,
}

impl BranchView {
    fn head_sha(&self) -> Option<&str> {
        self.commits.first().map(|c| c.sha.as_str())
    }

    /// One class per branch: stale overrides the rest, the way the count rows
    /// add up to the whole map.
    fn class(&self) -> Filter {
        if self.stale {
            Filter::Stale
        } else {
            self.kind.filter()
        }
    }

    fn color(&self) -> Color {
        if self.stale {
            t::neutral()
        } else {
            self.kind.color()
        }
    }
}

/// Everything the map screen draws, computed in one pure step.
#[derive(Clone, Debug, Default)]
pub struct MapData {
    pub trunk: Trunk,
    pub branches: Vec<BranchView>,
}

impl MapData {
    fn branch(&self, name: &str) -> Option<(usize, &BranchView)> {
        self.branches
            .iter()
            .enumerate()
            .find(|(_, b)| b.name == name)
    }
}

/// The local branch facts passed to the worker.
#[derive(Clone, Debug)]
struct LocalSnap {
    name: String,
    commit: String,
    upstream: Option<(String, Option<u32>, Option<u32>)>,
}

/// A branch's raw material before classification and stacking are worked out.
#[derive(Clone, Debug)]
struct RawBranch {
    name: String,
    kind: Kind,
    commits: Vec<CommitView>,
    fork: Option<String>,
    behind: u32,
}

/// `agent/` and `claude/` are agents' work; a local branch is yours; a
/// remote-only branch on origin is a teammate's, and one on another remote is
/// only on that remote.
fn kind_for(name: &str, local: bool, remote: Option<&str>) -> Kind {
    if name.starts_with("agent/") || name.starts_with("claude/") {
        Kind::Agent
    } else if local {
        Kind::Mine
    } else if remote == Some("origin") {
        Kind::Teammate
    } else {
        Kind::OriginOnly
    }
}

/// Folds raw branches into the screen's plain model: classifies each one,
/// ages it against `now`, and finds which branch each stacked branch forks
/// from.
fn assemble_map(
    trunk_name: &str,
    trunk_commits: Vec<CommitView>,
    trunk_upstream: Option<(String, Option<u32>, Option<u32>)>,
    raw: Vec<RawBranch>,
    now: i64,
) -> MapData {
    let equals_upstream = match trunk_upstream {
        Some((remote, Some(0), Some(0))) => Some(remote),
        _ => None,
    };
    let trunk = Trunk {
        name: trunk_name.to_string(),
        commits: trunk_commits,
        equals_upstream,
    };
    let trunk_shas: HashSet<String> = trunk.commits.iter().map(|c| c.sha.clone()).collect();

    let mut branches: Vec<BranchView> = raw
        .into_iter()
        .map(|r| {
            let last = r.commits.first();
            let last_timestamp = last.map(|c| c.timestamp).unwrap_or(0);
            let last_author = last.map(|c| c.author.clone()).unwrap_or_default();
            let age_secs = now.saturating_sub(last_timestamp).max(0);
            let age_days = age_secs / DAY_SECS;
            let stale = age_secs > STALE_AFTER_DAYS * DAY_SECS;
            let ahead = r.commits.len() as u32;
            BranchView {
                name: r.name,
                kind: r.kind,
                stale,
                age_days,
                commits: r.commits,
                fork: r.fork,
                behind: r.behind,
                ahead,
                last_author,
                last_timestamp,
                stacked_on: None,
            }
        })
        .collect();

    // Stacked branches fork from another branch's commit rather than trunk's.
    // A trunk commit wins over a branch commit of the same sha.
    for i in 0..branches.len() {
        let Some(fork) = branches[i].fork.clone() else {
            continue;
        };
        if trunk_shas.contains(&fork) {
            continue;
        }
        let mut head_match: Option<String> = None;
        let mut any_match: Option<String> = None;
        for (j, other) in branches.iter().enumerate() {
            if i == j {
                continue;
            }
            if other.head_sha() == Some(fork.as_str()) {
                head_match = Some(other.name.clone());
                break;
            }
            if any_match.is_none() && other.commits.iter().any(|c| c.sha == fork) {
                any_match = Some(other.name.clone());
            }
        }
        branches[i].stacked_on = head_match.or(any_match);
    }

    MapData { trunk, branches }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn read_map(repo: &dyn Repo, locals: Vec<LocalSnap>) -> MapData {
    let names: HashSet<&str> = locals.iter().map(|l| l.name.as_str()).collect();
    let trunk_name = if names.contains("main") {
        "main"
    } else if names.contains("master") {
        "master"
    } else {
        "main"
    }
    .to_string();

    let trunk_raw = repo.log_at(trunk_name.as_bytes(), 40).unwrap_or_default();
    let trunk_commits: Vec<CommitView> = trunk_raw.iter().map(CommitView::from).collect();
    let trunk_upstream = locals
        .iter()
        .find(|l| l.name == trunk_name)
        .and_then(|l| l.upstream.clone());

    let trunk_pos: HashMap<String, u32> = trunk_commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.sha.clone(), i as u32))
        .collect();
    let trunk_shas: HashSet<&str> = trunk_commits.iter().map(|c| c.sha.as_str()).collect();
    let mut jobs: Vec<(String, String, Kind)> = Vec::new();
    for l in locals.iter().filter(|l| l.name != trunk_name) {
        // A tip already on the visible trunk has no commits of its own to draw.
        if trunk_shas.contains(l.commit.as_str()) {
            continue;
        }
        jobs.push((
            l.name.clone(),
            format!("refs/heads/{}", l.name),
            kind_for(&l.name, true, None),
        ));
    }
    if let Ok(remotes) = repo.remote_branches() {
        for r in remotes {
            let remote = r.remote.to_string_lossy().into_owned();
            let branch = r.branch.to_string_lossy().into_owned();
            if branch == "HEAD" {
                continue;
            }
            // A remote copy of a local branch is the same branch, not a second
            // line on the map.
            if names.contains(branch.as_str()) {
                continue;
            }
            let display = format!("{remote}/{branch}");
            let refname = format!("refs/remotes/{remote}/{branch}");
            jobs.push((display, refname, kind_for(&branch, false, Some(&remote))));
        }
    }

    // One branch's two logs are two short git processes; run the branches
    // together so the screen's first read is one process-time deep rather
    // than one per branch.
    let raw: Vec<RawBranch> = std::thread::scope(|scope| {
        let trunk = trunk_name.as_str();
        let positions = &trunk_pos;
        let handles: Vec<_> = jobs
            .into_iter()
            .map(|(name, refname, kind)| {
                scope.spawn(move || read_branch(repo, trunk, positions, name, refname, kind))
            })
            .collect();
        handles
            .into_iter()
            .filter_map(|h| h.join().ok().flatten())
            .collect()
    });

    assemble_map(&trunk_name, trunk_commits, trunk_upstream, raw, now_secs())
}

fn read_branch(
    repo: &dyn Repo,
    trunk: &str,
    trunk_pos: &HashMap<String, u32>,
    name: String,
    refname: String,
    kind: Kind,
) -> Option<RawBranch> {
    let revspec = format!("{trunk}..{refname}");
    let log = repo.log_at(revspec.as_bytes(), MAX_BRANCH_COMMITS).ok()?;
    if log.is_empty() {
        return None;
    }
    let commits: Vec<CommitView> = log.iter().map(CommitView::from).collect();
    let fork = log
        .last()
        .and_then(|c| c.parents.first().cloned())
        .filter(|sha| !sha.is_empty());
    let behind = match fork.as_deref().and_then(|s| trunk_pos.get(s).copied()) {
        Some(pos) => pos,
        None => {
            let behind_log = repo
                .log_at(format!("{refname}..{trunk}").as_bytes(), 100)
                .unwrap_or_default();
            behind_log.len().min(99) as u32
        }
    };
    Some(RawBranch {
        name,
        kind,
        commits,
        fork,
        behind,
    })
}

// ------------------------------------------------------------------- model

/// What this screen keeps between frames. Its loads and selection live
/// here, not in `State`.
pub struct Model {
    rx: Option<Receiver<MapData>>,
    requested: bool,
    pub data: Option<MapData>,
    pub show_mine: bool,
    pub show_agent: bool,
    pub show_teammate: bool,
    pub show_origin: bool,
    pub show_stale: bool,
    pub space_by: SpaceBy,
    pub selected: Option<String>,
    pub scale: f32,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            requested: false,
            rx: None,
            data: None,
            show_mine: true,
            show_agent: true,
            show_teammate: true,
            show_origin: true,
            show_stale: false,
            space_by: SpaceBy::Order,
            selected: None,
            scale: 1.0,
        }
    }
}

impl Model {
    fn filter_on(&self, filter: Filter) -> bool {
        match filter {
            Filter::Mine => self.show_mine,
            Filter::Agent => self.show_agent,
            Filter::Teammate => self.show_teammate,
            Filter::OriginOnly => self.show_origin,
            Filter::Stale => self.show_stale,
        }
    }

    fn toggle(&mut self, filter: Filter) {
        let slot = match filter {
            Filter::Mine => &mut self.show_mine,
            Filter::Agent => &mut self.show_agent,
            Filter::Teammate => &mut self.show_teammate,
            Filter::OriginOnly => &mut self.show_origin,
            Filter::Stale => &mut self.show_stale,
        };
        *slot = !*slot;
    }

    fn branch_visible(&self, b: &BranchView) -> bool {
        self.filter_on(b.class())
    }

    fn ensure_selection(&mut self) {
        let Some(data) = &self.data else {
            self.selected = None;
            return;
        };
        if let Some(selected) = &self.selected {
            if selected == &data.trunk.name {
                return;
            }
            if let Some((_, branch)) = data.branch(selected) {
                if self.branch_visible(branch) {
                    return;
                }
            }
        }
        self.selected = default_selection(data, self);
    }

    fn zoom_by(&mut self, delta: f32) {
        self.scale = ((self.scale + delta).clamp(MIN_SCALE, 2.0) * 4.0).round() / 4.0;
    }

    /// Scales the whole map into the pane.
    fn fit(&mut self) {
        if let Some(data) = &self.data {
            self.scale = fit_scale(data, self);
        }
    }
}

/// With nothing selected, pick the newest branch forked from trunk; with no
/// branch on the map, trunk itself.
fn default_selection(data: &MapData, model: &Model) -> Option<String> {
    let mut candidates: Vec<&BranchView> = data
        .branches
        .iter()
        .filter(|b| model.branch_visible(b))
        .collect();
    if candidates.is_empty() {
        candidates = data.branches.iter().filter(|b| !b.stale).collect();
    }
    candidates.sort_by(|a, b| {
        (
            a.stacked_on.is_some(),
            std::cmp::Reverse(a.last_timestamp),
            &a.name,
        )
            .cmp(&(
                b.stacked_on.is_some(),
                std::cmp::Reverse(b.last_timestamp),
                &b.name,
            ))
    });
    if let Some(branch) = candidates.first() {
        return Some(branch.name.clone());
    }
    if !data.trunk.commits.is_empty() {
        return Some(data.trunk.name.clone());
    }
    None
}

/// Folds in this screen's background answers; true while one is pending.
pub fn poll(s: &mut State) -> bool {
    let mut changed = false;
    if let Some(rx) = s.map.rx.take() {
        match rx.try_recv() {
            Ok(data) => {
                let first = s.map.data.is_none();
                s.map.data = Some(data);
                changed = true;
                let model = &mut s.map;
                model.ensure_selection();
                if first {
                    model.fit();
                }
            }
            Err(TryRecvError::Empty) => {
                s.map.rx = Some(rx);
            }
            Err(TryRecvError::Disconnected) => {}
        }
    }

    if s.screen == Screen::Map && !s.map.requested && s.map.data.is_none() {
        let locals: Vec<LocalSnap> = s
            .local
            .iter()
            .map(|b| LocalSnap {
                name: b.display().into_owned(),
                commit: b.commit.clone(),
                upstream: b
                    .upstream
                    .as_ref()
                    .map(|u| (u.remote.to_string_lossy().into_owned(), u.ahead, u.behind)),
            })
            .collect();
        let rx = s.spawn_read(move |repo| read_map(repo, locals));
        s.map.rx = Some(rx);
        s.map.requested = true;
        changed = true;
    }

    s.map.rx.is_some() || changed
}

// ------------------------------------------------------------------- layout

struct TrunkDraw {
    name: String,
    y: f32,
    head_x: f32,
    start_x: f32,
    /// Newest first, matching `Trunk.commits`.
    commits_x: Vec<f32>,
    selected: bool,
}

struct BranchDraw {
    index: usize,
    kind: Kind,
    stale: bool,
    fork: (f32, f32),
    start_x: f32,
    y: f32,
    head_x: f32,
    /// Newest first, matching `BranchView.commits`.
    commits_x: Vec<f32>,
    selected: bool,
}

struct PillDraw {
    name: String,
    x: f32,
    y: f32,
    trunk: bool,
    kind: Option<Kind>,
    selected: bool,
    agent: bool,
    days: Option<i64>,
    stacked_on: Option<String>,
    equals_upstream: Option<String>,
    width: f32,
}

struct Scene {
    width: f32,
    height: f32,
    trunk_y: f32,
    trunk_head_x: f32,
    trunk: Option<TrunkDraw>,
    branches: Vec<BranchDraw>,
    pills: Vec<PillDraw>,
}

fn est_pill_width(pill: &PillDraw) -> f32 {
    let mut w = 16.0 + pill.name.chars().count() as f32 * 6.8;
    if let Some(remote) = &pill.equals_upstream {
        w += 6.0 + (4 + remote.chars().count()) as f32 * 5.4;
    }
    if pill.agent {
        w += 6.0 + 8.0 * 5.6;
    }
    if let Some(days) = pill.days {
        w += 6.0 + format!("· {days} days").chars().count() as f32 * 5.6;
    }
    if let Some(parent) = &pill.stacked_on {
        w += 6.0 + (10 + parent.chars().count()) as f32 * 5.6;
    }
    w
}

/// The scene at the model's zoom, moved so its whole drawing sits inside
/// `width` × `height` with a margin, and centred when smaller than the pane.
/// The pane scrolls both ways, so nothing a branch draws is out of reach.
fn layout(data: &MapData, model: &Model) -> Scene {
    let mut scene = layout_at(data, model, model.scale);
    let (x0, y0, x1, y1) = bounds(&scene);
    let width = (x1 - x0 + 2.0 * MARGIN).max(CANVAS_W);
    let height = (y1 - y0 + 2.0 * MARGIN).max(CANVAS_H);
    let dx = (width - (x1 - x0)) / 2.0 - x0;
    let dy = (height - (y1 - y0)) / 2.0 - y0;
    translate(&mut scene, dx, dy);
    scene.width = width;
    scene.height = height;
    scene
}

/// Room around the drawing: a dot's halo and a pill's outline.
const MARGIN: f32 = 32.0;

/// The zoom at which the whole map fits the pane at the default window size,
/// never above 100%: Fit is for the map that does not fit.
///
/// Pills keep their size at every zoom while the lanes shrink, so one
/// measurement undershoots; a few rounds at the zoom it lands on converge.
fn fit_scale(data: &MapData, model: &Model) -> f32 {
    let mut scale: f32 = 1.0;
    for _ in 0..6 {
        let (x0, y0, x1, y1) = bounds(&layout_at(data, model, scale));
        let w = x1 - x0 + 2.0 * MARGIN;
        let h = y1 - y0 + 2.0 * MARGIN;
        let room = (CANVAS_W / w).min(CANVAS_H / h);
        if room >= 1.0 || scale <= MIN_SCALE {
            break;
        }
        scale = (scale * room * 0.98).max(MIN_SCALE);
    }
    scale.min(1.0)
}

const MIN_SCALE: f32 = 0.25;

/// The drawing's extent: every commit, fork and pill.
fn bounds(scene: &Scene) -> (f32, f32, f32, f32) {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut take = |x: f32, y: f32| {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    };
    if let Some(trunk) = &scene.trunk {
        take(trunk.start_x, trunk.y);
        take(trunk.head_x, trunk.y);
    }
    for b in &scene.branches {
        take(b.fork.0, b.fork.1);
        take(b.start_x, b.y);
        take(b.head_x, b.y);
    }
    for p in &scene.pills {
        take(p.x, p.y);
        take(p.x + p.width, p.y + PILL_H);
    }
    if x0 > x1 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    (x0, y0, x1, y1)
}

/// A pill's height, for the bounds: the row it draws is 22 points.
const PILL_H: f32 = 22.0;

fn translate(scene: &mut Scene, dx: f32, dy: f32) {
    scene.trunk_y += dy;
    scene.trunk_head_x += dx;
    if let Some(t) = &mut scene.trunk {
        t.y += dy;
        t.head_x += dx;
        t.start_x += dx;
        t.commits_x.iter_mut().for_each(|x| *x += dx);
    }
    for b in &mut scene.branches {
        b.fork = (b.fork.0 + dx, b.fork.1 + dy);
        b.start_x += dx;
        b.head_x += dx;
        b.y += dy;
        b.commits_x.iter_mut().for_each(|x| *x += dx);
    }
    for p in &mut scene.pills {
        p.x += dx;
        p.y += dy;
    }
}

fn layout_at(data: &MapData, model: &Model, scale: f32) -> Scene {
    let mut visible: Vec<usize> = data
        .branches
        .iter()
        .enumerate()
        .filter(|(_, b)| model.branch_visible(b))
        .map(|(i, _)| i)
        .collect();

    let trunk_rank: HashMap<&str, usize> = data
        .trunk
        .commits
        .iter()
        .enumerate()
        .map(|(i, c)| (c.sha.as_str(), i))
        .collect();
    match model.space_by {
        SpaceBy::Order => visible.sort_by(|&a, &b| {
            let ba = &data.branches[a];
            let bb = &data.branches[b];
            let ra = ba
                .fork
                .as_deref()
                .and_then(|s| trunk_rank.get(s).copied())
                .unwrap_or(usize::MAX);
            let rb = bb
                .fork
                .as_deref()
                .and_then(|s| trunk_rank.get(s).copied())
                .unwrap_or(usize::MAX);
            (ba.stacked_on.is_some(), ra, &ba.name).cmp(&(bb.stacked_on.is_some(), rb, &bb.name))
        }),
        SpaceBy::Date => visible.sort_by(|&a, &b| {
            let ba = &data.branches[a];
            let bb = &data.branches[b];
            (std::cmp::Reverse(ba.last_timestamp), &ba.name)
                .cmp(&(std::cmp::Reverse(bb.last_timestamp), &bb.name))
        }),
    }

    let trunk_y = CANVAS_H / 2.0;
    let mut lane_y: HashMap<usize, f32> = HashMap::new();
    for (pos, &idx) in visible.iter().enumerate() {
        let step = (pos / 2 + 1) as f32;
        let sign = if pos % 2 == 0 { -1.0 } else { 1.0 };
        lane_y.insert(idx, trunk_y + sign * step * LANE_GAP * scale);
    }

    let step = TRUNK_GAP * scale;
    let mut trunk_map: HashMap<String, f32> = HashMap::new();
    let mut trunk_commits_x = Vec::with_capacity(data.trunk.commits.len());
    for (i, c) in data.trunk.commits.iter().enumerate() {
        let x = TRUNK_HEAD_X - i as f32 * step;
        trunk_commits_x.push(x);
        trunk_map.insert(c.sha.clone(), x);
    }
    let trunk_head_x = TRUNK_HEAD_X;
    let trunk_start_x = trunk_commits_x.last().copied().unwrap_or(TRUNK_HEAD_X);
    let trunk_selected = model
        .selected
        .as_deref()
        .is_some_and(|s| s == data.trunk.name);

    let mut placed: Vec<Option<BranchDraw>> = (0..data.branches.len()).map(|_| None).collect();
    let mut remaining = visible.clone();
    for _ in 0..=data.branches.len() {
        let mut next = Vec::new();
        let mut progressed = false;
        for idx in remaining {
            let branch = &data.branches[idx];
            let y = lane_y[&idx];
            let fork = if let Some(fork_sha) = branch.fork.as_deref() {
                if let Some(x) = trunk_map.get(fork_sha) {
                    Some((*x, trunk_y))
                } else if let Some(parent_name) = branch.stacked_on.as_deref() {
                    data.branches
                        .iter()
                        .position(|b| b.name == parent_name)
                        .and_then(|p| {
                            let pdraw = placed.get(p).and_then(|o| o.as_ref())?;
                            let pos = data.branches[p]
                                .commits
                                .iter()
                                .position(|c| Some(c.sha.as_str()) == branch.fork.as_deref());
                            let x = pos
                                .map(|pos| pdraw.head_x - pos as f32 * TRUNK_GAP * scale)
                                .unwrap_or(pdraw.head_x);
                            Some((x, pdraw.y))
                        })
                } else {
                    None
                }
            } else {
                None
            };
            if let Some(fork) = fork {
                placed[idx] = Some(place_branch(idx, branch, fork, y, data, model, scale));
                progressed = true;
            } else if branch.stacked_on.is_none() || branch.fork.is_none() {
                // A root commit or a branch whose fork fell out of trunk's last
                // 40 commits: leave trunk at its oldest visible commit.
                placed[idx] = Some(place_branch(
                    idx,
                    branch,
                    (trunk_start_x, trunk_y),
                    y,
                    data,
                    model,
                    scale,
                ));
                progressed = true;
            } else {
                next.push(idx);
            }
        }
        remaining = next;
        if !progressed || remaining.is_empty() {
            break;
        }
    }
    // A cycle or a branch stacked on a branch that was filtered out: still
    // show it, leaving trunk at its oldest visible commit.
    for idx in remaining {
        let branch = &data.branches[idx];
        let y = lane_y[&idx];
        placed[idx] = Some(place_branch(
            idx,
            branch,
            (trunk_start_x, trunk_y),
            y,
            data,
            model,
            scale,
        ));
    }

    let mut branches = Vec::new();
    for &idx in &visible {
        if let Some(draw) = placed[idx].take() {
            branches.push(draw);
        }
    }

    let mut pills = Vec::new();
    if !data.trunk.commits.is_empty() {
        let mut pill = PillDraw {
            name: data.trunk.name.clone(),
            x: 0.0,
            y: trunk_y + 16.0 * scale,
            trunk: true,
            kind: None,
            selected: trunk_selected,
            agent: false,
            days: None,
            stacked_on: None,
            equals_upstream: data.trunk.equals_upstream.clone(),
            width: 0.0,
        };
        pill.width = est_pill_width(&pill);
        pill.x = (trunk_head_x - pill.width / 2.0).max(8.0);
        pills.push(pill);
    }
    for draw in &branches {
        let branch = &data.branches[draw.index];
        let mut pill = PillDraw {
            name: branch.name.clone(),
            x: draw.head_x,
            y: draw.y + 16.0 * scale,
            trunk: false,
            kind: Some(branch.kind),
            selected: draw.selected,
            agent: branch.kind == Kind::Agent,
            days: branch.stale.then_some(branch.age_days),
            stacked_on: branch.stacked_on.clone(),
            equals_upstream: None,
            width: 0.0,
        };
        pill.width = est_pill_width(&pill);
        pill.x = (draw.head_x - pill.width / 2.0).max(8.0);
        pills.push(pill);
    }

    let width = CANVAS_W;
    let height = CANVAS_H;

    Scene {
        width,
        height,
        trunk_y,
        trunk_head_x,
        trunk: if data.trunk.commits.is_empty() {
            None
        } else {
            Some(TrunkDraw {
                name: data.trunk.name.clone(),
                y: trunk_y,
                head_x: trunk_head_x,
                start_x: trunk_start_x,
                commits_x: trunk_commits_x,
                selected: trunk_selected,
            })
        },
        branches,
        pills,
    }
}

fn place_branch(
    index: usize,
    branch: &BranchView,
    fork: (f32, f32),
    y: f32,
    data: &MapData,
    model: &Model,
    scale: f32,
) -> BranchDraw {
    let start_x = fork.0 + FORK_END * scale;
    let n = branch.commits.len();
    let step = TRUNK_GAP * scale;
    let head_x = if n == 0 {
        start_x
    } else {
        start_x + step * (n - 1) as f32
    };
    let mut commits_x = Vec::with_capacity(n);
    for pos in 0..n {
        commits_x.push(head_x - step * pos as f32);
    }
    let selected = model.selected.as_deref().is_some_and(|s| s == branch.name);
    let _ = data;
    BranchDraw {
        index,
        kind: branch.kind,
        stale: branch.stale,
        fork,
        start_x,
        y,
        head_x,
        commits_x,
        selected,
    }
}

// ------------------------------------------------------------------ drawing

fn scene_shape(scene: &Scene, scale: f32) -> Shape {
    let mut shape = Shape::new();

    // Faint dot grid across the canvas.
    let mut gy = 11.0;
    while gy < scene.height {
        let mut gx = 11.0;
        while gx < scene.width {
            shape = shape.rect([gx - 0.75, gy - 0.75, 1.5, 1.5], t::line());
            gx += GRID_GAP;
        }
        gy += GRID_GAP;
    }

    if let Some(trunk) = &scene.trunk {
        shape = shape.line(
            [trunk.start_x, trunk.y],
            [trunk.head_x, trunk.y],
            3.0 * scale,
            LineCap::Round,
            t::label(),
        );
        for (i, x) in trunk.commits_x.iter().enumerate() {
            if i == 0 {
                continue;
            }
            shape = ring(shape, *x, trunk.y, 5.0 * scale, 2.5 * scale, t::label());
        }
        shape = circle(shape, trunk.head_x, trunk.y, 7.0 * scale, t::text());
        if trunk.selected {
            shape = outline_ring(
                shape,
                trunk.head_x,
                trunk.y,
                11.0 * scale,
                1.5 * scale,
                t::text(),
            );
        }
        let _ = &trunk.name;
    }

    for branch in &scene.branches {
        let color = if branch.stale {
            t::neutral()
        } else {
            branch.kind.color()
        };
        let (fx, fy) = branch.fork;
        let path = Path::new()
            .move_to([fx, fy])
            .cubic_to(
                [fx + FORK_OUT * scale, fy],
                [fx + FORK_OUT * scale, branch.y],
                [fx + FORK_END * scale, branch.y],
            )
            .line_to([branch.head_x, branch.y]);
        shape = shape.stroke_path(&path, 2.5 * scale, LineCap::Round, color);
        for (i, x) in branch.commits_x.iter().enumerate() {
            if i == 0 {
                continue;
            }
            shape = ring(shape, *x, branch.y, 5.0 * scale, 2.5 * scale, color);
        }
        shape = circle(shape, branch.head_x, branch.y, 7.0 * scale, color);
        if branch.selected {
            shape = outline_ring(
                shape,
                branch.head_x,
                branch.y,
                11.0 * scale,
                1.5 * scale,
                color,
            );
        }
    }
    shape
}

fn circle(shape: Shape, cx: f32, cy: f32, r: f32, color: Color) -> Shape {
    let path = Path::arc([cx, cy], r, 0.0, std::f32::consts::TAU).close();
    shape.fill_path(&path, color)
}

fn ring(shape: Shape, cx: f32, cy: f32, r: f32, width: f32, color: Color) -> Shape {
    let shape = circle(shape, cx, cy, r, t::bg());
    outline_ring(shape, cx, cy, r, width, color)
}

fn outline_ring(shape: Shape, cx: f32, cy: f32, r: f32, width: f32, color: Color) -> Shape {
    let path = Path::arc([cx, cy], r, 0.0, std::f32::consts::TAU).close();
    shape.stroke_path(&path, width, LineCap::Round, color)
}

// --------------------------------------------------------------------- body

pub fn body(s: &State) -> El {
    row()
        .key("map")
        .w_full()
        .h_full()
        .child(filters_rail(s))
        .child(canvas_pane(s))
        .child(detail_rail(s))
}

fn filters_rail(s: &State) -> El {
    let counts = s.map.data.as_ref().map(|data| {
        let mut kinds = [0usize; 4];
        let mut stale = 0usize;
        for b in &data.branches {
            if b.stale {
                stale += 1;
            } else {
                kinds[b.kind.index()] += 1;
            }
        }
        (kinds, stale)
    });
    let mut list = col().w_full().gap(2.0).px(16.0).py(16.0);
    list = list.child(el().pb(6.0).child(ui::section("Show")));
    for filter in Filter::ALL {
        let on = s.map.filter_on(filter);
        let count = match (filter, &counts) {
            (Filter::Stale, Some((_, stale))) => *stale,
            (Filter::Stale, None) => 0,
            (f, Some((kinds, _))) => kinds[kind_for_filter(f).index()],
            (_, None) => 0,
        };
        let dot = if filter == Filter::Stale {
            ui::ring(t::neutral(), 8.0)
        } else {
            ui::dot(kind_for_filter(filter).color(), 8.0)
        };
        let check = if on {
            el().size(14.0, 14.0)
                .radius(t::RADIUS_KEY)
                .fill(t::accent())
                .items_center()
                .justify_center()
                .child(ui::words("✓", t::small(), t::accent_ink()))
        } else {
            el().size(14.0, 14.0)
                .radius(t::RADIUS_KEY)
                .border(1.0, t::line_control())
        };
        list = list.child(
            row()
                .key(filter.key())
                .w_full()
                .py(5.0)
                .gap(9.0)
                .items_center()
                .radius(t::RADIUS_ROW)
                .hover_fill(t::row_on())
                .focusable(true)
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    s.map.toggle(filter);
                    s.map.ensure_selection();
                })
                .child(check)
                .child(dot)
                .child(
                    ui::words(filter.label(), t::body(), t::text_soft())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(ui::muted(count.to_string())),
        );
    }

    list = list.child(
        col()
            .w_full()
            .pt(18.0)
            .pb(6.0)
            .child(ui::section("Space by")),
    );
    let space_index = match s.map.space_by {
        SpaceBy::Order => 0,
        SpaceBy::Date => 1,
    };
    list = list.child(row().w_full().child(ui::segmented(
        "map-space",
        &["Order", "Date"],
        space_index,
        pick_space,
    )));

    let hint = |left: El, right: El| {
        row()
            .w_full()
            .h(24.0)
            .items_center()
            .gap(5.0)
            .child(left)
            .child(ui::spring())
            .child(right)
    };
    let hints = col()
        .w_full()
        .child(hint(
            ui::words("Drag onto branch", t::caption(), t::muted()),
            ui::words("rebase", t::caption(), t::muted()),
        ))
        .child(hint(
            row()
                .items_center()
                .gap(5.0)
                .child(ui::kbd("⌥"))
                .child(ui::words("drag", t::caption(), t::muted())),
            ui::words("merge", t::caption(), t::muted()),
        ))
        .child(hint(
            ui::words("Every drop", t::caption(), t::muted()),
            ui::words("Operations", t::caption(), t::accent_text()),
        ));

    ui::rail("map-left", RAIL_LEFT_W, true)
        .child(list.grow(0.0))
        .child(ui::spring())
        .child(el().px(16.0).pb(16.0).w_full().child(hints))
}

fn kind_for_filter(filter: Filter) -> Kind {
    match filter {
        Filter::Mine => Kind::Mine,
        Filter::Agent => Kind::Agent,
        Filter::Teammate => Kind::Teammate,
        Filter::OriginOnly => Kind::OriginOnly,
        Filter::Stale => Kind::Mine,
    }
}

fn pick_space(s: &mut State, i: usize) {
    s.map.space_by = if i == 1 {
        SpaceBy::Date
    } else {
        SpaceBy::Order
    };
}

fn canvas_pane(s: &State) -> El {
    let outer = el()
        .key("map-canvas")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .fill(t::bg());
    let Some(data) = &s.map.data else {
        return outer
            .items_center()
            .justify_center()
            .child(ui::muted("loading"));
    };
    let scene = layout(data, &s.map);
    let width = scene.width.max(10.0);
    let height = scene.height.max(10.0);
    let shape = scene_shape(&scene, s.map.scale);
    let mut content = el()
        .key("map-content")
        .size(width, height)
        .child(canvas(shape).absolute(0.0, 0.0).size(width, height));
    for pill in &scene.pills {
        content = content.child(pill_el(pill));
    }
    // One clip on both axes. `clip_x().clip_y()` is not that: the second
    // replaces the first and inherits its horizontal bounds from the window,
    // so the trunk drew under the filter rail.
    outer
        .clip_rounded(0.0)
        .child(
            el().key("map-viewport")
                .w_full()
                .h_full()
                .scroll_xy()
                .child(content),
        )
        .child(zoom_controls(s))
}

fn pill_el(pill: &PillDraw) -> El {
    let stale = pill.days.is_some();
    let border = if stale {
        t::neutral()
    } else {
        match pill.kind {
            Some(kind) => kind.color(),
            None => t::neutral(),
        }
    };
    let outline = match pill.kind {
        Some(Kind::Agent) if !stale => t::ai_line(),
        _ => t::accent_halo(),
    };
    let name_style = if pill.trunk {
        TextStyle {
            weight: 600.0,
            ..t::caption()
        }
    } else {
        t::caption()
    };
    let mut r = row()
        .key(format!("branch-{}", pill.name))
        .absolute(pill.x, pill.y)
        .h(22.0)
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(t::RADIUS_TAG)
        .fill(t::control())
        .border(1.0, border)
        .hover_fill(t::on())
        .focusable(true)
        .child(ui::words(
            pill.name.clone(),
            name_style,
            if pill.trunk {
                t::text_strong()
            } else if stale {
                t::muted()
            } else {
                t::text()
            },
        ));
    if let Some(remote) = &pill.equals_upstream {
        r = r.child(ui::words(format!("= {remote}"), t::caption(), t::muted()));
    }
    if pill.agent {
        r = r.child(ui::words("✦ Claude", t::caption(), t::ai()));
    }
    if let Some(days) = pill.days {
        r = r.child(ui::words(
            format!("· {} {}", days, if days == 1 { "day" } else { "days" }),
            t::caption(),
            t::muted(),
        ));
    }
    if let Some(parent) = &pill.stacked_on {
        r = r.child(ui::words(
            format!("stacked on {parent}"),
            t::caption(),
            t::muted(),
        ));
    }
    if pill.selected {
        r = r.outline(3.0, 0.0, outline);
    }
    if !pill.trunk {
        let name = pill.name.clone();
        r = r.on_press(move |s: &mut State, _tx: &mut Tx| {
            s.map.selected = Some(name.clone());
        });
    } else {
        let name = pill.name.clone();
        r = r.on_press(move |s: &mut State, _tx: &mut Tx| {
            s.map.selected = Some(name.clone());
        });
    }
    r
}

fn zoom_controls(s: &State) -> El {
    let level = format!("{:.0}%", s.map.scale * 100.0);
    row()
        .key("map-zoom")
        .pin(Some(16.0), None, None, Some(14.0))
        .gap(6.0)
        .px(6.0)
        .py(6.0)
        .items_center()
        .radius(t::RADIUS_CONTROL + 4.0)
        .fill(t::popover())
        .border(1.0, t::line_float())
        .child(
            Button::new("map-zoom-out", "−")
                .build()
                .w(30.0)
                .on_press(|s: &mut State, _tx: &mut Tx| s.map.zoom_by(-0.25)),
        )
        .child(
            el().key("map-zoom-level")
                .w(40.0)
                .items_center()
                .justify_center()
                .child(ui::words(level, t::caption(), t::muted())),
        )
        .child(
            Button::new("map-zoom-in", "+")
                .build()
                .w(30.0)
                .on_press(|s: &mut State, _tx: &mut Tx| s.map.zoom_by(0.25)),
        )
        .child(
            Button::new("map-fit", "Fit")
                .build()
                .on_press(|s: &mut State, _tx: &mut Tx| s.map.fit()),
        )
}

fn detail_rail(s: &State) -> El {
    let rail = ui::rail("map-detail", RAIL_RIGHT_W, false);
    let Some(data) = &s.map.data else {
        return rail.px(16.0).py(16.0).child(ui::muted("loading"));
    };
    let selected = s.map.selected.as_deref();
    let trunk_selected = selected.is_some_and(|n| n == data.trunk.name);
    let branch = selected.and_then(|name| data.branch(name).map(|(_, b)| b));

    if !trunk_selected && branch.is_none() {
        return rail
            .px(16.0)
            .py(16.0)
            .child(ui::muted("no branch selected"));
    }

    let stale_selected = branch.is_some_and(|b| b.stale);
    let (name, kind, dot_color, author, ahead, behind, commits) = if trunk_selected {
        let author = data
            .trunk
            .commits
            .first()
            .map(|c| c.author.clone())
            .unwrap_or_default();
        (
            data.trunk.name.clone(),
            Kind::Mine,
            t::neutral(),
            author,
            0u32,
            0u32,
            &data.trunk.commits,
        )
    } else {
        let branch = branch.expect("checked above");
        (
            branch.name.clone(),
            branch.kind,
            branch.kind.color(),
            branch.last_author.clone(),
            branch.ahead,
            branch.behind,
            &branch.commits,
        )
    };

    let mono_strong = TextStyle {
        weight: 600.0,
        ..t::mono()
    };
    let kind_label = if trunk_selected {
        "yours".to_string()
    } else {
        kind.fact().to_string()
    };
    let arrows = format!("↑{ahead} ↓{behind}");
    let facts = ui::facts(
        &[
            ("Author", ui::words(author, t::ui(), t::text()).truncate()),
            ("Kind", ui::words(kind_label, t::ui(), t::text())),
            (&data.trunk.name, ui::words(arrows, t::ui(), t::text())),
        ],
        70.0,
    );

    let mut commit_list = col().w_full().gap(2.0);
    for commit in commits.iter().take(10) {
        commit_list = commit_list.child(
            row()
                .w_full()
                .gap(10.0)
                .py(5.0)
                .items_center()
                .child(ui::mono_muted(commit.short.clone()))
                .child(
                    ui::words(commit.subject.clone(), t::ui(), t::text_soft())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }

    // The window reviews and works on a checkout, so a branch's actions go
    // through its desk: the worktree it is checked out in, if any.
    let desk = s.desks.iter().position(|d| d.name == name);
    let here = desk.is_some_and(|i| s.desks[i].here);
    let review = Button::new("map-review", "Review in chapters").primary();
    let review = match desk {
        Some(i) => review.build().on_press(move |s: &mut State, _tx: &mut Tx| {
            if !s.desks[i].here {
                s.switch_desk(i);
            }
            s.show(Screen::Review);
        }),
        None => review.unavailable("No checkout of this branch").build(),
    };
    let worktree = Button::new("map-worktree", "Open its worktree").keys("O");
    let worktree = match desk {
        Some(i) if !here => worktree
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.switch_desk(i);
                s.show(Screen::Changes);
            }),
        Some(_) => worktree.unavailable("This window's checkout").build(),
        None => worktree.unavailable("No worktree for this branch").build(),
    };
    let not_yet = "Not built yet";
    let actions = col()
        .w_full()
        .gap(6.0)
        .child(review.w_full())
        .child(
            Button::new("map-rebase", "Rebase onto…")
                .keys("R")
                .unavailable(not_yet)
                .build()
                .w_full()
                .justify_between(),
        )
        .child(
            Button::new("map-merge", format!("Merge into {}", data.trunk.name))
                .keys("M")
                .unavailable(not_yet)
                .build()
                .w_full()
                .justify_between(),
        )
        .child(worktree.w_full().justify_between())
        .child(
            Button::new("map-delete", "Delete branch")
                .unavailable(not_yet)
                .build()
                .w_full()
                .justify_between()
                .child(ui::words("undoable", t::small(), t::muted())),
        );

    let mark = if stale_selected {
        ui::ring(t::neutral(), 10.0)
    } else {
        ui::dot(dot_color, 10.0)
    };
    rail.px(16.0)
        .py(16.0)
        .child(
            row().w_full().gap(8.0).items_center().child(mark).child(
                ui::words(name, mono_strong, t::text_strong())
                    .grow(1.0)
                    .min_w(0.0)
                    .truncate(),
            ),
        )
        .child(el().w_full().pt(10.0).child(facts))
        .child(el().w_full().pt(18.0).child(ui::section("Commits")))
        .child(el().w_full().pt(8.0).child(commit_list))
        .child(el().w_full().pt(18.0).child(actions))
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn cv(
        sha: &str,
        _parent: Option<&str>,
        timestamp: i64,
        author: &str,
        subject: &str,
    ) -> CommitView {
        CommitView {
            sha: sha.to_string(),
            short: sha.chars().take(7).collect(),
            subject: subject.to_string(),
            author: author.to_string(),
            timestamp,
        }
    }

    fn raw(
        name: &str,
        kind: Kind,
        commits: Vec<CommitView>,
        fork: Option<&str>,
        behind: u32,
    ) -> RawBranch {
        RawBranch {
            name: name.to_string(),
            kind,
            commits,
            fork: fork.map(str::to_string),
            behind,
        }
    }

    #[test]
    fn classifies_branches_by_owner_and_remote() {
        assert_eq!(kind_for("agent/fix", true, None), Kind::Agent);
        assert_eq!(
            kind_for("claude/refactor", false, Some("origin")),
            Kind::Agent
        );
        assert_eq!(kind_for("topic", true, None), Kind::Mine);
        assert_eq!(kind_for("topic", false, Some("origin")), Kind::Teammate);
        assert_eq!(kind_for("topic", false, Some("upstream")), Kind::OriginOnly);
    }

    #[test]
    fn assembles_ages_stacking_and_order_relative_to_trunk() {
        let now = 1_000_000_000;
        let day = 86_400;
        let trunk = vec![
            cv("c3", Some("c2"), now - 100, "me", "tip"),
            cv("c2", Some("c1"), now - 200, "me", "middle"),
            cv("c1", None, now - 300, "me", "root"),
        ];
        let branch_a = raw(
            "a",
            Kind::Mine,
            vec![
                cv("b2", Some("b1"), now - 50, "me", "work"),
                cv("b1", Some("c1"), now - 60, "me", "start"),
            ],
            Some("c1"),
            2,
        );
        let stacked = raw(
            "agent/x",
            Kind::Agent,
            vec![cv("x1", Some("b2"), now - 10, "Claude", "agent work")],
            Some("b2"),
            0,
        );
        let old = raw(
            "old",
            Kind::Teammate,
            vec![cv("o1", Some("c2"), now - 41 * day, "them", "old work")],
            Some("c2"),
            1,
        );
        let data = assemble_map(
            "main",
            trunk,
            Some(("origin".into(), Some(0), Some(0))),
            vec![branch_a, stacked, old],
            now,
        );
        assert_eq!(data.trunk.equals_upstream.as_deref(), Some("origin"));
        let a = &data.branches[0];
        assert_eq!(a.ahead, 2);
        assert_eq!(a.behind, 2);
        assert!(!a.stale);
        assert_eq!(a.stacked_on, None);
        assert_eq!(a.last_author, "me");
        let x = &data.branches[1];
        assert_eq!(x.kind, Kind::Agent);
        assert_eq!(x.stacked_on.as_deref(), Some("a"));
        let o = &data.branches[2];
        assert!(o.stale);
        assert_eq!(o.age_days, 41);
        assert_eq!(o.kind, Kind::Teammate);
        assert_eq!(o.class(), Filter::Stale);
        assert_eq!(a.class(), Filter::Mine);
        assert_eq!(x.class(), Filter::Agent);
    }

    #[test]
    fn filters_hide_stale_by_default_and_pick_newest_trunk_branch() {
        let now = 1_000_000_000;
        let day = 86_400;
        let data = assemble_map(
            "main",
            vec![cv("t", None, now - 10, "me", "tip")],
            None,
            vec![
                raw(
                    "older",
                    Kind::Mine,
                    vec![cv("a1", Some("t"), now - 100, "me", "a")],
                    Some("t"),
                    0,
                ),
                raw(
                    "newer",
                    Kind::Agent,
                    vec![cv("b1", Some("t"), now - 20, "Claude", "b")],
                    Some("t"),
                    0,
                ),
                raw(
                    "stale-one",
                    Kind::Mine,
                    vec![cv("c1", Some("t"), now - 31 * day, "me", "c")],
                    Some("t"),
                    0,
                ),
            ],
            now,
        );
        let mut model = Model {
            data: Some(data.clone()),
            ..Model::default()
        };
        assert!(!model.show_stale);
        assert_eq!(default_selection(&data, &model).as_deref(), Some("newer"));
        assert!(model.branch_visible(&data.branches[1]));
        assert!(!model.branch_visible(&data.branches[2]));

        model.toggle(Filter::Stale);
        assert!(model.show_stale);
        assert!(model.branch_visible(&data.branches[2]));

        model.toggle(Filter::Agent);
        assert!(!model.branch_visible(&data.branches[1]));
        model.selected = Some("newer".into());
        model.ensure_selection();
        assert_eq!(model.selected.as_deref(), Some("older"));
    }

    #[test]
    fn lanes_alternate_above_and_below_and_stacked_branches_follow_their_parent() {
        let now = 1_000_000_000;
        let data = assemble_map(
            "main",
            vec![
                cv("t3", Some("t2"), now - 10, "me", "tip"),
                cv("t2", Some("t1"), now - 20, "me", "two"),
                cv("t1", None, now - 30, "me", "one"),
            ],
            None,
            vec![
                raw(
                    "a",
                    Kind::Mine,
                    vec![cv("a1", Some("t1"), now - 15, "me", "a")],
                    Some("t1"),
                    2,
                ),
                raw(
                    "b",
                    Kind::Mine,
                    vec![cv("b1", Some("t2"), now - 14, "me", "b")],
                    Some("t2"),
                    1,
                ),
                raw(
                    "c",
                    Kind::Agent,
                    vec![cv("c1", Some("a1"), now - 12, "Claude", "c")],
                    Some("a1"),
                    0,
                ),
            ],
            now,
        );
        let model = Model {
            data: Some(data.clone()),
            ..Model::default()
        };
        let scene = layout(&data, &model);
        let trunk_y = scene.trunk_y;
        let ys: Vec<f32> = scene
            .branches
            .iter()
            .map(|b| (b.y - trunk_y) / model.scale)
            .collect();
        // Order: b forks newest on trunk, then a (trunk) then c (stacked on a).
        assert_eq!(ys, vec![-100.0, 100.0, -200.0]);
        let c = scene
            .branches
            .iter()
            .find(|b| data.branches[b.index].name == "c")
            .unwrap();
        let a = scene
            .branches
            .iter()
            .find(|b| data.branches[b.index].name == "a")
            .unwrap();
        // c leaves from a's head commit, the commit it forks from.
        assert!((c.fork.0 - a.head_x).abs() < 0.001);
        assert!((c.fork.1 - a.y).abs() < 0.001);
    }
}
