//! Where this worktree stands, as the first card of a page's panel: the
//! branch it is measured against, the one it is pushed to, its folder, and
//! its pull request.

use gitten_app::act;
use gitten_core::refs::{self, RefName};
use gitten_core::sync;
use rune::{El, Icon, Tx, icon, row};

use crate::notice::run;
use crate::screens::preview;
use crate::state::State;
use crate::tokens as t;
use crate::ui::{self, Button};

/// The window's own verb behind the Rebase button.
const REBASE: &str = "branches.rebase-onto-trunk";

/// Runs `command` if it is this card's. False for any other.
pub fn verb(s: &mut State, command: &str) -> bool {
    if command != REBASE {
        return false;
    }
    if let Some(trunk) = s.trunk.clone() {
        act::rebase_onto(s, trunk.clone().into_bytes(), trunk);
    }
    true
}

/// The card. `base` takes the first row where the page has a branch of its own
/// to compare with.
pub fn card(s: &State, base: Option<El>) -> El {
    let mut card = ui::panel_card("facts");
    if let Some(row) = base.or_else(|| trunk_row(s)) {
        card = card.child(row);
    }
    if let Some(row) = upstream_row(s) {
        card = card.child(row);
    }
    card.child(folder_row(s)).children(request_row(s))
}

/// One row: what it is about, and the caller's button after it.
pub fn fact(key: &str, glyph: &'static Icon, text: El) -> El {
    row()
        .key(key.to_string())
        .w_full()
        .h(36.0)
        .shrink_by(0.0)
        .pl(10.0)
        .pr(4.0)
        .gap(10.0)
        .items_center()
        .child(icon(glyph, 15.0).color(t::idle()).shrink_by(0.0))
        .child(text.grow(1.0).min_w(0.0))
}

fn act(key: &str, label: &str) -> Button {
    Button::new(key, label).medium().ghost()
}

/// The branch this one is measured against, and how far it moved on.
fn trunk_row(s: &State) -> Option<El> {
    let trunk = s.trunk.as_deref()?;
    let here = crate::sidebar::checkout(s)?;
    if here.trunk {
        return None;
    }
    let behind = here.behind.unwrap_or(0);
    let text = row()
        .gap(5.0)
        .items_center()
        .child(
            ui::words(trunk.to_string(), t::ui(), t::text())
                .min_w(0.0)
                .truncate(),
        )
        .children((behind > 0).then(|| {
            ui::words(refs::behind_text(behind), t::caption(), t::muted()).shrink_by(0.0)
        }));
    let row = fact("facts-trunk", &ui::ICON_BRANCH, text);
    if behind == 0 || s.operation.is_some() {
        return Some(row);
    }
    Some(
        row.child(
            act("facts-rebase", "Rebase")
                .build()
                .help(format!("Replay this branch's commits onto {trunk}"))
                .on_press(|s: &mut State, _tx: &mut Tx| run(s, REBASE)),
        ),
    )
}

/// The branch this one is pushed to, where it has something this one lacks:
/// on trunk always, since that is where its news comes from.
fn upstream_row(s: &State) -> Option<El> {
    let upstream = s.head_branch()?.upstream.as_ref()?;
    let behind = upstream.behind.unwrap_or(0);
    let trunk = crate::sidebar::checkout(s).is_some_and(|c| c.trunk);
    if behind == 0 && !trunk {
        return None;
    }
    let name = format!(
        "{}/{}",
        upstream.remote.to_string_lossy(),
        upstream.branch.to_string_lossy()
    );
    let standing = match (upstream.ahead, upstream.behind) {
        (Some(ahead), Some(behind)) => {
            refs::drift(ahead, behind).unwrap_or_else(|| "up to date".into())
        }
        _ => "gone".into(),
    };
    let text = row()
        .gap(5.0)
        .items_center()
        .child(ui::words(name, t::ui(), t::text()).min_w(0.0).truncate())
        .child(ui::words(standing, t::caption(), t::muted()).shrink_by(0.0));
    let row = fact("facts-upstream", &ui::ICON_REMOTE, text);
    Some(
        row.child(preview::wire(
            act("pull", "Pull")
                .build()
                .on_press(|s: &mut State, _tx: &mut Tx| preview::start(s, preview::Kind::Pull)),
            preview::Kind::Pull,
        )),
    )
}

fn folder_row(s: &State) -> El {
    let path = gitten_app::projects::shown(&s.repo_path);
    fact(
        "facts-folder",
        &ui::ICON_FOLDER,
        ui::words(path.clone(), t::ui(), t::text())
            .truncate()
            .help(path),
    )
    .child(
        act("facts-open", "Open")
            .build()
            .help("Open the folder")
            .on_press(|s: &mut State, tx: &mut Tx| {
                if let Err(why) = tx.open_path(&s.repo_path) {
                    s.say_failed(&why.to_string());
                }
            }),
    )
}

/// The page that opens a pull request for this branch, where its remote is
/// one whose pages are known.
fn request_row(s: &State) -> Option<El> {
    let trunk = s.trunk.as_deref()?;
    let head = s.head_branch()?;
    if crate::sidebar::checkout(s).is_none_or(|c| c.trunk) {
        return None;
    }
    let upstream = head.upstream.as_ref();
    let named = |name: &RefName| s.remotes.iter().find(|r| r.name == *name);
    let remote = match upstream {
        Some(up) => named(&up.remote)?,
        None => sync::default_remote(&s.remotes)?,
    };
    let url = remote.urls.first()?;
    let forge = s.host.forges.forge_for_url(url)?;
    let noun = forge.noun();
    let branch = upstream.map_or_else(
        || head.display().into_owned(),
        |up| up.branch.to_string_lossy().into_owned(),
    );
    let page = forge.new_request(url, trunk, &branch)?;
    let label = format!("{}{}", noun[..1].to_uppercase(), &noun[1..]);
    let create = act("facts-create", "Create");
    let create = match upstream {
        None => create.unavailable("Not pushed yet").build(),
        Some(_) => create
            .build()
            .help(format!("Open a new {noun} in the browser"))
            .on_press(move |s: &mut State, tx: &mut Tx| {
                if let Err(why) = tx.open_url(&page) {
                    s.say_failed(&why.to_string());
                }
            }),
    };
    Some(
        fact(
            "facts-request",
            &ui::ICON_REQUEST,
            ui::words(label, t::ui(), t::muted()),
        )
        .child(create),
    )
}
