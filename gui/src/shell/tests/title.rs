use super::*;
use std::path::{Path, PathBuf};

#[test]
fn a_repository_under_home_is_spelled_from_tilde_and_cut_at_its_name() {
    assert_eq!(
        repo_title(
            Path::new("/Users/me/src/plait"),
            Some(Path::new("/Users/me"))
        ),
        ("~/src/".to_string(), "plait".to_string())
    );
}

#[test]
fn a_repository_elsewhere_keeps_its_whole_parent() {
    assert_eq!(
        repo_title(Path::new("/srv/git/plait"), Some(Path::new("/Users/me"))),
        ("/srv/git/".to_string(), "plait".to_string())
    );
    assert_eq!(
        repo_title(Path::new("/srv/git/plait"), None),
        ("/srv/git/".to_string(), "plait".to_string())
    );
}

#[test]
fn home_itself_and_the_root_still_have_a_bright_half() {
    assert_eq!(
        repo_title(Path::new("/Users/me"), Some(Path::new("/Users/me"))),
        (String::new(), "~".to_string())
    );
    assert_eq!(
        repo_title(Path::new("/"), None),
        (String::new(), "/".to_string())
    );
}

#[test]
fn one_checkout_spelled_two_ways_is_one_project() {
    // The temp dir exists, so both spellings canonicalise onto it.
    let dir = std::env::temp_dir();
    assert!(same_project_path(&dir, &dir.join(".")));
    assert!(!same_project_path(
        &dir,
        &PathBuf::from("/no-such-project-anywhere")
    ));
    // Neither side exists: raw comparison, and still no panic.
    assert!(same_project_path(
        Path::new("/no-such-project-anywhere"),
        Path::new("/no-such-project-anywhere")
    ));
    assert!(!same_project_path(
        Path::new("/no-such-project-anywhere"),
        Path::new("/no-other-such-project-anywhere")
    ));
}

#[test]
fn a_path_field_absolute_is_taken_as_it_stands() {
    let current = Path::new("/repo/alpha");
    assert_eq!(
        expand_project_path("/repo/beta", current),
        PathBuf::from("/repo/beta")
    );
}

#[test]
fn a_relative_path_resolves_beside_the_current_repository() {
    // Projects live beside each other, not under the launch directory.
    let current = Path::new("/repo/alpha");
    assert_eq!(
        expand_project_path("beta", current),
        PathBuf::from("/repo/beta")
    );
    assert_eq!(
        expand_project_path("  beta  ", current),
        PathBuf::from("/repo/beta")
    );
}

#[test]
fn tilde_expands_to_home() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    assert_eq!(
        expand_project_path("~/src/beta", Path::new("/repo/alpha")),
        PathBuf::from(home).join("src/beta")
    );
}

#[test]
fn the_minimum_window_holds_the_inspectors_floor() {
    let floor = crate::views::inspector::MIN_H + super::TITLE_H + crate::chrome::STATUS_H;
    let options = super::window_options("test".into(), None);
    let Some(min) = options.window_min_size else {
        panic!("the window declares no minimum size");
    };
    assert!(min.height >= gpui::px(floor));
}
