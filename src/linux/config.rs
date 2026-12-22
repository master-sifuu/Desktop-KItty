//! Settings (`$XDG_CONFIG_HOME/shizuka/settings.conf`) and start at login (XDG autostart).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub struct Config {
    /// usually `~/.config`; `None` if neither XDG_CONFIG_HOME nor HOME is usable
    base: Option<PathBuf>,
}

impl Config {
    pub fn from_env() -> Config {
        // the XDG spec says to ignore relative paths
        let absolute = |name| std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute());
        Config { base: absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|h| h.join(".config"))) }
    }

    fn path(&self, rel: &str) -> Result<PathBuf, String> {
        self.base.as_ref().map(|b| b.join(rel)).ok_or_else(|| "neither XDG_CONFIG_HOME nor HOME is set".into())
    }

    fn settings(&self) -> Result<String, String> {
        match fs::read_to_string(self.path("shizuka/settings.conf")?) {
            Ok(s) => Ok(s),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn load(&self, name: &str) -> Option<u32> {
        match self.settings() {
            Ok(s) => lookup(&s, name)?.parse().ok(),
            Err(e) => {
                eprintln!("shizuka: cannot read settings: {e}");
                None
            }
        }
    }

    pub fn save(&self, name: &str, value: u32) -> Result<(), String> {
        // if the file exists but cannot be read, fail rather than overwrite it
        let old = self.settings()?;
        let mut new: String = old
            .lines()
            .filter(|l| l.split_once('=').is_none_or(|(k, _)| k.trim() != name))
            .map(|l| format!("{l}\n"))
            .collect();
        new.push_str(&format!("{name}={value}\n"));
        write_atomically(&self.path("shizuka/settings.conf")?, &new).map_err(|e| e.to_string())
    }

    pub fn autostart_enabled(&self) -> bool {
        let Ok(path) = self.path("autostart/shizuka.desktop") else { return false };
        // desktop environments may disable an entry by editing it instead of removing it
        fs::read_to_string(path).is_ok_and(|s| {
            lookup(&s, "Hidden") != Some("true") && lookup(&s, "X-GNOME-Autostart-enabled") != Some("false")
        })
    }

    pub fn set_autostart(&self, on: bool) -> Result<(), String> {
        let path = self.path("autostart/shizuka.desktop")?;
        if !on {
            return match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            };
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe = exe.to_str().ok_or("the program's path is not valid UTF-8")?;
        write_atomically(&path, &desktop_entry(exe)).map_err(|e| e.to_string())
    }
}

/// Value of the first `key=value` line.
fn lookup<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim() == key).map(|(_, v)| v.trim())
}

fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text)?;
    fs::rename(tmp, path)
}

fn desktop_entry(exe: &str) -> String {
    // Desktop Entry spec: quote the argument, then apply the string-value and field-code escapes.
    let mut quoted = String::new();
    for c in exe.chars() {
        if matches!(c, '"' | '`' | '$' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    let quoted = quoted.replace('\\', "\\\\").replace('%', "%%");
    format!(
        "[Desktop Entry]\nType=Application\nName=Shizuka\nComment=Desktop cat companion\n\
         Exec=\"{quoted}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> Config {
        let dir = std::env::temp_dir().join(format!("shizuka-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Config { base: Some(dir) }
    }

    #[test]
    fn settings_round_trip() {
        let c = temp("settings");
        assert_eq!(c.load("ScalePct"), None);
        c.save("ScalePct", 70).unwrap();
        c.save("Follow", 0).unwrap();
        c.save("ScalePct", 40).unwrap();
        assert_eq!((c.load("ScalePct"), c.load("Follow")), (Some(40), Some(0)));
        fs::remove_dir_all(c.base.unwrap()).unwrap();
    }

    #[test]
    fn autostart_on_and_off() {
        let c = temp("autostart");
        c.set_autostart(false).unwrap(); // nothing to remove is fine
        c.set_autostart(true).unwrap();
        assert!(c.autostart_enabled());
        let path = c.path("autostart/shizuka.desktop").unwrap();
        fs::write(&path, "[Desktop Entry]\nHidden=true\n").unwrap();
        assert!(!c.autostart_enabled());
        c.set_autostart(false).unwrap();
        assert!(!path.exists());
        fs::remove_dir_all(c.base.unwrap()).unwrap();
    }

    #[test]
    fn exec_line_is_escaped() {
        let e = desktop_entry("/opt/my apps/100%/$cat");
        assert!(e.contains("Exec=\"/opt/my apps/100%%/\\\\$cat\"\n"), "{e}");
    }
}
