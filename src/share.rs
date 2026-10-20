//! Sharing a session as a `.warden` file: export (with secret redaction) and import.
//!
//! A `.warden` file is a zip:
//!   manifest.json             what it is, who sent it, where it came from
//!   README.txt                how to open it, with or without Session Warden
//!   session/<id>.jsonl        the transcript
//!   session/<id>/...          its subagents and tool results, when there are any

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zip::write::SimpleFileOptions;

use crate::paths;
use crate::sessions::Session;

pub const EXTENSION: &str = "warden";
const FORMAT: &str = "warden-session";
/// Files shared before the rename to Session Warden.
const LEGACY_FORMATS: &[&str] = &["claude-warden-session"];

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub format: String,
    pub version: u32,
    pub id: String,
    pub title: String,
    pub cwd: Option<String>,
    pub origin: String,
    pub exported_at: String,
    pub exported_by: String,
    pub redacted: usize,
    pub messages: usize,
}

/// A `.warden` file, read into memory.
pub struct Bundle {
    pub manifest: Manifest,
    /// (path relative to the session's project folder, contents)
    files: Vec<(String, Vec<u8>)>,
}

impl Bundle {
    pub fn size(&self) -> usize {
        self.files.iter().map(|(_, d)| d.len()).sum()
    }
}

// ---- secrets ----------------------------------------------------------------

/// Patterns for things that look like credentials. Each replaces only the secret part, with
/// text that keeps the JSON valid (no quotes or backslashes).
fn patterns() -> &'static [(Regex, &'static str)] {
    static P: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    P.get_or_init(|| {
        [
            // Private keys, whole block (inside a JSON string, newlines are literal \n).
            (r"-----BEGIN [A-Z ]*PRIVATE KEY-----.*?-----END [A-Z ]*PRIVATE KEY-----", "[REDACTED PRIVATE KEY]"),
            (r"\bAKIA[0-9A-Z]{16}\b", "[REDACTED]"),
            (r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{36,}\b", "[REDACTED]"),
            (r"\bgithub_pat_[A-Za-z0-9_]{40,}\b", "[REDACTED]"),
            (r"\bxox[abprs]-[A-Za-z0-9-]{10,}", "[REDACTED]"),
            (r"\bsk-ant-[A-Za-z0-9_-]{20,}", "[REDACTED]"),
            (r"\bsk-(?:proj-)?[A-Za-z0-9_-]{32,}", "[REDACTED]"),
            (r"\bAIza[0-9A-Za-z_-]{35}\b", "[REDACTED]"),
            (r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}", "[REDACTED JWT]"),
            // user:password@host in connection strings: keep the user and host.
            (r"([a-zA-Z][a-zA-Z0-9+.-]*://[^:\s/@\x22\\]+:)[^@\s\x22\\]{3,}(@)", "${1}[REDACTED]${2}"),
            // password=..., "token": "...", API_KEY: ... The value can't start with "[": an earlier
            // rule may have redacted it already, and it would count twice.
            (
                r#"(?i)((?:password|passwd|pwd|secret|api[_-]?key|access[_-]?key|auth[_-]?token|token)(?:\\"|")?\s*[:=]\s*(?:\\"|")?)[^\s"\\,;\[][^\s"\\,;]{5,}"#,
                "${1}[REDACTED]",
            ),
        ]
        .into_iter()
        .map(|(re, with)| (Regex::new(re).expect("valid pattern"), with))
        .collect()
    })
}

/// Replaces what looks like secrets. Returns the new text and how many were found.
pub fn redact(text: &str) -> (String, usize) {
    let mut out = text.to_string();
    let mut found = 0;
    for (re, with) in patterns() {
        let n = re.find_iter(&out).count();
        if n > 0 {
            found += n;
            out = re.replace_all(&out, *with).into_owned();
        }
    }
    (out, found)
}

// ---- export -----------------------------------------------------------------

/// The transcript plus everything under `<id>/`, as (relative path, absolute path).
fn session_files(s: &Session) -> Vec<(String, PathBuf)> {
    let main = PathBuf::from(&s.path);
    let mut out = vec![(format!("{}.jsonl", s.id), main.clone())];
    let dir = main.with_extension("");
    let mut stack = vec![dir.clone()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Ok(rel) = p.strip_prefix(&dir) {
                let rel = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
                out.push((format!("{}/{}", s.id, rel), p));
            }
        }
    }
    out
}

fn is_text(rel: &str) -> bool {
    [".jsonl", ".json", ".txt", ".md", ".log"].iter().any(|ext| rel.ends_with(ext))
}

/// How many things look like secrets, and the total size, before exporting.
pub fn scan(s: &Session) -> (usize, u64) {
    let mut found = 0;
    let mut size = 0;
    for (rel, abs) in session_files(s) {
        let Ok(data) = fs::read(&abs) else { continue };
        size += data.len() as u64;
        if is_text(&rel) {
            found += redact(&String::from_utf8_lossy(&data)).1;
        }
    }
    (found, size)
}

pub fn file_name(s: &Session) -> String {
    let slug: String = s
        .title
        .chars()
        .map(|c| if c.is_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|p| !p.is_empty())
        .take(8)
        .collect::<Vec<_>>()
        .join("-");
    let slug = if slug.is_empty() { s.id[..8].to_string() } else { slug.chars().take(60).collect() };
    format!("{}.{}", slug, EXTENSION)
}

/// Writes the session to `dest` as a `.warden` file.
pub fn export(s: &Session, dest: &Path, redact_secrets: bool) -> Result<Manifest, String> {
    let mut files = Vec::new();
    let mut redacted = 0;
    let mut messages = 0;
    for (rel, abs) in session_files(s) {
        let data = fs::read(&abs).map_err(|e| format!("{}: {}", abs.display(), e))?;
        let data = if redact_secrets && is_text(&rel) {
            let (text, n) = redact(&String::from_utf8_lossy(&data));
            redacted += n;
            text.into_bytes()
        } else {
            data
        };
        if rel == format!("{}.jsonl", s.id) {
            messages = count_messages(&data);
        }
        files.push((rel, data));
    }

    let manifest = Manifest {
        format: FORMAT.into(),
        version: 1,
        id: s.id.clone(),
        title: s.title.clone(),
        cwd: s.cwd.clone(),
        origin: s.origin.clone(),
        exported_at: chrono::Local::now().to_rfc3339(),
        exported_by: who(),
        redacted,
        messages,
    };

    if let Some(dir) = dest.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let file = File::create(dest).map_err(|e| format!("{}: {}", dest.display(), e))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let mut put = |name: &str, data: &[u8]| -> Result<(), String> {
        zip.start_file(name, opts).map_err(|e| e.to_string())?;
        zip.write_all(data).map_err(|e| e.to_string())
    };
    put("manifest.json", &serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?)?;
    put("README.txt", readme(&manifest).as_bytes())?;
    for (rel, data) in &files {
        put(&format!("session/{}", rel), data)?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    Ok(manifest)
}

fn count_messages(jsonl: &[u8]) -> usize {
    String::from_utf8_lossy(jsonl)
        .lines()
        .filter(|l| l.contains("\"type\":\"user\"") || l.contains("\"type\":\"assistant\""))
        .count()
}

fn who() -> String {
    let user = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
    let host = gethostname::gethostname().to_string_lossy().to_string();
    if user.is_empty() { host } else { format!("{} on {}", user, host) }
}

fn readme(m: &Manifest) -> String {
    format!(
        "A Claude Code session shared with Session Warden.\n\n\
         \"{title}\"\n\
         Sent by {by} on {at}.\n\n\
         To open it: double-click this file with Session Warden installed, pick the folder to\n\
         continue in, and choose \"Import and resume\".\n\n\
         Without Session Warden: unzip it, copy session/{id}.jsonl (and the session/{id} folder,\n\
         if there is one) into ~/.claude/projects/<folder>/, where <folder> is the path of\n\
         your project with every character that isn't a letter or digit replaced by \"-\".\n\
         Then, in that project: claude --resume {id}\n",
        title = m.title,
        by = m.exported_by,
        at = m.exported_at,
        id = m.id
    )
}

// ---- import -----------------------------------------------------------------

pub fn read(path: &Path) -> Result<Bundle, String> {
    let file = File::open(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|_| "Not a .warden file (it isn't a zip)".to_string())?;
    let mut manifest: Option<Manifest> = None;
    let mut files = Vec::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let mut data = Vec::new();
        entry.read_to_end(&mut data).map_err(|e| e.to_string())?;
        if name == "manifest.json" {
            manifest = Some(serde_json::from_slice(&data).map_err(|e| format!("manifest.json: {}", e))?);
        } else if let Some(rel) = name.strip_prefix("session/") {
            // Never write outside the session's folder, whatever the zip says.
            if rel.split('/').any(|p| p == ".." || p.is_empty()) || rel.contains('\\') || rel.contains(':') {
                return Err(format!("Refusing a suspicious path in the file: {}", name));
            }
            files.push((rel.to_string(), data));
        }
    }
    let manifest = manifest.ok_or("Not a .warden file (no manifest.json)")?;
    if manifest.format != FORMAT && !LEGACY_FORMATS.contains(&manifest.format.as_str()) {
        return Err("Not a .warden session file".into());
    }
    if !is_session_id(&manifest.id) {
        return Err("The file has an invalid session ID".into());
    }
    let main = format!("{}.jsonl", manifest.id);
    if !files.iter().any(|(r, _)| *r == main) {
        return Err("The file doesn't contain the transcript".into());
    }
    if let Some((bad, _)) = files.iter().find(|(r, _)| *r != main && !r.starts_with(&format!("{}/", manifest.id))) {
        return Err(format!("Unexpected file in the session: {}", bad));
    }
    Ok(Bundle { manifest, files })
}

fn is_session_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// How Claude Code names a project's folder under ~/.claude/projects: every character that
/// isn't an ASCII letter or digit becomes "-".
pub fn project_dir_name(cwd: &str) -> String {
    cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
}

/// The folder under ~/.claude/projects for `cwd`: an existing one if a local session already
/// lives there (it may differ in case, e.g. "c:" from VS Code), otherwise the computed name.
fn project_dir(cwd: &str, known: &[Session]) -> PathBuf {
    let same = |a: &str, b: &str| {
        let norm = |s: &str| s.trim_end_matches(['/', '\\']).to_string();
        if cfg!(windows) { norm(a).eq_ignore_ascii_case(&norm(b)) } else { norm(a) == norm(b) }
    };
    known
        .iter()
        .find(|s| s.cwd.as_deref().map_or(false, |c| same(c, cwd)))
        .and_then(|s| Path::new(&s.path).parent().map(Path::to_path_buf))
        .unwrap_or_else(|| paths::claude_projects().join(project_dir_name(cwd)))
}

/// A local folder to suggest: the original one if it exists here, else one of your projects
/// with the same name, else nothing (the user picks).
pub fn suggest_cwd(m: &Manifest, known: &[Session]) -> Option<String> {
    let original = m.cwd.as_deref()?;
    if Path::new(original).is_dir() {
        return Some(original.to_string());
    }
    let name = original.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next()?.to_lowercase();
    known
        .iter()
        .filter_map(|s| s.cwd.as_deref())
        .find(|c| c.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().map(str::to_lowercase).as_deref() == Some(name.as_str()) && Path::new(c).is_dir())
        .map(str::to_string)
}

/// Whether this session is already on this computer.
pub fn already_imported(b: &Bundle, known: &[Session]) -> Option<Session> {
    known.iter().find(|s| s.id == b.manifest.id).cloned()
}

/// Writes the session under ~/.claude/projects for `cwd`, pointing its `cwd` fields at the new
/// folder, so `claude --resume` finds it there. Returns the session as it now exists locally.
pub fn import(b: &Bundle, cwd: &str, known: &[Session]) -> Result<Session, String> {
    if !Path::new(cwd).is_dir() {
        return Err(format!("The folder doesn't exist: {}", cwd));
    }
    let dir = project_dir(cwd, known);
    // Replacing: remove the old copy wherever it was, so there's only one.
    if let Some(old) = already_imported(b, known) {
        let _ = fs::remove_file(&old.path);
        let _ = fs::remove_dir_all(Path::new(&old.path).with_extension(""));
    }
    for (rel, data) in &b.files {
        let out = rel.split('/').fold(dir.clone(), |p, part| p.join(part));
        let data = if rel.ends_with(".jsonl") { retarget(data, cwd) } else { data.clone() };
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::write(&out, data).map_err(|e| format!("{}: {}", out.display(), e))?;
    }
    let main = dir.join(format!("{}.jsonl", b.manifest.id));
    let meta = fs::metadata(&main).map_err(|e| e.to_string())?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    crate::sessions::parse(&main, mtime, meta.len()).ok_or_else(|| "The imported transcript has no messages".into())
}

/// Points every `cwd` in the transcript at the recipient's folder. Other lines stay byte-for-byte.
fn retarget(jsonl: &[u8], cwd: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(jsonl);
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let nl = &line[body.len()..];
        if body.contains("\"cwd\"") {
            if let Ok(mut v) = serde_json::from_str::<Value>(body) {
                if let Some(obj) = v.as_object_mut() {
                    if obj.contains_key("cwd") {
                        obj.insert("cwd".into(), Value::String(cwd.to_string()));
                        out.push_str(&v.to_string());
                        out.push_str(nl);
                        continue;
                    }
                }
            }
        }
        out.push_str(line);
    }
    out.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_common_secrets_and_keeps_json_valid() {
        let line = serde_json::json!({
            "out": "AKIAABCDEFGHIJKLMNOP and ghp_abcdefghijklmnopqrstuvwxyz0123456789 \
                    postgres://app:s3cr3tpass@db:5432/x password=hunter22 \
                    -----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----",
            "env": "API_KEY: \"abcd1234efgh\""
        })
        .to_string();
        let (out, n) = redact(&line);
        assert!(n >= 5, "found {} in {}", n, out);
        for secret in ["AKIAABCDEFGHIJKLMNOP", "ghp_abcdef", "s3cr3tpass", "hunter22", "MIIabc", "abcd1234efgh"] {
            assert!(!out.contains(secret), "{} survived: {}", secret, out);
        }
        assert!(out.contains("postgres://app:[REDACTED]@db"));
        serde_json::from_str::<Value>(&out).expect("still valid JSON");
    }

    #[test]
    fn a_secret_caught_by_two_rules_counts_once() {
        let (out, n) = redact("export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789");
        assert_eq!((out.as_str(), n), ("export GITHUB_TOKEN=[REDACTED]", 1));
    }

    #[test]
    fn leaves_normal_text_alone() {
        let text = r#"{"message":"the token budget is fine; set password policy in settings"}"#;
        assert_eq!(redact(text), (text.to_string(), 0));
    }

    #[test]
    fn project_folder_names_match_claude_code() {
        assert_eq!(project_dir_name(r"C:\Users\me\code\my.app"), "C--Users-me-code-my-app");
        assert_eq!(project_dir_name("/home/me/repo/.claude/worktrees/x"), "-home-me-repo--claude-worktrees-x");
    }

    #[test]
    fn retarget_rewrites_only_cwd() {
        let input = "{\"type\":\"user\",\"cwd\":\"/old\",\"z\":1}\r\n{\"type\":\"assistant\",\"x\":\"cwd\"}\n";
        let out = String::from_utf8(retarget(input.as_bytes(), "/new")).unwrap();
        assert_eq!(out, "{\"type\":\"user\",\"cwd\":\"/new\",\"z\":1}\r\n{\"type\":\"assistant\",\"x\":\"cwd\"}\n");
    }

    #[test]
    fn export_then_import_round_trip() {
        let base = std::env::temp_dir().join(format!("cw-share-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let id = "11111111-2222-4333-8444-555555555555";
        let proj = base.join("projects").join("src-proj");
        fs::create_dir_all(proj.join(id).join("subagents")).unwrap();
        let lines = [
            serde_json::json!({"type": "user", "cwd": "/somewhere/else/proj", "entrypoint": "cli", "message": {"content": "deploy with token=abcdef123456"}}),
            serde_json::json!({"type": "custom-title", "customTitle": "Shared one"}),
        ];
        fs::write(proj.join(format!("{}.jsonl", id)), lines.iter().map(|l| l.to_string() + "\n").collect::<String>()).unwrap();
        fs::write(proj.join(id).join("subagents").join("a.jsonl"), "{\"x\":1}\n").unwrap();
        let s = crate::sessions::parse(&proj.join(format!("{}.jsonl", id)), 0, 0).unwrap();

        assert_eq!(scan(&s).0, 1);
        let file = base.join("out").join(file_name(&s));
        assert!(file.to_string_lossy().ends_with("shared-one.warden"));
        let m = export(&s, &file, true).unwrap();
        assert_eq!((m.redacted, m.messages), (1, 1));

        let b = read(&file).unwrap();
        assert_eq!(b.manifest.title, "Shared one");
        let target = base.join("here");
        fs::create_dir_all(&target).unwrap();
        // Import into a fake projects folder by pretending a local session already lives in `target`.
        let local_proj = base.join("claude").join("local-proj");
        fs::create_dir_all(&local_proj).unwrap();
        let mut known = s.clone();
        known.id = "other".into();
        known.cwd = Some(target.to_string_lossy().to_string());
        known.path = local_proj.join("other.jsonl").to_string_lossy().to_string();

        let imported = import(&b, &target.to_string_lossy(), &[known]).unwrap();
        assert_eq!(imported.cwd.as_deref(), Some(target.to_string_lossy().as_ref()));
        assert!(imported.path.starts_with(local_proj.to_string_lossy().as_ref()));
        assert!(local_proj.join(id).join("subagents").join("a.jsonl").exists());
        let text = fs::read_to_string(&imported.path).unwrap();
        assert!(text.contains("[REDACTED]") && !text.contains("abcdef123456"));
    }

    #[test]
    fn opens_files_shared_before_the_rename() {
        let base = std::env::temp_dir().join(format!("cw-legacy-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let file = base.join("old.warden");
        let id = "66666666-6666-4666-8666-666666666666";
        let mut zip = zip::ZipWriter::new(File::create(&file).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("manifest.json", opts).unwrap();
        zip.write_all(format!(r#"{{"format":"claude-warden-session","version":1,"id":"{}","title":"old","cwd":null,"origin":"CLI","exportedAt":"","exportedBy":"","redacted":0,"messages":1}}"#, id).as_bytes()).unwrap();
        zip.start_file(format!("session/{}.jsonl", id), opts).unwrap();
        zip.write_all(b"{}\n").unwrap();
        zip.finish().unwrap();
        assert_eq!(read(&file).unwrap().manifest.title, "old");
    }

    #[test]
    fn rejects_paths_that_escape() {
        let base = std::env::temp_dir().join(format!("cw-evil-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let file = base.join("evil.warden");
        let mut zip = zip::ZipWriter::new(File::create(&file).unwrap());
        let opts = SimpleFileOptions::default();
        zip.start_file("manifest.json", opts).unwrap();
        zip.write_all(br#"{"format":"warden-session","version":1,"id":"abc","title":"t","cwd":null,"origin":"CLI","exportedAt":"","exportedBy":"","redacted":0,"messages":0}"#).unwrap();
        zip.start_file("session/../../evil.jsonl", opts).unwrap();
        zip.write_all(b"x").unwrap();
        zip.finish().unwrap();
        assert!(read(&file).is_err());
    }
}
