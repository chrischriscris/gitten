//! The design's tokens: every colour, size and type style the window draws
//! with, named for what it is used for rather than what it looks like.
//!
//! Lifted from the v3 canvas (`gitten v3 — a workbench, not a reader`). A
//! screen never writes a hex value or a pixel size of its own: when one is
//! missing, it is added here first, so the whole window keeps one look and a
//! theme can later replace this table in one place.
//!
//! Diff line colours are not here — they come from `gitten_core::theme`, the
//! same palette the other clients draw diffs with.

use std::cell::Cell;

use gitten_core::theme::{Rgb, Theme, mix, readable};
use rune::Color;
use rune::tok::{Family, TextStyle};

fn hex(rgb: Rgb) -> Color {
    Color::srgb(rgb)
}

// ---------------------------------------------------------------- surfaces

/// The window behind everything.
pub fn bg() -> Color {
    hex(palette().bg)
}
/// The title bar with the desk tabs.
pub fn titlebar() -> Color {
    hex(palette().titlebar)
}
/// The view strip under the title bar (Changes / Review / History).
pub fn strip() -> Color {
    hex(palette().strip)
}
/// The agent desk's strip, tinted toward the AI hue.
pub fn strip_ai() -> Color {
    hex(palette().strip_ai)
}
/// The sidebar, a step under the page it sits beside.
pub fn sidebar() -> Color {
    hex(palette().sidebar)
}
/// Side rails (files, draft commits, groups, details).
pub fn rail() -> Color {
    hex(palette().rail)
}
/// A card's body (a diff hunk, a review section).
pub fn card() -> Color {
    hex(palette().card)
}
/// A card's header band.
pub fn card_head() -> Color {
    hex(palette().card_head)
}
/// A button at rest.
pub fn control() -> Color {
    hex(palette().control)
}
/// A floating surface: popovers, the selection toolbar.
pub fn popover() -> Color {
    hex(palette().popover)
}
/// The selection toolbar over a diff.
pub fn toolbar() -> Color {
    hex(palette().toolbar)
}
/// The inset well a segmented control sits in.
pub fn well() -> Color {
    hex(palette().well)
}
/// A selected tab, segment or row.
pub fn on() -> Color {
    hex(palette().on)
}
/// The current row in a rail list.
pub fn row_on() -> Color {
    hex(palette().row_on)
}
/// A row under the pointer in a list that has a current one: half of it, so
/// the two never read alike.
pub fn row_hover() -> Color {
    row_on().mix(rail(), 0.5)
}
/// A neutral count bubble.
pub fn bubble() -> Color {
    hex(palette().bubble)
}
/// A code chip (`rows.rs:40`) on a rail card.
pub fn chip() -> Color {
    hex(palette().chip)
}

// ----------------------------------------------------------------- borders

/// Between bands: title bar, strip, rails.
pub fn line() -> Color {
    hex(palette().line)
}
/// Around a card.
pub fn line_card() -> Color {
    hex(palette().line_card)
}
/// Around a button or a field.
pub fn line_control() -> Color {
    hex(palette().line_control)
}
/// Around a floating surface, and a keycap's edge.
pub fn line_float() -> Color {
    hex(palette().line_float)
}
/// Rows inside a table.
pub fn line_row() -> Color {
    hex(palette().line_row)
}

// -------------------------------------------------------------------- text

/// Body text.
pub fn text() -> Color {
    hex(palette().text)
}
/// Text on a selected surface, titles.
pub fn text_strong() -> Color {
    hex(palette().text_strong)
}
/// Code and secondary body text.
pub fn text_soft() -> Color {
    hex(palette().text_soft)
}
/// Captions, counts, anything that supports a primary value.
pub fn muted() -> Color {
    hex(palette().muted)
}
/// Section labels (uppercase).
pub fn label() -> Color {
    hex(palette().label)
}
/// An unselected tab's text and an icon at rest.
pub fn idle() -> Color {
    hex(palette().idle)
}
/// Line numbers.
pub fn faint() -> Color {
    hex(palette().faint)
}
/// A keycap's glyph.
pub fn key_text() -> Color {
    hex(palette().key_text)
}

// ------------------------------------------------------------------- hues

/// The one accent: the primary action, your own desk.
pub fn accent() -> Color {
    hex(palette().accent)
}
/// The accent as text and small glyphs (step numbers, ticks).
pub fn accent_text() -> Color {
    hex(palette().accent_text)
}
/// Text on a filled accent button.
pub fn accent_ink() -> Color {
    hex(palette().accent_ink)
}
/// A primary button's pressed-in keycap.
pub fn accent_key() -> Color {
    hex(palette().accent_key)
}
/// The focus halo around the button a popover hangs from.
pub fn accent_halo() -> Color {
    hex(palette().accent_halo)
}
/// A rail's resize grip under the pointer: the accent at a wash, so the
/// edge being dragged reads without a solid bar over the border.
pub fn rail_grip_hover() -> Color {
    accent().alpha(0.3)
}
/// A card's border when it is the accent's (the first draft commit).
pub fn accent_line() -> Color {
    hex(palette().accent_line)
}
/// A card's fill when it is the accent's.
pub fn accent_well() -> Color {
    hex(palette().accent_well)
}
/// Everything an AI wrote or is doing: agent desks, claims, `✦`.
pub fn ai() -> Color {
    hex(palette().ai)
}
/// The AI hue as a surface (a claim's aside).
pub fn ai_well() -> Color {
    hex(palette().ai_well)
}
/// The AI hue as a border.
pub fn ai_line() -> Color {
    hex(palette().ai_line)
}
/// Information that is neither good nor bad: moved, a teammate's branch.
pub fn info() -> Color {
    hex(palette().info)
}
/// The info hue as a tag's fill.
pub fn info_well() -> Color {
    hex(palette().info_well)
}
/// The info hue as a banner's fill and border.
pub fn info_band() -> Color {
    hex(palette().info_band)
}
pub fn info_band_line() -> Color {
    hex(palette().info_band_line)
}
/// A teammate's desk or branch.
pub fn teammate() -> Color {
    hex(palette().teammate)
}
/// Good: new, passing, no conflicts.
pub fn good() -> Color {
    hex(palette().good)
}
pub fn good_well() -> Color {
    hex(palette().good_well)
}
/// Needs a decision: unassigned, a stopped rebase.
pub fn warn() -> Color {
    hex(palette().warn)
}
/// A band waiting on a decision (an unfinished merge).
pub fn warn_well() -> Color {
    hex(palette().warn_well)
}
pub fn warn_line() -> Color {
    hex(palette().warn_line)
}
/// Bad: failing, removed.
pub fn bad() -> Color {
    hex(palette().bad)
}
pub fn bad_well() -> Color {
    hex(palette().bad_well)
}
/// A conflict's lines, by whose they are: the side already there, and the
/// one coming in.
pub fn ours() -> Color {
    hex(palette().ours)
}
pub fn theirs() -> Color {
    hex(palette().theirs)
}
/// The main branch and anything neutral beside a coloured one.
pub fn neutral() -> Color {
    hex(palette().neutral)
}
/// A selected diff line: its fill and the bar on its left edge.
pub fn selected() -> Color {
    hex(palette().selected)
}
pub fn selected_bar() -> Color {
    hex(palette().selected_bar)
}
pub fn selected_text() -> Color {
    hex(palette().selected_text)
}

// ----------------------------------------------------------------- palette

/// Every colour token, resolved against one theme. The window draws from the
/// active one, so a token is a field read.
#[derive(Clone, Copy)]
struct Palette {
    bg: Rgb,
    titlebar: Rgb,
    strip: Rgb,
    strip_ai: Rgb,
    rail: Rgb,
    sidebar: Rgb,
    card: Rgb,
    card_head: Rgb,
    control: Rgb,
    popover: Rgb,
    toolbar: Rgb,
    well: Rgb,
    on: Rgb,
    row_on: Rgb,
    bubble: Rgb,
    chip: Rgb,
    line: Rgb,
    line_card: Rgb,
    line_control: Rgb,
    line_float: Rgb,
    line_row: Rgb,
    text: Rgb,
    text_strong: Rgb,
    text_soft: Rgb,
    muted: Rgb,
    label: Rgb,
    idle: Rgb,
    faint: Rgb,
    key_text: Rgb,
    accent: Rgb,
    accent_text: Rgb,
    accent_ink: Rgb,
    accent_key: Rgb,
    accent_halo: Rgb,
    accent_line: Rgb,
    accent_well: Rgb,
    ai: Rgb,
    ai_well: Rgb,
    ai_line: Rgb,
    info: Rgb,
    info_well: Rgb,
    info_band: Rgb,
    info_band_line: Rgb,
    teammate: Rgb,
    good: Rgb,
    good_well: Rgb,
    warn: Rgb,
    warn_well: Rgb,
    warn_line: Rgb,
    bad: Rgb,
    bad_well: Rgb,
    ours: Rgb,
    theirs: Rgb,
    neutral: Rgb,
    selected: Rgb,
    selected_bar: Rgb,
    selected_text: Rgb,
}

/// The v3 canvas's own table: what the window draws in on the theme it was
/// designed in, `studio`, exactly.
const CANVAS: Palette = Palette {
    bg: 0x0c0d0e,
    titlebar: 0x111214,
    strip: 0x0f1012,
    strip_ai: 0x13121f,
    rail: 0x121315,
    sidebar: 0x08090a,
    card: 0x111214,
    card_head: 0x16171a,
    control: 0x1c1e21,
    popover: 0x1a1c1f,
    toolbar: 0x1f2125,
    well: 0x0b0c0d,
    on: 0x222428,
    row_on: 0x1d1f22,
    bubble: 0x2a2d31,
    chip: 0x1f2125,
    line: 0x222427,
    line_card: 0x25272b,
    line_control: 0x2e3135,
    line_float: 0x34373b,
    line_row: 0x1d1f22,
    text: 0xe6e7e8,
    text_strong: 0xf4f5f6,
    text_soft: 0xc9ccd0,
    muted: 0x9ba0a6,
    label: 0x8d9298,
    idle: 0xa4a9ae,
    faint: 0x666b71,
    key_text: 0xb9bdc2,
    accent: 0x5cbfa9,
    accent_text: 0x6fd0ba,
    accent_ink: 0x08201a,
    accent_key: 0x4aa893,
    accent_halo: 0x173a33,
    accent_line: 0x2b5a50,
    accent_well: 0x141a19,
    ai: 0xb8adff,
    ai_well: 0x131222,
    ai_line: 0x2a2740,
    info: 0x9db4f5,
    info_well: 0x1d2a3d,
    info_band: 0x16192a,
    info_band_line: 0x2a2f4a,
    teammate: 0x8fa8f5,
    good: 0x7fd19b,
    good_well: 0x163029,
    warn: 0xe8b878,
    warn_well: 0x29231c,
    warn_line: 0x5a4a2f,
    bad: 0xf0938a,
    bad_well: 0x452e2d,
    ours: 0x18223a,
    theirs: 0x241f3c,
    neutral: 0x6b7076,
    selected: 0x1b2c40,
    selected_bar: 0x6fa8ff,
    selected_text: 0xcfe0ff,
};

impl Palette {
    /// The canvas on `studio` as shipped; on any other theme, or a studio a
    /// `gitten.toml` has edited, the canvas's proportions in that theme's
    /// colours.
    fn of(theme: &Theme) -> Self {
        if theme.chrome == Theme::studio().chrome {
            CANVAS
        } else {
            Palette::derived(theme)
        }
    }

    /// The design's table, written in a theme's own terms. Each surface is
    /// the step off the background the v3 canvas drew it at, and each well is
    /// the share of its hue. On `studio`, the theme the canvas was drawn in,
    /// this is the canvas to within a rounding step. On any other theme it is
    /// the same proportions, so a `gitten.toml` theme recolours the whole
    /// window and not only its diffs. The four hues a theme has no word for
    /// (AI, info, a teammate, a warning) are fixed, lifted until they read.
    fn derived(theme: &Theme) -> Self {
        let (k, d) = (&theme.chrome, &theme.diff);
        let ai = readable(0xb8adff, k.bg, 3.0);
        let info = readable(0x9db4f5, k.bg, 3.0);
        let warn = readable(0xe8b878, k.bg, 3.0);
        Palette {
            bg: k.bg,
            titlebar: k.title_bg,
            strip: k.status_bg,
            strip_ai: mix(k.bg, ai, 0.0539),
            rail: mix(k.bg, k.fg, 0.0291),
            sidebar: mix(k.bg, k.fg, -0.0184),
            card: mix(k.bg, k.fg, 0.0245),
            card_head: mix(k.bg, k.fg, 0.0489),
            control: mix(k.bg, k.fg, 0.0795),
            popover: k.raised,
            toolbar: mix(k.bg, k.fg, 0.0948),
            well: mix(k.bg, k.fg, -0.0046),
            on: mix(k.bg, k.fg, 0.1086),
            row_on: k.selection_bg,
            bubble: k.keycap,
            chip: mix(k.bg, k.fg, 0.0948),
            line: k.border,
            line_card: mix(k.bg, k.fg, 0.1223),
            line_control: mix(k.bg, k.fg, 0.1667),
            line_float: mix(k.bg, k.fg, 0.1942),
            line_row: mix(k.bg, k.fg, 0.0841),
            text: k.fg,
            text_strong: mix(k.bg, k.fg, 1.0642),
            text_soft: mix(k.bg, k.fg, 0.8777),
            muted: k.dim,
            label: mix(k.bg, k.fg, 0.6116),
            idle: mix(k.bg, k.fg, 0.7156),
            faint: k.faint,
            key_text: mix(k.bg, k.fg, 0.8089),
            accent: k.accent,
            accent_text: mix(k.accent, k.fg, 0.1777),
            accent_ink: mix(k.bg, k.accent, 0.0792),
            accent_key: mix(k.accent, k.bg, 0.144),
            accent_halo: mix(k.bg, k.accent, 0.2355),
            accent_line: mix(k.bg, k.accent, 0.4253),
            accent_well: mix(k.bg, k.accent, 0.075),
            ai: readable(0xb8adff, k.bg, 3.0),
            ai_well: mix(k.bg, ai, 0.0602),
            ai_line: mix(k.bg, ai, 0.1887),
            info: readable(0x9db4f5, k.bg, 3.0),
            info_well: mix(k.bg, info, 0.1776),
            info_band: mix(k.bg, info, 0.097),
            info_band_line: mix(k.bg, info, 0.2336),
            teammate: readable(0x8fa8f5, k.bg, 3.0),
            good: d.adds_fg,
            good_well: mix(k.bg, d.adds_fg, 0.1652),
            warn: readable(0xe8b878, k.bg, 3.0),
            warn_well: mix(k.bg, warn, 0.13),
            warn_line: mix(k.bg, warn, 0.3498),
            bad: k.error,
            bad_well: mix(k.bg, k.error, 0.25),
            ours: mix(k.bg, info, 0.14),
            theirs: mix(k.bg, ai, 0.14),
            neutral: mix(k.bg, k.fg, 0.4557),
            selected: k.selected_bg,
            selected_bar: readable(0x6fa8ff, k.bg, 3.0),
            selected_text: readable(0xcfe0ff, k.selected_bg, 4.5),
        }
    }
}

thread_local! {
    static PALETTE: Cell<Palette> = const { Cell::new(CANVAS) };
}

fn palette() -> Palette {
    PALETTE.with(Cell::get)
}

/// Points every token at `theme`. Called when the window's host is built or
/// its theme changes; the UI thread is the only one that draws.
pub fn use_theme(theme: &Theme) {
    PALETTE.with(|p| p.set(Palette::of(theme)));
}

/// The host's face for code, as the mono styles below draw it: a family
/// and a point size. Set from the host when the window opens and when
/// the Font rows change it, the way [`use_theme`] is — before that the
/// mono slot at the design size, so a style read outside a window
/// draws as it always did.
#[derive(Clone, Copy)]
struct Face {
    size: f32,
    family: Family,
}

thread_local! {
    static FACE: Cell<Face> = const {
        Cell::new(Face {
            size: 12.5,
            family: Family::Mono,
        })
    };
}

/// Points the mono styles at `font`: code in the diff views at its
/// size, paths and shas in its family at their own design sizes (the
/// row says "family for code" and "point size for code"; the chrome
/// keep theirs). An empty family or a size that is not a size keeps
/// the shape already set, rather than pointing the window at nothing.
pub fn use_font(font: &gitten_core::font::Font) {
    let family = font.family.trim();
    let size = font.size;
    FACE.with(|f| {
        let mut face = f.get();
        if !family.is_empty() {
            face.family = Family::intern(family);
        }
        if size.is_finite() && size > 0.0 {
            face.size = size;
        }
        f.set(face);
    });
}

fn face() -> Face {
    FACE.with(Cell::get)
}

// ------------------------------------------------------------------ motion

/// What moves, and on which of Rune's springs and curves. Every motion here
/// shows where something went: a row to its new list, a pill to its new
/// segment, a popover out of its button. Nothing moves at rest, so none of
/// it costs a frame while the window is idle.
pub mod motion {
    use rune::tok::motion as m;
    use rune::{Anim, Curve, Easing, Spring};

    /// A presence change that lands at once: no enter or exit fade. For rows
    /// that swap in place, where a fade would paint the leaving row over the
    /// arriving one (review's rail rows when a mark regroups), and for everything on a
    /// page of diffs.
    pub const INSTANT: Anim = Anim::INSTANT;

    /// A thumb or a list's highlight sliding to the place just picked.
    pub const SLIDE: Spring = m::SNAP;
    /// A row leaving one list for another: a staged file, a reviewed hunk.
    pub const MOVE: Spring = m::REFLOW;
    /// A list's rows closing up when some fold away. Never a diff's: what is
    /// being read changes at once.
    pub const FOLD: Spring = m::SNAP;
    /// A popover opening out of its button, and closing back into it.
    pub const OPEN: Spring = m::MORPH;
    pub const CLOSE: Spring = m::MORPH_EXIT;
    /// The pill travelling between a segmented control's
    /// segments (`pill.rs`): each edge runs on a fast and a slow spring and is drawn at the one further out, so the
    /// leading edge arrives first (about 320 ms) and the trailing edge
    /// catches up (about 400 ms). Response and damping are fitted to a
    /// 60 fps recording of the pill this one copies.
    pub const TAB_PILL_LEAD: Spring = Spring::from_response(0.295, 1.0);
    /// The slow one: what makes the stretch.
    pub const TAB_PILL_TRAIL: Spring = Spring::from_response(0.44, 0.87);
    /// How long after the press a resting pill's edges set off, the leading
    /// one half a frame and the trailing one a frame and a quarter, as the
    /// recording's do.
    pub const TAB_PILL_DELAY: f32 = 1.0 / 120.0;
    pub const TAB_PILL_TRAIL_DELAY: f32 = 1.0 / 48.0;
    /// The most one frame may advance the pill: a switch that stalls a frame
    /// slows the flight instead of jumping it.
    pub const TAB_PILL_MAX_STEP: f32 = 1.0 / 30.0;
    /// How far a press shrinks a small square control about its centre.
    pub const PRESS_SCALE: f32 = 0.94;
    /// The same for a wide one, a field: the same give in points
    /// reads as a lurch across 180 of them.
    pub const PRESS_SCALE_WIDE: f32 = 0.98;
    /// A press going down: pointer-tied, barely a spring, so the control
    /// answers under the hand rather than after it.
    pub const PRESS: Spring = m::INSTANT;
    /// A press letting go: a release with a little life in it.
    pub const RELEASE: Spring = m::POP;
    /// A hover arriving: a quick fade in. Without a curve Rune lands a
    /// hover at once on the way in.
    pub const HOVER: Curve = m::CSS_ENTER;
    /// A hover leaving: the same fade, quicker on the way out.
    pub const HOVER_EXIT: Curve = m::CSS_EXIT;
    /// A control changing state: its fill and tint ease to the new state
    /// instead of snapping. Rune has no per-element fill curve, so this is
    /// carried by `Tx::color_motion` on the change that flips the state.
    pub const EASE: Spring = m::SETTLE;
    /// A rail opening or closing: its slot's width changes on this spring
    /// and the main pane's frame follows on the same one, so the diff
    /// widens into the room being freed (or narrows ahead of the rail
    /// arriving) instead of jumping. A width a drag is writing is
    /// `INSTANT` instead — the rail tracks the pointer exactly, never
    /// chases it. Under Reduce Motion the spring snaps like the rest.
    pub const RAIL: Spring = m::REFLOW;
    /// An item gliding sideways when a neighbour arrives, leaves or widens
    /// beside it: a desk tab when a neighbour closes or opens its close
    /// button, a strip fact when a count beside it changes width. It carries
    /// the item's own frame (`El::frame_motion`), so the item changes in
    /// place and takes its new place on this spring, with no snapshot of
    /// the old item left behind to ghost against it.
    pub const GLIDE: Spring = m::REFLOW;
    /// How long a load may run before its placeholder is allowed to appear
    /// (`El::enter_delay` on the placeholder). A load that lands inside the
    /// delay never shows one at all — no `loading` flashing for a frame on a
    /// desk switch, in the strip or in the body — and one that runs longer
    /// earns its placeholder only once it is noticeable. A desk switch's
    /// reload wave lands at ~0.15–0.17 s in the frame capture, so the delay
    /// sits past that: at 0.15 s the placeholder's fade-in begins one frame
    /// before the wave lands and flashes at near-zero opacity.
    pub const LOADING_DELAY: f32 = 0.2;

    /// A branch switch on the files rail, in two beats. First the rows the
    /// new branch lacks slide left out of the old list, still in their
    /// places; then the list swaps, the rows both branches share glide to
    /// their new places and the new branch's own rows slide in from the
    /// right, one after another. Leaving left and arriving from the right
    /// is what makes it read as a switch rather than a refresh. The
    /// numbers are the Cloudflare Artifacts file-tree demo's.
    pub const SWITCH_EXIT_X: f32 = -36.0;
    /// A leaving row holds this long before it goes, so the click lands
    /// first.
    pub const SWITCH_EXIT_DELAY: f32 = 0.105;
    /// Each leaving row after the first starts this much later, up to
    /// `SWITCH_EXIT_CAP` of them; the rest go with the last.
    pub const SWITCH_EXIT_STAGGER: f32 = 0.012;
    pub const SWITCH_EXIT_CAP: usize = 6;
    pub const SWITCH_EXIT_S: f32 = 0.135;
    pub const SWITCH_EXIT: Curve = Curve::tween(SWITCH_EXIT_S, Easing::EASE_IN);
    /// When the list swaps: once the last leaving row is gone.
    pub const SWITCH_SWAP_S: f32 =
        SWITCH_EXIT_DELAY + SWITCH_EXIT_STAGGER * SWITCH_EXIT_CAP as f32 + SWITCH_EXIT_S;
    /// A row both branches share, gliding to its new place.
    pub const SWITCH_MOVE: Curve = Curve::tween(0.27, Easing::cubic(0.54, 0.0, 0.26, 1.0));
    /// An arriving row starts this far right and slides in.
    pub const SWITCH_ENTER_X: f32 = 44.0;
    pub const SWITCH_ENTER_DELAY: f32 = 0.095;
    pub const SWITCH_ENTER_STAGGER: f32 = 0.03;
    pub const SWITCH_ENTER_CAP: usize = 9;
    pub const SWITCH_ENTER_S: f32 = 0.28;
    pub const SWITCH_ENTER: Curve =
        Curve::tween(SWITCH_ENTER_S, Easing::cubic(0.22, 1.0, 0.36, 1.0));
    /// How long after the swap the arrival owns the rows' motion: the last
    /// row's delay plus its slide.
    pub const SWITCH_ARRIVE_S: f32 =
        SWITCH_ENTER_DELAY + SWITCH_ENTER_STAGGER * SWITCH_ENTER_CAP as f32 + SWITCH_ENTER_S;
}

// ------------------------------------------------------------------ sizes

/// The header over the screen, and the top of the sidebar beside it.
pub const TITLEBAR_H: f32 = 50.0;
/// Minimum leading inset for the title bar: room for the traffic lights
/// plus a gap, so nothing drawn there touches them.
pub const TITLEBAR_LEADING: f32 = 88.0;
/// A band under the header: an unfinished merge, a search.
pub const STRIP_H: f32 = 40.0;
/// A button.
pub const BUTTON_H: f32 = 30.0;
/// A button in a card's head or on a panel's row.
pub const BUTTON_MD_H: f32 = 26.0;
/// A small button inside a card or popover.
pub const BUTTON_SM_H: f32 = 22.0;
/// An icon button, and a field beside one.
pub const TAB_H: f32 = 30.0;
/// A segment inside a segmented control.
pub const SEGMENT_H: f32 = 26.0;
/// One diff line, and the band over a hunk.
pub const LINE_H: f32 = 21.0;
pub const BAND_H: f32 = 28.0;
/// The bar of one hunk in a file's card, with its buttons.
pub const HUNK_BAR_H: f32 = 32.0;
/// The band over a conflict, with its answers.
pub const CHOICE_H: f32 = 44.0;
/// A diff's columns: a line number, the sign, and where the code starts.
pub const NUMBER_W: f32 = 42.0;
pub const SIGN_W: f32 = 16.0;
pub const CODE_X: f32 = 2.0 * NUMBER_W + SIGN_W;
/// The button on a hovered line that starts a comment there.
pub const PLUS_X: f32 = 5.0;
pub const PLUS_W: f32 = 17.0;
/// The edges of the lines being commented on: how far from the edge a press
/// still takes it, and the mark drawn in the middle of the numbers.
pub const EDGE_HIT_H: f32 = 8.0;
pub const EDGE_GRIP_W: f32 = 26.0;
pub const EDGE_GRIP_H: f32 = 5.0;
/// Under the last line of a card, and between two cards of a page.
pub const CARD_PB: f32 = 8.0;
pub const CARD_GAP: f32 = 12.0;
/// A page of cards: its left and right insets, and the room over the first.
pub const PAGE_PL: f32 = 18.0;
pub const PAGE_PR: f32 = 14.0;
pub const PAGE_PT: f32 = 2.0;
/// The room a page leaves under its last card for the box floating over it.
pub const PAGE_PB: f32 = 150.0;
pub const PAGE_PB_TALL: f32 = 230.0;
/// A row of a panel's card.
pub const PANEL_ROW_H: f32 = 34.0;
/// The floating box at its widest.
pub const DOCK_W: f32 = 720.0;
/// A card header band.
pub const CARD_HEAD_H: f32 = 40.0;

pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_POPOVER: f32 = 12.0;
/// A card of a side panel, and the floating box.
pub const RADIUS_PANEL: f32 = 14.0;
pub const RADIUS_DOCK: f32 = 16.0;
pub const RADIUS_CONTROL: f32 = 9.0;
pub const RADIUS_SEGMENT: f32 = 8.0;
pub const RADIUS_ROW: f32 = 9.0;
pub const RADIUS_TAG: f32 = 5.0;
pub const RADIUS_KEY: f32 = 4.0;

/// The sidebar of repositories and worktrees, and how far it can be dragged.
pub const SIDEBAR_W: f32 = 292.0;
pub const SIDEBAR_MIN_W: f32 = 220.0;
pub const SIDEBAR_MAX_W: f32 = 440.0;
// What stands in a card that has no text to compare.
/// A body that is one line.
pub const NOTE_H: f32 = 44.0;
/// Around the pictures of a file, between them, and the line under each.
pub const PICTURE_PAD: f32 = 16.0;
pub const PICTURE_GAP: f32 = 16.0;
pub const PICTURE_NAME_H: f32 = 30.0;
/// The tallest a picture and a document's page are drawn, and the least a
/// card keeps for either.
pub const PICTURE_H: f32 = 360.0;
pub const PAGE_H: f32 = 560.0;
pub const PICTURE_MIN_H: f32 = 20.0;
/// The longer side a small vector drawing is grown to.
pub const PICTURE_VECTOR: f32 = 120.0;
/// The row that turns a document's pages.
pub const PAGER_H: f32 = 32.0;
/// The squares behind a picture: two to a tile this wide. Their ink is half
/// clear and halfway to white, so it shows on every theme's card.
pub const CHECKER: f32 = 16.0;
pub const CHECKER_INK: [u8; 4] = [128, 128, 128, 40];

/// The panel of cards on the right of Changes, Review and History.
pub const PANEL_W: f32 = 320.0;
pub const PANEL_MIN_W: f32 = 270.0;
pub const PANEL_MAX_W: f32 = 640.0;
/// A rail's resize grip: its hit width, straddling the rail's border
/// (half over the rail, half over its neighbour), so it costs neither
/// pane any width.
pub const RAIL_GRIP_W: f32 = 6.0;
/// Above the list a window outside any repository opens on. It hangs from
/// here, so the field stays where it is as the list under it changes.
pub const START_PT: f32 = 96.0;

/// The Branches page: a row of its table, the field that searches it, and
/// the facts of one branch at its right.
pub const BRANCH_ROW_H: f32 = 38.0;
pub const BRANCH_SEARCH_W: f32 = 200.0;
pub const BRANCH_WHEN_MIN_W: f32 = 100.0;
/// Under this the table leaves its uncommitted column out.
pub const BRANCH_TIGHT_W: f32 = 500.0;
pub const BRANCH_PANEL_W: f32 = 330.0;
/// The author column of a commit in History.
pub const HISTORY_AUTHOR_W: f32 = 120.0;
/// Under this the list leaves the author to the panel.
pub const HISTORY_TIGHT_W: f32 = 560.0;
/// The Operations detail rail, and how far it can be dragged.
pub const OPERATIONS_RAIL_RIGHT_W: f32 = 360.0;
pub const OPERATIONS_RAIL_RIGHT_MIN_W: f32 = 270.0;
pub const OPERATIONS_RAIL_RIGHT_MAX_W: f32 = 720.0;
/// The Settings screen's section column.
pub const SETTINGS_NAV_W: f32 = 240.0;
/// The Settings screen's content column at its widest: title,
/// description and cards, left-aligned in whatever room is left.
pub const SETTINGS_CONTENT_W: f32 = 720.0;
/// One more level of indent in the Review rail's file tree.
pub const TREE_INDENT: f32 = 12.0;
/// A settings switch's track and thumb: the thumb travels `SWITCH_W` minus
/// thumb and insets between its two ends.
pub const SWITCH_W: f32 = 38.0;
pub const SWITCH_H: f32 = 22.0;
pub const SWITCH_THUMB: f32 = 16.0;
pub const SWITCH_INSET: f32 = 3.0;

// ------------------------------------------------------------------- type

/// Body copy and most of the chrome.
pub fn body() -> TextStyle {
    TextStyle::new(13.0, 400.0)
}
/// Button and tab text.
pub fn ui() -> TextStyle {
    TextStyle::new(13.0, 400.0)
}
/// `ui` in the face it names, for a list of fonts.
pub fn ui_in(family: &str) -> TextStyle {
    ui().family(Family::intern(family))
}
/// `ui` at the weight of a title or a primary button.
pub fn ui_strong() -> TextStyle {
    TextStyle::new(13.0, 600.0)
}
/// The letter on a repository's tile.
pub fn tile() -> TextStyle {
    TextStyle::new(10.5, 700.0)
}
/// A card's own heading in a side panel.
pub fn caption_strong() -> TextStyle {
    TextStyle::new(12.0, 600.0)
}
/// Prose to be read: a commit's message.
pub fn prose() -> TextStyle {
    TextStyle::new(13.0, 400.0).lh(20.0)
}
/// Captions under a value, counts.
pub fn caption() -> TextStyle {
    TextStyle::new(12.0, 400.0)
}
/// The smallest copy: tags, keycap-adjacent hints.
pub fn small() -> TextStyle {
    TextStyle::new(11.5, 400.0)
}
/// An uppercase section label (`UNCOMMITTED`, `DRAFT COMMITS`).
pub fn section() -> TextStyle {
    TextStyle::new(11.0, 600.0).tracking(0.66)
}
/// A screen or popover title.
pub fn title() -> TextStyle {
    TextStyle::new(14.0, 600.0)
}
/// The header's repository and branch.
pub fn place() -> TextStyle {
    TextStyle::new(14.0, 400.0)
}
pub fn place_strong() -> TextStyle {
    TextStyle::new(14.0, 500.0)
}
/// The large title on a detail rail.
pub fn heading() -> TextStyle {
    TextStyle::new(15.0, 600.0)
}
/// Paths, shas and anything git spells: the host's family (see
/// [`use_font`]) at the design size.
pub fn mono() -> TextStyle {
    TextStyle::new(12.5, 400.0).family(face().family)
}
/// `mono` at caption size, for chips and sha columns.
pub fn mono_small() -> TextStyle {
    TextStyle::new(12.0, 400.0).family(face().family)
}
/// A diff's line numbers: the host's family, small enough that five digits
/// fit [`NUMBER_W`] whatever size the code is.
pub fn number() -> TextStyle {
    let face = face();
    TextStyle::new(face.size.min(12.0), 400.0)
        .family(face.family)
        .lh(LINE_H)
}
/// One diff line: the host's family at the host's point size, at the
/// line's own height.
pub fn code() -> TextStyle {
    let face = face();
    TextStyle::new(face.size, 400.0)
        .family(face.family)
        .lh(LINE_H)
}
/// A keycap's glyph.
pub fn key() -> TextStyle {
    TextStyle::new(10.5, 400.0).mono()
}

pub const DIFF_INSET: f32 = PAGE_PL + PAGE_PR;
pub const MD_STEP: f32 = 16.;
pub const MD_GUTTER: f32 = CODE_X;
pub const MD_BAR: f32 = 2.;
pub fn md_fill() -> Color {
    well()
}
pub fn md_style(f: gitten_core::markdown::Furniture) -> TextStyle {
    let mut style = code();
    if let Some(level) = f.heading {
        style.size += match level {
            1 => 11.,
            2 => 8.,
            3 => 5.,
            _ => 2.,
        };
        style.weight = 700.;
    }
    style.lh(LINE_H.max((style.size * 1.55).ceil()))
}
pub fn md_indent(f: gitten_core::markdown::Furniture) -> f32 {
    MD_STEP * (f.depth as usize + usize::from(f.bar.is_some()) + usize::from(f.bullet)) as f32
}
pub fn md_cell(size: f32) -> f32 {
    size * 0.62
}
/// A conversation message's body inset: the text lines up under the author
/// name, past the avatar.
pub const MSG_INSET: f32 = 28.0;
/// One indent step in a message body — a list depth, a bullet's slot, a
/// quote's bar — in points, the prose counterpart of [`MD_STEP`].
pub const MSG_STEP: f32 = 14.0;
/// How tall a blank line in a message body stands: a paragraph's breath,
/// not a whole line of one.
pub const MSG_BLANK_H: f32 = 7.0;
/// The well a fenced block sits in: its corner radius, its padding, and
/// the same padding behind an inline code span (a span's `pad`, on both
/// sides, in points).
pub const MSG_CODE_RADIUS: f32 = 6.0;
pub const MSG_CODE_PAD_X: f32 = 10.0;
pub const MSG_CODE_PAD_Y: f32 = 8.0;
pub const MSG_CODE_SPAN_PAD: f32 = 2.0;
/// A heading inside a message: a chat card is not a document, so the steps
/// are a point or two and the weight does the rest — nothing like
/// [`md_style`]'s diff scale.
pub fn msg_heading(level: u8) -> TextStyle {
    let size = match level {
        1 => 15.0,
        2 => 14.0,
        3 => 13.0,
        _ => 12.5,
    };
    TextStyle::new(size, 600.0)
}
/// The well behind inline code in a message.
pub fn msg_code_bg() -> Color {
    well()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The derivation is the canvas in other words: run on studio it must
    /// land within a few steps of every colour the canvas drew, or a theme
    /// would get proportions the design never had.
    #[test]
    fn deriving_from_studio_lands_on_the_canvas() {
        let p = Palette::derived(&Theme::studio());
        let canvas = [
            ("bg", p.bg, 0x0c0d0e),
            ("titlebar", p.titlebar, 0x111214),
            ("strip", p.strip, 0x0f1012),
            ("strip_ai", p.strip_ai, 0x13121f),
            ("rail", p.rail, 0x121315),
            ("sidebar", p.sidebar, 0x08090a),
            ("card", p.card, 0x111214),
            ("card_head", p.card_head, 0x16171a),
            ("control", p.control, 0x1c1e21),
            ("popover", p.popover, 0x1a1c1f),
            ("toolbar", p.toolbar, 0x1f2125),
            ("well", p.well, 0x0b0c0d),
            ("on", p.on, 0x222428),
            ("row_on", p.row_on, 0x1d1f22),
            ("bubble", p.bubble, 0x2a2d31),
            ("chip", p.chip, 0x1f2125),
            ("line", p.line, 0x222427),
            ("line_card", p.line_card, 0x25272b),
            ("line_control", p.line_control, 0x2e3135),
            ("line_float", p.line_float, 0x34373b),
            ("line_row", p.line_row, 0x1d1f22),
            ("text", p.text, 0xe6e7e8),
            ("text_strong", p.text_strong, 0xf4f5f6),
            ("text_soft", p.text_soft, 0xc9ccd0),
            ("muted", p.muted, 0x9ba0a6),
            ("label", p.label, 0x8d9298),
            ("idle", p.idle, 0xa4a9ae),
            ("faint", p.faint, 0x666b71),
            ("key_text", p.key_text, 0xb9bdc2),
            ("accent", p.accent, 0x5cbfa9),
            ("accent_text", p.accent_text, 0x6fd0ba),
            ("accent_ink", p.accent_ink, 0x08201a),
            ("accent_key", p.accent_key, 0x4aa893),
            ("accent_halo", p.accent_halo, 0x173a33),
            ("accent_line", p.accent_line, 0x2b5a50),
            ("accent_well", p.accent_well, 0x141a19),
            ("ai", p.ai, 0xb8adff),
            ("ai_well", p.ai_well, 0x131222),
            ("ai_line", p.ai_line, 0x2a2740),
            ("info", p.info, 0x9db4f5),
            ("info_well", p.info_well, 0x1d2a3d),
            ("info_band", p.info_band, 0x16192a),
            ("info_band_line", p.info_band_line, 0x2a2f4a),
            ("teammate", p.teammate, 0x8fa8f5),
            ("good", p.good, 0x7fd19b),
            ("good_well", p.good_well, 0x163029),
            ("warn", p.warn, 0xe8b878),
            ("warn_line", p.warn_line, 0x5a4a2f),
            ("bad", p.bad, 0xf0938a),
            ("bad_well", p.bad_well, 0x452e2d),
            ("warn_well", p.warn_well, 0x29231c),
            ("neutral", p.neutral, 0x6b7076),
            ("selected", p.selected, 0x1b2c40),
            ("selected_bar", p.selected_bar, 0x6fa8ff),
            ("selected_text", p.selected_text, 0xcfe0ff),
        ];
        for (name, got, want) in canvas {
            let off = [16, 8, 0]
                .map(|shift| ((got >> shift) & 0xff).abs_diff((want >> shift) & 0xff))
                .into_iter()
                .max()
                .unwrap_or(0);
            assert!(
                off <= 10,
                "{name}: {got:06x} is not the canvas's {want:06x}"
            );
        }
    }

    /// The Font rows are live: `code()` takes the host's family and
    /// point size, `mono()` its family at the design size.
    #[test]
    fn code_reads_the_hosts_font() {
        let font = gitten_core::font::Font {
            family: "Menlo".into(),
            size: 18.0,
            monospaced: true,
            advance: 0.602,
        };
        use_font(&font);
        assert_eq!(code().size, 18.0);
        assert_eq!(code().family, Family::intern("Menlo"));
        assert_eq!(mono().size, 12.5);
        assert_eq!(mono().family, Family::intern("Menlo"));
        assert_eq!(mono_small().family, Family::intern("Menlo"));
        assert_eq!(code().line_height, LINE_H);
    }

    #[test]
    fn a_light_theme_gives_a_light_window() {
        let light = Theme::light();
        let p = Palette::of(&light);
        assert_eq!(p.bg, light.chrome.bg);
        assert!(gitten_core::theme::contrast(p.text, p.rail) >= 4.5);
        assert!(gitten_core::theme::contrast(p.muted, p.card) >= 3.0);
    }
}
