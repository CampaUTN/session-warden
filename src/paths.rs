use std::path::PathBuf;
use std::process::Command;

// Every location below can be moved with an environment variable. The test suite moves them
// all into a temporary folder, so it never reads or writes the real sessions, config or backup:
//   CLAUDE_CONFIG_DIR         Claude Code's folder (sessions live in its projects/)
//   SESSION_WARDEN_HOME        what `~` means in the config
//   SESSION_WARDEN_CONFIG_DIR  config.json and sync.json
//   SESSION_WARDEN_DATA_DIR    cache, log, backup state
//   SESSION_WARDEN_DOWNLOADS   where shared .warden files are saved
//   SESSION_WARDEN_CLAUDE_BIN  the claude binary used to resume
//   SESSION_WARDEN_DRY_OS      set: don't open terminals, file managers, browsers, share sheets
//                             or the clipboard; record each request in data/os-actions.log

fn env_dir(name: &str) -> Option<PathBuf> {
    #[cfg(test)]
    crate::testing::sandbox();
    std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub fn home() -> PathBuf {
    env_dir("SESSION_WARDEN_HOME").or_else(dirs::home_dir).unwrap_or_default()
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
    match env_dir("CLAUDE_CONFIG_DIR") {
        Some(dir) => dir.join("projects"),
        None => home().join(".claude").join("projects"),
    }
}

/// Windows: %APPDATA%\session-warden · macOS: ~/Library/Application Support/session-warden · Linux: ~/.config/session-warden
pub fn config_file() -> PathBuf {
    env_dir("SESSION_WARDEN_CONFIG_DIR")
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(home).join("session-warden"))
        .join("config.json")
}

/// Cache, log and lock files.
pub fn data_dir() -> PathBuf {
    let dir = env_dir("SESSION_WARDEN_DATA_DIR").unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(home).join("session-warden"));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Where "Send to" saves files.
pub fn downloads() -> PathBuf {
    env_dir("SESSION_WARDEN_DOWNLOADS").or_else(dirs::download_dir).unwrap_or_else(home)
}

/// In dry-OS mode, records `action` instead of doing it and returns true.
pub fn dry_os(action: &str, detail: &str) -> bool {
    if env_dir("SESSION_WARDEN_DRY_OS").is_none() {
        return false;
    }
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(data_dir().join("os-actions.log")) {
        let _ = writeln!(f, "{}\t{}", action, detail);
    }
    true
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
pub fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| p.is_file())
}
