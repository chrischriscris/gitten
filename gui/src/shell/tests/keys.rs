use super::*;

#[gpui::test]
fn closing_the_palette_hands_the_keyboard_back(cx: &mut TestAppContext) {
    // The palette's filter focuses itself from its own render, so the
    // frame loop's record never learns it took the keyboard. Closing it
    // has to clear that record or nothing ever takes the keyboard back:
    // live, the window answers no key at all after one cmd-k and esc.
    let shell = shell(None, cx);
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
    });
    shell.update(cx, |s, cx| s.open_palette(cx));
    shell.read_with(cx, |s, _| {
        assert!(s.palette_open, "the palette did not open")
    });
    // Stand in for render: the record agrees with the frame's wish, which
    // is exactly the state that made the window deaf.
    shell.update(cx, |s, _| s.focused = Some(s.focus.clone()));
    shell.update(cx, |s, cx| s.close_palette(cx));
    shell.read_with(cx, |s, _| {
        assert!(
            s.focused.is_none(),
            "the palette gave the keyboard back and the record still claims it"
        )
    });
}

#[gpui::test]
fn esc_closes_any_open_menu_and_touches_nothing_else(cx: &mut TestAppContext) {
    // The project menu, standing over the title: one `esc` closes it
    // and reaches no further.
    let shell = shell(Some(Open::Project), cx);
    shell.update(cx, |s, cx| s.back(cx));
    shell.read_with(cx, |s, _| {
        assert!(s.open.is_none(), "the menu stayed open");
        assert_eq!(s.panes.len(), 1, "esc closed the pane too");
    });
}

#[gpui::test]
fn esc_with_nothing_open_returns_from_diff_to_list(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    // With nothing stacked above, `esc` hands the keyboard back from
    // the diff to the stack.
    shell.update(cx, |s, cx| {
        s.set_spot(super::Spot::Main, cx);
        s.back(cx);
    });
    shell.read_with(cx, |s, _| {
        assert_eq!(s.spot, super::Spot::List, "esc did not return to the list");
    });
}

#[gpui::test]
fn the_lists_learn_focus_when_it_moves_and_not_in_render(cx: &mut TestAppContext) {
    // A row's bar is accent only in the pane holding the keyboard; the
    // flag that says so is written where focus moves, so a test can read
    // it without a frame ever being drawn.
    let shell = shell(None, cx);
    let second = cx.update(|cx| cx.new(|_| Commits::new(Vec::new(), Rc::new(Host::new()))));
    shell.update(cx, |s, cx| {
        s.panes.register(
            "second",
            Screen::commits(
                second.clone(),
                Source::Fixtures,
                Generation::default(),
                "second",
            ),
        );
        s.sync_focus(cx);
    });
    let first = shell.read_with(cx, |s, _| match s.panes.get("commits") {
        Some(Screen::Commits { view, .. }) => view.clone(),
        _ => panic!("no commits list"),
    });
    // Registration focuses the newcomer.
    assert!(!first.read_with(cx, |v, _| v.focused()));
    assert!(second.read_with(cx, |v, _| v.focused()));

    shell.update(cx, |s, cx| s.focus_named("commits", cx));
    assert!(first.read_with(cx, |v, _| v.focused()));
    assert!(!second.read_with(cx, |v, _| v.focused()));
    shell.update(cx, |s, cx| s.focus_named("second", cx));
    assert!(!first.read_with(cx, |v, _| v.focused()));
    assert!(second.read_with(cx, |v, _| v.focused()));

    // The diff holds the keyboard: no list is focused, and the memory of
    // which one was comes back with `esc`.
    shell.update(cx, |s, cx| s.set_spot(super::Spot::Main, cx));
    assert!(!second.read_with(cx, |v, _| v.focused()));
    shell.update(cx, |s, cx| s.back(cx));
    assert!(second.read_with(cx, |v, _| v.focused()));
}

#[gpui::test]
fn esc_hands_the_keyboard_back_from_the_diff_and_never_closes_a_list(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    // From the column, esc with nothing standing does nothing at all —
    // and closes nothing, because the lists are the column's residents.
    shell.update(cx, |s, cx| s.back(cx));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.panes.len(), 1);
        assert_eq!(s.spot, super::Spot::List);
    });

    // Enter hands the keyboard to the diff region; `esc` brings it back.
    shell.update(cx, |s, cx| s.run_command("commits.open-diff", cx));
    shell.read_with(cx, |s, _| {
        assert_eq!(s.spot, super::Spot::Main);
    });
    shell.update(cx, |s, cx| s.back(cx));
    shell.read_with(cx, |s, _| assert_eq!(s.spot, super::Spot::List));

    // A second registered list survives every esc.
    shell.update(cx, |s, cx| {
        let commits = cx.new(|_| Commits::new(Vec::new(), Rc::new(Host::new())));
        s.panes.register(
            "second",
            Screen::commits(commits, Source::Fixtures, Generation::default(), "second"),
        );
    });
    for _ in 0..2 {
        shell.update(cx, |s, cx| s.back(cx));
    }
    shell.read_with(cx, |s, _| {
        assert_eq!(s.panes.len(), 2, "esc closed a list");
        assert_eq!(s.open, None);
    });
}

#[gpui::test]
fn pane_commands_move_focus(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let commits = cx.new(|_| Commits::new(Vec::new(), Rc::new(Host::new())));
        shell.panes.register(
            "second",
            Screen::commits(commits, Source::Fixtures, Generation::default(), "second"),
        );
    });
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.active_label(app).as_ref(), "second");
    });

    shell.update(cx, |shell, cx| shell.run_command("pane.prev", cx));
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.active_label(app).as_ref(), "repo");
    });

    shell.update(cx, |shell, cx| shell.run_command("pane.next", cx));
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.active_label(app).as_ref(), "second");
        assert_eq!(shell.panes.focused_index(), 1);
    });
}

#[gpui::test]
fn the_pane_moves_walk_every_pane_in_reading_order(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    // The whole visible stack, so the walk has five stops: four lists and
    // the diff.
    shell.update(cx, |shell, cx| {
        let host = config::host(cx);
        let branches = cx.new(|_| {
            crate::views::branches::Branches::from_prepared(crate::views::branches::prepare(
                Vec::new(),
                Vec::new(),
                None,
                Vec::new(),
                &host.theme,
                "t",
            ))
        });
        shell.panes.register(
            "files",
            Screen::files(
                cx.new(|_| {
                    crate::views::files::Files::from_prepared(crate::views::files::prepare(
                        &Default::default(),
                        "t",
                        std::collections::HashMap::new(),
                    ))
                }),
                Generation::default(),
                "files",
            ),
        );
        shell.panes.register(
            "branches",
            Screen::branches(branches, Generation::default(), "branches"),
        );
        shell.panes.register(
            "stashes",
            Screen::stashes(
                cx.new(|_| {
                    crate::views::stashes::Stashes::from_prepared(crate::views::stashes::prepare(
                        &[],
                        "t",
                    ))
                }),
                Generation::default(),
                "stashes",
            ),
        );
        shell.run_command("files.focus", cx);
    });

    // Right from the top walks down the stack and lands on the diff:
    // files → branches → commits → stashes → diff.
    for expected in ["branches", "commits", "stashes"] {
        shell.update(cx, |shell, cx| shell.run_command("pane.right", cx));
        shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.panes.focused_name(),
                expected,
                "walking right from the top"
            );
            assert_eq!(shell.spot, super::Spot::List);
        });
    }
    shell.update(cx, |shell, cx| shell.run_command("pane.right", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.spot,
            super::Spot::Main,
            "right of the foot is the diff"
        );
    });
    // And the edge is an edge: right on the diff answers, moves nothing.
    shell.update(cx, |shell, cx| shell.run_command("pane.right", cx));
    shell.read_with(cx, |shell, _| assert_eq!(shell.spot, super::Spot::Main));

    // Left from the diff walks back up the stack, and the top is the
    // other edge.
    for expected in ["stashes", "commits", "branches", "files"] {
        shell.update(cx, |shell, cx| shell.run_command("pane.left", cx));
        shell.read_with(cx, |shell, _| {
            assert_eq!(
                shell.panes.focused_name(),
                expected,
                "walking left from the diff"
            );
            assert_eq!(shell.spot, super::Spot::List);
        });
    }
    shell.update(cx, |shell, cx| shell.run_command("pane.left", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.panes.focused_name(),
            "files",
            "the top is the left edge"
        );
    });
}

/// The focus half of a collapse: the keyboard cannot stay on a pane
/// whose rail just left — it lands on the diff — and asking for that
/// pane again is the panel's business, the same slot branches and
/// stashes have always drawn through.
#[gpui::test]
fn collapsing_the_focused_rail_moves_the_keyboard_and_focus_still_reaches_the_pane(
    cx: &mut TestAppContext,
) {
    let (shell, _repo, _handle) = files_shell(cx);
    shell.update(cx, |shell, cx| shell.run_command("workspace.changes", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.spot, super::Spot::List);
        assert_eq!(shell.panes.focused_name(), "files");
    });

    shell.update(cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx)
    });
    shell.read_with(cx, |shell, _| {
        assert!(shell.workspace.sidebar_collapsed);
        assert_eq!(
            shell.spot,
            super::Spot::Main,
            "the keyboard stayed on a rail that is gone"
        );
    });

    // `files.focus` still reaches the pane — it draws as the panel over
    // a destination that has no slot for it.
    shell.update(cx, |shell, cx| shell.run_command("files.focus", cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.spot, super::Spot::List);
        assert_eq!(shell.panes.focused_name(), "files");
        assert!(
            !shell.pane_drawn("files"),
            "a hidden rail's tenant should read as undrawn"
        );
    });

    // `esc` is the way out, and the pane it lands on must be drawn
    // somewhere — the commits timeline, one destination over.
    shell.update(cx, |shell, cx| shell.back(cx));
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.workspace.destination,
            crate::views::workspace::Destination::History
        );
        assert_eq!(shell.panes.focused_name(), "commits");
        assert_eq!(shell.spot, super::Spot::List);
    });
}

/// Entering a destination whose rail is collapsed lands the keyboard on
/// the diff, not on a list no rail draws — and the inspector's toggle in
/// Changes is the preference a later entry honours, not an error.
#[gpui::test]
fn entering_a_destination_whose_rail_is_collapsed_lands_on_the_diff(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
    shell.update(cx, |shell, cx| {
        // Toggled in Changes, where the timeline is never drawn: the
        // flag is a preference History applies on entry.
        shell.run_command("workspace.toggle-timeline", cx);
        shell.run_command("workspace.history", cx);
    });
    shell.read_with(cx, |shell, _| {
        assert_eq!(
            shell.workspace.destination,
            crate::views::workspace::Destination::History
        );
        assert!(shell.workspace.timeline_collapsed);
        assert_eq!(
            shell.spot,
            super::Spot::Main,
            "the keyboard landed on a rail that is not drawn"
        );
        // The pane itself is untouched: a collapse hides a projection,
        // it does not close a list.
        assert!(shell.panes.position("commits").is_some());
    });
}

#[gpui::test]
fn files_focus_reaches_the_registered_pane_and_says_so_when_there_is_none(cx: &mut TestAppContext) {
    // Bound before the name `shell` is taken by a list-carrying one.
    let bare = shell(None, cx);
    let shell = shell(None, cx);
    shell.update(cx, |shell, cx| {
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &Status::default(),
                "gitten (main)",
                Default::default(),
            ))
        });
        shell.panes.register(
            "files",
            Screen::files(files, Generation::default(), "gitten (main) · 0 changed"),
        );
        // Registration focuses what it adds; a launch starts on the root.
        shell.panes.focus(0);
    });
    shell.read_with(cx, |shell, _| {
        assert_eq!(shell.active_view_name(), "commits")
    });

    // Named dispatch — the same path Commands and menus run. It
    // swaps the list into the column and takes the keyboard with it.
    shell.update(cx, |shell, cx| shell.run_command("files.focus", cx));
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.panes.focused_name(), "files");
        assert_eq!(
            shell.active_label(app).as_ref(),
            "gitten (main) · 0 changed"
        );
    });

    // And with no such resident — a fixture has no working tree — the
    // command is answered with a sentence, not silence.
    bare.update(cx, |shell, cx| shell.run_command("files.focus", cx));
    bare.read_with(cx, |shell, _| {
        assert!(shell.notice.is_some(), "a missing pane went unsaid");
    });
}

#[gpui::test]
fn native_input_owns_the_keyboard_until_it_closes(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    let input = cx.new(|cx| input::Input::new("message", "type", "draft", cx));
    shell.update(cx, |shell, cx| shell.open_input(input.clone(), cx));
    shell.update(cx, |shell, cx| shell.run_command("select.all", cx));
    assert_eq!(
        input.read_with(cx, |input, _| input.selected_text()),
        Some("draft".into())
    );

    shell.update(cx, |shell, cx| shell.run_command("input.cancel", cx));
    shell.read_with(cx, |shell, _| {
        assert!(shell.input.is_none());
    });
}

#[gpui::test]
fn stashes_focus_reaches_the_registered_pane_and_says_so_when_there_is_none(
    cx: &mut TestAppContext,
) {
    let bare = shell(None, cx);
    let (shell, _repo) = stashes_shell(cx);
    // Registration left the keyboard on the stack; named dispatch gets
    // back there from anywhere.
    shell.update(cx, |shell, _cx| {
        shell.panes.focus(0);
    });
    shell.update(cx, |shell, cx| shell.run_command("stashes.focus", cx));
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.panes.focused_name(), "stashes");
        assert_eq!(shell.active_label(app).as_ref(), "r · 2 parked");
    });

    // And with no such resident — a fixture has no stash stack — the
    // command is answered with a sentence, not silence.
    bare.update(cx, |shell, cx| shell.run_command("stashes.focus", cx));
    bare.read_with(cx, |shell, _| {
        assert!(shell.notice.is_some(), "a missing pane went unsaid");
    });
}

/// `esc` peels the message overlay first, the error second, and only then
/// falls through to the ladder the key was already on.
#[gpui::test]
async fn esc_peels_the_overlay_then_the_error_then_the_ladder(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    shell.update(cx, |shell, _| {
        shell.error = Some(GitError::new("git commit: hook declined"));
        shell.show_message = true;
    });

    // First `esc`: the overlay closes, the error stands.
    shell.update(cx, |shell, cx| shell.back(cx));
    shell.read_with(cx, |shell, _| {
        assert!(!shell.show_message, "the overlay closed");
        assert!(shell.error.is_some(), "the error outlives its overlay");
    });

    // Second: the error itself is gone.
    shell.update(cx, |shell, cx| shell.back(cx));
    shell.read_with(cx, |shell, _| assert!(shell.error.is_none()));
}

#[gpui::test]
fn branches_focus_reaches_its_registered_pane(cx: &mut TestAppContext) {
    let (shell, _repo, _handle) = branches_shell(cx);
    // Registration focused the branches pane; go back to the root first.
    shell.update(cx, |shell, cx| shell.run_command("pane.prev", cx));
    shell.read_with(cx, |shell, _| {
        assert_ne!(shell.active_view_name(), "branches");
    });

    // Named dispatch — the same path Commands and menus run.
    shell.update(cx, |shell, cx| shell.run_command("branches.focus", cx));
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.panes.focused_index(), 1);
        assert_eq!(
            shell.active_label(app).as_ref(),
            "r · 2 local · 1 remote",
            "the label carries the count"
        );
    });
}
