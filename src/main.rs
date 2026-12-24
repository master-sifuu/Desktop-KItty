//! Shizuka - a tiny always-on-top desktop cat.
//!
//! `brain`, `sprites`, `render` and `app` are shared; one platform module provides `run()`.
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod animator;
mod app;
mod brain;
mod cats;
mod render;
mod sprites;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(target_os = "windows")]
mod win;
#[cfg(target_os = "windows")]
use win as platform;

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
compile_error!("Shizuka has no backend for this operating system: implement `app::Platform` for it.");

fn main() -> std::process::ExitCode {
    match platform::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("shizuka: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
