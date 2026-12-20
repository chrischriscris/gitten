//! The repository's branches, as a list in the window.
//!
//! The rows, cursor, filter, sections and delete arm are
//! [`gitten_app::panes::branches::Branches`], shared with every client. What
//! lives here is the GPUI drawing around it — the dots' inks and glyphs, the
//! tracking distance, the worktree word, and the title strip's HEAD state —
//! on the same row furniture as the stashes and ref panes.

use super::ref_list::RefListUi;
use super::{vertical_scrollbar, DeferredScrollbar};
use crate::chrome;
use crate::graph::ROW_H;
use gitten_app::panes::branches::Branches as Model;
pub(crate) use gitten_app::panes::branches::{Row, Target};
use gitten_core::host::Host;
use gitten_core::refs::{Branch, HeadState, RemoteBranch};
use gitten_core::theme::{Rgb, Surface, Theme};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use std::rc::Rc;

/// The coloured mark that opens every ref row: one character wide, decided
/// entirely at flatten — glyph **and** `Rgb` stored on the row — so the draw
/// never consults the theme, cycles nothing and allocates nothing for it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Dot {
    /// `●` locally, `○` for the remote copies.
    pub glyph: &'static str,
    /// Handled out at flatten with everything else a draw needs to be free.
    pub color: Rgb,
}

/// A branch's distance from its upstream, spelled once at flatten — so the
/// row paints each arrow in its own ink without parsing text per frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Counts {
    /// `↑2`, absent at zero.
    pub ahead: Option<SharedString>,
    /// `↓3`, absent at zero.
    pub behind: Option<SharedString>,
}

/// One displayed row, built from the shared model row and the theme once per
/// refresh. What a draw reads is an enum match away from a refcount bump.
struct RenderRow {
    kind: RenderKind,
    /// The row's verb target — headings have none and are not clickable.
    target: Option<Target>,
}

enum RenderKind {
    Detached {
        dot: Dot,
        text: SharedString,
    },
    Heading {
        count: SharedString,
        section: gitten_app::panes::branches::Section,
    },
    Local {
        name_text: SharedString,
        counts: Option<Counts>,
        gone: bool,
        dot: Dot,
        worktree: bool,
    },
    Remote {
        label: SharedString,
        dot: Dot,
    },
}

impl RenderRow {
    fn new(row: &Row, theme: &Theme) -> Self {
        let target = row.target();
        let kind = match row {
            Row::Detached { text, .. } => RenderKind::Detached {
                dot: Dot {
                    glyph: "●",
                    color: theme.chrome.dim,
                },
                text: SharedString::from(text.as_str()),
            },
            Row::Heading { count, section } => RenderKind::Heading {
                count: SharedString::from(count.as_str()),
                section: *section,
            },
            Row::Local(l) => {
                // HEAD's branch alone wears the accent; every other local's ink
                // is a stable hash of its **name** into the lane palette.
                let dot = match l.current {
                    true => Dot {
                        glyph: "●",
                        color: theme.chrome.accent,
                    },
                    false => Dot {
                        glyph: "●",
                        color: theme.name_lane(l.name.as_bytes()),
                    },
                };
                let counts = (l.ahead.is_some() || l.behind.is_some()).then(|| Counts {
                    ahead: l.ahead.as_deref().map(SharedString::from),
                    behind: l.behind.as_deref().map(SharedString::from),
                });
                RenderKind::Local {
                    name_text: SharedString::from(l.text.as_str()),
                    counts,
                    gone: l.gone,
                    dot,
                    worktree: l.worktree,
                }
            }
            Row::Remote(r) => RenderKind::Remote {
                label: SharedString::from(r.label.as_str()),
                // Hollow and faint: a fetched copy of elsewhere, never a
                // state of this checkout.
                dot: Dot {
                    glyph: "○",
                    color: theme.quiet_on(theme.chrome.bg),
                },
            },
        };
        Self { kind, target }
    }
}

/// What the title strip names about HEAD: either its attached branch and
/// tracking distance, or the abbreviated commit while detached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadInfo {
    /// HEAD's compact display label: a branch name or detached commit.
    pub label: SharedString,
    /// Commits to push. `None` while git cannot compare — including gone.
    pub ahead: Option<u32>,
    /// Commits to pull. `None` under the same conditions as [`HeadInfo::ahead`].
    pub behind: Option<u32>,
    /// `main` or `detached · 01234567` — the chip's bright half.
    pub chip: SharedString,
    /// Whether the chip names a branch at all.
    pub branch: bool,
    /// How far HEAD has drifted from its upstream, for the title chip.
    pub drift: Option<Drift>,
    /// The upstream branch's short name (`main`), for the toolbar's
    /// `from <base>` half.
    pub base: Option<SharedString>,
    /// The remote the upstream lives on (`origin`), for the status bar.
    pub remote: Option<SharedString>,
}

/// The title chip's dim half, spelled once at flatten: `↑2` and `↓0` as
/// separate strings so each draws in its own ink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Drift {
    /// `↑2` — always spelled, even at zero.
    pub up: SharedString,
    /// `↓0`.
    pub down: SharedString,
}

/// How far HEAD has drifted from its upstream, for the title chip: `Some`
/// when either count is non-zero, nothing when both are zero or unknown.
pub(crate) fn drift(ahead: Option<u32>, behind: Option<u32>) -> Option<Drift> {
    let (up, down) = (ahead.unwrap_or(0), behind.unwrap_or(0));
    (up > 0 || down > 0).then(|| Drift {
        up: SharedString::from(gitten_core::refs::ahead_text(up)),
        down: SharedString::from(gitten_core::refs::behind_text(down)),
    })
}

/// Reads [`HeadInfo`] off the model. Pure — the unit-tested half of what the
/// title strip asks about this pane.
fn head_info(head: Option<&HeadState>, local: &[Branch]) -> Option<HeadInfo> {
    match head? {
        HeadState::Detached { commit } => {
            let short = &commit[..commit.len().min(8)];
            let label: SharedString = format!("detached · {short}").into();
            Some(HeadInfo {
                chip: label.clone(),
                branch: false,
                drift: None,
                label,
                ahead: None,
                behind: None,
                base: None,
                remote: None,
            })
        }
        HeadState::Branch { .. } => local.iter().find(|b| b.head).map(|b| {
            let label: SharedString = b.display().into_owned().into();
            let ahead = b.upstream.as_ref().and_then(|u| u.ahead);
            let behind = b.upstream.as_ref().and_then(|u| u.behind);
            HeadInfo {
                chip: label.clone(),
                branch: true,
                drift: drift(ahead, behind),
                label,
                ahead,
                behind,
                base: b.upstream.as_ref().and_then(|u| {
                    let up = u.branch.to_string_lossy();
                    let remote = u.remote.to_string_lossy();
                    // `main from main` spells nothing: a branch tracking its
                    // same-named origin counterpart is the ordinary case.
                    if remote == "origin" {
                        (up != b.display()).then(|| SharedString::from(up.into_owned()))
                    } else if remote == "." {
                        Some(SharedString::from(up.into_owned()))
                    } else {
                        Some(SharedString::from(format!("{remote}/{up}")))
                    }
                }),
                remote: b
                    .upstream
                    .as_ref()
                    .map(|u| SharedString::from(u.remote.to_string_lossy().into_owned())),
            }
        }),
    }
}

/// The whole branches panel flattened to rows, plus the title-strip line and
/// who HEAD is. The display cache is built here, once per refresh.
pub(crate) struct Prepared {
    pub(crate) rows: Vec<Row>,
    render: Vec<RenderRow>,
    /// The title-strip line: who we are and how much there is.
    pub(crate) label: String,
    /// Who HEAD is, read by the window's title strip.
    pub(crate) head: Option<HeadInfo>,
    /// The first decorating read that failed, in the repository's own words.
    pub(crate) warning: Option<String>,
}

/// [`prepare`] plus what the title strip says about it.
pub(crate) fn prepare(
    local: Vec<Branch>,
    remotes: Vec<RemoteBranch>,
    head: Option<HeadState>,
    taken: Vec<String>,
    theme: &Theme,
    describe: &str,
) -> Prepared {
    let t = std::time::Instant::now();
    let shared =
        gitten_app::panes::branches::prepare(&local, &remotes, head.as_ref(), &taken, describe);
    let prepared = prepare_loaded(shared, head, &local, theme, None);
    if crate::stats::enabled() {
        eprintln!("branches: {} · flatten {:.0?}", prepared.label, t.elapsed());
    }
    prepared
}

/// [`prepare`] over the shared model's already-flattened rows — what a
/// refresh receives from `gitten_app::refresh` — adding the window's display
/// cache and the title strip's HEAD state.
pub(crate) fn prepare_loaded(
    prepared: gitten_app::panes::branches::Prepared,
    head: Option<HeadState>,
    local: &[Branch],
    theme: &Theme,
    warning: Option<String>,
) -> Prepared {
    let rows = prepared.rows;
    let render = rows.iter().map(|row| RenderRow::new(row, theme)).collect();
    let head = head_info(head.as_ref(), local);
    Prepared {
        rows,
        render,
        label: prepared.label,
        head,
        warning,
    }
}

/// The branches pane. Holds the shared model, the display cache built beside
/// it and the window's scroll handle.
pub struct Branches {
    model: Model,
    /// Source rows, aligned with the model's rows.
    render: Rc<Vec<RenderRow>>,
    /// Shown positions as source indices, snapshotted beside the model.
    visible: Rc<Vec<usize>>,
    list: RefListUi,
    focused: bool,
    /// Who HEAD is as of the last refresh, for the window's title strip.
    head: Option<HeadInfo>,
}

impl Branches {
    pub(crate) fn from_prepared(prepared: Prepared) -> Self {
        let Prepared {
            rows,
            render,
            head,
            warning,
            ..
        } = prepared;
        let mut model = Model::from_rows(rows);
        model.set_warning(warning);
        let mut view = Self {
            model,
            render: Rc::new(render),
            visible: Rc::new(Vec::new()),
            list: RefListUi::new(),
            focused: false,
            head,
        };
        view.sync_visible();
        view
    }

    fn sync_visible(&mut self) {
        self.visible = Rc::new(self.model.visible_indices().to_vec());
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

    /// Whether the repository had nothing to say — the empty state's trigger.
    pub fn is_empty(&self) -> bool {
        self.model.is_empty()
    }

    /// The flattened rows of the last refresh, read-only: what the tests
    /// read to see what a refresh actually landed.
    #[cfg(test)]
    pub(crate) fn row_slice(&self) -> &[Row] {
        self.model.rows()
    }

    /// The live query, for pre-filling an edit of it. Empty means none.
    pub fn query(&self) -> Option<&str> {
        self.model.query()
    }

    pub(crate) fn replace_prepared(&mut self, prepared: Prepared, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        let Prepared {
            rows,
            render,
            head,
            warning,
            ..
        } = prepared;
        self.model.replace_rows(rows);
        self.model.set_warning(warning);
        self.head = head;
        self.render = Rc::new(render);
        self.sync_visible();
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
        self.sync_visible();
        if self.model.visible_len() == 0 {
            self.list.reset();
        } else {
            self.list.defer_show(&self.model.view);
        }
    }

    /// Spelled for tests only (see [`Screen::label`]): the workspace reads
    /// only the files pane's note.
    #[cfg(any(test, feature = "verify"))]
    pub fn filter_note(&self) -> Option<String> {
        self.model.filter_note()
    }

    /// Who HEAD is, for anything outside this pane: the window's title strip
    /// reads this at most once per frame.
    pub fn head_info(&self) -> Option<HeadInfo> {
        self.head.clone()
    }

    /// What a decorating read lost on the last applied load, taken once.
    pub fn take_warning(&self) -> Option<String> {
        self.model.take_warning()
    }

    /// Meets the list where it actually is after a scrollbar drag.
    pub fn reconcile(&mut self, host: &Host) {
        self.list.apply_pending(&mut self.model.view);
        let len = self.model.visible_len();
        self.list.prepare(&mut self.model.view, len, host);
        self.list.reconcile(&mut self.model.view);
    }

    /// Runs one of the commands this pane answers — the shared `view.*`
    /// vocabulary onto the same [`Viewport`] arithmetic every list runs.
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
        self.model.select_row(index);
        self.list.show(&self.model.view);
    }

    /// What the keyboard is on, as verbs aim at it. `None` on a heading or
    /// in an empty pane.
    pub(crate) fn current(&self) -> Option<Target> {
        self.model.current()
    }

    /// Arms — or confirms — a delete of this exact target.
    pub(crate) fn confirm_or_arm_delete(&mut self, target: &Target) -> bool {
        self.model.confirm_or_arm_delete(target)
    }

    /// The same dance for `commits.rebase-onto`, over the one arm slot the
    /// pane holds.
    pub(crate) fn confirm_or_arm_rebase(&mut self, target: &Target) -> bool {
        self.model.confirm_or_arm_rebase(target)
    }

    /// What `copy.selection` copies here: the bare refname, or the joined
    /// `remote/branch`. Headings and the detached row copy nothing.
    pub fn cursor_text(&self) -> String {
        self.model.cursor_text()
    }

    /// No drag selection over a ref list yet; `select.all` is inert here.
    pub fn select_all(&mut self) -> bool {
        false
    }

    pub fn select_none(&mut self) -> bool {
        false
    }
}

impl Render for Branches {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.model.is_empty() {
            return chrome::empty_line(&crate::config::host(cx), "no branches yet".into());
        }
        self.list.apply_pending(&mut self.model.view);
        let render = self.render.clone();
        let visible = self.visible.clone();
        let list = self.list.clone();
        let focused = self.focused;
        let cursor = self.model.view.cursor();
        let armed = self.model.armed_shown();
        // A click on a row is the keyboard coming back — see [`Self::select_row`].
        // Built as a plain handle, not `cx.listener`: the rows are drawn in the
        // list's closure over `&mut App`, where no listener can be minted.
        let this = cx.entity().downgrade();
        let uniform = uniform_list("branches", visible.len(), move |range, _, cx| {
            list.rendered.set(range.len());
            list.accept_scroll(cx);
            let host = crate::config::host(cx);
            range
                .map(|i| {
                    let e = &render[visible[i]];
                    let r = render_row(e, &host, i == cursor, focused, Some(i) == armed);
                    if e.target.is_some() {
                        let this = this.clone();
                        return r
                            .id(("row", i))
                            // Hover says clickable — but the selection tint
                            // outranks it, so the cursor row keeps its own
                            // background.
                            .cursor_pointer()
                            .when(i != cursor, |r| {
                                r.hover(|s| s.bg(rgb(host.theme.chrome.fg).alpha(0.03)))
                            })
                            .on_mouse_down(MouseButton::Right, {
                                let this = this.clone();
                                move |_: &MouseDownEvent, _, cx| {
                                    let Some(this) = this.upgrade() else { return };
                                    let host = crate::config::host(cx);
                                    this.update(cx, |b, cx| {
                                        b.select_row(i, &host);
                                        cx.notify();
                                    });
                                }
                            })
                            .on_mouse_down(MouseButton::Left, move |_: &MouseDownEvent, _, cx| {
                                let Some(this) = this.upgrade() else { return };
                                let host = crate::config::host(cx);
                                this.update(cx, |b, cx| {
                                    b.select_row(i, &host);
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
        // No padding on the list: `ROW_PAD` is the row's own, so the cursor
        // bar sits on the region's edge and the background runs to it.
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

/// One row, on [`chrome::list_row`]'s furniture.
fn render_row(e: &RenderRow, host: &Host, current: bool, focused: bool, armed: bool) -> Div {
    let ch = host.font.char_width();
    let c = host.theme.chrome;
    // The dot's state and ink were decided beside the text at flatten. Drawing
    // it as geometry rather than a font glyph keeps every branch marker exactly
    // 6px and makes the remote ring visually match a filled local marker.
    let dot = |d: &Dot| {
        let hollow = d.glyph == "○";
        div()
            .flex_none()
            .w(px(6.0))
            .h(px(6.0))
            .mr(px(6.0))
            .rounded(px(3.0))
            .when(hollow, |dot| dot.border_1().border_color(rgb(d.color)))
            .when(!hollow, |dot| dot.bg(rgb(d.color)))
    };
    let name = |text: SharedString, ink: Option<Rgb>| {
        div()
            .min_w_0()
            .truncate()
            .when_some(ink, |d, ink| d.text_color(rgb(ink)))
            .when(armed, |d| d.text_color(rgb(c.error)))
            .child(text)
    };
    match &e.kind {
        RenderKind::Heading { count, section } => {
            chrome::section_label(host, section.label().into(), Some(count.clone()), ROW_H)
        }
        RenderKind::Detached { dot: d, text } => chrome::list_row(host, current, focused, ROW_H)
            .child(dot(d))
            .child(name(
                text.clone(),
                Some(if current {
                    host.theme.dim_on(Surface::Cursor)
                } else {
                    c.dim
                }),
            )),
        RenderKind::Local {
            name_text,
            counts,
            gone,
            dot: d,
            worktree,
        } => chrome::list_row(host, current, focused, ROW_H)
            .child(dot(d))
            .child(name(name_text.clone(), None))
            // The worktree mark: a word at the right edge, before the
            // distance cell.
            .children(worktree.then(|| {
                div()
                    .flex_none()
                    .when(counts.is_none() && !gone, |d| d.ml_auto())
                    .when(counts.is_some() || *gone, |d| d.pl(px(ch)))
                    .text_color(rgb(host.theme.quiet_on(c.bg)))
                    .child("worktree")
            }))
            // `(gone)` when the upstream vanished.
            .children(gone.then(|| {
                div()
                    .flex_none()
                    .ml_auto()
                    .pl(px(ch))
                    .pr(px(super::SCROLLBAR_TRACK_W))
                    .text_color(rgb(host.theme.quiet_on(c.bg)))
                    .child("(gone)")
            }))
            // The distance cell: each non-zero arrow in its own ink.
            .children(counts.clone().map(|counts| {
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(ch))
                    .ml_auto()
                    .pl(px(ch))
                    .pr(px(super::SCROLLBAR_TRACK_W))
                    .children(counts.ahead.clone().map(|up| {
                        div()
                            .flex_none()
                            .text_color(rgb(host.theme.diff.adds_fg))
                            .child(up)
                    }))
                    .children(counts.behind.clone().map(|down| {
                        div()
                            .flex_none()
                            .text_color(rgb(host.theme.diff.dels_fg))
                            .child(down)
                    }))
            })),
        RenderKind::Remote { label, dot: d } => chrome::list_row(host, current, focused, ROW_H)
            .child(dot(d))
            .child(name(
                label.clone(),
                Some(if current {
                    host.theme.dim_on(Surface::Cursor)
                } else {
                    c.dim
                }),
            )),
    }
}

#[cfg(test)]
mod tests {
    use super::{drift, head_info, prepare, Branches, Drift, HeadInfo, RenderKind, Target};
    use gitten_core::host::Host;
    use gitten_core::refs::{Branch, HeadState, RefName, RemoteBranch, Upstream};
    use gitten_core::theme::Theme;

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

    #[test]
    fn dots_colour_head_accent_locals_by_name_remotes_hollow_and_detached_dim() {
        let t = Theme::dark();
        let p = prepare(
            vec![local("feature", false), local("main", true)],
            vec![remote("main")],
            Some(HeadState::Detached { commit: sha() }),
            Vec::new(),
            &t,
            "",
        );
        assert!(matches!(
            &p.render[0].kind,
            RenderKind::Detached { dot, .. } if dot.glyph == "●" && dot.color == t.chrome.dim
        ));
        assert!(matches!(
            &p.render[1].kind,
            RenderKind::Heading { section, .. } if *section == gitten_app::panes::branches::Section::Local
        ));
        assert!(matches!(
            &p.render[2].kind,
            RenderKind::Local { dot, .. }
                if dot.glyph == "●" && dot.color == t.name_lane(b"feature")
        ));
        assert!(matches!(
            &p.render[3].kind,
            RenderKind::Local { dot, .. } if dot.glyph == "●" && dot.color == t.chrome.accent
        ));
        assert!(matches!(
            &p.render[5].kind,
            RenderKind::Remote { dot, .. }
                if dot.glyph == "○" && dot.color == t.quiet_on(t.chrome.bg)
        ));
        assert!(p.render[1].target.is_none(), "a heading clicks nothing");
        assert!(p.render[3].target.is_some());
    }

    #[test]
    fn head_info_names_the_attached_branch_and_hands_through_its_distance() {
        let host = Host::new();
        let attached = HeadState::Branch {
            name: RefName::from("main"),
            commit: None,
        };
        let p = prepare(
            vec![tracked("main", true, Some(1), Some(2))],
            Vec::new(),
            Some(attached.clone()),
            Vec::new(),
            &host.theme,
            "",
        );
        assert_eq!(
            p.head,
            Some(HeadInfo {
                label: "main".into(),
                ahead: Some(1),
                behind: Some(2),
                chip: "main".into(),
                branch: true,
                drift: Some(Drift {
                    up: "↑1".into(),
                    down: "↓2".into(),
                }),
                base: None,
                remote: Some("origin".into()),
            }),
            "the numbers core measured, verbatim — and the chip spelled once"
        );
        // And the pane hands it on for the title strip.
        let b = Branches::from_prepared(p);
        let hi = b.head_info().expect("attached HEAD has a name");
        assert_eq!(&*hi.label, "main");
        assert_eq!((hi.ahead, hi.behind), (Some(1), Some(2)));

        // A gone upstream stays honest: unknowable is not zero.
        let hi = head_info(Some(&attached), &[tracked("main", true, None, None)])
            .expect("gone still names its branch");
        assert_eq!((hi.ahead, hi.behind), (None, None));
        assert_eq!(hi.drift, None);
        assert_eq!(hi.base, None);
        assert_eq!(hi.remote.as_deref(), Some("origin"));
    }

    #[test]
    fn head_info_spells_the_upstream_only_when_it_says_something() {
        let attached = HeadState::Branch {
            name: RefName::from("fix"),
            commit: None,
        };
        let mut b = tracked("fix", true, None, None);
        b.upstream.as_mut().unwrap().branch = RefName::from("main");
        let hi = head_info(Some(&attached), &[b]).unwrap();
        assert_eq!(hi.base.as_deref(), Some("main"));

        let mut b = tracked("fix", true, None, None);
        let up = b.upstream.as_mut().unwrap();
        up.remote = RefName::from("upstream");
        up.branch = RefName::from("fix");
        let hi = head_info(Some(&attached), &[b]).unwrap();
        assert_eq!(hi.base.as_deref(), Some("upstream/fix"));

        let mut b = tracked("fix", true, None, None);
        let up = b.upstream.as_mut().unwrap();
        up.remote = RefName::from(".");
        up.branch = RefName::from("main");
        let hi = head_info(Some(&attached), &[b]).unwrap();
        assert_eq!(hi.base.as_deref(), Some("main"));
    }

    #[test]
    fn drift_shows_both_arrows_once_either_is_non_zero_and_nothing_otherwise() {
        assert_eq!(
            drift(Some(2), Some(0)),
            Some(Drift {
                up: "↑2".into(),
                down: "↓0".into(),
            })
        );
        assert_eq!(
            drift(None, Some(3)),
            Some(Drift {
                up: "↑0".into(),
                down: "↓3".into(),
            })
        );
        assert_eq!(drift(Some(0), Some(0)), None);
        assert_eq!(drift(None, None), None);
    }

    #[test]
    fn head_info_names_detached_head_but_not_an_unmarked_branch() {
        let host = Host::new();
        let p = prepare(
            vec![local("main", false)],
            Vec::new(),
            Some(HeadState::Detached { commit: sha() }),
            Vec::new(),
            &host.theme,
            "",
        );
        let detached = p
            .head
            .expect("detached HEAD disappeared from the title strip");
        assert_eq!(&*detached.chip, "detached · 01234567");
        assert_eq!(detached.drift, None);

        // Attached to a name no local row claims — the unborn-branch shape.
        let bare = prepare(
            vec![local("other", false)],
            Vec::new(),
            Some(HeadState::Branch {
                name: RefName::from("ghost"),
                commit: None,
            }),
            Vec::new(),
            &host.theme,
            "",
        );
        assert_eq!(bare.head, None);

        let none: Option<HeadInfo> = None;
        assert_eq!(Branches::from_prepared(bare).head_info(), none);
    }

    #[test]
    fn title_strip_helpers_expose_targets_without_leaking_display_rows() {
        // `Target` is re-exported for the shell and tests, and a preparing
        // call still yields the shared rows a refresh anchored on.
        let p = prepare(
            vec![local("main", true)],
            vec![remote("main")],
            None,
            Vec::new(),
            &Theme::dark(),
            "r",
        );
        assert_eq!(p.rows.len(), 4);
        assert_eq!(p.render.len(), p.rows.len());
        let target: Option<Target> = Some(Target::Local(RefName::from("main")));
        assert!(target.is_some());
    }
}
