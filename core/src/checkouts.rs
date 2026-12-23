//! A repository's checkouts as a list to pick from: which one it is, what
//! state its work is in, and when it was last touched.
//!
//! Pure: `gitten-app` reads the facts, this says what they come to, and a
//! client draws the answer. The order never depends on the state, so a row
//! stays where it was while an agent works in it.

use crate::branchmap::is_agent_branch;
use crate::operation::Operation;
use crate::worktrees::Worktree;

/// A checkout nobody has touched for this long is idle.
pub const IDLE_AFTER_DAYS: i64 = 2;

const DAY_SECS: i64 = 86_400;

/// What a working tree holds that no commit does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Uncommitted {
    /// Changed paths, each counted once however many lists it is on.
    pub files: usize,
    pub added: usize,
    pub removed: usize,
    /// Unix seconds of the newest change, or of when a linked worktree was
    /// made. `None` in a clean main checkout.
    pub touched: Option<i64>,
}

/// One checkout of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    /// Raw bytes, as git lists them.
    pub path: Vec<u8>,
    /// The branch it holds, or the short sha when detached.
    pub name: String,
    pub head: String,
    /// It holds the branch the others are measured against.
    pub trunk: bool,
    /// Commits it has that nobody else does: beyond trunk, or on trunk
    /// itself, beyond its upstream. `None` until read.
    pub ahead: Option<u32>,
    /// Commits trunk has that it does not. `None` until read, and on trunk.
    pub behind: Option<u32>,
    /// `None` until read.
    pub uncommitted: Option<Uncommitted>,
    pub operation: Option<Operation>,
    /// Unix seconds of the last thing that happened in it.
    pub when: Option<i64>,
}

/// The one thing to say about a checkout: the first of these that is true.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Stopped halfway through something.
    Stopped(Operation),
    /// Edited since its last commit.
    Edited(Uncommitted),
    /// Commits trunk does not have, and nothing uncommitted.
    Ahead(u32),
    /// Nothing trunk lacks.
    Calm,
}

impl Checkout {
    /// What a worktree listing alone says about one.
    pub fn listed(worktree: &Worktree, trunk: Option<&str>) -> Checkout {
        let name = match &worktree.branch {
            Some(branch) => String::from_utf8_lossy(branch).into_owned(),
            None => crate::short_sha(&worktree.head).to_string(),
        };
        Checkout {
            path: worktree.path.clone(),
            trunk: worktree.branch.is_some() && trunk == Some(name.as_str()),
            name,
            head: worktree.head.clone(),
            ahead: None,
            behind: None,
            uncommitted: None,
            operation: None,
            when: None,
        }
    }

    pub fn agent(&self) -> bool {
        !self.trunk && is_agent_branch(&self.name)
    }

    pub fn state(&self) -> State {
        if let Some(operation) = self.operation {
            return State::Stopped(operation);
        }
        match (self.uncommitted, self.ahead) {
            (Some(u), _) if u.files > 0 => State::Edited(u),
            (_, Some(n)) if n > 0 && !self.trunk => State::Ahead(n),
            _ => State::Calm,
        }
    }

    /// Nothing has happened in it for [`IDLE_AFTER_DAYS`]. Never trunk, never
    /// one stopped halfway, and never one whose age is not known yet.
    pub fn idle(&self, now: i64) -> bool {
        !self.trunk
            && self.operation.is_none()
            && self
                .when
                .is_some_and(|when| now - when >= IDLE_AFTER_DAYS * DAY_SECS)
    }

    /// On no branch, so its commits have nothing else to be found by.
    pub fn detached(&self) -> bool {
        self.operation.is_none() && self.name == crate::short_sha(&self.head)
    }

    /// Changed files in it that no commit holds, as last read.
    pub fn uncommitted_files(&self) -> usize {
        self.uncommitted.map_or(0, |u| u.files)
    }

    /// Why it cannot be removed from the repository whose main checkout is
    /// `main`, by a client standing in `here`. `None` when it can.
    pub fn kept(&self, main: &[u8], here: &[u8]) -> Option<&'static str> {
        if self.path == main {
            Some("Main checkout")
        } else if self.path == here {
            Some("Open")
        } else if self.operation.is_some() {
            Some("Unfinished operation")
        } else {
            None
        }
    }

    /// The name's quiet part and its own: `t3/` and `review-topics`.
    pub fn name_parts(&self) -> (&str, &str) {
        match self.name.rfind('/') {
            Some(at) if at + 1 < self.name.len() => self.name.split_at(at + 1),
            _ => ("", &self.name),
        }
    }
}

/// Which checkouts of a list to show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    /// Holding something no commit does.
    Uncommitted,
    /// Holding commits trunk does not.
    Ahead,
    /// Holding neither, so removing one loses nothing.
    Clean,
}

impl Filter {
    pub const ALL: [Filter; 4] = [
        Filter::All,
        Filter::Uncommitted,
        Filter::Ahead,
        Filter::Clean,
    ];

    pub fn takes(self, c: &Checkout) -> bool {
        let ahead = !c.trunk && c.ahead.is_some_and(|n| n > 0);
        match self {
            Filter::All => true,
            Filter::Uncommitted => c.uncommitted_files() > 0,
            Filter::Ahead => ahead,
            // Nothing is clean before it has been read.
            Filter::Clean => {
                c.uncommitted.is_some_and(|u| u.files == 0)
                    && (c.trunk || c.ahead == Some(0))
                    && c.operation.is_none()
            }
        }
    }
}

/// The checkouts a listing names, trunk's first and the rest by name. A
/// checkout known already keeps what was read about it until it is read
/// again; one whose directory is gone is left out.
pub fn list(worktrees: &[Worktree], trunk: Option<&str>, known: &[Checkout]) -> Vec<Checkout> {
    let mut out: Vec<Checkout> = worktrees
        .iter()
        .filter(|w| !w.bare && w.prunable.is_none())
        .map(|w| {
            let listed = Checkout::listed(w, trunk);
            match known.iter().find(|k| k.path == w.path) {
                Some(k) => Checkout {
                    ahead: k.ahead,
                    behind: k.behind,
                    uncommitted: k.uncommitted,
                    operation: k.operation,
                    when: k.when,
                    ..listed
                },
                None => listed,
            }
        })
        .collect();
    arrange(&mut out);
    out
}

/// Trunk's first and the rest by name, which nothing done in them changes.
pub fn arrange(rows: &mut [Checkout]) {
    rows.sort_by(|a, b| {
        (!a.trunk, a.name.to_lowercase(), &a.path).cmp(&(!b.trunk, b.name.to_lowercase(), &b.path))
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::operation::Kind;

    fn worktree(path: &str, branch: Option<&str>) -> Worktree {
        Worktree {
            path: path.into(),
            head: "0123456789abcdef".into(),
            branch: branch.map(|b| b.as_bytes().to_vec()),
            bare: false,
            lock: None,
            prunable: None,
        }
    }

    fn checkout(branch: &str) -> Checkout {
        Checkout::listed(&worktree("/w", Some(branch)), Some("main"))
    }

    #[test]
    fn trunk_is_first_and_the_rest_are_by_name() {
        let mut gone = worktree("/gone", Some("gone"));
        gone.prunable = Some("gitdir file points to non-existent location".into());
        let mut bare = worktree("/bare", None);
        bare.bare = true;
        let rows = list(
            &[
                bare,
                worktree("/b", Some("t3/zeta")),
                gone,
                worktree("/d", None),
                worktree("/a", Some("main")),
                worktree("/c", Some("Alpha")),
            ],
            Some("main"),
            &[],
        );
        let names: Vec<_> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["main", "0123456", "Alpha", "t3/zeta"]);
        assert!(rows[0].trunk && !rows[1].trunk);
    }

    #[test]
    fn a_new_listing_keeps_what_was_read_and_takes_the_new_branch() {
        let mut known = checkout("fix");
        known.ahead = Some(3);
        known.when = Some(9);
        let rows = list(&[worktree("/w", Some("other"))], Some("main"), &[known]);
        assert_eq!(rows[0].name, "other");
        assert_eq!((rows[0].ahead, rows[0].when), (Some(3), Some(9)));
    }

    #[test]
    fn the_first_true_thing_is_what_is_said() {
        let mut c = checkout("fix");
        assert_eq!(c.state(), State::Calm);
        c.ahead = Some(2);
        assert_eq!(c.state(), State::Ahead(2));
        c.uncommitted = Some(Uncommitted::default());
        assert_eq!(c.state(), State::Ahead(2), "a clean tree is not an edit");
        let edits = Uncommitted {
            files: 1,
            added: 4,
            ..Default::default()
        };
        c.uncommitted = Some(edits);
        assert_eq!(c.state(), State::Edited(edits));
        let stopped = Operation {
            kind: Kind::Rebase,
            conflicts: 1,
            steps: None,
        };
        c.operation = Some(stopped);
        assert_eq!(c.state(), State::Stopped(stopped));
        // Trunk's unpushed commits are a count beside it, not its state.
        let mut trunk = checkout("main");
        trunk.ahead = Some(13);
        assert_eq!(trunk.state(), State::Calm);
    }

    #[test]
    fn idle_is_two_days_of_nothing() {
        let now = 1_000_000_000;
        let mut c = checkout("fix");
        assert!(!c.idle(now), "unknown is not idle");
        c.when = Some(now - 2 * DAY_SECS + 1);
        assert!(!c.idle(now));
        c.when = Some(now - 2 * DAY_SECS);
        assert!(c.idle(now));
        c.operation = Some(Operation {
            kind: Kind::Merge,
            conflicts: 0,
            steps: None,
        });
        assert!(!c.idle(now), "a stopped merge still wants somebody");
        let mut trunk = checkout("main");
        trunk.when = Some(0);
        assert!(!trunk.idle(now));
    }

    #[test]
    fn a_name_splits_at_its_last_slash() {
        assert_eq!(checkout("t3/fix").name_parts(), ("t3/", "fix"));
        assert_eq!(checkout("a/b/c").name_parts(), ("a/b/", "c"));
        assert_eq!(checkout("fix").name_parts(), ("", "fix"));
    }

    #[test]
    fn a_filter_calls_nothing_clean_before_it_is_read() {
        let takes = |c: &Checkout| Filter::ALL.map(|f| f.takes(c));
        let mut c = checkout("fix");
        assert_eq!(takes(&c), [true, false, false, false]);
        c.uncommitted = Some(Uncommitted::default());
        assert_eq!(takes(&c), [true, false, false, false], "ahead is not known");
        c.ahead = Some(0);
        assert_eq!(takes(&c), [true, false, false, true]);
        c.ahead = Some(2);
        assert_eq!(takes(&c), [true, false, true, false]);
        c.uncommitted = Some(Uncommitted {
            files: 1,
            ..Uncommitted::default()
        });
        assert_eq!(takes(&c), [true, true, true, false]);
    }

    #[test]
    fn the_main_checkout_and_the_open_one_are_kept() {
        let mut c = checkout("fix");
        assert_eq!(c.kept(b"/main", b"/other"), None);
        assert!(c.kept(b"/w", b"/other").is_some());
        assert!(c.kept(b"/main", b"/w").is_some());
        assert!(!c.detached());
        c.name = crate::short_sha(&c.head).to_string();
        assert!(c.detached());
    }
}
