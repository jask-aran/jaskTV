param([string]$do,[int]$id=0,[string]$name,[int]$x=0,[int]$y=0,[int]$w=1500,[int]$h=950,[string]$start='library',[string]$profile='',[string]$exe='jasktv-rune.exe')
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;using System.Text;using System.Collections.Generic;using System.Runtime.InteropServices;
public static class G{
[DllImport("user32.dll")]public static extern bool SetProcessDPIAware();
[DllImport("user32.dll")]public static extern bool IsZoomed(IntPtr h);
[DllImport("user32.dll")]public static extern bool ShowWindow(IntPtr h,int c);
[DllImport("user32.dll")]public static extern bool PrintWindow(IntPtr h,IntPtr dc,uint f);
[DllImport("user32.dll")]public static extern bool PostMessage(IntPtr h,uint m,IntPtr w,IntPtr l);
[DllImport("user32.dll")]public static extern bool SetWindowPos(IntPtr h,IntPtr a,int x,int y,int w,int hh,uint f);
[DllImport("dwmapi.dll")]public static extern int DwmGetWindowAttribute(IntPtr h,int a,out int v,int s);
public struct R{public int l,t,r,b;}
[DllImport("user32.dll")]public static extern bool GetWindowRect(IntPtr h,out R r);
[DllImport("user32.dll")]public static extern IntPtr GetDlgItem(IntPtr h,int i);
[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern IntPtr SendMessage(IntPtr h,uint m,IntPtr w,string l);
[DllImport("user32.dll")]public static extern bool EnumChildWindows(IntPtr h,P p,IntPtr l);
[DllImport("user32.dll")]public static extern int GetDlgCtrlID(IntPtr h);
public static IntPtr Find(IntPtr top,string cls,int id){IntPtr f=IntPtr.Zero;EnumChildWindows(top,(h,l)=>{var c=new StringBuilder(99);GetClassName(h,c,99);if(c.ToString()==cls&&(id<0||GetDlgCtrlID(h)==id)){f=h;return false;}return true;},IntPtr.Zero);return f;}
public delegate bool P(IntPtr h,IntPtr l);
[DllImport("user32.dll")]public static extern bool EnumWindows(P p,IntPtr l);
[DllImport("user32.dll")]public static extern uint GetWindowThreadProcessId(IntPtr h,out uint p);
[DllImport("user32.dll")]public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern int GetWindowText(IntPtr h,StringBuilder s,int n);
[DllImport("user32.dll",CharSet=CharSet.Unicode)]public static extern int GetClassName(IntPtr h,StringBuilder s,int n);
public static List<string> All(uint pid){var o=new List<string>();EnumWindows((h,l)=>{uint p;GetWindowThreadProcessId(h,out p);if(p==pid&&IsWindowVisible(h)){var t=new StringBuilder(200);GetWindowText(h,t,200);var c=new StringBuilder(200);GetClassName(h,c,200);R r;GetWindowRect(h,out r);o.Add(h.ToInt64()+"|"+c+"|"+t+"|"+r.l+","+r.t+","+(r.r-r.l)+","+(r.b-r.t));}return true;},IntPtr.Zero);return o;}
}
'@
[G]::SetProcessDPIAware()|Out-Null
$B=$PSScriptRoot
if($do -eq 'start'){
 $env:JASKTV_START=$start
 if($profile){ $env:JASKTV_CORE_DIR="$profile\core" }
 $p=Start-Process "$B\$exe" -WorkingDirectory $B -RedirectStandardError "$B\lib.err" -RedirectStandardOutput "$B\lib.out" -PassThru; $c=1
 for($i=0;$i -lt 100;$i++){ Start-Sleep -Milliseconds 50; $p.Refresh(); if($p.MainWindowHandle -ne 0){ [G]::DwmGetWindowAttribute($p.MainWindowHandle,14,[ref]$c,4)|Out-Null; if($c -eq 0){break} } }
 [G]::SetWindowPos($p.MainWindowHandle,[IntPtr]::Zero,-1970,20,$w,$h,0x0014)|Out-Null
 Set-Content "$B\trial.pid" $p.Id
 # Never on the main screen: put it left again if it opens maximised or moves in its first seconds, and close it if it won't stay.
 $r=New-Object G+R
 for($i=0;$i -lt 30;$i++){ if([G]::IsZoomed($p.MainWindowHandle)){ [G]::ShowWindow($p.MainWindowHandle,4)|Out-Null }
  [G]::GetWindowRect($p.MainWindowHandle,[ref]$r)|Out-Null; if($r.l -ne -1970){ [G]::SetWindowPos($p.MainWindowHandle,[IntPtr]::Zero,-1970,20,$w,$h,0x0014)|Out-Null }; Start-Sleep -Milliseconds 100 }
 [G]::GetWindowRect($p.MainWindowHandle,[ref]$r)|Out-Null; Set-Content "$B\trial.at" "$($r.l),$($r.t),$($r.r-$r.l),$($r.b-$r.t)"
 if($r.r -gt 0){ Stop-Process -Id $p.Id -Force; Set-Content "$B\trial.at" 'closed: it was on the main screen' }
 "pid $($p.Id)"; exit }
$all=[G]::All($id)
if($do -eq 'list'){ $all; exit }
$main=(Get-Process -Id $id).MainWindowHandle
if($do -eq 'shot'){ foreach($l in $all){ $q=$l.Split('|'); if($name -like '*dialog*' -and $q[1] -ne '#32770'){continue}; if($name -notlike '*dialog*' -and [int64]$q[0] -ne $main.ToInt64()){continue}
  $r=$q[-1].Split(','); $bm=New-Object Drawing.Bitmap ([int]$r[2]),([int]$r[3]); $g=[Drawing.Graphics]::FromImage($bm); $dc=$g.GetHdc(); $null=[G]::PrintWindow([IntPtr][int64]$q[0],$dc,2); $g.ReleaseHdc($dc); $bm.Save("$B\shots\lib\$name.png"); "$name $($r[2])x$($r[3])" } }
if($do -eq 'click'){ $xy=[IntPtr]($x -bor ($y -shl 16)); [G]::PostMessage($main,0x0200,[IntPtr]0,$xy)|Out-Null; Start-Sleep -Milliseconds 150; [G]::PostMessage($main,0x0201,[IntPtr]1,$xy)|Out-Null; Start-Sleep -Milliseconds 60; [G]::PostMessage($main,0x0202,[IntPtr]0,$xy)|Out-Null }
if($do -eq 'pick'){ foreach($l in $all){ $q=$l.Split('|'); if($q[1] -eq '#32770'){ $d=[IntPtr][int64]$q[0]; $e=[G]::Find($d,'Edit',1152); $ok=[G]::Find($d,'Button',1); "edit $e ok $ok"; [G]::SendMessage($e,0x000C,[IntPtr]0,$name)|Out-Null; Start-Sleep -Milliseconds 200; [G]::PostMessage($ok,0x00F5,[IntPtr]0,[IntPtr]0)|Out-Null } } }
if($do -eq 'move'){ $xy=[IntPtr]($x -bor ($y -shl 16)); [G]::PostMessage($main,0x0200,[IntPtr]0,$xy)|Out-Null }
if($do -eq 'menu'){ $xy=[IntPtr]($x -bor ($y -shl 16)); [G]::PostMessage($main,0x0200,[IntPtr]0,$xy)|Out-Null; Start-Sleep -Milliseconds 150; [G]::PostMessage($main,0x0204,[IntPtr]2,$xy)|Out-Null; Start-Sleep -Milliseconds 60; [G]::PostMessage($main,0x0205,[IntPtr]0,$xy)|Out-Null }
if($do -eq 'type'){ foreach($ch in $name.ToCharArray()){ [G]::PostMessage($main,0x0102,[IntPtr][int]$ch,[IntPtr]1)|Out-Null; Start-Sleep -Milliseconds 45 } }
if($do -eq 'wheel'){ $xy=[IntPtr]((($y+20) -shl 16) -bor (($x-1970) -band 0xFFFF)); for($i=0;$i -lt $w;$i++){ [G]::PostMessage($main,0x020A,[IntPtr]([int]$h -shl 16),$xy)|Out-Null; Start-Sleep -Milliseconds 40 } }
if($do -eq 'film'){ $dir="$B\shots\film"; Remove-Item $dir -Recurse -Force -ErrorAction SilentlyContinue; New-Item -ItemType Directory $dir|Out-Null; $t=[Diagnostics.Stopwatch]::StartNew(); $n=0; $r=New-Object G+R; [G]::GetWindowRect($main,[ref]$r)|Out-Null; $ww=$r.r-$r.l; $hh=$r.b-$r.t
 while($t.Elapsed.TotalSeconds -lt $w -and -not (Test-Path "$B\film-stop")){ $bm=New-Object Drawing.Bitmap $ww,$hh; $g=[Drawing.Graphics]::FromImage($bm); $dc=$g.GetHdc(); $null=[G]::PrintWindow($main,$dc,2); $g.ReleaseHdc($dc)
  foreach($l in [G]::All($id)){ $q=$l.Split('|'); if($q[1] -eq '#32770'){ $v=$q[-1].Split(','); $b2=New-Object Drawing.Bitmap ([int]$v[2]),([int]$v[3]); $g2=[Drawing.Graphics]::FromImage($b2); $d2=$g2.GetHdc(); $null=[G]::PrintWindow([IntPtr][int64]$q[0],$d2,2); $g2.ReleaseHdc($d2); $g.DrawImage($b2,[int](($ww-[int]$v[2])/2),[int](($hh-[int]$v[3])/2),[int]$v[2],[int]$v[3]); $g2.Dispose(); $b2.Dispose() } }
  $ms=[int]$t.Elapsed.TotalMilliseconds; $bm.Save(("$dir\{0:D6}.jpg" -f $ms),[Drawing.Imaging.ImageFormat]::Jpeg); $g.Dispose(); $bm.Dispose(); $n++; Start-Sleep -Milliseconds 15 }; "$n frames" }
if($do -eq 'cancel'){ foreach($l in $all){ $q=$l.Split('|'); if($q[1] -eq '#32770'){ [G]::PostMessage([IntPtr][int64]$q[0],0x0010,[IntPtr]0,[IntPtr]0)|Out-Null; 'closed' } } }
if($do -eq 'end'){ Stop-Process -Id $id -Force }

function At($s){ $v=$s.Split(','); [IntPtr]([int]$v[0] -bor ([int]$v[1] -shl 16)) }
if($do -eq 'seq'){ foreach($step in $name.Split(';')){ $a=$step.Trim().Split(' ')
 switch($a[0]){
  'sleep' { Start-Sleep -Milliseconds ([int]$a[1]) }
  'move' { [G]::PostMessage($main,0x0200,[IntPtr]0,(At $a[1]))|Out-Null }
  'click' { $xy=At $a[1]; [G]::PostMessage($main,0x0200,[IntPtr]0,$xy)|Out-Null; Start-Sleep -Milliseconds 120; [G]::PostMessage($main,0x0201,[IntPtr]1,$xy)|Out-Null; Start-Sleep -Milliseconds 60; [G]::PostMessage($main,0x0202,[IntPtr]0,$xy)|Out-Null }
  'drag' { $f=$a[1].Split(','); $to=$a[2].Split(','); [G]::PostMessage($main,0x0200,[IntPtr]0,(At $a[1]))|Out-Null; Start-Sleep -Milliseconds 80; [G]::PostMessage($main,0x0201,[IntPtr]1,(At $a[1]))|Out-Null
    for($i=1;$i -le 20;$i++){ $px=[int]([int]$f[0]+([int]$to[0]-[int]$f[0])*$i/20); [G]::PostMessage($main,0x0200,[IntPtr]1,(At "$px,$($f[1])"))|Out-Null; Start-Sleep -Milliseconds 16 }
    Start-Sleep -Milliseconds 150; [G]::PostMessage($main,0x0202,[IntPtr]0,(At $a[2]))|Out-Null }
  'wheel' { $v=$a[1].Split(','); $xy=[IntPtr](((([int]$v[1])+20) -shl 16) -bor ((([int]$v[0])-1970) -band 0xFFFF)); for($i=0;$i -lt [int]$a[3];$i++){ [G]::PostMessage($main,0x020A,[IntPtr]([int]$a[2] -shl 16),$xy)|Out-Null; Start-Sleep -Milliseconds 40 } }
  'key' { $k=[int]$a[1]; [G]::PostMessage($main,0x0100,[IntPtr]$k,[IntPtr]0x01000001)|Out-Null; Start-Sleep -Milliseconds 40; [G]::PostMessage($main,0x0101,[IntPtr]$k,[IntPtr]([int64]0xC1000001))|Out-Null }
  'shot' { $r=New-Object G+R; [G]::GetWindowRect($main,[ref]$r)|Out-Null; $bm=New-Object Drawing.Bitmap ($r.r-$r.l),($r.b-$r.t); $g=[Drawing.Graphics]::FromImage($bm); $dc=$g.GetHdc(); $null=[G]::PrintWindow($main,$dc,2); $g.ReleaseHdc($dc); $bm.Save("$B\shots\lib\$($a[1]).png"); $a[1] } } } }
