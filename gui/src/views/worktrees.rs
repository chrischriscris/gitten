//! The repository's worktrees, as a list in the window.
//!
//! The rows, cursor, filter and removal arm are
//! [`gitten_app::panes::worktrees::Worktrees`], shared with every client.
//! What lives here is the GPUI drawing around it: the home-relative path, the
//! branch or detached head, and the current/locked/prunable markers, on the
//! same row furniture as the branches and stashes panes.

use super::ref_list::RefListUi;
use super::{vertical_scrollbar, DeferredScrollbar};
use crate::chrome::{empty_line, list_row};
use crate::graph::ROW_H;
use gitten_app::panes::worktrees::Worktrees as Model;
use gitten_core::host::Host;
use gitten_core::theme::Surface;
use gitten_core::worktrees::Worktree;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::rc::Rc;

const GAP_CHARS: f32 = 1.5;

/// The pane label's grammar: repository, then how many worktrees.
pub(crate) fn label(describe: &str, count: usize) -> String {
    gitten_core::list::label(
        describe,
        [gitten_core::list::counted(count, "worktree", "worktrees")],
    )
}

/// A path as the row spells it: under `~` when home owns it, decoded
/// lossily once at rebuild.
fn shown_path(path: &[u8]) -> String {
    let raw = String::from_utf8_lossy(path);
    if let Some(home) = crate::shell::home() {
        let home = home.to_string_lossy();
        if raw == home {
            return "~".to_string();
        }
        if let Some(rest) = raw.strip_prefix(home.as_ref()) {
            if rest.starts_with('/') {
                return format!("~{rest}");
            }
        }
    }
    raw.into_owned()
}

struct RenderRow {
    path: SharedString,
    branch: SharedString,
    here: bool,
    locked: Option<SharedString>,
    prunable: Option<SharedString>,
    key: Vec<u8>,
}

fn render_row(row: &RenderRow, host: &Host, current: bool, focused: bool, armed: bool) -> Div {
    let ch = host.font.char_width();
    let c = host.theme.chrome;
    let surface = match current {
        true => Surface::Cursor,
        false => Surface::Context,
    };
    let path_ink = match armed {
        true => c.error,
        false => c.fg,
    };
    let branch_ink = match armed {
        true => c.error,
        false => host.theme.dim_on(surface),
    };
    list_row(host, current, focused, ROW_H)
        .w_full()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(path_ink))
                .child(row.path.clone()),
        )
        .child(
            div()
                .flex_none()
                .whitespace_nowrap()
                .ml(px(GAP_CHARS * ch))
                .text_color(rgb(branch_ink))
                .child(row.branch.clone()),
        )
        .children(row.locked.clone().map(|reason| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .ml(px(ch))
                .text_color(rgb(c.error))
                .child(reason)
        }))
        .children(row.prunable.clone().map(|reason| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .ml(px(ch))
                .text_color(rgb(c.error))
                .child(reason)
        }))
        .children(row.here.then(|| {
            div()
                .flex_none()
                .whitespace_nowrap()
                .ml(px(ch))
                .text_color(rgb(match armed {
                    true => c.error,
                    false => c.accent,
                }))
                .child("current")
        }))
}

/// The worktrees pane. Holds the shared model and the window's scroll handle.
pub struct Worktrees {
    model: Model,
    rows: Rc<Vec<RenderRow>>,
    list: RefListUi,
    focused: bool,
}

impl Worktrees {
    /// A successfully read list. Empty is a state, not a failure.
    pub(crate) fn new(worktrees: Vec<Worktree>, here: &[u8]) -> Self {
        let model = Model::new(worktrees, here);
        let mut view = Self {
            model,
            rows: Rc::new(Vec::new()),
            list: RefListUi::new(),
            focused: false,
        };
        view.rebuild();
        view
    }

    /// The pane after a failed read.
    #[allow(dead_code)]
    pub(crate) fn unavailable() -> Self {
        let mut view = Self {
            model: Model::unavailable(),
            rows: Rc::new(Vec::new()),
            list: RefListUi::new(),
            focused: false,
        };
        view.rebuild();
        view
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::with_capacity(self.model.visible_len());
        for i in 0..self.model.visible_len() {
            if let Some(row) = self.model.row_at(i) {
                let branch = match (row.bare, row.branch.as_deref()) {
                    (true, _) => "(bare)".to_string(),
                    (false, Some(branch)) => String::from_utf8_lossy(branch).into_owned(),
                    (false, None) => {
                        format!(
                            "(detached {})",
                            row.head.chars().take(7).collect::<String>()
                        )
                    }
                };
                rows.push(RenderRow {
                    path: shown_path(&row.path).into(),
                    branch: branch.into(),
                    here: row.here,
                    locked: row.lock.as_deref().map(|reason| match reason.is_empty() {
                        true => SharedString::from("locked"),
                        false => SharedString::from(format!("locked: {reason}")),
                    }),
                    prunable: row
                        .prunable
                        .as_deref()
                        .map(|reason| match reason.is_empty() {
                            true => SharedString::from("prunable"),
                            false => SharedString::from(format!("prunable: {reason}")),
                        }),
                    key: row.path.clone(),
                });
            }
        }
        self.rows = Rc::new(rows);
    }

    pub(crate) fn set_focused(&mut self, focused: bool) {
        self.focused = focused;
    }

    #[allow(dead_code)]
    pub(crate) fn focused(&self) -> bool {
        self.focused
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.model.is_empty()
    }

    #[allow(dead_code)]
    pub(crate) fn available(&self) -> bool {
        self.model.available()
    }

    pub(crate) fn query(&self) -> Option<&str> {
        self.model.query()
    }

    #[cfg(any(test, feature = "verify"))]
    pub(crate) fn filter_note(&self) -> Option<String> {
        self.model.filter_note()
    }

    /// Swaps in a refreshed list, keeping the keyboard on its checkout by
    /// path. The model keeps a force upgrade armed while its row survives.
    pub(crate) fn replace(&mut self, worktrees: Vec<Worktree>, here: &[u8], host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        self.model.replace(worktrees, here);
        self.rebuild();
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        if len == 0 {
            self.list.reset();
        } else {
            self.list.defer_show(&self.model.view);
        }
    }

    pub(crate) fn apply_query(&mut self, query: &str) {
        self.model.apply_query(query);
        self.rebuild();
        if self.model.visible_len() == 0 {
            self.list.reset();
        } else {
            self.list.defer_show(&self.model.view);
        }
    }

    pub(crate) fn reconcile(&mut self, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        self.list.reconcile(&mut self.model.view);
    }

    pub(crate) fn run_view(&mut self, command: &str, host: &Host) -> bool {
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
            "view.left" | "view.right" => return true,
            _ => return false,
        }
        self.list.show(&self.model.view);
        true
    }

    pub(crate) fn select_row(&mut self, index: usize, host: &Host) {
        self.reconcile(host);
        self.model.view.go_to(index);
        self.model.disarm();
        self.list.show(&self.model.view);
    }

    /// The checkout row the keyboard is on, as raw path bytes.
    pub(crate) fn current(&self) -> Option<Vec<u8>> {
        self.model.current()
    }

    /// Whether the keyboard sits on the checkout this window stands in.
    pub(crate) fn current_is_here(&self) -> bool {
        self.model.current_is_here()
    }

    /// The arm standing on a row, if any — `(path, force)`.
    pub(crate) fn armed(&self) -> Option<(Vec<u8>, bool)> {
        self.model.armed()
    }

    pub(crate) fn confirm_or_arm_remove(&mut self, path: &[u8], force: bool) -> bool {
        self.model.confirm_or_arm_remove(path, force)
    }

    pub(crate) fn upgrade_to_force(&mut self, path: &[u8]) {
        self.model.upgrade_to_force(path);
    }

    pub(crate) fn cursor_text(&self) -> String {
        match self.model.row_at(self.model.view.cursor()) {
            Some(row) => {
                let mut text = shown_path(&row.path);
                text.push(' ');
                text.push_str(&match (row.bare, row.branch.as_deref()) {
                    (true, _) => "(bare)".to_string(),
                    (false, Some(branch)) => String::from_utf8_lossy(branch).into_owned(),
                    (false, None) => {
                        format!(
                            "(detached {})",
                            row.head.chars().take(7).collect::<String>()
                        )
                    }
                });
                text
            }
            None => String::new(),
        }
    }

    pub(crate) fn select_all(&mut self) -> bool {
        false
    }

    pub(crate) fn select_none(&mut self) -> bool {
        false
    }
}

impl Render for Worktrees {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.model.available() {
            return empty_line(
                &crate::config::host(cx),
                SharedString::from("worktrees unavailable"),
            );
        }
        if self.model.is_empty() {
            return empty_line(&crate::config::host(cx), SharedString::from("no worktrees"));
        }
        self.list.apply_pending(&mut self.model.view);
        let rows = self.rows.clone();
        let list = self.list.clone();
        let focused = self.focused;
        let cursor = self.model.view.cursor();
        let armed = self.model.armed().map(|(path, _)| path);
        let this = cx.entity().downgrade();
        let uniform = uniform_list("worktrees", rows.len(), move |range, _, cx| {
            list.rendered.set(range.len());
            list.accept_scroll(cx);
            let host = crate::config::host(cx);
            range
                .map(|i| {
                    let this = this.clone();
                    let row = &rows[i];
                    let is_armed = armed.as_ref().is_some_and(|path| path == &row.key);
                    render_row(row, &host, i == cursor, focused, is_armed)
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
                                this.update(cx, |w, cx| {
                                    w.select_row(i, &host);
                                    cx.notify();
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
                            let Some(this) = this.upgrade() else { return };
                            let host = crate::config::host(cx);
                            this.update(cx, |w, cx| {
                                w.select_row(i, &host);
                                cx.notify();
                            });
                        })
                        .into_any_element()
                })
                .collect()
        })
        .track_scroll(&self.list.scroll)
        .size_full();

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
