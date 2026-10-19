# claude-sessions

## tray/ — historial de sesiones en la bandeja del sistema

Lista todas las sesiones de Claude Code (app de escritorio, VS Code y CLI) leyendo
`~/.claude/projects/*/*.jsonl`. Clic en el icono → buscador; Enter retoma la sesión
en Windows Terminal (`claude --resume <id>` en la carpeta original).

```bash
tray/build.cmd
```

Compila con el `csc.exe` de .NET Framework que ya trae Windows; sale `tray/bin/ClaudeSessions.exe`.
"Iniciar con Windows" está en el menú del clic derecho del icono.

Diagnóstico sin UI: `ClaudeSessions.exe --dump salida.tsv`.

## backup/ — backup incremental a un repo git

`backup/config.json` define qué se copia (`~/.claude/projects` y `~/.claude/history.jsonl`),
a qué repo local (`~/claude-sessions-backup`, fuera de OneDrive) y en qué modo:

| `mode` | Qué sube | Incremental |
|--------|----------|-------------|
| `plain` | los archivos tal cual | git sube solo los deltas |
| `encrypted` | AES-256-GCM en bloques de 256 KB, nombres incluidos | solo se re-cifran los bloques que cambiaron (en un `.jsonl`, el último) |

```bash
node backup/backup.mjs init-key           # solo modo cifrado: genera ~/.claude-sessions-backup.key
node backup/backup.mjs run                # copia lo nuevo, commitea y pushea si hay remote
node backup/backup.mjs restore <carpeta>  # reconstruye los archivos originales
powershell -File backup/install-task.ps1  # lo corre cada hora (tarea programada)
```

**La clave es lo único que no está en el backup.** Si se pierde, el backup cifrado no se
puede leer: guardala en el gestor de contraseñas.

Cambiar de `plain` a `encrypted` no borra lo que ya se subió en plano: queda en el historial de git.

El backup nunca borra: si Claude Code elimina una sesión vieja, su copia sigue en el repo.
