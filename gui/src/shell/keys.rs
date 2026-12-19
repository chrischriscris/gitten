use super::*;

impl DevShell {
    /// One keypress, wherever it landed.
    ///
    /// Translation, resolution, dispatch — the whole of the input pipeline, and
    /// deliberately short: what a key *means* is the live keymap's answer, not
    /// this method's opinion. Anything consumed stops propagation, because the
    /// alternative is a second, hardcoded meaning firing behind it — which is
    /// precisely what this file used to have and must not again.
    pub(crate) fn on_key(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The commit dialog stands over the workspace: Esc cancels it from
        // anywhere and hands the keyboard back to the files pane — the same
        // focus restoration the prompt path keeps when its field closes.
        if self.commit_confirm
            && ev.keystroke.key.as_str() == "escape"
            && !ev.keystroke.modifiers.control
            && !ev.keystroke.modifiers.alt
            && !ev.keystroke.modifiers.platform
            && !ev.keystroke.modifiers.function
        {
            cx.stop_propagation();
            self.cancel_commit_confirm(cx);
            return;
        }
        // An inspector field holds the keyboard: its own KEY_CONTEXT
        // actions and the platform input own the press, so the pane keymap
        // stays silent and typing never stages, discards or quits. Esc
        // leaves the field for the files pane; plain Enter advances
        // Summary to Description; Description breaks lines on Alt+Enter
        // (the app's `input.newline` convention) and commits on Cmd+Enter
        // (the global `workspace.commit` door) — plain Enter there is
        // nothing, said by doing nothing rather than a bell. Anything else
        // falls through to the field untouched.
        if let Some(is_description) = self.workspace_field_focused(window, cx) {
            let key = ev.keystroke.key.as_str();
            let mods = &ev.keystroke.modifiers;
            let clean = !mods.control && !mods.alt && !mods.platform && !mods.function;
            if key == "escape" && clean {
                cx.stop_propagation();
                self.focus_named("files", cx);
                cx.notify();
                return;
            }
            if key == "enter" && clean && !mods.shift && !is_description {
                if let Some(field) = self.workspace.description.clone() {
                    window.focus(&field.read(cx).focus_handle(), cx);
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if key == "enter" && mods.alt && !mods.control && !mods.platform && is_description {
                if let Some(field) = self.workspace.description.clone() {
                    field.update(cx, |input, cx| {
                        if input.is_multiline() {
                            input.insert_newline(cx);
                        }
                    });
                }
                cx.stop_propagation();
                cx.notify();
                return;
            }
            return;
        }
        // Native keys, and only these. The desktop answers arrows, Tab,
        // Enter and Esc directly — every other press belongs to a field
        // (handled above), a platform binding (the menu adapters), or
        // nothing at all. There is no keymap to consult and no chord state
        // to keep: an unhandled key falls through untouched, never nagging
        // about being unbound.
        let key = ev.keystroke.key.as_str();
        let mods = &ev.keystroke.modifiers;
        let clean = !mods.control && !mods.alt && !mods.platform && !mods.function;
        // The theme picker stands over the workspace on the palette's terms —
        // arrows move, Enter applies and stays, Esc leaves — but a pick does
        // not close it, so the arrows and Enter can be pressed again on the
        // next candidate.
        if self.theme_picker_open {
            match key {
                _ if key == "escape" && clean => {
                    cx.stop_propagation();
                    self.close_theme_picker(cx);
                    return;
                }
                _ if key == "enter" && clean && !mods.shift => {
                    cx.stop_propagation();
                    self.run_theme_picker_selection(cx);
                    return;
                }
                _ if key == "up" && clean && !mods.shift => {
                    cx.stop_propagation();
                    self.theme_picker_step(-1, cx);
                    return;
                }
                _ if key == "down" && clean && !mods.shift => {
                    cx.stop_propagation();
                    self.theme_picker_step(1, cx);
                    return;
                }
                _ => return,
            }
        }
        // The palette stands over the workspace and owns the keyboard the
        // way a field does: arrows move, Enter runs, Esc leaves — anything
        // else types into its filter.
        if self.palette_open {
            match key {
                _ if key == "escape" && clean => {
                    cx.stop_propagation();
                    self.close_palette(cx);
                    return;
                }
                _ if key == "enter" && clean && !mods.shift => {
                    cx.stop_propagation();
                    self.run_palette_selection(cx);
                    return;
                }
                _ if key == "up" && clean && !mods.shift => {
                    cx.stop_propagation();
                    self.palette_step(-1, cx);
                    return;
                }
                _ if key == "down" && clean && !mods.shift => {
                    cx.stop_propagation();
                    self.palette_step(1, cx);
                    return;
                }
                _ => return,
            }
        }
        if key == "escape" && clean {
            cx.stop_propagation();
            self.back(cx);
            cx.notify();
            return;
        }
        if key == "enter" && clean && !mods.shift {
            if self.commit_confirm {
                cx.stop_propagation();
                self.confirm_commit(cx);
                return;
            }
            if self.input.is_some() {
                cx.stop_propagation();
                self.close_input(true, cx);
                return;
            }
            return;
        }
        if key == "tab" && clean {
            cx.stop_propagation();
            self.cycle_focus(
                match mods.shift {
                    true => -1,
                    false => 1,
                },
                window,
                cx,
            );
            return;
        }
        // The arrows move whatever holds the keyboard through the same
        // named verbs a click would run: the center when the diff region
        // is up, the focused list otherwise. Every view answers the whole
        // set — sideways in a list is a no-op, never a nag.
        if clean && !mods.shift {
            let verb = match key {
                "up" => Some("view.up"),
                "down" => Some("view.down"),
                "pageup" => Some("view.page-up"),
                "pagedown" => Some("view.page-down"),
                "home" => Some("view.top"),
                "end" => Some("view.bottom"),
                "left" => Some("view.left"),
                "right" => Some("view.right"),
                _ => None,
            };
            if let Some(verb) = verb {
                cx.stop_propagation();
                self.run_command(verb, cx);
                return;
            }
        }
        // The file filter, the one single-key door the mock keeps: `/`
        // filters the destination's own list — files in Changes, commits
        // in History.
        if key == "/" && clean && !mods.shift {
            let search = match self.workspace.destination {
                views::workspace::Destination::History => "commits.search",
                _ => "files.search",
            };
            cx.stop_propagation();
            self.run_command(search, cx);
        }
    }

    /// The command one wheel event's vertical delta means.
    ///
    /// `gpui` passes the platform's delta through in the platform's own sign,
    /// and it is *content* movement: positive pushes the rows down the window —
    /// a two-finger flick toward you, with natural scrolling — and that is
    /// `view.scroll-up`. The sign is the whole of this function, and it is the
    /// one thing a diff cannot show you: get it backwards and the wheel still
    /// scrolls, just away from the finger.
    pub(crate) fn wheel_command(dy: f32) -> &'static str {
        match dy > 0.0 {
            true => "view.scroll-up",
            false => "view.scroll-down",
        }
    }

    /// The pixels the smooth path feeds the list for a fixed scroll name.
    ///
    /// The **command** signs them, not the finger: the event's own sign has
    /// already picked the name in [`Self::wheel_command`], and from there
    /// `view.scroll-up` is the positive direction — pixels toward the top of
    /// the document. `[view] scroll` multiplies.
    pub(crate) fn smooth_pixels(command: &str, dy: f32, rows: usize) -> Option<f32> {
        let px = dy.abs() * rows as f32;
        match command {
            "view.scroll-up" => Some(px),
            "view.scroll-down" => Some(-px),
            _ => None,
        }
    }

    /// One list's vertical half, wherever the wheel landed: the platform's
    /// sign picks the name, the name signs the pixels, and the redraw happens
    /// only when something moved. The event stops here either way — the list's
    /// own scroll handler decides the axis per event, which is the drift the
    /// capture phase exists to prevent.
    pub(crate) fn wheel_list(
        &mut self,
        list: UniformListScrollHandle,
        delta: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let mut moved = false;
        if !delta.y.is_zero() {
            // Native scroll, always — the shipped `view.scroll-*` meaning,
            // without consulting a keymap no finger can rebind. A glance pans
            // the list; cursor verbs never rode the wheel. Only pixels did.
            let host = self.fresh_host(cx);
            let name = Self::wheel_command(f32::from(delta.y));
            if let Some(px) = Self::smooth_pixels(name, f32::from(delta.y), host.view.rows) {
                moved = views::workspace::wheel_pixels(&list, px);
            }
        }
        cx.stop_propagation();
        if moved {
            cx.notify();
        }
    }

    /// One wheel event, wherever it rolled.
    ///
    /// Three rules, the first two inherited from the probe this replaced: the
    /// gesture has **one axis for its life** ([`views::diff::locked`], `gpui`'s
    /// own lock), what is locked is decided *here*, in the capture phase, before
    /// the list's own scroll handler can turn a sideways flick into vertical
    /// movement, and — the rule the two destinations added — **a region is
    /// chosen by what is drawn in it, never by which handle still answers**.
    /// History draws the commit's diff where Changes drew the file's, and the
    /// file diff's last painted bounds still name that column: without the
    /// destination check the hidden one takes the wheel and the branch timeline
    /// sits still.
    ///
    /// What changed with command dispatch is who owns the vertical half:
    /// the wheel scrolls natively, always — no keymap is consulted, so no
    /// binding can rebind, page, or stop it. What ships (`view.scroll-*`
    /// semantics, the finger's sign read in [`Self::wheel_command`]) moves
    /// the list by the event's own pixels, which is what keeps a trackpad
    /// smooth.
    pub(crate) fn on_wheel(
        &mut self,
        ev: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A wheel notch is an intervening event wherever it lands: a chord
        // half-typed when the fingers touch the wheel is not half-typed any
        // more. The same rule the focus and host checks apply, one line each.
        // A project menu or dialog stands open: its occluding surface
        // keeps the rows out of the hit path, while this capture
        // interceptor stands aside so a handler on the visible panel can
        // still see the event. Stopping propagation here would prevent that
        // bubble handler.
        if self.open.is_some() {
            return;
        }
        // The workspace owns the whole middle, so the capture handler
        // meets its regions directly — the rail, the branch timeline, the
        // center's diff, then the natively-scrolling chrome. The locked
        // delta pans/scrolls the region directly; the gesture lock
        // (`OngoingScroll`) lives for the whole gesture, never per-event, so
        // a diagonal flick cannot drift the rows.
        let mut ongoing = self.ongoing.get();
        let delta = views::diff::locked(
            ev.delta.pixel_delta(window.line_height()),
            ev.modifiers.shift,
            &mut ongoing,
            ev.touch_phase,
        );
        self.ongoing.set(ongoing);
        // Regions are named by geometry alone; each rail's flag then decides
        // who owns its box. A drawn rail's list answers for it; a departing
        // one is already dead UI — its region is becoming the centre's, so
        // the gesture is spent on the diff and stopped before the mid-slide
        // stub's own list can take the event natively.
        let vp = window.viewport_size();
        let in_band = f32::from(ev.position.y) >= TITLE_H
            && f32::from(ev.position.y) < f32::from(vp.height) - chrome::STATUS_H;
        let over_timeline = self.workspace.destination == views::workspace::Destination::History
            && views::workspace::list_bounds(&self.workspace.history_scroll).contains(&ev.position);
        if over_timeline && !self.workspace.timeline_collapsed {
            // The branch timeline by its own painted box: it is a list on
            // its own handle, so the wheel is its own pixels there, exactly
            // like the rail's.
            self.wheel_list(self.workspace.history_scroll.clone(), delta, cx);
            return;
        }
        // The sidebar rail's rect mirrors `workspace_body`'s geometry — the
        // spec width rule on the left — and the inspector's mirrors it on
        // the right. Both are read in Changes and in History: the region is
        // the same box either way; the flags below name its owner.
        let rail =
            views::workspace::sidebar_draw_width(f32::from(vp.width), self.workspace.sidebar_w);
        let over_rail =
            in_band && f32::from(ev.position.x) >= 0.0 && f32::from(ev.position.x) < rail;
        let over_inspector = in_band
            && self.workspace.destination == views::workspace::Destination::Changes
            && f32::from(ev.position.x)
                >= f32::from(vp.width)
                    - views::workspace::inspector_draw_width(
                        f32::from(vp.width),
                        self.workspace.inspector_w,
                    );
        // The center's diff: the selected file's in Changes, the selected
        // commit's in History. One body, because the wheel's contract is the
        // same list arithmetic in both — `Diff` owns the model either way.
        // Its region is its own bounds plus whatever a departing rail still
        // paints: the slide lags the flag, and the gesture belongs to the
        // surface the rail is uncovering.
        let center = self.main_diff();
        let centre_owns = (over_rail && self.workspace.sidebar_collapsed)
            || (over_inspector && self.workspace.inspector_collapsed)
            || over_timeline;
        if let Some(center) = center {
            if centre_owns || center.read(cx).list_bounds().contains(&ev.position) {
                let mut moved = false;
                if !delta.x.is_zero() {
                    moved |= center.read(cx).pan_pixels(-f32::from(delta.x));
                }
                if !delta.y.is_zero() {
                    let host = self.fresh_host(cx);
                    let name = Self::wheel_command(f32::from(delta.y));
                    if let Some(px) = Self::smooth_pixels(name, f32::from(delta.y), host.view.rows)
                    {
                        moved |= center.update(cx, |v, _| v.scroll_pixels(px, &host));
                    }
                }
                cx.stop_propagation();
                if moved {
                    cx.notify();
                }
                return;
            }
        }
        // The sidebar rail: the wheel pans the grouped list on its own
        // handle (`workspace.sidebar_scroll`) — the stack list's handle
        // addresses hidden rows, so the glance must never fall through
        // to it. The pixels land on that handle as they come, the way the
        // center's do: a rail row is 30px and the platform reports points,
        // so a row is not a unit either side has. Changes is the destination
        // that draws it; in History the rail is the branch note, and a glance
        // there scrolls nothing. A departing rail's region already went to
        // the centre above.
        if over_rail
            && !self.workspace.sidebar_collapsed
            && self.workspace.destination == views::workspace::Destination::Changes
        {
            self.wheel_list(self.workspace.sidebar_scroll.clone(), delta, cx);
        }
        // The inspector while it stands, the destination header and the
        // chrome scroll natively or not at all: falling through would scroll
        // rows nobody sees. Returning unconsumed leaves text inputs their
        // own pan.
    }

    /// The rail edge under a point, if any. Regions are the same geometry
    /// `on_wheel` routes by — a few pixels straddling the rail's receding
    /// side — and a rail answers only while it is drawn: a mid-slide rail is
    /// dead UI even where the clip has not reached yet. The sidebar's strip
    /// runs the whole band; the inspector's and the timeline's begin below
    /// the header, because above it their edge is the header's own pixels.
    /// The split's rule answers inside the drawn diff's box.
    pub(crate) fn rail_edge_at(
        &self,
        position: Point<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Option<views::workspace::Rail> {
        use views::workspace::{Destination, Rail};
        let vp = window.viewport_size();
        let (x, y) = (f32::from(position.x), f32::from(position.y));
        let vp_w = f32::from(vp.width);
        let in_band = y >= TITLE_H && y < f32::from(vp.height) - chrome::STATUS_H;
        if !in_band {
            return None;
        }
        // The painted handle sits inside the rail; the probe forgives a
        // pixel past the border either way.
        let at_right = |edge: f32| x >= edge - views::workspace::RAIL_GRAB_W && x <= edge + 1.0;
        let at_left = |edge: f32| x >= edge - 1.0 && x <= edge + views::workspace::RAIL_GRAB_W;
        let w = &self.workspace;
        let side = views::workspace::sidebar_draw_width(vp_w, w.sidebar_w);
        if !w.sidebar_collapsed && at_right(side) {
            return Some(Rail::Sidebar);
        }
        let below_header = y >= TITLE_H + views::workspace::HEADER_H;
        if below_header {
            match w.destination {
                Destination::Changes if !w.inspector_collapsed => {
                    if at_left(vp_w - views::workspace::inspector_draw_width(vp_w, w.inspector_w)) {
                        return Some(Rail::Inspector);
                    }
                }
                // The timeline stands at the sidebar's drawn edge — zero when
                // the rail is away, since the flags move before the paint does.
                Destination::History if !w.timeline_collapsed => {
                    let side_drawn = if w.sidebar_collapsed { 0.0 } else { side };
                    if at_right(
                        side_drawn + views::workspace::timeline_draw_width(vp_w, w.timeline_w),
                    ) {
                        return Some(Rail::Timeline);
                    }
                }
                _ => {}
            }
            // The diff's own rule, while the centre is the two-column
            // presentation: the list's height narrowed to the rule's few
            // pixels, read off the bounds it was last painted with.
            if let Some(center) = self.main_diff() {
                let center = center.read(cx);
                let b = center.list_bounds();
                if let Some(rule) = center.divider() {
                    let at = f32::from(b.left()) + rule;
                    if y >= f32::from(b.top())
                        && y < f32::from(b.bottom())
                        && (x - at).abs() <= views::workspace::RAIL_GRAB_W
                    {
                        return Some(Rail::Split);
                    }
                }
            }
        }
        None
    }

    /// The width a rail draws at — a drag's baseline. For the split it is
    /// the rule's x within its row: the drag moves a position, not a width.
    pub(crate) fn rail_width(
        &self,
        rail: views::workspace::Rail,
        window: &Window,
        cx: &App,
    ) -> f32 {
        use views::workspace::Rail;
        let vp_w = f32::from(window.viewport_size().width);
        match rail {
            Rail::Sidebar => views::workspace::sidebar_draw_width(vp_w, self.workspace.sidebar_w),
            Rail::Inspector => {
                views::workspace::inspector_draw_width(vp_w, self.workspace.inspector_w)
            }
            Rail::Timeline => {
                views::workspace::timeline_draw_width(vp_w, self.workspace.timeline_w)
            }
            Rail::Split => self
                .main_diff()
                .and_then(|d| d.read(cx).divider())
                .unwrap_or(0.0),
        }
    }

    /// A drag's answer: the override, clamped by the same helper the paint
    /// reads, so the strip never reports a width the window will not draw.
    pub(crate) fn set_rail_width(&mut self, rail: views::workspace::Rail, w: f32, window: &Window) {
        use views::workspace::Rail;
        let vp_w = f32::from(window.viewport_size().width);
        let clamped = match rail {
            Rail::Sidebar => views::workspace::sidebar_draw_width(vp_w, Some(w)),
            Rail::Inspector => views::workspace::inspector_draw_width(vp_w, Some(w)),
            Rail::Timeline => views::workspace::timeline_draw_width(vp_w, Some(w)),
            Rail::Split => return,
        };
        match rail {
            Rail::Sidebar => self.workspace.sidebar_w = Some(clamped),
            Rail::Inspector => self.workspace.inspector_w = Some(clamped),
            Rail::Timeline => self.workspace.timeline_w = Some(clamped),
            Rail::Split => {}
        }
    }

    /// The split rule's stand, remembered on the workspace and pushed into
    /// both diffs — the centre's and the commit detail's are two entities
    /// that must never disagree about one preference.
    pub(crate) fn set_split(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.workspace.split_fraction = fraction;
        let host = config::host(cx);
        let mut diffs = Vec::new();
        if let Some(d) = &self.workspace.center {
            diffs.push(d.clone());
        }
        if let Screen::Diff { view, .. } = &self.main {
            diffs.push(view.clone());
        }
        for d in diffs {
            d.update(cx, |d, cx| d.set_divider(fraction, &host, cx));
        }
    }

    /// A press on a live rail's edge: a drag, or — the second click of a
    /// pair — the rail handed back to the spec. Either is consumed here: a
    /// gesture on the chrome is not a click on whatever row lies under it.
    pub(crate) fn on_rail_press(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use views::workspace::Rail;
        if ev.button != MouseButton::Left {
            return;
        }
        let Some(rail) = self.rail_edge_at(ev.position, window, cx) else {
            return;
        };
        if ev.click_count >= 2 {
            match rail {
                Rail::Sidebar => self.workspace.sidebar_w = None,
                Rail::Inspector => self.workspace.inspector_w = None,
                Rail::Timeline => self.workspace.timeline_w = None,
                Rail::Split => self.set_split(views::split::SPLIT_HALF, cx),
            }
        } else {
            self.rail_drag = Some(RailDrag {
                rail,
                grab_x: f32::from(ev.position.x),
                start_w: self.rail_width(rail, window, cx),
            });
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A move while a rail drag is live. The edge follows the pointer,
    /// clamped to the rail's floor and cap; the spring sits at its expanded
    /// target the whole time, so the override *is* the drawn width and the
    /// two never fight. A move without the button means the release was
    /// missed — the gesture drops rather than dragging on hover. The split's
    /// rule takes the same delta and answers it in fractions.
    pub(crate) fn on_rail_drag(
        &mut self,
        ev: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use views::workspace::Rail;
        let Some(drag) = self.rail_drag else { return };
        if !ev.dragging() {
            self.rail_drag = None;
            cx.notify();
            return;
        }
        let x = f32::from(ev.position.x);
        if drag.rail == Rail::Split {
            let Some(center) = self.main_diff() else {
                return;
            };
            let w = f32::from(center.read(cx).list_bounds().size.width);
            let f = views::split::fraction_at(w, drag.start_w + (x - drag.grab_x));
            self.set_split(f, cx);
        } else {
            let w = match drag.rail {
                Rail::Sidebar | Rail::Timeline => drag.start_w + (x - drag.grab_x),
                Rail::Inspector => drag.start_w + (drag.grab_x - x),
                Rail::Split => unreachable!(),
            };
            self.set_rail_width(drag.rail, w, window);
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// The drag's end: the release is consumed whether or not it lands over
    /// the edge — whatever is under the pointer never saw the press and must
    /// not see the release.
    pub(crate) fn on_rail_release(&mut self, _ev: &MouseUpEvent, cx: &mut Context<Self>) {
        if self.rail_drag.take().is_some() {
            cx.stop_propagation();
            cx.notify();
        }
    }
}
