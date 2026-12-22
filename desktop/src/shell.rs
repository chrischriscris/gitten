//! The frame every screen sits in: the sidebar, the header, the screen's
//! body, and the notice toast.
//!
//! A screen supplies two things (see [`crate::screens`]): what its header
//! carries after the view switch, and its body. The shell owns everything
//! around them, so switching screens never moves the chrome.

use gitten_core::operation::Operation;
use rune::{Cx, El, Tx, col, row};

use crate::screens;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button};

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    // The motion knob, every commit: off forces Rune's reduced motion,
    // full lifts it, and system does not override the host's own
    // preference at all. What Rune then covers — flights, animated
    // sizes, frame glides, growth — is its reduced-motion implementation;
    // the window adds no travel of its own on top of it.
    match s.host.motion {
        gitten_core::view::Motion::Off => cx.reduced_motion(true),
        gitten_core::view::Motion::Full => cx.reduced_motion(false),
        gitten_core::view::Motion::System => {}
    }
    // Review's mark runs on app-driven timing, decided in a key handler
    // that has no `Cx` to ask; it reads this commit's answer instead.
    s.review.set_reduced_motion(cx.is_reduced_motion());
    s.pills.measure(cx.is_reduced_motion(), |control, slot| {
        cx.layout_in(control, slot)
    });
    let leading = cx.chrome_insets().leading.max(t::TITLEBAR_LEADING);
    s.sidebar.leading.set(leading);
    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(t::bg())
        .on_window_focus(|s: &mut State, focused, tx: &mut Tx| s.focus_changed(focused, tx));
    root = crate::repos::droppable(root);
    // A popover mounts before the sidebar or header that holds its anchor,
    // so Rune lifts it above what is painted after them.
    if crate::desks::is_open(s) {
        root = root.child(crate::desks::backdrop());
        if let Some(picker) = crate::desks::overlay(s) {
            root = root.child(picker);
        }
    }
    if crate::repos::is_open(s) {
        root = root
            .child(crate::repos::backdrop())
            .child(crate::repos::overlay(s));
    }
    if crate::palette::is_open(s) {
        root = root
            .child(crate::palette::backdrop())
            .child(crate::palette::overlay(s));
    }
    if s.screen == Screen::Review {
        root = screens::review::base_overlay(root, &s.review);
    }
    if matches!(s.screen, Screen::Review | Screen::Changes) {
        root = crate::diff::overlay(root, s);
    }
    let mut page = col()
        .key("page")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(screens::strip(s));
    if let Some(operation) = s.operation.filter(|_| Screen::VIEWS.contains(&s.screen)) {
        page = page.child(operation_bar(operation));
    }
    page = page.child(screens::body(s).grow(1.0).min_h(0.0));
    let mut frame = row().key("frame").w_full().grow(1.0).min_h(0.0);
    if s.project.is_some() {
        frame = frame.child(crate::sidebar::view(s));
    }
    root = root.child(frame.child(page));
    if let Some(notice) = &s.notice {
        root = root.child(crate::notice::view(notice));
    }
    root
}

/// The band under the header while a merge, rebase, cherry-pick or revert is
/// unfinished: what it waits for, and the ways out of it.
fn operation_bar(operation: Operation) -> El {
    let word = operation.kind.word();
    let left = match operation.conflicts {
        0 => "no conflicts left".to_string(),
        n => format!("{} left", ui::count(n, "conflict")),
    };
    let act = |key: &str, label: &str, command: &'static str| {
        Button::new(key, label)
            .build()
            .on_press(move |s: &mut State, tx: &mut Tx| crate::desks::command(s, command, tx))
    };
    let go_on = Button::new("operation-continue", "Continue").primary();
    row()
        .key("operation-bar")
        .w_full()
        .h(t::STRIP_H)
        .shrink_by(0.0)
        .px(16.0)
        .gap(8.0)
        .items_center()
        .fill(t::warn_well())
        .border_sides([0.0, 0.0, 1.0, 0.0], t::warn_line())
        .child(ui::dot(t::warn(), 7.0))
        .child(ui::words(
            format!("{}{} in progress", word[..1].to_uppercase(), &word[1..]),
            t::ui_strong(),
            t::text_strong(),
        ))
        .child(ui::muted(left))
        .child(ui::spring())
        .child(act("operation-abort", "Abort", "operation.abort"))
        .children(
            operation
                .can_skip()
                .then(|| act("operation-skip", "Skip commit", "operation.skip")),
        )
        .child(match operation.conflicts {
            0 => go_on.build().on_press(|s: &mut State, _tx: &mut Tx| {
                crate::notice::run(s, "operation.continue")
            }),
            _ => go_on.unavailable("Unresolved conflicts").build(),
        })
}

/// The header: which worktree this is, and the view switch. A screen chains
/// its own items onto it. While the sidebar is hidden it starts past the
/// window's own controls, with the button that brings the sidebar back.
pub fn strip(s: &State) -> El {
    let mut strip = row()
        .key("strip")
        .w_full()
        .h(t::TITLEBAR_H)
        .shrink_by(0.0)
        .pr(12.0)
        .gap(12.0)
        .items_center()
        .fill(t::strip())
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .window_drag();
    if s.project.is_none() {
        return strip
            .pl(s.sidebar.leading.get())
            .child(ui::spring())
            .child(crate::sidebar::settings(s));
    }
    if crate::sidebar::shows(s) {
        strip = strip.pl(16.0);
    } else {
        strip = strip
            .pl(s.sidebar.leading.get())
            .child(crate::sidebar::toggle(s));
    }
    strip.child(place(s)).child(view_switch(s))
}

/// The repository and the branch checked out here.
fn place(s: &State) -> El {
    let project = s.project.as_ref().map_or("", |p| p.name.as_str());
    let branch = crate::sidebar::here_name(s);
    row()
        .key("place")
        .min_w(40.0)
        .shrink_by(1.0)
        .gap(6.0)
        .items_center()
        .child(ui::words(project.to_string(), t::title_quiet(), t::muted()).shrink_by(0.0))
        .child(ui::words("/", t::title_quiet(), t::faint()).shrink_by(0.0))
        .child(
            ui::words(branch.to_string(), t::title(), t::text_strong())
                .min_w(0.0)
                .truncate(),
        )
}

/// The Changes / Review / History switch. On a screen that is none of them,
/// the way back to each.
fn view_switch(s: &State) -> El {
    let segments = ["Changes", "Review", "History"].map(ui::Segment::new);
    ui::Segmented::new("views", segments.into(), s.screen.view_index())
        .build(&s.pills, |s, i, _| s.show(Screen::VIEWS[i]))
}
