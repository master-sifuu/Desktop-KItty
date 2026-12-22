//! Shizuka - Windows platform layer: a click-through layered window, tray icon, settings, main loop.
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

use crate::brain::{Cursor, Env, Pet};
use crate::render;
use crate::sprites::{Sheet, ICON32_BGRA};

const WM_TRAY: u32 = WM_APP + 1;
const ID_FOLLOW: usize = 1;
const ID_CALL: usize = 2;
const ID_SLEEP: usize = 3;
const ID_HIDE: usize = 4;
const ID_AUTOSTART: usize = 5;
const ID_NAP_ALLOW: usize = 6;
const ID_NAP_FOREVER: usize = 7;
const ID_WAKE: usize = 8;
const ID_SIZE0: usize = 10; // 10..=14
const ID_QUIT: usize = 99;
const SIZES: [(u32, &str); 5] = [(30, "Tiny"), (40, "Small"), (50, "Medium"), (70, "Large"), (100, "Huge")];

const SETTINGS_KEY: &str = "Software\\Shizuka";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

struct Press {
    sx: i32,
    sy: i32,
    dragging: bool,
}

struct App {
    hwnd: HWND,
    memdc: HDC,
    dib: HBITMAP,
    old_bmp: HGDIOBJ,
    bits: *mut u32,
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
    icon: HICON,
}

static mut APP: *mut App = null_mut();
static mut TASKBAR_CREATED: u32 = 0;

unsafe fn app() -> Option<&'static mut App> {
    let p = APP;
    if p.is_null() { None } else { Some(&mut *p) }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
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
    if r == 0 && ty == REG_DWORD { Some(data) } else { None }
}

unsafe fn reg_set(name: &str, v: u32) {
    let mut key: HKEY = null_mut();
    if RegCreateKeyExW(HKEY_CURRENT_USER, wide(SETTINGS_KEY).as_ptr(), 0, null(), 0, KEY_WRITE, null(), &mut key, null_mut()) != 0 {
        return;
    }
    RegSetValueExW(key, wide(name).as_ptr(), 0, REG_DWORD, &v as *const u32 as *const u8, 4);
    RegCloseKey(key);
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

unsafe fn set_autostart(on: bool) {
    let mut key: HKEY = null_mut();
    if RegOpenKeyExW(HKEY_CURRENT_USER, wide(RUN_KEY).as_ptr(), 0, KEY_WRITE, &mut key) != 0 {
        return;
    }
    if on {
        if let Ok(exe) = std::env::current_exe() {
            let v = wide(&format!("\"{}\"", exe.display()));
            RegSetValueExW(key, wide("Shizuka").as_ptr(), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32);
        }
    } else {
        RegDeleteValueW(key, wide("Shizuka").as_ptr());
    }
    RegCloseKey(key);
}

// ====================================================================== drawing surface
unsafe fn make_surface(a: &mut App) {
    if !a.memdc.is_null() {
        SelectObject(a.memdc, a.old_bmp);
        DeleteObject(a.dib);
    } else {
        a.memdc = CreateCompatibleDC(null_mut());
    }
    a.w = a.sheet.cw as i32;
    a.h = (a.sheet.ch as f32 * 1.5) as i32; // head-room for hearts / zzz / "!"
    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = a.w;
    bmi.bmiHeader.biHeight = -a.h; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut core::ffi::c_void = null_mut();
    a.dib = CreateDIBSection(a.memdc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    a.bits = bits as *mut u32;
    a.old_bmp = SelectObject(a.memdc, a.dib);
    a.force_redraw = true;
    a.sink = (2.0 * a.dpi * a.scale_pct as f32 / 100.0).round() as i32;
}

unsafe fn present(a: &mut App) {
    let pose = a.pet.pose();
    let key = (pose.frame, pose.flip, pose.dx as i32, (pose.ysc * 400.0) as i32);
    let px = (a.pet.x - a.w as f32 * 0.5).round() as i32;
    let py = a.pet.y.round() as i32 - a.h + a.sink;
    let dirty = key != a.last_key || !a.pet.particles.is_empty() || a.had_particles || a.force_redraw;
    if dirty {
        let buf = std::slice::from_raw_parts_mut(a.bits, (a.w * a.h) as usize);
        buf.fill(0);
        render::blit(buf, a.w as usize, a.h as usize, &a.sheet, pose.frame, pose.flip, pose.dx as i32, pose.ysc);
        let k = a.dpi * a.scale_pct as f32 / 100.0;
        for p in &a.pet.particles {
            render::particle(buf, a.w as usize, a.h as usize, p, k);
        }
        let dst = POINT { x: px, y: py };
        let src = POINT { x: 0, y: 0 };
        let size = SIZE { cx: a.w, cy: a.h };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        UpdateLayeredWindow(a.hwnd, null_mut(), &dst, &size, a.memdc, &src, 0, &blend, ULW_ALPHA);
        a.last_key = key;
        a.had_particles = !a.pet.particles.is_empty(); // one more redraw to erase the last one
        a.force_redraw = false;
    } else if (px, py) != a.last_pos {
        SetWindowPos(a.hwnd, null_mut(), px, py, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
    a.last_pos = (px, py);
    if !a.shown {
        ShowWindow(a.hwnd, SW_SHOWNOACTIVATE);
        a.shown = true;
    }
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

/// Reload the sprites and surface for the current size setting and DPI.
unsafe fn rescale(a: &mut App) {
    let k = a.dpi * a.scale_pct as f32 / 100.0;
    a.sheet = Sheet::load(k);
    a.pet.set_scale(k, a.sheet.cw as f32, a.sheet.ch as f32);
    make_surface(a);
    SetWindowPos(a.hwnd, null_mut(), 0, 0, a.w, a.h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
    trim_memory();
}

unsafe fn trim_memory() {
    SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
}

unsafe fn hide(a: &mut App) {
    ShowWindow(a.hwnd, SW_HIDE);
    a.shown = false;
}

/// Once a second: follow monitor / taskbar changes, step aside for full-screen apps,
/// keep the cat on top, and keep the working set tiny.
unsafe fn housekeeping(a: &mut App) {
    a.env = compute_env(a.pet.x as i32, (a.pet.y - 8.0) as i32);
    a.env_dirty = false;
    if a.press.is_none() {
        if let Some(dpi) = dpi_at(a.pet.x as i32, (a.pet.y - 8.0) as i32) {
            if dpi != a.dpi {
                a.dpi = dpi;
                rescale(a);
            }
        }
    }

    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    let busy = SHQueryUserNotificationState(&mut state) == 0
        && matches!(state, QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE);
    if busy != a.busy_hidden {
        a.busy_hidden = busy;
        if busy { hide(a) } else { a.force_redraw = true }
    }
    if a.shown {
        SetWindowPos(a.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
    if a.last_trim.elapsed().as_secs() >= 60 {
        a.last_trim = Instant::now();
        trim_memory();
    }
}

// ====================================================================== tick
unsafe fn tick(a: &mut App) {
    let now = Instant::now();
    let dt = now.duration_since(a.last).as_secs_f32();
    a.last = now;
    if a.env_dirty || now.duration_since(a.last_slow).as_secs_f32() >= 1.0 {
        a.last_slow = now;
        housekeeping(a);
    }
    if a.user_hidden || a.busy_hidden {
        return;
    }
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let cur = Cursor { x: pt.x as f32, y: pt.y as f32 };

    // a press that has moved far enough turns into picking the cat up
    if let Some(p) = a.press.as_mut() {
        if !p.dragging {
            let d = (((pt.x - p.sx) as f32).powi(2) + ((pt.y - p.sy) as f32).powi(2)).sqrt();
            if d > 6.0 * a.dpi {
                p.dragging = true;
                a.pet.grab(&cur);
            }
        }
    }
    // while carried, the cat's world is whichever monitor the cursor is on
    if a.press.as_ref().is_some_and(|p| p.dragging) {
        a.env = compute_env(pt.x, pt.y);
    }
    a.pet.update(dt, &a.env, &cur);
    present(a);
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

unsafe fn tray_add(a: &App) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = a.hwnd;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = a.icon;
    for (i, c) in "Shizuka (right-click for options)".encode_utf16().take(127).enumerate() {
        nid.szTip[i] = c;
    }
    Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn tray_remove(a: &App) {
    let mut nid: NOTIFYICONDATAW = zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = a.hwnd;
    nid.uID = 1;
    Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn apply_scale(pct: u32) {
    let Some(a) = app() else { return };
    a.scale_pct = pct;
    rescale(a);
    reg_set("ScalePct", pct);
}

unsafe fn show_menu() {
    let (hwnd, follow, hidden, pct, nap_ok, nap_forever, asleep) = match app() {
        Some(a) => (a.hwnd, a.pet.follow, a.user_hidden, a.scale_pct, a.pet.nap_enabled, a.pet.nap_forever, a.pet.is_asleep()),
        None => return,
    };
    let auto = autostart_enabled();
    let menu = CreatePopupMenu();
    let sub = CreatePopupMenu();
    let chk = |b: bool| if b { MF_CHECKED } else { 0 };
    AppendMenuW(menu, MF_STRING | chk(follow), ID_FOLLOW, wide("Chase my cursor").as_ptr());
    AppendMenuW(menu, MF_STRING, ID_CALL, wide("Come here!").as_ptr());
    if asleep {
        AppendMenuW(menu, MF_STRING, ID_WAKE, wide("Wake up").as_ptr());
    } else {
        AppendMenuW(menu, MF_STRING | if nap_ok { 0 } else { MF_GRAYED }, ID_SLEEP, wide("Take a nap").as_ptr());
    }
    AppendMenuW(menu, MF_STRING | chk(hidden), ID_HIDE, wide("Hide cat").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING | chk(nap_ok), ID_NAP_ALLOW, wide("Allow napping").as_ptr());
    AppendMenuW(menu, MF_STRING | chk(nap_forever) | if nap_ok { 0 } else { MF_GRAYED }, ID_NAP_FOREVER, wide("Naps last until I wake the cat").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    for (i, (p, name)) in SIZES.iter().enumerate() {
        AppendMenuW(sub, MF_STRING | chk(*p == pct), ID_SIZE0 + i, wide(name).as_ptr());
    }
    AppendMenuW(menu, MF_POPUP, sub as usize, wide("Size").as_ptr());
    AppendMenuW(menu, MF_STRING | chk(auto), ID_AUTOSTART, wide("Start with Windows").as_ptr());
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
    AppendMenuW(menu, MF_STRING, ID_QUIT, wide("Quit Shizuka").as_ptr());

    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    // modal loop: timers/messages keep flowing, so don't hold any App reference across this call
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, null()) as usize;
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);

    match cmd {
        ID_FOLLOW => {
            if let Some(a) = app() {
                a.pet.follow = !a.pet.follow;
                reg_set("Follow", a.pet.follow as u32);
            }
        }
        ID_CALL => {
            if let Some(a) = app() {
                if a.user_hidden { a.user_hidden = false; a.force_redraw = true; }
                a.pet.call();
            }
        }
        ID_SLEEP => {
            if let Some(a) = app() { a.pet.sleep_now(); }
        }
        ID_WAKE => {
            if let Some(a) = app() { a.pet.wake_up(); }
        }
        ID_NAP_ALLOW => {
            if let Some(a) = app() {
                a.pet.nap_enabled = !a.pet.nap_enabled;
                reg_set("NapEnabled", a.pet.nap_enabled as u32);
                if !a.pet.nap_enabled { a.pet.wake_up(); }
            }
        }
        ID_NAP_FOREVER => {
            if let Some(a) = app() {
                a.pet.nap_forever = !a.pet.nap_forever;
                reg_set("NapForever", a.pet.nap_forever as u32);
            }
        }
        ID_HIDE => {
            if let Some(a) = app() {
                a.user_hidden = !a.user_hidden;
                if a.user_hidden { hide(a) } else { a.force_redraw = true }
            }
        }
        ID_AUTOSTART => set_autostart(!auto),
        ID_QUIT => {
            DestroyWindow(hwnd);
        }
        c if (ID_SIZE0..ID_SIZE0 + SIZES.len()).contains(&c) => apply_scale(SIZES[c - ID_SIZE0].0),
        _ => {}
    }
}

// ====================================================================== window procedure
unsafe fn drop_cat(a: &mut App) {
    a.pet.release();
    a.env_dirty = true; // may have been dropped onto another monitor
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if app().is_none() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    match msg {
        WM_LBUTTONDOWN => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            if let Some(a) = app() {
                a.press = Some(Press { sx: pt.x, sy: pt.y, dragging: false });
            }
            SetCapture(hwnd);
            0
        }
        WM_LBUTTONUP => {
            // take the press first: ReleaseCapture sends WM_CAPTURECHANGED straight back to us
            let press = app().and_then(|a| a.press.take());
            ReleaseCapture();
            if let (Some(a), Some(p)) = (app(), press) {
                if p.dragging { drop_cat(a) } else { a.pet.click() }
            }
            0
        }
        WM_CAPTURECHANGED => {
            // Alt-Tab, UAC prompt, a menu... we will never see the button-up
            if let Some(a) = app() {
                if a.press.take().is_some_and(|p| p.dragging) {
                    drop_cat(a);
                }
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
            if let Some(a) = app() { a.env_dirty = true; }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_DESTROY => {
            if let Some(a) = app() { tray_remove(a); }
            PostQuitMessage(0);
            0
        }
        m if m == TASKBAR_CREATED && m != 0 => {
            // Explorer restarted: put the tray icon back
            if let Some(a) = app() { tray_add(a); }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ====================================================================== entry point
pub fn run() {
    unsafe {
        // only one cat at a time
        CreateMutexW(null(), 0, wide("Local\\Shizuka.SingleInstance").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let dpi = GetDpiForSystem() as f32 / 96.0;
        let scale_pct = reg_get("ScalePct").unwrap_or(50).clamp(20, 150);
        let follow = reg_get("Follow").map(|v| v != 0).unwrap_or(true);
        let k = dpi * scale_pct as f32 / 100.0;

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

        let sheet = Sheet::load(k);
        let env = compute_env(0, 0);
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let mut pet = Pet::new(k, sheet.cw as f32, sheet.ch as f32, seed, &env);
        pet.follow = follow;
        pet.nap_enabled = reg_get("NapEnabled").map(|v| v != 0).unwrap_or(true);
        pet.nap_forever = reg_get("NapForever").map(|v| v != 0).unwrap_or(true);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            cls.as_ptr(),
            wide("Shizuka").as_ptr(),
            WS_POPUP,
            0, 0, sheet.cw as i32, sheet.ch as i32,
            null_mut(), null_mut(), hinst, null(),
        );
        if hwnd.is_null() {
            return;
        }

        let now = Instant::now();
        let mut app_box = Box::new(App {
            hwnd,
            memdc: null_mut(),
            dib: null_mut(),
            old_bmp: null_mut(),
            bits: null_mut(),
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
            icon: make_icon(),
        });
        make_surface(&mut app_box);
        SetWindowPos(hwnd, null_mut(), 0, 0, app_box.w, app_box.h, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        tray_add(&app_box);
        APP = Box::into_raw(app_box);
        trim_memory();

        // main loop: vsync-paced while the cat moves, ~20 fps while it sits or sleeps
        let mut msg: MSG = zeroed();
        loop {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let Some(a) = app() else { return };
            let t0 = Instant::now();
            tick(a);
            let a = app().unwrap();
            if a.user_hidden || a.busy_hidden {
                MsgWaitForMultipleObjects(0, null(), 0, 250, QS_ALLINPUT);
            } else if a.pet.fast() {
                DwmFlush();
                // safety net: never spin if DwmFlush returns immediately
                if t0.elapsed().as_millis() < 4 {
                    MsgWaitForMultipleObjects(0, null(), 0, 6, QS_ALLINPUT);
                }
            } else {
                MsgWaitForMultipleObjects(0, null(), 0, 50, QS_ALLINPUT);
            }
        }
    }
}
