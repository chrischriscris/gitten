#![allow(dead_code)] // The design kit (tokens, ui) is ahead of the screens using it.
//! gitten's desktop window, on Rune.
//!
//! `gitten-desktop [commits [REPO] [LIMIT]] [--screen changes|review|history|branches|operations]`
//!
//! With the default `tooling` feature the binary also takes Rune's own
//! flags, which is how every screen is checked without a window:
//! `--snap out.png`, `--tree out.json`, `--script steps.json`, `--scene
//! NAME` (see `SCENES`). `scripts/shot.sh` wraps them.

mod desks;
mod diff;
mod keys;
mod live;
mod media;
mod notice;
mod order;
mod palette;
mod pill;
mod place;
mod repos;
mod screens;
mod session;
mod shell;
mod sidebar;
mod state;
mod tokens;
mod ui;

use rune::{App, AppSpec, MenuItem, Shortcut, Titlebar};

use crate::state::{Args, Screen, State};

/// Named starting states for snapshots: `--scene review`.
type SceneFn = fn(&mut State);
const SCENES: &[(&str, SceneFn)] = &[
    ("changes", |s| s.show(Screen::Changes)),
    ("review", |s| s.show(Screen::Review)),
    ("history", |s| s.show(Screen::History)),
    ("branches", |s| s.show(Screen::Branches)),
    ("operations", |s| s.show(Screen::Operations)),
    ("settings", |s| {
        s.settings.prev = Screen::Changes;
        crate::screens::settings::prepare(s);
        s.show(Screen::Settings);
    }),
];

fn main() {
    // Opened from the Dock, the user's own `PATH` is their shell's to say.
    gitten_git::programs::ask_shell();
    let state = match Args::parse().and_then(State::open) {
        Ok(state) => state,
        Err(exit) => exit.finish(),
    };
    let spec = AppSpec::<State> {
        poll: Some(state::poll),
        setup: Some(state::setup),
        scenes: SCENES,
        min_size: Some((1100.0, 640.0)),
        on_key: Some(desks::command_key),
        ..AppSpec::new("gitten", (1440.0, 900.0), unreachable_init, shell::view)
    };
    // The app menu's Settings…, with the chord every Mac app's fingers
    // already know. The item is an adapter onto the `settings` command
    // name's screen — the same door the keymap's `,` opens — not a second
    // path. A shortcut that does not parse leaves the item unchorded
    // rather than the window.
    let settings_item = MenuItem::new("Settings…", |s: &mut State, tx: &mut rune::Tx| {
        crate::screens::settings::open(s, tx);
    });
    let settings_item = match "cmd+,".parse::<Shortcut>() {
        Ok(chord) => settings_item.key_equivalent(chord),
        Err(_) => settings_item,
    };
    let browse_item = MenuItem::new("Open Repository…", |s: &mut State, tx: &mut rune::Tx| {
        crate::repos::browse(s, tx);
    });
    // The name, consistently: AppSpec's title above is "gitten", and on
    // macOS the app menu takes its name from the bundle's Info.plist
    // (Gitten / Gitten Dev — see scripts/bundle.sh), which is also where
    // the Dock icon comes from; Rune has no app-icon hook of its own.
    // app_menu_title is the same name for the app menu off macOS.
    let app = App::new(spec)
        .titlebar(Titlebar::new(tokens::TITLEBAR_H))
        .app_menu_title("gitten")
        .menu_item(settings_item)
        .menu_item(browse_item)
        .with_state(state);
    // `GITTEN_START_QUIT`: end at the first frame on screen, so a clock
    // around the process is the time to interactive. `state::setup` waits for
    // what that frame draws, so its rows are the first rows.
    let app = if gitten_app::env::start_quit() {
        app.on_frame_presented(|_| std::process::exit(0))
    } else {
        app
    };
    app.run();
}

fn unreachable_init() -> State {
    unreachable!("the state is opened before the app starts")
}
