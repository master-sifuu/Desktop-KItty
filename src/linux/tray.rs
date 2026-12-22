//! Tray icon over D-Bus (StatusNotifierItem). It runs on its own thread: it gets a copy of the
//! shared menu and sends the chosen commands back to the main loop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem, SubMenu};

use crate::app::{Command, MenuEntry};
use crate::sprites::ICON32_BGRA;

struct Tray {
    menu: Vec<MenuEntry>,
    commands: Sender<Command>,
    online: Arc<AtomicBool>,
}

impl ksni::Tray for Tray {
    // like Windows, a left click opens the menu too
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        "shizuka".into()
    }

    fn title(&self) -> String {
        "Shizuka".into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "Shizuka (right-click for options)".into(), ..Default::default() }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        // BGRA bytes -> ARGB in network byte order
        let data = ICON32_BGRA.chunks_exact(4).flat_map(|p| [p[3], p[2], p[1], p[0]]).collect();
        vec![ksni::Icon { width: 32, height: 32, data }]
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        convert(&self.menu)
    }

    fn watcher_online(&self) {
        self.online.store(true, Ordering::Relaxed);
    }

    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.online.store(false, Ordering::Relaxed);
        eprintln!("shizuka: no system tray at the moment; right-click the cat for the menu");
        true // keep waiting for one to appear
    }
}

fn convert(entries: &[MenuEntry]) -> Vec<ksni::MenuItem<Tray>> {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Item { label, command, checked, enabled } => {
                let command = *command;
                let activate = Box::new(move |t: &mut Tray| {
                    let _ = t.commands.send(command); // fails only while quitting
                });
                match checked {
                    Some(on) => CheckmarkItem {
                        label: (*label).into(),
                        checked: *on,
                        enabled: *enabled,
                        activate,
                        ..Default::default()
                    }
                    .into(),
                    None => StandardItem { label: (*label).into(), enabled: *enabled, activate, ..Default::default() }
                        .into(),
                }
            }
            MenuEntry::Submenu { label, items } => {
                SubMenu { label: (*label).into(), submenu: convert(items), ..Default::default() }.into()
            }
            MenuEntry::Separator => ksni::MenuItem::Separator,
        })
        .collect()
}

pub struct TrayService {
    handle: Handle<Tray>,
    online: Arc<AtomicBool>,
    menu: Vec<MenuEntry>,
}

impl TrayService {
    /// Fails if there is no D-Bus session. A missing tray *host* is not an error: at login the
    /// panel may simply not be up yet, so the icon appears when it is.
    pub fn start(menu: Vec<MenuEntry>, commands: Sender<Command>) -> Result<TrayService, ksni::Error> {
        let online = Arc::new(AtomicBool::new(true));
        let tray = Tray { menu: menu.clone(), commands, online: online.clone() };
        let handle = tray.assume_sni_available(true).spawn()?;
        Ok(TrayService { handle, online, menu })
    }

    pub fn is_online(&self) -> bool {
        self.online.load(Ordering::Relaxed) && !self.handle.is_closed()
    }

    pub fn set_menu(&mut self, menu: Vec<MenuEntry>) {
        if menu != self.menu {
            self.menu = menu.clone();
            self.handle.update(|t| t.menu = menu);
        }
    }

    pub fn shutdown(self) {
        self.handle.shutdown().wait();
    }
}
