//! The window as a `gitten_app` session: the traits through which the shared
//! verbs (`app::act`, `app::dispatch`) read the selection and submit writes.
//! Nothing here decides policy — it answers questions about what is on
//! screen, and the shared crate decides what a verb does with the answer.

use gitten_app::act::{
    BranchClient, Client, FileClient, FileSection, HistoryClient, ReflogClient, SelectedCommit,
    SelectedFile, StashClient,
};
use gitten_app::jobs::Job;
use gitten_app::panes::files;
use gitten_app::session::Session;
use gitten_core::Commit;
use gitten_core::clipboard::CherryClipboard;
use gitten_core::operation::Operation;
use gitten_core::refs::{HeadState, ReflogEntry, StashId, Target};
use gitten_core::status::PathBytes;
use gitten_git::Handle;

use crate::notice::{Kind, Notice};
use crate::state::State;

impl Client for State {
    fn say(&mut self, message: String) {
        self.say_plain(&message);
    }

    fn ask(&mut self, question: String) {
        self.notice = Some(Notice::new(&question, Kind::Question { command: None }));
    }

    fn repo(&self) -> Option<Handle> {
        Some(self.repo.clone())
    }

    fn submit(&mut self, job: Box<dyn Job>) -> bool {
        if job.name() == "commit" {
            self.pending_commit = Some(self.here_bytes.clone());
        }
        if self.submitter.submit(job).is_ok() {
            self.pending_jobs += 1;
            true
        } else {
            false
        }
    }

    fn operation(&self) -> Option<Operation> {
        self.repo.operation()
    }

    fn confirm_or_arm(&mut self, command: &str, target: &[u8]) -> bool {
        let key = (command.to_string(), target.to_vec());
        if self.arm.as_ref() == Some(&key) {
            self.arm = None;
            true
        } else {
            self.arm = Some(key);
            false
        }
    }

    fn selected_conflict(&self) -> Option<PathBytes> {
        self.files
            .current_file()
            .filter(|file| file.section == files::Section::Conflicts)
            .map(|file| file.path.clone())
    }

    fn rebase_base(&self) -> Option<SelectedCommit> {
        self.rebase_base.clone()
    }
}

fn to_action(section: files::Section) -> FileSection {
    match section {
        files::Section::Staged => FileSection::Staged,
        files::Section::Unstaged => FileSection::Unstaged,
        files::Section::Untracked => FileSection::Untracked,
        files::Section::Conflicts => FileSection::Conflicts,
    }
}

fn from_action(section: FileSection) -> files::Section {
    match section {
        FileSection::Staged => files::Section::Staged,
        FileSection::Unstaged => files::Section::Unstaged,
        FileSection::Untracked => files::Section::Untracked,
        FileSection::Conflicts => files::Section::Conflicts,
    }
}

impl FileClient for State {
    fn selected_file(&self) -> Option<SelectedFile> {
        self.files.current_file().map(|file| SelectedFile {
            section: to_action(file.section),
            path: file.path.clone(),
            shown: file.path_text.clone(),
        })
    }

    fn cursor_section(&self) -> Option<FileSection> {
        self.files.cursor_section().map(to_action)
    }

    fn paths_in(&self, section: FileSection) -> Vec<PathBytes> {
        self.files.paths_in(from_action(section))
    }

    fn confirm_or_arm_file(&mut self, target: &SelectedFile) -> bool {
        self.files
            .confirm_or_arm_discard(from_action(target.section), &target.path)
    }
}

/// The stash a button in the rail was pressed on. The list has no cursor, so
/// a press names its row first.
impl StashClient for State {
    fn selected_stash(&self) -> Option<StashId> {
        self.changes.stash.clone()
    }

    fn confirm_or_arm_stash(&mut self, id: &StashId) -> bool {
        self.confirm_or_arm("stashes.drop", id.commit.as_bytes())
    }
}

impl ReflogClient for State {
    fn reflog_target(&self) -> Option<ReflogEntry> {
        self.operations.target()
    }

    fn confirm_or_arm_reflog(&mut self, selector: &str) -> bool {
        self.confirm_or_arm("reflog.recover", selector.as_bytes())
    }

    fn head_state(&self) -> Option<HeadState> {
        self.head.clone()
    }
}

impl BranchClient for State {
    fn branch_target(&self) -> Option<Target> {
        self.branches.current()
    }

    fn confirm_or_arm_branch(&mut self, target: &Target) -> bool {
        self.branches.confirm_or_arm_delete(target)
    }
}

impl HistoryClient for State {
    fn commit_target(&self) -> Option<SelectedCommit> {
        self.commits.current().map(|commit| SelectedCommit {
            sha: commit.sha.as_bytes().to_vec(),
            short: commit.short.clone(),
        })
    }

    fn confirm_or_arm_commit(&mut self, command: &str, target: &SelectedCommit) -> bool {
        let sha = String::from_utf8_lossy(&target.sha).into_owned();
        self.commits.confirm_or_arm(command, &sha)
    }

    fn history_window(&self) -> Option<(&[Commit], usize)> {
        self.commits.history_window()
    }

    fn clipboard(&mut self) -> &mut CherryClipboard {
        &mut self.clipboard
    }

    fn head_sha(&self) -> Option<Vec<u8>> {
        match &self.head {
            Some(HeadState::Branch {
                commit: Some(sha), ..
            })
            | Some(HeadState::Detached { commit: sha }) => Some(sha.clone().into_bytes()),
            _ => None,
        }
    }

    fn mark_rebase_base(&mut self, base: Option<SelectedCommit>) {
        self.rebase_base = base;
    }
}

impl Session for State {
    fn as_files(&mut self) -> Option<&mut dyn FileClient> {
        Some(self)
    }

    fn as_branches(&mut self) -> Option<&mut dyn BranchClient> {
        Some(self)
    }

    fn as_history(&mut self) -> Option<&mut dyn HistoryClient> {
        Some(self)
    }

    fn as_stashes(&mut self) -> Option<&mut dyn StashClient> {
        Some(self)
    }

    fn as_reflog(&mut self) -> Option<&mut dyn ReflogClient> {
        Some(self)
    }
}
