// Incremental backup of Claude Code sessions to a git repo you own.
//
//   node backup.mjs run              copy what's new, commit, push
//   node backup.mjs restore <dir>    rebuild the original files in <dir>
//   node backup.mjs init-key         generate the key for encrypted mode
//
// Modes (config.json → "mode"):
//   plain      copies files as they are. git already uploads only the deltas.
//   encrypted  AES-256-GCM in 256 KB chunks: a .jsonl only grows at the end, so only its
//              last chunk gets re-encrypted and uploaded. File names are encrypted too.
//
// No dependencies: just Node and git.

import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const CHUNK = 256 * 1024;
const GITHUB_MAX = 95 * 1024 * 1024; // GitHub rejects files over 100 MB

const expand = (p) => p.replace(/^~(?=$|[\\/])/, os.homedir());

function loadConfig() {
  let file = process.env.CLAUDE_WARDEN_CONFIG || path.join(HERE, "config.json");
  if (!fs.existsSync(file)) file = path.join(HERE, "config.example.json");
  const cfg = JSON.parse(fs.readFileSync(file, "utf8"));
  if (!["plain", "encrypted"].includes(cfg.mode)) throw new Error(`invalid mode: ${cfg.mode} (plain | encrypted)`);
  return {
    ...cfg,
    repo: expand(cfg.repo),
    keyFile: expand(cfg.keyFile),
    sources: cfg.sources.map((s) => ({ name: s.name, path: expand(s.path) })),
  };
}

function log(msg) {
  console.log(`[${new Date().toISOString()}] ${msg}`);
}

function git(repo, ...args) {
  const r = spawnSync("git", args, { cwd: repo, encoding: "utf8" });
  if (r.status !== 0) throw new Error(`git ${args.join(" ")}: ${r.stderr || r.stdout}`);
  return r.stdout.trim();
}

function ensureRepo(cfg) {
  fs.mkdirSync(cfg.repo, { recursive: true });
  if (!fs.existsSync(path.join(cfg.repo, ".git"))) {
    git(cfg.repo, "init", "-q", "-b", "main");
    log(`created repo at ${cfg.repo}`);
  }
  const ignore = path.join(cfg.repo, ".gitignore");
  if (!fs.existsSync(ignore)) fs.writeFileSync(ignore, ".state.json\n");
}

// Walks the sources and yields { rel, abs, size, mtimeMs }; rel = "<source>/<path>".
function* walk(sources) {
  for (const src of sources) {
    if (!fs.existsSync(src.path)) continue;
    const stat = fs.statSync(src.path);
    if (stat.isFile()) {
      yield { rel: src.name, abs: src.path, size: stat.size, mtimeMs: stat.mtimeMs };
      continue;
    }
    const stack = [src.path];
    while (stack.length) {
      const dir = stack.pop();
      for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
        const abs = path.join(dir, e.name);
        if (e.isDirectory()) stack.push(abs);
        else if (e.isFile()) {
          const st = fs.statSync(abs);
          const rel = (src.name ? src.name + "/" : "") + path.relative(src.path, abs).split(path.sep).join("/");
          yield { rel, abs, size: st.size, mtimeMs: st.mtimeMs };
        }
      }
    }
  }
}

// ---- encryption -------------------------------------------------------------

function readKey(cfg) {
  if (!fs.existsSync(cfg.keyFile))
    throw new Error(`key not found at ${cfg.keyFile}. Generate it with: node backup.mjs init-key`);
  const key = Buffer.from(fs.readFileSync(cfg.keyFile, "utf8").trim(), "base64");
  if (key.length !== 32) throw new Error("the key must be 32 bytes, base64-encoded");
  return key;
}

const nameOf = (key, rel) => crypto.createHmac("sha256", key).update(rel).digest("hex").slice(0, 32);

function seal(key, plain, aad) {
  const iv = crypto.randomBytes(12);
  const c = crypto.createCipheriv("aes-256-gcm", key, iv);
  c.setAAD(Buffer.from(aad));
  const body = Buffer.concat([c.update(plain), c.final()]);
  return Buffer.concat([iv, body, c.getAuthTag()]);
}

function open(key, sealed, aad) {
  const iv = sealed.subarray(0, 12);
  const tag = sealed.subarray(sealed.length - 16);
  const d = crypto.createDecipheriv("aes-256-gcm", key, iv);
  d.setAAD(Buffer.from(aad));
  d.setAuthTag(tag);
  return Buffer.concat([d.update(sealed.subarray(12, sealed.length - 16)), d.final()]);
}

const sha = (buf) => crypto.createHash("sha256").update(buf).digest("hex");

// ---- run --------------------------------------------------------------------

function run() {
  const cfg = loadConfig();
  ensureRepo(cfg);
  const statePath = path.join(cfg.repo, ".state.json");
  const state = fs.existsSync(statePath) ? JSON.parse(fs.readFileSync(statePath, "utf8")) : {};
  if (state.mode && state.mode !== cfg.mode)
    log(`WARNING: this repo was in ${state.mode} mode and is now ${cfg.mode}. Whatever was pushed in ${state.mode} stays in git history.`);
  const files = state.files ?? {};
  const key = cfg.mode === "encrypted" ? readKey(cfg) : null;
  const index = key ? loadIndex(cfg, key) : null;

  let changed = 0, bytes = 0;
  for (const f of walk(cfg.sources)) {
    const prev = files[f.rel];
    if (prev && prev.mode === cfg.mode && prev.size === f.size && prev.mtimeMs === f.mtimeMs) continue;

    let data;
    try { data = fs.readFileSync(f.abs); } catch { continue; } // locked, or deleted mid-run

    if (cfg.mode === "plain") {
      if (data.length > GITHUB_MAX) { log(`skipped, over 95 MB: ${f.rel}`); continue; }
      const dest = path.join(cfg.repo, "plain", ...f.rel.split("/"));
      fs.mkdirSync(path.dirname(dest), { recursive: true });
      fs.writeFileSync(dest, data);
      files[f.rel] = { mode: "plain", size: f.size, mtimeMs: f.mtimeMs };
      bytes += prev?.mode === "plain" ? Math.max(0, data.length - prev.size) : data.length;
    } else {
      const name = nameOf(key, f.rel);
      const dir = path.join(cfg.repo, "encrypted", name.slice(0, 2), name);
      fs.mkdirSync(dir, { recursive: true });
      const hashes = prev?.mode === "encrypted" ? prev.chunks : [];
      const next = [];
      const count = Math.max(1, Math.ceil(data.length / CHUNK));
      for (let i = 0; i < count; i++) {
        const part = data.subarray(i * CHUNK, (i + 1) * CHUNK);
        const h = sha(part);
        next.push(h);
        if (hashes[i] === h) continue; // unchanged chunk: left alone, so git uploads nothing for it
        fs.writeFileSync(path.join(dir, String(i).padStart(6, "0")), seal(key, part, `${name}/${i}`));
        bytes += part.length;
      }
      for (let i = count; i < hashes.length; i++) fs.rmSync(path.join(dir, String(i).padStart(6, "0")), { force: true });
      index[name] = { rel: f.rel, size: data.length, chunks: count };
      files[f.rel] = { mode: "encrypted", size: f.size, mtimeMs: f.mtimeMs, chunks: next };
    }
    changed++;
  }

  if (index && changed) saveIndex(cfg, key, index);
  fs.writeFileSync(statePath, JSON.stringify({ mode: cfg.mode, files }));

  git(cfg.repo, "add", "-A");
  if (!git(cfg.repo, "status", "--porcelain")) {
    log("no changes");
    return;
  }
  git(cfg.repo, "commit", "-q", "-m", `backup ${new Date().toISOString()} (${changed} files)`);
  log(`${changed} files, ${(bytes / 1024 / 1024).toFixed(1)} MB new`);

  const remotes = git(cfg.repo, "remote");
  if (remotes.split("\n").includes("origin")) {
    const env = { ...process.env };
    // With "ghUser", push with that gh account's token; otherwise git's usual credentials apply.
    if (cfg.ghUser) {
      const t = spawnSync("gh", ["auth", "token", "--user", cfg.ghUser], { encoding: "utf8" });
      if (t.status === 0) env.GH_TOKEN = t.stdout.trim();
    }
    const branch = git(cfg.repo, "rev-parse", "--abbrev-ref", "HEAD");
    const r = spawnSync("git", ["push", "-q", "origin", branch], { cwd: cfg.repo, encoding: "utf8", env });
    if (r.status !== 0) throw new Error(`push failed: ${r.stderr}`);
    log("pushed");
  } else {
    log("no 'origin' remote: committed locally only");
  }
}

function loadIndex(cfg, key) {
  const p = path.join(cfg.repo, "encrypted", "index");
  if (!fs.existsSync(p)) return {};
  return JSON.parse(open(key, fs.readFileSync(p), "index").toString("utf8"));
}

function saveIndex(cfg, key, index) {
  const p = path.join(cfg.repo, "encrypted", "index");
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, seal(key, Buffer.from(JSON.stringify(index)), "index"));
}

// ---- restore ----------------------------------------------------------------

function restore(dest) {
  if (!dest) throw new Error("usage: node backup.mjs restore <target-dir>");
  const cfg = loadConfig();
  dest = path.resolve(expand(dest));
  let n = 0;

  const plain = path.join(cfg.repo, "plain");
  if (fs.existsSync(plain)) {
    fs.cpSync(plain, dest, { recursive: true });
    n += [...walk([{ name: "", path: plain }])].length;
  }

  if (fs.existsSync(path.join(cfg.repo, "encrypted", "index"))) {
    const key = readKey(cfg);
    for (const [name, meta] of Object.entries(loadIndex(cfg, key))) {
      const dir = path.join(cfg.repo, "encrypted", name.slice(0, 2), name);
      const parts = [];
      for (let i = 0; i < meta.chunks; i++)
        parts.push(open(key, fs.readFileSync(path.join(dir, String(i).padStart(6, "0"))), `${name}/${i}`));
      const out = path.join(dest, ...meta.rel.split("/"));
      fs.mkdirSync(path.dirname(out), { recursive: true });
      fs.writeFileSync(out, Buffer.concat(parts));
      n++;
    }
  }
  log(`restored ${n} files to ${dest}`);
}

// ---- init-key ---------------------------------------------------------------

function initKey() {
  const cfg = loadConfig();
  if (fs.existsSync(cfg.keyFile)) throw new Error(`${cfg.keyFile} already exists; not overwriting it`);
  fs.mkdirSync(path.dirname(cfg.keyFile), { recursive: true });
  fs.writeFileSync(cfg.keyFile, crypto.randomBytes(32).toString("base64") + "\n", { mode: 0o600 });
  log(`key created at ${cfg.keyFile}`);
  log("Save a copy in your password manager: without it the encrypted backup can't be read.");
}

const [cmd, arg] = process.argv.slice(2);
try {
  if (cmd === "run") run();
  else if (cmd === "restore") restore(arg);
  else if (cmd === "init-key") initKey();
  else {
    console.log("usage: node backup.mjs run | restore <dir> | init-key");
    process.exitCode = 2;
  }
} catch (e) {
  log(`ERROR: ${e.message}`);
  process.exitCode = 1;
}
