//! The repository's tags, as the terminal draws them.
//!
//! The list, cursor, filter and deletion arm are
//! [`gitten_app::panes::tags::Tags`], shared with every client. What lives
//! here is the terminal's spelling of a row, the ink it wears, the
//! scrollbar and the column budget — the drawing and input half.

use crate::screen::{Ink, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::tags::{Row, Tags as Model};
use gitten_core::host::Host;
use gitten_core::refs::Tag;
use gitten_core::runs::Run;
use std::ops::{Deref, DerefMut};

#[cfg(test)]
use gitten_core::refs::RefName;

/// The tags pane: a shared model and the terminal's drawing around it.
pub struct Tags {
    model: Model,
    cols: usize,
    bar: Bar,
}

impl Deref for Tags {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Tags {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Tags {
    /// A successfully read list. An empty vector is one too — no tags is a
    /// state, not a failure.
    pub fn new(tags: Vec<Tag>) -> Self {
        Self {
            model: Model::new(tags),
            cols: 0,
            bar: Bar::default(),
        }
    }

    /// The pane after a failed read: honest emptiness that is *not* the
    /// no-tags line, no row to act on, and recoverable.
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
                "tags unavailable",
                Ink::new(theme.chrome.error, theme.chrome.bg),
            ))
        } else if self.model.is_empty() {
            Some((
                "no tags — n to name one",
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
                let rest = Ink::new(
                    match armed {
                        true => theme.chrome.error,
                        false => theme.chrome.dim,
                    },
                    bg,
                );
                let text = row_text(r);
                let name_len = r.name.to_string_lossy().len();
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
            return "0 tags".into();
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

/// The row as it draws: the name, the abbreviated commit it names, and the
/// subject — or the lightweight word, which is a state and not a failure.
fn row_text(row: &Row) -> String {
    let mut text = row.name.to_string_lossy().into_owned();
    text.push_str("  ");
    text.push_str(&row.commit.chars().take(7).collect::<String>());
    text.push_str("  ");
    // An annotated tag with an empty message is still annotated — only
    // a bare ref is lightweight, and the row must not confuse the two.
    match (row.annotated, row.subject.as_deref()) {
        (_, Some(subject)) => text.push_str(subject),
        (true, None) => text.push_str("(annotated, no message)"),
        (false, None) => text.push_str("(lightweight)"),
    }
    text
}

/// The `view.*` vocabulary — the verbs themselves are the shared model's.
impl gitten_core::view::Scrollable for Tags {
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

/// The [`Pane`] half of the tags pane — the tenant contract over the shared
/// model and the terminal drawing.
impl crate::pane::Pane for Tags {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "tags"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Tags::resize(self, cols, height);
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
        Tags::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Tags::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Tags::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, _clicks: u8, extend: bool, host: &Host) {
        Tags::press(self, col, row, extend, host);
    }

    fn drag(&mut self, _col: usize, row: isize, host: &Host) {
        Tags::drag(self, row, host);
    }

    fn release(&mut self) {
        Tags::release(self);
    }

    fn copy_text(&self) -> String {
        Tags::copy_text(self)
    }

    fn selection(&self) -> String {
        Tags::selection(self)
    }

    fn select_all(&mut self) {
        Tags::select_all(self);
    }

    fn select_none(&mut self) -> bool {
        Tags::select_none(self)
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

    fn tag(name: &str, commit: &str, annotated: bool, subject: Option<&str>) -> Tag {
        Tag {
            name: RefName::from(name),
            commit: commit.into(),
            annotated,
            subject: subject.map(str::to_string),
        }
    }

    #[test]
    fn rows_are_name_then_commit_then_subject_and_empty_is_quiet() {
        let host = Host::new();
        let c = &host.theme.chrome;
        let (x, cols) = (7, 55);
        let mut screen = Screen::new(70, 6);
        let sentinel = Ink::new(0x112233, 0x445566);
        screen.clear(sentinel);

        let mut v = Tags::new(vec![
            tag("v2.0", "aaa111bbb222", true, Some("release two")),
            tag("v1", "ccc333ddd444", false, None),
        ]);
        v.resize(cols, 6);
        v.paint(&mut screen, x, 0, true, &host);

        let row = screen.row_text(0);
        assert!(row.contains("v2.0"), "{row:?}");
        assert!(row.contains("aaa111b"), "{row:?}");
        assert!(row.contains("release two"), "{row:?}");
        assert_eq!(screen.ink(x, 0).unwrap().fg, c.fg);
        // A lightweight tag says so rather than drawing a bare commit.
        let bare = screen.row_text(1);
        assert!(bare.contains("v1"), "{bare:?}");
        assert!(bare.contains("(lightweight)"), "{bare:?}");
        // Nothing outside the pane's span changed.
        assert_eq!(screen.ink(x - 1, 0), Some(sentinel));
        assert_eq!(screen.ink(x + cols, 0), Some(sentinel));
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2.0".as_slice())
        );

        let mut empty = Tags::new(Vec::new());
        empty.resize(cols, 6);
        let mut screen = Screen::new(60, 6);
        empty.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("no tags"),
            "{:?}",
            screen.row_text(0)
        );
        assert_eq!(empty.status(), "0 tags");
        assert_eq!(empty.current(), None);

        let mut failed = Tags::unavailable();
        failed.resize(cols, 6);
        let mut screen = Screen::new(60, 6);
        failed.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("tags unavailable"),
            "{:?}",
            screen.row_text(0)
        );
        assert_eq!(failed.current(), None);
    }

    #[test]
    fn refresh_anchors_by_name_and_the_arm_dies_with_it() {
        let mut v = Tags::new(vec![
            tag("v1", "aaa111bbb222", false, None),
            tag("v2", "ccc333ddd444", true, Some("two")),
        ]);
        v.resize(30, 6);
        v.view.go_to(1);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2".as_slice())
        );

        v.replace(vec![
            tag("v2", "ccc333ddd444", true, Some("two")),
            tag("v1", "aaa111bbb222", false, None),
        ]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v2".as_slice())
        );

        v.replace(vec![tag("v1", "aaa111bbb222", false, None)]);
        assert_eq!(
            v.current().as_ref().map(|n| n.as_bytes()),
            Some(b"v1".as_slice())
        );

        assert!(!v.confirm_or_arm_delete(&RefName::from("v1")));
        assert!(v.confirm_or_arm_delete(&RefName::from("v1")));
        assert_eq!(v.armed.get(), None);
        assert!(!v.confirm_or_arm_delete(&RefName::from("v1")));
        v.replace(vec![tag("v1", "aaa111bbb222", false, None)]);
        assert_eq!(v.armed.get(), None, "a refresh disarms");
        v.confirm_or_arm_delete(&RefName::from("v1"));
        v.down();
        assert_eq!(v.armed.get(), None, "a keyboard move disarms");

        assert_eq!(v.selection(), "");
        assert!(!v.select_none());
    }
}
