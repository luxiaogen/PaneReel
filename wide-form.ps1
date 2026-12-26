param([int]$Minimum)
$ErrorActionPreference = 'Stop'
Add-Type -ReferencedAssemblies System.Windows.Forms,System.Drawing -TypeDefinition @'
using System;
using System.Windows.Forms;
using System.Runtime.InteropServices;
public class WideForm : Form {
    [DllImport("user32.dll", CharSet=CharSet.Unicode)]
    static extern bool SetProp(IntPtr hwnd, string key, IntPtr value);
    int count;
    bool minimized;
    protected override void WndProc(ref Message msg) {
        if (msg.Msg == 5) { // WM_SIZE, SIZE_MINIMIZED
            bool now = msg.WParam.ToInt32() == 1;
            if (now && !minimized)
                SetProp(msg.HWnd, "DriftTest.Minimizations", new IntPtr(++count));
            minimized = now;
        }
        base.WndProc(ref msg);
    }
}
'@
$wide = New-Object WideForm
$wide.Text = 'Drift wide fixture'
$wide.MinimumSize = New-Object System.Drawing.Size($Minimum, 240)
$wide.Width = 150
if ($wide.Width -lt $Minimum) { throw 'Expected WinForms to enforce MinimumSize' }
Write-Host "SMOKE requested width=150 enforced minimum=$($wide.Width)"
$wide.Height = 440
[System.Windows.Forms.Application]::Run($wide)
