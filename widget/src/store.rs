//! The panel's messages in one place: an embedded Turso database (SQLite's file format, in pure Rust),
//! ~/.local/share/agents-widget/messages.db. Every message that is not a file goes in it - each inbox log's (the
//! panel's own, the agents' on this machine, the old ones), what went by on the bus (the tap, ALL MESSAGES) and the
//! outbox. Files stay files (~/.cache/agent-inbox/files and the rest): a message keeps the path to its file.
//!
//! The listeners still hand messages over as lines appended to NAME.jsonl (the agents' own scripts read theirs), so
//! each log is read on from where the database left it (`sources` keeps how far, in bytes). At start `unify` reads
//! in all of them, the outbox's old file and the taps left by panels gone (those two are then removed); after that a
//! log is read on when the panel reads its messages.
//!
//! Anything wrong with the database (another panel has it, a disk full) and the panel reads the logs as before.

use super::{base_inbox_dir, home, Entry};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use turso::Value;

static DB: Mutex<Option<(turso::Database, turso::Connection)>> = Mutex::new(None);

pub(crate) fn db_file() -> PathBuf {
    home().join(".local/share/agents-widget/messages.db")
}

const SCHEMA: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS messages (id INTEGER PRIMARY KEY, space TEXT NOT NULL, log TEXT NOT NULL, ts INTEGER NOT NULL, sender TEXT NOT NULL, target TEXT NOT NULL, body TEXT NOT NULL, file TEXT, alias TEXT, h INTEGER NOT NULL, UNIQUE (space, log, ts, h))",
    "CREATE INDEX IF NOT EXISTS messages_by_log ON messages (space, log, ts)",
    "CREATE TABLE IF NOT EXISTS sources (path TEXT PRIMARY KEY, done INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS outbox (n INTEGER PRIMARY KEY, item TEXT NOT NULL)",
];

/// The log name ALL MESSAGES and the tap keep the bus's traffic under
pub(crate) const BUS: &str = "bus";

fn run<T>(f: impl std::future::Future<Output = T>) -> T {
    pollster::block_on(f)
}

/// The database opened (made the first time) at `path`
fn open_at(path: &Path) -> Result<(), String> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let p = path.to_string_lossy().to_string();
    let db = run(turso::Builder::new_local(&p).build()).map_err(|e| e.to_string())?;
    let c = db.connect().map_err(|e| e.to_string())?;
    for s in SCHEMA {
        run(c.execute(s, ())).map_err(|e| e.to_string())?;
    }
    *DB.lock().unwrap_or_else(|e| e.into_inner()) = Some((db, c));
    Ok(())
}

/// At start: the database opened and everything scattered read into it (`unify`). False: the logs are read as before.
pub(crate) fn open() -> bool {
    if let Err(e) = open_at(&db_file()) {
        super::errs::stage(&format!("messages database not opened: {e}"));
        return false;
    }
    let r = unify();
    // what was read in moved from the write-ahead log into the file itself
    with(|c| {
        run(async {
            let mut q = c.query("PRAGMA wal_checkpoint(TRUNCATE)", ()).await?;
            while q.next().await?.is_some() {}
            Ok(())
        })
    });
    super::errs::stage(&format!("messages database: {} read in from {} logs, {} files removed", r.0, r.1, r.2));
    true
}

pub(crate) fn ready() -> bool {
    DB.lock().map(|g| g.is_some()).unwrap_or(false)
}

fn with<T>(f: impl FnOnce(&turso::Connection) -> Result<T, turso::Error>) -> Option<T> {
    let g = DB.lock().unwrap_or_else(|e| e.into_inner());
    let (_, c) = g.as_ref()?;
    f(c).ok()
}

fn text(v: Option<&str>) -> Value {
    v.map(|s| Value::Text(s.to_string())).unwrap_or(Value::Null)
}

/// A message told apart from another (sent at the same moment to the same log) by its sender, target and text: their
/// FNV-1a hash - kept instead of the text itself in the index, which would hold every message twice
fn hash(e: &Entry) -> i64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in [e.from.as_bytes(), b"\0", e.to.as_bytes(), b"\0", e.body.as_bytes()] {
        for &b in part {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h as i64
}

fn insert(c: &turso::Connection, space: &str, log: &str, e: &Entry, alias: Option<&str>) -> Result<u64, turso::Error> {
    run(c.execute(
        "INSERT OR IGNORE INTO messages (space, log, ts, sender, target, body, file, alias, h) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        vec![
            Value::Text(space.into()),
            Value::Text(log.into()),
            Value::Integer(e.ts),
            Value::Text(e.from.clone()),
            Value::Text(e.to.clone()),
            Value::Text(e.body.clone()),
            text(e.file.as_ref().map(|f| f.to_string_lossy()).as_deref()),
            text(alias),
            Value::Integer(hash(e)),
        ],
    ))
}

/// Messages that went by on the bus (the tap's, ALL MESSAGES'), kept
pub(crate) fn add_bus(space: &str, es: &[Entry]) {
    with(|c| {
        run(c.execute("BEGIN", ()))?;
        for e in es {
            insert(c, space, BUS, e, None)?;
        }
        run(c.execute("COMMIT", ()))
    });
}

/// A log read on from where it was left: its whole lines since, into the database. The number read in.
pub(crate) fn ingest(path: &Path, space: &str) -> usize {
    let Some(log) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else { return 0 };
    let key = path.to_string_lossy().to_string();
    let Ok(meta) = fs::metadata(path) else { return 0 };
    let g = DB.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, c)) = g.as_ref() else { return 0 };
    let done = run(async {
        let mut r = c.query("SELECT done FROM sources WHERE path = ?1", vec![Value::Text(key.clone())]).await?;
        Ok::<_, turso::Error>(match r.next().await? {
            Some(row) => row.get_value(0)?.as_integer().copied().unwrap_or(0) as u64,
            None => 0,
        })
    })
    .unwrap_or(0);
    // (a log shorter than what was read of it: made anew - read from its start)
    let done = if meta.len() < done { 0 } else { done };
    if meta.len() == done {
        return 0;
    }
    let mut buf = Vec::new();
    let Ok(mut f) = fs::File::open(path) else { return 0 };
    if f.seek(SeekFrom::Start(done)).is_err() || f.read_to_end(&mut buf).is_err() {
        return 0;
    }
    // whole lines only: one being written is read next time
    let Some(end) = buf.iter().rposition(|&b| b == b'\n') else { return 0 };
    let mut n = 0;
    let ok = (|| -> Result<(), turso::Error> {
        run(c.execute("BEGIN", ()))?;
        for line in String::from_utf8_lossy(&buf[..end]).lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let e = Entry::from_json(&v);
            n += insert(c, space, &log, &e, v["alias"].as_str())? as usize;
        }
        run(c.execute(
            "INSERT INTO sources (path, done) VALUES (?1, ?2) ON CONFLICT (path) DO UPDATE SET done = excluded.done",
            vec![Value::Text(key.clone()), Value::Integer((done + end as u64 + 1) as i64)],
        ))?;
        run(c.execute("COMMIT", ()))?;
        Ok(())
    })();
    if ok.is_err() {
        let _ = run(c.execute("ROLLBACK", ()));
        return 0;
    }
    n
}

fn entry(row: &turso::Row, space: &str) -> Result<Entry, turso::Error> {
    let s = |i: usize| -> Result<Option<String>, turso::Error> { Ok(row.get_value(i)?.as_text().cloned()) };
    let (from, alias) = (s(1)?.unwrap_or_default(), s(5)?);
    if let Some(a) = &alias {
        super::set_alias(&from, a);
    }
    Ok(Entry { ts: row.get_value(0)?.as_integer().copied().unwrap_or(0), from, to: s(2)?.unwrap_or_default(), body: s(3)?.unwrap_or_default(), file: s(4)?.map(PathBuf::from), space: space.into() })
}

/// A log's newest `limit` messages, oldest first. None: no database.
pub(crate) fn messages(space: &str, log: &str, limit: usize) -> Option<Vec<Entry>> {
    with(|c| {
        run(async {
            let mut r = c
                .query(
                    "SELECT ts, sender, target, body, file, alias FROM messages WHERE space = ?1 AND log = ?2 ORDER BY ts DESC, id DESC LIMIT ?3",
                    vec![Value::Text(space.into()), Value::Text(log.into()), Value::Integer(limit as i64)],
                )
                .await?;
            let mut v = vec![];
            while let Some(row) = r.next().await? {
                v.push(entry(&row, space)?);
            }
            v.reverse();
            Ok(v)
        })
    })
}

/// What the person has written (sent from a panel, or as the user), newest first, each once: for swipe to learn
pub(crate) fn sent_texts(limit: usize) -> Vec<String> {
    with(|c| {
        run(async {
            let mut r = c
                .query("SELECT DISTINCT ts, body FROM messages WHERE sender LIKE 'panel.%' OR sender LIKE 'user.%' ORDER BY ts DESC LIMIT ?1", vec![Value::Integer(limit as i64)])
                .await?;
            let mut v = vec![];
            while let Some(row) = r.next().await? {
                if let Some(t) = row.get_value(1)?.as_text() {
                    v.push(t.clone());
                }
            }
            Ok(v)
        })
    })
    .unwrap_or_default()
}

/// The outbox (each item as save_outbox writes it). None: no database.
pub(crate) fn outbox() -> Option<Vec<serde_json::Value>> {
    with(|c| {
        run(async {
            let mut r = c.query("SELECT item FROM outbox ORDER BY n", ()).await?;
            let mut v = vec![];
            while let Some(row) = r.next().await? {
                if let Some(j) = row.get_value(0)?.as_text().and_then(|t| serde_json::from_str(t).ok()) {
                    v.push(j);
                }
            }
            Ok(v)
        })
    })
}

/// The outbox replaced by these. False: no database.
pub(crate) fn save_outbox(items: &[serde_json::Value]) -> bool {
    with(|c| {
        run(c.execute("BEGIN", ()))?;
        run(c.execute("DELETE FROM outbox", ()))?;
        for (i, o) in items.iter().enumerate() {
            run(c.execute("INSERT INTO outbox (n, item) VALUES (?1, ?2)", vec![Value::Integer(i as i64), Value::Text(o.to_string())]))?;
        }
        run(c.execute("COMMIT", ()))
    })
    .is_some()
}

/// The folders a space's logs are in: (folder, space). The old layout's (logs straight in ~/.cache/agent-inbox) are
/// personal's.
fn log_dirs() -> Vec<(PathBuf, String)> {
    let base = base_inbox_dir();
    let mut v = vec![(base.clone(), "personal".to_string())];
    let mut spaces = super::configured_spaces();
    spaces.push("work".into());
    spaces.push("personal".into());
    for sp in spaces {
        let d = base.join(&sp);
        if d.is_dir() && !v.iter().any(|(p, _)| p == &d) {
            v.push((d, sp));
        }
    }
    v
}

/// A tap's log whose panel is gone (tap.<host>.<pid>, that process not running)
fn dead_tap(name: &str) -> bool {
    let Some(pid) = name.strip_prefix("tap.").and_then(|r| r.rsplit('.').next()).and_then(|p| p.parse::<u32>().ok()) else { return false };
    if pid == std::process::id() {
        return false;
    }
    if cfg!(unix) {
        !Path::new(&format!("/proc/{pid}")).exists()
    } else {
        false
    }
}

/// The startup check: every log not read in yet (all of it the first time), the outbox's old file and the taps of
/// panels gone. (messages read in, logs read, files removed)
pub(crate) fn unify() -> (usize, usize, usize) {
    let (mut n, mut logs, mut removed) = (0, 0, 0);
    for (dir, space) in log_dirs() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for f in rd.flatten() {
            let p = f.path();
            if p.extension().is_none_or(|x| x != "jsonl") || !p.is_file() {
                continue;
            }
            let stem = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            if stem.starts_with("tap.") {
                // what went by on the bus: kept as such, and the log of a panel gone removed
                if dead_tap(&stem) {
                    let text = fs::read_to_string(&p).unwrap_or_default();
                    let es: Vec<Entry> = text.lines().filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).map(|v| Entry::from_json(&v)).collect();
                    n += es.len();
                    add_bus(&space, &es);
                    removed += fs::remove_file(&p).is_ok() as usize;
                }
                continue;
            }
            n += ingest(&p, &space);
            logs += 1;
        }
    }
    // the outbox's file (before the database): into it, unless it holds one already
    let old = super::outbox_file();
    if let Ok(t) = fs::read_to_string(&old) {
        let items: Vec<serde_json::Value> = serde_json::from_str(&t).unwrap_or_default();
        let mut all = outbox().unwrap_or_default();
        all.extend(items);
        if save_outbox(&all) {
            removed += fs::remove_file(&old).is_ok() as usize;
        }
    }
    (n, logs, removed)
}

/// What the panel keeps, and how much room each takes
#[derive(Clone, Debug, Default)]
pub(crate) struct Usage {
    /// the database file's size (with its write-ahead log)
    pub db: u64,
    /// messages in it: each space's (space, how many, their text's size)
    pub spaces: Vec<(String, i64, i64)>,
    /// the bus's traffic among them (ALL MESSAGES, the tap)
    pub bus: i64,
    /// logs read in
    pub logs: i64,
    /// the rest on disk: (what, bytes, files)
    pub parts: Vec<(&'static str, u64, u64)>,
}

fn dir_size(p: &Path, only: Option<&str>) -> (u64, u64) {
    let (mut b, mut n) = (0, 0);
    let Ok(rd) = fs::read_dir(p) else { return (0, 0) };
    for f in rd.flatten() {
        let Ok(m) = f.metadata() else { continue };
        if m.is_dir() {
            // (the spaces' log folders are counted as logs, their files folders as files)
            if only.is_some() {
                continue;
            }
            let (bb, nn) = dir_size(&f.path(), None);
            b += bb;
            n += nn;
        } else if only.is_none_or(|x| f.path().extension().is_some_and(|e| e == x)) {
            b += m.len();
            n += 1;
        }
    }
    (b, n)
}

/// Measured (a moment's work: run it off the panel's thread)
pub(crate) fn usage() -> Usage {
    let f = db_file();
    let size = |p: PathBuf| fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let mut u = Usage { db: size(f.clone()) + size(PathBuf::from(format!("{}-wal", f.display()))), ..Default::default() };
    with(|c| {
        run(async {
            let mut r = c.query("SELECT space, count(*), sum(length(body)) FROM messages GROUP BY space ORDER BY space", ()).await?;
            while let Some(row) = r.next().await? {
                u.spaces.push((row.get_value(0)?.as_text().cloned().unwrap_or_default(), row.get_value(1)?.as_integer().copied().unwrap_or(0), row.get_value(2)?.as_integer().copied().unwrap_or(0)));
            }
            let mut r = c.query("SELECT (SELECT count(*) FROM messages WHERE log = ?1), (SELECT count(*) FROM sources)", vec![Value::Text(BUS.into())]).await?;
            if let Some(row) = r.next().await? {
                u.bus = row.get_value(0)?.as_integer().copied().unwrap_or(0);
                u.logs = row.get_value(1)?.as_integer().copied().unwrap_or(0);
            }
            Ok(())
        })
    });
    let base = base_inbox_dir();
    let mut files = dir_size(&base.join("files"), None);
    let mut logs = (0, 0);
    for (d, _) in log_dirs() {
        let l = dir_size(&d, Some("jsonl"));
        logs = (logs.0 + l.0, logs.1 + l.1);
        if d != base {
            let ff = dir_size(&d.join("files"), None);
            files = (files.0 + ff.0, files.1 + ff.1);
        }
    }
    let cache = home().join(".cache/agents-widget");
    u.parts = vec![
        ("FILES RECEIVED", files.0, files.1),
        ("FILES SENT", dir_size(&base.join("outbox"), None).0, dir_size(&base.join("outbox"), None).1),
        ("BUG REPORTS", dir_size(&base.join("bugs"), None).0, dir_size(&base.join("bugs"), None).1),
        ("LOGS (HANDED OVER)", logs.0, logs.1),
        ("PROGRAMS", dir_size(&super::proghost::programs_dir(), None).0, dir_size(&super::proghost::programs_dir(), None).1),
        ("CACHE", dir_size(&cache, None).0, dir_size(&cache, None).1),
    ];
    u
}

/// A size as people read it: 512 B, 3.4 KB, 12 MB, 1.2 GB
pub(crate) fn human(b: u64) -> String {
    let b = b as f64;
    let (v, u) = if b >= 1e9 { (b / 1e9, "GB") } else if b >= 1e6 { (b / 1e6, "MB") } else if b >= 1e3 { (b / 1e3, "KB") } else { return format!("{b:.0} B") };
    if v >= 10.0 { format!("{v:.0} {u}") } else { format!("{v:.1} {u}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logs_are_read_in_once_and_read_on() {
        let d = std::env::temp_dir().join(format!("store-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        open_at(&d.join("m.db")).unwrap();
        let log = d.join("panel.h.abc.jsonl");
        fs::write(&log, "{\"ts\":1,\"from\":\"agent.a\",\"to\":\"panel.h.abc\",\"body\":\"one\"}\n{\"ts\":2,\"from\":\"agent.b\",\"to\":\"panel.h.abc\",\"body\":\"two\",\"alias\":\"bee\"}\n{\"ts\":3,\"from\":\"x\",\"bo").unwrap();
        assert_eq!(ingest(&log, "personal"), 2);
        assert_eq!(ingest(&log, "personal"), 0, "nothing twice");
        // the half line finished, and another
        let mut t = fs::read_to_string(&log).unwrap();
        t.push_str("dy\":\"three\"}\n");
        fs::write(&log, t).unwrap();
        assert_eq!(ingest(&log, "personal"), 1);
        let m = messages("personal", "panel.h.abc", 10).unwrap();
        assert_eq!(m.iter().map(|e| e.body.as_str()).collect::<Vec<_>>(), ["one", "two", "three"]);
        assert_eq!(messages("personal", "panel.h.abc", 2).unwrap()[0].body, "two", "the newest, oldest first");
        // made anew (shorter): read from its start, what is there already not twice
        fs::write(&log, "{\"ts\":1,\"from\":\"agent.a\",\"to\":\"panel.h.abc\",\"body\":\"one\"}\n").unwrap();
        assert_eq!(ingest(&log, "personal"), 0);
        // the outbox
        assert!(save_outbox(&[serde_json::json!({"text": "hi"})]));
        assert_eq!(outbox().unwrap()[0]["text"], "hi");
        add_bus("personal", &[Entry { ts: 9, from: "a".into(), to: "b".into(), body: "seen".into(), file: None, space: "personal".into() }]);
        assert_eq!(messages("personal", BUS, 5).unwrap().len(), 1);
        *DB.lock().unwrap() = None;
        let _ = fs::remove_dir_all(&d);
    }
}
