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
use std::sync::{Arc, Mutex};
use turso_core::Value;
use turso_sdk_kit::rsapi::{TursoConnection, TursoDatabase, TursoDatabaseConfig, TursoError, TursoStatusCode};

// (Turso's own synchronous API, turso_sdk_kit: the `turso` crate above it brings a sync engine that does not build for
// 32-bit ARM, and nothing here syncs)
static DB: Mutex<Option<(Arc<TursoDatabase>, Arc<TursoConnection>)>> = Mutex::new(None);

type Conn = TursoConnection;

/// A statement run to its end, its parameters bound in order: the rows it changed
fn exec(c: &Conn, sql: &str, params: Vec<Value>) -> Result<u64, TursoError> {
    let mut st = c.prepare_single(sql)?;
    for (i, p) in params.into_iter().enumerate() {
        st.bind_positional(i + 1, p)?;
    }
    loop {
        let r = st.execute(None)?;
        match r.status {
            TursoStatusCode::Io => st.run_io()?,
            _ => return Ok(r.rows_changed),
        }
    }
}

/// A query's rows, each its first `cols` values
fn rows(c: &Conn, sql: &str, params: Vec<Value>, cols: usize) -> Result<Vec<Vec<Value>>, TursoError> {
    let mut st = c.prepare_single(sql)?;
    for (i, p) in params.into_iter().enumerate() {
        st.bind_positional(i + 1, p)?;
    }
    let mut out = vec![];
    loop {
        match st.step(None)? {
            TursoStatusCode::Row => out.push((0..cols).map(|i| st.row_value(i)).collect::<Result<Vec<_>, _>>()?),
            TursoStatusCode::Io => st.run_io()?,
            TursoStatusCode::Done => return Ok(out),
        }
    }
}

fn int(v: &Value) -> i64 {
    v.as_int().unwrap_or(0)
}

fn txt(v: &Value) -> Option<String> {
    v.to_text().map(str::to_string)
}

fn t(s: impl Into<String>) -> Value {
    Value::from_text(s.into())
}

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

/// The database opened (made the first time) at `path`
fn open_at(path: &Path) -> Result<(), String> {
    if let Some(d) = path.parent() {
        fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let db = TursoDatabase::new(TursoDatabaseConfig { path: path.to_string_lossy().to_string(), experimental_features: None, async_io: false, encryption: None, vfs: None, io: None, db_file: None });
    db.open().map_err(|e| format!("{e:?}"))?;
    let c = db.connect().map_err(|e| format!("{e:?}"))?;
    for s in SCHEMA {
        exec(&c, s, vec![]).map_err(|e| format!("{e:?}"))?;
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
    with(|c| rows(c, "PRAGMA wal_checkpoint(TRUNCATE)", vec![], 0));
    super::errs::stage(&format!("messages database: {} read in from {} logs, {} files removed", r.0, r.1, r.2));
    true
}

pub(crate) fn ready() -> bool {
    DB.lock().map(|g| g.is_some()).unwrap_or(false)
}

fn with<T>(f: impl FnOnce(&Conn) -> Result<T, TursoError>) -> Option<T> {
    let g = DB.lock().unwrap_or_else(|e| e.into_inner());
    let (_, c) = g.as_ref()?;
    f(c).ok()
}

fn text(v: Option<&str>) -> Value {
    v.map(t).unwrap_or(Value::Null)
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

fn insert(c: &Conn, space: &str, log: &str, e: &Entry, alias: Option<&str>) -> Result<u64, TursoError> {
    exec(
        c,
        "INSERT OR IGNORE INTO messages (space, log, ts, sender, target, body, file, alias, h) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        vec![
            t(space),
            t(log),
            Value::from_i64(e.ts),
            t(e.from.clone()),
            t(e.to.clone()),
            t(e.body.clone()),
            text(e.file.as_ref().map(|f| f.to_string_lossy()).as_deref()),
            text(alias),
            Value::from_i64(hash(e)),
        ],
    )
}

/// Messages that went by on the bus (the tap's, ALL MESSAGES'), kept
pub(crate) fn add_bus(space: &str, es: &[Entry]) {
    with(|c| {
        exec(c, "BEGIN", vec![])?;
        for e in es {
            insert(c, space, BUS, e, None)?;
        }
        exec(c, "COMMIT", vec![])
    });
}

/// A log read on from where it was left: its whole lines since, into the database. The number read in.
pub(crate) fn ingest(path: &Path, space: &str) -> usize {
    let Some(log) = path.file_stem().map(|s| s.to_string_lossy().to_string()) else { return 0 };
    let key = path.to_string_lossy().to_string();
    let Ok(meta) = fs::metadata(path) else { return 0 };
    let g = DB.lock().unwrap_or_else(|e| e.into_inner());
    let Some((_, c)) = g.as_ref() else { return 0 };
    let done = rows(c, "SELECT done FROM sources WHERE path = ?1", vec![t(key.clone())], 1).ok().and_then(|r| r.first().map(|r| int(&r[0]) as u64)).unwrap_or(0);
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
    let ok = (|| -> Result<(), TursoError> {
        exec(c, "BEGIN", vec![])?;
        for line in String::from_utf8_lossy(&buf[..end]).lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
            let e = Entry::from_json(&v);
            n += insert(c, space, &log, &e, v["alias"].as_str())? as usize;
        }
        exec(
            c,
            "INSERT INTO sources (path, done) VALUES (?1, ?2) ON CONFLICT (path) DO UPDATE SET done = excluded.done",
            vec![t(key.clone()), Value::from_i64((done + end as u64 + 1) as i64)],
        )?;
        exec(c, "COMMIT", vec![])?;
        Ok(())
    })();
    if ok.is_err() {
        let _ = exec(c, "ROLLBACK", vec![]);
        return 0;
    }
    n
}

fn entry(row: &[Value], space: &str) -> Entry {
    let (from, alias) = (txt(&row[1]).unwrap_or_default(), txt(&row[5]));
    if let Some(a) = &alias {
        super::set_alias(&from, a);
    }
    Entry { ts: int(&row[0]), from, to: txt(&row[2]).unwrap_or_default(), body: txt(&row[3]).unwrap_or_default(), file: txt(&row[4]).map(PathBuf::from), space: space.into() }
}

/// A log's newest `limit` messages, oldest first. None: no database.
pub(crate) fn messages(space: &str, log: &str, limit: usize) -> Option<Vec<Entry>> {
    with(|c| {
        let r = rows(
            c,
            "SELECT ts, sender, target, body, file, alias FROM messages WHERE space = ?1 AND log = ?2 ORDER BY ts DESC, id DESC LIMIT ?3",
            vec![t(space), t(log), Value::from_i64(limit as i64)],
            6,
        )?;
        Ok(r.iter().rev().map(|row| entry(row, space)).collect())
    })
}

/// What the person has written (sent from a panel, or as the user), newest first, each once: for swipe to learn
pub(crate) fn sent_texts(limit: usize) -> Vec<String> {
    with(|c| rows(c, "SELECT DISTINCT ts, body FROM messages WHERE sender LIKE 'panel.%' OR sender LIKE 'user.%' ORDER BY ts DESC LIMIT ?1", vec![Value::from_i64(limit as i64)], 2))
        .map(|r| r.iter().filter_map(|row| txt(&row[1])).collect())
        .unwrap_or_default()
}

/// The outbox (each item as save_outbox writes it). None: no database.
pub(crate) fn outbox() -> Option<Vec<serde_json::Value>> {
    with(|c| Ok(rows(c, "SELECT item FROM outbox ORDER BY n", vec![], 1)?.iter().filter_map(|r| txt(&r[0]).and_then(|j| serde_json::from_str(&j).ok())).collect()))
}

/// The outbox replaced by these. False: no database.
pub(crate) fn save_outbox(items: &[serde_json::Value]) -> bool {
    with(|c| {
        exec(c, "BEGIN", vec![])?;
        exec(c, "DELETE FROM outbox", vec![])?;
        for (i, o) in items.iter().enumerate() {
            exec(c, "INSERT INTO outbox (n, item) VALUES (?1, ?2)", vec![Value::from_i64(i as i64), t(o.to_string())])?;
        }
        exec(c, "COMMIT", vec![])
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
        for r in rows(c, "SELECT space, count(*), sum(length(body)) FROM messages GROUP BY space ORDER BY space", vec![], 3)? {
            u.spaces.push((txt(&r[0]).unwrap_or_default(), int(&r[1]), int(&r[2])));
        }
        u.bus = rows(c, "SELECT count(*) FROM messages WHERE log = ?1", vec![t(BUS)], 1)?.first().map_or(0, |r| int(&r[0]));
        u.logs = rows(c, "SELECT count(*) FROM sources", vec![], 1)?.first().map_or(0, |r| int(&r[0]));
        Ok(())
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
