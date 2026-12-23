//! Finding the programs we run the way the user's terminal does.
//!
//! An app opened from Finder, the Dock or a Linux launcher gets the session's
//! `PATH`, a handful of system folders. The one the user knows is put together
//! by their shell's startup files, so `claude`, a Homebrew `git-lfs`, a hook's
//! `node` and a credential helper all exist in the terminal and not here.
//!
//! So a process that no terminal started asks the login shell, once, and runs
//! everything with that `PATH`. The shell can take the best part of a second,
//! which the window must not wait for: [`ask_shell`] starts the question,
//! [`command`] uses the answer if it is in, and [`command_like_shell`] waits
//! for it, for programs that are rarely in a system folder.

use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

/// How long a shell's startup files may take before we go on without them.
const TIMEOUT: Duration = Duration::from_secs(10);

/// Around the answer, because startup files print whatever they like.
const MARK: &[u8] = b"@gitten-path@";

/// The `PATH` to run programs with; `None` inside is "ours is already right".
static PATH: OnceLock<Option<OsString>> = OnceLock::new();

/// Starts asking the shell, off the calling thread. Returns at once.
pub fn ask_shell() {
    if from_a_terminal() {
        return;
    }
    std::thread::spawn(wait);
}

/// A command run with the shell's `PATH` if it is known by now. Never waits.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    build(program.as_ref(), PATH.get().and_then(|p| p.as_deref()))
}

/// [`command`], after the shell has answered. Not for a UI thread.
pub fn command_like_shell(program: impl AsRef<OsStr>) -> Command {
    build(program.as_ref(), wait())
}

/// Where `name` is on the user's `PATH`, after the shell has answered. Not
/// for a UI thread.
pub fn find(name: &str) -> Option<PathBuf> {
    match wait() {
        Some(path) => find_in(name.as_ref(), path),
        None => find_in(name.as_ref(), &std::env::var_os("PATH")?),
    }
}

fn wait() -> Option<&'static OsStr> {
    PATH.get_or_init(|| {
        if from_a_terminal() {
            return None;
        }
        let shell = std::env::var_os("SHELL")?;
        let theirs = shell_path(&shell, TIMEOUT)?;
        Some(joined(&theirs, std::env::var_os("PATH").as_deref()))
    })
    .as_deref()
}

/// Every terminal sets `TERM`, and whatever it started has the shell's
/// `PATH` already.
fn from_a_terminal() -> bool {
    std::env::var_os("TERM").is_some()
}

fn build(program: &OsStr, path: Option<&OsStr>) -> Command {
    let Some(path) = path else {
        return Command::new(program);
    };
    // The full path rather than the name: with a changed `PATH` and a bare
    // name, std forks this whole process instead of using `posix_spawn`.
    let mut command = match find_in(program, path) {
        Some(found) => Command::new(found),
        None => Command::new(program),
    };
    command.env("PATH", path);
    command
}

fn find_in(name: &OsStr, path: &OsStr) -> Option<PathBuf> {
    if name.as_bytes().contains(&b'/') {
        return None;
    }
    std::env::split_paths(path)
        .map(|dir| dir.join(name))
        .find(|at| is_executable(at))
}

fn is_executable(path: &Path) -> bool {
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// The shell's folders, then ours it does not have. Only absolute ones: we
/// run programs inside the repository on screen, and a `.` would let it
/// supply them.
fn joined(theirs: &OsStr, ours: Option<&OsStr>) -> OsString {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let all = std::env::split_paths(theirs).chain(ours.into_iter().flat_map(std::env::split_paths));
    for dir in all {
        if dir.is_absolute() && !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    std::env::join_paths(dirs).unwrap_or_default()
}

/// Runs `shell` as a login and interactive one, since people set `PATH` in
/// either kind of startup file, and reads its `PATH`.
fn shell_path(shell: &OsStr, timeout: Duration) -> Option<OsString> {
    let mark = std::str::from_utf8(MARK).expect("ASCII");
    let mut child = Command::new(shell)
        .arg("-ilc")
        .arg(format!("printf '{mark}%s{mark}' \"$PATH\""))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // Up to the second mark, not the end of the pipe: something started
        // by a startup file can hold that open for good.
        let mut said = Vec::new();
        let mut chunk = [0; 4096];
        while let Ok(n @ 1..) = out.read(&mut chunk) {
            said.extend_from_slice(&chunk[..n]);
            if let Some(path) = between_marks(&said) {
                let _ = tx.send(path);
                return;
            }
        }
    });
    let path = rx.recv_timeout(timeout).ok();
    let _ = child.kill();
    let _ = child.wait();
    path.filter(|p| !p.is_empty())
}

fn between_marks(said: &[u8]) -> Option<OsString> {
    let at = |from: usize| {
        said[from..]
            .windows(MARK.len())
            .position(|w| w == MARK)
            .map(|i| from + i)
    };
    let start = at(0)? + MARK.len();
    let end = at(start)?;
    Some(OsString::from_vec(said[start..end].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in shell in a folder of its own: called as `shell -ilc SCRIPT`.
    fn shell(name: &str, body: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("gitten-path-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let at = dir.join("shell");
        std::fs::write(&at, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, at)
    }

    #[test]
    fn the_answer_is_found_in_what_startup_files_print() {
        let (dir, at) = shell(
            "noise",
            "echo welcome; PATH=\"/their tools/bin:/usr/bin:/bin\"; eval \"$2\"; echo bye",
        );
        assert_eq!(
            shell_path(at.as_os_str(), TIMEOUT).unwrap(),
            "/their tools/bin:/usr/bin:/bin"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_shell_that_hangs_or_fails_is_given_up_on() {
        let (dir, at) = shell("hang", "exec sleep 5");
        assert!(shell_path(at.as_os_str(), Duration::from_millis(50)).is_none());
        std::fs::remove_dir_all(dir).unwrap();
        let (dir, at) = shell("fail", "exit 1");
        assert!(shell_path(at.as_os_str(), TIMEOUT).is_none());
        std::fs::remove_dir_all(dir).unwrap();
        assert!(shell_path("/no/such/shell".as_ref(), TIMEOUT).is_none());
    }

    #[test]
    fn the_shells_folders_come_first_and_relative_ones_are_dropped() {
        assert_eq!(
            joined(
                "/a:.::bin:/usr/bin".as_ref(),
                Some("/usr/bin:/sbin".as_ref())
            ),
            "/a:/usr/bin:/sbin"
        );
    }

    #[test]
    fn a_program_only_the_shell_knows_runs_and_passes_its_path_on() {
        let (dir, _) = shell("tool", "printf %s \"$PATH\"");
        let path = joined(dir.as_os_str(), Some("/usr/bin:/bin".as_ref()));
        let out = build("shell".as_ref(), Some(&path)).output().unwrap();
        assert_eq!(OsString::from_vec(out.stdout), path);
        assert!(build("shell".as_ref(), None).output().is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The lookup is a lookup: a name nothing installs is not found, and the
    /// non-executable case is refused rather than run.
    #[test]
    fn a_lookup_finds_what_is_there_and_nothing_else() {
        assert!(find("gitten-no-such-tool").is_none());
        let dir = std::env::temp_dir().join(format!("gitten-path-lookup-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a temp dir");
        let plain = dir.join("gitten-not-executable");
        std::fs::write(&plain, b"#!").expect("written");
        assert!(!is_executable(&plain), "a mode without x is not a tool");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !is_executable(Path::new("/")),
            "a directory is not an executable"
        );
    }
}
