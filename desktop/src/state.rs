//! Everything the window knows: the repository, the shared pane models, which
//! screen is up, and the loads and writes in flight.
//!
//! Reads never run on the UI thread after launch: [`State::reload`] hands a
//! set of [`Reload`]s to a worker thread, and [`poll`] folds the answers in
//! as they land. Writes go through the shared job queue (`app::jobs`), and
//! every finished write asks for the reloads that could have gone stale.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

use gitten_app::act::SelectedCommit;
use gitten_app::cli::{Source, View};
use gitten_app::jobs::{Event as JobEvent, Runner, Submitter};
use gitten_app::panes::{branches, commits::Commits, files};
use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_app::{Exit, GitOpener, Opener, Startup};
use gitten_core::FileDiff;
use gitten_core::clipboard::CherryClipboard;
use gitten_core::differ::Overrides;
use gitten_core::host::Host;
use gitten_core::refs::{Branch, HeadState, Stash};
use gitten_core::source::DiffSource;
use gitten_core::worktrees::Worktree;
use gitten_git::Handle;
use rune::{TextEdit, Tx, Waker};

/// The screens of the design. Changes, Review and History are views of the
/// current desk (the segmented control in the strip); Map and Operations
/// span every desk (the icon buttons in the title bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    Changes,
    Review,
    History,
    Map,
    Operations,
}

impl Screen {
    /// Parses `--screen NAME`.
    pub fn parse(name: &str) -> Option<Screen> {
        Some(match name {
            "changes" => Screen::Changes,
            "review" => Screen::Review,
            "history" => Screen::History,
            "map" => Screen::Map,
            "operations" | "ops" => Screen::Operations,
            _ => return None,
        })
    }

    /// The three per-desk views, in the strip's order.
    pub const VIEWS: [Screen; 3] = [Screen::Changes, Screen::Review, Screen::History];

    pub fn view_index(self) -> Option<usize> {
        Self::VIEWS.iter().position(|v| *v == self)
    }
}

/// Whose a desk is, which sets its dot's colour and its screens' tint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskKind {
    /// The default branch: grey.
    Trunk,
    /// Yours: the accent.
    Mine,
    /// An agent's worktree (a branch under `agent/`): the AI hue.
    Agent,
}

/// One tab in the title bar: a checkout of this repository.
#[derive(Clone, Debug)]
pub struct Desk {
    /// The branch it holds, or the short sha when detached.
    pub name: String,
    /// Where its working tree is.
    pub path: PathBuf,
    pub kind: DeskKind,
    /// This window's own checkout.
    pub here: bool,
}

/// A popover hanging from the strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popover {
    Push,
    Sync,
}

/// The diff the main pane of Changes shows: the selected file's side.
pub struct ShownDiff {
    /// What it is a diff of, for staleness: a reload for another file that
    /// lands late is dropped.
    pub source: DiffSource,
    pub label: String,
    pub files: Vec<FileDiff>,
    /// The same files through core's syntax and intraline passes, coloured
    /// by the theme: what the rows draw.
    pub painted: Vec<crate::diff::File>,
}

/// A worker's answer, tagged with the wave it belongs to. A diff carries its
/// prepared form too, made on the worker, where the expensive passes belong.
type Landed = (
    u64,
    Reload,
    Result<Reloaded, String>,
    Option<gitten_core::prepared::Prepared>,
);

pub struct State {
    pub repo: Handle,
    pub repo_path: PathBuf,
    pub host: Host,
    /// The commit limit for History.
    pub limit: String,

    pub screen: Screen,
    pub desks: Vec<Desk>,

    pub files: files::Files,
    pub branches: branches::Branches,
    pub commits: Commits,
    pub head: Option<HeadState>,
    /// Local branches, with their upstreams' ahead/behind counts.
    pub local: Vec<Branch>,
    /// Which branch is trunk, per `gitten_core::refs::trunk`: review's base,
    /// the map's spine, the desk tab drawn as trunk.
    pub trunk: Option<String>,
    pub stashes: Vec<Stash>,
    pub diff: Option<ShownDiff>,

    /// The draft commit's title and body.
    pub summary: TextEdit,
    pub description: TextEdit,

    pub popover: Option<Popover>,

    /// Each screen's own state, owned by its module: a screen adds what it
    /// needs to its `Model`, never a field here.
    pub history: crate::screens::history::Model,
    pub review: crate::screens::review::Model,
    pub map: crate::screens::map::Model,
    pub operations: crate::screens::operations::Model,
    pub preview: crate::screens::preview::Model,
    /// One line of feedback: a finished write, a refusal, a question.
    pub notice: Option<String>,

    pub clipboard: CherryClipboard,
    pub rebase_base: Option<SelectedCommit>,
    pub arm: Option<(String, Vec<u8>)>,

    pub runner: Runner,
    pub submitter: Submitter,
    pub pending_jobs: usize,
    pub pending_commit: bool,

    /// The newest wave asked for, and per kind of read the wave its answer
    /// must come from: a files answer from before the last files request is
    /// stale, whatever else was asked for since.
    wave: u64,
    latest: std::collections::HashMap<&'static str, u64>,
    pub loading: usize,
    /// A write the reader asked for finished, so the files it moved should
    /// move on screen too. Rune applies a commit nothing in the window caused
    /// at once; this is what says the next files answer was caused.
    animate_files: bool,
    landed_tx: Sender<Landed>,
    landed_rx: Receiver<Landed>,
    waker: Option<Waker>,
}

/// What the command line asked for: the shared words (`commits [REPO]
/// [LIMIT]`, read by `gitten_app::cli` like every client's) and the screen
/// this window opens on.
pub struct Args {
    pub words: Vec<String>,
    pub screen: Screen,
}

impl Args {
    /// `--screen NAME` is this window's own flag. The words before the first
    /// other `--flag` are the shared command line; Rune's flags (`--snap`,
    /// `--scene`, `--script`…) come after them and are Rune's to read.
    pub fn parse() -> Result<Args, Exit> {
        let failed = |e: String| Exit::Failed(format!("gitten-desktop: {e}\n"));
        let mut argv: Vec<String> = std::env::args().skip(1).collect();
        let screen = match gitten_app::cli::take_value(&mut argv, "--screen").map_err(failed)? {
            Some(name) => {
                Screen::parse(&name).ok_or_else(|| failed(format!("no screen named {name:?}")))?
            }
            None => Screen::Changes,
        };
        let words = argv
            .into_iter()
            .take_while(|a| !a.starts_with("--") || a == "--help")
            .collect();
        Ok(Args { words, screen })
    }
}

impl State {
    /// Opens the repository and reads everything the first frame draws. The
    /// one synchronous read: after this, every load goes through
    /// [`State::reload`].
    pub fn open(args: Args) -> Result<State, Exit> {
        let startup = Startup::new("gitten-desktop", View::Commits)
            .theme("studio")
            .blurb("the desktop window")
            .extra(
                "  --screen NAME   open on changes, review, history, map or operations\n\
                 \x20 Rune's own flags (--snap, --scene, --script…) go after the rest.",
            )
            .args(args.words);
        let configured = startup.configure()?;
        let Source::Repo { path, arg: limit } = configured.source else {
            return Err(Exit::Failed(
                "gitten-desktop: the window opens a repository, not a patch or fixtures\n".into(),
            ));
        };
        let host = configured.host;
        crate::tokens::use_theme(&host.theme);
        let repo = configured
            .repo
            .ok_or_else(|| Exit::Failed("gitten-desktop: not a git repository\n".into()))?;
        let runner = Runner::new();
        let submitter = runner.submitter();
        let (landed_tx, landed_rx) = channel();
        let mut state = State {
            repo,
            repo_path: path,
            host,
            limit,
            screen: args.screen,
            desks: Vec::new(),
            files: files::Files::unavailable(),
            branches: branches::Branches::from_rows(Vec::new()),
            commits: Commits::new(Vec::new()),
            head: None,
            local: Vec::new(),
            trunk: None,
            stashes: Vec::new(),
            diff: None,
            summary: TextEdit::new(""),
            description: TextEdit::new(""),
            popover: None,
            history: Default::default(),
            review: Default::default(),
            map: Default::default(),
            operations: Default::default(),
            preview: Default::default(),
            notice: None,
            clipboard: CherryClipboard::new(),
            rebase_base: None,
            arm: None,
            runner,
            submitter,
            pending_jobs: 0,
            pending_commit: false,
            wave: 0,
            latest: Default::default(),
            loading: 0,
            animate_files: false,
            landed_tx,
            landed_rx,
            waker: None,
        };
        for reload in state.all_reloads() {
            let answer = refresh::load(&reload, &*state.repo, &state.host, &Overrides::default());
            let prepared = match &answer {
                Ok(Reloaded::Diff { files, .. }) => Some(crate::diff::prepare(files, &state.host)),
                _ => None,
            };
            state.land(reload, answer, prepared);
        }
        state.show_current_file();
        Ok(state)
    }

    /// Every read the window holds, as one wave.
    pub fn all_reloads(&self) -> Vec<Reload> {
        vec![
            Reload::Files { hunk_counts: true },
            Reload::Branches,
            Reload::Stashes,
            Reload::Worktrees {
                root: self.repo_path.clone(),
            },
            Reload::Commits {
                source: Source::Repo {
                    path: self.repo_path.clone(),
                    arg: self.limit.clone(),
                },
                log_of: None,
            },
        ]
    }

    /// Starts a wave: `reloads` run on a worker thread, and their answers
    /// land through [`poll`]. A newer wave makes every older answer stale.
    pub fn reload(&mut self, reloads: Vec<Reload>) {
        self.wave += 1;
        let wave = self.wave;
        for reload in &reloads {
            self.latest.insert(slot(reload), wave);
        }
        self.loading += reloads.len();
        let repo = self.repo.clone();
        let host = self.host.clone();
        let tx = self.landed_tx.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            for reload in reloads {
                let answer = refresh::load(&reload, &*repo, &host, &Overrides::default());
                let prepared = match &answer {
                    Ok(Reloaded::Diff { files, .. }) => Some(crate::diff::prepare(files, &host)),
                    _ => None,
                };
                if tx.send((wave, reload, answer, prepared)).is_err() {
                    return;
                }
                if let Some(wake) = &waker {
                    wake();
                }
            }
        });
    }

    /// Runs `read` against this repository on a worker thread. The answer
    /// comes back through the receiver, and the frame loop wakes when it
    /// lands: a screen keeps the receiver in its `Model` and drains it from
    /// its `poll`. The UI thread never waits on git.
    pub fn spawn_read<T: Send + 'static>(
        &self,
        read: impl FnOnce(&dyn gitten_git::Repo) -> T + Send + 'static,
    ) -> Receiver<T> {
        let (tx, rx) = channel();
        let repo = self.repo.clone();
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read(&*repo));
            if let Some(wake) = waker {
                wake();
            }
        });
        rx
    }

    /// Folds one answer into the models.
    fn land(
        &mut self,
        reload: Reload,
        answer: Result<Reloaded, String>,
        prepared: Option<gitten_core::prepared::Prepared>,
    ) {
        let loaded = match answer {
            Ok(loaded) => loaded,
            Err(error) => {
                self.notice = Some(error);
                return;
            }
        };
        match loaded {
            Reloaded::Files { prepared, .. } => self.files.replace(prepared),
            Reloaded::Branches {
                prepared,
                head,
                local,
                trunk,
                ..
            } => {
                self.branches.replace_rows(prepared.rows);
                self.head = head;
                self.local = local;
                if self.trunk != trunk {
                    self.trunk = trunk;
                    let trunk = self.trunk.as_deref();
                    for desk in &mut self.desks {
                        desk.kind = desk_kind(&desk.name, trunk);
                    }
                    sort_desks(&mut self.desks);
                }
            }
            Reloaded::Stashes { stashes, .. } => self.stashes = stashes,
            Reloaded::Worktrees {
                worktrees, here, ..
            } => self.desks = desks(&worktrees, &here, self.trunk.as_deref()),
            Reloaded::Commits { prepared, .. } => self.commits.replace_prepared(prepared),
            Reloaded::Diff { label, files } => {
                if let Reload::Diff { source } = reload {
                    let painted = prepared
                        .map(|p| crate::diff::paint(&p, &self.host.theme))
                        .unwrap_or_default();
                    self.diff = Some(ShownDiff {
                        source,
                        label,
                        files,
                        painted,
                    });
                }
            }
            _ => {}
        }
    }

    /// Asks for the diff of whichever file the files model has under its
    /// cursor, unless it is already the one shown.
    pub fn show_current_file(&mut self) {
        let Some(file) = self.files.current_file() else {
            self.diff = None;
            return;
        };
        let path = file.path.clone();
        // No merging view here yet, so a conflicted file shows its
        // working-tree side, markers and all.
        let source = match file.section {
            files::Section::Conflicts => DiffSource::Unstaged { path },
            section => section.source(path),
        };
        if self.diff.as_ref().is_some_and(|d| d.source == source) {
            return;
        }
        self.reload(vec![Reload::Diff { source }]);
    }

    /// The branch HEAD is on, when it is on one.
    pub fn head_branch(&self) -> Option<&Branch> {
        self.local.iter().find(|b| b.head)
    }

    /// The desk this window is on.
    pub fn here(&self) -> Option<&Desk> {
        self.desks.iter().find(|d| d.here)
    }

    /// Moves the window onto another desk: its checkout becomes the
    /// repository every screen reads, and everything shown is read again.
    /// Opening the handle is cheap and synchronous; the reads are a wave.
    pub fn switch_desk(&mut self, index: usize) {
        let Some(desk) = self.desks.get(index).cloned() else {
            return;
        };
        if desk.here {
            self.show(Screen::Changes);
            return;
        }
        let repo = GitOpener.open(&desk.path);
        self.repo = repo;
        self.repo_path = desk.path.clone();
        for d in &mut self.desks {
            d.here = d.path == desk.path;
        }
        self.files = files::Files::unavailable();
        self.diff = None;
        self.head = None;
        self.local.clear();
        self.stashes.clear();
        self.summary = TextEdit::new("");
        self.description = TextEdit::new("");
        self.history = Default::default();
        self.review = Default::default();
        self.map = Default::default();
        self.operations = Default::default();
        self.arm = None;
        self.rebase_base = None;
        self.show(Screen::Changes);
        let reloads = self.all_reloads();
        self.reload(reloads);
    }

    pub fn show(&mut self, screen: Screen) {
        self.screen = screen;
        self.popover = None;
    }
}

/// Which kind of read a reload is, for staleness.
fn slot(reload: &Reload) -> &'static str {
    match reload {
        Reload::Commits { .. } => "commits",
        Reload::Diff { .. } | Reload::PatchDiff { .. } => "diff",
        Reload::Conflict { .. } => "conflict",
        Reload::Files { .. } => "files",
        Reload::Branches => "branches",
        Reload::Stashes => "stashes",
        Reload::Remotes => "remotes",
        Reload::Tags => "tags",
        Reload::Worktrees { .. } => "worktrees",
        Reload::Reflog => "reflog",
    }
}

/// The desks a worktree listing describes, this checkout first.
fn desks(worktrees: &[Worktree], here: &[u8], trunk: Option<&str>) -> Vec<Desk> {
    let mut out: Vec<Desk> = worktrees
        .iter()
        .filter(|w| !w.bare)
        .map(|w| {
            let name = match &w.branch {
                Some(b) => String::from_utf8_lossy(b).into_owned(),
                None => gitten_core::short_sha(&w.head).to_string(),
            };
            let kind = desk_kind(&name, trunk);
            Desk {
                name,
                path: PathBuf::from(String::from_utf8_lossy(&w.path).into_owned()),
                kind,
                here: w.path == here,
            }
        })
        .collect();
    sort_desks(&mut out);
    out
}

fn desk_kind(name: &str, trunk: Option<&str>) -> DeskKind {
    if trunk == Some(name) {
        DeskKind::Trunk
    } else if gitten_core::branchmap::is_agent_branch(name) {
        DeskKind::Agent
    } else {
        DeskKind::Mine
    }
}

/// This checkout first, then trunk, then the rest as listed.
fn sort_desks(desks: &mut [Desk]) {
    desks.sort_by_key(|d| (!d.here, d.kind != DeskKind::Trunk));
}

/// Startup hands the worker threads a way to wake the frame loop.
pub fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker);
}

/// Every frame: fold in finished writes and landed reads. True keeps the
/// loop polling while anything is still in flight.
pub fn poll(s: &mut State, _t: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    while let Some(event) = s.runner.try_next() {
        if let JobEvent::Finished {
            name,
            outcome,
            done,
            ..
        } = event
        {
            s.pending_jobs = s.pending_jobs.saturating_sub(1);
            s.animate_files = true;
            match outcome {
                Ok(()) => {
                    if name == "commit" && s.pending_commit {
                        s.summary = TextEdit::new("");
                        s.description = TextEdit::new("");
                    }
                    s.notice = Some(done.unwrap_or_else(|| format!("{name} done")));
                }
                Err(error) => s.notice = Some(error),
            }
            if name == "commit" {
                s.pending_commit = false;
            }
            s.diff = None;
            let reloads = s.all_reloads();
            s.reload(reloads);
            changed = true;
        }
    }
    while let Ok((wave, reload, answer, prepared)) = s.landed_rx.try_recv() {
        s.loading = s.loading.saturating_sub(1);
        if s.latest.get(slot(&reload)) == Some(&wave) {
            if s.animate_files && matches!(reload, Reload::Files { .. }) {
                s.animate_files = false;
                tx.animated();
            }
            s.land(reload, answer, prepared);
            changed = true;
        }
    }
    if changed && s.diff.is_none() {
        s.show_current_file();
    }
    let screens = crate::screens::poll(s);
    changed || screens || s.pending_jobs > 0 || s.loading > 0
}
