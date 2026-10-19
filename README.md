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
