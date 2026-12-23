//! The bus in a page: made up. The agents of the demo (`demo` in main.rs) talk on a timer, answer what is sent to
//! them, and send files - a forecast program, a database program, a 3D model, a PDF - kept in the page's files
//! (/demo, packed in by web/build.sh). The same calls as winbus.rs: the panel does not know the difference.

use std::ffi::OsStr;
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, Output};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::*;

/// The panel in the demo
const ME: &str = "panel.laptop";

struct Bus {
    tx: Option<Sender<Msg>>,
    t0: Instant,
    /// what is still to come: (when, from, body, file)
    due: Vec<(Duration, String, String, Option<PathBuf>)>,
    /// ALL MESSAGES open: each message also goes by there
    tapped: bool,
    /// QA reports filed, as bugs.py keeps them
    bugs: Vec<serde_json::Value>,
    /// the last 100 sent, as agents.recent keeps them
    recent: Vec<Entry>,
    /// how many answers each agent gave: the next is its next line
    said: std::collections::HashMap<String, usize>,
}

static BUS: Mutex<Option<Bus>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Bus) -> R) -> Option<R> {
    BUS.lock().ok().and_then(|mut b| b.as_mut().map(f))
}

const QWEN: &str = "agent.claude.node1.qwen4-port";
const RENDER: &str = "agent.codex.node2.render-farm";
const SITE: &str = "agent.agy.node3.website";
const BACKUP: &str = "agent.claude.node4.backup-audit";
const SELF: &str = "agent.claude.laptop.agentbus";

fn demo_file(name: &str) -> Option<PathBuf> {
    let p = PathBuf::from("/demo").join(name);
    p.is_file().then_some(p)
}

/// The conversation as it goes on after the page opens (seconds)
fn script() -> Vec<(Duration, String, String, Option<PathBuf>)> {
    let s = |at: f64, from: &str, body: &str, file: Option<&str>| (Duration::from_secs_f64(at), from.to_string(), body.to_string(), file.and_then(demo_file));
    vec![
        s(3.0, SELF, "Welcome aboard. This is **agentbus**: the real panel, compiled to WebAssembly and running in your browser on a made-up bus. Nothing here leaves the page.\n\nPick someone on the left and type to them. Open a message to read it in full. Programs that agents send run right here - press one.", None),
        s(9.0, RENDER, "Shot 12 rendered: 240 frames in 3 min 12 s. The hero prop for shot 13, as the printer would see it:", Some("hero-prop.stl")),
        s(16.0, SELF, "You asked for a forecast you can play with: here it is as a **program for your panel**. Press it to run it (the panel asks first). Drag the surface to turn it.", Some("forecast.lcars.ts")),
        s(24.0, SITE, "Docs preview deployed. Lighthouse: **98** performance, **100** accessibility, best practices and SEO.", None),
        s(31.0, SELF, "And a bigger one: **SQLite**, compiled to WebAssembly, inside a program inside the panel - itself WebAssembly. Query it, change it; it keeps its database in the program's own folder.", Some("crew-database.lcars")),
        s(40.0, BACKUP, "Nightly backup verified: 1.2 TB, 0 errors. The report:", Some("backup-report.pdf")),
        s(52.0, QWEN, "Benchmark rerun on node2's card: same numbers within 2%. Merging.", None),
    ]
}

/// What each agent answers, in turn
fn answers(agent: &str) -> &'static [&'static str] {
    match agent {
        QWEN => &["On it - I'll post the numbers when the run finishes.", "Pushed to the branch `fix-rope-precision`. CI is green.", "Benchmarking against the old build now: 2 minutes."],
        RENDER => &["Queued. 18 shots ahead of it, about 40 minutes.", "The card is at 71 °C, 98% busy. Fine.", "Done: the frames are on the share under /renders/shot12."],
        SITE => &["Merged and deployed to the preview.", "Broken links: 0. Images missing alt text: 2 (fixing).", "The build takes 48 s now, down from 2 min."],
        BACKUP => &["Restore test passed: 200 random files, every checksum matches.", "Disk at 61%. Nothing to do this month.", "Snapshots: 30 daily, 12 monthly."],
        SELF => &["This page is the real panel: the same Rust as the desktop and the phone, drawn by Cairo, here compiled to WebAssembly. Only the bus is made up.", "Try the menu (MENU, or OPT on a narrow screen): themes, the scale, NARRATE.", "Everything an agent sends lands here: Markdown, pictures, PDFs, 3D models and programs."],
        _ => &["(it is offline: the message waits in its inbox until it is back)"],
    }
}

/// The page starts the bus
pub(crate) fn start(tx: Sender<Msg>) {
    if let Ok(mut b) = BUS.lock() {
        *b = Some(Bus { tx: Some(tx), t0: Instant::now(), due: script(), tapped: false, recent: Vec::new(), bugs: Vec::new(), said: Default::default() });
    }
}

/// A line of the panel's inbox file, as the bus's listener writes it (the panel reads its conversations from there)
fn log(rec: &serde_json::Value) {
    use std::io::Write;
    let dir = inbox_dir("personal");
    let _ = fs::create_dir_all(&dir);
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir.join(format!("{ME}.jsonl"))) {
        let _ = writeln!(f, "{rec}");
    }
}

/// ALL MESSAGES: the last 100 sent on the made-up bus
pub(crate) fn recent() -> Vec<Entry> {
    with(|b| b.recent.iter().map(|e| Entry { ts: e.ts, from: e.from.clone(), to: e.to.clone(), body: e.body.clone(), file: e.file.clone(), space: e.space.clone() }).collect()).unwrap_or_default()
}

/// The demo's conversation so far (`demo`), written as if it had come over the bus (and kept as gone by)
pub(crate) fn seed(msgs: &[Entry]) {
    with(|b| b.recent = msgs.iter().map(|e| Entry { ts: e.ts, from: e.from.clone(), to: e.to.clone(), body: e.body.clone(), file: e.file.clone(), space: e.space.clone() }).collect());
    for e in msgs {
        let mut rec = serde_json::json!({"ts": e.ts, "from": e.from, "to": e.to, "kind": "text", "body": e.body});
        if let Some(f) = &e.file {
            rec["file"] = serde_json::json!(f);
        }
        log(&rec);
    }
}

fn deliver(b: &mut Bus, from: &str, to: &str, body: &str, file: Option<PathBuf>) {
    let mut e = Entry { ts: now_secs() as i64, from: from.into(), to: to.into(), body: body.into(), file, space: "personal".into() };
    if to == ME {
        let mut rec = serde_json::json!({"ts": e.ts, "from": e.from, "to": e.to, "kind": "text", "body": e.body});
        if let Some(f) = &e.file {
            // kept as the bus's listener keeps a file: files/<ts>-<sha256's start>-<name>
            let name = f.file_name().unwrap_or_default().to_string_lossy().to_string();
            let kept = fs::read(f).ok().and_then(|bytes| {
                use sha2::{Digest, Sha256};
                let h: String = Sha256::digest(&bytes).iter().take(4).map(|b| format!("{b:02x}")).collect();
                let dir = inbox_dir("personal").join("files");
                let _ = fs::create_dir_all(&dir);
                let p = dir.join(format!("{}-{h}-{name}", e.ts));
                fs::write(&p, &bytes).ok().map(|_| p)
            });
            rec["kind"] = serde_json::json!(format!("file:{name}"));
            rec["file"] = serde_json::json!(kept.as_ref().unwrap_or(f));
            if kept.is_some() {
                e.file = kept;
            }
        }
        log(&rec);
    }
    b.recent.push(Entry { ts: e.ts, from: e.from.clone(), to: e.to.clone(), body: e.body.clone(), file: e.file.clone(), space: e.space.clone() });
    let over = b.recent.len().saturating_sub(100);
    b.recent.drain(..over);
    if let Some(tx) = &b.tx {
        if b.tapped {
            let _ = tx.send(Msg::Traffic(Entry { ts: e.ts, from: e.from.clone(), to: e.to.clone(), body: e.body.clone(), file: e.file.clone(), space: e.space.clone() }));
        }
        if to == ME {
            let _ = tx.send(Msg::Reply(e));
        }
    }
}

/// A turn: what is due arrives
pub(crate) fn tick() {
    with(|b| {
        let now = b.t0.elapsed();
        let (ready, later): (Vec<_>, Vec<_>) = std::mem::take(&mut b.due).into_iter().partition(|d| d.0 <= now);
        b.due = later;
        for (_, from, body, file) in ready {
            deliver(b, &from, ME, &body, file);
        }
    });
}

/// Milliseconds to the next message, if one is coming
pub(crate) fn next_ms() -> Option<f64> {
    with(|b| {
        let now = b.t0.elapsed();
        b.due.iter().map(|d| d.0.saturating_sub(now).as_secs_f64() * 1000.0).fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.min(x))))
    })
    .flatten()
}

pub(crate) fn busy() -> bool {
    next_ms().is_some_and(|ms| ms <= 0.0)
}

pub(crate) fn register(_: &str) -> String {
    ME.into()
}

pub(crate) struct Poller;

impl Poller {
    pub(crate) fn stop(self) {
        with(|b| b.tapped = false);
    }
}

pub(crate) fn tap(_: &str) -> Option<Poller> {
    with(|b| b.tapped = true);
    Some(Poller)
}

pub(crate) fn unregister() {}

pub(crate) fn rekeep() {}

pub(crate) fn realias(_: &str, _: &str, _: &str) {}

/// An AMQP topic pattern (* one word, # any words) against a name
fn matches(pattern: &[&str], name: &[&str]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((&"#", rest)) => (0..=name.len()).any(|i| matches(rest, &name[i..])),
        Some((p, rest)) => name.split_first().is_some_and(|(n, more)| (*p == "*" || p == n) && matches(rest, more)),
    }
}

pub(crate) fn publish(space: &str, pattern: &str, what: &OsStr, from: &str) -> Output {
    publish_as(space, pattern, what, from, None)
}

/// Sent to the made-up agents the pattern reaches: each answers in a moment
pub(crate) fn publish_as(_: &str, pattern: &str, what: &OsStr, from: &str, _: Option<&str>) -> Output {
    let done = |ok: bool, out: String, err: String| Output { status: ExitStatus::from_raw(if ok { 0 } else { 256 }), stdout: out.into_bytes(), stderr: err.into_bytes() };
    let names = [SELF, QWEN, RENDER, SITE, BACKUP, "agent.claude.node2.docs-writer"];
    let words: Vec<&str> = pattern.split('.').collect();
    let mut to: Vec<&str> = names.iter().copied().filter(|n| matches(&words, &n.split('.').collect::<Vec<_>>())).collect();
    if to.is_empty() {
        // a v1 name: its last word the agent's name
        if let Some(last) = words.last() {
            to = names.iter().copied().filter(|n| n.ends_with(&format!(".{last}"))).collect();
        }
    }
    let path = std::path::Path::new(what);
    let text = if path.is_file() { format!("(file {})", path.file_name().unwrap_or_default().to_string_lossy()) } else { what.to_string_lossy().into_owned() };
    with(|b| {
        if b.tapped {
            deliver(b, from, pattern, &text, None);
        }
        let at = b.t0.elapsed();
        for (i, n) in to.iter().enumerate() {
            let k = b.said.entry(n.to_string()).or_insert(0);
            let pool = answers(n);
            let line = pool[*k % pool.len()];
            *k += 1;
            if n.ends_with("docs-writer") {
                continue; // offline: it never answers
            }
            b.due.push((at + Duration::from_millis(1200 + 700 * i as u64), n.to_string(), line.to_string(), None));
        }
    });
    if to.is_empty() {
        done(false, String::new(), format!("no registered inbox matches {pattern}"))
    } else {
        done(true, to.iter().map(|n| format!("sent to {n}")).collect::<Vec<_>>().join("\n"), String::new())
    }
}

pub(crate) fn file_bug(_: &str, target: &str, text: &str, files: &[PathBuf], from: &str) -> Result<String, String> {
    let id = format!("bug-{}-{:04x}", now_secs(), with(|b| b.bugs.len()).unwrap_or(0));
    let rec = serde_json::json!({"id": id, "to": target, "from": from, "text": text, "status": "open", "files": files.len(), "history": []});
    with(|b| {
        b.bugs.push(rec);
        let at = b.t0.elapsed() + Duration::from_secs(2);
        b.due.push((at, target.to_string(), format!("Got your report **{id}**: I'll look at it now."), None));
    });
    Ok(id)
}

pub(crate) fn list_bugs(_: &str, target: &str) -> Vec<serde_json::Value> {
    with(|b| b.bugs.iter().filter(|r| r["to"] == target).cloned().collect()).unwrap_or_default()
}

pub(crate) fn show_bug(_: &str, id: &str) -> String {
    with(|b| b.bugs.iter().find(|r| r["id"] == id).map(|r| format!("# {id}  (open)\n\nto: {}\nfrom: {}\n\n{}\n", r["to"].as_str().unwrap_or(""), r["from"].as_str().unwrap_or(""), r["text"].as_str().unwrap_or(""))))
        .flatten()
        .unwrap_or_else(|| format!("no report {id}"))
}
