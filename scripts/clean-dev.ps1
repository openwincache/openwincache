<#
.SYNOPSIS
    Removes local OpenWinCache build & portable toolchain artifacts cleanly.
#>
param(
    [switch]$RemoveRustToolchain
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

foreach ($p in @(".toolchain", "target", "rust-toolchain.toml")) {
    $full = Join-Path $root $p
    if (Test-Path $full) {
        Write-Host "Removing $full..."
        Remove-Item $full -Recurse -Force
    }
}

if ($RemoveRustToolchain -and (Get-Command rustup -ErrorAction SilentlyContinue)) {
    Write-Host "Removing stable-x86_64-pc-windows-gnu toolchain from rustup..."
    rustup toolchain uninstall stable-x86_64-pc-windows-gnu 2>$null | Out-Null
    rustup target remove x86_64-pc-windows-gnu 2>$null | Out-Null
}

Write-Host "Workspace cleaned." -ForegroundColor Green
