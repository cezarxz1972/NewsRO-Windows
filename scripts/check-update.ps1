# Builds two versions with a throwaway key, installs the older one, and lets it update itself
# from a feed on this machine. Used by .github/workflows/release-windows.yml on pull requests.
$ErrorActionPreference = "Stop"
$port = 8099
$work = "$env:RUNNER_TEMP\update"
New-Item -ItemType Directory -Force $work, "$work\feed", dist | Out-Null

cargo tauri signer generate --ci --password "" --write-keys "$work\key"
if ($LASTEXITCODE) { throw "no key" }
$env:TAURI_SIGNING_PRIVATE_KEY = Get-Content "$work\key" -Raw
$env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = ""
$public = (Get-Content "$work\key.pub" -Raw).Trim()

function Build($version) {
  @{
    version = $version
    bundle = @{ createUpdaterArtifacts = $true }
    plugins = @{ updater = @{
      pubkey = $public
      endpoints = @("http://127.0.0.1:$port/latest.json")
      dangerousInsecureTransportProtocol = $true
    } }
  } | ConvertTo-Json -Depth 6 | Set-Content "$work\$version.json"
  Push-Location src-tauri
  cargo tauri build --bundles nsis --config "$work\$version.json" -- --locked
  if ($LASTEXITCODE) { throw "build $version failed" }
  Pop-Location
  Get-ChildItem target/release/bundle/nsis -Filter "*_${version}_*-setup.exe" | Select-Object -First 1
}

$old = Build "0.0.1"
$new = Build "0.0.2"
Copy-Item $new.FullName "$work\feed\setup.exe"
@{
  version = "0.0.2"
  platforms = @{ "windows-x86_64" = @{
    signature = (Get-Content "$($new.FullName).sig" -Raw).Trim()
    url = "http://127.0.0.1:$port/setup.exe"
  } }
} | ConvertTo-Json -Depth 4 | Set-Content "$work\feed\latest.json"

Start-Process $old.FullName -ArgumentList "/S" -Wait
$exe = "$env:LOCALAPPDATA\NewsRO\NewsRO.exe"
if (-not (Test-Path $exe)) { throw "not installed at $exe" }
"Installed $((Get-Item $exe).VersionInfo.ProductVersion)"

$server = Start-Process python -ArgumentList "-m http.server $port --bind 127.0.0.1 --directory $work\feed" -PassThru -WindowStyle Hidden
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = "--remote-debugging-port=9222"
$env:NODE_PATH = "$env:RUNNER_TEMP\tools\node_modules"
try {
  Start-Process $exe
  node scripts/check-update.js
  if ($LASTEXITCODE) { throw "the app did not start the update" }
  foreach ($i in 1..60) {
    Start-Sleep 2
    $now = (Get-Item $exe -ErrorAction SilentlyContinue).VersionInfo.ProductVersion
    if ($now -eq "0.0.2" -and (Get-Process NewsRO -ErrorAction SilentlyContinue)) { break }
  }
  "0.0.1 -> $now"
  if ($now -ne "0.0.2") { throw "still $now after the update" }
  if (-not (Get-Process NewsRO -ErrorAction SilentlyContinue)) { throw "the new version did not open" }
} finally {
  Stop-Process $server -ErrorAction SilentlyContinue
}
