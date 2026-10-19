# Claude Warden

Keeps an eye on your Claude Code sessions, wherever you started them: the desktop app,
VS Code or the terminal.

- **Tray app.** Click the icon to search every session and resume one with Enter.
- **Backup.** Every hour, it copies your sessions to a git repo you own, so they're never lost.
  Claude Code deletes sessions after 30 days of inactivity by default.

Windows only for now. No dependencies to install: the tray app builds with the C# compiler
that ships with Windows, and the backup only needs Node and git.

> Not affiliated with or endorsed by Anthropic. "Claude" is a trademark of Anthropic.

## Tray app

```bash
tray\build.cmd
tray\bin\ClaudeWarden.exe
```

It reads `~/.claude/projects/*/*.jsonl` (or `$CLAUDE_CONFIG_DIR/projects`) and shows the title,
project, origin (App, VS Code, CLI) and last activity for each session.

- **Enter** or double-click: opens Windows Terminal in the session's folder and runs `claude --resume <id>`.
- **Right-click a session:** copy the resume command or ID, open the folder, show the transcript.
- **Right-click the tray icon:** Start with Windows, Exit.

Uses about 15–50 MB of RAM. Debug without the UI: `ClaudeWarden.exe --dump out.tsv`.

## Backup

```bash
copy backup\config.example.json backup\config.json
node backup/backup.mjs init-key           # encrypted mode only: creates ~/.claude-warden.key
node backup/backup.mjs run                # copies what's new, commits, pushes if there's a remote
powershell -File backup/install-task.ps1  # runs it every hour
```

`backup/config.json` sets what gets copied (`~/.claude/projects` and `~/.claude/history.jsonl`
by default), which local repo it goes to (`~/claude-warden-vault`) and the mode:

| `mode` | What's uploaded | Incremental |
|--------|-----------------|-------------|
| `plain` | the files as they are | git uploads only the deltas |
| `encrypted` | AES-256-GCM in 256 KB chunks, file names included | only changed chunks are re-encrypted; for a `.jsonl`, that's the last one |

To push to GitHub, create a **private** repo and add it as `origin` in `~/claude-warden-vault`:

```bash
git -C ~/claude-warden-vault remote add origin https://github.com/<you>/claude-warden-vault.git
```

Restore with `node backup/backup.mjs restore <dir>`.

**Read before you turn it on:**

- Transcripts contain everything Claude saw: code, command output and any secret that showed
  up in a terminal. Use `encrypted` unless you're sure.
- **The key is the one thing that isn't in the backup.** Lose it and the encrypted backup is
  unreadable. Keep a copy in your password manager.
- Switching from `plain` to `encrypted` doesn't erase what was already pushed: it stays in git history.
- The backup never deletes. When Claude Code removes an old session, its copy stays in the repo.

## License

MIT
