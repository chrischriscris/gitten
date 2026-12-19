use crate::*;

mod dispatch;
mod focus;
mod keys;
pub(crate) mod launch;
mod pane;
mod preferences;
mod project;
mod prompts;
mod refresh;
mod render;
mod status;
#[cfg(test)]
mod tests;
mod verbs;
mod workspace;

pub(crate) use launch::*;
pub use pane::{Pane, Refresh, Writes};
pub(crate) use pane::{Screen, Spot};
pub(crate) use project::*;
use prompts::Prompt;
pub(crate) use prompts::*;
pub(crate) use refresh::*;
pub(crate) use status::*;

/// How to acquire the diff again under different overrides.
///
/// A closure and not a repository, because the shell does no I/O and must not
/// learn what one is beyond the single operation it names: the repository path
/// is captured here in `main`, the revision comes *in* — the startup one, or a
/// commit whose diff was opened — and the live [`Host`] is passed in rather
/// than captured, so a config reload cannot leave a stale registry behind it.
///
/// `None` means nothing on screen can be re-diffed — a `.diff` fixture was
/// diffed by somebody else — and the control is drawn inert.
pub(crate) type Rediff = Rc<dyn Fn(&Host, &Overrides, &str) -> Result<Vec<FileDiff>, String>>;

/// Which menu is open. At most one, because two open menus over a diff is two
/// things to dismiss.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Open {
    /// The recent-repositories menu hanging off the title: the MRU list plus
    /// an `Open other…` row that trades the menu for the path field and a
    /// `Browse…` row that trades it for the system file picker.
    /// No strip trigger of its own — the repository title *is* the trigger.
    Project,
}

/// What the band says, and why it is saying it. Two, because the two sentences
/// are not the same sentence: an info describes what was tried, and a question
/// is the one the keyboard is about to spend — the loudest thing on screen,
/// because quiet is what hid the arm.
#[derive(Clone, Debug)]
pub(crate) enum Notice {
    Info(String),
    Question { text: String, answers: Vec<Answer> },
}

/// One clickable answer to a standing question: the label the band draws
/// and the command name clicking runs. Clicking is running the name — the
/// same arm/execute logic, cursor-move disarm, and verbatim errors as the
/// palette path — so answers stay names, never closures.
#[derive(Clone, Debug)]
pub(crate) struct Answer {
    pub(crate) label: &'static str,
    pub(crate) command: &'static str,
}

/// The clickable answers a standing question offers, by the command
/// that asked it. Every entry is a name the palette runs: same-command
/// answers re-arm or execute through the view's own arm logic, and the
/// reset menu's three strengths answer through their own names. A
/// command with no entry asks text-only — the band still shows the
/// sentence, and Esc still dismisses it.
pub(crate) fn question_answers(command: &str) -> &'static [(&'static str, &'static str)] {
    match command {
        "diff.discard-hunk" => &[("Discard", "diff.discard-hunk")],
        "files.discard" => &[("Discard", "files.discard")],
        "branches.delete" => &[("Delete", "branches.delete")],
        "stashes.drop" => &[("Drop", "stashes.drop")],
        "commits.reset-menu" => &[
            ("Soft", "commits.reset-soft"),
            ("Mixed", "commits.reset-mixed"),
            ("Hard", "commits.reset-hard"),
        ],
        "commits.squash-up" => &[("Squash", "commits.squash-up")],
        "commits.fixup-up" => &[("Fixup", "commits.fixup-up")],
        "commits.drop-commit" => &[("Drop", "commits.drop-commit")],
        "commits.rebase-onto" => &[("Rebase", "commits.rebase-onto")],
        "remotes.remove" => &[("Remove", "remotes.remove")],
        "tags.delete" => &[("Delete", "tags.delete")],
        "worktrees.remove" => &[("Remove", "worktrees.remove")],
        "reflog.recover" => &[("Recover", "reflog.recover")],
        _ => &[],
    }
}

impl Notice {
    /// The band's sentence, whichever of the two it is.
    pub(crate) fn text(&self) -> &str {
        match self {
            Notice::Info(text) => text,
            Notice::Question { text, .. } => text,
        }
    }
}

/// A notice is its text — what `as_deref` hands back out of the band, the same
/// `&str` a `String` notice did, so a reader cannot tell the two apart and a
/// test does not have to.
impl std::ops::Deref for Notice {
    type Target = str;

    fn deref(&self) -> &str {
        self.text()
    }
}
/// A refusal, kept whole. The band shows [`GitError::summary`]; the message
/// overlay shows [`GitError::full`] — the argv prefix is part of the answer
/// when the text is being read rather than glanced at, and the summary is the
/// glance.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct GitError {
    /// The first line of git's own words, argv prefix stripped.
    pub(crate) summary: SharedString,
    /// Everything git said, verbatim — the argv prefix included, because
    /// "which command" is part of the answer when the text is being read
    /// rather than glanced at.
    pub(crate) full: SharedString,
}

impl GitError {
    pub(crate) fn new(full: impl Into<SharedString>) -> Self {
        let full = full.into();
        // The acquisition layer's shape is `git {args}: {stderr}` — strip that
        // prefix and the summary is git's first line, not the argv's. An
        // error that arrived by another road is already its own summary.
        let body = match full.strip_prefix("git ") {
            Some(rest) => match rest.find(": ") {
                Some(at) => &rest[at + ": ".len()..],
                None => rest,
            },
            None => full.as_ref(),
        };
        let summary = body
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or(body);
        Self {
            summary: summary.into(),
            full,
        }
    }
}

/// An error reads as its headline: the same `&str` the band shows, so a test
/// (or a reader) asks the error for words and gets the glance, not the record.
impl std::ops::Deref for GitError {
    type Target = str;

    fn deref(&self) -> &str {
        &self.summary
    }
}
/// [`DevShell::availability`]'s answer and the two inputs it was built from.
pub(crate) struct AvailabilityCache {
    repo: bool,
    declared: Vec<&'static str>,
    built: Rc<gitten_core::command::Availability>,
}

pub struct DevShell {
    /// The app half of the title, drawn bright: which program this is. Which
    /// *view* it is showing is the focused region's to say, because a commit
    /// list that handed the keyboard to its diff is still a diff while that
    /// region owns it.
    pub(crate) which: &'static str,
    /// The window's panes, by stable name. The left stack renders four named
    /// residents at once — files, branches, stashes, commits — or whichever
    /// extension pane has taken the commit list's region over; focus decides
    /// whose keys are live, and every list keeps its own cursor and scroll
    /// state whatever is on screen. See [`DevShell::list_order`] for the
    /// order the keys walk.
    pub(crate) panes: panes::Panes<Screen>,
    /// The diff main view: always on screen, right of the stack. Built once
    /// at startup (empty when the window opened on a list) and re-aimed at
    /// each selection through [`DevShell::schedule_main_diff`] — never rebuilt,
    /// which is what keeps its scroll state and presentation across commits.
    ///
    /// A launch whose first acquisition was itself a diff (`gitten diff …`,
    /// a fixture, a patch file) builds this from those rows instead and has
    /// no commit list at all — see [`DevShell::has_column`].
    pub(crate) main: Screen,
    /// Whether the window has a commit list. False only for a diff/fixture/
    /// patch launch, where there is no acquired commit list to show; the
    /// diff then fills the whole width, the stack's other panes still stand
    /// (a fixture has no repository, so it has none of them either) and the
    /// spot never leaves [`Spot::Main`] when no list exists at all.
    pub(crate) has_column: bool,
    /// Which region holds the keyboard.
    pub(crate) spot: Spot,
    /// The commit the main view is of — set the moment a selection is
    /// scheduled, so the diff header is true during the load, not only after
    /// it. Its subject shrinks behind the file name in that header; its
    /// author and sha live in the list row the keyboard came from, which is
    /// where a reader looks for them. `None` until the first selection (or
    /// forever, over a fixture).
    pub(crate) head: RefCell<Option<Commit>>,
    /// The window's word on which names run, built on first ask and kept
    /// until whether a repository stands behind the window, or what the
    /// extension panes declare, changes. See [`DevShell::availability`].
    pub(crate) availability: RefCell<Option<AvailabilityCache>>,
    /// The newest main-view request. Each schedule bumps it; a timer or a
    /// finished load applies only if it still equals the value it left with,
    /// which is how a fast cursor run collapses to exactly one load — the
    /// latest row's.
    pub(crate) request: Cell<u64>,
    /// True between scheduling a main-view load and its rows landing.
    pub(crate) loading: Cell<bool>,
    pub(crate) stats: Option<Stats>,
    /// How to fetch the diff again with a different algorithm. `None` for a
    /// `.diff` fixture, where there is no repository behind the rows at all.
    pub(crate) rediff: Option<Rediff>,
    /// The repository path used in labels and the persistent handle used for
    /// every acquisition. `None` for a fixture, which has no repository behind
    /// it — and the key then says so, which is what an unbound key does too.
    pub(crate) repo: Option<(std::path::PathBuf, gitten_git::Handle)>,
    /// The standing operation as of the last refresh wave — read on the wave,
    /// never render, and spent by the shared history guards and lifecycle
    /// gates.
    pub(crate) operation: Option<gitten_core::operation::Operation>,
    /// The standing bisection as of the last refresh wave.
    pub(crate) bisect: Option<gitten_core::bisect::BisectState>,
    /// The window's cherry-pick clipboard, held across keys like the pane's
    /// own selection.
    pub(crate) clipboard: gitten_core::clipboard::CherryClipboard,
    /// The commit marked as the base of an `--onto` rebase, if any.
    pub(crate) rebase_base: Option<gitten_app::act::SelectedCommit>,
    /// The last non-pane confirmation armed through `Client::confirm_or_arm`.
    pub(crate) history_arm: Option<(String, Vec<u8>)>,
    pub(crate) jobs: Runner,
    pub(crate) submitter: Submitter,
    pub(crate) generation: Generation,
    /// The newest refresh batch and the work still outstanding in it. Older
    /// batches may finish later; their generation keeps them from changing this
    /// batch's status or replacing newer pane data.
    pub(crate) refresh_id: u64,
    pub(crate) refresh_pending: usize,
    pub(crate) refresh_error: Option<String>,
    /// QA doors that need the first wave's rows — `commit`'s confirmation
    /// only stands with staged content, which frame one does not have yet.
    /// Drained where the wave lands; a launch with no wave never fires
    /// them, which is the same refusal a person's key would get.
    pub(crate) qa_deferred: Vec<&'static str>,
    pub(crate) running: Option<(String, std::time::Instant)>,
    /// The files-pane generation a queued write was sent against — set by
    /// [`DevShell::queue_write`], the one door the shell's sends leave
    /// through, and spent by the next [`DevShell::sync_workspace_preview`].
    /// The index is about to move under the selection, so the side it names
    /// *now* may be the side the write is emptying: loading it can only
    /// refuse, and the wave the finished write raises re-aims the preview
    /// at where the file actually went. A generation and not a flag,
    /// because a write queued outside a dispatch — the input field's
    /// accept, the hunk strip's button — has no command tail to spend it:
    /// the wave lands under a newer generation, which must read as spent
    /// rather than suppress the very re-aim the record was waiting for.
    pub(crate) queued_write: Option<u64>,
    /// When the repository last changed on disk, stamped by the watcher's
    /// callback as epoch milliseconds — an `AtomicU64` because that callback
    /// runs on notify's thread, not ours. Window activation stamps it too:
    /// coming back to the window is the same question as a file event. Zero
    /// until anything fires.
    pub(crate) repo_changed: Arc<AtomicU64>,
    /// The stamp [`DevShell::note_repo_event`] last turned into a wave — the
    /// flag is read as `repo_changed > repo_seen`, never cleared, so an
    /// event that lands while a wave is in flight is still owed one.
    pub(crate) repo_seen: u64,
    /// The flag's value at the moment the in-flight wave began. An event is
    /// stamped after its write completed, so everything stamped before a
    /// wave's loads spawned is read by that wave — including the churn our
    /// own writes leave in the flag, which would otherwise buy a second,
    /// identical wave 250ms after every one. When the wave lands,
    /// `repo_seen` ratchets up to this.
    pub(crate) refresh_since: u64,
    /// The live watcher, and the root it points at. Held because dropping it
    /// stops the watching; rebuilt by the pump when a repository switch moves
    /// `repo` under it. The path is remembered even when building failed, so
    /// a root notify cannot watch is not retried every tick.
    pub(crate) repo_watch: Option<gitten_app::watch::RepoWatch>,
    pub(crate) repo_watch_path: Option<std::path::PathBuf>,
    /// When the last watcher-triggered wave started: the rate floor a stream
    /// of events is held to. A build writing `target/` buys at most one wave
    /// per floor, not one per save.
    pub(crate) repo_wave_at: Instant,
    /// Held so the registration lives — the window-activation observer's.
    /// Dropping a `Subscription` deregisters it.
    pub(crate) _window_subs: Vec<Subscription>,
    /// The one native text field over the active screen, if a command is
    /// gathering input. Consumers subscribe to its accepted/cancelled event.
    pub(crate) input: Option<Entity<input::Input>>,
    /// What accepting that input is for — set by whoever opened it, consumed
    /// by [`DevShell::close_input`]. One at a time, because there is one
    /// field; a second prompt replaces the first and says what it means.
    pub(crate) prompt: Option<Prompt>,
    /// The live half of a [`Prompt::Search`]: the subscription that carries
    /// each edit to the pane being filtered. Held so it dies with the prompt —
    /// replaced when another opens, dropped the moment one closes.
    pub(crate) search_live: Option<Subscription>,
    /// The live picks. Every field `None` means "whatever the config selected",
    /// which is what the settings panel shows until somebody changes one — so
    /// the panel agrees with `gitten.toml` rather than with a copy of it taken
    /// at startup.
    pub(crate) over: Overrides,
    pub(crate) open: Option<Open>,
    /// A failed re-diff. Shown, not swallowed: the usual cause is a repository
    /// that moved under the window, and silently keeping the old rows would be a
    /// diff labelled with an algorithm that did not produce it.
    pub(crate) error: Option<GitError>,
    /// True when [`DevShell::error`] names a failed diff load rather than a
    /// failed write. A preview that lands clears only the former: a write's
    /// refusal must survive whatever the next cursor move loads, while a
    /// load's own failure is spent the moment newer rows replace it.
    pub(crate) error_is_load: bool,
    /// Whether the error's full text is on screen — `message.show` opened it,
    /// `esc` or anything that clears the error closes it.
    pub(crate) show_message: bool,
    /// One sentence about what a key just did — an unbound chord, a command
    /// that resolved to nothing this screen can do, or a write that named
    /// its own finish (the sync verbs: pushed, pulled, fetched). Cleared by
    /// the next key, so it cannot go stale. Same band as
    /// [`DevShell::error`], which wins — and an armed question in it is the
    /// error's ink and not this, because the one sentence a second press
    /// spends is the one being read: see [`DevShell::set_question`].
    pub(crate) notice: Option<Notice>,
    /// Where `gitten.toml` is. Held because picking a theme goes through the same
    /// reload a save does — see [`config::reload`] for why there is only one
    /// path.
    pub(crate) config: std::path::PathBuf,
    /// The guide-v2 workspace shell: destination, center view and preview
    /// guard. The sidebar holds no state of its own — it draws the files
    /// pane's grouped projection under the files pane's cursor, or the
    /// History destination's CURRENT BRANCH note. See
    /// [`views::workspace`]; the two destinations are `workspace.changes`
    /// and `workspace.history`, both inside the workspace.
    pub(crate) workspace: views::workspace::Workspace,
    /// The commit composer's drafts, one per repository path: Summary plus
    /// optional Description, written by the inspector's fields on every
    /// edit. Outside the single-shot prompt slot on purpose — a prompt is
    /// spent on accept, while a draft survives navigation, refresh and a
    /// refused commit, and dies only on a successful one. Keyed by the
    /// repository path, so switching repositories restores each one's
    /// unsent words rather than leaking them across.
    pub(crate) drafts: std::collections::HashMap<String, CommitDraft>,
    /// The commit confirmation standing over the workspace, if
    /// `workspace.commit` opened it. Rendered from the draft and the staged
    /// summary at open time and confirmed through `workspace.commit-confirm`
    /// — the write itself is [`gitten_app::act::commit_message`]'s, the same
    /// function the prompt path calls, so there is one commit implementation
    /// under both doors.
    pub(crate) commit_confirm: bool,
    /// The repository key a submitted `commit` job belongs to, if one is
    /// in flight. The finish line clears exactly that repository's draft —
    /// the current key would be the wrong one if the window switched
    /// repositories mid-commit — and a refusal clears nothing, so the
    /// unsent words stand beside git's verbatim error.
    pub(crate) pending_commit_key: Option<String>,
    /// When the last fetch and push finished cleanly — the status bar's
    /// recency, stamped in [`DevShell::drain_jobs`] by job name. `None` is
    /// "never this session", said as "never" rather than a blank, because
    /// a count with no recency beside it reads as current.
    pub(crate) last_fetch: Option<std::time::Instant>,
    pub(crate) last_push: Option<std::time::Instant>,
    /// Spelled status-bar leading segments beside the inputs they were
    /// spelled from — stamps, staged total, remote, branch label.
    /// Recomputed when any input moves; every other frame clones three
    /// refcounts. A frame formats nothing: the bar is drawn at rest for
    /// long stretches, and a stale minute heals on the next frame.
    pub(crate) status_memo: RefCell<Option<(StatusMemoKey, Vec<SharedString>)>>,
    /// Startup logging, and nothing else: whether [`start::mark`] has already
    /// stamped the first render. One bool read per frame afterwards.
    pub(crate) first_render: Cell<bool>,
    /// The title strip's two halves — `("~/src/", "plait")` — cut once per
    /// repository and read per frame. Keyed on the path, because the tests
    /// swap `repo` in place and a memo that trusted construction would lie.
    pub(crate) title_memo: RefCell<Option<(std::path::PathBuf, SharedString, SharedString)>>,
    /// What the platform's own titlebar was last told, beside the two
    /// things it was spelled from. A frame that finds both unmoved says
    /// nothing to the platform and formats nothing — see
    /// [`DevShell::sync_window_title`], which is the only writer.
    pub(crate) os_title: RefCell<Option<(std::path::PathBuf, Option<SharedString>)>>,
    /// The Commands palette: open flag, selection into the filtered rows,
    /// the filter field (built once, subscription included), its
    /// subscription, and the mirrored query text.
    pub(crate) palette_open: bool,
    pub(crate) palette_sel: usize,
    pub(crate) palette_field: Option<Entity<input::Input>>,
    pub(crate) palette_sub: Option<Subscription>,
    pub(crate) palette_query: String,
    /// The theme picker: the same shape as the palette — an open flag, a
    /// selection into the filtered cards, and a filter field built once — but
    /// it stays open across a pick so several palettes can be tried against
    /// the diff behind the scrim. See [`theme_picker`].
    pub(crate) theme_picker_open: bool,
    pub(crate) theme_picker_sel: usize,
    pub(crate) theme_picker_field: Option<Entity<input::Input>>,
    pub(crate) theme_picker_sub: Option<Subscription>,
    pub(crate) theme_picker_query: String,
    /// The window's one focusable element: this shell itself. Key events reach a
    /// listener through the focus path, so something has to hold focus, and one
    /// handle owned here means the views never have to know input exists.
    pub(crate) focus: FocusHandle,
    pub(crate) focused: Option<FocusHandle>,
    /// Which axis the wheel gesture in flight belongs to. `gpui`'s own lock,
    /// held here — the one place that sees every wheel event first.
    pub(crate) ongoing: Cell<OngoingScroll>,
    /// A rail edge under the pointer: which rail, the x the grab happened at
    /// and the width it started from, so a move is `start + (x - grab)`.
    /// `Some` only between the edge's mouse-down and the mouse-up that ends
    /// it — the probe on the canvas owns the whole gesture.
    pub(crate) rail_drag: Option<RailDrag>,
    /// The project menu's rows, loaded when the menu opens and read while it
    /// stands — never per frame, because reading them is file I/O and the
    /// render path does none. Most-recent first; the current repository is
    /// moved to the front at open time when the file does not name it.
    pub(crate) projects: Vec<std::path::PathBuf>,
    /// The session key the scroll position is saved under — the command that
    /// produced the current view — and where it is saved. Both follow a
    /// repository switch, so one periodic task serves every repository the
    /// window ever sits on: it reads these fields per tick rather than
    /// holding the startup values.
    pub(crate) session_key: String,
    pub(crate) session_path: std::path::PathBuf,
    /// A saved row waiting for the switch's refresh wave to land. Set by
    /// [`DevShell::switch_repo`] from the new repository's session file and
    /// consumed by [`DevShell::finish_refresh`] once every pane holds new
    /// rows — scrolling an empty list first would clamp the restore away.
    pub(crate) pending_restore: Option<usize>,
}

pub(crate) fn action_file_section(section: views::files::Section) -> gitten_app::act::FileSection {
    match section {
        views::files::Section::Staged => gitten_app::act::FileSection::Staged,
        views::files::Section::Unstaged => gitten_app::act::FileSection::Unstaged,
        views::files::Section::Untracked => gitten_app::act::FileSection::Untracked,
        views::files::Section::Conflicts => gitten_app::act::FileSection::Conflicts,
    }
}

pub(crate) fn view_file_section(section: gitten_app::act::FileSection) -> views::files::Section {
    match section {
        gitten_app::act::FileSection::Staged => views::files::Section::Staged,
        gitten_app::act::FileSection::Unstaged => views::files::Section::Unstaged,
        gitten_app::act::FileSection::Untracked => views::files::Section::Untracked,
        gitten_app::act::FileSection::Conflicts => views::files::Section::Conflicts,
    }
}

pub(crate) struct WindowActs<'shell, 'context, 'app> {
    pub(crate) shell: &'shell mut DevShell,
    pub(crate) cx: &'context mut Context<'app, DevShell>,
}

impl gitten_app::act::Client for WindowActs<'_, '_, '_> {
    fn say(&mut self, message: String) {
        self.shell.set_notice(message);
    }

    fn ask(&mut self, question: String) {
        self.shell.set_question(question);
    }

    fn repo(&self) -> Option<gitten_git::Handle> {
        self.shell.writes().map(|writes| writes.repo)
    }

    fn submit(&mut self, job: Box<dyn Job>) -> bool {
        self.shell.notice = None;
        let Some(writes) = self.shell.writes() else {
            return false;
        };
        self.shell.queue_write(&writes, job)
    }

    fn operation(&self) -> Option<gitten_core::operation::Operation> {
        self.shell.operation
    }

    fn bisect(&self) -> Option<gitten_core::bisect::BisectState> {
        self.shell.bisect.clone()
    }

    fn selected_conflict(&self) -> Option<gitten_core::status::PathBytes> {
        let Some(Screen::Files { view, .. }) = self.shell.active() else {
            return None;
        };
        view.read(self.cx)
            .current_file()
            .filter(|file| file.section == views::files::Section::Conflicts)
            .map(|file| file.path.clone())
    }

    fn confirm_or_arm(&mut self, command: &str, target: &[u8]) -> bool {
        let armed = (command.to_string(), target.to_vec());
        if self.shell.history_arm.as_ref() == Some(&armed) {
            self.shell.history_arm = None;
            true
        } else {
            self.shell.history_arm = Some(armed);
            false
        }
    }

    fn rebase_base(&self) -> Option<gitten_app::act::SelectedCommit> {
        self.shell.rebase_base.clone()
    }
}

impl gitten_app::act::BranchClient for WindowActs<'_, '_, '_> {
    fn branch_target(&self) -> Option<views::branches::Target> {
        self.shell.branches_target(self.cx)
    }

    fn confirm_or_arm_branch(&mut self, target: &views::branches::Target) -> bool {
        match self.shell.active() {
            Some(Screen::Branches { view, .. }) => view.update(self.cx, |branches, _| {
                branches.confirm_or_arm_delete(target)
            }),
            _ => false,
        }
    }
}

impl gitten_app::act::RemoteClient for WindowActs<'_, '_, '_> {
    fn remote_target(&self) -> Option<gitten_core::refs::RefName> {
        match self.shell.active() {
            Some(Screen::Remotes { view, .. }) => view.read(self.cx).current(),
            _ => None,
        }
    }

    fn confirm_or_arm_remote(&mut self, name: &gitten_core::refs::RefName) -> bool {
        match self.shell.active() {
            Some(Screen::Remotes { view, .. }) => {
                view.update(self.cx, |remotes, _| remotes.confirm_or_arm_remove(name))
            }
            _ => false,
        }
    }
}

impl gitten_app::act::TagClient for WindowActs<'_, '_, '_> {
    fn tag_target(&self) -> Option<gitten_core::refs::RefName> {
        match self.shell.active() {
            Some(Screen::Tags { view, .. }) => view.read(self.cx).current(),
            _ => None,
        }
    }

    fn confirm_or_arm_tag(&mut self, name: &gitten_core::refs::RefName) -> bool {
        match self.shell.active() {
            Some(Screen::Tags { view, .. }) => {
                view.update(self.cx, |tags, _| tags.confirm_or_arm_delete(name))
            }
            _ => false,
        }
    }
}

impl gitten_app::act::WorktreeClient for WindowActs<'_, '_, '_> {
    fn worktree_target(&self) -> Option<Vec<u8>> {
        match self.shell.active() {
            Some(Screen::Worktrees { view, .. }) => view.read(self.cx).current(),
            _ => None,
        }
    }

    fn confirm_or_arm_worktree(&mut self, path: &[u8], force: bool) -> bool {
        match self.shell.active() {
            Some(Screen::Worktrees { view, .. }) => view.update(self.cx, |worktrees, _| {
                worktrees.confirm_or_arm_remove(path, force)
            }),
            _ => false,
        }
    }

    fn upgrade_worktree_force(&mut self, path: &[u8]) {
        if let Some(Screen::Worktrees { view, .. }) = self.shell.active() {
            view.update(self.cx, |worktrees, _| worktrees.upgrade_to_force(path));
        }
    }

    fn worktree_is_here(&self, path: &[u8]) -> bool {
        match self.shell.active() {
            Some(Screen::Worktrees { view, .. }) => {
                let view = view.read(self.cx);
                view.current().as_deref() == Some(path) && view.current_is_here()
            }
            _ => false,
        }
    }

    fn worktree_armed_force(&self, path: &[u8]) -> bool {
        match self.shell.active() {
            Some(Screen::Worktrees { view, .. }) => view
                .read(self.cx)
                .armed()
                .is_some_and(|(armed, force)| force && armed == path),
            _ => false,
        }
    }
}

impl gitten_app::act::ReflogClient for WindowActs<'_, '_, '_> {
    fn reflog_target(&self) -> Option<gitten_core::refs::ReflogEntry> {
        match self.shell.active() {
            Some(Screen::Reflog { view, .. }) => view.read(self.cx).current(),
            _ => None,
        }
    }

    fn confirm_or_arm_reflog(&mut self, selector: &str) -> bool {
        match self.shell.active() {
            Some(Screen::Reflog { view, .. }) => {
                view.update(self.cx, |reflog, _| reflog.confirm_or_arm_reflog(selector))
            }
            _ => false,
        }
    }

    fn head_state(&self) -> Option<gitten_core::refs::HeadState> {
        self.shell
            .repo
            .as_ref()
            .and_then(|(_, repo)| repo.head().ok())
    }
}

impl gitten_app::act::FileClient for WindowActs<'_, '_, '_> {
    fn selected_file(&self) -> Option<gitten_app::act::SelectedFile> {
        let Some(Screen::Files { view, .. }) = self.shell.active() else {
            return None;
        };
        view.read(self.cx)
            .current_file()
            .map(|file| gitten_app::act::SelectedFile {
                section: action_file_section(file.section),
                path: file.path.clone(),
                shown: file.path_text.to_string(),
            })
    }

    fn cursor_section(&self) -> Option<gitten_app::act::FileSection> {
        let Some(Screen::Files { view, .. }) = self.shell.active() else {
            return None;
        };
        view.read(self.cx).cursor_section().map(action_file_section)
    }

    fn paths_in(
        &self,
        section: gitten_app::act::FileSection,
    ) -> Vec<gitten_core::status::PathBytes> {
        let Some(Screen::Files { view, .. }) = self.shell.active() else {
            return Vec::new();
        };
        view.read(self.cx).paths_in(view_file_section(section))
    }

    fn confirm_or_arm_file(&mut self, target: &gitten_app::act::SelectedFile) -> bool {
        match self.shell.active() {
            Some(Screen::Files { view, .. }) => view.update(self.cx, |files, _| {
                files.confirm_or_arm_discard(view_file_section(target.section), &target.path)
            }),
            _ => false,
        }
    }
}

impl gitten_app::act::HistoryClient for WindowActs<'_, '_, '_> {
    fn commit_target(&self) -> Option<gitten_app::act::SelectedCommit> {
        let Some(Screen::Commits { view, .. }) = self.shell.active() else {
            return None;
        };
        view.read(self.cx)
            .current()
            .map(|commit| gitten_app::act::SelectedCommit {
                sha: commit.sha.as_bytes().to_vec(),
                short: commit.short.clone(),
            })
    }

    fn confirm_or_arm_commit(
        &mut self,
        command: &str,
        target: &gitten_app::act::SelectedCommit,
    ) -> bool {
        let sha = String::from_utf8_lossy(&target.sha).into_owned();
        match command {
            "commits.reset-soft" | "commits.reset-mixed" | "commits.reset-hard" => {
                match self.shell.active() {
                    Some(Screen::Commits { view, .. }) => {
                        view.update(self.cx, |view, _| view.confirm_or_arm_reset(&sha))
                    }
                    _ => false,
                }
            }
            "commits.squash-up" | "commits.fixup-up" | "commits.drop-commit" => {
                match self.shell.active() {
                    Some(Screen::Commits { view, .. }) => {
                        view.update(self.cx, |view, _| view.confirm_or_arm_rewrite(&sha))
                    }
                    _ => false,
                }
            }
            _ => gitten_app::act::Client::confirm_or_arm(self, command, &target.sha),
        }
    }

    fn history_window(&self) -> Option<(&[Commit], usize)> {
        let Some(Screen::Commits { view, .. }) = self.shell.active() else {
            return None;
        };
        view.read(self.cx).history_window()
    }

    fn clipboard(&mut self) -> &mut gitten_core::clipboard::CherryClipboard {
        &mut self.shell.clipboard
    }

    fn head_sha(&self) -> Option<Vec<u8>> {
        let (_, repo) = self.shell.repo.as_ref()?;
        match repo.as_ref().head() {
            Ok(gitten_core::refs::HeadState::Branch {
                commit: Some(sha), ..
            })
            | Ok(gitten_core::refs::HeadState::Detached { commit: sha }) => Some(sha.into_bytes()),
            _ => None,
        }
    }

    fn mark_rebase_base(&mut self, base: Option<gitten_app::act::SelectedCommit>) {
        self.shell.rebase_base = base;
    }
}

impl gitten_app::act::StashClient for WindowActs<'_, '_, '_> {
    fn selected_stash(&self) -> Option<gitten_core::refs::StashId> {
        let Some(Screen::Stashes { view, .. }) = self.shell.active() else {
            return None;
        };
        view.read(self.cx)
            .current()
            .map(|row| gitten_core::refs::StashId {
                index: row.index,
                commit: row.commit.clone(),
            })
    }

    fn confirm_or_arm_stash(&mut self, id: &gitten_core::refs::StashId) -> bool {
        match self.shell.active() {
            Some(Screen::Stashes { view, .. }) => {
                view.update(self.cx, |stashes, _| stashes.confirm_or_arm_drop(id.index))
            }
            _ => false,
        }
    }
}

impl gitten_app::session::Session for WindowActs<'_, '_, '_> {
    fn as_files(&mut self) -> Option<&mut dyn gitten_app::act::FileClient> {
        Some(self)
    }

    fn as_branches(&mut self) -> Option<&mut dyn gitten_app::act::BranchClient> {
        Some(self)
    }

    fn as_history(&mut self) -> Option<&mut dyn gitten_app::act::HistoryClient> {
        Some(self)
    }

    fn as_stashes(&mut self) -> Option<&mut dyn gitten_app::act::StashClient> {
        Some(self)
    }

    fn as_remotes(&mut self) -> Option<&mut dyn gitten_app::act::RemoteClient> {
        Some(self)
    }

    fn as_tags(&mut self) -> Option<&mut dyn gitten_app::act::TagClient> {
        Some(self)
    }

    fn as_worktrees(&mut self) -> Option<&mut dyn gitten_app::act::WorktreeClient> {
        Some(self)
    }

    fn as_reflog(&mut self) -> Option<&mut dyn gitten_app::act::ReflogClient> {
        Some(self)
    }
}

/// A rail-resize gesture in flight: the rail, the x it was grabbed at and
/// the width it started from. Held on the shell rather than the rail because
/// the pointer outruns the strip the moment the drag starts — the probe's
/// window-level listeners finish what the edge's mouse-down began.
#[derive(Clone, Copy)]
pub(crate) struct RailDrag {
    pub(crate) rail: views::workspace::Rail,
    pub(crate) grab_x: f32,
    pub(crate) start_w: f32,
}

impl DevShell {
    /// The screen commands act on: the focused list, or the diff, by where
    /// the keyboard is. Every dispatch decision reads through here,
    /// which is what makes routing a change of [`Spot`] and nothing else.
    pub(crate) fn active(&self) -> Option<&Screen> {
        Some(match self.spot {
            Spot::List => self.panes.focused(),
            Spot::Main => &self.main,
        })
    }

    /// The commits list. With the stack holding the other lists, the commit
    /// list is on screen whatever the keyboard is doing — so main-view
    /// loading reads its selection from here even while the files pane is
    /// focused, which is the design's point: moving through the working tree
    /// does not take the commit list away. `None` only while an extension
    /// pane has taken its region over, or on a launch with no commit list at
    /// all.
    pub(crate) fn column_commits(&self) -> Option<Entity<views::commits::Commits>> {
        if !self.has_column || matches!(self.panes.focused(), Screen::Custom(_)) {
            return None;
        }
        match self.panes.get("commits") {
            Some(Screen::Commits { view, .. }) => Some(view.clone()),
            _ => None,
        }
    }

    /// The diff the main spot's keyboard acts on: the workspace's own file diff
    /// in Changes, the selected commit's in History.
    ///
    /// The two destinations draw *different entities in the same column*, and
    /// the one that is not on screen still answers: it keeps the bounds it was
    /// last painted with, it is still in the registry, and its scroll handle
    /// still exists. The movement and layout commands the keyboard runs, the
    /// wheel's region and the focus walk all have to name one of the two, and
    /// this is where that choice is made. Naming `workspace.center` or `main`
    /// directly is how a hidden diff eats a key or a flick meant for the one on
    /// screen.
    pub(crate) fn main_diff(&self) -> Option<Entity<views::diff::Diff>> {
        match self.workspace.destination {
            views::workspace::Destination::Changes => {
                // The launch's own diff is the centre while its hold
                // stands — `diff <repo> <revspec>` named those rows on the
                // command line, and a launch with no working tree has
                // nothing else to show — so it is the view the keyboard
                // and the wheel name.
                if self.workspace.launch.held() {
                    if let Screen::Diff { view, .. } = &self.main {
                        return Some(view.clone());
                    }
                }
                self.workspace.center.clone()
            }
            views::workspace::Destination::History => match &self.main {
                Screen::Diff { view, .. } => Some(view.clone()),
                _ => None,
            },
        }
    }

    /// List pane names in the order the number keys and stack name them, then
    /// extension panes in registration order. Both pane walking and cycling
    /// read this table.
    pub(crate) fn list_order(&self) -> Vec<&str> {
        let mut names: Vec<&str> = [
            "files",
            "branches",
            "commits",
            "stashes",
            "remotes",
            "tags",
            "worktrees",
            "reflog",
        ]
        .into_iter()
        .filter(|name| self.panes.position(name).is_some())
        .collect();
        let builtins = [
            "files",
            "branches",
            "stashes",
            "commits",
            "remotes",
            "tags",
            "worktrees",
            "reflog",
        ];
        names.extend(self.panes.names().filter(|name| !builtins.contains(name)));
        names
    }

    /// Moves the keyboard to a region. A fixture window has no list to give
    /// the keyboard back to, so a `Spot::Main` there is forever.
    pub(crate) fn set_spot(&mut self, spot: Spot, cx: &mut App) {
        if spot == Spot::List && self.list_order().is_empty() {
            return;
        }
        if spot == Spot::List && self.list_order().is_empty() {
            return;
        }
        if self.spot != spot {
            self.spot = spot;
            // A menu belongs to the pane it was opened over: focus moving
            // closes it, or it stands invisible and swallows the wheel.
            self.open = None;
            self.sync_focus(cx);
        }
    }

    /// Tells every list whether it holds the keyboard. A row's bar is accent
    /// only in the focused pane and the view cannot ask the shell during
    /// render, so this runs from the two places focus actually moves —
    /// [`DevShell::set_spot`] and [`DevShell::focus_pane`] — and once at
    /// startup. The keyboard is in exactly one list when `spot` is the list
    /// region, and in none when it is the diff.
    pub(crate) fn sync_focus(&mut self, cx: &mut App) {
        let at = match self.spot {
            Spot::List => Some(self.panes.focused_index()),
            Spot::Main => None,
        };
        for (i, screen) in self.panes.iter().enumerate() {
            let focused = at == Some(i);
            match screen {
                Screen::Files { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Branches { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Stashes { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Remotes { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Tags { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Worktrees { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Reflog { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Commits { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Diff { view, .. } => view.update(cx, |v, _| v.set_focused(focused)),
                Screen::Custom(_) => {}
            }
        }
        // The workspace center is not a pane, so it is not in the loop:
        // its bar is accent exactly when the keyboard sits in the diff
        // region. `main_diff` names the centre that is *drawn* — the
        // launch's own view while its hold stands — so a diff launch's
        // bar lights too.
        if let Some(center) = self.main_diff() {
            let focused = self.spot == Spot::Main;
            center.update(cx, |v, _| v.set_focused(focused));
        }
    }

    /// The view name the title strip shows: the active screen's mode — which
    /// is also the name `[keys]` groups its bindings under. Falls back to what
    /// launched the window only if there were no screens at all, which does
    /// not happen; the fallback keeps the type honest rather than the UI.
    /// Test-only: the workspace destinations name themselves.
    #[cfg(test)]
    pub(crate) fn active_view_name(&self) -> &'static str {
        self.active().map_or(self.which, Screen::mode)
    }

    /// The live host, rebuilt per event from the render-path accessor.
    pub(crate) fn fresh_host(&mut self, cx: &mut Context<Self>) -> Rc<Host> {
        config::host(cx)
    }

    pub(crate) fn set_notice(&mut self, message: impl Into<String>) {
        self.notice = Some(Notice::Info(message.into()));
    }

    /// An armed question — the sentence a second press spends, asked once in
    /// the band and answered by the next press or a move of the cursor.
    /// Answers start empty; the dispatch attaches them from the command
    /// that asked, so every button is a name the palette could run.
    pub(crate) fn set_question(&mut self, message: impl Into<String>) {
        self.notice = Some(Notice::Question {
            text: message.into(),
            answers: Vec::new(),
        });
    }

    /// The write rails as every pane command receives them: this window's
    /// repository and its queue, or `None` over a fixture. The shell's own
    /// verbs go through the same value — there is no second path for a
    /// built-in.
    /// The window's [`Availability`](gitten_core::command::Availability):
    /// what the palette lists and the dispatch lets through. Cached, because
    /// the palette reads it every frame it stands; rebuilt when a repository
    /// appears or goes, or an extension pane's declared names change.
    pub(crate) fn availability(&self) -> Rc<gitten_core::command::Availability> {
        let repo = self.repo.is_some();
        let declared = || self.panes.iter().flat_map(|p| p.commands().iter().copied());
        if let Some(cache) = self.availability.borrow().as_ref() {
            if cache.repo == repo && cache.declared.iter().copied().eq(declared()) {
                return cache.built.clone();
            }
        }
        let declared: Vec<&'static str> = declared().collect();
        let built = Rc::new(runnable::window_with(
            repo,
            declared.iter().copied(),
            self.operation,
            self.bisect.as_ref(),
        ));
        *self.availability.borrow_mut() = Some(AvailabilityCache {
            repo,
            declared,
            built: built.clone(),
        });
        built
    }

    pub(crate) fn writes(&self) -> Option<Writes> {
        let (_, repo) = self.repo.as_ref()?;
        Some(Writes {
            repo: gitten_git::Handle::clone(repo),
            submit: self.submitter.clone(),
        })
    }

    /// The one synchronous door the shell's writes leave through:
    /// [`WindowActs::submit`] arrives here, and the verbs holding a `Writes`
    /// call it rather than `Writes::send` — so a successful send also
    /// records the generation the index is about to move under, which is
    /// what [`DevShell::sync_workspace_preview`] stands aside for (see
    /// [`DevShell::queued_write`]). An extension pane holds only `&Writes`
    /// and sends on it raw: its write raises the same re-aiming wave, it
    /// simply cannot ask the preview to wait for it first.
    pub(crate) fn queue_write(&mut self, writes: &Writes, job: Box<dyn Job>) -> bool {
        let queued = writes.send(job);
        if queued {
            self.queued_write = self.preview_generation();
        }
        queued
    }

    /// The generation the workspace preview keys on — the files pane's own —
    /// or none where no files pane stands, which is also the honest answer
    /// to "no preview will need to stand aside for this write".
    pub(crate) fn preview_generation(&self) -> Option<u64> {
        match self.panes.get("files") {
            Some(Screen::Files { generation, .. }) => Some(generation.get().get()),
            _ => None,
        }
    }
}

impl DevShell {
    /// What the title's dimmest third says: the repository and revision, or the
    /// commit whose diff is on top.
    /// Spelled for tests only (see [`Screen::label`]).
    #[cfg(test)]
    pub(crate) fn active_label(&self, cx: &App) -> SharedString {
        SharedString::from(
            self.active()
                .map(|screen| screen.label(cx))
                .unwrap_or_else(|| self.which.to_string()),
        )
    }
}
