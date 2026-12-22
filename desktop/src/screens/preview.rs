//! Push and Pull previews: what leaves or arrives before a sync runs, drawn
//! from background reads and cached until a write finishes or HEAD moves.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::Duration;

use gitten_app::panes::files::Entry;
use gitten_core::Commit;
use gitten_core::refs::{HeadState, Remote};
use gitten_core::sync::{self, PullKind, PushKind};
use rune::{Align, El, Side, Tx, col, row};

use crate::state::State;
use crate::tokens as t;
use crate::ui;

/// A popover's side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Push,
    Pull,
}

const LEAVE_DELAY: Duration = Duration::from_millis(140);

struct PushLoaded {
    /// Read only for a branch with no upstream: the push goes to
    /// [`sync::default_remote`], and that needs the list.
    remotes: Vec<Remote>,
    commits: Result<Vec<Commit>, String>,
}

struct PullLoaded {
    incoming: Result<Vec<Commit>, String>,
    conflicts: Result<Vec<String>, String>,
    /// Every path the incoming side changes since the merge base: git
    /// refuses a pull, a fast-forward included, that would overwrite one
    /// with local changes, conflict or not.
    touched: Result<Vec<String>, String>,
}

struct Cache<T> {
    key: String,
    rx: Option<Receiver<Result<T, String>>>,
    data: Option<Result<T, String>>,
}

impl<T> Default for Cache<T> {
    fn default() -> Self {
        Cache {
            key: String::new(),
            rx: None,
            data: None,
        }
    }
}

/// What this screen keeps between frames: which popover is open, whether the
/// pointer or focus is keeping it there, and the last reads.
#[derive(Default)]
pub struct Model {
    open: Option<Kind>,
    hover_button: [bool; 2],
    hover_popover: [bool; 2],
    focus_button: [bool; 2],
    push: Cache<PushLoaded>,
    pull: Cache<PullLoaded>,
    running: Option<Kind>,
    last_pending: usize,
}

impl Kind {
    fn index(self) -> usize {
        match self {
            Kind::Push => 0,
            Kind::Pull => 1,
        }
    }
}

/// Whether this side's popover is showing, for the trigger's halo.
pub fn is_open(s: &State, kind: Kind) -> bool {
    s.preview.open == Some(kind)
}

/// Hangs the hover, focus and halo wiring on a strip button.
pub fn wire(el: El, kind: Kind) -> El {
    el.on_hover_change(move |s: &mut State, inside, _tx: &mut Tx| {
        hover_button(s, kind, inside);
    })
    .hover_delays(Duration::ZERO, LEAVE_DELAY)
    .on_focus_change(move |s: &mut State, focused, _tx: &mut Tx| {
        focus_button(s, kind, focused);
    })
}

/// The open popover, if any, to hang off the strip.
pub fn overlay(s: &State) -> Option<El> {
    match s.preview.open? {
        Kind::Push => Some(push_preview(s)),
        Kind::Pull => Some(pull_preview(s)),
    }
}

pub fn hover_button(s: &mut State, kind: Kind, inside: bool) {
    let i = kind.index();
    if inside {
        s.preview.hover_button[i] = true;
        open(s, kind);
    } else {
        s.preview.hover_button[i] = false;
        maybe_close(s, kind);
    }
}

pub fn hover_popover(s: &mut State, kind: Kind, inside: bool) {
    let i = kind.index();
    if inside {
        s.preview.hover_popover[i] = true;
    } else {
        s.preview.hover_popover[i] = false;
        maybe_close(s, kind);
    }
}

pub fn focus_button(s: &mut State, kind: Kind, focused: bool) {
    let i = kind.index();
    if focused {
        s.preview.focus_button[i] = true;
        open(s, kind);
    } else {
        s.preview.focus_button[i] = false;
        maybe_close(s, kind);
    }
}

fn open(s: &mut State, kind: Kind) {
    s.preview.open = Some(kind);
    ensure(s, kind);
}

fn maybe_close(s: &mut State, kind: Kind) {
    let i = kind.index();
    if s.preview.open == Some(kind)
        && !s.preview.hover_button[i]
        && !s.preview.hover_popover[i]
        && !s.preview.focus_button[i]
    {
        s.preview.open = None;
    }
}

fn close(s: &mut State) {
    s.preview.open = None;
}

/// Folds in this screen's background answers; true while one is pending.
pub fn poll(s: &mut State) -> bool {
    let key = signature(s);
    let pending = s.pending_jobs;
    let mut changed = false;
    let mut waiting = false;
    {
        let m = &mut s.preview;
        if m.last_pending > 0 && pending == 0 {
            m.push = Cache::default();
            m.pull = Cache::default();
            changed = true;
        }
        if pending == 0 && s.loading == 0 {
            m.running = None;
        }
        m.last_pending = pending;
        if m.push.key != key && (m.push.rx.is_some() || m.push.data.is_some()) {
            m.push = Cache::default();
            changed = true;
        }
        if m.pull.key != key && (m.pull.rx.is_some() || m.pull.data.is_some()) {
            m.pull = Cache::default();
            changed = true;
        }
        drain_push(m, &mut changed, &mut waiting);
        drain_pull(m, &mut changed, &mut waiting);
    }
    if let Some(kind) = s.preview.open {
        ensure(s, kind);
        let has_rx = match kind {
            Kind::Push => s.preview.push.rx.is_some(),
            Kind::Pull => s.preview.pull.rx.is_some(),
        };
        waiting |= has_rx;
    }
    changed || waiting
}

fn drain_push(m: &mut Model, changed: &mut bool, waiting: &mut bool) {
    let mut answer = None;
    let mut lost = false;
    if let Some(rx) = &m.push.rx {
        match rx.try_recv() {
            Ok(a) => answer = Some(a),
            Err(TryRecvError::Empty) => *waiting = true,
            Err(TryRecvError::Disconnected) => lost = true,
        }
    }
    if let Some(answer) = answer {
        m.push.data = Some(answer);
        m.push.rx = None;
        *changed = true;
    } else if lost {
        m.push.data = Some(Err("preview read failed".into()));
        m.push.rx = None;
        *changed = true;
    }
}

fn drain_pull(m: &mut Model, changed: &mut bool, waiting: &mut bool) {
    let mut answer = None;
    let mut lost = false;
    if let Some(rx) = &m.pull.rx {
        match rx.try_recv() {
            Ok(a) => answer = Some(a),
            Err(TryRecvError::Empty) => *waiting = true,
            Err(TryRecvError::Disconnected) => lost = true,
        }
    }
    if let Some(answer) = answer {
        m.pull.data = Some(answer);
        m.pull.rx = None;
        *changed = true;
    } else if lost {
        m.pull.data = Some(Err("preview read failed".into()));
        m.pull.rx = None;
        *changed = true;
    }
}

/// What the cached reads depend on: HEAD's commit, the branch and its
/// upstream's ref and counts. A move of any of them makes the cache stale.
fn signature(s: &State) -> String {
    let head = match &s.head {
        Some(HeadState::Branch { name, commit }) => format!(
            "b:{}:{}",
            name.to_string_lossy(),
            commit.as_deref().unwrap_or("")
        ),
        Some(HeadState::Detached { commit }) => format!("d:{commit}"),
        None => "none".into(),
    };
    let branch = s.head_branch();
    let name = branch.map(|b| b.display().into_owned()).unwrap_or_default();
    let upstream = branch
        .and_then(|b| b.upstream.as_ref())
        .map(|u| {
            format!(
                "{}:{}:{:?}:{:?}",
                u.remote.to_string_lossy(),
                u.branch.to_string_lossy(),
                u.ahead,
                u.behind
            )
        })
        .unwrap_or_default();
    format!("{head}|{name}|{upstream}")
}

fn ensure(s: &mut State, kind: Kind) {
    let key = signature(s);
    let has_upstream = s.head_branch().and_then(|b| b.upstream.as_ref()).is_some();
    match kind {
        Kind::Push => {
            if s.preview.push.key == key
                && (s.preview.push.rx.is_some() || s.preview.push.data.is_some())
            {
                return;
            }
            s.preview.push = Cache::default();
            s.preview.push.key = key;
            // A new branch has no `@{u}` to count from. What it adds is what
            // its remote's default branch lacks; with no such ref there is
            // no honest list, and the popover shows none.
            let rx = s.spawn_read(move |repo| {
                if has_upstream {
                    let commits = repo.log_at(b"@{u}..HEAD", 50);
                    return Ok::<_, String>(PushLoaded {
                        remotes: Vec::new(),
                        commits,
                    });
                }
                let remotes = repo.remotes()?;
                let commits = match sync::default_remote(&remotes) {
                    Some(r) => {
                        repo.log_at(format!("refs/remotes/{}/HEAD..HEAD", r.name).as_bytes(), 50)
                    }
                    None => Ok(Vec::new()),
                };
                Ok(PushLoaded { remotes, commits })
            });
            s.preview.push.rx = Some(rx);
        }
        Kind::Pull => {
            if s.preview.pull.key == key
                && (s.preview.pull.rx.is_some() || s.preview.pull.data.is_some())
            {
                return;
            }
            s.preview.pull = Cache::default();
            s.preview.pull.key = key;
            if has_upstream {
                let rx = s.spawn_read(|repo| {
                    let incoming = repo.log_at(b"HEAD..@{u}", 50);
                    let conflicts = repo.merge_tree_conflicts(b"HEAD", b"@{u}");
                    let touched = repo.changed_paths(b"HEAD...@{u}");
                    Ok::<_, String>(PullLoaded {
                        incoming,
                        conflicts,
                        touched,
                    })
                });
                s.preview.pull.rx = Some(rx);
            } else {
                s.preview.pull.data = Some(Ok(PullLoaded {
                    incoming: Ok(Vec::new()),
                    conflicts: Ok(Vec::new()),
                    touched: Ok(Vec::new()),
                }));
            }
        }
    }
}

// ---------------------------------------------------------------- popovers

fn shell(kind: Kind, key: &str, anchor: &str) -> El {
    ui::floating(key)
        .anchored(anchor, Side::Bottom, Align::End, 6.0)
        .w(400.0)
        .px(16.0)
        .py(14.0)
        .hover_delays(Duration::ZERO, LEAVE_DELAY)
        .on_hover_change(move |s: &mut State, inside, _tx: &mut Tx| {
            hover_popover(s, kind, inside);
        })
        .on_escape(|s: &mut State, _tx: &mut Tx| close(s))
}

fn title_row(title: &str, target: Option<&str>) -> El {
    let mut r = row().w_full().items_center().gap(8.0).child(ui::words(
        title.to_string(),
        t::title(),
        t::text_strong(),
    ));
    if let Some(target) = target {
        r = r
            .child(ui::spring())
            .child(ui::words(target.to_string(), t::ui(), t::muted()));
    }
    r
}

/// The commits a push or pull would move, in a viewport of its own so a long
/// list scrolls instead of pushing the facts and command off the window.
/// `total` is the count the title names; the read stops at 50, and the rest
/// is said in one line rather than left for the reader to infer.
fn commits_list(commits: &[Commit], total: Option<u32>) -> El {
    let mut list = col().w_full().gap(5.0).pr(10.0);
    for c in commits {
        list = list.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(ui::mono_muted(c.short.clone()))
                .child(
                    ui::words(c.subject.clone(), t::ui(), t::text())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                ),
        );
    }
    if let Some(more) = total.and_then(|n| (n as usize).checked_sub(commits.len()))
        && more > 0
    {
        list = list.child(ui::muted(format!("{more} more")));
    }
    ui::bar(
        list.key("preview-commits")
            .scroll(Default::default())
            .max_h(COMMITS_MAX_H),
    )
}

/// Tall enough for about a dozen rows; past that the list scrolls.
const COMMITS_MAX_H: f32 = 280.0;

/// All sync controls share one guard, including the platform shortcut.
pub fn start(s: &mut State, kind: Kind) {
    if s.preview.running.is_some() {
        return;
    }
    let before = s.pending_jobs;
    match kind {
        Kind::Pull => super::changes::run(s, "repo.pull"),
        Kind::Push => super::changes::run(s, "repo.push"),
    }
    if s.pending_jobs > before {
        s.preview.running = Some(kind);
        // A local remote can finish before the next poll.
        s.preview.last_pending = s.pending_jobs;
    }
}

fn action(s: &State, kind: Kind, reason: Option<&str>) -> El {
    let (key, label) = match kind {
        Kind::Pull => ("pull-action", "Pull"),
        Kind::Push => ("push-action", "Push"),
    };
    // The label stays the verb, so the button always says what it does; why
    // it cannot is the hover text, beside the fact row that already says so.
    let (label, reason) = match s.preview.running {
        Some(Kind::Pull) => ("Pulling…", Some("pull running")),
        Some(Kind::Push) => ("Pushing…", Some("push running")),
        None => (label, reason),
    };
    if let Some(why) = reason {
        ui::Button::new(key, label)
            .primary()
            .unavailable(why)
            .build()
    } else {
        ui::Button::new(key, label)
            .primary()
            .build()
            .on_press(move |s: &mut State, _: &mut Tx| start(s, kind))
    }
}

fn lower(facts: El, action: El, command: El) -> El {
    col()
        .w_full()
        .border_sides([1.0, 0.0, 0.0, 0.0], t::line_float())
        .pt(10.0)
        .mt(12.0)
        .gap(10.0)
        .child(facts)
        .child(action)
        .child(command)
}

fn push_preview(s: &State) -> El {
    let root = shell(Kind::Push, "push-preview", "push");
    if !s.answered("branches") {
        return root
            .child(title_row("Push", None))
            .child(ui::muted("loading").mt(10.0));
    }
    let head = s.head_branch();
    let branch = head
        .map(|b| b.display().into_owned())
        .unwrap_or_else(|| "HEAD".into());
    let upstream = head.and_then(|b| b.upstream.as_ref());
    let loaded = s.preview.push.data.as_ref();
    let remotes = match loaded {
        Some(Ok(p)) => p.remotes.as_slice(),
        _ => &[],
    };
    let plan = match sync::push_plan(&branch, upstream, remotes) {
        Ok(plan) => plan,
        // A new branch's remote is the read's to say.
        Err(_) if loaded.is_none() => {
            return root
                .child(title_row("Push new branch", None))
                .child(ui::muted("loading").mt(10.0));
        }
        Err(why) => {
            let why = match loaded {
                Some(Err(error)) => error.clone(),
                _ => why.to_string(),
            };
            return root
                .child(title_row("Nowhere to push", None))
                .child(action(s, Kind::Push, Some("no remote")).mt(12.0))
                .child(ui::words(why, t::small(), t::warn()).mt(10.0));
        }
    };
    let command_text = plan.command();
    if plan.kind == PushKind::Nothing {
        return root
            .child(title_row("Nothing to push", None))
            .child(action(s, Kind::Push, Some("nothing to push")).mt(12.0))
            .child(ui::command("push-cmd", &command_text).mt(12.0));
    }
    let title = match (plan.kind, plan.ahead) {
        (PushKind::New, _) => "Push new branch".to_string(),
        (_, Some(n)) => format!("Push {}", ui::count(n as usize, "commit")),
        (_, None) => "Push".to_string(),
    };
    let mut root = root.child(title_row(&title, Some(&format!("→ {}", plan.target()))));
    match loaded {
        // The read counted against the upstream, which this push does not
        // touch.
        _ if plan.kind == PushKind::Elsewhere => {}
        Some(Ok(p)) => match &p.commits {
            Ok(list) => root = root.child(commits_list(list, plan.ahead).mt(10.0)),
            // No list for a new branch whose remote has no default branch.
            Err(_) if plan.kind == PushKind::New => {}
            Err(error) => {
                root = root.child(ui::words(error.clone(), t::small(), t::warn()).mt(10.0))
            }
        },
        Some(Err(error)) => {
            root = root.child(ui::words(error.clone(), t::small(), t::warn()).mt(10.0))
        }
        None => root = root.child(ui::muted("loading").mt(10.0)),
    }
    let mut rows: Vec<(&str, El)> = Vec::new();
    let kind_el = match plan.kind {
        PushKind::New => ui::ui("new branch"),
        PushKind::Diverged => ui::words("diverged · pull first", t::ui(), t::warn()),
        PushKind::Unknown => ui::words("upstream gone", t::ui(), t::warn()),
        PushKind::Elsewhere => ui::words(
            format!(
                "not its upstream · {}",
                plan.upstream.as_deref().unwrap_or("")
            ),
            t::ui(),
            t::warn(),
        ),
        PushKind::FastForward | PushKind::Nothing => ui::ui("fast-forward"),
    };
    rows.push(("Kind", kind_el));
    let changed = s.files.changed();
    if changed > 0 {
        rows.push((
            "Not included",
            ui::ui(ui::count(changed, "uncommitted file")),
        ));
    }
    root.child(lower(
        ui::facts(&rows, 110.0),
        action(
            s,
            Kind::Push,
            match plan.kind {
                PushKind::Diverged => Some("diverged"),
                PushKind::Unknown => Some("upstream gone"),
                PushKind::Nothing => Some("nothing to push"),
                _ if head.is_none() => Some("detached HEAD"),
                PushKind::FastForward | PushKind::New | PushKind::Elsewhere => None,
            },
        ),
        ui::command("push-cmd", &command_text),
    ))
}

fn pull_preview(s: &State) -> El {
    let mut root = shell(Kind::Pull, "pull-preview", "pull");
    if !s.answered("branches") {
        return root
            .child(title_row("Pull", None))
            .child(ui::muted("loading").mt(10.0));
    }
    let upstream = s.head_branch().and_then(|b| b.upstream.as_ref());
    let plan = sync::pull_plan(upstream);
    let command_text = plan.command();
    match plan.kind {
        PullKind::NoUpstream => {
            return root
                .child(title_row("Nothing to pull", None))
                .child(action(s, Kind::Pull, Some("no upstream")).mt(12.0));
        }
        PullKind::Nothing => {
            return root
                .child(title_row("Nothing to pull", None))
                .child(action(s, Kind::Pull, Some("nothing to pull")).mt(12.0))
                .child(ui::command("pull-cmd", &command_text).mt(12.0));
        }
        PullKind::FastForward | PullKind::Diverged | PullKind::Unknown => {}
    }
    let target = format!("← {}", plan.source);
    let title = match plan.behind {
        Some(n) => format!("Pull {}", ui::count(n as usize, "commit")),
        None => "Pull".to_string(),
    };
    root = root.child(title_row(&title, Some(&target)));
    let loaded = s.preview.pull.data.as_ref();
    let (incoming, conflicts) = match loaded {
        Some(Ok(p)) => (Some(&p.incoming), Some(&p.conflicts)),
        Some(Err(_)) => (None, None),
        None => (None, None),
    };
    match incoming {
        Some(Ok(list)) => root = root.child(commits_list(list, plan.behind).mt(10.0)),
        Some(Err(error)) => {
            root = root.child(ui::words(error.clone(), t::small(), t::warn()).mt(10.0))
        }
        None => root = root.child(ui::muted("loading").mt(10.0)),
    }
    let conflicts_el = match conflicts {
        Some(Ok(paths)) if paths.is_empty() => success("none", Some("git merge-tree")),
        Some(Ok(paths)) => conflict_paths(paths),
        Some(Err(error)) => ui::words(error.clone(), t::small(), t::warn()),
        None => ui::muted("loading"),
    };
    let touched = match loaded {
        Some(Ok(p)) => Some(&p.touched),
        _ => None,
    };
    let mut blocker = None;
    let uncommitted_el = match touched {
        Some(Ok(paths)) => {
            let uncommitted = s.files.rows().iter().filter_map(|row| match row {
                Entry::File(file) => Some(file.path_text.as_str()),
                Entry::Heading { .. } => None,
            });
            let blocked = sync::blocked(paths, uncommitted);
            if blocked > 0 {
                let why = format!("{} would block", ui::count(blocked, "file"));
                blocker = Some(why.clone());
                ui::words(why, t::ui(), t::warn())
            } else {
                success("kept", None)
            }
        }
        Some(Err(_)) => ui::muted("not checked"),
        None => ui::muted("loading"),
    };
    let rows = vec![
        (
            "Kind",
            match plan.kind {
                PullKind::Diverged => {
                    ui::words("diverged · not a fast-forward", t::ui(), t::warn())
                }
                PullKind::Unknown => ui::words("upstream gone", t::ui(), t::warn()),
                _ => ui::ui("fast-forward"),
            },
        ),
        ("Conflicts", conflicts_el),
        ("Uncommitted work", uncommitted_el),
    ];
    root.child(lower(
        ui::facts(&rows, 110.0),
        action(
            s,
            Kind::Pull,
            match plan.kind {
                PullKind::Diverged => Some("diverged"),
                PullKind::Unknown => Some("upstream gone"),
                PullKind::FastForward if loaded.is_none() => Some("loading"),
                PullKind::FastForward if !matches!(touched, Some(Ok(_))) => Some("not checked"),
                PullKind::FastForward => blocker.as_deref(),
                PullKind::Nothing | PullKind::NoUpstream => Some("nothing to pull"),
            },
        ),
        ui::command("pull-cmd", &command_text),
    ))
}

fn success(label: &str, extra: Option<&str>) -> El {
    let mut r = row()
        .gap(6.0)
        .items_center()
        .child(ui::words("✓", t::ui(), t::good()))
        .child(ui::words(label.to_string(), t::ui(), t::text()));
    if let Some(extra) = extra {
        r = r.child(ui::words(extra.to_string(), t::mono_small(), t::muted()));
    }
    r
}

fn conflict_paths(paths: &[String]) -> El {
    let mut c = col().w_full().min_w(0.0).gap(3.0).child(ui::words(
        ui::count(paths.len(), "file"),
        t::ui(),
        t::bad(),
    ));
    for path in paths {
        c = c.child(
            ui::words(path.clone(), t::mono_small(), t::text_soft())
                .min_w(0.0)
                .truncate(),
        );
    }
    c
}
