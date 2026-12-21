//! Branch-scoped conversation storage, independent of the notes cache.
use gitten_core::{notes::NoteKind, threads::*};
use std::{
    fs,
    path::{Path, PathBuf},
};
use toml::Value;
/// The file a branch's conversations live in, under the git dir. The name
/// is FNV-1a of the branch and base, spelled out here rather than taken from
/// `std`'s `DefaultHasher`, whose output is allowed to change between Rust
/// releases: a toolchain upgrade must not orphan every saved conversation.
pub fn path(root: &Path, branch: &[u8], base: &str) -> Option<PathBuf> {
    Some(
        crate::topics::gitdir(root)?
            .join("gitten/threads")
            .join(format!("{:016x}.toml", key(branch, base))),
    )
}
fn key(branch: &[u8], base: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in branch.iter().chain(&[0xff]).chain(base.as_bytes()) {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}
#[test]
fn key_is_stable() {
    // Pinned: a change here moves every saved conversation's file.
    assert_eq!(key(b"feature", "main"), key(b"feature", "main"));
    assert_ne!(key(b"feature", "main"), key(b"featurem", "ain"));
    assert_eq!(key(b"", ""), 0xaf64_724c_8602_eb6e);
}
fn encode(t: &Thread) -> Value {
    let a = &t.anchor;
    let kind = match t.origin {
        Origin::You => "you",
        Origin::Ai(k) => k.short(),
    };
    let mut row = vec![
        a.path.clone(),
        kind.into(),
        a.start.to_string(),
        a.end.to_string(),
        (a.side == Side::Old).to_string(),
        (t.state == State::Resolved).to_string(),
        t.pending.to_string(),
        t.source.len().to_string(),
    ];
    row.extend(t.source.iter().cloned());
    for m in &t.messages {
        row.push(format!("{:?}", m.author));
        row.push(m.body.clone())
    }
    Value::Array(row.into_iter().map(Value::String).collect())
}
fn decode(v: &Value) -> Option<Thread> {
    let mut r = v.as_array()?.iter().map(Value::as_str);
    let mut next = || r.next().flatten();
    let path = next()?.into();
    let origin = match next()? {
        "you" => Origin::You,
        k => Origin::Ai(NoteKind::from_word(k)?),
    };
    let start = next()?.parse().ok()?;
    let end = next()?.parse().ok()?;
    let side = if next()? == "true" {
        Side::Old
    } else {
        Side::New
    };
    let state = if next()? == "true" {
        State::Resolved
    } else {
        State::Open
    };
    let pending = next()?.parse().ok()?;
    let n: usize = next()?.parse().ok()?;
    let mut source = vec![];
    for _ in 0..n {
        source.push(next()?.into())
    }
    let mut messages = vec![];
    while let Some(who) = next() {
        messages.push(Message {
            author: if who == "You" {
                Author::You
            } else {
                Author::Ai
            },
            body: next()?.into(),
        })
    }
    if messages.is_empty() {
        return None;
    }
    Some(Thread {
        anchor: Anchor {
            path,
            side,
            start,
            end,
        },
        origin,
        state,
        pending,
        source,
        messages,
        outdated: false,
    })
}
pub fn load(path: &Path) -> Vec<Thread> {
    let Some(doc) = fs::read(path)
        .ok()
        .and_then(|b| String::from_utf8_lossy(&b).parse::<Value>().ok())
    else {
        return vec![];
    };
    doc.get("threads")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(decode)
        .collect()
}
pub fn save(path: &Path, threads: &[Thread]) -> std::io::Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    fs::write(
        &tmp,
        format!(
            "threads = {}\n",
            Value::Array(threads.iter().map(encode).collect())
        ),
    )?;
    fs::rename(tmp, path)
}
#[test]
fn ask_config() {
    let mut host = gitten_core::host::Host::new();
    assert_eq!(host.ask, host.notes);
    assert!(crate::config::apply(&mut host, "[review]\nask=[]").is_empty());
    assert!(host.ask.is_empty());
    assert!(crate::config::apply(&mut host, "[review]\nask=['tool','--reply']").is_empty());
    assert_eq!(host.ask, ["tool", "--reply"]);
    let mut restored = gitten_core::host::Host::new();
    crate::config::apply(&mut restored, &crate::config::dump(&host));
    assert_eq!(restored.ask, host.ask);
}
#[test]
fn roundtrip() {
    let mut t = Thread::new(
        Anchor {
            side: Side::Old,
            path: "abc".into(),
            start: 1,
            end: 2,
        },
        Origin::You,
        "Hello\nworld".into(),
        &[],
    );
    t.messages.push(Message {
        author: Author::Ai,
        body: "Answer with \"quotes\"".into(),
    });
    t.state = State::Resolved;
    t.pending = true;
    t.source = vec!["one".into(), "two".into()];
    t.outdated = false;
    let p = std::env::temp_dir().join(format!("threads-{}.toml", std::process::id()));
    save(&p, std::slice::from_ref(&t)).unwrap();
    assert_eq!(load(&p), [t]);
    fs::remove_file(p).unwrap();
}
