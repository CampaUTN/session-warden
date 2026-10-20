//! `warden mcp` spoken to over stdio, like Claude Code does, in a sandbox (see tests/common).

mod common;

use common::{fixtures, Sandbox};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;

/// Starts the server in `cwd`, sends `calls` (tool name, arguments) and returns each reply's text.
fn session(sb: &Sandbox, cwd: &std::path::Path, calls: &[(&str, Value)]) -> Vec<(String, bool)> {
    let mut child = sb.cmd(&["mcp"]).current_dir(cwd).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut send = |msg: Value| writeln!(stdin, "{}", msg).unwrap();
    let mut read = || {
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };

    send(json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"protocolVersion": "2025-06-18"}}));
    assert_eq!(read()["result"]["serverInfo"]["name"], "session-warden");
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    send(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    assert_eq!(read()["result"]["tools"].as_array().unwrap().len(), 9);

    let mut replies = Vec::new();
    for (i, (name, args)) in calls.iter().enumerate() {
        send(json!({"jsonrpc": "2.0", "id": i + 2, "method": "tools/call", "params": {"name": name, "arguments": args}}));
        let r = read();
        replies.push((r["result"]["content"][0]["text"].as_str().unwrap().to_string(), r["result"]["isError"] == true));
    }
    drop(stdin);
    child.wait().unwrap();
    replies
}

#[test]
fn every_tool_from_inside_a_project() {
    let sb = Sandbox::new("mcp");
    sb.write_config(sb.backup_config("folder", "plain"));
    let shared = sb.root.join("shared.warden");
    let r = session(
        &sb,
        &sb.fixture.alpha,
        &[
            ("current_session", json!({})),
            ("search_sessions", json!({"query": "parser"})),
            ("read_session", json!({"id": &fixtures::DEPLOY[..8], "query": "roll back"})),
            ("read_session", json!({"id": fixtures::GRAFANA})),
            ("share_session", json!({"path": shared.to_string_lossy()})),
            ("set_sync", json!({"enabled": false})),
            ("backup_status", json!({})),
            ("backup_now", json!({})),
            ("restore_missing", json!({})),
            ("nope", json!({})),
        ],
    );
    let text = |i: usize| r[i].0.as_str();

    // The newest transcript of the folder the server runs in is "this session".
    assert!(text(0).contains(fixtures::DEPLOY) && text(0).contains("backup: included"), "{}", text(0));
    assert!(text(1).contains(&fixtures::PARSER[..8]) && !text(1).contains(&fixtures::DEPLOY[..8]));
    assert!(text(2).contains("and roll back on failure") && text(2).contains("redeploys the previous tag"), "{}", text(2));
    assert!(!text(2).contains(fixtures::SECRET), "tool output is left out");
    assert!(text(3).contains("add the latency panel") && text(3).contains("p95 latency panel"));
    assert!(text(4).contains("1 secrets redacted") && shared.is_file(), "{}", text(4));
    assert!(text(5).contains("Excluded from backup"));
    assert!(text(6).contains("backup: on"));
    assert!(text(7).contains("files"), "{}", text(7));
    assert!(text(8).contains("Restored 0 missing files"));
    assert!(r[9].1 && text(9).contains("unknown tool"));
    assert!(!r[..9].iter().any(|(_, err)| *err), "{:?}", r);
}

#[test]
fn outside_any_project_tools_ask_for_an_id() {
    let sb = Sandbox::new("mcp-noproject");
    let r = session(&sb, &sb.root, &[("current_session", json!({})), ("share_session", json!({}))]);
    assert!(r[0].1 && r[0].0.contains("Pass an `id`"));
    assert!(r[1].1);
}

#[test]
fn backup_now_explains_when_the_backup_is_off() {
    let sb = Sandbox::new("mcp-off");
    let r = session(&sb, &sb.fixture.alpha, &[("backup_now", json!({}))]);
    assert!(r[0].1 && r[0].0.contains("The backup is off"));
}

#[test]
fn import_session_puts_a_shared_file_where_claude_code_finds_it() {
    // The sender exports a session; the recipient is another sandbox.
    let sender = Sandbox::new("mcp-import-from");
    let file = sender.root.join("shared.warden");
    sender.ok(&["send", &fixtures::GRAFANA[..8], file.to_str().unwrap()]);

    let recipient = Sandbox::new("mcp-import-to");
    // The fixtures are the same on both sides: already there unless replaced.
    let r = session(&recipient, &recipient.fixture.beta, &[("import_session", json!({"file": file.to_string_lossy()}))]);
    assert!(r[0].1 && r[0].0.contains("already here"), "{:?}", r);

    // Without it, it goes into the folder Claude Code runs in.
    std::fs::remove_file(recipient.session_file(fixtures::GRAFANA)).unwrap();
    let r = session(&recipient, &recipient.fixture.beta, &[("import_session", json!({"file": file.to_string_lossy()}))]);
    assert!(!r[0].1, "{:?}", r);
    assert!(r[0].0.contains("Grafana dashboards") && r[0].0.contains(&format!("claude --resume {}", fixtures::GRAFANA)));
    let shown = recipient.ok(&["show", &fixtures::GRAFANA[..8]]);
    let folder = shown.lines().find_map(|l| l.trim().strip_prefix("folder")).expect("a folder line").trim();
    assert_eq!(std::fs::canonicalize(folder).unwrap(), std::fs::canonicalize(&recipient.fixture.beta).unwrap(), "{}", shown);

    // replace: true moves it to another folder, leaving one copy.
    let r = session(
        &recipient,
        &recipient.fixture.beta,
        &[("import_session", json!({"file": file.to_string_lossy(), "folder": recipient.fixture.alpha.to_string_lossy(), "replace": true}))],
    );
    assert!(!r[0].1, "{:?}", r);
    let listed = recipient.ok(&["ls", "--all"]);
    assert_eq!(listed.matches(&fixtures::GRAFANA[..8]).count(), 1, "{}", listed);
    assert!(recipient.ok(&["show", &fixtures::GRAFANA[..8]]).contains("alpha"));
}
