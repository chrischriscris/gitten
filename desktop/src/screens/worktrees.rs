//! A repository's page: every worktree of it in one table, and several
//! removed at once.
//!
//! The rows are the sidebar's own answers (`gitten_app::checkouts`), so the
//! two never disagree. What a filter takes and what may not be removed is
//! decided in `gitten_core::checkouts`.

use std::collections::HashSet;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use gitten_app::act::Client;
use gitten_app::verbs::Write;
use gitten_app::{GitOpener, Opener, clock};
use gitten_core::checkouts::{Checkout, Filter, State as Standing};
use gitten_core::{refs, time};
use rune::{Align, Color, El, Tx, col, el, row};

use crate::notice;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Check};

/// The window's own verb behind the Remove button: what is picked, by now.
const REMOVE: &str = "worktrees.remove-picked";

#[derive(Default)]
pub struct Model {
    /// The repository it shows. `None` is the one the window is on.
    root: Option<PathBuf>,
    filter: Filter,
    /// The worktrees picked, by path.
    picked: HashSet<Vec<u8>>,
    /// How many are being removed right now.
    removing: usize,
}

/// Shows the page of the repository at `root`.
pub fn open(s: &mut State, root: &Path) {
    if root_of(s).as_deref() != Some(root) || s.screen != Screen::Worktrees {
        let removing = s.worktrees_page.removing;
        s.worktrees_page = Model {
            root: Some(root.to_path_buf()),
            removing,
            ..Model::default()
        };
    }
    s.show(Screen::Worktrees);
}

/// The repository the page is about.
pub fn root_of(s: &State) -> Option<PathBuf> {
    s.worktrees_page
        .root
        .clone()
        .or_else(|| s.project.as_ref().map(|p| p.root.clone()))
}

/// Its name and how many worktrees it has, for the header.
pub fn heading(s: &State) -> (String, String) {
    let root = root_of(s).unwrap_or_default();
    let name = root
        .file_name()
        .map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let count = crate::sidebar::checkouts(s, &root).0.len();
    (name, ui::count(count, "worktree"))
}

/// Those picked that can still go: one removed or opened since is not among
/// them.
fn picked<'a>(m: &Model, rows: &'a [Checkout], root: &Path, here: &[u8]) -> Vec<&'a Checkout> {
    rows.iter()
        .filter(|c| m.picked.contains(&c.path))
        .filter(|c| c.kept(root.as_os_str().as_bytes(), here).is_none())
        .collect()
}

/// Runs `command` if it is this page's. False for any other.
pub fn verb(s: &mut State, command: &str) -> bool {
    if command != REMOVE {
        return false;
    }
    let Some(root) = root_of(s) else {
        return true;
    };
    let (rows, _) = crate::sidebar::checkouts(s, &root);
    // Only what was seen to be uncommitted is thrown away. One that has been
    // written in since is refused by git, which looks again.
    let all: Vec<(Vec<u8>, bool)> = picked(&s.worktrees_page, &rows, &root, &s.here_bytes)
        .iter()
        .map(|c| (c.path.clone(), c.uncommitted_files() > 0))
        .collect();
    if all.is_empty() {
        return true;
    }
    let count = all.len();
    let repo = GitOpener.open(&root);
    if s.submit(Box::new(Write::worktrees_remove(&repo, all))) {
        s.worktrees_page.removing = count;
    }
    true
}

/// A removal finished, wholly or not: what is left is read again.
pub fn removed(s: &mut State, tx: &mut Tx) {
    s.worktrees_page.removing = 0;
    s.worktrees_page.picked.clear();
    if let Some(root) = root_of(s) {
        crate::sidebar::read_again(s, &root, tx);
    }
}

/// The Remove button. It says what it does, so it asks only where something
/// would be lost for good.
fn remove(s: &mut State) {
    let Some(root) = root_of(s) else { return };
    let (rows, _) = crate::sidebar::checkouts(s, &root);
    let going = picked(&s.worktrees_page, &rows, &root, &s.here_bytes);
    let files: usize = going.iter().map(|c| c.uncommitted_files()).sum();
    let detached = going.iter().filter(|c| c.detached()).count();
    let mut lost = Vec::new();
    if files > 0 {
        lost.push(ui::count(files, "uncommitted file"));
    }
    if detached > 0 {
        lost.push(format!("{detached} on no branch"));
    }
    if lost.is_empty() {
        notice::run(s, REMOVE);
        return;
    }
    let question = format!(
        "Remove {}, with {}?",
        ui::count(going.len(), "worktree"),
        lost.join(" and ")
    );
    notice::ask(s, &question, REMOVE);
}

// -------------------------------------------------------------- the look

pub fn body(s: &State) -> El {
    let root = root_of(s).unwrap_or_default();
    let m = &s.worktrees_page;
    let (rows, read) = crate::sidebar::checkouts(s, &root);
    let main = root.as_os_str().as_bytes();
    let trunk = rows
        .iter()
        .find(|c| c.trunk)
        .map_or("trunk", |c| c.name.as_str());
    let shown: Vec<&Checkout> = rows.iter().filter(|c| m.filter.takes(c)).collect();
    let now = clock::now();
    let mut table = col()
        .key("worktrees-table")
        .w_full()
        .child(head(s, &shown, main, trunk));
    for c in &shown {
        table = table.child(line(s, &root, c, main, now));
    }
    if shown.is_empty() {
        let none = if read { "No worktrees" } else { "Loading" };
        table = table.child(el().px(12.0).py(14.0).child(ui::muted(none)));
    }
    let page = ui::bar(
        col()
            .key("worktrees-page")
            .w_full()
            .h_full()
            .min_h(0.0)
            .pl(t::PAGE_PL)
            .pr(t::PAGE_PL)
            .pt(4.0)
            .pb(t::PAGE_PB)
            .child(tools(s, &root, &rows, trunk))
            .child(table)
            .scroll(Default::default()),
    );
    let going = picked(m, &rows, &root, &s.here_bytes);
    let dock = (m.removing > 0 || !going.is_empty()).then(|| selection(m, &going, trunk));
    let fade = dock.is_some();
    let notice = s.notice.as_ref().map(notice::view);
    row().w_full().h_full().min_h(0.0).child(ui::docked(
        "worktrees",
        page,
        fade,
        notice.into_iter().chain(dock).collect(),
    ))
}

fn name_of(filter: Filter, trunk: &str) -> String {
    match filter {
        Filter::All => "All".into(),
        Filter::Uncommitted => "Uncommitted".into(),
        Filter::Ahead => format!("Ahead of {trunk}"),
        Filter::Clean => "Clean".into(),
    }
}

fn tools(s: &State, root: &Path, rows: &[Checkout], trunk: &str) -> El {
    let names = Filter::ALL.map(|f| name_of(f, trunk));
    let segments = Filter::ALL
        .iter()
        .zip(&names)
        .map(|(f, name)| ui::Segment::new(name).count(rows.iter().filter(|c| f.takes(c)).count()))
        .collect();
    let at = Filter::ALL
        .iter()
        .position(|f| *f == s.worktrees_page.filter);
    let mut line = row()
        .key("worktrees-tools")
        .w_full()
        .shrink_by(0.0)
        .pb(12.0)
        .items_center()
        .child(
            ui::Segmented::new("worktrees-filter", segments, at)
                .build(&s.pills, |s, i, _| s.worktrees_page.filter = Filter::ALL[i]),
        )
        .child(ui::spring());
    // The picker behind it is of the repository the window is on.
    if s.project.as_ref().is_some_and(|p| p.root == root) {
        line = line.child(
            Button::new("worktrees-new", "New worktree")
                .icon(&ui::ICON_PLUS, t::idle())
                .build()
                .on_press(|s: &mut State, tx: &mut Tx| crate::desks::open(s, tx)),
        );
    }
    line
}

/// A cell of the table, `share` of its width.
fn cell(share: f32) -> El {
    row()
        .flex_basis(0.0)
        .grow(share)
        .min_w(0.0)
        .px(12.0)
        .gap(6.0)
        .items_center()
}

const WORKTREE: f32 = 40.0;
const UNCOMMITTED: f32 = 20.0;
const COMMITS: f32 = 16.0;
const BEHIND: f32 = 13.0;
const UPDATED: f32 = 11.0;

fn head(s: &State, shown: &[&Checkout], main: &[u8], trunk: &str) -> El {
    let m = &s.worktrees_page;
    let can: Vec<Vec<u8>> = shown
        .iter()
        .filter(|c| c.kept(main, &s.here_bytes).is_none())
        .map(|c| c.path.clone())
        .collect();
    let on = can.iter().filter(|path| m.picked.contains(*path)).count();
    let check = match on {
        0 => Check::Off,
        n if n == can.len() => Check::On,
        _ => Check::Part,
    };
    let all = ui::checkbox("worktrees-all", check, "Select all");
    let all = if can.is_empty() {
        all.opacity(0.0).inert()
    } else {
        all.on_press(move |s: &mut State, _: &mut Tx| {
            s.drop_question();
            let picked = &mut s.worktrees_page.picked;
            if check == Check::On {
                picked.retain(|path| !can.contains(path));
            } else {
                picked.extend(can.iter().cloned());
            }
        })
    };
    let title = |text: String| ui::words(text, t::caption(), t::muted()).truncate();
    row()
        .key("worktrees-head")
        .w_full()
        .h(34.0)
        .shrink_by(0.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .child(
            cell(WORKTREE)
                .gap(10.0)
                .child(all)
                .child(title("Worktree".into())),
        )
        .child(cell(UNCOMMITTED).child(title("Uncommitted".into())))
        .child(cell(COMMITS).child(title("Commits".into())))
        .child(cell(BEHIND).child(title(format!("Behind {trunk}"))))
        .child(cell(UPDATED).justify_end().child(title("Updated".into())))
}

fn line(s: &State, root: &Path, c: &Checkout, main: &[u8], now: i64) -> El {
    let m = &s.worktrees_page;
    let text = String::from_utf8_lossy(&c.path).into_owned();
    let on = m.picked.contains(&c.path);
    let quiet = |text: String, color| ui::words(text, t::caption(), color).shrink_by(0.0);
    let check = match c.kept(main, &s.here_bytes) {
        // The column keeps its place where there is nothing to pick.
        Some(_) => el().size(16.0, 16.0).shrink_by(0.0),
        None => {
            let path = c.path.clone();
            let check = if on { Check::On } else { Check::Off };
            ui::checkbox(format!("pick:{text}"), check, "Select").on_press(
                move |s: &mut State, _: &mut Tx| {
                    s.drop_question();
                    let picked = &mut s.worktrees_page.picked;
                    if !picked.remove(&path) {
                        picked.insert(path.clone());
                    }
                },
            )
        }
    };
    let standing = c.state();
    let (prefix, own) = c.name_parts();
    let name = cell(WORKTREE)
        .gap(10.0)
        .child(check)
        .child(ui::dot(crate::sidebar::dot(c, standing), 8.0).shrink_by(0.0))
        .child(
            row()
                .min_w(0.0)
                .items_center()
                .help(gitten_app::projects::shown(
                    &gitten_app::checkouts::path_of(c),
                ))
                .children(
                    (!prefix.is_empty())
                        .then(|| ui::words(prefix.to_string(), t::ui(), t::muted()).shrink_by(0.0)),
                )
                .child(
                    ui::words(own.to_string(), t::ui(), t::text_strong())
                        .min_w(0.0)
                        .truncate(),
                ),
        )
        .children(c.agent().then(|| quiet("✦".into(), t::ai())));
    let mut uncommitted = cell(UNCOMMITTED).clip_x();
    if let Standing::Stopped(op) = standing {
        uncommitted = uncommitted.child(quiet(op.kind.word().to_string(), t::warn()));
    }
    if let Some(u) = c.uncommitted.filter(|u| u.files > 0) {
        uncommitted = uncommitted
            .child(ui::words(ui::count(u.files, "file"), t::ui(), t::text()).shrink_by(0.0))
            .children((u.added > 0).then(|| quiet(format!("+{}", u.added), t::good())))
            .children((u.removed > 0).then(|| quiet(format!("−{}", u.removed), t::bad())));
    }
    let commits = match c.ahead.unwrap_or(0) {
        0 => String::new(),
        n if c.trunk => format!("{n} unpushed"),
        n => ui::count(n as usize, "commit"),
    };
    let behind = match c.behind.unwrap_or(0) {
        0 => String::new(),
        n => refs::behind_text(n),
    };
    let updated = c.when.map_or(String::new(), |when| time::ago(when, now));
    let (at, path) = (root.to_path_buf(), c.path.clone());
    row()
        .key(format!("row:{text}"))
        .w_full()
        .h(38.0)
        .shrink_by(0.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .fill(if on { t::row_on() } else { Color::TRANSPARENT })
        .hover_fill(if on { t::row_on() } else { t::row_hover() })
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .label(c.name.clone())
        .on_press(move |s: &mut State, tx: &mut Tx| crate::sidebar::open(s, &at, &path, tx))
        .child(name)
        .child(uncommitted)
        .child(cell(COMMITS).child(ui::words(commits, t::ui(), t::text()).truncate()))
        .child(cell(BEHIND).child(ui::words(behind, t::ui(), t::muted()).truncate()))
        .child(
            cell(UPDATED)
                .justify_end()
                .child(ui::words(updated, t::ui(), t::muted()).truncate()),
        )
}

/// What is picked, what goes with it, and the way to remove it.
fn selection(m: &Model, going: &[&Checkout], trunk: &str) -> El {
    let boxed = ui::dock_box("worktrees-picked");
    let line = row()
        .w_full()
        .pl(18.0)
        .pr(12.0)
        .py(12.0)
        .gap(8.0)
        .items_center();
    if m.removing > 0 {
        let text = format!("Removing {}", ui::count(m.removing, "worktree"));
        return boxed.child(line.child(ui::words(text, t::ui_strong(), t::text_strong())));
    }
    let files: usize = going.iter().map(|c| c.uncommitted_files()).sum();
    let commits: u32 = going.iter().filter_map(|c| c.ahead).sum();
    let holds = match files {
        0 => ui::muted(match commits {
            0 => "Nothing uncommitted".to_string(),
            n => format!(
                "Nothing uncommitted, {} not on {trunk}",
                ui::count(n as usize, "commit")
            ),
        }),
        n => ui::words(ui::count(n, "uncommitted file"), t::caption(), t::warn()),
    };
    boxed.child(
        line.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .align(Align::Start)
                .child(ui::words(
                    ui::count(going.len(), "worktree"),
                    t::ui_strong(),
                    t::text_strong(),
                ))
                .child(holds),
        )
        .child(
            Button::new("worktrees-clear", "Clear")
                .ghost()
                .build()
                .on_press(|s: &mut State, _: &mut Tx| {
                    s.drop_question();
                    s.worktrees_page.picked.clear();
                }),
        )
        .child(
            Button::new("worktrees-remove", "Remove, keep branches")
                .build()
                .on_press(|s: &mut State, _: &mut Tx| remove(s)),
        ),
    )
}
