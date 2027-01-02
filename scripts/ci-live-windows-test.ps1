# Live-Windows end-to-end test: real installer, real service, real Microsoft iSCSI initiator, real NTFS.
#
# RUNS ONLY ON A GITHUB-HOSTED RUNNER (a VM that is deleted after the job). It installs a Windows
# service, starts MSiSCSI, changes the SAN policy and takes a disk offline. The "hard drive" is a
# VHDX this script creates itself; it never selects an existing disk. There is deliberately no switch
# to bypass the guard below.
param(
    [string]$InstallerDir = (Join-Path (Split-Path -Parent $PSScriptRoot) 'target\installer')
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 2.0

if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Refusing to run: this test installs a service and takes a disk offline. It only runs on GitHub-hosted runners.'
}
if (Get-Service -Name 'OpenWinCache' -ErrorAction SilentlyContinue) {
    throw 'Refusing to run: OpenWinCache is already installed on this machine.'
}

# ---------------------------------------------------------------- settings

$WorkDir    = Join-Path $env:RUNNER_TEMP 'owc-live'        # logs, uploaded when the job fails
$VhdDir     = Join-Path $env:RUNNER_TEMP 'owc-live-disk'   # the fake hard drive, never uploaded
$VhdPath    = Join-Path $VhdDir 'hdd.vhdx'
$CacheFile  = 'C:\OpenWinCache\cache.owc'
$AppDir     = Join-Path $env:ProgramFiles 'OpenWinCache'
$Cli        = Join-Path $AppDir 'openwincache-cli.exe'
$ConfigPath = Join-Path $env:ProgramData 'OpenWinCache\config.json'
$PipeName   = 'openwincache'
$DiskSizeMb = 3 * 1024 * 1024   # 3 TB, expandable
$FarOffset  = 2560GB            # second partition starts beyond the 2 TB (32-bit LBA) boundary
$NearLetter = 'T'
$FarLetter  = 'U'
$Letters    = @($NearLetter, $FarLetter)
$CacheGb    = 2

$script:Files = @{}             # path -> SHA-256 of everything that must survive
$script:DiskNumber = $null
$script:Offsets = @{}           # drive letter -> partition offset
$script:Problems = @()          # failures the test could work around to check the remaining steps
$script:StartTime = Get-Date

# ---------------------------------------------------------------- helpers

Add-Type -TypeDefinition @'
using System;
using System.Collections.Concurrent;
using System.ComponentModel;
using System.IO;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Threading;
using Microsoft.Win32.SafeHandles;

public static class OwcIo
{
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern SafeFileHandle CreateFileW(string name, uint access, uint share, IntPtr sa, uint disposition, uint flags, IntPtr template);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool ReadFile(SafeFileHandle h, IntPtr buf, uint len, out uint read, IntPtr overlapped);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr VirtualAlloc(IntPtr addr, UIntPtr size, uint type, uint protect);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool VirtualFree(IntPtr addr, UIntPtr size, uint type);

    static string Hex(byte[] b) { return BitConverter.ToString(b).Replace("-", ""); }

    // SHA-256 read with FILE_FLAG_NO_BUFFERING, so bytes come from the disk and not from Windows' RAM cache.
    public static string HashUncached(string path)
    {
        const int Chunk = 1024 * 1024;
        using (SafeFileHandle h = CreateFileW(path, 0x80000000, 7, IntPtr.Zero, 3, 0x20000000, IntPtr.Zero))
        {
            if (h.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
            IntPtr buf = VirtualAlloc(IntPtr.Zero, (UIntPtr)(uint)Chunk, 0x3000, 0x04);
            if (buf == IntPtr.Zero) throw new Win32Exception(Marshal.GetLastWin32Error());
            try
            {
                using (SHA256 sha = SHA256.Create())
                {
                    byte[] managed = new byte[Chunk];
                    while (true)
                    {
                        uint n;
                        if (!ReadFile(h, buf, Chunk, out n, IntPtr.Zero))
                        {
                            int err = Marshal.GetLastWin32Error();
                            if (err == 38) break; // ERROR_HANDLE_EOF
                            throw new Win32Exception(err);
                        }
                        if (n == 0) break;
                        Marshal.Copy(buf, managed, 0, (int)n);
                        sha.TransformBlock(managed, 0, (int)n, null, 0);
                        if (n < Chunk) break;
                    }
                    sha.TransformFinalBlock(new byte[0], 0, 0);
                    return Hex(sha.Hash);
                }
            }
            finally { VirtualFree(buf, UIntPtr.Zero, 0x8000); }
        }
    }

    // Writes random data and returns its SHA-256 once FlushFileBuffers has succeeded.
    public static string WriteDurable(string path, int size, int seed)
    {
        byte[] data = new byte[size];
        new Random(seed).NextBytes(data);
        using (FileStream fs = new FileStream(path, FileMode.Create, FileAccess.Write, FileShare.Read, 65536))
        {
            fs.Write(data, 0, data.Length);
            fs.Flush(true);
        }
        using (SHA256 sha = SHA256.Create()) return Hex(sha.ComputeHash(data));
    }
}

// Keeps writing files on a background thread. Only files whose flush succeeded are in Confirmed.
public class OwcWriter
{
    public readonly ConcurrentDictionary<string, string> Confirmed = new ConcurrentDictionary<string, string>();
    public volatile string StopReason;
    volatile bool stop;
    Thread thread;

    public void Start(string[] dirs, int maxFiles)
    {
        thread = new Thread(delegate()
        {
            try
            {
                Random sizes = new Random(4242);
                for (int i = 0; i < maxFiles && !stop; i++)
                {
                    string path = Path.Combine(dirs[i % dirs.Length], "crash-" + i.ToString("D5") + ".bin");
                    string hash = OwcIo.WriteDurable(path, sizes.Next(1, 1024 * 1024), 900000 + i);
                    Confirmed[path] = hash;
                }
                StopReason = stop ? "asked to stop" : "wrote every file";
            }
            catch (Exception e) { StopReason = "I/O error: " + e.Message; }
        });
        thread.IsBackground = true;
        thread.Start();
    }

    public bool Finish(int timeoutMs) { stop = true; return thread.Join(timeoutMs); }
}
'@

function Section([string]$Name) {
    Write-Host ''
    Write-Host ("=== [{0:mm\:ss}] {1}" -f ((Get-Date) - $script:StartTime), $Name)
}

function Assert([bool]$Condition, [string]$Message) {
    if (-not $Condition) { throw "FAILED: $Message" }
    Write-Host "  ok: $Message"
}

# Records a failure but lets the remaining steps run; the test still fails at the end.
function Add-Problem([string]$Message) {
    $script:Problems += $Message
    Write-Host "  PROBLEM: $Message"
}

function Wait-For([string]$What, [int]$TimeoutSec, [scriptblock]$Condition) {
    $deadline = (Get-Date).AddSeconds($TimeoutSec)
    $lastError = ''
    while ($true) {
        try {
            if (& $Condition) { Write-Host "  ok: $What"; return }
            $lastError = ''
        } catch { $lastError = " (last error: $($_.Exception.Message))" }
        if ((Get-Date) -ge $deadline) { throw "FAILED: timed out after $TimeoutSec s waiting until $What$lastError" }
        Start-Sleep -Milliseconds 500
    }
}

function Read-Exact([IO.Stream]$Stream, [int]$Count) {
    $buf = New-Object byte[] $Count
    $done = 0
    while ($done -lt $Count) {
        $n = $Stream.Read($buf, $done, $Count - $done)
        if ($n -le 0) { throw 'the service closed the pipe before replying' }
        $done += $n
    }
    return , $buf
}

# Sends one request over the service's named pipe, exactly as the desktop app does (4-byte length + JSON).
function Invoke-Owc([string]$Json) {
    $pipe = New-Object IO.Pipes.NamedPipeClientStream('.', $PipeName, [IO.Pipes.PipeDirection]::InOut,
        [IO.Pipes.PipeOptions]::None, [Security.Principal.TokenImpersonationLevel]::Impersonation)
    try {
        $pipe.Connect(10000)
        $body = [Text.Encoding]::UTF8.GetBytes($Json)
        $frame = [byte[]]([BitConverter]::GetBytes([uint32]$body.Length) + $body)
        $pipe.Write($frame, 0, $frame.Length)
        $len = [BitConverter]::ToUInt32((Read-Exact $pipe 4), 0)
        $reply = [Text.Encoding]::UTF8.GetString((Read-Exact $pipe $len)) | ConvertFrom-Json
    } finally { $pipe.Dispose() }
    if ($reply -isnot [string] -and $reply.PSObject.Properties['Error']) {
        throw "service error [$($reply.Error.code)]: $($reply.Error.message)"
    }
    return $reply
}

function Get-Telemetry { return (Invoke-Owc '"GetTelemetry"').Telemetry }
function Get-SetupState { return (Invoke-Owc '"GetSetupState"').SetupState }

# Runs the one-shot helper like the desktop app does and returns its report (nothing if it refused).
function Invoke-ElevatedHelper([string]$Json, [int]$ExpectedExit) {
    $nonce = [guid]::NewGuid().ToString('N')
    $quoted = '"' + $Json.Replace('"', '\"') + '"'
    $p = Start-Process -FilePath $Cli -ArgumentList "apply-elevated $nonce $quoted" -PassThru -WindowStyle Hidden
    $null = $p.Handle   # keeps ExitCode readable after exit
    $report = $null
    if ($ExpectedExit -eq 0) {
        $pipe = New-Object IO.Pipes.NamedPipeClientStream('.', "openwincache-apply-$nonce", [IO.Pipes.PipeDirection]::In)
        try {
            $pipe.Connect(10000)
            $len = [BitConverter]::ToUInt32((Read-Exact $pipe 4), 0)
            $report = [Text.Encoding]::UTF8.GetString((Read-Exact $pipe $len)) | ConvertFrom-Json
        } finally { $pipe.Dispose() }
    }
    if (-not $p.WaitForExit(60000)) { throw 'FAILED: the administrator helper did not exit' }
    Assert ($p.ExitCode -eq $ExpectedExit) "the administrator helper exited with code $ExpectedExit (got $($p.ExitCode))"
    return $report
}

function Get-ServicePid {
    return [int](Get-CimInstance Win32_Service -Filter "Name='OpenWinCache'").ProcessId
}

# Runs a program and waits for that process only: the installer leaves the tray running, and
# `Start-Process -Wait` would wait for the tray as well.
function Invoke-Program([string]$Exe, [string]$Arguments, [int]$TimeoutSec) {
    $p = Start-Process -FilePath $Exe -ArgumentList $Arguments -PassThru
    $null = $p.Handle   # keeps ExitCode readable after exit
    if (-not $p.WaitForExit($TimeoutSec * 1000)) {
        throw "FAILED: $(Split-Path -Leaf $Exe) did not finish within $TimeoutSec s"
    }
    return $p.ExitCode
}

function Invoke-Cli {
    & $Cli @args | ForEach-Object { Write-Host "  cli: $_" }
    if ($LASTEXITCODE -ne 0) { throw "FAILED: openwincache-cli $args exited with code $LASTEXITCODE" }
}

function Get-BusType([string]$Letter) {
    return [string](Get-Partition -DriveLetter $Letter | Get-Disk).BusType
}

function Wait-Cached {
    Wait-For 'the service reports the cache is running' 120 {
        $s = Get-SetupState
        if ($s.last_error) { Write-Host "  last_error: $($s.last_error)" }
        $s.running
    }
    foreach ($l in $Letters) {
        Wait-For "${l}: is served by the Microsoft iSCSI initiator" 60 {
            Update-HostStorageCache
            (Get-BusType $l) -eq 'iSCSI' -and (Test-Path "${l}:\data")
        }
    }
    Assert ([bool](Get-Disk -Number $script:DiskNumber).IsOffline) 'the original drive is offline while cached'
}

function Wait-Uncached([string]$When) {
    Wait-For 'the original drive is online' 30 {
        Update-HostStorageCache
        -not (Get-Disk -Number $script:DiskNumber).IsOffline
    }
    foreach ($l in $Letters) {
        $isBack = {
            Update-HostStorageCache
            (Get-BusType $l) -eq 'File Backed Virtual' -and (Test-Path "${l}:\data")
        }
        try { Wait-For "${l}: is back on the original drive" 30 $isBack }
        catch {
            # Record it, give the letter back by hand and go on, so one run checks every step.
            Add-Problem "${l}: did not come back on the original drive $When"
            Show-MountState
            Get-Partition -DiskNumber $script:DiskNumber | Where-Object { $_.Offset -eq $script:Offsets[$l] } |
                Set-Partition -NewDriveLetter $l
            Wait-For "${l}: works after assigning the letter by hand" 30 $isBack
        }
    }
}

function Show-MountState {
    $out = @(Get-Disk | Format-Table Number, FriendlyName, BusType, IsOffline, OperationalStatus -AutoSize | Out-String -Width 200)
    $out += Get-Partition | Format-Table DiskNumber, PartitionNumber, DriveLetter, Offset, Guid, AccessPaths -AutoSize | Out-String -Width 300
    $out += & mountvol.exe
    $out += Get-PnpDevice -Class Volume, DiskDrive -ErrorAction SilentlyContinue |
        Format-Table Status, Present, InstanceId -AutoSize | Out-String -Width 300
    # Shows which partition Windows has each drive letter reserved for.
    $key = Get-Item 'HKLM:\SYSTEM\MountedDevices'
    foreach ($name in $key.GetValueNames()) {
        $out += '{0} = {1}' -f $name, [BitConverter]::ToString($key.GetValue($name))
    }
    ($out -join "`n") -split "`r?`n" | Where-Object { $_.Trim() } | ForEach-Object { Write-Host "    $_" }
}

function New-TestFiles([string]$Prefix, [int]$Count, [int]$Size, [int]$Seed) {
    for ($i = 0; $i -lt $Count; $i++) {
        $path = '{0}:\data\{1}-{2:D3}.bin' -f $Letters[$i % 2], $Prefix, $i
        # Odd sizes, so the last sector of each file is only partly used.
        $script:Files[$path] = [OwcIo]::WriteDurable($path, $Size + $i * 1237, $Seed + $i)
    }
}

function Assert-FilesIntact([string]$When) {
    $bad = @()
    foreach ($path in @($script:Files.Keys)) {
        try {
            if ([OwcIo]::HashUncached($path) -ne $script:Files[$path]) { $bad += "$path (content differs)" }
        } catch { $bad += "$path ($($_.Exception.GetBaseException().Message))" }
    }
    if ($bad.Count -gt 0) {
        throw "FAILED: $($bad.Count) of $($script:Files.Count) files are damaged ${When}: $(($bad | Select-Object -First 10) -join '; ')"
    }
    Write-Host "  ok: all $($script:Files.Count) files are intact $When"
}

function Assert-Chkdsk {
    foreach ($l in $Letters) {
        $out = & chkdsk.exe "${l}:" /F /X
        $code = $LASTEXITCODE
        # 0 = no errors, 2 = only routine cleanup.
        if ($code -ne 0 -and $code -ne 2) {
            $out | ForEach-Object { Write-Host "  chkdsk: $_" }
            throw "FAILED: chkdsk ${l}: exited with code $code"
        }
        Write-Host "  ok: chkdsk found no errors on ${l}:"
    }
}

function Install-App([string]$LogName) {
    $log = Join-Path $WorkDir $LogName
    $code = Invoke-Program $script:Installer "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /MERGETASKS=`"!autostart`" /LOG=`"$log`"" 420
    Assert ($code -eq 0) "the installer succeeded (exit code $code)"
    Wait-For 'the OpenWinCache service is running' 60 { (Get-Service OpenWinCache).Status -eq 'Running' }
}

function Save-Diagnostics {
    $steps = @{
        'disks.txt'     = { Get-Disk | Format-List Number, FriendlyName, BusType, Size, IsOffline, OperationalStatus }
        'volumes.txt'   = { Get-Volume | Format-Table -AutoSize }
        'services.txt'  = { Get-CimInstance Win32_Service -Filter "Name='OpenWinCache' OR Name='MSiSCSI'" | Format-List Name, State, StartMode, PathName, ExitCode }
        'iscsi.txt'     = { Get-IscsiSession | Format-List * }
        'eventlog.txt'  = {
            Get-WinEvent -FilterHashtable @{ LogName = 'System'; StartTime = $script:StartTime; Level = 1, 2, 3 } |
                Sort-Object TimeCreated | Format-List TimeCreated, ProviderName, Id, Message
        }
        'config.json'   = { Get-Content -LiteralPath $ConfigPath }
    }
    foreach ($name in $steps.Keys) {
        try { & $steps[$name] | Out-String -Width 300 | Set-Content -Path (Join-Path $WorkDir $name) -Encoding UTF8 }
        catch { Write-Host "  (no ${name}: $($_.Exception.Message))" }
    }
}

# ---------------------------------------------------------------- test

New-Item -ItemType Directory -Force -Path $WorkDir, $VhdDir | Out-Null
$failed = $false
try {
    Section 'Prepare a 3 TB virtual hard drive'
    $script:Installer = (Get-ChildItem -Path $InstallerDir -Filter 'OpenWinCache-*-x64-Setup.exe' |
        Sort-Object LastWriteTime | Select-Object -Last 1).FullName
    Write-Host "  installer: $script:Installer"
    Get-Volume | Where-Object DriveLetter | ForEach-Object {
        Write-Host ("  {0}: {1:N0} GB free" -f $_.DriveLetter, ($_.SizeRemaining / 1GB))
    }
    foreach ($l in $Letters) {
        if (Get-Volume -DriveLetter $l -ErrorAction SilentlyContinue) { throw "drive letter ${l}: is already in use" }
    }

    # Windows Server keeps new iSCSI disks offline by default. Desktop Windows brings them online.
    Write-Host "  SAN policy was $((Get-StorageSetting).NewDiskPolicy); using OnlineAll as on desktop Windows"
    Set-StorageSetting -NewDiskPolicy OnlineAll

    $dpScript = Join-Path $WorkDir 'create-vhd.txt'
    "create vdisk file=`"$VhdPath`" maximum=$DiskSizeMb type=expandable" | Set-Content -Path $dpScript -Encoding Ascii
    $dpOut = & diskpart.exe /s $dpScript
    if ($LASTEXITCODE -ne 0) { throw "diskpart failed: $($dpOut -join ' ')" }
    # Not -NoDriveLetter: Windows would then give this disk no letters when it comes back online either.
    Mount-DiskImage -ImagePath $VhdPath | Out-Null
    $script:DiskNumber = [int](Get-DiskImage -ImagePath $VhdPath).Number
    $disk = Get-Disk -Number $script:DiskNumber
    # Never format anything except the disk created above.
    Assert ($disk.BusType -eq 'File Backed Virtual' -and $disk.PartitionStyle -eq 'RAW' -and
        -not $disk.IsBoot -and -not $disk.IsSystem -and $disk.Size -eq [uint64]$DiskSizeMb * 1MB) `
        "disk $script:DiskNumber is the empty virtual drive created by this script"

    if ($disk.IsOffline) { Set-Disk -Number $script:DiskNumber -IsOffline $false }
    if ($disk.IsReadOnly) { Set-Disk -Number $script:DiskNumber -IsReadOnly $false }
    Initialize-Disk -Number $script:DiskNumber -PartitionStyle GPT
    New-Partition -DiskNumber $script:DiskNumber -Size 40GB -DriveLetter $NearLetter | Out-Null
    New-Partition -DiskNumber $script:DiskNumber -Offset $FarOffset -Size 40GB -DriveLetter $FarLetter | Out-Null
    foreach ($l in $Letters) {
        Format-Volume -DriveLetter $l -FileSystem NTFS -NewFileSystemLabel "OWC-$l" -Confirm:$false | Out-Null
        New-Item -ItemType Directory -Path "${l}:\data" | Out-Null
        # With a change journal the app can tell whether files changed while the cache was off.
        & fsutil.exe usn createjournal m=33554432 a=4194304 "${l}:" | Out-Null
        Assert ($LASTEXITCODE -eq 0) "${l}: has a change journal"
    }
    foreach ($l in $Letters) { $script:Offsets[$l] = (Get-Partition -DriveLetter $l).Offset }
    Assert ($script:Offsets[$FarLetter] -gt 2TB) "${FarLetter}: is beyond the 2 TB boundary"
    New-TestFiles -Prefix 'seed' -Count 32 -Size 4MB -Seed 1000
    Assert-FilesIntact 'before installing'

    Section 'Install silently'
    Install-App 'setup-install.log'
    $svc = Get-CimInstance Win32_Service -Filter "Name='OpenWinCache'"
    Assert ($svc.StartMode -eq 'Auto') 'the service starts with Windows'
    Assert (-not (Get-SetupState).configured) 'a fresh install waits for setup and touches no disk'
    $loAdapter = Get-NetAdapter -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -eq 'OpenWinCache Loopback' -or $_.InterfaceDescription -like '*OpenWinCache Local Loopback*' }
    Assert ($null -ne $loAdapter -and $loAdapter.Status -eq 'Up') 'the OpenWinCache KM-TEST loopback adapter is installed and Up'
    $loIp = Get-NetIPAddress -InterfaceIndex $loAdapter.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue |
        Where-Object { $_.IPAddress -eq '169.254.254.254' }
    Assert ($null -ne $loIp) 'the OpenWinCache KM-TEST loopback adapter has static IP 169.254.254.254'

    Section 'Set up caching (write-back)'
    $info = @((Invoke-Owc '"ListDisks"').Disks | Where-Object { $_.disk_number -eq $script:DiskNumber })
    Assert ($info.Count -eq 1 -and -not $info[0].is_system_or_boot) 'the app lists the virtual drive as usable'
    $setup = @{ ApplySetup = @{
        cache_backend         = @{ CacheFile = @{ path = $CacheFile } }
        target_hdd_disk       = $script:DiskNumber
        target_hdd_label      = 'CI virtual drive'
        target_hdd_guid       = $info[0].disk_guid
        target_hdd_serial     = $info[0].serial_number
        target_hdd_model      = $info[0].model
        target_hdd_size_bytes = $info[0].size_bytes
        target_drive_letters  = @($Letters | ForEach-Object { "${_}:" })
        cache_size_gb         = $CacheGb
        cache_mode            = 'WriteBack'
        attach_msiscsi        = $true
    } }
    Write-Host "  $((Invoke-Owc ($setup | ConvertTo-Json -Depth 6 -Compress)).Ok)"
    Wait-Cached
    Assert (Test-Path $ConfigPath) 'the setup was saved'

    Section 'Read through the cache'
    # Blocks are copied to the cache in the background, and extra ones are skipped when reads outpace
    # that. The virtual drive is as fast as the SSD, so filling the cache takes several passes.
    $total = ($script:Files.Keys | Get-Item | Measure-Object Length -Sum).Sum
    $pct = 0
    for ($pass = 1; $pass -le 15 -and $pct -lt 90; $pass++) {
        $before = Get-Telemetry
        Assert-FilesIntact "on read $pass"
        $after = Get-Telemetry
        $pct = [int](100 * ($after.bytes_read_from_ssd - $before.bytes_read_from_ssd) / $total)
        Write-Host "  read ${pass}: $pct% from the cache, $($after.promotions) blocks cached so far, $($after.promotions_dropped) skipped"
        Start-Sleep -Milliseconds 500
    }
    Assert ($pct -ge 90) "repeated reads come from the cache ($pct% of the data)"

    Section 'Write-back and flush'
    $before = Get-Telemetry
    New-TestFiles -Prefix 'writeback' -Count 16 -Size 2MB -Seed 2000
    $after = Get-Telemetry
    Assert ($after.dirty_bytes -gt 0) "new writes wait in the SSD journal ($([int]($after.dirty_bytes / 1MB)) MB)"
    Invoke-Cli flush
    $written = (Get-Telemetry).bytes_written_to_hdd - $before.bytes_written_to_hdd
    Assert ($written -ge 16 * 2MB) "flush wrote the data to the hard drive ($([int]($written / 1MB)) MB)"
    Assert-FilesIntact 'after the flush'

    # The UI's shield buttons start this helper through UAC. The runner is already elevated, so the
    # prompt itself is skipped; command line, allowlist, service and result pipe are the real ones.
    Section 'Administrator helper'
    $rules = @((Invoke-Owc '"ListRules"').Rules).Count
    $requests = '[{"SetProfile":"GamingAndApps"},{"AddRule":{"ExcludeExtension":"owc ci"}}]'
    $report = Invoke-ElevatedHelper $requests 0
    Assert (@($report.replies | Where-Object { $_.Ok }).Count -eq 2) 'the helper applied both changes and reported back'
    Assert ((Get-Telemetry).profile -eq 'GamingAndApps') 'the service uses the new profile'
    $added = @((Invoke-Owc '"ListRules"').Rules | Where-Object { $_.kind.ExcludeExtension -eq 'owc ci' })
    Assert ($added.Count -eq 1) 'the service has the new rule'
    $null = Invoke-ElevatedHelper ('[{"RemoveRule":' + $added[0].id + '},{"SetProfile":"Balanced"}]') 0
    Assert (@((Invoke-Owc '"ListRules"').Rules).Count -eq $rules) 'the helper removed the rule again'
    $null = Invoke-ElevatedHelper '["ResetCache","Shutdown"]' 4
    Assert ((Get-Service OpenWinCache).Status -eq 'Running') 'the helper refuses requests it is not meant for'

    Section 'Stop and start normally'
    Invoke-Cli service stop
    Wait-Uncached 'after a normal stop'
    Assert-FilesIntact 'on the original drive after a normal stop'
    Invoke-Cli service start
    Wait-Cached
    Assert-FilesIntact 'after a normal restart'
    # Starting with an empty cache is expected here: Windows mounted the original drive in between, and
    # NTFS then writes metadata of its own.
    Get-Content (Join-Path $env:ProgramData 'OpenWinCache\logs\openwincache-svc.log') |
        Where-Object { $_ -match 'reload_reason=' } | Select-Object -Last 1 | ForEach-Object { Write-Host "  log: $_" }

    Section 'Kill the service while files are being written'
    foreach ($l in $Letters) { New-Item -ItemType Directory -Path "${l}:\crash" | Out-Null }
    $oldPid = Get-ServicePid
    $writer = New-Object OwcWriter
    $writer.Start([string[]]($Letters | ForEach-Object { "${_}:\crash" }), 20000)
    Wait-For 'at least 40 files are safely written' 90 {
        if ($writer.StopReason) { throw "the writer stopped early: $($writer.StopReason)" }
        $writer.Confirmed.Count -ge 40
    }
    $dirty = (Get-Telemetry).dirty_bytes
    Assert ($dirty -gt 0) "unflushed data is in the journal at the moment of the crash ($([int]($dirty / 1MB)) MB)"
    & taskkill.exe /F /PID $oldPid | Out-Null
    Assert ($LASTEXITCODE -eq 0) 'the service process was killed'
    $killed = Get-Date
    Wait-For 'Windows restarted the service' 90 { $p = Get-ServicePid; $p -ne 0 -and $p -ne $oldPid }
    # Windows must reconnect to the disk it still has mounted, so running programs only see a pause. One
    # file may have been confirmed just before the kill but counted after it.
    $before = $writer.Confirmed.Count + 1
    $deadline = $killed.AddSeconds(120)
    while (-not $writer.StopReason -and $writer.Confirmed.Count -le $before -and (Get-Date) -lt $deadline) {
        Start-Sleep -Milliseconds 100
    }
    $pause = [int]((Get-Date) - $killed).TotalSeconds
    if ($writer.StopReason) { Add-Problem "a program writing files got an error $pause s after the crash ($($writer.StopReason))" }
    elseif ($writer.Confirmed.Count -le $before) { Add-Problem "a program writing files was still blocked $pause s after the crash" }
    elseif ($pause -gt 30) { Add-Problem "the drive took $pause s to come back after the crash" }
    else { Write-Host "  ok: a program writing files continued without an error $pause s after the crash" }
    Wait-Cached
    if (-not $writer.Finish(90000)) { Write-Host '  note: the writer is still blocked in Windows I/O' }
    Write-Host "  writer: $($writer.Confirmed.Count) files confirmed, $($writer.StopReason)"
    Get-Content (Join-Path $env:ProgramData 'OpenWinCache\logs\openwincache-svc.log') |
        Where-Object { $_ -match 'waited for Windows to reconnect|logging out existing' } | ForEach-Object { Write-Host "  log: $_" }
    foreach ($e in $writer.Confirmed.GetEnumerator()) { $script:Files[$e.Key] = $e.Value }
    Assert-FilesIntact 'after the crash'

    Section 'Stop the service and use the drive without the cache'
    Invoke-Cli service stop
    Wait-Uncached 'after a crash and a normal stop'
    Assert-FilesIntact 'on the original drive'
    Assert-Chkdsk
    # Change files the cache has copies of, to prove it never serves the old content.
    foreach ($i in 0, 1) {
        $path = '{0}:\data\seed-{1:D3}.bin' -f $Letters[$i], $i
        $script:Files[$path] = [OwcIo]::WriteDurable($path, 4MB, 5000 + $i)
    }

    Section 'Start the service again'
    Invoke-Cli service start
    Wait-Cached
    Assert-FilesIntact 'after files changed while the cache was off'

    Section 'Install again over the running version (upgrade)'
    $usedBefore = (Get-Telemetry).cache_used_bytes
    Install-App 'setup-upgrade.log'
    Wait-Cached
    $loAfterUpgrade = @(Get-NetAdapter -IncludeHidden -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -eq 'OpenWinCache Loopback' -or $_.InterfaceDescription -like '*OpenWinCache Local Loopback*' })
    Assert ($loAfterUpgrade.Count -eq 1 -and $loAfterUpgrade[0].Status -eq 'Up') 'the upgrade reused the existing KM-TEST loopback adapter without duplicating it'
    $usedAfter = (Get-Telemetry).cache_used_bytes
    Assert ($usedAfter -ge $usedBefore / 2) "the upgrade kept the cache ($([int]($usedBefore / 1MB)) MB before, $([int]($usedAfter / 1MB)) MB after)"
    Assert-FilesIntact 'after the upgrade'

    Section 'Uninstall'
    New-TestFiles -Prefix 'last' -Count 8 -Size 2MB -Seed 3000   # still in the journal when uninstall starts
    $uninstaller = Join-Path $AppDir 'unins000.exe'
    $code = Invoke-Program $uninstaller "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /LOG=`"$(Join-Path $WorkDir 'uninstall.log')`"" 420
    Assert ($code -eq 0) "the uninstaller succeeded (exit code $code)"
    Wait-For 'the service and program files are gone' 120 {
        -not (Get-Service OpenWinCache -ErrorAction SilentlyContinue) -and -not (Test-Path $uninstaller) -and -not (Test-Path $Cli)
    }
    Wait-Uncached 'after uninstalling'
    Assert (@(Get-IscsiSession -ErrorAction SilentlyContinue).Count -eq 0) 'no iSCSI connection is left behind'
    $loLeft = @(Get-NetAdapter -IncludeHidden -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -eq 'OpenWinCache Loopback' -or $_.InterfaceDescription -like '*OpenWinCache Local Loopback*' })
    Assert ($loLeft.Count -eq 0) 'the OpenWinCache KM-TEST loopback adapter was cleanly removed on uninstall'
    Assert-FilesIntact 'after uninstalling'
    Assert-Chkdsk
    $corrupt = @(Get-WinEvent -FilterHashtable @{ LogName = 'System'; Id = 55; StartTime = $script:StartTime } -ErrorAction SilentlyContinue |
        Where-Object { $_.ProviderName -match 'Ntfs' })
    Assert ($corrupt.Count -eq 0) 'Windows logged no NTFS corruption'

    if ($script:Problems.Count -gt 0) { throw "FAILED: $($script:Problems -join '; ')" }
    Section 'PASSED'
} catch {
    $failed = $true
    $msg = $_.Exception.Message -replace '%', '%25' -replace "`r", '%0D' -replace "`n", '%0A'
    Write-Host "::error title=Live Windows test::$msg"
    Write-Host $_.ScriptStackTrace
} finally {
    if ($failed) {
        Section 'Collect diagnostics'
        Save-Diagnostics
        $svcLog = Join-Path $env:ProgramData 'OpenWinCache\logs\openwincache-svc.log'
        if (Test-Path $svcLog) {
            Write-Host '--- last lines of the service log'
            Get-Content $svcLog -Tail 60 | ForEach-Object { Write-Host $_ }
        }
    }
    try { Dismount-DiskImage -ImagePath $VhdPath | Out-Null } catch { Write-Host "  (virtual drive not detached: $($_.Exception.Message))" }
}
if ($failed) { exit 1 }
exit 0
