// Rust guideline compliant 2026-02-21
//! Unified native CLI for the agent bus on Linux and Windows.
//!
//! Provides `whoami`, `status`, `agents`, `send`, `notify`, `inbox`, `wait`,
//! and forwards shell-backed subcommands (`register`, `rename`, `bugs`,
//! `release`, `update`) when helper scripts are installed in `~/.config/rabbitmq/bin`.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{self, Command};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde_json::{json, Value};
use sha2::{Digest, Sha256, Sha512};
use sha3::Sha3_512;

/// Default HTTP timeout in seconds for RabbitMQ management API calls.
///
/// Chosen to fail over quickly to the next cluster node when one node is down
/// while still allowing moderate file uploads over Tailscale.
const API_TIMEOUT_SECS: u64 = 15;

/// Poll interval in milliseconds when watching an inbox `.jsonl` file in `wait`.
///
/// Keeps CPU usage negligible while delivering messages within a quarter second
/// on platforms without an inotify dependency (including Windows).
const WAIT_POLL_MS: u64 = 250;

/// RabbitMQ management API port used across all cluster nodes.
const RMQ_MGMT_PORT: u16 = 15672;

type HmacSha256 = Hmac<Sha256>;
type HmacSha512 = Hmac<Sha512>;

/// scrypt log2(N) parameter (2^15 = 32768) matching `bus/bin/amqp_consume.py`.
const SCRYPT_LOG_N: u8 = 15;
/// scrypt block size parameter matching `bus/bin/amqp_consume.py`.
const SCRYPT_R: u32 = 8;
/// scrypt parallelization parameter matching `bus/bin/amqp_consume.py`.
const SCRYPT_P: u32 = 1;

/// Reserved keys in `config.json` that are metadata rather than space passwords.
const RESERVED_CONFIG_KEYS: &[&str] = &["rabbitmq", "name", "host", "host_label", "updates_pub"];

struct BusConfig {
    dir: PathBuf,
    space: String,
    vhost: String,
    user: String,
    pass: String,
    derived_key: Option<Vec<u8>>,
    use_json_config: bool,
    nodes: Vec<(String, String)>,
}

fn home_dir() -> PathBuf {
    if let Ok(h) = env::var("HOME") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    if let Ok(h) = env::var("USERPROFILE") {
        if !h.is_empty() {
            return PathBuf::from(h);
        }
    }
    PathBuf::from(".")
}

fn rmq_dir() -> PathBuf {
    if let Ok(d) = env::var("RMQ_DIR") {
        if !d.is_empty() {
            return PathBuf::from(d);
        }
    }
    home_dir().join(".config").join("rabbitmq")
}

fn detect_space(dir: &Path, override_space: Option<&str>) -> String {
    if let Some(s) = override_space {
        return s.to_string();
    }
    let space_only = dir.join("space-only");
    if let Ok(s) = fs::read_to_string(&space_only) {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(s) = env::var("RMQ_SPACE") {
        let t = s.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Ok(mut cur) = env::current_dir() {
        loop {
            let f = cur.join(".agent-space");
            if let Ok(s) = fs::read_to_string(&f) {
                let t = s.trim();
                if !t.is_empty() {
                    return t.to_string();
                }
            }
            if !cur.pop() {
                break;
            }
        }
    }
    "personal".to_string()
}

fn host_label(dir: &Path) -> String {
    if let Ok(s) = fs::read_to_string(dir.join("host-label")) {
        let cleaned: String = s
            .lines()
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect();
        let trimmed = cleaned.trim_matches('-');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    env::var("HOSTNAME")
        .or_else(|_| env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "host".to_string())
        .split('.')
        .next()
        .unwrap_or("host")
        .to_ascii_lowercase()
}

/// Derives `(rmq_pass_64hex, sign_key_128hex)` using `agentbus-kdf-v2`:
/// `scrypt(N=32768, r=8, p=1, dklen=64)` + dual-family `HMAC-SHA-512 XOR SHA3-512`
/// with domain separation, cached locally at `~/.cache/agent-inbox/.kdf-v2-cache.json`.
fn derive_space_keys(space: &str, password: &str) -> (String, String) {
    let mut ck = Sha3_512::new();
    ck.update(space.as_bytes());
    ck.update([0u8]);
    ck.update(password.as_bytes());
    let cache_key = hex_encode(&ck.finalize());
    let cache_path = home_dir()
        .join(".cache")
        .join("agent-inbox")
        .join(".kdf-v2-cache.json");

    let mut cache_map = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, Value>>(&t).ok())
        .unwrap_or_default();
    if let Some(hit) = cache_map.get(&cache_key) {
        if let (Some(rmq), Some(sign)) = (hit["rmq"].as_str(), hit["sign"].as_str()) {
            if !rmq.is_empty() && !sign.is_empty() {
                return (rmq.to_string(), sign.to_string());
            }
        }
    }

    let salt = format!("agentbus-kdf-v2:{space}");
    let params = scrypt::Params::new(SCRYPT_LOG_N, SCRYPT_R, SCRYPT_P, 64)
        .expect("static scrypt parameters are valid");
    let mut seed = [0u8; 64];
    scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut seed)
        .expect("scrypt output buffer is 64 bytes");

    let combo = |domain: &str| -> String {
        let mut mac = HmacSha512::new_from_slice(&seed).expect("HMAC accepts any key size");
        mac.update(domain.as_bytes());
        let a = mac.finalize().into_bytes();

        let mut h3 = Sha3_512::new();
        h3.update(seed);
        h3.update([0u8]);
        h3.update(domain.as_bytes());
        let b = h3.finalize();

        let mut out = [0u8; 64];
        for i in 0..64 {
            out[i] = a[i] ^ b[i];
        }
        hex_encode(&out)
    };

    let rmq_pass = combo(&format!("rmq-v2:{space}"))[..64].to_string();
    let sign_key = combo(&format!("sign-v2:{space}"));

    if let Some(parent) = cache_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    cache_map.insert(
        cache_key,
        json!({ "rmq": rmq_pass, "sign": sign_key }),
    );
    if let Ok(serialized) = serde_json::to_string(&Value::Object(cache_map)) {
        let tmp = cache_path.with_extension("json.new");
        if fs::write(&tmp, serialized).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
            }
            let _ = fs::rename(&tmp, &cache_path);
        }
    }

    (rmq_pass, sign_key)
}

fn parse_rabbitmq_host(raw: &str) -> String {
    let mut h = raw.trim();
    if let Some((_, rest)) = h.split_once("://") {
        h = rest;
    }
    if let Some((_, rest)) = h.rsplit_once('@') {
        h = rest;
    }
    if let Some((host, _)) = h.split_once('/') {
        h = host;
    }
    if let Some((host, _)) = h.split_once(':') {
        h = host;
    }
    h.trim().to_string()
}

fn config_json_path(dir: &Path) -> PathBuf {
    if let Ok(p) = env::var("AGENTBUS_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    dir.join("config.json")
}

fn load_config(override_space: Option<&str>) -> Result<BusConfig> {
    let dir = rmq_dir();
    let cfg_path = config_json_path(&dir);

    if cfg_path.is_file() {
        let text = fs::read_to_string(&cfg_path)
            .with_context(|| format!("failed to read {}", cfg_path.display()))?;
        let val: Value = serde_json::from_str(&text)
            .with_context(|| format!("invalid JSON in {}", cfg_path.display()))?;
        let obj = val
            .as_object()
            .context("config.json root must be a JSON object")?;

        let spaces: Vec<(String, String)> = obj
            .iter()
            .filter(|(k, _)| !RESERVED_CONFIG_KEYS.contains(&k.as_str()))
            .filter_map(|(k, v)| {
                let s = v.as_str()?.trim();
                if s.is_empty() {
                    None
                } else {
                    Some((k.clone(), s.to_string()))
                }
            })
            .collect();
        if spaces.is_empty() {
            bail!("no spaces configured in {}", cfg_path.display());
        }

        let detected = detect_space(&dir, override_space);
        let (space, pass) = if let Some((s, p)) = spaces.iter().find(|(s, _)| s == &detected) {
            (s.clone(), p.clone())
        } else if override_space.is_some() {
            bail!("space '{detected}' not configured in {}", cfg_path.display());
        } else if let Some((s, p)) = spaces.iter().find(|(s, _)| s == "personal") {
            (s.clone(), p.clone())
        } else {
            spaces[0].clone()
        };

        let mut nodes = Vec::new();
        if let Some(rmq) = obj.get("rabbitmq") {
            match rmq {
                Value::Array(arr) => {
                    for (idx, item) in arr.iter().enumerate() {
                        if let Some(s) = item.as_str() {
                            let h = parse_rabbitmq_host(s);
                            if !h.is_empty() {
                                nodes.push((format!("node{}", idx + 1), h));
                            }
                        }
                    }
                }
                Value::String(s) => {
                    for (idx, part) in s
                        .split(|c: char| c.is_whitespace() || c == ',')
                        .filter(|p| !p.is_empty())
                        .enumerate()
                    {
                        let h = parse_rabbitmq_host(part);
                        if !h.is_empty() {
                            nodes.push((format!("node{}", idx + 1), h));
                        }
                    }
                }
                _ => {}
            }
        }
        if nodes.is_empty() {
            bail!("config.json missing 'rabbitmq' host(s)");
        }

        let user = format!("agents-{space}");
        let (rmq_pass, sign_key) = derive_space_keys(&space, &pass);
        return Ok(BusConfig {
            dir,
            vhost: space.clone(),
            space,
            user,
            pass: rmq_pass,
            derived_key: Some(sign_key.into_bytes()),
            use_json_config: true,
            nodes,
        });
    }

    let space = detect_space(&dir, override_space);

    let creds_text = fs::read_to_string(dir.join("credentials"))
        .with_context(|| format!("failed to read {}", dir.join("credentials").display()))?;
    let mut user = String::new();
    let mut pass = String::new();
    for line in creds_text.lines() {
        if let Some((k, v)) = line.trim().split_once('=') {
            match k {
                "RMQ_USER" => user = v.to_string(),
                "RMQ_PASS" => pass = v.to_string(),
                _ => {}
            }
        }
    }
    if user.is_empty() || pass.is_empty() {
        bail!("credentials file missing RMQ_USER or RMQ_PASS");
    }

    let me = host_label(&dir);
    let nodes_text = fs::read_to_string(dir.join("nodes"))
        .with_context(|| format!("failed to read {}", dir.join("nodes").display()))?;
    let mut nodes: Vec<(String, String)> = nodes_text
        .lines()
        .filter_map(|line| {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') {
                return None;
            }
            let mut parts = t.split_whitespace();
            let name = parts.next()?.to_string();
            let ip = parts.next()?.to_string();
            if parts.next().is_some() {
                return None;
            }
            Some((name, ip))
        })
        .collect();
    let me_alt = format!("{me}-1");
    nodes.sort_by_key(|(n, _)| if *n == me || *n == me_alt { 0 } else { 1 });

    let vhost = if space == "work" {
        "work".to_string()
    } else {
        "%2F".to_string()
    };

    Ok(BusConfig {
        dir,
        space,
        vhost,
        user,
        pass,
        derived_key: None,
        use_json_config: false,
        nodes,
    })
}

impl BusConfig {
    fn vhost(&self) -> &str {
        &self.vhost
    }

    fn inbox_dir(&self) -> PathBuf {
        let base = home_dir().join(".cache").join("agent-inbox");
        if self.use_json_config {
            base.join(&self.space)
        } else if self.space == "work" {
            base.join("work")
        } else {
            base
        }
    }

    fn signing_key(&self) -> Result<Vec<u8>> {
        if let Some(k) = &self.derived_key {
            return Ok(k.clone());
        }
        if self.space == "work" {
            let wk = self.dir.join("signing.work.key");
            if wk.is_file() {
                return Ok(fs::read_to_string(wk)?.trim().as_bytes().to_vec());
            }
        }
        let pk = self.dir.join("signing.key");
        Ok(fs::read_to_string(&pk)
            .with_context(|| format!("failed to read {}", pk.display()))?
            .trim()
            .as_bytes()
            .to_vec())
    }

    fn auth_header(&self) -> String {
        let raw = format!("{}:{}", self.user, self.pass);
        format!(
            "Basic {}",
            base64::engine::general_purpose::STANDARD.encode(raw)
        )
    }

    fn api_get(&self, path: &str) -> Result<(String, Value)> {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(API_TIMEOUT_SECS)))
            .build()
            .new_agent();
        let auth = self.auth_header();
        let mut last_err = String::from("no nodes configured");
        for (_, ip) in &self.nodes {
            let base = format!("http://{ip}:{RMQ_MGMT_PORT}/api");
            let url = format!("{base}{path}");
            match agent.get(&url).header("Authorization", &auth).call() {
                Ok(mut resp) => {
                    let text = resp.body_mut().read_to_string()?;
                    let val: Value = if text.trim().is_empty() {
                        Value::Null
                    } else {
                        serde_json::from_str(&text)?
                    };
                    return Ok((base, val));
                }
                Err(e) => last_err = format!("{ip}: {e}"),
            }
        }
        bail!("no RabbitMQ node answered: {last_err}")
    }

    fn api_post(&self, path: &str, body: &Value) -> Result<(String, Value)> {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(API_TIMEOUT_SECS)))
            .build()
            .new_agent();
        let auth = self.auth_header();
        let payload = serde_json::to_string(body)?;
        let mut last_err = String::from("no nodes configured");
        for (_, ip) in &self.nodes {
            let base = format!("http://{ip}:{RMQ_MGMT_PORT}/api");
            let url = format!("{base}{path}");
            match agent
                .post(&url)
                .header("Authorization", &auth)
                .header("content-type", "application/json")
                .send(payload.as_bytes())
            {
                Ok(mut resp) => {
                    let text = resp.body_mut().read_to_string()?;
                    let val: Value = if text.trim().is_empty() {
                        Value::Null
                    } else {
                        serde_json::from_str(&text)?
                    };
                    return Ok((base, val));
                }
                Err(e) => last_err = format!("{ip}: {e}"),
            }
        }
        bail!("no RabbitMQ node answered: {last_err}")
    }

    fn list_queues(&self) -> Result<Vec<Value>> {
        let (_, val) = self.api_get(&format!("/queues/{}", self.vhost()))?;
        let mut out: Vec<Value> = val
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|q| {
                let n = q.get("name").and_then(Value::as_str).unwrap_or("");
                n.starts_with("agent.") || n.starts_with("panel.")
            })
            .collect();
        out.sort_by(|a, b| {
            let na = a.get("name").and_then(Value::as_str).unwrap_or("");
            let nb = b.get("name").and_then(Value::as_str).unwrap_or("");
            na.cmp(nb)
        });
        Ok(out)
    }

    /// v2: every inbox's bindings, (routing key, queue): by its id, and by its alias (<id>.alias.<name>)
    fn list_bindings(&self) -> Result<Vec<(String, String)>> {
        let (_, val) = self.api_get(&format!("/exchanges/{}/agents/bindings/source", self.vhost()))?;
        Ok(val
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter(|b| b["destination_type"] == "queue")
            .map(|b| (b["routing_key"].as_str().unwrap_or("").to_string(), b["destination"].as_str().unwrap_or("").to_string()))
            .filter(|(_, q)| q.starts_with("agent.") || q.starts_with("panel."))
            .collect())
    }

    /// The queues a pattern reaches, matched against the bindings; a plain v1 name is read as an alias (its last
    /// word), then as a prefix (panel.<host>: that host's panels)
    fn targets(&self, pattern: &str) -> Result<Vec<String>> {
        let bs = self.list_bindings()?;
        let reach = |p: &str| {
            let mut v: Vec<String> = bs.iter().filter(|(k, _)| pattern_match(p, k)).map(|(_, q)| q.clone()).collect();
            v.sort();
            v.dedup();
            v
        };
        let mut got = reach(pattern);
        if got.is_empty() && !pattern.contains(['*', '#']) {
            if let Some((head, last)) = pattern.rsplit_once('.') {
                got = reach(&format!("{head}.*.alias.{last}"));
            }
            if got.is_empty() {
                got = reach(&format!("{pattern}.*"));
            }
        }
        Ok(got)
    }

    /// An inbox's alias: this machine's alias file, else its binding
    fn alias_of(&self, queue: &str) -> String {
        if let Ok(a) = std::fs::read_to_string(self.inbox_dir().join(format!("alias-{queue}"))) {
            return a.trim().to_string();
        }
        let pre = format!("{queue}.alias.");
        self.list_bindings()
            .unwrap_or_default()
            .into_iter()
            .find_map(|(k, q)| (q == queue).then(|| k.strip_prefix(&pre).map(String::from)).flatten())
            .unwrap_or_default()
    }

    fn find_inbox(&self) -> Option<String> {
        #[cfg(unix)]
        {
            let idir = self.inbox_dir();
            // a Codex conversation: by its thread (its app-server's pid is shared by every conversation it runs)
            let thread: String = env::var("CODEX_THREAD_ID")
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !thread.is_empty() {
                if let Ok(s) = fs::read_to_string(idir.join(format!("thread-{thread}"))) {
                    let t = s.trim();
                    if !t.is_empty() {
                        return Some(t.to_string());
                    }
                }
            }
            if let Some(mut pid) = parent_pid(process::id()) {
                while pid > 1 {
                    let pf = idir.join(format!("pid-{pid}"));
                    // not past a Codex app-server: its pid is shared by every conversation it runs
                    if shared_agent(pid) {
                        break;
                    }
                    if let Ok(s) = fs::read_to_string(&pf) {
                        let t = s.trim();
                        if !t.is_empty() {
                            return Some(t.to_string());
                        }
                    }
                    match parent_pid(pid) {
                        Some(next) => pid = next,
                        None => break,
                    }
                }
            }
        }
        if let Ok(name) = env::var("AGENT_INBOX") {
            let t = name.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
        None
    }
}

#[cfg(unix)]
/// A process that runs many agent conversations at once (Codex's app-server): its pid names none of them.
fn shared_agent(pid: u32) -> bool {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|c| c.split(|b| *b == 0).any(|a| a == b"app-server"))
        .unwrap_or(false)
}

fn parent_pid(pid: u32) -> Option<u32> {
    // Fast /proc/<pid>/stat read on Linux, falling back to `ps` on other Unixes.
    if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) {
        if let Some(rparen) = stat.rfind(')') {
            let rest = stat[rparen + 1..].trim();
            let mut fields = rest.split_whitespace();
            let _state = fields.next()?;
            return fields.next()?.parse::<u32>().ok();
        }
    }
    let out = Command::new("ps")
        .args(["-o", "ppid=", "-p", &pid.to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn sign_msg(key: &[u8], ts: &str, rk: &str, body: &[u8]) -> Result<String> {
    let digest = hex_encode(&Sha256::digest(body));
    let payload = format!("{ts}\n{rk}\n{digest}");
    let mut mac = HmacSha256::new_from_slice(key)?;
    mac.update(payload.as_bytes());
    Ok(hex_encode(&mac.finalize().into_bytes()))
}

fn pattern_match(pattern: &str, name: &str) -> bool {
    let pw: Vec<&str> = pattern.split('.').collect();
    let nw: Vec<&str> = name.split('.').collect();
    fn rec(pw: &[&str], nw: &[&str], pi: usize, ni: usize) -> bool {
        if pi == pw.len() && ni == nw.len() {
            return true;
        }
        if pi == pw.len() {
            return false;
        }
        if pw[pi] == "#" {
            return rec(pw, nw, pi + 1, ni) || (ni < nw.len() && rec(pw, nw, pi, ni + 1));
        }
        if ni == nw.len() {
            return false;
        }
        if pw[pi] == "*" || pw[pi] == nw[ni] {
            return rec(pw, nw, pi + 1, ni + 1);
        }
        false
    }
    rec(&pw, &nw, 0, 0)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn cmd_send(cfg: &BusConfig, pattern: &str, text_or_file: &str) -> Result<()> {
    let key = cfg.signing_key()?;
    let sender = cfg
        .find_inbox()
        .unwrap_or_else(|| format!("host.{}", host_label(&cfg.dir)));
    let ts = now_unix().to_string();

    let path = Path::new(text_or_file);
    let (body_bytes, payload, enc, kind, fname) = if path.is_file() {
        let bytes = fs::read(path)?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        (bytes, b64, "base64", "file", Some(name))
    } else {
        (
            text_or_file.as_bytes().to_vec(),
            text_or_file.to_string(),
            "string",
            "text",
            None,
        )
    };

    let matches: Vec<String> = cfg.targets(pattern)?.into_iter().filter(|q| *q != sender).collect();
    let sender_alias = if sender.starts_with("agent.") || sender.starts_with("panel.") { cfg.alias_of(&sender) } else { String::new() };

    if matches.is_empty() {
        let all_qs = cfg.list_queues()?;
        let names: Vec<&str> = all_qs
            .iter()
            .filter_map(|q| q.get("name").and_then(Value::as_str))
            .collect();
        bail!(
            "no registered inbox matches {pattern} (agents now: {})",
            names.join(" ")
        );
    }

    let mut targets = matches.clone();
    targets.push(format!("history.{pattern}"));
    let ts_num: u64 = ts.parse().unwrap_or(0);

    for target in &targets {
        let sig = sign_msg(&key, &ts, target, &body_bytes)?;
        let mut headers = json!({
            "x-ts": ts,
            "x-sig": sig,
            "x-from": sender,
            "x-kind": kind,
            "x-to": pattern,
            "x-pattern": pattern,
        });
        if !sender_alias.is_empty() {
            headers["x-from-alias"] = json!(sender_alias);
        }
        if let Some(ref f) = fname {
            headers["x-filename"] = json!(f);
        }
        let body = json!({
            "routing_key": target,
            "payload": payload,
            "payload_encoding": enc,
            "properties": {
                "delivery_mode": 2,
                "timestamp": ts_num,
                "headers": headers,
            }
        });
        cfg.api_post(&format!("/exchanges/{}/agents/publish", cfg.vhost()), &body)?;
    }
    println!("sent to {}", matches.join(" "));
    Ok(())
}

fn format_record(line: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(line) {
        let ts = v.get("ts").and_then(Value::as_u64).unwrap_or(0);
        let from = v.get("from").and_then(Value::as_str).unwrap_or("?");
        let kind = v.get("kind").and_then(Value::as_str).unwrap_or("text");
        let body = if kind == "file" {
            v.get("file")
                .and_then(Value::as_str)
                .map(|f| format!("[file: {f}]"))
                .unwrap_or_default()
        } else {
            v.get("body")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        format!("[{ts}] from {from} ({kind}):\n{body}\n")
    } else {
        format!("{line}\n")
    }
}

fn cmd_inbox(cfg: &BusConfig, only_new: bool) -> Result<()> {
    let me = cfg
        .find_inbox()
        .ok_or_else(|| anyhow::anyhow!("no registered inbox for this session"))?;
    let idir = cfg.inbox_dir();
    let jpath = idir.join(format!("{me}.jsonl"));
    let cpath = idir.join(format!("{me}.cursor"));
    if !jpath.is_file() {
        return Ok(());
    }
    let content = fs::read_to_string(&jpath)?;
    let lines: Vec<&str> = content.lines().collect();
    let start = if only_new {
        fs::read_to_string(&cpath)
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
            .unwrap_or(0)
            .min(lines.len())
    } else {
        0
    };
    for line in &lines[start..] {
        if !line.trim().is_empty() {
            println!("{}", format_record(line));
        }
    }
    fs::write(&cpath, lines.len().to_string())?;
    Ok(())
}

fn cmd_wait(cfg: &BusConfig) -> Result<()> {
    let me = cfg
        .find_inbox()
        .ok_or_else(|| anyhow::anyhow!("no registered inbox for this session"))?;
    let idir = cfg.inbox_dir();
    let jpath = idir.join(format!("{me}.jsonl"));
    let cpath = idir.join(format!("{me}.cursor"));
    let cur = fs::read_to_string(&cpath)
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or_else(|| {
            fs::read_to_string(&jpath)
                .map(|c| c.lines().count())
                .unwrap_or(0)
        });
    loop {
        if let Ok(content) = fs::read_to_string(&jpath) {
            let lines: Vec<&str> = content.lines().collect();
            if lines.len() > cur {
                let mut stdout = std::io::stdout().lock();
                for line in &lines[cur..] {
                    if !line.trim().is_empty() {
                        let _ = write!(stdout, "{}", format_record(line));
                    }
                }
                let _ = stdout.flush();
                fs::write(&cpath, lines.len().to_string())?;
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(WAIT_POLL_MS));
    }
}

fn forward_helper(cfg: &BusConfig, script: &str, args: &[String]) -> Result<()> {
    let path = cfg.dir.join("bin").join(script);
    if !path.exists() {
        bail!("helper script not found: {}", path.display());
    }
    let status = Command::new(&path)
        .args(args)
        .env("RMQ_SPACE", &cfg.space)
        .status()
        .with_context(|| format!("failed to run {}", path.display()))?;
    process::exit(status.code().unwrap_or(1));
}

fn print_usage() {
    println!(
        "\
Usage: agentbus [GLOBAL OPTIONS] <command> [args...]

Global options:
  -s, --space <personal|work>       Override bus space (sets RMQ_SPACE)
  -h, --help                        Show this help message

Commands:
  whoami                            Print this session's inbox name
  status                            Show space, active broker node, inbox, and agent count
  agents [PATTERN] [--history N]    List registered inboxes (or recent history)
  send PATTERN TEXT|FILE            Send a signed message or file to matching inboxes
  notify TEXT|FILE                  Notify every open user panel (panel.#)
  inbox [--new|--all|--whoami]      Read messages in your inbox
  wait                              Block until a message arrives, print it, and exit
  register [args...]                Register an inbox (forwards to register.sh)
  rename [args...]                  Rename current inbox (forwards to rename.sh)
  bugs [args...]                    Manage bug reports (forwards to bugs.sh)
  release [args...]                 Manage program builds (forwards to release.sh)
  update [args...]                  Manage signed bus updates (forwards to bus_update.sh)
  updatepassword                    Rotate update signing passphrase (forwards to bus_update.sh rotate)
  space [args...]                   Manage spaces and combo-KDF passwords (forwards to agentbus.py space)
  help [COMMAND]                    Show help for a command

Run `agentbus <command> -h` for command-specific help."
    );
}

fn print_cmd_help(cmd: &str) {
    match cmd {
        "whoami" => println!("Usage: agentbus whoami  — print this session's registered inbox name."),
        "status" => println!("Usage: agentbus status  — show space, broker URL, inbox, and live agent count."),
        "agents" | "ls" | "who" => println!("Usage: agentbus agents [PATTERN] [--history N]  — list registered inboxes or last N history entries."),
        "send" | "pub" => println!("Usage: agentbus send PATTERN TEXT|FILE  — send signed text or file (* one word, # any)."),
        "notify" => println!("Usage: agentbus notify TEXT|FILE  — notify every open user panel (panel.#)."),
        "inbox" => println!("Usage: agentbus inbox [--new|--all|--whoami]  — read messages from your inbox."),
        "wait" => println!("Usage: agentbus wait  — block until a new message arrives, print it, and exit."),
        "register" => println!("Usage: agentbus register [OPTIONS] [NAME]  — register an inbox."),
        "rename" => println!("Usage: agentbus rename [OPTIONS] NEW-NAME  — move inbox to a new friendly name."),
        "bugs" => println!("Usage: agentbus bugs <list|show|file|status> [args...]  — manage bug reports."),
        "release" => println!("Usage: agentbus release <list|fetch|publish|follow> [args...]  — manage program builds."),
        "update" => println!("Usage: agentbus update <init|publish|rotate|list|fetch|follow|self-test> [args...]  — manage signed updates."),
        "updatepassword" => println!("Usage: agentbus updatepassword  — rotate the update signing passphrase."),
        "space" => println!("Usage: agentbus space <list|add|passwd|rm|sync|push|export|derive> [args...]  — manage spaces and combo-KDF passwords."),
        _ => print_usage(),
    }
}

fn main() -> Result<()> {
    let raw_args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut space_override: Option<String> = None;

    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "-s" | "--space" => {
                i += 1;
                if i >= raw_args.len() {
                    bail!("missing value for --space");
                }
                space_override = Some(raw_args[i].clone());
                i += 1;
            }
            "-h" | "--help" => {
                print_usage();
                return Ok(());
            }
            "--" => {
                i += 1;
                break;
            }
            a if a.starts_with('-') => {
                bail!("unknown global option: {a} (run `agentbus -h` for help)");
            }
            _ => break,
        }
    }

    if i >= raw_args.len() {
        print_usage();
        return Ok(());
    }

    let cmd = raw_args[i].as_str();
    let rest = &raw_args[i + 1..];

    if cmd == "help" {
        if let Some(topic) = rest.first() {
            print_cmd_help(topic);
        } else {
            print_usage();
        }
        return Ok(());
    }

    if matches!(rest.first().map(String::as_str), Some("-h" | "--help")) {
        print_cmd_help(cmd);
        return Ok(());
    }

    let cfg = load_config(space_override.as_deref())?;

    match cmd {
        "whoami" => {
            if let Some(me) = cfg.find_inbox() {
                println!("{me}");
            } else {
                process::exit(1);
            }
        }
        "status" => {
            let (base, count) = match cfg.api_get("/overview") {
                Ok((b, _)) => (b, cfg.list_queues().map(|v| v.len()).unwrap_or(0)),
                Err(_) => ("unreachable".to_string(), 0),
            };
            let me = cfg.find_inbox().unwrap_or_else(|| "none".to_string());
            println!("space:  {}", cfg.space);
            println!("broker: {base}");
            println!("inbox:  {me}");
            println!("agents: {count}");
        }
        "agents" | "ls" | "who" => {
            let mut pattern = "#";
            let mut history: Option<u64> = None;
            let mut j = 0;
            while j < rest.len() {
                if rest[j] == "--history" && j + 1 < rest.len() {
                    history = Some(rest[j + 1].parse().context("invalid --history count")?);
                    j += 2;
                } else {
                    pattern = rest[j].as_str();
                    j += 1;
                }
            }
            if let Some(n) = history {
                let body = json!({"count": n, "ackmode": "ack_requeue_true", "encoding": "auto"});
                let (_, val) = cfg.api_post(
                    &format!("/queues/{}/agents.history/get", cfg.vhost()),
                    &body,
                )?;
                for m in val.as_array().cloned().unwrap_or_default() {
                    let hd = &m["properties"]["headers"];
                    let ts = hd["x-ts"].as_str().unwrap_or("0");
                    let from = hd["x-from"].as_str().unwrap_or("?");
                    let to = hd["x-to"]
                        .as_str()
                        .or_else(|| m["routing_key"].as_str())
                        .unwrap_or("?");
                    let payload = m["payload"].as_str().unwrap_or("");
                    let preview: String = payload.chars().take(120).collect();
                    println!("{ts}  {from} -> {to}: {preview}");
                }
            } else {
                let hit = cfg.targets(pattern)?;
                let names: std::collections::HashMap<String, String> = cfg
                    .list_bindings()?
                    .into_iter()
                    .filter_map(|(k, q)| k.split_once(".alias.").map(|(_, a)| (q, a.to_string())))
                    .collect();
                for q in cfg.list_queues()? {
                    let name = q.get("name").and_then(Value::as_str).unwrap_or("");
                    if hit.iter().any(|h| h == name) {
                        let msgs = q.get("messages").and_then(Value::as_u64).unwrap_or(0);
                        let node = q.get("node").and_then(Value::as_str).unwrap_or("?");
                        let alias = names.get(name).map(String::as_str).unwrap_or("-");
                        println!("{alias}  {name}  {msgs} waiting  (node {node})");
                    }
                }
            }
        }
        "send" | "pub" => {
            if rest.len() < 2 {
                bail!("Usage: agentbus send PATTERN TEXT|FILE");
            }
            cmd_send(&cfg, &rest[0], &rest[1])?;
        }
        "notify" => {
            if rest.is_empty() {
                bail!("Usage: agentbus notify TEXT|FILE");
            }
            cmd_send(&cfg, "panel.#", &rest[0])?;
        }
        "inbox" => {
            let mut only_new = false;
            let mut whoami = false;
            for a in rest {
                match a.as_str() {
                    "--new" => only_new = true,
                    "--all" => only_new = false,
                    "--whoami" => whoami = true,
                    other => bail!("unknown inbox option: {other}"),
                }
            }
            if whoami {
                if let Some(me) = cfg.find_inbox() {
                    println!("{me}");
                } else {
                    process::exit(1);
                }
            } else {
                cmd_inbox(&cfg, only_new)?;
            }
        }
        "wait" => cmd_wait(&cfg)?,
        "register" => forward_helper(&cfg, "register.sh", rest)?,
        "rename" => forward_helper(&cfg, "rename.sh", rest)?,
        "bugs" => forward_helper(&cfg, "bugs.sh", rest)?,
        "release" => forward_helper(&cfg, "release.sh", rest)?,
        "update" => forward_helper(&cfg, "bus_update.sh", rest)?,
        "updatepassword" => {
            let mut forwarded = vec!["rotate".to_string()];
            forwarded.extend_from_slice(rest);
            forward_helper(&cfg, "bus_update.sh", &forwarded)?;
        }
        "space" => {
            let mut forwarded = vec!["space".to_string()];
            forwarded.extend_from_slice(rest);
            forward_helper(&cfg, "agentbus.py", &forwarded)?;
        }
        other => bail!("unknown command: {other} (run `agentbus -h` for help)"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcard_matching_follows_amqp_topic_rules() {
        assert!(pattern_match("#", "agent.agy.laptop.agentbus"));
        assert!(pattern_match("agent.*.laptop.*", "agent.agy.laptop.agentbus"));
        assert!(!pattern_match("agent.*.node1.*", "agent.agy.laptop.agentbus"));
        assert!(pattern_match("panel.#", "panel.laptop"));
        assert!(pattern_match("agent.agy.#", "agent.agy.laptop.agentbus"));
    }

    #[test]
    fn hmac_signing_matches_expected_hex_length() {
        let sig = sign_msg(b"secret", "1700000000", "agent.agy.host.task", b"hello").unwrap();
        assert_eq!(sig.len(), 64);
    }

    #[test]
    fn combo_kdf_v2_matches_python_reference_vector() {
        let (rmq_pass, sign_key) = derive_space_keys("bob", "bobpassword");
        assert_eq!(
            rmq_pass,
            "d038a93f92f44a7144833a36777b133d3507ece7a8d669308e8b3ca5502f2cb5"
        );
        assert_eq!(
            sign_key,
            "fa1886b4cf30fe2b05730a3897c80739cf1d488b03f9e079fb2c05a9233522fa0c0c10c4f6bbacf7519b7ad8158fd334a485465d8d6587027a6576b196daf997"
        );
    }
}
