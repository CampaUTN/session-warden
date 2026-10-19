# Claude Warden

Keeps an eye on your Claude Code sessions, wherever you started them: the desktop app,
VS Code or the terminal. Windows, macOS and Linux.

- **Tray icon.** Click it, or press `Ctrl+Alt+C`, to search every session and resume one with Enter.
- **Backup.** Every hour it copies your sessions to a git repo you own, so they're never lost.
  Claude Code deletes sessions after 30 days of inactivity by default.

A single binary with no runtime dependencies. The tray process stays at a few MB of RAM:
the popup is a separate process that only exists while it's open.

> Not affiliated with or endorsed by Anthropic. "Claude" is a trademark of Anthropic.

## Install

Download the binary for your system from [Releases](https://github.com/CampaUTN/claude-warden/releases)
and run it. To have it start with your session, right-click the icon → **Start at login**.

- **macOS:** the binary isn't signed. The first time, right-click → Open, or run
  `xattr -d com.apple.quarantine claude-warden-*`.
- **Linux:** needs `libayatana-appindicator3` and `libxdo` (most desktops already have them).
  On GNOME, install the *AppIndicator and KStatusNotifierItem Support* extension to see the icon.

Or build it: `cargo build --release` (Linux also needs `libgtk-3-dev libxdo-dev libayatana-appindicator3-dev`).

## The popup

It reads `~/.claude/projects/*/*.jsonl` (or `$CLAUDE_CONFIG_DIR/projects`) and lists each
session's title, project, origin (App, VS Code, CLI) and last activity.

| Key / action | Does |
|--------------|------|
| Type | filters by title, prompts, folder or ID |
| ↑ ↓, Enter, double-click | resume: opens a terminal in the session's folder running `claude --resume <id>` |
| Right-click a session | copy the resume command or ID, open the folder, show the transcript |
| Esc or click elsewhere | close |

Terminals: Windows Terminal (or cmd) on Windows, Terminal.app on macOS, and on Linux `$TERMINAL`
or the first of gnome-terminal, konsole, kitty, alacritty, wezterm, xterm… found. Set `terminal`
in the config to use another one.

**Platform differences**

- **Linux:** the tray can't receive left clicks there (AppIndicator), so open it from the icon's
  menu or with the shortcut. On Wayland, global shortcuts aren't allowed: bind `claude-warden open`
  to a key in your desktop settings.
- **macOS:** the icon lives in the menu bar and the popup opens below it.

## Backup

Off by default. To turn it on:

1. Right-click the icon → **Edit config…**, and set `"enabled": true` under `backup`.
2. `claude-warden backup init-key` (encrypted mode only). **Save the key in your password
   manager**: it's the one thing that isn't in the backup.
3. Create a **private** GitHub repo and add it as `origin`:
   `git -C ~/claude-warden-vault remote add origin https://github.com/<you>/claude-warden-vault.git`
4. Quit and reopen Claude Warden. It backs up on start and then every `intervalMinutes`.

| `mode` | What's uploaded | Incremental |
|--------|-----------------|-------------|
| `plain` | the files as they are | git uploads only the deltas |
| `encrypted` (default) | AES-256-GCM in 256 KB chunks, file names included | only changed chunks are re-encrypted; for a `.jsonl`, that's the last one |

Restore with `claude-warden backup restore <dir>`. Without the tray (servers, cron):
`claude-warden backup run`.

**Read before you turn it on:**

- Transcripts contain everything Claude saw: code, command output and any secret that showed
  up in a terminal. Use `encrypted` unless you're sure.
- Lose the key and the encrypted backup is unreadable.
- Switching from `plain` to `encrypted` doesn't erase what was already pushed: it stays in git history.
- The backup never deletes. When Claude Code removes an old session, its copy stays in the repo.

## Config

`claude-warden paths` shows where everything lives. The config:

```json
{
  "hotkey": "ctrl+alt+KeyC",
  "terminal": null,
  "backup": {
    "enabled": false,
    "mode": "encrypted",
    "repo": "~/claude-warden-vault",
    "keyFile": "~/.claude-warden.key",
    "ghUser": "",
    "intervalMinutes": 60,
    "sources": [
      { "name": "projects", "path": "~/.claude/projects" },
      { "name": "history.jsonl", "path": "~/.claude/history.jsonl" }
    ]
  }
}
```

- `hotkey`: empty to disable. Modifiers `ctrl`, `alt`, `shift`, `super`; keys like `KeyC`, `Digit1`, `F5`.
- `terminal`: a command with `{cwd}` and `{cmd}`, e.g. `"wezterm start --cwd {cwd} -- {cmd}"`.
- `ghUser`: push with that [gh](https://cli.github.com) account's token, for when you have several.

## License

MIT
