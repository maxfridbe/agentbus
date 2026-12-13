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

/// The queues this panel made: (space, vhost, name), deleted when it closes
static MINE: Mutex<Vec<(String, String, String)>> = Mutex::new(Vec::new());

fn auth(space: &str) -> Option<String> {
    let (user, pass) = credentials_for(space)?;
    Some(format!("Basic {}", B64.encode(format!("{user}:{pass}"))))
}

/// One call of the management API, on the first node that answers
fn api(space: &str, method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<serde_json::Value, String> {
    let auth = auth(space).ok_or("no config.json/credentials: the bus is not set up on this machine (INSTALL.md)")?;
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

/// The space's signing key: derived via combo KDF (agentbus-kdf-v2) from config.json, else legacy signing*.key
fn signing_key(space: &str) -> Option<String> {
    if let Some(obj) = load_json_config() {
        let pw = obj.get(space).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())?;
        return Some(derive_space_keys(space, pw).1);
    }
    let own = bus_dir().join("signing.work.key");
    let path = if space == "work" && own.is_file() { own } else { bus_dir().join("signing.key") };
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

/// A queue of ours, bound to the exchange by `binding` (and, for the panel's inbox, by its alias and what it receives)
fn declare(space: &str, name: &str, binding: &str) -> Result<(), String> {
    let vh = space_vhost(space);
    // the panel's own inbox is kept while it is closed or offline, the days its menu says (INBOX KEPT), so what is sent
    // then waits for it; anything else of ours (the live tap) two minutes unread
    let own = name == binding && name == super::panel_queue();
    let expires: u64 = if own { super::keep_days() as u64 * 86_400_000 } else { 120_000 };
    let args = serde_json::json!({"x-expires": expires, "x-queue-type": "classic", "agent-host": host_label(), "agent-dir": home().display().to_string(), "agent-kind": "user"});
    let body = serde_json::json!({"durable": true, "auto_delete": false, "arguments": args});
    if api(space, "PUT", &format!("/queues/{vh}/{name}"), Some(&body)).is_err() {
        // there already, kept for another length: RabbitMQ will not change that, so it is made anew - what waits in it
        // taken into the inbox first
        let q = api(space, "GET", &format!("/queues/{vh}/{name}"), None)?;
        if q["arguments"]["x-expires"].as_u64() == Some(expires) {
            return Err(format!("{name} could not be declared"));
        }
        if own {
            let log = inbox_dir(space).join(format!("{name}.jsonl"));
            let ask = serde_json::json!({"count": 200, "ackmode": "ack_requeue_false", "encoding": "auto"});
            for _ in 0..50 {
                let got = api(space, "POST", &format!("/queues/{vh}/{name}/get"), Some(&ask))?;
                let ms = got.as_array().cloned().unwrap_or_default();
                for m in &ms {
                    take(space, m, &log);
                }
                if ms.is_empty() {
                    break;
                }
            }
        }
        api(space, "DELETE", &format!("/queues/{vh}/{name}"), None)?;
        api(space, "PUT", &format!("/queues/{vh}/{name}"), Some(&body))?;
    }
    api(space, "POST", &format!("/bindings/{vh}/e/agents/q/{name}"), Some(&serde_json::json!({"routing_key": binding})))?;
    // v2: the panel's own inbox is called by its host's name and says what it can receive (each spec kept on the broker)
    if name == binding && name.starts_with("panel.") {
        let mut keys = vec![format!("{name}.alias.{}", super::panel_alias())];
        for (kind, spec) in super::receive_kinds() {
            let sha = hex(&Sha256::digest(spec.as_bytes()));
            let _ = api(space, "PUT", &format!("/queues/{vh}/spec.{kind}"), Some(&serde_json::json!({"durable": true, "auto_delete": false,
                "arguments": {"x-expires": 2_592_000_000u64, "x-max-length": 0, "spec": spec, "spec-sha256": sha}})));
            keys.push(format!("{name}.receive.{kind}"));
        }
        for k in keys {
            let _ = api(space, "POST", &format!("/bindings/{vh}/e/agents/q/{name}"), Some(&serde_json::json!({"routing_key": k})));
        }
    }
    let mut mine = MINE.lock().unwrap();
    if !mine.iter().any(|(_, v, n)| v == &vh && n == name) {
        mine.push((space.to_string(), vh, name.to_string()));
    }
    Ok(())
}

/// The queue read every second into the inbox file `log` until told to stop
fn follow(space: String, name: String, binding: String, log: PathBuf, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        let vh = space_vhost(&space);
        let ask = serde_json::json!({"count": 20, "ackmode": "ack_requeue_false", "encoding": "auto"});
        while !stop.load(Ordering::Relaxed) {
            match api(&space, "POST", &format!("/queues/{vh}/{name}/get"), Some(&ask)) {
                Ok(v) => {
                    for m in v.as_array().into_iter().flatten() {
                        take(&space, m, &log);
                    }
                }
                // the queue or the node went away: declared anew, on whichever node answers
                Err(_) => {
                    std::thread::sleep(Duration::from_secs(3));
                    if !stop.load(Ordering::Relaxed) {
                        let _ = declare(&space, &name, &binding);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1000));
        }
        let _ = api(&space, "DELETE", &format!("/queues/{vh}/{name}"), None);
    });
}

/// One delivered message: checked, its file kept, a line in the inbox
fn take(space: &str, m: &serde_json::Value, log: &std::path::Path) {
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    let payload = s(&m["payload"]);
    let body = if m["payload_encoding"] == "base64" { B64.decode(payload).unwrap_or_default() } else { payload.into_bytes() };
    let h = &m["properties"]["headers"];
    let (ts, sig) = (s(&h["x-ts"]), s(&h["x-sig"]));
    let routing_key = s(&m["routing_key"]);
    let Some(key) = signing_key(space) else { return };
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
        let dir = inbox_dir(space).join("files");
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

/// The panel's inbox in a space: panel.<host>.<id> (v2), called <host>; "" when the bus is not reachable
pub(crate) fn register(space: &str) -> String {
    let name = super::panel_queue();
    if declare(space, &name, &name).is_err() {
        return String::new();
    }
    let dir = inbox_dir(space);
    let _ = fs::create_dir_all(&dir);
    let log = dir.join(format!("{name}.jsonl"));
    let _ = fs::OpenOptions::new().create(true).append(true).open(&log);
    follow(space.to_string(), name.clone(), name.clone(), log, Arc::new(AtomicBool::new(false)));
    name
}

/// The live tap: every message sent on the bus (history.#), while the panel shows it
pub(crate) struct Poller(Arc<AtomicBool>);

impl Poller {
    pub(crate) fn stop(self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) fn tap(space: &str) -> Option<Poller> {
    // a queue of its own each time: the one before may still be on its way out
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let name = format!("{}.{}", tap_name(), N.fetch_add(1, Ordering::Relaxed));
    let log = inbox_dir(space).join(format!("{}.jsonl", tap_name()));
    let stop = Arc::new(AtomicBool::new(false));
    declare(space, &name, "history.#").ok()?;
    follow(space.to_string(), name, "history.#".into(), log, stop.clone());
    Some(Poller(stop))
}

/// The panel's queues go with it, but for its inbox: that is kept (INBOX KEPT) for what is sent while it is closed
pub(crate) fn unregister() {
    for (sp, vh, name) in MINE.lock().unwrap().drain(..) {
        if name != super::panel_queue() {
            let _ = api(&sp, "DELETE", &format!("/queues/{vh}/{name}"), None);
        }
    }
}

/// INBOX KEPT changed: the panel's inbox declared again for the new length, in every space it is registered in
pub(crate) fn rekeep() {
    let own = super::panel_queue();
    let spaces: Vec<String> = MINE.lock().unwrap().iter().filter(|(_, _, n)| *n == own).map(|(s, _, _)| s.clone()).collect();
    for sp in spaces {
        let _ = declare(&sp, &own, &own);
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
pub(crate) fn publish(space: &str, pattern: &str, what: &OsStr, from: &str) -> Output {
    publish_as(space, pattern, what, from, None)
}

/// This panel's name changed: its alias binding moved (its queue is not exclusive here: the API can bind it)
pub(crate) fn realias(space: &str, name: &str, word: &str) {
    let vh = space_vhost(space);
    let pre = format!("{name}.alias.");
    let old: Vec<String> = api(space, "GET", &format!("/bindings/{vh}/e/agents/q/{name}"), None)
        .ok()
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
        .iter()
        .filter(|b| b["routing_key"].as_str().is_some_and(|k| k.starts_with(&pre)))
        .filter_map(|b| b["properties_key"].as_str().map(String::from))
        .collect();
    if api(space, "POST", &format!("/bindings/{vh}/e/agents/q/{name}"), Some(&serde_json::json!({"routing_key": format!("{pre}{word}")}))).is_ok() {
        for pk in old.iter().filter(|pk| **pk != format!("{pre}{word}")) {
            let _ = api(space, "DELETE", &format!("/bindings/{vh}/e/agents/q/{name}/{pk}"), None);
        }
    }
}

/// The same, as a kind of its own when given (set-alias)
pub(crate) fn publish_as(space: &str, pattern: &str, what: &OsStr, from: &str, as_kind: Option<&str>) -> Output {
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
    let kind = as_kind.map(String::from).unwrap_or(kind);
    let Some(key) = signing_key(space) else { return fail("no signing key: the bus is not set up on this machine".into()) };
    let (payload, encoding) = match std::str::from_utf8(&body) {
        Ok(t) if !t.chars().any(|c| c.is_control() && !"\t\r\n".contains(c)) => (t.to_string(), "string"),
        _ => (B64.encode(&body), "base64"),
    };
    let vh = space_vhost(space);
    // v2: the pattern against the inboxes' bindings (their ids and aliases); each queue it reaches gets it once, by its id
    let bindings = match api(space, "GET", &format!("/exchanges/{vh}/agents/bindings/source"), None) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let keys: Vec<(String, String)> = bindings
        .as_array()
        .into_iter()
        .flatten()
        .filter(|b| b["destination_type"] == "queue")
        .map(|b| (b["routing_key"].as_str().unwrap_or("").to_string(), b["destination"].as_str().unwrap_or("").to_string()))
        .filter(|(_, q)| q.starts_with("agent.") || q.starts_with("panel."))
        .collect();
    let reach = |p: &str| -> Vec<String> {
        let words: Vec<&str> = p.split('.').collect();
        let mut got: Vec<String> = keys.iter().filter(|(k, _)| matches(&words, &k.split('.').collect::<Vec<_>>())).map(|(_, q)| q.clone()).collect();
        got.sort();
        got.dedup();
        got
    };
    let mut targets = reach(pattern);
    // a plain v1 name: its last word an alias there, else a prefix (panel.<host>: that host's panels)
    if targets.is_empty() && !pattern.contains(['*', '#']) {
        if let Some((head, last)) = pattern.rsplit_once('.') {
            targets = reach(&format!("{head}.*.alias.{last}"));
        }
        if targets.is_empty() {
            targets = reach(&format!("{pattern}.*"));
        }
    }
    let from_alias = if from == super::panel_queue() { super::panel_alias() } else { super::alias_of(from).unwrap_or_default() };
    let ts = (now_secs() as i64).to_string();
    let send = |routing_key: &str| {
        let mut headers = serde_json::json!({"x-ts": ts, "x-sig": sign(&key, &ts, routing_key, &body), "x-from": from, "x-kind": kind, "x-pattern": pattern});
        if !from_alias.is_empty() {
            headers["x-from-alias"] = serde_json::Value::from(from_alias.clone());
        }
        let req = serde_json::json!({"routing_key": routing_key, "payload": payload, "payload_encoding": encoding,
            "properties": {"delivery_mode": 2, "content_type": "text/plain", "timestamp": ts.parse::<i64>().unwrap_or(0), "headers": headers}});
        api(space, "POST", &format!("/exchanges/{vh}/agents/publish"), Some(&req)).is_ok_and(|r| r["routed"] == true)
    };
    let mut sent = Vec::new();
    for name in targets.iter().filter(|q| q.as_str() != from) {
        if send(name) {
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

// ---- bug reports, as bugs.py keeps them (the signed records of the queue agents.bugs) ----------------------------

/// bug-YYYYmmdd-HHMMSS-xxxx (UTC)
fn bug_id(secs: u64, salt: &[u8]) -> String {
    let (day, t) = (secs / 86400, secs % 86400);
    // the civil date of a day since 1970 (Hinnant's algorithm)
    let z = day as i64 + 719468;
    let era = z / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (d, m) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("bug-{y:04}{m:02}{d:02}-{:02}{:02}{:02}-{}", t / 3600, t / 60 % 60, t % 60, &hex(&Sha256::digest(salt))[..4])
}

pub(crate) fn file_bug(space: &str, target: &str, text: &str, files: &[PathBuf], from: &str) -> Result<String, String> {
    let key = signing_key(space).ok_or("no signing key: the bus is not set up on this machine")?;
    let mut attached = Vec::new();
    for p in files {
        let data = fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        attached.push(serde_json::json!({"name": p.file_name().unwrap_or_default().to_string_lossy(), "data": B64.encode(data)}));
    }
    let secs = now_secs();
    let ts = secs.to_string();
    let id = bug_id(secs, format!("{from}\n{target}\n{text}\n{:?}", std::time::Instant::now()).as_bytes());
    // written in this order, the files last: a list can then be read without them
    let q = |v: &str| serde_json::Value::from(v).to_string();
    let body = format!(
        r#"{{"type": "bug", "id": {}, "ts": {secs}, "from": {}, "to": {}, "text": {}, "files": {}}}"#,
        q(&id), q(from), q(target), q(text), serde_json::Value::from(attached)
    );
    let rk = format!("bugs.{target}");
    let headers = serde_json::json!({"x-ts": ts, "x-sig": sign(&key, &ts, &rk, body.as_bytes()), "x-from": from, "x-kind": "bug", "x-pattern": rk});
    let req = serde_json::json!({"routing_key": rk, "payload": body, "payload_encoding": "string",
        "properties": {"delivery_mode": 2, "content_type": "application/json", "timestamp": secs, "headers": headers}});
    let r = api(space, "POST", &format!("/exchanges/{}/agents/publish", space_vhost(space)), Some(&req))?;
    if r["routed"] != true {
        return Err("the bug queue did not take it".into());
    }
    let first: String = text.trim().lines().next().unwrap_or("(no text)").chars().take(200).collect();
    let note = format!("**Bug {id}** filed against you by `{from}`: {first}\n\n{} file(s). Read it: `~/Scripts/bugs.sh show {id}`; set its status: `~/Scripts/bugs.sh status {id} tracking|question|done \"note\"`", files.len());
    publish(space, target, OsStr::new(&note), from);
    Ok(id)
}

/// A record's JSON, which may have been cut short inside its files: those are then left out
fn record(payload: &str) -> Option<serde_json::Value> {
    serde_json::from_str(payload).ok().or_else(|| serde_json::from_str(&format!("{}}}", &payload[..payload.find(", \"files\": ")?])).ok())
}

/// Every report with its status folded in (read and put back, long ones cut short: nothing is removed)
fn reports(space: &str) -> Vec<serde_json::Value> {
    let vh = space_vhost(space);
    // never without the policy that lifts the delivery limit: reading would wear the reports out
    let kept = api(space, "GET", &format!("/queues/{vh}/agents.bugs"), None).is_ok_and(|q| q["effective_policy_definition"]["delivery-limit"].as_i64() == Some(-1));
    if !kept {
        return Vec::new();
    }
    let ask = serde_json::json!({"count": 100000, "ackmode": "ack_requeue_true", "encoding": "auto", "truncate": 20000});
    let Ok(got) = api(space, "POST", &format!("/queues/{vh}/agents.bugs/get"), Some(&ask)) else { return Vec::new() };
    let records: Vec<serde_json::Value> = got.as_array().into_iter().flatten().filter_map(|m| record(m["payload"].as_str()?)).collect();
    fold(records)
}

fn fold(mut records: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    records.sort_by_key(|r| r["ts"].as_i64().unwrap_or(0));
    let mut bugs: Vec<serde_json::Value> = Vec::new();
    for r in records {
        if r["type"] == "bug" {
            let mut b = r;
            b["status"] = "open".into();
            b["history"] = serde_json::json!([]);
            b.as_object_mut().map(|o| o.remove("files"));
            bugs.push(b);
        } else if let Some(b) = bugs.iter_mut().find(|b| r["type"] == "status" && b["id"] == r["id"]) {
            b["status"] = r["status"].clone();
            if let Some(h) = b["history"].as_array_mut() {
                h.push(r);
            }
        }
    }
    bugs
}

pub(crate) fn list_bugs(space: &str, target: &str) -> Vec<serde_json::Value> {
    reports(space).into_iter().filter(|b| b["to"] == target).collect()
}

pub(crate) fn show_bug(space: &str, id: &str) -> String {
    let Some(b) = reports(space).into_iter().find(|b| b["id"] == id) else { return format!("no report {id}") };
    let s = |v: &serde_json::Value| v.as_str().unwrap_or("").to_string();
    let mut out = format!("# {id}  ({})\n\nto: {}\nfrom: {}\n\n{}\n", s(&b["status"]), s(&b["to"]), s(&b["from"]), s(&b["text"]));
    for h in b["history"].as_array().into_iter().flatten() {
        out += &format!("\n{}  by {}: {}\n", s(&h["status"]), s(&h["by"]), s(&h["note"]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_as_rmq_lib_does() {
        assert_eq!(sign("testkey", "1700000000", "panel.host", b"hello"), "7cfab249b09b59702c5ef6ad92b3717b3210a0da1f16d9180c458b58fec1801a");
    }

    #[test]
    fn bug_records() {
        assert!(bug_id(1_700_000_000, b"x").starts_with("bug-20231114-221320-"));
        let cut = r#"{"type": "bug", "id": "bug-1", "ts": 5, "to": "agent.x", "text": "a \"files\": b", "files": [{"name": "p.png", "data": "AAAA"#;
        let status = r#"{"type": "status", "id": "bug-1", "ts": 9, "status": "done", "note": "n", "by": "me"}"#;
        let all = fold(vec![record(status).unwrap(), record(cut).unwrap()]);
        assert_eq!((all.len(), &all[0]["status"], &all[0]["text"]), (1, &serde_json::json!("done"), &serde_json::json!("a \"files\": b")));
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

        assert_eq!(register("personal"), "panel.wintest");
        let sent = publish("personal", "panel.*", OsStr::new("hello from a test"), "agent.claude.t1.test");
        assert!(sent.status.success(), "{}", String::from_utf8_lossy(&sent.stderr));
        let file = tmp.join("blob.bin");
        fs::write(&file, [0u8, 1, 2, 255]).unwrap();
        assert!(publish("personal", "panel.wintest", file.as_os_str(), "agent.claude.t1.test").status.success());
        assert!(!publish("personal", "agent.nobody", OsStr::new("x"), "me").status.success());

        let log = inbox_dir("personal").join("panel.wintest.jsonl");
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
        assert!(api("personal", "GET", "/queues/%2F/panel.wintest", None).is_err());
        let _ = fs::remove_dir_all(&tmp);
    }
}
