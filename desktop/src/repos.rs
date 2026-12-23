//! The repositories: the list hanging from the sidebar's heading, the one a window
//! outside any repository opens on, and moving the window from one to
//! another.
//!
//! The window is on one repository at a time. Picking another resolves it on
//! a thread, then reads it beside the one on screen, and shows it once it has
//! something to show, so a switch is one change and not a window filling in.
//! The list itself, shared by every client, is `gitten_app::projects`.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::{clock, projects};
use gitten_core::desks::Opened;
use rune::{
    Align, El, FileDialogOptions, Key, KeyEvent, Side, TextEdit, Tx, col, el, icon, row, text_input,
};

use crate::state::{Popover, Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button};

/// How long a switch waits for the repository's slow reads before showing it
/// without them, as a launch does.
const WAIT_S: f64 = 0.15;

#[derive(Default)]
pub struct Model {
    /// The recent repositories, as last read, then the ones nearby that were
    /// never opened.
    pub rows: Vec<projects::Listed>,
    listing: Option<Receiver<Vec<projects::Listed>>>,
    filter: TextEdit,
    /// The rows the filter names, by index.
    shown: Vec<usize>,
    selected: usize,
    opening: Option<Receiver<Result<Landing, String>>>,
    next: Option<Next>,
    /// The first page has put the keys in its search field.
    ready: bool,
    /// A folder is being dragged over the window.
    dropping: bool,
    titled: String,
}

/// The repository picked, reading out of sight.
struct Next {
    state: Box<State>,
    /// The frame clock past which it shows without its slow reads.
    late_at: f64,
}

/// Where a pick lands, worked out off the UI thread.
pub struct Landing {
    pub root: PathBuf,
    pub checkout: PathBuf,
    pub desks: PathBuf,
    pub opened: Opened,
    pub first_run: bool,
}

/// What was picked, which decides the checkout it opens.
enum Pick {
    /// A repository from the list: the worktree it was left on.
    Recent(PathBuf),
    /// A folder: the checkout it is in.
    Folder(PathBuf),
}

/// Why `path` cannot be opened.
pub fn refusal(path: &Path) -> String {
    let shown = projects::shown(path);
    if path.exists() {
        format!("{shown} is not a git repository")
    } else {
        format!("{shown} was not found")
    }
}

// -------------------------------------------------------------- the list

/// A window with no repository: its list is all it has, so it is read before
/// the first frame.
pub fn start(s: &mut State) {
    s.repos.rows = projects::list();
    refilter(&mut s.repos);
    list_after(s, || {});
}

/// Notes the window's repository as the last one opened.
pub fn opened(s: &mut State) {
    let Some(root) = s.project.as_ref().map(|p| p.root.clone()) else {
        return;
    };
    list_after(s, move || {
        projects::record(&root);
    });
}

fn remove(s: &mut State, root: &Path) {
    forget(&mut s.repos, root);
    let root = root.to_path_buf();
    list_after(s, move || {
        projects::remove(&root);
    });
}

/// Takes `root`'s row out. The row the keys are on stays under them; the one
/// taken out hands them to the row that comes into its place.
fn forget(m: &mut Model, root: &Path) {
    let on = m.shown.get(m.selected).map(|&i| m.rows[i].root.clone());
    m.rows.retain(|r| r.root != root);
    refilter(m);
    if let Some(at) = m
        .shown
        .iter()
        .position(|&i| Some(&m.rows[i].root) == on.as_ref())
    {
        m.selected = at;
    }
}

/// Reads the list again once `change` is made. A list still being read is
/// from before it, and its answer goes unheard.
fn list_after(s: &mut State, change: impl FnOnce() + Send + 'static) {
    let dirs = s.host.projects.clone();
    s.repos.listing = Some(s.spawn_read(move |_| {
        change();
        let mut rows = projects::list();
        rows.extend(projects::nearby(&rows, &dirs));
        rows
    }));
}

fn refilter(m: &mut Model) {
    let query = m.filter.text.trim().to_lowercase();
    // At rest the ones opened before are enough to pick from.
    let all = !query.is_empty() || m.rows.iter().all(|r| r.found);
    m.shown = (0..m.rows.len())
        .filter(|&i| {
            let r = &m.rows[i];
            (all || !r.found)
                && (r.name.to_lowercase().contains(&query)
                    || r.place.to_lowercase().contains(&query))
        })
        .collect();
    m.selected = m.selected.min(m.shown.len().saturating_sub(1));
}

fn is_here(s: &State, root: &Path) -> bool {
    s.project.as_ref().is_some_and(|p| p.root == root)
}

/// The other repositories a query names, for Go to: with `found`, those
/// never opened too.
pub fn others<'a>(
    s: &'a State,
    found: bool,
    hit: impl Fn(&str) -> bool + 'a,
) -> impl Iterator<Item = &'a projects::Listed> + 'a {
    s.repos
        .rows
        .iter()
        .filter(move |r| (found || !r.found) && !r.missing && !is_here(s, &r.root) && hit(&r.name))
}

// ----------------------------------------------------------- the switch

/// Opens the repository at `root`, from the list.
pub fn open_recent(s: &mut State, root: PathBuf, tx: &mut Tx) {
    if is_here(s, &root) {
        close(s);
        tx.blur();
        return;
    }
    pick(s, Pick::Recent(root), tx);
}

/// Opens the checkout at `path`, whichever repository it is of.
pub fn open_checkout(s: &mut State, path: PathBuf, tx: &mut Tx) {
    pick(s, Pick::Folder(path), tx);
}

/// Asks for a folder, and opens the repository it is in.
pub fn browse(s: &mut State, tx: &mut Tx) {
    close(s);
    let options = FileDialogOptions {
        title: "Open repository".into(),
        directory: s
            .project
            .as_ref()
            .and_then(|p| p.root.parent())
            .map(Path::to_path_buf),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, answer, tx: &mut Tx| match answer {
        Ok(Some(folder)) => pick(s, Pick::Folder(folder), tx),
        Ok(None) => {}
        Err(e) => s.say_failed(&format!("cannot choose a folder: {e}")),
    });
}

fn dropped(s: &mut State, folders: &[PathBuf], tx: &mut Tx) {
    s.repos.dropping = false;
    if let Some(folder) = folders.first() {
        pick(s, Pick::Folder(folder.clone()), tx);
    }
}

fn pick(s: &mut State, pick: Pick, tx: &mut Tx) {
    close(s);
    tx.blur();
    // The last pick wins over one still on its way.
    s.repos.next = None;
    s.repos.opening = Some(s.spawn_read(move |_| resolve(pick)));
}

fn resolve(pick: Pick) -> Result<Landing, String> {
    let path = match &pick {
        Pick::Recent(path) | Pick::Folder(path) => path,
    };
    let found = projects::find(path).ok_or_else(|| refusal(path))?;
    let desks = gitten_app::desks::file(path).unwrap_or(found.desks);
    let (opened, first_run) = gitten_app::desks::load(&desks);
    let left_on = opened
        .last()
        .map(crate::state::path_from_bytes)
        .filter(|p| matches!(pick, Pick::Recent(_)) && p.is_dir());
    Ok(Landing {
        checkout: left_on.unwrap_or(found.checkout),
        root: found.root,
        desks,
        opened,
        first_run,
    })
}

/// Every poll. True when something on screen changed.
pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.screen == Screen::Repositories && !s.repos.ready {
        s.repos.ready = true;
        tx.focus("repos-filter", false);
    }
    if let Some(rx) = &s.repos.listing {
        match rx.try_recv() {
            Ok(rows) => {
                s.repos.listing = None;
                changed |= s.repos.rows != rows;
                s.repos.rows = rows;
                refilter(&mut s.repos);
            }
            Err(TryRecvError::Disconnected) => s.repos.listing = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    if let Some(rx) = &s.repos.opening {
        match rx.try_recv() {
            Ok(answer) => {
                s.repos.opening = None;
                match answer {
                    Ok(landing) => land(s, landing, tx),
                    Err(why) => {
                        s.say_failed(&why);
                        // The list may say it is still there.
                        list_after(s, || {});
                    }
                }
                changed = true;
            }
            Err(TryRecvError::Disconnected) => s.repos.opening = None,
            Err(TryRecvError::Empty) => {}
        }
    }
    if let Some(next) = &mut s.repos.next {
        let now = tx.clock();
        if next.state.ready(now >= next.late_at) {
            if let Some(next) = s.repos.next.take() {
                s.become_next(*next.state);
                opened(s);
                changed = true;
            }
        } else if now < next.late_at {
            tx.wake_at(next.late_at);
        }
    }
    let title = s.project.as_ref().map_or("gitten", |p| p.name.as_str());
    if s.repos.titled != title {
        s.repos.titled = title.to_string();
        tx.set_title(title.to_string());
    }
    changed
}

fn land(s: &mut State, landing: Landing, tx: &mut Tx) {
    if is_here(s, &landing.root) {
        // A folder of the repository already open: its worktree.
        use std::os::unix::ffi::OsStrExt;
        s.open_desk(landing.checkout.as_os_str().as_bytes());
        return;
    }
    let late_at = tx.clock() + WAIT_S;
    tx.wake_at(late_at);
    s.repos.next = Some(Next {
        state: Box::new(s.beside(landing)),
        late_at,
    });
}

// ------------------------------------------------------------- the keys

pub fn is_open(s: &State) -> bool {
    s.popover == Some(Popover::Repos)
}

pub fn toggle(s: &mut State, tx: &mut Tx) {
    if is_open(s) {
        close(s);
        return;
    }
    s.close_desk_picker();
    s.popover = Some(Popover::Repos);
    s.repos.filter = TextEdit::new("");
    refilter(&mut s.repos);
    // On the one before this, so going back and forth is a press and ↵.
    s.repos.selected = s
        .repos
        .shown
        .iter()
        .position(|&i| !is_here(s, &s.repos.rows[i].root))
        .unwrap_or(0);
    list_after(s, || {});
    tx.focus("repos-filter", true);
}

fn close(s: &mut State) {
    if is_open(s) {
        s.popover = None;
    }
}

/// The list's own keys. True when `ev` was one.
fn list_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.mods.cmd || ev.mods.ctrl || ev.mods.alt {
        return false;
    }
    let m = &mut s.repos;
    match &ev.key {
        Key::Down => m.selected = (m.selected + 1).min(m.shown.len().saturating_sub(1)),
        Key::Up => m.selected = m.selected.saturating_sub(1),
        Key::Enter => {
            if let Some(&i) = m.shown.get(m.selected) {
                let root = m.rows[i].root.clone();
                open_recent(s, root, tx);
            }
            return true;
        }
        _ => return false,
    }
    tx.scroll_into_view(format!("repo-{}", s.repos.selected));
    true
}

/// The window's keys while it has no repository: the list's, opening one,
/// and Settings. Everything else needs a repository to act on.
pub fn start_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('o') {
        browse(s, tx);
        return true;
    }
    if s.screen != Screen::Repositories {
        return false;
    }
    if crate::keys::command(s, gitten_core::command::GLOBAL, ev) == Some("settings") {
        crate::screens::settings::open(s, tx);
        return true;
    }
    list_key(s, ev, tx)
}

// ------------------------------------------------------------- the look

pub fn backdrop() -> El {
    el().key("repos-backdrop")
        .w_full()
        .h_full()
        .anchored_backdrop("repo")
        .on_press(|s: &mut State, _tx: &mut Tx| close(s))
}

/// The field over the list. Escape in it is `escape`'s, or clears it.
fn search(s: &State, escape: fn(&mut State, &mut Tx) -> bool) -> El {
    let field = text_input(&s.repos.filter, t::ui())
        .key("repos-filter")
        .on_edit(|s: &mut State| &mut s.repos.filter)
        .on_input_change(|s: &mut State, _tx: &mut Tx| {
            s.repos.selected = 0;
            refilter(&mut s.repos);
        })
        .on_input_key(move |s: &mut State, ev: &KeyEvent, tx: &mut Tx| {
            if ev.key == Key::Escape {
                return escape(s, tx);
            }
            list_key(s, ev, tx)
        })
        .single_line()
        .label_static("Search repositories")
        .placeholder("Search repositories", t::muted())
        .w_full()
        .min_w(0.0)
        .color(t::text())
        .no_focus_ring();
    row()
        .key("repos-search")
        .w_full()
        .h(32.0)
        .shrink_by(0.0)
        .px(9.0)
        .gap(6.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .fill(t::well())
        .border(1.0, t::line_control())
        .child(icon(&ui::ICON_FILTER, 13.0).color(t::muted()))
        .child(field)
}

pub fn overlay(s: &State) -> El {
    let search = search(s, |s, tx| {
        close(s);
        tx.blur();
        true
    });
    ui::floating("repos")
        .anchored_fit("repo", Side::Bottom, Align::Start, 6.0)
        .w(400.0)
        .py(8.0)
        .gap(6.0)
        .on_escape(|s: &mut State, tx: &mut Tx| {
            close(s);
            tx.blur();
        })
        .child(el().w_full().px(8.0).child(search))
        .child(ui::bar(
            list(s, false)
                .px(8.0)
                .scroll(Default::default())
                .max_h(380.0),
        ))
        .child(el().w_full().h(1.0).fill(t::line_float()))
        .child(
            el().w_full().px(8.0).child(
                row()
                    .key("repos-browse")
                    .w_full()
                    .h(34.0)
                    .px(8.0)
                    .gap(9.0)
                    .items_center()
                    .radius(t::RADIUS_ROW)
                    .hover_fill(t::on())
                    .focusable(true)
                    .on_press(|s: &mut State, tx: &mut Tx| browse(s, tx))
                    .child(icon(&ui::ICON_FOLDER, 15.0).color(t::idle()))
                    .child(ui::ui("Open repository…"))
                    .child(ui::spring())
                    .child(ui::kbd("⌘O")),
            ),
        )
}

/// The rows the filter names. `aged` says when each was last opened.
fn list(s: &State, aged: bool) -> El {
    let m = &s.repos;
    let now = clock::now();
    let mut list = col().key("repos-list").w_full().gap(1.0);
    for (at, &i) in m.shown.iter().enumerate() {
        list = list.child(repo_row(s, &m.rows[i], at, aged.then_some(now)));
    }
    if m.shown.is_empty() {
        let empty = if m.rows.is_empty() {
            "no recent repositories"
        } else {
            "no matches"
        };
        list = list.child(el().px(8.0).py(10.0).child(ui::muted(empty)));
    }
    list
}

fn repo_row(s: &State, r: &projects::Listed, at: usize, now: Option<i64>) -> El {
    let here = is_here(s, &r.root);
    let detail = if r.missing {
        format!("{} · not found", r.place)
    } else if r.worktrees > 1 {
        format!("{} · {}", r.place, ui::count(r.worktrees, "worktree"))
    } else {
        r.place.clone()
    };
    let color = if r.missing { t::muted() } else { t::text() };
    let mut line = row()
        .key(format!("repo-{at}"))
        .w_full()
        .min_w(0.0)
        .h(46.0)
        .px(8.0)
        .gap(9.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .fill(if at == s.repos.selected {
            t::on()
        } else {
            rune::Color::TRANSPARENT
        })
        .hover_group_pointer()
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(2.0)
                .child(ui::words(r.name.clone(), t::ui(), color).truncate())
                .child(ui::words(detail, t::small(), t::muted()).truncate()),
        );
    if !r.missing {
        let root = r.root.clone();
        line = line
            .hover_fill(t::on())
            .focusable(true)
            .on_press(move |s: &mut State, tx: &mut Tx| open_recent(s, root.clone(), tx));
    }
    let side = match (here, now, r.when) {
        (true, _, _) => Some("open".to_string()),
        (_, Some(now), Some(when)) => Some(gitten_core::time::ago(when, now)),
        _ => None,
    };
    line = line.children(side.map(|text| {
        ui::words(text, t::small(), t::muted())
            .key("side")
            .shrink_by(0.0)
    }));
    if here {
        return line;
    }
    // Not on the list to begin with.
    if r.found {
        return line;
    }
    let root = r.root.clone();
    let forget = ui::row_action(
        format!("repo-forget-{at}"),
        &ui::ICON_CLOSE,
        "Remove from list",
    )
    .on_press(move |s: &mut State, tx: &mut Tx| {
        tx.animated();
        remove(s, &root);
        // The button pressed went with its row, and the keys with it.
        if is_open(s) {
            tx.focus("repos-filter", false);
        }
    });
    // One that is gone has nothing else to press.
    if r.missing {
        return line.child(forget);
    }
    line.child(ui::row_actions(t::row_on(), [forget]).key("actions"))
}

/// A window with no repository.
pub fn body(s: &State) -> El {
    let drop = row()
        .key("repos-drop")
        .w_full()
        .h(76.0)
        .shrink_by(0.0)
        .px(16.0)
        .gap(12.0)
        .items_center()
        .radius(t::RADIUS_CARD)
        .border(
            1.0,
            if s.repos.dropping {
                t::accent()
            } else {
                t::line_float()
            },
        )
        .border_dash(4.0, 4.0)
        .child(icon(&ui::ICON_FOLDER, 15.0).color(t::idle()))
        .child(ui::muted("Drop a folder"))
        .child(ui::spring())
        .child(
            Button::new("repos-browse", "Open repository…")
                .keys("⌘O")
                .primary()
                .build()
                .on_press(|s: &mut State, tx: &mut Tx| browse(s, tx)),
        );
    let mut column = col()
        .key("repos-start")
        .w(520.0)
        .h_full()
        .min_h(0.0)
        .pt(t::START_PT)
        .pb(40.0)
        .gap(14.0)
        .child(ui::words("Repositories", t::heading(), t::text_strong()).shrink_by(0.0));
    if !s.repos.rows.is_empty() {
        column = column.child(search(s, |s, tx| {
            s.repos.filter = TextEdit::new("");
            refilter(&mut s.repos);
            // The list is all this window has: its field keeps the keys.
            tx.focus("repos-filter", false);
            true
        }));
    }
    if !s.repos.rows.is_empty() {
        column = column.child(
            ui::card("repos-card")
                .min_h(0.0)
                .shrink_by(1.0)
                .py(8.0)
                .child(ui::bar(
                    list(s, true)
                        .px(8.0)
                        .min_h(0.0)
                        .shrink_by(1.0)
                        .scroll(Default::default()),
                )),
        );
    }
    row()
        .key("repos-body")
        .w_full()
        .min_h(0.0)
        .justify_center()
        .child(column.child(drop))
}

/// Takes a folder dropped anywhere on the window.
pub fn droppable(root: El) -> El {
    root.accepts_files(|path| path.is_dir())
        .on_drop_hover(|s: &mut State, over, _tx: &mut Tx| s.repos.dropping = over)
        .on_drop_files(dropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use std::time::{Duration, Instant};

    fn model(names: &[&str]) -> Model {
        let mut m = Model {
            rows: names
                .iter()
                .map(|name| projects::Listed {
                    root: Path::new("/r").join(name),
                    name: name.to_string(),
                    place: "/r".into(),
                    worktrees: 1,
                    when: None,
                    missing: false,
                    found: false,
                })
                .collect(),
            ..Model::default()
        };
        refilter(&mut m);
        m
    }

    fn on(m: &Model) -> &str {
        &m.rows[m.shown[m.selected]].name
    }

    #[test]
    fn a_row_taken_out_leaves_the_keys_where_they_were() {
        let mut m = model(&["api", "site", "tools"]);
        m.selected = 1;
        forget(&mut m, Path::new("/r/api"));
        assert_eq!(on(&m), "site");
        forget(&mut m, Path::new("/r/site"));
        assert_eq!(on(&m), "tools");
        forget(&mut m, Path::new("/r/tools"));
        assert!(m.shown.is_empty());
        assert_eq!(m.selected, 0);
    }

    #[test]
    fn a_filter_names_rows_by_name_or_place() {
        let mut m = model(&["api", "Site"]);
        m.filter = TextEdit::new("SI");
        refilter(&mut m);
        assert_eq!(m.shown, [1]);
        m.filter = TextEdit::new("/r");
        refilter(&mut m);
        assert_eq!(m.shown, [0, 1]);
    }

    #[test]
    fn one_never_opened_shows_once_it_is_asked_for() {
        let mut m = model(&["api", "apiary"]);
        m.rows[1].found = true;
        refilter(&mut m);
        assert_eq!(m.shown, [0]);
        m.filter = TextEdit::new("api");
        refilter(&mut m);
        assert_eq!(m.shown, [0, 1]);
        m.filter = TextEdit::new("");
        m.rows[0].found = true;
        refilter(&mut m);
        assert_eq!(m.shown, [0, 1], "nothing was ever opened");
    }

    /// `NAME` under a fresh directory, with one commit and one edit.
    fn repository(dir: &Path, name: &str) -> PathBuf {
        let at = dir.join(name);
        std::fs::create_dir_all(&at).unwrap();
        git(&at, &["init", "-q", "-b", "main"]);
        std::fs::write(at.join("a.txt"), "one\n").unwrap();
        git(&at, &["add", "."]);
        git(&at, &["commit", "-qm", "one"]);
        std::fs::write(at.join("a.txt"), "two\n").unwrap();
        at.canonicalize().unwrap()
    }

    fn git(at: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(at)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Everything of `pick` but the frames in between.
    fn go(s: &mut State, pick: Pick) {
        let mut next = s.beside(resolve(pick).unwrap_or_else(|why| panic!("{why}")));
        let by = Instant::now() + Duration::from_secs(20);
        while !next.ready(false) {
            assert!(Instant::now() < by, "the reads never landed");
            std::thread::sleep(Duration::from_millis(2));
        }
        s.become_next(next);
    }

    fn name(s: &State) -> &str {
        s.project.as_ref().map_or("", |p| p.name.as_str())
    }

    #[test]
    fn each_repository_comes_back_to_its_worktree_and_its_draft() {
        let dir = scratch("gitten-repos-switch");
        let api = repository(&dir, "api");
        let site = repository(&dir, "site");
        git(&api, &["worktree", "add", "-qb", "fix", "../api-fix"]);
        let fix = dir.join("api-fix").canonicalize().unwrap();

        let mut s = State::nowhere();
        go(&mut s, Pick::Folder(fix.clone()));
        assert_eq!(name(&s), "api", "a worktree is its repository's");
        assert_eq!(s.repo_path, fix);
        s.summary = TextEdit::new("for api");

        go(&mut s, Pick::Recent(site.clone()));
        assert_eq!(name(&s), "site");
        assert_eq!(s.files.changed(), 1);
        let read = (s.changes.page.settled(), s.changes.page.len());
        assert_eq!(read, (true, 1), "its page is read before it shows");
        assert_eq!(s.summary.text, "");
        s.summary = TextEdit::new("for site");

        go(&mut s, Pick::Recent(api.clone()));
        assert_eq!(s.repo_path, fix, "the worktree it was left on");
        assert_eq!(s.summary.text, "for api");
        go(&mut s, Pick::Folder(api.clone()));
        assert_eq!(s.repo_path, api, "a folder is the checkout asked for");
        go(&mut s, Pick::Recent(site));
        assert_eq!(s.summary.text, "for site");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_folder_that_is_no_repository_says_so() {
        let dir = scratch("gitten-repos-refused");
        std::fs::create_dir_all(&dir).unwrap();
        let why = |path: PathBuf| resolve(Pick::Folder(path)).err().unwrap();
        assert!(why(dir.clone()).ends_with("is not a git repository"));
        assert!(why(dir.join("gone")).ends_with("was not found"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
