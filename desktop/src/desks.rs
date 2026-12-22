//! The desk-tab controls: the worktree picker hanging off the `+` button and
//! the window's global `⌘T` / `⌘W` command names.

use gitten_app::clock;
use rune::{Align, El, Key, KeyEvent, Side, Tx, col, el, icon, row, text_input};

use crate::state::{DeskKind, DeskPickerItem, Popover, State, desk_kind};
use crate::tokens as t;
use crate::ui::{self, Tone};

/// The window's global command keys, by shared command name.
pub fn command_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if s.project.is_none() {
        return crate::repos::start_key(s, ev, tx);
    }
    if s.screen == crate::state::Screen::Map && ev.is_command('f') {
        return crate::screens::map::search_key(s, ev, tx);
    }
    if ev.is_command('k')
        || crate::keys::command(s, gitten_core::command::GLOBAL, ev) == Some("commands.palette")
    {
        crate::palette::toggle(s, tx);
        return true;
    }
    if s.screen == crate::state::Screen::Changes && ev.key == Key::Enter && ev.mods.cmd {
        crate::screens::changes::commit_draft(s, tx);
        return true;
    }
    if s.screen == crate::state::Screen::Operations && ev.mods.shift && ev.is_command('z') {
        crate::screens::operations::restore(s);
        return true;
    }
    // ⌘B / ⌥⌘B go to whichever screen is showing: each answers the
    // shared sidebar/inspector names through its own panes, and a side
    // a screen has no pane on answers false.
    if let Some(name) = crate::ui::pane_chord(ev, tx) {
        if let Some(panes_of) = panes_of(s) {
            return panes_of(s).toggle(name);
        }
    }
    if ev.mods.shift && ev.is_command('p') {
        use crate::screens::preview;
        preview::start(s, preview::Kind::Push);
        return true;
    }
    if ev.is_command('o') {
        command(s, "project.browse", tx);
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
    let global = crate::keys::command(s, gitten_core::command::GLOBAL, ev);
    let named = [
        "history.undo",
        "history.redo",
        "repo.refresh",
        "repo.fetch",
        "repo.pull",
        "project.switch",
        "project.open",
    ]
    .into_iter()
    .find(|name| Some(*name) == global);
    if let Some(name) = named {
        command(s, name, tx);
        return true;
    }
    false
}

/// Runs a command by name, for a button, a key or a list. The window's own are
/// method calls; the rest are shared verbs.
pub fn command(s: &mut State, name: &str, tx: &mut Tx) {
    use crate::screens::{changes, preview};
    use crate::state::Screen;
    match name {
        "desks.picker" => open(s, tx),
        "project.switch" => crate::repos::toggle(s, tx),
        "project.open" | "project.browse" => crate::repos::browse(s, tx),
        "repo.push" => preview::start(s, preview::Kind::Push),
        "repo.pull" => preview::start(s, preview::Kind::Pull),
        "repo.refresh" => s.refresh(),
        "operation.abort" => ask_abort(s),
        "files.generate-commit-message" => {
            s.show(Screen::Changes);
            changes::start_generate(s);
        }
        "diff.cycle-layout" | "diff.cycle-wrap" => crate::diff::cycle(s, name),
        "workspace.toggle-sidebar" | "workspace.toggle-inspector" => {
            if let Some(panes_of) = panes_of(s) {
                panes_of(s).toggle(name);
            }
        }
        name => crate::notice::run(s, name),
    }
}

/// Aborting puts back what was there before, and takes any conflict already
/// resolved with it, so it asks.
fn ask_abort(s: &mut State) {
    if let Some(operation) = s.operation {
        crate::notice::ask(
            s,
            &format!("abort the {}?", operation.kind.word()),
            "operation.abort",
        );
    }
}

/// The showing screen's side panes, when it has any.
pub fn panes_of(s: &State) -> Option<crate::ui::PanesOf> {
    use crate::screens::{changes, history, map, operations, review};
    use crate::state::Screen;
    Some(match s.screen {
        Screen::Changes => changes::panes_of,
        Screen::Review => review::panes_of,
        Screen::History => history::panes_of,
        Screen::Map => map::panes_of,
        Screen::Operations => operations::panes_of,
        Screen::Settings | Screen::Repositories => return None,
    })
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
            s.refresh_desk_picker();
        })
        .on_input_key(|s: &mut State, ev: &KeyEvent, tx: &mut Tx| filter_key(s, ev, tx))
        .single_line()
        .label_static("Worktrees and branches")
        .placeholder("Worktrees and branches", t::muted())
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

    let items = &s.desk_picker_items;
    let selected = if items.is_empty() {
        0
    } else {
        s.desks_selected.min(items.len() - 1)
    };
    // The 8 pt inset rides inside the scroll viewport, so its bar hugs
    // the picker's border instead of sitting inside the padding.
    let mut list = col().key("desks-list").w_full().gap(1.0).px(8.0);
    let mut section_shown = false;
    let mut branches_shown = false;
    for (shown, &item) in items.iter().enumerate() {
        match item {
            DeskPickerItem::Desk(entry_index) => {
                let e = &s.desk_entries[entry_index];
                if e.done() && !section_shown {
                    section_shown = true;
                    list = list.child(section_heading(
                        "desks-in-trunk",
                        format!("In {}", s.trunk.as_deref().unwrap_or("trunk")),
                    ));
                }
                list = list.child(picker_row(s, e, entry_index, shown == selected, now));
            }
            DeskPickerItem::Branch(branch_index) => {
                if !branches_shown {
                    branches_shown = true;
                    list = list.child(section_heading("desks-branches", "Branches"));
                }
                list = list.child(branch_row(s, branch_index, shown == selected));
            }
            DeskPickerItem::PullRequest => {
                list = list.child(pr_row(s, shown == selected));
            }
        }
    }
    if items.is_empty() {
        let empty = if s.desks_filter.text.trim().is_empty() {
            "no worktrees"
        } else {
            "no matches"
        };
        list = list.child(el().px(8.0).py(10.0).child(ui::muted(empty)));
    }
    let list = ui::bar(list.scroll(Default::default()).max_h(380.0));

    Some(
        ui::floating("desks-picker")
            .anchored_fit("desks-add", Side::Bottom, Align::Start, 6.0)
            .w(420.0)
            .py(8.0)
            .gap(6.0)
            .on_escape(|s: &mut State, tx: &mut Tx| {
                s.close_desk_picker();
                tx.blur();
            })
            .child(el().w_full().px(8.0).child(search))
            .child(list),
    )
}

fn section_heading(key: &str, label: impl Into<String>) -> El {
    el().key(key.to_string())
        .pt(10.0)
        .pb(4.0)
        .px(8.0)
        .child(ui::words(label, t::section(), t::label()))
}

/// One branch row: the branch's name, and — unless a worktree already
/// holds it, when opening is only a switch — the two ways to open it,
/// as buttons and as ↵ / ⌘↵ on the selection. The row itself takes no
/// press: the buttons are the actions, spelled out.
fn branch_row(s: &State, branch_index: usize, selected: bool) -> El {
    let row = &s.desk_branch_rows[branch_index];
    let branch_name = String::from_utf8_lossy(row.branch_name()).into_owned();
    let kind = desk_kind(&branch_name, s.trunk.as_deref());
    let mark = match kind {
        DeskKind::Trunk => ui::dot(t::neutral(), 7.0),
        DeskKind::Mine => ui::dot(t::accent(), 7.0),
        DeskKind::Agent => ui::ring(t::ai(), 7.0),
    };
    let mut title = row_title(row.display.clone());
    if row.is_open() {
        title = title.child(ui::words("open", t::small(), t::muted()));
    }
    let info = col().grow(1.0).min_w(0.0).child(title);
    let mut r = rune::row()
        .key(format!("branch-pick-{branch_index}"))
        .w_full()
        .min_w(0.0)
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
        .child(mark);
    if let Some(path) = &row.open_path {
        let path = path.clone();
        r = r
            .h(46.0)
            .focusable(true)
            .on_press(move |s: &mut State, _tx: &mut Tx| s.pick_desk(&path))
            .child(info);
    } else {
        let checkout_label = if s.main_dirty {
            "Stash and check out"
        } else {
            "Check out"
        };
        let checkout = ui::Button::new(format!("branch-checkout-{branch_index}"), checkout_label)
            .small()
            .keys("↵")
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| s.checkout_branch_row(branch_index));
        let worktree = ui::Button::new(format!("branch-worktree-{branch_index}"), "New worktree")
            .small()
            .keys("⌘↵")
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| {
                s.new_worktree_for_branch_row(branch_index)
            });
        // Two lines: the name full width, the actions under it at the
        // right — one line would squeeze a long branch name to fit
        // beside two labelled buttons.
        r = r.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .py(7.0)
                .child(info)
                .child(
                    rune::row()
                        .w_full()
                        .gap(6.0)
                        .child(ui::spring())
                        .child(checkout)
                        .child(worktree),
                ),
        );
    }
    r
}

/// The pull request row the filter names: `Pull request #123` in the
/// forge's noun, with the branch row's two actions — or, on a forge
/// publishing no head ref, the reason under its title and no actions:
/// disabled on the row, never failed after a click.
fn pr_row(s: &State, selected: bool) -> El {
    let pr = s.desk_pr.as_ref().expect("a PR row only draws for a PR");
    let mut noun = pr.noun.chars();
    let title_text = format!(
        "{} #{}",
        noun.next()
            .map(|c| c.to_uppercase().collect::<String>() + noun.as_str())
            .unwrap_or_else(|| pr.noun.to_string()),
        pr.number
    );
    let open_path = s.pr_open_path();
    let mut title = row_title(title_text);
    if open_path.is_some() {
        title = title.child(ui::words("open", t::small(), t::muted()));
    }
    let info = col().grow(1.0).min_w(0.0).child(title);
    let mut r = rune::row()
        .key("pr-pick")
        .w_full()
        .min_w(0.0)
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
        .child(ui::dot(t::accent(), 7.0));
    if let Some(path) = open_path {
        r = r
            .h(46.0)
            .focusable(true)
            .on_press(move |s: &mut State, _tx: &mut Tx| s.pick_desk(&path))
            .child(info);
    } else if let Some(reason) = &pr.disabled_reason {
        r = r.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .py(7.0)
                .child(info)
                .child(ui::words(reason.clone(), t::small(), t::muted()).truncate()),
        );
        r = r.layer_opacity(0.62);
    } else {
        let checkout_label = if s.main_dirty {
            "Stash and check out"
        } else {
            "Check out"
        };
        let checkout = ui::Button::new("pr-checkout", checkout_label)
            .small()
            .keys("↵")
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| s.open_pull_request(false));
        let worktree = ui::Button::new("pr-worktree", "New worktree")
            .small()
            .keys("⌘↵")
            .build()
            .on_press(move |s: &mut State, _tx: &mut Tx| s.open_pull_request(true));
        r = r.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(5.0)
                .py(7.0)
                .child(info)
                .child(
                    rune::row()
                        .w_full()
                        .gap(6.0)
                        .child(ui::spring())
                        .child(checkout)
                        .child(worktree),
                ),
        );
    }
    r
}

fn row_title(name: String) -> El {
    row().w_full().min_w(0.0).gap(6.0).items_center().child(
        ui::words(name, t::ui(), t::text())
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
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

fn filter_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    let took = picker_key(s, ev);
    if took && !is_open(s) {
        // The field is going: the keys are the screen's again, not the
        // next control's along.
        tx.blur();
    }
    took
}

fn picker_key(s: &mut State, ev: &KeyEvent) -> bool {
    if ev.key == Key::Enter && ev.mods.cmd {
        s.activate_desk_picker(true);
        return true;
    }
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
            s.activate_desk_picker(false);
            true
        }
        _ => false,
    }
}
