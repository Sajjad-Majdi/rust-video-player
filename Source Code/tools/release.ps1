# Builds Rust Video Player (release, offline, with RVP_BUILD), builds both the full installer
# and the small exe-only update installer into ..\..\Executables, and writes manifest-vp.json
# into Source Code\installer\. Uploads NOTHING.
#
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\release.ps1 `
#     -Repo rust-video-player -Tag v1.0.0 -WebsiteBase https://sajjad-majdi.ource--ode.workers.dev/dl `
#     [-Build 2026121201] [-Notes "Note 1|Note 2"] [-OutDir DIR] [-Live path\to\wintools.json]
#
# The engine (libmpv-2.dll) is uploaded only when it changed. Give the manifest that is live now as -Live: with the
# same engine in it, its full setup stays the one for new users and only the small update is a new file to upload.
param(
  [string]$Repo = "rust-video-player",
  [string]$Tag = "",
  [string]$WebsiteBase = "https://sajjad-majdi.ource--ode.workers.dev/dl",
  [string]$Build = "",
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

# Read version from rvp\Cargo.toml
$cargoText = Get-Content -Raw -Encoding UTF8 (Join-Path $rvpDir "Cargo.toml")
$verMatch = [regex]::Match($cargoText, '(?m)^\s*version\s*=\s*"([^"]+)"')
if (-not $verMatch.Success) { throw "Could not find version in rvp\Cargo.toml" }
$ver = $verMatch.Groups[1].Value

if (-not $Tag) { $Tag = "v$ver" }
if (-not $Build) { $Build = (Get-Date -Format "yyyyMMdd") + "01" }
$buildNum = [uint64]$Build

Write-Host "Building Rust Video Player $ver (build $buildNum)..."
$prevBuild = $env:RVP_BUILD
try {
  $env:RVP_BUILD = "$buildNum"
  Push-Location $rvpDir
  & cargo build --release --offline --bin RustVideoPlayer
  if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
} finally {
  Pop-Location
  if ($null -eq $prevBuild) {
    Remove-Item Env:RVP_BUILD -ErrorAction SilentlyContinue
  } else {
    $env:RVP_BUILD = $prevBuild
  }
}

$binDir = if ($env:CARGO_TARGET_DIR) { Join-Path $env:CARGO_TARGET_DIR "release" } else { Join-Path $rvpDir "target\release" }
$exe = Join-Path $binDir "RustVideoPlayer.exe"
if (-not (Test-Path $exe)) { throw "Missing built exe: $exe" }

$dll = Join-Path $vendorDir "libmpv-2.dll"
if (-not (Test-Path $dll)) { throw "Missing engine dll: $dll" }

# Stage files
$stage = Join-Path $env:TEMP "rvp-release-stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force (Join-Path $stage "fonts") | Out-Null

Copy-Item $exe (Join-Path $stage "RustVideoPlayer.exe") -Force
Copy-Item (Join-Path $rvpDir "assets\app.ico") (Join-Path $stage "app.ico") -Force
Copy-Item $dll (Join-Path $stage "libmpv-2.dll") -Force
Copy-Item (Join-Path $vendorDir "LICENSE.GPL-2.0.txt") (Join-Path $stage "LICENSE.GPL-2.0.txt") -Force
Copy-Item (Join-Path $vendorDir "LIBMPV-SOURCE.txt") (Join-Path $stage "LIBMPV-SOURCE.txt") -Force
Copy-Item (Join-Path $vendorDir "fonts\Vazirmatn-Medium.ttf") (Join-Path $stage "fonts\Vazirmatn-Medium.ttf") -Force
Copy-Item (Join-Path $vendorDir "fonts\OFL.txt") (Join-Path $stage "fonts\OFL.txt") -Force

New-Item -ItemType Directory -Force $out | Out-Null
$nsi = Join-Path $installerDir "rvp.nsi"
$fullName = "RustVideoPlayer-$ver-setup.exe"
$smallName = "RustVideoPlayer-$ver-update.exe"
$fullPath = Join-Path $out $fullName
$smallPath = Join-Path $out $smallName

Write-Host "Building full setup: $fullPath"
& $nsis /V2 "/DVERSION=$ver" "/DSTAGE=$stage" "/DOUTFILE=$fullPath" $nsi
if ($LASTEXITCODE -ne 0) { throw "makensis (full) failed" }

Write-Host "Building small update: $smallPath"
& $nsis /V2 /DSMALL "/DVERSION=$ver" "/DSTAGE=$stage" "/DOUTFILE=$smallPath" $nsi
if ($LASTEXITCODE -ne 0) { throw "makensis (small) failed" }

function Get-Sha256Lower([string]$path) {
  (Get-FileHash -Algorithm SHA256 -Path $path).Hash.ToLowerInvariant()
}

$ghBase = "https://github.com/Sajjad-Majdi/$Repo/releases/download/$Tag"
$webBase = $WebsiteBase.TrimEnd('/')

$smallSize = (Get-Item $smallPath).Length
$smallHash = Get-Sha256Lower $smallPath
$fullSize = (Get-Item $fullPath).Length
$fullHash = Get-Sha256Lower $fullPath
$engineHash = Get-Sha256Lower $dll

$notesList = @()
foreach ($n in $Notes) {
  foreach ($part in $n.Split('|')) {
    if (-not [string]::IsNullOrWhiteSpace($part)) { $notesList += $part.Trim() }
  }
}

$manifestObj = [ordered]@{
  vp = [ordered]@{
    version = $ver
    build   = $buildNum
    notes   = $notesList
    small   = [ordered]@{
      urls   = @(
        "$webBase/$smallName",
        "$ghBase/$smallName"
      )
      size   = $smallSize
      sha256 = $smallHash
      engine = $engineHash
    }
    full    = [ordered]@{
      urls   = @(
        "$ghBase/$fullName"
      )
      size   = $fullSize
      sha256 = $fullHash
    }
  }
}

if ($Live) {
  $old = (Get-Content -Raw -Encoding UTF8 $Live | ConvertFrom-Json).vp
  if ($old.small.engine -eq $engineHash) {
    $manifestObj.vp.full = [ordered]@{ urls = @($old.full.urls); size = $old.full.size; sha256 = $old.full.sha256 }
    Write-Host "Engine unchanged: upload ONLY $smallName. The full setup stays $($old.full.urls[0])"
  } else {
    Write-Host "Engine CHANGED: upload both setups."
  }
}

$manifestPath = Join-Path $installerDir "manifest-vp.json"
$jsonText = $manifestObj | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($manifestPath, $jsonText + "`n", (New-Object System.Text.UTF8Encoding($false)))

Write-Host "Wrote manifest: $manifestPath"
Get-Item $fullPath, $smallPath | Select-Object Name, Length, LastWriteTime | Format-Table -AutoSize
