<p align="center"><img src="assets/warden-256.png" width="128" alt=""></p>

# Session Warden

Keeps an eye on your Claude Code sessions, wherever you started them: the desktop app,
VS Code or the terminal. Windows, macOS and Linux.

- **Tray icon.** Click it, or press `Ctrl+Alt+C`, to search every session and resume one with Enter.
- **Command line.** `warden` opens a terminal UI (a few MB of RAM, works over SSH), and every
  action has a command for scripts.
- **Share.** Send a session to a teammate as a `.warden` file, with secrets redacted. They
  double-click it and continue where you left off.
- **Backup.** Every hour it copies your sessions, project memory, `CLAUDE.md` and skills to a git
  repo or a synced folder you own, so they're never lost. Claude Code deletes sessions after
  30 days of inactivity by default.

<p align="center"><img src="docs/screenshots/sessions.png" width="640" alt="The session list: favorites starred at the top, then every session newest first, with its project, origin, date and backup checkbox"></p>

A single binary with no runtime dependencies. The tray process stays at a few MB of RAM:
the popup is a separate process that only exists while it's open.

> Not affiliated with or endorsed by Anthropic. "Claude" is a trademark of Anthropic.

## Install

Download the archive for your system from [Releases](https://github.com/CampaUTN/session-warden/releases),
unpack it and run `session-warden`. To have it start with your session, right-click the icon →
**Start at login**.

| System | Archive |
|--------|---------|
| Windows (Intel/AMD) | `session-warden-vX.Y.Z-x86_64-pc-windows-msvc.zip` |
| Windows (ARM) | `session-warden-vX.Y.Z-aarch64-pc-windows-msvc.zip` |
| macOS (Apple Silicon) | `session-warden-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| macOS (Intel) | `session-warden-vX.Y.Z-x86_64-apple-darwin.tar.gz` |
| Linux (x86_64) | `session-warden-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |

Each one has `session-warden` (tray and popup) and `warden` (command line), plus `SHA256SUMS.txt`
in the release to check the download: `sha256sum -c SHA256SUMS.txt --ignore-missing`.

- **macOS:** the binary isn't signed. The first time, right-click → Open, or run
  `xattr -d com.apple.quarantine session-warden-*`.
- **Linux:** needs `libayatana-appindicator3` and `libxdo` (most desktops already have them).
  On GNOME, install the *AppIndicator and KStatusNotifierItem Support* extension to see the icon.

Or build it: `cargo build --release` (Linux also needs `libgtk-3-dev libxdo-dev libayatana-appindicator3-dev`).

## Command line

Two binaries come in each release: `session-warden` (tray and popup) and `warden` (command line
and terminal UI). Put `warden` on your PATH.

```
warden                         terminal UI (or `ls` when output isn't a terminal)
warden ls [SEARCH] [--json] [--all]
warden show ID                 details of a session (an ID prefix is enough everywhere)
warden resume ID               resume a session in this terminal
warden send ID [FILE]          export a session as a .warden file, secrets redacted
warden import FILE             open a shared .warden session
warden sync on|off ID          include or exclude a session from the backup
warden backup status|run       show the backup state, or back up what's new now
warden backup restore DIR      rebuild every backed-up file in DIR
warden backup init-key         generate the key for encrypted mode
warden paths                   where the config, cache and log live
```

In the terminal UI: `/` searches, `↑↓` or `j k` move, **Enter resumes the session right there**,
`s` sends it (the file lands in the current folder), `x` includes or excludes it from the backup,
`b` shows the backup and runs it, `q` quits.

Why two binaries: on Windows an app is either windowed or a console program. The tray must not
open a console, and a terminal UI must own its console, so each gets its own.

## The popup

It reads `~/.claude/projects/*/*.jsonl` (or `$CLAUDE_CONFIG_DIR/projects`) and lists each
session's title, project, origin (App, VS Code, CLI) and last activity.

| Key / action | Does |
|--------------|------|
| Type | filters by title, prompts, folder or ID |
| ↑ ↓, Enter, double-click | resume: opens a terminal in the session's folder running `claude --resume <id>` |
| Right-click a session | add to/remove from favorites, copy the resume command or ID, open the folder, show the transcript, include/exclude from backup |
| ★ | favorites are listed first; click the star to remove one, or the outline that shows on hover to add one |
| **Sync** column | whether the session is backed up |
| Esc or click elsewhere | close |

Terminals: Windows Terminal (or cmd) on Windows, Terminal.app on macOS, and on Linux `$TERMINAL`
or the first of gnome-terminal, konsole, kitty, alacritty, wezterm, xterm… found. Set `terminal`
in the config to use another one.

**Platform differences**

- **Linux:** the tray can't receive left clicks there (AppIndicator), so open it from the icon's
  menu or with the shortcut. On Wayland, global shortcuts aren't allowed: bind `session-warden open`
  to a key in your desktop settings.
- **macOS:** the icon lives in the menu bar and the popup opens below it.

## From inside Claude Code (MCP)

`warden mcp` is an MCP server, so a session can use Warden itself. Install it once for every project:

```bash
claude mcp add --scope user warden -- warden mcp
```

Then ask things like *"find the session where we set up Grafana and tell me what we decided"*,
*"send this session to a teammate"* (with a Slack or mail connector, Claude can attach the file
too), *"import this session a teammate sent me"*, *"don't back up this session"* or *"back up now"*.

| Tool | Does |
|------|------|
| `search_sessions` | searches every session on this computer |
| `read_session` | reads another session's conversation: the parts matching a query, or the latest |
| `current_session` | which session this is |
| `share_session` | exports a session as a `.warden` file, secrets redacted |
| `import_session` | imports a `.warden` someone sent into the current project (or a given folder), ready to `claude --resume` |
| `set_sync` | includes or excludes a session from the backup |
| `backup_now`, `backup_status`, `restore_missing` | the backup, from the chat |

The current session is the most recently written transcript of the folder Claude Code runs in;
every tool says which session it picked, and all of them accept an explicit `id`.

## Sharing a session

Right-click a session → **Send to…**. Warden looks for things that look like secrets (API keys,
tokens, passwords, private keys) and replaces them with `[REDACTED]` unless you untick it. Then:

- **Share…** opens the system share sheet (Windows: Mail, Outlook, Teams, nearby devices; macOS:
  Mail, Messages, AirDrop, Slack). Warden doesn't integrate with any of them; the OS does.
- **Copy file** puts the file on the clipboard: paste it with Ctrl+V (Cmd+V) in a Slack DM or an email.
- **Show in folder** leaves it selected in the file manager, to drag anywhere.

The file is saved in Downloads either way. Linux has no share sheet, so there it's *Show in folder*.

The other person double-clicks the `.warden` file (or drops it on the popup, or uses **Import…**),
picks the folder to continue in (Warden suggests their copy of the same project) and chooses
**Import and resume**. Claude Code finds sessions by folder, so the transcript is moved there and
its paths are pointed at the new folder.

A `.warden` file is a zip with the transcript, its subagents and a `README.txt` explaining how to
open it without Warden. From the command line: `session-warden send <id> [file]` and
`session-warden import <file>`.

Double-click works on Windows and Linux (registered for your user when the tray starts). On macOS,
drop the file on the popup or use **Import…**.

The redaction catches common formats, not everything: a transcript has whatever Claude saw, so
share it only with people who could see that.

## Backup

Off by default. Open the popup → **Backup** tab:

<p align="center"><img src="docs/screenshots/backup.png" width="640" alt="The Backup tab: last backup, Back up now and restore buttons, and the settings"></p>

1. Pick a destination:
   - **Git repo**: a local folder that gets committed and pushed. Create a **private** repo on
     GitHub and paste its URL in *Remote*.
   - **Folder**: just writes files. Point it at your Google Drive, OneDrive or Dropbox folder
     and their app uploads it. No accounts or tokens involved.
2. Choose **Encrypted** (default) and click **Generate key**. **Save the key in your password
   manager**: it's the one thing that isn't in the backup.
3. Tick **On**, set the interval and **Save**. The tray picks it up within a minute.

The same tab has **Back up now**, **Restore missing sessions** (puts back this computer's
sessions that no longer exist locally, so `claude --resume` finds them again; never
overwrites) and **Restore everything to…** a folder.

| `mode` | What's saved | Incremental |
|--------|--------------|-------------|
| `plain` | the files as they are | only changed files are rewritten; git uploads only the deltas |
| `encrypted` (default) | AES-256-GCM in 256 KB chunks, file names included | only changed chunks are re-encrypted; for a `.jsonl`, that's the last one |

**What gets backed up:** `~/.claude/projects` (sessions, subagents and each project's `memory/`),
`history.jsonl`, `CLAUDE.md`, `skills/`, `agents/` and `commands/`. Edit `sources` in the config to change it.

**Choosing sessions:** the **Sync** column includes or excludes each one. With *New sessions:
back up unless excluded* off, only the sessions you tick are saved. Excluding a session stops
updating it; what was already saved stays.

**Several computers:** each one writes under its own **device** name (the computer's name by
default), so they can share one backup without colliding. Renaming the device starts a new copy.

Without the tray (servers, cron): `session-warden backup run`, `session-warden backup restore <dir>`.

**Read before you turn it on:**

- Transcripts contain everything Claude saw: code, command output and any secret that showed
  up in a terminal. Use `encrypted` unless you're sure.
- Lose the key and the encrypted backup is unreadable.
- Switching from `plain` to `encrypted` doesn't erase what was already saved.
- The backup never deletes. When Claude Code removes an old session, its copy stays.

## Config

`session-warden paths` shows where everything lives. The config:

```json
{
  "hotkey": "ctrl+alt+KeyC",
  "terminal": null,
  "backup": {
    "enabled": false,
    "mode": "encrypted",
    "destination": "git",
    "target": "~/session-warden-vault",
    "keyFile": "~/.session-warden.key",
    "ghUser": "",
    "intervalMinutes": 60,
    "device": null,
    "defaultSync": true,
    "sources": [
      { "name": "projects", "path": "~/.claude/projects" },
      { "name": "history.jsonl", "path": "~/.claude/history.jsonl" },
      { "name": "CLAUDE.md", "path": "~/.claude/CLAUDE.md" },
      { "name": "skills", "path": "~/.claude/skills" },
      { "name": "agents", "path": "~/.claude/agents" },
      { "name": "commands", "path": "~/.claude/commands" }
    ]
  }
}
```

- `hotkey`: empty to disable. Modifiers `ctrl`, `alt`, `shift`, `super`; keys like `KeyC`, `Digit1`, `F5`.
- `terminal`: a command with `{cwd}` and `{cmd}`, e.g. `"wezterm start --cwd {cwd} -- {cmd}"`.
- `ghUser`: push with that [gh](https://cli.github.com) account's token, for when you have several.
- `device`: `null` = the computer's name; `""` = the root (backups made before devices existed).
- Per-session choices live next to the config, in `sync.json`. Favorites live in `favorites.json`,
  which is backed up (as `<device>/warden/favorites.json`) and brought back by `restore-missing`.

## Development

```bash
cargo test
```

The suite never touches your real sessions, config or backup. Every location Warden uses (Claude
Code's folder, the config, the data folder, Downloads, `~`, the `claude` binary) can be moved with
an environment variable (see `src/paths.rs`), and the tests move them all into a temporary folder
with fake sessions; a test fails first if any path escapes it. In *dry-OS* mode
(`SESSION_WARDEN_DRY_OS`), opening a terminal, a folder, a URL, the share sheet or the clipboard is
recorded instead of done, and the tests check what was asked for.

- `src/*` unit tests, including the popup driven without a window (egui_kittest: buttons clicked by
  label) and the terminal UI drawn into an in-memory terminal.
- `tests/cli.rs` runs the `warden` binary end to end: listing, search, resume (with a fake
  `claude`), send, sync, encrypted backup pushed to a local bare repo, restore.
- `tests/mcp.rs` speaks MCP to `warden mcp` over stdio and calls every tool.

Not automated: the tray icon, its menu and the global shortcut need a real desktop session.

**Branches.** Work happens on `dev`, where every push is tested on Windows, macOS and Linux.
`main` only receives releases: open a pull request `dev` → `main`, merge it, then on `main`:

```bash
scripts/release.sh minor        # or patch / major: bumps Cargo.toml, commits, tags vX.Y.Z
git push && git push origin vX.Y.Z
git checkout dev && git merge main
```

The tag makes CI build every target and publish the GitHub Release with the archives and
`SHA256SUMS.txt`. CI refuses a tag that isn't on `main` or doesn't match `Cargo.toml`.

## License

MIT
