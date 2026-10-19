// The command line and terminal UI. A console app, so it owns the terminal it runs in.

fn main() -> std::process::ExitCode {
    claude_warden::cli::main(claude_warden::cli::Default::Tui)
}
