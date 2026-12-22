//! The branch map's analysis: how each branch relates to trunk and the others.
//!
//! Every screen that lays branches out asks the same questions before it can
//! draw anything — how far ahead and behind trunk a branch is, which branch it
//! forked from, whether it is stale, and whose work it is. Those are facts about
//! the history and not about pixels, so they are worked out here in one pure
//! step and handed to a client as [`MapData`]. Layout, colour and zoom stay in
//! the client: a drawing decision made here would be a second client's problem
//! too.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::Commit;

/// Index a shared topological log once. Following only reachable parents keeps
/// neighbouring lanes separate, even when two tips share a merge ancestor.
pub struct History<'a> {
    commits: &'a [Commit],
    positions: std::collections::HashMap<&'a str, usize>,
}

impl<'a> History<'a> {
    pub fn new(commits: &'a [Commit]) -> Self {
        Self {
            commits,
            positions: commits
                .iter()
                .enumerate()
                .map(|(i, c)| (c.sha.as_str(), i))
                .collect(),
        }
    }

    pub fn branch(&self, tip: &str, limit: usize) -> Vec<&'a Commit> {
        let mut pending = std::collections::BTreeSet::new();
        pending.extend(self.positions.get(tip).copied());
        let mut log = Vec::new();
        while log.len() < limit {
            let Some(i) = pending.pop_first() else { break };
            let commit = &self.commits[i];
            log.push(commit);
            // Parents always follow children, so a shared parent is still
            // pending when the last child adds it.
            pending.extend(
                commit
                    .parents
                    .iter()
                    .filter_map(|p| self.positions.get(p.as_str()).copied()),
            );
        }
        log
    }
}

/// Prefixes that mark a branch as an agent's work.
///
/// Data rather than a condition inside [`kind_for`] and again inside a client:
/// a new convention is a new entry here, and every screen agrees about it.
pub const AGENT_PREFIXES: &[&str] = &["agent/", "claude/", "codex/", "cursor/", "t3/"];

/// Whether `name` belongs to an agent, by the prefixes above.
pub fn is_agent_branch(name: &str) -> bool {
    AGENT_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

/// A branch untouched for longer than this is stale.
pub const STALE_AFTER_DAYS: i64 = 30;

const DAY_SECS: i64 = 86_400;

// ---------------------------------------------------------------------- kinds

/// What a branch is, before its commits are read.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Mine,
    Agent,
    Teammate,
    /// Only on a remote other than `origin`, carrying the remote's own name so
    /// the screen can say "Only on upstream" rather than guessing `origin`.
    OriginOnly {
        remote: String,
    },
}

impl Kind {
    pub fn index(&self) -> usize {
        match self {
            Kind::Mine => 0,
            Kind::Agent => 1,
            Kind::Teammate => 2,
            Kind::OriginOnly { .. } => 3,
        }
    }

    pub fn label(&self) -> Cow<'_, str> {
        match self {
            Kind::Mine => Cow::Borrowed("Mine"),
            Kind::Agent => Cow::Borrowed("Agents"),
            Kind::Teammate => Cow::Borrowed("Teammates"),
            Kind::OriginOnly { remote } => Cow::Owned(format!("Only on {remote}")),
        }
    }

    pub fn fact(&self) -> Cow<'_, str> {
        match self {
            Kind::Mine => Cow::Borrowed("yours"),
            Kind::Agent => Cow::Borrowed("agent"),
            Kind::Teammate => Cow::Borrowed("teammate"),
            Kind::OriginOnly { remote } => Cow::Owned(format!("{remote} only")),
        }
    }

    pub fn filter(&self) -> Filter {
        match self {
            Kind::Mine => Filter::Mine,
            Kind::Agent => Filter::Agent,
            Kind::Teammate => Filter::Teammate,
            Kind::OriginOnly { .. } => Filter::OriginOnly,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    Mine,
    Agent,
    Teammate,
    OriginOnly,
    Stale,
    Merged,
}

impl Filter {
    pub const ALL: [Filter; 6] = [
        Filter::Mine,
        Filter::Agent,
        Filter::Teammate,
        Filter::OriginOnly,
        Filter::Stale,
        Filter::Merged,
    ];

    /// Position in the filter rail; the first four also index the kind counts.
    pub fn index(self) -> usize {
        match self {
            Filter::Mine => 0,
            Filter::Agent => 1,
            Filter::Teammate => 2,
            Filter::OriginOnly => 3,
            Filter::Merged => 5,
            Filter::Stale => 4,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Filter::Mine => "filter-mine",
            Filter::Agent => "filter-agent",
            Filter::Teammate => "filter-teammate",
            Filter::OriginOnly => "filter-origin",
            Filter::Merged => "filter-merged",
            Filter::Stale => "filter-stale",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Filter::Mine => "Mine",
            Filter::Agent => "Agents'",
            Filter::Teammate => "Teammates'",
            Filter::OriginOnly => "Only on origin",
            Filter::Merged => "Merged",
            Filter::Stale => "Stale, 30+ days",
        }
    }
}

// ----------------------------------------------------------------------- data

/// One commit as the map and the detail rail show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitView {
    pub sha: String,
    pub short: String,
    pub subject: String,
    pub author: String,
    pub timestamp: i64,
}

impl From<&Commit> for CommitView {
    fn from(c: &Commit) -> Self {
        CommitView {
            sha: c.sha.clone(),
            short: c.short.clone(),
            subject: c.subject.clone(),
            author: c.author.to_string(),
            timestamp: c.timestamp,
        }
    }
}

/// The trunk line: `main` (or `master`) and its newest commits, newest first.
#[derive(Clone, Debug, Default)]
pub struct Trunk {
    pub name: String,
    pub commits: Vec<CommitView>,
    /// The remote name when the trunk is level with its upstream (`origin`).
    pub equals_upstream: Option<String>,
}

/// One branch on the map.
#[derive(Clone, Debug)]
pub struct BranchView {
    pub merged: bool,
    pub label: String,
    pub ticket: String,
    pub name: String,
    pub kind: Kind,
    pub stale: bool,
    pub age_days: i64,
    pub commits: Vec<CommitView>,
    /// The parent of the branch's oldest commit not on trunk: where it forked.
    pub fork: Option<String>,
    /// How far trunk has moved past its fork, capped at 99.
    pub behind: u32,
    /// Commits not on trunk (up to what was read).
    pub ahead: u32,
    pub last_author: String,
    pub last_timestamp: i64,
    /// Another branch's name when this branch forks from that branch's commit.
    pub stacked_on: Option<String>,
}

impl BranchView {
    fn head_sha(&self) -> Option<&str> {
        self.commits.first().map(|c| c.sha.as_str())
    }

    /// One class per branch: stale overrides the rest, the way the count rows
    /// add up to the whole map.
    pub fn class(&self) -> Filter {
        if self.merged {
            Filter::Merged
        } else if self.stale {
            Filter::Stale
        } else {
            self.kind.filter()
        }
    }
}

/// Everything the map screen draws, computed in one pure step.
#[derive(Clone, Debug, Default)]
pub struct MapData {
    pub trunk: Trunk,
    pub branches: Vec<BranchView>,
}

impl MapData {
    pub fn branch(&self, name: &str) -> Option<(usize, &BranchView)> {
        self.branches
            .iter()
            .enumerate()
            .find(|(_, b)| b.name == name)
    }
}

/// The local branch facts passed to the worker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalSnap {
    pub name: String,
    pub commit: String,
    pub upstream: Option<(String, Option<u32>, Option<u32>)>,
}

/// A branch's raw material before classification and stacking are worked out.
#[derive(Clone, Debug)]
pub struct RawBranch {
    pub name: String,
    pub kind: Kind,
    pub commits: Vec<CommitView>,
    pub fork: Option<String>,
    pub behind: u32,
}

/// `agent/` and `claude/` are agents' work; a local branch is yours; a
/// remote-only branch on origin is a teammate's, and one on another remote is
/// only on that remote.
pub fn kind_for(name: &str, local: bool, remote: Option<&str>) -> Kind {
    if is_agent_branch(name) {
        Kind::Agent
    } else if local {
        Kind::Mine
    } else if remote == Some("origin") {
        Kind::Teammate
    } else {
        Kind::OriginOnly {
            remote: remote.unwrap_or_default().to_string(),
        }
    }
}

/// Folds raw branches into the screen's plain model: classifies each one,
/// ages it against `now`, and finds which branch each stacked branch forks
/// from.
pub fn assemble_map(
    trunk_name: &str,
    trunk_commits: Vec<CommitView>,
    trunk_upstream: Option<(String, Option<u32>, Option<u32>)>,
    raw: Vec<RawBranch>,
    now: i64,
) -> MapData {
    let equals_upstream = match trunk_upstream {
        Some((remote, Some(0), Some(0))) => Some(remote),
        _ => None,
    };
    let trunk = Trunk {
        name: trunk_name.to_string(),
        commits: trunk_commits,
        equals_upstream,
    };
    let trunk_shas: HashSet<String> = trunk.commits.iter().map(|c| c.sha.clone()).collect();

    let mut branches: Vec<BranchView> = raw
        .into_iter()
        .map(|r| {
            let last = r.commits.first();
            let last_timestamp = last.map(|c| c.timestamp).unwrap_or(0);
            let last_author = last.map(|c| c.author.clone()).unwrap_or_default();
            let age_secs = now.saturating_sub(last_timestamp).max(0);
            let age_days = age_secs / DAY_SECS;
            let stale = age_secs > STALE_AFTER_DAYS * DAY_SECS;
            let ahead = r.commits.len() as u32;
            BranchView {
                merged: false,
                label: short_label(&r.name, false),
                ticket: ticket(&r.name).into(),
                name: r.name,
                kind: r.kind,
                stale,
                age_days,
                commits: r.commits,
                fork: r.fork,
                behind: r.behind,
                ahead,
                last_author,
                last_timestamp,
                stacked_on: None,
            }
        })
        .collect();

    // Stacked branches fork from another branch's commit rather than trunk's.
    // A trunk commit wins over a branch commit of the same sha.
    for i in 0..branches.len() {
        let Some(fork) = branches[i].fork.clone() else {
            continue;
        };
        if trunk_shas.contains(&fork) {
            continue;
        }
        let mut head_match: Option<String> = None;
        let mut any_match: Option<String> = None;
        for (j, other) in branches.iter().enumerate() {
            if i == j {
                continue;
            }
            if other.head_sha() == Some(fork.as_str()) {
                head_match = Some(other.name.clone());
                break;
            }
            if any_match.is_none() && other.commits.iter().any(|c| c.sha == fork) {
                any_match = Some(other.name.clone());
            }
        }
        branches[i].stacked_on = head_match.or(any_match);
    }

    MapData { trunk, branches }
}

/// With nothing selected, pick the newest branch forked from trunk; with no
/// branch on the map, trunk itself.
///
/// `visible` is the caller's filter: which rows it shows is the client's model,
/// and this only needs to know which candidates it may pick from.
pub fn default_selection(data: &MapData, visible: impl Fn(&BranchView) -> bool) -> Option<String> {
    let mut candidates: Vec<&BranchView> = data.branches.iter().filter(|b| visible(b)).collect();
    if candidates.is_empty() {
        candidates = data.branches.iter().filter(|b| !b.stale).collect();
    }
    candidates.sort_by(|a, b| {
        (
            a.stacked_on.is_some(),
            std::cmp::Reverse(a.last_timestamp),
            &a.name,
        )
            .cmp(&(
                b.stacked_on.is_some(),
                std::cmp::Reverse(b.last_timestamp),
                &b.name,
            ))
    });
    if let Some(branch) = candidates.first() {
        return Some(branch.name.clone());
    }
    if !data.trunk.commits.is_empty() {
        return Some(data.trunk.name.clone());
    }
    None
}

// --------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn cv(
        sha: &str,
        _parent: Option<&str>,
        timestamp: i64,
        author: &str,
        subject: &str,
    ) -> CommitView {
        CommitView {
            sha: sha.to_string(),
            short: crate::short_sha(sha).to_string(),
            subject: subject.to_string(),
            author: author.to_string(),
            timestamp,
        }
    }

    fn raw(
        name: &str,
        kind: Kind,
        commits: Vec<CommitView>,
        fork: Option<&str>,
        behind: u32,
    ) -> RawBranch {
        RawBranch {
            name: name.to_string(),
            kind,
            commits,
            fork: fork.map(str::to_string),
            behind,
        }
    }

    #[test]
    fn classifies_branches_by_owner_and_remote() {
        assert_eq!(kind_for("agent/fix", true, None), Kind::Agent);
        assert_eq!(
            kind_for("claude/refactor", false, Some("origin")),
            Kind::Agent
        );
        assert_eq!(kind_for("topic", true, None), Kind::Mine);
        assert_eq!(kind_for("topic", false, Some("origin")), Kind::Teammate);
        assert_eq!(
            kind_for("topic", false, Some("upstream")),
            Kind::OriginOnly {
                remote: "upstream".into()
            }
        );
    }

    #[test]
    fn remote_only_kind_carries_its_remote_name_in_the_display_text() {
        let kind = kind_for("topic", false, Some("upstream"));
        assert_eq!(kind.label(), "Only on upstream");
        assert_eq!(kind.fact(), "upstream only");
        let origin_only = kind_for("topic", false, Some("origin"));
        assert_ne!(origin_only, kind, "origin is a teammate, not remote-only");
    }

    #[test]
    fn agent_prefixes_are_data() {
        assert!(is_agent_branch("agent/fix"));
        assert!(is_agent_branch("claude/refactor"));
        assert!(is_agent_branch("t3/review-topics"));
        assert!(!is_agent_branch("topic"));
        assert!(!is_agent_branch("my-agent/fix"));
    }

    #[test]
    fn assembles_ages_stacking_and_order_relative_to_trunk() {
        let now = 1_000_000_000;
        let day = 86_400;
        let trunk = vec![
            cv("c3", Some("c2"), now - 100, "me", "tip"),
            cv("c2", Some("c1"), now - 200, "me", "middle"),
            cv("c1", None, now - 300, "me", "root"),
        ];
        let branch_a = raw(
            "a",
            Kind::Mine,
            vec![
                cv("b2", Some("b1"), now - 50, "me", "work"),
                cv("b1", Some("c1"), now - 60, "me", "start"),
            ],
            Some("c1"),
            2,
        );
        let stacked = raw(
            "agent/x",
            Kind::Agent,
            vec![cv("x1", Some("b2"), now - 10, "Claude", "agent work")],
            Some("b2"),
            0,
        );
        let old = raw(
            "old",
            Kind::Teammate,
            vec![cv("o1", Some("c2"), now - 41 * day, "them", "old work")],
            Some("c2"),
            1,
        );
        let data = assemble_map(
            "main",
            trunk,
            Some(("origin".into(), Some(0), Some(0))),
            vec![branch_a, stacked, old],
            now,
        );
        assert_eq!(data.trunk.equals_upstream.as_deref(), Some("origin"));
        let a = &data.branches[0];
        assert_eq!(a.ahead, 2);
        assert_eq!(a.behind, 2);
        assert!(!a.stale);
        assert_eq!(a.stacked_on, None);
        assert_eq!(a.last_author, "me");
        let x = &data.branches[1];
        assert_eq!(x.kind, Kind::Agent);
        assert_eq!(x.stacked_on.as_deref(), Some("a"));
        let o = &data.branches[2];
        assert!(o.stale);
        assert_eq!(o.age_days, 41);
        assert_eq!(o.kind, Kind::Teammate);
        assert_eq!(o.class(), Filter::Stale);
        assert_eq!(a.class(), Filter::Mine);
        assert_eq!(x.class(), Filter::Agent);
    }

    #[test]
    fn table_groups_sorts_and_collapses() {
        let data = assemble_map(
            "main",
            vec![],
            None,
            vec![
                raw(
                    "HD-1",
                    Kind::Mine,
                    vec![cv("a", None, 1, "me", "a")],
                    None,
                    0,
                ),
                raw(
                    "HD-2",
                    Kind::Mine,
                    vec![cv("b", None, 2, "you", "b")],
                    None,
                    0,
                ),
            ],
            3,
        );
        let a = data.branch("HD-1").unwrap().0;
        let b = data.branch("HD-2").unwrap().0;
        let rows = |g, r, c: &HashSet<String>| data.rows(|_| true, g, Sort::Age, r, c);
        use ListRow::*;
        assert_eq!(
            rows(Group::Ticket, false, &HashSet::new()),
            [Header("HD".into(), 2), Branch(b), Branch(a)]
        );
        assert_eq!(
            rows(Group::None, true, &HashSet::new()),
            [Branch(a), Branch(b)]
        );
        assert_eq!(
            rows(Group::Author, false, &HashSet::from(["me".into()])),
            [Header("me".into(), 1), Header("you".into(), 1), Branch(b)]
        );
    }

    #[test]
    fn default_selection_follows_visibility_and_falls_back_to_trunk() {
        let now = 1_000_000_000;
        let day = 86_400;
        let data = assemble_map(
            "main",
            vec![cv("t", None, now - 10, "me", "tip")],
            None,
            vec![
                raw(
                    "older",
                    Kind::Mine,
                    vec![cv("a1", Some("t"), now - 100, "me", "a")],
                    Some("t"),
                    0,
                ),
                raw(
                    "newer",
                    Kind::Agent,
                    vec![cv("b1", Some("t"), now - 20, "Claude", "b")],
                    Some("t"),
                    0,
                ),
                raw(
                    "stale-one",
                    Kind::Mine,
                    vec![cv("c1", Some("t"), now - 31 * day, "me", "c")],
                    Some("t"),
                    0,
                ),
            ],
            now,
        );
        // Default filters: stale hidden, everything else shown.
        let stale_hidden = |b: &BranchView| b.class() != Filter::Stale;
        assert_eq!(
            default_selection(&data, stale_hidden).as_deref(),
            Some("newer")
        );

        // Hiding agents leaves the older branch and the stale one visible.
        let agent_hidden = |b: &BranchView| b.class() != Filter::Agent;
        assert_eq!(
            default_selection(&data, agent_hidden).as_deref(),
            Some("older")
        );

        // Nothing visible: fall back to the non-stale branch rather than none.
        assert_eq!(
            default_selection(&data, |_| false).as_deref(),
            Some("newer")
        );
    }

    #[test]
    fn default_selection_falls_back_to_trunk_when_no_branches() {
        let data = assemble_map(
            "main",
            vec![cv("t", None, 1, "me", "tip")],
            None,
            Vec::new(),
            100,
        );
        assert_eq!(default_selection(&data, |_| true).as_deref(), Some("main"));
        let empty = MapData::default();
        assert_eq!(default_selection(&empty, |_| true), None);
    }
}

pub fn short_label(name: &str, collision: bool) -> String {
    let n = if collision {
        name
    } else {
        name.strip_prefix("origin/").unwrap_or(name)
    };
    if n.chars().count() > 40 {
        n.chars().take(39).chain(['…']).collect()
    } else {
        n.into()
    }
}
pub fn ticket(name: &str) -> &str {
    let n = name.strip_prefix("origin/").unwrap_or(name);
    let Some((p, _)) = n.split_once('-') else {
        return "other";
    };
    let tail = p.trim_start_matches(|c: char| c.is_ascii_uppercase());
    if tail.len() < p.len() && tail.bytes().all(|c| c.is_ascii_digit()) {
        p
    } else {
        "other"
    }
}
pub fn matches(name: &str, author: &str, lower_query: &str) -> bool {
    lower_query.is_empty()
        || name.to_lowercase().contains(lower_query)
        || author.to_lowercase().contains(lower_query)
}
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Sort {
    Kind,
    #[default]
    Name,
    Author,
    Age,
    Ahead,
    Stack,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Group {
    None,
    #[default]
    Ticket,
    Author,
}
#[derive(Debug, PartialEq)]
pub enum ListRow {
    Header(String, usize),
    Branch(usize),
}
impl MapData {
    pub fn opening_branch(
        &self,
        head: Option<&str>,
        visible: impl Fn(&BranchView) -> bool,
    ) -> Option<String> {
        self.branches
            .iter()
            .filter(|b| {
                visible(b) && (matches!(b.kind, Kind::Mine) || Some(b.name.as_str()) == head)
            })
            .max_by_key(|b| (Some(b.name.as_str()) == head, b.last_timestamp))
            .map(|b| b.name.clone())
    }

    pub fn rows(
        &self,
        visible: impl Fn(&BranchView) -> bool,
        group: Group,
        sort: Sort,
        reverse: bool,
        closed: &HashSet<String>,
    ) -> Vec<ListRow> {
        let mut groups = std::collections::BTreeMap::<&str, Vec<usize>>::new();
        for (i, b) in self.branches.iter().enumerate().filter(|(_, b)| visible(b)) {
            groups
                .entry(match group {
                    Group::None => "",
                    Group::Ticket => &b.ticket,
                    Group::Author => &b.last_author,
                })
                .or_default()
                .push(i);
        }
        let mut rows = Vec::new();
        for (key, mut ids) in groups {
            if group != Group::None {
                rows.push(ListRow::Header(key.into(), ids.len()));
                if closed.contains(key) {
                    continue;
                }
            }
            ids.sort_unstable_by(|&i, &j| {
                let (a, b) = (&self.branches[i], &self.branches[j]);
                let order = match sort {
                    Sort::Kind => a.kind.index().cmp(&b.kind.index()),
                    Sort::Name => a.name.cmp(&b.name),
                    Sort::Author => a.last_author.cmp(&b.last_author),
                    Sort::Age => b.last_timestamp.cmp(&a.last_timestamp),
                    Sort::Ahead => (a.ahead, a.behind).cmp(&(b.ahead, b.behind)),
                    Sort::Stack => a.stacked_on.cmp(&b.stacked_on),
                }
                .then(a.name.cmp(&b.name));
                if reverse {
                    order.reverse()
                } else {
                    order
                }
            });
            rows.extend(ids.into_iter().map(ListRow::Branch));
        }
        rows
    }
}
#[test]
fn search_labels_and_tickets() {
    assert!(matches("origin/HD-12", "Ada", "hd-1"));
    assert!(matches("x", "Éva", "év"));
    assert!(!matches("x", "Ada", "bob"));
    assert_eq!(ticket("origin/HMCP2-740"), "HMCP2");
    assert_eq!(ticket("A3B-1"), "other");
    assert_eq!(short_label("origin/x", false), "x");
    assert_eq!(short_label("origin/x", true), "origin/x");
    assert_eq!(
        short_label(&"é".repeat(41), false),
        format!("{}…", "é".repeat(39))
    );
}
