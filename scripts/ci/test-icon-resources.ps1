# Compare the linked RT_GROUP_ICON and every RT_ICON to the source, without
# running either program or relying on Explorer's cached thumbnail.
param([string]$Bin = 'target/release')

$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class PaneReelResources {
    [DllImport("kernel32", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr LoadLibraryEx(string file, IntPtr reserved, int flags);
    [DllImport("kernel32")] static extern bool FreeLibrary(IntPtr module);
    [DllImport("kernel32", EntryPoint="FindResourceW")] static extern IntPtr FindResource(IntPtr m, IntPtr name, IntPtr type);
    [DllImport("kernel32")] static extern int SizeofResource(IntPtr m, IntPtr res);
    [DllImport("kernel32")] static extern IntPtr LoadResource(IntPtr m, IntPtr res);
    [DllImport("kernel32")] static extern IntPtr LockResource(IntPtr data);
    public static byte[] Read(string path, int type, int id) {
        var m = LoadLibraryEx(path, IntPtr.Zero, 2);
        if (m == IntPtr.Zero) throw new Exception("Cannot map " + path);
        try {
            var r = FindResource(m, (IntPtr)id, (IntPtr)type);
            if (r == IntPtr.Zero) throw new Exception("Missing resource " + type + "/" + id);
            var data = new byte[SizeofResource(m,r)];
            Marshal.Copy(LockResource(LoadResource(m,r)),data,0,data.Length);
            return data;
        } finally { FreeLibrary(m); }
    }
}
'@
$ico = [IO.File]::ReadAllBytes((Resolve-Path "$PSScriptRoot/../../resources/panereel.ico"))
foreach ($exe in 'panereel.exe','panereel-settings.exe') {
    $path = (Resolve-Path (Join-Path $Bin $exe)).Path
    $group = [PaneReelResources]::Read($path,14,101)
    if ([BitConverter]::ToUInt16($group,4) -ne 5) { throw "Expected five icon images in $exe" }
    foreach ($i in 0..4) {
        $g = 6 + 14*$i
        $entry = 6 + 16*$i
        $size = @(16,24,32,48,0)[$i] # zero encodes 256
        $data = [PaneReelResources]::Read($path,3,[BitConverter]::ToUInt16($group,$g+12))
        $pos = [BitConverter]::ToInt32($ico,$entry+12)
        $len = [BitConverter]::ToInt32($ico,$entry+8)
        if ($group[$g] -ne $size -or $group[$g+1] -ne $size -or
            [Convert]::ToBase64String($data) -cne [Convert]::ToBase64String($ico,$pos,$len)) {
            throw "Unexpected icon image $i in $exe"
        }
    }
    Write-Host "$exe matches PaneReel ICO at 16, 24, 32, 48 and 256 px"
}
