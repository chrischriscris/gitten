//! The scroll-handle scaffolding the reference list panes share.
//!
//! The rows, cursor, filter and arm live in `gitten_app::panes`; this is the
//! window's half: the `uniform_list` scroll handle, the deferred strict
//! request after a refresh or a filtered jump, and the reconcile back from a
//! scrollbar drag. It is the same dance [`super::branches`] and
//! [`super::stashes`] run, kept in one place so four more panes cannot drift
//! from each other.

use super::{accept_deferred_scroll, PendingScroll};
use crate::graph::ROW_H;
use gitten_core::host::Host;
use gitten_core::view::Viewport;
use gpui::*;
use std::cell::Cell;
use std::rc::Rc;

#[derive(Clone)]
pub(crate) struct RefListUi {
    pub(crate) scroll: UniformListScrollHandle,
    pub(crate) synced: Rc<Cell<f32>>,
    pub(crate) pending_scroll: PendingScroll,
    pub(crate) rendered: Rc<Cell<usize>>,
    /// A wheel delta that landed while a strict request was still waiting on
    /// prepaint, parked as the top row for the next frame. The model lives
    /// inside the entity and the row closure only has `&mut App`, so the
    /// update crosses one frame through this cell rather than reaching into
    /// the entity mid-render.
    pending_top: Rc<Cell<Option<usize>>>,
}

impl RefListUi {
    pub(crate) fn new() -> Self {
        Self {
            scroll: UniformListScrollHandle::new(),
            synced: Rc::new(Cell::new(0.0)),
            pending_scroll: PendingScroll::default(),
            rendered: Rc::new(Cell::new(0)),
            pending_top: Rc::new(Cell::new(None)),
        }
    }

    /// Fold the live viewport shape into the model: length from the visible
    /// table, height from the last painted range, scrolloff from the config,
    /// and any parked wheel top. Called before every keyboard or click move
    /// and before a fresh frame reads the cursor.
    pub(crate) fn prepare(&self, view: &mut Viewport, len: usize, host: &Host) {
        view.set_len(len);
        view.set_height(self.rendered.get());
        view.set_scrolloff(host.view.scrolloff);
        if let Some(top) = self.pending_top.take() {
            view.pan_to(top);
        }
    }

    /// A wheel the deferred request absorbed: the model viewport learns the
    /// moved top on the next frame.
    pub(crate) fn accept_scroll(&self, cx: &mut App) {
        if let Some(accepted) =
            accept_deferred_scroll(&self.scroll, &self.pending_scroll, &self.synced)
        {
            if accepted.wheeled {
                self.pending_top
                    .set(Some((-accepted.y / ROW_H).round().max(0.0) as usize));
                cx.refresh_windows();
            }
        }
    }

    /// Apply a wheel-parked top before render reads the cursor/rows.
    pub(crate) fn apply_pending(&self, view: &mut Viewport) {
        if let Some(top) = self.pending_top.take() {
            view.pan_to(top);
        }
    }

    /// Meets the list where a scrollbar drag or a wheel left it. Pans: the
    /// selection stays where the keyboard put it.
    pub(crate) fn reconcile(&self, view: &mut Viewport) {
        if self.scroll.0.borrow().deferred_scroll_to_item.is_some() {
            return;
        }
        let shown_y = f32::from(self.scroll.0.borrow().base_handle.offset().y);
        if (shown_y - self.synced.get()).abs() < 0.5 {
            return;
        }
        self.synced.set(shown_y);
        let shown = (-shown_y / ROW_H).round().max(0.0) as usize;
        if view.top() != shown {
            view.pan_to(shown);
        }
    }

    /// Puts the model's top row at the top of the viewport, or parks the
    /// strict request when a previous one is still waiting on prepaint.
    pub(crate) fn show(&self, view: &Viewport) {
        if self.scroll.0.borrow().deferred_scroll_to_item.is_some() {
            self.defer_show(view);
            return;
        }
        let s = self.scroll.0.borrow();
        let cur = s.base_handle.offset();
        let y = -(view.top() as f32 * ROW_H).clamp(0.0, f32::from(s.base_handle.max_offset().y));
        s.base_handle.set_offset(point(cur.x, px(y)));
        self.synced.set(y);
    }

    pub(crate) fn defer_show(&self, view: &Viewport) {
        self.pending_scroll.begin();
        self.scroll
            .scroll_to_item_strict(view.top(), ScrollStrategy::Top);
    }

    /// A list with nothing visible leaves no stale offset behind for a later
    /// keystroke to reconcile against.
    pub(crate) fn reset(&self) {
        self.pending_scroll.cancel();
        self.pending_top.set(None);
        let mut state = self.scroll.0.borrow_mut();
        state.deferred_scroll_to_item = None;
        state.base_handle.set_offset(point(px(0.0), px(0.0)));
        self.synced.set(0.0);
    }
}
