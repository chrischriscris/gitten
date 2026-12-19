use super::*;

impl DevShell {
    /// Closes the topmost thing — the palette, the message overlay, an
    /// error, an open menu, the input field, or the diff region's hold on
    /// the keyboard — innermost first, or a menu left open after its
    /// context is popped keeps occluding nothing: invisible, but still in
    /// `self.open`, where [`DevShell::on_wheel`] swallows every event for
    /// it forever. So an open menu is the whole of this `esc`: closed.
    ///
    /// With nothing stacked above, `esc` hands the keyboard back from the
    /// diff to the stack — lazygit's way out of a main view. The lists
    /// themselves are never closed any more: they are the stack's residents,
    /// and closing one would leave the window half empty rather than one pane
    /// lighter. A selection is inside a list, so it goes after the region
    /// switch; the diff's own selection stays until its rows are replaced.
    pub(crate) fn back(&mut self, cx: &mut Context<Self>) {
        if self.theme_picker_open {
            self.close_theme_picker(cx);
            return;
        }
        if self.palette_open {
            self.close_palette(cx);
            return;
        }
        if self.show_message {
            self.show_message = false;
            cx.notify();
            return;
        }
        // An error is a message, not a context: it stands until dismissed, and
        // `esc` dismisses it before `back` moves anything else.
        if self.error.is_some() {
            self.error = None;
            self.error_is_load = false;
            cx.notify();
            return;
        }
        if self.open.take().is_some() {
            cx.notify();
            return;
        }
        // A standing question dismisses before anything it overlaid: Esc
        // is "never mind", and the Cancel button beside the question runs
        // this same path. The commits timeline disarms with its text, as
        // before; every other view's arm is row-anchored and lapses on a
        // cursor move, so answering again re-arms honestly.
        if matches!(self.notice, Some(Notice::Question { .. })) {
            if let Some(Screen::Commits { view, .. }) = self.active() {
                if view.read(cx).armed() {
                    view.update(cx, |v, _| v.disarm());
                }
            }
            self.notice = None;
            cx.notify();
            return;
        }
        if self.input.is_some() {
            self.close_input(false, cx);
            return;
        }
        // The pane panel — branches, stashes, any tenant this destination
        // does not draw — stands exactly while the keyboard sits on it, so
        // `esc` hands the keyboard to the destination's own list, which is
        // the close. It goes here, after the finer-grained dismissals, so a
        // prompt or question standing *over* the panel is answered first.
        if self.spot == Spot::List
            && self.panes.len() > 0
            && !self.pane_drawn(self.panes.focused_name())
        {
            self.close_panel(cx);
            return;
        }
        if self.spot == Spot::Main {
            self.set_spot(Spot::List, cx);
            cx.notify();
            return;
        }
        // The reset question, before anything else a list could say: `esc`
        // on a standing question is "never mind", not "move the cursor".
        if let Some(Screen::Commits { view, .. }) = self.active() {
            if view.read(cx).armed() {
                view.update(cx, |v, _| v.disarm());
                cx.notify();
                return;
            }
        }
        if let Some(screen) = self.active() {
            if screen.select(false, cx) {
                // There was a selection and it is gone; that is the whole of
                // this `esc`.
                cx.notify();
            }
        }
    }

    pub(crate) fn focus_pane(&mut self, at: usize, cx: &mut Context<Self>) {
        // Focusing a list means looking at that list: the keyboard goes
        // with it, out of the diff if it was there. The spot moves even
        // when the tenant was *already* the focused one — which is why the
        // registry's "no change" answer is not allowed to end this method
        // before the spot has.
        if self.panes.focus(at) || self.spot != Spot::List {
            self.set_spot(Spot::List, cx);
            self.sync_focus(cx);
            cx.notify();
        }
    }

    /// Tab's walk: the list, the center, the composer fields, and back —
    /// the regions a mouse reaches by pointing, in reading order.
    /// Shift-Tab walks it backwards. The list is the destination's own
    /// (files in Changes, commits in History); stops with no entity yet
    /// are skipped, so a fresh shell tabs between what stands.
    pub(crate) fn cycle_focus(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        #[derive(Clone, Copy)]
        enum Stop {
            List,
            Center,
            Summary,
            Description,
        }
        let list = match self.workspace.destination {
            views::workspace::Destination::History => "commits",
            _ => "files",
        };
        // Only stops that are painted: a collapsed rail's list is not one —
        // its pane is the panel's business while it is focused — and the
        // composer fields leave the window with the inspector, so tabbing to
        // one would aim the keyboard at nothing.
        let inspector_drawn = self.workspace.destination == views::workspace::Destination::Changes
            && !self.workspace.inspector_collapsed;
        let mut stops = Vec::new();
        if self.pane_drawn(list) {
            stops.push(Stop::List);
        }
        if self.main_diff().is_some() {
            stops.push(Stop::Center);
        }
        if inspector_drawn && self.workspace.summary.is_some() {
            stops.push(Stop::Summary);
        }
        if inspector_drawn && self.workspace.description.is_some() {
            stops.push(Stop::Description);
        }
        if stops.is_empty() {
            return;
        }
        let current = match self.workspace_field_focused(window, cx) {
            Some(true) => stops.iter().position(|s| matches!(s, Stop::Description)),
            Some(false) => stops.iter().position(|s| matches!(s, Stop::Summary)),
            None if self.spot == Spot::Main => stops.iter().position(|s| matches!(s, Stop::Center)),
            None => Some(0),
        }
        .unwrap_or(0);
        let next = stops[(current as isize + by).rem_euclid(stops.len() as isize) as usize];
        match next {
            Stop::List => self.focus_named(list, cx),
            Stop::Center => {
                self.set_spot(Spot::Main, cx);
                cx.notify();
            }
            Stop::Summary => {
                if let Some(field) = self.workspace.summary.clone() {
                    window.focus(&field.read(cx).focus_handle(), cx);
                }
            }
            Stop::Description => {
                if let Some(field) = self.workspace.description.clone() {
                    window.focus(&field.read(cx).focus_handle(), cx);
                }
            }
        }
    }

    /// Cycles the lists in drawing order, then any pane an extension
    /// registered: the Commands way to move focus between lists without
    /// pointing. With fewer than two lists there is nowhere to go, and
    /// that is said rather than silently staying.
    pub(crate) fn cycle_pane(&mut self, by: isize, cx: &mut Context<Self>) {
        let order: Vec<String> = self.list_order().iter().map(|s| s.to_string()).collect();
        if order.len() < 2 {
            self.set_notice("this window has no second list to cycle to");
            return;
        }
        // The focused pane's place in that order; a diff standing in as the
        // root of a diff-shaped launch is not in it, and cycling from there
        // starts at the first sidebar pane.
        let focused = self.panes.focused_name().to_string();
        let current = order.iter().position(|name| *name == focused).unwrap_or(0);
        let next = (current as isize + by).rem_euclid(order.len() as isize) as usize;
        let name = order[next].clone();
        self.focus_named(&name, cx);
    }

    /// Walks focus one stop over, in the window's reading order: the lists
    /// ([`DevShell::list_order`]) then the diff as the last stop. Left of
    /// the diff is the last list; right of the last list is the diff; an
    /// edge answers and stays. The Tab walk ([`DevShell::cycle_focus`])
    /// covers regions; this covers lists.
    pub(crate) fn pane_walk(&mut self, by: isize, cx: &mut Context<Self>) {
        let order: Vec<String> = self.list_order().iter().map(|s| s.to_string()).collect();
        if order.is_empty() {
            // A diff-shaped launch: the diff is the only pane there is.
            return;
        }
        match self.spot {
            Spot::Main => {
                if by < 0 {
                    let name = order[order.len() - 1].clone();
                    self.focus_named(&name, cx);
                }
            }
            Spot::List => {
                let focused = self.panes.focused_name().to_string();
                let Some(at) = order.iter().position(|name| *name == focused) else {
                    // The focused tenant is not in the walk order — it can
                    // only be an extension registered after this frame's
                    // order was read. The first list is the honest home.
                    if by < 0 {
                        self.focus_named(&order[0], cx);
                    }
                    return;
                };
                let next = at as isize + by;
                if next >= order.len() as isize {
                    self.set_spot(Spot::Main, cx);
                } else if next >= 0 {
                    let name = order[next as usize].clone();
                    self.focus_named(&name, cx);
                }
            }
        }
    }

    /// Focuses a tenant by its stable registration name — what `files.focus`
    /// and friends run: the named pane takes the keyboard, wherever it draws.
    /// Said, not swallowed, when nothing is registered under the name: a
    /// fixture has no working tree to show, and the honest answer to the key
    /// is the same sentence an unbound one gets.
    ///
    /// "Wherever it draws" is load-bearing: `files` draws in the Changes rail
    /// and `commits` in the History timeline, so asking for one from the other
    /// destination crosses to it — the focus lands on the list the key named
    /// rather than on a tenant this frame cannot show. A pane no destination
    /// draws — `branches`, `stashes`, an extension's — takes the keyboard
    /// here, and the frame derives the panel that draws it
    /// ([`DevShell::panel`]). Either way the answer is a list on screen, never
    /// an invisible one eating keys.
    pub(crate) fn focus_named(&mut self, name: &str, cx: &mut Context<Self>) {
        self.reclaim_focus();
        let Some(at) = self.panes.position(name) else {
            self.set_notice(format!("no {name} pane"));
            return;
        };
        if !self.pane_drawn(name) {
            match name {
                "files" => self.enter_workspace(cx),
                "commits" => self.enter_history(cx),
                _ => {}
            }
        }
        self.focus_pane(at, cx);
    }

    /// Whether the workspace's current destination draws the named pane —
    /// `files` in the Changes rail, `commits` on the History timeline. The
    /// registry holds panes no destination draws; [`DevShell::panel`] is how
    /// one of them shows. A collapsed rail draws nothing, which makes its
    /// tenant indistinguishable from a pane no destination ever draws — the
    /// frame's answer to both is the panel, which is exactly how a focused
    /// list survives its rail being hidden.
    pub(crate) fn pane_drawn(&self, name: &str) -> bool {
        match self.workspace.destination {
            views::workspace::Destination::Changes => {
                name == "files" && !self.workspace.sidebar_collapsed
            }
            views::workspace::Destination::History => {
                name == "commits" && !self.workspace.timeline_collapsed
            }
        }
    }

    /// The focused pane's modal — the draw slot for a pane the destination
    /// does not have one for. `3` focuses branches and `5` stashes, the walk
    /// and the rail's utility rows cross both, and the reference's sidebar
    /// utilities answer with exactly this kind of dialog: the pane's own
    /// view — cursor, commands and all — in a centered panel. Derived from
    /// focus rather than stored, so it cannot be left open over a pane the
    /// destination now draws; `esc` or the close button hands the keyboard
    /// back to the destination's list, which is also what un-derives it.
    pub(crate) fn panel(
        &self,
        host: &Host,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.spot != Spot::List || self.panes.len() == 0 {
            return None;
        }
        let name = self.panes.focused_name();
        if self.pane_drawn(name) {
            return None;
        }
        let (title, body, empty): (SharedString, AnyElement, bool) = match self.panes.focused() {
            Screen::Branches { view, .. } => (
                "Branches".into(),
                view.clone().into_any_element(),
                view.read(cx).is_empty(),
            ),
            Screen::Stashes { view, .. } => (
                "Stashes".into(),
                view.clone().into_any_element(),
                view.read(cx).is_empty(),
            ),
            Screen::Remotes { view, .. } => (
                "Remotes".into(),
                view.clone().into_any_element(),
                view.read(cx).is_empty(),
            ),
            Screen::Tags { view, .. } => (
                "Tags".into(),
                view.clone().into_any_element(),
                view.read(cx).is_empty(),
            ),
            Screen::Worktrees { view, .. } => (
                "Worktrees".into(),
                view.clone().into_any_element(),
                view.read(cx).is_empty(),
            ),
            Screen::Reflog { view, .. } => (
                "Reflog".into(),
                view.clone().into_any_element(),
                view.read(cx).is_empty(),
            ),
            Screen::Files { view, .. } => ("Files".into(), view.clone().into_any_element(), false),
            Screen::Commits { view, .. } => {
                ("Commits".into(), view.clone().into_any_element(), false)
            }
            Screen::Diff { .. } => return None,
            // `Pane` is a command-and-label seam with no draw half, so an
            // extension tenant gets the honest sentence rather than a view.
            Screen::Custom(pane) => (
                pane.label(cx).into(),
                chrome::empty_line(
                    host,
                    format!("the {} pane has no view in this window", pane.label(cx)).into(),
                )
                .into_any_element(),
                true,
            ),
        };
        let close = modal::close_button(host, "ws-panel-close")
            .on_click({
                let me = cx.entity().downgrade();
                move |_, _, cx| {
                    _ = me.update(cx, |this, cx| this.close_panel(cx));
                }
            })
            .into_any_element();
        // Sized off the window, not a constant: the list inside wants height
        // and the scrim owes it the air between the title strip and the
        // status bar, minus the dialog's own heading and padding.
        // An empty pane is a sentence, not a list: it gets a sentence's
        // height rather than the tall box a list would fill.
        let h = if empty {
            72.0
        } else {
            (f32::from(window.viewport_size().height) - 320.0).max(200.0)
        };
        Some(modal::centered(
            host,
            modal::Width::Exact(560.0),
            vec![
                modal::heading(host, title, Some(close)).into_any_element(),
                div()
                    .mt(px(8.0))
                    .h(px(h))
                    .overflow_hidden()
                    .child(body)
                    .into_any_element(),
            ],
        ))
    }

    /// The panel's way out, run by `esc` and the close button alike: the
    /// keyboard goes back to the list this destination draws — which is also
    /// the only thing that un-derives the panel, since it stands exactly
    /// while focus sits on an undrawn pane. "Draws" is the word that matters:
    /// a pane whose rail is collapsed has no slot to go back to, so it is no
    /// home either — offering it would reopen the panel this just closed.
    pub(crate) fn close_panel(&mut self, cx: &mut Context<Self>) {
        let home = match self.workspace.destination {
            views::workspace::Destination::Changes => ["files", "commits"],
            views::workspace::Destination::History => ["commits", "files"],
        };
        for name in home {
            // A home must be a pane some destination can draw: `files`
            // stands in the Changes rail and `commits` on the History
            // timeline, and a collapsed rail is no slot. `focus_named`
            // crosses to the drawing destination on its own, so asking for
            // "commits" from Changes lands on the timeline — asking for one
            // whose rail is hidden would only reopen the panel.
            let housed = match name {
                "files" => !self.workspace.sidebar_collapsed,
                "commits" => !self.workspace.timeline_collapsed,
                _ => false,
            };
            if self.panes.position(name).is_some() && housed {
                self.focus_named(name, cx);
                return;
            }
        }
        self.set_spot(Spot::Main, cx);
        cx.notify();
    }

    /// Forget which element holds the keyboard, so the next frame takes it
    /// back.
    ///
    /// [`DevShell::render`] re-asserts `self.focus` only when its record
    /// ([`DevShell::focused`]) disagrees with what that frame wants. The guard
    /// is what keeps a focus claim from being re-made sixty times a second,
    /// and it is only sound while every claim goes through the record. Four
    /// fields do not: the palette's filter and the theme picker's, which
    /// focus themselves from their own `render` precisely so that re-rendering
    /// cannot drop them, and the composer's Summary and Description. On the
    /// frame such a field disappears the record still agrees with the frame's
    /// wish, so nothing re-focuses — and the root element, the only one
    /// carrying the key listener, stops being the keyboard's target. The
    /// window then answers no key at all for the rest of its life.
    ///
    /// So: every path that moves the keyboard *by name* clears the record
    /// first. `focus_named` is the door all four overlays close through, which
    /// is why the repair lives here rather than at each of them — a fifth
    /// overlay inherits it without knowing this exists.
    pub(crate) fn reclaim_focus(&mut self) {
        self.focused = None;
    }

    /// `commits.open-diff`: hand the keyboard to the diff region, carrying the
    /// commit under the cursor. The load for this row is already in flight
    /// from the cursor move or click that got here — enter only escalates it
    /// when it is still loading, and moves the keyboard either way. From the
    /// diff, `esc` walks back through [`DevShell::back`].
    pub(crate) fn focus_main(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.column_commits() else {
            self.set_notice("no commit selected");
            return;
        };
        let host = config::host(cx);
        // Meet the list where it actually is: a scrollbar drag moved the
        // offset without moving the cursor, and the model should start from
        // the offset now on screen. "This commit" stays the keyboard's row
        // — a drag pans, it never selects, like the terminal.
        view.update(cx, |v, _| v.reconcile(&host));
        if let Some(commit) = view.read(cx).current().cloned() {
            self.schedule_main_diff(commit, true, cx);
        }
        self.set_spot(Spot::Main, cx);
        cx.notify();
    }

    /// After anything that may have moved the commits cursor — a key, a
    /// search edit, a refresh that re-anchored the list: if the commit under
    /// the keyboard is not the one the main view names, schedule its diff.
    /// The no-op path is one read of the current row.
    pub(crate) fn sync_main_diff(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.column_commits() else {
            return;
        };
        let Some(commit) = view.read(cx).current().cloned() else {
            return;
        };
        let shown = self
            .head
            .borrow()
            .as_ref()
            .is_some_and(|h| h.sha == commit.sha);
        if shown {
            return;
        }
        self.schedule_main_diff(commit, false, cx);
    }
}
