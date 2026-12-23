//! Every uncommitted file's diff, for a page that shows them all at once.
//!
//! The files list says which files there are; this reads what each of them
//! holds, one process per side of the index however many files are on it.

use gitten_core::conflict::Part;
use gitten_core::differ::{Differs, Overrides};
use gitten_core::status::PathBytes;
use gitten_core::{par, FileDiff};
use gitten_git::{Pair, Repo};

use crate::panes::files::Section;

/// How many lines of diff are read before the rest waits to be asked for. A
/// generated file nobody ignored should not hold up the ones being read.
pub const LINES: usize = 40_000;

/// Shared lines shown around a conflict.
const AROUND: usize = 3;

const AT_ONCE: usize = 4;

/// What one file's place on the page holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    Diff(FileDiff),
    /// A file with conflict markers, side by side with nothing lost.
    Conflict(FileDiff, Vec<Part>),
    /// Past [`LINES`]: how many lines it has.
    Later(usize),
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub section: Section,
    pub path: PathBytes,
    pub body: Body,
}

/// Reads `files`, in their order. `limit` is how many lines of diff to read
/// before the rest is left as [`Body::Later`].
pub fn read(
    repo: &dyn Repo,
    differs: &Differs,
    over: &Overrides,
    files: &[(Section, PathBytes)],
    limit: usize,
) -> Result<Vec<Change>, String> {
    let any = |section| files.iter().any(|(s, _)| *s == section);
    let (staged, unstaged) = std::thread::scope(|scope| {
        let staged = any(Section::Staged).then(|| scope.spawn(|| repo.pairs_staged(None)));
        let unstaged = if any(Section::Unstaged) || any(Section::Conflicts) {
            repo.pairs_unstaged(None)
        } else {
            Ok(Vec::new())
        };
        let staged = match staged {
            Some(read) => read.join().unwrap_or_else(|_| Err("a read failed".into())),
            None => Ok(Vec::new()),
        };
        (staged, unstaged)
    });
    let (staged, unstaged) = (staged?, unstaged?);
    let of = |pairs: &[Pair], path: &str| -> Option<FileDiff> {
        let pair = pairs.iter().find(|p| p.path == path)?;
        gitten_git::diff_pairs(std::slice::from_ref(pair), differs, over).pop()
    };
    let bodies = par::map(files, AT_ONCE, |(section, path)| {
        let text = path.to_string_lossy();
        let none = || FileDiff {
            path: text.to_string(),
            hunks: Vec::new(),
        };
        match section {
            Section::Staged => Body::Diff(of(&staged, &text).unwrap_or_else(none)),
            Section::Unstaged => Body::Diff(of(&unstaged, &text).unwrap_or_else(none)),
            Section::Untracked => match repo.pair_untracked(path.as_bytes()) {
                Ok(Some(pair)) => Body::Diff(
                    gitten_git::diff_pairs(std::slice::from_ref(&pair), differs, over)
                        .pop()
                        .unwrap_or_else(none),
                ),
                Ok(None) => Body::Failed("not readable".into()),
                Err(error) => Body::Failed(error),
            },
            Section::Conflicts => {
                let parts = repo
                    .conflict_file(path.as_bytes())
                    .map(|file| file.parts(AROUND))
                    .unwrap_or_default();
                if parts.is_empty() {
                    return Body::Diff(of(&unstaged, &text).unwrap_or_else(none));
                }
                let hunks = parts.iter().map(|p| p.hunk.clone()).collect();
                let path = text.to_string();
                Body::Conflict(FileDiff { path, hunks }, parts)
            }
        }
    });
    let mut left = limit;
    Ok(files
        .iter()
        .zip(bodies)
        .map(|((section, path), body)| {
            let lines = match &body {
                Body::Diff(d) => d.hunks.iter().map(|h| h.lines.len()).sum(),
                _ => 0,
            };
            // The first is always read, however long.
            let body = if lines > left && left < limit {
                Body::Later(lines)
            } else {
                left = left.saturating_sub(lines.max(1));
                body
            };
            Change {
                section: *section,
                path: path.clone(),
                body,
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GitOpener, Opener};
    use std::path::Path;
    use std::process::Command;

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

    #[test]
    fn each_side_of_each_file_is_its_own_change_and_the_rest_waits() {
        let dir = std::env::temp_dir().join(format!("gitten-uncommitted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("a.txt"), "one\n").unwrap();
        git(&dir, &["add", "."]);
        git(&dir, &["commit", "-qm", "one"]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\n").unwrap();
        git(&dir, &["add", "."]);
        std::fs::write(dir.join("a.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(dir.join("new.txt"), "x\ny\nz\n").unwrap();
        let files = [
            (Section::Staged, PathBytes::from("a.txt")),
            (Section::Unstaged, PathBytes::from("a.txt")),
            (Section::Untracked, PathBytes::from("new.txt")),
            (Section::Untracked, PathBytes::from("gone.txt")),
        ];
        let repo = GitOpener.open(&dir);
        let host = gitten_core::host::Host::new();
        let read = |limit| {
            read(&*repo, &host.differ, &Overrides::default(), &files, limit)
                .unwrap()
                .into_iter()
                .map(|c| match c.body {
                    Body::Diff(d) => d.hunks[0]
                        .lines
                        .iter()
                        .filter(|l| l.kind == gitten_core::LineKind::Added)
                        .map(|l| l.text.to_string())
                        .collect(),
                    Body::Later(n) => format!("later {n}"),
                    Body::Failed(why) => why,
                    Body::Conflict(..) => unreachable!(),
                })
                .collect::<Vec<String>>()
        };
        assert_eq!(read(LINES), ["two", "three", "xyz", "not readable"]);
        assert_eq!(read(3), ["two", "later 3", "later 3", "not readable"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
