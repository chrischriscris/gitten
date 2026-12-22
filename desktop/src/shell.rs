//! The frame every screen sits in: the title bar with the desk tabs, the
//! view strip, the screen's body, and the notice toast.
//!
//! A screen supplies two things (see [`crate::screens`]): what its strip
//! carries after the view switch, and its body. The shell owns everything
//! around them, so switching screens never moves the chrome.

use gitten_core::operation::Operation;
use rune::{Anim, Cx, El, Transition, Tx, col, el, icon, row};

use crate::screens;
use crate::state::{DeskKind, Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, ICON_CLOSE, ICON_MAP, ICON_OPERATIONS, ICON_PLUS};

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
    let leading = cx.chrome_insets().leading.max(t::TITLEBAR_LEADING);
    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(t::bg())
        .on_window_focus(|s: &mut State, focused, tx: &mut Tx| s.focus_changed(focused, tx));
    // The picker mounts before the titlebar that holds its anchor, so Rune
    // lifts the anchored overlay above the body painted after the strip.
    if crate::desks::is_open(s) {
        root = root.child(crate::desks::backdrop());
        if let Some(picker) = crate::desks::overlay(s) {
            root = root.child(picker);
        }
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
    root = root.child(titlebar(s, leading, cx));
    if let Some(strip) = screens::strip(s) {
        root = root.child(strip);
    }
    if let Some(operation) = s.operation.filter(|_| Screen::VIEWS.contains(&s.screen)) {
        root = root.child(operation_bar(operation));
    }
    root = root.child(screens::body(s).grow(1.0).min_h(0.0));
    if let Some(notice) = &s.notice {
        root = root.child(crate::notice::view(notice));
    }
    root
}

/// The title bar: room for the window's own controls, the open desk tabs
/// and `+`, the two cross-desk screens and Go to.
fn titlebar(s: &State, leading: f32, cx: &Cx<State>) -> El {
    let open = s.opened.tabs();
    let multiple = open.len() > 1;
    let mut tabs = row().key("desk-tabs").gap(2.0).min_w(0.0).items_center();
    pill(s, cx, &mut tabs);
    for (i, path) in open.iter().enumerate() {
        let Some(desk_index) = s.desks.iter().position(|d| d.raw_path == *path) else {
            continue;
        };
        let desk = &s.desks[desk_index];
        let on = desk.here && Screen::VIEWS.contains(&s.screen);
        let mark = match desk.kind {
            DeskKind::Trunk => ui::dot(t::neutral(), 7.0),
            DeskKind::Mine => ui::dot(t::accent(), 7.0),
            DeskKind::Agent => ui::ring(t::ai(), 7.0),
        };
        // Every tab keeps the room its close button and count take, shown
        // or not, so nothing moves when the selection or the pointer does:
        // only their opacity changes.
        let hovered = s.hovered_desk.as_deref() == Some(path.as_slice());
        let shown_close = desk.here || hovered;
        // The tab paints no fill of its own: the strip has one, the pill.
        // The pointer brightens the name and shows the close button.
        let hover_path = path.clone();
        // No `matched` on the tab itself: the pill is the strip's own
        // element (`pill` below), and a matched tab would fly its whole
        // subtree as a scaled snapshot of its old frame whenever it changed
        // parent or slot. The tab's real motion — a neighbour closing, its
        // name rolling — is its frame changing in place, which `GLIDE`
        // springs. No press scale either: a tab never moves under the
        // pill. `mount_whole`: a tab that opens mounts whole, label and
        // all, so the label's rename entrance below never plays on an open
        // — only on a name change inside a tab already there.
        let mut tab = row()
            .key(format!("desk:{}", String::from_utf8_lossy(path)))
            .mount_whole()
            .frame_motion(t::motion::GLIDE)
            .transition(
                Transition::scale(0.96)
                    .combined(Transition::offset(0.0, -4.0))
                    .combined(Transition::opacity()),
            )
            .transition_motion(t::motion::OPEN, t::motion::CLOSE)
            .h(t::TAB_H)
            .pl(12.0)
            .pr(if multiple { t::TAB_CLOSE_PAD } else { 12.0 })
            .items_center()
            // A longer name lands before the width has glided out to it:
            // cut at the tab, or it would run over the next one.
            .clip_x()
            .radius(t::TAB_PILL_RADIUS)
            .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
            .hover_group()
            .focusable(true)
            // Inset, unlike the kit's outside ring: `desk-tabs` is clip_x'd
            // at its own edges, so an outside ring would be cut at the
            // first and last tab.
            .focus_ring(2.0, -2.0, t::accent())
            .on_hover_change(move |s: &mut State, inside, tx: &mut Tx| {
                let changed = if inside {
                    if s.hovered_desk.as_deref() == Some(hover_path.as_slice()) {
                        false
                    } else {
                        s.hovered_desk = Some(hover_path.clone());
                        true
                    }
                } else if s.hovered_desk.as_deref() == Some(hover_path.as_slice()) {
                    s.hovered_desk = None;
                    true
                } else {
                    false
                };
                if changed {
                    tx.animated();
                }
            });
        // Keyed by what it is: unkeyed siblings are reconciled by index,
        // and anything inserted among them once shifted the content one
        // slot — Rune exited the old copy and entered a new one over it,
        // the doubled label.
        let label_color = if on { t::text_strong() } else { t::idle() };
        // The name is keyed by the name itself, so a checkout that
        // renames the desk exits the old label (at once — the roll's old
        // half is the ghost below, out of layout) and enters the new one
        // rising from `TAB_RENAME_Y` below, fading in: with the ghost
        // the two are never both fully opaque, and the tab's width
        // glides to the new name's on `GLIDE`. A name that does not
        // change keeps its key, so switching, opening and launching
        // never replay it (and `mount_whole` covers the open).
        let mut content = row()
            .key("desk-content")
            .gap(t::TAB_CLOSE_GAP)
            .items_center()
            .child(mark)
            .child(
                ui::words(desk.name.clone(), t::ui(), label_color)
                    .group_color(if on { t::text_strong() } else { t::text() })
                    .key(format!("desk-name:{}", desk.name))
                    .transition(
                        Transition::offset(0.0, t::motion::TAB_RENAME_Y)
                            .combined(Transition::opacity()),
                    )
                    .transition_motion(t::motion::TAB_RENAME, Anim::INSTANT),
            );
        // The count shows on this window's desk; the others hold its room.
        if let Some(changed) = s.desk_changed(desk).filter(|&n| n > 0) {
            content = content.child(
                el().opacity(if desk.here { 1.0 } else { 0.0 })
                    .opacity_motion(t::motion::TAB_FADE)
                    .child(ui::bubble(changed.to_string(), t::key_text())),
            );
        }
        tab = tab.child(content);
        if multiple {
            let close_path = path.clone();
            let mut close = el()
                .key(format!("desk-close-{i}"))
                .label(format!("Close {}", desk.name))
                .size(t::TAB_CLOSE_W, t::TAB_CLOSE_W)
                .items_center()
                .justify_center()
                .radius(t::RADIUS_KEY)
                .ml(t::TAB_CLOSE_GAP)
                .opacity(if shown_close { 1.0 } else { 0.0 })
                .opacity_motion(t::motion::TAB_FADE)
                .child(
                    icon(&ICON_CLOSE, 10.0)
                        .color(t::muted())
                        .group_color(t::text()),
                );
            // Unseen, it is not a button either.
            if shown_close {
                close =
                    close
                        .hover_fill(t::row_on())
                        .on_press(move |s: &mut State, tx: &mut Tx| {
                            tx.color_motion(t::motion::EASE);
                            s.close_desk(&close_path)
                        });
            }
            tab = tab.child(close);
        }
        if let Some(g) = s.renames.iter().find(|g| g.path == *path) {
            tab = tab.child(rename_ghost(g, label_color));
        }
        tabs = tabs.child(tab.on_press(move |s: &mut State, tx: &mut Tx| {
            // The label's colour flips idle <-> strong with the desk, on
            // the close button's beat. The poll flies the pill.
            tx.color_motion(t::motion::TAB_FADE);
            tx.request_poll();
            s.switch_desk(desk_index)
        }));
    }
    let mut add = row()
        .key("desks-add")
        // Follows the last tab sideways when one opens or closes.
        .frame_motion(t::motion::GLIDE)
        .label("Open a worktree as a tab")
        .h(t::TAB_H)
        .min_w(26.0)
        .px(6.0)
        .gap(4.0)
        .items_center()
        .justify_center()
        .radius(t::RADIUS_CONTROL)
        .focusable(true)
        .focus_ring(2.0, 1.0, t::accent())
        .hover_fill(t::row_on())
        .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
        .press_scale(t::motion::PRESS_SCALE)
        .token_press_motion(t::motion::PRESS, t::motion::RELEASE)
        .on_press(|s: &mut State, tx: &mut Tx| crate::desks::toggle(s, tx))
        .child(icon(&ICON_PLUS, 14.0).color(t::idle()));
    if s.desk_badge > 0 {
        add = add.child(ui::bubble(s.desk_badge.to_string(), t::key_text()));
    }
    let desk_strip = row()
        .key("desk-strip")
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .items_center()
        .child(tabs.min_w(0.0).shrink_by(1.0).clip_x())
        .child(add.shrink_by(0.0));
    row()
        .key("titlebar")
        .w_full()
        .h(t::TITLEBAR_H)
        .pl(leading)
        .pr(12.0)
        .gap(4.0)
        .items_center()
        .fill(t::titlebar())
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .window_drag()
        .child(desk_strip)
        .child(
            ui::icon_button("open-map", &ICON_MAP, s.screen == Screen::Map)
                .help("Map")
                .on_press(|s: &mut State, tx: &mut Tx| {
                    tx.color_motion(t::motion::EASE);
                    s.show(Screen::Map)
                }),
        )
        .child(
            ui::icon_button(
                "open-operations",
                &ICON_OPERATIONS,
                s.screen == Screen::Operations,
            )
            .help("Operations")
            .on_press(|s: &mut State, tx: &mut Tx| {
                tx.color_motion(t::motion::EASE);
                s.show(Screen::Operations)
            }),
        )
        .child(
            ui::icon_button(
                "open-settings",
                &ui::ICON_GEAR,
                s.screen == Screen::Settings,
            )
            .help("Settings")
            .on_press(|s: &mut State, tx: &mut Tx| {
                tx.color_motion(t::motion::EASE);
                crate::screens::settings::open(s, tx);
            }),
        )
        .child(ui::goto_field())
}

/// One pill for the selected desk, in the strip and behind every tab, so
/// it never mounts or unmounts on a switch. Its outline is built as it
/// paints, from the selected tab as presented and the four offsets the
/// flight keeps on unseen markers (`pill.rs`). No pill on a window-global
/// screen.
fn pill(s: &State, cx: &Cx<State>, tabs: &mut El) {
    let desk = s.desks.iter().find(|d| d.here);
    let Some(desk) = desk.filter(|_| Screen::VIEWS.contains(&s.screen)) else {
        s.tab_pill.hide();
        return;
    };
    let tab_key = format!("desk:{}", String::from_utf8_lossy(&desk.raw_path));
    let rect = cx.layout_in("desk-strip", &tab_key);
    let tab_key = s.tab_pill.aim(&tab_key, rect, cx.is_reduced_motion());
    const MARKS: [&str; 4] = [
        "pill-left",
        "pill-left-slow",
        "pill-right",
        "pill-right-slow",
    ];
    let mut row = std::mem::replace(tabs, el());
    for (key, live) in MARKS.iter().zip(s.tab_pill.live()) {
        row = row.child(
            el().key(*key)
                .absolute(0.0, 0.0)
                .size(1.0, 1.0)
                .live_offset(live),
        );
    }
    let color = t::on();
    let [a, b, c, d] = MARKS.map(String::from);
    *tabs = row.child(
        el().key("desk-pill")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .paint_order(-1)
            .shape_between([tab_key, a, b, c, d], move |rects, shape| {
                let Some([tab, marks @ ..]) = rects else {
                    return shape;
                };
                let (left, right, lag_left, lag_right) =
                    crate::pill::edges(tab[0], tab[0] + tab[2], marks.map(|m| m[0]));
                let rect = [left, tab[1], right - left, tab[3]];
                let path = crate::pill::outline(rect, t::TAB_PILL_RADIUS, lag_left, lag_right);
                shape.fill_path(&path, color)
            }),
    );
}

/// The old name of a renamed desk, rolling away: drawn where the name
/// sits, out of layout, clipped to the tab so the rise never paints
/// outside it. It mounts whole at rest for one frame, then slides up
/// `TAB_RENAME_Y` and fades on the rename curves while the new name
/// rises under it. The poll retires it when the beat ends.
fn rename_ghost(g: &crate::state::DeskRename, color: rune::Color) -> El {
    el().key("desk-rename-ghost")
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .clip_rounded(t::TAB_PILL_RADIUS)
        .child(
            row()
                .key("desk-rename-words")
                .absolute(t::TAB_LABEL_X, 0.0)
                .h_full()
                .items_center()
                .offset(
                    0.0,
                    if g.going {
                        -t::motion::TAB_RENAME_Y
                    } else {
                        0.0
                    },
                )
                .offset_motion(t::motion::TAB_RENAME)
                .opacity(if g.going { 0.0 } else { 1.0 })
                .opacity_motion(t::motion::TAB_RENAME_OPACITY)
                .child(ui::words(g.old.clone(), t::ui(), color)),
        )
}

/// The band under the strip while a merge, rebase, cherry-pick or revert is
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

/// The strip under the title bar, opened with the view switch: a screen
/// chains its own items onto it. `ai` tints it for an agent's desk.
pub fn strip(s: &State, ai: bool) -> El {
    strip_led(s, ai, None)
}

/// The strip, with an optional control set ahead of the view switch.
pub fn strip_led(s: &State, ai: bool, lead: Option<El>) -> El {
    let strip = row()
        .key("strip")
        .w_full()
        .h(t::STRIP_H)
        .px(16.0)
        .gap(14.0)
        .items_center()
        .fill(if ai { t::strip_ai() } else { t::strip() })
        .border_sides(
            [0.0, 0.0, 1.0, 0.0],
            if ai { t::ai_line() } else { t::line() },
        );
    let strip = match lead {
        Some(lead) => strip.child(lead),
        None => strip,
    };
    strip.child(view_switch(s))
}

/// The Changes / Review / History switch at the head of a desk's strip.
pub fn view_switch(s: &State) -> El {
    ui::segmented(
        "views",
        &["Changes", "Review", "History"],
        s.screen.view_index().unwrap_or(0),
        |s, i| s.show(Screen::VIEWS[i]),
    )
}
