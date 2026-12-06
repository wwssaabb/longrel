<#
D10 probe: can deskflow-core server start with the minimal single-screen config,
and does it load our hotkey rule? Non-destructive: starts server, waits 3s,
kills it, prints logs. Does NOT press any hotkey.
#>
$ErrorActionPreference = 'Stop'
$root = 'C:\workspace\default\remote-desktop-kvm'
$exe = Join-Path $root 'vendor\deskflow\build\bin\deskflow-core.exe'
$ini = 'C:/workspace/default/remote-desktop-kvm/tests/fixtures/d10-settings.ini'

$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $exe
$psi.Arguments = "server --settings $ini --new-instance"
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$p = New-Object System.Diagnostics.Process
$p.StartInfo = $psi
$p.Start() | Out-Null
Write-Output ("server PID=" + $p.Id)
Start-Sleep -Seconds 3
$running = -not $p.HasExited
Write-Output ("RUNNING_after_3s=" + $running)
if ($running) { $p.Kill(); $p.WaitForExit(3000) | Out-Null }
$out = $p.StandardOutput.ReadToEnd()
$err = $p.StandardError.ReadToEnd()
Write-Output "=== STDOUT (last 25) ==="
($out -split "`n" | Select-Object -Last 25) | ForEach-Object { Write-Output $_ }
Write-Output "=== STDERR (last 25) ==="
($err -split "`n" | Select-Object -Last 25) | ForEach-Object { Write-Output $_ }
