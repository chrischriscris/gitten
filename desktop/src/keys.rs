//! The window's keys: a Rune key event in, a command name out.
//!
//! What a key means is the shared keymap's answer (`core::command`), so a
//! binding in `gitten.toml` moves the window's key too and the help lists the
//! same chord the window answers. A screen turns the name into a method call
//! and lets anything it does not answer fall through.
//!
//! ⌘ chords never reach the map: the platform modifier is the menu's, and a
//! screen answers the few it has directly, the way the menu adapters do.

use gitten_core::command::{Code, GLOBAL, Key as Press, Modes, Resolve};
use rune::{Key, KeyEvent};

use crate::state::State;

/// The press as the keymap spells it, or `None` for a ⌘ chord and for a key
/// the map has no name for.
pub fn press(ev: &KeyEvent) -> Option<Press> {
    if ev.mods.cmd && !ev.mods.ctrl {
        return None;
    }
    let code = match &ev.key {
        Key::Text(text) => {
            let mut chars = text.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            Code::Char(c)
        }
        Key::Up => Code::Up,
        Key::Down => Code::Down,
        Key::Left => Code::Left,
        Key::Right => Code::Right,
        Key::Home => Code::Home,
        Key::End => Code::End,
        Key::PageUp => Code::PageUp,
        Key::PageDown => Code::PageDown,
        Key::Enter => Code::Enter,
        Key::Tab if ev.mods.shift => Code::BackTab,
        Key::Tab => Code::Tab,
        Key::Backspace => Code::Backspace,
        Key::Delete => Code::Delete,
        Key::Escape => Code::Esc,
        _ => return None,
    };
    Some(Press::new(code, ev.mods.ctrl, ev.mods.alt, ev.mods.shift))
}

/// The command `ev` names in `mode`, inheriting the global bindings.
pub fn command<'a>(s: &'a State, mode: &str, ev: &KeyEvent) -> Option<&'a str> {
    let press = press(ev)?;
    let mut modes = Modes::new();
    if mode != GLOBAL {
        modes.push(mode);
    }
    match s.host.keys.resolve(&modes, &[press]) {
        Resolve::Run(name) => Some(name),
        _ => None,
    }
}

/// The key a hint shows for `command` in `mode`, as a keycap: `J` for `j`,
/// `⇧J` for `J`, `↓` for `down`. Empty when nothing live binds it, so a hint
/// never names a key that would not fire.
pub fn cap(s: &State, mode: &str, command: &str) -> String {
    let mut modes = Modes::new();
    if mode != GLOBAL {
        modes.push(mode);
    }
    s.host
        .keys
        .live_keys_for(command, &modes)
        .first()
        .map(|chord| keycap(chord))
        .unwrap_or_default()
}

/// One chord as a keycap reads it. Public for the settings screen's
/// Shortcuts section, which draws the same chords the hints do.
pub fn keycap(chord: &str) -> String {
    let (mods, key) = match chord.rsplit_once('-') {
        Some((mods, key)) if !key.is_empty() => (mods, key),
        _ => ("", chord),
    };
    let mut out = String::new();
    for m in mods.split('-').filter(|m| !m.is_empty()) {
        out.push_str(match m {
            "ctrl" => "⌃",
            "alt" | "opt" => "⌥",
            "shift" => "⇧",
            _ => "",
        });
    }
    let mut chars = key.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) if c.is_uppercase() => {
            out.push('⇧');
            out.push(c);
        }
        (Some(c), None) => out.extend(c.to_uppercase()),
        _ => out.push_str(match key {
            "up" => "↑",
            "down" => "↓",
            "left" => "←",
            "right" => "→",
            "enter" => "↵",
            "space" => "Space",
            "esc" => "Esc",
            "tab" => "Tab",
            "backspace" => "⌫",
            other => other,
        }),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use gitten_core::command::Keymap;
    use rune::Mods;

    fn ev(key: Key, mods: Mods) -> KeyEvent {
        KeyEvent { key, mods }
    }

    fn resolve(map: &Keymap, mode: &str, e: &KeyEvent) -> Option<String> {
        let mut modes = Modes::new();
        modes.push(mode);
        match map.resolve(&modes, &[press(e)?]) {
            Resolve::Run(name) => Some(name.to_string()),
            _ => None,
        }
    }

    #[test]
    fn a_letter_and_an_arrow_reach_the_shared_names() {
        let map = Keymap::builtin();
        let none = Mods::default();
        assert_eq!(
            resolve(&map, "review", &ev(Key::Text("v".into()), none)).as_deref(),
            Some("review.mark")
        );
        assert_eq!(
            resolve(&map, "review", &ev(Key::Down, none)).as_deref(),
            Some("view.down"),
            "the arrows are inherited, so they still step one hunk"
        );
        assert_eq!(
            resolve(&map, "files", &ev(Key::Text(" ".into()), none)).as_deref(),
            Some("files.stage")
        );
    }

    #[test]
    fn a_keycap_reads_as_the_key_does() {
        assert_eq!(keycap("v"), "V");
        assert_eq!(keycap("J"), "⇧J");
        assert_eq!(keycap("down"), "↓");
        assert_eq!(keycap("ctrl-d"), "⌃D");
        assert_eq!(keycap("-"), "-");
    }

    #[test]
    fn a_command_chord_never_reaches_the_map() {
        let cmd = Mods {
            cmd: true,
            ..Mods::default()
        };
        assert_eq!(press(&ev(Key::Backspace, cmd)), None);
    }
}
