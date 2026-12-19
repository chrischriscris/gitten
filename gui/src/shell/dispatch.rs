use super::*;

impl DevShell {
    /// Whether the keyboard is on the pane whose capability a table verb
    /// needs. `Repo` verbs have no pane of their own and are always held.
    fn holds_capability(&self, needs: gitten_app::dispatch::Capability) -> bool {
        use gitten_app::dispatch::Capability;
        match needs {
            Capability::Repo | Capability::Patch => true,
            Capability::Files => matches!(self.active(), Some(Screen::Files { .. })),
            Capability::Branches => matches!(self.active(), Some(Screen::Branches { .. })),
            Capability::History => matches!(self.active(), Some(Screen::Commits { .. })),
            Capability::Stashes => matches!(self.active(), Some(Screen::Stashes { .. })),
            Capability::Remotes => matches!(self.active(), Some(Screen::Remotes { .. })),
            Capability::Tags => matches!(self.active(), Some(Screen::Tags { .. })),
            Capability::Worktrees => matches!(self.active(), Some(Screen::Worktrees { .. })),
            Capability::Reflog => matches!(self.active(), Some(Screen::Reflog { .. })),
        }
    }

    /// One of the platform's menu actions: named dispatch through
    /// [`DevShell::run_command`], with the pending chord cleared first — a menu
    /// item is an intervening event, and a chord is a promise about what is on
    /// screen that survives none of them.
    pub(crate) fn native(&mut self, command: &str, cx: &mut Context<Self>) {
        self.run_command(command, cx);
    }

    /// One named command, run. **This is the one dispatch path**: the keymap
    /// resolves to a name, and whatever resolved it — a key, a chord, a menu
    /// item — arrives here and nowhere else.
    ///
    /// The client's own commands first, then the screen's. That order is what
    /// lets a screen override `back` one day without this file having to know.
    pub(crate) fn run_command(&mut self, command: &str, cx: &mut Context<Self>) {
        // A question asked below carries no answers of its own — the asking
        // verb only knows its sentence — so the dispatch attaches them from
        // the command that asked. Buttons are then a view of the notice:
        // same names the palette runs, vanishing with it.
        let had_question = matches!(self.notice, Some(Notice::Question { .. }));
        let before = self.notice.as_ref().map(|n| n.text().to_string());
        self.run_command_from(command, None, cx);
        let fresh = match &self.notice {
            Some(Notice::Question { text, answers }) if answers.is_empty() => {
                !had_question || before.as_deref() != Some(text.as_str())
            }
            _ => false,
        };
        if fresh {
            let answers: Vec<Answer> = question_answers(command)
                .iter()
                .map(|&(label, command)| Answer { label, command })
                .collect();
            if let Some(Notice::Question { answers: slot, .. }) = &mut self.notice {
                *slot = answers;
            }
        }
    }

    /// [`DevShell::run_command`] with the pane the event came *over*. The
    /// keyboard omits it and falls through to the focused pane, exactly as it
    /// always has; the wheel supplies the pane under the pointer, so a glance
    /// scrolls that list without moving the keyboard. App-wide commands keep
    /// their ordinary meaning regardless of where their binding originated —
    /// only the screen's own verbs read the target — which is the same rule
    /// the terminal's `dispatch_to` runs under.
    fn run_command_from(&mut self, command: &str, over: Option<&Screen>, cx: &mut Context<Self>) {
        // The palette's word, read again: a name it would not list, or would
        // list with a reason, is refused here with that same sentence before
        // any arm or pane is asked.
        if let Some(refusal) = runnable::refusal(command, self.availability().state(command)) {
            self.set_notice(refusal);
            cx.notify();
            return;
        }
        match command {
            "message.show" => {
                // Only meaningful while an error stands: the overlay is the
                // error's full text, and there is nothing else to show.
                if self.error.is_some() {
                    self.show_message = !self.show_message;
                }
            }
            "quit" => cx.quit(),
            "help" | "commands.palette" => self.open_palette(cx),
            // Settings stand in their own window now, not over this one: the
            // command opens (or activates) it, and the window owns its own
            // keyboard from there. Every door — `,`, the gear, the menu,
            // `cmd-,` — arrives here, so this stays the one opener.
            "settings" => {
                settings_window::open(cx.entity(), cx);
            }
            "back" => self.back(cx),
            "theme.picker" => self.open_theme_picker(cx),
            "theme.cycle" => self.cycle_theme(cx),
            "input.accept" => self.close_input(true, cx),
            "input.cancel" => self.close_input(false, cx),
            // Focus lists without pointing: cycle the registry in drawing
            // order, or walk one stop over toward the diff. Tab covers
            // regions; these cover lists.
            "pane.next" => self.cycle_pane(1, cx),
            "pane.prev" => self.cycle_pane(-1, cx),
            "pane.left" => self.pane_walk(-1, cx),
            "pane.right" => self.pane_walk(1, cx),
            // Refresh everything. The wave itself is the queue
            // finish's; this just rings the bell.
            "repo.refresh" => {
                let sent = self.writes().map(|w| w.send(Box::new(RefreshAll)));
                match sent {
                    Some(true) => {}
                    Some(false) => self.set_notice("the job queue is shutting down"),
                    None => self.set_notice("a fixture has nothing to refresh"),
                }
            }
            // The repository the window sits on is itself switchable: the
            // title opens the recent menu, `o` does the same from the
            // keyboard, `O` skips the menu for the path field, `browse`
            // skips it for the system file picker, and the unbound
            // next/prev cycle the MRU for whoever binds them.
            "project.switch" => self.toggle_project_menu(cx),
            "project.open" => self.begin_project_path(cx),
            "project.browse" => self.browse_for_project(cx),
            "project.next" => self.cycle_project(1, cx),
            "project.prev" => self.cycle_project(-1, cx),
            // lazygit's 0: the main view, from wherever the keyboard was.
            "diff.focus" => self.set_spot(Spot::Main, cx),
            "commits.focus" => self.focus_named("commits", cx),
            "files.focus" => self.focus_named("files", cx),
            "stashes.focus" => self.focus_named("stashes", cx),
            "branches.focus" => self.focus_named("branches", cx),
            "remotes.focus" => self.focus_named("remotes", cx),
            "tags.focus" => self.focus_named("tags", cx),
            "worktrees.focus" => self.focus_named("worktrees", cx),
            "reflog.focus" => self.focus_named("reflog", cx),
            "commits.open-diff" => self.focus_main(cx),
            "commits.search" | "files.search" | "branches.search" | "stashes.search"
            | "remotes.search" | "tags.search" | "worktrees.search" | "reflog.search" => {
                self.begin_search(command, cx)
            }
            // History's verbs, aimed at the selected commit. Reset
            // and revert read the pane; the write goes through the queue.
            // The reset question is answered from Commands: `reset-menu`
            // opens it, and the three strengths answer it while it stands.
            "commits.reset-menu" => self.reset_menu(cx),
            "commits.reset-soft" | "commits.reset-mixed" | "commits.reset-hard" => {
                self.reset_selected(command, cx)
            }
            "commits.new-tag" => self.begin_tag_prompt(cx),
            "commits.new-branch" => self.begin_commit_branch_prompt(cx),
            // History's rewrites, composed over the pane's own window of
            // log and run through the queue. All three ask twice.
            "commits.squash-up" | "commits.fixup-up" | "commits.drop-commit" => {
                self.rewrite_selected(command, cx)
            }
            // The working tree's verbs. Context comes from the focused pane,
            // the write from the job queue — and where either is missing, the
            // same honest sentence an unknown command gets.
            "workspace.changes" => self.enter_workspace(cx),
            "workspace.history" => self.enter_history(cx),
            // The three rails' toggles: the strip button, the header button,
            // the View menu and `cmd-b`/`cmd-alt-b` all arrive here, so a
            // rail can never drift into a second behavior per door.
            "workspace.toggle-sidebar" => self.toggle_sidebar(cx),
            "workspace.toggle-inspector" => self.toggle_inspector(cx),
            "workspace.toggle-timeline" => self.toggle_timeline(cx),
            // A pick, not a poll: a row click dispatches this after moving
            // the cursor, and choosing a file spends the launch hold even
            // when it names the file the cursor already sat on.
            "workspace.preview" => {
                self.workspace.launch = views::workspace::LaunchHold::Off;
                self.sync_workspace_preview(cx);
            }
            // The other side of what the centre is showing, when what it is
            // showing is a blob: the diff has its own halves and does not
            // answer this, which is the honest silence of a command that does
            // not apply.
            "blob.flip" => self.flip_blob(cx),
            // The centre's other body: the file as a document rather than as a
            // diff. A sentence in the band when the file has no document to
            // draw, which is what keeps this from being a mode.
            "document.flip" => self.flip_document(cx),
            "files.commit" => self.begin_commit_message(cx),
            "files.amend" => self.begin_amend_message(cx),
            // The diff pane's verbs, aimed at the hunk under its keyboard.
            "diff.stage-hunk" | "diff.unstage-hunk" | "diff.discard-hunk" => {
                self.hunk_verb(command, cx)
            }
            // The branches panel's verbs, over the same two rails.
            "branches.checkout" => self.checkout_branch(cx),
            "branches.new" => self.begin_branch_new(cx),
            "branches.rename" => self.begin_branch_rename(cx),
            "branches.new-tag" => self.begin_branch_tag_prompt(cx),
            "branches.delete" => self.delete_branch_selected(cx),
            "remotes.new" => self.begin_remote_new(cx),
            "remotes.edit" => self.begin_remote_edit(cx),
            "tags.new" => self.begin_tags_new(cx),
            "tags.push" => self.begin_tags_push(cx),
            "worktrees.new" => self.begin_worktrees_new(cx),
            "worktrees.switch" => self.switch_worktree(cx),
            // Aimed at the branch row the keyboard is on, so it lives with
            // the branches verbs even though the command name sits in the
            // commits family — the name says what happens to history; the
            // pane says where the aim comes from.
            "commits.rebase-onto" => self.rebase_branch_selected(cx),
            // The inspector's commit door: the button, the key and the
            // dialog confirm all arrive here or below, and the write is
            // always `act::commit_message`'s — never a second
            // implementation beside the prompt path.
            "workspace.commit" => self.open_commit_confirm(cx),
            "workspace.commit-confirm" => self.confirm_commit(cx),
            "workspace.commit-cancel" => self.cancel_commit_confirm(cx),
            "copy.selection" => self.copy_selection(cx),
            // Both are answered by whichever screen is up; a commit graph has no
            // selection yet, and a command nothing handles there is inert — the
            // same answer an unbound key gives.
            "select.all" | "select.none" => {
                if let Some(input) = self.input.clone() {
                    input.update(cx, |input, cx| {
                        input.select_all_text(command == "select.all", cx)
                    });
                } else if let Some(screen) = self.active() {
                    screen.select(command == "select.all", cx);
                }
            }
            // The workspace center is not a Screen, so its keyboard verbs
            // need an explicit door: workspace up with a built center and
            // keyboard in the diff region, and the view/diff movement names
            // go to the center view. The flag alone is not enough — a fresh
            // shell names the workspace before its first entry builds the
            // center, and swallowing keys for a view that does not exist
            // yet is the silent kind of wrong. The files pane keeps its
            // names through the ordinary path while spot is List; the
            // hidden main view keeps none.
            "view.down" | "view.up" | "view.page-down" | "view.page-up" | "view.scroll-down"
            | "view.scroll-up" | "view.top" | "view.bottom" | "view.left" | "view.right"
            | "diff.next-file" | "diff.prev-file" | "diff.cycle-layout" | "diff.cycle-wrap"
                if self.spot == Spot::Main && self.main_diff().is_some() =>
            {
                if let Some(main) = self.main_diff() {
                    let host = config::host(cx);
                    main.update(cx, |v, _| {
                        v.run_view(command, &host);
                    });
                }
            }
            _ => {
                if let Some(needs) = gitten_app::dispatch::capability(command) {
                    if !self.holds_capability(needs) {
                        self.set_notice(format!("{command} is not supported here"));
                    } else {
                        let mut acts = WindowActs { shell: self, cx };
                        gitten_app::dispatch::dispatch(&mut acts, command);
                    }
                } else {
                    let known = match over.or_else(|| self.active()) {
                        Some(screen) => {
                            let host = config::host(cx);
                            let writes = self.writes();
                            screen.run(command, &host, writes.as_ref(), cx)
                        }
                        None => false,
                    };
                    if !known {
                        // Runnable by the availability — an extension pane's
                        // declared name — but the pane asked is not the one that
                        // answers it. Said, not swallowed.
                        self.set_notice(runnable::unsupported(command));
                    }
                }
            }
        }
        // The keyboard may just have moved the commits cursor — or a refresh
        // may have re-anchored it under the last command. Either way this is
        // the one hook every command leaves through, so it is where the main
        // view learns its selection changed. One read on the no-op path.
        self.sync_main_diff(cx);
        // The workspace center learns the same way, off the files cursor.
        // Disabled is one bool read; a refresh wave re-lands the same
        // selection with a newer generation, which the guard below counts
        // as new — staging a hunk re-aims the preview at the moved side.
        self.sync_workspace_preview(cx);
        cx.notify();
    }
}
