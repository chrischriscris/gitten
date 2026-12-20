//! A path tree: files grouped by their directories, for a rail that shows
//! the directory once instead of repeating it on every row.
//!
//! Pure string work over a list of paths — the paths a client already
//! holds, in whatever order it holds them. The tree sorts itself (folders
//! before files at each level, then alphabetical, case-insensitive),
//! chains single-child directories into one compacted folder
//! (`app/actions/invoices/` as one row, as VS Code and GitHub draw them),
//! and flattens to display rows for a given set of folded folders, each
//! folder row carrying the counts of everything under it.
//!
//! Paths are `&str` here because the paths that exist in core are
//! strings (`review::HunkItem::path`): a byte path would need lossy
//! conversion somewhere before it could be drawn anyway.

use std::collections::HashSet;

/// Per-file counts a folder row aggregates: how many items the file has
/// and how many of them are done. Which items those are is the caller's
/// business; the tree only sums.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub total: usize,
    pub done: usize,
}

/// What a flattened row is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Folder,
    File,
}

/// One row of the flattened tree: a folder (compacted, so `name` may be
/// a chain like `app/actions/invoices/` and `id` its full prefix without
/// the trailing slash) or a file (`name` is the file name only, `id` the
/// full path, `leaf` the index of the path it came from in the input).
/// `total` and `done` are the row's own counts for a file and the sum
/// over everything under it for a folder, folded or not.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    pub depth: usize,
    pub name: String,
    pub id: String,
    pub leaf: Option<usize>,
    pub total: usize,
    pub done: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Node {
    /// One path segment, or a compacted chain joined with `/`.
    name: String,
    /// Folder: the full directory prefix. File: the full path.
    id: String,
    folder: bool,
    leaf: Option<usize>,
    children: Vec<Node>,
}

/// The compacted, sorted tree over a fixed list of paths. Built once
/// when the list changes; flattening it is the only per-change work.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    roots: Vec<Node>,
}

impl Tree {
    /// Builds the tree over `paths`, keeping each path's index as its
    /// leaf's `leaf`. Empty segments (a leading or doubled slash) are
    /// dropped; an empty path is a root file of that name.
    pub fn build<P: AsRef<str>>(paths: &[P]) -> Tree {
        let mut roots: Vec<Node> = Vec::new();
        for (leaf, path) in paths.iter().enumerate() {
            let path = path.as_ref();
            let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            if segments.is_empty() {
                roots.push(Node {
                    name: path.to_string(),
                    id: path.to_string(),
                    folder: false,
                    leaf: Some(leaf),
                    children: Vec::new(),
                });
            } else {
                insert(&mut roots, &segments, leaf, String::new());
            }
        }
        for root in &mut roots {
            compact(root);
        }
        sort_level(&mut roots);
        Tree { roots }
    }

    /// The rows to draw when every folder whose `id` is in `collapsed`
    /// is folded to its heading. `counts` is aligned with the input
    /// paths by leaf index; a missing entry counts as zero.
    pub fn flatten(&self, collapsed: &HashSet<String>, counts: &[Counts]) -> Vec<Row> {
        let mut rows = Vec::new();
        for root in &self.roots {
            emit(root, 0, collapsed, counts, &mut rows);
        }
        rows
    }

    /// The leaf indices in tree order (the order `flatten` with nothing
    /// folded walks the files), for moving file to file.
    pub fn leaves_in_order(&self) -> Vec<usize> {
        let mut out = Vec::new();
        fn walk(node: &Node, out: &mut Vec<usize>) {
            if let Some(leaf) = node.leaf {
                out.push(leaf);
            }
            for child in &node.children {
                walk(child, out);
            }
        }
        for root in &self.roots {
            walk(root, &mut out);
        }
        out
    }

    /// The ids of the (compacted) folders holding `leaf`, outermost
    /// first: the folders to unfold so the leaf's row shows. Empty when
    /// the leaf sits at the root or is unknown.
    pub fn ancestors_of(&self, leaf: usize) -> Vec<String> {
        fn find(node: &Node, leaf: usize, trail: &mut Vec<String>) -> bool {
            if node.leaf == Some(leaf) {
                return true;
            }
            if node.folder {
                trail.push(node.id.clone());
                for child in &node.children {
                    if find(child, leaf, trail) {
                        return true;
                    }
                }
                trail.pop();
            }
            false
        }
        let mut trail = Vec::new();
        for root in &self.roots {
            if find(root, leaf, &mut trail) {
                return trail;
            }
        }
        Vec::new()
    }
}

/// Inserts one path's segments under `siblings`, creating the folder
/// chain down to its file.
fn insert(siblings: &mut Vec<Node>, segments: &[&str], leaf: usize, prefix: String) {
    let joined = if prefix.is_empty() {
        segments[0].to_string()
    } else {
        format!("{prefix}/{}", segments[0])
    };
    if segments.len() == 1 {
        siblings.push(Node {
            name: segments[0].to_string(),
            id: joined,
            folder: false,
            leaf: Some(leaf),
            children: Vec::new(),
        });
        return;
    }
    let child = match siblings
        .iter_mut()
        .find(|n| n.folder && n.name == segments[0])
    {
        Some(found) => found,
        None => {
            siblings.push(Node {
                name: segments[0].to_string(),
                id: joined.clone(),
                folder: true,
                leaf: None,
                children: Vec::new(),
            });
            siblings.last_mut().expect("just pushed")
        }
    };
    insert(&mut child.children, &segments[1..], leaf, joined);
}

/// Merges a folder whose only child is a folder into that child,
/// repeatedly, so a chain of single-child directories is one row. A
/// folder holding a single file is not a chain and stays as it is.
fn compact(node: &mut Node) {
    for child in &mut node.children {
        compact(child);
    }
    if !node.folder {
        return;
    }
    while node.children.len() == 1 && node.children[0].folder {
        let only = node.children.pop().expect("one child");
        node.name = format!("{}/{}", node.name, only.name);
        node.id = only.id;
        node.children = only.children;
    }
}

/// Folders before files, then alphabetical case-insensitive by display
/// name (a compacted chain compares by its whole chain, which its first
/// segment decides), ties broken by the name itself. The sort is stable,
/// so exact duplicates keep their input order.
fn sort_level(nodes: &mut Vec<Node>) {
    nodes.sort_by(|a, b| {
        b.folder
            .cmp(&a.folder)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.leaf.cmp(&b.leaf))
    });
    for node in nodes {
        if node.folder {
            sort_level(&mut node.children);
        }
    }
}

/// Emits `node`'s rows, returning its aggregated counts. A folder's row
/// goes out before its children's but fills in its totals afterwards;
/// a folded folder sums its subtree without emitting it.
fn emit(
    node: &Node,
    depth: usize,
    collapsed: &HashSet<String>,
    counts: &[Counts],
    rows: &mut Vec<Row>,
) -> Counts {
    if !node.folder {
        let own = node
            .leaf
            .and_then(|leaf| counts.get(leaf).copied())
            .unwrap_or_default();
        rows.push(Row {
            kind: RowKind::File,
            depth,
            name: node.name.clone(),
            id: node.id.clone(),
            leaf: node.leaf,
            total: own.total,
            done: own.done,
        });
        return own;
    }
    let row = Row {
        kind: RowKind::Folder,
        depth,
        name: format!("{}/", node.name),
        id: node.id.clone(),
        leaf: None,
        total: 0,
        done: 0,
    };
    if collapsed.contains(&node.id) {
        let own = aggregate(node, counts);
        rows.push(Row {
            total: own.total,
            done: own.done,
            ..row
        });
        return own;
    }
    let at = rows.len();
    rows.push(row);
    let mut own = Counts::default();
    for child in &node.children {
        let got = emit(child, depth + 1, collapsed, counts, rows);
        own.total += got.total;
        own.done += got.done;
    }
    rows[at].total = own.total;
    rows[at].done = own.done;
    own
}

/// The counts under `node`, without emitting rows.
fn aggregate(node: &Node, counts: &[Counts]) -> Counts {
    if !node.folder {
        return node
            .leaf
            .and_then(|leaf| counts.get(leaf).copied())
            .unwrap_or_default();
    }
    node.children
        .iter()
        .fold(Counts::default(), |mut acc, child| {
            let got = aggregate(child, counts);
            acc.total += got.total;
            acc.done += got.done;
            acc
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(rows: &[Row]) -> Vec<(RowKind, usize, &str)> {
        rows.iter()
            .map(|r| (r.kind, r.depth, r.name.as_str()))
            .collect()
    }

    #[test]
    fn single_child_chains_compact_into_one_folder_row() {
        let tree = Tree::build(&["src/deep/nested/only.rs"]);
        let rows = tree.flatten(&HashSet::new(), &[]);
        assert_eq!(
            names(&rows),
            vec![
                (RowKind::Folder, 0, "src/deep/nested/"),
                (RowKind::File, 1, "only.rs"),
            ]
        );
        assert_eq!(rows[0].id, "src/deep/nested");
        assert_eq!(rows[1].leaf, Some(0));
    }

    #[test]
    fn a_folder_with_one_file_child_does_not_compact_past_itself() {
        // `jobs` holds one file, so the chain stops there: the folder is
        // its own row, not merged into the file.
        let tree = Tree::build(&[
            "app/actions/jobs/c.ts",
            "app/actions/invoices/a.ts",
            "app/actions/invoices/b.ts",
        ]);
        let rows = tree.flatten(&HashSet::new(), &[]);
        assert_eq!(
            names(&rows),
            vec![
                (RowKind::Folder, 0, "app/actions/"),
                (RowKind::Folder, 1, "invoices/"),
                (RowKind::File, 2, "a.ts"),
                (RowKind::File, 2, "b.ts"),
                (RowKind::Folder, 1, "jobs/"),
                (RowKind::File, 2, "c.ts"),
            ]
        );
        // `app` has one folder child and `actions` has two children, so
        // only `app` merges: `app/actions/` is the compacted row.
        assert_eq!(rows[0].id, "app/actions");
    }

    #[test]
    fn folders_sort_before_files_alphabetical_case_insensitive() {
        let tree = Tree::build(&[
            "b/Zebra.rs",
            "rootZ.ts",
            "A/apple.rs",
            "Roota.ts",
            "b/anchor.rs",
        ]);
        let rows = tree.flatten(&HashSet::new(), &[]);
        assert_eq!(
            names(&rows),
            vec![
                (RowKind::Folder, 0, "A/"),
                (RowKind::File, 1, "apple.rs"),
                (RowKind::Folder, 0, "b/"),
                (RowKind::File, 1, "anchor.rs"),
                (RowKind::File, 1, "Zebra.rs"),
                (RowKind::File, 0, "Roota.ts"),
                (RowKind::File, 0, "rootZ.ts"),
            ]
        );
        // Leaves keep their input indices through the reordering.
        let leaves: Vec<Option<usize>> = rows.iter().map(|r| r.leaf).collect();
        assert_eq!(
            leaves,
            vec![None, Some(2), None, Some(4), Some(0), Some(3), Some(1)]
        );
        assert_eq!(tree.leaves_in_order(), vec![2, 4, 0, 3, 1]);
    }

    #[test]
    fn folded_folders_hide_their_rows_and_keep_their_totals() {
        let tree = Tree::build(&[
            "app/actions/invoices/a.ts",
            "app/actions/invoices/b.ts",
            "app/actions/jobs/c.ts",
            "README.md",
        ]);
        let counts = vec![
            Counts { total: 3, done: 1 },
            Counts { total: 2, done: 2 },
            Counts { total: 4, done: 0 },
            Counts { total: 1, done: 0 },
        ];
        let collapsed: HashSet<String> = ["app/actions/invoices".to_string()].into_iter().collect();
        let rows = tree.flatten(&collapsed, &counts);
        assert_eq!(
            names(&rows),
            vec![
                (RowKind::Folder, 0, "app/actions/"),
                (RowKind::Folder, 1, "invoices/"),
                (RowKind::Folder, 1, "jobs/"),
                (RowKind::File, 2, "c.ts"),
                (RowKind::File, 0, "README.md"),
            ]
        );
        // The folded folder still aggregates a and b; its parent sums all three.
        assert_eq!((rows[1].total, rows[1].done), (5, 3));
        assert_eq!((rows[0].total, rows[0].done), (9, 3));
        assert_eq!((rows[3].total, rows[3].done), (4, 0));
    }

    #[test]
    fn counts_aggregate_over_unfolded_folders_too() {
        let tree = Tree::build(&["x/y/a.rs", "x/b.rs", "top.rs"]);
        let counts = vec![
            Counts { total: 2, done: 2 },
            Counts { total: 5, done: 1 },
            Counts { total: 7, done: 0 },
        ];
        let rows = tree.flatten(&HashSet::new(), &counts);
        let folder = rows.iter().find(|r| r.kind == RowKind::Folder).unwrap();
        assert_eq!((folder.total, folder.done), (7, 3));
        // A missing counts entry is zero, not a panic.
        let rows = tree.flatten(&HashSet::new(), &[]);
        assert!(rows.iter().all(|r| r.total == 0 && r.done == 0));
    }

    #[test]
    fn ancestors_are_the_compacted_folder_ids_holding_a_leaf() {
        let tree = Tree::build(&[
            "app/actions/invoices/a.ts",
            "app/actions/jobs/c.ts",
            "app/z.ts",
            "README.md",
        ]);
        // No compaction here: `app` also holds `z.ts`, and `actions`
        // holds both `invoices/` and `jobs/`, so each is its own row.
        assert_eq!(
            tree.ancestors_of(0),
            vec![
                "app".to_string(),
                "app/actions".to_string(),
                "app/actions/invoices".to_string()
            ]
        );
        assert_eq!(
            tree.ancestors_of(1),
            vec![
                "app".to_string(),
                "app/actions".to_string(),
                "app/actions/jobs".to_string()
            ]
        );
        assert_eq!(tree.ancestors_of(3), Vec::<String>::new());
        assert_eq!(tree.ancestors_of(99), Vec::<String>::new());
    }

    #[test]
    fn root_files_and_empty_input() {
        let tree = Tree::build(&["b.rs", "a.rs"]);
        let rows = tree.flatten(&HashSet::new(), &[]);
        assert_eq!(
            names(&rows),
            vec![(RowKind::File, 0, "a.rs"), (RowKind::File, 0, "b.rs")]
        );
        assert_eq!(
            Tree::build::<&str>(&[]).flatten(&HashSet::new(), &[]),
            vec![]
        );
        assert_eq!(Tree::default().leaves_in_order(), Vec::<usize>::new());
    }

    #[test]
    fn duplicate_paths_keep_both_leaves_in_input_order() {
        let tree = Tree::build(&["d/a.rs", "d/a.rs"]);
        let rows = tree.flatten(&HashSet::new(), &[]);
        let leaves: Vec<Option<usize>> = rows.iter().map(|r| r.leaf).collect();
        assert_eq!(leaves, vec![None, Some(0), Some(1)]);
    }

    #[test]
    fn segments_with_spaces_and_dots_survive() {
        let tree = Tree::build(&["dir with spaces/.hidden/file.name.rs"]);
        let rows = tree.flatten(&HashSet::new(), &[]);
        assert_eq!(rows[0].name, "dir with spaces/.hidden/");
        assert_eq!(rows[1].name, "file.name.rs");
        assert_eq!(rows[1].id, "dir with spaces/.hidden/file.name.rs");
    }
}
