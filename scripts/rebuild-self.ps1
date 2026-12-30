<#
.SYNOPSIS
Safely rebuilds ppi, runs the xtask verification suite, and swaps the installed binary
with automatic backup to ppi.prev.exe for instant rollback.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = (Join-Path $env:USERPROFILE ".ppi\bin")
)

$ErrorActionPreference = "Stop"

Write-Host "[1/4] Running architecture guard & tests..." -ForegroundColor Cyan
cargo run -p xtask -- check
if ($LASTEXITCODE -ne 0) { throw "xtask check failed; aborting install." }

Write-Host "[2/4] Building release binary..." -ForegroundColor Cyan
cargo build --release -p ppi-cli
if ($LASTEXITCODE -ne 0) { throw "Release build failed." }

$built = Join-Path $PSScriptRoot "..\target\release\ppi.exe"
if (-not (Test-Path $built)) { throw "Built binary not found at $built" }

Write-Host "[3/4] Running smoke check on built binary..." -ForegroundColor Cyan
& $built --version
if ($LASTEXITCODE -ne 0) { throw "Built binary smoke check failed." }

Write-Host "[4/4] Installing to $InstallDir (keeping rollback backup)..." -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
$target = Join-Path $InstallDir "ppi.exe"
$backup = Join-Path $InstallDir "ppi.prev.exe"
$staging = Join-Path $InstallDir "ppi.new.exe"

Copy-Item -Force $built $staging
if (Test-Path $target) {
    if (Test-Path $backup) { Remove-Item -Force $backup }
    Move-Item -Force $target $backup
}
Move-Item -Force $staging $target

Write-Host "Installed $target (previous binary backed up to $backup)." -ForegroundColor Green
