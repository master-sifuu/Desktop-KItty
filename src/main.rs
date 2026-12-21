//! Shizuka - a tiny always-on-top desktop cat for Windows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod brain;
mod render;
mod sprites;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    win::run();
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Shizuka is a Windows program (build with --target x86_64-pc-windows-gnu/msvc).");
}
