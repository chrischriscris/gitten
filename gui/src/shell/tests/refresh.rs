use super::*;

#[gpui::test]
fn one_generation_refreshes_every_visible_repository_pane(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    let generation = Generation::default().advance();
    let calls = Arc::new(AtomicUsize::new(0));
    let path = PathBuf::from("/fake");
    let source = Source::Repo {
        path: path.clone(),
        arg: "1".into(),
    };
    shell.update(cx, |shell, cx| {
        let root = cx.new(|_| Commits::new(Vec::new(), Rc::new(Host::new())));
        shell.panes = app_panes::Panes::new(
            "commits",
            Screen::commits(root, source.clone(), Generation::default(), "stale root"),
        );
        let second = cx.new(|_| Commits::new(Vec::new(), Rc::new(Host::new())));
        shell.panes.register(
            "second",
            Screen::commits(second, source.clone(), Generation::default(), "stale"),
        );
        shell.repo = Some((
            path,
            Arc::new(RefreshRepo {
                calls: calls.clone(),
            }),
        ));
        shell.generation = generation;
        shell.running = Some(("running next write".into(), Instant::now()));
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.refresh_stale(cx);
    });
    assert_eq!(
        calls.load(Ordering::Relaxed),
        0,
        "repository refresh blocked the GPUI update"
    );
    cx.run_until_parked();

    shell.read_with(cx, |shell, cx| {
        for pane in shell.panes.iter() {
            let Screen::Commits {
                view,
                generation: pane_generation,
                ..
            } = pane
            else {
                panic!("test registered only commit panes");
            };
            assert_eq!(view.read(cx).total(), 1);
            assert_eq!(pane_generation.get(), generation);
        }
        assert!(shell.error.is_none());
        assert_eq!(shell.refresh_pending, 0);
        assert_eq!(
            shell.running.as_ref().map(|(label, _)| label.as_str()),
            Some("running next write")
        );
    });
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

/// The watcher's half of auto-refresh: a settled stamp raises the same
/// wave a finished write does, and the three silences — a burst still
/// landing, a write already re-reading, the rate floor — each hold it
/// off without losing it.
#[gpui::test]
fn a_repository_event_raises_one_wave_and_the_silences_hold(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    let calls = Arc::new(AtomicUsize::new(0));
    let path = PathBuf::from("/fake");
    shell.update(cx, |shell, cx| {
        let root = cx.new(|_| Commits::new(Vec::new(), Rc::new(Host::new())));
        shell.panes = app_panes::Panes::new(
            "commits",
            Screen::commits(
                root,
                Source::Repo {
                    path: path.clone(),
                    arg: "1".into(),
                },
                Generation::default(),
                "stale",
            ),
        );
        shell.repo = Some((
            path.clone(),
            Arc::new(RefreshRepo {
                calls: calls.clone(),
            }),
        ));
        cx.set_global(config::Active(Rc::new(Host::new())));
        // `/fake` cannot be watched — recording the path keeps the tick
        // from asking notify again on every call.
        shell.repo_watch_path = Some(path);
        shell.repo_wave_at = Instant::now() - Duration::from_secs(10);

        // A stamp newer than the debounce window is a burst in flight.
        shell.repo_changed.store(epoch_ms(), Ordering::Relaxed);
        shell.note_repo_event(cx);
        assert_eq!(shell.refresh_pending, 0, "a fresh stamp fired the wave");

        // A settled stamp during our own write is still owed, not spent.
        shell
            .repo_changed
            .store(epoch_ms() - 1_000, Ordering::Relaxed);
        shell.running = Some(("write".into(), Instant::now()));
        shell.note_repo_event(cx);
        assert_eq!(shell.refresh_pending, 0, "a running write fired the wave");
        shell.running = None;

        // Settled and unsuppressed: the wave leaves.
        shell.note_repo_event(cx);
        assert_eq!(shell.refresh_pending, 1, "the settled stamp held its wave");

        // The same stamp is consumed — a second tick raises nothing.
        shell.note_repo_event(cx);
        assert_eq!(shell.refresh_pending, 1, "a consumed stamp fired again");

        // And a change dated after the wave began stays owed — stamping
        // it here, before the wave is parked home.
        shell
            .repo_changed
            .fetch_max(shell.refresh_since + 1, Ordering::Relaxed);
    });
    cx.run_until_parked();
    assert_eq!(calls.load(Ordering::Relaxed), 1, "one stamp, one load");
    // Past the debounce, which reads that fresh stamp as a burst still
    // landing.
    std::thread::sleep(Duration::from_millis(260));

    shell.update(cx, |shell, cx| {
        assert_eq!(shell.refresh_pending, 0);
        // The in-wave stamp was not covered by the wave that landed over
        // it — floor willing, the next tick pays it. The wave carries
        // two loads now: wave one's landing aimed the main diff at a
        // repository source, so it rides every wave after.
        shell.repo_wave_at = Instant::now() - Duration::from_secs(10);
        shell.note_repo_event(cx);
        assert!(
            shell.refresh_pending >= 1,
            "an event inside a wave was lost with it"
        );
        // A write's own echo: the index rename it made before this wave
        // began, heard only now that the wave is running.
        shell
            .repo_changed
            .fetch_max(shell.refresh_since, Ordering::Relaxed);
    });
    cx.run_until_parked();
    assert_eq!(
        calls.load(Ordering::Relaxed),
        2,
        "the owed stamp got its wave"
    );
    std::thread::sleep(Duration::from_millis(260));

    shell.update(cx, |shell, cx| {
        // And that wave covered both the stamp that raised it and the
        // echo heard while it ran: floor and debounce out of the way, a
        // quiet tick still raises nothing.
        shell.repo_wave_at = Instant::now() - Duration::from_secs(10);
        shell.note_repo_event(cx);
        assert_eq!(shell.refresh_pending, 0, "a covered stamp fired again");
    });
    assert_eq!(calls.load(Ordering::Relaxed), 2);
}

/// A write queued mid-command stands the preview's aim aside for the
/// generation it was sent against — the selection names the side the
/// write is emptying, and aiming there can only refuse over a file that
/// staged cleanly. The record is scoped to that generation precisely so
/// a write queued outside a dispatch — the input field's accept has no
/// command tail to spend it — cannot veto the wave it was waiting for.
#[gpui::test]
fn a_queued_write_stands_the_preview_aside_for_its_own_wave(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    // The cursor starts on the last row: notes.md, under *unstaged*.
    shell.update(cx, |shell, cx| shell.run_command("files.stage", cx));
    shell.read_with(cx, |shell, _| {
        // The command's tail spent the record: the preview key was
        // claimed under the pre-write generation with no load scheduled.
        assert_eq!(shell.queued_write, None);
        assert_eq!(shell.workspace.request, 0);
        assert_eq!(
            shell.workspace.last,
            Some((crate::views::files::Section::Unstaged, "notes.md".into(), 0))
        );
    });

    // The write's own wave lands under a newer generation and aims.
    pump_write(&shell, cx);
    shell.read_with(cx, |shell, _| {
        assert_eq!(repo.wrote(), vec!["stage notes.md"]);
        assert!(
            shell.workspace.request > 0,
            "the wave never re-aimed the preview"
        );
    });

    // A record left over an older generation must not veto the aim —
    // it reads as spent, not as standing.
    let before = shell.read_with(cx, |s, _| s.workspace.request);
    shell.update(cx, |shell, cx| {
        shell.queued_write = Some(0);
        shell.workspace.last = None;
        shell.sync_workspace_preview(cx);
    });
    shell.read_with(cx, |shell, _| {
        assert!(
            shell.workspace.request > before,
            "a stale record vetoed the preview's aim"
        );
    });
}

#[gpui::test]
fn a_failed_write_lands_on_the_error_band_and_still_reacquires(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = files_shell(cx);
    let submit = wire_runner(&shell, cx);
    assert!(submit.submit(Box::new(Fails)).is_ok());

    // The production pump, not a test-local read of the queue — through
    // the failure *and* the re-acquire wave it schedules, which is the
    // point: a refused write may have left work behind.
    pump_until(&shell, cx, |shell| shell.error.is_some());
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.error.as_deref(),
            // The summary, not the record: git's argv is stripped, git's
            // words are not.
            Some("hook declined"),
            "the repository's own words reached the band"
        );
        assert!(shell.running.is_none(), "the job still reads as running");
        assert!(
            shell.generation > Generation::default(),
            "a refusal left the panes believing they are current"
        );
        assert_eq!(shell.refresh_pending, 0, "the wave never came home");
    });
}

#[gpui::test]
fn a_successful_job_bumps_the_generation_and_reacquires_through_the_pump(cx: &mut TestAppContext) {
    let (shell, repo, handle) = files_shell(cx);
    let submit = wire_runner(&shell, cx);
    assert!(submit
        .submit(Box::new(gitten_app::verbs::Write::stage(
            &handle,
            b"notes.md".to_vec()
        )))
        .is_ok());

    let before = shell.read_with(cx, |shell, _| shell.generation);
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["stage notes.md"],
        "the write ran off-thread against the real handle"
    );
    shell.read_with(cx, |shell, _cx| {
        assert!(shell.generation > before, "the bump never happened");
        assert!(shell.error.is_none());
        // Re-acquisition applied: every pane's generation caught up with
        // the shell's, through refresh_stale and no test help.
        for screen in shell.panes.iter() {
            match screen {
                Screen::Files { generation, .. } => {
                    assert_eq!(generation.get(), shell.generation);
                }
                // A branches pane carries no source of its own — it is
                // always about this window's repository, like files.
                Screen::Branches { generation, .. } => {
                    assert_eq!(generation.get(), shell.generation);
                }
                Screen::Commits { source, .. } => {
                    assert!(matches!(source, Source::Fixtures), "a fixture stays put")
                }
                other => panic!(
                    "unexpected pane kind: {}",
                    match other {
                        Screen::Custom(_) => "custom",
                        Screen::Diff { .. } => "diff",
                        Screen::Stashes { .. } => "stashes",
                        Screen::Remotes { .. } => "remotes",
                        Screen::Tags { .. } => "tags",
                        Screen::Worktrees { .. } => "worktrees",
                        Screen::Reflog { .. } => "reflog",
                        Screen::Commits { .. } | Screen::Files { .. } | Screen::Branches { .. } =>
                            unreachable!(),
                    }
                ),
            }
        }
    });
}

#[gpui::test]
fn an_extension_pane_stages_through_the_same_writes_a_builtin_gets(cx: &mut TestAppContext) {
    // Rule 1, exercised rather than asserted: a pane that shipped with no
    // verb of its own runs a stage-equivalent from inside its `run`, off
    // the rails dispatch hands it, and the result is indistinguishable —
    // queued, run, generation bumped, pane re-acquired.
    let (shell, repo, _handle) = files_shell(cx);
    let ran = Rc::new(Cell::new(false));
    let refreshed = Rc::new(Cell::new(Generation::default()));
    shell.update(cx, |shell, cx| {
        shell.register_pane(
            "extension",
            ExtensionPane {
                ran: ran.clone(),
                generation: refreshed.clone(),
            },
            cx,
        );
    });

    shell.update(cx, |shell, cx| shell.run_command("extension.stage", cx));
    assert!(ran.get(), "the extension could not reach the rails");
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["stage notes.md"]);
    shell.read_with(cx, |shell, _| {
        assert!(shell.generation.get() > 0);
    });
    // And the write's generation reached the extension pane's own refresh,
    // exactly as it reached every built-in pane's.
    let target = shell.read_with(cx, |shell, _| shell.generation);
    assert_eq!(refreshed.get(), target);
}

#[gpui::test]
fn a_refresh_reanchors_the_keyboard_on_its_branch(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = branches_shell(cx);
    onto(&shell, "feature", cx);

    // A refresh that adds a branch above shifts every row; the keyboard
    // follows its branch, not its index.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        view.update(cx, |b, cx| {
            let prepared = crate::views::branches::prepare(
                vec![
                    branch_ref("aaa", false),
                    branch_ref("feature", false),
                    branch_ref("main", true),
                ],
                Vec::new(),
                Some(gitten_core::refs::HeadState::Branch {
                    name: gitten_core::refs::RefName::from("main"),
                    commit: None,
                }),
                Vec::new(),
                &gitten_core::theme::Theme::default(),
                "",
            );
            b.replace_prepared(prepared, &config::host(cx));
        });
    });

    shell.read_with(cx, |shell, cx| {
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        match view.read(cx).current() {
            Some(crate::views::branches::Target::Local(name)) => {
                assert_eq!(name.as_bytes(), b"feature", "the anchor held");
            }
            other => panic!("still on a branch, got {other:?}"),
        }
    });

    // And a refresh whose branch vanished clamps instead of lying.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        view.update(cx, |b, cx| {
            b.replace_prepared(
                crate::views::branches::prepare(
                    vec![branch_ref("main", true)],
                    Vec::new(),
                    None,
                    Vec::new(),
                    &gitten_core::theme::Theme::default(),
                    "",
                ),
                &config::host(cx),
            );
        });
    });
    shell.read_with(cx, |shell, cx| {
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        assert!(view.read(cx).current().is_some(), "clamped onto a row");
    });
}
