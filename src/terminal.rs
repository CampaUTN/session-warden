//! Opening terminals and file managers on each OS.

use std::path::Path;
use std::process::Command;

use crate::paths::{self, which};
use crate::sessions::Session;

/// The command to paste in any terminal: cd into the folder, then resume.
pub fn resume_line(s: &Session) -> String {
    let cmd = format!("claude --resume {}", s.id);
    match &s.cwd {
        Some(cwd) => format!("cd \"{}\" && {}", cwd, cmd),
        None => cmd,
    }
}

/// How to invoke Claude Code. The native installer puts it in ~/.local/bin, which isn't always
/// on PATH (the desktop app and the IDE extensions ship their own copy), so plain `claude`
/// can fail in a fresh terminal.
/// Path to Claude Code's binary, for running it directly (the TUI resumes in its own terminal).
pub fn claude_path() -> std::path::PathBuf {
    if let Some(bin) = std::env::var_os("SESSION_WARDEN_CLAUDE_BIN").filter(|v| !v.is_empty()) {
        return bin.into();
    }
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
    if let Some(p) = names.iter().find_map(|n| which(n)) {
        return p;
    }
    let exe = if cfg!(windows) { "claude.exe" } else { "claude" };
    let home = paths::home();
    [
        home.join(".local").join("bin").join(exe),
        home.join(".claude").join("local").join(exe),
        Path::new("/opt/homebrew/bin/claude").to_path_buf(),
        Path::new("/usr/local/bin/claude").to_path_buf(),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .unwrap_or_else(|| exe.into())
}

/// Runs `claude --resume <id>` in this terminal and waits for it.
pub fn resume_here(s: &Session) -> Result<i32, String> {
    let cwd = s.cwd.as_deref().filter(|c| Path::new(c).is_dir()).ok_or_else(|| {
        format!("The folder no longer exists: {}", s.cwd.as_deref().unwrap_or("?"))
    })?;
    let bin = claude_path();
    let mut cmd = if bin.extension().and_then(|e| e.to_str()) == Some("cmd") {
        let mut c = Command::new("cmd");
        c.arg("/c").arg(&bin);
        c
    } else {
        Command::new(&bin)
    };
    let status = cmd.args(["--resume", &s.id]).current_dir(cwd).status().map_err(|e| format!("{}: {}", bin.display(), e))?;
    Ok(status.code().unwrap_or(0))
}

fn claude_bin() -> String {
    if let Some(bin) = std::env::var_os("SESSION_WARDEN_CLAUDE_BIN").filter(|v| !v.is_empty()) {
        return quote(&bin.to_string_lossy());
    }
    let on_path = if cfg!(windows) { ["claude.exe", "claude.cmd"].iter().any(|n| which(n).is_some()) } else { which("claude").is_some() };
    if on_path {
        return "claude".into();
    }
    let exe = if cfg!(windows) { "claude.exe" } else { "claude" };
    let home = paths::home();
    [
        home.join(".local").join("bin").join(exe),
        home.join(".claude").join("local").join(exe),
        Path::new("/opt/homebrew/bin/claude").to_path_buf(),
        Path::new("/usr/local/bin/claude").to_path_buf(),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .map(|p| quote(&p.to_string_lossy()))
    .unwrap_or_else(|| "claude".into())
}

#[cfg(windows)]
fn quote(path: &str) -> String {
    format!("\"{}\"", path)
}

#[cfg(not(windows))]
fn quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

/// Opens a terminal in the session's folder running `claude --resume <id>`.
pub fn resume(s: &Session, template: Option<&str>) -> Result<(), String> {
    let cwd = s.cwd.as_deref().filter(|c| Path::new(c).is_dir()).ok_or_else(|| {
        // claude --resume looks the session up by folder; if it was deleted (e.g. a worktree), there's nowhere to open it.
        format!("The folder no longer exists: {}", s.cwd.as_deref().unwrap_or("?"))
    })?;
    let cmd = format!("{} --resume {}", claude_bin(), s.id);
    if paths::dry_os("resume", &format!("{}\t{}", cwd, s.id)) {
        return Ok(());
    }

    if let Some(t) = template.filter(|t| !t.trim().is_empty()) {
        let line = t.replace("{cwd}", cwd).replace("{cmd}", &cmd);
        return spawn(shell(&line).current_dir(cwd));
    }
    open_terminal(cwd, &cmd)
}

#[cfg(windows)]
fn open_terminal(cwd: &str, cmd: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let wt = dirs::data_local_dir().map(|d| d.join(r"Microsoft\WindowsApps\wt.exe"));
    if let Some(wt) = wt.filter(|p| p.is_file()) {
        return spawn(Command::new(wt).args(["-d", cwd, "cmd", "/k"]).raw_arg(format!("\"{}\"", cmd)));
    }
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    // cmd /k "<line>": cmd strips the outer quotes, so a quoted program path inside survives.
    spawn(Command::new("cmd").arg("/k").raw_arg(format!("\"{}\"", cmd)).current_dir(cwd).creation_flags(CREATE_NEW_CONSOLE))
}

#[cfg(target_os = "macos")]
fn open_terminal(cwd: &str, cmd: &str) -> Result<(), String> {
    let line = format!("cd {} && {}", sh_quote(cwd), cmd);
    // AppleScript string literal. For iTerm or others, set "terminal" in the config.
    let escaped = line.replace('\\', "\\\\").replace('"', "\\\"");
    let script = format!("tell application \"Terminal\"\nactivate\ndo script \"{}\"\nend tell", escaped);
    spawn(Command::new("osascript").arg("-e").arg(script))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn open_terminal(cwd: &str, cmd: &str) -> Result<(), String> {
    let script = format!("{}; exec \"${{SHELL:-sh}}\"", cmd);
    // (binary, args before the command)
    let mut candidates: Vec<(String, Vec<&str>)> = Vec::new();
    if let Ok(t) = std::env::var("TERMINAL") {
        candidates.push((t, vec!["-e"]));
    }
    for (bin, args) in [
        ("x-terminal-emulator", vec!["-e"]),
        ("gnome-terminal", vec!["--"]),
        ("konsole", vec!["-e"]),
        ("xfce4-terminal", vec!["-x"]),
        ("kitty", vec![]),
        ("alacritty", vec!["-e"]),
        ("wezterm", vec!["start", "--"]),
        ("foot", vec![]),
        ("ptyxis", vec!["--"]),
        ("tilix", vec!["-e"]),
        ("xterm", vec!["-e"]),
    ] {
        candidates.push((bin.to_string(), args));
    }
    for (bin, args) in candidates {
        if which(&bin).is_some() {
            return spawn(Command::new(&bin).args(&args).args(["sh", "-c", &script]).current_dir(cwd));
        }
    }
    Err("No terminal found. Set \"terminal\" in the config, e.g. \"kitty --directory {cwd} sh -c '{cmd}'\"".into())
}

/// Opens a web page in the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("not a web address: {}", url));
    }
    if paths::dry_os("url", url) {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // `start` is a cmd builtin; the empty title keeps it from eating the URL.
        return spawn(Command::new("cmd").arg("/c").raw_arg(format!("start \"\" \"{}\"", url)));
    }
    #[cfg(target_os = "macos")]
    return spawn(Command::new("open").arg(url));
    #[cfg(all(unix, not(target_os = "macos")))]
    return spawn(Command::new("xdg-open").arg(url));
}

/// Opens a folder in the file manager.
pub fn open_folder(dir: &str) -> Result<(), String> {
    if !Path::new(dir).is_dir() {
        return Err(format!("The folder no longer exists: {}", dir));
    }
    if paths::dry_os("folder", dir) {
        return Ok(());
    }
    #[cfg(windows)]
    return spawn(Command::new("explorer").arg(dir));
    #[cfg(target_os = "macos")]
    return spawn(Command::new("open").arg(dir));
    #[cfg(all(unix, not(target_os = "macos")))]
    return spawn(Command::new("xdg-open").arg(dir));
}

/// Opens a file with its default app (the config, in a text editor).
pub fn open_file(file: &str) -> Result<(), String> {
    if paths::dry_os("file", file) {
        return Ok(());
    }
    #[cfg(windows)]
    return spawn(Command::new("notepad").arg(file));
    #[cfg(target_os = "macos")]
    return spawn(Command::new("open").arg("-t").arg(file));
    #[cfg(all(unix, not(target_os = "macos")))]
    return spawn(Command::new("xdg-open").arg(file));
}

/// Shows a file selected in the file manager.
pub fn reveal(file: &str) -> Result<(), String> {
    if paths::dry_os("reveal", file) {
        return Ok(());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // explorer wants /select,"path" unquoted as a whole.
        return spawn(Command::new("explorer").raw_arg(format!("/select,\"{}\"", file)));
    }
    #[cfg(target_os = "macos")]
    return spawn(Command::new("open").arg("-R").arg(file));
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Nautilus, Dolphin, Nemo... implement this D-Bus interface; others just get the folder.
        if which("dbus-send").is_some() {
            let ok = Command::new("dbus-send")
                .args([
                    "--session",
                    "--print-reply",
                    "--dest=org.freedesktop.FileManager1",
                    "--type=method_call",
                    "/org/freedesktop/FileManager1",
                    "org.freedesktop.FileManager1.ShowItems",
                ])
                .arg(format!("array:string:file://{}", file))
                .arg("string:")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return Ok(());
            }
        }
        let parent = Path::new(file).parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
        open_folder(&parent)
    }
}

fn shell(line: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new("cmd");
        c.arg("/c").raw_arg(line);
        c
    }
    #[cfg(not(windows))]
    {
        let mut c = Command::new("sh");
        c.args(["-c", line]);
        c
    }
}

#[cfg(target_os = "macos")]
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn spawn(cmd: &mut Command) -> Result<(), String> {
    cmd.spawn().map(|_| ()).map_err(|e| format!("Couldn't start {:?}: {}", cmd.get_program(), e))
}
