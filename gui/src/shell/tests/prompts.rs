use super::*;

#[test]
fn the_commit_gate_ignores_a_whitespace_summary() {
    // The inspector's Commit button and the confirm door share this
    // gate with the prompt path's refusal: blank is blank, whatever
    // the draft's description holds.
    use super::CommitDraft;
    assert!(!CommitDraft::default().has_message());
    assert!(!CommitDraft {
        summary: "   \n  ".into(),
        description: "real words".into(),
    }
    .has_message());
    assert!(CommitDraft {
        summary: "name the change".into(),
        ..Default::default()
    }
    .has_message());
}

#[test]
fn the_commit_message_shapes_git_two_paragraphs() {
    // What `git commit` receives: the subject alone when no
    // description was written — an empty second paragraph would be
    // content, not absence — and git's own blank line between them
    // when one was.
    use super::CommitDraft;
    assert_eq!(
        CommitDraft {
            summary: "name the change".into(),
            ..Default::default()
        }
        .message(),
        "name the change"
    );
    assert_eq!(
        CommitDraft {
            summary: "name the change".into(),
            description: "  why it reads this way  ".into(),
        }
        .message(),
        "name the change\n\n  why it reads this way  "
    );
}

#[gpui::test]
fn slash_opens_a_live_search_and_enter_leaves_what_it_found(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
    type_query(&shell, cx, "engine");

    shell.read_with(cx, |shell, _| {
        assert!(
            matches!(shell.prompt, Some(super::Prompt::Search { .. })),
            "{:?}",
            shell.prompt
        );
    });
    let view = commits_view(&shell, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.rows(), 15, "the list filtered while typing");
        assert_eq!(v.filter_note().as_deref(), Some("15/30"));
    });

    // Enter closes with the query standing; the count stays in the title.
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    shell.read_with(cx, |shell, app| {
        assert!(shell.input.is_none());
        assert_eq!(shell.active_label(app).as_ref(), "~/src · 15/30");
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.rows(), 15, "accept kept the filter")
    });
}

#[gpui::test]
fn esc_clears_the_filter_along_with_the_prompt(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
    type_query(&shell, cx, "engine");
    let view = commits_view(&shell, cx);
    view.read_with(cx, |v, _| assert_eq!(v.rows(), 15));

    // The real exit key: `back` finds the input and cancels it.
    shell.update(cx, |shell, cx| shell.back(cx));
    shell.read_with(cx, |shell, app| {
        assert!(shell.input.is_none());
        assert_eq!(shell.active_label(app).as_ref(), "~/src", "restored");
    });
    view.read_with(cx, |v, _| assert_eq!(v.rows(), 30, "nothing left standing"));
}

#[gpui::test]
fn a_second_slash_edits_the_standing_query(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
    type_query(&shell, cx, "engine");
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));

    // Reopen: the pane still holds the query, so the field starts from
    // it rather than from nothing.
    type_query(&shell, cx, "");
    let value = shell.read_with(cx, |shell, app| {
        shell
            .input
            .as_ref()
            .map(|field| field.read(app).value().to_string())
    });
    assert_eq!(value.as_deref(), Some("engine"));

    // Narrowing from there filters live from the longer query.
    let typed = shell.read_with(cx, |shell, _| shell.input.clone().unwrap());
    typed.update(cx, |field, cx| field.replace(None, " note 3", cx));
    cx.run_until_parked();
    let view = commits_view(&shell, cx);
    view.read_with(cx, |v, _| {
        assert!(matches!(v.query(), Some(q) if q.contains("note 3")));
        assert!(v.rows() < 15, "the edited query applied live");
    });
}

#[gpui::test]
fn an_empty_accept_takes_the_filter_back_off(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);

    // Accepting an untouched prompt clears nothing because there is
    // nothing to clear — and says so by leaving the label alone.
    type_query(&shell, cx, "");
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.active_label(app).as_ref(), "~/src");
    });

    // A standing filter comes off live the moment the field is emptied:
    // cmd-a and delete are enough, before enter even lands.
    type_query(&shell, cx, "engine");
    let typed = shell.read_with(cx, |shell, _| shell.input.clone().unwrap());
    typed.update(cx, |field, cx| {
        field.select_all_text(true, cx);
        field.replace(None, "", cx);
    });
    cx.run_until_parked();
    let view = commits_view(&shell, cx);
    view.read_with(cx, |v, _| {
        assert_eq!(v.rows(), 30, "cleared while still open")
    });
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.active_label(app).as_ref(), "~/src");
    });
}

#[gpui::test]
fn search_says_so_where_nothing_answers_it(cx: &mut TestAppContext) {
    // No repository data at all is still a commits screen — it answers.
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| shell.run_command("commits.search", cx));
    shell.read_with(cx, |shell, _| assert!(shell.input.is_some()));

    // And the verb is one keypress away in every list pane now: over
    // the working tree, the same command filters the focused list.
    let (shell, _repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("files.search", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some(), "the files pane answers, too");
    });
}

#[gpui::test]
fn a_drop_arms_then_confirms_on_the_second_press_of_the_same_row(cx: &mut TestAppContext) {
    let (shell, repo) = stashes_shell(cx);
    // History focuses the commits pane, so hand the keyboard back to
    // the stashes pane this test is about. The workspace stays up:
    // the preview schedule early-outs outside Changes, and the
    // arm/confirm behavior under test never depended on the stack.
    shell.update(cx, |shell, cx| {
        shell.run_command("workspace.history", cx);
        shell.focus_named("stashes", cx);
    });

    // First press: asked, in the band; nothing written.
    shell.update(cx, |shell, cx| shell.run_command("stashes.drop", cx));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty());
        assert!(
            shell
                .notice
                .as_ref()
                .map(Notice::text)
                .unwrap_or_default()
                .contains("drop stash@{0}? press again"),
            "{:?}",
            shell.notice
        );
    });

    // Second press on the same row: spent, written, question cleared.
    shell.update(cx, |shell, cx| shell.run_command("stashes.drop", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["stash drop stash@0"]);
    shell.read_with(cx, |shell, _| assert!(shell.notice.is_none()));
}

#[gpui::test]
fn a_cursor_move_disarms_an_armed_stash_drop(cx: &mut TestAppContext) {
    let (shell, repo) = stashes_shell(cx);
    shell.update(cx, |shell, cx| {
        let Some(Screen::Stashes { view, .. }) = shell.active() else {
            panic!("stashes pane lost");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |v, _| {
            v.run_view("view.bottom", &host); // arm target: stash@{1}
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("stashes.drop", cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_ref()
                .map(Notice::text)
                .unwrap_or_default()
                .contains("drop stash@{1}?"),
            "{:?}",
            shell.notice
        );
    });

    // One step up: the keyboard left the question's row, so the next
    // press asks about the row it lands on instead of executing.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Stashes { view, .. }) = shell.active() else {
            panic!("stashes pane lost");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |v, _| {
            v.run_view("view.up", &host);
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("stashes.drop", cx));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty(), "nothing was dropped");
        assert!(
            shell
                .notice
                .as_ref()
                .map(Notice::text)
                .unwrap_or_default()
                .contains("drop stash@{0}?"),
            "the question followed the keyboard: {:?}",
            shell.notice
        );
    });
}

#[gpui::test]
fn commit_opens_the_field_and_the_accepted_text_becomes_the_job(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);

    shell.update(cx, |shell, cx| shell.run_command("files.commit", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some(), "no field opened");
    });

    // Typed text, as the platform would have left it; the rest of this
    // test drives the real accept path.
    shell.update(cx, |shell, cx| {
        let text = "fix: the \"thing\"\n\nand a body";
        let field = cx.new(|cx| input::Input::new("commit", "commit message", text, cx));
        shell.open_input(field, cx);
        shell.prompt = Some(super::Prompt::CommitMessage);
    });
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));

    pump_write(&shell, cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_none(), "the field stayed open");
    });
    assert_eq!(
        repo.wrote(),
        vec![format!("commit fix: the \"thing\"\n\nand a body")],
        "the message arrived byte-for-byte"
    );
}

#[gpui::test]
fn an_empty_commit_refuses_at_accept_without_submitting_anything(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("files.commit", cx));
    // The field opens empty and is accepted empty — the shape of hitting
    // enter on an untouched prompt.
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_none());
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("message"),
            "the refusal went unsaid: {:?}",
            shell.notice
        );
    });
    // Nothing ever reached the queue, however long the worker waits.
    std::thread::sleep(Duration::from_millis(100));
    shell.read_with(cx, |shell, _| {
        if let Some(event) = shell.jobs.try_next() {
            panic!("a refused commit still submitted: {event:?}");
        }
    });
    assert!(repo.wrote().is_empty());
}

/// The inspector's draft against the commit finish line: a refused
/// commit keeps its words standing beside git's verbatim error (and
/// drops the dialog); a clean finish spends exactly that
/// repository's draft. The production pump both times — submit,
/// drain, and the re-acquire wave — never a test-local event read.
#[gpui::test]
fn a_refused_commit_keeps_its_draft_and_a_clean_one_spends_it(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = files_shell(cx);
    let submit = wire_runner(&shell, cx);
    let key = shell.read_with(cx, |shell, _| shell.draft_key().expect("a recorded repo"));
    let draft = || super::CommitDraft {
        summary: "keep the gutter still".into(),
        description: String::new(),
    };

    // Refused: the words survive, the dialog does not, the error is
    // git's own.
    shell.update(cx, |shell, _| {
        shell.drafts.insert(key.clone(), draft());
        shell.pending_commit_key = Some(key.clone());
        shell.commit_confirm = true;
    });
    assert!(submit.submit(Box::new(CommitJob { fail: true })).is_ok());
    pump_until(&shell, cx, |shell| shell.error.is_some());
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .drafts
                .get(&key)
                .is_some_and(super::CommitDraft::has_message),
            "the refused commit spent its draft"
        );
        assert!(
            !shell.commit_confirm,
            "the dialog stood over a finished job"
        );
        assert_eq!(
            shell.error.as_deref(),
            Some("hook declined"),
            "the band paraphrased the hook"
        );
    });

    // Clean: exactly this repository's draft is spent.
    shell.update(cx, |shell, _| {
        shell.error = None;
        shell.pending_commit_key = Some(key.clone());
    });
    assert!(submit.submit(Box::new(CommitJob { fail: false })).is_ok());
    pump_until(&shell, cx, |shell| shell.pending_commit_key.is_none());
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(
            !shell.drafts.contains_key(&key),
            "the clean commit kept its draft"
        );
    });
}

#[gpui::test]
fn discard_asks_on_the_first_press_and_acts_on_the_second(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    // The keyboard starts on notes.md under *unstaged*: the question is
    // "discard", and it is asked once in the band.
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("discard notes.md? press again to confirm"),
            "{:?}",
            shell.notice
        );
    });
    // Nothing was queued for a first press, however long the worker waits.
    std::thread::sleep(Duration::from_millis(50));
    assert!(repo.wrote().is_empty());

    // The second press on the same row spends the arm and rides the rails:
    // job off-thread, generation bump, re-acquire — everything stage rides.
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["discard notes.md"]);
}

#[gpui::test]
fn standing_questions_carry_clickable_answers(cx: &mut TestAppContext) {
    // The band button must name the armed command: clicking is running
    // it through the same dispatch the palette uses.
    let (shell, _repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    let answers = shell.read_with(cx, |shell, _| match &shell.notice {
        Some(Notice::Question { answers, .. }) => answers.clone(),
        other => panic!("no standing question: {other:?}"),
    });
    assert_eq!(
        answers
            .iter()
            .map(|answer| (answer.label, answer.command))
            .collect::<Vec<_>>(),
        [("Discard", "files.discard")],
    );

    // The reset menu arms three strengths, each its own command.
    let (history, _repo) = history_shell(cx);
    history.update(cx, |shell, cx| shell.run_command("commits.reset-menu", cx));
    let answers = history.read_with(cx, |shell, _| match &shell.notice {
        Some(Notice::Question { answers, .. }) => answers.clone(),
        other => panic!("no standing question: {other:?}"),
    });
    assert_eq!(
        answers
            .iter()
            .map(|answer| (answer.label, answer.command))
            .collect::<Vec<_>>(),
        [
            ("Soft", "commits.reset-soft"),
            ("Mixed", "commits.reset-mixed"),
            ("Hard", "commits.reset-hard"),
        ],
    );
}

#[gpui::test]
fn back_dismisses_a_standing_question(cx: &mut TestAppContext) {
    // Cancel is back is Esc: the sentence leaves, nothing runs. The
    // arm lapses with the row, so answering again re-arms honestly.
    let (shell, repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    shell.update(cx, |shell, cx| shell.run_command("back", cx));
    shell.read_with(cx, |shell, _| assert!(shell.notice.is_none()));
    std::thread::sleep(Duration::from_millis(50));
    assert!(repo.wrote().is_empty());
}

#[gpui::test]
fn an_untracked_discard_says_delete_because_that_is_what_it_does(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.staged.push(gitten_core::status::StagedEntry {
        path: "gone.txt".into(),
        change: gitten_core::status::Change::Deleted,
        old_path: None,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    tree.untracked.push(gitten_core::status::UntrackedEntry {
        path: "loose.txt".into(),
    });
    let (shell, repo, _handle) = tree_shell(cx, tree);
    // The keyboard is on loose.txt, which no earlier version exists for.
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("delete loose.txt? press again to confirm"),
            "{:?}",
            shell.notice
        );
    });

    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["delete loose.txt"],
        "the untracked mechanics ran, not a checkout"
    );
}

#[gpui::test]
fn moving_the_keyboard_disarms_and_a_staged_row_refuses_aloud(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);

    // Arm on the unstaged row...
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    // ...then move onto the staged twin section's file. The move itself
    // disarmed; what lands here is a refusal, not an execution.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Files { view, .. }) = shell.active() else {
            panic!("files pane lost");
        };
        view.update(cx, |f, _| {
            f.run_view("view.top", &Rc::new(Host::new())); // gone.txt, staged
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    shell.read_with(cx, |shell, _| {
        let notice = shell.notice.as_ref().map(Notice::text).unwrap_or_default();
        assert!(
            notice.contains("staged") && notice.contains("unstage"),
            "the staged row said why it refused: {notice:?}"
        );
    });
    assert!(repo.wrote().is_empty(), "a refusal queued nothing");

    // Back on the unstaged row, the dance runs from the top: ask, then act.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Files { view, .. }) = shell.active() else {
            panic!("files pane lost");
        };
        view.update(cx, |f, _| {
            f.run_view("view.bottom", &Rc::new(Host::new())); // notes.md
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("press again"));
    });
    shell.update(cx, |shell, cx| shell.run_command("files.discard", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["discard notes.md"]);
}

#[gpui::test]
fn discarding_a_hunk_asks_twice_on_the_same_spot(cx: &mut TestAppContext) {
    let (shell, repo) = diff_shell(cx, "");
    wire_runner(&shell, cx);

    shell.update(cx, |shell, cx| shell.run_command("diff.discard-hunk", cx));
    shell.read_with(cx, |shell, _| {
        let notice = shell.notice.as_ref().map(Notice::text).unwrap_or_default();
        assert!(
            notice.contains("press again") && notice.contains("hunk"),
            "{notice:?}"
        );
    });
    assert!(repo.wrote().is_empty(), "the question queued nothing");

    // Second press on the same spot spends the arm and runs.
    shell.update(cx, |shell, cx| shell.run_command("diff.discard-hunk", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote().len(), 1, "{:?}", repo.wrote());
    assert!(
        repo.wrote()[0].starts_with("discard-patch "),
        "{:?}",
        repo.wrote()
    );
}
