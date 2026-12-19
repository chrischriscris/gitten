//! The working tree, as the terminal draws it.
//!
//! The rows, cursor, filter, discard arm, availability and pure derived data
//! are [`gitten_app::panes::files::Files`], shared with every client. What
//! lives here is the terminal's spelling of a row, the ink it wears, the
//! scrollbar, the column budget and the first-resize opening — the drawing
//! and input half.

use crate::screen::{width, Ink, Pen, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::files::Files as Model;
pub use gitten_app::panes::files::{flatten, prepare, Entry, FileEntry, Prepared, Section};
use gitten_core::host::Host;
use gitten_core::list::{self, Mark};
use gitten_core::runs::Run;
use std::ops::{Deref, DerefMut};

/// The ink each [`Mark`] draws in — the terminal's own mapping: adds and
/// deletes borrow the diff palette where those words already have colours,
/// modify takes the chrome accent, a rename steps onto the graph's first
/// lane, and the rest take the quiet furniture inks. A theme field is a
/// client decision, which is exactly why [`gitten_core::list::Mark`] stops at
/// the letter.
fn mark_color(mark: Mark, host: &Host) -> gitten_core::theme::Rgb {
    let t = &host.theme;
    match mark {
        Mark::Add => t.diff.adds_fg,
        Mark::Delete => t.diff.dels_fg,
        Mark::Conflict => t.chrome.error,
        Mark::Modify => t.chrome.accent,
        Mark::Rename => t.lanes.first().copied().unwrap_or(t.chrome.accent),
        Mark::TypeChange => t.chrome.dim,
        Mark::Untracked => t.chrome.faint,
    }
}

/// The header label of a files pane whose first status read failed.
///
/// Deliberately not `· 0 changed`: a read that did not come back must never
/// be drawn where a clean tree goes. The tenant is still registered and
/// still refreshes — the next successful read replaces both the rows and
/// this sentence.
pub fn unavailable_label(describe: &str) -> String {
    list::label(describe, ["status unavailable"])
}

/// The files pane: the shared model and the terminal's drawing around it.
pub struct Files {
    model: Model,
    cols: usize,
    bar: Bar,
    /// Whether the pane has had its opening settle. It cannot happen at
    /// construction: a viewport with no height keeps its top on its cursor,
    /// so settling before the first `resize` would open the pane scrolled
    /// past the heading it is meant to show. The first size is when there is
    /// a viewport to open onto.
    opened: bool,
}

impl Deref for Files {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Files {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Files {
    /// A pane over a successful read. An empty tree is one too.
    pub fn new(prepared: Prepared) -> Self {
        Self {
            model: Model::new(prepared),
            cols: 0,
            bar: Bar::default(),
            opened: false,
        }
    }

    /// The pane a failed initial read registers: retryable, registered, and
    /// honest about having nothing.
    pub fn unavailable() -> Self {
        Self {
            model: Model::unavailable(),
            cols: 0,
            bar: Bar::default(),
            opened: false,
        }
    }

    /// Whether this pane holds a successful read at all — the clean-versus-
    /// unavailable split the paint makes.
    pub fn is_available(&self) -> bool {
        self.model.available()
    }

    /// How many columns the pane draws into, and how many rows it shows.
    /// The first size with rows under it also opens the pane: the cursor is
    /// already on its first file, so the opening puts the heading above it
    /// back on screen.
    pub fn resize(&mut self, cols: usize, height: usize) {
        self.cols = cols;
        self.model.view.set_height(height);
        if !self.opened && height > 0 {
            self.opened = true;
            if height > 1 {
                self.model.view.scroll_to(0);
            }
            // The scroll may clamp onto a heading; settle keeps the cursor on
            // a file under every construction and refresh order.
            self.model.settle(0);
        }
    }

    /// The glyphs the scrollbar is drawn with. `--ascii`, or an extension.
    pub fn set_bar(&mut self, bar: Bar) {
        self.bar = bar;
    }

    // -------------------------------------------------------------- commands

    /// A press in the list: the cursor moves there. A press on another row
    /// takes the armed question's row out from under it; a press on the same
    /// row leaves the question standing. There is no drag selection over a
    /// file list: the mouse moves the cursor and nothing else.
    pub fn press(&mut self, _col: usize, row: usize, _clicks: u8, _extend: bool, _host: &Host) {
        let Some(shown) = self.model.view.row_at(row) else {
            return;
        };
        self.model.press(shown);
    }

    /// What `copy.selection` copies here: the row the keyboard is on, as git
    /// would spell it — letters, then path.
    pub fn copy_text(&self) -> String {
        self.model.cursor_text()
    }

    /// What the *mouse* has selected — nothing, ever: a file list has no
    /// drag selection, so copy-on-select has nothing to fire on.
    pub fn selection(&self) -> String {
        String::new()
    }

    /// `select.all` is inert here, the same answer the commit graph gives.
    pub fn select_all(&mut self) {
        let _ = self.model.select_all();
    }

    pub fn select_none(&mut self) -> bool {
        self.model.select_none()
    }

    /// One line describing where the keyboard is, for the status row.
    pub fn status(&self) -> String {
        if !self.model.available() {
            return "unavailable".into();
        }
        if self.model.total_files() == 0 {
            return "clean".into();
        }
        let at = match self.model.row_at(self.model.cursor()) {
            Some(Entry::File(f)) => f.n,
            _ => 0,
        };
        format!("{at}/{} files", self.model.total_files())
    }

    // ------------------------------------------------------------------ draw

    /// Draws the visible rows into `screen`, at `x` of row `y` onward, inside
    /// this pane's own columns.
    pub fn paint(&self, screen: &mut Screen, x: usize, y: usize, focused: bool, host: &Host) {
        let c = &host.theme.chrome;
        let plain = Ink::new(c.fg, c.bg);
        // An empty pane is a quiet line, not an empty box — and *which* quiet
        // line is the honesty this pane owes: a clean tree and a read that
        // did not come back are not the same sentence.
        if self.model.is_empty() {
            let mut pen = screen.span(y, x, self.cols);
            let (text, ink) = match self.model.available() {
                true => (
                    "working tree clean",
                    Ink {
                        italic: true,
                        ..Ink::new(c.faint, c.bg)
                    },
                ),
                false => ("status unavailable", Ink::new(c.faint, c.bg)),
            };
            pen.put(text, ink);
            return;
        }
        let armed = self.model.armed_position();
        for i in 0..self.model.view.height() {
            let row = y + i;
            let Some(vis) = self.model.view.row_at(i) else {
                screen.span(row, x, self.cols).wash(plain);
                continue;
            };
            let Some(entry) = self.model.row_at(vis) else {
                screen.span(row, x, self.cols).wash(plain);
                continue;
            };
            let bg = match focused && vis == self.model.view.cursor() {
                true => c.selection_bg,
                false => c.bg,
            };
            let mut pen = screen.span(row, x, self.cols);
            self.row(&mut pen, entry, bg, host, armed == Some(vis));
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

    /// One row: a quiet caps heading with its count at the right, or a
    /// two-cell status column in its mark's colour beside the path — and the
    /// whole thing in `chrome.error` while this is the row an armed discard
    /// is waiting on.
    fn row(
        &self,
        pen: &mut Pen,
        entry: &Entry,
        bg: gitten_core::theme::Rgb,
        host: &Host,
        armed: bool,
    ) {
        let c = &host.theme.chrome;
        match entry {
            Entry::Heading { section, count } => {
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
            Entry::File(f) => {
                let letters = match armed {
                    true => Ink::new(c.error, bg),
                    false => Ink::new(mark_color(f.mark, host), bg),
                };
                let text = match armed {
                    true => Ink::new(c.error, bg),
                    false => Ink::new(c.fg, bg),
                };
                // Two cells: a conflict's XY pair is the widest thing git
                // puts there.
                pen.take(2).put(f.letters, letters);
                pen.put(" ", text);
                // The directory draws quiet and the basename carries the row —
                // split once at flatten, so the paint path only copies cells.
                // Display only: verbs still aim at `f.path` whole, and an
                // armed row stays error-red end to end.
                match armed {
                    true => {
                        pen.put(&f.path_text, text);
                    }
                    false => {
                        if !f.dir.is_empty() {
                            pen.put(&f.dir, Ink::new(c.dim, bg));
                        }
                        pen.put(&f.name, text);
                    }
                }
                if let Some(origin) = &f.renamed_from {
                    pen.put(" ", Ink::new(c.fg, bg));
                    pen.put(origin, Ink::new(c.faint, bg));
                }
                pen.wash(text);
            }
        }
    }
}

/// The `view.*` vocabulary — the verbs themselves are the shared model's.
impl gitten_core::view::Scrollable for Files {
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

/// The [`Pane`] half of the files pane — the tenant contract over the shared
/// model and the terminal drawing.
impl crate::pane::Pane for Files {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "files"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Files::resize(self, cols, height);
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
        Files::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Files::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Files::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, clicks: u8, extend: bool, host: &Host) {
        Files::press(self, col, row, clicks, extend, host);
    }

    fn copy_text(&self) -> String {
        Files::copy_text(self)
    }

    fn selection(&self) -> String {
        Files::selection(self)
    }

    fn select_all(&mut self) {
        Files::select_all(self);
    }

    fn select_none(&mut self) -> bool {
        Files::select_none(self)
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
    use gitten_core::status::{
        Change, ConflictEntry, ConflictKind, Kind, PathBytes, StagedEntry, Status, Submodule,
        UnstagedEntry, UntrackedEntry,
    };
    use std::collections::HashMap;

    fn staged(path: &str, change: Change) -> StagedEntry {
        StagedEntry {
            path: PathBytes::from(path),
            change,
            old_path: None,
            kind: Kind::File,
            submodule: Submodule::default(),
        }
    }

    fn renamed(path: &str, from: &str, change: Change) -> StagedEntry {
        StagedEntry {
            old_path: Some(PathBytes::from(from)),
            ..staged(path, change)
        }
    }

    fn unstaged(path: &str, change: Change) -> UnstagedEntry {
        UnstagedEntry {
            path: PathBytes::from(path),
            change,
            kind: Kind::File,
            submodule: Submodule::default(),
        }
    }

    fn untracked(path: &str) -> UntrackedEntry {
        UntrackedEntry {
            path: PathBytes::from(path),
        }
    }

    fn conflict(path: &str, state: ConflictKind) -> ConflictEntry {
        ConflictEntry {
            path: PathBytes::from(path),
            state,
            kind: Kind::File,
            submodule: Submodule::default(),
        }
    }

    fn full_status() -> Status {
        Status {
            staged: vec![
                staged("added.rs", Change::Added),
                staged("gone.rs", Change::Deleted),
                renamed("moved.rs", "before.rs", Change::Renamed),
                staged("typed.rs", Change::TypeChanged),
                renamed("copied.rs", "origin.rs", Change::Copied),
            ],
            unstaged: vec![
                unstaged("gone.rs", Change::Deleted),
                unstaged("edited.rs", Change::Modified),
            ],
            untracked: vec![
                untracked("notes.md"),
                UntrackedEntry {
                    path: PathBytes::from_bytes(b"caf\xe9.txt"),
                },
            ],
            conflicts: vec![
                conflict("dd.rs", ConflictKind::BothDeleted),
                conflict("au.rs", ConflictKind::AddedByUs),
                conflict("ud.rs", ConflictKind::DeletedByThem),
                conflict("ua.rs", ConflictKind::AddedByThem),
                conflict("du.rs", ConflictKind::DeletedByUs),
                conflict("aa.rs", ConflictKind::BothAdded),
                conflict("uu.rs", ConflictKind::BothModified),
            ],
            ignored: vec![],
        }
    }

    fn twin_status() -> Status {
        Status {
            staged: vec![
                staged("added.rs", Change::Added),
                staged("gone.rs", Change::Deleted),
            ],
            unstaged: vec![
                unstaged("gone.rs", Change::Deleted),
                unstaged("edited.rs", Change::Modified),
            ],
            untracked: vec![untracked("notes.md")],
            conflicts: vec![conflict("uu.rs", ConflictKind::BothModified)],
            ignored: vec![],
        }
    }

    fn prepare_tui(status: &Status, describe: &str) -> Prepared {
        prepare(status, describe, HashMap::new())
    }

    /// A pane over a status, at a size, as a refresh would leave it.
    fn view(status: &Status, cols: usize, height: usize) -> (Files, Host) {
        let mut f = Files::new(prepare_tui(status, "test (main)"));
        f.resize(cols, height);
        (f, Host::new())
    }

    /// What the pane drew, at `x`, one string per visible row.
    fn painted(f: &Files, host: &Host, x: usize, w: usize) -> Vec<String> {
        let mut screen = Screen::new(w, f.view.height().max(1));
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, x, 0, true, host);
        (0..f.view.height()).map(|y| screen.row_text(y)).collect()
    }

    #[test]
    fn a_nested_path_keeps_its_directory_quiet_and_clean_is_slanted() {
        let status = Status {
            unstaged: vec![unstaged("internal/extension/host.go", Change::Modified)],
            ..Default::default()
        };
        let (f, host) = view(&status, 40, 4);
        let mut screen = Screen::new(40, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, 0, 0, true, &host);
        let row = screen.row_text(1);
        assert!(row.contains("internal/extension/host.go"), "{row:?}");
        let c = &host.theme.chrome;
        assert_eq!(screen.ink(3, 1).unwrap().fg, c.dim, "the directory");
        let base = 3 + "internal/extension/".len();
        assert_eq!(screen.ink(base, 1).unwrap().fg, c.fg, "the basename");
        assert!(!screen.ink(base, 1).unwrap().bold);

        let (f, host) = view(&Status::default(), 40, 2);
        let mut screen = Screen::new(40, 2);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, 0, 0, true, &host);
        assert!(screen.row_text(0).contains("working tree clean"));
        let ink = screen.ink(0, 0).unwrap();
        assert!(ink.italic, "the quiet line lost its slant");
        assert_eq!(ink.fg, host.theme.chrome.faint);
    }

    #[test]
    fn the_marks_draw_in_the_theme_colours_a_frame_resolved() {
        let (f, host) = view(&full_status(), 40, 14);
        let rows = painted(&f, &host, 0, 40);
        assert!(rows[0].contains("STAGED"), "{:?}", rows[0]);
        let added_ink = {
            let mut screen = Screen::new(40, 14);
            screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
            f.paint(&mut screen, 0, 0, false, &host);
            screen.ink(0, 1).unwrap()
        };
        assert_eq!(added_ink.fg, host.theme.diff.adds_fg);
        let mut screen = Screen::new(40, 14);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, 0, 0, false, &host);
        assert_eq!(screen.ink(0, 2).unwrap().fg, host.theme.diff.dels_fg);
        let mut hot = Host::new();
        hot.theme.chrome.accent = 0x112233;
        let mut screen = Screen::new(40, 14);
        screen.clear(Ink::new(hot.theme.chrome.fg, hot.theme.chrome.bg));
        f.paint(&mut screen, 0, 0, false, &hot);
        let m = (0..14)
            .find(|y| screen.row_text(*y).contains("edited.rs"))
            .expect("the modified row was drawn");
        assert_eq!(
            screen.ink(0, m).unwrap().fg,
            0x112233,
            "the mark's ink was frozen at flatten"
        );
    }

    #[test]
    fn rows_clip_inside_a_nonzero_span_and_own_their_scrollbar() {
        let (f, host) = view(&full_status(), 20, 6);
        let mut screen = Screen::new(40, 6);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        for y in 0..6 {
            screen.over(9, y, '╎', host.theme.chrome.accent);
            screen.over(31, y, '╎', host.theme.chrome.accent);
        }
        f.paint(&mut screen, 10, 0, true, &host);
        for y in 0..6 {
            assert_eq!(screen.char_at(9, y), Some('╎'), "row {y} crossed left");
            assert_eq!(screen.char_at(31, y), Some('╎'), "row {y} crossed right");
        }
        assert!(
            (10..31).any(|x| screen.char_at(x, 1).is_some_and(|c| c != ' ')),
            "nothing was drawn inside the pane"
        );
        let long = Status {
            untracked: vec![untracked(&"x".repeat(80))],
            ..Default::default()
        };
        let (f, host) = view(&long, 20, 4);
        let rows = painted(&f, &host, 0, 20);
        assert!(
            rows[1].chars().all(|c| c == 'x' || c == '?' || c == ' '),
            "the row drew something but the path: {:?}",
            rows[1]
        );
        assert_eq!(crate::screen::width(&rows[1]), 20, "the row overflowed");
    }

    #[test]
    fn the_scrollbar_is_pane_local_and_the_mouse_cannot_have_it() {
        let mut status = Status::default();
        for i in 0..40 {
            status
                .staged
                .push(staged(&format!("file-{i:02}.rs"), Change::Modified));
        }
        let (mut f, host) = view(&status, 30, 6);
        assert_eq!(f.top(), 0);
        f.press(29, 5, 1, false, &host);
        assert_eq!(f.top(), 0, "a press on the bar did not scroll");
        assert!(
            f.current_file().is_some(),
            "the row under the bar took the press"
        );
        f.press(10, 0, 1, false, &host);
        assert_eq!(
            f.cursor(),
            1,
            "a press past the heading took the file under it"
        );
        let mut screen = Screen::new(60, 6);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, 10, 0, true, &host);
        assert_eq!(screen.char_at(39, 0), Some(' '));
        let selected_under = screen.ink(39, 1).unwrap().bg;
        let plain_under = screen.ink(39, 4).unwrap().bg;
        let divider_under = screen.ink(40, 0).unwrap().bg;
        f.paint_bar(&mut screen, 39, Some(40), 0, &host);
        assert_eq!(screen.char_at(39, 0), Some('▐'));
        assert_eq!(screen.char_at(39, 5), Some(' '));
        assert_eq!(screen.ink(39, 1).unwrap().bg, selected_under);
        assert_eq!(screen.ink(39, 4).unwrap().bg, plain_under);
        assert_eq!(screen.char_at(40, 0), Some(' '));
        assert_eq!(screen.ink(40, 0).unwrap().bg, divider_under);
    }

    #[test]
    fn a_filtered_list_keeps_its_section_heading_above_the_match() {
        let (mut f, host) = view(&twin_status(), 40, 12);
        f.apply_query("edited");
        assert_eq!(f.visible_len(), 2, "heading plus the one match");
        assert!(matches!(f.row_at(0), Some(Entry::Heading { .. })));
        assert!(matches!(f.row_at(1), Some(Entry::File(_))));
        assert_eq!(f.filter_note().as_deref(), Some("1/6"));
        assert_eq!(
            f.current_file().map(|file| file.path_text.as_str()),
            Some("edited.rs")
        );
        let rows = painted(&f, &host, 0, 40);
        assert!(rows[0].contains("UNSTAGED"), "{:?}", rows[0]);
        assert!(rows[1].contains("edited.rs"), "{:?}", rows[1]);
        f.clear_search();
        assert_eq!(f.query(), None);
        assert_eq!(f.visible_len(), 10);
        assert!(f.current_file().is_some());
    }

    #[test]
    fn the_empty_states_are_two_sentences_and_the_status_says_where() {
        let host = Host::new();
        let mut clean = Files::new(prepare_tui(&Status::default(), ""));
        clean.resize(40, 3);
        let mut screen = Screen::new(40, 3);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        clean.paint(&mut screen, 0, 0, true, &host);
        assert!(screen.row_text(0).contains("working tree clean"));
        assert!(clean.is_available());
        assert_eq!(clean.status(), "clean");

        let mut broken = Files::unavailable();
        broken.resize(40, 3);
        let mut screen = Screen::new(40, 3);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        broken.paint(&mut screen, 0, 0, true, &host);
        assert!(screen.row_text(0).contains("status unavailable"));
        assert!(!broken.is_available());
        assert!(!broken.is_clean(), "a failed read is not a clean tree");
        assert_eq!(broken.status(), "unavailable");
        assert_eq!(
            unavailable_label("repo (main)"),
            "repo (main) · status unavailable"
        );

        let (mut f, _host) = view(&twin_status(), 40, 12);
        assert_eq!(f.status(), "1/6 files");
        f.to_bottom();
        assert_eq!(f.status(), "6/6 files");
    }

    #[test]
    fn a_view_resized_short_after_a_bottom_opening_never_parks_on_a_heading() {
        let mut f = Files::new(prepare_tui(&twin_status(), ""));
        f.to_bottom();
        assert!(f.current_file().is_some(), "the pane opened off a file");
        f.resize(40, 3);
        assert!(
            f.current_file().is_some(),
            "the short resize parked the cursor on a heading"
        );
    }

    #[test]
    fn degenerate_dimensions_are_survivable() {
        let host = Host::new();
        let mut f = Files::new(prepare_tui(&full_status(), ""));
        f.resize(0, 6);
        let mut screen = Screen::new(10, 6);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, 0, 0, true, &host);
        assert!(screen.row_text(1).trim().is_empty());
        f.resize(20, 1);
        let mut screen = Screen::new(20, 1);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, 0, 0, true, &host);
        assert!(
            screen.row_text(0).contains("added.rs"),
            "{:?}",
            screen.row_text(0)
        );
        f.resize(20, 0);
        f.paint(&mut screen, 0, 0, true, &host);
        let mut clean = Files::unavailable();
        clean.resize(20, 4);
        clean.press(5, 1, 1, false, &host);
        clean.down();
        assert_eq!(clean.cursor(), 0);
        let mut f = Files::new(prepare_tui(&twin_status(), ""));
        f.resize(10, 4);
        let mut screen = Screen::new(10, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        f.paint(&mut screen, 0, 0, true, &host);
        assert!(
            screen.row_text(0).contains("STAGED"),
            "{:?}",
            screen.row_text(0)
        );
    }
}
