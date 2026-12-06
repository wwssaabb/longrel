<#
D10 seq trace: capture ALL hook IPC from deskflow from server startup onward,
including any auto-hook at startup, then a real Ctrl+ScrollLock press.
Bridge is NOT running; a TCP probe on 38117 records every line with timestamps.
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
public static class D10Trace {
  [StructLayout(LayoutKind.Sequential)] public struct MOUSEINPUT { public int dx,dy; public uint mouseData,dwFlags,time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)] public struct KEYBDINPUT { public ushort wVk,wScan; public uint dwFlags,time; public IntPtr dwExtraInfo; }
  [StructLayout(LayoutKind.Sequential)] public struct HARDWAREINPUT { public uint uMsg; public ushort wParamL,wParamH; }
  [StructLayout(LayoutKind.Explicit)] public struct INPUT { [FieldOffset(0)] public uint type; [FieldOffset(8)] public MOUSEINPUT mi; [FieldOffset(8)] public KEYBDINPUT ki; [FieldOffset(8)] public HARDWAREINPUT hi; }
  [DllImport("user32.dll", SetLastError=true)] public static extern uint SendInput(uint n, INPUT[] p, int cb);
  const uint INPUT_KEYBOARD=1, KEYEVENTF_KEYUP=0x0002; const ushort VK_CONTROL=0x11, VK_SCROLL=0x91;
  static INPUT Key(ushort vk,bool up){var a=new INPUT();a.type=INPUT_KEYBOARD;a.ki.wVk=vk;if(up)a.ki.dwFlags=KEYEVENTF_KEYUP;return a;}
  public static uint CtrlDown(){var a=new INPUT[1];a[0]=Key(VK_CONTROL,false);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static uint CtrlUp(){var a=new INPUT[1];a[0]=Key(VK_CONTROL,true);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static uint ScrollDown(){var a=new INPUT[1];a[0]=Key(VK_SCROLL,false);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static uint ScrollUp(){var a=new INPUT[1];a[0]=Key(VK_SCROLL,true);return SendInput(1,a,Marshal.SizeOf(typeof(INPUT)));}
  public static ConcurrentQueue<string> Lines = new ConcurrentQueue<string>();
  static TcpListener listener;
  public static void StartProbe(){listener=new TcpListener(IPAddress.Loopback,38117);listener.Start();Thread t=new Thread(()=>{
    while(true){TcpClient c;try{c=listener.AcceptTcpClient();}catch{return;}
      var s=c.GetStream();var buf=new byte[4096];try{int n=s.Read(buf,0,buf.Length);if(n>0){string line=Encoding.ASCII.GetString(buf,0,n).Trim();foreach(var seg in line.Split('\n'))if(!string.IsNullOrWhiteSpace(seg))Lines.Enqueue(DateTime.Now.ToString("HH:mm:ss.fff")+" "+seg.Trim());}}catch{}c.Close();}
  });t.IsBackground=true;t.Start();}
  public static void StopProbe(){try{listener.Stop();}catch{}}
}
'@
function Dump($tag){Write-Output ("--- lines " + $tag + " ---");$x=$null;while([D10Trace]::Lines.TryDequeue([ref]$x)){Write-Output ("  " + $x)}}
function Start-Proc($exe,$a){$psi=New-Object System.Diagnostics.ProcessStartInfo;$psi.FileName=$exe;$psi.Arguments=$a;$psi.UseShellExecute=$false;$psi.CreateNoWindow=$true;$psi.RedirectStandardOutput=$true;$psi.RedirectStandardError=$true;$p=New-Object System.Diagnostics.Process;$p.StartInfo=$psi;$p.Start()|Out-Null;return $p}

$core=$null
try{
  [D10Trace]::StartProbe()
  $core=Start-Proc $exe "server --settings $ini --new-instance"
  Write-Output "server started, waiting 3s to capture startup hooks..."
  Start-Sleep -Seconds 3
  Dump "during startup"
  Write-Output "now pressing Ctrl+ScrollLock..."
  [D10Trace]::CtrlDown()|Out-Null;Start-Sleep -Milliseconds 150
  [D10Trace]::ScrollDown()|Out-Null;Start-Sleep -Milliseconds 80;[D10Trace]::ScrollUp()|Out-Null
  Start-Sleep -Milliseconds 200
  [D10Trace]::CtrlUp()|Out-Null
  Start-Sleep -Milliseconds 600
  Dump "after real hotkey"
}finally{
  [D10Trace]::StopProbe()
  if($core -ne $null -and -not $core.HasExited){$core.Kill()}
  [D10Trace]::CtrlUp()|Out-Null
}
