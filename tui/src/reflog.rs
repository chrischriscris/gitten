//! Where HEAD has been, newest first — the terminal's drawing.
//!
//! The list, cursor, filter and recovery arm are
//! [`gitten_app::panes::reflog::Reflog`], shared with every client. What
//! lives here is the terminal's spelling of a row, the ink it wears, the
//! scrollbar and the column budget — the drawing and input half.

use crate::screen::{Ink, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::reflog::{Reflog as Model, Row};
use gitten_core::host::Host;
use gitten_core::refs::ReflogEntry;
use gitten_core::runs::Run;
use std::ops::{Deref, DerefMut};

/// The reflog pane: a shared model and the terminal's drawing around it.
pub struct Reflog {
    model: Model,
    cols: usize,
    bar: Bar,
}

impl Deref for Reflog {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Reflog {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Reflog {
    /// A successfully read list. An empty vector is one too — an unborn
    /// branch has no entries, which is a state, not a failure.
    pub fn new(entries: Vec<ReflogEntry>) -> Self {
        Self {
            model: Model::new(entries),
            cols: 0,
            bar: Bar::default(),
        }
    }

    /// The pane after a failed read: honest emptiness that is *not* the
    /// empty-reflog line, no row to act on, and recoverable.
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
                "reflog unavailable",
                Ink::new(theme.chrome.error, theme.chrome.bg),
            ))
        } else if self.model.is_empty() {
            Some((
                "no reflog entries — nowhere HEAD has been yet",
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
                let selector = Ink::new(theme.chrome.fg, bg);
                let armed = self.model.armed.get().is_some_and(|(s, c)| {
                    s.as_str() == r.selector.as_str() && c.as_str() == r.commit.as_str()
                });
                let rest = Ink::new(
                    match armed {
                        true => theme.chrome.error,
                        false => theme.chrome.dim,
                    },
                    bg,
                );
                let text = row_text(r);
                let selector_len = r.selector.len();
                let (head, tail) = text.split_at(selector_len.min(text.len()));
                pen.put(head, selector);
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
            return "0 entries".into();
        }
        let shown = self.model.visible_len();
        let at = self
            .model
            .row_at(self.model.view.cursor())
            .map(|r| r.selector.clone())
            .unwrap_or_default();
        format!(
            "{}/{shown} · {at}",
            (self.model.view.cursor() + 1).min(shown)
        )
    }
}

/// The row as it draws: the selector the verbs address, the commit it names,
/// and the message saying what kind of move it was.
fn row_text(row: &Row) -> String {
    format!("{}  {}  {}", row.selector, row.commit, row.message)
}

/// The `view.*` vocabulary — the verbs themselves are the shared model's.
impl gitten_core::view::Scrollable for Reflog {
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

/// The [`Pane`] half of the reflog pane — the tenant contract over the shared
/// model and the terminal drawing.
impl crate::pane::Pane for Reflog {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "reflog"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Reflog::resize(self, cols, height);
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
        Reflog::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Reflog::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Reflog::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, _clicks: u8, extend: bool, host: &Host) {
        Reflog::press(self, col, row, extend, host);
    }

    fn drag(&mut self, _col: usize, row: isize, host: &Host) {
        Reflog::drag(self, row, host);
    }

    fn release(&mut self) {
        Reflog::release(self);
    }

    fn copy_text(&self) -> String {
        Reflog::copy_text(self)
    }

    fn selection(&self) -> String {
        Reflog::selection(self)
    }

    fn select_all(&mut self) {
        Reflog::select_all(self);
    }

    fn select_none(&mut self) -> bool {
        Reflog::select_none(self)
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

    fn entry(commit: &str, selector: &str, message: &str) -> ReflogEntry {
        ReflogEntry {
            commit: commit.into(),
            selector: selector.into(),
            message: message.into(),
            time: None,
        }
    }

    #[test]
    fn rows_are_selector_then_commit_then_message_and_empty_is_quiet() {
        let host = Host::new();
        let c = &host.theme.chrome;
        let (x, cols) = (7, 60);
        let mut screen = Screen::new(75, 6);
        let sentinel = Ink::new(0x112233, 0x445566);
        screen.clear(sentinel);

        let mut v = Reflog::new(vec![
            entry("bbb222", "HEAD@{0}", "commit: third"),
            entry(
                "aaa111",
                "HEAD@{1}",
                "checkout: moving from main to feature",
            ),
        ]);
        v.resize(cols, 6);
        v.paint(&mut screen, x, 0, true, &host);

        let row = screen.row_text(0);
        assert!(row.contains("HEAD@{0}"), "{row:?}");
        assert!(row.contains("bbb222"), "{row:?}");
        assert!(row.contains("commit: third"), "{row:?}");
        assert_eq!(screen.ink(x, 0).unwrap().fg, c.fg);
        let checkout = screen.row_text(1);
        assert!(checkout.contains("moving from main"), "{checkout:?}");
        assert_eq!(screen.ink(x - 1, 0), Some(sentinel));
        assert_eq!(screen.ink(x + cols, 0), Some(sentinel));
        assert_eq!(
            v.current().as_ref().map(|e| e.selector.clone()),
            Some("HEAD@{0}".to_string())
        );

        let mut empty = Reflog::new(Vec::new());
        empty.resize(cols, 6);
        let mut screen = Screen::new(70, 6);
        empty.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("nowhere HEAD has been"),
            "{:?}",
            screen.row_text(0)
        );
        assert_eq!(empty.status(), "0 entries");
        assert_eq!(empty.current(), None);

        let mut failed = Reflog::unavailable();
        failed.resize(cols, 6);
        let mut screen = Screen::new(70, 6);
        failed.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("reflog unavailable"),
            "{:?}",
            screen.row_text(0)
        );
        assert_eq!(failed.current(), None);
    }

    #[test]
    fn refresh_anchors_by_commit_and_message_and_the_arm_needs_both() {
        let mut v = Reflog::new(vec![
            entry("bbb222", "HEAD@{0}", "commit: third"),
            entry("aaa111", "HEAD@{1}", "commit: second"),
        ]);
        v.resize(30, 6);
        v.view.go_to(1);
        assert_eq!(
            v.current().as_ref().map(|e| e.commit.clone()),
            Some("aaa111".to_string())
        );

        // A new move renumbers every selector; the keyboard follows what
        // the entry was, not where it sat.
        v.replace(vec![
            entry("ccc333", "HEAD@{0}", "commit: fourth"),
            entry("bbb222", "HEAD@{1}", "commit: third"),
            entry("aaa111", "HEAD@{2}", "commit: second"),
        ]);
        assert_eq!(
            v.current().as_ref().map(|e| e.selector.clone()),
            Some("HEAD@{2}".to_string())
        );

        // The arm needs both halves: the selector alone is not enough once
        // rows slide.
        assert!(!v.confirm_or_arm_recover("HEAD@{2}", "aaa111"));
        assert!(v.confirm_or_arm_recover("HEAD@{2}", "aaa111"));
        assert_eq!(v.armed.get(), None);
        // A pair that matches nothing standing re-arms and asks again —
        // it can never spend: only the exact standing pair confirms.
        assert!(!v.confirm_or_arm_recover("HEAD@{2}", "bbb222"));
        assert_eq!(
            v.armed.get().cloned(),
            Some(("HEAD@{2}".to_string(), "bbb222".to_string())),
            "a moved row re-arms, never spends"
        );
        assert!(v.confirm_or_arm_recover("HEAD@{2}", "bbb222"));
        v.replace(vec![entry("aaa111", "HEAD@{0}", "commit: second")]);
        assert_eq!(v.armed.get(), None, "a refresh disarms");
        v.confirm_or_arm_recover("HEAD@{0}", "aaa111");
        v.down();
        assert_eq!(v.armed.get(), None, "a keyboard move disarms");

        assert_eq!(v.selection(), "");
        assert!(!v.select_none());
    }
}
