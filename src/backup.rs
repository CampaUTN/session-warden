//! Incremental backup of Claude Code sessions to a git repo you own.
//!
//! plain      copies files as they are. git already uploads only the deltas.
//! encrypted  AES-256-GCM in 256 KB chunks: a .jsonl only grows at the end, so only its last
//!            chunk gets re-encrypted and uploaded. File names are encrypted too.
//!
//! On-disk format (shared with the original Node script, so existing vaults keep working):
//!   encrypted/<hh>/<name>/<000000..>  = nonce(12) | ciphertext | tag(16), AAD "<name>/<i>"
//!   encrypted/index                    = sealed JSON { name: { rel, size, chunks } }, AAD "index"
//!   <name> = first 32 hex chars of HMAC-SHA256(key, rel)

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::UNIX_EPOCH;

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::BackupConfig;
use crate::paths::{self, expand, quiet};

const CHUNK: usize = 256 * 1024;
const GITHUB_MAX: u64 = 95 * 1024 * 1024; // GitHub rejects files over 100 MB

static RUNNING: Mutex<()> = Mutex::new(());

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

/// Copies what's new, commits and pushes. Returns a one-line summary.
pub fn run(cfg: &BackupConfig) -> Result<String, String> {
    let _guard = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let encrypted = match cfg.mode.as_str() {
        "plain" => false,
        "encrypted" => true,
        m => return Err(format!("invalid mode: {} (plain | encrypted)", m)),
    };
    let repo = expand(&cfg.repo);
    ensure_repo(&repo)?;

    let state_path = repo.join(".state.json");
    let mut state: State = fs::read_to_string(&state_path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let mut warning = String::new();
    if let Some(prev) = &state.mode {
        if prev != &cfg.mode {
            warning = format!(" (WARNING: switched from {} to {}; what was pushed in {} stays in git history)", prev, cfg.mode, prev);
        }
    }
    let key = if encrypted { Some(read_key(cfg)?) } else { None };
    let mut index = match &key {
        Some(k) => load_index(&repo, k)?,
        None => BTreeMap::new(),
    };

    let (mut changed, mut bytes) = (0usize, 0u64);
    // The index is re-sealed (with a fresh nonce) only when an entry really changed; otherwise a
    // touched-but-identical file would produce a commit every run.
    let mut index_dirty = false;
    for f in walk(cfg) {
        let prev = state.files.get(&f.rel).cloned();
        if let Some(p) = &prev {
            if p.mode == cfg.mode && p.size == f.size && p.mtime_ms == f.mtime_ms {
                continue;
            }
        }
        let Ok(data) = fs::read(&f.abs) else { continue }; // locked, or deleted mid-run

        match &key {
            None => {
                if data.len() as u64 > GITHUB_MAX {
                    continue;
                }
                let dest = f.rel.split('/').fold(repo.join("plain"), |p, part| p.join(part));
                write_file(&dest, &data)?;
                bytes += match &prev {
                    Some(p) if p.mode == "plain" => (data.len() as u64).saturating_sub(p.size),
                    _ => data.len() as u64,
                };
                state.files.insert(f.rel.clone(), FileState { mode: "plain".into(), size: f.size, mtime_ms: f.mtime_ms, chunks: vec![] });
            }
            Some(k) => {
                let name = name_of(k, &f.rel);
                let dir = repo.join("encrypted").join(&name[..2]).join(&name);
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
                    // Unchanged chunk: left alone, so git uploads nothing for it.
                    if old.get(i) != Some(&h) {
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
            write_file(&repo.join("encrypted").join("index"), &seal(k, &json, "index")?)?;
        }
    }
    state.mode = Some(cfg.mode.clone());
    write_file(&state_path, &serde_json::to_vec(&state).map_err(|e| e.to_string())?)?;

    git(&repo, &["add", "-A"])?;
    if git(&repo, &["status", "--porcelain"])?.is_empty() {
        return Ok(format!("no changes{}", warning));
    }
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    git(&repo, &["commit", "-q", "-m", &format!("backup {} ({} files)", stamp, changed)])?;
    let summary = format!("{} files, {:.1} MB new", changed, bytes as f64 / 1024.0 / 1024.0);

    if !git(&repo, &["remote"])?.lines().any(|r| r == "origin") {
        return Ok(format!("{}; no 'origin' remote, committed locally only{}", summary, warning));
    }
    let branch = git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let mut push = quiet("git");
    push.args(["push", "-q", "origin", &branch]).current_dir(&repo);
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

/// Rebuilds the original files under `dest`.
pub fn restore(cfg: &BackupConfig, dest: &Path) -> Result<usize, String> {
    let repo = expand(&cfg.repo);
    let mut n = 0;

    let plain = repo.join("plain");
    if plain.exists() {
        let mut stack = vec![plain.clone()];
        while let Some(dir) = stack.pop() {
            for e in fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else {
                    let rel = p.strip_prefix(&plain).map_err(|e| e.to_string())?;
                    write_file(&dest.join(rel), &fs::read(&p).map_err(|e| e.to_string())?)?;
                    n += 1;
                }
            }
        }
    }

    if repo.join("encrypted").join("index").exists() {
        let key = read_key(cfg)?;
        for (name, meta) in load_index(&repo, &key)? {
            let dir = repo.join("encrypted").join(&name[..2]).join(&name);
            let mut data = Vec::with_capacity(meta.size as usize);
            for i in 0..meta.chunks {
                let sealed = fs::read(dir.join(chunk_name(i))).map_err(|e| format!("{}: {}", meta.rel, e))?;
                data.extend(open(&key, &sealed, &format!("{}/{}", name, i))?);
            }
            let out = meta.rel.split('/').fold(dest.to_path_buf(), |p, part| p.join(part));
            write_file(&out, &data)?;
            n += 1;
        }
    }
    Ok(n)
}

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

fn read_key(cfg: &BackupConfig) -> Result<[u8; 32], String> {
    let path = expand(&cfg.key_file);
    let text = fs::read_to_string(&path)
        .map_err(|_| format!("key not found at {}. Generate it with: claude-warden backup init-key", path.display()))?;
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

fn load_index(repo: &Path, key: &[u8; 32]) -> Result<BTreeMap<String, IndexEntry>, String> {
    let p = repo.join("encrypted").join("index");
    if !p.exists() {
        return Ok(BTreeMap::new());
    }
    let json = open(key, &fs::read(&p).map_err(|e| e.to_string())?, "index")?;
    serde_json::from_slice(&json).map_err(|e| format!("index: {}", e))
}

fn walk(cfg: &BackupConfig) -> Vec<FileRef> {
    let mut out = Vec::new();
    for src in &cfg.sources {
        let root = expand(&src.path);
        let Ok(meta) = fs::metadata(&root) else { continue };
        if meta.is_file() {
            out.push(FileRef { rel: src.name.clone(), abs: root.clone(), size: meta.len(), mtime_ms: mtime_ms(&meta) });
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
                    out.push(FileRef { rel: format!("{}/{}", src.name, rel), abs: p, size: meta.len(), mtime_ms: mtime_ms(&meta) });
                }
            }
        }
    }
    out
}

fn mtime_ms(meta: &fs::Metadata) -> f64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as f64 / 1e6)
        .unwrap_or(0.0)
}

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

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = quiet("git").args(args).current_dir(repo).output().map_err(|e| format!("git: {}", e))?;
    if !out.status.success() {
        return Err(format!("git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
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

/// Appends a line to the backup log, next to the index cache.
pub fn log(line: &str) {
    use std::io::Write;
    let path = paths::data_dir().join("backup.log");
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"), line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Vectors produced by the original Node implementation (crypto.createCipheriv / createHmac).
    const KEY: [u8; 32] = [7; 32];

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
    fn incremental_encrypted_backup_and_restore() {
        let base = std::env::temp_dir().join(format!("cw-backup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        fs::create_dir_all(src.join("p")).unwrap();
        let file = src.join("p").join("s.jsonl");
        fs::write(&file, vec![b'a'; 700 * 1024]).unwrap();
        fs::write(base.join("key"), base64::engine::general_purpose::STANDARD.encode(KEY)).unwrap();
        let cfg = BackupConfig {
            enabled: true,
            mode: "encrypted".into(),
            repo: base.join("repo").to_string_lossy().into(),
            key_file: base.join("key").to_string_lossy().into(),
            gh_user: String::new(),
            interval_minutes: 60,
            sources: vec![crate::config::Source { name: "projects".into(), path: src.to_string_lossy().into() }],
        };
        let repo = base.join("repo");
        // git needs an identity to commit on CI runners.
        fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]).unwrap();
        git(&repo, &["config", "user.email", "test@example.com"]).unwrap();
        git(&repo, &["config", "user.name", "test"]).unwrap();

        assert!(run(&cfg).unwrap().starts_with("1 files"));
        assert!(run(&cfg).unwrap().starts_with("no changes"));
        // Same content with a new mtime: no commit either.
        fs::write(&file, fs::read(&file).unwrap()).unwrap();
        assert!(run(&cfg).unwrap().starts_with("no changes"));

        let mut more = fs::read(&file).unwrap();
        more.extend(b"x\n");
        fs::write(&file, &more).unwrap();
        run(&cfg).unwrap();
        // Only the last 256 KB chunk changed.
        let touched = git(&repo, &["show", "--name-only", "--format=", "HEAD"]).unwrap();
        let chunks: Vec<_> = touched.lines().filter(|l| !l.ends_with("index") && !l.ends_with(".gitignore")).collect();
        assert_eq!(chunks.len(), 1, "{}", touched);
        assert!(chunks[0].ends_with("000002"));

        let out = base.join("out");
        assert_eq!(restore(&cfg, &out).unwrap(), 1);
        assert_eq!(fs::read(out.join("projects").join("p").join("s.jsonl")).unwrap(), more);
    }
}
