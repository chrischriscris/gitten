//! The commit list, and the graph gutter drawn in box-drawing characters.
//!
//! The rows, search, filter, cursor, viewport, range selection, marks, copied
//! and base state and the history-verb arm are [`gitten_app::panes::commits`],
//! shared with every client. What lives here is the terminal's spelling of a
//! row, the box-drawing glyphs, the scrollbar and the column budget — the
//! drawing and input half.
//!
//! Topology is [`gitten_core::assign_lanes`] and colour is
//! [`gitten_core::graph::Hues`], both untouched — this file decides only what a
//! lane *looks like* in a cell grid, which is the same division
//! `gui/src/graph.rs` has with its Bézier curves. Both frontends therefore
//! agree about which branch is amber and where the overflow begins.
//!
//! # One row per commit, and what that costs
//!
//! The window has real curves: a branch changing lanes is an S spanning a whole
//! row, painted in halves that meet on the boundary. A cell grid has no halves —
//! a row is one row of characters — so a merge and a fork are drawn *on the
//! commit's own row* as a horizontal run with a corner at the far end, which is
//! what `git log --graph` and lazygit both do.
//!
//! The honest cost: a merge and a fork in the same row of the same lane collapse
//! into one glyph, and a lane that both arrives and departs on a curve is drawn
//! as a crossing rather than as a swerve. Both are readable and neither is a lie
//! about what merged into what.
//!
//! # Which way is down
//!
//! `git log` is newest-first, so a row below is *older*. A lane converging on a
//! commit ([`GraphRow::merges`]) came from above, and a lane forked out of it
//! ([`GraphRow::forks`]) continues below. That is why a merge's corner points up
//! and a fork's points down, and getting it backwards draws a history where
//! branches merge into their own children.
//!
//! # Two columns per lane
//!
//! One for the glyph, one for the connector between it and the next lane. `git
//! --graph`'s spacing, and the reason a diagonal is expressible at all: with one
//! column per lane there is nowhere to put the `─` that says two lanes are
//! joined.
//!
//! # Filtering, and what a row number names
//!
//! `/` filters the list through [`gitten_core::search::Index`], and the full
//! commits stay resident: the viewport's row numbers address the *visible*
//! table, and one lookup at the end of every reader — cursor, copy, mouse,
//! paint — maps back to the source vector. That is the window's order table
//! (`gui/src/views/commits.rs`) reduced to a terminal's shape, and it is why
//! filtering cannot desync what the cursor names from what is drawn, copied or
//! opened. Search itself runs on edits only, never in a frame.

use crate::screen::{Ink, Pen, Screen};
use crate::scrollbar::{self, Bar};
use gitten_app::panes::commits::Commits as Model;
use gitten_core::graph::{lane_count, Hues, MAX_LANES};
use gitten_core::host::Host;
use gitten_core::rebase::FixupKind;
use gitten_core::runs::Run;
use gitten_core::theme::{Rgb, Theme};
use gitten_core::{assign_lanes, initials, Commit, GraphRow};
use std::ops::{Deref, DerefMut};

/// Columns per lane: the glyph, then the gap a connector runs through.
const LANE_W: usize = 2;

/// The sha column, and a space after it. Fixed, unlike the graph: the eye scans
/// it vertically, so it has to be a column and not a ragged edge.
///
/// Clipped from the *right*, unlike a line number: an abbreviated sha is a
/// prefix and git resolves a prefix, so the last characters are the ones to
/// lose. `put_right` here would produce something that looks like a sha and
/// names no commit.
const SHA_W: usize = 8;
/// Two letters and a space.
const WHO_W: usize = 3;

/// What a lane looks like in one cell.
///
/// Named rather than inlined because every one of them is a decision the eye
/// reads, and because the terminal set has to survive a font without box
/// drawing: an extension replacing this struct is how a plain-ASCII fallback
/// happens, which is the only way it can happen without a second `render`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glyphs {
    /// A lane passing straight through.
    pub through: char,
    /// An ordinary commit, and one with two or more parents. The merge is
    /// heavier so a join is findable while scrolling.
    pub dot: char,
    pub merge_dot: char,
    /// A lane crossing a horizontal connector.
    pub cross: char,
    /// The horizontal connector itself.
    pub run: char,
    /// A lane arriving from above and turning toward the dot: to its left, to
    /// its right.
    pub up_left: char,
    pub up_right: char,
    /// A lane leaving downward, likewise.
    pub down_left: char,
    pub down_right: char,
}

impl Default for Glyphs {
    fn default() -> Self {
        Self::rounded()
    }
}

impl Glyphs {
    /// The shipped set. Rounded corners, because a square `┘` beside a `│` reads
    /// as a table and the graph is not one.
    pub fn rounded() -> Self {
        Self {
            through: '│',
            dot: '●',
            merge_dot: '◉',
            cross: '┼',
            run: '─',
            up_left: '╰',
            up_right: '╯',
            down_left: '╭',
            down_right: '╮',
        }
    }

    /// Nothing outside ASCII, for a terminal or a font that cannot draw the
    /// rest. `git log --graph`'s own alphabet.
    pub fn ascii() -> Self {
        Self {
            through: '|',
            dot: '*',
            merge_dot: '@',
            cross: '+',
            run: '-',
            up_left: '\\',
            up_right: '/',
            down_left: '/',
            down_right: '\\',
        }
    }
}

/// One commit, flattened to what drawing needs: resolved once at load, never per
/// frame.
struct Draw {
    lane: u16,
    hue: u16,
    merge: bool,
    /// `(lane, hue)` for every lane passing straight through this row.
    through: Vec<(u16, u16)>,
    /// `(lane, hue)` for lanes converging on this commit from above.
    merges: Vec<(u16, u16)>,
    /// `(lane, hue)` for lanes forked out of it, continuing below.
    forks: Vec<(u16, u16)>,
    /// How many lanes this row's own graph needs, capped. Per row, so a commit
    /// alone on the trunk gets nearly the whole terminal for its subject
    /// instead of starting behind the widest merge in the repository.
    lanes: usize,
    /// Whether this row actually *has* lanes past the cap.
    ///
    /// Not `lanes == MAX_LANES`, which is the plausible wrong answer: a
    /// repository with exactly twelve lanes hides nothing, and dimming its last
    /// column would say there is more history over there when there is not.
    capped: bool,
    initials: String,
}

/// The commit list as the terminal draws it.
///
/// Holds the shared model and the terminal's own drawing derivations: the
/// box-drawing [`Draw`] table, its glyph alphabet, the lane count, the widest
/// gutter, the column budget and the scrollbar glyphs.
pub struct Commits {
    model: Model,
    draws: Vec<Draw>,
    glyphs: Glyphs,
    /// The honest lane count, uncapped, for the status line.
    lanes: usize,
    /// Widest gutter of any row — the lane cap's yardstick, and nothing
    /// more: the subject hugs each row's own graph, the window's layout,
    /// so a row's text starts right after the lanes that row actually
    /// drew.
    gutter: usize,
    cols: usize,
    bar: Bar,
}

impl Deref for Commits {
    type Target = Model;

    fn deref(&self) -> &Model {
        &self.model
    }
}

impl DerefMut for Commits {
    fn deref_mut(&mut self) -> &mut Model {
        &mut self.model
    }
}

impl Commits {
    /// No `Host`, deliberately: nothing here is resolved at load that a theme
    /// could change. A lane's colour is `theme.lane(hue)` and an author's is a
    /// hash and an index, both read on the frame that draws them — so editing
    /// `gitten.toml` recolours the list without rebuilding it.
    pub fn new(commits: Vec<Commit>) -> Self {
        Self::with_glyphs(commits, Glyphs::default())
    }

    /// The constructor an extension uses to draw the gutter in its own alphabet
    /// — `Glyphs::ascii()`, or a Nerd Font set.
    pub fn with_glyphs(commits: Vec<Commit>, glyphs: Glyphs) -> Self {
        let prepared = gitten_app::panes::commits::prepare(commits);
        let rows = assign_lanes(prepared.commits());
        let lanes = lane_count(&rows);
        let draws = draws(prepared.commits(), &rows);
        let gutter = draws.iter().map(|d| d.lanes * LANE_W).max().unwrap_or(0);
        Self {
            model: Model::from_prepared(prepared),
            draws,
            glyphs,
            lanes,
            gutter,
            cols: 0,
            bar: Bar::default(),
        }
    }

    /// Swaps in a refreshed history, keeping the selection's anchors by sha and
    /// rebuilding the terminal's own draw tables beside the model. A write
    /// renumbers rows; the commit under the keyboard survives more often than
    /// its row does.
    pub fn replace(&mut self, commits: Vec<Commit>) {
        self.replace_prepared(gitten_app::panes::commits::prepare(commits));
    }

    /// [`replace`](Self::replace) over the shared model's already-prepared
    /// load — what a refresh receives from `gitten_app::refresh`, so the
    /// search index is folded once.
    pub fn replace_prepared(&mut self, prepared: gitten_app::panes::commits::Prepared) {
        let rows = assign_lanes(prepared.commits());
        let draws = draws(prepared.commits(), &rows);
        self.lanes = lane_count(&rows);
        self.gutter = draws.iter().map(|d| d.lanes * LANE_W).max().unwrap_or(0);
        self.model.replace_prepared(prepared);
        self.draws = draws;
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

    // ---------------------------------------------------------------- the mouse

    /// A press in the list: the cursor moves there, and a range starts.
    pub fn press(&mut self, _col: usize, row: usize, extend: bool, _host: &Host) {
        self.model.press(row, extend);
    }

    /// The pointer moved with the button down.
    pub fn drag(&mut self, row: isize, _host: &Host) {
        self.model.drag(row);
    }

    pub fn release(&mut self) {
        self.model.release();
    }

    // ------------------------------------------------------------------ draw

    /// Draws the visible rows into `screen`, at `x` of row `y` onward, inside
    /// this pane's own columns.
    ///
    /// Every row is taken through [`Screen::span`], never [`Screen::row`]:
    /// the pane is a guest in the row, and a long subject that wrote to the
    /// whole screen would overwrite the divider and whatever sits beside it.
    /// Draws only when this pane holds the keyboard — `focused` is the
    /// caller's answer, not something the view knows — while a dragged
    /// selection keeps its ink either way, because focus moves the caret and
    /// never what the mouse is holding.
    pub fn paint(&self, screen: &mut Screen, x: usize, y: usize, focused: bool, host: &Host) {
        let theme = &host.theme;
        let blank = Ink::new(theme.chrome.dim, theme.chrome.bg);
        let cursor = self.model.view.cursor();
        // A range of one is the cursor and nothing more, so a click looks exactly
        // like a keypress and only a real drag lights up.
        let selected = match self.model.has_range() {
            true => self.model.selected(),
            false => 0..0,
        };
        for i in 0..self.model.view.height() {
            let row = y + i;
            // Two lookups, and both have to be read: `row_at` is the viewport
            // row, which the cursor and the selection address, and `visible`
            // names the commit it stands for.
            let Some(vis) = self.model.view.row_at(i) else {
                screen.span(row, x, self.cols).wash(blank);
                continue;
            };
            let Some(&index) = self.model.visible().get(vis) else {
                screen.span(row, x, self.cols).wash(blank);
                continue;
            };
            let bg = match (focused && vis == cursor, selected.contains(&vis)) {
                (true, _) => theme.chrome.selection_bg,
                (false, true) => theme.chrome.selected_bg,
                (false, false) => theme.chrome.bg,
            };
            let mut pen = screen.span(row, x, self.cols);
            self.row(&mut pen, index, bg, theme, focused && vis == cursor);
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

    /// lazygit's order — sha, author, graph, subject — because the graph is the
    /// column that changes width and putting it last would move the subject.
    ///
    /// `index` is a *source* index: [`Commits::paint`] has already consulted the
    /// visible table and hands over the commit it names.
    fn row(&self, pen: &mut Pen, index: usize, bg: Rgb, theme: &Theme, cursor: bool) {
        let c = &self.model.commits()[index];
        let d = &self.draws[index];
        // A sub-pen per column, so neither can push the graph sideways however
        // long the sha or the name is — a fixed column that a long value moves
        // is not a column.
        let dim = Ink::new(theme.chrome.dim, bg);
        // A copied commit says so in its sha and nowhere else. The column is
        // pure furniture — it spends its foreground on nothing, unlike the
        // author's hue or a lane's — so lifting it to the accent costs no
        // information, takes no cell, and stays invisible while the
        // clipboard is empty. Not a background: that is the cursor's and the
        // drag's, and a row can only have one of those.
        let sha_ink = match self.model.is_copied(index) {
            true => Ink::new(theme.chrome.accent, bg),
            false => dim,
        };
        pen.take(SHA_W - 1).put(&c.short, sha_ink);
        pen.put(" ", dim);
        pen.take(WHO_W - 1)
            .put(&d.initials, Ink::new(theme.author(&c.author), bg));
        pen.put(" ", dim);

        // The subject hugs the row's own graph — the window's per-row
        // layout. One space after the lanes this row drew, however wide
        // the busiest row in the history is.
        self.gutter(pen, d, bg, theme);
        pen.put(" ", Ink::new(theme.chrome.fg, bg));
        // The cursor row's subject is bold — the mock's one emphasis in a
        // wall of uniform rows, and what the eye lands on while scrolling.
        // The sha, initials and graph stay plain: the row is one claim, not
        // four.
        let mut subject = Ink::new(theme.chrome.fg, bg);
        if cursor {
            subject = subject.bold();
        }
        pen.put(&c.subject, subject);
        pen.wash(Ink::new(theme.chrome.fg, bg));
    }

    /// One row of the graph.
    ///
    /// Painted in one left-to-right pass over the *cells*, not over the lanes,
    /// because a connector occupies cells between two lanes and a lane may be
    /// crossed by one. Each cell asks what belongs in it and the answer is
    /// local, which is what keeps this a `for` over at most 24 columns rather
    /// than a sort of segments.
    fn gutter(&self, pen: &mut Pen, d: &Draw, bg: Rgb, theme: &Theme) {
        let g = &self.glyphs;
        let dot = (d.lane as usize).min(MAX_LANES - 1);
        // Where the horizontal connectors have to reach: the furthest lane that
        // joins this dot, on each side.
        let reach = |ends: &[(u16, u16)]| {
            ends.iter()
                .map(|(l, _)| (*l as usize).min(MAX_LANES - 1))
                .fold((dot, dot), |(lo, hi), l| (lo.min(l), hi.max(l)))
        };
        let (m_lo, m_hi) = reach(&d.merges);
        let (f_lo, f_hi) = reach(&d.forks);
        let (lo, hi) = (m_lo.min(f_lo), m_hi.max(f_hi));

        let hue_of = |lane: usize| -> Option<u16> {
            d.through
                .iter()
                .chain(&d.merges)
                .chain(&d.forks)
                .find(|(l, _)| (*l as usize).min(MAX_LANES - 1) == lane)
                .map(|(_, h)| *h)
        };

        for cell in 0..d.lanes * LANE_W {
            let lane = cell / LANE_W;
            let on_lane = cell % LANE_W == 0;
            let overflow = d.capped && lane == MAX_LANES - 1;

            let (ch, hue) = if on_lane && lane == dot {
                (if d.merge { g.merge_dot } else { g.dot }, Some(d.hue))
            } else if on_lane {
                match (
                    d.merges
                        .iter()
                        .find(|(l, _)| (*l as usize).min(MAX_LANES - 1) == lane),
                    d.forks
                        .iter()
                        .find(|(l, _)| (*l as usize).min(MAX_LANES - 1) == lane),
                    d.through
                        .iter()
                        .find(|(l, _)| (*l as usize).min(MAX_LANES - 1) == lane),
                ) {
                    // A lane that arrives from above and turns toward the dot.
                    // Its corner points *up* because the row above is newer.
                    (Some((_, h)), _, _) => {
                        (if lane < dot { g.up_left } else { g.up_right }, Some(*h))
                    }
                    // A lane born here, continuing into older history below.
                    (None, Some((_, h)), _) => (
                        if lane < dot {
                            g.down_left
                        } else {
                            g.down_right
                        },
                        Some(*h),
                    ),
                    // A lane minding its own business — crossed by a connector
                    // if one passes over it.
                    (None, None, Some((_, h))) => {
                        let crossed = lane > lo && lane < hi;
                        (if crossed { g.cross } else { g.through }, Some(*h))
                    }
                    (None, None, None) => (' ', None),
                }
            } else {
                // Between two lanes: connector, or nothing.
                let between = cell > lo * LANE_W && cell < hi * LANE_W;
                (
                    if between { g.run } else { ' ' },
                    hue_of(lane).or(Some(d.hue)),
                )
            };

            // Past the cap every lane shares one column, so they share one grey
            // and stop pretending to be individuals.
            let fg = match (overflow, hue) {
                (true, _) => theme.lane_overflow,
                (false, Some(h)) => theme.lane(h as usize),
                (false, None) => theme.chrome.bg,
            };
            pen.put(&ch.to_string(), Ink::new(fg, bg));
        }
    }

    /// One line describing the list, for whatever draws a status bar. The lane
    /// count is the uncapped one: "280 lanes" is worth knowing when twelve are
    /// drawn. Position is counted over the *visible* rows — what the cursor
    /// addresses — while `filter_note` is what says the list is narrower than
    /// what was loaded.
    ///
    /// A standing filter spells both numbers: `1/1 of 141`, because a bare
    /// `1/1` over a narrowed list reads as a repository with one commit in
    /// it, and that is the one lie a status line must not tell. The prompt
    /// carries the live count while it stands; this carries it after — the
    /// filter outlives the prompt, so its count does too.
    pub fn status(&self) -> String {
        let hits = self.model.visible_len();
        let position = match self.model.query() {
            Some(_) => format!(
                "{}/{} of {}",
                (self.model.cursor() + 1).min(hits),
                hits,
                self.model.len()
            ),
            None => format!("{}/{}", (self.model.cursor() + 1).min(hits), hits),
        };
        let mut out = format!("{position} · {} lanes", self.lanes);
        if self.lanes > MAX_LANES {
            out.push_str(&format!(" · {MAX_LANES} drawn"));
        }
        if let Some(note) = self.model.mark_note() {
            out.push_str(&format!(" · {note}"));
        }
        // A marked base is carried into a rebase the reader may run from
        // another pane entirely, so the list that holds it says so for as
        // long as it stands.
        if let Some(base) = self.model.base() {
            out.push_str(&format!(" · base {base}"));
        }
        // The pending fixup kind is said only while it is not the default:
        // the default is what the help entry promises, and a quiet status
        // line is the point.
        let fixup = self.model.fixup_kind();
        if fixup != FixupKind::default() {
            out.push_str(&format!(" · F:{}", fixup.describe()));
        }
        out
    }
}

/// Walks the history once, resolving every row's lanes to hues.
///
/// The order of the claims and releases is not incidental — see
/// [`gitten_core::graph::Hues`], which documents it, because getting it wrong
/// wastes a colour per merge and a busy repository then runs out.
fn draws(commits: &[Commit], rows: &[GraphRow]) -> Vec<Draw> {
    let mut hues = Hues::new();
    let mut out = Vec::with_capacity(rows.len());
    for (c, r) in commits.iter().zip(rows) {
        let hue = hues.claim(r.lane);
        let merges: Vec<(u16, u16)> = r
            .merges
            .iter()
            .map(|&m| (m as u16, hues.claim(m)))
            .collect();
        let through: Vec<(u16, u16)> = r
            .through
            .iter()
            .map(|&t| (t as u16, hues.claim(t)))
            .collect();

        // Branches that end here give their colour back, and a root gives up its
        // own lane, *before* the forks below claim theirs.
        for &m in &r.merges {
            hues.release(m);
        }
        if c.parents.is_empty() {
            hues.release(r.lane);
        }
        let forks: Vec<(u16, u16)> = r.forks.iter().map(|&f| (f as u16, hues.claim(f))).collect();

        let widest = r
            .through
            .iter()
            .chain(&r.merges)
            .chain(&r.forks)
            .copied()
            .chain(std::iter::once(r.lane))
            .max()
            .unwrap_or(0);

        out.push(Draw {
            lane: r.lane as u16,
            hue,
            merge: c.parents.len() > 1,
            through,
            merges,
            forks,
            lanes: widest.min(MAX_LANES - 1) + 1,
            capped: widest >= MAX_LANES,
            initials: initials(&c.author),
        });
    }
    out
}

/// The `view.*` vocabulary — the verbs are the shared model's; this impl is
/// what [`run_view_commands`] routes them by name. `scroll_x` keeps its
/// default no-op: the graph does not pan sideways.
///
/// [`run_view_commands`]: gitten_core::view::run_view_commands
impl gitten_core::view::Scrollable for Commits {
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

/// The [`Pane`] half of the commit list — the tenant contract over the shared
/// model. `view.*` and `search.*` come from the provided `run`; what is this
/// pane's alone is `select.mark`.
impl crate::pane::Pane for Commits {
    fn scrollable(&mut self) -> &mut dyn gitten_core::view::Scrollable {
        self
    }

    fn mode(&self) -> &'static str {
        "commits"
    }

    fn set_scrolloff(&mut self, rows: usize) {
        self.model.set_scrolloff(rows);
    }

    fn resize(&mut self, cols: usize, height: usize, _host: &Host) {
        Commits::resize(self, cols, height);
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
        Commits::paint(self, screen, x, y, focused, host);
    }

    fn status(&self, _host: &Host) -> String {
        Commits::status(self)
    }

    fn paint_bar(
        &self,
        screen: &mut Screen,
        x: usize,
        divider: Option<usize>,
        y: usize,
        host: &Host,
    ) {
        Commits::paint_bar(self, screen, x, divider, y, host);
    }

    fn press(&mut self, col: usize, row: usize, _clicks: u8, extend: bool, host: &Host) {
        Commits::press(self, col, row, extend, host);
    }

    fn drag(&mut self, _col: usize, row: isize, host: &Host) {
        Commits::drag(self, row, host);
    }

    fn release(&mut self) {
        Commits::release(self);
    }

    fn copy_text(&self) -> String {
        self.model.copy_text()
    }

    fn selection(&self) -> String {
        self.model.selection()
    }

    fn select_all(&mut self) {
        self.model.select_all();
    }

    fn select_none(&mut self) -> bool {
        self.model.select_none()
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

    fn verbs(&mut self, command: &str, _host: &Host) -> bool {
        match command {
            "select.mark" => {
                self.model.select_mark();
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::parse_log;

    /// A merge of two branches off one root, newest first:
    ///
    /// ```text
    ///   m   merge of a and b
    ///   a   on the trunk
    ///   b   on a branch
    ///   r   root
    /// ```
    const LOG: &str = "\
m\x1fmmmmmmm\x1fa b\x1fAda Lovelace\x1f1700000400\x1fMerge branch\x1e\
a\x1faaaaaaa\x1fr\x1fAda Lovelace\x1f1700000300\x1fOn the trunk\x1e\
b\x1fbbbbbbb\x1fr\x1fGrace Hopper\x1f1700000200\x1fOn a branch\x1e\
r\x1frrrrrrr\x1f\x1fAda Lovelace\x1f1700000100\x1fRoot\x1e";

    fn view(log: &str, cols: usize, height: usize) -> (Commits, Host) {
        let host = Host::new();
        let mut c = Commits::new(parse_log(log));
        c.resize(cols, height);
        (c, host)
    }

    fn painted(c: &Commits, host: &Host) -> Vec<String> {
        let mut screen = Screen::new(c.cols, c.view.height() + 2);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, host);
        (0..c.view.height()).map(|y| screen.row_text(y)).collect()
    }

    /// A list long enough to scroll, so the scrollbar has something to say.
    fn many(n: usize) -> String {
        (0..n)
            .map(|i| {
                let parent = match i + 1 < n {
                    true => format!("c{}", i + 1),
                    false => String::new(),
                };
                format!(
                    "c{i}\x1fc{i:06}\x1f{parent}\x1fAda Lovelace\x1f17000000{i:02}\x1fCommit {i}\x1e"
                )
            })
            .collect()
    }

    #[test]
    fn the_cursor_subject_is_bold_and_its_neighbours_are_not() {
        // The mock's one emphasis in a wall of uniform rows: the cursor
        // row's subject, and only while the pane holds the keyboard.
        let (c, host) = view(LOG, 60, 4);
        let mut screen = Screen::new(60, 6);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        for (y, subject) in ["Merge branch", "On the trunk", "On a branch", "Root"]
            .iter()
            .enumerate()
        {
            let text = screen.row_text(y);
            let x = text
                .find(subject)
                .unwrap_or_else(|| panic!("{subject} not drawn: {text:?}"));
            assert_eq!(
                screen.ink(x, y).unwrap().bold,
                y == 0,
                "row {y} ({subject})"
            );
        }

        // Unfocused, the cursor lends no emphasis: nothing in a pane
        // without the keyboard claims otherwise.
        let mut screen = Screen::new(60, 6);
        c.paint(&mut screen, 0, 0, false, &host);
        let text = screen.row_text(0);
        let x = text.find("Merge branch").expect("the subject drawn");
        assert!(
            !screen.ink(x, 0).unwrap().bold,
            "an unfocused pane stayed bold"
        );
    }

    #[test]
    fn a_click_moves_the_cursor_and_a_drag_selects_the_commits_between() {
        let (mut c, host) = view(LOG, 60, 4);
        c.press(20, 2, false, &host);
        assert_eq!(c.cursor(), 2);
        // A click selects nothing — so copy-on-select does not fire on one —
        // but the copy key still has a commit to act on.
        assert_eq!(c.selection(), "");
        assert_eq!(c.copy_text(), "bbbbbbb On a branch");
        c.drag(0, &host);
        c.release();
        assert_eq!(c.selected(), 0..3);
        assert_eq!(
            c.selection(),
            "mmmmmmm Merge branch\naaaaaaa On the trunk\nbbbbbbb On a branch"
        );
    }

    #[test]
    fn a_selected_range_is_lit_and_a_single_click_looks_like_a_keypress() {
        let (mut c, host) = view(LOG, 60, 4);
        c.press(20, 0, false, &host);
        let mut screen = Screen::new(c.cols, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        assert_eq!(screen.ink(0, 0).unwrap().bg, host.theme.chrome.selection_bg);
        assert_eq!(
            screen.ink(0, 1).unwrap().bg,
            host.theme.chrome.bg,
            "one row lit two"
        );
        // Now a real drag: the rows behind the cursor take the selected colour.
        c.drag(2, &host);
        c.paint(&mut screen, 0, 0, true, &host);
        assert_eq!(screen.ink(0, 1).unwrap().bg, host.theme.chrome.selected_bg);
        assert_eq!(
            screen.ink(0, 2).unwrap().bg,
            host.theme.chrome.selection_bg,
            "the cursor"
        );
    }

    #[test]
    fn the_bar_column_is_the_row_under_it_and_the_list_does_not_jump() {
        let (mut c, host) = view(&many(200), 60, 10);
        // The bar is an indicator: a press on its column is a press on the
        // row underneath, like any other column, and nothing about the bar
        // itself scrolls or grabs.
        let top = c.top();
        c.press(59, 4, false, &host);
        assert_eq!(c.top(), top, "a press on the bar column did not scroll");
        assert_eq!(
            c.selected(),
            4..5,
            "it selected the row under the bar, as a column of text"
        );
        c.release();
    }

    #[test]
    fn a_row_is_sha_initials_graph_then_subject() {
        let (c, host) = view(LOG, 60, 4);
        let rows = painted(&c, &host);
        assert!(rows[0].starts_with("mmmmmmm AL "), "{:?}", rows[0]);
        assert!(rows[0].ends_with("Merge branch"), "{:?}", rows[0]);
        assert!(
            rows[2].contains("GH"),
            "the author column is per commit: {:?}",
            rows[2]
        );
    }

    #[test]
    fn the_subject_hugs_the_rows_own_graph() {
        // The window's layout: one space after the lanes this row drew,
        // so a trunk row's subject sits left of a merge row's — and no
        // row ships dead cells between its graph and its name.
        let (c, host) = view(LOG, 60, 4);
        let rows = painted(&c, &host);
        // Display columns, not bytes: box drawing is three bytes a glyph, so a
        // `find` compares the wrong thing and passes or fails by the graph's
        // shape rather than by its width.
        let at =
            |row: &String, word: &str| crate::screen::width(&row[..row.find(word).expect(word)]);
        // SHA_W + WHO_W of furniture, then the row's own lanes × 2, then
        // the separating space — whatever each row's graph needs, with no
        // fixed column and no dead cells between graph and name.
        for (i, row) in rows.iter().enumerate() {
            let word = match i {
                0 => "Merge branch",
                1 => "On the trunk",
                2 => "On a branch",
                _ => "Root",
            };
            assert_eq!(
                at(row, word),
                11 + c.draws[i].lanes * LANE_W + 1,
                "row {i} ({:?}): {:?}",
                c.draws[i].lanes,
                row
            );
        }
    }

    #[test]
    fn a_merge_commit_is_drawn_heavier_than_an_ordinary_one() {
        let (c, host) = view(LOG, 60, 4);
        let rows = painted(&c, &host);
        assert!(rows[0].contains('◉'), "{:?}", rows[0]);
        assert!(
            rows[1].contains('●') && !rows[1].contains('◉'),
            "{:?}",
            rows[1]
        );
    }

    #[test]
    fn a_forked_lane_points_down_and_a_converging_one_points_up() {
        // The orientation trap: `git log` is newest-first, so a row below is
        // older. Backwards, this draws branches merging into their children.
        let (c, host) = view(LOG, 60, 4);
        let rows = painted(&c, &host);
        // The merge forks lane 1 for its second parent: it continues downward.
        assert!(
            rows[0].contains('╮'),
            "the fork did not point down: {:?}",
            rows[0]
        );
        // The root has both branches converging on it from above.
        assert!(
            rows[3].contains('╯'),
            "the merge did not point up: {:?}",
            rows[3]
        );
    }

    #[test]
    fn a_lane_passing_through_is_a_vertical_and_the_connector_crosses_it() {
        // A fork that has to reach *over* an occupied lane. `t` puts `b` in lane
        // 1, so `m`'s second parent lands in lane 2 and the run from `m`'s dot
        // crosses a lane that has nothing to do with it.
        let log = "\
t\x1ft\x1fm b\x1fA\x1f1\x1ftip\x1e\
m\x1fm\x1fa c\x1fA\x1f1\x1fmerge\x1e\
b\x1fb\x1fr\x1fA\x1f1\x1fother\x1e\
a\x1fa\x1fr\x1fA\x1f1\x1ftrunk\x1e\
c\x1fc\x1fr\x1fA\x1f1\x1fthird\x1e\
r\x1fr\x1f\x1fA\x1f1\x1froot\x1e";
        let (c, host) = view(log, 70, 6);
        let rows = painted(&c, &host);
        assert!(rows[1].contains('─'), "no connector: {:?}", rows[1]);
        assert!(
            rows[1].contains('┼'),
            "the connector broke a lane: {:?}",
            rows[1]
        );
    }

    #[test]
    fn a_copied_commit_lifts_its_sha_to_the_accent_and_moves_nothing() {
        // The clipboard's one visible claim: the sha column, which spends
        // its foreground on nothing otherwise. Two rows, one copied, and
        // the *text* of every row identical either way — an indicator that
        // took a cell would shift the graph and the subject with it.
        let (mut c, host) = view(LOG, 60, 4);
        let before = painted(&c, &host);
        let dim = host.theme.chrome.dim;
        let accent = host.theme.chrome.accent;
        assert_ne!(dim, accent, "the theme cannot tell a copy apart");

        let mut screen = Screen::new(60, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        assert_eq!(screen.ink(0, 1).unwrap().fg, dim, "quiet while empty");

        // `a` is the second row of `LOG`; the row the cursor is on is the
        // first, so the ink is not the cursor's doing.
        c.set_copied(&[b"a".to_vec()]);
        assert!(c.is_copied(1));
        assert!(!c.is_copied(0));
        let mut screen = Screen::new(60, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        assert_eq!(screen.ink(0, 1).unwrap().fg, accent, "the copy is unmarked");
        assert_eq!(screen.ink(0, 0).unwrap().fg, dim, "the ink spread");
        assert_eq!(painted(&c, &host), before, "the ink moved a column");

        // A refresh renumbers rows and the copy is still the copy: the set
        // is shas, and `replace` is documented not to change how it draws.
        c.replace(parse_log(LOG));
        assert!(c.is_copied(1), "the refresh forgot the clipboard");
    }

    #[test]
    fn a_branch_keeps_its_colour_and_a_recycled_lane_does_not() {
        let (c, host) = view(LOG, 60, 4);
        let mut screen = Screen::new(60, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        // The trunk is the first colour the wheel hands out.
        let dot = (0..60)
            .find(|x| screen.char_at(*x, 1) == Some('●'))
            .unwrap();
        assert_eq!(screen.ink(dot, 1).unwrap().fg, host.theme.lane(0));
        // The branch is not.
        let branch = (0..60)
            .find(|x| screen.char_at(*x, 2) == Some('●'))
            .unwrap();
        assert_ne!(screen.ink(branch, 2).unwrap().fg, host.theme.lane(0));
    }

    #[test]
    fn lanes_past_the_cap_share_one_dim_column() {
        // git/git runs 280 concurrent lanes; a gutter that wide pushes the
        // subject off the screen entirely.
        let mut log = String::from("h\x1fh\x1f");
        let parents: Vec<String> = (0..30).map(|i| format!("p{i}")).collect();
        log.push_str(&parents.join(" "));
        log.push_str("\x1fA\x1f1\x1foctopus\x1e");
        for p in &parents {
            log.push_str(&format!("{p}\x1f{p}\x1f\x1fA\x1f1\x1fparent\x1e"));
        }
        let (c, host) = view(&log, 120, 8);
        assert!(c.lanes > MAX_LANES, "{} lanes", c.lanes);
        assert!(c.status().contains("drawn"), "{}", c.status());
        assert!(
            c.gutter <= MAX_LANES * LANE_W,
            "the gutter blew past the cap"
        );
        let mut screen = Screen::new(120, 8);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        let last = SHA_W + WHO_W + (MAX_LANES - 1) * LANE_W;
        assert_eq!(screen.ink(last, 0).unwrap().fg, host.theme.lane_overflow);
    }

    #[test]
    fn exactly_the_cap_is_not_dimmed() {
        // The plausible wrong answer is `lanes == MAX_LANES`. A repository with
        // exactly twelve lanes hides nothing, and dimming its last column says
        // there is more history over there when there is not.
        let mut log = String::from("h\x1fh\x1f");
        let parents: Vec<String> = (0..MAX_LANES).map(|i| format!("p{i}")).collect();
        log.push_str(&parents.join(" "));
        log.push_str("\x1fA\x1f1\x1foctopus\x1e");
        for p in &parents {
            log.push_str(&format!("{p}\x1f{p}\x1f\x1fA\x1f1\x1fparent\x1e"));
        }
        let (c, host) = view(&log, 120, 4);
        assert_eq!(c.lanes, MAX_LANES);
        assert!(!c.status().contains("drawn"), "{}", c.status());
        let mut screen = Screen::new(120, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        let last = SHA_W + WHO_W + (MAX_LANES - 1) * LANE_W;
        assert_ne!(screen.ink(last, 0).unwrap().fg, host.theme.lane_overflow);
    }

    #[test]
    fn a_replaceable_glyph_set_reaches_the_screen() {
        // Rule 1 for the one thing in here that is purely appearance: an
        // extension swaps the alphabet without touching `paint`.
        let host = Host::new();
        let mut c = Commits::with_glyphs(parse_log(LOG), Glyphs::ascii());
        c.resize(60, 4);
        let rows = painted(&c, &host);
        assert!(rows[0].contains('@'), "{:?}", rows[0]);
        assert!(rows[1].contains('*'), "{:?}", rows[1]);
        assert!(
            !rows.iter().any(|r| r.contains('│')),
            "box drawing survived: {rows:?}"
        );
    }

    #[test]
    fn the_selected_row_is_a_bar_across_the_whole_width() {
        let (mut c, host) = view(LOG, 60, 4);
        c.down();
        let mut screen = Screen::new(60, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        let bar = host.theme.chrome.selection_bg;
        assert_eq!(screen.ink(0, 1).unwrap().bg, bar);
        assert_eq!(screen.ink(59, 1).unwrap().bg, bar);
        assert_ne!(screen.ink(0, 0).unwrap().bg, bar);
    }

    /// The clamp, the page and the margin are
    /// [`gitten_core::view::Viewport`]'s and are tested there, over a viewport
    /// and no commits at all. What is this list's is the row the rules land on
    /// meaning a *commit* — everything that opens a diff, copies a sha or names
    /// a rebase target reads `current`, and a cursor that is right while
    /// `current` is off by one is the bug none of those would survive.
    #[test]
    fn each_pane_clips_to_its_span_and_owns_its_scrollbar() {
        // The pane is a guest in the row: it draws from column 20 for 30
        // columns, and the divider on either side of it — and the pane that
        // owns the rest of the screen — must survive a subject far longer
        // than the pane is wide. Long enough to scroll, so the bar is there
        // to be owned.
        let long = "subject ".repeat(12);
        let mut log = format!("l\x1flllllll\x1fc1\x1fAda Lovelace\x1f1700000000\x1f{long}\x1e");
        for i in 1..200 {
            let parent = format!("c{}", i + 1);
            log.push_str(&format!(
                "c{i}\x1fc{i:06}\x1f{parent}\x1fAda Lovelace\x1f17000000{i:02}\x1fCommit {i}\x1e"
            ));
        }
        let (mut c, host) = view(&log, 30, 4);
        c.press(10, 0, false, &host); // a cursor, to paint ink
        let mut screen = Screen::new(60, 5);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        // Sentinels on the divider columns, so anything painted outside the
        // pane's span is visible rather than merely absent.
        for y in 0..5 {
            screen.over(19, y, '╎', host.theme.chrome.accent);
            screen.over(50, y, '╎', host.theme.chrome.accent);
        }
        c.paint(&mut screen, 20, 1, true, &host);
        for y in 0..5 {
            assert_eq!(
                screen.char_at(19, y),
                Some('╎'),
                "the pane wrote over the left divider at row {y}"
            );
            assert_eq!(
                screen.char_at(50, y),
                Some('╎'),
                "the pane wrote over the neighbour at row {y}"
            );
        }
        assert!(
            screen.row_text(0).chars().all(|c| c == ' ' || c == '╎'),
            "the pane wrote above its box: {:?}",
            screen.row_text(0)
        );
        // Everything it drew, it drew inside its own columns: nothing past
        // the pane's right edge, and content inside it.
        for x in 51..60 {
            assert_eq!(
                screen.char_at(x, 1),
                Some(' '),
                "the pane drew at column {x}"
            );
        }
        assert!(
            (20..50).any(|x| screen.char_at(x, 1).is_some_and(|c| c != ' ')),
            "nothing was drawn inside the pane"
        );
        // The pane paints no bar of its own — the column past its span is
        // the app's, and the pane's paint leaves it exactly as it found it.
        assert_eq!(
            screen.char_at(49, 1),
            Some(' '),
            "the pane painted a bar into its own last column"
        );
        let under = screen.ink(49, 1).unwrap().bg;
        let divider_under = screen.ink(50, 1).unwrap().bg;
        // The app overlays the bar on the pane's last cell, whose right edge
        // meets the divider, and keeps that divider and both backgrounds intact.
        c.paint_bar(&mut screen, 49, Some(50), 1, &host);
        assert_eq!(
            screen.char_at(49, 1),
            Some('▐'),
            "the bar's edge half is missing"
        );
        assert_eq!(
            screen.ink(49, 1).unwrap().bg,
            under,
            "the bar replaced the row background underneath it"
        );
        assert_eq!(
            screen.char_at(50, 1),
            Some('╎'),
            "the bar repainted the divider"
        );
        assert_eq!(
            screen.ink(50, 1).unwrap().bg,
            divider_under,
            "the bar replaced the divider background"
        );
    }

    #[test]
    fn an_unfocused_pane_draws_no_cursor_bar_but_keeps_its_selection() {
        let (mut c, host) = view(LOG, 60, 4);
        c.press(10, 0, false, &host);
        c.drag(2, &host);
        c.release();
        let mut screen = Screen::new(60, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, false, &host);
        assert_ne!(
            screen.ink(0, 0).unwrap().bg,
            host.theme.chrome.selection_bg,
            "an unfocused pane drew the cursor bar"
        );
        assert_eq!(
            screen.ink(0, 1).unwrap().bg,
            host.theme.chrome.selected_bg,
            "focus took the dragged selection's ink with it"
        );
    }

    #[test]
    fn a_standing_filter_spells_what_it_stands_on() {
        // The prompt's live count dies with the prompt; the status line
        // carries the same numbers after — `1/2 of 4`, and never a bare pair
        // that reads as a repository with one commit in it.
        let (mut c, _) = view(LOG, 60, 10);
        assert_eq!(c.status(), "1/4 · 2 lanes");
        c.apply_query("branch");
        assert_eq!(c.status(), "1/2 of 4 · 2 lanes");
        // Clearing restores the bare pair.
        c.apply_query("   ");
        assert_eq!(c.status(), "1/4 · 2 lanes");
    }

    #[test]
    fn an_empty_log_draws_nothing_and_panics_nowhere() {
        let (mut c, host) = view("", 40, 6);
        assert!(c.is_empty());
        c.down();
        c.page(-1);
        c.to_bottom();
        assert_eq!(c.cursor(), 0);
        assert_eq!(c.current(), None);
        let rows = painted(&c, &host);
        assert!(rows.iter().all(|r| r.is_empty()), "{rows:?}");
        assert_eq!(c.status(), "0/0 · 1 lanes");
    }

    #[test]
    fn a_narrow_terminal_clips_the_subject_rather_than_the_graph() {
        // The graph is the part that cannot be reconstructed by reading; a
        // truncated subject still says what it is.
        let (c, host) = view(LOG, 20, 4);
        let rows = painted(&c, &host);
        assert!(
            rows[0].contains('◉'),
            "the graph was clipped first: {:?}",
            rows[0]
        );
    }

    // ----------------------------------------------------------------- search

    #[test]
    fn a_filtered_cursor_keeps_the_existing_selection_bar() {
        // Filtering is the hit marker, exactly as in the window: the cursor's
        // own row keeps the bar it always had, the surviving rows stay plain —
        // they are hits, but every row on screen is a hit and a wall of colour
        // would say nothing — and the drag colour stays the drag's.
        let (mut c, host) = view(LOG, 60, 4);
        c.apply_query("branch");
        assert_eq!(c.filter_note().as_deref(), Some("2/4"));
        let mut screen = Screen::new(c.cols, 4);
        screen.clear(Ink::new(host.theme.chrome.fg, host.theme.chrome.bg));
        c.paint(&mut screen, 0, 0, true, &host);
        assert_eq!(screen.ink(0, 0).unwrap().bg, host.theme.chrome.selection_bg);
        assert_eq!(
            screen.ink(59, 0).unwrap().bg,
            host.theme.chrome.selection_bg,
            "the bar runs the whole width"
        );
        assert_eq!(
            screen.ink(0, 1).unwrap().bg,
            host.theme.chrome.bg,
            "an ordinary hit is not lit twice"
        );
        assert_ne!(
            screen.ink(0, 1).unwrap().bg,
            host.theme.chrome.selected_bg,
            "nothing dragged, nothing selected"
        );
    }
}
