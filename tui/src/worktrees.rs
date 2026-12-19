//! The repository's worktrees, as the terminal draws them.
//!
//! The list, cursor, filter and removal arm are
//! [`gitten_app::panes::worktrees::Worktrees`], shared with every client.
//! What lives here is the terminal's spelling of a row, the ink it wears,
//! the scrollbar and the column budget — the drawing and input half.

use crate::screen::{Ink, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::worktrees::{Row, Worktrees as Model};
use gitten_core::host::Host;
use gitten_core::runs::Run;
use gitten_core::worktrees::Worktree;
use std::ops::{Deref, DerefMut};

/// The worktrees pane: a shared model and the terminal's drawing around it.
pub struct Worktrees {
    model: Model,
    cols: usize,
    bar: Bar,
}

impl Deref for Worktrees {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Worktrees {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Worktrees {
    /// A successfully read list. An empty vector is one too — but a
    /// repository always lists at least itself, so emptiness here is the
    /// shape a backend that cannot answer takes, and it draws as such.
    pub fn new(worktrees: Vec<Worktree>, here: &[u8]) -> Self {
        Self {
            model: Model::new(worktrees, here),
            cols: 0,
            bar: Bar::default(),
        }
    }

    /// The pane after a failed read: honest emptiness that is *not* the
    /// empty line, no row to act on, and recoverable.
    pub fn unavailable() -> Self {
        Self {
            model: Model::unavailable(),
            cols: 0,
            bar: Bar::default(),
        }
    }

    pub fn set_bar(&mut self, bar: Bar) {
        self.bar = bar;
    }

    pub fn resize(&mut self, cols: usize, height: usize) {
        self.cols = cols;
        self.model.set_height(height);
    }

    // ---------------------------------------------------------------- the mouse

    pub fn press(&mut self, _col: usize, row: usize, _extend: bool, _host: &Host) {
        self.model.press(row);
    }

    pub fn drag(&mut self, row: isize, _host: &Host) {
        self.model.drag(row);
    }

    pub fn release(&mut self) {
        self.model.release();
    }

    // ------------------------------------------------------- copy and selection

    pub fn copy_text(&self) -> String {
        self.model
            .row_at(self.model.view.cursor())
            .map(row_text)
            .unwrap_or_default()
    }

    pub fn selection(&self) -> String {
        String::new()
    }

    pub fn select_all(&mut self) {}

    pub fn select_none(&mut self) -> bool {
        false
    }

    // ------------------------------------------------------------- the drawing

    pub fn paint(&self, screen: &mut Screen, x: usize, y: usize, focused: bool, host: &Host) {
        let theme = &host.theme;
        let blank = Ink::new(theme.chrome.dim, theme.chrome.bg);
        let quiet = if !self.model.available() {
            Some((
                "worktrees unavailable",
                Ink::new(theme.chrome.error, theme.chrome.bg),
            ))
        } else if self.model.is_empty() {
            Some((
                "no worktrees",
                Ink {
                    italic: true,
                    ..Ink::new(theme.chrome.faint, theme.chrome.bg)
                },
            ))
        } else {
            None
        };
        if let Some((text, ink)) = quiet {
            let mut pen = screen.span(y, x, self.cols);
            pen.put(text, ink);
            pen.wash(blank);
        } else {
            for i in 0..self.model.view.height() {
                let row = y + i;
                let mut pen = screen.span(row, x, self.cols);
                let Some(vis) = self.model.view.row_at(i) else {
                    pen.wash(blank);
                    continue;
                };
                let Some(r) = self.model.row_at(vis) else {
                    pen.wash(blank);
                    continue;
                };
                let bg = match focused && vis == self.model.view.cursor() {
                    true => theme.chrome.selection_bg,
                    false => theme.chrome.bg,
                };
                let name = Ink::new(theme.chrome.fg, bg);
                let armed = self.model.armed.get().is_some_and(|(p, _)| p == &r.path);
                let rest = Ink::new(
                    match armed || r.lock.is_some() || r.prunable.is_some() {
                        true => theme.chrome.error,
                        false => theme.chrome.dim,
                    },
                    bg,
                );
                let text = row_text(r);
                let name_len = String::from_utf8_lossy(&r.path).len();
                let (head, tail) = text.split_at(name_len.min(text.len()));
                pen.put(head, name);
                pen.put(tail, rest);
                pen.wash(rest);
            }
        }
    }

    pub fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        scrollbar::paint(screen, self.bar, x, divider, y, &self.model.view, host);
    }

    pub fn status(&self) -> String {
        if !self.model.available() {
            return "unavailable".into();
        }
        if self.model.is_empty() {
            return "0 worktrees".into();
        }
        let shown = self.model.visible_len();
        let at = self
            .model
            .row_at(self.model.view.cursor())
            .map(|r| String::from_utf8_lossy(&r.path).into_owned())
            .unwrap_or_default();
        format!(
            "{}/{shown} · {at}",
            (self.model.view.cursor() + 1).min(shown)
        )
    }
}

/// The row as it draws: the path, what it holds, and the states — locked,
/// prunable, this checkout — that change what the verbs may do.
fn row_text(row: &Row) -> String {
    let mut text = String::from_utf8_lossy(&row.path).into_owned();
    text.push_str("  ");
    match (row.bare, row.branch.as_deref()) {
        (true, _) => text.push_str("(bare)"),
        (false, Some(branch)) => text.push_str(&String::from_utf8_lossy(branch)),
        (false, None) => {
            text.push_str("(detached ");
            text.push_str(&row.head.chars().take(7).collect::<String>());
            text.push(')');
        }
    }
    if let Some(reason) = row.lock.as_deref() {
        text.push_str("  (locked");
        if !reason.is_empty() {
            text.push_str(": ");
            text.push_str(reason);
        }
        text.push(')');
    }
    if let Some(reason) = row.prunable.as_deref() {
        text.push_str("  (prunable");
        if !reason.is_empty() {
            text.push_str(": ");
            text.push_str(reason);
        }
        text.push(')');
    }
    if row.here {
        text.push_str("  (this checkout)");
    }
    text
}

/// The `view.*` vocabulary — the verbs themselves are the shared model's.
impl gitten_core::view::Scrollable for Worktrees {
    fn down(&mut self) {
        self.model.down();
    }
    fn up(&mut self) {
        self.model.up();
    }
    fn page(&mut self, pages: isize) {
        self.model.page(pages);
    }
    fn scroll_y(&mut self, rows: isize) {
        self.model.scroll_y(rows);
    }
    fn to_top(&mut self) {
        self.model.to_top();
    }
    fn to_bottom(&mut self) {
        self.model.to_bottom();
    }
}

/// The [`Pane`] half of the worktrees pane — the tenant contract over the
/// shared model and the terminal drawing.
impl crate::pane::Pane for Worktrees {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "worktrees"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Worktrees::resize(self, cols, height);
    }

    fn paint(
        &self,
        screen: &mut Screen,
        x: usize,
        y: usize,
        focused: bool,
        host: &Host,
        _out: &mut Vec<Run>,
    ) {
        Worktrees::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Worktrees::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Worktrees::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, _clicks: u8, extend: bool, host: &Host) {
        Worktrees::press(self, col, row, extend, host);
    }

    fn drag(&mut self, _col: usize, row: isize, host: &Host) {
        Worktrees::drag(self, row, host);
    }

    fn release(&mut self) {
        Worktrees::release(self);
    }

    fn copy_text(&self) -> String {
        Worktrees::copy_text(self)
    }

    fn selection(&self) -> String {
        Worktrees::selection(self)
    }

    fn select_all(&mut self) {
        Worktrees::select_all(self);
    }

    fn select_none(&mut self) -> bool {
        Worktrees::select_none(self)
    }

    fn search_query(&self) -> Option<&str> {
        self.model.query()
    }

    fn search_note(&self) -> Option<String> {
        self.model.filter_note()
    }

    fn search_edit(&mut self, query: &str) {
        self.model.apply_query(query);
    }

    fn search_clear(&mut self) {
        self.model.clear_search();
    }

    fn search_next(&mut self, by: isize) {
        self.model.next_match(by);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wt(path: &str, branch: Option<&str>, lock: bool) -> Worktree {
        Worktree {
            path: path.as_bytes().to_vec(),
            head: "abcdef0123456789".into(),
            branch: branch.map(|b| b.as_bytes().to_vec()),
            bare: false,
            lock: lock.then(|| "held".into()),
            prunable: None,
        }
    }

    #[test]
    fn rows_name_path_state_and_this_checkout_and_empty_is_quiet() {
        let host = Host::new();
        let (x, cols) = (7, 60);
        let mut screen = Screen::new(75, 6);

        let mut v = Worktrees::new(
            vec![
                wt("/repo", Some("main"), false),
                wt("/repo/feature", Some("feature"), false),
                wt("/repo/held", None, true),
            ],
            b"/repo",
        );
        v.resize(cols, 6);
        v.paint(&mut screen, x, 0, true, &host);

        let row = screen.row_text(0);
        assert!(row.contains("/repo"), "{row:?}");
        assert!(row.contains("main"), "{row:?}");
        assert!(row.contains("(this checkout)"), "{row:?}");
        let bare = screen.row_text(1);
        assert!(bare.contains("/repo/feature"), "{bare:?}");
        let held = screen.row_text(2);
        assert!(held.contains("(locked: held)"), "{held:?}");
        assert!(v.current_is_here());
        v.down();
        assert!(!v.current_is_here());
        assert_eq!(v.current(), Some(b"/repo/feature".to_vec()));

        assert!(!v.confirm_or_arm_remove(b"/repo/feature", false));
        assert!(v.confirm_or_arm_remove(b"/repo/feature", false));
        assert_eq!(v.armed(), None, "spending clears");
        assert!(!v.confirm_or_arm_remove(b"/repo/feature", false));
        v.upgrade_to_force(b"/repo/feature");
        assert_eq!(
            v.armed(),
            Some((b"/repo/feature".to_vec(), true)),
            "the dirty upgrade"
        );
        assert!(v.confirm_or_arm_remove(b"/repo/feature", true));
        assert_eq!(v.armed(), None, "spending the upgrade clears");
        v.replace(vec![wt("/repo", Some("main"), false)], b"/repo");
        assert_eq!(v.armed(), None, "a refresh disarms");
        assert_eq!(v.status(), "1/1 · /repo");

        let mut empty = Worktrees::new(Vec::new(), b"/repo");
        empty.resize(cols, 6);
        let mut screen = Screen::new(75, 6);
        empty.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("no worktrees"),
            "{:?}",
            screen.row_text(0)
        );
        assert_eq!(empty.current(), None);
    }
}
