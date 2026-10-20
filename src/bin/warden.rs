// The command line and terminal UI. A console app, so it owns the terminal it runs in.

fn main() -> std::process::ExitCode {
    session_warden::cli::main(session_warden::cli::Default::Tui)
}
