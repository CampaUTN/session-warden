# Registra una tarea programada que corre el backup cada hora, sin abrir ventanas.
# Desinstalar: Unregister-ScheduledTask -TaskName ClaudeSessionsBackup -Confirm:$false
param([int]$EveryMinutes = 60)

$script = Join-Path $PSScriptRoot "backup.mjs"
$node = (Get-Command node).Source
$log = Join-Path $env:LOCALAPPDATA "claude-sessions-backup.log"

# conhost --headless evita el parpadeo de una consola cada vez que corre.
$action = New-ScheduledTaskAction -Execute "conhost.exe" `
    -Argument "--headless cmd /c `"`"$node`" `"$script`" run >> `"$log`" 2>&1`""
$trigger = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1) `
    -RepetitionInterval (New-TimeSpan -Minutes $EveryMinutes)
$settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -DontStopIfGoingOnBatteries `
    -AllowStartIfOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 30)

Register-ScheduledTask -TaskName "ClaudeSessionsBackup" -Action $action -Trigger $trigger `
    -Settings $settings -Description "Backup de ~/.claude/projects a un repo git (claude-sessions)" -Force | Out-Null

Write-Host "Tarea ClaudeSessionsBackup registrada: cada $EveryMinutes min. Log: $log"
