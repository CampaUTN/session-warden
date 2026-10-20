// A private sandbox per test: the `warden` binary runs with every location (sessions, config,
// data, Downloads, home, the claude binary) moved into a temporary folder, in dry-OS mode.
// `Sandbox::new` refuses to go on unless `warden paths` confirms it's isolated.
#![allow(dead_code)]

pub mod fixtures;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

pub struct Sandbox {
    pub root: PathBuf,
    pub fixture: fixtures::Fixture,
    pub claude_log: PathBuf,
}

impl Sandbox {
    pub fn new(name: &str) -> Sandbox {
        let root = std::env::temp_dir().join(format!("warden-it-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&root);
        for d in ["home/.claude", "config", "data", "downloads", "work"] {
            fs::create_dir_all(root.join(d)).unwrap();
        }
        let fixture = fixtures::write(&root.join("home/.claude/projects"), &root.join("work"));
        let claude_log = root.join("data").join("claude-calls.log");
        fixtures::stub_claude(&root.join("bin"), &claude_log);
        let sb = Sandbox { root, fixture, claude_log };

        let paths = sb.ok(&["paths"]);
        for line in paths.lines() {
            let (_, p) = line.split_once(':').unwrap();
            assert!(Path::new(p.trim()).starts_with(&sb.root), "not isolated: {}", line);
        }
        sb
    }

    pub fn claude_bin(&self) -> PathBuf {
        self.root.join("bin").join(if cfg!(windows) { "claude.cmd" } else { "claude" })
    }

    pub fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_warden"));
        c.args(args)
            .current_dir(&self.root)
            .env("SESSION_WARDEN_HOME", self.root.join("home"))
            .env("CLAUDE_CONFIG_DIR", self.root.join("home/.claude"))
            .env("SESSION_WARDEN_CONFIG_DIR", self.root.join("config"))
            .env("SESSION_WARDEN_DATA_DIR", self.root.join("data"))
            .env("SESSION_WARDEN_DOWNLOADS", self.root.join("downloads"))
            .env("SESSION_WARDEN_CLAUDE_BIN", self.claude_bin())
            .env("SESSION_WARDEN_DRY_OS", "1")
            // The backup commits; CI runners have no git identity.
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .stdin(Stdio::null());
        c
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.cmd(args).output().unwrap()
    }

    /// Runs and expects success; returns stdout.
    pub fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "warden {:?} failed:\n{}{}", args, String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).to_string()
    }

    /// Runs and expects failure; returns stderr.
    pub fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success(), "warden {:?} should have failed", args);
        String::from_utf8_lossy(&out.stderr).to_string()
    }

    pub fn write_config(&self, json: serde_json::Value) {
        fs::write(self.root.join("config").join("config.json"), serde_json::to_string_pretty(&json).unwrap()).unwrap();
    }

    /// Backup settings pointing at a folder inside the sandbox.
    pub fn backup_config(&self, destination: &str, mode: &str) -> serde_json::Value {
        serde_json::json!({
            "backup": {
                "enabled": true,
                "mode": mode,
                "destination": destination,
                "target": self.root.join("vault").to_string_lossy(),
                "keyFile": self.root.join("vault.key").to_string_lossy(),
                "device": "",
                "sources": [{ "name": "projects", "path": self.root.join("home/.claude/projects").to_string_lossy() }]
            }
        })
    }

    pub fn os_actions(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("data").join("os-actions.log")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    pub fn session_file(&self, id: &str) -> PathBuf {
        let mut found = None;
        for dir in fs::read_dir(&self.fixture.projects).unwrap().flatten() {
            let p = dir.path().join(format!("{}.jsonl", id));
            if p.is_file() {
                found = Some(p);
            }
        }
        found.unwrap_or_else(|| panic!("no transcript for {}", id))
    }
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).to_string()
}
