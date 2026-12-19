use super::*;

#[gpui::test]
fn checkout_rides_the_rails_and_every_pane_reacquires(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = branches_shell(cx);
    // The keyboard is already on feature; space's command is what a key
    // resolves to, run through named dispatch like every other verb.
    shell.update(cx, |shell, cx| shell.run_command("branches.checkout", cx));

    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["checkout feature"],
        "the write ran off-thread against the real handle"
    );
    // The chain that matters: success bumped the generation, and every
    // repository pane — the working tree included — re-acquired against
    // the new HEAD through refresh_stale, no test help.
    shell.read_with(cx, |shell, _| {
        assert!(shell.generation > Generation::default(), "no bump");
        for screen in shell.panes.iter() {
            match screen {
                Screen::Files { generation, .. }
                | Screen::Branches { generation, .. }
                | Screen::Stashes { generation, .. } => {
                    assert_eq!(generation.get(), shell.generation);
                }
                Screen::Commits { .. }
                | Screen::Diff { .. }
                | Screen::Remotes { .. }
                | Screen::Tags { .. }
                | Screen::Worktrees { .. }
                | Screen::Reflog { .. }
                | Screen::Custom(_) => {}
            }
        }
    });
}

// ------------------------------------------------------- the sync verbs

/// The tracking line the branches pane draws for main right now.
#[track_caller]
fn main_upstream_line(shell: &gpui::Entity<DevShell>, cx: &TestAppContext) -> String {
    shell.read_with(cx, |shell, cx| {
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        view.read(cx)
            .row_slice()
            .iter()
            .find_map(|r| match r {
                crate::views::branches::Row::Local(l) if l.name.as_bytes() == b"main" => {
                    Some(match &l.counts {
                        Some(counts) => [counts.ahead.as_deref(), counts.behind.as_deref()]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(" "),
                        None if l.gone => "(gone)".into(),
                        None => String::new(),
                    })
                }
                _ => None,
            })
            .unwrap_or_default()
    })
}

#[gpui::test]
fn the_sync_keys_run_through_the_pump_and_the_counts_follow(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = branches_shell(cx);

    // f first: the remote has moved on its own, and fetch is how this
    // side learns. The verb runs off-thread through the real queue...
    shell.update(cx, |shell, cx| shell.run_command("repo.fetch", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["fetch --all"]);
    assert_eq!(repo.counts(), (0, 1));
    // The clean finish stamps the bar's recency — fetch side only.
    shell.read_with(cx, |shell, _| {
        assert!(shell.last_fetch.is_some());
        assert!(shell.last_push.is_none());
    });
    // ...the finish names itself in the band...
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.notice.as_ref().map(Notice::text), Some("fetched"));
    });
    // ...and the branches panel re-acquired through the production
    // drain_jobs rails: one behind, drawn where the counts live.
    let line = main_upstream_line(&shell, cx);
    assert!(line.contains("↓1"), "{line}");

    // p closes that distance git's way — fast-forward or nothing.
    shell.update(cx, |shell, cx| shell.run_command("repo.pull", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["fetch --all", "pull"]);
    assert_eq!(repo.counts(), (0, 0));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.notice.as_ref().map(Notice::text), Some("pulled"));
    });
    let line = main_upstream_line(&shell, cx);
    assert!(!line.contains('↓'), "in sync reads as a bare name: {line}");

    // A local commit opens the other direction; P spends it. Origin
    // stands in only because the fake tracks nothing — here it tracks.
    *repo.distance.lock().unwrap() = (1, 0);
    shell.update(cx, |shell, cx| shell.run_command("repo.push", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["fetch --all", "pull", "push origin main"]
    );
    assert_eq!(repo.counts(), (0, 0));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("pushed origin main")
        );
        // ...and the push stamps its own side of the recency.
        assert!(shell.last_push.is_some());
    });
    let line = main_upstream_line(&shell, cx);
    assert!(!line.contains('↑'), "{line}");
}

#[gpui::test]
fn the_sync_keys_say_so_where_they_cannot_act(cx: &mut TestAppContext) {
    // A fixture has no repository behind any pane; every sync key says
    // so instead of pretending.
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| shell.run_command("repo.push", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("fixture"));
    });

    // Detached HEAD is a place, not a branch: nothing under HEAD to aim
    // a push at, refused before any job exists.
    let (shell, repo, _handle) = branches_shell(cx);
    repo.detach();
    shell.update(cx, |shell, cx| shell.run_command("repo.push", cx));
    assert_eq!(repo.wrote(), Vec::<String>::new());
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("detached"));
    });
}

#[gpui::test]
fn checkout_says_so_where_it_cannot_act(cx: &mut TestAppContext) {
    // Over another pane entirely.
    let (shell, repo, _handle) = branches_shell(cx);
    shell.update(cx, |shell, _| {
        shell.panes.focus(0); // the commits root
    });
    shell.update(cx, |shell, cx| shell.run_command("branches.checkout", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("not supported here"));
    });
    assert!(repo.wrote().is_empty());

    // On the detached row itself: a place, not a branch to move to.
    let (shell, repo, _handle) = branches_shell(cx);
    shell.update(cx, |shell, cx| {
        let host = config::host(cx);
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        view.update(cx, |b, _| {
            b.replace_prepared(
                crate::views::branches::prepare(
                    vec![branch_ref("main", false)],
                    Vec::new(),
                    Some(gitten_core::refs::HeadState::Detached {
                        commit: "0123456789abcdef".into(),
                    }),
                    Vec::new(),
                    &gitten_core::theme::Theme::default(),
                    "",
                ),
                &host,
            );
        });
    });
    shell.update(cx, |shell, cx| {
        // The fixture above carries one local branch, so row 1 is it;
        // back up to the detached row itself.
        let host = Rc::new(Host::new());
        let Some(Screen::Branches { view, .. }) = shell.active() else {
            panic!("branches pane lost");
        };
        view.update(cx, |b, _| {
            b.run_view("view.top", &host); // the detached row
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("branches.checkout", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("detached"));
    });
    assert!(repo.wrote().is_empty());

    // No repository behind the window at all.
    let (shell, repo, _handle) = branches_shell(cx);
    shell.update(cx, |shell, _| shell.repo = None);
    shell.update(cx, |shell, cx| shell.run_command("branches.checkout", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("fixture"));
    });
    assert!(repo.wrote().is_empty());
}

#[gpui::test]
fn new_branch_opens_a_field_and_the_accepted_name_becomes_the_job(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = branches_shell(cx);

    shell.update(cx, |shell, cx| shell.run_command("branches.new", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some(), "no field opened");
        assert!(matches!(
            shell.prompt,
            Some(super::Prompt::BranchName { .. })
        ));
    });

    // Typed as the platform would leave it, then accepted through the
    // real accept path.
    let typed = shell.read_with(cx, |shell, _| shell.input.clone().unwrap());
    typed.update(cx, |field, cx| field.replace(None, "hotfix", cx));
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["create hotfix"]);
    shell.read_with(cx, |shell, _| assert!(shell.input.is_none()));
}

#[gpui::test]
fn rename_pre_fills_the_rows_own_name_and_accepts_a_replacement(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = branches_shell(cx);
    // The keyboard sits on feature.

    shell.update(cx, |shell, cx| shell.run_command("branches.rename", cx));
    let typed = shell.read_with(cx, |shell, _app| shell.input.clone().unwrap());
    assert_eq!(
        typed.read_with(cx, |field, _| field.value().to_string()),
        "feature",
        "the field started from the row's own name"
    );

    typed.update(cx, |field, cx| field.replace(None, "f2", cx));
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["rename feature f2"],
        "the old bytes travelled with the job"
    );

    // A remote row refuses to be renamed before any field opens.
    let (shell, repo, _handle) = branches_shell(cx);
    onto(&shell, "origin/main", cx);
    shell.update(cx, |shell, cx| shell.run_command("branches.rename", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_none(), "a prompt opened over a remote");
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("local"));
    });
    assert!(repo.wrote().is_empty());

    // An empty accept is refused without submitting anything — proven by
    // the production pump running dry, not by hoping the worker waited.
    let (shell, repo, _handle) = branches_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("branches.new", cx));
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty(), "an unnamed branch was submitted");
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_ref()
            .map(Notice::text)
            .unwrap_or_default()
            .contains("name"));
    });
}

#[gpui::test]
fn a_non_utf8_rename_opens_empty_rather_than_pre_filling_mojibake(cx: &mut TestAppContext) {
    // The one way the lossy pre-fill could corrupt something: accept on
    // an untouched field would rename a legal Latin-1 branch to its own
    // U+FFFD spelling — a different refname. Empty is what honesty
    // looks like here; the bytes still ride the prompt for whoever
    // actually types a replacement.
    let calls = Arc::default();
    let repo = Arc::new(RecordingRepo::new(Arc::clone(&calls)));
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let prepared = crate::views::branches::prepare(
            vec![gitten_core::refs::Branch {
                name: gitten_core::refs::RefName::from_bytes(b"f\xe9ature"),
                ..branch_ref("unused", false)
            }],
            Vec::new(),
            None,
            Vec::new(),
            &gitten_core::theme::Theme::default(),
            "r",
        );
        let view = cx.new(|_| crate::views::branches::Branches::from_prepared(prepared));
        view.update(cx, |b, _| {
            b.run_view("view.down", &Rc::new(Host::new())); // onto f<latin1-e>ature
        });
        shell.panes.register(
            "branches",
            Screen::branches(view, Generation::default(), "branches"),
        );
        shell.repo = Some((PathBuf::from("/recorded"), handle.clone()));
        cx.set_global(config::Active(Rc::new(Host::new())));
    });

    shell.update(cx, |shell, cx| shell.run_command("branches.rename", cx));
    let typed = shell.read_with(cx, |shell, _app| shell.input.clone().unwrap());
    assert_eq!(
        typed.read_with(cx, |field, _| field.value().to_string()),
        "",
        "the mojibake was never offered as if it were the name"
    );

    // Typing a replacement still aims at the real bytes.
    typed.update(cx, |field, cx| field.replace(None, "ok", cx));
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    // RecordingRepo logs through from_utf8_lossy; the *bytes* are proven
    // at the verb layer — here the old side is what matters: it is the
    // branch that was under the keyboard.
    assert_eq!(repo.wrote(), vec!["rename f\u{FFFD}ature ok"]);
}

#[gpui::test]
fn delete_asks_once_then_acts_and_remote_rows_refuse_outright(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = branches_shell(cx);

    // First press on feature: asked, in the band, nothing queued.
    shell.update(cx, |shell, cx| shell.run_command("branches.delete", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("delete branch feature? press again to confirm"),
            "{:?}",
            shell.notice
        );
    });
    // The production pump runs dry: nothing was ever submitted, and the
    // drain through the real path is what proves it.
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // Second press on the same row spends the arm.
    shell.update(cx, |shell, cx| shell.run_command("branches.delete", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["delete feature"]);
    // A remote row refuses before arming — deliberate scope tonight:
    // a tracking ref is its remote's shadow, pruned by fetch.
    let (shell, repo, _handle) = branches_shell(cx);
    onto(&shell, "origin/main", cx);
    shell.update(cx, |shell, cx| shell.run_command("branches.delete", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_deref()
            .unwrap_or_default()
            .contains("remote"));
    });
    assert!(repo.wrote().is_empty());

    // And a cursor move between presses disarms, exactly as discard does.
    let (shell, repo, _handle) = branches_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("branches.delete", cx)); // arm feature
    onto(&shell, "main", cx); // move
    shell.update(cx, |shell, cx| shell.run_command("branches.delete", cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_ref()
                .map(Notice::text)
                .unwrap_or_default()
                .contains("main"),
            "the question moved to the new row: {:?}",
            shell.notice
        );
    });
    assert!(repo.wrote().is_empty(), "the stale arm never fired");
}
