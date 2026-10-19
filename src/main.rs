// No console window on Windows; CLI subcommands re-attach to the parent's console.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod assoc;
mod backup;
mod config;
mod icon;
mod paths;
mod sessions;
mod share;
mod terminal;
mod tray;
mod ui;

use std::process::ExitCode;

const USAGE: &str = "Claude Warden — browse, resume and back up your Claude Code sessions.

USAGE:
  claude-warden                      start the tray icon (and the hourly backup, if enabled)
  claude-warden open [--at X,Y]      open the session popup
  claude-warden import FILE          open a shared .warden session
  claude-warden send ID [FILE]       export a session as a .warden file (secrets redacted)
  claude-warden backup run           back up what's new, commit and push
  claude-warden backup restore DIR   rebuild the original files in DIR
  claude-warden backup init-key      generate the key for encrypted mode
  claude-warden resume ID            open a terminal resuming that session (ID prefix is enough)
  claude-warden dump FILE            write the session index as TSV
  claude-warden paths                show where the config, cache and log live
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);

    if arg(0).is_some() && !matches!(arg(0), Some("open" | "import")) {
        attach_console();
    }

    let result: Result<(), String> = match arg(0) {
        None => tray::run(),
        Some("open") => {
            let at = (arg(1) == Some("--at"))
                .then(|| arg(2))
                .flatten()
                .and_then(|v| v.split_once(','))
                .and_then(|(x, y)| Some((x.trim().parse().ok()?, y.trim().parse().ok()?)));
            ui::run(at, None)
        }
        Some("import") => match arg(1) {
            Some(file) => ui::run(None, Some(paths::expand(file))),
            None => Err("usage: claude-warden import FILE".into()),
        },
        Some("send") => match arg(1) {
            Some(id) => {
                let all = sessions::load();
                match all.iter().find(|s| s.id.starts_with(id)) {
                    Some(s) => {
                        let dest = arg(2).map(paths::expand).unwrap_or_else(|| std::path::PathBuf::from(share::file_name(s)));
                        share::export(s, &dest, true).map(|m| println!("saved {} ({} secrets redacted)", dest.display(), m.redacted))
                    }
                    None => Err(format!("no session starts with {}", id)),
                }
            }
            None => Err("usage: claude-warden send ID [FILE]".into()),
        },
        Some("backup") => {
            let cfg = config::Config::load().map(|c| c.backup);
            match (arg(1), cfg) {
                (_, Err(e)) => Err(e),
                (Some("run"), Ok(cfg)) => backup::run(&cfg).map(|s| {
                    backup::log(&s);
                    println!("{}", s);
                }),
                (Some("restore"), Ok(cfg)) => match arg(2) {
                    Some(dir) => backup::restore(&cfg, &paths::expand(dir)).map(|n| println!("restored {} files to {}", n, dir)),
                    None => Err("usage: claude-warden backup restore DIR".into()),
                },
                (Some("init-key"), Ok(cfg)) => backup::init_key(&cfg).map(|p| {
                    println!("key created at {}", p.display());
                    println!("Save a copy in your password manager: without it the encrypted backup can't be read.");
                }),
                _ => Err(USAGE.into()),
            }
        }
        Some("dump") => match arg(1) {
            Some(file) => {
                let start = std::time::Instant::now();
                let rows = sessions::load();
                let mut out = format!("{} sessions in {} ms\n", rows.len(), start.elapsed().as_millis());
                for s in &rows {
                    out += &format!("{}\t{}\t{}\t{}\t{}\n", s.mtime_ms, s.origin, s.project(), s.title, s.cwd.as_deref().unwrap_or(""));
                }
                std::fs::write(file, out).map_err(|e| e.to_string())
            }
            None => Err("usage: claude-warden dump FILE".into()),
        },
        Some("resume") => match arg(1) {
            Some(id) => {
                let all = sessions::load();
                match all.iter().find(|s| s.id.starts_with(id)) {
                    Some(s) => {
                        let terminal = config::Config::load().ok().and_then(|c| c.terminal);
                        terminal::resume(s, terminal.as_deref())
                    }
                    None => Err(format!("no session starts with {}", id)),
                }
            }
            None => Err("usage: claude-warden resume ID".into()),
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
