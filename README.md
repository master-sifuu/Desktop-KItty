# Shizuka 🐈‍⬛

A tiny always-on-top desktop cat that lives on your taskbar, named after the real Shizuka.
Written in Rust – one small `.exe`, no installer, no runtime.

## Run
Double-click `shizuka.exe`. There is no window – only the cat and a tray icon.
Requires Windows 10 (1703+) or Windows 11.

## What Shizuka does
* Sits, blinks, looks around, grooms, stretches, hops, walks and runs along the top of your taskbar
* Curls up for a nap (animated, with drifting "zZz") and wakes with a stretch. Naps last until you wake her (click, **Wake up**, or **Come here!**)
* Chases your mouse cursor when you move it quickly – runs up, swats at it, or crouches and **pounces** if the cursor is up high
* **Click** her: she purrs (hearts). Poke her 5× fast and she bolts. Click while she sleeps and she jumps awake.
* **Drag** her anywhere and drop her – she falls and lands
* Transparent areas are click-through, she never takes focus, and she hides during full-screen apps/games/presentations

## Tray icon / right-click the cat
Chase my cursor · Come here! · Take a nap / Wake up · Hide cat · Allow napping · Naps last until I wake the cat · Size (Tiny…Huge) · Start with Windows · Quit Shizuka

Settings are saved in `HKCU\Software\Shizuka`.

## Build
Windows: `cargo build --release` (Rust from rustup.rs; the icon is embedded automatically)
Regenerate art (needs `pip install -r tools/requirements.txt` and the two source images, which are not in this repo): `python tools/build_atlas.py cat.gif sleep.png` then `python tools/make_icon.py`
