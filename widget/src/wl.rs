//! The panel on Wayland: a wlr layer-shell overlay, or an xdg window where there is none (GNOME) or when pinned;
//! smithay-client-toolkit, Cairo onto a shm buffer.

use super::*;
use calloop::channel::{channel, Event as ChanEvent};
pub(crate) use calloop::channel::Sender;
use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_compositor, delegate_keyboard, delegate_layer, delegate_xdg_shell, delegate_xdg_window, delegate_output, delegate_registry, delegate_seat, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    delegate_pointer, delegate_touch,
    seat::{
        touch::TouchHandler,
        keyboard::{KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{CursorIcon, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        xdg::{
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgShell,
        },
        WaylandSurface,
    },
    shm::{slot::SlotPool, Shm, ShmHandler},
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1, wp_fractional_scale_v1},
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};
use wayland_client::{
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
    Connection, QueueHandle,
};
pub(crate) use smithay_client_toolkit::seat::keyboard::KeyEvent;

/// The Wayland objects the panel holds
pub(crate) struct Plat {
    pub registry_state: RegistryState,
    pub seat_state: SeatState,
    pub output_state: OutputState,
    pub shm: Shm,
    pub compositor: CompositorState,
    /// none on GNOME: the panel is a window there
    pub layer_shell: Option<LayerShell>,
    pub xdg: XdgShell,
    pub qh: QueueHandle<App>,
    /// the panel pinned as an ordinary window (the window manager places and sizes it), instead of the overlay
    pub window: Option<Window>,
    /// the overlay
    pub layer: Option<LayerSurface>,
    pub pointer: Option<ThemedPointer>,
    pub touch: Option<wl_touch::WlTouch>,
    pub keyboard: Option<wl_keyboard::WlKeyboard>,
    pub pool: SlotPool,
    pub conn: Connection,
    pub frac_mgr: Option<WpFractionalScaleManagerV1>,
    pub viewporter: Option<WpViewporter>,
    pub frac_obj: Option<wp_fractional_scale_v1::WpFractionalScaleV1>,
    pub viewport: Option<WpViewport>,
    pub loop_handle: calloop::LoopHandle<'static, App>,
}

/// The write end of the pipe that wakes the event loop when a signal comes (written from the handler: async-signal-safe)
pub(crate) static WAKE_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

pub(crate) fn wake() {
    let fd = WAKE_FD.load(Ordering::SeqCst);
    if fd >= 0 {
        unsafe { libc::write(fd, b"w".as_ptr() as *const libc::c_void, 1) };
    }
}

pub(crate) extern "C" fn on_term(_: libc::c_int) {
    TERM.store(true, Ordering::SeqCst);
    wake();
}
pub(crate) extern "C" fn on_toggle(_: libc::c_int) {
    TOGGLE.store(true, Ordering::SeqCst);
    wake();
}


impl App {
    /// Show the panel: with the keyboard (the key opened it) or without (a reply popped it up, so typing elsewhere
    /// is not taken).
    pub(crate) fn show(&mut self, focus: bool) {
        if matches!(self.anim, Some((false, _))) {
            self.anim = Some((true, std::time::Instant::now())); // reopened while closing
        }
        if self.pinned || self.plat.layer_shell.is_none() {
            if self.plat.window.is_none() {
                let surface = self.plat.compositor.create_surface(&self.plat.qh);
                let window = self.plat.xdg.create_window(surface, WindowDecorations::RequestServer, &self.plat.qh);
                window.set_title("Agent bus");
                window.set_app_id("agents-widget");
                window.set_min_size(Some((420, 300)));
                if self.full {
                    window.set_fullscreen(None);
                }
                self.attach_scaling(&window.wl_surface().clone());
                if self.scale > 1 && self.plat.viewport.is_none() {
                    window.wl_surface().set_buffer_scale(self.scale);
                }
                window.commit();
                self.plat.window = Some(window);
                self.configured = false;
                self.anim = Some((true, std::time::Instant::now()));
            }
            self.focused = true;
            self.hide_at = None;
            self.after_show();
            return;
        }
        match &self.plat.layer {
            None => {
                self.anim = Some((true, std::time::Instant::now()));
                let surface = self.plat.compositor.create_surface(&self.plat.qh);
                let Some(shell) = &self.plat.layer_shell else { return };
                let layer = shell.create_layer_surface(&self.plat.qh, surface, Layer::Overlay, Some("agents-widget".to_string()), None);
                if self.full {
                    layer.set_size(0, 0);
                    layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
                } else {
                    layer.set_size(self.logical().0, self.logical().1);
                    layer.set_anchor(Anchor::empty());
                }
                layer.set_keyboard_interactivity(if focus { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
                self.attach_scaling(&layer.wl_surface().clone());
                if self.scale > 1 && self.plat.viewport.is_none() {
                    layer.wl_surface().set_buffer_scale(self.scale);
                }
                layer.commit();
                self.plat.layer = Some(layer);
                self.configured = false;
            }
            Some(layer) if focus && !self.focused => {
                layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
                layer.commit();
            }
            Some(_) => {}
        }
        if focus {
            self.focused = true;
            self.hide_at = None;
        }
        self.after_show();
    }
    /// Fill the screen, or back to the panel's size: a window asks the compositor for fullscreen; an overlay anchors
    /// to every edge (size 0: the output's) and back to its own size, unanchored
    pub(crate) fn toggle_full(&mut self) {
        self.full = !self.full;
        if let Some(w) = &self.plat.window {
            if self.full {
                w.set_fullscreen(None);
            } else {
                w.unset_fullscreen();
            }
            w.commit();
        } else if let Some(l) = &self.plat.layer {
            if self.full {
                l.set_size(0, 0);
                l.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
            } else {
                l.set_anchor(Anchor::empty());
                l.set_size(self.logical().0, self.logical().1);
            }
            l.commit();
        }
        self.status = if self.full { "full screen: F11 or EXIT FULL to leave".into() } else { "back to its size".into() };
        self.needs_redraw = true;
    }
    /// Hide the panel (the service) or close the widget (run on its own).
    pub(crate) fn hide(&mut self) {
        if !self.daemon {
            self.exit = true;
            return;
        }
        // the overlay closes in reverse of its opening (the content dims, the hull draws in), then goes
        if matches!(self.anim, Some((false, _))) {
            return; // closing already
        }
        if self.plat.layer.is_some() && self.theme == Theme::Lcars {
            self.hide_at = None;
            self.anim = Some((false, std::time::Instant::now()));
            self.focused = false;
            if let Some(l) = &self.plat.layer {
                l.set_keyboard_interactivity(KeyboardInteractivity::None);
                l.commit();
            }
            self.needs_redraw = true;
            return;
        }
        self.gone();
    }
    /// The key: open the panel with the keyboard, or close it when it is open with the keyboard.
    pub(crate) fn toggle(&mut self) {
        if self.plat.window.is_some() || (self.plat.layer.is_some() && self.focused && !matches!(self.anim, Some((false, _)))) {
            self.hide();
        } else {
            self.show(true);
        }
    }
    /// Fractional scaling for a new surface: the compositor says its scale; a viewport maps the buffer onto it.
    pub(crate) fn attach_scaling(&mut self, surface: &wl_surface::WlSurface) {
        if let (Some(m), Some(vp)) = (&self.plat.frac_mgr, &self.plat.viewporter) {
            self.plat.frac_obj = Some(m.get_fractional_scale(surface, &self.plat.qh, ()));
            self.plat.viewport = Some(vp.get_viewport(surface, &self.plat.qh, ()));
        }
    }
    /// The panel's surface, whichever it is now.
    pub(crate) fn surface(&self) -> Option<wl_surface::WlSurface> {
        self.plat.window.as_ref().map(|w| w.wl_surface().clone()).or_else(|| self.plat.layer.as_ref().map(|l| l.wl_surface().clone()))
    }
    /// The panel's surfaces dropped
    pub(crate) fn unmap(&mut self) {
        if let Some(v) = self.plat.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.plat.frac_obj.take() {
            f.destroy();
        }
        self.plat.window = None;
        self.plat.layer = None;
    }
    /// The overlay at the panel's size (a window keeps the size the window manager gave it)
    pub(crate) fn resize_overlay(&mut self, w: u32, h: u32) {
        if let Some(layer) = &self.plat.layer {
            layer.set_size(w, h);
            layer.commit();
        }
    }
    pub(crate) fn draw(&mut self) {
        if !self.configured {
            return;
        }
        self.frame_begin();
        let k = self.scale.max(1);
        let (w, h) = (self.width as i32, self.height as i32);
        // at the compositor's own (fractional) scale when it says one, through the viewport; else whole-number scale
        let frac = if self.plat.viewport.is_some() && self.frac > 0.0 { Some(self.frac) } else { None };
        let f = frac.unwrap_or(k as f64);
        let (bw, bh) = ((w as f64 * f).round() as i32, (h as f64 * f).round() as i32);
        let Ok((buffer, canvas)) = self.plat.pool.create_buffer(bw, bh, bw * 4, wl_shm::Format::Argb8888) else { return };
        // SAFETY: the canvas outlives the cairo surface, which is flushed and dropped before the buffer is attached
        let canvas: &'static mut [u8] = unsafe { std::mem::transmute(canvas) };
        // SAFETY: the canvas is the pool's memory, painted and let go before the buffer is attached below
        let canvas: &'static mut [u8] = unsafe { std::mem::transmute(canvas) };
        self.paint_frame(canvas, bw, bh, f);
        let Some(s) = self.surface() else { return };
        if frac.is_some() {
            s.set_buffer_scale(1);
            if let Some(vp) = &self.plat.viewport {
                vp.set_destination(w, h);
            }
        } else {
            s.set_buffer_scale(k);
        }
        // attach_to marks the buffer busy until the compositor releases it, so its memory is not drawn over meanwhile
        // (a plain attach let the next frame reuse the memory on screen: the panel flickered while typing)
        if buffer.attach_to(&s).is_err() {
            return;
        }
        s.damage_buffer(0, 0, bw, bh);
        s.commit();
        self.needs_redraw = false;
        self.last_draw = std::time::Instant::now();
    }
    /// The panel is on screen
    pub(crate) fn shown(&self) -> bool {
        self.surface().is_some()
    }

    /// The compositor has overlays (wlr layer shell; GNOME has none: the panel is a window there)
    pub(crate) fn has_overlay(&self) -> bool {
        self.plat.layer_shell.is_some()
    }

    /// The panel is a window now (pinned), not the overlay
    pub(crate) fn is_window(&self) -> bool {
        self.plat.window.is_some()
    }

    /// A touch screen: the panel has its own keys
    pub(crate) fn has_touch(&self) -> bool {
        self.plat.touch.is_some()
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &wl_surface::WlSurface, factor: i32) {
        if factor > 0 && factor != self.scale {
            self.scale = factor;
            if self.plat.viewport.is_none() {
                surface.set_buffer_scale(factor);
            }
            self.needs_redraw = true;
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.plat.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.plat.shm
    }
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.hide();
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface, c: LayerSurfaceConfigure, _: u32) {
        let (dw, dh) = self.logical();
        self.width = if c.new_size.0 > 0 { c.new_size.0 } else { dw };
        self.height = if c.new_size.1 > 0 { c.new_size.1 } else { dh };
        self.configured = true;
        self.needs_redraw = true;
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.plat.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard && self.plat.keyboard.is_none() {
            // with key repeat (held Backspace keeps deleting), timed on the event loop
            self.plat.keyboard = self
                .plat.seat_state
                .get_keyboard_with_repeat(qh, &seat, None, self.plat.loop_handle.clone(), Box::new(|app: &mut App, _, ev| app.key(ev)))
                .ok();
        }
        if cap == Capability::Touch && self.plat.touch.is_none() {
            self.plat.touch = self.plat.seat_state.get_touch(qh, &seat).ok();
        }
        if cap == Capability::Pointer && self.plat.pointer.is_none() {
            // a themed pointer: the cursor can show the resize arrows over the drag handle
            let surface = self.plat.compositor.create_surface(qh);
            self.plat.pointer = self.plat.seat_state.get_pointer_with_theme(qh, &seat, self.plat.shm.wl_shm(), surface, ThemeSpec::default()).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Keyboard {
            self.plat.keyboard = None;
        }
        if cap == Capability::Pointer {
            self.plat.pointer = None;
        }
        if cap == Capability::Touch {
            self.plat.touch = None;
            self.finger = None;
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {
        self.kb_focus = true;
        self.needs_redraw = true;
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {
        self.kb_leave();
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, ev: KeyEvent) {
        self.key(ev);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, ev: KeyEvent) {
        self.key(ev);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, m: Modifiers, _: RawModifiers, _: u32) {
        self.ctrl = m.ctrl;
        self.shift = m.shift;
    }
}

delegate_compositor!(App);
delegate_output!(App);
delegate_shm!(App);
delegate_seat!(App);
delegate_keyboard!(App);

impl wayland_client::Dispatch<WpFractionalScaleManagerV1, ()> for App {
    fn event(_: &mut Self, _: &WpFractionalScaleManagerV1, _: <WpFractionalScaleManagerV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl wayland_client::Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for App {
    fn event(app: &mut Self, _: &wp_fractional_scale_v1::WpFractionalScaleV1, ev: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            let f = scale as f64 / 120.0;
            if (f - app.frac).abs() > 1e-6 {
                app.frac = f;
                app.needs_redraw = true;
            }
        }
    }
}

impl wayland_client::Dispatch<WpViewporter, ()> for App {
    fn event(_: &mut Self, _: &WpViewporter, _: <WpViewporter as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl wayland_client::Dispatch<WpViewport, ()> for App {
    fn event(_: &mut Self, _: &WpViewport, _: <WpViewport as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_xdg_shell!(App);
delegate_xdg_window!(App);

impl WindowHandler for App {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.gone();
        if !self.daemon {
            self.exit = true;
        }
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        let (dw, dh) = self.logical();
        self.width = c.new_size.0.map(|v| v.get()).unwrap_or(dw);
        self.height = c.new_size.1.map(|v| v.get()).unwrap_or(dh);
        self.configured = true;
        self.needs_redraw = true;
    }
}
delegate_pointer!(App);
delegate_touch!(App);


impl TouchHandler for App {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: wl_surface::WlSurface, id: i32, pos: (f64, f64)) {
        self.touch_down(id, pos);
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        self.touch_up(id);
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, pos: (f64, f64)) {
        self.touch_motion(id, pos);
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        self.touch_cancel();
    }
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            let kind = match &e.kind {
                PointerEventKind::Press { button: 0x110, .. } => Ptr::Press,
                PointerEventKind::Release { button: 0x110, .. } => Ptr::Release,
                PointerEventKind::Press { .. } | PointerEventKind::Release { .. } => Ptr::Other,
                PointerEventKind::Motion { .. } => Ptr::Motion,
                PointerEventKind::Enter { .. } => Ptr::Enter,
                PointerEventKind::Leave { .. } => Ptr::Leave,
                PointerEventKind::Axis { vertical, .. } => Ptr::Axis { value120: vertical.value120, absolute: vertical.absolute },
            };
            if let Some(near) = self.pointer_event(kind, e.position) {
                if let Some(p) = &self.plat.pointer {
                    let _ = p.set_cursor(&self.plat.conn, if near { CursorIcon::EwResize } else { CursorIcon::Default });
                }
            }
        }
    }
}
delegate_layer!(App);
delegate_registry!(App);

impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.plat.registry_state
    }
    registry_handlers![SeatState, OutputState];
}


pub(crate) fn plat_main(daemon: bool, snapshot_only: bool) -> anyhow::Result<()> {
    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init::<App>(&conn)?;
    let qh = event_queue.handle();
    let compositor = CompositorState::bind(&globals, &qh)?;
    // GNOME has no layer shell: the panel is a window there (PIN is moot)
    let layer_shell = LayerShell::bind(&globals, &qh).ok();
    let xdg = XdgShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let pool = SlotPool::new((W * H * 4 * 2 * 4 * 4) as usize, &shm)?;

    let mut event_loop: EventLoop<App> = EventLoop::try_new()?;
    let (tx, rx) = channel::<Msg>();
    event_loop
        .handle()
        .insert_source(rx, |ev, _, app: &mut App| {
            if let ChanEvent::Msg(m) = ev {
                app.on_msg(m);
            }
        })
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let has_overlay = layer_shell.is_some();
    let plat = Plat {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        compositor,
        layer_shell,
        xdg,
        window: None,
        qh: qh.clone(),
        layer: None,
        pointer: None,
        touch: None,
        conn: conn.clone(),
        frac_mgr: globals.bind::<WpFractionalScaleManagerV1, _, _>(&qh, 1..=1, ()).ok(),
        viewporter: globals.bind::<WpViewporter, _, _>(&qh, 1..=1, ()).ok(),
        frac_obj: None,
        viewport: None,
        loop_handle: event_loop.handle(),
        pool,
        keyboard: None,
    };
    let mut app = build_app(plat, tx, daemon, snapshot_only, has_overlay)?;
    if snapshot_only {
        return snapshot_main(&mut app);
    }
    app.start(daemon);
    WaylandSource::new(conn, event_queue).insert(event_loop.handle()).map_err(|e| anyhow::anyhow!("{e}"))?;
    // signals wake the loop through a pipe, so it can sleep with no timer while nothing happens
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } == 0 {
        WAKE_FD.store(fds[1], Ordering::SeqCst);
        use std::os::fd::FromRawFd;
        let rd = unsafe { std::fs::File::from_raw_fd(fds[0]) };
        event_loop
            .handle()
            .insert_source(calloop::generic::Generic::new(rd, calloop::Interest::READ, calloop::Mode::Level), |_, f, _| {
                let mut buf = [0u8; 64];
                use std::io::Read;
                // SAFETY: the file is only read here
                let _ = unsafe { f.get_mut() }.read(&mut buf);
                Ok(calloop::PostAction::Continue)
            })
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    while !app.exit && !TERM.load(Ordering::SeqCst) {
        event_loop.dispatch(app.wait_time(), &mut app)?;
        app.tick();
        if app.needs_redraw {
            app.draw();
        }
    }
    app.at_exit(daemon);
    Ok(())
}
