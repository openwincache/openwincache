# Starts an ephemeral OpenWinCache sandbox service and tears everything down cleanly on exit.
param(
    [int]$HddMb = 64,
    [int]$CacheMb = 16,
    [int]$HddLatencyMs = 4,
    [int]$Port = 13260,
    [switch]$WriteBack
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot\dev-env.ps1"

$wbArg = if ($WriteBack) { "--write-back" } else { "" }
Write-Host "Starting OpenWinCache SANDBOX (HDD=${HddMb}MiB @ ${HddLatencyMs}ms, Cache=${CacheMb}MiB, Port=$Port)..."
Write-Host "In another terminal (after dot-sourcing .\scripts\dev-env.ps1), try:"
Write-Host "  cargo run -p openwincache-cli -- --sandbox status"
Write-Host "  cargo run -p openwincache-cli -- iscsi-test --addr 127.0.0.1:$Port"
Write-Host "  cargo run -p openwincache-cli -- bench --addr 127.0.0.1:$Port --workload gaming"
Write-Host "  cargo run -p openwincache-ui -- --sandbox"
Write-Host "Press Ctrl+C to stop and leave zero lingering state."

Push-Location $root
try {
    $argsList = @("run", "-p", "openwincache-service", "--", "--sandbox",
        "--hdd-mb", $HddMb, "--cache-mb", $CacheMb, "--hdd-latency-ms", $HddLatencyMs, "--port", $Port)
    if ($WriteBack) { $argsList += "--write-back" }
    & cargo @argsList
} finally {
    Pop-Location
}
