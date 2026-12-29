//! Review classification: what kind of change each hunk of a branch is.
//!
//! A branch read against its trunk is a pile of hunks, and most of the work
//! before reading a line is triage by shape: code that only moved, files
//! renamed by one consistent identifier swap, lockfiles and generated trees,
//! and what is actually left to review. Every rule here is pure inspection of
//! the loaded diffs and the reviewed set — no I/O, no drawing — so it lives
//! once in `core` and every client groups and labels the same way.

use std::collections::{HashMap, HashSet};

use crate::tree::Counts;
use crate::{DiffLine, FileDiff, Hunk, LineKind};

/// A hunk's identity across reloads: its file, header and optional commit.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HunkId {
    pub path: String,
    pub header: String,
    pub commit: Option<String>,
}

/// What one mark in a review covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum Unit {
    #[default]
    Hunk,
    File,
}

impl Unit {
    /// Every value, in the order a picker lists them.
    pub const ALL: [Unit; 2] = [Unit::Hunk, Unit::File];

    /// The name `gitten.toml` uses, which is also the noun for one of them.
    pub fn name(self) -> &'static str {
        match self {
            Unit::Hunk => "hunk",
            Unit::File => "file",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|unit| unit.name() == name)
    }
}

/// The one group a hunk belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Moved,
    Renamed,
    Generated,
    Reviewed,
    Unreviewed,
}

/// The order groups are drawn in: work first, then the special kinds, then
/// what is done.
pub const DISPLAY_ORDER: [Kind; 5] = [
    Kind::Unreviewed,
    Kind::Moved,
    Kind::Renamed,
    Kind::Generated,
    Kind::Reviewed,
];

impl Kind {
    /// The stable name for keys and URLs.
    pub fn slug(self) -> &'static str {
        match self {
            Kind::Moved => "moved",
            Kind::Renamed => "renamed",
            Kind::Generated => "generated",
            Kind::Reviewed => "reviewed",
            Kind::Unreviewed => "unreviewed",
        }
    }

    /// The group's heading in a review rail.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Moved => "Moved, unchanged",
            Kind::Renamed => "Renamed",
            Kind::Generated => "Generated",
            Kind::Reviewed => "Reviewed",
            Kind::Unreviewed => "Unreviewed",
        }
    }

    /// The short tag a hunk's card carries, in the same spelling every client
    /// uses. The ink is a client's choice.
    pub fn tag(self) -> &'static str {
        match self {
            Kind::Moved => "moved",
            Kind::Renamed => "renamed",
            Kind::Generated => "generated",
            Kind::Reviewed => "reviewed",
            Kind::Unreviewed => "unreviewed",
        }
    }
}

/// One classified hunk, ready to group or draw.
#[derive(Clone, Debug)]
pub struct HunkItem {
    /// Stable position across the loaded diff.
    pub index: usize,
    pub id: HunkId,
    pub kind: Kind,
    /// The file's current path, for display.
    pub path: String,
    pub header: String,
    pub lines: Vec<DiffLine>,
    /// First and last line numbers the card names.
    pub line_start: u32,
    pub line_end: u32,
    pub added: usize,
    pub removed: usize,
    /// `fn x 88 → 118`, or `old → new` for a renamed file or identifier.
    pub detail: Option<String>,
}

/// How the left rail groups the hunks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum By {
    #[default]
    Kind,
    File,
    Commit,
    Topic,
}

impl By {
    /// Whether a marked hunk stays in its group. Only Kind view moves it to
    /// Reviewed; a file, commit or topic is still where the hunk belongs.
    pub fn stays_on_mark(self) -> bool {
        !matches!(self, By::Kind)
    }

    /// The word the desks file spells this grouping with (see
    /// [`crate::desks::DeskSection`]).
    pub fn code(self) -> &'static str {
        match self {
            By::Kind => "kind",
            By::File => "file",
            By::Commit => "commit",
            By::Topic => "topic",
        }
    }

    /// The grouping a desks-file word names, or `None` for a word this
    /// build does not know — a newer file's, say, which loads as the
    /// default grouping rather than failing the whole file.
    pub fn from_code(code: &[u8]) -> Option<By> {
        Some(match code {
            b"kind" => By::Kind,
            b"file" => By::File,
            b"commit" => By::Commit,
            b"topic" => By::Topic,
            _ => return None,
        })
    }
}

/// What a group is: one kind of change, one file, one commit or one topic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GroupKey {
    Kind(Kind),
    File(String),
    Commit { sha: String, subject: String },
    Topic { index: Option<usize>, title: String },
}

#[derive(Clone, Debug)]
pub struct Group {
    pub key: GroupKey,
    pub items: Vec<HunkItem>,
}

impl Group {
    /// The kind a kind-group stands for, `None` for other groupings.
    pub fn kind(&self) -> Option<Kind> {
        match self.key {
            GroupKey::Kind(kind) => Some(kind),
            GroupKey::File(_) | GroupKey::Commit { .. } | GroupKey::Topic { .. } => None,
        }
    }
}

/// One commit of the branch and what it changed on its own: the input to
/// [`by_commit`]. Merge commits are left out by the caller.
pub struct CommitDiff {
    pub sha: String,
    pub subject: String,
    pub files: Vec<FileDiff>,
}

/// One group per commit, in the order given, holding that commit's own hunks
/// in diff order. Each id carries the commit, so a hunk marked here is marked
/// here only; indices run across every group.
pub fn by_commit(commits: &[CommitDiff], reviewed: &HashSet<HunkId>) -> Vec<Group> {
    let mut index = 0;
    let mut groups = Vec::new();
    for commit in commits {
        let mut items: Vec<_> = classify_in(&commit.files, reviewed, Some(&commit.sha))
            .into_iter()
            .flat_map(|group| group.items)
            .collect();
        if items.is_empty() {
            continue;
        }
        items.sort_unstable_by_key(|item| item.index);
        for item in &mut items {
            item.index = index;
            index += 1;
        }
        groups.push(Group {
            key: GroupKey::Commit {
                sha: commit.sha.clone(),
                subject: commit.subject.clone(),
            },
            items,
        });
    }
    groups
}

/// The first topic naming either side of a rename owns the whole file.
pub fn by_topic(groups: Vec<Group>, topics: &[crate::topics::Topic]) -> Vec<Group> {
    let mut owners = crate::FxHashMap::default();
    let mut out: Vec<_> = topics
        .iter()
        .enumerate()
        .map(|(i, t)| {
            for path in &t.paths {
                owners.entry(path.as_str()).or_insert(i);
            }
            Group {
                key: GroupKey::Topic {
                    index: Some(i),
                    title: t.title.clone(),
                },
                items: vec![],
            }
        })
        .collect();
    out.push(Group {
        key: GroupKey::Topic {
            index: None,
            title: "Not in a topic".into(),
        },
        items: vec![],
    });
    for item in groups.into_iter().flat_map(|g| g.items) {
        let path = item.id.path.as_str();
        let mut owner = owners.get(path).copied().unwrap_or(topics.len());
        if let Some((old, new)) = split_rename_path(path) {
            for side in [old, new] {
                if let Some(&i) = owners.get(side) {
                    owner = owner.min(i)
                }
            }
        }
        out[owner].items.push(item);
    }
    out.retain(|g| !g.items.is_empty());
    for g in &mut out {
        g.items.sort_by_key(|i| i.index)
    }
    out
}

/// How far a review got, counted in `unit`s. A file is done once every hunk
/// it has is, whichever groups they are in.
pub fn progress(groups: &[Group], reviewed: &HashSet<HunkId>, unit: Unit) -> Counts {
    let items = groups.iter().flat_map(|g| &g.items);
    let done = |item: &HunkItem| reviewed.contains(&item.id);
    match unit {
        Unit::Hunk => items.fold(Counts::default(), |sum, item| Counts {
            total: sum.total + 1,
            done: sum.done + usize::from(done(item)),
        }),
        Unit::File => {
            let mut files: HashMap<(&str, Option<&str>), bool> = HashMap::new();
            for item in items {
                let file = (item.id.path.as_str(), item.id.commit.as_deref());
                *files.entry(file).or_insert(true) &= done(item);
            }
            Counts {
                total: files.len(),
                done: files.values().filter(|done| **done).count(),
            }
        }
    }
}

/// The classified hunks again, one group per file in diff order. Each hunk
/// keeps its kind, so its card still says moved or renamed.
pub fn by_file(groups: Vec<Group>) -> Vec<Group> {
    let mut items: Vec<HunkItem> = groups.into_iter().flat_map(|g| g.items).collect();
    items.sort_by_key(|item| item.index);
    let mut out: Vec<Group> = Vec::new();
    for item in items {
        match out.last_mut() {
            Some(group) if group.key == GroupKey::File(item.path.clone()) => group.items.push(item),
            _ => out.push(Group {
                key: GroupKey::File(item.path.clone()),
                items: vec![item],
            }),
        }
    }
    out
}

// ---------------------------------------------------------------- the rules

/// The separator between old and new in a pair label: `old → new`.
///
/// `gitten-git`'s `Pair::label` builds the label from this glyph and
/// [`split_rename_path`] takes it apart, so both sides name the same bytes.
pub const RENAME_SEPARATOR: &str = " → ";

/// Splits a pair label (`old → new`) into its two paths.
pub fn split_rename_path(path: &str) -> Option<(&str, &str)> {
    path.split_once(RENAME_SEPARATOR)
}

/// Whether a rename detail is a single identifier (`row_height → height_of`),
/// not a pair of file paths.
pub fn is_one_identifier(detail: &str) -> bool {
    let Some((old, new)) = split_rename_path(detail) else {
        return false;
    };
    let ident = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    };
    ident(old) && ident(new)
}

/// File names that are machine-written wherever they sit, visible data so a
/// client can name them rather than spell the list a second time.
pub const GENERATED_NAMES: &[&str] = &["Cargo.lock", "package-lock.json", "bun.lock"];

/// A lockfile, or anything under a `generated/` directory. Either half of a
/// rename counts, because moving a generated file is still generated churn.
pub fn is_generated_path(path: &str) -> bool {
    let check = |part: &str| {
        let name = part.rsplit('/').next().unwrap_or(part);
        if GENERATED_NAMES.contains(&name) || name.ends_with(".lock") {
            return true;
        }
        part.split('/').any(|segment| segment == "generated")
    };
    path.split(RENAME_SEPARATOR).any(check)
}

/// Whether every changed line of a hunk moved rather than changed, and there
/// was at least one. A hunk with no changed lines is not a move.
fn all_changed_moved(hunk: &Hunk) -> bool {
    let mut changed = 0;
    for line in &hunk.lines {
        if matches!(line.kind, LineKind::Added | LineKind::Removed) {
            changed += 1;
            if !line.moved {
                return false;
            }
        }
    }
    changed > 0
}

/// The one differing whitespace word between two lines, if exactly one
/// changed, cut down to the part that differs: `foo(x),` against `bar(x),`
/// is `foo` → `bar`.
fn one_word_change(old: &str, new: &str) -> Option<(String, String)> {
    let old_words: Vec<&str> = old.split_whitespace().collect();
    let new_words: Vec<&str> = new.split_whitespace().collect();
    if old_words.len() != new_words.len() {
        return None;
    }
    let mut found = None;
    for (a, b) in old_words.iter().zip(new_words.iter()) {
        if a != b {
            if found.is_some() {
                return None;
            }
            found = Some(differing_core(a, b));
        }
    }
    found
}

/// Two tokens with their common prefix and suffix taken off.
fn differing_core(a: &str, b: &str) -> (String, String) {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut start = 0;
    while start < a.len() && start < b.len() && a[start] == b[start] {
        start += 1;
    }
    let mut end = 0;
    while end < a.len() - start
        && end < b.len() - start
        && a[a.len() - 1 - end] == b[b.len() - 1 - end]
    {
        end += 1;
    }
    let core = |v: &[char]| v[start..v.len() - end].iter().collect::<String>();
    (core(&a), core(&b))
}

/// A name, not a value: letters, digits, `_` and `-`, starting with a
/// letter or `_`. `30` → `60` is a change of behaviour and stays in review.
fn is_identifier(word: &str) -> bool {
    let mut chars = word.chars();
    matches!(chars.next(), Some(c) if c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

/// The identifier swap a hunk makes on every changed line, if it makes
/// exactly one. Not yet a rename: [`classify`] also wants the same swap in
/// more than one hunk, because a single `enabled` → `disabled` is a change
/// of meaning that happens to be one word.
fn rename_pass(hunk: &Hunk) -> Option<(String, String)> {
    let mut removed: Vec<&str> = Vec::new();
    let mut added: Vec<&str> = Vec::new();
    for line in &hunk.lines {
        match line.kind {
            LineKind::Removed => removed.push(&line.text),
            LineKind::Added => added.push(&line.text),
            LineKind::Context => {}
        }
    }
    if removed.is_empty() || removed.len() != added.len() {
        return None;
    }
    let mut swap: Option<(String, String)> = None;
    for (old, new) in removed.iter().zip(added.iter()) {
        let pair = one_word_change(old, new)?;
        if !is_identifier(&pair.0) || !is_identifier(&pair.1) {
            return None;
        }
        match &swap {
            None => swap = Some(pair),
            Some(existing) if existing != &pair => return None,
            _ => {}
        }
    }
    swap
}

/// The least number of hunks a swap must appear in to read as a rename.
pub const RENAME_MIN_HUNKS: usize = 2;

/// A hunk header's four numbers: old side start and count, new side start and
/// count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Coords {
    old_start: u32,
    old_count: u32,
    new_start: u32,
    new_count: u32,
}

/// `12,7` -> `(12, 7)`; a bare `12` is one line. `None` on anything else, so
/// a malformed header falls back rather than guessing a range.
fn parse_range(text: &str) -> Option<(u32, u32)> {
    let mut parts = text.split(',');
    let start = parts.next()?.parse().ok()?;
    let count = match parts.next() {
        Some(count) => count.parse().ok()?,
        None => 1,
    };
    Some((start, count))
}

/// The old and new coordinates a hunk header names, or `None` when either
/// side is missing or unreadable.
///
/// The starts come from the crate's one header parser; only the `,count` half
/// is read here, through [`parse_range`].
fn hunk_coords(header: &str) -> Option<Coords> {
    let (old_start, new_start) = crate::parse_hunk_header(header);
    let (coords, _) = crate::hunk_parts(header);
    let count = |prefix: char| {
        coords.split_whitespace().find_map(|token| {
            let rest = token.strip_prefix(prefix)?;
            parse_range(rest).map(|(_, count)| count)
        })
    };
    Some(Coords {
        old_start,
        old_count: count('-')?,
        new_start,
        new_count: count('+')?,
    })
}

/// `fn x 88 → 118`, where a moved hunk landed: the code git names after the
/// coordinates, then the old-to-new start line. `None` when the start line
/// did not move or the header cannot be read.
fn moved_detail(header: &str) -> Option<String> {
    let coords = hunk_coords(header)?;
    if coords.old_start == coords.new_start {
        return None;
    }
    let (_, tail) = crate::hunk_parts(header);
    let tail = tail.trim().trim_end_matches('{').trim_end();
    let span = format!("{} → {}", coords.old_start, coords.new_start);
    if tail.is_empty() {
        Some(span)
    } else {
        Some(format!("{tail} {span}"))
    }
}

/// The first and last line numbers a hunk covers, preferring the new side
/// unless it is a pure deletion, and falling back to the line numbers the
/// lines themselves carry for a hand-made or odd hunk.
fn line_range(header: &str, hunk: &Hunk) -> (u32, u32) {
    if let Some(coords) = hunk_coords(header) {
        let (start, count) = if coords.new_count > 0 {
            (coords.new_start, coords.new_count)
        } else {
            (coords.old_start, coords.old_count)
        };
        if count > 1 {
            return (start, start + count - 1);
        }
        if count == 1 {
            return (start, start);
        }
    }
    // Fallback for a hand-made or odd hunk: take the line numbers present.
    let numbers: Vec<u32> = hunk
        .lines
        .iter()
        .filter_map(|line| line.new_no.or(line.old_no))
        .collect();
    match (numbers.first(), numbers.last()) {
        (Some(first), Some(last)) => (*first, *last),
        _ => (0, 0),
    }
}

/// Classifies every hunk (and a rename with no content hunks) into exactly one
/// group. Kind-specific groups win over the reviewed state.
pub fn classify(files: &[FileDiff], reviewed: &HashSet<HunkId>) -> Vec<Group> {
    classify_in(files, reviewed, None)
}

fn classify_in(files: &[FileDiff], reviewed: &HashSet<HunkId>, commit: Option<&str>) -> Vec<Group> {
    let mut buckets: Vec<Vec<HunkItem>> = vec![Vec::new(); DISPLAY_ORDER.len()];
    let mut index = 0usize;
    let mut swaps: HashMap<(String, String), usize> = Default::default();
    for hunk in files.iter().flat_map(|f| &f.hunks) {
        if let Some(swap) = rename_pass(hunk) {
            *swaps.entry(swap).or_default() += 1;
        }
    }

    for file in files {
        let (old_path, display_path) = match split_rename_path(&file.path) {
            Some((old, new)) => (Some(old), new.to_string()),
            None => (None, file.path.clone()),
        };
        if file.hunks.is_empty() {
            // A picture, a mode, a rename: no line to show, and still a
            // change somebody has to see.
            let id = HunkId {
                commit: commit.map(str::to_owned),
                path: file.path.clone(),
                header: String::new(),
            };
            let kind = if old_path.is_some() {
                Kind::Renamed
            } else if is_generated_path(&file.path) {
                Kind::Generated
            } else if reviewed.contains(&id) {
                Kind::Reviewed
            } else {
                Kind::Unreviewed
            };
            let detail = old_path.map(|old| format!("{old}{RENAME_SEPARATOR}{display_path}"));
            let item = HunkItem {
                index,
                id,
                kind,
                path: display_path,
                header: String::new(),
                lines: Vec::new(),
                line_start: 0,
                line_end: 0,
                added: 0,
                removed: 0,
                detail,
            };
            buckets[kind_slot(kind)].push(item);
            index += 1;
            continue;
        }
        for hunk in &file.hunks {
            let id = HunkId {
                commit: commit.map(str::to_owned),
                path: file.path.clone(),
                header: hunk.header.clone(),
            };
            let rename = rename_pass(hunk)
                .filter(|swap| swaps.get(swap).copied().unwrap_or(0) >= RENAME_MIN_HUNKS);
            let kind = if all_changed_moved(hunk) {
                Kind::Moved
            } else if rename.is_some() {
                Kind::Renamed
            } else if is_generated_path(&file.path) {
                Kind::Generated
            } else if reviewed.contains(&id) {
                Kind::Reviewed
            } else {
                Kind::Unreviewed
            };
            let detail = match kind {
                Kind::Moved => moved_detail(&hunk.header),
                Kind::Renamed => rename
                    .as_ref()
                    .map(|(old, new)| format!("{old}{RENAME_SEPARATOR}{new}"))
                    .or_else(|| {
                        old_path.map(|old| format!("{old}{RENAME_SEPARATOR}{display_path}"))
                    }),
                _ => None,
            };
            let mut added = 0;
            let mut removed = 0;
            for line in &hunk.lines {
                match line.kind {
                    LineKind::Added => added += 1,
                    LineKind::Removed => removed += 1,
                    LineKind::Context => {}
                }
            }
            let (line_start, line_end) = line_range(&hunk.header, hunk);
            let item = HunkItem {
                index,
                id,
                kind,
                path: display_path.clone(),
                header: hunk.header.clone(),
                lines: hunk.lines.clone(),
                line_start,
                line_end,
                added,
                removed,
                detail,
            };
            let slot = kind_slot(kind);
            buckets[slot].push(item);
            index += 1;
        }
    }

    let mut groups = Vec::new();
    for slot in 0..DISPLAY_ORDER.len() {
        if !buckets[slot].is_empty() {
            groups.push(Group {
                key: GroupKey::Kind(DISPLAY_ORDER[slot]),
                items: std::mem::take(&mut buckets[slot]),
            });
        }
    }
    groups
}

fn kind_slot(kind: Kind) -> usize {
    DISPLAY_ORDER
        .iter()
        .position(|candidate| *candidate == kind)
        .unwrap_or(DISPLAY_ORDER.len() - 1)
}

// -------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn line(kind: LineKind, text: &str, moved: bool) -> DiffLine {
        DiffLine {
            kind,
            old_no: None,
            new_no: None,
            text: Arc::from(text),
            moved,
        }
    }

    fn hunk(header: &str, lines: Vec<DiffLine>) -> Hunk {
        Hunk {
            header: header.to_string(),
            lines,
        }
    }

    fn file(path: &str, hunks: Vec<Hunk>) -> FileDiff {
        FileDiff {
            path: path.to_string(),
            hunks,
        }
    }

    fn kinds(groups: &[Group]) -> Vec<(Kind, usize)> {
        groups
            .iter()
            .map(|g| (g.kind().expect("grouped by kind"), g.items.len()))
            .collect()
    }

    #[test]
    fn moved_only_when_every_changed_line_moved() {
        let h = hunk(
            "@@ -1,2 +10,2 @@",
            vec![
                line(LineKind::Removed, "let a = 1;", true),
                line(LineKind::Removed, "let b = 2;", true),
                line(LineKind::Added, "let a = 1;", true),
                line(LineKind::Added, "let b = 2;", true),
                line(LineKind::Context, "let c = 3;", false),
            ],
        );
        let groups = classify(&[file("a.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Moved, 1)]);
        assert_eq!(groups[0].items[0].detail.as_deref(), Some("1 → 10"));

        let mixed = hunk(
            "@@ -1,1 +10,1 @@",
            vec![
                line(LineKind::Removed, "x", true),
                line(LineKind::Added, "y", true),
                line(LineKind::Added, "z", false),
            ],
        );
        let groups = classify(&[file("a.rs", vec![mixed])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn a_file_with_no_text_is_still_to_be_reviewed() {
        let files = [file("logo.png", vec![])];
        let groups = classify(&files, &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
        let id = groups[0].items[0].id.clone();
        let groups = classify(&files, &HashSet::from([id]));
        assert_eq!(kinds(&groups), vec![(Kind::Reviewed, 1)]);
    }

    #[test]
    fn a_consistent_identifier_swap_is_renamed() {
        let h = hunk(
            "@@ -1,2 +1,2 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Removed, "foo += 2;", false),
                line(LineKind::Added, "let bar = 1;", false),
                line(LineKind::Added, "bar += 2;", false),
            ],
        );
        let elsewhere = hunk(
            "@@ -9,1 +9,1 @@",
            vec![
                line(LineKind::Removed, "call(foo);", false),
                line(LineKind::Added, "call(bar);", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h, elsewhere])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Renamed, 2)]);
        assert_eq!(groups[0].items[0].detail.as_deref(), Some("foo → bar"));
        assert_eq!(groups[0].items[1].detail.as_deref(), Some("foo → bar"));
    }

    #[test]
    fn topics_follow_answer_order_then_diff_order() {
        let files = ["x → y", "a → b", "c → d", "e → f"].map(|p| file(p, vec![]));
        let topics = crate::topics::parse("## A\nf\nb\n## B\na\nx\n## Empty\nz").unwrap();
        let groups = by_topic(classify(&files, &HashSet::new()), &topics);
        assert_eq!(
            groups
                .iter()
                .map(|g| g.items.iter().map(|i| i.index).collect::<Vec<_>>())
                .collect::<Vec<_>>(),
            vec![vec![1, 3], vec![0], vec![2]]
        );
        assert!(matches!(groups[2].key, GroupKey::Topic { index: None, .. }));
    }

    #[test]
    fn by_file_regroups_in_diff_order_and_keeps_each_kind() {
        let moved = hunk(
            "@@ -1,1 +10,1 @@",
            vec![
                line(LineKind::Removed, "x", true),
                line(LineKind::Added, "x", true),
            ],
        );
        let plain = |h: &str| {
            hunk(
                h,
                vec![
                    line(LineKind::Removed, "a", false),
                    line(LineKind::Added, "b c", false),
                ],
            )
        };
        let files = [
            file("b.rs", vec![plain("@@ -1 +1 @@"), moved]),
            file("a.rs", vec![plain("@@ -2 +2 @@")]),
        ];
        let groups = by_file(classify(&files, &HashSet::new()));
        let shape: Vec<(GroupKey, Vec<Kind>)> = groups
            .iter()
            .map(|g| (g.key.clone(), g.items.iter().map(|i| i.kind).collect()))
            .collect();
        assert_eq!(
            shape,
            vec![
                (
                    GroupKey::File("b.rs".into()),
                    vec![Kind::Unreviewed, Kind::Moved]
                ),
                (GroupKey::File("a.rs".into()), vec![Kind::Unreviewed]),
            ]
        );
    }

    #[test]
    fn a_swap_in_one_hunk_alone_stays_in_review() {
        // `enabled` → `disabled` once is a change of meaning, not a rename.
        let h = hunk(
            "@@ -1,1 +1,1 @@",
            vec![
                line(LineKind::Removed, "if enabled {", false),
                line(LineKind::Added, "if disabled {", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn a_changed_value_is_never_a_rename() {
        // The same number changed in two places is a behaviour change twice.
        let one = |header: &str| {
            hunk(
                header,
                vec![
                    line(LineKind::Removed, "timeout = 30", false),
                    line(LineKind::Added, "timeout = 60", false),
                ],
            )
        };
        let groups = classify(
            &[file("a.toml", vec![one("@@ -1 +1 @@"), one("@@ -9 +9 @@")])],
            &HashSet::new(),
        );
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 2)]);
    }

    #[test]
    fn different_swaps_on_one_hunks_lines_stay_in_review() {
        let h = hunk(
            "@@ -1,2 +1,2 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Removed, "let baz = 2;", false),
                line(LineKind::Added, "let bar = 1;", false),
                line(LineKind::Added, "let qux = 2;", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h.clone(), h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 2)]);
    }

    #[test]
    fn two_word_changes_are_not_renamed() {
        let h = hunk(
            "@@ -1,1 +1,1 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Added, "let bar = 2;", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn uneven_line_counts_are_not_renamed() {
        let h = hunk(
            "@@ -1,1 +1,2 @@",
            vec![
                line(LineKind::Removed, "let foo = 1;", false),
                line(LineKind::Added, "let bar = 1;", false),
                line(LineKind::Added, "let bar = 2;", false),
            ],
        );
        let groups = classify(&[file("src/x.rs", vec![h])], &HashSet::new());
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn a_rename_with_no_content_hunks_is_renamed() {
        let groups = classify(
            &[file("src/old.rs → src/new.rs", Vec::new())],
            &HashSet::new(),
        );
        assert_eq!(kinds(&groups), vec![(Kind::Renamed, 1)]);
        assert_eq!(groups[0].items[0].path, "src/new.rs");
        assert_eq!(
            groups[0].items[0].detail.as_deref(),
            Some("src/old.rs → src/new.rs")
        );
    }

    fn ordinary_hunk(header: &str) -> Hunk {
        hunk(
            header,
            vec![
                line(LineKind::Removed, "let value = 1;", false),
                line(LineKind::Added, "let other = 2;", false),
            ],
        )
    }

    #[test]
    fn generated_paths_are_lockfiles_and_generated_dirs() {
        for path in [
            "Cargo.lock",
            "desktop/Cargo.lock",
            "package-lock.json",
            "bun.lock",
            "web/yarn.lock",
            "crates/foo/generated/parser.rs",
            "generated/schema.json",
        ] {
            let groups = classify(
                &[file(path, vec![ordinary_hunk("@@ -1,1 +1,1 @@")])],
                &HashSet::new(),
            );
            assert_eq!(
                kinds(&groups),
                vec![(Kind::Generated, 1)],
                "{path} should be generated"
            );
        }
        let groups = classify(
            &[file("src/main.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")])],
            &HashSet::new(),
        );
        assert_eq!(kinds(&groups), vec![(Kind::Unreviewed, 1)]);
    }

    #[test]
    fn commit_marks_are_local_and_indices_span_nonempty_commits() {
        let make = |sha: &str| CommitDiff {
            sha: sha.into(),
            subject: sha.into(),
            files: vec![
                file("Cargo.lock", vec![ordinary_hunk("one")]),
                file("a", vec![ordinary_hunk("two")]),
            ],
        };
        let commits = [
            make("a"),
            CommitDiff {
                files: vec![],
                ..make("empty")
            },
            make("b"),
        ];
        let mark = HunkId {
            path: "a".into(),
            header: "two".into(),
            commit: Some("b".into()),
        };
        let groups = by_commit(&commits, &HashSet::from([mark]));
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].items[1].id.commit.as_deref(), Some("a"));
        assert_eq!(
            groups[1].key,
            GroupKey::Commit {
                sha: "b".into(),
                subject: "b".into()
            }
        );
        assert_eq!(
            groups
                .iter()
                .flat_map(|g| &g.items)
                .map(|i| (i.index, i.kind))
                .collect::<Vec<_>>(),
            [
                (0, Kind::Generated),
                (1, Kind::Unreviewed),
                (2, Kind::Generated),
                (3, Kind::Reviewed)
            ]
        );
    }

    #[test]
    fn reviewed_id_moves_an_ordinary_hunk_to_reviewed() {
        let files = vec![file("src/main.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")])];
        let mut reviewed = HashSet::new();
        reviewed.insert(HunkId {
            commit: None,
            path: "src/main.rs".into(),
            header: "@@ -1,1 +1,1 @@".into(),
        });
        let groups = classify(&files, &reviewed);
        assert_eq!(kinds(&groups), vec![(Kind::Reviewed, 1)]);
    }

    #[test]
    fn a_file_is_done_with_its_last_hunk_whatever_group_that_is_in() {
        let hunks = || {
            vec![
                ordinary_hunk("@@ -1,1 +1,1 @@"),
                ordinary_hunk("@@ -9,1 +9,1 @@"),
            ]
        };
        let files = vec![file("a.rs", hunks()), file("b.rs", hunks())];
        let mut reviewed = HashSet::new();
        let mut mark = |header: &str| {
            reviewed.insert(HunkId {
                commit: None,
                path: "a.rs".into(),
                header: header.into(),
            });
            let groups = classify(&files, &reviewed);
            [Unit::Hunk, Unit::File].map(|unit| {
                let Counts { total, done } = progress(&groups, &reviewed, unit);
                (done, total)
            })
        };
        assert_eq!(mark("@@ -1,1 +1,1 @@"), [(1, 4), (0, 2)]);
        assert_eq!(mark("@@ -9,1 +9,1 @@"), [(2, 4), (1, 2)]);
    }

    #[test]
    fn the_id_is_path_and_header() {
        let files = vec![
            file("a.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")]),
            file("b.rs", vec![ordinary_hunk("@@ -10,1 +10,1 @@")]),
        ];
        let mut reviewed = HashSet::new();
        reviewed.insert(HunkId {
            commit: None,
            path: "a.rs".into(),
            header: "@@ -1,1 +1,1 @@".into(),
        });
        let groups = classify(&files, &reviewed);
        assert_eq!(
            kinds(&groups),
            vec![(Kind::Unreviewed, 1), (Kind::Reviewed, 1)]
        );
        assert_eq!(groups[0].items[0].path, "b.rs");
        assert_eq!(groups[1].items[0].path, "a.rs");
    }

    #[test]
    fn groups_are_non_empty_in_display_order() {
        let files = vec![
            file("Cargo.lock", vec![ordinary_hunk("@@ -1,1 +1,1 @@")]),
            file("src/lib.rs", vec![ordinary_hunk("@@ -1,1 +1,1 @@")]),
        ];
        let groups = classify(&files, &HashSet::new());
        assert_eq!(
            groups.iter().filter_map(Group::kind).collect::<Vec<_>>(),
            vec![Kind::Unreviewed, Kind::Generated]
        );
    }

    #[test]
    fn line_ranges_follow_the_hunk_header() {
        let h = hunk(
            "@@ -12,7 +12,8 @@ fn thing()",
            vec![
                line(LineKind::Context, "a word", false),
                line(LineKind::Added, "b word", false),
            ],
        );
        assert_eq!(line_range(&h.header, &h), (12, 19));
        let deleted = hunk(
            "@@ -4,3 +0,0 @@",
            vec![
                line(LineKind::Removed, "a word", false),
                line(LineKind::Removed, "b word", false),
            ],
        );
        assert_eq!(line_range(&deleted.header, &deleted), (4, 6));
    }
}
