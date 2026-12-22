//! Map: every branch as a line leaving the main line where it forked, so the
//! stacking, the agent work, a teammate's work and what has gone stale read at
//! a glance. Left rail filters and ordering, canvas in the middle, the
//! selected branch's facts and actions on the right.

use std::cell::{Ref, RefCell};
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::acquire::branch_map;
use gitten_core::agent::{Agents, Identity};
use gitten_core::branchmap::{BranchView, Filter, Kind, LocalSnap, MapData, default_selection};
use gitten_core::branchmap::{Group, ListRow, Sort, matches};
use gitten_core::desks::BranchRow;
use gitten_core::host::Host;
use gitten_core::refs::Target;
use rune::tok::TextStyle;
use rune::{Color, El, LineCap, Path, ScrollPos, Shape, Tx, canvas, col, el, row};
use rune::{GrowthSpec, Key, KeyEvent, TextEdit, text_input};

use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button};

const TRUNK_GAP: f32 = 55.0;
const LANE_GAP: f32 = 100.0;
const FORK_OUT: f32 = 30.0;
const FORK_END: f32 = 60.0;
const CANVAS_W: f32 = 920.0;
const CANVAS_H: f32 = 854.0;
const TRUNK_HEAD_X: f32 = 620.0;
const GRID_GAP: f32 = 22.0;

// -------------------------------------------------------------------- inks

fn kind_color(kind: &Kind) -> Color {
    match kind {
        Kind::Mine => t::accent(),
        Kind::Agent => t::ai(),
        Kind::Teammate => t::teammate(),
        Kind::OriginOnly { .. } => t::neutral(),
    }
}

fn filter_color(filter: Filter) -> Color {
    match filter {
        Filter::Mine => t::accent(),
        Filter::Agent => t::ai(),
        Filter::Teammate => t::teammate(),
        Filter::Merged | Filter::OriginOnly | Filter::Stale => t::neutral(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceBy {
    Order,
    Date,
}

// ------------------------------------------------------------------- model

/// What this screen keeps between frames. Its loads and selection live
/// here, not in `State`.
pub struct Model {
    opening: Option<String>,
    now: i64,
    search: TextEdit,
    query: String,
    list: bool,
    group: Group,
    sort: Sort,
    reverse: bool,
    closed: std::collections::HashSet<String>,
    rows: Vec<ListRow>,
    version: u64,
    counts: [usize; 6],
    show_merged: bool,
    reveal: bool,
    rx: Option<Receiver<MapData>>,
    requested: bool,
    /// The branches the map was last read from, and `State::refreshes` when
    /// they were compared: a refresh that moved none of them draws nothing
    /// new.
    locals: Vec<LocalSnap>,
    refreshes: u64,
    data: Option<MapData>,
    scene: RefCell<Option<(SceneKey, Scene)>>,
    /// The configured agent's identity, resolved from the host once per
    /// distinct (ask, notes, registry) — the pill labels an agent branch
    /// with it, and resolving it per frame would allocate per frame.
    agent: RefCell<Option<AgentCache>>,
    view: View,
    pub show_mine: bool,
    pub show_agent: bool,
    pub show_teammate: bool,
    pub show_origin: bool,
    pub show_stale: bool,
    pub space_by: SpaceBy,
    pub selected: Option<String>,
    pub scale: f32,
    /// The Show filters folded away to their heading.
    pub show_collapsed: bool,
    /// The Space by control folded away to its heading.
    pub space_collapsed: bool,
    /// The detail rail's Commits folded away to its heading.
    pub commits_collapsed: bool,
    /// Both side panes: the filters rail on the left, the branch-detail
    /// rail on the right.
    pub panes: ui::SidePanes,
}

/// Where this screen's panes live in `State`, for the shared drag and
/// toggle handlers in [`crate::ui`].
pub fn panes_of(s: &mut State) -> &mut ui::SidePanes {
    &mut s.map.panes
}

impl Default for Model {
    fn default() -> Self {
        Model {
            opening: None,
            now: 0,
            search: TextEdit::new(""),
            query: String::new(),
            list: false,
            group: Group::Ticket,
            sort: Sort::Name,
            reverse: false,
            closed: Default::default(),
            rows: vec![],
            version: 0,
            counts: [0; 6],
            show_merged: false,
            reveal: false,
            requested: false,
            locals: Vec::new(),
            refreshes: 0,
            rx: None,
            data: None,
            scene: RefCell::default(),
            agent: RefCell::default(),
            view: View {
                origin: [0.; 2],
                size: [CANVAS_W, CANVAS_H],
            },
            show_mine: true,
            show_agent: true,
            show_teammate: true,
            show_origin: true,
            show_stale: false,
            space_by: SpaceBy::Order,
            selected: None,
            scale: 1.0,
            show_collapsed: false,
            space_collapsed: false,
            commits_collapsed: false,
            panes: ui::SidePanes::new(
                Some(ui::side_pane(
                    t::MAP_RAIL_LEFT_W,
                    t::MAP_RAIL_LEFT_MIN_W,
                    t::MAP_RAIL_LEFT_MAX_W,
                )),
                Some(ui::side_pane(
                    t::MAP_RAIL_RIGHT_W,
                    t::MAP_RAIL_RIGHT_MIN_W,
                    t::MAP_RAIL_RIGHT_MAX_W,
                )),
            ),
        }
    }
}

/// The host facts the configured agent identity was resolved from, beside
/// the identity: a cache hit is three comparisons, a miss re-resolves.
struct AgentCache {
    ask: Vec<String>,
    notes: Vec<String>,
    agents: Agents,
    identity: Identity,
}

#[derive(PartialEq)]
struct SceneKey {
    filters: [bool; 6],
    spacing: SpaceBy,
    scale: f32,
    selected: Option<String>,
    /// The configured agent's id and name: a config change that renames
    /// the agent re-lays the pills out under the new name.
    agent_id: String,
    agent_name: String,
}

// Keep a band on either side of the viewport so normal scrolling stays
// on Rune's live path. Rebuild only when crossing a band boundary.
const BAND: f32 = 256.;
#[derive(Clone, Copy)]
struct View {
    origin: [f32; 2],
    size: [f32; 2],
}

impl Model {
    /// Brings the cached configured-agent identity up to date with the
    /// host: resolved through core's registry only when the ask or notes
    /// command or the registry itself changed since the last resolve, so
    /// the per-frame path compares three fields and allocates nothing.
    fn ensure_agent(&self, host: &Host) {
        let mut cached = self.agent.borrow_mut();
        let stale = cached
            .as_ref()
            .is_none_or(|c| c.ask != host.ask || c.notes != host.notes || c.agents != host.agents);
        if stale {
            let command: &[String] = if host.ask.is_empty() {
                &host.notes
            } else {
                &host.ask
            };
            let mut identity = host.agents.resolve(command);
            if identity.name.is_empty() {
                identity = host.agents.resolve_name("claude");
            }
            *cached = Some(AgentCache {
                ask: host.ask.clone(),
                notes: host.notes.clone(),
                agents: host.agents.clone(),
                identity,
            });
        }
    }

    /// The configured agent identity, for the on-demand paths (Fit) that
    /// are not per frame; `scene` reads the cache under its borrow instead.
    fn agent_identity(&self, host: &Host) -> Identity {
        self.ensure_agent(host);
        self.agent.borrow().as_ref().unwrap().identity.clone()
    }

    fn scene(&self, data: &MapData, host: &Host) -> Ref<'_, Scene> {
        let filters = [
            self.show_mine,
            self.show_agent,
            self.show_teammate,
            self.show_origin,
            self.show_stale,
            self.show_merged,
        ];
        // The identity the pills carry, resolved once per distinct host
        // config (see `ensure_agent`); the scene key holds its id and
        // name so a changed agent re-lays the pills out. Read under the
        // cache's borrow: cloning it here would allocate per frame.
        self.ensure_agent(host);
        let agent = self.agent.borrow();
        let identity = &agent.as_ref().unwrap().identity;
        let mut cache = self.scene.borrow_mut();
        if !cache.as_ref().is_some_and(|(k, _)| {
            k.filters == filters
                && k.spacing == self.space_by
                && k.scale == self.scale
                && k.selected == self.selected
                && k.agent_id == identity.id
                && k.agent_name == identity.name
        }) {
            *cache = Some((
                SceneKey {
                    filters,
                    spacing: self.space_by,
                    scale: self.scale,
                    selected: self.selected.clone(),
                    agent_id: identity.id.clone(),
                    agent_name: identity.name.clone(),
                },
                layout(data, self, &host.agents, identity),
            ));
        }
        drop(cache);
        drop(agent);
        Ref::map(self.scene.borrow(), |c| &c.as_ref().unwrap().1)
    }

    fn filter_on(&self, filter: Filter) -> bool {
        match filter {
            Filter::Mine => self.show_mine,
            Filter::Agent => self.show_agent,
            Filter::Teammate => self.show_teammate,
            Filter::OriginOnly => self.show_origin,
            Filter::Merged => self.show_merged,
            Filter::Stale => self.show_stale,
        }
    }

    fn toggle(&mut self, filter: Filter) {
        let slot = match filter {
            Filter::Mine => &mut self.show_mine,
            Filter::Agent => &mut self.show_agent,
            Filter::Teammate => &mut self.show_teammate,
            Filter::OriginOnly => &mut self.show_origin,
            Filter::Merged => &mut self.show_merged,
            Filter::Stale => &mut self.show_stale,
        };
        *slot = !*slot;
    }

    fn branch_visible(&self, b: &BranchView) -> bool {
        self.filter_on(b.class()) && matches(&b.name, &b.last_author, &self.query)
    }

    fn rebuild(&mut self) {
        self.version += 1;
        self.scene.take();
        self.query = self.search.text.trim().to_lowercase();
        self.counts = [0; 6];
        if let Some(data) = &self.data {
            for b in &data.branches {
                if matches(&b.name, &b.last_author, &self.query) {
                    self.counts[b.class().index()] += 1;
                }
            }
            self.rows = data.rows(
                |b| self.branch_visible(b),
                self.group,
                self.sort,
                self.reverse,
                &self.closed,
            );
        }
    }
    fn first_match(&mut self) {
        if let Some(data) = &self.data {
            let first = if self.list {
                self.rows.iter().find_map(|r| {
                    if let ListRow::Branch(i) = r {
                        Some(&data.branches[*i])
                    } else {
                        None
                    }
                })
            } else {
                data.branches.iter().find(|b| self.branch_visible(b))
            };
            self.selected = first.map(|b| b.name.clone());
            self.reveal = true;
        }
    }
    /// Turns the filters on when one of them hides the selected branch: a
    /// branch asked for by name is shown.
    fn unhide_selected(&mut self) {
        let hidden = self.selected.as_ref().is_some_and(|name| {
            self.data
                .as_ref()
                .and_then(|d| d.branch(name))
                .is_some_and(|(_, b)| !self.branch_visible(b))
        });
        if hidden {
            self.show_mine = true;
            self.show_agent = true;
            self.show_teammate = true;
            self.show_origin = true;
            self.show_stale = true;
            self.show_merged = true;
            self.rebuild();
        }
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
            if let Some((_, branch)) = data.branch(selected)
                && self.branch_visible(branch)
            {
                return;
            }
        }
        let selected = default_selection(data, |b| self.branch_visible(b)).filter(|name| {
            data.branch(name)
                .is_none_or(|(_, b)| self.branch_visible(b))
        });
        self.selected = selected;
    }

    fn zoom_by(&mut self, delta: f32) {
        self.scale = ((self.scale + delta).clamp(MIN_SCALE, 2.0) * 4.0).round() / 4.0;
    }

    /// Scales the whole map into the pane.
    fn fit(&mut self, host: &Host) {
        if let Some(data) = &self.data {
            self.scale = fit_scale(data, self, host);
            self.reveal = true;
        }
    }
}

/// Folds in this screen's background answers; true when something visible
/// changed.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.screen == Screen::Map && std::mem::take(&mut s.map.reveal) {
        let m = &s.map;
        if let Some(data) = &m.data {
            if m.list {
                let index = m
                    .rows
                    .iter()
                    .position(|r| match r {
                        ListRow::Branch(i) => Some(&data.branches[*i].name) == m.selected.as_ref(),
                        _ => false,
                    })
                    .unwrap_or(0);
                tx.scroll_to_instant("map-list", 0., (index as f32 * 32. - 160.).max(0.));
            } else {
                let scene = m.scene(data, &s.host);
                if let Some(p) = scene
                    .pills
                    .iter()
                    .find(|p| Some(&p.name) == m.selected.as_ref())
                    .or(scene.pills.first())
                {
                    tx.scroll_to_instant(
                        "map-viewport",
                        (p.x - m.view.size[0] * 0.45).max(0.),
                        (p.y - m.view.size[1] * 0.5).max(0.),
                    );
                }
            }
        }
    }
    let mut changed = false;
    if let Some(rx) = s.map.rx.take() {
        match rx.try_recv() {
            Ok(data) => {
                let first = s.map.data.is_none();
                s.map.scene.take();
                s.map.data = Some(data);
                changed = true;
                let model = &mut s.map;
                model.rebuild();
                if first {
                    let head = match &s.head {
                        Some(gitten_core::refs::HeadState::Branch { name, .. }) => {
                            Some(name.to_string_lossy())
                        }
                        _ => None,
                    };
                    let data = model.data.as_ref().unwrap();
                    model.opening =
                        data.opening_branch(head.as_deref(), |b| model.branch_visible(b));
                    if model.selected.is_none() {
                        model.selected = model.opening.clone();
                    }
                    model.unhide_selected();
                    model.reveal = true;
                }
                // A branch asked for by name may be one the map does not
                // draw: its tip is on trunk. It stays selected while it is
                // still a branch.
                let undrawn = model.selected.as_ref().is_some_and(|name| {
                    model.data.as_ref().unwrap().branch(name).is_none()
                        && s.local.iter().any(|b| b.display() == name.as_str())
                });
                if !undrawn {
                    model.ensure_selection();
                }
            }
            Err(TryRecvError::Empty) => {
                s.map.rx = Some(rx);
            }
            Err(TryRecvError::Disconnected) => {}
        }
    }

    // The map is read from the local branches: not before they are in, and
    // again once a refresh brings different ones.
    let refreshed = s.map.refreshes != s.refreshes && s.loading == 0;
    if s.screen == Screen::Map
        && s.answered("branches")
        && s.map.rx.is_none()
        && (!s.map.requested || refreshed)
    {
        s.map.refreshes = s.refreshes;
        s.request_main_dirty();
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
        if s.map.requested && s.map.locals == locals {
            return changed;
        }
        s.map.locals = locals.clone();
        let trunk = s.trunk.clone().unwrap_or_else(|| "main".into());
        let now = gitten_app::clock::now();
        s.map.now = now;
        let bases = s.host.review_bases.clone();
        let rx = s.spawn_read(move |repo| branch_map(repo, locals, &trunk, now, &bases));
        s.map.rx = Some(rx);
        s.map.requested = true;
        changed = true;
    }

    changed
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
    path: Vec<[f32; 2]>,
    start_x: f32,
    y: f32,
    head_x: f32,
    /// Newest first, matching `BranchView.commits`.
    commits_x: Vec<f32>,
    selected: bool,
}

struct PillDraw {
    label: String,
    name: String,
    x: f32,
    y: f32,
    trunk: bool,
    kind: Option<Kind>,
    selected: bool,
    /// Whose work this branch is, when it is an agent's: the agent its
    /// name prefix names (`claude/…`), else the configured agent. `None`
    /// off agent branches.
    agent: Option<Identity>,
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
    let mut w = 16.0 + pill.label.chars().count() as f32 * 6.8;
    if let Some(remote) = &pill.equals_upstream {
        w += 6.0 + (4 + remote.chars().count()) as f32 * 5.4;
    }
    if let Some(agent) = &pill.agent {
        // The gap before the segment, its 12pt mark, a 4pt gap, the name.
        w += 6.0 + 12.0 + 4.0 + agent.name.chars().count() as f32 * 5.6;
    }
    if let Some(days) = pill.days {
        w += 6.0 + format!("· {days} days").chars().count() as f32 * 5.6;
    }
    if let Some(parent) = &pill.stacked_on {
        w += 6.0 + (10 + parent.chars().count()) as f32 * 5.6;
    }
    w
}

/// Whose work an agent branch is: the agent its name prefix names through
/// the registry (`claude/…` → Claude, whichever agent is configured),
/// else the configured agent — an `agent/…` branch names no agent of its
/// own. Resolved at layout, which is cached with the scene.
fn branch_agent(name: &str, agents: &Agents, configured: &Identity) -> Identity {
    let prefix = name.split('/').next().unwrap_or("");
    let by_prefix = agents.resolve_name(prefix);
    if by_prefix.known() {
        by_prefix
    } else {
        configured.clone()
    }
}

/// The scene at the model's zoom, moved so its whole drawing sits inside
/// `width` × `height` with a margin, and centred when smaller than the pane.
/// The pane scrolls both ways, so nothing a branch draws is out of reach.
fn layout(data: &MapData, model: &Model, agents: &Agents, agent: &Identity) -> Scene {
    let mut scene = layout_at(data, model, model.scale, agents, agent);
    let (x0, y0, x1, y1) = bounds(&scene);
    let width = (x1 - x0 + 2.0 * MARGIN).max(CANVAS_W);
    let height = (y1 - y0 + 2.0 * MARGIN).max(CANVAS_H);
    let dx = (width - (x1 - x0)) / 2.0 - x0;
    let dy = (height - (y1 - y0)) / 2.0 - y0;
    translate(&mut scene, dx, dy);
    // Let Rune flatten each cubic once, after Fit has settled.
    let scale = model.scale;
    for branch in &mut scene.branches {
        let (fx, fy) = branch.fork;
        let path = Path::new()
            .move_to([fx, fy])
            .cubic_to(
                [fx + FORK_OUT * scale, fy],
                [fx + FORK_OUT * scale, branch.y],
                [fx + FORK_END * scale, branch.y],
            )
            .line_to([branch.head_x, branch.y]);
        branch.path = path.subpaths.into_iter().next().unwrap().points;
    }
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
fn fit_scale(data: &MapData, model: &Model, host: &Host) -> f32 {
    let agents = &host.agents;
    let agent = model.agent_identity(host);
    let mut scale: f32 = 1.0;
    for _ in 0..6 {
        let (x0, y0, x1, y1) = bounds(&layout_at(data, model, scale, agents, &agent));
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

fn layout_at(
    data: &MapData,
    model: &Model,
    scale: f32,
    agents: &Agents,
    agent: &Identity,
) -> Scene {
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
    // Keep the opening branch beside trunk even when its fork is far back.
    if let Some(pos) = visible
        .iter()
        .position(|&i| Some(&data.branches[i].name) == model.opening.as_ref())
    {
        visible[..=pos].rotate_right(1);
    }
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
            label: data.trunk.name.clone(),
            name: data.trunk.name.clone(),
            x: 0.0,
            y: trunk_y + 16.0 * scale,
            trunk: true,
            kind: None,
            selected: trunk_selected,
            agent: None,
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
            label: branch.label.clone(),
            name: branch.name.clone(),
            x: draw.head_x,
            y: draw.y + 16.0 * scale,
            trunk: false,
            kind: Some(branch.kind.clone()),
            selected: draw.selected,
            agent: matches!(&branch.kind, Kind::Agent)
                .then(|| branch_agent(&branch.name, agents, agent)),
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
        kind: branch.kind.clone(),
        stale: branch.stale,
        fork,
        path: Vec::new(),
        start_x,
        y,
        head_x,
        commits_x,
        selected,
    }
}

// ------------------------------------------------------------------ drawing

fn scene_shape(scene: &Scene, scale: f32, view: View) -> Shape {
    let [x, y] = view.origin;
    let [w, h] = view.size;
    let detail = scale >= 0.5;
    let left = x - BAND;
    let top = y - BAND;
    let bottom = y + h + BAND * 2.;
    let right = x + w + BAND * 2.;
    let mut shape = Shape::new();

    // Faint dot grid across the canvas.
    // Preserve the grid phase as the visible band moves.
    let first = |v: f32| 11. + (v.max(0.) / GRID_GAP).floor() * GRID_GAP;
    let mut gy = first(top);
    while detail && gy < scene.height.min(bottom) {
        let mut gx = first(x - BAND);
        while gx < scene.width.min(right) {
            shape = shape.rect([gx - 0.75, gy - 0.75, 1.5, 1.5], t::line());
            gx += GRID_GAP;
        }
        gy += GRID_GAP;
    }

    if let Some(trunk) = &scene.trunk
        && (top..=bottom).contains(&trunk.y)
        && trunk.head_x >= left
        && trunk.start_x <= right
    {
        shape = shape.line(
            [trunk.start_x, trunk.y],
            [trunk.head_x, trunk.y],
            3.0 * scale,
            LineCap::Round,
            t::label(),
        );
        if detail {
            for (i, x) in trunk.commits_x.iter().enumerate() {
                if i == 0 || !(left..=right).contains(x) {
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
        }
        let _ = &trunk.name;
    }

    for branch in &scene.branches {
        // A cubic stays inside its control bounds. Keep forks crossing
        // the viewport even when neither endpoint is visible.
        let fy = branch.fork.1;
        if branch.head_x < left
            || branch.fork.0 > right
            || fy.max(branch.y) < top
            || fy.min(branch.y) > bottom
        {
            continue;
        }
        let color = if branch.stale {
            t::neutral()
        } else {
            kind_color(&branch.kind)
        };
        // Both axes are monotone. Include the segment straddling each
        // edge so clipping never introduces a visible cap.
        let points = &branch.path;
        let (lo, hi, sign) = if fy <= branch.y {
            (top, bottom, 1.)
        } else {
            (-bottom, -top, -1.)
        };
        let first = points
            .partition_point(|p| p[0] < left || sign * p[1] < lo)
            .saturating_sub(1);
        let end =
            (points.partition_point(|p| p[0] <= right && sign * p[1] <= hi) + 1).min(points.len());
        if end <= first + 1 {
            continue;
        }
        shape = shape.stroke_with(
            points[first..end].to_vec(),
            false,
            2.5 * scale,
            LineCap::Round,
            color,
        );
        if !detail || !(top..=bottom).contains(&branch.y) {
            continue;
        }
        for (i, x) in branch.commits_x.iter().enumerate() {
            if i == 0 || !(left..=right).contains(x) {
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
        .on_key(map_key)
        .w_full()
        .h_full()
        .child(filters_rail(s))
        .child(
            col()
                .grow(1.)
                .min_w(0.)
                .h_full()
                .child(toolbar(s))
                .child(if s.map.list { table(s) } else { canvas_pane(s) }),
        )
        .child(detail_rail(s))
}

fn filters_rail(s: &State) -> El {
    let field = text_input(&s.map.search, t::ui())
        .key("map-search")
        .on_edit(|s: &mut State| &mut s.map.search)
        .on_input_key(search_key)
        .on_input_change(|s: &mut State, _: &mut Tx| {
            s.map.rebuild();
            s.map.first_match();
        })
        .single_line()
        .label_static("Search branches")
        .placeholder("Search branches  ⌘F", t::muted())
        .color(t::text())
        .w_full()
        .min_w(0.);
    let mut list = col()
        .key("map-filters")
        .w_full()
        .gap(2.)
        .px(16.)
        .py(16.)
        .child(ui::map_field(field));
    list = list.child(
        row()
            .w_full()
            .gap(4.0)
            .pb(6.0)
            .items_center()
            .child(
                ui::disclosure("map-show-toggle", !s.map.show_collapsed)
                    .focusable(true)
                    .help(if s.map.show_collapsed {
                        "Expand"
                    } else {
                        "Fold"
                    })
                    .on_press(|s: &mut State, _tx: &mut Tx| {
                        s.map.show_collapsed = !s.map.show_collapsed;
                    }),
            )
            .child(ui::section("Show")),
    );
    for filter in Filter::ALL.into_iter().filter(|_| !s.map.show_collapsed) {
        let on = s.map.filter_on(filter);
        let count = s.map.counts[filter.index()];
        let dot = if filter == Filter::Stale {
            ui::ring(t::neutral(), 8.0)
        } else {
            ui::dot(filter_color(filter), 8.0)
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
                .fold_glide(t::motion::FOLD)
                .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
                .w_full()
                .py(5.0)
                .gap(9.0)
                .items_center()
                .radius(t::RADIUS_ROW)
                .hover_fill(t::row_on())
                .focusable(true)
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    s.map.toggle(filter);
                    s.map.rebuild();
                    s.map.reveal = true;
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

    let wrap = |rail: El| {
        ui::side_slot(
            &s.map.panes,
            panes_of,
            ui::Side::Left,
            "map-left-slot",
            "map-left-grip",
            "Resize filters",
            rail,
        )
    };
    if s.map.list {
        return wrap(ui::rail("map-left", s.map.panes.width(ui::Side::Left), true).child(list));
    }
    list = list.child(
        row()
            .w_full()
            .gap(4.0)
            .pt(18.0)
            .pb(6.0)
            .items_center()
            .child(
                ui::disclosure("map-space-toggle", !s.map.space_collapsed)
                    .focusable(true)
                    .help(if s.map.space_collapsed {
                        "Expand"
                    } else {
                        "Fold"
                    })
                    .on_press(|s: &mut State, _tx: &mut Tx| {
                        s.map.space_collapsed = !s.map.space_collapsed;
                    }),
            )
            .child(ui::section("Space by")),
    );
    if !s.map.space_collapsed {
        let space_index = match s.map.space_by {
            SpaceBy::Order => 0,
            SpaceBy::Date => 1,
        };
        list = list.child(
            row()
                .w_full()
                .fold_glide(t::motion::FOLD)
                .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
                .child(ui::segmented(
                    &s.pills,
                    "map-space",
                    &["Order", "Date"],
                    space_index,
                    pick_space,
                )),
        );
    }

    let hint = |label: &str, command: &str| {
        row()
            .w_full()
            .h(24.0)
            .items_center()
            .child(ui::words(label.to_string(), t::caption(), t::muted()))
            .child(ui::spring())
            .child(ui::kbd(&crate::keys::cap(s, "branches", command)))
    };
    let hints = col()
        .w_full()
        .child(hint("Merge branch", "branches.merge"))
        .child(hint("Rebase onto branch", "commits.rebase-onto"))
        .child(hint("Delete branch", "branches.delete"));

    wrap(
        ui::rail("map-left", s.map.panes.width(ui::Side::Left), true)
            .child(list.grow(0.0))
            .child(ui::spring())
            .child(el().px(16.0).pb(16.0).w_full().child(hints)),
    )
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
        .grow(1.)
        .min_h(0.)
        .w_full()
        .fill(t::bg());
    let Some(data) = &s.map.data else {
        return outer
            .items_center()
            .justify_center()
            .child(ui::muted("loading"));
    };
    let scene = s.map.scene(data, &s.host);
    let width = scene.width.max(10.0);
    let height = scene.height.max(10.0);
    let shape = scene_shape(&scene, s.map.scale, s.map.view);
    let mut content = el()
        .key("map-content")
        .size(width, height)
        .child(canvas(shape).absolute(0.0, 0.0).size(width, height));
    let view = s.map.view;
    let rows = view.origin[1] - BAND - 22.0..=view.origin[1] + view.size[1] + 2.0 * BAND;
    for pill in &scene.pills {
        // Keep the same focus targets and tab order even off screen. Only
        // materialise text and decoration near the viewport.
        let name = pill.name.clone();
        let target = row()
            .key(format!("branch-{}", pill.name))
            .absolute(pill.x, pill.y)
            .h(22.0)
            .focusable(true)
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.map.selected = Some(name.clone());
            });
        content = content.child(if rows.contains(&pill.y) {
            pill_el(target, pill)
        } else {
            target.w(est_pill_width(pill)).label(pill.name.clone())
        });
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
                .on_layout(|s: &mut State, r| s.map.view.size = [r[2], r[3]])
                .on_scroll_offset_state(|s: &mut State, pos: ScrollPos, tx: &mut Tx| {
                    let origin = pos.offset.map(|v| (v.max(0.) / BAND).floor() * BAND);
                    if s.map.view.origin == origin {
                        tx.live_only();
                    } else {
                        s.map.view.origin = origin;
                    }
                })
                .child(content),
        )
        .child(zoom_controls(s))
}

fn pill_el(target: El, pill: &PillDraw) -> El {
    let stale = pill.days.is_some();
    let border = if stale {
        t::neutral()
    } else {
        match &pill.kind {
            Some(kind) => kind_color(kind),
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
    let mut r = target
        .help(pill.name.clone())
        .px(8.0)
        .gap(6.0)
        .items_center()
        .radius(t::RADIUS_TAG)
        .fill(t::control())
        .border(1.0, border)
        .hover_fill(t::on())
        .child(ui::words(
            pill.label.clone(),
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
    if let Some(agent) = &pill.agent {
        r = r.child(
            row()
                .gap(4.0)
                .items_center()
                .child(ui::agent_mark(&agent.id, 12.0, t::ai()))
                .child(ui::words(agent.name.clone(), t::caption(), t::ai())),
        );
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
                .on_press(|s: &mut State, _tx: &mut Tx| s.map.fit(&s.host)),
        )
}

fn detail_rail(s: &State) -> El {
    let rail = ui::rail("map-detail", s.map.panes.width(ui::Side::Right), false);
    let wrap = |rail: El| {
        ui::side_slot(
            &s.map.panes,
            panes_of,
            ui::Side::Right,
            "map-detail-slot",
            "map-detail-grip",
            "Resize detail",
            rail,
        )
    };
    let Some(data) = &s.map.data else {
        return wrap(rail.px(16.0).py(16.0).child(ui::muted("loading")));
    };
    let selected = s.map.selected.as_deref();
    let trunk_selected = selected.is_some_and(|n| n == data.trunk.name);
    let branch = selected.and_then(|name| data.branch(name).map(|(_, b)| b));

    // A local branch whose tip is on trunk: nothing to draw, still a branch.
    let undrawn = match selected {
        Some(n) if !trunk_selected && branch.is_none() => s.local.iter().find(|b| b.display() == n),
        _ => None,
    };

    if !trunk_selected && branch.is_none() && undrawn.is_none() {
        return wrap(
            rail.px(16.0)
                .py(16.0)
                .child(ui::muted("no branch selected")),
        );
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
            &data.trunk.commits[..],
        )
    } else if let Some(local) = undrawn {
        let name = local.display().into_owned();
        let kind = gitten_core::branchmap::kind_for(&name, true, None);
        let color = kind_color(&kind);
        (name, kind, color, String::new(), 0, 0, &[][..])
    } else {
        let branch = branch.expect("checked above");
        (
            branch.name.clone(),
            branch.kind.clone(),
            kind_color(&branch.kind),
            branch.last_author.clone(),
            branch.ahead,
            branch.behind,
            &branch.commits[..],
        )
    };

    let mono_strong = TextStyle {
        weight: 600.0,
        ..t::mono()
    };
    let kind_label = if trunk_selected {
        "yours".to_string()
    } else {
        kind.fact().into_owned()
    };
    let arrows = gitten_core::refs::drift(ahead, behind).unwrap_or_else(|| "even".into());
    let kind_fact = ("Kind", ui::words(kind_label, t::ui(), t::text()));
    let facts = if undrawn.is_some() {
        ui::facts(
            &[
                kind_fact,
                (&data.trunk.name, ui::words("merged", t::ui(), t::text())),
            ],
            70.0,
        )
    } else {
        ui::facts(
            &[
                ("Author", ui::words(author, t::ui(), t::text()).truncate()),
                kind_fact,
                (&data.trunk.name, ui::words(arrows, t::ui(), t::text())),
            ],
            70.0,
        )
    };

    let mut commit_list = col().w_full().gap(2.0);
    for commit in commits.iter().take(10) {
        commit_list = commit_list.child(
            row()
                .w_full()
                .fold_glide(t::motion::FOLD)
                .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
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
    // Merging, rebasing and deleting are the branch HEAD is on and this one,
    // so each button says which way round it goes.
    let local = s.local.iter().find(|b| b.display() == name);
    let head = s.head_branch().map(|b| b.display().into_owned());
    let mut actions = col().w_full().gap(6.0).child(review.w_full());
    match desk {
        Some(i) if !here => {
            actions = actions.child(
                Button::new("map-worktree", "Open its worktree")
                    .build()
                    .w_full()
                    .on_press(move |s: &mut State, _tx: &mut Tx| {
                        s.switch_desk(i);
                        s.show(Screen::Changes);
                    }),
            );
        }
        Some(_) => {}
        None => {
            let row = BranchRow {
                display: name.clone(),
                target: match (local, name.split_once('/')) {
                    (None, Some((remote, branch))) => Target::Remote {
                        remote: remote.into(),
                        branch: branch.into(),
                    },
                    _ => Target::Local(name.as_str().into()),
                },
                open_path: None,
            };
            let checkout = if s.main_dirty {
                "Stash and check out"
            } else {
                "Check out"
            };
            let at = row.clone();
            actions = actions
                .child(
                    Button::new("map-checkout", checkout)
                        .build()
                        .w_full()
                        .on_press(move |s: &mut State, _tx: &mut Tx| s.checkout_branch(&at)),
                )
                .child(
                    Button::new("map-new-worktree", "New worktree")
                        .build()
                        .w_full()
                        .on_press(move |s: &mut State, _tx: &mut Tx| {
                            s.new_worktree_for_branch(&row)
                        }),
                );
        }
    }
    let verb = |key: &str, label: String, command: &'static str, refused: Option<&str>| {
        let button = Button::new(key, label).keys(crate::keys::cap(s, "branches", command));
        match refused {
            Some(why) => button.unavailable(why).build(),
            None => button
                .build()
                .on_press(move |s: &mut State, _tx: &mut Tx| branch_verb(s, command)),
        }
        .w_full()
        .justify_between()
    };
    let target = head.clone().unwrap_or_else(|| "HEAD".into());
    let refused = |command| refusal(s, &name, command);
    // Between a branch and itself there is nothing to offer.
    if !local.is_some_and(|b| b.head) {
        actions = actions
            .child(verb(
                "map-merge",
                format!("Merge into {target}"),
                "branches.merge",
                refused("branches.merge"),
            ))
            .child(verb(
                "map-rebase",
                format!("Rebase {target} onto this"),
                "commits.rebase-onto",
                refused("commits.rebase-onto"),
            ));
    }
    let actions = actions.child(verb(
        "map-delete",
        "Delete branch".into(),
        "branches.delete",
        refused("branches.delete"),
    ));

    let mark = if stale_selected {
        ui::ring(t::neutral(), 10.0)
    } else {
        ui::dot(dot_color, 10.0)
    };
    let rail = rail
        .px(16.0)
        .py(16.0)
        .child(
            row().w_full().gap(8.0).items_center().child(mark).child(
                ui::words(name, mono_strong, t::text_strong())
                    .wrap()
                    .grow(1.)
                    .min_w(0.),
            ),
        )
        .child(el().w_full().pt(10.0).child(facts));
    if undrawn.is_some() {
        return wrap(rail.child(el().w_full().pt(18.0).child(actions)));
    }
    let rail = rail.child(
        row()
            .w_full()
            .gap(4.0)
            .pt(18.0)
            .items_center()
            .child(
                ui::disclosure("map-commits-toggle", !s.map.commits_collapsed)
                    .focusable(true)
                    .help(if s.map.commits_collapsed {
                        "Expand"
                    } else {
                        "Fold"
                    })
                    .on_press(|s: &mut State, _tx: &mut Tx| {
                        s.map.commits_collapsed = !s.map.commits_collapsed;
                    }),
            )
            .child(ui::section("Commits")),
    );
    if s.map.commits_collapsed {
        wrap(rail.child(el().w_full().pt(18.0).child(actions)))
    } else {
        wrap(
            rail.child(el().w_full().pt(8.0).child(commit_list))
                .child(el().w_full().pt(18.0).child(actions)),
        )
    }
}

// -------------------------------------------------------------------- tests

/// Why a branch verb has nothing to do on `name`, when it has not.
fn refusal(s: &State, name: &str, command: &str) -> Option<&'static str> {
    let Some(branch) = s.local.iter().find(|b| b.display() == name) else {
        return Some("No local branch");
    };
    if command == "branches.delete" {
        return if s.trunk.as_deref() == Some(name) {
            Some("The default branch")
        } else if s.desks.iter().any(|d| d.name == name) {
            Some("Checked out")
        } else {
            None
        };
    }
    match s.head_branch() {
        None => Some("No branch checked out"),
        Some(_) if branch.head => Some("The branch checked out here"),
        Some(head) if head.commit == branch.commit => Some("Same commit"),
        Some(_) => None,
    }
}

/// Runs a shared branch verb on the selected branch: the verbs read the
/// branch model's cursor, so it goes there first.
fn branch_verb(s: &mut State, command: &str) {
    let Some(name) = s.map.selected.clone() else {
        return;
    };
    if let Some(why) = refusal(s, &name, command) {
        s.say_plain(why);
        return;
    }
    let target = s
        .local
        .iter()
        .find(|b| b.display() == name)
        .map(|b| Target::Local(b.name.clone()));
    if let Some(target) = target
        && s.branches.go_to_key(&target)
    {
        crate::notice::run(s, command);
    }
}

/// Selects a branch from outside the map, and brings it into view.
pub fn select(s: &mut State, name: String) {
    // Before the first read lands this only names the branch; the landing
    // does the rest.
    s.map.selected = Some(name);
    s.map.unhide_selected();
    s.map.reveal = s.map.data.is_some();
}

fn map_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if search_key(s, ev, tx) {
        return true;
    }
    if tx.text_focused() {
        return false;
    }
    let name = crate::keys::command(s, "branches", ev);
    let verb = ["branches.merge", "commits.rebase-onto", "branches.delete"]
        .into_iter()
        .find(|v| Some(*v) == name);
    let Some(verb) = verb else {
        return false;
    };
    branch_verb(s, verb);
    true
}

pub fn search_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('f') {
        tx.focus("map-search", true);
        return true;
    }
    if ev.key == Key::Escape && !s.map.search.text.is_empty() {
        s.map.search = TextEdit::new("");
        s.map.rebuild();
        s.map.ensure_selection();
        s.map.reveal = true;
        return true;
    }
    if ev.key == Key::Enter && tx.text_focused() {
        s.map.first_match();
        return true;
    }
    false
}
fn toolbar(s: &State) -> El {
    // Map has no shell strip, so its toolbar carries the pane toggles at
    // its two ends: filters ahead of the view segmented, detail at the
    // far right.
    let mut bar = row()
        .w_full()
        .px(12.)
        .py(6.)
        .gap(12.)
        .items_center()
        .child(ui::pane_toggle(
            &s.map.panes,
            panes_of,
            ui::Side::Left,
            "toggle-map-left",
            "Filters",
            "Toggle filters",
        ))
        .child(ui::segmented(
            &s.pills,
            "map-view",
            &["Map", "List"],
            s.map.list as usize,
            |s, i| {
                s.map.list = i == 1;
                s.map.reveal = true;
            },
        ));
    if s.map.list {
        bar = bar.child(ui::muted("Group")).child(ui::segmented(
            &s.pills,
            "map-group",
            &["None", "Ticket", "Author"],
            s.map.group as usize,
            |s, i| {
                s.map.group = [Group::None, Group::Ticket, Group::Author][i];
                s.map.closed.clear();
                s.map.rebuild();
            },
        ))
    }
    bar.child(ui::spring()).child(ui::pane_toggle(
        &s.map.panes,
        panes_of,
        ui::Side::Right,
        "toggle-map-detail",
        "Detail",
        "Toggle detail",
    ))
}
fn cell(e: El, i: usize) -> El {
    if i == 1 {
        e.grow(1.).min_w(0.)
    } else {
        e.w(t::MAP_COLUMNS[i])
    }
}
fn table(s: &State) -> El {
    let mut header = ui::map_row(false);
    for (i, (sort, title)) in [
        (Sort::Kind, "●"),
        (Sort::Name, "Branch"),
        (Sort::Author, "Author"),
        (Sort::Age, "Age"),
        (Sort::Ahead, "↑ / ↓"),
        (Sort::Stack, "Stacked on"),
    ]
    .into_iter()
    .enumerate()
    {
        let arrow = if s.map.sort != sort {
            ""
        } else if s.map.reverse {
            " ↓"
        } else {
            " ↑"
        };
        header = header.child(cell(
            row()
                .key(format!("map-sort-{sort:?}"))
                .h_full()
                .items_center()
                .hover_fill(t::row_on())
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.map.reverse = s.map.sort == sort && !s.map.reverse;
                    s.map.sort = sort;
                    s.map.rebuild();
                    tx.scroll_to_instant("map-list", 0., 0.);
                })
                .child(ui::muted(format!("{title}{arrow}"))),
            i,
        ));
    }
    col().w_full().grow(1.).min_h(0.).child(header).child(
        col()
            .key("map-list")
            .w_full()
            .grow(1.)
            .min_h(0.)
            .scroll(Default::default())
            .child(
                col()
                    .w_full()
                    .growth(GrowthSpec::default())
                    .virtual_rows::<State>(
                        s.map.rows.len(),
                        32.,
                        |s, i| match &s.map.rows[i] {
                            ListRow::Header(k, _) => format!("group-{k}").into(),
                            ListRow::Branch(j) => {
                                format!("branch-{}", s.map.data.as_ref().unwrap().branches[*j].name)
                                    .into()
                            }
                        },
                        list_row,
                    )
                    .virtual_rows_version(s.map.version),
            ),
    )
}
fn list_row(s: &State, i: usize) -> El {
    let m = &s.map;
    match &m.rows[i] {
        ListRow::Header(k, n) => {
            let key = k.clone();
            let folded = m.closed.contains(k);
            ui::map_row(false)
                .key(format!("group-{k}"))
                .on_press(move |s: &mut State, _: &mut Tx| {
                    if !s.map.closed.remove(&key) {
                        s.map.closed.insert(key.clone());
                    }
                    s.map.rebuild();
                })
                .child(ui::section(&format!(
                    "{}  {k}   {n}",
                    if folded { "▸" } else { "▾" }
                )))
        }
        ListRow::Branch(j) => {
            let b = &m.data.as_ref().unwrap().branches[*j];
            let name = b.name.clone();
            let mut r = ui::map_row(m.selected.as_ref() == Some(&name))
                .key(format!("branch-{name}"))
                .on_press(move |s: &mut State, _: &mut Tx| s.map.selected = Some(name.clone()))
                .child(cell(row().child(ui::dot(kind_color(&b.kind), 8.)), 0));
            for (i, value) in [
                b.name.clone(),
                b.last_author.clone(),
                gitten_core::time::ago(b.last_timestamp, m.now),
                format!("↑{} ↓{}", b.ahead, b.behind),
                b.stacked_on.clone().unwrap_or_default(),
            ]
            .into_iter()
            .enumerate()
            {
                r = r.child(cell(
                    ui::words(
                        value.clone(),
                        t::ui(),
                        if i == 0 { t::text() } else { t::text_soft() },
                    )
                    .truncate()
                    .help_when_truncated(value),
                    i + 1,
                ));
            }
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::branchmap::{CommitView, RawBranch, assemble_map};

    fn cv(
        sha: &str,
        _parent: Option<&str>,
        timestamp: i64,
        author: &str,
        subject: &str,
    ) -> CommitView {
        CommitView {
            sha: sha.to_string(),
            short: gitten_core::short_sha(sha).to_string(),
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
    fn a_pill_names_the_agent_its_branch_prefix_names() {
        let agents = Agents::builtin();
        let configured = agents.resolve(&["codex".into()]);
        // A `claude/…` branch is Claude's whoever is configured now.
        let claude = branch_agent("claude/refactor", &agents, &configured);
        assert_eq!(
            (claude.id.as_str(), claude.name.as_str()),
            ("claude", "Claude")
        );
        // An `agent/…` branch names no agent: the configured one answers.
        let other = branch_agent("agent/fix", &agents, &configured);
        assert_eq!((other.id.as_str(), other.name.as_str()), ("codex", "Codex"));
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
        assert_eq!(
            default_selection(&data, |b| model.branch_visible(b)).as_deref(),
            Some("newer")
        );
        assert!(model.branch_visible(&data.branches[1]));
        assert!(!model.branch_visible(&data.branches[2]));

        let host = gitten_core::host::Host::new();
        let lanes = model.scene(&data, &host).branches.as_ptr();
        model.view.origin[1] += BAND;
        assert_eq!(model.scene(&data, &host).branches.as_ptr(), lanes);
        assert_eq!(model.scene(&data, &host).branches.len(), 2);
        model.toggle(Filter::Stale);
        assert_eq!(model.scene(&data, &host).branches.len(), 3);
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
        let agents = Agents::builtin();
        let agent = agents.resolve_name("claude");
        let scene = layout(&data, &model, &agents, &agent);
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
