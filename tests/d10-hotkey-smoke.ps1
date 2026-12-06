<#
D10 real-machine smoke: after Ctrl hotkey switch, is the held Ctrl physically released?
Chain verified (all on the real interactive desktop, session 1):
  1. Physically press Ctrl down (SendInput keydown, simulating a held hotkey modifier)
  2. Send D9 hook IPC triple: hello -> keyup(ctrl) -> switch(remote) to 127.0.0.1:38117
  3. bridge production Win32Injector executes SendInput(VK_CONTROL up) on switch
  4. GetAsyncKeyState(VK_CONTROL) must read 0 (high bit clear) => no residual Ctrl
Precondition: build bridge production binary first.
Exit code: 0 = pass; 1 = fail (prints measured values at each step).
#>
param(
  [string]$BridgeExe = "C:\workspace\default\remote-desktop-kvm\target\debug\kvm-bridge.exe"
)

$ErrorActionPreference = 'Stop'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class KvmNative {
  [StructLayout(LayoutKind.Sequential)]
  public struct MOUSEINPUT { public int dx, dy; public uint mouseData, dwFlags, time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)]
  public struct KEYBDINPUT { public ushort wVk, wScan; public uint dwFlags, time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)]
  public struct HARDWAREINPUT { public uint uMsg; public ushort wParamL, wParamH; }
  [StructLayout(LayoutKind.Explicit)]
  public struct INPUT {
    [FieldOffset(0)] public uint type;
    [FieldOffset(8)] public MOUSEINPUT mi;
    [FieldOffset(8)] public KEYBDINPUT ki;
    [FieldOffset(8)] public HARDWAREINPUT hi;
  }
  [DllImport("user32.dll", SetLastError=true)]
  public static extern uint SendInput(uint nInputs, INPUT[] pInputs, int cbSize);
  [DllImport("user32.dll")]
  public static extern short GetAsyncKeyState(int vKey);

  const uint INPUT_KEYBOARD = 1;
  const uint KEYEVENTF_KEYUP = 0x0002;
  const int VK_CONTROL = 0x11;

  public static uint KeyDown() {
    var a = new INPUT[1];
    a[0].type = INPUT_KEYBOARD;
    a[0].ki.wVk = VK_CONTROL;
    return SendInput(1, a, Marshal.SizeOf(typeof(INPUT)));
  }
  public static uint KeyUp() {
    var a = new INPUT[1];
    a[0].type = INPUT_KEYBOARD;
    a[0].ki.wVk = VK_CONTROL;
    a[0].ki.dwFlags = KEYEVENTF_KEYUP;
    return SendInput(1, a, Marshal.SizeOf(typeof(INPUT)));
  }
  public static bool CtrlHeld() { return (GetAsyncKeyState(VK_CONTROL) & 0x8000) != 0; }
}
'@

function CtrlState() { if ([KvmNative]::CtrlHeld()) { 'HELD' } else { 'FREE' } }
function Pass($msg) { Write-Output ("[PASS] " + $msg) }
function Fail($msg) { Write-Output ("[FAIL] " + $msg); throw $msg }

if (-not (Test-Path $BridgeExe)) { Fail "bridge not found: $BridgeExe" }

# Start bridge production binary (listens 127.0.0.1:38117) via .NET Process,
# avoiding Start-Process env-dictionary collision on duplicate proxy vars.
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = $BridgeExe
$psi.UseShellExecute = $false
$psi.CreateNoWindow = $true
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$bridge = New-Object System.Diagnostics.Process
$bridge.StartInfo = $psi
$bridge.Start() | Out-Null
Write-Output ("bridge PID=" + $bridge.Id)

Start-Sleep -Milliseconds 800
if ($bridge.HasExited) { Fail ("bridge exited early, exit=" + $bridge.ExitCode) }

# Ensure initial Ctrl is released.
[KvmNative]::KeyUp() | Out-Null
Start-Sleep -Milliseconds 100
if ([KvmNative]::CtrlHeld()) { Fail "initial Ctrl not FREE, environment disturbed" }
Pass "initial Ctrl=FREE"

# Step 1: physically press Ctrl down.
$downN = [KvmNative]::KeyDown()
Start-Sleep -Milliseconds 150
$heldAfterDown = [KvmNative]::CtrlHeld()
Write-Output ("SendInput(keydown) returned=" + $downN + ", after press Ctrl=" + (CtrlState))
if ($downN -ne 1) { Fail "SendInput keydown failed (returned $downN)" }
if (-not $heldAfterDown) { Fail "after physical Ctrl press, GetAsyncKeyState did not show HELD" }
Pass "physical Ctrl press effective (Ctrl=HELD)"

# Negative control: wait the same duration WITHOUT sending the hook. Ctrl must
# stay HELD. This proves any later release is caused by the bridge, not by the
# injected keydown self-expiring.
Start-Sleep -Milliseconds 400
$heldControl = [KvmNative]::CtrlHeld()
Write-Output ("negative control (no hook) Ctrl=" + (CtrlState))
if (-not $heldControl) { Fail "Ctrl self-released without hook - keydown is not sticky, test invalid" }
Pass "negative control: Ctrl stays HELD without hook (release must come from bridge)"

# Step 2: send D9 hook IPC triple (each on a new TCP connection, matching real hook).
function Send-Line($json) {
  $client = New-Object System.Net.Sockets.TcpClient
  $client.Connect('127.0.0.1', 38117)
  $stream = $client.GetStream()
  $bytes = [System.Text.Encoding]::ASCII.GetBytes($json + "`n")
  $stream.Write($bytes, 0, $bytes.Length)
  $stream.Flush()
  Start-Sleep -Milliseconds 80
  $client.Close()
}
try {
  Send-Line '{"type":"hello","role":"controller","seq":0}'
  Send-Line '{"type":"keyup","key":"ctrl","seq":1}'
  Send-Line '{"type":"switch","to":"remote","seq":2}'
  Pass "D9 hook IPC triple sent (hello/keyup/switch)"
} catch {
  Fail "send IPC failed: $_"
}

# Step 3: wait for bridge to run SendInput(keyup).
Start-Sleep -Milliseconds 400
$stateAfter = [KvmNative]::CtrlHeld()
Write-Output ("after hook Ctrl=" + (CtrlState))

# Step 4: cleanup - always release Ctrl regardless of outcome.
[KvmNative]::KeyUp() | Out-Null

if ($stateAfter) { Fail "after hook Ctrl still HELD - bridge did not physically release residual Ctrl" }
Pass "after hook Ctrl=FREE - bridge physically released residual Ctrl (D10 core chain real-machine PASS)"

if (-not $bridge.HasExited) { $bridge.Kill() }
Write-Output "SMOKE_RESULT=PASS"
