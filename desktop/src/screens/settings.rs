//! Settings: every knob in `gitten.toml`, drawn as sections of rows, with
//! the keymap read-only at the end.
//!
//! The registry, the values and the write-back live in
//! `gitten_app::settings` — this screen only draws them and turns presses
//! into `apply` calls. Rows are built when the screen opens and rebuilt
//! after every change (`rebuild`), never per frame: `Model.sections` and
//! `Model.groups` are the snapshot, and the frame just reads them.
//!
//! Opening is by command name like everything else: the `settings` keymap
//! command (`,` globally, the gear in the title bar, the app menu's
//! Settings…, all landing on `open`), and while it stands the `settings`
//! mode owns the keys — j/k move, enter/space and ←/→ change the selected
//! row, esc and `,` go back to the screen it was opened from. That screen
//! is remembered here (`Model.prev`), because Settings is a window-level
//! screen like Branches, and leaving it to Changes would lose the reader's
//! place on the desk they came from.

use std::collections::HashMap;
use std::sync::mpsc::Receiver;

use gitten_app::settings::{
    Ctx, Kind, Registry, Row as SettingRow, Section as SettingSection, Value, format_number,
    stepped,
};
use gitten_core::command::{Availability, GLOBAL, HelpRow, Modes};
use rune::{Align, El, Key, KeyEvent, Side, TextEdit, Tx, col, el, icon, row, text_input};

use crate::keys;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, ICON_CHEVRON, ICON_FILTER};

// ------------------------------------------------------------------- model

/// One mode's bindings, as the Shortcuts section draws them: the same
/// rows `core`'s help projection makes for the terminal's `?` panel,
/// grouped by the mode they are bound in.
pub struct ShortcutRow {
    pub name: String,
    pub doc: String,
    pub chords: Vec<String>,
}

pub struct ShortcutGroup {
    pub mode: String,
    pub rows: Vec<ShortcutRow>,
}

/// What this screen keeps between frames.
pub struct Model {
    /// The screen `open` came from; Back and esc return to it.
    pub prev: Screen,
    /// Index into `sections`, Shortcuts included.
    pub section: usize,
    pub search: TextEdit,
    /// The registry snapshot (`open` and after each apply), and the
    /// client-shaped facts its rows were built against.
    pub registry: Registry,
    pub ctx: Ctx,
    /// The installed fonts, being read (`read_fonts`) into `ctx`.
    fonts_rx: Option<Receiver<Vec<String>>>,
    pub sections: Vec<SettingSection>,
    /// Index into the visible rows (`visible`); what the keyboard
    /// acts on.
    pub selected: usize,
    /// Whether the keyboard has moved that selection (j/k, arrows,
    /// top/bottom). Until it has, the selected row is drawn at rest
    /// like every other row: a fill at rest reads as a hover the
    /// mouse never made. A mouse press on a row or a control does
    /// not set it; opening Settings and picking a section with the
    /// mouse clear it.
    pub keyboard_moved: bool,
    /// The dropdown row whose menu is open, by setting id.
    pub open_menu: Option<String>,
    /// The mode groups the Shortcuts section draws.
    pub groups: Vec<ShortcutGroup>,
    /// Text rows' fields, by setting id: a draft is the user's typing
    /// until Enter applies it, never a write per keystroke.
    pub drafts: HashMap<String, TextEdit>,
}

impl Default for Model {
    fn default() -> Model {
        Model {
            prev: Screen::Changes,
            section: 0,
            search: TextEdit::new(""),
            registry: Registry::builtin(),
            ctx: Ctx {
                presentations_live: true,
                copy_on_select_live: false,
                wrap_live: true,
                scrolling_live: false,
                sidebar_live: false,
                font_live: true,
                ..Ctx::default()
            },
            fonts_rx: None,
            sections: Vec::new(),
            selected: 0,
            keyboard_moved: false,
            open_menu: None,
            groups: Vec::new(),
            drafts: HashMap::new(),
        }
    }
}

// -------------------------------------------------------------------- open

/// Opens Settings from whatever screen is showing, remembers it, and
/// puts the keyboard in the search field — the way the desk picker does,
/// because filtering is the first thing done here at any size.
pub fn open(s: &mut State, tx: &mut Tx) {
    if s.screen != Screen::Settings {
        s.settings.prev = s.screen;
    }
    prepare(s);
    s.show(Screen::Settings);
    tx.focus("settings-search", true);
}

/// Everything `open` does but the showing and the focusing — the headless
/// scene's door, which has a state and no `Tx` to focus with.
pub fn prepare(s: &mut State) {
    s.settings.search = TextEdit::new("");
    s.settings.selected = 0;
    s.settings.keyboard_moved = false;
    s.settings.open_menu = None;
    rebuild(s);
    if s.settings.section >= s.settings.sections.len() {
        s.settings.section = 0;
    }
}

/// Back to the screen Settings was opened from.
pub fn close(s: &mut State) {
    let prev = s.settings.prev;
    s.settings.open_menu = None;
    s.show(prev);
}

/// Rebuilds the registry snapshot and the shortcut groups from the live
/// host. The only place either is computed: on open, and after an apply
/// moved a value. A config file edited by hand while the window is open
/// is picked up here on the next open — the window does not watch the
/// file today, so there is no other moment it could be.
fn rebuild(s: &mut State) {
    let sections = s.settings.registry.build(&s.host, &s.settings.ctx);
    for section in &sections {
        for row in &section.rows {
            if let (Kind::Text, Value::Text(text)) = (&row.kind, &row.value) {
                s.settings
                    .drafts
                    .insert(row.id.clone(), TextEdit::new(text.clone()));
            }
        }
    }
    s.settings.sections = sections;
    s.settings.groups = shortcut_groups(s);
    let n = visible(s).len();
    if s.settings.selected >= n {
        s.settings.selected = n.saturating_sub(1);
    }
}

/// The keymap grouped by mode, through the same projection the terminal's
/// `?` panel reads. The stack for a mode is `[global, mode]` — what
/// resolving there would see — and only that mode's own group is kept, so
/// a chord an inner mode shadows is listed once, under the mode that
/// wins it. Lenient availability: the desktop has not built its graph of
/// what it runs yet, and a Shortcuts list that hid every key its screens
/// have not grown into would be a shorter lie than the keymap itself.
fn shortcut_groups(s: &State) -> Vec<ShortcutGroup> {
    let mut modes: Vec<&str> = Vec::new();
    for b in s.host.keys.bindings() {
        if !modes.contains(&b.mode.as_str()) {
            modes.push(&b.mode);
        }
    }
    // Global first, then the rest in the order the keymap first binds
    // them — the order the file spells them in, which is the order a
    // reader of `gitten.toml` already knows.
    modes.sort_by_key(|m| *m != GLOBAL);
    let avail = Availability::lenient();
    let mut groups = Vec::new();
    for mode in modes {
        let mut stack = Modes::new();
        if mode != GLOBAL {
            stack.push(mode);
        }
        let rows = s.host.keys.help_supported(&s.host.commands, &stack, &avail);
        let mut mine = Vec::new();
        let mut in_mode = false;
        for row in rows {
            match row {
                HelpRow::Mode(m) => in_mode = m == mode,
                HelpRow::Command { name, keys, doc } if in_mode => {
                    mine.push(ShortcutRow {
                        name,
                        doc,
                        chords: keys.split(" / ").map(str::to_string).collect(),
                    });
                }
                _ => {}
            }
        }
        if !mine.is_empty() {
            groups.push(ShortcutGroup {
                mode: mode.to_string(),
                rows: mine,
            });
        }
    }
    groups
}

// ------------------------------------------------------------------- apply

/// Knobs a change re-reads a diff under: the differ's inputs, and the
/// theme its rows are painted with. Font and layout join them so the
/// reload is the same one line whatever the preparation grows to read.
const DIFF_IDS: [&str; 10] = [
    "algorithm",
    "context",
    "whitespace",
    "moves",
    "indent_heuristic",
    "layout",
    "wrap",
    "font_size",
    "font_family",
    "theme",
];

/// One change, through the registry: the host moves now, the file is
/// written beside it, a diff that reads the knob is reloaded, and the
/// snapshot is rebuilt so the row shows its new value. A refusal and a
/// failed save both land where every other sentence in this window
/// lands — the notice.
fn apply_value(s: &mut State, id: &str, value: Value) {
    let outcome =
        s.settings
            .registry
            .apply(&mut s.host, &s.config_path, &s.settings.ctx, id, &value);
    match outcome {
        Ok(warning) => {
            if let Some(warning) = warning {
                s.say_plain(&warning);
            }
        }
        Err(error) => {
            s.say_failed(&error);
            return;
        }
    }
    if id == "theme" {
        crate::tokens::use_theme(&s.host.theme);
    }
    if id == "font_family" || id == "font_size" {
        crate::tokens::use_font(&s.host.font);
    }
    if id == "algorithm" {
        s.changes.overrides = Default::default();
    }
    if DIFF_IDS.contains(&id) {
        crate::diff::reload(s);
    }
    rebuild(s);
}

// -------------------------------------------------------------------- poll

/// Folds in nothing from git — Settings reads only the host — but builds
/// its snapshot on the frame it first shows, whenever it was opened by
/// `--screen settings` rather than by `open`.
pub fn poll(s: &mut State) -> bool {
    if s.screen == Screen::Settings && s.settings.sections.is_empty() {
        rebuild(s);
    }
    if s.screen == Screen::Settings
        && s.settings.ctx.fonts.is_empty()
        && s.settings.fonts_rx.is_none()
    {
        s.settings.fonts_rx = Some(s.spawn_read(|_| read_fonts()));
    }
    let landed = s.settings.fonts_rx.as_ref().map(Receiver::try_recv);
    let Some(Ok(fonts)) = landed else {
        return false;
    };
    s.settings.ctx.fonts = fonts;
    rebuild(s);
    true
}

/// The installed families code can be set in: fixed-width, with letters.
/// Asking for a letter also loads the face, so the menu that shows each
/// name in its own does not wait for it.
fn read_fonts() -> Vec<String> {
    rune::text::installed_families()
        .iter()
        .filter(|f| f.monospace() && f.maps('a') == Some(true))
        .map(|f| f.name().to_string())
        .collect()
}

// ------------------------------------------------------------------ visible

/// The query as a filter sees it: trimmed, lowercased. Empty means no
/// filter — the current section, whole.
fn query(s: &State) -> String {
    s.settings.search.text.trim().to_lowercase()
}

/// A row's value as words, for the search to match what the row shows.
fn value_text(row: &SettingRow) -> String {
    match &row.value {
        Value::Bool(on) => {
            if *on {
                "on".into()
            } else {
                "off".into()
            }
        }
        Value::Choice(choice) => choice.clone(),
        Value::Number(n) => format_number(*n),
        Value::Text(text) => text.clone(),
    }
}

fn matches(row: &SettingRow, q: &str) -> bool {
    row.label.to_lowercase().contains(q)
        || row.desc.to_lowercase().contains(q)
        || row.id.contains(q)
        || value_text(row).to_lowercase().contains(q)
}

/// The rows on screen, as `(section, row)` — the current section's, or
/// every section's matches while the search is non-empty. Shortcuts has
/// no setting rows and so is never in the list.
fn visible(s: &State) -> Vec<(usize, usize)> {
    let q = query(s);
    let mut out = Vec::new();
    for (si, section) in s.settings.sections.iter().enumerate() {
        if q.is_empty() && si != s.settings.section {
            continue;
        }
        for (ri, row) in section.rows.iter().enumerate() {
            if q.is_empty() || matches(row, &q) {
                out.push((si, ri));
            }
        }
    }
    out
}

/// The visible rows the keyboard can land on. Every built row can be
/// touched here: rows this client cannot draw are not built (the
/// registry's `Ctx` gate), so there is no disabled row to skip.
fn selectable(s: &State) -> Vec<(usize, usize)> {
    visible(s)
}

fn selected_row(s: &State) -> Option<(usize, usize)> {
    let rows = selectable(s);
    rows.get(s.settings.selected.min(rows.len().saturating_sub(1)))
        .copied()
        .filter(|_| !rows.is_empty())
}

fn step_selected(s: &mut State, dir: i32) {
    let Some((si, ri)) = selected_row(s) else {
        return;
    };
    let row = s.settings.sections[si].rows[ri].clone();
    apply_value(s, &row.id.clone(), stepped(&row, dir));
}

// ---------------------------------------------------------------------- keys

fn settings_key(s: &mut State, ev: &KeyEvent, _tx: &mut Tx) -> bool {
    // A menu stands over the rows: esc closes the menu, and any other
    // key it names closes the menu without acting behind it. Keys it
    // does not name (typing, while the search field still holds focus)
    // go on as they would.
    if s.settings.open_menu.is_some() {
        if ev.key == Key::Escape {
            s.settings.open_menu = None;
            return true;
        }
        if _tx.text_focused() {
            return false;
        }
        if keys::command(s, "settings", ev).is_some() {
            s.settings.open_menu = None;
            return true;
        }
        return false;
    }
    // Typing in the search field (or a text row) is the field's own;
    // esc still leaves, the way it leaves every field here.
    if _tx.text_focused() {
        if ev.key == Key::Escape {
            close(s);
            return true;
        }
        return false;
    }
    let Some(name) = keys::command(s, "settings", ev) else {
        return false;
    };
    match name {
        "view.down" => move_selection(s, 1),
        "view.up" => move_selection(s, -1),
        "view.top" => {
            s.settings.selected = 0;
            s.settings.keyboard_moved = true;
        }
        "view.bottom" => {
            let n = selectable(s).len();
            s.settings.selected = n.saturating_sub(1);
            s.settings.keyboard_moved = true;
        }
        "view.left" => {
            s.settings.keyboard_moved = true;
            step_selected(s, -1)
        }
        "view.right" | "settings.apply" => {
            s.settings.keyboard_moved = true;
            step_selected(s, 1)
        }
        "back" | "settings" => close(s),
        _ => return false,
    }
    true
}

fn move_selection(s: &mut State, delta: i32) {
    let n = selectable(s).len();
    if n == 0 {
        s.settings.selected = 0;
        return;
    }
    let current = s.settings.selected.min(n - 1) as i32;
    s.settings.keyboard_moved = true;
    s.settings.selected = (current + delta).clamp(0, n as i32 - 1) as usize;
}

// ---------------------------------------------------------------------- body

pub fn body(s: &State) -> El {
    let mut root = col().key("settings").w_full().h_full().on_key(settings_key);
    // The dropdown's backdrop and popover mount before the content row
    // that holds their anchor: Rune lifts an anchored overlay above its
    // anchor only when it is mounted earlier in tree order, and a
    // popover mounted after its trigger never rises above the backdrop
    // that would eat its presses. The desk picker's arrangement, for
    // the same reason.
    if let Some(id) = &s.settings.open_menu {
        let trigger = format!("setting-{id}-menu");
        root = root.child(
            el().key("settings-backdrop")
                .w_full()
                .h_full()
                .anchored_backdrop(trigger.clone())
                .on_press(|s: &mut State, _tx: &mut Tx| s.settings.open_menu = None),
        );
        if let Some(menu) = dropdown(s) {
            root = root.child(menu);
        }
    }
    root = root.child(
        row()
            .key("settings-row")
            .w_full()
            .h_full()
            .child(nav(s))
            .child(content(s)),
    );
    root
}

fn nav(s: &State) -> El {
    let searching = !query(s).is_empty();
    const ROW_H: f32 = 30.0;
    const GAP: f32 = 2.0;
    let mut list = col().key("settings-nav-list").w_full().gap(GAP);
    if !searching {
        // One highlight behind every row, sliding to the section picked.
        list = list.child(
            el().key("settings-nav-pill")
                .absolute(0.0, s.settings.section as f32 * (ROW_H + GAP))
                .w_full()
                .h(ROW_H)
                .radius(t::RADIUS_ROW)
                .fill(t::on())
                .paint_order(-1)
                .frame_motion(t::motion::SLIDE),
        );
    }
    for (i, section) in s.settings.sections.iter().enumerate() {
        let nav_id = section.id;
        let current = !searching && i == s.settings.section;
        list = list.child(
            row()
                .key(format!("settings-nav-{}", section.id))
                .w_full()
                .h(ROW_H)
                .px(10.0)
                .items_center()
                .radius(t::RADIUS_ROW)
                .hover_fill(if current {
                    rune::Color::TRANSPARENT
                } else {
                    t::row_on()
                })
                .focusable(true)
                .focus_ring(2.0, -2.0, t::accent())
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    s.settings.section = i;
                    s.settings.search = TextEdit::new("");
                    s.settings.selected = 0;
                    s.settings.keyboard_moved = false;
                    s.settings.open_menu = None;
                    // The keyboard belongs to the rows now, not the
                    // search field the click came from: focus the row
                    // just pressed so j/k move instead of typing —
                    // without its ring, because a mouse press draws
                    // none (the ring is for the keyboard only).
                    tx.focus(format!("settings-nav-{nav_id}"), false);
                })
                .child(ui::words(
                    section.title.to_string(),
                    t::ui(),
                    if current { t::text_strong() } else { t::idle() },
                )),
        );
    }

    let field = text_input(&s.settings.search, t::ui())
        .key("settings-search")
        .on_edit(|s: &mut State| &mut s.settings.search)
        // The field eats its own keys before the screen's handler ever
        // sees them — esc leaves Settings from in here too, the way the
        // desk picker's filter leaves the picker.
        .on_input_key(|s: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape {
                close(s);
                true
            } else {
                false
            }
        })
        .on_input_change(|s: &mut State, _tx: &mut Tx| {
            s.settings.selected = 0;
        })
        .single_line()
        .label_static("Search settings")
        .placeholder("Search settings", t::muted())
        .w_full()
        .min_w(0.0)
        .color(t::text())
        .no_focus_ring();
    let search = row()
        .key("settings-search-box")
        .w_full()
        .h(32.0)
        .px(9.0)
        .gap(6.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(t::well())
        .border(1.0, t::line_control())
        .child(icon(&ICON_FILTER, 13.0).color(t::muted()))
        .child(field);

    ui::rail("settings-nav", t::SETTINGS_NAV_W, true)
        .px(12.0)
        .py(12.0)
        .gap(10.0)
        .child(
            // Left-aligned like the nav items under it, at their
            // height and padding, not a centred button in the rail.
            row()
                .key("settings-back")
                .w_full()
                .h(30.0)
                .px(10.0)
                .items_center()
                .radius(t::RADIUS_ROW)
                .hover_fill(t::row_on())
                .focusable(true)
                .focus_ring(2.0, -2.0, t::accent())
                .on_press(|s: &mut State, _tx: &mut Tx| close(s))
                .child(ui::words("← Back to app", t::ui(), t::idle())),
        )
        .child(search)
        .child(el().w_full().child(list))
        .child(ui::spring())
        .child(ui::words(
            "Changes save to gitten.toml",
            t::small(),
            t::muted(),
        ))
}

fn content(s: &State) -> El {
    let q = query(s);
    let searching = !q.is_empty();
    let section = s.settings.sections.get(s.settings.section);
    let (title, desc) = if searching {
        let n = visible(s).len();
        let count = match n {
            1 => "1 match".to_string(),
            n => format!("{n} matches"),
        };
        ("Settings".to_string(), count)
    } else {
        match section {
            Some(section) => (section.title.to_string(), section.desc.to_string()),
            None => ("Settings".to_string(), String::new()),
        }
    };

    let mut col_content = col().w_full().gap(14.0);
    if searching {
        let mut any = false;
        for (si, sec) in s.settings.sections.iter().enumerate() {
            let rows: Vec<(usize, usize)> =
                visible(s).into_iter().filter(|&(s2, _)| s2 == si).collect();
            if rows.is_empty() {
                continue;
            }
            any = true;
            col_content = col_content
                .child(ui::section(sec.title))
                .child(card(s, sec.id, &rows));
        }
        if !any {
            col_content = col_content.child(ui::muted("no matches"));
        }
    } else if section.is_some_and(|sec| sec.id == "shortcuts") {
        for group in &s.settings.groups {
            col_content = col_content
                .child(ui::section(&titled(&group.mode)))
                .child(shortcut_card(group));
        }
        if s.settings.groups.is_empty() {
            col_content = col_content.child(ui::muted("no keys bound"));
        }
    } else if let Some(sec) = section {
        let rows: Vec<(usize, usize)> = sec
            .rows
            .iter()
            .enumerate()
            .map(|(ri, _)| (s.settings.section, ri))
            .collect();
        col_content = col_content.child(card(s, sec.id, &rows));
    }

    col()
        .key("settings-content")
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(
            el().w_full().px(24.0).pt(20.0).pb(14.0).child(
                el().w_full().max_w(t::SETTINGS_CONTENT_W).child(
                    col()
                        .gap(3.0)
                        .child(ui::words(title, t::heading(), t::text_strong()))
                        .child(ui::words(desc, t::caption(), t::muted())),
                ),
            ),
        )
        .child(
            el().key("settings-viewport")
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(ui::bar(
                    el().key("settings-scroll")
                        .w_full()
                        .h_full()
                        .scroll(Default::default())
                        .child(
                            el().w_full().px(24.0).pb(32.0).child(
                                el().w_full()
                                    .max_w(t::SETTINGS_CONTENT_W)
                                    .child(col_content),
                            ),
                        ),
                )),
        )
}

/// A section's rows in one card, hairlines between them.
fn card(s: &State, section_id: &str, rows: &[(usize, usize)]) -> El {
    let selectable = selectable(s);
    let mut card = ui::card(format!("settings-card-{section_id}"));
    for (n, &(si, ri)) in rows.iter().enumerate() {
        if n > 0 {
            card = card.child(el().h(1.0).mx(16.0).fill(t::line_row()));
        }
        let flat = selectable.iter().position(|p| *p == (si, ri));
        // The fill is the keyboard's selection, shown only once the
        // keyboard has moved it (see `Model::keyboard_moved`).
        let selected = s.settings.keyboard_moved && flat == Some(s.settings.selected);
        card = card.child(setting_row(s, si, ri, selected));
    }
    card
}

/// One row of a card: label and description left, the control right.
/// The row itself is focusable, with the keyboard-only inset ring,
/// so Tab can land on it; a mouse press focuses it without a ring.
fn setting_row(s: &State, si: usize, ri: usize, selected: bool) -> El {
    let setting = &s.settings.sections[si].rows[ri];
    let left = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(ui::words(
            setting.label.to_string(),
            t::ui_strong(),
            t::text_strong(),
        ))
        .child(ui::words(setting.desc.to_string(), t::caption(), t::muted()).wrap());
    row()
        .key(format!("setting-{}", setting.id))
        .w_full()
        .px(16.0)
        .py(11.0)
        .gap(16.0)
        .items_center()
        .fill(if selected {
            t::row_on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t::row_on())
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .focus_ring_radius(t::RADIUS_ROW)
        .child(left)
        .child(control(s, setting))
}

// ------------------------------------------------------------------ controls

/// A choice's name as a control shows it: the registry's lowercase id
/// (`"histogram"`, `"system"`) with its first letter up, the way a
/// picker has always mostly spelled it. A name already capitalized —
/// a font family — is unchanged.
fn titled(name: &str) -> String {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Whether a choice is short enough to draw as segments: few enough
/// options, each short enough to read at a glance. Past that the value
/// is a dropdown button with a menu, which is how the theme — nineteen
/// names — has always wanted to be drawn.
fn segmented_sized(options: &[String]) -> bool {
    options.len() <= 4 && options.iter().all(|o| o.chars().count() <= 16)
}

fn control(s: &State, row: &SettingRow) -> El {
    let id = row.id.clone();
    match &row.kind {
        Kind::Toggle => {
            let on = row.value.as_bool().unwrap_or(false);
            ui::switch(
                &format!("setting-{id}-switch"),
                on,
                true,
                move |s: &mut State| apply_value(s, &id, Value::Bool(!on)),
            )
        }
        Kind::Choice(options) => {
            if segmented_sized(options) {
                let labels: Vec<String> = options.iter().map(|o| titled(o)).collect();
                let refs: Vec<&str> = labels.iter().map(String::as_str).collect();
                let current = row.value.as_choice().unwrap_or_default();
                let selected = options.iter().position(|o| o == current).unwrap_or(0);
                let all = options.clone();
                ui::segmented(
                    &s.pills,
                    &format!("setting-{id}"),
                    &refs,
                    selected,
                    move |s: &mut State, i: usize| {
                        if let Some(choice) = all.get(i) {
                            apply_value(s, &id, Value::Choice(choice.clone()));
                        }
                    },
                )
            } else {
                dropdown_trigger(row)
            }
        }
        Kind::Font(_) => dropdown_trigger(row),
        Kind::Number { .. } => stepper(row),
        Kind::Text => text_row(s, row),
    }
}

/// The stepped number: − and + around the value, one `stepped` notch at
/// a time, clamped at the band. The buttons carry the keyboard-only
/// inset ring from `ui::Button`, like every control on this screen.
fn stepper(setting: &SettingRow) -> El {
    let id = setting.id.clone();
    let dec_id = id.clone();
    let dec_row = setting.clone();
    let dec = Button::new(format!("setting-{id}-dec"), "−")
        .build()
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            apply_value(s, &dec_id, stepped(&dec_row, -1))
        });
    let inc_id = id.clone();
    let inc_row = setting.clone();
    let inc = Button::new(format!("setting-{id}-inc"), "+")
        .build()
        .on_press(move |s: &mut State, _tx: &mut Tx| apply_value(s, &inc_id, stepped(&inc_row, 1)));
    row()
        .key(format!("setting-{id}-stepper"))
        .gap(6.0)
        .items_center()
        .child(dec)
        .child(
            el().w(48.0)
                .items_center()
                .justify_center()
                .child(ui::words(value_text(setting), t::ui(), t::text_strong())),
        )
        .child(inc)
}

/// A text row's field: the draft is applied on Enter and nowhere else —
/// a write per keystroke would be a settings panel that saves a file it
/// is still being typed into. The draft is made in `rebuild`; a row with
/// none (a model that has not been rebuilt since it appeared, which
/// `rebuild` prevents) draws its value as plain text.
fn text_row(s: &State, setting: &SettingRow) -> El {
    let id = setting.id.clone();
    let Some(draft) = s.settings.drafts.get(&id) else {
        return ui::words(value_text(setting), t::ui(), t::text());
    };
    let edit_id = id.clone();
    let enter_id = id.clone();
    let field = text_input(draft, t::ui())
        .key(format!("setting-{id}-field"))
        .on_edit(move |st: &mut State| {
            st.settings
                .drafts
                .entry(edit_id.clone())
                .or_insert_with(|| TextEdit::new(""))
        })
        .on_input_key(move |st: &mut State, ev: &KeyEvent, _tx: &mut Tx| {
            if ev.key == Key::Escape {
                close(st);
                return true;
            }
            if ev.key == Key::Enter {
                let text = st
                    .settings
                    .drafts
                    .get(&enter_id)
                    .map(|d| d.text.clone())
                    .unwrap_or_default();
                apply_value(st, &enter_id, Value::Text(text));
                true
            } else {
                false
            }
        })
        .single_line()
        .label_static(setting.label)
        .w_full()
        .min_w(0.0)
        .color(t::text())
        .no_focus_ring();
    row()
        .key(format!("setting-{id}-box"))
        .w(220.0)
        .h(t::BUTTON_H)
        .px(9.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(t::well())
        .border(1.0, t::line_control())
        .child(field)
}

/// A long choice's trigger: the current value in a button, with a
/// chevron. Pressing it opens (or closes) the menu under it.
fn dropdown_trigger(setting: &SettingRow) -> El {
    let id = setting.id.clone();
    let current = setting.value.as_choice().unwrap_or_default();
    let chosen = match &setting.kind {
        Kind::Choice(options) | Kind::Font(options) => options.iter().position(|o| o == current),
        _ => None,
    };
    row()
        .key(format!("setting-{id}-menu"))
        .h(t::BUTTON_H)
        .px(11.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(t::control())
        .hover_fill(t::on())
        .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
        .press_scale(t::motion::PRESS_SCALE_WIDE)
        .token_press_motion(t::motion::PRESS, t::motion::RELEASE)
        .border(1.0, t::line_control())
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.settings.open_menu = match &s.settings.open_menu {
                Some(open) if open == &id => None,
                _ => Some(id.clone()),
            };
            if let (Some(_), Some(i)) = (&s.settings.open_menu, chosen) {
                tx.scroll_center_unless_visible_in_instant(
                    format!("settings-menu-{id}"),
                    format!("setting-{id}-opt-{i}"),
                );
            }
        })
        .child(ui::words(titled(current), t::ui(), t::text()))
        .child(icon(&ICON_CHEVRON, 12.0).color(t::muted()))
}

/// The open dropdown: a floating card under its trigger, one row per
/// option, the current one checked. Picking applies and closes; the
/// backdrop and esc close without applying.
fn dropdown(s: &State) -> Option<El> {
    let id = s.settings.open_menu.as_ref()?;
    let setting = s
        .settings
        .sections
        .iter()
        .flat_map(|sec| &sec.rows)
        .find(|r| &r.id == id)?;
    let (options, fonts) = match &setting.kind {
        Kind::Choice(options) => (options, false),
        Kind::Font(options) => (options, true),
        _ => return None,
    };
    let current = setting.value.as_choice().unwrap_or_default().to_string();
    let trigger = format!("setting-{id}-menu");
    let mut list = col().w_full().gap(1.0);
    for (i, option) in options.iter().enumerate() {
        let chosen = option == &current;
        let option = option.clone();
        let (label, face) = match fonts {
            true => (option.clone(), t::ui_in(&option)),
            false => (titled(&option), t::ui()),
        };
        let id = id.clone();
        list = list.child(
            row()
                .key(format!("setting-{id}-opt-{i}"))
                .w_full()
                .h(30.0)
                .px(10.0)
                .gap(8.0)
                .items_center()
                .radius(t::RADIUS_ROW)
                .fill(if chosen {
                    t::on()
                } else {
                    rune::Color::TRANSPARENT
                })
                .hover_fill(t::row_on())
                .focusable(true)
                .focus_ring(2.0, -2.0, t::accent())
                .on_press(move |s: &mut State, _tx: &mut Tx| {
                    apply_value(s, &id, Value::Choice(option.clone()));
                    s.settings.open_menu = None;
                })
                .child(
                    ui::words(
                        label,
                        face,
                        if chosen {
                            t::text_strong()
                        } else {
                            t::text_soft()
                        },
                    )
                    .min_w(0.0)
                    .truncate(),
                )
                .child(ui::spring())
                .child(if chosen {
                    ui::words("✓", t::ui(), t::accent_text())
                } else {
                    ui::words("", t::ui(), t::accent_text())
                }),
        );
    }
    let list = ui::bar(list.scroll(Default::default()).max_h(320.0));
    Some(
        ui::floating(format!("settings-menu-{id}"))
            .anchored_fit(trigger, Side::Bottom, Align::Start, 6.0)
            .w(if fonts { 310.0 } else { 280.0 })
            .px(6.0)
            .py(6.0)
            .on_escape(|s: &mut State, _tx: &mut Tx| s.settings.open_menu = None)
            .child(list),
    )
}

// ----------------------------------------------------------------- shortcuts

/// One mode's card: command and description left, its keycaps right.
fn shortcut_card(group: &ShortcutGroup) -> El {
    let mut card = ui::card(format!("settings-shortcuts-{}", group.mode));
    for (n, entry) in group.rows.iter().enumerate() {
        if n > 0 {
            card = card.child(el().h(1.0).mx(16.0).fill(t::line_row()));
        }
        let mut caps = row().gap(4.0);
        for chord in &entry.chords {
            caps = caps.child(ui::kbd(&keys::keycap(chord)));
        }
        card = card.child(
            col()
                .w_full()
                .px(16.0)
                .py(8.0)
                .gap(2.0)
                .child(
                    row()
                        .w_full()
                        .gap(10.0)
                        .items_center()
                        .child(ui::mono(entry.name.clone()).grow(1.0).min_w(0.0).truncate())
                        .child(caps),
                )
                .child(ui::words(entry.doc.clone(), t::caption(), t::muted()).wrap()),
        );
    }
    card
}
