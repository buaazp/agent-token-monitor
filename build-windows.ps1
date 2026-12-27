$ErrorActionPreference = "Stop"

$ProjectDir = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $ProjectDir

Write-Host "[1/5] Ensuring Windows icon assets..."
if (!(Test-Path "$ProjectDir\windows\app.ico") -or !(Test-Path "$ProjectDir\windows\icon_64.rgba")) {
    python "$ProjectDir\windows\gen_icon.py"
    if ($LASTEXITCODE -ne 0) { throw "Failed to generate Windows icon assets" }
}

Write-Host "[2/5] Stopping any running AgentTokenMonitor instance..."
Get-Process -Name "AgentTokenMonitor" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

Write-Host "[3/5] Locating Rust & MinGW-w64 toolchain..."
$mingwBin = (Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.MSVCRT*\mingw64\bin" -Directory -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
if ($mingwBin) {
    $env:Path = "$HOME\.cargo\bin;$mingwBin;" + $env:Path
} else {
    $env:Path = "$HOME\.cargo\bin;" + $env:Path
}

$tmpDir = Join-Path $ProjectDir "target\tmp"
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$env:TMP = $tmpDir
$env:TEMP = $tmpDir
$env:TMPDIR = $tmpDir

Write-Host "[4/5] Building AgentTokenMonitor.exe (release, desktop feature)..."
cargo build --release --features desktop --bin AgentTokenMonitor
$buildCode = $LASTEXITCODE
Remove-Item -Recurse -Force $tmpDir -ErrorAction SilentlyContinue
if ($buildCode -ne 0) { throw "cargo build failed with exit code $buildCode" }

Write-Host "[5/5] Packaging & creating Start Menu shortcut..."
$srcExe = Join-Path $ProjectDir "target\release\AgentTokenMonitor.exe"
$distDir = Join-Path $ProjectDir "dist"
$installDir = Join-Path $env:LOCALAPPDATA "Programs\AgentTokenMonitor"
New-Item -ItemType Directory -Force -Path $distDir | Out-Null
New-Item -ItemType Directory -Force -Path $installDir | Out-Null

$distExe = Join-Path $distDir "AgentTokenMonitor.exe"
$installExe = Join-Path $installDir "AgentTokenMonitor.exe"
Copy-Item -Force $srcExe $distExe
Copy-Item -Force $srcExe $installExe

# Copy WebView2Loader.dll (x64) required by wry/webview2-com-sys on Windows GNU target.
$wv2Dll = Get-ChildItem "$ProjectDir\target\release\build\webview2-com-sys" -Recurse -Filter "WebView2Loader.dll" -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match "\\x64\\" } |
    Sort-Object LastWriteTime -Descending |
    Select-Object -First 1
if (-not $wv2Dll) { throw "WebView2Loader.dll (x64) not found under target\release\build\webview2-com-sys" }
Copy-Item -Force $wv2Dll.FullName (Join-Path $distDir "WebView2Loader.dll")
Copy-Item -Force $wv2Dll.FullName (Join-Path $installDir "WebView2Loader.dll")

$startMenu = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs\Agent Token Monitor.lnk"
$ws = New-Object -ComObject WScript.Shell
$sc = $ws.CreateShortcut($startMenu)
$sc.TargetPath = $installExe
$sc.WorkingDirectory = $installDir
$sc.IconLocation = "$installExe,0"
$sc.Description = "Agent Token & API Value Telemetry Monitor"
$sc.Save()

$sizeMb = [Math]::Round((Get-Item $installExe).Length / 1MB, 2)
Write-Host "Done!"
Write-Host "  Dist EXE:     $distExe ($sizeMb MB)"
Write-Host "  Installed:    $installExe"
Write-Host "  Start Menu:   $startMenu"
