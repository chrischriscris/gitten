use super::*;

#[gpui::test]
fn a_compiled_in_extension_registers_a_pane_without_a_screen_variant(cx: &mut TestAppContext) {
    let shell = shell(None, cx);
    let ran = Rc::new(Cell::new(false));
    let refreshed = Rc::new(Cell::new(Generation::default()));
    let target = Generation::default().advance();
    shell.update(cx, |shell, cx| {
        cx.set_global(config::Active(Rc::new(Host::new())));
        shell.register_pane(
            "extension",
            ExtensionPane {
                ran: ran.clone(),
                generation: refreshed.clone(),
            },
            cx,
        );
        shell.run_command("extension.toggle", cx);
        shell.repo = Some((
            PathBuf::from("/fake"),
            Arc::new(RefreshRepo {
                calls: Arc::new(AtomicUsize::new(0)),
            }),
        ));
        shell.generation = target;
        shell.refresh_stale(cx);
    });
    cx.run_until_parked();
    shell.read_with(cx, |shell, app| {
        assert_eq!(shell.active_label(app).as_ref(), "extension pane");
        assert_eq!(shell.active_view_name(), "extension");
        assert_eq!(shell.panes.len(), 2);
    });
    assert!(ran.get(), "the extension's command did not reach its pane");
    assert_eq!(refreshed.get(), target);
}

/// The History destination draws the branch timeline and the selected
/// commit's diff inside the workspace — the reference's layout, not the
/// numbered stack.
#[gpui::test]
fn the_history_destination_draws_a_timeline_beside_the_commit_diff(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
    shell.update(cx, |shell, cx| {
        let files = cx.new(|_| {
            crate::views::files::Files::from_prepared(crate::views::files::prepare(
                &gitten_core::status::Status::default(),
                "gitten",
                Default::default(),
            ))
        });
        shell.panes.register(
            "files",
            Screen::files(files, gitten_app::jobs::Generation::default(), "files"),
        );
        shell.run_command("workspace.history", cx);
    });
    let observed = shell.clone();
    let handle = cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: Default::default(),
                    size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
                })),
                ..Default::default()
            },
            move |_, _| observed,
        )
        .unwrap()
    });
    let mut cx = gpui::VisualTestContext::from_window(handle.into(), cx);
    cx.run_until_parked();
    let history = cx
        .debug_bounds("workspace-history")
        .expect("the history destination was not drawn");
    assert!(history.size.width > gpui::px(0.0));
    assert!(history.size.height > gpui::px(0.0));
    assert_eq!(
        shell.read_with(&cx, |shell, _| shell.workspace.destination),
        crate::views::workspace::Destination::History
    );
    // The commit's diff is the same component the Changes center shows,
    // so it carries the same presentation picker.
    assert!(
        cx.debug_bounds("layout-toggle").is_some(),
        "the history detail has no layout picker"
    );
}

/// The branch timeline scrolls its own list. History draws the commit's
/// diff where Changes drew the file's, and the file diff's last painted
/// bounds still name that column — so the wheel has to pick its region by
/// destination, or the hidden diff takes the event and the timeline sits
/// still however hard the fingers move.
#[gpui::test]
fn the_branch_timeline_takes_the_wheel_over_its_own_rows(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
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
            Screen::files(files, Generation::default(), "files"),
        );
    });
    // Changes first, with a diff in its center: the state the bug needs,
    // since that diff's painted bounds are what swallow the timeline's
    // wheel one destination later.
    install_center(&shell, ONE_HUNK, cx);
    let observed = shell.clone();
    let window = cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: Default::default(),
                    size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
                })),
                ..Default::default()
            },
            move |_, _| observed,
        )
        .unwrap()
    });
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.history", cx)
    });
    cx.run_until_parked();

    let timeline = shell.read_with(&cx, |shell, _| {
        shell
            .workspace
            .history_scroll
            .0
            .borrow()
            .base_handle
            .bounds()
    });
    assert!(
        timeline.size.height > gpui::px(0.0),
        "the timeline was not drawn"
    );
    let at = timeline.center();
    let wheel = |dy: f32| gpui::ScrollWheelEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(dy))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
    };
    let offset = |cx: &gpui::VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            f32::from(
                shell
                    .workspace
                    .history_scroll
                    .0
                    .borrow()
                    .base_handle
                    .offset()
                    .y,
            )
        })
    };

    // Away from you is negative: the timeline walks down its commits.
    cx.simulate_event(wheel(-45.0));
    assert_eq!(offset(&cx), -45.0, "the timeline did not take the wheel");
    // Toward you is positive, back by the same pixels.
    cx.simulate_event(wheel(20.0));
    assert_eq!(
        offset(&cx),
        -25.0,
        "the timeline's sign came from somewhere else"
    );
}

/// The rail's wheel is the rail's: the platform's own pixels on the
/// grouped list's own handle, and the platform's own direction — a flick
/// away from you is negative and scrolls down.
#[gpui::test]
fn the_rails_wheel_moves_its_own_list_by_the_platforms_pixels(cx: &mut TestAppContext) {
    // Forty files: more grouped rows than the rail's pane can show, so
    // there is a bound for the pixels to move within.
    let mut tree = Status::default();
    for i in 0..40 {
        tree.unstaged.push(gitten_core::status::UnstagedEntry {
            path: gitten_core::status::PathBytes::from(
                format!("dir{i:02}/file{i:02}.txt").as_str(),
            ),
            change: gitten_core::status::Change::Modified,
            kind: gitten_core::status::Kind::File,
            submodule: Default::default(),
        });
    }
    let (shell, _repo, mut cx) = rail_window(cx, tree);

    let rail = cx.debug_bounds("workspace-sidebar").expect("no rail drawn");
    let at = rail.center();
    let wheel = |dy: f32| gpui::ScrollWheelEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(dy))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
    };
    let offset = |cx: &gpui::VisualTestContext| {
        shell.read_with(cx, |shell, _| {
            f32::from(
                shell
                    .workspace
                    .sidebar_scroll
                    .0
                    .borrow()
                    .base_handle
                    .offset()
                    .y,
            )
        })
    };

    // Away from you is negative: the rows walk down the document.
    cx.simulate_event(wheel(-90.0));
    assert_eq!(offset(&cx), -90.0, "the rail did not take the pixels");
    // Toward you is positive, and it walks back by the same pixels.
    cx.simulate_event(wheel(40.0));
    assert_eq!(
        offset(&cx),
        -50.0,
        "the rail's sign came from somewhere else"
    );
}

/// The rail's bar is drawn on the *list's* bounds — the widget paints its
/// track over the handle's viewport, not over its own box — so every pixel
/// the list leaves at the pane's right edge is a pixel of gap between the
/// thumb and the divider. Ten of them, once: the rail's gutter was the
/// container's padding and the bar rode the padding in with it. The
/// invariant is a width and not a screenshot — the list spans the pane, and
/// the rows keep the gutter it no longer spends.
#[gpui::test]
fn the_rails_bar_sits_on_the_panes_edge(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: gitten_core::status::PathBytes::from("a.txt"),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);

    let rail = cx.debug_bounds("workspace-sidebar").expect("no rail drawn");
    let (list, item) = shell.read_with(&cx, |shell, _| {
        let state = shell.workspace.sidebar_scroll.0.borrow();
        (
            state.base_handle.bounds(),
            state.last_item_size.expect("no row measured").item,
        )
    });
    assert_eq!(
        (list.left(), list.right()),
        (rail.left(), rail.right() - gpui::px(1.0)),
        "the rail's list stops short of the pane: the bar rides the list's \
         own bounds, so what it stops short by is a gap beside the divider"
    );
    assert_eq!(
        item.width,
        rail.size.width - gpui::px(21.0),
        "the rail's gutter is the rows' — the list is full width, not padded"
    );
}

/// A collapsed rail is a width of zero, not an absent child: the spring
/// stays mounted and settles at 0, leaving the centre flush with the
/// window's edge — and the same for the inspector on the right.
/// Expanding puts them both back. `reduce_motion` makes the spring's
/// settle immediate, so every bound read below is the end state.
#[gpui::test]
fn collapsing_the_rails_gives_their_width_to_the_centre(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);
    cx.update(|_, cx| cx.set_reduce_motion(true));

    let sidebar = cx.debug_bounds("workspace-sidebar").expect("no rail drawn");
    let inspector = cx
        .debug_bounds("workspace-inspector")
        .expect("no inspector drawn");
    let center = cx
        .debug_bounds("workspace-center")
        .expect("no centre drawn");
    assert_eq!(
        center.left(),
        sidebar.right(),
        "the centre starts at the rail"
    );
    assert_eq!(
        inspector.left(),
        center.right(),
        "the inspector starts at the centre"
    );

    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx)
    });
    cx.run_until_parked();
    let rail_w = cx
        .debug_bounds("workspace-sidebar")
        .map(|b| b.size.width)
        .unwrap_or(gpui::px(0.0));
    assert!(
        rail_w <= gpui::px(0.5),
        "a collapsed rail still has width {rail_w:?}"
    );
    let center = cx
        .debug_bounds("workspace-center")
        .expect("no centre drawn");
    assert_eq!(
        center.left(),
        gpui::px(0.0),
        "the centre did not take the rail's width"
    );

    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-inspector", cx)
    });
    cx.run_until_parked();
    let inspector_w = cx
        .debug_bounds("workspace-inspector")
        .map(|b| b.size.width)
        .unwrap_or(gpui::px(0.0));
    assert!(
        inspector_w <= gpui::px(0.5),
        "a collapsed inspector still has width {inspector_w:?}"
    );
    let center = cx
        .debug_bounds("workspace-center")
        .expect("no centre drawn");
    assert_eq!(
        center.right(),
        gpui::px(1200.0),
        "the centre did not take the inspector's width"
    );

    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx);
        shell.run_command("workspace.toggle-inspector", cx);
    });
    cx.run_until_parked();
    assert_eq!(
        cx.debug_bounds("workspace-sidebar").map(|b| b.size.width),
        Some(sidebar.size.width),
        "the rail did not come back at its width"
    );
    assert_eq!(
        cx.debug_bounds("workspace-inspector").map(|b| b.size.width),
        Some(inspector.size.width),
        "the inspector did not come back at its width"
    );
}

/// A collapse is a slide, not a cut: with motion on, the rail is still
/// in the tree the frame after its toggle — mid-shrink — while the flag
/// has already moved the semantics (the pane reads as undrawn, the
/// wheel is the centre's). The paint follows; the meaning does not wait.
#[gpui::test]
fn a_toggle_slides_the_rail_rather_than_dropping_it(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);
    let full = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .size
        .width;

    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx)
    });
    cx.run_until_parked();
    // The frame after the toggle still paints the rail — the spring has
    // barely stepped — while `pane_drawn` already answers false.
    let rail = cx
        .debug_bounds("workspace-sidebar")
        .expect("the rail left the tree mid-slide");
    assert!(
        rail.size.width > gpui::px(0.0),
        "a collapse cut the rail instead of sliding it"
    );
    shell.read_with(&cx, |shell, _| {
        assert!(
            !shell.pane_drawn("files"),
            "the flag moved before the paint"
        );
        assert!(
            rail.size.width <= full,
            "a collapsing rail grew: {:?} past {:?}",
            rail.size.width,
            full
        );
    });
}

/// The History destination has two rails and they collapse alone: the
/// timeline gives its width to the commit detail, and the outer rail's
/// collapse leaves the detail flush with the window's edge.
#[gpui::test]
fn the_history_destination_collapses_its_own_rails(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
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
            Screen::files(files, Generation::default(), "files"),
        );
        shell.run_command("workspace.history", cx);
    });
    let observed = shell.clone();
    let window = cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: Default::default(),
                    size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
                })),
                ..Default::default()
            },
            move |_, _| observed,
        )
        .unwrap()
    });
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    // Settled bounds, not mid-slide ones: the springs snap under
    // reduce_motion, so every measurement below is the end state.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    cx.run_until_parked();

    let detail = cx
        .debug_bounds("history-detail")
        .expect("no commit detail drawn");
    let timeline_w = shell.read_with(&cx, |shell, _| {
        workspace::list_bounds(&shell.workspace.history_scroll)
            .size
            .width
    });
    assert!(
        timeline_w > gpui::px(0.0),
        "the timeline was not drawn to collapse"
    );

    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-timeline", cx)
    });
    cx.run_until_parked();
    let grown = cx
        .debug_bounds("history-detail")
        .expect("no commit detail drawn");
    assert!(
        grown.size.width - detail.size.width >= timeline_w,
        "the detail did not take the timeline's width"
    );
    // The commits pane's rail went — the keyboard could not stay on it.
    shell.read_with(&cx, |shell, _| {
        assert_eq!(
            shell.spot,
            super::Spot::Main,
            "the keyboard stayed on a rail that is gone"
        );
    });

    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx)
    });
    cx.run_until_parked();
    let rail_w = cx
        .debug_bounds("workspace-sidebar")
        .map(|b| b.size.width)
        .unwrap_or(gpui::px(0.0));
    assert!(
        rail_w <= gpui::px(0.5),
        "a collapsed rail still has width {rail_w:?}"
    );
    let grown = cx
        .debug_bounds("history-detail")
        .expect("no commit detail drawn");
    assert_eq!(
        grown.left(),
        gpui::px(0.0),
        "the detail did not take the rail's width"
    );
}

/// A hidden rail cannot take a glance — and neither can one still
/// sliding out: the timeline's painted bounds stay behind on its
/// handle, and mid-slide its list still hit-tests, so the wheel picks
/// its region by the flag and not by whichever box still answers — the
/// same rule the destination check serves. The gesture the dead rail
/// cannot have is spent on the detail it is uncovering.
#[gpui::test]
fn a_collapsed_timeline_cannot_take_the_wheel(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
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
            Screen::files(files, Generation::default(), "files"),
        );
    });
    install_center(&shell, ONE_HUNK, cx);
    let observed = shell.clone();
    let window = cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: Default::default(),
                    size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
                })),
                ..Default::default()
            },
            move |_, _| observed,
        )
        .unwrap()
    });
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();
    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.history", cx)
    });
    cx.run_until_parked();

    // The rail's box while it stood — the stale answer the handle keeps.
    let at = shell
        .read_with(&cx, |shell, _| {
            workspace::list_bounds(&shell.workspace.history_scroll)
        })
        .center();
    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-timeline", cx)
    });
    cx.run_until_parked();
    shell.read_with(&cx, |shell, _| {
        assert!(
            shell.workspace.timeline_collapsed,
            "the toggle did not land"
        );
    });

    cx.simulate_event(gpui::ScrollWheelEvent {
        position: at,
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-45.0))),
        modifiers: Default::default(),
        touch_phase: gpui::TouchPhase::Moved,
    });
    let offset = shell.read_with(&cx, |shell, _| {
        f32::from(
            shell
                .workspace
                .history_scroll
                .0
                .borrow()
                .base_handle
                .offset()
                .y,
        )
    });
    assert_eq!(offset, 0.0, "a rail that is gone still took the wheel");
}

/// A rail's edge is a drag strip: grabbed inside its last pixels, the
/// rail follows the pointer — clamped to its floor and the half-window
/// cap — and the centre takes the difference. The override is the state
/// the draw reads, so the release ends the gesture and a later move
/// touches nothing.
#[gpui::test]
fn dragging_a_rails_edge_resizes_it(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);
    let edge = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .right();
    let grab = gpui::point(edge - gpui::px(2.0), gpui::px(400.0));

    cx.simulate_mouse_down(grab, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        gpui::point(edge + gpui::px(38.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(edge + gpui::px(38.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let w = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .size
        .width;
    assert_eq!(w, edge + gpui::px(40.0), "the rail did not follow the drag");
    assert_eq!(
        cx.debug_bounds("workspace-center")
            .expect("no centre drawn")
            .left(),
        edge + gpui::px(40.0),
        "the centre did not give the drag's width"
    );

    // Past the floor the rail clamps — it does not collapse.
    cx.simulate_mouse_down(
        gpui::point(edge + gpui::px(38.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        gpui::point(gpui::px(30.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(gpui::px(30.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let w = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .size
        .width;
    assert_eq!(
        w,
        gpui::px(workspace::SIDEBAR_MIN_W),
        "the rail did not stop at its floor"
    );

    // And the cap is the lesser of the rail's own and half the window.
    cx.simulate_mouse_down(
        gpui::point(
            gpui::px(workspace::SIDEBAR_MIN_W) - gpui::px(2.0),
            gpui::px(400.0),
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        gpui::point(gpui::px(5000.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(gpui::px(5000.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let w = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .size
        .width;
    assert_eq!(
        w,
        gpui::px(workspace::SIDEBAR_MAX_W),
        "the rail did not stop at its cap"
    );
    shell.read_with(&cx, |shell, _| {
        assert_eq!(
            shell.workspace.sidebar_w,
            Some(workspace::SIDEBAR_MAX_W),
            "the override did not keep the drag's width"
        );
        assert!(shell.rail_drag.is_none(), "the release left a drag live");
    });
}

/// The second click of a pair on an edge is not a drag: it hands the
/// rail back to the spec's rung, whatever width it was dragged to.
#[gpui::test]
fn a_double_click_on_the_edge_returns_the_rail_to_the_spec(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);
    let edge = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .right();
    let grab = gpui::point(edge - gpui::px(2.0), gpui::px(400.0));
    cx.simulate_mouse_down(grab, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        gpui::point(edge + gpui::px(40.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(edge + gpui::px(40.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    shell.read_with(&cx, |shell, _| {
        assert!(shell.workspace.sidebar_w.is_some(), "no drag landed");
    });

    // `click_count` is the platform's count, which the mouse helpers do
    // not simulate — the event is spelled whole instead. The edge stands
    // two pixels past the pointer's landing — the grab was inside it.
    let new_edge = edge + gpui::px(42.0);
    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: gpui::point(new_edge - gpui::px(2.0), gpui::px(400.0)),
        modifiers: Default::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.run_until_parked();
    shell.read_with(&cx, |shell, _| {
        assert_eq!(
            shell.workspace.sidebar_w, None,
            "a double-click left the drag's width"
        );
    });
    assert_eq!(
        cx.debug_bounds("workspace-sidebar")
            .expect("no rail drawn")
            .size
            .width,
        edge,
        "the rail did not return to the spec"
    );
}

/// The right rail's edge is its left: dragging the pointer left widens
/// it, and the window's edge never moves.
#[gpui::test]
fn the_inspector_grows_leftward_from_its_edge(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);
    let left = cx
        .debug_bounds("workspace-inspector")
        .expect("no inspector drawn")
        .left();
    let grab = gpui::point(left + gpui::px(2.0), gpui::px(400.0));
    cx.simulate_mouse_down(grab, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        gpui::point(left - gpui::px(38.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(left - gpui::px(38.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let inspector = cx
        .debug_bounds("workspace-inspector")
        .expect("no inspector drawn");
    assert_eq!(
        inspector.left(),
        left - gpui::px(40.0),
        "the inspector's edge did not follow the drag"
    );
    assert_eq!(
        inspector.right(),
        gpui::px(1200.0),
        "the inspector's window edge moved"
    );
    shell.read_with(&cx, |shell, _| {
        assert!(
            shell.workspace.inspector_w.is_some(),
            "the inspector kept no override"
        );
    });
}

/// The History destination's inner rail drags the same way — the
/// timeline's edge is `sidebar + timeline`, and the detail takes what
/// the drag gives back.
#[gpui::test]
fn the_timeline_resizes_the_same_way(cx: &mut TestAppContext) {
    let shell = commits_shell(cx);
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
            Screen::files(files, Generation::default(), "files"),
        );
        shell.run_command("workspace.history", cx);
    });
    let observed = shell.clone();
    let window = cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(config::Active(Rc::new(Host::new())));
        cx.open_window(
            gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: Default::default(),
                    size: gpui::size(gpui::px(1200.0), gpui::px(800.0)),
                })),
                ..Default::default()
            },
            move |_, _| observed,
        )
        .unwrap()
    });
    let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
    cx.run_until_parked();

    let edge = cx
        .debug_bounds("history-detail")
        .expect("no commit detail drawn")
        .left();
    let grab = gpui::point(edge - gpui::px(2.0), gpui::px(400.0));
    cx.simulate_mouse_down(grab, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        gpui::point(edge + gpui::px(50.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(edge + gpui::px(50.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let detail = cx
        .debug_bounds("history-detail")
        .expect("no commit detail drawn");
    assert_eq!(
        detail.left(),
        edge + gpui::px(52.0),
        "the timeline's edge did not follow the drag"
    );
    shell.read_with(&cx, |shell, _| {
        assert!(
            shell.workspace.timeline_w.is_some(),
            "the timeline kept no override"
        );
    });
}

/// A dragged width is the rail's resting width: collapsing slides to
/// zero and re-opening lands back on the override, not the rung.
#[gpui::test]
fn a_resized_width_survives_its_rails_collapse(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let edge = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .right();
    let grab = gpui::point(edge - gpui::px(2.0), gpui::px(400.0));
    cx.simulate_mouse_down(grab, gpui::MouseButton::Left, gpui::Modifiers::none());
    cx.simulate_mouse_move(
        gpui::point(edge + gpui::px(40.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(edge + gpui::px(40.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );

    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx)
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("workspace-sidebar")
            .map(|b| b.size.width)
            .unwrap_or(gpui::px(0.0))
            <= gpui::px(0.5),
        "a collapsed rail still has width"
    );
    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx)
    });
    cx.run_until_parked();
    // Grabbed two pixels inside the edge, the pointer's travel is the
    // rail's growth: +40 lands on +42.
    assert_eq!(
        cx.debug_bounds("workspace-sidebar")
            .expect("no rail drawn")
            .size
            .width,
        edge + gpui::px(42.0),
        "re-opening lost the dragged width"
    );
}

/// A rail that is gone grabs nothing: the edge strip dies with the flag,
/// so a press where the rail's border was does not start a drag — and
/// cannot resurrect the rail by width.
#[gpui::test]
fn a_collapsed_rails_edge_does_not_grab(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, _repo, mut cx) = rail_window(cx, tree);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    let edge = cx
        .debug_bounds("workspace-sidebar")
        .expect("no rail drawn")
        .right();
    shell.update(&mut cx, |shell, cx| {
        shell.run_command("workspace.toggle-sidebar", cx)
    });
    cx.run_until_parked();

    cx.simulate_mouse_down(
        gpui::point(edge - gpui::px(2.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        gpui::point(edge + gpui::px(80.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(edge + gpui::px(80.0), gpui::px(400.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    shell.read_with(&cx, |shell, _| {
        assert!(
            shell.rail_drag.is_none(),
            "a dead rail's edge started a drag"
        );
        assert_eq!(
            shell.workspace.sidebar_w, None,
            "a dead rail's edge set a width"
        );
    });
}

/// The diff's own rule is a drag edge like the rails': the probe owns
/// the gesture, the workspace keeps the fraction, and the strip follows
/// the pointer. The centre has to be in the two-column layout first —
/// `s` cycles it, through the same command the key reaches.
#[gpui::test]
fn the_splits_rule_follows_a_drag(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, repo, mut cx) = rail_window(cx, tree);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    center_diff(&shell, &repo, &mut cx);
    shell.update(&mut cx, |shell, cx| {
        shell.set_spot(super::Spot::Main, cx);
        shell.run_command("diff.cycle-layout", cx);
    });
    settle_center(&mut cx);

    let strip = cx
        .debug_bounds("split-edge")
        .expect("no rule strip in a two-column diff");
    let at = strip.left() + strip.size.width * 0.5;
    let mid = strip.top() + strip.size.height * 0.5;
    cx.simulate_mouse_down(
        gpui::point(at, mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        gpui::point(at + gpui::px(60.0), mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(at + gpui::px(60.0), mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );

    let moved = cx.debug_bounds("split-edge").expect("rule strip gone");
    assert!(
        f32::from(moved.left()) - f32::from(strip.left()) > 40.0,
        "the rule did not follow the drag"
    );
    shell.read_with(&cx, |shell, _| {
        assert!(
            shell.workspace.split_fraction > crate::views::split::SPLIT_HALF,
            "the drag kept no fraction"
        );
    });
}

/// The fraction is the view's, not the renderer's: a layout cycle builds
/// a fresh `SplitRows`, and the rule lands where the pointer left it
/// rather than back in the middle.
#[gpui::test]
fn a_dragged_rule_survives_a_layout_cycle(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, repo, mut cx) = rail_window(cx, tree);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    center_diff(&shell, &repo, &mut cx);
    shell.update(&mut cx, |shell, cx| {
        shell.set_spot(super::Spot::Main, cx);
        shell.run_command("diff.cycle-layout", cx);
    });
    settle_center(&mut cx);

    let strip = cx.debug_bounds("split-edge").expect("no rule strip");
    let at = strip.left() + strip.size.width * 0.5;
    let mid = strip.top() + strip.size.height * 0.5;
    cx.simulate_mouse_down(
        gpui::point(at, mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        gpui::point(at + gpui::px(80.0), mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(at + gpui::px(80.0), mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let dragged = cx
        .debug_bounds("split-edge")
        .expect("rule strip gone")
        .left();
    assert!(
        dragged > strip.left(),
        "the drag did not move the rule — the rest proves nothing"
    );

    // Away and back: the one-column layout draws no rule at all, and the
    // two-column one returns to the dragged stand.
    shell.update(&mut cx, |shell, cx| {
        shell.run_command("diff.cycle-layout", cx)
    });
    settle_center(&mut cx);
    assert!(
        cx.debug_bounds("split-edge").is_none(),
        "a one-column presentation still draws a rule strip"
    );
    shell.update(&mut cx, |shell, cx| {
        shell.run_command("diff.cycle-layout", cx)
    });
    settle_center(&mut cx);
    assert_eq!(
        cx.debug_bounds("split-edge")
            .expect("no rule strip back")
            .left(),
        dragged,
        "a layout cycle forgot the dragged rule"
    );
}

/// The same reset the rails get: two clicks on the rule hand it back to
/// the middle.
#[gpui::test]
fn a_double_click_on_the_rule_returns_it_to_the_middle(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, repo, mut cx) = rail_window(cx, tree);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    center_diff(&shell, &repo, &mut cx);
    shell.update(&mut cx, |shell, cx| {
        shell.set_spot(super::Spot::Main, cx);
        shell.run_command("diff.cycle-layout", cx);
    });
    settle_center(&mut cx);

    let strip = cx.debug_bounds("split-edge").expect("no rule strip");
    let at = strip.left() + strip.size.width * 0.5;
    let mid = strip.top() + strip.size.height * 0.5;
    cx.simulate_mouse_down(
        gpui::point(at, mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_move(
        gpui::point(at + gpui::px(80.0), mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(at + gpui::px(80.0), mid),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    let dragged = cx.debug_bounds("split-edge").unwrap().left();
    assert!(dragged > strip.left(), "the drag did not move the rule");

    cx.simulate_event(gpui::MouseDownEvent {
        button: gpui::MouseButton::Left,
        position: gpui::point(dragged + gpui::px(2.0), mid),
        modifiers: Default::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.run_until_parked();
    shell.read_with(&cx, |shell, _| {
        assert_eq!(
            shell.workspace.split_fraction,
            crate::views::split::SPLIT_HALF,
            "a double-click did not return the rule to the middle"
        );
    });
}

/// One column means no rule: a press in the middle of a unified diff is
/// a selection's business, not the probe's.
#[gpui::test]
fn a_one_column_layout_has_no_rule_to_grab(cx: &mut TestAppContext) {
    let mut tree = Status::default();
    tree.unstaged.push(gitten_core::status::UnstagedEntry {
        path: "a.txt".into(),
        change: gitten_core::status::Change::Modified,
        kind: gitten_core::status::Kind::File,
        submodule: Default::default(),
    });
    let (shell, repo, mut cx) = rail_window(cx, tree);
    cx.update(|_, cx| cx.set_reduce_motion(true));
    center_diff(&shell, &repo, &mut cx);
    assert!(
        cx.debug_bounds("split-edge").is_none(),
        "the unified layout still draws a rule strip"
    );
    let center = cx
        .debug_bounds("workspace-center")
        .expect("no centre drawn");
    cx.simulate_mouse_down(
        gpui::point(
            center.left() + center.size.width * 0.5,
            center.top() + gpui::px(120.0),
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    cx.simulate_mouse_up(
        gpui::point(
            center.left() + center.size.width * 0.5,
            center.top() + gpui::px(120.0),
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::none(),
    );
    shell.read_with(&cx, |shell, _| {
        assert!(
            shell.rail_drag.is_none(),
            "a click in a one-column diff started a drag"
        );
    });
}
