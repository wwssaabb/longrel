<#
Stage F app mapping - dual-mode acceptance SKELETON (F15)
========================================================
WARNING: This is a SKELETON, not an acceptance result. It only:
  1. checks preconditions (binaries / channel / D10 concurrency settled);
  2. prints assertion points and pass criteria (source: docs/F-ACCEPTANCE-CHECKLIST.md);
  3. exits 2 = SKIP when preconditions are unmet. It never claims a real-machine pass.

No fake data. No auto-checkboxes. No simulated SendInput / WGC results.
Real-machine items must be executed by an operator on the two-PC setup and recorded manually.

Usage:
  powershell -ExecutionPolicy Bypass -File tests/f-acceptance.ps1
  powershell -ExecutionPolicy Bypass -File tests/f-acceptance.ps1 -ChecklistOnly

Exit codes: 0 = all real-machine items confirmed by operator (skeleton never auto-reaches 0)
            1 = precondition check error
            2 = preconditions unmet, SKIP
            3 = real-machine items pending
NOTE: This file is deliberately ASCII-only (Windows PowerShell 5.1 + UTF-8 no-BOM
      would otherwise misinterpret non-ASCII characters). Chinese wording lives in
      docs/F-ACCEPTANCE-CHECKLIST.md and ui/STATES.md.
#>
param(
  [switch]$ChecklistOnly,
  [string]$ProjectRoot = "C:\workspace\default\remote-desktop-kvm",
  [string]$LauncherExe = "",
  [string]$AppStreamExe = ""
)

$ErrorActionPreference = 'Stop'
$checklist = @(
  @{ Id = 'G1';        Title = 'KVM zero regression';   Judge = 'C15/D10 baseline unchanged; hotkey + cross-DPI no jump' },
  @{ Id = 'G2';        Title = 'Mapped window usable';  Judge = 'A notepad -> B attach -> live frame -> input acts on A only' },
  @{ Id = 'F10';       Title = 'Child window follow';   Judge = 'Save-As dialog visible/clickable; level-2 dialog + dropdown visible; cross-process hint' },
  @{ Id = 'F11-min';   Title = 'Minimize hold';         Judge = 'A minimized -> B frame keeps; WGC still produces frames; restore undoes hold' },
  @{ Id = 'F11-full';  Title = 'Exclusive fullscreen';  Judge = 'target fullscreen -> auto detach -> suggest RemoteFull' },
  @{ Id = 'F13-secure';Title = 'Secure desktop deny';   Judge = 'UAC/lock screen attach -> explicit deny hint, not black frame' },
  @{ Id = 'F13-admin'; Title = 'Admin window warning';  Judge = 'high IL window warns but allows; strict mode denies' },
  @{ Id = 'F13-cross'; Title = 'Cross-process hint';    Judge = 'explorer-hosted dialog shows out-of-scope hint' },
  @{ Id = 'F8-dpi';    Title = 'Mixed DPI accuracy';    Judge = 'DPI 96/144 click error <= 2px (own timestamps)' },
  @{ Id = 'V1';        Title = 'Panel attach';          Judge = 'Ctrl+Alt+M -> pick window -> attach -> close detaches' },
  @{ Id = 'V3';        Title = 'Shortcut launch';       Judge = '.kvmapp double-click -> A launches -> auto attach; same seq not re-CreateProcess' },
  @{ Id = 'R-APP-1/2'; Title = 'Multi-peer';            Judge = 'peer switch changes list; mount bound to (dev,id); cross-peer only hints' }
)

Write-Host "Stage F acceptance skeleton - $($checklist.Count) assertion points"
Write-Host "Rule: unit pass != real-machine pass. No auto-checkbox.`n"

if ($ChecklistOnly) {
  foreach ($c in $checklist) { Write-Host "  [ ] $($c.Id) $($c.Title) - $($c.Judge)" }
  Write-Host "`nFull criteria: docs/F-ACCEPTANCE-CHECKLIST.md"
  exit 3
}

$blockers = @()
if (-not (Test-Path $ProjectRoot)) { $blockers += "Project root missing: $ProjectRoot" }
$manifest = Join-Path $ProjectRoot "docs/F-ACCEPTANCE-CHECKLIST.md"
if (-not (Test-Path $manifest)) { $blockers += "Missing checklist: $manifest" }

$bridgeSrc = Join-Path $ProjectRoot "bridge/src/lib.rs"
if (Test-Path $bridgeSrc) {
  $lastWrite = (Get-Item $bridgeSrc).LastWriteTime
  Write-Host "bridge/src/lib.rs last write: $lastWrite"
  $staleMinutes = ((Get-Date) - $lastWrite).TotalMinutes
  if ($staleMinutes -lt 30) {
    $blockers += "D10 session may still be writing bridge (change within $([int]$staleMinutes) min); wait for settle before stage B"
  }
}
if ([string]::IsNullOrWhiteSpace($LauncherExe)) {
  $blockers += "-LauncherExe not given (v0.1.1 MSI does NOT contain stage F runtime)"
}
if ([string]::IsNullOrWhiteSpace($AppStreamExe)) {
  $blockers += "-AppStreamExe not given (WGC capture process not implemented yet)"
}

foreach ($c in $checklist) { Write-Host "  [ ] $($c.Id) $($c.Title) - $($c.Judge)" }

if ($blockers.Count -gt 0) {
  Write-Host "`n=== Preconditions unmet, SKIP (exit 2) ==="
  $blockers | ForEach-Object { Write-Host "  - $_" }
  Write-Host "`nReal blockers: bridge routes / WGC capture / SendInput injection / tray UI not wired into launcher."
  Write-Host "75 pure-logic unit tests are NOT a real-machine pass. See docs/F-APP-MAPPING-IMPLEMENTATION.md"
  exit 2
}

Write-Host "`nPreconditions met. Operator must execute docs/F-ACCEPTANCE-CHECKLIST.md on two-PC setup and record evidence."
Write-Host "This skeleton never auto-checks items; operator checks the markdown manually."
exit 3
