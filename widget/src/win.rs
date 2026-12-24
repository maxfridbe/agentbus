//! The panel on Windows: one ordinary window (winit), drawn by Cairo and shown through softbuffer. There is no overlay
//! and no service: closing the window quits, Esc / CLOSE minimises it (messages flash it in the taskbar).

use std::num::NonZeroU32;
use std::rc::Rc;
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::Instant;

use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{ElementState, MouseButton, MouseScrollDelta, TouchPhase, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key, NamedKey};
use winit::window::{CursorIcon, Fullscreen, UserAttentionType, Window, WindowId};

use super::*;

static PROXY: OnceLock<EventLoopProxy<()>> = OnceLock::new();
static ATTENTION: AtomicBool = AtomicBool::new(false);

/// Wake the event loop (from a thread)
pub(crate) fn wake() {
    if let Some(p) = PROXY.get() {
        let _ = p.send_event(());
    }
}

/// A message came: the taskbar button flashes
pub(crate) fn attention() {
    ATTENTION.store(true, Ordering::Relaxed);
    wake();
}

/// What the reader threads send to the loop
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

/// A key press, as the shared code reads it (the same two fields Wayland's has)
pub(crate) struct KeyEvent {
    pub keysym: Keysym,
    pub utf8: Option<String>,
}

#[derive(Default)]
pub(crate) struct Plat {
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    /// the pointer, in logical pixels
    at: (f64, f64),
    touched: bool,
}

impl App {
    pub(crate) fn show(&mut self, focus: bool) {
        if let Some(w) = &self.plat.window {
            if focus {
                w.set_minimized(false);
                w.focus_window();
            }
        }
        self.hide_at = None;
        self.after_show();
    }

    pub(crate) fn hide(&mut self) {
        if let Some(w) = &self.plat.window {
            w.set_minimized(true);
        }
        self.focused = false;
        self.hide_at = None;
        self.anim = None;
    }

    pub(crate) fn toggle(&mut self) {
        if self.focused {
            self.hide();
        } else {
            self.show(true);
        }
    }

    pub(crate) fn toggle_full(&mut self) {
        self.full = !self.full;
        if let Some(w) = &self.plat.window {
            w.set_fullscreen(self.full.then(|| Fullscreen::Borderless(None)));
        }
        self.status = if self.full { "full screen: F11 or EXIT FULL to leave".into() } else { "back to its size".into() };
        self.needs_redraw = true;
    }

    pub(crate) fn unmap(&mut self) {
        self.plat.surface = None;
        self.plat.window = None;
    }

    pub(crate) fn resize_overlay(&mut self, _: u32, _: u32) {}

    pub(crate) fn shown(&self) -> bool {
        self.plat.window.is_some()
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

    fn draw(&mut self) {
        let Some(window) = self.plat.window.clone() else { return };
        let size = window.inner_size();
        let (Some(bw), Some(bh)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else { return };
        let f = window.scale_factor();
        self.width = (size.width as f64 / f).round() as u32;
        self.height = (size.height as f64 / f).round() as u32;
        self.scale = f.ceil() as i32;
        self.frame_begin();
        let mut canvas = vec![0u8; size.width as usize * size.height as usize * 4];
        self.paint_frame(&mut canvas, size.width as i32, size.height as i32, f);
        let Some(surface) = &mut self.plat.surface else { return };
        if surface.resize(bw, bh).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else { return };
        // Cairo's premultiplied ARGB over black is softbuffer's 0RGB
        for (to, from) in buffer.iter_mut().zip(canvas.chunks_exact(4)) {
            *to = u32::from_ne_bytes([from[0], from[1], from[2], from[3]]) & 0x00ff_ffff;
        }
        window.pre_present_notify();
        if buffer.present().is_ok() {
            self.needs_redraw = false;
            self.last_draw = Instant::now();
        }
    }
}

fn keysym(key: &Key) -> (Keysym, Option<String>) {
    let named = |k| (k, None);
    match key {
        Key::Named(n) => match n {
            NamedKey::Enter => named(Keysym::Return),
            NamedKey::Escape => named(Keysym::Escape),
            NamedKey::Backspace => named(Keysym::BackSpace),
            NamedKey::Delete => named(Keysym::Delete),
            NamedKey::Tab => named(Keysym::Tab),
            NamedKey::ArrowUp => named(Keysym::Up),
            NamedKey::ArrowDown => named(Keysym::Down),
            NamedKey::ArrowLeft => named(Keysym::Left),
            NamedKey::ArrowRight => named(Keysym::Right),
            NamedKey::Home => named(Keysym::Home),
            NamedKey::End => named(Keysym::End),
            NamedKey::PageUp => named(Keysym::Page_Up),
            NamedKey::PageDown => named(Keysym::Page_Down),
            NamedKey::F11 => named(Keysym::F11),
            NamedKey::Space => (Keysym::space, Some(" ".into())),
            _ => named(Keysym::NoSymbol),
        },
        Key::Character(c) => {
            // an ASCII character's keysym is its code
            let sym = c.chars().next().filter(char::is_ascii).map_or(Keysym::NoSymbol, |ch| Keysym::new(ch as u32));
            (sym, Some(c.to_string()))
        }
        _ => named(Keysym::NoSymbol),
    }
}

struct Shell {
    app: App,
    rx: mpsc::Receiver<Msg>,
}

impl Shell {
    fn pointer(&mut self, kind: Ptr) {
        let at = self.app.plat.at;
        if let Some(near) = self.app.pointer_event(kind, at) {
            if let Some(w) = &self.app.plat.window {
                w.set_cursor(if near { CursorIcon::EwResize } else { CursorIcon::Default });
            }
        }
    }
}

impl ApplicationHandler<()> for Shell {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.app.plat.window.is_some() {
            return;
        }
        let (w, h) = self.app.logical();
        let attrs = Window::default_attributes().with_title("Agent bus").with_inner_size(LogicalSize::new(w, h)).with_min_inner_size(LogicalSize::new(420, 300));
        let made = el.create_window(attrs).ok().map(Rc::new).and_then(|window| {
            let context = softbuffer::Context::new(window.clone()).ok()?;
            let surface = softbuffer::Surface::new(&context, window.clone()).ok()?;
            Some((window, surface))
        });
        let Some((window, surface)) = made else {
            el.exit();
            return;
        };
        if self.app.full {
            window.set_fullscreen(Some(Fullscreen::Borderless(None)));
        }
        self.app.plat.window = Some(window);
        self.app.plat.surface = Some(surface);
        self.app.configured = true;
        self.app.focused = true;
        self.app.after_show();
    }

    fn user_event(&mut self, _: &ActiveEventLoop, _: ()) {}

    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let scale = self.app.plat.window.as_ref().map_or(1.0, |w| w.scale_factor());
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => self.app.draw(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => self.app.needs_redraw = true,
            WindowEvent::Focused(f) => {
                self.app.focused = f;
                self.app.kb_focus = f;
                if !f {
                    self.app.kb_leave();
                }
                self.app.needs_redraw = true;
            }
            WindowEvent::ModifiersChanged(m) => {
                self.app.ctrl = m.state().control_key();
                self.app.shift = m.state().shift_key();
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                let (keysym, utf8) = keysym(&event.logical_key);
                self.app.key(KeyEvent { keysym, utf8 });
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.app.plat.at = (position.x / scale, position.y / scale);
                self.pointer(Ptr::Motion);
            }
            WindowEvent::CursorLeft { .. } => self.pointer(Ptr::Leave),
            WindowEvent::MouseInput { state, button, .. } => {
                let kind = match (button, state) {
                    (MouseButton::Left, ElementState::Pressed) => Ptr::Press,
                    (MouseButton::Left, ElementState::Released) => Ptr::Release,
                    _ => Ptr::Other,
                };
                self.pointer(kind);
            }
            WindowEvent::MouseWheel { delta, .. } => {
                // Wayland's sense: down is positive
                let kind = match delta {
                    MouseScrollDelta::LineDelta(_, y) => Ptr::Axis { value120: (-y * 120.0) as i32, absolute: -y as f64 * 15.0 },
                    MouseScrollDelta::PixelDelta(p) => Ptr::Axis { value120: 0, absolute: -p.y / scale },
                };
                self.pointer(kind);
            }
            WindowEvent::Touch(t) => {
                self.app.plat.touched = true;
                let pos = (t.location.x / scale, t.location.y / scale);
                match t.phase {
                    TouchPhase::Started => self.app.touch_down(t.id as i32, pos),
                    TouchPhase::Moved => self.app.touch_motion(t.id as i32, pos),
                    TouchPhase::Ended => self.app.touch_up(t.id as i32),
                    TouchPhase::Cancelled => self.app.touch_cancel(),
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        while let Ok(m) = self.rx.try_recv() {
            self.app.on_msg(m);
        }
        if ATTENTION.swap(false, Ordering::Relaxed) && !self.app.focused {
            if let Some(w) = &self.app.plat.window {
                w.request_user_attention(Some(UserAttentionType::Informational));
            }
        }
        self.app.tick();
        if self.app.exit {
            el.exit();
            return;
        }
        if self.app.needs_redraw {
            if let Some(w) = &self.app.plat.window {
                w.request_redraw();
            }
        }
        el.set_control_flow(match self.app.wait_time() {
            Some(d) => ControlFlow::WaitUntil(Instant::now() + d),
            None => ControlFlow::Wait,
        });
    }
}

pub(crate) fn plat_main(daemon: bool, snapshot_only: bool) -> anyhow::Result<()> {
    program();
    load_fonts();
    let (tx, rx) = mpsc::channel::<Msg>();
    if snapshot_only {
        let mut app = build_app(Plat::default(), Sender(tx), false, true, false)?;
        return snapshot_main(&mut app);
    }
    let event_loop = EventLoop::<()>::with_user_event().build()?;
    let _ = PROXY.set(event_loop.create_proxy());
    let app = build_app(Plat::default(), Sender(tx), daemon, false, false)?;
    let mut shell = Shell { app, rx };
    event_loop.run_app(&mut shell)?;
    shell.app.at_exit(false);
    winbus::unregister();
    if RELAUNCH.load(Ordering::SeqCst) {
        release_instance();
        let _ = Command::new(program()).spawn();
    }
    Ok(())
}

// ---- updates and restarting ------------------------------------------------------------------------------------------

static RELAUNCH: AtomicBool = AtomicBool::new(false);
static UPDATING: AtomicBool = AtomicBool::new(false);

/// This program's path (taken once, at start: an update renames the file that runs)
fn program() -> PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| std::env::current_exe().unwrap_or_else(|_| "agents-widget.exe".into())).clone()
}

fn folder() -> PathBuf {
    program().parent().map(|d| d.to_path_buf()).unwrap_or_default()
}

/// Asked when the panel starts and every three hours: a newer release shows UPDATE
pub(crate) fn watch_releases(tx: Sender<Msg>) {
    winupdate::tidy(&folder());
    std::thread::spawn(move || loop {
        if matches!(winupdate::check(VERSION), Ok(Some(_))) && tx.send(Msg::Updated).is_err() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_secs(3 * 3600));
    });
}

pub(crate) fn restart(app: &mut App) {
    RELAUNCH.store(true, Ordering::SeqCst);
    app.exit = true;
}

/// UPDATE (a newer release is out: fetch it and start into it); RESTART PANEL otherwise
pub(crate) fn update(app: &mut App) {
    if !app.update_ready {
        return restart(app);
    }
    if UPDATING.swap(true, Ordering::SeqCst) {
        return;
    }
    app.status = "downloading the new version...".into();
    app.needs_redraw = true;
    let tx = app.tx.clone();
    std::thread::spawn(move || {
        let done = winupdate::check(VERSION).and_then(|r| r.ok_or_else(|| "no newer version".to_string())).and_then(|r| winupdate::apply(&r, &folder()));
        UPDATING.store(false, Ordering::SeqCst);
        let _ = tx.send(match done {
            Ok(()) => Msg::Restart,
            Err(e) => Msg::Failed(format!("the update failed: {e}")),
        });
    });
}

/// agents-widget.exe --update [--from VERSION]: the same without the window
pub(crate) fn update_now() -> anyhow::Result<()> {
    let from = std::env::args().position(|a| a == "--from").and_then(|j| std::env::args().nth(j + 1)).unwrap_or_else(|| VERSION.into());
    match winupdate::check(&from).map_err(anyhow::Error::msg)? {
        Some(r) => {
            winupdate::apply(&r, &folder()).map_err(anyhow::Error::msg)?;
            println!("updated to {}", r.version);
        }
        None => println!("nothing newer than {from}"),
    }
    Ok(())
}

// ---- the system: one instance, fonts, sounds, the clipboard ----------------------------------------------------------

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

static MUTEX: std::sync::atomic::AtomicPtr<std::ffi::c_void> = std::sync::atomic::AtomicPtr::new(std::ptr::null_mut());

/// Let the next panel in (before starting it)
fn release_instance() {
    let m = MUTEX.swap(std::ptr::null_mut(), Ordering::SeqCst);
    if !m.is_null() {
        // SAFETY: the handle claim_instance made, closed once
        unsafe { windows_sys::Win32::Foundation::CloseHandle(m) };
    }
}

/// One panel a session: false when one runs already (it is brought to the front)
pub(crate) fn claim_instance() -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    // SAFETY: NUL-terminated names; the mutex is held (never closed) until the process ends
    unsafe {
        let name = wide("Local\\agents-widget");
        let mutex = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        MUTEX.store(mutex, Ordering::SeqCst);
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            let title = wide("Agent bus");
            let w = FindWindowW(std::ptr::null(), title.as_ptr());
            if !w.is_null() {
                ShowWindow(w, SW_RESTORE);
                SetForegroundWindow(w);
            }
            return false;
        }
    }
    true
}

/// The fonts beside the program (fonts\*.ttf: the LCARS face), for this process only
fn load_fonts() {
    use windows_sys::Win32::Graphics::Gdi::{AddFontResourceExW, FR_PRIVATE};
    let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("fonts"))) else { return };
    for f in fs::read_dir(dir).into_iter().flatten().flatten() {
        if f.path().extension().is_some_and(|e| e.eq_ignore_ascii_case("ttf")) {
            // SAFETY: a NUL-terminated path
            unsafe { AddFontResourceExW(wide(f.path()).as_ptr(), FR_PRIVATE, std::ptr::null()) };
        }
    }
}

/// The LCARS face as a GDI font (GDI sees the font load_fonts added for this process; DirectWrite, which Cairo's toy
/// fonts use here, does not). None for any other face.
pub(crate) fn own_face(face: &str, weight: FontWeight) -> Option<cairo::FontFace> {
    use windows_sys::Win32::Graphics::Gdi::{DEFAULT_CHARSET, LOGFONTW};
    extern "C" {
        fn cairo_win32_font_face_create_for_logfontw(logfont: *const LOGFONTW) -> *mut cairo::ffi::cairo_font_face_t;
    }
    thread_local! {
        static MADE: std::cell::RefCell<[Option<cairo::FontFace>; 2]> = Default::default();
    }
    if face != LCARS_FONT {
        return None;
    }
    let bold = weight == FontWeight::Bold;
    MADE.with(|m| {
        m.borrow_mut()[bold as usize]
            .get_or_insert_with(|| {
                // SAFETY: a zeroed LOGFONTW with a NUL-terminated name; the face returned is ours to release
                unsafe {
                    let mut lf: LOGFONTW = std::mem::zeroed();
                    lf.lfWeight = if bold { 700 } else { 400 };
                    lf.lfCharSet = DEFAULT_CHARSET;
                    for (to, from) in lf.lfFaceName.iter_mut().zip(LCARS_FONT.encode_utf16()) {
                        *to = from;
                    }
                    cairo::FontFace::from_raw_full(cairo_win32_font_face_create_for_logfontw(&lf))
                }
            })
            .clone()
            .into()
    })
}

/// A 16-bit WAV at a volume, played and waited for
/// Sound in the viewer (media.rs): played from memory, not waited for; kept while it plays
static MEDIA: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn media_play(wav: Vec<u8>) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
    media_stop();
    let mut m = MEDIA.lock().unwrap_or_else(|e| e.into_inner());
    *m = wav;
    // SAFETY: the buffer stays in MEDIA until the next play or a stop (which first silences it)
    unsafe { PlaySoundW(m.as_ptr() as *const u16, std::ptr::null_mut(), SND_MEMORY | SND_ASYNC | SND_NODEFAULT) };
}

pub(crate) fn media_stop() {
    use windows_sys::Win32::Media::Audio::PlaySoundW;
    // SAFETY: a null sound stops what plays
    unsafe { PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0) };
    MEDIA.lock().unwrap_or_else(|e| e.into_inner()).clear();
}

pub(crate) fn play_file(path: &std::path::Path, volume: f64) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    let Ok(mut wav) = fs::read(path) else { return };
    if volume < 0.999 {
        scale_wav(&mut wav, volume);
    }
    // SAFETY: SND_SYNC: the buffer is read only while this call runs
    unsafe { PlaySoundW(wav.as_ptr() as *const u16, std::ptr::null_mut(), SND_MEMORY | SND_SYNC | SND_NODEFAULT) };
}

/// The samples of a 16-bit PCM WAV's data chunk, made quieter
fn scale_wav(wav: &mut [u8], volume: f64) {
    if wav.len() < 44 || u16::from_le_bytes([wav[34], wav[35]]) != 16 {
        return;
    }
    let mut at = 12;
    while at + 8 <= wav.len() {
        let len = u32::from_le_bytes([wav[at + 4], wav[at + 5], wav[at + 6], wav[at + 7]]) as usize;
        if &wav[at..at + 4] == b"data" {
            let end = (at + 8 + len).min(wav.len());
            for s in wav[at + 8..end].chunks_exact_mut(2) {
                let v = (i16::from_le_bytes([s[0], s[1]]) as f64 * volume) as i16;
                s.copy_from_slice(&v.to_le_bytes());
            }
            return;
        }
        at += 8 + len + (len & 1);
    }
}

pub(crate) fn copy_text(text: &str) -> bool {
    arboard::Clipboard::new().and_then(|mut c| c.set_text(text)).is_ok()
}

pub(crate) enum Pasted {
    Picture(PathBuf),
    Text(String),
}

/// The clipboard: a picture saved to `png`, else its text
pub(crate) fn paste(png: &std::path::Path) -> Option<Pasted> {
    let mut c = arboard::Clipboard::new().ok()?;
    if let Ok(img) = c.get_image() {
        let buf = image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.bytes.into_owned())?;
        buf.save(png).ok()?;
        return Some(Pasted::Picture(png.to_path_buf()));
    }
    c.get_text().ok().filter(|t| !t.is_empty()).map(Pasted::Text)
}
