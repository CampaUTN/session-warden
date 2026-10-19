use std::path::PathBuf;
use std::process::Command;

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_default()
}

/// Expands a leading `~` to the home directory.
pub fn expand(p: &str) -> PathBuf {
    if p == "~" {
        return home();
    }
    match p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")) {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

/// `~/.claude/projects`, or `$CLAUDE_CONFIG_DIR/projects`.
pub fn claude_projects() -> PathBuf {
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("projects"),
        _ => home().join(".claude").join("projects"),
    }
}

/// Windows: %APPDATA%\claude-warden · macOS: ~/Library/Application Support/claude-warden · Linux: ~/.config/claude-warden
pub fn config_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(home).join("claude-warden").join("config.json")
}

/// Cache, log and lock files.
pub fn data_dir() -> PathBuf {
    let dir = match std::env::var_os("CLAUDE_WARDEN_DATA_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => dirs::data_local_dir().unwrap_or_else(home).join("claude-warden"),
    };
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// A command that doesn't flash a console window when launched from the (console-less) tray on Windows.
pub fn quiet(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Finds an executable on PATH.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}
