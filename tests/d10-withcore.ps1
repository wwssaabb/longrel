$ErrorActionPreference='Stop'
$root='C:\workspace\default\remote-desktop-kvm'
$coreExe=Join-Path $root 'vendor\deskflow\build\bin\deskflow-core.exe'
$bridgeExe=Join-Path $root 'target\debug\kvm-bridge.exe'
$ini='C:/workspace/default/remote-desktop-kvm/tests/fixtures/d10-settings.ini'
Add-Type -TypeDefinition @'
using System;using System.Runtime.InteropServices;
public static class WC{
 [StructLayout(LayoutKind.Sequential)]public struct MI{public int dx,dy;public uint md,fl,t;public IntPtr ex;}
 [StructLayout(LayoutKind.Sequential)]public struct KI{public ushort vk,scan;public uint fl,t;public IntPtr ex;}
 [StructLayout(LayoutKind.Sequential)]public struct HI{public uint m;public ushort pl,ph;}
 [StructLayout(LayoutKind.Explicit)]public struct IN{[FieldOffset(0)]public uint t;[FieldOffset(8)]public MI mi;[FieldOffset(8)]public KI ki;[FieldOffset(8)]public HI hi;}
 [DllImport("user32.dll",SetLastError=true)]public static extern uint SendInput(uint n,IN[] p,int cb);
 [DllImport("user32.dll")]public static extern short GetAsyncKeyState(int v);
 const uint KB=1,UP=0x0002;const ushort CTRL=0x11;
 static IN K(ushort vk,bool up){var a=new IN();a.t=KB;a.ki.vk=vk;if(up)a.ki.fl=UP;return a;}
 public static uint CD(){var a=new IN[1];a[0]=K(CTRL,false);return SendInput(1,a,Marshal.SizeOf(typeof(IN)));}
 public static uint CU(){var a=new IN[1];a[0]=K(CTRL,true);return SendInput(1,a,Marshal.SizeOf(typeof(IN)));}
 public static bool Held(){return (GetAsyncKeyState(CTRL)&0x8000)!=0;}
}
'@
function Start-P($e,$a){$p=New-Object System.Diagnostics.ProcessStartInfo;$p.FileName=$e;if($a){$p.Arguments=$a};$p.UseShellExecute=$false;$p.CreateNoWindow=$true;$q=New-Object System.Diagnostics.Process;$q.StartInfo=$p;$q.Start()|Out-Null;return $q}
function SendBatch($lines){$c=New-Object System.Net.Sockets.TcpClient;$c.Connect('127.0.0.1',38117);$s=$c.GetStream();$payload=($lines -join "`n")+"`n";$b=[Text.Encoding]::ASCII.GetBytes($payload);$s.Write($b,0,$b.Length);$s.Flush();Start-Sleep -Milliseconds 100;$c.Close()}
$b=$null;$c=$null
try{
 $b=Start-P $bridgeExe "";Start-Sleep -Milliseconds 700
 $c=Start-P $coreExe "server --settings $ini --new-instance";Start-Sleep -Seconds 2
 Write-Output ("both running: bridge=" + (-not $b.HasExited) + " core=" + (-not $c.HasExited))
 [WC]::CU()|Out-Null;Start-Sleep -Milliseconds 100
 [WC]::CD()|Out-Null;Start-Sleep -Milliseconds 200
 Write-Output ("after CD Held=" + [WC]::Held())
 # Deskflow running, but NO hotkey pressed; replay same IPC
 SendBatch @('{"type":"hello","role":"controller","seq":0}','{"type":"keyup","key":"ctrl","seq":1}','{"type":"switch","to":"remote","seq":2}')
 Start-Sleep -Milliseconds 500
 Write-Output ("deskflow running + manual IPC Held=" + [WC]::Held())
 [WC]::CU()|Out-Null
}finally{if($c -ne $null -and -not $c.HasExited){$c.Kill()};if($b -ne $null -and -not $b.HasExited){$b.Kill()};[WC]::CU()|Out-Null}
