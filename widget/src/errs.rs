//! What goes wrong where nobody sees it (a phone that stays black, a panic in a panel that is hidden): kept on the
//! device first, then sent to the bus's errors bucket, agents.errors (a queue bound to errors.#; the first report makes
//! it). Read it: `~/Scripts/errors.sh`.
//!
//! - each step of starting is noted (stage) in errors/startup.log; a start that never got ready (ready: the event loop
//!   running, or on a phone the first frame drawn) is reported by the next one, with how far it got
//! - a start not ready after 15 s is reported at once, from a thread of its own (the one starting may be stuck)
//! - a panic is written down before anything else, then sent
//! - what could not be sent (no network, no bus yet) waits in errors/pending.jsonl for the next try

use super::*;
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static T0: OnceLock<Instant> = OnceLock::new();
static STAGES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static READY: AtomicBool = AtomicBool::new(false);

fn dir() -> PathBuf {
    settings_file().with_file_name("errors")
}

fn version() -> &'static str {
    VERSION
}

fn platform() -> &'static str {
    if cfg!(target_os = "android") {
        "android"
    } else if cfg!(windows) {
        "windows"
    } else {
        "linux"
    }
}

/// A step of starting, noted with the time since the start (and the log written out at once: a hang leaves it)
pub(crate) fn stage(what: &str) {
    let ms = T0.get_or_init(Instant::now).elapsed().as_millis();
    let mut v = STAGES.lock().unwrap_or_else(|e| e.into_inner());
    v.push(format!("{ms:>7} ms  {what}"));
    let _ = fs::create_dir_all(dir());
    let _ = fs::write(dir().join("startup.log"), v.join("\n") + "\n");
}

/// Started: the panel is running (the first frame drawn, on a phone)
pub(crate) fn ready() {
    if !READY.swap(true, Ordering::Relaxed) {
        stage("ready");
    }
}

fn stages() -> String {
    STAGES.lock().unwrap_or_else(|e| e.into_inner()).join("\n")
}

/// Something went wrong: kept, then sent (on a thread: it talks to the network)
pub(crate) fn report(kind: &str, text: &str) {
    keep(kind, text);
    std::thread::spawn(send_pending);
}

/// Sent now, on this thread (what waits too): true when nothing is left waiting
pub(crate) fn send_now(kind: &str, text: &str) -> bool {
    keep(kind, text);
    send_pending();
    !dir().join("pending.jsonl").exists()
}

fn keep(kind: &str, text: &str) {
    let rec = serde_json::json!({"ts": now_secs(), "kind": kind, "host": host_label(), "platform": platform(), "version": version(), "text": text});
    let _ = fs::create_dir_all(dir());
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(dir().join("pending.jsonl")) {
        let _ = writeln!(f, "{rec}");
    }
}

/// What waits is sent; what cannot be, waits on
fn send_pending() {
    static SENDING: Mutex<()> = Mutex::new(());
    let _one = SENDING.lock().unwrap_or_else(|e| e.into_inner());
    let path = dir().join("pending.jsonl");
    let Ok(text) = fs::read_to_string(&path) else { return };
    let mut left = String::new();
    for line in text.lines().filter(|l| !l.trim().is_empty()) {
        if !send(line) {
            left.push_str(line);
            left.push('\n');
        }
    }
    // (the oldest let go past 200: a phone that cannot reach the bus for weeks)
    let kept: Vec<&str> = left.lines().collect();
    let kept = kept[kept.len().saturating_sub(200)..].join("\n");
    let _ = if kept.is_empty() { fs::remove_file(&path) } else { fs::write(&path, kept + "\n") };
}

fn send(line: &str) -> bool {
    use base64::Engine as _;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).http_status_as_error(false).build().into();
    for space in configured_spaces() {
        let Some((user, pass)) = credentials_for(&space) else { continue };
        let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")));
        let vh = space_vhost(&space);
        for (_, ip) in nodes() {
            let call = |method: &str, path: &str, body: serde_json::Value| -> Option<serde_json::Value> {
                let url = api_url(&ip, path);
                let req = match method {
                    "PUT" => agent.put(&url),
                    _ => agent.post(&url),
                };
                let mut r = req.header("Authorization", &auth).header("Content-Type", "application/json").send(body.to_string()).ok()?;
                let t = r.body_mut().read_to_string().unwrap_or_default();
                Some(serde_json::from_str(&t).unwrap_or(serde_json::Value::Null))
            };
            // the bucket (there already, as setup.sh makes it: left as it is)
            if call("PUT", &format!("/queues/{vh}/agents.errors"), serde_json::json!({"durable": true, "arguments": {"x-max-length": 2000, "x-overflow": "drop-head"}})).is_none() {
                continue;
            }
            let _ = call("POST", &format!("/bindings/{vh}/e/agents/q/agents.errors"), serde_json::json!({"routing_key": "errors.#"}));
            let msg = serde_json::json!({"routing_key": format!("errors.{}", host_label()), "payload": line, "payload_encoding": "string",
                "properties": {"delivery_mode": 2, "content_type": "application/json", "timestamp": now_secs()}});
            if call("POST", &format!("/exchanges/{vh}/agents/publish"), msg).is_some_and(|r| r["routed"] == true) {
                return true;
            }
        }
    }
    false
}

/// At the very start (once the home folder is known): the last start looked at, the panic hook, the watchdog
pub(crate) fn start() {
    T0.get_or_init(Instant::now);
    let _ = fs::create_dir_all(dir());
    if let Ok(prev) = fs::read_to_string(dir().join("startup.log")) {
        if !prev.trim().is_empty() && !prev.contains(" ready") {
            keep("never-ready", &format!("the start before this one never got ready; how far it got:\n{prev}"));
        }
    }
    let _ = fs::write(dir().join("startup.log"), "");
    stage(&format!("start {} {}", platform(), version()));
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // written down before anything else (the process may be gone in a moment), then sent if it can be
        let bt = std::backtrace::Backtrace::force_capture();
        keep("panic", &format!("{info}\n\nstarting:\n{}\n\n{bt}", stages()));
        let t = std::thread::spawn(send_pending);
        let _ = t.join();
        before(info);
    }));
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(15));
        if !READY.load(Ordering::Relaxed) {
            report("stuck", &format!("not ready 15 s after starting; how far it got:\n{}", stages()));
        }
    });
    std::thread::spawn(send_pending);
}
