<#
D10 END-TO-END real-machine smoke (the acceptance criterion):
  REAL Ctrl+ScrollLock keypress
    -> deskflow-core D9 hook emits hello/keyup(ctrl)/switch IPC
    -> bridge production (Win32Injector) consumes keyup+switch
    -> SendInput(VK_CONTROL up) physically releases the held Ctrl
    -> GetAsyncKeyState(VK_CONTROL) reads FREE

Both sides run together in session 1 on the real interactive desktop:
  - deskflow-core server with minimal config (Control+ScrollLock hotkey)
  - kvm-bridge.exe production binary listening on 127.0.0.1:38117

Negative control included: before pressing the hotkey, held Ctrl stays HELD.

Exit 0=pass, 1=fail. Always kills both processes and clears Ctrl in finally.
#>
$ErrorActionPreference = 'Stop'
$root = 'C:\workspace\default\remote-desktop-kvm'
$coreExe = Join-Path $root 'vendor\deskflow\build\bin\deskflow-core.exe'
$bridgeExe = Join-Path $root 'target\debug\kvm-bridge.exe'
$ini = 'C:/workspace/default/remote-desktop-kvm/tests/fixtures/d10-settings.ini'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class D10E2E {
  [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx,dy; public uint mouseData,dwFlags,time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk,wScan; public uint dwFlags,time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)] public struct HARDWAREINPUT { public uint uMsg; public ushort wParamL,wParamH; }
  [StructLayout(LayoutKind.Explicit)] public struct INPUT {
    [FieldOffset(0)] public uint type;
    [FieldOffset(8)] public MOUSEINPUT mi;
    [FieldOffset(8)] public KEYBDINPUT ki;
    [FieldOffset(8)] public HARDWAREINPUT hi;
  }
  [DllImport("user32.dll", SetLastError=true)] public static extern uint SendInput(uint n, INPUT[] p, int cb);
  [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vKey);
  const uint INPUT_KEYBOARD = 1, KEYEVENTF_KEYUP = 0x0002;
  const ushort VK_CONTROL = 0x11, VK_SCROLL = 0x91;

  static INPUT Key(ushort vk, bool up) {
    var a = new INPUT(); a.type = INPUT_KEYBOARD; a.ki.wVk = vk;
    if (up) a.ki.dwFlags = KEYEVENTF_KEYUP; return a;
  }
  public static uint CtrlDown(){var a=new INPUT[1];a[0]=Key(VK_CONTROL,false);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static uint CtrlUp(){var a=new INPUT[1];a[0]=Key(VK_CONTROL,true);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static uint ScrollDown(){var a=new INPUT[1];a[0]=Key(VK_SCROLL,false);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static uint ScrollUp(){var a=new INPUT[1];a[0]=Key(VK_SCROLL,true);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static bool CtrlHeld(){return (GetAsyncKeyState(VK_CONTROL) & 0x8000)!=0;}
}
'@

function CtrlState() { if ([D10E2E]::CtrlHeld()) { 'HELD' } else { 'FREE' } }
function Pass($m) { Write-Output ("[PASS] " + $m) }
function Fail($m) { Write-Output ("[FAIL] " + $m); throw $m }
function Start-Proc($exe, $argsStr) {
  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $exe; $psi.Arguments = $argsStr
  $psi.UseShellExecute = $false; $psi.CreateNoWindow = $true
  $psi.RedirectStandardOutput = $true; $psi.RedirectStandardError = $true
  $p = New-Object System.Diagnostics.Process; $p.StartInfo = $psi
  $p.Start() | Out-Null; return $p
}

$bridge = $null; $core = $null
try {
  if (-not (Test-Path $bridgeExe)) { Fail "bridge not found: $bridgeExe" }
  if (-not (Test-Path $coreExe)) { Fail "deskflow-core not found: $coreExe" }

  $bridge = Start-Proc $bridgeExe ""
  Start-Sleep -Milliseconds 600
  if ($bridge.HasExited) { Fail ("bridge exited early, code=" + $bridge.ExitCode) }
  Pass "bridge production listening on 38117"

  $core = Start-Proc $coreExe "server --settings $ini --new-instance"
  Start-Sleep -Seconds 2
  if ($core.HasExited) { Fail ("deskflow server exited early, code=" + $core.ExitCode) }
  Pass "deskflow server running with Control+ScrollLock hotkey"

  # Ensure initial Ctrl is released.
  [D10E2E]::CtrlUp() | Out-Null
  Start-Sleep -Milliseconds 100
  if ([D10E2E]::CtrlHeld()) { Fail "initial Ctrl not FREE" }
  Pass "initial Ctrl=FREE"

  # Physically press Ctrl (simulating held hotkey modifier).
  $dn = [D10E2E]::CtrlDown()
  Start-Sleep -Milliseconds 150
  if ($dn -ne 1 -or -not [D10E2E]::CtrlHeld()) { Fail "could not physically press Ctrl (ret=$dn, state=$(CtrlState))" }
  Pass "Ctrl pressed (Ctrl=HELD)"

  # Negative control: wait without firing hotkey; Ctrl must stay HELD.
  Start-Sleep -Milliseconds 500
  if (-not [D10E2E]::CtrlHeld()) { Fail "Ctrl self-released without hotkey - test invalid" }
  Pass "negative control: Ctrl stays HELD without hotkey"

  # Real hotkey: tap ScrollLock while Ctrl held -> deskflow hook -> bridge.
  [D10E2E]::ScrollDown() | Out-Null
  Start-Sleep -Milliseconds 80
  [D10E2E]::ScrollUp() | Out-Null
  Start-Sleep -Milliseconds 600
  $after = [D10E2E]::CtrlHeld()
  Write-Output ("after real Ctrl+ScrollLock hotkey Ctrl=" + (CtrlState))

  # Release any leftover state before judging.
  [D10E2E]::CtrlUp() | Out-Null

  if ($after) { Fail "Ctrl still HELD after hotkey - bridge did not release residual Ctrl" }
  Pass "Ctrl=FREE after real hotkey - bridge released residual Ctrl (END-TO-END PASS)"
  Write-Output "E2E_RESULT=PASS"
} finally {
  if ($core -ne $null -and -not $core.HasExited) { $core.Kill() }
  if ($bridge -ne $null -and -not $bridge.HasExited) { $bridge.Kill() }
  [D10E2E]::CtrlUp() | Out-Null
}
