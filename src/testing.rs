#![allow(dead_code)]
//! The unit tests' sandbox. Every location Warden uses is moved into one temporary folder the
//! first time any path is resolved (see `paths::env_dir`), so no test can read or write the real
//! sessions, config, backup or clipboard, nor open a terminal or a browser.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

#[path = "../tests/common/fixtures.rs"]
pub mod fixtures;

pub struct Sandbox {
    pub root: PathBuf,
    pub fixture: fixtures::Fixture,
    pub claude_log: PathBuf,
}

static SANDBOX: OnceLock<Sandbox> = OnceLock::new();
static LOCK: Mutex<()> = Mutex::new(());

pub fn sandbox() -> &'static Sandbox {
    SANDBOX.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("warden-unit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = |p: &str| {
            let d = root.join(p);
            fs::create_dir_all(&d).unwrap();
            d
        };
        let home = dir("home");
        let claude_dir = dir("home/.claude");
        std::env::set_var("CLAUDE_WARDEN_HOME", &home);
        std::env::set_var("CLAUDE_CONFIG_DIR", &claude_dir);
        std::env::set_var("CLAUDE_WARDEN_CONFIG_DIR", dir("config"));
        std::env::set_var("CLAUDE_WARDEN_DATA_DIR", dir("data"));
        std::env::set_var("CLAUDE_WARDEN_DOWNLOADS", dir("downloads"));
        std::env::set_var("CLAUDE_WARDEN_DRY_OS", "1");
        let claude_log = root.join("data").join("claude-calls.log");
        std::env::set_var("CLAUDE_WARDEN_CLAUDE_BIN", fixtures::stub_claude(&root.join("bin"), &claude_log));
        let fixture = fixtures::write(&claude_dir.join("projects"), &dir("work"));
        Sandbox { root, fixture, claude_log }
    })
}

/// Tests that change shared state (config, sync list, imported sessions) take turns.
pub fn lock() -> MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// What the app asked the OS to do (open a terminal, a folder, a URL, the share sheet…).
pub fn os_actions() -> Vec<String> {
    fs::read_to_string(sandbox().root.join("data").join("os-actions.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

pub fn clear_os_actions() {
    let _ = fs::remove_file(sandbox().root.join("data").join("os-actions.log"));
}

/// Fails loudly if anything resolves outside the sandbox.
pub fn assert_isolated() {
    let root = &sandbox().root;
    for (what, p) in [
        ("home", crate::paths::home()),
        ("sessions", crate::paths::claude_projects()),
        ("config", crate::paths::config_file()),
        ("data", crate::paths::data_dir()),
        ("downloads", crate::paths::downloads()),
        ("claude", crate::terminal::claude_path()),
    ] {
        assert!(p.starts_with(root), "{} escapes the sandbox: {}", what, p.display());
    }
}


#[test]
fn every_path_is_inside_the_sandbox() {
    assert_isolated();
}
