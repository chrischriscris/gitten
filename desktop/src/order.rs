//! The order of the sidebar's lists: the repositories, and each one's
//! worktrees. Sorted, or laid out by hand by dragging a row or moving it by
//! key, which are the same change.
//!
//! What an order is lives in `gitten_core::order`, and the file it is kept in
//! is `gitten_app::order`'s. This decides when a list is sorted again. What
//! was touched last changes every few seconds while agents work, so a list
//! sorted by it stands still until somebody comes back to the window or
//! unfolds it, and never moves under the pointer.

use std::borrow::Cow;
use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use gitten_app::order as kept;
use gitten_core::order::{self, Order, Orders, Row, Sort};
use rune::{El, Side, Tx, col, el};
use rune_kit_core::sortable::{
    SortableHitPolicy, SortableItem, SortableKeyboardMode, SortableLiftStyle, SortableList,
    SortableState, watch_scroll_viewport,
};

use crate::sidebar;
use crate::state::{Popover, State};
use crate::tokens as t;
use crate::ui;

/// The sidebar's scroll, which a drag near its ends moves.
pub const SCROLL: &str = "projects";

/// How often a list waiting for a drag to end looks again.
const HELD_S: f64 = 0.1;

/// One of the sidebar's lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum List {
    Projects,
    /// The worktrees of the repository at this root.
    Worktrees(PathBuf),
}

impl List {
    pub fn key(&self) -> String {
        match self {
            List::Projects => "project-order".into(),
            List::Worktrees(root) => format!("worktree-order:{}", root.display()),
        }
    }

    fn of<'a>(&self, orders: &'a Orders) -> Cow<'a, Order> {
        match self {
            List::Projects => Cow::Borrowed(&orders.projects),
            List::Worktrees(root) => match orders.worktrees(root.as_os_str().as_bytes()) {
                Some(order) => Cow::Borrowed(order),
                None => Cow::Owned(Order::default()),
            },
        }
    }

    fn of_mut<'a>(&self, orders: &'a mut Orders) -> &'a mut Order {
        match self {
            List::Projects => &mut orders.projects,
            List::Worktrees(root) => orders.worktrees_mut(root.as_os_str().as_bytes()),
        }
    }
}

#[derive(Default)]
pub struct Model {
    /// As the file has them. `None` until first asked for.
    orders: Option<Orders>,
    projects: Placed,
    worktrees: HashMap<PathBuf, Placed>,
    /// The pointer is over the lists, so a press may be on its way.
    pointed: bool,
    /// The repository whose menu is open.
    menu: PathBuf,
}

/// Where a list's rows stand.
struct Placed {
    at: Vec<Vec<u8>>,
    /// It is to be sorted again, once what it goes by has been read.
    due: bool,
    drag: SortableState,
}

impl Default for Placed {
    fn default() -> Self {
        Placed {
            at: Vec::new(),
            due: true,
            // Dropped outside the sidebar, a row goes back. A row steps aside
            // as soon as it is reached: the middle of an unfolded repository can
            // be a long way down.
            drag: SortableState::new()
                .cancel_outside_bounds_x(24.0)
                .hit_policy(SortableHitPolicy::EdgeBand(16.0)),
        }
    }
}

impl Model {
    fn placed(&self, list: &List) -> Option<&Placed> {
        match list {
            List::Projects => Some(&self.projects),
            List::Worktrees(root) => self.worktrees.get(root),
        }
    }

    fn placed_mut(&mut self, list: &List) -> &mut Placed {
        match list {
            List::Projects => &mut self.projects,
            List::Worktrees(root) => self.worktrees.entry(root.clone()).or_default(),
        }
    }

    fn order(&self, list: &List) -> Cow<'_, Order> {
        match &self.orders {
            Some(orders) => list.of(orders),
            None => Cow::Owned(Order::default()),
        }
    }

    /// Puts `rows` where they stand.
    pub fn place<T>(&self, list: &List, rows: &mut [T], row: impl for<'a> Fn(&'a T) -> Row<'a>) {
        let at = self.placed(list).map_or(&[][..], |p| &p.at);
        order::place(rows, at, row);
    }

    /// A row is in hand: nothing may change under it.
    pub fn held(&self) -> bool {
        self.projects.drag.is_held() || self.worktrees.values().any(|p| p.drag.is_held())
    }

    /// The row being dragged.
    pub fn dragging(&self, list: &List) -> Option<&str> {
        self.placed(list)?.drag.dragging_id()
    }

    /// Somebody came back to the window: every list may have a new order.
    pub fn come_back(&mut self) {
        self.projects.due = true;
        self.worktrees.values_mut().for_each(|p| p.due = true);
    }
}

// ------------------------------------------------------------- the sorting

/// Sorts `list` by what is known of it now. True when a row moved.
pub fn settle(s: &mut State, list: &List) -> bool {
    let rows = sidebar::rows_of(s, list);
    let order = s.sidebar.order.order(list);
    let at = {
        let rows: Vec<Row> = rows.iter().map(Known::row).collect();
        order::arranged(&rows, &order)
    };
    let placed = s.sidebar.order.placed_mut(list);
    placed.due = false;
    let moved = placed.at != at;
    placed.at = at;
    moved
}

/// What a list is sorted by, of one row.
pub struct Known {
    pub path: Vec<u8>,
    pub name: String,
    pub when: Option<i64>,
}

impl Known {
    fn row(&self) -> Row<'_> {
        Row {
            path: &self.path,
            name: &self.name,
            when: self.when,
        }
    }
}

/// Every poll: sorts what is due. `read` are the repositories whose worktrees
/// have been read, and whether that is the newest there is to know; `changed`
/// the ones that just landed with something new.
pub fn poll(s: &mut State, read: &[(PathBuf, bool)], changed: &[PathBuf], tx: &mut Tx) -> bool {
    if s.sidebar.order.orders.is_none() {
        s.sidebar.order.orders = Some(kept::load());
    }
    let mut moved = false;
    let projects = s.repos.rows.iter().any(|r| !r.found);
    let lists = projects
        .then_some((List::Projects, true, false))
        .into_iter()
        .chain(read.iter().map(|(root, newest)| {
            let list = List::Worktrees(root.clone());
            (list, *newest, changed.contains(root))
        }));
    for (list, newest, changed) in lists.collect::<Vec<_>>() {
        let m = &s.sidebar.order;
        let placed = m.placed(&list);
        let first = placed.is_none_or(|p| p.at.is_empty());
        let due = placed.is_none_or(|p| p.due) && newest && !m.pointed;
        // Only what was touched last moves by itself.
        let still = changed && m.order(&list).sort != Sort::Recent;
        if first || due || still {
            let was = settle(s, &list);
            moved |= was;
            // The first time there is nothing on screen to move.
            if was && !first {
                tx.animated();
            }
        }
    }
    moved
}

/// While a row is in hand the lists wait, and look again soon.
pub fn wait(tx: &mut Tx) {
    tx.wake_at(tx.clock() + HELD_S);
}

/// The pointer came over the lists, or left them.
pub fn pointed(s: &mut State, over: bool, tx: &mut Tx) {
    s.sidebar.order.pointed = over;
    if !over {
        tx.request_poll();
    }
}

// --------------------------------------------------------------- the verbs

/// Sorts `list` by `sort` from now on. By hand starts from what is on screen
/// unless it was laid out before.
pub fn sort(s: &mut State, list: &List, sort: Sort, tx: &mut Tx) {
    let standing = sidebar::standing(s, list);
    s.sidebar.order.orders = Some(kept::edit(|orders| {
        let order = list.of_mut(orders);
        order.sort = sort;
        if sort == Sort::Manual && order.manual.is_empty() {
            order.manual = standing;
        }
    }));
    tx.animated();
    settle(s, list);
}

/// Puts the row at `from`, of those that can be moved, at `to`. The list is
/// laid out by hand from then on.
fn put(s: &mut State, list: &List, from: usize, to: usize, tx: &mut Tx) {
    let standing = sidebar::standing(s, list);
    let at = order::moved(&standing, &sidebar::movable(s, list), from, to);
    if at == standing {
        return;
    }
    s.sidebar.order.orders = Some(kept::edit(|orders| {
        let order = list.of_mut(orders);
        order.sort = Sort::Manual;
        order.manual = at.clone();
    }));
    let placed = s.sidebar.order.placed_mut(list);
    placed.at = at;
    placed.due = false;
    tx.animated();
}

/// Moves `path` up or down by one. False when it has nowhere to go.
pub fn step(s: &mut State, list: &List, path: &[u8], by: isize, tx: &mut Tx) -> bool {
    let rows = sidebar::movable(s, list);
    let Some(from) = rows.iter().position(|p| p == path) else {
        return false;
    };
    let to = from.saturating_add_signed(by);
    if to == from || to >= rows.len() {
        return false;
    }
    put(s, list, from, to, tx);
    true
}

/// A command of this file's by name, on the repository and the worktree on
/// screen. False for any other.
pub fn command(s: &mut State, name: &str, tx: &mut Tx) -> bool {
    let Some(root) = s.project.as_ref().map(|p| p.root.clone()) else {
        return false;
    };
    let worktrees = List::Worktrees(root);
    match name {
        "sidebar.move-up" | "sidebar.move-down" => {
            let by = if name == "sidebar.move-up" { -1 } else { 1 };
            let here = s.here_bytes.clone();
            step(s, &worktrees, &here, by, tx);
        }
        "worktrees.sort-recent" => sort(s, &worktrees, Sort::Recent, tx),
        "worktrees.sort-name" => sort(s, &worktrees, Sort::Name, tx),
        "worktrees.sort-manual" => sort(s, &worktrees, Sort::Manual, tx),
        "project.sort-recent" => sort(s, &List::Projects, Sort::Recent, tx),
        "project.sort-name" => sort(s, &List::Projects, Sort::Name, tx),
        "project.sort-manual" => sort(s, &List::Projects, Sort::Manual, tx),
        _ => return false,
    }
    true
}

/// Makes a row answer the keys that move it.
pub fn keyed(row: El, list: List, path: Vec<u8>) -> El {
    row.on_key(move |s: &mut State, ev: &rune::KeyEvent, tx: &mut Tx| {
        let by = match crate::keys::command(s, "sidebar", ev) {
            Some("sidebar.move-up") => -1,
            Some("sidebar.move-down") => 1,
            _ => return false,
        };
        step(s, &list, &path, by, tx);
        true
    })
}

// ---------------------------------------------------------------- the look

/// `items` as a list whose rows can be dragged into another order.
pub fn sortable(s: &State, list: &List, items: Vec<SortableItem>) -> El {
    let idle = SortableState::default();
    let drag = s.sidebar.order.placed(list).map_or(&idle, |p| &p.drag);
    let (held, dropped) = (list.clone(), list.clone());
    SortableList::<State>::new(list.key())
        .gap(1.0)
        .scroll_viewport_key(SCROLL)
        // The window's own keymap moves a row.
        .keyboard_mode(SortableKeyboardMode::Disabled)
        // What a row in hand looks like is `in_hand`.
        .lift_style(SortableLiftStyle::flat_with(1.0))
        .motion(t::motion::MOVE)
        .items(items)
        .state(drag, move |s: &mut State| {
            &mut s.sidebar.order.placed_mut(&held).drag
        })
        .on_move_tx(move |s: &mut State, mv, tx: &mut Tx| {
            put(s, &dropped, mv.from_index, mv.to_index, tx);
        })
        .build(&ui::kit())
}

/// Lets a drag in any of `lists` scroll `viewport` when it nears an end of it.
pub fn scrolls(s: &State, viewport: El, mut lists: Vec<List>) -> El {
    // An element tells one list where it is, the last to ask: the one with a
    // row in hand.
    lists.sort_by_key(|l| s.sidebar.order.dragging(l).is_some());
    (lists.iter()).fold(viewport, |v, l| watch_scroll_viewport(v, &l.key()))
}

/// A row lifted off the list.
pub fn in_hand(row: El) -> El {
    row.radius(t::RADIUS_ROW)
        .fill(t::popover())
        .border(1.0, t::line_float())
        .shadow(6.0, 18.0, rune::Color::BLACK.alpha(0.35))
}

/// The button on a repository's heading that opens its menu.
pub fn button(s: &State, root: &Path) -> El {
    let open = is_open_on(s, root);
    let root = root.to_path_buf();
    let action = ui::row_action(anchor(&root), &ui::ICON_SORT, "Sort").on_press(
        move |s: &mut State, _: &mut Tx| {
            if is_open(s) {
                close(s);
            } else {
                s.close_desk_picker();
                s.sidebar.order.menu = root.clone();
                s.popover = Some(Popover::Sort);
            }
        },
    );
    let actions = ui::row_actions(t::row_on(), [action]).key("actions");
    // Its menu hangs from it, so it stays while that is open.
    if open {
        actions.group_opacity(1.0, 1.0)
    } else {
        actions
    }
}

fn anchor(root: &Path) -> String {
    format!("sort:{}", root.display())
}

pub fn is_open(s: &State) -> bool {
    s.popover == Some(Popover::Sort)
}

/// Whether it hangs from the heading of the repository at `root`.
pub fn is_open_on(s: &State, root: &Path) -> bool {
    is_open(s) && s.sidebar.order.menu == root
}

fn close(s: &mut State) {
    if is_open(s) {
        s.popover = None;
    }
}

/// The menu, and what closes it.
pub fn menu(s: &State) -> [El; 2] {
    let root = &s.sidebar.order.menu;
    let part = |title: &str, list: List| {
        let on = s.sidebar.order.order(&list).sort;
        let rows = Sort::ALL.into_iter().map(move |by| {
            let list = list.clone();
            let kind = match list {
                List::Projects => "projects",
                List::Worktrees(_) => "worktrees",
            };
            ui::menu_row(format!("sort-{kind}-{}", by.code()), by.name(), by == on).on_press(
                move |s: &mut State, tx: &mut Tx| {
                    close(s);
                    sort(s, &list, by, tx);
                },
            )
        });
        col()
            .w_full()
            .child(el().px(8.0).pt(6.0).pb(5.0).child(ui::words(
                title.to_string(),
                t::caption(),
                t::muted(),
            )))
            .children(rows)
    };
    let parts = [
        part("Worktrees", List::Worktrees(root.clone())),
        part("Repositories", List::Projects),
    ];
    ui::menu(&anchor(root), Side::Bottom, 180.0, parts, close)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_app::projects::Listed;

    /// A window whose repositories were opened at these times.
    fn state(rows: &[(&str, i64)]) -> State {
        let mut s = State::nowhere();
        // Never the file's.
        s.sidebar.order.orders = Some(Orders::default());
        s.repos.rows = rows
            .iter()
            .map(|(name, when)| Listed {
                root: Path::new("/r").join(name),
                name: name.to_string(),
                place: "/r".into(),
                worktrees: 1,
                when: Some(*when),
                missing: false,
                found: false,
            })
            .collect();
        s
    }

    fn shown(s: &State) -> Vec<String> {
        sidebar::standing(s, &List::Projects)
            .iter()
            .map(|p| String::from_utf8_lossy(p).replace("/r/", ""))
            .collect()
    }

    #[test]
    fn the_most_recent_goes_up_on_coming_back_and_never_under_the_pointer() {
        let mut s = state(&[("a", 1), ("b", 3), ("c", 2)]);
        let mut tx = Tx::default();
        poll(&mut s, &[], &[], &mut tx);
        assert_eq!(shown(&s), ["b", "c", "a"]);

        s.repos.rows[0].when = Some(9);
        poll(&mut s, &[], &[], &mut tx);
        assert_eq!(shown(&s), ["b", "c", "a"], "it stands still meanwhile");

        s.sidebar.order.pointed = true;
        s.sidebar.order.come_back();
        poll(&mut s, &[], &[], &mut tx);
        assert_eq!(shown(&s), ["b", "c", "a"], "the pointer is over it");

        pointed(&mut s, false, &mut tx);
        poll(&mut s, &[], &[], &mut tx);
        assert_eq!(shown(&s), ["a", "b", "c"]);
    }
}
