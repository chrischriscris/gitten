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

use rune::Color;
use rune::tok::TextStyle;

fn hex(rgb: u32) -> Color {
    Color::srgb(rgb)
}

// ---------------------------------------------------------------- surfaces

/// The window behind everything; the map's canvas sits on it too.
pub fn bg() -> Color {
    hex(0x0c0d0e)
}
/// The title bar with the desk tabs.
pub fn titlebar() -> Color {
    hex(0x111214)
}
/// The view strip under the title bar (Changes / Review / History).
pub fn strip() -> Color {
    hex(0x0f1012)
}
/// The agent desk's strip, tinted toward the AI hue.
pub fn strip_ai() -> Color {
    hex(0x13121f)
}
/// Side rails (files, draft commits, groups, details).
pub fn rail() -> Color {
    hex(0x121315)
}
/// A card's body (a diff hunk, a review section).
pub fn card() -> Color {
    hex(0x111214)
}
/// A card's header band.
pub fn card_head() -> Color {
    hex(0x16171a)
}
/// A button at rest.
pub fn control() -> Color {
    hex(0x1c1e21)
}
/// A floating surface: popovers, the selection toolbar.
pub fn popover() -> Color {
    hex(0x1a1c1f)
}
/// The selection toolbar over a diff.
pub fn toolbar() -> Color {
    hex(0x1f2125)
}
/// The inset well a segmented control sits in.
pub fn well() -> Color {
    hex(0x0b0c0d)
}
/// A selected tab, segment or row.
pub fn on() -> Color {
    hex(0x222428)
}
/// A hovered or current row in a rail list.
pub fn row_on() -> Color {
    hex(0x1d1f22)
}
/// A neutral count bubble.
pub fn bubble() -> Color {
    hex(0x2a2d31)
}
/// A code chip (`rows.rs:40`) on a rail card.
pub fn chip() -> Color {
    hex(0x1f2125)
}

// ----------------------------------------------------------------- borders

/// Between bands: title bar, strip, rails.
pub fn line() -> Color {
    hex(0x222427)
}
/// Around a card.
pub fn line_card() -> Color {
    hex(0x25272b)
}
/// Around a button or a field.
pub fn line_control() -> Color {
    hex(0x2e3135)
}
/// Around a floating surface, and a keycap's edge.
pub fn line_float() -> Color {
    hex(0x34373b)
}
/// Rows inside a table.
pub fn line_row() -> Color {
    hex(0x1d1f22)
}

// -------------------------------------------------------------------- text

/// Body text.
pub fn text() -> Color {
    hex(0xe6e7e8)
}
/// Text on a selected surface, titles.
pub fn text_strong() -> Color {
    hex(0xf4f5f6)
}
/// Code and secondary body text.
pub fn text_soft() -> Color {
    hex(0xc9ccd0)
}
/// Captions, counts, anything that supports a primary value.
pub fn muted() -> Color {
    hex(0x9ba0a6)
}
/// Section labels (uppercase).
pub fn label() -> Color {
    hex(0x8d9298)
}
/// An unselected tab's text and an icon at rest.
pub fn idle() -> Color {
    hex(0xa4a9ae)
}
/// Line numbers.
pub fn faint() -> Color {
    hex(0x666b71)
}
/// A keycap's glyph.
pub fn key_text() -> Color {
    hex(0xb9bdc2)
}

// ------------------------------------------------------------------- hues

/// The one accent: the primary action, your own desk.
pub fn accent() -> Color {
    hex(0x5cbfa9)
}
/// The accent as text and small glyphs (step numbers, ticks).
pub fn accent_text() -> Color {
    hex(0x6fd0ba)
}
/// Text on a filled accent button.
pub fn accent_ink() -> Color {
    hex(0x08201a)
}
/// A primary button's pressed-in keycap.
pub fn accent_key() -> Color {
    hex(0x4aa893)
}
/// The focus halo around the button a popover hangs from.
pub fn accent_halo() -> Color {
    hex(0x173a33)
}
/// A card's border when it is the accent's (the first draft commit).
pub fn accent_line() -> Color {
    hex(0x2b5a50)
}
/// A card's fill when it is the accent's.
pub fn accent_well() -> Color {
    hex(0x141a19)
}
/// Everything an AI wrote or is doing: agent desks, claims, `✦`.
pub fn ai() -> Color {
    hex(0xb8adff)
}
/// The AI hue as a surface (a claim's aside).
pub fn ai_well() -> Color {
    hex(0x131222)
}
/// The AI hue as a border.
pub fn ai_line() -> Color {
    hex(0x2a2740)
}
/// Information that is neither good nor bad: moved, a teammate's branch.
pub fn info() -> Color {
    hex(0x9db4f5)
}
/// The info hue as a tag's fill.
pub fn info_well() -> Color {
    hex(0x1d2a3d)
}
/// The info hue as a banner's fill and border.
pub fn info_band() -> Color {
    hex(0x16192a)
}
pub fn info_band_line() -> Color {
    hex(0x2a2f4a)
}
/// A teammate's desk or branch.
pub fn teammate() -> Color {
    hex(0x8fa8f5)
}
/// Good: new, passing, no conflicts.
pub fn good() -> Color {
    hex(0x7fd19b)
}
pub fn good_well() -> Color {
    hex(0x163029)
}
/// Needs a decision: unassigned, a stopped rebase.
pub fn warn() -> Color {
    hex(0xe8b878)
}
pub fn warn_line() -> Color {
    hex(0x5a4a2f)
}
/// Bad: failing, removed.
pub fn bad() -> Color {
    hex(0xf0938a)
}
/// The main branch and anything neutral on the map.
pub fn neutral() -> Color {
    hex(0x6b7076)
}
/// A selected diff line: its fill and the bar on its left edge.
pub fn selected() -> Color {
    hex(0x1b2c40)
}
pub fn selected_bar() -> Color {
    hex(0x6fa8ff)
}
pub fn selected_text() -> Color {
    hex(0xcfe0ff)
}

// ------------------------------------------------------------------ sizes

/// Title bar with the desk tabs.
pub const TITLEBAR_H: f32 = 46.0;
/// The view strip.
pub const STRIP_H: f32 = 40.0;
/// A button.
pub const BUTTON_H: f32 = 28.0;
/// A small button inside a card or popover.
pub const BUTTON_SM_H: f32 = 22.0;
/// A desk tab and an icon button.
pub const TAB_H: f32 = 30.0;
/// A segment inside a segmented control.
pub const SEGMENT_H: f32 = 26.0;
/// One diff line.
pub const LINE_H: f32 = 22.0;
/// A card header band.
pub const CARD_HEAD_H: f32 = 40.0;

pub const RADIUS_CARD: f32 = 12.0;
pub const RADIUS_POPOVER: f32 = 12.0;
pub const RADIUS_CONTROL: f32 = 8.0;
pub const RADIUS_SEGMENT: f32 = 7.0;
pub const RADIUS_ROW: f32 = 7.0;
pub const RADIUS_TAG: f32 = 5.0;
pub const RADIUS_KEY: f32 = 4.0;

/// The left rail on Changes (files) and Review (groups).
pub const RAIL_LEFT_W: f32 = 264.0;
/// The right rail on Changes (draft commits).
pub const RAIL_RIGHT_W: f32 = 330.0;

// ------------------------------------------------------------------- type

/// Body copy and most of the chrome.
pub fn body() -> TextStyle {
    TextStyle::new(13.0, 400.0)
}
/// Button and tab text.
pub fn ui() -> TextStyle {
    TextStyle::new(12.5, 400.0)
}
/// `ui` at the weight of a title or a primary button.
pub fn ui_strong() -> TextStyle {
    TextStyle::new(12.5, 600.0)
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
    TextStyle::new(13.5, 600.0)
}
/// The large title on a detail rail.
pub fn heading() -> TextStyle {
    TextStyle::new(15.0, 600.0)
}
/// Paths, shas and anything git spells.
pub fn mono() -> TextStyle {
    TextStyle::new(12.5, 400.0).mono()
}
/// `mono` at caption size, for chips and sha columns.
pub fn mono_small() -> TextStyle {
    TextStyle::new(12.0, 400.0).mono()
}
/// One diff line: mono at the line's own height.
pub fn code() -> TextStyle {
    TextStyle::new(12.5, 400.0).mono().lh(LINE_H)
}
/// A keycap's glyph.
pub fn key() -> TextStyle {
    TextStyle::new(10.5, 400.0).mono()
}
