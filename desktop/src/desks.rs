//! The desk-tab controls: the worktree picker hanging off the `+` button and
//! the window's global `⌘T` / `⌘W` command names.

use gitten_app::clock;
use rune::{Align, El, Key, KeyEvent, Side, Tx, col, el, icon, row, text_input};

use crate::state::{DeskKind, Popover, State, desk_kind};
use crate::tokens as t;
use crate::ui::{self, Tone};

/// The window's global command keys, by shared command name.
pub fn command_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.screen == crate::state::Screen::Map && ev.is_command('f') {
        return crate::screens::map::search_key(s, ev, tx);
    }
    // ⌘B / ⌥⌘B go to whichever screen is showing: each answers the
    // shared sidebar/inspector names through its own panes, and a side
    // a screen has no pane on answers false.
    if let Some(name) = crate::ui::pane_chord(ev, tx) {
        let panes_of: Option<crate::ui::PanesOf> = match s.screen {
            crate::state::Screen::Changes => Some(crate::screens::changes::panes_of),
            crate::state::Screen::Review => Some(crate::screens::review::panes_of),
            crate::state::Screen::History => Some(crate::screens::history::panes_of),
            crate::state::Screen::Map => Some(crate::screens::map::panes_of),
            crate::state::Screen::Operations => Some(crate::screens::operations::panes_of),
            crate::state::Screen::Settings => None,
        };
        if let Some(panes_of) = panes_of {
            return panes_of(s).toggle(name);
        }
    }
    if ev.mods.shift && ev.is_command('p') {
        use crate::screens::preview;
        preview::start(s, preview::Kind::Push);
        return true;
    }
    if ev.is_command('t') {
        return dispatch(s, "desks.picker", tx);
    }
    if ev.is_command('w') {
        return dispatch(s, "desks.close", tx);
    }
    // The keymap's global `,` — resolved through the shared map like
    // every other key here, never matched on the press itself. This
    // handler is the fallback after focused controls, so a comma typed
    // into a field stays the field's and never reaches this.
    if s.screen != crate::state::Screen::Settings
        && crate::keys::command(s, gitten_core::command::GLOBAL, ev) == Some("settings")
    {
        crate::screens::settings::open(s, tx);
        return true;
    }
    false
}

pub fn dispatch(s: &mut State, name: &str, tx: &mut Tx) -> bool {
    match name {
        "desks.picker" => {
            open(s, tx);
            true
        }
        "desks.close" => {
            s.close_active_desk();
            true
        }
        _ => false,
    }
}

/// Opens the picker from anything: button, chord or command palette.
pub fn open(s: &mut State, tx: &mut Tx) {
    s.open_desk_picker();
    tx.focus("desks-filter", true);
}

/// Toggles the picker from the `+` button.
pub fn toggle(s: &mut State, tx: &mut Tx) {
    if s.popover == Some(Popover::Desks) {
        s.close_desk_picker();
    } else {
        open(s, tx);
    }
}

pub fn is_open(s: &State) -> bool {
    s.popover == Some(Popover::Desks)
}

/// The outside-press scrim that dismisses the picker.
pub fn backdrop() -> El {
    el().key("desks-backdrop")
        .w_full()
        .h_full()
        .anchored_backdrop("desks-add")
        .on_press(|s: &mut State, _tx: &mut Tx| s.close_desk_picker())
}

/// The worktree picker, if open, anchored to the `+` button.
pub fn overlay(s: &State) -> Option<El> {
    if !is_open(s) {
        return None;
    }
    let now = clock::now();
    let field = text_input(&s.desks_filter, t::ui())
        .key("desks-filter")
        .on_edit(|s: &mut State| &mut s.desks_filter)
        .on_input_change(|s: &mut State, _tx: &mut Tx| {
            s.desks_selected = 0;
        })
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| filter_key(s, ev, tx))
        .single_line()
        .label_static("Filter worktrees")
        .placeholder("Filter worktrees", t::muted())
        .w_full()
        .min_w(0.0)
        .color(t::text())
        .no_focus_ring();
    let search = row()
        .key("desks-search")
        .w_full()
        .h(32.0)
        .px(9.0)
        .gap(6.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(t::well())
        .border(1.0, t::line_control())
        .child(icon(&ui::ICON_FILTER, 13.0).color(t::muted()))
        .child(field);

    let matches = s.desk_matches();
    let selected = if matches.is_empty() {
        0
    } else {
        s.desks_selected.min(matches.len() - 1)
    };
    // The 8 pt inset rides inside the scroll viewport, so its bar hugs
    // the picker's border instead of sitting inside the padding.
    let mut list = col().key("desks-list").w_full().gap(1.0).px(8.0);
    let mut section_shown = false;
    for (shown, &entry_index) in matches.iter().enumerate() {
        let e = &s.desk_entries[entry_index];
        if e.done() && !section_shown {
            section_shown = true;
            list = list.child(el().key("desks-in-trunk").pt(10.0).pb(4.0).px(8.0).child(
                ui::words(
                    format!("In {}", s.trunk.as_deref().unwrap_or("trunk")),
                    t::section(),
                    t::label(),
                ),
            ));
        }
        list = list.child(picker_row(s, e, entry_index, shown == selected, now));
    }
    if matches.is_empty() {
        list = list.child(el().px(8.0).py(10.0).child(ui::muted("no worktrees")));
    }
    let list = ui::bar(list.scroll(Default::default()).max_h(380.0));

    Some(
        ui::floating("desks-picker")
            .anchored_fit("desks-add", Side::Bottom, Align::Start, 6.0)
            .w(420.0)
            .py(8.0)
            .gap(6.0)
            .on_escape(|s: &mut State, _tx: &mut Tx| s.close_desk_picker())
            .child(el().w_full().px(8.0).child(search))
            .child(list),
    )
}

fn picker_row(
    s: &State,
    e: &gitten_core::desks::Entry,
    entry_index: usize,
    selected: bool,
    now: i64,
) -> El {
    let kind = desk_kind(&e.name, s.trunk.as_deref());
    let mark = match kind {
        DeskKind::Trunk => ui::dot(t::neutral(), 7.0),
        DeskKind::Mine => ui::dot(t::accent(), 7.0),
        DeskKind::Agent => ui::ring(t::ai(), 7.0),
    };
    let mut title = row().w_full().min_w(0.0).gap(6.0).items_center().child(
        ui::words(
            e.name.clone(),
            t::ui(),
            if e.done() { t::muted() } else { t::text() },
        )
        .grow(1.0)
        .min_w(0.0)
        .truncate(),
    );
    if e.fresh {
        title = title.child(ui::tag("new", Tone::Good));
    }
    if e.open {
        title = title.child(ui::words("open", t::small(), t::muted()));
    }
    let status = gitten_core::desks::status(e, s.trunk.as_deref(), now);
    let mut info = col().grow(1.0).min_w(0.0).gap(2.0).child(title);
    if !status.is_empty() {
        info = info.child(ui::words(status, t::small(), t::muted()));
    }
    let path = e.path.clone();
    let mut r = row()
        .key(format!("desk-pick-{entry_index}"))
        .w_full()
        .min_w(0.0)
        .h(46.0)
        .px(8.0)
        .gap(9.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if selected {
            t::on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t::on())
        .focusable(true)
        .on_press(move |s: &mut State, _tx: &mut Tx| s.pick_desk(&path))
        .child(mark)
        .child(info);
    if e.done() {
        r = r.layer_opacity(0.62);
    }
    r
}

fn filter_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    match &ev.key {
        Key::Escape => {
            s.close_desk_picker();
            true
        }
        Key::Down => {
            s.move_desk_selection(1);
            true
        }
        Key::Up => {
            s.move_desk_selection(-1);
            true
        }
        Key::Enter => {
            if let Some(path) = s.selected_desk_path() {
                s.pick_desk(&path);
            }
            true
        }
        _ => false,
    }
}
