//! What a program reaches beyond drawing (specs/lcars-ts.md), the way vibe_irix's scripts do: the files of its bundle
//! (a NAME.lcars: a gzipped tar of the program and its files) and its TypeScript modules, standalone WebAssembly run by
//! wasmi (interpreted, metered by fuel), its own settings and folder, and folders the person allowed it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use boa_engine::{js_string, Context, JsData, JsNativeError, JsResult, JsValue, NativeFunction};
use boa_gc::{Finalize, Trace};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use wasmi::{Config, Engine, Extern, Instance, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, Val, ValType};

/// A bundle: as sent (gzipped) and unpacked
pub(crate) const MAX_BUNDLE: usize = 32 << 20;
const MAX_UNPACKED: u64 = 128 << 20;
const MAX_ENTRIES: usize = 4096;
/// one read or write of a file, and one copy in or out of a module's memory
const MAX_FILE: usize = 32 << 20;
const TRANSFER_LIMIT: usize = 1 << 20;
const MAX_MODULE: usize = 16 << 20;
const MEMORY_LIMIT: usize = 64 << 20;
const MAX_MODULES: usize = 4;
const FUEL: u64 = 20_000_000;

fn sha_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Where the panel keeps what programs have: unpacked bundles, their settings, their own folders, the folders allowed
pub(crate) fn programs_dir() -> PathBuf {
    #[cfg(test)]
    if let Some(d) = TEST_DIR.with(|d| d.borrow().clone()) {
        return d;
    }
    super::settings_file().with_file_name("programs")
}

#[cfg(test)]
thread_local!(static TEST_DIR: RefCell<Option<PathBuf>> = const { RefCell::new(None) });

/// A bundle, unpacked
pub(crate) struct Bundle {
    pub root: PathBuf,
    /// the program: its file in the bundle and its text
    pub main: String,
    pub source: String,
    /// of the .lcars as sent
    pub hash: String,
}

/// A path inside a bundle or an allowed folder: relative, no `..`, no root; `./` and empty parts dropped
pub(crate) fn clean_rel(p: &str) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for c in Path::new(&p.replace('\\', "/")).components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return Err(format!("{p}: only paths inside (no .., no /)")),
        }
    }
    Ok(out)
}

/// The files of a gzipped tar: (path, bytes), regular files only (folders implied, links refused), within the limits
pub(crate) fn untar(gz: &[u8]) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    if gz.len() > MAX_BUNDLE {
        return Err(format!("the bundle is larger than {} MB", MAX_BUNDLE >> 20));
    }
    let mut tar = Vec::new();
    flate2::read::GzDecoder::new(gz).take(MAX_UNPACKED + (1 << 20)).read_to_end(&mut tar).map_err(|e| format!("not a gzipped tar: {e}"))?;
    let field = |b: &[u8]| String::from_utf8_lossy(b.split(|c| *c == 0).next().unwrap_or(&[])).to_string();
    let octal = |b: &[u8]| u64::from_str_radix(field(b).trim(), 8).unwrap_or(0);
    let (mut files, mut total, mut at) = (Vec::new(), 0u64, 0usize);
    let mut long_name: Option<String> = None;
    while at + 512 <= tar.len() {
        let h = &tar[at..at + 512];
        if h.iter().all(|b| *b == 0) {
            break;
        }
        let size = octal(&h[124..136]) as usize;
        let kind = h[156];
        let data_at = at + 512;
        let data = tar.get(data_at..data_at + size).ok_or("the tar is cut short")?;
        at = data_at + size.div_ceil(512) * 512;
        let mut name = field(&h[0..100]);
        if &h[257..262] == b"ustar" {
            let prefix = field(&h[345..500]);
            if !prefix.is_empty() {
                name = format!("{prefix}/{name}");
            }
        }
        match kind {
            // GNU long name, pax header: the next entry's name
            b'L' => {
                long_name = Some(field(data));
                continue;
            }
            b'x' => {
                let text = String::from_utf8_lossy(data);
                long_name = text.lines().find_map(|l| l.split_once(" path=").map(|(_, p)| p.to_string())).or(long_name);
                continue;
            }
            b'g' => continue,
            _ => {}
        }
        if let Some(n) = long_name.take() {
            name = n;
        }
        match kind {
            b'0' | 0 | b'7' => {}
            b'5' => continue,
            b'1' | b'2' => return Err(format!("{name}: links are not allowed in a bundle")),
            _ => continue,
        }
        let rel = clean_rel(&name)?;
        // (macOS's resource forks)
        if rel.as_os_str().is_empty() || rel.file_name().is_some_and(|f| f.to_string_lossy().starts_with("._")) {
            continue;
        }
        total += size as u64;
        if total > MAX_UNPACKED || files.len() >= MAX_ENTRIES {
            return Err(format!("the bundle unpacks to more than {} MB or {MAX_ENTRIES} files", MAX_UNPACKED >> 20));
        }
        files.push((rel, data.to_vec()));
    }
    // made from a folder (tar czf x.lcars dir): that folder's insides
    let top: Vec<_> = files.iter().map(|(p, _)| p.components().next().map(|c| c.as_os_str().to_owned())).collect();
    if files.iter().all(|(p, _)| p.components().count() > 1) && top.windows(2).all(|w| w[0] == w[1]) {
        for (p, _) in &mut files {
            *p = p.components().skip(1).collect();
        }
    }
    Ok(files)
}

/// The program a bundle runs: main.lcars.ts, else its one NAME.lcars.ts at the top
fn main_of(files: &[(PathBuf, Vec<u8>)]) -> Result<String, String> {
    let tops: Vec<String> = files
        .iter()
        .filter(|(p, _)| p.components().count() == 1)
        .map(|(p, _)| p.to_string_lossy().to_string())
        .filter(|n| n.to_ascii_lowercase().ends_with(".lcars.ts"))
        .collect();
    if let Some(m) = tops.iter().find(|n| n.eq_ignore_ascii_case("main.lcars.ts")) {
        return Ok(m.clone());
    }
    match &tops[..] {
        [one] => Ok(one.clone()),
        [] => Err("the bundle has no NAME.lcars.ts at its top".into()),
        _ => Err("the bundle has more than one .lcars.ts at its top: call the one to run main.lcars.ts".into()),
    }
}

/// A bundle file (NAME.lcars): unpacked once (by its sha-256) where programs are kept
pub(crate) fn open_bundle(path: &Path) -> Result<Bundle, String> {
    let gz = fs::read(path).map_err(|e| e.to_string())?;
    let hash = sha_hex(&gz);
    let root = programs_dir().join("bundles").join(&hash[..16]);
    let done = root.join(".unpacked");
    let main = if done.exists() {
        fs::read_to_string(&done).map_err(|e| e.to_string())?
    } else {
        let files = untar(&gz)?;
        let main = main_of(&files)?;
        let _ = fs::remove_dir_all(&root);
        for (rel, data) in &files {
            let to = root.join(rel);
            if let Some(d) = to.parent() {
                fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            fs::write(&to, data).map_err(|e| e.to_string())?;
        }
        fs::write(&done, &main).map_err(|e| e.to_string())?;
        main
    };
    let source = fs::read_to_string(root.join(&main)).map_err(|e| format!("{main}: {e}"))?;
    Ok(Bundle { root, main, source, hash })
}

/// A folder named by a program: `~/…` from home, else as given (absolute)
pub(crate) fn folder_of(p: &str) -> Option<PathBuf> {
    let p = p.trim();
    let path = if p == "~" {
        super::home()
    } else if let Some(rest) = p.strip_prefix("~/") {
        super::home().join(rest)
    } else {
        PathBuf::from(p)
    };
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return None;
    }
    Some(path)
}

fn grants_file() -> PathBuf {
    programs_dir().join("folders.json")
}

/// ALWAYS ALLOW for a folder: this code (sha-256) may use it (to write in it, if so)
pub(crate) fn folder_allowed(hash: &str, dir: &Path, write: bool) -> bool {
    let v: Vec<Value> = fs::read_to_string(grants_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v.iter().any(|g| g["sha256"] == hash && g["dir"].as_str() == Some(&dir.to_string_lossy()) && (g["write"] == true || !write))
}

pub(crate) fn allow_folder(hash: &str, dir: &Path, write: bool) {
    let mut v: Vec<Value> = fs::read_to_string(grants_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    v.retain(|g| !(g["sha256"] == hash && g["dir"].as_str() == Some(&dir.to_string_lossy())));
    v.push(json!({"sha256": hash, "dir": dir.to_string_lossy(), "write": write}));
    let _ = fs::create_dir_all(programs_dir());
    let _ = fs::write(grants_file(), serde_json::to_string_pretty(&v).unwrap_or_default());
}

/// A program's name as a folder's: its settings and its own folder are kept by it (a newer version keeps them)
pub(crate) fn slug(title: &str) -> String {
    let s: String = title.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    let s = s.trim_matches('-').to_string();
    if s.is_empty() { "program".into() } else { s.chars().take(60).collect() }
}

/// What a program's host knows
pub(crate) struct HostCfg {
    /// its bundle, unpacked (none: a lone .lcars.ts, which has no files)
    pub root: Option<PathBuf>,
    pub main: String,
    pub slug: String,
}

#[derive(Trace, Finalize, JsData)]
struct Host {
    #[unsafe_ignore_trace]
    st: RefCell<HostState>,
}

struct HostState {
    cfg: HostCfg,
    /// folders it may use: (path, may write); 0 is its own
    grants: Vec<(PathBuf, bool)>,
    engine: Engine,
    next: u32,
    modules: BTreeMap<u32, Loaded>,
}

struct Loaded {
    store: Store<StoreLimits>,
    instance: Instance,
}

/// The host's calls, as the runtime's __lcarsHost and __wasmRequest
pub(crate) fn install(cx: &mut Context, cfg: HostCfg) -> Result<(), String> {
    let mut config = Config::default();
    config.consume_fuel(true);
    let own = programs_dir().join("data").join(&cfg.slug);
    cx.insert_data(Host { st: RefCell::new(HostState { cfg, grants: vec![(own, true)], engine: Engine::new(&config), next: 0, modules: BTreeMap::new() }) });
    cx.register_global_builtin_callable(js_string!("__lcarsHost"), 1, NativeFunction::from_fn_ptr(host_call)).map_err(|e| e.to_string())?;
    cx.register_global_builtin_callable(js_string!("__wasmRequest"), 1, NativeFunction::from_fn_ptr(wasm_call)).map_err(|e| e.to_string())
}

/// Each evaluation (a frame, an event) gives every module its fuel again
pub(crate) fn reset_budget(cx: &Context) {
    if let Some(h) = cx.get_data::<Host>() {
        for m in h.st.borrow_mut().modules.values_mut() {
            let _ = m.store.set_fuel(FUEL);
        }
    }
}

/// The person allowed a folder: the program may use it from now on
pub(crate) fn grant(cx: &Context, dir: PathBuf, write: bool) -> usize {
    let Some(h) = cx.get_data::<Host>() else { return 0 };
    let mut st = h.st.borrow_mut();
    st.grants.push((dir, write));
    st.grants.len() - 1
}

fn call<F: FnOnce(&mut HostState, Value) -> Result<Value, String>>(args: &[JsValue], cx: &mut Context, f: F) -> JsResult<JsValue> {
    let err = |s: String| JsNativeError::error().with_message(s);
    let text = args.first().ok_or_else(|| err("no request".into()))?.to_string(cx)?.to_std_string_escaped();
    if text.len() > 8 * MAX_FILE {
        return Err(err("request too large".into()).into());
    }
    let req: Value = serde_json::from_str(&text).map_err(|e| err(e.to_string()))?;
    let h = cx.get_data::<Host>().ok_or_else(|| err("no host".into()))?;
    let out = f(&mut h.st.borrow_mut(), req).map_err(err)?;
    Ok(js_string!(out.to_string()).into())
}

fn host_call(_: &JsValue, args: &[JsValue], cx: &mut Context) -> JsResult<JsValue> {
    call(args, cx, |st, r| st.host(r))
}

fn wasm_call(_: &JsValue, args: &[JsValue], cx: &mut Context) -> JsResult<JsValue> {
    call(args, cx, |st, r| st.wasm(r))
}

fn bytes_of(v: &Value) -> Result<Vec<u8>, String> {
    serde_json::from_value(v.clone()).map_err(|_| "bytes must be an array of 0-255".to_string())
}

fn entries(dir: &Path) -> Result<Value, String> {
    let mut out: Vec<Value> = fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| {
            let m = e.metadata().ok();
            let at = m.as_ref().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
            json!({"name": e.file_name().to_string_lossy(), "dir": m.as_ref().is_some_and(|m| m.is_dir()), "size": m.as_ref().map_or(0, |m| m.len()), "modified": at})
        })
        .collect();
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    Ok(Value::Array(out))
}

fn read_capped(p: &Path) -> Result<Vec<u8>, String> {
    let len = fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?.len();
    if len as usize > MAX_FILE {
        return Err(format!("{}: larger than {} MB", p.display(), MAX_FILE >> 20));
    }
    fs::read(p).map_err(|e| e.to_string())
}

impl HostState {
    /// A file of the bundle (relative to the program's folder in it, or to `from`, a module's)
    fn in_bundle(&self, p: &str, from: &str) -> Result<PathBuf, String> {
        let root = self.cfg.root.as_ref().ok_or("a lone .lcars.ts has no files: send a .lcars bundle")?;
        let rel = match p.strip_prefix('/') {
            Some(abs) => clean_rel(abs)?,
            None if from.is_empty() => clean_rel(p)?,
            None => clean_rel(&format!("{from}/{p}"))?,
        };
        Ok(root.join(rel))
    }

    fn host(&mut self, r: Value) -> Result<Value, String> {
        let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
        match s("op").as_str() {
            "asset" => {
                let p = self.in_bundle(&s("path"), &s("from"))?;
                let b = read_capped(&p)?;
                Ok(if s("as") == "text" { json!(String::from_utf8_lossy(&b)) } else { json!(b) })
            }
            "assets" => {
                let Some(root) = &self.cfg.root else { return Ok(json!([])) };
                let mut out = vec![];
                let mut todo = vec![root.clone()];
                while let Some(d) = todo.pop() {
                    for e in fs::read_dir(&d).map_err(|e| e.to_string())?.flatten() {
                        let p = e.path();
                        if p.is_dir() {
                            todo.push(p);
                        } else if let Ok(rel) = p.strip_prefix(root) {
                            if rel != Path::new(".unpacked") {
                                out.push(json!(rel.to_string_lossy().replace('\\', "/")));
                            }
                        }
                    }
                }
                out.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                Ok(Value::Array(out))
            }
            // require("./x.ts"): the module's JavaScript, and where it is (for its own requires)
            "module" => {
                let mut p = self.in_bundle(&s("path"), &s("from"))?;
                if !p.exists() && p.extension().is_none() {
                    p.set_extension("ts");
                }
                let root = self.cfg.root.clone().unwrap_or_default();
                let rel = p.strip_prefix(&root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
                let src = fs::read_to_string(&p).map_err(|e| format!("require {}: {e}", s("path")))?;
                let js = if rel.ends_with(".json") { format!("module.exports = {src};") } else { super::prog::compile(&src, &rel)? };
                let dir = Path::new(&rel).parent().map(|d| d.to_string_lossy().to_string()).unwrap_or_default();
                Ok(json!({"js": js, "id": rel, "dir": dir}))
            }
            "settings" => {
                let f = programs_dir().join("settings").join(format!("{}.json", self.cfg.slug));
                let mut v: Value = fs::read_to_string(&f).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
                if let Some(k) = r["set"].as_str() {
                    if r["value"].is_null() {
                        v.as_object_mut().map(|o| o.remove(k));
                    } else {
                        v[k] = r["value"].clone();
                    }
                    let text = v.to_string();
                    if text.len() > TRANSFER_LIMIT {
                        return Err("settings: more than 1 MB".into());
                    }
                    let _ = fs::create_dir_all(f.parent().unwrap_or(Path::new(".")));
                    fs::write(&f, text).map_err(|e| e.to_string())?;
                }
                Ok(v)
            }
            "fs" => self.folder_op(&r),
            o => Err(format!("unknown request {o}")),
        }
    }

    /// An operation in an allowed folder (`grant`), on a path inside it
    fn folder_op(&mut self, r: &Value) -> Result<Value, String> {
        let g = r["grant"].as_u64().unwrap_or(u64::MAX) as usize;
        let (dir, write) = self.grants.get(g).cloned().ok_or("that folder was not allowed")?;
        let rel = clean_rel(r["path"].as_str().unwrap_or(""))?;
        let p = dir.join(&rel);
        let act = r["act"].as_str().unwrap_or("");
        let writes = matches!(act, "write" | "writeText" | "append" | "mkdir" | "remove" | "rename");
        if writes && !write {
            return Err(format!("{}: allowed to read only", dir.display()));
        }
        if g == 0 || (writes && act != "remove") {
            fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        // (a link inside must not lead out)
        if let (Ok(real), Ok(base)) = (p.canonicalize(), dir.canonicalize()) {
            if !real.starts_with(&base) {
                return Err(format!("{}: leads outside the folder", rel.display()));
            }
        }
        let room = |b: &[u8]| if b.len() > MAX_FILE { Err(format!("larger than {} MB", MAX_FILE >> 20)) } else { Ok(()) };
        match act {
            "list" => entries(&p),
            "exists" => Ok(json!(p.exists())),
            "stat" => {
                let m = fs::metadata(&p).map_err(|e| e.to_string())?;
                let at = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
                Ok(json!({"dir": m.is_dir(), "size": m.len(), "modified": at}))
            }
            "read" => Ok(json!(read_capped(&p)?)),
            "readText" => Ok(json!(String::from_utf8_lossy(&read_capped(&p)?))),
            "write" | "writeText" | "append" => {
                let b = if act == "write" { bytes_of(&r["data"])? } else { r["data"].as_str().unwrap_or("").as_bytes().to_vec() };
                room(&b)?;
                if let Some(d) = p.parent() {
                    fs::create_dir_all(d).map_err(|e| e.to_string())?;
                }
                if act == "append" {
                    use std::io::Write;
                    fs::OpenOptions::new().create(true).append(true).open(&p).and_then(|mut f| f.write_all(&b)).map_err(|e| e.to_string())?;
                } else {
                    fs::write(&p, &b).map_err(|e| e.to_string())?;
                }
                Ok(Value::Null)
            }
            "mkdir" => fs::create_dir_all(&p).map(|_| Value::Null).map_err(|e| e.to_string()),
            "remove" => {
                if rel.as_os_str().is_empty() {
                    return Err("the folder itself cannot be removed".into());
                }
                if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) }.map(|_| Value::Null).map_err(|e| e.to_string())
            }
            "rename" => {
                let to = dir.join(clean_rel(r["to"].as_str().unwrap_or(""))?);
                fs::rename(&p, &to).map(|_| Value::Null).map_err(|e| e.to_string())
            }
            a => Err(format!("unknown folder operation {a}")),
        }
    }

    /// WebAssembly, as vibe_irix's scripts have it: load, call, its memory, close
    fn wasm(&mut self, r: Value) -> Result<Value, String> {
        let op = r["op"].as_str().unwrap_or("");
        if op == "load" {
            return self.load(&r);
        }
        let id = r["id"].as_u64().unwrap_or(0) as u32;
        if op == "close" {
            self.modules.remove(&id);
            return Ok(Value::Null);
        }
        let m = self.modules.get_mut(&id).ok_or("the WebAssembly module is closed or unknown")?;
        if op == "call" {
            let args: Vec<Value> = r["args"].as_array().cloned().unwrap_or_default();
            return m.call(r["name"].as_str().unwrap_or(""), args);
        }
        let mem = m.instance.get_memory(&m.store, "memory").ok_or("the module must export its memory as 'memory'")?;
        let e = |e: wasmi::errors::MemoryError| e.to_string();
        let offset = r["offset"].as_u64().unwrap_or(0) as usize;
        match op {
            "read" => {
                let len = r["length"].as_u64().unwrap_or(0) as usize;
                if len > TRANSFER_LIMIT {
                    return Err("a memory copy is at most 1 MB".into());
                }
                let mut b = vec![0; len];
                mem.read(&m.store, offset, &mut b).map_err(e)?;
                Ok(json!(b))
            }
            "write" => {
                let b = bytes_of(&r["bytes"])?;
                if b.len() > TRANSFER_LIMIT {
                    return Err("a memory copy is at most 1 MB".into());
                }
                mem.write(&mut m.store, offset, &b).map_err(e)?;
                Ok(Value::Null)
            }
            "readString" => {
                let data = mem.data(&m.store).get(offset..).ok_or("memory offset out of bounds")?;
                let end = data.iter().take(TRANSFER_LIMIT).position(|b| *b == 0).ok_or("an unterminated or oversized string")?;
                Ok(json!(String::from_utf8_lossy(&data[..end])))
            }
            "writeString" => {
                let mut b = r["text"].as_str().unwrap_or("").as_bytes().to_vec();
                if b.len() >= TRANSFER_LIMIT {
                    return Err("a memory copy is at most 1 MB".into());
                }
                b.push(0);
                mem.write(&mut m.store, offset, &b).map_err(e)?;
                Ok(json!(b.len()))
            }
            "grow" => Ok(json!(mem.grow(&mut m.store, r["pages"].as_u64().unwrap_or(0)).map_err(e)?)),
            o => Err(format!("unknown WebAssembly request {o}")),
        }
    }

    fn load(&mut self, r: &Value) -> Result<Value, String> {
        if self.modules.len() >= MAX_MODULES {
            return Err(format!("at most {MAX_MODULES} WebAssembly modules at once"));
        }
        let bytes = match r["source"].as_str() {
            Some(p) => read_capped(&self.in_bundle(p, r["from"].as_str().unwrap_or(""))?)?,
            None => bytes_of(&r["source"])?,
        };
        if bytes.len() > MAX_MODULE {
            return Err(format!("a WebAssembly module is at most {} MB", MAX_MODULE >> 20));
        }
        let module = Module::new(&self.engine, &bytes).map_err(|e| e.to_string())?;
        let imports: Vec<String> = module.imports().map(|i| format!("{}::{}", i.module(), i.name())).collect();
        if !imports.is_empty() {
            return Err(format!("the module imports {}: only standalone modules (no imports) run", imports.join(", ")));
        }
        let limits = StoreLimitsBuilder::new().memory_size(MEMORY_LIMIT).memories(1).table_elements(16_384).tables(2).instances(1).build();
        let mut store = Store::new(&self.engine, limits);
        store.limiter(|s| s);
        store.set_fuel(FUEL).map_err(|e| e.to_string())?;
        let instance = Linker::new(&self.engine).instantiate_and_start(&mut store, &module).map_err(|e| e.to_string())?;
        self.next += 1;
        let exports: BTreeMap<String, Value> = instance
            .exports(&store)
            .filter_map(|e| {
                let name = e.name().to_owned();
                let Extern::Func(f) = e.into_extern() else { return None };
                let ty = f.ty(&store);
                Some((name, json!({"params": ty.params().iter().map(|v| format!("{v:?}")).collect::<Vec<_>>(), "results": ty.results().iter().map(|v| format!("{v:?}")).collect::<Vec<_>>()})))
            })
            .collect();
        self.modules.insert(self.next, Loaded { store, instance });
        Ok(json!({"id": self.next, "exports": exports}))
    }
}

impl Loaded {
    fn call(&mut self, name: &str, args: Vec<Value>) -> Result<Value, String> {
        let func = self.instance.get_func(&self.store, name).ok_or_else(|| format!("the module has no function {name}"))?;
        let ty = func.ty(&self.store);
        if ty.params().len() != args.len() {
            return Err(format!("{name} takes {} arguments", ty.params().len()));
        }
        let inputs = ty
            .params()
            .iter()
            .zip(args)
            .map(|(t, v)| {
                Ok(match t {
                    ValType::I32 => Val::I32(v.as_i64().and_then(|v| i32::try_from(v).ok()).or_else(|| v.as_f64().filter(|f| f.fract() == 0.0 && f.abs() <= i32::MAX as f64).map(|f| f as i32)).ok_or("expected a 32-bit integer")?),
                    ValType::I64 => Val::I64(v.as_str().ok_or("use a BigInt for i64")?.parse().map_err(|_| "not an i64")?),
                    ValType::F32 => {
                        let f = v.as_f64().ok_or("expected a finite number")? as f32;
                        if !f.is_finite() {
                            return Err("beyond f32".to_string());
                        }
                        Val::F32(f.into())
                    }
                    ValType::F64 => Val::F64(v.as_f64().ok_or("expected a finite number")?.into()),
                    _ => return Err("only numbers pass to WebAssembly".to_string()),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut outputs: Vec<Val> = ty.results().iter().copied().map(Val::default).collect();
        func.call(&mut self.store, &inputs, &mut outputs).map_err(|e| e.to_string())?;
        let num = |f: f64| serde_json::Number::from_f64(f).map(Value::Number).ok_or_else(|| "a result that is not a finite number".to_string());
        outputs
            .into_iter()
            .map(|v| match v {
                Val::I32(v) => Ok(json!(v)),
                Val::I64(v) => Ok(json!(v.to_string())),
                Val::F32(v) => num(f64::from(f32::from(v))),
                Val::F64(v) => num(f64::from(v)),
                _ => Err("only numbers come back from WebAssembly".to_string()),
            })
            .collect::<Result<Vec<_>, String>>()
            .map(Value::Array)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prog::Engine;

    /// A gzipped tar of these files (ustar)
    fn tgz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = Vec::new();
        for (name, data) in files {
            let mut h = [0u8; 512];
            h[..name.len()].copy_from_slice(name.as_bytes());
            h[100..107].copy_from_slice(b"0000644");
            h[124..135].copy_from_slice(format!("{:011o}", data.len()).as_bytes());
            h[156] = b'0';
            h[257..263].copy_from_slice(b"ustar\0");
            h[148..156].copy_from_slice(b"        ");
            let sum: u32 = h.iter().map(|b| *b as u32).sum();
            h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
            tar.extend_from_slice(&h);
            tar.extend_from_slice(data);
            tar.resize(tar.len().div_ceil(512) * 512, 0);
        }
        tar.resize(tar.len() + 1024, 0);
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut gz, &tar).unwrap();
        gz.finish().unwrap()
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lcars-host-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        TEST_DIR.with(|t| *t.borrow_mut() = Some(d.join("programs")));
        d
    }

    fn info() -> Value {
        json!({"from": "agent.x", "allow": ["agent.x"], "limits": {}})
    }

    fn run(e: &mut Engine, code: &str) -> Result<(), String> {
        e.event(&json!({"type": "click", "id": "none"}))?;
        // (code run as an answer would be: through the runtime, in the program's own context)
        e.eval_for_test(code)
    }

    #[test]
    fn bundles_unpack_safely_and_name_their_program() {
        let d = scratch("unpack");
        let ex = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/wasm-demo");
        let files: Vec<(String, Vec<u8>)> = ["main.lcars.ts", "math.ts", "math.wasm", "badge.png"]
            .iter()
            .map(|n| (format!("wasm-demo/{n}"), fs::read(ex.join(n)).unwrap()))
            .collect();
        let refs: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        let path = d.join("123-abcdef12-wasm-demo.lcars");
        fs::write(&path, tgz(&refs)).unwrap();
        let b = open_bundle(&path).unwrap();
        // (made from a folder: its insides)
        assert_eq!(b.main, "main.lcars.ts");
        assert!(b.root.join("math.wasm").exists() && b.source.contains("@title WASM DEMO"));
        assert_eq!(crate::prog::title_of(&path), "WASM DEMO");
        for bad in [&[("../evil.ts", b"x" as &[u8])][..], &[("/etc/x", b"x")], &[("a/../../x", b"x")]] {
            assert!(untar(&tgz(bad)).is_err(), "{bad:?}");
        }
        assert!(main_of(&untar(&tgz(&[("a.lcars.ts", b"1"), ("b.lcars.ts", b"2")])).unwrap()).is_err());
        assert!(main_of(&untar(&tgz(&[("x.txt", b"1")])).unwrap()).is_err());
        assert!(untar(b"not gzip").is_err());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn modules_wasm_resources_settings_and_folders() {
        let d = scratch("engine");
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/wasm-demo");
        let host = || HostCfg { root: Some(root.clone()), main: "main.lcars.ts".into(), slug: "wasm-demo".into() };
        let src = fs::read_to_string(root.join("main.lcars.ts")).unwrap();
        let mut e = Engine::new(&src, "main.lcars.ts", &info(), host()).unwrap();
        let f = e.frame(0.0).unwrap();
        let text = f.root.to_string();
        assert!(text.contains("ADD(20, 22) IN WASM") && text.contains("\"42\""), "{text}");
        assert!(text.contains("Hello from WASM memory") && text.contains("math.wasm"), "{text}");
        assert!(f.canvases.values().any(|ops| ops.iter().any(|o| o[0] == "im" && o[1] == "badge.png")));
        // settings are kept by its name: a second run counts on
        let mut e2 = Engine::new(&src, "main.lcars.ts", &info(), host()).unwrap();
        assert!(e2.frame(0.0).unwrap().root.to_string().contains("run 2"));

        // a folder: asked for, then allowed (to write), then used
        let target = d.join("out");
        run(&mut e, &format!("globalThis.got = null; lcars.files.open({:?}, {{write: true}}).then(f => {{ f.writeText('a/b.txt', 'hi'); got = f.readText('a/b.txt') + ':' + f.list('a').length; }}, e => got = 'no: ' + e.message)", target.to_string_lossy())).unwrap();
        let asks = e.frame(1.0).unwrap().asks;
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0]["write"], true);
        e.event(&json!({"type": "folder", "n": asks[0]["n"], "ok": true, "dir": target.to_string_lossy(), "write": true})).unwrap();
        e.eval_for_test("if (got !== 'hi:1') throw new Error(String(got))").unwrap();
        assert_eq!(fs::read_to_string(target.join("a/b.txt")).unwrap(), "hi");
        // outside it, refused; read-only refuses writes; denied rejects
        assert!(e.eval_for_test("lcars.files.data().readText('../../x')").is_err());
        run(&mut e, "globalThis.ro = null; lcars.files.open('/tmp').then(f => { try { f.writeText('x', 'y'); ro = 'wrote'; } catch (e) { ro = 'refused'; } })").unwrap();
        let n = e.frame(2.0).unwrap().asks[0]["n"].clone();
        e.event(&json!({"type": "folder", "n": n, "ok": true, "dir": "/tmp", "write": false})).unwrap();
        e.eval_for_test("if (ro !== 'refused') throw new Error(String(ro))").unwrap();
        run(&mut e, "globalThis.no = null; lcars.files.open('~/x').then(() => no = 'yes', err => no = err.message)").unwrap();
        let n = e.frame(3.0).unwrap().asks[0]["n"].clone();
        e.event(&json!({"type": "folder", "n": n, "ok": false})).unwrap();
        e.eval_for_test("if (!String(no).startsWith('not-allowed')) throw new Error(String(no))").unwrap();
        // its own folder needs no asking
        e.eval_for_test("lcars.files.data().writeText('k.txt', 'v'); if (lcars.files.data().readText('k.txt') !== 'v') throw new Error('own')").unwrap();
        // ALWAYS ALLOW: kept by this code and folder (a read grant does not cover writing)
        allow_folder("abc", &target, false);
        assert!(folder_allowed("abc", &target, false) && !folder_allowed("abc", &target, true) && !folder_allowed("abd", &target, false));
        assert!(folder_of("~/x").is_some() && folder_of("rel/x").is_none() && folder_of("/a/../b").is_none());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn wasm_numbers_memory_limits_and_fuel() {
        let _d = scratch("wasm");
        let probe: Vec<u8> = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/wasm/probe.wasm")).unwrap();
        let src = format!("const m = lcars.wasm.load({}); lcars.app(() => {{}});", serde_json::to_string(&probe).unwrap());
        let mut e = Engine::new(&src, "p.lcars.ts", &info(), HostCfg { root: None, main: "p.lcars.ts".into(), slug: "probe".into() }).unwrap();
        e.eval_for_test("if (m.exports.add(19, 23) !== 42) throw new Error('add'); if (m.exports.identity(9223372036854775807n) !== 9223372036854775807n) throw new Error('i64'); m.memory.writeString(1024, 'Hello Ω'); if (m.memory.readString(1024) !== 'Hello Ω') throw new Error('memory')").unwrap();
        assert!(e.eval_for_test("m.memory.read(999999999, 4)").is_err());
        assert!(e.eval_for_test("m.memory.grow(1025)").is_err());
        // a runaway loop runs out of fuel, and the panel goes on
        assert!(e.eval_for_test("m.exports.spin()").is_err());
        e.eval_for_test("if (m.exports.add(1, 2) !== 3) throw new Error('after fuel')").unwrap();
        e.eval_for_test("m.close()").unwrap();
        assert!(e.eval_for_test("m.exports.add(1, 2)").is_err());
        assert!(e.eval_for_test("lcars.wasm.load([0, 1, 2])").is_err());
        // a lone program has no files to load from
        assert!(e.eval_for_test("lcars.wasm.load('./x.wasm')").is_err());
    }
}
