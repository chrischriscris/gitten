//! The repository's stash stack, as the terminal draws it.
//!
//! The list, cursor, filter and drop arm are
//! [`gitten_app::panes::stashes::Stashes`], shared with every client. What
//! lives here is the terminal's spelling of a row, the ink it wears, the
//! scrollbar and the column budget — the drawing and input half.

use crate::screen::{Ink, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::stashes::Stashes as Model;
use gitten_core::host::Host;
use gitten_core::refs::Stash;
use gitten_core::runs::Run;
use std::ops::{Deref, DerefMut};

#[cfg(test)]
use gitten_core::refs::StashId;

/// The stash pane: a shared model and the terminal's drawing around it.
pub struct Stashes {
    model: Model,
    cols: usize,
    bar: Bar,
}

impl Deref for Stashes {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Stashes {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Stashes {
    /// A successfully read stack. An empty vector is one too — nothing
    /// parked is a state, not a failure.
    pub fn new(stashes: Vec<Stash>) -> Self {
        Self {
            model: Model::new(stashes),
            cols: 0,
            bar: Bar::default(),
        }
    }

    /// The pane after a failed read: honest emptiness that is *not* the
    /// empty-stack line, no row to act on, and recoverable.
    pub fn unavailable() -> Self {
        Self {
            model: Model::unavailable(),
            cols: 0,
            bar: Bar::default(),
        }
    }

    /// The glyphs the scrollbar is drawn with. `--ascii`, or an extension.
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

    /// What `copy.selection` copies here: the address, then the message.
    pub fn copy_text(&self) -> String {
        self.model.cursor_text()
    }

    /// What the *mouse* has selected: nothing, ever.
    pub fn selection(&self) -> String {
        String::new()
    }

    pub fn select_all(&mut self) {}

    pub fn select_none(&mut self) -> bool {
        false
    }

    // ------------------------------------------------------------- the drawing

    /// Draws the visible rows into `screen`, at `x` of row `y` onward, inside
    /// this pane's own columns.
    pub fn paint(&self, screen: &mut Screen, x: usize, y: usize, focused: bool, host: &Host) {
        let theme = &host.theme;
        let blank = Ink::new(theme.chrome.dim, theme.chrome.bg);
        // An empty or unreadable stack is one quiet line, and which line says
        // which: a successful read of an empty stack is `nothing stashed`, a
        // failed read is `stash list unavailable` — never the one drawn as
        // the other, because the first asserts a read that happened and the
        // second admits one that did not.
        let quiet = if !self.model.available() {
            Some((
                "stash list unavailable",
                Ink::new(theme.chrome.error, theme.chrome.bg),
            ))
        } else if self.model.is_empty() {
            Some((
                "nothing stashed",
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
                let address = Ink::new(theme.chrome.dim, bg);
                let armed = self
                    .model
                    .armed
                    .get()
                    .is_some_and(|id| id.index == r.index && id.commit == r.commit);
                let body = Ink::new(
                    match armed {
                        true => theme.chrome.error,
                        false => theme.chrome.fg,
                    },
                    bg,
                );
                pen.put(&r.title, address);
                pen.put(" ", address);
                pen.put(&r.message, body);
                // The background runs to the pane's edge, the way every list
                // row here does — a bar that stops after the last character
                // is a ragged margin down the stack.
                pen.wash(body);
            }
        }
    }

    /// The bar at the edge geometry [`App::paint_scrollbar`] hands it. The
    /// pane does not choose.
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

    /// One line describing the pane, for whatever draws a status bar: where
    /// the keyboard is, over what is parked — or, on the two states that are
    /// not a readable stack, the one word that says which state it is.
    pub fn status(&self) -> String {
        if !self.model.available() {
            return "unavailable".into();
        }
        if self.model.is_empty() {
            return "0 parked".into();
        }
        let shown = self.model.visible_len();
        let at = self
            .model
            .row_at(self.model.view.cursor())
            .map(|r| r.title.as_str())
            .unwrap_or("");
        format!(
            "{}/{shown} · {at}",
            (self.model.view.cursor() + 1).min(shown)
        )
    }
}

/// The `view.*` vocabulary — the verbs themselves are the shared model's.
impl gitten_core::view::Scrollable for Stashes {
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

/// The [`Pane`] half of the stash stack — the tenant contract over the shared
/// model and the terminal drawing.
impl crate::pane::Pane for Stashes {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "stashes"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Stashes::resize(self, cols, height);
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
        Stashes::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Stashes::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Stashes::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, _clicks: u8, extend: bool, host: &Host) {
        Stashes::press(self, col, row, extend, host);
    }

    fn drag(&mut self, _col: usize, row: isize, host: &Host) {
        Stashes::drag(self, row, host);
    }

    fn release(&mut self) {
        Stashes::release(self);
    }

    fn copy_text(&self) -> String {
        Stashes::copy_text(self)
    }

    fn selection(&self) -> String {
        Stashes::selection(self)
    }

    fn select_all(&mut self) {
        Stashes::select_all(self);
    }

    fn select_none(&mut self) -> bool {
        Stashes::select_none(self)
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

    /// Two entries, newest first as the read gives them — the shape every
    /// drawing assertion below is pinned to.
    fn stack() -> Vec<Stash> {
        vec![
            Stash {
                index: 0,
                message: "On main: wip things".into(),
                commit: "aaa".into(),
            },
            Stash {
                index: 1,
                message: "On dev: other work".into(),
                commit: "bbb".into(),
            },
        ]
    }

    /// Twenty entries, so the pane has something a wheel and a thumb can
    /// actually move.
    fn tall_stack() -> Vec<Stash> {
        (0..20)
            .map(|i| Stash {
                index: i,
                message: format!("On branch {i}: parked work"),
                commit: format!("c{i:02}"),
            })
            .collect()
    }

    #[test]
    fn an_empty_stack_is_a_slanted_quiet_line() {
        let host = Host::new();
        let mut v = Stashes::new(Vec::new());
        v.resize(30, 3);
        let mut screen = Screen::new(30, 3);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        v.paint(&mut screen, 0, 0, true, &host);
        assert!(screen.row_text(0).contains("nothing stashed"));
        let ink = screen.ink(0, 0).unwrap();
        assert!(ink.italic, "the quiet line lost its slant");
        assert_eq!(ink.fg, host.theme.chrome.faint);
    }

    #[test]
    fn stash_rows_are_address_then_message_and_empty_is_quiet() {
        let host = Host::new();
        let c = &host.theme.chrome;
        // Painted at a nonzero x, in a pane narrower than the screen: the
        // pane is a guest in the row, and whatever it draws stops at its own
        // edge. The sentinel proves nothing outside the span took a cell.
        let (x, cols) = (7, 30);
        let mut screen = Screen::new(44, 6);
        let sentinel = Ink::new(0x112233, 0x445566);
        screen.clear(sentinel);

        let mut v = Stashes::new(stack());
        v.resize(cols, 6);
        v.paint(&mut screen, x, 0, true, &host);

        // Address first, in the furniture ink, then the message in the
        // normal text ink — one row, address ahead of what it names.
        let row = screen.row_text(0);
        assert!(row.contains("stash@{0}"), "{row:?}");
        assert!(row.contains("On main: wip things"), "{row:?}");
        let at = |needle: &str| row.find(needle).expect(needle) + x;
        assert_eq!(screen.ink(at("stash@{0}"), 0).unwrap().fg, c.dim);
        assert_eq!(screen.ink(at("On main"), 0).unwrap().fg, c.fg);
        // The keyboard is on the row, so the cursor background is the row's
        // — and only this row's.
        assert_eq!(screen.ink(x, 0).unwrap().bg, c.selection_bg);
        assert_eq!(screen.ink(x, 1).unwrap().bg, c.bg);
        assert!(screen.row_text(1).contains("stash@{1}"));
        // Nothing outside the pane's span changed.
        assert_eq!(screen.ink(x - 1, 0), Some(sentinel));
        assert_eq!(screen.ink(x + cols, 0), Some(sentinel));
        assert_eq!(v.status(), "1/2 · stash@{0}");
        assert_eq!(v.current().map(|id| id.index), Some(0));

        // Unfocused, the cursor background goes; the row stays drawn.
        let mut screen = Screen::new(44, 6);
        v.paint(&mut screen, x, 0, false, &host);
        assert_eq!(screen.ink(x, 0).unwrap().bg, c.bg);
        assert!(screen.row_text(0).contains("stash@{0}"));

        // An empty stack is a quiet line — and *only* emptiness says so.
        let mut empty = Stashes::new(Vec::new());
        empty.resize(cols, 6);
        let mut screen = Screen::new(44, 6);
        empty.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("nothing stashed"),
            "{:?}",
            screen.row_text(0)
        );
        assert!(!screen.row_text(0).contains("unavailable"));
        assert_eq!(empty.status(), "0 parked");
        assert_eq!(empty.current(), None);

        // A read that failed says so, and is never drawn as success.
        let mut failed = Stashes::unavailable();
        failed.resize(cols, 6);
        let mut screen = Screen::new(44, 6);
        failed.paint(&mut screen, x, 0, true, &host);
        assert!(
            screen.row_text(0).contains("stash list unavailable"),
            "{:?}",
            screen.row_text(0)
        );
        assert!(!screen.row_text(0).contains("nothing stashed"));
        assert_eq!(failed.status(), "unavailable");
        assert_eq!(
            failed.current(),
            None,
            "an unavailable stack exposes no row to act on"
        );
        assert_eq!(failed.copy_text(), "");
    }

    #[test]
    fn armed_row_wears_the_error_ink_unfocused_and_survives_a_paint() {
        let host = Host::new();
        let mut v = Stashes::new(tall_stack());
        v.resize(30, 6);
        let id = StashId {
            index: 0,
            commit: "c00".into(),
        };
        assert!(!v.confirm_or_arm_drop(&id));

        // Merely painting the pane unfocused, then focused — the focus round
        // trip — moves nothing: the question sits on its row.
        let mut screen = Screen::new(44, 6);
        v.paint(&mut screen, 0, 0, false, &host);
        assert_eq!(v.armed.get(), Some(&id));
        // The armed row wears the error ink with the keyboard *elsewhere*:
        // the address keeps its furniture ink, the message is the thing
        // being asked about, and neither waits for focus.
        let c = &host.theme.chrome;
        assert_eq!(screen.ink(0, 0).unwrap().fg, c.dim);
        assert_eq!(screen.ink(11, 0).unwrap().fg, c.error);
        v.paint(&mut screen, 0, 0, true, &host);
        assert_eq!(
            v.armed.get(),
            Some(&id),
            "the focus round trip moved nothing"
        );
        assert_eq!(screen.ink(11, 0).unwrap().fg, c.error);
    }
}
