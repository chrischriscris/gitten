//! The settings registry: every knob, its value, and the one `apply` that
//! changes it live and writes it back to `gitten.toml` as the new default.
//!
//! Ported from the pinned GPUI window's `gui/src/settings.rs`, whose shape
//! is still the argument: the rows are built from the same registries the
//! pickers read — [`Host::themes`](gitten_core::host::Host::themes),
//! [`Differs::names`](gitten_core::differ::Differs::names),
//! [`Wraps::names`](gitten_core::wrap::Wraps::names) — so an extension's
//! theme, algorithm or wrap is a row here the day it is registered, with no
//! edit to this file. A row's identity is its `id` (`"motion"`, `"theme"`),
//! never its label, so rewording a label cannot rewire a knob.
//!
//! What draws the rows is a client's business (the desktop window's
//! Settings screen today). What a row *is* — label, one-line description,
//! kind, current value, and whether this client draws it at all are
//! decided here, once, from the live host and the client's [`Ctx`]. A
//! row a client cannot draw is not built for it: no disabled row with a
//! reason, because the terminal drawing it live and the window not
//! drawing it at all are both honoured by the same registry, and a
//! panel that shows a knob it cannot turn is a lie in either client. Building the rows is a snapshot: a client rebuilds when it opens
//! the panel and after every `apply`, never per frame.
//!
//! # Applying
//!
//! [`Registry::apply`] validates the new value against the row's own kind
//! (a choice must be one of the registered names, a number inside its
//! band), mutates the host so the change lands on the next frame, and
//! persists through [`config::save_setting`] — which rewrites the one key
//! in place, keeping the file's comments and order, the way a hand edit
//! would. A value that does not validate changes nothing and says so. A
//! save that fails still applies (the window is already showing it) and
//! the warning comes back in the `Ok` so the client can surface it.
//!
//! # Extending
//!
//! An extension contributes a row by registering a [`Def`] — the same
//! compiled-in registration every other seam on `Host` uses today (see
//! `docs/extending.md` §12). Registering an `id` that exists replaces its
//! definition, the way registering a differ or a theme does. The `get` and
//! `set` are plain functions over the `Host` fields the extension owns;
//! `save` names where in `gitten.toml` the value lives, so a contributed
//! row persists through the same in-place rewrite as a built-in one.
//!
//! # What is deliberately not a row
//!
//! `font.monospaced` and `font.advance` (they apply on the next launch —
//! `config::relaunch` says so when a hand edit moves them), the syntax
//! colours, and the `[keys]` table. The Shortcuts section is in the
//! section list with no rows: it is the keymap drawn read-only, which a
//! client builds from `core::command`'s help projection rather than from
//! here, because a keybinding is data the file holds, not a knob with a
//! value to step.

use std::path::Path;

use gitten_core::differ::Whitespace;
use gitten_core::host::Host;
use gitten_core::review::Unit;
use gitten_core::view::Motion;

/// One setting's current or proposed value. The kind of a row decides
/// which variant it carries; `apply` refuses a mismatch rather than
/// coercing, so a client bug surfaces as a refusal instead of a wrong knob
/// quietly taking a number.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Bool(bool),
    /// A registered name: a theme's, an algorithm's, `"off"` for motion.
    Choice(String),
    Number(f64),
    Text(String),
}

impl Value {
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_choice(&self) -> Option<&str> {
        match self {
            Value::Choice(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Value::Text(s) => Some(s),
            _ => None,
        }
    }

    /// The value as `gitten.toml` spells it, for
    /// [`crate::config::save_setting`]: `"word"`, `3`, `true`, `0.32`.
    pub fn toml(&self) -> String {
        match self {
            Value::Bool(b) => b.to_string(),
            Value::Choice(s) | Value::Text(s) => format!("{s:?}"),
            Value::Number(n) => format_number(*n),
        }
    }
}

/// A number as the file and a stepper both spell it: whole values bare
/// (`14`), the rest trimmed (`0.32`, `14.5`). Three decimals because the
/// finest band anyone steps in is a hundredth (the sidebar share), and
/// formatting at that precision is what keeps a stepped `0.32 + 0.02`
/// from persisting as `0.34000000000000002`.
pub fn format_number(n: f64) -> String {
    if n == n.trunc() && n.abs() < 1e15 {
        return format!("{}", n as i64);
    }
    let s = format!("{n:.3}");
    let s = s.trim_end_matches('0');
    s.trim_end_matches('.').to_string()
}

/// What a row holds, and therefore what control draws it: a switch, a
/// list of choices, a stepped number, a text field.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Toggle,
    /// Every name a client may pick, in registry order. The current value
    /// is always among them — `build` appends it when a config file named
    /// something this client's registries do not hold (a layout from
    /// another client's list, say), so the row can always show what is
    /// actually in effect.
    Choice(Vec<String>),
    /// A [`Choice`](Kind::Choice) among the families of [`Ctx::fonts`]. Its
    /// own kind so that a client can show each name in its own face.
    Font(Vec<String>),
    Number {
        min: f64,
        max: f64,
        step: f64,
    },
    Text,
}

/// One row of the panel: what it edits, what it is called, what it holds,
/// and one line saying what the knob does. A row a client does not
/// draw (see `Def::show`) is never built, so every row here can be
/// touched in the client that built it.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The stable identity `apply` takes. A label may be reworded; an id
    /// changing is a new setting.
    pub id: String,
    pub label: &'static str,
    pub desc: &'static str,
    pub kind: Kind,
    pub value: Value,
}

/// One group of rows, under a heading.
#[derive(Debug, Clone, PartialEq)]
pub struct Section {
    pub id: &'static str,
    pub title: &'static str,
    pub desc: &'static str,
    pub rows: Vec<Row>,
}

/// What a client's world adds to the registry's own knowledge: the names
/// of the diff presentations this client knows, and whether the
/// client-shaped facts a row's visibility depends on hold here — this
/// client draws more than one presentation, copies on a finished drag,
/// wraps long lines, scrolls by counted rows, sizes its sidebar by
/// share, draws in the host's font. A client with no settings screen
/// never builds a `Ctx`; a second one fills in its own answers rather
/// than forking the registry. The default is the fully capable client,
/// every row built, which is what the registry tests build against; a
/// real client sets the facts it cannot honour to false, and the rows
/// those facts gate are absent from its panel rather than drawn off.
#[derive(Debug, Clone, PartialEq)]
pub struct Ctx {
    /// The presentation names `diff.layout` may hold, in picker order.
    pub layouts: Vec<String>,
    /// Whether this client draws more than one presentation. Where it
    /// draws one, `layout` has no choice to offer and its row is not built.
    pub presentations_live: bool,
    /// Whether a completed drag copies in this client. The terminal's
    /// selection machinery does; a window with the platform's own ⌘C does
    /// not, and its row is not built.
    pub copy_on_select_live: bool,
    /// Whether this client wraps a line too wide for the window. A
    /// client that truncates long lines, as the desktop window does,
    /// has no wrap policy to choose and does not build the row.
    pub wrap_live: bool,
    /// Whether this client's lists scroll by counted rows and margins
    /// (`scroll`, `scrolloff`) and draw the host's scrollbar. A
    /// pixel-scrolled window, whose bar and edge behaviour are the
    /// platform's, does not build those rows.
    pub scrolling_live: bool,
    /// Whether this client sizes its left column by the host's sidebar
    /// share. A window with fixed rails does not build the row.
    pub sidebar_live: bool,
    /// Whether this client draws text in the host's font. A terminal
    /// owns its own type and does not build these rows; the desktop
    /// window reads them live into its code style.
    pub font_live: bool,
    /// The families this client can draw code in, in picker order: the
    /// fixed-width ones installed here. Empty until the client has read
    /// them, when the row offers only the one in use.
    pub fonts: Vec<String>,
}

impl Default for Ctx {
    fn default() -> Self {
        Ctx {
            layouts: vec!["unified".into(), "split".into()],
            presentations_live: true,
            copy_on_select_live: true,
            wrap_live: true,
            scrolling_live: true,
            sidebar_live: true,
            font_live: true,
            fonts: Vec::new(),
        }
    }
}

/// One knob's definition: where it lives in the panel, how its value is
/// read off and written to a [`Host`], and where in `gitten.toml` it is
/// saved. The functions are plain `fn` pointers — a definition is built
/// once at startup and held in a [`Registry`], and a `Host` field is all
/// the state a knob needs.
pub struct Def {
    /// The section this row sits in (see [`Registry::register`]).
    pub section: &'static str,
    /// Section heading and one line, used when this definition is the
    /// first to name its section.
    pub section_title: &'static str,
    pub section_desc: &'static str,
    /// The stable identity, spelled as the file spells the knob where one
    /// exists (`"motion"`, `"scrolloff"`).
    pub id: &'static str,
    pub label: &'static str,
    pub desc: &'static str,
    /// The row's kind, from the live host and the client's [`Ctx`] — the
    /// choice list is a registry's names, read today, not a copy.
    pub kind: fn(&Host, &Ctx) -> Kind,
    pub get: fn(&Host) -> Value,
    pub set: fn(&mut Host, &Value) -> Result<(), String>,
    /// Where the value is saved: `(section, key)` in `gitten.toml`.
    pub save: (&'static str, &'static str),
    /// Whether a client draws this row at all, from its [`Ctx`]: `None`
    /// means every client that builds rows draws it, `Some(f)` only a
    /// client whose answer is true. A row not drawn is not built (see
    /// [`Registry::build`]), never drawn disabled with a reason.
    pub show: Option<fn(&Ctx) -> bool>,
}

impl Def {
    /// The row's kind and value as they stand. The value in use is always
    /// among a choice's options, whatever the registries hold.
    fn read(&self, host: &Host, ctx: &Ctx) -> (Kind, Value) {
        let mut kind = (self.kind)(host, ctx);
        let value = (self.get)(host);
        if let (Kind::Choice(options) | Kind::Font(options), Value::Choice(current)) =
            (&mut kind, &value)
        {
            if !options.iter().any(|o| o == current) {
                options.push(current.clone());
            }
        }
        (kind, value)
    }
}

struct SectionDef {
    id: &'static str,
    title: &'static str,
    desc: &'static str,
}

/// Every knob the settings surface holds, by section.
pub struct Registry {
    sections: Vec<SectionDef>,
    defs: Vec<Def>,
}

impl Default for Registry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Registry {
    /// The shipped registry: the GPUI panel's fifteen knobs plus Motion,
    /// grouped as General / Appearance / Diff / Review / Scrolling, with Shortcuts
    /// named last and holding no rows (see the module doc).
    pub fn builtin() -> Self {
        let mut r = Registry {
            sections: Vec::new(),
            defs: Vec::new(),
        };
        r.section("shortcuts", "Shortcuts", "Keys and the commands they run");

        r.defs.push(Def {
            section: "general",
            section_title: "General",
            section_desc: "How the window behaves",
            id: "motion",
            label: "Motion",
            desc: "Travel to a new place, or land at once",
            kind: |_, _| Kind::Choice(Motion::ALL.iter().map(|m| m.name().into()).collect()),
            get: |h| Value::Choice(h.motion.name().into()),
            set: |h, v| match v.as_choice().and_then(Motion::from_name) {
                Some(m) => {
                    h.motion = m;
                    Ok(())
                }
                None => Err("motion must be system, full or off".into()),
            },
            save: ("view", "motion"),
            show: None,
        });
        r.defs.push(Def {
            section: "general",
            section_title: "General",
            section_desc: "How the window behaves",
            id: "copy_on_select",
            label: "Copy on select",
            desc: "A finished drag puts the selection on the clipboard",
            kind: |_, _| Kind::Toggle,
            get: |h| Value::Bool(h.mouse.copy_on_select),
            set: |h, v| {
                h.mouse.copy_on_select = v
                    .as_bool()
                    .ok_or_else(|| "copy_on_select must be true or false".to_string())?;
                Ok(())
            },
            save: ("mouse", "copy_on_select"),
            show: Some(|ctx| ctx.copy_on_select_live),
        });
        r.defs.push(Def {
            section: "general",
            section_title: "General",
            section_desc: "How the window behaves",
            id: "worktrees_dir",
            label: "Worktree directory",
            desc: "Where new worktrees are created",
            kind: |_, _| Kind::Text,
            get: |h| Value::Text(h.worktrees_dir.clone()),
            set: |h, v| {
                let dir = v.as_text().unwrap_or_default().trim();
                match dir.is_empty() {
                    true => Err("worktree directory must not be empty".into()),
                    false => {
                        h.worktrees_dir = dir.into();
                        Ok(())
                    }
                }
            },
            save: ("worktrees", "dir"),
            show: None,
        });

        r.defs.push(Def {
            section: "appearance",
            section_title: "Appearance",
            section_desc: "Theme and type",
            id: "theme",
            label: "Theme",
            desc: "The palette the window reads",
            kind: |h, _| Kind::Choice(h.themes.names().into_iter().map(Into::into).collect()),
            get: |h| Value::Choice(h.theme.name.clone()),
            set: |h, v| {
                let name = v.as_choice().unwrap_or_default();
                match h.select_theme(name) {
                    true => Ok(()),
                    false => Err(format!("no such theme {name:?}")),
                }
            },
            save: ("theme", "name"),
            show: None,
        });
        r.defs.push(Def {
            section: "appearance",
            section_title: "Appearance",
            section_desc: "Theme and type",
            id: "font_family",
            label: "Font",
            desc: "Family for code",
            kind: |_, ctx| Kind::Font(ctx.fonts.clone()),
            get: |h| Value::Choice(h.font.family.clone()),
            set: |h, v| {
                let family = v.as_choice().unwrap_or_default().trim();
                match family.is_empty() {
                    true => Err("font family must not be empty".into()),
                    false => {
                        h.font.family = family.into();
                        Ok(())
                    }
                }
            },
            save: ("font", "family"),
            show: Some(|ctx| ctx.font_live),
        });
        r.defs.push(Def {
            section: "appearance",
            section_title: "Appearance",
            section_desc: "Theme and type",
            id: "font_size",
            label: "Font size",
            desc: "Point size for code",
            kind: |_, _| Kind::Number {
                min: 4.0,
                max: 96.0,
                step: 1.0,
            },
            get: |h| Value::Number(h.font.size.into()),
            set: |h, v| {
                h.font.size = v.as_number().unwrap_or(h.font.size.into()) as f32;
                Ok(())
            },
            save: ("font", "size"),
            show: Some(|ctx| ctx.font_live),
        });

        r.defs.push(Def {
            section: "diff",
            section_title: "Diff",
            section_desc: "How a change is read and drawn",
            id: "layout",
            label: "Layout",
            desc: "Unified, or side by side",
            kind: |_, ctx| Kind::Choice(ctx.layouts.clone()),
            get: |h| Value::Choice(h.layout.clone()),
            set: |h, v| {
                let layout = v.as_choice().unwrap_or_default().trim();
                match layout.is_empty() {
                    true => Err("layout must not be empty".into()),
                    false => {
                        h.layout = layout.into();
                        Ok(())
                    }
                }
            },
            save: ("diff", "layout"),
            show: Some(|ctx| ctx.presentations_live),
        });
        r.defs.push(Def {
            section: "diff",
            section_title: "Diff",
            section_desc: "How a change is read and drawn",
            id: "wrap",
            label: "Wrap",
            desc: "Where a line too wide for the window breaks",
            kind: |h, _| Kind::Choice(h.wrap.names().into_iter().map(Into::into).collect()),
            get: |h| Value::Choice(h.wrap.selected().into()),
            set: |h, v| {
                let name = v.as_choice().unwrap_or_default();
                match h.wrap.select(name) {
                    true => Ok(()),
                    false => Err(format!("no such wrap {name:?}")),
                }
            },
            save: ("diff", "wrap"),
            show: Some(|ctx| ctx.wrap_live),
        });
        r.defs.push(Def {
            section: "diff",
            section_title: "Diff",
            section_desc: "How a change is read and drawn",
            id: "algorithm",
            label: "Algorithm",
            desc: "Which lines correspond",
            kind: |h, _| Kind::Choice(h.differ.names().into_iter().map(Into::into).collect()),
            get: |h| Value::Choice(h.differ.selected().into()),
            set: |h, v| {
                let name = v.as_choice().unwrap_or_default();
                match h.differ.select(name) {
                    true => Ok(()),
                    false => Err(format!("no such algorithm {name:?}")),
                }
            },
            save: ("diff", "algorithm"),
            show: None,
        });
        r.defs.push(Def {
            section: "diff",
            section_title: "Diff",
            section_desc: "How a change is read and drawn",
            id: "whitespace",
            label: "Whitespace",
            desc: "How much of it has to match",
            kind: |_, _| Kind::Choice(Whitespace::ALL.iter().map(|w| w.name().into()).collect()),
            get: |h| Value::Choice(h.differ.whitespace.name().into()),
            set: |h, v| match v.as_choice().and_then(Whitespace::from_name) {
                Some(w) => {
                    h.differ.whitespace = w;
                    Ok(())
                }
                None => Err("whitespace must be one of exact, trailing, change, all".into()),
            },
            save: ("diff", "whitespace"),
            show: None,
        });
        r.defs.push(Def {
            section: "diff",
            section_title: "Diff",
            section_desc: "How a change is read and drawn",
            id: "context",
            label: "Context",
            desc: "Unchanged lines around each hunk",
            kind: |_, _| Kind::Number {
                min: 0.0,
                max: 100.0,
                step: 1.0,
            },
            get: |h| Value::Number(h.differ.context as f64),
            set: |h, v| {
                h.differ.context = v.as_number().unwrap_or(h.differ.context as f64) as usize;
                Ok(())
            },
            save: ("diff", "context"),
            show: None,
        });
        r.defs.push(Def {
            section: "diff",
            section_title: "Diff",
            section_desc: "How a change is read and drawn",
            id: "moves",
            label: "Moved blocks",
            desc: "Shortest block reported as moved; 0 is off",
            kind: |_, _| Kind::Number {
                min: 0.0,
                max: 1000.0,
                step: 1.0,
            },
            get: |h| Value::Number(h.differ.min_moved as f64),
            set: |h, v| {
                h.differ.min_moved = v.as_number().unwrap_or(h.differ.min_moved as f64) as usize;
                Ok(())
            },
            save: ("diff", "moves"),
            show: None,
        });
        r.defs.push(Def {
            section: "diff",
            section_title: "Diff",
            section_desc: "How a change is read and drawn",
            id: "indent_heuristic",
            label: "Indent heuristic",
            desc: "Slide hunk edges by indentation, as git does",
            kind: |_, _| Kind::Toggle,
            get: |h| Value::Bool(h.differ.indent_heuristic),
            set: |h, v| {
                h.differ.indent_heuristic = v
                    .as_bool()
                    .ok_or_else(|| "indent_heuristic must be true or false".to_string())?;
                Ok(())
            },
            save: ("diff", "indent_heuristic"),
            show: None,
        });

        r.defs.push(Def {
            section: "review",
            section_title: "Review",
            section_desc: "How a branch is reviewed",
            id: "review_mark",
            label: "Mark by",
            desc: "What one mark as reviewed covers",
            kind: |_, _| Kind::Choice(Unit::ALL.iter().map(|u| u.name().into()).collect()),
            get: |h| Value::Choice(h.review_mark.name().into()),
            set: |h, v| match v.as_choice().and_then(Unit::from_name) {
                Some(unit) => {
                    h.review_mark = unit;
                    Ok(())
                }
                None => Err("mark must be hunk or file".into()),
            },
            save: ("review", "mark"),
            show: None,
        });

        r.defs.push(Def {
            section: "scrolling",
            section_title: "Scrolling",
            section_desc: "How far a scroll goes, and its margins",
            id: "scroll",
            label: "Scroll",
            desc: "Rows per notch of the wheel",
            kind: |_, _| Kind::Number {
                min: 1.0,
                max: 100.0,
                step: 1.0,
            },
            get: |h| Value::Number(h.view.rows as f64),
            set: |h, v| {
                h.view.rows = v.as_number().unwrap_or(h.view.rows as f64) as usize;
                Ok(())
            },
            save: ("view", "scroll"),
            show: Some(|ctx| ctx.scrolling_live),
        });
        r.defs.push(Def {
            section: "scrolling",
            section_title: "Scrolling",
            section_desc: "How far a scroll goes, and its margins",
            id: "scrolloff",
            label: "Scrolloff",
            desc: "Lead the cursor keeps at the edge; 0 reaches it",
            kind: |_, _| Kind::Number {
                min: 0.0,
                max: 50.0,
                step: 1.0,
            },
            get: |h| Value::Number(h.view.scrolloff as f64),
            set: |h, v| {
                h.view.scrolloff = v.as_number().unwrap_or(h.view.scrolloff as f64) as usize;
                Ok(())
            },
            save: ("view", "scrolloff"),
            show: Some(|ctx| ctx.scrolling_live),
        });
        r.defs.push(Def {
            section: "scrolling",
            section_title: "Scrolling",
            section_desc: "How far a scroll goes, and its margins",
            id: "scrollbar",
            label: "Scrollbar",
            desc: "Drawn beside a list too long to fit",
            kind: |_, _| Kind::Toggle,
            get: |h| Value::Bool(h.view.scrollbar),
            set: |h, v| {
                h.view.scrollbar = v
                    .as_bool()
                    .ok_or_else(|| "scrollbar must be true or false".to_string())?;
                Ok(())
            },
            save: ("view", "scrollbar"),
            show: Some(|ctx| ctx.scrolling_live),
        });
        r.defs.push(Def {
            section: "scrolling",
            section_title: "Scrolling",
            section_desc: "How far a scroll goes, and its margins",
            id: "sidebar",
            label: "Sidebar width",
            desc: "The left column's share of the window",
            kind: |_, _| Kind::Number {
                min: 0.2,
                max: 0.5,
                step: 0.02,
            },
            get: |h| Value::Number(h.sidebar_share.into()),
            set: |h, v| {
                h.sidebar_share = v.as_number().unwrap_or(h.sidebar_share.into()) as f32;
                Ok(())
            },
            save: ("view", "sidebar"),
            show: Some(|ctx| ctx.sidebar_live),
        });

        // The sections arrive with their first definition, then take the
        // shipped order — Shortcuts, named first above so an extension
        // cannot claim the name, sorts last.
        let named: Vec<(&'static str, &'static str, &'static str)> = r
            .defs
            .iter()
            .map(|d| (d.section, d.section_title, d.section_desc))
            .collect();
        for (id, title, desc) in named {
            r.section(id, title, desc);
        }
        r.reorder_sections();
        r
    }

    /// Names a section with no rows of its own — Shortcuts, which a client
    /// fills from the keymap. Its other sections arrive with their first
    /// definition.
    fn section(&mut self, id: &'static str, title: &'static str, desc: &'static str) {
        if !self.sections.iter().any(|s| s.id == id) {
            self.sections.push(SectionDef { id, title, desc });
        }
    }

    /// The shipped order, whatever order the definitions above were
    /// written in: the panel's sections are a place, and a definition
    /// appended by an extension goes after the built-ins it follows, not
    /// where its section happened to be declared first.
    fn reorder_sections(&mut self) {
        let order = [
            "general",
            "appearance",
            "diff",
            "review",
            "scrolling",
            "shortcuts",
        ];
        self.sections
            .sort_by_key(|s| order.iter().position(|o| *o == s.id).unwrap_or(order.len()));
    }

    /// Adds a knob, replacing any definition under the same `id` — the
    /// registry rule every other seam here keeps. A definition naming a
    /// section the registry has not seen opens that section after the
    /// built-ins, under the heading it carried.
    pub fn register(&mut self, def: Def) {
        self.section(def.section, def.section_title, def.section_desc);
        match self.defs.iter_mut().find(|d| d.id == def.id) {
            Some(slot) => *slot = def,
            None => self.defs.push(def),
        }
    }

    /// Every section with its rows spelled from the live host: the value
    /// each knob holds now, and the choices its registry holds now. A
    /// snapshot — rebuild it when the host or the registries change, not
    /// per frame. Rows the client's [`Ctx`] does not draw (see
    /// [`Def::show`]) are absent, and a section those rows emptied is
    /// absent too; Shortcuts, which never held rows, stays.
    pub fn build(&self, host: &Host, ctx: &Ctx) -> Vec<Section> {
        self.sections
            .iter()
            .filter_map(|s| {
                let defs: Vec<&Def> = self
                    .defs
                    .iter()
                    .filter(|d| d.section == s.id && d.show.map(|f| f(ctx)).unwrap_or(true))
                    .collect();
                if defs.is_empty() && self.defs.iter().any(|d| d.section == s.id) {
                    return None;
                }
                let mut rows: Vec<Row> = defs
                    .into_iter()
                    .map(|def| {
                        let (kind, value) = def.read(host, ctx);
                        Row {
                            id: def.id.into(),
                            label: def.label,
                            desc: def.desc,
                            kind,
                            value,
                        }
                    })
                    .collect();
                // A section a client draws densely reads better with its
                // rows in definition order, which registration order
                // already is; `rows` needs no sort.
                rows.dedup_by(|a, b| a.id == b.id);
                Some(Section {
                    id: s.id,
                    title: s.title,
                    desc: s.desc,
                    rows,
                })
            })
            .collect()
    }

    /// The definition an `id` names, when the registry holds one.
    pub fn def(&self, id: &str) -> Option<&Def> {
        self.defs.iter().find(|d| d.id == id)
    }

    /// Changes one knob: validates against its row's kind, writes the
    /// host (live on the next frame), and saves the new default to
    /// `path` in place.
    ///
    /// `Err` is a refusal — nothing was changed and nothing was written.
    /// `Ok(Some(warning))` applied live but could not be saved; the
    /// client surfaces the warning rather than discovering on the next
    /// launch that the change did not persist.
    pub fn apply(
        &self,
        host: &mut Host,
        path: &Path,
        ctx: &Ctx,
        id: &str,
        value: &Value,
    ) -> Result<Option<String>, String> {
        let Some(def) = self.def(id) else {
            return Err(format!("no such setting {id:?}"));
        };
        validate(id, &def.read(host, ctx).0, value)?;
        (def.set)(host, value)?;
        Ok(crate::config::save_setting(
            path,
            def.save.0,
            def.save.1,
            &value.toml(),
        ))
    }
}

/// Whether `value` is one its row's kind can hold. Shared by `apply` and
/// worth naming once: a choice outside its registry and a number outside
/// its band are the two refusals a settings surface must never take
/// silently, because both spell a client bug as a knob that did nothing.
fn validate(id: &str, kind: &Kind, value: &Value) -> Result<(), String> {
    match (kind, value) {
        (Kind::Toggle, Value::Bool(_)) | (Kind::Text, Value::Text(_)) => Ok(()),
        (Kind::Choice(options) | Kind::Font(options), Value::Choice(choice)) => {
            match options.iter().any(|o| o == choice) {
                true => Ok(()),
                false => Err(format!("{id} must be one of {}", options.join(", "))),
            }
        }
        (Kind::Number { min, max, .. }, Value::Number(n)) => match (*min..=*max).contains(n) {
            true => Ok(()),
            false => Err(format!(
                "{id} must be between {} and {}",
                format_number(*min),
                format_number(*max)
            )),
        },
        _ => Err(format!("{id} was given a value of the wrong kind")),
    }
}

/// The next value a row steps to: a toggle flips, a choice cycles
/// (wrapping, the way every picker here cycles), a number moves one
/// `step` and stops at its band. What the keyboard's left/right and
/// enter/space do, and what a stepper button does one notch of — one
/// definition, so the two doors cannot disagree about what `+` means.
pub fn stepped(row: &Row, dir: i32) -> Value {
    match (&row.kind, &row.value) {
        (Kind::Toggle, Value::Bool(on)) => Value::Bool(if dir < 0 { *on } else { !*on }),
        (Kind::Choice(options) | Kind::Font(options), Value::Choice(current)) => {
            let at = options.iter().position(|o| o == current);
            let next = match at {
                Some(i) if !options.is_empty() => (i as i32 + if dir < 0 { -1 } else { 1 })
                    .rem_euclid(options.len() as i32)
                    as usize,
                _ => {
                    if dir < 0 {
                        options.len().saturating_sub(1)
                    } else {
                        0
                    }
                }
            };
            Value::Choice(options.get(next).cloned().unwrap_or_default())
        }
        (Kind::Number { min, max, step }, Value::Number(n)) => {
            let next = (n + step * f64::from(if dir < 0 { -1 } else { 1 })).clamp(*min, *max);
            // Three decimals, the same grid `format_number` rounds to, so
            // stepping never accumulates float dust.
            Value::Number((next * 1000.0).round() / 1000.0)
        }
        (_, value) => value.clone(),
    }
}

/// How many rows a set of sections holds, every one of them — the count a
/// flat keyboard selection clamps against.
pub fn len(sections: &[Section]) -> usize {
    sections.iter().map(|s| s.rows.len()).sum()
}

/// The row a flat index names, as `(section, row)`. `None` past the end:
/// a stale selection is an unmoved one, never a neighbouring knob.
pub fn at(sections: &[Section], mut index: usize) -> Option<(usize, usize)> {
    for (s, section) in sections.iter().enumerate() {
        if index < section.rows.len() {
            return Some((s, index));
        }
        index -= section.rows.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::view::Motion;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gitten-settings-test-{}-{name}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gitten.toml");
        let _ = std::fs::remove_file(&path);
        path
    }

    fn row<'a>(sections: &'a [Section], id: &str) -> &'a Row {
        sections
            .iter()
            .flat_map(|s| &s.rows)
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("no row {id}"))
    }

    #[test]
    fn the_panel_holds_every_knob_it_promises() {
        let reg = Registry::builtin();
        let sections = reg.build(&Host::new(), &Ctx::default());
        let ids: Vec<&str> = sections
            .iter()
            .flat_map(|s| s.rows.iter().map(|r| r.id.as_str()))
            .collect();
        for want in [
            "motion",
            "copy_on_select",
            "worktrees_dir",
            "theme",
            "font_family",
            "font_size",
            "layout",
            "wrap",
            "algorithm",
            "whitespace",
            "context",
            "moves",
            "indent_heuristic",
            "review_mark",
            "scroll",
            "scrolloff",
            "scrollbar",
            "sidebar",
        ] {
            assert!(ids.contains(&want), "{want} has no row");
        }
        let titles: Vec<&str> = sections.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            [
                "General",
                "Appearance",
                "Diff",
                "Review",
                "Scrolling",
                "Shortcuts"
            ]
        );
        assert_eq!(len(&sections), 18);
        assert_eq!(
            at(&sections, 0).map(|(s, r)| sections[s].rows[r].id.as_str()),
            Some("motion")
        );
        assert_eq!(
            at(&sections, 17).map(|(s, r)| sections[s].rows[r].id.as_str()),
            Some("sidebar")
        );
        assert_eq!(at(&sections, 18), None);
    }

    #[test]
    fn every_row_teaches_its_knob_and_reads_the_live_host() {
        let mut host = Host::new();
        host.motion = Motion::Off;
        host.differ.context = 7;
        host.wrap.select("char");
        let sections = Registry::builtin().build(&host, &Ctx::default());
        for section in &sections {
            for r in &section.rows {
                assert!(!r.label.is_empty(), "{} has no label", r.id);
                assert!(!r.desc.is_empty(), "{} has no teaching", r.id);
            }
        }
        assert_eq!(row(&sections, "motion").value, Value::Choice("off".into()));
        assert_eq!(row(&sections, "context").value, Value::Number(7.0));
        assert_eq!(row(&sections, "wrap").value, Value::Choice("char".into()));
        // Choices come from the registries: a registered differ is an
        // option here the day it exists.
        assert!(matches!(
            row(&sections, "algorithm").kind,
            Kind::Choice(ref options) if options.iter().any(|o| o == "histogram")
        ));
        assert!(matches!(
            row(&sections, "theme").kind,
            Kind::Choice(ref options) if options.len() > 10
        ));
    }

    #[test]
    fn the_font_row_offers_what_is_installed_and_what_is_in_use() {
        let path = scratch("fonts");
        let reg = Registry::builtin();
        let mut host = Host::new();
        host.font.family = "Not Installed".into();
        let ctx = Ctx {
            fonts: vec!["Menlo".into(), "PT Mono".into()],
            ..Ctx::default()
        };
        let options = |host: &Host| match row(&reg.build(host, &ctx), "font_family").kind {
            Kind::Font(ref options) => options.clone(),
            ref other => panic!("{other:?}"),
        };
        assert_eq!(options(&host), ["Menlo", "PT Mono", "Not Installed"]);

        let pick = |host: &mut Host, name: &str| {
            reg.apply(
                host,
                &path,
                &ctx,
                "font_family",
                &Value::Choice(name.into()),
            )
        };
        pick(&mut host, "PT Mono").unwrap();
        assert_eq!(options(&host), ["Menlo", "PT Mono"]);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("family = \"PT Mono\""));
        // The one in use can be chosen again, installed or not.
        host.font.family = "Not Installed".into();
        pick(&mut host, "Not Installed").unwrap();
        assert!(pick(&mut host, "Neither").is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn apply_writes_the_file_and_reads_back() {
        let path = scratch("roundtrip");
        std::fs::write(&path, "[view]\nscroll = 3    # keep this comment\n").unwrap();
        let reg = Registry::builtin();
        let ctx = Ctx::default();
        let mut host = Host::new();

        // A choice: live on the host, the new default in the file, the
        // comment beside its neighbour untouched.
        let warn = reg
            .apply(
                &mut host,
                &path,
                &ctx,
                "motion",
                &Value::Choice("off".into()),
            )
            .unwrap();
        assert_eq!(warn, None);
        assert_eq!(host.motion, Motion::Off);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("motion = \"off\""), "{text}");
        assert!(text.contains("# keep this comment"), "{text}");

        // A fresh host reading the file back gets the same answers.
        let mut back = Host::new();
        let warnings = crate::config::load(&mut back, &path);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(back.motion, Motion::Off);
        assert_eq!(back.view.rows, 3);

        // A theme, a number, a toggle — one path each.
        reg.apply(
            &mut host,
            &path,
            &ctx,
            "theme",
            &Value::Choice("light".into()),
        )
        .unwrap();
        assert_eq!(host.theme.name, "light");
        reg.apply(&mut host, &path, &ctx, "scroll", &Value::Number(5.0))
            .unwrap();
        reg.apply(
            &mut host,
            &path,
            &ctx,
            "indent_heuristic",
            &Value::Bool(false),
        )
        .unwrap();
        let mut back = Host::new();
        assert!(crate::config::load(&mut back, &path).is_empty());
        assert_eq!(back.theme.name, "light");
        assert_eq!(back.view.rows, 5);
        assert!(!back.differ.indent_heuristic);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_refusal_changes_nothing_and_writes_nothing() {
        let path = scratch("refusal");
        std::fs::write(&path, "[view]\nscroll = 3\n").unwrap();
        let before = std::fs::read_to_string(&path).unwrap();
        let reg = Registry::builtin();
        let ctx = Ctx::default();
        let mut host = Host::new();

        for (id, value) in [
            ("motion", Value::Choice("still".into())),
            ("motion", Value::Bool(true)),
            ("scroll", Value::Number(0.0)),
            ("scroll", Value::Number(101.0)),
            ("no_such_knob", Value::Bool(true)),
        ] {
            let err = reg.apply(&mut host, &path, &ctx, id, &value).unwrap_err();
            assert!(!err.is_empty(), "{id} refused without a reason");
        }
        assert_eq!(host.motion, Motion::System);
        assert_eq!(host.view.rows, 1);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_client_that_cannot_draw_a_row_does_not_get_it() {
        let reg = Registry::builtin();
        // A client shaped like the desktop window: one presentation,
        // the platform's own copy and scrolling, fixed rails, long
        // lines truncated — and the host's font in its code.
        let ctx = Ctx {
            presentations_live: false,
            copy_on_select_live: false,
            wrap_live: false,
            scrolling_live: false,
            sidebar_live: false,
            ..Ctx::default()
        };
        let sections = reg.build(&Host::new(), &ctx);
        let ids: Vec<&str> = sections
            .iter()
            .flat_map(|s| s.rows.iter().map(|r| r.id.as_str()))
            .collect();
        for absent in [
            "layout",
            "copy_on_select",
            "wrap",
            "scroll",
            "scrolloff",
            "scrollbar",
            "sidebar",
        ] {
            assert!(
                !ids.contains(&absent),
                "{absent} was built for a client that cannot draw it"
            );
        }
        for present in [
            "motion",
            "worktrees_dir",
            "theme",
            "font_family",
            "font_size",
            "algorithm",
        ] {
            assert!(ids.contains(&present), "{present} missing");
        }
        // Scrolling held only rows that client cannot draw, so the
        // section goes with them; Shortcuts holds no rows by design
        // and stays.
        let titles: Vec<&str> = sections.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            ["General", "Appearance", "Diff", "Review", "Shortcuts"]
        );
        // The same registry under a client that can draw them — the
        // terminal's shape — builds every row again: hiding is a
        // `Ctx` answer, not a deletion.
        let full = reg.build(&Host::new(), &Ctx::default());
        assert_eq!(len(&full), 18);
    }

    #[test]
    fn an_extension_registers_a_row_and_it_applies_like_a_built_in() {
        // The swap test §12 owes: a knob no built-in knows, registered
        // from outside `builtin`, appears in its own section and rides
        // the same apply-and-persist path. It is backed by an existing
        // host field here only because a test needs somewhere to write;
        // an extension's `set` writes the field it owns.
        fn get(h: &Host) -> Value {
            Value::Bool(h.view.scrollbar)
        }
        fn set(h: &mut Host, v: &Value) -> Result<(), String> {
            h.view.scrollbar = v.as_bool().ok_or("want a bool")?;
            Ok(())
        }
        let mut reg = Registry::builtin();
        reg.register(Def {
            section: "general",
            section_title: "General",
            section_desc: "How the window behaves",
            id: "example_toggle",
            label: "Example toggle",
            desc: "A knob an extension brought",
            kind: |_, _| Kind::Toggle,
            get,
            set,
            save: ("view", "scrollbar"),
            show: None,
        });
        let mut host = Host::new();
        let sections = reg.build(&host, &Ctx::default());
        assert_eq!(
            row(&sections, "example_toggle").value,
            Value::Bool(host.view.scrollbar)
        );
        let path = scratch("extension");
        reg.apply(
            &mut host,
            &path,
            &Ctx::default(),
            "example_toggle",
            &Value::Bool(false),
        )
        .unwrap();
        assert!(!host.view.scrollbar);
        assert!(std::fs::read_to_string(&path)
            .unwrap()
            .contains("scrollbar = false"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn stepping_wraps_choices_flips_toggles_and_clamps_numbers() {
        let sections = Registry::builtin().build(&Host::new(), &Ctx::default());
        let motion = row(&sections, "motion");
        assert_eq!(stepped(motion, 1), Value::Choice("full".into()));
        assert_eq!(stepped(motion, -1), Value::Choice("off".into()));
        let scroll = row(&sections, "scroll");
        assert_eq!(stepped(scroll, 1), Value::Number(2.0));
        assert_eq!(
            stepped(scroll, -1),
            Value::Number(1.0),
            "clamped at the band"
        );
        let bar = row(&sections, "scrollbar");
        assert_eq!(stepped(bar, 1), Value::Bool(false));
        let sidebar = row(&sections, "sidebar");
        assert_eq!(stepped(sidebar, 1).toml(), "0.34");
    }

    #[test]
    fn values_spell_themselves_the_way_the_file_reads_them() {
        assert_eq!(Value::Bool(true).toml(), "true");
        assert_eq!(Value::Choice("word".into()).toml(), "\"word\"");
        assert_eq!(Value::Number(14.0).toml(), "14");
        assert_eq!(Value::Number(0.32).toml(), "0.32");
        assert_eq!(Value::Number(0.5).toml(), "0.5");
    }
}
