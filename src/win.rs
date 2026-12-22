//! Shizuka - Windows platform layer: a click-through layered window, tray icon, registry
//! settings and the message loop. Behaviour lives in `app.rs`.
//!
//! The cat lives in a borderless, top-most, no-activate "tool window" (so it has no taskbar
//! button and never steals focus). Pixels are pushed with `UpdateLayeredWindow` using
//! per-pixel alpha, which also makes every fully transparent pixel click-through: you can
//! only ever "hit" the cat where the cat actually is.

use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::app::{App, Command, Flow, MenuEntry, Pacing, Platform};
use crate::brain::{Cursor, Env};
use crate::sprites::ICON32_BGRA;

const WM_TRAY: u32 = WM_APP + 1;

const SETTINGS_KEY: &str = "Software\\Shizuka";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// The Win32 window, its DIB and the tray icon.
struct Windows {
    hwnd: HWND,
    memdc: HDC,
    dib: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
    icon: HICON,
}

static mut APP: *mut App<Windows> = null_mut();
static mut TASKBAR_CREATED: u32 = 0;

unsafe fn app() -> Option<&'static mut App<Windows>> {
    let p = APP;
    if p.is_null() {
        None
    } else {
        Some(&mut *p)
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Turn a registry status code into a `Result`.
fn status(code: u32) -> Result<(), String> {
    if code == 0 {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(code as i32).to_string())
    }
}

// ====================================================================== settings (registry)
unsafe fn reg_get(name: &str) -> Option<u32> {
    let mut key: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, wide(SETTINGS_KEY).as_ptr(), 0, KEY_READ, &mut key) != 0 {
        return None;
    }
    let (mut data, mut size, mut ty) = (0u32, 4u32, 0u32);
    let r = RegQueryValueExW(key, wide(name).as_ptr(), null(), &mut ty, &mut data as *mut u32 as *mut u8, &mut size);
    RegCloseKey(key);
    if r == 0 && ty == REG_DWORD {
        Some(data)
    } else {
        None
    }
}

unsafe fn reg_set(name: &str, v: u32) -> Result<(), String> {
    let mut key: HKEY = null_mut();
    status(RegCreateKeyExW(
        HKEY_CURRENT_USER,
        wide(SETTINGS_KEY).as_ptr(),
        0,
        null(),
        0,
        KEY_WRITE,
        null(),
        &mut key,
        null_mut(),
    ))?;
    let r = RegSetValueExW(key, wide(name).as_ptr(), 0, REG_DWORD, &v as *const u32 as *const u8, 4);
    RegCloseKey(key);
    status(r)
}

unsafe fn autostart_enabled() -> bool {
    let mut key: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), 0, KEY_READ, &mut key) != 0 {
        return false;
    }
    let r = RegQueryValueExW(key, wide("Shizuka").as_ptr(), null(), null_mut(), null_mut(), null_mut());
    RegCloseKey(key);
    r == 0
}

unsafe fn reg_set_autostart(on: bool) -> Result<(), String> {
    let mut key: HKEY = null_mut();
    status(RegOpenKeyExW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), 0, KEY_WRITE, &mut key))?;
    let r = if on {
        std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| {
            let v = wide(&format!("\"{}\"", exe.display()));
            status(RegSetValueExW(
                key,
                wide("Shizuka").as_ptr(),
                0,
                REG_SZ,
                v.as_ptr() as *const u8,
                (v.len() * 2) as u32,
            ))
        })
    } else {
        status(RegDeleteValueW(key, wide("Shizuka").as_ptr()))
    };
    RegCloseKey(key);
    r
}

// ====================================================================== environment
unsafe fn compute_env(x: i32, y: i32) -> Env {
    let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = zeroed();
    mi.cbSize = size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    Env {
        left: mi.rcWork.left as f32,
        right: mi.rcWork.right as f32,
        ground: mi.rcWork.bottom as f32,
        top: mi.rcWork.top as f32,
    }
}

/// Display scaling (1.0 = 100%) of the monitor containing the point.
unsafe fn dpi_at(x: i32, y: i32) -> Option<f32> {
    let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
    let (mut dx, mut dy) = (0u32, 0u32);
    (GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) == 0).then(|| dx as f32 / 96.0)
}

// ====================================================================== platform services
impl Platform for Windows {
    fn load_setting(&self, name: &str) -> Option<u32> {
        unsafe { reg_get(name) }
    }

    fn save_setting(&mut self, name: &str, value: u32) -> Result<(), String> {
        unsafe { reg_set(name, value) }
    }

    fn autostart_enabled(&self) -> bool {
        unsafe { autostart_enabled() }
    }

    fn set_autostart(&mut self, on: bool) -> Result<(), String> {
        unsafe { reg_set_autostart(on) }
    }

    fn autostart_label(&self) -> &'static str {
        "Start with Windows"
    }

    fn env_at(&mut self, x: i32, y: i32) -> Env {
        unsafe { compute_env(x, y) }
    }

    fn scale_at(&mut self, x: i32, y: i32) -> Option<f32> {
        unsafe { dpi_at(x, y) }
    }

    fn cursor(&mut self) -> Cursor {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut pt) };
        Cursor { x: pt.x as f32, y: pt.y as f32 }
    }

    fn fullscreen_busy(&mut self) -> bool {
        let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
        unsafe {
            SHQueryUserNotificationState(&mut state) == 0
                && matches!(state, QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE)
        }
    }

    fn can_unhide(&self) -> bool {
        true // the notification area is always there (and re-added if Explorer restarts)
    }

    /// (Re)create the top-down 32-bit DIB.
    fn resize(&mut self, w: i32, h: i32) -> Result<(), String> {
        unsafe {
            if !self.memdc.is_null() {
                SelectObject(self.memdc, self.old_bmp);
                DeleteObject(self.dib);
            } else {
                self.memdc = CreateCompatibleDC(null_mut());
            }
            self.w = w;
            self.h = h;
            let mut bmi: BITMAPINFO = zeroed();
            bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            bmi.bmiHeader.biWidth = w;
            bmi.bmiHeader.biHeight = -h; // top-down
            bmi.bmiHeader.biPlanes = 1;
            bmi.bmiHeader.biBitCount = 32;
            bmi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut core::ffi::c_void = null_mut();
            self.dib = CreateDIBSection(self.memdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            self.bits = bits as *mut u32;
            if self.dib.is_null() {
                return Err("CreateDIBSection failed".into());
            }
            self.old_bmp = SelectObject(self.memdc, self.dib);
            SetWindowPos(self.hwnd, null_mut(), 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
        Ok(())
    }

    fn surface(&mut self) -> &mut [u32] {
        if self.bits.is_null() {
            return &mut [];
        }
        // SAFETY: `bits` points at the w * h pixels of the DIB created in `resize`
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    fn present(&mut self, x: i32, y: i32) {
        let dst = POINT { x, y };
        let src = POINT { x: 0, y: 0 };
        let size = SIZE { cx: self.w, cy: self.h };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(self.hwnd, null_mut(), &dst, &size, self.memdc, &src, 0, &blend, ULW_ALPHA);
        }
    }

    fn move_window(&mut self, x: i32, y: i32) {
        unsafe {
            SetWindowPos(self.hwnd, null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    fn show(&mut self) {
        unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
    }

    fn hide(&mut self) {
        unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    fn keep_on_top(&mut self) {
        unsafe {
            SetWindowPos(self.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }

    /// Keep the working set tiny.
    fn trim_memory(&mut self) {
        unsafe {
            SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }
}

// ====================================================================== tray + menu
unsafe fn make_icon() -> HICON {
    let color = CreateBitmap(32, 32, 1, 32, ICON32_BGRA.as_ptr() as *const _);
    let zeros = [0u8; 128];
    let mask = CreateBitmap(32, 32, 1, 1, zeros.as_ptr() as *const _);
    let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&info);
    DeleteObject(color);
    DeleteObject(mask);
    icon
}

unsafe fn tray_add(w: &Windows) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = w.hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = w.icon;
    for (i, c) in "Shizuka (right-click for options)".encode_utf16().take(127).enumerate() {
        nid.szTip[i] = c;
    }
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn tray_remove(w: &Windows) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = w.hwnd;
    nid.uID = 1;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

/// Build a Win32 popup from the shared menu. Command `n` in `commands` gets menu id `n + 1`,
/// because id 0 is how `TrackPopupMenu` says "nothing chosen".
unsafe fn build_menu(entries: &[MenuEntry], commands: &mut Vec<Command>) -> HMENU {
    let menu = CreatePopupMenu();
    for entry in entries {
        match entry {
            MenuEntry::Item { label, command, checked, enabled } => {
                commands.push(*command);
                let mut flags = MF_STRING;
                if *checked == Some(true) {
                    flags |= MF_CHECKED;
                }
                if !*enabled {
                    flags |= MF_GRAYED;
                }
                AppendMenuW(menu, flags, commands.len(), wide(label).as_ptr());
            }
            MenuEntry::Submenu { label, items } => {
                let sub = build_menu(items, commands);
                AppendMenuW(menu, MF_POPUP, sub as usize, wide(label).as_ptr());
            }
            MenuEntry::Separator => {
                AppendMenuW(menu, MF_SEPARATOR, 0, null());
            }
        }
    }
    menu
}

unsafe fn show_menu() {
    let (hwnd, entries) = match app() {
        Some(a) => (a.platform.hwnd, a.menu()),
        None => return,
    };
    let mut commands = Vec::new();
    let menu = build_menu(&entries, &mut commands);

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    // modal loop: timers/messages keep flowing, so don't hold any App reference across this call
    let cmd =
        TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu); // also destroys submenus

    let Some(&command) = cmd.checked_sub(1).and_then(|i| commands.get(i)) else { return };
    let flow = app().map(|a| a.command(command));
    if flow == Some(Flow::Quit) {
        DestroyWindow(hwnd);
    }
}

// ====================================================================== window procedure
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if app().is_none() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_LBUTTONDOWN => {
            if let Some(a) = app() {
                a.pointer_down();
            }
            SetCapture(hwnd);
            0
        }
        WM_LBUTTONUP => {
            // take the press first: ReleaseCapture sends WM_CAPTURECHANGED straight back to us
            let press = app().and_then(|a| a.take_press());
            ReleaseCapture();
            if let (Some(a), Some(p)) = (app(), press) {
                a.finish_press(p);
            }
            0
        }
        WM_CAPTURECHANGED => {
            // Alt-Tab, UAC prompt, a menu... we will never see the button-up
            if let Some(a) = app() {
                a.pointer_cancel();
            }
            0
        }
        WM_RBUTTONUP => {
            show_menu();
            0
        }
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_TRAY => {
            let ev = (lp & 0xFFFF) as u32;
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                show_menu();
            }
            0
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED => {
            if let Some(a) = app() {
                a.display_changed();
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DESTROY => {
            if let Some(a) = app() {
                tray_remove(&a.platform);
            }
            PostQuitMessage(0);
            0
        }
        m if m == TASKBAR_CREATED && m != 0 => {
            // Explorer restarted: put the tray icon back
            if let Some(a) = app() {
                tray_add(&a.platform);
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ====================================================================== entry point
pub fn run() -> Result<(), String> {
    unsafe {
        // only one cat at a time
        CreateMutexW(null(), 0, wide("Local\\Shizuka.SingleInstance").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dpi = GetDpiForSystem() as f32 / 96.0;

        let hinst = GetModuleHandleW(null());
        let cls = wide("ShizukaWindow");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: null_mut(),
            hCursor: LoadCursorW(null_mut(), IDC_HAND),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: null_mut(),
        };
        RegisterClassExW(&wc);
        TASKBAR_CREATED = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            wide("Shizuka").as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1, // sized by `App::new`
            null_mut(),
            null_mut(),
            hinst,
            null(),
        );
        if hwnd.is_null() {
            return Err(format!("cannot create the window: {}", std::io::Error::last_os_error()));
        }

        let windows = Windows {
            hwnd,
            memdc: null_mut(),
            dib: null_mut(),
            old_bmp: null_mut(),
            bits: null_mut(),
            w: 0,
            h: 0,
            icon: make_icon(),
        };
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let app_box = Box::new(App::new(windows, dpi, seed)?);
        tray_add(&app_box.platform);
        APP = Box::into_raw(app_box);
        if let Some(a) = app() {
            a.platform.trim_memory();
        }

        // main loop: vsync-paced while the cat moves, ~20 fps while it sits or sleeps
        let mut msg: MSG = zeroed();
        loop {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let Some(a) = app() else { return Ok(()) };
            let t0 = Instant::now();
            a.tick(t0);
            match app().map(|a| a.pacing()) {
                Some(Pacing::Hidden) => {
                    MsgWaitForMultipleObjects(0, null(), 0, 250, QS_ALLINPUT);
                }
                Some(Pacing::Fast) => {
                    DwmFlush();
                    // safety net: never spin if DwmFlush returns immediately
                    if t0.elapsed().as_millis() < 4 {
                        MsgWaitForMultipleObjects(0, null(), 0, 6, QS_ALLINPUT);
                    }
                }
                Some(Pacing::Relaxed) => {
                    MsgWaitForMultipleObjects(0, null(), 0, 50, QS_ALLINPUT);
                }
                None => return Ok(()),
            }
        }
    }
}
