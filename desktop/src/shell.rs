//! The frame every screen sits in: the title bar with the desk tabs, the
//! view strip, the screen's body, and the notice toast.
//!
//! A screen supplies two things (see [`crate::screens`]): what its strip
//! carries after the view switch, and its body. The shell owns everything
//! around them, so switching screens never moves the chrome.

use rune::{Align, Cx, El, Side, Transition, Tx, col, el, icon, row};

use crate::screens;
use crate::state::{DeskKind, Screen, State};
use crate::tokens as t;
use crate::ui::{self, ICON_CLOSE, ICON_MAP, ICON_OPERATIONS, ICON_PLUS};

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
        .on_window_focus(|s: &mut State, focused, _tx: &mut Tx| s.focus_changed(focused));
    // The picker mounts before the titlebar that holds its anchor, so Rune
    // lifts the anchored overlay above the body painted after the strip.
    if crate::desks::is_open(s) {
        root = root.child(crate::desks::backdrop());
        if let Some(picker) = crate::desks::overlay(s) {
            root = root.child(picker);
        }
    }
    if s.screen == Screen::Review {
        root = screens::review::base_overlay(root, &s.review);
    }
    if matches!(s.screen, Screen::Review | Screen::Changes) {
        root = crate::diff::overlay(root, s);
    }
    root = root.child(titlebar(s, leading));
    if let Some(strip) = screens::strip(s) {
        root = root.child(strip);
    }
    root = root.child(screens::body(s).grow(1.0).min_h(0.0));
    if let Some(notice) = &s.notice {
        root = root.child(
            ui::floating("notice")
                .absolute(16.0, 0.0)
                .anchored("root", Side::Bottom, Align::Start, -52.0)
                .px(14.0)
                .py(9.0)
                .on_press(|s: &mut State, _tx: &mut Tx| s.notice = None)
                .child(ui::ui(notice.clone())),
        );
    }
    root
}

/// The title bar: room for the window's own controls, the open desk tabs
/// and `+`, the two cross-desk screens and Go to.
fn titlebar(s: &State, leading: f32) -> El {
    let open = s.opened.tabs();
    let multiple = open.len() > 1;
    let mut tabs = row().key("desk-tabs").gap(2.0).min_w(0.0).items_center();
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
        // The close button of a desk this window is not on takes no width at
        // rest; hovering the tab opens it. Rune has no hover-driven layout,
        // so the tab reports itself hovered and the width below follows.
        let hover_path = path.clone();
        let shown_close = desk.here || s.hovered_desk.as_deref() == Some(path.as_slice());
        // An inactive tab hovers a step below the selected pill, so the two
        // never read as a pair; the selected tab's hover is the pill colour
        // itself, underneath the pill.
        let hover = if on { t::on() } else { t::row_on() };
        // No `matched` on the tab itself: only the pill flies (`desk-pill`
        // below). A matched tab would fly its whole subtree as a scaled
        // snapshot of its old frame whenever it changed parent or slot, and
        // the tab's real motion — a neighbour closing, its own close button
        // widening — is its frame changing in place, which `GLIDE` springs.
        let mut tab = row()
            .key(format!("desk:{}", String::from_utf8_lossy(path)))
            .frame_motion(t::motion::GLIDE)
            .transition(
                Transition::scale(0.96)
                    .combined(Transition::offset(0.0, -4.0))
                    .combined(Transition::opacity()),
            )
            .transition_motion(t::motion::OPEN, t::motion::CLOSE)
            .h(t::TAB_H)
            .px(12.0)
            .items_center()
            .radius(t::RADIUS_CONTROL)
            .hover_fill(hover)
            .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
            .press_scale(t::motion::PRESS_SCALE_WIDE)
            .token_press_motion(t::motion::PRESS, t::motion::RELEASE)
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
        if on {
            // One pill for the selected tab, matched across tabs so switching
            // desk slides it there; first child, so it paints behind the
            // dot, the name and the close button.
            tab = tab.child(
                el().key("desk-pill")
                    .absolute(0.0, 0.0)
                    .w_full()
                    .h_full()
                    .radius(t::RADIUS_CONTROL)
                    .fill(t::on())
                    // The pill paints over the tab's inset ring, so the
                    // selected tab wears its ring here instead.
                    .focus_ring(2.0, -2.0, t::accent())
                    .matched("desk-pill")
                    .matched_in_place()
                    .matched_motion(t::motion::SLIDE),
            );
        }
        // Keyed by what it is: the pill is inserted as the tab's first child
        // on selection and removed on deselection, and unkeyed siblings are
        // reconciled by index, so without a key the pill's arrival shifted
        // the content one slot — Rune exited the old copy and entered a new
        // one over it, the doubled label. Keyed, it stays put while the pill
        // flies behind it. The close wrapper below stays unkeyed on purpose:
        // keying it too stops the pill's flight (it lands in one frame), and
        // unkeyed it shows no ghost.
        let mut content = row()
            .key("desk-content")
            .gap(t::TAB_CLOSE_GAP)
            .items_center()
            .child(mark)
            .child(ui::words(
                desk.name.clone(),
                t::ui(),
                if on { t::text_strong() } else { t::idle() },
            ));
        if desk.here {
            let changed = s.files.changed();
            if changed > 0 {
                content = content.child(ui::bubble(changed.to_string(), t::key_text()));
            }
        }
        tab = tab.child(content);
        if multiple {
            let close_path = path.clone();
            let close = el()
                .key(format!("desk-close-{i}"))
                .label(format!("Close {}", desk.name))
                .size(t::TAB_CLOSE_W, t::TAB_CLOSE_W)
                .items_center()
                .justify_center()
                .radius(t::RADIUS_KEY)
                .hover_fill(t::on())
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.color_motion(t::motion::EASE);
                    s.close_desk(&close_path)
                })
                .ml(t::TAB_CLOSE_GAP)
                .child(
                    icon(&ICON_CLOSE, 10.0)
                        .color(t::muted())
                        .group_color(t::text()),
                );
            // The gap before the button is inside the width that springs, so
            // a closed button leaves nothing behind it: the tab's right
            // padding is its left padding again.
            let close_w = if shown_close {
                t::TAB_CLOSE_GAP + t::TAB_CLOSE_W
            } else {
                0.0
            };
            tab = tab.child(
                el().animated_width(close_w, t::motion::TAB_CLOSE)
                    .clip_x()
                    .opacity(if shown_close { 1.0 } else { 0.0 })
                    .opacity_motion(t::motion::TAB_CLOSE)
                    .child(close),
            );
        }
        tabs = tabs.child(tab.on_press(move |s: &mut State, tx: &mut Tx| {
            // The label's colour flips idle <-> strong with the desk; ease
            // it like the title-bar buttons ease theirs.
            tx.color_motion(t::motion::EASE);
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
