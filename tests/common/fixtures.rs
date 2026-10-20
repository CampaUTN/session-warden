// Fake Claude Code data for the tests: a few sessions in two projects, written only under the
// folders passed in. Shared by the unit tests (src/testing.rs) and the integration tests (tests/).
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Newest. Project alpha, from the CLI, a secret in a tool output, a subagent transcript.
pub const DEPLOY: &str = "11111111-1111-4111-8111-111111111111";
/// Project alpha, from the desktop app, with a custom title.
pub const GRAFANA: &str = "22222222-2222-4222-8222-222222222222";
/// Project beta, from VS Code.
pub const PARSER: &str = "33333333-3333-4333-8333-333333333333";
/// Its folder was deleted: can't be resumed.
pub const GONE: &str = "44444444-4444-4444-8444-444444444444";
/// Only a snapshot, no human message: not listed.
pub const EMPTY: &str = "55555555-5555-4555-8555-555555555555";

pub const SECRET: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
pub const LISTED: usize = 4;

pub struct Fixture {
    pub projects: PathBuf,
    pub alpha: PathBuf,
    pub beta: PathBuf,
}

/// How Claude Code names a project's folder: every character that isn't a letter or digit becomes "-".
pub fn project_dir_name(cwd: &Path) -> String {
    cwd.to_string_lossy().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

fn user(cwd: &Path, entry: &str, text: &str) -> String {
    serde_json::json!({ "type": "user", "cwd": cwd.to_string_lossy(), "entrypoint": entry, "message": { "content": text } }).to_string()
}

fn claude(text: &str) -> String {
    serde_json::json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": text }] } }).to_string()
}

fn tool_result(text: &str) -> String {
    serde_json::json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "content": text }] } }).to_string()
}

fn session(dir: &Path, id: &str, lines: &[String], age: Duration) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("{}.jsonl", id));
    fs::write(&path, lines.iter().map(|l| format!("{}\n", l)).collect::<String>()).unwrap();
    let when = SystemTime::now() - age;
    fs::File::options().write(true).open(&path).unwrap().set_modified(when).unwrap();
    path
}

/// Writes the sessions under `projects` and their working folders under `work`.
pub fn write(projects: &Path, work: &Path) -> Fixture {
    // Claude Code names projects after the real path of the folder (on macOS the temp folder
    // /var/... is really /private/var/...), so the fake ones do too.
    fs::create_dir_all(work).unwrap();
    let real = fs::canonicalize(work).unwrap();
    let work = &PathBuf::from(real.to_string_lossy().trim_start_matches(r"\\?\"));
    let alpha = work.join("alpha");
    let beta = work.join("beta");
    fs::create_dir_all(&alpha).unwrap();
    fs::create_dir_all(&beta).unwrap();
    let alpha_dir = projects.join(project_dir_name(&alpha));
    let beta_dir = projects.join(project_dir_name(&beta));
    let minutes = |m: u64| Duration::from_secs(m * 60);

    session(
        &alpha_dir,
        DEPLOY,
        &[
            user(&alpha, "cli", "set up the deploy pipeline"),
            claude("I'll add a GitHub Actions workflow that deploys on every tag."),
            tool_result(&format!("export GITHUB_TOKEN={}", SECRET)),
            user(&alpha, "cli", "and roll back on failure"),
            claude("Done: a failed health check redeploys the previous tag."),
        ],
        minutes(1),
    );
    let sub = alpha_dir.join(DEPLOY).join("subagents");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("agent-1.jsonl"), format!("{}\n", claude("subagent notes"))).unwrap();

    session(
        &alpha_dir,
        GRAFANA,
        &[
            user(&alpha, "claude-desktop", "add the latency panel"),
            claude("Added a p95 latency panel to the overview dashboard."),
            serde_json::json!({ "type": "custom-title", "customTitle": "Grafana dashboards" }).to_string(),
        ],
        minutes(120),
    );
    session(
        &beta_dir,
        PARSER,
        &[user(&beta, "claude-vscode", "refactor the parser into a state machine"), claude("Refactored.")],
        minutes(60 * 48),
    );
    session(
        &projects.join(project_dir_name(&work.join("deleted"))),
        GONE,
        &[user(&work.join("deleted"), "cli", "a project that no longer exists")],
        minutes(60 * 24 * 10),
    );
    session(&alpha_dir, EMPTY, &[serde_json::json!({ "type": "file-history-snapshot" }).to_string()], minutes(5));
    fs::create_dir_all(alpha_dir.join("memory")).unwrap();
    fs::write(alpha_dir.join("memory").join("MEMORY.md"), "- deploys go through tags\n").unwrap();

    Fixture { projects: projects.to_path_buf(), alpha, beta }
}

/// A fake `claude` that records how it was called (arguments and folder) instead of running.
pub fn stub_claude(bin_dir: &Path, log: &Path) -> PathBuf {
    fs::create_dir_all(bin_dir).unwrap();
    if cfg!(windows) {
        let path = bin_dir.join("claude.cmd");
        fs::write(&path, format!("@echo off\r\n>> \"{}\" echo %*^|%CD%\r\n", log.display())).unwrap();
        path
    } else {
        let path = bin_dir.join("claude");
        fs::write(&path, format!("#!/bin/sh\necho \"$*|$(pwd)\" >> '{}'\n", log.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }
}
