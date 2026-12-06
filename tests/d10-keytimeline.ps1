<#
D10 timeline: with bridge + deskflow running, hold Ctrl, fire the REAL hotkey,
then sample Ctrl state every 50ms for 3s to detect transient release/re-press.
#>
$ErrorActionPreference='Stop'
$root='C:\workspace\default\remote-desktop-kvm'
$coreExe=Join-Path $root 'vendor\deskflow\build\bin\deskflow-core.exe'
$bridgeExe=Join-Path $root 'target\debug\kvm-bridge.exe'
$ini='C:/workspace/default/remote-desktop-kvm/tests/fixtures/d10-settings.ini'
Add-Type -TypeDefinition @'
using System;using System.Runtime.InteropServices;
public static class KT{
 [StructLayout(LayoutKind.Sequential)]public struct MI{public int dx,dy;public uint md,fl,t;public IntPtr ex;}
 [StructLayout(LayoutKind.Sequential)]public struct KI{public ushort vk,scan;public uint fl,t;public IntPtr ex;}
 [StructLayout(LayoutKind.Sequential)]public struct HI{public uint m;public ushort pl,ph;}
 [StructLayout(LayoutKind.Explicit)]public struct IN{[FieldOffset(0)]public uint t;[FieldOffset(8)]public MI mi;[FieldOffset(8)]public KI ki;[FieldOffset(8)]public HI hi;}
 [DllImport("user32.dll",SetLastError=true)]public static extern uint SendInput(uint n,IN[] p,int cb);
 [DllImport("user32.dll")]public static extern short GetAsyncKeyState(int v);
 const uint KB=1,UP=0x0002;const ushort CTRL=0x11,SCROLL=0x91;
 static IN K(ushort vk,bool up){var a=new IN();a.t=KB;a.ki.vk=vk;if(up)a.ki.fl=UP;return a;}
 public static uint CD(){var a=new IN[1];a[0]=K(CTRL,false);return SendInput(1,a,Marshal.SizeOf(typeof(IN)));}
 public static uint CU(){var a=new IN[1];a[0]=K(CTRL,true);return SendInput(1,a,Marshal.SizeOf(typeof(IN)));}
 public static uint SD(){var a=new IN[1];a[0]=K(SCROLL,false);return SendInput(1,a,Marshal.SizeOf(typeof(IN)));}
 public static uint SU(){var a=new IN[1];a[0]=K(SCROLL,true);return SendInput(1,a,Marshal.SizeOf(typeof(IN)));}
 public static bool Held(){return (GetAsyncKeyState(CTRL)&0x8000)!=0;}
}
'@
function Start-Proc($e,$a){$p=New-Object System.Diagnostics.ProcessStartInfo;$p.FileName=$e;$p.Arguments=$a;$p.UseShellExecute=$false;$p.CreateNoWindow=$true;$p.RedirectStandardOutput=$true;$p.RedirectStandardError=$true;$q=New-Object System.Diagnostics.Process;$q.StartInfo=$p;$q.Start()|Out-Null;return $q}
$b=$null;$c=$null
try{
 $b=Start-Proc $bridgeExe "";Start-Sleep -Milliseconds 600
 $c=Start-Proc $coreExe "server --settings $ini --new-instance";Start-Sleep -Seconds 2
 [KT]::CU()|Out-Null;Start-Sleep -Milliseconds 100
 [KT]::CD()|Out-Null;Start-Sleep -Milliseconds 200
 Write-Output ("before hotkey Held=" + [KT]::Held())
 [KT]::SD()|Out-Null;Start-Sleep -Milliseconds 80;[KT]::SU()|Out-Null
 $seq='';for($i=0;$i -lt 60;$i++){if([KT]::Held()){$seq+='H'}else{$seq+='_'};Start-Sleep -Milliseconds 50}
 Write-Output ("timeline(50ms x60, 3s): " + $seq)
 [KT]::CU()|Out-Null
}finally{if($c -ne $null -and -not $c.HasExited){$c.Kill()};if($b -ne $null -and -not $b.HasExited){$b.Kill()};[KT]::CU()|Out-Null}
