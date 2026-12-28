# Production Windows Service uninstaller + safe physical disk online recovery.
param(
    [Nullable[int]]$PhysicalDisk = $null,
    [switch]$DeleteCacheFile
)

$ErrorActionPreference = "Continue"
$root = Split-Path -Parent $PSScriptRoot
$cliExe = Join-Path $root "target\release\openwincache-cli.exe"

# 1. Ask running service to gracefully flush dirty writes, detach MSiSCSI, and bring HDD Online.
if (Test-Path $cliExe) {
    $deactArgs = @("deactivate")
    if ($DeleteCacheFile) { $deactArgs += "--delete-cache" }
    & $cliExe @deactArgs 2>$null
}

# 2. Stop the service and wait cleanly until SCM reports STOPPED (never force-kill mid-flush).
sc.exe stop OpenWinCache | Out-Null
for ($i = 0; $i -lt 120; $i++) {
    $q = (sc.exe query OpenWinCache 2>$null) -join "`n"
    if ($LASTEXITCODE -ne 0 -or $q -match "STOPPED") { break }
    Start-Sleep -Milliseconds 500
}
sc.exe delete OpenWinCache | Out-Null

# 3. Remove the OpenWinCache-owned KM-TEST loopback adapter (if installed).
if (Test-Path $cliExe) {
    & $cliExe service remove-loopback 2>$null
}

# 4. Safety net: verify physical disk is back Online (refuses if unflushed Write-Back data remains).
if (Test-Path $cliExe) {
    if ($null -ne $PhysicalDisk) {
        & $cliExe recover --disk $PhysicalDisk --confirm-physical-disk
    } else {
        & $cliExe recover --from-config --confirm-physical-disk
    }
} else {
    Write-Warning "openwincache-cli.exe not found; verify your secondary disk is Online in Disk Management (diskmgmt.msc)."
}
