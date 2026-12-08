//! The bus where its scripts (bash, python) are not (Windows, Android): over the RabbitMQ management API alone. The panel's
//! inbox is a queue read every second and deleted when the panel closes (the broker drops one unread for 2 minutes);
//! messages are signed and checked as rmq_lib.sh does.

use std::ffi::OsStr;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
#[cfg(windows)]
use std::os::windows::process::ExitStatusExt;
use std::process::{ExitStatus, Output};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use super::*;

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;

/// The queues this panel made: (vhost, name), deleted when it closes
static MINE: Mutex<Vec<(&str, String)>> = Mutex::new(Vec::new());

fn auth() -> Option<String> {
    let (user, pass) = credentials()?;
    Some(format!("Basic {}", B64.encode(format!("{user}:{pass}"))))
}

/// One call of the management API, on the first node that answers
fn api(method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value, String> {
    let auth = auth().ok_or("no credentials: the bus is not set up on this machine (INSTALL.md)")?;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(10))).timeout_connect(Some(Duration::from_secs(3))).build().into();
    let mut last = String::from("no nodes listed");
    for (_, ip) in nodes() {
        let url = api_url(&ip, path);
        let text = body.map(|b| b.to_string()).unwrap_or_default();
        let sent = match method {
            "GET" => agent.get(&url).header("Authorization", &auth).call(),
            "DELETE" => agent.delete(&url).header("Authorization", &auth).call(),
            "PUT" => agent.put(&url).header("Authorization", &auth).header("Content-Type", "application/json").send(&text),
            _ => agent.post(&url).header("Authorization", &auth).header("Content-Type", "application/json").send(&text),
        };
        match sent {
            Ok(mut r) => {
                let s = r.body_mut().with_config().limit(64 << 20).read_to_string().map_err(|e| e.to_string())?;
                return Ok(serde_json::from_str(&s).unwrap_or_default());
            }
            // the broker answered: another node would say the same
            Err(ureq::Error::StatusCode(c)) => return Err(format!("{ip}: HTTP {c}")),
            Err(e) => last = format!("{ip}: {e}"),
        }
    }
    Err(last)
}

/// The space's key: work has its own (signing.work.key) once there is one
fn signing_key(work: bool) -> Option<String> {
    let own = bus_dir().join("signing.work.key");
    let path = if work && own.is_file() { own } else { bus_dir().join("signing.key") };
    fs::read_to_string(path).ok().map(|k| k.trim().to_string()).filter(|k| !k.is_empty())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// HMAC-SHA256 (the shared signing.key) over "ts\nrouting_key\nsha256(body)"
fn sign(key: &str, ts: &str, routing_key: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("any key length");
    mac.update(format!("{ts}\n{routing_key}\n{}", hex(&Sha256::digest(body))).as_bytes());
    hex(&mac.finalize().into_bytes())
}

/// A queue of ours, bound to the exchange by `binding`
fn declare(work: bool, name: &str, binding: &str) -> Result<(), String> {
    let vh = space_vhost(work);
    // (a phone sleeps: its inbox is kept an hour unread, not two minutes)
    let expires = if cfg!(droid) && name.starts_with("panel.") { 3_600_000 } else { 120_000 };
    let args = serde_json::json!({"x-expires": expires, "x-queue-type": "classic", "agent-host": host_label(), "agent-dir": home().display().to_string(), "agent-kind": "user"});
    api("PUT", &format!("/queues/{vh}/{name}"), Some(&serde_json::json!({"durable": true, "auto_delete": false, "arguments": args})))?;
    api("POST", &format!("/bindings/{vh}/e/agents/q/{name}"), Some(&serde_json::json!({"routing_key": binding})))?;
    let mut mine = MINE.lock().unwrap();
    if !mine.iter().any(|(v, n)| *v == vh && n == name) {
        mine.push((vh, name.to_string()));
    }
    Ok(())
}

/// The queue read every second into the inbox file `log` until told to stop
fn follow(work: bool, name: String, binding: String, log: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let vh = space_vhost(work);
        let ask = serde_json::json!({"count": 20, "ackmode": "ack_requeue_false", "encoding": "auto"});
        while !stop.load(Ordering::Relaxed) {
            match api("POST", &format!("/queues/{vh}/{name}/get"), Some(&ask)) {
                Ok(v) => {
                    for m in v.as_array().into_iter().flatten() {
                        take(work, m, &log);
                    }
                }
                // the queue or the node went away: declared anew, on whichever node answers
                Err(_) => {
                    std::thread::sleep(Duration::from_secs(3));
                    if !stop.load(Ordering::Relaxed) {
                        let _ = declare(work, &name, &binding);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1000));
        }
        let _ = api("DELETE", &format!("/queues/{vh}/{name}"), None);
    });
}

/// One delivered message: checked, its file kept, a line in the inbox
fn take(work: bool, m: &serde_json::Value, log: &std::path::Path) {
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    let payload = s(&m["payload"]);
    let body = if m["payload_encoding"] == "base64" { B64.decode(payload).unwrap_or_default() } else { payload.into_bytes() };
    let h = &m["properties"]["headers"];
    let (ts, sig) = (s(&h["x-ts"]), s(&h["x-sig"]));
    let routing_key = s(&m["routing_key"]);
    let Some(key) = signing_key(work) else { return };
    if sig.is_empty() || sign(&key, &ts, &routing_key, &body) != sig {
        return; // unsigned or wrongly signed: dropped
    }
    let at: i64 = ts.parse().unwrap_or(0);
    let kind = Some(s(&h["x-kind"])).filter(|k| !k.is_empty()).unwrap_or_else(|| "text".into());
    let mut rec = serde_json::json!({"ts": at, "from": s(&h["x-from"]), "kind": kind, "to": s(&h["x-pattern"])});
    let file = kind.strip_prefix("file:");
    if let Some(name) = file {
        let safe: String = name.rsplit(['/', '\\']).next().unwrap_or("file").chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
        let safe: String = safe.chars().skip(safe.len().saturating_sub(80)).collect();
        let dir = inbox_dir(work).join("files");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join(format!("{at}-{}-{safe}", &hex(&Sha256::digest(&body))[..8]));
        if !path.exists() {
            let _ = fs::write(&path, &body);
        }
        rec["file"] = serde_json::json!(path);
    }
    rec["body"] = serde_json::json!(match std::str::from_utf8(&body) {
        Ok(t) if file.is_some() && t.len() > 20000 => t.chars().take(20000).collect::<String>() + "\n... (the whole file is attached)",
        Ok(t) => t.to_string(),
        Err(_) => format!("(file {}, {} bytes)", file.unwrap_or("?"), body.len()),
    });
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log) {
        let _ = writeln!(f, "{rec}");
    }
}

/// The panel's inbox in a space: panel.<host>; "" when the bus is not reachable
pub(crate) fn register(work: bool) -> String {
    let name = format!("panel.{}", host_label());
    if declare(work, &name, &name).is_err() {
        return String::new();
    }
    let dir = inbox_dir(work);
    let _ = fs::create_dir_all(&dir);
    let log = dir.join(format!("{name}.jsonl"));
    let _ = fs::OpenOptions::new().create(true).append(true).open(&log);
    follow(work, name.clone(), name.clone(), log, Arc::new(AtomicBool::new(false)));
    name
}

/// The live tap: every message sent on the bus (history.#), while the panel shows it
pub(crate) struct Poller(Arc<AtomicBool>);

impl Poller {
    pub(crate) fn stop(self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn tap(work: bool) -> Option<Poller> {
    // a queue of its own each time: the one before may still be on its way out
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let name = format!("{}.{}", tap_name(), N.fetch_add(1, Ordering::Relaxed));
    let log = inbox_dir(work).join(format!("{}.jsonl", tap_name()));
    let stop = Arc::new(AtomicBool::new(false));
    declare(work, &name, "history.#").ok()?;
    follow(work, name, "history.#".into(), log, stop.clone());
    Some(Poller(stop))
}

/// The panel's queues go with it
pub(crate) fn unregister() {
    for (vh, name) in MINE.lock().unwrap().drain(..) {
        let _ = api("DELETE", &format!("/queues/{vh}/{name}"), None);
    }
}

/// An AMQP topic pattern (* one word, # any words) against a name
fn matches(pattern: &[&str], name: &[&str]) -> bool {
    match pattern.split_first() {
        None => name.is_empty(),
        Some((&"#", rest)) => (0..=name.len()).any(|i| matches(rest, &name[i..])),
        Some((p, rest)) => name.split_first().is_some_and(|(n, more)| (*p == "*" || p == n) && matches(rest, more)),
    }
}

/// pubsub_pub.sh: the text, or a file's contents, signed, to every inbox the pattern matches, and once to the history
pub(crate) fn publish(work: bool, pattern: &str, what: &OsStr, from: &str) -> Output {
    let done = |ok: bool, out: String, err: String| Output { status: ExitStatus::from_raw(if ok { 0 } else if cfg!(unix) { 256 } else { 1 }), stdout: out.into_bytes(), stderr: err.into_bytes() };
    let fail = |e: String| done(false, String::new(), e);
    let path = std::path::Path::new(what);
    let (body, kind) = if path.is_file() {
        match fs::read(path) {
            Ok(b) => (b, format!("file:{}", path.file_name().unwrap_or_default().to_string_lossy())),
            Err(e) => return fail(e.to_string()),
        }
    } else {
        (what.to_string_lossy().into_owned().into_bytes(), "text".to_string())
    };
    let Some(key) = signing_key(work) else { return fail("no signing.key: the bus is not set up on this machine".into()) };
    let (payload, encoding) = match std::str::from_utf8(&body) {
        Ok(t) if !t.chars().any(|c| c.is_control() && !"\t\r\n".contains(c)) => (t.to_string(), "string"),
        _ => (B64.encode(&body), "base64"),
    };
    let vh = space_vhost(work);
    let queues = match api("GET", &format!("/queues/{vh}?columns=name"), None) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let ts = (now_secs() as i64).to_string();
    let send = |routing_key: &str| {
        let headers = serde_json::json!({"x-ts": ts, "x-sig": sign(&key, &ts, routing_key, &body), "x-from": from, "x-kind": kind, "x-pattern": pattern});
        let req = serde_json::json!({"routing_key": routing_key, "payload": payload, "payload_encoding": encoding,
            "properties": {"delivery_mode": 2, "content_type": "text/plain", "timestamp": ts.parse::<i64>().unwrap_or(0), "headers": headers}});
        api("POST", &format!("/exchanges/{vh}/agents/publish"), Some(&req)).is_ok_and(|r| r["routed"] == true)
    };
    let words: Vec<&str> = pattern.split('.').collect();
    let mut sent = Vec::new();
    for q in queues.as_array().into_iter().flatten() {
        let name = q["name"].as_str().unwrap_or("");
        if (name.starts_with("agent.") || name.starts_with("panel.")) && name != from && matches(&words, &name.split('.').collect::<Vec<_>>()) && send(name) {
            sent.push(format!("sent to {name}"));
        }
    }
    send(&format!("history.{pattern}"));
    if sent.is_empty() {
        fail(format!("no registered inbox matches {pattern}"))
    } else {
        done(true, sent.join("\n"), String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_as_rmq_lib_does() {
        assert_eq!(sign("testkey", "1700000000", "panel.host", b"hello"), "7cfab249b09b59702c5ef6ad92b3717b3210a0da1f16d9180c458b58fec1801a");
    }

    #[test]
    fn topic_patterns() {
        let m = |p: &str, n: &str| matches(&p.split('.').collect::<Vec<_>>(), &n.split('.').collect::<Vec<_>>());
        assert!(m("agent.#", "agent.claude.node1.x"));
        assert!(m("agent.claude.node1.*", "agent.claude.node1.x"));
        assert!(!m("agent.claude.node1.*", "agent.codex.node1.x"));
        assert!(!m("agent.*", "agent.claude.node1.x"));
        assert!(m("panel.tablet", "panel.tablet"));
    }

    /// Against a broker of its own: AGENTBUS_TEST_NODE=ip, user guest/guest, the `agents` topic exchange declared
    #[test]
    #[ignore]
    fn registers_receives_sends_and_leaves() {
        let node = std::env::var("AGENTBUS_TEST_NODE").expect("AGENTBUS_TEST_NODE");
        let tmp = std::env::temp_dir().join(format!("agentbus-test-{}", std::process::id()));
        let cfg = tmp.join(".config").join("rabbitmq");
        fs::create_dir_all(&cfg).unwrap();
        fs::write(cfg.join("credentials"), "RMQ_USER=guest\r\nRMQ_PASS=guest\r\n").unwrap();
        fs::write(cfg.join("signing.key"), "testkey\r\n").unwrap();
        fs::write(cfg.join("nodes"), format!("t1 {node}\r\n")).unwrap();
        fs::write(cfg.join("host-label"), "wintest").unwrap();
        std::env::set_var("USERPROFILE", &tmp);

        assert_eq!(register(false), "panel.wintest");
        let sent = publish(false, "panel.*", OsStr::new("hello from a test"), "agent.claude.t1.test");
        assert!(sent.status.success(), "{}", String::from_utf8_lossy(&sent.stderr));
        let file = tmp.join("blob.bin");
        fs::write(&file, [0u8, 1, 2, 255]).unwrap();
        assert!(publish(false, "panel.wintest", file.as_os_str(), "agent.claude.t1.test").status.success());
        assert!(!publish(false, "agent.nobody", OsStr::new("x"), "me").status.success());

        let log = inbox_dir(false).join("panel.wintest.jsonl");
        let mut text = String::new();
        for _ in 0..40 {
            std::thread::sleep(Duration::from_millis(250));
            text = fs::read_to_string(&log).unwrap_or_default();
            if text.lines().count() >= 2 {
                break;
            }
        }
        let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert_eq!(lines[0]["body"], "hello from a test");
        assert_eq!(lines[0]["from"], "agent.claude.t1.test");
        let kept = lines[1]["file"].as_str().unwrap();
        assert_eq!(fs::read(kept).unwrap(), [0u8, 1, 2, 255]);

        unregister();
        assert!(api("GET", "/queues/%2F/panel.wintest", None).is_err());
        let _ = fs::remove_dir_all(&tmp);
    }
}
