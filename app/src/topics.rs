//! Run the configured reading guide outside the UI thread.
use gitten_core::topics::{parse, Topic};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

type Answer = Result<Vec<Topic>, String>;
const TIMEOUT: Duration = Duration::from_secs(180);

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
    let (program, args) = argv
        .split_first()
        .ok_or("No topics command in gitten.toml")?;
    let cache = cache_dir.map(|dir| dir.join(format!("topics-{fingerprint:016x}.txt")));
    if let Some(answer) = cache
        .as_ref()
        .and_then(|p| fs::read(p).ok())
        .and_then(|b| parse(&String::from_utf8_lossy(&b)).ok())
    {
        return Ok(answer);
    }
    let mut child = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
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
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(20)),
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(other
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "Topics command timed out".into()));
            }
        }
    };
    let receive = |pipe: std::sync::mpsc::Receiver<std::io::Result<Vec<u8>>>| {
        pipe.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| "Topics command timed out")?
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
    let topics = parse(&String::from_utf8_lossy(&raw))?;
    if let (Some(dir), Some(path)) = (cache_dir, cache) {
        let _ = fs::create_dir_all(dir);
        let _ = fs::write(path, raw);
    }
    Ok(topics)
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
