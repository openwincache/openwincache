# Dot-source this in a PowerShell session to activate the project-local portable toolchain (if present).
$root = Split-Path -Parent $PSScriptRoot
$rootSlash = ($root -replace "\\", "/").TrimEnd("/")
$mingwBin = Join-Path $root ".toolchain\llvm-mingw\bin"
$toolchainFile = Join-Path $root "rust-toolchain.toml"
$useGnu = (Test-Path $mingwBin) -and (Test-Path $toolchainFile) -and ((Get-Content $toolchainFile -Raw) -match "windows-gnu")
if ($useGnu) {
    if (-not (($env:PATH -split ";") -contains $mingwBin)) {
        $env:PATH = "$mingwBin;$env:PATH"
    }
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = "$rootSlash/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-gcc.exe"
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_AR = "$rootSlash/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-ar.exe"
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS = "-C link-arg=-L$rootSlash/.toolchain/stubs"
    $env:CC_x86_64_pc_windows_gnu = "$rootSlash/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-gcc.exe"
    $env:CXX_x86_64_pc_windows_gnu = "$rootSlash/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-g++.exe"
    $env:AR_x86_64_pc_windows_gnu = "$rootSlash/.toolchain/llvm-mingw/bin/x86_64-w64-mingw32-ar.exe"
    Write-Host "OpenWinCache dev env active for this session (portable llvm-mingw)."
} else {
    foreach ($v in @(
        "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER",
        "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_AR",
        "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS",
        "CC_x86_64_pc_windows_gnu",
        "CXX_x86_64_pc_windows_gnu",
        "AR_x86_64_pc_windows_gnu"
    )) {
        Remove-Item "Env:$v" -ErrorAction SilentlyContinue
    }
    Write-Host "OpenWinCache dev env active (using system Rust toolchain)."
}
