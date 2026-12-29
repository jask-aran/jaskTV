# mute.ps1 -id N -mute 1|0|-1 -secs S [-once]: mutes or unmutes that process in the mixer as soon as it has a sound; -1 only looks. The mixer remembers it: always put it back.
param([int]$id,[int]$mute=-1,[int]$secs=5,[switch]$once)
Add-Type @'
using System;using System.Runtime.InteropServices;
[ComImport,Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]public class DevEnum{}
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("A95664D2-9614-4F35-A746-DE8DB63617E6")]public interface IEnum{int a();int GetDefaultAudioEndpoint(int f,int r,out IDev d);}
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("D666063F-1587-4E43-81F1-B948E807363F")]public interface IDev{int Activate(ref Guid i,int c,IntPtr p,[MarshalAs(UnmanagedType.IUnknown)]out object o);}
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F")]public interface IMgr{int a();int b();int GetSessionEnumerator(out ISes e);}
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("E2F5BB11-0570-40CA-ACDD-3AA01277DEE8")]public interface ISes{int GetCount(out int n);int GetSession(int i,[MarshalAs(UnmanagedType.IUnknown)]out object s);}
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("bfb7ff88-7239-4fc9-8fa2-07c950be9c6d")]public interface ICtl{int a();int b();int c();int d();int e();int f();int g();int h();int i();int j();int k();int GetProcessId(out uint p);}
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("87CE5498-68D6-44E5-9215-6DA47EF883D8")]public interface IVol{int a(float f,IntPtr g);int GetMasterVolume(out float f);int SetMute(int m,IntPtr g);int GetMute(out int m);}
[InterfaceType(ComInterfaceType.InterfaceIsIUnknown),Guid("C02216F6-8C67-4B5B-9D00-D008E73E0064")]public interface IMet{int GetPeakValue(out float f);}
public static class L{public static string Go(int id,int mute){IDev d;((IEnum)new DevEnum()).GetDefaultAudioEndpoint(0,1,out d);var g=typeof(IMgr).GUID;object o;d.Activate(ref g,23,IntPtr.Zero,out o);ISes e;((IMgr)o).GetSessionEnumerator(out e);int n;e.GetCount(out n);string r="";
for(int i=0;i<n;i++){object s;e.GetSession(i,out s);uint p;((ICtl)s).GetProcessId(out p);if(id!=(int)p)continue;int m;if(mute>=0)((IVol)s).SetMute(mute,IntPtr.Zero);((IVol)s).GetMute(out m);r+=p+" muted "+m+" ";}return r;}}
'@
$end=(Get-Date).AddSeconds($secs); $said=''
while((Get-Date) -lt $end){ $r=[L]::Go($id,$mute); if($r -and $r -ne $said){ $said=$r; $r }; if($r -and $once){ break }; Start-Sleep -Milliseconds 25 }
