//! Claude Warden: browse, resume, share and back up Claude Code sessions.
//!
//! Two binaries share this library:
//!   claude-warden  tray icon and popup (a windowed app: no console on Windows)
//!   warden         command line and terminal UI

mod about;
mod assoc;
mod backup;
pub mod cli;
mod config;
mod icon;
mod mcp;
#[cfg(test)]
mod testing;
mod os_share;
mod paths;
mod sessions;
mod share;
mod terminal;
mod tray;
mod tui;
mod ui;
