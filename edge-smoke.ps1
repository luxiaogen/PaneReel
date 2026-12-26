# Reuse the two normal forms, now detached, in a fresh instance of the packaged app.
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class EdgeProbe {
    [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
    public struct Bounds { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hwnd, int command);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr hwnd, int attr, out Bounds r, int len);
    public static Bounds Frame(IntPtr hwnd) {
        Bounds rect;
        Marshal.ThrowExceptionForHR(DwmGetWindowAttribute(hwnd, 9, out rect, 16));
        return rect;
    }
}
'@
function Get-Tile($handle) {
    (Invoke-Control windows).windows | Where-Object id -eq $handle
}
function Focus-Tile($handle) {
    Invoke-Control action focus-window --id $handle
    Wait-For "foreground $handle" { [Probe]::GetForegroundWindow().ToInt64() -eq $handle }
}
function Get-Count {
    [Probe]::GetProp($wide,'DriftTest.Minimizations').ToInt64()
}
function Test-Fit {
    if ([EdgeProbe]::IsIconic($wide) -or ![Probe]::IsWindowVisible($wide)) { return $false }
    $r = [EdgeProbe]::Frame($wide)
    $p = [EdgeProbe]::Frame($other)
    $r.Left -ge $p.Right -and $r.Right -le $screen.Right -and $r.Top -ge $screen.Top -and
        $r.Bottom -le $screen.Bottom -and ($r.Right - $r.Left) -ge ($minimum - 24)
}
function Test-Pin($win) {
    $win -and !$win.is_floating -and !$win.is_minimized -and $null -eq $win.layout.pos_in_scrolling_layout -and
        [Probe]::IsWindowVisible($win.id) -and ![EdgeProbe]::IsIconic($win.id)
}
function Write-Trace($label) {
    $w = Get-Tile $wide
    $r = [EdgeProbe]::Frame($wide)
    Write-Host "EDGE $label iconic=$([EdgeProbe]::IsIconic($wide)) count=$(Get-Count) x=$($w.layout.tile_pos_in_workspace_view[0]) w=$($w.layout.tile_size[0]) native=$($r.Left),$($r.Top),$($r.Right),$($r.Bottom) focus=$([Probe]::GetForegroundWindow())"
}
function Assert-Restored {
    $w = Get-Tile $wide
    $r = [EdgeProbe]::Frame($wide)
    $neighbor = [EdgeProbe]::Frame($id)
    $pin = Get-Tile $other
    $expectedLeft = $w.layout.tile_pos_in_workspace_view[0] + $w.layout.window_offset_in_tile[0]
    if (!(Test-Pin $pin) -or $pin.layout.tile_size[0] -ne $width -or
        $w.layout.tile_size[0] -ne $initialLayout.tile_size[0] -or
        [Math]::Abs($r.Left - $expectedLeft) -gt 2 -or
        [Math]::Abs(($r.Right - $r.Left) - $initialLayout.window_size[0]) -gt 2) {
        throw 'Pin, restored column width or native frame changed'
    }
    if ($w.is_floating -or $w.is_minimized -or $w.layout.pos_in_scrolling_layout[0] -ne 1 -or
        $w.layout.tile_pos_in_workspace_view[0] -lt $stripStart -or
        $w.layout.tile_pos_in_workspace_view[0] + $w.layout.tile_size[0] -gt $screen.Width -or
        !(Test-Fit) -or $r.Right -gt $neighbor.Left) { throw 'Restored tile overlaps or lost its strip position' }
}
function Move-ToEdge {
    if ([Probe]::GetForegroundWindow().ToInt64() -ne $id) { throw 'Lost foreground before scroll' }
    Invoke-Control action scroll-right
    Assert-AtEdge
}
function Assert-AtEdge {
    Wait-For 'partially exposed large window minimized by Drift' { [EdgeProbe]::IsIconic($wide) }
    Start-Sleep -Milliseconds 500
    $w = Get-Tile $wide
    $p = [EdgeProbe]::Frame($other)
    $exposed = $w.layout.tile_pos_in_workspace_view[0] + $w.layout.tile_size[0] - $stripStart
    Write-Trace 'at edge'
    Write-Host "SMOKE edge width=$exposed min=$minimum minimized=$(Get-Count) pinRight=$($p.Right)"
    if ($w.is_floating -or $w.layout.pos_in_scrolling_layout[0] -ne 1 -or
        $w.layout.tile_size[0] -ne $initialLayout.tile_size[0] -or $w.is_minimized -or $exposed -le 0 -or $exposed -ge $minimum -or
        ![EdgeProbe]::IsIconic($wide) -or !(Test-Pin (Get-Tile $other)) -or $p.Left -lt $screen.Left -or $p.Right -gt $screen.Right) {
        throw 'Expected an edge-owned minimize retaining its slot beside a visible pin'
    }
}
$screen = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
if ([EdgeProbe]::GetDpiForSystem() -ne 96 -or $screen.Left -ne 0) { throw 'Expected the cloud runner primary display at 100% scale' }
$fixed = [int]($screen.Width * 0.23)
$minimum = [int]($screen.Width * 0.40)
$large = $null
try {
    Start-DriftTest
    foreach ($handle in @($id,$other)) {
        Focus-Tile $handle
        Invoke-Control action move-column-to-first
    }
    Wait-For 'two distinct adjacent tiles' {
        (Get-Tile $other).layout.pos_in_scrolling_layout[0] -eq 1 -and (Get-Tile $id).layout.pos_in_scrolling_layout[0] -eq 2
    }
    Invoke-Control action set-column-width $fixed --id $other
    $width = (Get-Tile $other).layout.tile_size[0]
    if ([Math]::Abs($width - $fixed) -gt 16) { throw "Expected non-default width $fixed, got $width" }
    Invoke-Control action join-window-left --id $id
    Wait-For 'stack formed' {
        $a = (Get-Tile $id).layout.pos_in_scrolling_layout
        $b = (Get-Tile $other).layout.pos_in_scrolling_layout
        $a -and $b -and $a[0] -eq $b[0] -and $a[1] -ne $b[1]
    }
    Focus-Tile $id
    Invoke-Control action pin-column-left --id $id
    Wait-For 'both tiles pinned' { (Test-Pin (Get-Tile $id)) -and (Test-Pin (Get-Tile $other)) }
    Invoke-Control action unjoin-windows --id $id
    Wait-For 'detached tile inherited pinned width' {
        $tile = Get-Tile $id
        $pin = Get-Tile $other
        $a = [EdgeProbe]::Frame($id)
        $b = [EdgeProbe]::Frame($other)
        [Probe]::IsWindowVisible($id) -and ![EdgeProbe]::IsIconic($id) -and $a.Right -le $screen.Right -and
            $a.Top -ge $screen.Top -and $a.Bottom -le $screen.Bottom -and
            [Math]::Abs(($a.Right - $a.Left) - $tile.layout.window_size[0]) -le 2 -and
            (Test-Pin $pin) -and $tile.layout.pos_in_scrolling_layout[0] -eq 1 -and
            $tile.layout.tile_size[0] -eq $width -and $pin.layout.tile_size[0] -eq $width -and
            $a.Left -ge $b.Right -and [Math]::Abs(($a.Right - $a.Left) - ($b.Right - $b.Left)) -le 2
    }
    $pinLayout = (Get-Tile $other).layout
    $stripStart = $pinLayout.tile_pos_in_workspace_view[0] + $pinLayout.tile_size[0] + 8
    Write-Host "SMOKE inherited tile width=$width"
    $large = Start-Process powershell.exe -ArgumentList '-NoProfile','-STA','-File',"$PSScriptRoot\wide-form.ps1",$minimum -NoNewWindow -PassThru
    Wait-For 'minimum-size form opened' { [Probe]::FindWindow([IntPtr]::Zero,'Drift wide fixture') -ne [IntPtr]::Zero }
    $wide = [Probe]::FindWindow([IntPtr]::Zero,'Drift wide fixture').ToInt64()
    Wait-For 'minimum-size form tiled' { (Get-Tile $wide).layout.pos_in_scrolling_layout }
    Focus-Tile $wide
    Invoke-Control action move-column-to-first
    # Keep the focused neighbor visible across the measured 200 px pan.
    # A wider pair also exercises focus recentering, which is a separate scenario.
    Invoke-Control action set-column-width '60%' --id $wide
    Invoke-Control action set-column-width '28%' --id $id
    Focus-Tile $wide
    Start-Sleep -Milliseconds 700
    Focus-Tile $id
    Wait-For 'large window initially fits' { Test-Fit }
    Start-Sleep -Milliseconds 700
    Write-Trace 'initial'
    $initialLayout = (Get-Tile $wide).layout
    Assert-Restored
    $initial = Get-Count
    Move-ToEdge
    $once = Get-Count
    if ($once -ne $initial + 1) { throw 'Expected exactly one minimize on approach' }
    # Pan the camera only. Never activate or restore the minimized tile ourselves.
    Invoke-Control action scroll-left
    Start-Sleep -Milliseconds 900
    Write-Trace 'after pan'
    Wait-For 'scroll alone restored large window inside viewport' { Test-Fit }
    Start-Sleep -Milliseconds 600
    Assert-Restored
    if ([Probe]::GetForegroundWindow().ToInt64() -ne $id) { throw 'Auto restore stole focus' }
    if ((Get-Count) -ne $once -or !(Test-Fit)) { throw 'Unstable automatic restore' }
    Move-ToEdge
    $twice = Get-Count
    if ($twice -ne $once + 1) { throw 'Unexpected minimize count on second approach' }
    if (![EdgeProbe]::ShowWindowAsync($wide, 9)) { throw 'External SW_RESTORE failed' }
    Wait-For 'external restore brought large window into view' { Test-Fit }
    Start-Sleep -Seconds 3
    Write-Trace 'external restore'
    Assert-Restored
    if ((Get-Count) -ne $twice -or !(Test-Fit)) { throw 'Manual restore loop or overlap' }
    Write-Host "SMOKE OK no repeat minimize after SW_RESTORE count=$twice"
    # Wide layout from Actions 51939652930. The two normal columns cannot
    # be fully visible together. Exercise the external and automatic paths separately.
    Invoke-Control action set-column-width '73%' --id $wide
    Invoke-Control action set-column-width '69%' --id $id
    Focus-Tile $wide
    Start-Sleep -Milliseconds 900
    $initialLayout = (Get-Tile $wide).layout
    $neighborWidth = (Get-Tile $id).layout.tile_size[0]
    if ($initialLayout.tile_size[0] + $neighborWidth -le $screen.Width - $stripStart) {
        throw 'Expected the pair to be wider than the remaining viewport'
    }
    Write-Trace 'wide start'
    Assert-Restored
    Focus-Tile $id
    Assert-AtEdge
    $startCount = Get-Count
    if (![EdgeProbe]::ShowWindowAsync($wide, 9)) { throw 'Wide external SW_RESTORE failed' }
    Start-Sleep -Seconds 3
    Write-Trace 'wide external'
    Assert-Restored
    if ((Get-Count) -ne $startCount -or [Probe]::GetForegroundWindow().ToInt64() -ne $wide -or !(Get-Tile $wide).is_focused) {
        throw 'Wide external restore lost focus or was minimized again'
    }
    Write-Host 'SMOKE OK wide external SW_RESTORE kept focus and the full column'
    Focus-Tile $id
    Assert-AtEdge
    Focus-Tile $other
    Start-Sleep -Milliseconds 750
    Write-Trace 'wide before pan'
    if (![EdgeProbe]::IsIconic($wide)) { throw 'Wide target restored before pan' }
    $startCount = Get-Count
    $startX = (Get-Tile $wide).layout.tile_pos_in_workspace_view[0]
    $steps = [Math]::Ceiling(($stripStart - $startX) / 200)
    if ($steps -lt 1) { throw 'Expected to pan back from the edge' }
    for ($i=0; $i -lt $steps; $i++) { Invoke-Control action scroll-left }
    Start-Sleep -Seconds 3
    Write-Trace 'wide after pan'
    Assert-Restored
    if ((Get-Count) -ne $startCount -or [Probe]::GetForegroundWindow().ToInt64() -ne $other) {
        throw 'Wide pan stole focus or minimized the window again'
    }
    Write-Host 'SMOKE OK wide scroll restored the full column without stealing pin focus'
    Stop-DriftTest
} finally {
    if (Test-Path view-trace.txt) { Get-Content view-trace.txt -Tail 48 | Write-Host }
    if ($large -and !$large.HasExited) { $large.Kill() }
}
