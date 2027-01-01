$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host '=== Free New Desk Route B (Pure Rust + Tauri 2 + WebView2 + QuickJS-NG, Zero Node) Build ==='

# 1. Verify Rust / Cargo toolchain
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
  Write-Error 'Rust toolchain (cargo/rustc) not found. Install via: winget install Rustlang.Rustup'
  exit 2
}

# 2. Build C++ PlayerHost & smb-helper
$cmake = (Get-Command cmake -ErrorAction SilentlyContinue).Source
if (-not $cmake) {
  $vsCmake = 'C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe'
  if (Test-Path $vsCmake) { $cmake = $vsCmake }
}
if (-not $cmake) {
  Write-Error 'CMake not found (install Visual Studio 2022 BuildTools C++ CMake tools).'
  exit 2
}

& $cmake -S native/player-host -B native/player-host/build -A x64
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& $cmake --build native/player-host/build --config Release
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 3. Build TypeScript workspaces, Vite renderer, and root CA bundle (Zero Node sidecar in Route B!)
if (-not (Test-Path 'assets\app-icon.ico')) {
  npm run prepare:icons
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
node -e "const fs=require('fs'),tls=require('tls');fs.mkdirSync('dist',{recursive:true});fs.writeFileSync('dist/player-public-roots.pem',tls.rootCertificates.join('\n')+'\n');"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
npm run build
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 4. Ensure Android Companion APK exists and is synced to latest release build (no node.exe / route-a-sidecar staged in Route B)
$sidecarDir = Join-Path $root '.packaging\route-a-sidecar'
if (Test-Path $sidecarDir) { Remove-Item -Recurse -Force $sidecarDir }
$strayNode = Get-ChildItem (Join-Path $root '.packaging') -Recurse -Filter 'node.exe' -ErrorAction SilentlyContinue
if ($strayNode) {
  Write-Error "Zero-Node gate FAILED: found unexpected node.exe in .packaging: $($strayNode.FullName)"
  exit 3
}
$stagedApk = Join-Path $root '.packaging\companion\Free-New-Desk-Companion.apk'
$releaseApk = Get-ChildItem (Join-Path $root 'dist\releases') -Filter 'Free-New-Desk-Companion-*.apk' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
if (-not $releaseApk -and -not (Test-Path $stagedApk)) {
  if (Test-Path (Join-Path $root 'scripts\build-android-companion.mjs')) {
    node (Join-Path $root 'scripts\build-android-companion.mjs')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    $releaseApk = Get-ChildItem (Join-Path $root 'dist\releases') -Filter 'Free-New-Desk-Companion-*.apk' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime -Descending | Select-Object -First 1
  }
}
if ($releaseApk) {
  $needCopy = (-not (Test-Path $stagedApk)) -or ($releaseApk.LastWriteTime -gt (Get-Item $stagedApk).LastWriteTime) -or ($releaseApk.Length -ne (Get-Item $stagedApk).Length)
  if ($needCopy) {
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $stagedApk) | Out-Null
    Copy-Item -Force $releaseApk.FullName $stagedApk
    Write-Host "Synced latest Companion APK: $($releaseApk.Name) -> .packaging/companion/Free-New-Desk-Companion.apk"
  }
}

# 5. Build Tauri 2 installer
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }
Push-Location (Join-Path $root 'apps\desktop-tauri')
try {
  cargo test --release -- --skip test_live_local_headless_android_e2e
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  cargo build --release
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  if (Get-Command cargo-tauri -ErrorAction SilentlyContinue) {
    cargo tauri build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  } elseif (Get-Command npx -ErrorAction SilentlyContinue) {
    npx --yes @tauri-apps/cli@^2 build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  } else {
    Write-Warning 'tauri-cli not installed; built release binary only.'
  }
} finally {
  Pop-Location
}

# 6. Hard installer size gate (Route B Zero-Node target <= 48.0 MiB, vs 143.9 MiB Electron baseline)
$nsisDir = Join-Path $root 'apps\desktop-tauri\target\release\bundle\nsis'
if (Test-Path $nsisDir) {
  $setup = Get-ChildItem $nsisDir -Filter '*.exe' | Sort-Object LastWriteTime -Descending | Select-Object -First 1
  if ($setup) {
    $sizeMiB = [Math]::Round($setup.Length / 1MB, 2)
    Write-Host "Route B Zero-Node NSIS installer: $($setup.Name) = $sizeMiB MiB"
    if ($sizeMiB -gt 48.0) {
      Write-Error "Size gate FAILED: $sizeMiB MiB exceeds 48.0 MiB Route B Zero-Node budget."
      exit 3
    }
    Write-Host "Size gate PASSED ($sizeMiB MiB <= 48.0 MiB, Zero node.exe!)."
  }
}
