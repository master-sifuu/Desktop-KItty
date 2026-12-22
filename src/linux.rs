//! Shizuka - Linux platform layer: an X11 window, tray icon, settings, main loop.
//! Behaviour lives in `app.rs`.
//!
//! The cat lives in an override-redirect ARGB window: the window manager does not decorate,
//! place or focus it, and it gets no taskbar entry. The XShape *input* region follows the
//! opaque pixels, so everything transparent is click-through. Without a compositor there is no
//! transparency, so the window's *bounding* shape is cut to the cat as well.
//!
//! This is an X11 client. On a Wayland desktop it runs through XWayland: Wayland does not let
//! applications place their own windows or read the pointer position, both of which a cat that
//! walks around and chases the cursor depends on. See the README for what that limits.

mod config;
mod geometry;
mod menu;
mod tray;

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use crate::app::{App, Command, Flow, Pacing, Platform};
use crate::brain::{Cursor, Env};
use config::Config;
use geometry::Rect;
use menu::Popup;
use tray::TrayService;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        RESOURCE_MANAGER,
        UTF8_STRING,
        _NET_ACTIVE_WINDOW,
        _NET_CLIENT_LIST,
        _NET_CURRENT_DESKTOP,
        _NET_WM_NAME,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_STRUT_PARTIAL,
        _NET_WM_WINDOW_TYPE,
        _NET_WM_WINDOW_TYPE_UTILITY,
        _NET_WORKAREA,
    }
}

/// Monitors and work-area hints, cached because `env_at` runs every frame while dragging.
struct Desktop {
    read_at: Instant,
    screen: (i32, i32),
    monitors: Vec<Rect>,
    workarea: Option<Rect>,
    struts: Vec<[u32; 12]>,
}

struct X11 {
    conn: RustConnection,
    screen: Screen,
    atoms: Atoms,
    window: Window,
    gc: Gcontext,
    /// owner of this selection = a compositing manager is running
    compositor_selection: Atom,
    composited: bool,
    w: u16,
    h: u16,
    buf: Vec<u32>,
    shape: Vec<Rectangle>,
    desktop: Option<Desktop>,
    config: Config,
    tray: Option<TrayService>,
}

fn other(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

impl X11 {
    fn connect() -> Result<X11, String> {
        let (conn, screen_num) = x11rb::connect(None)
            .map_err(|e| format!("cannot open the X display ({e}). On Wayland, XWayland must be available."))?;
        let screen = conn.setup().roots[screen_num].clone();
        let shape_missing = conn.extension_information(shape::X11_EXTENSION_NAME).map_err(other)?.is_none();
        if shape_missing {
            return Err("the X server has no SHAPE extension, needed for click-through".into());
        }
        let atoms = Atoms::new(&conn).map_err(other)?.reply().map_err(other)?;
        let selection = format!("_NET_WM_CM_S{screen_num}");
        let compositor_selection =
            conn.intern_atom(false, selection.as_bytes()).map_err(other)?.reply().map_err(other)?.atom;
        let (window, gc) = create_window(&conn, &screen, &atoms)?;

        // hear about panels, work areas, DPI and monitor changes
        let root_events = ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        conn.change_window_attributes(screen.root, &root_events).map_err(other)?;
        if conn.extension_information(randr::X11_EXTENSION_NAME).map_err(other)?.is_some() {
            conn.randr_select_input(screen.root, randr::NotifyMask::SCREEN_CHANGE).map_err(other)?;
        }

        Ok(X11 {
            conn,
            screen,
            atoms,
            window,
            gc,
            compositor_selection,
            composited: false,
            w: 1,
            h: 1,
            buf: Vec::new(),
            shape: Vec::new(),
            desktop: None,
            config: Config::from_env(),
            tray: None,
        })
    }

    fn cardinals(&self, window: Window, property: Atom) -> Option<Vec<u32>> {
        // an error here usually means the window has just gone away
        let reply = self.conn.get_property(false, window, property, AtomEnum::ANY, 0, 4096).ok()?.reply().ok()?;
        let values: Vec<u32> = reply.value32()?.collect();
        (!values.is_empty()).then_some(values)
    }

    fn compositor_running(&self) -> bool {
        self.conn
            .get_selection_owner(self.compositor_selection)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.owner != x11rb::NONE)
    }

    fn read_desktop(&self) -> Desktop {
        let root = self.screen.root;
        let size = self
            .conn
            .get_geometry(root)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|g| (g.width as i32, g.height as i32))
            .unwrap_or((self.screen.width_in_pixels as i32, self.screen.height_in_pixels as i32));
        let mut monitors: Vec<Rect> = self
            .conn
            .randr_get_monitors(root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                r.monitors
                    .iter()
                    .map(|m| Rect {
                        left: m.x as i32,
                        top: m.y as i32,
                        right: m.x as i32 + m.width as i32,
                        bottom: m.y as i32 + m.height as i32,
                    })
                    .collect()
            })
            .unwrap_or_default();
        if monitors.is_empty() {
            monitors.push(Rect { left: 0, top: 0, right: size.0, bottom: size.1 });
        }
        let current = self.cardinals(root, self.atoms._NET_CURRENT_DESKTOP).map_or(0, |v| v[0] as usize);
        let workarea = self.cardinals(root, self.atoms._NET_WORKAREA).and_then(|v| {
            let a = v.get(current * 4..current * 4 + 4).or_else(|| v.get(0..4))?;
            let (x, y, w, h) = (a[0] as i32, a[1] as i32, a[2] as i32, a[3] as i32);
            Some(Rect { left: x, top: y, right: x + w, bottom: y + h })
        });
        let struts = self
            .cardinals(root, self.atoms._NET_CLIENT_LIST)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|w| self.cardinals(w, self.atoms._NET_WM_STRUT_PARTIAL)?.try_into().ok())
            .collect();
        Desktop { read_at: Instant::now(), screen: size, monitors, workarea, struts }
    }

    /// Make the input region (and without a compositor the visible region) match the pixels.
    fn update_shape(&mut self) -> Result<(), ReplyOrIdError> {
        let min_alpha = if self.composited { 1 } else { 128 };
        let rects = geometry::opaque_rects(&self.buf, self.w as usize, min_alpha);
        let key = |r: &Rectangle| (r.x, r.y, r.width, r.height);
        if rects.iter().map(key).eq(self.shape.iter().map(key)) {
            return Ok(());
        }
        let set =
            |kind| self.conn.shape_rectangles(shape::SO::SET, kind, ClipOrdering::UNSORTED, self.window, 0, 0, &rects);
        set(shape::SK::INPUT)?;
        if self.composited {
            self.conn.shape_mask(shape::SO::SET, shape::SK::BOUNDING, self.window, 0, 0, x11rb::NONE)?;
        } else {
            set(shape::SK::BOUNDING)?;
        }
        self.shape = rects;
        Ok(())
    }

    /// Copy the surface to the window, in slices small enough for one request each.
    fn upload(&self) -> Result<(), ReplyOrIdError> {
        let w = self.w as usize;
        if self.buf.len() != w * self.h as usize {
            return Ok(());
        }
        let msb = self.conn.setup().image_byte_order == ImageOrder::MSB_FIRST;
        let rows = ((self.conn.maximum_request_bytes() - 64) / (w * 4)).max(1);
        for (i, slice) in self.buf.chunks(rows * w).enumerate() {
            let bytes: Vec<u8> =
                slice.iter().flat_map(|p| if msb { p.to_be_bytes() } else { p.to_le_bytes() }).collect();
            self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                self.w,
                (slice.len() / w) as u16,
                0,
                (i * rows) as i16,
                0,
                32,
                &bytes,
            )?;
        }
        Ok(())
    }

    /// Requests only fail to be sent when the connection is broken, which the main loop detects
    /// and reports; here it is enough to say what was being done.
    fn check<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) {
        if let Err(e) = result {
            eprintln!("shizuka: {what} failed: {e}");
        }
    }
}

fn create_window(conn: &RustConnection, screen: &Screen, atoms: &Atoms) -> Result<(Window, Gcontext), String> {
    // a 32-bit TrueColor visual gives per-pixel alpha
    let visual = screen
        .allowed_depths
        .iter()
        .filter(|d| d.depth == 32)
        .flat_map(|d| &d.visuals)
        .find(|v| v.class == VisualClass::TRUE_COLOR && v.red_mask == 0xFF0000 && v.blue_mask == 0xFF)
        .ok_or("the X server has no 32-bit visual, needed for transparency")?
        .visual_id;
    create_argb_window(conn, screen, atoms, visual).map_err(other)
}

fn create_argb_window(
    conn: &RustConnection,
    screen: &Screen,
    atoms: &Atoms,
    visual: Visualid,
) -> Result<(Window, Gcontext), ReplyOrIdError> {
    let colormap = conn.generate_id()?;
    conn.create_colormap(ColormapAlloc::NONE, colormap, screen.root, visual)?;
    let cursor_font = conn.generate_id()?;
    conn.open_font(cursor_font, b"cursor")?;
    let hand = conn.generate_id()?;
    const XC_HAND2: u16 = 60;
    conn.create_glyph_cursor(hand, cursor_font, cursor_font, XC_HAND2, XC_HAND2 + 1, 0, 0, 0, 0xFFFF, 0xFFFF, 0xFFFF)?;

    let window = conn.generate_id()?;
    let aux = CreateWindowAux::new()
        .background_pixmap(x11rb::NONE)
        .border_pixel(0)
        .colormap(colormap)
        .override_redirect(1)
        .cursor(hand)
        .event_mask(EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE);
    conn.create_window(32, window, screen.root, 0, 0, 1, 1, 0, WindowClass::INPUT_OUTPUT, visual, &aux)?.check()?;
    conn.change_property8(PropMode::REPLACE, window, AtomEnum::WM_CLASS, AtomEnum::STRING, b"shizuka\0Shizuka\0")?;
    conn.change_property8(PropMode::REPLACE, window, atoms._NET_WM_NAME, atoms.UTF8_STRING, b"Shizuka")?;
    conn.change_property32(
        PropMode::REPLACE,
        window,
        atoms._NET_WM_WINDOW_TYPE,
        AtomEnum::ATOM,
        &[atoms._NET_WM_WINDOW_TYPE_UTILITY],
    )?;
    let gc = conn.generate_id()?;
    conn.create_gc(gc, window, &CreateGCAux::new())?;
    Ok((window, gc))
}

// ====================================================================== platform services
impl Platform for X11 {
    fn load_setting(&self, name: &str) -> Option<u32> {
        self.config.load(name)
    }

    fn save_setting(&mut self, name: &str, value: u32) -> Result<(), String> {
        self.config.save(name, value)
    }

    fn autostart_enabled(&self) -> bool {
        self.config.autostart_enabled()
    }

    fn set_autostart(&mut self, on: bool) -> Result<(), String> {
        self.config.set_autostart(on)
    }

    fn autostart_label(&self) -> &'static str {
        "Start at login"
    }

    fn env_at(&mut self, x: i32, y: i32) -> Env {
        let stale = self.desktop.as_ref().is_none_or(|d| d.read_at.elapsed() >= Duration::from_millis(900));
        if stale {
            self.desktop = Some(self.read_desktop());
        }
        let d = self.desktop.as_ref().expect("just read");
        let monitor = geometry::nearest(&d.monitors, x, y).expect("at least one monitor");
        let r = geometry::work_area(monitor, d.workarea, &d.struts, d.screen.0, d.screen.1);
        Env { left: r.left as f32, right: r.right as f32, ground: r.bottom as f32, top: r.top as f32 }
    }

    /// X11 has one DPI for the whole screen, so the position does not matter.
    fn scale_at(&mut self, _: i32, _: i32) -> Option<f32> {
        let reply = self
            .conn
            .get_property(false, self.screen.root, self.atoms.RESOURCE_MANAGER, AtomEnum::STRING, 0, 1 << 16)
            .ok()?
            .reply()
            .ok()?;
        Some(geometry::scale_from_resources(&String::from_utf8_lossy(&reply.value)).unwrap_or(1.0))
    }

    fn cursor(&mut self) -> Cursor {
        match self.conn.query_pointer(self.screen.root).ok().and_then(|c| c.reply().ok()) {
            Some(p) => Cursor { x: p.root_x as f32, y: p.root_y as f32 },
            None => Cursor { x: 0.0, y: 0.0 }, // connection trouble: the main loop will notice
        }
    }

    /// True while the focused window is full screen. Needs an EWMH window manager.
    fn fullscreen_busy(&mut self) -> bool {
        let Some(active) = self.cardinals(self.screen.root, self.atoms._NET_ACTIVE_WINDOW).map(|v| v[0]) else {
            return false;
        };
        let state = self.cardinals(active, self.atoms._NET_WM_STATE).unwrap_or_default();
        state.contains(&self.atoms._NET_WM_STATE_FULLSCREEN) && !state.contains(&self.atoms._NET_WM_STATE_HIDDEN)
    }

    fn can_unhide(&self) -> bool {
        self.tray.as_ref().is_some_and(|t| t.is_online())
    }

    fn resize(&mut self, w: i32, h: i32) -> Result<(), String> {
        (self.w, self.h) = (w as u16, h as u16);
        self.buf = vec![0; w as usize * h as usize];
        self.shape.clear();
        self.composited = self.compositor_running();
        self.conn
            .configure_window(self.window, &ConfigureWindowAux::new().width(w as u32).height(h as u32))
            .map_err(other)?;
        Ok(())
    }

    fn surface(&mut self) -> &mut [u32] {
        &mut self.buf
    }

    fn present(&mut self, x: i32, y: i32) {
        self.move_window(x, y);
        let r = self.update_shape().and_then(|()| self.upload());
        Self::check(r, "drawing");
    }

    fn move_window(&mut self, x: i32, y: i32) {
        let r = self.conn.configure_window(self.window, &ConfigureWindowAux::new().x(x).y(y)).map(drop);
        Self::check(r, "moving the window");
    }

    fn show(&mut self) {
        // what was drawn while unmapped is lost, so draw again after mapping
        let r = self.conn.map_window(self.window).map(drop).map_err(ReplyOrIdError::from);
        Self::check(r.and_then(|()| self.upload()), "showing the window");
    }

    fn hide(&mut self) {
        Self::check(self.conn.unmap_window(self.window).map(drop), "hiding the window");
    }

    fn keep_on_top(&mut self) {
        let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
        Self::check(self.conn.configure_window(self.window, &above).map(drop), "raising the window");
        // a compositor may have started or stopped since we last looked
        let composited = self.compositor_running();
        if composited != self.composited {
            self.composited = composited;
            self.shape.clear();
            Self::check(self.update_shape().and_then(|()| self.upload()), "drawing");
        }
    }
}

// ====================================================================== main loop
/// Holds an exclusive lock for as long as the process lives. `None` = another cat has it.
fn single_instance() -> Result<Option<File>, String> {
    let path = match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join("shizuka.lock"),
        // SAFETY: getuid cannot fail
        None => std::env::temp_dir().join(format!("shizuka-{}.lock", unsafe { libc::getuid() })),
    };
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    // SAFETY: the descriptor is valid while `file` is
    if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(file));
    }
    let e = std::io::Error::last_os_error();
    if e.kind() == std::io::ErrorKind::WouldBlock {
        Ok(None)
    } else {
        Err(format!("cannot lock {}: {e}", path.display()))
    }
}

/// Sleep until the X server has something to say, or for at most `timeout`.
fn wait(conn: &RustConnection, timeout: Duration) {
    let mut fd = libc::pollfd { fd: conn.stream().as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd. An interrupted or failed poll just means an early tick.
    unsafe { libc::poll(&mut fd, 1, timeout.as_millis() as libc::c_int) };
}

fn open_menu(app: &App<X11>, popup: &mut Option<Popup>, at: (i16, i16)) {
    let x = &app.platform;
    match Popup::open(&x.conn, &x.screen, &app.menu(), (at.0 as i32, at.1 as i32)) {
        Ok(p) => *popup = Some(p),
        Err(e) => eprintln!("shizuka: cannot open the menu: {e}"),
    }
}

fn handle(app: &mut App<X11>, popup: &mut Option<Popup>, event: Event) -> Result<Flow, ReplyOrIdError> {
    let cat = app.platform.window;
    let root = app.platform.screen.root;
    match event {
        // while the menu is open it has the pointer grab
        Event::MotionNotify(e) => {
            if let Some(p) = popup.as_mut() {
                p.motion(&app.platform.conn, e.event_x, e.event_y)?;
            }
        }
        Event::ButtonPress(e) => {
            if let Some(p) = popup.as_ref() {
                if !p.contains(e.event_x, e.event_y) {
                    p.close(&app.platform.conn)?;
                    *popup = None;
                }
            } else if e.event == cat && e.detail == 1 {
                app.pointer_down();
            }
        }
        Event::ButtonRelease(e) => {
            if let Some(p) = popup.as_ref() {
                if let Some(command) = p.command_at(e.event_x, e.event_y) {
                    p.close(&app.platform.conn)?;
                    *popup = None;
                    return Ok(app.command(command));
                }
            } else if e.event == cat && e.detail == 1 {
                if let Some(press) = app.take_press() {
                    app.finish_press(press);
                }
            } else if e.event == cat && e.detail == 3 {
                app.pointer_cancel();
                open_menu(app, popup, (e.root_x, e.root_y));
            }
        }
        Event::Expose(e) => {
            if e.window == cat {
                app.platform.upload()?;
            } else if let Some(p) = popup.as_ref() {
                p.draw(&app.platform.conn)?;
            }
        }
        Event::PropertyNotify(e) if e.window == root => {
            let a = &app.platform.atoms;
            if [a._NET_WORKAREA, a._NET_CURRENT_DESKTOP, a._NET_CLIENT_LIST, a.RESOURCE_MANAGER].contains(&e.atom) {
                app.platform.desktop = None;
                app.display_changed();
            }
        }
        Event::RandrScreenChangeNotify(_) => {
            app.platform.desktop = None;
            app.display_changed();
        }
        Event::Error(e) => eprintln!("shizuka: X11 error: {e:?}"),
        _ => {}
    }
    Ok(Flow::Continue)
}

fn event_loop(app: &mut App<X11>, commands: &mpsc::Receiver<Command>) -> Result<(), ReplyOrIdError> {
    let mut popup: Option<Popup> = None;
    let mut menu_synced = Instant::now();
    loop {
        while let Some(event) = app.platform.conn.poll_for_event()? {
            if handle(app, &mut popup, event)? == Flow::Quit {
                return Ok(());
            }
        }
        let mut commanded = false;
        while let Ok(command) = commands.try_recv() {
            commanded = true;
            if app.command(command) == Flow::Quit {
                return Ok(());
            }
        }

        // safety net for a button-up that never arrives (another client took the pointer)
        if app.is_pressed() {
            let x = &app.platform;
            let held = x.conn.query_pointer(x.screen.root)?.reply()?.mask.contains(KeyButMask::BUTTON1);
            // the server sends earlier events before that reply: handle them before judging
            while let Some(event) = app.platform.conn.poll_for_event()? {
                if handle(app, &mut popup, event)? == Flow::Quit {
                    return Ok(());
                }
            }
            if !held {
                app.pointer_cancel();
            }
        }

        let start = Instant::now();
        app.tick(start);
        if let Some(p) = popup.as_ref() {
            // the cat was just raised; the menu belongs above it
            let above = ConfigureWindowAux::new().stack_mode(StackMode::ABOVE);
            app.platform.conn.configure_window(p.window, &above)?;
        }

        if commanded || menu_synced.elapsed() >= Duration::from_millis(250) {
            menu_synced = Instant::now();
            let menu = app.menu();
            if let Some(tray) = app.platform.tray.as_mut() {
                tray.set_menu(menu);
            }
        }

        app.platform.conn.flush()?;
        // replies may have pulled events off the socket already, which `poll` cannot see
        if let Some(event) = app.platform.conn.poll_for_event()? {
            if handle(app, &mut popup, event)? == Flow::Quit {
                return Ok(());
            }
            continue;
        }
        let timeout = match app.pacing() {
            Pacing::Hidden => Duration::from_millis(250),
            Pacing::Relaxed => Duration::from_millis(50),
            Pacing::Fast => Duration::from_millis(16).saturating_sub(start.elapsed()),
        };
        // while the menu is open, stay responsive to the pointer
        let timeout = if popup.is_some() { timeout.min(Duration::from_millis(16)) } else { timeout };
        // a click ends the wait early, which only means an early tick
        wait(&app.platform.conn, timeout);
    }
}

pub fn run() -> Result<(), String> {
    // only one cat at a time
    let Some(_lock) = single_instance()? else { return Ok(()) };
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        eprintln!("shizuka: Wayland session, running through XWayland (some features are limited, see README)");
    }

    let mut platform = X11::connect()?;
    let dpi = platform.scale_at(0, 0).unwrap_or(1.0);
    let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    let mut app = App::new(platform, dpi, seed)?;

    let (send, commands) = mpsc::channel();
    match TrayService::start(app.menu(), send) {
        Ok(tray) => app.platform.tray = Some(tray),
        Err(e) => eprintln!("shizuka: no tray icon ({e}); right-click the cat for the menu"),
    }

    let result = event_loop(&mut app, &commands).map_err(other);
    if let Some(tray) = app.platform.tray.take() {
        tray.shutdown();
    }
    result
}
