//! Recently opened repositories, most-recent first.
//!
//! One line per repository, in the order to show them: its path, then a tab
//! and the second it was last opened. It lives in the user's state directory
//! and not beside the config, because nobody edits it and losing it costs
//! nothing but the list.
//!
//! Hand-rolled lines rather than TOML for the reason `shell::session` encodes
//! by hand: a format nobody hand-edits does not need a parser, and this file
//! is read once at startup and rewritten on every open.
//!
//! Best effort throughout: a missing or corrupt file loads as empty, a failed
//! write is silently dropped. Losing the recent list is never worth an error,
//! and never a panic.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::clock;

/// How many repositories are remembered. Past this the oldest entry falls off.
pub const MAX: usize = 15;

/// `$XDG_STATE_HOME/gitten/projects`, or `~/.local/state` in its place.
/// `GITTEN_PROJECTS` names another file, so a test or a headless run never
/// writes to the real one.
pub fn path() -> PathBuf {
    resolve(
        std::env::var_os("GITTEN_PROJECTS").map(PathBuf::from),
        std::env::var_os("XDG_STATE_HOME").map(PathBuf::from),
        std::env::var_os("HOME").map(PathBuf::from),
    )
}

fn resolve(explicit: Option<PathBuf>, xdg: Option<PathBuf>, home: Option<PathBuf>) -> PathBuf {
    if let Some(explicit) = explicit {
        return explicit;
    }
    // XDG says a relative base is invalid and to be ignored.
    let base = xdg
        .filter(|p| p.is_absolute())
        .or_else(|| home.map(|h| h.join(".local/state")));
    match base {
        Some(base) => base.join("gitten/projects"),
        None => PathBuf::from("target/gitten-projects"),
    }
}

/// One remembered repository.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    path: PathBuf,
    /// When it was last opened. A line from before times were kept has none.
    when: Option<i64>,
}

/// The stored list, most-recent first. Blank lines are skipped; a missing file
/// — or one that is not UTF-8 — loads as empty, never an error.
pub fn load() -> Vec<PathBuf> {
    paths(entries())
}

fn paths(entries: Vec<Entry>) -> Vec<PathBuf> {
    entries.into_iter().map(|e| e.path).collect()
}

fn entries() -> Vec<Entry> {
    let text = std::fs::read_to_string(path()).unwrap_or_default();
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            let timed = line
                .rsplit_once('\t')
                .and_then(|(path, when)| Some((path, when.parse().ok()?)));
            let (path, when) = match timed {
                Some((path, when)) => (path, Some(when)),
                None => (line, None),
            };
            Entry {
                path: path.into(),
                when,
            }
        })
        .collect()
}

/// A repository, resolved from any path in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// What the repository is known by whichever of its worktrees is open:
    /// the main checkout, or the git directory of a bare one.
    pub root: PathBuf,
    /// The checkout the path is in; `root` when it is in none.
    pub checkout: PathBuf,
    /// Its tabs file: see [`crate::desks::file`].
    pub desks: PathBuf,
}

/// The repository `path` is in, or `None`. Runs git.
pub fn find(path: &Path) -> Option<Found> {
    let targets = gitten_git::watch_targets(path)?;
    let root = norm(&root_of(&targets.commondir, targets.worktree.as_deref()));
    Some(Found {
        checkout: targets.worktree.unwrap_or_else(|| root.clone()),
        desks: crate::desks::file_in(&targets.commondir),
        root,
    })
}

fn root_of(common: &Path, worktree: Option<&Path>) -> PathBuf {
    // A submodule's git directory is inside its parent's.
    let submodule = common
        .components()
        .zip(common.components().skip(1))
        .any(|(a, b)| a.as_os_str() == ".git" && b.as_os_str() == "modules");
    match (common.parent(), worktree) {
        (Some(parent), _) if common.ends_with(".git") => parent.to_path_buf(),
        (_, Some(worktree)) if submodule => worktree.to_path_buf(),
        _ => common.to_path_buf(),
    }
}

/// What to call the repository at `root`: its directory's name.
pub fn name(root: &Path) -> String {
    let last = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let name = last(root).unwrap_or_else(|| root.to_string_lossy().into_owned());
    // `project/.bare`, a bare repository its worktrees sit around.
    if name == ".bare" {
        if let Some(parent) = root.parent().and_then(last) {
            return parent;
        }
    }
    match name.strip_suffix(".git") {
        Some(stem) if !stem.is_empty() => stem.to_string(),
        _ => name,
    }
}

/// The directory `path` is in, as [`shown`] writes it.
pub fn place(path: &Path) -> String {
    shown(path.parent().unwrap_or(path))
}

/// `path` with the home directory as `~`.
pub fn shown(path: &Path) -> String {
    short(path, std::env::var_os("HOME").as_deref().map(Path::new))
}

fn short(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// A remembered repository with what a list of them shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub root: PathBuf,
    pub name: String,
    pub place: String,
    /// How many checkouts it has.
    pub worktrees: usize,
    /// When it was last opened.
    pub when: Option<i64>,
    /// Nothing is at its path any more.
    pub missing: bool,
    /// Never opened: [`nearby`] came across it.
    pub found: bool,
}

impl Listed {
    /// Reads a directory and runs no git.
    fn at(root: PathBuf, when: Option<i64>) -> Listed {
        let git = root.join(".git");
        let common = if git.is_dir() { &git } else { &root };
        // A bare repository is no checkout of its own.
        let linked = std::fs::read_dir(common.join("worktrees")).map_or(0, |dir| dir.count());
        Listed {
            name: name(&root),
            place: place(&root),
            worktrees: linked + usize::from(git.exists()),
            when,
            missing: !root.exists(),
            found: false,
            root,
        }
    }
}

/// The stored list with what to show of each. Reads a directory per
/// repository and runs no git, but a path may be on a disk that is slow to answer.
pub fn list() -> Vec<Listed> {
    entries()
        .into_iter()
        .map(|e| Listed::at(e.path, e.when))
        .collect()
}

/// Where people keep their repositories, for whoever has opened none yet.
const USUAL: [&str; 8] = [
    "Projects",
    "projects",
    "Code",
    "code",
    "Developer",
    "dev",
    "src",
    "repos",
];

/// How far below a folder a repository is looked for.
const DEPTH: usize = 3;

/// How many folders are read before giving up: one configured too high up, or
/// a tree with no repository in it.
const FOLDERS: usize = 4000;

/// The repositories on this machine that are not in `known`, by name: those
/// in `dirs`, or, with none configured, beside the known ones and in the
/// usual places. Reads directories and runs no git.
pub fn nearby(known: &[Listed], dirs: &[String]) -> Vec<Listed> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let known: Vec<PathBuf> = known.iter().map(|r| norm(&r.root)).collect();
    let mut found = Vec::new();
    let mut left = FOLDERS;
    for dir in folders(&known, dirs, home.as_deref()) {
        walk(&dir, DEPTH, &mut left, &mut found);
    }
    found.sort();
    found.dedup();
    found.retain(|root| !known.contains(root));
    let listed = found.into_iter().map(|root| Listed {
        found: true,
        ..Listed::at(root, None)
    });
    let mut listed: Vec<Listed> = listed.collect();
    listed.sort_by_key(|r| (r.name.to_lowercase(), r.place.clone()));
    listed
}

/// The folders to look through, none inside another.
fn folders(known: &[PathBuf], dirs: &[String], home: Option<&Path>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = if dirs.is_empty() {
        let beside = known.iter().filter_map(|root| root.parent());
        let usual = home
            .into_iter()
            .flat_map(|h| USUAL.map(|name| h.join(name)));
        // Home itself, and what is above it, hold everything else too.
        beside
            .filter(|dir| home.is_none_or(|home| !norm(home).starts_with(dir)))
            .map(Path::to_path_buf)
            .chain(usual)
            .collect()
    } else {
        dirs.iter()
            .filter(|dir| !dir.trim().is_empty())
            .map(|dir| crate::desks::expand_worktrees_dir(dir, home))
            .collect()
    };
    all.retain(|dir| dir.is_dir());
    all.iter_mut().for_each(|dir| *dir = norm(dir));
    all.sort();
    // Sorted, so whatever holds a folder is before it.
    all.dedup_by(|dir, before| dir.starts_with(before));
    all
}

/// Notes the repositories at and under `dir`. A linked worktree and a
/// submodule have a `.git` file, and are their repository's.
fn walk(dir: &Path, depth: usize, left: &mut usize, found: &mut Vec<PathBuf>) {
    let git = dir.join(".git");
    if git.is_dir() {
        found.push(dir.to_path_buf());
        return;
    }
    if depth == 0 || *left == 0 || git.exists() {
        return;
    }
    *left -= 1;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let folder = entry.file_type().is_ok_and(|t| t.is_dir());
        if folder && !name.starts_with('.') && !gitten_core::ignored::remade(&name, &[]) {
            walk(&entry.path(), depth - 1, left, found);
        }
    }
}

/// The path as the filesystem spells it, so `/tmp/x` and `/tmp/x/.` compare
/// equal. Falls back to as-given when the path does not exist (yet) and there
/// is nothing to canonicalize against.
fn norm(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Two entries name the same repository when their normalised forms agree —
/// each side normalised on its own, so an entry stored raw still matches once
/// the directory exists.
fn same(a: &Path, b: &Path) -> bool {
    norm(a) == norm(b)
}

/// Changes the list: one change at a time, since clients make them from
/// background threads.
fn edit(change: impl FnOnce(&mut Vec<Entry>)) -> Vec<PathBuf> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut list = entries();
    change(&mut list);
    let file = path();
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut text = String::new();
    for entry in &list {
        text.push_str(&entry.path.to_string_lossy());
        if let Some(when) = entry.when {
            text.push_str(&format!("\t{when}"));
        }
        text.push('\n');
    }
    let _ = std::fs::write(file, text);
    paths(list)
}

/// Notes `path` as opened now: canonicalized when possible, moved to the
/// front, deduped, truncated to [`MAX`]. Writes the list back and returns it.
/// Best-effort I/O throughout — never panics.
pub fn record(path: &Path) -> Vec<PathBuf> {
    edit(|list| {
        let key = norm(path);
        list.retain(|entry| !same(&entry.path, &key));
        list.insert(
            0,
            Entry {
                path: key,
                when: Some(clock::now()),
            },
        );
        list.truncate(MAX);
    })
}

/// Drops `path` from the list — matching canonicalized when possible, raw
/// otherwise — writes the list back and returns it. Best-effort, never panics.
pub fn remove(path: &Path) -> Vec<PathBuf> {
    edit(|list| list.retain(|entry| !same(&entry.path, path)))
}

/// Points `GITTEN_PROJECTS` at one file for the lifetime of this value, and
/// puts whatever was there back on drop — a panicking test included. The
/// override is one process-global variable, so the guard is the whole
/// cleanup story: a body that unwinds cannot leak its spelling of the
/// variable into every test that runs after it.
#[doc(hidden)]
pub struct EnvOverride {
    prev: Option<std::ffi::OsString>,
}

impl EnvOverride {
    /// Overrides the store path for as long as the guard lives.
    pub fn set(file: &Path) -> Self {
        let prev = std::env::var_os("GITTEN_PROJECTS");
        std::env::set_var("GITTEN_PROJECTS", file);
        Self { prev }
    }
}

impl Drop for EnvOverride {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(prev) => std::env::set_var("GITTEN_PROJECTS", prev),
            None => std::env::remove_var("GITTEN_PROJECTS"),
        }
    }
}

/// Serializes every test that redirects the store through the env override.
///
/// `GITTEN_PROJECTS` is one process-global variable, and this crate's own
/// tests are not the only ones that point it somewhere: a lock shared by
/// every redirecting test — wherever they live — is what keeps two of them
/// from holding different overrides at once.
#[doc(hidden)]
pub fn env_lock() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    SERIAL
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("gitten-projects-tests");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(name);
        let _ = std::fs::remove_file(&file);
        file
    }

    /// Points `path()` at a fresh scratch file, runs `body`, then unsets the
    /// override and removes the file. Serialized: the env var is global, and
    /// the guard is what makes that true even when `body` panics.
    fn with_scratch(name: &str, body: impl FnOnce(&Path)) {
        let _guard = env_lock();
        let file = scratch(name);
        let _override = EnvOverride::set(&file);
        body(&file);
        let _ = std::fs::remove_file(&file);
    }

    #[test]
    fn the_env_override_names_the_file() {
        let _guard = env_lock();
        let file = scratch("override");
        let _override = EnvOverride::set(&file);
        assert_eq!(path(), file);
    }

    #[test]
    fn repositories_beside_the_known_ones_are_found() {
        let dir = std::env::temp_dir().join(format!("gitten-nearby-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for repo in [
            "b",
            "work/a",
            "work/a/inner",
            "node_modules/dep",
            ".hidden/x",
        ] {
            std::fs::create_dir_all(dir.join(repo).join(".git")).unwrap();
        }
        std::fs::create_dir_all(dir.join("tree")).unwrap();
        std::fs::write(dir.join("tree/.git"), "gitdir: elsewhere").unwrap();
        std::fs::create_dir_all(dir.join("1/2/3/4/.git")).unwrap();
        let names = |known: &[Listed], dirs: &[String]| -> Vec<String> {
            let all = nearby(known, dirs).into_iter();
            all.filter(|r| r.found && r.root.starts_with(norm(&dir)))
                .map(|r| r.name)
                .collect()
        };
        let known = [Listed::at(dir.join("b"), Some(1))];
        assert_eq!(names(&known, &[]), ["a"]);
        let at = dir.to_string_lossy().into_owned();
        assert_eq!(names(&[], &[at.clone(), format!("{at}/work")]), ["a", "b"]);
        assert!(names(&known, &[format!("{at}/gone")]).is_empty());

        let home = Path::new("/h");
        let known = [PathBuf::from("/h/api"), PathBuf::from("/api")];
        assert!(
            folders(&known, &[], Some(home)).is_empty(),
            "not all of home"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn it_lives_in_the_state_directory() {
        let home = Some(PathBuf::from("/h"));
        let xdg = |p: &str| Some(PathBuf::from(p));
        assert_eq!(
            resolve(None, xdg("/s"), home.clone()),
            Path::new("/s/gitten/projects")
        );
        for ignored in [None, xdg("rel")] {
            assert_eq!(
                resolve(None, ignored, home.clone()),
                Path::new("/h/.local/state/gitten/projects")
            );
        }
        assert_eq!(resolve(xdg("/f"), xdg("/s"), home), Path::new("/f"));
    }

    #[test]
    fn a_repository_is_known_by_its_main_checkout() {
        let root = |common: &str, worktree: Option<&str>| {
            root_of(Path::new(common), worktree.map(Path::new))
        };
        let app = Path::new("/p/app");
        assert_eq!(root("/p/app/.git", Some("/p/app")), app);
        assert_eq!(root("/p/app/.git", Some("/w/feature")), app);
        assert_eq!(
            root("/p/app/.git/modules/lib", Some("/p/app/lib")),
            Path::new("/p/app/lib")
        );
        assert_eq!(root("/p/app.git", None), Path::new("/p/app.git"));
        assert_eq!(root("/p/app.git", Some("/w/x")), Path::new("/p/app.git"));
    }

    #[test]
    fn a_repository_is_called_by_its_directory() {
        assert_eq!(name(Path::new("/p/app")), "app");
        assert_eq!(name(Path::new("/p/app.git")), "app");
        assert_eq!(name(Path::new("/p/app/.bare")), "app");
        assert_eq!(name(Path::new("/")), "/");
        let home = Some(Path::new("/h"));
        assert_eq!(short(Path::new("/h"), home), "~");
        assert_eq!(short(Path::new("/h/code"), home), "~/code");
        assert_eq!(short(Path::new("/hub/code"), home), "/hub/code");
    }

    #[test]
    fn a_list_says_when_each_was_opened_and_which_are_gone() {
        with_scratch("listed", |file| {
            let dir = std::env::temp_dir().join("gitten-projects-listed");
            std::fs::create_dir_all(dir.join(".git/worktrees/fix")).unwrap();
            // A line from before times were kept.
            std::fs::write(file, "/nowhere/old\n").unwrap();
            record(&dir);
            let list = list();
            assert_eq!((list[0].worktrees, list[0].missing), (2, false));
            assert!(list[0].when.is_some());
            assert_eq!((list[1].name.as_str(), list[1].missing), ("old", true));
            assert_eq!(list[1].when, None);
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn a_missing_file_loads_as_empty() {
        with_scratch("missing", |_| {
            assert!(load().is_empty());
        });
    }

    #[test]
    fn records_come_back_most_recent_first() {
        with_scratch("round-trip", |_| {
            record(Path::new("/tmp/gitten-test-a"));
            record(Path::new("/tmp/gitten-test-b"));
            record(Path::new("/tmp/gitten-test-c"));
            assert_eq!(
                load(),
                vec![
                    PathBuf::from("/tmp/gitten-test-c"),
                    PathBuf::from("/tmp/gitten-test-b"),
                    PathBuf::from("/tmp/gitten-test-a"),
                ]
            );
        });
    }

    #[test]
    fn re_recording_moves_to_front_without_dupes() {
        with_scratch("re-record", |_| {
            record(Path::new("/tmp/gitten-test-a"));
            record(Path::new("/tmp/gitten-test-b"));
            let list = record(Path::new("/tmp/gitten-test-a"));
            assert_eq!(
                list,
                vec![
                    PathBuf::from("/tmp/gitten-test-a"),
                    PathBuf::from("/tmp/gitten-test-b"),
                ]
            );
            assert_eq!(load(), list, "the move survived the write");
        });
    }

    #[test]
    fn the_list_is_capped_at_max() {
        with_scratch("truncate", |_| {
            let mut list = Vec::new();
            for i in 0..MAX + 5 {
                list = record(Path::new(&format!("/tmp/gitten-test-{i}")));
            }
            assert_eq!(list.len(), MAX);
            assert_eq!(
                list[0],
                PathBuf::from(format!("/tmp/gitten-test-{}", MAX + 4)),
                "the newest entry is first"
            );
            assert!(
                !list.contains(&PathBuf::from("/tmp/gitten-test-0")),
                "the oldest entries fell off"
            );
            assert_eq!(load(), list, "the cap survived the write");
        });
    }

    #[test]
    fn a_corrupt_file_loads_as_empty() {
        with_scratch("corrupt", |file| {
            std::fs::write(file, [0xff, 0xfe, 0x00, 0x80]).unwrap();
            assert!(
                load().is_empty(),
                "non-UTF-8 bytes are ignored, never a panic"
            );
        });
    }

    #[test]
    fn blank_lines_are_skipped() {
        with_scratch("blanks", |file| {
            std::fs::write(file, "/tmp/a\n\n   \n/tmp/b\n").unwrap();
            assert_eq!(
                load(),
                vec![PathBuf::from("/tmp/a"), PathBuf::from("/tmp/b")]
            );
        });
    }

    #[test]
    fn remove_drops_the_entry_and_keeps_the_order() {
        with_scratch("remove", |_| {
            record(Path::new("/tmp/gitten-test-a"));
            record(Path::new("/tmp/gitten-test-b"));
            record(Path::new("/tmp/gitten-test-c"));
            let list = remove(Path::new("/tmp/gitten-test-b"));
            assert_eq!(
                list,
                vec![
                    PathBuf::from("/tmp/gitten-test-c"),
                    PathBuf::from("/tmp/gitten-test-a"),
                ]
            );
            assert_eq!(load(), list, "the removal survived the write");
        });
    }

    #[test]
    fn remove_matches_through_canonicalization() {
        with_scratch("remove-canon", |_| {
            let dir = std::env::temp_dir().join("gitten-projects-canon");
            let _ = std::fs::create_dir_all(&dir);
            record(&dir);
            assert_eq!(load().len(), 1);
            // `dir/.` is a different string for the same directory; removing
            // through it must still drop the entry.
            let list = remove(&dir.join("."));
            assert!(list.is_empty(), "still there: {list:?}");
            assert!(load().is_empty());
            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn removing_what_is_not_there_keeps_the_list() {
        with_scratch("remove-missing", |_| {
            record(Path::new("/tmp/gitten-test-a"));
            let list = remove(Path::new("/tmp/gitten-test-nowhere"));
            assert_eq!(list, vec![PathBuf::from("/tmp/gitten-test-a")]);
        });
    }
}
