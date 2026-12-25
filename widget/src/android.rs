//! The panel on Android: the same panel, drawn by Cairo into a buffer the app shows (android/apps/agentbus, Kotlin:
//! the screen, touch, the phone's keyboard, clipboard, speech, sounds and notifications). Everything of the panel runs
//! on the app's main thread; the bus is read by threads that wake it.

use std::cell::RefCell;
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::Instant;

use jni::objects::{GlobalRef, JByteBuffer, JObject, JShortArray, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jlong};
use jni::{JNIEnv, JavaVM};

use super::*;

static VM: OnceLock<JavaVM> = OnceLock::new();
/// the app's Bridge object (Bridge.kt)
static BRIDGE: OnceLock<GlobalRef> = OnceLock::new();

struct State {
    app: App,
    rx: mpsc::Receiver<Msg>,
    /// the screen in pixels, and pixels to a logical pixel
    size: (u32, u32, f64),
    /// how many characters the keyboard is still composing at the caret
    composing: usize,
    /// what STT has recorded so far
    ear: ears::Ear,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f)))
}

/// A call into the app, from whichever thread
fn bridge<R: Default>(f: impl FnOnce(&mut JNIEnv, &JObject) -> jni::errors::Result<R>) -> R {
    let (Some(vm), Some(object)) = (VM.get(), BRIDGE.get()) else { return R::default() };
    let Ok(mut env) = vm.attach_current_thread_permanently() else { return R::default() };
    let out = env.with_local_frame(16, |env| f(env, object.as_obj()));
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    out.unwrap_or_default()
}

fn call(method: &str) {
    bridge(|env, b| env.call_method(b, method, "()V", &[]).map(drop));
}

fn call_str(method: &str, a: &str) {
    bridge(|env, b| {
        let a = env.new_string(a)?;
        env.call_method(b, method, "(Ljava/lang/String;)V", &[JValue::Object(&a)]).map(drop)
    });
}

pub(crate) fn wake() {
    call("wake");
}

pub(crate) fn open(p: &std::path::Path) {
    call_str("open", &p.to_string_lossy());
}

/// SAVE: the phone's picker, the file's own type and name given (a name taken becomes "name (1).ext")
pub(crate) fn save(p: &std::path::Path) {
    call_str("save", &p.to_string_lossy());
}

/// A file to another app: the share sheet
pub(crate) fn share(p: &std::path::Path) {
    call_str("share", &p.to_string_lossy());
}

/// A message's text to another app: the share sheet (Android keeps a shared text under about 100 KB)
pub(crate) fn share_text(subject: &str, text: &str) {
    let mut end = text.len().min(100_000);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let text = &text[..end];
    bridge(|env, b| {
        let (s, t) = (env.new_string(subject)?, env.new_string(text)?);
        env.call_method(b, "shareText", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::Object(&s), JValue::Object(&t)]).map(drop)
    });
}

/// A file (a picture) onto the clipboard, as a content URI
pub(crate) fn copy_file(p: &std::path::Path) {
    call_str("copyFile", &p.to_string_lossy());
}

pub(crate) fn voice(on: bool) {
    bridge(|env, b| env.call_method(b, "voice", "(Z)V", &[JValue::Bool(on as u8)]).map(drop));
}

pub(crate) fn pick_file() {
    call("pick");
}

/// ATTACH: the phone's own file picker; the file chosen comes back by Native.attached
pub(crate) fn pick_attach() {
    call("pickAttach");
}

pub(crate) fn keyboard(show: bool) {
    bridge(|env, b| env.call_method(b, "keyboard", "(Z)V", &[JValue::Bool(show as u8)]).map(drop));
}

pub(crate) fn notify(title: &str, body: &str) {
    let body: String = body.chars().take(600).collect();
    bridge(|env, b| {
        let (t, x) = (env.new_string(title)?, env.new_string(&body)?);
        env.call_method(b, "tell", "(Ljava/lang/String;Ljava/lang/String;)V", &[JValue::Object(&t), JValue::Object(&x)]).map(drop)
    });
}

pub(crate) fn play_file(path: &std::path::Path, volume: f64) {
    bridge(|env, b| {
        let p = env.new_string(path.to_string_lossy())?;
        env.call_method(b, "play", "(Ljava/lang/String;F)V", &[JValue::Object(&p), JValue::Float(volume as f32)]).map(drop)
    });
}

/// The voice: one piece played by a player of its own (Bridge.voicePlay, a MediaPlayer on the media stream; the
/// sound effects' SoundPool keeps samples by path and cuts them short). False if it could not start
pub(crate) fn voice_play(path: &std::path::Path, volume: f64) -> bool {
    bridge(|env, b| {
        let p = env.new_string(path.to_string_lossy())?;
        env.call_method(b, "voicePlay", "(Ljava/lang/String;F)Z", &[JValue::Object(&p), JValue::Float(volume as f32)])?.z()
    })
}

pub(crate) fn voice_playing() -> bool {
    bridge(|env, b| env.call_method(b, "voicePlaying", "()Z", &[])?.z())
}

/// Sound in the viewer (media.rs): a WAV on a player of its own
pub(crate) fn media_play(path: &std::path::Path) {
    call_str("mediaPlay", &path.to_string_lossy());
}

pub(crate) fn media_stop() {
    call("mediaStop");
}

pub(crate) fn voice_stop() {
    call("voiceStop");
}

/// A link, in the phone's browser
pub(crate) fn open_url(u: &str) {
    call_str("openUrl", u);
}

pub(crate) fn copy_text(text: &str) -> bool {
    call_str("copy", text);
    true
}

pub(crate) enum Pasted {
    #[allow(dead_code)]
    Picture(PathBuf),
    Text(String),
}

pub(crate) fn paste(_png: &std::path::Path) -> Option<Pasted> {
    let text: String = bridge(|env, b| {
        let s = env.call_method(b, "clipboard", "()Ljava/lang/String;", &[])?.l()?;
        let s = JString::from(s);
        let text: String = env.get_string(&s)?.into();
        Ok(text)
    });
    Some(text).filter(|t| !t.is_empty()).map(Pasted::Text)
}

/// Start the process again (the bus was just set up)
pub(crate) fn restart(app: &mut App) {
    app.needs_redraw = true;
    std::thread::spawn(|| {
        winbus::unregister();
        call("restart");
    });
}

/// What the reader threads send to the app
pub(crate) struct Sender<T>(mpsc::Sender<T>);

impl<T> Clone for Sender<T> {
    fn clone(&self) -> Self {
        Sender(self.0.clone())
    }
}

impl<T> Sender<T> {
    pub(crate) fn send(&self, t: T) -> Result<(), mpsc::SendError<T>> {
        self.0.send(t)?;
        wake();
        Ok(())
    }
}

pub(crate) struct KeyEvent {
    pub keysym: Keysym,
    pub utf8: Option<String>,
}

#[derive(Default)]
pub(crate) struct Plat {
    /// the app is on screen
    resumed: bool,
}

impl App {
    pub(crate) fn show(&mut self, _: bool) {
        if self.plat.resumed {
            self.focused = true;
            self.hide_at = None;
            self.after_show();
        }
    }

    pub(crate) fn hide(&mut self) {
        self.hide_at = None;
        self.anim = None;
        call("hide");
    }

    pub(crate) fn toggle(&mut self) {}

    pub(crate) fn toggle_full(&mut self) {}

    pub(crate) fn unmap(&mut self) {}

    pub(crate) fn resize_overlay(&mut self, _: u32, _: u32) {}

    pub(crate) fn shown(&self) -> bool {
        self.plat.resumed
    }

    pub(crate) fn has_overlay(&self) -> bool {
        false
    }

    pub(crate) fn is_window(&self) -> bool {
        true
    }

    pub(crate) fn has_touch(&self) -> bool {
        true
    }
}

pub(crate) fn plat_main(_: bool, _: bool) -> anyhow::Result<()> {
    Ok(())
}

/// The phone's fonts, and the LCARS face the app unpacks, as fontconfig knows them
fn fonts(home: &str, cache: &str) {
    let alias = |family: &str, to: &str| format!("<alias binding=\"same\"><family>{family}</family><prefer><family>{to}</family></prefer></alias>\n");
    let conf = format!(
        "<?xml version=\"1.0\"?>\n<fontconfig>\n<dir>/system/fonts</dir>\n<dir>{home}/fonts</dir>\n<cachedir>{cache}/fontconfig</cachedir>\n{}{}{}{}{}</fontconfig>\n",
        alias("Arial", "Roboto"),
        alias("Sans", "Roboto"),
        alias("sans-serif", "Roboto"),
        alias("monospace", "Droid Sans Mono"),
        alias(MONO_FONT, "Droid Sans Mono"),
    );
    let path = format!("{home}/fonts.conf");
    if fs::write(&path, conf).is_ok() {
        std::env::set_var("FONTCONFIG_FILE", path);
    }
}

fn start(home: &str, cache: &str, name: &str) -> anyhow::Result<()> {
    std::env::set_var("HOME", home);
    std::env::set_var("XDG_RUNTIME_DIR", cache);
    std::env::set_var("TMPDIR", cache);
    errs::start();
    fonts(home, cache);
    errs::stage("fonts");
    // the device's name on the bus, until the form gives another
    let label = bus_dir().join("host-label");
    if !label.is_file() {
        fs::create_dir_all(bus_dir())?;
        fs::write(label, name)?;
    }
    set_body(&load_font());
    MIRROR.store(load_mirror(), Ordering::Relaxed);
    SOUNDS_ON.store(load_sounds(), Ordering::Relaxed);
    SFX_VOL.store(load_sfx_vol(), Ordering::Relaxed);
    VOICE_SPEED.store(load_voice_speed(), Ordering::Relaxed);
    VOICE_VOL.store(load_voice_vol(), Ordering::Relaxed);
    ANSWER_ALL.store(load_flag("answer_all"), Ordering::Relaxed);
    ANDROID_INPUT.store(load_flag("android_input"), Ordering::Relaxed);
    let (tx, rx) = mpsc::channel::<Msg>();
    errs::stage("settings read");
    let mut app = build_app(Plat::default(), Sender(tx), false, false, false)?;
    app.configured = true;
    if credentials().is_none() {
        errs::stage("no bus yet: its form");
        app.open_form();
    }
    errs::stage("state kept; waiting for the first frame");
    STATE.with(|s| *s.borrow_mut() = Some(State { app, rx, size: (0, 0, 1.0), composing: 0, ear: Default::default() }));
    Ok(())
}

impl State {
    fn point(&self, x: f32, y: f32) -> (f64, f64) {
        (x as f64 / self.size.2, y as f64 / self.size.2)
    }

    /// Text from the keyboard or from speech, at the caret of whatever is being typed in
    fn insert(&mut self, text: &str) {
        self.app.osk_edit(|a| {
            let c = a.caret.min(a.input.len());
            a.input.insert_str(c, text);
            a.caret = c + text.len();
        });
        self.app.needs_redraw = true;
    }

    fn erase(&mut self, n: usize) {
        for _ in 0..n {
            self.app.osk_edit(|a| a.backspace());
        }
        self.app.needs_redraw = true;
    }
}

fn string(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

// ---- called by Native.kt, all on the main thread ----------------------------------------------------------------

#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_init(mut env: JNIEnv, _: JObject, bridge_object: JObject, home: JString, cache: JString, name: JString) {
    if STATE.with(|s| s.borrow().is_some()) {
        return;
    }
    if let Ok(vm) = env.get_java_vm() {
        let _ = VM.set(vm);
    }
    if let Ok(g) = env.new_global_ref(bridge_object) {
        let _ = BRIDGE.set(g);
    }
    let (home, cache, name) = (string(&mut env, &home), string(&mut env, &cache), string(&mut env, &name));
    if let Err(e) = start(&home, &cache, &name) {
        errs::report("start-failed", &format!("{e:#}"));
        let _ = env.throw_new("java/lang/RuntimeException", e.to_string());
    }
}

#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_resize(_: JNIEnv, _: JObject, width: jint, height: jint, density: jfloat) {
    with(|s| {
        let f = (density as f64).max(0.5);
        s.size = (width.max(1) as u32, height.max(1) as u32, f);
        s.app.width = (width as f64 / f).round() as u32;
        s.app.height = (height as f64 / f).round() as u32;
        s.app.scale = f.ceil() as i32;
        s.app.needs_redraw = true;
    });
}

/// The panel painted into the app's bitmap buffer (RGBA, the size last given)
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_draw(env: JNIEnv, _: JObject, buffer: JByteBuffer) {
    let (Ok(at), Ok(len)) = (env.get_direct_buffer_address(&buffer), env.get_direct_buffer_capacity(&buffer)) else { return };
    with(|s| {
        let (w, h, f) = s.size;
        if len < w as usize * h as usize * 4 {
            return;
        }
        // SAFETY: a direct buffer of at least w * h * 4 bytes, ours for the length of this call
        let out = unsafe { std::slice::from_raw_parts_mut(at, w as usize * h as usize * 4) };
        s.app.frame_begin();
        let mut canvas = vec![0u8; out.len()];
        s.app.paint_frame(&mut canvas, w as i32, h as i32, f);
        // Cairo's BGRA (premultiplied, over black) to the bitmap's RGBA
        for (to, from) in out.chunks_exact_mut(4).zip(canvas.chunks_exact(4)) {
            to.copy_from_slice(&[from[2], from[1], from[0], 255]);
        }
        s.app.needs_redraw = false;
        s.app.last_draw = Instant::now();
        errs::ready();
    });
}

/// action: 0 the first finger down, 4 another down, 1 one up, 2 one moved, 3 the touch cancelled
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_touch(_: JNIEnv, _: JObject, action: jint, id: jint, x: jfloat, y: jfloat) {
    with(|s| {
        let at = s.point(x, y);
        match action {
            0 => {
                // a finger down with none up before it: that one was lost
                s.app.touch_cancel();
                s.app.touch_down(id, at)
            }
            // another finger down with one already there (a pinch on the viewer's picture; elsewhere ignored)
            4 => s.app.touch_down(id, at),
            1 => s.app.touch_up(id),
            2 => s.app.touch_motion(id, at),
            _ => s.app.touch_cancel(),
        }
    });
}

/// Text the keyboard is composing (replaced by what comes next) or has settled on
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_text(mut env: JNIEnv, _: JObject, text: JString, composing: jboolean) {
    let text = string(&mut env, &text);
    with(|s| {
        let old = std::mem::replace(&mut s.composing, if composing != 0 { text.chars().count() } else { 0 });
        s.erase(old);
        s.insert(&text);
    });
}

#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_composed(_: JNIEnv, _: JObject) {
    with(|s| s.composing = 0);
}

/// code: 0 enter (sends), 1 backspace, 2 escape / back, 3 left, 4 right, 5 up, 6 down, 7 tab
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_key(_: JNIEnv, _: JObject, code: jint) {
    let keysym = match code {
        0 => Keysym::Return,
        1 => Keysym::BackSpace,
        2 => Keysym::Escape,
        3 => Keysym::Left,
        4 => Keysym::Right,
        5 => Keysym::Up,
        6 => Keysym::Down,
        _ => Keysym::Tab,
    };
    with(|s| {
        s.composing = 0;
        s.app.key(KeyEvent { keysym, utf8: None });
        s.app.needs_redraw = true;
    });
}

/// The back button: closes what is over the messages; false when there is nothing (the app goes to the background)
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_back(_: JNIEnv, _: JObject) -> jboolean {
    with(|s| {
        if s.app.osk {
            s.app.osk = false;
        } else if s.app.interrupted() {
            s.app.key(KeyEvent { keysym: Keysym::Escape, utf8: None });
            s.app.menu_open = false;
        } else if s.app.live {
            s.app.live = false;
        } else {
            return 0;
        }
        s.app.needs_redraw = true;
        1
    })
    .unwrap_or(0)
}

#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_resumed(_: JNIEnv, _: JObject, on: jboolean) {
    with(|s| {
        s.app.plat.resumed = on != 0;
        s.app.kb_focus = on != 0;
        if on != 0 {
            s.app.show(true);
        } else {
            s.app.touch_cancel();
            s.app.focused = false;
            s.app.kb_leave();
            VISIBLE.store(false, Ordering::Relaxed);
        }
        s.app.needs_redraw = true;
    });
}

/// The bus's news taken in and timers run: true when the screen should be drawn again
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_tick(_: JNIEnv, _: JObject) -> jboolean {
    with(|s| {
        while let Ok(m) = s.rx.try_recv() {
            s.app.on_msg(m);
        }
        s.app.tick();
        (s.app.needs_redraw && s.app.plat.resumed) as jboolean
    })
    .unwrap_or(0)
}

/// Milliseconds until the next tick is wanted, -1 for none
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_wait(_: JNIEnv, _: JObject) -> jlong {
    with(|s| s.app.wait_time().map_or(-1, |d| d.as_millis() as jlong)).unwrap_or(-1)
}

/// STT: the app starts recording
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_listen(_: JNIEnv, _: JObject) {
    with(|s| {
        s.ear = ears::Ear::default();
        *s.app.trace.lock().unwrap() = Trace::default();
        beep(BEEP_LISTEN, "listen");
        s.app.needs_redraw = true;
    });
}

/// 20 ms of the microphone (16 kHz mono): true when that is enough
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_audio(env: JNIEnv, _: JObject, frame: JShortArray) -> jboolean {
    let mut pcm = vec![0i16; env.get_array_length(&frame).unwrap_or(0).max(0) as usize];
    if env.get_short_array_region(&frame, 0, &mut pcm).is_err() {
        return 0;
    }
    with(|s| {
        let (level, enough) = s.ear.hear(&pcm);
        s.app.trace.lock().unwrap().step(level);
        s.app.needs_redraw = true;
        enough as jboolean
    })
    .unwrap_or(1)
}

/// The recording is over: written into words on a thread of its own, with the model the app fetched
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_listened(mut env: JNIEnv, _: JObject, model: JString) {
    let model = PathBuf::from(string(&mut env, &model));
    with(|s| {
        let ear = std::mem::take(&mut s.ear);
        s.app.listening = None;
        s.app.transcribing = true;
        s.app.status = "hearing it…".into();
        s.app.needs_redraw = true;
        let tx = s.app.tx.clone();
        std::thread::spawn(move || {
            let r = match ear.take() {
                Some(samples) => ears::transcribe(&model, &samples),
                None => Ok(String::new()),
            };
            let _ = tx.send(Msg::Heard(r));
            wake();
        });
    });
}

/// Something for the status line (the speech model arriving)
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_say(mut env: JNIEnv, _: JObject, text: JString) {
    let text = string(&mut env, &text);
    with(|s| {
        s.app.status = text;
        s.app.needs_redraw = true;
    });
}

/// STT could not (or heard nothing at all)
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_heard(mut env: JNIEnv, _: JObject, ok: jboolean, text: JString) {
    let text = string(&mut env, &text);
    with(|s| {
        s.composing = 0;
        s.app.listening = None;
        s.app.on_msg(Msg::Heard(if ok != 0 { Ok(text) } else { Err(text) }));
        s.app.needs_redraw = true;
    });
}

/// The text of a bus file picked on the phone
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_busFile(mut env: JNIEnv, _: JObject, text: JString) {
    let text = string(&mut env, &text);
    with(|s| {
        s.app.form_fill(&text);
        s.app.needs_redraw = true;
    });
}

/// A file shared into the app via Android ACTION_SEND: open the online-agent picker
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_shareFile(mut env: JNIEnv, _: JObject, path: JString) {
    let path = PathBuf::from(string(&mut env, &path));
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| "file".into());
    with(|s| {
        s.app.open_forward_bar(format!("SEND {name}"), String::new(), Some(path), true);
        s.app.needs_redraw = true;
    });
}

/// A file chosen with ATTACH (copied into the app's cache): it goes with the message being written
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_attached(mut env: JNIEnv, _: JObject, path: JString) {
    let path = PathBuf::from(string(&mut env, &path));
    with(|s| s.app.attach_file(path));
}

/// Plain text shared into the app via Android ACTION_SEND: open the online-agent picker
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_shareText(mut env: JNIEnv, _: JObject, text: JString) {
    let text = string(&mut env, &text);
    with(|s| {
        s.app.open_forward_bar("SEND SHARED TEXT".into(), text, None, true);
        s.app.needs_redraw = true;
    });
}

/// Off the bus: the device's queues deleted (on a thread: it talks to the network)
#[no_mangle]
pub extern "system" fn Java_dev_agentbus_panel_Native_leave(_: JNIEnv, _: JObject) {
    let done = std::thread::spawn(winbus::unregister);
    let _ = done.join();
}
