//! Desk tabs and the worktree picker's shared state: the file a repository's
//! open tabs and seen HEADs live in, and the background survey that fills the
//! picker's status lines without blocking the window.
//!
//! The state file sits under `<git common dir>/gitten/desks`, shared by every
//! worktree of one repository, overridable through `GITTEN_DESKS` exactly like
//! the recent-projects list's `GITTEN_PROJECTS`. Missing or corrupt reads as
//! empty, failed writes are dropped: losing tab memory is never worth an
//! error.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use gitten_core::desks::{arrange, Entry, Opened};
use gitten_core::status::Status;
use gitten_core::worktrees::Worktree;
use gitten_git::Repo;

use crate::{GitOpener, Opener};

/// The file this repository's desk tabs live in, or `None` when git cannot
/// name a common dir.
pub fn file(root: &Path) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("GITTEN_DESKS") {
        return Some(PathBuf::from(path));
    }
    Some(file_in(&gitten_git::watch_targets(root)?.commondir))
}

/// The file inside a repository's shared git directory, `GITTEN_DESKS` aside.
pub fn file_in(common: &Path) -> PathBuf {
    common.join("gitten").join("desks")
}

/// Loads the file and says whether this is the first launch for the
/// repository (the file was missing). Missing or corrupt loads as empty.
pub fn load(file: &Path) -> (Opened, bool) {
    match std::fs::read(file) {
        Ok(bytes) => (Opened::parse(&bytes), false),
        Err(_) => (Opened::default(), true),
    }
}

/// Writes the state best effort: creates the parent directory and silently
/// drops any failure.
pub fn save(file: &Path, opened: &Opened) {
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, opened.to_bytes());
}

/// The rows the picker can draw immediately from the worktree list, before
/// the survey's status reads land.
pub fn baseline(worktrees: &[Worktree], opened: &Opened) -> Vec<Entry> {
    let fresh: HashSet<Vec<u8>> = opened
        .fresh(worktrees)
        .into_iter()
        .map(|w| w.path.clone())
        .collect();
    let mut entries: Vec<Entry> = worktrees
        .iter()
        .filter(|w| !w.bare)
        .map(|w| Entry {
            path: w.path.clone(),
            name: branch_name(w),
            ahead: None,
            dirty: None,
            when: None,
            contained: false,
            fresh: fresh.contains(&w.path),
            open: opened.is_open(&w.path),
        })
        .collect();
    arrange(&mut entries);
    entries
}

/// Reads what the picker's status lines need: one branch-activity listing
/// against trunk for ahead/age/contained, and each worktree's status for its
/// changed-file count. Runs on a worker thread; a failed per-worktree status
/// leaves that row's dirty count unknown rather than dropping it.
///
/// So does the row of `here`, the caller's own checkout: its files are already
/// being listed, and a second `git status` of a large tree is the slowest thing
/// a window does as it opens.
pub fn survey(
    repo: &dyn Repo,
    worktrees: &[Worktree],
    trunk: Option<&str>,
    opened: &Opened,
    here: &[u8],
) -> Vec<Entry> {
    let activity = match trunk {
        Some(base) => repo.branch_activity(base.as_bytes()).unwrap_or_default(),
        None => Vec::new(),
    };
    let fresh: HashSet<Vec<u8>> = opened
        .fresh(worktrees)
        .into_iter()
        .map(|w| w.path.clone())
        .collect();
    let rows: Vec<&Worktree> = worktrees.iter().filter(|w| !w.bare).collect();
    // A `git status` each, the slow part of a survey.
    let mut entries: Vec<Entry> = gitten_core::par::map(&rows, 4, |w| {
        let name = branch_name(w);
        let found = w
            .branch
            .as_ref()
            .and_then(|b| activity.iter().find(|a| a.name == *b));
        let ahead = found.map(|a| a.ahead);
        let when = found.map(|a| a.when);
        // Trunk is never "in trunk": it is the line the others are
        // measured against, so it sorts by age like any other row.
        let is_trunk = trunk.is_some_and(|t| t.as_bytes() == w.branch.as_deref().unwrap_or(b""));
        let contained = w.branch.is_some() && !is_trunk && ahead == Some(0);
        let dirty = (w.path != here)
            .then(|| GitOpener.open(&path_from_bytes(&w.path)).status().ok())
            .flatten()
            .map(|status| changed_files(&status));
        Entry {
            path: w.path.clone(),
            name,
            ahead,
            dirty,
            when,
            contained,
            fresh: fresh.contains(&w.path),
            open: opened.is_open(&w.path),
        }
    });
    arrange(&mut entries);
    entries
}

/// Expands the configured worktree root against `home`: `~` and `~/…`
/// name the home directory, an empty value falls back to
/// [`gitten_core::desks::DEFAULT_WORKTREES_DIR`], and anything else is
/// the path as written. Pure over its inputs so the rule is a test
/// rather than whatever the process environment happened to hold.
pub fn expand_worktrees_dir(dir: &str, home: Option<&Path>) -> PathBuf {
    let dir = dir.trim();
    let dir = if dir.is_empty() {
        gitten_core::desks::DEFAULT_WORKTREES_DIR
    } else {
        dir
    };
    if dir == "~" {
        return home
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(dir));
    }
    if let Some(rest) = dir.strip_prefix("~/") {
        if let Some(home) = home {
            return home.join(rest);
        }
    }
    PathBuf::from(dir)
}

/// The configured root over this process's home directory.
pub fn worktrees_root(configured: &str) -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    expand_worktrees_dir(configured, home.as_deref())
}

/// Where a new worktree for `branch` of the repository whose main
/// checkout is `main_path` goes: `<root>/<repo>/<slug>`, the rule
/// [`gitten_core::desks::worktree_path`] spells, over the expanded
/// root. `repo` is the main checkout's own directory name.
pub fn new_worktree_path(configured_dir: &str, main_path: &Path, branch: &str) -> PathBuf {
    let root = worktrees_root(configured_dir);
    let repo = main_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    PathBuf::from(gitten_core::desks::worktree_path(
        &root.to_string_lossy(),
        &repo,
        branch,
    ))
}

fn branch_name(w: &Worktree) -> String {
    match &w.branch {
        Some(branch) => String::from_utf8_lossy(branch).into_owned(),
        None => gitten_core::short_sha(&w.head).to_string(),
    }
}

fn path_from_bytes(bytes: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
}

/// Distinct paths the working tree reports, across all four status lists —
/// the same count the Changes pane's label spells.
fn changed_files(status: &Status) -> usize {
    let mut seen: HashSet<&[u8]> = HashSet::new();
    for path in status
        .staged
        .iter()
        .map(|e| e.path.as_bytes())
        .chain(status.unstaged.iter().map(|e| e.path.as_bytes()))
        .chain(status.untracked.iter().map(|e| e.path.as_bytes()))
        .chain(status.conflicts.iter().map(|e| e.path.as_bytes()))
    {
        seen.insert(path);
    }
    seen.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("gitten-desks-tests-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

    #[test]
    fn missing_file_loads_empty_and_marks_first_run() {
        let dir = scratch("missing");
        let file = dir.join("nested").join("desks");
        let (opened, first_run) = load(&file);
        assert!(opened.tabs().is_empty());
        assert!(first_run);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_round_trip_through_a_nested_dir() {
        let dir = scratch("roundtrip");
        let file = dir.join("gitten").join("desks");
        let mut opened = Opened::default();
        opened.open(b"/repo/main");
        opened.open(b"/repo/with\ttab");
        let worktree = Worktree {
            path: b"/repo/main".to_vec(),
            head: "abc123".into(),
            branch: Some(b"main".to_vec()),
            bare: false,
            lock: None,
            prunable: None,
        };
        opened.mark_seen(std::slice::from_ref(&worktree));
        opened.set_section(
            b"/repo/main",
            gitten_core::desks::DeskSection {
                view: gitten_core::desks::DeskView::Review,
                group: gitten_core::review::By::Topic,
            },
        );
        save(&file, &opened);
        let (loaded, first_run) = load(&file);
        assert!(!first_run);
        assert_eq!(loaded, opened);
        assert_eq!(loaded.tabs().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_loads_as_empty_not_first_run() {
        let dir = scratch("corrupt");
        let file = dir.join("desks");
        std::fs::write(&file, b"open\t/repo/a\nseen\tdeadbeef\t/repo/a\njunk\n").unwrap();
        let (opened, first_run) = load(&file);
        assert!(!first_run);
        assert_eq!(opened.tabs(), &[b"/repo/a".to_vec()]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn changed_files_counts_distinct_paths_across_lists() {
        use gitten_core::status::*;
        let mut status = Status::default();
        let path = PathBytes::from("a.txt");
        status.staged.push(StagedEntry {
            path: path.clone(),
            change: Change::Modified,
            old_path: None,
            kind: Kind::File,
            submodule: Submodule::default(),
        });
        status.unstaged.push(UnstagedEntry {
            path: path.clone(),
            change: Change::Modified,
            kind: Kind::File,
            submodule: Submodule::default(),
        });
        status.untracked.push(UntrackedEntry {
            path: PathBytes::from("b.txt"),
        });
        assert_eq!(changed_files(&status), 2);
    }

    #[test]
    fn worktree_roots_expand_tilde_and_fall_back_to_the_default() {
        let home = Path::new("/home/u");
        assert_eq!(
            expand_worktrees_dir("~/.gitten/worktrees", Some(home)),
            PathBuf::from("/home/u/.gitten/worktrees")
        );
        assert_eq!(expand_worktrees_dir("~", Some(home)), home.to_path_buf());
        assert_eq!(
            expand_worktrees_dir("", Some(home)),
            PathBuf::from("/home/u/.gitten/worktrees")
        );
        assert_eq!(
            expand_worktrees_dir("/tmp/wt", Some(home)),
            PathBuf::from("/tmp/wt")
        );
        assert_eq!(
            new_worktree_path("/tmp/wt", Path::new("/src/my-repo"), "agent/fix"),
            PathBuf::from("/tmp/wt/my-repo/agent-fix")
        );
    }

    #[test]
    fn baseline_lists_worktrees_without_blocking_and_skips_bare() {
        let main = Worktree {
            path: b"/repo".to_vec(),
            head: "aaa".into(),
            branch: Some(b"main".to_vec()),
            bare: false,
            lock: None,
            prunable: None,
        };
        let bare = Worktree {
            path: b"/repo.git".to_vec(),
            head: String::new(),
            branch: None,
            bare: true,
            lock: None,
            prunable: None,
        };
        let mut opened = Opened::default();
        opened.open(b"/repo");
        let entries = baseline(&[main, bare], &opened);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "main");
        assert!(entries[0].open);
        assert!(!entries[0].fresh);
        assert!(entries[0].ahead.is_none());
    }
}
