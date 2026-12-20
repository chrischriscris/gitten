//! What a push or a pull of the current branch would do, decided before it
//! runs.
//!
//! The verbs send exactly what these plans say — the same remote, the same
//! branch, the same argv — so a preview drawn from a plan and the push that
//! follows it cannot disagree.

use crate::refs::{Remote, Upstream};

/// What `repo.pull` runs: a fast-forward or nothing. Moving a branch
/// sideways without being asked is what a client must never do quietly, so
/// a diverged branch is git's refusal, said verbatim, tree intact.
pub const PULL_ARGS: [&str; 2] = ["pull", "--ff-only"];

/// Why a branch with no upstream has nowhere to push.
pub const NO_REMOTE: &str = "this branch has no upstream and no single remote stands out; \
                             push it from the branches panel to set one";

/// Where a branch with no upstream pushes: `origin` when there is one, else
/// the only remote. `None` when neither stands out.
pub fn default_remote(remotes: &[Remote]) -> Option<&Remote> {
    remotes
        .iter()
        .find(|r| r.name.as_bytes() == b"origin")
        .or(match remotes {
            [only] => Some(only),
            _ => None,
        })
}

/// What a push would do to the remote's copy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushKind {
    /// The upstream already has every commit.
    Nothing,
    /// No upstream yet: the push creates the branch and starts tracking it.
    New,
    /// The upstream is an ancestor: it moves forward.
    FastForward,
    /// The upstream has commits this branch lacks: git will refuse until a
    /// pull brings them in.
    Diverged,
    /// The upstream's ref is gone, so there is nothing to compare against.
    Unknown,
    /// The upstream has another name: a push names one branch and git sends
    /// it to the same name, so it lands beside the upstream, not on it, and
    /// the upstream's counts say nothing about it.
    Elsewhere,
}

/// A push of the current branch, before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PushPlan {
    pub remote: String,
    /// The local branch, which is also the name it lands under: a push names
    /// one branch and git sends it to the same name.
    pub branch: String,
    pub kind: PushKind,
    /// Commits the push sends; `None` when it cannot be counted.
    pub ahead: Option<u32>,
    /// The upstream, `origin/main`, when it has one.
    pub upstream: Option<String>,
}

impl PushPlan {
    /// The command, as a person would type it.
    pub fn command(&self) -> String {
        match self.kind {
            PushKind::New => format!("git push --set-upstream {} {}", self.remote, self.branch),
            _ => format!("git push {} {}", self.remote, self.branch),
        }
    }

    /// Where it lands: `origin/feature`.
    pub fn target(&self) -> String {
        format!("{}/{}", self.remote, self.branch)
    }
}

/// The push of `branch`: to its upstream's remote, or to
/// [`default_remote`] when it has none. `Err` says why there is nowhere to
/// push.
pub fn push_plan(
    branch: &str,
    upstream: Option<&Upstream>,
    remotes: &[Remote],
) -> Result<PushPlan, &'static str> {
    let (remote, kind, ahead) = match upstream {
        Some(u) if u.branch.as_bytes() != branch.as_bytes() => (
            u.remote.to_string_lossy().into_owned(),
            PushKind::Elsewhere,
            None,
        ),
        Some(u) => {
            let kind = match (u.ahead, u.behind) {
                (None, _) | (_, None) => PushKind::Unknown,
                (_, Some(b)) if b > 0 => PushKind::Diverged,
                (Some(0), _) => PushKind::Nothing,
                _ => PushKind::FastForward,
            };
            (u.remote.to_string_lossy().into_owned(), kind, u.ahead)
        }
        None => {
            let remote = default_remote(remotes).ok_or(NO_REMOTE)?;
            (
                remote.name.to_string_lossy().into_owned(),
                PushKind::New,
                None,
            )
        }
    };
    Ok(PushPlan {
        remote,
        branch: branch.to_string(),
        kind,
        ahead,
        upstream: upstream.map(|u| {
            format!(
                "{}/{}",
                u.remote.to_string_lossy(),
                u.branch.to_string_lossy()
            )
        }),
    })
}

/// What a pull would do to this branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullKind {
    /// No upstream to pull from.
    NoUpstream,
    /// The branch already has every upstream commit.
    Nothing,
    /// The branch is an ancestor of its upstream: it moves forward.
    FastForward,
    /// Both sides have commits: `--ff-only` refuses.
    Diverged,
    /// The upstream's ref is gone.
    Unknown,
}

/// A pull of the current branch, before it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullPlan {
    pub kind: PullKind,
    /// `origin/main`; empty with no upstream.
    pub source: String,
    /// Commits it brings in; `None` when it cannot be counted.
    pub behind: Option<u32>,
}

impl PullPlan {
    /// The command, as a person would type it.
    pub fn command(&self) -> String {
        format!("git {}", PULL_ARGS.join(" "))
    }
}

pub fn pull_plan(upstream: Option<&Upstream>) -> PullPlan {
    let Some(u) = upstream else {
        return PullPlan {
            kind: PullKind::NoUpstream,
            source: String::new(),
            behind: None,
        };
    };
    let kind = match (u.ahead, u.behind) {
        (None, _) | (_, None) => PullKind::Unknown,
        (_, Some(0)) => PullKind::Nothing,
        (Some(a), _) if a > 0 => PullKind::Diverged,
        _ => PullKind::FastForward,
    };
    PullPlan {
        kind,
        source: format!(
            "{}/{}",
            u.remote.to_string_lossy(),
            u.branch.to_string_lossy()
        ),
        behind: u.behind,
    }
}

/// How many of the paths a pull changes are also uncommitted here. git
/// refuses a pull, a fast-forward included, that would overwrite one, conflict
/// or not.
pub fn blocked<'a>(
    touched: &[String],
    uncommitted: impl IntoIterator<Item = &'a str> + Clone,
) -> usize {
    touched
        .iter()
        .filter(|path| uncommitted.clone().into_iter().any(|u| u == path.as_str()))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refs::RefName;

    fn remote(name: &str) -> Remote {
        Remote {
            name: RefName::from(name),
            urls: Vec::new(),
        }
    }

    fn upstream(ahead: Option<u32>, behind: Option<u32>) -> Upstream {
        tracking("trunk", ahead, behind)
    }

    fn tracking(branch: &str, ahead: Option<u32>, behind: Option<u32>) -> Upstream {
        Upstream {
            remote: RefName::from("up"),
            branch: RefName::from(branch),
            ahead,
            behind,
        }
    }

    #[test]
    fn a_new_branch_goes_to_origin_or_the_only_remote() {
        let both = [remote("fork"), remote("origin")];
        assert_eq!(
            default_remote(&both).map(|r| r.name.to_string_lossy()),
            Some("origin".into())
        );
        let one = [remote("fork")];
        assert_eq!(
            default_remote(&one).map(|r| r.name.to_string_lossy()),
            Some("fork".into())
        );
        assert!(default_remote(&[remote("a"), remote("b")]).is_none());

        let plan = push_plan("feature", None, &one).unwrap();
        assert_eq!(plan.kind, PushKind::New);
        assert_eq!(plan.command(), "git push --set-upstream fork feature");
        assert_eq!(push_plan("feature", None, &[]), Err(NO_REMOTE));
    }

    #[test]
    fn a_push_lands_under_the_local_name_on_the_upstreams_remote() {
        let kind = |ahead, behind| {
            push_plan("f", Some(&tracking("f", ahead, behind)), &[])
                .unwrap()
                .kind
        };
        let plan = push_plan("feature", Some(&tracking("feature", Some(2), Some(0))), &[]).unwrap();
        assert_eq!(plan.kind, PushKind::FastForward);
        assert_eq!(plan.target(), "up/feature");
        assert_eq!(plan.command(), "git push up feature");
        assert_eq!(kind(Some(0), Some(0)), PushKind::Nothing);
        assert_eq!(kind(Some(1), Some(3)), PushKind::Diverged);
        assert_eq!(kind(None, None), PushKind::Unknown);
    }

    #[test]
    fn a_push_beside_a_differently_named_upstream_counts_nothing() {
        let plan = push_plan("feature", Some(&upstream(Some(2), Some(1))), &[]).unwrap();
        assert_eq!(plan.kind, PushKind::Elsewhere);
        assert_eq!(plan.ahead, None);
        assert_eq!(plan.target(), "up/feature");
        assert_eq!(plan.upstream.as_deref(), Some("up/trunk"));
    }

    #[test]
    fn a_pull_is_a_fast_forward_or_a_refusal() {
        assert_eq!(pull_plan(None).kind, PullKind::NoUpstream);
        let ff = pull_plan(Some(&upstream(Some(0), Some(4))));
        assert_eq!(
            (ff.kind, ff.source.as_str()),
            (PullKind::FastForward, "up/trunk")
        );
        assert_eq!(ff.command(), "git pull --ff-only");
        assert_eq!(
            pull_plan(Some(&upstream(Some(2), Some(4)))).kind,
            PullKind::Diverged
        );
        assert_eq!(
            pull_plan(Some(&upstream(Some(2), Some(0)))).kind,
            PullKind::Nothing
        );
    }

    #[test]
    fn only_an_uncommitted_path_the_pull_changes_blocks_it() {
        let touched = vec!["a.rs".to_string(), "b.rs".to_string()];
        assert_eq!(blocked(&touched, ["b.rs", "c.rs"]), 1);
        assert_eq!(blocked(&touched, []), 0);
    }
}
