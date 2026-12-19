//! The repository's branches, as the terminal draws them.
//!
//! The rows, cursor, filter, sections, delete arm and degraded-read warning
//! are [`gitten_app::panes::branches::Branches`], shared with every client.
//! What lives here is the terminal's spelling of a row, its marks and inks,
//! the scrollbar and the column budget — the drawing and input half.

use crate::screen::{width, Ink, Pen, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::branches::Branches as Model;
pub use gitten_app::panes::branches::{delete_question, prepare, Prepared, Row, Target};
use gitten_core::host::Host;
use gitten_core::runs::Run;
use gitten_core::theme::Rgb;
use std::ops::{Deref, DerefMut};

/// What each kind of ref row opens with: one character, decided by the
/// constructor and not by the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marks {
    /// A local branch HEAD is not on.
    pub local: &'static str,
    /// A remote-tracking copy of elsewhere.
    pub remote: &'static str,
    /// The branch HEAD sits on.
    pub current: &'static str,
}

impl Default for Marks {
    fn default() -> Self {
        Self {
            local: "•",
            remote: "○",
            current: "●",
        }
    }
}

impl Marks {
    /// Nothing outside ASCII, for a terminal or a font that cannot draw the
    /// rest. Current stays distinguishable from another local by shape.
    pub fn ascii() -> Self {
        Self {
            local: "o",
            remote: "o",
            current: "*",
        }
    }
}

/// The header label of a branches pane whose ref reads failed.
pub fn unavailable_label(describe: &str) -> String {
    gitten_core::list::label(describe, ["branches unavailable"])
}

/// The branches pane: a shared model and the terminal's drawing around it.
pub struct Branches {
    model: Model,
    cols: usize,
    bar: Bar,
    /// The marks every ref row opens with. Constructor-owned, so `--ascii`
    /// never grows a branch in paint.
    marks: Marks,
}

impl Deref for Branches {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Branches {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Branches {
    /// A pane over flattened rows — a successful read, empty included.
    pub fn new(rows: Vec<Row>) -> Self {
        Self::with_marks(rows, Marks::default())
    }

    /// [`Branches::new`] with the marks replaced — the `--ascii` constructor,
    /// and the seam an extension uses to bring its own alphabet.
    pub fn with_marks(rows: Vec<Row>, marks: Marks) -> Self {
        Self {
            model: Model::from_rows(rows),
            cols: 0,
            bar: Bar::default(),
            marks,
        }
    }

    /// How many columns the pane draws into, and how many rows it shows.
    pub fn resize(&mut self, cols: usize, height: usize) {
        self.cols = cols;
        self.model.set_height(height);
    }

    /// The glyphs the scrollbar is drawn with. `--ascii`, or an extension.
    pub fn set_bar(&mut self, bar: Bar) {
        self.bar = bar;
    }

    /// A press in the list: the cursor moves there (or off a heading), and
    /// the arm dies unless the same row was already armed.
    pub fn press(&mut self, _col: usize, row: usize, _extend: bool, _host: &Host) {
        self.model.press(row);
    }

    /// What `copy.selection` copies here: the bare refname, or the joined
    /// `remote/branch`.
    pub fn copy_text(&self) -> String {
        self.model.cursor_text()
    }

    /// What the *mouse* has selected — nothing, ever.
    pub fn selection(&self) -> String {
        String::new()
    }

    pub fn select_all(&mut self) {}

    pub fn select_none(&mut self) -> bool {
        false
    }

    /// One line describing where the keyboard is, for the status row.
    pub fn status(&self) -> String {
        if self.model.total() == 0 {
            return "no branches".into();
        }
        let at = match self.model.current_row() {
            Some(Row::Detached { n, .. }) => *n,
            Some(Row::Local(l)) => l.n,
            Some(Row::Remote(r)) => r.n,
            _ => 0,
        };
        let named = match self.model.current_row() {
            Some(Row::Detached { text, .. }) => text.as_str(),
            Some(Row::Local(l)) => l.text.as_str(),
            Some(Row::Remote(r)) => r.label.as_str(),
            _ => "",
        };
        format!("{at}/{} · {named}", self.model.total())
    }

    // ------------------------------------------------------------------ draw

    /// Draws the visible rows into `screen`, at `x` of row `y` onward, inside
    /// this pane's own columns.
    pub fn paint(&self, screen: &mut Screen, x: usize, y: usize, focused: bool, host: &Host) {
        let c = &host.theme.chrome;
        let plain = Ink::new(c.fg, c.bg);
        if self.model.is_empty() {
            let mut pen = screen.span(y, x, self.cols);
            pen.put(
                "no branches yet",
                Ink {
                    italic: true,
                    ..Ink::new(c.faint, c.bg)
                },
            );
            return;
        }
        let armed = self.model.armed_source();
        for i in 0..self.model.view.height() {
            let row = y + i;
            let Some(vis) = self.model.view.row_at(i) else {
                screen.span(row, x, self.cols).wash(plain);
                continue;
            };
            let Some(&index) = self.model.visible_indices().get(vis) else {
                screen.span(row, x, self.cols).wash(plain);
                continue;
            };
            let bg = match focused && vis == self.model.view.cursor() {
                true => c.selection_bg,
                false => c.bg,
            };
            let mut pen = screen.span(row, x, self.cols);
            self.row(&mut pen, index, bg, host, armed == Some(index));
        }
    }

    /// The bar at the edge geometry [`App::paint_scrollbar`] hands it.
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

    fn row(&self, pen: &mut Pen, index: usize, bg: Rgb, host: &Host, armed: bool) {
        let c = &host.theme.chrome;
        match &self.model.rows()[index] {
            Row::Heading { section, count } => {
                pen.put(section.label(), Ink::new(c.faint, bg));
                // The count at the pane's right edge, clear of the scrollbar
                // column, and never pushed backwards by a label that does not
                // fit.
                let at = self.cols.saturating_sub(1 + width(count));
                pen.fill(at.saturating_sub(pen.col()), ' ', Ink::new(c.fg, bg));
                pen.seek(at.max(pen.col()));
                pen.put(count, Ink::new(c.faint, bg));
                pen.wash(Ink::new(c.fg, bg));
            }
            Row::Detached { text, .. } => {
                let ink = match armed {
                    true => Ink::new(c.error, bg),
                    false => Ink::new(c.dim, bg),
                };
                pen.put(self.marks.current, Ink::new(c.dim, bg));
                pen.put(" ", ink);
                pen.put(text, ink);
                pen.wash(ink);
            }
            Row::Local(l) => {
                let name = match armed {
                    true => Ink::new(c.error, bg),
                    false => Ink::new(c.fg, bg),
                };
                let mark = match armed {
                    true => Ink::new(c.error, bg),
                    false => Ink::new(
                        match l.current {
                            true => c.accent,
                            false => host.theme.lane(l.lane),
                        },
                        bg,
                    ),
                };
                pen.put(
                    match l.current {
                        true => self.marks.current,
                        false => self.marks.local,
                    },
                    mark,
                );
                pen.put(" ", name);
                let tracking_w = if l.gone {
                    Some(width("(gone)"))
                } else if l.ahead.is_some() || l.behind.is_some() {
                    Some(
                        l.ahead.as_deref().map_or(0, width)
                            + l.behind.as_deref().map_or(0, width)
                            + usize::from(l.ahead.is_some() && l.behind.is_some()),
                    )
                } else {
                    None
                };
                if let Some(tracking_w) = tracking_w {
                    let at = self.cols.saturating_sub(1 + tracking_w).max(pen.col());
                    let mut body = pen.take(at - pen.col());
                    body.put(&l.text, name);
                    body.wash(name);
                    let tracking_ink = match armed {
                        true => Ink::new(c.error, bg),
                        false => Ink::new(
                            match l.gone {
                                true => c.faint,
                                false => c.dim,
                            },
                            bg,
                        ),
                    };
                    if l.gone {
                        pen.put("(gone)", tracking_ink);
                    } else {
                        if let Some(ahead) = &l.ahead {
                            pen.put(ahead, tracking_ink);
                        }
                        if l.ahead.is_some() && l.behind.is_some() {
                            pen.put(" ", tracking_ink);
                        }
                        if let Some(behind) = &l.behind {
                            pen.put(behind, tracking_ink);
                        }
                    }
                    pen.wash(name);
                } else {
                    pen.put(&l.text, name);
                    pen.wash(name);
                }
            }
            Row::Remote(r) => {
                let ink = match armed {
                    true => Ink::new(c.error, bg),
                    false => Ink::new(c.dim, bg),
                };
                pen.put(self.marks.remote, Ink::new(c.faint, bg));
                pen.put(" ", ink);
                pen.put(&r.label, ink);
                pen.wash(ink);
            }
        }
    }
}

/// The `view.*` vocabulary — the verbs themselves are the shared model's.
impl gitten_core::view::Scrollable for Branches {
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

/// The [`Pane`] half of the branches pane — the tenant contract over the shared
/// model and the terminal drawing.
impl crate::pane::Pane for Branches {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "branches"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Branches::resize(self, cols, height);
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
        Branches::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Branches::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Branches::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, _clicks: u8, extend: bool, host: &Host) {
        Branches::press(self, col, row, extend, host);
    }

    fn copy_text(&self) -> String {
        Branches::copy_text(self)
    }

    fn selection(&self) -> String {
        Branches::selection(self)
    }

    fn select_all(&mut self) {
        Branches::select_all(self);
    }

    fn select_none(&mut self) -> bool {
        Branches::select_none(self)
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

    fn take_warning(&mut self) -> Option<String> {
        self.model.take_warning()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::refs::{Branch, HeadState, RefName, RemoteBranch, Upstream};

    fn sha() -> String {
        "0123456789abcdef0123456789abcdef01234567".to_string()
    }

    fn local(name: &str, head: bool) -> Branch {
        Branch {
            name: RefName::from(name),
            commit: sha(),
            upstream: None,
            head,
        }
    }

    fn tracked(name: &str, head: bool, ahead: Option<u32>, behind: Option<u32>) -> Branch {
        Branch {
            upstream: Some(Upstream {
                remote: RefName::from("origin"),
                branch: RefName::from(name),
                ahead,
                behind,
            }),
            ..local(name, head)
        }
    }

    fn remote(name: &str) -> RemoteBranch {
        RemoteBranch {
            remote: RefName::from("origin"),
            branch: RefName::from(name),
            commit: sha(),
        }
    }

    fn view(
        local: &[Branch],
        remotes: &[RemoteBranch],
        head: Option<&HeadState>,
        cols: usize,
        height: usize,
    ) -> (Branches, Host) {
        let prepared = prepare(local, remotes, head, &[], "fake (main)");
        let mut b = Branches::new(prepared.rows);
        b.resize(cols, height);
        (b, Host::new())
    }

    fn painted(b: &Branches, host: &Host, x: usize, w: usize) -> Vec<String> {
        let mut screen = Screen::new(w, b.model.view.height().max(1));
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        b.paint(&mut screen, x, 0, true, host);
        (0..b.model.view.height())
            .map(|y| screen.row_text(y))
            .collect()
    }

    fn screen_mark_ink(b: &Branches, host: &Host, row: usize) -> Ink {
        let mut screen = Screen::new(40, 8);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        b.paint(&mut screen, 0, 0, true, host);
        screen.ink(0, row).unwrap()
    }

    #[test]
    fn an_empty_repository_is_a_slanted_quiet_line() {
        let (b, host) = view(&[], &[], None, 30, 3);
        let mut screen = Screen::new(30, 3);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        b.paint(&mut screen, 0, 0, true, &host);
        assert!(screen.row_text(0).contains("no branches yet"));
        let ink = screen.ink(0, 0).unwrap();
        assert!(ink.italic, "the quiet line lost its slant");
        assert_eq!(ink.fg, host.theme.chrome.faint);
    }

    #[test]
    fn current_branch_has_a_textual_mark_in_default_and_ascii_frames() {
        let main = vec![local("main", true), local("other", false)];
        let remotes = vec![remote("main")];
        let head = HeadState::Branch {
            name: RefName::from("main"),
            commit: Some(sha()),
        };
        let (b, host) = view(&main, &remotes, Some(&head), 40, 8);
        let rows = painted(&b, &host, 0, 40);
        // The cursor opens past the LOCAL heading, on `main` — the current
        // branch — and the pane drew all three rows.
        assert!(
            rows[1].contains("●") && rows[1].contains("main"),
            "{rows:?}"
        );
        assert!(
            rows[2].contains("•") && rows[2].contains("other"),
            "{rows:?}"
        );
        assert!(
            rows[4].contains("○") && rows[4].contains("origin/main"),
            "{rows:?}"
        );

        // The inks: HEAD's branch alone wears the accent, a remote copy is
        // faint, and the marks are the *default* set.
        let c = &host.theme.chrome;
        assert_eq!(b.marks.current, "●");
        assert_eq!(b.marks.local, "•");
        assert_eq!(b.marks.remote, "○");
        assert_eq!(screen_mark_ink(&b, &host, 1).fg, c.accent, "current");
        assert_eq!(
            screen_mark_ink(&b, &host, 2).fg,
            host.theme.lane(1),
            "other local"
        );
        assert_eq!(screen_mark_ink(&b, &host, 4).fg, c.faint, "remote");

        // A long name clips before it can displace the distance: `↑2 ↓3`
        // keeps its right-hand reservation whatever the name does.
        let long = vec![tracked(&"n".repeat(80), false, Some(2), Some(3))];
        let (b, host) = view(&long, &[], None, 20, 4);
        let rows = painted(&b, &host, 0, 20);
        assert!(
            rows[1].contains("↑2 ↓3"),
            "the distance was shoved out: {rows:?}"
        );
        assert!(
            crate::screen::width(&rows[1]) <= 20,
            "the row overflowed the pane"
        );

        // The ASCII set: no non-ASCII mark anywhere in the frame, and the
        // current branch still distinguishable by shape.
        let mut b = Branches::with_marks(
            prepare(&main, &remotes, Some(&head), &[], "").rows,
            Marks::ascii(),
        );
        b.resize(40, 8);
        let mut screen = Screen::new(40, 8);
        b.paint(&mut screen, 0, 0, true, &host);
        let text: String = (0..8).map(|y| screen.row_text(y)).collect();
        assert!(
            text.contains('*'),
            "the current mark did not draw: {text:?}"
        );
        assert!(
            !text.contains("●") && !text.contains("•") && !text.contains("○"),
            "a default mark reached an ascii frame: {text:?}"
        );
    }

    #[test]
    fn armed_row_wears_the_error_ink_unfocused_and_a_heading_press_settles() {
        let host = Host::new();
        let (mut b, _) = view(
            &[local("main", true), local("feature", false)],
            &[remote("main")],
            None,
            40,
            8,
        );
        b.down();
        let target = b.current().expect("a branch under the keyboard");
        assert!(!b.confirm_or_arm_delete(&target));
        let armed_at = b.cursor();
        let mut screen = Screen::new(40, 8);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        b.paint(&mut screen, 0, 0, false, &host);
        let c = &host.theme.chrome;
        assert_eq!(
            screen.ink(2, armed_at).unwrap().fg,
            c.error,
            "the armed row did not tint"
        );
        assert_ne!(
            screen.ink(2, 0).unwrap().fg,
            c.error,
            "the tint crossed onto another row"
        );

        // A mouse press on a heading takes the next honest row instead.
        b.to_top();
        b.press(5, 0, false, &host);
        assert!(
            matches!(b.model.current_row(), Some(Row::Local(_))),
            "a heading click parked the cursor on itself"
        );
    }
}
