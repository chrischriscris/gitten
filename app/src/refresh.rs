//! The refresh wave, shared: what a stale pane reloads and what comes back.
//!
//! A client still decides *where* the read runs — the window on GPUI's
//! background executor, the terminal inline — and how a loaded answer reaches
//! its own drawing. What it no longer decides per pane kind is the wave
//! itself: which loader a stale pane calls, with which arguments, what bounds
//! a read, what label the answer spells and what prepared data the pane
//! applies. Those lived twice — once in the old window's shell, once in
//! `tui/src/main.rs` — and are one policy here.
//!
//! [`Reload`] names the read a pane owes; [`load`] runs it through the shared
//! loaders in [`crate::acquire`] and returns [`Reloaded`], which is `Send` so
//! the window can run the load on a worker and hand the answer back. A client
//! applies [`Reloaded`] to its pane and records the generation through
//! [`stale`], the guard both clients use before a load and before an install.
//!
//! Extensions and custom panes keep their own refresh path: they do not speak
//! [`Reload`] and are not routed through here.

use crate::acquire::{self, Data};
use crate::cli::{Source, View};
use crate::jobs::Generation;
use crate::panes::{branches, commits, files};
use gitten_core::conflict::ConflictFile;
use gitten_core::differ::Overrides;
use gitten_core::host::Host;
use gitten_core::list;
use gitten_core::refs::{
    Branch, HeadState, RefName, ReflogEntry, Remote, RemoteBranch, Stash, Tag,
};
use gitten_core::source::DiffSource;
use gitten_core::status::PathBytes;
use gitten_core::worktrees::Worktree;
use gitten_core::FileDiff;
use gitten_git::{Repo, UnmergedStage};
use std::path::PathBuf;

/// How many reflog entries a refresh reads: enough history to browse and
/// recover from, bounded so a years-old repository does not flatten ten
/// thousand rows on every refresh. Both clients picked 500.
pub const REFLOG_ENTRIES: usize = 500;

/// Whether a pane acquired at `pane` still owes the wave that reached
/// `target`.
///
/// The one comparison both clients make — the terminal before it runs the
/// wave inline, the window both before it schedules a load and again when
/// the answer comes home, because a pane may have been refreshed by a newer
/// wave while the load was in flight.
pub fn stale(pane: Generation, target: Generation) -> bool {
    pane < target
}

/// One pane's read in a refresh wave.
///
/// One variant per built-in pane kind both clients refresh. What each variant
/// carries is only what the read cannot derive from the repository itself:
/// the source a commits or diff pane was acquired from, the branch a
/// drilldown re-reads, the path a conflict is about, and the checkout root
/// the worktree row guard compares resolved paths against.
#[derive(Debug, Clone)]
pub enum Reload {
    /// A commit list. `source` is the command-line source the pane was opened
    /// from (whose argument is the commit limit) and `log_of` is the ref a
    /// branch drilldown is the history of; `None` is HEAD's own list.
    Commits {
        source: Source,
        log_of: Option<RefName>,
    },
    /// A diff by the explicit source the terminal carries — a working-tree
    /// side, a commit, a stash, a revspec or a conflict.
    Diff { source: DiffSource },
    /// A diff the window still holds as a command-line patch source. A patch
    /// launch carries no repository, but a project switch can leave one
    /// standing over a newly opened repository; the window re-reads it through
    /// the command-line acquisition rather than inventing a [`DiffSource`] for
    /// it.
    PatchDiff { file: Option<PathBuf> },
    /// One conflicted path's markers and stages.
    Conflict { path: PathBytes },
    /// The working tree. `hunk_counts` asks for the staged paths' `n/m`
    /// counts too — one or two more diffs, so only a client that draws them
    /// asks.
    Files { hunk_counts: bool },
    /// Both branch listings, HEAD and the worktree-held branches.
    Branches,
    /// The stash stack.
    Stashes,
    /// The configured remotes.
    Remotes,
    /// The tag namespace.
    Tags,
    /// Every checkout of the repository, with the root the row guard resolves
    /// against.
    Worktrees { root: PathBuf },
    /// Where HEAD has been, bounded by [`REFLOG_ENTRIES`].
    Reflog,
}

/// What one [`load`] produced: the pane's prepared data and the label the
/// pane's strip should carry.
///
/// Every variant is `Send` so the window can prepare it off the main thread.
/// `label` is `None` only for a branch drilldown, which re-reads a list and
/// deliberately leaves the label its branch was opened under alone.
pub enum Reloaded {
    Commits {
        prepared: commits::Prepared,
        label: Option<String>,
    },
    Diff {
        label: String,
        files: Vec<FileDiff>,
    },
    Conflict {
        label: String,
        file: ConflictFile,
        stages: Vec<UnmergedStage>,
    },
    Files {
        label: String,
        prepared: files::Prepared,
    },
    Branches {
        label: String,
        prepared: branches::Prepared,
        /// Who HEAD is, kept raw beside the rows because the window's title
        /// strip reads its own `HeadInfo` from it.
        head: Option<HeadState>,
        /// The local listings the rows were flattened from, for the same
        /// reason: the window's `HeadInfo` reads upstream details the shared
        /// row model does not keep.
        local: Vec<Branch>,
        /// The remote-tracking branches and the remotes' URLs, beside the
        /// locals for the same reason: a client that opens branches by
        /// name (the desks picker) needs all three listings, and they
        /// are one read.
        remote_branches: Vec<RemoteBranch>,
        remotes: Vec<Remote>,
        /// A decorating read's failure, for the notice band or status line.
        warning: Option<String>,
        /// Which branch is trunk, per [`gitten_core::refs::trunk`].
        trunk: Option<String>,
    },
    Stashes {
        label: String,
        stashes: Vec<Stash>,
    },
    Remotes {
        label: String,
        remotes: Vec<Remote>,
    },
    Tags {
        label: String,
        tags: Vec<Tag>,
    },
    Worktrees {
        label: String,
        worktrees: Vec<Worktree>,
        /// The canonicalized root bytes the listing's rows compare `here`
        /// against.
        here: Vec<u8>,
    },
    Reflog {
        label: String,
        entries: Vec<ReflogEntry>,
    },
}

impl Reloaded {
    /// The label this load spells, when it names one — `None` for a branch
    /// drilldown, which keeps the label it was opened under.
    pub fn label(&self) -> Option<&str> {
        match self {
            Reloaded::Commits { label, .. } => label.as_deref(),
            Reloaded::Diff { label, .. }
            | Reloaded::Conflict { label, .. }
            | Reloaded::Files { label, .. }
            | Reloaded::Branches { label, .. }
            | Reloaded::Stashes { label, .. }
            | Reloaded::Remotes { label, .. }
            | Reloaded::Tags { label, .. }
            | Reloaded::Worktrees { label, .. }
            | Reloaded::Reflog { label, .. } => Some(label.as_str()),
        }
    }
}

/// Runs one pane's reload through the shared loaders.
///
/// The host supplies the differ registry and the syntax configuration; the
/// overrides are the diff controls' current settings, which the window
/// carries per window and the terminal leaves at their defaults. This is the
/// one place a refresh decides how a label is spelled, what limit a read is
/// bounded by, and whether a pane's decorative reads degrade into a warning.
pub fn load(
    reload: &Reload,
    repo: &dyn Repo,
    host: &Host,
    overrides: &Overrides,
) -> Result<Reloaded, String> {
    match reload {
        Reload::Commits { source, log_of } => {
            let limit = match source {
                Source::Repo { arg, .. } => arg.parse().unwrap_or(5000),
                _ => 5000,
            };
            if let Some(name) = log_of {
                let commits = repo.log_at(name.as_bytes(), limit)?;
                return Ok(Reloaded::Commits {
                    prepared: commits::prepare(commits),
                    label: None,
                });
            }
            let loaded = acquire::reacquire(
                View::Commits,
                source,
                host,
                Some(repo),
                &Overrides::default(),
            )?;
            let Data::Commits(commits) = loaded.data else {
                return Err("re-acquisition returned the wrong view".into());
            };
            Ok(Reloaded::Commits {
                prepared: commits::prepare(commits),
                label: Some(loaded.label),
            })
        }
        Reload::Diff { source } => {
            let loaded = acquire::diff_source(source, &host.differ, overrides, repo, true)?;
            let Data::Diff(files) = loaded.data else {
                return Err("re-acquisition returned the wrong view".into());
            };
            // A revspec is the one source both clients share through this
            // variant, and the window's label — the repository beside the
            // revspec — is the one the wave spells. The other sources are
            // terminal-side cases the window does not refresh, and keep the
            // wording the source itself answers with.
            let label = match source {
                DiffSource::Revspec { arg } => {
                    format!("{} {arg}", repo.describe()).trim().to_string()
                }
                other => other.label(),
            };
            Ok(Reloaded::Diff { label, files })
        }
        Reload::PatchDiff { file } => {
            let loaded = acquire::reacquire(
                View::Diff,
                &Source::Patch { file: file.clone() },
                host,
                Some(repo),
                overrides,
            )?;
            let Data::Diff(files) = loaded.data else {
                return Err("re-acquisition returned the wrong view".into());
            };
            Ok(Reloaded::Diff {
                label: loaded.label,
                files,
            })
        }
        Reload::Conflict { path } => {
            let loaded = acquire::conflict(repo, path)?;
            Ok(Reloaded::Conflict {
                label: loaded.label,
                file: loaded.file,
                stages: loaded.stages,
            })
        }
        Reload::Files { hunk_counts } => {
            let loaded = acquire::files(repo)?;
            let counts = if *hunk_counts {
                acquire::side_hunk_counts(repo, &host.differ, overrides, &loaded.status)
            } else {
                Default::default()
            };
            let prepared = files::prepare(&loaded.status, &loaded.label, counts);
            Ok(Reloaded::Files {
                label: prepared.label.clone(),
                prepared,
            })
        }
        Reload::Branches => {
            let loaded = acquire::branches(repo)?;
            let prepared = branches::prepare(
                &loaded.local,
                &loaded.remotes,
                loaded.head.as_ref(),
                &loaded.worktree_branches,
                &loaded.label,
            );
            Ok(Reloaded::Branches {
                label: prepared.label.clone(),
                prepared,
                head: loaded.head,
                local: loaded.local,
                remote_branches: loaded.remotes,
                remotes: loaded.urls,
                warning: loaded.warning,
                trunk: loaded.trunk,
            })
        }
        Reload::Stashes => {
            let loaded = acquire::stashes(repo)?;
            Ok(Reloaded::Stashes {
                label: list::label(&loaded.label, [format!("{} parked", loaded.stashes.len())]),
                stashes: loaded.stashes,
            })
        }
        Reload::Remotes => {
            let loaded = acquire::remotes(repo)?;
            Ok(Reloaded::Remotes {
                label: list::label(
                    &loaded.label,
                    [list::counted(loaded.remotes.len(), "remote", "remotes")],
                ),
                remotes: loaded.remotes,
            })
        }
        Reload::Tags => {
            let loaded = acquire::tags(repo)?;
            Ok(Reloaded::Tags {
                label: list::label(
                    &loaded.label,
                    [list::counted(loaded.tags.len(), "tag", "tags")],
                ),
                tags: loaded.tags,
            })
        }
        Reload::Worktrees { root } => {
            let here = std::fs::canonicalize(root).unwrap_or_else(|_| root.clone());
            let here = here.as_os_str().as_encoded_bytes().to_vec();
            let loaded = acquire::worktrees(repo)?;
            Ok(Reloaded::Worktrees {
                label: list::label(
                    &loaded.label,
                    [list::counted(
                        loaded.worktrees.len(),
                        "worktree",
                        "worktrees",
                    )],
                ),
                worktrees: loaded.worktrees,
                here,
            })
        }
        Reload::Reflog => {
            let loaded = acquire::reflog(repo, REFLOG_ENTRIES)?;
            Ok(Reloaded::Reflog {
                label: list::label(
                    &loaded.label,
                    [list::counted(loaded.entries.len(), "entry", "entries")],
                ),
                entries: loaded.entries,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::refs::RemoteBranch;
    use gitten_core::status::{Change, Kind, PathBytes as PBytes, StagedEntry, Status, Submodule};
    use gitten_core::worktrees::Worktree as WorktreeEntry;
    use gitten_core::Commit;
    use gitten_git::{Pair, UnmergedStage};
    use std::sync::Mutex;

    fn commit(sha: &str) -> Commit {
        Commit {
            sha: sha.into(),
            short: sha.into(),
            parents: Box::from(&[][..]),
            author: "fake".into(),
            timestamp: 0,
            subject: format!("commit {sha}"),
        }
    }

    fn branch(name: &str, head: bool) -> Branch {
        Branch {
            name: RefName::from(name),
            commit: "a".repeat(40),
            upstream: None,
            head,
        }
    }

    fn one_hunk_pair(path: &str, tag: &str) -> Pair {
        Pair {
            path: path.into(),
            old_path: None,
            status: 'M',
            old: vec!["old".into()],
            new: vec!["new".into()],
            old_oid: Some(format!("old-{tag}")),
            new_oid: Some(format!("new-{tag}")),
            old_final_newline: true,
            new_final_newline: true,
            binary: false,
        }
    }

    /// A repository scripted for every reload arm: each read records how it
    /// was called and answers from a field, so the shared policy is what the
    /// assertions observe.
    struct Fake {
        log_limits: Mutex<Vec<usize>>,
        log_at_calls: Mutex<Vec<(Vec<u8>, usize)>>,
        log_at_commits: Vec<Commit>,
        status: Status,
        branches: Vec<Branch>,
        remote_branches: Vec<RemoteBranch>,
        head: Option<HeadState>,
        taken: Vec<String>,
        stashes: Vec<Stash>,
        remotes: Vec<Remote>,
        tags: Vec<Tag>,
        worktrees: Vec<WorktreeEntry>,
        entries: Vec<ReflogEntry>,
        reflog_limits: Mutex<Vec<usize>>,
        stages: Vec<UnmergedStage>,
        conflict_file: ConflictFile,
        staged_pairs: Vec<Pair>,
        pairs_arg: Mutex<Option<String>>,
    }

    impl Fake {
        fn new() -> Self {
            Self {
                log_limits: Mutex::new(Vec::new()),
                log_at_calls: Mutex::new(Vec::new()),
                log_at_commits: vec![commit("f0")],
                status: Status::default(),
                branches: Vec::new(),
                remote_branches: Vec::new(),
                head: None,
                taken: Vec::new(),
                stashes: Vec::new(),
                remotes: Vec::new(),
                tags: Vec::new(),
                worktrees: Vec::new(),
                entries: Vec::new(),
                reflog_limits: Mutex::new(Vec::new()),
                stages: Vec::new(),
                conflict_file: ConflictFile::parse(
                    PathBytes::from("conflict.txt"),
                    b"<<<<<<< ours\nours\n=======\ntheirs\n>>>>>>> theirs\n".to_vec(),
                ),
                staged_pairs: Vec::new(),
                pairs_arg: Mutex::new(None),
            }
        }
    }

    impl Repo for Fake {
        fn log(&self, limit: usize) -> gitten_git::Result<Vec<Commit>> {
            self.log_limits.lock().unwrap().push(limit);
            Ok((0..limit.min(2))
                .map(|i| commit(&format!("f{i}")))
                .collect())
        }

        fn pairs(&self, revspec: &str) -> gitten_git::Result<Vec<Pair>> {
            *self.pairs_arg.lock().unwrap() = Some(revspec.to_string());
            Ok(self.staged_pairs.clone())
        }

        fn pairs_staged(&self, path: Option<&[u8]>) -> gitten_git::Result<Vec<Pair>> {
            let path = path
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .unwrap_or_default();
            match path.as_str() {
                "" => Ok(vec![one_hunk_pair("a.rs", "a"), one_hunk_pair("b.rs", "b")]),
                "a.rs" => Ok(vec![one_hunk_pair("a.rs", "a")]),
                "b.rs" => Ok(vec![one_hunk_pair("b.rs", "b")]),
                _ => Err("staged side unreadable".into()),
            }
        }

        fn pairs_unstaged(&self, path: Option<&[u8]>) -> gitten_git::Result<Vec<Pair>> {
            let path = path
                .map(|p| String::from_utf8_lossy(p).into_owned())
                .unwrap_or_default();
            match path.as_str() {
                "" | "b.rs" => Ok(vec![one_hunk_pair("b.rs", "b2")]),
                _ => Err("unstaged side unreadable".into()),
            }
        }

        fn log_at(&self, revspec: &[u8], limit: usize) -> gitten_git::Result<Vec<Commit>> {
            self.log_at_calls
                .lock()
                .unwrap()
                .push((revspec.to_vec(), limit));
            Ok(self.log_at_commits.clone())
        }

        fn status(&self) -> gitten_git::Result<Status> {
            Ok(self.status.clone())
        }

        fn describe(&self) -> String {
            "fake (main)".into()
        }

        fn branches(&self) -> gitten_git::Result<Vec<Branch>> {
            Ok(self.branches.clone())
        }

        fn remote_branches(&self) -> gitten_git::Result<Vec<RemoteBranch>> {
            Ok(self.remote_branches.clone())
        }

        fn head(&self) -> gitten_git::Result<HeadState> {
            self.head
                .clone()
                .ok_or_else(|| "no HEAD in the fake".to_string())
        }

        fn worktree_branches(&self) -> Vec<String> {
            self.taken.clone()
        }

        fn stashes(&self) -> gitten_git::Result<Vec<Stash>> {
            Ok(self.stashes.clone())
        }

        fn remotes(&self) -> gitten_git::Result<Vec<Remote>> {
            Ok(self.remotes.clone())
        }

        fn tags(&self) -> gitten_git::Result<Vec<Tag>> {
            Ok(self.tags.clone())
        }

        fn worktrees(&self) -> gitten_git::Result<Vec<WorktreeEntry>> {
            Ok(self.worktrees.clone())
        }

        fn reflog(&self, limit: usize) -> gitten_git::Result<Vec<ReflogEntry>> {
            self.reflog_limits.lock().unwrap().push(limit);
            Ok(self.entries.clone())
        }

        fn unmerged(&self, _path: &[u8]) -> gitten_git::Result<Vec<UnmergedStage>> {
            Ok(self.stages.clone())
        }

        fn conflict_file(&self, _path: &[u8]) -> gitten_git::Result<ConflictFile> {
            Ok(self.conflict_file.clone())
        }
    }

    fn load_it(reload: &Reload, repo: &Fake) -> Reloaded {
        load(reload, repo, &Host::new(), &Overrides::default()).expect("the fake serves the read")
    }

    #[test]
    fn the_generation_guard_is_one_strict_less_than() {
        let old = Generation::default();
        let next = old.advance();
        assert!(stale(old, next));
        assert!(!stale(next, next));
        assert!(!stale(next, old));
    }

    #[test]
    fn commits_reload_uses_the_sources_limit_and_labels_with_the_describe() {
        let repo = Fake::new();
        let source = Source::Repo {
            path: PathBuf::from("/fake"),
            arg: "7".into(),
        };
        let loaded = load_it(
            &Reload::Commits {
                source,
                log_of: None,
            },
            &repo,
        );
        assert_eq!(loaded.label(), Some("fake (main)"));
        let Reloaded::Commits { prepared, .. } = loaded else {
            panic!("a commits reload loads commits");
        };
        assert_eq!(prepared.commits().len(), 2);
        assert_eq!(*repo.log_limits.lock().unwrap(), vec![7]);
    }

    #[test]
    fn a_branch_drilldown_reads_its_own_ref_and_keeps_the_old_label() {
        let repo = Fake {
            log_at_commits: vec![commit("feat0")],
            ..Fake::new()
        };
        let source = Source::Repo {
            path: PathBuf::from("/fake"),
            arg: "5000".into(),
        };
        let loaded = load_it(
            &Reload::Commits {
                source,
                log_of: Some(RefName::from("feat")),
            },
            &repo,
        );
        assert_eq!(loaded.label(), None, "the drilldown leaves the label alone");
        let Reloaded::Commits { prepared, .. } = loaded else {
            panic!("a commits reload loads commits");
        };
        assert_eq!(prepared.commits()[0].sha, "feat0");
        assert_eq!(
            *repo.log_at_calls.lock().unwrap(),
            vec![(b"feat".to_vec(), 5000)]
        );
    }

    #[test]
    fn diff_reload_spells_the_windows_revspec_label_and_the_sources_own_otherwise() {
        let repo = Fake {
            staged_pairs: vec![one_hunk_pair("f.txt", "x")],
            ..Fake::new()
        };
        let loaded = load_it(
            &Reload::Diff {
                source: DiffSource::Revspec {
                    arg: "HEAD~1..HEAD".into(),
                },
            },
            &repo,
        );
        assert_eq!(loaded.label(), Some("fake (main) HEAD~1..HEAD"));
        assert!(matches!(loaded, Reloaded::Diff { files, .. } if files.len() == 1));
        assert_eq!(
            repo.pairs_arg.lock().unwrap().as_deref(),
            Some("HEAD~1..HEAD")
        );

        let loaded = load_it(
            &Reload::Diff {
                source: DiffSource::Commit {
                    sha: "0123456789abcdef".into(),
                },
            },
            &repo,
        );
        assert_eq!(loaded.label(), Some("01234567"));
    }

    #[test]
    fn a_files_reload_prepares_the_shared_model_and_the_staged_counts() {
        let staged = |path: &str| StagedEntry {
            path: PBytes::from(path),
            change: Change::Modified,
            old_path: None,
            kind: Kind::File,
            submodule: Submodule::default(),
        };
        let unstaged = |path: &str| gitten_core::status::UnstagedEntry {
            path: PBytes::from(path),
            change: Change::Modified,
            kind: Kind::File,
            submodule: Submodule::default(),
        };
        let repo = Fake {
            status: Status {
                staged: vec![staged("a.rs"), staged("b.rs")],
                unstaged: vec![unstaged("b.rs")],
                ..Status::default()
            },
            ..Fake::new()
        };
        let loaded = load_it(&Reload::Files { hunk_counts: true }, &repo);
        assert_eq!(loaded.label(), Some("fake (main) · 2 changed"));
        let Reloaded::Files { prepared, .. } = loaded else {
            panic!("a files reload prepares files");
        };
        assert_eq!(prepared.changed, 2);
        assert_eq!(prepared.counts.get(b"a.rs".as_slice()), Some(&(1, 1)));
        assert_eq!(prepared.counts.get(b"b.rs".as_slice()), Some(&(1, 2)));
    }

    #[test]
    fn a_branches_reload_carries_the_warning_and_the_head_beside_the_rows() {
        let repo = Fake {
            branches: vec![branch("main", true)],
            remote_branches: vec![RemoteBranch {
                remote: RefName::from("origin"),
                branch: RefName::from("main"),
                commit: "b".repeat(40),
            }],
            head: None,
            ..Fake::new()
        };
        let loaded = load_it(&Reload::Branches, &repo);
        assert_eq!(loaded.label(), Some("fake (main) · 1 local · 1 remote"));
        let Reloaded::Branches {
            prepared,
            head,
            local,
            warning,
            ..
        } = loaded
        else {
            panic!("a branches reload prepares branches");
        };
        assert!(head.is_none());
        assert_eq!(local.len(), 1);
        assert_eq!(
            warning.as_deref(),
            Some("branch reads failed: no HEAD in the fake")
        );
        assert!(!prepared.rows.is_empty());
    }

    #[test]
    fn the_simple_list_loads_spell_the_same_labels_both_clients_did() {
        let repo = Fake {
            remotes: vec![Remote {
                name: PathBytes::from("origin"),
                urls: vec!["git@x:y".into()],
            }],
            tags: vec![Tag {
                name: PathBytes::from("v1"),
                commit: "c".repeat(40),
                annotated: false,
                subject: None,
            }],
            worktrees: vec![WorktreeEntry {
                path: b"/repo".to_vec(),
                head: "d".repeat(40),
                branch: Some(b"main".to_vec()),
                bare: false,
                lock: None,
                prunable: None,
            }],
            entries: vec![ReflogEntry {
                commit: "e".repeat(40),
                selector: "HEAD@{0}".into(),
                message: "commit: x".into(),
                time: None,
            }],
            ..Fake::new()
        };
        assert_eq!(
            load_it(&Reload::Stashes, &repo).label(),
            Some("fake (main) · 0 parked")
        );
        assert_eq!(
            load_it(&Reload::Remotes, &repo).label(),
            Some("fake (main) · 1 remote")
        );
        assert_eq!(
            load_it(&Reload::Tags, &repo).label(),
            Some("fake (main) · 1 tag")
        );
        let loaded = load_it(
            &Reload::Worktrees {
                root: PathBuf::from("/repo"),
            },
            &repo,
        );
        assert_eq!(
            load_it(&Reload::Reflog, &repo).label(),
            Some("fake (main) · 1 entry")
        );
        let Reloaded::Worktrees { label, here, .. } = loaded else {
            panic!("a worktrees reload loads worktrees");
        };
        assert_eq!(label, "fake (main) · 1 worktree");
        assert_eq!(here, b"/repo");
        assert_eq!(*repo.reflog_limits.lock().unwrap(), vec![REFLOG_ENTRIES]);
    }

    #[test]
    fn a_conflict_reload_uses_the_conflict_label_and_both_reads() {
        let repo = Fake {
            stages: vec![UnmergedStage {
                mode: "100644".into(),
                oid: "a".repeat(40),
                stage: 2,
            }],
            ..Fake::new()
        };
        let loaded = load_it(
            &Reload::Conflict {
                path: PathBytes::from("conflict.txt"),
            },
            &repo,
        );
        assert_eq!(loaded.label(), Some("conflict.txt · conflict"));
        match loaded {
            Reloaded::Conflict { file, stages, .. } => {
                assert_eq!(file.regions.len(), 1);
                assert_eq!(stages.len(), 1);
            }
            _ => panic!("a conflict reload loads a conflict"),
        }
    }
}
