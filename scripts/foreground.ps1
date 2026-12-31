Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class F {
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
}
"@
[F]::GetForegroundWindow()
