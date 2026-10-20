//! MCP server (`warden mcp`): lets a Claude Code session search and read other sessions, share
//! itself, and manage the backup. JSON-RPC over stdio, one message per line.
//!
//! Install once for every project:
//!   claude mcp add --scope user warden -- warden mcp
//!
//! "This session": Claude Code starts the server in the project folder and appends to the
//! session's transcript right before calling a tool, so it's the most recently written
//! transcript of that folder. Every tool names the session it picked; all take an explicit `id`.

use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::config::{Config, SyncList};
use crate::sessions::{self, Session};
use crate::{backup, paths, share};

const PROTOCOL: &str = "2025-06-18";

pub fn run() -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg),
            Err(e) => Some(error(Value::Null, -32700, &format!("parse error: {}", e))),
        };
        if let Some(reply) = reply {
            writeln!(stdout, "{}", reply).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Answers one JSON-RPC message. Notifications (no `id`) get no answer.
pub fn handle(msg: &Value) -> Option<Value> {
    let id = msg.get("id").cloned()?;
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    Some(match method {
        "initialize" => {
            // Speak the client's protocol version when it sends one; the tools API is the same.
            let version = params.get("protocolVersion").and_then(Value::as_str).unwrap_or(PROTOCOL);
            ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "session-warden", "version": env!("CARGO_PKG_VERSION") },
                    "instructions": "Session Warden knows every Claude Code session on this computer. Use search_sessions and read_session to recall what was done or decided in other sessions. Tools that take an `id` default to the current session."
                }),
            )
        }
        "ping" => ok(id, json!({})),
        "tools/list" => ok(id, json!({ "tools": tools() })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let (text, is_error) = match call(name, &args) {
                Ok(t) => (t, false),
                Err(e) => (e, true),
            };
            ok(id, json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        _ => error(id, -32601, &format!("method not found: {}", method)),
    })
}

fn ok(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn tools() -> Value {
    let id = json!({ "type": "string", "description": "Session ID or a prefix of it. Defaults to the current session." });
    json!([
        {
            "name": "current_session",
            "description": "Which session this is: ID, title, folder and whether it's backed up.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "search_sessions",
            "description": "Search all Claude Code sessions on this computer (desktop app, VS Code, CLI) by title, prompts, folder or ID. Most recent first.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Words that must all appear. Empty lists the most recent sessions." },
                    "limit": { "type": "integer", "description": "Default 10." }
                }
            }
        },
        {
            "name": "read_session",
            "description": "Read the conversation of another session: the messages matching `query`, or the most recent ones. Tool output is left out.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Session ID or a prefix of it (from search_sessions)." },
                    "query": { "type": "string", "description": "Only messages containing all these words, each with the reply that followed." },
                    "max_chars": { "type": "integer", "description": "Budget for the excerpt. Default 12000." }
                },
                "required": ["id"]
            }
        },
        {
            "name": "share_session",
            "description": "Export a session as a .warden file someone else can open with Session Warden. Secrets (API keys, tokens, passwords, private keys) are redacted unless redact is false. Returns the file path, e.g. to upload it to a chat.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": id,
                    "redact": { "type": "boolean", "description": "Default true." },
                    "path": { "type": "string", "description": "Where to save it. Default: the Downloads folder." }
                }
            }
        },
        {
            "name": "set_sync",
            "description": "Include a session in the backup, or exclude it. Excluding stops updating it; what was already saved stays.",
            "inputSchema": {
                "type": "object",
                "properties": { "enabled": { "type": "boolean" }, "id": id },
                "required": ["enabled"]
            }
        },
        {
            "name": "backup_now",
            "description": "Back up what's new now (sessions, project memory, CLAUDE.md, skills), and push it if the destination is a git repo.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "backup_status",
            "description": "Whether the backup is on, where it goes, and how the last run went.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "restore_missing",
            "description": "Put back this computer's backed-up sessions that no longer exist locally (Claude Code deletes old ones), so `claude --resume` finds them again. Never overwrites.",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "import_session",
            "description": "Import a .warden file someone shared, so it can be resumed here. It goes into the project folder Claude Code is running in (or `folder`): the transcript is placed where Claude Code looks for that folder's sessions and its paths point at it. Returns the command to resume it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "file": { "type": "string", "description": "Path of the .warden file." },
                    "folder": { "type": "string", "description": "Project folder to continue it in. Default: the current one." },
                    "replace": { "type": "boolean", "description": "Replace the session if it's already on this computer. Default false." }
                },
                "required": ["file"]
            }
        }
    ])
}

fn call(name: &str, args: &Value) -> Result<String, String> {
    let s = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string).filter(|v| !v.trim().is_empty());
    let n = |k: &str, d: u64| args.get(k).and_then(Value::as_u64).unwrap_or(d);
    match name {
        "current_session" => {
            let me = session(None)?;
            let synced = SyncList::load().is_synced(&me.id, Config::load()?.backup.default_sync);
            Ok(format!(
                "{}\nid: {}\nfolder: {}\nupdated: {}\nbackup: {}",
                me.title,
                me.id,
                me.cwd.as_deref().unwrap_or("?"),
                sessions::date(me.mtime_ms),
                if synced { "included" } else { "excluded" }
            ))
        }
        "search_sessions" => {
            let query = s("query").unwrap_or_default();
            let hits: Vec<Session> =
                sessions::load().into_iter().filter(|x| crate::cli::matches(x, &query)).take(n("limit", 10) as usize).collect();
            if hits.is_empty() {
                return Ok(format!("No sessions match \"{}\".", query));
            }
            Ok(hits
                .iter()
                .map(|x| {
                    format!(
                        "- {} · {} · {} · {}\n  first prompt: {}",
                        &x.id[..8.min(x.id.len())],
                        sessions::when(x.mtime_ms),
                        x.project(),
                        x.title,
                        crate::cli::cut(x.first_prompt.as_deref().unwrap_or("—"), 160)
                    )
                })
                .collect::<Vec<_>>()
                .join("\n"))
        }
        "read_session" => {
            let target = session(s("id").as_deref())?;
            read(&target, s("query").as_deref(), n("max_chars", 12_000) as usize)
        }
        "share_session" => {
            let target = session(s("id").as_deref())?;
            let redact = args.get("redact").and_then(Value::as_bool).unwrap_or(true);
            let dest = match s("path") {
                Some(p) => paths::expand(&p),
                None => unique(&paths::downloads().join(share::file_name(&target))),
            };
            let m = share::export(&target, &dest, redact)?;
            let size = fs::metadata(&dest).map(|m| m.len()).unwrap_or(0);
            Ok(format!(
                "Shared \"{}\".\nfile: {}\nsize: {:.1} MB, {} messages, {} secrets redacted\nThe recipient opens it with Session Warden (double-click, or `warden import <file>`).",
                target.title,
                dest.display(),
                size as f64 / 1024.0 / 1024.0,
                m.messages,
                m.redacted
            ))
        }
        "set_sync" => {
            let enabled = args.get("enabled").and_then(Value::as_bool).ok_or("`enabled` is required")?;
            let target = session(s("id").as_deref())?;
            let default_sync = Config::load()?.backup.default_sync;
            let mut sync = SyncList::load();
            sync.set(&target.id, enabled, default_sync);
            sync.save()?;
            Ok(format!("{} \"{}\".", if enabled { "Backing up" } else { "Excluded from backup:" }, target.title))
        }
        "backup_now" => {
            let cfg = Config::load()?.backup;
            if !cfg.enabled {
                return Err("The backup is off. Turn it on in Session Warden's Backup tab.".into());
            }
            let line = backup::run(&cfg)?;
            backup::log(&line);
            Ok(line)
        }
        "backup_status" => {
            let c = Config::load()?.backup;
            let device = c.device_name();
            Ok(format!(
                "backup: {}\nmode: {}\ndestination: {} ({})\ndevice: {}\nevery: {} min\nlast: {}",
                if c.enabled { "on" } else { "off" },
                c.mode,
                c.target,
                c.destination,
                if device.is_empty() { "(root)".into() } else { device },
                c.interval_minutes,
                backup::last_log().unwrap_or_else(|| "never".into())
            ))
        }
        "restore_missing" => {
            let cfg = Config::load()?.backup;
            backup::restore_missing(&cfg).map(|n| format!("Restored {} missing files.", n))
        }
        "import_session" => {
            let file = paths::expand(&s("file").ok_or("`file` is required")?);
            let folder = match s("folder") {
                Some(f) => paths::expand(&f),
                None => std::env::current_dir().map_err(|e| e.to_string())?,
            };
            let bundle = share::read(&file)?;
            let known = sessions::load();
            if let Some(existing) = share::already_imported(&bundle, &known) {
                if !args.get("replace").and_then(Value::as_bool).unwrap_or(false) {
                    return Err(format!(
                        "This session is already here: \"{}\" in {}. Resume it with `claude --resume {}` there, or pass replace: true.",
                        existing.title,
                        existing.cwd.as_deref().unwrap_or("?"),
                        existing.id
                    ));
                }
            }
            let m = &bundle.manifest;
            let imported = share::import(&bundle, &folder.to_string_lossy(), &known)?;
            Ok(format!(
                "Imported \"{}\" (from {}, {} messages{}).\nfolder: {}\nResume it with: claude --resume {}{}",
                imported.title,
                m.exported_by,
                m.messages,
                if m.redacted > 0 { format!(", {} secrets redacted by the sender", m.redacted) } else { String::new() },
                folder.display(),
                imported.id,
                // Claude Code can't switch sessions from inside one; say how.
                "\n(Run it in a terminal in that folder, or open it from Session Warden.)"
            ))
        }
        _ => Err(format!("unknown tool: {}", name)),
    }
}

/// The session for `id`, or the current one.
fn session(id: Option<&str>) -> Result<Session, String> {
    match id {
        Some(id) => sessions::find(&sessions::load(), id),
        None => {
            let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
            current_in(&paths::claude_projects(), &cwd).ok_or_else(|| {
                format!("No session found for {}. Pass an `id` (see search_sessions).", cwd.display())
            })
        }
    }
}

/// The most recently written transcript of the project folder for `cwd`.
fn current_in(projects: &Path, cwd: &Path) -> Option<Session> {
    // The same folder can be spelled several ways when symlinks are involved (on macOS the temp
    // folder /var is /private/var): try it as given, resolved, and as the shell's $PWD.
    let mut wanted = vec![share::project_dir_name(&cwd.to_string_lossy())];
    if let Ok(real) = fs::canonicalize(cwd) {
        let real = real.to_string_lossy().trim_start_matches(r"\\?\").to_string();
        wanted.push(share::project_dir_name(&real));
    }
    if let Some(pwd) = std::env::var_os("PWD") {
        if fs::canonicalize(&pwd).ok() == fs::canonicalize(cwd).ok() {
            wanted.push(share::project_dir_name(&pwd.to_string_lossy()));
        }
    }
    // Claude Code may write the drive letter in either case ("C--" or "c--").
    let dirs: Vec<PathBuf> = fs::read_dir(projects)
        .ok()?
        .flatten()
        .filter(|d| wanted.iter().any(|w| d.file_name().to_string_lossy().eq_ignore_ascii_case(w)))
        .map(|d| d.path())
        .collect();
    let newest = dirs
        .iter()
        .flat_map(|d| fs::read_dir(d).into_iter().flatten().flatten())
        .filter(|f| f.path().extension().and_then(|e| e.to_str()) == Some("jsonl"))
        .filter_map(|f| Some((f.metadata().ok()?.modified().ok()?, f.path())))
        .max_by_key(|(t, _)| *t)?;
    let meta = fs::metadata(&newest.1).ok()?;
    let ms = newest.0.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64;
    sessions::parse(&newest.1, ms, meta.len())
}

/// The conversation as "User:" / "Claude:" turns, without tool calls or their output.
fn turns(path: &Path) -> Vec<(&'static str, String)> {
    let Ok(text) = fs::read_to_string(path) else { return vec![] };
    let mut out = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        match v.get("type").and_then(Value::as_str) {
            Some("user") => {
                if let Some(t) = sessions::human_text(&v) {
                    out.push(("User", t));
                }
            }
            Some("assistant") => {
                let parts = v.pointer("/message/content").and_then(Value::as_array);
                let t: String = parts
                    .into_iter()
                    .flatten()
                    .filter(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n");
                if !t.trim().is_empty() {
                    out.push(("Claude", t.trim().to_string()));
                }
            }
            _ => {}
        }
    }
    out
}

fn read(s: &Session, query: Option<&str>, budget: usize) -> Result<String, String> {
    let all = turns(Path::new(&s.path));
    let header = format!(
        "{}\nid: {} · folder: {} · updated: {} · {} messages\n",
        s.title,
        s.id,
        s.cwd.as_deref().unwrap_or("?"),
        sessions::date(s.mtime_ms),
        all.len()
    );
    // Which turns to show: matches plus the reply after each, or the most recent ones.
    let picked: Vec<usize> = match query {
        Some(q) => {
            let terms: Vec<String> = q.to_lowercase().split_whitespace().map(str::to_string).collect();
            let mut idx: Vec<usize> = Vec::new();
            for (i, (who, t)) in all.iter().enumerate() {
                let lower = t.to_lowercase();
                if terms.iter().all(|w| lower.contains(w.as_str())) {
                    // Keep each match with its pair: a question with its answer, an answer with its question.
                    if *who == "User" {
                        idx.extend([i, i + 1].into_iter().filter(|&j| j < all.len()));
                    } else {
                        idx.extend([i.saturating_sub(1), i]);
                    }
                }
            }
            idx.sort_unstable();
            idx.dedup();
            if idx.is_empty() {
                return Ok(format!("{}\nNo messages contain \"{}\".", header, q));
            }
            idx
        }
        None => (0..all.len()).collect(),
    };

    // Fill the budget from the end (the latest decisions matter most), each turn capped.
    let per_turn = (budget / 4).max(800);
    let mut used = header.len();
    let mut chosen: Vec<String> = Vec::new();
    for &i in picked.iter().rev() {
        let (who, t) = &all[i];
        let t = crate::cli::cut(t, per_turn);
        let block = format!("[{}] {}: {}\n", i + 1, who, t);
        if used + block.len() > budget && !chosen.is_empty() {
            break;
        }
        used += block.len();
        chosen.push(block);
    }
    let skipped = picked.len() - chosen.len();
    chosen.reverse();
    let note = if skipped > 0 { format!("({} earlier messages left out; ask with a query to find them)\n", skipped) } else { String::new() };
    Ok(format!("{}{}\n{}", header, note, chosen.concat()))
}

fn unique(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    (2..).map(|n| path.with_file_name(format!("{}-{}.{}", stem, n, ext))).find(|p| !p.exists()).expect("some free name")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speaks_the_protocol() {
        let init = handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-03-26"}})).unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert!(handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
        let list = handle(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
        let names: Vec<&str> = list["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"read_session") && names.contains(&"share_session"));
        let unknown = handle(&json!({"jsonrpc": "2.0", "id": 3, "method": "nope"})).unwrap();
        assert_eq!(unknown["error"]["code"], -32601);
        let bad_tool = handle(&json!({"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "nope"}})).unwrap();
        assert_eq!(bad_tool["result"]["isError"], true);
    }

    #[test]
    fn finds_the_current_session_and_reads_it() {
        let base = std::env::temp_dir().join(format!("cw-mcp-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let cwd = base.join("my-proj");
        fs::create_dir_all(&cwd).unwrap();
        let dir = base.join("projects").join(share::project_dir_name(&cwd.to_string_lossy()));
        fs::create_dir_all(&dir).unwrap();
        let write = |id: &str, lines: &[Value]| {
            fs::write(dir.join(format!("{}.jsonl", id)), lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
        };
        let user = |t: &str| json!({"type": "user", "cwd": cwd.to_string_lossy(), "entrypoint": "cli", "message": {"content": t}});
        let claude = |t: &str| json!({"type": "assistant", "message": {"content": [{"type": "text", "text": t}, {"type": "tool_use", "name": "Bash"}]}});
        write("aaaaaaaa-0000-4000-8000-000000000001", &[user("old one"), claude("ok")]);
        std::thread::sleep(std::time::Duration::from_millis(30));
        write(
            "bbbbbbbb-0000-4000-8000-000000000002",
            &[user("set up the release train"), claude("We cut every Thursday at 15:00."), user("and hotfixes?"), claude("From wms/main.")],
        );

        let me = current_in(&base.join("projects"), &cwd).unwrap();
        assert!(me.id.starts_with("bbbbbbbb"));

        let all = read(&me, None, 12_000).unwrap();
        assert!(all.contains("User: set up the release train") && all.contains("Claude: From wms/main."));
        let hit = read(&me, Some("thursday"), 12_000).unwrap();
        assert!(hit.contains("Thursday") && !hit.contains("hotfixes"), "{}", hit);
    }
}
