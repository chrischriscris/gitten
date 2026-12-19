use super::*;

/// What the open input's accept means, and the only things the shell's prompt
/// slot can hold tonight. A third consumer becomes a third variant and nothing
/// else changes: the field routes by what it was opened *for*, never by who is
/// listening.
#[derive(Debug)]
pub(crate) enum Prompt {
    /// The message a `files.commit` accept turns into a commit job.
    CommitMessage,
    /// The same field over the same staged content, aimed one step back:
    /// what a `files.amend` accept turns into an amend job.
    AmendMessage,
    /// A `/` query over one pane, named by its registration name — a name and
    /// not a type, so the slot stays open to whatever pane learns to answer a
    /// search next. Every edit filters that pane live (see
    /// [`DevShell::search_edited`]); accepting keeps the last edit standing,
    /// cancelling clears it.
    Search { target: String },
    /// A branch name gathered over the branches pane — `branches.new` names
    /// a branch from nothing; `branches.rename` starts from the row's own
    /// name and accepts a replacement. The target is the pane registration
    /// name, the same promise [`Prompt::Search`] keeps: the answer belongs
    /// to the pane it was typed over.
    BranchName { target: String, what: BranchPrompt },
    /// A tag name gathered over a pane: accepting names whatever the pane
    /// had under the keyboard when the field opened, carried as a **revspec**
    /// — a sha from the commits pane, a branch name from the branches one —
    /// because `git tag` aims at both the same way. Captured at open time,
    /// so a cursor move inside the field cannot re-aim it. The target is the
    /// pane registration name, same as [`Prompt::BranchName`].
    TagName { target: String, at: String },
    /// `remotes.new`'s first field: the remote's name. Accept opens the URL
    /// field and carries the name along.
    RemoteName,
    /// `remotes.new`'s second field: the URL for the accepted name.
    RemoteUrl { name: String },
    /// `remotes.edit`'s field, prefilled with the selected remote's first
    /// URL; the remote's bytes are captured at open so a cursor move cannot
    /// re-aim the edit.
    RemoteEdit { name: Vec<u8> },
    /// `tags.new`'s first field: the tag name, aimed at the HEAD commit
    /// captured when the field opened.
    TagCreateName { at: String },
    /// `tags.new`'s second field: an empty accept names a lightweight tag,
    /// any text an annotated one carrying it.
    TagCreateMessage { name: String, at: String },
    /// `tags.push`'s field: the remote to push the selected tag to.
    TagPush { name: Vec<u8> },
    /// `worktrees.new`'s first field: the starting point, empty meaning
    /// HEAD. Accept opens the path field and carries the base along.
    WorktreeBase,
    /// `worktrees.new`'s second field: where the new checkout lives.
    WorktreePath { base: Vec<u8> },
    /// A repository path gathered over the window: accepting switches the
    /// whole window onto that repository in place. Opened by `project.open`
    /// and by the project menu's `Open other…` row.
    ProjectPath,
}

/// The inspector's unsent commit text, per repository: Summary plus optional
/// Description. Written on every field edit, read by the Commit button's
/// gate and the confirmation dialog, cleared only when a commit job
/// finishes cleanly — a refused commit keeps its words standing.
#[derive(Debug, Clone, Default)]
pub(crate) struct CommitDraft {
    pub(crate) summary: String,
    pub(crate) description: String,
}

impl CommitDraft {
    /// The gate beside the button: staged content is the caller's to check
    /// (it knows the index); the draft answers whether it names the commit.
    pub(crate) fn has_message(&self) -> bool {
        !self.summary.trim().is_empty()
    }

    /// What `git commit` receives: the summary, then the description as
    /// git's own second paragraph when one was written. No trailing
    /// paragraph for an empty description — a commit message with nothing
    /// after the subject is the ordinary shape, not a missing one.
    pub(crate) fn message(&self) -> String {
        match self.description.trim().is_empty() {
            true => self.summary.clone(),
            false => format!("{}\n\n{}", self.summary, self.description),
        }
    }
}

/// What an accepted [`Prompt::BranchName`] does with its text.
#[derive(Debug)]
pub(crate) enum BranchPrompt {
    /// Create a branch by this name at HEAD. Creating never checks out.
    New,
    /// Create a branch by this name growing from `start` — a revspec, the
    /// commits pane's way of saying "from the commit I was on". Creating
    /// never checks out, here either.
    NewAt { start: String },
    /// Rename the carried branch — its bytes, exactly as the panel read
    /// them — to the accepted text.
    Rename { from: Vec<u8> },
}

/// One of the four screens a search prompt can drive. [`SearchPane::apply`]
/// is the whole of what the live half and accept differ by; the prompt
/// itself is the shell's, the matcher belongs where the flatten rows live.
pub(crate) enum SearchPane {
    Commits(Entity<views::commits::Commits>),
    Files(Entity<views::files::Files>),
    Branches(Entity<views::branches::Branches>),
    Stashes(Entity<views::stashes::Stashes>),
    Remotes(Entity<views::remotes::Remotes>),
    Tags(Entity<views::tags::Tags>),
    Worktrees(Entity<views::worktrees::Worktrees>),
    Reflog(Entity<views::reflog::Reflog>),
}

impl SearchPane {
    /// Meets the list where its last drag left it, before anything reads the
    /// cursor — the discipline every list shares.
    pub(crate) fn reconcile(&self, host: &Host, cx: &mut Context<DevShell>) {
        match self {
            SearchPane::Commits(view) => view.update(cx, |v, _| v.reconcile(host)),
            SearchPane::Files(view) => view.update(cx, |v, _| v.reconcile(host)),
            SearchPane::Branches(view) => view.update(cx, |v, _| v.reconcile(host)),
            SearchPane::Stashes(view) => view.update(cx, |v, _| v.reconcile(host)),
            SearchPane::Remotes(view) => view.update(cx, |v, _| v.reconcile(host)),
            SearchPane::Tags(view) => view.update(cx, |v, _| v.reconcile(host)),
            SearchPane::Worktrees(view) => view.update(cx, |v, _| v.reconcile(host)),
            SearchPane::Reflog(view) => view.update(cx, |v, _| v.reconcile(host)),
        }
    }

    /// Writes `query` into the pane's list — the one verb the prompt's live
    /// half and its accept both end in.
    pub(crate) fn apply(&self, query: &str, cx: &mut Context<DevShell>) {
        match self {
            SearchPane::Commits(view) => view.update(cx, |v, _| v.apply_query(query)),
            SearchPane::Files(view) => view.update(cx, |v, _| v.apply_query(query)),
            SearchPane::Branches(view) => view.update(cx, |v, _| v.apply_query(query)),
            SearchPane::Stashes(view) => view.update(cx, |v, _| v.apply_query(query)),
            SearchPane::Remotes(view) => view.update(cx, |v, _| v.apply_query(query)),
            SearchPane::Tags(view) => view.update(cx, |v, _| v.apply_query(query)),
            SearchPane::Worktrees(view) => view.update(cx, |v, _| v.apply_query(query)),
            SearchPane::Reflog(view) => view.update(cx, |v, _| v.apply_query(query)),
        }
    }
}

impl DevShell {
    pub(crate) fn open_input(&mut self, input: Entity<input::Input>, cx: &mut Context<Self>) {
        // Whatever the previous prompt was filtering live stops now; what its
        // last edit did to its pane is that prompt's close to decide.
        self.search_live = None;
        if let Some(previous) = self.input.replace(input) {
            previous.update(cx, |input, cx| input.cancel(cx));
        }
        // The field speaks its own exits — Enter to accept, Esc to cancel —
        // because a prompt that hides how to leave it is a modal with no
        // door. Fixed native text now, not a keymap lookup: no chord state
        // survives to answer what a press means.
        if let Some(field) = self.input.as_ref() {
            field.update(cx, |field, _| {
                field.set_exits(Some("enter".into()), Some("esc".into()))
            });
        }
        cx.notify();
    }

    /// Closes the field, accepting or cancelling it — and hands the accepted
    /// text to whatever opened it. The consumer is a slot rather than a
    /// subscription because the answer has exactly one destination: the
    /// prompt that is closing as it fires.
    pub(crate) fn close_input(&mut self, accept: bool, cx: &mut Context<Self>) {
        let Some(input) = self.input.take() else {
            return;
        };
        // The live feed dies with the prompt; the routing below settles what
        // the last edit left on the pane.
        self.search_live = None;
        // Read before the entity confirms its own event: the value is what the
        // consumer asked for; accept only closes.
        let text = input.read(cx).value().to_string();
        input.update(cx, |input, cx| match accept {
            true => input.accept(cx),
            false => input.cancel(cx),
        });
        match (accept, self.prompt.take()) {
            (true, Some(Prompt::CommitMessage)) => self.commit_message(text, cx),
            (true, Some(Prompt::AmendMessage)) => self.amend_message(text, cx),
            // A search keeps what was typed on accept and clears on cancel —
            // `esc` means "forget it", not "keep half of it".
            (_, Some(Prompt::Search { target })) => {
                self.finish_search(&target, accept.then_some(text), cx)
            }
            // A name is spent only on accept, and only if the pane it was
            // opened over still exists — the registration name in the slot
            // is the promise about where the answer belongs.
            (true, Some(Prompt::BranchName { target, what })) => {
                self.branch_named(&target, what, text, cx)
            }
            (true, Some(Prompt::TagName { target, at })) => self.tag_named(&target, at, text, cx),
            (true, Some(Prompt::RemoteName)) => self.remote_named(text, cx),
            (true, Some(Prompt::RemoteUrl { name })) => self.remote_url_entered(name, text, cx),
            (true, Some(Prompt::RemoteEdit { name })) => self.remote_edited(name, text, cx),
            (true, Some(Prompt::TagCreateName { at })) => self.tag_name_entered(at, text, cx),
            (true, Some(Prompt::TagCreateMessage { name, at })) => {
                self.tag_message_entered(&name, at, text, cx)
            }
            (true, Some(Prompt::TagPush { name })) => self.tag_push_entered(name, text, cx),
            (true, Some(Prompt::WorktreeBase)) => self.worktree_base_entered(text, cx),
            (true, Some(Prompt::WorktreePath { base })) => {
                self.worktree_path_entered(base, text, cx)
            }
            // A repository path is spent only on accept. The switch validates
            // before it moves anything, so a typo costs a sentence, never the
            // window's contents.
            (true, Some(Prompt::ProjectPath)) => self.project_path_entered(text, cx),
            _ => {}
        }
        cx.notify();
    }

    /// `files.commit`: gather a message over the pane, then commit on accept.
    ///
    /// The input owns the keyboard while it is open — the field takes every
    /// press the window does not consume — and [`DevShell::close_input`]
    /// routes the text back here through the prompt slot.
    /// `workspace.commit`: the inspector's commit door — the Commit button,
    /// the `CommitStaged` menu action and cmd-enter all arrive here. Opens
    /// the confirmation dialog when the gate holds (staged content and a
    /// non-whitespace summary); otherwise says which half is missing. The
    /// write itself is [`gitten_app::act::commit_message`]'s — one commit
    /// implementation under both this door and the prompt's.
    pub(crate) fn open_commit_confirm(&mut self, cx: &mut Context<Self>) {
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to commit in");
            return;
        }
        self.ensure_inspector_fields(cx);
        self.sync_fields_to_draft(cx);
        if self.files_staged(cx).1 == 0 {
            self.set_notice("nothing staged to commit");
            return;
        }
        let has = self
            .draft_key()
            .as_ref()
            .and_then(|key| self.drafts.get(key))
            .is_some_and(CommitDraft::has_message);
        if !has {
            self.set_notice("a commit needs a message");
            return;
        }
        self.commit_confirm = true;
        cx.notify();
    }

    /// `workspace.commit-confirm`: the dialog's Commit button. Re-gates —
    /// staging may have moved while the dialog stood — then submits the
    /// draft's message through `act::commit_message`: staged-only, unstaged
    /// retained, the refresh wave re-acquiring afterwards. The draft clears
    /// only on the job's clean finish (see `drain_jobs`); a refusal keeps
    /// its words standing beside git's verbatim error.
    pub(crate) fn confirm_commit(&mut self, cx: &mut Context<Self>) {
        if !self.commit_confirm {
            return;
        }
        self.sync_fields_to_draft(cx);
        let key = self.draft_key();
        let (message, has) = match key.as_ref().and_then(|k| self.drafts.get(k)) {
            Some(draft) => (draft.message(), draft.has_message()),
            None => {
                self.commit_confirm = false;
                self.set_notice("a fixture has no repository to commit in");
                self.focus_named("files", cx);
                return;
            }
        };
        if self.files_staged(cx).1 == 0 {
            self.commit_confirm = false;
            self.set_notice("nothing staged to commit");
            self.focus_named("files", cx);
            return;
        }
        if !has {
            self.commit_confirm = false;
            self.set_notice("a commit needs a message");
            self.focus_named("files", cx);
            return;
        }
        self.commit_confirm = false;
        self.pending_commit_key = key;
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::commit_message(&mut client, message);
        self.focus_named("files", cx);
    }

    /// `workspace.commit-cancel`, and Esc over the standing dialog: dismiss
    /// with the draft untouched, and hand the keyboard back to the files
    /// pane — the same focus restoration the prompt path keeps.
    pub(crate) fn cancel_commit_confirm(&mut self, cx: &mut Context<Self>) {
        self.commit_confirm = false;
        self.focus_named("files", cx);
        cx.notify();
    }

    pub(crate) fn begin_commit_message(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Files { .. })) {
            self.set_notice("files.commit is not supported here");
            return;
        }
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to commit in");
            return;
        }
        let input = cx.new(|cx| input::Input::new("commit", "commit message", "", cx));
        self.open_input(input, cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::CommitMessage);
    }

    /// The accepted commit text, as a job. Empty refused again here — the
    /// trait refuses it too, but saying so beside the field that just closed
    /// beats making the reader find out twice.
    pub(crate) fn commit_message(&mut self, message: String, cx: &mut Context<Self>) {
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::commit_message(&mut client, message);
    }

    /// `files.amend`: the same field commit's key opens, aimed one step back
    /// — accepting rewrites HEAD to hold the staged changes under this text.
    /// The refusals are shared on purpose: no repository, an empty message.
    /// Whether HEAD has anything to amend is the trait's to answer, where
    /// the honest "no commits yet" lives next to git's own errors.
    pub(crate) fn begin_amend_message(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Files { .. })) {
            self.set_notice("files.amend is not supported here");
            return;
        }
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to amend in");
            return;
        }
        let input = cx.new(|cx| input::Input::new("amend", "amend message", "", cx));
        self.open_input(input, cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::AmendMessage);
    }

    /// The accepted amend text, as a job. Empty refused again here — the
    /// trait refuses it too, but saying so beside the field that just closed
    /// beats making the reader find out twice. Amending a commit some remote
    /// already holds is tonight the reader's own decision: nothing tracks
    /// push state yet, and saying so beats a guard that guesses.
    pub(crate) fn amend_message(&mut self, message: String, cx: &mut Context<Self>) {
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::amend_message(&mut client, message);
    }

    /// `branches.new`: gather a name over the pane; accept creates at HEAD.
    /// Creating never checks out — HEAD stays where it was, which is why
    /// this needs no confirmation dance.
    pub(crate) fn begin_branch_new(&mut self, cx: &mut Context<Self>) {
        self.begin_branch_prompt(BranchPrompt::New, "branch name", "", cx);
    }

    /// `commits.new-branch`: the branches pane's own field, aimed one pane
    /// over — the branch grows from the commit under the keyboard, whose sha
    /// is captured at open time like a tag's. Same pane guard, said the same
    /// way: a verb is its pane's, and the sentence names it.
    pub(crate) fn begin_commit_branch_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice("commits.new-branch is not supported here");
            return;
        };
        let host = config::host(cx);
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to branch from");
            return;
        };
        if self.writes().is_none() {
            self.set_notice("a fixture has no repository to create branches in");
            return;
        }
        self.begin_named_branch_prompt(
            BranchPrompt::NewAt { start: commit.sha },
            "new branch from commit",
            cx,
        );
    }

    /// Opens the shared field for a [`BranchPrompt`] over *this* pane,
    /// whichever kind it is — the branches variant pins the guard to its own
    /// pane; this one trusts the caller, who has already checked.
    pub(crate) fn begin_named_branch_prompt(
        &mut self,
        what: BranchPrompt,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to create branches in");
            return;
        }
        let input = cx.new(|cx| input::Input::new(label, "branch name", "", cx));
        self.open_input(input, cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::BranchName {
            target: self.panes.focused_name().to_string(),
            what,
        });
    }

    /// `branches.new-tag`: the commits pane's tag field, aimed at the branch
    /// row. The tag's target is the branch *name* — a revspec git resolves
    /// the same way it resolves a sha — so no commit read rides along, and
    /// the tag moves with the branch the way a branch-shaped tag should.
    pub(crate) fn begin_branch_tag_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(views::branches::Target::Local(name)) = self.branches_target(cx) else {
            self.set_notice("only a local branch can be tagged here");
            return;
        };
        if self.writes().is_none() {
            self.set_notice("a fixture has no repository to tag in");
            return;
        }
        let shown = name.to_string_lossy().into_owned();
        let input = cx.new(|cx| input::Input::new("new tag", "tag name", "", cx));
        self.open_input(input, cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::TagName {
            target: self.panes.focused_name().to_string(),
            at: shown,
        });
    }

    /// `branches.rename`: the same field, pre-filled with the row's own
    /// name — editing what is there beats retyping it, and accepting
    /// unchanged text answers with git's "already exists", which says more
    /// than a client-side veto would.
    pub(crate) fn begin_branch_rename(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Branches { .. })) {
            self.set_notice("branches.rename is not supported here");
            return;
        }
        let Some(views::branches::Target::Local(name)) = self.branches_target(cx) else {
            self.set_notice("only a local branch can be renamed");
            return;
        };
        // Pre-fill only when the bytes *are* text. A legal Latin-1 name
        // decodes lossily into something with U+FFFD in it — a different
        // name than the branch has — and accepting the field unchanged
        // would then rename the branch to its own mojibake. The bytes are
        // carried in the prompt regardless; an empty field is the honest
        // shape for a name this field cannot show.
        let initial = std::str::from_utf8(name.as_bytes()).unwrap_or("");
        self.begin_branch_prompt(
            BranchPrompt::Rename {
                from: name.as_bytes().to_vec(),
            },
            "rename branch",
            initial,
            cx,
        );
    }

    /// Opens the shared field for a [`BranchPrompt`]. The slot carries the
    /// pane registration name so the answer routes back to its pane, the
    /// same promise `/` keeps.
    pub(crate) fn begin_branch_prompt(
        &mut self,
        what: BranchPrompt,
        label: &str,
        initial: &str,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.active(), Some(Screen::Branches { .. })) {
            self.set_notice("this command belongs to the branches pane");
            return;
        }
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to create branches in");
            return;
        }
        let input = cx.new(|cx| {
            let mut input = input::Input::new(label, "branch name", initial, cx);
            // A pre-filled name arrives selected: typing replaces it, which
            // is what a rename wants — editing beats retyping, but keeping
            // the old name glued to the front of whatever was typed serves
            // nobody.
            if !initial.is_empty() {
                input.select_all_text(true, cx);
            }
            input
        });
        self.open_input(input, cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::BranchName {
            target: self.panes.focused_name().to_string(),
            what,
        });
    }

    /// The accepted branch name, as a job. Empty refused again here — the
    /// trait refuses it too, but saying so beside the field that just closed
    /// beats making the reader find out twice.
    pub(crate) fn branch_named(
        &mut self,
        target: &str,
        what: BranchPrompt,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            self.set_notice("a branch needs a name");
            return;
        }
        if self.panes.position(target).is_none() {
            self.set_notice("the pane the branch was asked over is gone");
            return;
        }
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to create branches in");
            return;
        };
        let job = match what {
            BranchPrompt::NewAt { start } => {
                let mut client = WindowActs { shell: self, cx };
                gitten_app::act::create_branch_at(&mut client, text, start.into_bytes());
                return;
            }
            BranchPrompt::New => {
                gitten_app::verbs::Write::create_branch(&writes.repo, text.into_bytes(), None)
            }
            BranchPrompt::Rename { from } => {
                gitten_app::verbs::Write::rename_branch(&writes.repo, from, text.into_bytes())
            }
        };
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `commits.new-tag`: gather a name over the pane; accept names the
    /// commit under the keyboard. The sha is captured when the field opens,
    /// so nothing a cursor does while the field holds the keyboard can
    /// re-aim the tag.
    ///
    /// Tonight's tag is lightweight: the shared field gathers a name and
    /// nothing else, and an annotated tag wants a message field — a second
    /// prompt away, not invented here ahead of a pane that asks for it.
    pub(crate) fn begin_tag_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice("commits.new-tag is not supported here");
            return;
        };
        let host = config::host(cx);
        // Meet the list where its last drag left it, like every verb above.
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to tag");
            return;
        };
        if self.writes().is_none() {
            self.set_notice("a fixture has no repository to tag in");
            return;
        }
        let input = cx.new(|cx| input::Input::new("new tag", "tag name", "", cx));
        self.open_input(input, cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::TagName {
            target: self.panes.focused_name().to_string(),
            at: commit.sha,
        });
    }

    /// The accepted tag name, as a job. Empty refused again here — the trait
    /// refuses it too, but saying so beside the field that just closed beats
    /// making the reader find out twice — and what is queued is the trimmed
    /// text, because git would hold the padding as part of the name. A
    /// duplicate rides on to git and comes back in its words ("tag 'v1'
    /// already exists"), which says more than a client-side veto would.
    pub(crate) fn tag_named(
        &mut self,
        target: &str,
        at: String,
        text: String,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            self.set_notice("a tag needs a name");
            return;
        }
        if self.panes.position(target).is_none() {
            self.set_notice("the pane the tag was asked over is gone");
            return;
        }
        if self.writes().is_none() {
            self.set_notice("a fixture has no repository to tag in");
            return;
        }
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::create_tag(&mut client, text, at.into_bytes(), None);
    }

    /// `remotes.new`: gather the remote's name, then its URL. Both fields
    /// are the shared prompt slot; the first accept carries the name into
    /// the second so nothing a cursor does can retarget it.
    pub(crate) fn begin_remote_new(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Remotes { .. })) {
            self.set_notice("remotes.new is not supported here");
            return;
        }
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to add a remote to");
            return;
        }
        let input = cx.new(|cx| input::Input::new("new remote", "remote name", "", cx));
        self.open_input(input, cx);
        self.prompt = Some(Prompt::RemoteName);
    }

    pub(crate) fn remote_named(&mut self, name: String, cx: &mut Context<Self>) {
        if name.trim().is_empty() {
            self.set_notice("a remote needs a name");
            return;
        }
        let input = cx.new(|cx| input::Input::new("new remote", "remote url", "", cx));
        self.open_input(input, cx);
        self.prompt = Some(Prompt::RemoteUrl { name });
    }

    pub(crate) fn remote_url_entered(&mut self, name: String, url: String, cx: &mut Context<Self>) {
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::remote_add(&mut client, name, url);
    }

    /// `remotes.edit`: the same field, prefilled with the selected remote's
    /// first URL, with its bytes carried in the prompt so the edit cannot be
    /// retargeted by a move while the field stands.
    pub(crate) fn begin_remote_edit(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Remotes { .. })) {
            self.set_notice("remotes.edit is not supported here");
            return;
        }
        let Some(name) = (match self.active() {
            Some(Screen::Remotes { view, .. }) => view.read(cx).current(),
            _ => None,
        }) else {
            self.set_notice("nothing selected to edit");
            return;
        };
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to edit in");
            return;
        }
        let initial = match self.active() {
            Some(Screen::Remotes { view, .. }) => view
                .read(cx)
                .current_urls()
                .first()
                .cloned()
                .unwrap_or_default(),
            _ => String::new(),
        };
        let input = cx.new(|cx| {
            let mut input = input::Input::new("edit remote", "url", initial.clone(), cx);
            if !initial.is_empty() {
                input.select_all_text(true, cx);
            }
            input
        });
        self.open_input(input, cx);
        self.prompt = Some(Prompt::RemoteEdit {
            name: name.as_bytes().to_vec(),
        });
    }

    pub(crate) fn remote_edited(&mut self, name: Vec<u8>, url: String, cx: &mut Context<Self>) {
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::remote_edit(&mut client, name, url);
    }

    /// `tags.new`: name a tag on HEAD — the tags pane holds no commit, so
    /// the checked-out commit is what a bare name means. The sha is captured
    /// when the field opens, so a cursor move inside the prompt cannot
    /// re-aim the tag.
    pub(crate) fn begin_tags_new(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Tags { .. })) {
            self.set_notice("tags.new is not supported here");
            return;
        }
        let Some((_, repo)) = self.repo.as_ref() else {
            self.set_notice("a fixture has no repository to tag in");
            return;
        };
        let at = match repo.head() {
            Ok(gitten_core::refs::HeadState::Branch {
                commit: Some(sha), ..
            })
            | Ok(gitten_core::refs::HeadState::Detached { commit: sha }) => sha,
            _ => {
                self.set_notice("no commit to tag yet");
                return;
            }
        };
        let input = cx.new(|cx| input::Input::new("new tag", "tag name", "", cx));
        self.open_input(input, cx);
        self.prompt = Some(Prompt::TagCreateName { at });
    }

    pub(crate) fn tag_name_entered(&mut self, at: String, name: String, cx: &mut Context<Self>) {
        if name.trim().is_empty() {
            self.set_notice("a tag needs a name");
            return;
        }
        let input =
            cx.new(|cx| input::Input::new("new tag", "tag message (empty = lightweight)", "", cx));
        self.open_input(input, cx);
        self.prompt = Some(Prompt::TagCreateMessage { name, at });
    }

    pub(crate) fn tag_message_entered(
        &mut self,
        name: &str,
        at: String,
        message: String,
        cx: &mut Context<Self>,
    ) {
        let message = (!message.trim().is_empty()).then_some(message);
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::create_tag(&mut client, name.to_string(), at.into_bytes(), message);
    }

    /// `tags.push`: the remote rides a field, prefilled when the repository
    /// knows exactly one — tags track nothing, so a lone remote is the only
    /// default that cannot aim wrong.
    pub(crate) fn begin_tags_push(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Tags { .. })) {
            self.set_notice("tags.push is not supported here");
            return;
        }
        let Some(name) = (match self.active() {
            Some(Screen::Tags { view, .. }) => view.read(cx).current(),
            _ => None,
        }) else {
            self.set_notice("nothing selected to push");
            return;
        };
        let Some((_, repo)) = self.repo.as_ref() else {
            self.set_notice("a fixture has no repository to push from");
            return;
        };
        let initial = match repo.remotes() {
            Ok(remotes) if remotes.len() == 1 => remotes
                .first()
                .map(|r| r.name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let input = cx.new(|cx| {
            let mut input = input::Input::new("push tag", "push tag to", initial.clone(), cx);
            if !initial.is_empty() {
                input.select_all_text(true, cx);
            }
            input
        });
        self.open_input(input, cx);
        self.prompt = Some(Prompt::TagPush {
            name: name.as_bytes().to_vec(),
        });
    }

    pub(crate) fn tag_push_entered(
        &mut self,
        name: Vec<u8>,
        remote: String,
        cx: &mut Context<Self>,
    ) {
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::push_tag(&mut client, name, remote);
    }

    /// `worktrees.new`: gather the starting point first — empty means
    /// HEAD — then the path, the way `remotes.new` gathers name then URL.
    pub(crate) fn begin_worktrees_new(&mut self, cx: &mut Context<Self>) {
        if self.repo.is_none() {
            self.set_notice("a fixture has no repository to branch a worktree from");
            return;
        }
        let input =
            cx.new(|cx| input::Input::new("new worktree", "worktree from (empty = HEAD)", "", cx));
        self.open_input(input, cx);
        self.prompt = Some(Prompt::WorktreeBase);
    }

    pub(crate) fn worktree_base_entered(&mut self, base: String, cx: &mut Context<Self>) {
        let input = cx.new(|cx| input::Input::new("new worktree", "worktree path", "", cx));
        self.open_input(input, cx);
        self.prompt = Some(Prompt::WorktreePath {
            base: base.into_bytes(),
        });
    }

    pub(crate) fn worktree_path_entered(
        &mut self,
        base: Vec<u8>,
        path: String,
        cx: &mut Context<Self>,
    ) {
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::create_worktree(&mut client, base, path, None);
    }

    /// `worktrees.switch`: open the selected checkout as a repository in
    /// place, the same road the project menu's own open takes.
    pub(crate) fn switch_worktree(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Worktrees { .. })) {
            self.set_notice("worktrees.switch is not supported here");
            return;
        }
        let Some(path) = (match self.active() {
            Some(Screen::Worktrees { view, .. }) => view.read(cx).current(),
            _ => None,
        }) else {
            self.set_notice("nothing selected on the worktree list");
            return;
        };
        let text = String::from_utf8_lossy(&path).into_owned();
        self.switch_repo(std::path::PathBuf::from(text), cx);
    }

    /// `*.search`: gather a query over the focused list pane — commits,
    /// files, branches or stashes; the one verb every list answers.
    ///
    /// While the field is open every edit filters that pane's list live — the
    /// subscription installed here forwards each [`input::Event::Edited`] to
    /// [`DevShell::search_edited`] — so accept and cancel differ only in
    /// whether the last edit stands. A second `/` finds the current query
    /// already in the field, because the pane still holds it; an empty accept
    /// is how a filter comes off.
    ///
    /// The target is the pane's registration name taken at open, not "the
    /// focused screen" read again at close: a click can move focus while the
    /// field holds the keyboard's *mode*, and the query belongs to the pane it
    /// was typed over.
    pub(crate) fn begin_search(&mut self, command: &str, cx: &mut Context<Self>) {
        let initial = match self.active() {
            Some(Screen::Commits { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            Some(Screen::Files { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            Some(Screen::Branches { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            Some(Screen::Stashes { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            Some(Screen::Remotes { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            Some(Screen::Tags { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            Some(Screen::Worktrees { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            Some(Screen::Reflog { view, .. }) => {
                view.read(cx).query().unwrap_or_default().to_string()
            }
            _ => {
                self.set_notice(format!("{command} is not supported here"));
                return;
            }
        };
        let target = self.panes.focused_name().to_string();
        let input = cx.new(|cx| input::Input::new("search", "search", initial, cx));
        self.open_input(input.clone(), cx);
        // After `open_input`, which may have cancelled a previous prompt.
        self.prompt = Some(Prompt::Search { target });
        self.search_live = Some(cx.subscribe(&input, Self::search_edited));
    }

    /// One edit in an open search: into the pane, before the next frame. Runs
    /// per keystroke and only while a search prompt lives — never per render.
    pub(crate) fn search_edited(
        &mut self,
        _: Entity<input::Input>,
        event: &input::Event,
        cx: &mut Context<Self>,
    ) {
        let input::Event::Edited(text) = event else {
            return;
        };
        let Some(Prompt::Search { target }) = &self.prompt else {
            return;
        };
        if let Some(pane) = self.search_pane(target) {
            // Meet the list where its last drag left it — the order
            // `open_diff` and `copy` read in — before anchoring. Otherwise
            // typing right after a scrollbar drag anchors to the cursor as it
            // froze, not to the row now being looked at.
            let host = config::host(cx);
            pane.reconcile(&host, cx);
            pane.apply(text, cx);
            // Filtering re-anchors the cursor; when the anchor does not
            // survive, the keyboard lands somewhere else — and only the
            // commits pane's cursor is what the main view loads, so only
            // there does the main view follow.
            if matches!(pane, SearchPane::Commits(_)) {
                self.sync_main_diff(cx);
            }
            cx.notify();
        }
    }

    /// Accept or cancel of a search prompt: what the last edit left standing,
    /// or its absence. Same routing as the live half, one last time.
    pub(crate) fn finish_search(
        &mut self,
        target: &str,
        query: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(pane) = self.search_pane(target) else {
            return;
        };
        let query = query.unwrap_or_default();
        pane.apply(&query, cx);
        if matches!(pane, SearchPane::Commits(_)) {
            self.sync_main_diff(cx);
        }
    }

    /// The named pane's searchable screen, when that is what the name
    /// registers: the one place search routing learns which screens answer. A
    /// closed pane or a kind with no search answers nothing, quietly — the
    /// prompt is closing anyway. The entities are cloned out, refcounts and
    /// nothing more, so routing never holds a borrow across an update.
    pub(crate) fn search_pane(&self, target: &str) -> Option<SearchPane> {
        let at = self.panes.position(target)?;
        match self.panes.iter().nth(at)? {
            Screen::Commits { view, .. } => Some(SearchPane::Commits(view.clone())),
            Screen::Files { view, .. } => Some(SearchPane::Files(view.clone())),
            Screen::Branches { view, .. } => Some(SearchPane::Branches(view.clone())),
            Screen::Stashes { view, .. } => Some(SearchPane::Stashes(view.clone())),
            Screen::Remotes { view, .. } => Some(SearchPane::Remotes(view.clone())),
            Screen::Tags { view, .. } => Some(SearchPane::Tags(view.clone())),
            Screen::Worktrees { view, .. } => Some(SearchPane::Worktrees(view.clone())),
            Screen::Reflog { view, .. } => Some(SearchPane::Reflog(view.clone())),
            _ => None,
        }
    }
}
