# Shizuka 🐈‍⬛

A tiny always-on-top desktop cat that lives on your taskbar, named after the real Shizuka.
Written in Rust for Windows and Linux – one small executable, no installer, no runtime.

## Run
There is no window – only the cat and a tray icon.

* **Windows:** double-click `shizuka.exe`. Requires Windows 10 (1703+) or Windows 11.
* **Linux:** run `shizuka`. Requires an X server (an X11 session, or XWayland on Wayland).

## What Shizuka does
* Sits, blinks, looks around, grooms, stretches, hops, walks and runs along the top of your taskbar
* Curls up for a nap (animated, with drifting "zZz") and wakes with a stretch. Naps last until you wake her (click, **Wake up**, or **Come here!**)
* Chases your mouse cursor when you move it quickly – runs up, swats at it, or crouches and **pounces** if the cursor is up high
* **Click** her: she purrs (hearts). Poke her 5× fast and she bolts. Click while she sleeps and she jumps awake.
* **Drag** her anywhere and drop her – she falls and lands
* Transparent areas are click-through, she never takes focus, and she hides during full-screen apps/games/presentations

## Tray icon / right-click the cat
Chase my cursor · Come here! · Take a nap / Wake up · Hide cat · Allow napping · Naps last until I wake the cat · Size (Tiny…Huge) · Start with Windows · Quit Shizuka

On Linux the startup option is called **Start at login**.

Settings are saved in `HKCU\Software\Shizuka` on Windows and `~/.config/shizuka/settings.conf` on Linux.

## Linux notes
| | What to expect |
|---|---|
| Wayland | Runs as an XWayland client, not a native Wayland one. The compositor may only report the pointer while it is over an X11 window, so chasing and dragging can be unreliable. Full-screen *Wayland* apps are not detected. |
| Tray | Needs a StatusNotifierItem host (built into KDE; GNOME needs the AppIndicator extension). Without one, right-click the cat; **Hide cat** is disabled so she cannot get lost. |
| Transparency | Smooth edges need a compositor. Without one her outline is cut out with hard edges. |
| Full-screen | Detected through the window manager (`_NET_ACTIVE_WINDOW`, EWMH). There is no equivalent of Windows' presentation mode. |
| Scaling | One scale for all monitors, from `Xft.dpi`. |
| Startup | An XDG autostart entry, `~/.config/autostart/shizuka.desktop`. Minimal window managers may ignore it. |
| Menu | The right-click menu uses the X server's `fixed` font, which does not scale with DPI. |

## Build
`cargo build --release` (Rust from rustup.rs) on either system. No extra system libraries are needed. The Linux build needs Rust 1.89 or newer. On Windows the icon is embedded automatically.

## Source layout
* `src/app.rs` – the shared application: state, timing, input, menu, settings. Defines the `Platform` trait.
* `src/brain.rs`, `src/sprites.rs`, `src/render.rs` – shared behaviour, art and drawing.
* `src/win.rs` – Windows backend. `src/linux.rs` and `src/linux/` – Linux backend.

To add an operating system, implement `app::Platform`, write an event loop that calls `App`, and select it in `main.rs`.
Regenerate art (needs `pip install -r tools/requirements.txt` and the two source images, which are not in this repo): `python tools/build_atlas.py cat.gif sleep.png` then `python tools/make_icon.py`
