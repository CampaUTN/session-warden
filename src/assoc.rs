//! Makes `.warden` files open with Session Warden on double-click.
//! Per user, no admin rights. Runs every time the tray starts, so it follows the exe if it moves.
//! macOS needs an .app bundle for this; there, import by dropping the file on the popup.

#[cfg(windows)]
pub fn register() -> Result<(), String> {
    if crate::paths::dry_os("register", ".warden") {
        return Ok(());
    }
    use crate::paths::quiet;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy();
    let class = "SessionWarden.Session";
    let base = r"HKCU\Software\Classes";
    let entries: [(String, String); 4] = [
        (format!(r"{}\.warden", base), class.to_string()),
        (format!(r"{}\{}", base, class), "Claude Code session".to_string()),
        (format!(r"{}\{}\DefaultIcon", base, class), format!("\"{}\",0", exe)),
        (format!(r"{}\{}\shell\open\command", base, class), format!("\"{}\" import \"%1\"", exe)),
    ];
    for (key, value) in entries {
        let out = quiet("reg").args(["add", &key, "/ve", "/d", &value, "/f"]).output().map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(format!("reg add {}: {}", key, String::from_utf8_lossy(&out.stderr).trim()));
        }
    }
    // Tell Explorer, so the icon and "Open with" update without signing out.
    #[link(name = "shell32")]
    extern "system" {
        fn SHChangeNotify(event: i32, flags: u32, item1: *const core::ffi::c_void, item2: *const core::ffi::c_void);
    }
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    // The file type registered before the rename to Session Warden.
    let _ = quiet("reg").args(["delete", r"HKCU\Software\Classes\ClaudeWarden.Session", "/f"]).output();
    unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, 0, std::ptr::null(), std::ptr::null()) };
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn register() -> Result<(), String> {
    if crate::paths::dry_os("register", ".warden") {
        return Ok(());
    }
    use std::fs;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let share = dirs::data_dir().ok_or("no data dir")?;
    let mime = share.join("mime");
    let write = |path: std::path::PathBuf, data: &[u8]| -> Result<(), String> {
        if let Some(d) = path.parent() {
            fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        fs::write(&path, data).map_err(|e| format!("{}: {}", path.display(), e))
    };
    write(
        mime.join("packages").join("session-warden.xml"),
        br#"<?xml version="1.0" encoding="UTF-8"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-session-warden">
    <comment>Claude Code session</comment>
    <icon name="session-warden"/>
    <glob pattern="*.warden"/>
  </mime-type>
</mime-info>
"#,
    )?;
    write(
        share.join("applications").join("session-warden.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Session Warden\nComment=Browse, resume and share Claude Code sessions\n\
             Exec=\"{}\" import %f\nIcon=session-warden\nMimeType=application/x-session-warden;\nNoDisplay=true\n",
            exe.display()
        )
        .as_bytes(),
    )?;
    let icon = include_bytes!("../assets/warden-256.png");
    write(share.join("icons").join("hicolor").join("256x256").join("apps").join("session-warden.png"), icon)?;
    // Best effort: these tools may be missing on minimal systems.
    let _ = std::process::Command::new("update-mime-database").arg(&mime).output();
    let _ = std::process::Command::new("update-desktop-database").arg(share.join("applications")).output();
    let _ = std::process::Command::new("xdg-mime").args(["default", "session-warden.desktop", "application/x-session-warden"]).output();
    Ok(())
}

#[cfg(target_os = "macos")]
pub fn register() -> Result<(), String> {
    Ok(())
}
