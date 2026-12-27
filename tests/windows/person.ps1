# An employee without administrator rights unzips the folder, uses NewsRO, closes it and opens it
# again. Then: did anything land outside the folder?
param([Parameter(Mandatory)][string]$Zip)
. "$PSScriptRoot/tester.ps1"
. "$PSScriptRoot/monitor.ps1"
New-Tester
$exe = Expand-App $Zip 'C:\Lucru\NewsRO test'
$folder = Split-Path $exe
$home2 = "C:\Users\angajat"
$list = { Get-ChildItem $home2 -Recurse -Force -File -ErrorAction SilentlyContinue | ForEach-Object FullName }
Start-Sleep -Seconds 3
$before = & $list
$programs = @("$env:ProgramData", $env:ProgramFiles, ${env:ProgramFiles(x86)}) | ForEach-Object { Get-ChildItem $_ -Force -Name }

Start-Monitor
$clock = [Diagnostics.Stopwatch]::StartNew()
$p = Start-App $exe
$window = Wait-Window $p
Say "Window after $([math]::Round($clock.Elapsed.TotalSeconds, 1)) s, started by an account without administrator rights"
$owner = (Get-CimInstance Win32_Process -Filter "ProcessId=$($p.Id)" | Invoke-CimMethod -MethodName GetOwnerSid).Sid
if ($owner -ne $Sid) { throw "NewsRO runs as $owner" }
# Give the news time to load and its thumbnails to reach the folder (slow runner networks vary).
$thumbs = Join-Path $folder 'data\cache\thumbs'
$pictures = 0
for ($i = 0; $i -lt 24 -and $pictures -lt 2; $i++) {
  Start-Sleep -Seconds 2
  $p.Refresh()
  if ($p.HasExited) { throw "NewsRO closed by itself with code $($p.ExitCode)" }
  $pictures = @(Get-ChildItem $thumbs -Recurse -File -ErrorAction SilentlyContinue).Count
}
if ([NewsRO.Win32]::IsHungAppWindow($window)) { throw 'The window is not responding' }
Save-Desktop 'person.png'

$second = Start-App $exe
if (-not $second.WaitForExit(15000)) { throw 'A second copy stayed open' }

Close-App $p
Start-Sleep -Seconds 4
$isolated = Stop-Monitor $folder

$data = Join-Path $folder 'data'
foreach ($f in 'newsro.sqlite', 'cache\thumbs', 'cache\sitemaps', 'web\EBWebView', 'temp') { if (-not (Test-Path (Join-Path $data $f))) { throw "Missing from the portable folder: $f" } }
$pictures = @(Get-ChildItem (Join-Path $data 'cache\thumbs') -Recurse -File).Count
if ($pictures -lt 1) { throw "No pictures were cached in the folder in $((2*$i)) s: the news did not load" }
$size = [math]::Round((Get-ChildItem $folder -Recurse -File -Force | Measure-Object Length -Sum).Sum / 1MB)
Say "Everything is in the folder: $pictures pictures, $size MB in total"
Get-ChildItem $data -Recurse -Directory -Force | ForEach-Object { [pscustomobject]@{ MB = [math]::Round((Get-ChildItem $_.FullName -File -Force | Measure-Object Length -Sum).Sum / 1MB, 1); Folder = $_.FullName.Substring($data.Length + 1) } } |
  Sort-Object MB -Descending | Select-Object -First 12 | ForEach-Object { Write-Host "  $($_.MB) MB  $($_.Folder)" }

$new = & $list | Where-Object { $before -notcontains $_ }
$ours = @($new | Where-Object { $_ -match 'newsro|EBWebView' })
Write-Host "New files in the account's profile (Windows writes its own while any program runs):"; $new | ForEach-Object { Write-Host "  $_" }
$ours += @($new | Where-Object { $_ -match '\\AppData\\Local\\Temp\\' })
if ($ours) { throw "Files outside the folder: $($ours -join ', ')" }
$programsNow = @("$env:ProgramData", $env:ProgramFiles, ${env:ProgramFiles(x86)}) | ForEach-Object { Get-ChildItem $_ -Force -Name }
if ($programsNow -match 'newsro') { throw 'Something was installed' }
# The account's whole registry. Windows keeps its own lists of the programs it started and of the
# notification-area icons it showed, for any program: those are printed, not counted.
$windowsOwn = 'MuiCache|AppCompatFlags|FeatureUsage|UserAssist|RunMRU|RecentDocs|NotifyIconSettings|Notifications\\Settings|TypedPaths|BagMRU|IrisService|CloudStore|Compatibility Assistant'
foreach ($hive in "HKU\$Sid", "HKU\${Sid}_Classes") {
  $key = ''
  foreach ($line in (& reg query $hive /s /f newsro 2>$null)) {
    if ($line -match '^HKEY_') { $key = $line }
    if ($line -notmatch 'newsro') { continue }
    Write-Host "  registry: $key | $line"
    if ($key -notmatch $windowsOwn) { throw "NewsRO is in the registry: $key $line" }
  }
}
Say 'Nothing of NewsRO in the account profile, its Temp folder, its registry, Program Files or ProgramData'

if (-not $isolated) { throw 'NewsRO.exe wrote outside its folder' }

# The folder is moved (another laptop, a stick) and still works with its data.
Move-Item $folder 'C:\Lucru\Mutat'
$clock.Restart()
$p = Start-App 'C:\Lucru\Mutat\NewsRO.exe'
$window = Wait-Window $p
Say "The moved folder still opens, window after $([math]::Round($clock.Elapsed.TotalSeconds, 1)) s"

# What it costs, on a machine without a graphics card. Figures, not limits.
Start-Sleep -Seconds 25
$open = Measure-App $p
[NewsRO.Win32]::ShowWindow($window, 6) | Out-Null
Start-Sleep -Seconds 20
$hidden = Measure-App $p
Start-Sleep -Seconds 30
$later = Measure-App $p
Say "Private memory: $($open.MB) MB with the news open (NewsRO.exe $($open.OwnMB) MB), $($later.MB) MB minimized. Processor while minimized: $([math]::Round($later.Seconds - $hidden.Seconds, 2)) s in 30 s"
[NewsRO.Win32]::ShowWindow($window, 9) | Out-Null
Start-Sleep -Seconds 2
Close-App $p

# A folder from version 1.2 or older (NewsRO-Date) becomes `data`, with everything in it.
Start-Sleep -Seconds 4
$articles = (Get-Item C:\Lucru\Mutat\data\newsro.sqlite).Length
Rename-Item C:\Lucru\Mutat\data NewsRO-Date
$p = Start-App 'C:\Lucru\Mutat\NewsRO.exe'
Wait-Window $p | Out-Null
Start-Sleep -Seconds 3
if ((Test-Path C:\Lucru\Mutat\NewsRO-Date) -or (Get-Item C:\Lucru\Mutat\data\newsro.sqlite).Length -lt $articles) { throw 'The older folder was not taken over' }
if (-not (Test-Path C:\Lucru\Mutat\data\in-folosinta)) { throw 'The folder is not kept for the running copy' }
Close-App $p
Say 'NewsRO-Date from an older version was taken over'

# The folder is open on another computer (shared drive): a clear message, the database is not touched.
Start-Sleep -Seconds 3
$other = [IO.File]::Open('C:\Lucru\Mutat\data\in-folosinta', 'OpenOrCreate', 'ReadWrite', 'None')
$p = Start-App 'C:\Lucru\Mutat\NewsRO.exe'
$text = Read-Message
if ($text -notmatch 'deja folosit') { throw "Unexpected message: $text" }
if (-not $p.WaitForExit(10000)) { throw 'NewsRO stayed open after the message' }
$other.Close()
Say 'Folder open elsewhere: explained, then closed'

# Opened from inside the zip, Windows runs a copy from the account's Temp folder: nothing may be kept there.
$inZip = 'C:\Users\angajat\AppData\Local\Temp\Temp1_NewsRO-Portabil.zip\NewsRO'
New-Item -ItemType Directory -Force $inZip | Out-Null
Copy-Item C:\Lucru\Mutat\NewsRO.exe $inZip
& icacls (Split-Path $inZip) /grant "*${Sid}:(OI)(CI)M" | Out-Null
$p = Start-App "$inZip\NewsRO.exe"
$text = Read-Message
if ($text -notmatch 'Dezarhivează') { throw "Unexpected message: $text" }
if (-not $p.WaitForExit(10000)) { throw 'NewsRO stayed open after the message' }
if (Test-Path "$inZip\data") { throw 'It kept data in the Temp folder' }
Say 'Opened from inside the zip: explained, then closed'
exit 0
