# What a managed laptop adds: a proxy named by a setup script (PAC), a folder without write
# access, and a machine without the WebView2 runtime.
param([Parameter(Mandatory)][string]$Zip)
. "$PSScriptRoot/tester.ps1"
New-Tester
$exe = Expand-App $Zip 'C:\Lucru'

# 1. The proxy from the setup script is used.
New-Item -ItemType Directory -Force report | Out-Null
$log = Join-Path (Resolve-Path report) 'proxy.log'
$proxy = Start-Process node -ArgumentList "`"$PSScriptRoot\proxy.mjs`" `"$log`"" -PassThru -WindowStyle Hidden
Copy-Item "$PSScriptRoot\set-pac.ps1" C:\Lucru
function Set-Pac([string]$Url) {
  $r = 'C:\Lucru\pac.txt'
  $line = "-NoProfile -ExecutionPolicy Bypass -File C:\Lucru\set-pac.ps1 -Report $r"
  if ($Url) { $line += " -Url $Url" }
  $s = Start-Process powershell.exe -Credential $Cred -LoadUserProfile -WindowStyle Hidden -WorkingDirectory C:\Lucru -ArgumentList $line -PassThru
  if (-not $s.WaitForExit(30000)) { throw 'set-pac.ps1 did not finish' }
  Get-Content $r -Raw
}
$seen = Set-Pac 'http://127.0.0.1:8899/proxy.pac'
Write-Host "WinHTTP reports: $seen"
Write-Host "Proxy answers here: $((Invoke-WebRequest http://127.0.0.1:8899/proxy.pac -NoProxy).StatusCode)"
$p = Start-App $exe
Wait-Window $p | Out-Null
Start-Sleep -Seconds 25
Save-Desktop 'proxy.png'
Close-App $p
Stop-Process -Id $proxy.Id
Get-Content $log | Sort-Object -Unique | Write-Host
$hosts = @(Get-Content $log | Where-Object { $_ -match '^CONNECT' } | Sort-Object -Unique)
$news = @($hosts | Where-Object { $_ -match 'digi24|protv|observator|agerpres|kanald|hotnews' })
if ($news.Count -lt 3) { throw "The company proxy was not used: $($hosts -join ', ')" }
Say "Company proxy (PAC): $($news.Count) news addresses went through it"
Set-Pac '' | Out-Null

# 2. No write access: a clear message, and no files somewhere else.
New-Item -ItemType Directory -Force C:\Blocat | Out-Null
Copy-Item $exe C:\Blocat
& icacls C:\Blocat /inheritance:r /grant '*S-1-5-32-544:(OI)(CI)F' "*${Sid}:(OI)(CI)RX" | Out-Null
$p = Start-App 'C:\Blocat\NewsRO.exe'
$text = Read-Message
if ($text -notmatch 'nu poate scrie') { throw "Unexpected message: $text" }
if (-not $p.WaitForExit(10000)) { throw 'NewsRO stayed open after the message' }
if ((Test-Path C:\Blocat\data) -or (Test-Path C:\Blocat\NewsRO-Date)) { throw 'It wrote into the read-only folder' }
Say 'Folder without write access: explained, then closed'

# 3. No WebView2 runtime: a clear message. (An empty folder stands in for the missing runtime.)
New-Item -ItemType Directory -Force C:\FaraWebView | Out-Null
[Environment]::SetEnvironmentVariable('WEBVIEW2_BROWSER_EXECUTABLE_FOLDER', 'C:\FaraWebView', 'Machine')
$env:WEBVIEW2_BROWSER_EXECUTABLE_FOLDER = 'C:\FaraWebView'
$p = Start-App $exe
$text = Read-Message
if ($text -notmatch 'WebView2') { throw "Unexpected message: $text" }
if (-not $p.WaitForExit(10000)) { throw 'NewsRO stayed open after the message' }
Say 'Missing WebView2: explained, then closed'
exit 0
