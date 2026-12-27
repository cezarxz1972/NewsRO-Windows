# Process Monitor writes down every change that NewsRO and WebView2 make between the two calls.
function Start-Monitor {
  Invoke-WebRequest https://download.sysinternals.com/files/ProcessMonitor.zip -OutFile monitor.zip
  Expand-Archive monitor.zip C:\monitor -Force
  python -m pip install -q procmon-parser==0.4.0
  python "$PSScriptRoot/isolation.py" filter C:\monitor\filter.pmc
  Start-Process C:\monitor\Procmon64.exe '/AcceptEula /Quiet /Minimized /LoadConfig C:\monitor\filter.pmc /BackingFile C:\monitor\log.pml'
  Start-Process C:\monitor\Procmon64.exe /WaitForIdle -Wait
}

# Prints every change outside the folders; false when NewsRO.exe made one.
function Stop-Monitor([string[]]$Folders) {
  Start-Process C:\monitor\Procmon64.exe /Terminate -Wait
  New-Item -ItemType Directory -Force report | Out-Null
  python "$PSScriptRoot/isolation.py" report C:\monitor\log.pml @Folders 2>&1 | Tee-Object report/izolare.txt | Out-Host
  $LASTEXITCODE -eq 0
}
