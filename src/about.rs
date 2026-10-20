//! What the About tab (and `warden --version`) say about the app.

pub const NAME: &str = "Session Warden";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Short commit hash of the build, set by build.rs ("unknown" outside a git checkout).
pub const COMMIT: &str = env!("WARDEN_COMMIT");
pub const AUTHOR: &str = "Rodrigo Campassi";
pub const REPO_URL: &str = "https://github.com/CampaUTN/session-warden";
/// GitHub Sponsors: it pays out to Argentine bank accounts and takes no fee on personal accounts.
pub const DONATE_URL: &str = "https://github.com/sponsors/CampaUTN";
pub const LICENSE: &str = "MIT";

pub const SUMMARY: &str = "Keeps an eye on your Claude Code sessions, wherever you started them: the desktop app, \
VS Code or the terminal. Claude Code saves every session on disk but each app only shows its own, \
and old ones get deleted after 30 days. Warden lists them all, resumes any of them, shares them \
and backs up the ones you choose: all of them, or only those you tick.";

/// (feature, what it does)
pub const FEATURES: &[(&str, &str)] = &[
    ("Sessions", "Search every session on this computer and resume one with Enter, in its own folder."),
    ("Send to", "Share a session as a .warden file with secrets redacted; the other person double-clicks it and continues."),
    ("Backup", "Every hour, encrypted, to a git repo or a synced folder: sessions, project memory, CLAUDE.md and skills. All sessions, or only the ones you tick in the Sync column."),
    ("Command line", "`warden` opens a terminal UI; `warden ls`, `send`, `resume`, `backup`… for scripts."),
    ("Inside Claude Code", "`warden mcp` lets a session search and read other sessions, share itself or back up."),
];

pub const DISCLAIMER: &str = "Not affiliated with or endorsed by Anthropic. \"Claude\" is a trademark of Anthropic.";

pub fn version_line() -> String {
    format!("{} {} ({})", NAME, VERSION, COMMIT)
}
