//! One-time move from Claude Warden's names to Session Warden's: config and data folders.
//! The key and the backup aren't moved: the config points at them by path. Autostart and the
//! `.warden` file association are taken over by the tray (tray.rs, assoc.rs).

use std::fs;
use std::path::Path;

const OLD: &str = "claude-warden";
const NEW: &str = "session-warden";

pub fn legacy() {
    // Tests move every folder into a sandbox; never look at the real ones from there.
    if cfg!(test) {
        return;
    }
    if std::env::var_os("SESSION_WARDEN_CONFIG_DIR").is_none() {
        if let Some(base) = dirs::config_dir() {
            move_dir(&base.join(OLD), &base.join(NEW));
        }
    }
    if std::env::var_os("SESSION_WARDEN_DATA_DIR").is_none() {
        if let Some(base) = dirs::data_local_dir() {
            move_dir(&base.join(OLD), &base.join(NEW));
        }
    }
}

/// Renames `old` to `new` if only `old` exists. If a running old version keeps a file open
/// (Windows won't rename then), copies what it can instead.
fn move_dir(old: &Path, new: &Path) {
    if !old.is_dir() || new.exists() {
        return;
    }
    if fs::rename(old, new).is_ok() {
        return;
    }
    copy_dir(old, new);
}

fn copy_dir(from: &Path, to: &Path) {
    let _ = fs::create_dir_all(to);
    let Ok(entries) = fs::read_dir(from) else { return };
    for e in entries.flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &target);
        } else {
            let _ = fs::copy(e.path(), &target);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_only_when_the_new_folder_doesnt_exist() {
        let base = std::env::temp_dir().join(format!("sw-migrate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (old, new) = (base.join("old"), base.join("new"));
        fs::create_dir_all(old.join("state")).unwrap();
        fs::write(old.join("config.json"), "{}").unwrap();
        move_dir(&old, &new);
        assert!(new.join("config.json").is_file() && new.join("state").is_dir() && !old.exists());

        // Already migrated: an old folder appearing again is left alone.
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("config.json"), "old").unwrap();
        move_dir(&old, &new);
        assert_eq!(fs::read_to_string(new.join("config.json")).unwrap(), "{}");
    }
}
