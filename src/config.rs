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

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct BackupConfig {
    pub enabled: bool,
    /// "plain" or "encrypted".
    pub mode: String,
    pub repo: String,
    pub key_file: String,
    /// gh account whose token is used to push. Empty = git's usual credentials.
    pub gh_user: String,
    pub interval_minutes: u64,
    pub sources: Vec<Source>,
}

#[derive(Clone, Serialize, Deserialize)]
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
            repo: "~/claude-warden-vault".into(),
            key_file: "~/.claude-warden.key".into(),
            gh_user: String::new(),
            interval_minutes: 60,
            sources: vec![
                Source { name: "projects".into(), path: "~/.claude/projects".into() },
                Source { name: "history.jsonl".into(), path: "~/.claude/history.jsonl".into() },
            ],
        }
    }
}

impl Config {
    pub fn load() -> Result<Config, String> {
        let path = paths::config_file();
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {}", path.display(), e)),
            Err(_) => Ok(Config::default()),
        }
    }

    /// Writes the defaults if there's no config yet, so there's a file to edit.
    pub fn ensure_file() -> std::path::PathBuf {
        let path = paths::config_file();
        if !path.exists() {
            if let Some(dir) = path.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let _ = std::fs::write(&path, serde_json::to_string_pretty(&Config::default()).unwrap());
        }
        path
    }
}
