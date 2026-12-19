use super::*;

#[test]
fn status_recency_spells_the_guide_copy() {
    // The bar's single sync sentence, with the clock held still:
    // guide copy on both sides, newest stamp wins, absence is said.
    use super::{ago_text, sync_text};
    assert_eq!(ago_text(0), "just now");
    assert_eq!(ago_text(59), "just now");
    assert_eq!(ago_text(60), "1m ago");
    assert_eq!(ago_text(3599), "59m ago");
    assert_eq!(ago_text(3600), "1h ago");
    let now = Instant::now();
    assert_eq!(sync_text(None, None, now).to_string(), "Never fetched");
    let old = now - Duration::from_secs(3700);
    assert_eq!(
        sync_text(Some(old), None, now).to_string(),
        "Last fetched 1h ago"
    );
    assert_eq!(
        sync_text(Some(now - Duration::from_secs(150)), None, now).to_string(),
        "Last fetched 2m ago"
    );
    let fresh = now - Duration::from_secs(30);
    assert_eq!(
        sync_text(Some(old), Some(fresh), now).to_string(),
        "Last push just now"
    );
    // Fetch-only history never borrows the push sentence, and a push
    // with no fetch behind it still says push.
    assert_eq!(
        sync_text(Some(old), Some(old - Duration::from_secs(60)), now).to_string(),
        "Last fetched 1h ago"
    );
    assert_eq!(
        sync_text(None, Some(fresh), now).to_string(),
        "Last push just now"
    );
}

#[test]
fn push_label_never_invents_zero() {
    // Unknowable is an em-dash, in-sync is a state, anything else a
    // count — `0` would invite a push that sends nothing.
    use super::push_label;
    assert_eq!(push_label(None).to_string(), "Push \u{2014}");
    assert_eq!(push_label(Some(0)).to_string(), "Published");
    assert_eq!(push_label(Some(2)).to_string(), "Push 2");
}

#[test]
fn staging_count_spells_its_singular() {
    use super::staging_text;
    assert_eq!(staging_text(0).to_string(), "0 staged hunks");
    assert_eq!(staging_text(1).to_string(), "1 staged hunk");
    assert_eq!(staging_text(5).to_string(), "5 staged hunks");
}

/// An error keeps its record whole and reads as its first line: git's
/// argv is the prefix the band strips, and git's words are what survives.
#[test]
fn an_error_arrives_whole_and_reads_as_its_first_line() {
    let e = GitError::new("git push origin main: error: failed to push some refs\nhint: …");
    assert_eq!(
        e.full, "git push origin main: error: failed to push some refs\nhint: …",
        "the record is kept verbatim"
    );
    assert_eq!(
        e.summary, "error: failed to push some refs",
        "the first non-empty line of git's own words"
    );

    let bare = GitError::new("fatal: not a git repository");
    assert_eq!(bare.summary, "fatal: not a git repository");
}
