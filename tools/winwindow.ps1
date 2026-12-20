# Window geometry capture/restore for the Rune install script (tools/rune.sh): remember where the
# running instance's window is, so a relaunch reopens at the same size/position (and maximized
# state) instead of the default placement.
param(
    [string]$Name = "jasktv-rune",
    [switch]$Get,
    [string]$Set
)

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Diagnostics;
using System.Threading;

public static class WinGeom {
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int n);

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public static string Get(string name) {
        foreach (var p in Process.GetProcessesByName(name)) {
            var h = p.MainWindowHandle;
            if (h != IntPtr.Zero) {
                RECT r;
                GetWindowRect(h, out r);
                return r.Left + " " + r.Top + " " + (r.Right - r.Left) + " " + (r.Bottom - r.Top) + " " + (IsZoomed(h) ? 1 : 0);
            }
        }
        return "";
    }

    public static bool Set(string name, int x, int y, int w, int hh, bool zoom) {
        for (int i = 0; i < 50; i++) {
            foreach (var p in Process.GetProcessesByName(name)) {
                var h = p.MainWindowHandle;
                if (h != IntPtr.Zero) {
                    MoveWindow(h, x, y, w, hh, true);
                    if (zoom) ShowWindow(h, 3); // SW_MAXIMIZE
                    return true;
                }
            }
            Thread.Sleep(200);
        }
        return false;
    }
}
'@

if ($Get) {
    [WinGeom]::Get($Name)
} elseif ($Set) {
    $v = $Set -split ' '
    if ($v.Count -ge 5) {
        [WinGeom]::Set($Name, [int]$v[0], [int]$v[1], [int]$v[2], [int]$v[3], $v[4] -eq '1') | Out-Null
    }
}
