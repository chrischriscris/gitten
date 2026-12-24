//! The order a list of places is kept in: repositories, and the worktrees of
//! one. Sorted by what was touched last or by name, or laid out by hand.
//!
//! Pure and byte-true, like [`crate::desks`]: paths are raw bytes, and the
//! line format is hand rolled. What cannot be read is skipped, never an error.
//!
//! "Touched last" changes while agents work, so a client does not sort on
//! every read. It asks for an [`arranged`] order when nobody is about to press
//! a row, and [`place`]s whatever it draws in between by that.

use std::cmp::Reverse;
use std::collections::HashMap;

/// What decides the order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Sort {
    /// Touched last, first.
    #[default]
    Recent,
    Name,
    /// Where each was put.
    Manual,
}

impl Sort {
    pub const ALL: [Sort; 3] = [Sort::Recent, Sort::Name, Sort::Manual];

    /// The word it goes by in the file and in a command's name.
    pub fn code(self) -> &'static str {
        match self {
            Sort::Recent => "recent",
            Sort::Name => "name",
            Sort::Manual => "manual",
        }
    }

    pub fn from_code(code: &[u8]) -> Option<Sort> {
        Sort::ALL.into_iter().find(|s| s.code().as_bytes() == code)
    }

    pub fn name(self) -> &'static str {
        match self {
            Sort::Recent => "Recent",
            Sort::Name => "Name",
            Sort::Manual => "Manual",
        }
    }
}

/// What an order goes by, of one row.
#[derive(Clone, Copy, Debug)]
pub struct Row<'a> {
    pub path: &'a [u8],
    pub name: &'a str,
    /// Unix seconds it was last touched, when known.
    pub when: Option<i64>,
}

/// One list's order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Order {
    pub sort: Sort,
    /// Where each was put by hand, kept while another sort is on.
    pub manual: Vec<Vec<u8>>,
}

/// `rows` in the order `order` asks for, as they are now.
pub fn arranged(rows: &[Row], order: &Order) -> Vec<Vec<u8>> {
    let mut rows = rows.to_vec();
    match order.sort {
        Sort::Recent => rows.sort_by_cached_key(|r| (Reverse(r.when), by_name(r))),
        Sort::Name => rows.sort_by_cached_key(by_name),
        Sort::Manual => place(&mut rows, &order.manual, |r| *r),
    }
    rows.into_iter().map(|r| r.path.to_vec()).collect()
}

fn by_name(r: &Row) -> (String, Vec<u8>) {
    (r.name.to_lowercase(), r.path.to_vec())
}

/// Puts `rows` where `placed` has them. One it does not know is new, and goes
/// first, where it is seen.
pub fn place<T>(rows: &mut [T], placed: &[Vec<u8>], row: impl for<'a> Fn(&'a T) -> Row<'a>) {
    let at: HashMap<&[u8], usize> = placed
        .iter()
        .enumerate()
        .map(|(i, path)| (path.as_slice(), i))
        .collect();
    rows.sort_by_cached_key(|t| {
        let row = row(t);
        match at.get(row.path) {
            Some(&at) => (Some(at), Default::default()),
            None => (None, by_name(&row)),
        }
    });
}

/// `placed` once the row at `from` of those `shown` is put at `to`. The ones
/// not shown keep their place beside their neighbours.
pub fn moved(placed: &[Vec<u8>], shown: &[Vec<u8>], from: usize, to: usize) -> Vec<Vec<u8>> {
    let mut out = placed.to_vec();
    let Some(path) = shown.get(from).filter(|_| from != to && to < shown.len()) else {
        return out;
    };
    // It takes the place of the row standing there, which steps towards where
    // it came from.
    let beside = &shown[to];
    out.retain(|p| p != path);
    let Some(at) = out.iter().position(|p| p == beside) else {
        return placed.to_vec();
    };
    out.insert(if to > from { at + 1 } else { at }, path.clone());
    out
}

/// Every order kept: the repositories', and each one's worktrees'.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Orders {
    pub projects: Order,
    worktrees: Vec<(Vec<u8>, Order)>,
}

impl Orders {
    /// The order of the worktrees of the repository at `root`.
    pub fn worktrees(&self, root: &[u8]) -> Option<&Order> {
        self.worktrees
            .iter()
            .find_map(|(at, order)| (at == root).then_some(order))
    }

    pub fn worktrees_mut(&mut self, root: &[u8]) -> &mut Order {
        let at = match self.worktrees.iter().position(|(at, _)| at == root) {
            Some(at) => at,
            None => {
                self.worktrees.push((root.to_vec(), Order::default()));
                self.worktrees.len() - 1
            }
        };
        &mut self.worktrees[at].1
    }

    /// The stored orders from the file's bytes: `projects\t<sort>` or
    /// `worktrees\t<sort>\t<root>`, then an `at\t<path>` line for each place.
    pub fn parse(raw: &[u8]) -> Orders {
        let mut orders = Orders::default();
        let mut on: Option<&mut Order> = None;
        for line in raw.split(|&b| b == b'\n') {
            if let Some(path) = line.strip_prefix(b"at\t") {
                if let Some(order) = on
                    .as_mut()
                    .filter(|o| !path.is_empty() && !o.manual.iter().any(|p| p.as_slice() == path))
                {
                    order.manual.push(path.to_vec());
                }
                continue;
            }
            // A heading this build cannot read takes its places with it.
            on = None;
            let mut parts = line.splitn(3, |&b| b == b'\t');
            let (list, sort, root) = (parts.next(), parts.next(), parts.next());
            let Some(sort) = sort.and_then(Sort::from_code) else {
                continue;
            };
            let order = match (list, root) {
                (Some(b"projects"), None) => &mut orders.projects,
                (Some(b"worktrees"), Some(root)) if !root.is_empty() => orders.worktrees_mut(root),
                _ => continue,
            };
            order.sort = sort;
            on = Some(order);
        }
        orders
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut write = |head: &[&[u8]], order: &Order| {
            // A line cannot hold a path with a line break in it.
            if head.iter().any(|part| part.contains(&b'\n')) || *order == Order::default() {
                return;
            }
            out.extend(head.join(&b'\t'));
            out.push(b'\n');
            for path in order.manual.iter().filter(|p| !p.contains(&b'\n')) {
                out.extend(b"at\t");
                out.extend(path);
                out.push(b'\n');
            }
        };
        let code = |order: &Order| order.sort.code().as_bytes();
        write(&[b"projects", code(&self.projects)], &self.projects);
        for (root, order) in &self.worktrees {
            write(&[b"worktrees", code(order), root], order);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<Vec<u8>> {
        names.iter().map(|n| n.as_bytes().to_vec()).collect()
    }

    fn row(name: &str, when: Option<i64>) -> Row<'_> {
        Row {
            path: name.as_bytes(),
            name,
            when,
        }
    }

    fn sorted(sort: Sort, manual: &[&str]) -> Vec<Vec<u8>> {
        let rows = [
            row("b", Some(1)),
            row("C", None),
            row("a", Some(3)),
            row("d", Some(3)),
        ];
        let manual = paths(manual);
        arranged(&rows, &Order { sort, manual })
    }

    #[test]
    fn recent_puts_the_last_touched_first_and_the_unknown_last() {
        assert_eq!(sorted(Sort::Recent, &[]), paths(&["a", "d", "b", "C"]));
    }

    #[test]
    fn name_ignores_case() {
        assert_eq!(sorted(Sort::Name, &[]), paths(&["a", "b", "C", "d"]));
    }

    #[test]
    fn manual_keeps_places_and_puts_new_ones_first() {
        assert_eq!(
            sorted(Sort::Manual, &["d", "gone", "b"]),
            paths(&["a", "C", "d", "b"])
        );
    }

    #[test]
    fn a_row_moves_both_ways() {
        let all = paths(&["a", "b", "c", "d"]);
        assert_eq!(moved(&all, &all, 0, 2), paths(&["b", "c", "a", "d"]));
        assert_eq!(moved(&all, &all, 3, 1), paths(&["a", "d", "b", "c"]));
        assert_eq!(moved(&all, &all, 0, 3), paths(&["b", "c", "d", "a"]));
        assert_eq!(moved(&all, &all, 1, 1), all);
        assert_eq!(moved(&all, &all, 1, 9), all);
    }

    #[test]
    fn a_move_leaves_the_rows_not_shown_where_they_were() {
        let all = paths(&["a", "idle", "b", "c"]);
        let shown = paths(&["a", "b", "c"]);
        assert_eq!(
            moved(&all, &shown, 2, 1),
            paths(&["a", "idle", "c", "b"]),
            "above b, and the idle one stays above both"
        );
    }

    #[test]
    fn orders_survive_the_file() {
        let mut orders = Orders::default();
        orders.projects.sort = Sort::Name;
        *orders.worktrees_mut(b"/repo\twith a tab") = Order {
            sort: Sort::Manual,
            manual: vec![b"/w/caf\xe9".to_vec(), b"/w/two".to_vec()],
        };
        // Back on Recent, and the places are kept for next time.
        orders.worktrees_mut(b"/other").manual = paths(&["/x"]);
        assert_eq!(Orders::parse(&orders.to_bytes()), orders);
    }

    #[test]
    fn what_cannot_be_read_is_skipped() {
        let raw =
            b"at\t/stray\nworktrees\tby-moon\t/r\nat\t/lost\nprojects\tmanual\nat\t/a\nat\t/a\n";
        let orders = Orders::parse(raw);
        assert_eq!(orders.worktrees(b"/r"), None);
        assert_eq!(orders.projects.sort, Sort::Manual);
        assert_eq!(orders.projects.manual, paths(&["/a"]));
        assert_eq!(Orders::parse(b""), Orders::default());
    }
}
