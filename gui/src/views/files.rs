//! The working tree, as a list in the window.
//!
//! The rows, cursor, filter, discard arm and pure derived data are
//! [`gitten_app::panes::files::Files`], shared with every client. What lives
//! here is the GPUI drawing around it: a `SharedString` render cache rebuilt
//! on model changes, the window's scroll handle, and the sidebar's
//! directory-grouped projection.

use super::ref_list::RefListUi;
use super::{vertical_scrollbar, DeferredScrollbar};
use crate::chrome::{empty_line, list_row, path_spans, section_label};
use crate::graph::ROW_H;
pub(crate) use gitten_app::panes::files::{prepare, Entry, FileEntry, Prepared, Section};
use gitten_app::panes::files::{
    Files as Model, GroupedRow as ModelGroupedRow, StagedFile as ModelStagedFile,
};
use gitten_core::groups::StageFraction;
use gitten_core::host::Host;
use gitten_core::theme::{Rgb, Surface};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::rc::Rc;

/// The ink a section's status letters draw in — git's own porcelain
/// convention, which every reader's fingers already know: staged is green,
/// unstaged is red, untracked recedes, a conflict is the error ink because it
/// is the one state that ends work. The *letter* still says what kind of
/// change it is; the colour answers the only question the panel exists for,
/// which is "what will commit". The greens and reds are the diff palette's,
/// where a theme has already tuned those two words.
pub(crate) trait SectionInk {
    fn ink(self, host: &Host) -> Rgb;
}

impl SectionInk for Section {
    fn ink(self, host: &Host) -> Rgb {
        let t = &host.theme;
        match self {
            Section::Staged => t.diff.adds_fg,
            Section::Unstaged => t.diff.dels_fg,
            Section::Untracked => t.chrome.faint,
            Section::Conflicts => t.chrome.error,
        }
    }
}

/// One staged path for the inspector's summary, with its display strings
/// already converted for the render path.
#[derive(Debug, Clone)]
pub(crate) struct StagedFile {
    pub(crate) dir: SharedString,
    pub(crate) name: SharedString,
    #[allow(dead_code)]
    pub(crate) path_text: SharedString,
    pub(crate) hunks: (u32, u32),
}

/// One visible row, spelled once when the model changes. The model keeps the
/// raw bytes; the draw reads refcounts.
pub(crate) enum RenderRow {
    Heading {
        section: Section,
        count: SharedString,
    },
    File(RenderFile),
}

pub(crate) struct RenderFile {
    pub section: Section,
    pub path_text: SharedString,
    pub dir: SharedString,
    pub name: SharedString,
    pub renamed_from: Option<SharedString>,
    pub letters: &'static str,
    pub fraction: StageFraction,
}

/// One row of the directory-grouped projection the workspace sidebar draws:
/// a directory heading, or one file addressed by its position in the pane's
/// visible index — the same space the cursor, the anchor and the filter
/// already address.
#[derive(Debug)]
pub(crate) enum GroupedRow {
    /// A directory label, drawn once over its files, with the file count
    /// spelled out at build time like every other heading.
    Heading {
        dir: SharedString,
        count: SharedString,
    },
    /// One file: its position in `visible`, which names both the row and
    /// the cursor address [`Files::select_row`] takes.
    File { visible: usize },
}

/// The sidebar's projection of the working tree: directory headings with one
/// row per file beneath, built once per refresh or filter change — never per
/// frame — from the same flattened model the stack list draws.
#[derive(Debug, Default)]
pub(crate) struct GroupedRows {
    pub rows: Vec<GroupedRow>,
    /// Visible position to grouped row, for the cursor follow. `None` on
    /// heading positions, which own no cursor.
    pub by_visible: Vec<Option<usize>>,
}

impl GroupedRows {
    /// The grouped row holding the cursor's visible position, if it names
    /// a file — what the sidebar scrolls to after a keyboard move.
    pub fn cursor_row(&self, visible_cursor: usize) -> Option<usize> {
        self.by_visible.get(visible_cursor).copied().flatten()
    }
}

/// The working-tree pane. Holds the shared model and the window's scroll
/// handle.
pub struct Files {
    model: Model,
    /// Shown rows as `SharedString`s, rebuilt only when the model changes —
    /// never per frame. The row closure clones refcounts.
    rows: Rc<Vec<RenderRow>>,
    /// The sidebar's grouped cache, rebuilt beside `rows`.
    grouped: Rc<GroupedRows>,
    list: RefListUi,
    /// The inspector's staged rows, converted once per model change.
    staged: Rc<Vec<StagedFile>>,
    /// Whether this pane holds the keyboard, as the shell last told it.
    focused: bool,
}

impl Files {
    pub(crate) fn from_prepared(prepared: Prepared) -> Self {
        let model = Model::with_grouped(prepared);
        let mut view = Self {
            model,
            rows: Rc::new(Vec::new()),
            grouped: Rc::new(GroupedRows::default()),
            list: RefListUi::new(),
            staged: Rc::new(Vec::new()),
            focused: false,
        };
        view.rebuild();
        view
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::with_capacity(self.model.visible_len());
        for i in 0..self.model.visible_len() {
            let row = match self.model.row_at(i) {
                Some(Entry::Heading { section, count }) => RenderRow::Heading {
                    section: *section,
                    count: count.clone().into(),
                },
                Some(Entry::File(f)) => RenderRow::File(RenderFile {
                    section: f.section,
                    path_text: f.path_text.clone().into(),
                    dir: f.dir.clone().into(),
                    name: f.name.clone().into(),
                    renamed_from: f.renamed_from.clone().map(Into::into),
                    letters: f.letters,
                    fraction: f.fraction,
                }),
                None => continue,
            };
            rows.push(row);
        }
        let grouped = match self.model.grouped() {
            Some(g) => GroupedRows {
                rows: g
                    .rows
                    .iter()
                    .map(|row| match row {
                        ModelGroupedRow::Heading { dir, count } => GroupedRow::Heading {
                            dir: dir.clone().into(),
                            count: count.clone().into(),
                        },
                        ModelGroupedRow::File { visible } => GroupedRow::File { visible: *visible },
                    })
                    .collect(),
                by_visible: g.by_visible.clone(),
            },
            None => GroupedRows::default(),
        };
        let staged = self
            .model
            .staged_summary()
            .iter()
            .map(|f: &ModelStagedFile| StagedFile {
                dir: f.dir.clone().into(),
                name: f.name.clone().into(),
                path_text: f.path_text.clone().into(),
                hunks: f.hunks,
            })
            .collect();
        self.rows = Rc::new(rows);
        self.grouped = Rc::new(grouped);
        self.staged = Rc::new(staged);
    }

    /// Told by the shell whenever the keyboard moves — never decided here.
    pub fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    /// Whether this pane holds the keyboard. The rows read it for the bar.
    #[allow(dead_code)]
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// Whether the working tree had nothing to say — the empty state's trigger.
    pub fn is_clean(&self) -> bool {
        self.model.is_clean()
    }

    /// How many distinct paths changed as of the last refresh — what the
    /// shell's FILES header prints.
    pub fn changed(&self) -> usize {
        self.model.changed()
    }

    /// `(staged, total)` hunks across every counted path, for the sidebar's
    /// footer sentence.
    pub(crate) fn hunk_totals(&self) -> (u32, u32) {
        self.model.hunk_totals()
    }

    /// Staged files with their hunk counts, already converted for drawing.
    pub(crate) fn staged_summary(&self) -> Rc<Vec<StagedFile>> {
        self.staged.clone()
    }

    /// Staged hunks across every staged path — the status bar's count and
    /// the inspector's total.
    pub(crate) fn staged_hunks(&self) -> u32 {
        self.model.staged_hunks()
    }

    /// The directory-grouped projection, rebuilt on every refresh and
    /// filter change — what the workspace sidebar draws.
    pub(crate) fn grouped(&self) -> &Rc<GroupedRows> {
        &self.grouped
    }

    /// Shown rows as the window's cached `SharedString`s.
    pub(crate) fn rows(&self) -> &Rc<Vec<RenderRow>> {
        &self.rows
    }

    /// The cursor in visible space — the address [`Files::select_row`] and
    /// the anchor both speak.
    pub(crate) fn cursor_visible(&self) -> usize {
        self.model.cursor()
    }

    /// The live query, for pre-filling an edit of it. Empty means none.
    pub fn query(&self) -> Option<&str> {
        self.model.query()
    }

    /// What the pane's label appends while filtered: shown over loaded,
    /// counting files and not headings.
    pub fn filter_note(&self) -> Option<String> {
        self.model.filter_note()
    }

    /// Replaces repository data while keeping the selection anchored to its
    /// path.
    pub(crate) fn replace_prepared(&mut self, prepared: Prepared, host: &Host) {
        self.reconcile(host);
        self.model.replace(prepared);
        self.rebuild();
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        if len == 0 {
            self.list.reset();
        } else {
            self.list.defer_show(&self.model.view);
        }
    }

    /// Sets the filter — once per keystroke, and never anywhere else.
    pub fn apply_query(&mut self, query: &str) {
        self.model.apply_query(query);
        self.rebuild();
        if self.model.visible_len() == 0 {
            self.list.reset();
        } else {
            self.list.defer_show(&self.model.view);
        }
    }

    /// Meets the list where it actually is after a scrollbar drag.
    pub fn reconcile(&mut self, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        self.list.reconcile(&mut self.model.view);
    }

    /// Runs one of the commands this pane answers. The `view.*` family is the
    /// shared list vocabulary — inherited by every mode through [`GLOBAL`] —
    /// onto the same [`gitten_core::view::Viewport`] arithmetic the commit
    /// list runs.
    ///
    /// False is "not one of mine", and the caller says so.
    pub fn run_view(&mut self, command: &str, host: &Host) -> bool {
        self.reconcile(host);
        match command {
            "view.down" => self.model.down(),
            "view.up" => self.model.up(),
            "view.page-down" => self.model.page(1),
            "view.page-up" => self.model.page(-1),
            "view.scroll-down" => self.model.scroll_y(host.view.rows as isize),
            "view.scroll-up" => self.model.scroll_y(-(host.view.rows as isize)),
            "view.top" => self.model.to_top(),
            "view.bottom" => self.model.to_bottom(),
            // Answered without doing anything, like the commit graph: a
            // resolved command must not read as a failed one. Nothing moved
            // either, so an armed discard stands.
            "view.left" | "view.right" => return true,
            _ => return false,
        }
        self.list.show(&self.model.view);
        true
    }

    /// Where a click lands the keyboard: onto the row the mouse hit, with
    /// exactly the side effects a key move has.
    pub fn select_row(&mut self, index: usize, host: &Host) {
        self.reconcile(host);
        self.model.press(index);
        self.list.show(&self.model.view);
    }

    /// What the keyboard is on: the whole file entry — section and path
    /// together. `None` only on an empty tree, since the cursor never rests
    /// on a heading.
    pub(crate) fn current_file(&self) -> Option<&FileEntry> {
        self.model.current_file()
    }

    /// The cursor row's display strings straight off the render cache — the
    /// centre header's breadcrumb reads refcounts, never builds strings.
    pub(crate) fn cursor_parts(
        &self,
    ) -> Option<(Section, SharedString, SharedString, SharedString)> {
        match self.rows.get(self.model.cursor()) {
            Some(RenderRow::File(f)) => Some((
                f.section,
                f.path_text.clone(),
                f.dir.clone(),
                f.name.clone(),
            )),
            _ => None,
        }
    }

    /// Which section the keyboard sits *in* — the side of the index under the
    /// keyboard decides where a whole-section verb goes.
    pub(crate) fn cursor_section(&self) -> Option<Section> {
        self.model.cursor_section()
    }

    /// Every path flattened under one section, in draw order.
    pub(crate) fn paths_in(&self, section: Section) -> Vec<gitten_core::status::PathBytes> {
        self.model.paths_in(section)
    }

    /// Arms — or confirms — a discard of this exact row.
    pub(crate) fn confirm_or_arm_discard(
        &mut self,
        section: Section,
        path: &gitten_core::status::PathBytes,
    ) -> bool {
        self.model.confirm_or_arm_discard(section, path)
    }

    /// Whether a discard is waiting for its second press.
    #[cfg(test)]
    pub(crate) fn armed_row(&self) -> Option<(Section, gitten_core::status::PathBytes)> {
        self.model.armed_row()
    }

    /// What `copy.selection` copies here: the row the keyboard is on, as git
    /// would spell it — letters, then path.
    pub fn cursor_text(&self) -> String {
        self.model.cursor_text()
    }

    /// No drag selection over a file list yet; `select.all` is inert here.
    pub fn select_all(&mut self) -> bool {
        self.model.select_all()
    }

    pub fn select_none(&mut self) -> bool {
        self.model.select_none()
    }
}

/// Width of the status column, in characters. Two, because a conflict's XY
/// pair is the widest thing git puts there.
const STATUS_CHARS: f32 = 2.0;
/// Air between the columns, also in characters.
const GAP_CHARS: f32 = 1.5;

impl Render for Files {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A clean tree is a quiet line, not an empty box.
        if self.is_clean() {
            return empty_line(&crate::config::host(cx), "working tree clean".into());
        }
        self.list.apply_pending(&mut self.model.view);
        // A click on a row is the keyboard coming back — see [`Self::select_row`].
        // Built as a plain handle, not `cx.listener`: the rows are drawn in the
        // list's closure over `&mut App`, where no listener can be minted.
        let this = cx.entity().downgrade();
        let rows = self.rows.clone();
        let list = self.list.clone();
        let focused = self.focused;
        let cursor = self.model.cursor();
        // The row an armed discard is waiting on, found once per frame in the
        // *shown* rows — the cursor's space.
        let armed = self.model.armed_position();
        let uniform = uniform_list("files", rows.len(), move |range, _, cx| {
            list.rendered.set(range.len());
            list.accept_scroll(cx);
            let host = crate::config::host(cx);
            range
                .map(|i| {
                    let r = render_row(&rows[i], &host, i == cursor, focused, Some(i) == armed);
                    if matches!(&rows[i], RenderRow::File(_)) {
                        let this = this.clone();
                        return r
                            .id(("row", i))
                            .cursor_pointer()
                            .when(i != cursor, |r| {
                                r.hover(|s| s.bg(rgb(host.theme.chrome.fg).alpha(0.03)))
                            })
                            .on_mouse_down(MouseButton::Right, {
                                let this = this.clone();
                                move |_: &MouseDownEvent, _, cx| {
                                    let Some(this) = this.upgrade() else { return };
                                    let host = crate::config::host(cx);
                                    this.update(cx, |f, cx| {
                                        f.select_row(i, &host);
                                        cx.notify();
                                    });
                                }
                            })
                            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
                                let Some(this) = this.upgrade() else { return };
                                let host = crate::config::host(cx);
                                this.update(cx, |f, cx| {
                                    f.select_row(i, &host);
                                    cx.notify();
                                });
                            })
                            .into_any_element();
                    }
                    r.into_any_element()
                })
                .collect()
        })
        .track_scroll(&self.list.scroll)
        .size_full();

        // The scrollbar overlays the list, so the container must be positioned
        // — and only the vertical one: paths clip rather than pan.
        div()
            .relative()
            .size_full()
            .child(uniform)
            .when(crate::config::host(cx).view.scrollbar, |d| {
                d.child(vertical_scrollbar(&DeferredScrollbar::new(
                    &self.list.scroll,
                    &self.list.pending_scroll,
                )))
            })
            .into_any_element()
    }
}

/// One row: a section label, or a status letter in its colour beside the
/// path. `armed` tints the letters and the path toward `chrome.error`.
fn render_row(e: &RenderRow, host: &Host, current: bool, focused: bool, armed: bool) -> Div {
    let ch = host.font.char_width();
    let c = host.theme.chrome;
    match e {
        RenderRow::Heading { count, section } => {
            section_label(host, section.label().into(), Some(count.clone()), ROW_H)
        }
        RenderRow::File(f) => list_row(host, current, focused, ROW_H)
            .child(
                div()
                    .flex_none()
                    .w(px((STATUS_CHARS + 0.5) * ch))
                    .text_color(rgb(match armed {
                        true => c.error,
                        false => f.section.ink(host),
                    }))
                    .child(SharedString::from(f.letters)),
            )
            .child(
                div().min_w_0().child(match armed {
                    true => div()
                        .whitespace_nowrap()
                        .text_color(rgb(c.error))
                        .child(f.path_text.clone()),
                    false => path_spans(
                        host,
                        f.dir.clone(),
                        f.name.clone(),
                        c.fg,
                        if current {
                            Surface::Cursor
                        } else {
                            Surface::Context
                        },
                        false,
                    ),
                }),
            )
            .children(f.renamed_from.clone().map(|old| {
                div()
                    .flex_none()
                    .ml(px(GAP_CHARS * ch))
                    .text_color(rgb(host.theme.quiet_on(c.bg)))
                    .child(old)
            })),
    }
}

#[cfg(test)]
mod tests {
    // By name, not a glob: `use gpui::*` in the parent shadows `#[test]` with
    // GPUI's own attribute macro and every test in here fails to expand.
    use super::{prepare, Files, Section};
    use gitten_core::host::Host;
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

    fn sample_status() -> Status {
        Status {
            staged: vec![
                staged("src/main.rs", Change::Modified),
                staged("gone.txt", Change::Deleted),
            ],
            unstaged: vec![unstaged("src/main.rs", Change::Modified)],
            untracked: vec![untracked("notes.md")],
            conflicts: vec![conflict("merged.rs", ConflictKind::BothModified)],
            ignored: vec![],
        }
    }

    fn files(status: Status) -> Files {
        Files::from_prepared(prepare(&status, "", HashMap::new()))
    }

    #[test]
    fn the_shipped_keymap_resolves_the_files_binding_through_the_registry() {
        use gitten_core::command::{Code, Commands, HelpRow, Key, Keymap, Modes, Resolve};

        let k = Keymap::builtin();
        assert_eq!(
            k.resolve(&Modes::new(), &[Key::char('2')]),
            Resolve::Run("files.focus")
        );
        assert_eq!(k.keys_for("files.focus"), vec!["2"]);
        assert_eq!(
            Key::parse("2"),
            Some(Key::plain(Code::Char('2'))),
            "the binding round-trips through a config file's spelling"
        );

        let rows = k.help(&Commands::builtin(), &Modes::new());
        let global = rows
            .iter()
            .position(|r| matches!(r, HelpRow::Mode(m) if m == "global"))
            .unwrap();
        assert!(rows[global..]
            .iter()
            .any(|r| matches!(r, HelpRow::Command { keys, doc, .. } if keys == "2" && doc == "focus the working-tree pane")));
    }

    #[test]
    fn sideways_commands_are_answered_without_doing_anything() {
        let host = Host::new();
        let mut f = files(sample_status());
        f.model.set_height(4);
        assert!(f.run_view("view.left", &host));
        assert!(f.run_view("view.right", &host));
        assert!(!f.run_view("files.discard", &host));
    }

    #[test]
    fn a_click_moves_the_cursor_to_the_row_it_hit() {
        let host = Host::new();
        let mut f = files(sample_status());
        f.list.rendered.set(20);
        f.model.set_height(20);

        f.select_row(2, &host);
        assert_eq!(f.cursor_visible(), 2);
        assert_eq!(
            f.current_file().map(|f| f.path_text.clone()),
            Some("gone.txt".into())
        );
    }

    #[test]
    fn a_click_on_the_armed_row_keeps_the_arm_and_any_other_click_disarms() {
        let host = Host::new();
        let mut f = files(sample_status());
        f.list.rendered.set(20);
        f.model.set_height(20);

        let path = PathBytes::from("src/main.rs");
        assert!(!f.confirm_or_arm_discard(Section::Staged, &path));
        assert!(f.armed_row().is_some(), "armed before the click");

        // The window follows the shared press rule: the armed row's click
        // leaves the question standing.
        f.select_row(1, &host);
        assert!(f.armed_row().is_some(), "same row dropped the question");
        assert_eq!(f.cursor_visible(), 1);

        // A click on the heading — row 0 — is another row: it selects the
        // nearest file below and disarms the question.
        f.select_row(0, &host);
        assert_eq!(f.armed_row(), None, "the click did not disarm the question");
        assert_eq!(f.cursor_visible(), 1);
    }
}
