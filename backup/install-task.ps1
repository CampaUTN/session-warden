# Registers a scheduled task that runs the backup every hour, without opening any window.
# Uninstall: Unregister-ScheduledTask -TaskName ClaudeWardenBackup -Confirm:$false
param([int]$EveryMinutes = 60)

$script = Join-Path $PSScriptRoot "backup.mjs"
$node = (Get-Command node).Source
$log = Join-Path $env:LOCALAPPDATA "claude-warden-backup.log"

# conhost --headless keeps a console window from flashing on every run.
$action = New-ScheduledTaskAction -Execute "conhost.exe" `
    -Argument "--headless cmd /c `"`"$node`" `"$script`" run >> `"$log`" 2>&1`""
$trigger = New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes(1) `
    -RepetitionInterval (New-TimeSpan -Minutes $EveryMinutes)
$settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -DontStopIfGoingOnBatteries `
    -AllowStartIfOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 30)

Register-ScheduledTask -TaskName "ClaudeWardenBackup" -Action $action -Trigger $trigger `
    -Settings $settings -Description "Claude Warden: back up Claude Code sessions to a git repo" -Force | Out-Null

Write-Host "Task ClaudeWardenBackup registered: every $EveryMinutes min. Log: $log"
