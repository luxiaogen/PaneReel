param([switch]$Fixture)
$ErrorActionPreference = 'Stop'
if ($Fixture) {
    Add-Type -AssemblyName System.Windows.Forms
    $tile = New-Object System.Windows.Forms.Form
    $tile.Text = 'Drift smoke tile'
    $tile.Width = 480
    $tile.Height = 360
    $tile.Show()
    $member = New-Object System.Windows.Forms.Form
    $member.Text = 'Drift smoke member'
    $member.Width = 520
    $member.Height = 400
    [System.Windows.Forms.Application]::Run($member)
    exit
}
$env:WIRI_PIPE = '\\.\pipe\wiri_smoke_' + $PID
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class Probe {
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)]
    public static extern bool WaitNamedPipe(string name, uint timeout);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    public static extern IntPtr FindWindow(IntPtr cls, string title);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    public static extern IntPtr GetProp(IntPtr hwnd, string name);
    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")]
    public static extern IntPtr GetForegroundWindow();
}
'@
function Wait-For($label, $check) {
    for ($i=0; $i -lt 80; $i++) {
        if (& $check) { Write-Host "SMOKE OK $label"; return }
        Start-Sleep -Milliseconds 150
    }
    if ($wm -and !$wm.HasExited) {
        Write-Host "SMOKE foreground=$([Probe]::GetForegroundWindow()) tag=$([Probe]::GetProp($id,'Drift.Scratchpad.v1')) visible=$([Probe]::IsWindowVisible($id))"
        (Invoke-Control windows).windows | Where-Object { $_.id -in @($id,$other) } | Select-Object id,pid,is_floating,is_minimized,workspace_id,layout | ConvertTo-Json -Depth 4 | Out-Host
    }
    throw "SMOKE timeout $label"
}
function Invoke-Control {
    $response = (& .\wiri-ctl.exe --json @args | Out-String) | ConvertFrom-Json
    if (!$response.success -or $LASTEXITCODE -ne 0) { throw "IPC failed $args $($response.error)" }
    $response.result
}
function Start-DriftTest {
    $script:wm = Start-Process .\Drift.exe -ArgumentList '--config','drift.kdl' -PassThru
    Wait-For 'Drift process and IPC' {
        if ($wm.HasExited) { throw "Drift exited $($wm.ExitCode)" }
        [Probe]::WaitNamedPipe($env:WIRI_PIPE, 100)
    }
    Start-Sleep -Milliseconds 1200
}
function Stop-DriftTest {
    & .\wiri-ctl.exe quit
    if (!$wm.WaitForExit(15000) -or $wm.ExitCode -ne 0) { throw 'Drift did not exit normally' }
}
function Test-Member($tag,$visible) {
    ([Probe]::GetProp($id,'Drift.Scratchpad.v1').ToInt64() -eq $tag) -and ([Probe]::IsWindowVisible($id) -eq $visible)
}
$check = Start-Process .\Drift.exe -ArgumentList '--config','drift.kdl','validate' -Wait -PassThru
if ($check.ExitCode -ne 0) { throw 'Invalid packaged config' }
Write-Host 'SMOKE OK packaged config'
$app = Start-Process powershell.exe -ArgumentList '-NoProfile','-STA','-File',$PSCommandPath,'-Fixture' -NoNewWindow -PassThru
try {
    Wait-For 'WinForms window ready' { [Probe]::FindWindow([IntPtr]::Zero,'Drift smoke member') -ne [IntPtr]::Zero }
    $id = [Probe]::FindWindow([IntPtr]::Zero,'Drift smoke member').ToInt64()
    $other = [Probe]::FindWindow([IntPtr]::Zero,'Drift smoke tile').ToInt64()
    Wait-For 'Both forms visible before startup' { [Probe]::IsWindowVisible($id) -and [Probe]::IsWindowVisible($other) }
    Write-Host "SMOKE fixture pid=$($app.Id) hwnd=$id,$other"
    Start-DriftTest
    $snapshot = (Invoke-Control windows).windows
    Write-Host "SMOKE total windows $(@($snapshot).Count)"
    $snapshot | Where-Object { $_.id -in @($id,$other) } | Select-Object id,pid,is_floating,is_minimized,workspace_id | Format-Table | Out-Host
    Wait-For 'Both fixtures admitted' {
        $ids = (Invoke-Control windows).windows.id
        $id -in $ids -and $other -in $ids
    }
    $tile = (Invoke-Control windows).windows | Where-Object id -eq $other
    if ($null -eq $tile.layout.pos_in_scrolling_layout) { throw 'Missing initial tile' }
    Invoke-Control action focus-window --id $other
    Wait-For 'Focused the tile before pinning' { [Probe]::GetForegroundWindow().ToInt64() -eq $other }
    Invoke-Control action pin-column-right --id $other
    Wait-For 'Right pin left the ordinary strip' {
        $pin = (Invoke-Control windows).windows | Where-Object id -eq $other
        $pin -and !$pin.is_floating -and !$pin.is_minimized -and $null -eq $pin.layout.pos_in_scrolling_layout -and [Probe]::IsWindowVisible($other)
    }
    # The runner can have other top-level windows. Reveal the intended neighbor first.
    Invoke-Control action focus-window --id $id
    Wait-For 'Intended neighbor visible before unpinning' {
        $windows = (Invoke-Control windows).windows
        $base = ($windows | Where-Object id -eq $id).layout
        $pin = ($windows | Where-Object id -eq $other).layout
        $base.tile_pos_in_workspace_view[0] -ge 0 -and
            $base.tile_pos_in_workspace_view[0] + $base.tile_size[0] -le $pin.tile_pos_in_workspace_view[0]
    }
    Invoke-Control action focus-window --id $other
    Wait-For 'Pinned window focused' { [Probe]::GetForegroundWindow().ToInt64() -eq $other }
    Invoke-Control action pin-column-right --id $other
    Wait-For 'Unpin placed right of the visible tile' {
        $wins = (Invoke-Control windows).windows
        $base = ($wins | Where-Object id -eq $id).layout.pos_in_scrolling_layout
        $returned = ($wins | Where-Object id -eq $other).layout.pos_in_scrolling_layout
        $returned -and $base -and $returned[0] -eq ($base[0]+1)
    }
    Invoke-Control action toggle-scratchpad-window --id $id
    Wait-For 'First member parked and hidden' { Test-Member 1 $false }
    Stop-DriftTest
    Wait-For 'Normal quit exposed the parked HWND' { Test-Member 1 $true }
    Start-DriftTest
    Wait-For 'New Drift process restored parked membership' { Test-Member 1 $false }
    Invoke-Control action toggle-scratchpad
    Wait-For 'Group recalled and HWND visible' { Test-Member 2 $true }
    $before = ((Invoke-Control windows).windows | Where-Object id -eq $id).workspace_id
    if ($null -eq $before) { throw 'No current workspace for recalled member' }
    Invoke-Control action focus-workspace 2
    Start-Sleep -Milliseconds 1200
    Wait-For 'Shown member followed workspace' {
        $active = (Invoke-Control workspaces).workspaces | Where-Object is_focused
        $win = (Invoke-Control windows).windows | Where-Object id -eq $id
        $active.idx -eq 2 -and $active.id -ne $before -and $win.workspace_id -eq $active.id -and $win.is_floating -and (Test-Member 2 $true)
    }
    Stop-DriftTest
    Start-DriftTest
    Wait-For 'Shown member on restart' {
        $win = (Invoke-Control windows).windows | Where-Object id -eq $id
        $win.is_floating -and (Test-Member 2 $true)
    }
    Invoke-Control action toggle-scratchpad-window --id $id
    Wait-For 'Explicit detach removed the HWND marker' { Test-Member 0 $true }
    Stop-DriftTest
    . "$PSScriptRoot\edge-smoke.ps1"
    Write-Host 'SMOKE PASS'
} finally {
    if ($wm -and !$wm.HasExited) { & .\wiri-ctl.exe quit }
    if (!$app.HasExited) { $app.Kill() }
}
