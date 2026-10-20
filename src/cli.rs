//! Command-line entry point shared by both binaries.

use std::io::{IsTerminal, Write};
use std::process::ExitCode;

use crate::config::{Config, SyncList};
use crate::sessions::{self, Session};
use crate::{backup, mcp, paths, share, terminal, tray, tui, ui};

/// What to do with no arguments.
pub enum Default {
    Tray,
    Tui,
}

const USAGE: &str = "Session Warden — browse, resume, share and back up your Claude Code sessions.

USAGE:
  warden                         terminal UI (or `ls` when output isn't a terminal)
  warden ls [SEARCH] [--json] [--all]
                                 list sessions, most recent first (30 unless --all)
  warden show ID                 details of a session (an ID prefix is enough everywhere)
  warden resume ID               resume a session in this terminal
  warden send ID [FILE] [--copy] export a session as a .warden file, secrets redacted;
                                 --copy also puts the file on the clipboard to paste in a chat
  warden import FILE             open a shared .warden session
  warden sync on|off ID          include or exclude a session from the backup
  warden backup status|run       show the backup state, or back up what's new now
  warden backup restore DIR      rebuild every backed-up file in DIR
  warden backup restore-missing  put back this computer's sessions that no longer exist
  warden backup init-key         generate the key for encrypted mode
  warden paths                   where the config, cache and log live
  warden mcp                     MCP server for Claude Code: claude mcp add --scope user warden -- warden mcp

  session-warden                  tray icon and popup (and the hourly backup, if enabled)
  session-warden open [--window]  just the popup, or as a normal app window
";

pub fn main(default: Default) -> ExitCode {
    // Installs from before the rename keep their config and data.
    crate::migrate::legacy();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    let flag = |f: &str| args.iter().any(|a| a == f);

    // The tray binary has no console of its own; print to the one it was started from.
    if matches!(default, Default::Tray) && arg(0).is_some() && !matches!(arg(0), Some("open" | "import")) {
        attach_console();
    }

    let result: Result<(), String> = match arg(0) {
        None => match default {
            Default::Tray => tray::run(),
            Default::Tui if std::io::stdout().is_terminal() => tui::run(),
            Default::Tui => ls(None, false, true),
        },
        Some("tray") => tray::run(),
        Some("mcp") => mcp::run(),
        Some("tui") => tui::run(),
        Some("open") => {
            let at = (arg(1) == Some("--at"))
                .then(|| arg(2))
                .flatten()
                .and_then(|v| v.split_once(','))
                .and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)));
            ui::run(at, None, flag("--window"))
        }
        Some("import") => match arg(1) {
            Some(file) => ui::run(None, Some(paths::expand(file)), true),
            None => Err("usage: warden import FILE".into()),
        },
        Some("ls" | "list") => {
            let search = args.iter().skip(1).filter(|a| !a.starts_with("--")).cloned().collect::<Vec<_>>().join(" ");
            ls((!search.is_empty()).then_some(search), flag("--json"), flag("--all"))
        }
        Some("show") => with_session(arg(1), "show ID", show),
        Some("resume") => with_session(arg(1), "resume ID", |s| {
            // In a terminal, resume right here; from the tray binary, open a terminal.
            if matches!(default, Default::Tui) {
                terminal::resume_here(&s).map(|_| ())
            } else {
                let template = Config::load().ok().and_then(|c| c.terminal);
                terminal::resume(&s, template.as_deref())
            }
        }),
        Some("send") => with_session(arg(1), "send ID [FILE]", |s| {
            let dest = arg(2).map(paths::expand).unwrap_or_else(|| std::path::PathBuf::from(share::file_name(&s)));
            let m = share::export(&s, &dest, !flag("--no-redact"))?;
            println!("saved {} ({} secrets redacted)", dest.display(), m.redacted);
            if flag("--copy") {
                crate::os_share::copy_file(&dest)?;
                println!("copied: paste it in a Slack DM or an email");
            }
            Ok(())
        }),
        Some("sync") => match arg(1) {
            Some(state @ ("on" | "off")) => with_session(arg(2), "sync on|off ID", |s| {
                let default_sync = Config::load()?.backup.default_sync;
                let mut sync = SyncList::load();
                sync.set(&s.id, state == "on", default_sync);
                sync.save()?;
                println!("{}: {}", if state == "on" { "backed up" } else { "excluded from backup" }, s.title);
                Ok(())
            }),
            _ => Err("usage: warden sync on|off ID".into()),
        },
        Some("backup") => {
            let cfg = Config::load().map(|c| c.backup);
            match (arg(1), cfg) {
                (_, Err(e)) => Err(e),
                (Some("status") | None, Ok(cfg)) => {
                    backup_status(&cfg);
                    Ok(())
                }
                (Some("run"), Ok(cfg)) => backup::run(&cfg).map(|s| {
                    backup::log(&s);
                    println!("{}", s);
                }),
                (Some("restore"), Ok(cfg)) => match arg(2) {
                    Some(dir) => backup::restore(&cfg, &paths::expand(dir)).map(|n| println!("restored {} files to {}", n, dir)),
                    None => Err("usage: warden backup restore DIR".into()),
                },
                (Some("restore-missing"), Ok(cfg)) => backup::restore_missing(&cfg).map(|n| println!("restored {} missing files", n)),
                (Some("init-key"), Ok(cfg)) => backup::init_key(&cfg).map(|p| {
                    println!("key created at {}", p.display());
                    println!("Save a copy in your password manager: without it the encrypted backup can't be read.");
                }),
                _ => Err(USAGE.into()),
            }
        }
        Some("dump") => match arg(1) {
            Some(file) => {
                let rows = sessions::load();
                let out: String = rows
                    .iter()
                    .map(|s| format!("{}\t{}\t{}\t{}\t{}\n", s.mtime_ms, s.origin, s.project(), s.title, s.cwd.as_deref().unwrap_or("")))
                    .collect();
                std::fs::write(file, out).map_err(|e| e.to_string())
            }
            None => Err("usage: warden dump FILE".into()),
        },
        Some("paths") => {
            println!("config:   {}", paths::config_file().display());
            println!("cache:    {}", paths::data_dir().join("index.json").display());
            println!("log:      {}", paths::data_dir().join("backup.log").display());
            println!("sessions: {}", paths::claude_projects().display());
            Ok(())
        }
        Some("-h" | "--help" | "help") => {
            print!("{}", USAGE);
            Ok(())
        }
        Some("-V" | "--version" | "version") => {
            println!("{}", crate::about::version_line());
            Ok(())
        }
        Some(other) => Err(format!("unknown command: {}\n\n{}", other, USAGE)),
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {}", e);
            ExitCode::FAILURE
        }
    }
}

fn with_session(id: Option<&str>, usage: &str, f: impl FnOnce(Session) -> Result<(), String>) -> Result<(), String> {
    let id = id.ok_or_else(|| format!("usage: warden {}", usage))?;
    f(sessions::find(&sessions::load(), id)?)
}

/// Sessions whose search text contains every word of `search`.
pub(crate) fn matches(s: &Session, search: &str) -> bool {
    let text = s.search_text();
    search.to_lowercase().split_whitespace().all(|t| text.contains(t))
}

fn ls(search: Option<String>, json: bool, all: bool) -> Result<(), String> {
    let rows: Vec<Session> = sessions::load()
        .into_iter()
        .filter(|s| search.as_deref().map_or(true, |q| matches(s, q)))
        .take(if all || json { usize::MAX } else { 30 })
        .collect();
    // `warden ls | head` closes the pipe early: that's not an error, just stop writing.
    let mut out = std::io::stdout().lock();
    if json {
        let _ = writeln!(out, "{}", serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?);
        return Ok(());
    }
    let sync = SyncList::load();
    let default_sync = Config::load().map(|c| c.backup.default_sync).unwrap_or(true);
    for s in &rows {
        let line = writeln!(
            out,
            "{:<8}  {:<15}  {:<7}  {:<22}  {} {}",
            &s.id[..8.min(s.id.len())],
            sessions::when(s.mtime_ms),
            s.origin,
            cut(&s.project(), 22),
            if sync.is_synced(&s.id, default_sync) { " " } else { "·" },
            cut(&s.title, 70)
        );
        if line.is_err() {
            break;
        }
    }
    Ok(())
}

fn show(s: Session) -> Result<(), String> {
    let synced = SyncList::load().is_synced(&s.id, Config::load().map(|c| c.backup.default_sync).unwrap_or(true));
    println!("{}", s.title);
    println!("  id        {}", s.id);
    println!("  project   {}", s.project());
    println!("  folder    {}", s.cwd.as_deref().unwrap_or("?"));
    println!("  origin    {}", s.origin);
    println!("  updated   {} ({})", sessions::date(s.mtime_ms), sessions::when(s.mtime_ms));
    println!("  size      {:.1} MB", s.size as f64 / 1024.0 / 1024.0);
    println!("  backup    {}", if synced { "included" } else { "excluded" });
    println!("  first     {}", s.first_prompt.as_deref().unwrap_or("—"));
    println!("  last      {}", s.last_prompt.as_deref().unwrap_or("—"));
    println!("  file      {}", s.path);
    Ok(())
}

fn backup_status(cfg: &crate::config::BackupConfig) {
    println!("backup      {}", if cfg.enabled { "on" } else { "off" });
    println!("mode        {}", cfg.mode);
    println!("destination {} ({})", cfg.target, cfg.destination);
    if cfg.is_git() {
        println!("remote      {}", backup::remote(cfg).unwrap_or_else(|| "none".into()));
    }
    let device = cfg.device_name();
    println!("device      {}", if device.is_empty() { "(root)".into() } else { device });
    println!("every       {} min", cfg.interval_minutes);
    if cfg.mode == "encrypted" && !backup::key_exists(cfg) {
        println!("key         missing: run `warden backup init-key`");
    }
    println!("last        {}", backup::last_log().unwrap_or_else(|| "never".into()));
}

pub(crate) fn cut(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

/// A windows_subsystem binary has no console; borrow the terminal it was started from.
#[cfg(windows)]
fn attach_console() {
    #[link(name = "kernel32")]
    extern "system" {
        fn AttachConsole(process_id: u32) -> i32;
    }
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(not(windows))]
fn attach_console() {}
