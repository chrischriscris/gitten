//! Everything the window knows: the repository, the shared pane models, which
//! screen is up, and the loads and writes in flight.
//!
//! Reads never run on the UI thread after launch: [`State::reload`] hands a
//! set of [`Reload`]s to a worker thread, and [`poll`] folds the answers in
//! as they land. Writes go through the shared job queue (`app::jobs`), and
//! every finished write asks for the reloads that could have gone stale.

use std::collections::{HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use gitten_app::act::SelectedCommit;
use gitten_app::cli::{Source, View};
use gitten_app::jobs::{Event as JobEvent, Job, Runner, Submitter};
use gitten_app::panes::{branches, commits::Commits, files};
use gitten_app::refresh::{self, Reload, Reloaded};
use gitten_app::verbs::Write;
use gitten_app::{Exit, GitOpener, Opener, Startup};
use gitten_core::clipboard::CherryClipboard;
use gitten_core::desks::{BranchRow, DeskSection, DeskView, Entry, Opened};
use gitten_core::host::Host;
use gitten_core::operation::Operation;
use gitten_core::refs::{Branch, HeadState, Remote, RemoteBranch, Stash, StashId, Target};
use gitten_core::source::DiffSource;
use gitten_core::worktrees::Worktree;
use gitten_core::{Commit, FileDiff};
use gitten_git::Handle;
use rune::{TextEdit, Tx, Waker};

use crate::notice::{Kind, Notice};
use crate::screens::changes;
use crate::screens::history::Graph;

/// How long the window waits for its first reads before opening without the
/// slow ones.
const FIRST_FRAME_WAIT: Duration = Duration::from_millis(120);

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
    /// Window-level, like Map and Operations: spans every desk, and the
    /// way back is the screen it was opened from, kept by its own Model.
    Settings,
    /// No repository is open: the recent ones, to pick from. The only
    /// screen but Settings a window without one shows.
    Repositories,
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
            "settings" => Screen::Settings,
            _ => return None,
        })
    }

    /// The three per-desk views, in the strip's order.
    pub const VIEWS: [Screen; 3] = [Screen::Changes, Screen::Review, Screen::History];

    pub fn view_index(self) -> Option<usize> {
        Self::VIEWS.iter().position(|v| *v == self)
    }

    /// The per-desk view this screen is, for the desk section memory:
    /// Map, Operations and Settings are the window's, not a desk's, so
    /// they have no desk view and are never remembered onto a desk —
    /// leaving Settings by clicking a tab lands on that desk's own
    /// remembered view, never on Settings.
    pub fn desk_view(self) -> Option<DeskView> {
        match self {
            Screen::Changes => Some(DeskView::Changes),
            Screen::Review => Some(DeskView::Review),
            Screen::History => Some(DeskView::History),
            Screen::Map | Screen::Operations | Screen::Settings | Screen::Repositories => None,
        }
    }
}

/// The screen a remembered desk view opens on.
fn screen_of(view: DeskView) -> Screen {
    match view {
        DeskView::Changes => Screen::Changes,
        DeskView::Review => Screen::Review,
        DeskView::History => Screen::History,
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

/// One worktree of this repository, opened as a tab or reachable from the
/// picker.
#[derive(Clone, Debug)]
pub struct Desk {
    /// The branch it holds, or the short sha when detached.
    pub name: String,
    /// Where its working tree is.
    pub path: PathBuf,
    /// The path's raw bytes, so tab identity stays exact.
    pub raw_path: Vec<u8>,
    pub kind: DeskKind,
    /// This window's own checkout.
    pub here: bool,
}

/// One rolling-away desk name: the branch a tab showed a frame ago.
#[derive(Clone, Debug)]
pub struct DeskRename {
    /// The worktree whose branch changed, raw bytes as everywhere here.
    pub path: Vec<u8>,
    /// The name it had.
    pub old: String,
    /// The `Tx::clock` the change landed at.
    pub born: f64,
    /// False on the mounting frame (drawn whole), true once let go to
    /// slide up and fade.
    pub going: bool,
}

/// A popover hanging from the strip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Popover {
    Push,
    Sync,
    Desks,
    Repos,
    Palette,
}

/// The sides a failed read can mean the file list is stale: the rows of
/// Changes are these three. A commit or a stash names content git keeps, so
/// a failure there is not the list's doing.
fn is_working_tree(source: &DiffSource) -> bool {
    matches!(
        source,
        DiffSource::Untracked { .. } | DiffSource::Unstaged { .. } | DiffSource::Staged { .. }
    )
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

/// What the worker derives from an answer before sending it: the expensive
/// passes belong there, not on the UI thread.
enum Ready {
    Nothing,
    Diff(gitten_core::prepared::Prepared),
    Graph(Graph),
}

fn ready(answer: &Result<Reloaded, String>, host: &Host) -> Ready {
    match answer {
        Ok(Reloaded::Diff { files, .. }) => Ready::Diff(crate::diff::prepare(files, host)),
        Ok(Reloaded::Commits { prepared, .. }) => Ready::Graph(Graph::build(prepared.commits())),
        _ => Ready::Nothing,
    }
}

/// The local branch names on each head commit, in `local`'s order, so a
/// history row looks its tags up instead of scanning every branch.
fn heads_of(local: &[Branch]) -> HashMap<String, Vec<String>> {
    let mut heads: HashMap<String, Vec<String>> = HashMap::new();
    for b in local {
        heads
            .entry(b.commit.clone())
            .or_default()
            .push(b.display().into_owned());
    }
    heads
}

/// A worker's answer, tagged with the wave it belongs to.
type Landed = (u64, Reload, Result<Reloaded, String>, Ready);

/// One row of the open desk picker, in the order it draws: worktrees
/// first, then the branches the filter names. Indices are into
/// [`State::desk_entries`] and [`State::desk_branch_rows`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskPickerItem {
    Desk(usize),
    Branch(usize),
    /// The pull request the filter names, when it resolves against a
    /// recognised forge's remote (`#123` or a pasted link).
    PullRequest,
}

/// What happens when a picker write lands: the checkout the window
/// lands on, or the new worktree it opens. Carried beside the job's
/// name in [`PendingDeskAction`] because a finished write only reports
/// its name — the follow-up is the picker's part of the same gesture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeskFollow {
    /// Switch to the tab at this worktree path (a branch checked out in
    /// the main checkout).
    SwitchToPath(Vec<u8>),
    /// Open the new worktree at this path as a tab and switch to it,
    /// once the worktree list has caught up with its creation.
    OpenPath(Vec<u8>),
    /// A pull request's head just fetched into its local branch: check
    /// that branch out in the main checkout, or give it the worktree at
    /// this path (`None` is the checkout spelling).
    AfterFetch(PullFetchFollow),
}

/// What a fetched pull request still owes, carried across the fetch job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullFetchFollow {
    pub local_branch: String,
    pub main_path: Vec<u8>,
    pub worktree_path: Option<Vec<u8>>,
    /// The main checkout was dirty when the fetch was asked for, so the
    /// checkout parks its work first.
    pub stash: bool,
}

/// A write the picker submitted and the follow-up its finish owes.
#[derive(Clone, Debug)]
pub struct PendingDeskAction {
    /// The submitted job's own name, captured before submission.
    pub job_name: String,
    pub follow: DeskFollow,
}

/// The repository the window is on.
#[derive(Clone, Debug)]
pub struct Project {
    pub root: PathBuf,
    pub name: String,
}

/// A draft commit's title and body.
type Draft = (TextEdit, TextEdit);

pub struct State {
    /// `None` until a repository is picked, for a window opened outside
    /// one. `repo` then answers nothing and nothing asks it.
    pub project: Option<Project>,
    pub repos: crate::repos::Model,
    pub repo: Handle,
    pub repo_path: PathBuf,
    pub host: Host,
    /// Where `gitten.toml` was read from — the file the settings screen
    /// writes a changed knob back to, in place.
    pub config_path: PathBuf,
    /// The commit limit for History.
    pub limit: String,

    pub screen: Screen,
    /// Every non-bare worktree of the repository, as the map reads them.
    pub desks: Vec<Desk>,
    /// The raw worktree listing, for tab reconciliation and the survey.
    pub worktrees: Vec<Worktree>,
    /// The canonical root bytes of this checkout.
    pub here_bytes: Vec<u8>,
    /// Open tab paths and the HEAD each worktree was last seen at.
    pub opened: Opened,
    pub desks_file: Option<PathBuf>,
    /// The picker's arranged rows, filled by the latest survey.
    pub desk_entries: Vec<Entry>,
    pub desks_filter: TextEdit,
    pub desks_selected: usize,
    /// Rows that were fresh when the picker opened, kept tagged while open.
    pub desks_fresh_open: Vec<Vec<u8>>,
    /// Worktrees not open with new work: the count bubble on `+`.
    pub desk_badge: usize,
    /// The branches the picker's filter currently names, computed when
    /// the filter (or the listings behind it) changes — never on the
    /// render path.
    pub desk_branch_rows: Vec<BranchRow>,
    /// The picker's rows in draw order: worktrees, then branches.
    pub desk_picker_items: Vec<DeskPickerItem>,
    /// The pull request the current filter names, resolved against the
    /// remotes by the host's forges, when it names one.
    pub desk_pr: Option<gitten_core::forge::PullRequest>,
    /// The main checkout holds uncommitted changes, as of the last
    /// off-thread status read: a checkout there stashes first.
    pub main_dirty: bool,
    main_dirty_rx: Option<Receiver<bool>>,
    /// The picker write in flight and what its finish owes the window.
    pub pending_desk_action: Option<PendingDeskAction>,
    /// A created worktree to open once the listing shows it.
    pending_open_path: Option<Vec<u8>>,
    /// The desk tab under the pointer, whose close button is open though it
    /// is not this window's desk. Rune has no hover-driven layout, so the
    /// title bar reads this to width the button in.
    pub hovered_desk: Option<Vec<u8>>,
    /// Desk tabs whose branch changed under them (a checkout in place, or
    /// one made elsewhere): the old name, drawn rolling away in the tab
    /// while the new one rises into its place. Detected when a worktree
    /// listing lands with a different branch for a desk already drawn;
    /// `going` flips on a later frame (a name mounted already travelling
    /// would never be seen at rest), and the ghost leaves when its beat
    /// ends.
    pub renames: Vec<DeskRename>,
    /// The selected desk tab's pill in flight.
    pub tab_pill: crate::pill::TabPill,
    /// And every segmented control's.
    pub pills: crate::pill::Pills,
    /// Each desk's changed-file count as its files pane last read it, so a
    /// tab keeps its width once this window leaves it. The strip's own:
    /// the picker's survey stays as the survey wrote it.
    desk_counts: std::collections::HashMap<Vec<u8>, usize>,
    desk_survey_rx: Option<Receiver<(u64, Vec<Entry>)>>,
    desk_survey_id: u64,
    desk_survey_pending: bool,
    desks_first_run: bool,
    pub window_focused: bool,

    pub files: files::Files,
    pub branches: branches::Branches,
    pub commits: Commits,
    /// The planned graph of `commits`, replaced together with them.
    pub graph: Graph,
    pub head: Option<HeadState>,
    /// Local branches, with their upstreams' ahead/behind counts.
    pub local: Vec<Branch>,
    /// `local` by head commit, rebuilt whenever it is.
    pub heads: HashMap<String, Vec<String>>,
    /// Remote-tracking branches and the remotes' names and URLs, beside
    /// the locals for the picker: remote-only branch rows and pull
    /// request rows are made of these.
    pub remote_branches: Vec<RemoteBranch>,
    pub remotes: Vec<Remote>,
    /// Which branch is trunk, per `gitten_core::refs::trunk`: the map's
    /// spine and the desk tab drawn as trunk.
    pub trunk: Option<String>,
    pub stashes: Vec<Stash>,
    pub diff: Option<ShownDiff>,

    /// The draft commit's title and body.
    pub summary: TextEdit,
    pub description: TextEdit,
    /// The drafts of the desks the window is not on, by path.
    drafts: HashMap<Vec<u8>, Draft>,

    pub popover: Option<Popover>,
    pub palette: crate::palette::Model,

    /// Each screen's own state, owned by its module: a screen adds what it
    /// needs to its `Model`, never a field here.
    pub history: crate::screens::history::Model,
    pub review: crate::screens::review::Model,
    pub map: crate::screens::map::Model,
    pub operations: crate::screens::operations::Model,
    pub preview: crate::screens::preview::Model,
    pub settings: crate::screens::settings::Model,
    pub changes: crate::screens::changes::Model,
    /// One line of feedback: a finished write, a refusal, a question.
    pub notice: Option<Notice>,
    /// The merge, rebase, cherry-pick or revert standing in this checkout,
    /// as the last read of the files found it.
    pub operation: Option<Operation>,
    operation_rx: Option<Receiver<Option<Operation>>>,
    /// Watches the checkout for writes this window did not make.
    pub live: crate::live::Live,
    /// Counts the times everything was read again, so a screen with reads of
    /// its own knows its answer is from before.
    pub refreshes: u64,
    /// The working-tree side whose failed read already asked for one file
    /// list refresh. `land` owns the diff reads and their failures, and the
    /// shown diff is `State`'s, so this lives here rather than in a screen's
    /// `Model`. It stops a file that stays listed and unreadable (a broken
    /// symlink, say) from looping list → select → fail → list; a good read
    /// of the same side clears it.
    refreshed_for: Option<DiffSource>,

    pub clipboard: CherryClipboard,
    pub rebase_base: Option<SelectedCommit>,
    pub arm: Option<(String, Vec<u8>)>,

    pub runner: Runner,
    pub submitter: Submitter,
    pub pending_jobs: usize,
    /// The desk a commit was asked for on, until it finishes.
    pub pending_commit: Option<Vec<u8>>,

    /// The newest wave asked for, and per kind of read the wave its answer
    /// must come from: a files answer from before the last files request is
    /// stale, whatever else was asked for since.
    wave: u64,
    latest: std::collections::HashMap<&'static str, u64>,
    pub loading: usize,
    /// The reads this desk has had an answer to, good or bad. Until then a
    /// screen says `loading`, not that there is nothing.
    answered: HashSet<&'static str>,
    /// The diff last asked for, whether it is in, on its way or failed. An
    /// unrelated answer must not ask for the same one again: that would drop
    /// the read under way, and never stop retrying one that fails.
    diff_asked: Option<DiffSource>,
    /// Everything is being read again, so the diff is owed a read too, once
    /// the file list says which file it is of.
    diff_due: bool,
    /// Why the diff last asked for is not shown.
    pub diff_error: Option<String>,
    /// A write the reader asked for finished, so the files it moved should
    /// move on screen too. Rune applies a commit nothing in the window caused
    /// at once; this is what says the next files answer was caused.
    animate_files: bool,
    landed_tx: Sender<Landed>,
    landed_rx: Receiver<Landed>,
    /// Filled by [`setup`]. A slot, so a read started before it can still
    /// wake the loop when it lands.
    pub(crate) waker: Arc<OnceLock<Waker>>,
    /// Background reads started and not yet answered, for `hold_loading`.
    reads: Arc<std::sync::atomic::AtomicUsize>,
    /// `GITTEN_HOLD_LOADING`: a headless run gives its reads wall time.
    hold_loading: bool,
}

/// What the command line asked for: the shared words (`commits [REPO]
/// [LIMIT]`, read by `gitten_app::cli` like every client's) and the screen
/// this window opens on.
pub struct Args {
    pub words: Vec<String>,
    pub screen: Screen,
    /// `--screen` was actually given: an explicit screen wins over the
    /// here desk's remembered section at launch.
    pub screen_explicit: bool,
}

impl Args {
    /// `--screen NAME` is this window's own flag. The words before the first
    /// other `--flag` are the shared command line; Rune's flags (`--snap`,
    /// `--scene`, `--script`…) come after them and are Rune's to read.
    pub fn parse() -> Result<Args, Exit> {
        let failed = |e: String| Exit::Failed(format!("gitten-desktop: {e}\n"));
        let mut argv: Vec<String> = std::env::args().skip(1).collect();
        // `scripts/shot.sh --repo` reads like the window's flag, and Rune
        // ignores flags it doesn't know, so it would open `.` instead.
        if argv.iter().any(|a| a == "--repo") {
            return Err(failed(
                "the repository goes positionally: gitten-desktop commits PATH".into(),
            ));
        }
        let (screen, screen_explicit) = match gitten_app::cli::take_value(&mut argv, "--screen")
            .map_err(failed)?
        {
            Some(name) => (
                Screen::parse(&name).ok_or_else(|| failed(format!("no screen named {name:?}")))?,
                true,
            ),
            None => (Screen::Changes, false),
        };
        let words = argv
            .into_iter()
            .take_while(|a| !a.starts_with("--") || a == "--help")
            .collect();
        Ok(Args {
            words,
            screen,
            screen_explicit,
        })
    }
}

impl Project {
    fn at(root: PathBuf) -> Project {
        Project {
            name: gitten_app::projects::name(&root),
            root,
        }
    }
}

impl State {
    /// Opens the repository and starts reading it, or the recent ones when
    /// the path is in none. Waits for the reads only
    /// as long as [`State::first_wave`] allows; the rest land through
    /// [`poll`].
    pub fn open(args: Args) -> Result<State, Exit> {
        let startup = Startup::new("gitten-desktop", View::Commits)
            .theme("studio")
            .blurb("the desktop window")
            .extra(
                "  --screen NAME   open on changes, review, history, map, operations or settings\n\
                 \x20 Rune's own flags (--snap, --scene, --script…) go after the rest.",
            )
            .args(args.words);
        let configured = startup.configure()?;
        let Source::Repo { path, arg: limit } = configured.source else {
            return Err(Exit::Failed(
                "gitten-desktop: the window opens a repository, not a patch or fixtures\n".into(),
            ));
        };
        let config_path = configured.config;
        let host = configured.host;
        crate::tokens::use_theme(&host.theme);
        crate::tokens::use_font(&host.font);
        let repo = configured
            .repo
            .ok_or_else(|| Exit::Failed("gitten-desktop: not a git repository\n".into()))?;
        let Some(found) = gitten_app::projects::find(&path) else {
            let mut state = State {
                screen: Screen::Repositories,
                ..State::new(repo, path.clone(), host, config_path, limit)
            };
            crate::repos::start(&mut state);
            // Outside a repository is a place to start from. One asked for
            // by name and not there is worth saying.
            if path != std::path::Path::new(".") {
                state.say_failed(&crate::repos::refusal(&path));
            }
            return Ok(state);
        };
        let desks_file = gitten_app::desks::file(&path).unwrap_or(found.desks);
        let (opened, desks_first_run) = gitten_app::desks::load(&desks_file);
        let mut state = State {
            project: Some(Project::at(found.root)),
            desks_file: Some(desks_file),
            desks_first_run,
            opened,
            screen: args.screen,
            ..State::new(repo, path, host, config_path, limit)
        };
        crate::repos::opened(&mut state);
        state.first_wave();
        state.show_current_file();
        // A launch with no `--screen` opens where the here desk was left,
        // its section remembered in the desks file like its tab.
        if !args.screen_explicit {
            state.apply_section(&state.here_bytes.clone());
        }
        Ok(state)
    }

    #[cfg(test)]
    pub fn nowhere() -> State {
        State::new(
            GitOpener.open(std::path::Path::new("/nowhere")),
            "/nowhere".into(),
            Host::default(),
            Default::default(),
            "10".into(),
        )
    }

    /// A window that has read nothing yet.
    fn new(
        repo: Handle,
        repo_path: PathBuf,
        host: Host,
        config_path: PathBuf,
        limit: String,
    ) -> State {
        let waker: Arc<OnceLock<Waker>> = Default::default();
        let slot = waker.clone();
        let runner = Runner::with_wake(Arc::new(move || {
            if let Some(wake) = slot.get() {
                wake();
            }
        }));
        let submitter = runner.submitter();
        let (landed_tx, landed_rx) = channel();
        State {
            project: None,
            repos: Default::default(),
            repo,
            repo_path,
            host,
            config_path,
            limit,
            screen: Screen::Changes,
            desks: Vec::new(),
            worktrees: Vec::new(),
            here_bytes: Vec::new(),
            opened: Opened::default(),
            desks_file: None,
            desk_entries: Vec::new(),
            desks_filter: TextEdit::new(""),
            desks_selected: 0,
            desks_fresh_open: Vec::new(),
            desk_badge: 0,
            desk_branch_rows: Vec::new(),
            desk_picker_items: Vec::new(),
            desk_pr: None,
            main_dirty: false,
            main_dirty_rx: None,
            pending_desk_action: None,
            pending_open_path: None,
            hovered_desk: None,
            renames: Vec::new(),
            tab_pill: Default::default(),
            pills: Default::default(),
            desk_counts: Default::default(),
            desk_survey_rx: None,
            desk_survey_id: 0,
            desk_survey_pending: false,
            desks_first_run: true,
            window_focused: true,
            files: files::Files::unavailable(),
            branches: branches::Branches::from_rows(Vec::new()),
            commits: Commits::new(Vec::new()),
            graph: Default::default(),
            head: None,
            local: Vec::new(),
            heads: Default::default(),
            remote_branches: Vec::new(),
            remotes: Vec::new(),
            trunk: None,
            stashes: Vec::new(),
            diff: None,
            summary: TextEdit::new(""),
            description: TextEdit::new(""),
            drafts: Default::default(),
            popover: None,
            palette: Default::default(),
            history: Default::default(),
            review: Default::default(),
            map: Default::default(),
            operations: Default::default(),
            preview: Default::default(),
            settings: Default::default(),
            changes: Default::default(),
            notice: None,
            operation: None,
            operation_rx: None,
            live: Default::default(),
            refreshes: 0,
            refreshed_for: None,
            clipboard: CherryClipboard::new(),
            rebase_base: None,
            arm: None,
            runner,
            submitter,
            pending_jobs: 0,
            pending_commit: None,
            wave: 0,
            latest: Default::default(),
            loading: 0,
            answered: Default::default(),
            diff_asked: None,
            diff_due: false,
            diff_error: None,
            animate_files: false,
            landed_tx,
            landed_rx,
            waker,
            reads: Default::default(),
            hold_loading: gitten_app::env::hold_loading(),
        }
    }

    /// Reads everything, and lands what arrives before the window opens: all
    /// of it, or what [`FIRST_FRAME_WAIT`] allows. The worktrees are waited
    /// for however long they take, since the saved section is looked up by
    /// this checkout's path. A held run waits for the lot.
    fn first_wave(&mut self) {
        let cap = (!self.hold_loading).then(|| Instant::now() + FIRST_FRAME_WAIT);
        let reloads = self.all_reloads();
        self.reload(reloads);
        while self.loading > 0 {
            let landed = match cap {
                Some(cap) if self.answered("worktrees") => self
                    .landed_rx
                    .recv_timeout(cap.saturating_duration_since(Instant::now()))
                    .ok(),
                _ => self.landed_rx.recv().ok(),
            };
            let Some(landed) = landed else {
                break;
            };
            self.take(landed, |_, _| {});
        }
    }

    /// Takes one worker's answer: counts it off, and lands it unless a newer
    /// wave has asked for the same read, calling `before` first. True when it
    /// landed.
    fn take(
        &mut self,
        (wave, reload, answer, ready): Landed,
        before: impl FnOnce(&mut State, &Reload),
    ) -> bool {
        self.loading = self.loading.saturating_sub(1);
        if self.latest.get(slot(&reload)) != Some(&wave) {
            return false;
        }
        before(self, &reload);
        self.land(reload, answer, ready);
        true
    }

    /// Whether `read` (`"files"`, `"branches"`, `"commits"`…) has answered on
    /// this desk.
    pub fn answered(&self, read: &str) -> bool {
        self.answered.contains(read)
    }

    /// Remembers where this desk is: its view (when the showing screen is
    /// one of the desk's own) and Review's grouping beside it. Runs every
    /// poll and saves only on a change, so the memory is current at any
    /// switch and survives a relaunch; on a window-global screen it
    /// leaves the stored section untouched.
    pub fn remember_section(&mut self) {
        if self.here_bytes.is_empty() {
            return;
        }
        let Some(view) = self.screen.desk_view() else {
            return;
        };
        let section = DeskSection {
            view,
            group: self.review.by(),
        };
        if self.opened.set_section(&self.here_bytes, section) {
            self.save_desks();
        }
    }

    /// Lands the window on `path`'s remembered section: its view, and
    /// Review's grouping with it. A desk never visited opens on the
    /// defaults (Changes, by Kind) — the section `Opened` reads back for
    /// a path it has nothing stored for.
    pub fn apply_section(&mut self, path: &[u8]) {
        let section = self.opened.section(path);
        self.screen = screen_of(section.view);
        self.review.set_by(section.group);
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

    /// Reads everything again. What is on screen stays until its
    /// replacement lands.
    pub fn refresh(&mut self) {
        if self.project.is_none() {
            return;
        }
        self.live.reading();
        self.refreshes += 1;
        self.diff_due = true;
        let reloads = self.all_reloads();
        self.reload(reloads);
    }

    /// Starts a wave: `reloads` run side by side, a thread each, and their
    /// answers land through [`poll`] in whatever order they finish. A newer
    /// wave makes every older answer stale.
    pub fn reload(&mut self, reloads: Vec<Reload>) {
        self.wave += 1;
        let wave = self.wave;
        for reload in &reloads {
            self.latest.insert(slot(reload), wave);
        }
        self.loading += reloads.len();
        if reloads.iter().any(|r| matches!(r, Reload::Files { .. })) {
            self.operation_rx = Some(self.spawn_read(|repo| repo.operation()));
        }
        let host = Arc::new(self.host.clone());
        for reload in reloads {
            let repo = self.repo.clone();
            let host = host.clone();
            let overrides = self.changes.overrides.clone();
            let tx = self.landed_tx.clone();
            let waker = self.waker.clone();
            let reads = InFlight::new(&self.reads);
            std::thread::spawn(move || {
                let _reads = reads;
                // A read that panics still answers, or the window would wait
                // for it for good.
                let (answer, ready) = catch_unwind(AssertUnwindSafe(|| {
                    let answer = refresh::load(&reload, &*repo, &host, &overrides);
                    let ready = ready(&answer, &host);
                    (answer, ready)
                }))
                .unwrap_or_else(|_| (Err("a read failed".into()), Ready::Nothing));
                if tx.send((wave, reload, answer, ready)).is_ok()
                    && let Some(wake) = waker.get()
                {
                    wake();
                }
            });
        }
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
        let reads = InFlight::new(&self.reads);
        std::thread::spawn(move || {
            let _reads = reads;
            let _ = tx.send(read(&*repo));
            if let Some(wake) = waker.get() {
                wake();
            }
        });
        rx
    }

    /// Folds one answer into the models.
    fn land(&mut self, reload: Reload, answer: Result<Reloaded, String>, ready: Ready) {
        self.answered.insert(slot(&reload));
        let branches = matches!(reload, Reload::Branches);
        self.land_answer(reload, answer, ready);
        // A survey asked for early waits for the trunk it measures against.
        if branches && self.desk_survey_pending && self.waker.get().is_some() {
            self.start_desk_survey();
        }
    }

    fn land_answer(&mut self, reload: Reload, answer: Result<Reloaded, String>, ready: Ready) {
        let loaded = match answer {
            Ok(loaded) => loaded,
            Err(error) => {
                if matches!(reload, Reload::Diff { .. }) {
                    // The pane says why itself, where the diff would be.
                    self.diff = None;
                    self.diff_error = Some(error);
                } else {
                    self.say_failed(&error);
                }
                // A working-tree file that vanished since the list was read:
                // the list is stale, so read it once. The guard makes a
                // second failure on the same side leave the row alone.
                if let Reload::Diff { source } = &reload
                    && is_working_tree(source)
                    && self.refreshed_for.as_ref() != Some(source)
                {
                    self.refreshed_for = Some(source.clone());
                    self.reload(vec![Reload::Files { hunk_counts: true }]);
                }
                return;
            }
        };
        match loaded {
            Reloaded::Files { prepared, .. } => {
                self.files.replace(prepared);
                self.count_here();
                // A fresh list earns a failed diff one more try, and the
                // shown one a new read when everything is being read again.
                if std::mem::take(&mut self.diff_due) || self.diff.is_none() {
                    self.diff_asked = None;
                }
            }
            Reloaded::Branches {
                prepared,
                head,
                local,
                remote_branches,
                remotes,
                trunk,
                ..
            } => {
                self.branches.replace_rows(prepared.rows);
                self.head = head;
                self.local = local;
                self.heads = heads_of(&self.local);
                self.remote_branches = remote_branches;
                self.remotes = remotes;
                self.sync_desk_entries();
                if self.trunk != trunk {
                    self.trunk = trunk;
                    let trunk = self.trunk.as_deref();
                    for desk in &mut self.desks {
                        desk.kind = desk_kind(&desk.name, trunk);
                    }
                    sort_desks(&mut self.desks);
                }
            }
            Reloaded::Stashes { stashes, .. } => {
                self.stashes = stashes;
                // The one shown keeps its diff wherever it sits in the stack
                // now; one that left it takes its diff along.
                if let Some(shown) = self.changes.stash.take() {
                    self.changes.stash = self
                        .stashes
                        .iter()
                        .find(|e| e.commit == shown.commit)
                        .map(StashId::of);
                }
            }
            Reloaded::Worktrees {
                worktrees, here, ..
            } => {
                self.worktrees = worktrees;
                self.here_bytes = here;
                self.desks = desks(&self.worktrees, &self.here_bytes, self.trunk.as_deref());
                let before = self.opened.clone();
                self.opened
                    .reconcile(&self.worktrees, &self.here_bytes, self.desks_first_run);
                self.desks_first_run = false;
                if self.opened != before {
                    self.save_desks();
                }
                // The rows keep their last survey's status lines; only an
                // open picker asks for a new one; the badge needs none.
                let mut rows = gitten_app::desks::baseline(&self.worktrees, &self.opened);
                for row in &mut rows {
                    if let Some(old) = self.desk_entries.iter().find(|e| e.path == row.path) {
                        row.ahead = old.ahead;
                        row.dirty = old.dirty;
                        row.when = old.when;
                        row.contained = old.contained;
                    }
                }
                self.desk_entries = rows;
                self.sync_desk_entries();
                // One survey early, in the background, so the picker's first
                // opening already has its status lines; after that only an
                // open picker asks again.
                if self.popover == Some(Popover::Desks) || self.desk_survey_id == 0 {
                    self.request_desk_survey();
                }
                // A worktree the picker just created lands as a tab (and
                // the switch to it) once this listing shows it.
                self.try_open_pending_path();
            }
            Reloaded::Commits { prepared, .. } => {
                // Keying a long list again costs a frame, and most refreshes
                // bring the same commits back.
                let same = |old: &[Commit], new: &[Commit]| {
                    old.len() == new.len()
                        && old.first().map(|c| &c.sha) == new.first().map(|c| &c.sha)
                };
                let moved = !same(self.commits.commits(), prepared.commits());
                self.commits.replace_prepared(prepared);
                if let Ready::Graph(mut graph) = ready {
                    graph.version = self.graph.version.wrapping_add(u64::from(moved));
                    let old = std::mem::replace(&mut self.graph, graph);
                    std::thread::spawn(move || drop(old));
                }
            }
            Reloaded::Diff { label, files } => {
                if let Reload::Diff { source } = reload {
                    if self.refreshed_for.as_ref() == Some(&source) {
                        self.refreshed_for = None;
                    }
                    self.diff_error = None;
                    // The same content again: what is drawn stays, with its
                    // scroll and its rendering.
                    if self
                        .diff
                        .as_ref()
                        .is_some_and(|d| d.source == source && d.files == files)
                    {
                        return;
                    }
                    let painted = match ready {
                        Ready::Diff(p) => crate::diff::paint(&p, &self.host, self.changes.width),
                        _ => Default::default(),
                    };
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
    /// cursor, unless it is already the one asked for.
    pub fn show_current_file(&mut self) {
        let source = self.current_source();
        if source == self.diff_asked {
            // Nothing asked for and nothing to ask: a tree that came clean
            // by itself keeps no diff on screen.
            if source.is_none() {
                self.diff = None;
            }
            return;
        }
        self.diff_asked = source.clone();
        self.diff_error = None;
        self.drop_question();
        match source {
            Some(source) => self.reload(vec![Reload::Diff { source }]),
            None => self.diff = None,
        }
    }

    /// Reads the shown diff again, for a setting that changes how it is
    /// drawn.
    pub fn redraw_diff(&mut self) {
        self.diff = None;
        self.diff_asked = None;
        self.show_current_file();
    }

    /// The diff the main pane is of: the stash picked in the rail, else the
    /// file under the files model's cursor.
    fn current_source(&self) -> Option<DiffSource> {
        if let Some(stash) = &self.changes.stash {
            return Some(DiffSource::Stash {
                index: stash.index,
                commit: stash.commit.clone(),
            });
        }
        let file = self.files.current_file()?;
        let path = file.path.clone();
        // No merging view here yet, so a conflicted file shows its
        // working-tree side, markers and all.
        Some(match file.section {
            files::Section::Conflicts => DiffSource::Unstaged { path },
            section => section.source(path),
        })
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
    /// The desk is remembered as an open tab; opening one from the map thus
    /// adds its tab.
    pub fn switch_desk(&mut self, index: usize) {
        let Some(desk) = self.desks.get(index).cloned() else {
            return;
        };
        // The outgoing desk keeps the section it is being left on (the
        // poll keeps it current too; this catches a switch in the same
        // commit as the last change).
        self.remember_section();
        if self.popover == Some(Popover::Desks) {
            self.popover = None;
            self.desks_fresh_open.clear();
        }
        let before = self.opened.clone();
        self.opened.open(&desk.raw_path);
        self.opened.visit(&desk.raw_path);
        if let Some(w) = self.worktrees.iter().find(|w| w.path == desk.raw_path) {
            self.opened.mark_seen(std::slice::from_ref(w));
        }
        if self.opened != before {
            self.save_desks();
        }
        self.sync_desk_entries();
        if desk.here {
            // Already this window's desk: re-landing on its tab restores
            // its section like any switch (from a global screen, that is
            // also the way back to the desk's views).
            let section = self.opened.section(&desk.raw_path);
            self.show(screen_of(section.view));
            self.review.set_by(section.group);
            return;
        }
        self.keep_draft();
        let repo = GitOpener.open(&desk.path);
        self.repo = repo;
        self.repo_path = desk.path.clone();
        self.here_bytes = desk.raw_path.clone();
        for d in &mut self.desks {
            d.here = d.path == desk.path;
        }
        // The rail keeps drawing the old desk's rows, inert, until the new
        // desk's land, so the two lists can trade places.
        let held = changes::switch::hold(self);
        self.files = files::Files::unavailable();
        self.answered.clear();
        // What is still being read is of the old desk.
        self.latest.clear();
        self.diff_asked = None;
        // The new desk's files land as part of the switch the reader asked
        // for, so they move on screen like a write's do instead of snapping
        // the pill and the tabs to their places mid-slide.
        self.animate_files = true;
        self.diff = None;
        self.diff_error = None;
        self.operation = None;
        self.operation_rx = None;
        self.drop_offer();
        // The stale-list guard names a side of the old desk's list; on the
        // new desk the same relative path is another file, and its first
        // failed read there earns its one refresh like any other.
        self.refreshed_for = None;
        self.head = None;
        self.local.clear();
        self.heads.clear();
        self.remote_branches.clear();
        self.remotes.clear();
        self.desk_pr = None;
        self.stashes.clear();
        self.take_draft();
        self.history = Default::default();
        self.review = Default::default();
        self.map = Default::default();
        self.operations = Default::default();
        self.changes = Default::default();
        self.changes.switch = held;
        self.arm = None;
        self.rebase_base = None;
        // The desk being landed on opens where it was left — its view
        // and Review's grouping — not on Changes: switching A→B→A lands
        // back on A's section. `apply_section` runs after the resets
        // above, onto the fresh review model.
        self.apply_section(&desk.raw_path);
        self.show(self.screen);
        self.refresh();
    }

    /// Puts the draft away with the desk it is for, as the window leaves it.
    fn keep_draft(&mut self) {
        let draft = (
            std::mem::replace(&mut self.summary, TextEdit::new("")),
            std::mem::replace(&mut self.description, TextEdit::new("")),
        );
        if self.here_bytes.is_empty() || (draft.0.text.is_empty() && draft.1.text.is_empty()) {
            return;
        }
        self.drafts.insert(self.here_bytes.clone(), draft);
    }

    /// Takes the draft left on this desk back out.
    fn take_draft(&mut self) {
        if let Some((summary, description)) = self.drafts.remove(&self.here_bytes) {
            self.summary = summary;
            self.description = description;
        }
    }

    /// A window on the repository at `landing`, reading beside this one and
    /// not shown yet: [`State::become_next`] puts it in this one's place.
    pub fn beside(&self, landing: crate::repos::Landing) -> State {
        let mut next = State {
            project: Some(Project::at(landing.root)),
            desks_file: Some(landing.desks),
            desks_first_run: landing.first_run,
            opened: landing.opened,
            waker: self.waker.clone(),
            reads: self.reads.clone(),
            window_focused: self.window_focused,
            ..State::new(
                GitOpener.open(&landing.checkout),
                landing.checkout,
                self.host.clone(),
                self.config_path.clone(),
                self.limit.clone(),
            )
        };
        let reloads = next.all_reloads();
        next.reload(reloads);
        next
    }

    /// Lands what `self`, not shown yet, has been answered. True once it has
    /// enough to be shown: every read, or past `late` the worktrees, which
    /// its saved section is looked up by.
    pub fn ready(&mut self, late: bool) -> bool {
        while let Ok(landed) = self.landed_rx.try_recv() {
            self.take(landed, |_, _| {});
        }
        // Its first diff is part of what it shows.
        if self.answered("files") {
            self.show_current_file();
        }
        self.loading == 0 || (late && !self.hold_loading && self.answered("worktrees"))
    }

    /// Moves the window onto `next`. What belongs to the window comes along:
    /// its writes under way, its drafts, its recent repositories. The rest is
    /// the old repository's, and so is any read of it still to come: the
    /// channel it would answer on goes too.
    pub fn become_next(&mut self, mut next: State) {
        self.remember_section();
        self.keep_draft();
        std::mem::swap(&mut self.runner, &mut next.runner);
        std::mem::swap(&mut self.submitter, &mut next.submitter);
        next.pending_jobs = self.pending_jobs;
        next.pending_commit = self.pending_commit.take();
        next.drafts = std::mem::take(&mut self.drafts);
        next.repos = std::mem::take(&mut self.repos);
        std::mem::swap(&mut self.host, &mut next.host);
        *self = next;
        self.take_draft();
        self.apply_section(&self.here_bytes.clone());
        self.show_current_file();
    }

    /// Saves the open-tab state to the repository's desks file, best effort.
    fn save_desks(&self) {
        if let Some(file) = &self.desks_file {
            gitten_app::desks::save(file, &self.opened);
        }
    }

    /// How many files `desk` has changed: the files pane's answer on this
    /// window's desk once its list has landed, else what the pane last
    /// said there, else the picker's survey.
    pub fn desk_changed(&self, desk: &Desk) -> Option<usize> {
        if desk.here && self.files_read() {
            return Some(self.files.changed());
        }
        self.desk_counts.get(&desk.raw_path).copied().or_else(|| {
            self.desk_entries
                .iter()
                .find(|e| e.path == desk.raw_path)
                .and_then(|e| e.dirty)
        })
    }

    fn files_read(&self) -> bool {
        self.files.is_clean() || self.files.total_files() > 0
    }

    /// Every poll: a lookup, and an allocation only for a desk not seen.
    fn remember_changed(&mut self) {
        if !self.files_read() {
            return;
        }
        let Some(desk) = self.desks.iter().find(|d| d.here) else {
            return;
        };
        let changed = self.files.changed();
        match self.desk_counts.get_mut(&desk.raw_path) {
            Some(count) => *count = changed,
            None => {
                self.desk_counts.insert(desk.raw_path.clone(), changed);
            }
        }
    }

    /// The picker's row for this window's desk counts what the files list
    /// says, once it has landed: the survey leaves that one to it.
    fn count_here(&mut self) {
        if !self.files_read() {
            return;
        }
        let changed = self.files.changed();
        let here = &self.here_bytes;
        if let Some(row) = self.desk_entries.iter_mut().find(|e| e.path == *here) {
            row.dirty = Some(changed);
        }
    }

    /// Recomputes the open/fresh flags of the picker's rows and the `+`
    /// badge from the current tabs and worktree heads, then re-arranges.
    fn sync_desk_entries(&mut self) {
        self.count_here();
        let fresh: Vec<Vec<u8>> = self
            .opened
            .fresh(&self.worktrees)
            .into_iter()
            .map(|w| w.path.clone())
            .collect();
        self.desk_badge = fresh.len();
        let picker_open = self.popover == Some(Popover::Desks);
        for e in &mut self.desk_entries {
            e.open = self.opened.is_open(&e.path);
            e.fresh = if picker_open {
                self.desks_fresh_open.iter().any(|p| p == &e.path)
            } else {
                fresh.iter().any(|p| p == &e.path)
            };
        }
        gitten_core::desks::arrange(&mut self.desk_entries);
        self.refresh_desk_picker();
    }

    /// Recomputes the picker's rows from the filter and the listings
    /// behind it: matching worktrees first, then the branches the
    /// filter names (none at rest). Called when the filter changes and
    /// when a listing lands — the render path only reads the result.
    pub fn refresh_desk_picker(&mut self) {
        let filter = self.desks_filter.text.clone();
        self.desk_branch_rows = gitten_core::desks::branch_rows(
            &self.local,
            &self.remote_branches,
            &self.worktrees,
            &filter,
        );
        let mut items: Vec<DeskPickerItem> =
            gitten_core::desks::filter_indices(&self.desk_entries, &filter)
                .into_iter()
                .map(DeskPickerItem::Desk)
                .collect();
        items.extend((0..self.desk_branch_rows.len()).map(DeskPickerItem::Branch));
        self.desk_pr = self.host.forges.pull_request(&filter, &self.remotes);
        if self.desk_pr.is_some() {
            items.push(DeskPickerItem::PullRequest);
        }
        self.desk_picker_items = items;
        self.clamp_desk_selected();
    }

    fn clamp_desk_selected(&mut self) {
        let n = self.desk_picker_items.len();
        if n == 0 {
            self.desks_selected = 0;
        } else if self.desks_selected >= n {
            self.desks_selected = n - 1;
        }
    }

    /// The indices of the worktree rows matching the filter field.
    pub fn desk_matches(&self) -> Vec<usize> {
        gitten_core::desks::filter_indices(&self.desk_entries, &self.desks_filter.text)
    }

    pub fn move_desk_selection(&mut self, delta: isize) {
        let n = self.desk_picker_items.len();
        if n == 0 {
            self.desks_selected = 0;
            return;
        }
        let current = self.desks_selected.min(n - 1) as isize;
        self.desks_selected = (current + delta).clamp(0, n as isize - 1) as usize;
    }

    /// The highlighted picker row (defaulting to the first row).
    pub fn selected_picker_item(&self) -> Option<DeskPickerItem> {
        if self.desk_picker_items.is_empty() {
            return None;
        }
        let at = self.desks_selected.min(self.desk_picker_items.len() - 1);
        Some(self.desk_picker_items[at])
    }

    /// The path of the highlighted worktree row, when it is one.
    pub fn selected_desk_path(&self) -> Option<Vec<u8>> {
        match self.selected_picker_item()? {
            DeskPickerItem::Desk(at) => self.desk_entries.get(at).map(|e| e.path.clone()),
            DeskPickerItem::Branch(_) | DeskPickerItem::PullRequest => None,
        }
    }

    /// Enter on the picker: a worktree row switches to it, a branch row
    /// checks its branch out in the main checkout. `new_worktree` is
    /// the ⌘Enter spelling: a branch row gets its own worktree instead.
    pub fn activate_desk_picker(&mut self, new_worktree: bool) {
        match self.selected_picker_item() {
            Some(DeskPickerItem::Desk(at)) => {
                if let Some(path) = self.desk_entries.get(at).map(|e| e.path.clone()) {
                    self.pick_desk(&path);
                }
            }
            Some(DeskPickerItem::Branch(at)) => {
                if new_worktree {
                    self.new_worktree_for_branch_row(at);
                } else {
                    self.checkout_branch_row(at);
                }
            }
            Some(DeskPickerItem::PullRequest) => self.open_pull_request(new_worktree),
            None => {}
        }
    }

    /// The main checkout's listing row — git's first worktree, bare
    /// skipped — which is where a branch checkout happens in place.
    fn main_worktree_row(&self) -> Option<gitten_core::worktrees::Worktree> {
        gitten_core::desks::main_worktree(&self.worktrees).cloned()
    }

    fn main_checkout_path(&self) -> Option<PathBuf> {
        let main = self.main_worktree_row()?;
        if let Some(desk) = self.desks.iter().find(|d| d.raw_path == main.path) {
            return Some(desk.path.clone());
        }
        Some(path_from_bytes(&main.path))
    }

    /// Reads the main checkout's status off the UI thread, so a branch
    /// row knows whether checking out stashes first. One read per
    /// picker opening is enough: the button is advice about a tree
    /// the reader is looking at elsewhere, and the write itself
    /// re-checks nothing it cannot refuse in git's own words.
    pub fn request_main_dirty(&mut self) {
        if self.main_dirty_rx.is_some() {
            return;
        }
        let Some(main) = self.main_checkout_path() else {
            return;
        };
        let rx = self.spawn_read(move |_repo| {
            let repo = GitOpener.open(&main);
            repo.status().map(|s| !s.is_empty()).unwrap_or(false)
        });
        self.main_dirty_rx = Some(rx);
    }

    /// Submits a picker write through the shared job queue (the same
    /// `Client::submit` every `act::*` verb uses) and remembers what
    /// its finish owes. False when the queue is shutting down.
    fn submit_picker_write(&mut self, job: Box<dyn Job>, follow: DeskFollow) -> bool {
        let job_name = job.name().to_string();
        // A checkout in this window's own checkout swaps the files under
        // the rail in place, with no desk switch to begin the switch.
        let in_place =
            matches!(&follow, DeskFollow::SwitchToPath(path) if *path == self.here_bytes);
        if gitten_app::act::Client::submit(self, job) {
            if in_place {
                self.changes.switch = changes::switch::hold(self);
            }
            self.pending_desk_action = Some(PendingDeskAction { job_name, follow });
            true
        } else {
            self.say_plain("the job queue is shutting down");
            false
        }
    }

    /// Check out row `at`'s branch in the main checkout, then land on
    /// its tab. A branch already checked out somewhere only switches.
    /// Main's uncommitted changes park first, under a message naming
    /// the branch they were parked for.
    pub fn checkout_branch_row(&mut self, at: usize) {
        if let Some(row) = self.desk_branch_rows.get(at).cloned() {
            self.checkout_branch(&row);
        }
    }

    /// [`State::checkout_branch_row`] for a branch named elsewhere.
    pub fn checkout_branch(&mut self, row: &BranchRow) {
        if let Some(path) = &row.open_path {
            self.pick_desk(path);
            return;
        }
        let (Some(main), Some(main_path)) = (self.main_worktree_row(), self.main_checkout_path())
        else {
            self.say_plain("no main checkout to check out in");
            return;
        };
        let repo = GitOpener.open(&main_path);
        let branch_shown = String::from_utf8_lossy(row.branch_name()).into_owned();
        let stash = || Some(format!("gitten: before {branch_shown}"));
        let job: Box<dyn Job> = match &row.target {
            Target::Local(name) => {
                if self.main_dirty {
                    Box::new(Write::stash_and_checkout(
                        &repo,
                        name.as_bytes().to_vec(),
                        stash(),
                    ))
                } else {
                    Box::new(Write::checkout(&repo, name.as_bytes().to_vec()))
                }
            }
            Target::Remote { remote, branch } => {
                let remote = remote.as_bytes().to_vec();
                let branch = branch.as_bytes().to_vec();
                if self.main_dirty {
                    Box::new(Write::stash_and_checkout_tracking(
                        &repo,
                        remote,
                        branch,
                        stash(),
                    ))
                } else {
                    Box::new(Write::checkout_tracking(&repo, remote, branch))
                }
            }
            Target::Detached => return,
        };
        self.close_desk_picker();
        self.submit_picker_write(job, DeskFollow::SwitchToPath(main.path.clone()));
    }

    /// Give row `at`'s branch a new worktree under the configured
    /// root and land on its tab once the listing shows it. A branch
    /// already checked out somewhere only switches.
    pub fn new_worktree_for_branch_row(&mut self, at: usize) {
        if let Some(row) = self.desk_branch_rows.get(at).cloned() {
            self.new_worktree_for_branch(&row);
        }
    }

    /// [`State::new_worktree_for_branch_row`] for a branch named elsewhere.
    pub fn new_worktree_for_branch(&mut self, row: &BranchRow) {
        if let Some(path) = &row.open_path {
            self.pick_desk(path);
            return;
        }
        let Some(main_path) = self.main_checkout_path() else {
            self.say_plain("no main checkout to branch a worktree from");
            return;
        };
        let branch_shown = String::from_utf8_lossy(row.branch_name()).into_owned();
        let path = gitten_app::desks::new_worktree_path(
            &self.host.worktrees_dir,
            &main_path,
            &branch_shown,
        );
        let path_bytes = path.as_os_str().as_encoded_bytes().to_vec();
        let (base, new_branch): (Vec<u8>, Option<Vec<u8>>) = match &row.target {
            Target::Local(name) => (name.as_bytes().to_vec(), None),
            Target::Remote { remote, branch } => (
                format!("{}/{}", remote.to_string_lossy(), branch.to_string_lossy()).into_bytes(),
                Some(branch.as_bytes().to_vec()),
            ),
            Target::Detached => return,
        };
        let repo = GitOpener.open(&main_path);
        let job: Box<dyn Job> = Box::new(Write::worktree_add(
            &repo,
            path_bytes.clone(),
            base,
            new_branch,
        ));
        self.close_desk_picker();
        self.submit_picker_write(job, DeskFollow::OpenPath(path_bytes));
    }

    /// A finished picker write's follow-up: land on the checkout it
    /// made, or remember a new worktree to open when its listing lands.
    fn apply_desk_follow(&mut self, follow: DeskFollow) {
        match follow {
            DeskFollow::SwitchToPath(path) => {
                if let Some(at) = self.desks.iter().position(|d| d.raw_path == path) {
                    self.switch_desk(at);
                }
            }
            DeskFollow::OpenPath(path) => {
                self.pending_open_path = Some(path);
                self.try_open_pending_path();
            }
            DeskFollow::AfterFetch(fetch) => {
                // The fetch landed the head in its local branch; now the
                // checkout or worktree the reader asked for, as a second
                // write with its own follow-up.
                let repo = GitOpener.open(&path_from_bytes(&fetch.main_path));
                let local = fetch.local_branch.as_bytes().to_vec();
                let (job, follow): (Box<dyn Job>, DeskFollow) =
                    if let Some(path) = fetch.worktree_path.clone() {
                        (
                            Box::new(Write::worktree_add(&repo, path.clone(), local, None)),
                            DeskFollow::OpenPath(path),
                        )
                    } else if fetch.stash {
                        (
                            Box::new(Write::stash_and_checkout(
                                &repo,
                                local.clone(),
                                Some(format!("gitten: before {}", fetch.local_branch)),
                            )),
                            DeskFollow::SwitchToPath(fetch.main_path.clone()),
                        )
                    } else {
                        (
                            Box::new(Write::checkout(&repo, local)),
                            DeskFollow::SwitchToPath(fetch.main_path.clone()),
                        )
                    };
                self.submit_picker_write(job, follow);
            }
        }
    }

    /// The worktree holding the pull request's local branch, when one
    /// does — opening the row then only switches, and the fetch the
    /// actions would otherwise run is refused by git for a checked-out
    /// branch anyway.
    pub fn pr_open_path(&self) -> Option<Vec<u8>> {
        let local = self.desk_pr.as_ref()?.local_branch();
        self.worktrees
            .iter()
            .find(|w| !w.bare && w.branch.as_deref() == Some(local.as_bytes()))
            .map(|w| w.path.clone())
    }

    /// Open the filter's pull request: fetch its head into `pr/N`
    /// (force-updated, so a re-open sees the current head) on the main
    /// checkout's handle, then check it out there or give it a
    /// worktree — exactly as a branch row. A forge publishing no head
    /// ref disables the row; asking anyway only repeats its reason.
    pub fn open_pull_request(&mut self, new_worktree: bool) {
        let Some(pr) = self.desk_pr.clone() else {
            return;
        };
        if let Some(reason) = &pr.disabled_reason {
            self.say_plain(reason);
            return;
        }
        if let Some(path) = self.pr_open_path() {
            self.pick_desk(&path);
            return;
        }
        let (Some(main), Some(main_path)) = (self.main_worktree_row(), self.main_checkout_path())
        else {
            self.say_plain("no main checkout to check out in");
            return;
        };
        let Some(head_ref) = pr.head_ref.clone() else {
            return;
        };
        let local = pr.local_branch();
        let worktree_path = if new_worktree {
            let path =
                gitten_app::desks::new_worktree_path(&self.host.worktrees_dir, &main_path, &local);
            Some(path.as_os_str().as_encoded_bytes().to_vec())
        } else {
            None
        };
        let repo = GitOpener.open(&main_path);
        let job: Box<dyn Job> = Box::new(Write::fetch_refspec(
            &repo,
            pr.remote.clone().into_bytes(),
            head_ref.into_bytes(),
            local.clone().into_bytes(),
        ));
        let follow = DeskFollow::AfterFetch(PullFetchFollow {
            local_branch: local,
            main_path: main.path.clone(),
            worktree_path,
            stash: self.main_dirty,
        });
        self.close_desk_picker();
        self.submit_picker_write(job, follow);
    }

    fn try_open_pending_path(&mut self) {
        let Some(path) = self.pending_open_path.clone() else {
            return;
        };
        // The configured root is spelled as written (`/var/…` under a
        // symlinked temp dir); git's listing canonicalizes. Compare
        // canonical paths, or the new tab never matches its row.
        let wanted = canonical_path(&path_from_bytes(&path));
        if let Some(at) = self
            .desks
            .iter()
            .position(|d| d.raw_path == path || canonical_path(&d.path) == wanted)
        {
            self.pending_open_path = None;
            self.switch_desk(at);
        }
    }

    /// Opens the worktree picker. Opening it counts as looking: every listed
    /// worktree's HEAD is marked seen and saved, while the rows that were
    /// fresh when it opened keep their `new` tag until it closes.
    pub fn open_desk_picker(&mut self) {
        if self.popover == Some(Popover::Desks) {
            return;
        }
        self.sync_desk_entries();
        self.desks_fresh_open = self
            .desk_entries
            .iter()
            .filter(|e| e.fresh)
            .map(|e| e.path.clone())
            .collect();
        let before = self.opened.clone();
        self.opened.mark_seen(&self.worktrees);
        if self.opened != before {
            self.save_desks();
        }
        self.popover = Some(Popover::Desks);
        self.desks_filter = TextEdit::new("");
        self.desks_selected = 0;
        self.sync_desk_entries();
        self.request_desk_survey();
        self.request_main_dirty();
    }

    pub fn close_desk_picker(&mut self) {
        if self.popover == Some(Popover::Desks) {
            self.popover = None;
            self.desks_fresh_open.clear();
            self.sync_desk_entries();
        }
    }

    /// Opens `path` as a tab (appended if new), switches to it and saves.
    pub fn open_desk(&mut self, path: &[u8]) {
        let before = self.opened.clone();
        self.opened.open(path);
        if self.opened != before {
            self.save_desks();
        }
        if self.popover == Some(Popover::Desks) {
            self.popover = None;
            self.desks_fresh_open.clear();
        }
        self.sync_desk_entries();
        if let Some(i) = self.desks.iter().position(|d| d.raw_path == path) {
            self.switch_desk(i);
        }
    }

    /// Opens a picker row: switches to the worktree and closes the picker.
    pub fn pick_desk(&mut self, path: &[u8]) {
        self.open_desk(path);
    }

    /// Closes `path`'s tab. Never deletes the worktree. Closing the active
    /// tab switches to the tab on its right, else on its left; the last tab
    /// refuses to close.
    pub fn close_desk(&mut self, path: &[u8]) {
        let Some(next) = self.opened.neighbour_after_close(path) else {
            return;
        };
        if !self.opened.close(path) {
            return;
        }
        self.save_desks();
        if self.hovered_desk.as_deref() == Some(path) {
            self.hovered_desk = None;
        }
        let was_here = self.here_bytes == path;
        self.sync_desk_entries();
        if was_here && let Some(i) = self.desks.iter().position(|d| d.raw_path == next) {
            self.switch_desk(i);
        }
    }

    pub fn close_active_desk(&mut self) {
        let path = self
            .desks
            .iter()
            .find(|d| d.here)
            .map(|d| d.raw_path.clone())
            .unwrap_or_else(|| self.here_bytes.clone());
        if !path.is_empty() {
            self.close_desk(&path);
        }
    }

    /// A window focus transition: coming back reads the repository again,
    /// since whoever looked away was likely changing it. The watch sees most
    /// of that by itself; this covers what it cannot (another worktree's
    /// files, a filesystem that reports nothing).
    pub fn focus_changed(&mut self, focused: bool, tx: &mut Tx) {
        if focused && !self.window_focused {
            self.live.touch();
            tx.request_poll();
        }
        self.window_focused = focused;
    }

    fn request_desk_survey(&mut self) {
        // One in flight is enough: its answer is at most a moment old.
        if self.desk_survey_rx.is_some() {
            return;
        }
        if self.waker.get().is_some() && self.answered("branches") {
            self.start_desk_survey();
        } else {
            self.desk_survey_pending = true;
        }
    }

    fn start_desk_survey(&mut self) {
        self.desk_survey_pending = false;
        self.desk_survey_id += 1;
        let id = self.desk_survey_id;
        let worktrees = self.worktrees.clone();
        let trunk = self.trunk.clone();
        let opened = self.opened.clone();
        let here = self.here_bytes.clone();
        let rx = self.spawn_read(move |repo| {
            let entries =
                gitten_app::desks::survey(repo, &worktrees, trunk.as_deref(), &opened, &here);
            (id, entries)
        });
        self.desk_survey_rx = Some(rx);
    }

    fn install_survey(&mut self, entries: Vec<Entry>) {
        self.desk_entries = entries;
        self.sync_desk_entries();
    }

    pub fn show(&mut self, screen: Screen) {
        if self.screen != screen {
            self.drop_question();
        }
        self.screen = screen;
        let picker = self.popover == Some(Popover::Desks);
        self.popover = None;
        if picker {
            self.desks_fresh_open.clear();
            self.sync_desk_entries();
        }
    }
}

/// One background read, counted from its start to its answer.
struct InFlight(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl InFlight {
    fn new(count: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        InFlight(count.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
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
                raw_path: w.path.clone(),
                kind,
                here: w.path == here,
            }
        })
        .collect();
    sort_desks(&mut out);
    out
}

pub fn desk_kind(name: &str, trunk: Option<&str>) -> DeskKind {
    if trunk == Some(name) {
        DeskKind::Trunk
    } else if gitten_core::branchmap::is_agent_branch(name) {
        DeskKind::Agent
    } else {
        DeskKind::Mine
    }
}

fn canonical_path(path: &std::path::Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// This checkout first, then trunk, then the rest as listed.
fn sort_desks(desks: &mut [Desk]) {
    desks.sort_by_key(|d| (!d.here, d.kind != DeskKind::Trunk));
}

/// Startup hands the worker threads a way to wake the frame loop.
pub fn setup(s: &mut State, waker: Waker) {
    // Set once; a hot reload running this again keeps the first.
    let _ = s.waker.set(waker);
    // An answer may have landed while there was nothing to wake.
    if let Some(wake) = s.waker.get() {
        wake();
    }
    if s.desk_survey_pending && s.answered("branches") {
        s.start_desk_survey();
    }
}

/// Every poll: fold in finished writes and landed reads. True when something
/// on screen changed; work still in flight wakes the loop itself.
pub fn poll(s: &mut State, _t: f64, tx: &mut Tx) -> bool {
    // The desk keeps its section current as it is left, so a switch (or a
    // relaunch) finds it remembered. Saves only on a change.
    s.remember_section();
    // They move through `Live` offsets, which wake the next frame themselves.
    s.tab_pill.tick(tx.clock());
    s.pills.tick(tx.clock());
    let mut changed = crate::repos::poll(s, tx);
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
            // A picker write's finish owes the window a landing (the
            // checkout's tab, a new worktree's tab). Taken whatever the
            // outcome: a refusal lands nowhere and clears the debt.
            let follow = match s.pending_desk_action.as_ref() {
                Some(p) if p.job_name == name => s.pending_desk_action.take().map(|p| p.follow),
                _ => None,
            };
            let landed_ok = outcome.is_ok();
            match outcome {
                Ok(()) => {
                    let committed = (name == "commit")
                        .then(|| s.pending_commit.take())
                        .flatten();
                    let here = committed.as_ref() == Some(&s.here_bytes);
                    // Staging shows itself: the row moves to its section.
                    if here {
                        s.summary = TextEdit::new("");
                        s.description = TextEdit::new("");
                        s.notice = Some(Notice::new("Committed", Kind::Committed));
                    } else if let Some(desk) = committed {
                        // The window has moved on, and undoing is of the
                        // desk it is on.
                        s.drafts.remove(&desk);
                        s.say_done("Committed");
                    } else if !name.starts_with("stage ") && !name.starts_with("unstage ") {
                        s.say_done(&done.unwrap_or_else(|| format!("{name} done")));
                    }
                }
                Err(error) => s.say_failed(&error),
            }
            if name == "commit" {
                s.pending_commit = None;
            }
            s.refresh();
            if landed_ok && let Some(follow) = follow {
                s.apply_desk_follow(follow);
            }
            changed = true;
        }
    }
    // Desk names before this poll's worktree listings land, for the
    // rename roll below: only a listing that lands can rename a tab.
    let mut names_before: Option<std::collections::HashMap<Vec<u8>, String>> = None;
    let was_loading = s.loading > 0;
    while let Ok(landed) = s.landed_rx.try_recv() {
        let mut animated = false;
        let mut files = false;
        let took = s.take(landed, |s, reload| {
            files = matches!(reload, Reload::Files { .. });
            if matches!(reload, Reload::Worktrees { .. }) && names_before.is_none() {
                names_before = Some(
                    s.desks
                        .iter()
                        .map(|d| (d.raw_path.clone(), d.name.clone()))
                        .collect(),
                );
            }
            animated = s.animate_files && files;
            if animated {
                s.animate_files = false;
                tx.animated();
            }
        });
        if took {
            if animated {
                changes::switch::landed(s, tx);
            }
            if files {
                changes::files_landed(s, tx);
            }
            changed = true;
        }
    }
    // A branch changed under a desk that was already drawn — a checkout
    // in place, or one made elsewhere: its old name rolls away in the
    // tab. Only desks present before and after count, so opening,
    // closing and switching tabs never start a roll; the new name's own
    // rise is its keyed label's entrance, and this commit is animated so
    // the entrance (and the tab width's glide to it) actually plays.
    if let Some(before) = names_before {
        let now = tx.clock();
        let reduced = s.review.is_reduced_motion();
        for desk in &s.desks {
            let Some(old) = before.get(&desk.raw_path) else {
                continue;
            };
            if old == &desk.name || reduced {
                continue;
            }
            s.renames.retain(|g| g.path != desk.raw_path);
            s.renames.push(DeskRename {
                path: desk.raw_path.clone(),
                old: old.clone(),
                born: now,
                going: false,
            });
            changed = true;
        }
        if !s.renames.is_empty() {
            tx.animated();
            tx.wake_at(now + f64::from(crate::tokens::motion::TAB_RENAME_S) + 0.08);
        }
    }
    // Let the ghosts go on a later frame than the one that mounted them
    // (mounted already travelling, an old name would never be seen at
    // rest), and retire each when its beat ends or its tab closes.
    {
        let now = tx.clock();
        let total = f64::from(crate::tokens::motion::TAB_RENAME_S) + 0.08;
        s.renames
            .retain(|g| s.opened.is_open(&g.path) && now - g.born < total);
        let mut flipped = false;
        for g in &mut s.renames {
            if !g.going && now > g.born {
                g.going = true;
                flipped = true;
            }
        }
        if flipped {
            tx.animated();
            changed = true;
        }
    }
    let landed_survey = match s.desk_survey_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(answer) => Some(Some(answer)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        },
        None => None,
    };
    let landed_dirty = match s.main_dirty_rx.as_ref() {
        Some(rx) => match rx.try_recv() {
            Ok(dirty) => Some(dirty),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(false),
        },
        None => None,
    };
    if let Some(dirty) = landed_dirty {
        s.main_dirty_rx = None;
        s.main_dirty = dirty;
        changed = true;
    }
    if let Some(answer) = landed_survey {
        s.desk_survey_rx = None;
        if let Some((id, entries)) = answer
            && id == s.desk_survey_id
        {
            s.install_survey(entries);
            changed = true;
        }
    }
    if let Some(rx) = &s.operation_rx {
        match rx.try_recv() {
            Ok(operation) => {
                s.operation_rx = None;
                changed |= s.operation != operation;
                s.operation = operation;
            }
            Err(TryRecvError::Disconnected) => s.operation_rx = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    if changed {
        s.show_current_file();
    }
    if was_loading && s.loading == 0 {
        s.live.landed();
    }
    crate::live::tick(s, tx);
    changed |= crate::notice::tick(s, tx);
    s.remember_changed();
    let screens = crate::screens::poll(s, tx);
    if s.hold_loading
        && (s.pending_jobs > 0 || s.reads.load(std::sync::atomic::Ordering::Relaxed) > 0)
    {
        std::thread::sleep(Duration::from_millis(4));
    }
    // The last answer of a wave may be a stale one, and `loading` still has
    // to leave the screen.
    let settled = was_loading && s.loading == 0;
    changed || screens || settled
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The section memory's capture rule: a desk's own three views map to
    /// desk views (and back), and the window-global screens map to
    /// nothing — they are never remembered onto a desk, so leaving
    /// Settings by clicking a tab lands on that desk's own view.
    #[test]
    fn only_the_desks_own_views_are_remembered() {
        for (screen, view) in [
            (Screen::Changes, DeskView::Changes),
            (Screen::Review, DeskView::Review),
            (Screen::History, DeskView::History),
        ] {
            assert_eq!(screen.desk_view(), Some(view));
            assert_eq!(screen_of(view), screen);
        }
        assert_eq!(Screen::Map.desk_view(), None);
        assert_eq!(Screen::Operations.desk_view(), None);
        assert_eq!(Screen::Settings.desk_view(), None);
        assert_eq!(Screen::VIEWS.len(), 3);
    }

    #[test]
    fn two_branches_on_one_commit_share_its_entry_in_order() {
        let branch = |name: &str, commit: &str| Branch {
            name: name.into(),
            commit: commit.into(),
            upstream: None,
            head: false,
        };
        let heads = heads_of(&[
            branch("main", "a"),
            branch("topic", "a"),
            branch("old", "b"),
        ]);
        assert_eq!(heads["a"], ["main", "topic"]);
        assert_eq!(heads["b"], ["old"]);
    }

    /// The survey leaves this window's own row alone, so the files list fills
    /// it, whichever of the two lands first.
    #[test]
    fn the_pickers_row_for_this_desk_counts_its_files() {
        let mut status = gitten_core::status::Status::default();
        for path in ["a", "b"] {
            status.untracked.push(gitten_core::status::UntrackedEntry {
                path: gitten_core::status::PathBytes::from_bytes(path.as_bytes()),
            });
        }
        let rows = || {
            ["/r/here", "/r/other"].map(|path| Entry {
                path: path.into(),
                name: path.into(),
                ahead: None,
                dirty: None,
                when: None,
                contained: false,
                fresh: false,
                open: false,
            })
        };
        for survey_first in [true, false] {
            let mut s = State {
                here_bytes: b"/r/here".to_vec(),
                ..State::nowhere()
            };
            let files = Reloaded::Files {
                label: String::new(),
                prepared: files::prepare(&status, "", Default::default()),
            };
            if survey_first {
                s.install_survey(rows().to_vec());
                assert!(s.desk_entries.iter().all(|e| e.dirty.is_none()));
            }
            let reload = Reload::Files { hunk_counts: true };
            s.land(reload, Ok(files), Ready::Nothing);
            if !survey_first {
                s.install_survey(rows().to_vec());
            }
            let count = |path: &[u8]| {
                s.desk_entries
                    .iter()
                    .find(|e| e.path == path)
                    .unwrap()
                    .dirty
            };
            assert_eq!(count(b"/r/here"), Some(2), "survey first: {survey_first}");
            assert_eq!(count(b"/r/other"), None);
        }
    }

    /// A wave's answers come back in whatever order the reads finish.
    #[test]
    fn landing_order_does_not_change_what_lands() {
        let worktree = |path: &str, branch: &str| Worktree {
            path: path.into(),
            head: "a".repeat(40),
            branch: Some(branch.into()),
            bare: false,
            lock: None,
            prunable: None,
        };
        let local = vec![Branch {
            name: "main".into(),
            commit: "a".repeat(40),
            upstream: None,
            head: false,
        }];
        let answer = |reload: &Reload| match reload {
            Reload::Files { .. } => Reloaded::Files {
                label: String::new(),
                prepared: files::prepare(&Default::default(), "", Default::default()),
            },
            Reload::Branches => Reloaded::Branches {
                label: String::new(),
                prepared: gitten_app::panes::branches::prepare(&local, &[], None, &[], ""),
                head: None,
                local: local.clone(),
                remote_branches: Vec::new(),
                remotes: Vec::new(),
                warning: None,
                trunk: Some("main".into()),
            },
            Reload::Stashes => Reloaded::Stashes {
                label: String::new(),
                stashes: Vec::new(),
            },
            Reload::Worktrees { .. } => Reloaded::Worktrees {
                label: String::new(),
                // Neither this checkout nor trunk is listed first.
                worktrees: vec![
                    worktree("/r/one", "one"),
                    worktree("/r/agent", "agent/x"),
                    worktree("/r/main", "main"),
                    worktree("/r/here", "topic"),
                ],
                here: b"/r/here".to_vec(),
            },
            _ => Reloaded::Commits {
                prepared: gitten_app::panes::commits::prepare(Vec::new()),
                label: None,
            },
        };
        let land = |order: [usize; 5]| {
            let mut s = State {
                repo_path: "/r/here".into(),
                ..State::nowhere()
            };
            let reloads = s.all_reloads();
            for i in order {
                let loaded = answer(&reloads[i]);
                s.land(reloads[i].clone(), Ok(loaded), Ready::Nothing);
            }
            let desks: Vec<_> = s.desks.iter().map(|d| (d.name.clone(), d.kind)).collect();
            let local: Vec<_> = s.local.iter().map(|b| b.name.clone()).collect();
            (desks, s.trunk.clone(), local, s.opened.clone())
        };
        // `all_reloads`: files, branches, stashes, worktrees, commits.
        let first = land([0, 1, 2, 3, 4]);
        assert_eq!(
            first.0,
            [
                ("topic".to_string(), DeskKind::Mine),
                ("main".to_string(), DeskKind::Trunk),
                ("one".to_string(), DeskKind::Mine),
                ("agent/x".to_string(), DeskKind::Agent),
            ]
        );
        for order in [[3, 1, 0, 2, 4], [4, 3, 2, 1, 0], [2, 3, 4, 0, 1]] {
            assert_eq!(land(order), first, "{order:?}");
        }
    }
}
