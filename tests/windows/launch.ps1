# Starts the built NewsRO.exe the way a person would (no debugging flags), checks that a window
# appears and stays up, photographs the desktop and measures the memory of the whole process tree.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Out, [int]$Seconds = 45)
$ErrorActionPreference = 'Stop'
New-Item -ItemType Directory -Force -Path $Out | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace NewsRO -Name Win32 -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
[DllImport("user32.dll")] public static extern bool IsHungAppWindow(IntPtr h);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
'@

function Save-Desktop([string]$name) {
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save((Join-Path $Out $name)); $g.Dispose(); $bmp.Dispose()
}

# NewsRO.exe plus every WebView2 process below it.
function Get-Tree([int]$root) {
  $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name
  $ids = @($root); $grown = $true
  while ($grown) {
    $more = @($all | Where-Object { $ids -contains $_.ParentProcessId -and $ids -notcontains $_.ProcessId } | ForEach-Object { [int]$_.ProcessId })
    $grown = $more.Count -gt 0; $ids += $more
  }
  $ids
}
function Measure-Tree([int]$root) {
  $ids = Get-Tree $root
  $private = 0; $working = 0
  $perf = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process | Where-Object { $ids -contains $_.IDProcess }
  foreach ($p in $perf) { $private += $p.WorkingSetPrivate; $working += $p.WorkingSet }
  [ordered]@{ processes = $ids.Count; privateWorkingSetMB = [math]::Round($private / 1MB); workingSetMB = [math]::Round($working / 1MB) }
}

$started = Get-Date
$p = Start-Process -FilePath $Exe -PassThru
while (((Get-Date) - $started).TotalSeconds -lt 40) {
  $p.Refresh()
  if ($p.HasExited) { throw "NewsRO closed by itself with code $($p.ExitCode)" }
  if ($p.MainWindowHandle -ne [IntPtr]::Zero) { break }
  Start-Sleep -Milliseconds 200
}
if ($p.MainWindowHandle -eq [IntPtr]::Zero) { Save-Desktop 'no-window.png'; throw 'NewsRO started but no window appeared in 40 s' }
$windowAfter = [math]::Round(((Get-Date) - $started).TotalSeconds, 1)
[NewsRO.Win32]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Seconds $Seconds
$p.Refresh()
if ($p.HasExited) { throw "NewsRO closed by itself with code $($p.ExitCode)" }
if ([NewsRO.Win32]::IsHungAppWindow($p.MainWindowHandle)) { throw 'The NewsRO window is not responding' }
Save-Desktop 'desktop.png'
$open = Measure-Tree $p.Id

# A second launch must focus the running window, not open another copy.
$second = Start-Process -FilePath $Exe -PassThru
if (-not $second.WaitForExit(15000)) { throw 'A second copy of NewsRO stayed open' }

[NewsRO.Win32]::ShowWindow($p.MainWindowHandle, 6) | Out-Null   # minimize
Start-Sleep -Seconds 20
$minimized = Measure-Tree $p.Id
[NewsRO.Win32]::ShowWindow($p.MainWindowHandle, 9) | Out-Null   # restore
Start-Sleep -Seconds 4
Save-Desktop 'restored.png'
$p.Refresh()
if ($p.HasExited) { throw 'NewsRO closed after minimize and restore' }
$title = $p.MainWindowTitle
$p.CloseMainWindow() | Out-Null
if (-not $p.WaitForExit(15000)) { throw 'NewsRO did not close when asked' }

$report = [ordered]@{ windowsVersion = (Get-CimInstance Win32_OperatingSystem).Caption; build = [Environment]::OSVersion.Version.Build; title = $title; windowAfterSeconds = $windowAfter; open = $open; minimized = $minimized; exitCode = $p.ExitCode }
$json = $report | ConvertTo-Json -Depth 4
$json | Set-Content (Join-Path $Out 'launch.json')
$json
if ($env:GITHUB_STEP_SUMMARY) {
  @"
### Launch ($($report.windowsVersion), build $($report.build))

| | |
|---|---|
| Window visible after | $windowAfter s |
| Memory, open (private) | $($open.privateWorkingSetMB) MB in $($open.processes) processes |
| Memory, minimized (private) | $($minimized.privateWorkingSetMB) MB |
"@ | Add-Content $env:GITHUB_STEP_SUMMARY
}
