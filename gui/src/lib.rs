mod assets;
mod chrome;
mod config;
mod graph;
mod input;
mod menu;
mod modal;
mod palette;
mod panes;
mod qa;
mod runnable;
mod session;
mod settings;
mod settings_window;
mod shell;
mod stats;
mod theme_picker;
// Compiled into the tests as well, so its parser is tested and its use of
// GPUI's test platform keeps compiling when nobody is running it.
#[cfg(any(test, feature = "verify"))]
#[cfg_attr(not(feature = "verify"), allow(dead_code))]
mod verify;
mod views;

use gitten_app::acquire::Data;
use gitten_app::cli::{Request, Source, View};
use gitten_app::jobs::{Event as JobEvent, Generation, Job, Runner, Submitter};
use gitten_app::{Configured, Started, Startup};
use gitten_core::differ::{Overrides, Whitespace};
use gitten_core::host::Host;
use gitten_core::refs::ResetMode;
use gitten_core::theme;
use gitten_core::{Commit, FileDiff};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use gpui_component::*;
use stats::Stats;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

pub use shell::{DevShell, Pane, Refresh, Writes};
pub use views::diff::{RowState, Rows};

#[cfg(any(test, feature = "verify"))]
pub(crate) use shell::{open_main_window, Launch, Spot};
pub(crate) use shell::{window_options, LIGHTS_W, LIGHTS_X};

// The keys that stay GPUI actions, and why: they spell the platform
// modifier, which `command::Key` cannot carry. Cmd-Q quits whatever Mac app
// you are in, Cmd-C and Cmd-A are what the Edit menu exists for, Cmd-, opens
// whatever Mac app's settings you are in — a Mac user's fingers already know
// all four. Cmd-B and Cmd-Opt-B are the same convention's sidebar pair —
// Xcode owns them so thoroughly the chord *is* the word for the gesture —
// and they dispatch to `workspace.toggle-*` like every other door: the menu
// items below carry them, their handlers call [`DevShell::run_command`]
// with the *named* commands every other door uses — `quit`,
// `copy.selection`, `select.all`, `settings` — so a menu item is an adapter
// and not a second path.
actions!(
    gitten,
    [
        Quit,
        CopySelection,
        SelectAll,
        OpenSettings,
        ShowCommands,
        CommitStaged,
        ToggleSidebar,
        ToggleSecondary
    ]
);

#[global_allocator]
static ALLOC: stats::Counting = stats::Counting;

pub fn run() {
    shell::launch::run();
}
