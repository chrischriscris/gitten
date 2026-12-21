//! Branch-scoped conversation storage, independent of the notes cache.
use gitten_core::{notes::NoteKind, threads::*};
use std::{
    fs,
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};
use toml::Value;
pub fn path(root: &Path, branch: &[u8], base: &str) -> Option<PathBuf> {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    (branch, base).hash(&mut hash);
    Some(
        crate::topics::gitdir(root)?
            .join("gitten/threads")
            .join(format!("{:016x}.toml", hash.finish())),
    )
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
fn roundtrip() {
    let mut host = gitten_core::host::Host::new();
    assert_eq!(host.ask, host.notes);
    assert!(crate::config::apply(&mut host, "[review]\nask=[]").is_empty());
    assert!(host.ask.is_empty());
    let t = Thread::new(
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
    let p = std::env::temp_dir().join(format!("threads-{}.toml", std::process::id()));
    save(&p, std::slice::from_ref(&t)).unwrap();
    assert_eq!(load(&p)[0].messages, t.messages);
    fs::remove_file(p).unwrap();
}
