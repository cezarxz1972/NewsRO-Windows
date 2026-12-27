# Shared by the tests: a fresh Windows account without administrator rights, the portable folder
# unzipped where that account can write, and a photo of the desktop.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace NewsRO -Name Win32 -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int c);
[DllImport("user32.dll")] public static extern bool IsHungAppWindow(IntPtr h);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowW(string c, string t);
[DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint m, IntPtr w, IntPtr l);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, System.Text.StringBuilder s, int n);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
[DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint id);
[DllImport("user32.dll")] public static extern IntPtr GetDlgItem(IntPtr h, int id);
[DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
[DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
'@

function New-Tester {
  $password = 'N1!' + [guid]::NewGuid().ToString('N').Substring(0, 12)
  $secure = ConvertTo-SecureString $password -AsPlainText -Force
  New-LocalUser -Name 'angajat' -Password $secure -AccountNeverExpires | Out-Null
  Add-LocalGroupMember -Group (Get-LocalGroup -SID 'S-1-5-32-545') -Member 'angajat' -ErrorAction SilentlyContinue
  $script:Cred = New-Object System.Management.Automation.PSCredential("$env:COMPUTERNAME\angajat", $secure)
  $script:Sid = (Get-LocalUser 'angajat').SID.Value
  # Keeps the account's registry loaded, and creates its profile.
  Start-Process powershell.exe -Credential $Cred -LoadUserProfile -WindowStyle Hidden -WorkingDirectory C:\Windows -ArgumentList '-NoProfile', '-Command', 'Start-Sleep 1500' | Out-Null
  for ($i = 0; $i -lt 60 -and -not (Test-Path "Registry::HKEY_USERS\$Sid\Software\Microsoft"); $i++) { Start-Sleep -Milliseconds 500 }
  if (Get-LocalGroupMember -Group (Get-LocalGroup -SID 'S-1-5-32-544') | Where-Object { $_.SID.Value -eq $Sid }) { throw 'The test account is an administrator' }
}

# Unzips the finished download the way a person would and returns the path of NewsRO.exe.
function Expand-App([string]$Zip, [string]$Folder) {
  Expand-Archive $Zip $Folder
  & icacls $Folder /grant "*${Sid}:(OI)(CI)M" | Out-Null
  $exe = Get-ChildItem $Folder -Recurse -Filter NewsRO.exe | Select-Object -First 1
  if (-not $exe) { throw 'NewsRO.exe is not in the zip' }
  $exe.FullName
}

# A program started for another account inherits this one's environment: it gets the folders it
# would have if the person had opened it.
function Start-AsTester([string]$Program, [string]$Arguments, [string]$Log) {
  $theirs = 'C:\Users\angajat'
  $set = @{ USERPROFILE = $theirs; APPDATA = "$theirs\AppData\Roaming"; LOCALAPPDATA = "$theirs\AppData\Local"; TEMP = "$theirs\AppData\Local\Temp"; TMP = "$theirs\AppData\Local\Temp"; USERNAME = 'angajat'; GITHUB_STEP_SUMMARY = 'C:\Lucru\raport\rezumat.md' }
  $how = @{ FilePath = $Program; Credential = $Cred; LoadUserProfile = $true; WorkingDirectory = (Split-Path $Program); PassThru = $true }
  if ($Arguments) { $how.ArgumentList = $Arguments }
  if ($Log) { $how.RedirectStandardOutput = $Log; $how.RedirectStandardError = "$Log.err" }
  $before = @{}
  foreach ($name in $set.Keys) { $before[$name] = [Environment]::GetEnvironmentVariable($name); [Environment]::SetEnvironmentVariable($name, $set[$name]) }
  try {
    $process = Start-Process @how
    # Asked for now, or the exit code is lost when the program ends.
    $process.Handle | Out-Null
    $process
  } finally { foreach ($name in $before.Keys) { [Environment]::SetEnvironmentVariable($name, $before[$name]) } }
}

function Start-App([string]$Exe) { Start-AsTester $Exe }

# By title: NewsRO also owns an invisible helper window that .NET can take for the main one.
function Get-Window($Process) {
  $h = [NewsRO.Win32]::FindWindowW([NullString]::Value, 'NewsRO')
  if ($h -eq [IntPtr]::Zero -or -not [NewsRO.Win32]::IsWindowVisible($h)) { return [IntPtr]::Zero }
  $id = [uint32]0
  [NewsRO.Win32]::GetWindowThreadProcessId($h, [ref]$id) | Out-Null
  if ($id -eq $Process.Id) { $h } else { [IntPtr]::Zero }
}

# What the X button does.
function Close-App($Process) {
  $h = Get-Window $Process
  if ($h -eq [IntPtr]::Zero) { throw 'The NewsRO window is gone' }
  [NewsRO.Win32]::PostMessageW($h, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
  if (-not $Process.WaitForExit(15000)) { Save-Desktop 'not-closed.png'; throw 'NewsRO did not close when asked' }
}

# What a click on its taskbar button does. Windows lets a program change the window in front only
# after a key was pressed: here that is Alt.
function Set-Front {
  $h = [NewsRO.Win32]::FindWindowW([NullString]::Value, 'NewsRO')
  [NewsRO.Win32]::keybd_event(0x12, 0, 0, [UIntPtr]::Zero)
  [NewsRO.Win32]::keybd_event(0x12, 0, 2, [UIntPtr]::Zero)
  [NewsRO.Win32]::SetForegroundWindow($h) | Out-Null
}

function Wait-Window($Process, [int]$Seconds = 40) {
  $until = (Get-Date).AddSeconds($Seconds)
  while ((Get-Date) -lt $until) {
    $Process.Refresh()
    if ($Process.HasExited) { throw "NewsRO closed by itself with code $($Process.ExitCode)" }
    $h = Get-Window $Process
    if ($h -ne [IntPtr]::Zero) { return $h }
    Start-Sleep -Milliseconds 200
  }
  Save-Desktop 'no-window.png'
  throw "NewsRO started but no window appeared in $Seconds s"
}

# Reads the message box NewsRO shows when it cannot run, and closes it.
function Read-Message([int]$Seconds = 40) {
  for ($i = 0; $i -lt $Seconds * 5; $i++) {
    $box = [NewsRO.Win32]::FindWindowW('#32770', 'NewsRO')
    if ($box -ne [IntPtr]::Zero) {
      $text = New-Object System.Text.StringBuilder 2000
      [NewsRO.Win32]::GetWindowTextW([NewsRO.Win32]::GetDlgItem($box, 0xFFFF), $text, 2000) | Out-Null
      # The box appears a moment before its text.
      if (-not $text.Length) { Start-Sleep -Milliseconds 100; continue }
      [NewsRO.Win32]::PostMessageW($box, 0x10, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
      return $text.ToString()
    }
    Start-Sleep -Milliseconds 200
  }
  Save-Desktop 'no-message.png'
  throw 'NewsRO did not explain what is wrong'
}

# NewsRO.exe with the WebView2 processes it started: private memory now, processor time so far.
function Measure-App($Process) {
  $all = Get-CimInstance Win32_Process
  $ids = @($Process.Id)
  do { $before = $ids.Count; $ids = @(@($ids) + @($all | Where-Object { $ids -contains $_.ParentProcessId } | ForEach-Object ProcessId) | Sort-Object -Unique) } while ($ids.Count -gt $before)
  $memory = Get-CimInstance Win32_PerfRawData_PerfProc_Process | Where-Object { $ids -contains $_.IDProcess }
  $sum = { param($rows) [math]::Round(($rows | Measure-Object WorkingSetPrivate -Sum).Sum / 1MB) }
  [pscustomobject]@{
    MB = & $sum $memory
    OwnMB = & $sum ($memory | Where-Object IDProcess -EQ $Process.Id)
    Seconds = ($all | Where-Object { $ids -contains $_.ProcessId } | ForEach-Object { ($_.KernelModeTime + $_.UserModeTime) / 1e7 } | Measure-Object -Sum).Sum
  }
}

function Save-Desktop([string]$Name) {
  New-Item -ItemType Directory -Force report | Out-Null
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
  $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
  $bmp.Save((Join-Path (Resolve-Path report) $Name)); $g.Dispose(); $bmp.Dispose()
}

function Say([string]$Text) {
  Write-Host $Text
  if ($env:GITHUB_STEP_SUMMARY) { "- $Text" | Add-Content $env:GITHUB_STEP_SUMMARY }
}
