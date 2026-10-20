//! Reads Claude Code transcripts (`~/.claude/projects/*/*.jsonl`) into a session index.
//! The index is cached on disk, so opening the popup only re-reads files that changed.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use chrono::TimeZone;
use serde_json::Value;

use crate::paths;

#[derive(Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    pub path: String,
    pub cwd: Option<String>,
    pub title: String,
    pub first_prompt: Option<String>,
    pub last_prompt: Option<String>,
    pub origin: String,
    pub mtime_ms: u64,
    pub size: u64,
}

impl Session {
    /// Folder name, or "repo · worktree" for Claude Code worktrees.
    pub fn project(&self) -> String {
        let Some(cwd) = &self.cwd else { return "?".into() };
        let norm = cwd.trim_end_matches(['/', '\\']).replace('\\', "/");
        let last = |s: &str| s.rsplit('/').next().unwrap_or(s).to_string();
        match norm.find("/.claude/worktrees/") {
            Some(i) if i > 0 => format!("{} · {}", last(&norm[..i]), last(&norm)),
            _ => last(&norm),
        }
    }

    pub fn search_text(&self) -> String {
        [Some(&self.title), self.first_prompt.as_ref(), self.last_prompt.as_ref(), self.cwd.as_ref(), Some(&self.id), Some(&self.origin)]
            .into_iter()
            .flatten()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .to_lowercase()
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Cache {
    version: u32,
    sessions: Vec<Session>,
    /// "path|mtime|size" of files with no human prompt, so they aren't re-read every time.
    empty: Vec<String>,
}

const CACHE_VERSION: u32 = 1;
static LOCK: Mutex<()> = Mutex::new(());

fn cache_file() -> std::path::PathBuf {
    paths::data_dir().join("index.json")
}

fn read_cache() -> Cache {
    fs::read_to_string(cache_file())
        .ok()
        .and_then(|t| serde_json::from_str::<Cache>(&t).ok())
        .filter(|c| c.version == CACHE_VERSION)
        .unwrap_or_default()
}

/// What the cache had last time, without touching the transcripts. Instant.
pub fn load_cached() -> Vec<Session> {
    // The tray may be replacing the file right now; one short retry covers it.
    let first = read_cache().sessions;
    if !first.is_empty() || !cache_file().exists() {
        return first;
    }
    std::thread::sleep(std::time::Duration::from_millis(60));
    read_cache().sessions
}

/// Refreshes the index: reuses unchanged entries and parses only new or modified files.
pub fn load() -> Vec<Session> {
    let _guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let cache = read_cache();
    let known: HashMap<String, Session> = cache.sessions.into_iter().map(|s| (s.path.clone(), s)).collect();
    let was_empty: HashSet<String> = cache.empty.into_iter().collect();

    let mut sessions = Vec::new();
    let mut empty = Vec::new();
    let Ok(dirs) = fs::read_dir(paths::claude_projects()) else { return sessions };

    for dir in dirs.flatten() {
        let Ok(files) = fs::read_dir(dir.path()) else { continue };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Ok(meta) = file.metadata() else { continue };
            if !meta.is_file() {
                continue;
            }
            let mtime_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let size = meta.len();
            let path_str = path.to_string_lossy().to_string();

            if let Some(s) = known.get(&path_str) {
                if s.mtime_ms == mtime_ms && s.size == size {
                    sessions.push(s.clone());
                    continue;
                }
            }
            let key = format!("{}|{}|{}", path_str, mtime_ms, size);
            if was_empty.contains(&key) {
                empty.push(key);
                continue;
            }
            match parse(&path, mtime_ms, size) {
                Some(s) => sessions.push(s),
                None => empty.push(key),
            }
        }
    }

    sessions.sort_by(|a, b| b.mtime_ms.cmp(&a.mtime_ms));
    let cache = Cache { version: CACHE_VERSION, sessions: sessions.clone(), empty };
    // Write-then-rename: the tray and the popup may refresh at the same time.
    let tmp = cache_file().with_extension(format!("{}.tmp", std::process::id()));
    if fs::write(&tmp, serde_json::to_vec(&cache).unwrap_or_default()).is_ok() {
        let _ = fs::rename(&tmp, cache_file());
    }
    sessions
}

/// A session by ID, or by an unambiguous prefix of it.
pub fn find(all: &[Session], id: &str) -> Result<Session, String> {
    if let Some(s) = all.iter().find(|s| s.id == id) {
        return Ok(s.clone());
    }
    let matches: Vec<&Session> = all.iter().filter(|s| s.id.starts_with(id)).collect();
    match matches.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!("no session starts with {}", id)),
        many => Err(format!("{} sessions start with {}; use more characters", many.len(), id)),
    }
}

pub fn parse(path: &Path, mtime_ms: u64, size: u64) -> Option<Session> {
    let mut s = Session {
        id: path.file_stem()?.to_string_lossy().to_string(),
        path: path.to_string_lossy().to_string(),
        cwd: None,
        title: String::new(),
        first_prompt: None,
        last_prompt: None,
        origin: String::new(),
        mtime_ms,
        size,
    };
    let mut origin = None;
    read_head(path, &mut s, &mut origin);
    let title = read_tail(path, &mut s);

    // Sessions without a single human message (only snapshots, etc.) are noise.
    let title = title.or_else(|| s.first_prompt.clone())?;
    s.title = title;
    s.origin = origin.unwrap_or_else(|| "?".into());
    Some(s)
}

const MAX_LINE: usize = 300_000;

fn read_head(path: &Path, s: &mut Session, origin: &mut Option<String>) {
    let Ok(file) = File::open(path) else { return };
    let mut reader = BufReader::new(file);
    let mut buf = Vec::new();
    for _ in 0..400 {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if buf.len() > MAX_LINE {
            continue;
        }
        let line = String::from_utf8_lossy(&buf);
        let is_user = line.contains("\"type\":\"user\"");
        if !is_user && (s.cwd.is_some() || !line.contains("\"cwd\"")) {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        if s.cwd.is_none() {
            s.cwd = str_of(&v, "cwd");
        }
        if origin.is_none() {
            *origin = str_of(&v, "entrypoint").map(|e| origin_name(&e));
        }
        if is_user && s.first_prompt.is_none() {
            s.first_prompt = human_text(&v);
            if s.first_prompt.is_some() && s.cwd.is_some() {
                return;
            }
        }
    }
}

/// The title and last prompt get re-appended at the end of the file, so reading the tail is enough.
fn read_tail(path: &Path, s: &mut Session) -> Option<String> {
    const WINDOW: u64 = 512 * 1024;
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(WINDOW);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let mut text = String::from_utf8_lossy(&bytes).to_string();
    if start > 0 {
        text = text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default();
    }

    let (mut custom, mut ai, mut summary) = (None, None, None);
    for line in text.lines().rev() {
        if line.is_empty() || line.len() > MAX_LINE {
            continue;
        }
        let parsed = || serde_json::from_str::<Value>(line).ok();
        if custom.is_none() && line.contains("\"customTitle\"") {
            custom = parsed().and_then(|v| str_of(&v, "customTitle"));
        } else if ai.is_none() && line.contains("\"aiTitle\"") {
            ai = parsed().and_then(|v| str_of(&v, "aiTitle"));
        } else if summary.is_none() && line.contains("\"type\":\"summary\"") {
            summary = parsed().and_then(|v| str_of(&v, "summary"));
        } else if s.last_prompt.is_none() && line.contains("\"lastPrompt\"") {
            s.last_prompt = parsed().and_then(|v| str_of(&v, "lastPrompt")).and_then(|t| clean(&t));
        } else if s.last_prompt.is_none() && line.contains("\"type\":\"user\"") {
            s.last_prompt = parsed().and_then(|v| human_text(&v));
        }
    }
    custom.or(ai).or(summary).and_then(|t| clean(&t))
}

fn str_of(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::to_string)
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Text typed by a person, or None if the line is a tool_result, meta entry, reminder, etc.
pub fn human_text(v: &Value) -> Option<String> {
    if flag(v, "isMeta") || flag(v, "isCompactSummary") || flag(v, "isSidechain") {
        return None;
    }
    let content = v.get("message")?.get("content")?;
    let text = match content {
        Value::String(t) => t.clone(),
        Value::Array(parts) => {
            if parts.iter().any(|p| p.get("type").and_then(Value::as_str) == Some("tool_result")) {
                return None;
            }
            parts
                .iter()
                .find(|p| p.get("type").and_then(Value::as_str) == Some("text"))
                .and_then(|p| p.get("text")?.as_str().map(str::to_string))?
        }
        _ => return None,
    };
    let text = text.trim();
    if text.contains("<command-name>") {
        let name = between(text, "<command-name>", "</command-name>")?;
        let args = between(text, "<command-args>", "</command-args>").unwrap_or_default();
        return clean(&format!("{} {}", name, args));
    }
    if text.starts_with('<') || text.starts_with("Caveat:") || text.starts_with("[Request interrupted") {
        return None;
    }
    clean(text)
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    let end = text[start..].find(close)? + start;
    Some(&text[start..end])
}

pub fn clean(t: &str) -> Option<String> {
    let collapsed = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() > 300 {
        return Some(collapsed.chars().take(300).collect::<String>() + "…");
    }
    Some(collapsed)
}

fn origin_name(entry: &str) -> String {
    match entry {
        "claude-desktop" => "App".into(),
        "claude-vscode" => "VS Code".into(),
        "cli" => "CLI".into(),
        e if e.starts_with("sdk") => "SDK".into(),
        e => e.into(),
    }
}

// ---- time ------------------------------------------------------------------

fn local(ms: u64) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::Local.timestamp_millis_opt(ms as i64).single()
}

pub fn date(ms: u64) -> String {
    local(ms).map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

pub fn when(ms: u64) -> String {
    let Some(t) = local(ms) else { return String::new() };
    let now = chrono::Local::now();
    let mins = (now - t).num_minutes();
    if mins < 1 {
        "just now".into()
    } else if mins < 60 {
        format!("{} min ago", mins)
    } else if t.date_naive() == now.date_naive() {
        t.format("today %H:%M").to_string()
    } else if Some(t.date_naive()) == now.date_naive().pred_opt() {
        t.format("yesterday %H:%M").to_string()
    } else if (now - t).num_days() < 7 {
        t.format("%a %H:%M").to_string()
    } else if t.format("%Y").to_string() == now.format("%Y").to_string() {
        t.format("%b %-d").to_string()
    } else {
        t.format("%Y-%m-%d").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn human_text_skips_tool_results_and_meta() {
        assert_eq!(human_text(&json!({"message": {"content": "  hola   mundo "}})).as_deref(), Some("hola mundo"));
        assert_eq!(human_text(&json!({"isMeta": true, "message": {"content": "x"}})), None);
        assert_eq!(human_text(&json!({"message": {"content": [{"type": "tool_result"}]}})), None);
        assert_eq!(human_text(&json!({"message": {"content": "<system-reminder>x"}})), None);
        assert_eq!(
            human_text(&json!({"message": {"content": "<command-name>/card</command-name><command-args>WMS-1</command-args>"}})).as_deref(),
            Some("/card WMS-1")
        );
    }

    #[test]
    fn find_by_prefix_and_ambiguity() {
        let mut a = parse_fixture("find-a");
        a.id = "abc111".into();
        let mut b = a.clone();
        b.id = "abc222".into();
        let all = [a, b];
        assert_eq!(find(&all, "abc1").unwrap().id, "abc111");
        assert_eq!(find(&all, "abc222").unwrap().id, "abc222");
        assert!(find(&all, "abc").err().unwrap().contains("2 sessions start with abc"));
        assert!(find(&all, "zzz").is_err());
    }

    #[test]
    fn project_names_worktrees() {
        let mut s = parse_fixture("project");
        s.cwd = Some(r"C:\code\repo\.claude\worktrees\brave-x".into());
        assert_eq!(s.project(), "repo · brave-x");
        s.cwd = Some("/home/me/code/repo".into());
        assert_eq!(s.project(), "repo");
    }

    #[test]
    fn parses_a_transcript() {
        let s = parse_fixture("parse");
        assert_eq!(s.title, "Mi título");
        assert_eq!(s.first_prompt.as_deref(), Some("primer"));
        assert_eq!(s.last_prompt.as_deref(), Some("segundo"));
        assert_eq!(s.origin, "CLI");
        assert_eq!(s.cwd.as_deref(), Some("/tmp/x"));
    }

    fn parse_fixture(name: &str) -> Session {
        let dir = std::env::temp_dir().join(format!("cw-test-{}-{}", std::process::id(), name));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("abc.jsonl");
        let lines = [
            json!({"type": "user", "cwd": "/tmp/x", "entrypoint": "cli", "message": {"content": "primer"}}),
            json!({"type": "assistant", "message": {"content": "ok"}}),
            json!({"type": "user", "message": {"content": "segundo"}}),
            json!({"type": "custom-title", "customTitle": "Mi título"}),
        ];
        fs::write(&path, lines.iter().map(|l| l.to_string()).collect::<Vec<_>>().join("\n")).unwrap();
        parse(&path, 0, 0).unwrap()
    }
}
