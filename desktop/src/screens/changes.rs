//! Changes: the uncommitted work of the worktree on screen. Every changed
//! file one under the other, the files beside them, and the commit in a box
//! floating over the end of the page.
//!
//! This is the reference screen — the others copy its shape: a `strip`
//! that chains onto [`shell::strip`], a `body` that is [`shell::page`] and a
//! panel of cards built from [`crate::ui`], every colour and size from
//! [`crate::tokens`], every key stable and readable
//! (`file-unstaged-src/main.rs`) so a headless script can press it.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::act::{self, Client, HunkAsk, HunkSelection, HunkSide};
use gitten_app::jobs::Job;
use gitten_app::panes::files::Section;
use gitten_core::Hunk;
use gitten_core::commitmsg::Message;
use gitten_core::refs::StashId;
use rune::{El, Key, KeyEvent, TextEdit, Tx, row};

use crate::diff;
use crate::notice::run;
use crate::shell;
use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button};

pub mod card;
mod commit;
pub(crate) mod page;
pub(crate) mod panel;
pub(crate) mod switch;

/// What the Changes screen keeps between frames. The files list and its
/// section folds are the shared model's (`gitten_app::panes::files`); this
/// holds only the Stashes block's fold, because that list is the window's
/// own `Vec` — its fold is the window's too.
pub struct Model {
    stashes_collapsed: bool,
    /// Past the first few, the stashes wait behind a count.
    stashes_all: bool,
    /// The stash whose files the page shows instead of the worktree's, and
    /// the one its buttons act on.
    pub(crate) stash: Option<StashId>,
    pub(crate) page: page::Page,
    /// The commit box is open for writing.
    pub(crate) composing: bool,
    /// The worktree whose commit is pushed once it is made.
    pub(crate) push_after: Option<Vec<u8>>,
    /// The hunk whose button was pressed last: what a hunk verb acts on,
    /// kept while its question stands.
    hunk: Option<(HunkSide, String, Hunk)>,
    /// The last draft committed, given back if that commit is undone.
    pub(crate) committed: (String, String),
    /// The panel on the right. It keeps its width while closed, and a grip a
    /// drag holds stays drawn, so a drag that collapsed it can open it again
    /// in the same gesture.
    panes: ui::SidePanes,
    pub(crate) overrides: gitten_core::differ::Overrides,
    /// The ✦ generation in flight, if any: its answer lands in [`poll`].
    commit_rx: Option<Receiver<Result<Message, String>>>,
    /// The draft's title and body as they stood when generation started.
    /// The answer fills the fields only while they still hold exactly
    /// this — text typed during the wait is the reader's, and an answer
    /// that arrives over changed text becomes a proposal to accept
    /// instead of an overwrite.
    commit_snapshot: (String, String),
    /// Why the last generation failed, drawn in the commit box until it
    /// is dismissed or retried.
    commit_error: Option<String>,
    /// A generated message that arrived over text typed meanwhile,
    /// waiting for the reader to use or dismiss it.
    commit_proposal: Option<Message>,
    /// A branch switch playing on the files.
    pub(crate) switch: switch::Switch,
    /// The panel's rows as drawn, for a list too long to draw whole.
    drawn: panel::Drawn,
    /// How far down the panel is scrolled.
    panel_at: Rc<Cell<f32>>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            stashes_collapsed: false,
            stashes_all: false,
            stash: None,
            page: Default::default(),
            composing: false,
            push_after: None,
            hunk: None,
            committed: Default::default(),
            panes: ui::SidePanes::new(
                None,
                Some(ui::side_pane(t::PANEL_W, t::PANEL_MIN_W, t::PANEL_MAX_W)),
            ),
            overrides: Default::default(),
            commit_rx: None,
            commit_snapshot: Default::default(),
            commit_error: None,
            commit_proposal: None,
            switch: Default::default(),
            drawn: Default::default(),
            panel_at: Default::default(),
        }
    }
}

/// Where this screen's panes live in `State`, for the shared drag and
/// toggle handlers in [`crate::ui`].
pub fn panes_of(s: &mut State) -> &mut ui::SidePanes {
    &mut s.changes.panes
}

pub fn strip(s: &State) -> El {
    shell::strip(s).child(ui::pane_toggle(
        &s.changes.panes,
        panes_of,
        ui::Side::Right,
        "toggle-panel",
        "Panel",
        "Toggle the panel",
    ))
}

pub fn body(s: &State) -> El {
    row()
        .key("changes")
        .on_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if diff::key(s, ev, tx) {
                return true;
            }
            if crate::keys::command(s, "diff", ev) == Some("document.flip")
                && let Some(row) = current_row(s)
                && let Some(file) = s.changes.page.file_mut(&row)
                && file.markdown()
            {
                let on = !file.hunks.first().is_some_and(|h| h.rendering);
                file.render(on);
                return true;
            }
            files_key(s, ev, tx)
        })
        .w_full()
        .h_full()
        .child(shell::page(s, "diff", page::view(s), commit::view(s)))
        .child(panel::view(s))
}

/// The key of the panel's row under the cursor.
fn current_row(s: &State) -> Option<String> {
    let file = s.files.current_file()?;
    Some(row_key(file.section, &file.path_text))
}

/// Gives the page back to the files.
pub(crate) fn leave_stash(s: &mut State) {
    if s.changes.stash.take().is_some() {
        s.changes.page.stale();
    }
}

/// The element key of a file's row.
pub fn row_key(section: Section, path_text: &str) -> String {
    switch::file_key(section.slug(), path_text)
}

/// Goes to a file from outside the page: its row, and its card.
pub fn go_to(s: &mut State, section: Section, path: &gitten_core::status::PathBytes, tx: &mut Tx) {
    if s.files.go_to_file(section, path) {
        leave_stash(s);
        s.drop_question();
        page::reveal(s, section, &path.to_string_lossy(), tx);
    }
}

/// The shared verbs on the file under the cursor, by name.
fn files_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // ⌘⌫ is the platform's door to discard, as a menu item's would be.
    if ev.key == Key::Backspace && ev.mods.cmd {
        run(s, "files.discard");
        return true;
    }
    // The names answered here, as statics so the borrow of the keymap
    // ends before the state changes.
    const VERBS: [&str; 9] = [
        "files.stage",
        "files.stage-all",
        "files.discard",
        "files.ignore",
        "files.stash",
        "files.resolve-ours",
        "files.resolve-theirs",
        "files.resolve-both",
        "files.resolve-keep",
    ];
    let name = crate::keys::command(s, "files", ev);
    if let Some(verb) = VERBS.into_iter().find(|v| Some(*v) == name) {
        run(s, verb);
        return true;
    }
    let by = match name {
        Some("files.generate-commit-message") => {
            start_generate(s);
            return true;
        }
        Some("view.down") => 1,
        Some("view.up") => -1,
        _ => return false,
    };
    if panel::step(&mut s.files, by)
        && let Some(file) = s.files.current_file()
    {
        let (section, path) = (file.section, file.path_text.clone());
        leave_stash(s);
        s.drop_question();
        page::reveal(s, section, &path, tx);
    }
    true
}

fn verb(key: &str, label: &str, command: &'static str) -> El {
    Button::new(key, label)
        .build()
        .on_press(move |s: &mut State, _tx: &mut Tx| run(s, command))
}

// ------------------------------------------------------------------- hunks

/// A hunk verb on its way through the queue. Aiming it reads the file again
/// (`act::hunk_job`), so that happens with the write and not on a press.
struct HunkWrite {
    name: String,
    command: &'static str,
    ask: HunkAsk,
    repo: gitten_git::Handle,
    differs: gitten_core::differ::Differs,
    overrides: gitten_core::differ::Overrides,
}

impl Job for HunkWrite {
    fn name(&self) -> &str {
        &self.name
    }

    fn run(self: Box<Self>) -> Result<(), String> {
        act::hunk_job(
            self.command,
            self.ask,
            &self.repo,
            &self.differs,
            &self.overrides,
        )?
        .run()
    }
}

/// The hunk verbs, by the shared names. They are not in the shared dispatch
/// table because only a client knows which hunk it means; here it is the one
/// whose button was pressed. False for any other command.
pub fn hunk_verb(s: &mut State, command: &str) -> bool {
    let (command, what) = match command {
        "diff.stage-hunk" => ("diff.stage-hunk", "stage"),
        "diff.unstage-hunk" => ("diff.unstage-hunk", "unstage"),
        "diff.discard-hunk" => ("diff.discard-hunk", "discard"),
        _ => return false,
    };
    let Some((side, path, hunk)) = s.changes.hunk.clone() else {
        return true;
    };
    if command == "diff.discard-hunk" {
        let aim = format!("{path}\0{}", hunk.header);
        if !s.confirm_or_arm(command, aim.as_bytes()) {
            s.ask(format!("discard this hunk of {path}?"));
            return true;
        }
    }
    let job = HunkWrite {
        name: format!("{what} hunk of {path}"),
        command,
        ask: HunkAsk {
            path,
            side,
            selection: HunkSelection::Whole(hunk),
        },
        repo: s.repo.clone(),
        differs: s.host.differ.clone(),
        overrides: s.changes.overrides.clone(),
    };
    s.submit(Box::new(job));
    true
}

// ----------------------------------------------------------------- commit

/// Asks the configured command for a message for the staged side: the
/// staged diff and the repository's recent subjects go to it on stdin
/// from a worker thread, and the answer lands in [`poll`]. The draft as
/// it stands is snapshotted first — see `commit_snapshot` — so the
/// answer can tell typing done before the ask (which pressing ✦ already
/// agreed to replace) apart from typing done while it was in flight
/// (which it must not).
pub fn start_generate(s: &mut State) {
    if s.changes.commit_rx.is_some() || !s.answered("files") {
        return;
    }
    // Where the answer goes, and where a refusal is said.
    s.changes.composing = true;
    s.changes.commit_error = None;
    s.changes.commit_proposal = None;
    if s.host.commit_generate.is_empty() {
        s.changes.commit_error =
            Some("No commit command — [commit] generate in gitten.toml".into());
        return;
    }
    if s.files.staged_hunks() == 0 {
        s.changes.commit_error = Some("Nothing staged".into());
        return;
    }
    s.changes.commit_snapshot = (s.summary.text.clone(), s.description.text.clone());
    let argv = s.host.commit_generate.clone();
    let root = s.repo_path.clone();
    let host = s.host.clone();
    let overrides = s.changes.overrides.clone();
    s.changes.commit_rx = Some(s.spawn_read(move |repo| {
        let pairs = repo.pairs_staged(None)?;
        let files = gitten_git::diff_pairs(&pairs, &host.differ, &overrides);
        let recent: Vec<String> = repo
            .log(12)
            .map(|commits| commits.iter().map(|c| c.subject.clone()).collect())
            .unwrap_or_default();
        gitten_app::commitmsg::generate(
            &root,
            &argv,
            &gitten_core::commitmsg::prompt(&files, &recent),
        )
    }));
}

/// Folds in what the page read and a finished generation.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let page = page::poll(s, tx);
    poll_generated(s) || page
}

/// True while one is in flight.
fn poll_generated(s: &mut State) -> bool {
    let answer = match &s.changes.commit_rx {
        Some(rx) => match rx.try_recv() {
            Ok(answer) => Some(answer),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err("Commit command stopped".into())),
        },
        None => None,
    };
    let Some(answer) = answer else {
        return s.changes.commit_rx.is_some();
    };
    s.changes.commit_rx = None;
    match answer {
        Ok(message) => {
            let current = (s.summary.text.clone(), s.description.text.clone());
            if current == s.changes.commit_snapshot {
                s.summary = TextEdit::new(message.title);
                s.description = TextEdit::new(message.body);
            } else {
                // Typed over meanwhile: the answer waits as a proposal
                // beside the draft rather than replacing the typing.
                s.changes.commit_proposal = Some(message);
            }
        }
        Err(error) => {
            // The box shows it, with Retry beside it.
            s.changes.commit_error = Some(error);
        }
    }
    true
}

/// Why the draft cannot be committed, when it cannot.
fn no_commit(s: &State) -> Option<&'static str> {
    if s.pending_commit.is_some() {
        Some("Committing")
    } else if !s.answered("files") {
        Some("Loading")
    } else if s.files.count_in(Section::Conflicts) > 0 {
        Some("Unresolved conflicts")
    } else if s.files.count_in(Section::Staged) == 0 {
        Some("Nothing staged")
    } else if s.summary.text.trim().is_empty() {
        Some("No title")
    } else {
        None
    }
}

/// The draft's title and body as one message, through the shared verb.
pub fn commit_draft(s: &mut State, tx: &mut Tx) {
    if let Some(why) = no_commit(s) {
        s.say_plain(why);
        s.changes.push_after = None;
        if s.summary.text.trim().is_empty() {
            tx.focus("draft-title", true);
        }
        return;
    }
    let title = s.summary.text.trim().to_string();
    let body = s.description.text.trim().to_string();
    let message = if body.is_empty() {
        title.clone()
    } else {
        format!("{title}\n\n{body}")
    };
    s.changes.committed = (title, body);
    act::commit_message(s, message);
}
