use super::*;

impl DevShell {
    /// `files.stage`: act on the row the keyboard is on, by the side of the
    /// index it sits on. Staged means unstage; everything else — unstaged,
    /// untracked, a conflict whose resolution is being recorded — means stage.
    /// That is lazygit's rule and git's own asymmetry: `add` is the one word
    /// for "the index should hold this". Read through the workspace's twins,
    /// the same verb stages a partial row's remainder — see
    /// [`gitten_app::act::stage_remainder_or_unstage`], which this calls —
    /// because a whole-file stage of a twin lands exactly the remainder.
    ///
    /// Like every verb's I/O, this reads its context from the focused view and
    /// then leaves the screen alone: the write runs on the job thread, and a
    /// successful finish bumps the generation so all repository panes
    /// re-acquire at once.
    pub(crate) fn stage_or_unstage(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Files { .. })) {
            self.set_notice("files.stage is not supported here");
            return;
        }
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::stage_remainder_or_unstage(&mut client);
    }

    /// `files.discard`: the one destructive verb, and it confirms on the
    /// keyboard because no dialog exists to confirm anywhere else. First
    /// press arms the row the keyboard is on and asks once, here in the
    /// band; second press on the same row builds the job; any cursor move,
    /// wheel or refresh disarms before it can lie (`Files` owns that state;
    /// this side only asks whether the press was the second one).
    ///
    /// Two refusals said up front rather than answered badly: a staged row,
    /// whose unstaged side may be empty and whose undo is unstage; and a
    /// conflict, whose working-tree side is the merge's open question.
    pub(crate) fn discard_selected(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Files { .. })) {
            self.set_notice("files.discard is not supported here");
            return;
        }
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::discard_file(&mut client);
    }

    /// `files.stage-all`: every row, on the side of the index the keyboard
    /// sits in — the one rule `space` keeps for a single row, at scale.
    /// Staged row or staged heading: unstage everything staged. Anything
    /// else — unstaged, untracked, their headings, an empty tree: stage
    /// everything unstaged and untracked. Deterministic and visible (you
    /// can see where the cursor is), which is why it wins over a toggle:
    /// pressed twice in one place, it answers the same both times.
    ///
    /// Conflicts belong to neither direction — staging one records a
    /// resolution, which is its own decision. One job either way, so one
    /// generation bump and one re-acquire wave per keypress.
    pub(crate) fn stage_all(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Files { .. })) {
            self.set_notice("files.stage-all is not supported here");
            return;
        }
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::stage_all(&mut client);
    }

    /// `files.ignore`: append the untracked file to the root `.gitignore`,
    /// creating that file when it is absent, and let the refresh do the
    /// rest — git stops listing ignored files on its own, so the entry
    /// leaves the pane without anything being deleted or moved.
    ///
    /// Only an untracked row answers. `.gitignore` governs files git does
    /// not yet track, so answering over a tracked change would be a no-op
    /// wearing a success badge.
    pub(crate) fn ignore_selected(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Files { .. })) {
            self.set_notice("files.ignore is not supported here");
            return;
        }
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::ignore_file(&mut client);
    }

    /// `diff.stage-hunk` / `diff.unstage-hunk` / `diff.discard-hunk`: act on
    /// the hunk the keyboard sits on, wherever in it the cursor is — header,
    /// context, changed line, all one address.
    ///
    /// Three gates before anything runs, each said rather than answered
    /// badly. Only a working-tree diff has an index to aim at; a commit's
    /// diff is between two snapshots and has neither an index nor a worktree
    /// in reach. A file git tracks nowhere — untracked work — cannot travel
    /// as a patch, because `git apply --cached` creates an entry only from a
    /// patch carrying its mode and the line model does not carry one;
    /// whole-file verbs already serve it from the files pane, and status —
    /// the same read the files pane draws from — is what tells the two
    /// apart, because absence of old line numbers cannot: at `[diff] context
    /// = 0` an addition to a tracked file carries none either. And discard
    /// confirms exactly as `files.discard` does: first press arms the row
    /// and asks once, any move of the keyboard disarms, second press builds
    /// the job.
    pub(crate) fn hunk_verb(&mut self, command: &str, cx: &mut Context<Self>) {
        let Some(Screen::Diff { view, source, .. }) = self.active() else {
            self.set_notice(format!("{command} is not supported here"));
            return;
        };
        // Copied out of the cell before the refusals: the match arms below
        // speak into the band, and the borrow must not be alive while they do.
        let source = source.borrow().clone();
        match source.as_ref() {
            None => {
                self.set_notice("no diff is showing");
                return;
            }
            Some(Source::Repo { arg, .. }) if arg.is_empty() => {}
            Some(Source::Repo { .. }) => {
                self.set_notice(
                    "only the working-tree diff can act on hunks — this one is between commits",
                );
                return;
            }
            Some(Source::Fixtures) => {
                self.set_notice("a fixture has no repository behind it");
                return;
            }
            Some(Source::Patch { .. }) => {
                self.set_notice("a patch file has no repository behind it");
                return;
            }
        }
        let view = view.clone();
        let host = config::host(cx);
        // Meet the list where its last drag left it, like every reader of the
        // cursor: the hunk acted on is the one being *looked at*.
        view.update(cx, |d, _| d.reconcile(&host));
        let row = view.read(cx).cursor_row_id();
        let Some((path, hunk)) = view.read(cx).current_hunk() else {
            self.set_notice("the keyboard is not on a hunk");
            return;
        };
        // The two-press arm lives in the shared tail, after the creation
        // refusal: arming first would set a live question on a hunk no verb
        // can serve (an untracked file's), and a standing question that can
        // never be spent is worse than a refusal.
        self.submit_hunk_patch(command, &path, &hunk, cx, Some((view, row)));
    }

    /// The shared tail of every hunk write — the keyboard's verb and the
    /// workspace strip's button alike: the creation refusal, the discard
    /// two-press, patch synthesis, and the one `Write` constructor per verb.
    /// Gates about *where* (which screen, which side) stay with the callers;
    /// everything about *what* (the patch, the job) is here, once, so a
    /// button and a keypress cannot stage different bytes. The optional armer
    /// carries the keyboard's row for the discard ask-twice; `None` (the
    /// strip never discards) counts as already armed and runs.
    pub(crate) fn submit_hunk_patch(
        &mut self,
        command: &str,
        path: &str,
        hunk: &gitten_core::Hunk,
        cx: &mut Context<Self>,
        arm: Option<(Entity<views::diff::Diff>, (u16, u32))>,
    ) {
        let Some(writes) = self.writes() else {
            self.set_notice("no repository is open");
            return;
        };
        // A hunk whose every line is an addition *looks* like a creation —
        // but only status knows whether it is one. Absence of old line
        // numbers is not evidence: at `[diff] context = 0` a mid-file
        // addition to a tracked modified file carries no old numbers either,
        // and refusing it here would claim "adds a new file" over work that
        // is merely new rows. So ask the same read the files pane draws from,
        // and only for hunks that could be creations — every other shape
        // pays nothing. An untracked path keeps the refusal that names the
        // pane serving whole-file verbs; anything else synthesizes normally,
        // and if the patch still cannot land, git's own refusal says why.
        let creation = !hunk.lines.iter().any(|l| l.old_no.is_some())
            && writes
                .repo
                .status()
                .map(|s| {
                    s.untracked
                        .iter()
                        .any(|e| e.path.as_bytes() == path.as_bytes())
                })
                // A status that cannot be read is not evidence of a
                // creation: send the patch and let git answer it.
                .unwrap_or(false);
        if creation {
            self.set_notice(match command {
                "diff.stage-hunk" | "diff.unstage-hunk" => {
                    "that hunk adds a new file — stage or unstage it whole from the files pane"
                }
                _ => "that hunk creates the file — discard it whole from the files pane",
            });
            return;
        }
        // DESTRUCTIVE asks twice, on the same spot — after the refusal
        // above, so the question is only ever asked where it can be spent.
        if command == "diff.discard-hunk" {
            let armed = match &arm {
                Some((view, row)) => view.update(cx, |d, _| d.confirm_or_arm_discard_hunk(*row)),
                None => true,
            };
            if !armed {
                self.set_question(gitten_core::list::question(&format!(
                    "discard this hunk of {path}"
                )));
                return;
            }
            self.notice = None; // the question is spent; the running band speaks next
        }
        let patch = gitten_core::patch::emit(path, &[hunk]);
        let built = match command {
            "diff.stage-hunk" => gitten_app::verbs::Write::stage_patch(&writes.repo, patch),
            "diff.unstage-hunk" => gitten_app::verbs::Write::unstage_patch(&writes.repo, patch),
            _ => gitten_app::verbs::Write::discard_patch(&writes.repo, patch),
        };
        match built {
            Ok(job) => {
                if !self.queue_write(&writes, Box::new(job)) {
                    self.set_notice("the job queue is shutting down");
                }
            }
            Err(e) => self.set_notice(e),
        }
    }

    /// The workspace hunk strip's verb: stage (or unstage) one hunk of the
    /// file the center shows, addressed by the button's row — never the
    /// keyboard's. The side on screen decides the verb through the same
    /// preview key the center loaded from: a staged twin unstages, every
    /// other side stages. Untracked files keep the whole-file refusal, and
    /// git's own refusal still says why — all through
    /// [`DevShell::submit_hunk_patch`], the keyboard's own tail.
    pub(crate) fn workspace_stage_hunk(
        &mut self,
        path: String,
        hunk_no: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(center) = self.workspace.center.clone() else {
            return;
        };
        // The strip and the preview must agree: a button for a file the
        // center has since left would stage bytes nobody is looking at.
        let staged_side = match &self.workspace.last {
            Some((section, previewed, _)) if previewed.as_bytes() == path.as_bytes() => {
                matches!(section, views::files::Section::Staged)
            }
            _ => {
                self.set_notice("the preview moved under the hunk strip");
                return;
            }
        };
        let Some(hunk) = center.read(cx).hunk_content(&path, hunk_no) else {
            self.set_notice("that hunk is gone — the file changed under the strip");
            return;
        };
        // Staging moves the sides, so the preview re-aims the way the
        // dispatch tail re-aims it after every keyboard verb.
        self.submit_hunk_patch(
            match staged_side {
                true => "diff.unstage-hunk",
                false => "diff.stage-hunk",
            },
            &path,
            &hunk,
            cx,
            None,
        );
        self.sync_workspace_preview(cx);
    }

    /// `files.stash`: park what the tracked working tree holds on the stash
    /// stack and start again from HEAD. No message tonight — the entry gets
    /// git's own `WIP on …`, which is honest about what it was; a prompt for
    /// one is future work. Nothing here reads the pane: parking addresses the
    /// repository, whatever pane the key was pressed over.
    pub(crate) fn stash_working_tree(&mut self, cx: &mut Context<Self>) {
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::stash_working_tree(&mut client);
    }

    // ---------------------------------------------------- the branch verbs

    /// `commits.reset-soft` / `commits.reset-mixed` / `commits.reset-hard`:
    /// move the branch onto the commit the keyboard is on. The target goes
    /// through [`Commits::current`] — the sha under the keyboard, wherever
    /// filtering left it — never a row index.
    ///
    /// Every strength asks twice, and asks exactly as `files.discard` does:
    /// first press arms the row and says so in the band, any cursor move,
    /// wheel or refresh disarms, second press on the same commit builds the
    /// job. Soft and mixed destroy nothing — every abandoned commit stays in
    /// the reflog — but "recoverable" is a promise to someone who knows where
    /// the reflog is, and the keypress gives no hint it moved history at all.
    /// A commit list that silently loses its top rows reads as data loss no
    /// matter what the reflog knows, so the question is asked in the band
    /// where the eyes are.
    /// `commits.reset-menu`: open the reset question on the selected commit.
    /// The question is the pane's armed slot; the band names the three
    /// answers, `esc` drops it, and the answering command spends it.
    /// Asking while one already stands closes it.
    pub(crate) fn reset_menu(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice("commits.reset-menu is not supported here");
            return;
        };
        let view = view.clone();
        let host = config::host(cx);
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to reset to");
            return;
        };
        if view.update(cx, |v, _| v.confirm_or_arm_reset(&commit.sha)) {
            // The question was standing and this press spent it.
            self.set_notice("reset cancelled");
            return;
        }
        self.set_question(Self::reset_question(&commit));
    }

    /// The band's sentence for a standing reset question: the target and
    /// the three answers, each named as the Commands entry that runs it —
    /// the band is `dim`, and the names are read, not hunted.
    pub(crate) fn reset_question(commit: &Commit) -> String {
        format!(
            "reset to {}? Commands: soft · mixed · hard · esc cancels",
            commit.short
        )
    }

    pub(crate) fn reset_selected(&mut self, command: &str, cx: &mut Context<Self>) {
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice(format!("{command} is not supported here"));
            return;
        };
        let view = view.clone();
        let host = config::host(cx);
        // Meet the list where it actually is, like open-diff: a scrollbar
        // drag moved the offset without moving the cursor.
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to reset to");
            return;
        };
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to reset in");
            return;
        };
        let mode = match command {
            "commits.reset-soft" => ResetMode::Soft,
            "commits.reset-mixed" => ResetMode::Mixed,
            _ => ResetMode::Hard,
        };
        // An answering command spends a standing question and does nothing
        // else. The check is *before* any arming — the arm is the menu
        // command's to set, and an answer that opened a question by itself
        // would be two presses deciding a hard reset.
        if !view.read(cx).armed() {
            self.set_notice("no reset is being asked — run commits.reset-menu from Commands");
            return;
        }
        if !view.update(cx, |v, _| v.confirm_or_arm_reset(&commit.sha)) {
            // Armed on a different commit — the cursor moved since `g`
            // without a command running to drop the arm. The row moved; the
            // question asks again rather than landing on the wrong sha.
            self.set_question(Self::reset_question(&commit));
            return;
        }
        self.notice = None; // the question is spent; the running band speaks next
        let job =
            gitten_app::verbs::Write::reset(&writes.repo, mode, commit.sha.clone().into_bytes());
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `commits.revert`: land the inverse of the commit the keyboard is on
    /// as a new commit. Nothing existing moves or is destroyed — dropping
    /// the result undoes the undo — so there is no confirmation dance; a
    /// conflicted revert refuses with git's own words and leaves its
    /// question in the working tree.
    pub(crate) fn revert_selected(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice("commits.revert is not supported here");
            return;
        };
        let view = view.clone();
        let host = config::host(cx);
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to revert");
            return;
        };
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to revert in");
            return;
        };
        let job = gitten_app::verbs::Write::revert(&writes.repo, commit.sha.into_bytes());
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `commits.cherry-pick`: apply the commit under the keyboard onto the
    /// current branch as a new commit. Nothing existing moves and the
    /// original stays where it is — dropping the copy undoes the pick — so
    /// there is no confirmation dance; a conflicted pick refuses with git's
    /// own words and leaves its question in the working tree, found by the
    /// re-acquire every finish schedules.
    ///
    /// Detached HEAD refuses here rather than in git's sentence: a pick
    /// lands on *the current branch*, and the reader aimed at a row of
    /// history, so the honest answer names where the result would have gone.
    pub(crate) fn cherry_pick_selected(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice("commits.cherry-pick is not supported here");
            return;
        };
        let view = view.clone();
        let host = config::host(cx);
        // Meet the list where it actually is, like every verb above: a
        // scrollbar drag moved the offset without moving the cursor.
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to cherry-pick");
            return;
        };
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to cherry-pick in");
            return;
        };
        use gitten_core::refs::HeadState;
        match writes.repo.head() {
            Ok(HeadState::Branch { .. }) => {}
            Ok(HeadState::Detached { .. }) => {
                self.set_notice("HEAD is detached here; a cherry-pick needs a branch to land on");
                return;
            }
            Err(e) => {
                self.set_notice(e);
                return;
            }
        }
        let job = gitten_app::verbs::Write::cherry_pick(&writes.repo, commit.sha.into_bytes());
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `commits.squash-up` / `commits.fixup-up` / `commits.drop-commit`:
    /// rewrite the branch with the commit under the keyboard folded into
    /// its parent or gone entirely.
    ///
    /// The plan is composed over the same window of history the pane drew —
    /// [`gitten_core::rebase::compose`] refuses anything it cannot cover
    /// whole: merges (a rebase would flatten them), side commits
    /// interleaved into the window (a wholesale plan would drop their
    /// changes), a root under the keyboard. Those refusals arrive here as
    /// sentences instead of jobs.
    ///
    /// All three rewrite history — commits leave the branch, recoverable
    /// only through the reflog — so each asks twice, exactly as reset-hard
    /// does: first press arms the row and says so, any cursor move, wheel
    /// or refresh disarms, second press on the same commit builds the job.
    pub(crate) fn rewrite_selected(&mut self, command: &str, cx: &mut Context<Self>) {
        use gitten_core::rebase::{compose, Rewrite};
        let kind = match command {
            "commits.squash-up" => Rewrite::SquashUp,
            "commits.fixup-up" => Rewrite::FixupUp,
            _ => Rewrite::Drop,
        };
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice(format!("{command} is not supported here"));
            return;
        };
        let view = view.clone();
        let host = config::host(cx);
        // Meet the list where it actually is, like every verb above: a
        // scrollbar drag moved the offset without moving the cursor.
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to rewrite");
            return;
        };
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to rewrite");
            return;
        };
        if !view.update(cx, |v, _| v.confirm_or_arm_rewrite(&commit.sha)) {
            let asked = match kind {
                Rewrite::SquashUp => {
                    gitten_core::list::question(&format!("squash {} into its parent", commit.short))
                }
                Rewrite::FixupUp => {
                    gitten_core::list::question(&format!("fixup {} into its parent", commit.short))
                }
                Rewrite::Drop => gitten_core::list::question(&format!("drop {}", commit.short)),
            };
            self.set_question(asked);
            return;
        }
        self.notice = None; // the question is spent; the running band speaks next

        // The same window acquisition loaded the pane from; composing over
        // less would be composing over a lie.
        const LOG_WINDOW: usize = 5000;
        let history = match writes.repo.log(LOG_WINDOW) {
            Ok(history) => history,
            Err(e) => {
                self.set_notice(e);
                return;
            }
        };
        let index = history.iter().position(|c| c.sha == commit.sha);
        let (upstream, script) = match index.map(|i| compose(kind, &history, i)) {
            Some(Ok(composed)) => composed,
            Some(Err(reason)) => {
                self.set_notice(reason);
                return;
            }
            None => {
                self.set_notice(format!(
                    "{} is older than the {} commits loaded, so a plan built \
                     from this window could not be complete",
                    commit.short, LOG_WINDOW
                ));
                return;
            }
        };
        let job = gitten_app::verbs::Write::rebase_todo(&writes.repo, upstream, script);
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `rebase.abort` / `rebase.continue`: drive the rebase git is holding
    /// mid-flight. Abort puts branch, index and working tree back where the
    /// rewrite started; continue carries it onward once a human has
    /// resolved whatever stopped it — and a further conflict comes back
    /// refused in git's words with the state standing, ready to drive again.
    /// Neither reads a pane and neither asks twice: both only ever mean
    /// something while a stranded state exists, and git answers "no rebase
    /// in progress" verbatim when there is none.
    pub(crate) fn rebase_abort_command(&mut self, _cx: &mut Context<Self>) {
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to abort in");
            return;
        };
        if !self.queue_write(
            &writes,
            Box::new(gitten_app::verbs::Write::rebase_abort(&writes.repo)),
        ) {
            self.set_notice("the job queue is shutting down");
        }
    }

    pub(crate) fn rebase_continue_command(&mut self, _cx: &mut Context<Self>) {
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to continue in");
            return;
        };
        if !self.queue_write(
            &writes,
            Box::new(gitten_app::verbs::Write::rebase_continue(&writes.repo)),
        ) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `commits.cherry-pick-abort` / `commits.cherry-pick-continue`: drive
    /// the cherry-pick git is holding mid-flight — the same door as
    /// rebase.abort / rebase.continue, on its own names. Rebase's capitals
    /// answer a *rebase* state; run over `CHERRY_PICK_HEAD` they come back
    /// "no rebase in progress", true and useless. Abort puts branch, index
    /// and working tree back where the pick started; continue carries it
    /// onward once conflicts are resolved, a further conflict refused in
    /// git's words with the state standing.
    pub(crate) fn cherry_pick_abort_command(&mut self, _cx: &mut Context<Self>) {
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to abort in");
            return;
        };
        if !self.queue_write(
            &writes,
            Box::new(gitten_app::verbs::Write::cherry_pick_abort(&writes.repo)),
        ) {
            self.set_notice("the job queue is shutting down");
        }
    }

    pub(crate) fn cherry_pick_continue_command(&mut self, _cx: &mut Context<Self>) {
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to continue in");
            return;
        };
        if !self.queue_write(
            &writes,
            Box::new(gitten_app::verbs::Write::cherry_pick_continue(&writes.repo)),
        ) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `commits.rebase-onto`: move the branch HEAD is on onto the row the
    /// keyboard is on — plain rebase, no plan, on the same terms as every
    /// other write: a dirty tree is git's refusal verbatim, a conflict
    /// leaves its state standing for [`Write::rebase_abort`] to undo.
    ///
    /// The key lives in [branches], because that is where the thing aimed at
    /// lives — lazygit keeps its rebase key there too. Rewrites this
    /// branch's own commits, so it asks twice like the fold verbs do.
    pub(crate) fn rebase_branch_selected(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Branches { .. })) {
            self.set_notice("commits.rebase-onto is not supported here");
            return;
        }
        let Some(target) = self.branches_target(cx) else {
            self.set_notice("nothing selected to rebase onto");
            return;
        };
        let shown = match &target {
            views::branches::Target::Local(name) => name.to_string_lossy().into_owned(),
            views::branches::Target::Remote { remote, branch } => {
                format!("{}/{}", remote.to_string_lossy(), branch.to_string_lossy())
            }
            views::branches::Target::Detached => String::from("(detached)"),
        };
        let Some(Screen::Branches { view, .. }) = self.active() else {
            unreachable!("checked above");
        };
        if matches!(target, views::branches::Target::Detached) {
            self.set_notice("HEAD is detached here; check out a branch first");
            return;
        }
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to rebase in");
            return;
        };
        if !view.update(cx, |b, _| b.confirm_or_arm_rebase(&target)) {
            self.set_question(gitten_core::list::question(&format!(
                "rebase this branch onto {shown}"
            )));
            return;
        }
        self.notice = None; // the question is spent; the running band speaks next
        let upstream = match target {
            views::branches::Target::Local(name) => name.as_bytes().to_vec(),
            views::branches::Target::Remote { remote, branch } => {
                // The full refname git resolves, joined from the halves the
                // model keeps apart because either may hold a slash.
                let mut full = remote.as_bytes().to_vec();
                full.push(b'/');
                full.extend_from_slice(branch.as_bytes());
                full
            }
            views::branches::Target::Detached => unreachable!("refused above"),
        };
        let job = gitten_app::verbs::Write::rebase_onto(&writes.repo, upstream);
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    // ---------------------------------------------------- the branch verbs

    /// The focused branches pane's target — what the keyboard is on, as
    /// verbs aim at it. `None` when the pane is not up at all.
    pub(crate) fn branches_target(&self, cx: &App) -> Option<views::branches::Target> {
        match self.active() {
            Some(Screen::Branches { view, .. }) => view.read(cx).current(),
            _ => None,
        }
    }

    /// `branches.checkout`: move HEAD onto the row the keyboard is on.
    ///
    /// A remote-tracking row checks out too, and detaches onto the fetched
    /// commit — git's own answer to "look at what the server has", and the
    /// reason [`views::branches::Target`] carries remotes at all. The one
    /// refusal said here is the detached row itself: already a place, not a
    /// branch to move to. Everything else — dirty tree, unknown name — is
    /// git's sentence, surfaced verbatim by the job.
    pub(crate) fn checkout_branch(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Branches { .. })) {
            self.set_notice("branches.checkout is not supported here");
            return;
        }
        let Some(target) = self.branches_target(cx) else {
            self.set_notice("nothing selected to check out");
            return;
        };
        if matches!(target, views::branches::Target::Detached) {
            self.set_notice("HEAD is already detached here");
            return;
        }
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to check out in");
            return;
        };
        let name = match target {
            views::branches::Target::Local(name) => name,
            views::branches::Target::Remote { remote, branch } => {
                // The full refname git resolves: `origin/main`, joined from
                // the halves the model keeps apart because either may hold
                // a slash.
                let mut full = remote.as_bytes().to_vec();
                full.push(b'/');
                full.extend_from_slice(branch.as_bytes());
                gitten_core::status::PathBytes::from_bytes(&full)
            }
            views::branches::Target::Detached => unreachable!("refused above"),
        };
        let job = gitten_app::verbs::Write::checkout(&writes.repo, name.as_bytes().to_vec());
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `repo.push` / `repo.pull` / `repo.fetch`: the repository's sync verbs.
    /// No row is read and none is needed — pull lets git resolve the current
    /// branch's own upstream, fetch takes every remote, and push's aiming is
    /// [`Write::push_current`](gitten_app::verbs::Write::push_current)'s,
    /// whose refusals arrive here as sentences instead of jobs.
    pub(crate) fn sync_remote(&mut self, command: &str, _cx: &mut Context<Self>) {
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to sync");
            return;
        };
        let job = match command {
            "repo.pull" => gitten_app::verbs::Write::pull(&writes.repo),
            "repo.fetch" => gitten_app::verbs::Write::fetch(&writes.repo, None),
            _ => match gitten_app::verbs::Write::push_current(&writes.repo) {
                Ok(job) => job,
                Err(reason) => {
                    self.set_notice(reason);
                    return;
                }
            },
        };
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `stashes.apply` / `stashes.pop` / `stashes.drop`: act on the row the
    /// keyboard is on, addressed by its index — which is also why only the
    /// drop asks twice. Apply and pop are recoverable in every direction that
    /// matters (a kept entry, an apply that refused); a drop is final, so it
    /// arms like a discard and any cursor move, wheel or refresh disarms it —
    /// after a drop the numbers shift, and a yes aimed at yesterday's
    /// numbering is exactly the accident the double press exists to prevent.
    pub(crate) fn stash_selected(&mut self, command: &str, cx: &mut Context<Self>) {
        let Some(Screen::Stashes { view, .. }) = self.active() else {
            self.set_notice(format!("{command} is not supported here"));
            return;
        };
        let under = view
            .read(cx)
            .current()
            .map(|r| (r.index, r.title.to_string()));
        let Some((index, shown)) = under else {
            self.set_notice("nothing selected on the stash stack");
            return;
        };
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no stash stack to act on");
            return;
        };
        if command == "stashes.drop" && !view.update(cx, |s, _| s.confirm_or_arm_drop(index)) {
            // First press on this row: asked, not acted.
            self.set_question(views::stashes::drop_question(&shown));
            return;
        }
        if command == "stashes.drop" {
            self.notice = None; // the question is spent; the running band speaks next
        }
        let job = match command {
            "stashes.apply" => gitten_app::verbs::Write::stash_apply(&writes.repo, index),
            "stashes.pop" => gitten_app::verbs::Write::stash_pop(&writes.repo, index),
            _ => gitten_app::verbs::Write::stash_drop(&writes.repo, index),
        };
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `commits.checkout`: detach onto the commit under the keyboard,
    /// lazygit's space. Not asked twice — nothing is destroyed, HEAD's old
    /// branch keeps its name and the branches pane's space walks back — and
    /// refused over a fixture like every write, by the absence of rails.
    pub(crate) fn checkout_commit(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Commits { view, .. }) = self.active() else {
            self.set_notice("commits.checkout is not supported here");
            return;
        };
        let host = config::host(cx);
        view.update(cx, |v, _| v.reconcile(&host));
        let Some(commit) = view.read(cx).current().cloned() else {
            self.set_notice("nothing selected to check out");
            return;
        };
        let Some(writes) = self.writes() else {
            self.set_notice("a fixture has no repository to check out in");
            return;
        };
        let job = gitten_app::verbs::Write::checkout(&writes.repo, commit.sha.clone().into_bytes());
        if !self.queue_write(&writes, Box::new(job)) {
            self.set_notice("the job queue is shutting down");
        }
    }

    /// `branches.delete`: the destructive verb of this pane, confirmed on
    /// the keyboard exactly as `files.discard` is. First press arms the row
    /// and asks once in the band; second press on the same row deletes —
    /// merged work only, because an unmerged branch comes back refused in
    /// git's own words ("not fully merged") and that sentence is the force
    /// decision's proper home, not tonight's keymap.
    ///
    /// Remote rows refuse outright, on purpose: a tracking ref is the
    /// remote's shadow, and deleting it here would be a fetch's prune done
    /// by hand under a key that reads as something stronger.
    pub(crate) fn delete_branch_selected(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.active(), Some(Screen::Branches { .. })) {
            self.set_notice("branches.delete is not supported here");
            return;
        }
        // The desktop deliberately does not delete remote branches: a
        // tracking ref is its remote's shadow, pruned by fetch. The TUI
        // owns that verb (LG-075); this door keeps refusing it.
        if matches!(
            self.branches_target(cx),
            Some(views::branches::Target::Remote { .. })
        ) {
            self.set_notice("a remote-tracking row is its remote's shadow, pruned by fetch");
            return;
        }
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::delete_branch(&mut client);
    }
}
