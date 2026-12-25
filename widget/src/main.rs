//! agents-widget: a Wayland overlay (wl.rs; a window on Windows: win.rs, winbus.rs) of the agent bus (README.md
//! beside this crate). It lists every agent with an inbox
//! now - its name, folder, node and the messages waiting - with the cluster's nodes along the top, and has a line to
//! type a message: Up/Down picks who gets it ("everyone" is `agent.#`), Enter sends it (through
//! ~/Scripts/pubsub_pub.sh, which signs it), Esc closes. While open it has an inbox of its own
//! (agent.user.<host>.widget), so the agents' replies show at the bottom.
//!
//! Run it again while it is open and it closes (a toggle): bind it to a key, e.g. niri's `Mod+Z { spawn
//! "agents-widget"; }`. The same stack as WayWidget: smithay-client-toolkit's layer shell, Cairo onto a shm buffer.

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod md;
mod swipe;
mod pdf;
/// LCARS TypeScript programs an agent sends (specs/lcars-ts.md)
mod prog;
mod proghost;
mod errs;
mod mesh;
mod voice;
mod media;
#[cfg(not(web))]
mod store;
/// (a page keeps no database: its bus is made up)
#[cfg(web)]
mod store {
    pub(crate) const BUS: &str = "bus";
    #[derive(Clone, Debug, Default)]
    pub(crate) struct Usage {
        pub db: u64,
        pub spaces: Vec<(String, i64, i64)>,
        pub bus: i64,
        pub logs: i64,
        pub parts: Vec<(&'static str, u64, u64)>,
    }
    pub(crate) fn open() -> bool { false }
    pub(crate) fn ready() -> bool { false }
    pub(crate) fn ingest(_: &std::path::Path, _: &str) -> usize { 0 }
    pub(crate) fn add_bus(_: &str, _: &[super::Entry]) {}
    pub(crate) fn messages(_: &str, _: &str, _: usize) -> Option<Vec<super::Entry>> { None }
    pub(crate) fn outbox() -> Option<Vec<serde_json::Value>> { None }
    pub(crate) fn sent_texts(_: usize) -> Vec<String> { vec![] }
    pub(crate) fn save_outbox(_: &[serde_json::Value]) -> bool { false }
    pub(crate) fn usage() -> Usage { Usage::default() }
    pub(crate) fn human(b: u64) -> String { format!("{b} B") }
    pub(crate) fn db_file() -> std::path::PathBuf { std::path::PathBuf::new() }
}

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cairo::{Context as Cr, FontSlant, FontWeight, Format, ImageSurface};
#[cfg(linux_desk)]
mod wl;
#[cfg(linux_desk)]
use wl::{on_term, on_toggle, plat_main, wake, KeyEvent, Plat, Sender};
#[cfg(windows)]
mod win;
#[cfg(all(api_bus, not(web)))]
mod winbus;
// in a page the bus is made up (webbus.rs): the same calls
#[cfg(web)]
use webbus as winbus;
#[cfg(windows)]
mod winupdate;
#[cfg(windows)]
use win::{plat_main, wake, KeyEvent, Plat, Sender};
#[cfg(windows)]
use win as sys;
#[cfg(droid)]
mod ears;
#[cfg(droid)]
pub(crate) mod android;
#[cfg(droid)]
use android as sys;
#[cfg(droid)]
use android::{plat_main, wake, KeyEvent, Plat, Sender};
mod busform;
use xkeysym::Keysym;
#[cfg(web)]
pub(crate) mod web;
#[cfg(web)]
use web as sys;
#[cfg(web)]
use web::{plat_main, wake, KeyEvent, Plat, Sender};
#[cfg(web)]
mod webbus;

/// Work in the background, the panel not waiting for it: a thread; in a page (one thread), a job after the next frame
pub(crate) fn spawn(f: impl FnOnce() + Send + 'static) {
    #[cfg(not(web))]
    std::thread::spawn(f);
    #[cfg(web)]
    web::later(f);
}

const W: u32 = 1040;
const H: u32 = 660;
const EVERYONE: &str = "agent.#";
/// yy.mmdd.## for a release (build.rs)
const VERSION: &str = env!("PANEL_VERSION");
/// A Hull button's label: this far from its south and east edges
const LABEL_PAD: f64 = 9.0;
/// The west rail in ALL MESSAGES: no targets, only the Hull's C
const RAIL_SHUT: f64 = 40.0;
/// Narrower than this, the panel is laid out for a phone
const NARROW: f64 = 640.0;

/// The local calendar time of a Unix time
fn local_tm(t: i64) -> libc::tm {
    let t = t as libc::time_t;
    // SAFETY: localtime into a zeroed struct of ours
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        #[cfg(unix)]
        libc::localtime_r(&t, &mut tm);
        #[cfg(windows)]
        libc::localtime_s(&mut tm, &t);
        tm
    }
}

/// A message's local time, HH:MM
fn clock(ts: i64) -> String {
    let tm = local_tm(ts);
    // under 20 minutes old: how long ago; else the time of day in 12 hours (a date when not today)
    let age = now_secs() as i64 - ts;
    if (0..60).contains(&age) {
        return "just now".into();
    }
    if (60..20 * 60).contains(&age) {
        return format!("{} min ago", age / 60);
    }
    let (h, ampm) = match tm.tm_hour {
        0 => (12, "AM"),
        1..=11 => (tm.tm_hour, "AM"),
        12 => (12, "PM"),
        _ => (tm.tm_hour - 12, "PM"),
    };
    let today = local_tm(now_secs() as i64);
    if today.tm_yday != tm.tm_yday || today.tm_year != tm.tm_year {
        const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
        format!("{} {} {}:{:02} {ampm}", MONTHS[tm.tm_mon.clamp(0, 11) as usize], tm.tm_mday, h, tm.tm_min)
    } else {
        format!("{}:{:02} {ampm}", h, tm.tm_min)
    }
}

// ---- the bus: what the management API says -------------------------------------------------------------------------

#[derive(Clone, Default, Debug, PartialEq)]
struct Agent {
    name: String,
    /// the names it had before (renames, newest first: its inbox's agent-previous)
    previous: Vec<String>,
    dir: String,
    node: String,
    waiting: i64,
}

#[derive(Clone, Default, Debug, PartialEq)]
struct Snapshot {
    nodes: Vec<(String, bool)>,
    agents: Vec<Agent>,
    error: String,
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).unwrap_or_else(|_| "/".into()))
}

fn bus_dir() -> PathBuf {
    home().join(".config/rabbitmq")
}

/// Reserved keys in `config.json` that are metadata rather than space passwords.
const RESERVED_CONFIG_KEYS: &[&str] = &["rabbitmq", "name", "host", "host_label", "updates_pub"];

fn config_json_path() -> PathBuf {
    if let Ok(p) = std::env::var("AGENTBUS_CONFIG") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    bus_dir().join("config.json")
}

fn load_json_config() -> Option<serde_json::Map<String, serde_json::Value>> {
    let text = fs::read_to_string(config_json_path()).ok()?;
    serde_json::from_str::<serde_json::Value>(&text).ok()?.as_object().cloned()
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

/// Configured spaces in display order (from `config.json`, else legacy `personal`/`work`).
fn configured_spaces() -> Vec<String> {
    if let Some(obj) = load_json_config() {
        let spaces: Vec<String> = obj
            .iter()
            .filter(|(k, _)| !RESERVED_CONFIG_KEYS.contains(&k.as_str()))
            .filter_map(|(k, v)| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(|_| k.clone()))
            .collect();
        if !spaces.is_empty() {
            return spaces;
        }
    }
    if work_only() {
        vec!["work".into()]
    } else {
        vec!["personal".into(), "work".into()]
    }
}

fn default_space() -> String {
    let spaces = configured_spaces();
    if spaces.iter().any(|s| s == "personal") {
        "personal".into()
    } else {
        spaces.into_iter().next().unwrap_or_else(|| "personal".into())
    }
}

/// The space the panel currently shows (e.g. `personal`, `work`, `bob`).
fn space_cell() -> &'static std::sync::Mutex<String> {
    static CELL: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();
    CELL.get_or_init(|| std::sync::Mutex::new(default_space()))
}

/// Set when the space changed: the bus readers read again at once.
static SPACE_CHANGED: AtomicBool = AtomicBool::new(false);

fn current_space() -> String {
    space_cell().lock().unwrap().clone()
}

fn set_current_space(space: &str) {
    *space_cell().lock().unwrap() = space.to_string();
}

/// Legacy work-only marker (when `config.json` is not used).
fn work_only() -> bool {
    load_json_config().is_none() && bus_dir().join("space-only").is_file()
}

fn is_work() -> bool {
    current_space() == "work"
}

/// The vhost as it goes in a management API path.
fn space_vhost(space: &str) -> String {
    if load_json_config().is_some() {
        space.to_string()
    } else if space == "work" {
        "work".into()
    } else {
        "%2F".into()
    }
}

fn base_inbox_dir() -> PathBuf {
    home().join(".cache/agent-inbox")
}

/// A space's inboxes folder: `~/.cache/agent-inbox/<space>` (with `config.json`), else legacy layout.
fn inbox_dir(space: &str) -> PathBuf {
    let d = base_inbox_dir();
    if load_json_config().is_some() {
        d.join(space)
    } else if space == "work" {
        d.join("work")
    } else {
        d
    }
}

#[cfg(linux_desk)]
/// A bus script (`~/Scripts/NAME`) run in the given space: `RMQ_SPACE` set explicitly, never inherited.
fn bus_script(name: &str, space: &str) -> Command {
    let mut c = Command::new(home().join("Scripts").join(name));
    c.env("RMQ_SPACE", space);
    c
}

/// Derives `(rmq_pass_64hex, sign_key_128hex)` using `agentbus-kdf-v2`:
/// `scrypt(N=32768, r=8, p=1, dklen=64)` + dual-family `HMAC-SHA-512 XOR SHA3-512`,
/// cached locally at `~/.cache/agent-inbox/.kdf-v2-cache.json` (mode 0600).
fn derive_space_keys(space: &str, password: &str) -> (String, String) {
    use hmac::{Hmac, Mac};
    use sha2::{Digest, Sha512};
    use sha3::Sha3_512;

    let to_hex = |b: &[u8]| -> String { b.iter().map(|x| format!("{x:02x}")).collect() };
    let mut ck = Sha3_512::new();
    ck.update(space.as_bytes());
    ck.update([0u8]);
    ck.update(password.as_bytes());
    let cache_key = to_hex(&ck.finalize());
    let cache_path = base_inbox_dir().join(".kdf-v2-cache.json");

    let mut cache_map = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&t).ok())
        .unwrap_or_default();
    if let Some(hit) = cache_map.get(&cache_key) {
        if let (Some(rmq), Some(sign)) = (hit["rmq"].as_str(), hit["sign"].as_str()) {
            if !rmq.is_empty() && !sign.is_empty() {
                return (rmq.to_string(), sign.to_string());
            }
        }
    }

    let salt = format!("agentbus-kdf-v2:{space}");
    let params = scrypt::Params::new(15, 8, 1, 64).expect("static scrypt params");
    let mut seed = [0u8; 64];
    scrypt::scrypt(password.as_bytes(), salt.as_bytes(), &params, &mut seed).expect("64-byte seed");

    let combo = |domain: &str| -> String {
        let mut mac = Hmac::<Sha512>::new_from_slice(&seed).expect("HMAC accepts any key");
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
        to_hex(&out)
    };

    let rmq_pass = combo(&format!("rmq-v2:{space}"))[..64].to_string();
    let sign_key = combo(&format!("sign-v2:{space}"));

    let _ = fs::create_dir_all(base_inbox_dir());
    cache_map.insert(cache_key, serde_json::json!({"rmq": rmq_pass, "sign": sign_key}));
    if let Ok(serialized) = serde_json::to_string(&serde_json::Value::Object(cache_map)) {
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

fn credentials_for(space: &str) -> Option<(String, String)> {
    if let Some(obj) = load_json_config() {
        if let Some(pw) = obj.get(space).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            return Some((format!("agents-{space}"), derive_space_keys(space, pw).0));
        }
        let first = configured_spaces().into_iter().next()?;
        let pw = obj.get(&first)?.as_str()?.trim();
        return Some((format!("agents-{first}"), derive_space_keys(&first, pw).0));
    }
    let text = fs::read_to_string(bus_dir().join("credentials")).ok()?;
    let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(&format!("{k}=")).map(str::to_string));
    Some((get("RMQ_USER")?, get("RMQ_PASS")?))
}

fn credentials() -> Option<(String, String)> {
    credentials_for(&current_space())
}

fn host_label() -> String {
    // ~/.config/rabbitmq/host-label when there is one (rmq_lib.sh rmq_host_label), else the short hostname
    let label: String = fs::read_to_string(bus_dir().join("host-label"))
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' })
        .collect();
    let label = label.trim_matches('-').to_string();
    if !label.is_empty() {
        return label;
    }
    #[cfg(unix)]
    let h = fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim().to_string();
    #[cfg(windows)]
    let h = std::env::var("COMPUTERNAME").unwrap_or_default().to_lowercase();
    h.split('.').next().unwrap_or("host").to_string()
}

/// The nodes, this machine's first: (name, tailscale ip).
fn nodes() -> Vec<(String, String)> {
    if let Some(obj) = load_json_config() {
        if let Some(rmq) = obj.get("rabbitmq") {
            let mut v = Vec::new();
            match rmq {
                serde_json::Value::Array(arr) => {
                    for (idx, item) in arr.iter().enumerate() {
                        if let Some(s) = item.as_str() {
                            let h = parse_rabbitmq_host(s);
                            if !h.is_empty() {
                                v.push((format!("node{}", idx + 1), h));
                            }
                        }
                    }
                }
                serde_json::Value::String(s) => {
                    for (idx, part) in s.split(|c: char| c.is_whitespace() || c == ',').filter(|p| !p.is_empty()).enumerate() {
                        let h = parse_rabbitmq_host(part);
                        if !h.is_empty() {
                            v.push((format!("node{}", idx + 1), h));
                        }
                    }
                }
                _ => {}
            }
            if !v.is_empty() {
                return v;
            }
        }
    }
    let me = host_label();
    let mut v: Vec<(String, String)> = fs::read_to_string(bus_dir().join("nodes"))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some((it.next()?.to_string(), it.next()?.to_string()))
        })
        .collect();
    v.sort_by_key(|(n, _)| if *n == me || *n == format!("{me}-1") { 0 } else { 1 });
    v
}

/// A node as listed: a name or address (the management port, 15672), or name:port
fn api_url(node: &str, path: &str) -> String {
    if node.matches(':').count() == 1 {
        format!("http://{node}/api{path}")
    } else {
        format!("http://{node}:15672/api{path}")
    }
}

fn get_json(ip: &str, path: &str, auth: &str) -> anyhow::Result<serde_json::Value> {
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(3))).build().into();
    let mut r = agent.get(&api_url(ip, path)).header("Authorization", auth).call()?;
    Ok(serde_json::from_str(&r.body_mut().read_to_string()?)?)
}

/// What the bus looks like now, from the first node that answers.
/// A made-up bus for `--snapshot FILE --demo`: nodes, agents and a conversation that name no real machine or person.
fn demo(app: &mut App) {
    let a = |name: &str, dir: &str, node: &str, waiting: i64| Agent { name: name.into(), previous: Vec::new(), dir: dir.into(), node: node.into(), waiting };
    app.snap = Snapshot {
        nodes: ["laptop-1", "node1", "node2", "node3", "node4"].iter().map(|n| (n.to_string(), true)).collect(),
        agents: vec![
            a("agent.claude.laptop.agentbus", "~/src/agentbus", "laptop-1", 0),
            a("agent.claude.node1.qwen4-port", "~/src/llama", "node1", 0),
            a("agent.codex.node2.render-farm", "~/src/blender-jobs", "node2", 1),
            a("agent.agy.node3.website", "~/src/site", "node3", 0),
            a("agent.claude.node4.backup-audit", "~/ops", "node4", 0),
            a("panel.tablet", "~", "node3", 0),
        ],
        error: String::new(),
    };
    app.rail_w = 245.0;
    app.me = "panel.laptop".into();
    app.user_name = "Captain".into();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let e = |ago: i64, from: &str, to: &str, body: &str| Entry { ts: now - ago, from: from.into(), to: to.into(), body: body.into(), file: None, space: "personal".into() };
    let q = "agent.claude.node1.qwen4-port";
    app.msgs = vec![
        e(86400, "agent.claude.node2.docs-writer", "panel.laptop", "The guide is written. Signing off."),
        e(3600, "panel.laptop", q, "How is the port going?"),
        e(3400, q, "panel.laptop", "**Status**: the GPU kernels build; 41 of 44 tests pass. The 3 failing ones are the rotary embedding at long context - on it."),
        e(2200, q, "panel.laptop", "Found it: the angle was computed in `f16` and lost precision past 32k tokens.\n\n```rust\nlet theta = (pos as f32) * inv_freq[i]; // was f16\n```\n\nAll 44 pass now."),
        e(2000, "panel.laptop", q, "Nice. Benchmark it against the old build?"),
        e(900, q, "panel.laptop", "| context | old | new |\n|---|---|---|\n| 4k | 112 tok/s | 131 tok/s |\n| 32k | 64 tok/s | 88 tok/s |\n| 128k | 19 tok/s | 41 tok/s |\n\nAsked **render-farm** on node2 to rerun it on its card."),
        e(300, "panel.laptop", q, "Ship it."),
        e(120, "agent.codex.node2.render-farm", "panel.laptop", "Frames 1-240 rendered. Want me to start the 4K pass tonight?"),
    ];
    // STORAGE in the menu: made-up figures as well
    app.usage = Some(store::Usage {
        db: 1_363_968,
        spaces: vec![("personal".into(), 1995, 633_000), ("work".into(), 208, 41_000)],
        bus: 100,
        logs: 32,
        parts: vec![("FILES RECEIVED", 38_400_000, 690), ("FILES SENT", 34_100_000, 210), ("BUG REPORTS", 16_200_000, 40), ("LOGS (HANDED OVER)", 1_010_000, 52), ("PROGRAMS", 2_400_000, 12), ("CACHE", 5_600_000, 31)],
    });
    app.selected = 2;
}

fn snapshot(space: &str) -> Snapshot {
    use base64::Engine as _;
    let Some((user, pass)) = credentials_for(space) else {
        return Snapshot { error: format!("no {}/config.json: the bus is not set up here (setup.sh)", bus_dir().display()), ..Default::default() };
    };
    let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")));
    let mut last = String::from("no nodes listed");
    for (_, ip) in nodes() {
        let listed = get_json(&ip, "/nodes?columns=name,running", &auth)
            .or_else(|_| get_json(&ip, "/overview?columns=node", &auth).map(|v| serde_json::json!([{"name": v["node"], "running": true}])));
        let nodes = match listed {
            Ok(v) => v,
            Err(e) => {
                last = format!("{ip}: {e}");
                continue;
            }
        };
        let queues = get_json(&ip, &format!("/queues/{}?columns=name,messages,arguments,node", space_vhost(space)), &auth).unwrap_or(serde_json::json!([]));
        // v2: who is called what, from the alias bindings (<queue>.alias.<name>)
        if let Ok(bs) = get_json(&ip, &format!("/exchanges/{}/agents/bindings/source", space_vhost(space)), &auth) {
            for b in bs.as_array().into_iter().flatten() {
                let (k, q) = (b["routing_key"].as_str().unwrap_or(""), b["destination"].as_str().unwrap_or(""));
                if let Some(a) = k.strip_prefix(&format!("{q}.alias.")) {
                    set_alias(q, a);
                }
            }
        }
        let s = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        let mut snap = Snapshot::default();
        for n in nodes.as_array().into_iter().flatten() {
            snap.nodes.push((s(n, "name").trim_start_matches("rabbit@").to_string(), n.get("running").and_then(|x| x.as_bool()).unwrap_or(false)));
        }
        for q in queues.as_array().into_iter().flatten() {
            let name = s(q, "name");
            // agents, and the user's other panels (panel.<host>: they can be messaged too)
            if !(name.starts_with("agent.") || is_panel(&name)) {
                continue;
            }
            let dir = q.get("arguments").map(|a| s(a, "agent-dir")).unwrap_or_default();
            let previous = q.get("arguments").map(|a| s(a, "agent-previous")).unwrap_or_default().split(',').filter(|p| !p.is_empty()).map(String::from).collect();
            snap.agents.push(Agent { name, previous, dir, node: s(q, "node").trim_start_matches("rabbit@").to_string(), waiting: q.get("messages").and_then(|m| m.as_i64()).unwrap_or(0) });
        }
        snap.agents.sort_by(|a, b| a.name.cmp(&b.name));
        return snap;
    }
    Snapshot { error: format!("no node answers ({last})"), ..Default::default() }
}

/// The bus's health as markdown (tables of the nodes and the queues), from the management API - what the menu shows.
fn health(space: &str) -> String {
    use base64::Engine as _;
    if work_only() {
        return "*The cluster's health needs the full login: this machine is on work only.*".into();
    }
    let Some((user, pass)) = credentials_for(space) else { return "*The bus is not set up on this machine.*".into() };
    let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")));
    let gb = |b: f64| if b >= 1e9 { format!("{:.1} GB", b / 1e9) } else if b >= 1e6 { format!("{:.0} MB", b / 1e6) } else { format!("{:.0} KB", b / 1e3) };
    let up = |ms: f64| {
        let m = (ms / 60000.0) as u64;
        if m >= 1440 { format!("{}d {}h", m / 1440, (m % 1440) / 60) } else if m >= 60 { format!("{}h {}m", m / 60, m % 60) } else { format!("{m}m") }
    };
    let f = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0);
    let st = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    for (name, ip) in nodes() {
        let Ok(nodes) = get_json(&ip, "/nodes?columns=name,running,mem_used,mem_limit,mem_alarm,disk_free,disk_free_limit,disk_free_alarm,fd_used,fd_total,proc_used,proc_total,uptime", &auth) else { continue };
        let queues = get_json(&ip, &format!("/queues/{}?columns=name,type,messages,messages_unacknowledged,memory,consumers,node,members,online", space_vhost(space)), &auth).unwrap_or(serde_json::json!([]));
        let ov = get_json(&ip, "/overview?columns=rabbitmq_version,erlang_version,object_totals,message_stats", &auth).unwrap_or(serde_json::json!({}));
        let mut md = String::new();
        let rate = |k: &str| ov.get("message_stats").and_then(|m| m.get(k)).and_then(|d| d.get("rate")).and_then(|r| r.as_f64()).unwrap_or(0.0);
        let tot = |k: &str| ov.get("object_totals").and_then(|o| o.get(k)).and_then(|x| x.as_u64()).unwrap_or(0);
        md += &format!(
            "RabbitMQ **{}** (Erlang {}) · asked **{name}** · {} connections · {} queues · publishing {:.1}/s · delivering {:.1}/s\n\n",
            st(&ov, "rabbitmq_version"),
            st(&ov, "erlang_version"),
            tot("connections"),
            tot("queues"),
            rate("publish"),
            rate("deliver_get")
        );
        md += "| node | state | memory | disk free | file handles | processes | up |\n|---|---|---|---|---|---|---|\n";
        for n in nodes.as_array().into_iter().flatten() {
            let running = n.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
            let alarms: Vec<&str> = [("memory alarm", "mem_alarm"), ("disk alarm", "disk_free_alarm")].iter().filter(|(_, k)| n.get(*k).and_then(|x| x.as_bool()).unwrap_or(false)).map(|(l, _)| *l).collect();
            let state = if !running { "**down**".to_string() } else if alarms.is_empty() { "up".into() } else { format!("**{}**", alarms.join(", ")) };
            if running {
                md += &format!(
                    "| {} | {} | {} of {} ({:.0}%) | {} | {} / {} | {} / {} | {} |\n",
                    st(n, "name").trim_start_matches("rabbit@"),
                    state,
                    gb(f(n, "mem_used")),
                    gb(f(n, "mem_limit")),
                    100.0 * f(n, "mem_used") / f(n, "mem_limit").max(1.0),
                    gb(f(n, "disk_free")),
                    f(n, "fd_used") as u64,
                    f(n, "fd_total") as u64,
                    f(n, "proc_used") as u64,
                    f(n, "proc_total") as u64,
                    up(f(n, "uptime"))
                );
            } else {
                md += &format!("| {} | {} | | | | | |\n", st(n, "name").trim_start_matches("rabbit@"), state);
            }
        }
        md += "\n| queue | type | waiting | unacked | memory | readers | replicas |\n|---|---|---|---|---|---|---|\n";
        let mut qs: Vec<&serde_json::Value> = queues.as_array().map(|a| a.iter().collect()).unwrap_or_default();
        qs.sort_by_key(|q| st(q, "name"));
        for q in qs {
            let reps = match (q.get("members").and_then(|m| m.as_array()), q.get("online").and_then(|m| m.as_array())) {
                (Some(m), Some(o)) => format!("{} of {}", o.len(), m.len()),
                _ => format!("on {}", st(q, "node").trim_start_matches("rabbit@")),
            };
            md += &format!(
                "| {} | {} | {} | {} | {} | {} | {} |\n",
                st(q, "name"),
                st(q, "type"),
                f(q, "messages") as u64,
                f(q, "messages_unacknowledged") as u64,
                gb(f(q, "memory")),
                f(q, "consumers") as u64,
                reps
            );
        }
        return md;
    }
    "*No node of the bus answers.*".into()
}

// ---- the look: themes, scale, what a click hits -------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Theme {
    Lcars,
    Dark,
}

/// What a click on a part of the panel does
#[derive(Clone, Debug)]
enum Hit {
    Target(usize),
    /// the space buttons (PERSONAL, WORK, BOB, ...): the space shown
    Space(String),
    /// a message: opened in the viewer (its text, its file, optional index in cards, optional card rect)
    /// a link in a message: opened in the browser
    OpenUrl(String),
    /// the media player: PLAY / PAUSE, and its time bar (a click seeks)
    MediaToggle,
    MediaBar,
    /// the conversation's NOT SENT messages taken away
    Discard,
    /// ALL PANELS over the line
    AnswerAll,
    /// STORAGE: measured again
    Storage,
    OpenCard(String, String, Option<PathBuf>, Option<usize>, Option<(f64, f64, f64, f64)>),
    /// viewer: step to previous (-1) or next (+1) message
    ViewNav(i32),
    /// forward/share drawer: send directly to this target, or close drawer
    ForwardTo(String),
    ForwardClose,
    /// bottom-right node button: toggle filtering SEND TO to this node
    NodeFilter(String),
    /// menu: show/hide offline agents older than N days
    HideOffline(bool),
    OfflineDays(u32),
    /// menu: how many days the bus keeps this panel's inbox while it is closed or offline
    KeepDays(u32),
    /// send what is typed (the SEND button)
    Send,
    /// QA: open the pane to file a bug; take a screenshot; drop an attached file; file it; cancel; read a report
    Qa,
    QaScreen,
    QaRemove(usize),
    QaSubmit,
    QaCancel,
    QaBug(String),
    /// QA: who the report goes to
    QaTarget(String),
    /// QA: mark regions on an attached picture (open it large); undo the last box; keep the marks; drop them
    QaMark(usize),
    MarkUndo,
    MarkDone,
    MarkCancel,
    /// a program's button or toggle (its id); a canvas or slider it draws (its id, whether a slider)
    Prog(String),
    ProgPtr(String, bool),
    /// a program: run it (or again); trust its code and run it; show its source
    ProgRun,
    ProgTrust,
    ProgSource,
    /// a program: MODIFY (the line to say what to change, or away again); send the change asked for
    ProgModify,
    ProgModifySend,
    /// a program: a newer version of it came (the same name from its sender): open that one
    ProgUpdate,
    /// the folder a program asks for: 0 deny, 1 allow once, 2 always allow
    ProgFolder(u8),
    /// the viewer's controls
    ViewFont(f64),
    ViewCopy,
    ViewExternal,
    /// the viewer's file to another app (Android's share sheet)
    ViewShare,
    /// the viewer's picture (or file) itself onto the clipboard
    ViewCopyFile,
    /// SPEAK: what is open read aloud (STOP while it is)
    ViewSpeak,
    /// NARRATE: messages read aloud as they arrive
    Narrate(bool),
    ViewClose,
    /// SAVE: the viewer's file kept where the user says (the phone's picker) or in Downloads (the desktop)
    ViewSave,
    /// a picture or a PDF's page: zoom out (-1), to fit (0), in (1)
    ViewZoom(i32),
    /// a PDF: the page before (-1) or after (1)
    ViewPage(i32),
    /// the picture itself (dragged to pan; a double click zooms)
    ViewImage,
    /// the message opened in full, into the line to type in (its file attached), to send on to someone else
    ViewForward,
    /// pin the panel as a window the window manager places (or back to an overlay)
    Pin,
    /// the panel fills the screen (or back to its size)
    Full,
    /// the on-screen keyboard: shown or hidden; a key's text; shift; the symbols; backspace; enter (sends); hide
    Keys,
    Key(String),
    KeyShift,
    KeyBack,
    KeyEnter,
    /// caps lock; the caret one character left or right
    KeyCaps,
    /// one of the other words a swipe may have meant: in place of the one it put in
    SwipeAlt(usize),
    KeyLeft,
    KeyRight,
    /// hold to talk: speech to text (sttme) into the line while held, transcribed when let go
    Talk,
    /// the QA report's text (a tap on a touch screen brings the keyboard)
    QaText,
    /// the reading text's face ("" = the default)
    SetFont(String),
    /// a page of older messages (the OLDER ABOVE button)
    PageUp,
    /// the navigation on the right (true) or the left
    Mirror(bool),
    /// the UI sounds on or off
    Sounds(bool),
    /// the UI sounds' volume, in percent
    SfxVol(u32),
    /// VOICE SPEED: a percentage of piper-lcars's LCARS pace
    VoiceSpeed(u32),
    VoiceVol(u32),
    /// the rail's line item for the full text shown (a tap closes it: back to the conversation)
    ViewShown,
    /// the font list: open / closed; all the system's faces or the Nerd Fonts only
    FontOpen,
    FontAll,
    /// drop what is attached
    Unattach,
    /// ATTACH (beside STT): a file for the message - the phone's own picker, else the LCARS file browser
    Attach,
    /// a narrow pane's SEND TO (0) and OPT (1): their pane opened or closed
    Pick(u8),
    /// SAVE's browser: save the file here, under the name typed
    SaveHere,
    /// SEARCH (the option row): its box under the heading, opened or closed; the box itself (the keys go to it)
    Search,
    SearchBox,
    /// the file browser: leave it; a place (PICTURES, DOWNLOADS...); the folder above; an entry (a folder opens, a
    /// file is attached)
    BrowseClose,
    BrowseTo(PathBuf),
    BrowseUp,
    BrowsePick(usize),
    /// restart into the newly installed build
    Update,
    /// the server and keys: open it; one of its fields; paste into one; paste a whole bus file; work only; try and save;
    /// close
    BusForm,
    /// NAME: the conversation's inbox (an agent, a panel) gets a name, typed in the input line
    Name,
    /// SETTINGS' PANEL NAME: this panel's own
    NamePanel,
    /// the naming pane: its field, SET, CANCEL
    NameField,
    NameSet,
    NameCancel,
    FormField(usize),
    FormPaste(usize),
    FormFile,
    /// Android: a bus file picked from the phone's files
    #[cfg_attr(not(droid), allow(dead_code))]
    FormOpen,
    FormSave,
    FormClose,
    /// a phone: its own keyboard, the clipboard onto the line
    /// the menu: the phone's own keyboard for typing, or the panel's
    AndroidInput(bool),
    PasteLine,
    /// back to the newest message (from scrolled up)
    ToNewest,
    Input,
    Menu,
    /// the message list's tab: false "to me", true "live"
    View(bool),
    SetTheme(Theme),
    SetZoom(f64),
    Close,
}

const ZOOMS: [f64; 12] = [0.75, 0.8, 0.85, 0.9, 0.95, 1.0, 1.05, 1.1, 1.25, 1.5, 1.75, 2.0];

// LCARS: the LCARS palette and type this theme follows
const LCARS_FONT: &str = "Antonio";
/// The navigation (the rail, the arms' order) on the right: the LCARS geometry mirrored, the Fill's content as it is
static MIRROR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn mirrored() -> bool {
    MIRROR.load(Ordering::Relaxed)
}

fn load_mirror() -> bool {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["mirror"].as_bool().unwrap_or(false)
}

fn save_mirror(on: bool) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v["mirror"] = serde_json::json!(on);
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

thread_local! {
    /// what the painting's x is on screen now, in the panel's units: screen = a * x + b (mirrored geometry: a = -1;
    /// the Fill's content under a mirror: a shift) - for text kept upright and for where a click lands
    static XMAP: std::cell::Cell<(f64, f64)> = const { std::cell::Cell::new((1.0, 0.0)) };
}

fn xmap(a: f64, b: f64) {
    XMAP.with(|m| m.set((a, b)));
}

/// show_text, upright where the geometry is mirrored: the text keeps its place (its extent, mirrored) and reads
/// left to right
fn show_m(cr: &Cr, s: &str) -> Result<(), cairo::Error> {
    let (a, _) = XMAP.with(|m| m.get());
    if a > 0.0 {
        return cr.show_text(s);
    }
    let (cx, cy) = cr.current_point().unwrap_or((0.0, 0.0));
    let tw = cr.text_extents(s).map(|e| e.x_advance()).unwrap_or(0.0);
    let _ = cr.save();
    cr.translate(cx + tw / 2.0, 0.0);
    cr.scale(-1.0, 1.0);
    cr.translate(-(cx + tw / 2.0), 0.0);
    cr.move_to(cx, cy);
    let r = cr.show_text(s);
    let _ = cr.restore();
    cr.move_to(cx + tw, cy);
    r
}

/// The reading text's face by default (messages, the line, the viewer, QA); the menu's FONT picks another, kept in the
/// settings. The LCARS labels stay in LCARS_FONT.
const BODY_FONT: &str = "Arial";
const MONO_FONT: &str = "Monospace";

static READING: std::sync::RwLock<&'static str> = std::sync::RwLock::new(BODY_FONT);

/// The reading text's face now
fn body() -> &'static str {
    *READING.read().unwrap()
}

fn set_body(f: &str) {
    let f = if f.trim().is_empty() { BODY_FONT } else { Box::leak(f.trim().to_string().into_boxed_str()) };
    *READING.write().unwrap() = f;
}

fn load_font() -> String {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["font"].as_str().unwrap_or("").to_string()
}

fn save_font(f: &str) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v["font"] = serde_json::json!(f);
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

/// The faces in families: "X Nerd Font", "X Nerd Font Propo" and "X Nerd Font Mono" are one row, their variants
/// chips (REGULAR, PROPO, MONO)
fn font_groups(fams: &[String]) -> Vec<(String, Vec<(&'static str, String)>)> {
    let mut out: Vec<(String, Vec<(&'static str, String)>)> = Vec::new();
    for f in fams {
        let (base, v) = if let Some(b) = f.strip_suffix(" Propo") {
            (b, "PROPO")
        } else if let Some(b) = f.strip_suffix(" Mono").filter(|b| b.ends_with("Nerd Font")) {
            (b, "MONO")
        } else {
            (f.as_str(), "REGULAR")
        };
        match out.iter_mut().find(|(b, _)| b == base) {
            Some((_, vs)) => vs.push((v, f.clone())),
            None => out.push((base.to_string(), vec![(v, f.clone())])),
        }
    }
    for (_, vs) in out.iter_mut() {
        vs.sort_by_key(|(v, _)| ["REGULAR", "PROPO", "MONO"].iter().position(|x| x == v));
    }
    out
}

/// Extracts the font family name (OpenType `name` table: ID 16 preferred, else ID 1) from a `.ttf`/`.otf`/`.ttc` file.
fn ttf_family(bytes: &[u8]) -> Option<String> {
    let u16_be = |o: usize| -> Option<u16> { Some(u16::from_be_bytes(bytes.get(o..o + 2)?.try_into().ok()?)) };
    let u32_be = |o: usize| -> Option<u32> { Some(u32::from_be_bytes(bytes.get(o..o + 4)?.try_into().ok()?)) };
    let font_off = if bytes.get(0..4) == Some(b"ttcf") { u32_be(12)? as usize } else { 0 };
    let num_tables = u16_be(font_off + 4)? as usize;
    let mut name_off = None;
    for i in 0..num_tables {
        let rec = font_off + 12 + i * 16;
        if bytes.get(rec..rec + 4) == Some(b"name") {
            name_off = Some(u32_be(rec + 8)? as usize);
            break;
        }
    }
    let noff = name_off?;
    let count = u16_be(noff + 2)? as usize;
    let storage = noff + u16_be(noff + 4)? as usize;
    let mut fam1 = None;
    let mut fam16 = None;
    for i in 0..count {
        let rec = noff + 6 + i * 12;
        let plat = u16_be(rec)?;
        let nid = u16_be(rec + 6)?;
        if nid != 1 && nid != 16 {
            continue;
        }
        let len = u16_be(rec + 8)? as usize;
        let off = storage + u16_be(rec + 10)? as usize;
        let Some(slice) = bytes.get(off..off + len) else { continue };
        let decoded = if plat == 3 || plat == 0 {
            if slice.len() % 2 != 0 {
                continue;
            }
            let units: Vec<u16> = slice.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            String::from_utf16(&units).ok()
        } else if plat == 1 {
            Some(slice.iter().map(|&b| b as char).collect())
        } else {
            None
        };
        if let Some(s) = decoded.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            if nid == 16 && fam16.is_none() {
                fam16 = Some(s);
            } else if nid == 1 && fam1.is_none() {
                fam1 = Some(s);
            }
        }
    }
    fam16.or(fam1)
}

/// Scans font directories directly when `fc-list` is unavailable (Android, Windows).
fn scan_font_dirs() -> Vec<String> {
    let mut dirs = Vec::new();
    #[cfg(droid)]
    {
        dirs.push(PathBuf::from("/system/fonts"));
        dirs.push(home().join("fonts"));
    }
    #[cfg(windows)]
    {
        if let Ok(w) = std::env::var("WINDIR") {
            dirs.push(PathBuf::from(w).join("Fonts"));
        }
        dirs.push(home().join("AppData/Local/Microsoft/Windows/Fonts"));
    }
    #[cfg(not(any(droid, windows)))]
    {
        dirs.push(PathBuf::from("/usr/share/fonts"));
        dirs.push(home().join(".local/share/fonts"));
    }
    let mut out = Vec::new();
    for dir in dirs {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        for ent in rd.flatten() {
            let p = ent.path();
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
            if !matches!(ext.as_str(), "ttf" | "otf" | "ttc") {
                continue;
            }
            if let Ok(bytes) = fs::read(&p) {
                if let Some(fam) = ttf_family(&bytes) {
                    out.push(fam);
                }
            }
        }
    }
    out
}

/// The faces the menu offers for reading: the system's families (fontconfig, or direct font scan on Android/Windows),
/// without the ones for one script, emoji or symbols; Nerd Fonts first
fn reading_fonts() -> Vec<String> {
    let out = Command::new("fc-list").args([":", "family"]).stdin(Stdio::null()).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
    let skip = |f: &str| {
        let l = f.to_lowercase();
        ["emoji", "symbol", "math", "cjk", "braille", "music", "standard symbols", "dingbat", "cursor"].iter().any(|k| l.contains(k))
            // Noto's faces for one script (Noto Sans Tamil, ...): not for reading English
            || ((l.starts_with("noto sans ") || l.starts_with("noto serif ") || l.starts_with("noto kufi") || l.starts_with("noto naskh") || l.starts_with("noto nastaliq") || l.starts_with("noto rashi") || l.starts_with("noto looped") || l.starts_with("noto traditional"))
                && !["noto sans mono", "noto sans display", "noto serif display"].iter().any(|k| l.starts_with(k)))
    };
    let raw: Vec<String> = if !out.trim().is_empty() {
        out.lines().filter_map(|l| l.split(',').next()).map(|f| f.trim().to_string()).collect()
    } else {
        scan_font_dirs()
    };
    let mut fams: Vec<String> = raw.into_iter().filter(|f| !f.is_empty() && !skip(f)).collect();
    fams.sort_by_key(|f| (!f.contains("Nerd Font"), f.to_lowercase()));
    fams.dedup();
    fams
}
const fn hex(v: u32) -> (f64, f64, f64) {
    (((v >> 16) & 255) as f64 / 255.0, ((v >> 8) & 255) as f64 / 255.0, (v & 255) as f64 / 255.0)
}
const BLACK: (f64, f64, f64) = hex(0x000000);
const SURFACE: (f64, f64, f64) = hex(0x000000);
const SURFACE2: (f64, f64, f64) = hex(0x11131a);
const TEXT: (f64, f64, f64) = hex(0xf5f1ec);
const DIM: (f64, f64, f64) = hex(0x9c9ba6);
const AMBER: (f64, f64, f64) = hex(0xf3ae64);
const ORANGE: (f64, f64, f64) = hex(0xe87c45);
const LILAC: (f64, f64, f64) = hex(0xb8a0df);
const ROSE: (f64, f64, f64) = hex(0xd888ae);
const BLUE: (f64, f64, f64) = hex(0x839ed1);
const GREEN: (f64, f64, f64) = hex(0x78c59a);
/// the spaces' colours: personal is cyan, work is the red
const PERSONAL_C: (f64, f64, f64) = hex(0x6cc3d9);
const WORK_C: (f64, f64, f64) = hex(0xf2453b);
/// WORK mode: the standard blue is red (LCARS's BLUE, the dark theme's accent); everything else is as in PERSONAL
const WORK_RED: (f64, f64, f64) = hex(0xdf6968);

/// the dark theme's light blue (names, links): light red in WORK mode
fn accent_light() -> (f64, f64, f64) {
    if is_work() { (1.0, 0.62, 0.60) } else { (0.55, 0.72, 1.0) }
}

/// the dark theme's accent (blue; red in WORK mode, of the same weight against its white text)
fn accent() -> (f64, f64, f64) {
    if is_work() { (0.90, 0.33, 0.31) } else { (0.35, 0.55, 0.95) }
}

/// a button for the space not shown
const IDLE_C: (f64, f64, f64) = hex(0x6a6874);

fn space_color(space: &str) -> (f64, f64, f64) {
    match space {
        "personal" => PERSONAL_C,
        "work" => WORK_C,
        other => {
            let h = other.bytes().fold(0usize, |acc, b| acc.wrapping_mul(31).wrapping_add(b as usize));
            TARGET_COLORS[h % TARGET_COLORS.len()]
        }
    }
}
const RED: (f64, f64, f64) = hex(0xdf6968);
/// each target's colour (everyone is amber); the selected one's becomes the hull's
const TARGET_COLORS: [(f64, f64, f64); 6] = [AMBER, LILAC, BLUE, ROSE, GREEN, ORANGE];
/// The on-screen keyboard's key height and the gap between keys (logical px: finger-sized)
const OSK_KEY: f64 = 46.0;

/// What a finger on the panel is doing: a tap (lit where it went down, a click when it lifts), a drag (it scrolls), the
/// rail's edge (it resizes the rail), STT held
#[derive(Clone, Copy, PartialEq, Debug)]
enum Finger {
    Tap,
    Drag,
    Rail,
    Talk,
    /// a key that repeats while held (it acted when the finger went down)
    Held,
    /// a box being drawn round what is wrong in a QA picture
    Mark,
    /// drawn across the keyboard's letters: a word (or, not moving off its key, a tap on it)
    Swipe,
    /// on the viewer's picture: pans it (zoomed in), pages a PDF (swiped across, as it fits); a second finger pinches
    Pan,
    /// on a program's canvas or slider: down, each move and up go to the program (as the mouse's do)
    Prog,
    /// slid along the line being typed: the caret follows slowly, a character a step (where it was when the slide began)
    Caret(usize),
}

/// How far a finger slides along the line for the caret to move one character (slow, to place it exactly)
const CARET_STEP: f64 = 14.0;

/// The caret `n` characters on from `c` (back, if n is below 0), kept in the text and on a character's boundary
fn caret_step(s: &str, c: usize, n: i64) -> usize {
    let mut c = c.min(s.len());
    while !s.is_char_boundary(c) {
        c -= 1;
    }
    if n > 0 {
        for ch in s[c..].chars().take(n as usize) {
            c += ch.len_utf8();
        }
    } else {
        for ch in s[..c].chars().rev().take(n.unsigned_abs() as usize) {
            c -= ch.len_utf8();
        }
    }
    c
}

/// STT held: pw-record writing the microphone to the reader thread, which conditions it, keeps it and drives the trace
struct Talk {
    child: Child,
    /// let go too soon: the reader drops what it heard
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    at: std::time::Instant,
}

/// sttme's live voice trace (waveform.rs): 34 bars scrolling at 50 a second, each the level of 20 ms of DC-blocked
/// microphone, against a peak that adapts to the voice
#[derive(Clone)]
struct Trace {
    bars: [f32; 34],
    peak: f32,
    level: f32,
}

impl Default for Trace {
    fn default() -> Self {
        Trace { bars: [0.0; 34], peak: 0.042, level: 0.0 }
    }
}

impl Trace {
    /// One 20 ms frame's RMS: the noise floor off, normalised to the adaptive peak, a fast attack and slow decay
    fn step(&mut self, raw: f32) {
        let clean = (raw - 0.0038).max(0.0);
        self.peak = (self.peak * 0.975).max(clean.min(0.22)).max(0.042);
        let n = if clean <= 0.0 { 0.0 } else { (clean / self.peak).powf(0.84).clamp(0.0, 1.0) };
        if n >= self.level {
            self.level += (n - self.level) * 0.95;
        } else {
            self.level = n + (self.level - n) * 0.26;
            if self.level < 0.015 {
                self.level = 0.0;
            }
        }
        self.bars.copy_within(1.., 0);
        self.bars[33] = self.level.clamp(0.0, 1.0);
    }
}

/// sttme's microphone conditioning (audio.rs): the first 40 ms silenced (the codec's wake-up pop), then a first-order
/// 85 Hz high-pass taking out the DC bias
struct Conditioner {
    a: f64,
    y: f64,
    px: f64,
    n: usize,
}

impl Conditioner {
    fn new() -> Self {
        Conditioner { a: (-2.0 * std::f64::consts::PI * 85.0 / 16000.0).exp(), y: 0.0, px: 0.0, n: 0 }
    }
    fn process(&mut self, x: f64) -> f64 {
        self.y = self.a * (self.y + x - self.px);
        self.px = x;
        self.n += 1;
        if self.n <= 640 { 0.0 } else { self.y }
    }
}

/// A 16 kHz mono 16-bit WAV of these samples
fn wav16k(pcm: &[i16]) -> Vec<u8> {
    let data = (pcm.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    b.extend_from_slice(&16000u32.to_le_bytes());
    b.extend_from_slice(&32000u32.to_le_bytes());
    b.extend_from_slice(&[2, 0, 16, 0]);
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for v in pcm {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b
}

/// The panel's UI sounds (LCARS cues), embedded; played by pw-play off the UI thread, silently nothing when it is missing
#[derive(Clone, Copy, PartialEq, Debug)]
enum Snd {
    MenuSwitch,
    Denied,
    Alert,
    Message,
    MessageFile,
    KeyControl,
    KeyLetter,
    KeyboardToggle,
    Button,
}

static SOUNDS_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Android: a tap on a line brings the phone's keyboard (off: the panel's)
static ANDROID_INPUT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg_attr(not(droid), allow(dead_code))]
fn load_flag(key: &str) -> bool {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v[key].as_bool().unwrap_or(false)
}

fn save_flag(key: &str, on: bool) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v[key] = serde_json::json!(on);
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

/// ALL PANELS (over the line): a message to an agent asks for its answer on every open panel (notify_user.sh
/// reaches them all), not only this one
static ANSWER_ALL: AtomicBool = AtomicBool::new(false);

/// What ALL PANELS adds to a message to an agent
const ANSWER_ALL_NOTE: &str = "\n\n*(Answer with `~/Scripts/notify_user.sh`, so it reaches all my panels.)*";

static SFX_VOL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);
static HIDE_OFFLINE: AtomicBool = AtomicBool::new(false);
static OFFLINE_DAYS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(7);

const OFFLINE_DAY_STEPS: &[u32] = &[1, 3, 7, 14, 30, 90];

/// INBOX KEPT: the days the bus keeps this panel's inbox unread (closed, asleep, offline), messages waiting in it
static KEEP_DAYS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(7);
const KEEP_DAY_STEPS: &[u32] = &[1, 2, 3, 7, 14, 30];

fn keep_days() -> u32 {
    KEEP_DAYS.load(Ordering::Relaxed).clamp(1, 30)
}

fn keep_days_step(up: bool) -> u32 {
    let now = keep_days();
    if up {
        KEEP_DAY_STEPS.iter().copied().find(|&d| d > now).unwrap_or(*KEEP_DAY_STEPS.last().unwrap())
    } else {
        KEEP_DAY_STEPS.iter().rev().copied().find(|&d| d < now).unwrap_or(KEEP_DAY_STEPS[0])
    }
}

fn load_keep_days() -> u32 {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["keep_days"].as_u64().map(|d| (d as u32).clamp(1, 30)).unwrap_or(7)
}

fn offline_days_step(up: bool) -> u32 {
    let now = OFFLINE_DAYS.load(Ordering::Relaxed);
    if up {
        OFFLINE_DAY_STEPS.iter().copied().find(|&d| d > now).unwrap_or(*OFFLINE_DAY_STEPS.last().unwrap())
    } else {
        OFFLINE_DAY_STEPS.iter().rev().copied().find(|&d| d < now).unwrap_or(OFFLINE_DAY_STEPS[0])
    }
}

/// The volume a step down or up from now
fn sfx_step(up: bool) -> u32 {
    let now = SFX_VOL.load(Ordering::Relaxed);
    if up { (now + 10).min(100) } else { now.saturating_sub(10) }
}

/// the --volume argument for pw-play (0.0-1.0)
fn sfx_volume_arg() -> String {
    format!("{:.2}", SFX_VOL.load(Ordering::Relaxed).min(100) as f64 / 100.0)
}

/// VOICE SPEED (the menu): how fast the voice reads, a percentage of piper-lcars's own LCARS pace; 95 at first
pub(crate) static VOICE_SPEED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(95);
const VOICE_SPEED_STEPS: &[u32] = &[50, 60, 70, 75, 80, 85, 90, 95, 100, 110, 120, 135, 150];

fn voice_speed_step(up: bool) -> u32 {
    let now = VOICE_SPEED.load(Ordering::Relaxed);
    if up {
        VOICE_SPEED_STEPS.iter().copied().find(|&p| p > now).unwrap_or(*VOICE_SPEED_STEPS.last().unwrap())
    } else {
        VOICE_SPEED_STEPS.iter().rev().copied().find(|&p| p < now).unwrap_or(VOICE_SPEED_STEPS[0])
    }
}

/// VOICE VOLUME (the menu): how loud the voice reads, apart from the sound effects; 100 at first
pub(crate) static VOICE_VOL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(100);

fn voice_vol_step(up: bool) -> u32 {
    let now = VOICE_VOL.load(Ordering::Relaxed);
    if up { (now + 10).min(100) } else { now.saturating_sub(10) }
}

/// The voice's volume (0.0-1.0), as pw-play takes it
pub(crate) fn voice_volume_arg() -> String {
    format!("{:.2}", VOICE_VOL.load(Ordering::Relaxed).min(100) as f64 / 100.0)
}

fn load_voice_vol() -> u32 {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["voice_volume"].as_u64().map(|p| p.min(100) as u32).unwrap_or(100)
}

fn load_voice_speed() -> u32 {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["voice_speed"].as_u64().map(|p| (p as u32).clamp(50, 150)).unwrap_or(95)
}

fn load_sfx_vol() -> u32 {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["sfx_volume"].as_u64().map(|p| p.min(100) as u32).unwrap_or(100)
}

fn save_sfx_vol(p: u32) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v["sfx_volume"] = serde_json::json!(p);
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

fn load_sounds() -> bool {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["sounds"].as_bool().unwrap_or(true)
}

fn save_sounds(on: bool) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v["sounds"] = serde_json::json!(on);
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

/// A link opened in the browser (the system's own; on a phone, its browser app; in a page, a new tab)
fn open_url(u: &str) {
    // only addresses: nothing a message could make run
    if !(u.starts_with("https://") || u.starts_with("http://") || u.starts_with("mailto:")) {
        return;
    }
    #[cfg(droid)]
    android::open_url(u);
    #[cfg(web)]
    web::js(&format!("window.open({}, '_blank', 'noopener')", serde_json::Value::from(u)));
    #[cfg(not(any(droid, web)))]
    {
        let (program, args): (&str, Vec<&str>) = if cfg!(windows) { ("rundll32", vec!["url.dll,FileProtocolHandler", u]) } else { ("xdg-open", vec![u]) };
        let _ = Command::new(program).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
}

/// A file handed to its default application (xdg-open; on Windows, the shell's association)
fn open_external(p: &std::path::Path) {
    #[cfg(droid)]
    android::open(p);
    #[cfg(not(droid))]
    {
        let program = if cfg!(windows) { "explorer.exe" } else { "xdg-open" };
        let _ = Command::new(program).arg(p).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    }
}

fn play(s: Snd) {
    if !SOUNDS_ON.load(Ordering::Relaxed) {
        return;
    }
    let (name, bytes): (&str, &'static [u8]) = match s {
        Snd::MenuSwitch => ("menu-switch", include_bytes!("../assets/sounds/menu-switch.wav")),
        Snd::Denied => ("denied", include_bytes!("../assets/sounds/denied.wav")),
        Snd::Alert => ("alert", include_bytes!("../assets/sounds/alert.wav")),
        Snd::Message => ("message", include_bytes!("../assets/sounds/message.wav")),
        Snd::MessageFile => ("message-file", include_bytes!("../assets/sounds/message-file.wav")),
        Snd::KeyControl => ("key-control", include_bytes!("../assets/sounds/key-control.wav")),
        Snd::KeyLetter => ("key-letter", include_bytes!("../assets/sounds/key-letter.wav")),
        Snd::KeyboardToggle => ("keyboard-toggle", include_bytes!("../assets/sounds/keyboard-toggle.wav")),
        Snd::Button => ("button", include_bytes!("../assets/sounds/button.wav")),
    };
    let vol = sfx_volume_arg();
    // all on a thread: the UI never waits on the file or the spawn; a player that is not there is no error
    spawn(move || {
        let path = runtime_dir().join(format!("agents-widget-snd-{name}.wav"));
        if fs::metadata(&path).map(|m| m.len() as usize).ok() != Some(bytes.len()) && fs::write(&path, bytes).is_err() {
            return;
        }
        play_file(&path, &vol);
    });
}

/// The sound a click on this part of the panel makes (none for the line to type in)
fn click_sound(h: &Hit) -> Option<Snd> {
    Some(match h {
        Hit::Input | Hit::QaText => return None,
        Hit::Key(_) => Snd::KeyLetter,
        Hit::KeyShift | Hit::KeyBack | Hit::KeyEnter | Hit::KeyCaps | Hit::KeyLeft | Hit::KeyRight => Snd::KeyControl,
        Hit::Keys => Snd::KeyboardToggle,
        Hit::Target(_) | Hit::View(_) | Hit::Space(_) => Snd::MenuSwitch,
        _ => Snd::Button,
    })
}

/// sttme's LCARS cues: listening (computerbeep_50) and done (computerbeep_48), unless sttme's config turns them off
const BEEP_LISTEN: &[u8] = include_bytes!("../assets/computerbeep_50.wav");
const BEEP_DONE: &[u8] = include_bytes!("../assets/computerbeep_48.wav");

fn beep(which: &'static [u8], name: &str) {
    let cfg = fs::read_to_string(dirs_home().join(".config/sttme/config.toml")).unwrap_or_default();
    if cfg.lines().any(|l| l.replace(' ', "") == "audio_beeps=false") {
        return;
    }
    let path = runtime_dir().join(format!("agents-widget-{name}.wav"));
    if !path.is_file() {
        let _ = fs::write(&path, which);
    }
    let vol = sfx_volume_arg();
    spawn(move || play_file(&path, &vol));
}

/// A WAV played at a volume (0.00-1.00), waited for: pw-play (Linux), the system's PlaySound (Windows)
#[cfg(droid)]
fn play_file(path: &std::path::Path, vol: &str) {
    android::play_file(path, vol.parse().unwrap_or(1.0));
}
#[cfg(linux_desk)]
fn play_file(path: &std::path::Path, vol: &str) {
    if let Ok(mut c) = Command::new("pw-play").arg("--volume").arg(vol).arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        let _ = c.wait();
    }
}
#[cfg(windows)]
fn play_file(path: &std::path::Path, vol: &str) {
    win::play_file(path, vol.parse().unwrap_or(1.0));
}
#[cfg(web)]
fn play_file(path: &std::path::Path, vol: &str) {
    web::play_file(path, vol.parse().unwrap_or(1.0));
}

/// sttme's binary (speech to text, ~/Dev/vibecoding/sttme): on the PATH or in ~/.local/bin; "" when not installed
fn find_sttme() -> String {
    // (a phone has its own speech to text: STT asks it)
    if cfg!(droid) {
        return "android".into();
    }
    let local = dirs_home().join(".local/bin/sttme");
    if local.is_file() {
        return local.display().to_string();
    }
    std::env::var("PATH").unwrap_or_default().split(':').map(|d| PathBuf::from(d).join("sttme")).find(|p| p.is_file()).map(|p| p.display().to_string()).unwrap_or_default()
}

fn runtime_dir() -> PathBuf {
    if cfg!(windows) {
        return std::env::temp_dir();
    }
    PathBuf::from(std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into()))
}

fn dirs_home() -> PathBuf {
    home()
}

/// Below this loudness (RMS of the recording, as sttme's energy_threshold) STT heard nothing
const TALK_RMS: f64 = 0.008;

/// A traditional keyboard's key and what shift makes of it
const SHIFTED: [(char, char); 21] = [
    ('`', '~'), ('1', '!'), ('2', '@'), ('3', '#'), ('4', '$'), ('5', '%'), ('6', '^'), ('7', '&'), ('8', '*'), ('9', '('), ('0', ')'),
    ('-', '_'), ('=', '+'), ('[', '{'), (']', '}'), ('\\', '|'), (';', ':'), ('\'', '"'), (',', '<'), ('.', '>'), ('/', '?'),
];
const OSK_GAP: f64 = 6.0;

/// The character boundary nearest a point, in a text box as drawn (each row: its top, its bottom, the boundaries' places)
fn nearest_caret(rows: &[(f64, f64, Vec<(usize, f64)>)], dx: f64, dy: f64) -> Option<usize> {
    let row = rows.iter().find(|(y0, y1, _)| dy >= *y0 && dy < *y1).or_else(|| if dy < rows.first()?.0 { rows.first() } else { rows.last() })?;
    row.2.iter().min_by(|a, c| (a.1 - dx).abs().total_cmp(&(c.1 - dx).abs())).map(|v| v.0)
}

/// SEND's width beside the line, narrower where the pane is (ATTACH, STT, KEYS and SEARCH are in the row over it)
fn send_w(pane: f64) -> f64 {
    if pane < 560.0 { (pane * 0.16).clamp(40.0, 80.0) } else { 96.0 }
}

/// The line's own width in a pane `pane` wide: SEND beside it
fn line_w(pane: f64) -> f64 {
    pane - send_w(pane) - GUT
}

/// The option row over the line: its pills' height, and the row's with the gap under it
const OPT_PILL: f64 = 34.0;
const OPT_ROW: f64 = OPT_PILL + 10.0;

/// The file browser (ATTACH, where the panel draws its own: Linux, Windows): a folder's entries, folders first
struct Browse {
    dir: PathBuf,
    entries: Vec<BrowseEntry>,
    err: Option<String>,
}

struct BrowseEntry {
    name: String,
    dir: bool,
    size: u64,
    /// modified, seconds since 1970
    at: u64,
}

impl Browse {
    fn open(dir: PathBuf) -> Browse {
        let mut entries = Vec::new();
        let err = match fs::read_dir(&dir) {
            Ok(rd) => {
                for e in rd.flatten().take(5000) {
                    let name = e.file_name().to_string_lossy().to_string();
                    // (hidden ones are not offered)
                    if name.starts_with('.') {
                        continue;
                    }
                    let Ok(m) = fs::metadata(e.path()) else { continue };
                    let at = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
                    entries.push(BrowseEntry { name, dir: m.is_dir(), size: m.len(), at });
                }
                None
            }
            Err(e) => Some(e.to_string()),
        };
        // folders by name, then files newest first (a screenshot just taken is at the top)
        entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| if a.dir { a.name.to_lowercase().cmp(&b.name.to_lowercase()) } else { b.at.cmp(&a.at) }));
        Browse { dir, entries, err }
    }
}

/// The places the browser offers, those that are there (none on a phone: its own picker is used there)
#[cfg(droid)]
fn browse_places() -> Vec<(&'static str, PathBuf)> {
    Vec::new()
}

#[cfg(not(droid))]
fn browse_places() -> Vec<(&'static str, PathBuf)> {
    let pics = home().join("Pictures");
    [("SCREENSHOTS", pics.join("Screenshots")), ("PICTURES", pics), ("DOWNLOADS", downloads_dir()), ("DESKTOP", home().join("Desktop")), ("DOCUMENTS", home().join("Documents")), ("HOME", home())]
        .into_iter()
        .filter(|(_, p)| p.is_dir())
        .collect()
}

/// Where the browser opens: where a file was last attached from, else the first place there is
static BROWSE_LAST: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);
/// where SAVE last put a file (its browser opens there next)
static SAVE_LAST: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

fn human_size(n: u64) -> String {
    match n {
        n if n >= 1 << 30 => format!("{:.1} GB", n as f64 / (1u64 << 30) as f64),
        n if n >= 1 << 20 => format!("{:.1} MB", n as f64 / (1u64 << 20) as f64),
        n if n >= 1 << 10 => format!("{} KB", n >> 10),
        n => format!("{n} B"),
    }
}
/// the one gutter (0.4375rem) between Hull action segments
const GUT: f64 = 7.0;

fn set(cr: &Cr, c: (f64, f64, f64)) {
    let c = if c == BLUE && is_work() { WORK_RED } else { c };
    cr.set_source_rgb(c.0, c.1, c.2);
}

/// LCARS's C Hull: the west rail (`sw` wide) with a north arm (`nh` high, to `n_end`) and a south arm (`sh` high, to
/// `s_end`), the outer corners rounded by `ro`, the two inside corners concave by `ri` - one continuous path.
#[allow(clippy::too_many_arguments)]
fn hull_c(cr: &Cr, n_end: f64, h: f64, sw: f64, nh: f64, sh: f64, ro: f64, ri: f64, s_end: f64) {
    use std::f64::consts::PI;
    cr.new_path();
    cr.move_to(ro, 0.0);
    cr.line_to(n_end, 0.0);
    cr.line_to(n_end, nh);
    cr.line_to(sw + ri, nh);
    cr.arc_negative(sw + ri, nh + ri, ri, -PI / 2.0, PI);
    cr.line_to(sw, h - sh - ri);
    cr.arc_negative(sw + ri, h - sh - ri, ri, PI, PI / 2.0);
    cr.line_to(s_end, h - sh);
    cr.line_to(s_end, h);
    cr.line_to(ro, h);
    cr.arc(ro, h - ro, ro, PI / 2.0, PI);
    cr.line_to(0.0, ro);
    cr.arc(ro, ro, ro, PI, 1.5 * PI);
    cr.close_path();
}

/// Morphing C Hull: at `arm_p == 0` it is the card's L-elbow (west bar with bottom cap, no south arm);
/// as `arm_p` grows to `1` the bottom elbow bends out and extends the south arm to `s_end`.
#[allow(clippy::too_many_arguments)]
fn hull_c_morph(cr: &Cr, n_end: f64, h: f64, sw: f64, nh: f64, sh: f64, ro_top: f64, ri_top: f64, ro_bot: f64, ri_bot: f64, s_end: f64, arm_p: f64) {
    use std::f64::consts::PI;
    let ro_top = ro_top.min(h / 2.0);
    let ri_top = ri_top.min((h - nh) / 2.0).max(0.0);
    cr.new_path();
    cr.move_to(ro_top, 0.0);
    cr.line_to(n_end, 0.0);
    cr.line_to(n_end, nh);
    cr.line_to(sw + ri_top, nh);
    if ri_top > 0.01 {
        cr.arc_negative(sw + ri_top, nh + ri_top, ri_top, -PI / 2.0, PI);
    }
    if arm_p <= 0.01 {
        let r = sw / 2.0;
        let yb = (h - r).max(nh + ri_top);
        cr.line_to(sw, yb);
        cr.arc(r, yb, r, 0.0, PI);
    } else {
        let sh = sh.min((h - nh - ri_top).max(0.0));
        let ri_bot = ri_bot.min((h - nh - sh - ri_top).max(0.0));
        let ro_bot = ro_bot.min(h - ro_top).max(0.0);
        cr.line_to(sw, (h - sh - ri_bot).max(nh + ri_top));
        if ri_bot > 0.01 {
            cr.arc_negative(sw + ri_bot, h - sh - ri_bot, ri_bot, PI, PI / 2.0);
        }
        cr.line_to(s_end.max(sw + ri_bot), h - sh);
        cr.line_to(s_end.max(sw + ri_bot), h);
        cr.line_to(ro_bot, h);
        if ro_bot > 0.01 {
            cr.arc(ro_bot, h - ro_bot, ro_bot, PI / 2.0, PI);
        }
    }
    cr.line_to(0.0, ro_top);
    cr.arc(ro_top, ro_top, ro_top, PI, 1.5 * PI);
    cr.close_path();
}

fn ease_out(t: f64) -> f64 {
    1.0 - (1.0 - t).powi(3)
}

fn ease_in(t: f64) -> f64 {
    t * t * t
}

fn ease_in_out(t: f64) -> f64 {
    if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 }
}

/// A rectangle with its own corner radii: top-left, top-right, bottom-right, bottom-left.
fn rounded_corners(cr: &Cr, x: f64, y: f64, w: f64, h: f64, r: [f64; 4]) {
    use std::f64::consts::PI;
    let r: Vec<f64> = r.iter().map(|v| v.min(w / 2.0).min(h / 2.0).max(0.0)).collect();
    cr.new_path();
    cr.move_to(x + r[0], y);
    cr.line_to(x + w - r[1], y);
    if r[1] > 0.0 {
        cr.arc(x + w - r[1], y + r[1], r[1], -PI / 2.0, 0.0);
    }
    cr.line_to(x + w, y + h - r[2]);
    if r[2] > 0.0 {
        cr.arc(x + w - r[2], y + h - r[2], r[2], 0.0, PI / 2.0);
    }
    cr.line_to(x + r[3], y + h);
    if r[3] > 0.0 {
        cr.arc(x + r[3], y + h - r[3], r[3], PI / 2.0, PI);
    }
    cr.line_to(x, y + r[0]);
    if r[0] > 0.0 {
        cr.arc(x + r[0], y + r[0], r[0], PI, 1.5 * PI);
    }
    cr.close_path();
}

/// A message's section Hull: a heading bar (`head` high) and a west bar (`bar` wide) as one elbow - a convex outer
/// corner, a concave inner one where they meet - the heading ending in a semicircular east cap, the bar in a south cap.
fn card_elbow(cr: &Cr, x: f64, y: f64, w: f64, h: f64, head: f64, bar: f64) {
    use std::f64::consts::PI;
    let (ro, ri, cap) = (head * 0.6, head * 0.35, head / 2.0);
    cr.new_path();
    cr.move_to(x + ro, y);
    cr.line_to(x + w - cap, y);
    cr.arc(x + w - cap, y + cap, cap, -PI / 2.0, PI / 2.0);
    cr.line_to(x + bar + ri, y + head);
    cr.arc_negative(x + bar + ri, y + head + ri, ri, -PI / 2.0, PI);
    cr.line_to(x + bar, y + h - bar / 2.0);
    cr.arc(x + bar / 2.0, y + h - bar / 2.0, bar / 2.0, 0.0, PI);
    cr.line_to(x, y + ro);
    cr.arc(x + ro, y + ro, ro, PI, 1.5 * PI);
    cr.close_path();
}

/// A bar rounded at its left end (a narrow pane's arms have a cap at each end).
fn pill_left(cr: &Cr, x: f64, y: f64, w: f64, h: f64) {
    use std::f64::consts::PI;
    let r = h / 2.0;
    cr.new_path();
    cr.move_to(x + w, y);
    cr.line_to(x + w, y + h);
    cr.line_to(x + r, y + h);
    cr.arc(x + r, y + r, r, PI / 2.0, 1.5 * PI);
    cr.close_path();
}

/// A bar rounded at its right end (LCARS's end caps).
fn pill_right(cr: &Cr, x: f64, y: f64, w: f64, h: f64) {
    use std::f64::consts::PI;
    let r = h / 2.0;
    cr.new_path();
    cr.move_to(x, y);
    cr.line_to(x + w - r, y);
    cr.arc(x + w - r, y + r, r, -PI / 2.0, PI / 2.0);
    cr.line_to(x, y + h);
    cr.close_path();
}

/// How long the panel takes to open (the hull, then the content) and to close
const OPEN_S: f64 = 0.68;
const CLOSE_S: f64 = 0.30;

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn title_case(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut c = lower.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// A message sent from the panel, until the bus has it
#[derive(Clone)]
struct Outgoing {
    id: u64,
    ts: i64,
    space: String,
    target: String,
    from: String,
    text: String,
    attach: Option<PathBuf>,
    /// None: on its way; Some(why): not sent (SEND again resends it)
    failed: Option<String>,
}

fn outbox_file() -> PathBuf {
    home().join(".config/agents-widget/outbox.json")
}

/// The outbox as left: anything in it did not go (the panel closed or failed first), so all of it is NOT SENT
fn load_outbox() -> Vec<Outgoing> {
    // (in the messages database; the file before it)
    let v: serde_json::Value = match store::outbox() {
        Some(items) => items.into(),
        None => fs::read_to_string(outbox_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
    };
    v.as_array()
        .map(|a| {
            a.iter()
                .enumerate()
                .map(|(i, o)| Outgoing {
                    id: i as u64 + 1,
                    ts: o["ts"].as_i64().unwrap_or(0),
                    space: o["space"].as_str().unwrap_or("personal").into(),
                    target: o["target"].as_str().unwrap_or(EVERYONE).into(),
                    from: o["from"].as_str().unwrap_or("").into(),
                    text: o["text"].as_str().unwrap_or("").into(),
                    attach: o["attach"].as_str().map(PathBuf::from),
                    failed: Some(o["failed"].as_str().unwrap_or("the panel closed before it went").into()),
                })
                .collect()
        })
        .unwrap_or_default()
}

fn save_outbox(out: &[Outgoing]) {
    let v: Vec<serde_json::Value> = out
        .iter()
        .map(|o| serde_json::json!({"ts": o.ts, "space": o.space, "target": o.target, "from": o.from, "text": o.text, "attach": o.attach, "failed": o.failed}))
        .collect();
    if store::save_outbox(&v) {
        return;
    }
    let f = outbox_file();
    if let Some(d) = f.parent() {
        let _ = fs::create_dir_all(d);
    }
    let tmp = f.with_extension("json.tmp");
    if fs::write(&tmp, serde_json::Value::from(v).to_string()).is_ok() {
        let _ = fs::rename(&tmp, &f);
    }
}

fn settings_file() -> PathBuf {
    home().join(".config/agents-widget/settings.json")
}

/// The theme, the scale, and whether the panel is a window, as last chosen (LCARS at 100%, an overlay, at first).
fn load_settings() -> (Theme, f64, bool) {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let theme = if v["theme"] == "dark" { Theme::Dark } else { Theme::Lcars };
    let zoom = v["zoom"].as_f64().filter(|z| (0.5..=3.0).contains(z)).unwrap_or(if cfg!(droid) { 0.85 } else { 1.0 });
    (theme, zoom, v["pinned"].as_bool().unwrap_or(false))
}

/// The user's name as set with /name ("" until then).
fn load_name() -> String {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["name"].as_str().unwrap_or("").to_string()
}

fn save_name(n: &str) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v["name"] = serde_json::json!(n);
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

/// The west rail's width as last dragged (176 at first).
fn load_rail() -> f64 {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["rail"].as_f64().filter(|w| (110.0..=600.0).contains(w)).unwrap_or(176.0)
}

fn save_rail(w: f64) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    v["rail"] = serde_json::json!(w.round());
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

/// The space as last chosen (must be one of the configured spaces).
fn load_space() -> String {
    let spaces = configured_spaces();
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if let Some(s) = v["space"].as_str() {
        if spaces.iter().any(|x| x == s) {
            return s.to_string();
        }
    }
    default_space()
}

fn load_hide_offline() -> bool {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["hide_offline"].as_bool().unwrap_or(false)
}

fn load_offline_days() -> u32 {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["offline_days"].as_u64().map(|d| (d as u32).clamp(1, 365)).unwrap_or(7)
}

fn save_offline_filter(hide: bool, days: u32) {
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !v.is_object() {
        v = serde_json::json!({});
    }
    v["hide_offline"] = serde_json::json!(hide);
    v["offline_days"] = serde_json::json!(days);
    let _ = fs::write(settings_file(), v.to_string());
}

fn save_settings(theme: Theme, zoom: f64, pinned: bool) {
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    // merged into what is there: keys this function does not know stay
    let mut old: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !old.is_object() {
        old = serde_json::json!({});
    }
    let v = serde_json::json!({"theme": if theme == Theme::Dark { "dark" } else { "lcars" }, "zoom": (zoom * 100.0).round() / 100.0, "pinned": pinned, "rail": load_rail(), "name": load_name(), "font": load_font(), "mirror": mirrored(), "sounds": SOUNDS_ON.load(Ordering::Relaxed), "sfx_volume": SFX_VOL.load(Ordering::Relaxed), "hide_offline": HIDE_OFFLINE.load(Ordering::Relaxed), "offline_days": OFFLINE_DAYS.load(Ordering::Relaxed), "keep_days": keep_days(), "voice_speed": VOICE_SPEED.load(Ordering::Relaxed), "voice_volume": VOICE_VOL.load(Ordering::Relaxed), "space": current_space()});
    if let (Some(o), Some(n)) = (old.as_object_mut(), v.as_object()) {
        for (k, x) in n {
            o.insert(k.clone(), x.clone());
        }
    }
    let _ = fs::write(settings_file(), old.to_string());
}

// ---- the widget ----------------------------------------------------------------------------------------------------

enum Msg {
    /// STT's words, transcribed by sttme (or why not)
    Heard(Result<String, String>),
    /// the bug reports filed to a target (bugs.sh list --json): the target, the reports
    Bugs(String, Vec<serde_json::Value>),
    /// a screenshot for the QA pane was taken (or failed)
    QaShot(Option<PathBuf>),
    /// a bug report was filed (or not): what to say
    Filed(Result<String, String>),
    /// a bug report to read (bugs.sh show): title, text, its first picture
    BugText(String, String, Option<PathBuf>),
    Snapshot(Snapshot),
    Sent(String),
    /// a message in the outbox: sent (what the bus said), or not (why)
    Delivered(u64, Result<String, String>),
    /// STORAGE measured
    Usage(store::Usage),
    /// a message reached the panel's inbox
    Reply(Entry),
    /// a message went by on the bus (the live tap)
    Traffic(Entry),
    /// the bus's kept messages for a space, oldest first
    History(String, Vec<Entry>),
    /// a new build of the panel was installed
    Updated,
    /// the voice fell silent (SPEAK again)
    Spoke,
    /// a PDF's page drawn: the PDF, its page, the picture
    PdfPage(PathBuf, usize, PathBuf),
    /// a program's frame (or why it stopped), by its run's id
    Prog(u64, Result<prog::Frame, String>),
    /// start again (an update is in place, or the bus was set up)
    #[cfg(api_bus)]
    Restart,
    /// the server and keys were tried
    Tried(Result<(), String>),
    #[cfg(windows)]
    Failed(String),
    /// the bus's health, read for the menu
    Health(String),
}

#[cfg(linux_desk)]
fn file_bug(space: &str, target: &str, text: &str, files: &[PathBuf], from: &str) -> Result<String, String> {
    match bus_script("bugs.sh", space).arg("file").arg(target).arg(text).args(files).arg("--from").arg(from).output() {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        Ok(o) => Err(String::from_utf8_lossy(&o.stderr).trim().to_string()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(linux_desk)]
fn list_bugs(space: &str, target: &str) -> Vec<serde_json::Value> {
    let out = bus_script("bugs.sh", space).args(["list", "--to", target, "--status", "all", "--json"]).output();
    out.ok().and_then(|o| serde_json::from_slice(&o.stdout).ok()).unwrap_or_default()
}

#[cfg(linux_desk)]
fn show_bug(space: &str, id: &str) -> String {
    bus_script("bugs.sh", space).args(["show", id]).output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default()
}

#[cfg(api_bus)]
use winbus::{file_bug, list_bugs, show_bug};

/// Under SPEAK (STOP) in the viewer: how near the first words are - a faint track filling black as the voice is made
/// (black reads on STOP's orange and its white blink alike), full once it speaks; nothing while silent
fn speak_line(cr: &Cr, x: f64, y: f64, w: f64) {
    let Some(p) = voice::progress() else { return };
    let (x, w) = (x + 8.0, (w - 16.0).max(0.0));
    cr.set_source_rgba(0.0, 0.0, 0.0, 0.22);
    cr.rectangle(x, y, w, 3.0);
    let _ = cr.fill();
    set(cr, BLACK);
    cr.rectangle(x, y, w * p, 3.0);
    let _ = cr.fill();
}

/// The most ALL MESSAGES holds: the bus's last 100 (agents.recent keeps as many)
const TRAFFIC_MAX: usize = 100;

/// agents.history, oldest first (long messages cut short): read and put back, as agents.sh --history does. The queue's
/// agents-keep policy lifts the delivery limit, without which reading would wear the messages out.
fn history(space: &str) -> Option<Vec<Entry>> {
    // in a page: the made-up bus's
    #[cfg(web)]
    return Some(webbus::recent());
    use base64::Engine as _;
    let (user, pass) = credentials_for(space)?;
    let auth = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}")));
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(120))).timeout_connect(Some(Duration::from_secs(3))).build().into();
    let vh = space_vhost(space);
    // agents.recent: the last 100 sent on the bus (agents.history keeps 5000: reading them takes longer than the
    // management API waits, 60 s, and its first are the oldest)
    let ask = serde_json::json!({"count": TRAFFIC_MAX, "ackmode": "reject_requeue_true", "encoding": "auto", "truncate": 6000}).to_string();
    for (_, ip) in nodes() {
        // never without the policy (each read would wear the messages out)
        let Ok(q) = get_json(&ip, &format!("/queues/{vh}/agents.recent"), &auth) else { continue };
        if q["effective_policy_definition"]["delivery-limit"].as_i64() != Some(-1) {
            return None;
        }
        let mut r = agent.post(&api_url(&ip, &format!("/queues/{vh}/agents.recent/get"))).header("Authorization", &auth).header("Content-Type", "application/json").send(&ask).ok()?;
        let text = r.body_mut().with_config().limit(64 << 20).read_to_string().ok()?;
        let v: serde_json::Value = serde_json::from_str(&text).ok()?;
        let mut all: Vec<Entry> = v
            .as_array()?
            .iter()
            .map(|m| {
                let h = &m["properties"]["headers"];
                let file = h["x-kind"].as_str().and_then(|k| k.strip_prefix("file:"));
                let body = match (m["payload_encoding"].as_str(), file) {
                    (Some("base64"), f) => format!("(file {})", f.unwrap_or("?")),
                    _ => m["payload"].as_str().unwrap_or("").trim().to_string(),
                };
                Entry {
                    ts: h["x-ts"].as_str().and_then(|t| t.parse().ok()).unwrap_or(0),
                    from: h["x-from"].as_str().unwrap_or("?").to_string(),
                    to: h["x-pattern"].as_str().unwrap_or("").to_string(),
                    body,
                    file: None,
                    space: space.to_string(),
                }
            })
            .collect();
        all.sort_by_key(|e| e.ts);
        let over = all.len().saturating_sub(TRAFFIC_MAX);
        return Some(all.split_off(over));
    }
    None
}

/// A message as the listener recorded it
#[derive(Clone, Debug)]
struct Entry {
    ts: i64,
    from: String,
    to: String,
    body: String,
    /// a file that came with it (kept under ~/.cache/agent-inbox/files)
    file: Option<PathBuf>,
    /// which space it came in
    space: String,
}

impl Entry {
    fn from_json(v: &serde_json::Value) -> Entry {
        // v2: the sender's alias as it sent (its from is its stable id)
        if let (Some(f), Some(a)) = (v["from"].as_str(), v["alias"].as_str()) {
            set_alias(f, a);
        }
        Entry {
            ts: v["ts"].as_i64().unwrap_or(0),
            from: v["from"].as_str().unwrap_or("?").to_string(),
            to: v["to"].as_str().unwrap_or("").to_string(),
            body: v["body"].as_str().unwrap_or("").trim().to_string(),
            file: v["file"].as_str().map(PathBuf::from),
            space: "personal".into(),
        }
    }

    fn in_space(mut self, space: &str) -> Entry {
        self.space = space.to_string();
        self
    }

    /// The file, when it is a picture the panel can show
    fn image(&self) -> Option<&PathBuf> {
        self.file.as_ref().filter(|f| is_image(f))
    }
}

/// A program (NAME.lcars.ts), on the panels that run them
fn is_program_file(p: &std::path::Path) -> bool {
    prog::is_program(p)
}

/// The button a program is shown as
fn program_title(p: &std::path::Path) -> String {
    prog::title_of(p)
}

/// Two fingers on the viewer's picture (Fill coordinates): each finger's id and where it is; when the second came
/// down: the zoom, the pan, how far apart they were and the point between them
#[derive(Clone, Copy)]
struct Pinch {
    a: (i32, (f64, f64)),
    b: (i32, (f64, f64)),
    zoom0: f64,
    pan0: (f64, f64),
    spread0: f64,
    mid0: (f64, f64),
}

/// A pan kept so the picture covers the box where it is larger than it (and centred where it is smaller)
fn clamp_pan(pan: (f64, f64), shown: (f64, f64), bx: (f64, f64)) -> (f64, f64) {
    let lim = |p: f64, s: f64, b: f64| if s <= b { 0.0 } else { p.clamp(-(s - b) / 2.0, (s - b) / 2.0) };
    (lim(pan.0, shown.0, bx.0), lim(pan.1, shown.1, bx.1))
}

/// A model's move: as far as keeps some of it in the box
fn model_pan(pan: (f64, f64), zoom: f64, (bw, bh): (f64, f64)) -> (f64, f64) {
    let (lx, ly) = (bw / 2.0 + bw.min(bh) * 0.4 * zoom, bh / 2.0 + bw.min(bh) * 0.4 * zoom);
    (pan.0.clamp(-lx, lx), pan.1.clamp(-ly, ly))
}

/// A model turned by a drag (px): across turns it about up, along tilts it (not past straight down or up)
fn orbit_by((yaw, pitch): (f64, f64), (dx, dy): (f64, f64)) -> (f64, f64) {
    (yaw + dx * 0.01, (pitch + dy * 0.01).clamp(-1.55, 1.55))
}

/// A size in few figures (12.5, 0.031, 1200)
fn fmt_g(x: f32) -> String {
    let x = x as f64;
    let d = if x >= 100.0 { 0 } else if x >= 10.0 { 1 } else if x >= 1.0 { 2 } else { 3 };
    format!("{x:.d$}")
}

/// A bus file's name as sent (the cache adds "<ts>-<hash8>-" before it)
fn shown_file_name(n: &str) -> String {
    let mut parts = n.splitn(3, '-');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(ts), Some(h), Some(rest)) if ts.chars().all(|c| c.is_ascii_digit()) && h.len() == 8 && h.chars().all(|c| c.is_ascii_hexdigit()) => rest.to_string(),
        _ => n.to_string(),
    }
}

/// The user's Downloads folder (XDG's, else ~/Downloads)
#[cfg(not(droid))]
fn downloads_dir() -> PathBuf {
    let xdg = fs::read_to_string(home().join(".config/user-dirs.dirs")).ok().and_then(|t| {
        t.lines().find_map(|l| l.strip_prefix("XDG_DOWNLOAD_DIR=").map(|v| v.trim_matches('"').replace("$HOME", &home().to_string_lossy())))
    });
    xdg.map(PathBuf::from).unwrap_or_else(|| home().join("Downloads"))
}

/// A name not yet taken in a folder: "report.pdf", then "report (1).pdf", "report (2).pdf" - the number before the
/// extension (a name with none: "notes (1)"; a hidden file's dot is not an extension)
fn free_name(dir: &std::path::Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    (1..).map(|n| dir.join(format!("{stem} ({n}){ext}"))).find(|p| !p.exists()).unwrap_or(first)
}

fn is_image(p: &std::path::Path) -> bool {
    matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("png" | "jpg" | "jpeg" | "webp" | "gif"))
}

/// One card in the message list
struct Card {
    time: String,
    title: String,
    body: String,
    /// who a click on it addresses
    from: String,
    image: Option<PathBuf>,
    /// any file that came with it
    file: Option<PathBuf>,
    /// sent from this panel (shown to the right, in the panel's colour)
    mine: bool,
}

/// The QA pane: a bug report being written, to the conversation's target, with screenshots
struct Qa {
    target: String,
    text: String,
    files: Vec<PathBuf>,
    /// the reports filed to the target so far (None: still being read)
    bugs: Option<Vec<serde_json::Value>>,
    /// a screenshot or the filing is under way
    busy: bool,
    /// the caret in its text
    caret: usize,
    /// marking a picture: which one, its boxes (in its pixels), the box being dragged
    marking: Option<(usize, Vec<[f64; 4]>, Option<[f64; 4]>)>,
}

fn copy_text(text: &str) {
    #[cfg(api_bus)]
    {
        let _ = sys::copy_text(text);
    }
    #[cfg(linux_desk)]
    {
        use std::io::Write;
        if let Ok(mut c) = Command::new("wl-copy").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            if let Some(mut stdin) = c.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
        }
    }
}

/// Duration (seconds) of the sliding double-line toggle indicator on north/south bars.
const TOGGLE_SLIDE_S: f64 = 0.24;

/// Draws the two double black vertical lines (`=|=|=`) framing an active toggle segment on a bar,
/// flush with the segment's edges so adjacent toggle segments abut the `||` directly with no sliver.
fn draw_toggle_bars(cr: &Cr, x: f64, y: f64, w: f64, h: f64) {
    set(cr, BLACK);
    for off in [0.0, 5.0] {
        cr.rectangle(x + off, y, 2.5, h);
        cr.rectangle(x + w - off - 2.5, y, 2.5, h);
    }
    let _ = cr.fill();
}

/// Sliding-in-from-right horizontal agent picker (used by viewer FORWARD and Android ACTION_SEND).
struct ForwardBar {
    label: String,
    text: String,
    file: Option<PathBuf>,
    online_only: bool,
    opened: std::time::Instant,
    scroll: f64,
}

/// Duration of the LCARS card-to-C viewer expand/retract animation (0.7× of the original 0.42s).
const VIEWER_ANIM_S: f64 = 0.60;

/// A message or a file opened in the viewer (an LCARS interrupt of the messages' pane)
struct Viewer {
    title: String,
    text: Option<String>,
    image: Option<PathBuf>,
    path: Option<PathBuf>,
    /// the text's size (A- / A+)
    size: f64,
    /// how far down it is scrolled (px)
    scroll: f64,
    /// the selected lines (dragged over), first and last
    sel: Option<(usize, usize)>,
    dragging: bool,
    /// index in `self.cards()` when opened from the message list (for PREV / NEXT)
    msg_idx: Option<usize>,
    /// card rect in Fill coordinates that the viewer expands out of, its color, and when it opened
    origin: Option<(f64, f64, f64, f64)>,
    card_color: Option<(f64, f64, f64)>,
    opened: std::time::Instant,
    /// when closing started, duration, and `(ep, arm_p)` at that instant so closing reverses smoothly
    closing: Option<(std::time::Instant, f64, f64, f64)>,
    /// a program (NAME.lcars.ts): asking to run it, or running
    prog: Option<prog::ProgView>,
    /// a picture or a PDF's page: how far in (1: as fits), and moved by (px, from the centre)
    zoom: f64,
    pan: (f64, f64),
    /// a PDF: the file, its pages, the page shown (from 0)
    pdf: Option<(PathBuf, usize, usize)>,
    /// a file the panel cannot show: what it is, with OPEN, SAVE and SHARE
    other: bool,
    /// the mouse dragging the picture: where it went down, the pan then
    panning: Option<((f64, f64), (f64, f64))>,
    /// a 3D model (STL, OBJ): drawn turned (yaw, pitch), zoomed and moved as a picture is
    model: Option<std::rc::Rc<mesh::Model>>,
    orbit: (f64, f64),
    /// the mouse turning the model: where it went down, the turn then
    turning: Option<((f64, f64), (f64, f64))>,
    /// sound or video (MP3, WAV, MP4): played in the viewer
    media: Option<media::Player>,
}

/// The live tap's reader: amqp_consume.py (Linux); a poller of the management API (Windows)
#[cfg(linux_desk)]
type TapProc = std::process::Child;
#[cfg(api_bus)]
type TapProc = winbus::Poller;

#[cfg(linux_desk)]
fn stop_tap(mut t: TapProc) {
    let _ = t.kill();
    let _ = t.wait();
}
#[cfg(api_bus)]
fn stop_tap(t: TapProc) {
    t.stop();
}

struct App {
    /// the window system's objects (Wayland: wl.rs; Windows: win.rs)
    plat: Plat,
    /// the panel fills the screen (FULL, F11): a fullscreen window, or an overlay anchored to every edge
    full: bool,
    pinned: bool,
    /// opening (true) or closing (false) since then: the hull grows, then the content brightens; closing reverses it
    anim: Option<(bool, std::time::Instant)>,
    /// a button just pressed: it flashes white
    pressed: Option<((f64, f64, f64, f64), std::time::Instant)>,
    /// the hull's colour, easing from the last selection's to this one's
    chrome: ((f64, f64, f64), (f64, f64, f64), std::time::Instant),
    /// a file to send with the next message (Ctrl+V pastes a picture or a file's path)
    attach: Option<PathBuf>,
    /// pictures, decoded once
    images: std::cell::RefCell<std::collections::HashMap<PathBuf, Option<ImageSurface>>>,
    /// shown with the keyboard (opened by the key) or without it (popped up by a reply)
    focused: bool,
    /// a reply's pop-up hides itself then, unless the key opened it meanwhile
    hide_at: Option<std::time::Instant>,
    /// running as the service: Esc hides, it never exits by itself
    #[cfg_attr(windows, allow(dead_code))]
    daemon: bool,
    /// the newest reply is highlighted until then
    fresh_until: Option<std::time::Instant>,
    theme: Theme,
    /// the panel's scale (Ctrl +/-/0, the menu): its size and everything drawn in it
    zoom: f64,
    menu_open: bool,
    /// when the menu last opened or closed (LCARS: it interrupts the messages' pane, which exits east and returns)
    menu_t: Option<std::time::Instant>,
    /// hits are not taken from what is drawn off its place (the messages while the menu interrupts them)
    no_hits: std::cell::Cell<bool>,
    /// while a scrolled area paints (the list, the menu, the viewer's body): its clip, in painting coordinates; a target
    /// is cut to it (a row scrolled under the top bar took the bar's clicks)
    hit_clip: std::cell::Cell<Option<(f64, f64, f64, f64)>>,
    /// the Fill's x in the layout (the rail's width as painted): a click there is shifted by it under a mirror
    fill_x: std::cell::Cell<f64>,
    /// the battery's line and when it was read
    battery_cache: std::cell::RefCell<(Option<std::time::Instant>, Option<String>)>,
    /// where each clickable part was drawn last (in the panel's own coordinates, before the zoom)
    hits: std::cell::RefCell<Vec<(f64, f64, f64, f64, Hit)>>,
    /// the finger down: its id, where it went down, where it is, and what it is doing
    finger: Option<(i32, (f64, f64), (f64, f64), Finger)>,
    /// caps lock on the on-screen keyboard
    osk_caps: bool,
    /// the faces the menu's FONT offers (read when the menu first opens)
    fonts: std::cell::RefCell<Option<Vec<String>>>,
    /// the menu's font list is open (closed: the face in use and CHANGE); with every face, not the Nerd Fonts only
    font_open: bool,
    font_all: bool,
    /// STT held: the recorder, its live trace, when it began; transcribing after it is let go
    talk: Option<Talk>,
    /// the trace of the last STT (shown frozen while it is heard)
    trace: std::sync::Arc<std::sync::Mutex<Trace>>,
    /// a key held on the on-screen keyboard (BKSP, the caret): it repeats from the time given
    repeat: Option<(Hit, std::time::Instant)>,
    transcribing: bool,
    /// sttme (speech to text), where it is installed ("" = not: no STT)
    sttme: String,
    /// the Hull and what is under it, painted once for its size and colour (paint_lcars): its key and its picture
    hull_cache: std::cell::RefCell<Option<([i64; 10], ImageSurface)>>,
    /// the on-screen keyboard under the line to type in (KEYS, or tapping the line on a touch screen); shift (one
    /// letter), the symbols page
    osk: bool,
    osk_shift: bool,
    /// swipe typing on that keyboard: the path being drawn (design px), the word it put in the line (where), and the
    /// other words it may have been (shown in place of the number row until the next key)
    swipe: Option<Vec<(f64, f64)>>,
    swipe_word: Option<(usize, usize)>,
    swipe_alts: Vec<String>,
    /// the keyboard is on the panel (the caret shows, the placeholder goes)
    kb_focus: bool,
    /// SEARCH: open under the conversation's heading - what is looked for (the messages shown are those with it), its
    /// caret, and whether the keys go to it (else to the line)
    search: Option<(String, usize)>,
    search_focus: bool,
    /// LCARS: the west rail's width (the drag handle between it and the messages moves it); kept in the settings
    rail_w: f64,
    /// the pointer is on the drag handle; it is being dragged
    on_handle: bool,
    dragging_rail: bool,
    /// the panel's messages, as last read
    msgs: Vec<Entry>,
    /// the messages going by on the bus while the panel is open (the tap), newest last
    traffic: Vec<Entry>,
    /// showing the live traffic instead of the messages to me
    live: bool,
    /// unsent text, each conversation its own (switching to one brings its draft back)
    drafts: std::collections::HashMap<String, String>,
    /// what was sent and is not yet on the bus (SENDING), or failed (NOT SENT): shown under the conversation, above
    /// the line, and kept on disk until it goes
    outbox: Vec<Outgoing>,
    /// STORAGE in the menu: what the panel keeps, measured when the menu opens
    usage: Option<store::Usage>,
    /// what is open in the viewer
    viewer: Option<Viewer>,
    /// the QA pane, while a bug is being written
    qa: Option<Qa>,
    /// the viewer's lines as last drawn: top, bottom, text (for selecting with the pointer)
    view_lines: std::cell::RefCell<Vec<(f64, f64, String)>>,
    /// the viewer's text area as last drawn, and how far it can scroll
    view_body: std::cell::Cell<(f64, f64, f64, f64)>,
    /// the media player's time bar, as drawn (a click on it seeks)
    media_bar: std::cell::Cell<(f64, f64, f64, f64)>,
    /// the viewer's picture: its box, and its size there as it fits (zoom 1)
    view_img: std::cell::Cell<Option<(f64, f64, f64, f64, f64, f64)>>,
    /// the model as last drawn, and how (size, scale, turn, zoom, pan): drawn again only when that changes
    model_img: std::cell::RefCell<Option<([f64; 9], ImageSurface)>>,
    /// SPEAK is reading the viewer (it stops when the viewer closes)
    speaking_view: bool,
    /// two fingers on the picture: theirs ids, where each is, and the zoom, pan and spread when the second came down
    pinch: Option<Pinch>,
    /// the last tap or click on the picture (a second soon after, near it, zooms)
    last_tap: Option<(std::time::Instant, (f64, f64))>,
    view_max: std::cell::Cell<f64>,
    /// the picture being marked as last drawn: its left, top, scale (design px per its pixel), width, height (pixels)
    mark_xf: std::cell::Cell<(f64, f64, f64, f64, f64)>,
    /// the caret in what is typed (a byte offset, on a character boundary)
    caret: usize,
    /// selection anchor byte offset in `input` (`Some(a)` when selecting a range `min(a, caret)..max(a, caret)`)
    input_sel: Option<usize>,
    /// the typed rows as last drawn: top, bottom, and each character boundary's offset and x (for clicks, Up/Down)
    input_rows: std::cell::RefCell<Vec<(f64, f64, Vec<(usize, f64)>)>>,
    /// the same for the QA report's text
    qa_rows: std::cell::RefCell<Vec<(f64, f64, Vec<(usize, f64)>)>>,
    /// the scale the compositor prefers for the panel (0: not said yet)
    #[cfg_attr(windows, allow(dead_code))]
    frac: f64,
    /// when the panel was last drawn (relative times are redrawn every 30 s)
    last_draw: std::time::Instant,
    /// the pointer, where it is (surface coordinates)
    ptr: (f64, f64),
    shift: bool,
    /// each conversation read up to then (unix seconds): what came after is unread (its count on the target's button)
    seen: std::collections::HashMap<String, i64>,
    /// per-space `seen` maps (swapped in when the space changes)
    seen_by_space: std::collections::HashMap<String, std::collections::HashMap<String, i64>>,
    /// the panel's inbox in each space (`me` is the shown one's)
    me_by_space: std::collections::HashMap<String, String>,
    /// messages that came in hidden spaces, since each was last shown
    hidden_unread: std::collections::HashMap<String, usize>,
    /// the panel's start: what came before it counts as read
    started: i64,
    /// how many of the newest messages are scrolled out of view (0: the newest is shown, at the bottom)
    scroll: usize,
    /// the wheel's part-notches, kept until they make a whole step
    wheel: f64,
    /// how many older messages did not fit at the last draw (scrolling up stops when none are left)
    hidden_older: std::cell::Cell<usize>,
    /// LCARS: the message list scrolled up by this many px (0: the newest at the bottom), easing toward its target
    scroll_px: std::cell::Cell<f64>,
    scroll_to: std::cell::Cell<f64>,
    scroll_max: std::cell::Cell<f64>,
    /// the list's height at the last draw (when it grows while scrolled up, what is being read stays put)
    list_h: std::cell::Cell<f64>,
    /// each card's height, laid out once
    card_h_cache: std::cell::RefCell<std::collections::HashMap<u64, f64>>,
    /// the rail's buttons where they were last drawn (index -> top), and, while they move to a new order, where from
    /// and since when
    rail_pos: std::cell::RefCell<std::collections::HashMap<usize, f64>>,
    rail_from: std::cell::RefCell<std::collections::HashMap<usize, f64>>,
    /// scroll offset (px) and max scroll for the non-selected targets in the SEND TO rail
    rail_scroll: f64,
    rail_max: std::cell::Cell<f64>,
    rail_hit_w: std::cell::Cell<f64>,
    /// optional node name filter toggled by the bottom-right node buttons
    node_filter: Option<String>,
    /// sliding double-line toggle state for the north-arm view bar (`PANEL` | `ALL MESSAGES`)
    view_btn_pos: std::cell::Cell<[(f64, f64); 2]>,
    view_slide: Option<(f64, f64, bool, std::time::Instant)>,
    /// sliding double-line toggle state for the south-arm space bar (`PERSONAL` | `WORK` | ...)
    space_btn_pos: std::cell::RefCell<std::collections::HashMap<String, (f64, f64)>>,
    space_slide: Option<(f64, f64, String, std::time::Instant)>,
    /// sliding-in-from-right horizontal forward/share agent picker
    forward: Option<ForwardBar>,
    fwd_max: std::cell::Cell<f64>,
    fwd_rect: std::cell::Cell<(f64, f64, f64, f64)>,
    rail_t: std::cell::Cell<Option<std::time::Instant>>,
    /// the bus's health (markdown) for the menu, as last read; the menu scrolled by this much
    health: String,
    menu_scroll: f64,
    /// ATTACH's file browser, while open (it scrolls by menu_scroll: one interrupt at a time)
    browse: Option<Browse>,
    /// a narrow LCARS pane (no rail): the pane open from the north arm - 0 SEND TO (whom to talk to), 1 OPT (QA, FULL,
    /// PIN, MENU, UPDATE) - an interrupt, as the menu is; and whether the panel is laid out narrow (as last painted)
    pick: Option<u8>,
    compact: std::cell::Cell<bool>,
    /// SAVE (the viewer's file, on the desktop): the browser open to say where - the file, and the name it is to have
    /// (with its caret; the keys type into it while the browser is open)
    saving: Option<(PathBuf, String, usize)>,
    menu_max: std::cell::Cell<f64>,
    /// the user's name (shown on their own messages instead of "you"; /name sets it)
    user_name: String,
    /// a newer build of the panel is installed: UPDATE (blinking) restarts into it
    update_ready: bool,
    /// the server and keys, being typed (busform.rs)
    form: Option<busform::Form>,
    /// the naming dialog (NAME, PANEL NAME): the inbox being named, and the name as typed
    naming: Option<(String, String)>,
    /// Android: the phone is listening since then
    listening: Option<std::time::Instant>,
    /// the button held down (it glows white until let go, then fades)
    held: bool,
    /// the tap: a listener on every message's history copy, alive while the panel is shown
    tap: Option<TapProc>,
    width: u32,
    height: u32,
    /// the output's scale (the compositor's preferred buffer scale): drawn at it, so text is sharp on HiDPI
    scale: i32,
    configured: bool,
    exit: bool,
    needs_redraw: bool,
    ctrl: bool,

    snap: Snapshot,
    selected: usize,
    input: String,
    status: String,
    me: String,
    tx: Sender<Msg>,
}

impl App {

    /// Delete the character before the caret (Backspace, the on-screen keyboard's BKSP); with nothing typed, drop what
    /// is attached
    fn input_selection(&self) -> Option<(usize, usize)> {
        let a = self.input_sel?.min(self.input.len());
        let c = self.caret.min(self.input.len());
        if a == c {
            return None;
        }
        let (lo, hi) = if a < c { (a, c) } else { (c, a) };
        if self.input.is_char_boundary(lo) && self.input.is_char_boundary(hi) {
            Some((lo, hi))
        } else {
            None
        }
    }

    fn delete_input_selection(&mut self) -> bool {
        let Some((lo, hi)) = self.input_selection() else {
            self.input_sel = None;
            return false;
        };
        self.input.replace_range(lo..hi, "");
        self.caret = lo;
        self.input_sel = None;
        true
    }

    fn move_caret(&mut self, next: usize) {
        let next = next.min(self.input.len());
        if self.shift {
            if self.input_sel.is_none() {
                self.input_sel = Some(self.caret.min(self.input.len()));
            }
        } else {
            self.input_sel = None;
        }
        self.caret = next;
    }

    fn backspace(&mut self) {
        if self.delete_input_selection() {
            return;
        }
        if self.input.is_empty() && self.attach.is_some() {
            self.attach = None;
            return;
        }
        let c = self.caret.min(self.input.len());
        if c > 0 {
            let prev = self.prev_boundary(c);
            self.input.replace_range(prev..c, "");
            self.caret = prev;
        }
    }

    /// The on-screen keyboard's height (0 when hidden): five rows of keys
    /// The line to type in, as the chat has it (STT, KEYS and the on-screen keyboard, SEND), its foot at `bottom`;
    /// its top. The chat's line, and MODIFY's under a program.
    pub(crate) fn paint_input_line(&self, cr: &Cr, mx: f64, mw: f64, bottom: f64, ipad: f64) -> f64 {
        let face = LCARS_FONT;
        let chrome = self.chrome_now();
        let send_w = send_w(mw);
        let iw = line_w(mw);
        let osk_h = self.osk_h();
        let (ilines, ih) = self.input_layout(cr, iw - 2.0 * ipad);
        let iy = bottom - 16.0 - ih - osk_h;
        if self.osk {
            self.paint_osk(cr, mx, bottom - 10.0 - osk_h, mw);
        }
        // rounded where it is free (west), square where it meets SEND
        rounded_corners(cr, mx, iy, iw, ih, [20.0, 0.0, 0.0, 20.0]);
        set(cr, SURFACE2);
        let _ = cr.fill_preserve();
        set(cr, if self.focused && !(self.search_focus && self.search.is_some()) { chrome } else { DIM });
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        self.hit(mx, iy, iw, ih, Hit::Input);
        let typed = !self.input.is_empty();
        if typed {
            font(cr, body(), 16.0, false);
            let mut ly = iy + 26.0;
            let mut geo = Vec::new();
            let c = self.caret.min(self.input.len());
            let sel = self.input_selection();
            for (a, b) in &ilines {
                let row = &self.input[*a..*b];
                if let Some((slo, shi)) = sel {
                    let rlo = slo.max(*a);
                    let rhi = shi.min(*b);
                    if rhi > rlo {
                        let sx0 = mx + ipad + text_w(cr, &row[..rlo - a]);
                        let sx1 = mx + ipad + text_w(cr, &row[..rhi - a]);
                        cr.set_source_rgba(chrome.0, chrome.1, chrome.2, 0.34);
                        cr.rectangle(sx0, ly - 16.0, (sx1 - sx0).max(4.0), 20.0);
                        let _ = cr.fill();
                    }
                }
                set(cr, TEXT);
                cr.move_to(mx + ipad, ly);
                let _ = show_m(cr, row);
                // each character boundary's x (for clicks and Up/Down)
                let mut bounds = vec![(*a, mx + ipad)];
                for (k, ch) in row.char_indices() {
                    let end = k + ch.len_utf8();
                    bounds.push((a + end, mx + ipad + text_w(cr, &row[..end])));
                }
                if *a <= c && c <= *b {
                    let cx = mx + ipad + text_w(cr, &row[..c - a]);
                    set(cr, chrome);
                    cr.rectangle(cx, ly - 16.0, 2.0, 20.0);
                    let _ = cr.fill();
                }
                geo.push((ly - 18.0, ly + 4.0, bounds));
                ly += 22.0;
            }
            *self.input_rows.borrow_mut() = geo;
        } else if self.focused && self.kb_focus && !(self.search_focus && self.search.is_some()) {
            // focused and empty: no placeholder, the caret waits
            set(cr, chrome);
            cr.rectangle(mx + ipad, iy + 10.0, 2.0, 20.0);
            let _ = cr.fill();
            *self.input_rows.borrow_mut() = vec![(iy, iy + ih, vec![(0, mx + ipad)])];
        } else {
            self.input_rows.borrow_mut().clear();
            font(cr, face, 16.0, false);
            set(cr, DIM);
            // (a phone has none of the desktop's keys)
            let hint = if self.naming.is_some() { "TYPE A NAME  ·  ENTER SETS IT  ·  ESC CANCELS" } else if cfg!(droid) { "MESSAGE" } else if self.focused { "TYPE  ·  ENTER SENDS  ·  SHIFT+ENTER NEW LINE  ·  CTRL+V PASTES" } else { "SUPER+Z OR CLICK TO ANSWER" };
            cr.move_to(mx + ipad, iy + 26.0);
            let _ = show_m(cr, &ellipsize(cr, hint, iw - 2.0 * ipad));
        }
        let sx = mx + iw + GUT;
        // (small buttons take smaller names)
        let size = if send_w < 46.0 { 12.0 } else if send_w < 70.0 { 14.0 } else { 18.0 };
        self.paint_line_opts(cr, mx, mw, iy - OPT_ROW);
        // SEND: square where it faces the box, rounded at its free east end
        rounded_corners(cr, sx, iy, send_w, ih, [0.0, 20.0, 20.0, 0.0]);
        set(cr, if typed || self.attach.is_some() || self.resendable() { ORANGE } else { (0.45, 0.32, 0.24) });
        let _ = cr.fill();
        self.flash_r(cr, sx, iy, send_w, ih, [0.0, 20.0, 20.0, 0.0]);
        self.hit(sx, iy, send_w, ih, Hit::Send);
        font(cr, face, size, false);
        set(cr, BLACK);
        // (the line's action: SET when it is a name being typed)
        let act = if self.naming.is_some() { "SET" } else if self.input.trim().is_empty() && self.attach.is_none() && self.resendable() { "RESEND" } else { "SEND" };
        // (a narrow button: the word made smaller to fit)
        let tw = text_w(cr, act);
        if tw > send_w - 8.0 {
            font(cr, face, size * (send_w - 8.0) / tw, false);
        }
        cr.move_to(sx + (send_w - text_w(cr, act)) / 2.0, iy + ih / 2.0 + 7.0);
        let _ = show_m(cr, act);
        iy - self.opt_h()
    }

    /// The option row's pills over the line: ATTACH, STT, KEYS where they apply, and SEARCH in the chat
    fn line_opts(&self) -> Vec<(&'static str, Hit, (f64, f64, f64))> {
        let mut v = vec![];
        if self.can_attach() {
            v.push(("ATTACH", Hit::Attach, if self.attach.is_some() { AMBER } else { ROSE }));
        }
        if !self.sttme.is_empty() {
            let tl = if self.talk.is_some() || self.listening.is_some() { "LISTENING" } else if self.transcribing { "HEARING" } else { "STT" };
            v.push((tl, Hit::Talk, if self.transcribing { AMBER } else { GREEN }));
        }
        if self.has_touch() || self.osk {
            v.push(("KEYS", Hit::Keys, if self.osk { AMBER } else { LILAC }));
        }
        // a message here that did not go: DISCARD takes it away (its text back on the line, if the line is empty)
        if self.naming.is_none() && self.viewer.is_none() && self.resendable() {
            v.push(("DISCARD", Hit::Discard, RED));
        }
        // ALL PANELS: the answer asked for on every panel (only to an agent: a panel answers no one)
        if self.naming.is_none() && self.viewer.is_none() && !self.chat().starts_with("panel.") {
            v.push(("ALL PANELS", Hit::AnswerAll, if ANSWER_ALL.load(Ordering::Relaxed) { AMBER } else { BLUE }));
        }
        if self.naming.is_none() && self.viewer.is_none() {
            v.push(("SEARCH", Hit::Search, if self.search.is_some() { AMBER } else { BLUE }));
        }
        v
    }

    /// An edit made as the line is edited, on SEARCH's text and caret instead (what is attached, and the line's rows,
    /// left as they were)
    fn search_edit(&mut self, f: impl FnOnce(&mut App)) {
        let Some((t, c)) = self.search.take() else { return f(self) };
        let typed = std::mem::replace(&mut self.input, t.replace('\n', " "));
        let typed_caret = std::mem::replace(&mut self.caret, c);
        let attach = self.attach.take();
        let rows = std::mem::take(&mut *self.input_rows.borrow_mut());
        f(self);
        *self.input_rows.borrow_mut() = rows;
        let t = std::mem::replace(&mut self.input, typed).replace('\n', " ");
        let c = std::mem::replace(&mut self.caret, typed_caret).min(t.len());
        self.attach = attach;
        self.search = Some((t, c));
        self.scroll_to.set(0.0);
        self.scroll_px.set(0.0);
    }

    /// SEARCH: its box opened (the keys go to it) or closed (the whole conversation again, the keys to the line)
    fn toggle_search(&mut self) {
        if self.search.take().is_none() {
            self.search = Some((String::new(), 0));
            self.search_focus = true;
            self.kb_focus = true;
        } else {
            self.search_focus = false;
        }
        self.scroll_to.set(0.0);
        self.scroll_px.set(0.0);
        self.card_h_cache.borrow_mut().clear();
        self.needs_redraw = true;
    }

    /// SEARCH's box under the heading: the chat's kind of box (rounded, outlined; the caret while the keys are in it),
    /// how many messages have it, CLOSE; its height with the gap under it
    fn paint_search(&self, cr: &Cr, mx: f64, y: f64, mw: f64) -> f64 {
        let Some((text, caret)) = &self.search else { return 0.0 };
        let chrome = self.chrome_now();
        let h = 40.0;
        let close_w = if mw < 420.0 { 70.0 } else { 90.0 };
        let n = if text.trim().is_empty() { None } else { Some(self.cards().len()) };
        font(cr, LCARS_FONT, 15.0, false);
        let count = n.map(|n| if n == 1 { "1 MESSAGE".to_string() } else { format!("{n} MESSAGES") }).unwrap_or_default();
        let count_w = if count.is_empty() || mw < 420.0 { 0.0 } else { text_w(cr, &count) + 24.0 };
        let bw = mw - close_w - GUT - count_w;
        rounded_corners(cr, mx, y, bw, h, [20.0, 0.0, 0.0, 20.0]);
        set(cr, SURFACE2);
        let _ = cr.fill_preserve();
        let on = self.search_focus && self.focused;
        set(cr, if on { chrome } else { DIM });
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        self.hit(mx, y, bw, h, Hit::SearchBox);
        let pad = 18.0;
        if text.is_empty() && !on {
            font(cr, LCARS_FONT, 16.0, false);
            set(cr, DIM);
            cr.move_to(mx + pad, y + 26.0);
            let _ = show_m(cr, &ellipsize(cr, "SEARCH THIS CONVERSATION", bw - 2.0 * pad));
        } else {
            font(cr, body(), 16.0, false);
            // (a long search keeps its end, where the caret is)
            let c = (*caret).min(text.len());
            let mut from = 0;
            while from < c && text_w(cr, &text[from..c]) > bw - 2.0 * pad - 4.0 {
                from += text[from..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
            }
            let shown = &text[from..];
            set(cr, TEXT);
            cr.move_to(mx + pad, y + 26.0);
            let _ = show_m(cr, &ellipsize(cr, shown, bw - 2.0 * pad));
            if on {
                set(cr, chrome);
                cr.rectangle(mx + pad + text_w(cr, &text[from..c]), y + 10.0, 2.0, 20.0);
                let _ = cr.fill();
            }
        }
        if count_w > 0.0 {
            font(cr, LCARS_FONT, 15.0, false);
            set(cr, if n == Some(0) { RED } else { chrome });
            cr.move_to(mx + bw + (count_w - text_w(cr, &count)) / 2.0 + GUT / 2.0, y + 26.0);
            let _ = show_m(cr, &count);
        }
        // CLOSE: square where it faces the box, rounded at its free east end
        let cx = mx + mw - close_w;
        rounded_corners(cr, cx, y, close_w, h, [0.0, 20.0, 20.0, 0.0]);
        set(cr, RED);
        let _ = cr.fill();
        self.flash_r(cr, cx, y, close_w, h, [0.0, 20.0, 20.0, 0.0]);
        self.hit(cx, y, close_w, h, Hit::Search);
        font(cr, LCARS_FONT, 16.0, false);
        set(cr, BLACK);
        cr.move_to(cx + (close_w - text_w(cr, "CLOSE")) / 2.0, y + 26.0);
        let _ = show_m(cr, "CLOSE");
        h + 12.0
    }

    /// The option row's height with its gap (0: no row)
    pub(crate) fn opt_h(&self) -> f64 {
        if self.line_opts().is_empty() { 0.0 } else { OPT_ROW }
    }

    /// The option row at `y`: pills with a gutter between (as the file browser's places), SEARCH at the east end;
    /// STT's trace over it
    fn paint_line_opts(&self, cr: &Cr, mx: f64, mw: f64, y: f64) {
        let opts = self.line_opts();
        if opts.is_empty() {
            return;
        }
        let narrow = mw < 420.0;
        font(cr, LCARS_FONT, if narrow { 14.0 } else { 16.0 }, false);
        let widths: Vec<f64> = opts.iter().map(|(l, _, _)| text_w(cr, l) + if narrow { 22.0 } else { 36.0 }).collect();
        let mut x = mx;
        for (i, ((label, hit, color), w)) in opts.iter().zip(&widths).enumerate() {
            // SEARCH keeps to the east end
            let px = if matches!(hit, Hit::Search) && i > 0 { (mx + mw - w).max(x) } else { x };
            rounded(cr, px, y, *w, OPT_PILL, OPT_PILL / 2.0);
            set(cr, *color);
            let _ = cr.fill();
            self.flash_r(cr, px, y, *w, OPT_PILL, [OPT_PILL / 2.0; 4]);
            self.hit(px, y, *w, OPT_PILL, hit.clone());
            set(cr, BLACK);
            cr.move_to(px + (w - text_w(cr, label)) / 2.0, y + 23.0);
            let _ = show_m(cr, label);
            if matches!(hit, Hit::Talk) {
                // sttme's trace, over the messages just above STT (a pane narrower than the capsule: shrunk to fit)
                let k = (mw / 320.0).min(1.0);
                let cx = if k < 1.0 { mx + mw / 2.0 } else { (px + w / 2.0).clamp(mx + 170.0, (mx + mw - 170.0).max(mx + 170.0)) };
                let _ = cr.save();
                cr.translate(cx, y);
                cr.scale(k, k);
                self.paint_trace(cr, 0.0, 0.0);
                let _ = cr.restore();
            }
            x = px + w + GUT;
        }
    }

    /// The keyboard's letter keys as they were drawn: (letter, x, y, w, h)
    fn osk_letters(&self) -> Vec<(char, f64, f64, f64, f64)> {
        self.hits
            .borrow()
            .iter()
            .filter_map(|(x, y, w, h, hit)| match hit {
                Hit::Key(k) if k.len() == 1 && k.as_bytes()[0].is_ascii_lowercase() => Some((k.as_bytes()[0] as char, *x, *y, *w, *h)),
                _ => None,
            })
            .collect()
    }

    /// A swipe can start here: the keyboard is up and this is one of its letters
    fn swipe_starts(&self, dx: f64, dy: f64) -> bool {
        self.osk && self.hit_at(dx, dy).is_some_and(|h| matches!(&h.4, Hit::Key(k) if k.len() == 1 && k.as_bytes()[0].is_ascii_lowercase()))
    }

    /// The finger (or button) let go: a word from the path, or, if it never left its key, that key typed
    fn swipe_end(&mut self) {
        let Some(path) = self.swipe.take() else { return };
        let keys = self.osk_letters();
        let kw = keys.first().map(|k| k.3).unwrap_or(40.0);
        let start = path[0];
        let moved = path.iter().any(|p| ((p.0 - start.0).powi(2) + (p.1 - start.1).powi(2)).sqrt() > kw * 0.75);
        self.light(None);
        self.needs_redraw = true;
        if !moved {
            if let Some((_, _, _, _, Hit::Key(k))) = self.hit_at(start.0, start.1) {
                self.swipe_alts.clear();
                self.swipe_word = None;
                let t = self.osk_char(&k);
                self.osk_edit(|a| a.insert(&t));
                self.osk_shift = false;
                play(Snd::KeyLetter);
            }
            return;
        }
        let centres: Vec<(char, f64, f64)> = keys.iter().map(|(c, x, y, w, h)| (*c, x + w / 2.0, y + h / 2.0)).collect();
        let words = swipe::decode(&path, &centres, kw + OSK_GAP, 5);
        let Some(first) = words.first().cloned() else {
            play(Snd::Denied);
            self.status = "no word for that swipe".into();
            return;
        };
        self.swipe_alts = words[1..].to_vec();
        self.swipe_put(&first);
        play(Snd::KeyLetter);
    }

    /// A swiped word into the line: a space before it if it needs one, one after; Shift capitalises it, CAPS shouts it
    fn swipe_put(&mut self, w: &str) {
        let w = if self.osk_caps {
            w.to_uppercase()
        } else if self.osk_shift {
            let mut c = w.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        } else {
            w.to_string()
        };
        self.osk_shift = false;
        self.osk_edit(|a| {
            let c = a.caret.min(a.input.len());
            let sp = a.input[..c].chars().last().is_some_and(|ch| !ch.is_whitespace() && !"([{\"'".contains(ch));
            let at = c + if sp { 1 } else { 0 };
            a.insert(&format!("{}{w} ", if sp { " " } else { "" }));
            a.swipe_word = Some((at, at + w.len()));
        });
        self.needs_redraw = true;
    }

    /// One of the other words for the last swipe, in place of the one it put in (that one joins the others)
    fn swipe_alt(&mut self, i: usize) {
        let (Some((a, b)), Some(alt)) = (self.swipe_word, self.swipe_alts.get(i).cloned()) else { return };
        self.osk_edit(|app| {
            if b > app.input.len() || !app.input.is_char_boundary(a) || !app.input.is_char_boundary(b) {
                return;
            }
            let old = app.input[a..b].to_string();
            // (in the case it was put in)
            let alt = if old.chars().all(|c| !c.is_lowercase()) && old.len() > 1 {
                alt.to_uppercase()
            } else if old.chars().next().is_some_and(char::is_uppercase) {
                let mut c = alt.chars();
                c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
            } else {
                alt.clone()
            };
            app.input.replace_range(a..b, &alt);
            app.caret = (a + alt.len() + 1).min(app.input.len());
            app.swipe_word = Some((a, a + alt.len()));
            app.swipe_alts[i] = old.to_lowercase();
        });
        play(Snd::KeyLetter);
        self.needs_redraw = true;
    }

    fn osk_h(&self) -> f64 {
        if self.osk { 5.0 * (OSK_KEY + OSK_GAP) + 10.0 } else { 0.0 }
    }

    /// What a key types now: shift (one key) gives its shifted character, caps lock a letter's capital
    fn osk_char(&self, k: &str) -> String {
        let Some(c) = k.chars().next().filter(|_| k.chars().count() == 1) else { return k.to_string() };
        if c.is_ascii_alphabetic() {
            return if self.osk_shift ^ self.osk_caps { c.to_ascii_uppercase().to_string() } else { c.to_string() };
        }
        if self.osk_shift {
            if let Some((_, up)) = SHIFTED.iter().find(|(d, _)| *d == c) {
                return up.to_string();
            }
        }
        c.to_string()
    }

    /// The on-screen keyboard, LCARS and traditional: a typewriter's rows (BKSP at the end of the numbers, TAB and CAPS
    /// and the two SHIFTs where a keyboard has them, SEND as its Enter), square keys in the panel's colours, the actions
    /// in the strong ones; PASTE, SPACE and the caret on the bottom row. Each lights while pressed.
    fn paint_osk(&self, cr: &Cr, x: f64, y: f64, w: f64) {
        // (the label, what it does, its width in keys, its colour); a one-character label types itself
        type K = (&'static str, Option<Hit>, f64, (f64, f64, f64));
        let ch = |c: &'static str, col| -> K { (c, None, 1.0, col) };
        let row0: Vec<K> = ["`", "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "-", "="].iter().map(|c| ch(c, DIM)).chain([("BKSP", Some(Hit::KeyBack), 2.0, RED)]).collect();
        let row1: Vec<K> = [("TAB", Some(Hit::Key("\t".into())), 1.5, AMBER)].into_iter().chain(["q", "w", "e", "r", "t", "y", "u", "i", "o", "p", "[", "]"].iter().map(|c| ch(c, LILAC))).chain([("\\", None, 1.5, LILAC)]).collect();
        let row2: Vec<K> = [("CAPS", Some(Hit::KeyCaps), 1.75, if self.osk_caps { TEXT } else { AMBER })].into_iter().chain(["a", "s", "d", "f", "g", "h", "j", "k", "l", ";", "'"].iter().map(|c| ch(c, BLUE))).chain([("ENTER", Some(Hit::KeyEnter), 2.25, ORANGE)]).collect();
        let shift = if self.osk_shift { TEXT } else { AMBER };
        let row3: Vec<K> = [("SHIFT", Some(Hit::KeyShift), 2.25, shift)].into_iter().chain(["z", "x", "c", "v", "b", "n", "m", ",", ".", "/"].iter().map(|c| ch(c, ROSE))).chain([("SHIFT", Some(Hit::KeyShift), 2.75, shift)]).collect();
        // (STT is beside the line and in QA's buttons: not repeated here)
        let mut row4: Vec<K> = vec![("HIDE", Some(Hit::Keys), 2.0, DIM), ("PASTE", Some(Hit::PasteLine), 2.0, ROSE)];
        let space_w = 15.0 - row4.iter().map(|k| k.2).sum::<f64>() - 2.0;
        row4.push(("SPACE", Some(Hit::Key(" ".into())), space_w, LILAC));
        row4.push(("<", Some(Hit::KeyLeft), 1.0, AMBER));
        row4.push((">", Some(Hit::KeyRight), 1.0, AMBER));
        let unit = (w - 14.0 * OSK_GAP) / 15.0;
        let mut ky = y + 6.0;
        for (ri, row) in [row0, row1, row2, row3, row4].into_iter().enumerate() {
            // after a swipe: the other words it may have been, where the numbers were (BKSP stays)
            if ri == 0 && !self.swipe_alts.is_empty() {
                let bk = 2.0 * unit;
                let n = self.swipe_alts.len().min(4);
                let aw = (w - bk - n as f64 * OSK_GAP) / n as f64;
                for (i, alt) in self.swipe_alts.iter().take(n).enumerate() {
                    let ax = x + i as f64 * (aw + OSK_GAP);
                    rounded(cr, ax, ky, aw, OSK_KEY, 16.0);
                    set(cr, GREEN);
                    let _ = cr.fill();
                    self.flash_r(cr, ax, ky, aw, OSK_KEY, [16.0; 4]);
                    font(cr, LCARS_FONT, 22.0, false);
                    set(cr, BLACK);
                    let t = ellipsize(cr, &alt.to_uppercase(), aw - 16.0);
                    cr.move_to(ax + (aw - text_w(cr, &t)) / 2.0, ky + OSK_KEY / 2.0 + 8.0);
                    let _ = show_m(cr, &t);
                    self.hit(ax, ky, aw, OSK_KEY, Hit::SwipeAlt(i));
                }
                let bx = x + w - bk;
                rounded(cr, bx, ky, bk, OSK_KEY, 16.0);
                set(cr, RED);
                let _ = cr.fill();
                self.flash_r(cr, bx, ky, bk, OSK_KEY, [16.0; 4]);
                font(cr, LCARS_FONT, 17.0, false);
                set(cr, BLACK);
                cr.move_to(bx + bk - 8.0 - text_w(cr, "BKSP"), ky + OSK_KEY - 8.0);
                let _ = show_m(cr, "BKSP");
                self.hit(bx, ky, bk, OSK_KEY, Hit::KeyBack);
                ky += OSK_KEY + OSK_GAP;
                continue;
            }
            let n = row.len() as f64;
            let units: f64 = row.iter().map(|k| k.2).sum();
            // the row's keys share the width exactly (the gaps between them included)
            let scale = (w - (n - 1.0) * OSK_GAP) / (units * unit);
            let mut kx = x;
            for (label, hit, ku, col) in row {
                let kw = ku * unit * scale;
                // the keys that type are square; the controls are rounded
                if hit.is_some() {
                    rounded(cr, kx, ky, kw, OSK_KEY, 16.0);
                } else {
                    cr.rectangle(kx, ky, kw, OSK_KEY);
                }
                set(cr, col);
                let _ = cr.fill();
                self.flash_r(cr, kx, ky, kw, OSK_KEY, if hit.is_some() { [16.0; 4] } else { [0.0; 4] });
                let typed = hit.is_none();
                let shown = if typed { self.osk_char(label) } else { label.to_string() };
                set(cr, BLACK);
                if typed {
                    font(cr, LCARS_FONT, 24.0, false);
                    cr.move_to(kx + (kw - text_w(cr, &shown)) / 2.0, ky + OSK_KEY / 2.0 + 9.0);
                } else {
                    // an action's name sits at the key's lower right, as on the panel's other buttons
                    font(cr, LCARS_FONT, 17.0, false);
                    let mut lw = text_w(cr, &shown);
                    if lw + 16.0 <= kw {
                        cr.move_to(kx + kw - 8.0 - lw, ky + OSK_KEY - 8.0);
                    } else {
                        // a narrow keyboard: the name made to fit, in the key's middle
                        font(cr, LCARS_FONT, (17.0 * (kw - 4.0) / lw).clamp(9.0, 17.0), false);
                        lw = text_w(cr, &shown);
                        cr.move_to(kx + (kw - lw) / 2.0, ky + OSK_KEY / 2.0 + 6.0);
                    }
                }
                let _ = show_m(cr, &shown);
                self.hit(kx, ky, kw, OSK_KEY, hit.unwrap_or_else(|| Hit::Key(label.to_string())));
                kx += kw + OSK_GAP;
            }
            ky += OSK_KEY + OSK_GAP;
        }
        // a swipe being drawn: its trail over the keys
        if let Some(path) = self.swipe.as_ref().filter(|p| p.len() > 1) {
            cr.set_line_cap(cairo::LineCap::Round);
            cr.set_line_join(cairo::LineJoin::Round);
            cr.set_source_rgba(TEXT.0, TEXT.1, TEXT.2, 0.75);
            cr.set_line_width(7.0);
            cr.move_to(path[0].0, path[0].1);
            for p in &path[1..] {
                cr.line_to(p.0, p.1);
            }
            let _ = cr.stroke();
        }
    }

    /// The part of the panel at a design point (the topmost)
    fn hit_at(&self, dx: f64, dy: f64) -> Option<(f64, f64, f64, f64, Hit)> {
        self.hits.borrow().iter().rev().find(|(hx, hy, hw, hh, _)| dx >= *hx && dx <= hx + hw && dy >= *hy && dy <= hy + hh).cloned()
    }

    /// Light a button while it is held (LCARS: white with a glow while pressed, fading once let go)
    fn light(&mut self, r: Option<(f64, f64, f64, f64)>) {
        match r {
            Some(r) => {
                self.pressed = Some((r, std::time::Instant::now()));
                self.held = true;
            }
            None => {
                self.held = false;
                if let Some((r, _)) = self.pressed {
                    self.pressed = Some((r, std::time::Instant::now()));
                }
            }
        }
        self.needs_redraw = true;
    }

    /// STT pressed: record the microphone (16 kHz mono) until it is let go, sttme's trace live above STT, its cue
    // a phone listens with its own speech to text: what it hears comes back as typed text
    #[cfg(droid)]
    fn start_talk(&mut self, r: (f64, f64, f64, f64)) {
        self.light(Some(r));
        if self.transcribing {
            return;
        }
        if self.listening.take().is_some() {
            // a second press: that is all of it
            android::voice(false);
            self.transcribing = true;
        } else {
            self.listening = Some(std::time::Instant::now());
            self.status = "listening".into();
            android::voice(true);
        }
        self.needs_redraw = true;
    }

    #[cfg(not(droid))]
    fn start_talk(&mut self, r: (f64, f64, f64, f64)) {
        if self.talk.is_some() || self.transcribing {
            return;
        }
        if !self.focused {
            self.show(true);
        }
        // --raw: plain samples (to a pipe pw-record otherwise writes an AU stream, big-endian: read as little-endian
        // 16-bit, any voice came out as white noise - tablet, 2026-12-06)
        let mut child = match Command::new("pw-record").args(["--raw", "--rate", "16000", "--channels", "1", "--format", "s16", "-"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            Ok(c) => c,
            Err(e) => {
                self.status = format!("no microphone recorder (pw-record): {e}");
                return;
            }
        };
        let Some(mut out) = child.stdout.take() else { return };
        beep(BEEP_LISTEN, "listen");
        *self.trace.lock().unwrap() = Trace::default();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (trace, stop, tx, sttme) = (self.trace.clone(), cancel.clone(), self.tx.clone(), self.sttme.clone());
        std::thread::spawn(move || {
            use std::io::Read;
            let mut cond = Conditioner::new();
            let (mut pcm, mut sum) = (Vec::<i16>::new(), 0.0f64);
            let mut buf = [0u8; 640];
            let mut frame = 0usize;
            // 20 ms frames (320 samples): conditioned, kept, and a bar of the trace each
            loop {
                if out.read_exact(&mut buf).is_err() {
                    break;
                }
                let mut sq = 0.0;
                for c in buf.chunks_exact(2) {
                    let v = cond.process(i16::from_le_bytes([c[0], c[1]]) as f64 / 32768.0);
                    sq += v * v;
                    pcm.push((v.clamp(-1.0, 1.0) * 32767.0) as i16);
                }
                sum += sq;
                trace.lock().unwrap().step((sq / 320.0).sqrt() as f32);
                frame += 1;
                if frame % 2 == 0 {
                    wake();
                }
            }
            if stop.load(std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let rms = (sum / pcm.len().max(1) as f64).sqrt();
            // white noise (a microphone input that is not working: tablet's gave ~8000 zero crossings a second at 0.58
            // RMS, 2026-12-06): said, not sent - Whisper makes words up from it as from silence
            let crossings = pcm.windows(2).filter(|w| (w[0] >= 0) != (w[1] >= 0)).count() as f64 / (pcm.len().max(1) as f64 / 16000.0);
            let r = if rms > 0.2 && crossings > 5000.0 {
                Err("the microphone gives only noise (its input is not working): nothing was sent".to_string())
            } else if rms < TALK_RMS {
                // silence: Whisper makes words up for it ("Thank you."), so a quiet recording is not sent
                Ok(String::new())
            } else {
                let path = runtime_dir().join("agents-widget-talk.wav");
                let r = fs::write(&path, wav16k(&pcm)).map_err(|e| format!("the recording: {e}")).and_then(|_| {
                    Command::new(&sttme)
                        .arg("transcribe")
                        .arg(&path)
                        // sttme logs to stdout: quiet, so only the words come back
                        .env("RUST_LOG", "error")
                        .stdin(Stdio::null())
                        .output()
                        .map_err(|e| format!("sttme: {e}"))
                        .and_then(|o| {
                            if o.status.success() {
                                let out = String::from_utf8_lossy(&o.stdout).to_string();
                                Ok(out.lines().map(str::trim).filter(|l| !l.is_empty() && !l.contains(" INFO ") && !l.contains(" WARN ") && !l.starts_with('\u{1b}')).last().unwrap_or("").to_string())
                            } else {
                                Err(format!("sttme: {}", String::from_utf8_lossy(&o.stderr).lines().last().unwrap_or("failed")))
                            }
                        })
                });
                let _ = fs::remove_file(&path);
                r
            };
            let _ = tx.send(Msg::Heard(r));
            wake();
        });
        self.talk = Some(Talk { child, cancel, at: std::time::Instant::now() });
        self.status = "listening: speak, then let go".into();
        self.light(Some(r));
    }

    /// STT let go: the recording ends and sttme transcribes it into the line (held under half a second: dropped)
    #[cfg(droid)]
    fn stop_talk(&mut self) {
        self.light(None);
        // let go after holding: done; after a tap it goes on until the speech ends
        if self.listening.is_some_and(|at| at.elapsed() >= Duration::from_millis(600)) {
            self.listening = None;
            self.transcribing = true;
            self.status = "hearing it…".into();
            android::voice(false);
        }
    }

    #[cfg(not(droid))]
    fn stop_talk(&mut self) {
        let Some(mut t) = self.talk.take() else { return };
        self.light(None);
        if t.at.elapsed() < Duration::from_millis(500) {
            t.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            self.status = "hold STT while you speak".into();
        } else {
            self.transcribing = true;
            self.status = "hearing it…".into();
        }
        // SIGINT: pw-record ends its stream; the reader takes it from there
        #[cfg(unix)]
        unsafe {
            libc::kill(t.child.id() as i32, libc::SIGINT)
        };
        #[cfg(windows)]
        let _ = t.child.kill();
        std::thread::spawn(move || {
            let _ = t.child.wait();
        });
    }

    /// sttme's HUD (waveform.rs) above STT while it listens or hears: an obsidian capsule with an amber edge that
    /// brightens with the voice, the pulsing beacon, the divider tick, 34 scrolling bars
    fn paint_trace(&self, cr: &Cr, cx: f64, bottom: f64) {
        if self.talk.is_none() && self.listening.is_none() && !self.transcribing {
            return;
        }
        let tr = self.trace.lock().unwrap().clone();
        let (w, h) = (320.0, 62.0);
        let (x, y) = (cx - w / 2.0, bottom - h - 10.0);
        let voice = tr.level as f64;
        let t = self.talk.as_ref().map(|t| t.at).or(self.listening).map_or(0.0, |at| at.elapsed().as_secs_f64());
        let pulse = 0.5 + 0.5 * (t * std::f64::consts::TAU * 1.2).sin();
        rounded(cr, x, y, w, h, h / 2.0);
        cr.set_source_rgba(16.0 / 255.0, 20.0 / 255.0, 30.0 / 255.0, 0.94);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(1.0, (158.0 + 42.0 * voice) / 255.0, (58.0 + 50.0 * voice) / 255.0, 0.72 + 0.28 * voice);
        cr.set_line_width(1.6);
        let _ = cr.stroke();
        // the beacon: listening, it pulses; hearing, it holds amber
        let (bx, by) = (x + 30.0, y + h / 2.0);
        let halo = 13.5 + 4.5 * voice;
        let g = cairo::RadialGradient::new(bx, by, 0.0, bx, by, halo);
        g.add_color_stop_rgba(0.0, 1.0, 112.0 / 255.0, 48.0 / 255.0, 0.30 + 0.35 * pulse);
        g.add_color_stop_rgba(1.0, 1.0, 112.0 / 255.0, 48.0 / 255.0, 0.0);
        let _ = cr.set_source(&g);
        cr.arc(bx, by, halo, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        let dot = if self.talk.is_some() { 5.5 + 0.9 * pulse + 1.8 * voice } else { 5.5 };
        cr.set_source_rgb(1.0, (104.0 + 58.0 * if self.talk.is_some() { pulse } else { 1.0 }) / 255.0, 50.0 / 255.0);
        cr.arc(bx, by, dot, 0.0, std::f64::consts::TAU);
        let _ = cr.fill();
        // the divider
        cr.set_source_rgba(1.0, 168.0 / 255.0, 74.0 / 255.0, 0.6);
        rounded(cr, x + 52.0 - 1.3, by - 13.0, 2.6, 26.0, 1.3);
        let _ = cr.fill();
        // the bars: the oldest taper away at the divider; amber to white with the level
        for (i, lv) in tr.bars.iter().enumerate() {
            let taper = if i < 2 { 0.4 + 0.3 * i as f64 } else { 1.0 };
            let hh = (2.1 + *lv as f64 * 24.0) * taper;
            let bxx = x + 65.0 + i as f64 * 7.0;
            let k = *lv as f64;
            cr.set_source_rgb(1.0, (160.0 + 80.0 * k) / 255.0, (70.0 + 160.0 * k) / 255.0);
            rounded(cr, bxx - 2.1, by - hh, 4.2, hh * 2.0, 2.1);
            let _ = cr.fill();
        }
    }

    /// A held key's action again (BKSP, the caret)
    fn key_action(&mut self, hit: &Hit) {
        self.swipe_alts.clear();
        self.swipe_word = None;
        self.osk_edit(|app| match hit {
            Hit::KeyBack => app.backspace(),
            Hit::KeyLeft => app.caret = app.prev_boundary(app.caret.min(app.input.len())),
            Hit::KeyRight => app.caret = app.next_boundary(app.caret.min(app.input.len())),
            _ => {}
        });
        self.needs_redraw = true;
    }

    /// The keys that repeat while held
    fn repeats(hit: &Hit) -> bool {
        matches!(hit, Hit::KeyBack | Hit::KeyLeft | Hit::KeyRight)
    }

    /// An on-screen keyboard edit, on the QA report's text while the QA pane is open (its own text and caret), else on
    /// the line
    fn osk_edit(&mut self, f: impl FnOnce(&mut App)) {
        if self.form.is_some() {
            return self.form_edit(f);
        }
        let on_qa = self.qa.as_ref().is_some_and(|q| q.marking.is_none()) && self.viewer.is_none() && !self.menu_open;
        if !on_qa && self.search.is_some() && self.search_focus && self.viewer.is_none() && self.naming.is_none() {
            return self.search_edit(f);
        }
        if !on_qa {
            f(self);
            return;
        }
        let (q, qc) = self.qa.as_mut().map(|q| (std::mem::take(&mut q.text), q.caret)).unwrap_or_default();
        let typed = std::mem::replace(&mut self.input, q);
        let typed_caret = std::mem::replace(&mut self.caret, qc);
        let attach = self.attach.take();
        f(self);
        let q = std::mem::replace(&mut self.input, typed);
        let qc = std::mem::replace(&mut self.caret, typed_caret);
        self.attach = attach;
        if let Some(qa) = &mut self.qa {
            qa.text = q;
            qa.caret = qc;
        }
    }


    fn after_show(&mut self) {
        VISIBLE.store(true, Ordering::Relaxed);
        if self.tap.is_none() {
            self.start_tap();
            // (what went by while it was hidden)
            self.load_history();
        }
        self.needs_redraw = true;
    }

    /// The live tap for the space shown: history.# in that vhost, its lines to that space's folder
    fn start_tap(&mut self) {
        let space = current_space();
        #[cfg(api_bus)]
        {
            self.tap = winbus::tap(&space);
        }
        #[cfg(linux_desk)]
        {
        self.tap = Command::new("python3")
            .arg(bus_dir().join("bin/amqp_consume.py"))
            .arg(tap_name())
            .arg(std::process::id().to_string())
            .args(["--bind", "history.#", "--tap"])
            .env("RMQ_SPACE", &space)
            .env("RMQ_VHOST", space_vhost(&space))
            .env("RMQ_INBOX_DIR", inbox_dir(&space))
            .env("RMQ_BASE_INBOX", base_inbox_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        }
    }

    /// Show another space: everything the panel shows and does is that space's from now on.
    fn set_space(&mut self, space: String) {
        let prev = current_space();
        if space == prev {
            return;
        }
        if let Some(&(fx, fw)) = self.space_btn_pos.borrow().get(&prev) {
            if fw > 0.0 {
                self.space_slide = Some((fx, fw, prev.clone(), std::time::Instant::now()));
            }
        }
        let saved_seen = std::mem::take(&mut self.seen);
        self.seen_by_space.insert(prev, saved_seen);
        self.seen = self.seen_by_space.remove(&space).unwrap_or_default();
        set_current_space(&space);
        SPACE_CHANGED.store(true, Ordering::Relaxed);
        save_settings(self.theme, self.zoom, self.pinned);
        self.me = self.me_of(&space).to_string();
        self.hidden_unread.remove(&space);
        self.snap = Snapshot::default();
        self.selected = 0;
        self.traffic.clear();
        self.qa = None;
        self.viewer = None;
        self.health.clear();
        self.scroll = 0;
        self.rail_scroll = 0.0;
        self.node_filter = None;
        self.scroll_to.set(0.0);
        self.scroll_px.set(0.0);
        self.list_h.set(0.0);
        self.card_h_cache.borrow_mut().clear();
        self.reload_messages();
        self.load_history();
        if let Some(t) = self.tap.take() {
            stop_tap(t);
            for sp in configured_spaces() {
                let _ = fs::write(inbox_dir(&sp).join(format!("{}.jsonl", tap_name())), b"");
            }
            self.start_tap();
        }
        self.status = format!("{space} space");
        self.needs_redraw = true;
    }


    /// The panel off the screen, at once.
    fn gone(&mut self) {
        MENU_OPEN.store(false, Ordering::Relaxed);
        self.unmap();
        self.anim = None;
        self.configured = false;
        self.focused = false;
        self.hide_at = None;
        self.menu_open = false;
        // (what is typed stays: it is the conversation's draft)
        VISIBLE.store(false, Ordering::Relaxed);
        if let Some(t) = self.tap.take() {
            stop_tap(t);
        }
        for sp in configured_spaces() {
            let _ = fs::remove_file(inbox_dir(&sp).join(format!("{}.jsonl", tap_name())));
        }
    }


    /// Whether surface x coordinate `sx` lies over the left (or mirrored right) SEND TO rail.
    fn in_rail(&self, sx: f64) -> bool {
        let lx = sx / self.zoom;
        let w = self.width as f64 / self.zoom;
        if self.theme == Theme::Lcars {
            let sw = self.rail_hit_w.get();
            if sw <= 0.0 {
                return false;
            }
            if mirrored() { lx >= w - sw } else { lx <= sw }
        } else {
            lx <= 330.0
        }
    }

    /// The panel's size on screen at its zoom.
    fn logical(&self) -> (u32, u32) {
        ((W as f64 * self.zoom).round() as u32, (H as f64 * self.zoom).round() as u32)
    }

    fn set_zoom(&mut self, z: f64) {
        let z = (z * 20.0).round() / 20.0;
        self.zoom = z.clamp(0.5, 3.0);
        let (w, h) = self.logical();
        self.resize_overlay(w, h);
        // (a pinned window keeps the size the window manager gave it; what is in it scales)
        save_settings(self.theme, self.zoom, self.pinned);
        self.status = format!("scale {}%", (self.zoom * 100.0).round());
        self.needs_redraw = true;
    }

    /// A click at (x, y) on the panel (surface coordinates).
    fn click(&mut self, x: f64, y: f64) {
        let (dx, dy) = (x / self.zoom, y / self.zoom);
        let found = self.hits.borrow().iter().rev().find(|(hx, hy, hw, hh, _)| dx >= *hx && dx <= hx + hw && dy >= *hy && dy <= hy + hh).cloned();
        if let Some((hx, hy, hw, hh, _)) = &found {
            self.pressed = Some(((*hx, *hy, *hw, *hh), std::time::Instant::now()));
            self.held = true;
        }
        let hit = found.clone().map(|h| h.4);
        // a panel a message popped up takes the keyboard once it is clicked
        if !self.focused {
            self.show(true);
        }
        let menu_was = self.menu_open;
        let was = self.interrupted();
        self.menu_open = false;
        // one sound per click: the refused Pin is the denied cue alone
        if let Some(snd) = hit.as_ref().and_then(click_sound) {
            if !(matches!(hit, Some(Hit::Pin)) && !self.has_overlay()) && !matches!(hit, Some(Hit::SfxVol(_))) {
                play(snd);
            }
        }
        // SEND TO or OPT: a choice made in it closes it (the chat, or what was chosen, in its place)
        if self.pick.is_some() && matches!(hit, Some(Hit::Target(_) | Hit::Qa | Hit::Full | Hit::Pin | Hit::Menu | Hit::Update | Hit::View(_) | Hit::Space(_))) {
            self.pick = None;
            self.menu_t = Some(std::time::Instant::now());
        }
        // a message open in full closes when another of the panel's panes is picked (bug: it stayed over them)
        if matches!(hit, Some(Hit::Target(_) | Hit::Space(_) | Hit::View(_) | Hit::Qa | Hit::Menu | Hit::PageUp | Hit::ToNewest)) {
            self.close_viewer();
            self.form_close();
        }
        // the panel's keyboard and the phone's are never both up
        #[cfg(droid)]
        if matches!(hit, Some(Hit::Keys | Hit::Send | Hit::Target(_) | Hit::Menu | Hit::View(_))) {
            android::keyboard(false);
        }
        match hit {
            Some(h @ (Hit::BusForm | Hit::FormField(_) | Hit::FormPaste(_) | Hit::FormFile | Hit::FormOpen | Hit::FormSave | Hit::FormClose)) => self.form_click(&h),
            Some(Hit::AndroidInput(on)) => {
                self.menu_open = menu_was;
                ANDROID_INPUT.store(on, Ordering::Relaxed);
                save_flag("android_input", on);
                if on {
                    self.osk = false;
                }
                #[cfg(droid)]
                if !on {
                    android::keyboard(false);
                }
            }
            Some(Hit::PasteLine) => self.osk_edit(|app| app.paste()),
            Some(Hit::Target(i)) => self.select(i),
            Some(Hit::Discard) => {
                let (sp, to) = (current_space(), self.chat());
                let gone: Vec<Outgoing> = self.outbox.iter().filter(|o| o.failed.is_some() && o.space == sp && o.target == to).cloned().collect();
                self.outbox.retain(|o| !(o.failed.is_some() && o.space == sp && o.target == to));
                save_outbox(&self.outbox);
                // not lost by a slip: the text comes back to the line (when nothing is typed there)
                if self.input.trim().is_empty() {
                    self.input = gone.iter().map(|o| o.text.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n\n");
                    self.caret = self.input.len();
                    if self.attach.is_none() {
                        self.attach = gone.iter().find_map(|o| o.attach.clone());
                    }
                }
                self.status = format!("discarded {} not sent (its text is back on the line)", gone.len());
                self.needs_redraw = true;
            }
            Some(Hit::MediaToggle) => {
                if let Some(m) = self.viewer.as_mut().and_then(|v| v.media.as_mut()) {
                    voice::stop();
                    m.toggle();
                }
                self.needs_redraw = true;
            }
            Some(Hit::MediaBar) => {
                let (bx, _, bw, _) = self.media_bar.get();
                let lx = self.fill_lx(dx);
                if let Some(m) = self.viewer.as_mut().and_then(|v| v.media.as_mut()) {
                    m.seek((lx - bx) / bw.max(1.0));
                }
                self.needs_redraw = true;
            }
            Some(Hit::OpenUrl(u)) => {
                play(Snd::Button);
                self.status = format!("opening {u}");
                open_url(&u);
            }
            Some(Hit::OpenCard(title, body, file, idx, origin)) => self.open_viewer_at(title, body, file, idx, origin),
            Some(Hit::ViewNav(delta)) => self.view_nav(delta),
            Some(Hit::NodeFilter(node)) => {
                let node_lc = node.to_lowercase();
                self.keep_selection(|a| {
                    if a.node_filter.as_deref() == Some(node_lc.as_str()) {
                        a.node_filter = None;
                        a.status = "showing all nodes".into();
                    } else {
                        a.node_filter = Some(node_lc.clone());
                        a.status = format!("filtered to {node_lc}");
                    }
                    a.rail_scroll = 0.0;
                });
            }
            Some(Hit::HideOffline(on)) => {
                HIDE_OFFLINE.store(on, Ordering::Relaxed);
                save_offline_filter(on, OFFLINE_DAYS.load(Ordering::Relaxed));
                self.keep_selection(|a| a.rail_scroll = 0.0);
                self.menu_open = true;
                self.status = if on {
                    format!("hiding offline agents older than {}d", OFFLINE_DAYS.load(Ordering::Relaxed))
                } else {
                    "showing all offline agents".into()
                };
            }
            Some(Hit::KeepDays(d)) => {
                if d != keep_days() {
                    KEEP_DAYS.store(d.clamp(1, 30), Ordering::Relaxed);
                    save_settings(self.theme, self.zoom, self.pinned);
                    // the inbox declared again for the new length (made anew: what waits in it is kept)
                    spawn(rekeep_panel);
                }
                self.menu_open = true;
                self.status = format!("the bus keeps this panel's inbox {d} day{} while it is closed or offline", if d == 1 { "" } else { "s" });
            }
            Some(Hit::OfflineDays(d)) => {
                OFFLINE_DAYS.store(d, Ordering::Relaxed);
                HIDE_OFFLINE.store(true, Ordering::Relaxed);
                save_offline_filter(true, d);
                self.keep_selection(|a| a.rail_scroll = 0.0);
                self.menu_open = true;
                self.status = format!("hiding offline agents older than {d}d");
            }
            // SEND puts the on-screen keyboard away too (the message is gone; KEYS brings it back)
            Some(Hit::Send) => {
                self.send();
                self.osk = false;
                self.osk_shift = false;
            }
            Some(Hit::ViewFont(d)) => {
                if let Some(v) = &mut self.viewer {
                    v.size = (v.size + d).clamp(9.0, 40.0);
                }
            }
            Some(Hit::ViewCopy) => self.copy_view(),
            Some(Hit::ViewExternal) => {
                if let Some(p) = self.viewer.as_ref().and_then(|v| v.path.clone()) {
                    open_external(&p);
                }
            }
            Some(Hit::ViewShare) => {
                #[cfg(droid)]
                if let Some(v) = self.viewer.as_ref() {
                    if let Some(p) = &v.path {
                        android::share(p);
                    } else if let Some(t) = &v.text {
                        // a message: its text (the selection, if there is one), from whom as the subject
                        let t = self.view_selection().unwrap_or_else(|| t.clone());
                        android::share_text(&v.title, &t);
                    }
                }
            }
            Some(Hit::ViewCopyFile) => self.copy_view_file(),
            Some(Hit::ViewSpeak) => {
                if voice::speaking() {
                    voice::stop();
                    self.speaking_view = false;
                } else if let Some(t) = self.viewer.as_ref().and_then(|v| v.text.clone()) {
                    self.status = "speaking (the first words take a moment)".into();
                    voice::say(&t);
                    self.speaking_view = true;
                }
            }
            Some(Hit::Narrate(on)) => {
                voice::set_narrate(on);
                save_flag("narrate", on);
                if !on {
                    voice::stop();
                }
                self.menu_open = true;
                self.status = if on { "messages read aloud as they arrive".into() } else { "messages not read aloud".into() };
            }
            Some(Hit::ViewSave) => self.save_view_file(),
            Some(Hit::ViewZoom(d)) => {
                if d == 0 {
                    // a model as it was first shown: turned back, centred
                    if let Some(v) = self.viewer.as_mut().filter(|v| v.model.is_some()) {
                        v.orbit = (mesh::Cam::default().yaw, mesh::Cam::default().pitch);
                        v.pan = (0.0, 0.0);
                    }
                }
                let z = self.viewer.as_ref().map(|v| v.zoom).unwrap_or(1.0);
                let to = match d {
                    0 => 1.0,
                    d if d > 0 => z * 1.5,
                    _ => z / 1.5,
                };
                self.view_zoom_to(to, None);
            }
            Some(Hit::ViewPage(d)) => {
                if d != 0 {
                    self.pdf_step(d);
                }
            }
            Some(Hit::ViewImage) => {}
            Some(Hit::ViewClose) => self.close_viewer(),
            Some(h @ (Hit::Prog(_) | Hit::ProgPtr(..))) => {
                if let Some((hx, hy, hw, hh, _)) = found {
                    self.prog_press(&h, (hx, hy, hw, hh), (dx, dy));
                }
            }
            Some(Hit::ProgRun) => self.prog_run(),
            Some(Hit::ProgTrust) => {
                if let Some(p) = self.viewer.as_ref().and_then(|v| v.prog.as_ref()) {
                    prog::trust(&p.hash);
                }
                self.prog_run();
            }
            Some(Hit::ProgSource) => self.prog_source(),
            Some(Hit::ProgModify) => {
                let on = !self.prog_modifying();
                self.prog_modify(on);
            }
            Some(Hit::ProgModifySend) => self.prog_modify_send(),
            Some(Hit::ProgUpdate) => self.prog_update(),
            Some(Hit::ProgFolder(c)) => self.prog_folder(c),
            Some(Hit::ViewForward) => self.forward_view(),
            Some(Hit::ForwardTo(target)) => self.forward_send(target),
            Some(Hit::ForwardClose) => {
                self.forward = None;
                self.needs_redraw = true;
            }
            Some(Hit::Name) => {
                let to = self.chat();
                self.start_naming(to);
            }
            Some(Hit::NamePanel) => {
                self.menu_open = false;
                let me = self.me.clone();
                self.start_naming(me);
            }
            Some(Hit::NameSet) => self.finish_naming(),
            Some(Hit::NameCancel) => self.cancel_naming(),
            Some(Hit::NameField) => {
                #[cfg(droid)]
                android::keyboard(true);
            }

            Some(Hit::Qa) => {
                // the picture is of what was on screen when QA was pressed: the menu too, when it was open
                self.menu_open = menu_was;
                self.open_qa();
            }
            Some(Hit::QaScreen) => self.qa_screenshot(),
            Some(Hit::QaRemove(i)) => {
                if let Some(q) = &mut self.qa {
                    if i < q.files.len() {
                        q.files.remove(i);
                    }
                }
            }
            Some(Hit::QaSubmit) => self.qa_submit(),
            Some(Hit::QaCancel) => self.qa = None,
            Some(Hit::QaBug(id)) => self.qa_read(id),
            Some(Hit::QaMark(i)) => {
                if let Some(q) = &mut self.qa {
                    if q.files.get(i).is_some_and(|f| is_image(f)) {
                        q.marking = Some((i, vec![], None));
                    }
                }
            }
            Some(Hit::MarkUndo) => {
                if let Some((_, boxes, _)) = self.qa.as_mut().and_then(|q| q.marking.as_mut()) {
                    boxes.pop();
                }
            }
            Some(Hit::MarkCancel) => {
                if let Some(q) = &mut self.qa {
                    q.marking = None;
                }
            }
            Some(Hit::MarkDone) => self.mark_done(),
            Some(Hit::QaTarget(t)) => {
                if let Some(q) = &mut self.qa {
                    if q.target != t {
                        q.target = t.clone();
                        q.bugs = None;
                        self.qa_fetch(t);
                    }
                }
            }
            Some(Hit::Full) => self.toggle_full(),
            // the line item: back to the conversation
            Some(Hit::ViewShown) => self.close_viewer(),
            Some(Hit::Mirror(on)) => {
                MIRROR.store(on, Ordering::Relaxed);
                save_mirror(on);
                self.menu_open = true;
                self.status = if on { "the navigation on the right".into() } else { "the navigation on the left".into() };
            }
            Some(Hit::Sounds(on)) => {
                SOUNDS_ON.store(on, Ordering::Relaxed);
                save_sounds(on);
                self.menu_open = true;
                self.status = if on { "sounds on".into() } else { "sounds off".into() };
                if on {
                    play(Snd::Button);
                }
            }
            Some(Hit::VoiceSpeed(p)) => {
                VOICE_SPEED.store(p.clamp(50, 150), Ordering::Relaxed);
                save_settings(self.theme, self.zoom, self.pinned);
                self.menu_open = true;
                self.status = format!("the voice reads at {p}% of the LCARS pace (from the next words)");
                play(Snd::Button);
            }
            Some(Hit::VoiceVol(p)) => {
                VOICE_VOL.store(p.min(100), Ordering::Relaxed);
                save_settings(self.theme, self.zoom, self.pinned);
                self.menu_open = true;
                self.status = format!("voice volume {p}% (from the next words)");
                play(Snd::Button);
            }
            Some(Hit::SfxVol(p)) => {
                SFX_VOL.store(p, Ordering::Relaxed);
                save_sfx_vol(p);
                self.menu_open = true;
                self.status = format!("sound effects volume {p}%");
                play(Snd::Button);
            }
            Some(Hit::PageUp) => {
                let page = (self.height as f64 / self.zoom * 0.6).max(120.0);
                self.scroll_px_by(page, true);
            }
            Some(Hit::FontOpen) => {
                self.font_open = !self.font_open;
                self.menu_open = true;
            }
            Some(Hit::FontAll) => {
                self.font_all = !self.font_all;
                self.menu_open = true;
            }
            Some(Hit::SetFont(f)) => {
                self.menu_open = true;
                set_body(&f);
                save_font(&f);
                // the messages are measured again in the new face
                self.card_h_cache.borrow_mut().clear();
                self.status = if f.is_empty() { format!("reading font: the default ({BODY_FONT})") } else { format!("reading font: {f}") };
            }
            Some(Hit::Keys) => {
                self.osk = !self.osk;
                self.osk_shift = false;
            }
            Some(Hit::SwipeAlt(i)) => self.swipe_alt(i),
            Some(Hit::Key(k)) => {
                self.swipe_alts.clear();
                self.swipe_word = None;
                let t = self.osk_char(&k);
                self.osk_edit(|a| a.insert(&t));
                self.osk_shift = false;
            }
            Some(Hit::KeyCaps) => self.osk_caps = !self.osk_caps,
            Some(h @ (Hit::KeyLeft | Hit::KeyRight)) => self.key_action(&h),
            Some(Hit::QaText) => {
                let (dx, dy) = (x / self.zoom, y / self.zoom);
                let c = nearest_caret(&self.qa_rows.borrow(), self.fill_lx(dx), dy);
                if let (Some(q), Some(c)) = (&mut self.qa, c) {
                    q.caret = c;
                }
            }
            Some(Hit::Talk) => {}
            Some(Hit::KeyShift) => self.osk_shift = !self.osk_shift,
            Some(Hit::KeyBack) => self.key_action(&Hit::KeyBack),
            // Enter is only Enter: a new line (sending is the SEND button beside the line)
            Some(Hit::KeyEnter) => self.osk_edit(|a| a.insert("\n")),
            Some(Hit::Pin) if !self.has_overlay() => {
                play(Snd::Denied);
                self.status = "this desktop has no overlays: the panel is a window here".into();
            }
            Some(Hit::Pin) => {
                self.gone();
                self.pinned = !self.pinned;
                save_settings(self.theme, self.zoom, self.pinned);
                self.show(true);
                self.status = if self.pinned { "pinned as a window".into() } else { "an overlay again".into() };
            }
            Some(Hit::Unattach) => self.attach = None,
            Some(Hit::Attach) => self.start_attach(),
            Some(Hit::Search) => self.toggle_search(),
            Some(Hit::AnswerAll) => {
                let on = !ANSWER_ALL.load(Ordering::Relaxed);
                ANSWER_ALL.store(on, Ordering::Relaxed);
                save_flag("answer_all", on);
                self.status = if on { "ALL PANELS: answers are asked for on all your panels".into() } else { "answers come to this panel".into() };
                play(Snd::Button);
            }
            Some(Hit::SaveHere) => self.save_here(),
            Some(Hit::Pick(k)) => {
                self.pick = if self.pick == Some(k) { None } else { Some(k) };
                self.menu_open = false;
                self.browse = None;
                self.menu_scroll = 0.0;
                self.menu_t = Some(std::time::Instant::now());
            }
            Some(Hit::SearchBox) => {
                self.search_focus = true;
                self.kb_focus = true;
            }
            Some(Hit::BrowseClose) => self.close_browse(),
            Some(Hit::BrowseTo(dir)) => self.browse_to(dir),
            Some(Hit::BrowseUp) => {
                if let Some(up) = self.browse.as_ref().and_then(|b| b.dir.parent().map(|p| p.to_path_buf())) {
                    self.browse_to(up);
                }
            }
            Some(Hit::BrowsePick(i)) => {
                let Some(b) = &self.browse else { return };
                let Some(e) = b.entries.get(i) else { return };
                let path = b.dir.join(&e.name);
                if e.dir {
                    self.browse_to(path);
                } else if let Some((_, name, caret)) = &mut self.saving {
                    // saving: a file there lends its name (saved beside it, not over it)
                    *name = e.name.clone();
                    *caret = name.len();
                } else {
                    *BROWSE_LAST.lock().unwrap() = Some(b.dir.clone());
                    self.close_browse();
                    self.attach_file(path);
                }
            }
            #[cfg(windows)]
            Some(Hit::Update) => win::update(self),
            #[cfg(droid)]
            Some(Hit::Update) => android::restart(self),
            #[cfg(web)]
            Some(Hit::Update) => web::restart(self),
            #[cfg(linux_desk)]
            Some(Hit::Update) => {
                // the service is restarted by systemd (into the new binary); on its own, the widget runs itself anew
                if self.daemon {
                    // the new process opens the panel again at once (as it was: a window if pinned)
                    let _ = fs::write(reopen_file(), b"1");
                    let _ = Command::new("systemctl").args(["--user", "restart", "agents-widget.service"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
                } else if let Ok(exe) = std::env::current_exe() {
                    let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)").to_string());
                    let _ = Command::new(exe).spawn();
                    self.exit = true;
                }
            }
            Some(Hit::ToNewest) => self.to_newest(),
            Some(Hit::Input) => {
                self.search_focus = false;
                let (dx, dy) = (x / self.zoom, y / self.zoom);
                self.caret_at(self.fill_lx(dx), dy);
            }
            // blank space: the LCARS menu, which has the Fill to itself, stays (the dark one is a popup, and goes)
            None => self.menu_open = menu_was && self.theme == Theme::Lcars,
            Some(Hit::Menu) => {
                self.menu_open = !menu_was;
                if self.menu_open {
                    self.viewer = None;
                    self.qa = None;
                    self.measure();
                }
            }
            Some(Hit::Storage) => {
                self.menu_open = menu_was;
                self.measure();
            }
            Some(Hit::SetTheme(_) | Hit::SetZoom(_)) if self.theme == Theme::Lcars || matches!(hit, Some(Hit::SetTheme(Theme::Lcars))) => {
                self.menu_open = menu_was;
                if let Some(Hit::SetTheme(t)) = hit {
                    self.theme = t;
                    save_settings(self.theme, self.zoom, self.pinned);
                } else if let Some(Hit::SetZoom(z)) = hit {
                    self.set_zoom(z);
                }
            }
            Some(Hit::Space(space)) => self.set_space(space),
            Some(Hit::View(live)) => self.set_view(live),
            Some(Hit::SetTheme(t)) => {
                self.theme = t;
                save_settings(self.theme, self.zoom, self.pinned);
            }
            Some(Hit::SetZoom(z)) => self.set_zoom(z),
            Some(Hit::Close) => self.hide(),
        }
        if self.interrupted() != was {
            self.menu_t = Some(std::time::Instant::now());
        }
        self.needs_redraw = true;
    }

    /// Something has the messages' place (the menu, the viewer, the QA pane).
    /// The panel's own conversations, or ALL MESSAGES (the bus's traffic, what was sent before included)
    fn set_view(&mut self, live: bool) {
        if live != self.live {
            let (fx, fw) = self.view_btn_pos.get()[self.live as usize];
            if fw > 0.0 {
                self.view_slide = Some((fx, fw, self.live, std::time::Instant::now()));
            }
        }
        self.live = live;
        self.scroll = 0;
        self.rail_scroll = 0.0;
        self.node_filter = None;
        self.scroll_to.set(0.0);
        self.scroll_px.set(0.0);
        self.list_h.set(0.0);
        self.load_history();
        self.needs_redraw = true;
    }

    /// The bus's kept messages (agents.history), read for ALL MESSAGES without taking them
    fn load_history(&self) {
        if !self.live {
            return;
        }
        static READING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
        let set = READING.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
        let (space, tx) = (current_space(), self.tx.clone());
        if !set.lock().unwrap().insert(space.clone()) {
            return;
        }
        spawn(move || {
            match history(&space) {
                Some(h) => {
                    store::add_bus(&space, &h);
                    let _ = tx.send(Msg::History(space.clone(), h));
                }
                // no bus: what was kept of it
                None => {
                    if let Some(h) = store::messages(&space, store::BUS, TRAFFIC_MAX).filter(|h| !h.is_empty()) {
                        let _ = tx.send(Msg::History(space.clone(), h));
                    }
                }
            }
            set.lock().unwrap().remove(&space);
        });
    }

    fn interrupted(&self) -> bool {
        self.menu_open || self.qa.is_some() || self.form.is_some() || self.naming.is_some() || self.browse.is_some() || self.pick.is_some()
    }

    /// QA: open the pane for the conversation's target, with a picture of the panel as it is now.
    fn open_qa(&mut self) {
        // to the agent being talked to; from "everyone", the first agent (a report goes to one agent)
        let chat = self.chat();
        let target = if chat != EVERYONE && !self.offline(&chat) { chat } else { self.targets().into_iter().find(|t| t != EVERYONE && !self.offline(t)).unwrap_or(chat) };
        let mut files = vec![];
        if let Some(p) = self.panel_picture() {
            files.push(p);
        }
        self.viewer = None;
        self.menu_open = false;
        self.qa = Some(Qa { target: target.clone(), text: String::new(), files, bugs: None, busy: false, marking: None, caret: 0 });
        self.qa_fetch(target);
    }

    /// QA: read the reports filed to a target (for the list under the report).
    fn qa_fetch(&self, target: String) {
        let tx = self.tx.clone();
        let space = current_space();
        spawn(move || {
            let v = list_bugs(&space, &target);
            let _ = tx.send(Msg::Bugs(target, v));
        });
    }

    /// The panel drawn off screen as it is now, saved as a PNG (for a bug report).
    fn panel_picture(&self) -> Option<PathBuf> {
        let k = self.scale.max(1);
        let (w, h) = (self.width as i32 * k, self.height as i32 * k);
        let surf = ImageSurface::create(Format::ARgb32, w, h).ok()?;
        {
            let cr = Cr::new(&surf).ok()?;
            let z = k as f64 * self.zoom;
            cr.scale(z, z);
            self.paint(&cr, self.width as f64 / self.zoom, self.height as f64 / self.zoom);
        }
        let dir = home().join(".cache/agent-inbox/outbox");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join(format!("panel-{}.png", now_secs()));
        let mut f = fs::File::create(&path).ok()?;
        surf.write_to_png(&mut f).ok()?;
        Some(path)
    }

    /// QA: a screenshot of the screen (niri), without the panel when it is an overlay, shrunk to a JPEG.
    fn qa_screenshot(&mut self) {
        let Some(q) = &mut self.qa else { return };
        q.busy = true;
        let overlay = !self.is_window();
        if overlay {
            // the overlay steps aside for the picture, and comes back with the pane as it was
            self.gone();
        }
        let tx = self.tx.clone();
        spawn(move || {
            if overlay {
                std::thread::sleep(Duration::from_millis(350));
            }
            let dir = home().join(".cache/agent-inbox/outbox");
            let _ = fs::create_dir_all(&dir);
            let png = dir.join(format!("screen-{}.png", now_secs()));
            let _ = fs::remove_file(&png);
            let ok = Command::new("niri").args(["msg", "action", "screenshot-screen", "--show-pointer", "false", "--path"]).arg(&png).status().is_ok_and(|s| s.success());
            let mut out = None;
            if ok {
                // niri writes it a moment later
                for _ in 0..60 {
                    if fs::metadata(&png).is_ok_and(|m| m.len() > 0) {
                        std::thread::sleep(Duration::from_millis(150));
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                if let Ok(img) = image::open(&png) {
                    let small = img.thumbnail(1920, 1920).to_rgb8();
                    let jpg = png.with_extension("jpg");
                    if let Ok(f) = fs::File::create(&jpg) {
                        let mut w = std::io::BufWriter::new(f);
                        if image::codecs::jpeg::JpegEncoder::new_with_quality(&mut w, 85).encode_image(&small).is_ok() {
                            out = Some(jpg);
                        }
                    }
                }
                let _ = fs::remove_file(&png);
            }
            let _ = tx.send(Msg::QaShot(out));
        });
    }

    /// QA: file the report (bugs.sh file), its text and files.
    fn qa_submit(&mut self) {
        let Some(q) = &mut self.qa else { return };
        if q.text.trim().is_empty() || q.busy {
            self.status = "describe the bug first".into();
            return;
        }
        q.busy = true;
        let (target, text, files) = (q.target.clone(), q.text.clone(), q.files.clone());
        let from = if self.me.is_empty() { format!("user.{}", host_label()) } else { self.me.clone() };
        let tx = self.tx.clone();
        let space = current_space();
        spawn(move || {
            let _ = tx.send(Msg::Filed(file_bug(&space, &target, &text, &files, &from)));
        });
    }

    /// The point (design coordinates) as a pixel of the picture being marked, if it is on it.
    fn mark_point(&self, dx: f64, dy: f64) -> Option<(f64, f64)> {
        let (ox, oy, k, iw, ih) = self.mark_xf.get();
        if k <= 0.0 {
            return None;
        }
        let (px, py) = ((dx - ox) / k, (dy - oy) / k);
        (px >= -2.0 && py >= -2.0 && px <= iw + 2.0 && py <= ih + 2.0).then(|| (px.clamp(0.0, iw), py.clamp(0.0, ih)))
    }

    /// QA: draw the boxes into the picture (red, with a light fill), save the marked copy, and attach it instead.
    fn mark_done(&mut self) {
        let Some(q) = &mut self.qa else { return };
        let Some((i, boxes, _)) = q.marking.take() else { return };
        if boxes.is_empty() {
            return;
        }
        let Some(src) = q.files.get(i).cloned() else { return };
        let Some(img) = self.image_max(&src, 4096) else { return };
        let (w, h) = (img.width(), img.height());
        let Ok(mut out) = ImageSurface::create(Format::ARgb32, w, h) else { return };
        if let Ok(cr) = Cr::new(&out) {
            let _ = cr.set_source_surface(&img, 0.0, 0.0);
            let _ = cr.paint();
            let lw = (w.max(h) as f64 / 400.0).max(3.0);
            for b in &boxes {
                let (x0, y0, x1, y1) = (b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3]));
                cr.rectangle(x0, y0, x1 - x0, y1 - y0);
                cr.set_source_rgba(1.0, 0.15, 0.1, 0.12);
                let _ = cr.fill_preserve();
                cr.set_source_rgb(1.0, 0.15, 0.1);
                cr.set_line_width(lw);
                let _ = cr.stroke();
            }
        }
        out.flush();
        // as a JPEG (a screenshot as PNG is several MB)
        let stride = out.stride() as usize;
        let mut rgb = Vec::with_capacity((w * h * 3) as usize);
        if let Ok(data) = out.data() {
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let o = y * stride + x * 4;
                    rgb.extend_from_slice(&[data[o + 2], data[o + 1], data[o]]);
                }
            }
        }
        let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "picture".into());
        let dir = home().join(".cache/agent-inbox/outbox");
        let path = dir.join(format!("{}-marked-{}.jpg", stem.trim_end_matches("-marked"), now_secs()));
        let saved = image::RgbImage::from_raw(w as u32, h as u32, rgb).is_some_and(|im| {
            fs::File::create(&path).ok().is_some_and(|f| {
                let mut wr = std::io::BufWriter::new(f);
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut wr, 88).encode_image(&im).is_ok()
            })
        });
        if let Some(q) = &mut self.qa {
            if saved {
                q.files[i] = path;
                self.status = format!("{} region(s) marked", boxes.len());
            } else {
                self.status = "the marked picture could not be saved".into();
            }
        }
    }

    /// QA: read a filed report in the viewer.
    fn qa_read(&mut self, id: String) {
        let tx = self.tx.clone();
        let space = current_space();
        spawn(move || {
            let text = show_bug(&space, &id);
            let pic = text.lines().filter_map(|l| l.strip_prefix("file: ")).map(PathBuf::from).find(|p| is_image(p));
            let _ = tx.send(Msg::BugText(id, text, pic));
        });
    }

    /// Type at the caret.
    fn insert(&mut self, t: &str) {
        self.delete_input_selection();
        let c = self.caret.min(self.input.len());
        let c = if self.input.is_char_boundary(c) { c } else { self.input.len() };
        self.input.insert_str(c, t);
        self.caret = c + t.len();
    }

    fn prev_boundary(&self, i: usize) -> usize {
        self.input[..i.min(self.input.len())].char_indices().last().map(|(k, _)| k).unwrap_or(0)
    }

    fn next_boundary(&self, i: usize) -> usize {
        let i = i.min(self.input.len());
        self.input[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(i)
    }

    /// The start of the word before the caret (skipping spaces first).
    fn word_left(&self) -> usize {
        let b = &self.input[..self.caret.min(self.input.len())];
        let t = b.trim_end_matches(|c: char| c.is_whitespace());
        t.rfind(|c: char| c.is_whitespace()).map(|k| k + t[k..].chars().next().map(|c| c.len_utf8()).unwrap_or(1)).unwrap_or(0)
    }

    /// The end of the word after the caret.
    fn word_right(&self) -> usize {
        let c = self.caret.min(self.input.len());
        let a = &self.input[c..];
        let skip = a.len() - a.trim_start_matches(|ch: char| ch.is_whitespace()).len();
        let rest = &a[skip..];
        c + skip + rest.find(|ch: char| ch.is_whitespace()).unwrap_or(rest.len())
    }

    /// The row the caret is on (in the rows as last drawn).
    fn caret_row(&self) -> Option<usize> {
        let rows = self.input_rows.borrow();
        let c = self.caret;
        rows.iter().position(|(_, _, b)| b.first().is_some_and(|f| f.0 <= c) && b.last().is_some_and(|l| c <= l.0)).or(if rows.is_empty() { None } else { Some(rows.len() - 1) })
    }

    /// Home / End: the start or end of the caret's row.
    fn row_edge(&self, end: bool) -> usize {
        let rows = self.input_rows.borrow();
        match self.caret_row().and_then(|r| rows.get(r)) {
            Some((_, _, b)) => if end { b.last().map(|v| v.0) } else { b.first().map(|v| v.0) }.unwrap_or(self.caret),
            None => if end { self.input.len() } else { 0 },
        }
    }

    /// Up / Down: the nearest place one row away (at the same x).
    fn row_move(&self, d: i64) -> usize {
        let rows = self.input_rows.borrow();
        let Some(r) = self.caret_row() else { return self.caret };
        let x = rows[r].2.iter().min_by(|a, b| (a.0 as i64 - self.caret as i64).abs().cmp(&(b.0 as i64 - self.caret as i64).abs())).map(|v| v.1).unwrap_or(0.0);
        let t = r as i64 + d;
        if t < 0 {
            return 0;
        }
        match rows.get(t as usize) {
            Some((_, _, b)) => b.iter().min_by(|a, c| (a.1 - x).abs().total_cmp(&(c.1 - x).abs())).map(|v| v.0).unwrap_or(self.caret),
            None => self.input.len(),
        }
    }

    /// A click in the box: the caret to the nearest character boundary.
    fn caret_at(&mut self, dx: f64, dy: f64) {
        let c = nearest_caret(&self.input_rows.borrow(), dx, dy);
        if let Some(c) = c {
            self.caret = c;
            self.input_sel = None;
        }
    }

    /// Show conversation i: the draft typed in the one left is kept, the one for i comes back.
    fn select(&mut self, i: usize) {
        if i == self.selected {
            return;
        }
        // the rail's buttons move to their new places from where they are
        *self.rail_from.borrow_mut() = self.rail_pos.borrow().clone();
        self.rail_t.set(Some(std::time::Instant::now()));
        let old = self.chat();
        let typed = std::mem::take(&mut self.input);
        if !typed.is_empty() {
            self.drafts.insert(old, typed);
        } else {
            self.drafts.remove(&old);
        }
        self.selected = i;
        self.input = self.drafts.remove(&self.chat()).unwrap_or_default();
        self.caret = self.input.len();
        self.scroll = 0;
        self.rail_scroll = 0.0;
        self.node_filter = None;
        self.scroll_to.set(0.0);
        self.scroll_px.set(0.0);
        self.list_h.set(0.0);
        self.needs_redraw = true;
    }

    /// Open a message (or its file) in the viewer.
    fn open_viewer(&mut self, title: String, body: String, file: Option<PathBuf>) {
        self.open_viewer_at(title, body, file, None, None);
    }

    fn open_viewer_at(&mut self, title: String, body: String, file: Option<PathBuf>, msg_idx: Option<usize>, origin: Option<(f64, f64, f64, f64)>) {
        let prev_size = self.viewer.as_ref().map(|v| v.size).unwrap_or(15.0);
        let is_nav = self.viewer.is_some();
        let image = file.clone().filter(|f| is_image(f));
        // a program: not read as text; it waits to be run
        let prog = file.as_ref().filter(|f| prog::is_program(f)).and_then(|f| {
            let from = msg_idx.and_then(|i| self.cards().get(i).map(|c| c.from.clone())).unwrap_or_default();
            prog::ProgView::new(f, &from)
        });
        let is_prog = prog.is_some();
        // a PDF: its pages drawn in Rust (hayro), shown as pictures are
        let pdf = file.as_ref().filter(|f| image.is_none() && !is_prog && pdf::is_pdf(f)).and_then(|f| pdf::pages(f).map(|n| (f.clone(), n, 0)));
        // a 3D model: read into triangles, drawn turned as it is looked at
        let model = file.as_ref().filter(|f| image.is_none() && !is_prog && pdf.is_none() && mesh::is_model(f)).and_then(|f| mesh::load(f)).map(std::rc::Rc::new);
        // sound or video: played here (its header read now, the sound decoded behind)
        let media = file.as_ref().filter(|f| image.is_none() && !is_prog && pdf.is_none() && model.is_none() && media::is_media(f)).and_then(|f| media::Player::new(f));
        let mut other = false;
        let text = if image.is_some() || is_prog || pdf.is_some() || model.is_some() || media.is_some() {
            None
        } else if let Some(f) = &file {
            match fs::metadata(f).ok().filter(|m| m.len() < 2_000_000).and_then(|_| fs::read(f).ok()).and_then(|b| String::from_utf8(b).ok()) {
                Some(t) => Some(t),
                // what the panel cannot show: shown as a file, to open, save or share
                None if f.is_file() => {
                    other = true;
                    None
                }
                None => Some(body),
            }
        } else {
            Some(body)
        };
        let name = file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().to_string());
        let title = match name {
            Some(n) => format!("{title}  ·  {}", n.splitn(3, '-').last().unwrap_or(&n)),
            None => title,
        };
        self.menu_open = false;
        let opened = if is_nav {
            std::time::Instant::now() - Duration::from_secs(2)
        } else {
            std::time::Instant::now()
        };
        let card_color = msg_idx.and_then(|idx| {
            let cards = self.cards();
            cards.get(idx).map(|c| {
                let base = self.color_of(&c.from);
                let k = ((cards.len() - 1 - idx) as f64 * 0.07).min(0.55);
                let grey = (0.36, 0.36, 0.38);
                (base.0 + (grey.0 - base.0) * k, base.1 + (grey.1 - base.1) * k, base.2 + (grey.2 - base.2) * k)
            })
        });
        self.viewer = Some(Viewer { title, text, image, path: file, size: prev_size, scroll: 0.0, sel: None, dragging: false, msg_idx, origin: if is_nav { None } else { origin }, card_color, opened, closing: None, prog, zoom: 1.0, pan: (0.0, 0.0), pdf, other, panning: None, model, orbit: (mesh::Cam::default().yaw, mesh::Cam::default().pitch), turning: None, media });
        if self.viewer.as_ref().is_some_and(|v| v.pdf.is_some()) {
            self.pdf_show(0);
        }
        self.prog_open();
        self.needs_redraw = true;
    }

    /// Step to the previous (-1) or next (+1) message while in the viewer.
    fn view_nav(&mut self, delta: i32) {
        let Some(idx) = self.viewer.as_ref().and_then(|v| v.msg_idx) else { return };
        let cards = self.cards();
        let next = idx as isize + delta as isize;
        if next < 0 || next as usize >= cards.len() {
            return;
        }
        let n = next as usize;
        let c = &cards[n];
        self.open_viewer_at(c.title.clone(), c.body.clone(), c.file.clone(), Some(n), None);
    }

    /// FORWARD: the open message into the line to type in, as a forward (its file attached), and the viewer closed -
    /// pick who gets it in SEND TO, add a word if you like, and SEND
    /// Open the sliding-in-from-right horizontal agent picker (viewer FORWARD or Android ACTION_SEND).
    pub(crate) fn open_forward_bar(&mut self, label: String, text: String, file: Option<PathBuf>, online_only: bool) {
        self.menu_open = false;
        self.qa = None;
        self.form = None;
        if online_only {
            self.viewer = None;
            self.input = text.clone();
            self.caret = self.input.len();
            self.input_sel = None;
            self.kb_focus = true;
        }
        self.forward = Some(ForwardBar { label, text, file, online_only, opened: std::time::Instant::now(), scroll: 0.0 });
        self.needs_redraw = true;
    }

    /// FORWARD: slide in a horizontal scrollable list of agents from the right to forward the open message to.
    fn forward_view(&mut self) {
        let Some(v) = &self.viewer else { return };
        let from = v.title.split("  ·  ").next().unwrap_or(&v.title).to_string();
        let body = if v.image.is_some() || v.path.is_some() { String::new() } else { v.text.clone().unwrap_or_default() };
        let text = if body.is_empty() { String::new() } else { format!("Forwarded from {from}:\n\n{body}") };
        let path = v.path.clone();
        self.open_forward_bar("FORWARD TO".into(), text, path, false);
    }

    /// Send the pending forward/shared payload immediately to `target`.
    fn forward_send(&mut self, target: String) {
        let Some(fwd) = self.forward.take() else { return };
        self.viewer = None;
        let space = current_space();
        let from = if self.me.is_empty() { format!("user.{}", host_label()) } else { self.me.clone() };
        let tx = self.tx.clone();
        let text = if fwd.online_only {
            let typed = std::mem::take(&mut self.input);
            self.caret = 0;
            self.input_sel = None;
            typed.trim().to_string()
        } else {
            fwd.text
        };
        let attach = fwd.file;
        self.status = format!("sending to {}…", short_name(&target));
        play(Snd::Button);
        spawn(move || {
            let mut out = Ok(std::process::Output { status: std::process::ExitStatus::default(), stdout: vec![], stderr: vec![] });
            if let Some(f) = &attach {
                out = publish(&space, &target, f.as_os_str(), &from);
            }
            if !text.is_empty() && out.as_ref().is_ok_and(|o| o.status.success()) {
                out = publish(&space, &target, std::ffi::OsStr::new(&text), &from);
            }
            if out.as_ref().is_ok_and(|o| o.status.success()) && !from.is_empty() {
                let log = inbox_dir(&space).join(format!("{from}.jsonl"));
                let ts = now_secs() as i64;
                let mut lines = String::new();
                if let Some(f) = &attach {
                    let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    lines += &format!("{}\n", serde_json::json!({"ts": ts, "from": from, "kind": format!("file:{name}"), "to": target, "file": f, "body": format!("(file {name})")}));
                }
                if !text.is_empty() {
                    lines += &format!("{}\n", serde_json::json!({"ts": ts, "from": from, "kind": "text", "to": target, "body": text}));
                }
                use std::io::Write;
                if let Ok(mut fh) = fs::OpenOptions::new().create(true).append(true).open(&log) {
                    let _ = fh.write_all(lines.as_bytes());
                }
            }
            let msg = match out {
                Ok(o) => {
                    let said = String::from_utf8_lossy(if o.status.success() { &o.stdout } else { &o.stderr }).trim().replace('\n', "; ");
                    if o.status.success() { said } else { format!("not sent: {said}") }
                }
                Err(e) => format!("not sent: {e}"),
            };
            let _ = tx.send(Msg::Sent(msg));
            wake();
        });
        self.needs_redraw = true;
    }

    /// Paint the sliding-in-from-right horizontal scrollable agent picker (or full LCARS Share Pane with photo preview + caption input for Android ACTION_SEND).
    fn paint_forward_bar(&self, cr: &Cr, fx: f64, fy: f64, fw: f64, fh: f64) {
        let Some(fwd) = &self.forward else { return };
        let face = LCARS_FONT;
        let p = (fwd.opened.elapsed().as_secs_f64() / 0.24).min(1.0);
        let e = ease_out(p);

        if fwd.online_only {
            // Full LCARS Share Pane (photo/file preview + optional caption textbox + horizontal online-agent strip)
            let osk_h = self.osk_h();
            let (cx, cy, cw, ch) = self.paint_section_north(
                cr,
                (fx, fy, fw, fh - osk_h),
                AMBER,
                &fwd.label.to_uppercase(),
                &[
                    ("KEYS".to_string(), Hit::Keys, if self.osk { AMBER } else { LILAC }),
                    ("CANCEL".to_string(), Hit::ForwardClose, RED),
                ],
                "ADD A MESSAGE (OPTIONAL), THEN TAP AN ONLINE AGENT TO SEND",
            );
            let mut y = cy + 6.0;
            if let Some(ref fpath) = fwd.file {
                if is_image(fpath) {
                    if let Some(img) = self.image(fpath) {
                        let max_h = (ch * 0.34).clamp(64.0, 180.0);
                        let (iw, ih) = (img.width() as f64, img.height() as f64);
                        let k = ((cw - 16.0) / iw).min(max_h / ih).min(1.0);
                        let (dw, dh) = (iw * k, ih * k);
                        let _ = cr.save();
                        cr.translate(cx + (cw - dw) / 2.0, y);
                        cr.scale(k, k);
                        let _ = cr.set_source_surface(&img, 0.0, 0.0);
                        let _ = cr.paint();
                        let _ = cr.restore();
                        y += dh + 10.0;
                    }
                } else {
                    font(cr, body(), 14.0, false);
                    set(cr, LILAC);
                    let fname = fpath.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    cr.move_to(cx + 4.0, y + 18.0);
                    let _ = show_m(cr, &ellipsize(cr, &format!("Attached: {fname}"), cw - 8.0));
                    y += 28.0;
                }
            }
            let box_h = 68.0;
            rounded_corners(cr, cx, y, cw, box_h, [14.0, 0.0, 0.0, 14.0]);
            set(cr, SURFACE2);
            let _ = cr.fill_preserve();
            set(cr, AMBER);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
            self.hit(cx, y, cw, box_h, Hit::Input);
            let ipad = 12.0;
            if self.input.is_empty() {
                font(cr, face, 15.0, false);
                set(cr, DIM);
                cr.move_to(cx + ipad, y + 26.0);
                let _ = show_m(cr, "MESSAGE WITH PHOTO (OPTIONAL)");
                *self.input_rows.borrow_mut() = vec![(y, y + box_h, vec![(0, cx + ipad)])];
            } else {
                font(cr, body(), 15.0, false);
                let rows = edit_rows(cr, &self.input, cw - 2.0 * ipad);
                let c = self.caret.min(self.input.len());
                let sel = self.input_selection();
                let mut ly = y + 24.0;
                let mut geo = Vec::new();
                for (a, b) in rows.iter().take(3) {
                    let row = &self.input[*a..*b];
                    if let Some((slo, shi)) = sel {
                        let rlo = slo.max(*a);
                        let rhi = shi.min(*b);
                        if rhi > rlo {
                            let sx0 = cx + ipad + text_w(cr, &row[..rlo - a]);
                            let sx1 = cx + ipad + text_w(cr, &row[..rhi - a]);
                            cr.set_source_rgba(AMBER.0, AMBER.1, AMBER.2, 0.34);
                            cr.rectangle(sx0, ly - 15.0, (sx1 - sx0).max(4.0), 19.0);
                            let _ = cr.fill();
                        }
                    }
                    set(cr, TEXT);
                    cr.move_to(cx + ipad, ly);
                    let _ = show_m(cr, row);
                    let mut bounds = vec![(*a, cx + ipad)];
                    for (k, ch) in row.char_indices() {
                        let end = k + ch.len_utf8();
                        bounds.push((a + end, cx + ipad + text_w(cr, &row[..end])));
                    }
                    if *a <= c && c <= *b {
                        let cxp = cx + ipad + text_w(cr, &row[..c - a]);
                        set(cr, AMBER);
                        cr.rectangle(cxp, ly - 15.0, 2.0, 19.0);
                        let _ = cr.fill();
                    }
                    geo.push((ly - 17.0, ly + 4.0, bounds));
                    ly += 20.0;
                }
                *self.input_rows.borrow_mut() = geo;
            }
            y += box_h + 12.0;

            font(cr, face, 14.0, false);
            set(cr, AMBER);
            cr.move_to(cx + 4.0, y + 14.0);
            let _ = show_m(cr, "SEND TO ONLINE AGENT:");
            let strip_y = y + 22.0;
            let strip_h = 56.0;
            self.fwd_rect.set((cx, strip_y, cw, strip_h));
            let list: Vec<String> = self.snap.agents.iter().map(|a| a.name.clone()).filter(|n| n != &self.me && (n.starts_with("agent.") || is_panel(n))).collect();
            let card_w = 148.0;
            let total_w = if list.is_empty() { 0.0 } else { list.len() as f64 * (card_w + GUT) - GUT };
            let max_scroll = (total_w - cw).max(0.0);
            self.fwd_max.set(max_scroll);
            let fscroll = fwd.scroll.clamp(0.0, max_scroll);
            let _ = cr.save();
            cr.rectangle(cx, strip_y, cw, strip_h);
            let _ = cr.clip();
            if list.is_empty() {
                font(cr, body(), 13.0, false);
                set(cr, DIM);
                cr.move_to(cx + 6.0, strip_y + 30.0);
                let _ = show_m(cr, "No online agents in this space");
            } else {
                for (i, t) in list.iter().enumerate() {
                    let card_x = cx + i as f64 * (card_w + GUT) - fscroll;
                    if card_x + card_w < cx || card_x > cx + cw {
                        continue;
                    }
                    let color = TARGET_COLORS[i % TARGET_COLORS.len()];
                    rounded(cr, card_x, strip_y, card_w, strip_h - 6.0, 10.0);
                    set(cr, color);
                    let _ = cr.fill();
                    let hx = card_x.max(cx);
                    let hr = (card_x + card_w).min(cx + cw);
                    if hr > hx {
                        self.hit(hx, strip_y, hr - hx, strip_h - 6.0, Hit::ForwardTo(t.clone()));
                    }
                    let (l1, l2) = if is_panel(t) {
                        (t.trim_start_matches("panel.").to_uppercase(), "PANEL".to_string())
                    } else {
                        let parts: Vec<&str> = t.split('.').collect();
                        (parts.get(3..).map(|r| r.join(".")).unwrap_or_default().to_uppercase(), format!("{} · {}", parts.get(1).unwrap_or(&""), parts.get(2).unwrap_or(&"")).to_uppercase())
                    };
                    set(cr, BLACK);
                    font(cr, face, 16.0, false);
                    let l1 = ellipsize(cr, &l1, card_w - 16.0);
                    cr.move_to(card_x + 8.0, strip_y + 20.0);
                    let _ = show_m(cr, &l1);
                    font(cr, face, 11.0, false);
                    let l2 = ellipsize(cr, &l2, card_w - 16.0);
                    cr.move_to(card_x + 8.0, strip_y + 36.0);
                    let _ = show_m(cr, &l2);
                }
                if max_scroll > 0.0 && cw > 24.0 {
                    let thumb_w = (cw * (cw / total_w)).clamp(24.0, cw);
                    let thumb_x = cx + (cw - thumb_w) * (fscroll / max_scroll);
                    set(cr, AMBER);
                    cr.rectangle(thumb_x, strip_y + strip_h - 3.0, thumb_w, 3.0);
                    let _ = cr.fill();
                }
            }
            let _ = cr.restore();
            if self.osk {
                self.paint_osk(cr, cx, fy + fh - osk_h, cw);
            }
            return;
        }

        let bar_h = 92.0;
        let pad = 12.0;
        let bw_full = (fw - 2.0 * pad).max(160.0);
        let bx_target = fx + pad;
        let bx = bx_target + (fw - pad) * (1.0 - e);
        let by = fy + fh - bar_h - if self.viewer.is_some() { 42.0 } else { 12.0 };
        self.fwd_rect.set((bx_target, by, bw_full, bar_h));

        let _ = cr.save();
        cr.rectangle(fx, by - 4.0, fw, bar_h + 8.0);
        let _ = cr.clip();

        rounded_corners(cr, bx, by, bw_full, bar_h, [14.0, 0.0, 0.0, 14.0]);
        set(cr, SURFACE2);
        let _ = cr.fill();
        set(cr, AMBER);
        cr.rectangle(bx + 14.0, by, bw_full - 14.0, 3.0);
        cr.rectangle(bx + 14.0, by + bar_h - 3.0, bw_full - 14.0, 3.0);
        let _ = cr.fill();

        font(cr, face, 14.0, false);
        let cancel_w = text_w(cr, "CANCEL") + 28.0;
        let cancel_x = bx + bw_full - cancel_w - 8.0;
        rounded(cr, cancel_x, by + 6.0, cancel_w, 22.0, 11.0);
        set(cr, RED);
        let _ = cr.fill();
        self.hit(cancel_x, by + 6.0, cancel_w, 22.0, Hit::ForwardClose);
        set(cr, BLACK);
        cr.move_to(cancel_x + 14.0, by + 22.0);
        let _ = show_m(cr, "CANCEL");

        set(cr, AMBER);
        cr.move_to(bx + 14.0, by + 22.0);
        let hdr = ellipsize(cr, &fwd.label.to_uppercase(), (cancel_x - bx - 24.0).max(0.0));
        let _ = show_m(cr, &hdr);

        let list: Vec<String> = if fwd.online_only {
            self.snap.agents.iter().map(|a| a.name.clone()).filter(|n| n != &self.me && (n.starts_with("agent.") || is_panel(n))).collect()
        } else {
            self.targets()
        };

        let strip_x = bx + 10.0;
        let strip_y = by + 32.0;
        let strip_w = (bw_full - 20.0).max(0.0);
        let strip_h = 52.0;
        let card_w = 148.0;
        let total_w = if list.is_empty() { 0.0 } else { list.len() as f64 * (card_w + GUT) - GUT };
        let max_scroll = (total_w - strip_w).max(0.0);
        self.fwd_max.set(max_scroll);
        let fscroll = fwd.scroll.clamp(0.0, max_scroll);

        let _ = cr.save();
        cr.rectangle(strip_x, strip_y, strip_w, strip_h);
        let _ = cr.clip();
        if list.is_empty() {
            font(cr, body(), 13.0, false);
            set(cr, DIM);
            cr.move_to(strip_x + 6.0, strip_y + 30.0);
            let _ = show_m(cr, "No online agents in this space");
        } else {
            for (i, t) in list.iter().enumerate() {
                let cx = strip_x + i as f64 * (card_w + GUT) - fscroll;
                if cx + card_w < strip_x || cx > strip_x + strip_w {
                    continue;
                }
                let color = if self.offline(t) { IDLE_C } else { TARGET_COLORS[i % TARGET_COLORS.len()] };
                rounded(cr, cx, strip_y, card_w, strip_h - 6.0, 10.0);
                set(cr, color);
                let _ = cr.fill();
                let hx = cx.max(strip_x);
                let hr = (cx + card_w).min(strip_x + strip_w);
                if hr > hx {
                    self.hit(hx, strip_y, hr - hx, strip_h - 6.0, Hit::ForwardTo(t.clone()));
                }
                let (l1, l2) = if t == EVERYONE {
                    ("EVERYONE".to_string(), "ALL INBOXES".to_string())
                } else if is_panel(t) {
                    (t.trim_start_matches("panel.").to_uppercase(), "PANEL".to_string())
                } else {
                    let parts: Vec<&str> = t.split('.').collect();
                    (parts.get(3..).map(|r| r.join(".")).unwrap_or_default().to_uppercase(), format!("{} · {}", parts.get(1).unwrap_or(&""), parts.get(2).unwrap_or(&"")).to_uppercase())
                };
                set(cr, BLACK);
                font(cr, face, 16.0, false);
                let l1 = ellipsize(cr, &l1, card_w - 16.0);
                cr.move_to(cx + 8.0, strip_y + 20.0);
                let _ = show_m(cr, &l1);
                font(cr, face, 11.0, false);
                let l2 = ellipsize(cr, &l2, card_w - 16.0);
                cr.move_to(cx + 8.0, strip_y + 36.0);
                let _ = show_m(cr, &l2);
            }
            if max_scroll > 0.0 && strip_w > 24.0 {
                let thumb_w = (strip_w * (strip_w / total_w)).clamp(24.0, strip_w);
                let thumb_x = strip_x + (strip_w - thumb_w) * (fscroll / max_scroll);
                set(cr, AMBER);
                cr.rectangle(thumb_x, strip_y + strip_h - 3.0, thumb_w, 3.0);
                let _ = cr.fill();
            }
        }
        let _ = cr.restore();
        let _ = cr.restore();
    }

    fn close_viewer(&mut self) {
        self.forward = None;
        // what it was reading aloud stops with it
        if self.speaking_view {
            voice::stop();
            self.speaking_view = false;
        }
        // a program stops when it is closed
        if let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
            p.run = None;
        }
        if self.theme == Theme::Lcars {
            if let Some(v) = &mut self.viewer {
                if v.closing.is_none() {
                    let t = v.opened.elapsed().as_secs_f64().min(VIEWER_ANIM_S);
                    let start_ep = ease_out((t / 0.50).clamp(0.0, 1.0));
                    let start_arm_p = ease_out(((t - 0.14) / 0.46).clamp(0.0, 1.0));
                    let dur = (t * 1.25).clamp(0.24, 0.78);
                    v.closing = Some((std::time::Instant::now(), dur, start_ep, start_arm_p));
                    self.needs_redraw = true;
                }
            }
        } else if self.viewer.take().is_some() {
            self.needs_redraw = true;
        }
    }

    /// Copy to the clipboard: the selected lines, or the whole text.
    /// The viewer's picture itself onto the clipboard (Android: a content URI any app can paste; Linux: wl-copy with
    /// its type); elsewhere its path.
    fn copy_view_file(&mut self) {
        let Some(p) = self.viewer.as_ref().and_then(|v| v.path.clone()) else { return };
        #[cfg(droid)]
        {
            android::copy_file(&p);
            self.status = "picture copied".into();
        }
        #[cfg(linux_desk)]
        {
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("png").to_ascii_lowercase();
            let mime = format!("image/{}", if ext == "jpg" { "jpeg" } else { &ext });
            let ok = fs::File::open(&p)
                .ok()
                .and_then(|f| Command::new("wl-copy").args(["--type", &mime]).stdin(f).stdout(Stdio::null()).stderr(Stdio::null()).status().ok())
                .is_some_and(|s| s.success());
            self.status = if ok { "picture copied".into() } else { "not copied (wl-copy)".into() };
        }
        #[cfg(all(api_bus, not(droid)))]
        {
            self.status = if sys::copy_text(&p.display().to_string()) { "path copied".into() } else { "nothing copied (the clipboard is busy)".into() };
        }
        self.needs_redraw = true;
    }

    /// the lines selected in the viewer, if any
    fn view_selection(&self) -> Option<String> {
        let (a, b) = self.viewer.as_ref()?.sel?;
        let (a, b) = (a.min(b), a.max(b));
        Some(self.view_lines.borrow().iter().skip(a).take(b - a + 1).map(|l| l.2.clone()).collect::<Vec<_>>().join("\n"))
    }

    fn copy_view(&mut self) {
        let Some(v) = &self.viewer else { return };
        let text = self.view_selection().unwrap_or_else(|| v.text.clone().unwrap_or_else(|| v.path.as_ref().map(|p| p.display().to_string()).unwrap_or_default()));
        #[cfg(api_bus)]
        {
            self.status = if sys::copy_text(&text) { "copied".into() } else { "nothing copied (the clipboard is busy)".into() };
            self.needs_redraw = true;
        }
        #[cfg(linux_desk)]
        {
            if let Ok(mut c) = Command::new("wl-copy").stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
                use std::io::Write;
                if let Some(mut i) = c.stdin.take() {
                    let _ = i.write_all(text.as_bytes());
                }
                let _ = c.wait();
                self.status = format!("copied {} characters", text.chars().count());
            }
        }
    }

    /// The viewer line under a point (design coordinates).
    fn view_line_at(&self, y: f64) -> Option<usize> {
        let lines = self.view_lines.borrow();
        if lines.is_empty() {
            return None;
        }
        Some(lines.iter().position(|l| y < l.1).unwrap_or(lines.len() - 1))
    }

    fn in_view_body(&self, x: f64, y: f64) -> bool {
        let (bx, by, bw, bh) = self.view_body.get();
        self.viewer.as_ref().is_some_and(|v| v.text.is_some()) && x >= bx && x <= bx + bw && y >= by && y <= by + bh
    }

    fn view_scroll(&mut self, dy: f64) {
        let max = self.view_max.get();
        if let Some(v) = &mut self.viewer {
            v.scroll = (v.scroll + dy).clamp(0.0, max.max(0.0));
            self.needs_redraw = true;
        }
    }

    /// Scroll the messages: up (older) by positive steps, down (newer) by negative.
    /// Back to the newest message (eased).
    fn to_newest(&mut self) {
        self.scroll = 0;
        self.rail_scroll = 0.0;
        self.node_filter = None;
        self.scroll_to.set(0.0);
        self.needs_redraw = true;
    }

    /// LCARS: scroll the list by px (up, to older, positive); `glide` eases there, else it follows at once (touchpad).
    fn scroll_px_by(&mut self, d: f64, glide: bool) {
        let max = self.scroll_max.get();
        let to = (self.scroll_to.get() + d).clamp(0.0, max);
        self.scroll_to.set(to);
        if !glide {
            self.scroll_px.set(to);
        }
        self.needs_redraw = true;
    }

    /// The height a card takes (laid out once, then remembered).
    fn card_height(&self, cr: &Cr, c: &Card, mw: f64, st: &md::Style) -> f64 {
        use std::hash::{Hash, Hasher};
        let mut hs = std::collections::hash_map::DefaultHasher::new();
        (&c.title, &c.body, &c.file, &c.image, c.mine, (mw * 10.0) as i64, (st.size * 10.0) as i64).hash(&mut hs);
        let key = hs.finish();
        if let Some(h) = self.card_h_cache.borrow().get(&key) {
            return *h;
        }
        let cw = if c.mine { mw - 90.0 } else { mw };
        let mut lines = if c.body.is_empty() { vec![] } else { md::layout(cr, &c.body, cw - 32.0, st) };
        let cut = lines.len() > 10;
        lines.truncate(10);
        let text_h = md::height(&lines) + if cut { 20.0 } else { 0.0 };
        let img_h = c.image.as_ref().map(|p| self.image_h(p, cw - 30.0, 220.0)).unwrap_or(0.0);
        let other_file = c.file.is_some() && c.image.is_none();
        let h = 24.0 + 8.0 + text_h + if img_h > 0.0 { img_h + 10.0 } else { 0.0 } + if other_file { 22.0 } else { 0.0 } + 6.0;
        self.card_h_cache.borrow_mut().insert(key, h);
        h
    }

    fn scroll_by(&mut self, steps: i64) {
        if self.theme == Theme::Lcars {
            return self.scroll_px_by(steps as f64 * 120.0, true);
        }
        let n = self.cards().len();
        let s = self.scroll as i64 + steps;
        let max = if steps > 0 && self.hidden_older.get() == 0 { self.scroll as i64 } else { n.saturating_sub(1) as i64 };
        self.scroll = s.clamp(0, max.max(0)) as usize;
        self.needs_redraw = true;
    }

    /// A clickable part, as drawn.
    fn hit(&self, x: f64, y: f64, w: f64, h: f64, what: Hit) {
        if self.no_hits.get() {
            return;
        }
        // cut to the scrolled area being painted (nothing of it outside: no target)
        let (x, y, w, h) = match self.hit_clip.get() {
            Some((cx, cy, cw, ch)) => {
                let (x0, y0, x1, y1) = (x.max(cx), y.max(cy), (x + w).min(cx + cw), (y + h).min(cy + ch));
                if x1 <= x0 || y1 <= y0 {
                    return;
                }
                (x0, y0, x1 - x0, y1 - y0)
            }
            None => (x, y, w, h),
        };
        // where it is on screen (the painting may be mirrored, or shifted under a mirror): clicks are on the screen
        let (a, b) = XMAP.with(|m| m.get());
        let sx = if a < 0.0 { b - (x + w) } else { x + b };
        self.hits.borrow_mut().push((sx, y, w, h, what));
    }

    /// The battery as the system says it ("BATTERY 87% · CHARGING"), read at most every 30 s; None without one
    fn battery(&self) -> Option<String> {
        let (at, last) = self.battery_cache.borrow().clone();
        if at.is_some_and(|t: std::time::Instant| t.elapsed() < Duration::from_secs(30)) {
            return last;
        }
        let read = || -> Option<String> {
            let dir = fs::read_dir("/sys/class/power_supply").ok()?.flatten().map(|e| e.path()).find(|p| fs::read_to_string(p.join("type")).is_ok_and(|t| t.trim() == "Battery"))?;
            let cap = fs::read_to_string(dir.join("capacity")).ok()?.trim().to_string();
            let status = fs::read_to_string(dir.join("status")).unwrap_or_default().trim().to_uppercase();
            Some(if status.is_empty() || status == "UNKNOWN" { format!("BATTERY {cap}%") } else { format!("BATTERY {cap}%  ·  {status}") })
        };
        let v = read();
        *self.battery_cache.borrow_mut() = (Some(std::time::Instant::now()), v.clone());
        v
    }

    /// A click's x in the Fill's own layout (it is shifted when the navigation is on the right)
    fn fill_lx(&self, dx: f64) -> f64 {
        if mirrored() && self.theme == Theme::Lcars {
            dx + self.fill_x.get()
        } else {
            dx
        }
    }

    /// The rail's drag edge on screen, in panel units (the gap beside the rail: west of it when mirrored)
    fn rail_edge(&self) -> f64 {
        let w = self.width as f64 / self.zoom;
        if mirrored() && self.theme == Theme::Lcars { w - self.rail_w - 4.0 } else { self.rail_w + 4.0 }
    }

    /// The rail's width for a drag to screen x `dx`
    fn rail_to(&self, dx: f64) -> f64 {
        let w = self.width as f64 / self.zoom;
        let r = if mirrored() && self.theme == Theme::Lcars { w - dx } else { dx };
        r.clamp(120.0, (w * 0.45).max(130.0))
    }

    fn paint(&self, cr: &Cr, w: f64, h: f64) {
        self.hits.borrow_mut().clear();
        self.hit_clip.set(None);
        match self.theme {
            Theme::Lcars => self.paint_lcars(cr, w, h),
            Theme::Dark => self.paint_dark(cr, w, h),
        }
        if self.menu_open && self.theme == Theme::Dark {
            self.paint_menu(cr, w);
        }
        if self.qa.is_some() && self.viewer.is_none() && self.theme == Theme::Dark {
            let (vx, vy, vw, vh) = (330.0, 56.0, w - 340.0, h - 56.0 - 96.0);
            rounded(cr, vx, vy, vw, vh, 10.0);
            cr.set_source_rgba(0.06, 0.07, 0.09, 0.99);
            let _ = cr.fill();
            self.paint_qa(cr, vx, vy, vw, vh, 1.0);
        }
        if self.viewer.is_some() && self.theme == Theme::Dark {
            // over the messages' column
            let (vx, vy, vw, vh) = (330.0, 56.0, w - 340.0, h - 56.0 - 96.0);
            rounded(cr, vx, vy, vw, vh, 10.0);
            cr.set_source_rgba(0.06, 0.07, 0.09, 0.99);
            let _ = cr.fill();
            self.paint_viewer(cr, vx, vy, vw, vh, 1.0);
        }
        // (LCARS draws it in its own pane, paint_lcars: here only the dark theme's, else it is there twice)
        if self.forward.is_some() && self.theme == Theme::Dark {
            self.paint_forward_bar(cr, 0.0, 0.0, w, h);
        }
    }

    // ---- LCARS ----------------------------------------------------------------------------------------------------

    /// LCARS: one Hull, N + W + S around the Fill and opening east (a C), with the
    /// matching concave corners where the Fill meets it and semicircular caps on its free arms. The targets are edge
    /// actions on the west rail (square, a gutter apart, flashing white only while pressed); the selected one lends
    /// its colour to the Hull. The two views are square Hull buttons in the north arm, whose remaining run takes the
    /// active view's colour and ends in a cap. Opening: the geometry first, then the content brightens; closing in
    /// reverse.
    /// The panel's still parts: the field, the Fill (its glow) and the Hull with its caps (paint_lcars lays them down
    /// from a cache)
    #[allow(clippy::too_many_arguments)]
    fn paint_hull(&self, cr: &Cr, w: f64, h: f64, arm_end: f64, geo: (f64, f64, f64, f64, f64, f64), chrome: (f64, f64, f64)) {
        let (sw, nh, sh, ro, ri, cap_w) = geo;
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        let _ = cr.paint();
        cr.set_operator(cairo::Operator::Over);

        // the field behind everything: the dark between segments, and behind the caps
        let _ = cr.save();
        cr.rectangle(0.0, 0.0, arm_end, h);
        cr.clip();
        rounded(cr, 0.0, 0.0, w, h, ro);
        set(cr, BLACK);
        let _ = cr.fill();

        // the Fill: the content's field, its two west corners concave against the Hull
        let (fx, fy, fw, fh) = (sw, nh, w - sw, h - nh - sh);
        set(cr, SURFACE);
        cr.rectangle(fx, fy, fw, fh);
        let _ = cr.fill();
        // (no glow over it: the field is black, as LCARS has it - "a shade of black", 2026-12-06)

        // the Hull: one path, N + W + S, the outer corners convex (ro), the inner concave (ri)
        let n_end = arm_end - cap_w - GUT;
        let s_end = arm_end - cap_w - GUT;
        if sw <= 0.0 {
            // narrow (no rail): the north and south arms apart, each with a cap at its west end too
            for (y, bh) in [(0.0, nh), (h - sh, sh)] {
                // (each filled alone: the cap's path starts a new one)
                pill_left(cr, 0.0, y, cap_w, bh);
                cr.rectangle(cap_w + GUT, y, (n_end - cap_w - GUT).max(0.0), bh);
                set(cr, chrome);
                let _ = cr.fill();
            }
        } else {
            hull_c(cr, w.min(n_end), h, sw, nh, sh, ro, ri, s_end);
        }
        set(cr, chrome);
        let _ = cr.fill();
        // the caps: the free tips of the arms, semicircles facing the opening (east)
        pill_right(cr, arm_end - cap_w, 0.0, cap_w, nh);
        set(cr, chrome);
        let _ = cr.fill();
        pill_right(cr, arm_end - cap_w, h - sh, cap_w, sh);
        set(cr, chrome);
        let _ = cr.fill();
        let _ = cr.restore();

    }

    fn paint_lcars(&self, cr: &Cr, w: f64, h: f64) {
        prof("start");
        let face = LCARS_FONT;
        let chrome = self.chrome_now();
        // (ALL MESSAGES sends to nobody in particular: the rail shuts to the Hull's C, and opens again with the inbox)
        let narrow = w < NARROW;
        // (a folded phone is narrower still)
        let rail = if w < 440.0 { self.rail_w.min(96.0) } else if narrow { self.rail_w.min(112.0) } else { self.rail_w };
        let rail_open = rail.min(w * 0.5).max(96.0);
        // a phone held upright: the viewer takes the whole pane (a program, a PDF want the width), the rail shut
        let viewer_wide = w < 600.0 && self.viewer.is_some();
        // narrow: no rail at all - whom to talk to is SEND TO's pane, the north arm's actions OPT's
        let compact = w < NARROW;
        self.compact.set(compact);
        let (sw, nh, sh, ro, ri) = (if compact { 0.0 } else if self.live || self.naming.is_some() || viewer_wide { RAIL_SHUT } else { rail_open }, 46.0, 34.0, 52.0, 30.0);
        self.fill_x.set(sw);
        if compact {
            self.rail_hit_w.set(0.0);
        }
        // where the arms' controls start: east of the rail's elbow, or of a narrow pane's west caps
        let west = if compact { 34.0 + GUT } else { rail_open + ri + 4.0 };
        // the navigation on the right: the geometry mirrored (the text in it upright); the Fill unmirrored below
        let mirror = mirrored();
        let _ = cr.save();
        if mirror {
            cr.translate(w, 0.0);
            cr.scale(-1.0, 1.0);
            xmap(-1.0, w);
        } else {
            xmap(1.0, 0.0);
        }
        let cap_w = 34.0;

        // the motion: g, how far the geometry has come (0..1); b, the content's brightness (never zero opacity)
        let (g, b) = match self.anim {
            Some((true, t)) => {
                let d = t.elapsed().as_secs_f64();
                let g = ease_out((d / 0.40).min(1.0));
                let r = ((d - 0.12) / (OPEN_S - 0.12)).clamp(0.0, 1.0);
                let b = if r < 0.55 { 0.58 + (1.12 - 0.58) * ease_out(r / 0.55) } else { 1.12 - 0.12 * ease_out((r - 0.55) / 0.45) };
                (g, b)
            }
            Some((false, t)) => {
                let d = (t.elapsed().as_secs_f64() / CLOSE_S).min(1.0);
                // the content leaves before the geometry
                (1.0 - ease_in(((d - 0.35) / 0.65).clamp(0.0, 1.0)), 1.0 - 0.42 * (d / 0.35).min(1.0))
            }
            None => (1.0, 1.0),
        };
        let arm_end = sw + ri + (w - sw - ri) * g; // where the north and south arms (with their caps) end now

        let (fx, fy, fw, fh) = (sw, nh, w - sw, h - nh - sh);
        let n_end = arm_end - cap_w - GUT;
        let s_end = arm_end - cap_w - GUT;
        // the field, the Fill and its glow, the Hull: the same every frame until the size, the rail, the colour or the
        // opening move - painted once into a picture and laid down after (on a slow machine they were 158 of a frame's
        // 186 ms: a full-screen radial gradient and three full-screen fills)
        // (the scale: mirrored, the matrix's xx is negative)
        let dz = cr.matrix().xx().abs();
        let key = [w, h, arm_end, sw, chrome.0, chrome.1, chrome.2, dz, if mirror { 1.0 } else { 0.0 }, if is_work() { 1.0 } else { 0.0 }].map(|v| (v * 1000.0).round() as i64);
        let fresh = self.hull_cache.borrow().as_ref().is_none_or(|(k, _)| *k != key);
        if fresh {
            let (pw, ph) = ((w * dz).ceil() as i32, (h * dz).ceil() as i32);
            if let Ok(surf) = ImageSurface::create(Format::ARgb32, pw.max(1), ph.max(1)) {
                if let Ok(c) = Cr::new(&surf) {
                    c.scale(dz, dz);
                    if mirror {
                        c.translate(w, 0.0);
                        c.scale(-1.0, 1.0);
                    }
                    self.paint_hull(&c, w, h, arm_end, (sw, nh, sh, ro, ri, cap_w), chrome);
                }
                surf.flush();
                *self.hull_cache.borrow_mut() = Some((key, surf));
            }
        }
        if let Some((_, surf)) = self.hull_cache.borrow().as_ref() {
            let _ = cr.save();
            cr.identity_matrix();
            cr.set_operator(cairo::Operator::Source);
            let _ = cr.set_source_surface(surf, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();
            cr.set_operator(cairo::Operator::Over);
        }

        prof("hull");
        // ---- the north arm: the title (structure), the view selectors, the actions ----
        font(cr, face, 34.0, false);
        set(cr, BLACK);
        let title = "AGENT BUS";
        // Anchor north-arm controls to `rail_open` so toggling ALL MESSAGES never shifts the buttons under the pointer
        let tx = west;
        let mut x = tx;
        if !narrow {
            cr.move_to(tx, nh - 7.0);
            let _ = show_m(cr, title);
            x += text_w(cr, title) + 18.0;
        }
        // the views: square Hull buttons, each coloured by the surface it activates; the run after them takes the
        // active one's colour
        // both views stay east of the title, in their places (LIVE moved west of it when on: "make right", 2026-12-06);
        // the run after them takes the active one's colour
        // the panel's own inbox is named on its button (it was TO ME, the address sat at the end of the arm), and the
        // traffic is ALL MESSAGES (was LIVE; the user, 2026-12-07)
        // (a phone held upright has room for neither the device's name nor wide buttons)
        let tight = w < 520.0;
        let mine = if tight { "TO ME".to_string() } else { self.mine_label() };
        let mut views: Vec<(&str, bool, (f64, f64, f64))> = vec![(mine.as_str(), false, LILAC), ("ALL MESSAGES", true, GREEN)];
        if tight && !compact {
            x = sw + 16.0;
        }
        if compact {
            // SEND TO: whom to talk to, in a pane of its own (the rail's place)
            font(cr, face, 17.0, false);
            let l = "SEND TO";
            let bw = text_w(cr, l) + if tight { 26.0 } else { 40.0 };
            self.segment(cr, x, 0.0, bw, nh, if self.pick == Some(0) { AMBER } else { BLUE }, l, 17.0, Hit::Pick(0));
            set(cr, BLACK);
            cr.rectangle(x + bw, 0.0, GUT, nh);
            let _ = cr.fill();
            x += bw + GUT;
        }
        let (action_pad, view_pad) = if tight { (18.0, 10.0) } else { (40.0, 28.0) };
        // the actions, at the east end of the north arm, before its cap
        let mut actions: Vec<(&str, Hit)> = vec![("QA", Hit::Qa), (if self.full { "EXIT FULL" } else { "FULL" }, Hit::Full)];
        // (a phone is full screen as it is)
        if cfg!(droid) {
            actions.retain(|(_, h)| !matches!(h, Hit::Full));
        }
        if self.has_overlay() {
            actions.push((if self.pinned { "UNPIN" } else { "PIN" }, Hit::Pin));
        }
        actions.push(("MENU", Hit::Menu));
        if self.update_ready {
            actions.insert(0, ("UPDATE", Hit::Update));
        }
        // narrow: the actions under OPT, their own pane
        if compact {
            actions = vec![("OPT", Hit::Pick(1))];
        }
        font(cr, face, 17.0, false);
        let mut ax = n_end;
        let mut placed = vec![];
        for (label, hit) in actions.iter().rev() {
            let bw = text_w(cr, label) + action_pad;
            ax -= bw;
            placed.push((ax, bw, *label, hit.clone()));
            ax -= GUT;
        }
        // the views share what the actions leave: the largest size that fits them (the spaces are on the south arm)
        let room = ax - x - GUT * 2.0;
        // a long name must not push ALL MESSAGES off the bar
        font(cr, face, 11.0, false);
        if views.iter().map(|(l, _, _)| text_w(cr, l) + view_pad + GUT).sum::<f64>() > room {
            views[0].0 = "TO ME";
        }
        let (size, pad) = [(17.0, 26.0), (15.0, 18.0), (13.0, 8.0), (12.0, 4.0), (11.0, 0.0), (10.0, 0.0)]
            .into_iter()
            .find(|&(sz, pd)| {
                font(cr, face, sz, false);
                views.iter().map(|(l, _, _)| text_w(cr, l) + pd + view_pad + GUT).sum::<f64>() + if tight { 20.0 } else { 0.0 } <= room
            })
            .unwrap_or((11.0, 0.0));
        font(cr, face, size, false);
        let view_slide_p = self.view_slide.map(|(_, _, _, t0)| (t0.elapsed().as_secs_f64() / TOGGLE_SLIDE_S).min(1.0));
        let view_sliding = view_slide_p.is_some_and(|p| p < 1.0);
        // Keep the old button's colour until the sliding double lines arrive at the new button
        let color_live = if view_sliding { self.view_slide.map(|(_, _, prev, _)| prev).unwrap_or(self.live) } else { self.live };
        let mut vpos = [(0.0, 0.0); 2];
        for (label, live, color) in &views {
            let bw = text_w(cr, label) + pad + view_pad + if tight { 16.0 } else { 0.0 };
            if x + bw > ax {
                break;
            }
            vpos[*live as usize] = (x, bw);
            let c = if color_live != *live { IDLE_C } else if *live { *color } else { chrome };
            self.segment(cr, x, 0.0, bw, nh, c, "", size, Hit::View(*live));
            font(cr, LCARS_FONT, size, false);
            set(cr, BLACK);
            let inset = if self.live == *live { 8.0 } else { 0.0 };
            cr.move_to(x + bw - inset - LABEL_PAD - text_w(cr, label), nh - LABEL_PAD);
            let _ = show_m(cr, label);
            x += bw;
        }
        self.view_btn_pos.set(vpos);
        // Draw the sliding double black lines on top of the view toggle bar
        let (to_x, to_w) = vpos[self.live as usize];
        if to_w > 0.0 {
            let (bx, bw) = match (self.view_slide, view_slide_p) {
                (Some((fx0, fw0, _, _)), Some(p)) if p < 1.0 => {
                    let e = ease_out(p);
                    (fx0 + (to_x - fx0) * e, fw0 + (to_w - fw0) * e)
                }
                _ => (to_x, to_w),
            };
            draw_toggle_bars(cr, bx, 0.0, bw, nh);
        }
        // the run between the views and the actions (a gutter after the views): the active view's colour
        x += GUT;
        if ax > x {
            cr.rectangle(x, 0.0, ax - x, nh);
            set(cr, chrome);
        let _ = cr.fill(); // (the Hull's colour: it changes with the selection, as the rest of the Hull does)
            // in full screen the battery (nothing else shows it then); the panel's address is on its view button
            font(cr, face, 14.0, false);
            set(cr, BLACK);
            let mut lines = vec![];
            if let Some(b) = self.battery().filter(|_| self.full) {
                lines.push(b);
            }
            let me = lines.into_iter().find(|l| text_w(cr, l) + 24.0 < ax - x).unwrap_or_default();
            if !me.is_empty() {
                cr.move_to(ax - 12.0 - text_w(cr, &me), nh - 9.0);
                let _ = show_m(cr, &me);
            }
            set(cr, BLACK);
            cr.rectangle(ax, 0.0, GUT, nh);
            let _ = cr.fill();
        }
        for (px, bw, label, hit) in placed {
            // UPDATE blinks (white / orange, twice a second) until pressed
            let blink = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) / 500) % 2 == 0;
            let color = match hit {
                Hit::Update => if blink { TEXT } else { ORANGE },
                // (an update waiting: OPT blinks as UPDATE would)
                Hit::Pick(_) if self.pick == Some(1) => AMBER,
                Hit::Pick(_) if self.update_ready && blink => TEXT,
                Hit::Pick(_) => BLUE,
                Hit::Menu if self.menu_open => AMBER,
                Hit::Menu => BLUE,
                Hit::Qa => ORANGE,
                _ => ROSE,
            };
            self.segment(cr, px, 0.0, bw, nh, color, label, 17.0, hit);
            set(cr, BLACK);
            cr.rectangle(px + bw, 0.0, GUT, nh);
            let _ = cr.fill();
        }

        prof("north");
        // ---- the west rail: the targets, as edge actions ----
        let targets = self.targets();
        // (naming, or a phone's viewer, takes the Fill: the rail's buttons are put away, not greyed)
        if !self.live && self.naming.is_none() && !viewer_wide && !compact {
            // the first button sits right under the rail's label (structure) - the label clear above it
            let rail_top = nh + 26.0;
            let rail_bottom = h - sh - ri - 10.0;
            self.rail_hit_w.set(sw);
            font(cr, face, 14.0, false);
            set(cr, BLACK);
            cr.move_to(sw - 10.0 - text_w(cr, "SEND TO"), nh + 18.0);
            let _ = show_m(cr, "SEND TO");
            let bh = 52.0;
            // The selected target stays pinned right under SEND TO (does not scroll); all other targets sit in a
            // clipped scrollable region strictly above the rounded bottom elbow (`rail_bottom`).
            let sel = self.selected.min(targets.len().saturating_sub(1));
            let (panels, others): (Vec<usize>, Vec<usize>) = (0..targets.len()).filter(|i| *i != sel).partition(|i| is_panel(&targets[*i]));
            let mut rest: Vec<usize> = others;
            rest.extend(panels);
            let p = self.rail_t.get().map(|t| (t.elapsed().as_secs_f64() / 0.35).min(1.0)).unwrap_or(1.0);
            let e = ease_out(p);
            let from = self.rail_from.borrow().clone();
            // the full text open (the viewer): a line item under the selected target, lit - the scrollable list starts below it
            let sub_h = 40.0;
            let viewing = self
                .viewer
                .as_ref()
                .map(|v| v.text.as_deref().and_then(|t| t.lines().map(|l| l.replace(['*', '#', '`', '_'], "").trim().to_string()).find(|l| !l.is_empty())).unwrap_or_else(|| v.title.clone()))
                .filter(|_| !self.live);
            let sub = if viewing.is_some() { sub_h + GUT } else { 0.0 };
            let sel_to = rail_top + 4.0;
            let sel_y = match from.get(&sel) {
                Some(f) if p < 1.0 => f + (sel_to - f) * e,
                _ => sel_to,
            };
            let scroll_top = sel_to + bh + GUT + sub;
            let avail_h = (rail_bottom - scroll_top).max(0.0);
            let total_h = if rest.is_empty() { 0.0 } else { rest.len() as f64 * (bh + GUT) };
            let max_scroll = (total_h - avail_h).max(0.0);
            self.rail_max.set(max_scroll);
            let rscroll = self.rail_scroll.clamp(0.0, max_scroll);

            let mut pos_map = std::collections::HashMap::new();
            pos_map.insert(sel, sel_y);
            let mut placed_rest: Vec<(usize, f64)> = Vec::with_capacity(rest.len());
            for (slot, &i) in rest.iter().enumerate() {
                let to = scroll_top + slot as f64 * (bh + GUT) - rscroll;
                let y = match from.get(&i) {
                    Some(f) if p < 1.0 => f + (to - f) * e,
                    _ => to,
                };
                pos_map.insert(i, y);
                placed_rest.push((i, y));
            }
            *self.rail_pos.borrow_mut() = pos_map;

            let draw_target = |cr: &Cr, i: usize, y: f64, selected: bool, clip: Option<(f64, f64)>| {
                let t = &targets[i];
                let color = if selected { chrome } else if self.offline(t) { IDLE_C } else { TARGET_COLORS[i % TARGET_COLORS.len()] };
                if !selected {
                    set(cr, BLACK);
                    cr.rectangle(0.0, y - GUT, sw, GUT);
                    let _ = cr.fill();
                }
                let (l1, l2) = if t == EVERYONE {
                    ("EVERYONE".to_string(), "ALL INBOXES".to_string())
                } else {
                    rail_lines(t)
                };
                let l2 = if self.offline(t) { format!("OFFLINE · {l2}") } else { l2 };
                cr.rectangle(0.0, y, sw, bh);
                set(cr, color);
                let _ = cr.fill();
                self.flash(cr, 0.0, y, sw, bh);
                // whose message is being read aloud: their button's outline pulses
                if voice::reading().is_some_and(|(f, _)| &f == t) {
                    outline_pulse(cr, 0.0, y, sw, bh);
                }
                match clip {
                    Some((ct, cb)) => {
                        let hy = y.max(ct);
                        let hb = (y + bh).min(cb);
                        if hb > hy {
                            self.hit(0.0, hy, sw, hb - hy, Hit::Target(i));
                        }
                    }
                    None => self.hit(0.0, y, sw, bh, Hit::Target(i)),
                }
                let un = if selected && !self.live { 0 } else { self.unread(t, &targets) };
                let mut taken = 0.0;
                if un > 0 {
                    font(cr, face, 18.0, false);
                    let l = un.to_string();
                    let bw = text_w(cr, &l) + 18.0;
                    taken = bw - 6.0;
                    set(cr, BLACK);
                    cr.rectangle(0.0, y, bw, bh);
                    let _ = cr.fill();
                    set(cr, color);
                    cr.move_to((bw - text_w(cr, &l)) / 2.0, y + 32.0);
                    let _ = show_m(cr, &l);
                }
                set(cr, BLACK);
                font(cr, face, 19.0, false);
                let l1 = ellipsize(cr, &l1, sw - 20.0 - taken);
                cr.move_to(sw - 10.0 - text_w(cr, &l1), y + 25.0);
                let _ = show_m(cr, &l1);
                font(cr, face, 12.0, false);
                let l2 = ellipsize(cr, &l2, sw - 20.0 - taken);
                cr.move_to(sw - 10.0 - text_w(cr, &l2), y + 43.0);
                let _ = show_m(cr, &l2);
                set(cr, BLACK);
                cr.rectangle(0.0, y + bh, sw, GUT);
                let _ = cr.fill();
            };

            // Scrollable non-selected targets: hard-clipped strictly above the rounded bottom elbow
            if avail_h > 0.0 {
                let _ = cr.save();
                cr.rectangle(0.0, scroll_top, sw, avail_h);
                let _ = cr.clip();
                for (i, y) in placed_rest {
                    if y + bh + GUT < scroll_top || y - GUT > rail_bottom {
                        continue;
                    }
                    draw_target(cr, i, y, false, Some((scroll_top, rail_bottom)));
                }
                if max_scroll > 0.0 && avail_h > 20.0 {
                    let thumb_h = (avail_h * (avail_h / total_h)).clamp(20.0, avail_h);
                    let thumb_y = scroll_top + (avail_h - thumb_h) * (rscroll / max_scroll);
                    set(cr, BLACK);
                    cr.rectangle(0.0, scroll_top, 5.0, avail_h);
                    let _ = cr.fill();
                    set(cr, AMBER);
                    cr.rectangle(1.0, thumb_y, 3.0, thumb_h);
                    let _ = cr.fill();
                }
                let _ = cr.restore();
            }

            // Pinned selected target on top (does not scroll)
            draw_target(cr, sel, sel_y, !self.live, None);

            if let Some(title) = viewing {
                // indented from the rail's edge, in the selected one's colour, lit: what the pane shows now
                let (x0, y0) = (22.0, sel_y + bh + GUT);
                set(cr, BLACK);
                cr.rectangle(0.0, y0 - GUT, sw, sub_h + 2.0 * GUT);
                let _ = cr.fill();
                cr.rectangle(x0, y0, sw - x0, sub_h);
                set(cr, TEXT);
                let _ = cr.fill();
                cr.rectangle(0.0, y0, x0 - GUT, sub_h);
                set(cr, chrome);
                let _ = cr.fill();
                self.hit(0.0, y0, sw, sub_h, Hit::ViewShown);
                set(cr, BLACK);
                font(cr, face, 15.0, false);
                let t = ellipsize(cr, &title.to_uppercase(), sw - x0 - 20.0);
                cr.move_to(sw - 10.0 - text_w(cr, &t), y0 + 26.0);
                let _ = show_m(cr, &t);
            }

        }
        prof("rail");
        // ---- the south arm: whom a message goes to, the nodes (status, not actions) ----
        // the spaces at the west end of the south arm (they were on the north arm; the free text "TO … · … SPACE" was
        // here: the user, 2026-12-07). The one shown has a double black line down each side - PERSONAL in the panel's
        // accent, WORK in its red; the hidden one is dim, blinking its colour with a count
        let blink = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) / 500) % 2 == 0;
        // Anchor south-arm space buttons to `rail_open` too so they stay put when ALL MESSAGES collapses the rail
        let mut spx = west;
        font(cr, face, 15.0, false);
        let cur_space = current_space();
        let space_slide_p = self.space_slide.as_ref().map(|(_, _, _, t0)| (t0.elapsed().as_secs_f64() / TOGGLE_SLIDE_S).min(1.0));
        let space_sliding = space_slide_p.is_some_and(|p| p < 1.0);
        // Keep the previous space's button colour until the double lines finish sliding
        let color_space = if space_sliding {
            self.space_slide.as_ref().map(|(_, _, prev, _)| prev.as_str()).unwrap_or(cur_space.as_str())
        } else {
            cur_space.as_str()
        };
        let mut spos = std::collections::HashMap::new();
        let all_spaces = configured_spaces();
        if !all_spaces.is_empty() {
            set(cr, BLACK);
            cr.rectangle(spx - GUT, h - sh, GUT, sh);
            let _ = cr.fill();
        }
        for sp in all_spaces {
            let l = sp.to_uppercase();
            let unread = *self.hidden_unread.get(&sp).unwrap_or(&0);
            let shown = color_space == sp;
            let label = if cur_space != sp && unread > 0 { format!("{l} {unread}") } else { l };
            let bw = text_w(cr, &label) + 40.0;
            let color = if shown && sp == "personal" { chrome } else if shown || (cur_space != sp && unread > 0 && blink) { space_color(&sp) } else { IDLE_C };
            self.segment(cr, spx, h - sh, bw, sh, color, "", 15.0, Hit::Space(sp.clone()));
            font(cr, face, 15.0, false);
            set(cr, BLACK);
            cr.move_to(spx + (bw - text_w(cr, &label)) / 2.0, h - 10.0);
            let _ = show_m(cr, &label);
            spos.insert(sp, (spx, bw));
            spx += bw;
        }
        set(cr, BLACK);
        cr.rectangle(spx, h - sh, GUT, sh);
        let _ = cr.fill();
        spx += GUT;
        if let Some(&(to_x, to_w)) = spos.get(&cur_space) {
            let (bx, bw) = match (self.space_slide.as_ref(), space_slide_p) {
                (Some((fx0, fw0, _, _)), Some(p)) if p < 1.0 => {
                    let e = ease_out(p);
                    (*fx0 + (to_x - *fx0) * e, *fw0 + (to_w - *fw0) * e)
                }
                _ => (to_x, to_w),
            };
            draw_toggle_bars(cr, bx, h - sh, bw, sh);
        }
        *self.space_btn_pos.borrow_mut() = spos;
        font(cr, face, 15.0, false);
        let foot = self.status.to_uppercase();
        let mut nx = s_end;
        let mut node_segs = vec![];
        for (name, up) in self.snap.nodes.iter().rev().filter(|_| !narrow) {
            let label = name.to_uppercase();
            let nw = text_w(cr, &label) + 24.0;
            if nx - nw < spx + 120.0 {
                break;
            }
            nx -= nw;
            node_segs.push((nx, nw, label, *up));
            nx -= GUT;
        }
        // the machine the selected agent runs on takes its colour; clicking any node filters SEND TO to that node
        let sel_node = targets.get(self.selected).and_then(|t| self.snap.agents.iter().find(|a| &a.name == t)).map(|a| a.node.trim_start_matches("rabbit@").to_uppercase());
        let sel_color = TARGET_COLORS[self.selected % TARGET_COLORS.len()];
        for (x0, nw, label, up) in node_segs {
            set(cr, BLACK);
            cr.rectangle(x0 - GUT, h - sh, GUT, sh);
            let _ = cr.fill();
            let filtered = self.node_filter.as_deref().is_some_and(|nf| nf.eq_ignore_ascii_case(&label));
            let any_filter = self.node_filter.is_some();
            let everyone = targets.get(self.selected).is_some_and(|t| t == EVERYONE);
            let has_agent = self.snap.agents.iter().any(|a| a.name.starts_with("agent.") && a.node.to_uppercase() == label);
            let lit = !self.live && (if everyone { has_agent } else { sel_node.as_deref() == Some(label.as_str()) });
            let col = if !up {
                RED
            } else if filtered {
                AMBER
            } else if any_filter {
                IDLE_C
            } else if lit {
                sel_color
            } else {
                GREEN
            };
            cr.rectangle(x0, h - sh, nw, sh);
            set(cr, col);
            let _ = cr.fill();
            self.flash(cr, x0, h - sh, nw, sh);
            self.hit(x0, h - sh, nw, sh, Hit::NodeFilter(label.clone()));
            set(cr, BLACK);
            cr.move_to(x0 + 12.0, h - 10.0);
            let _ = show_m(cr, &label);
            if filtered {
                for off in [2.0, 6.0] {
                    cr.rectangle(x0 + off, h - sh, 2.0, sh);
                    cr.rectangle(x0 + nw - off - 2.0, h - sh, 2.0, sh);
                }
                let _ = cr.fill();
            }
        }
        set(cr, BLACK);
        cr.move_to(spx + 8.0, h - 10.0);
        let _ = show_m(cr, &ellipsize(cr, &foot, (nx - spx - 24.0).max(0.0)));
        if !self.snap.error.is_empty() {
            set(cr, RED);
            font(cr, body(), 12.0, false);
            cr.move_to(fx + 26.0, fy + 22.0);
            let _ = show_m(cr, &ellipsize(cr, &self.snap.error, fw - 50.0));
        }

        prof("south");
        // under a mirror the Fill is flipped back: its content as it is, shifted to the screen's west
        if mirror {
            cr.translate(2.0 * fx + fw, 0.0);
            cr.scale(-1.0, 1.0);
            xmap(1.0, -fx);
        }
        // ---- the Fill: the messages (newest at the bottom), then the line to type in ----
        // (the menu interrupts this pane: it exits toward the east edge, and comes back when the menu is dismissed)
        let since = self.menu_t.map(|t| t.elapsed().as_secs_f64()).unwrap_or(9.0);
        let interrupted = self.interrupted();
        let away = if interrupted { ease_in((since / 0.32).min(1.0)) } else { 1.0 - ease_out((since / 0.40).min(1.0)) };
        let _ = cr.save();
        cr.rectangle(fx, fy, (arm_end - fx).max(0.0), fh);
        cr.clip();
        let whole = (fx, fy, fw, fh);
        let viewer_closing = self.viewer.as_ref().is_some_and(|v| v.closing.is_some());
        let closing_idx = if viewer_closing { self.viewer.as_ref().and_then(|v| v.msg_idx) } else { None };
        if self.viewer.is_none() || viewer_closing {
        let _ = cr.save();
        self.no_hits.set(away > 0.0 || viewer_closing);
        cr.translate(away * fw * 1.05, 0.0);
        // LIVE: the traffic in a section of its own, in LIVE's green (the messages laid out inside it); an interrupt
        // still takes the whole Fill
        let (fx, fy, fw, fh) = if self.live {
            let (cx, cy, cw, ch) = self.paint_section_north(cr, (fx, fy, fw, fh), GREEN, "ALL MESSAGES", &[(self.mine_label(), Hit::View(false), LILAC)], "EVERY MESSAGE SENT ON THE BUS");
            (cx - 28.0, cy - 20.0, cw + 56.0, ch + 30.0)
        } else {
            (fx, fy, fw, fh)
        };
        let (mx, mw) = (fx + 28.0, fw - 56.0);
        // (a narrow line keeps less of itself for margins)
        let ipad = if mw < 300.0 { 10.0 } else { 22.0 };
        let line_w = line_w(mw);
        let (_, input_h) = self.input_layout(cr, line_w - 2.0 * ipad);
        let osk_h = self.osk_h();
        let input_y = fy + fh - input_h - 16.0 - osk_h - self.opt_h();
        let attach_h = if self.attach.is_some() { 64.0 } else { 0.0 };
        // the heading, as the menu's: who this conversation is with (or the traffic), in amber over a rule
        let who = if self.live {
            "ALL MESSAGES  ·  EVERY MESSAGE ON THE BUS".to_string()
        } else if self.chat() == EVERYONE {
            "EVERYONE  ·  EVERY AGENT WITH AN INBOX".to_string()
        } else {
            short_name(&self.chat()).to_uppercase()
        };
        // (the main accent: amber, red in WORK)
        let main = if is_work() { WORK_RED } else { AMBER };
        set(cr, main);
        cr.rectangle(mx, fy + 56.0, mw, 3.0);
        let _ = cr.fill();
        // SEARCH, open: its box under the rule, the list beneath it
        let search_h = if self.search.is_some() { self.paint_search(cr, mx, fy + 68.0, mw) } else { 0.0 };
        let floor = fy + 68.0 + search_h;
        let bot_lim = input_y - 14.0 - attach_h;
        let cards = self.cards();
        // the list's geometry: every card's height (cached), how far it can scroll
        let st_list = self.md_style(14.0);
        let heights: Vec<f64> = cards.iter().map(|c| self.card_height(cr, c, mw, &st_list)).collect();
        let total: f64 = heights.iter().map(|h| h + 12.0).sum();
        let max = (total - (bot_lim - floor)).max(0.0);
        self.scroll_max.set(max);
        let last = self.list_h.get();
        if last > 0.0 && total > last + 0.5 && self.scroll_to.get() > 0.5 {
            // more came in below while scrolled up: what is being read stays where it is
            let d = total - last;
            self.scroll_to.set(self.scroll_to.get() + d);
            self.scroll_px.set(self.scroll_px.get() + d);
        }
        self.list_h.set(total);
        self.scroll_to.set(self.scroll_to.get().clamp(0.0, max));
        self.scroll_px.set(self.scroll_px.get().clamp(0.0, max));
        let mut bottom = bot_lim + self.scroll_px.get();
        let _ = cr.save();
        cr.rectangle(fx, floor - 6.0, fw, bot_lim - floor + 10.0);
        cr.clip();
        // what scrolls under the bar or the cap is not clicked there: its targets clipped like its paint
        self.hit_clip.set(Some((fx, floor - 6.0, fw, bot_lim - floor + 10.0)));
        let (mut older, mut newer) = (0usize, 0usize);
        let fresh = self.fresh_until.is_some_and(|t| std::time::Instant::now() < t);
        if cards.is_empty() {
            font(cr, face, 18.0, false);
            set(cr, DIM);
            cr.move_to(mx, floor + 24.0);
            let empty = if self.live {
                "ALL MESSAGES  ·  NOTHING ON THE BUS YET".to_string()
            } else if self.chat() == EVERYONE {
                "NO BROADCASTS YET  ·  WHAT YOU SEND HERE GOES TO EVERY AGENT".to_string()
            } else {
                format!("NO MESSAGES WITH {} YET", short_name(&self.chat()).to_uppercase())
            };
            let _ = show_m(cr, &ellipsize(cr, &empty, mw));
        }
        let reading = voice::reading();
        for (n, Card { time, title, body, from, image, file, mine }) in cards.iter().enumerate().rev() {
            // off the list's window: counted, not drawn
            let ch = heights[n];
            if bottom - ch >= bot_lim {
                newer += 1;
                bottom -= ch + 12.0;
                continue;
            }
            if bottom <= floor {
                older += 1;
                bottom -= ch + 12.0;
                continue;
            }
            // a notification: its heading always visible, what it says beneath (markdown), a colour bar to its west;
            // older ones a little greyer each step back from the newest (which is in full colour)
            // (NOT SENT: red, to be seen)
            let base = if time == "NOT SENT" { RED } else { self.color_of(from) };
            let k = if time == "NOT SENT" { 0.0 } else { ((cards.len() - 1 - n) as f64 * 0.07).min(0.55) };
            let grey = (0.36, 0.36, 0.38);
            let color = (base.0 + (grey.0 - base.0) * k, base.1 + (grey.1 - base.1) * k, base.2 + (grey.2 - base.2) * k);
            let (cx, cw) = if *mine { (mx + 90.0, mw - 90.0) } else { (mx, mw) };
            let st = self.md_style(14.0);
            let mut lines = if body.is_empty() { vec![] } else { md::layout(cr, body, cw - 32.0, &st) };
            let cut = lines.len() > 10;
            lines.truncate(10);
            let text_h = md::height(&lines) + if cut { 20.0 } else { 0.0 };
            let img_h = image.as_ref().map(|p| self.image_h(p, cw - 30.0, 220.0)).unwrap_or(0.0);
            let other_file = file.is_some() && image.is_none();
            let head = 24.0;
            let _ = (text_h, img_h, other_file);
            let card_h = ch;
            let y = bottom - card_h;
            if closing_idx == Some(n) {
                bottom = y - 12.0;
                continue;
            }
            let newest = n + 1 == cards.len();
            let (mx, mw) = (cx, cw);
            self.hit(mx, y, mw, card_h, Hit::OpenCard(title.clone(), body.clone(), file.clone(), Some(n), Some((mx, y, mw, card_h))));
            // the body: its far corners rounded like the Fill's
            rounded_corners(cr, mx + GUT, y + head, mw - GUT, card_h - head, [0.0, 0.0, 10.0, 0.0]);
            set(cr, SURFACE2);
            let _ = cr.fill();
            // the section's Hull: its heading bar and west bar as one elbow (convex outside, concave inside), the
            // heading ending in an east cap and the bar in a south cap (white while the message is fresh)
            card_elbow(cr, mx, y, mw, card_h, head, GUT);
            set(cr, if newest && fresh { TEXT } else { color });
            let _ = cr.fill();
            self.flash(cr, mx, y, mw, head);
            font(cr, face, 16.0, false);
            set(cr, BLACK);
            cr.move_to(mx + 14.0, y + 18.0);
            // (Antonio has no arrow: "TO")
            let _ = show_m(cr, &ellipsize(cr, &title.to_uppercase().replace('→', "TO"), mw - 100.0));
            let time = time.to_uppercase();
            cr.move_to(mx + mw - 18.0 - text_w(cr, &time), y + 18.0);
            let _ = show_m(cr, &time);
            let mut ty = y + head + 6.0;
            for l in &lines {
                for (lx, ly, lw, lh, u) in md::draw_line(cr, l, mx + 18.0, ty, mw - 32.0, &st) {
                    self.hit(lx, ly, lw, lh, Hit::OpenUrl(u));
                }
                ty += l.h;
            }
            if cut {
                font(cr, face, 14.0, false);
                set(cr, color);
                cr.move_to(mx + 18.0, ty + 15.0);
                let _ = show_m(cr, "MORE  ·  CLICK TO READ ALL");
                ty += 20.0;
            }
            if let Some(p) = image {
                self.draw_image(cr, p, mx + 18.0, ty + 4.0, mw - 30.0, 220.0);
            } else if let Some(f) = file.as_ref().filter(|f| is_program_file(f)) {
                // a program: its button (it runs from the viewer, once allowed)
                font(cr, LCARS_FONT, 16.0, false);
                let label = program_title(f);
                let pw = text_w(cr, &label) + 40.0;
                rounded(cr, mx + 18.0, ty + 1.0, pw, 20.0, 10.0);
                set(cr, ORANGE);
                let _ = cr.fill();
                set(cr, BLACK);
                cr.move_to(mx + 18.0 + pw - 16.0 - text_w(cr, &label), ty + 17.0);
                let _ = show_m(cr, &label);
                font(cr, face, 15.0, false);
                set(cr, DIM);
                cr.move_to(mx + 18.0 + pw + 12.0, ty + 16.0);
                let _ = show_m(cr, &ellipsize(cr, "LCARS PROGRAM  ·  PRESS TO RUN", (mw - pw - 60.0).max(0.0)));
            } else if let Some(f) = file {
                font(cr, face, 15.0, false);
                set(cr, AMBER);
                let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                let name = name.splitn(3, '-').last().unwrap_or(&name).to_uppercase();
                cr.move_to(mx + 18.0, ty + 16.0);
                let _ = show_m(cr, &ellipsize(cr, &format!("FILE  ·  {name}  ·  CLICK TO OPEN"), mw - 36.0));
            }
            // the message being read aloud: its outline pulses
            if reading.as_ref().is_some_and(|(f, b)| f == from && b.trim() == body.trim()) {
                outline_pulse(cr, mx, y, mw, card_h);
            }
            bottom = y - 12.0;
        }
        let _ = cr.restore();
        self.hit_clip.set(None);
        self.hidden_older.set(older);
        // the title, and RENAME beside it, now that OLDER ABOVE's room is known
        font(cr, face, 28.0, false);
        set(cr, main);
        cr.move_to(mx, fy + 44.0);
        // room kept east of the title: RENAME beside it, and OLDER ABOVE at the end (as last painted)
        let to = self.chat();
        let renamable = !self.live && (to.starts_with("agent.") || is_panel(&to)) && !to.contains(['*', '#']) && to != self.me;
        let older_w = if older > 0 {
            font(cr, face, 14.0, false);
            let l = if mw < 520.0 { format!("{} OLDER", older) } else { format!("{} OLDER ABOVE  ·  TAP, WHEEL OR PAGE UP", older) };
            text_w(cr, &l) + 28.0 + 18.0
        } else {
            0.0
        };
        font(cr, face, 28.0, false);
        let keep = if renamable { 130.0 } else { 0.0 } + older_w.max(if mw < 520.0 { 20.0 } else { 60.0 });
        let shown = ellipsize(cr, &who, (mw - keep).max(100.0));
        let _ = show_m(cr, &shown);
        // RENAME, beside the title: the conversation's agent (or another panel) gets a name on the bus
        if renamable {
            let rx = mx + text_w(cr, &shown) + 18.0;
            font(cr, face, 16.0, false);
            let rw = text_w(cr, "RENAME") + 32.0;
            set(cr, LILAC);
            rounded(cr, rx, fy + 20.0, rw, 30.0, 15.0);
            let _ = cr.fill();
            set(cr, BLACK);
            cr.move_to(rx + 16.0, fy + 41.0);
            let _ = show_m(cr, "RENAME");
            self.hit(rx, fy + 20.0, rw, 30.0, Hit::Name);
            font(cr, face, 28.0, false);
        }
        // where the list is: older ones above, newer ones below (a click goes back to the newest)
        font(cr, face, 14.0, false);
        if self.hidden_older.get() > 0 {
            // a button (a tap here went through to the card under it and opened it): a page up
            let l = if mw < 520.0 { format!("{} OLDER", self.hidden_older.get()) } else { format!("{} OLDER ABOVE  ·  TAP, WHEEL OR PAGE UP", self.hidden_older.get()) };
            let lw = text_w(cr, &l) + 28.0;
            rounded(cr, mx + mw - lw, fy + 26.0, lw, 22.0, 11.0);
            set(cr, chrome);
            let _ = cr.fill();
            self.flash_r(cr, mx + mw - lw, fy + 26.0, lw, 22.0, [11.0; 4]);
            self.hit(mx + mw - lw, fy + 26.0, lw, 22.0, Hit::PageUp);
            set(cr, BLACK);
            cr.move_to(mx + mw - lw + 14.0, fy + 42.0);
            let _ = show_m(cr, &l);
        }
        if self.scroll_to.get() > 1.0 && newer > 0 {
            let l = format!("{newer} NEWER BELOW  ·  CLICK FOR THE NEWEST");
            let lw = text_w(cr, &l) + 28.0;
            let ly = input_y - attach_h - 30.0;
            rounded(cr, mx + mw - lw, ly, lw, 22.0, 11.0);
            set(cr, if is_work() { WORK_RED } else { AMBER });
            let _ = cr.fill();
            self.flash_r(cr, mx + mw - lw, ly, lw, 22.0, [11.0; 4]);
            self.hit(mx + mw - lw, ly, lw, 22.0, Hit::ToNewest);
            set(cr, BLACK);
            cr.move_to(mx + mw - lw + 14.0, ly + 16.0);
            let _ = show_m(cr, &l);
        }

        // what will go with the message: a picture or a file, as a Fill control (rounded is allowed here)
        if let Some(a) = &self.attach {
            let ay = input_y - attach_h - 6.0;
            rounded(cr, mx, ay, mw, attach_h, 12.0);
            set(cr, SURFACE2);
            let _ = cr.fill();
            let tw = if is_image(a) { self.draw_image(cr, a, mx + 10.0, ay + 6.0, 90.0, attach_h - 12.0).0 } else { 0.0 };
            font(cr, face, 16.0, false);
            set(cr, AMBER);
            let name = a.file_name().map(|n| n.to_string_lossy().to_uppercase()).unwrap_or_default();
            cr.move_to(mx + 24.0 + tw, ay + 28.0);
            let _ = show_m(cr, &ellipsize(cr, &format!("ATTACHED  ·  {name}"), mw - tw - 140.0));
            font(cr, body(), 12.0, false);
            set(cr, DIM);
            cr.move_to(mx + 24.0 + tw, ay + 48.0);
            let _ = show_m(cr, "Enter sends it (with what you type)  ·  Backspace drops it");
            let (xw, xx) = (70.0, mx + mw - 80.0);
            rounded(cr, xx, ay + 16.0, xw, 32.0, 16.0);
            set(cr, RED);
            let _ = cr.fill();
            self.flash_r(cr, xx, ay + 16.0, xw, 32.0, [16.0; 4]);
            self.hit(xx, ay + 16.0, xw, 32.0, Hit::Unattach);
            font(cr, face, 15.0, false);
            set(cr, BLACK);
            cr.move_to(xx + (xw - text_w(cr, "DROP")) / 2.0, ay + 37.0);
            let _ = show_m(cr, "DROP");
        }

        prof("cards");
        // the box to type in: a Fill control (rounded), growing with what is typed (up to 8 lines), KEYS and SEND beside
        // it; the on-screen keyboard under it when shown
        self.paint_input_line(cr, mx, mw, fy + fh, ipad);
        prof("input");
        let _ = cr.restore();
        self.no_hits.set(false);
        }
        // the drag handle between the rail and the messages: a grip on hover, the rail's width follows a drag
        if self.viewer.is_none() && (self.on_handle || self.dragging_rail) {
            let gy = fy + fh / 2.0 - 30.0;
            rounded(cr, fx + 3.0, gy, 6.0, 60.0, 3.0);
            set(cr, if self.dragging_rail { TEXT } else { chrome });
            let _ = cr.fill();
            for k in 0..3 {
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
                cr.rectangle(fx + 4.0, gy + 22.0 + k as f64 * 7.0, 4.0, 2.0);
                let _ = cr.fill();
            }
        }
        let (fx, fy, fw, fh) = whole;
        // the interrupt: the menu in the pane's place, revealed (painted throughout, brightening; never from nothing)
        if self.naming.is_some() && away >= 0.999 {
            self.paint_naming(cr, (fx, fy, fw, fh), since - 0.32);
        } else if self.browse.is_some() && away >= 0.999 {
            self.paint_browse(cr, (fx, fy, fw, fh));
        } else if self.pick.is_some() && away >= 0.999 {
            self.paint_pick(cr, (fx, fy, fw, fh));
        } else if self.menu_open && away >= 0.999 {
            // a section in MENU's colour
            let (cx, cy, cw, ch) = self.paint_section_north(cr, (fx, fy, fw, fh), AMBER, "SETTINGS", &[("CLOSE".to_string(), Hit::Menu, RED)], "ESC OR MENU RETURNS TO THE MESSAGES");
            self.paint_lcars_menu(cr, cx - 34.0, cy - 70.0, cw + 68.0, ch + 58.0, since - 0.32);
        } else if self.form.is_some() {
            // (its own hits only: what is under it is covered)
            self.paint_form(cr, fx, fy, fw, fh);
        } else if let Some(v) = &self.viewer {
            let vt = v.opened.elapsed().as_secs_f64().min(VIEWER_ANIM_S);
            if let Some((t0, dur, _, _)) = v.closing {
                // Fade the background list items in slowly behind the shrinking card so nothing pops at the end
                let u = (t0.elapsed().as_secs_f64() / dur.max(0.01)).clamp(0.0, 1.0);
                let bg_in = ease_in_out(((u - 0.15) / 0.85).clamp(0.0, 1.0));
                let veil = (1.0 - bg_in).clamp(0.0, 1.0);
                if veil > 0.005 {
                    cr.set_source_rgba(0.0, 0.0, 0.0, veil);
                    cr.rectangle(fx, fy, fw, fh);
                    let _ = cr.fill();
                }
                self.no_hits.set(true);
            }
            self.paint_viewer(cr, fx, fy, fw, fh, vt);
            self.no_hits.set(false);
        } else if self.qa.is_some() && away >= 0.999 {
            // the keyboard under the report when it shows (not while a picture is being marked)
            let kb = self.osk && self.qa.as_ref().is_some_and(|q| q.marking.is_none());
            // a section in QA's colour
            let to = self.qa.as_ref().map(|q| short_name(&q.target).to_uppercase()).unwrap_or_default();
            let (cx, cy, cw, ch) = self.paint_section_north(cr, (fx, fy, fw, fh), ORANGE, &format!("QA  ·  A BUG REPORT TO {to}"), &[], "THE PANEL AS IT WAS IS ATTACHED  ·  ESC CANCELS");
            let qh = if kb { ch - self.osk_h() } else { ch };
            self.paint_qa(cr, cx - 28.0, cy - 6.0, cw + 56.0, qh + 6.0, since - 0.32);
            if kb {
                self.paint_osk(cr, cx, cy + ch - self.osk_h(), cw);
                self.paint_trace(cr, cx + cw / 2.0, cy + ch - self.osk_h());
            }
        }
        if self.forward.is_some() {
            self.paint_forward_bar(cr, fx, fy, fw, fh);
        }

        // the content's reveal: dimmed, then a little over-bright, then itself
        if (b - 1.0).abs() > 0.004 {
            if b < 1.0 {
                cr.set_source_rgba(0.0, 0.0, 0.0, 1.0 - b);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, (b - 1.0) * 0.5);
            }
            cr.rectangle(fx, fy, fw, fh);
            let _ = cr.fill();
        }
        let _ = cr.restore();
        let _ = cr.restore();
        xmap(1.0, 0.0);
    }

    /// The menu, as LCARS has it: not a pop-up but an interrupt - it takes the messages' place in the Fill.
    #[allow(clippy::too_many_arguments)]
    fn paint_lcars_menu(&self, cr: &Cr, fx: f64, fy: f64, fw: f64, fh: f64, t: f64) {
        let face = LCARS_FONT;
        let (mx, mw) = (fx + 34.0, fw - 68.0);
        // (its title and how to leave are on its section's arms)
        let scale_now = format!("{}%", (self.zoom * 100.0).round());
        let rows: Vec<(&str, Vec<(String, Hit, bool)>)> = vec![
            ("THEME", vec![("LCARS".into(), Hit::SetTheme(Theme::Lcars), self.theme == Theme::Lcars), ("DARK".into(), Hit::SetTheme(Theme::Dark), self.theme == Theme::Dark)]),
            (
                "SOUNDS",
                vec![
                    ("ON".into(), Hit::Sounds(true), SOUNDS_ON.load(Ordering::Relaxed)),
                    ("OFF".into(), Hit::Sounds(false), !SOUNDS_ON.load(Ordering::Relaxed)),
                    ("VOLUME  -".into(), Hit::SfxVol(sfx_step(false)), false),
                    (format!("{}%", SFX_VOL.load(Ordering::Relaxed)), Hit::SfxVol(SFX_VOL.load(Ordering::Relaxed)), false),
                    ("VOLUME  +".into(), Hit::SfxVol(sfx_step(true)), false),
                ],
            ),
            ("NARRATE", vec![("READ MESSAGES ALOUD".into(), Hit::Narrate(true), voice::narrating()), ("OFF".into(), Hit::Narrate(false), !voice::narrating())]),
            ("VOICE SPEED", {
                let p = VOICE_SPEED.load(Ordering::Relaxed);
                vec![
                    ("SLOWER".into(), Hit::VoiceSpeed(voice_speed_step(false)), false),
                    (format!("{p}%"), Hit::VoiceSpeed(p), false),
                    ("FASTER".into(), Hit::VoiceSpeed(voice_speed_step(true)), false),
                ]
            }),
            ("VOICE VOLUME", {
                let p = VOICE_VOL.load(Ordering::Relaxed);
                vec![("QUIETER".into(), Hit::VoiceVol(voice_vol_step(false)), false), (format!("{p}%"), Hit::VoiceVol(p), false), ("LOUDER".into(), Hit::VoiceVol(voice_vol_step(true)), false)]
            }),
            ("SCALE", ZOOMS.iter().map(|z| (format!("{}%", (z * 100.0).round()), Hit::SetZoom(*z), (self.zoom - z).abs() < 0.01)).collect()),
            ("WINDOW", vec![(if self.pinned { "UNPIN: BACK TO AN OVERLAY".into() } else { "PIN AS A WINDOW".into() }, Hit::Pin, false), (if self.full { "EXIT FULL SCREEN".into() } else { "FULL SCREEN (F11)".into() }, Hit::Full, self.full)]),
            ("NAV", vec![("ON THE LEFT".into(), Hit::Mirror(false), !mirrored()), ("ON THE RIGHT".into(), Hit::Mirror(true), mirrored())]),
            (
                "OFFLINE",
                {
                    let hide = HIDE_OFFLINE.load(Ordering::Relaxed);
                    let days = OFFLINE_DAYS.load(Ordering::Relaxed);
                    vec![
                        ("SHOW ALL".into(), Hit::HideOffline(false), !hide),
                        ("HIDE OLD".into(), Hit::HideOffline(true), hide),
                        ("DAYS  -".into(), Hit::OfflineDays(offline_days_step(false)), false),
                        (format!("{days}D"), Hit::OfflineDays(days), false),
                        ("DAYS  +".into(), Hit::OfflineDays(offline_days_step(true)), false),
                    ]
                },
            ),
            ("INBOX KEPT", {
                let d = keep_days();
                vec![
                    ("DAYS  -".into(), Hit::KeepDays(keep_days_step(false)), false),
                    (format!("{d}D OFFLINE"), Hit::KeepDays(d), false),
                    ("DAYS  +".into(), Hit::KeepDays(keep_days_step(true)), false),
                ]
            }),
            ("ANDROID INPUT", {
                let on = ANDROID_INPUT.load(Ordering::Relaxed);
                vec![("ON".into(), Hit::AndroidInput(true), on), ("OFF".into(), Hit::AndroidInput(false), !on)]
            }),
            ("BUS", vec![("SERVER AND KEYS".into(), Hit::BusForm, false)]),
            ("PANEL NAME", vec![(panel_alias().to_uppercase(), Hit::NamePanel, false), ("CHANGE".into(), Hit::NamePanel, false)]),
            ("PANEL", vec![("CLOSE".into(), Hit::Close, false), ("RESTART PANEL".into(), Hit::Update, false)]),
            ("NAME", vec![(if self.user_name.is_empty() { if mw < 420.0 { "TYPE /NAME <NAME>".into() } else { "NOT SET: TYPE /NAME <NAME> AND ENTER".into() } } else if mw < 420.0 { self.user_name.to_uppercase() } else { format!("{}  ·  /NAME <NAME> CHANGES IT", self.user_name.to_uppercase()) }, Hit::Input, false)]),
        ];
        let rows: Vec<_> = rows.into_iter().filter(|(l, _)| (*l != "BUS" || cfg!(api_bus)) && (*l != "WINDOW" || !cfg!(droid)) && (*l != "ANDROID INPUT" || cfg!(droid))).collect();
        // the content under the heading scrolls (the wheel), clipped to the pane
        let _ = cr.save();
        cr.rectangle(fx, fy + 70.0, fw, fh - 70.0);
        cr.clip();
        self.hit_clip.set(Some((fx, fy + 70.0, fw, fh - 70.0)));
        let y0 = fy + 100.0 - self.menu_scroll;
        let mut y = y0;
        font(cr, face, 16.0, false);
        set(cr, DIM);
        let version = format!("VERSION {}", VERSION.to_uppercase());
        cr.move_to(mx + mw - text_w(cr, &version), y + 24.0);
        let _ = show_m(cr, &version);
        // (a narrow pane: on a line of its own, over the first row)
        if mw < 420.0 {
            y += 34.0;
        }
        for (label, items) in rows {
            font(cr, face, 18.0, false);
            set(cr, DIM);
            cr.move_to(mx, y + 25.0);
            let _ = show_m(cr, label);
            // a narrow pane: the choices under their name, from the pane's edge
            let narrow = mw < 420.0;
            let left = if narrow { mx } else { mx + 130.0 };
            if narrow {
                y += 34.0;
            }
            let mut x = left;
            for (k, (text, hit, on)) in items.into_iter().enumerate() {
                font(cr, face, 17.0, false);
                let bw = text_w(cr, &text) + 40.0;
                if x + bw > mx + mw && x > left {
                    x = left;
                    y += 36.0 + GUT;
                }
                // a Fill control: rounded; the current choice in amber, the rest in their surface colours
                rounded(cr, x, y, bw, 36.0, 18.0);
                set(cr, if on { AMBER } else if matches!(hit, Hit::Close) { RED } else if k % 2 == 0 { BLUE } else { LILAC });
                let _ = cr.fill();
                self.flash_r(cr, x, y, bw, 36.0, [18.0; 4]);
                self.hit(x, y, bw, 36.0, hit);
                set(cr, BLACK);
                cr.move_to(x + 20.0, y + 25.0);
                let _ = show_m(cr, &text);
                x += bw + GUT;
            }
            if label == "SCALE" {
                font(cr, body(), 12.0, false);
                set(cr, DIM);
                cr.move_to(left, y + 54.0);
                let keys = if cfg!(droid) { "" } else { "  ·  Ctrl + / Ctrl - / Ctrl 0, or Ctrl + wheel" };
                let _ = show_m(cr, &format!("now {scale_now}{keys}"));
                y += 20.0;
            }
            y += 36.0 + 22.0;
            set(cr, SURFACE2);
            cr.rectangle(mx, y - 12.0, mw, 1.0);
            let _ = cr.fill();
        }
        // STORAGE: what the panel keeps and the room it takes (the database first); any of it measures again
        {
            font(cr, face, 18.0, false);
            set(cr, DIM);
            cr.move_to(mx, y + 25.0);
            let _ = show_m(cr, "STORAGE");
            let narrow = mw < 420.0;
            let left = if narrow { mx } else { mx + 130.0 };
            if narrow {
                y += 34.0;
            }
            for (k, (title, detail)) in self.storage_lines().into_iter().enumerate() {
                font(cr, face, 17.0, false);
                let bw = text_w(cr, &title) + 40.0;
                rounded(cr, left, y, bw, 36.0, 18.0);
                set(cr, if k == 0 { AMBER } else if k % 2 == 0 { BLUE } else { LILAC });
                let _ = cr.fill();
                self.flash_r(cr, left, y, bw, 36.0, [18.0; 4]);
                self.hit(left, y, bw, 36.0, Hit::Storage);
                set(cr, BLACK);
                cr.move_to(left + 20.0, y + 25.0);
                let _ = show_m(cr, &title);
                if !detail.is_empty() {
                    font(cr, body(), 13.0, false);
                    set(cr, DIM);
                    let room = mx + mw - (left + bw + 14.0);
                    if room > 160.0 && text_w(cr, &detail) > room && detail.contains(" · ") {
                        // two lines, parted at the " · " nearest the middle
                        let mid = detail.len() / 2;
                        let at = detail.match_indices(" · ").map(|(i, _)| i).min_by_key(|i| i.abs_diff(mid)).unwrap_or(0);
                        let (a, b) = (&detail[..at], &detail[at + " · ".len()..]);
                        cr.move_to(left + bw + 14.0, y + 15.0);
                        let _ = show_m(cr, &ellipsize(cr, a, room));
                        cr.move_to(left + bw + 14.0, y + 32.0);
                        let _ = show_m(cr, &ellipsize(cr, b, room));
                    } else if room > 160.0 {
                        cr.move_to(left + bw + 14.0, y + 23.0);
                        let _ = show_m(cr, &ellipsize(cr, &detail, room));
                    } else {
                        y += 36.0 + 4.0;
                        cr.move_to(left + 8.0, y + 12.0);
                        let _ = show_m(cr, &ellipsize(cr, &detail, mx + mw - left - 8.0));
                        y += 2.0;
                    }
                }
                y += 36.0 + GUT;
            }
            y += 22.0;
            set(cr, SURFACE2);
            cr.rectangle(mx, y - 12.0, mw, 1.0);
            let _ = cr.fill();
        }
        // the reading text's face: each offered in itself, a line of sample beside its name
        font(cr, face, 18.0, false);
        set(cr, DIM);
        cr.move_to(mx, y + 25.0);
        let _ = show_m(cr, "FONT");
        font(cr, body(), 12.0, false);
        cr.move_to(mx + 130.0, y + 25.0);
        if mw >= 420.0 {
            let _ = show_m(cr, "the messages, the line, the viewer and QA (the LCARS labels stay)");
        }
        y += 40.0;
        let now = body();
        let sample = "The quick brown fox jumps · 0123 → ✓";
        let pill = |cr: &Cr, x: f64, y: f64, w: f64, h: f64, color: (f64, f64, f64), hit: Hit| {
            rounded(cr, x, y, w, h, h / 2.0);
            set(cr, color);
            let _ = cr.fill();
            self.flash_r(cr, x, y, w, h, [h / 2.0; 4]);
            self.hit(x, y, w, h, hit);
        };
        // closed: the face in use, shown in itself, and CHANGE
        let (lx, lw) = if mw < 420.0 { (mx, mw) } else { (mx + 130.0, mw - 130.0) };
        font(cr, now, 16.0, false);
        let shown = if now == BODY_FONT { format!("{BODY_FONT} (the default)") } else { now.to_string() };
        set(cr, TEXT);
        cr.move_to(lx, y + 23.0);
        let _ = show_m(cr, &ellipsize(cr, &shown, lw - 160.0));
        let nw = text_w(cr, &shown).min(lw - 160.0);
        set(cr, DIM);
        cr.move_to(lx + nw + 24.0, y + 23.0);
        if lw - 160.0 - nw - 24.0 > 40.0 {
            md::show_fb(cr, &ellipsize(cr, sample, lw - 160.0 - nw - 24.0));
        }
        font(cr, face, 17.0, false);
        let cl = if self.font_open { "DONE" } else { "CHANGE" };
        let cw = text_w(cr, cl) + 40.0;
        pill(cr, mx + mw - cw, y, cw, 34.0, if self.font_open { AMBER } else { BLUE }, Hit::FontOpen);
        set(cr, BLACK);
        cr.move_to(mx + mw - cw + 20.0, y + 24.0);
        let _ = show_m(cr, cl);
        y += 46.0;
        if self.font_open {
            if self.fonts.borrow().is_none() {
                *self.fonts.borrow_mut() = Some(reading_fonts());
            }
            let all = self.fonts.borrow().clone().unwrap_or_default();
            let n_other = all.iter().filter(|f| !f.contains("Nerd Font")).count();
            let offered: Vec<String> = all.into_iter().filter(|f| self.font_all || f.contains("Nerd Font")).collect();
            // the default first, then a row a family: its name in its first face, its variants as chips
            let mut groups = vec![(format!("DEFAULT · {BODY_FONT}"), vec![("REGULAR", String::new())])];
            groups.extend(font_groups(&offered));
            for (base, vs) in groups {
                let row_h = 34.0;
                if y + row_h > fy + 70.0 && y < fy + fh {
                    let fam = vs.first().map(|(_, f)| if f.is_empty() { BODY_FONT.to_string() } else { f.clone() }).unwrap_or_default();
                    let on_any = vs.iter().any(|(_, f)| if f.is_empty() { now == BODY_FONT } else { now == f.as_str() });
                    font(cr, &fam, 15.0, false);
                    set(cr, if on_any { AMBER } else { TEXT });
                    cr.move_to(lx, y + 23.0);
                    let _ = show_m(cr, &ellipsize(cr, &base, lw * 0.45));
                    // the chips, east
                    font(cr, face, 15.0, false);
                    let mut cx = mx + mw;
                    for (v, f) in vs.iter().rev() {
                        let bw = text_w(cr, v) + 30.0;
                        cx -= bw;
                        let on = if f.is_empty() { now == BODY_FONT } else { now == f.as_str() };
                        pill(cr, cx, y + 2.0, bw, row_h - 4.0, if on { AMBER } else { LILAC }, Hit::SetFont(f.clone()));
                        set(cr, BLACK);
                        cr.move_to(cx + 15.0, y + 22.0);
                        let _ = show_m(cr, v);
                        cx -= GUT;
                    }
                }
                y += row_h + 4.0;
            }
            if n_other > 0 {
                font(cr, face, 16.0, false);
                let t = if self.font_all { "NERD FONTS ONLY".to_string() } else { format!("SHOW ALL {n_other} OTHER SYSTEM FONTS") };
                let bw = text_w(cr, &t) + 40.0;
                pill(cr, lx, y + 4.0, bw, 32.0, BLUE, Hit::FontAll);
                set(cr, BLACK);
                cr.move_to(lx + 20.0, y + 25.0);
                let _ = show_m(cr, &t);
                y += 44.0;
            }
        }
        y += 16.0;
        set(cr, SURFACE2);
        cr.rectangle(mx, y - 12.0, mw, 1.0);
        let _ = cr.fill();
        // the bus's health: its nodes and queues (the management API, read while the menu is open)
        font(cr, face, 22.0, false);
        set(cr, AMBER);
        cr.move_to(mx, y + 18.0);
        let _ = show_m(cr, "BUS STATUS");
        cr.rectangle(mx, y + 28.0, mw, 2.0);
        let _ = cr.fill();
        y += 42.0;
        let st = self.md_style(13.0);
        let text = if self.health.is_empty() { "*Reading the bus…*".to_string() } else { self.health.clone() };
        for l in md::layout(cr, &text, mw, &st) {
            if y + l.h > fy + 60.0 && y < fy + fh {
                for (lx, ly, lw, lh, u) in md::draw_line(cr, &l, mx, y, mw, &st) {
                    self.hit(lx, ly, lw, lh, Hit::OpenUrl(u));
                }
            }
            y += l.h;
        }
        let _ = cr.restore();
        self.hit_clip.set(None);
        self.menu_max.set((y + self.menu_scroll - y0 - (fh - 120.0)).max(0.0));
        // revealed: painted from the start, dim, then a little bright, then itself
        if t < 0.68 {
            let r = (t / 0.68).clamp(0.0, 1.0);
            let b = if r < 0.55 { 0.58 + 0.54 * ease_out(r / 0.55) } else { 1.12 - 0.12 * ease_out((r - 0.55) / 0.45) };
            if b < 1.0 {
                cr.set_source_rgba(0.0, 0.0, 0.0, 1.0 - b);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, (b - 1.0) * 0.5);
            }
            cr.rectangle(fx, fy, fw, fh);
            let _ = cr.fill();
        }
    }

    /// What is typed, wrapped to `width` (its newlines kept) as byte ranges, the 8 rows around the caret; and the
    /// box's height for them.
    fn input_layout(&self, cr: &Cr, width: f64) -> (Vec<(usize, usize)>, f64) {
        if self.input.is_empty() {
            return (vec![], 40.0);
        }
        font(cr, body(), 16.0, false);
        let rows = edit_rows(cr, &self.input, width);
        let c = self.caret.min(self.input.len());
        let at = rows.iter().position(|(a, b)| *a <= c && c <= *b).unwrap_or(rows.len().saturating_sub(1));
        let first = if rows.len() <= 8 { 0 } else { at.saturating_sub(7).min(rows.len() - 8) };
        let shown: Vec<(usize, usize)> = rows.into_iter().skip(first).take(8).collect();
        let h = 18.0 + shown.len() as f64 * 22.0;
        (shown, h.max(40.0))
    }

    /// How markdown looks in this theme.
    fn md_style(&self, size: f64) -> md::Style {
        if self.theme == Theme::Lcars {
            md::Style { body: body(), mono: MONO_FONT, head: LCARS_FONT, upper_heads: true, size, text: TEXT, dim: DIM, accent: AMBER, link: BLUE, code_bg: BLACK }
        } else {
            md::Style {
                body: body(),
                mono: MONO_FONT,
                head: "Sans",
                upper_heads: false,
                size,
                text: (0.90, 0.92, 0.96),
                dim: (0.62, 0.66, 0.74),
                accent: accent_light(),
                link: accent_light(),
                code_bg: (0.05, 0.06, 0.08),
            }
        }
    }

    /// The viewer: a message or a file in the messages' place - a picture as large as fits, or text rendered as
    /// markdown that can be selected (drag), copied (COPY, Ctrl+C; Ctrl+A all), scrolled and sized (A- / A+).
    #[allow(clippy::too_many_arguments)]
    fn paint_viewer(&self, cr: &Cr, fx: f64, fy: f64, fw: f64, fh: f64, t: f64) {
        let Some(v) = &self.viewer else { return };
        let lcars = self.theme == Theme::Lcars;
        let face = if lcars { LCARS_FONT } else { "Sans" };
        let (mx, mw) = (fx + 28.0, fw - 56.0);
        // the controls, east to west: CLOSE, OPEN, COPY, A+, A-
        let mut controls: Vec<(String, Hit, (f64, f64, f64))> = vec![("CLOSE".into(), Hit::ViewClose, RED)];
        if !lcars {
            if v.msg_idx.is_some() {
                controls.push(("NEXT".into(), Hit::ViewNav(1), AMBER));
                controls.push(("PREV".into(), Hit::ViewNav(-1), LILAC));
            }
            controls.push(("FORWARD".into(), Hit::ViewForward, GREEN));
        }
        // a program's own actions first: on a narrow screen what does not fit is left off from the end
        if let Some(p) = &v.prog {
            if !p.from.is_empty() {
                controls.push((if p.modify { "MODIFYING".into() } else { "MODIFY".into() }, Hit::ProgModify, ORANGE));
            }
            if p.run.is_some() {
                controls.push(("SOURCE".into(), Hit::ProgSource, LILAC));
                controls.push(("RESTART".into(), Hit::ProgRun, GREEN));
            }
        }
        // a newer version of this program came: UPDATE, blinking as the panel's own (white / orange)
        if self.prog_newer().is_some() {
            let blink = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) / 500) % 2 == 0;
            controls.push(("UPDATE".into(), Hit::ProgUpdate, if blink { TEXT } else { ORANGE }));
        }
        if v.path.is_some() {
            // any file: open it in another app, save it, share it (the phone's share sheet; elsewhere FORWARD, on the
            // south arm, shares it to an inbox)
            if cfg!(droid) {
                controls.push(("SHARE".into(), Hit::ViewShare, GREEN));
            }
            controls.push(("SAVE".into(), Hit::ViewSave, BLUE));
            controls.push(("OPEN".into(), Hit::ViewExternal, LILAC));
            if v.image.is_some() && v.pdf.is_none() {
                controls.push(("COPY".into(), Hit::ViewCopyFile, AMBER));
            }
        }
        // the south arm's actions, from its end inward: FORWARD; a picture or a PDF's page: zoom; a PDF: its pages
        let mut south: Vec<(String, Hit, (f64, f64, f64))> = vec![("FORWARD".into(), Hit::ViewForward, GREEN)];
        if v.image.is_some() || v.pdf.is_some() || v.model.is_some() {
            south.push(("ZOOM +".into(), Hit::ViewZoom(1), AMBER));
            south.push((if v.zoom > 1.001 { format!("{}%", (v.zoom * 100.0).round()) } else { "FIT".into() }, Hit::ViewZoom(0), LILAC));
            south.push(("ZOOM -".into(), Hit::ViewZoom(-1), AMBER));
        }
        if let Some(m) = &v.media {
            let blink = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) / 500) % 2 == 0;
            controls.insert(0, if m.playing() { ("PAUSE".into(), Hit::MediaToggle, ORANGE) } else if m.starting() { ("PLAY".into(), Hit::MediaToggle, if blink { TEXT } else { GREEN }) } else { ("PLAY".into(), Hit::MediaToggle, GREEN) });
        }
        if v.text.is_some() {
            // read aloud (the LCARS voice): STOP, blinking, while it reads
            let blink = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) / 500) % 2 == 0;
            controls.push(if voice::speaking() { ("STOP".into(), Hit::ViewSpeak, if blink { TEXT } else { ORANGE }) } else { ("SPEAK".into(), Hit::ViewSpeak, GREEN) });
            controls.push((if v.sel.is_some() { "COPY SELECTION".into() } else { "COPY ALL".into() }, Hit::ViewCopy, AMBER));
            // the phone's share sheet (a file's own SHARE is above); on the desktop FORWARD shares it to an inbox
            if cfg!(droid) && v.path.is_none() {
                controls.push(("SHARE".into(), Hit::ViewShare, GREEN));
            }
            controls.push(("A+".into(), Hit::ViewFont(1.0), BLUE));
            controls.push(("A-".into(), Hit::ViewFont(-1.0), BLUE));
        }
        let title = if lcars { v.title.to_uppercase().replace('→', "TO") } else { v.title.clone() };
        let (bx, by, bw, bh);
        let mut anim_ep = 1.0;
        if lcars {
            let prog_what = v.prog.as_ref().map(|p| format!("LCARS PROGRAM  ·  {}  ·  {}", if p.run.is_some() { "RUNNING" } else if p.error.is_some() { "STOPPED" } else { "NOT RUN" }, &p.hash[..8].to_uppercase()));
            let what = if let Some(w) = prog_what {
                w
            } else if let Some((_, n, page)) = &v.pdf {
                format!("PDF  ·  PAGE {} OF {n}", page + 1)
            } else if let Some(m) = &v.model {
                let n = m.tris();
                let n = if n >= 1_000_000 { format!("{:.1}M", n as f64 / 1e6) } else if n >= 10_000 { format!("{}K", n / 1000) } else { n.to_string() };
                format!("3D MODEL  ·  {}  ·  {n} TRIANGLES  ·  {} × {} × {}", m.kind, fmt_g(m.size[0]), fmt_g(m.size[1]), fmt_g(m.size[2]))
            } else if let Some(m) = &v.media {
                let d = m.duration();
                let len = if d > 0.0 { format!("  ·  {}", media::clock_of(d)) } else { String::new() };
                match m.video {
                    Some((w, h)) => format!("VIDEO  ·  {}  ·  {w} × {h}{len}", m.kind),
                    None => format!("SOUND  ·  {}{len}", m.kind),
                }
            } else if v.image.is_some() {
                "PICTURE".to_string()
            } else if v.other {
                "FILE".to_string()
            } else {
                let n = v.text.as_deref().map(|t| t.lines().count()).unwrap_or(0);
                format!("FULL TEXT  ·  {n} LINE{}", if n == 1 { "" } else { "S" })
            };
            // the viewer's C faces the panel's rail: its bar on the far side (the east; mirrored, the west)
            let right_c = !mirrored();
            let g = 7.0;
            // Morph smoothly from the exact clicked card geometry (L-elbow: 6px bar, 24px head, SURFACE2 body, card color)
            // into the full LCARS C-viewer (44px rail, 30px arms, chrome color, growing bottom arm) — and ease gently back on close
            let (ep, arm_p, is_closing) = match v.closing {
                Some((t0, dur, start_ep, start_arm_p)) => {
                    let u = (t0.elapsed().as_secs_f64() / dur.max(0.01)).clamp(0.0, 1.0);
                    let a = start_arm_p * (1.0 - ease_in_out((u / 0.85).clamp(0.0, 1.0)));
                    let e = start_ep * (1.0 - ease_in_out(u));
                    (e, a, true)
                }
                None => (
                    ease_out((t / 0.50).clamp(0.0, 1.0)),
                    ease_out(((t - 0.14) / 0.46).clamp(0.0, 1.0)),
                    false,
                ),
            };
            anim_ep = ep;
            let target_rect = (fx + g, fy + g, (fw - 2.0 * g).max(80.0), (fh - 2.0 * g).max(80.0));
            let origin_rect = v.origin.unwrap_or((fx + fw * 0.12, fy + fh * 0.25, fw * 0.76, fh * 0.50));
            let (sx, sy, sww, shh) = if ep < 1.0 {
                (
                    origin_rect.0 + (target_rect.0 - origin_rect.0) * ep,
                    origin_rect.1 + (target_rect.1 - origin_rect.1) * ep,
                    origin_rect.2 + (target_rect.2 - origin_rect.2) * ep,
                    origin_rect.3 + (target_rect.3 - origin_rect.3) * ep,
                )
            } else {
                target_rect
            };
            let rail = GUT + (44.0 - GUT) * ep;
            let arm = 24.0 + (30.0 - 24.0) * ep;
            let sh_arm = 30.0 * arm_p;
            let ro_top = 14.4 + (26.0 - 14.4) * ep;
            let ri_top = 8.4 + (14.0 - 8.4) * ep;
            let ro_bot = (rail / 2.0) + (26.0 - rail / 2.0) * arm_p;
            let ri_bot = 14.0 * arm_p;
            let cap = (arm / 2.0) + (30.0 - arm / 2.0) * ep;
            let cap_gap = GUT * ep;
            let chrome_c = self.chrome_now();
            let col = match v.card_color {
                Some(cc) if ep < 1.0 => (
                    cc.0 + (chrome_c.0 - cc.0) * ep,
                    cc.1 + (chrome_c.1 - cc.1) * ep,
                    cc.2 + (chrome_c.2 - cc.2) * ep,
                ),
                _ => chrome_c,
            };
            // Card body surface (SURFACE2) darkens smoothly into the viewer's BLACK background
            if ep < 0.99 {
                let bg_k = 1.0 - ep;
                set(cr, (SURFACE2.0 * bg_k, SURFACE2.1 * bg_k, SURFACE2.2 * bg_k));
                if right_c {
                    rounded_corners(cr, sx, sy + arm, (sww - rail).max(0.0), (shh - arm - sh_arm).max(0.0), [0.0, 0.0, 0.0, 10.0 * bg_k]);
                } else {
                    rounded_corners(cr, sx + rail, sy + arm, (sww - rail).max(0.0), (shh - arm - sh_arm).max(0.0), [0.0, 0.0, 10.0 * bg_k, 0.0]);
                }
                let _ = cr.fill();
            }
            let end = (sww - cap - cap_gap).max(rail + ri_top);
            let south_min = (rail + ri_bot).min(end);
            let south_end = south_min + (end - south_min) * arm_p;
            let _ = cr.save();
            if right_c {
                // Backward C (nav on the right): vertical rail on the right, arms opening to the left
                cr.translate(sx + sww, sy);
                cr.scale(-1.0, 1.0);
            } else {
                cr.translate(sx, sy);
            }
            hull_c_morph(cr, end, shh, rail, arm, sh_arm, ro_top, ri_top, ro_bot, ri_bot, south_end, arm_p);
            set(cr, col);
            let _ = cr.fill();
            pill_right(cr, sww - cap, 0.0, cap, arm);
            let _ = cr.fill();
            if arm_p > 0.08 {
                let scap = (sh_arm / 2.0).max(cap * arm_p);
                pill_right(cr, (south_end + cap_gap).min(sww - scap), shh - sh_arm, scap, sh_arm);
                let _ = cr.fill();
            }
            let _ = cr.restore();

            let show_controls = !is_closing && ep > 0.65;
            let show_south = arm_p > 0.03;
            font(cr, LCARS_FONT, 16.0, false);
            if right_c {
                // Actions on north arm from west cap eastward; title on east side before vertical rail
                let mut x = sx + cap + cap_gap;
                if show_controls {
                    for (label, hit, color) in &controls {
                        let abw = text_w(cr, label) + 30.0;
                        // what does not fit is left off (a phone), the title keeping a little room
                        if x + abw > sx + sww - rail - ri_top - 70.0 {
                            break;
                        }
                        set(cr, BLACK);
                        cr.rectangle(x - GUT, sy, GUT, arm);
                        let _ = cr.fill();
                        self.section_action(cr, x, sy, abw, arm, *color, label, hit.clone());
                        if matches!(hit, Hit::ViewSpeak) {
                            speak_line(cr, x, sy + arm - 6.0, abw);
                        }
                        x += abw + GUT;
                    }
                    if !controls.is_empty() {
                        set(cr, BLACK);
                        cr.rectangle(x - GUT, sy, GUT, arm);
                        let _ = cr.fill();
                    }
                }
                font(cr, LCARS_FONT, 16.0 + 4.0 * ep, false);
                set(cr, BLACK);
                let avail_t = (sx + sww - rail - ri_top - 6.0 - x - 12.0).max(0.0);
                let tstr = ellipsize(cr, &title, avail_t);
                cr.move_to(sx + sww - rail - ri_top - 6.0 - text_w(cr, &tstr), sy + arm - 6.0 - ep);
                let _ = show_m(cr, &tstr);
                // FORWARD on south arm at its west end after the cap (clipped to the growing/retracting south arm)
                if show_south {
                    let _ = cr.save();
                    cr.rectangle(sx + sww - south_end, sy + shh - sh_arm, south_end, sh_arm);
                    let _ = cr.clip();
                    font(cr, LCARS_FONT, 16.0, false);
                    let fy0 = sy + shh - sh_arm;
                    let mut fx0 = sx + cap + GUT;
                    for (label, hit, col) in &south {
                        font(cr, LCARS_FONT, 16.0, false);
                        let b = text_w(cr, label) + 30.0;
                        // what does not fit is left off (a phone: pinch zooms)
                        if fx0 + b > sx + sww - rail - ri_bot - 40.0 {
                            break;
                        }
                        set(cr, BLACK);
                        cr.rectangle(fx0 - GUT, fy0, GUT, sh_arm);
                        cr.rectangle(fx0 + b, fy0, GUT, sh_arm);
                        let _ = cr.fill();
                        self.section_action(cr, fx0, fy0, b, sh_arm, *col, label, hit.clone());
                        fx0 += b + GUT;
                    }
                    font(cr, LCARS_FONT, 15.0, false);
                    set(cr, BLACK);
                    let wstr = ellipsize(cr, &what, (sx + sww - rail - ri_bot - 6.0 - fx0 - 12.0).max(0.0));
                    cr.move_to(sx + sww - rail - ri_bot - 6.0 - text_w(cr, &wstr), sy + shh - 9.0);
                    let _ = show_m(cr, &wstr);
                    let _ = cr.restore();
                }
                (bx, by, bw, bh) = (sx + 14.0, sy + arm + 6.0 + 4.0 * ep, (sww - rail - 30.0).max(0.0), (shh - arm - sh_arm - 12.0 - 8.0 * ep).max(0.0));
            } else {
                let mut x = sx + end;
                if show_controls {
                    for (label, hit, color) in &controls {
                        let abw = text_w(cr, label) + 30.0;
                        if x - abw < sx + rail + ri_top + 70.0 {
                            break;
                        }
                        x -= abw;
                        set(cr, BLACK);
                        cr.rectangle(x + abw, sy, GUT, arm);
                        let _ = cr.fill();
                        self.section_action(cr, x, sy, abw, arm, *color, label, hit.clone());
                        if matches!(hit, Hit::ViewSpeak) {
                            speak_line(cr, x, sy + arm - 6.0, abw);
                        }
                        x -= GUT;
                    }
                    if !controls.is_empty() {
                        set(cr, BLACK);
                        cr.rectangle(x, sy, GUT, arm);
                        let _ = cr.fill();
                    }
                }
                font(cr, LCARS_FONT, 16.0 + 4.0 * ep, false);
                set(cr, BLACK);
                let tx = sx + rail + ri_top + 6.0;
                cr.move_to(tx, sy + arm - 6.0 - ep);
                let _ = show_m(cr, &ellipsize(cr, &title, (x - tx - 12.0).max(0.0)));
                // FORWARD on south arm at its east end before the cap (clipped to the growing/retracting south arm)
                if show_south {
                    let _ = cr.save();
                    cr.rectangle(sx, sy + shh - sh_arm, south_end, sh_arm);
                    let _ = cr.clip();
                    let fy0 = sy + shh - sh_arm;
                    let mut fx0 = sx + end;
                    for (label, hit, col) in &south {
                        font(cr, LCARS_FONT, 16.0, false);
                        let b = text_w(cr, label) + 30.0;
                        if fx0 - b - GUT < sx + rail + ri_bot + 40.0 {
                            break;
                        }
                        fx0 -= b;
                        set(cr, BLACK);
                        cr.rectangle(fx0 - GUT, fy0, GUT, sh_arm);
                        cr.rectangle(fx0 + b, fy0, GUT, sh_arm);
                        let _ = cr.fill();
                        self.section_action(cr, fx0, fy0, b, sh_arm, *col, label, hit.clone());
                        fx0 -= GUT;
                    }
                    fx0 += GUT;
                    font(cr, LCARS_FONT, 15.0, false);
                    set(cr, BLACK);
                    cr.move_to(sx + rail + ri_bot + 6.0, sy + shh - 9.0);
                    let _ = show_m(cr, &ellipsize(cr, &what, (fx0 - GUT - (sx + rail + ri_bot + 6.0) - 12.0).max(0.0)));
                    let _ = cr.restore();
                }
                (bx, by, bw, bh) = (sx + rail + 12.0 + 4.0 * ep, sy + arm + 6.0 + 4.0 * ep, (sww - rail - 26.0 - 4.0 * ep).max(0.0), (shh - arm - sh_arm - 12.0 - 8.0 * ep).max(0.0));
            }

            // PREV / NEXT buttons on the vertical bar of the C (only once the rail has widened)
            let rx = if right_c { sx + sww - rail } else { sx };
            let rtop = sy + arm + ri_top + 8.0;
            let rbot = sy + shh - sh_arm - ri_bot - 8.0;
            let ravail = (rbot - rtop).max(0.0);
            let total_cards = self.cards().len();
            let has_prev = v.msg_idx.is_some_and(|i| i > 0);
            let has_next = v.msg_idx.is_some_and(|i| i + 1 < total_cards);
            // a PDF: the bar pages it instead (PREV, NEXT, the page and the pages above them)
            if let (true, Some((_, n, page))) = (show_controls && ravail >= 70.0, &v.pdf) {
                let btn_h = ((ravail - GUT * 3.0 - 14.0) / 2.0).clamp(32.0, 64.0);
                let mid = rtop + 14.0 + (ravail - 14.0 - (2.0 * btn_h + GUT)) / 2.0;
                let py = mid;
                set(cr, BLACK);
                cr.rectangle(rx, py - GUT, rail, GUT);
                cr.rectangle(rx, py + btn_h, rail, GUT);
                let _ = cr.fill();
                self.section_action(cr, rx, py, rail, btn_h, if *page > 0 { LILAC } else { IDLE_C }, "PREV", Hit::ViewPage(-1));
                let ny = py + btn_h + GUT;
                set(cr, BLACK);
                cr.rectangle(rx, ny + btn_h, rail, GUT);
                let _ = cr.fill();
                self.section_action(cr, rx, ny, rail, btn_h, if page + 1 < *n { AMBER } else { IDLE_C }, "NEXT", Hit::ViewPage(1));
                font(cr, LCARS_FONT, 12.0, false);
                set(cr, BLACK);
                let cnt = format!("{}/{}", page + 1, n);
                cr.move_to(rx + (rail - text_w(cr, &cnt)) / 2.0, rtop + 12.0);
                let _ = show_m(cr, &cnt);
            } else if show_controls && v.msg_idx.is_some() && ravail >= 70.0 {
                let btn_h = ((ravail - GUT * 3.0) / 2.0).clamp(32.0, 64.0);
                let mid = rtop + (ravail - (2.0 * btn_h + GUT)) / 2.0;
                // PREV (older)
                let py = mid;
                set(cr, BLACK);
                cr.rectangle(rx, py - GUT, rail, GUT);
                cr.rectangle(rx, py + btn_h, rail, GUT);
                let _ = cr.fill();
                self.section_action(cr, rx, py, rail, btn_h, if has_prev { LILAC } else { IDLE_C }, "PREV", Hit::ViewNav(-1));
                // NEXT (newer)
                let ny = py + btn_h + GUT;
                set(cr, BLACK);
                cr.rectangle(rx, ny + btn_h, rail, GUT);
                let _ = cr.fill();
                self.section_action(cr, rx, ny, rail, btn_h, if has_next { AMBER } else { IDLE_C }, "NEXT", Hit::ViewNav(1));
                if let Some(idx) = v.msg_idx {
                    font(cr, LCARS_FONT, 12.0, false);
                    set(cr, BLACK);
                    let cnt = format!("{}/{}", idx + 1, total_cards);
                    cr.move_to(rx + (rail - text_w(cr, &cnt)) / 2.0, rtop + 12.0);
                    let _ = show_m(cr, &cnt);
                }
            } else if show_controls {
                font(cr, LCARS_FONT, 13.0, false);
                set(cr, BLACK);
                cr.move_to(rx + (rail - text_w(cr, "02")) / 2.0, sy + arm + ri_top + 16.0);
                let _ = show_m(cr, "02");
            }
        } else {
            font(cr, face, 16.0, false);
            let mut x = mx + mw;
            for (label, hit, color) in &controls {
                let bw = text_w(cr, label) + 32.0;
                x -= bw;
                rounded(cr, x, fy + 14.0, bw, 32.0, 16.0);
                set(cr, *color);
                let _ = cr.fill();
                self.flash_r(cr, x, fy + 14.0, bw, 32.0, [16.0; 4]);
                self.hit(x, fy + 14.0, bw, 32.0, hit.clone());
                set(cr, BLACK);
                cr.move_to(x + 16.0, fy + 36.0);
                let _ = show_m(cr, label);
                if matches!(hit, Hit::ViewSpeak) {
                    speak_line(cr, x + 6.0, fy + 14.0 + 32.0 - 7.0, bw - 12.0);
                }
                x -= GUT;
            }
            font(cr, face, 16.0, true);
            set(cr, AMBER);
            cr.move_to(mx, fy + 38.0);
            let _ = show_m(cr, &ellipsize(cr, &title, x - mx - 16.0));
            set(cr, AMBER);
            cr.rectangle(mx, fy + 56.0, mw, 2.0);
            let _ = cr.fill();
            (bx, by, bw, bh) = (mx, fy + 66.0, mw, fh - 66.0 - 14.0);
        }
        // the body
        self.view_body.set((bx, by, bw, bh));
        let _ = cr.save();
        cr.rectangle(bx, by, bw, bh);
        cr.clip();
        self.hit_clip.set(Some((bx, by, bw, bh)));
        let is_prog = v.prog.is_some();
        if is_prog {
            if let Some(p) = &v.prog {
                if anim_ep > 0.9 {
                    self.paint_prog(cr, p, (bx, by, bw, bh));
                }
            }
            self.view_lines.borrow_mut().clear();
        } else if let Some(m) = &v.model {
            self.paint_model(cr, m, v, (bx, by, bw, bh));
            self.view_lines.borrow_mut().clear();
        } else if let Some(m) = &v.media {
            self.paint_media(cr, m, (bx, by, bw, bh));
            self.view_lines.borrow_mut().clear();
        } else if let Some(p) = &v.image {
            // as large as fits (a small one at most twice its size), then zoomed and panned; sharper sources zoomed in
            if let Some(img) = self.image_max(p, if v.zoom > 1.5 { 6000 } else { 2400 }) {
                let (iw, ih) = (img.width() as f64, img.height() as f64);
                // the size it fits at, from the picture's own size (not the source's: a sharper one swapped in
                // does not move it): a small picture at most twice its size; a PDF's page fills the box
                let (ow, oh) = if v.pdf.is_some() { (iw, ih) } else { image::image_dimensions(p).map(|(w, h)| (w as f64, h as f64)).unwrap_or((iw, ih)) };
                let fit_o = (bw / ow).min(bh / oh).min(if v.pdf.is_some() { f64::MAX } else { 2.0 });
                let (fw, fh) = (ow * fit_o, oh * fit_o);
                let (dw, dh) = (fw * v.zoom, fh * v.zoom);
                let k = dw / iw;
                self.view_img.set(Some((bx, by, bw, bh, fw, fh)));
                let _ = cr.save();
                cr.rectangle(bx, by, bw, bh);
                cr.clip();
                cr.translate(bx + (bw - dw) / 2.0 + v.pan.0, by + (bh - dh) / 2.0 + v.pan.1);
                cr.scale(k, k);
                let _ = cr.set_source_surface(&img, 0.0, 0.0);
                let _ = cr.paint();
                let _ = cr.restore();
                self.hit(bx, by, bw, bh, Hit::ViewImage);
            }
            self.view_lines.borrow_mut().clear();
        } else if v.pdf.is_some() {
            // the page being drawn
            font(cr, face, 18.0, false);
            set(cr, DIM);
            cr.move_to(bx + 20.0, by + 40.0);
            let _ = show_m(cr, "DRAWING THE PAGE…");
            self.view_lines.borrow_mut().clear();
        } else if v.other {
            // a file the panel does not show itself: what it is, and what can be done with it (on the arm)
            let p = v.path.clone().unwrap_or_default();
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let name = name.splitn(3, '-').last().unwrap_or(&name).to_string();
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let kind = p.extension().map(|e| e.to_string_lossy().to_uppercase()).unwrap_or_else(|| "NO EXTENSION".into());
            let human = if size >= 1 << 20 { format!("{:.1} MB", size as f64 / (1u64 << 20) as f64) } else if size >= 1024 { format!("{:.0} KB", size as f64 / 1024.0) } else { format!("{size} BYTES") };
            let rows = [("NAME", name, AMBER), ("TYPE", kind, LILAC), ("SIZE", human, BLUE)];
            let mut y = by + 20.0;
            for (label, value, col) in rows {
                set(cr, col);
                rounded_corners(cr, bx + 10.0, y, 14.0, 30.0, [6.0, 0.0, 0.0, 6.0]);
                let _ = cr.fill();
                font(cr, face, 16.0, false);
                set(cr, DIM);
                cr.move_to(bx + 36.0, y + 21.0);
                let _ = show_m(cr, label);
                font(cr, face, 19.0, false);
                set(cr, TEXT);
                cr.move_to(bx + 140.0, y + 22.0);
                let _ = show_m(cr, &ellipsize(cr, &value, (bw - 160.0).max(80.0)));
                y += 40.0;
            }
            font(cr, face, 16.0, false);
            set(cr, DIM);
            cr.move_to(bx + 10.0, y + 30.0);
            let _ = show_m(cr, &ellipsize(cr, "THE PANEL DOES NOT SHOW THIS KIND OF FILE  ·  OPEN, SAVE OR SHARE IT", bw - 20.0));
            self.view_lines.borrow_mut().clear();
        } else if let Some(text) = &v.text {
            let eff_size = if lcars { 14.0 + (v.size - 14.0) * anim_ep } else { v.size };
            let eff_scroll = if lcars { v.scroll * anim_ep } else { v.scroll };
            let st = self.md_style(eff_size);
            let text: String = text.chars().take(300_000).collect();
            let lines = md::layout(cr, &text, bw - 22.0, &st);
            let total = md::height(&lines);
            self.view_max.set((total - bh + 20.0).max(0.0));
            let mut y = by + 6.0 - eff_scroll;
            let mut rows = Vec::with_capacity(lines.len());
            let (sa, sb) = v.sel.map(|(a, b)| (a.min(b), a.max(b))).unwrap_or((usize::MAX, 0));
            for (i, l) in lines.iter().enumerate() {
                if i >= sa && i <= sb {
                    cr.set_source_rgba(st.accent.0, st.accent.1, st.accent.2, 0.28);
                    cr.rectangle(bx, y, bw - 12.0, l.h);
                    let _ = cr.fill();
                }
                if y + l.h >= by && y <= by + bh {
                    for (lx, ly, lw, lh, u) in md::draw_line(cr, l, bx + 4.0, y, bw - 22.0, &st) {
                    self.hit(lx, ly, lw, lh, Hit::OpenUrl(u));
                }
                }
                rows.push((y, y + l.h, l.raw()));
                y += l.h;
            }
            *self.view_lines.borrow_mut() = rows;
            // where in it you are
            if total > bh && anim_ep > 0.85 {
                let frac = bh / total;
                let th = (bh * frac).max(24.0);
                let ty = by + (bh - th) * (eff_scroll / self.view_max.get().max(1.0));
                rounded(cr, bx + bw - 6.0, ty, 6.0, th, 3.0);
                set(cr, if lcars { LILAC } else { accent_light() });
                let _ = cr.fill();
            }
        }
        let _ = cr.restore();
        self.hit_clip.set(None);
    }

    /// A section of the main Hull (the LCARS grammar): one gutter inside the Fill, its own C in
    /// the colour of the button that opened it - the north arm its title (structural) and its actions (square segments
    /// a gutter apart, then a cap), the west rail its depth, the south return what it is (then a cap) - around the dark
    /// field its content takes, its west corners concave. The content's rectangle.
    #[allow(clippy::too_many_arguments)]
    fn paint_section(&self, cr: &Cr, (fx, fy, fw, fh): (f64, f64, f64, f64), col: (f64, f64, f64), title: &str, actions: &[(String, Hit, (f64, f64, f64))], what: &str) -> (f64, f64, f64, f64) {
        self.paint_section_as(cr, (fx, fy, fw, fh), false, col, title, actions, what)
    }

    /// paint_section, opened from the north arm (MENU, QA, LIVE): RULES.md section 9's north Hull - W + N + E, opening
    /// south, the content's two north corners concave, the side rails ending in caps that face south
    #[allow(clippy::too_many_arguments)]
    fn paint_section_north(&self, cr: &Cr, r: (f64, f64, f64, f64), col: (f64, f64, f64), title: &str, actions: &[(String, Hit, (f64, f64, f64))], what: &str) -> (f64, f64, f64, f64) {
        self.paint_section_as(cr, r, true, col, title, actions, what)
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_section_as(&self, cr: &Cr, (fx, fy, fw, fh): (f64, f64, f64, f64), north: bool, col: (f64, f64, f64), title: &str, actions: &[(String, Hit, (f64, f64, f64))], what: &str) -> (f64, f64, f64, f64) {
        let face = LCARS_FONT;
        let g = 7.0;
        let (sx, sy, sww, shh) = (fx + g, fy + g, fw - 2.0 * g, fh - 2.0 * g);
        let (rail, arm, ro, ri, cap) = (25.0, 30.0, 26.0, 14.0, 30.0);
        if north {
            // the Hull: the north arm with its convex outer corners, the two side rails down to their caps (a gap, then
            // a semicircle facing south), and the content's field with its north corners concave against it
            let capw = rail;
            set(cr, col);
            rounded_corners(cr, sx, sy, sww, arm + ri, [ro, ro, 0.0, 0.0]);
            let _ = cr.fill();
            for x in [sx, sx + sww - rail] {
                cr.rectangle(x, sy + arm, rail, shh - arm - capw - GUT);
                let _ = cr.fill();
                rounded_corners(cr, x, sy + shh - capw, rail, capw, [0.0, 0.0, rail / 2.0, rail / 2.0]);
                let _ = cr.fill();
            }
            set(cr, BLACK);
            rounded_corners(cr, sx + rail, sy + arm, sww - 2.0 * rail, shh - arm, [ri, ri, 0.0, 0.0]);
            let _ = cr.fill();
            // the actions centred on the arm (the north Hull is symmetric: "center the close button", 2026-12-06),
            // square, a gutter apart
            font(cr, face, 16.0, false);
            let total: f64 = actions.iter().map(|(l, _, _)| text_w(cr, l) + 30.0 + GUT).sum::<f64>() - if actions.is_empty() { 0.0 } else { GUT };
            let mut x = sx + (sww + total) / 2.0;
            for (label, hit, color) in actions {
                let bw = text_w(cr, label) + 30.0;
                x -= bw;
                set(cr, BLACK);
                cr.rectangle(x + bw, sy, GUT, arm);
                let _ = cr.fill();
                self.section_action(cr, x, sy, bw, arm, *color, label, hit.clone());
                x -= GUT;
            }
            if !actions.is_empty() {
                set(cr, BLACK);
                cr.rectangle(x, sy, GUT, arm);
                let _ = cr.fill();
            }
            font(cr, face, 20.0, false);
            set(cr, BLACK);
            cr.move_to(sx + ro + 6.0, sy + arm - 7.0);
            let _ = show_m(cr, &ellipsize(cr, title, (x - sx - ro - 18.0).max(0.0)));
            font(cr, face, 13.0, false);
            cr.move_to(sx + (rail - text_w(cr, "02")) / 2.0, sy + arm + ri + 16.0);
            let _ = show_m(cr, "02");
            // what it is: under the content, between the rails' caps (no south arm on a north Hull)
            font(cr, face, 13.0, false);
            set(cr, DIM);
            cr.move_to(sx + rail + 14.0, sy + shh - 8.0);
            let _ = show_m(cr, &ellipsize(cr, what, (sww - 2.0 * rail - 28.0).max(0.0)));
            return (sx + rail + 14.0, sy + arm + 10.0, sww - 2.0 * rail - 28.0, shh - arm - 30.0);
        }
        let end = sww - cap - GUT;
        let _ = cr.save();
        cr.translate(sx, sy);
        hull_c(cr, end, shh, rail, arm, arm, ro, ri, end);
        set(cr, col);
        let _ = cr.fill();
        pill_right(cr, sww - cap, 0.0, cap, arm);
        let _ = cr.fill();
        pill_right(cr, sww - cap, shh - arm, cap, arm);
        let _ = cr.fill();
        let _ = cr.restore();
        font(cr, face, 16.0, false);
        let mut x = sx + end;
        for (label, hit, color) in actions {
            let bw = text_w(cr, label) + 30.0;
            x -= bw;
            set(cr, BLACK);
            cr.rectangle(x + bw, sy, GUT, arm);
            let _ = cr.fill();
            self.section_action(cr, x, sy, bw, arm, *color, label, hit.clone());
            x -= GUT;
        }
        if !actions.is_empty() {
            set(cr, BLACK);
            cr.rectangle(x, sy, GUT, arm);
            let _ = cr.fill();
        }
        font(cr, face, 20.0, false);
        set(cr, BLACK);
        cr.move_to(sx + rail + ri + 6.0, sy + arm - 7.0);
        let _ = show_m(cr, &ellipsize(cr, title, (x - sx - rail - ri - 18.0).max(0.0)));
        font(cr, face, 15.0, false);
        cr.move_to(sx + rail + ri + 6.0, sy + shh - 9.0);
        let _ = show_m(cr, &ellipsize(cr, what, (sww - rail - ri - cap - 30.0).max(0.0)));
        font(cr, face, 13.0, false);
        cr.move_to(sx + (rail - text_w(cr, "02")) / 2.0, sy + arm + ri + 16.0);
        let _ = show_m(cr, "02");
        (sx + rail + 16.0, sy + arm + 10.0, sww - rail - 16.0 - 14.0, shh - 2.0 * arm - 20.0)
    }

    /// A section's action on its arm: a square segment, its label centred (a short arm: the label in the corner looked
    /// off - "center the close button", 2026-12-06), white while pressed
    #[allow(clippy::too_many_arguments)]
    fn section_action(&self, cr: &Cr, x: f64, y: f64, w: f64, h: f64, color: (f64, f64, f64), label: &str, hit: Hit) {
        cr.rectangle(x, y, w, h);
        set(cr, color);
        let _ = cr.fill();
        self.flash(cr, x, y, w, h);
        font(cr, LCARS_FONT, 16.0, false);
        set(cr, BLACK);
        let e = cr.text_extents(label).ok();
        let (tw, th) = e.map(|e| (e.x_advance(), e.height())).unwrap_or((0.0, 12.0));
        cr.move_to(x + (w - tw) / 2.0, y + (h + th) / 2.0);
        let _ = show_m(cr, label);
        self.hit(x, y, w, h, hit);
    }

    /// The QA pane: a bug report to the conversation's target - its text, its screenshots (the panel as it was is
    /// attached at once; + SCREENSHOT takes the screen; Ctrl+V pastes a picture), and the reports filed so far with
    /// their status (a click reads one). It goes to the replicated bug queue (bugs.sh), and the target is told.
    #[allow(clippy::too_many_arguments)]
    fn paint_qa(&self, cr: &Cr, fx: f64, fy: f64, fw: f64, fh: f64, t: f64) {
        let Some(q) = &self.qa else { return };
        let lcars = self.theme == Theme::Lcars;
        let face = if lcars { LCARS_FONT } else { "Sans" };
        let (mx, mw) = (fx + 28.0, fw - 56.0);
        if let Some((i, boxes, drag)) = &q.marking {
            // marking: the picture as large as fits; drag a box round what is wrong
            let mut x = mx + mw;
            font(cr, face, 16.0, false);
            for (label, hit, color) in [("CANCEL", Hit::MarkCancel, RED), ("UNDO", Hit::MarkUndo, BLUE), ("DONE", Hit::MarkDone, if boxes.is_empty() { (0.45, 0.32, 0.24) } else { ORANGE })] {
                let bw = text_w(cr, label) + 32.0;
                x -= bw;
                rounded(cr, x, fy + 14.0, bw, 32.0, 16.0);
                set(cr, color);
                let _ = cr.fill();
                self.flash_r(cr, x, fy + 14.0, bw, 32.0, [16.0; 4]);
                self.hit(x, fy + 14.0, bw, 32.0, hit);
                set(cr, BLACK);
                cr.move_to(x + 16.0, fy + 36.0);
                let _ = show_m(cr, label);
                x -= GUT;
            }
            font(cr, face, if lcars { 22.0 } else { 15.0 }, !lcars);
            set(cr, ORANGE);
            let title = format!("MARK WHAT IS WRONG  ·  DRAG A BOX  ·  {} MARKED", boxes.len());
            cr.move_to(mx, fy + 38.0);
            let _ = show_m(cr, &ellipsize(cr, &title, x - mx - 16.0));
            cr.rectangle(mx, fy + 56.0, mw, 2.0);
            let _ = cr.fill();
            let (bx, by, bw, bh) = (mx, fy + 68.0, mw, fh - 68.0 - 14.0);
            if let Some(img) = q.files.get(*i).and_then(|f| self.image_max(f, 4096)) {
                let (iw, ih) = (img.width() as f64, img.height() as f64);
                let k = (bw / iw).min(bh / ih);
                let (ox, oy) = (bx + (bw - iw * k) / 2.0, by + (bh - ih * k) / 2.0);
                self.mark_xf.set((ox, oy, k, iw, ih));
                let _ = cr.save();
                cr.translate(ox, oy);
                cr.scale(k, k);
                let _ = cr.set_source_surface(&img, 0.0, 0.0);
                let _ = cr.paint();
                let _ = cr.restore();
                for (n, b) in boxes.iter().chain(drag.iter()).enumerate() {
                    let (x0, y0, x1, y1) = (b[0].min(b[2]), b[1].min(b[3]), b[0].max(b[2]), b[1].max(b[3]));
                    cr.rectangle(ox + x0 * k, oy + y0 * k, (x1 - x0) * k, (y1 - y0) * k);
                    cr.set_source_rgba(1.0, 0.15, 0.1, 0.14);
                    let _ = cr.fill_preserve();
                    cr.set_source_rgb(1.0, 0.15, 0.1);
                    cr.set_line_width(if n < boxes.len() { 3.0 } else { 2.0 });
                    let _ = cr.stroke();
                }
            }
            return;
        }
        let to = if q.target == EVERYONE { "every agent".to_string() } else { short_name(&q.target) };
        // the controls: FILE IT, CANCEL
        let mut x = mx + mw;
        font(cr, face, 16.0, false);
        let ready = !q.text.trim().is_empty() && !q.busy;
        let label_file = if q.busy { "WORKING…" } else { "FILE IT" };
        let mut qbuttons = vec![("CANCEL", Hit::QaCancel, RED), (label_file, Hit::QaSubmit, if ready { ORANGE } else { (0.45, 0.32, 0.24) })];
        // a touch screen: the keyboard and STT for the report
        if self.has_touch() || self.osk {
            qbuttons.insert(1, ("KEYS", Hit::Keys, if self.osk { AMBER } else { LILAC }));
        }
        if !self.sttme.is_empty() {
            qbuttons.insert(1, (if self.talk.is_some() { "LISTENING" } else if self.transcribing { "HEARING" } else { "STT" }, Hit::Talk, if self.transcribing { AMBER } else { GREEN }));
        }
        // a narrow pane: smaller buttons, and no title beside them (the section's own heading says it)
        let slim = mw < 420.0;
        let pad = if slim { 12.0 } else { 32.0 };
        font(cr, face, if slim { 14.0 } else { 16.0 }, false);
        for (label, hit, color) in qbuttons {
            let bw = text_w(cr, label) + pad;
            x -= bw;
            rounded(cr, x, fy + 14.0, bw, 32.0, 16.0);
            set(cr, color);
            let _ = cr.fill();
            self.flash_r(cr, x, fy + 14.0, bw, 32.0, [16.0; 4]);
            self.hit(x, fy + 14.0, bw, 32.0, hit);
            set(cr, BLACK);
            cr.move_to(x + pad / 2.0, fy + 36.0);
            let _ = show_m(cr, label);
            x -= GUT;
        }
        font(cr, face, if lcars { 24.0 } else { 16.0 }, !lcars);
        set(cr, ORANGE);
        if !slim {
            let title = format!("FILE A BUG  ·  TO {}", if lcars { to.to_uppercase() } else { to.clone() });
            cr.move_to(mx, fy + 38.0);
            let _ = show_m(cr, &ellipsize(cr, &title, x - mx - 16.0));
        }
        cr.rectangle(mx, fy + 56.0, mw, 2.0);
        let _ = cr.fill();
        // who it goes to: every agent on the bus, the chosen one in amber
        font(cr, face, 14.0, false);
        set(cr, DIM);
        cr.move_to(mx, fy + 86.0);
        let _ = show_m(cr, "TO");
        let mut px = mx + 34.0;
        let mut py = fy + 68.0;
        for (i, t) in self.targets().iter().enumerate().filter(|(_, t)| *t != EVERYONE && !self.offline(t)) {
            let label = t.split('.').skip(3).collect::<Vec<_>>().join(".");
            let host = t.split('.').nth(2).unwrap_or("");
            let label = format!("{} · {}", if label.is_empty() { t.clone() } else { label }, host);
            let label = if lcars { label.to_uppercase() } else { label };
            font(cr, face, 14.0, false);
            let bw = text_w(cr, &label) + 28.0;
            if px + bw > mx + mw {
                px = mx + 34.0;
                py += 30.0;
            }
            let on = *t == q.target;
            rounded(cr, px, py, bw, 26.0, 13.0);
            set(cr, if on { AMBER } else { TARGET_COLORS[i % TARGET_COLORS.len()] });
            let _ = cr.fill();
            if !on {
                // the others dimmed, so the chosen one stands out
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.45);
                rounded(cr, px, py, bw, 26.0, 13.0);
                let _ = cr.fill();
            }
            self.flash_r(cr, px, py, bw, 26.0, [13.0; 4]);
            self.hit(px, py, bw, 26.0, Hit::QaTarget(t.clone()));
            set(cr, BLACK);
            cr.move_to(px + 14.0, py + 18.0);
            let _ = show_m(cr, &label);
            px += bw + GUT;
        }
        // the report's text
        let ty = py + 40.0;
        font(cr, body(), 15.0, false);
        let rows = edit_rows(cr, &q.text, mw - 36.0);
        let qc = q.caret.min(q.text.len());
        let at = rows.iter().position(|(a, b)| *a <= qc && qc <= *b).unwrap_or(rows.len().saturating_sub(1));
        let first = if rows.len() <= 8 { 0 } else { at.saturating_sub(7).min(rows.len() - 8) };
        let shown: Vec<(usize, usize)> = rows.into_iter().skip(first).take(8).collect();
        let th = (shown.len() as f64 * 21.0 + 24.0).max(96.0);
        rounded(cr, mx, ty, mw, th, 16.0);
        set(cr, SURFACE2);
        let _ = cr.fill_preserve();
        set(cr, ORANGE);
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        self.hit(mx, ty, mw, th, Hit::QaText);
        // where each character of the report begins, for a click to find
        let mut places = vec![];
        for (n, (a, b)) in shown.iter().enumerate() {
            font(cr, body(), 15.0, false);
            let row = &q.text[*a..*b];
            let ends = row.char_indices().map(|(i, c)| i + c.len_utf8());
            let bounds = std::iter::once(0).chain(ends).map(|end| (a + end, mx + 18.0 + text_w(cr, &row[..end]))).collect();
            let top = ty + 26.0 + n as f64 * 21.0 - 16.0;
            places.push((top, top + 21.0, bounds));
        }
        *self.qa_rows.borrow_mut() = places;
        if q.text.is_empty() {
            font(cr, face, 15.0, false);
            set(cr, DIM);
            cr.move_to(mx + 18.0, ty + 28.0);
            let _ = show_m(cr, &ellipsize(cr, "WHAT IS WRONG  ·  ENTER NEW LINE  ·  CTRL+ENTER FILES IT  ·  CTRL+V PASTES A PICTURE  ·  ESC CANCELS", mw - 36.0));
        } else {
            font(cr, body(), 15.0, false);
            let mut ly = ty + 26.0;
            for (a, b) in &shown {
                let row = &q.text[*a..*b];
                set(cr, TEXT);
                cr.move_to(mx + 18.0, ly);
                let _ = show_m(cr, row);
                if *a <= qc && qc <= *b {
                    set(cr, ORANGE);
                    cr.rectangle(mx + 18.0 + text_w(cr, &row[..qc - a]), ly - 15.0, 2.0, 19.0);
                    let _ = cr.fill();
                }
                ly += 21.0;
            }
        }
        // the screenshots and files
        let ay = ty + th + 16.0;
        font(cr, face, 15.0, false);
        set(cr, DIM);
        cr.move_to(mx, ay + 14.0);
        let _ = show_m(cr, "ATTACHED");
        let mut x = mx;
        let row_y = ay + 24.0;
        for (i, f) in q.files.iter().enumerate() {
            let (tw, th2) = (132.0, 84.0);
            // (room kept for the SCREENSHOT button where there is one)
            if x + tw > mx + mw - if cfg!(api_bus) { 0.0 } else { 170.0 } {
                break;
            }
            rounded(cr, x, row_y, tw, th2, 8.0);
            set(cr, SURFACE2);
            let _ = cr.fill();
            if is_image(f) {
                self.hit(x, row_y, tw, th2, Hit::QaMark(i));
                let (dw, dh) = (self.image_w(f, tw - 8.0, th2 - 8.0), self.image_h(f, tw - 8.0, th2 - 8.0));
                self.draw_image(cr, f, x + (tw - dw) / 2.0, row_y + (th2 - dh) / 2.0, tw - 8.0, th2 - 8.0);
            } else {
                font(cr, face, 13.0, false);
                set(cr, AMBER);
                let name = f.file_name().map(|n| n.to_string_lossy().to_uppercase()).unwrap_or_default();
                cr.move_to(x + 8.0, row_y + 46.0);
                let _ = show_m(cr, &ellipsize(cr, &name, tw - 16.0));
            }
            // its remove button
            rounded(cr, x + tw - 26.0, row_y + 4.0, 22.0, 22.0, 11.0);
            set(cr, RED);
            let _ = cr.fill();
            self.hit(x + tw - 26.0, row_y + 4.0, 22.0, 22.0, Hit::QaRemove(i));
            font(cr, face, 14.0, false);
            set(cr, BLACK);
            cr.move_to(x + tw - 19.0, row_y + 20.0);
            let _ = show_m(cr, "X");
            x += tw + GUT;
        }
        if !cfg!(api_bus) {
            let sb = "+ SCREENSHOT";
            font(cr, face, 15.0, false);
            let sw = text_w(cr, sb) + 32.0;
            rounded(cr, mx + mw - sw, row_y + 26.0, sw, 32.0, 16.0);
            set(cr, if q.busy { DIM } else { BLUE });
            let _ = cr.fill();
            self.flash_r(cr, mx + mw - sw, row_y + 26.0, sw, 32.0, [16.0; 4]);
            self.hit(mx + mw - sw, row_y + 26.0, sw, 32.0, Hit::QaScreen);
            set(cr, BLACK);
            cr.move_to(mx + mw - sw + 16.0, row_y + 48.0);
            let _ = show_m(cr, sb);
        }
        // the reports filed so far
        let ly = row_y + 84.0 + 26.0;
        font(cr, face, 15.0, false);
        set(cr, DIM);
        cr.move_to(mx, ly);
        let _ = show_m(cr, &format!("FILED TO {}", to.to_uppercase()));
        set(cr, SURFACE2);
        cr.rectangle(mx, ly + 8.0, mw, 1.0);
        let _ = cr.fill();
        let mut y = ly + 16.0;
        match &q.bugs {
            None => {
                set(cr, DIM);
                cr.move_to(mx, y + 20.0);
                let _ = show_m(cr, "READING…");
            }
            Some(v) if v.is_empty() => {
                set(cr, DIM);
                cr.move_to(mx, y + 20.0);
                let _ = show_m(cr, "NONE YET");
            }
            Some(v) => {
                for b in v.iter().rev() {
                    if y + 30.0 > fy + fh - 10.0 {
                        break;
                    }
                    let st = b["status"].as_str().unwrap_or("open");
                    let id = b["id"].as_str().unwrap_or("").to_string();
                    let first = b["text"].as_str().unwrap_or("").lines().next().unwrap_or("").to_string();
                    let color = match st {
                        "tracking" => BLUE,
                        "question" => ROSE,
                        "done" => GREEN,
                        _ => AMBER,
                    };
                    self.hit(mx, y, mw, 28.0, Hit::QaBug(id.clone()));
                    font(cr, face, 14.0, false);
                    let sl = st.to_uppercase();
                    let pw = if slim { 76.0 } else { 96.0 };
                    rounded(cr, mx, y + 3.0, pw, 22.0, 11.0);
                    set(cr, color);
                    let _ = cr.fill();
                    set(cr, BLACK);
                    cr.move_to(mx + (pw - text_w(cr, &sl)) / 2.0, y + 19.0);
                    let _ = show_m(cr, &sl);
                    font(cr, body(), 14.0, false);
                    set(cr, TEXT);
                    cr.move_to(mx + pw + 14.0, y + 19.0);
                    let _ = show_m(cr, &ellipsize(cr, &first, mw - pw - if slim { 14.0 } else { 200.0 }));
                    // (a narrow pane: what is wrong matters more than the report's number)
                    if !slim {
                        font(cr, body(), 11.0, false);
                        set(cr, DIM);
                        cr.move_to(mx + mw - text_w(cr, &id), y + 19.0);
                        let _ = show_m(cr, &id);
                    }
                    y += 30.0;
                }
            }
        }
        if t < 0.68 {
            let r = (t / 0.68).clamp(0.0, 1.0);
            let b = if r < 0.55 { 0.58 + 0.54 * ease_out(r / 0.55) } else { 1.12 - 0.12 * ease_out((r - 0.55) / 0.45) };
            if b < 1.0 {
                cr.set_source_rgba(0.0, 0.0, 0.0, 1.0 - b);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, (b - 1.0) * 0.5);
            }
            cr.rectangle(fx, fy, fw, fh);
            let _ = cr.fill();
        }
    }

    /// The width a picture takes drawn to fit (mw, mh).
    fn image_w(&self, p: &PathBuf, mw: f64, mh: f64) -> f64 {
        self.image(p).map(|i| i.width() as f64 * (mw / i.width() as f64).min(mh / i.height() as f64).min(1.0)).unwrap_or(0.0)
    }

    /// A square Hull button: its colour, its label at its bottom right, white while pressed.
    #[allow(clippy::too_many_arguments)]
    fn segment(&self, cr: &Cr, x: f64, y: f64, w: f64, h: f64, color: (f64, f64, f64), label: &str, size: f64, hit: Hit) {
        cr.rectangle(x, y, w, h);
        set(cr, color);
        let _ = cr.fill();
        self.flash(cr, x, y, w, h);
        font(cr, LCARS_FONT, size, false);
        set(cr, BLACK);
        // as far from the east edge as the baseline is from the south one
        cr.move_to(x + w - LABEL_PAD - text_w(cr, label), y + h - LABEL_PAD);
        let _ = show_m(cr, label);
        self.hit(x, y, w, h, hit);
    }

    /// White while pressed, with a glow round it (LCARS's press: no lasting "selected" look); fading once let go.
    fn flash(&self, cr: &Cr, x: f64, y: f64, w: f64, h: f64) {
        self.flash_r(cr, x, y, w, h, [0.0; 4]);
    }

    /// The press flash in the button's own shape (its corners' radii: a rounded button stays rounded when lit)
    fn flash_r(&self, cr: &Cr, x: f64, y: f64, w: f64, h: f64, radii: [f64; 4]) {
        if let Some(((px, py, pw, ph), t)) = self.pressed {
            let near = |a: f64, b: f64| (a - b).abs() < 0.5;
            if near(px, x) && near(py, y) && near(pw, w) && near(ph, h) {
                let a = if self.held { 1.0 } else { 1.0 - ease_out((t.elapsed().as_secs_f64() / 0.26).min(1.0)) };
                if a <= 0.0 {
                    return;
                }
                // the glow: soft white rings outside the button
                for k in 1..=4 {
                    let g = k as f64 * 2.5;
                    rounded(cr, x - g, y - g, w + 2.0 * g, h + 2.0 * g, (h / 2.0).min(10.0) + g);
                    cr.set_source_rgba(1.0, 1.0, 1.0, 0.10 * a / k as f64);
                    let _ = cr.fill();
                }
                cr.set_source_rgba(1.0, 1.0, 1.0, 0.95 * a);
                rounded_corners(cr, x, y, w, h, radii);
                let _ = cr.fill();
            }
        }
    }

    /// The colour a sender's messages carry: its target colour, lilac for the rest.
    fn color_of(&self, from: &str) -> (f64, f64, f64) {
        self.targets().iter().position(|t| t == from).map(|i| TARGET_COLORS[i % TARGET_COLORS.len()]).unwrap_or(if from.starts_with("panel.") { AMBER } else { LILAC })
    }

    /// The menu: the theme and the scale, and closing the panel (both themes).
    fn paint_menu(&self, cr: &Cr, w: f64) {
        let lcars = self.theme == Theme::Lcars;
        let face = if lcars { LCARS_FONT } else { "Sans" };
        let (mw, row) = (230.0, 32.0);
        let items: Vec<(String, Hit, bool)> = vec![
            ("THEME: LCARS".into(), Hit::SetTheme(Theme::Lcars), self.theme == Theme::Lcars),
            ("THEME: DARK".into(), Hit::SetTheme(Theme::Dark), self.theme == Theme::Dark),
        ]
        .into_iter()
        // (this theme's drop-down has room for the coarse steps)
        .chain(ZOOMS.iter().filter(|z| (**z * 4.0).fract() == 0.0).map(|z| (format!("SCALE {}%", (z * 100.0).round()), Hit::SetZoom(*z), (self.zoom - z).abs() < 0.01)))
        .chain(std::iter::once((if self.pinned { "UNPIN: AN OVERLAY".to_string() } else { "PIN AS A WINDOW".to_string() }, Hit::Pin, self.pinned)))
        .chain(std::iter::once((if self.full { "EXIT FULL SCREEN".to_string() } else { "FULL SCREEN (F11)".to_string() }, Hit::Full, self.full)))
        .chain([
            (if HIDE_OFFLINE.load(Ordering::Relaxed) { format!("HIDE OFFLINE > {}D: ON", OFFLINE_DAYS.load(Ordering::Relaxed)) } else { "HIDE OFFLINE: OFF".into() }, Hit::HideOffline(!HIDE_OFFLINE.load(Ordering::Relaxed)), HIDE_OFFLINE.load(Ordering::Relaxed)),
            ("OFFLINE DAYS  -".to_string(), Hit::OfflineDays(offline_days_step(false)), false),
            (format!("OFFLINE DAYS  + ({}D)", OFFLINE_DAYS.load(Ordering::Relaxed)), Hit::OfflineDays(offline_days_step(true)), false),
            ("INBOX KEPT  -".to_string(), Hit::KeepDays(keep_days_step(false)), false),
            (format!("INBOX KEPT  + ({}D)", keep_days()), Hit::KeepDays(keep_days_step(true)), false),
        ])
        .chain([("VOICE SLOWER".to_string(), Hit::VoiceSpeed(voice_speed_step(false)), false), (format!("VOICE FASTER ({}%)", VOICE_SPEED.load(Ordering::Relaxed)), Hit::VoiceSpeed(voice_speed_step(true)), false)])
        .chain([("VOICE QUIETER".to_string(), Hit::VoiceVol(voice_vol_step(false)), false), (format!("VOICE LOUDER ({}%)", VOICE_VOL.load(Ordering::Relaxed)), Hit::VoiceVol(voice_vol_step(true)), false)])
        .chain([("VOLUME  -".to_string(), Hit::SfxVol(sfx_step(false)), false), (format!("VOLUME  + ({}%)", SFX_VOL.load(Ordering::Relaxed)), Hit::SfxVol(sfx_step(true)), false)])
        // (STORAGE: what all of it takes, the database's part; the LCARS menu has each)
        .chain(std::iter::once((
            match &self.usage {
                Some(u) => format!("STORAGE {} (DATABASE {})", store::human(u.db + u.parts.iter().map(|p| p.1).sum::<u64>()), store::human(u.db)),
                None => "STORAGE: MEASURING…".to_string(),
            },
            Hit::Storage,
            false,
        )))
        .chain(std::iter::once(("CLOSE PANEL".to_string(), Hit::Close, false)))
        .collect();
        let (x, y0) = (w - 18.0 - mw, 58.0);
        let mh = items.len() as f64 * row + 38.0;
        rounded(cr, x, y0, mw, mh, if lcars { 14.0 } else { 10.0 });
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.97);
        let _ = cr.fill_preserve();
        if lcars { set(cr, BLUE) } else { cr.set_source_rgba(accent().0, accent().1, accent().2, 0.8) }
        cr.set_line_width(2.0);
        let _ = cr.stroke();
        for (i, (label, hit, on)) in items.into_iter().enumerate() {
            let y = y0 + 8.0 + i as f64 * row;
            self.hit(x + 6.0, y, mw - 12.0, row - 4.0, hit);
            if lcars {
                rounded(cr, x + 8.0, y + 2.0, mw - 16.0, row - 6.0, (row - 6.0) / 2.0);
                set(cr, if on { AMBER } else if i % 2 == 0 { LILAC } else { BLUE });
                let _ = cr.fill();
                cr.set_source_rgb(0.0, 0.0, 0.0);
            } else {
                if on {
                    rounded(cr, x + 8.0, y + 2.0, mw - 16.0, row - 6.0, 6.0);
                    cr.set_source_rgba(accent().0, accent().1, accent().2, 0.35);
                    let _ = cr.fill();
                }
                cr.set_source_rgb(0.92, 0.94, 0.98);
            }
            font(cr, face, if lcars { 17.0 } else { 13.0 }, false);
            let label = if lcars { label } else { title_case(&label) };
            cr.move_to(x + 22.0, y + row - 12.0);
            let _ = show_m(cr, &label);
        }
        font(cr, face, 12.0, false);
        set(cr, DIM);
        cr.move_to(x + 22.0, y0 + mh - 12.0);
        let _ = show_m(cr, &format!("Version {VERSION}"));
    }

    /// The targets: everyone, then the agents, then the other panels at the bottom (never this one). Among each, those
    /// on the bus now first, then whoever there is history with who is gone: kept, in gray, so the conversation can
    /// still be read (not before the bus was first read: everyone would look gone).
    fn targets(&self) -> Vec<String> {
        let hide_old = HIDE_OFFLINE.load(Ordering::Relaxed);
        let cutoff = now_secs() as i64 - (OFFLINE_DAYS.load(Ordering::Relaxed) as i64 * 86400);
        let matches_node = |name: &str| -> bool {
            let Some(ref nf) = self.node_filter else { return true };
            let nf_base = nf.trim_end_matches("-1");
            if let Some(a) = self.snap.agents.iter().find(|a| a.name == name) {
                let an = a.node.trim_start_matches("rabbit@");
                if an.eq_ignore_ascii_case(nf) || an.trim_end_matches("-1").eq_ignore_ascii_case(nf_base) {
                    return true;
                }
            }
            if let Some(host) = name.strip_prefix("panel.") {
                return host.eq_ignore_ascii_case(nf) || host.eq_ignore_ascii_case(nf_base);
            }
            if let Some(host) = name.split('.').nth(2) {
                return host.eq_ignore_ascii_case(nf) || host.eq_ignore_ascii_case(nf_base);
            }
            false
        };
        let online = |panel: bool| {
            self.snap
                .agents
                .iter()
                .map(|a| &a.name)
                .filter(move |n| **n != self.me && if panel { is_panel(n) } else { n.starts_with("agent.") } && matches_node(n))
        };
        let mut last_ts: std::collections::HashMap<&String, i64> = std::collections::HashMap::new();
        for e in &self.msgs {
            let peer = if e.from == self.me { &e.to } else { &e.from };
            let ent = last_ts.entry(peer).or_insert(i64::MIN);
            if e.ts > *ent {
                *ent = e.ts;
            }
        }
        let gone: std::collections::BTreeSet<&String> = if self.snap == Snapshot::default() {
            Default::default()
        } else {
            last_ts
                .iter()
                .filter(|(n, ts)| {
                    ***n != self.me
                        && ((n.starts_with("agent.") && n.split('.').count() >= 4) || is_panel(n))
                        && !n.contains(['*', '#'])
                        && !self.snap.agents.iter().any(|a| a.name == ***n)
                        && (!hide_old || **ts >= cutoff)
                        && matches_node(n)
                })
                .map(|(n, _)| *n)
                .collect()
        };
        let mut t = vec![EVERYONE.to_string()];
        for panel in [false, true] {
            t.extend(online(panel).cloned());
            t.extend(gone.iter().filter(|n| is_panel(n) == panel).map(|n| n.to_string()));
        }
        t
    }

    /// A target listed for its history only: not on the bus now
    fn offline(&self, t: &str) -> bool {
        t != EVERYONE && !self.snap.agents.iter().any(|a| a.name == t)
    }

    /// The colour a target lends the hull when selected
    fn target_color(&self, i: usize) -> (f64, f64, f64) {
        if self.targets().get(i).is_some_and(|t| self.offline(t)) { IDLE_C } else { TARGET_COLORS[i % TARGET_COLORS.len()] }
    }

    /// The list of targets changes under `change` (agents come and go): the one selected stays selected
    fn keep_selection(&mut self, change: impl FnOnce(&mut Self)) {
        let chat = self.chat();
        change(self);
        let targets = self.targets();
        self.selected = targets.iter().position(|t| *t == chat).unwrap_or_else(|| self.selected.min(targets.len() - 1));
    }

    fn send(&mut self) {
        // MODIFY open under a program: what is typed is the change asked for (Enter, SEND, the keyboard's own Enter)
        if self.prog_modifying() {
            return self.prog_modify_send();
        }
        if self.naming.is_some() {
            return self.finish_naming();
        }
        let text = self.input.trim().to_string();
        // the panel's own commands (not sent): /name NAME
        if let Some(n) = text.strip_prefix("/name") {
            let n = n.trim().to_string();
            save_name(&n);
            self.user_name = n.clone();
            self.status = if n.is_empty() { "your name is cleared (shown as you)".into() } else { format!("your name is {n}") };
            self.input.clear();
            self.caret = 0;
            return;
        }
        // nobody there to get it: what is typed (and attached) stays
        let to = self.chat();
        if self.offline(&to) && (!text.is_empty() || self.attach.is_some()) {
            play(Snd::Denied);
            self.status = format!("not sent: {} is offline", short_name(&to));
            return;
        }
        let attach = self.attach.take();
        let space = current_space();
        if text.is_empty() && attach.is_none() {
            // nothing typed: SEND resends what did not go in this conversation
            let again: Vec<u64> = self.outbox.iter().filter(|o| o.failed.is_some() && o.space == space && o.target == to).map(|o| o.id).collect();
            if !again.is_empty() {
                self.status = format!("sending again ({})…", again.len());
                for id in again {
                    if let Some(o) = self.outbox.iter_mut().find(|o| o.id == id) {
                        o.failed = None;
                        let o = o.clone();
                        self.dispatch(o);
                    }
                }
                save_outbox(&self.outbox);
            }
            return;
        }
        let targets = self.targets();
        let target = targets.get(self.selected).cloned().unwrap_or_else(|| EVERYONE.into());
        let from = if self.me.is_empty() { format!("user.{}", host_label()) } else { self.me.clone() };
        let id = self.outbox.iter().map(|o| o.id).max().unwrap_or(0) + 1;
        swipe::learn([text.as_str()]);
        let text = if ANSWER_ALL.load(Ordering::Relaxed) && !text.is_empty() && !target.starts_with("panel.") { text + ANSWER_ALL_NOTE } else { text };
        let o = Outgoing { id, ts: now_secs() as i64, space, target: target.clone(), from, text, attach, failed: None };
        // kept (on screen and on disk) before it goes: never lost between the line and the bus
        self.outbox.push(o.clone());
        save_outbox(&self.outbox);
        self.status = format!("sending to {target}…");
        self.input.clear();
        self.caret = 0;
        self.to_newest();
        self.dispatch(o);
    }

    /// Something in this conversation did not go: SEND (nothing typed) sends it again
    fn resendable(&self) -> bool {
        let (sp, to) = (current_space(), self.chat());
        self.outbox.iter().any(|o| o.failed.is_some() && o.space == sp && o.target == to)
    }

    /// An outbox message onto the bus; the answer comes back as Msg::Delivered
    fn dispatch(&self, o: Outgoing) {
        let tx = self.tx.clone();
        spawn(move || {
            let Outgoing { id, space, target, from, text, attach, .. } = o;
            // the file first (an agent reads the picture, then what is said about it), then the text
            let mut out = Ok(std::process::Output { status: std::process::ExitStatus::default(), stdout: vec![], stderr: vec![] });
            if let Some(f) = &attach {
                out = publish(&space, &target, f.as_os_str(), &from);
            }
            if !text.is_empty() && out.as_ref().is_ok_and(|o| o.status.success()) {
                out = publish(&space, &target, std::ffi::OsStr::new(&text), &from);
            }
            if out.as_ref().is_ok_and(|o| o.status.success()) && !from.is_empty() {
                let log = inbox_dir(&space).join(format!("{from}.jsonl"));
                let ts = now_secs() as i64;
                let mut lines = String::new();
                if let Some(f) = &attach {
                    let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    lines += &format!("{}\n", serde_json::json!({"ts": ts, "from": from, "kind": format!("file:{name}"), "to": target, "file": f, "body": format!("(file {name})")}));
                }
                if !text.is_empty() {
                    lines += &format!("{}\n", serde_json::json!({"ts": ts, "from": from, "kind": "text", "to": target, "body": text}));
                }
                use std::io::Write;
                if let Ok(mut fh) = fs::OpenOptions::new().create(true).append(true).open(&log) {
                    let _ = fh.write_all(lines.as_bytes());
                }
            }
            let r = match out {
                Ok(o) => {
                    let said = String::from_utf8_lossy(if o.status.success() { &o.stdout } else { &o.stderr }).trim().replace('\n', "; ");
                    if o.status.success() { Ok(said) } else { Err(if said.is_empty() { "the bus refused it".into() } else { said }) }
                }
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(Msg::Delivered(id, r));
        });
    }

    /// The conversation a message belongs to: with the agent who sent it, or the one it was sent to; "everyone" for
    /// broadcasts and for agents no longer on the bus.
    fn chat_of(&self, e: &Entry, targets: &[String]) -> String {
        let other = if e.from == self.me { &e.to } else { &e.from };
        if targets.iter().any(|t| t == other) { other.clone() } else { EVERYONE.to_string() }
    }

    /// The conversation shown: the selected target's.
    fn chat(&self) -> String {
        self.targets().get(self.selected).cloned().unwrap_or_else(|| EVERYONE.into())
    }

    /// Messages in a conversation after it was last read.
    fn unread(&self, chat: &str, targets: &[String]) -> usize {
        let upto = self.seen.get(chat).copied().unwrap_or(self.started);
        self.msgs.iter().filter(|e| e.from != self.me && e.ts > upto && self.chat_of(e, targets) == chat).count()
    }

    /// What the message list shows: the selected target's conversation, or (LIVE) everything going by.
    fn cards(&self) -> Vec<Card> {
        let targets = self.targets();
        let chat = self.chat();
        let mine: Vec<Entry>;
        let list = if self.live {
            &self.traffic
        } else {
            mine = self.msgs.iter().filter(|e| self.chat_of(e, &targets) == chat).cloned().collect();
            &mine
        };
        // SEARCH: only the messages with what is looked for (in what they say, who sent them, or their file's name)
        let want = self.search.as_ref().map(|(t, _)| t.trim().to_lowercase()).filter(|t| !t.is_empty());
        list.iter()
            .filter(|e| {
                want.as_ref().is_none_or(|w| {
                    e.body.to_lowercase().contains(w) || short_name(&e.from).to_lowercase().contains(w) || e.file.as_ref().is_some_and(|f| f.to_string_lossy().to_lowercase().contains(w))
                })
            })
            .map(|e| Card {
                time: clock(e.ts),
                title: if e.from == self.me {
                    format!("{}  →  {}", if self.user_name.is_empty() { "you" } else { &self.user_name }, short_to(&e.to))
                } else if self.live {
                    format!("{}  →  {}", short_name(&e.from), short_to(&e.to))
                } else {
                    short_name(&e.from)
                },
                body: if e.image().is_some() && e.body.starts_with("(file ") { String::new() } else { e.body.clone() },
                from: e.from.clone(),
                image: e.image().cloned(),
                file: e.file.clone(),
                mine: e.from == self.me,
            })
            .chain(
                // the outbox, last (over the line): on its way, or not sent and waiting for SEND
                self.outbox.iter().filter(|o| o.space == current_space() && (self.live || o.target == chat)).map(|o| Card {
                    time: if o.failed.is_some() { "NOT SENT".into() } else { "SENDING…".into() },
                    title: format!("{}  →  {}", if self.user_name.is_empty() { "you" } else { &self.user_name }, short_to(&o.target)),
                    body: match &o.failed {
                        Some(why) => format!("{}\n\n*not sent: {} · RESEND sends it again, DISCARD takes it away*", o.text, why.replace('*', "")),
                        None => o.text.clone(),
                    },
                    from: o.from.clone(),
                    image: o.attach.clone().filter(|f| is_image(f)),
                    file: o.attach.clone(),
                    mine: true,
                }),
            )
            .collect()
    }

    /// The panel's inbox name in a space
    fn me_of(&self, space: &str) -> &str {
        self.me_by_space.get(space).map(String::as_str).unwrap_or("")
    }

    /// The label of the view of this panel's own inbox: its address (PANEL.LAPTOP), or TO ME before it has one
    /// ATTACH shows where a file can go with the message: the line to a conversation (not while naming an inbox, or
    /// in the viewer, whose line is a program's change request). Every agent takes a file (it gets the file's path).
    fn can_attach(&self) -> bool {
        self.naming.is_none() && self.viewer.is_none()
    }

    /// ATTACH: the phone's own file picker; elsewhere the panel's file browser, an interrupt over the messages
    fn start_attach(&mut self) {
        #[cfg(droid)]
        {
            android::pick_attach();
        }
        #[cfg(not(droid))]
        {
            let start = BROWSE_LAST.lock().unwrap().clone().filter(|d| d.is_dir()).or_else(|| browse_places().first().map(|(_, p)| p.clone())).unwrap_or_else(home);
            self.browse = Some(Browse::open(start));
            self.menu_scroll = 0.0;
            self.menu_open = false;
            self.menu_t = Some(std::time::Instant::now());
        }
        self.needs_redraw = true;
    }

    fn browse_to(&mut self, dir: PathBuf) {
        self.browse = Some(Browse::open(dir));
        self.menu_scroll = 0.0;
        self.needs_redraw = true;
    }

    fn close_browse(&mut self) {
        self.saving = None;
        if self.browse.take().is_some() {
            self.menu_t = Some(std::time::Instant::now());
        }
        self.needs_redraw = true;
    }

    /// A file for the message being written: it goes with it when SEND is pressed
    pub(crate) fn attach_file(&mut self, path: PathBuf) {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        self.attach = Some(path);
        self.status = format!("{name} is attached");
        self.focused = true;
        self.needs_redraw = true;
    }

    /// A narrow pane's SEND TO (the rail's targets, one a row) or OPT (the north arm's actions), as a section over the
    /// Fill: a choice closes it
    fn paint_pick(&self, cr: &Cr, whole: (f64, f64, f64, f64)) {
        let Some(k) = self.pick else { return };
        let face = LCARS_FONT;
        let chrome = self.chrome_now();
        let targets = self.targets();
        // (label, second line, colour, hit, unread)
        let mut rows: Vec<(String, String, (f64, f64, f64), Hit, usize)> = vec![];
        if k == 0 {
            for (i, t) in targets.iter().enumerate() {
                let (l1, l2) = if t == EVERYONE { ("EVERYONE".to_string(), "ALL INBOXES".to_string()) } else { rail_lines(t) };
                let off = self.offline(t);
                let l2 = if off { format!("OFFLINE · {l2}") } else { l2 };
                let color = if i == self.selected && !self.live { chrome } else if off { IDLE_C } else { TARGET_COLORS[i % TARGET_COLORS.len()] };
                let un = if i == self.selected && !self.live { 0 } else { self.unread(t, &targets) };
                rows.push((l1, l2, color, Hit::Target(i), un));
            }
        } else {
            if self.update_ready {
                rows.push(("UPDATE".into(), "A NEW BUILD IS READY: RESTART INTO IT".into(), ORANGE, Hit::Update, 0));
            }
            rows.push(("QA".into(), "A BUG REPORT, WITH A PICTURE OF THE PANEL".into(), ORANGE, Hit::Qa, 0));
            if !cfg!(droid) {
                rows.push((if self.full { "EXIT FULL" } else { "FULL" }.into(), "THE WHOLE SCREEN".into(), ROSE, Hit::Full, 0));
            }
            if self.has_overlay() {
                rows.push((if self.pinned { "UNPIN" } else { "PIN" }.into(), if self.pinned { "AN OVERLAY AGAIN" } else { "A WINDOW THAT STAYS" }.into(), ROSE, Hit::Pin, 0));
            }
            rows.push(("MENU".into(), "SETTINGS".into(), BLUE, Hit::Menu, 0));
        }
        let (title, col, foot) = if k == 0 { ("SEND TO  ·  WHOM TO TALK TO", BLUE, "A CHOICE SHOWS ITS CONVERSATION  ·  ESC RETURNS") } else { ("OPTIONS", BLUE, "ESC RETURNS TO THE MESSAGES") };
        let (cx, cy, cw, ch) = self.paint_section_north(cr, whole, col, title, &[("CLOSE".to_string(), Hit::Pick(k), RED)], foot);
        let bh = 56.0;
        let total = rows.len() as f64 * (bh + GUT);
        self.menu_max.set((total - ch).max(0.0));
        let scroll = self.menu_scroll.clamp(0.0, self.menu_max.get());
        let _ = cr.save();
        cr.rectangle(cx, cy, cw, ch);
        cr.clip();
        self.hit_clip.set(Some((cx, cy, cw, ch)));
        let mut y = cy - scroll;
        for (l1, l2, color, hit, un) in rows {
            if y + bh >= cy && y <= cy + ch {
                // a row as the rail's buttons are: square, the names to the east; a count, black, at the west end
                rounded_corners(cr, cx, y, cw, bh, [bh / 2.0, 0.0, 0.0, bh / 2.0]);
                set(cr, color);
                let _ = cr.fill();
                self.flash(cr, cx, y, cw, bh);
                self.hit(cx, y, cw, bh, hit);
                let mut taken = 0.0;
                if un > 0 {
                    font(cr, face, 18.0, false);
                    let l = un.to_string();
                    let w = text_w(cr, &l) + 22.0;
                    set(cr, BLACK);
                    cr.rectangle(cx + bh / 2.0, y, w, bh);
                    let _ = cr.fill();
                    set(cr, color);
                    cr.move_to(cx + bh / 2.0 + (w - text_w(cr, &l)) / 2.0, y + 34.0);
                    let _ = show_m(cr, &l);
                    taken = w + bh / 2.0;
                }
                set(cr, BLACK);
                font(cr, face, 21.0, false);
                let a = ellipsize(cr, &l1, cw - 30.0 - taken);
                cr.move_to(cx + cw - 14.0 - text_w(cr, &a), y + 27.0);
                let _ = show_m(cr, &a);
                font(cr, face, 13.0, false);
                let b = ellipsize(cr, &l2, cw - 30.0 - taken);
                cr.move_to(cx + cw - 14.0 - text_w(cr, &b), y + 46.0);
                let _ = show_m(cr, &b);
            }
            y += bh + GUT;
        }
        let _ = cr.restore();
        self.hit_clip.set(None);
    }

    /// The file browser (ATTACH): a section in ATTACH's colour over the whole Fill - the places along the top, the
    /// folder shown (UP beside it), then its entries: folders (blue) open, files (pictures green, shown small) attach
    fn paint_browse(&self, cr: &Cr, whole: (f64, f64, f64, f64)) {
        let Some(b) = &self.browse else { return };
        let face = LCARS_FONT;
        let to = short_name(&self.chat()).to_uppercase();
        let (title, foot) = if self.saving.is_some() {
            ("SAVE A FILE  ·  WHERE IT GOES".to_string(), "SAVE PUTS IT IN THE FOLDER SHOWN  ·  ENTER SAVES  ·  ESC CANCELS")
        } else {
            (format!("ATTACH A FILE  ·  TO {to}"), "A FILE CHOSEN GOES WITH THE MESSAGE  ·  BACKSPACE GOES UP  ·  ESC CANCELS")
        };
        let (cx, cy, cw, ch) = self.paint_section_north(cr, whole, BLUE, &title, &[("CLOSE".to_string(), Hit::BrowseClose, RED)], foot);
        let pill = |cr: &Cr, x: f64, y: f64, w: f64, h: f64, color: (f64, f64, f64), hit: Hit| {
            rounded(cr, x, y, w, h, h / 2.0);
            set(cr, color);
            let _ = cr.fill();
            self.flash_r(cr, x, y, w, h, [h / 2.0; 4]);
            self.hit(x, y, w, h, hit);
        };
        // the places, wrapping
        let narrow = cw < 420.0;
        let mut x = cx;
        let mut y = cy + 6.0;
        font(cr, face, if narrow { 14.0 } else { 16.0 }, false);
        for (label, dir) in browse_places() {
            let w = text_w(cr, label) + if narrow { 22.0 } else { 36.0 };
            if x + w > cx + cw && x > cx {
                x = cx;
                y += 42.0;
            }
            pill(cr, x, y, w, 34.0, if dir == b.dir { AMBER } else { LILAC }, Hit::BrowseTo(dir.clone()));
            set(cr, BLACK);
            cr.move_to(x + (w - text_w(cr, label)) / 2.0, y + 23.0);
            let _ = show_m(cr, label);
            x += w + GUT;
        }
        y += 46.0;
        // the folder, UP beside it
        let up_w = 70.0;
        let has_up = b.dir.parent().is_some();
        if has_up {
            pill(cr, cx, y, up_w, 34.0, BLUE, Hit::BrowseUp);
            set(cr, BLACK);
            cr.move_to(cx + (up_w - text_w(cr, "UP")) / 2.0, y + 24.0);
            let _ = show_m(cr, "UP");
        }
        let px = if has_up { cx + up_w + 14.0 } else { cx };
        font(cr, "Monospace", 14.0, false);
        set(cr, TEXT);
        let shown = b.dir.to_string_lossy().replace(&home().to_string_lossy().to_string(), "~");
        // (a long path keeps its end: the folder you are in)
        let avail = cx + cw - px;
        let mut shown_t = shown.clone();
        while text_w(cr, &shown_t) > avail && shown_t.chars().count() > 4 {
            shown_t = format!("…{}", shown_t.chars().skip(2).collect::<String>());
        }
        cr.move_to(px, y + 23.0);
        let _ = show_m(cr, &shown_t);
        y += 46.0;
        // SAVE: the name it is to have (the chat's kind of box, the keys in it), SAVE at its east end
        if let Some((_, name, caret)) = &self.saving {
            let chrome = self.chrome_now();
            let (h, sw) = (40.0, 100.0);
            let bw = cw - sw - GUT;
            rounded_corners(cr, cx, y, bw, h, [20.0, 0.0, 0.0, 20.0]);
            set(cr, SURFACE2);
            let _ = cr.fill_preserve();
            set(cr, chrome);
            cr.set_line_width(2.0);
            let _ = cr.stroke();
            font(cr, body(), 16.0, false);
            let pad = 18.0;
            let c = (*caret).min(name.len());
            let mut from = 0;
            while from < c && text_w(cr, &name[from..c]) > bw - 2.0 * pad - 4.0 {
                from += name[from..].chars().next().map(|ch| ch.len_utf8()).unwrap_or(1);
            }
            set(cr, TEXT);
            cr.move_to(cx + pad, y + 26.0);
            let _ = show_m(cr, &ellipsize(cr, &name[from..], bw - 2.0 * pad));
            set(cr, chrome);
            cr.rectangle(cx + pad + text_w(cr, &name[from..c]), y + 10.0, 2.0, 20.0);
            let _ = cr.fill();
            let sx = cx + bw + GUT;
            rounded_corners(cr, sx, y, sw, h, [0.0, 20.0, 20.0, 0.0]);
            set(cr, if name.trim().is_empty() { IDLE_C } else { GREEN });
            let _ = cr.fill();
            self.flash_r(cr, sx, y, sw, h, [0.0, 20.0, 20.0, 0.0]);
            self.hit(sx, y, sw, h, Hit::SaveHere);
            font(cr, face, 18.0, false);
            set(cr, BLACK);
            cr.move_to(sx + (sw - text_w(cr, "SAVE")) / 2.0, y + 27.0);
            let _ = show_m(cr, "SAVE");
            y += h + 12.0;
        }
        // the entries, scrolled, clipped to the content
        let top = y;
        let bottom = cy + ch;
        let row = 48.0;
        let _ = cr.save();
        cr.rectangle(cx - 4.0, top, cw + 8.0, (bottom - top).max(0.0));
        cr.clip();
        let mut ry = top - self.menu_scroll;
        if let Some(e) = &b.err {
            font(cr, face, 16.0, false);
            set(cr, RED);
            cr.move_to(cx, ry + 24.0);
            let _ = show_m(cr, &ellipsize(cr, &format!("CANNOT READ THIS FOLDER: {e}").to_uppercase(), cw));
        } else if b.entries.is_empty() {
            font(cr, face, 16.0, false);
            set(cr, DIM);
            cr.move_to(cx, ry + 24.0);
            let _ = show_m(cr, "NOTHING HERE");
        }
        for (i, e) in b.entries.iter().enumerate() {
            if ry + row >= top && ry <= bottom {
                let path = b.dir.join(&e.name);
                let pic = !e.dir && is_image(&path);
                let color = if e.dir { BLUE } else if pic { GREEN } else { LILAC };
                let h = row - 8.0;
                // (only the part inside the list takes a click)
                let (hy, hh) = (ry.max(top), (ry + h).min(bottom) - ry.max(top));
                rounded(cr, cx, ry, cw, h, h / 2.0);
                set(cr, color);
                let _ = cr.fill();
                if hh > 0.0 {
                    self.flash_r(cr, cx, hy, cw, hh, [h / 2.0; 4]);
                    self.hit(cx, hy, cw, hh, Hit::BrowsePick(i));
                }
                let mut tx = cx + 22.0;
                // (a narrow pane keeps its width for the name)
                if pic && e.size < 40 << 20 && !narrow {
                    // a small picture of it (decoded once, kept)
                    set(cr, BLACK);
                    cr.rectangle(tx - 4.0, ry + 3.0, 60.0, h - 6.0);
                    let _ = cr.fill();
                    if let Some(img) = self.image_max(&path, 96) {
                        let (iw, ih) = (img.width() as f64, img.height() as f64);
                        let k = (56.0 / iw).min((h - 10.0) / ih);
                        let _ = cr.save();
                        cr.translate(tx - 2.0 + (56.0 - iw * k) / 2.0, ry + 5.0 + (h - 10.0 - ih * k) / 2.0);
                        cr.scale(k, k);
                        let _ = cr.set_source_surface(&img, 0.0, 0.0);
                        let _ = cr.paint();
                        let _ = cr.restore();
                    }
                    tx += 66.0;
                }
                let what = if e.dir {
                    "FOLDER".to_string()
                } else {
                    let when = clock(e.at as i64).to_uppercase();
                    if narrow { human_size(e.size) } else { format!("{}  ·  {when}", human_size(e.size)) }
                };
                font(cr, face, 15.0, false);
                let ww = text_w(cr, &what);
                set(cr, BLACK);
                cr.move_to(cx + cw - 22.0 - ww, ry + h / 2.0 + 6.0);
                let _ = show_m(cr, &what);
                font(cr, body(), 16.0, false);
                cr.move_to(tx, ry + h / 2.0 + 6.0);
                let _ = show_m(cr, &ellipsize(cr, &e.name, (cx + cw - 40.0 - ww - tx).max(20.0)));
            }
            ry += row;
        }
        let _ = cr.restore();
        self.menu_max.set((b.entries.len() as f64 * row - (bottom - top) + 8.0).max(0.0));
    }

    /// NAME: a dialog in the middle of the pane asks for a name for this inbox (what it is called now, to change)
    fn start_naming(&mut self, q: String) {
        if q.is_empty() {
            return;
        }
        let now = if q == self.me { panel_alias() } else { alias_of(&q).unwrap_or_default() };
        // the line is the chat's own control with its own text: the message being written is kept aside meanwhile
        let draft = std::mem::replace(&mut self.input, now);
        self.caret = self.input.len();
        self.focused = true;
        self.kb_focus = true;
        self.naming = Some((q, draft));
        self.menu_open = false;
        self.menu_t = Some(std::time::Instant::now());
        self.needs_redraw = true;
    }

    fn finish_naming(&mut self) {
        if let Some((q, draft)) = self.naming.take() {
            let name = std::mem::replace(&mut self.input, draft);
            self.caret = self.input.len();
            self.set_name(q, &name);
            self.menu_t = Some(std::time::Instant::now());
        }
        self.needs_redraw = true;
    }

    fn cancel_naming(&mut self) {
        if let Some((_, draft)) = self.naming.take() {
            self.input = draft;
            self.caret = self.input.len();
            self.menu_t = Some(std::time::Instant::now());
        }
        self.needs_redraw = true;
    }

    /// RENAME: an interrupt - it takes the whole Fill (the messages have gone east, the rail is shut). A title as the
    /// conversation's (amber over its rule) with CANCEL beside it, under it the line to type in - the chat's own
    /// control (STT, KEYS and the keyboard, swipe, paste), its action SET - then the readout. Its opening, `t` seconds
    /// in: the title slides in from the west as its rule draws across; the line slides down out of the rule; the
    /// readout's rows come one after another; the whole flares a little over-bright and settles.
    fn paint_naming(&self, cr: &Cr, whole: (f64, f64, f64, f64), t: f64) {
        let Some((q, _)) = &self.naming else { return };
        let face = LCARS_FONT;
        let (fx, fy, fw, fh) = whole;
        let k = |from: f64, dur: f64| ease_out(((t - from) / dur).clamp(0.0, 1.0));
        let me = *q == self.me;
        let (mx, mw) = (fx + 28.0, fw - 56.0);
        let ipad = if mw < 300.0 { 10.0 } else { 22.0 };
        let main = if is_work() { WORK_RED } else { AMBER };
        let faded = |a: f64, draw: &dyn Fn()| {
            if a <= 0.0 {
                return;
            }
            cr.push_group();
            draw();
            let _ = cr.pop_group_to_source();
            let _ = cr.paint_with_alpha(a.min(1.0));
        };
        // the title and CANCEL, from the west; the rule drawn across under them
        let title = if me { "RENAME THIS PANEL".to_string() } else { format!("RENAME {}", short_name(q).to_uppercase()) };
        let a = k(0.0, 0.34);
        let dx = -60.0 * (1.0 - a);
        faded(a, &|| {
            font(cr, face, 28.0, false);
            set(cr, main);
            cr.move_to(mx + dx, fy + 44.0);
            let shown = ellipsize(cr, &title, mw - 190.0);
            let _ = show_m(cr, &shown);
            let rx = mx + dx + text_w(cr, &shown) + 18.0;
            font(cr, face, 16.0, false);
            let rw = text_w(cr, "CANCEL") + 32.0;
            set(cr, RED);
            rounded(cr, rx, fy + 20.0, rw, 30.0, 15.0);
            let _ = cr.fill();
            set(cr, BLACK);
            cr.move_to(rx + 16.0, fy + 41.0);
            let _ = show_m(cr, "CANCEL");
        });
        if a > 0.5 {
            font(cr, face, 28.0, false);
            let shown = ellipsize(cr, &title, mw - 190.0);
            let rx = mx + text_w(cr, &shown) + 18.0;
            font(cr, face, 16.0, false);
            self.hit(rx, fy + 20.0, text_w(cr, "CANCEL") + 32.0, 30.0, Hit::NameCancel);
        }
        set(cr, main);
        cr.rectangle(mx, fy + 56.0, mw * k(0.05, 0.45), 3.0);
        let _ = cr.fill();
        // the line to type in, under the title (the chat's own control: STT, KEYS and the keyboard, SET), sliding
        // down out of the rule; the keyboard, when up, under it
        let iw = line_w(mw);
        let (_, ih) = self.input_layout(cr, iw - 2.0 * ipad);
        let line_bottom = fy + 78.0 + self.opt_h() + ih + 16.0 + self.osk_h();
        let a = k(0.25, 0.40);
        let _ = cr.save();
        cr.rectangle(fx, fy + 60.0, fw, fh - 60.0);
        cr.clip();
        cr.translate(0.0, -40.0 * (1.0 - a));
        faded(a, &|| {
            self.paint_input_line(cr, mx, mw, line_bottom, ipad);
        });
        let _ = cr.restore();
        // the readout under it: what it will be on the bus, what it is now, its address (each row in its turn)
        let word = name_word(&self.input);
        let now = if me { panel_alias() } else { alias_of(q).unwrap_or_else(|| "-".into()) };
        let rows: [(&str, String, (f64, f64, f64)); 3] = [
            ("ON THE BUS", if word.is_empty() { "LETTERS, DIGITS AND DASHES".into() } else { word.clone() }, if word.is_empty() { RED } else { AMBER }),
            ("CALLED NOW", now, LILAC),
            ("ADDRESS", q.clone(), BLUE),
        ];
        let mut y = line_bottom + 24.0;
        for (i, (label, value, col)) in rows.iter().enumerate() {
            let a = k(0.50 + i as f64 * 0.12, 0.28);
            let yy = y;
            faded(a, &|| {
                let dx = 30.0 * (1.0 - a);
                set(cr, *col);
                rounded_corners(cr, mx + dx, yy, 14.0, 30.0, [6.0, 0.0, 0.0, 6.0]);
                let _ = cr.fill();
                font(cr, face, 16.0, false);
                set(cr, DIM);
                cr.move_to(mx + 26.0 + dx, yy + 21.0);
                let _ = show_m(cr, label);
                font(cr, face, 19.0, false);
                set(cr, TEXT);
                cr.move_to(mx + 170.0 + dx, yy + 22.0);
                let _ = show_m(cr, &ellipsize(cr, value, (mw - 190.0).max(80.0)));
            });
            y += 40.0;
        }
        // the flare: dim at first, a little over-bright, then itself
        let r = (t / 0.95).clamp(0.0, 1.0);
        let b = if r < 0.5 { 0.6 + 0.52 * ease_out(r / 0.5) } else { 1.12 - 0.12 * ease_out((r - 0.5) / 0.5) };
        if (b - 1.0).abs() > 0.004 {
            if b < 1.0 {
                cr.set_source_rgba(0.0, 0.0, 0.0, 1.0 - b);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, (b - 1.0) * 0.5);
            }
            cr.rectangle(fx, fy, fw, fh);
            let _ = cr.fill();
        }
    }

    /// The name set: this panel's own (kept in its settings, its listener moves the binding), or an agent's (told to
    /// its listener, which takes a name only from a panel)
    fn set_name(&mut self, q: String, text: &str) {
        let word = name_word(text);
        if word.is_empty() {
            self.status = "not renamed: a name is letters, digits and dashes".into();
            return;
        }
        let was = short_name(&q);
        set_alias(&q, &word);
        if q == self.me {
            save_panel_alias(&word);
            if q == panel_queue() {
                for sp in configured_spaces() {
                    realias_panel(&sp, &q, &word);
                }
                self.status = format!("this panel is now called {word}");
            } else {
                self.status = format!("this panel will be called {word} once this machine has the v2 bus scripts");
            }
        } else {
            let (space, from, tx, to, w) = (current_space(), self.me.clone(), self.tx.clone(), q.clone(), word.clone());
            spawn(move || {
                let out = publish_kind(&space, &to, std::ffi::OsStr::new(&w), &from, "set-alias");
                let msg = match out {
                    Ok(o) if o.status.success() => format!("{was} is now called {w}"),
                    Ok(o) => format!("not renamed: {}", String::from_utf8_lossy(&o.stderr).trim()),
                    Err(e) => format!("not renamed: {e}"),
                };
                let _ = tx.send(Msg::Sent(msg));
            });
        }
        self.needs_redraw = true;
    }

    /// A PDF's page shown: drawn off the panel's thread (sharper when zoomed in), the picture swapped in when ready;
    /// the zoom and pan kept from the page before
    fn pdf_show(&mut self, page: usize) {
        let Some(v) = &mut self.viewer else { return };
        let Some((src, n, p)) = &mut v.pdf else { return };
        // another page keeps the zoom and where it is panned to (reading down a column, page after page); the page
        // shown stays until the new one is drawn
        let page = page.min(n.saturating_sub(1));
        *p = page;
        let (src, zoom) = (src.clone(), v.zoom);
        let tx = self.tx.clone();
        spawn(move || {
            // 2x first (quick), then sharper when zoomed in
            for scale in [2.0, if zoom > 1.6 { 5.0 } else { 0.0 }] {
                if scale > 0.0 {
                    if let Some(png) = pdf::render(&src, page, scale) {
                        let _ = tx.send(Msg::PdfPage(src.clone(), page, png));
                    }
                }
            }
        });
        self.needs_redraw = true;
    }

    fn pdf_step(&mut self, d: i32) {
        let Some((_, n, p)) = self.viewer.as_ref().and_then(|v| v.pdf.clone()) else { return };
        let to = (p as i64 + d as i64).clamp(0, n as i64 - 1) as usize;
        if to != p {
            self.pdf_show(to);
        }
    }

    /// The picture zoomed (1: as it fits; up to 12x), about a point of the box (Fill coordinates; None: its centre):
    /// that point stays where it is; the picture is kept covering the box where it is larger than it
    fn view_zoom_to(&mut self, to: f64, at: Option<(f64, f64)>) {
        let Some((bx, by, bw, bh, fw, fh)) = self.view_img.get() else { return };
        let Some(v) = &mut self.viewer else { return };
        let is_model = v.model.is_some();
        let to = if is_model { to.clamp(0.25, 40.0) } else { to.clamp(1.0, 12.0) };
        let (cx, cy) = (bx + bw / 2.0, by + bh / 2.0);
        let (px, py) = at.unwrap_or((cx, cy));
        let r = to / v.zoom;
        v.pan = (px - cx - (px - cx - v.pan.0) * r, py - cy - (py - cy - v.pan.1) * r);
        v.zoom = to;
        v.pan = if is_model { model_pan(v.pan, to, (bw, bh)) } else { clamp_pan(v.pan, (fw * to, fh * to), (bw, bh)) };
        let sharper = v.pdf.as_ref().is_some_and(|_| to > 1.6);
        let page = v.pdf.as_ref().map(|p| p.2).unwrap_or(0);
        if sharper {
            self.pdf_show(page);
        }
        self.needs_redraw = true;
    }

    fn view_pan_by(&mut self, d: (f64, f64)) {
        let Some((_, _, bw, bh, fw, fh)) = self.view_img.get() else { return };
        if let Some(v) = &mut self.viewer {
            let to = (v.pan.0 + d.0, v.pan.1 + d.1);
            v.pan = if v.model.is_some() { model_pan(to, v.zoom, (bw, bh)) } else { clamp_pan(to, (fw * v.zoom, fh * v.zoom), (bw, bh)) };
            self.needs_redraw = true;
        }
    }

    /// A point (Fill coordinates) on the viewer's picture
    fn on_view_img(&self, x: f64, y: f64) -> bool {
        self.viewer.as_ref().is_some_and(|v| v.image.is_some() || v.model.is_some())
            && self.view_img.get().is_some_and(|(bx, by, bw, bh, _, _)| x >= bx && x <= bx + bw && y >= by && y <= by + bh)
    }

    /// A tap or click on the picture: a second one soon after, near the first, zooms in there (or back to fit)
    fn view_tap(&mut self, at: (f64, f64)) {
        let now = std::time::Instant::now();
        if let Some((t, p)) = self.last_tap {
            if now.duration_since(t) < Duration::from_millis(350) && (p.0 - at.0).hypot(p.1 - at.1) < 30.0 {
                self.last_tap = None;
                let z = self.viewer.as_ref().map(|v| v.zoom).unwrap_or(1.0);
                return self.view_zoom_to(if z > 1.05 { 1.0 } else { 2.5 }, Some(at));
            }
        }
        self.last_tap = Some((now, at));
    }

    /// SAVE: the phone asks where (its picker, named as the file is); elsewhere it goes to Downloads, a number added
    /// before the extension when the name is taken (report (1).pdf)
    fn save_view_file(&mut self) {
        let Some(p) = self.viewer.as_ref().and_then(|v| v.path.clone()) else { return };
        #[cfg(droid)]
        {
            android::save(&p);
        }
        #[cfg(not(droid))]
        {
            // the panel's own file browser, saying where (no dialog of the system's over the panel): it opens where the
            // last file was saved, else in Downloads; the name as the file came
            let name = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
            let name = shown_file_name(&name);
            let start = SAVE_LAST.lock().unwrap().clone().filter(|d| d.is_dir()).unwrap_or_else(downloads_dir);
            let _ = fs::create_dir_all(&start);
            let caret = name.len();
            self.saving = Some((p, name, caret));
            self.browse = Some(Browse::open(start));
            self.menu_scroll = 0.0;
            self.menu_open = false;
            self.menu_t = Some(std::time::Instant::now());
        }
        self.needs_redraw = true;
    }

    /// SAVE's browser: the file copied into the folder shown under the name typed (a file there already keeps its
    /// own: the new one takes a free name beside it)
    fn save_here(&mut self) {
        let (Some((src, name, _)), Some(b)) = (&self.saving, &self.browse) else { return };
        let name = name.trim().replace(['/', '\\'], "_");
        if name.is_empty() || name == "." || name == ".." {
            self.status = "type a name to save it as".into();
            play(Snd::Denied);
            self.needs_redraw = true;
            return;
        }
        let dir = b.dir.clone();
        let to = free_name(&dir, &name);
        self.status = match fs::copy(src, &to) {
            Ok(_) => {
                *SAVE_LAST.lock().unwrap() = Some(dir);
                format!("saved to {}", to.display())
            }
            Err(e) => format!("not saved: {e}"),
        };
        self.close_browse();
    }

    fn mine_label(&self) -> String {
        // (this panel by its name, not its v2 queue panel.<host>.<id>)
        if self.me.is_empty() { "TO ME".into() } else if self.me == panel_queue() { format!("PANEL.{}", panel_alias()).to_uppercase() } else { self.me.to_uppercase() }
    }

    /// STORAGE: what the panel keeps, measured off the panel's thread
    fn measure(&self) {
        let tx = self.tx.clone();
        spawn(move || {
            let _ = tx.send(Msg::Usage(store::usage()));
        });
    }

    /// STORAGE's lines: the database, then each of the rest (what, how much)
    fn storage_lines(&self) -> Vec<(String, String)> {
        let Some(u) = &self.usage else { return vec![("MEASURING…".into(), String::new())] };
        let n: i64 = u.spaces.iter().map(|s| s.1).sum();
        let text: i64 = u.spaces.iter().map(|s| s.2).sum();
        let mut v = vec![];
        if store::ready() || u.db > 0 {
            let per = u.spaces.iter().map(|(sp, c, _)| format!("{} {c}", sp.to_uppercase())).collect::<Vec<_>>().join(" · ");
            v.push((format!("DATABASE {}", store::human(u.db)), format!("{n} messages ({} of text) · {per} · {} seen on the bus · {} logs read in", store::human(text as u64), u.bus, u.logs)));
        } else {
            v.push(("NO DATABASE".into(), "the messages are read from their logs".into()));
        }
        for (what, b, files) in &u.parts {
            v.push((format!("{what} {}", store::human(*b)), format!("{files} files")));
        }
        let all = u.db + u.parts.iter().map(|p| p.1).sum::<u64>();
        v.push((format!("IN ALL {}", store::human(all)), String::new()));
        v
    }

    fn reload_messages(&mut self) {
        let msgs = self.read_messages();
        self.keep_selection(|a| a.msgs = msgs);
    }

    /// The panel's inbox file, its last 500 messages.
    fn read_messages(&self) -> Vec<Entry> {
        if self.me.is_empty() {
            return vec![];
        }
        let (space, dir) = (current_space(), inbox_dir(&current_space()));
        let read = |name: &str| -> Vec<Entry> {
            // from the messages database (the log read on into it first), else the log itself
            let log = dir.join(format!("{name}.jsonl"));
            if store::ready() {
                store::ingest(&log, &space);
                if let Some(v) = store::messages(&space, name, 500) {
                    return v.into_iter().map(|e| e.in_space("personal")).collect();
                }
            }
            let text = fs::read_to_string(dir.join(format!("{name}.jsonl"))).unwrap_or_default();
            let mut v: Vec<Entry> = text.lines().rev().take(500).filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok()).map(|v| Entry::from_json(&v)).collect();
            v.reverse();
            v
        };
        let mut v = read(&self.me);
        // v2 (panel.<host>.<id>): the panel's messages from before it had an id are in panel.<host>'s log - kept, as
        // this panel's own, older than the new log's first
        let parts: Vec<&str> = self.me.split('.').collect();
        if parts.len() == 3 && parts[0] == "panel" {
            let old_me = format!("panel.{}", parts[1]);
            let first = v.first().map(|e| e.ts).unwrap_or(i64::MAX);
            let mut old: Vec<Entry> = read(&old_me).into_iter().filter(|e| e.ts <= first).collect();
            for e in &mut old {
                if e.from == old_me {
                    e.from = self.me.clone();
                }
                if e.to == old_me {
                    e.to = self.me.clone();
                }
            }
            old.extend(v);
            let over = old.len().saturating_sub(500);
            v = old.split_off(over);
        }
        v
    }

    /// A picture, decoded once and kept (at most 640 px a side), as cairo draws it.
    fn image(&self, p: &PathBuf) -> Option<ImageSurface> {
        self.image_max(p, 640)
    }

    /// The media player in the viewer: the picture (a video), the time bar and where it is
    fn paint_media(&self, cr: &Cr, m: &media::Player, (bx, by, bw, bh): (f64, f64, f64, f64)) {
        let bar_h = 54.0;
        let (ph, face) = (bh - bar_h - 8.0, LCARS_FONT);
        if m.video.is_some() {
            if let Some(img) = m.picture() {
                let (iw, ih) = (img.width() as f64, img.height() as f64);
                let k = (bw / iw).min(ph / ih);
                let (dw, dh) = (iw * k, ih * k);
                let _ = cr.save();
                cr.translate(bx + (bw - dw) / 2.0, by + (ph - dh) / 2.0);
                cr.scale(k, k);
                let _ = cr.set_source_surface(&img, 0.0, 0.0);
                cr.source().set_filter(cairo::Filter::Good);
                let _ = cr.paint();
                let _ = cr.restore();
            } else {
                font(cr, face, 22.0, false);
                set(cr, DIM);
                let t = if m.playing() || m.starting() { "DECODING…" } else { "PRESS PLAY" };
                cr.move_to(bx + (bw - text_w(cr, t)) / 2.0, by + ph / 2.0);
                let _ = show_m(cr, t);
            }
        } else {
            // sound only: its kind, large, and where it is
            font(cr, face, (ph * 0.28).clamp(28.0, 120.0), false);
            set(cr, if m.playing() { ORANGE } else { DIM });
            let t = media::clock_of(m.position());
            cr.move_to(bx + (bw - text_w(cr, &t)) / 2.0, by + ph * 0.55);
            let _ = show_m(cr, &t);
        }
        if let Some(e) = m.error() {
            font(cr, face, 16.0, false);
            set(cr, RED);
            let t = format!("CANNOT PLAY  ·  {}", e.to_uppercase());
            cr.move_to(bx + 8.0, by + 24.0);
            let _ = show_m(cr, &ellipsize(cr, &t, bw - 16.0));
        }
        // the time bar: what has played in orange, the rest dim; a click on it goes there
        let (tx, ty, tw) = (bx + 8.0, by + bh - bar_h + 8.0, bw - 16.0);
        let d = m.duration();
        let frac = if d > 0.0 { (m.position() / d).clamp(0.0, 1.0) } else { 0.0 };
        rounded(cr, tx, ty, tw, 14.0, 7.0);
        set(cr, (0.22, 0.22, 0.26));
        let _ = cr.fill();
        if frac > 0.0 {
            rounded(cr, tx, ty, (tw * frac).max(14.0), 14.0, 7.0);
            set(cr, ORANGE);
            let _ = cr.fill();
        }
        self.media_bar.set((tx, ty - 10.0, tw, 34.0));
        self.hit(tx, ty - 10.0, tw, 34.0, Hit::MediaBar);
        font(cr, face, 18.0, false);
        set(cr, TEXT);
        let now = format!("{}  /  {}", media::clock_of(m.position()), if d > 0.0 { media::clock_of(d) } else { "…".into() });
        cr.move_to(tx, ty + 40.0);
        let _ = show_m(cr, &now);
        let state = if m.playing() { "PLAYING" } else if m.starting() { "DECODING THE SOUND…" } else if m.loading() { "READING…" } else { "PAUSED" };
        cr.move_to(tx + tw - text_w(cr, state), ty + 40.0);
        let _ = show_m(cr, state);
    }

    /// A picture at most `max` px a side, decoded once and kept.
    /// A 3D model in the viewer's box: drawn (in Rust, mesh::render) as it is turned, zoomed and moved - again only
    /// when that changes; coarser while a large one is being turned - with a compass of its axes and how to move it
    fn paint_model(&self, cr: &Cr, m: &std::rc::Rc<mesh::Model>, v: &Viewer, (bx, by, bw, bh): (f64, f64, f64, f64)) {
        let mut k = cr.user_to_device_distance(1.0, 0.0).map(|d| d.0.abs()).unwrap_or(1.0).clamp(0.5, 4.0);
        // no more than some 4 million pixels drawn
        k = k.min((4.0e6 / (bw * bh).max(1.0)).sqrt());
        let moving = v.turning.is_some() || v.panning.is_some() || self.pinch.is_some() || self.finger.is_some();
        if moving && m.tris() > 300_000 {
            k *= 0.5;
        }
        let (pw, ph) = ((bw * k).round().max(1.0) as usize, (bh * k).round().max(1.0) as usize);
        let key = [pw as f64, ph as f64, k, v.orbit.0, v.orbit.1, v.zoom, v.pan.0, v.pan.1, std::rc::Rc::as_ptr(m) as usize as f64];
        let mut cache = self.model_img.borrow_mut();
        if cache.as_ref().is_none_or(|(k0, _)| *k0 != key) {
            let cam = mesh::Cam { yaw: v.orbit.0, pitch: v.orbit.1, zoom: v.zoom, pan: v.pan };
            let px = mesh::render(m, pw, ph, k, cam, AMBER);
            *cache = ImageSurface::create_for_data(px, Format::ARgb32, pw as i32, ph as i32, pw as i32 * 4).ok().map(|s| (key, s));
        }
        if let Some((_, img)) = cache.as_ref() {
            let _ = cr.save();
            cr.translate(bx, by);
            cr.scale(1.0 / k, 1.0 / k);
            let _ = cr.set_source_surface(img, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();
        }
        drop(cache);
        self.view_img.set(Some((bx, by, bw, bh, bw, bh)));
        self.hit(bx, by, bw, bh, Hit::ViewImage);
        // the compass: X, Y, Z as the file has them
        let (cx, cy, r) = (bx + 40.0, by + bh - 40.0, 24.0);
        font(cr, LCARS_FONT, 13.0, false);
        cr.set_line_width(2.5);
        for ((dx, dy), (name, col)) in mesh::axes(mesh::Cam { yaw: v.orbit.0, pitch: v.orbit.1, ..Default::default() }, m.z_up).into_iter().zip([("X", RED), ("Y", GREEN), ("Z", BLUE)]) {
            set(cr, col);
            cr.move_to(cx, cy);
            cr.line_to(cx + dx * r, cy + dy * r);
            let _ = cr.stroke();
            cr.move_to(cx + dx * (r + 9.0) - 4.0, cy + dy * (r + 9.0) + 5.0);
            let _ = show_m(cr, name);
        }
        let how = if self.has_touch() { "ONE FINGER TURNS  ·  TWO PINCH AND MOVE  ·  TAP TWICE TO ZOOM" } else { "DRAG TO TURN  ·  SHIFT-DRAG TO MOVE  ·  WHEEL TO ZOOM" };
        set(cr, DIM);
        // on one line where it fits, else a line each (from the bottom up), clear of the compass
        let room = (bw - 110.0).max(40.0);
        let w_of = |t: &str| cr.text_extents(t).map(|e| e.x_advance()).unwrap_or(0.0);
        let lines: Vec<String> = if w_of(how) <= room { vec![how.to_string()] } else { how.rsplit("  ·  ").map(|t| ellipsize(cr, t, room)).collect() };
        for (i, t) in lines.iter().enumerate() {
            let (tx, ty) = (bx + bw - w_of(t) - 12.0, by + bh - 14.0 - i as f64 * 18.0);
            // on a dark band, readable over the model
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.7);
            cr.rectangle(tx - 6.0, ty - 14.0, w_of(t) + 12.0, 18.0);
            let _ = cr.fill();
            set(cr, DIM);
            cr.move_to(tx, ty);
            let _ = show_m(cr, t);
        }
    }

    fn image_max(&self, p: &PathBuf, max: u32) -> Option<ImageSurface> {
        self.image_sized(p, max, true)
    }

    /// A picture at its own size (made smaller only past `max` px a side): a program draws it as it is
    fn image_natural(&self, p: &PathBuf, max: u32) -> Option<ImageSurface> {
        self.image_sized(p, max, false)
    }

    fn image_sized(&self, p: &PathBuf, max: u32, fill: bool) -> Option<ImageSurface> {
        let key = PathBuf::from(format!("{}#{max}{}", p.display(), if fill { "" } else { "n" }));
        if let Some(s) = self.images.borrow().get(&key) {
            return s.clone();
        }
        let fit = |i: image::DynamicImage| if fill || i.width() > max || i.height() > max { i.thumbnail(max, max) } else { i };
        let surf = image::open(p).ok().map(|i| fit(i).to_rgba8()).and_then(|img| {
            let (w, h) = (img.width() as i32, img.height() as i32);
            let mut surf = ImageSurface::create(Format::ARgb32, w, h).ok()?;
            let stride = surf.stride() as usize;
            {
                let mut data = surf.data().ok()?;
                for (y, row) in img.rows().enumerate() {
                    for (x, px) in row.enumerate() {
                        let [r, g, b, a] = px.0;
                        let pm = |c: u8| ((c as u16 * a as u16) / 255) as u8;
                        let o = y * stride + x * 4;
                        data[o..o + 4].copy_from_slice(&[pm(b), pm(g), pm(r), a]);
                    }
                }
            }
            Some(surf)
        });
        self.images.borrow_mut().insert(key, surf.clone());
        surf
    }

    /// Draw a picture to fit (x, y, mw, mh), its aspect kept; its drawn size.
    fn draw_image(&self, cr: &Cr, p: &PathBuf, x: f64, y: f64, mw: f64, mh: f64) -> (f64, f64) {
        let Some(img) = self.image(p) else { return (0.0, 0.0) };
        let (iw, ih) = (img.width() as f64, img.height() as f64);
        let k = (mw / iw).min(mh / ih).min(1.0);
        let _ = cr.save();
        cr.rectangle(x, y, iw * k, ih * k);
        cr.clip();
        cr.translate(x, y);
        cr.scale(k, k);
        let _ = cr.set_source_surface(&img, 0.0, 0.0);
        let _ = cr.paint();
        let _ = cr.restore();
        (iw * k, ih * k)
    }

    /// The height a picture takes drawn to fit (mw, mh).
    fn image_h(&self, p: &PathBuf, mw: f64, mh: f64) -> f64 {
        self.image(p).map(|i| i.height() as f64 * (mw / i.width() as f64).min(mh / i.height() as f64).min(1.0)).unwrap_or(0.0)
    }

    /// Ctrl+V: a picture on the clipboard is attached; a file's path is attached; text is typed.
    #[cfg(api_bus)]
    fn paste(&mut self) {
        let dir = base_inbox_dir().join("files");
        let _ = fs::create_dir_all(&dir);
        match sys::paste(&dir.join(format!("pasted-{}.png", now_secs()))) {
            Some(sys::Pasted::Picture(p)) => {
                self.attach = Some(p);
                self.status = "a picture is attached".into();
            }
            Some(sys::Pasted::Text(t)) => {
                let path = PathBuf::from(t.trim().trim_matches('"'));
                if path.is_absolute() && path.is_file() {
                    self.attach = Some(path);
                    self.status = "a file is attached".into();
                } else {
                    self.insert(&t.replace('\r', ""));
                }
            }
            None => self.status = "the clipboard is empty".into(),
        }
        self.needs_redraw = true;
    }

    #[cfg(linux_desk)]
    fn paste(&mut self) {
        let types = Command::new("wl-paste").arg("--list-types").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        let types: Vec<&str> = types.lines().collect();
        let pick = ["image/png", "image/jpeg", "image/webp", "image/gif"].into_iter().find(|t| types.contains(t));
        if let Some(t) = pick {
            let dir = home().join(".cache/agent-inbox/outbox");
            let _ = fs::create_dir_all(&dir);
            let ext = t.trim_start_matches("image/").replace("jpeg", "jpg");
            let path = dir.join(format!("pasted-{}.{ext}", now_secs()));
            if let Ok(o) = Command::new("wl-paste").args(["--no-newline", "--type", t]).output() {
                if o.status.success() && !o.stdout.is_empty() && fs::write(&path, &o.stdout).is_ok() {
                    self.attach = Some(path);
                    self.status = "a picture is attached: Enter sends it".into();
                    return;
                }
            }
        }
        let text = Command::new("wl-paste").arg("--no-newline").output().map(|o| String::from_utf8_lossy(&o.stdout).to_string()).unwrap_or_default();
        let as_path = text.trim().trim_start_matches("file://").to_string();
        if !as_path.is_empty() && !as_path.contains('\n') && std::path::Path::new(&as_path).is_file() {
            self.attach = Some(PathBuf::from(&as_path));
            self.status = "a file is attached: Enter sends it".into();
        } else {
            let text = text.replace('\r', "").replace('\t', "    ");
            if text.chars().count() > 800 || text.lines().count() > 12 {
                // a large paste goes as a file, referenced in the message
                let dir = home().join(".cache/agent-inbox/outbox");
                let _ = fs::create_dir_all(&dir);
                let name = format!("pasted-{}.md", now_secs());
                let path = dir.join(&name);
                if fs::write(&path, &text).is_ok() {
                    self.attach = Some(path);
                    let sep = if self.caret > 0 && !self.input[..self.caret].ends_with(' ') { " " } else { "" };
                    self.insert(&format!("{sep}(the pasted text is attached: {name}) "));
                    self.status = format!("{} lines pasted as an attachment", text.lines().count());
                    return;
                }
            }
            self.insert(&text);
        }
    }



    /// Something is moving: frames are drawn ~60 a second until it settles.
    fn animating(&self) -> bool {
        let now = std::time::Instant::now();
        self.anim.is_some()
            || self.menu_t.is_some_and(|t| now.duration_since(t) < Duration::from_millis(if self.naming.is_some() { 1700 } else { 720 }))
            || (self.scroll_to.get() - self.scroll_px.get()).abs() > 0.01
            || self.rail_t.get().is_some_and(|t| now.duration_since(t) < Duration::from_millis(420))
            || self.view_slide.is_some_and(|(_, _, _, t)| now.duration_since(t) < Duration::from_millis(280))
            || self.space_slide.as_ref().is_some_and(|(_, _, _, t)| now.duration_since(*t) < Duration::from_millis(280))
            || self.forward.as_ref().is_some_and(|f| now.duration_since(f.opened) < Duration::from_millis(280))
            || self.viewer.as_ref().is_some_and(|v| v.closing.is_some() || now.duration_since(v.opened) < Duration::from_millis(640))
            || (!self.held && self.pressed.is_some_and(|(_, t)| now.duration_since(t) < Duration::from_millis(260)))
            || now.duration_since(self.chrome.2) < Duration::from_millis(520)
            || self.talk.is_some()
            || self.repeat.is_some()
            || self.prog_sliding()
            // a message read aloud: its card and its sender's button pulse
            || voice::reading().is_some()
            // a sound or video playing (or about to): its clock and pictures move
            || self.viewer.as_ref().and_then(|v| v.media.as_ref()).is_some_and(|m| m.playing() || m.starting())
            // SPEAK's underline filling while the first words are made
            || (self.viewer.is_some() && voice::progress().is_some_and(|p| p < 1.0))
    }

    /// The hull's colour now: the selected agent's, eased in over half a second.
    fn chrome_now(&self) -> (f64, f64, f64) {
        // WORK: the frame is red whatever is selected
        if is_work() {
            return WORK_RED;
        }
        let (a, b, t0) = self.chrome;
        let t = (t0.elapsed().as_secs_f64() / 0.5).clamp(0.0, 1.0);
        let e = t * t * (3.0 - 2.0 * t);
        (a.0 + (b.0 - a.0) * e, a.1 + (b.1 - a.1) * e, a.2 + (b.2 - a.2) * e)
    }


    /// Before a frame: what is on screen is read, the hull eases to the selection's colour
    fn frame_begin(&mut self) {
        MENU_OPEN.store(self.menu_open && self.shown(), Ordering::Relaxed);
        if !self.menu_open {
            self.menu_scroll = 0.0;
        }
        // the conversation on screen is read
        if !self.live && self.shown() {
            let chat = self.chat();
            let targets = self.targets();
            if let Some(last) = self.msgs.iter().filter(|e| self.chat_of(e, &targets) == chat).map(|e| e.ts).max() {
                self.seen.insert(chat, last);
            }
        }
        // the active child lends its colour to the hull: ease to the selected target's
        // (LIVE lends its green: the whole Hull says the traffic view is on)
        let want = if self.live { GREEN } else { self.target_color(self.selected) };
        if want != self.chrome.1 {
            self.chrome = (self.chrome_now(), want, std::time::Instant::now());
        }
    }

    /// A frame painted into ARGB pixels (bw x bh, at f device pixels a logical one)
    fn paint_frame(&mut self, canvas: &mut [u8], bw: i32, bh: i32, f: f64) {
        // SAFETY: the canvas outlives the cairo surface, which is flushed and dropped before this returns
        let canvas: &'static mut [u8] = unsafe { std::mem::transmute(canvas) };
        {
            let surface = ImageSurface::create_for_data(canvas, Format::ARgb32, bw, bh, bw * 4).expect("cairo surface");
            let cr = Cr::new(&surface).expect("cairo context");
            let z = f * self.zoom;
            cr.scale(z, z);
            let t0 = std::time::Instant::now();
            self.paint(&cr, self.width as f64 / self.zoom, self.height as f64 / self.zoom);
            surface.flush();
            // AGENTS_WIDGET_PROFILE=1: how long each frame takes to paint (a slow machine: what to make cheaper)
            if std::env::var_os("AGENTS_WIDGET_PROFILE").is_some() {
                eprintln!("paint {bw}x{bh}: {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
            }
            // AGENTS_WIDGET_DUMP=<file.png>: every frame drawn, saved (to see what the panel shows)
            if let Ok(path) = std::env::var("AGENTS_WIDGET_DUMP") {
                drop(cr);
                // whole frames only: written beside it, then renamed over it
                let tmp = format!("{path}.tmp");
                if let Ok(mut f) = fs::File::create(&tmp) {
                    if surface.write_to_png(&mut f).is_ok() {
                        let _ = fs::rename(&tmp, &path);
                    }
                }
            }
        }
    }

    fn paint_dark(&self, cr: &Cr, w: f64, h: f64) {
        let pad = 22.0;
        cr.set_operator(cairo::Operator::Source);
        cr.set_source_rgba(0.0, 0.0, 0.0, 0.0);
        let _ = cr.paint();
        cr.set_operator(cairo::Operator::Over);
        rounded(cr, 0.5, 0.5, w - 1.0, h - 1.0, 16.0);
        cr.set_source_rgba(0.09, 0.10, 0.13, 0.99);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(accent().0, accent().1, accent().2, 0.6);
        cr.set_line_width(1.0);
        let _ = cr.stroke();

        // the title, this panel's address, the nodes
        font(cr, "Sans", 20.0, true);
        cr.set_source_rgb(0.92, 0.94, 0.98);
        cr.move_to(pad, pad + 18.0);
        let _ = show_m(cr, "Agent bus");
        let mut x = pad + 128.0;
        font(cr, "Sans", 12.0, false);
        for (name, up) in &self.snap.nodes {
            cr.set_source_rgb(if *up { 0.30 } else { 0.85 }, if *up { 0.80 } else { 0.30 }, 0.40);
            cr.arc(x + 4.0, pad + 13.0, 4.0, 0.0, std::f64::consts::TAU);
            let _ = cr.fill();
            cr.set_source_rgb(0.62, 0.66, 0.74);
            cr.move_to(x + 12.0, pad + 17.0);
            let _ = show_m(cr, name);
            x += 22.0 + text_w(cr, name);
        }
        // the menu button, and this panel's address beside it
        let (bw, bx) = (64.0, w - pad - 64.0);
        rounded(cr, bx, pad, bw, 26.0, 8.0);
        cr.set_source_rgba(accent().0, accent().1, accent().2, if self.menu_open { 0.55 } else { 0.25 });
        let _ = cr.fill();
        font(cr, "Sans", 13.0, true);
        cr.set_source_rgb(0.92, 0.94, 0.98);
        cr.move_to(bx + (bw - text_w(cr, "Menu")) / 2.0, pad + 18.0);
        let _ = show_m(cr, "Menu");
        self.hit(bx, pad, bw, 26.0, Hit::Menu);
        let (pw, px) = (64.0, bx - 72.0);
        rounded(cr, px, pad, pw, 26.0, 8.0);
        cr.set_source_rgba(accent().0, accent().1, accent().2, if self.pinned { 0.55 } else { 0.25 });
        let _ = cr.fill();
        font(cr, "Sans", 13.0, true);
        cr.set_source_rgb(0.92, 0.94, 0.98);
        let pl = if self.pinned { "Unpin" } else { "Pin" };
        cr.move_to(px + (pw - text_w(cr, pl)) / 2.0, pad + 18.0);
        let _ = show_m(cr, pl);
        self.hit(px, pad, pw, 26.0, Hit::Pin);
        let (fw, fx) = (64.0, px - 72.0);
        rounded(cr, fx, pad, fw, 26.0, 8.0);
        cr.set_source_rgba(accent().0, accent().1, accent().2, if self.full { 0.55 } else { 0.25 });
        let _ = cr.fill();
        font(cr, "Sans", 13.0, true);
        cr.set_source_rgb(0.92, 0.94, 0.98);
        let fl = if self.full { "Exit full" } else { "Full" };
        cr.move_to(fx + (fw - text_w(cr, fl)) / 2.0, pad + 18.0);
        let _ = show_m(cr, fl);
        self.hit(fx, pad, fw, 26.0, Hit::Full);
        let (qw, qx) = if cfg!(windows) { (0.0, fx) } else { (48.0, fx - 56.0) };
        if qw > 0.0 {
            rounded(cr, qx, pad, qw, 26.0, 8.0);
            cr.set_source_rgba(0.95, 0.55, 0.30, 0.55);
            let _ = cr.fill();
            font(cr, "Sans", 13.0, true);
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.move_to(qx + (qw - text_w(cr, "QA")) / 2.0, pad + 18.0);
            let _ = show_m(cr, "QA");
            self.hit(qx, pad, qw, 26.0, Hit::Qa);
        }
        let bx = qx;
        if !self.me.is_empty() {
            font(cr, "Monospace", 11.0, false);
            cr.set_source_rgb(0.50, 0.54, 0.62);
            let tag = format!("you are {}", self.me);
            cr.move_to(bx - 14.0 - text_w(cr, &tag), pad + 17.0);
            let _ = show_m(cr, &tag);
        }

        let top = pad + 46.0;
        let box_top = h - 84.0;
        let split = 330.0;

        // ---- left: who a message goes to ----
        font(cr, "Sans", 11.0, true);
        cr.set_source_rgb(0.50, 0.54, 0.62);
        cr.move_to(pad, top);
        let _ = show_m(cr, "SEND TO");
        let row = 40.0;
        let list_top = top + 10.0;
        let targets = self.targets();
        let max_rows = ((box_top - 14.0 - list_top) / row).floor().max(1.0) as usize;
        let first = self.selected.saturating_sub(max_rows.saturating_sub(1));
        for (i, t) in targets.iter().enumerate().skip(first).take(max_rows) {
            let y = list_top + (i - first) as f64 * row;
            self.hit(pad - 8.0, y, split - pad, row - 4.0, Hit::Target(i));
            if i == self.selected {
                rounded(cr, pad - 8.0, y, split - pad, row - 4.0, 8.0);
                cr.set_source_rgba(accent().0, accent().1, accent().2, 0.28);
        let _ = cr.fill();
            }
            let (title, sub) = if t == EVERYONE {
                ("everyone".to_string(), "every agent with an inbox".to_string())
            } else {
                let a = self.snap.agents.iter().find(|a| &a.name == t);
                // gone because it was renamed: where it is now (a message to the old name reaches it)
                let moved = || self.snap.agents.iter().find(|a| a.previous.iter().any(|p| p == t)).map(|a| format!("renamed → {}", short_name(&a.name)));
                (
                    short_name(t),
                    a.map(|a| {
                        let was = a.previous.first().map(|p| format!(" · was {}", short_name(p))).unwrap_or_default();
                        format!("{} · {}{}{was}", short_dir(&a.dir), a.node, if a.waiting > 0 { format!(" · {} waiting", a.waiting) } else { String::new() })
                    })
                    .or_else(moved)
                    .unwrap_or_else(|| "offline".into()),
                )
            };
            let un = if i == self.selected && !self.live { 0 } else { self.unread(t, &targets) };
            if un > 0 {
                font(cr, "Sans", 11.0, true);
                let l = un.to_string();
                let bw = text_w(cr, &l) + 12.0;
                rounded(cr, split - 12.0 - bw, y + 6.0, bw, 18.0, 9.0);
                cr.set_source_rgb(0.95, 0.45, 0.40);
                let _ = cr.fill();
                cr.set_source_rgb(1.0, 1.0, 1.0);
                cr.move_to(split - 12.0 - bw + 6.0, y + 19.0);
                let _ = show_m(cr, &l);
            }
            font(cr, "Sans", 14.0, i == self.selected);
            let gone = self.offline(t);
            if gone { cr.set_source_rgb(IDLE_C.0, IDLE_C.1, IDLE_C.2) } else { cr.set_source_rgb(0.92, 0.94, 0.98) }
            cr.move_to(pad, y + 16.0);
            let _ = show_m(cr, &ellipsize(cr, &title, split - pad - 12.0));
            font(cr, "Sans", 11.0, false);
            if gone { cr.set_source_rgb(IDLE_C.0, IDLE_C.1, IDLE_C.2) } else { cr.set_source_rgb(0.55, 0.59, 0.67) }
            cr.move_to(pad, y + 31.0);
            let _ = show_m(cr, &ellipsize(cr, &sub, split - pad - 12.0));
        }
        if !self.snap.error.is_empty() {
            font(cr, "Sans", 12.0, false);
            cr.set_source_rgb(0.95, 0.45, 0.40);
            cr.move_to(pad, box_top - 20.0);
            let _ = show_m(cr, &ellipsize(cr, &self.snap.error, split - pad));
        }
        // the divider
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.08);
        cr.rectangle(split + 4.0, top - 10.0, 1.0, box_top - top - 4.0);
        let _ = cr.fill();

        // ---- right: the messages to this panel, newest at the bottom ----
        let mx = split + 26.0;
        let mw = w - mx - pad;
        // the tabs: the messages to me, the live traffic
        let mut tx = mx;
        let mine = self.mine_label();
        for (label, live) in [(mine.as_str(), false), ("ALL MESSAGES", true)] {
            font(cr, "Sans", 11.0, true);
            let tw = text_w(cr, label) + 18.0;
            rounded(cr, tx - 6.0, top - 13.0, tw, 18.0, 9.0);
            cr.set_source_rgba(accent().0, accent().1, accent().2, if self.live == live { 0.45 } else { 0.12 });
        let _ = cr.fill();
            cr.set_source_rgb(0.85, 0.88, 0.94);
            cr.move_to(tx + 3.0, top);
            let _ = show_m(cr, label);
            self.hit(tx - 6.0, top - 13.0, tw, 18.0, Hit::View(live));
            tx += tw + 6.0;
        }
        // the spaces: the one shown lit in its colour
        tx += 14.0;
        let blink = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) / 500) % 2 == 0;
        let cur_space = current_space();
        for sp in configured_spaces() {
            let mut label = sp.to_uppercase();
            let shown = cur_space == sp;
            let unread = *self.hidden_unread.get(&sp).unwrap_or(&0);
            if !shown && unread > 0 {
                label = format!("{label} {unread}");
            }
            font(cr, "Sans", 11.0, true);
            let tw = text_w(cr, &label) + 18.0;
            rounded(cr, tx - 6.0, top - 13.0, tw, 18.0, 9.0);
            let c = space_color(&sp);
            let lit = shown || (unread > 0 && blink);
            // (WORK mode: the lit one filled red, the other a red outline)
            cr.set_source_rgba(c.0, c.1, c.2, if lit { 0.85 } else { 0.18 });
            let _ = cr.fill();
            if lit { cr.set_source_rgb(0.05, 0.05, 0.08) } else { cr.set_source_rgb(0.85, 0.88, 0.94) }
            cr.move_to(tx + 3.0, top);
            let _ = show_m(cr, &label);
            self.hit(tx - 6.0, top - 13.0, tw, 18.0, Hit::Space(sp));
            tx += tw + 6.0;
        }
        let msgs = self.cards();
        let fresh = self.fresh_until.is_some_and(|t| std::time::Instant::now() < t);
        let floor = top + 12.0;
        let mut bottom = box_top - 14.0 - if self.attach.is_some() { 30.0 } else { 0.0 } - if self.scroll > 0 { 30.0 } else { 0.0 };
        if let Some(a) = &self.attach {
            font(cr, "Sans", 12.0, false);
            let name = a.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let label = format!("attached: {name}  ·  Backspace drops it");
            rounded(cr, mx - 6.0, box_top - 36.0, text_w(cr, &label) + 24.0, 24.0, 12.0);
            cr.set_source_rgba(0.95, 0.75, 0.25, 0.25);
            let _ = cr.fill();
            self.hit(mx - 6.0, box_top - 36.0, text_w(cr, &label) + 24.0, 24.0, Hit::Unattach);
            cr.set_source_rgb(0.95, 0.90, 0.80);
            cr.move_to(mx + 6.0, box_top - 20.0);
            let _ = show_m(cr, &label);
        }
        if msgs.is_empty() {
            font(cr, "Sans", 13.0, false);
            cr.set_source_rgb(0.55, 0.59, 0.67);
            cr.move_to(mx, top + 34.0);
            let _ = show_m(cr, if self.live { "All panels: nothing on the bus yet." } else { "Nothing yet. Agents reach you here with notify_user.sh, or by answering you." });
        }
        let line_h = 18.0;
        let mut shown = 0;
        for (n, Card { time, title, body, from: _, image, file, mine }) in msgs.iter().enumerate().rev().skip(self.scroll) {
            let (mx, mw) = if *mine { (mx + 70.0, mw - 70.0) } else { (mx, mw) };
            let st = self.md_style(13.0);
            let mut lines = if body.is_empty() { vec![] } else { md::layout(cr, body, mw - 24.0, &st) };
            lines.truncate(8);
            let img_h = image.as_ref().map(|p| self.image_h(p, mw - 24.0, 200.0)).unwrap_or(0.0);
            let card_h = 30.0 + md::height(&lines) + 6.0 + if img_h > 0.0 { img_h + 8.0 } else { 0.0 };
            let _ = line_h;
            let y = bottom - card_h;
            if y < floor && shown > 0 {
                break;
            }
            shown += 1;
            let newest = n + 1 == msgs.len();
            self.hit(mx - 6.0, y, mw + 6.0, card_h, Hit::OpenCard(title.clone(), body.clone(), file.clone(), Some(n), None));
            rounded(cr, mx - 6.0, y, mw + 6.0, card_h, 10.0);
            if newest && fresh {
                cr.set_source_rgba(0.95, 0.75, 0.25, 0.20);
            } else {
                cr.set_source_rgba(1.0, 1.0, 1.0, if newest { 0.07 } else { 0.04 });
            }
            let _ = cr.fill();
            // who (short), and when
            font(cr, "Sans", 12.0, true);
            cr.set_source_rgb(accent_light().0, accent_light().1, accent_light().2);
            cr.move_to(mx + 6.0, y + 19.0);
            let _ = show_m(cr, &ellipsize(cr, title, mw - 80.0));
            font(cr, "Sans", 11.0, false);
            cr.set_source_rgb(0.55, 0.59, 0.67);
            cr.move_to(mx + mw - 10.0 - text_w(cr, time), y + 19.0);
            let _ = show_m(cr, time);
            let mut ty = y + 26.0;
            for l in &lines {
                for (lx, ly, lw, lh, u) in md::draw_line(cr, l, mx + 6.0, ty, mw - 24.0, &st) {
                    self.hit(lx, ly, lw, lh, Hit::OpenUrl(u));
                }
                ty += l.h;
            }
            if let Some(p) = image {
                self.draw_image(cr, p, mx + 6.0, ty + 4.0, mw - 24.0, 200.0);
            }
            bottom = y - 8.0;
        }

        self.hidden_older.set(msgs.len().saturating_sub(self.scroll + shown));
        font(cr, "Sans", 11.0, true);
        if self.hidden_older.get() > 0 {
            let l = format!("{} older above", self.hidden_older.get());
            cr.set_source_rgb(accent_light().0, accent_light().1, accent_light().2);
            cr.move_to(mx + mw - text_w(cr, &l), top);
            let _ = show_m(cr, &l);
        }
        if self.scroll > 0 {
            let l = format!("{} newer below · click", self.scroll);
            let lw = text_w(cr, &l) + 20.0;
            rounded(cr, mx + mw - lw, box_top - 34.0, lw, 22.0, 11.0);
            cr.set_source_rgba(0.95, 0.75, 0.25, 0.85);
            let _ = cr.fill();
            self.hit(mx + mw - lw, box_top - 34.0, lw, 22.0, Hit::ToNewest);
            cr.set_source_rgb(0.1, 0.1, 0.1);
            cr.move_to(mx + mw - lw + 10.0, box_top - 19.0);
            let _ = show_m(cr, &l);
        }

        // ---- the line to type in ----
        let iy = h - 62.0;
        let w = w - 90.0; // (SEND to its right)
        rounded(cr, w - pad + 18.0, iy - 22.0, 72.0, 34.0, 8.0);
        cr.set_source_rgba(accent().0, accent().1, accent().2, 0.75);
        let _ = cr.fill();
        self.hit(w - pad + 18.0, iy - 22.0, 72.0, 34.0, Hit::Send);
        font(cr, "Sans", 13.0, true);
        cr.set_source_rgb(1.0, 1.0, 1.0);
        // (something here that did not go, nothing typed: it sends that again)
        let act = if self.input.trim().is_empty() && self.attach.is_none() && self.resendable() { "Resend" } else { "Send" };
        cr.move_to(w - pad + 18.0 + (72.0 - text_w(cr, act)) / 2.0, iy);
        let _ = show_m(cr, act);
        self.hit(pad - 8.0, iy - 22.0, w - 2.0 * pad + 16.0, 34.0, Hit::Input);
        rounded(cr, pad - 8.0, iy - 22.0, w - 2.0 * pad + 16.0, 34.0, 8.0);
        cr.set_source_rgba(1.0, 1.0, 1.0, 0.07);
        let _ = cr.fill_preserve();
        cr.set_source_rgba(accent().0, accent().1, accent().2, 0.8);
        let _ = cr.stroke();
        font(cr, "Sans", 15.0, false);
        let hint = if self.focused { "type a message · Enter sends · Up/Down picks who · Esc closes" } else { "Super+Z to answer" };
        let flat = self.input.replace('\n', " ⏎ ");
        let shown = if self.input.is_empty() { hint } else { &flat };
        let dim = self.input.is_empty();
        cr.set_source_rgb(if dim { 0.50 } else { 0.95 }, if dim { 0.54 } else { 0.96 }, if dim { 0.62 } else { 0.99 });
        cr.move_to(pad, iy);
        let tail = tail_fit(cr, shown, w - 2.0 * pad - 10.0);
        let _ = show_m(cr, &tail);
        if !self.input.is_empty() || self.focused {
            let cx = pad + if self.input.is_empty() { 0.0 } else { text_w(cr, &tail) + 2.0 };
            if !self.input.is_empty() {
                cr.rectangle(cx, iy - 15.0, 2.0, 19.0);
                let _ = cr.fill();
            }
        }
        font(cr, "Sans", 12.0, false);
        cr.set_source_rgb(0.62, 0.66, 0.74);
        cr.move_to(pad, h - 18.0);
        let to = targets.get(self.selected).map(|t| if t == EVERYONE { "everyone".to_string() } else { short_name(t) }).unwrap_or_default();
        let foot = if self.status.is_empty() { format!("to: {to}") } else { format!("to: {to}   —   {}", self.status) };
        let _ = show_m(cr, &ellipsize(cr, &foot, w - 2.0 * pad));
    }

    fn key(&mut self, ev: KeyEvent) {
        if self.form.is_some() {
            return self.form_key(ev);
        }
        let was = self.interrupted();
        if let Some((_, boxes, _)) = self.qa.as_mut().and_then(|q| q.marking.as_mut()).filter(|_| self.viewer.is_none()) {
            match ev.keysym {
                Keysym::Escape => {
                    if let Some(q) = &mut self.qa {
                        q.marking = None;
                    }
                }
                Keysym::Return | Keysym::KP_Enter => self.mark_done(),
                _ if self.ctrl && matches!(ev.utf8.as_deref(), Some("z") | Some("\u{1a}")) => {
                    boxes.pop();
                }
                _ => {}
            }
            self.needs_redraw = true;
            return;
        }
        if self.qa.is_some() && self.viewer.is_none() && !self.menu_open {
            // the QA pane has the keys: its own text (Enter is a new line; Ctrl+Enter files it; Esc cancels)
            match ev.keysym {
                Keysym::Escape => self.qa = None,
                Keysym::Return | Keysym::KP_Enter if self.ctrl => self.qa_submit(),
                Keysym::Return | Keysym::KP_Enter => {
                    if let Some(q) = &mut self.qa {
                        let c = q.caret.min(q.text.len());
                        q.text.insert(c, '\n');
                        q.caret = c + 1;
                    }
                }
                _ => {
                    // the ordinary editing keys, on the report's text instead of the message's
                    let (q, qc) = self.qa.as_mut().map(|q| (std::mem::take(&mut q.text), q.caret)).unwrap_or_default();
                    let typed = std::mem::replace(&mut self.input, q);
                    let typed_caret = std::mem::replace(&mut self.caret, qc);
                    let attach = self.attach.take();
                    let rows = std::mem::take(&mut *self.input_rows.borrow_mut());
                    self.key_inner(ev);
                    *self.input_rows.borrow_mut() = rows;
                    let q = std::mem::replace(&mut self.input, typed);
                    let qc = std::mem::replace(&mut self.caret, typed_caret);
                    let pasted = std::mem::replace(&mut self.attach, attach);
                    if let Some(qa) = &mut self.qa {
                        qa.text = q;
                        qa.caret = qc;
                        qa.files.extend(pasted);
                    }
                }
            }
        } else if self.saving.is_some() && self.browse.is_some() && !self.menu_open {
            // SAVE's browser has the keys: the name (Enter saves, Esc cancels; the list's keys move the list)
            match ev.keysym {
                Keysym::Escape => self.close_browse(),
                Keysym::Return | Keysym::KP_Enter => self.save_here(),
                Keysym::Up | Keysym::Down | Keysym::Page_Up | Keysym::Page_Down => self.key_inner(ev),
                _ => {
                    let Some((src, t, c)) = self.saving.take() else { return };
                    let typed = std::mem::replace(&mut self.input, t);
                    let typed_caret = std::mem::replace(&mut self.caret, c);
                    let attach = self.attach.take();
                    let rows = std::mem::take(&mut *self.input_rows.borrow_mut());
                    self.key_inner(ev);
                    *self.input_rows.borrow_mut() = rows;
                    let t = std::mem::replace(&mut self.input, typed).replace('\n', " ");
                    let c = std::mem::replace(&mut self.caret, typed_caret).min(t.len());
                    self.attach = attach;
                    // (the browser itself may have closed under the keys)
                    if self.browse.is_some() {
                        self.saving = Some((src, t, c));
                    }
                }
            }
        } else if self.search.is_some() && self.search_focus && !self.interrupted() && self.viewer.is_none() && self.naming.is_none() {
            // SEARCH has the keys: Esc closes it, Enter (or Tab) hands them back to the line; the list's own keys
            // still move the list; the rest edits what is looked for as the line is edited
            match ev.keysym {
                Keysym::Escape => self.toggle_search(),
                Keysym::Return | Keysym::KP_Enter | Keysym::Tab => self.search_focus = false,
                Keysym::Up | Keysym::Down | Keysym::Page_Up | Keysym::Page_Down => self.key_inner(ev),
                _ => self.search_edit(|app| app.key_inner(ev)),
            }
            self.card_h_cache.borrow_mut().clear();
        } else {
            self.key_inner(ev);
        }
        if self.interrupted() != was {
            self.menu_t = Some(std::time::Instant::now());
        }
        self.needs_redraw = true;
    }

    fn key_inner(&mut self, ev: KeyEvent) {
        let n = self.targets().len();
        if self.ctrl {
            match ev.keysym {
                Keysym::plus | Keysym::equal | Keysym::KP_Add => return self.set_zoom(self.zoom + 0.1),
                Keysym::minus | Keysym::underscore | Keysym::KP_Subtract => return self.set_zoom(self.zoom - 0.1),
                Keysym::_0 | Keysym::KP_0 => return self.set_zoom(1.0),
                _ => {}
            }
        }
        // naming: Esc leaves it; Enter sets it (send); the rest edits its line as the chat's line is edited
        if self.naming.is_some() && ev.keysym == Keysym::Escape {
            return self.cancel_naming();
        }
        // MODIFY: Enter sends the change asked for, Esc leaves it (the program stays)
        if self.prog_modifying() && !self.shift {
            match ev.keysym {
                Keysym::Return | Keysym::KP_Enter => return self.prog_modify_send(),
                Keysym::Escape => return self.prog_modify(false),
                _ => {}
            }
        }
        let modifying = self.prog_modifying();
        // a picture or a PDF's page: + and - zoom, 0 fits, the arrows pan (as it fits: Left / Right page a PDF),
        // Page Up / Page Down page it
        if !modifying && !self.ctrl && self.viewer.as_ref().is_some_and(|v| v.image.is_some() || v.pdf.is_some()) {
            let (z, pdf) = self.viewer.as_ref().map(|v| (v.zoom, v.pdf.is_some())).unwrap_or((1.0, false));
            match (ev.keysym, ev.utf8.as_deref()) {
                (_, Some("+") | Some("=")) | (Keysym::KP_Add, _) => return self.view_zoom_to(z * 1.25, None),
                (_, Some("-")) | (Keysym::KP_Subtract, _) => return self.view_zoom_to(z / 1.25, None),
                (_, Some("0")) => return self.view_zoom_to(1.0, None),
                (Keysym::Page_Down, _) if pdf => return self.pdf_step(1),
                (Keysym::Page_Up, _) if pdf => return self.pdf_step(-1),
                (Keysym::Right, _) if pdf && z <= 1.01 => return self.pdf_step(1),
                (Keysym::Left, _) if pdf && z <= 1.01 => return self.pdf_step(-1),
                (Keysym::Left, _) => return self.view_pan_by((80.0, 0.0)),
                (Keysym::Right, _) => return self.view_pan_by((-80.0, 0.0)),
                (Keysym::Up, _) => return self.view_pan_by((0.0, 80.0)),
                (Keysym::Down, _) => return self.view_pan_by((0.0, -80.0)),
                _ => {}
            }
        }
        if self.viewer.is_some() && !modifying {
            match ev.keysym {
                Keysym::Escape => return self.close_viewer(),
                Keysym::Page_Up => return self.view_scroll(-300.0),
                Keysym::Page_Down => return self.view_scroll(300.0),
                _ => {}
            }
            if self.ctrl {
                match ev.utf8.as_deref() {
                    Some("c") | Some("\u{3}") => {
                        self.copy_view();
                        self.needs_redraw = true;
                        return;
                    }
                    Some("a") | Some("\u{1}") => {
                        let n = self.view_lines.borrow().len();
                        if let Some(v) = &mut self.viewer {
                            v.sel = if n > 0 { Some((0, n - 1)) } else { None };
                        }
                        self.needs_redraw = true;
                        return;
                    }
                    _ => {}
                }
            }
        }
        match ev.keysym {
            Keysym::Return | Keysym::KP_Enter if self.shift => self.insert("\n"),
            Keysym::F11 => self.toggle_full(),
            Keysym::Escape if self.browse.is_some() => self.close_browse(),
            Keysym::Escape if self.pick.is_some() => {
                self.pick = None;
                self.menu_t = Some(std::time::Instant::now());
            }
            Keysym::BackSpace if self.browse.is_some() && self.input.is_empty() => {
                if let Some(up) = self.browse.as_ref().and_then(|b| b.dir.parent().map(|p| p.to_path_buf())) {
                    self.browse_to(up);
                }
            }
            Keysym::Escape if self.menu_open => {
                self.menu_open = false;
                self.menu_t = Some(std::time::Instant::now());
            }
            // out of ALL MESSAGES first; the panel itself closes on the next one
            Keysym::Escape if self.live => self.set_view(false),
            Keysym::Escape => self.hide(),
            Keysym::Return | Keysym::KP_Enter => self.send(),
            // a page: the menu while it is open, else the messages (LCARS scrolls by pixels, gliding; the dark theme by
            // messages) - the LCARS list did not move on PageUp (it went to the dark theme's scroll)
            Keysym::Page_Up | Keysym::Page_Down => {
                let up = ev.keysym == Keysym::Page_Up;
                let page = (self.height as f64 / self.zoom * 0.6).max(120.0);
                if self.menu_open || self.browse.is_some() || self.pick.is_some() {
                    self.menu_scroll = (self.menu_scroll + if up { -page } else { page }).clamp(0.0, self.menu_max.get());
                } else if self.theme == Theme::Lcars {
                    self.scroll_px_by(if up { page } else { -page }, true);
                } else {
                    self.scroll_by(if up { 3 } else { -3 });
                }
            }
            Keysym::End if self.input.is_empty() => self.to_newest(),
            // with something typed, the keys move the caret (Shift extends selection; Ctrl jumps by word)
            Keysym::Left if !self.input.is_empty() => {
                let next = if self.ctrl { self.word_left() } else { self.prev_boundary(self.caret) };
                self.move_caret(next);
            }
            Keysym::Right if !self.input.is_empty() => {
                let next = if self.ctrl { self.word_right() } else { self.next_boundary(self.caret) };
                self.move_caret(next);
            }
            Keysym::Home if self.ctrl => self.move_caret(0),
            Keysym::End if self.ctrl && !self.input.is_empty() => self.move_caret(self.input.len()),
            Keysym::Home => {
                let next = self.row_edge(false);
                self.move_caret(next);
            }
            Keysym::End if !self.input.is_empty() => {
                let next = self.row_edge(true);
                self.move_caret(next);
            }
            Keysym::Up if !self.input.is_empty() => {
                let next = self.row_move(-1);
                self.move_caret(next);
            }
            Keysym::Down if !self.input.is_empty() => {
                let next = self.row_move(1);
                self.move_caret(next);
            }
            Keysym::Delete => {
                if !self.delete_input_selection() {
                    let c = self.caret.min(self.input.len());
                    if c < self.input.len() {
                        let next = self.next_boundary(c);
                        self.input.replace_range(c..next, "");
                    }
                }
            }
            Keysym::Up => self.select(self.selected.saturating_sub(1)),
            Keysym::Down => self.select((self.selected + 1).min(n.saturating_sub(1))),
            Keysym::Tab => self.select((self.selected + 1) % n.max(1)),
            Keysym::BackSpace if self.input.is_empty() && self.attach.is_some() => self.attach = None,
            Keysym::BackSpace => self.backspace(),
            _ => {
                if self.ctrl {
                    match ev.utf8.as_deref() {
                        Some("a") | Some("A") | Some("\u{1}") => {
                            if !self.input.is_empty() {
                                self.input_sel = Some(0);
                                self.caret = self.input.len();
                            }
                        }
                        Some("c") | Some("C") | Some("\u{3}") => {
                            if let Some((lo, hi)) = self.input_selection() {
                                let text = self.input[lo..hi].to_string();
                                copy_text(&text);
                                self.status = "copied selection".into();
                            }
                        }
                        Some("x") | Some("X") | Some("\u{18}") => {
                            if let Some((lo, hi)) = self.input_selection() {
                                let text = self.input[lo..hi].to_string();
                                copy_text(&text);
                                self.delete_input_selection();
                                self.status = "cut selection".into();
                            }
                        }
                        Some("u") | Some("\u{15}") => {
                            self.input.clear();
                            self.caret = 0;
                            self.input_sel = None;
                        }
                        Some("v") | Some("V") | Some("\u{16}") => self.paste(),
                        Some("w") | Some("\u{17}") => {
                            if !self.delete_input_selection() {
                                let c = self.caret.min(self.input.len());
                                let start = self.word_left();
                                self.input.replace_range(start..c, "");
                                self.caret = start;
                            }
                        }
                        _ => {
                            if matches!(ev.keysym, Keysym::a | Keysym::A) && !self.input.is_empty() {
                                self.input_sel = Some(0);
                                self.caret = self.input.len();
                            }
                        }
                    }
                } else if let Some(t) = ev.utf8 {
                    if !t.chars().any(|c| c.is_control()) {
                        self.insert(&t);
                    }
                }
            }
        }
        self.needs_redraw = true;
    }
}

thread_local! {
    static PROF: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// AGENTS_WIDGET_PROFILE: the time since the last mark, said with this one's name (where a frame's time goes)
fn prof(label: &str) {
    if std::env::var_os("AGENTS_WIDGET_PROFILE").is_none() {
        return;
    }
    let now = std::time::Instant::now();
    if let Some(t) = PROF.with(|p| p.replace(Some(now))) {
        eprintln!("  {label}: {:.1} ms", (now - t).as_secs_f64() * 1000.0);
    }
}

fn font(cr: &Cr, face: &str, size: f64, bold: bool) {
    md::select(cr, face, FontSlant::Normal, if bold { FontWeight::Bold } else { FontWeight::Normal });
    cr.set_font_size(size);
}

fn text_w(cr: &Cr, s: &str) -> f64 {
    cr.text_extents(s).map(|e| e.x_advance()).unwrap_or(0.0)
}

fn ellipsize(cr: &Cr, s: &str, max: f64) -> String {
    if text_w(cr, s) <= max {
        return s.to_string();
    }
    let mut out: String = s.to_string();
    while !out.is_empty() && text_w(cr, &format!("{out}…")) > max {
        out.pop();
    }
    format!("{out}…")
}

/// The end of the line that fits (what is being typed stays in view).
fn tail_fit(cr: &Cr, s: &str, max: f64) -> String {
    let mut chars: Vec<char> = s.chars().collect();
    while !chars.is_empty() && text_w(cr, &chars.iter().collect::<String>()) > max {
        chars.remove(0);
    }
    chars.into_iter().collect()
}

/// A panel's inbox: panel.<host>, two words
fn is_panel(n: &str) -> bool {
    // v1: panel.<host>; v2: panel.<host>.<id>
    n.strip_prefix("panel.").is_some_and(|h| !h.is_empty() && h.split('.').count() <= 2 && h.split('.').all(|w| !w.is_empty()))
}

/// v2: inboxes' aliases (the names people use), by queue: from the broker's bindings and from what senders said
fn aliases() -> &'static std::sync::Mutex<std::collections::HashMap<String, String>> {
    static A: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, String>>> = std::sync::OnceLock::new();
    A.get_or_init(Default::default)
}

fn set_alias(queue: &str, alias: &str) {
    if !alias.is_empty() {
        if let Ok(mut m) = aliases().lock() {
            m.insert(queue.to_string(), alias.to_string());
        }
    }
}

/// A target's two lines on the rail: its name (a v2 inbox's alias, never its id) and what it is
fn rail_lines(t: &str) -> (String, String) {
    let p: Vec<&str> = t.split('.').collect();
    if is_panel(t) {
        // v2 (panel.<host>.<id>): by its name, else its host
        let n = if p.len() >= 3 { alias_of(t).unwrap_or_else(|| p[1].to_string()) } else { t.trim_start_matches("panel.").to_string() };
        return (n.to_uppercase(), "PANEL".to_string());
    }
    // v2 (agent.<kind>.<host>.<id>): by its alias, else the id's first part
    let rest = p.get(3..).map(|r| r.join(".")).unwrap_or_default();
    let n = if p.len() == 4 && rest.len() >= 32 && rest.contains('-') { alias_of(t).unwrap_or_else(|| short_id(&rest)) } else { rest };
    (n.to_uppercase(), format!("{} · {}", p.get(1).unwrap_or(&""), p.get(2).unwrap_or(&"")).to_uppercase())
}

fn alias_of(queue: &str) -> Option<String> {
    aliases().lock().ok().and_then(|m| m.get(queue).cloned())
}

/// An id as people can glance at it: a UUID's first part
fn short_id(id: &str) -> String {
    if id.len() >= 32 && id.contains('-') { id.split('-').next().unwrap_or(id).to_string() } else { id.to_string() }
}

/// This panel's own id (v2: its queue is panel.<host>.<id>): made on first start, kept in the settings
fn panel_id() -> String {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| {
        let path = settings_file();
        let mut v: serde_json::Value = fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
        if let Some(id) = v["panel_id"].as_str().filter(|i| !i.is_empty()) {
            return id.to_string();
        }
        use sha2::Digest;
        let seed = format!("{:?}{}{}{:?}", std::time::SystemTime::now(), std::process::id(), host_label(), std::thread::current().id());
        let h = sha2::Sha256::digest(seed.as_bytes());
        let x: String = h.iter().take(16).map(|b| format!("{b:02x}")).collect();
        let id = format!("{}-{}-4{}-a{}-{}", &x[0..8], &x[8..12], &x[13..16], &x[17..20], &x[20..32]);
        if !v.is_object() {
            v = serde_json::json!({});
        }
        v["panel_id"] = serde_json::Value::from(id.clone());
        let _ = fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new(".")));
        let _ = fs::write(&path, serde_json::to_string_pretty(&v).unwrap_or_default());
        id
    })
    .clone()
}

/// This panel's queue: panel.<host>.<id>
fn panel_queue() -> String {
    format!("panel.{}.{}", host_label(), panel_id())
}

/// What this panel is called (set in SETTINGS; its host's name at first)
fn panel_alias() -> String {
    let v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v["panel_name"].as_str().map(name_word).filter(|n| !n.is_empty()).unwrap_or_else(host_label)
}

fn save_panel_alias(n: &str) {
    let mut v: serde_json::Value = fs::read_to_string(settings_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| serde_json::json!({}));
    if !v.is_object() {
        v = serde_json::json!({});
    }
    v["panel_name"] = serde_json::json!(n);
    let _ = fs::create_dir_all(settings_file().parent().unwrap_or(&home()));
    let _ = fs::write(settings_file(), v.to_string());
}

/// A name as the bus takes it: one word of lower-case letters, digits and dashes
fn name_word(t: &str) -> String {
    let mut w = String::new();
    for c in t.trim().to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            w.push(c);
        } else if !w.ends_with('-') && !w.is_empty() {
            w.push('-');
        }
    }
    w.trim_matches('-').chars().take(40).collect::<String>().trim_end_matches('-').to_string()
}

/// This panel's inbox renamed in a space: its listener moves the binding (an exclusive queue binds only from its own
/// connection), told by the alias file and a signal; a v1 inbox (panel.<host>, an old listener) is left alone
#[cfg(linux_desk)]
fn realias_panel(space: &str, q: &str, word: &str) {
    if q != panel_queue() {
        return;
    }
    let dir = inbox_dir(space);
    let Ok(pid) = fs::read_to_string(dir.join(format!("listener-{q}.pid"))) else { return };
    if fs::write(dir.join(format!("alias-{q}")), format!("{word}\n")).is_ok() {
        let _ = std::process::Command::new("kill").args(["-USR1", pid.trim()]).status();
    }
}
#[cfg(api_bus)]
fn realias_panel(space: &str, q: &str, word: &str) {
    winbus::realias(space, q, word);
}

/// This machine's label, read once
fn my_host() -> &'static str {
    static H: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    H.get_or_init(host_label)
}

/// A sender as the voice says it: its name alone (qwen4-port, not "qwen4-port · claude on node1")
fn spoken_name(n: &str) -> String {
    let s = short_name(n);
    let s = s.split(" · ").next().unwrap_or(&s);
    let s = s.split(" (").next().unwrap_or(s);
    s.replace(['-', '_', '.'], " ")
}

/// An inbox as people read it: agent.claude.node1.qwen4-port -> "qwen4-port · claude on node1"; panel.laptop ->
/// "you (panel on laptop)".
fn short_name(n: &str) -> String {
    // (a full v2 path, <queue>.alias.<name>: the queue, named so)
    let (n, said) = match n.split_once(".alias.") {
        Some((q, a)) => (q, Some(a.to_string())),
        None => (n, None),
    };
    let p: Vec<&str> = n.split('.').collect();
    match p.as_slice() {
        // v2: agent.<kind>.<host>.<id>, shown by its alias
        ["agent", kind, host, id] if id.len() >= 32 && id.contains('-') => {
            format!("{} · {kind} on {host}", said.or_else(|| alias_of(n)).unwrap_or_else(|| short_id(id)))
        }
        ["agent", kind, host, rest @ ..] if !rest.is_empty() => format!("{} · {kind} on {host}", rest.join(".")),
        ["panel", host] if *host == my_host() => format!("you (panel on {host})"),
        ["panel", host] => format!("panel on {host}"),
        ["panel", host, _] if n == panel_queue() => format!("you (panel on {host})"),
        ["panel", host, id] => format!("{} (panel on {host})", said.or_else(|| alias_of(n)).unwrap_or_else(|| short_id(id))),
        ["host", host, user] => format!("{user} on {host}"),
        _ => n.to_string(),
    }
}

/// Who a message went to, as people read it: a pattern stays a pattern ("everyone" for agent.#).
fn short_to(to: &str) -> String {
    match to {
        "agent.#" => "everyone".into(),
        "panel.#" => "the user".into(),
        t if t.contains('*') || t.contains('#') => t.to_string(),
        t => short_name(t),
    }
}

/// Text wrapped to rows no wider than `max`, as byte ranges of it (newlines end rows; a row breaks after a space where
/// it can, else where it must) - the input box's rows, so the caret maps to them exactly.
fn edit_rows(cr: &Cr, text: &str, max: f64) -> Vec<(usize, usize)> {
    let mut rows = vec![];
    let mut start = 0;
    for para in text.split('\n') {
        let end = start + para.len();
        let mut a = start;
        while text[a..end].len() > 0 && text_w(cr, &text[a..end]) > max {
            // the longest prefix that fits, broken after its last space if it has one
            let mut fit = a;
            let mut last_space = None;
            for (k, ch) in text[a..end].char_indices() {
                let e = a + k + ch.len_utf8();
                if text_w(cr, &text[a..e]) > max {
                    break;
                }
                fit = e;
                if ch == ' ' {
                    last_space = Some(e);
                }
            }
            let cut = match last_space {
                Some(sp) if sp > a => sp,
                _ if fit > a => fit,
                _ => a + text[a..].chars().next().map(|c| c.len_utf8()).unwrap_or(1),
            };
            rows.push((a, cut));
            a = cut;
        }
        rows.push((a, end));
        start = end + 1;
    }
    rows
}


fn short_dir(d: &str) -> String {
    let h = home().display().to_string();
    if let Some(rest) = d.strip_prefix(&h) {
        format!("~{rest}")
    } else {
        d.to_string()
    }
}

/// An outline that pulses (what is being read aloud): white, brightening and fading twice a second or so
fn outline_pulse(cr: &Cr, x: f64, y: f64, w: f64, h: f64) {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let a = 0.35 + 0.65 * (0.5 + 0.5 * (t * std::f64::consts::TAU * 1.2).sin());
    cr.set_source_rgba(1.0, 1.0, 1.0, a);
    cr.set_line_width(3.0);
    cr.rectangle(x + 1.5, y + 1.5, w - 3.0, h - 3.0);
    let _ = cr.stroke();
}

fn rounded(cr: &Cr, x: f64, y: f64, w: f64, h: f64, r: f64) {
    use std::f64::consts::PI;
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -PI / 2.0, 0.0);
    cr.arc(x + w - r, y + h - r, r, 0.0, PI / 2.0);
    cr.arc(x + r, y + h - r, r, PI / 2.0, PI);
    cr.arc(x + r, y + r, r, PI, 3.0 * PI / 2.0);
    cr.close_path();
}

// ---- Wayland ---------------------------------------------------------------------------------------------------------

/// How far a finger moves before a touch is a drag (it scrolls) rather than a tap (a click when it lifts)
const DRAG_PX: f64 = 14.0;

/// What the pointer did (the left button only), from either window system
#[derive(Clone, Copy, Debug)]
enum Ptr {
    #[cfg_attr(windows, allow(dead_code))]
    Enter,
    Leave,
    Motion,
    Press,
    Release,
    /// the wheel (value120: notches x 120) or a touchpad (absolute: pixels)
    Axis { value120: i32, absolute: f64 },
    /// another button
    Other,
}

impl App {
    /// A finger down at pos (surface coordinates)
    /// The touch taken away (a system gesture, the app left, a finger lost): whatever it was doing ends, nothing is
    /// clicked. Only dropping the finger left the rail's drag on.
    fn touch_cancel(&mut self) {
        self.pinch = None;
        let Some((_, _, _, what)) = self.finger.take() else { return };
        match what {
            Finger::Rail => {
                self.dragging_rail = false;
                save_rail(self.rail_w);
            }
            Finger::Talk => self.stop_talk(),
            Finger::Mark => {
                if let Some((_, _, drag)) = self.qa.as_mut().and_then(|q| q.marking.as_mut()) {
                    *drag = None;
                }
            }
            Finger::Prog => {
                if let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
                    p.drag = None;
                }
            }
            _ => {}
        }
        self.repeat = None;
        self.light(None);
        self.needs_redraw = true;
    }

    fn touch_down(&mut self, id: i32, pos: (f64, f64)) {
        // a second finger on the picture: a pinch (the two zoom it about the point between them, and move it with it)
        if let Some((fid, _, last, Finger::Pan)) = self.finger {
            if fid != id && self.pinch.is_none() {
                let a = (self.fill_lx(last.0 / self.zoom), last.1 / self.zoom);
                let b = (self.fill_lx(pos.0 / self.zoom), pos.1 / self.zoom);
                let (zoom0, pan0) = self.viewer.as_ref().map(|v| (v.zoom, v.pan)).unwrap_or((1.0, (0.0, 0.0)));
                self.pinch = Some(Pinch { a: (fid, a), b: (id, b), zoom0, pan0, spread0: (a.0 - b.0).hypot(a.1 - b.1).max(10.0), mid0: ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0) });
                self.last_tap = None;
                return;
            }
        }
        if self.finger.is_some() {
            return;
        }
        {
            let (dx, dy) = (pos.0 / self.zoom, pos.1 / self.zoom);
            if self.on_view_img(self.fill_lx(dx), dy) && self.hit_at(dx, dy).is_some_and(|h| matches!(h.4, Hit::ViewImage)) {
                self.finger = Some((id, pos, pos, Finger::Pan));
                return;
            }
        }
        let (dx, dy) = (pos.0 / self.zoom, pos.1 / self.zoom);
        // the rail's edge (LCARS, nothing interrupting): the finger resizes the rail, a finger's width either side
        let h = self.height as f64 / self.zoom;
        // (the edge and the gap east of it only: reaching into the rail, it took taps on the buttons' right-aligned
        // labels - the full text's line item did not close)
        let edge = self.rail_edge();
        let outward = if mirrored() { edge - dx } else { dx - edge };
        if self.theme == Theme::Lcars && !self.live && !self.interrupted() && self.viewer.is_none() && (-6.0..=18.0).contains(&outward) && dy > 76.0 && dy < h - 64.0 {
            self.dragging_rail = true;
            self.finger = Some((id, pos, pos, Finger::Rail));
            self.needs_redraw = true;
            return;
        }
        // marking a QA picture: the finger draws the box
        let marking = self.viewer.is_none() && self.qa.as_ref().is_some_and(|q| q.marking.is_some());
        if marking {
            if let Some((px, py)) = self.mark_point(self.fill_lx(dx), dy) {
                if let Some((_, _, drag)) = self.qa.as_mut().and_then(|q| q.marking.as_mut()) {
                    *drag = Some([px, py, px, py]);
                    self.finger = Some((id, pos, pos, Finger::Mark));
                    self.needs_redraw = true;
                    return;
                }
            }
        }
        // a program's canvas or slider: the finger drags in it
        if let Some((hx, hy, hw, hh, h @ Hit::ProgPtr(..))) = self.hit_at(dx, dy) {
            self.prog_press(&h, (hx, hy, hw, hh), (dx, dy));
            self.finger = Some((id, pos, pos, Finger::Prog));
            self.needs_redraw = true;
            return;
        }
        if self.swipe_starts(dx, dy) {
            self.swipe = Some(vec![(dx, dy)]);
            self.light(self.hit_at(dx, dy).map(|(hx, hy, hw, hh, _)| (hx, hy, hw, hh)));
            self.finger = Some((id, pos, pos, Finger::Swipe));
            self.needs_redraw = true;
            return;
        }
        let hit = self.hit_at(dx, dy);
        if let Some((hx, hy, hw, hh, Hit::Talk)) = hit {
            self.start_talk((hx, hy, hw, hh));
            self.finger = Some((id, pos, pos, Finger::Talk));
            return;
        }
        if let Some((hx, hy, hw, hh, h)) = hit.clone().filter(|h| App::repeats(&h.4)) {
            // BKSP and the caret act at once and repeat while held
            self.light(Some((hx, hy, hw, hh)));
            play(Snd::KeyControl);
            self.key_action(&h);
            self.repeat = Some((h, std::time::Instant::now() + Duration::from_millis(450)));
            self.finger = Some((id, pos, pos, Finger::Held));
            return;
        }
        // lit at once, as long as the finger stays (LCARS: every button lights while pressed)
        self.light(hit.map(|(hx, hy, hw, hh, _)| (hx, hy, hw, hh)));
        self.finger = Some((id, pos, pos, Finger::Tap));
    }

    fn touch_up(&mut self, id: i32) {
        // a pinch ends with either finger: the picture stays as it is
        if let Some(pc) = self.pinch {
            if pc.a.0 == id || pc.b.0 == id {
                self.pinch = None;
                self.finger = None;
                self.needs_redraw = true;
                return;
            }
        }
        if let Some((fid, start, last, Finger::Pan)) = self.finger {
            if fid == id {
                self.finger = None;
                let (mx, my) = ((last.0 - start.0) / self.zoom, (last.1 - start.1) / self.zoom);
                let fitted = self.viewer.as_ref().is_some_and(|v| v.zoom <= 1.01);
                if mx.hypot(my) < 12.0 {
                    self.view_tap((self.fill_lx(start.0 / self.zoom), start.1 / self.zoom));
                } else if fitted && mx.abs() > 80.0 && mx.abs() > my.abs() * 1.5 {
                    // swiped across a PDF's page as it fits: the next page (to the left) or the one before
                    self.pdf_step(if mx < 0.0 { 1 } else { -1 });
                }
                self.needs_redraw = true;
                return;
            }
        }
        if let Some((fid, _, last, Finger::Prog)) = self.finger {
            if fid == id {
                self.finger = None;
                self.prog_drag((last.0 / self.zoom, last.1 / self.zoom), true);
                self.needs_redraw = true;
            }
            return;
        }
        let Some((fid, start, _, what)) = self.finger else { return };
        if fid != id {
            return;
        }
        self.finger = None;
        match what {
            Finger::Rail => {
                self.dragging_rail = false;
                save_rail(self.rail_w);
            }
            Finger::Talk => self.stop_talk(),
            Finger::Swipe => self.swipe_end(),
            Finger::Pan | Finger::Prog | Finger::Caret(_) => {}
            Finger::Drag => self.light(None),
            Finger::Held => {
                self.repeat = None;
                self.light(None);
            }
            Finger::Mark => {
                if let Some((_, boxes, drag)) = self.qa.as_mut().and_then(|q| q.marking.as_mut()) {
                    if let Some(d) = drag.take() {
                        let (_, _, k, _, _) = self.mark_xf.get();
                        // a box, not a stray tap: at least 6 design px each way
                        if (d[2] - d[0]).abs() * k >= 6.0 && (d[3] - d[1]).abs() * k >= 6.0 {
                            boxes.push(d);
                        }
                    }
                }
            }
            Finger::Tap => {
                // a tap: a click where the finger went down; on the line to type in it brings the keyboard up
                let (dx, dy) = (start.0 / self.zoom, start.1 / self.zoom);
                let on_input = self.hit_at(dx, dy).is_some_and(|h| matches!(h.4, Hit::Input | Hit::QaText | Hit::FormField(_)));
                self.click(start.0, start.1);
                if on_input && !self.osk {
                    if cfg!(droid) && ANDROID_INPUT.load(Ordering::Relaxed) {
                        #[cfg(droid)]
                        android::keyboard(true);
                    } else {
                        self.osk = true;
                    }
                }
                self.light(None);
            }
        }
        self.needs_redraw = true;
    }

    fn touch_motion(&mut self, id: i32, pos: (f64, f64)) {
        if let Some(mut pc) = self.pinch {
            let at = (self.fill_lx(pos.0 / self.zoom), pos.1 / self.zoom);
            if pc.a.0 == id {
                pc.a.1 = at;
            } else if pc.b.0 == id {
                pc.b.1 = at;
            } else {
                return;
            }
            self.pinch = Some(pc);
            let (a, b) = (pc.a.1, pc.b.1);
            let spread = (a.0 - b.0).hypot(a.1 - b.1);
            let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
            // from where it was when the pinch began: zoomed about the first midpoint, then moved with the fingers
            if let Some(v) = &mut self.viewer {
                v.zoom = pc.zoom0;
                v.pan = pc.pan0;
            }
            self.view_zoom_to(pc.zoom0 * spread / pc.spread0, Some(pc.mid0));
            self.view_pan_by((mid.0 - pc.mid0.0, mid.1 - pc.mid0.1));
            return;
        }
        if let Some((fid, start, last, Finger::Pan)) = self.finger {
            if fid == id {
                let d = ((pos.0 - last.0) / self.zoom, (pos.1 - last.1) / self.zoom);
                // a model: one finger turns it (two pinch it: zoom and move)
                if let Some(v) = self.viewer.as_mut().filter(|v| v.model.is_some()) {
                    v.orbit = orbit_by(v.orbit, d);
                    self.needs_redraw = true;
                } else {
                    self.view_pan_by(d);
                }
                self.finger = Some((fid, start, pos, Finger::Pan));
                return;
            }
        }
        if let Some((fid, start, _, Finger::Prog)) = self.finger {
            if fid == id {
                self.finger = Some((fid, start, pos, Finger::Prog));
                self.prog_drag((pos.0 / self.zoom, pos.1 / self.zoom), false);
                self.needs_redraw = true;
            }
            return;
        }
        let Some((fid, start, last, what)) = self.finger else { return };
        if fid != id {
            return;
        }
        let what = match what {
            Finger::Rail => {
                let w = self.width as f64 / self.zoom;
                let _ = w;
                self.rail_w = self.rail_to(pos.0 / self.zoom);
                self.card_h_cache.borrow_mut().clear();
                self.needs_redraw = true;
                Finger::Rail
            }
            Finger::Talk => Finger::Talk,
            Finger::Held => Finger::Held,
            Finger::Pan => Finger::Pan,
            Finger::Prog => Finger::Prog,
            Finger::Swipe => {
                if let Some(p) = &mut self.swipe {
                    p.push((pos.0 / self.zoom, pos.1 / self.zoom));
                }
                self.needs_redraw = true;
                Finger::Swipe
            }
            Finger::Mark => {
                let (dx, dy) = (self.fill_lx(pos.0 / self.zoom), pos.1 / self.zoom);
                let (ox, oy, k, iw, ih) = self.mark_xf.get();
                if let Some(d) = self.qa.as_mut().and_then(|q| q.marking.as_mut()).and_then(|m| m.2.as_mut()) {
                    if k > 0.0 {
                        d[2] = ((dx - ox) / k).clamp(0.0, iw);
                        d[3] = ((dy - oy) / k).clamp(0.0, ih);
                    }
                }
                self.needs_redraw = true;
                Finger::Mark
            }
            Finger::Tap if ((pos.0 - start.0).powi(2) + (pos.1 - start.1).powi(2)).sqrt() <= DRAG_PX => Finger::Tap,
            // across the line being typed (not up or down it): the caret slides, not the page
            Finger::Tap if !self.input.is_empty() && (pos.0 - start.0).abs() > (pos.1 - start.1).abs() && self.hit_at(start.0 / self.zoom, start.1 / self.zoom).is_some_and(|h| matches!(h.4, Hit::Input)) => {
                self.light(None);
                self.input_sel = None;
                Finger::Caret(self.caret.min(self.input.len()))
            }
            Finger::Caret(c0) => {
                // slowly: a character for each CARET_STEP of finger, counted from past the first nudge
                let moved = (pos.0 - start.0) / self.zoom;
                let steps = ((moved.abs() - DRAG_PX / self.zoom).max(0.0) / CARET_STEP).floor() as i64 * moved.signum() as i64;
                let c = caret_step(&self.input, c0, steps);
                if c != self.caret {
                    self.caret = c;
                    self.needs_redraw = true;
                }
                Finger::Caret(c0)
            }
            Finger::Tap | Finger::Drag => {
                if what == Finger::Tap {
                    // a drag after all: the button it started on is not pressed
                    self.light(None);
                }
                let d = (pos.1 - last.1) / self.zoom;
                let dx = (pos.0 - last.0) / self.zoom;
                let on_fwd = self.forward.is_some() && {
                    let (rx, ry, rw, rh) = self.fwd_rect.get();
                    let (sx0, sy0) = (self.fill_lx(start.0 / self.zoom), start.1 / self.zoom);
                    sx0 >= rx && sx0 <= rx + rw && sy0 >= ry && sy0 <= ry + rh
                };
                if on_fwd {
                    if let Some(fwd) = &mut self.forward {
                        fwd.scroll = (fwd.scroll - dx).clamp(0.0, self.fwd_max.get());
                    }
                } else if !self.menu_open && self.form.is_none() && self.qa.is_none() && self.in_rail(start.0) && self.rail_max.get() > 0.0 {
                    self.rail_scroll = (self.rail_scroll - d).clamp(0.0, self.rail_max.get());
                } else if self.viewer.is_some() {
                    self.view_scroll(-d);
                } else if self.menu_open || self.browse.is_some() || self.pick.is_some() {
                    self.menu_scroll = (self.menu_scroll - d).clamp(0.0, self.menu_max.get());
                } else if self.theme == Theme::Lcars {
                    self.scroll_px_by(d, false);
                } else {
                    self.wheel += d / 40.0;
                    let steps = self.wheel.trunc();
                    if steps != 0.0 {
                        self.wheel -= steps;
                        self.scroll_by(steps as i64);
                    }
                }
                self.needs_redraw = true;
                Finger::Drag
            }
        };
        self.finger = Some((fid, start, pos, what));
    }

    /// The panel lost the keyboard: its on-screen keyboard goes with it (and a held key stops repeating)
    fn kb_leave(&mut self) {
        self.kb_focus = false;
        // the panel lost the focus: its on-screen keyboard goes with it (and a held key stops repeating)
        self.osk = false;
        self.osk_shift = false;
        self.repeat = None;
        self.needs_redraw = true;
    }

    /// The pointer at pos (surface coordinates); Some(near) when the cursor should become the resize arrows (true) or
    /// the plain one (false)
    fn pointer_event(&mut self, kind: Ptr, pos: (f64, f64)) -> Option<bool> {
        self.ptr = pos;
        let mut cursor = None;

        let (dx, dy) = (pos.0 / self.zoom, pos.1 / self.zoom);
        // the drag handle: the gap between the west rail and the messages (LCARS, nothing interrupting)
        if self.theme == Theme::Lcars && !self.live && !self.interrupted() && self.viewer.is_none() {
            let h = self.height as f64 / self.zoom;
            let near = !self.compact.get() && (dx - self.rail_edge()).abs() <= 9.0 && dy > 76.0 && dy < h - 64.0;
            match kind {
                Ptr::Press if near => {
                    self.dragging_rail = true;
                    self.needs_redraw = true;
                    return cursor;
                }
                Ptr::Motion if self.dragging_rail => {
                    let w = self.width as f64 / self.zoom;
                    let _ = w;
                    self.rail_w = self.rail_to(dx);
                    self.card_h_cache.borrow_mut().clear();
                    self.needs_redraw = true;
                    return cursor;
                }
                Ptr::Release if self.dragging_rail => {
                    self.dragging_rail = false;
                    save_rail(self.rail_w);
                    self.needs_redraw = true;
                    return cursor;
                }
                Ptr::Leave => {
                    if self.on_handle {
                        self.on_handle = false;
                        self.needs_redraw = true;
                    }
                }
                Ptr::Motion | Ptr::Enter if near != self.on_handle => {
                    self.on_handle = near;
                    cursor = Some(near);
                    self.needs_redraw = true;
                }
                _ => {}
            }
        }
        let marking = self.viewer.is_none() && self.qa.as_ref().is_some_and(|q| q.marking.is_some());
        if marking {
            // the picture is in the Fill: its own layout's x
            let dx = self.fill_lx(dx);
            let pt = self.mark_point(dx, dy);
            let m = self.qa.as_mut().and_then(|q| q.marking.as_mut());
            match (kind, m, pt) {
                (Ptr::Press, Some((_, _, drag)), Some((px, py))) => {
                    *drag = Some([px, py, px, py]);
                    self.needs_redraw = true;
                    return cursor;
                }
                (Ptr::Motion, Some((_, _, Some(d))), _) => {
                    if let Some((px, py)) = pt.or_else(|| {
                        let (ox, oy, k, iw, ih) = self.mark_xf.get();
                        Some((((dx - ox) / k).clamp(0.0, iw), ((dy - oy) / k).clamp(0.0, ih)))
                    }) {
                        d[2] = px;
                        d[3] = py;
                    }
                    self.needs_redraw = true;
                    return cursor;
                }
                (Ptr::Release, Some((_, boxes, drag)), _) => {
                    if let Some(d) = drag.take() {
                        let (_, _, k, _, _) = self.mark_xf.get();
                        // a box, not a stray click: at least 6 design px each way
                        if (d[2] - d[0]).abs() * k >= 6.0 && (d[3] - d[1]).abs() * k >= 6.0 {
                            boxes.push(d);
                        }
                    }
                    self.needs_redraw = true;
                    return cursor;
                }
                _ => {}
            }
        }
        match kind {
            Ptr::Motion if self.prog_drag((dx, dy), false) => {
                self.needs_redraw = true;
                return cursor;
            }
            Ptr::Release if self.prog_drag((dx, dy), true) => {
                self.light(None);
                return cursor;
            }
            _ => {}
        }
        // swipe typing: pressed on a letter, the path follows until let go
        match kind {
            Ptr::Press if self.swipe_starts(dx, dy) => {
                self.swipe = Some(vec![(dx, dy)]);
                self.light(self.hit_at(dx, dy).map(|(hx, hy, hw, hh, _)| (hx, hy, hw, hh)));
                self.needs_redraw = true;
                return cursor;
            }
            Ptr::Motion if self.swipe.is_some() => {
                if let Some(p) = &mut self.swipe {
                    p.push((dx, dy));
                }
                self.needs_redraw = true;
                return cursor;
            }
            Ptr::Release if self.swipe.is_some() => {
                self.swipe_end();
                return cursor;
            }
            _ => {}
        }
        // the viewer's picture: dragged to pan, clicked twice to zoom
        let on_img = self.on_view_img(self.fill_lx(dx), dy) && self.hit_at(dx, dy).is_some_and(|h| matches!(h.4, Hit::ViewImage));
        match kind {
            Ptr::Press if on_img => {
                let at = (self.fill_lx(dx), dy);
                let shift = self.shift;
                if let Some(v) = &mut self.viewer {
                    // a model: dragged it turns (with Shift held it moves)
                    if v.model.is_some() && !shift {
                        v.turning = Some((at, v.orbit));
                    } else {
                        v.panning = Some((at, v.pan));
                    }
                }
                self.view_tap(at);
                return cursor;
            }
            Ptr::Motion if self.viewer.as_ref().is_some_and(|v| v.turning.is_some()) => {
                let at = (self.fill_lx(dx), dy);
                if let Some(v) = &mut self.viewer {
                    if let Some(((sx, sy), o)) = v.turning {
                        v.orbit = orbit_by(o, (at.0 - sx, at.1 - sy));
                        self.needs_redraw = true;
                    }
                }
                return cursor;
            }
            Ptr::Release if self.viewer.as_ref().is_some_and(|v| v.turning.is_some()) => {
                if let Some(v) = &mut self.viewer {
                    v.turning = None;
                }
                return cursor;
            }
            Ptr::Motion if self.viewer.as_ref().is_some_and(|v| v.panning.is_some()) => {
                let at = (self.fill_lx(dx), dy);
                if let Some(((sx, sy), (px, py))) = self.viewer.as_ref().and_then(|v| v.panning) {
                    if let Some(v) = &mut self.viewer {
                        v.pan = (px, py);
                    }
                    self.view_pan_by((at.0 - sx, at.1 - sy));
                }
                return cursor;
            }
            Ptr::Release if self.viewer.as_ref().is_some_and(|v| v.panning.is_some()) => {
                if let Some(v) = &mut self.viewer {
                    v.panning = None;
                }
                return cursor;
            }
            Ptr::Press if self.in_view_body(self.fill_lx(dx), dy) => {
                // selecting lines of the viewer's text: from here to where the button is let go
                let i = self.view_line_at(dy);
                if let Some(v) = &mut self.viewer {
                    v.sel = i.map(|i| (i, i));
                    v.dragging = true;
                }
                self.needs_redraw = true;
                return cursor;
            }
            Ptr::Press if self.hit_at(dx, dy).is_some_and(|h| matches!(h.4, Hit::Talk)) => {
                if let Some((hx, hy, hw, hh, _)) = self.hit_at(dx, dy) {
                    self.start_talk((hx, hy, hw, hh));
                }
            }
            Ptr::Release if self.talk.is_some() => self.stop_talk(),
            Ptr::Press => {
                let held = self.hit_at(dx, dy).map(|h| h.4).filter(App::repeats);
                self.click(pos.0, pos.1);
                if let Some(h) = held {
                    self.repeat = Some((h, std::time::Instant::now() + Duration::from_millis(450)));
                }
            }
            Ptr::Motion if self.viewer.as_ref().is_some_and(|v| v.dragging) => {
                let i = self.view_line_at(dy);
                if let (Some(v), Some(i)) = (&mut self.viewer, i) {
                    if let Some((a, _)) = v.sel {
                        v.sel = Some((a, i));
                    }
                }
                self.needs_redraw = true;
            }
            Ptr::Release => {
                self.repeat = None;
                if let Some(v) = &mut self.viewer {
                    v.dragging = false;
                }
                if self.held {
                    // let go: the glow fades from now
                    self.held = false;
                    if let Some((r, _)) = self.pressed {
                        self.pressed = Some((r, std::time::Instant::now()));
                    }
                    self.needs_redraw = true;
                }
            }
            _ => {}
        }
        if let Ptr::Axis { value120, absolute } = kind {
            if self.ctrl && absolute != 0.0 {
                // Ctrl + wheel scales
                let z = self.zoom - absolute.signum() * 0.1;
                self.set_zoom(z);
            } else if let Some(fwd) = &mut self.forward {
                let d = if value120 != 0 { value120 as f64 / 120.0 * 80.0 } else { absolute * 2.0 };
                fwd.scroll = (fwd.scroll + d).clamp(0.0, self.fwd_max.get());
                self.needs_redraw = true;
            } else if !self.menu_open && self.form.is_none() && self.qa.is_none() && self.in_rail(self.ptr.0) && self.rail_max.get() > 0.0 {
                let d = if value120 != 0 { value120 as f64 / 120.0 * 60.0 } else { absolute };
                self.rail_scroll = (self.rail_scroll + d).clamp(0.0, self.rail_max.get());
                self.needs_redraw = true;
            } else if self.viewer.is_some() && self.on_view_img(self.fill_lx(dx), dy) {
                // over the picture the wheel zooms, about the pointer
                let notches = if value120 != 0 { value120 as f64 / 120.0 } else { absolute / 12.0 };
                let z = self.viewer.as_ref().map(|v| v.zoom).unwrap_or(1.0);
                self.view_zoom_to(z * 1.2f64.powf(-notches), Some((self.fill_lx(dx), dy)));
            } else if self.viewer.is_some() {
                let d = if value120 != 0 { value120 as f64 / 120.0 * 60.0 } else { absolute * 2.0 };
                if self.prog_wheel((dx, dy), d) {
                    return cursor;
                }
                self.view_scroll(d);
            } else if self.menu_open || self.browse.is_some() || self.pick.is_some() {
                let d = if value120 != 0 { value120 as f64 / 120.0 * 60.0 } else { absolute };
                self.menu_scroll = (self.menu_scroll + d).clamp(0.0, self.menu_max.get());
                self.needs_redraw = true;
            } else if self.theme == Theme::Lcars {
                // the wheel glides (80 px a notch); a touchpad follows the finger
                if value120 != 0 {
                    self.scroll_px_by(-(value120 as f64) / 120.0 * 80.0, true);
                } else if absolute != 0.0 {
                    self.scroll_px_by(-absolute, false);
                }
            } else {
                // the wheel scrolls the messages: a notch (120) or 15 px of a touchpad a message
                self.wheel += if value120 != 0 { value120 as f64 / 120.0 } else { absolute / 15.0 };
                let steps = self.wheel.trunc();
                if steps != 0.0 {
                    self.wheel -= steps;
                    self.scroll_by(-(steps as i64));
                }
            }
        }
            cursor
    }
}
// ---- the toggle, the service ----------------------------------------------------------------------------------------

/// Left by UPDATE / RESTART PANEL: the next start shows the panel at once.
fn reopen_file() -> PathBuf {
    runtime_dir().join("agents-widget.reopen")
}

fn pid_file() -> PathBuf {
    runtime_dir().join("agents-widget.pid")
}

/// The instance running now: (pid, is it the service).
#[cfg(linux_desk)]
fn running() -> Option<(i32, bool)> {
    let text = fs::read_to_string(pid_file()).ok()?;
    let mut it = text.split_whitespace();
    let pid: i32 = it.next()?.parse().ok()?;
    let daemon = it.next() == Some("daemon");
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    (pid != std::process::id() as i32 && comm.trim() == "agents-widget").then_some((pid, daemon))
}

static TERM: AtomicBool = AtomicBool::new(false);
/// The panel is on screen: only then is the bus asked how it is (nothing is read or drawn while it is hidden)
static VISIBLE: AtomicBool = AtomicBool::new(false);
/// The menu is open: only then is the bus's health asked (every 5 s)
static MENU_OPEN: AtomicBool = AtomicBool::new(false);
static TOGGLE: AtomicBool = AtomicBool::new(false);

/// The panel's inbox in a space (panel.<host>), held while it runs: register.sh (Linux); "" when it failed
#[cfg(linux_desk)]
fn register_panel(space: &str) -> String {
    // the bus's scripts here still v1 (they know no --receive): panel.<host>, as before
    let v2 = fs::read_to_string(home().join("Scripts/register.sh")).is_ok_and(|t| t.contains("--receive)"));
    if !v2 {
        return bus_script("register.sh", space)
            .args(["--name", &format!("panel.{}", host_label()), "--kind", "user", "--pid", &std::process::id().to_string()])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default();
    }
    // v2: its queue panel.<host>.<id>, called by its name; what it can receive (each kind's spec on the broker)
    let mut args: Vec<String> = vec!["--name".into(), panel_queue(), "--alias".into(), panel_alias(), "--kind".into(), "user".into(), "--pid".into(), std::process::id().to_string()];
    // kept while the panel is closed (INBOX KEPT), where the bus's scripts know how
    if fs::read_to_string(home().join("Scripts/register.sh")).is_ok_and(|t| t.contains("--keep-days)")) {
        args.push("--keep-days".into());
        args.push(keep_days().to_string());
    }
    for (kind, file) in receive_specs() {
        args.push("--receive".into());
        args.push(format!("{kind}={}", file.display()));
    }
    bus_script("register.sh", space)
        .args(&args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_default()
}

/// v2: what this panel can receive, each kind named with its spec's hash (<kind>-<sha256, 4 hex>), and its spec (kept
/// on the broker as spec.<kind>-<hash>). Programs only where they run (the desktop panel on Linux).
fn receive_kinds() -> Vec<(String, &'static str)> {
    use sha2::Digest;
    let specs: Vec<(&str, &'static str)> = vec![
        ("text", include_str!("../specs/text.md")),
        ("markdown", include_str!("../specs/markdown.md")),
        ("image-common", include_str!("../specs/image-common.md")),
        ("pdf", include_str!("../specs/pdf.md")),
        ("file", include_str!("../specs/file.md")),
        ("lcars-ts", prog::SPEC),
    ];
    specs
        .into_iter()
        .map(|(kind, text)| {
            let h = sha2::Sha256::digest(text.as_bytes());
            (format!("{kind}-{:02x}{:02x}", h[0], h[1]), text)
        })
        .collect()
}

/// The same, each spec written where register.sh reads it
#[cfg(linux_desk)]
fn receive_specs() -> Vec<(String, PathBuf)> {
    let dir = home().join(".cache/agents-widget/specs");
    let _ = fs::create_dir_all(&dir);
    receive_kinds()
        .into_iter()
        .filter_map(|(name, text)| {
            let f = dir.join(format!("{name}.md"));
            if !f.exists() {
                fs::write(&f, text).ok()?;
            }
            Some((name, f))
        })
        .collect()
}

/// A message (the text, or a file's path) sent to every inbox the pattern matches: pubsub_pub.sh (Linux)
#[cfg(linux_desk)]
fn publish(space: &str, target: &str, what: &std::ffi::OsStr, from: &str) -> std::io::Result<std::process::Output> {
    bus_script("pubsub_pub.sh", space).arg(target).arg(what).arg("--from").arg(from).output()
}
#[cfg(api_bus)]
fn publish(space: &str, target: &str, what: &std::ffi::OsStr, from: &str) -> std::io::Result<std::process::Output> {
    Ok(winbus::publish(space, target, what, from))
}

/// The same, as a kind of its own (set-alias: an agent's name, which its listener takes from a panel)
#[cfg(linux_desk)]
fn publish_kind(space: &str, target: &str, what: &std::ffi::OsStr, from: &str, kind: &str) -> std::io::Result<std::process::Output> {
    bus_script("pubsub_pub.sh", space).arg(target).arg(what).arg("--from").arg(from).arg("--kind").arg(kind).output()
}
#[cfg(api_bus)]
fn publish_kind(space: &str, target: &str, what: &std::ffi::OsStr, from: &str, kind: &str) -> std::io::Result<std::process::Output> {
    Ok(winbus::publish_as(space, target, what, from, Some(kind)))
}

#[cfg(api_bus)]
fn register_panel(space: &str) -> String {
    winbus::register(space)
}

/// INBOX KEPT changed: the panel's inbox declared again for the new length
#[cfg(api_bus)]
fn rekeep_panel() {
    winbus::rekeep();
}

/// INBOX KEPT changed: in each space, the panel's listener stopped and its inbox registered again (register.sh moves
/// what waits in it to the inbox made anew); the inbox file, watched by name, is the same
#[cfg(linux_desk)]
fn rekeep_panel() {
    let name = panel_queue();
    for sp in configured_spaces() {
        let pidfile = inbox_dir(&sp).join(format!("listener-{name}.pid"));
        let Some(pid) = fs::read_to_string(&pidfile).ok().and_then(|t| t.trim().parse::<i32>().ok()) else { continue };
        let _ = Command::new("kill").arg(pid.to_string()).status();
        // (its connection closed: the queue has no reader, so it is taken over)
        for _ in 0..30 {
            if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        std::thread::sleep(Duration::from_millis(500));
        let _ = fs::remove_file(&pidfile);
        let _ = register_panel(&sp);
    }
}

/// A desktop notification (the freedesktop one, through notify-send): who replied, and what.
fn notify(from: &str, body: &str, image: Option<&PathBuf>, space: Option<&str>) {
    #[cfg(windows)]
    win::attention();
    #[cfg(droid)]
    android::notify(&match space {
        Some(sp) => format!("{sp} · {}", short_name(from)),
        None => short_name(from),
    }, body);
    let body: String = if image.is_some() && body.starts_with("(file ") { "a picture".into() } else { body.chars().take(300).collect() };
    let icon = image.map(|p| p.display().to_string()).unwrap_or_else(|| "mail-message-new".into());
    let _ = Command::new("notify-send")
        .args(["--app-name=Agent bus", &format!("--icon={icon}"), "--expire-time=10000"])
        .arg(match space {
            Some(sp) => format!("{sp} · Message from {}", short_name(from)),
            None => format!("Message from {}", short_name(from)),
        })
        .arg(body)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// Each line appended to the inbox file from now on, as a Reply - woken by inotify, so nothing polls.
fn watch_inbox(path: PathBuf, space: String, tx: Sender<Msg>) {
    watch_file(path, tx, move |v| Msg::Reply(Entry::from_json(v).in_space(&space)));
}

/// The live tap's file: each line a message that went by
fn watch_tap(tx: Sender<Msg>) {
    for sp in configured_spaces() {
        let dir = inbox_dir(&sp);
        let _ = fs::create_dir_all(&dir);
        let p = dir.join(format!("{}.jsonl", tap_name()));
        let _ = fs::write(&p, b"");
        let sp_clone = sp.clone();
        watch_file(p, tx.clone(), move |v| Msg::Traffic(Entry::from_json(v).in_space(&sp_clone)));
    }
}

/// New builds of the panel come over the bus (`release.sh publish agents-widget FILE`): release.sh installs the newest
/// kept one over this program at start (when newer), then each one as it is published, for as long as this process
/// lives. Only the file is replaced; `watch_binary` then shows UPDATE. Its log: ~/.cache/agent-inbox/release.log.
fn follow_releases() {
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)").to_string());
    let script = bus_dir().join("bin/release.sh");
    if !script.is_file() {
        return;
    }
    let _ = Command::new(script)
        .args(["follow", "agents-widget"])
        .arg(&exe)
        .arg(std::process::id().to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

/// A new build installed over this program (its file replaced or rewritten): told once - woken by inotify.
fn watch_binary(tx: Sender<Msg>) {
    // (Windows: nothing replaces the program by itself - the releases are asked instead)
    #[cfg(windows)]
    win::watch_releases(tx);
    #[cfg(linux_desk)]
    watch_binary_inotify(tx);
    #[cfg(droid)]
    let _ = tx;
}

#[cfg(linux_desk)]
fn watch_binary_inotify(tx: Sender<Msg>) {
    let Ok(exe) = std::env::current_exe() else { return };
    let exe = PathBuf::from(exe.to_string_lossy().trim_end_matches(" (deleted)").to_string());
    let (Some(dir), Some(name)) = (exe.parent().map(|d| d.to_path_buf()), exe.file_name().map(|n| n.to_string_lossy().to_string())) else { return };
    let started = fs::metadata(&exe).and_then(|m| m.modified()).ok();
    std::thread::spawn(move || unsafe {
        let fd = libc::inotify_init1(libc::IN_CLOEXEC);
        if fd < 0 {
            return;
        }
        let c = std::ffi::CString::new(dir.to_string_lossy().as_bytes()).unwrap_or_default();
        if libc::inotify_add_watch(fd, c.as_ptr(), libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_CREATE) < 0 {
            return;
        }
        let mut buf = [0u8; 4096];
        loop {
            let n = libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len());
            if n <= 0 {
                return;
            }
            let mut off = 0usize;
            let mut hit = false;
            while off + 16 <= n as usize {
                let len = u32::from_ne_bytes([buf[off + 12], buf[off + 13], buf[off + 14], buf[off + 15]]) as usize;
                let nm = &buf[off + 16..(off + 16 + len).min(n as usize)];
                let nm = String::from_utf8_lossy(nm).trim_end_matches('\0').to_string();
                if nm == name {
                    hit = true;
                }
                off += 16 + len;
            }
            if hit {
                // settle (the copy finishing), then check it really changed
                std::thread::sleep(Duration::from_millis(400));
                let now = fs::metadata(dir.join(&name)).and_then(|m| m.modified()).ok();
                if now.is_some() && now != started {
                    let _ = tx.send(Msg::Updated);
                    return;
                }
            }
        }
    });
}

fn tap_name() -> String {
    format!("tap.{}.{}", host_label(), std::process::id())
}

/// Each line appended to a file from now on, made into a Msg - woken by inotify, so nothing polls.
#[cfg(windows)]
fn watch_file(path: PathBuf, tx: Sender<Msg>, make: impl Fn(&serde_json::Value) -> Msg + Send + 'static) {
    std::thread::spawn(move || {
        use std::io::{Read, Seek, SeekFrom};
        let mut offset = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut carry = String::new();
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let Ok(len) = fs::metadata(&path).map(|m| m.len()) else { continue };
            if len == offset {
                continue;
            }
            if len < offset {
                offset = 0; // truncated
            }
            let Ok(mut f) = fs::File::open(&path) else { continue };
            if f.seek(SeekFrom::Start(offset)).is_err() {
                continue;
            }
            let mut new = String::new();
            let _ = f.read_to_string(&mut new);
            offset += new.len() as u64;
            carry.push_str(&new);
            while let Some(i) = carry.find('\n') {
                let line: String = carry.drain(..=i).collect();
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                    if tx.send(make(&v)).is_err() {
                        return;
                    }
                }
            }
        }
    });
}

/// In a page nothing writes files to watch: the made-up bus hands its messages over itself
#[cfg(web)]
fn watch_file(_: PathBuf, _: Sender<Msg>, _: impl Fn(&serde_json::Value) -> Msg + Send + 'static) {}

#[cfg(all(unix, not(web)))]
fn watch_file(path: PathBuf, tx: Sender<Msg>, make: impl Fn(&serde_json::Value) -> Msg + Send + 'static) {
    std::thread::spawn(move || {
        use std::io::{Read, Seek, SeekFrom};
        let _ = fs::OpenOptions::new().create(true).append(true).open(&path);
        let mut offset = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        // SAFETY: plain syscalls on an fd this thread owns
        let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
        if fd < 0 {
            return;
        }
        let cpath = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap_or_default();
        unsafe { libc::inotify_add_watch(fd, cpath.as_ptr(), libc::IN_MODIFY | libc::IN_CLOSE_WRITE) };
        let mut buf = [0u8; 4096];
        let mut carry = String::new();
        loop {
            // SAFETY: buf is ours and its length is passed
            let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            let Ok(mut f) = fs::File::open(&path) else { continue };
            let len = f.metadata().map(|m| m.len()).unwrap_or(0);
            if len < offset {
                offset = 0; // truncated
            }
            if f.seek(SeekFrom::Start(offset)).is_err() {
                continue;
            }
            let mut new = String::new();
            let _ = f.read_to_string(&mut new);
            offset += new.len() as u64;
            carry.push_str(&new);
            while let Some(i) = carry.find('\n') {
                let line: String = carry.drain(..=i).collect();
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(line.trim()) {
                    if tx.send(make(&v)).is_err() {
                        return;
                    }
                }
            }
        }
    });
}

fn main() -> anyhow::Result<()> {
    set_body(&load_font());
    MIRROR.store(load_mirror(), Ordering::Relaxed);
    set_current_space(&load_space());
    SOUNDS_ON.store(load_sounds(), Ordering::Relaxed);
    SFX_VOL.store(load_sfx_vol(), Ordering::Relaxed);
    VOICE_SPEED.store(load_voice_speed(), Ordering::Relaxed);
    VOICE_VOL.store(load_voice_vol(), Ordering::Relaxed);
    HIDE_OFFLINE.store(load_hide_offline(), Ordering::Relaxed);
    OFFLINE_DAYS.store(load_offline_days(), Ordering::Relaxed);
    KEEP_DAYS.store(load_keep_days(), Ordering::Relaxed);
    ANSWER_ALL.store(load_flag("answer_all"), Ordering::Relaxed);
    // --say TEXT: read aloud in the panel's voice (SPEAK's), waited for
    if let Some(i) = std::env::args().position(|a| a == "--say") {
        let t0 = std::time::Instant::now();
        voice::say(&std::env::args().nth(i + 1).unwrap_or_else(|| "Panel voice test.".into()));
        while voice::speaking() {
            std::thread::sleep(Duration::from_millis(50));
        }
        eprintln!("spoken in {:.1} s", t0.elapsed().as_secs_f64());
        return Ok(());
    }
    // --storage: the startup check (every message not a file into the one database) and what everything takes
    if std::env::args().any(|a| a == "--storage") {
        let t0 = std::time::Instant::now();
        if !store::open() {
            eprintln!("{}", errs::stages());
            anyhow::bail!("the messages database did not open");
        }
        eprintln!("{}", errs::stages().lines().last().unwrap_or(""));
        eprintln!("checked in {:.2} s", t0.elapsed().as_secs_f64());
        let u = store::usage();
        println!("database   {}  ({})", store::human(u.db), store::db_file().display());
        for (sp, n, b) in &u.spaces {
            println!("  {sp:<10} {n} messages, {} of text", store::human(*b as u64));
        }
        println!("  bus        {} seen on the bus · {} logs read in", u.bus, u.logs);
        for (what, b, n) in &u.parts {
            println!("{what:<20} {:>8}  {n} files", store::human(*b));
        }
        return Ok(());
    }
    // --report-error TEXT: a report sent to the errors bucket (agents.errors), as a panel that went wrong would
    if let Some(i) = std::env::args().position(|a| a == "--report-error") {
        let text = std::env::args().nth(i + 1).unwrap_or_else(|| "a test report".into());
        return errs::send_now("test", &text).then_some(()).ok_or_else(|| anyhow::anyhow!("the errors bucket did not take it"));
    }
    // --health: the bus's health (what the menu shows) as markdown, printed
    if std::env::args().any(|a| a == "--health") {
        let h = health(&current_space());
        println!("{h}");
        if std::env::args().any(|a| a == "--layout") {
            let surf = ImageSurface::create(Format::ARgb32, 10, 10)?;
            let cr = Cr::new(&surf)?;
            let st = md::Style { body: body(), mono: MONO_FONT, head: LCARS_FONT, upper_heads: true, size: 13.0, text: TEXT, dim: DIM, accent: AMBER, link: BLUE, code_bg: BLACK };
            for l in md::layout(&cr, &h, 900.0, &st) {
                eprintln!("h={:.1} raw={:?}", l.h, l.raw().chars().take(60).collect::<String>());
            }
        }
        return Ok(());
    }
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--update") {
        return win::update_now();
    }
    let daemon = std::env::args().any(|a| a == "--daemon");
    // --snapshot: draw and leave - no signal to the service, no pid file, no registration on the bus
    let snapshot_only = std::env::args().any(|a| a == "--snapshot");
    if !snapshot_only && !claim_instance(daemon)? {
        return Ok(());
    }
    if !snapshot_only {
        errs::start();
    }
    plat_main(daemon, snapshot_only)
}

/// The panel already running: the key shows or hides it (or closes one run on its own) - false then. Else this is it:
/// its pid file written (true).
#[cfg(droid)]
fn claim_instance(_daemon: bool) -> anyhow::Result<bool> {
    Ok(true)
}

#[cfg(linux_desk)]
fn claim_instance(daemon: bool) -> anyhow::Result<bool> {
    match running() {
        // the service is up: the key shows or hides its panel
        Some((pid, true)) if !daemon => {
            // SAFETY: a signal to our own process (it wrote the pid file and runs this program)
            unsafe { libc::kill(pid, libc::SIGUSR1) };
            return Ok(false);
        }
        // a widget run on its own is open: the key closes it
        Some((pid, false)) if !daemon => {
            unsafe { libc::kill(pid, libc::SIGTERM) };
            return Ok(false);
        }
        Some((_, true)) => anyhow::bail!("the agents-widget service runs already"),
        _ => {}
    }
    {
        fs::write(pid_file(), format!("{} {}", std::process::id(), if daemon { "daemon" } else { "once" }))?;
    }
    // SAFETY: the handlers only store to atomics
    unsafe {
        libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t);
        libc::signal(libc::SIGUSR1, on_toggle as *const () as libc::sighandler_t);
    }

    Ok(true)
}

/// A page is its own instance
#[cfg(web)]
fn claim_instance(_daemon: bool) -> anyhow::Result<bool> {
    Ok(true)
}

#[cfg(windows)]
fn claim_instance(_daemon: bool) -> anyhow::Result<bool> {
    Ok(win::claim_instance())
}

/// Everything but the window: the settings, the bus's readers, the panel's own inboxes, the App
fn build_app(plat: Plat, tx: Sender<Msg>, daemon: bool, snapshot_only: bool, has_overlay: bool) -> anyhow::Result<App> {
    let (theme, zoom, pinned) = load_settings();
    // --theme dark|lcars: for a snapshot, the theme to draw
    let theme = match std::env::args().position(|a| a == "--theme").and_then(|j| std::env::args().nth(j + 1)).as_deref() {
        Some("dark") => Theme::Dark,
        Some("lcars") => Theme::Lcars,
        _ => theme,
    };
    // --space <name>: for a snapshot, the space to draw (else the one saved)
    let space_arg = std::env::args().position(|a| a == "--space").and_then(|j| std::env::args().nth(j + 1));
    set_current_space(&space_arg.unwrap_or_else(load_space));
    // the messages in one database: everything scattered read into it (not for a snapshot: the panel running has it)
    if !snapshot_only && !std::env::args().any(|a| a == "--demo") && store::open() {
        // swipe learns the person's words from what they have sent
        std::thread::spawn(|| {
            let texts = store::sent_texts(4000);
            swipe::learn(texts.iter().map(|t| t.strip_suffix(ANSWER_ALL_NOTE).unwrap_or(t)));
        });
    }
    // no overlays (GNOME): a window, as if pinned (a closed one stays closed, not popping up by itself)
    let pinned = pinned || !has_overlay;
    // the bus, read every two seconds while the panel is on screen (at once when it appears), never while hidden
    let tx_snap = tx.clone();
    #[cfg(not(web))]
    std::thread::spawn(move || {
        let mut last: Option<std::time::Instant> = None;
        let mut was = false;
        loop {
            let on = VISIBLE.load(Ordering::Relaxed);
            let changed = SPACE_CHANGED.swap(false, Ordering::Relaxed);
            if on && (!was || changed || last.is_none_or(|t| t.elapsed() >= Duration::from_secs(2))) {
                let sp = current_space();
                if tx_snap.send(Msg::Snapshot(snapshot(&sp))).is_err() {
                    break;
                }
                last = Some(std::time::Instant::now());
            }
            was = on;
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    // the bus's health, read every 5 s while the menu is open (at once when it opens), never otherwise
    let tx_health = tx.clone();
    #[cfg(not(web))]
    std::thread::spawn(move || {
        let mut last_sp = String::new();
        let mut last: Option<std::time::Instant> = None;
        let mut was = false;
        loop {
            let on = MENU_OPEN.load(Ordering::Relaxed);
            let sp = current_space();
            if on && (!was || sp != last_sp || last.is_none_or(|t| t.elapsed() >= Duration::from_secs(5))) {
                last_sp = sp.clone();
                if tx_health.send(Msg::Health(health(&sp))).is_err() {
                    break;
                }
                last = Some(std::time::Instant::now());
            }
            was = on;
            std::thread::sleep(Duration::from_millis(250));
        }
    });
    // the widget's own inbox, for as long as it runs, in every configured space
    let register = |space: &str| -> String {
        if snapshot_only {
            return panel_queue();
        }
        register_panel(space)
    };
    let mut me_by_space = std::collections::HashMap::new();
    errs::stage("spaces read");
    for sp in configured_spaces() {
        errs::stage(&format!("registering in {sp}"));
        let mut n = register(&sp);
        errs::stage(&format!("registered in {sp}: {}", if n.is_empty() { "refused" } else { "ok" }));
        if n.is_empty() && !snapshot_only {
            // the bus not answering just now: the panel is still itself (its messages shown, its inbox file watched),
            // and registers in the background until it can (else it would run with no inbox, its history unshown)
            n = panel_queue();
            let sp2 = sp.clone();
            std::thread::spawn(move || {
                for k in 0u64.. {
                    std::thread::sleep(Duration::from_secs((5 * (k + 1)).min(60)));
                    if !register_panel(&sp2).is_empty() {
                        break;
                    }
                }
            });
        }
        if !snapshot_only && !n.is_empty() {
            watch_inbox(inbox_dir(&sp).join(format!("{n}.jsonl")), sp.clone(), tx.clone());
        }
        me_by_space.insert(sp, n);
    }
    let me = me_by_space.get(&current_space()).cloned().unwrap_or_default();
    watch_tap(tx.clone());
    watch_binary(tx.clone());
    if !snapshot_only {
        follow_releases();
    }
    errs::stage("watching");
    // the voice: NARRATE as it was left; told when it falls silent (SPEAK shown again)
    voice::set_narrate(load_flag("narrate"));
    {
        let tx = tx.clone();
        voice::on_done(move || {
            let _ = tx.send(Msg::Spoke);
        });
    }

    let mut app = App {
        plat,
        full: false,
        pinned,
        anim: None,
        pressed: None,
        chrome: (AMBER, AMBER, std::time::Instant::now()),
        attach: None,
        images: std::cell::RefCell::new(std::collections::HashMap::new()),
        focused: false,
        hide_at: None,
        daemon,
        fresh_until: None,
        theme,
        zoom,
        menu_open: false,
        menu_t: None,
        no_hits: std::cell::Cell::new(false),
        hit_clip: std::cell::Cell::new(None),
        fill_x: std::cell::Cell::new(0.0),
        battery_cache: std::cell::RefCell::new((None, None)),
        hits: std::cell::RefCell::new(Vec::new()),
        finger: None,
        osk_caps: false,
        fonts: std::cell::RefCell::new(None),
        font_open: false,
        font_all: false,
        hull_cache: std::cell::RefCell::new(None),
        talk: None,
        trace: Default::default(),
        repeat: None,
        transcribing: false,
        sttme: find_sttme(),
        osk: false,
        osk_shift: false,
        swipe: None,
        swipe_word: None,
        swipe_alts: vec![],
        kb_focus: false,
        search: None,
        search_focus: false,
        rail_w: load_rail(),
        rail_scroll: 0.0,
        rail_max: std::cell::Cell::new(0.0),
        rail_hit_w: std::cell::Cell::new(0.0),
        node_filter: None,
        view_btn_pos: std::cell::Cell::new([(0.0, 0.0); 2]),
        view_slide: None,
        space_btn_pos: std::cell::RefCell::new(std::collections::HashMap::new()),
        space_slide: None,
        forward: None,
        fwd_max: std::cell::Cell::new(0.0),
        fwd_rect: std::cell::Cell::new((0.0, 0.0, 0.0, 0.0)),
        on_handle: false,
        dragging_rail: false,
        msgs: Vec::new(),
        traffic: Vec::new(),
        live: false,
        scroll: 0,
        drafts: std::collections::HashMap::new(),
        outbox: load_outbox(),
        usage: None,
        viewer: None,
        qa: None,
        view_lines: std::cell::RefCell::new(Vec::new()),
        view_body: std::cell::Cell::new((0.0, 0.0, 0.0, 0.0)),
        media_bar: std::cell::Cell::new((0.0, 0.0, 0.0, 0.0)),
        view_img: std::cell::Cell::new(None),
        model_img: std::cell::RefCell::new(None),
        speaking_view: false,
        pinch: None,
        last_tap: None,
        view_max: std::cell::Cell::new(0.0),
        ptr: (0.0, 0.0),
        last_draw: std::time::Instant::now(),
        frac: 0.0,
        caret: 0,
        input_sel: None,
        input_rows: std::cell::RefCell::new(Vec::new()),
        qa_rows: Default::default(),
        mark_xf: std::cell::Cell::new((0.0, 0.0, 0.0, 0.0, 0.0)),
        shift: false,
        seen: std::collections::HashMap::new(),
        started: now_secs() as i64,
        wheel: 0.0,
        hidden_older: std::cell::Cell::new(0),
        scroll_px: std::cell::Cell::new(0.0),
        scroll_to: std::cell::Cell::new(0.0),
        scroll_max: std::cell::Cell::new(0.0),
        list_h: std::cell::Cell::new(0.0),
        card_h_cache: std::cell::RefCell::new(std::collections::HashMap::new()),
        held: false,
        user_name: load_name(),
        health: String::new(),
        menu_scroll: 0.0,
        browse: None,
        pick: None,
        compact: std::cell::Cell::new(false),
        saving: None,
        menu_max: std::cell::Cell::new(0.0),
        update_ready: false,
        form: None,
        naming: None,
        listening: None,
        rail_pos: std::cell::RefCell::new(std::collections::HashMap::new()),
        rail_from: std::cell::RefCell::new(std::collections::HashMap::new()),
        rail_t: std::cell::Cell::new(None),
        tap: None,
        width: (W as f64 * zoom).round() as u32,
        height: (H as f64 * zoom).round() as u32,
        scale: 1,
        configured: false,
        exit: false,
        needs_redraw: true,
        ctrl: false,
        snap: Snapshot::default(),
        selected: 0,
        input: String::new(),
        status: String::new(),
        me,
        me_by_space,
        seen_by_space: std::collections::HashMap::new(),
        hidden_unread: std::collections::HashMap::new(),
        tx,
    };
    errs::stage("panel made");
    app.reload_messages();
    errs::stage("messages read");
    // (a phone is ready when it has drawn its first frame)
    #[cfg(not(droid))]
    errs::ready();
    Ok(app)
}

/// --snapshot FILE: the panel drawn off screen (the bus as it is now) to a PNG, and out - to see it without a window
fn snapshot_main(app: &mut App) -> anyhow::Result<()> {
    if let Some(i) = std::env::args().position(|a| a == "--snapshot") {
        let out = std::env::args().nth(i + 1).unwrap_or_else(|| "agents-widget.png".into());
        let sp = current_space();
        app.snap = snapshot(&sp);
        // --demo: a made-up bus (agents, nodes, messages) instead of this one - for a screenshot to publish
        if std::env::args().any(|a| a == "--demo") {
            demo(app);
        }
        if std::env::args().any(|a| a == "--live") {
            app.live = true;
            if !std::env::args().any(|a| a == "--demo") {
                app.traffic = history(&sp).unwrap_or_default();
                eprintln!("history: {} messages", app.traffic.len());
            }
        }
        if let Some(n) = std::env::args().position(|a| a == "--unread").and_then(|j| std::env::args().nth(j + 1)).and_then(|v| v.parse().ok()) {
            if let Some(other) = configured_spaces().into_iter().find(|s| s != &sp) {
                app.hidden_unread.insert(other, n);
            }
        }
        // --reading: the newest message from someone else as if read aloud (its card and their button pulse)
        if std::env::args().any(|a| a == "--reading") {
            if let Some(c) = app.cards().into_iter().rev().find(|c| !c.mine) {
                voice::set_reading(Some((c.from, c.body)));
            }
        }
        // --unsent: a message that did not go, waiting over the line (and one on its way)
        if std::env::args().any(|a| a == "--unsent") {
            let (to, ts) = (app.chat(), now_secs() as i64);
            for (id, failed) in [(1, Some("the bus did not answer".to_string())), (2, None)] {
                let text = if id == 1 { "Can you check the build log? It is at https://example.com/build/42 - and [the notes](https://example.com/notes)." } else { "And the release after it." };
                app.outbox.push(Outgoing { id, ts, space: current_space(), target: to.clone(), from: app.me.clone(), text: text.into(), attach: None, failed });
            }
        }
        if let Some(z) = std::env::args().position(|a| a == "--zoom").and_then(|j| std::env::args().nth(j + 1)).and_then(|v| v.parse::<f64>().ok()) {
            app.zoom = z.clamp(0.5, 3.0);
        }
        // --qa: the bug report pane; --form: the server and keys
        // --naming: the naming dialog over the conversation (--naming self: this panel's)
        if let Some(i) = std::env::args().position(|a| a == "--naming") {
            let who = std::env::args().nth(i + 1).unwrap_or_default();
            let at: f64 = std::env::args().skip_while(|a| a != "--naming-at").nth(1).and_then(|v| v.parse().ok()).unwrap_or(3.0);
            if who == "self" {
                app.me = panel_queue();
                app.start_naming(app.me.clone());
                app.input = "laptop".into();
            } else {
                let to = app.chat();
                app.start_naming(to);
                app.input = "Boat CAD port".into();
            }
            app.caret = app.input.len();
            app.osk = std::env::args().any(|a| a == "--keys");
            app.menu_t = std::time::Instant::now().checked_sub(Duration::from_secs_f64(at));
        }
        if std::env::args().any(|a| a == "--qa") {
            app.open_qa();
        }
        if std::env::args().any(|a| a == "--form") {
            app.open_form();
        }
        // --open FILE [--page N] [--zoom-to Z]: a file in the viewer (a PDF's page drawn at once: one frame)
        if let Some(f) = std::env::args().skip_while(|a| a != "--open").nth(1).map(PathBuf::from) {
            app.selected = 1;
            app.open_viewer("QWEN4-PORT · CLAUDE ON NODE1".into(), String::new(), Some(f));
            let arg = |k: &str| std::env::args().skip_while(|a| a != k).nth(1).and_then(|v| v.parse::<f64>().ok());
            if let Some(v) = app.viewer.as_mut() {
                v.opened = std::time::Instant::now() - Duration::from_secs(3);
                if let Some((src, n, p)) = &mut v.pdf {
                    *p = (arg("--page").unwrap_or(1.0) as usize).clamp(1, *n) - 1;
                    v.image = pdf::render(src, *p, 2.0);
                }
                v.zoom = arg("--zoom-to").unwrap_or(1.0);
                // --play-at SECS: sound or video played to there (silently), then held
                if let (Some(t), Some(m)) = (arg("--play-at"), v.media.as_mut()) {
                    media::MUTE.store(true, Ordering::Relaxed);
                    m.play(t);
                    for _ in 0..200 {
                        m.tick();
                        if m.playing() && (m.video.is_none() || m.picture().is_some()) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    m.pause();
                }
            }
        }
        if std::env::args().any(|a| a == "--view") {
            app.selected = 1;
            app.open_viewer("QWEN4-PORT · CLAUDE ON NODE1".into(), "**Status**: a message opened in full.".into(), None);
            if let Some(v) = app.viewer.as_mut() {
                v.opened = std::time::Instant::now() - Duration::from_secs(3);
            }
        }
        // --forward: the open message's FORWARD TO (with --view or --open)
        if std::env::args().any(|a| a == "--forward") {
            if let Some(v) = app.viewer.as_mut() {
                v.opened = std::time::Instant::now() - Duration::from_secs(3);
            }
            app.forward_view();
            if let Some(f) = app.forward.as_mut() {
                f.opened = std::time::Instant::now() - Duration::from_secs(3);
            }
        }
        // --program FILE [--run]: a program as it arrives (asking to run), or running
        let prog_file = std::env::args().position(|a| a == "--program").and_then(|j| std::env::args().nth(j + 1)).map(PathBuf::from);
        if let Some(f) = &prog_file {
            app.selected = 1;
            app.open_viewer("AGENT.CLAUDE.LAPTOP.FORECASTER".into(), String::new(), Some(f.clone()));
            if let Some(p) = app.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
                p.from = "agent.claude.laptop.forecaster".into();
            }
            if let Some(v) = app.viewer.as_mut() {
                v.opened = std::time::Instant::now() - Duration::from_secs(3);
            }
            // --modify: the line to ask for a change, something typed in it
            if std::env::args().any(|a| a == "--modify") {
                if let Some(p) = app.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
                    p.modify = true;
                }
                app.input = "make the rain layer a bar chart per day, and add a units toggle".into();
                // --keys: with the on-screen keyboard up
                app.osk = std::env::args().any(|a| a == "--keys");
                app.focused = true;
                app.caret = app.input.len();
            }
            // --source: its source, highlighted
            if std::env::args().any(|a| a == "--source") {
                app.prog_source();
            }
        }
        if std::env::args().any(|a| a == "--full") {
            app.full = true;
        }
        if std::env::args().any(|a| a == "--mirror") {
            MIRROR.store(true, Ordering::Relaxed);
        }
        if std::env::args().any(|a| a == "--fonts") {
            app.font_open = true;
        }
        if std::env::args().any(|a| a == "--talk") {
            // the trace as it looks while heard, after a phrase
            app.transcribing = true;
            let mut t = Trace::default();
            for i in 0..34 {
                t.step(if (8..26).contains(&i) { 0.02 + 0.08 * ((i as f32) * 0.7).sin().abs() } else { 0.0 });
            }
            *app.trace.lock().unwrap() = t;
        }
        if std::env::args().any(|a| a == "--osk") {
            app.osk = true;
        }
        // --browse DIR: ATTACH's file browser open on DIR; --attached FILE: a file attached to the line
        // --saving FILE: SAVE's browser open for FILE (in Downloads; the desktop's)
        #[cfg(not(droid))]
        if let Some(f) = std::env::args().position(|a| a == "--saving").and_then(|j| std::env::args().nth(j + 1)) {
            let name = PathBuf::from(&f).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let c = name.len();
            app.saving = Some((PathBuf::from(&f), name, c));
            app.browse = Some(Browse::open(downloads_dir()));
        }
        // --pick 0|1: a narrow pane's SEND TO or OPT open
        if let Some(k) = std::env::args().position(|a| a == "--pick").and_then(|j| std::env::args().nth(j + 1)).and_then(|v| v.parse::<u8>().ok()) {
            app.pick = Some(k.min(1));
        }
        if let Some(d) = std::env::args().position(|a| a == "--browse").and_then(|j| std::env::args().nth(j + 1)) {
            app.browse = Some(Browse::open(PathBuf::from(d)));
        }
        // --search TEXT: SEARCH open, looking for TEXT
        if let Some(t) = std::env::args().position(|a| a == "--search").and_then(|j| std::env::args().nth(j + 1)) {
            app.search = Some((t.clone(), t.len()));
            app.search_focus = true;
            app.focused = true;
        }
        if let Some(f) = std::env::args().position(|a| a == "--attached").and_then(|j| std::env::args().nth(j + 1)) {
            app.attach = Some(PathBuf::from(f));
        }
        if std::env::args().any(|a| a == "--menu") {
            app.menu_open = true;
            app.health = health(&current_space());
            // (--with-store: this HOME's messages database opened, to draw STORAGE as it is)
            if std::env::args().any(|a| a == "--with-store") {
                store::open();
            }
            if app.usage.is_none() {
                app.usage = Some(store::usage());
            }
            app.menu_scroll = std::env::args().position(|a| a == "--menu-scroll").and_then(|j| std::env::args().nth(j + 1)).and_then(|v| v.parse().ok()).unwrap_or(0.0);
        }
        if let Some(sel) = std::env::args().position(|a| a == "--select").and_then(|j| std::env::args().nth(j + 1)).and_then(|v| v.parse().ok()) {
            app.selected = sel;
        }
        // --size WxH: a window of another size (a phone held upright: 412x915)
        let size = std::env::args().position(|a| a == "--size").and_then(|j| std::env::args().nth(j + 1)).and_then(|v| v.split_once('x').and_then(|(w, h)| Some((w.parse::<u32>().ok()?, h.parse::<u32>().ok()?))));
        let (w, h) = size.unwrap_or_else(|| app.logical());
        app.width = w;
        app.height = h;
        app.scale = 2;
        app.focused = true;
        let c = if app.live { GREEN } else { app.target_color(app.selected) };
        app.chrome = (c, c, std::time::Instant::now() - Duration::from_secs(5));
        if prog_file.is_some() && std::env::args().any(|a| a == "--run") {
            let k = app.scale.max(1);
            let surf = ImageSurface::create(Format::ARgb32, app.width as i32 * k, app.height as i32 * k).expect("surface");
            let cr = Cr::new(&surf).expect("cr");
            cr.scale(k as f64 * app.zoom, k as f64 * app.zoom);
            app.prog_snapshot(&cr);
            // --ask-folder DIR: the strip asking for a folder (to change it), slid in
            if let Some(dir) = std::env::args().position(|a| a == "--ask-folder").and_then(|j| std::env::args().nth(j + 1)) {
                if let Some(p) = app.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
                    p.asks.push_back((serde_json::json!({"n": 1, "write": true, "dir": dir}), std::time::Instant::now() - Duration::from_secs(5)));
                }
            }
        }
        // --swipe WORDS: each drawn across the on-screen keyboard (through the pointer, as a hand would), what the line
        // got printed; --swipe-hold: the last one left mid-stroke (its trail shows)
        if let Some(words) = std::env::args().position(|a| a == "--swipe").and_then(|j| std::env::args().nth(j + 1)) {
            let hold = std::env::args().any(|a| a == "--swipe-hold");
            let list: Vec<&str> = words.split(',').collect();
            for (wi, w) in list.iter().enumerate() {
                let _ = app.panel_picture();
                let keys = app.osk_letters();
                let at = |c: char| keys.iter().find(|k| k.0 == c).map(|k| (k.1 + k.3 / 2.0 + 7.0, k.2 + k.4 / 2.0 - 5.0));
                let pts: Vec<(f64, f64)> = w.chars().filter_map(at).collect();
                let z = app.zoom;
                let last = wi + 1 == list.len();
                app.pointer_event(Ptr::Press, (pts[0].0 * z, pts[0].1 * z));
                for p in pts.windows(2) {
                    for k in 1..=8 {
                        let t = k as f64 / 8.0;
                        app.pointer_event(Ptr::Motion, ((p[0].0 + (p[1].0 - p[0].0) * t) * z, (p[0].1 + (p[1].1 - p[0].1) * t) * z));
                    }
                }
                if !(hold && last) {
                    app.pointer_event(Ptr::Release, (pts[pts.len() - 1].0 * z, pts[pts.len() - 1].1 * z));
                }
                eprintln!("swipe {w}: line {:?}  others {:?}", app.input, app.swipe_alts);
            }
        }
        // --gestures: the viewer's picture worked as a hand would, through the panel's own pointer and touch handling
        // (wheel, drag, double click, pinch, one-finger pan, swipe, keys), each step's zoom, pan and page printed
        if std::env::args().any(|a| a == "--gestures") {
            let _ = app.panel_picture();
            let z = app.zoom;
            let (bx, by, bw, bh, _, _) = app.view_img.get().expect("a picture in the viewer");
            let (cx, cy) = (bx + bw / 2.0, by + bh / 2.0);
            // Fill coordinates to the surface's (the rail's width added back; the mirror undone)
            let sp = |app: &App, x: f64, y: f64| {
                let probe = app.fill_lx(0.0);
                let sx = if app.fill_lx(10.0) > probe { x - probe } else { probe - x };
                (sx * z, y * z)
            };
            let state = |app: &App, what: &str| {
                let v = app.viewer.as_ref().unwrap();
                eprintln!("{what:<34} zoom {:>5.2}  pan ({:>7.1}, {:>7.1})  page {:?}", v.zoom, v.pan.0, v.pan.1, v.pdf.as_ref().map(|p| p.2 + 1));
            };
            // a frame drawn (a PDF's page changed: drawn here, as the panel's thread would)
            let redraw = |app: &mut App| {
                if let Some(v) = app.viewer.as_mut() {
                    if let (None, Some((src, _, p))) = (&v.image, &v.pdf) {
                        v.image = pdf::render(src, *p, 2.0);
                    }
                }
                let _ = app.panel_picture();
            };
            state(app, "opened");
            // the wheel, three notches in, over a point right of and above the centre
            let p = sp(app, cx + bw / 4.0, cy - bh / 4.0);
            app.pointer_event(Ptr::Motion, p);
            for _ in 0..3 {
                app.pointer_event(Ptr::Axis { value120: -120, absolute: 0.0 }, p);
            }
            state(app, "wheel x3 in (right, above)");
            redraw(app);
            // the mouse dragging it 120 right, 80 down
            let (a, b) = (sp(app, cx, cy), sp(app, cx + 120.0, cy + 80.0));
            app.pointer_event(Ptr::Motion, a);
            app.pointer_event(Ptr::Press, a);
            for k in 1..=10 {
                let t = k as f64 / 10.0;
                app.pointer_event(Ptr::Motion, (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            }
            app.pointer_event(Ptr::Release, b);
            state(app, "mouse drag (+120, +80)");
            // a double click: back to fit
            redraw(app);
            app.last_tap = None;
            for _ in 0..2 {
                app.pointer_event(Ptr::Press, a);
                app.pointer_event(Ptr::Release, a);
            }
            state(app, "double click (zoomed: to fit)");
            // two fingers spread from 100 apart to 300 apart about the centre, then moved 50 up together
            redraw(app);
            let f = |app: &App, x: f64, y: f64| sp(app, x, y);
            app.touch_down(1, f(app, cx - 50.0, cy));
            app.touch_down(2, f(app, cx + 50.0, cy));
            for k in 1..=10 {
                let d = 50.0 + 100.0 * k as f64 / 10.0;
                app.touch_motion(1, f(app, cx - d, cy));
                app.touch_motion(2, f(app, cx + d, cy));
            }
            state(app, "pinch out 100 -> 300 apart");
            for k in 1..=5 {
                let up = 10.0 * k as f64;
                app.touch_motion(1, f(app, cx - 150.0, cy - up));
                app.touch_motion(2, f(app, cx + 150.0, cy - up));
            }
            state(app, "both fingers 50 up");
            app.touch_up(1);
            app.touch_up(2);
            state(app, "fingers lifted");
            // one finger panning 100 left
            redraw(app);
            app.touch_down(3, f(app, cx, cy));
            for k in 1..=10 {
                app.touch_motion(3, f(app, cx - 10.0 * k as f64, cy));
            }
            app.touch_up(3);
            state(app, "one finger 100 left");
            // pinch back in, past fit
            redraw(app);
            let wide = (bw * 0.45).min(200.0);
            app.touch_down(4, f(app, cx - wide, cy));
            app.touch_down(5, f(app, cx + wide, cy));
            app.touch_motion(4, f(app, cx - 20.0, cy));
            app.touch_motion(5, f(app, cx + 20.0, cy));
            app.touch_up(4);
            app.touch_up(5);
            state(app, "pinch in to 40 apart (floors at fit)");
            // at fit: a finger swiped 200 left pages a PDF on
            redraw(app);
            app.touch_down(6, f(app, cx + 100.0, cy));
            for k in 1..=10 {
                app.touch_motion(6, f(app, cx + 100.0 - 20.0 * k as f64, cy));
            }
            app.touch_up(6);
            state(app, "swipe 200 left at fit");
            // a double tap: 2.5x about the tap
            redraw(app);
            for i in 7..9 {
                app.touch_down(i, f(app, cx - 100.0, cy - 100.0));
                app.touch_up(i);
            }
            state(app, "double tap (left, above)");
            // the wheel out past fit
            let p = sp(app, cx, cy);
            for _ in 0..12 {
                app.pointer_event(Ptr::Axis { value120: 120, absolute: 0.0 }, p);
            }
            state(app, "wheel x12 out");
            // the PDF's pages: PAGE + by its button (the hit region drawn), then a pan clamped at the edge
            redraw(app);
            if app.viewer.as_ref().is_some_and(|v| v.pdf.is_some()) {
                // the side bar's buttons: NEXT clicked, then PREV tapped (where they were drawn)
                let at = |app: &App, d: i32| {
                    app.hits.borrow().iter().find(|r| matches!(r.4, Hit::ViewPage(k) if k == d)).map(|(x, y, w, hh, _)| ((x + w / 2.0) * z, (y + hh / 2.0) * z)).expect("the button drawn")
                };
                let p = at(app, 1);
                app.pointer_event(Ptr::Motion, p);
                app.pointer_event(Ptr::Press, p);
                app.pointer_event(Ptr::Release, p);
                state(app, "side bar NEXT clicked");
                redraw(app);
                let p = at(app, -1);
                app.touch_down(20, p);
                app.touch_up(20);
                state(app, "side bar PREV tapped");
                redraw(app);
            }
            redraw(app);
            app.view_zoom_to(3.0, None);
            app.view_pan_by((5000.0, 5000.0));
            state(app, "zoom 3, panned far (clamped)");
            if app.viewer.as_ref().is_some_and(|v| v.pdf.is_some()) {
                app.view_pan_by((-150.0, -200.0));
                state(app, "then panned (-150, -200)");
                app.pdf_step(-1);
                state(app, "previous page (zoom, pan kept)");
            }
            // the PDF's page (drawn on a thread in the panel): drawn here, the frame being one
            if let Some(v) = app.viewer.as_mut() {
                if let Some((src, _, p)) = &v.pdf {
                    v.image = pdf::render(src, *p, 5.0);
                }
            }
        }
        let t0 = std::time::Instant::now();
        let mut pic = app.panel_picture();
        if std::env::var_os("AGENTS_WIDGET_PROFILE").is_some() {
            eprintln!("snapshot paint: {:.1} ms", t0.elapsed().as_secs_f64() * 1000.0);
            // the frames after the first (warm caches): what scrolling pays a frame
            for _ in 0..4 {
                let k = app.scale.max(1);
                let surf = ImageSurface::create(Format::ARgb32, app.width as i32 * k, app.height as i32 * k).expect("surface");
                let cr = Cr::new(&surf).expect("cr");
                let z = k as f64 * app.zoom;
                cr.scale(z, z);
                let t = std::time::Instant::now();
                app.paint(&cr, app.width as f64 / app.zoom, app.height as f64 / app.zoom);
                surf.flush();
                eprintln!("paint again: {:.1} ms", t.elapsed().as_secs_f64() * 1000.0);
            }
            pic = pic.or_else(|| app.panel_picture());
        }
        match pic {
            Some(p) => {
                // another filesystem (the picture is made in the runtime dir): copied instead
                if fs::rename(&p, &out).is_err() {
                    let _ = fs::copy(&p, &out).and_then(|_| fs::remove_file(&p));
                }
                println!("{out}");
            }
            None => eprintln!("snapshot failed"),
        }
    }
    Ok(())
}

impl App {
    /// What a reader thread sent: the bus, a reply, a transcript, a filed bug...
    fn on_msg(&mut self, m: Msg) {
    match m {
        Msg::Snapshot(s) => {
            if s == self.snap {
                return; // nothing changed: nothing to draw
            }
            self.keep_selection(|a| a.snap = s);
        }
        Msg::Usage(u) => self.usage = Some(u),
        Msg::Delivered(id, r) => {
            match r {
                Ok(said) => {
                    self.outbox.retain(|o| o.id != id);
                    self.reload_messages();
                    self.status = said;
                }
                Err(why) => {
                    play(Snd::Denied);
                    self.status = format!("not sent: {why}  ·  RESEND sends it again");
                    if let Some(o) = self.outbox.iter_mut().find(|o| o.id == id) {
                        o.failed = Some(why);
                    }
                }
            }
            save_outbox(&self.outbox);
        }
        Msg::Sent(s) => {
            if s.starts_with("not sent") {
                play(Snd::Denied);
            }
            self.status = s;
        }
        Msg::Heard(r) => {
            self.transcribing = false;
            match r {
                Ok(t) if !t.trim().is_empty() => {
                    // the words go where STT was for: the QA report when its pane is open, else the line
                    let t = t.trim().to_string();
                    self.osk_edit(|a| {
                        let c = a.caret.min(a.input.len());
                        let sep = if c > 0 && !a.input[..c].ends_with([' ', '\n']) { " " } else { "" };
                        a.insert(&format!("{sep}{t}"));
                    });
                    self.status = "heard".into();
                    beep(BEEP_DONE, "done");
                }
                Ok(_) => {
                    self.status = "heard nothing".into();
                    // (a phone's status line is easy to miss: the end is heard either way, as with sttme)
                    if cfg!(droid) {
                        beep(BEEP_DONE, "done");
                    }
                }
                Err(e) => {
                    play(Snd::Denied);
                    self.status = e;
                }
            }
            self.needs_redraw = true;
        }
        Msg::Health(h) => {
            self.health = h;
            if !self.menu_open {
                return;
            }
        }
        #[cfg(api_bus)]
        Msg::Restart => sys::restart(self),
        Msg::Tried(r) => self.form_tried(r),
        #[cfg(windows)]
        Msg::Failed(why) => {
            play(Snd::Denied);
            self.status = why;
        }
        Msg::Prog(id, f) => self.prog_frame(id, f),
        Msg::PdfPage(src, page, png) => {
            if let Some(v) = &mut self.viewer {
                if v.pdf.as_ref().is_some_and(|(s, _, p)| *s == src && *p == page) {
                    v.image = Some(png);
                }
            }
        }
        Msg::Spoke => {
            self.speaking_view = false;
        }
        Msg::Updated => {
            if !self.update_ready {
                play(Snd::Alert);
            }
            self.update_ready = true;
            self.status = if cfg!(windows) { "a newer version is out: UPDATE downloads it".into() } else { "a new build is installed: UPDATE restarts into it".into() };
        }
        Msg::Bugs(t, v) => {
            if let Some(q) = self.qa.as_mut().filter(|q| q.target == t) {
                q.bugs = Some(v);
            }
        }
        Msg::QaShot(p) => {
            if let Some(q) = &mut self.qa {
                q.busy = false;
                match p {
                    Some(p) => q.files.push(p),
                    None => {
                        play(Snd::Denied);
                        self.status = "the screenshot failed".into();
                    }
                }
            }
            self.show(true);
        }
        Msg::Filed(r) => match r {
            Ok(id) => {
                self.status = format!("filed {id}");
                self.qa = None;
                self.menu_t = Some(std::time::Instant::now());
            }
            Err(e) => {
                play(Snd::Denied);
                self.status = format!("not filed: {e}");
                if let Some(q) = &mut self.qa {
                    q.busy = false;
                }
            }
        },
        Msg::BugText(id, text, pic) => self.open_viewer(format!("bug {id}"), text, pic),
        Msg::Traffic(e) if e.space != current_space() => return, // another space's tap: not shown here
        Msg::History(sp, _) if sp != current_space() => return,
        Msg::History(_, mut all) => {
            // with what the tap saw meanwhile: one of each, in order
            all.append(&mut self.traffic);
            all.sort_by_key(|e| e.ts);
            let mut seen = std::collections::HashSet::new();
            all.retain(|e| seen.insert((e.ts, e.from.clone(), e.to.clone(), e.body.chars().take(200).collect::<String>())));
            let over = all.len().saturating_sub(TRAFFIC_MAX);
            self.traffic = all.split_off(over);
            if !self.live || !self.shown() {
                return;
            }
        }
        Msg::Traffic(e) => {
            store::add_bus(&e.space, std::slice::from_ref(&e));
            self.traffic.push(e);
            if self.traffic.len() > TRAFFIC_MAX {
                self.traffic.remove(0);
            }
            if self.scroll > 0 && self.live {
                self.scroll += 1;
            }
            if !self.live || !self.shown() {
                return;
            }
        }
        // an answer to the program running in the viewer: into the program (and kept with the messages)
        Msg::Reply(e) if self.prog_reply(&e) => {
            if e.space == current_space() {
                self.reload_messages();
            }
        }
        Msg::Reply(e) if e.from == self.me_of(&e.space) => {
            // what this panel sent: history only (and shown: sending goes back to the newest)
            if e.space == current_space() {
                self.reload_messages();
                self.to_newest();
            }
        }
        Msg::Reply(e) if e.space != current_space() => {
            // a space not shown: told all the same (with its name), and counted on its button
            let tag = e.space.to_uppercase();
            notify(&e.from, &e.body, e.image(), Some(&tag));
            play(if e.file.is_some() { Snd::MessageFile } else { Snd::Message });
            voice::narrate(&e.from, &spoken_name(&e.from), &e.body, e.file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy()).as_deref());
            *self.hidden_unread.entry(e.space.clone()).or_insert(0) += 1;
            self.status = format!("{tag} · message from {}", short_name(&e.from));
            self.fresh_until = Some(std::time::Instant::now() + Duration::from_secs(6));
            if !self.focused && !self.pinned {
                self.show(false);
                self.hide_at = Some(std::time::Instant::now() + Duration::from_secs(8));
            }
        }
        Msg::Reply(e) => {
            self.reload_messages();
            if self.scroll > 0 && !self.live {
                self.scroll += 1; // scrolled up: what is being read stays put
            }
            notify(&e.from, &e.body, e.image(), None);
            // a message (203), one with a file (202); the alert (222) is for a new build of the panel
            play(if e.file.is_some() { Snd::MessageFile } else { Snd::Message });
            voice::narrate(&e.from, &spoken_name(&e.from), &e.body, e.file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy()).as_deref());
            let from = e.from;
            self.status = format!("message from {}", short_name(&from));
            let _ = &from; // (the conversation shown stays: its button counts what is unread)
            self.fresh_until = Some(std::time::Instant::now() + Duration::from_secs(6));
            // the panel pops up to show it, without the keyboard, and goes again unless opened meanwhile (a
            // pinned panel that is closed stays closed: a window appearing by itself would take a tile)
            if !self.focused && !self.pinned {
                self.show(false);
                self.hide_at = Some(std::time::Instant::now() + Duration::from_secs(8));
            }
        }
    }
        self.needs_redraw = true;
    }

    /// The panel up at start: reopened as it was after a restart that found it open (UPDATE, an install), or shown
    /// when it was run on its own
    #[cfg(linux_desk)]
    fn start(&mut self, daemon: bool) {
    // reopened after a restart that found it open (UPDATE, or the service restarted by an install): as it was, full
    // screen too
    let reopen = fs::read_to_string(reopen_file()).ok();
    if reopen.is_some() {
        let _ = fs::remove_file(reopen_file());
    }
    if reopen.as_deref().is_some_and(|r| r.trim() == "full") {
        self.full = true;
    }
    if !daemon || reopen.is_some() {
        self.show(true);
    }
    }

    /// How long the loop may sleep: no timer at all while idle; a frame every 16 ms only while something moves
    fn wait_time(&self) -> Option<Duration> {
        if self.animating() {
            Some(Duration::from_millis(16))
        } else if self.hide_at.is_some() || self.fresh_until.is_some() {
            Some(Duration::from_millis(250))
        } else if self.shown() && self.update_ready {
            Some(Duration::from_millis(500))
        } else if self.shown() {
            // shown: "5 min ago" moves on - a redraw every 30 s (nothing while hidden)
            Some(Duration::from_secs(30))
        } else {
            None
        }
    }

    /// After the loop woke: the key, timers, easing, a held key repeating
    fn tick(&mut self) {
        if TOGGLE.swap(false, Ordering::SeqCst) {
            self.toggle();
        }
        // the media player: a play waiting on its sound starts; at the end it stops
        if let Some(m) = self.viewer.as_mut().and_then(|v| v.media.as_mut()) {
            if m.tick() {
                self.needs_redraw = true;
            }
        }
        if self.fresh_until.is_some_and(|t| std::time::Instant::now() >= t) {
            self.fresh_until = None;
            self.needs_redraw = true;
        }
        if self.hide_at.is_some_and(|t| std::time::Instant::now() >= t) && !self.focused {
            self.hide();
        }
        if let Some((opening, t)) = self.anim {
            let d = t.elapsed().as_secs_f64();
            if !opening && d >= CLOSE_S {
                self.gone();
            } else if opening && d >= OPEN_S {
                self.anim = None;
                self.needs_redraw = true;
            }
        }
        if self.viewer.as_ref().is_some_and(|v| v.closing.is_some_and(|(t0, dur, _, _)| t0.elapsed().as_secs_f64() >= dur)) {
            self.viewer = None;
            self.needs_redraw = true;
        }
        // the list eases toward where it is scrolled to
        let (px, to) = (self.scroll_px.get(), self.scroll_to.get());
        if (to - px).abs() > 0.5 {
            self.scroll_px.set(px + (to - px) * 0.3);
            self.needs_redraw = true;
        } else if px != to {
            self.scroll_px.set(to);
            self.needs_redraw = true;
        }
        if !self.held && self.pressed.is_some_and(|(_, t)| t.elapsed() >= Duration::from_millis(260)) {
            self.pressed = None;
            self.needs_redraw = true;
        }
        // a held key repeats: after 450 ms, then every 60 ms
        if let Some((hit, at)) = self.repeat.clone() {
            if std::time::Instant::now() >= at {
                self.key_action(&hit);
                self.repeat = Some((hit, std::time::Instant::now() + Duration::from_millis(60)));
            }
        }
        if self.animating() {
            self.needs_redraw = true;
        }
        if self.shown() && (self.last_draw.elapsed() >= Duration::from_secs(30) || (self.update_ready && self.last_draw.elapsed() >= Duration::from_millis(480))) {
            self.needs_redraw = true;
        }
    }

    /// The panel stops
    fn at_exit(&mut self, daemon: bool) {
        // stopped while it was on screen (the service restarted under it: an install): the next one opens it again
        if daemon && TERM.load(Ordering::SeqCst) && self.shown() {
            let _ = fs::write(reopen_file(), if self.full { "full" } else { "1" });
        }
        let _ = fs::remove_file(pid_file());
        for sp in configured_spaces() {
            let _ = fs::remove_file(inbox_dir(&sp).join(format!("{}.jsonl", tap_name())));
        }
    }
}

#[cfg(test)]
mod talk_tests {
    use super::*;

    fn rms(samples: impl Iterator<Item = f64>) -> f64 {
        let mut c = Conditioner::new();
        let v: Vec<f64> = samples.map(|x| c.process(x)).collect();
        (v.iter().map(|x| x * x).sum::<f64>() / v.len() as f64).sqrt()
    }

    #[test]
    fn a_microphones_dc_bias_and_wakeup_pop_are_silence_and_a_voice_comes_through() {
        // the laptop's microphone in a quiet room: a pop, then a constant -0.53
        let quiet = std::iter::repeat_n(-0.9, 300).chain(std::iter::repeat_n(-0.53, 16000));
        let r = rms(quiet);
        assert!(r < TALK_RMS, "silence measured {r}");
        // a voice-band tone over the same bias
        let r = rms((0..16000).map(|i| -0.53 + 0.1 * (2.0 * std::f64::consts::PI * 300.0 * i as f64 / 16000.0).sin()));
        assert!(r > 0.05, "the voice measured {r}");
    }

    #[test]
    fn a_click_finds_the_nearest_place_in_a_text() {
        let rows = vec![(0.0, 20.0, vec![(0, 10.0), (1, 20.0), (2, 30.0)]), (20.0, 40.0, vec![(3, 10.0), (4, 20.0)])];
        assert_eq!(nearest_caret(&rows, 22.0, 5.0), Some(1));
        assert_eq!(nearest_caret(&rows, 100.0, 25.0), Some(4));
        assert_eq!(nearest_caret(&rows, 0.0, 99.0), Some(3));
        assert_eq!(nearest_caret(&[], 0.0, 0.0), None);
    }

    #[test]
    fn the_trace_rises_with_a_voice_and_falls_quiet() {
        let mut t = Trace::default();
        for _ in 0..10 {
            t.step(0.1);
        }
        assert!(t.bars[33] > 0.9, "{:?}", t.bars[33]);
        for _ in 0..10 {
            t.step(0.0);
        }
        assert_eq!(t.bars[33], 0.0);
    }

    #[test]
    fn a_wav_header_says_16_khz_mono_16_bit() {
        let b = wav16k(&[0, 1, -1]);
        assert_eq!(&b[..4], b"RIFF");
        assert_eq!(u32::from_le_bytes([b[24], b[25], b[26], b[27]]), 16000);
        assert_eq!(b.len(), 44 + 6);
    }
}

#[cfg(test)]
mod browse_tests {
    use super::*;

    #[test]
    fn folders_first_then_newest_files_hidden_left_out() {
        let d = std::env::temp_dir().join(format!("browse-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(d.join("zeta")).unwrap();
        fs::create_dir_all(d.join("Alpha")).unwrap();
        fs::write(d.join("old.txt"), "o").unwrap();
        std::thread::sleep(Duration::from_millis(1100));
        fs::write(d.join("new.png"), "n").unwrap();
        fs::write(d.join(".hidden"), "h").unwrap();
        let b = Browse::open(d.clone());
        let names: Vec<&str> = b.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Alpha", "zeta", "new.png", "old.txt"]);
        assert!(b.err.is_none());
        assert!(Browse::open(d.join("missing")).err.is_some());
        assert_eq!(human_size(1536), "1 KB");
        assert_eq!(human_size(5 << 20), "5.0 MB");
        let _ = fs::remove_dir_all(&d);
    }
}

#[cfg(test)]
mod v2_tests {
    use super::*;

    #[test]
    fn v2_names_read_by_alias() {
        let id = "agent.claude.node1.0f2d757b-eb80-46f2-a8dd-c8df46ba9174";
        // unknown yet: the id's first part
        assert_eq!(short_name(id), "0f2d757b · claude on node1");
        set_alias(id, "boatcad");
        assert_eq!(short_name(id), "boatcad · claude on node1");
        // a full path names itself
        assert_eq!(short_name(&format!("{id}.alias.frank")), "frank · claude on node1");
        // v1 names as they were
        assert_eq!(short_name("agent.codex.node2.render-farm"), "render-farm · codex on node2");
        // panels, v1 and v2
        assert!(is_panel("panel.phone"));
        assert!(is_panel("panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57"));
        assert!(!is_panel("panel.phone.x.alias.max"));
        set_alias("panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57", "max");
        assert_eq!(short_name("panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57"), "max (panel on phone)");
        // the rail: by alias, never the id
        assert_eq!(rail_lines(id), ("BOATCAD".into(), "CLAUDE · NODE1".into()));
        assert_eq!(rail_lines("agent.claude.node1.1a2b3c4d-0000-4000-8000-000000000000"), ("1A2B3C4D".into(), "CLAUDE · NODE1".into()));
        assert_eq!(rail_lines("agent.codex.node2.render-farm"), ("RENDER-FARM".into(), "CODEX · NODE2".into()));
        assert_eq!(rail_lines("panel.phone.7c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57"), ("MAX".into(), "PANEL".into()));
        assert_eq!(rail_lines("panel.tablet.9c2f9e4a-5b1d-4e8a-9f3c-2d6b8a1e0f57"), ("TABLET".into(), "PANEL".into()));
        assert_eq!(rail_lines("panel.laptop"), ("LAPTOP".into(), "PANEL".into()));
    }

    #[test]
    fn receive_kinds_are_named_by_their_spec() {
        let k = receive_kinds();
        assert!(k.iter().any(|(n, _)| n.starts_with("markdown-") && n.len() == "markdown-".len() + 4));
        // every platform: programs, PDFs, any file
        assert!(k.iter().any(|(n, _)| *n == prog::spec_name()));
        assert!(k.iter().any(|(n, _)| n.starts_with("pdf-")) && k.iter().any(|(n, _)| n.starts_with("file-")));
    }
}

#[cfg(test)]
mod caret_tests {
    use super::*;

    #[test]
    fn the_caret_steps_a_character_at_a_time_and_stays_in_the_text() {
        let s = "aé日b";
        assert_eq!(caret_step(s, 0, 1), 1);
        assert_eq!(caret_step(s, 1, 1), 3);
        assert_eq!(caret_step(s, 1, 2), 6);
        assert_eq!(caret_step(s, 6, -1), 3);
        assert_eq!(caret_step(s, 2, 0), 1);
        assert_eq!(caret_step(s, 0, -5), 0);
        assert_eq!(caret_step(s, 3, 99), s.len());
    }
}
