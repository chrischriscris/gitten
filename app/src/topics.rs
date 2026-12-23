//! Run the configured reading guide outside the UI thread.
use gitten_core::topics::{parse, Topic};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

type Answer = Result<Vec<Topic>, String>;
const TIMEOUT: Duration = Duration::from_secs(180);

/// The repository's git dir, for a cache beside the worktree — the dir
/// `<git-dir>/gitten/topics/` and `<git-dir>/gitten/notes/` both live in.
pub fn gitdir(root: &Path) -> Option<std::path::PathBuf> {
    gitten_git::watch_targets(root).map(|t| t.gitdir)
}

/// The working tree to run a configured command in: the checkout's own
/// worktree, or `root` where git answers nothing (a bare repository).
pub fn worktree(root: &Path) -> std::path::PathBuf {
    gitten_git::watch_targets(root)
        .and_then(|t| t.worktree)
        .unwrap_or_else(|| root.to_path_buf())
}

pub fn for_repo(root: &Path, argv: &[String], prompt: &str, fingerprint: u64) -> Answer {
    let targets = gitten_git::watch_targets(root);
    let cache = targets.as_ref().map(|t| t.gitdir.join("gitten/topics"));
    let cwd = targets
        .as_ref()
        .and_then(|t| t.worktree.as_deref())
        .unwrap_or(root);
    run(argv, prompt, cache.as_deref(), fingerprint, cwd, TIMEOUT)
}

/// For callers already running in the working tree.
pub fn generate(
    argv: &[String],
    prompt: &str,
    cache_dir: Option<&Path>,
    fingerprint: u64,
) -> Answer {
    run(
        argv,
        prompt,
        cache_dir,
        fingerprint,
        Path::new("."),
        TIMEOUT,
    )
}

fn read_pipe(
    mut pipe: impl Read + Send + 'static,
) -> std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>> {
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut data = Vec::new();
        let _ = tx.send(pipe.read_to_end(&mut data).map(|_| data));
    });
    rx
}

fn run(
    argv: &[String],
    prompt: &str,
    cache_dir: Option<&Path>,
    fingerprint: u64,
    cwd: &Path,
    timeout: Duration,
) -> Answer {
    argv.split_first()
        .ok_or("No topics command in gitten.toml")?;
    let cache = cache_dir.map(|dir| dir.join(format!("topics-{fingerprint:016x}.txt")));
    if let Some(answer) = cache
        .as_ref()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| parse(&String::from_utf8_lossy(&b)).ok())
    {
        return Ok(answer);
    }
    let raw = spawn_text(argv, prompt, cwd, timeout, "Topics command")?;
    let topics = parse(&raw)?;
    if let (Some(dir), Some(path)) = (cache_dir, cache) {
        let _ = fs::create_dir_all(dir);
        let _ = fs::write(path, raw);
    }
    Ok(topics)
}

/// Runs `argv` with `prompt` on its stdin and returns its stdout as text —
/// the one door every configured AI command goes through (the reading
/// guide here, the review notes and the commit message beside it), so a
/// timeout, a hang and a failure sentence are spelled once. `label` names
/// the command in its timeout ("Topics command timed out"); a non-zero
/// exit answers `status · last stderr line`, trimmed, which is the part
/// of a failure a person can act on.
pub fn spawn_text(
    argv: &[String],
    prompt: &str,
    cwd: &Path,
    timeout: Duration,
    label: &str,
) -> Result<String, String> {
    spawn_cancelable(
        argv,
        prompt,
        cwd,
        timeout,
        label,
        &std::sync::atomic::AtomicBool::new(false),
    )
}
pub fn spawn_cancelable(
    argv: &[String],
    prompt: &str,
    cwd: &Path,
    timeout: Duration,
    label: &str,
    stop: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    let (program, args) = argv.split_first().ok_or("No command configured")?;
    let mut child = gitten_git::programs::command_like_shell(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => format!("{program} not found"),
            _ => format!("{program}: {e}"),
        })?;
    // Drain both pipes while writing so a full pipe cannot stall the timeout.
    let deadline = Instant::now() + timeout;
    let stdout = read_pipe(child.stdout.take().unwrap());
    let stderr = read_pipe(child.stderr.take().unwrap());
    let mut input = child.stdin.take().unwrap();
    let prompt = prompt.to_owned();
    thread::spawn(move || {
        let _ = input.write_all(prompt.as_bytes());
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None)
                if !stop.load(std::sync::atomic::Ordering::Relaxed)
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(20))
            }
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(other
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| format!("{label} timed out")));
            }
        }
    };
    let receive = |pipe: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>| {
        pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| format!("{label} timed out"))?
            .map_err(|e| e.to_string())
    };
    if !status.success() {
        let err = receive(stderr)?;
        let text = String::from_utf8_lossy(&err);
        let last: String = text
            .trim()
            .lines()
            .last()
            .unwrap_or("")
            .chars()
            .take(160)
            .collect();
        return Err(if last.is_empty() {
            status.to_string()
        } else {
            format!("{status} · {last}")
        });
    }
    let raw = receive(stdout)?;
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

/// Where a cached answer lives: `dir`'s `prefix-{fingerprint:016x}.txt`.
/// One spelling for the topics cache and the notes cache beside it.
pub fn cache_file(dir: &Path, prefix: &str, fingerprint: u64) -> std::path::PathBuf {
    dir.join(format!("{prefix}-{fingerprint:016x}.txt"))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn shell(script: &str) -> Vec<String> {
        ["sh", "-c", script].map(String::from).into()
    }
    #[test]
    fn cache_and_errors() {
        let dir = std::env::temp_dir().join(format!("gitten-topics-{}", std::process::id()));
        let args = shell("cat >/dev/null; printf '## A\\nwhy: x\\na.rs\\n'");
        let topics = generate(&args, "diff", Some(&dir), 1).unwrap();
        assert_eq!(topics[0].paths, ["a.rs"]);
        let bad = shell("echo first >&2; echo last >&2; exit 1");
        assert_eq!(generate(&bad, "", Some(&dir), 1).unwrap(), topics);
        assert_eq!(
            generate(&bad, "", Some(&dir), 2).unwrap_err(),
            "exit status: 1 · last"
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn timeout() {
        assert!(run(
            &shell("exec sleep 5"),
            "",
            None,
            0,
            Path::new("."),
            Duration::from_millis(40)
        )
        .unwrap_err()
        .contains("timed out"));
    }
}
