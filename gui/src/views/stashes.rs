//! The stash stack, as a list in the window.
//!
//! The rows, cursor, filter and drop arm are
//! [`gitten_app::panes::stashes::Stashes`], shared with every client. What
//! lives here is the GPUI drawing around it — the address dim, the message
//! in the pane's ink, refreshed on the stack's read or the filter's edit
//! and never per frame.

use super::ref_list::RefListUi;
use super::{vertical_scrollbar, DeferredScrollbar};
use crate::chrome::{empty_line, list_row};
use crate::graph::ROW_H;
use gitten_app::panes::stashes::Stashes as Model;
use gitten_core::host::Host;
use gitten_core::refs::{Stash, StashId};
use gitten_core::theme;
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::rc::Rc;

/// The pane label's grammar: repository, then how much is parked.
pub(crate) fn label(describe: &str, count: usize) -> String {
    gitten_core::list::label(describe, [format!("{count} parked")])
}

/// The pane's prepared read: the raw stack and the title-strip line. Pure —
/// the unit-tested half of a refresh.
pub(crate) struct Prepared {
    pub(crate) stashes: Vec<Stash>,
    /// The title-strip line: who we are and how much is parked.
    pub(crate) label: String,
}

/// [`label`] plus the timing line on stderr, like every other view's.
pub(crate) fn prepare(stashes: &[Stash], describe: &str) -> Prepared {
    let t = std::time::Instant::now();
    let count = stashes.len();
    if crate::stats::enabled() {
        eprintln!("stashes: {count} entries · flatten {:.0?}", t.elapsed());
    }
    Prepared {
        stashes: stashes.to_vec(),
        label: label(describe, count),
    }
}

/// One visible row, spelled once when the model changes. The shared model
/// keeps the raw fields; the draw reads refcounts.
struct RenderRow {
    title: SharedString,
    message: SharedString,
    key: StashId,
}

/// The stash pane. Holds the shared model and the window's scroll handle.
pub struct Stashes {
    model: Model,
    rows: Rc<Vec<RenderRow>>,
    list: RefListUi,
    /// Whether this pane holds the keyboard, as the shell last told it. A
    /// row's bar is accent only when its pane is focused.
    focused: bool,
}

impl Stashes {
    pub(crate) fn from_prepared(prepared: Prepared) -> Self {
        let Prepared { stashes, .. } = prepared;
        let mut view = Self {
            model: Model::new(stashes),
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
                    title: SharedString::from(row.title.as_str()),
                    message: SharedString::from(row.message.as_str()),
                    key: StashId {
                        index: row.index,
                        commit: row.commit.clone(),
                    },
                });
            }
        }
        self.rows = Rc::new(rows);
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

    /// The live query, for pre-filling an edit of it. Empty means none.
    pub fn query(&self) -> Option<&str> {
        self.model.query()
    }

    /// What the pane's label appends while filtered: shown over loaded —
    /// `"1/3"`.
    #[cfg(any(test, feature = "verify"))]
    pub fn filter_note(&self) -> Option<String> {
        self.model.filter_note()
    }

    /// Whether the stack had nothing on it — the empty state's trigger.
    pub fn is_empty(&self) -> bool {
        self.model.is_empty()
    }

    pub(crate) fn replace_prepared(&mut self, prepared: Prepared, host: &Host) {
        self.replace(prepared.stashes, host);
    }

    pub(crate) fn replace(&mut self, stashes: Vec<Stash>, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        self.model.replace(stashes);
        self.rebuild();
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        if len == 0 {
            self.list.reset();
        } else {
            self.list.defer_show(&self.model.view);
        }
    }

    /// Sets the filter — once per keystroke, never anywhere else.
    pub fn apply_query(&mut self, query: &str) {
        self.model.apply_query(query);
        self.rebuild();
        if self.model.visible_len() == 0 {
            self.list.reset();
        } else {
            self.list.defer_show(&self.model.view);
        }
    }

    /// Meets the list where it actually is after a scrollbar drag — see
    /// [`super::files::Files::reconcile`]. Pans: the selection stays where
    /// the keyboard left it.
    pub fn reconcile(&mut self, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        self.list.reconcile(&mut self.model.view);
    }

    /// Runs one of the commands this pane answers — the shared `view.*`
    /// family over the same [`Viewport`] arithmetic every other list runs.
    /// False is "not one of mine".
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
        self.model.view.go_to(index);
        self.model.disarm();
        self.list.show(&self.model.view);
    }

    /// The entry the keyboard is on, as both its identities.
    pub(crate) fn current(&self) -> Option<StashId> {
        self.model.current()
    }

    /// Arms — or spends — a drop of this exact entry.
    pub(crate) fn confirm_or_arm_drop(&mut self, id: &StashId) -> bool {
        self.model.confirm_or_arm_drop(id)
    }

    /// What `copy.selection` copies here: the address, then the message.
    pub fn cursor_text(&self) -> String {
        self.model.cursor_text()
    }

    /// No drag selection over a stack yet; `select.all` is inert here.
    pub fn select_all(&mut self) -> bool {
        false
    }

    pub fn select_none(&mut self) -> bool {
        false
    }
}

/// Air between the address column and the message, in characters.
const GAP_CHARS: f32 = 1.5;

impl Render for Stashes {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // An empty stack is a quiet line, not an empty box —
        // [`chrome::empty_line`], the compact twin of the files pane's
        // clean-tree sentence.
        if self.model.is_empty() {
            return empty_line(&crate::config::host(cx), "nothing stashed".into());
        }
        self.list.apply_pending(&mut self.model.view);
        let rows = self.rows.clone();
        let list = self.list.clone();
        let focused = self.focused;
        let cursor = self.model.view.cursor();
        let armed = self.model.armed();
        // A click on a row is the keyboard coming back — see [`Self::select_row`].
        // Built as a plain handle, not `cx.listener`: the rows are drawn in the
        // list's closure over `&mut App`, where no listener can be minted.
        let this = cx.entity().downgrade();
        let uniform = uniform_list("stashes", rows.len(), move |range, _, cx| {
            list.rendered.set(range.len());
            list.accept_scroll(cx);
            let host = crate::config::host(cx);
            range
                .map(|i| {
                    let this = this.clone();
                    let row = &rows[i];
                    let is_armed = armed.as_ref().is_some_and(|id| &row.key == id);
                    render_row(row, &host, i == cursor, focused, is_armed)
                        .id(("row", i))
                        // Hover says clickable — but the selection tint outranks
                        // it, so the cursor row keeps its own background.
                        .cursor_pointer()
                        .when(i != cursor, |r| {
                            r.hover(|s| s.bg(rgb(host.theme.chrome.fg).alpha(0.03)))
                        })
                        .on_mouse_down(MouseButton::Right, {
                            let this = this.clone();
                            move |_: &MouseDownEvent, _, cx| {
                                let Some(this) = this.upgrade() else { return };
                                let host = crate::config::host(cx);
                                this.update(cx, |s, cx| {
                                    s.select_row(i, &host);
                                    cx.notify();
                                });
                            }
                        })
                        .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
                            let Some(this) = this.upgrade() else { return };
                            let host = crate::config::host(cx);
                            this.update(cx, |s, cx| {
                                s.select_row(i, &host);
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

/// One row: the address dim — furniture, not content — then the message in
/// the pane's own ink. The frame is [`list_row`]'s: selection tint, the bar
/// on the left edge in accent while this pane is `focused`. `armed` turns the
/// whole row toward `chrome.error`, the colour the second press spends.
fn render_row(e: &RenderRow, host: &Host, current: bool, focused: bool, armed: bool) -> Div {
    let ch = host.font.char_width();
    let c = host.theme.chrome;
    list_row(host, current, focused, ROW_H)
        .child(
            div()
                .flex_none()
                .text_color(rgb(match armed {
                    true => c.error,
                    false => host.theme.dim_on(if current {
                        theme::Surface::Cursor
                    } else {
                        theme::Surface::Context
                    }),
                }))
                .child(e.title.clone()),
        )
        .child(
            div()
                .ml(px(GAP_CHARS * ch))
                // The one thing that gives: `min_w_0` and `truncate` let a long
                // message end in an ellipsis rather than shove itself out of
                // the pane — the rule the branches pane's names already run.
                // The address beside it is `flex_none` and never moves.
                .min_w_0()
                .truncate()
                .text_color(rgb(match armed {
                    true => c.error,
                    false => c.fg,
                }))
                .child(e.message.clone()),
        )
}

#[cfg(test)]
mod tests {
    use super::{prepare, Stash};

    fn sample() -> Vec<Stash> {
        vec![Stash {
            index: 0,
            commit: "c0ffee0".into(),
            message: "On main: hand written".into(),
        }]
    }

    #[test]
    fn the_label_counts_what_is_parked() {
        let prepared = prepare(&sample(), "gitten (main)");
        assert_eq!(prepared.label, "gitten (main) · 1 parked");
        assert_eq!(
            prepare(&[], "gitten (main)").label,
            "gitten (main) · 0 parked"
        );
        assert!(prepare(&[], "").stashes.is_empty());
    }
}
