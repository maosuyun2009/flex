param([int]$TestPid,[string]$ExpectedExe)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class SelectDrag {
 [StructLayout(LayoutKind.Sequential)] public struct RECT { public int left,top,right,bottom; }
 [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
 [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h,out RECT r);
 [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h,ref RECT r);
 [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
 [DllImport("user32.dll",EntryPoint="PostMessageW")] public static extern bool PostMessage(IntPtr h,uint msg,IntPtr w,IntPtr l);
}
'@
[void][SelectDrag]::SetProcessDPIAware()
$p=Get-Process -Id $TestPid
if($p.Path -ne $ExpectedExe){throw 'Not the owned test executable'}
$h=$p.MainWindowHandle;if($h -eq 0){throw 'Test window not ready'}
$r=New-Object SelectDrag+RECT;[void][SelectDrag]::GetClientRect($h,[ref]$r)
$scale=[SelectDrag]::GetDpiForWindow($h)/96.0
function LPoint([int]$x,[int]$y){ return [IntPtr](($x -band 0xffff) -bor (($y -band 0xffff) -shl 16)) }
function SendMove([int]$x,[int]$y){ [void][SelectDrag]::PostMessage($h,0x200,[IntPtr]1,(LPoint $x $y)) }
$top=[int](($r.bottom-$r.top)*0.28); $bottom=[int](($r.bottom-$r.top)*0.86); $x=[int](220*$scale)
SendMove $x $bottom; Start-Sleep -Milliseconds 250
[void][SelectDrag]::PostMessage($h,0x201,[IntPtr]1,(LPoint $x $bottom)); Start-Sleep -Milliseconds 200
for($y=$bottom-8;$y -ge $top;$y-=8){ SendMove $x $y; Start-Sleep -Milliseconds 30 }
[void][SelectDrag]::PostMessage($h,0x20A,[IntPtr](120 -shl 16),(LPoint $x $top)); Start-Sleep -Milliseconds 250
[void][SelectDrag]::PostMessage($h,0x20A,[IntPtr](120 -shl 16),(LPoint $x $top)); Start-Sleep -Milliseconds 250
for($y=$bottom;$y -ge $top;$y-=8){ SendMove $x $y; Start-Sleep -Milliseconds 30 }
[void][SelectDrag]::PostMessage($h,0x202,[IntPtr]0,(LPoint $x $top)); Start-Sleep -Milliseconds 700
Write-Output 'DRAG_SENT'
