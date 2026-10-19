// The tray app: no console window on Windows. Subcommands re-attach to the parent's console;
// for interactive use, the `warden` binary is the one to run in a terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::process::ExitCode {
    claude_warden::cli::main(claude_warden::cli::Default::Tray)
}
