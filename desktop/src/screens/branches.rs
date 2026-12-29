//! A repository's page: every branch of it, and every worktree on none, in
//! one table, grouped by what would be lost with it, and several deleted at
//! once.
//!
//! The rows come from the sidebar's own reads (`gitten_app::checkouts`), so
//! the two never disagree. What a branch holds that trunk does not is read
//! here, once per tip. What group a row is in, what a filter takes and what
//! has to stay is decided in `gitten_core::branchlist`.

use std::collections::{HashMap, HashSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

use gitten_app::act::Client;
use gitten_app::checkouts::Look;
use gitten_app::verbs::{Deleted, Doomed, Tree, Write};
use gitten_app::{GitOpener, Opener, checkouts, clock};
use gitten_core::branchlist::{self, Filter, Going, Group, Line, Own, Row, is_agent_branch};
use gitten_core::checkouts::State as Standing;
use gitten_core::desks::BranchRow;
use gitten_core::refs::Target;
use gitten_core::time;
use rune::{Align, Color, El, GrowthSpec, Key, KeyEvent, TextEdit, Tx, col, el, row, text_input};

use crate::notice;
use crate::state::{Screen, State};
use crate::tokens as t;
use crate::ui::{self, Button, Check};

/// The window's own verbs behind the page's buttons.
const DELETE: &str = "branches.delete-picked";
const REMOVE: &str = "worktrees.remove-picked";
const REBASE: &str = "branches.rebase-this-onto-trunk";

/// How long the list waits for what its branches hold, which is what puts
/// them in their groups, before it is shown without.
const HOLD_S: f64 = 1.5;

const MERGE: &str = "branches.merge";
const REBASE_HEAD: &str = "commits.rebase-onto";

/// The jobs whose end the page waits for, by name.
const JOBS: [&str; 3] = ["worktree remove", "branches delete", "branches restore"];

/// What was read of some tips: each, the commit it was compared with, and the
/// answer.
type Held = Vec<(String, String, Option<Own>)>;

/// How many tips are compared before what they hold is shown.
const COMPARED_AT_ONCE: usize = 16;

/// The ignored files only a worktree has, by its path. `None` is one git
/// could not say it of.
type Ignored = Vec<(Vec<u8>, Option<Vec<String>>)>;

/// How many worktrees are looked through before what was found is shown.
const LOOKED_AT_ONCE: usize = 8;

#[derive(Default)]
pub struct Model {
    /// The repository it shows. `None` is the one the window is on.
    root: Option<PathBuf>,
    filter: Filter,
    search: TextEdit,
    /// The rows picked, by key.
    picked: HashSet<String>,
    /// The rows a question or a delete is about.
    asked: HashSet<String>,
    /// The row whose facts are at the right.
    open: Option<String>,
    /// Bring that row into view once it is there.
    reveal: bool,
    /// What is being done right now, said in the box.
    doing: Option<String>,
    /// What each tip holds, and the commit it was compared with. An answer
    /// from before its base moved is shown until the new one is in.
    own: HashMap<String, (String, Option<Own>)>,
    rx: Option<Receiver<Held>>,
    /// Read once while the page is up: going through every directory of a
    /// large worktree takes a while, and a delete looks again.
    ignored: HashMap<Vec<u8>, Option<Vec<String>>>,
    ignored_rx: Option<Receiver<Ignored>>,
    /// No room for the uncommitted files' column, which the panel says too.
    tight: bool,
    /// The list is not shown before this, on the frame clock, unless what it
    /// waits for lands.
    hold: Option<f64>,
    rows: Vec<Row>,
    lines: Vec<Line>,
    counts: [usize; 4],
    /// The sidebar's answer the rows were made from.
    made_from: Option<(PathBuf, u64)>,
    version: u64,
    /// The branches last deleted, and their repository.
    deleted: Option<(PathBuf, Vec<Deleted>)>,
}

impl Model {
    fn relist(&mut self) {
        self.lines = branchlist::lines(&self.rows, self.filter, &self.search.text);
        self.counts = Filter::ALL.map(|f| self.rows.iter().filter(|r| f.takes(r)).count());
        self.version += 1;
    }

    fn row(&self, key: &str) -> Option<&Row> {
        self.rows.iter().find(|r| r.key == key)
    }

    fn opened(&self) -> Option<&Row> {
        self.row(self.open.as_deref()?)
    }

    /// The picked rows the list shows. One a search or a filter hides keeps
    /// its tick and is left out: nothing unseen is deleted.
    fn picks(&self) -> HashSet<String> {
        let shown = self.lines.iter().filter_map(|line| match line {
            Line::Row(i) => Some(&self.rows[*i].key),
            Line::Heading(..) => None,
        });
        shown
            .filter(|key| self.picked.contains(*key))
            .cloned()
            .collect()
    }

    /// The rows of `keys` that can still go: one deleted or opened since is
    /// not among them.
    fn going<'a>(&'a self, keys: &'a HashSet<String>, s: &State) -> Vec<&'a Row> {
        let main = root_of(s).unwrap_or_default();
        self.rows
            .iter()
            .filter(|r| keys.contains(&r.key))
            .filter(|r| kept(r, &main, s).is_none())
            .collect()
    }
}

fn kept(row: &Row, main: &Path, s: &State) -> Option<&'static str> {
    // It could be halfway through a rebase.
    if unread(s, row) {
        return Some("Worktree still being read");
    }
    row.kept(main.as_os_str().as_bytes(), &s.here_bytes)
}

/// Whether what is in its worktree is on its way.
fn unread(s: &State, row: &Row) -> bool {
    row.checkout
        .as_ref()
        .is_some_and(|c| c.uncommitted.is_none())
        && root_of(s).is_some_and(|root| crate::sidebar::reading(s, &root))
}

/// Shows the page of the repository at `root`.
pub fn open(s: &mut State, root: &Path) {
    if root_of(s).as_deref() != Some(root) || s.screen != Screen::Branches {
        let old = std::mem::take(&mut s.branches_page);
        s.branches_page = Model {
            root: Some(root.to_path_buf()),
            doing: old.doing,
            deleted: old.deleted,
            own: old.own,
            ..Model::default()
        };
    }
    s.show(Screen::Branches);
}

/// Shows a branch of the repository the window is on.
pub fn select(s: &mut State, name: &str) {
    let Some(root) = s.project.as_ref().map(|p| p.root.clone()) else {
        return;
    };
    open(s, &root);
    let m = &mut s.branches_page;
    m.filter = Filter::All;
    m.search = TextEdit::new("");
    m.open = Some(format!("branch-{name}"));
    m.reveal = true;
    m.relist();
}

/// The repository the page is about.
pub fn root_of(s: &State) -> Option<PathBuf> {
    s.branches_page
        .root
        .clone()
        .or_else(|| s.project.as_ref().map(|p| p.root.clone()))
}

/// Whether it is the repository the window is on, where a branch can be
/// checked out and merged.
fn at_home(s: &State) -> bool {
    s.project.as_ref().map(|p| &p.root) == root_of(s).as_ref()
}

/// The name of its trunk, or a word for it.
fn trunk(s: &State) -> String {
    root_of(s)
        .and_then(|root| {
            crate::sidebar::read_of(s, &root)?
                .0
                .trunk()
                .map(str::to_string)
        })
        .unwrap_or_else(|| "trunk".into())
}

/// Its name and how many branches it has, for the header.
pub fn heading(s: &State) -> (String, String) {
    let root = root_of(s).unwrap_or_default();
    let name = root
        .file_name()
        .map_or(String::new(), |n| n.to_string_lossy().into_owned());
    let count = crate::sidebar::read_of(s, &root).map_or("Branches".into(), |(project, _)| {
        match project.branches.len() {
            1 => "1 branch".into(),
            n => format!("{n} branches"),
        }
    });
    (name, count)
}

// ------------------------------------------------------------- the reads

pub fn poll(s: &mut State, tx: &mut Tx) -> bool {
    let mut changed = false;
    match s.branches_page.rx.as_ref().map(Receiver::try_recv) {
        Some(Ok(held)) => {
            let m = &mut s.branches_page;
            m.rx = None;
            m.made_from = None;
            let held = held.into_iter().map(|(tip, base, own)| (tip, (base, own)));
            m.own.extend(held);
        }
        Some(Err(TryRecvError::Disconnected)) => {
            s.branches_page.rx = None;
            s.branches_page.hold = None;
        }
        _ => {}
    }
    match s.branches_page.ignored_rx.as_ref().map(Receiver::try_recv) {
        Some(Ok(found)) => {
            let m = &mut s.branches_page;
            m.ignored_rx = None;
            m.made_from = None;
            m.ignored.extend(found);
        }
        Some(Err(TryRecvError::Disconnected)) => s.branches_page.ignored_rx = None,
        _ => {}
    }
    if s.screen != Screen::Branches {
        return false;
    }
    let Some(root) = root_of(s) else { return false };
    let Some((project, version)) = crate::sidebar::read_of(s, &root) else {
        return false;
    };
    let from = Some((root.clone(), version));
    let reading = crate::sidebar::reading(s, &root);
    if s.branches_page.made_from != from {
        let own = |tip: &str| s.branches_page.own.get(tip)?.1.clone();
        let rows = branchlist::rows(
            &project.branches,
            &project.checkouts,
            &project.bases,
            own,
            |path| s.branches_page.ignored.get(path)?.clone(),
        );
        let m = &mut s.branches_page;
        let first = m.rows.is_empty();
        m.rows = rows;
        m.made_from = from;
        if m.opened().is_none() && !m.reveal {
            m.open = None;
        }
        m.relist();
        if !read_own(s, root) {
            s.branches_page.hold = None;
        } else if first {
            s.branches_page.hold = Some(tx.clock() + HOLD_S);
        }
        // Behind the worktrees themselves, which it would slow down.
        if !reading {
            read_ignored(s);
        }
        changed = true;
    }
    let m = &mut s.branches_page;
    match m.hold {
        Some(until) if tx.clock() < until => {
            tx.wake_at(until);
            return changed;
        }
        Some(_) => {
            m.hold = None;
            changed = true;
        }
        None => {}
    }
    if m.reveal && !m.rows.is_empty() {
        m.reveal = false;
        let at = m.lines.iter().position(
            |line| matches!(line, Line::Row(i) if Some(&m.rows[*i].key) == m.open.as_ref()),
        );
        if let Some(at) = at {
            let top = (at as f32 * t::BRANCH_ROW_H - 160.0).max(0.0);
            tx.scroll_to_instant("branches-list", 0.0, top);
        }
    }
    changed
}

/// Looks through the next worktrees nobody has yet, those most likely to be
/// removed first.
fn read_ignored(s: &mut State) {
    let Some(root) = root_of(s) else { return };
    let m = &s.branches_page;
    if m.ignored_rx.is_some() {
        return;
    }
    let mut rows: Vec<&Row> = m
        .rows
        .iter()
        .filter(|r| kept(r, &root, s).is_none())
        .filter(|r| {
            let path = r.checkout.as_ref().map(|c| &c.path);
            path.is_some_and(|path| !m.ignored.contains_key(path))
        })
        .collect();
    let wanted = |r: &Row| m.picked.contains(&r.key) || m.open.as_ref() == Some(&r.key);
    rows.sort_by_key(|r| (!wanted(r), r.group() != Group::Merged));
    let paths = rows.into_iter().filter_map(|r| r.checkout.as_ref());
    let paths: Vec<Vec<u8>> = paths.take(LOOKED_AT_ONCE).map(|c| c.path.clone()).collect();
    if paths.is_empty() {
        return;
    }
    let look = look(s, &root);
    let rx = s.spawn_read(move |_| {
        let found = checkouts::ignored(&look, &paths);
        paths.into_iter().zip(found).collect()
    });
    s.branches_page.ignored_rx = Some(rx);
}

fn look(s: &State, root: &Path) -> Look {
    Look {
        main: root.to_path_buf(),
        disposable: s.host.disposable.clone(),
    }
}

/// Asks what the next tips hold, of those not compared with their base where
/// it is now, the newest first. False when there are none.
fn read_own(s: &mut State, root: PathBuf) -> bool {
    let m = &s.branches_page;
    if m.rx.is_some() {
        return true;
    }
    let pairs = m.rows.iter().filter_map(|r| {
        let base = &r.base.as_ref().filter(|_| !r.lasting)?.commit;
        let level = r.branch.as_ref().and_then(|b| b.ahead) == Some(0);
        let known = m.own.get(&r.tip).is_some_and(|(at, _)| at == base);
        (!level && !known).then(|| (base.clone(), r.tip.clone()))
    });
    let pairs: Vec<(String, String)> = pairs.take(COMPARED_AT_ONCE).collect();
    if pairs.is_empty() {
        return false;
    }
    let rx = s.spawn_read(move |_| {
        let own = checkouts::own(&root, &pairs);
        let held = pairs.into_iter().zip(own);
        held.map(|((base, tip), own)| (tip, base, own)).collect()
    });
    s.branches_page.rx = Some(rx);
    true
}

// ------------------------------------------------------------- the verbs

/// Runs `command` if it is this page's. False for any other.
pub fn verb(s: &mut State, command: &str) -> bool {
    match command {
        DELETE => run_delete(s),
        REMOVE => run_remove(s),
        REBASE => run_rebase(s),
        _ => return false,
    }
    true
}

fn worktree(row: &Row) -> Option<Tree> {
    // Only what was seen is thrown away. One that has been written in since
    // is refused: by git, or by the job where git would not mind.
    let checkout = row.checkout.as_ref()?;
    Some(Tree {
        path: checkout.path.clone(),
        force: checkout.uncommitted_files() > 0,
        ignored: row.ignored.clone(),
    })
}

fn run_delete(s: &mut State) {
    let Some(root) = root_of(s) else { return };
    let m = &s.branches_page;
    let going = m.going(&m.asked, s);
    let count = Going::of(going.iter().copied());
    let all: Vec<Doomed> = going
        .iter()
        .map(|row| Doomed {
            branch: row.branch.as_ref().map(|b| Deleted {
                name: b.name.as_bytes().to_vec(),
                tip: b.tip.clone(),
                upstream: b
                    .upstream
                    .as_ref()
                    .map(|(r, n)| (r.as_bytes().to_vec(), n.as_bytes().to_vec())),
            }),
            worktree: worktree(row),
        })
        .collect();
    if all.is_empty() {
        return;
    }
    let back: Vec<Deleted> = all.iter().filter_map(|d| d.branch.clone()).collect();
    let repo = GitOpener.open(&root);
    if s.submit(Box::new(Write::branches_delete(&repo, look(s, &root), all))) {
        s.branches_page.doing = Some(format!("Deleting {}", noun(&count)));
        s.branches_page.deleted = (!back.is_empty()).then_some((root, back));
    }
}

fn run_remove(s: &mut State) {
    let Some(root) = root_of(s) else { return };
    let m = &s.branches_page;
    let going = m.going(&m.asked, s);
    let all: Vec<_> = going.iter().filter_map(|row| worktree(row)).collect();
    if all.is_empty() {
        return;
    }
    let doing = format!("Removing {}", ui::count(all.len(), "worktree"));
    let repo = GitOpener.open(&root);
    if s.submit(Box::new(Write::worktrees_remove(
        &repo,
        look(s, &root),
        all,
    ))) {
        s.branches_page.doing = Some(doing);
    }
}

/// Replays the open row's branch onto its base, in its own worktree.
fn run_rebase(s: &mut State) {
    let row = s.branches_page.opened();
    let of = |r: &Row| {
        Some((
            checkouts::path_of(r.checkout.as_ref()?),
            r.base.clone()?.rev,
        ))
    };
    if let Some((at, onto)) = row.and_then(of) {
        let repo = GitOpener.open(&at);
        s.submit(Box::new(Write::rebase_onto(&repo, onto.into_bytes())));
    }
}

/// A job finished. When it is one of this page's what is left is read again.
pub fn finished(s: &mut State, job: &str, tx: &mut Tx) {
    if !JOBS.contains(&job) {
        return;
    }
    let m = &mut s.branches_page;
    m.doing = None;
    m.picked.retain(|key| !m.asked.contains(key));
    m.ignored.clear();
    if s.screen == Screen::Branches
        && let Some(root) = root_of(s)
    {
        crate::sidebar::read_again(s, &root, tx);
    }
}

/// The notice for branches that are gone, with the way back.
pub fn deleted_notice(s: &State, job: &str, text: &str) -> Option<notice::Notice> {
    if job != "branches delete" || s.branches_page.deleted.is_none() {
        return None;
    }
    // Only the branches come back, so it says so when there was more.
    let undo = if text.contains("worktree") {
        "Restore branches"
    } else {
        "Undo"
    };
    Some(notice::Notice::new(text, notice::Kind::Deleted { undo }))
}

/// Makes the branches last deleted again.
pub fn restore(s: &mut State) {
    s.notice = None;
    if let Some((root, all)) = s.branches_page.deleted.take() {
        let repo = GitOpener.open(&root);
        s.submit(Box::new(Write::branches_restore(&repo, all)));
    }
}

/// `3 branches`, `2 worktrees`, or both.
fn noun(going: &Going) -> String {
    let branches = match going.branches {
        1 => "1 branch".into(),
        n => format!("{n} branches"),
    };
    let worktrees = ui::count(going.worktrees, "worktree");
    match (going.branches, going.worktrees) {
        (0, _) => worktrees,
        (_, 0) => branches,
        _ => format!("{branches} and {worktrees}"),
    }
}

/// What is lost for good with it, in words. Empty when nothing is.
fn lost(going: &Going, trunk: &str) -> Vec<String> {
    let mut lost = Vec::new();
    if going.commits > 0 {
        lost.push(format!(
            "{} not in {trunk}",
            ui::count(going.commits, "commit")
        ));
    }
    if let Some(name) = &going.aside_in {
        let branches = match going.aside {
            1 => "1 branch".into(),
            n => format!("{n} branches"),
        };
        lost.push(format!("{branches} in {name} and not in {trunk}"));
    }
    if going.unknown > 0 {
        lost.push(format!("{} not compared with {trunk}", going.unknown));
    }
    if going.files > 0 {
        lost.push(ui::count(going.files, "uncommitted file"));
    }
    if going.ignored > 0 {
        let names = going.ignored_names.join(", ");
        lost.push(format!(
            "{} ({names})",
            ui::count(going.ignored, "ignored file")
        ));
    }
    if going.unseen > 0 {
        let worktrees = ui::count(going.unseen, "worktree");
        lost.push(format!("{worktrees} not checked for ignored files"));
    }
    lost
}

/// The Delete button. It says what it does, so it asks only where something
/// would be lost for good.
fn delete(s: &mut State, keys: HashSet<String>) {
    s.drop_question();
    s.branches_page.asked = keys;
    let m = &s.branches_page;
    let going = Going::of(m.going(&m.asked, s));
    if going == Going::default() {
        return;
    }
    let lost = lost(&going, &trunk(s));
    if lost.is_empty() {
        notice::run(s, DELETE);
        return;
    }
    let question = format!("Delete {}, with {}?", noun(&going), lost.join(" and "));
    notice::ask(s, &question, DELETE);
}

/// The Remove worktrees button: the branches stay.
fn remove(s: &mut State) {
    s.drop_question();
    s.branches_page.asked = s.branches_page.picks();
    let m = &s.branches_page;
    let going = m.going(&m.asked, s);
    let treed: Vec<&Row> = going.into_iter().filter(|r| r.checkout.is_some()).collect();
    // Their branches stay, and so do their commits.
    let going = Going {
        commits: 0,
        unknown: 0,
        ..Going::of(treed.iter().copied())
    };
    let loose = treed.iter().filter(|r| r.branch.is_none()).count();
    let mut lost = lost(&going, "");
    if loose > 0 {
        lost.push(format!("{loose} on no branch"));
    }
    if lost.is_empty() {
        notice::run(s, REMOVE);
        return;
    }
    let question = format!(
        "Remove {}, with {}?",
        ui::count(treed.len(), "worktree"),
        lost.join(" and ")
    );
    notice::ask(s, &question, REMOVE);
}

/// Why a verb between HEAD's branch and `row` has nothing to do, when it has
/// not.
fn refusal(s: &State, row: &Row) -> Option<&'static str> {
    match s.head_branch() {
        None => Some("No branch checked out"),
        Some(head) if head.display() == row.name => Some("The branch checked out here"),
        Some(head) if head.commit == row.tip => Some("Same commit"),
        Some(_) => None,
    }
}

/// Runs a shared branch verb on the open row: the verbs read the branch
/// model's cursor, so it goes there first.
fn branch_verb(s: &mut State, command: &str) {
    let Some(row) = s.branches_page.opened().filter(|_| at_home(s)) else {
        return;
    };
    let Some(branch) = &row.branch else { return };
    if let Some(why) = refusal(s, row) {
        s.say_plain(why);
        return;
    }
    let target = Target::Local(branch.name.clone());
    if s.branches.go_to_key(&target) {
        notice::run(s, command);
    }
}

/// ⌘F, and what Escape does in the field.
pub fn search_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.is_command('f') {
        tx.focus("branches-search", true);
        return true;
    }
    if ev.key == Key::Escape && !s.branches_page.search.text.is_empty() {
        s.branches_page.search = TextEdit::new("");
        s.branches_page.relist();
        return true;
    }
    false
}

/// The page's keys, whatever in it has focus.
pub fn page_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if search_key(s, ev, tx) {
        return true;
    }
    if tx.text_focused() {
        return false;
    }
    if s.branches_page.open.is_none() {
        let clears = ev.key == Key::Escape && !s.branches_page.picked.is_empty();
        if clears {
            s.drop_question();
            s.branches_page.picked.clear();
        }
        return clears;
    }
    if ev.key == Key::Escape {
        s.branches_page.open = None;
        return true;
    }
    match crate::keys::command(s, "branches", ev) {
        Some("branches.delete") => {
            let open = s.branches_page.open.clone();
            delete(s, open.into_iter().collect());
        }
        Some(MERGE) => branch_verb(s, MERGE),
        Some(REBASE_HEAD) => branch_verb(s, REBASE_HEAD),
        _ => return false,
    }
    true
}

// -------------------------------------------------------------- the table

pub fn body(s: &State) -> El {
    let m = &s.branches_page;
    // Two of the filters are about what is in the worktrees.
    let read = root_of(s).is_some_and(|root| match m.filter {
        Filter::Uncommitted | Filter::Merged => !crate::sidebar::reading(s, &root),
        Filter::All | Filter::Unmerged => crate::sidebar::read_of(s, &root).is_some(),
    });
    let list = if m.lines.is_empty() || m.hold.is_some() {
        let none = if read && m.hold.is_none() {
            "No branches"
        } else {
            "Loading"
        };
        el().px(12.0).py(14.0).child(ui::muted(none))
    } else {
        col()
            .w_full()
            .growth(GrowthSpec::default())
            .virtual_rows::<State>(
                m.lines.len(),
                t::BRANCH_ROW_H,
                |s, i| match s.branches_page.lines[i] {
                    Line::Heading(group, _) => format!("heading-{group:?}").into(),
                    Line::Row(i) => s.branches_page.rows[i].key.clone().into(),
                },
                line,
            )
            .virtual_rows_version(m.version)
    };
    let picks = m.picks();
    let going = m.going(&picks, s);
    let dock = (m.doing.is_some() || !going.is_empty())
        .then(|| selection(m, &Going::of(going.iter().copied()), &trunk(s)));
    let fade = dock.is_some();
    let list = ui::bar(
        col()
            .key("branches-list")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pb(if fade { t::PAGE_PB } else { 24.0 })
            .child(list)
            .scroll(Default::default()),
    )
    .grow(1.0)
    .min_h(0.0);
    let page = col()
        .key("branches-page")
        .w_full()
        .h_full()
        .min_h(0.0)
        .pl(t::PAGE_PL)
        .pr(t::PAGE_PL)
        .child(head(s))
        .child(list);
    let notice = s.notice.as_ref().map(notice::view);
    let page = row()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(ui::docked(
            "branches-main",
            page,
            fade,
            notice.into_iter().chain(dock).collect(),
        ))
        .children(m.opened().map(|r| detail(s, r)));
    col()
        .key("branches")
        .on_key(page_key)
        .w_full()
        .h_full()
        .min_h(0.0)
        .child(tools(s))
        .child(page)
}

fn name_of(filter: Filter, trunk: &str) -> String {
    match filter {
        Filter::All => "All".into(),
        Filter::Unmerged => format!("Not in {trunk}"),
        Filter::Uncommitted => "Uncommitted".into(),
        Filter::Merged => "Merged".into(),
    }
}

fn tools(s: &State) -> El {
    let m = &s.branches_page;
    let trunk = trunk(s);
    let names = Filter::ALL.map(|f| name_of(f, &trunk));
    let segments = names
        .iter()
        .zip(m.counts)
        .map(|(name, count)| ui::Segment::new(name).count(count))
        .collect();
    let at = Filter::ALL.iter().position(|f| *f == m.filter);
    let field = text_input(&m.search, t::ui())
        .key("branches-search")
        .on_edit(|s: &mut State| &mut s.branches_page.search)
        .on_input_key(search_key)
        .on_input_change(|s: &mut State, _: &mut Tx| s.branches_page.relist())
        .single_line()
        .label_static("Search branches")
        .placeholder("Search branches", t::muted())
        .color(t::text())
        .w_full()
        .min_w(0.0);
    let line = row()
        .key("branches-tools")
        .w_full()
        .shrink_by(0.0)
        .px(t::PAGE_PL)
        .pt(4.0)
        .pb(12.0)
        .gap(8.0)
        .items_center()
        .child(
            ui::Segmented::new("branches-filter", segments, at).build(&s.pills, |s, i, tx| {
                s.branches_page.filter = Filter::ALL[i];
                s.branches_page.relist();
                tx.scroll_to_instant("branches-list", 0.0, 0.0);
            }),
        )
        .child(ui::spring())
        .child(
            row()
                .w(t::BRANCH_SEARCH_W)
                .min_w(90.0)
                .shrink_by(1.0)
                .h(t::BUTTON_H)
                .px(10.0)
                .items_center()
                .fill(t::control())
                .radius(t::RADIUS_CONTROL)
                .border(1.0, t::line_control())
                .child(field),
        );
    // The picker behind it is of the repository the window is on.
    line.children(at_home(s).then(|| {
        Button::new("branches-new-worktree", "New worktree")
            .icon(&ui::ICON_PLUS, t::idle())
            .build()
            .shrink_by(0.0)
            .on_press(|s: &mut State, tx: &mut Tx| crate::desks::open(s, tx))
    }))
}

/// A cell of the table, `share` of its width.
fn cell(key: &'static str, share: f32) -> El {
    row()
        .key(key)
        .flex_basis(0.0)
        .grow(share)
        .min_w(0.0)
        .px(12.0)
        .gap(6.0)
        .items_center()
        .clip_x()
}

const BRANCH: f32 = 44.0;
const UNMERGED: f32 = 22.0;
const UNCOMMITTED: f32 = 22.0;
const LAST_COMMIT: f32 = 12.0;

fn head(s: &State) -> El {
    let m = &s.branches_page;
    let main = root_of(s).unwrap_or_default();
    let can = || {
        m.lines.iter().filter_map(|line| match line {
            Line::Row(i) => Some(&m.rows[*i]).filter(|r| kept(r, &main, s).is_none()),
            Line::Heading(..) => None,
        })
    };
    let on = can().filter(|r| m.picked.contains(&r.key)).count();
    let check = match on {
        0 => Check::Off,
        n if n == can().count() => Check::On,
        _ => Check::Part,
    };
    let all = ui::checkbox("branches-all", check, "Select all");
    let all = if can().next().is_none() {
        all.opacity(0.0).inert()
    } else {
        all.on_press(move |s: &mut State, _: &mut Tx| {
            s.drop_question();
            let main = root_of(s).unwrap_or_default();
            let rows = s.branches_page.lines.iter().filter_map(|line| match line {
                Line::Row(i) => Some(&s.branches_page.rows[*i]),
                Line::Heading(..) => None,
            });
            let keys: Vec<String> = rows
                .filter(|r| kept(r, &main, s).is_none())
                .map(|r| r.key.clone())
                .collect();
            let picked = &mut s.branches_page.picked;
            if check == Check::On {
                keys.iter().for_each(|key| {
                    picked.remove(key);
                });
            } else {
                picked.extend(keys);
            }
        })
    };
    let title = |text: String| ui::words(text, t::caption(), t::muted()).truncate();
    row()
        .key("branches-head")
        .w_full()
        .h(34.0)
        .shrink_by(0.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .on_layout(|s: &mut State, [_, _, w, _]| {
            let m = &mut s.branches_page;
            let tight = w < t::BRANCH_TIGHT_W;
            if m.tight != tight {
                m.tight = tight;
                m.version += 1;
            }
        })
        .child(
            cell("name", BRANCH)
                .gap(10.0)
                .child(all)
                .child(title("Branch".into())),
        )
        .child(cell("unmerged", UNMERGED).child(title(format!("Not in {}", trunk(s)))))
        .children(
            (!m.tight).then(|| cell("uncommitted", UNCOMMITTED).child(title("Uncommitted".into()))),
        )
        .child(
            cell("last", LAST_COMMIT)
                .min_w(t::BRANCH_WHEN_MIN_W)
                .justify_end()
                .child(title("Last commit".into())),
        )
}

fn line(s: &State, i: usize) -> El {
    match s.branches_page.lines[i] {
        Line::Heading(group, count) => heading_line(s, group, count),
        Line::Row(i) => branch_line(s, &s.branches_page.rows[i]),
    }
}

fn heading_line(s: &State, group: Group, count: usize) -> El {
    let trunk = trunk(s);
    let (name, says) = match group {
        Group::Unmerged => (
            format!("Not in {trunk}"),
            format!("commits {trunk} does not have"),
        ),
        Group::Unread => (
            "Merged, worktree not read".into(),
            "uncommitted files not known".into(),
        ),
        Group::Uncommitted => (
            "Uncommitted".into(),
            "merged, with uncommitted files in the worktree".into(),
        ),
        Group::Merged => (
            "Merged".into(),
            format!("nothing that {trunk} does not have"),
        ),
    };
    row()
        .w_full()
        .h(t::BRANCH_ROW_H)
        .px(12.0)
        .pt(8.0)
        .gap(8.0)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .child(ui::words(name, t::ui_strong(), t::text_strong()).shrink_by(0.0))
        .child(ui::muted(format!("{count} · {says}")).truncate())
}

/// `+12 −3`, whichever of them there is.
fn lines_changed(added: usize, removed: usize) -> impl Iterator<Item = El> {
    let quiet = |text: String, color| ui::words(text, t::caption(), color).shrink_by(0.0);
    [
        (added > 0).then(|| quiet(format!("+{added}"), t::good())),
        (removed > 0).then(|| quiet(format!("−{removed}"), t::bad())),
    ]
    .into_iter()
    .flatten()
}

fn dot(row: &Row) -> Color {
    match row.checkout.as_ref().map(|c| c.state()) {
        Some(Standing::Stopped(_)) => t::warn(),
        _ if row.group() == Group::Merged => t::faint(),
        _ if is_agent_branch(&row.name) => t::ai(),
        _ => t::accent(),
    }
}

/// What a row's commits come to: how many trunk lacks, or that it has them.
fn holds(row: &Row, trunk: &str) -> Vec<El> {
    let count = |text: String| ui::words(text, t::ui(), t::text()).shrink_by(0.0);
    if row.trunk {
        let unpushed = row.checkout.as_ref().and_then(|c| c.ahead).unwrap_or(0);
        return (unpushed > 0)
            .then(|| count(format!("{unpushed} unpushed")))
            .into_iter()
            .collect();
    }
    let quiet = |text: String| ui::words(text, t::ui(), t::muted()).truncate();
    // What it is nearest to, where that is not the one the heading names.
    let aside = row.base.as_ref().filter(|_| row.aside);
    let base = aside.map_or(trunk, |b| &b.name);
    match row.unmerged() {
        None => Vec::new(),
        Some(0) if row.same_change() => vec![quiet(format!("Same change in {base}"))],
        Some(0) => aside
            .map(|b| quiet(format!("In {}", b.name)))
            .into_iter()
            .collect(),
        Some(n) => {
            let own = row.own.as_ref();
            let (added, removed) = own.map_or((0, 0), |own| (own.added, own.removed));
            let mut cells = vec![count(ui::count(n, "commit"))];
            cells.extend(lines_changed(added, removed));
            cells
        }
    }
}

fn uncommitted(row: &Row) -> Vec<El> {
    let Some(checkout) = &row.checkout else {
        return Vec::new();
    };
    let mut cells = Vec::new();
    if let Standing::Stopped(op) = checkout.state() {
        let word = ui::words(op.kind.word().to_string(), t::caption(), t::warn());
        cells.push(word.shrink_by(0.0));
    }
    if let Some(u) = checkout.uncommitted.filter(|u| u.files > 0) {
        let files = ui::count(u.files, "file");
        cells.push(ui::words(files, t::ui(), t::text()).shrink_by(0.0));
        cells.extend(lines_changed(u.added, u.removed));
    }
    cells
}

/// How many ignored files go with a row's worktree.
fn ignored(row: &Row) -> Option<El> {
    let n = row.ignored.as_ref()?.len();
    (n > 0).then(|| {
        ui::words(format!("{n} ignored"), t::caption(), t::muted())
            .key("ignored")
            .shrink_by(0.0)
    })
}

fn when(row: &Row) -> Option<i64> {
    match &row.branch {
        Some(branch) => branch.when,
        None => row.checkout.as_ref().and_then(|c| c.when),
    }
}

fn branch_line(s: &State, r: &Row) -> El {
    let m = &s.branches_page;
    let main = root_of(s).unwrap_or_default();
    let picked = m.picked.contains(&r.key);
    let on = picked || m.open.as_ref() == Some(&r.key);
    let check = match kept(r, &main, s) {
        // The column keeps its place where there is nothing to pick.
        Some(_) => el().size(16.0, 16.0).shrink_by(0.0),
        None => {
            let key = r.key.clone();
            let check = if picked { Check::On } else { Check::Off };
            ui::checkbox(format!("pick:{}", r.key), check, "Select").on_press(
                move |s: &mut State, _: &mut Tx| {
                    s.drop_question();
                    let picked = &mut s.branches_page.picked;
                    if !picked.remove(&key) {
                        picked.insert(key.clone());
                    }
                },
            )
        }
    };
    let (prefix, own) = r.name_parts();
    let folder = r.checkout.as_ref().map(|c| {
        rune::icon(&ui::ICON_FOLDER, 13.0)
            .color(t::muted())
            .shrink_by(0.0)
            .help(gitten_app::projects::shown(&checkouts::path_of(c)))
    });
    let name = cell("name", BRANCH)
        .gap(10.0)
        .child(check)
        .child(ui::dot(dot(r), 8.0).shrink_by(0.0))
        .child(
            row()
                .min_w(0.0)
                .items_center()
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
        .children(folder);
    let ago = when(r).map_or(String::new(), |when| time::ago(when, clock::now()));
    let key = r.key.clone();
    row()
        .w_full()
        .h(t::BRANCH_ROW_H)
        .items_center()
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .fill(if on { t::row_on() } else { Color::TRANSPARENT })
        .hover_fill(if on { t::row_on() } else { t::row_hover() })
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .label(r.name.clone())
        .on_press(move |s: &mut State, _: &mut Tx| {
            s.drop_question();
            let again = s.branches_page.open.as_ref() == Some(&key);
            s.branches_page.open = (!again).then(|| key.clone());
            if at_home(s) {
                s.request_main_dirty();
            }
        })
        .child(name)
        .child(cell("unmerged", UNMERGED).children(holds(r, &trunk(s))))
        .children((!s.branches_page.tight).then(|| {
            cell("uncommitted", UNCOMMITTED)
                .children(unread(s, r).then(|| ui::muted("Loading")))
                .children(uncommitted(r))
                .children(ignored(r))
        }))
        .child(
            cell("last", LAST_COMMIT)
                .min_w(t::BRANCH_WHEN_MIN_W)
                .justify_end()
                .child(ui::words(ago, t::ui(), t::muted()).truncate()),
        )
}

/// What is picked, what is lost with it, and the ways to be rid of it.
fn selection(m: &Model, going: &Going, trunk: &str) -> El {
    let boxed = ui::dock_box("branches-picked");
    let line = row()
        .w_full()
        .pl(18.0)
        .pr(12.0)
        .py(12.0)
        .gap(8.0)
        .items_center();
    if let Some(doing) = &m.doing {
        let doing = ui::words(doing.clone(), t::ui_strong(), t::text_strong());
        return boxed.child(line.child(doing));
    }
    let lost = lost(going, trunk);
    let holds = if lost.is_empty() {
        ui::muted(format!("Everything is in {trunk}"))
    } else {
        ui::words(lost.join(", "), t::caption(), t::warn())
    };
    let button = Button::new("branches-delete", "Delete");
    let button = if lost.is_empty() {
        button.primary()
    } else {
        button
    };
    boxed.child(
        line.child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .align(Align::Start)
                .child(ui::words(noun(going), t::ui_strong(), t::text_strong()))
                .child(holds),
        )
        .child(
            Button::new("branches-clear", "Clear")
                .ghost()
                .build()
                .on_press(|s: &mut State, _: &mut Tx| {
                    s.drop_question();
                    s.branches_page.picked.clear();
                }),
        )
        // With no branch among them, deleting is all there is to do.
        .children((going.worktrees > 0 && going.branches > 0).then(|| {
            Button::new("branches-remove-worktrees", "Remove worktrees only")
                .build()
                .on_press(|s: &mut State, _: &mut Tx| remove(s))
        }))
        .child(button.build().on_press(|s: &mut State, _: &mut Tx| {
            let picks = s.branches_page.picks();
            delete(s, picks);
        })),
    )
}

// ------------------------------------------------------------- the detail

fn detail(s: &State, r: &Row) -> El {
    let trunk = trunk(s);
    let now = clock::now();
    let said = |text: String| ui::words(text, t::ui(), t::text()).truncate();
    let mut facts = Vec::new();
    if let Some(when) = when(r) {
        facts.push((
            "Last commit",
            said(match time::ago(when, now) {
                now if now == "now" => "Now".into(),
                ago => format!("{ago} ago"),
            }),
        ));
    }
    if let Some(at) = r.checkout.as_ref() {
        let path = gitten_app::projects::shown(&checkouts::path_of(at));
        facts.push((
            "Worktree",
            ui::words(path.clone(), t::ui(), t::text())
                .truncate_head()
                .help_when_truncated(path),
        ));
    }
    if let Some(branch) = r.branch.as_ref().filter(|_| !r.trunk) {
        let behind = branch.behind.unwrap_or(0) as usize;
        let standing = match (r.unmerged(), behind) {
            (None, _) => None,
            (Some(0), _) if r.same_change() => Some("Has the same change".to_string()),
            (Some(0), _) => Some("Has all of it".into()),
            (Some(n), 0) => Some(format!("{n} ahead")),
            (Some(n), behind) => Some(format!("{n} ahead, {behind} behind")),
        };
        let base = r.base.as_ref().map_or(trunk.as_str(), |b| &b.rev);
        facts.extend(standing.map(|text| (base, said(text))));
    }
    if let Some((remote, name)) = r.branch.as_ref().and_then(|b| b.upstream.as_ref()) {
        let upstream = format!("{}/{}", remote.to_string_lossy(), name.to_string_lossy());
        facts.push(("Upstream", said(upstream)));
    }
    let uncommitted = uncommitted(r);
    if !uncommitted.is_empty() {
        let cells = row().gap(6.0).items_center().children(uncommitted);
        facts.push(("Uncommitted", cells));
    }
    if let Some(files) = r.ignored.as_ref().filter(|files| !files.is_empty()) {
        let files = files.join(", ");
        facts.push((
            "Ignored",
            ui::words(files.clone(), t::ui(), t::text())
                .wrap_anywhere()
                .max_lines(3)
                .help_when_truncated(files),
        ));
    }
    let own = r.own.as_ref().filter(|own| own.count > 0);
    let commits = own.map(|own| {
        let rows = own.commits.iter().take(COMMITS_SHOWN).map(|(id, subject)| {
            row()
                .w_full()
                .gap(10.0)
                .py(4.0)
                .items_center()
                .child(ui::mono_muted(id.clone()).shrink_by(0.0))
                .child(
                    ui::words(subject.clone(), t::ui(), t::text_soft())
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate()
                        .help_when_truncated(subject.clone()),
                )
        });
        let more = own.count.saturating_sub(COMMITS_SHOWN);
        col()
            .w_full()
            .pt(16.0)
            .child(el().pb(4.0).child(ui::muted("Commits")))
            .children(rows)
            .children((more > 0).then(|| ui::muted(format!("{more} more")).pt(4.0)))
    });
    let close = ui::icon_button("branch-close", &ui::ICON_CLOSE, false)
        .label("Close")
        .on_press(|s: &mut State, _: &mut Tx| s.branches_page.open = None);
    let page = col()
        .key("branch-detail-scroll")
        .w_full()
        .h_full()
        .px(16.0)
        .pt(4.0)
        .pb(20.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .child(
                    ui::words(r.name.clone(), t::ui_strong(), t::text_strong())
                        .key("branch-name")
                        .wrap_anywhere()
                        .grow(1.0)
                        .min_w(0.0),
                )
                .child(close.shrink_by(0.0)),
        )
        .child(el().w_full().pt(8.0).child(ui::facts(&facts, 84.0)))
        .children(commits)
        .child(actions(s, r, &trunk))
        .scroll(Default::default());
    col()
        .key("branch-detail")
        .w(t::BRANCH_PANEL_W)
        .shrink_by(0.0)
        .h_full()
        .border_sides([0.0, 0.0, 0.0, 1.0], t::line())
        .child(ui::bar(page))
}

/// Commits the detail lists before it says how many more there are.
const COMMITS_SHOWN: usize = 10;

/// What can be done with a row, the likeliest first.
fn actions(s: &State, r: &Row, trunk: &str) -> El {
    let mut all = col().w_full().pt(20.0).gap(7.0);
    let home = at_home(s);
    let unmerged = r.branch.is_some() && !r.trunk && r.group() == Group::Unmerged;
    let ahead = unmerged && r.unmerged() != Some(0);
    let here = r.checkout.as_ref().is_some_and(|c| c.path == s.here_bytes);
    if let Some(checkout) = &r.checkout {
        if ahead && home {
            let path = checkout.path.clone();
            all = all.child(
                Button::new("branch-review", "Review")
                    .primary()
                    .build()
                    .w_full()
                    .on_press(move |s: &mut State, _: &mut Tx| {
                        if path != s.here_bytes {
                            s.open_desk(&path);
                        }
                        s.show(Screen::Review);
                    }),
            );
        }
        if !here {
            let root = root_of(s).unwrap_or_default();
            let path = checkout.path.clone();
            let open = Button::new("branch-open", "Open worktree");
            let open = if ahead && home { open } else { open.primary() };
            all = all.child(
                open.build()
                    .w_full()
                    .on_press(move |s: &mut State, tx: &mut Tx| {
                        crate::sidebar::open(s, &root, &path, tx)
                    }),
            );
        }
    } else if let Some(branch) = r.branch.as_ref().filter(|_| home) {
        let at = BranchRow {
            display: r.name.clone(),
            target: Target::Local(branch.name.clone()),
            open_path: None,
        };
        let checkout = if s.main_dirty {
            "Stash and check out"
        } else {
            "Check out"
        };
        let new = at.clone();
        all = all
            .child(
                Button::new("branch-checkout", checkout)
                    .build()
                    .w_full()
                    .on_press(move |s: &mut State, _: &mut Tx| s.checkout_branch(&at)),
            )
            .child(
                Button::new("branch-new-worktree", "New worktree")
                    .build()
                    .w_full()
                    .on_press(move |s: &mut State, _: &mut Tx| s.new_worktree_for_branch(&new)),
            );
    }
    let head = s.head_branch().map(|b| b.display().into_owned());
    if let Some(head) = head.filter(|head| home && r.branch.is_some() && *head != r.name) {
        let shared = |key: &str, label: String, command: &'static str| {
            let button = Button::new(key, label.clone());
            match refusal(s, r) {
                Some(why) => button.unavailable(why).build(),
                None => button
                    .build()
                    .help(label)
                    .help_keys([crate::keys::cap(s, "branches", command)])
                    .on_press(move |s: &mut State, _: &mut Tx| branch_verb(s, command)),
            }
            .w_full()
        };
        let onto_trunk = head == trunk;
        // Into trunk there is nothing to merge of what it has.
        if unmerged || !onto_trunk {
            all = all.child(shared("branch-merge", format!("Merge into {head}"), MERGE));
        }
        if !onto_trunk {
            all = all.child(shared(
                "branch-rebase-head",
                format!("Rebase {head} onto this"),
                REBASE_HEAD,
            ));
        }
    }
    let behind = r.branch.as_ref().and_then(|b| b.behind).unwrap_or(0);
    if let Some(checkout) = r.checkout.as_ref().filter(|_| ahead && behind > 0) {
        let onto = r.base.as_ref().map_or(trunk, |b| &b.rev);
        let rebase = Button::new("branch-rebase", format!("Rebase onto {onto}"));
        let why = if checkout.operation.is_some() {
            Some("Unfinished operation")
        } else if checkout.uncommitted_files() > 0 {
            Some("Uncommitted files")
        } else if unread(s, r) {
            Some("Worktree still being read")
        } else {
            None
        };
        let question = format!("Rebase {} onto {onto}?", r.name);
        all = all.child(
            match why {
                Some(why) => rebase.unavailable(why).build(),
                None => rebase
                    .build()
                    .on_press(move |s: &mut State, _: &mut Tx| notice::ask(s, &question, REBASE)),
            }
            .w_full(),
        );
    }
    let main = root_of(s).unwrap_or_default();
    let label = match (&r.branch, &r.checkout) {
        (Some(_), None) => "Delete branch",
        (Some(_), Some(_)) => "Delete branch and worktree",
        (None, _) => "Delete worktree",
    };
    let button = Button::new("branch-delete", label);
    let key = r.key.clone();
    all.child(
        match kept(r, &main, s) {
            Some(why) => button.unavailable(why).build(),
            None => button
                .build()
                .help(label)
                .help_keys([crate::keys::cap(s, "branches", "branches.delete")])
                .on_press(move |s: &mut State, _: &mut Tx| delete(s, HashSet::from([key.clone()]))),
        }
        .w_full(),
    )
}
