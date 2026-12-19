//! The repository's remotes, as the terminal draws them.
//!
//! The list, cursor, filter and removal arm are
//! [`gitten_app::panes::remotes::Remotes`], shared with every client. What
//! lives here is the terminal's spelling of a row, the ink it wears, the
//! scrollbar and the column budget — the drawing and input half.

use crate::screen::{Ink, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::remotes::{Remotes as Model, Row};
use gitten_core::host::Host;
use gitten_core::refs::Remote;
use gitten_core::runs::Run;
use std::ops::{Deref, DerefMut};

#[cfg(test)]
use gitten_core::refs::RefName;

/// The remotes pane: a shared model and the terminal's drawing around it.
pub struct Remotes {
    model: Model,
    cols: usize,
    bar: Bar,
}

impl Deref for Remotes {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Remotes {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Remotes {
    /// A successfully read list. An empty vector is one too — no remotes is
    /// a state, not a failure.
    pub fn new(remotes: Vec<Remote>) -> Self {
        Self {
            model: Model::new(remotes),
            cols: 0,
            bar: Bar::default(),
        }
    }

    /// The pane after a failed read: honest emptiness that is *not* the
    /// no-remotes line, no row to act on, and recoverable.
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
                "remotes unavailable",
                Ink::new(theme.chrome.error, theme.chrome.bg),
            ))
        } else if self.model.is_empty() {
            Some((
                "no remotes — n to add one",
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
                let armed = self.model.armed.is(&r.name);
                let urls = Ink::new(
                    match armed {
                        true => theme.chrome.error,
                        false => theme.chrome.dim,
                    },
                    bg,
                );
                let text = row_text(r);
                let name_len = r.name.to_string_lossy().len();
                let (head, rest) = text.split_at(name_len.min(text.len()));
                pen.put(head, name);
                pen.put(rest, urls);
                pen.wash(urls);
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
            return "0 remotes".into();
        }
        let shown = self.model.visible_len();
        let at = self
            .model
            .row_at(self.model.view.cursor())
            .map(|r| r.name.to_string_lossy().into_owned())
            .unwrap_or_default();
        format!(
            "{}/{shown} · {at}",
            (self.model.view.cursor() + 1).min(shown)
        )
    }
}

/// The row as it draws, spelled once at paint: the name, then every URL. A
/// remote with no URL says so — a real configuration, and the honest answer
/// to it.
fn row_text(row: &Row) -> String {
    let mut text = row.name.to_string_lossy().into_owned();
    if row.urls.is_empty() {
        text.push_str("  (no URL)");
    } else {
        for url in &row.urls {
            text.push_str("  ");
            text.push_str(url);
        }
    }
    text
}

/// The `view.*` vocabulary — the verbs themselves are the shared model's.
impl gitten_core::view::Scrollable for Remotes {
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

/// The [`Pane`] half of the remotes pane — the tenant contract over the
/// shared model and the terminal drawing.
impl crate::pane::Pane for Remotes {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "remotes"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Remotes::resize(self, cols, height);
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
        Remotes::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Remotes::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Remotes::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, _clicks: u8, extend: bool, host: &Host) {
        Remotes::press(self, col, row, extend, host);
    }

    fn drag(&mut self, _col: usize, row: isize, host: &Host) {
        Remotes::drag(self, row, host);
    }

    fn release(&mut self) {
        Remotes::release(self);
    }

    fn copy_text(&self) -> String {
        Remotes::copy_text(self)
    }

    fn selection(&self) -> String {
        Remotes::selection(self)
    }

    fn select_all(&mut self) {
        Remotes::select_all(self);
    }

    fn select_none(&mut self) -> bool {
        Remotes::select_none(self)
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

    fn remote(name: &str, urls: &[&str]) -> Remote {
        Remote {
            name: RefName::from(name),
            urls: urls.iter().map(|u| u.to_string()).collect(),
        }
    }

    #[test]
    fn rows_are_name_then_urls_and_empty_is_quiet() {
        let host = Host::new();
        let c = &host.theme.chrome;
        let (x, cols) = (7, 55);
        let mut screen = Screen::new(70, 6);
        let sentinel = Ink::new(0x112233, 0x445566);
        screen.clear(sentinel);

        let mut v = Remotes::new(vec![
            remote("origin", &["git@example.com:x.git", "push-only.example"]),
            remote("upstream", &[]),
        ]);
        v.resize(cols, 6);
        v.paint(&mut screen, x, 0, true, &host);

        let row = screen.row_text(0);
        assert!(row.contains("origin"), "{row:?}");
        assert!(row.contains("git@example.com:x.git"), "{row:?}");
        assert!(row.contains("push-only.example"), "{row:?}");
        // The name is the text ink, the URLs the furniture — one row, the
        // address ahead of where it points.
        assert_eq!(screen.ink(x, 0).unwrap().fg, c.fg);
        assert_eq!(screen.ink(x + "origin".len() + 2, 0).unwrap().fg, c.dim);
        // A remote with no URL says so rather than drawing a bare name.
        assert!(
            screen.row_text(1).contains("(no URL)"),
            "{:?}",
            screen.row_text(1)
        );
        // Nothing outside the pane's span changed.
        assert_eq!(screen.ink(x - 1, 0), Some(sentinel));
        assert_eq!(screen.ink(x + cols, 0), Some(sentinel));
        assert_eq!(screen.ink(x, 0).unwrap().bg, c.selection_bg);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"origin".as_slice())
        );

        let mut empty = Remotes::new(Vec::new());
        empty.resize(cols, 6);
        let mut screen = Screen::new(60, 6);
        empty.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("no remotes"),
            "{:?}",
            screen.row_text(0)
        );
        assert_eq!(empty.status(), "0 remotes");
        assert_eq!(empty.current(), None);

        let mut failed = Remotes::unavailable();
        failed.resize(cols, 6);
        let mut screen = Screen::new(60, 6);
        failed.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("remotes unavailable"),
            "{:?}",
            screen.row_text(0)
        );
        assert_eq!(failed.current(), None);
    }

    #[test]
    fn refresh_anchors_by_name_and_the_arm_dies_with_it() {
        let host = Host::new();
        let mut v = Remotes::new(vec![
            remote("origin", &["old.example"]),
            remote("fork", &["fork.example"]),
        ]);
        v.resize(30, 6);
        v.view.go_to(1);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"fork".as_slice())
        );

        // The selected remote survives the refresh — possibly re-pointed —
        // and the keyboard follows its name, not its row.
        v.replace(vec![
            remote("fork", &["moved.example"]),
            remote("origin", &["old.example"]),
        ]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"fork".as_slice())
        );
        assert_eq!(v.current_urls(), vec!["moved.example".to_string()]);

        // Gone wholesale: clamp onto what survives.
        v.replace(vec![remote("origin", &["old.example"])]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"origin".as_slice())
        );

        // The arm: first press asks, second press on the same row acts, a
        // refresh unconditionally disarms, and a keyboard move disarms.
        assert!(!v.confirm_or_arm_remove(&RefName::from("origin")));
        assert_eq!(
            v.armed.get().map(|n| n.as_bytes()),
            Some(b"origin".as_slice())
        );
        assert!(v.confirm_or_arm_remove(&RefName::from("origin")));
        assert_eq!(v.armed.get(), None);
        assert!(!v.confirm_or_arm_remove(&RefName::from("origin")));
        v.replace(vec![remote("origin", &["old.example"])]);
        assert_eq!(v.armed.get(), None, "a refresh disarms");
        v.confirm_or_arm_remove(&RefName::from("origin"));
        v.down();
        assert_eq!(v.armed.get(), None, "a keyboard move disarms");

        // A URL edit is not a refresh-shaped move of identity: the name
        // survives, and so does the cursor.
        let mut v = Remotes::new(vec![remote("origin", &["old.example"])]);
        v.resize(30, 6);
        v.replace(vec![remote("origin", &["new.example"])]);
        assert_eq!(v.view.cursor(), 0);
        v.press(3, 0, false, &host);
        assert_eq!(v.view.cursor(), 0, "the press landed on the same row");

        // And the empty answer a selection is: no range here, ever.
        assert_eq!(v.selection(), "");
        assert!(!v.select_none());
    }
}
