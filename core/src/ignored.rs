//! What git ignores in a worktree and nothing else has a copy of: a `.env`,
//! a key, a local database. Removing the worktree deletes those without git
//! saying a word, so a client says it first.
//!
//! Most of what is ignored can be made again by running something, and naming
//! `node_modules` every time would hide the one file that matters. This is
//! where the two are told apart; a config file adds to the list.

/// Names of what a build, a package manager or the system makes again. `*` at
/// either end stands for anything.
const REMADE: &[&str] = &[
    // Packages and environments.
    "node_modules",
    "bower_components",
    "Pods",
    ".venv",
    "venv",
    ".terraform",
    // Build output.
    "target",
    "dist",
    "build",
    "out",
    ".next",
    ".nuxt",
    ".output",
    ".svelte-kit",
    ".gradle",
    "DerivedData",
    "next-env.d.ts",
    "*.tsbuildinfo",
    "*.class",
    "*.o",
    "*.pyc",
    // Caches and reports.
    ".cache",
    ".turbo",
    ".vite",
    ".parcel-cache",
    ".eslintcache",
    ".stylelintcache",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    "coverage",
    "test-results",
    "playwright-report",
    // Logs, and what the system leaves.
    "*.log",
    ".DS_Store",
    "Thumbs.db",
];

/// Whether `path`, a file or a whole directory git ignores, is one nobody
/// would miss. `more` are names to add, written as [`REMADE`] is.
pub fn remade(path: &str, more: &[String]) -> bool {
    let name = name(path);
    REMADE
        .iter()
        .copied()
        .chain(more.iter().map(String::as_str))
        .any(|pattern| matches(pattern.trim_end_matches('/'), name))
}

/// The last part of a path, a directory's trailing slash aside.
pub fn name(path: &str) -> &str {
    let path = path.trim_end_matches('/');
    path.rsplit('/').next().unwrap_or(path)
}

fn matches(pattern: &str, name: &str) -> bool {
    match (pattern.strip_prefix('*'), pattern.strip_suffix('*')) {
        _ if pattern.is_empty() => false,
        (Some(rest), Some(_)) => name.contains(rest.trim_end_matches('*')),
        (Some(end), None) => name.ends_with(end),
        (None, Some(start)) => name.starts_with(start),
        (None, None) => name == pattern,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_build_makes_is_not_worth_a_word_and_a_secret_is() {
        for path in [
            "node_modules/",
            "web/node_modules/",
            "target",
            "api/newrelic_agent.log",
            "api/.tsbuildinfo",
            "a/.DS_Store",
        ] {
            assert!(remade(path, &[]), "{path}");
        }
        for path in [
            ".env",
            "web/.env.local",
            "terraform.tfstate",
            "me.key",
            ".claude/settings.local.json",
            "shots/",
            "dist-notes.txt",
            "node_modules/x.txt",
        ] {
            assert!(!remade(path, &[]), "{path}");
        }
    }

    #[test]
    fn a_config_adds_names() {
        let more = ["shots/", "*.sqlite", "tmp-*", "*scratch*", ""].map(String::from);
        for path in ["shots/", "a/b.sqlite", "tmp-1/", "my-scratch-2"] {
            assert!(remade(path, &more), "{path}");
        }
        assert!(!remade(".env", &more));
    }
}
