#![allow(dead_code)] // The design kit (tokens, ui) is ahead of the screens using it.
//! gitten's desktop window, on Rune.
//!
//! `gitten-desktop [--repo PATH] [--screen changes|review|history|map|operations]`
//!
//! With the default `tooling` feature the binary also takes Rune's own
//! flags, which is how every screen is checked without a window:
//! `--snap out.png`, `--tree out.json`, `--script steps.json`, `--scene
//! NAME` (see `SCENES`). `scripts/shot.sh` wraps them.

mod diff;
mod keys;
mod screens;
mod session;
mod shell;
mod state;
mod tokens;
mod ui;

use rune::{App, AppSpec, Titlebar};

use crate::state::{Args, Screen, State};

/// Named starting states for snapshots: `--scene review`.
const SCENES: &[(&str, fn(&mut State))] = &[
    ("changes", |s| s.show(Screen::Changes)),
    ("review", |s| s.show(Screen::Review)),
    ("history", |s| s.show(Screen::History)),
    ("map", |s| s.show(Screen::Map)),
    ("operations", |s| s.show(Screen::Operations)),
];

fn main() {
    let args = match Args::parse() {
        Ok(args) => args,
        Err(e) => {
            eprintln!("gitten-desktop: {e}");
            std::process::exit(2);
        }
    };
    let state = match State::open(args) {
        Ok(state) => state,
        Err(e) => {
            eprintln!("gitten-desktop: {e}");
            std::process::exit(2);
        }
    };
    let spec = AppSpec::<State> {
        poll: Some(state::poll),
        setup: Some(state::setup),
        scenes: SCENES,
        min_size: Some((1100.0, 640.0)),
        ..AppSpec::new("gitten", (1440.0, 900.0), unreachable_init, shell::view)
    };
    App::new(spec)
        .titlebar(Titlebar::new(tokens::TITLEBAR_H))
        .with_state(state)
        .run();
}

fn unreachable_init() -> State {
    unreachable!("the state is opened before the app starts")
}
