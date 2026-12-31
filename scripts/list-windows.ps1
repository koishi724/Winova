Add-Type -TypeDefinition @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class E {
    public delegate bool P(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] public static extern bool EnumWindows(P p, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetClassName(IntPtr h, StringBuilder b, int n);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowText(IntPtr h, StringBuilder b, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
}
"@
$global:targetPid = [uint32]$args[0]
$global:rows = New-Object System.Collections.ArrayList
$cb = [E+P]{
    param($h, $l)
    $p = [uint32]0
    [void][E]::GetWindowThreadProcessId($h, [ref]$p)
    if ($p -eq $global:targetPid) {
        $c = New-Object System.Text.StringBuilder 256
        $t = New-Object System.Text.StringBuilder 256
        [void][E]::GetClassName($h, $c, 256)
        [void][E]::GetWindowText($h, $t, 256)
        [void]$global:rows.Add(("{0} visible={1} class={2} title={3}" -f $h, ([E]::IsWindowVisible($h)), $c, $t))
    }
    return $true
}
[void][E]::EnumWindows($cb, [IntPtr]::Zero)
$global:rows
