//! LCARS TypeScript programs (specs/lcars-ts.md): a program an agent sends runs inside the panel. Oxc compiles its
//! TypeScript, Boa runs it on a thread of its own, and the panel lays out and paints the tree it builds each frame.
//! A program never starts by itself: it arrives as a button, and runs once pressed and confirmed (or its code trusted).
//! It reaches the bus only through bus.publish, to the targets it is allowed (its sender), signed by the panel.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use cairo::Context as Cr;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::*;

/// The spec this runtime implements (its name carries its version: the start of its sha-256)
pub(crate) const SPEC: &str = include_str!("../specs/lcars-ts.md");
const RUNTIME_JS: &str = include_str!("prog_runtime.js");
const MAX_SOURCE: usize = 2 * 1024 * 1024;
const MAX_MESSAGE: usize = 256 * 1024;
const RATE_PER_MIN: u32 = 10;

pub(crate) fn spec_name() -> String {
    format!("lcars-ts-{}", &sha_hex(SPEC.as_bytes())[..4])
}

fn sha_hex(b: &[u8]) -> String {
    Sha256::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// A file that is a program: NAME.lcars.ts, or a bundle NAME.lcars (a gzipped tar of one and its files)
pub(crate) fn is_program(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
        let n = n.to_ascii_lowercase();
        n.ends_with(".lcars.ts") || n.ends_with(".lcars")
    })
}

pub(crate) fn is_bundle(p: &Path) -> bool {
    p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().ends_with(".lcars"))
}

/// The files a bundle carries (its own paths), for the screen before it runs
fn bundle_files(root: &Path) -> Vec<String> {
    let mut out = vec![];
    let mut todo = vec![root.to_path_buf()];
    while let Some(d) = todo.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if let Ok(rel) = p.strip_prefix(root) {
                if rel != Path::new(".unpacked") {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    out.sort();
    out
}

/// The program's code: a lone file's, or the program in a bundle (unpacked once)
fn source_of(path: &Path) -> String {
    if is_bundle(path) {
        return proghost::open_bundle(path).map(|b| b.source).unwrap_or_default();
    }
    fs::read_to_string(path).unwrap_or_default()
}

/// The button a program is shown as: its `// @title` line, else its file's name (kept: a card asks every frame)
pub(crate) fn title_of(path: &Path) -> String {
    static TITLES: std::sync::Mutex<Option<HashMap<PathBuf, String>>> = std::sync::Mutex::new(None);
    if let Some(t) = TITLES.lock().unwrap().get_or_insert_with(HashMap::new).get(path) {
        return t.clone();
    }
    let t = title_read(path);
    TITLES.lock().unwrap().get_or_insert_with(HashMap::new).insert(path.to_path_buf(), t.clone());
    t
}

fn title_read(path: &Path) -> String {
    let src = source_of(path);
    if let Some(t) = src.lines().take(20).find_map(|l| l.trim().strip_prefix("// @title")).map(str::trim).filter(|t| !t.is_empty()) {
        return t.to_uppercase();
    }
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    // the bus keeps a file as TS-HASH8-NAME
    let name = match name.splitn(3, '-').collect::<Vec<_>>()[..] {
        [a, b, rest] if a.chars().all(|c| c.is_ascii_digit()) && b.len() == 8 => rest.to_string(),
        _ => name,
    };
    let lower = name.to_ascii_lowercase();
    let cut = if lower.ends_with(".lcars.ts") { 9 } else if lower.ends_with(".lcars") { 6 } else { 0 };
    name[..name.len() - cut].replace(['-', '_'], " ").to_uppercase()
}

fn trusted_file() -> PathBuf {
    settings_file().with_file_name("trusted-programs.json")
}

pub(crate) fn trusted(hash: &str) -> bool {
    fs::read_to_string(trusted_file()).ok().and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok()).is_some_and(|v| v.iter().any(|h| h == hash))
}

pub(crate) fn trust(hash: &str) {
    let mut v: Vec<String> = fs::read_to_string(trusted_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    if !v.iter().any(|h| h == hash) {
        v.push(hash.to_string());
    }
    let _ = fs::write(trusted_file(), serde_json::to_string_pretty(&v).unwrap_or_default());
}

/// TypeScript to JavaScript (types removed), in memory. Runtime imports are refused: a program is one file.
pub(crate) fn compile(source: &str, name: &str) -> Result<String, String> {
    use oxc::{allocator::Allocator, codegen::Codegen, parser::Parser, semantic::SemanticBuilder, span::SourceType, transformer::{TransformOptions, Transformer}};
    let report = |errors: &[oxc::diagnostics::OxcDiagnostic]| -> Result<(), String> {
        if errors.is_empty() {
            return Ok(());
        }
        Err(errors
            .iter()
            .take(6)
            .map(|e| {
                let at = e.labels.first().map_or(0, |l| l.offset() as usize).min(source.len());
                let at = (0..=at).rev().find(|i| source.is_char_boundary(*i)).unwrap_or(0);
                let line = source[..at].bytes().filter(|b| *b == b'\n').count() + 1;
                format!("{name}:{line}: {e}")
            })
            .collect::<Vec<_>>()
            .join("\n"))
    };
    if source.len() > MAX_SOURCE {
        return Err("the program is larger than 2 MB".into());
    }
    let allocator = Allocator::default();
    let parsed = Parser::new(&allocator, source, SourceType::ts()).parse();
    report(&parsed.diagnostics)?;
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new().with_excess_capacity(2.0).build(&program);
    report(&semantic.diagnostics)?;
    let mut options = TransformOptions::default();
    options.typescript.only_remove_type_imports = true;
    let out = Transformer::new(&allocator, Path::new(name), &options).build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    report(&out.diagnostics)?;
    program.body.retain(|s| !matches!(s, oxc::ast::ast::Statement::ExportNamedDeclaration(d) if d.specifiers.is_empty()));
    if program.body.iter().any(|s| s.is_module_declaration()) {
        return Err(format!("{name}: a program is one file: no imports or exports"));
    }
    Ok(Codegen::new().build(&program).code)
}

/// What the program built this frame
#[derive(Debug, Default)]
pub(crate) struct Frame {
    pub title: String,
    pub root: Value,
    pub canvases: HashMap<String, Vec<Value>>,
    pub animate: bool,
    pub publish: Vec<Value>,
    /// folders it asked for (lcars.files.open): {n, path, write}
    pub asks: Vec<Value>,
    pub logs: Vec<String>,
    /// the program set bus.onmessage (else the panel shows an answer to it itself)
    pub listens: bool,
}

enum In {
    Event(Value),
    Stop,
}

/// A running program: its thread is told to stop when this is dropped
pub(crate) struct Handle {
    tx: mpsc::Sender<In>,
    pub id: u64,
}

impl Handle {
    pub fn send(&self, e: Value) {
        let _ = self.tx.send(In::Event(e));
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.tx.send(In::Stop);
    }
}

/// A program's JavaScript context: its runtime, its code, and the frames it builds
pub(crate) struct Engine {
    cx: boa_engine::Context,
}

impl Engine {
    pub fn new(source: &str, name: &str, info: &Value, host: proghost::HostCfg) -> Result<Engine, String> {
        let js = compile(source, name)?;
        let mut cx = boa_engine::Context::default();
        proghost::install(&mut cx, host)?;
        cx.runtime_limits_mut().set_loop_iteration_limit(20_000_000);
        cx.runtime_limits_mut().set_recursion_limit(256);
        cx.runtime_limits_mut().set_stack_size_limit(64 * 1024);
        let mut e = Engine { cx };
        e.eval(RUNTIME_JS).map_err(|e| format!("runtime: {e}"))?;
        e.eval(&format!("__rt.init({info}); undefined")).map_err(|e| format!("runtime: {e}"))?;
        e.eval(&js)?;
        Ok(e)
    }

    fn eval(&mut self, code: &str) -> Result<Value, String> {
        use boa_engine::Source;
        proghost::reset_budget(&self.cx);
        let v = self.cx.eval(Source::from_bytes(code)).map_err(|e| e.to_string())?;
        self.cx.run_jobs().map_err(|e| e.to_string())?;
        match v.as_string() {
            Some(s) => serde_json::from_str(&s.to_std_string_escaped()).map_err(|e| e.to_string()),
            None => Ok(Value::Null),
        }
    }

    #[cfg(test)]
    pub fn eval_for_test(&mut self, code: &str) -> Result<(), String> {
        self.eval(&format!("{code}; undefined")).map(|_| ())
    }

    pub fn event(&mut self, e: &Value) -> Result<(), String> {
        // a folder allowed: the host lets it in before the program hears
        if e["type"] == "folder" && e["ok"] == true {
            let mut e = e.clone();
            let dir = PathBuf::from(e["dir"].as_str().unwrap_or(""));
            e["grant"] = json!(proghost::grant(&self.cx, dir, e["write"] == true));
            return self.eval(&format!("__rt.event({e}); undefined")).map(|_| ());
        }
        self.eval(&format!("__rt.event({e}); undefined")).map(|_| ())
    }

    pub fn frame(&mut self, ms: f64) -> Result<Frame, String> {
        let f = self.eval(&format!("__rt.frame({ms})"))?;
        Ok(Frame {
            title: f["title"].as_str().unwrap_or("PROGRAM").to_string(),
            root: f["root"].clone(),
            canvases: f["canvases"].as_object().map(|o| o.iter().map(|(k, v)| (k.clone(), v.as_array().cloned().unwrap_or_default())).collect()).unwrap_or_default(),
            animate: f["animate"].as_bool().unwrap_or(false),
            publish: f["publish"].as_array().cloned().unwrap_or_default(),
            asks: f["asks"].as_array().cloned().unwrap_or_default(),
            logs: f["logs"].as_array().map(|a| a.iter().filter_map(|l| l.as_str().map(String::from)).collect()).unwrap_or_default(),
            listens: f["listens"].as_bool().unwrap_or(false),
        })
    }
}

/// In a page (one thread): the programs running, each stepped a turn at a time by `pump`
#[cfg(web)]
struct WebRun {
    id: u64,
    eng: Engine,
    rx: mpsc::Receiver<In>,
    out: Sender<Msg>,
    t0: std::time::Instant,
    animate: bool,
    last: Option<std::time::Instant>,
}

#[cfg(web)]
thread_local! {
    static RUNS: RefCell<Vec<WebRun>> = const { RefCell::new(Vec::new()) };
}

/// A turn of every program running in the page: its input, then a frame when there was input, or 30 a second while
/// it animates. True while one animates (the page then comes back in 33 ms)
#[cfg(web)]
pub(crate) fn pump() -> bool {
    RUNS.with(|runs| {
        let mut runs = runs.borrow_mut();
        let mut animating = false;
        runs.retain_mut(|r| {
            let mut input = false;
            while let Ok(m) = r.rx.try_recv() {
                match m {
                    In::Stop => return false,
                    In::Event(e) => {
                        input = true;
                        if let Err(e) = r.eng.event(&e) {
                            let _ = r.out.send(Msg::Prog(r.id, Err(e)));
                            return false;
                        }
                    }
                }
            }
            let due = r.last.is_none() || input || (r.animate && r.last.is_some_and(|t| t.elapsed() >= Duration::from_millis(33)));
            if due {
                match r.eng.frame(r.t0.elapsed().as_secs_f64() * 1000.0) {
                    Ok(f) => {
                        r.animate = f.animate;
                        r.last = Some(std::time::Instant::now());
                        if r.out.send(Msg::Prog(r.id, Ok(f))).is_err() {
                            return false;
                        }
                    }
                    Err(e) => {
                        let _ = r.out.send(Msg::Prog(r.id, Err(e)));
                        return false;
                    }
                }
            }
            animating |= r.animate;
            true
        });
        animating
    })
}

/// Start a program: on a thread of its own (in a page, stepped between frames); its frames (or its error) come to the
/// panel as Msg::Prog
#[cfg(web)]
pub(crate) fn start(id: u64, source: String, name: String, info: Value, host: proghost::HostCfg, out: Sender<Msg>) -> Handle {
    let (tx, rx) = mpsc::channel::<In>();
    match Engine::new(&source, &name, &info, host) {
        Ok(eng) => RUNS.with(|r| r.borrow_mut().push(WebRun { id, eng, rx, out, t0: std::time::Instant::now(), animate: false, last: None })),
        Err(e) => {
            let _ = out.send(Msg::Prog(id, Err(e)));
        }
    }
    Handle { tx, id }
}

/// Start a program on a thread of its own; its frames (or its error) come to the panel as Msg::Prog
#[cfg(not(web))]
pub(crate) fn start(id: u64, source: String, name: String, info: Value, host: proghost::HostCfg, out: Sender<Msg>) -> Handle {
    let (tx, rx) = mpsc::channel::<In>();
    std::thread::spawn(move || {
        let fail = |e: String| {
            let _ = out.send(Msg::Prog(id, Err(e)));
        };
        let mut eng = match Engine::new(&source, &name, &info, host) {
            Ok(e) => e,
            Err(e) => return fail(e),
        };
        let t0 = std::time::Instant::now();
        loop {
            let frame = match eng.frame(t0.elapsed().as_secs_f64() * 1000.0) {
                Ok(f) => f,
                Err(e) => return fail(e),
            };
            let animate = frame.animate;
            if out.send(Msg::Prog(id, Ok(frame))).is_err() {
                return;
            }
            // the next frame: at once for input, 30 a second while it animates, else when something happens
            let first = if animate {
                match rx.recv_timeout(Duration::from_millis(33)) {
                    Ok(m) => Some(m),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(_) => return,
                }
            } else {
                match rx.recv() {
                    Ok(m) => Some(m),
                    Err(_) => return,
                }
            };
            for m in first.into_iter().chain(std::iter::from_fn(|| rx.try_recv().ok())) {
                match m {
                    In::Stop => return,
                    In::Event(e) => {
                        if let Err(e) = eng.event(&e) {
                            return fail(e);
                        }
                    }
                }
            }
        }
    });
    Handle { tx, id }
}

/// A program in the viewer: waiting to be allowed, running, or failed
pub(crate) struct ProgView {
    pub path: PathBuf,
    pub source: String,
    pub hash: String,
    pub title: String,
    pub from: String,
    pub run: Option<Handle>,
    pub frame: Option<Frame>,
    pub error: Option<String>,
    /// the canvases' sizes last told to the program
    pub sizes: RefCell<HashMap<String, (f64, f64)>>,
    /// a canvas or slider being dragged: its id, whether a slider, and its rectangle (hit coordinates)
    pub drag: Option<(String, bool, (f64, f64, f64, f64))>,
    /// the last answer to it, when it does not listen itself: shown at the foot of its view
    pub answer: Option<(String, std::time::Instant)>,
    /// MODIFY: the line to type in under it, for a change to ask its sender for
    pub modify: bool,
    /// a bundle's files, unpacked (none: a lone .lcars.ts)
    pub root: Option<PathBuf>,
    pub main: String,
    /// folders it asked for, waiting for the person (the first slides in): {n, path, write, dir}, and when it came
    pub asks: std::collections::VecDeque<(Value, std::time::Instant)>,
}

impl ProgView {
    pub fn new(path: &Path, from: &str) -> Option<ProgView> {
        let (source, hash, root, main, error) = if is_bundle(path) {
            match proghost::open_bundle(path) {
                Ok(b) => (b.source, b.hash, Some(b.root), b.main, None),
                Err(e) => (String::new(), sha_hex(&fs::read(path).ok()?), None, String::new(), Some(format!("{}: {e}", path.display()))),
            }
        } else {
            let s = fs::read_to_string(path).ok()?;
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "program.lcars.ts".into());
            (s.clone(), sha_hex(s.as_bytes()), None, name, None)
        };
        Some(ProgView {
            path: path.to_path_buf(),
            hash,
            source,
            root,
            main,
            asks: Default::default(),
            title: title_of(path),
            from: from.to_string(),
            run: None,
            frame: None,
            error,
            sizes: RefCell::new(HashMap::new()),
            drag: None,
            answer: None,
            modify: false,
        })
    }

    /// What its host is given: its bundle's files, and the name its settings and own folder are kept by
    pub fn host(&self) -> proghost::HostCfg {
        proghost::HostCfg { root: self.root.clone(), main: self.main.clone(), slug: proghost::slug(&self.title) }
    }

    /// bus.info: what the program is told about itself
    pub fn info(&self, panel: &str) -> Value {
        json!({
            "id": format!("p-{}", &self.hash[..8]),
            "from": self.from,
            "allow": [self.from],
            "kind": spec_name(),
            "spec": format!("spec.{}", spec_name()),
            "panel": panel,
            "sha256": self.hash,
            "limits": {"max_program": MAX_SOURCE, "max_message": MAX_MESSAGE, "rate_per_min": RATE_PER_MIN},
        })
    }
}

static NEXT_RUN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A button's separators: how many bars at each end (1 asks the agent, 2 a long operation), and the room they take
fn seps(n: &Value) -> (usize, f64) {
    match n["kind"].as_str() {
        Some("long") => (2, 24.0),
        Some("agent") => (1, 17.0),
        _ => (0, 0.0),
    }
}

/// A program's file name as its sender named it (the bus keeps it as TS-HASH8-NAME)
fn original_name(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    match name.splitn(3, '-').collect::<Vec<_>>()[..] {
        [a, b, rest] if a.chars().all(|c| c.is_ascii_digit()) && b.len() == 8 => rest.to_string(),
        _ => name,
    }
}

/// The palette a program names its colours from (or #rrggbb)
pub(crate) fn color(v: &Value, dflt: (f64, f64, f64)) -> (f64, f64, f64) {
    let Some(s) = v.as_str() else { return dflt };
    let s = s.trim().to_ascii_lowercase();
    match s.as_str() {
        "amber" => AMBER,
        "orange" => ORANGE,
        "lilac" => LILAC,
        "rose" => ROSE,
        "blue" => BLUE,
        "green" => GREEN,
        "red" => RED,
        "peach" => hex(0xf7c798),
        "text" | "white" => TEXT,
        "dim" | "grey" | "gray" => DIM,
        "idle" => IDLE_C,
        "black" => BLACK,
        "surface" => SURFACE2,
        _ => {
            let h = s.trim_start_matches('#');
            let h = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect::<String>() } else { h.chars().take(6).collect() };
            u32::from_str_radix(&h, 16).ok().filter(|_| h.len() == 6).map(hex).unwrap_or(dflt)
        }
    }
}

/// The LCARS colours parts take when the program names none: from the part's id, so they stay put
fn auto_color(id: &str) -> (f64, f64, f64) {
    const C: [(f64, f64, f64); 5] = [AMBER, LILAC, BLUE, ORANGE, ROSE];
    let h = id.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    C[(h % C.len() as u32) as usize]
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|f| f.is_finite())
}

const BTN_H: f64 = 40.0;
const FRAME_L: f64 = 52.0;
const FRAME_T: f64 = 40.0;
const FRAME_B: f64 = 22.0;

/// A part's size wanted: width and height it needs, and whether it grows across (x) and down (y)
struct Want {
    w: f64,
    h: f64,
    gx: bool,
    gy: bool,
}

impl App {
    /// Open a program: it runs at once if its code is trusted, else it waits for RUN
    pub(crate) fn prog_open(&mut self) {
        let trusted = self.viewer.as_ref().and_then(|v| v.prog.as_ref()).is_some_and(|p| trusted(&p.hash));
        if trusted {
            self.prog_run();
        }
    }

    pub(crate) fn prog_run(&mut self) {
        let me = self.me.clone();
        let tx = self.tx.clone();
        let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return };
        let info = p.info(&me);
        p.error = None;
        p.frame = None;
        p.sizes.borrow_mut().clear();
        let name = p.main.clone();
        p.run = None;
        p.asks.clear();
        p.run = Some(start(NEXT_RUN.fetch_add(1, Ordering::Relaxed), p.source.clone(), name, info, p.host(), tx));
        self.needs_redraw = true;
    }

    /// --snapshot --program FILE --run: its frames made here, in order, to paint one (the canvases sized as painted)
    pub(crate) fn prog_snapshot(&mut self, cr: &Cr) {
        let me = self.me.clone();
        let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return };
        let mut eng = match Engine::new(&p.source, "snapshot.lcars.ts", &p.info(&me), p.host()) {
            Ok(e) => e,
            Err(e) => {
                p.error = Some(e);
                return;
            }
        };
        p.frame = eng.frame(0.0).ok();
        // paint once to learn the canvases' sizes, tell the program, and make the frame to show
        self.paint(cr, self.width as f64 / self.zoom, self.height as f64 / self.zoom);
        let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return };
        let sizes: serde_json::Map<String, Value> = p.sizes.borrow().iter().map(|(k, (w, h))| (k.clone(), json!({"width": w, "height": h}))).collect();
        let _ = eng.event(&json!({"type": "sizes", "sizes": sizes}));
        // --frames N: that many frames run first (a program that starts over several)
        let n: u32 = std::env::args().skip_while(|a| a != "--frames").nth(1).and_then(|v| v.parse().ok()).unwrap_or(1);
        for i in 0..n.max(1) {
            p.frame = match eng.frame(1500.0 + i as f64 * 33.0) {
                Ok(f) => Some(f),
                Err(e) => {
                    p.error = Some(e);
                    None
                }
            };
            if p.error.is_some() {
                break;
            }
        }
        // the frame's canvases may be new since: measured again, and drawn for their sizes
        // (twice: a program that lays itself out by a canvas's size learns it a frame late)
        for k in 0..2 {
            if n <= 1 || self.viewer.as_ref().and_then(|v| v.prog.as_ref()).is_none_or(|p| p.error.is_some()) {
                break;
            }
            self.paint(cr, self.width as f64 / self.zoom, self.height as f64 / self.zoom);
            let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return };
            let sizes: serde_json::Map<String, Value> = p.sizes.borrow().iter().map(|(k, (w, h))| (k.clone(), json!({"width": w, "height": h}))).collect();
            let _ = eng.event(&json!({"type": "sizes", "sizes": sizes}));
            p.frame = eng.frame(1500.0 + (n + k) as f64 * 33.0).ok();
        }
    }

    /// A message to this panel that answers the running program: from its sender, its body JSON naming the program
    /// ({"program": SHA256-PREFIX, "data": ...}, the prefix as the program's own messages carry it). True: taken.
    pub(crate) fn prog_reply(&mut self, e: &Entry) -> bool {
        let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return false };
        if p.run.is_none() || e.from != p.from {
            return false;
        }
        let Ok(v) = serde_json::from_str::<Value>(&e.body) else { return false };
        let Some(tag) = v["program"].as_str() else { return false };
        if tag.len() < 8 || !p.hash.starts_with(tag) {
            return false;
        }
        let data = v.get("data").cloned().unwrap_or(Value::Null);
        let listens = p.frame.as_ref().is_some_and(|f| f.listens);
        if !listens {
            let text = match &data {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            p.answer = Some((text, std::time::Instant::now()));
        }
        if let Some(h) = &p.run {
            h.send(json!({"type": "message", "msg": {"from": e.from, "data": data, "ts": e.ts}}));
        }
        play(Snd::Message);
        self.status = format!("{} answered {}", short_name(&e.from), p.title.to_lowercase());
        self.needs_redraw = true;
        true
    }

    /// MODIFY: open (or close) the line under the program to say what to change
    pub(crate) fn prog_modify(&mut self, on: bool) {
        if let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
            p.modify = on;
            if on {
                self.status = format!("say what to change in {}; Enter sends it (with the program) to {}", p.title.to_lowercase(), short_name(&p.from));
            }
        }
        self.focused = true;
        self.needs_redraw = true;
    }

    /// A newer version of the open program: a later message from its sender with a program of the same name (its card)
    pub(crate) fn prog_newer(&self) -> Option<usize> {
        let v = self.viewer.as_ref()?;
        let p = v.prog.as_ref()?;
        let at = v.msg_idx?;
        let name = original_name(&p.path);
        let cards = self.cards();
        (at + 1..cards.len()).rev().find(|&i| {
            let c = &cards[i];
            c.from == p.from && c.file.as_ref().is_some_and(|f| is_program(f) && original_name(f) == name && f != &p.path)
        })
    }

    /// UPDATE: the newer version opened in its place (new code: asked before it runs, unless allowed)
    pub(crate) fn prog_update(&mut self) {
        let Some(i) = self.prog_newer() else { return };
        let c = &self.cards()[i];
        let (title, body, file) = (c.title.clone(), c.body.clone(), c.file.clone());
        self.open_viewer_at(title, body, file, Some(i), None);
        self.status = "the newer version of the program: press RUN".into();
    }

    pub(crate) fn prog_modifying(&self) -> bool {
        self.viewer.as_ref().and_then(|v| v.prog.as_ref()).is_some_and(|p| p.modify)
    }

    /// The change asked for goes to the program's sender: its source attached, then what to change and its context
    pub(crate) fn prog_modify_send(&mut self) {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return;
        }
        let me = self.me.clone();
        let space = current_space();
        let tx = self.tx.clone();
        let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return };
        if p.from.is_empty() {
            self.status = "this program has no sender to ask".into();
            return;
        }
        let name = original_name(&p.path);
        let state = if p.run.is_some() { "running" } else if p.error.is_some() { "stopped with an error" } else { "not run yet" };
        let error = p.error.as_ref().map(|e| format!("\n\nIt stopped with:\n```\n{}\n```", e.lines().take(12).collect::<Vec<_>>().join("\n"))).unwrap_or_default();
        let body = format!(
            "**Change request** for your program **{}** (`{}`, sha256 `{}`, {}; it is {state}).\n\n> {}{error}\n\nIts source is attached. Send back the whole changed program as one file named `{}` (to the same spec); it arrives as a new program to run.",
            p.title,
            name,
            &p.hash[..16],
            spec_name(),
            text.replace('\n', "\n> "),
            name,
        );
        let (to, file) = (p.from.clone(), p.path.clone());
        p.modify = false;
        self.input.clear();
        self.caret = 0;
        self.status = format!("asking {} for the change…", short_name(&to));
        spawn(move || {
            let sent = publish(&space, &to, file.as_os_str(), &me).and_then(|o| if o.status.success() { publish(&space, &to, std::ffi::OsStr::new(&body), &me) } else { Ok(o) });
            let ok = sent.as_ref().is_ok_and(|o| o.status.success());
            if ok && !me.is_empty() {
                // kept with this panel's messages, as a sent message is
                let ts = now_secs() as i64;
                let lines = format!("{}\n", json!({"ts": ts, "from": me, "kind": "text", "to": to, "body": body}));
                use std::io::Write;
                if let Ok(mut fh) = fs::OpenOptions::new().create(true).append(true).open(inbox_dir(&space).join(format!("{me}.jsonl"))) {
                    let _ = fh.write_all(lines.as_bytes());
                }
            }
            let _ = tx.send(Msg::Sent(match sent {
                Ok(o) if o.status.success() => format!("change asked of {}", short_name(&to)),
                Ok(o) => format!("not sent: {}", String::from_utf8_lossy(&o.stderr).trim()),
                Err(e) => format!("not sent: {e}"),
            }));
        });
        self.needs_redraw = true;
    }

    /// The line to type a change in, at the foot of the program's view (the chat's own: STT, KEYS and the on-screen
    /// keyboard, SEND); its height
    fn paint_prog_modify(&self, cr: &Cr, p: &ProgView, (bx, by, bw, bh): (f64, f64, f64, f64)) -> f64 {
        let ipad = if bw < 300.0 { 10.0 } else { 22.0 };
        let bottom = by + bh;
        set(cr, BLACK);
        let top = {
            // (measured first: the black behind it, then the line itself)
            let iw = super::line_w(bw);
            bottom - 16.0 - self.input_layout(cr, iw - 2.0 * ipad).1 - self.osk_h() - self.opt_h() - 34.0
        };
        cr.rectangle(bx, top - 6.0, bw, bottom - top + 6.0);
        let _ = cr.fill();
        // its heading, with CANCEL
        font(cr, LCARS_FONT, 15.0, false);
        set(cr, LILAC);
        cr.move_to(bx, top + 18.0);
        let _ = show_m(cr, &ellipsize(cr, &format!("MODIFY  ·  TELL {} WHAT TO CHANGE  ·  THE PROGRAM GOES WITH IT", short_name(&p.from).to_uppercase()), bw - 130.0));
        let cw = 110.0;
        rounded(cr, bx + bw - cw, top, cw, 26.0, 13.0);
        set(cr, RED);
        let _ = cr.fill();
        self.hit(bx + bw - cw, top, cw, 26.0, Hit::ProgModify);
        font(cr, LCARS_FONT, 15.0, false);
        set(cr, BLACK);
        cr.move_to(bx + bw - cw + (cw - text_w(cr, "CANCEL")) / 2.0, top + 19.0);
        let _ = show_m(cr, "CANCEL");
        self.paint_input_line(cr, bx, bw, bottom, ipad);
        bottom - top + 10.0
    }

    /// The answer to the folder the strip asks about: 0 deny, 1 allow once, 2 always allow (this code, this folder)
    pub(crate) fn prog_folder(&mut self, choice: u8) {
        let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return };
        let Some((a, _)) = p.asks.pop_front() else { return };
        let dir = a["dir"].as_str().unwrap_or("").to_string();
        let write = a["write"] == true;
        if choice == 2 {
            proghost::allow_folder(&p.hash, Path::new(&dir), write);
        }
        if let Some(h) = &p.run {
            h.send(json!({"type": "folder", "n": a["n"], "ok": choice > 0, "dir": dir, "write": write}));
        }
        // (the next one, if any, slides in now)
        if let Some(next) = p.asks.front_mut() {
            next.1 = std::time::Instant::now();
        }
        self.status = format!("{} {} {}", p.title.to_lowercase(), if choice > 0 { "may use" } else { "may not use" }, dir);
        self.needs_redraw = true;
    }

    /// The folder strip is sliding in
    pub(crate) fn prog_sliding(&self) -> bool {
        self.viewer.as_ref().and_then(|v| v.prog.as_ref()).and_then(|p| p.asks.front()).is_some_and(|(_, t)| t.elapsed() < Duration::from_millis(320))
    }

    pub(crate) fn prog_event(&self, e: Value) {
        if let Some(h) = self.viewer.as_ref().and_then(|v| v.prog.as_ref()).and_then(|p| p.run.as_ref()) {
            h.send(e);
        }
    }

    /// A frame (or the program's end) from its thread
    pub(crate) fn prog_frame(&mut self, id: u64, f: Result<Frame, String>) {
        let from = self.me.clone();
        let space = current_space();
        let tx = self.tx.clone();
        let mut status = None;
        let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) else { return };
        if p.run.as_ref().map(|h| h.id) != Some(id) {
            return;
        }
        match f {
            Err(e) => {
                p.error = Some(e);
                p.run = None;
            }
            Ok(f) => {
                if let Some(l) = f.logs.last() {
                    status = Some(format!("{}: {}", p.title.to_lowercase(), l));
                }
                // bus.publish: only to what it is allowed, wrapped (a program's data, never a path the bus would send)
                for m in &f.publish {
                    let n = m["n"].as_u64().unwrap_or(0);
                    let rk = m["routing_key"].as_str().unwrap_or("").to_string();
                    let data = m["body"].as_str().unwrap_or("").to_string();
                    let h = p.run.as_ref().map(|h| h.tx.clone());
                    if rk != p.from || data.len() > MAX_MESSAGE {
                        if let Some(h) = &h {
                            let _ = h.send(In::Event(json!({"type": "published", "n": n, "ok": false, "error": "not-allowed"})));
                        }
                        continue;
                    }
                    let body = json!({"program": p.title, "sha256": &p.hash[..16], "data": data}).to_string();
                    let (from, space, tx) = (from.clone(), space.clone(), tx.clone());
                    spawn(move || {
                        let out = publish(&space, &rk, std::ffi::OsStr::new(&body), &from);
                        let ok = out.as_ref().is_ok_and(|o| o.status.success());
                        let error = match &out {
                            Ok(o) if !ok => String::from_utf8_lossy(&o.stderr).trim().to_string(),
                            Err(e) => e.to_string(),
                            _ => String::new(),
                        };
                        if let Some(h) = h {
                            let _ = h.send(In::Event(json!({"type": "published", "n": n, "ok": ok, "error": error})));
                        }
                        let _ = tx.send(Msg::Sent(if ok { format!("program sent to {rk}") } else { format!("program: not sent: {error}") }));
                    });
                }
                // a folder asked for: allowed before (ALWAYS ALLOW) goes at once; else the strip slides in to ask
                for a in &f.asks {
                    let n = a["n"].as_u64().unwrap_or(0);
                    let write = a["write"] == true;
                    let Some(dir) = a["path"].as_str().and_then(proghost::folder_of) else {
                        if let Some(h) = &p.run {
                            h.send(json!({"type": "folder", "n": n, "ok": false}));
                        }
                        status = Some(format!("{}: a folder must be named from ~ or / (no ..)", p.title.to_lowercase()));
                        continue;
                    };
                    if proghost::folder_allowed(&p.hash, &dir, write) {
                        if let Some(h) = &p.run {
                            h.send(json!({"type": "folder", "n": n, "ok": true, "dir": dir.to_string_lossy(), "write": write}));
                        }
                    } else if p.asks.len() < 8 {
                        p.asks.push_back((json!({"n": n, "write": write, "dir": dir.to_string_lossy()}), std::time::Instant::now()));
                        play(Snd::Message);
                    }
                }
                p.frame = Some(f);
            }
        }
        if let Some(s) = status {
            self.status = s;
        }
        self.needs_redraw = true;
    }

    /// The program's source, as text in the viewer
    pub(crate) fn prog_source(&mut self) {
        if let Some(v) = &mut self.viewer {
            if let Some(p) = v.prog.take() {
                v.text = Some(format!("```ts\n{}\n```", p.source));
                v.scroll = 0.0;
            }
        }
        self.needs_redraw = true;
    }

    /// A press on a program's part (button, toggle) or the start of a drag on a canvas / slider
    pub(crate) fn prog_press(&mut self, hit: &Hit, rect: (f64, f64, f64, f64), at: (f64, f64)) {
        match hit {
            Hit::Prog(id) => self.prog_event(json!({"type": "click", "id": id})),
            Hit::ProgPtr(id, slider) => {
                let (lx, ly) = (at.0 - rect.0, at.1 - rect.1);
                if *slider {
                    self.prog_event(json!({"type": "slide", "id": id, "f": lx / rect.2.max(1.0)}));
                } else {
                    self.prog_event(json!({"type": "pointer", "id": id, "phase": "down", "x": lx, "y": ly}));
                }
                if let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
                    p.drag = Some((id.clone(), *slider, rect));
                }
            }
            _ => {}
        }
    }

    /// The pointer moved (dragging) or was let go: to the part being dragged
    pub(crate) fn prog_drag(&mut self, at: (f64, f64), up: bool) -> bool {
        let Some((id, slider, r)) = self.viewer.as_ref().and_then(|v| v.prog.as_ref()).and_then(|p| p.drag.clone()) else { return false };
        let (lx, ly) = (at.0 - r.0, at.1 - r.1);
        if slider {
            self.prog_event(json!({"type": "slide", "id": id, "f": lx / r.2.max(1.0)}));
        } else {
            self.prog_event(json!({"type": "pointer", "id": id, "phase": if up { "up" } else { "move" }, "x": lx, "y": ly}));
        }
        if up {
            if let Some(p) = self.viewer.as_mut().and_then(|v| v.prog.as_mut()) {
                p.drag = None;
            }
        }
        true
    }

    /// The wheel over a canvas
    pub(crate) fn prog_wheel(&mut self, at: (f64, f64), delta: f64) -> bool {
        if self.viewer.as_ref().and_then(|v| v.prog.as_ref()).is_none_or(|p| p.run.is_none()) {
            return false;
        }
        match self.hit_at(at.0, at.1) {
            Some((_, _, _, _, Hit::ProgPtr(id, false))) => {
                self.prog_event(json!({"type": "wheel", "id": id, "delta": delta}));
                true
            }
            _ => false,
        }
    }

    /// The viewer's body for a program: asking first, its error, or what it draws
    pub(crate) fn paint_prog(&self, cr: &Cr, p: &ProgView, (bx, by, bw, bh): (f64, f64, f64, f64)) {
        // MODIFY: the program shrinks above the line to type the change in
        let bh = if p.modify { bh - self.paint_prog_modify(cr, p, (bx, by, bw, bh)) } else { bh };
        if p.run.is_none() && p.error.is_none() && p.frame.is_none() {
            return self.paint_prog_ask(cr, p, (bx, by, bw, bh));
        }
        if let Some(e) = &p.error {
            font(cr, LCARS_FONT, 22.0, false);
            set(cr, RED);
            cr.move_to(bx + 8.0, by + 30.0);
            let _ = show_m(cr, "PROGRAM STOPPED");
            font(cr, MONO_FONT, 13.0, false);
            set(cr, TEXT);
            let mut y = by + 58.0;
            for l in e.lines().take(30) {
                cr.move_to(bx + 8.0, y);
                let _ = show_m(cr, &ellipsize(cr, l, bw - 16.0));
                y += 18.0;
            }
            let x = self.prog_button(cr, bx + 8.0, y + 14.0, "RESTART", GREEN, Hit::ProgRun);
            self.prog_button(cr, x + GUT, y + 14.0, "SOURCE", LILAC, Hit::ProgSource);
            return;
        }
        let Some(f) = &p.frame else {
            font(cr, LCARS_FONT, 20.0, false);
            set(cr, DIM);
            cr.move_to(bx + 8.0, by + 30.0);
            let _ = show_m(cr, "COMPILING…");
            return;
        };
        // a folder asked for: a strip slides up from its foot (the program above it, still running)
        let bh = match p.asks.front() {
            Some((a, t)) => {
                let k = (t.elapsed().as_secs_f64() / 0.3).clamp(0.0, 1.0);
                let k = 1.0 - (1.0 - k).powi(3);
                bh - self.paint_prog_folder(cr, p, a, (bx, by, bw, bh), k)
            }
            None => bh,
        };
        let mut seen = HashMap::new();
        // an answer the program does not take itself: a strip at its foot, the program above it
        let strip = p.answer.as_ref().map(|(t, _)| t.clone());
        let sh = if strip.is_some() { 64.0 } else { 0.0 };
        self.prog_node(cr, &f.root, (bx, by, bw, bh - sh), f, &mut seen, None);
        if let Some(t) = strip {
            let y = by + bh - sh + 8.0;
            rounded_corners(cr, bx, y, 150.0, sh - 8.0, [28.0, 0.0, 0.0, 28.0]);
            set(cr, GREEN);
            let _ = cr.fill();
            font(cr, LCARS_FONT, 16.0, false);
            set(cr, BLACK);
            let who = short_name(&p.from).to_uppercase();
            let who = who.split(" · ").next().unwrap_or("").to_string();
            cr.move_to(bx + 150.0 - 12.0 - text_w(cr, "ANSWER"), y + 22.0);
            let _ = show_m(cr, "ANSWER");
            cr.move_to(bx + 150.0 - 12.0 - text_w(cr, &ellipsize(cr, &who, 120.0)), y + 44.0);
            let _ = show_m(cr, &ellipsize(cr, &who, 120.0));
            font(cr, body(), 15.0, false);
            set(cr, TEXT);
            let words: Vec<&str> = t.split_whitespace().collect();
            let mut lines = vec![String::new()];
            for w in words {
                let l = lines.last_mut().unwrap();
                let cand = if l.is_empty() { w.to_string() } else { format!("{l} {w}") };
                if text_w(cr, &cand) > bw - 176.0 && !l.is_empty() {
                    lines.push(w.to_string());
                } else {
                    *l = cand;
                }
            }
            for (i, l) in lines.iter().take(2).enumerate() {
                cr.move_to(bx + 164.0, y + 22.0 + i as f64 * 21.0);
                let s = if i == 1 && lines.len() > 2 { format!("{l} …") } else { l.clone() };
                let _ = show_m(cr, &ellipsize(cr, &s, bw - 176.0));
            }
        }
        // the canvases' sizes changed: the program learns them (it draws to them from the next frame)
        if *p.sizes.borrow() != seen {
            let sizes: serde_json::Map<String, Value> = seen.iter().map(|(k, (w, h))| (k.clone(), json!({"width": w, "height": h}))).collect();
            if let Some(h) = &p.run {
                h.send(json!({"type": "sizes", "sizes": sizes}));
            }
            *p.sizes.borrow_mut() = seen;
        }
    }

    /// The folder strip: what asks, for which folder, to read or to change it; DENY / ALLOW ONCE / ALWAYS ALLOW.
    /// `k` 0..1: how far it has slid in. Its height.
    fn paint_prog_folder(&self, cr: &Cr, p: &ProgView, a: &Value, (bx, by, bw, bh): (f64, f64, f64, f64), k: f64) -> f64 {
        let narrow = bw < 560.0;
        let h = if narrow { 292.0 } else { 136.0 };
        let y = by + bh - h * k;
        let _ = cr.save();
        cr.rectangle(bx, by, bw, bh);
        cr.clip();
        set(cr, BLACK);
        cr.rectangle(bx, y, bw, h);
        let _ = cr.fill();
        // an elbow: the amber bar along its top, down its left
        let write = a["write"] == true;
        let c = if write { AMBER } else { BLUE };
        // (narrow: a slim elbow, the words over two lines, the buttons stacked)
        let ew = if narrow { 30.0 } else { 120.0 };
        rounded_corners(cr, bx, y + 6.0, ew, h - 6.0, [if narrow { 15.0 } else { 26.0 }, 0.0, 0.0, if narrow { 15.0 } else { 26.0 }]);
        set(cr, c);
        let _ = cr.fill();
        cr.rectangle(bx + ew - 20.0, y + 6.0, bw - ew + 20.0, 12.0);
        let _ = cr.fill();
        if !narrow {
            font(cr, LCARS_FONT, 16.0, false);
            set(cr, BLACK);
            for (i, l) in ["FOLDER", if write { "CHANGE" } else { "READ" }].iter().enumerate() {
                cr.move_to(bx + 108.0 - text_w(cr, l), y + 44.0 + i as f64 * 20.0);
                let _ = show_m(cr, l);
            }
        }
        let x = bx + ew + 14.0;
        let room = bw - ew - 26.0;
        let what = if write { "CHANGE FILES IN" } else { "READ" };
        font(cr, LCARS_FONT, 20.0, false);
        set(cr, c);
        let mut ty = y + 44.0;
        if narrow {
            cr.move_to(x, ty);
            let _ = show_m(cr, &ellipsize(cr, &p.title, room));
            ty += 24.0;
            font(cr, LCARS_FONT, 16.0, false);
            cr.move_to(x, ty);
            let _ = show_m(cr, &ellipsize(cr, if write { "WANTS TO CHANGE A FOLDER" } else { "WANTS TO READ A FOLDER" }, room));
        } else {
            cr.move_to(x, ty);
            let _ = show_m(cr, &ellipsize(cr, &format!("{} WANTS TO {what} A FOLDER", p.title), room));
        }
        ty += 24.0;
        font(cr, MONO_FONT, if narrow { 13.0 } else { 15.0 }, false);
        set(cr, TEXT);
        cr.move_to(x, ty);
        let dir = a["dir"].as_str().unwrap_or("");
        let home = home().to_string_lossy().to_string();
        let shown = dir.strip_prefix(&home).map(|r| format!("~{r}")).unwrap_or_else(|| dir.to_string());
        let _ = show_m(cr, &ellipsize(cr, &shown, room));
        let by2 = ty + 16.0;
        if narrow {
            self.prog_button(cr, x, by2, "DENY", RED, Hit::ProgFolder(0));
            self.prog_button(cr, x, by2 + BTN_H + 8.0, "ALLOW ONCE", GREEN, Hit::ProgFolder(1));
            self.prog_button(cr, x, by2 + 2.0 * (BTN_H + 8.0), "ALWAYS ALLOW", AMBER, Hit::ProgFolder(2));
        } else {
            let mut x2 = self.prog_button(cr, x, by2, "DENY", RED, Hit::ProgFolder(0)) + GUT;
            x2 = self.prog_button(cr, x2, by2, "ALLOW ONCE", GREEN, Hit::ProgFolder(1)) + GUT;
            self.prog_button(cr, x2, by2, "ALWAYS ALLOW", AMBER, Hit::ProgFolder(2));
        }
        let _ = cr.restore();
        h * k
    }

    fn prog_button(&self, cr: &Cr, x: f64, y: f64, label: &str, c: (f64, f64, f64), hit: Hit) -> f64 {
        font(cr, LCARS_FONT, 18.0, false);
        let w = text_w(cr, label) + 44.0;
        rounded(cr, x, y, w, BTN_H, BTN_H / 2.0);
        set(cr, c);
        let _ = cr.fill();
        self.flash_r(cr, x, y, w, BTN_H, [BTN_H / 2.0; 4]);
        self.hit(x, y, w, BTN_H, hit);
        set(cr, BLACK);
        cr.move_to(x + w - 22.0 - text_w(cr, label), y + BTN_H - 11.0);
        let _ = show_m(cr, label);
        x + w
    }

    /// Before a program runs: what it is, who sent it, and RUN / ALWAYS ALLOW / CANCEL
    fn paint_prog_ask(&self, cr: &Cr, p: &ProgView, (bx, by, bw, _bh): (f64, f64, f64, f64)) {
        let x = bx + 8.0;
        let mut y = by + 40.0;
        font(cr, LCARS_FONT, 34.0, false);
        set(cr, ORANGE);
        cr.move_to(x, y);
        let _ = show_m(cr, &ellipsize(cr, &p.title, bw - 16.0));
        y += 34.0;
        font(cr, LCARS_FONT, 17.0, false);
        let rows = [
            ("KIND", format!("LCARS PROGRAM  ·  {}", spec_name().to_uppercase())),
            ("FROM", p.from.to_uppercase()),
            ("CODE", format!("SHA-256 {}…  ·  {} LINES  ·  {:.1} KB", &p.hash[..16].to_uppercase(), p.source.lines().count(), p.source.len() as f64 / 1024.0)),
            ("REACHES", format!("ONLY ITS SENDER, {}  ·  FOLDERS ONLY AS YOU ALLOW", short_name(&p.from).to_uppercase())),
        ];
        // a bundle: what it carries
        let files: Vec<String> = p.root.as_ref().map(|r| bundle_files(r)).unwrap_or_default();
        let rows: Vec<(&str, String)> = if files.is_empty() {
            rows.to_vec()
        } else {
            let mut r = rows.to_vec();
            let size = fs::metadata(&p.path).map(|m| m.len()).unwrap_or(0) as f64 / 1024.0;
            r.insert(3, ("BUNDLE", format!("{} FILES  ·  {:.0} KB  ·  {}", files.len(), size, files.join("  ").to_uppercase())));
            r
        };
        for (k, v) in rows {
            set(cr, DIM);
            cr.move_to(x, y);
            let _ = show_m(cr, k);
            set(cr, TEXT);
            cr.move_to(x + 110.0, y);
            let _ = show_m(cr, &ellipsize(cr, &v, bw - 126.0));
            y += 26.0;
        }
        y += 6.0;
        font(cr, body(), 15.0, false);
        set(cr, DIM);
        for l in [
            "A program an agent sent. It runs inside this panel, on a thread of its own.",
            "It draws here, and can send messages only to the agent that sent it.",
            "It does not start until you press RUN.",
        ] {
            cr.move_to(x, y);
            let _ = show_m(cr, &ellipsize(cr, l, bw - 16.0));
            y += 21.0;
        }
        y += 16.0;
        let mut bx2 = self.prog_button(cr, x, y, "RUN", GREEN, Hit::ProgRun) + GUT;
        bx2 = self.prog_button(cr, bx2, y, "ALWAYS ALLOW THIS CODE", AMBER, Hit::ProgTrust) + GUT;
        bx2 = self.prog_button(cr, bx2, y, "SOURCE", LILAC, Hit::ProgSource) + GUT;
        self.prog_button(cr, bx2, y, "CANCEL", RED, Hit::ViewClose);
    }

    /// The size a part wants (and whether it grows)
    fn prog_want(&self, cr: &Cr, n: &Value) -> Want {
        let t = n["t"].as_str().unwrap_or("");
        let kids = || n["c"].as_array().map(|a| a.iter().map(|c| self.prog_want(cr, c)).collect::<Vec<_>>()).unwrap_or_default();
        let gap = num(&n["gap"]).unwrap_or(if t == "joined" { 3.0 } else { 8.0 });
        let fixed_w = num(&n["width"]);
        let fixed_h = num(&n["height"]);
        let grow = n["grow"].as_bool().unwrap_or(false);
        let mut w = match t {
            "row" | "joined" => {
                let k = kids();
                let w = k.iter().map(|k| k.w).sum::<f64>() + gap * k.len().saturating_sub(1) as f64;
                let h = k.iter().map(|k| k.h).fold(0.0, f64::max);
                Want { w, h, gx: grow || t == "joined" || k.iter().any(|k| k.gx), gy: k.iter().any(|k| k.gy) }
            }
            "column" | "frame" => {
                let k = kids();
                let (pw, ph) = if t == "frame" { (FRAME_L + 6.0, FRAME_T + FRAME_B) } else { (0.0, 0.0) };
                let w = k.iter().map(|k| k.w).fold(0.0, f64::max) + pw;
                let h = k.iter().map(|k| k.h).sum::<f64>() + gap * k.len().saturating_sub(1) as f64 + ph;
                Want { w, h, gx: true, gy: grow || k.iter().any(|k| k.gy) }
            }
            "label" => {
                let size = num(&n["size"]).unwrap_or(16.0);
                font(cr, if n["mono"].as_bool() == Some(true) { MONO_FONT } else { body() }, size, n["bold"].as_bool().unwrap_or(false));
                Want { w: text_w(cr, n["text"].as_str().unwrap_or("")), h: size * 1.4, gx: grow, gy: false }
            }
            "title" => {
                let size = num(&n["size"]).unwrap_or(28.0);
                font(cr, LCARS_FONT, size, false);
                Want { w: text_w(cr, &n["text"].as_str().unwrap_or("").to_uppercase()), h: size * 1.2, gx: grow, gy: false }
            }
            "readout" => {
                font(cr, LCARS_FONT, 38.0, false);
                let vw = text_w(cr, n["value"].as_str().unwrap_or(""));
                font(cr, LCARS_FONT, 14.0, false);
                Want { w: vw.max(text_w(cr, &n["label"].as_str().unwrap_or("").to_uppercase())) + 6.0, h: 62.0, gx: grow, gy: false }
            }
            "button" | "toggle" => {
                font(cr, LCARS_FONT, 18.0, false);
                Want { w: text_w(cr, &n["text"].as_str().unwrap_or("").to_uppercase()) + 44.0 + 2.0 * seps(n).1, h: BTN_H, gx: grow, gy: false }
            }
            "slider" => {
                font(cr, LCARS_FONT, 16.0, false);
                Want { w: text_w(cr, &n["text"].as_str().unwrap_or("").to_uppercase()) + 220.0, h: BTN_H, gx: true, gy: false }
            }
            "bar" => Want { w: 40.0, h: 14.0, gx: true, gy: false },
            "space" => {
                let s = num(&n["size"]).unwrap_or(8.0);
                let g = n["grow"].as_bool().unwrap_or(false);
                Want { w: s, h: s, gx: g, gy: g }
            }
            "canvas" => Want { w: 120.0, h: 120.0, gx: true, gy: fixed_h.is_none() },
            _ => Want { w: 0.0, h: 0.0, gx: false, gy: false },
        };
        if let Some(fw) = fixed_w {
            w.w = fw;
            w.gx = false;
        }
        if let Some(fh) = fixed_h {
            w.h = fh;
            w.gy = false;
        }
        w
    }

    /// Lay out and paint a part in its rectangle; `cap` says which ends of a joined strip's segment are rounded
    #[allow(clippy::too_many_arguments)]
    fn prog_node(&self, cr: &Cr, n: &Value, (x, y, w, h): (f64, f64, f64, f64), f: &Frame, seen: &mut HashMap<String, (f64, f64)>, cap: Option<(bool, bool)>) {
        let t = n["t"].as_str().unwrap_or("");
        let id = n["id"].as_str().unwrap_or("").to_string();
        let col = |d| color(&n["color"], d);
        match t {
            "column" | "frame" => {
                let (mut cx, mut cy, mut cw, mut ch) = (x, y, w, h);
                if t == "frame" {
                    let c = col(auto_color(&id));
                    self.prog_elbow(cr, (x, y, w, h), c, &n["title"].as_str().unwrap_or("").to_uppercase());
                    // (a backwards C: its rail on the east)
                    (cx, cy, cw, ch) = (x + 6.0, y + FRAME_T, w - FRAME_L - 6.0, h - FRAME_T - FRAME_B);
                }
                let kids = n["c"].as_array().cloned().unwrap_or_default();
                let gap = num(&n["gap"]).unwrap_or(8.0);
                let wants: Vec<Want> = kids.iter().map(|k| self.prog_want(cr, k)).collect();
                let fixed: f64 = wants.iter().map(|k| k.h).sum::<f64>() + gap * kids.len().saturating_sub(1) as f64;
                let growers = wants.iter().filter(|k| k.gy).count().max(1) as f64;
                let extra = ((ch - fixed) / growers).max(0.0);
                let _ = cr.save();
                cr.rectangle(cx, cy, cw, ch);
                cr.clip();
                let mut yy = cy;
                for (k, wn) in kids.iter().zip(&wants) {
                    let kh = wn.h + if wn.gy { extra } else { 0.0 };
                    let kw = if wn.gx { cw } else { wn.w.min(cw) };
                    let kx = match n["align"].as_str() {
                        Some("center") => cx + (cw - kw) / 2.0,
                        Some("right") => cx + cw - kw,
                        _ => cx,
                    };
                    self.prog_node(cr, k, (kx, yy, kw, kh), f, seen, None);
                    yy += kh + gap;
                }
                let _ = cr.restore();
            }
            "row" | "joined" => {
                let joined = t == "joined";
                let kids = n["c"].as_array().cloned().unwrap_or_default();
                let gap = num(&n["gap"]).unwrap_or(if joined { 3.0 } else { 8.0 });
                let wants: Vec<Want> = kids.iter().map(|k| self.prog_want(cr, k)).collect();
                let fixed: f64 = wants.iter().map(|k| k.w).sum::<f64>() + gap * kids.len().saturating_sub(1) as f64;
                let growers = wants.iter().filter(|k| k.gx).count();
                // a joined strip with nothing growing ends in a bar to its far end (the LCARS segmented arm)
                let filler = joined && growers == 0 && w - fixed > 30.0;
                let extra = if growers > 0 { ((w - fixed) / growers as f64).max(0.0) } else { 0.0 };
                let mut xx = x;
                let last = kids.len().saturating_sub(1);
                for (i, (k, wn)) in kids.iter().zip(&wants).enumerate() {
                    let kw = wn.w + if wn.gx { extra } else { 0.0 };
                    let kh = if wn.gy || (joined && matches!(k["t"].as_str(), Some("button" | "toggle" | "bar"))) { h } else { wn.h.min(h) };
                    let c = if joined { Some((i == 0, i == last && !filler)) } else { None };
                    self.prog_node(cr, k, (xx, y, kw.min(x + w - xx).max(0.0), kh), f, seen, c);
                    xx += kw + gap;
                }
                if filler {
                    let fw = x + w - xx;
                    rounded_corners(cr, xx, y, fw, h, [0.0, h / 2.0, h / 2.0, 0.0]);
                    set(cr, col(auto_color(&format!("{id}/bar"))));
                    let _ = cr.fill();
                }
            }
            "label" => {
                let size = num(&n["size"]).unwrap_or(16.0);
                font(cr, if n["mono"].as_bool() == Some(true) { MONO_FONT } else { body() }, size, n["bold"].as_bool().unwrap_or(false));
                set(cr, col(TEXT));
                let s = ellipsize(cr, n["text"].as_str().unwrap_or(""), w);
                let tx = match n["align"].as_str() {
                    Some("center") => x + (w - text_w(cr, &s)) / 2.0,
                    Some("right") => x + w - text_w(cr, &s),
                    _ => x,
                };
                cr.move_to(tx, y + size * 1.05);
                let _ = show_m(cr, &s);
            }
            "title" => {
                let size = num(&n["size"]).unwrap_or(28.0);
                font(cr, LCARS_FONT, size, false);
                set(cr, col(ORANGE));
                cr.move_to(x, y + size);
                let _ = show_m(cr, &ellipsize(cr, &n["text"].as_str().unwrap_or("").to_uppercase(), w));
            }
            "readout" => {
                font(cr, LCARS_FONT, 14.0, false);
                set(cr, DIM);
                cr.move_to(x, y + 14.0);
                let _ = show_m(cr, &ellipsize(cr, &n["label"].as_str().unwrap_or("").to_uppercase(), w));
                font(cr, LCARS_FONT, 38.0, false);
                set(cr, col(AMBER));
                cr.move_to(x, y + 56.0);
                let _ = show_m(cr, &ellipsize(cr, n["value"].as_str().unwrap_or(""), w));
            }
            "button" | "toggle" => {
                let on = t == "button" || n["on"].as_bool().unwrap_or(false);
                let c = if on { col(auto_color(&id)) } else { IDLE_C };
                let r = h / 2.0;
                let radii = match cap {
                    Some((l, rr)) => [if l { r } else { 0.0 }, if rr { r } else { 0.0 }, if rr { r } else { 0.0 }, if l { r } else { 0.0 }],
                    None => [r; 4],
                };
                rounded_corners(cr, x, y, w, h, radii);
                // busy (pressed, waiting on the agent): dim, breathing
                if n["busy"].as_bool() == Some(true) {
                    let ph = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) % 1200) as f64 / 1200.0;
                    let k = 0.35 + 0.25 * (ph * std::f64::consts::TAU).sin();
                    set(cr, (IDLE_C.0 + (c.0 - IDLE_C.0) * k, IDLE_C.1 + (c.1 - IDLE_C.1) * k, IDLE_C.2 + (c.2 - IDLE_C.2) * k));
                } else {
                    set(cr, c);
                }
                let _ = cr.fill();
                // (| X |) asks the agent, (|| X ||) a long operation: black separators just inside each end
                let (bars, sep_w) = seps(n);
                if bars > 0 {
                    set(cr, BLACK);
                    let l0 = x + if cap.map_or(true, |c| c.0) { r * 0.85 } else { 14.0 };
                    let r0 = x + w - if cap.map_or(true, |c| c.1) { r * 0.85 } else { 14.0 };
                    for b in 0..bars {
                        let off = b as f64 * 8.0;
                        cr.rectangle(l0 + off, y, 4.0, h);
                        cr.rectangle(r0 - 4.0 - off, y, 4.0, h);
                    }
                    let _ = cr.fill();
                }
                if t == "toggle" && on {
                    // lit: a bright edge on the inner side
                    set(cr, TEXT);
                    cr.rectangle(x + if cap.is_some_and(|c| c.0) { r } else { 0.0 }, y + h - 4.0, 4.0f64.max(w - if cap.is_some_and(|c| c.0) { r } else { 0.0 } - if cap.is_some_and(|c| c.1) { r } else { 0.0 }), 4.0);
                    let _ = cr.fill();
                }
                self.flash_r(cr, x, y, w, h, radii);
                self.hit(x, y, w, h, Hit::Prog(id));
                font(cr, LCARS_FONT, 18.0, false);
                set(cr, BLACK);
                let label = ellipsize(cr, &n["text"].as_str().unwrap_or("").to_uppercase(), (w - 24.0).max(0.0));
                cr.move_to(x + w - 16.0 - sep_w - text_w(cr, &label) - if cap.is_some_and(|c| !c.1) { -6.0 } else { 0.0 }, y + h - 11.0);
                let _ = show_m(cr, &label);
            }
            "slider" => {
                let c = col(auto_color(&id));
                font(cr, LCARS_FONT, 16.0, false);
                let label = n["text"].as_str().unwrap_or("").to_uppercase();
                let lw = text_w(cr, &label) + 14.0;
                let (min, max, v) = (num(&n["min"]).unwrap_or(0.0), num(&n["max"]).unwrap_or(1.0), num(&n["value"]).unwrap_or(0.0));
                let frac = if max > min { ((v - min) / (max - min)).clamp(0.0, 1.0) } else { 0.0 };
                let shown = if (v.fract()).abs() < 1e-9 { format!("{v:.0}") } else { format!("{v:.2}") };
                let vw = text_w(cr, &shown).max(36.0) + 12.0;
                set(cr, c);
                cr.move_to(x, y + h / 2.0 + 6.0);
                let _ = show_m(cr, &label);
                let (tx, tw) = (x + lw, (w - lw - vw).max(20.0));
                rounded(cr, tx, y + h / 2.0 - 7.0, tw, 14.0, 7.0);
                set(cr, SURFACE2);
                let _ = cr.fill();
                rounded(cr, tx, y + h / 2.0 - 7.0, (tw * frac).max(14.0), 14.0, 7.0);
                set(cr, c);
                let _ = cr.fill();
                rounded(cr, tx + tw * frac - 7.0, y + 6.0, 14.0, h - 12.0, 7.0);
                set(cr, TEXT);
                let _ = cr.fill();
                set(cr, c);
                cr.move_to(x + w - vw + 8.0, y + h / 2.0 + 6.0);
                let _ = show_m(cr, &shown);
                self.hit(tx, y, tw, h, Hit::ProgPtr(id, true));
            }
            "bar" => {
                let bh = h.min(num(&n["height"]).unwrap_or(h));
                rounded(cr, x, y, w, bh, bh / 2.0);
                set(cr, col(auto_color(&id)));
                let _ = cr.fill();
                if let Some(s) = n["text"].as_str() {
                    font(cr, LCARS_FONT, (bh - 4.0).clamp(10.0, 18.0), false);
                    set(cr, BLACK);
                    let s = s.to_uppercase();
                    cr.move_to(x + w - bh / 2.0 - 6.0 - text_w(cr, &s), y + bh - 3.0);
                    let _ = show_m(cr, &s);
                }
            }
            "canvas" => {
                seen.insert(id.clone(), (w.round(), h.round()));
                let _ = cr.save();
                cr.rectangle(x, y, w, h);
                cr.clip();
                set(cr, BLACK);
                let _ = cr.paint();
                cr.translate(x, y);
                if let Some(ops) = f.canvases.get(&id) {
                    let root = self.viewer.as_ref().and_then(|v| v.prog.as_ref()).and_then(|p| p.root.clone());
                    replay(cr, ops, &|path: &str| root.as_ref().and_then(|r| proghost::clean_rel(path.trim_start_matches('/')).ok().map(|rel| r.join(rel))).and_then(|p| self.image_natural(&p, 2048)));
                }
                let _ = cr.restore();
                self.hit(x, y, w, h, Hit::ProgPtr(id, false));
            }
            _ => {}
        }
    }

    /// An LCARS elbow: the north arm (its title), the west rail, a short south arm; content in the dark field it holds
    fn prog_elbow(&self, cr: &Cr, (x, y, w, h): (f64, f64, f64, f64), c: (f64, f64, f64), title: &str) {
        use std::f64::consts::PI;
        let (rail, arm, sarm, ro, ri) = (40.0, 26.0, 12.0, 28.0, 14.0);
        // drawn as a C, mirrored: a backwards C, its rail on the east, the arms reaching west
        let _ = cr.save();
        cr.translate(2.0 * x + w, 0.0);
        cr.scale(-1.0, 1.0);
        set(cr, c);
        // north arm and outer corner
        cr.new_path();
        cr.move_to(x, y + ro);
        cr.arc(x + ro, y + ro, ro, PI, 1.5 * PI);
        cr.line_to(x + w - arm / 2.0, y);
        cr.arc(x + w - arm / 2.0, y + arm / 2.0, arm / 2.0, 1.5 * PI, 0.5 * PI);
        cr.line_to(x + rail + ri, y + arm);
        cr.arc_negative(x + rail + ri, y + arm + ri, ri, 1.5 * PI, PI);
        // west rail down to the south arm
        cr.line_to(x + rail, y + h - sarm - ri);
        cr.arc_negative(x + rail + ri, y + h - sarm - ri, ri, PI, 0.5 * PI);
        let send = x + (w * 0.45).max(rail + ri + 40.0);
        cr.line_to(send, y + h - sarm);
        cr.arc(send, y + h - sarm / 2.0, sarm / 2.0, 1.5 * PI, 0.5 * PI);
        cr.line_to(x + ro, y + h);
        cr.arc(x + ro, y + h - ro, ro, 0.5 * PI, PI);
        cr.close_path();
        let _ = cr.fill();
        let _ = cr.restore();
        if !title.is_empty() {
            font(cr, LCARS_FONT, 20.0, false);
            // the title sits in a break of the arm near its free (west) end, black around it
            let s = ellipsize(cr, title, (w - rail - 90.0).max(0.0));
            let tw = text_w(cr, &s);
            let tx = x + arm + 12.0;
            set(cr, BLACK);
            cr.rectangle(tx - 8.0, y - 1.0, tw + 16.0, arm + 2.0);
            let _ = cr.fill();
            set(cr, c);
            cr.move_to(tx, y + arm - 4.0);
            let _ = show_m(cr, &s);
        }
    }
}

/// A canvas's recorded commands, onto cairo (its origin at the canvas's top left)
fn replay(cr: &Cr, ops: &[Value], image: &dyn Fn(&str) -> Option<cairo::ImageSurface>) {
    let mut fill = TEXT;
    let mut stroke = TEXT;
    let mut alpha = 1.0;
    let mut size = 14.0;
    let mut face = LCARS_FONT;
    let mut align = String::from("left");
    let mut stack: Vec<((f64, f64, f64), (f64, f64, f64), f64, f64, &str, String)> = vec![];
    let src = |cr: &Cr, c: (f64, f64, f64), a: f64| cr.set_source_rgba(c.0, c.1, c.2, a);
    let rgba = |v: &Value, d: (f64, f64, f64)| -> ((f64, f64, f64), Option<f64>) {
        let s = v.as_str().unwrap_or("");
        let h = s.trim_start_matches('#');
        if s.starts_with('#') && h.len() == 8 {
            let a = u32::from_str_radix(&h[6..], 16).map(|a| a as f64 / 255.0).ok();
            return (color(&Value::from(&h[..6]), d), a);
        }
        (color(v, d), None)
    };
    let mut fill_a = None;
    let mut stroke_a = None;
    for op in ops {
        let Some(a) = op.as_array() else { continue };
        let n = |i: usize| a.get(i).and_then(|v| v.as_f64()).filter(|f| f.is_finite()).unwrap_or(0.0);
        match a.first().and_then(|v| v.as_str()).unwrap_or("") {
            "fs" => (fill, fill_a) = rgba(&a[1], fill),
            "ss" => (stroke, stroke_a) = rgba(&a[1], stroke),
            "lw" => cr.set_line_width(n(1).clamp(0.0, 200.0)),
            "fz" => size = n(1).clamp(1.0, 400.0),
            "ff" => face = if a[1].as_str() == Some("mono") { MONO_FONT } else if a[1].as_str() == Some("body") { body() } else { LCARS_FONT },
            "ta" => align = a[1].as_str().unwrap_or("left").to_string(),
            "ga" => alpha = n(1).clamp(0.0, 1.0),
            "sv" => {
                let _ = cr.save();
                stack.push((fill, stroke, alpha, size, face, align.clone()));
            }
            "rs" => {
                let _ = cr.restore();
                if let Some(s) = stack.pop() {
                    (fill, stroke, alpha, size, face, align) = s;
                }
            }
            "tr" => cr.translate(n(1), n(2)),
            "ro" => cr.rotate(n(1)),
            "sc" => cr.scale(if n(1) == 0.0 { 1e-6 } else { n(1) }, if n(2) == 0.0 { 1e-6 } else { n(2) }),
            "bp" => cr.new_path(),
            "m" => cr.move_to(n(1), n(2)),
            "l" => cr.line_to(n(1), n(2)),
            "c" => cr.curve_to(n(1), n(2), n(3), n(4), n(5), n(6)),
            "q" => {
                let (x0, y0) = cr.current_point().unwrap_or((n(1), n(2)));
                let (qx, qy, x, y) = (n(1), n(2), n(3), n(4));
                cr.curve_to(x0 + 2.0 / 3.0 * (qx - x0), y0 + 2.0 / 3.0 * (qy - y0), x + 2.0 / 3.0 * (qx - x), y + 2.0 / 3.0 * (qy - y), x, y);
            }
            "a" => {
                if a.get(6).and_then(|v| v.as_bool()).unwrap_or(false) {
                    cr.arc_negative(n(1), n(2), n(3).max(0.0), n(4), n(5));
                } else {
                    cr.arc(n(1), n(2), n(3).max(0.0), n(4), n(5));
                }
            }
            "r" => cr.rectangle(n(1), n(2), n(3), n(4)),
            "z" => cr.close_path(),
            "f" => {
                src(cr, fill, alpha * fill_a.unwrap_or(1.0));
                let _ = cr.fill_preserve();
            }
            "s" => {
                src(cr, stroke, alpha * stroke_a.unwrap_or(1.0));
                let _ = cr.stroke_preserve();
            }
            "cl" => {
                cr.clip();
            }
            "fr" => {
                // (as a browser's: the open path is left alone)
                let path = cr.copy_path().ok();
                cr.new_path();
                src(cr, fill, alpha * fill_a.unwrap_or(1.0));
                cr.rectangle(n(1), n(2), n(3), n(4));
                let _ = cr.fill();
                if let Some(p) = path {
                    cr.append_path(&p);
                }
            }
            "sr" => {
                // (as a browser's: the open path is left alone)
                let path = cr.copy_path().ok();
                cr.new_path();
                src(cr, stroke, alpha * stroke_a.unwrap_or(1.0));
                cr.rectangle(n(1), n(2), n(3), n(4));
                let _ = cr.stroke();
                if let Some(p) = path {
                    cr.append_path(&p);
                }
            }
            "cr" => {
                // (as a browser's: the open path is left alone)
                let path = cr.copy_path().ok();
                cr.new_path();
                cr.set_source_rgb(0.0, 0.0, 0.0);
                cr.rectangle(n(1), n(2), n(3), n(4));
                let _ = cr.fill();
                if let Some(p) = path {
                    cr.append_path(&p);
                }
            }
            "pl" => {
                src(cr, fill, alpha * fill_a.unwrap_or(1.0));
                rounded(cr, n(1), n(2), n(3), n(4), (n(3).min(n(4)) / 2.0).max(0.0));
                let _ = cr.fill();
            }
            "ft" => {
                let s = a.get(1).and_then(|v| v.as_str()).unwrap_or("");
                font(cr, face, size, false);
                let tw = text_w(cr, s);
                let x = match align.as_str() {
                    "center" => n(2) - tw / 2.0,
                    "right" | "end" => n(2) - tw,
                    _ => n(2),
                };
                src(cr, fill, alpha * fill_a.unwrap_or(1.0));
                cr.new_path();
                cr.move_to(x, n(3));
                let _ = show_m(cr, s);
                cr.new_path();
            }
            // drawImage: a picture of its bundle, at its own size or scaled to w x h
            "im" => {
                let Some(img) = image(a.get(1).and_then(|v| v.as_str()).unwrap_or("")) else { continue };
                let (iw, ih) = (img.width() as f64, img.height() as f64);
                let (w, h) = (if n(4) > 0.0 { n(4) } else { iw }, if n(5) > 0.0 { n(5) } else { ih });
                let _ = cr.save();
                cr.translate(n(2), n(3));
                cr.scale(w / iw.max(1.0), h / ih.max(1.0));
                let _ = cr.set_source_surface(&img, 0.0, 0.0);
                let _ = cr.paint_with_alpha(alpha);
                let _ = cr.restore();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use boa_engine::{Context, Source};

    fn eval(cx: &mut Context, code: &str) -> Value {
        let v = cx.eval(Source::from_bytes(code)).unwrap_or_else(|e| panic!("{e}"));
        cx.run_jobs().unwrap();
        v.as_string().map(|s| serde_json::from_str(&s.to_std_string_escaped()).unwrap()).unwrap_or(Value::Null)
    }

    fn find<'a>(n: &'a Value, t: &str, out: &mut Vec<&'a Value>) {
        if n["t"] == t {
            out.push(n);
        }
        for c in n["c"].as_array().into_iter().flatten() {
            find(c, t, out);
        }
    }

    #[test]
    fn forecast_example_runs_draws_and_publishes() {
        let src = include_str!("../examples/forecast.lcars.ts");
        let js = compile(src, "forecast.lcars.ts").unwrap();
        let mut cx = Context::default();
        eval(&mut cx, RUNTIME_JS);
        eval(&mut cx, r#"__rt.init({"from":"agent.test.host.me","allow":["agent.test.host.me"],"limits":{"max_message":262144,"rate_per_min":10}}); undefined"#);
        eval(&mut cx, &js);
        let f = eval(&mut cx, "__rt.frame(0)");
        assert_eq!(f["title"], "FORECAST");
        assert!(f["canvases"]["surface"].as_array().unwrap().len() > 300, "the surface is drawn");
        let mut buttons = vec![];
        find(&f["root"], "button", &mut buttons);
        let send = buttons.iter().find(|b| b["text"].as_str().unwrap().starts_with("SEND")).unwrap()["id"].clone();
        // a drag turns it; the send button publishes to the sender
        eval(&mut cx, &format!("__rt.event({}); __rt.event({}); undefined", json!({"type":"pointer","id":"surface","phase":"down","x":10,"y":10}), json!({"type":"pointer","id":"surface","phase":"move","x":60,"y":30})));
        eval(&mut cx, &format!("__rt.event({}); undefined", json!({"type":"click","id":send})));
        let f = eval(&mut cx, "__rt.frame(40)");
        let p = f["publish"].as_array().unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0]["routing_key"], "agent.test.host.me");
        assert!(p[0]["body"].as_str().unwrap().contains("\"action\":\"detail\""));
        // the panel says it went: the program shows it
        eval(&mut cx, &format!("__rt.event({}); undefined", json!({"type":"published","n":p[0]["n"],"ok":true})));
        let f = eval(&mut cx, "__rt.frame(80)");
        let mut labels = vec![];
        find(&f["root"], "label", &mut labels);
        assert!(labels.iter().any(|l| l["text"].as_str().unwrap().starts_with("SENT TO")), "{labels:?}");
        // the agent answers: the program takes it (bus.onmessage) and shows it
        assert_eq!(f["listens"], true);
        eval(&mut cx, &format!("__rt.event({}); undefined", json!({"type":"message","msg":{"from":"agent.test.host.me","data":"gusts to 60"}})));
        let f = eval(&mut cx, "__rt.frame(120)");
        let mut labels = vec![];
        find(&f["root"], "label", &mut labels);
        assert!(labels.iter().any(|l| l["text"] == "AGENT: gusts to 60"), "{labels:?}");
        // not allowed elsewhere
        let r = eval(&mut cx, "let r='';bus.publish('agent.other.x.y','hi').catch(e=>r=e.message); undefined");
        let _ = r;
        assert_eq!(eval(&mut cx, "JSON.stringify(r)"), json!("not-allowed: agent.other.x.y"));
    }

    #[test]
    fn fill_rect_leaves_the_open_path_alone() {
        let surf = cairo::ImageSurface::create(cairo::Format::Rgb24, 40, 20).unwrap();
        let cr = Cr::new(&surf).unwrap();
        let ops = json!([["fs", "#ffffff"], ["bp"], ["r", 0, 0, 20, 20], ["f"], ["fs", "#000000"], ["fr", 30, 0, 5, 5]]);
        replay(&cr, ops.as_array().unwrap(), &|_| None);
        drop(cr);
        let mut surf = surf;
        let stride = surf.stride() as usize;
        let d = surf.data().unwrap();
        // the square stays white
        assert_eq!(d[10 * stride + 10 * 4], 255);
    }

    #[test]
    fn agent_and_long_buttons_are_debounced() {
        let src = r#"let a = 0, l = 0;
lcars.app({ title: "T" }, (ui) => {
  if (ui.button("ASK", { id: "ask", agent: true })) a++;
  if (ui.button("LONG", { id: "long", long: true })) l++;
  ui.label(a + "/" + l, { id: "n" });
});"#;
        let info = json!({"from": "agent.x", "allow": ["agent.x"], "limits": {}});
        let mut e = Engine::new(src, "t.lcars.ts", &info, proghost::HostCfg { root: None, main: "t.lcars.ts".into(), slug: "test".into() }).unwrap();
        let count = |e: &mut Engine| {
            let f = e.eval("__rt.frame(0)").unwrap();
            let mut l = vec![];
            find(&f["root"], "label", &mut l);
            let mut b = vec![];
            find(&f["root"], "button", &mut b);
            (l[0]["text"].as_str().unwrap().to_string(), b.iter().map(|b| (b["kind"].as_str().unwrap_or("").to_string(), b["busy"] == true)).collect::<Vec<_>>())
        };
        for _ in 0..2 {
            e.event(&json!({"type": "click", "id": "ask"})).unwrap();
            e.event(&json!({"type": "click", "id": "long"})).unwrap();
            count(&mut e);
        }
        // pressed twice each: counted once, both held
        let (n, b) = count(&mut e);
        assert_eq!(n, "1/1");
        assert_eq!(b, vec![("agent".into(), true), ("long".into(), true)]);
        // the agent answers: the long one is free again
        e.event(&json!({"type": "message", "msg": {"data": "ok"}})).unwrap();
        e.event(&json!({"type": "click", "id": "long"})).unwrap();
        count(&mut e);
        assert_eq!(count(&mut e).0, "1/2");
    }

    #[test]
    fn errors_are_reported_with_lines() {
        let e = compile("let x: number = ;\n", "bad.lcars.ts").unwrap_err();
        assert!(e.starts_with("bad.lcars.ts:1:"), "{e}");
        assert!(compile("import x from './y';", "m.lcars.ts").is_err());
    }
}
