//! The operations log: HEAD's reflog read as the changes it records.
//!
//! One reflog entry says where HEAD moved, but a person scans a log by what
//! happened — a commit, a checkout, a rebase — and on which branch. That
//! translation is pure: a subject becomes an [`Op`] with a kind, a title and
//! an optional detail, and walking the newest-to-oldest list attaches the
//! branch each entry happened on. Every client showing the log wants the same
//! answer, so it lives here rather than in a renderer.
//!
//! # Desk attribution is a guess about detached HEAD
//!
//! The reflog names both sides of a checkout (`checkout: moving from X to Y`)
//! without saying whether either side is a branch or a raw commit. This module
//! keeps the existing heuristic — seven or more hex digits is read as a
//! detached sha — because the reflog alone has nothing better to go on. A
//! branch actually named `deadbeef` therefore loses its desk, which the tests
//! pin down rather than hide. Resolving a name against local refs needs the
//! repository and belongs above this crate.
//!
//! # Search
//!
//! A [`Filter`] narrows by operation kind and a query matches the commit, the
//! previous commit, the reflog message or the desk, case-insensitively.
//! [`Log`] folds every row's search text once at load through
//! [`crate::search::TextIndex`], so a keystroke scans folded text instead of
//! re-folding the table per frame.

use crate::refs::{checkout_move, ReflogEntry, REDO_MESSAGE, UNDO_MESSAGE};
use crate::search::TextIndex;

// ------------------------------------------------------------------ parsing

/// What kind of move one reflog entry records.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Commit,
    Amend,
    Checkout,
    Reset,
    Rebase,
    Merge,
    Pull,
    CherryPick,
    Revert,
    Undo,
    Other,
}

/// What one reflog subject describes, as a kind, a title and an optional
/// detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Op {
    pub kind: Kind,
    pub title: String,
    pub detail: Option<String>,
}

/// Classifies one reflog entry into the operation its subject names.
pub fn classify(entry: &ReflogEntry) -> Op {
    let msg = entry.message.as_str();
    if msg == UNDO_MESSAGE {
        return Op {
            kind: Kind::Undo,
            title: "Undo".into(),
            detail: None,
        };
    }
    if msg == REDO_MESSAGE {
        return Op {
            kind: Kind::Undo,
            title: "Redo".into(),
            detail: None,
        };
    }
    if let Some(subject) = msg.strip_prefix("commit (amend): ") {
        return Op {
            kind: Kind::Amend,
            title: "Amend".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some(subject) = msg.strip_prefix("commit (merge): ") {
        return Op {
            kind: Kind::Merge,
            title: "Merge".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some(subject) = msg.strip_prefix("commit (cherry-pick): ") {
        return Op {
            kind: Kind::CherryPick,
            title: "Cherry-pick".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some(subject) = msg
        .strip_prefix("commit (initial): ")
        .or_else(|| msg.strip_prefix("commit: "))
    {
        return Op {
            kind: Kind::Commit,
            title: "Commit".into(),
            detail: Some(subject.into()),
        };
    }
    if let Some((from, to)) = checkout_move(msg) {
        if let Some(to) = to {
            return Op {
                kind: Kind::Checkout,
                title: format!("Checkout {}", short_rev(to)),
                detail: Some(format!("from {}", short_rev(from))),
            };
        }
        return Op {
            kind: Kind::Checkout,
            title: "Checkout".into(),
            detail: Some(from.into()),
        };
    }
    if let Some(target) = msg.strip_prefix("reset: moving to ") {
        return Op {
            kind: Kind::Reset,
            title: "Reset".into(),
            detail: Some(short_rev(target).into()),
        };
    }
    if let Some(rest) = msg.strip_prefix("rebase: ") {
        return Op {
            kind: Kind::Rebase,
            title: "Rebase".into(),
            detail: (!rest.is_empty()).then(|| rest.into()),
        };
    }
    if let Some(rest) = msg.strip_prefix("rebase ") {
        let rest = rest.strip_prefix("-i ").unwrap_or(rest);
        if let Some(inner) = rest.strip_prefix('(') {
            if let Some((tag, tail)) = inner.split_once("): ") {
                return match tag {
                    "start" => {
                        let target = tail.strip_prefix("checkout ").unwrap_or(tail);
                        Op {
                            kind: Kind::Rebase,
                            title: format!("Rebase onto {}", short_rev(target)),
                            detail: None,
                        }
                    }
                    "finish" => {
                        let branch = short_ref(tail.strip_prefix("returning to ").unwrap_or(tail));
                        Op {
                            kind: Kind::Rebase,
                            title: "Rebase".into(),
                            detail: Some(format!("returning to {branch}")),
                        }
                    }
                    "abort" => {
                        let branch = short_ref(tail.strip_prefix("returning to ").unwrap_or(tail));
                        Op {
                            kind: Kind::Rebase,
                            title: "Rebase".into(),
                            detail: Some(format!("aborted at {branch}")),
                        }
                    }
                    other => Op {
                        kind: Kind::Rebase,
                        title: "Rebase".into(),
                        detail: Some(format!("{other} {tail}")),
                    },
                };
            }
        }
        return Op {
            kind: Kind::Rebase,
            title: "Rebase".into(),
            detail: (!rest.is_empty()).then(|| rest.into()),
        };
    }
    if let Some(rest) = msg.strip_prefix("merge ") {
        let (branch, detail) = match rest.split_once(": ") {
            Some((branch, detail)) => (branch, (!detail.is_empty()).then(|| detail.to_string())),
            None => (rest, None),
        };
        return Op {
            kind: Kind::Merge,
            title: format!("Merge {branch}"),
            detail,
        };
    }
    if let Some((head, tail)) = msg.split_once(": ") {
        let detail = (!tail.is_empty()).then(|| tail.to_string());
        if head == "pull" || head.starts_with("pull ") {
            return Op {
                kind: Kind::Pull,
                title: "Pull".into(),
                detail,
            };
        }
        if head == "cherry-pick" || head.starts_with("cherry-pick ") {
            return Op {
                kind: Kind::CherryPick,
                title: "Cherry-pick".into(),
                detail,
            };
        }
        if head == "revert" || head.starts_with("revert ") {
            return Op {
                kind: Kind::Revert,
                title: "Revert".into(),
                detail,
            };
        }
    }
    if msg == "pull" || msg == "cherry-pick" || msg == "revert" {
        let (kind, title) = match msg {
            "pull" => (Kind::Pull, "Pull"),
            "cherry-pick" => (Kind::CherryPick, "Cherry-pick"),
            _ => (Kind::Revert, "Revert"),
        };
        return Op {
            kind,
            title: title.into(),
            detail: None,
        };
    }
    Op {
        kind: Kind::Other,
        title: "Other".into(),
        detail: (!msg.is_empty()).then(|| msg.into()),
    }
}

fn short_ref(s: &str) -> &str {
    s.strip_prefix("refs/heads/").unwrap_or(s)
}

/// A full object id as a short sha; a branch name or `HEAD~1` is left alone.
fn short_rev(s: &str) -> &str {
    if s.len() >= 12 && s.bytes().all(|b| b.is_ascii_hexdigit()) {
        &s[..7]
    } else {
        s
    }
}

// --------------------------------------------------------------------- rows

/// One parsed reflog entry, with the facts the columns derive attached.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: Kind,
    pub title: String,
    pub detail: Option<String>,
    pub time: Option<i64>,
    pub commit: String,
    /// The entry older than this one, whose commit HEAD moved away from.
    pub old: Option<String>,
    pub message: String,
    /// The branch this operation happened on, when it was on one.
    pub desk: Option<String>,
}

/// Parses the entries once and attaches the facts the columns derive: the
/// previous entry's sha and the branch each operation happened on.
pub fn build_rows(entries: &[ReflogEntry], current_branch: Option<&str>) -> Vec<Row> {
    let desks = desks(entries, current_branch);
    entries
        .iter()
        .enumerate()
        .map(|(i, entry)| {
            let op = classify(entry);
            Row {
                kind: op.kind,
                title: op.title,
                detail: op.detail,
                time: entry.time,
                commit: entry.commit.clone(),
                old: entries.get(i + 1).map(|older| older.commit.clone()),
                message: entry.message.clone(),
                desk: desks[i].clone(),
            }
        })
        .collect()
}

/// Walk the reflog newest to oldest carrying the branch HEAD was on. A
/// checkout names both sides: the row itself lands on `to`, and everything
/// older happened on `from`. A detached sha is not a branch.
pub fn desks(entries: &[ReflogEntry], current: Option<&str>) -> Vec<Option<String>> {
    let mut out = vec![None; entries.len()];
    let mut branch = current.and_then(branch_name).map(str::to_string);
    for (i, entry) in entries.iter().enumerate() {
        if let Some((from, Some(to))) = checkout_move(&entry.message) {
            out[i] = branch_name(to).map(str::to_string);
            branch = branch_name(from).map(str::to_string);
            continue;
        }
        out[i] = branch.clone();
    }
    out
}

/// `None` when the name looks like a detached sha: seven or more hex digits.
/// It cannot tell a raw commit from a branch actually named that way — see
/// the module docs.
pub fn branch_name(name: &str) -> Option<&str> {
    let detached = name.len() >= 7 && name.bytes().all(|b| b.is_ascii_hexdigit());
    (!detached).then_some(name)
}

// ------------------------------------------------------------------- search

/// Which operation kinds a filter keeps, in the segmented control's order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Commits,
    Discards,
    Rebases,
    Sync,
    Branches,
}

impl Filter {
    /// Every filter in display order; a client maps its segment index here.
    pub const ALL: [Filter; 6] = [
        Filter::All,
        Filter::Commits,
        Filter::Discards,
        Filter::Rebases,
        Filter::Sync,
        Filter::Branches,
    ];

    /// The filter an index into [`Filter::ALL`] names; out of range is `All`.
    pub fn at(index: usize) -> Filter {
        Self::ALL.get(index).copied().unwrap_or(Filter::All)
    }
}

/// Whether an operation of `kind` belongs under `filter`.
pub fn kind_matches(kind: Kind, filter: Filter) -> bool {
    match filter {
        Filter::All => true,
        Filter::Commits => matches!(
            kind,
            Kind::Commit | Kind::Amend | Kind::CherryPick | Kind::Revert | Kind::Undo
        ),
        Filter::Discards => kind == Kind::Reset,
        Filter::Rebases => kind == Kind::Rebase,
        Filter::Sync => matches!(kind, Kind::Pull | Kind::Merge),
        Filter::Branches => kind == Kind::Checkout,
    }
}

/// The text a row is searched by: every field the query box matches,
/// separated so a single-line needle cannot straddle one field into the next.
fn search_text(row: &Row) -> String {
    format!(
        "{}\n{}\n{}\n{}",
        row.commit,
        row.old.as_deref().unwrap_or(""),
        row.message,
        row.desk.as_deref().unwrap_or(""),
    )
}

/// A loaded operations table: parsed rows and their folded search text.
#[derive(Debug, Clone)]
pub struct Log {
    rows: Vec<Row>,
    search: TextIndex,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            rows: Vec::new(),
            search: TextIndex::new(Vec::<String>::new()),
        }
    }
}

impl Log {
    /// Parses the loaded reflog into rows and folds their search text once.
    pub fn new(entries: &[ReflogEntry], current_branch: Option<&str>) -> Self {
        let rows = build_rows(entries, current_branch);
        let search = TextIndex::new(rows.iter().map(search_text));
        Self { rows, search }
    }

    /// Every row, newest first, before filter and search.
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The row at a source index — what a visible index addresses.
    pub fn row(&self, i: usize) -> Option<&Row> {
        self.rows.get(i)
    }

    /// Indices into [`Log::rows`] that survive `filter` and `query`, ascending
    /// so a caller iterating them keeps the reflog's newest-first order. An
    /// empty query leaves only the kind filter standing.
    pub fn visible(&self, filter: Filter, query: &str) -> Vec<usize> {
        self.search
            .indices(query)
            .into_iter()
            .filter(|&i| kind_matches(self.rows[i].kind, filter))
            .collect()
    }
}

/// Whether one row survives `filter` and `query`. A whole table keeps a
/// [`Log`] and asks [`Log::visible`]; this is the single-row spelling.
pub fn row_matches(row: &Row, filter: Filter, query: &str) -> bool {
    kind_matches(row.kind, filter)
        && TextIndex::new([search_text(row)]).indices(query).first() == Some(&0)
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(message: &str) -> ReflogEntry {
        ReflogEntry {
            commit: "abc1234".into(),
            selector: "HEAD@{0}".into(),
            message: message.into(),
            time: None,
        }
    }

    fn named(commit: &str, message: &str) -> ReflogEntry {
        ReflogEntry {
            commit: commit.into(),
            selector: "HEAD@{0}".into(),
            message: message.into(),
            time: None,
        }
    }

    fn op(message: &str) -> Op {
        classify(&entry(message))
    }

    #[test]
    fn a_commit_is_titled_commit_with_its_subject_as_detail() {
        let got = op("commit: second");
        assert_eq!(got.kind, Kind::Commit);
        assert_eq!(got.title, "Commit");
        assert_eq!(got.detail.as_deref(), Some("second"));
    }

    #[test]
    fn an_initial_commit_is_a_commit() {
        let got = op("commit (initial): first");
        assert_eq!(got.kind, Kind::Commit);
        assert_eq!(got.title, "Commit");
        assert_eq!(got.detail.as_deref(), Some("first"));
    }

    #[test]
    fn an_amend_is_titled_amend() {
        let got = op("commit (amend): fix the parser");
        assert_eq!(got.kind, Kind::Amend);
        assert_eq!(got.title, "Amend");
        assert_eq!(got.detail.as_deref(), Some("fix the parser"));
    }

    #[test]
    fn a_merge_commit_is_a_merge() {
        let got = op("commit (merge): Merge branch 'feature'");
        assert_eq!(got.kind, Kind::Merge);
        assert_eq!(got.title, "Merge");
        assert_eq!(got.detail.as_deref(), Some("Merge branch 'feature'"));
    }

    #[test]
    fn a_checkout_names_the_branch_it_landed_on_and_where_it_came_from() {
        let got = op("checkout: moving from main to feature");
        assert_eq!(got.kind, Kind::Checkout);
        assert_eq!(got.title, "Checkout feature");
        assert_eq!(got.detail.as_deref(), Some("from main"));
    }

    #[test]
    fn a_reset_is_titled_reset_with_its_target() {
        let got = op("reset: moving to HEAD~1");
        assert_eq!(got.kind, Kind::Reset);
        assert_eq!(got.title, "Reset");
        assert_eq!(got.detail.as_deref(), Some("HEAD~1"));
    }

    #[test]
    fn a_rebase_start_names_its_onto_target() {
        let got = op("rebase (start): checkout main");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase onto main");
        assert_eq!(got.detail, None);
    }

    #[test]
    fn a_fast_forward_rebase_is_still_a_rebase() {
        let got = op("rebase: fast-forward");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase");
        assert_eq!(got.detail.as_deref(), Some("fast-forward"));
    }

    #[test]
    fn a_rebase_pick_carries_the_picked_subject() {
        let got = op("rebase (pick): feat commit");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase");
        assert_eq!(got.detail.as_deref(), Some("pick feat commit"));
    }

    #[test]
    fn a_rebase_finish_names_the_branch_it_returned_to() {
        let got = op("rebase (finish): returning to refs/heads/feature");
        assert_eq!(got.kind, Kind::Rebase);
        assert_eq!(got.title, "Rebase");
        assert_eq!(got.detail.as_deref(), Some("returning to feature"));
    }

    #[test]
    fn a_merge_names_the_branch_and_its_message() {
        let got = op("merge feature: Merge made by the 'ort' strategy.");
        assert_eq!(got.kind, Kind::Merge);
        assert_eq!(got.title, "Merge feature");
        assert_eq!(
            got.detail.as_deref(),
            Some("Merge made by the 'ort' strategy.")
        );
    }

    #[test]
    fn a_pull_is_titled_pull_with_its_result() {
        let got = op("pull: Fast-forward");
        assert_eq!(got.kind, Kind::Pull);
        assert_eq!(got.title, "Pull");
        assert_eq!(got.detail.as_deref(), Some("Fast-forward"));
    }

    #[test]
    fn a_cherry_pick_is_titled_cherry_pick() {
        let got = op("cherry-pick: feat commit");
        assert_eq!(got.kind, Kind::CherryPick);
        assert_eq!(got.title, "Cherry-pick");
        assert_eq!(got.detail.as_deref(), Some("feat commit"));
        let committed = op("commit (cherry-pick): feat commit");
        assert_eq!(committed.kind, Kind::CherryPick);
        assert_eq!(committed.title, "Cherry-pick");
        assert_eq!(committed.detail.as_deref(), Some("feat commit"));
    }

    #[test]
    fn a_full_sha_in_a_checkout_or_rebase_is_shortened() {
        let sha = "106679a9b3551b10d5da4f66ec9c19a6c4b50e4a";
        let checkout = op(&format!("checkout: moving from main to {sha}"));
        assert_eq!(checkout.title, "Checkout 106679a");
        let rebase = op(&format!("rebase (start): checkout {sha}"));
        assert_eq!(rebase.title, "Rebase onto 106679a");
        let reset = op(&format!("reset: moving to {sha}"));
        assert_eq!(reset.detail.as_deref(), Some("106679a"));
    }

    #[test]
    fn a_revert_is_titled_revert() {
        let got = op("revert: Revert \"feat commit\"");
        assert_eq!(got.kind, Kind::Revert);
        assert_eq!(got.title, "Revert");
        assert_eq!(got.detail.as_deref(), Some("Revert \"feat commit\""));
    }

    #[test]
    fn our_own_undo_and_redo_are_undo_operations() {
        let undo = op(UNDO_MESSAGE);
        assert_eq!(undo.kind, Kind::Undo);
        assert_eq!(undo.title, "Undo");
        assert_eq!(undo.detail, None);
        let redo = op(REDO_MESSAGE);
        assert_eq!(redo.kind, Kind::Undo);
        assert_eq!(redo.title, "Redo");
    }

    #[test]
    fn an_unknown_message_is_other_with_the_raw_message_as_detail() {
        let got = op("Branch: renamed refs/heads/a to refs/heads/b");
        assert_eq!(got.kind, Kind::Other);
        assert_eq!(got.title, "Other");
        assert_eq!(
            got.detail.as_deref(),
            Some("Branch: renamed refs/heads/a to refs/heads/b")
        );
        assert_eq!(op("").detail, None);
    }

    #[test]
    fn desks_follow_checkouts_from_newest_to_oldest() {
        let entries = vec![
            entry("commit: after feature"),
            entry("checkout: moving from main to feature"),
            entry("commit: on main"),
        ];
        assert_eq!(
            desks(&entries, Some("feature")),
            vec![
                Some("feature".into()),
                Some("feature".into()),
                Some("main".into())
            ]
        );
        // A detached checkout has no branch; the older side keeps `from`.
        let detached = vec![
            entry("commit: detached"),
            entry("checkout: moving from main to abc1234"),
            entry("commit: on main"),
        ];
        assert_eq!(
            desks(&detached, None),
            vec![None, None, Some("main".into())]
        );
    }

    #[test]
    fn a_branch_named_like_a_sha_is_treated_as_detached() {
        // `branch_name` guesses detached from seven or more hex characters, so
        // a real branch called `deadbeef` gets no desk and its checkout reads
        // as a detached one. Pinned here so the heuristic cannot drift unseen.
        assert_eq!(branch_name("deadbeef"), None);
        assert_eq!(branch_name("feature"), Some("feature"));
        assert_eq!(branch_name("abc1234"), None);
        assert_eq!(
            branch_name("abc123"),
            Some("abc123"),
            "six hex digits is not a sha guess"
        );
        let entries = vec![
            entry("commit: on the oddly named branch"),
            entry("checkout: moving from main to deadbeef"),
            entry("commit: on main"),
        ];
        assert_eq!(
            desks(&entries, Some("deadbeef")),
            vec![None, None, Some("main".into())]
        );
    }

    #[test]
    fn a_checkout_without_a_destination_still_classifies_and_keeps_the_remainder() {
        let got = op("checkout: moving from main");
        assert_eq!(got.kind, Kind::Checkout);
        assert_eq!(got.title, "Checkout");
        assert_eq!(got.detail.as_deref(), Some("main"));
    }

    #[test]
    fn rows_chain_each_entry_to_the_one_before_it_and_carry_its_desk() {
        let entries = vec![
            ReflogEntry {
                commit: "abc1234".into(),
                selector: "HEAD@{0}".into(),
                message: "commit: second".into(),
                time: Some(10),
            },
            ReflogEntry {
                commit: "def5678".into(),
                selector: "HEAD@{1}".into(),
                message: "commit: first".into(),
                time: Some(5),
            },
        ];
        let rows = build_rows(&entries, Some("feature"));
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, Kind::Commit);
        assert_eq!(rows[0].title, "Commit");
        assert_eq!(rows[0].detail.as_deref(), Some("second"));
        assert_eq!(rows[0].time, Some(10));
        assert_eq!(rows[0].commit, "abc1234");
        assert_eq!(rows[0].old.as_deref(), Some("def5678"));
        assert_eq!(rows[0].message, "commit: second");
        assert_eq!(rows[0].desk.as_deref(), Some("feature"));
        assert_eq!(rows[1].old, None);
    }

    #[test]
    fn kind_matches_groups_operation_kinds_into_the_filter_categories() {
        assert_eq!(Filter::at(0), Filter::All);
        assert_eq!(Filter::at(5), Filter::Branches);
        assert_eq!(Filter::at(99), Filter::All);
        for kind in [
            Kind::Commit,
            Kind::Amend,
            Kind::Checkout,
            Kind::Reset,
            Kind::Rebase,
            Kind::Merge,
            Kind::Pull,
            Kind::CherryPick,
            Kind::Revert,
            Kind::Undo,
            Kind::Other,
        ] {
            assert!(kind_matches(kind, Filter::All), "{kind:?} missing from All");
        }
        for kind in [
            Kind::Commit,
            Kind::Amend,
            Kind::CherryPick,
            Kind::Revert,
            Kind::Undo,
        ] {
            assert!(kind_matches(kind, Filter::Commits), "{kind:?}");
        }
        assert!(!kind_matches(Kind::Reset, Filter::Commits));
        assert!(kind_matches(Kind::Reset, Filter::Discards));
        assert!(!kind_matches(Kind::Rebase, Filter::Discards));
        assert!(kind_matches(Kind::Rebase, Filter::Rebases));
        assert!(kind_matches(Kind::Pull, Filter::Sync));
        assert!(kind_matches(Kind::Merge, Filter::Sync));
        assert!(!kind_matches(Kind::Checkout, Filter::Sync));
        assert!(kind_matches(Kind::Checkout, Filter::Branches));
        assert!(!kind_matches(Kind::Commit, Filter::Branches));
    }

    #[test]
    fn a_query_matches_commit_old_message_or_desk_case_insensitively() {
        let entries = vec![
            named("abc1234", "commit: second"),
            named("def5678", "reset: moving to HEAD~1"),
            named("ghi9012", "checkout: moving from main to feature"),
            named("jkl3456", "commit: first on main"),
        ];
        let log = Log::new(&entries, Some("feature"));
        assert_eq!(log.visible(Filter::All, ""), vec![0, 1, 2, 3]);
        assert_eq!(log.visible(Filter::All, "FEATURE"), vec![0, 1, 2]);
        assert_eq!(log.visible(Filter::All, "MAIN"), vec![2, 3]);
        assert_eq!(log.visible(Filter::All, "DEF5678"), vec![0, 1]);
        assert_eq!(log.visible(Filter::All, "second"), vec![0]);
        assert!(log.visible(Filter::All, "nothing").is_empty());
        // A needle cannot straddle the sha field into the message beside it.
        assert!(log.visible(Filter::All, "abc1234 second").is_empty());
    }

    #[test]
    fn a_log_filters_by_category_and_query_together() {
        let entries = vec![
            named("abc1234", "commit: second"),
            named("def5678", "reset: moving to HEAD~1"),
            named("ghi9012", "checkout: moving from main to feature"),
            named("jkl3456", "commit: first on main"),
        ];
        let log = Log::new(&entries, Some("feature"));
        assert_eq!(log.visible(Filter::Commits, ""), vec![0, 3]);
        assert_eq!(log.visible(Filter::Discards, ""), vec![1]);
        assert_eq!(log.visible(Filter::Rebases, ""), Vec::<usize>::new());
        assert_eq!(log.visible(Filter::Sync, ""), Vec::<usize>::new());
        assert_eq!(log.visible(Filter::Branches, ""), vec![2]);
        assert_eq!(log.visible(Filter::Commits, "DEF5678"), vec![0]);
    }

    #[test]
    fn row_matches_applies_the_filter_and_the_query_together() {
        let entries = vec![
            named("abc1234", "commit: second"),
            named("def5678", "reset: moving to HEAD~1"),
        ];
        let rows = build_rows(&entries, Some("feature"));
        assert!(row_matches(&rows[0], Filter::Commits, "SECOND"));
        assert!(row_matches(&rows[0], Filter::Commits, ""));
        assert!(row_matches(&rows[0], Filter::All, "def5678"));
        assert!(!row_matches(&rows[0], Filter::Discards, "SECOND"));
        assert!(!row_matches(&rows[1], Filter::Commits, ""));
        assert!(row_matches(&rows[1], Filter::Discards, "feature"));
    }
}
