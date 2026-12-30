//! Incremental backup of Claude Code sessions to a destination you own.
//!
//! Destinations: "git" (commit + push to a repo) or "folder" (just write; point it at a Google
//! Drive, OneDrive or Dropbox folder and let their app upload it).
//!
//! plain      copies files as they are. git already uploads only the deltas.
//! encrypted  AES-256-GCM in 256 KB chunks: a .jsonl only grows at the end, so only its last
//!            chunk gets re-encrypted and uploaded. File names are encrypted too.
//!
//! Each computer writes under its own `device` prefix, so several can share one backup.
//!
//! On-disk format (shared with the original Node script, so existing vaults keep working):
//!   encrypted/<hh>/<name>/<000000..>  = nonce(12) | ciphertext | tag(16), AAD "<name>/<i>"
//!   encrypted/index                    = sealed JSON { name: { rel, size, chunks } }, AAD "index"
//!   <name> = first 32 hex chars of HMAC-SHA256(key, rel);  rel = "[<device>/]<source>/<path>"

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::{BackupConfig, Favorites, SyncList};
use crate::paths::{self, expand, quiet};

const CHUNK: usize = 256 * 1024;
const GITHUB_MAX: u64 = 95 * 1024 * 1024; // GitHub rejects files over 100 MB

/// What was backed up last time, per file. Lives on this computer, never in the backup:
/// in a synced folder it would expose file names in plain text.
#[derive(Default, Serialize, Deserialize)]
struct State {
    mode: Option<String>,
    #[serde(default)]
    files: BTreeMap<String, FileState>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileState {
    mode: String,
    size: u64,
    mtime_ms: f64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    chunks: Vec<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct IndexEntry {
    rel: String,
    size: u64,
    chunks: usize,
}

struct FileRef {
    rel: String,
    abs: PathBuf,
    size: u64,
    mtime_ms: f64,
}

/// Warden's own settings that travel with the sessions, stored as `[<device>/]warden/<file>`.
/// Only these names are ever written back into the config folder.
const SETTINGS: &str = "warden";
const SETTINGS_FILES: [&str; 1] = [Favorites::FILE_NAME];

pub fn run(cfg: &BackupConfig) -> Result<String, String> {
    run_with(cfg, &SyncList::load(), &settings_dir())
}

fn settings_dir() -> PathBuf {
    paths::config_file().parent().map(Path::to_path_buf).unwrap_or_default()
}

/// Copies what's new (skipping sessions excluded from sync) plus Warden's settings from
/// `settings`, then commits and pushes for git. Returns a one-line summary.
pub fn run_with(cfg: &BackupConfig, sync: &SyncList, settings: &Path) -> Result<String, String> {
    let encrypted = match cfg.mode.as_str() {
        "plain" => false,
        "encrypted" => true,
        m => return Err(format!("invalid mode: {} (plain | encrypted)", m)),
    };
    let target = expand(&cfg.target);
    // The tray and the popup are separate processes: one backup at a time per destination.
    let _lock = lock(&target)?;
    if cfg.is_git() {
        ensure_repo(&target)?;
    } else {
        fs::create_dir_all(&target).map_err(|e| format!("{}: {}", target.display(), e))?;
    }

    let mut state = load_state(&target);
    let mut warning = String::new();
    if let Some(prev) = &state.mode {
        if prev != &cfg.mode {
            warning = format!(" (WARNING: switched from {} to {}; what was saved in {} is still there)", prev, cfg.mode, prev);
        }
    }
    let key = if encrypted { Some(read_key(cfg)?) } else { None };
    let mut index = match &key {
        Some(k) => load_index(&target, k)?,
        None => BTreeMap::new(),
    };

    let (mut changed, mut bytes) = (0usize, 0u64);
    // The index is re-sealed (with a fresh nonce) only when an entry really changed; otherwise a
    // touched-but-identical file would produce a commit every run.
    let mut index_dirty = false;
    for f in walk(cfg, sync, settings) {
        let prev = state.files.get(&f.rel).cloned();
        if let Some(p) = &prev {
            if p.mode == cfg.mode && p.size == f.size && p.mtime_ms == f.mtime_ms {
                continue;
            }
        }
        let Ok(data) = fs::read(&f.abs) else { continue }; // locked, or deleted mid-run

        match &key {
            None => {
                if cfg.is_git() && data.len() as u64 > GITHUB_MAX {
                    continue;
                }
                let dest = join_rel(&target.join("plain"), &f.rel);
                if fs::read(&dest).ok().as_deref() == Some(&data[..]) {
                    state.files.insert(f.rel.clone(), FileState { mode: "plain".into(), size: f.size, mtime_ms: f.mtime_ms, chunks: vec![] });
                    continue;
                }
                write_file(&dest, &data)?;
                bytes += match &prev {
                    Some(p) if p.mode == "plain" => (data.len() as u64).saturating_sub(p.size),
                    _ => data.len() as u64,
                };
                state.files.insert(f.rel.clone(), FileState { mode: "plain".into(), size: f.size, mtime_ms: f.mtime_ms, chunks: vec![] });
            }
            Some(k) => {
                let name = name_of(k, &f.rel);
                let dir = target.join("encrypted").join(&name[..2]).join(&name);
                let old: Vec<String> = match &prev {
                    Some(p) if p.mode == "encrypted" => p.chunks.clone(),
                    _ => vec![],
                };
                let count = data.len().div_ceil(CHUNK).max(1);
                let mut hashes = Vec::with_capacity(count);
                let mut wrote = count < old.len();
                for i in 0..count {
                    let part = &data[(i * CHUNK).min(data.len())..((i + 1) * CHUNK).min(data.len())];
                    let h = hex(&Sha256::digest(part));
                    // Unchanged chunk: left alone, so nothing gets uploaded for it. Without local
                    // state (a reinstall, another computer, a deleted data folder) the chunk already
                    // in the backup is the reference: re-encrypting it would give new bytes (a fresh
                    // nonce) and re-upload everything.
                    let unchanged = match old.get(i) {
                        Some(known) => *known == h,
                        None => fs::read(dir.join(chunk_name(i)))
                            .ok()
                            .and_then(|sealed| open(k, &sealed, &format!("{}/{}", name, i)).ok())
                            .map_or(false, |plain| plain == part),
                    };
                    if !unchanged {
                        write_file(&dir.join(chunk_name(i)), &seal(k, part, &format!("{}/{}", name, i))?)?;
                        bytes += part.len() as u64;
                        wrote = true;
                    }
                    hashes.push(h);
                }
                for i in count..old.len() {
                    let _ = fs::remove_file(dir.join(chunk_name(i)));
                }
                let entry = IndexEntry { rel: f.rel.clone(), size: data.len() as u64, chunks: count };
                if index.get(&name) != Some(&entry) {
                    index.insert(name, entry);
                    index_dirty = true;
                    wrote = true;
                }
                state.files.insert(f.rel.clone(), FileState { mode: "encrypted".into(), size: f.size, mtime_ms: f.mtime_ms, chunks: hashes });
                if !wrote {
                    continue; // same content, only the mtime moved
                }
            }
        }
        changed += 1;
    }

    if let Some(k) = &key {
        if index_dirty {
            let json = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
            write_file(&target.join("encrypted").join("index"), &seal(k, &json, "index")?)?;
        }
    }
    state.mode = Some(cfg.mode.clone());
    save_state(&target, &state)?;

    let summary = format!("{} files, {:.1} MB new", changed, bytes as f64 / 1024.0 / 1024.0);
    if !cfg.is_git() {
        return Ok(if changed == 0 { format!("no changes{}", warning) } else { format!("{}{}", summary, warning) });
    }

    git(&target, &["add", "-A"])?;
    if git(&target, &["status", "--porcelain"])?.is_empty() {
        return Ok(format!("no changes{}", warning));
    }
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    git(&target, &["commit", "-q", "-m", &format!("backup {} ({} files)", stamp, changed)])?;

    if remote(cfg).is_none() {
        return Ok(format!("{}; no 'origin' remote, committed locally only{}", summary, warning));
    }
    let branch = git(&target, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let mut push = quiet("git");
    push.args(["push", "-q", "origin", &branch]).current_dir(&target);
    // With ghUser, push with that gh account's token; otherwise git's usual credentials apply.
    if !cfg.gh_user.is_empty() {
        if let Ok(out) = quiet("gh").args(["auth", "token", "--user", &cfg.gh_user]).output() {
            if out.status.success() {
                push.env("GH_TOKEN", String::from_utf8_lossy(&out.stdout).trim());
            }
        }
    }
    let out = push.output().map_err(|e| format!("git push: {}", e))?;
    if !out.status.success() {
        return Err(format!("push failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(format!("{}, pushed{}", summary, warning))
}

// ---- restore ----------------------------------------------------------------

/// A file stored in the backup.
enum Stored {
    Plain { rel: String, path: PathBuf },
    Encrypted { rel: String, name: String, chunks: usize },
}

impl Stored {
    fn rel(&self) -> &str {
        match self {
            Stored::Plain { rel, .. } | Stored::Encrypted { rel, .. } => rel,
        }
    }
}

fn stored_files(cfg: &BackupConfig, key: Option<&[u8; 32]>) -> Result<Vec<Stored>, String> {
    let target = expand(&cfg.target);
    let mut out = Vec::new();
    let plain = target.join("plain");
    if plain.exists() {
        let mut stack = vec![plain.clone()];
        while let Some(dir) = stack.pop() {
            for e in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if let Ok(rel) = p.strip_prefix(&plain) {
                    let rel = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
                    out.push(Stored::Plain { rel, path: p });
                }
            }
        }
    }
    if let Some(k) = key {
        for (name, meta) in load_index(&target, k)? {
            out.push(Stored::Encrypted { rel: meta.rel, name, chunks: meta.chunks });
        }
    }
    Ok(out)
}

fn read_stored(target: &Path, key: Option<&[u8; 32]>, s: &Stored) -> Result<Vec<u8>, String> {
    match s {
        Stored::Plain { path, .. } => fs::read(path).map_err(|e| e.to_string()),
        Stored::Encrypted { rel, name, chunks } => {
            let key = key.ok_or("missing key")?;
            let dir = target.join("encrypted").join(&name[..2]).join(name);
            let mut data = Vec::new();
            for i in 0..*chunks {
                let sealed = fs::read(dir.join(chunk_name(i))).map_err(|e| format!("{}: {}", rel, e))?;
                data.extend(open(key, &sealed, &format!("{}/{}", name, i))?);
            }
            Ok(data)
        }
    }
}

fn key_if_needed(cfg: &BackupConfig) -> Result<Option<[u8; 32]>, String> {
    if expand(&cfg.target).join("encrypted").join("index").exists() {
        read_key(cfg).map(Some)
    } else {
        Ok(None)
    }
}

/// Rebuilds every file in the backup (all devices) under `dest`.
pub fn restore(cfg: &BackupConfig, dest: &Path) -> Result<usize, String> {
    let target = expand(&cfg.target);
    let key = key_if_needed(cfg)?;
    let files = stored_files(cfg, key.as_ref())?;
    for s in &files {
        write_file(&join_rel(dest, s.rel()), &read_stored(&target, key.as_ref(), s)?)?;
    }
    Ok(files.len())
}

/// Puts back this device's files that no longer exist locally (e.g. sessions Claude Code
/// cleaned up), so `claude --resume` finds them again. Never overwrites anything.
pub fn restore_missing(cfg: &BackupConfig) -> Result<usize, String> {
    restore_missing_with(cfg, &settings_dir())
}

fn restore_missing_with(cfg: &BackupConfig, settings: &Path) -> Result<usize, String> {
    let target = expand(&cfg.target);
    let key = key_if_needed(cfg)?;
    let prefix = device_prefix(cfg);
    let mut n = 0;
    for s in stored_files(cfg, key.as_ref())? {
        let Some(rest) = s.rel().strip_prefix(&prefix) else { continue };
        let (source, path) = rest.split_once('/').unwrap_or((rest, ""));
        let local = if source == SETTINGS {
            if !SETTINGS_FILES.contains(&path) {
                continue;
            }
            settings.join(path)
        } else {
            // With an empty prefix, entries of other devices start with their name, not a source: skipped here.
            let Some(src) = cfg.sources.iter().find(|x| x.name == source) else { continue };
            if path.is_empty() { expand(&src.path) } else { join_rel(&expand(&src.path), path) }
        };
        if local.exists() {
            continue;
        }
        write_file(&local, &read_stored(&target, key.as_ref(), &s)?)?;
        n += 1;
    }
    Ok(n)
}

// ---- keys and crypto --------------------------------------------------------

/// Generates a random key at `keyFile`. Never overwrites an existing one.
pub fn init_key(cfg: &BackupConfig) -> Result<PathBuf, String> {
    let path = expand(&cfg.key_file);
    if path.exists() {
        return Err(format!("{} already exists; not overwriting it", path.display()));
    }
    let key = Aes256Gcm::generate_key(OsRng);
    write_file(&path, format!("{}\n", base64::engine::general_purpose::STANDARD.encode(key)).as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    }
    Ok(path)
}

pub fn key_exists(cfg: &BackupConfig) -> bool {
    expand(&cfg.key_file).is_file()
}

fn read_key(cfg: &BackupConfig) -> Result<[u8; 32], String> {
    let path = expand(&cfg.key_file);
    let text = fs::read_to_string(&path)
        .map_err(|_| format!("key not found at {}. Generate it with: session-warden backup init-key", path.display()))?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(text.trim()).map_err(|e| format!("bad key: {}", e))?;
    bytes.try_into().map_err(|_| "the key must be 32 bytes, base64-encoded".to_string())
}

pub fn name_of(key: &[u8; 32], rel: &str) -> String {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("any key length works for HMAC");
    mac.update(rel.as_bytes());
    hex(&mac.finalize().into_bytes())[..32].to_string()
}

pub fn seal(key: &[u8; 32], plain: &[u8], aad: &str) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let body = cipher.encrypt(&nonce, Payload { msg: plain, aad: aad.as_bytes() }).map_err(|_| "encryption failed".to_string())?;
    let mut out = nonce.to_vec();
    out.extend(body); // ciphertext followed by the 16-byte tag
    Ok(out)
}

pub fn open(key: &[u8; 32], sealed: &[u8], aad: &str) -> Result<Vec<u8>, String> {
    if sealed.len() < 28 {
        return Err(format!("{}: truncated", aad));
    }
    let cipher = Aes256Gcm::new(Key::<Aes256Gcm>::from_slice(key));
    cipher
        .decrypt(Nonce::from_slice(&sealed[..12]), Payload { msg: &sealed[12..], aad: aad.as_bytes() })
        .map_err(|_| format!("{}: can't decrypt (wrong key or corrupted file)", aad))
}

fn load_index(target: &Path, key: &[u8; 32]) -> Result<BTreeMap<String, IndexEntry>, String> {
    let p = target.join("encrypted").join("index");
    if !p.exists() {
        return Ok(BTreeMap::new());
    }
    let json = open(key, &fs::read(&p).map_err(|e| e.to_string())?, "index")?;
    serde_json::from_slice(&json).map_err(|e| format!("index: {}", e))
}

// ---- what gets backed up ----------------------------------------------------

fn device_prefix(cfg: &BackupConfig) -> String {
    let d = cfg.device_name();
    if d.is_empty() { String::new() } else { format!("{}/", d) }
}

fn walk(cfg: &BackupConfig, sync: &SyncList, settings: &Path) -> Vec<FileRef> {
    let prefix = device_prefix(cfg);
    let mut out = Vec::new();
    for name in SETTINGS_FILES {
        let abs = settings.join(name);
        if let Ok(meta) = fs::metadata(&abs) {
            out.push(FileRef { rel: format!("{}{}/{}", prefix, SETTINGS, name), abs, size: meta.len(), mtime_ms: mtime_ms(&meta) });
        }
    }
    for src in &cfg.sources {
        let root = expand(&src.path);
        let Ok(meta) = fs::metadata(&root) else { continue };
        if meta.is_file() {
            out.push(FileRef { rel: format!("{}{}", prefix, src.name), abs: root.clone(), size: meta.len(), mtime_ms: mtime_ms(&meta) });
            continue;
        }
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else { continue };
            for e in entries.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                let p = e.path();
                if ft.is_dir() {
                    stack.push(p);
                } else if ft.is_file() {
                    let Ok(meta) = e.metadata() else { continue };
                    let Ok(rel) = p.strip_prefix(&root) else { continue };
                    let rel = rel.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/");
                    if src.name == "projects" {
                        if let Some(id) = session_id_of(&rel) {
                            if !sync.is_synced(id, cfg.default_sync) {
                                continue;
                            }
                        }
                    }
                    out.push(FileRef { rel: format!("{}{}/{}", prefix, src.name, rel), abs: p, size: meta.len(), mtime_ms: mtime_ms(&meta) });
                }
            }
        }
    }
    out
}

/// `<project>/<id>.jsonl` and everything under `<project>/<id>/` (subagents, tool results)
/// belong to session `<id>`. Other files (e.g. `<project>/memory/`) aren't sessions.
fn session_id_of(rel: &str) -> Option<&str> {
    let mut parts = rel.split('/');
    parts.next()?;
    let second = parts.next()?;
    let id = second.strip_suffix(".jsonl").unwrap_or(second);
    is_uuid(id).then_some(id)
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

fn mtime_ms(meta: &fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as f64 / 1e6)
        .unwrap_or(0.0)
}

// ---- local state and locking ------------------------------------------------

fn state_base(target: &Path) -> PathBuf {
    let id = hex(&Sha256::digest(target.to_string_lossy().as_bytes()))[..16].to_string();
    let dir = paths::data_dir().join("state");
    let _ = fs::create_dir_all(&dir);
    dir.join(id)
}

fn load_state(target: &Path) -> State {
    let path = state_base(target).with_extension("json");
    let legacy = target.join(".state.json"); // where the Node script kept it
    let text = fs::read_to_string(&path).or_else(|_| fs::read_to_string(&legacy));
    text.ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save_state(target: &Path, state: &State) -> Result<(), String> {
    write_file(&state_base(target).with_extension("json"), &serde_json::to_vec(state).map_err(|e| e.to_string())?)?;
    let _ = fs::remove_file(target.join(".state.json"));
    Ok(())
}

/// One backup per destination at a time. If another one holds it (the tray's timer and "Back up
/// now" can coincide), wait a little for it instead of failing right away.
fn lock(target: &Path) -> Result<File, String> {
    let file = File::create(state_base(target).with_extension("lock")).map_err(|e| e.to_string())?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        if file.try_lock().is_ok() {
            return Ok(file);
        }
        if std::time::Instant::now() >= deadline {
            return Err("a backup is already running".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// ---- git --------------------------------------------------------------------

fn ensure_repo(repo: &Path) -> Result<(), String> {
    fs::create_dir_all(repo).map_err(|e| format!("{}: {}", repo.display(), e))?;
    if !repo.join(".git").exists() {
        git(repo, &["init", "-q", "-b", "main"])?;
    }
    let ignore = repo.join(".gitignore");
    if !ignore.exists() {
        write_file(&ignore, b".state.json\n")?;
    }
    Ok(())
}

/// The `origin` URL of a git destination.
pub fn remote(cfg: &BackupConfig) -> Option<String> {
    let target = expand(&cfg.target);
    git(&target, &["remote", "get-url", "origin"]).ok().filter(|u| !u.is_empty())
}

pub fn set_remote(cfg: &BackupConfig, url: &str) -> Result<(), String> {
    let target = expand(&cfg.target);
    ensure_repo(&target)?;
    if remote(cfg).is_some() {
        git(&target, &["remote", "set-url", "origin", url]).map(|_| ())
    } else {
        git(&target, &["remote", "add", "origin", url]).map(|_| ())
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = quiet("git").args(args).current_dir(repo).output().map_err(|e| format!("git: {}", e))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// ---- helpers ----------------------------------------------------------------

fn join_rel(base: &Path, rel: &str) -> PathBuf {
    rel.split('/').fold(base.to_path_buf(), |p, part| p.join(part))
}

fn write_file(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    }
    fs::write(path, data).map_err(|e| format!("{}: {}", path.display(), e))
}

fn chunk_name(i: usize) -> String {
    format!("{:06}", i)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{:02x}", b)).collect()
}

fn log_file() -> PathBuf {
    paths::data_dir().join("backup.log")
}

/// Appends a line to the backup log, next to the index cache.
pub fn log(line: &str) {
    use std::io::Write;
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log_file()) {
        let _ = writeln!(f, "[{}] {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), line);
    }
}

/// The most recent log line, for the UI.
pub fn last_log() -> Option<String> {
    let text = fs::read_to_string(log_file()).ok()?;
    text.lines().rev().find(|l| !l.trim().is_empty()).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vectors produced by the original Node implementation (crypto.createCipheriv / createHmac).
    const KEY: [u8; 32] = [7; 32];
    const ID: &str = "0b2c3d4e-1111-4222-8333-944455556666";

    #[test]
    fn opens_what_node_sealed() {
        let sealed = base64::engine::general_purpose::STANDARD.decode("CQkJCQkJCQkJCQkJT+ro9Z6HoBPEB6UPI8J5bbC/ff/8tzcLBDcp").unwrap();
        assert_eq!(open(&KEY, &sealed, "abc/0").unwrap(), b"hola warden");
        assert!(open(&KEY, &sealed, "abc/1").is_err(), "AAD must bind the chunk position");
    }

    #[test]
    fn names_match_node() {
        assert_eq!(name_of(&KEY, "projects/p/s.jsonl"), "8d000266ac02fbe7161a4dd9f167d154");
    }

    #[test]
    fn seal_round_trips() {
        let data = vec![42u8; 1000];
        assert_eq!(open(&KEY, &seal(&KEY, &data, "x/0").unwrap(), "x/0").unwrap(), data);
    }

    #[test]
    fn finds_session_ids() {
        assert_eq!(session_id_of(&format!("proj/{}.jsonl", ID)), Some(ID));
        assert_eq!(session_id_of(&format!("proj/{}/subagents/a.jsonl", ID)), Some(ID));
        assert_eq!(session_id_of("proj/memory/MEMORY.md"), None);
        assert_eq!(session_id_of("proj"), None);
    }

    struct Fixture {
        base: PathBuf,
        session: PathBuf,
        cfg: BackupConfig,
    }

    fn fixture(name: &str, destination: &str, device: &str) -> Fixture {
        let base = std::env::temp_dir().join(format!("cw-backup-{}-{}", std::process::id(), name));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        fs::create_dir_all(src.join("p")).unwrap();
        let session = src.join("p").join(format!("{}.jsonl", ID));
        fs::write(&session, vec![b'a'; 700 * 1024]).unwrap();
        fs::write(src.join("p").join("other.txt"), b"not a session").unwrap();
        fs::write(base.join("key"), base64::engine::general_purpose::STANDARD.encode(KEY)).unwrap();
        let cfg = BackupConfig {
            enabled: true,
            mode: "encrypted".into(),
            destination: destination.into(),
            target: base.join("vault").to_string_lossy().into(),
            key_file: base.join("key").to_string_lossy().into(),
            gh_user: String::new(),
            interval_minutes: 60,
            device: Some(device.into()),
            default_sync: true,
            sources: vec![crate::config::Source { name: "projects".into(), path: src.to_string_lossy().into() }],
        };
        if destination == "git" {
            // git needs an identity to commit on CI runners.
            let repo = base.join("vault");
            fs::create_dir_all(&repo).unwrap();
            git(&repo, &["init", "-q", "-b", "main"]).unwrap();
            git(&repo, &["config", "user.email", "test@example.com"]).unwrap();
            git(&repo, &["config", "user.name", "test"]).unwrap();
        }
        Fixture { base, session, cfg }
    }

    #[test]
    fn incremental_encrypted_git_backup_and_restore() {
        let f = fixture("git", "git", "");
        let none = SyncList::default();
        let repo = expand(&f.cfg.target);

        assert!(run_with(&f.cfg, &none, &f.base).unwrap().starts_with("2 files"));
        assert!(run_with(&f.cfg, &none, &f.base).unwrap().starts_with("no changes"));
        // Same content with a new mtime: no commit either.
        fs::write(&f.session, fs::read(&f.session).unwrap()).unwrap();
        assert!(run_with(&f.cfg, &none, &f.base).unwrap().starts_with("no changes"));

        let mut more = fs::read(&f.session).unwrap();
        more.extend(b"x\n");
        fs::write(&f.session, &more).unwrap();
        run_with(&f.cfg, &none, &f.base).unwrap();
        // Only the last 256 KB chunk changed.
        let touched = git(&repo, &["show", "--name-only", "--format=", "HEAD"]).unwrap();
        let chunks: Vec<_> = touched.lines().filter(|l| !l.ends_with("index")).collect();
        assert_eq!(chunks.len(), 1, "{}", touched);
        assert!(chunks[0].ends_with("000002"));
        assert!(!repo.join(".state.json").exists(), "local state must stay out of the backup");

        // Losing the local state (reinstall, new computer) must not re-upload everything.
        let _ = fs::remove_file(state_base(&repo).with_extension("json"));
        assert!(run_with(&f.cfg, &none, &f.base).unwrap().starts_with("no changes"), "the vault itself is the reference");

        let out = f.base.join("out");
        assert_eq!(restore(&f.cfg, &out).unwrap(), 2);
        assert_eq!(fs::read(out.join("projects").join("p").join(format!("{}.jsonl", ID))).unwrap(), more);
    }

    #[test]
    fn excluded_sessions_are_skipped() {
        let f = fixture("exclude", "folder", "");
        let mut sync = SyncList::default();
        sync.set(ID, false, true);
        assert!(run_with(&f.cfg, &sync, &f.base).unwrap().starts_with("1 files"), "only other.txt");

        // defaultSync off: nothing but explicitly included sessions.
        let f = fixture("optin", "folder", "");
        let cfg = BackupConfig { default_sync: false, ..f.cfg.clone() };
        assert!(run_with(&cfg, &SyncList::default(), &f.base).unwrap().starts_with("1 files"));
        let mut sync = SyncList::default();
        sync.set(ID, true, false);
        assert!(run_with(&cfg, &sync, &f.base).unwrap().starts_with("1 files"), "now the session too");
    }

    #[test]
    fn devices_keep_separate_copies_and_restore_missing_puts_back_only_theirs() {
        let f = fixture("devices", "folder", "laptop");
        let none = SyncList::default();
        run_with(&f.cfg, &none, &f.base).unwrap();
        let other = BackupConfig { device: Some("desktop".into()), ..f.cfg.clone() };
        run_with(&other, &none, &f.base).unwrap();
        assert_eq!(restore(&f.cfg, &f.base.join("all")).unwrap(), 4);
        assert!(f.base.join("all").join("laptop").join("projects").exists());
        assert!(f.base.join("all").join("desktop").join("projects").exists());

        // Claude Code cleaned up the session: restore_missing brings it back, touching nothing else.
        let original = fs::read(&f.session).unwrap();
        fs::remove_file(&f.session).unwrap();
        assert_eq!(restore_missing_with(&f.cfg, &f.base).unwrap(), 1);
        assert_eq!(fs::read(&f.session).unwrap(), original);
        assert_eq!(restore_missing_with(&f.cfg, &f.base).unwrap(), 0);
    }

    #[test]
    fn favorites_are_backed_up_and_come_back_on_a_new_computer() {
        let f = fixture("favorites", "git", "laptop");
        let settings = f.base.join("settings");
        fs::create_dir_all(&settings).unwrap();
        let favs = format!("{{\"ids\": [\"{}\"]}}", ID);
        fs::write(settings.join(Favorites::FILE_NAME), &favs).unwrap();
        // Anything else in the config folder stays out.
        fs::write(settings.join("config.json"), "{}").unwrap();
        assert!(run_with(&f.cfg, &SyncList::default(), &settings).unwrap().starts_with("3 files"), "session, other.txt, favorites");

        let fresh = f.base.join("fresh");
        assert_eq!(restore_missing_with(&f.cfg, &fresh).unwrap(), 1, "the session is still here; only favorites are missing");
        assert_eq!(fs::read_to_string(fresh.join(Favorites::FILE_NAME)).unwrap(), favs);
        assert!(!fresh.join("config.json").exists());
    }
}
