//! Go to: one field over everything the window can show or do. `⌘K`, or a
//! press on the title bar's field.
//!
//! At rest it lists the screens, the other repositories and worktrees, and
//! the commands; a
//! query adds changed files, branches and commits. Picking a place goes
//! there. Picking a command runs it by its shared name, as its key would.

use std::path::PathBuf;

use gitten_app::panes::files::{Entry, Section};
use gitten_core::status::PathBytes;
use rune::{Align, El, Key, KeyEvent, Side, TextEdit, Tx, col, el, icon, row, text_input};

use crate::screens::{branches, changes, history, settings};
use crate::state::{Popover, Screen, State};
use crate::tokens as t;
use crate::ui;

/// Matches listed from each kind that can have thousands.
const MOST: usize = 8;

#[derive(Default)]
pub struct Model {
    query: TextEdit,
    items: Vec<Item>,
    selected: usize,
}

struct Item {
    section: &'static str,
    label: String,
    /// What tells it apart from its neighbours: a directory, a sha.
    detail: String,
    keys: String,
    go: Go,
}

#[derive(Clone)]
enum Go {
    Screen(Screen),
    Repo(PathBuf),
    Desk(Vec<u8>),
    File(Section, PathBytes),
    Branch(String),
    Commit(String),
    Command(&'static str),
}

/// The commands offered, by shared name, with the key the menu gives them
/// where the keymap has none.
const COMMANDS: [(&str, &str, &str); 26] = [
    ("project.browse", "Open repository…", "⌘O"),
    ("project.switch", "Switch repository", ""),
    ("desks.picker", "Open a worktree or branch", "⌘T"),
    ("repo.push", "Push", "⇧⌘P"),
    ("repo.pull", "Pull", ""),
    ("repo.fetch", "Fetch", ""),
    ("files.stash", "Stash changes", ""),
    (
        "files.generate-commit-message",
        "Generate commit message",
        "",
    ),
    ("history.undo", "Undo last HEAD move", ""),
    ("history.redo", "Redo last HEAD move", ""),
    ("operation.continue", "Continue", ""),
    ("operation.skip", "Skip commit", ""),
    ("operation.abort", "Abort", ""),
    ("diff.cycle-layout", "Unified or split diff", ""),
    ("diff.cycle-wrap", "Wrap lines", ""),
    ("workspace.toggle-sidebar", "Sidebar", "⌘B"),
    ("workspace.toggle-inspector", "Right panel", "⌥⌘B"),
    ("repo.refresh", "Refresh", ""),
    ("sidebar.move-up", "Move worktree up", ""),
    ("sidebar.move-down", "Move worktree down", ""),
    ("worktrees.sort-recent", "Sort worktrees by recent", ""),
    ("worktrees.sort-name", "Sort worktrees by name", ""),
    ("worktrees.sort-manual", "Sort worktrees manually", ""),
    ("project.sort-recent", "Sort repositories by recent", ""),
    ("project.sort-name", "Sort repositories by name", ""),
    ("project.sort-manual", "Sort repositories manually", ""),
];

pub fn is_open(s: &State) -> bool {
    s.popover == Some(Popover::Palette)
}

pub fn toggle(s: &mut State, tx: &mut Tx) {
    if is_open(s) {
        close(s);
        return;
    }
    s.close_desk_picker();
    s.popover = Some(Popover::Palette);
    s.palette.query = TextEdit::new("");
    s.palette.selected = 0;
    fill(s);
    tx.focus("palette-query", true);
}

fn close(s: &mut State) {
    if is_open(s) {
        s.popover = None;
    }
}

/// Works out the rows. On open and on each edit, never on the render path.
fn fill(s: &mut State) {
    let query = s.palette.query.text.trim().to_lowercase();
    let mut items = Vec::new();
    let hit = |text: &str| query.is_empty() || text.to_lowercase().contains(&query);
    let item = |section, label: String, detail: String, go| Item {
        section,
        label,
        detail,
        keys: String::new(),
        go,
    };
    for (screen, name) in [
        (Screen::Changes, "Changes"),
        (Screen::Review, "Review"),
        (Screen::History, "History"),
        (Screen::Branches, "Branches"),
        (Screen::Operations, "Operations"),
        (Screen::Settings, "Settings"),
    ] {
        if screen != s.screen && hit(name) {
            items.push(item(
                "Screens",
                name.into(),
                String::new(),
                Go::Screen(screen),
            ));
        }
    }
    for repo in crate::repos::others(s, !query.is_empty(), hit).take(MOST) {
        items.push(item(
            "Repositories",
            repo.name.clone(),
            repo.place.clone(),
            Go::Repo(repo.root.clone()),
        ));
    }
    for desk in s
        .desks
        .iter()
        .filter(|d| !d.here && hit(&d.name))
        .take(MOST)
    {
        items.push(item(
            "Worktrees",
            desk.name.clone(),
            String::new(),
            Go::Desk(desk.raw_path.clone()),
        ));
    }
    if !query.is_empty() {
        let mut files: Vec<Item> = Vec::new();
        for entry in s.files.rows() {
            if let Entry::File(f) = entry
                && hit(&f.path_text)
                && files.len() < MOST
            {
                files.push(item(
                    "Changed files",
                    f.name.clone(),
                    f.dir.clone(),
                    Go::File(f.section, f.path.clone()),
                ));
            }
        }
        items.append(&mut files);
        items.extend(
            s.local
                .iter()
                .map(|b| b.display())
                .filter(|name| hit(name) && !s.desks.iter().any(|d| d.name == *name))
                .take(MOST)
                .map(|name| {
                    item(
                        "Branches",
                        name.to_string(),
                        String::new(),
                        Go::Branch(name.to_string()),
                    )
                }),
        );
        items.extend(
            s.commits
                .commits()
                .iter()
                .filter(|c| hit(&c.subject) || c.sha.starts_with(&query))
                .take(MOST)
                .map(|c| {
                    item(
                        "Commits",
                        c.subject.clone(),
                        c.short.clone(),
                        Go::Commit(c.sha.clone()),
                    )
                }),
        );
    }
    for (name, label, chord) in COMMANDS {
        if !hit(label) || !offered(s, name) {
            continue;
        }
        let mode = name.split('.').next().unwrap_or("");
        let mut item = item("Commands", label.into(), String::new(), Go::Command(name));
        item.keys = match chord {
            // Those keys are a focused row's, and here one is in the palette.
            "" if mode == "sidebar" => String::new(),
            "" => crate::keys::cap(s, mode, name),
            chord => chord.into(),
        };
        items.push(item);
    }
    let m = &mut s.palette;
    m.selected = m.selected.min(items.len().saturating_sub(1));
    m.items = items;
}

/// Whether `command` has anything to act on now.
fn offered(s: &State, command: &str) -> bool {
    match command {
        "operation.continue" | "operation.abort" => s.operation.is_some(),
        "operation.skip" => s.operation.is_some_and(|o| o.can_skip()),
        "files.stash" => s.files.changed() > 0,
        "files.generate-commit-message" => !s.host.commit_generate.is_empty(),
        _ => true,
    }
}

fn go(s: &mut State, at: usize, tx: &mut Tx) {
    let Some(go) = s.palette.items.get(at).map(|i| i.go.clone()) else {
        return;
    };
    close(s);
    // Whatever opens may take the keys; nothing in the chrome should.
    tx.blur();
    match go {
        Go::Screen(Screen::Settings) => settings::open(s, tx),
        Go::Screen(screen) => s.show(screen),
        Go::Repo(root) => crate::repos::open_recent(s, root, tx),
        Go::Desk(path) => s.open_desk(&path),
        Go::File(section, path) => {
            s.show(Screen::Changes);
            changes::go_to(s, section, &path, tx);
            // A row of a long list is built once it is scrolled to.
            tx.focus_when_shown(changes::row_key(section, &path.to_string_lossy()), false);
        }
        Go::Branch(name) => {
            branches::select(s, &name);
            // A row of a long list is built once it is scrolled to.
            tx.focus_when_shown(format!("branch-{name}"), false);
        }
        Go::Commit(sha) => {
            s.show(Screen::History);
            history::select(s, &sha, tx);
        }
        Go::Command(name) => crate::desks::command(s, name, tx),
    }
}

fn query_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('k') || ev.key == Key::Escape {
        close(s);
        tx.blur();
        return true;
    }
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    let last = s.palette.items.len().saturating_sub(1);
    let m = &mut s.palette;
    match &ev.key {
        Key::Down => m.selected = (m.selected + 1).min(last),
        Key::Up => m.selected = m.selected.saturating_sub(1),
        Key::Enter => {
            go(s, s.palette.selected, tx);
            return true;
        }
        _ => return false,
    }
    tx.scroll_into_view(format!("palette-{}", s.palette.selected));
    true
}

pub fn backdrop() -> El {
    el().key("palette-backdrop")
        .w_full()
        .h_full()
        .anchored_backdrop("goto")
        .on_press(|s: &mut State, _tx: &mut Tx| close(s))
}

pub fn overlay(s: &State) -> El {
    let m = &s.palette;
    let field = text_input(&m.query, t::ui())
        .key("palette-query")
        .on_edit(|s: &mut State| &mut s.palette.query)
        .on_input_change(|s: &mut State, _tx: &mut Tx| {
            s.palette.selected = 0;
            fill(s);
        })
        .on_input_key(query_key)
        .single_line()
        .label_static("Go to")
        .placeholder(
            "Screen, repository, file, branch, commit or command",
            t::muted(),
        )
        .w_full()
        .min_w(0.0)
        .color(t::text())
        .no_focus_ring();
    let search = row()
        .key("palette-search")
        .w_full()
        .h(34.0)
        .px(9.0)
        .gap(6.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(t::well())
        .border(1.0, t::line_control())
        .child(icon(&ui::ICON_FILTER, 13.0).color(t::muted()))
        .child(field);
    let mut list = col().key("palette-list").w_full().gap(1.0).px(8.0);
    let mut section = "";
    for (i, item) in m.items.iter().enumerate() {
        if item.section != section {
            section = item.section;
            list = list.child(
                el().key(format!("palette-{section}"))
                    .pt(if i == 0 { 2.0 } else { 10.0 })
                    .pb(4.0)
                    .px(8.0)
                    .child(ui::section(section)),
            );
        }
        list = list.child(item_row(item, i, i == m.selected));
    }
    if m.items.is_empty() {
        list = list.child(el().px(8.0).py(10.0).child(ui::muted("no matches")));
    }
    ui::floating("palette")
        .anchored_fit("goto", Side::Bottom, Align::Start, 6.0)
        .w(480.0)
        .py(8.0)
        .gap(6.0)
        .on_escape(|s: &mut State, tx: &mut Tx| {
            close(s);
            tx.blur();
        })
        .child(el().w_full().px(8.0).child(search))
        .child(ui::bar(list.scroll(Default::default()).max_h(420.0)))
}

fn item_row(item: &Item, i: usize, selected: bool) -> El {
    let mut r = row()
        .key(format!("palette-{i}"))
        .w_full()
        .min_w(0.0)
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if selected {
            t::on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_fill(t::on())
        .on_press(move |s: &mut State, tx: &mut Tx| go(s, i, tx))
        .child(ui::ui(item.label.clone()).min_w(0.0).truncate());
    if !item.detail.is_empty() {
        r = r.child(
            ui::mono_muted(item.detail.clone())
                .min_w(0.0)
                .shrink_by(4.0)
                .truncate_head(),
        );
    }
    r = r.child(ui::spring());
    if !item.keys.is_empty() {
        r = r.child(ui::kbd(&item.keys));
    }
    r
}
