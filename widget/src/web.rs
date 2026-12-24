//! The panel in a browser (Emscripten): the same panel, drawn by Cairo into a buffer the page puts on a canvas
//! (web/index.html: the mouse, touch, keys and the page's size). There is no network: the bus is made up, in the page
//! (webbus.rs). One thread: what the other platforms do on a thread is done between frames (`later`).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{c_char, CStr};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Instant;

use super::*;

struct State {
    app: App,
    rx: mpsc::Receiver<Msg>,
    /// the page in CSS pixels, and device pixels to one
    size: (u32, u32, f64),
    /// the last frame: premultiplied BGRA, the page's to copy
    canvas: Vec<u8>,
    canvas_size: (i32, i32),
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

thread_local! {
    /// a program is animating: the page comes back 30 times a second
    static PROG_ANIM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Work another platform does on a thread: done after the next frame, one job a turn
static JOBS: Mutex<VecDeque<Box<dyn FnOnce() + Send>>> = Mutex::new(VecDeque::new());

pub(crate) fn later(f: impl FnOnce() + Send + 'static) {
    if let Ok(mut q) = JOBS.lock() {
        q.push_back(Box::new(f));
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}

pub(crate) fn wake() {}

/// What the jobs send to the panel
pub(crate) struct Sender<T>(mpsc::Sender<T>);

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Sender(self.0.clone())
    }
}

impl<T> Sender<T> {
    pub(crate) fn send(&self, t: T) -> Result<(), mpsc::SendError<T>> {
        self.0.send(t)
    }
}

pub(crate) struct KeyEvent {
    pub keysym: Keysym,
    pub utf8: Option<String>,
}

#[derive(Default)]
pub(crate) struct Plat {
    /// the pointer, in CSS pixels
    at: (f64, f64),
    touched: bool,
}

impl App {
    pub(crate) fn show(&mut self, _: bool) {
        self.focused = true;
        self.hide_at = None;
        self.after_show();
    }

    pub(crate) fn hide(&mut self) {
        // (a page has nowhere to go: CLOSE leaves it as it is)
        self.hide_at = None;
        self.anim = None;
        self.status = "this is the panel in a page: it has nowhere to hide".into();
        self.needs_redraw = true;
    }

    pub(crate) fn toggle(&mut self) {}

    pub(crate) fn toggle_full(&mut self) {
        self.full = !self.full;
        js("document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen()");
        self.needs_redraw = true;
    }

    pub(crate) fn unmap(&mut self) {}

    pub(crate) fn resize_overlay(&mut self, _: u32, _: u32) {}

    pub(crate) fn shown(&self) -> bool {
        true
    }

    pub(crate) fn has_overlay(&self) -> bool {
        false
    }

    pub(crate) fn is_window(&self) -> bool {
        true
    }

    pub(crate) fn has_touch(&self) -> bool {
        self.plat.touched
    }
}

pub(crate) fn plat_main(_: bool, _: bool) -> anyhow::Result<()> {
    Ok(())
}

extern "C" {
    fn emscripten_run_script(script: *const c_char);
}

/// JavaScript in the page
pub(crate) fn js(code: &str) {
    if let Ok(c) = std::ffi::CString::new(code) {
        unsafe { emscripten_run_script(c.as_ptr()) };
    }
}

/// A string as a JavaScript literal
fn lit(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

pub(crate) fn copy_text(text: &str) -> bool {
    js(&format!("navigator.clipboard && navigator.clipboard.writeText({})", lit(text)));
    true
}

pub(crate) enum Pasted {
    #[allow(dead_code)]
    Picture(PathBuf),
    #[allow(dead_code)]
    Text(String),
}

/// (the page types what is pasted itself: its paste event)
pub(crate) fn paste(_: &std::path::Path) -> Option<Pasted> {
    None
}

/// A WAV, played by the page (Web Audio) at a volume: its bytes handed over as they are
pub(crate) fn play_file(path: &std::path::Path, volume: f64) {
    let Ok(bytes) = fs::read(path) else { return };
    play_wav(&bytes, volume);
}

/// Sound in the viewer (media.rs): the page plays it (Web Audio), one at a time
pub(crate) fn media_play(wav: &[u8]) {
    js(&format!("Module.agentbusMedia && Module.agentbusMedia(Module.HEAPU8.slice({}, {}))", wav.as_ptr() as usize, wav.as_ptr() as usize + wav.len()));
}

pub(crate) fn media_stop() {
    js("Module.agentbusMediaStop && Module.agentbusMediaStop()");
}

pub(crate) fn play_wav(bytes: &[u8], volume: f64) {
    js(&format!("Module.agentbusPlay && Module.agentbusPlay(Module.HEAPU8.slice({}, {}), {volume})", bytes.as_ptr() as usize, bytes.as_ptr() as usize + bytes.len()));
}

pub(crate) fn restart(_: &mut App) {
    js("location.reload()");
}

/// The voice: pieces of text for the page's worker to make (piper-lcars) and play in turn; it calls web_voice_done
/// for each one played
pub(crate) fn say(pieces: &[String], epoch: u64, volume: f64) {
    js(&format!("Module.agentbusSay && Module.agentbusSay({}, {epoch}, {volume}, {})", serde_json::to_string(pieces).unwrap_or_else(|_| "[]".into()), voice::speed()));
}

/// The page began to play a piece: the words are heard (SPEAK's underline full)
#[no_mangle]
pub extern "C" fn web_voice_started(epoch: f64) {
    voice::started(epoch as u64);
}

#[no_mangle]
pub extern "C" fn web_voice_done(epoch: f64) {
    voice::played(epoch as u64);
}

/// The page asks: the panel, built on the made-up bus
pub(crate) fn start() {
    std::env::set_var("HOME", "/home/web");
    std::env::set_var("XDG_RUNTIME_DIR", "/tmp");
    std::env::set_var("FONTCONFIG_FILE", "/fonts/fonts.conf");
    let _ = fs::create_dir_all("/home/web/.config/rabbitmq");
    let _ = fs::write("/home/web/.config/rabbitmq/host-label", "browser");
    set_body(&load_font());
    let (tx, rx) = mpsc::channel::<Msg>();
    let mut app = match build_app(Plat::default(), Sender(tx.clone()), false, false, false) {
        Ok(a) => a,
        Err(e) => {
            js(&format!("console.error({})", lit(&format!("the panel did not start: {e}"))));
            return;
        }
    };
    app.configured = true;
    app.focused = true;
    app.kb_focus = true;
    demo(&mut app);
    webbus::start(Sender(tx));
    webbus::seed(&app.msgs);
    app.after_show();
    STATE.with(|s| *s.borrow_mut() = Some(State { app, rx, size: (800, 600, 1.0), canvas: Vec::new(), canvas_size: (0, 0) }));
}

// ---- what the page calls ------------------------------------------------------------------------------------------

#[no_mangle]
pub extern "C" fn web_resize(width: u32, height: u32, dpr: f64) {
    with(|s| {
        s.size = (width, height, dpr);
        s.app.width = width;
        s.app.height = height;
        s.app.scale = dpr.ceil() as i32;
        s.app.needs_redraw = true;
    });
}

/// A turn of the panel: messages in, its clock, one job; true when it wants drawing
#[no_mangle]
pub extern "C" fn web_tick() -> bool {
    webbus::tick();
    PROG_ANIM.with(|a| a.set(prog::pump()));
    let job = JOBS.lock().ok().and_then(|mut q| q.pop_front());
    if let Some(job) = job {
        job();
    }
    with(|s| {
        while let Ok(m) = s.rx.try_recv() {
            s.app.on_msg(m);
        }
        s.app.tick();
        s.app.needs_redraw
    })
    .unwrap_or(false)
}

/// Draws the panel; the frame's pixels (BGRA, premultiplied) are at web_pixels(), web_pixels_w() wide
#[no_mangle]
pub extern "C" fn web_draw() {
    with(|s| {
        let (w, h, f) = s.size;
        let (pw, ph) = ((w as f64 * f).round() as i32, (h as f64 * f).round() as i32);
        if pw <= 0 || ph <= 0 {
            return;
        }
        s.canvas.resize(pw as usize * ph as usize * 4, 0);
        s.canvas_size = (pw, ph);
        s.app.frame_begin();
        s.app.paint_frame(&mut s.canvas, pw, ph, f);
        s.app.needs_redraw = false;
        s.app.last_draw = Instant::now();
    });
}

#[no_mangle]
pub extern "C" fn web_pixels() -> *const u8 {
    with(|s| s.canvas.as_ptr()).unwrap_or(std::ptr::null())
}

#[no_mangle]
pub extern "C" fn web_pixels_w() -> i32 {
    with(|s| s.canvas_size.0).unwrap_or(0)
}

#[no_mangle]
pub extern "C" fn web_pixels_h() -> i32 {
    with(|s| s.canvas_size.1).unwrap_or(0)
}

/// Milliseconds until the panel wants a turn, or -1: none
#[no_mangle]
pub extern "C" fn web_wait() -> f64 {
    if JOBS.lock().map(|q| !q.is_empty()).unwrap_or(false) || webbus::busy() {
        return 0.0;
    }
    let app = with(|s| s.app.wait_time().map(|d| d.as_millis() as f64)).flatten();
    // a program animating: 30 a second; the next made-up message: when it is due
    let prog = PROG_ANIM.with(|a| a.get()).then_some(33.0);
    [app, prog, webbus::next_ms()].into_iter().flatten().fold(-1.0, |m, x| if m < 0.0 { x } else { m.min(x) })
}

/// The mouse: kind 0 move, 1 press, 2 release, 3 leave, 4 wheel (dy: CSS pixels, down positive)
#[no_mangle]
pub extern "C" fn web_pointer(kind: i32, x: f64, y: f64, dy: f64) {
    with(|s| {
        s.app.plat.at = (x, y);
        let k = match kind {
            0 => Ptr::Motion,
            1 => Ptr::Press,
            2 => Ptr::Release,
            3 => Ptr::Leave,
            _ => Ptr::Axis { value120: 0, absolute: dy },
        };
        if let Some(near) = s.app.pointer_event(k, (x, y)) {
            js(&format!("document.getElementById('panel').style.cursor = {}", lit(if near { "ew-resize" } else { "default" })));
        }
    });
}

/// A finger: 0 down, 1 up, 2 move, 3 cancel
#[no_mangle]
pub extern "C" fn web_touch(action: i32, id: i32, x: f64, y: f64) {
    with(|s| {
        s.app.plat.touched = true;
        match action {
            0 => s.app.touch_down(id, (x, y)),
            1 => s.app.touch_up(id),
            2 => s.app.touch_motion(id, (x, y)),
            _ => s.app.touch_cancel(),
        }
        s.app.needs_redraw = true;
    });
}

/// A key: its X keysym (the page maps the browser's names), the text it types, and the modifiers held
#[no_mangle]
pub extern "C" fn web_key(keysym: u32, text: *const c_char, ctrl: bool, shift: bool) {
    let utf8 = if text.is_null() { None } else { unsafe { CStr::from_ptr(text) }.to_str().ok().filter(|t| !t.is_empty()).map(String::from) };
    with(|s| {
        s.app.ctrl = ctrl;
        s.app.shift = shift;
        s.app.key(KeyEvent { keysym: Keysym::new(keysym), utf8 });
        s.app.needs_redraw = true;
    });
}

/// The page lost or got the keyboard
#[no_mangle]
pub extern "C" fn web_focus(on: bool) {
    with(|s| {
        s.app.focused = on;
        s.app.kb_focus = on;
        if !on {
            s.app.kb_leave();
        }
        s.app.needs_redraw = true;
    });
}
