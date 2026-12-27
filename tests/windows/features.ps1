# Uses every feature (smoke.mjs) from an account without administrator rights, while Process
# Monitor writes down each change to files and to the registry.
param([Parameter(Mandatory)][string]$Zip)
. "$PSScriptRoot/tester.ps1"
. "$PSScriptRoot/monitor.ps1"
New-Tester
$exe = Expand-App $Zip 'C:\Lucru'
# Only a machine policy opens the debugging port: the app itself never does.
$policy = 'HKLM:\SOFTWARE\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments'
New-Item -Path $policy -Force | Out-Null
# "Căutare online" is tried without Google: its addresses lead to a page of smoke.mjs.
$env:NEWSRO_CERT = 'C:\Lucru\certificat'
New-Item -ItemType Directory -Force $env:NEWSRO_CERT | Out-Null
& "$env:ProgramFiles\Git\usr\bin\openssl.exe" req -x509 -newkey rsa:2048 -nodes -days 2 -subj '/CN=news.google.com' -keyout "$env:NEWSRO_CERT\key.pem" -out "$env:NEWSRO_CERT\cert.pem" 2>$null
Set-ItemProperty -Path $policy -Name 'NewsRO.exe' -Value '--remote-debugging-port=9333 --ignore-certificate-errors --host-resolver-rules="MAP *.google.com 127.0.0.1:8443"'
Copy-Item "$PSScriptRoot\smoke.mjs" C:\Lucru
npm install --no-save --no-package-lock --prefix C:\Lucru playwright-core@1
New-Item -ItemType Directory -Force report, C:\Lucru\raport | Out-Null

# Notifications go through the taskbar, which must belong to the same account, as on a real desktop.
Set-ItemProperty 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon' -Name AutoRestartShell -Value 0 -Type DWord
Stop-Process -Name explorer -Force -ErrorAction SilentlyContinue
$shell = Start-AsTester C:\Windows\explorer.exe
for ($i = 0; $i -lt 60 -and [NewsRO.Win32]::FindWindowW('Shell_TrayWnd', [NullString]::Value) -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 500 }
Say "Taskbar of the test account after $($i / 2) s, explorer $(if ($shell.HasExited) { "ended with $($shell.ExitCode)" } else { 'running' })"
Start-Sleep -Seconds 5
Save-Desktop 'desktop.png'

Start-Monitor
$log = Join-Path (Resolve-Path report) 'probe.log'
$run = Start-AsTester (Get-Command node).Source "C:\Lucru\smoke.mjs `"$exe`" C:\Lucru\raport" $log
# smoke.mjs leaves this file when it needs NewsRO in front: its account may not take that from a
# window of the administrator's.
$front = 'C:\Lucru\raport\in-fata'
$until = (Get-Date).AddMinutes(28)
while (-not ($ended = $run.WaitForExit(1000)) -and (Get-Date) -lt $until) {
  if (Test-Path $front) { Set-Front; Remove-Item $front }
}
Get-Content $log, "$log.err" -Encoding utf8 | Write-Host
if (-not $ended) { Save-Desktop 'features.png' }
$isolated = Stop-Monitor (Split-Path $exe), 'C:\Lucru\raport'
Copy-Item C:\Lucru\raport\* report -Recurse
if ($env:GITHUB_STEP_SUMMARY -and (Test-Path C:\Lucru\raport\rezumat.md)) { Get-Content C:\Lucru\raport\rezumat.md -Encoding utf8 | Add-Content $env:GITHUB_STEP_SUMMARY }
if (-not $ended) { throw 'The checks did not finish in 28 minutes' }
if ($run.ExitCode -ne 0) { throw 'A required check failed' }
if (-not $isolated) { throw 'NewsRO.exe wrote outside its folder' }
exit 0
