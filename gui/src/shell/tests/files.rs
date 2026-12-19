use super::*;

// ------------------------------------------------------- the stash verbs

#[gpui::test]
fn space_applies_the_stash_row_through_the_pump(cx: &mut TestAppContext) {
    let (shell, repo) = stashes_shell(cx);
    // The keyboard starts on stash@{0}, the newest entry.
    shell.update(cx, |shell, cx| shell.run_command("stashes.apply", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["stash apply stash@0"]);
    // And the generation rails ran, as they do after every write.
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));
}

#[gpui::test]
fn pop_runs_without_asking_and_names_its_own_index(cx: &mut TestAppContext) {
    let (shell, repo) = stashes_shell(cx);
    shell.update(cx, |shell, cx| {
        let Some(Screen::Stashes { view, .. }) = shell.active() else {
            panic!("stashes pane lost");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |v, _| {
            v.run_view("view.bottom", &host); // onto stash@{1}
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("stashes.pop", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["stash pop stash@1"],
        "the index travels, whatever row it came from"
    );
}

#[gpui::test]
fn the_stash_verbs_say_so_outside_the_stash_pane(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("stashes.apply", cx));
    shell.read_with(cx, |shell, _| {
        assert!(repo.wrote().is_empty());
        assert!(
            shell
                .notice
                .as_ref()
                .map(Notice::text)
                .unwrap_or_default()
                .contains("not supported here"),
            "{:?}",
            shell.notice
        );
    });
}

#[gpui::test]
fn files_stash_parks_the_tree_and_the_refresh_rails_run(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("files.stash", cx));
    // The whole production path: job queued, drained by the same pump the
    // window runs, generation bumped, every repository pane re-acquired.
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["stash push None"]);
    shell.read_with(cx, |shell, _| assert!(shell.generation.get() > 0));

    // Over a fixture there is nothing to park, and the key says so.
    shell.update(cx, |shell, _| shell.repo = None);
    shell.update(cx, |shell, cx| shell.run_command("files.stash", cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("no working tree to park"),
            "{:?}",
            shell.notice
        );
    });
}

#[gpui::test]
fn stage_all_takes_every_row_by_the_side_the_keyboard_sits_in(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);

    // Keyboard on the unstaged row: stage everything that side holds,
    // unstaged and untracked together, as one job.
    shell.update(cx, |shell, cx| shell.run_command("files.stage-all", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["stage-many notes.md"]);

    // Onto the staged section and the same key unstages the other side.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Files { view, .. }) = shell.active() else {
            panic!("files pane lost");
        };
        view.update(cx, |f, _| {
            f.run_view("view.top", &Rc::new(Host::new())); // gone.txt
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("files.stage-all", cx));
    pump_write(&shell, cx);
    assert_eq!(
        repo.wrote(),
        vec!["stage-many notes.md", "unstage-many gone.txt"],
        "the cursor's side decided both directions"
    );
}

// ---------------------------------------------------------- the hunk verbs

#[gpui::test]
fn space_stages_the_hunk_under_the_keyboard(cx: &mut TestAppContext) {
    let (shell, repo) = diff_shell(cx, "");
    wire_runner(&shell, cx);

    // Space: the hunk under the keyboard goes to the index as one job,
    // named for the patch's size because there is no path to name.
    shell.update(cx, |shell, cx| shell.run_command("diff.stage-hunk", cx));
    pump_write(&shell, cx);
    let wrote = repo.wrote();
    assert_eq!(wrote.len(), 1, "{wrote:?}");
    assert!(
        wrote[0].starts_with("stage-patch ") && wrote[0].ends_with(" bytes"),
        "{wrote:?}"
    );
    // One write, one finish: the band is clear and the count moved.
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.generation.get(), 1);
        assert_eq!(shell.running, None);
        assert_eq!(shell.error, None);
    });
}

#[gpui::test]
fn u_unstages_the_hunk_back_out_of_the_index(cx: &mut TestAppContext) {
    // A fresh pane rather than the staged one above: a successful write
    // re-acquires every repository pane, and the fake behind this shell
    // answers that read with an empty tree — after which there is no
    // hunk under the keyboard, exactly as on a cleaned-up working tree.
    let (shell, repo) = diff_shell(cx, "");
    wire_runner(&shell, cx);

    shell.update(cx, |shell, cx| shell.run_command("diff.unstage-hunk", cx));
    pump_write(&shell, cx);
    assert!(
        repo.wrote()[0].starts_with("unstage-patch "),
        "{:?}",
        repo.wrote()
    );
}

#[gpui::test]
fn a_commit_diff_has_nothing_to_stage_and_says_so(cx: &mut TestAppContext) {
    let (shell, repo) = diff_shell(cx, "abc1234");
    wire_runner(&shell, cx);

    for command in ["diff.stage-hunk", "diff.unstage-hunk", "diff.discard-hunk"] {
        shell.update(cx, |shell, cx| shell.run_command(command, cx));
        shell.read_with(cx, |shell, _| {
            let notice = shell.notice.as_ref().map(Notice::text).unwrap_or_default();
            assert!(notice.contains("between commits"), "{command}: {notice:?}");
        });
    }
    assert!(repo.wrote().is_empty(), "nothing was queued");
}

#[gpui::test]
fn an_untracked_file_refuses_hunk_verbs_and_names_the_pane_that_serves_it(cx: &mut TestAppContext) {
    let (shell, repo) = creation_diff_shell(cx);
    wire_runner(&shell, cx);

    for command in ["diff.stage-hunk", "diff.unstage-hunk", "diff.discard-hunk"] {
        shell.update(cx, |shell, cx| shell.run_command(command, cx));
        shell.read_with(cx, |shell, _| {
            let notice = shell.notice.as_ref().map(Notice::text).unwrap_or_default();
            assert!(notice.contains("files pane"), "{command}: {notice:?}");
        });
    }
    assert!(repo.wrote().is_empty(), "the refusal queued nothing");
}

#[gpui::test]
fn a_tracked_file_s_addition_hunk_travels_even_with_no_old_numbers(cx: &mut TestAppContext) {
    // The shape `[diff] context = 0` makes of an insertion mid-file:
    // every line an addition, no old number anywhere — which looks like
    // a creation and is not one. Status says the file is tracked work,
    // so the hunk synthesizes and goes to git; only status can tell
    // this apart from fresh.txt, and nothing else was asked.
    let raw = "\
diff --git a/added.txt b/added.txt
--- a/added.txt
+++ b/added.txt
@@ -3,0 +4,2 @@
+added one
+added two
";
    let (shell, repo) = addition_diff_shell(cx, raw);
    wire_runner(&shell, cx);

    shell.update(cx, |shell, cx| shell.run_command("diff.stage-hunk", cx));
    let notice = shell.read_with(cx, |shell, _| {
        shell.notice.as_ref().map(|n| n.text().to_string())
    });
    assert_ne!(
        notice.as_deref(),
        Some("that hunk adds a new file — stage or unstage it whole from the files pane"),
        "the numbers alone must not classify this a creation"
    );
    // The verb submits; the write lands when the queue drains, as in
    // every window.
    pump_write(&shell, cx);
    let wrote = repo.wrote();
    assert_eq!(wrote.len(), 1, "notice was {notice:?}");
    assert!(
        wrote[0].starts_with("stage-patch "),
        "the hunk went to git: {:?}",
        wrote[0]
    );
}

#[gpui::test]
fn hunk_verbs_off_a_diff_pane_are_answered_like_unknown_commands(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = tree_shell(cx, Status::default());

    shell.update(cx, |shell, cx| shell.run_command("diff.stage-hunk", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("diff.stage-hunk is not supported here")
        );
    });
}

#[gpui::test]
fn staging_everything_when_there_is_nothing_says_so_and_queues_nothing(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    // A clean tree flattens to nothing, so the cursor sits nowhere.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Files { view, .. }) = shell.active() else {
            panic!("files pane lost");
        };
        view.update(cx, |f, cx| {
            f.replace_prepared(
                crate::views::files::prepare(&Status::default(), "r", Default::default()),
                &config::host(cx),
            );
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("files.stage-all", cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("nothing"),
            "{:?}",
            shell.notice
        );
    });
    assert!(repo.wrote().is_empty());
}

#[gpui::test]
fn ignore_answers_for_an_untracked_file_and_nowhere_else(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    // notes.md is tracked-and-modified: .gitignore governs nothing here,
    // and the command says so rather than succeeding at nothing.
    shell.update(cx, |shell, cx| shell.run_command("files.ignore", cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("untracked"),
            "{:?}",
            shell.notice
        );
    });
    assert!(repo.wrote().is_empty());

    // The row it does answer: an untracked file goes to .gitignore as one
    // write job; the refresh after it drops the entry from status.
    let mut tree = Status::default();
    tree.untracked.push(gitten_core::status::UntrackedEntry {
        path: "loose.txt".into(),
    });
    let (shell, repo, _handle) = tree_shell(cx, tree);
    shell.update(cx, |shell, cx| shell.run_command("files.ignore", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["ignore loose.txt"]);
}

#[gpui::test]
fn a_stale_hunk_is_refused_before_any_write(cx: &mut TestAppContext) {
    let (shell, repo) = diff_shell(cx, "");
    wire_runner(&shell, cx);
    // The repository moved under the drawn hunk: the shared verb re-reads
    // and refuses rather than applying bytes nobody is looking at.
    {
        let mut unstaged = repo.unstaged.lock().unwrap();
        unstaged[0].new[1] = Arc::from("MOVED ON");
    }
    shell.update(cx, |shell, cx| shell.run_command("diff.stage-hunk", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_ref().map(Notice::text),
            Some("one.txt changed since this diff was drawn — refresh (R) and try again")
        );
    });
    assert!(repo.wrote().is_empty(), "{:?}", repo.wrote());
}
