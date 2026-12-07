$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

Write-Host '=== Free New Desk V1.7.0 Route A (Tauri 2 + WebView2 + Trimmed Node Sidecar) Build ==='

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

# 3. Build TypeScript workspaces, Vite renderer, root CA bundle, and trimmed runtime-node-modules (~9.3 MiB)
if (-not (Test-Path 'assets\app-icon.ico')) {
  npm run prepare:icons
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
node -e "const fs=require('fs'),tls=require('tls');fs.mkdirSync('dist',{recursive:true});fs.writeFileSync('dist/player-public-roots.pem',tls.rootCertificates.join('\n')+'\n');"
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
npm run build
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
npm run prepare:runtime
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

# 4. Stage Route A Node sidecar bundle
$sidecarDir = Join-Path $root '.packaging\route-a-sidecar'
if (Test-Path $sidecarDir) { Remove-Item -Recurse -Force $sidecarDir }
New-Item -ItemType Directory -Force -Path $sidecarDir | Out-Null
$nodeExe = (Get-Command node).Source
Copy-Item -Force $nodeExe (Join-Path $sidecarDir 'node.exe')
Copy-Item -Force (Join-Path $root 'scripts\route-a-sidecar.mjs') (Join-Path $sidecarDir 'sidecar-entry.mjs')
Copy-Item -Recurse -Force (Join-Path $root '.packaging\runtime-node-modules') (Join-Path $sidecarDir 'node_modules')
if (-not (Test-Path (Join-Path $root '.packaging\companion\Free-New-Desk-Companion.apk'))) {
  if (Test-Path (Join-Path $root 'scripts\build-android-companion.mjs')) {
    node (Join-Path $root 'scripts\build-android-companion.mjs')
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  }
}

# 5. Build Tauri 2 installer
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path $cargoBin) { $env:PATH = "$cargoBin;$env:PATH" }
Push-Location (Join-Path $root 'apps\desktop-tauri')
try {
  cargo test --release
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

# 6. Hard installer size gate (<= 71.9 MiB = 50% of 143.9 MiB baseline)
$nsisDir = Join-Path $root 'apps\desktop-tauri\target\release\bundle\nsis'
if (Test-Path $nsisDir) {
  $setup = Get-ChildItem $nsisDir -Filter '*.exe' | Select-Object -First 1
  if ($setup) {
    $sizeMiB = [Math]::Round($setup.Length / 1MB, 2)
    Write-Host "Route A NSIS installer: $($setup.Name) = $sizeMiB MiB"
    if ($sizeMiB -gt 71.9) {
      Write-Error "Size gate FAILED: $sizeMiB MiB exceeds 71.9 MiB (50% of V1.7.0 Electron baseline)."
      exit 3
    }
    Write-Host "Size gate PASSED ($sizeMiB MiB <= 71.9 MiB)."
  }
}
