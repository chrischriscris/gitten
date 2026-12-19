use super::*;

#[gpui::test]
fn swapping_lists_preserves_each_list_cursor(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
    // The commit cursor moves two rows down...
    for _ in 0..2 {
        shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    }
    assert_eq!(column_commits(&shell, cx), search_commit(2).sha);

    // ...a files list swaps in and its own cursor moves to its bottom...
    let mut tree = Status::default();
    tree.staged.push(gitten_core::status::StagedEntry {
        path: "gone.txt".into(),
        change: gitten_core::status::Change::Deleted,
        old_path: None,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "notes.md".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    shell.update(cx, |shell, cx| {
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &tree,
                "r",
                Default::default(),
            ))
        });
        shell.panes.register(
            "files",
            Screen::files(files, Generation::default(), "files"),
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("view.bottom", cx));

    // ...and both survive every swap back. The views are never rebuilt —
    // swapping is focusing.
    shell.update(cx, |shell, cx| shell.run_command("commits.focus", cx));
    assert_eq!(column_commits(&shell, cx), search_commit(2).sha);
    shell.update(cx, |shell, cx| shell.run_command("files.focus", cx));
    shell.read_with(cx, |shell, cx| match shell.active() {
        Some(Screen::Files { view, .. }) => {
            assert_eq!(
                view.read(cx).current_file().map(|f| f.path_text.as_ref()),
                Some("notes.md"),
                "the files cursor did not survive the swaps"
            );
        }
        _ => panic!("the files list is not showing"),
    });
}

/// The workspace composition state — Changes on launch per the
/// interaction contract, one center entity built on first entry;
/// `workspace.history` switches to the History destination in the same
/// workspace, `workspace.changes` switches back. The preview schedule
/// itself runs on the executor, so this asserts the composition
/// state — destination, one center entity — not the loaded rows.
#[gpui::test]
fn workspace_destinations_switch_inside_the_workspace(cx: &mut TestAppContext) {
    let (shell, _, _) = files_shell(cx);
    shell.update(cx, |shell, cx| {
        assert_eq!(
            shell.workspace.destination,
            crate::views::workspace::Destination::Changes
        );
        shell.run_command("workspace.changes", cx);
        assert!(
            shell.workspace.center.is_some(),
            "entering builds the center"
        );
        let first = shell.workspace.center.clone();
        shell.run_command("workspace.changes", cx);
        assert_eq!(
            shell.workspace.center.clone().map(|c| c.entity_id()),
            first.map(|c| c.entity_id()),
            "re-entering rebuilds nothing"
        );
        shell.run_command("workspace.history", cx);
        assert_eq!(
            shell.workspace.destination,
            crate::views::workspace::Destination::History,
            "History is a destination in the workspace, not a lowering"
        );
        shell.run_command("workspace.changes", cx);
        assert_eq!(
            shell.workspace.destination,
            crate::views::workspace::Destination::Changes
        );
    });
}

/// The workspace owns key routing: entering builds the center, and the
/// destination decides which diff the diff region's keys reach — the
/// file's in Changes, the selected commit's in History. The other one
/// still exists in the shell; it just keeps no keyboard names.
#[gpui::test]
fn commands_follow_the_region_the_list_moves_lists_then_the_diff(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("workspace.changes", cx));
    install_center(&shell, ONE_HUNK, cx);
    // Rows in the History detail too, so "which diff moved" is observable
    // rather than inferable. No repository behind this shell, so nothing
    // loads over them.
    shell.update(cx, |shell, cx| {
        let host = Rc::new(Host::new());
        let detail = cx.new(|cx| {
            crate::views::diff::Diff::new(gitten_core::parse_unified_diff(ONE_HUNK), host, cx)
        });
        shell.main = Screen::diff(detail, None, Generation::default(), "");
    });
    shell.update(cx, |shell, cx| shell.run_command("workspace.history", cx));
    // From the timeline, `j` moves the commit list and touches nothing else.
    shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    assert_eq!(column_commits(&shell, cx), search_commit(1).sha);
    shell.read_with(cx, |shell, cx| {
        let center = shell
            .workspace
            .center
            .clone()
            .expect("center built on entry");
        assert_eq!(center.read(cx).cursor(), 0);
    });

    // Enter hands the keyboard to the diff region...
    shell.update(cx, |shell, cx| shell.run_command("commits.open-diff", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.spot, super::Spot::Main);
    });

    // ...and now `j` scrolls the diff *on screen*, which History draws
    // through the main view — never the file diff the other destination
    // left in the same column, whose stale bounds and live handle are
    // exactly what this names.
    shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    shell.read_with(cx, |shell, cx| {
        let shown = match &shell.main {
            Screen::Diff { view, .. } => view.clone(),
            _ => panic!("the history detail is not a diff"),
        };
        assert_eq!(shown.read(cx).cursor(), 1, "the commit's diff took the key");
        let center = shell
            .workspace
            .center
            .clone()
            .expect("center built on entry");
        assert_eq!(
            center.read(cx).cursor(),
            0,
            "the hidden file diff took the key instead"
        );
    });
    assert_eq!(column_commits(&shell, cx), search_commit(1).sha);

    // `s` cycles the same diff's presentation, through the same door: the
    // commit's layout moves and the file diff's does not.
    shell.update(cx, |shell, cx| shell.run_command("diff.cycle-layout", cx));
    shell.read_with(cx, |shell, cx| {
        let shown = match &shell.main {
            Screen::Diff { view, .. } => view.clone(),
            _ => panic!("the history detail is not a diff"),
        };
        assert_eq!(
            shown.read(cx).layout_index(),
            1,
            "the commit's diff kept its presentation"
        );
        let center = shell
            .workspace
            .center
            .clone()
            .expect("center built on entry");
        assert_eq!(
            center.read(cx).layout_index(),
            0,
            "the hidden file diff re-laid out instead"
        );
    });
}

#[gpui::test]
fn a_fast_cursor_run_loads_only_the_commit_it_settles_on(cx: &mut TestAppContext) {
    let (shell, repo) = history_shell(cx);
    // Five rows of cursor movement before any timer fires: every row
    // re-aims the request, and only the last aim survives its guard.
    for _ in 0..5 {
        shell.update(cx, |shell, cx| shell.run_command("view.down", cx));
    }
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.request.get(), 5, "each row re-aimed the request");
        assert!(shell.loading.get(), "the settled load is in flight");
    });
    assert!(
        repo.diffs_wrote().is_empty(),
        "a load ran before the cursor settled"
    );

    // Settled: one acquisition runs, for the final row.
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| assert!(!shell.loading.get()));
    assert_eq!(repo.diffs_wrote(), vec![search_commit(5).sha]);
}

#[gpui::test]
fn startup_names_and_loads_the_newest_commit(cx: &mut TestAppContext) {
    let (shell, repo) = history_shell(cx);
    // What main() runs before frame one: schedule through the same rails
    // every later selection rides.
    shell.update(cx, |shell, cx| shell.sync_main_diff(cx));
    // Named before anything loaded — the header strip is true in frame one.
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.head.borrow().as_ref().map(|c| c.sha.clone()),
            Some(search_commit(0).sha)
        );
        assert!(shell.loading.get());
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, _| {
        assert!(!shell.loading.get(), "the startup load never came home");
        assert_eq!(
            shell.head.borrow().as_ref().map(|c| c.sha.clone()),
            Some(search_commit(0).sha)
        );
    });
    assert_eq!(repo.diffs_wrote(), vec![search_commit(0).sha]);
}

#[test]
fn the_wheel_pushes_the_rows_the_way_the_finger_went() {
    // The platform's delta is content movement: positive pushes the rows
    // down the window, which is a two-finger flick toward you and is
    // called `view.scroll-up`. The bug this names is the pair swapped —
    // a wheel that still scrolls, just away from the finger.
    assert_eq!(DevShell::wheel_command(40.0), "view.scroll-up");
    assert_eq!(DevShell::wheel_command(-40.0), "view.scroll-down");
}

#[test]
fn the_wheel_follows_the_resolved_command_not_the_finger() {
    // The name signs the pixels and the finger does not; the shipped
    // binding signs it one way…
    assert_eq!(
        DevShell::smooth_pixels("view.scroll-up", 40.0, 1),
        Some(40.0)
    );
    assert_eq!(
        DevShell::smooth_pixels("view.scroll-down", 40.0, 1),
        Some(-40.0)
    );
    // …and a rebound `wheelup = "view.scroll-down"` sends the very same
    // flick the other way — the finger's own sign never leaks through.
    assert_eq!(
        DevShell::smooth_pixels("view.scroll-down", -40.0, 1),
        Some(-40.0)
    );
}

#[test]
fn the_scroll_setting_multiplies_and_other_commands_dispatch_by_name() {
    // `[view] scroll` scales the finger's pixels…
    assert_eq!(
        DevShell::smooth_pixels("view.scroll-up", -12.5, 4),
        Some(50.0)
    );
    // …and everything else — a page, an extension's command — keeps the
    // event's pixels out of it and goes through named dispatch instead.
    assert_eq!(DevShell::smooth_pixels("view.page-down", 30.0, 1), None);
    assert_eq!(DevShell::smooth_pixels("blame.toggle", 30.0, 1), None);
}

#[gpui::test]
fn space_acts_on_the_row_by_the_side_it_sits_on(cx: &mut TestAppContext) {
    let (shell, repo, _handle) = files_shell(cx);
    // The cursor starts on the last row: notes.md, under *unstaged*.
    shell.update(cx, |shell, cx| shell.run_command("files.stage", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["stage notes.md"]);
    // The refresh rails ran: the pane re-acquired against the (empty)
    // post-write tree, which is what makes the file visibly move.
    shell.read_with(cx, |shell, _| {
        assert!(shell.generation.get() > 0);
    });

    // Back to the top — which is gone.txt under *staged*, the heading
    // above it being furniture the cursor skips: same key, other
    // direction.
    shell.update(cx, |shell, cx| {
        let Some(Screen::Files { view, .. }) = shell.active() else {
            panic!("files pane lost");
        };
        let host = Rc::new(Host::new());
        view.update(cx, |f, _| {
            f.run_view("view.top", &host);
        });
    });
    shell.update(cx, |shell, cx| shell.run_command("files.stage", cx));
    pump_write(&shell, cx);
    assert_eq!(repo.wrote(), vec!["stage notes.md", "unstage gone.txt"]);
}

#[gpui::test]
fn the_file_verbs_say_so_where_they_cannot_act(cx: &mut TestAppContext) {
    // No repository at all (a fixture), commits pane focused: the
    // availability turns both away with the fixture's own reason before
    // any pane is asked, the same sentence the palette's row says.
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| shell.run_command("files.stage", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_deref(),
            Some("a fixture has no working tree to stage in")
        );
    });
    shell.update(cx, |shell, cx| {
        shell.notice = None;
        shell.run_command("files.commit", cx);
    });
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_deref(),
            Some("a fixture has no repository to commit in")
        );
    });

    // A files pane over a fixture: the pane is right, the repository is
    // still missing. The tree carries one untracked file so there is a
    // row to act on — the missing repository is what this wants to hear
    // about, not an empty tree.
    shell.update(cx, |shell, cx| {
        let mut tree = Status::default();
        tree.untracked.push(gitten_core::status::UntrackedEntry {
            path: "loose.txt".into(),
        });
        let host = Rc::new(Host::new());
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &tree,
                "",
                Default::default(),
            ))
        });
        files.update(cx, |f, _| {
            f.run_view("view.bottom", &host); // onto loose.txt
        });
        shell.panes.register(
            "files",
            Screen::files(files, Generation::default(), "files"),
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("files.stage", cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("fixture"),
            "{:?}",
            shell.notice
        );
    });

    // And a clean tree: nothing under the keyboard to act on. The only
    // way to have nothing there — the cursor never rests on a heading.
    let (shell, repo, _handle) = tree_shell(cx, Status::default());
    shell.update(cx, |shell, cx| shell.run_command("files.stage", cx));
    shell.read_with(cx, |shell, _| {
        assert!(
            shell
                .notice
                .as_deref()
                .unwrap_or_default()
                .contains("nothing selected"),
            "{:?}",
            shell.notice
        );
    });
    assert!(repo.wrote().is_empty());
}

/// Slice 0 of plan 005: the palette lists what the window runs. A name
/// nothing here answers has no row; a write over a fixture keeps its row
/// and says why where its doc was; and the dispatch refuses both with the
/// same sentence the palette would have shown.
#[gpui::test]
fn the_palette_lists_only_what_the_window_runs(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        shell.run_command("commands.palette", cx);
        let rows = shell.palette_rows(cx);
        let row = |name: &str| rows.iter().find(|r| r.name == name);
        let remotes = row("remotes.fetch").expect("a fixture still lists its capability");
        assert!(remotes.disabled);
        assert_eq!(remotes.doc, "a fixture has no repository to fetch into");
        let worktrees = row("worktrees.new").expect("a fixture still lists worktrees.new");
        assert!(worktrees.disabled);
        assert_eq!(
            worktrees.doc,
            "a fixture has no repository to branch a worktree from"
        );
        assert!(row("patch.menu").is_none(), "an unanswered name is listed");
        let push = row("repo.push").expect("a fixture still lists push");
        assert!(push.disabled);
        assert_eq!(push.doc, "a fixture has no repository to sync");
        let palette = row("commands.palette").expect("the palette lists itself");
        assert!(!palette.disabled);
        // Most of the registry is the terminal's, and none of it shows.
        let host = config::host(cx);
        let unanswered = host
            .commands
            .all()
            .iter()
            .filter(|c| !rows.iter().any(|r| r.name == c.name))
            .count();
        assert!(unanswered > 50, "only {unanswered} rows were left out");
    });
    shell.update(cx, |shell, cx| shell.run_command("remotes.fetch", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_deref(),
            Some("a fixture has no repository to fetch into")
        );
    });
    shell.update(cx, |shell, cx| shell.run_command("repo.push", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.notice.as_deref(),
            Some("a fixture has no repository to sync")
        );
    });
}

/// A row run from the palette keeps what the command said and where it
/// put the keyboard. Both used to be undone by the palette's own refocus
/// on the files pane: over a launch with no files pane it said "no files
/// pane" over the refusal, and `workspace.history` was walked straight
/// back to Changes.
#[gpui::test]
fn a_palette_run_keeps_the_commands_answer(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        shell.open_palette(cx);
        shell.palette_query = "repo.push".into();
        shell.run_palette_selection(cx);
    });
    shell.read_with(cx, |shell, _| {
        assert!(!shell.palette_open);
        assert_eq!(
            shell.notice.as_deref(),
            Some("a fixture has no repository to sync")
        );
    });

    let (shell, _repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| {
        shell.open_palette(cx);
        shell.palette_query = "workspace.history".into();
        shell.run_palette_selection(cx);
    });
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.workspace.destination,
            crate::views::workspace::Destination::History
        );
    });
}

/// With a repository behind the window the same rows run: nothing the
/// fixture disabled is still disabled, and an unanswered name is still
/// absent.
#[gpui::test]
fn a_repository_enables_what_a_fixture_turned_away(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| {
        shell.run_command("commands.palette", cx);
        let rows = shell.palette_rows(cx);
        for row in &rows {
            if row.disabled {
                assert!(
                    row.doc.contains("is in progress") || row.doc.starts_with("skip belongs"),
                    "{}: a repo-backed row is disabled for a non-gate reason: {:?}",
                    row.name,
                    row.doc
                );
            }
        }
        for name in [
            "repo.push",
            "files.stage",
            "commits.revert",
            "stashes.apply",
        ] {
            let row = rows
                .iter()
                .find(|r| r.name == name)
                .unwrap_or_else(|| panic!("{name} is missing from the palette"));
            assert!(!row.disabled, "{name}: {:?}", row.doc);
        }
        for name in ["worktrees.remove", "reflog.recover"] {
            let row = rows
                .iter()
                .find(|r| r.name == name)
                .unwrap_or_else(|| panic!("{name} is missing from the palette"));
            assert!(!row.disabled, "{name}: {:?}", row.doc);
        }
    });
}

#[gpui::test]
fn capabilities_the_window_lacks_leave_their_verbs_absent(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = files_shell(cx);
    shell.read_with(cx, |shell, _| {
        let a = shell.availability();
        for name in [
            "remotes.fetch",
            "tags.delete",
            "worktrees.remove",
            "reflog.recover",
            "files.stage",
        ] {
            assert_eq!(
                a.state(name),
                &gitten_core::command::Usable::Available,
                "{name}"
            );
        }
        assert_eq!(
            a.state("patch.menu"),
            &gitten_core::command::Usable::Unsupported
        );
    });
}
