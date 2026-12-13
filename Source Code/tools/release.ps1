# Builds RPlayer (release, offline, with RVP_BUILD and pinned engine hashes), builds the single
# thin online installer (`RPlayer-<ver>-setup.exe`, ~700 KB) and ensures the shared engine package
# (`rvp-engine-<EngineDate>.exe`) exists in ..\..\Executables, then writes manifest-vp.json into
# Source Code\installer\. Uploads NOTHING.
#
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\release.ps1 `
#     -Repo rust-video-player -Tag v1.1.0 -WebsiteBase https://sajjad-majdi.ource--ode.workers.dev/dl `
#     [-Build 2026121303] [-EngineDate 20261210] [-RebuildEngine] [-Notes "Note 1|Note 2"] [-OutDir DIR]
param(
  [string]$Repo = "rust-video-player",
  [string]$Tag = "",
  [string]$WebsiteBase = "https://sajjad-majdi.ource--ode.workers.dev/dl",
  [string]$Build = "",
  [string]$EngineDate = "20261210",
  [switch]$RebuildEngine,
  [string[]]$Notes = @(),
  [string]$OutDir = "",
  [string]$Live = ""
)

$ErrorActionPreference = "Stop"

$srcRoot = Split-Path -Parent $PSScriptRoot
$rvpDir = Join-Path $srcRoot "rvp"
$vendorDir = Join-Path $srcRoot "vendor"
$installerDir = Join-Path $srcRoot "installer"
$out = if ($OutDir) { $OutDir } else { Join-Path (Split-Path -Parent $srcRoot) "Executables" }

$nsis = @(
  (Join-Path $env:LOCALAPPDATA "tauri\NSIS\makensis.exe"),
  (Join-Path $env:LOCALAPPDATA "tauri\NSIS\Bin\makensis.exe"),
  "C:\Program Files (x86)\NSIS\makensis.exe",
  "C:\Program Files\NSIS\makensis.exe"
) | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $nsis) { throw "makensis.exe (NSIS) not found" }

function Get-Sha256Lower([string]$path) {
  (Get-FileHash -Algorithm SHA256 -Path $path).Hash.ToLowerInvariant()
}

# Read version from rvp\Cargo.toml
$cargoText = Get-Content -Raw -Encoding UTF8 (Join-Path $rvpDir "Cargo.toml")
$verMatch = [regex]::Match($cargoText, '(?m)^\s*version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) { throw "Could not find version in rvp\Cargo.toml" }
$ver = $verMatch.Groups[1].Value

if (-not $Tag) { $Tag = "v$ver" }
if (-not $Build) { $Build = (Get-Date -Format "yyyyMMdd") + "01" }
$buildNum = [uint64]$Build

$dll = Join-Path $vendorDir "libmpv-2.dll"
if (-not (Test-Path $dll)) { throw "Missing engine dll: $dll" }
$engineDllHash = Get-Sha256Lower $dll

New-Item -ItemType Directory -Force $out | Out-Null

# Ensure standalone engine package exists (built once per libmpv version)
$enginePkgName = "rvp-engine-$EngineDate.exe"
$enginePkgPath = Join-Path $out $enginePkgName
if ($RebuildEngine -or -not (Test-Path $enginePkgPath)) {
  $engStage = Join-Path $env:TEMP "rvp-engine-stage"
  if (Test-Path $engStage) { Remove-Item -Recurse -Force $engStage }
  New-Item -ItemType Directory -Force $engStage | Out-Null
  Copy-Item $dll (Join-Path $engStage "libmpv-2.dll") -Force
  Copy-Item (Join-Path $vendorDir "LICENSE.GPL-2.0.txt") (Join-Path $engStage "LICENSE.GPL-2.0.txt") -Force
  Copy-Item (Join-Path $vendorDir "LIBMPV-SOURCE.txt") (Join-Path $engStage "LIBMPV-SOURCE.txt") -Force
  $engNsi = Join-Path $installerDir "engine.nsi"
  Write-Host "Building standalone engine package: $enginePkgPath"
  & $nsis /V2 "/DSTAGE=$engStage" "/DOUTFILE=$enginePkgPath" $engNsi
  if ($LASTEXITCODE -ne 0) { throw "makensis (engine) failed" }
  Remove-Item -Recurse -Force $engStage -ErrorAction SilentlyContinue
} else {
  Write-Host "Reusing existing engine package: $enginePkgPath"
}

$enginePkgSize = (Get-Item $enginePkgPath).Length
$enginePkgHash = Get-Sha256Lower $enginePkgPath

Write-Host "Building RPlayer $ver (build $buildNum)..."
$envNames = @("RVP_BUILD", "RVP_ENGINE_NAME", "RVP_ENGINE_DLL_SHA256", "RVP_ENGINE_PKG_SHA256", "RVP_ENGINE_PKG_SIZE")
$savedEnv = @{}
foreach ($k in $envNames) { $savedEnv[$k] = [Environment]::GetEnvironmentVariable($k, "Process") }

try {
  $env:RVP_BUILD = "$buildNum"
  $env:RVP_ENGINE_NAME = $enginePkgName
  $env:RVP_ENGINE_DLL_SHA256 = $engineDllHash
  $env:RVP_ENGINE_PKG_SHA256 = $enginePkgHash
  $env:RVP_ENGINE_PKG_SIZE = "$enginePkgSize"

  Push-Location $rvpDir
  & cargo build --release --offline --bin RustVideoPlayer
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
  Pop-Location
  foreach ($k in $envNames) {
    if ($null -eq $savedEnv[$k]) {
      Remove-Item "Env:$k" -ErrorAction SilentlyContinue
    } else {
      [Environment]::SetEnvironmentVariable($k, $savedEnv[$k], "Process")
    }
  }
}

$binDir = if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR "release" } else { Join-Path $rvpDir "target\release" }
$exe = Join-Path $binDir "RustVideoPlayer.exe"
if (-not (Test-Path $exe)) { throw "Missing built exe: $exe" }

# Stage thin installer files (no libmpv-2.dll)
$stage = Join-Path $env:TEMP "rvp-release-stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force (Join-Path $stage "fonts") | Out-Null

Copy-Item $exe (Join-Path $stage "RustVideoPlayer.exe") -Force
Copy-Item (Join-Path $rvpDir "assets\app.ico") (Join-Path $stage "app.ico") -Force
Copy-Item (Join-Path $vendorDir "fonts\Vazirmatn-Medium.ttf") (Join-Path $stage "fonts\Vazirmatn-Medium.ttf") -Force
Copy-Item (Join-Path $vendorDir "fonts\OFL.txt") (Join-Path $stage "fonts\OFL.txt") -Force

$nsi = Join-Path $installerDir "rvp.nsi"
$setupName = "RPlayer-$ver-setup.exe"
$setupPath = Join-Path $out $setupName

Write-Host "Building thin setup: $setupPath"
& $nsis /V2 "/DVERSION=$ver" "/DSTAGE=$stage" "/DOUTFILE=$setupPath" $nsi
if ($LASTEXITCODE -ne 0) { throw "makensis (thin setup) failed" }

$ghBase = "https://github.com/Sajjad-Majdi/$Repo/releases/download/$Tag"
$webBase = $WebsiteBase.TrimEnd('/')

$setupSize = (Get-Item $setupPath).Length
$setupHash = Get-Sha256Lower $setupPath

$notesList = @()
foreach ($n in $Notes) {
  foreach ($part in $n.Split('|')) {
    if (-not [string]::IsNullOrWhiteSpace($part)) { $notesList += $part.Trim() }
  }
}

$setupUrls = @(
  "$webBase/$setupName",
  "$ghBase/$setupName"
)

$manifestObj = [ordered]@{
  vp = [ordered]@{
    version = $ver
    build   = $buildNum
    notes   = $notesList
    small   = [ordered]@{
      urls   = $setupUrls
      size   = $setupSize
      sha256 = $setupHash
      engine = $engineDllHash
    }
    full    = [ordered]@{
      urls   = $setupUrls
      size   = $setupSize
      sha256 = $setupHash
    }
  }
}

$manifestPath = Join-Path $installerDir "manifest-vp.json"
$jsonText = $manifestObj | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($manifestPath, $jsonText + "`n", (New-Object System.Text.UTF8Encoding($false)))

Write-Host "Wrote manifest: $manifestPath"
Write-Host "Engine package (upload once to tag engine-v1): $enginePkgName ($enginePkgSize bytes, sha256=$enginePkgHash)"
Get-Item $setupPath, $enginePkgPath | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize
