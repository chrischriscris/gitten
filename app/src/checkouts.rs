//! Reading a repository's checkouts for a list of them: see
//! [`gitten_core::checkouts`] for what the list says.
//!
//! Works on any repository by its root, not only the one a client has open,
//! and takes no lock: an agent may be writing to any of these.

use std::path::{Path, PathBuf};

use gitten_core::branchlist::{Branch, Own};
use gitten_core::checkouts::{arrange, list, Checkout};
use gitten_core::ignored::remade;
use gitten_core::operation::Kind;
use gitten_core::par;
use gitten_core::refs::{self, Base};
use gitten_git::BranchActivity;

use crate::{GitOpener, Opener};

/// How many checkouts are read at once. Each is two processes at most.
const AT_ONCE: usize = 4;

/// How much of the list to read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    Everything,
    /// What is idle, and has not moved since it was read, stays as it was: a
    /// repository collects old checkouts, and a `git status` in each of them
    /// every few seconds is work nobody asked for.
    Active,
}

/// A repository's checkouts and branches, and when it last heard from its
/// remotes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Project {
    pub checkouts: Vec<Checkout>,
    pub branches: Vec<Branch>,
    /// The branches the others are measured against, trunk first.
    pub bases: Vec<Base>,
    pub fetched: Option<i64>,
}

impl Project {
    pub fn trunk(&self) -> Option<&str> {
        Some(self.bases.first()?.name.as_str())
    }
}

/// Reads the repository at `root`. `lasting` names the long-lived branches
/// beside trunk, `known` is the last answer and `now` decides what is idle. `None`
/// when `root` cannot be read.
///
/// `listed` gets all of it but what is in each checkout, which takes a
/// `git status` in every one and most of the time.
pub fn read(
    root: &Path,
    lasting: &[String],
    known: &[Checkout],
    depth: Depth,
    now: i64,
    listed: impl FnOnce(Project),
) -> Option<Project> {
    let repo = GitOpener.open(root);
    let worktrees = repo.worktrees().ok()?;
    let local = repo.branches().unwrap_or_default();
    let trunk = refs::trunk(&local, repo.remote_head().ok().flatten().as_deref());
    let remotes = repo.remote_branches().unwrap_or_default();
    let bases = refs::bases(trunk.as_deref(), lasting, &local, &remotes);
    let commits: Vec<&[u8]> = bases.iter().map(|b| b.commit.as_bytes()).collect();
    let activity = match commits.is_empty() {
        true => Vec::new(),
        false => repo.branch_activity(&commits).unwrap_or_default(),
    };
    // The base each is nearest to, as Review picks one, and how far. One of
    // them is measured against the others.
    let nearest = |a: &BranchActivity| {
        let others = a.counts.iter().enumerate();
        others
            .filter(|(i, _)| bases[*i].name.as_bytes() != a.name)
            .min_by_key(|(_, (ahead, _))| *ahead)
            .map(|(i, counts)| (i, *counts))
    };
    let rows = list(&worktrees, trunk.as_deref(), known);
    let activity_of = |row: &Checkout| activity.iter().find(|a| a.name == row.name.as_bytes());
    let rows = rows.into_iter().map(|mut row| {
        let branch = activity_of(&row);
        row.ahead = if row.trunk {
            local
                .iter()
                .find(|b| b.name.as_bytes() == row.name.as_bytes())
                .and_then(|b| b.upstream.as_ref()?.ahead)
        } else {
            branch.and_then(nearest).map(|(_, (ahead, _))| ahead)
        };
        row.behind = branch
            .filter(|_| !row.trunk)
            .and_then(nearest)
            .map(|(_, (_, behind))| behind);
        row.when = row.when.max(branch.map(|b| b.when));
        row
    });
    let branches = local.iter().map(|b| {
        let activity = activity.iter().find(|a| a.name == b.name.as_bytes());
        let near = activity.and_then(nearest);
        Branch {
            name: b.name.clone(),
            tip: b.commit.clone(),
            upstream: b
                .upstream
                .as_ref()
                .map(|up| (up.remote.clone(), up.branch.clone())),
            base: near.map(|(i, _)| i),
            ahead: near.map(|(_, (ahead, _))| ahead),
            behind: near.map(|(_, (_, behind))| behind),
            when: activity.map(|a| a.when),
        }
    });
    let mut project = Project {
        checkouts: rows.collect(),
        branches: branches.collect(),
        bases: bases.clone(),
        fetched: gitten_git::fetched_at(root),
    };
    listed(project.clone());
    project.checkouts = par::map(&project.checkouts, AT_ONCE, |row| {
        let mut row = row.clone();
        let branch = activity_of(&row);
        let still = known
            .iter()
            .any(|k| k.path == row.path && k.head == row.head && k.name == row.name);
        if depth == Depth::Active && still && row.idle(now) {
            return row;
        }
        let checkout = GitOpener.open(&path_of(&row));
        row.operation = checkout.operation();
        if row.operation.is_some_and(|op| op.kind == Kind::Rebase) {
            if let Some(branch) = checkout.rebased_branch() {
                row.name = String::from_utf8_lossy(&branch).into_owned();
            }
        }
        row.uncommitted = checkout.uncommitted().ok();
        let touched = row.uncommitted.and_then(|u| u.touched);
        row.when = branch.map(|b| b.when).max(touched);
        row
    });
    arrange(&mut project.checkouts);
    Some(project)
}

/// What each second commit holds that the first beside it does not, in their
/// order. `None` where git could not say. The answer is about commits, so it
/// stays true of them.
pub fn own(root: &Path, pairs: &[(String, String)]) -> Vec<Option<Own>> {
    let repo = GitOpener.open(root);
    par::map(pairs, AT_ONCE, |(base, tip)| {
        repo.own(base.as_bytes(), tip.as_bytes()).ok()
    })
}

/// How a repository's worktrees are looked through for ignored files that
/// removing one would lose.
#[derive(Clone, Debug, Default)]
pub struct Look {
    /// The main checkout, whose copy of a file is as good as the worktree's.
    pub main: PathBuf,
    /// Names nobody would miss: see [`gitten_core::ignored::remade`].
    pub disposable: Vec<String>,
}

/// A file larger than this is taken to differ from the main checkout's.
const COMPARED: u64 = 4 << 20;

impl Look {
    /// The ignored files only the worktree at `path` has, directories ending
    /// in `/`. `None` when git cannot say.
    pub fn ignored(&self, path: &[u8]) -> Option<Vec<String>> {
        let at = from_bytes(path);
        // One whose directory is gone has nothing left to lose.
        if !at.exists() {
            return Some(Vec::new());
        }
        let all = GitOpener.open(&at).ignored().ok()?;
        let own = all.iter().filter_map(|file| {
            let name = String::from_utf8_lossy(file).into_owned();
            let relative = from_bytes(file);
            let keeps = !remade(&name, &self.disposable)
                && !at.join(&relative).is_symlink()
                && !same_file(&at.join(&relative), &self.main.join(&relative));
            keeps.then_some(name)
        });
        Some(own.collect())
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    let size = |p: &Path| std::fs::metadata(p).ok().filter(|m| m.is_file());
    match (size(a), size(b)) {
        (Some(x), Some(y)) if x.len() == y.len() && x.len() <= COMPARED => {
            matches!((std::fs::read(a), std::fs::read(b)), (Ok(a), Ok(b)) if a == b)
        }
        _ => false,
    }
}

/// [`Look::ignored`] for several worktrees, in their order.
pub fn ignored(look: &Look, paths: &[Vec<u8>]) -> Vec<Option<Vec<String>>> {
    par::map(paths, AT_ONCE, |path| look.ignored(path))
}

/// Where `checkout` is.
pub fn path_of(checkout: &Checkout) -> PathBuf {
    from_bytes(&checkout.path)
}

fn from_bytes(path: &[u8]) -> PathBuf {
    use std::os::unix::ffi::OsStrExt;
    PathBuf::from(std::ffi::OsStr::from_bytes(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::checkouts::State;
    use std::process::Command;

    fn git(at: &Path, date: &str, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_COMMITTER_DATE", date)
            .current_dir(at)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
    }

    #[test]
    fn every_checkout_says_what_it_holds() {
        let dir = std::env::temp_dir().join(format!("gitten-checkouts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let main = dir.join("api");
        std::fs::create_dir_all(&main).unwrap();
        const DAY: &str = "2024-01-01T00:00:00Z";
        git(&main, DAY, &["init", "-q", "-b", "main"]);
        std::fs::write(main.join("a.txt"), "one\n").unwrap();
        git(&main, DAY, &["add", "."]);
        git(&main, DAY, &["commit", "-qm", "one"]);
        for name in ["fix", "t3/topics"] {
            let at = format!("../{}", name.replace('/', "-"));
            git(&main, DAY, &["worktree", "add", "-qb", name, &at]);
        }
        let (fix, topics) = (dir.join("fix"), dir.join("t3-topics"));
        std::fs::write(fix.join("a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(topics.join("b.txt"), "b\n").unwrap();
        git(&topics, DAY, &["add", "."]);
        git(&topics, DAY, &["commit", "-qm", "two"]);

        let now = crate::clock::now();
        let read =
            |known: &[Checkout], depth, now| read(&main, &[], known, depth, now, |_| ()).unwrap();
        let project = read(&[], Depth::Everything, now);
        let mut early = None;
        super::read(&main, &[], &[], Depth::Everything, now, |p| early = Some(p));
        let early = early.unwrap();
        assert_eq!(early.branches, project.branches);
        assert!(early.checkouts.iter().all(|c| c.uncommitted.is_none()));
        assert_eq!(early.checkouts.len(), project.checkouts.len());
        assert_eq!(project.trunk(), Some("main"));
        let ahead: Vec<_> = project.branches.iter().map(|b| b.ahead).collect();
        assert_eq!(ahead.iter().flatten().sum::<u32>(), 1, "{ahead:?}");
        let base = &project.bases[0].commit;
        let pair = |b: &Branch| (base.clone(), b.tip.clone());
        let pairs: Vec<_> = project.branches.iter().map(pair).collect();
        let held = own(&main, &pairs);
        assert_eq!(held.iter().flatten().map(|o| o.count).sum::<usize>(), 1);
        let first = project.checkouts;
        let names: Vec<_> = first.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["main", "fix", "t3/topics"]);
        assert_eq!(first[0].state(), State::Calm);
        assert_eq!(first[0].when, Some(1_704_067_200), "its last commit");
        let State::Edited(edits) = first[1].state() else {
            panic!("{:?}", first[1]);
        };
        assert_eq!((edits.files, edits.added, edits.removed), (1, 1, 0));
        assert_eq!(first[2].state(), State::Ahead(1));
        assert!(first[2].agent());
        assert!(!first[2].idle(now), "made just now, off an old commit");

        // Days later the edits in an idle one wait for a full read, unless
        // its HEAD moves.
        let later = now + 5 * 86_400;
        std::fs::write(fix.join("c.txt"), "c\n").unwrap();
        std::fs::write(topics.join("c.txt"), "c\n").unwrap();
        git(
            &topics,
            DAY,
            &["commit", "-q", "--allow-empty", "-m", "three"],
        );
        let active = read(&first, Depth::Active, later).checkouts;
        assert_eq!(active[1].uncommitted, first[1].uncommitted);
        assert_eq!(active[2].uncommitted.unwrap().files, 1);
        let all = read(&first, Depth::Everything, later).checkouts;
        assert_eq!(all[1].uncommitted.unwrap().files, 2);

        // Stopped halfway, git says only a sha: it is still that branch's.
        std::fs::write(topics.join("a.txt"), "topics\n").unwrap();
        git(&topics, DAY, &["commit", "-qam", "four"]);
        std::fs::write(main.join("a.txt"), "main\n").unwrap();
        git(&main, DAY, &["commit", "-qam", "main"]);
        let stopped = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["rebase", "-q", "main"])
            .current_dir(&topics)
            .output()
            .unwrap();
        assert!(!stopped.status.success());
        let rows = read(&all, Depth::Active, later).checkouts;
        assert_eq!(rows[2].name, "t3/topics");
        assert!(matches!(rows[2].state(), State::Stopped(op) if op.conflicts == 1));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
