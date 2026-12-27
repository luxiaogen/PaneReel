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
    [StructLayout(LayoutKind.Sequential)]
    public struct Point { public int X,Y; }
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Point pt);
    public static bool Exposed(IntPtr bar) {
        Rect r;
        return GetWindowRect(bar, out r) && WindowFromPoint(new Point { X=(r.L+r.R)/2, Y=(r.T+r.B)/2 }) == bar;
    }
    [DllImport("user32")] public static extern bool SetProcessDPIAware();
    [DllImport("user32", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, IntPtr title);
    [DllImport("user32")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32")] public static extern int GetWindowLong(IntPtr hwnd, int index);
    [DllImport("user32")] public static extern int GetDpiForWindow(IntPtr hwnd);
    [DllImport("user32")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    [DllImport("dwmapi")] static extern int DwmGetWindowAttribute(IntPtr hwnd, uint name, out Rect rect, int size);
    public static Rect Frame(IntPtr hwnd) {
        Rect r;
        if (DwmGetWindowAttribute(hwnd, 9, out r, Marshal.SizeOf(typeof(Rect))) != 0) GetWindowRect(hwnd, out r);
        return r;
    }
    [DllImport("user32")] public static extern IntPtr SendMessage(IntPtr hwnd, uint msg, int wp, int lp);
    [DllImport("user32")] public static extern bool PostMessage(IntPtr hwnd, uint msg, int wp, int lp);
    [DllImport("user32")] public static extern bool SetCursorPos(int x,int y);
    [DllImport("user32")] static extern void mouse_event(int flags,int x,int y,int data,IntPtr extra);
    [DllImport("user32", CharSet=CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, IntPtr title);
    [DllImport("user32")] public static extern IntPtr GetDlgItem(IntPtr hwnd, int id);
    [DllImport("user32", CharSet=CharSet.Unicode, EntryPoint="SendMessageW")]
    static extern IntPtr ReadText(IntPtr hwnd, uint msg, int count, System.Text.StringBuilder text);
    [DllImport("user32", CharSet=CharSet.Unicode)] static extern int GetMenuString(IntPtr menu, uint id, System.Text.StringBuilder text, int max, uint flags);
    public static string Title(IntPtr hwnd) {
        var text = new System.Text.StringBuilder(256);
        ReadText(hwnd, 13, 256, text);
        return text.ToString();
    }
    public static string MenuItem(IntPtr popup, uint pos) {
        var text = new System.Text.StringBuilder(256);
        GetMenuString(SendMessage(popup, 0x1e1, 0, 0), pos, text, 256, 0x400);
        return text.ToString();
    }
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
# Keep the stock shortcut bindings and change only the workspaces and picker.
$template = Get-Content resources/panereel.kdl -Raw -Encoding UTF8
$pickerFixture = @'
workspace "Dev" {}
workspace "Web" {}
workspace "Doc" {}
menu-bar { indicator "pill"; inactive-style "outlined"; columns true; }
'@
$configText = $template -replace '(?ms)^menu-bar \{.*?^\}', $pickerFixture
[IO.File]::WriteAllText($env:PANEREEL_CONFIG, $configText)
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
    # Explorer can return the chevron instead of the hidden icon. Look for
    # the three characteristic colours in the shell's notification area only.
    function Find-Logo($r) {
        $width = $r.R-$r.L; $height = $r.B-$r.T
        if ($width -le 0 -or $height -le 0 -or $width -gt 600 -or $height -gt 600) { return }
        $b = New-Object Drawing.Bitmap $width,$height
        $g = [Drawing.Graphics]::FromImage($b)
        try {
            $g.CopyFromScreen($r.L,$r.T,0,0,$b.Size)
            for ($y=0;$y -lt $height;$y++) {
                for ($x=5;$x -lt $width-5;$x++) {
                    $mid=$b.GetPixel($x,$y)
                    if ($mid.R -lt 150 -or $mid.R -gt 175 -or $mid.B -lt 243 -or $mid.G -lt 221) { continue }
                    $left=$b.GetPixel($x-5,$y); $right=$b.GetPixel($x+5,$y)
                    if ($left.R -gt 100 -or $left.B -lt 210 -or $right.R -gt 85 -or $right.B -lt 226) { continue }
                    $box = New-Object Picker+Rect
                    $box.L = $r.L+$x-18; $box.T = $r.T+$y-14
                    $box.R = $box.L+36; $box.B = $box.T+36
                    return $box
                }
            }
        } finally { $g.Dispose(); $b.Dispose() }
    }
    $t = [Picker]::Tray($tray)
    $button = Find-Logo $t
    if (!$button -and $t.R -gt $t.L -and $t.B -gt $t.T) {
        [Picker]::Click(($t.L+$t.R)/2,($t.T+$t.B)/2)
        [void][Picker]::SetCursorPos(10,10)
        Start-Sleep -Milliseconds 800
        $button = Find-Logo ([Picker]::Tray($tray))
        foreach ($class in 'TopLevelWindowForOverflowXamlIsland','NotifyIconOverflowWindow') {
            $overflow = Find $class
            if (!$button -and [Picker]::IsWindowVisible($overflow)) {
                $button = Find-Logo (Bounds $overflow)
            }
        }
    }
    if (!$button) { throw 'No PaneReel logo in the notification area or its overflow' }
    Capture 'tray' $button
    [Picker]::Click(($button.L+$button.R)/2,($button.T+$button.B)/2)
    [void][Picker]::SetCursorPos(10,10)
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
    Wait-For 'picker remains above taskbar while settings is open' {
        [Picker]::Exposed((Find 'PaneReelMenuBar'))
    }
    $bar = Find 'PaneReelMenuBar'
    Capture 'columns' (Bounds $bar)
    # Exercise the native combo, not a registry edit. The tray stays alive.
    function Language-Combo {
        $panel = [Picker]::FindWindowEx($settings,[IntPtr]::Zero,'PaneReelSettingsPanel',[IntPtr]::Zero)
        [Picker]::GetDlgItem($panel,144)
    }
    function Check-Language($index,$title) {
        Wait-For "selection $index and $title" {
            $combo = Language-Combo
            $combo -ne [IntPtr]::Zero -and [Picker]::Title($settings) -eq $title -and
                [Picker]::SendMessage($combo,0x147,0,0).ToInt32() -eq $index
        }
    }
    function Select-Language($index,$title) {
        $combo = Language-Combo
        [void][Picker]::SendMessage($combo,0x14e,$index,0)
        [void][Picker]::PostMessage($settings,0x111,(65536+144),0)
        Wait-For "language $index persisted" { (Get-ItemPropertyValue 'HKCU:\Software\PaneReel' Language -ErrorAction SilentlyContinue) -eq $index }
        Check-Language $index $title
        Start-Sleep -Milliseconds 550
    }
    function Capture-Language($code,$expected) {
        Capture "settings-$code" ([Picker]::Frame($settings))
        [void][Picker]::SetCursorPos(300,200)
        [void][Picker]::PostMessage($tray,0x464,1,0x205)
        Wait-For "tray menu $code" { [Picker]::IsWindowVisible((Find '#32768')) }
        $popup = Find '#32768'
        Start-Sleep -Milliseconds 450
        Capture "menu-$code" (Bounds $popup)
        $items = @(0,2,3,4,5,7,8,10,11 | ForEach-Object { [Picker]::MenuItem($popup,$_) })
        Write-Host "Menu $code -> $items"
        [void][Picker]::PostMessage($tray,0x1f,0,0)
        Wait-For 'menu dismissed' { ![Picker]::IsWindowVisible((Find '#32768')) }
        [void][Picker]::SetCursorPos(10,10)
        if (($items -join '|') -cne $expected) { throw "Wrong menu language: $code" }
    }
    $originalConfig = (Get-FileHash $env:PANEREEL_CONFIG).Hash
    $systemTitle = if ([Globalization.CultureInfo]::CurrentUICulture.TwoLetterISOLanguageName -eq 'zh') { 'PaneReel 设置' } else { 'PaneReel Settings' }
    Check-Language 0 $systemTitle
    Capture 'settings-system' ([Picker]::Frame($settings))
    Select-Language 1 'PaneReel 设置'
    Capture-Language 'zh' '设置|切换到上一个窗口|显示或隐藏平铺窗口|截取屏幕|截取焦点窗口|重新加载配置|打开配置文件夹|关于 PaneReel|退出 PaneReel'
    $nav = [Picker]::GetDlgItem($settings,100)
    $pages = 'home','layout','input','applications','displays','diagnostics'
    foreach ($i in 1,2,3,4,5,0) {
        [void][Picker]::SendMessage($nav,0x186,$i,0)
        [void][Picker]::SendMessage($settings,0x111,(65536+100),0)
        Start-Sleep -Milliseconds 300
        if ($i) { Capture "settings-zh-$($pages[$i])" ([Picker]::Frame($settings)) }
    }
    [void][Picker]::PostMessage($settings,0x10,0,0)
    Wait-For 'settings closed after language change' { ![Picker]::IsWindowVisible($settings) }
    [void][Picker]::PostMessage($tray,0x464,1,0x202)
    Wait-For 'reopen settings' { [Picker]::IsWindowVisible((Find 'PaneReelSettingsWindow')) }
    $settings = Find 'PaneReelSettingsWindow'
    Check-Language 1 'PaneReel 设置'
    Start-Sleep -Milliseconds 900
    Select-Language 2 'PaneReel Settings'
    Capture-Language 'en' 'Settings|Focus previous window|Show or hide tiled windows|Take screenshot|Capture focused window|Reload config|Open config folder|About PaneReel|Quit PaneReel'
    Select-Language 0 $systemTitle
    if ((Get-FileHash $env:PANEREEL_CONFIG).Hash -ne $originalConfig) { throw 'Language change modified KDL' }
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
    [IO.File]::WriteAllText($env:PANEREEL_CONFIG, $configText.Replace('columns true;', 'enabled false;'))
    & "$Bin\panereel-ctl.exe" reload-config
    Wait-For 'disabling only the indicator leaves tray available' {
        (Find 'PaneReelMenuBar') -eq [IntPtr]::Zero -and (Find 'PaneReelTrayWnd') -eq $tray
    }
    [IO.File]::WriteAllText($env:PANEREEL_CONFIG, ($configText -replace '(?m)^menu-bar .*$',''))
    & "$Bin\panereel-ctl.exe" reload-config
    Wait-For 'default picker returns after reload' { [Picker]::IsWindowVisible((Find 'PaneReelMenuBar')) }
    Start-Sleep -Milliseconds 700
    Wait-For 'default picker is clickable' { [Picker]::Exposed((Find 'PaneReelMenuBar')) }
    Capture 'default' (Bounds (Find 'PaneReelMenuBar'))
} finally {
    if (!$apps.HasExited) { $apps.Kill() }
    if (!$wm.HasExited) {
        & "$Bin\panereel-ctl.exe" quit
        if (!$wm.WaitForExit(10000)) { $wm.Kill() }
    }
}
