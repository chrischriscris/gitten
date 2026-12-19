//! Where HEAD has been, newest first — as a list in the window.
//!
//! The rows, cursor, filter and recovery arm are
//! [`gitten_app::panes::reflog::Reflog`], shared with every client. What
//! lives here is the GPUI drawing around it: the selector the verbs address,
//! the abbreviated commit, and the message saying what kind of move it was,
//! on the same row furniture as the branches and stashes panes.

use super::ref_list::RefListUi;
use super::{vertical_scrollbar, DeferredScrollbar};
use crate::chrome::{empty_line, list_row};
use crate::graph::ROW_H;
use gitten_app::panes::reflog::Reflog as Model;
use gitten_core::host::Host;
use gitten_core::refs::ReflogEntry;
use gitten_core::theme::Surface;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::rc::Rc;

/// How many reflog entries the window reads: enough history to browse and
/// recover from, bounded so a years-old repository does not flatten ten
/// thousand rows on every refresh.
pub(crate) const REFLOG_ENTRIES: usize = 500;

const GAP_CHARS: f32 = 1.5;

/// The pane label's grammar: repository, then how many entries were read.
pub(crate) fn label(describe: &str, count: usize) -> String {
    gitten_core::list::label(
        describe,
        [gitten_core::list::counted(count, "entry", "entries")],
    )
}

struct RenderRow {
    selector: SharedString,
    commit: SharedString,
    message: SharedString,
    key: (String, String),
}

fn render_row(row: &RenderRow, host: &Host, current: bool, focused: bool, armed: bool) -> Div {
    let ch = host.font.char_width();
    let c = host.theme.chrome;
    let surface = match current {
        true => Surface::Cursor,
        false => Surface::Context,
    };
    let selector_ink = match armed {
        true => c.error,
        false => c.fg,
    };
    let commit_ink = match armed {
        true => c.error,
        false => host.theme.dim_on(surface),
    };
    let message_ink = match armed {
        true => c.error,
        false => c.fg,
    };
    list_row(host, current, focused, ROW_H)
        .w_full()
        .child(
            div()
                .flex_none()
                .text_color(rgb(selector_ink))
                .child(row.selector.clone()),
        )
        .child(
            div()
                .flex_none()
                .ml(px(GAP_CHARS * ch))
                .text_color(rgb(commit_ink))
                .child(row.commit.clone()),
        )
        .child(
            div()
                .ml(px(GAP_CHARS * ch))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(message_ink))
                .child(row.message.clone()),
        )
}

/// The reflog pane. Holds the shared model and the window's scroll handle.
pub struct Reflog {
    model: Model,
    rows: Rc<Vec<RenderRow>>,
    list: RefListUi,
    focused: bool,
}

impl Reflog {
    /// A successfully read list. Empty is a state, not a failure.
    pub(crate) fn new(entries: Vec<ReflogEntry>) -> Self {
        let model = Model::new(entries);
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
                rows.push(RenderRow {
                    selector: row.selector.clone().into(),
                    commit: row.commit.clone().into(),
                    message: row.message.clone().into(),
                    key: (row.selector.clone(), row.commit.clone()),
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

    /// Swaps in refreshed entries, keeping the keyboard on what the entry
    /// was — selectors renumber under every move of HEAD.
    pub(crate) fn replace(&mut self, entries: Vec<ReflogEntry>, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        self.model.replace(entries);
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

    /// The entry the keyboard is on, whole — selector, commit and message.
    pub(crate) fn current(&self) -> Option<ReflogEntry> {
        self.model.current()
    }

    /// Arms — or spends — recovery of the selected entry named by selector.
    pub(crate) fn confirm_or_arm_reflog(&mut self, selector: &str) -> bool {
        self.model.confirm_or_arm_reflog(selector)
    }

    pub(crate) fn cursor_text(&self) -> String {
        match self.model.row_at(self.model.view.cursor()) {
            Some(row) => format!("{} {} {}", row.selector, row.commit, row.message),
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

impl Render for Reflog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.model.available() {
            return empty_line(
                &crate::config::host(cx),
                SharedString::from("reflog unavailable"),
            );
        }
        if self.model.is_empty() {
            return empty_line(
                &crate::config::host(cx),
                SharedString::from("no reflog entries yet"),
            );
        }
        self.list.apply_pending(&mut self.model.view);
        let rows = self.rows.clone();
        let list = self.list.clone();
        let focused = self.focused;
        let cursor = self.model.view.cursor();
        let armed = self.model.armed();
        let this = cx.entity().downgrade();
        let uniform = uniform_list("reflog", rows.len(), move |range, _, cx| {
            list.rendered.set(range.len());
            list.accept_scroll(cx);
            let host = crate::config::host(cx);
            range
                .map(|i| {
                    let this = this.clone();
                    let row = &rows[i];
                    let is_armed = armed.as_ref().is_some_and(|(selector, commit)| {
                        selector == &row.key.0 && commit == &row.key.1
                    });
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
                                this.update(cx, |r, cx| {
                                    r.select_row(i, &host);
                                    cx.notify();
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
                            let Some(this) = this.upgrade() else { return };
                            let host = crate::config::host(cx);
                            this.update(cx, |r, cx| {
                                r.select_row(i, &host);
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
