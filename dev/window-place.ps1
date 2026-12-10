# Finds my test copy of LS Code's window and reports, moves, maximizes or closes it the way a user would.
param([string]$do = "rect", [int]$x = 0, [int]$y = 0, [int]$w = 0, [int]$h = 0)
Add-Type @"
using System; using System.Runtime.InteropServices;
public class W {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr SendMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);
}
"@
$p = Get-Process lscode -ErrorAction SilentlyContinue | Where-Object { $_.Path -like '*Lscode\target\debug*' -and $_.MainWindowHandle -ne 0 } | Select-Object -First 1
if (-not $p) { "no window"; exit 1 }
$hwnd = $p.MainWindowHandle
switch ($do) {
  "move" { [W]::ShowWindow($hwnd, 9) | Out-Null; [W]::MoveWindow($hwnd, $x, $y, $w, $h, $true) | Out-Null }
  "max" { [W]::ShowWindow($hwnd, 3) | Out-Null }
  "close" { [W]::PostMessage($hwnd, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null; "closed"; exit 0 }
  "icon" { $big = [W]::SendMessage($hwnd, 0x007F, [IntPtr]1, [IntPtr]::Zero); $small = [W]::SendMessage($hwnd, 0x007F, [IntPtr]0, [IntPtr]::Zero); "taskbar icon set: " + ($big -ne [IntPtr]::Zero) + ", corner icon set: " + ($small -ne [IntPtr]::Zero); exit 0 }
}
Start-Sleep -Milliseconds 900
$r = New-Object W+RECT
[W]::GetWindowRect($hwnd, [ref]$r) | Out-Null
"{0},{1} {2}x{3} max={4}" -f $r.L, $r.T, ($r.R - $r.L), ($r.B - $r.T), [W]::IsZoomed($hwnd)
