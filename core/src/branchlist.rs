//! A repository's branches as a list to tidy: which hold something the trunk
//! does not, which only have uncommitted files left, and which can go.
//!
//! Pure, like [`crate::checkouts`] beside it: `gitten-app` reads the facts,
//! this says what they come to, and a client draws the answer. Whatever is
//! not known yet counts as something to lose.

use crate::checkouts::Checkout;
use crate::refs::{Base, RefName};

/// Branch prefixes the agents this crate knows of name their work with.
const AGENT_PREFIXES: &[&str] = &["agent/", "claude/", "codex/", "cursor/", "t3/"];

/// Whether an agent made the branch, by its name.
pub fn is_agent_branch(name: &str) -> bool {
    AGENT_PREFIXES.iter().any(|p| name.starts_with(p))
}

/// How many of a branch's commits are kept to be named.
pub const COMMITS_NAMED: usize = 30;

/// A local branch, from the one listing of them all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Branch {
    pub name: RefName,
    /// Full id of the commit it is on.
    pub tip: String,
    /// The remote and the branch there it is pushed to.
    pub upstream: Option<(RefName, RefName)>,
    /// Which of the long-lived branches it is nearest to, by its place among
    /// them; trunk is the first.
    pub base: Option<usize>,
    /// Commits it has that its base does not, and the other way round. `None`
    /// where there is no trunk, or git is too old to count them.
    pub ahead: Option<u32>,
    pub behind: Option<u32>,
    /// Unix seconds of its last commit.
    pub when: Option<i64>,
}

/// What a tip holds that its base does not have in any form. Commits whose
/// change the base has under another id are not in it, and nothing is where
/// merging the tip would change nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Own {
    pub count: usize,
    /// The newest [`COMMITS_NAMED`] of them: short id and subject.
    pub commits: Vec<(String, String)>,
    pub added: usize,
    pub removed: usize,
}

/// One line of the list: a branch, or a worktree on none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// Tells it from every other row, and stays while it does.
    pub key: String,
    pub name: String,
    /// `None` is a worktree on no branch.
    pub branch: Option<Branch>,
    pub tip: String,
    pub trunk: bool,
    /// What it is measured against. `None` is trunk itself, or no trunk.
    pub base: Option<Base>,
    /// That base is not trunk, so what it has trunk may still lack.
    pub aside: bool,
    /// Other branches are measured against this one.
    pub lasting: bool,
    /// `None` until read.
    pub own: Option<Own>,
    /// The worktree it is checked out in.
    pub checkout: Option<Checkout>,
    /// The ignored files only that worktree has: see [`crate::ignored`].
    /// `None` until read.
    pub ignored: Option<Vec<String>>,
}

/// What stands between a row and being deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    /// Commits trunk does not have.
    Unmerged,
    /// Merged, and whether its worktree is clean is not known.
    Unread,
    /// Merged, with uncommitted files in its worktree.
    Uncommitted,
    /// Nothing trunk does not have.
    Merged,
}

impl Group {
    pub const ALL: [Group; 4] = [
        Group::Unmerged,
        Group::Unread,
        Group::Uncommitted,
        Group::Merged,
    ];
}

impl Row {
    /// How many commits of it its base does not have. `None` while that is not
    /// known at all.
    pub fn unmerged(&self) -> Option<usize> {
        match (&self.own, self.branch.as_ref().and_then(|b| b.ahead)) {
            (Some(own), _) => Some(own.count),
            (None, ahead) => ahead.map(|n| n as usize),
        }
    }

    /// It has commits of its own and its base has every change in them.
    pub fn same_change(&self) -> bool {
        self.unmerged() == Some(0)
            && self
                .branch
                .as_ref()
                .is_some_and(|b| b.ahead.is_some_and(|n| n > 0))
    }

    /// Whether what it holds is still to be read.
    pub fn unread(&self) -> bool {
        !self.lasting && self.own.is_none() && self.unmerged() != Some(0)
    }

    pub fn uncommitted_files(&self) -> usize {
        self.checkout
            .as_ref()
            .map_or(0, Checkout::uncommitted_files)
    }

    pub fn group(&self) -> Group {
        let merged = match &self.checkout {
            None => Group::Merged,
            Some(c) if c.operation.is_some() => Group::Uncommitted,
            Some(c) => match c.uncommitted {
                None => Group::Unread,
                Some(u) if u.files == 0 => Group::Merged,
                Some(_) => Group::Uncommitted,
            },
        };
        match self.unmerged() {
            // In `develop` and not in `master` is not finished.
            Some(0) if self.aside => Group::Unmerged,
            Some(0) => merged,
            _ => Group::Unmerged,
        }
    }

    /// Why it has to stay, for a client standing in `here` of the repository
    /// whose main checkout is `main`. `None` when it can go.
    pub fn kept(&self, main: &[u8], here: &[u8]) -> Option<&'static str> {
        if self.trunk {
            return Some("The default branch");
        }
        if self.lasting {
            return Some("Others are compared with it");
        }
        self.checkout.as_ref().and_then(|c| c.kept(main, here))
    }

    /// The name's quiet part and its own: `t3/` and `review-topics`.
    pub fn name_parts(&self) -> (&str, &str) {
        match self.name.rfind('/') {
            Some(at) if at + 1 < self.name.len() => self.name.split_at(at + 1),
            _ => ("", &self.name),
        }
    }
}

/// Which rows to show.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Unmerged,
    /// Whatever has uncommitted files, merged or not.
    Uncommitted,
    Merged,
}

impl Filter {
    pub const ALL: [Filter; 4] = [
        Filter::All,
        Filter::Unmerged,
        Filter::Uncommitted,
        Filter::Merged,
    ];

    pub fn takes(self, row: &Row) -> bool {
        match self {
            Filter::All => true,
            Filter::Uncommitted => row.uncommitted_files() > 0,
            Filter::Unmerged => !row.trunk && row.group() == Group::Unmerged,
            Filter::Merged => !row.trunk && row.group() == Group::Merged,
        }
    }
}

/// Every branch and every worktree on none, the newest commit first. `own`
/// answers what is known of a tip, and `ignored` of the worktree at a path.
pub fn rows(
    branches: &[Branch],
    checkouts: &[Checkout],
    bases: &[Base],
    own: impl Fn(&str) -> Option<Own>,
    ignored: impl Fn(&[u8]) -> Option<Vec<String>>,
) -> Vec<Row> {
    let trunk = bases.first();
    let mut placed = vec![false; checkouts.len()];
    let mut out: Vec<Row> = branches
        .iter()
        .map(|b| {
            let name = b.name.to_string_lossy().into_owned();
            let at = checkouts.iter().position(|c| c.name == name);
            if let Some(at) = at {
                placed[at] = true;
            }
            Row {
                key: format!("branch-{name}"),
                trunk: trunk.is_some_and(|t| t.name == name),
                base: b.base.and_then(|at| bases.get(at)).cloned(),
                aside: b.base.is_some_and(|at| at > 0),
                lasting: bases.iter().any(|b| b.name == name),
                tip: b.tip.clone(),
                // Git's own count is the newer answer: a branch just merged
                // was last read when it was not.
                own: own(&b.tip).filter(|_| b.ahead != Some(0)),
                checkout: at.map(|at| checkouts[at].clone()),
                ignored: at.map_or(Some(Vec::new()), |at| ignored(&checkouts[at].path)),
                branch: Some(b.clone()),
                name,
            }
        })
        .collect();
    let alone = checkouts
        .iter()
        .zip(&placed)
        .filter(|(_, placed)| !**placed);
    out.extend(alone.map(|(c, _)| Row {
        key: format!("worktree-{}", String::from_utf8_lossy(&c.path)),
        name: c.name.clone(),
        branch: None,
        tip: c.head.clone(),
        trunk: false,
        base: trunk.cloned(),
        aside: false,
        lasting: false,
        own: own(&c.head),
        ignored: ignored(&c.path),
        checkout: Some(c.clone()),
    }));
    // By commit and not by edit: a row stays put while an agent writes.
    let when = |r: &Row| match &r.branch {
        Some(b) => b.when,
        None => r.checkout.as_ref().and_then(|c| c.when),
    };
    out.sort_by(|a, b| {
        (!a.trunk, when(b), &a.name, &a.key).cmp(&(!b.trunk, when(a), &b.name, &b.key))
    });
    out
}

/// One line on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line {
    /// The heading of a group, and how many are in it.
    Heading(Group, usize),
    /// A row, by its place in [`rows`]' answer.
    Row(usize),
}

/// The lines `filter` shows of the rows whose name holds `query`: trunk, then
/// each group under its heading. A filter of one kind needs no headings.
pub fn lines(rows: &[Row], filter: Filter, query: &str) -> Vec<Line> {
    let query = query.trim().to_lowercase();
    let shown = |r: &Row| filter.takes(r) && r.name.to_lowercase().contains(&query);
    let at: Vec<usize> = (0..rows.len()).filter(|&i| shown(&rows[i])).collect();
    if filter != Filter::All {
        return at.into_iter().map(Line::Row).collect();
    }
    let trunk = at.iter().filter(|&&i| rows[i].trunk);
    let mut out: Vec<Line> = trunk.map(|&i| Line::Row(i)).collect();
    for group in Group::ALL {
        let of = at
            .iter()
            .filter(|&&i| !rows[i].trunk && rows[i].group() == group);
        let of: Vec<Line> = of.map(|&i| Line::Row(i)).collect();
        if !of.is_empty() {
            out.push(Line::Heading(group, of.len()));
            out.extend(of);
        }
    }
    out
}

/// What goes, and what is lost for good, when some rows are deleted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Going {
    pub branches: usize,
    pub worktrees: usize,
    /// Commits their bases do not have.
    pub commits: usize,
    /// Branches that are all in a long-lived one other than trunk, and the
    /// first such.
    pub aside: usize,
    pub aside_in: Option<String>,
    /// How many of the rows nothing is known of yet.
    pub unknown: usize,
    pub files: usize,
    /// Ignored files nothing else has.
    pub ignored: usize,
    /// The first few names among them, each once.
    pub ignored_names: Vec<String>,
    /// Worktrees whose ignored files are not read yet.
    pub unseen: usize,
}

/// How many ignored files are worth naming.
const NAMED: usize = 3;

impl Going {
    pub fn of<'a>(rows: impl IntoIterator<Item = &'a Row>) -> Going {
        let mut going = Going::default();
        for row in rows {
            going.branches += usize::from(row.branch.is_some());
            going.worktrees += usize::from(row.checkout.is_some());
            going.commits += row.unmerged().unwrap_or(0);
            if row.aside && row.unmerged() == Some(0) {
                going.aside += 1;
                let name = row.base.as_ref().map(|b| b.name.clone());
                going.aside_in = going.aside_in.or(name);
            }
            going.unknown += usize::from(row.unmerged().is_none());
            going.files += row.uncommitted_files();
            going.unseen += usize::from(row.ignored.is_none());
            for path in row.ignored.iter().flatten() {
                going.ignored += 1;
                let name = crate::ignored::name(path);
                if going.ignored_names.len() < NAMED
                    && !going.ignored_names.iter().any(|n| n == name)
                {
                    going.ignored_names.push(name.to_string());
                }
            }
        }
        going
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkouts::Uncommitted;
    use crate::worktrees::Worktree;

    fn branch(name: &str, ahead: u32, when: i64) -> Branch {
        Branch {
            name: name.into(),
            tip: format!("tip-of-{name}"),
            upstream: None,
            base: Some(0),
            ahead: Some(ahead),
            behind: Some(0),
            when: Some(when),
        }
    }

    fn checkout(name: Option<&str>, files: usize) -> Checkout {
        let worktree = Worktree {
            path: format!("/w/{}", name.unwrap_or("loose")).into(),
            head: "0123456789abcdef".into(),
            branch: name.map(|n| n.as_bytes().to_vec()),
            bare: false,
            lock: None,
            prunable: None,
        };
        Checkout {
            uncommitted: Some(Uncommitted {
                files,
                ..Default::default()
            }),
            ..Checkout::listed(&worktree, Some("main"))
        }
    }

    fn bases() -> Vec<Base> {
        ["main", "develop"]
            .map(|name| Base {
                name: name.into(),
                rev: format!("origin/{name}"),
                commit: name.into(),
            })
            .to_vec()
    }

    fn some(count: usize) -> Option<Own> {
        Some(Own {
            count,
            ..Default::default()
        })
    }

    #[test]
    fn a_branch_is_merged_only_once_that_is_known() {
        let list = |own: Option<Own>, checkouts: &[Checkout]| {
            let own = |_: &str| own.clone();
            rows(&[branch("fix", 2, 0)], checkouts, &bases(), own, |_| None).remove(0)
        };
        let unread = list(None, &[]);
        assert_eq!(unread.group(), Group::Unmerged);
        assert_eq!((unread.unmerged(), unread.unread()), (Some(2), true));
        assert_eq!(list(some(1), &[]).unmerged(), Some(1), "one is in already");
        let same = list(some(0), &[]);
        assert_eq!(same.group(), Group::Merged);
        assert!(same.same_change() && !same.unread());

        assert_eq!(
            list(some(0), &[checkout(Some("fix"), 3)]).group(),
            Group::Uncommitted
        );
        let mut unseen = checkout(Some("fix"), 0);
        assert_eq!(list(some(0), &[unseen.clone()]).group(), Group::Merged);
        unseen.uncommitted = None;
        assert_eq!(list(some(0), &[unseen]).group(), Group::Unread);
    }

    #[test]
    fn a_branch_just_merged_is_merged_whatever_was_read_before() {
        let two = Own {
            count: 2,
            ..Own::default()
        };
        let own = |_: &str| Some(two.clone());
        let row = &rows(&[branch("fix", 0, 1)], &[], &bases(), own, |_| None)[0];
        assert_eq!((row.unmerged(), row.group()), (Some(0), Group::Merged));
        assert!(!row.same_change());
    }

    #[test]
    fn in_another_long_lived_branch_is_not_merged() {
        let aside = |name: &str, ahead| Branch {
            base: Some(1),
            ..branch(name, ahead, 1)
        };
        let branches = [aside("in", 0), aside("on", 2), branch("develop", 9, 0)];
        let list = rows(&branches, &[], &bases(), |_| None, |_| None);
        assert!(list.iter().all(|r| r.group() == Group::Unmerged));
        assert_eq!(list[0].base.as_ref().unwrap().name, "develop");
        let going = Going::of(&list[..2]);
        assert_eq!((going.commits, going.aside), (2, 1));
        assert_eq!(going.aside_in.as_deref(), Some("develop"));
        assert!(list[2].kept(b"/w", b"/w").is_some() && list[0].kept(b"/w", b"/w").is_none());
    }

    #[test]
    fn without_a_trunk_nothing_is_merged() {
        let mut b = branch("fix", 0, 0);
        (b.base, b.ahead, b.behind) = (None, None, None);
        let row = rows(&[b], &[], &[], |_| None, |_| None).remove(0);
        assert_eq!((row.unmerged(), row.group()), (None, Group::Unmerged));
        assert_eq!(Going::of([&row]).unknown, 1);
    }

    #[test]
    fn rows_are_trunk_then_the_newest_and_a_worktree_on_no_branch_has_one() {
        let branches = [
            branch("old", 0, 1),
            branch("main", 0, 2),
            branch("t3/new", 1, 3),
        ];
        let checkouts = [checkout(Some("main"), 0), checkout(None, 1)];
        let list = rows(&branches, &checkouts, &bases(), |_| None, |_| None);
        let names: Vec<_> = list.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["main", "t3/new", "old", "0123456"]);
        assert!(list[0].trunk && list[0].checkout.is_some());
        assert!(list[3].branch.is_none() && list[3].unread());
        assert_eq!(list[0].kept(b"/", b"/"), Some("The default branch"));
        assert_eq!(list[1].kept(b"/", b"/"), None);
        assert_eq!(list[3].kept(b"/", b"/w/loose"), Some("Open"));
        assert_eq!(list[1].name_parts(), ("t3/", "new"));
    }

    #[test]
    fn all_is_grouped_and_a_filter_is_not() {
        let branches = [
            branch("main", 0, 9),
            branch("t3/a", 1, 3),
            branch("t3/b", 0, 2),
            branch("c", 0, 1),
        ];
        let checkouts = [checkout(Some("t3/a"), 1), checkout(Some("t3/b"), 1)];
        let secret = |path: &[u8]| {
            let all = [".env", "web/.env", "me.key"].map(String::from);
            (path != b"/w/loose").then(|| all.to_vec())
        };
        let list = rows(&branches, &checkouts, &bases(), |_| None, secret);
        assert_eq!(
            lines(&list, Filter::All, ""),
            [
                Line::Row(0),
                Line::Heading(Group::Unmerged, 1),
                Line::Row(1),
                Line::Heading(Group::Uncommitted, 1),
                Line::Row(2),
                Line::Heading(Group::Merged, 1),
                Line::Row(3),
            ]
        );
        let both = lines(&list, Filter::Uncommitted, "");
        assert_eq!(both, [Line::Row(1), Line::Row(2)]);
        assert_eq!(lines(&list, Filter::Merged, ""), [Line::Row(3)]);
        assert_eq!(
            lines(&list, Filter::All, " T3/B "),
            [Line::Heading(Group::Uncommitted, 1), Line::Row(2)]
        );
        assert_eq!(
            Going::of(&list[1..]),
            Going {
                branches: 3,
                worktrees: 2,
                commits: 1,
                aside: 0,
                aside_in: None,
                unknown: 0,
                files: 2,
                ignored: 6,
                ignored_names: vec![".env".into(), "me.key".into()],
                unseen: 0,
            }
        );
    }

    #[test]
    fn an_agents_branch_is_told_by_its_prefix() {
        assert!(is_agent_branch("t3/fix") && is_agent_branch("claude/x"));
        assert!(!is_agent_branch("fix/t3") && !is_agent_branch("t3"));
    }
}
