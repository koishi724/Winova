Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class M {
    [DllImport("user32.dll")]
    public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
}
"@
$h = [IntPtr][int64]$args[0]
$m = [uint32]$args[1]
$w = [int64]$args[2]
[void][M]::PostMessage($h, $m, [IntPtr]$w, [IntPtr]::Zero)
