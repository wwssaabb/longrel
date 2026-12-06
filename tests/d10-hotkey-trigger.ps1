<#
D10 trigger-side smoke: does a REAL Ctrl+ScrollLock keypress make deskflow-core
fire the D9 hook and emit hello/keyup/switch IPC to 127.0.0.1:38117?

This verifies the TRIGGER side (deskflow -> IPC). The CONSUMER side (IPC -> bridge
SendInput -> Ctrl released) is covered by d10-hotkey-smoke.ps1.

Steps:
  1. TCP probe listens on 127.0.0.1:38117, collects lines.
  2. Start deskflow-core server with minimal config registering Control+ScrollLock.
  3. SendInput: Ctrl down, ScrollLock down, ScrollLock up, Ctrl up.
  4. Assert probe received hello, keyup(ctrl), switch(remote).
Exit 0=pass, 1=fail. Always kills server in finally.
#>
$ErrorActionPreference = 'Stop'
$root = 'C:\workspace\default\remote-desktop-kvm'
$exe = Join-Path $root 'vendor\deskflow\build\bin\deskflow-core.exe'
$ini = 'C:/workspace/default/remote-desktop-kvm/tests/fixtures/d10-settings.ini'

Add-Type -TypeDefinition @'
using System;
using System.Collections.Concurrent;
using System.Net;
using System.Net.Sockets;
using System.Text;
using System.Threading;
using System.Runtime.InteropServices;

public static class D10Trigger {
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
  const uint INPUT_KEYBOARD = 1, KEYEVENTF_KEYUP = 0x0002;
  const ushort VK_CONTROL = 0x11, VK_SCROLL = 0x91;

  static INPUT Key(ushort vk, bool up) {
    var a = new INPUT(); a.type = INPUT_KEYBOARD; a.ki.wVk = vk;
    if (up) a.ki.dwFlags = KEYEVENTF_KEYUP;
    return a;
  }
  public static uint Tap(ushort vk) {
    var a = new INPUT[2]; a[0] = Key(vk,false); a[1] = Key(vk,true);
    return SendInput(2, a, Marshal.SizeOf(typeof(INPUT)));
  }
  public static uint CtrlDown() { var a = new INPUT[1]; a[0]=Key(VK_CONTROL,false); return SendInput(1,a,Marshal.SizeOf(typeof(INPUT))); }
  public static uint CtrlUp() { var a = new INPUT[1]; a[0]=Key(VK_CONTROL,true); return SendInput(1,a,Marshal.SizeOf(typeof(INPUT))); }
  public static uint ScrollDown() { var a = new INPUT[1]; a[0]=Key(VK_SCROLL,false); return SendInput(1,a,Marshal.SizeOf(typeof(INPUT))); }
  public static uint ScrollUp() { var a = new INPUT[1]; a[0]=Key(VK_SCROLL,true); return SendInput(1,a,Marshal.SizeOf(typeof(INPUT))); }

  public static ConcurrentQueue<string> Lines = new ConcurrentQueue<string>();
  static TcpListener listener;
  public static void StartProbe() {
    listener = new TcpListener(IPAddress.Loopback, 38117);
    listener.Start();
    Thread t = new Thread(() => {
      while (true) {
        TcpClient c;
        try { c = listener.AcceptTcpClient(); } catch { return; }
        // Each hook line arrives on a fresh connection; read one line.
        var s = c.GetStream();
        var buf = new byte[4096];
        try {
          int n = s.Read(buf, 0, buf.Length);
          if (n > 0) {
            string line = Encoding.ASCII.GetString(buf, 0, n).Trim();
            foreach (var seg in line.Split('\n')) if (!string.IsNullOrWhiteSpace(seg)) Lines.Enqueue(seg.Trim());
          }
        } catch {}
        c.Close();
      }
    });
    t.IsBackground = true; t.Start();
  }
  public static void StopProbe() { try { listener.Stop(); } catch {} }
}
'@

function Pass($m) { Write-Output ("[PASS] " + $m) }
function Fail($m) { Write-Output ("[FAIL] " + $m); throw $m }

$server = $null
try {
  [D10Trigger]::StartProbe()
  Write-Output "TCP probe listening on 127.0.0.1:38117"

  $psi = New-Object System.Diagnostics.ProcessStartInfo
  $psi.FileName = $exe
  $psi.Arguments = "server --settings $ini --new-instance"
  $psi.UseShellExecute = $false
  $psi.CreateNoWindow = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $server = New-Object System.Diagnostics.Process
  $server.StartInfo = $psi
  $server.Start() | Out-Null
  Write-Output ("deskflow server PID=" + $server.Id)
  Start-Sleep -Seconds 2
  if ($server.HasExited) { Fail ("deskflow server exited early, code=" + $server.ExitCode) }
  Pass "deskflow server running with Control+ScrollLock hotkey"

  # Drain any pre-existing lines.
  $dummy = $null
  while ([D10Trigger]::Lines.TryDequeue([ref]$dummy)) {}

  # Real keypress: hold Ctrl, tap ScrollLock (fires system hotkey), release Ctrl.
  $r1 = [D10Trigger]::CtrlDown()
  Start-Sleep -Milliseconds 120
  $r2 = [D10Trigger]::ScrollDown()
  Start-Sleep -Milliseconds 80
  $r3 = [D10Trigger]::ScrollUp()
  Start-Sleep -Milliseconds 120
  $r4 = [D10Trigger]::CtrlUp()
  Write-Output ("SendInput returns: ctrlDown=$r1 scrollDown=$r2 scrollUp=$r3 ctrlUp=$r4")
  Start-Sleep -Milliseconds 800

  $seen = New-Object System.Collections.Generic.List[string]
  $x = $null
  while ([D10Trigger]::Lines.TryDequeue([ref]$x)) { $seen.Add($x) }
  Write-Output ("IPC lines received: " + $seen.Count)
  $seen | ForEach-Object { Write-Output ("  IPC> " + $_) }

  $hasHello = $seen | Where-Object { $_ -match '"type"\s*:\s*"hello"' }
  $hasKeyup = $seen | Where-Object { $_ -match '"type"\s*:\s*"keyup".*"key"\s*:\s*"ctrl"' }
  $hasSwitch = $seen | Where-Object { $_ -match '"type"\s*:\s*"switch"' }

  if (-not $hasHello) { Fail "no hello IPC from hook" }
  Pass "hook emitted hello"
  if (-not $hasKeyup) { Fail "no keyup(ctrl) IPC from hook" }
  Pass "hook emitted keyup(ctrl)"
  if (-not $hasSwitch) { Fail "no switch IPC from hook" }
  Pass "hook emitted switch(remote)"

  Pass "D9 hook trigger-side real-machine PASS (real Ctrl+ScrollLock fired IPC)"
  Write-Output "TRIGGER_RESULT=PASS"
} finally {
  [D10Trigger]::StopProbe()
  if ($server -ne $null -and -not $server.HasExited) { $server.Kill() }
  # Ensure no stuck modifier.
  [D10Trigger]::CtrlUp() | Out-Null
}
