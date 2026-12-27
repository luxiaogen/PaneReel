# This test clicks and captures only PaneReel surfaces on a disposable runner.
param([string]$Bin = 'target/release',[switch]$Fixture)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Run only on a fresh GitHub-hosted Windows desktop.'
}
if ($Fixture) {
    Add-Type -AssemblyName System.Windows.Forms
    $a = New-Object System.Windows.Forms.Form
    $a.Text = 'PaneReel editor'
    $a.Show()
    $b = New-Object System.Windows.Forms.Form
    $b.Text = 'PaneReel browser'
    [System.Windows.Forms.Application]::Run($b)
    exit
}
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class Picker {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int L,T,R,B; }
    [StructLayout(LayoutKind.Sequential)]
    struct NotifyId { public int size; public IntPtr hwnd; public uint id; public Guid guid; }
    [DllImport("shell32")] static extern int Shell_NotifyIconGetRect(ref NotifyId id, out Rect rect);
    [DllImport("user32")] public static extern bool SetProcessDPIAware();
    [DllImport("user32", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, IntPtr title);
    [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32")] public static extern int GetWindowLong(IntPtr hwnd, int index);
    [DllImport("user32")] public static extern int GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32")] public static extern IntPtr SendMessage(IntPtr hwnd, uint msg, int wp, int lp);
    [DllImport("user32")] public static extern bool PostMessage(IntPtr hwnd, uint msg, int wp, int lp);
    [DllImport("user32")] public static extern bool SetCursorPos(int x,int y);
    [DllImport("user32")] static extern void mouse_event(int flags,int x,int y,int data,IntPtr extra);
    public static Rect Tray(IntPtr h) {
        var id = new NotifyId { size=Marshal.SizeOf(typeof(NotifyId)), hwnd=h, id=1 };
        Rect rect;
        int result=Shell_NotifyIconGetRect(ref id, out rect);
        Console.WriteLine("NotifyIconGetRect hr={0} x={1} y={2} w={3} h={4}",result,rect.L,rect.T,rect.R-rect.L,rect.B-rect.T);
        return result==0 ? rect : new Rect();
    }
    public static void Click(int x, int y) {
        SetCursorPos(x,y);
        System.Threading.Thread.Sleep(100);
        mouse_event(2,0,0,0,IntPtr.Zero);
        mouse_event(4,0,0,0,IntPtr.Zero);
    }
}
'@
[void][Picker]::SetProcessDPIAware()
function Find([string]$Class) { [Picker]::FindWindow($Class,[IntPtr]::Zero) }
function Wait-For($Label, [scriptblock]$Check) {
    for ($i=0; $i -lt 65; $i++) {
        if (& $Check) { Write-Host "PASS $Label"; return }
        Start-Sleep -Milliseconds 180
    }
    throw "Timed out: $Label"
}
function Bounds($Window) {
    $r = New-Object Picker+Rect
    if (![Picker]::GetWindowRect($Window,[ref]$r)) { throw 'Missing window' }
    $r
}
function Capture($Name,$R) {
    $b = New-Object Drawing.Bitmap ($R.R-$R.L),($R.B-$R.T)
    $g = [Drawing.Graphics]::FromImage($b)
    try {
        $g.CopyFromScreen($R.L,$R.T,0,0,$b.Size)
        $b.Save("$out\$Name.png",[Drawing.Imaging.ImageFormat]::Png)
    } finally { $g.Dispose(); $b.Dispose() }
}
function Workspaces {
    $reply = (& "$Bin\panereel-ctl.exe" --json workspaces | Out-String) | ConvertFrom-Json
    if ($reply.success) { $reply.result.workspaces }
}
$out = (New-Item -ItemType Directory -Path .scratch/indicator-review -Force).FullName
$env:PANEREEL_PIPE = '\\.\pipe\panereel_picker_' + $PID
$env:PANEREEL_CONFIG = "$out\fixture.kdl"
@'
version "1.0"
workspace "Dev" {}
workspace "Web" {}
workspace "Doc" {}
menu-bar { indicator "pill"; inactive-style "outlined"; columns true; }
'@ | Set-Content $env:PANEREEL_CONFIG -Encoding Ascii
$apps = Start-Process powershell.exe -ArgumentList '-NoProfile','-STA','-File',('"' + $PSCommandPath + '"'),'-Fixture' -PassThru -NoNewWindow
Start-Sleep -Milliseconds 2200
$wm = Start-Process "$Bin\panereel.exe" -ArgumentList '--no-autostart' -PassThru
try {
    Wait-For 'non-activating workspace picker' { [Picker]::IsWindowVisible((Find 'PaneReelMenuBar')) }
    $bar = Find 'PaneReelMenuBar'
    if (!([Picker]::GetWindowLong($bar,-20) -band 0x08000000)) { throw 'Missing WS_EX_NOACTIVATE' }
    Wait-For 'named workspaces' { @(Workspaces).Count -ge 3 }
    Start-Sleep -Milliseconds 900
    $tray = Find 'PaneReelTrayWnd'
    $t = [Picker]::Tray($tray)
    if ($t.R -le $t.L) {
        # Open Explorer's own overflow through its accessible button.
        Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
        $shell = Find 'Shell_TrayWnd'
        if ($shell -ne [IntPtr]::Zero) {
            $root = [Windows.Automation.AutomationElement]::FromHandle($shell)
            $elements = $root.FindAll([Windows.Automation.TreeScope]::Descendants,[Windows.Automation.Condition]::TrueCondition)
            foreach ($item in $elements) {
                if ($item.Current.Name -match 'Show hidden icons|Show hidden tray icons') {
                    $rect = $item.Current.BoundingRectangle
                    [Picker]::Click($rect.X+$rect.Width/2,$rect.Y+$rect.Height/2)
                    Start-Sleep -Milliseconds 500
                    $t = [Picker]::Tray($tray)
                    break
                }
            }
        }
    }
    if ($t.R -gt $t.L -and $t.B -gt $t.T) {
        $t.L-=6; $t.R+=6
        Capture 'tray' $t
    }
    $r = Bounds $bar
    Capture 'workspaces' $r
    Write-Host "Picker $($r.L),$($r.T) to $($r.R),$($r.B)"
    Workspaces | Format-Table idx,name,is_focused
    $scale = [Picker]::GetDpiForWindow($bar)/96
    # Equal-width pills. The first two cell centres are 27 and 68 DIPs.
    foreach ($i in 2,1) {
        $r = Bounds $bar
        $x = $r.L + [int]((27 + 41*($i-1))*$scale)
        [Picker]::Click($x,($r.T+$r.B)/2)
        Wait-For "mouse selects workspace $i" { (Workspaces | Where-Object is_focused).idx -eq $i }
        if ([Picker]::GetForegroundWindow() -eq $bar) { throw 'Picker stole focus' }
        Start-Sleep -Milliseconds 600
    }
    [void][Picker]::SetCursorPos(10,10)
    Start-Sleep -Milliseconds 300
    Capture 'active' (Bounds $bar)
    # Shell callback for a single left click, even when Explorer hides the icon.
    [void][Picker]::PostMessage($tray,0x464,1,0x202)
    Wait-For 'tray left click opens settings' { [Picker]::IsWindowVisible((Find 'PaneReelSettingsWindow')) }
    $settings = Find 'PaneReelSettingsWindow'
    foreach ($size in 0,1) {
        if ([Picker]::SendMessage($settings,0x7f,$size,0) -eq [IntPtr]::Zero) { throw 'WM_GETICON missing' }
    }
    Start-Sleep -Milliseconds 900
    $sr = Bounds $settings
    $sr.R = $sr.L + 342
    $sr.B = $sr.T + 92
    Capture 'settings' $sr
    Wait-For 'picker still visible' { [Picker]::IsWindowVisible((Find 'PaneReelMenuBar')) }
    $bar = Find 'PaneReelMenuBar'
    Capture 'columns' (Bounds $bar)
    [void][Picker]::PostMessage($settings,0x10,0,0)
    Wait-For 'settings closed' { ![Picker]::IsWindowVisible($settings) }
    Start-Sleep -Milliseconds 600
    $bar = Find 'PaneReelMenuBar'
    foreach ($event in 0x205,0x202) {
        [void][Picker]::PostMessage($bar,($event-1),0,0x100003)
        [void][Picker]::PostMessage($bar,$event,0,0x100003)
        Wait-For 'right-click or padding opens tray menu' { [Picker]::IsWindowVisible((Find '#32768')) }
        [void][Picker]::PostMessage($tray,0x1f,0,0)
        Wait-For 'menu dismissed' { ![Picker]::IsWindowVisible((Find '#32768')) }
    }
    $fixture = Get-Content $env:PANEREEL_CONFIG -Raw
    $fixture.Replace('columns true;', 'enabled false;') | Set-Content $env:PANEREEL_CONFIG -Encoding Ascii
    & "$Bin\panereel-ctl.exe" reload-config
    Wait-For 'disabling only the indicator leaves tray available' {
        (Find 'PaneReelMenuBar') -eq [IntPtr]::Zero -and (Find 'PaneReelTrayWnd') -eq $tray
    }
} finally {
    if (!$apps.HasExited) { $apps.Kill() }
    if (!$wm.HasExited) {
        & "$Bin\panereel-ctl.exe" quit
        if (!$wm.WaitForExit(10000)) { $wm.Kill() }
    }
}
