use super::*;

fn remote(name: &str, urls: &[&str]) -> gitten_core::refs::Remote {
    gitten_core::refs::Remote {
        name: gitten_core::refs::RefName::from(name),
        urls: urls.iter().map(|u| u.to_string()).collect(),
    }
}

fn tag(name: &str, commit: &str, annotated: bool, subject: Option<&str>) -> gitten_core::refs::Tag {
    gitten_core::refs::Tag {
        name: gitten_core::refs::RefName::from(name),
        commit: commit.into(),
        annotated,
        subject: subject.map(str::to_string),
    }
}

fn worktree(
    path: &str,
    branch: Option<&str>,
    lock: Option<&str>,
    prunable: Option<&str>,
) -> gitten_core::worktrees::Worktree {
    gitten_core::worktrees::Worktree {
        path: path.as_bytes().to_vec(),
        head: "abcdef0123456789".into(),
        branch: branch.map(|b| b.as_bytes().to_vec()),
        bare: false,
        lock: lock.map(str::to_string),
        prunable: prunable.map(str::to_string),
    }
}

fn reflog(commit: &str, selector: &str, message: &str) -> gitten_core::refs::ReflogEntry {
    gitten_core::refs::ReflogEntry {
        commit: commit.into(),
        selector: selector.into(),
        message: message.into(),
        time: None,
    }
}

fn seeded_repo() -> Arc<RecordingRepo> {
    let calls: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let repo = Arc::new(RecordingRepo::new(calls));
    *repo.remotes_fixture.lock().unwrap() = vec![
        remote("origin", &["https://example.invalid/x"]),
        remote("fork", &["git@example.invalid:fork.git"]),
    ];
    *repo.tags.lock().unwrap() = vec![
        tag("v2.0", "aaa111bbb2223334", true, Some("release two")),
        tag("v1", "ccc333ddd4445556", false, None),
    ];
    *repo.worktrees.lock().unwrap() = vec![
        worktree("/recorded", Some("main"), None, None),
        worktree("/recorded/feature", Some("feature"), None, None),
        worktree("/recorded/held", None, Some("held"), None),
    ];
    *repo.reflog.lock().unwrap() = vec![
        reflog("bbb222", "HEAD@{0}", "commit: third"),
        reflog(
            "aaa111",
            "HEAD@{1}",
            "checkout: moving from main to feature",
        ),
    ];
    *repo.head.lock().unwrap() = gitten_core::refs::HeadState::Branch {
        name: gitten_core::refs::RefName::from("main"),
        commit: Some("abc1234def".into()),
    };
    repo
}

/// The four ref panes registered over a seeded fake repository. The
/// keyboard starts on the commits root; each test focuses the pane it is
/// about through the same named command a person's palette entry runs.
fn refs_shell(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<DevShell>,
    Arc<RecordingRepo>,
    gitten_git::Handle,
) {
    let repo = seeded_repo();
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let host = Rc::new(Host::new());
        let remotes = cx.new(|_| {
            crate::views::remotes::Remotes::new(repo.remotes_fixture.lock().unwrap().clone())
        });
        let tags = cx.new(|_| crate::views::tags::Tags::new(repo.tags.lock().unwrap().clone()));
        let worktrees = cx.new(|_| {
            crate::views::worktrees::Worktrees::new(
                repo.worktrees.lock().unwrap().clone(),
                b"/recorded",
            )
        });
        let reflog =
            cx.new(|_| crate::views::reflog::Reflog::new(repo.reflog.lock().unwrap().clone()));
        shell.panes.register(
            "remotes",
            Screen::remotes(
                remotes,
                Generation::default(),
                crate::views::remotes::label("recorded", 2),
            ),
        );
        shell.panes.register(
            "tags",
            Screen::tags(
                tags,
                Generation::default(),
                crate::views::tags::label("recorded", 2),
            ),
        );
        shell.panes.register(
            "worktrees",
            Screen::worktrees(
                worktrees,
                Generation::default(),
                crate::views::worktrees::label("recorded", 3),
            ),
        );
        shell.panes.register(
            "reflog",
            Screen::reflog(
                reflog,
                Generation::default(),
                crate::views::reflog::label("recorded", 2),
            ),
        );
        shell.panes.focus(0);
        shell.repo = Some((PathBuf::from("/recorded"), handle.clone()));
        cx.set_global(config::Active(host));
    });
    (shell, repo, handle)
}

fn focus(shell: &gpui::Entity<DevShell>, name: &str, cx: &mut TestAppContext) {
    shell.update(cx, |shell, cx| {
        shell.run_command(&format!("{name}.focus"), cx)
    });
}

fn enter_text(shell: &gpui::Entity<DevShell>, text: &str, cx: &mut TestAppContext) {
    let field = shell.read_with(cx, |shell, _| shell.input.clone().expect("a field is open"));
    field.update(cx, |field, cx| field.replace(None, text, cx));
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
}

#[gpui::test]
fn the_ref_panes_load_rows_from_a_fake_repo_and_refresh_on_the_generation(cx: &mut TestAppContext) {
    let repo = seeded_repo();
    let handle: gitten_git::Handle = repo.clone();
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let remotes = cx.new(|_| crate::views::remotes::Remotes::new(Vec::new()));
        let tags = cx.new(|_| crate::views::tags::Tags::new(Vec::new()));
        let worktrees = cx.new(|_| crate::views::worktrees::Worktrees::new(Vec::new(), &[]));
        let reflog = cx.new(|_| crate::views::reflog::Reflog::new(Vec::new()));
        shell.panes.register(
            "remotes",
            Screen::remotes(remotes, Generation::default(), "loading"),
        );
        shell
            .panes
            .register("tags", Screen::tags(tags, Generation::default(), "loading"));
        shell.panes.register(
            "worktrees",
            Screen::worktrees(worktrees, Generation::default(), "loading"),
        );
        shell.panes.register(
            "reflog",
            Screen::reflog(reflog, Generation::default(), "loading"),
        );
        shell.panes.focus(0);
        shell.repo = Some((PathBuf::from("/recorded"), handle.clone()));
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.generation = Generation::default().advance();
        shell.refresh_stale(cx);
    });
    cx.run_until_parked();

    focus(&shell, "remotes", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.active_label(cx).as_ref(), "recorded · 2 remotes");
        let Some(Screen::Remotes {
            view, generation, ..
        }) = shell.active()
        else {
            panic!("remotes pane lost");
        };
        assert_eq!(generation.get(), shell.generation);
        let view = view.read(cx);
        assert_eq!(
            view.current().as_ref().map(|n| n.as_bytes()),
            Some(b"origin".as_slice())
        );
        assert_eq!(
            view.current_urls(),
            vec!["https://example.invalid/x".to_string()]
        );
    });
    focus(&shell, "tags", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.active_label(cx).as_ref(), "recorded · 2 tags");
        let Some(Screen::Tags {
            view, generation, ..
        }) = shell.active()
        else {
            panic!("tags pane lost");
        };
        assert_eq!(generation.get(), shell.generation);
        assert_eq!(
            view.read(cx).current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2.0".as_slice())
        );
    });
    focus(&shell, "worktrees", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.active_label(cx).as_ref(), "recorded · 3 worktrees");
        let Some(Screen::Worktrees {
            view, generation, ..
        }) = shell.active()
        else {
            panic!("worktrees pane lost");
        };
        assert_eq!(generation.get(), shell.generation);
        let view = view.read(cx);
        assert_eq!(view.current(), Some(b"/recorded".to_vec()));
        assert!(view.current_is_here());
    });
    focus(&shell, "reflog", cx);
    shell.read_with(cx, |shell, cx| {
        assert_eq!(shell.active_label(cx).as_ref(), "recorded · 2 entries");
        let Some(Screen::Reflog {
            view, generation, ..
        }) = shell.active()
        else {
            panic!("reflog pane lost");
        };
        assert_eq!(generation.get(), shell.generation);
        assert_eq!(
            view.read(cx).current().map(|e| e.selector),
            Some("HEAD@{0}".to_string())
        );
    });
}

#[gpui::test]
fn a_remote_verb_from_the_palette_reaches_act_and_queues_the_write(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = refs_shell(cx);
    // The fake gains a tag before the write; the write's generation wave is
    // what makes both ref panes re-read it.
    repo.tags
        .lock()
        .unwrap()
        .push(tag("v3", "eee555fff6667778", true, Some("three")));
    focus(&shell, "remotes", cx);
    shell.update(cx, |shell, cx| {
        shell.open_palette(cx);
        shell.palette_query = "remotes.fetch".into();
        shell.run_palette_selection(cx);
    });
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["fetch origin"]);
    shell.read_with(cx, |shell, cx| {
        for screen in shell.panes.iter() {
            match screen {
                Screen::Remotes { generation, .. } | Screen::Tags { generation, .. } => {
                    assert_eq!(generation.get(), shell.generation);
                }
                _ => {}
            }
        }
        let Some(Screen::Tags { view, label, .. }) = shell.panes.get("tags") else {
            panic!("tags pane lost");
        };
        assert_eq!(label.borrow().as_str(), "recorded · 3 tags");
        let view = view.read(cx);
        assert_eq!(view.cursor_text(), "v2.0 aaa111b release two");
    });
    focus(&shell, "tags", cx);
    shell.update(cx, |shell, cx| {
        let Some(Screen::Tags { view, .. }) = shell.active() else {
            panic!("tags pane lost");
        };
        view.update(cx, |view, _| {
            let host = Rc::new(Host::new());
            assert_eq!(view.cursor_text(), "v2.0 aaa111b release two");
            assert!(view.run_view("view.down", &host));
            assert_eq!(view.cursor_text(), "v1 ccc333d");
            assert!(view.run_view("view.down", &host));
            assert_eq!(view.cursor_text(), "v3 eee555f three");
        });
    });
}

#[gpui::test]
fn remote_new_and_edit_prompts_queue_add_and_set_url(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = refs_shell(cx);
    focus(&shell, "remotes", cx);

    shell.update(cx, |shell, cx| shell.run_command("remotes.new", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some());
        assert!(matches!(shell.prompt, Some(Prompt::RemoteName)));
    });
    enter_text(&shell, "upstream", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some(), "the URL field did not open");
        assert!(matches!(shell.prompt, Some(Prompt::RemoteUrl { .. })));
    });
    enter_text(&shell, "https://example.invalid/up", cx);
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["add remote upstream https://example.invalid/up"]
    );

    // Edit starts on origin's own first URL and sends the replacement for
    // the bytes captured at open.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Remotes { view, .. }) = shell.active() else {
            panic!("remotes pane lost");
        };
        view.update(cx, |view, _| {
            let host = Rc::new(Host::new());
            view.run_view("view.top", &host);
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("remotes.edit", cx));
    let field = shell.read_with(cx, |shell, _| shell.input.clone().expect("the edit field"));
    assert_eq!(
        field.read_with(cx, |field, _| field.value().to_string()),
        "https://example.invalid/x"
    );
    field.update(cx, |field, cx| {
        field.replace(None, "https://example.invalid/new", cx)
    });
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote().last().map(String::as_str),
        Some("set-url origin https://example.invalid/new")
    );
}

#[gpui::test]
fn remote_removal_asks_and_never_retargets_when_the_selection_moves(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = refs_shell(cx);
    focus(&shell, "remotes", cx);

    shell.update(cx, |shell, cx| shell.run_command("remotes.remove", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("remove remote origin and its remote-tracking branches? press again to confirm")
        );
        assert!(matches!(shell.notice, Some(Notice::Question { .. })));
    });
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // A different row re-arms rather than spending the old question.
    shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    shell.update(cx, |shell, cx| shell.run_command("remotes.remove", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("remove remote fork and its remote-tracking branches? press again to confirm")
        );
    });
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // A refresh drops the arm outright.
    shell.update(cx, |shell, cx| shell.run_command("repo.refresh", cx));
    pump_write(&shell, cx);
    shell.update(cx, |shell, cx| shell.run_command("view.top", cx));
    shell.update(cx, |shell, cx| shell.run_command("remotes.remove", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_ref()
            .map(Notice::text)
            .unwrap_or_default()
            .contains("origin"));
    });
    // Second press on the same row confirms, exactly once.
    shell.update(cx, |shell, cx| shell.run_command("remotes.remove", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["remove remote origin"]);
}

#[gpui::test]
fn tag_verbs_reach_act_and_deletion_asks_twice(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = refs_shell(cx);
    focus(&shell, "tags", cx);

    shell.update(cx, |shell, cx| {
        shell.open_palette(cx);
        shell.palette_query = "tags.checkout".into();
        shell.run_palette_selection(cx);
    });
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["checkout v2.0"]);

    shell.update(cx, |shell, cx| shell.run_command("tags.delete", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("delete tag v2.0? press again to confirm")
        );
    });
    pump_until(&shell, cx, |_| true);
    assert_eq!(repo.wrote().len(), 1);

    // The second press on the same row deletes it.
    shell.update(cx, |shell, cx| shell.run_command("tags.delete", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote().last().map(String::as_str), Some("untag v2.0"));

    // tags.new walks name then message; an empty message is lightweight and
    // a text one is annotated, both aimed at the captured HEAD.
    shell.update(cx, |shell, cx| shell.run_command("tags.new", cx));
    enter_text(&shell, "v3", cx);
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_some());
        assert!(matches!(
            shell.prompt,
            Some(Prompt::TagCreateMessage { .. })
        ));
    });
    enter_text(&shell, "release three", cx);
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote().last().map(String::as_str),
        Some("tag v3 at abc1234def (release three)")
    );

    // tags.push prefill is empty with two remotes — no guess — then sends
    // both the remote and the selected tag.
    shell.update(cx, |shell, cx| shell.run_command("tags.push", cx));
    let field = shell.read_with(cx, |shell, _| shell.input.clone().expect("the push field"));
    assert_eq!(
        field.read_with(cx, |field, _| field.value().to_string()),
        ""
    );
    field.update(cx, |field, cx| field.replace(None, "fork", cx));
    shell.update(cx, |shell, cx| shell.run_command("input.accept", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote().last().map(String::as_str),
        Some("push tag v2.0 to fork")
    );
}

#[gpui::test]
fn worktree_new_prompt_from_the_palette_reaches_act(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = refs_shell(cx);
    shell.update(cx, |shell, cx| {
        shell.open_palette(cx);
        shell.palette_query = "worktrees.new".into();
        shell.run_palette_selection(cx);
    });
    shell.read_with(cx, |shell, _| {
        assert!(matches!(shell.prompt, Some(Prompt::WorktreeBase)));
    });
    enter_text(&shell, "main", cx);
    shell.read_with(cx, |shell, _| {
        assert!(matches!(shell.prompt, Some(Prompt::WorktreePath { .. })));
    });
    enter_text(&shell, "/recorded/new", cx);
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["worktree add /recorded/new from main"]);
}

#[gpui::test]
fn worktree_removal_asks_and_refuses_the_current_checkout(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = refs_shell(cx);
    focus(&shell, "worktrees", cx);

    // The row this window stands in refuses before arming.
    shell.update(cx, |shell, cx| shell.run_command("worktrees.remove", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_deref(),
            Some("cannot remove the checkout this client stands in")
        );
    });
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // A different checkout asks in the question band.
    shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    shell.update(cx, |shell, cx| shell.run_command("worktrees.remove", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("remove /recorded/feature? press again to confirm")
        );
        assert!(matches!(shell.notice, Some(Notice::Question { .. })));
    });
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // Moving the selection re-arms onto the new row instead of spending the
    // old question.
    shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    shell.update(cx, |shell, cx| shell.run_command("worktrees.remove", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_ref()
            .map(Notice::text)
            .unwrap_or_default()
            .contains("/recorded/held"));
    });
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // Back on feature, two presses remove exactly it once.
    shell.update(cx, |shell, cx| shell.run_command("view.up", cx));
    shell.update(cx, |shell, cx| shell.run_command("worktrees.remove", cx));
    shell.update(cx, |shell, cx| shell.run_command("worktrees.remove", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["worktree remove /recorded/feature"]);
}

#[gpui::test]
fn reflog_recover_asks_twice_and_reaches_act(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = refs_shell(cx);
    focus(&shell, "reflog", cx);

    // The palette runs the same verb; the first press asks in the band.
    shell.update(cx, |shell, cx| {
        shell.open_palette(cx);
        shell.palette_query = "reflog.recover".into();
        shell.run_palette_selection(cx);
    });
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some(
                "move main from abc1234def onto bbb222 (commit: third)? index and worktree untouched — press again to confirm"
            )
        );
        assert!(matches!(shell.notice, Some(Notice::Question { .. })));
    });
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // A moved row re-arms rather than retargeting the old entry.
    shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    shell.update(cx, |shell, cx| shell.run_command("reflog.recover", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell
            .notice
            .as_ref()
            .map(Notice::text)
            .unwrap_or_default()
            .contains("aaa111"));
    });
    pump_until(&shell, cx, |_| true);
    assert!(repo.wrote().is_empty());

    // Back on HEAD@{0}, the second press moves the branch softly.
    shell.update(cx, |shell, cx| shell.run_command("view.top", cx));
    shell.update(cx, |shell, cx| shell.run_command("reflog.recover", cx));
    shell.update(cx, |shell, cx| shell.run_command("reflog.recover", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["reset --soft bbb222"]);
}

#[gpui::test]
fn the_palette_lists_the_ref_verbs_now(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = refs_shell(cx);
    shell.read_with(cx, |shell, _| {
        let a = shell.availability();
        for name in [
            "remotes.fetch",
            "remotes.new",
            "remotes.edit",
            "remotes.remove",
            "remotes.focus",
            "remotes.search",
            "tags.checkout",
            "tags.new",
            "tags.delete",
            "tags.push",
            "tags.focus",
            "tags.search",
            "worktrees.focus",
            "worktrees.search",
            "worktrees.new",
            "worktrees.switch",
            "worktrees.remove",
            "reflog.focus",
            "reflog.search",
            "reflog.recover",
        ] {
            assert_eq!(
                a.state(name),
                &gitten_core::command::Usable::Available,
                "{name} is missing or disabled"
            );
        }
    });
}
