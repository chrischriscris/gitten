//! Run the configured review-notes command outside the UI thread.
//!
//! The topics runner's sibling: prompt in on stdin, blocks out on stdout,
//! through [`crate::topics::spawn_text`] — the one door every configured
//! command goes through. Answers are cached under
//! `<git-dir>/gitten/notes/`, keyed by the same diff fingerprint the
//! topics cache uses, so a branch's notes are asked once and re-read
//! free; `force` is the Regenerate door, which asks again and replaces
//! the cache entry.
//!
//! An answer that parses to nothing is not cached: prose where blocks
//! belonged is a malformed answer, not a verdict that the diff has
//! nothing to say, and caching it would make the malformed spelling
//! permanent until the diff moved.
use gitten_core::notes::{parse, Note};
use std::{fs, path::Path, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(180);

pub fn for_repo(
    root: &Path,
    argv: &[String],
    prompt: &str,
    fingerprint: u64,
    force: bool,
) -> Result<Vec<Note>, String> {
    let dir = crate::topics::gitdir(root).map(|d| d.join("gitten").join("notes"));
    let cache = dir
        .as_deref()
        .map(|d| crate::topics::cache_file(d, "notes", fingerprint));
    if !force {
        let cached = cache
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .map(|b| parse(&String::from_utf8_lossy(&b)))
            .filter(|notes| !notes.is_empty());
        if let Some(notes) = cached {
            return Ok(notes);
        }
    }
    argv.split_first()
        .ok_or("No notes command in gitten.toml")?;
    let raw = crate::topics::spawn_text(
        argv,
        prompt,
        &crate::topics::worktree(root),
        TIMEOUT,
        "Notes command",
    )?;
    let notes = parse(&raw);
    if !notes.is_empty() {
        if let (Some(dir), Some(path)) = (dir, cache) {
            let _ = fs::create_dir_all(dir);
            let _ = fs::write(path, raw);
        }
    }
    Ok(notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Vec<String> {
        ["sh", "-c", script].map(String::from).into()
    }

    #[test]
    fn runs_parses_and_caches() {
        let dir = std::env::temp_dir().join(format!("gitten-notes-{}", std::process::id()));
        let args = shell("cat >/dev/null; printf '## finding a.rs:3\\nLook here.\\n'");
        // A cache dir above a real git dir is for_repo's own seam; here the
        // run is exercised through a scratch repo so the cache lands in it.
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap();
        assert!(init.success());
        let notes = for_repo(&repo, &args, "diff", 7, false).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].body, "Look here.");
        let bad = shell("echo nope >&2; exit 1");
        assert_eq!(for_repo(&repo, &bad, "", 7, false).unwrap(), notes);
        assert_eq!(
            for_repo(&repo, &bad, "", 8, false).unwrap_err(),
            "exit status: 1 · nope"
        );
        // Force asks again even though the cache holds an answer.
        assert!(for_repo(&repo, &bad, "", 7, true).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn partial_output_keeps_what_parses() {
        let args = shell(
            "cat >/dev/null; printf '## finding a.rs:3\\nGood.\\n## nonsense\\nBad block.\\n'",
        );
        let dir = std::env::temp_dir().join(format!("gitten-notes-plain-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let notes = for_repo(&dir, &args, "", 0, false).unwrap();
        assert_eq!(notes.len(), 1);
        fs::remove_dir_all(&dir).unwrap();
    }
}
