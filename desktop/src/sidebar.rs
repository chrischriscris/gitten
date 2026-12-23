//! The sidebar: every repository opened lately, its worktrees under it, and
//! what state each is in. It is how the window moves between them.
//!
//! What a worktree's line says is decided in `gitten_core::checkouts` and
//! read by `gitten_app::checkouts`. This keeps those answers fresh, a thread
//! per repository, and draws them. A repository is read once it is unfolded,
//! never before; one left folded costs nothing.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use gitten_app::checkouts::{self, Depth};
use gitten_app::clock;
use gitten_core::checkouts::{Checkout, IDLE_AFTER_DAYS, State as Standing, list};
use gitten_core::{refs, time};
use rune::{Color, El, Tx, col, el, icon, row};

use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui;

/// How long an answer stands before the worktrees in use are read again,
/// while the window is the one in front. Longer where reading takes longer,
/// so it never adds up to more than a small share of the machine.
const EVERY_S: f64 = 10.0;
const REST: f64 = 20.0;

/// Coming back to the window reads the idle ones too, this often at most.
const FULL_EVERY_S: f64 = 60.0;

pub struct Model {
    pub panes: ui::SidePanes,
    /// Room the window's own controls take at its top left. The view asks
    /// the frame for it and whatever is drawn there leaves it free.
    pub leading: Cell<f32>,
    /// The repositories unfolded, by root.
    unfolded: HashSet<PathBuf>,
    /// Those whose idle worktrees are unfolded too.
    idle_shown: HashSet<PathBuf>,
    trees: HashMap<PathBuf, Tree>,
    /// The repository the window was on at the last poll, and how many times
    /// it had been read by then.
    on: Option<(PathBuf, u64)>,
}

/// One repository's worktrees, as last read.
#[derive(Default)]
struct Tree {
    project: checkouts::Project,
    /// Goes up whenever `project` changes.
    version: u64,
    /// They have been read, and not only listed.
    read: bool,
    rx: Option<Receiver<(Option<checkouts::Project>, Duration)>>,
    /// Asked for while a read was under way: it starts when that one lands.
    again: Option<Depth>,
    /// The frame clock at which this is stale.
    stale_at: f64,
    full_at: f64,
}

impl Default for Model {
    fn default() -> Self {
        Model {
            panes: ui::SidePanes::new(
                Some(ui::side_pane(
                    t::SIDEBAR_W,
                    t::SIDEBAR_MIN_W,
                    t::SIDEBAR_MAX_W,
                )),
                None,
            ),
            leading: Cell::new(t::TITLEBAR_LEADING),
            unfolded: Default::default(),
            idle_shown: Default::default(),
            trees: Default::default(),
            on: None,
        }
    }
}

pub fn panes_of(s: &mut State) -> &mut ui::SidePanes {
    &mut s.sidebar.panes
}

/// Whether it is there to see: a window on no repository has none.
pub fn shows(s: &State) -> bool {
    s.project.is_some() && s.sidebar.panes.is_open(ui::Side::Left)
}

// ------------------------------------------------------------- the reads

/// Asks for `root`'s worktrees again.
fn ask(s: &mut State, root: &Path, depth: Depth, now: f64) {
    let here = s.here_bytes.clone();
    let tree = s.sidebar.trees.entry(root.to_path_buf()).or_default();
    if tree.rx.is_some() {
        if tree.again != Some(Depth::Everything) {
            tree.again = Some(depth);
        }
        return;
    }
    tree.again = None;
    // One in flight is not stale. Its landing sets the next.
    tree.stale_at = f64::INFINITY;
    if depth == Depth::Everything {
        tree.full_at = now;
    }
    // The worktree on screen is never left as it was, however idle.
    let known: Vec<Checkout> = tree
        .project
        .checkouts
        .iter()
        .filter(|c| c.path != here)
        .cloned()
        .collect();
    let at = root.to_path_buf();
    let lasting = s.host.review_bases.clone();
    let rx = s.spawn_read(move |_| {
        let began = Instant::now();
        let project = checkouts::read(&at, &lasting, &known, depth, clock::now());
        (project, began.elapsed())
    });
    if let Some(tree) = s.sidebar.trees.get_mut(root) {
        tree.rx = Some(rx);
    }
}

/// The repositories to keep read: those unfolded, and the one whose page is
/// showing.
fn watched(s: &State) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = s.sidebar.unfolded.iter().cloned().collect();
    if s.screen == Screen::Branches
        && let Some(root) = crate::screens::branches::root_of(s)
        && !all.contains(&root)
    {
        all.push(root);
    }
    all
}

/// Reads all of `root`'s worktrees again, now.
pub fn read_again(s: &mut State, root: &Path, tx: &mut Tx) {
    ask(s, root, Depth::Everything, tx.clock());
    tx.request_poll();
}

/// `root`'s worktrees as last read, and whether they were: before that, the
/// repository on screen has at least its listing.
pub fn checkouts<'a>(s: &'a State, root: &Path) -> (Cow<'a, [Checkout]>, bool) {
    match s.sidebar.trees.get(root).filter(|tree| tree.read) {
        Some(tree) => (Cow::Borrowed(&tree.project.checkouts), true),
        None if s.project.as_ref().is_some_and(|p| p.root == root) => (
            Cow::Owned(list(&s.worktrees, s.trunk.as_deref(), &[])),
            false,
        ),
        None => (Cow::Borrowed(&[]), false),
    }
}

/// What was last read of `root`, once it was, and a number that changes with
/// it.
pub fn read_of<'a>(s: &'a State, root: &Path) -> Option<(&'a checkouts::Project, u64)> {
    let tree = s.sidebar.trees.get(root).filter(|tree| tree.read)?;
    Some((&tree.project, tree.version))
}

/// Every poll. True when something it shows changed.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let Some(here) = s.project.as_ref().map(|p| p.root.clone()) else {
        return false;
    };
    let now = tx.clock();
    let mut changed = false;
    match &s.sidebar.on {
        Some((root, refreshes)) if *root == here => {
            if *refreshes != s.refreshes {
                s.sidebar.on = Some((here.clone(), s.refreshes));
                ask(s, &here, Depth::Active, now);
            }
        }
        _ => {
            s.sidebar.on = Some((here.clone(), s.refreshes));
            s.sidebar.unfolded.insert(here.clone());
            changed = true;
        }
    }
    let mut landed: Vec<(PathBuf, Option<Depth>)> = Vec::new();
    for (root, tree) in &mut s.sidebar.trees {
        let Some(rx) = &tree.rx else { continue };
        let answer = match rx.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Disconnected) => None,
            Err(TryRecvError::Empty) => continue,
        };
        tree.rx = None;
        tree.read = true;
        let took = answer.as_ref().map_or(0.0, |(_, took)| took.as_secs_f64());
        tree.stale_at = now + EVERY_S.max(took * REST);
        if let Some((Some(project), _)) = answer
            && tree.project != project
        {
            tree.project = project;
            tree.version += 1;
            changed = true;
        }
        landed.push((root.clone(), tree.again.take()));
    }
    for (root, again) in landed {
        if let Some(depth) = again {
            ask(s, &root, depth, now);
        }
    }
    let unfolded = watched(s);
    for root in unfolded {
        let Some(tree) = s.sidebar.trees.get(&root) else {
            // The page is read first: this runs a `git status` per worktree.
            if s.loading > 0 {
                continue;
            }
            ask(s, &root, Depth::Everything, now);
            continue;
        };
        if tree.rx.is_some() || !s.window_focused {
            continue;
        }
        if now >= tree.stale_at {
            ask(s, &root, Depth::Active, now);
        } else {
            tx.wake_at(tree.stale_at);
        }
    }
    changed
}

/// The window came to the front: whatever moved meanwhile was not watched.
pub fn focused(s: &mut State, now: f64) {
    let unfolded = watched(s);
    for root in unfolded {
        let old = s
            .sidebar
            .trees
            .get(&root)
            .is_none_or(|tree| now - tree.full_at >= FULL_EVERY_S);
        let depth = if old {
            Depth::Everything
        } else {
            Depth::Active
        };
        ask(s, &root, depth, now);
    }
}

// ----------------------------------------------------------- the presses

fn fold(set: &mut HashSet<PathBuf>, root: &Path) {
    if !set.remove(root) {
        set.insert(root.to_path_buf());
    }
}

/// Shows `path`, a worktree of the repository at `root`, from its top.
pub fn open(s: &mut State, root: &Path, path: &[u8], tx: &mut Tx) {
    if s.project.as_ref().is_some_and(|p| p.root == root) {
        s.open_desk(path);
        tx.request_poll();
    } else {
        crate::repos::open_checkout(s, crate::state::path_from_bytes(path), tx);
    }
}

// -------------------------------------------------------------- the look

/// The sidebar in its slot, before everything else in the window.
pub fn view(s: &State) -> El {
    let m = &s.sidebar;
    let rail = ui::rail("sidebar", m.panes.width(ui::Side::Left), true)
        .fill(t::sidebar())
        .child(top(s))
        .child(jump(s))
        .child(
            ui::bar(projects(s).grow(1.0).min_h(0.0).scroll(Default::default()))
                .grow(1.0)
                .min_h(0.0),
        )
        .child(foot(s));
    ui::side_slot(
        &m.panes,
        panes_of,
        ui::Side::Left,
        "sidebar-slot",
        "sidebar-grip",
        "Resize the sidebar",
        rail,
    )
}

/// The button that hides it, and brings it back from the header.
pub fn toggle(s: &State) -> El {
    ui::pane_toggle(
        &s.sidebar.panes,
        panes_of,
        ui::Side::Left,
        "toggle-sidebar",
        "Sidebar",
        "Toggle the sidebar",
    )
    .fill(Color::TRANSPARENT)
    .help_keys(["⌘B"])
}

fn top(s: &State) -> El {
    row()
        .key("sidebar-top")
        .w_full()
        .h(t::TITLEBAR_H)
        .shrink_by(0.0)
        .pl(s.sidebar.leading.get())
        .pr(10.0)
        .items_center()
        .window_drag()
        .child(ui::spring())
        // One toggle at a time: the header has its own while this is hidden.
        .children(shows(s).then(|| toggle(s)))
}

fn jump(s: &State) -> El {
    let open = crate::desks::is_open(s);
    row()
        .key("sidebar-jump")
        .w_full()
        .shrink_by(0.0)
        .px(10.0)
        .pb(10.0)
        .gap(2.0)
        .items_center()
        .child(ui::goto_field().grow(1.0).min_w(0.0))
        .child(
            ui::icon_button("desks-add", &ui::ICON_PLUS, open)
                .help("New worktree")
                .help_keys(["⌘T"])
                .label("Open a worktree or branch")
                .on_press(|s: &mut State, tx: &mut Tx| crate::desks::toggle(s, tx)),
        )
}

/// A repository as the list draws it.
struct Line<'a> {
    root: &'a Path,
    name: &'a str,
    worktrees: usize,
}

fn projects(s: &State) -> El {
    let here = s.project.as_ref();
    let mut lines: Vec<Line> = s
        .repos
        .rows
        .iter()
        .filter(|r| !r.missing && !r.found)
        .map(|r| Line {
            root: &r.root,
            name: &r.name,
            worktrees: r.worktrees,
        })
        .collect();
    // The list is read on a thread: until it answers, the one on screen.
    if let Some(p) = here.filter(|p| lines.iter().all(|l| l.root != p.root)) {
        lines.push(Line {
            root: &p.root,
            name: &p.name,
            worktrees: s.worktrees.iter().filter(|w| !w.bare).count(),
        });
    }
    // By name: the order they were opened in moves with every press here.
    lines.sort_by_cached_key(|l| (l.name.to_lowercase(), l.root));
    let now = clock::now();
    let mut out = col().key("projects").w_full().gap(1.0).px(8.0).pb(12.0);
    for line in &lines {
        out = project(s, out, line, now);
    }
    out
}

/// One repository: its heading, and its worktrees while it is unfolded.
fn project(s: &State, out: El, line: &Line, now: i64) -> El {
    let m = &s.sidebar;
    let on = s.project.as_ref().is_some_and(|p| p.root == line.root);
    let unfolded = m.unfolded.contains(line.root);
    let (rows, read) = checkouts(s, line.root);
    let rows: &[Checkout] = &rows;
    let count = match rows.len() {
        0 => line.worktrees,
        n => n,
    };
    let fold_root = line.root.to_path_buf();
    let shown = s.screen == Screen::Branches
        && crate::screens::branches::root_of(s).as_deref() == Some(line.root);
    let mut head = row()
        .key(format!("project:{}", line.root.display()))
        .w_full()
        .h(36.0)
        .shrink_by(0.0)
        .pl(3.0)
        .pr(10.0)
        .gap(9.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if shown {
            t::row_on()
        } else {
            Color::TRANSPARENT
        })
        .hover_fill(t::row_on())
        .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .child(
            ui::disclosure("project-fold", unfolded)
                .focusable(true)
                .help(if unfolded { "Fold" } else { "Expand" })
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.animated();
                    fold(&mut s.sidebar.unfolded, &fold_root);
                    tx.request_poll();
                }),
        )
        .child(tile(line.name))
        .child(
            ui::words(line.name.to_string(), t::ui_strong(), t::text_strong())
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if !unfolded {
        head = head.children(marks(rows));
    }
    let root = line.root.to_path_buf();
    head = head
        .child(ui::words(count.to_string(), t::caption(), t::muted()).shrink_by(0.0))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.color_motion(t::motion::EASE);
            crate::screens::branches::open(s, &root);
            tx.request_poll();
        });
    let mut out = out.child(head);
    if !unfolded {
        return out;
    }
    let is_here = |c: &Checkout| on && c.path == s.here_bytes;
    let mut idle = Vec::new();
    for c in rows {
        if is_here(c) || c.trunk {
            out = out.child(worktree(s, line.root, c, is_here(c), now));
        } else if !read {
            // Whether it is idle is not known yet: it waits, rather than
            // showing now and folding away a moment later.
        } else if c.idle(now) {
            idle.push(c);
        } else {
            out = out.child(worktree(s, line.root, c, false, now));
        }
    }
    if !idle.is_empty() {
        let shown = m.idle_shown.contains(line.root);
        out = out.child(idle_head(line.root, idle.len(), shown));
        if shown {
            for c in idle {
                out = out.child(worktree(s, line.root, c, false, now));
            }
        }
    }
    out.child(
        el().key(format!("project-gap:{}", line.root.display()))
            .h(2.0)
            .shrink_by(0.0),
    )
}

/// A repository's initial, where an app would have its icon.
fn tile(name: &str) -> El {
    let initial = name.chars().next().unwrap_or('?').to_uppercase();
    el().size(18.0, 18.0)
        .shrink_by(0.0)
        .radius(t::RADIUS_TAG)
        .items_center()
        .justify_center()
        .fill(t::chip())
        .child(ui::words(initial.to_string(), t::tile(), t::idle()))
}

/// What a folded repository holds, a dot for each kind.
fn marks(rows: &[Checkout]) -> Vec<El> {
    let has = |f: fn(&Checkout) -> bool| rows.iter().any(f);
    [
        (has(|c| c.operation.is_some()), t::warn()),
        (
            has(|c| c.agent() && matches!(c.state(), Standing::Edited(_))),
            t::ai(),
        ),
        (
            has(|c| !c.agent() && matches!(c.state(), Standing::Edited(_))),
            t::accent(),
        ),
    ]
    .into_iter()
    .filter(|(has, _)| *has)
    .map(|(_, color)| ui::dot(color, 7.0).shrink_by(0.0))
    .collect()
}

fn idle_head(root: &Path, count: usize, shown: bool) -> El {
    let key = format!("idle:{}", root.display());
    let root = root.to_path_buf();
    row()
        .key(key)
        .w_full()
        .h(32.0)
        .shrink_by(0.0)
        .pl(30.0)
        .pr(10.0)
        .gap(6.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .hover_fill(t::row_on())
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .child(ui::disclosure("idle-fold", shown))
        .child(ui::words(
            format!("Idle {IDLE_AFTER_DAYS}+ days"),
            t::ui(),
            t::muted(),
        ))
        .child(ui::spring())
        .child(ui::words(count.to_string(), t::caption(), t::muted()))
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.animated();
            fold(&mut s.sidebar.idle_shown, &root);
        })
}

/// The colour of the dot before a worktree's name.
pub fn dot(c: &Checkout, standing: Standing) -> Color {
    match standing {
        Standing::Stopped(_) => t::warn(),
        Standing::Edited(_) | Standing::Ahead(_) if c.agent() => t::ai(),
        Standing::Edited(_) | Standing::Ahead(_) => t::accent(),
        Standing::Calm => t::faint(),
    }
}

fn worktree(s: &State, root: &Path, c: &Checkout, here: bool, now: i64) -> El {
    // The one on screen says what the screen says, which is read as it
    // changes and not every few seconds.
    let live = here.then(|| live(s, c));
    let c = live.as_ref().unwrap_or(c);
    let standing = c.state();
    let dot = dot(c, standing);
    let on = here && Screen::VIEWS.contains(&s.screen);
    let (quiet, own) = c.name_parts();
    let own_color = match (on, standing) {
        (true, _) => t::text_strong(),
        (_, Standing::Calm) => t::text_soft(),
        _ => t::text(),
    };
    let mut name = row().grow(1.0).min_w(0.0).items_center();
    if !quiet.is_empty() {
        name = name.child(ui::words(quiet.to_string(), t::ui(), t::muted()).shrink_by(0.0));
    }
    let side = match (c.trunk, c.ahead) {
        (true, Some(n)) if n > 0 => Some(refs::ahead_text(n)),
        _ => c.when.map(|when| time::ago(when, now)),
    };
    let first = row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .items_center()
        .child(
            name.child(
                ui::words(own.to_string(), t::ui(), own_color)
                    .min_w(0.0)
                    .truncate(),
            ),
        )
        .children(side.map(|text| ui::words(text, t::caption(), t::muted()).shrink_by(0.0)));
    let detail = detail(c, standing);
    let tall = detail.is_some();
    let open_root = root.to_path_buf();
    let path = c.path.clone();
    let row = row()
        .key(format!("worktree:{}", String::from_utf8_lossy(&c.path)))
        .w_full()
        .min_w(0.0)
        .h(if tall { 53.0 } else { 32.0 })
        .px(10.0)
        .gap(9.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if on { t::row_on() } else { Color::TRANSPARENT })
        .hover_fill(if on { t::row_on() } else { t::row_hover() })
        .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .label(c.name.clone())
        .on_press(move |s: &mut State, tx: &mut Tx| open(s, &open_root, &path, tx))
        .child(ui::dot(dot, 8.0).shrink_by(0.0))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(first)
                .children(detail),
        );
    el().key(format!("place:{}", String::from_utf8_lossy(&c.path)))
        .w_full()
        .shrink_by(0.0)
        .pl(24.0)
        .child(row)
}

/// The worktree on screen, as last read, or as listed before that.
pub fn checkout(s: &State) -> Option<Checkout> {
    let root = &s.project.as_ref()?.root;
    let find = |all: &[Checkout]| all.iter().find(|c| c.path == s.here_bytes).cloned();
    s.sidebar
        .trees
        .get(root)
        .and_then(|tree| find(&tree.project.checkouts))
        .or_else(|| find(&list(&s.worktrees, s.trunk.as_deref(), &[])))
}

/// What the worktree on screen is called: its branch, also while a rebase has
/// it detached and the listing says only a sha.
pub fn here_name(s: &State) -> &str {
    let read = || {
        let tree = s.sidebar.trees.get(&s.project.as_ref()?.root)?;
        let c = tree
            .project
            .checkouts
            .iter()
            .find(|c| c.path == s.here_bytes)?;
        c.operation.is_some().then_some(c.name.as_str())
    };
    read().unwrap_or_else(|| s.here().map_or("", |d| d.name.as_str()))
}

/// `c` with this window's own count of what is changed in it.
fn live(s: &State, c: &Checkout) -> Checkout {
    let mut c = c.clone();
    c.name = here_name(s).to_string();
    if let Some(files) = s.changed_files() {
        c.uncommitted.get_or_insert_default().files = files;
    }
    if s.answered("files") {
        c.operation = s.operation;
    }
    c
}

/// The second line of a worktree with something to say.
fn detail(c: &Checkout, standing: Standing) -> Option<El> {
    let quiet = |text: String, color| ui::words(text, t::caption(), color).shrink_by(0.0);
    let line = row().w_full().min_w(0.0).gap(7.0).items_center().clip_x();
    let line = match standing {
        Standing::Calm => return None,
        Standing::Stopped(op) => {
            let left = match op.conflicts {
                0 => "no conflicts left".to_string(),
                n => ui::count(n, "conflict"),
            };
            let steps = op
                .steps
                .map_or(String::new(), |(at, of)| format!(" {at} of {of}"));
            let text = format!("{}{steps}, {left}", op.kind.word());
            line.child(quiet(text, t::warn()))
        }
        Standing::Ahead(n) => {
            let color = if c.agent() { t::ai() } else { t::muted() };
            line.child(quiet(ui::count(n as usize, "commit"), color))
        }
        Standing::Edited(u) => line
            .child(quiet(ui::count(u.files, "file"), t::muted()))
            .children((u.added > 0).then(|| quiet(format!("+{}", u.added), t::good())))
            .children((u.removed > 0).then(|| quiet(format!("−{}", u.removed), t::bad()))),
    };
    Some(if c.agent() {
        line.child(ui::spring()).child(quiet("✦".into(), t::ai()))
    } else {
        line
    })
}

/// The door to Settings, which a window on no repository has too.
pub fn settings(s: &State) -> El {
    ui::icon_button(
        "open-settings",
        &ui::ICON_GEAR,
        s.screen == Screen::Settings,
    )
    .help("Settings")
    .label("Settings")
    .on_press(|s: &mut State, tx: &mut Tx| {
        tx.color_motion(t::motion::EASE);
        crate::screens::settings::open(s, tx);
    })
}

/// The window's other screens, and when the repository last heard from its
/// remotes.
fn foot(s: &State) -> El {
    let to = |key, glyph, screen, name| {
        ui::icon_button(key, glyph, s.screen == screen)
            .help(name)
            .label(name)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.color_motion(t::motion::EASE);
                s.show(screen);
            })
    };
    let fetched = s
        .project
        .as_ref()
        .and_then(|p| s.sidebar.trees.get(&p.root)?.project.fetched)
        .map(|at| format!("fetched {}", time::ago(at, clock::now())));
    row()
        .key("sidebar-foot")
        .w_full()
        .h(46.0)
        .shrink_by(0.0)
        .px(10.0)
        .gap(2.0)
        .items_center()
        .child(settings(s))
        .children(s.project.as_ref().map(|p| {
            let root = p.root.clone();
            let on = s.screen == Screen::Branches;
            ui::icon_button("open-branches", &ui::ICON_BRANCH, on)
                .help("Branches")
                .label("Branches")
                .on_press(move |s: &mut State, _: &mut Tx| crate::screens::branches::open(s, &root))
        }))
        .child(to(
            "open-operations",
            &ui::ICON_OPERATIONS,
            Screen::Operations,
            "Operations",
        ))
        .child(
            ui::icon_button("repo", &ui::ICON_FOLDER, crate::repos::is_open(s))
                .help("Open a repository")
                .help_keys(["⌘O"])
                .label("Repositories")
                .on_press(|s: &mut State, tx: &mut Tx| crate::repos::toggle(s, tx)),
        )
        .child(ui::spring())
        .child(
            row()
                .key("fetch")
                .h(t::BUTTON_H)
                .shrink_by(0.0)
                .px(9.0)
                .gap(7.0)
                .items_center()
                .radius(t::RADIUS_CONTROL)
                .hover_fill(t::row_on())
                .focusable(true)
                .focus_ring(2.0, -2.0, t::accent())
                .help("Fetch")
                .label("Fetch")
                .children(fetched.map(|text| ui::words(text, t::caption(), t::idle())))
                .child(icon(&ui::ICON_FETCH, 15.0).color(t::idle()))
                .on_press(|s: &mut State, tx: &mut Tx| {
                    crate::desks::command(s, "repo.fetch", tx);
                }),
        )
}
