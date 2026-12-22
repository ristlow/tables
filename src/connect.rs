//! Adds Tables to the desktop apps that can use its tools, by editing the settings file where each
//! lists its MCP servers. Everything else in those files is left as it was.

use std::fs::{self, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use rune::{AppHandle, Image, ImageCache};
use serde_json::{Map, Value as Json, json};
use toml_edit::{Array, DocumentMut, Item, Table, value};

#[cfg(target_os = "macos")]
use {objc2::rc::Retained, objc2_app_kit::NSRunningApplication, objc2_foundation::NSString};

use crate::app::App;

/// What Tables is called in their lists of servers.
const NAME: &str = "tables";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Claude,
    ChatGpt,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::ChatGpt => "ChatGPT",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Self::Claude => "Not connected",
            Self::ChatGpt => "Also connects Codex",
        }
    }

    /// An earlier ChatGPT app has the same name and no servers of its own, so the name alone
    /// doesn't tell.
    fn bundle_id(self) -> &'static str {
        match self {
            Self::Claude => "com.anthropic.claudefordesktop",
            Self::ChatGpt => "com.openai.codex",
        }
    }

    fn settings(self, home: &Path) -> PathBuf {
        home.join(match self {
            Self::Claude => "Library/Application Support/Claude/claude_desktop_config.json",
            Self::ChatGpt => ".codex/config.toml",
        })
    }

    fn is_connected(self, text: &str, exe: &str) -> Result<bool, String> {
        Ok(match self {
            Self::Claude => {
                let server = &json_settings(text)?["mcpServers"][NAME];
                server["command"] == exe && server["args"] == json!(["mcp"])
            }
            Self::ChatGpt => {
                let doc = toml_settings(text)?;
                let server = doc.get("mcp_servers").and_then(|s| s.get(NAME));
                let get = |key| server.and_then(|s| s.get(key));
                let args = get("args").and_then(Item::as_array);
                get("command").and_then(Item::as_str) == Some(exe)
                    && args
                        .is_some_and(|a| a.len() == 1 && a.get(0).unwrap().as_str() == Some("mcp"))
                    && get("enabled").and_then(Item::as_bool) != Some(false)
            }
        })
    }

    /// The settings with Tables at `exe` added, or taken out.
    fn edit(self, text: &str, exe: Option<&str>) -> Result<String, String> {
        let odd = || {
            format!(
                "{}’s settings list servers in a way Tables can’t edit",
                self.name()
            )
        };
        match self {
            Self::Claude => {
                let mut all = json_settings(text)?;
                let servers = (all.as_object_mut().ok_or_else(odd)?)
                    .entry("mcpServers")
                    .or_insert_with(|| json!({}));
                let servers = servers.as_object_mut().ok_or_else(odd)?;
                if let Some(exe) = exe {
                    let server = servers.entry(NAME).or_insert_with(|| json!({}));
                    let server = server.as_object_mut().ok_or_else(odd)?;
                    self.check_ours(server.get("command").and_then(Json::as_str))?;
                    server.insert("command".into(), exe.into());
                    server.insert("args".into(), json!(["mcp"]));
                } else {
                    servers.shift_remove(NAME);
                }
                serde_json::to_string_pretty(&all).map_err(|e| e.to_string())
            }
            Self::ChatGpt => {
                let mut doc = toml_settings(text)?;
                let servers = doc.entry("mcp_servers").or_insert_with(|| {
                    let mut table = Table::new();
                    table.set_implicit(true);
                    Item::Table(table)
                });
                let servers = servers.as_table_like_mut().ok_or_else(odd)?;
                if let Some(exe) = exe {
                    let server = servers.entry(NAME).or_insert_with(toml_edit::table);
                    let server = server.as_table_like_mut().ok_or_else(odd)?;
                    self.check_ours(server.get("command").and_then(Item::as_str))?;
                    server.insert("command", value(exe));
                    server.insert("args", value(Array::from_iter(["mcp"])));
                    server.remove("enabled");
                } else {
                    servers.remove(NAME);
                }
                Ok(doc.to_string())
            }
        }
    }

    /// Refuses to replace somebody else's server that has the same name.
    fn check_ours(self, command: Option<&str>) -> Result<(), String> {
        let ours = command.is_none_or(|c| {
            (Path::new(c).file_name()).is_some_and(|n| n.eq_ignore_ascii_case("tables"))
        });
        if ours {
            Ok(())
        } else {
            Err(format!(
                "{} already has another server named “tables”",
                self.name()
            ))
        }
    }
}

fn json_settings(text: &str) -> Result<Json, String> {
    if text.trim().is_empty() {
        return Ok(Json::Object(Map::new()));
    }
    serde_json::from_str(text).map_err(|_| "Its settings file has a mistake in it".into())
}

fn toml_settings(text: &str) -> Result<DocumentMut, String> {
    (text.parse()).map_err(|_| "Its settings file has a mistake in it".into())
}

/// An app found on this Mac.
pub struct Agent {
    pub kind: Kind,
    pub icon: Option<Image>,
    /// Whether it has Tables, or why that can't be read or changed.
    pub state: Result<bool, String>,
}

impl Agent {
    pub fn is_connected(&self) -> bool {
        self.state == Ok(true)
    }
}

#[derive(Default)]
pub struct Connect {
    pub agents: Vec<Agent>,
    home: PathBuf,
    /// Folders that apps are in.
    apps: Vec<PathBuf>,
    /// This program, as the apps are to start it.
    exe: PathBuf,
    icons: Option<ImageCache>,
    /// Only instances already open when their settings changed need to quit.
    #[cfg(target_os = "macos")]
    restart: Vec<(Kind, Retained<NSRunningApplication>)>,
}

/// Looks for the apps once the window is up.
pub fn start(app: AppHandle<App>) {
    let (Some(home), Ok(exe)) = (std::env::home_dir(), std::env::current_exe()) else {
        return;
    };
    let redraw = app.clone();
    app.update(move |app, _| {
        let apps = vec!["/Applications".into(), home.join("Applications")];
        app.connect = Connect::new(home, apps, exe);
        app.connect.icons = Some(ImageCache::new(Arc::new(move || redraw.update(|_, _| {}))));
        app.connect.look();
    });
}

impl Connect {
    pub fn new(home: PathBuf, apps: Vec<PathBuf>, exe: PathBuf) -> Self {
        Self {
            home,
            apps,
            exe,
            ..Self::default()
        }
    }

    /// Finds the apps, and whether each has Tables now.
    pub fn look(&mut self) {
        self.agents.clear();
        for kind in [Kind::Claude, Kind::ChatGpt] {
            let bundle = (self.apps.iter())
                .map(|dir| dir.join(kind.name()).with_extension("app"))
                .find(|bundle| {
                    fs::read(bundle.join("Contents/Info.plist"))
                        .is_ok_and(|p| String::from_utf8_lossy(&p).contains(kind.bundle_id()))
                });
            let Some(bundle) = bundle else { continue };
            self.agents.push(Agent {
                kind,
                icon: (self.icons.as_ref()).map(|c| c.app_icon(bundle, 32.0)),
                state: read(&kind.settings(&self.home))
                    .and_then(|text| kind.is_connected(&text, &self.exe.to_string_lossy())),
            });
        }
    }

    /// Adds Tables to an app, or takes it out.
    pub fn set(&mut self, kind: Kind, on: bool) {
        #[cfg(target_os = "macos")]
        let running = NSRunningApplication::runningApplicationsWithBundleIdentifier(
            &NSString::from_str(kind.bundle_id()),
        );
        let done = self.write(kind, on);
        self.look();
        if let Err(why) = done {
            if let Some(agent) = self.agents.iter_mut().find(|a| a.kind == kind) {
                agent.state = Err(why);
            }
            return;
        }
        #[cfg(target_os = "macos")]
        self.changed(kind, running.to_vec());
    }

    #[cfg(target_os = "macos")]
    fn changed(&mut self, kind: Kind, mut running: Vec<Retained<NSRunningApplication>>) {
        // Switching back before an instance quits restores the settings it started with.
        for (_, old) in self.restart.extract_if(.., |(k, _)| *k == kind) {
            running.retain(|app| *app != old);
        }
        self.restart
            .extend(running.into_iter().map(|app| (kind, app)));
    }

    pub fn needs_restart(&self, _kind: Kind) -> bool {
        #[cfg(target_os = "macos")]
        return self
            .restart
            .iter()
            .any(|(k, app)| *k == _kind && !app.isTerminated());
        #[cfg(not(target_os = "macos"))]
        false
    }

    fn write(&self, kind: Kind, on: bool) -> Result<(), String> {
        let exe = self.exe.to_string_lossy();
        if on {
            check_installed(&exe)?;
        }
        let path = kind.settings(&self.home);
        let text = kind.edit(&read(&path)?, on.then_some(&*exe))?;
        replace(&path, &text).map_err(|e| format!("Couldn’t save its settings: {e}"))
    }
}

/// Refuses a place the app won't stay in. macOS runs a fresh download from a passing copy, and a
/// disk image goes away.
pub fn check_installed(path: &str) -> Result<(), String> {
    if path.contains("/AppTranslocation/") || path.starts_with("/Volumes/") {
        return Err("Move Tables to your Applications folder first, then open it again".into());
    }
    Ok(())
}

/// A settings file's text. An app that has never been opened may not have one.
fn read(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        text => text.map_err(|e| format!("Couldn’t read its settings: {e}")),
    }
}

/// Swaps in a finished file with the permissions the old one had, since these can hold keys.
fn replace(path: &Path, text: &str) -> io::Result<()> {
    // A link, as people who sync their settings have, stays one.
    let path = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mode = fs::metadata(&path).map_or(0o600, |m| m.permissions().mode());
    let part = path.with_file_name(format!(".tables-{}.tmp", std::process::id()));
    let write = || {
        let mut options = OpenOptions::new();
        let mut file = options
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&part)?;
        file.write_all(text.as_bytes())?;
        file.set_permissions(Permissions::from_mode(mode))?;
        file.sync_all()?;
        fs::rename(&part, &path)
    };
    write().inspect_err(|_| drop(fs::remove_file(&part)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXE: &str = "/Applications/Tables.app/Contents/MacOS/Tables";

    #[cfg(target_os = "macos")]
    #[test]
    fn switching_back_cancels_the_restart_for_just_that_app() {
        let mut connect = Connect::default();
        connect.changed(Kind::Claude, Vec::new());
        assert!(!connect.needs_restart(Kind::Claude));

        let running = NSRunningApplication::currentApplication();
        connect.changed(Kind::Claude, vec![running.clone()]);
        connect.changed(Kind::ChatGpt, vec![running.clone()]);
        assert_eq!(connect.restart.len(), 2);
        connect.changed(Kind::Claude, vec![running.clone()]);
        assert_eq!(connect.restart, [(Kind::ChatGpt, running)]);
    }

    #[test]
    fn connecting_and_disconnecting_leave_other_settings_as_they_were() {
        let claude = r#"{
  "zoom": 1.25,
  "mcpServers": {
    "zed": {
      "command": "npx",
      "env": {
        "KEY": "x"
      }
    },
    "alpha": {
      "command": "a"
    }
  },
  "alwaysOnTop": true
}"#;
        let codex = "# mine\nmodel = \"o\" # best\n\n[mcp_servers.zed]\ncommand = 'npx'\n\n[projects.\"/a\"]\ntrust_level = \"trusted\"\n";
        for (kind, text) in [(Kind::Claude, claude), (Kind::ChatGpt, codex)] {
            assert_eq!(kind.is_connected(text, EXE), Ok(false));
            let on = kind.edit(text, Some(EXE)).unwrap();
            assert_eq!(kind.is_connected(&on, EXE), Ok(true));
            assert_eq!(kind.is_connected(&on, "/elsewhere/Tables"), Ok(false));
            assert_eq!(kind.edit(&on, Some(EXE)).unwrap(), on);
            assert_eq!(kind.edit(&on, None).unwrap(), text);
        }
    }

    #[test]
    fn a_moved_or_switched_off_tables_is_put_right() {
        let old = "[mcp_servers.tables]\ncommand = \"/old/Tables\"\nargs = [\"mcp\"]\nenabled = false\nstartup_timeout_sec = 9\n";
        let new = Kind::ChatGpt.edit(old, Some(EXE)).unwrap();
        assert_eq!(Kind::ChatGpt.is_connected(&new, EXE), Ok(true));
        assert!(new.contains("startup_timeout_sec = 9"));
    }

    #[test]
    fn settings_it_cannot_follow_are_refused() {
        let other = r#"{"mcpServers": {"tables": {"command": "/bin/sql"}}}"#;
        assert!(Kind::Claude.edit(other, Some(EXE)).is_err());
        assert!(Kind::Claude.edit("{oops", Some(EXE)).is_err());
        assert!(
            Kind::Claude
                .edit(r#"{"mcpServers": []}"#, Some(EXE))
                .is_err()
        );
        assert!(Kind::ChatGpt.edit("mcp_servers = 3", Some(EXE)).is_err());
        assert!(Kind::ChatGpt.edit("a = = 1", Some(EXE)).is_err());
    }
}
