use super::*;

// ------------------------------------------------- the history verbs

#[gpui::test]
fn soft_and_mixed_resets_ask_twice_too(cx: &mut TestAppContext) {
    // A reset that silently shortened the commit list read as data loss
    // to the one person whose opinion of this UI counts, so every strength
    // asks the same question hard does: arm, say it in the band, spend.
    let (shell, repo) = history_shell(cx);
    let target = "0".repeat(40);

    // The question is the asking: `g` opens it — nothing written, the
    // band says what is being asked — and `s` is the answer, soft.
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-menu", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert!(
            repo.wrote().is_empty(),
            "opening the question wrote nothing"
        );
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("reset to abc000? Commands"),
            "the question went unsaid: {:?}",
            shell.notice
        );
    });
    // After the menu, a strength asks its own question before acting, and
    // the second press on that strength is the yes.
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-soft", cx));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty(), "the first soft press ran");
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("reset --soft to abc000? press again to confirm"),
            "the strength question went unsaid: {:?}",
            shell.notice
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-soft", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec![format!("reset --soft {target}")]);

    // The answer spent the question, so a strength outside a
    // standing question reaches nothing — the menu must open again first.
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-mixed", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert_eq!(repo.wrote().len(), 1, "no strength fires without its menu");
        // And the orphaned answer does not execute and does not ask:
        // the asking is the menu's, and an answer that opened a question
        // by itself would be two presses deciding a hard reset.
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("no reset is being asked"),
            "the orphaned strength went unsaid: {:?}",
            shell.notice
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-menu", cx));
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-mixed", cx));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().len() == 1, "the first mixed press ran");
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("reset --mixed to abc000? press again to confirm"),
            "the mixed question went unsaid: {:?}",
            shell.notice
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-mixed", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec![
            format!("reset --soft {target}"),
            format!("reset --mixed {target}")
        ],
        "the second command of each strength is the yes"
    );
}

#[gpui::test]
fn a_soft_arm_does_not_answer_a_hard_reset(cx: &mut TestAppContext) {
    // The arm is keyed by the verb as well as the commit: asking soft and
    // then pressing hard asks hard's own question instead of firing.
    let (shell, repo) = history_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-menu", cx));
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-soft", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("reset --soft to abc000? press again to confirm"));
    });
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-hard", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert!(
            repo.wrote().is_empty(),
            "hard spent the soft arm: {:?}",
            repo.wrote()
        );
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("reset --hard to abc000? press again to confirm"),
            "hard did not ask its own question: {:?}",
            shell.notice
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-hard", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec![format!("reset --hard {}", "0".repeat(40))]
    );
}

#[gpui::test]
fn a_hard_reset_asks_twice_then_rides_the_pump(cx: &mut TestAppContext) {
    let (shell, repo) = history_shell(cx);
    let view = match shell.read_with(cx, |shell, _| shell.active().cloned()) {
        Some(Screen::Commits { view, .. }) => view,
        _ => panic!("no commits pane"),
    };

    // `g` opens the question; nothing has run and the band asks, naming
    // the three answers — `h` among them, captured only while the
    // question stands.
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-menu", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty(), "nothing was reset yet");
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("reset to abc000? Commands: soft · mixed · hard"),
            "the question went unsaid: {:?}",
            shell.notice
        );
    });
    view.read_with(cx, |v, _| {
        assert_eq!(v.armed_sha(), Some("0".repeat(40)));
    });

    // The answering command asks its own question: the menu asked what
    // strength, not yet this verb on this commit; the second hard press
    // is the yes that rides the pump.
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-hard", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty(), "one hard press reset already");
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("reset --hard to abc000? press again to confirm"),
            "the hard question went unsaid: {:?}",
            shell.notice
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-hard", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec![format!("reset --hard {}", "0".repeat(40))]
    );
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));
}

#[gpui::test]
fn a_cursor_move_disarms_a_hard_reset_before_any_yes_can_land(cx: &mut TestAppContext) {
    let (shell, repo) = history_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-menu", cx));
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-hard", cx));
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-hard", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec![format!("reset --hard {}", "0".repeat(40))]
    );

    // The keyboard moves off the answered row — without a command in
    // between, exactly as a wheel does it. The question dies with the
    // cursor; the mode stack has not heard yet.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Commits { view, .. }) = shell.active() else {
            panic!("no commits pane");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |v, _| v.run_view("view.down", &host));
    });
    // The stale mode still resolves `h` — and it may not fire and may
    // not ask: the question it answered is gone, and the asking is g's.
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-hard", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            repo.wrote().len(),
            1,
            "a stale yes reached a different commit: {:?}",
            repo.wrote()
        );
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("no reset is being asked"),
            "{:?}",
            shell.notice
        );
    });
}

// ---------------------------------------------- the rebase rewrites

/// Five straight-line commits, newest first, with shas readable in
/// assertions: `"00…"·40` at HEAD down to `"44…"·40` at the root, each
/// commit's parent exactly the next one's sha — the straight line
/// [`gitten_core::rebase::compose`] demands.
fn linear_chain() -> Vec<Commit> {
    let sha = |k: u8| format!("{:02x}", k).repeat(20);
    (0..5u8)
        .map(|k| Commit {
            sha: sha(k),
            short: format!("abc0{k}"),
            parents: match k {
                4 => Vec::new(),
                _ => vec![sha(k + 1)],
            }
            .into_boxed_slice(),
            author: "".into(),
            timestamp: 0,
            subject: format!("s{k}"),
        })
        .collect()
}

/// A commits pane over a repository whose `log` answers with that same
/// straight line — the pair the rewrite verbs compose from.
fn rebase_shell(cx: &mut TestAppContext) -> (gpui::Entity<DevShell>, Arc<RecordingRepo>) {
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    repo.serve_log(linear_chain());
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let view = cx.new(|_| Commits::new(linear_chain(), Rc::new(Host::new())));
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.panes.register(
            "commits",
            Screen::commits(view, Source::Fixtures, Generation::default(), "~/src"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle));
    });
    (shell, repo)
}

#[gpui::test]
fn squash_up_asks_twice_then_rides_the_pump_with_a_whole_plan(cx: &mut TestAppContext) {
    let (shell, repo) = rebase_shell(cx);

    // First press on HEAD: asked, not acted.
    shell.update(cx, |shell, cx| shell.run_command("commits.squash-up", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty());
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("squash abc00 into its parent?"),
            "{:?}",
            shell.notice
        );
    });

    // Second press composes the plan and queues the job through the
    // production dispatch: folding HEAD into its parent replays the
    // parent first (a plan may not open with a squash) and sits on the
    // grandparent's sha.
    shell.update(cx, |shell, cx| shell.run_command("commits.squash-up", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec![format!(
            "rebase onto {} with plan pick {}\nsquash {}\n",
            "02".repeat(20),
            "01".repeat(20),
            "00".repeat(20)
        )]
    );
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));
}

#[gpui::test]
fn drop_composes_a_plan_that_omits_only_the_selected_commit(cx: &mut TestAppContext) {
    let (shell, repo) = rebase_shell(cx);

    // The keyboard moves to the second-newest commit…
    shell.update(cx, |shell, cx| {
        let Some(Screen::Commits { view, .. }) = shell.active() else {
            panic!("no commits pane");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |v, _| v.run_view("view.down", &host));
    });

    // …and two presses drop exactly it: the plan sits on its parent,
    // replays everything newer, and carries no line for the dropped
    // commit itself.
    for _ in 0..2 {
        shell.update(cx, |shell, cx| shell.run_command("commits.drop-commit", cx));
    }
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec![format!(
            "rebase onto {} with plan pick {}\n",
            "02".repeat(20),
            "00".repeat(20)
        )]
    );
}

#[gpui::test]
fn a_merge_under_the_keyboard_refuses_in_words_and_queues_nothing(cx: &mut TestAppContext) {
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let mut merged = linear_chain();
    merged[1] = Commit {
        parents: vec!["03".repeat(20), "ee".repeat(20)].into_boxed_slice(),
        ..merged[1].clone()
    };
    repo.serve_log(merged.clone());
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let view = cx.new(|_| Commits::new(merged, Rc::new(Host::new())));
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.panes.register(
            "commits",
            Screen::commits(view, Source::Fixtures, Generation::default(), "~/src"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle));
    });

    // The keyboard moves onto the merge itself, then arm, spend, refuse:
    // the merge would be flattened, said in words, with no job queued
    // behind the sentence.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Commits { view, .. }) = shell.active() else {
            panic!("no commits pane");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |v, _| v.run_view("view.down", &host));
    });
    for _ in 0..2 {
        shell.update(cx, |shell, cx| shell.run_command("commits.drop-commit", cx));
    }
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty(), "{:?}", repo.wrote());
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("flatten"),
            "{:?}",
            shell.notice
        );
    });
}

/// A branches pane with `main` under HEAD and `other` beside it — the
/// aim `commits.rebase-onto` takes from the pane the keyboard is over.
fn rebase_branches_shell(cx: &mut TestAppContext) -> (gpui::Entity<DevShell>, Arc<RecordingRepo>) {
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let prepared = crate::views::branches::prepare(
            vec![branch_ref("main", true), branch_ref("other", false)],
            Vec::new(),
            None,
            Vec::new(),
            &gitten_core::theme::Theme::default(),
            "test",
        );
        let label = prepared.label.clone();
        let view = cx.new(|_| crate::views::branches::Branches::from_prepared(prepared));
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.panes.register(
            "branches",
            Screen::branches(view, Generation::default(), label),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle));
    });
    (shell, repo)
}

#[gpui::test]
fn rebase_onto_asks_twice_then_moves_this_branch_onto_the_selection(cx: &mut TestAppContext) {
    let (shell, repo) = rebase_branches_shell(cx);

    // The keyboard walks past the heading and past main (HEAD's own
    // row) onto `other`.
    shell.update(cx, |shell, cx| {
        let host = Rc::new(Host::new());
        for _ in 0..5 {
            let under = match shell.active() {
                Some(Screen::Branches { view, .. }) => view.read(cx).cursor_text(),
                _ => panic!("no branches pane"),
            };
            if under == "other" {
                break;
            }
            shell.active().unwrap().run("view.down", &host, None, cx);
        }
        assert_eq!(
            match shell.active() {
                Some(Screen::Branches { view, .. }) => view.read(cx).cursor_text(),
                _ => unreachable!(),
            },
            "other",
            "the keyboard never reached the branch"
        );
    });

    shell.update(cx, |shell, cx| shell.run_command("commits.rebase-onto", cx));
    std::thread::sleep(Duration::from_millis(50));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty());
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("rebase this branch onto other?"),
            "{:?}",
            shell.notice
        );
    });

    shell.update(cx, |shell, cx| shell.run_command("commits.rebase-onto", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["rebase onto other"]);
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));
}

#[gpui::test]
fn abort_and_continue_reach_the_queue_by_their_own_names(cx: &mut TestAppContext) {
    // The way out of a stranded rebase is two named commands, reachable
    // whatever pane holds the keyboard — repository-level verbs, like
    // push and pull. No selection read, no confirmation dance: both
    // only mean something while git holds a state, and git's own answer
    // says so when there is none.
    let (shell, repo) = history_shell(cx);
    repo.set_operation(Some(gitten_core::operation::Operation {
        kind: gitten_core::operation::Kind::Rebase,
        conflicts: 0,
    }));
    shell.update(cx, |shell, _| shell.sync_operation());

    shell.update(cx, |shell, cx| shell.run_command("rebase.abort", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["rebase abort"]);
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));

    shell.update(cx, |shell, cx| shell.run_command("rebase.continue", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["rebase abort", "rebase continue"]);
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 1));
}

#[gpui::test]
fn revert_lands_the_inverse_through_the_pump_without_asking(cx: &mut TestAppContext) {
    let (shell, repo) = history_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("commits.revert", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec![format!("revert {}", "0".repeat(40))]);
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));
}

#[gpui::test]
fn cherry_pick_rides_the_pump_and_refuses_a_detached_head(cx: &mut TestAppContext) {
    // Same terms as revert: nothing existing moves, so no confirmation
    // dance — the keypress is the job, through production dispatch.
    let (shell, repo) = history_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("commits.cherry-pick", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec![format!("cherry-pick {}", "0".repeat(40))]
    );
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("picked"));
    });

    // Detached HEAD refuses before anything is queued: a pick lands on
    // *the current branch*, and detached means there is none.
    repo.detach();
    shell.update(cx, |shell, cx| shell.run_command("commits.cherry-pick", cx));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(repo.wrote().len(), 1, "nothing was queued");
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("detached"),
            "the refusal went unsaid: {:?}",
            shell.notice
        );
    });
}

#[gpui::test]
fn a_new_tag_opens_the_field_and_the_accepted_text_becomes_the_job(cx: &mut TestAppContext) {
    let (shell, repo) = history_shell(cx);

    shell.update(cx, |shell, cx| shell.run_command("commits.new-tag", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some(), "no field opened");
        assert!(matches!(shell.prompt, Some(super::Prompt::TagName { .. })));
    });

    // Typed text, as the platform would have left it; the real accept
    // path carries it into the job aimed at the row captured at open.
    shell.update(cx, |shell, cx| {
        let field = cx.new(|cx| input::Input::new("new tag", "tag name", "v1", cx));
        shell.open_input(field, cx);
        shell.prompt = Some(super::Prompt::TagName {
            target: "commits".into(),
            at: "0".repeat(40),
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec![format!("tag v1 at {}", "0".repeat(40))]);
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));

    // An empty accept refuses beside the field and queues nothing.
    shell.update(cx, |shell, cx| shell.run_command("commits.new-tag", cx));
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_none());
        assert!(
            shell
                .notice
                .as_ref()
                .map(Notice::text)
                .unwrap_or_default()
                .contains("name"),
            "the refusal went unsaid: {:?}",
            shell.notice
        );
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(repo.wrote().len(), 1, "the empty accept queued nothing");

    // Padding around the name is field noise, not part of it: what is
    // queued is the trimmed name.
    shell.update(cx, |shell, cx| {
        let field = cx.new(|cx| input::Input::new("new tag", "tag name", " v2 ", cx));
        shell.open_input(field, cx);
        shell.prompt = Some(super::Prompt::TagName {
            target: "commits".into(),
            at: "0".repeat(40),
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    let expected = format!("tag v2 at {}", "0".repeat(40));
    assert_eq!(
        repo.wrote().last().map(String::as_str),
        Some(expected.as_str()),
        "the padding never reached git"
    );
}

#[gpui::test]
fn a_conflicted_revert_says_what_git_said_and_shows_what_it_left(cx: &mut TestAppContext) {
    // Both panes over one repository: the commits pane to aim revert
    // from — registered last, so it holds the keyboard — and the status
    // pane that has to show what the refusal left behind.
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    repo.arm_conflict();
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    let files = shell.update(cx, |shell, cx| {
        cx.set_global(config::Active(Rc::new(Host::new())));
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &Status::default(),
                "r",
                Default::default(),
            ))
        });
        shell.panes.register(
            "files",
            Screen::files(files.clone(), Generation::default(), "files"),
        );
        let commits = cx.new(|_| Commits::new(search_history(), Rc::new(Host::new())));
        shell.panes.register(
            "commits",
            Screen::commits(commits, Source::Fixtures, Generation::default(), "~/src"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle));
        files
    });

    shell.update(cx, |shell, cx| shell.run_command("commits.revert", cx));
    pump_until(&shell, cx, |shell| shell.error.is_some());
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("could not revert"),
            "git's own words reached the band: {:?}",
            shell.error
        );
    });
    files.read_with(cx, |f, _| {
        assert_eq!(
            f.paths_in(crate::views::files::Section::Conflicts),
            vec![gitten_core::status::PathBytes::from("poem.txt")],
            "the unmerged path the revert left is on screen"
        );
    });
}

#[gpui::test]
fn a_conflicted_cherry_pick_says_what_git_said_and_shows_what_it_left(cx: &mut TestAppContext) {
    // The same shape as the conflicted revert: the pick refuses with
    // git's own words in the band, and the files pane re-acquires
    // through the drain_jobs failure arm — a refusal is not proof the
    // repository stood still, and an unmerged path nobody can see is a
    // question nobody can answer.
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    repo.arm_conflict();
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    let files = shell.update(cx, |shell, cx| {
        cx.set_global(config::Active(Rc::new(Host::new())));
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &Status::default(),
                "r",
                Default::default(),
            ))
        });
        shell.panes.register(
            "files",
            Screen::files(files.clone(), Generation::default(), "files"),
        );
        let commits = cx.new(|_| Commits::new(search_history(), Rc::new(Host::new())));
        shell.panes.register(
            "commits",
            Screen::commits(commits, Source::Fixtures, Generation::default(), "~/src"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle));
        files
    });

    shell.update(cx, |shell, cx| shell.run_command("commits.cherry-pick", cx));
    pump_until(&shell, cx, |shell| shell.error.is_some());
    cx.run_until_parked();

    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("could not apply"),
            "git's own words reached the band: {:?}",
            shell.error
        );
    });
    files.read_with(cx, |f, _| {
        assert_eq!(
            f.paths_in(crate::views::files::Section::Conflicts),
            vec![gitten_core::status::PathBytes::from("poem.txt")],
            "the unmerged path the pick left is on screen"
        );
    });
}

#[gpui::test]
fn a_stranded_pick_is_walked_out_by_its_own_commands_not_rebases(cx: &mut TestAppContext) {
    // A conflicted pick leaves git holding the question under
    // CHERRY_PICK_HEAD. Rebase's abort/continue answer that state with
    // git's "no rebase in progress" — true and useless — so the way out
    // is the pair beside the pick key, dispatching to the pick's own
    // verbs.
    let (shell, repo) = history_shell(cx);

    // Abort: the refused pick's question, put back where it started.
    repo.arm_conflict();
    shell.update(cx, |shell, cx| shell.run_command("commits.cherry-pick", cx));
    pump_until(&shell, cx, |shell| shell.error.is_some());
    assert_eq!(
        repo.wrote(),
        vec![format!("cherry-pick {}", "0".repeat(40))]
    );
    let generation = shell.read_with(cx, |shell, _| shell.generation.get());
    repo.set_operation(Some(gitten_core::operation::Operation {
        kind: gitten_core::operation::Kind::CherryPick,
        conflicts: 1,
    }));
    shell.update(cx, |shell, _| shell.sync_operation());
    shell.update(cx, |shell, cx| {
        shell.run_command("commits.cherry-pick-abort", cx)
    });
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote().last().map(String::as_str),
        Some("cherry-pick abort"),
        "the pick's own abort ran"
    );
    shell.read_with(cx, |shell, _| {
        assert!(shell.generation.get() > generation);
    });

    // Continue: the conflict resolved by hand, the pick lands as its
    // own commit — the verb runs, the band re-acquires.
    repo.clear_conflict();
    let generation = shell.read_with(cx, |shell, _| shell.generation.get());
    shell.update(cx, |shell, cx| {
        shell.run_command("commits.cherry-pick-continue", cx)
    });
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote().last().map(String::as_str),
        Some("cherry-pick continue")
    );
    shell.read_with(cx, |shell, _| {
        assert!(shell.generation.get() > generation);
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("continued"),
            "the finish said so: {:?}",
            shell.notice
        );
    });
}

#[gpui::test]
fn the_history_verbs_say_so_outside_the_commits_pane(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = files_shell(cx);
    for command in [
        "commits.reset-soft",
        "commits.reset-hard",
        "commits.revert",
        "commits.cherry-pick",
        "commits.new-tag",
    ] {
        shell.update(cx, |shell, cx| shell.run_command(command, cx));
    }
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("not supported here"));
    });
}

#[gpui::test]
fn amend_opens_the_field_and_the_accepted_text_becomes_the_job(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);

    shell.update(cx, |shell, cx| shell.run_command("files.amend", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some(), "no field opened");
    });

    // Typed text, as the platform would have left it; the real accept
    // path carries it into the job.
    shell.update(cx, |shell, cx| {
        let field = cx.new(|cx| input::Input::new("amend", "amend message", "rewritten", cx));
        shell.open_input(field, cx);
        shell.prompt = Some(super::Prompt::AmendMessage);
    });
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["amend rewritten"]);
}

#[gpui::test]
fn an_empty_amend_refuses_at_accept_without_submitting_anything(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("files.amend", cx));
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
    std::thread::sleep(Duration::from_millis(100));
    assert!(repo.wrote().is_empty());
}

#[gpui::test]
fn a_standing_rebase_refuses_history_verbs_with_the_shared_sentence(cx: &mut TestAppContext) {
    let (shell, repo) = history_shell(cx);
    repo.set_operation(Some(gitten_core::operation::Operation {
        kind: gitten_core::operation::Kind::Rebase,
        conflicts: 0,
    }));
    shell.update(cx, |shell, _| shell.sync_operation());
    shell.update(cx, |shell, cx| shell.run_command("commits.reset-menu", cx));

    for command in [
        "commits.reset-soft",
        "commits.reset-mixed",
        "commits.reset-hard",
        "commits.revert",
        "commits.cherry-pick",
    ] {
        shell.update(cx, |shell, cx| shell.run_command(command, cx));
        shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.notice.as_ref().map(Notice::text),
                Some(
                    format!(
                        "{command} waits for the standing rebase — abort it or finish it first"
                    )
                    .as_str()
                ),
                "{command} did not wait for the rebase"
            );
        });
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(repo.wrote().is_empty(), "{:?}", repo.wrote());
}
