use super::*;

impl DevShell {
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
        let Some(writes) = self.writes() else {
            self.set_notice("no repository is open");
            return;
        };
        let side = self.hunk_side(command, &path, &writes.repo, cx);
        // The two-press arm lives in the shared tail, after the shared
        // verb refusal: arming first would set a live question on a hunk no
        // verb can serve, and a standing question that can never be spent is
        // worse than a refusal.
        if let Some(refusal) = gitten_app::act::verb_refusal(command, side) {
            self.set_notice(refusal);
            return;
        }
        self.submit_hunk_patch(command, &path, &hunk, side, cx, Some((view, row)));
    }

    /// The side of the index a hunk verb on `path` aims at, from the status
    /// the files pane already holds. Not a fresh `git status`: this runs on
    /// the UI thread on every keypress, and `act::hunk_job` re-reads the
    /// side itself before it writes. A path the pane does not list falls
    /// back by the command's own meaning: stage and discard aim at the
    /// working tree, unstage at the index. A launch with no files pane has
    /// no status to consult and reads one, once per verb.
    fn hunk_side(
        &self,
        command: &str,
        path: &str,
        repo: &gitten_git::Handle,
        cx: &App,
    ) -> gitten_app::act::HunkSide {
        use views::files::Section;
        let files = self.panes.iter().find_map(|screen| match screen {
            Screen::Files { view, .. } => Some(view.read(cx)),
            _ => None,
        });
        let listed: Box<dyn Fn(Section) -> bool> = match files {
            Some(files) => Box::new(move |section| {
                files
                    .paths_in(section)
                    .iter()
                    .any(|p| p.as_bytes() == path.as_bytes())
            }),
            None => {
                let status = repo.status().ok();
                Box::new(move |section| {
                    let Some(s) = &status else { return false };
                    let hit = |p: &[u8]| p == path.as_bytes();
                    match section {
                        Section::Untracked => s.untracked.iter().any(|e| hit(e.path.as_bytes())),
                        Section::Staged => s.staged.iter().any(|e| hit(e.path.as_bytes())),
                        Section::Unstaged => s.unstaged.iter().any(|e| hit(e.path.as_bytes())),
                        Section::Conflicts => false,
                    }
                })
            }
        };
        if listed(Section::Untracked) {
            return gitten_app::act::HunkSide::Untracked;
        }
        let staged = listed(Section::Staged);
        let unstaged = listed(Section::Unstaged);
        match command {
            "diff.unstage-hunk" => {
                if staged || !unstaged {
                    gitten_app::act::HunkSide::Staged
                } else {
                    gitten_app::act::HunkSide::Unstaged
                }
            }
            _ => {
                if unstaged || !staged {
                    gitten_app::act::HunkSide::Unstaged
                } else {
                    gitten_app::act::HunkSide::Staged
                }
            }
        }
    }

    /// The shared tail of every hunk write — the keyboard's verb and the
    /// workspace strip's button alike: the shared verb refusal, the discard
    /// two-press, and [`gitten_app::act::hunk_job`]'s fresh re-read and
    /// checked patch. Gates about *where* (which screen, which side) stay
    /// with the callers. The optional armer carries the keyboard's row for
    /// the discard ask-twice; `None` (the strip never discards) counts as
    /// already armed and runs.
    pub(crate) fn submit_hunk_patch(
        &mut self,
        command: &str,
        path: &str,
        hunk: &gitten_core::Hunk,
        side: gitten_app::act::HunkSide,
        cx: &mut Context<Self>,
        arm: Option<(Entity<views::diff::Diff>, (u16, u32))>,
    ) {
        let Some(writes) = self.writes() else {
            self.set_notice("no repository is open");
            return;
        };
        if let Some(refusal) = gitten_app::act::verb_refusal(command, side) {
            self.set_notice(refusal);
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
        let host = config::host(cx);
        let ask = gitten_app::act::HunkAsk {
            path: path.to_string(),
            side,
            selection: gitten_app::act::HunkSelection::Whole(hunk.clone()),
        };
        match gitten_app::act::hunk_job(
            command,
            ask,
            &writes.repo,
            &host.differ,
            &Overrides::default(),
        ) {
            Ok(job) => {
                if !self.queue_write(&writes, job) {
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
        let section = match &self.workspace.last {
            Some((section, previewed, _)) if previewed.as_bytes() == path.as_bytes() => *section,
            _ => {
                self.set_notice("the preview moved under the hunk strip");
                return;
            }
        };
        let Some(hunk) = center.read(cx).hunk_content(&path, hunk_no) else {
            self.set_notice("that hunk is gone — the file changed under the strip");
            return;
        };
        let (command, side) = match section {
            views::files::Section::Staged => {
                ("diff.unstage-hunk", gitten_app::act::HunkSide::Staged)
            }
            views::files::Section::Untracked => {
                ("diff.stage-hunk", gitten_app::act::HunkSide::Untracked)
            }
            _ => ("diff.stage-hunk", gitten_app::act::HunkSide::Unstaged),
        };
        // Staging moves the sides, so the preview re-aims the way the
        // dispatch tail re-aims it after every keyboard verb.
        self.submit_hunk_patch(command, &path, &hunk, side, cx, None);
        self.sync_workspace_preview(cx);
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
        if view.update(cx, |v, _| {
            v.confirm_or_arm_reset("commits.reset-menu", &commit.sha)
        }) {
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
        let Some(_writes) = self.writes() else {
            self.set_notice("a fixture has no repository to reset in");
            return;
        };
        let mode = match command {
            "commits.reset-soft" => ResetMode::Soft,
            "commits.reset-mixed" => ResetMode::Mixed,
            _ => ResetMode::Hard,
        };
        // A standing operation answers ahead of the question: the shared
        // history guard names what is standing and what to do about it.
        if self.operation.is_some() {
            let mut client = WindowActs { shell: self, cx };
            gitten_app::act::reset_to(&mut client, command, mode);
            return;
        }
        // An answering command spends a standing question and does nothing
        // else. The check is *before* any arming — the arm is the menu
        // command's to set, and an answer that opened a question by itself
        // would be two presses deciding a hard reset.
        if !view.read(cx).armed() {
            self.set_notice("no reset is being asked — run commits.reset-menu from Commands");
            return;
        }
        if view.read(cx).armed_sha().as_deref() != Some(commit.sha.as_str()) {
            // Armed on a different commit — the cursor moved since `g`
            // without a command running to drop the arm. The row moved; the
            // question asks again rather than landing on the wrong sha.
            view.update(cx, |v, _| {
                v.confirm_or_arm_reset("commits.reset-menu", &commit.sha);
            });
            self.set_question(Self::reset_question(&commit));
            return;
        }
        self.notice = None; // the question is spent; the running band speaks next
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::reset_to(&mut client, command, mode);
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
        use gitten_core::rebase::Rewrite;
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
        if self.writes().is_none() {
            self.set_notice("a fixture has no repository to rewrite");
            return;
        }
        if self.operation.is_some() {
            let mut client = WindowActs { shell: self, cx };
            gitten_app::act::rewrite_commit(&mut client, command, kind);
            return;
        }
        let armed = view.read(cx).armed_is(command, &commit.sha);
        if !armed {
            view.update(cx, |v, _| {
                v.confirm_or_arm_rewrite(command, &commit.sha);
            });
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
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::rewrite_commit(&mut client, command, kind);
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
        if self.writes().is_none() {
            self.set_notice("a fixture has no repository to rebase in");
            return;
        }
        let upstream = match &target {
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
        if self.operation.is_some() {
            let mut client = WindowActs { shell: self, cx };
            gitten_app::act::rebase_onto(&mut client, upstream, shown);
            return;
        }
        if !view.update(cx, |b, _| b.confirm_or_arm_rebase(&target)) {
            self.set_question(gitten_core::list::question(&format!(
                "rebase this branch onto {shown}"
            )));
            return;
        }
        self.notice = None; // the question is spent; the running band speaks next
        self.client_arm = Some(("commits.rebase-onto".into(), upstream.clone()));
        let mut client = WindowActs { shell: self, cx };
        gitten_app::act::rebase_onto(&mut client, upstream, shown);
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
