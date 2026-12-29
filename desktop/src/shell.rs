//! The frame every screen sits in: the sidebar, the header, the screen's
//! body, and the notice toast.
//!
//! A screen supplies two things (see [`crate::screens`]): what its header
//! carries after the view switch, and its body. The shell owns everything
//! around them, so switching screens never moves the chrome.

use gitten_core::operation::Operation;
use gitten_core::refs;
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
    if crate::order::is_open(s) {
        root = root.children(crate::order::menu(s));
    }
    root = root.children(screens::preview::overlay(s));
    if s.screen == Screen::Review {
        root = screens::review::menus(root, &s.review);
    }
    let mut page = col()
        .key("page")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(screens::strip(s));
    page = page.child(screens::body(s).grow(1.0).min_h(0.0));
    let mut frame = row().key("frame").w_full().grow(1.0).min_h(0.0);
    if s.project.is_some() {
        frame = frame.child(crate::sidebar::view(s));
    }
    root = root.child(frame.child(page));
    if let Some(notice) = &s.notice
        && !Screen::VIEWS.contains(&s.screen)
        && s.screen != Screen::Branches
    {
        root = root.child(crate::notice::placed(notice));
    }
    root
}

/// The main column of a view: its scroll, and floating over the end of it
/// what the page is for (`dock`) under whatever the window has to say. An
/// unfinished merge or rebase comes before anything else that could be done
/// there.
pub fn page(s: &State, key: &str, view: El, dock: Option<El>) -> El {
    let dock = match s.operation {
        Some(operation) => Some(operation_box(operation)),
        None => dock,
    };
    let fade = dock.is_some();
    let notice = s.notice.as_ref().map(crate::notice::view);
    ui::docked(key, view, fade, notice.into_iter().chain(dock).collect())
}

/// An unfinished merge, rebase, cherry-pick or revert: how far it got, what
/// it waits for, and the ways out of it.
fn operation_box(operation: Operation) -> El {
    let word = operation.kind.word();
    let title = format!("{}{}", word[..1].to_uppercase(), &word[1..]);
    let mut sub = row().gap(5.0).items_center();
    if let Some((at, of)) = operation.steps {
        sub = sub.child(ui::muted(format!("{at} of {of} commits ·")));
    }
    sub = sub.child(match operation.conflicts {
        0 => ui::muted("no conflicts left"),
        n => ui::words(ui::count(n, "conflict"), t::caption(), t::warn()),
    });
    let act = |key: &str, label: &str, command: &'static str, ghost: bool| {
        let button = Button::new(key, label);
        let button = if ghost { button.ghost() } else { button };
        button
            .build()
            .on_press(move |s: &mut State, tx: &mut Tx| crate::desks::command(s, command, tx))
    };
    let go_on = Button::new("operation-continue", "Continue").primary();
    ui::dock_box("operation").child(
        row()
            .w_full()
            .pl(18.0)
            .pr(12.0)
            .py(12.0)
            .gap(8.0)
            .items_center()
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .gap(3.0)
                    .child(ui::words(title, t::ui_strong(), t::text_strong()))
                    .child(sub),
            )
            .child(act("operation-abort", "Abort", "operation.abort", true))
            .children(
                operation
                    .can_skip()
                    .then(|| act("operation-skip", "Skip commit", "operation.skip", false)),
            )
            .child(match operation.conflicts {
                0 => go_on.build().on_press(|s: &mut State, _tx: &mut Tx| {
                    crate::notice::run(s, "operation.continue")
                }),
                _ => go_on.unavailable("Unresolved conflicts").build(),
            }),
    )
}

/// The header: which worktree this is, the view switch, and for a view how
/// its diffs are laid out and Push. A screen chains its own items onto it.
/// While the sidebar is hidden it starts past the window's own controls,
/// with the button that brings the sidebar back.
pub fn strip(s: &State) -> El {
    let mut strip = row()
        .key("strip")
        .w_full()
        .h(t::TITLEBAR_H)
        .shrink_by(0.0)
        .pr(12.0)
        .gap(12.0)
        .items_center()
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
    let strip = strip.child(place(s));
    if s.screen == Screen::Branches {
        return strip;
    }
    let strip = strip.child(view_switch(s));
    if !Screen::VIEWS.contains(&s.screen) {
        return strip;
    }
    let diffs = s.screen != Screen::History || s.history.shows_file();
    strip
        .child(ui::spring())
        .children(diffs.then(|| crate::diff::layout_button(s)))
        .child(push(s))
}

/// Push, with how much there is to. Its popover says what.
fn push(s: &State) -> El {
    use screens::preview::{self, Kind};
    let upstream = s.head_branch().map(|b| b.upstream.as_ref());
    let ahead = upstream.flatten().and_then(|up| up.ahead);
    let button = Button::new("push", "Push");
    let button = match ahead {
        Some(n) if n > 0 => button.detail(refs::ahead_text(n)),
        _ => button,
    };
    let why = match upstream {
        None if s.answered("branches") => Some("No branch"),
        None => Some("Loading"),
        Some(Some(_)) if ahead == Some(0) => Some("Nothing to push"),
        _ if s.operation.is_some() => Some("Unfinished operation"),
        _ => None,
    };
    if let Some(why) = why {
        return button.unavailable(why).build();
    }
    preview::wire(
        button
            .halo(preview::is_open(s, Kind::Push))
            .build()
            .help_keys(["⇧⌘P"])
            .on_press(|s: &mut State, _tx: &mut Tx| preview::start(s, Kind::Push)),
        Kind::Push,
    )
}

/// The repository, which leads to its page, and the branch checked out here.
fn place(s: &State) -> El {
    let (project, branch) = match s.screen {
        Screen::Branches => screens::branches::heading(s),
        _ => (
            s.project.as_ref().map_or(String::new(), |p| p.name.clone()),
            crate::sidebar::here_name(s).to_string(),
        ),
    };
    let project = ui::words(project, t::place(), t::muted())
        .key("place-project")
        .shrink_by(0.0);
    let project = match &s.project {
        Some(p) if s.screen != Screen::Branches => {
            let root = p.root.clone();
            project
                .px(4.0)
                .radius(t::RADIUS_TAG)
                .hover_fill(t::row_on())
                .focusable(true)
                .focus_ring(2.0, 2.0, t::accent())
                .help("Branches")
                .on_press(move |s: &mut State, _: &mut Tx| screens::branches::open(s, &root))
        }
        _ => project.px(4.0),
    };
    row()
        .key("place")
        .min_w(40.0)
        .shrink_by(1.0)
        .gap(9.0)
        .items_center()
        .child(project)
        .child(ui::words("/", t::place(), t::muted()).shrink_by(0.0))
        .child(
            ui::words(branch, t::place_strong(), t::text_strong())
                .min_w(0.0)
                .truncate(),
        )
}

/// The Changes / Review / History switch, with what waits behind each. On a
/// screen that is none of them, the way back to each.
fn view_switch(s: &State) -> El {
    let segments = vec![
        ui::Segment::new("Changes").count(s.changed_files().unwrap_or(0)),
        ui::Segment::new("Review").count(s.review.unreviewed(s.host.review_mark)),
        ui::Segment::new("History"),
    ];
    ui::Segmented::new("views", segments, s.screen.view_index())
        .build(&s.pills, |s, i, _| s.show(Screen::VIEWS[i]))
}
