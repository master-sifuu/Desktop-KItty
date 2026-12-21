fn main() {
    // Embed the app icon + version info into the .exe (Explorer, taskbar, Alt-Tab, Task Manager)
    if std::env::var("CARGO_CFG_TARGET_OS").map(|v| v == "windows").unwrap_or(false) {
        let _ = embed_resource::compile("assets/shizuka.rc", embed_resource::NONE);
    }
    println!("cargo:rerun-if-changed=assets/shizuka.rc");
    println!("cargo:rerun-if-changed=assets/shizuka.ico");
}
