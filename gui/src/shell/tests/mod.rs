use super::panes as app_panes;
use super::{
    ago_text, bare_launch_view, config, epoch_ms, expand_project_path, input, open_recent,
    push_label, repo_title, same_project_path, settings_window, staging_text, sync_text,
    window_options, CommitDraft, DevShell, GitError, Notice, Open, Pane, Prompt, Refresh, Screen,
    Spot, Writes, TITLE_H,
};
use crate::views::commits::Commits;
use crate::views::workspace;
use gitten_app::cli::{Source, View};
use gitten_app::jobs::{Generation, Job, Runner, Submitter};
use gitten_core::host::Host;
use gitten_core::status::Status;
use gitten_core::Commit;
use gitten_git::{Pair, Repo};
use gpui::{AppContext as _, TestAppContext};
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

mod branches;
mod dispatch;
mod document;
mod files;
mod history;
mod keys;
mod panes;
mod project;
mod prompts;
mod refresh;
mod refs;
mod settings;
mod status;
mod title;

struct ExtensionPane {
    ran: Rc<Cell<bool>>,
    generation: Rc<Cell<Generation>>,
}

impl ExtensionPane {
    /// What a verb looks like from a pane that did not ship with the app:
    /// aim a [`gitten_app::verbs::Write`] at the handed repository and
    /// hand it to the handed queue. No field of the shell is reached, no
    /// built-in is special-cased — these are the same two rails
    /// `files.stage` rides.
    fn stage_like_a_builtin(&self, writes: &Writes) -> bool {
        let job = gitten_app::verbs::Write::stage(&writes.repo, b"notes.md".to_vec());
        let queued = writes.send(Box::new(job));
        self.ran.set(queued);
        queued
    }
}

impl Pane for ExtensionPane {
    fn mode(&self) -> &'static str {
        "extension"
    }

    fn label(&self, _: &gpui::App) -> String {
        "extension pane".into()
    }

    fn refresh(
        &self,
        target: Generation,
        _: &Host,
        _: &gitten_core::differ::Overrides,
        repo: gitten_git::Handle,
    ) -> Option<Refresh> {
        if self.generation.get() >= target {
            return None;
        }
        let generation = self.generation.clone();
        Some(Refresh::new(
            target,
            move || {
                repo.status()?;
                Ok("extension-owned data".to_string())
            },
            move |value: String, _, _| {
                assert_eq!(value, "extension-owned data");
                generation.set(target);
                Ok(())
            },
        ))
    }

    fn commands(&self) -> &[&'static str] {
        &["extension.toggle", "extension.stage"]
    }

    fn run(&self, command: &str, _: &Host, writes: Option<&Writes>, _: &mut gpui::App) -> bool {
        match (command, writes) {
            ("extension.toggle", _) => {
                self.ran.set(true);
                true
            }
            // A fixture has no repository to write through; `None` here is
            // the same honest nothing a built-in verb answers.
            ("extension.stage", Some(writes)) => self.stage_like_a_builtin(writes),
            _ => false,
        }
    }
}

struct Succeed;

impl Job for Succeed {
    fn name(&self) -> &str {
        "succeed"
    }

    fn run(self: Box<Self>) -> Result<(), String> {
        Ok(())
    }
}

struct RefreshRepo {
    calls: Arc<AtomicUsize>,
}

impl Repo for RefreshRepo {
    fn log(&self, _: usize) -> gitten_git::Result<Vec<Commit>> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(vec![Commit {
            sha: "1".into(),
            short: "1".into(),
            parents: Box::from(&[][..]),
            author: "test".into(),
            timestamp: 0,
            subject: "refreshed".into(),
        }])
    }

    fn pairs(&self, _: &str) -> gitten_git::Result<Vec<Pair>> {
        Ok(Vec::new())
    }

    fn status(&self) -> gitten_git::Result<Status> {
        Ok(Status::default())
    }

    fn describe(&self) -> String {
        "refreshed".into()
    }
}

/// A shell on one commits screen, with whatever picker is named open and
/// one key of a chord half-typed — the state `esc` meets most often.
fn shell(which: Option<Open>, cx: &mut TestAppContext) -> gpui::Entity<DevShell> {
    cx.new(|cx| {
        // The live host, so anything a test dispatches through
        // `config::host` finds one — tests that care replace it.
        cx.set_global(config::Active(Rc::new(Host::new())));
        let host = config::host(cx);
        let commits = cx.new(|_| Commits::new(Vec::new(), host.clone()));
        let diff = cx.new(|cx| crate::views::diff::Diff::new(Vec::new(), host.clone(), cx));
        let jobs = Runner::new();
        DevShell {
            which: "commits",
            panes: app_panes::Panes::new(
                "commits",
                Screen::commits(commits, Source::Fixtures, Generation::default(), "repo"),
            ),
            main: Screen::diff(diff, None, Generation::default(), ""),
            has_column: true,
            spot: super::Spot::List,
            head: RefCell::new(None),
            availability: RefCell::new(None),
            request: Cell::new(0),
            loading: Cell::new(false),
            stats: None,
            rediff: None,
            repo: None,
            operation: None,
            bisect: None,
            clipboard: Default::default(),
            rebase_base: None,
            client_arm: None,
            submitter: jobs.submitter(),
            jobs,
            generation: Generation::default(),
            refresh_id: 0,
            refresh_pending: 0,
            refresh_error: None,
            qa_deferred: Vec::new(),
            running: None,
            queued_write: None,
            repo_changed: Arc::new(AtomicU64::new(0)),
            repo_seen: 0,
            refresh_since: 0,
            repo_watch: None,
            repo_watch_path: None,
            repo_wave_at: Instant::now(),
            _window_subs: Vec::new(),
            show_message: false,
            input: None,
            prompt: None,
            search_live: None,
            over: Default::default(),
            open: which,
            error: None,
            error_is_load: false,
            notice: None,
            config: std::path::PathBuf::new(),
            first_render: Cell::new(false),
            title_memo: RefCell::new(None),
            os_title: RefCell::new(None),
            workspace: crate::views::workspace::Workspace::default(),
            drafts: std::collections::HashMap::new(),
            commit_confirm: false,
            last_fetch: None,
            last_push: None,
            status_memo: RefCell::new(None),
            pending_commit_key: None,
            palette_open: false,
            palette_sel: 0,
            palette_field: None,
            palette_sub: None,
            palette_query: String::new(),
            theme_picker_open: false,
            theme_picker_sel: 0,
            theme_picker_field: None,
            theme_picker_sub: None,
            theme_picker_query: String::new(),
            focus: cx.focus_handle(),
            focused: None,
            ongoing: Cell::default(),
            rail_drag: None,
            projects: Vec::new(),
            session_key: String::new(),
            session_path: std::path::PathBuf::new(),
            pending_restore: None,
        }
    })
}

/// A 1200x800 window over a shell on `tree`, which is what both rail
/// tests need: a drawn rail and the handle its rows are addressed on.
fn rail_window(
    cx: &mut TestAppContext,
    tree: Status,
) -> (
    gpui::Entity<DevShell>,
    Arc<RecordingRepo>,
    gpui::VisualTestContext,
) {
    let (shell, repo, _handle) = tree_shell(cx, tree);
    let observed = shell.clone();
    let window = cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: Default::default(),
                    size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
                })),
                ..Default::default()
            },
            move |_, _| observed,
        )
        .unwrap()
    });
    let cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    (shell, repo, cx)
}

// ---------------------------------------------------------- the search

/// A history to filter: alternating authors and subjects, so any query
/// keeps a known half and discards the rest.
fn search_commit(n: usize) -> Commit {
    let even = n.is_multiple_of(2);
    Commit {
        sha: format!("{n:040x}"),
        short: format!("abc00{n}"),
        parents: Box::from(&[][..]),
        author: Arc::from(if even { "ada" } else { "grace" }),
        timestamp: 1_700_000_000 + n as i64,
        subject: if even {
            format!("engine note {n}")
        } else {
            format!("compiler pass {n}")
        },
    }
}

fn search_history() -> Vec<Commit> {
    (0..30).map(search_commit).collect()
}

/// A commits pane with rows *and* a repository behind it — what the
/// history verbs need that the fixture-backed [commits] shell lacks.
/// The keyboard starts on row 0, whose sha is forty zeros and whose
/// short form is `abc000`.
fn history_shell(cx: &mut TestAppContext) -> (gpui::Entity<DevShell>, Arc<RecordingRepo>) {
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let view = cx.new(|_| Commits::new(search_history(), Rc::new(Host::new())));
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.panes.register(
            "commits",
            Screen::commits(view, Source::Fixtures, Generation::default(), "~/src"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle));
    });
    (shell, repo)
}

/// [`shell`] is built with an empty pane; this one carries rows, which is
/// what every search test needs to see move. Replacing by name keeps the
/// root slot — and focus — exactly where they were.
fn commits_shell(cx: &mut TestAppContext) -> gpui::Entity<DevShell> {
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let view = cx.new(|_| Commits::new(search_history(), Rc::new(Host::new())));
        // A live edit reconciles against the file's settings, like every
        // other reader of the host.
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.panes.register(
            "commits",
            Screen::commits(view, Source::Fixtures, Generation::default(), "~/src"),
        );
    });
    shell
}

/// The focused commits pane, for reading what a search did to it.
fn commits_view(shell: &gpui::Entity<DevShell>, cx: &TestAppContext) -> gpui::Entity<Commits> {
    match shell.read_with(cx, |shell, _| shell.active().cloned()) {
        Some(Screen::Commits { view, .. }) => view.clone(),
        _ => panic!("no commits pane under the keyboard"),
    }
}

/// Opens the prompt and types `query` into it the way the platform would:
/// through the field's own edit path, whose event the live filter rides.
#[track_caller]
fn type_query(shell: &gpui::Entity<DevShell>, cx: &mut TestAppContext, query: &str) {
    shell.update(cx, |shell, cx| shell.run_command("commits.search", cx));
    let typed = shell.read_with(cx, |shell, _| shell.input.clone());
    let Some(field) = typed else {
        panic!("no field opened");
    };
    field.update(cx, |field, cx| field.replace(None, query, cx));
    cx.run_until_parked();
}

/// Put real rows in the centre through the door the preview uses — the
/// recording repo answers `a.txt`'s unstaged diff and the sync lands it —
/// because `install_center`'s entity swap does not survive the next
/// preview pass, which re-aims the centre at whatever the cursor names.
fn center_diff(
    shell: &gpui::Entity<DevShell>,
    repo: &Arc<RecordingRepo>,
    cx: &mut gpui::VisualTestContext,
) {
    *repo.unstaged.lock().unwrap() = vec![Pair {
        path: "a.txt".into(),
        old_path: None,
        status: 'M',
        old: vec![Arc::from("alpha"), Arc::from("beta"), Arc::from("gamma")],
        new: vec![Arc::from("alpha"), Arc::from("BETA"), Arc::from("gamma")],
        old_oid: None,
        new_oid: None,
        old_final_newline: true,
        new_final_newline: true,
        binary: false,
    }];
    shell.update(cx, |shell, cx| shell.sync_workspace_preview(cx));
    cx.run_until_parked();
}

/// Let the centre's pipeline settle far enough that its painted frame can
/// be asserted on: the width probe measures on one draw, the renderers
/// reflow on the next, and the frame after is the first that can read
/// where the rule stands. One `update` draws once — the dirty flag a
/// probe's notify raises is picked up by the *next* flush — so the count
/// is three, spelled out rather than looped into something blurrier.
fn settle_center(cx: &mut gpui::VisualTestContext) {
    for _ in 0..3 {
        cx.update(|_, cx| cx.refresh_windows());
    }
    cx.run_until_parked();
}

/// Install the fixture diff into the workspace center instead of the
/// hidden main view: what the keyboard scrolls through the workspace
/// door is the center's rows, not the load buffer's.
fn install_center(shell: &gpui::Entity<DevShell>, raw: &str, cx: &mut TestAppContext) {
    shell.update(cx, |shell, cx| {
        let host = Rc::new(Host::new());
        let center = cx.new(|cx| {
            crate::views::diff::Diff::new(gitten_core::parse_unified_diff(raw), host.clone(), cx)
        });
        shell.workspace.center = Some(center);
    });
}

const ONE_HUNK: &str = "\
diff --git a/one.txt b/one.txt
--- a/one.txt
+++ b/one.txt
@@ -1,3 +1,3 @@
 alpha
-beta
+BETA
 gamma
";

/// The commits list under the keyboard, however far down the registry it
/// sits after other lists registered beside it.
fn column_commits(shell: &gpui::Entity<DevShell>, cx: &TestAppContext) -> String {
    let view = shell.read_with(cx, |shell, _| {
        let at = shell.panes.position("commits").expect("no commits list");
        match shell.panes.iter().nth(at) {
            Some(Screen::Commits { view, .. }) => view.clone(),
            _ => panic!("the column's resident is not a commits list"),
        }
    });
    view.read_with(cx, |v, _| {
        v.current().map(|c| c.sha.clone()).unwrap_or_default()
    })
}

// ---------------------------------------------------------- the file verbs
struct RecordingRepo {
    calls: Arc<std::sync::Mutex<Vec<String>>>,
    head: std::sync::Mutex<gitten_core::refs::HeadState>,
    /// Where main sits against origin/main, moved by the sync verbs the
    /// way a real remote moves it — fetch reveals behind, pull closes
    /// the distance, push spends ahead. Interior-mutable so a test can
    /// set the starting gap.
    distance: std::sync::Mutex<(u32, u32)>,
    /// Set when a verb has left the index conflicted — the state a
    /// refused revert leaves behind, which only the next status read
    /// reveals. Interior-mutable so a test arms it before the verb runs.
    conflict: AtomicBool,
    /// Paths status reports as known to no part of git. Interior-mutable
    /// so a test arms exactly the files its diff fixture talks about —
    /// the fact hunk verbs classify creations by.
    untracked: std::sync::Mutex<Vec<String>>,
    /// What `log` answers — the window of history a rewrite composes
    /// over. Empty until a test serves it.
    log_answer: std::sync::Mutex<Vec<Commit>>,
    /// Which revspecs `pairs` was asked to diff, in order — the record a
    /// main-view load test reads. Separate from [`Self::calls`] so
    /// write assertions never see a read.
    diffs: std::sync::Mutex<Vec<String>>,
    /// What the unstaged side answers for one path — the read the file
    /// preview makes. Empty by default, which is "nothing unstaged" and
    /// therefore no preview at all.
    unstaged: std::sync::Mutex<Vec<Pair>>,
    /// What the staged side answers — the hunk verbs' fresh re-read.
    staged: std::sync::Mutex<Vec<Pair>>,
    /// What `blob_pair` answers. Empty by default: a repository whose
    /// files have no bytes to show, which is every test that is not about
    /// one.
    blob: std::sync::Mutex<gitten_core::blob::Pair>,
    /// What [`Repo::file_lines`] answers — the whole of one side, for a
    /// test that asks for a rendered document. Empty until a test serves
    /// it, which is a file with no lines rather than an unserved read.
    lines: std::sync::Mutex<Vec<Arc<str>>>,
    /// The standing operation the repository reports — a merge or rebase a
    /// lifecycle test wants the window to see.
    operation: std::sync::Mutex<Option<gitten_core::operation::Operation>>,
    /// What the ref sections read, and the write verbs record through
    /// `calls` like every other verb.
    remotes_fixture: std::sync::Mutex<Vec<gitten_core::refs::Remote>>,
    tags: std::sync::Mutex<Vec<gitten_core::refs::Tag>>,
    worktrees: std::sync::Mutex<Vec<gitten_core::worktrees::Worktree>>,
    reflog: std::sync::Mutex<Vec<gitten_core::refs::ReflogEntry>>,
}

impl RecordingRepo {
    fn new(calls: Arc<std::sync::Mutex<Vec<String>>>) -> Self {
        Self {
            calls,
            head: std::sync::Mutex::new(gitten_core::refs::HeadState::Branch {
                name: gitten_core::refs::RefName::from("main"),
                commit: None,
            }),
            distance: std::sync::Mutex::new((0, 0)),
            conflict: AtomicBool::new(false),
            untracked: std::sync::Mutex::new(Vec::new()),
            log_answer: std::sync::Mutex::new(Vec::new()),
            diffs: std::sync::Mutex::new(Vec::new()),
            unstaged: std::sync::Mutex::new(Vec::new()),
            staged: std::sync::Mutex::new(Vec::new()),
            blob: std::sync::Mutex::new(gitten_core::blob::Pair::default()),
            lines: std::sync::Mutex::new(Vec::new()),
            operation: std::sync::Mutex::new(None),
            remotes_fixture: std::sync::Mutex::new(vec![gitten_core::refs::Remote {
                name: gitten_core::refs::RefName::from("origin"),
                urls: vec!["https://example.invalid/x".into()],
            }]),
            tags: std::sync::Mutex::new(Vec::new()),
            worktrees: std::sync::Mutex::new(Vec::new()),
            reflog: std::sync::Mutex::new(Vec::new()),
        }
    }

    fn set_operation(&self, operation: Option<gitten_core::operation::Operation>) {
        *self.operation.lock().unwrap() = operation;
    }

    fn wrote(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }

    /// The revspecs `pairs` was asked for — one entry per diff acquisition.
    fn diffs_wrote(&self) -> Vec<String> {
        self.diffs.lock().unwrap().clone()
    }

    /// Serves `log`'s answer — the same commits the pane shows, which is
    /// what makes a composed plan checkable against what was asked for.
    fn serve_log(&self, commits: Vec<Commit>) {
        *self.log_answer.lock().unwrap() = commits;
    }

    /// Makes the next `revert` refuse the way git does on a conflict:
    /// nonzero, its own words, and unmerged paths left for the status
    /// read that follows to find.
    fn arm_conflict(&self) {
        self.conflict.store(true, Ordering::SeqCst);
    }

    /// Resolves it — the state `git add` leaves behind on a real
    /// machine, which is what a continue needs to find.
    fn clear_conflict(&self) {
        self.conflict.store(false, Ordering::SeqCst);
    }

    /// Detaches HEAD, for the refusal half of the sync tests.
    fn detach(&self) {
        *self.head.lock().unwrap() = gitten_core::refs::HeadState::Detached {
            commit: "0123456789abcdef".into(),
        };
    }

    /// Names paths the next `status` read reports as untracked — the
    /// fact a hunk verb classifies a creation by.
    fn arm_untracked(&self, paths: &[&str]) {
        *self.untracked.lock().unwrap() = paths.iter().map(|p| p.to_string()).collect();
    }

    /// The tracking pair the branches read reports for main.
    fn counts(&self) -> (u32, u32) {
        *self.distance.lock().unwrap()
    }
}

/// One modelled local branch, for the fakes' ref pictures.
fn branch_ref(name: &str, head: bool) -> gitten_core::refs::Branch {
    gitten_core::refs::Branch {
        name: gitten_core::refs::RefName::from(name),
        commit: "0123456789abcdef0123456789abcdef01234567".into(),
        upstream: None,
        head,
    }
}

/// Serves every verb by writing down what was asked of it — the fake a
/// dispatch test needs, standing where the binary implementation stands in
/// a live window.
impl Repo for RecordingRepo {
    fn file_lines(
        &self,
        _: &gitten_core::source::DiffSource,
        _: &[u8],
        _: u64,
    ) -> gitten_git::Result<Vec<Arc<str>>> {
        Ok(self.lines.lock().unwrap().clone())
    }

    fn pairs_unstaged(&self, _: Option<&[u8]>) -> gitten_git::Result<Vec<Pair>> {
        Ok(self.unstaged.lock().unwrap().clone())
    }

    fn pairs_staged(&self, _: Option<&[u8]>) -> gitten_git::Result<Vec<Pair>> {
        Ok(self.staged.lock().unwrap().clone())
    }

    fn pair_untracked(&self, path: &[u8]) -> gitten_git::Result<Option<Pair>> {
        Ok(self
            .untracked
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.as_bytes() == path)
            .then(|| Pair {
                path: String::from_utf8_lossy(path).into_owned(),
                old_path: None,
                status: 'A',
                old: Vec::new(),
                new: vec![Arc::from("first"), Arc::from("second")],
                old_oid: None,
                new_oid: None,
                old_final_newline: true,
                new_final_newline: true,
                binary: false,
            }))
    }

    fn index_blob_oid(&self, _: &[u8]) -> gitten_git::Result<Option<String>> {
        Ok(None)
    }

    fn head_blob_oid(&self, _: &[u8]) -> gitten_git::Result<Option<String>> {
        Ok(None)
    }

    fn operation(&self) -> Option<gitten_core::operation::Operation> {
        *self.operation.lock().unwrap()
    }

    fn log(&self, _: usize) -> gitten_git::Result<Vec<Commit>> {
        Ok(self.log_answer.lock().unwrap().clone())
    }

    fn pairs(&self, revspec: &str) -> gitten_git::Result<Vec<Pair>> {
        self.diffs.lock().unwrap().push(revspec.to_string());
        Ok(Vec::new())
    }

    fn blob_pair(
        &self,
        _: &gitten_core::source::DiffSource,
        _: &[u8],
        _: u64,
    ) -> gitten_git::Result<gitten_core::blob::Pair> {
        Ok(self.blob.lock().unwrap().clone())
    }

    fn status(&self) -> gitten_git::Result<Status> {
        // A standing tree rather than an empty answer: a real repository
        // still has changes after a write, and the re-acquire a successful
        // job schedules must find rows to put the keyboard back on.
        let mut tree = Status::default();
        // The refused revert's leftover: unmerged paths in the index,
        // found by the re-read the failure schedules.
        if self.conflict.load(Ordering::SeqCst) {
            tree.conflicts.push(gitten_core::status::ConflictEntry {
                path: "poem.txt".into(),
                state: gitten_core::status::ConflictKind::BothModified,
                kind: gitten_core::status::Kind::File,
                submodule: Default::default(),
            });
        }
        tree.staged.push(gitten_core::status::StagedEntry {
            path: "gone.txt".into(),
            change: gitten_core::status::Change::Deleted,
            old_path: None,
            kind: gitten_core::status::Kind::File,
            submodule: Default::default(),
        });
        tree.unstaged.push(gitten_core::status::UnstagedEntry {
            path: "notes.md".into(),
            change: gitten_core::status::Change::Modified,
            kind: gitten_core::status::Kind::File,
            submodule: Default::default(),
        });
        for path in self.untracked.lock().unwrap().iter() {
            tree.untracked.push(gitten_core::status::UntrackedEntry {
                path: path.as_str().into(),
            });
        }
        Ok(tree)
    }

    fn describe(&self) -> String {
        "recorded".into()
    }

    fn stage(&self, path: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stage {}", String::from_utf8_lossy(path)));
        Ok(())
    }

    fn unstage(&self, path: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("unstage {}", String::from_utf8_lossy(path)));
        Ok(())
    }

    fn commit(&self, message: &str) -> gitten_git::Result<String> {
        self.calls.lock().unwrap().push(format!("commit {message}"));
        Ok("f00d".into())
    }

    fn reset(&self, mode: gitten_core::refs::ResetMode, target: &[u8]) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "reset {} {}",
            mode.flag(),
            String::from_utf8_lossy(target)
        ));
        Ok(())
    }

    fn revert(&self, commit: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("revert {}", String::from_utf8_lossy(commit)));
        if self.conflict.load(Ordering::SeqCst) {
            // git's own sentence for the case, close enough to be
            // recognised: refused, and the question left in the tree.
            return Err("error: could not revert 0000000...".into());
        }
        Ok(())
    }

    fn rebase_todo(
        &self,
        upstream: &[u8],
        script: &gitten_git::TodoScript,
    ) -> gitten_git::Result<()> {
        // The plan travels in the record lossily — these shas are hex
        // and the assertions read them; the real bytes are covered by
        // the git crate's own tests.
        self.calls.lock().unwrap().push(format!(
            "rebase onto {} with plan {}",
            String::from_utf8_lossy(upstream),
            String::from_utf8_lossy(&script.emit())
        ));
        Ok(())
    }

    fn rebase_onto(&self, upstream: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("rebase onto {}", String::from_utf8_lossy(upstream)));
        Ok(())
    }

    fn rebase_abort(&self) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push("rebase abort".into());
        Ok(())
    }

    fn rebase_continue(&self) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push("rebase continue".into());
        Ok(())
    }

    fn amend(&self, message: &str) -> gitten_git::Result<String> {
        self.calls.lock().unwrap().push(format!("amend {message}"));
        Ok("f00d".into())
    }

    fn discard(&self, path: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("discard {}", String::from_utf8_lossy(path)));
        Ok(())
    }

    // The patch verbs: the bytes are the payload and no test reads them
    // back here — recording the size says "it arrived whole" without a
    // wall of patch text in the assertion.
    fn stage_patch(&self, patch: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stage-patch {} bytes", patch.len()));
        Ok(())
    }

    fn unstage_patch(&self, patch: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("unstage-patch {} bytes", patch.len()));
        Ok(())
    }

    fn discard_patch(&self, patch: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("discard-patch {} bytes", patch.len()));
        Ok(())
    }

    fn remove_untracked(&self, path: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("delete {}", String::from_utf8_lossy(path)));
        Ok(())
    }

    fn ignore(&self, path: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("ignore {}", String::from_utf8_lossy(path)));
        Ok(())
    }

    fn stage_many(&self, paths: &[&[u8]]) -> gitten_git::Result<()> {
        let shown = paths
            .iter()
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect::<Vec<_>>()
            .join(", ");
        self.calls
            .lock()
            .unwrap()
            .push(format!("stage-many {shown}"));
        Ok(())
    }

    fn unstage_many(&self, paths: &[&[u8]]) -> gitten_git::Result<()> {
        let shown = paths
            .iter()
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect::<Vec<_>>()
            .join(", ");
        self.calls
            .lock()
            .unwrap()
            .push(format!("unstage-many {shown}"));
        Ok(())
    }

    fn stash_push(&self, message: Option<&str>) -> gitten_git::Result<usize> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stash push {message:?}"));
        Ok(0)
    }

    fn stash_apply(&self, index: usize) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stash apply stash@{index}"));
        Ok(())
    }

    fn stash_pop(&self, index: usize) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stash pop stash@{index}"));
        Ok(())
    }

    fn stash_drop(&self, index: usize) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stash drop stash@{index}"));
        Ok(())
    }

    fn stash_apply_id(&self, id: &gitten_core::refs::StashId) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stash apply stash@{}", id.index));
        Ok(())
    }

    fn stash_pop_id(&self, id: &gitten_core::refs::StashId) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stash pop stash@{}", id.index));
        Ok(())
    }

    fn stash_drop_id(&self, id: &gitten_core::refs::StashId) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("stash drop stash@{}", id.index));
        Ok(())
    }
    fn checkout(&self, name: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("checkout {}", String::from_utf8_lossy(name)));
        Ok(())
    }

    fn create_branch(&self, name: &[u8], _start: Option<&[u8]>) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("create {}", String::from_utf8_lossy(name)));
        Ok(())
    }

    fn delete_branch(&self, name: &[u8], force: bool) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "delete {}{}",
            String::from_utf8_lossy(name),
            if force { " -D" } else { "" }
        ));
        Ok(())
    }

    fn rename_branch(&self, from: &[u8], to: &[u8]) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "rename {} {}",
            String::from_utf8_lossy(from),
            String::from_utf8_lossy(to)
        ));
        Ok(())
    }

    fn cherry_pick(&self, sha: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("cherry-pick {}", String::from_utf8_lossy(sha)));
        if self.conflict.load(Ordering::SeqCst) {
            // git's own sentence for a pick that cannot apply its
            // change: refused, and the question left in the tree.
            return Err("error: could not apply 0000000...".into());
        }
        Ok(())
    }

    fn cherry_pick_abort(&self) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push("cherry-pick abort".into());
        Ok(())
    }

    fn cherry_pick_continue(&self) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push("cherry-pick continue".into());
        Ok(())
    }

    fn create_tag(
        &self,
        name: &[u8],
        target: &[u8],
        message: Option<&str>,
    ) -> gitten_git::Result<()> {
        // Lossy on purpose, like every record here: these names are hex
        // and text and the assertions read them; the byte discipline is
        // the git crate's own tests to hold.
        self.calls.lock().unwrap().push(format!(
            "tag {} at {}{}",
            String::from_utf8_lossy(name),
            String::from_utf8_lossy(target),
            match message {
                Some(message) => format!(" ({message})"),
                None => String::new(),
            }
        ));
        Ok(())
    }

    fn delete_tag(&self, name: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("untag {}", String::from_utf8_lossy(name)));
        Ok(())
    }

    fn push_tag(&self, remote: &[u8], name: &[u8]) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "push tag {} to {}",
            String::from_utf8_lossy(name),
            String::from_utf8_lossy(remote)
        ));
        Ok(())
    }

    fn add_remote(&self, name: &[u8], url: &[u8]) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "add remote {} {}",
            String::from_utf8_lossy(name),
            String::from_utf8_lossy(url)
        ));
        Ok(())
    }

    fn set_remote_url(&self, name: &[u8], url: &[u8]) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "set-url {} {}",
            String::from_utf8_lossy(name),
            String::from_utf8_lossy(url)
        ));
        Ok(())
    }

    fn remove_remote(&self, name: &[u8]) -> gitten_git::Result<()> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("remove remote {}", String::from_utf8_lossy(name)));
        Ok(())
    }

    fn worktree_add(
        &self,
        path: &[u8],
        base: &[u8],
        branch: Option<&[u8]>,
    ) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "worktree add {} from {}{}",
            String::from_utf8_lossy(path),
            String::from_utf8_lossy(base),
            match branch {
                Some(branch) => format!(" branch {}", String::from_utf8_lossy(branch)),
                None => String::new(),
            }
        ));
        Ok(())
    }

    fn worktree_remove(&self, path: &[u8], force: bool) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "worktree remove {}{}",
            String::from_utf8_lossy(path),
            if force { " --force" } else { "" }
        ));
        Ok(())
    }

    fn branches(&self) -> gitten_git::Result<Vec<gitten_core::refs::Branch>> {
        let (ahead, behind) = *self.distance.lock().unwrap();
        let mut main = branch_ref("main", true);
        main.upstream = Some(gitten_core::refs::Upstream {
            remote: gitten_core::refs::RefName::from("origin"),
            branch: gitten_core::refs::RefName::from("main"),
            ahead: Some(ahead),
            behind: Some(behind),
        });
        Ok(vec![branch_ref("feature", false), main])
    }

    fn remote_branches(&self) -> gitten_git::Result<Vec<gitten_core::refs::RemoteBranch>> {
        Ok(vec![gitten_core::refs::RemoteBranch {
            remote: gitten_core::refs::RefName::from("origin"),
            branch: gitten_core::refs::RefName::from("main"),
            commit: "0123456789abcdef0123456789abcdef01234567".into(),
        }])
    }

    fn head(&self) -> gitten_git::Result<gitten_core::refs::HeadState> {
        Ok(self.head.lock().unwrap().clone())
    }

    fn remotes(&self) -> gitten_git::Result<Vec<gitten_core::refs::Remote>> {
        Ok(self.remotes_fixture.lock().unwrap().clone())
    }

    fn tags(&self) -> gitten_git::Result<Vec<gitten_core::refs::Tag>> {
        Ok(self.tags.lock().unwrap().clone())
    }

    fn worktrees(&self) -> gitten_git::Result<Vec<gitten_core::worktrees::Worktree>> {
        Ok(self.worktrees.lock().unwrap().clone())
    }

    fn reflog(&self, limit: usize) -> gitten_git::Result<Vec<gitten_core::refs::ReflogEntry>> {
        Ok(self
            .reflog
            .lock()
            .unwrap()
            .iter()
            .take(limit)
            .cloned()
            .collect())
    }

    fn push(&self, remote: &[u8], branch: &[u8]) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push(format!(
            "push {} {}",
            String::from_utf8_lossy(remote),
            String::from_utf8_lossy(branch)
        ));
        *self.distance.lock().unwrap() = (0, 0);
        Ok(())
    }

    fn pull(&self) -> gitten_git::Result<()> {
        self.calls.lock().unwrap().push("pull".into());
        *self.distance.lock().unwrap() = (0, 0);
        Ok(())
    }

    fn fetch(&self, remote: Option<&[u8]>) -> gitten_git::Result<()> {
        let named = match remote {
            Some(remote) => String::from_utf8_lossy(remote).into_owned(),
            None => "--all".into(),
        };
        self.calls.lock().unwrap().push(format!("fetch {named}"));
        // A fetched stranger commit: the only honest first reading.
        *self.distance.lock().unwrap() = (0, 1);
        Ok(())
    }
}

/// A shell with the two startup panes and a repository behind the files
/// pane, whose tree carries one staged change and one unstaged one.
/// Registration leaves the keyboard on the working tree. Returns the
/// recording repository and its handle, so a test can both assert what
/// was asked of it and aim writes of its own.
fn files_shell(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<DevShell>,
    Arc<RecordingRepo>,
    gitten_git::Handle,
) {
    let mut tree = Status::default();
    tree.staged.push(gitten_core::status::StagedEntry {
        path: "gone.txt".into(),
        change: gitten_core::status::Change::Deleted,
        old_path: None,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "notes.md".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    tree_shell(cx, tree)
}

/// The same shell over any tree a test names — the untracked and
/// conflict rows the fixed fixture above does not carry.
fn tree_shell(
    cx: &mut TestAppContext,
    tree: Status,
) -> (
    gpui::Entity<DevShell>,
    Arc<RecordingRepo>,
    gitten_git::Handle,
) {
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let host = Rc::new(Host::new());
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &tree,
                "r",
                Default::default(),
            ))
        });
        files.update(cx, |f, _| {
            f.run_view("view.bottom", &host); // onto the last row: a file
        });
        shell.panes.register(
            "files",
            Screen::files(files, Generation::default(), "files"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle.clone()));
        cx.set_global(config::Active(Rc::new(Host::new())));
    });
    (shell, repo, handle)
}

/// A shell over a two-entry stash stack, with the repository recording
/// behind it and the keyboard on the stash pane's newest row. The same
/// shape startup builds: root pane, then files, then the stack.
fn stashes_shell(cx: &mut TestAppContext) -> (gpui::Entity<DevShell>, Arc<RecordingRepo>) {
    let stashes = vec![
        gitten_core::refs::Stash {
            index: 0,
            commit: "c0ffee0".into(),
            message: "On main: hand written".into(),
        },
        gitten_core::refs::Stash {
            index: 1,
            commit: "c0ffee1".into(),
            message: "WIP on main: abc1234 seed".into(),
        },
    ];
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo {
        calls: Arc::clone(&calls),
        head: std::sync::Mutex::new(gitten_core::refs::HeadState::Branch {
            name: "main".into(),
            commit: Some("abc1234".into()),
        }),
        distance: std::sync::Mutex::new((0, 0)),
        conflict: AtomicBool::new(false),
        untracked: std::sync::Mutex::new(Vec::new()),
        log_answer: std::sync::Mutex::new(Vec::new()),
        diffs: std::sync::Mutex::new(Vec::new()),
        unstaged: std::sync::Mutex::new(Vec::new()),
        staged: std::sync::Mutex::new(Vec::new()),
        blob: std::sync::Mutex::new(gitten_core::blob::Pair::default()),
        lines: std::sync::Mutex::new(Vec::new()),
        operation: std::sync::Mutex::new(None),
        remotes_fixture: std::sync::Mutex::new(vec![gitten_core::refs::Remote {
            name: gitten_core::refs::RefName::from("origin"),
            urls: vec!["https://example.invalid/x".into()],
        }]),
        tags: std::sync::Mutex::new(Vec::new()),
        worktrees: std::sync::Mutex::new(Vec::new()),
        reflog: std::sync::Mutex::new(Vec::new()),
    });
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let host = Rc::new(Host::new());
        let view = cx.new(|_| {
            crate::views::stashes::Stashes::from_prepared(crate::views::stashes::prepare(
                &stashes, "r",
            ))
        });
        view.update(cx, |s, _| {
            s.run_view("view.top", &host);
        });
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &Status::default(),
                "r",
                Default::default(),
            ))
        });
        shell.panes.register(
            "files",
            Screen::files(files, Generation::default(), "r · 0 changed"),
        );
        shell.panes.register(
            "stashes",
            Screen::stashes(view, Generation::default(), "r · 2 parked"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle));
        cx.set_global(config::Active(Rc::new(Host::new())));
    });
    (shell, repo)
}

/// A shell over a working-tree diff pane: the keyboard on the first line
/// row of the first hunk, the repository recording behind it. `arg` is
/// the diff's revspec — empty for the working tree, a commit for the
/// refusal tests.
fn diff_shell(
    cx: &mut TestAppContext,
    arg: &'static str,
) -> (gpui::Entity<DevShell>, Arc<RecordingRepo>) {
    let raw = "\
diff --git a/one.txt b/one.txt
--- a/one.txt
+++ b/one.txt
@@ -1,3 +1,3 @@
 alpha
-beta
+BETA
 gamma
";
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let host = Rc::new(Host::new());
        let view = cx.new(|cx| {
            crate::views::diff::Diff::new(gitten_core::parse_unified_diff(raw), host.clone(), cx)
        });
        // Off the file header and onto the hunk's first line — where
        // space means "this hunk".
        view.update(cx, |d, _| {
            d.run_view("view.down", &host);
        });
        // The main region is where a diff lives now: installed there and
        // handed the keyboard, exactly as a selection's enter would.
        shell.main = Screen::diff(
            view,
            Some(Source::Repo {
                path: PathBuf::from("/recorded"),
                arg: arg.into(),
            }),
            Generation::default(),
            "diff",
        );
        shell.set_spot(super::Spot::Main, cx);
        shell.repo = Some((PathBuf::from("/recorded"), handle));
        cx.set_global(config::Active(Rc::new(Host::new())));
    });
    if arg.is_empty() {
        let pair = Pair {
            path: "one.txt".into(),
            old_path: None,
            status: 'M',
            old: vec![Arc::from("alpha"), Arc::from("beta"), Arc::from("gamma")],
            new: vec![Arc::from("alpha"), Arc::from("BETA"), Arc::from("gamma")],
            old_oid: None,
            new_oid: None,
            old_final_newline: true,
            new_final_newline: true,
            binary: false,
        };
        *repo.unstaged.lock().unwrap() = vec![pair];
        *repo.staged.lock().unwrap() = vec![Pair {
            path: "one.txt".into(),
            old_path: None,
            status: 'M',
            old: vec![Arc::from("alpha"), Arc::from("beta"), Arc::from("gamma")],
            new: vec![Arc::from("alpha"), Arc::from("BETA"), Arc::from("gamma")],
            old_oid: None,
            new_oid: None,
            old_final_newline: true,
            new_final_newline: true,
            binary: false,
        }];
    }
    (shell, repo)
}

/// A shell whose diff is an untracked file's whole-addition hunk.
///
/// The fake's status names `fresh.txt` untracked — the fact the refusal
/// classifies by; a fixture whose status stayed silent would send the
/// patch to git instead, as a tracked file's hunk deserves.
fn creation_diff_shell(cx: &mut TestAppContext) -> (gpui::Entity<DevShell>, Arc<RecordingRepo>) {
    let (shell, repo) = addition_diff_shell(
        cx,
        "\
diff --git a/fresh.txt b/fresh.txt
--- /dev/null
+++ b/fresh.txt
@@ -0,0 +1,2 @@
+first
+second
",
    );
    repo.arm_untracked(&["fresh.txt"]);
    (shell, repo)
}

/// A shell whose diff is one whole-addition hunk — the shape an
/// untracked file's diff and a `[diff] context = 0` insertion share,
/// which is exactly why classification is not the numbers' job. Status
/// stays as the fake holds it: nothing here is untracked unless a test
/// arms it.
fn addition_diff_shell(
    cx: &mut TestAppContext,
    raw: &str,
) -> (gpui::Entity<DevShell>, Arc<RecordingRepo>) {
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let mut host = Host::new();
        host.differ.context = 0;
        let host = Rc::new(host);
        let view = cx.new(|cx| {
            crate::views::diff::Diff::new(gitten_core::parse_unified_diff(raw), host.clone(), cx)
        });
        view.update(cx, |d, _| {
            d.run_view("view.down", &host);
        });
        shell.main = Screen::diff(
            view,
            Some(Source::Repo {
                path: PathBuf::from("/recorded"),
                arg: String::new(),
            }),
            Generation::default(),
            "diff",
        );
        shell.set_spot(super::Spot::Main, cx);
        shell.repo = Some((PathBuf::from("/recorded"), handle));
        cx.set_global(config::Active(host));
    });
    let pair = Pair {
        path: "added.txt".into(),
        old_path: None,
        status: 'M',
        old: vec![Arc::from("one"), Arc::from("two"), Arc::from("three")],
        new: vec![
            Arc::from("one"),
            Arc::from("two"),
            Arc::from("three"),
            Arc::from("added one"),
            Arc::from("added two"),
        ],
        old_oid: None,
        new_oid: None,
        old_final_newline: true,
        new_final_newline: true,
        binary: false,
    };
    *repo.unstaged.lock().unwrap() = vec![pair];
    (shell, repo)
}

/// Puts a caller-visible runner pair into the shell, so a test submits
/// into the very queue [`DevShell::drain_jobs`] drains.
fn wire_runner(shell: &gpui::Entity<DevShell>, cx: &mut TestAppContext) -> Submitter {
    let jobs = Runner::new();
    let submitter = jobs.submitter();
    shell.update(cx, |shell, _| {
        shell.jobs = jobs;
        shell.submitter = submitter.clone();
    });
    submitter
}

/// Drives the production pump — [`DevShell::drain_jobs`], the same call
/// the live window makes from its timer — until `done` says an event has
/// landed. No test-local event reading; what a window does, this does.
#[track_caller]
fn pump_until(
    shell: &gpui::Entity<DevShell>,
    cx: &mut TestAppContext,
    done: impl Fn(&DevShell) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        shell.update(cx, |shell, cx| shell.drain_jobs(cx));
        if shell.read_with(cx, |shell, _| done(shell)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the pump never saw the event land"
        );
        std::thread::yield_now();
    }
}

/// Waits through the pump for one successful write, then lets the refresh
/// it scheduled apply — the whole production path from queue to screen.
#[track_caller]
fn pump_write(shell: &gpui::Entity<DevShell>, cx: &mut TestAppContext) {
    let before = shell.read_with(cx, |shell, _| shell.generation);
    pump_until(shell, cx, |shell| shell.generation > before);
    cx.run_until_parked();
}

struct Fails;

impl Job for Fails {
    fn name(&self) -> &str {
        "fails"
    }

    fn run(self: Box<Self>) -> Result<(), String> {
        Err("git commit: hook declined".into())
    }
}

/// A write's finish refreshes however far the window's own epoch has
/// run ahead of the queue. A repository launch starts at the skeleton's
/// wave target and every watcher wave advances it, while the worker has
/// finished nothing; comparing the two once skipped the first write's
/// refresh, and every one after an outside change, until the watcher
/// caught up two seconds later.
#[gpui::test]
fn a_write_refreshes_after_the_window_moved_on_without_one(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = files_shell(cx);
    let submit = wire_runner(&shell, cx);
    let ahead = Generation::default().advance().advance().advance();
    shell.update(cx, |shell, _| shell.generation = ahead);
    assert!(submit.submit(Box::new(Succeed)).is_ok());
    pump_write(&shell, cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.generation, ahead.advance());
        assert_eq!(shell.refresh_pending, 0, "the wave never came home");
    });
}

struct CommitJob {
    fail: bool,
}

impl Job for CommitJob {
    fn name(&self) -> &str {
        "commit"
    }

    fn run(self: Box<Self>) -> Result<(), String> {
        match self.fail {
            true => Err("git commit: hook declined".into()),
            false => Ok(()),
        }
    }
}

// ------------------------------------------------------- the branch verbs

/// A shell with the branches pane registered over the recording
/// repository — `feature` and `main` local (main under HEAD),
/// `origin/main` remote. The keyboard starts on `feature`, row 1.
fn branches_shell(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<DevShell>,
    Arc<RecordingRepo>,
    gitten_git::Handle,
) {
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let prepared = crate::views::branches::prepare(
            vec![branch_ref("feature", false), branch_ref("main", true)],
            vec![gitten_core::refs::RemoteBranch {
                remote: gitten_core::refs::RefName::from("origin"),
                branch: gitten_core::refs::RefName::from("main"),
                commit: "0123456789abcdef0123456789abcdef01234567".into(),
            }],
            Some(gitten_core::refs::HeadState::Branch {
                name: gitten_core::refs::RefName::from("main"),
                commit: None,
            }),
            Vec::new(),
            &gitten_core::theme::Theme::default(),
            "r",
        );
        // The pane opens past the `LOCAL` heading, on feature: the
        // cursor never rests on a heading, so no step is needed.
        let view = cx.new(|_| crate::views::branches::Branches::from_prepared(prepared));
        shell.panes.register(
            "branches",
            Screen::branches(view, Generation::default(), "r · 2 local · 1 remote"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle.clone()));
        cx.set_global(config::Active(Rc::new(Host::new())));
    });
    (shell, repo, handle)
}

/// Walks the keyboard onto a named branch row.
#[track_caller]
fn onto(shell: &gpui::Entity<DevShell>, name: &str, cx: &mut TestAppContext) {
    shell.update(cx, |shell, cx| {
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |b, _| {
            b.run_view("view.top", &host);
            loop {
                let hit = b.current().is_some_and(|t| match t {
                    crate::views::branches::Target::Local(n) => n.as_bytes() == name.as_bytes(),
                    crate::views::branches::Target::Remote { remote, branch } => {
                        format!("{}/{}", remote.to_string_lossy(), branch.to_string_lossy()) == name
                    }
                    _ => false,
                });
                if hit || !b.run_view("view.down", &host) {
                    break;
                }
            }
        });
    });
}
