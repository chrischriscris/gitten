use super::*;

/// The status bar's recency scale: under a minute is news, under an hour
/// counts in minutes, after that in hours. Floored, never rounded up —
/// "1m ago" at sixty seconds, not fifty-nine claiming two.
pub(crate) fn ago_text(secs: u64) -> String {
    match secs {
        0..60 => "just now".into(),
        60..3600 => format!("{}m ago", secs / 60),
        _ => format!("{}h ago", secs / 3600),
    }
}

/// The bar's single sync sentence: whichever of fetch and push ran last
/// this session wins — a push that landed a minute ago is newer news than
/// a fetch from an hour back. Nothing ran yet reads as an honest absence,
/// not a blank. `now` rides along so tests can hold the clock still.
pub(crate) fn sync_text(
    fetch: Option<std::time::Instant>,
    push: Option<std::time::Instant>,
    now: std::time::Instant,
) -> SharedString {
    // `None` sorts below every `Some`: push wins when it exists and is
    // newer, or when fetch never ran at all.
    if push > fetch {
        let at = push.expect("compared Some");
        return format!(
            "Last push {}",
            ago_text(now.saturating_duration_since(at).as_secs())
        )
        .into();
    }
    match fetch {
        None => "Never fetched".into(),
        Some(at) => format!(
            "Last fetched {}",
            ago_text(now.saturating_duration_since(at).as_secs())
        )
        .into(),
    }
}

/// The Push button's label from the loaded upstream distance: `None` is
/// unknowable — upstream gone, never fetched — and reads as an em-dash,
/// never `0`, which would invite a useless push.
pub(crate) fn push_label(ahead: Option<u32>) -> SharedString {
    match ahead {
        None => "Push \u{2014}".into(),
        Some(0) => "Published".into(),
        Some(n) => format!("Push {n}").into(),
    }
}

/// The staging count's noun: the one case the plural would embarrass.
pub(crate) fn staging_text(staged: u32) -> SharedString {
    match staged {
        1 => "1 staged hunk".into(),
        n => format!("{n} staged hunks").into(),
    }
}

/// The status-bar memo's key: the stamps, the staged total, the remote,
/// the branch label. Everything a frame's spelling depends on, and
/// nothing it does not.
pub(crate) type StatusMemoKey = (
    Option<std::time::Instant>,
    Option<std::time::Instant>,
    u32,
    SharedString,
    Option<SharedString>,
);
