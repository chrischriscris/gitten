//! The frame every screen sits in: the title bar with the desk tabs, the
//! view strip, the screen's body, and the notice toast.
//!
//! A screen supplies two things (see [`crate::screens`]): what its strip
//! carries after the view switch, and its body. The shell owns everything
//! around them, so switching screens never moves the chrome.

use rune::{Align, Cx, El, Side, Tx, col, el, row};

use crate::screens;
use crate::state::{DeskKind, Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, ICON_MAP, ICON_OPERATIONS};

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let leading = cx.chrome_insets().leading.max(78.0);
    let mut root = col()
        .key("root")
        .w_full()
        .h_full()
        .fill(t::bg())
        .child(titlebar(s, leading));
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

/// The title bar: room for the window's own controls, the desk tabs, the
/// two cross-desk screens and Go to.
fn titlebar(s: &State, leading: f32) -> El {
    let mut tabs = row().gap(2.0).min_w(0.0);
    for (i, desk) in s.desks.iter().enumerate() {
        let on = desk.here && Screen::VIEWS.contains(&s.screen);
        let mark = match desk.kind {
            DeskKind::Trunk => ui::dot(t::neutral(), 7.0),
            DeskKind::Mine => ui::dot(t::accent(), 7.0),
            DeskKind::Agent => ui::ring(t::ai(), 7.0),
        };
        let mut tab = row()
            .key(format!("desk-{i}"))
            .h(t::TAB_H)
            .px(12.0)
            .gap(7.0)
            .items_center()
            .radius(t::RADIUS_CONTROL)
            .fill(if on {
                t::on()
            } else {
                rune::Color::TRANSPARENT
            })
            .hover_fill(t::on())
            .focusable(true)
            .child(mark)
            .child(ui::words(
                desk.name.clone(),
                t::ui(),
                if on { t::text_strong() } else { t::idle() },
            ));
        if desk.here {
            let changed = s.files.changed();
            if changed > 0 {
                tab = tab.child(ui::bubble(changed.to_string(), t::key_text()));
            }
        }
        tabs = tabs.child(tab.on_press(move |s: &mut State, _tx: &mut Tx| {
            if s.desks.get(i).is_some_and(|d| d.here) {
                s.show(Screen::Changes);
            }
        }));
    }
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
        .child(tabs.grow(1.0).clip_x())
        .child(
            ui::icon_button("open-map", &ICON_MAP, s.screen == Screen::Map)
                .on_press(|s: &mut State, _tx: &mut Tx| s.show(Screen::Map)),
        )
        .child(
            ui::icon_button(
                "open-operations",
                &ICON_OPERATIONS,
                s.screen == Screen::Operations,
            )
            .on_press(|s: &mut State, _tx: &mut Tx| s.show(Screen::Operations)),
        )
        .child(
            el().w(180.0).ml(6.0).child(
                Button::new("goto", "Go to…")
                    .keys("⌘K")
                    .build()
                    .w_full()
                    .justify_between(),
            ),
        )
}

/// The strip under the title bar, opened with the view switch: a screen
/// chains its own items onto it. `ai` tints it for an agent's desk.
pub fn strip(s: &State, ai: bool) -> El {
    row()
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
        )
        .child(view_switch(s))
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
