//! The application, independent of any operating system.
//!
//! `App` owns the cat, the sprites and all program state, and decides *what* happens: when to
//! redraw, when a press becomes a drag, when to step aside, what the menu says, what gets saved.
//! A backend implements [`Platform`] to say *how*, owns the event loop, and calls into `App`.
//!
//! The split is this way round (backend drives, `App` reacts) because event loops differ too much
//! to share: Win32 has a message pump with re-entrant window procedures and modal menus, X11 has
//! a socket to poll. Adding an operating system means writing a `Platform` and a loop.

use std::time::Instant;

use crate::brain::{Cursor, Env, Pet};
use crate::render;
use crate::sprites::Sheet;

/// Menu sizes: (percent of the source art, label).
pub const SIZES: [(u32, &str); 5] = [(30, "Tiny"), (40, "Small"), (50, "Medium"), (70, "Large"), (100, "Huge")];

/// Operating-system services. All coordinates are physical screen pixels.
pub trait Platform {
    fn load_setting(&self, name: &str) -> Option<u32>;
    fn save_setting(&mut self, name: &str, value: u32) -> Result<(), String>;
    fn autostart_enabled(&self) -> bool;
    fn set_autostart(&mut self, on: bool) -> Result<(), String>;
    /// Menu text for the startup option.
    fn autostart_label(&self) -> &'static str;

    /// Work area (floor = top of the taskbar / panel) of the monitor nearest the point.
    fn env_at(&mut self, x: i32, y: i32) -> Env;
    /// Display scaling (1.0 = 100%) at the point, if it can be determined.
    fn scale_at(&mut self, x: i32, y: i32) -> Option<f32>;
    fn cursor(&mut self) -> Cursor;
    /// Is a full-screen app, game or presentation in the way?
    fn fullscreen_busy(&mut self) -> bool;
    /// Can the user bring a hidden cat back (normally through a tray icon)?
    /// Without that, "Hide cat" would strand an invisible process.
    fn can_unhide(&self) -> bool;

    /// (Re)create the drawing surface and size the window to match.
    fn resize(&mut self, w: i32, h: i32) -> Result<(), String>;
    /// `w * h` premultiplied 0xAARRGGBB pixels, top row first.
    fn surface(&mut self) -> &mut [u32];
    /// Show the surface's new contents with the window's top-left at (x, y).
    /// Fully transparent pixels must not intercept the mouse.
    fn present(&mut self, x: i32, y: i32);
    fn move_window(&mut self, x: i32, y: i32);
    /// Make the window visible without taking focus.
    fn show(&mut self);
    fn hide(&mut self);
    /// Called about once a second while visible.
    fn keep_on_top(&mut self);
    /// Hand unused memory back to the OS, where that is a thing.
    fn trim_memory(&mut self) {}
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    ToggleFollow,
    Call,
    Nap,
    Wake,
    ToggleHidden,
    ToggleNapAllowed,
    ToggleNapForever,
    Size(u32),
    ToggleAutostart,
    Quit,
}

/// A menu described as data, so that every backend (and its tray) shows the same one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum MenuEntry {
    Item {
        label: &'static str,
        command: Command,
        /// `None` for plain actions, `Some` for options with a check mark.
        checked: Option<bool>,
        enabled: bool,
    },
    Submenu {
        label: &'static str,
        items: Vec<MenuEntry>,
    },
    Separator,
}

/// What the backend should do after a command.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flow {
    Continue,
    Quit,
}

/// How soon the backend should call [`App::tick`] again.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pacing {
    /// Nothing on screen: a few times a second is plenty.
    Hidden,
    /// Sitting or sleeping: about 20 fps.
    Relaxed,
    /// Moving: display rate.
    Fast,
}

/// A left-button press that has not been released yet.
pub struct Press {
    sx: f32,
    sy: f32,
    dragging: bool,
}

pub struct App<P: Platform> {
    pub platform: P,
    w: i32,
    h: i32,
    sheet: Sheet,
    pet: Pet,
    env: Env,
    scale_pct: u32,
    dpi: f32,
    sink: i32,
    last: Instant,
    last_slow: Instant,
    last_trim: Instant,
    last_key: (usize, bool, i32, i32),
    last_pos: (i32, i32),
    force_redraw: bool,
    had_particles: bool,
    shown: bool,
    user_hidden: bool,
    busy_hidden: bool,
    env_dirty: bool,
    press: Option<Press>,
}

impl<P: Platform> App<P> {
    /// Load the settings, create the cat and size the backend's window.
    pub fn new(mut platform: P, dpi: f32, seed: u64) -> Result<Self, String> {
        let scale_pct = platform.load_setting("ScalePct").unwrap_or(50).clamp(20, 150);
        let flag = |p: &P, name| p.load_setting(name).map(|v| v != 0).unwrap_or(true);
        let k = dpi * scale_pct as f32 / 100.0;
        let sheet = Sheet::load(k);
        let env = platform.env_at(0, 0);
        let mut pet = Pet::new(k, sheet.cw as f32, sheet.ch as f32, seed, &env);
        pet.follow = flag(&platform, "Follow");
        pet.nap_enabled = flag(&platform, "NapEnabled");
        pet.nap_forever = flag(&platform, "NapForever");

        let now = Instant::now();
        let mut app = App {
            platform,
            w: 0,
            h: 0,
            sheet,
            pet,
            env,
            scale_pct,
            dpi,
            sink: 0,
            last: now,
            last_slow: now,
            last_trim: now,
            last_key: (usize::MAX, false, 0, 0),
            last_pos: (i32::MIN, i32::MIN),
            force_redraw: true,
            had_particles: false,
            shown: false,
            user_hidden: false,
            busy_hidden: false,
            env_dirty: false,
            press: None,
        };
        app.make_surface()?;
        Ok(app)
    }

    // ------------------------------------------------------------------ surface
    fn make_surface(&mut self) -> Result<(), String> {
        self.w = self.sheet.cw as i32;
        self.h = (self.sheet.ch as f32 * 1.5) as i32; // head-room for hearts / zzz / "!"
        self.sink = (2.0 * self.dpi * self.scale_pct as f32 / 100.0).round() as i32;
        self.force_redraw = true;
        self.platform.resize(self.w, self.h)
    }

    /// Reload the sprites and surface for the current size setting and DPI.
    fn rescale(&mut self) {
        let k = self.dpi * self.scale_pct as f32 / 100.0;
        self.sheet = Sheet::load(k);
        self.pet.set_scale(k, self.sheet.cw as f32, self.sheet.ch as f32);
        if let Err(e) = self.make_surface() {
            eprintln!("shizuka: cannot resize the window: {e}");
        }
        self.platform.trim_memory();
    }

    fn present(&mut self) {
        let pose = self.pet.pose();
        let key = (pose.frame, pose.flip, pose.dx as i32, (pose.ysc * 400.0) as i32);
        let px = (self.pet.x - self.w as f32 * 0.5).round() as i32;
        let py = self.pet.y.round() as i32 - self.h + self.sink;
        let dirty = key != self.last_key || !self.pet.particles.is_empty() || self.had_particles || self.force_redraw;
        if dirty {
            let (w, h) = (self.w as usize, self.h as usize);
            let k = self.dpi * self.scale_pct as f32 / 100.0;
            // a surface of the wrong size means `resize` failed (already reported)
            let buf = self.platform.surface();
            if buf.len() != w * h {
                return;
            }
            buf.fill(0);
            render::blit(buf, w, h, &self.sheet, pose.frame, pose.flip, pose.dx as i32, pose.ysc);
            for p in &self.pet.particles {
                render::particle(buf, w, h, p, k);
            }
            self.platform.present(px, py);
            self.last_key = key;
            self.had_particles = !self.pet.particles.is_empty(); // one more redraw to erase the last one
            self.force_redraw = false;
        } else if (px, py) != self.last_pos {
            self.platform.move_window(px, py);
        }
        self.last_pos = (px, py);
        if !self.shown {
            self.platform.show();
            self.shown = true;
        }
    }

    fn hide(&mut self) {
        self.platform.hide();
        self.shown = false;
    }

    fn unhide(&mut self) {
        if self.user_hidden {
            self.user_hidden = false;
            self.force_redraw = true;
        }
    }

    // ------------------------------------------------------------------ time
    /// Once a second: follow monitor / taskbar changes, step aside for full-screen apps and
    /// keep the cat on top.
    fn housekeeping(&mut self, now: Instant) {
        let (x, y) = (self.pet.x as i32, (self.pet.y - 8.0) as i32);
        self.env = self.platform.env_at(x, y);
        self.env_dirty = false;
        if self.press.is_none() {
            if let Some(dpi) = self.platform.scale_at(x, y) {
                if dpi != self.dpi {
                    self.dpi = dpi;
                    self.rescale();
                }
            }
        }

        // e.g. the panel that hosted the tray icon went away
        if self.user_hidden && !self.platform.can_unhide() {
            self.unhide();
        }

        let busy = self.platform.fullscreen_busy();
        if busy != self.busy_hidden {
            self.busy_hidden = busy;
            if busy {
                self.hide();
            } else {
                self.force_redraw = true;
            }
        }
        if self.shown {
            self.platform.keep_on_top();
        }
        if now.duration_since(self.last_trim).as_secs() >= 60 {
            self.last_trim = now;
            self.platform.trim_memory();
        }
    }

    /// Advance the world to `now` and redraw if anything changed.
    pub fn tick(&mut self, now: Instant) {
        let dt = now.duration_since(self.last).as_secs_f32();
        self.last = now;
        if self.env_dirty || now.duration_since(self.last_slow).as_secs_f32() >= 1.0 {
            self.last_slow = now;
            self.housekeeping(now);
        }
        if self.user_hidden || self.busy_hidden {
            return;
        }
        let cur = self.platform.cursor();

        // a press that has moved far enough turns into picking the cat up
        if let Some(p) = self.press.as_mut() {
            if !p.dragging && (cur.x - p.sx).hypot(cur.y - p.sy) > 6.0 * self.dpi {
                p.dragging = true;
                self.pet.grab(&cur);
            }
        }
        // while carried, the cat's world is whichever monitor the cursor is on
        if self.press.as_ref().is_some_and(|p| p.dragging) {
            self.env = self.platform.env_at(cur.x as i32, cur.y as i32);
        }
        self.pet.update(dt, &self.env, &cur);
        self.present();
    }

    pub fn pacing(&self) -> Pacing {
        if self.user_hidden || self.busy_hidden {
            Pacing::Hidden
        } else if self.pet.fast() {
            Pacing::Fast
        } else {
            Pacing::Relaxed
        }
    }

    /// Monitors, panels or DPI changed: look again on the next tick.
    pub fn display_changed(&mut self) {
        self.env_dirty = true;
    }

    // ------------------------------------------------------------------ mouse
    /// Left button went down on the cat.
    pub fn pointer_down(&mut self) {
        let cur = self.platform.cursor();
        self.press = Some(Press { sx: cur.x, sy: cur.y, dragging: false });
    }

    /// First half of a button release. It is split in two because a backend may have to let go of
    /// its mouse capture in between, which can call straight back into [`App::pointer_cancel`].
    pub fn take_press(&mut self) -> Option<Press> {
        self.press.take()
    }

    /// The release itself: a drag drops the cat, anything else is a click.
    pub fn finish_press(&mut self, press: Press) {
        if press.dragging {
            self.drop_cat();
        } else {
            self.pet.click();
        }
    }

    /// We will never see the button-up: put the cat down, but don't count a click.
    pub fn pointer_cancel(&mut self) {
        if self.press.take().is_some_and(|p| p.dragging) {
            self.drop_cat();
        }
    }

    #[cfg_attr(windows, allow(dead_code))]
    pub fn is_pressed(&self) -> bool {
        self.press.is_some()
    }

    fn drop_cat(&mut self) {
        self.pet.release();
        self.env_dirty = true; // may have been dropped onto another monitor
    }

    // ------------------------------------------------------------------ menu + settings
    pub fn menu(&self) -> Vec<MenuEntry> {
        use MenuEntry::{Item, Separator, Submenu};
        let action = |label, command, enabled| Item { label, command, checked: None, enabled };
        let option = |label, command, on, enabled| Item { label, command, checked: Some(on), enabled };
        let pet = &self.pet;
        let sizes =
            SIZES.iter().map(|&(pct, name)| option(name, Command::Size(pct), pct == self.scale_pct, true)).collect();
        vec![
            option("Chase my cursor", Command::ToggleFollow, pet.follow, true),
            action("Come here!", Command::Call, true),
            if pet.is_asleep() {
                action("Wake up", Command::Wake, true)
            } else {
                action("Take a nap", Command::Nap, pet.nap_enabled)
            },
            option("Hide cat", Command::ToggleHidden, self.user_hidden, self.platform.can_unhide()),
            Separator,
            option("Allow napping", Command::ToggleNapAllowed, pet.nap_enabled, true),
            option("Naps last until I wake the cat", Command::ToggleNapForever, pet.nap_forever, pet.nap_enabled),
            Separator,
            Submenu { label: "Size", items: sizes },
            option(self.platform.autostart_label(), Command::ToggleAutostart, self.platform.autostart_enabled(), true),
            Separator,
            action("Quit Shizuka", Command::Quit, true),
        ]
    }

    pub fn command(&mut self, command: Command) -> Flow {
        match command {
            Command::ToggleFollow => {
                self.pet.follow = !self.pet.follow;
                self.save("Follow", self.pet.follow as u32);
            }
            Command::Call => {
                self.unhide();
                self.pet.call();
            }
            Command::Nap => self.pet.sleep_now(),
            Command::Wake => self.pet.wake_up(),
            Command::ToggleHidden => {
                if self.user_hidden {
                    self.unhide();
                } else if self.platform.can_unhide() {
                    self.user_hidden = true;
                    self.hide();
                }
            }
            Command::ToggleNapAllowed => {
                self.pet.nap_enabled = !self.pet.nap_enabled;
                self.save("NapEnabled", self.pet.nap_enabled as u32);
                if !self.pet.nap_enabled {
                    self.pet.wake_up();
                }
            }
            Command::ToggleNapForever => {
                self.pet.nap_forever = !self.pet.nap_forever;
                self.save("NapForever", self.pet.nap_forever as u32);
            }
            Command::Size(pct) => {
                self.scale_pct = pct;
                self.rescale();
                self.save("ScalePct", pct);
            }
            Command::ToggleAutostart => {
                let on = !self.platform.autostart_enabled();
                if let Err(e) = self.platform.set_autostart(on) {
                    eprintln!("shizuka: cannot change the startup setting: {e}");
                }
            }
            Command::Quit => return Flow::Quit,
        }
        Flow::Continue
    }

    fn save(&mut self, name: &str, value: u32) {
        if let Err(e) = self.platform.save_setting(name, value) {
            eprintln!("shizuka: cannot save setting {name}: {e}");
        }
    }
}

// ====================================================================== tests
#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::time::Duration;

    #[derive(Default)]
    struct Fake {
        settings: HashMap<String, u32>,
        autostart: bool,
        no_tray: bool,
        busy: bool,
        dpi: Option<f32>,
        cursor: (f32, f32),
        buf: Vec<u32>,
        size: (i32, i32),
        visible: bool,
        presents: usize,
    }

    impl Platform for Fake {
        fn load_setting(&self, name: &str) -> Option<u32> {
            self.settings.get(name).copied()
        }
        fn save_setting(&mut self, name: &str, value: u32) -> Result<(), String> {
            self.settings.insert(name.into(), value);
            Ok(())
        }
        fn autostart_enabled(&self) -> bool {
            self.autostart
        }
        fn set_autostart(&mut self, on: bool) -> Result<(), String> {
            self.autostart = on;
            Ok(())
        }
        fn autostart_label(&self) -> &'static str {
            "Start"
        }
        fn env_at(&mut self, _: i32, _: i32) -> Env {
            Env { left: 0.0, right: 1920.0, ground: 1040.0, top: 0.0 }
        }
        fn scale_at(&mut self, _: i32, _: i32) -> Option<f32> {
            self.dpi
        }
        fn cursor(&mut self) -> Cursor {
            Cursor { x: self.cursor.0, y: self.cursor.1 }
        }
        fn fullscreen_busy(&mut self) -> bool {
            self.busy
        }
        fn can_unhide(&self) -> bool {
            !self.no_tray
        }
        fn resize(&mut self, w: i32, h: i32) -> Result<(), String> {
            self.size = (w, h);
            self.buf = vec![0; (w * h) as usize];
            Ok(())
        }
        fn surface(&mut self) -> &mut [u32] {
            &mut self.buf
        }
        fn present(&mut self, _: i32, _: i32) {
            self.presents += 1;
        }
        fn move_window(&mut self, _: i32, _: i32) {}
        fn show(&mut self) {
            self.visible = true;
        }
        fn hide(&mut self) {
            self.visible = false;
        }
        fn keep_on_top(&mut self) {}
    }

    fn app(fake: Fake) -> App<Fake> {
        App::new(fake, 1.0, 5).unwrap()
    }

    fn run(app: &mut App<Fake>, secs: f32) {
        for _ in 0..(secs * 60.0) as usize {
            let t = app.last + Duration::from_micros(16_667);
            app.tick(t);
        }
    }

    fn item(app: &App<Fake>, want: Command) -> (Option<bool>, bool) {
        fn find(m: &[MenuEntry], want: Command) -> Option<(Option<bool>, bool)> {
            m.iter().find_map(|e| match e {
                MenuEntry::Item { command, checked, enabled, .. } if *command == want => Some((*checked, *enabled)),
                MenuEntry::Submenu { items, .. } => find(items, want),
                _ => None,
            })
        }
        find(&app.menu(), want).expect("menu item")
    }

    #[test]
    fn settings_are_loaded_clamped_and_saved() {
        let mut fake = Fake::default();
        fake.settings.insert("ScalePct".into(), 9999);
        fake.settings.insert("Follow".into(), 0);
        let mut a = app(fake);
        assert_eq!(a.scale_pct, 150);
        assert_eq!(item(&a, Command::ToggleFollow).0, Some(false));
        a.command(Command::ToggleFollow);
        a.command(Command::ToggleNapForever);
        let before = a.platform.size;
        a.command(Command::Size(30));
        assert_eq!(a.platform.settings["Follow"], 1);
        assert_eq!(a.platform.settings["NapForever"], 0);
        assert_eq!(a.platform.settings["ScalePct"], 30);
        assert!(a.platform.size.0 < before.0);
        assert_eq!(item(&a, Command::Size(30)).0, Some(true));
    }

    #[test]
    fn hides_for_fullscreen_and_comes_back() {
        let mut a = app(Fake::default());
        run(&mut a, 0.1);
        assert!(a.platform.visible);
        a.platform.busy = true;
        run(&mut a, 1.1);
        assert!(!a.platform.visible);
        assert_eq!(a.pacing(), Pacing::Hidden);
        a.platform.busy = false;
        run(&mut a, 1.1);
        assert!(a.platform.visible);
    }

    #[test]
    fn come_here_unhides() {
        let mut a = app(Fake::default());
        a.command(Command::ToggleHidden);
        assert_eq!(a.pacing(), Pacing::Hidden);
        a.command(Command::Call);
        run(&mut a, 0.1);
        assert!(a.platform.visible);
    }

    #[test]
    fn cannot_stay_hidden_without_a_way_back() {
        let mut a = app(Fake { no_tray: true, ..Fake::default() });
        assert!(!item(&a, Command::ToggleHidden).1);
        a.command(Command::ToggleHidden);
        assert!(!a.user_hidden);
        // the tray disappears while the cat is hidden
        a.platform.no_tray = false;
        a.command(Command::ToggleHidden);
        a.platform.no_tray = true;
        run(&mut a, 1.1);
        assert!(a.platform.visible);
    }

    #[test]
    fn small_movement_is_a_click_large_one_a_drag() {
        let mut a = app(Fake::default());
        run(&mut a, 2.0);
        a.platform.cursor = (500.0, 500.0);
        a.pointer_down();
        a.platform.cursor = (503.0, 500.0);
        run(&mut a, 0.1);
        assert!(!a.press.as_ref().unwrap().dragging);
        a.platform.cursor = (540.0, 400.0);
        run(&mut a, 0.1);
        assert!(a.press.as_ref().unwrap().dragging);
        assert_eq!(a.pet.state(), crate::brain::S::Held);
        a.pointer_cancel();
        assert!(!a.is_pressed());
        assert_ne!(a.pet.state(), crate::brain::S::Held);
    }

    #[test]
    fn dpi_change_resizes_the_window() {
        let mut a = app(Fake::default());
        let before = a.platform.size;
        a.platform.dpi = Some(2.0);
        a.display_changed();
        run(&mut a, 0.1);
        assert!(a.platform.size.0 > before.0);
        assert_eq!(a.platform.buf.len(), (a.w * a.h) as usize);
    }

    #[test]
    fn autostart_toggles_and_quit_is_reported() {
        let mut a = app(Fake::default());
        assert_eq!(a.command(Command::ToggleAutostart), Flow::Continue);
        assert!(a.platform.autostart);
        assert_eq!(a.command(Command::Quit), Flow::Quit);
    }
}
