use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::paths;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Config {
    /// Global shortcut that toggles the popup, e.g. "ctrl+alt+KeyC". Empty disables it.
    pub hotkey: String,
    /// Command that opens a terminal to resume a session. `{cwd}` and `{cmd}` get replaced.
    /// Unset = autodetect (Windows Terminal/cmd, Terminal.app, or the first Linux terminal found).
    pub terminal: Option<String>,
    pub backup: BackupConfig,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackupConfig {
    pub enabled: bool,
    /// "plain" or "encrypted".
    pub mode: String,
    /// "git": commit and push to the repo at `target`. "folder": just write to `target`
    /// (point it at a Google Drive, OneDrive or Dropbox folder and let their app sync it).
    pub destination: String,
    #[serde(alias = "repo")]
    pub target: String,
    pub key_file: String,
    /// gh account whose token is used to push. Empty = git's usual credentials.
    pub gh_user: String,
    pub interval_minutes: u64,
    /// Subfolder for this computer, so several computers can share one backup.
    /// Unset = the computer's name. Empty = the root (backups made before devices existed).
    pub device: Option<String>,
    /// Whether sessions are backed up unless excluded (true) or only when included (false).
    pub default_sync: bool,
    pub sources: Vec<Source>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub name: String,
    pub path: String,
}

impl Default for Config {
    fn default() -> Self {
        Config { hotkey: "ctrl+alt+KeyC".into(), terminal: None, backup: BackupConfig::default() }
    }
}

impl Default for BackupConfig {
    fn default() -> Self {
        BackupConfig {
            enabled: false,
            mode: "encrypted".into(),
            destination: "git".into(),
            target: "~/session-warden-vault".into(),
            key_file: "~/.session-warden.key".into(),
            gh_user: String::new(),
            interval_minutes: 60,
            device: None,
            default_sync: true,
            sources: vec![
                Source { name: "projects".into(), path: "~/.claude/projects".into() },
                Source { name: "history.jsonl".into(), path: "~/.claude/history.jsonl".into() },
                // Global memory and customizations. Project memory lives inside projects/.
                Source { name: "CLAUDE.md".into(), path: "~/.claude/CLAUDE.md".into() },
                Source { name: "skills".into(), path: "~/.claude/skills".into() },
                Source { name: "agents".into(), path: "~/.claude/agents".into() },
                Source { name: "commands".into(), path: "~/.claude/commands".into() },
            ],
        }
    }
}

impl BackupConfig {
    pub fn device_name(&self) -> String {
        match &self.device {
            Some(d) => d.trim().to_string(),
            None => hostname(),
        }
    }

    pub fn is_git(&self) -> bool {
        self.destination != "folder"
    }
}

fn hostname() -> String {
    let name = gethostname::gethostname().to_string_lossy().to_string();
    // Keep it usable as a folder name everywhere.
    let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '-' }).collect();
    if safe.is_empty() { "this-computer".into() } else { safe }
}

impl Config {
    pub fn load() -> Result<Config, String> {
        let path = paths::config_file();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e)),
            Err(_) => Ok(Config::default()),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        let path = paths::config_file();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| format!("{}: {}", path.display(), e))
    }

    /// Writes the defaults if there's no config yet, so there's a file to edit.
    pub fn ensure_file() -> PathBuf {
        let path = paths::config_file();
        if !path.exists() {
            let _ = Config::default().save();
        }
        path
    }
}

/// Sessions starred in the list; they're shown first. Backed up with the sessions.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Favorites {
    pub ids: BTreeSet<String>,
}

impl Favorites {
    pub const FILE_NAME: &'static str = "favorites.json";

    pub fn file() -> PathBuf {
        paths::config_file().with_file_name(Self::FILE_NAME)
    }

    pub fn load() -> Favorites {
        std::fs::read_to_string(Self::file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::file();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| format!("{}: {}", path.display(), e))
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    pub fn set(&mut self, id: &str, on: bool) {
        if on {
            self.ids.insert(id.to_string());
        } else {
            self.ids.remove(id);
        }
    }
}

/// Per-session exceptions to `defaultSync`, kept apart from the config because the popup edits it.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncList {
    pub include: BTreeSet<String>,
    pub exclude: BTreeSet<String>,
}

impl SyncList {
    fn file() -> PathBuf {
        paths::config_file().with_file_name("sync.json")
    }

    pub fn load() -> SyncList {
        std::fs::read_to_string(Self::file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(Self::file(), json).map_err(|e| e.to_string())
    }

    pub fn is_synced(&self, id: &str, default_sync: bool) -> bool {
        if self.include.contains(id) {
            true
        } else if self.exclude.contains(id) {
            false
        } else {
            default_sync
        }
    }

    /// Records the choice as an exception only when it differs from the default.
    pub fn set(&mut self, id: &str, synced: bool, default_sync: bool) {
        self.include.remove(id);
        self.exclude.remove(id);
        if synced != default_sync {
            if synced { &mut self.include } else { &mut self.exclude }.insert(id.to_string());
        }
    }
}
