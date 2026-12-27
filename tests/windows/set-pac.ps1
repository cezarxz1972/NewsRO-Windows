# Runs as the test account: turns on the setup script the way Windows Settings does, then writes
# down what WinHTTP reports for this account.
param([string]$Url, [string]$Report)
$ErrorActionPreference = 'Stop'
trap { "failed: $_" | Set-Content $Report; exit 1 }
$env:TEMP = $env:TMP = Split-Path $Report   # the inherited one belongs to the runner's account
Add-Type -Namespace N -Name W -MemberDefinition @'
[DllImport("wininet.dll", SetLastError = true)] public static extern bool InternetSetOptionW(IntPtr h, int o, IntPtr b, int n);
[StructLayout(LayoutKind.Sequential)] public struct Config { public int detect; public IntPtr script, proxy, bypass; }
[DllImport("winhttp.dll", SetLastError = true)] public static extern bool WinHttpGetIEProxyConfigForCurrentUser(ref Config c);
'@
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
if ($Url) { Set-ItemProperty $key AutoConfigURL $Url } else { Remove-ItemProperty $key AutoConfigURL -ErrorAction SilentlyContinue }
[N.W]::InternetSetOptionW([IntPtr]::Zero, 39, [IntPtr]::Zero, 0) | Out-Null
[N.W]::InternetSetOptionW([IntPtr]::Zero, 37, [IntPtr]::Zero, 0) | Out-Null
$c = New-Object N.W+Config
$ok = [N.W]::WinHttpGetIEProxyConfigForCurrentUser([ref]$c)
"ok=$ok detect=$($c.detect) script=$([Runtime.InteropServices.Marshal]::PtrToStringUni($c.script))" | Set-Content $Report
