//! The `warden` command line, end to end, in a sandbox per test (see tests/common).

mod common;

use common::{fixtures, git, Sandbox};
use std::fs;

#[test]
fn ls_lists_newest_first_and_hides_empty_sessions() {
    let sb = Sandbox::new("ls");
    let out = sb.ok(&["ls"]);
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines.len(), fixtures::LISTED, "{}", out);
    assert!(lines[0].starts_with(&fixtures::DEPLOY[..8]));
    assert!(!out.contains(&fixtures::EMPTY[..8]));
    assert!(out.contains("Grafana dashboards") && out.contains("VS Code"));
}

#[test]
fn ls_searches_and_prints_json() {
    let sb = Sandbox::new("ls-json");
    let out = sb.ok(&["ls", "state", "machine"]);
    assert_eq!(out.lines().count(), 1);
    assert!(out.contains(&fixtures::PARSER[..8]));

    let json: serde_json::Value = serde_json::from_str(&sb.ok(&["ls", "--json"])).unwrap();
    let ids: Vec<&str> = json.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), fixtures::LISTED);
    assert_eq!(ids[0], fixtures::DEPLOY);
}

#[test]
fn without_arguments_and_piped_it_lists() {
    let sb = Sandbox::new("piped");
    assert_eq!(sb.ok(&[]).lines().count(), fixtures::LISTED);
}

#[test]
fn show_takes_a_prefix_and_explains_ambiguity() {
    let sb = Sandbox::new("show");
    let out = sb.ok(&["show", &fixtures::GRAFANA[..6]]);
    assert!(out.contains("Grafana dashboards") && out.contains(fixtures::GRAFANA) && out.contains("backup    included"));
    assert!(sb.fails(&["show", "nope"]).contains("no session starts with nope"));
    assert!(sb.fails(&["show"]).contains("usage"));
}

#[test]
fn resume_runs_claude_in_the_session_folder() {
    let sb = Sandbox::new("resume");
    sb.ok(&["resume", &fixtures::DEPLOY[..8]]);
    let log = fs::read_to_string(&sb.claude_log).unwrap();
    let (args, cwd) = log.trim().split_once('|').unwrap();
    assert_eq!(args.trim(), format!("--resume {}", fixtures::DEPLOY));
    // Resolved: on macOS the temp folder is a symlink (/var -> /private/var).
    assert_eq!(std::fs::canonicalize(cwd.trim()).unwrap(), std::fs::canonicalize(&sb.fixture.alpha).unwrap());
    assert!(sb.fails(&["resume", &fixtures::GONE[..8]]).contains("no longer exists"));
}

#[test]
fn send_exports_redacted_and_copies() {
    let sb = Sandbox::new("send");
    let file = sb.root.join("out.warden");
    let out = sb.ok(&["send", &fixtures::DEPLOY[..8], file.to_str().unwrap(), "--copy"]);
    assert!(out.contains("1 secrets redacted"), "{}", out);
    assert_eq!(sb.os_actions(), vec![format!("copy\t{}", file.display())]);

    let mut zip = zip_entries(&file);
    zip.sort();
    assert_eq!(
        zip,
        vec![
            "README.txt".to_string(),
            "manifest.json".to_string(),
            format!("session/{}.jsonl", fixtures::DEPLOY),
            format!("session/{}/subagents/agent-1.jsonl", fixtures::DEPLOY),
        ]
    );
    assert!(!read_entry(&file, &format!("session/{}.jsonl", fixtures::DEPLOY)).contains(fixtures::SECRET));

    let raw = sb.root.join("raw.warden");
    sb.ok(&["send", &fixtures::DEPLOY[..8], raw.to_str().unwrap(), "--no-redact"]);
    assert!(read_entry(&raw, &format!("session/{}.jsonl", fixtures::DEPLOY)).contains(fixtures::SECRET));
}

#[test]
fn sync_on_and_off() {
    let sb = Sandbox::new("sync");
    sb.ok(&["sync", "off", &fixtures::GRAFANA[..8]]);
    assert!(sb.ok(&["show", &fixtures::GRAFANA[..8]]).contains("backup    excluded"));
    let sync = fs::read_to_string(sb.root.join("config").join("sync.json")).unwrap();
    assert!(sync.contains(fixtures::GRAFANA));
    sb.ok(&["sync", "on", &fixtures::GRAFANA[..8]]);
    assert!(sb.ok(&["show", &fixtures::GRAFANA[..8]]).contains("backup    included"));
    assert!(sb.fails(&["sync", "maybe", "x"]).contains("usage"));
}

#[test]
fn encrypted_backup_to_git_pushes_only_changes_and_restores() {
    let sb = Sandbox::new("backup-git");
    sb.write_config(sb.backup_config("git", "encrypted"));
    assert!(sb.ok(&["backup", "status"]).contains("key         missing"));
    assert!(sb.fails(&["backup", "run"]).contains("init-key"));
    sb.ok(&["backup", "init-key"]);
    assert!(sb.fails(&["backup", "init-key"]).contains("already exists"), "never overwrites a key");

    // A bare repo inside the sandbox stands in for GitHub.
    let remote = sb.root.join("remote.git");
    git(&sb.root, &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    let vault = sb.root.join("vault");
    fs::create_dir_all(&vault).unwrap();
    git(&vault, &["init", "-q", "-b", "main"]);
    git(&vault, &["remote", "add", "origin", remote.to_str().unwrap()]);

    let first = sb.ok(&["backup", "run"]);
    assert!(first.contains("pushed"), "{}", first);
    assert_eq!(git(&remote, &["rev-list", "--count", "main"]).trim(), "1");
    assert!(sb.ok(&["backup", "run"]).contains("no changes"));

    // Appending to a session uploads one chunk, not the whole file.
    let deploy = sb.session_file(fixtures::DEPLOY);
    let mut text = fs::read_to_string(&deploy).unwrap();
    text.push_str("{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"more\"}]}}\n");
    fs::write(&deploy, &text).unwrap();
    sb.ok(&["backup", "run"]);
    let changed = git(&vault, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(changed.lines().filter(|l| !l.ends_with("index")).count(), 1, "{}", changed);

    // Nothing readable in the vault.
    for entry in walk(&vault) {
        if !entry.to_string_lossy().contains(".git") {
            let bytes = fs::read(&entry).unwrap();
            assert!(!String::from_utf8_lossy(&bytes).contains("deploy pipeline"), "plain text in {}", entry.display());
        }
    }

    let out = sb.root.join("restored");
    sb.ok(&["backup", "restore", out.to_str().unwrap()]);
    let rel = deploy.strip_prefix(&sb.fixture.projects).unwrap();
    assert_eq!(fs::read_to_string(out.join("projects").join(rel)).unwrap(), text);
}

#[test]
fn plain_backup_to_a_folder_and_restore_missing() {
    let sb = Sandbox::new("backup-folder");
    sb.write_config(sb.backup_config("folder", "plain"));
    sb.ok(&["backup", "run"]);
    let vault = sb.root.join("vault");
    assert!(!vault.join(".git").exists(), "a folder destination isn't a git repo");
    assert!(walk(&vault).iter().any(|p| p.to_string_lossy().ends_with("MEMORY.md")), "project memory is backed up");

    let parser = sb.session_file(fixtures::PARSER);
    let original = fs::read(&parser).unwrap();
    fs::remove_file(&parser).unwrap();
    assert!(sb.ok(&["backup", "restore-missing"]).contains("restored 1 missing"));
    assert_eq!(fs::read(&parser).unwrap(), original);
    assert!(sb.ok(&["backup", "restore-missing"]).contains("restored 0 missing"));
}

#[test]
fn excluded_sessions_stay_out_of_the_backup() {
    let sb = Sandbox::new("backup-excluded");
    sb.write_config(sb.backup_config("folder", "plain"));
    sb.ok(&["sync", "off", &fixtures::GRAFANA[..8]]);
    sb.ok(&["backup", "run"]);
    let files: Vec<String> = walk(&sb.root.join("vault")).iter().map(|p| p.to_string_lossy().to_string()).collect();
    assert!(files.iter().any(|f| f.contains(fixtures::DEPLOY)));
    assert!(!files.iter().any(|f| f.contains(fixtures::GRAFANA)), "{:?}", files);
}

#[test]
fn version_help_paths_and_unknown_commands() {
    let sb = Sandbox::new("misc");
    assert!(sb.ok(&["--version"]).starts_with(&format!("Session Warden {}", env!("CARGO_PKG_VERSION"))));
    assert!(sb.ok(&["help"]).contains("warden ls"));
    assert!(sb.fails(&["frobnicate"]).contains("unknown command"));
    let dump = sb.root.join("dump.tsv");
    sb.ok(&["dump", dump.to_str().unwrap()]);
    assert_eq!(fs::read_to_string(dump).unwrap().lines().count(), fixtures::LISTED);
}

// ---- helpers ------------------------------------------------------------------------

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            } else {
                out.push(e.path());
            }
        }
    }
    out
}

fn zip_entries(file: &std::path::Path) -> Vec<String> {
    let mut z = zip::ZipArchive::new(fs::File::open(file).unwrap()).unwrap();
    (0..z.len()).map(|i| z.by_index(i).unwrap().name().to_string()).collect()
}

fn read_entry(file: &std::path::Path, name: &str) -> String {
    use std::io::Read;
    let mut z = zip::ZipArchive::new(fs::File::open(file).unwrap()).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    s
}
