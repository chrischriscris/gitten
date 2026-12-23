//! Desk tabs: which worktrees the window has open, which HEAD each was last
//! looked at, and how the worktree picker arranges its rows.
//!
//! Pure and byte-true: paths are raw bytes all the way through (a checkout's
//! path is shaped by whoever created it), and the tiny line format is hand
//! rolled so nothing here needs a dependency. Missing or malformed lines are
//! skipped, never an error — losing one tab's memory is never worth a panic.

use std::cmp::Reverse;

use crate::checkouts::State;
use crate::refs::{Branch, RemoteBranch, Target};
use crate::review::By;
use crate::worktrees::Worktree;

/// One of a desk's three views — the segmented control a desk's screens
/// sit under. Window-global screens are not desks' business and have no
/// word here: a desk is never remembered onto one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeskView {
    #[default]
    Changes,
    Review,
    History,
}

impl DeskView {
    /// The word the desks file spells this view with.
    pub fn code(self) -> &'static str {
        match self {
            DeskView::Changes => "changes",
            DeskView::Review => "review",
            DeskView::History => "history",
        }
    }

    /// The view a desks-file word names, or `None` for a word this build
    /// does not know.
    pub fn from_code(code: &[u8]) -> Option<DeskView> {
        Some(match code {
            b"changes" => DeskView::Changes,
            b"review" => DeskView::Review,
            b"history" => DeskView::History,
            _ => return None,
        })
    }
}

/// Where a desk was left: its view, and inside Review the grouping its
/// rail was on. The default — Changes by Kind — is what a desk with no
/// remembered section opens on, and the absence of a stored section.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeskSection {
    pub view: DeskView,
    pub group: By,
}

/// The view a worktree opens on. Its work decides between Changes and Review:
/// uncommitted files are looked at where they can be committed, and commits
/// nobody else has, with nothing beside them, where they are read as one.
/// History is only ever asked for, so one left there opens there. `last` is
/// where it was left, all there is to go by while its `state` is not known.
pub fn view_on_opening(last: DeskView, state: Option<State>) -> DeskView {
    match (last, state) {
        (DeskView::History, _) => DeskView::History,
        (_, Some(State::Ahead(_))) => DeskView::Review,
        (_, Some(_)) => DeskView::Changes,
        (last, None) => last,
    }
}

/// The worktrees the user opened as tabs, in the order opened, plus the HEAD
/// each worktree had when the user last looked at it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Opened {
    tabs: Vec<Vec<u8>>,
    seen: Vec<(Vec<u8>, String)>,
    sections: Vec<(Vec<u8>, DeskSection)>,
    last: Option<Vec<u8>>,
}

impl Opened {
    /// The stored tabs and seen heads from the file's bytes.
    ///
    /// `open\t<path>` and `seen\t<sha>\t<path>` lines; the path is last so a
    /// tab inside it is harmless. Unknown or malformed lines are skipped.
    pub fn parse(raw: &[u8]) -> Opened {
        let mut opened = Opened::default();
        for line in raw.split(|&b| b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if let Some(path) = line.strip_prefix(b"open\t") {
                if !path.is_empty() && !opened.is_open(path) {
                    opened.tabs.push(path.to_vec());
                }
            } else if let Some(path) = line.strip_prefix(b"last\t") {
                opened.last = (!path.is_empty()).then(|| path.to_vec());
            } else if let Some(rest) = line.strip_prefix(b"seen\t") {
                let Some(split) = rest.iter().position(|&b| b == b'\t') else {
                    continue;
                };
                let (sha, path_with_tab) = rest.split_at(split);
                let path = &path_with_tab[1..];
                if sha.is_empty() || path.is_empty() {
                    continue;
                }
                let sha = String::from_utf8_lossy(sha).into_owned();
                if let Some(entry) = opened.seen.iter_mut().find(|(p, _)| p == path) {
                    entry.1 = sha;
                } else {
                    opened.seen.push((path.to_vec(), sha));
                }
            } else if let Some(rest) = line.strip_prefix(b"section\t") {
                // `section\t<view>\t<group>\t<path>`: the path is last, as
                // with `seen`, so a tab inside it is harmless. A word this
                // build does not know — a newer file's view or grouping —
                // skips the line: that desk reads as the default section.
                let Some(vtab) = rest.iter().position(|&b| b == b'\t') else {
                    continue;
                };
                let (view_code, rest) = rest.split_at(vtab);
                let Some(gtab) = rest[1..].iter().position(|&b| b == b'\t') else {
                    continue;
                };
                let (group_code, path_with_tab) = rest[1..].split_at(gtab);
                let path = &path_with_tab[1..];
                if path.is_empty() {
                    continue;
                }
                let (Some(view), Some(group)) =
                    (DeskView::from_code(view_code), By::from_code(group_code))
                else {
                    continue;
                };
                let section = DeskSection { view, group };
                if let Some(entry) = opened.sections.iter_mut().find(|(p, _)| p == path) {
                    entry.1 = section;
                } else {
                    opened.sections.push((path.to_vec(), section));
                }
            }
        }
        opened
    }

    /// The file's bytes: one `open` line per tab in order, the `last` one
    /// the window was on, then one `seen` line per remembered worktree.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for path in &self.tabs {
            out.extend_from_slice(b"open\t");
            out.extend_from_slice(path);
            out.push(b'\n');
        }
        if let Some(path) = &self.last {
            out.extend_from_slice(b"last\t");
            out.extend_from_slice(path);
            out.push(b'\n');
        }
        for (path, head) in &self.seen {
            out.extend_from_slice(b"seen\t");
            out.extend_from_slice(head.as_bytes());
            out.push(b'\t');
            out.extend_from_slice(path);
            out.push(b'\n');
        }
        for (path, section) in &self.sections {
            out.extend_from_slice(b"section\t");
            out.extend_from_slice(section.view.code().as_bytes());
            out.push(b'\t');
            out.extend_from_slice(section.group.code().as_bytes());
            out.push(b'\t');
            out.extend_from_slice(path);
            out.push(b'\n');
        }
        out
    }

    /// The section `path` was left on, or the default — Changes by Kind —
    /// when nothing was remembered for it.
    pub fn section(&self, path: &[u8]) -> DeskSection {
        self.sections
            .iter()
            .find(|(p, _)| p == path)
            .map_or(DeskSection::default(), |(_, s)| *s)
    }

    /// Remembers `path`'s section. The default section stores nothing —
    /// its absence already reads as the default — so leaving a desk on
    /// Changes by Kind forgets an older memory instead of writing one.
    /// True when the stored state changed.
    pub fn set_section(&mut self, path: &[u8], section: DeskSection) -> bool {
        let at = self.sections.iter().position(|(p, _)| p == path);
        if section == DeskSection::default() {
            return match at {
                Some(at) => {
                    self.sections.remove(at);
                    true
                }
                None => false,
            };
        }
        match at {
            Some(at) if self.sections[at].1 == section => false,
            Some(at) => {
                self.sections[at].1 = section;
                true
            }
            None => {
                self.sections.push((path.to_vec(), section));
                true
            }
        }
    }

    /// The open tab paths, in the order the tabs were opened.
    pub fn tabs(&self) -> &[Vec<u8>] {
        &self.tabs
    }

    pub fn is_open(&self, path: &[u8]) -> bool {
        self.tabs.iter().any(|p| p == path)
    }

    /// Opens `path` as a tab at the end. Opening an already open path keeps
    /// its position: a tab never jumps when you switch to it.
    pub fn open(&mut self, path: &[u8]) {
        if !path.is_empty() && !self.is_open(path) {
            self.tabs.push(path.to_vec());
        }
    }

    /// Notes that the window is on `path` and nowhere else, for a client that
    /// shows one worktree at a time: work in any of the others is then
    /// [`fresh`](Self::fresh).
    pub fn show(&mut self, path: &[u8]) {
        if !path.is_empty() {
            self.tabs = vec![path.to_vec()];
            self.visit(path);
        }
    }

    /// The tab the repository was last on: where coming back to it lands.
    pub fn last(&self) -> Option<&[u8]> {
        self.last.as_deref()
    }

    /// Notes that the window is on `path`'s tab now.
    pub fn visit(&mut self, path: &[u8]) {
        if !path.is_empty() && self.last.as_deref() != Some(path) {
            self.last = Some(path.to_vec());
        }
    }

    /// Brings the stored state in line with the listed worktrees: drops tabs
    /// and seen heads whose worktree is gone, keeps `here` open (at the
    /// front only when it was missing), and on the very first launch marks
    /// every worktree's current HEAD as already seen.
    pub fn reconcile(&mut self, worktrees: &[Worktree], here: &[u8], first_run: bool) {
        let exists = |path: &[u8]| worktrees.iter().any(|w| w.path == path);
        self.tabs.retain(|p| exists(p));
        self.seen.retain(|(p, _)| exists(p));
        self.sections.retain(|(p, _)| exists(p));
        if !here.is_empty() && !self.is_open(here) {
            self.tabs.insert(0, here.to_vec());
        }
        self.visit(here);
        if first_run {
            self.mark_seen(worktrees);
        }
    }

    /// Marks every listed non-bare worktree's current HEAD as seen.
    pub fn mark_seen(&mut self, worktrees: &[Worktree]) {
        for w in worktrees.iter().filter(|w| !w.bare) {
            self.set_seen(&w.path, w.head.clone());
        }
    }

    fn set_seen(&mut self, path: &[u8], head: String) {
        if let Some(entry) = self.seen.iter_mut().find(|(p, _)| p == path) {
            entry.1 = head;
        } else {
            self.seen.push((path.to_vec(), head));
        }
    }

    /// Worktrees with new work: not open, not bare, and whose HEAD differs
    /// from what the user last saw (or that were never seen).
    pub fn fresh<'a>(&self, worktrees: &'a [Worktree]) -> Vec<&'a Worktree> {
        worktrees
            .iter()
            .filter(|w| {
                !w.bare
                    && !self.is_open(&w.path)
                    && self
                        .seen
                        .iter()
                        .find(|(p, _)| p == &w.path)
                        .is_none_or(|(_, head)| head != &w.head)
            })
            .collect()
    }
}

/// One row of the worktree picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: Vec<u8>,
    pub name: String,
    pub ahead: Option<u32>,
    pub dirty: Option<usize>,
    /// Unix seconds of HEAD's commit, when known.
    pub when: Option<i64>,
    /// The branch has zero commits beyond trunk.
    pub contained: bool,
    /// New work since the user last looked.
    pub fresh: bool,
    pub open: bool,
}

impl Entry {
    /// Nothing here that trunk lacks: contained and clean. These rows sink
    /// to the bottom of the picker, dimmed under their own label.
    pub fn done(&self) -> bool {
        self.contained && self.dirty.unwrap_or(0) == 0
    }
}

/// Orders the picker's rows: new work first, then by most recent commit,
/// then the worktrees trunk already contains, last whatever else they are.
pub fn arrange(entries: &mut [Entry]) {
    entries.sort_by_key(|e| {
        // Done sinks even when fresh: work trunk already has is not news.
        let group = if e.done() {
            2u8
        } else if e.fresh {
            0
        } else {
            1
        };
        (group, Reverse(e.when.unwrap_or(i64::MIN)))
    });
}

/// The row's muted status line: `↑3 · 2 changed · 4h`, or `in main` for a
/// worktree whose branch is contained in trunk and clean. Parts that are
/// zero or unknown are left out.
pub fn status(e: &Entry, trunk: Option<&str>, now: i64) -> String {
    if e.done() {
        if let Some(trunk) = trunk {
            return format!("in {trunk}");
        }
    }
    let mut parts = Vec::new();
    if let Some(ahead) = e.ahead {
        if ahead > 0 {
            parts.push(crate::refs::ahead_text(ahead));
        }
    }
    if let Some(dirty) = e.dirty {
        if dirty > 0 {
            parts.push(format!("{dirty} changed"));
        }
    }
    if let Some(when) = e.when {
        if when > 0 {
            parts.push(crate::time::ago(when, now));
        }
    }
    parts.join(" · ")
}

/// Indices of the rows whose name contains `query`, case-insensitively.
pub fn filter_indices(entries: &[Entry], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    entries
        .iter()
        .enumerate()
        .filter(|(_, e)| query.is_empty() || e.name.to_lowercase().contains(&query))
        .map(|(i, _)| i)
        .collect()
}

/// The rows whose name contains `query`, case-insensitively, in order.
pub fn filter<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    filter_indices(entries, query)
        .into_iter()
        .map(|i| &entries[i])
        .collect()
}

// ---------------------------------------------------------------- branches

/// How many branch rows the picker offers at once. A repository can hold
/// hundreds of branches and the picker is a popover, not a panel: past
/// this the answer is a narrower filter, not a taller list.
pub const MAX_BRANCH_ROWS: usize = 12;

/// One branch the picker can open: a local branch checked out in place, or
/// a remote-only branch — one with no local namesake — checked out (which
/// creates its local tracking branch) or given a worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchRow {
    /// What the row shows: `feature-x`, or `origin/feature-x`.
    pub display: String,
    /// The verb target: a local name, or the remote half and branch half
    /// kept apart (a remote's name may contain a slash, so the join in
    /// `display` is never parsed back).
    pub target: Target,
    /// The worktree holding this branch, when one does — opening the row
    /// then only switches, exactly as a worktree row does.
    pub open_path: Option<Vec<u8>>,
}

impl BranchRow {
    /// The branch name alone — what a new local branch is called, and what
    /// a worktree for it is slugged from.
    pub fn branch_name(&self) -> &[u8] {
        match &self.target {
            Target::Local(name) => name.as_bytes(),
            Target::Remote { branch, .. } => branch.as_bytes(),
            Target::Detached => b"",
        }
    }

    /// Whether opening this row is only a tab switch.
    pub fn is_open(&self) -> bool {
        self.open_path.is_some()
    }
}

/// The branch rows matching `query`: locals first, in the order the
/// listing gave them, then remote-only branches — `origin`'s first, the
/// rest in listing order. An empty query matches nothing: at rest the
/// picker lists worktrees only, and branches appear once the reader
/// asks for them by name. Matching is a case-insensitive substring on
/// the display name (`origin/feature-x`) or the branch name alone, so
/// `feature` finds both halves.
pub fn branch_rows(
    local: &[Branch],
    remote: &[RemoteBranch],
    worktrees: &[Worktree],
    query: &str,
) -> Vec<BranchRow> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<BranchRow> = Vec::new();
    for branch in local {
        let display = branch.name.to_string_lossy().into_owned();
        if !matches_query(&display, branch.name.as_bytes(), &query) {
            continue;
        }
        out.push(BranchRow {
            open_path: open_path_for(worktrees, branch.name.as_bytes()),
            display,
            target: Target::Local(branch.name.clone()),
        });
        if out.len() >= MAX_BRANCH_ROWS {
            return out;
        }
    }
    // Remote-only: a local namesake already offered the branch above, and
    // checking the remote out would only be refused as taken.
    let mut remote_only: Vec<&RemoteBranch> = remote
        .iter()
        .filter(|r| {
            !local
                .iter()
                .any(|l| l.name.as_bytes() == r.branch.as_bytes())
                && matches_query(
                    &format!(
                        "{}/{}",
                        r.remote.to_string_lossy(),
                        r.branch.to_string_lossy()
                    ),
                    r.branch.as_bytes(),
                    &query,
                )
        })
        .collect();
    // `origin` first among equals, stable for the rest: it is the remote
    // a clone made, and the one a reader means by a bare branch name.
    remote_only.sort_by_key(|r| r.remote.as_bytes() != b"origin");
    for r in remote_only {
        out.push(BranchRow {
            display: format!(
                "{}/{}",
                r.remote.to_string_lossy(),
                r.branch.to_string_lossy()
            ),
            target: Target::Remote {
                remote: r.remote.clone(),
                branch: r.branch.clone(),
            },
            open_path: open_path_for(worktrees, r.branch.as_bytes()),
        });
        if out.len() >= MAX_BRANCH_ROWS {
            break;
        }
    }
    out
}

fn matches_query(display: &str, branch: &[u8], query: &str) -> bool {
    display.to_lowercase().contains(query)
        || String::from_utf8_lossy(branch)
            .to_lowercase()
            .contains(query)
}

fn open_path_for(worktrees: &[Worktree], branch: &[u8]) -> Option<Vec<u8>> {
    worktrees
        .iter()
        .find(|w| !w.bare && w.branch.as_deref() == Some(branch))
        .map(|w| w.path.clone())
}

/// The main checkout: git's own first worktree — the checkout the
/// repository was cloned into, bare entries skipped because a bare
/// repository has no working tree to check a branch out in. Every other
/// checkout is a linked worktree a reader chose to make.
pub fn main_worktree(worktrees: &[Worktree]) -> Option<&Worktree> {
    worktrees.iter().find(|w| !w.bare)
}

/// A branch name as a directory name: `agent/fix-login` becomes
/// `agent-fix-login`. Anything a path cannot blandly hold — a slash, a
/// space, a colon — becomes `-`, runs of `-` collapse, and leading or
/// trailing `-`/`.` are trimmed so the result is never a flag, a parent
/// reference or an empty name. An all-punctuation branch (git refuses
/// most, but a name like `---` through plumbing exists) slugs to ``,
/// and the caller falls back.
pub fn slug(branch: &str) -> String {
    let mut out = String::with_capacity(branch.len());
    for c in branch.chars() {
        let c = if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
            c
        } else {
            '-'
        };
        if c == '-' && out.ends_with('-') {
            continue;
        }
        out.push(c);
    }
    out.trim_matches(['-', '.']).to_string()
}

/// Where a new worktree for `branch` lives under the configured root:
/// `<dir>/<repo>/<slug>`, spelled with `/` — the root is a config string
/// and a client turns it into its own path type. `repo` is the main
/// checkout's directory name, slugged the same way, so two repositories
/// sharing a leaf name still nest under their own directory rather than
/// colliding at the root; a repo name that slugs to nothing (a root
/// checkout at `/`) falls back to `repo`.
pub fn worktree_path(dir: &str, repo: &str, branch: &str) -> String {
    let repo = slug(repo);
    let repo = if repo.is_empty() { "repo" } else { &repo };
    let branch = slug(branch);
    let branch = if branch.is_empty() { "branch" } else { &branch };
    format!("{}/{repo}/{branch}", dir.trim_end_matches('/'))
}

/// The default root new worktrees are created under, as the config
/// spells it before a client expands `~`.
pub const DEFAULT_WORKTREES_DIR: &str = "~/.gitten/worktrees";

#[cfg(test)]
mod tests {
    use super::*;

    fn wt(path: &str, head: &str, branch: Option<&str>) -> Worktree {
        Worktree {
            path: path.as_bytes().to_vec(),
            head: head.to_string(),
            branch: branch.map(|b| b.as_bytes().to_vec()),
            bare: false,
            lock: None,
            prunable: None,
        }
    }

    fn entry(name: &str, when: Option<i64>) -> Entry {
        Entry {
            path: name.as_bytes().to_vec(),
            name: name.to_string(),
            ahead: None,
            dirty: None,
            when,
            contained: false,
            fresh: false,
            open: false,
        }
    }

    #[test]
    fn a_worktree_opens_on_the_view_its_work_is_in() {
        use crate::checkouts::Uncommitted;
        use DeskView::{Changes, History, Review};
        let edited = Some(State::Edited(Uncommitted::default()));
        for last in [Changes, Review] {
            assert_eq!(view_on_opening(last, Some(State::Ahead(2))), Review);
            assert_eq!(view_on_opening(last, edited), Changes);
            assert_eq!(view_on_opening(last, Some(State::Calm)), Changes);
            assert_eq!(view_on_opening(last, None), last);
        }
        assert_eq!(view_on_opening(History, Some(State::Ahead(2))), History);
    }

    #[test]
    fn bytes_round_trip_and_paths_may_hold_tabs() {
        let mut opened = Opened::default();
        opened.open(b"/repo/a\tb");
        opened.open(b"/repo/plain");
        opened.mark_seen(&[wt("/repo/a\tb", "abc123", Some("main"))]);
        opened.visit(b"/b\tb");
        let raw = opened.to_bytes();
        assert_eq!(Opened::parse(&raw), opened);
        assert_eq!(Opened::parse(&raw).tabs()[0], b"/repo/a\tb");
    }

    #[test]
    fn sections_round_trip_per_desk_and_default_is_absent() {
        let mut opened = Opened::default();
        // Nothing remembered reads as the default section.
        assert_eq!(opened.section(b"/repo/a"), DeskSection::default());
        // Each desk remembers its own section, independently.
        assert!(opened.set_section(
            b"/repo/a",
            DeskSection {
                view: DeskView::Review,
                group: By::Topic,
            }
        ));
        assert!(opened.set_section(
            b"/repo/b",
            DeskSection {
                view: DeskView::History,
                group: By::File,
            }
        ));
        assert_eq!(opened.section(b"/repo/a").group, By::Topic);
        assert_eq!(opened.section(b"/repo/b").view, DeskView::History);
        // Setting the same section again changes nothing.
        assert!(!opened.set_section(
            b"/repo/a",
            DeskSection {
                view: DeskView::Review,
                group: By::Topic,
            }
        ));
        // The bytes carry both, and a path holding a tab survives.
        let mut opened2 = opened.clone();
        opened2.set_section(
            b"/repo/with\ttab",
            DeskSection {
                view: DeskView::Review,
                group: By::Commit,
            },
        );
        let raw = opened2.to_bytes();
        assert_eq!(Opened::parse(&raw), opened2);
        assert_eq!(
            Opened::parse(&raw).section(b"/repo/with\ttab").group,
            By::Commit
        );
        // Back to the default forgets the memory outright.
        assert!(opened.set_section(b"/repo/a", DeskSection::default()));
        assert_eq!(opened.section(b"/repo/a"), DeskSection::default());
        assert!(!opened.set_section(b"/repo/a", DeskSection::default()));
        assert_eq!(opened.sections.len(), 1);
    }

    #[test]
    fn sections_skip_unknown_words_and_old_files_still_load() {
        // An old file has no section lines at all: sections read default.
        let old = Opened::parse(b"open\t/repo/a\nseen\tabc\t/repo/a\n");
        assert_eq!(old.section(b"/repo/a"), DeskSection::default());
        // Unknown view or grouping words — a newer file's — skip their line
        // only; malformed section lines likewise.
        let raw = b"section\treview\ttopic\t/repo/a\nsection\tbogus\tkind\t/repo/b\nsection\thistory\tbogus\t/repo/c\nsection\treview\tkind\nsection\treview\tkind\t\n";
        let opened = Opened::parse(raw);
        assert_eq!(
            opened.section(b"/repo/a"),
            DeskSection {
                view: DeskView::Review,
                group: By::Topic
            }
        );
        assert_eq!(opened.section(b"/repo/b"), DeskSection::default());
        assert_eq!(opened.section(b"/repo/c"), DeskSection::default());
        assert_eq!(opened.sections.len(), 1);
    }

    #[test]
    fn reconcile_forgets_the_sections_of_gone_worktrees() {
        let trees = vec![wt("/repo", "111", Some("main"))];
        let mut opened = Opened::default();
        opened.set_section(
            b"/repo",
            DeskSection {
                view: DeskView::Review,
                group: By::File,
            },
        );
        opened.set_section(
            b"/repo/gone",
            DeskSection {
                view: DeskView::History,
                group: By::Kind,
            },
        );
        opened.reconcile(&trees, b"/repo", false);
        assert_eq!(opened.sections.len(), 1);
        assert_eq!(opened.section(b"/repo").view, DeskView::Review);
        assert_eq!(opened.section(b"/repo/gone"), DeskSection::default());
    }

    #[test]
    fn malformed_and_unknown_lines_are_skipped() {
        let raw = b"open\t/a\nunknown\thing\nseen\tnoseparator\nseen\tdeadbeef\nopen\t\nseen\t\tabc\nseen\tabc\t/b\n";
        let opened = Opened::parse(raw);
        assert_eq!(opened.tabs(), &[b"/a".to_vec()]);
        assert_eq!(opened.seen, vec![(b"/b".to_vec(), "abc".to_string())]);
    }

    #[test]
    fn work_in_every_worktree_but_the_one_shown_is_fresh() {
        let mut opened = Opened::default();
        let mut trees = [wt("/a", "1", Some("a")), wt("/b", "2", Some("b"))];
        opened.mark_seen(&trees);
        opened.show(b"/a");
        opened.show(b"/b");
        for t in &mut trees {
            t.head = "3".into();
        }
        let fresh: Vec<_> = opened
            .fresh(&trees)
            .iter()
            .map(|w| w.path.clone())
            .collect();
        assert_eq!(fresh, [b"/a".to_vec()]);
        assert_eq!(opened.last(), Some(b"/b".as_slice()));
    }

    #[test]
    fn reconcile_drops_missing_keeps_here_open_and_marks_first_run_seen() {
        let trees = vec![
            wt("/repo", "111", Some("main")),
            wt("/repo/one", "222", Some("one")),
        ];
        let mut opened = Opened::default();
        opened.open(b"/repo/gone");
        opened.mark_seen(&[wt("/repo/gone", "333", Some("gone"))]);
        opened.reconcile(&trees, b"/repo/one", true);
        assert_eq!(opened.tabs(), &[b"/repo/one".to_vec()]);
        assert!(opened.fresh(&trees).is_empty(), "first run seen everything");
        assert!(opened.seen.iter().all(|(p, _)| p != b"/repo/gone"));

        // A second run with nothing new is idempotent; a fresh launch with
        // no remembered seen heads still treats `here` as open and leaves
        // the other worktrees fresh.
        let mut opened = Opened::default();
        opened.reconcile(&trees, b"/repo", false);
        assert_eq!(opened.tabs(), &[b"/repo".to_vec()]);
        let fresh: Vec<_> = opened
            .fresh(&trees)
            .into_iter()
            .map(|w| w.path.as_slice())
            .collect();
        assert_eq!(fresh, vec![b"/repo/one".as_slice()]);
    }

    #[test]
    fn fresh_is_unopened_non_bare_and_head_changed() {
        let trees = vec![
            wt("/repo", "new-main", Some("main")),
            wt("/repo/one", "changed", Some("one")),
            wt("/repo/two", "same", Some("two")),
        ];
        let mut opened = Opened::default();
        opened.seen.push((b"/repo".to_vec(), "old-main".into()));
        opened.seen.push((b"/repo/one".to_vec(), "changed".into()));
        opened.seen.push((b"/repo/two".to_vec(), "same".into()));
        let fresh: Vec<_> = opened
            .fresh(&trees)
            .into_iter()
            .map(|w| w.path.as_slice())
            .collect();
        assert_eq!(fresh, vec![b"/repo".as_slice()]);
        opened.open(b"/repo");
        assert!(opened.fresh(&trees).is_empty());
        opened.mark_seen(&trees);
        assert!(opened.fresh(&trees).is_empty());
    }

    #[test]
    fn arrange_puts_fresh_first_then_recent_then_contained() {
        let mut rows = vec![
            entry("contained", Some(900)),
            entry("old", Some(100)),
            entry("fresh", Some(50)),
            entry("recent", Some(500)),
        ];
        rows[0].contained = true;
        rows[2].fresh = true;
        arrange(&mut rows);
        let names: Vec<_> = rows.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["fresh", "recent", "old", "contained"]);

        // Contained but with uncommitted work is not done: it stays up top.
        rows[3].dirty = Some(1);
        arrange(&mut rows);
        assert_eq!(rows[1].name, "contained");

        // Fresh does not lift a done row out of the bottom group.
        rows.iter_mut().for_each(|e| e.dirty = None);
        rows.iter_mut()
            .find(|e| e.name == "contained")
            .unwrap()
            .fresh = true;
        arrange(&mut rows);
        assert_eq!(rows.last().unwrap().name, "contained");
    }

    #[test]
    fn status_spells_ahead_dirty_age_or_in_trunk() {
        let now = 1_700_000_000;
        let mut e = entry("x", Some(now - 4 * 3600));
        e.ahead = Some(3);
        e.dirty = Some(2);
        assert_eq!(status(&e, Some("main"), now), "↑3 · 2 changed · 4h");

        e.ahead = Some(0);
        e.dirty = Some(0);
        assert_eq!(status(&e, Some("main"), now), "4h");
        e.contained = true;
        e.when = None;
        assert_eq!(status(&e, Some("main"), now), "in main");
        e.contained = false;
        assert_eq!(status(&e, Some("main"), now), "");
    }

    #[test]
    fn filter_is_a_case_insensitive_substring_on_the_name() {
        let mut rows = vec![entry("main", None), entry("Agent/Fix-Login", None)];
        rows[1].path = b"/agent".to_vec();
        assert_eq!(filter(&rows, "fIx").len(), 1);
        assert_eq!(filter(&rows, "FIX")[0].name, "Agent/Fix-Login");
        assert_eq!(filter(&rows, "").len(), 2);
        assert_eq!(filter_indices(&rows, "nope"), Vec::<usize>::new());
        assert_eq!(filter_indices(&rows, "main"), vec![0]);
    }

    fn local(name: &str) -> Branch {
        Branch {
            name: crate::refs::RefName::from(name),
            commit: String::new(),
            upstream: None,
            head: false,
        }
    }

    fn remote(remote: &str, branch: &str) -> RemoteBranch {
        RemoteBranch {
            remote: crate::refs::RefName::from(remote),
            branch: crate::refs::RefName::from(branch),
            commit: String::new(),
        }
    }

    #[test]
    fn branch_rows_are_empty_at_rest_and_locals_come_before_remote_only() {
        let local = vec![local("main"), local("feature-local")];
        let remote = vec![
            remote("upstream", "feature-up"),
            remote("origin", "feature-x"),
            remote("origin", "main"), // local namesake: not remote-only
        ];
        let trees = vec![wt("/repo", "h", Some("main"))];
        assert!(branch_rows(&local, &remote, &trees, "").is_empty());
        assert!(branch_rows(&local, &remote, &trees, "  ").is_empty());
        let rows = branch_rows(&local, &remote, &trees, "FEATURE");
        let shown: Vec<_> = rows.iter().map(|r| r.display.as_str()).collect();
        // Locals first, then origin's remote-only before upstream's,
        // whatever the listing order was.
        assert_eq!(
            shown,
            vec!["feature-local", "origin/feature-x", "upstream/feature-up"]
        );
        assert_eq!(rows[1].branch_name(), b"feature-x");
        assert!(!rows[0].is_open());
        // `origin/` in the query matches the display spelling.
        let rows = branch_rows(&local, &remote, &trees, "origin/feature");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].display, "origin/feature-x");
    }

    #[test]
    fn a_branch_held_by_a_worktree_is_open_at_that_path() {
        let local = vec![local("main"), local("held")];
        let trees = vec![
            wt("/repo", "h", Some("main")),
            wt("/elsewhere", "h2", Some("held")),
        ];
        let rows = branch_rows(&local, &[], &trees, "held");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].is_open());
        assert_eq!(rows[0].open_path.as_deref(), Some(b"/elsewhere".as_slice()));
    }

    #[test]
    fn branch_rows_cap_at_the_picker_limit() {
        let local: Vec<_> = (0..30).map(|i| local(&format!("topic-{i}"))).collect();
        let rows = branch_rows(&local, &[], &[], "topic");
        assert_eq!(rows.len(), MAX_BRANCH_ROWS);
    }

    #[test]
    fn the_main_worktree_is_the_first_non_bare_checkout() {
        let trees = vec![
            wt("/srv/repo.git", "h", None),
            wt("/repo", "h", Some("main")),
            wt("/repo/linked", "h", Some("x")),
        ];
        // The bare listing entry is not a checkout anything can happen in.
        let mut trees = trees;
        trees[0].bare = true;
        assert_eq!(main_worktree(&trees).unwrap().path, b"/repo");
        assert!(main_worktree(&[]).is_none());
    }

    #[test]
    fn slugs_and_worktree_paths_are_plain_directory_names() {
        assert_eq!(slug("agent/fix-login"), "agent-fix-login");
        assert_eq!(slug("feat: a b/c"), "feat-a-b-c");
        assert_eq!(slug("../escape"), "escape");
        assert_eq!(slug("---"), "");
        assert_eq!(slug("release_1.2"), "release_1.2");
        assert_eq!(
            worktree_path("~/.gitten/worktrees", "gitten", "agent/fix"),
            "~/.gitten/worktrees/gitten/agent-fix"
        );
        assert_eq!(
            worktree_path("/tmp/wt/", "my repo", "pr/7"),
            "/tmp/wt/my-repo/pr-7"
        );
        assert_eq!(worktree_path("/wt", "/", "x"), "/wt/repo/x");
    }
}
