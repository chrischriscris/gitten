//! Run the configured commit-message command outside the UI thread.
//!
//! No cache, deliberately: the staged side moves under the reader's hands
//! (stage one more hunk, reword, press ✦ again), and a cached answer
//! keyed by an earlier staging would hand back a message for a diff that
//! no longer exists. The topics and notes caches answer a question about
//! a branch that stands still; this one answers about the index, which
//! does not.
use gitten_core::commitmsg::{parse, Message};
use std::{path::Path, time::Duration};

const TIMEOUT: Duration = Duration::from_secs(180);

pub fn generate(root: &Path, argv: &[String], prompt: &str) -> Result<Message, String> {
    argv.split_first()
        .ok_or("No commit command in gitten.toml")?;
    let raw = crate::topics::spawn_text(
        argv,
        prompt,
        &crate::topics::worktree(root),
        TIMEOUT,
        "Commit command",
    )?;
    parse(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> Vec<String> {
        ["sh", "-c", script].map(String::from).into()
    }

    #[test]
    fn runs_and_parses() {
        let args = shell("cat >/dev/null; printf 'title: demo: x\\nbody: Why.\\n'");
        let message = generate(Path::new("."), &args, "diff").unwrap();
        assert_eq!(message.title, "demo: x");
        assert_eq!(message.body, "Why.");
    }

    #[test]
    fn failure_names_the_command() {
        let bad = shell("echo first >&2; echo last >&2; exit 1");
        assert_eq!(
            generate(Path::new("."), &bad, "").unwrap_err(),
            "exit status: 1 · last"
        );
        assert!(generate(Path::new("."), &[], "")
            .unwrap_err()
            .contains("gitten.toml"));
    }
}
