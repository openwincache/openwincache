<#
.SYNOPSIS
    One-command local dev setup for OpenWinCache on Windows (native MSVC + Skia DirectWrite UI).
    Automatically installs Rust, Visual Studio 2022 C++ Build Tools, and Inno Setup 6 via winget
    if missing, cleans up any old portable GNU toolchain, and verifies the workspace build & tests.
#>
param(
    [switch]$SkipTests
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot

Write-Host "==> OpenWinCache Dev Setup ($root)" -ForegroundColor Cyan

# 1. Ensure Rust (rustup + cargo) is installed
if (-not (Get-Command cargo -ErrorAction SilentlyContinue) -or -not (Get-Command rustup -ErrorAction SilentlyContinue)) {
    Write-Host "Rust (rustup + cargo) not found." -ForegroundColor Yellow
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        Write-Host "Installing Rustup via winget..."
        winget install --id Rustlang.Rustup -e --accept-package-agreements --accept-source-agreements
        Write-Host "Please open a new PowerShell window and re-run .\scripts\setup-dev.ps1." -ForegroundColor Green
        exit 0
    } else {
        throw "Please install Rust from https://rustup.rs/ and re-run .\scripts\setup-dev.ps1."
    }
}

# 2. Ensure Visual Studio C++ Build Tools (MSVC linker + CRT) are installed
function Test-MsvcLinker {
    if (Get-Command link.exe -ErrorAction SilentlyContinue) { return $true }
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
        $inst = & $vswhere -latest -prerelease -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath 2>$null
        if ($inst) { return $true }
    }
    return $false
}

if (-not (Test-MsvcLinker)) {
    if (-not (Get-Command winget -ErrorAction SilentlyContinue)) {
        throw "winget not found. Install Visual Studio C++ Build Tools from https://visualstudio.microsoft.com/visual-cpp-build-tools/ and re-run .\scripts\setup-dev.ps1."
    }
    Write-Host "==> Installing Visual Studio 2022 C++ Build Tools via winget (a UAC prompt may appear)..." -ForegroundColor Cyan
    winget install --id Microsoft.VisualStudio.2022.BuildTools -e --accept-package-agreements --accept-source-agreements --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
    if ($LASTEXITCODE -ne 0 -and $LASTEXITCODE -ne 3010) {
        throw "Visual Studio Build Tools install failed with exit code $LASTEXITCODE."
    }
    if (-not (Test-MsvcLinker)) {
        Write-Host "Build Tools installed; if a reboot is pending, reboot and re-run .\scripts\setup-dev.ps1." -ForegroundColor Yellow
        exit 0
    }
}

Write-Host "==> Using native Windows MSVC toolchain (with Skia DirectWrite UI)." -ForegroundColor Green

# 3. Ensure stable-x86_64-pc-windows-msvc is active and remove any old portable GNU override
$toolchains = rustup toolchain list
if (-not ($toolchains -match "stable-x86_64-pc-windows-msvc")) {
    Write-Host "Installing Rust MSVC toolchain (stable-x86_64-pc-windows-msvc)..."
    rustup toolchain install stable-x86_64-pc-windows-msvc --no-self-update
}
rustup default stable-x86_64-pc-windows-msvc | Out-Null

Remove-Item (Join-Path $root "rust-toolchain.toml") -ErrorAction SilentlyContinue
$oldToolchainDir = Join-Path $root ".toolchain"
if (Test-Path $oldToolchainDir) {
    Write-Host "==> Removing old portable .toolchain\ folder..." -ForegroundColor DarkGray
    Remove-Item $oldToolchainDir -Recurse -Force -ErrorAction SilentlyContinue
}

# 4. Ensure Inno Setup 6 (ISCC.exe) is installed for building Windows Setup installers (`cargo installer`)
function Find-InnoSetup {
    $cmd = Get-Command iscc -ErrorAction SilentlyContinue
    if ($cmd) { return $cmd.Source }
    $candidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "$env:ProgramFiles\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    )
    foreach ($p in $candidates) {
        if ($p -and (Test-Path $p)) { return $p }
    }
    return $null
}

$isccPath = Find-InnoSetup
if (-not $isccPath) {
    if (Get-Command winget -ErrorAction SilentlyContinue) {
        Write-Host "==> Installing Inno Setup 6 via winget (for 'cargo installer')..." -ForegroundColor Cyan
        winget install --id JRSoftware.InnoSetup -e --accept-package-agreements --accept-source-agreements --silent
        $isccPath = Find-InnoSetup
        if ($isccPath) {
            Write-Host "==> Inno Setup 6 installed: $isccPath" -ForegroundColor Green
        } else {
            Write-Warning "Inno Setup install finished, but ISCC.exe was not found yet. Open a new terminal or install from https://jrsoftware.org/isinfo.php."
        }
    } else {
        Write-Warning "winget not found; skipping Inno Setup 6 (optional, only needed for 'cargo installer')."
    }
} else {
    Write-Host "==> Found Inno Setup 6: $isccPath" -ForegroundColor Green
}

# 5. Clear any stale GNU env vars in this session
. (Join-Path $PSScriptRoot "dev-env.ps1")

# 6. Verify workspace build & tests
if (-not $SkipTests) {
    Write-Host "==> Running workspace tests (virtual sandbox only, zero physical disk touch)..." -ForegroundColor Cyan
    Push-Location $root
    try {
        cmd /c "cargo test --workspace 2>&1"
        if ($LASTEXITCODE -ne 0) {
            throw "cargo test failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
}

Write-Host "`nSetup complete! Quick commands:" -ForegroundColor Green
Write-Host "  cargo dev"
Write-Host "  cargo test-all"
Write-Host "  cargo dist"
Write-Host "  cargo installer"
