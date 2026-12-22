# Production Windows Service installer (run as Administrator).
# By default installs the service in config-driven mode (`--service`), so settings are managed
# via the OpenWinCache desktop UI and persisted in %ProgramData%\OpenWinCache\config.json.
param(
    [Nullable[int]]$PhysicalDisk = $null,
    [string]$CacheFile = "",
    [int]$CacheSizeMb = 65536,
    [switch]$WriteBack
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$svcExe = Join-Path $root "target\release\openwincache-svc.exe"
if (-not (Test-Path $svcExe)) {
    throw "Build release binaries first: cargo dist"
}

$binArgs = "`"$svcExe`" --service"
if ($null -ne $PhysicalDisk) {
    if ([string]::IsNullOrWhiteSpace($CacheFile)) {
        throw "-CacheFile is required when -PhysicalDisk is specified."
    }
    $binArgs += " --physical-disk $PhysicalDisk --cache-file `"$CacheFile`" --prod-cache-mb $CacheSizeMb --attach-msiscsi"
    if ($WriteBack) { $binArgs += " --write-back" }
}

# Ensure Windows iSCSI Initiator service starts automatically with Windows.
sc.exe config MSiSCSI start= auto | Out-Null
sc.exe start MSiSCSI 2>$null | Out-Null

# Create or update OpenWinCache service with explicit MSiSCSI dependency.
$existing = sc.exe query OpenWinCache 2>$null
if ($LASTEXITCODE -eq 0) {
    sc.exe stop OpenWinCache 2>$null | Out-Null
    for ($i = 0; $i -lt 60; $i++) {
        $q = (sc.exe query OpenWinCache) -join "`n"
        if ($q -match "STOPPED") { break }
        Start-Sleep -Milliseconds 500
    }
    sc.exe config OpenWinCache binPath= $binArgs start= auto depend= MSiSCSI DisplayName= "OpenWinCache Block Cache Service" | Out-Null
} else {
    sc.exe create OpenWinCache binPath= $binArgs start= auto depend= MSiSCSI DisplayName= "OpenWinCache Block Cache Service" | Out-Null
}

sc.exe description OpenWinCache "User-mode block-level SSD cache for secondary hard drives." | Out-Null
sc.exe failure OpenWinCache reset= 86400 actions= restart/2000/restart/5000/restart/10000 | Out-Null
& (Join-Path (Split-Path $svcExe) "openwincache-cli.exe") service configure | Out-Null
sc.exe start OpenWinCache | Out-Null
Write-Host "OpenWinCache service installed and started (auto-start with Windows, depends on MSiSCSI)."
