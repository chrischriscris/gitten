//! The design's building blocks. Every screen is made of these and of the
//! tokens in [`crate::tokens`]; a screen that needs a look this file does not
//! have adds it here, once, rather than styling an `el()` in place.
//!
//! Each function returns a plain [`El`], so a screen keeps chaining Rune's
//! own methods onto it — `.on_press(…)`, `.key(…)`, `.grow(1.0)` — and
//! nothing here knows about `State` except the segmented control, whose
//! segments need a press handler.

use std::cell::Cell;
use std::rc::Rc;

use rune::tok::TextStyle;
use rune::{
    Align, Anim, Color, Cursor, Drag, El, Icon, KeyEvent, Phase, Side as Edge, Transition, Tx, col,
    el, icon, row, text,
};
use rune_kit_core::PaneState;
use rune_kit_core::shell::{INSPECTOR, SIDEBAR};

use crate::pill::{Pills, TabPill};
use crate::state::State;
use crate::tokens as t;

// ------------------------------------------------------------------- text

/// Text in a style and a colour: the one way a screen puts words down.
pub fn words(s: impl Into<String>, style: TextStyle, color: Color) -> El {
    text(s.into()).font(style).color(color)
}

/// Body text.
pub fn body(s: impl Into<String>) -> El {
    words(s, t::body(), t::text())
}

/// Chrome text at button size.
pub fn ui(s: impl Into<String>) -> El {
    words(s, t::ui(), t::text())
}

/// Supporting text: a caption, a count, a value's unit.
pub fn muted(s: impl Into<String>) -> El {
    words(s, t::ui(), t::muted())
}

/// A path, a sha, a command.
pub fn mono(s: impl Into<String>) -> El {
    words(s, t::mono(), t::text())
}

/// `mono` in the supporting colour, smaller: a sha column, a line ref.
pub fn mono_muted(s: impl Into<String>) -> El {
    words(s, t::mono_small(), t::muted())
}

/// An uppercase section label: `UNCOMMITTED`, `DRAFT COMMITS`.
pub fn section(s: &str) -> El {
    words(s.to_uppercase(), t::section(), t::label())
}

/// A label on the left and a value pushed to the right, on one line: the
/// header of a rail section (`UNCOMMITTED ··· 6 hunks`).
pub fn section_row(label: &str, right: impl Into<String>) -> El {
    row()
        .w_full()
        .items_center()
        .child(section(label))
        .child(el().grow(1.0))
        .child(words(right, t::section(), t::label()))
}

/// A path split the way the design draws one: the directory muted, the
/// file name in full colour (`gui/src/` `view.rs`). A narrow column cuts
/// the directory first: the name is what tells two rows apart.
///
/// The row itself shrinks (`shrink`, `min_w(0)`): in a card header the path
/// is the part that gives, never the controls beside it. Inside, the
/// directory carries the huge shrink factor, so it truncates away before
/// the name is touched, and from its start (`…/test/resources`): its end
/// is the part that tells folders apart. The name truncates only once the
/// directory is gone and it alone is wider than the room. The whole path
/// is on hover, for the times it was cut.
pub fn path(full: &str) -> El {
    let (dir, name) = path_parts(full);
    row().min_w(0.0).shrink().child(dir).child(name)
}

/// A file's name first, its directory muted after it. The directory gives
/// up width first, and gives it up from the start: it keeps its end
/// (`…/testing/fakes`), the part that tells two folders apart. The name
/// truncates only once the directory is gone. The full path rides on the
/// tooltip.
pub fn name_and_dir(path: &str, current: bool) -> El {
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (Some(dir), name),
        None => (None, path),
    };
    let fg = if current { t::text_strong() } else { t::text() };
    row()
        .grow(1.0)
        .min_w(0.0)
        .gap(5.0)
        .items_center()
        .help(path.to_string())
        .child(
            words(name.to_string(), t::ui(), fg)
                .min_w(0.0)
                .shrink_by(0.01)
                .truncate(),
        )
        .children(dir.map(|dir| {
            words(dir.to_string(), t::caption(), t::muted())
                .grow(1.0)
                .min_w(0.0)
                .shrink_by(1.0)
                .truncate_head()
        }))
}

/// The two halves of [`path`], for a header row that lays its own trailing
/// matter between the directory's and the name's turn to shrink: the
/// caller puts them in one flex row with that matter, and the factors
/// here — the directory's an outsized `shrink_by(60000)` against the
/// name's `truncate` (1), the caller's matter in between — hold the
/// order: directory first, name last, neither touched while the other
/// still has room to give. Each half carries the whole path on hover.
pub fn path_parts(full: &str) -> (El, El) {
    let (dir, name) = gitten_core::path::split_dir_name(full);
    (
        words(dir, t::mono(), t::muted())
            .shrink_by(60000.0)
            .truncate_head()
            .help(full.to_string()),
        words(name, t::mono(), t::text())
            .truncate()
            .help(full.to_string()),
    )
}

/// A strip fact: `origin ↑2`, `branch main`. A muted name, then its value.
pub fn fact(name: &str, value: &str) -> El {
    // In a strip too narrow for everything the facts give way, never the
    // controls after them.
    row()
        .min_w(0.0)
        .shrink_by(1.0)
        .gap(5.0)
        .child(muted(name.to_string()).min_w(0.0).truncate())
        .child(ui(value.to_string()).min_w(0.0).truncate())
}

/// `1 file`, `4 files`, `82,000 commits`, `200 entries`.
pub fn count(n: usize, noun: &str) -> String {
    if n == 1 {
        return format!("1 {noun}");
    }
    // A consonant then `y` takes `ies` (entry, copy); a vowel then `y` (day,
    // key) and everything else take `s`. The nouns here are ours, so that
    // is all English this needs.
    let bytes = noun.as_bytes();
    let plural = match bytes {
        [.., c, b'y'] if !b"aeiou".contains(c) => format!("{}ies", &noun[..noun.len() - 1]),
        _ => format!("{noun}s"),
    };
    format!("{} {plural}", gitten_core::list::thousands(n))
}

// --------------------------------------------------------------- small marks

/// A keycap: `⌘K`, `V`, `⇧⌘P`.
pub fn kbd(keys: &str) -> El {
    el().h(17.0)
        .shrink_by(0.0)
        .px(4.0)
        .items_center()
        .radius(t::RADIUS_KEY)
        .border_sides([1.0, 1.0, 2.0, 1.0], t::line_float())
        .child(words(keys, t::key(), t::key_text()))
}

/// A keycap inside a filled accent button.
pub fn kbd_on_accent(keys: &str) -> El {
    el().h(17.0)
        .shrink_by(0.0)
        .px(4.0)
        .items_center()
        .radius(t::RADIUS_KEY)
        .fill(t::accent_key())
        .border_sides(
            [1.0, 1.0, 2.0, 1.0],
            t::accent_key().mix(t::accent_ink(), 0.25),
        )
        .child(words(keys, t::key(), t::accent_ink()))
}

/// A round count beside a heading: `4`, `running`.
pub fn bubble(s: impl Into<String>, color: Color) -> El {
    el().h(16.0)
        .px(6.0)
        .items_center()
        .radius(8.0)
        .fill(t::bubble())
        .child(words(s, t::small(), color))
}

/// A filled status dot (a desk's colour, a legend swatch).
pub fn dot(color: Color, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).fill(color)
}

/// A ring status dot: running, unfinished, moved.
pub fn ring(color: Color, size: f32) -> El {
    el().size(size, size).radius(size / 2.0).border(2.0, color)
}

/// The colour family a tag, a banner or a dot belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// Moved, renamed, a teammate's: worth knowing, not a problem.
    Info,
    /// New, passing, no conflicts.
    Good,
    /// Needs a decision.
    Warn,
    /// Failing, removed.
    Bad,
    /// An AI wrote it or is doing it.
    Ai,
    /// Unreviewed, plain.
    Plain,
}

impl Tone {
    /// The tone as text and glyph colour.
    pub fn fg(self) -> Color {
        match self {
            Tone::Info => t::info(),
            Tone::Good => t::good(),
            Tone::Warn => t::warn(),
            Tone::Bad => t::bad(),
            Tone::Ai => t::ai(),
            Tone::Plain => t::text(),
        }
    }

    /// The tone as a tag's fill.
    pub fn well(self) -> Color {
        match self {
            Tone::Info => t::info_well(),
            Tone::Good => t::good_well(),
            Tone::Warn => t::warn_line(),
            Tone::Bad => t::bad_well(),
            Tone::Ai => t::ai_line(),
            Tone::Plain => t::bubble(),
        }
    }
}

/// A small word in a tinted box: `moved`, `new`, `unreviewed`.
/// Never shrinks: a header's controls stay whole while a path gives.
pub fn tag(s: impl Into<String>, tone: Tone) -> El {
    el().h(18.0)
        .shrink_by(0.0)
        .px(7.0)
        .items_center()
        .radius(t::RADIUS_TAG)
        .fill(tone.well())
        .child(words(s, t::small(), tone.fg()))
}

/// A code reference on a card: `rows.rs:40`, `view.rs:88→118`.
pub fn chip(s: impl Into<String>, selected: bool) -> El {
    let (fill, fg) = if selected {
        (t::selected(), t::selected_text())
    } else {
        (t::chip(), t::text_soft())
    };
    el().h(18.0)
        .px(6.0)
        .items_center()
        .radius(t::RADIUS_TAG)
        .fill(fill)
        .child(words(s, TextStyle::new(11.0, 400.0).mono(), fg))
}

/// The flexible gap that pushes what follows to the far end of a row.
pub fn spring() -> El {
    el().grow(1.0)
}

/// A disclosure chevron: pointing down while its section is open, turned
/// a quarter turn to point right while it is folded away. The caller
/// keys it, makes it pressable and answers the press by flipping the
/// section's state; the turn follows the state it is built with.
pub fn disclosure(key: impl Into<String>, open: bool) -> El {
    el().key(key.into())
        .size(18.0, 18.0)
        .items_center()
        .justify_center()
        .child(
            icon(&ICON_CHEVRON, 12.0)
                .color(t::muted())
                .icon_rotation(if open {
                    0.0
                } else {
                    -std::f32::consts::FRAC_PI_2
                }),
        )
}

// ----------------------------------------------------------------- buttons

/// How loud a button is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    /// Outlined: most actions.
    Normal,
    /// Filled with the accent: the one action a screen exists for.
    Primary,
    /// No box until hovered: toolbar actions over content.
    Ghost,
}

/// A button: a label, optionally a muted detail (`↑2`) and a keycap.
/// `.build()` gives an `El` to chain `.on_press(…)` onto.
pub struct Button {
    key: String,
    label: String,
    detail: Option<String>,
    keys: Option<String>,
    weight: Weight,
    icon: Option<(&'static Icon, Color)>,
    small: bool,
    medium: bool,
    halo: bool,
    ai: bool,
    unavailable: Option<String>,
}

impl Button {
    pub fn new(key: impl Into<String>, label: impl Into<String>) -> Self {
        Button {
            key: key.into(),
            label: label.into(),
            detail: None,
            keys: None,
            weight: Weight::Normal,
            icon: None,
            small: false,
            medium: false,
            halo: false,
            ai: false,
            unavailable: None,
        }
    }

    /// Drawn but not offered: dimmed, not focusable, no hover, and `why` on
    /// hover. For a control the design has and the app cannot do yet, so it
    /// never takes a click and does nothing.
    pub fn unavailable(mut self, why: impl Into<String>) -> Self {
        self.unavailable = Some(why.into());
        self
    }

    pub fn primary(mut self) -> Self {
        self.weight = Weight::Primary;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.weight = Weight::Ghost;
        self
    }

    /// The 22-point button used inside cards and popovers.
    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }

    /// A glyph before the label.
    pub fn icon(mut self, glyph: &'static Icon, color: Color) -> Self {
        self.icon = Some((glyph, color));
        self
    }

    /// The 26-point button in a card's head and on a panel's row.
    pub fn medium(mut self) -> Self {
        self.medium = true;
        self
    }

    /// A muted value after the label: `Push ↑2`.
    pub fn detail(mut self, s: impl Into<String>) -> Self {
        self.detail = Some(s.into());
        self
    }

    /// The keycap at the end: `⇧⌘P`.
    pub fn keys(mut self, s: impl Into<String>) -> Self {
        self.keys = Some(s.into());
        self
    }

    /// The accent ring a button wears while its popover is open.
    pub fn halo(mut self, on: bool) -> Self {
        self.halo = on;
        self
    }

    /// Label in the AI hue (`Ask ⌘L`).
    pub fn ai(mut self) -> Self {
        self.ai = true;
        self
    }

    pub fn build(self) -> El {
        let (h, style) = if self.small {
            (t::BUTTON_SM_H, t::caption())
        } else if self.medium {
            (t::BUTTON_MD_H, t::caption())
        } else {
            (t::BUTTON_H, t::ui())
        };
        let refused = self.unavailable.is_some();
        let (fill, hover, fg) = match self.weight {
            Weight::Ghost => (Color::TRANSPARENT, t::row_on(), t::idle()),
            _ if refused => (t::card_head(), t::card_head(), t::muted()),
            Weight::Primary => (t::accent(), t::accent_text(), t::accent_ink()),
            Weight::Normal => (t::control(), t::on(), t::text()),
        };
        let fg = if self.ai && !refused { t::ai() } else { fg };
        let style = if self.weight == Weight::Primary {
            TextStyle {
                weight: 600.0,
                ..style
            }
        } else {
            style
        };
        // Never shrinks on its own: a caller that grows a button over a
        // full-width row overrides this with `.grow(..)` after `build()`.
        let mut b = row()
            .key(self.key)
            .shrink_by(0.0)
            .h(h)
            .px(match self.weight {
                _ if self.small => 8.0,
                Weight::Ghost => 9.0,
                _ if self.medium => 10.0,
                _ => 12.0,
            })
            .gap(6.0)
            .items_center()
            .justify_center()
            .radius(t::RADIUS_CONTROL)
            .fill(fill)
            .hover_fill(hover)
            .focusable(true)
            // Keyboard-only, inset like the title-bar tabs: a press
            // leaves no ring behind it.
            .focus_ring(2.0, -2.0, t::accent())
            .children(
                self.icon
                    .map(|(glyph, color)| icon(glyph, 14.0).color(color)),
            )
            // Cut only where the caller gives the button less than it asks for.
            .child(words(self.label, style, fg).min_w(0.0).truncate());
        if self.weight == Weight::Normal || (refused && self.weight == Weight::Primary) {
            let line = if self.halo {
                t::accent()
            } else if refused {
                t::line()
            } else {
                t::line_control()
            };
            b = b.border(1.0, line);
        }
        if self.halo {
            b = b.outline(3.0, 0.0, t::accent_halo());
        }
        if let Some(detail) = self.detail {
            let c = match self.weight {
                Weight::Primary if !refused => t::accent_ink(),
                _ if self.halo => t::accent_text(),
                _ => t::muted(),
            };
            b = b.child(words(detail, style, c));
        }
        if let Some(keys) = self.keys {
            b = b.child(match self.weight {
                Weight::Primary if !refused => kbd_on_accent(&keys),
                _ => kbd(&keys),
            });
        }
        if let Some(why) = self.unavailable {
            b = b.hover_fill(fill).focusable(false).help(why);
            if self.weight == Weight::Ghost {
                b = b.layer_opacity(0.45);
            }
        }
        b
    }
}

/// A square icon button.
pub fn icon_button(key: &str, glyph: &'static Icon, on: bool) -> El {
    let (fill, fg) = if on {
        (t::on(), t::text_strong())
    } else {
        (Color::TRANSPARENT, t::idle())
    };
    el().key(key.to_string())
        .size(t::TAB_H, t::TAB_H)
        .shrink_by(0.0)
        .radius(t::RADIUS_CONTROL)
        .items_center()
        .justify_center()
        .fill(fill)
        .hover_fill(t::on())
        .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
        .press_scale(t::motion::PRESS_SCALE)
        .token_press_motion(t::motion::PRESS, t::motion::RELEASE)
        .focusable(true)
        .focus_ring(2.0, 1.0, t::accent())
        .child(icon(glyph, 16.0).color(fg))
}

/// A small action on a row: an icon, named by its label and its tooltip.
/// Not a tab stop, since the row it sits on answers the same by key.
pub fn row_action(key: impl Into<String>, glyph: &'static Icon, name: &str) -> El {
    el().key(key.into())
        .size(22.0, 22.0)
        .shrink_by(0.0)
        .radius(t::RADIUS_KEY)
        .items_center()
        .justify_center()
        .hover_fill(t::selected())
        .press_scale(t::motion::PRESS_SCALE)
        .token_press_motion(t::motion::PRESS, t::motion::RELEASE)
        .label(name.to_string())
        .help(name.to_string())
        .child(icon(glyph, 13.0).color(t::text_soft()))
}

/// A row's actions, over its right end while the pointer is on it. The row is
/// their `hover_group`, and `fill` what it is filled with then.
pub fn row_actions(fill: Color, actions: impl IntoIterator<Item = El>) -> El {
    row()
        .gap(2.0)
        .items_center()
        .children(actions)
        .pin(None, Some(0.0), Some(0.0), Some(0.0))
        .px(5.0)
        .radius(t::RADIUS_ROW)
        .fill(fill)
        .group_opacity(0.0, 1.0)
}

/// How much of a file is in the next commit, as its checkbox says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    Off,
    /// Some of it.
    Part,
    On,
}

/// A checkbox. The caller answers the press.
pub fn checkbox(key: impl Into<String>, check: Check, name: &str) -> El {
    let mark = |glyph| icon(glyph, 14.0).color(t::accent_ink());
    let b = el()
        .key(key.into())
        .size(16.0, 16.0)
        .shrink_by(0.0)
        .items_center()
        .justify_center()
        .radius(t::RADIUS_TAG)
        .press_scale(t::motion::PRESS_SCALE)
        .token_press_motion(t::motion::PRESS, t::motion::RELEASE)
        .label(name.to_string())
        .help(name.to_string());
    match check {
        Check::Off => b
            .border(1.5, t::faint())
            .hover_border(t::idle())
            .hover_fill(t::on()),
        Check::Part => b.fill(t::accent()).child(mark(&ICON_MINUS)),
        Check::On => b.fill(t::accent()).child(mark(&ICON_TICK)),
    }
}

/// The sidebar's way into the palette ([`crate::palette`]), which hangs from
/// it.
pub fn goto_field() -> El {
    row()
        .key("goto")
        .h(t::TAB_H)
        .px(9.0)
        .gap(9.0)
        .items_center()
        .radius(t::RADIUS_CONTROL)
        .hover_fill(t::row_on())
        .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .child(icon(&ICON_FILTER, 15.0).color(t::idle()))
        .child(words("Go to", t::ui(), t::idle()))
        .child(spring())
        .child(kbd("⌘K"))
        .on_press(|s: &mut State, tx: &mut Tx| crate::palette::toggle(s, tx))
}

/// Draws `pill` in `row`, behind the child keyed `slot`: the selected tab's
/// box as presented, its edges displaced by the flight. The outline is built
/// as it paints, from the four offsets the flight keeps on unseen markers
/// (`pill.rs`), so a flight rebuilds no view.
pub fn tab_pill(mut row: El, pill: &TabPill, slot: String, radius: f32) -> El {
    const MARKS: [&str; 4] = [
        "pill-left",
        "pill-left-slow",
        "pill-right",
        "pill-right-slow",
    ];
    for (key, live) in MARKS.iter().zip(pill.live()) {
        row = row.child(
            el().key(*key)
                .absolute(0.0, 0.0)
                .size(1.0, 1.0)
                .live_offset(live),
        );
    }
    let color = t::on();
    let [a, b, c, d] = MARKS.map(String::from);
    row.child(
        el().key("tab-pill")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .paint_order(-1)
            .shape_between([slot, a, b, c, d], move |rects, shape| {
                let Some([tab, marks @ ..]) = rects else {
                    return shape;
                };
                let (left, right, lag_left, lag_right) =
                    crate::pill::edges(tab[0], tab[0] + tab[2], marks.map(|m| m[0]));
                let rect = [left, tab[1], right - left, tab[3]];
                let path = crate::pill::outline(rect, radius, lag_left, lag_right);
                shape.fill_path(&path, color)
            }),
    )
}

/// One choice of a [`Segmented`] control.
pub struct Segment<'a> {
    text: &'a str,
    ai: bool,
    count: usize,
    refused: Option<&'static str>,
}

impl<'a> Segment<'a> {
    pub fn new(text: &'a str) -> Self {
        Segment {
            text,
            ai: false,
            count: 0,
            refused: None,
        }
    }

    /// Led by the AI's star.
    pub fn ai(mut self) -> Self {
        self.ai = true;
        self
    }

    /// How many things wait behind it. None says nothing.
    pub fn count(mut self, count: usize) -> Self {
        self.count = count;
        self
    }

    /// Faint, and it says why instead of being pressed.
    pub fn unavailable(mut self, why: Option<&'static str>) -> Self {
        self.refused = why;
        self
    }
}

/// A segmented control: the view switch, a filter, a group-by. The one look
/// and the one motion every set of tabs has.
pub struct Segmented<'a> {
    key: &'a str,
    segments: Vec<Segment<'a>>,
    selected: Option<usize>,
    enabled: bool,
    fill: bool,
}

impl<'a> Segmented<'a> {
    pub fn new(key: &'a str, segments: Vec<Segment<'a>>, selected: Option<usize>) -> Self {
        Segmented {
            key,
            segments,
            selected,
            enabled: true,
            fill: false,
        }
    }

    /// Turned off whole when not: dimmed, and a press does nothing.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// As wide as its place, the segments sharing it.
    pub fn fill(mut self) -> Self {
        self.fill = true;
        self
    }

    /// `pick` runs with the segment's index when one is pressed.
    pub fn build(self, pills: &Pills, pick: impl Fn(&mut State, usize, &mut Tx) + 'static) -> El {
        let key = self.key;
        let pick = std::rc::Rc::new(pick);
        let (pill, on) = pills.aim(key, self.segments.len(), self.selected);
        let mut labels = row().key(format!("{key}-labels")).gap(2.0);
        if self.fill {
            labels = labels.grow(1.0);
        }
        if let Some(on) = on {
            labels = tab_pill(labels, &pill, on, t::RADIUS_SEGMENT);
        }
        for (i, item) in self.segments.into_iter().enumerate() {
            let color = if item.refused.is_some() {
                t::faint()
            } else if self.selected == Some(i) {
                t::text_strong()
            } else {
                t::idle()
            };
            let mut segment = row()
                .key(crate::pill::slot_key(key, i))
                .h(t::SEGMENT_H)
                .px(if self.fill { 6.0 } else { 12.0 })
                .gap(4.0)
                .items_center()
                .justify_center()
                .radius(t::RADIUS_SEGMENT)
                .focus_ring(2.0, -2.0, t::accent())
                .children(
                    item.ai
                        .then(|| words("✦", t::caption(), t::ai().alpha(0.5))),
                )
                .child(words(item.text.to_string(), t::ui(), color))
                .children((item.count > 0).then(|| {
                    words(item.count.to_string(), t::ui(), t::muted())
                        .key("count")
                        .ml(2.0)
                }));
            if self.fill {
                segment = segment.grow(1.0);
            }
            segment = match item.refused {
                Some(why) => segment.help(why),
                None => segment.focusable(self.enabled),
            };
            if self.enabled && item.refused.is_none() {
                let pick = pick.clone();
                segment = segment.on_press(move |s: &mut State, tx: &mut Tx| pick(s, i, tx));
            }
            labels = labels.child(segment);
        }
        let mut control = row()
            .key(key.to_string())
            .shrink_by(0.0)
            .px(2.0)
            .py(2.0)
            .radius(10.0)
            .fill(t::well())
            .border(1.0, t::line_card())
            .child(labels);
        if !self.enabled {
            control = control.layer_opacity(0.45);
        }
        control
    }
}

/// [`Segmented`] with nothing said but its choices.
pub fn segmented(
    pills: &Pills,
    key: &str,
    items: &[&str],
    selected: usize,
    pick: impl Fn(&mut State, usize) + 'static,
) -> El {
    let segments = items.iter().map(|text| Segment::new(text)).collect();
    Segmented::new(key, segments, Some(selected)).build(pills, move |s, i, _| pick(s, i))
}

/// A switch: a track and a thumb that springs to its other end. `pick`
/// runs when the switch is pressed; turning it off draws it dimmed and
/// takes no press. The thumb's travel is a frame change in place on the
/// slide spring, so reduced motion lands it at once like every flight.
pub fn switch(key: &str, on: bool, enabled: bool, pick: impl Fn(&mut State) + 'static) -> El {
    let pick: std::rc::Rc<dyn Fn(&mut State)> = std::rc::Rc::new(pick);
    let x = if on {
        t::SWITCH_W - t::SWITCH_INSET - t::SWITCH_THUMB
    } else {
        t::SWITCH_INSET
    };
    let mut track = el()
        .key(key.to_string())
        .size(t::SWITCH_W, t::SWITCH_H)
        .radius(t::SWITCH_H / 2.0)
        .fill(if on { t::accent() } else { t::well() })
        .hover_fill(if on { t::accent() } else { t::control() })
        .token_hover_motion(t::motion::HOVER, t::motion::HOVER_EXIT)
        .press_scale(t::motion::PRESS_SCALE)
        .token_press_motion(t::motion::PRESS, t::motion::RELEASE)
        .focusable(enabled)
        .focus_ring(2.0, -2.0, t::accent())
        .child(
            el().key(format!("{key}-thumb"))
                .absolute(x, t::SWITCH_INSET)
                .size(t::SWITCH_THUMB, t::SWITCH_THUMB)
                .radius(t::SWITCH_THUMB / 2.0)
                .fill(t::text_strong())
                .frame_motion(t::motion::SLIDE),
        );
    if on {
        track = track.border(1.0, t::accent_key());
    } else {
        track = track.border(1.0, t::line_control());
    }
    if enabled {
        track = track.on_press(move |s: &mut State, tx: &mut Tx| {
            tx.color_motion(t::motion::EASE);
            pick(s);
        });
    } else {
        track = track.layer_opacity(0.45);
    }
    track
}

// ------------------------------------------------------------- containers

/// A resizable rail's grip, on its inner edge. Its parent is the slot the
/// rail sits in ([`pane_slot`], or a plain [`rail`] for a rail that only
/// learns to resize): the grip pins to that parent's inner edge and
/// overhangs it by half its width, raised so the overhanging half takes
/// the pointer before the pane beside it. The caller answers the drag
/// (`data` holds the width it started from, `dx` the pointer's travel),
/// names the key and the label, and decides when the grip is mounted at
/// all — while its rail is open, and while a drag holds it.
pub fn rail_grip(
    key: &str,
    label: &str,
    left: bool,
    drag: impl Fn(&mut State, &mut Drag, &mut Tx) + 'static,
) -> El {
    let half = t::RAIL_GRIP_W / 2.0;
    let grip = el()
        .key(key.to_string())
        .label(label.to_string())
        .w(t::RAIL_GRIP_W)
        .cursor(Cursor::ResizeEw)
        .hover_fill(t::rail_grip_hover())
        .raise()
        .on_drag(drag);
    if left {
        grip.pin(None, Some(0.0), Some(-half), Some(0.0))
    } else {
        grip.pin(Some(-half), Some(0.0), None, Some(0.0))
    }
}

/// The slot a resizable rail sits in: always mounted, `shown_w` wide (0
/// while its pane is closed). The slot's own width never animates, so the
/// main pane beside it lays out once, at its final width, and never sits
/// under a moving edge or beside a gap. The motion is the rail's alone:
/// `body` is the rail at its full width, pinned to the slot's *inner*
/// edge and moving on `anim`, so on a toggle it slides out past the
/// window edge or back in, content and border together, like a drawer.
/// The slot paints over its siblings so the sliding rail covers the main
/// pane rather than passing under it. A grip ([`rail_grip`]) is a second
/// child of the returned slot.
pub fn pane_slot(key: &str, shown_w: f32, left: bool, anim: Anim, body: El) -> El {
    // The rail clips to its own bounds, so a row wider than it is cut at
    // its border rather than spilling into the main pane, or past the
    // window edge into view once the rail has slid out.
    let body = body.clip_soft(0.0);
    let body = if left {
        body.pin(None, Some(0.0), Some(0.0), Some(0.0))
    } else {
        body.pin(Some(0.0), Some(0.0), None, Some(0.0))
    };
    el().key(key.to_string())
        .w(shown_w.max(0.0))
        .h_full()
        .paint_order(1)
        .child(body.frame_motion(anim))
}

/// Which side of a screen a rail sits on: the sidebar side, answered by
/// `workspace.toggle-sidebar`, or the inspector side, answered by
/// `workspace.toggle-inspector`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    pub fn left(self) -> bool {
        matches!(self, Side::Left)
    }

    fn command(self) -> &'static str {
        match self {
            Side::Left => "workspace.toggle-sidebar",
            Side::Right => "workspace.toggle-inspector",
        }
    }
}

/// A pane with a default width and the range it can be dragged through,
/// as one call at the Model that owns it.
pub fn side_pane(default_w: f32, min_w: f32, max_w: f32) -> PaneState {
    PaneState::new(default_w).range(min_w, max_w)
}

/// One screen's side panes: an optional pane per side, and which side's
/// grip a drag currently holds. Each screen's Model keeps one of these;
/// the widths and openness in it are the screen's, the rules (clamp,
/// collapse below half the minimum, double-click reset) are Rune's
/// `PaneState`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SidePanes {
    left: Option<PaneState>,
    right: Option<PaneState>,
    grip_held: Option<Side>,
}

/// Where a screen's panes live in `State`, as the drag and toggle handlers
/// need it: one small function per screen.
pub type PanesOf = fn(&mut State) -> &mut SidePanes;

impl SidePanes {
    pub fn new(left: Option<PaneState>, right: Option<PaneState>) -> Self {
        Self {
            left,
            right,
            grip_held: None,
        }
    }

    pub fn pane(&self, side: Side) -> Option<&PaneState> {
        match side {
            Side::Left => self.left.as_ref(),
            Side::Right => self.right.as_ref(),
        }
    }

    fn pane_mut(&mut self, side: Side) -> Option<&mut PaneState> {
        match side {
            Side::Left => self.left.as_mut(),
            Side::Right => self.right.as_mut(),
        }
    }

    /// The width a rail of this side is built at; 0 for a side the screen
    /// has no pane on, which no caller builds a rail for.
    pub fn width(&self, side: Side) -> f32 {
        self.pane(side).map_or(0.0, PaneState::width)
    }

    pub fn is_open(&self, side: Side) -> bool {
        self.pane(side).is_some_and(PaneState::is_open)
    }

    /// The screen's answer to the workspace pane commands, by shared
    /// name. The width a pane was dragged to survives a close. A side
    /// the screen has no pane on answers false, so the chord falls
    /// through instead of swallowing the key.
    pub fn toggle(&mut self, name: &str) -> bool {
        let side = match name {
            "workspace.toggle-sidebar" => Side::Left,
            "workspace.toggle-inspector" => Side::Right,
            _ => return false,
        };
        let Some(pane) = self.pane_mut(side) else {
            return false;
        };
        pane.toggle();
        true
    }
}

/// The ⌘B and ⌥⌘B chords as command names. The key is read as the press
/// types it without ⌥ (`Tx::key_base`), because Option changes the character.
pub fn pane_chord(ev: &KeyEvent, tx: &Tx) -> Option<&'static str> {
    if !ev.mods.cmd || ev.mods.ctrl || ev.mods.shift {
        return None;
    }
    if !(ev.is_command('b') || tx.key_base() == Some('b')) {
        return None;
    }
    Some(if ev.mods.alt {
        Side::Right.command()
    } else {
        Side::Left.command()
    })
}

/// A strip toggle for one side's pane: the sidebar or inspector glyph,
/// lit while the pane shows, answering the side's workspace command.
/// `key`, `help` and `label` are the screen's own names for its rail.
pub fn pane_toggle(
    panes: &SidePanes,
    panes_of: PanesOf,
    side: Side,
    key: &str,
    help: &str,
    label: &str,
) -> El {
    let (glyph, name) = match side {
        Side::Left => (&SIDEBAR, "workspace.toggle-sidebar"),
        Side::Right => (&INSPECTOR, "workspace.toggle-inspector"),
    };
    let button = icon_button(key, glyph, panes.is_open(side))
        .help(help)
        .label(label)
        .on_press(move |s: &mut State, _tx: &mut Tx| {
            panes_of(s).toggle(name);
        });
    match side {
        // ⌘B is the window's own sidebar.
        Side::Left => button,
        Side::Right => button.help_keys(["⌥", "⌘B"]),
    }
}

/// A rail in its slot, with its grip: the slot shows the pane's shown
/// width, and the grip is mounted while the pane is open and while a
/// drag holds it — including the stretch of that drag where the pane
/// has collapsed past half its minimum, so the same gesture can bring
/// it back. Closed and not held, the slot is a clipped nothing and
/// leaves the accessibility tree with it. `rail` is built at
/// [`SidePanes::width`] for this side. A side with no pane has no slot
/// to sit in, and the rail stands as built.
pub fn side_slot(
    panes: &SidePanes,
    panes_of: PanesOf,
    side: Side,
    slot_key: &str,
    grip_key: &str,
    grip_label: &str,
    rail: El,
) -> El {
    let Some(pane) = panes.pane(side) else {
        return rail;
    };
    let held = panes.grip_held == Some(side);
    // The slot's width springs on a toggle and lands at once under a
    // drag: `held` is this rail's grip under the pointer, and the width
    // it writes frame by frame must be the width on screen.
    let anim = if held {
        Anim::INSTANT
    } else {
        t::motion::RAIL.into()
    };
    let mut slot = pane_slot(slot_key, pane.shown_width(), side.left(), anim, rail);
    if pane.is_open() || held {
        slot = slot.child(side_grip(panes_of, side, grip_key, grip_label));
    }
    if !pane.is_open() && !held {
        slot = slot.a11y_hidden();
    }
    slot
}

/// A pane's grip on its rail's inner edge, answering a drag for the
/// screen `panes_of` names. A drag sets the width from where it started:
/// the first phase stores that width in `data`, and the pointer's travel
/// moves it (left rail: with the pointer; right rail: against it). A
/// double-click returns the rail to its default width.
fn side_grip(panes_of: PanesOf, side: Side, key: &str, label: &str) -> El {
    rail_grip(
        key,
        label,
        side.left(),
        move |s: &mut State, e: &mut Drag, _tx: &mut Tx| {
            let panes = panes_of(s);
            panes.grip_held = match e.phase {
                Phase::Up => None,
                _ => Some(side),
            };
            let Some(pane) = panes.pane_mut(side) else {
                return;
            };
            if matches!(e.phase, Phase::Down) {
                if e.clicks >= 2 {
                    pane.reset_width();
                }
                e.data = pane.width();
                return;
            }
            let travel = if side.left() { e.dx } else { -e.dx };
            pane.drag_to(e.data + travel);
        },
    )
}

/// A side rail: fixed width, its own fill and a border on the inner edge.
pub fn rail(key: &str, width: f32, left: bool) -> El {
    let sides = if left {
        [0.0, 1.0, 0.0, 0.0]
    } else {
        [0.0, 0.0, 0.0, 1.0]
    };
    col()
        .key(key.to_string())
        .w(width)
        .h_full()
        .fill(t::rail())
        .border_sides(sides, t::line())
}

/// A card: rounded, bordered, clipping its rows. Put a [`card_head`] first.
pub fn card(key: impl Into<String>) -> El {
    col()
        .key(key.into())
        .w_full()
        .radius(t::RADIUS_CARD)
        .clip_rounded(t::RADIUS_CARD)
        .fill(t::card())
        .border(1.0, t::line_card())
}

/// A card's header band: content laid out left to right.
pub fn card_head() -> El {
    row()
        .w_full()
        .h(t::CARD_HEAD_H)
        .pl(12.0)
        .pr(8.0)
        .gap(10.0)
        .items_center()
        .fill(t::card_head())
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
}

/// A [`card_head`] that stays at the top of the page while its card scrolls
/// under it, where the first card's head rests. The card goes in a
/// [`card_row`], which gives the stuck head its top edge.
pub fn sticky_card_head() -> El {
    card_head().sticky_top(t::PAGE_PT)
}

/// A [`sticky_card_head`] that folds its card wherever it is pressed, but for
/// the buttons it holds. One of those folds the card too, for the keyboard
/// and a screen reader, so the band itself stays out of their way.
pub fn folding_card_head(fold: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    sticky_card_head()
        .cursor(Cursor::Pointer)
        .on_press(fold)
        .role("group")
}

/// The head of one part of a card, which sticks `at` below the page's top,
/// under the card's own. Pressed like a [`folding_card_head`]. Its chevron
/// stands over the diff's numbers, so its words start where the code does.
pub fn folding_part_head(at: f32, fold: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
        .w_full()
        .h(t::HUNK_BAR_H)
        .pl(t::CODE_X - 34.0)
        .pr(8.0)
        .gap(10.0)
        .items_center()
        .fill(t::card_head())
        .border_sides([0.0, 0.0, 1.0, 0.0], t::line())
        .sticky_top(at)
        .cursor(Cursor::Pointer)
        .on_press(fold)
        .role("group")
}

/// A card on a page of them, with the gap to the next one under it. It
/// comes, goes and folds at once.
///
/// The card's own top edge scrolls away while its head is stuck, so the row
/// draws that edge again over the head: the outline round its corners, and
/// the page's colour outside of them. It is the row's and not the head's
/// because a card clips what it holds inside its border, which would leave
/// the sides standing above the corners.
pub fn card_row(card: El) -> El {
    const R: f32 = t::RADIUS_CARD;
    let line = |out: f32, width: f32, color| {
        // As tall as its corners need, short of the bottom ones: a card
        // pushed off the page still ends in its own.
        el().pin(Some(-out), Some(-out), Some(-out), None)
            .h(2.0 * (R + out))
            .corners([R + out, R + out, 0.0, 0.0])
            .border_sides([width, width, 0.0, width], color)
            .stuck_reveal(1.0)
    };
    let edge = el()
        .pin(Some(0.0), Some(0.0), Some(0.0), None)
        .h(t::CARD_HEAD_H)
        .sticky_top(t::PAGE_PT)
        .child(line(R, R, t::bg()))
        .child(line(0.0, 1.0, t::line_card()))
        .inert();
    el().w_full()
        .pb(t::CARD_GAP)
        .transition_motion(t::motion::INSTANT, t::motion::INSTANT)
        .child(card)
        .child(edge)
}

/// A panel of cards on the page itself, on the right of a screen. It scrolls
/// whole, and sits in its slot like any rail.
pub fn panel(key: &str, width: f32, cards: impl IntoIterator<Item = El>) -> El {
    panel_at(key, width, &Default::default(), cards)
}

/// A [`panel`] that keeps how far down it is scrolled in `at`.
pub fn panel_at(
    key: &str,
    width: f32,
    at: &Rc<Cell<f32>>,
    cards: impl IntoIterator<Item = El>,
) -> El {
    let at = at.clone();
    let scroll = col()
        .key(format!("{key}-scroll"))
        .w_full()
        .h_full()
        .scroll(Default::default())
        .on_scroll_offset(move |pos| at.set(pos.offset[1]))
        .child(
            col()
                .w_full()
                .pt(t::PAGE_PT)
                .pr(t::PAGE_PR)
                .pb(14.0)
                .gap(10.0)
                .children(cards),
        );
    col()
        .key(key.to_string())
        .w(width)
        .h_full()
        .fill(t::bg())
        .child(bar(scroll))
}

/// One card of a [`panel`].
pub fn panel_card(key: impl Into<String>) -> El {
    col()
        .key(key.into())
        .w_full()
        .shrink_by(0.0)
        .px(6.0)
        .py(6.0)
        .radius(t::RADIUS_PANEL)
        .fill(t::rail())
        .border(1.0, t::line_card())
}

/// A heading inside a [`panel_card`]: what the rows under it are, how many,
/// and what can be done with all of them.
pub fn panel_head(label: &str, count: impl Into<String>) -> El {
    row()
        .w_full()
        .h(t::PANEL_ROW_H)
        .shrink_by(0.0)
        .pl(10.0)
        .gap(6.0)
        .items_center()
        .child(words(label.to_string(), t::caption_strong(), t::idle()))
        .child(words(count, t::caption(), t::muted()))
}

/// The box floating over the end of a page: what the page is for, done here.
pub fn dock_box(key: &str) -> El {
    col()
        .key(key.to_string())
        .w_full()
        .max_w(t::DOCK_W)
        .radius(t::RADIUS_DOCK)
        .fill(t::popover())
        .border(1.0, t::line_control())
        .shadow(16.0, 44.0, Color::BLACK.alpha(0.5))
}

/// `page`, a finished scroll viewport, with `over` floating above its end,
/// one on the other. Where there is a box among them the page fades out under
/// it. A press beside them is the page's.
pub fn docked(key: &str, page: El, fade: bool, over: Vec<El>) -> El {
    let mut base = col()
        .key(key.to_string())
        .grow(1.0)
        .min_w(0.0)
        .h_full()
        .child(page.grow(1.0).min_h(0.0));
    if fade {
        base = base.child(
            el().key("dock-fade")
                .pin(Some(0.0), None, Some(0.0), Some(0.0))
                .h(120.0)
                .linear_gradient(
                    std::f32::consts::PI,
                    [(0.0, t::bg().alpha(0.0)), (0.55, t::bg()), (1.0, t::bg())],
                )
                .inert(),
        );
    }
    if over.is_empty() {
        return base;
    }
    base.child(
        col()
            .key("dock")
            .pin(Some(24.0), None, Some(24.0), Some(18.0))
            .items_center()
            .gap(10.0)
            .children(over),
    )
}

/// A floating surface: popovers, the selection toolbar, previews. Position
/// it with `.anchored(…)` or `.absolute(…)`.
pub fn floating(key: impl Into<String>) -> El {
    col()
        .key(key.into())
        // Out of its button: a little scale and lift, on a crisp fade.
        .transition(
            Transition::scale(0.96)
                .combined(Transition::offset(0.0, -4.0))
                .combined(Transition::opacity()),
        )
        .transition_motion(t::motion::OPEN, t::motion::CLOSE)
        .radius(t::RADIUS_POPOVER)
        .fill(t::popover())
        .border(1.0, t::line_float())
        .shadow(20.0, 48.0, Color::BLACK.alpha(0.6))
}

/// One choice of a [`menu`].
pub fn menu_row(key: String, label: impl Into<String>, chosen: bool) -> El {
    row()
        .key(key)
        .w_full()
        .h(32.0)
        .px(8.0)
        .gap(8.0)
        .items_center()
        .radius(t::RADIUS_ROW)
        .hover_fill(t::row_on())
        .focusable(true)
        .focus_ring(2.0, -2.0, t::accent())
        .child(ui(label).min_w(0.0).truncate())
        .child(spring())
        .children(chosen.then(|| icon(&ICON_TICK, 14.0).color(t::accent_text())))
}

/// A menu hanging from `anchor`, over what closes it when pressed outside.
pub fn menu(
    anchor: &str,
    side: Edge,
    width: f32,
    rows: impl IntoIterator<Item = El>,
    close: fn(&mut State),
) -> [El; 2] {
    let list = col().w_full().children(rows);
    [
        el().key(format!("{anchor}-backdrop"))
            .w_full()
            .h_full()
            .anchored_backdrop(anchor)
            .on_press(move |s: &mut State, _: &mut Tx| close(s)),
        floating(format!("{anchor}-menu"))
            .anchored_fit(anchor, side, Align::Start, 6.0)
            .w(width)
            .px(6.0)
            .py(6.0)
            .on_escape(move |s: &mut State, _: &mut Tx| close(s))
            .child(bar(list.scroll(Default::default()).max_h(320.0))),
    ]
}

/// Rune's kit, for the parts of it that ask for one. None of its colours are
/// drawn: what is on screen comes from the tokens.
pub fn kit() -> Rc<rune_kit_core::Kit> {
    thread_local!(static KIT: Rc<rune_kit_core::Kit> = Rc::new(rune_kit_core::Kit::neutral(true)));
    KIT.with(Rc::clone)
}

/// A two-column `term  value` grid, as the popovers and detail rails use.
pub fn facts(rows: &[(&str, El)], term_w: f32) -> El {
    let mut c = col().w_full().gap(5.0);
    for (term, value) in rows {
        c = c.child(
            row()
                .w_full()
                .gap(10.0)
                .child(el().w(term_w).child(muted(*term)))
                .child(value.clone().grow(1.0).min_w(0.0)),
        );
    }
    c
}

/// A git command the way the design shows one: mono, in a well, with Copy.
pub fn command(key: &str, cmd: &str) -> El {
    row()
        .key(key.to_string())
        .w_full()
        .gap(8.0)
        .px(9.0)
        .py(7.0)
        .items_center()
        .radius(7.0)
        .fill(t::titlebar())
        .child(words(cmd, t::mono_small(), t::text()).grow(1.0).truncate())
        .child(
            Button::new(format!("{key}-copy"), "Copy")
                .small()
                .build()
                .on_press({
                    let text = cmd.to_string();
                    move |_s: &mut State, tx: &mut Tx| tx.copy(text.clone())
                }),
        )
}

// ------------------------------------------------------------------- icons

/// What an AI writes, or wrote.
pub static ICON_SPARK: Icon = Icon::svg(
    "gitten-spark",
    r#"<svg viewBox="0 0 16 16" fill="currentColor"><path d="M8 2.2c.5 3.5 1.9 5 5.8 5.8-3.9.8-5.3 2.3-5.8 5.8-.5-3.5-1.9-5-5.8-5.8 3.9-.8 5.3-2.3 5.8-5.8z"/></svg>"#,
);

/// A file's checkbox, ticked.
pub static ICON_TICK: Icon = Icon::svg(
    "gitten-tick",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8.4l2.6 2.6L12 5.4"/></svg>"#,
);

/// A diff in one column, and in two.
pub static ICON_UNIFIED: Icon = Icon::svg(
    "gitten-unified",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><rect x="2" y="3" width="12" height="10" rx="2"/><path d="M4.5 6.5h7M4.5 9.5h7"/></svg>"#,
);
pub static ICON_SPLIT: Icon = Icon::svg(
    "gitten-split",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><rect x="2" y="3" width="12" height="10" rx="2"/><path d="M8 3v10"/></svg>"#,
);

/// The branch this one is measured against.
pub static ICON_BRANCH: Icon = Icon::svg(
    "gitten-branch",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="4.5" cy="3.8" r="1.6"/><circle cx="4.5" cy="12.2" r="1.6"/><circle cx="11.5" cy="5.2" r="1.6"/><path d="M4.5 5.4v5.2M11.5 6.8c0 2.4-3 2.4-5.4 3.8"/></svg>"#,
);

/// A pull request.
pub static ICON_REQUEST: Icon = Icon::svg(
    "gitten-request",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="4" cy="3.8" r="1.6"/><circle cx="4" cy="12.2" r="1.6"/><circle cx="12" cy="12.2" r="1.6"/><path d="M4 5.4v5.2M12 10.6V6.5c0-1.5-.8-2.3-2.3-2.3H8M9.6 2.5L7.9 4.2l1.7 1.7"/></svg>"#,
);

/// A remote, for the branch this one is pushed to.
pub static ICON_REMOTE: Icon = Icon::svg(
    "gitten-remote",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M4.6 12.5h6.6a2.8 2.8 0 0 0 .5-5.5 3.9 3.9 0 0 0-7.5.7 2.5 2.5 0 0 0 .4 4.8z"/></svg>"#,
);

/// Comments.
pub static ICON_CHAT: Icon = Icon::svg(
    "gitten-chat",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"><path d="M3 3.5h10c.6 0 1 .4 1 1v6c0 .6-.4 1-1 1H8l-3 2.4v-2.4H3c-.6 0-1-.4-1-1v-6c0-.6.4-1 1-1z"/></svg>"#,
);

/// The operations (history clock) glyph.
pub static ICON_OPERATIONS: Icon = Icon::svg(
    "gitten-operations",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M2.5 8a5.5 5.5 0 1 0 1.6-3.9"/><path d="M2.5 2.5v2.2h2.2M8 5v3.2l2 1.3"/></svg>"#,
);

/// The chevron on a disclosure (down when open, turned right when
/// folded) and on a dropdown's trigger.
pub static ICON_CHEVRON: Icon = Icon::svg(
    "gitten-chevron",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 6L8 10.5L12.5 6"/></svg>"#,
);

/// The moved-block arrows on a diff card.
pub static ICON_MOVED: Icon = Icon::svg(
    "gitten-moved",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5"><path d="M2 5h9l-3-3M14 11H5l3 3"/></svg>"#,
);

/// A scroll viewport with its scroll bar: Rune's `El::scroll` draws none of
/// its own. Call it on the finished viewport (sized, keyed, children added),
/// since the bar's wrapper takes over the viewport's outer sizing. It follows
/// the system "Show scroll bars" setting, so with a trackpad the thumb shows
/// while scrolling and when the pointer reaches the right edge.
pub fn bar(viewport: El) -> El {
    use rune_kit_core::{ScrollBar, ScrollBarStyle};
    // Inside, over the content's right edge: a gutter would land past the
    // viewport, under whatever pane is drawn beside it.
    viewport.scroll_bar_styled(
        ScrollBarStyle::native(t::muted().alpha(0.45), t::muted().alpha(0.75)).inside(),
    )
}

/// The `+` that opens the worktree picker.
pub static ICON_PLUS: Icon = Icon::svg(
    "gitten-plus",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M8 3.2v9.6M3.2 8h9.6"/></svg>"#,
);

/// Brings the remotes up to date: two arrows going round.
pub static ICON_FETCH: Icon = Icon::svg(
    "gitten-fetch",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M13 6.8A5.2 5.2 0 0 0 3.7 5M3 9.2A5.2 5.2 0 0 0 12.3 11"/><path d="M3.5 2.4V5.2H6.3M12.5 13.6V10.8H9.7"/></svg>"#,
);

/// A folder on disk.
pub static ICON_FOLDER: Icon = Icon::svg(
    "gitten-folder",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"><path d="M2 12.2V4.3c0-.5.4-.8.8-.8h3.1l1.5 1.7h5.8c.5 0 .8.4.8.8v6.2c0 .5-.3.8-.8.8H2.8c-.4 0-.8-.3-.8-.8z"/></svg>"#,
);

/// Takes a file back out of the index.
pub static ICON_MINUS: Icon = Icon::svg(
    "gitten-minus",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M3.2 8h9.6"/></svg>"#,
);

/// Throws a change away: an arrow turning back.
pub static ICON_DISCARD: Icon = Icon::svg(
    "gitten-discard",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5.6 3L2.9 5.7L5.6 8.4"/><path d="M3.2 5.7H9.4a3.6 3.6 0 0 1 0 7.2H6"/></svg>"#,
);

/// The small close mark.
pub static ICON_CLOSE: Icon = Icon::svg(
    "gitten-close",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><path d="M4.3 4.3l7.4 7.4M11.7 4.3l-7.4 7.4"/></svg>"#,
);

/// The gear, opening Settings: a cog — an eight-tooth
/// outline round a centre hole.
pub static ICON_GEAR: Icon = Icon::svg(
    "gitten-gear",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linejoin="round"><path d="M6.17 3.24L6.72 1.42L9.28 1.42L9.83 3.24L10.07 3.34L11.75 2.45L13.55 4.25L12.66 5.93L12.76 6.17L14.58 6.72L14.58 9.28L12.76 9.83L12.66 10.07L13.55 11.75L11.75 13.55L10.07 12.66L9.83 12.76L9.28 14.58L6.72 14.58L6.17 12.76L5.93 12.66L4.25 13.55L2.45 11.75L3.34 10.07L3.24 9.83L1.42 9.28L1.42 6.72L3.24 6.17L3.34 5.93L2.45 4.25L4.25 2.45L5.93 3.34Z"/><circle cx="8" cy="8" r="2.1"/></svg>"#,
);

/// Puts a list in order: lines getting shorter.
pub static ICON_SORT: Icon = Icon::svg(
    "gitten-sort",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><path d="M2.5 4.2h11M4.5 8h7M6.5 11.8h3"/></svg>"#,
);

/// The filter mark in the worktree picker's field.
pub static ICON_FILTER: Icon = Icon::svg(
    "gitten-filter",
    r#"<svg viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><circle cx="7" cy="7" r="4"/><path d="M10.2 10.2L13.5 13.5"/></svg>"#,
);

/// Agent marks: the logo of the agent an AI message came from, keyed on the
/// id core's [`Agents`](gitten_core::agent::Agents) resolved. One mark per
/// built-in id, drawn single-colour in the caller's tint — the window's AI
/// hue, never a brand colour. `codex` and `chatgpt` share the OpenAI mark:
/// two commands, one company's knot. An id with no mark here (an agent the
/// config file registered, or an unknown command) draws the generic `✦`
/// the window used before marks existed.
///
/// Provenance, per mark — official path data, reduced to one colour:
/// Claude from `https://claude.com/icon.svg`; OpenAI from Simple Icons
/// (pinned v13, `https://cdn.jsdelivr.net/npm/simple-icons@13/icons/openai.svg`,
/// the current CDN having dropped the slug); opencode from Simple Icons
/// (`https://cdn.simpleicons.org/opencode`), the project's block-O, the
/// same shape as its own favicon; Pi from `https://pi.dev/favicon.svg`;
/// Gemini from Simple Icons (`https://cdn.simpleicons.org/googlegemini`).
pub static ICON_AGENT_CLAUDE: Icon = Icon::svg(
    "icon-agent-claude",
    r#"<svg viewBox="0 0 248 248"><path d="M52.4285 162.873L98.7844 136.879L99.5485 134.602L98.7844 133.334H96.4921L88.7237 132.862L62.2346 132.153L39.3113 131.207L17.0249 130.026L11.4214 128.844L6.2 121.873L6.7094 118.447L11.4214 115.257L18.171 115.847L33.0711 116.911L55.485 118.447L71.6586 119.392L95.728 121.873H99.5485L100.058 120.337L98.7844 119.392L97.7656 118.447L74.5877 102.732L49.4995 86.1905L36.3823 76.62L29.3779 71.7757L25.8121 67.2858L24.2839 57.3608L30.6515 50.2716L39.3113 50.8623L41.4763 51.4531L50.2636 58.1879L68.9842 72.7209L93.4357 90.6804L97.0015 93.6343L98.4374 92.6652L98.6571 91.9801L97.0015 89.2625L83.757 65.2772L69.621 40.8192L63.2534 30.6579L61.5978 24.632C60.9565 22.1032 60.579 20.0111 60.579 17.4246L67.8381 7.49965L71.9133 6.19995L81.7193 7.49965L85.7946 11.0443L91.9074 24.9865L101.714 46.8451L116.996 76.62L121.453 85.4816L123.873 93.6343L124.764 96.1155H126.292V94.6976L127.566 77.9197L129.858 57.3608L132.15 30.8942L132.915 23.4505L136.608 14.4708L143.994 9.62643L149.725 12.344L154.437 19.0788L153.8 23.4505L150.998 41.6463L145.522 70.1215L141.957 89.2625H143.994L146.414 86.7813L156.093 74.0206L172.266 53.698L179.398 45.6635L187.803 36.802L193.152 32.5484H203.34L210.726 43.6549L207.415 55.1159L196.972 68.3492L188.312 79.5739L175.896 96.2095L168.191 109.585L168.882 110.689L170.738 110.53L198.755 104.504L213.91 101.787L231.994 98.7149L240.144 102.496L241.036 106.395L237.852 114.311L218.495 119.037L195.826 123.645L162.07 131.592L161.696 131.893L162.137 132.547L177.36 133.925L183.855 134.279H199.774L229.447 136.524L237.215 141.605L241.8 147.867L241.036 152.711L229.065 158.737L213.019 154.956L175.45 145.977L162.587 142.787H160.805V143.85L171.502 154.366L191.242 172.089L215.82 195.011L217.094 200.682L213.91 205.172L210.599 204.699L188.949 188.394L180.544 181.069L161.696 165.118H160.422V166.772L164.752 173.152L187.803 207.771L188.949 218.405L187.294 221.832L181.308 223.959L174.813 222.777L161.187 203.754L147.305 182.486L136.098 163.345L134.745 164.2L128.075 235.42L125.019 239.082L117.887 241.8L111.902 237.31L108.718 229.984L111.902 215.452L115.722 196.547L118.779 181.541L121.58 162.873L123.291 156.636L123.14 156.219L121.773 156.449L107.699 175.752L86.304 204.699L69.3663 222.777L65.291 224.431L58.2867 220.768L58.9235 214.27L62.8713 208.48L86.304 178.705L100.44 160.155L109.551 149.507L109.462 147.967L108.959 147.924L46.6977 188.512L35.6182 189.93L30.7788 185.44L31.4156 178.115L33.7079 175.752L52.4285 162.873Z" fill="currentColor"/></svg>"#,
);
pub static ICON_AGENT_OPENAI: Icon = Icon::svg(
    "icon-agent-openai",
    r#"<svg viewBox="0 0 24 24"><path d="M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z" fill="currentColor"/></svg>"#,
);
pub static ICON_AGENT_OPENCODE: Icon = Icon::svg(
    "icon-agent-opencode",
    r#"<svg viewBox="0 0 24 24"><path d="M22 24H2V0h20zM17 4.8H7v14.4h10z" fill="currentColor"/></svg>"#,
);
pub static ICON_AGENT_PI: Icon = Icon::svg(
    "icon-agent-pi",
    r#"<svg viewBox="0 0 560 560"><path d="M420 280H280V140H0V0H420V280Z" fill="currentColor"/><path d="M560 560H420V280H560V560Z" fill="currentColor"/><path d="M140 560H0V140H140V280H280V420H140V560Z" fill="currentColor"/></svg>"#,
);
pub static ICON_AGENT_GEMINI: Icon = Icon::svg(
    "icon-agent-gemini",
    r#"<svg viewBox="0 0 24 24"><path d="M11.04 19.32Q12 21.51 12 24q0-2.49.93-4.68.96-2.19 2.58-3.81t3.81-2.55Q21.51 12 24 12q-2.49 0-4.68-.93a12.3 12.3 0 0 1-3.81-2.58 12.3 12.3 0 0 1-2.58-3.81Q12 2.49 12 0q0 2.49-.96 4.68-.93 2.19-2.55 3.81a12.3 12.3 0 0 1-3.81 2.58Q2.49 12 0 12q2.49 0 4.68.96 2.19.93 3.81 2.55t2.55 3.81" fill="currentColor"/></svg>"#,
);

/// An agent's mark at `size` points, in `color`: its logo when the id has
/// one registered here, the generic `✦` otherwise. Built once per identity
/// by the caller, never resolved here — this is a match on a stable id
/// string, not a lookup.
pub fn agent_mark(id: &str, size: f32, color: Color) -> El {
    let glyph = match id {
        "claude" => Some(&ICON_AGENT_CLAUDE),
        "codex" | "chatgpt" | "openai" => Some(&ICON_AGENT_OPENAI),
        "opencode" => Some(&ICON_AGENT_OPENCODE),
        "pi" => Some(&ICON_AGENT_PI),
        "gemini" => Some(&ICON_AGENT_GEMINI),
        _ => None,
    };
    match glyph {
        Some(glyph) => icon(glyph, size).color(color),
        None => words("\u{2726}", TextStyle::new(size, 400.0), color),
    }
}

pub fn document_switch(
    pills: &Pills,
    key: &str,
    rendered: bool,
    enabled: bool,
    pick: impl Fn(&mut State, bool) + 'static,
) -> El {
    let segments = vec![Segment::new("Source"), Segment::new("Rendered")];
    Segmented::new(key, segments, Some(usize::from(rendered)))
        .enabled(enabled)
        .build(pills, move |s, i, _| pick(s, i == 1))
}
