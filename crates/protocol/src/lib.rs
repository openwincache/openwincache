//! Shared IPC schema for OpenWinCache (telemetry, config, control).

use serde::{Deserialize, Serialize};

pub mod elevated;
pub mod instance;
pub mod loopback;
pub mod pipe;
pub mod svcctl;

pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\openwincache";
pub const SANDBOX_PIPE_NAME: &str = r"\\.\pipe\openwincache-sandbox";
pub const DEFAULT_ISCSI_PORT: u16 = 3260;
/// Custom GPT partition type GUID used to stamp OpenWinCache dedicated cache partitions.
pub const OPENCACHE_GPT_TYPE_GUID: &str = "6f8c1b2e-4d3a-4c55-9a7e-0c4f0e5a1b77";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServiceMode {
    Production,
    Sandbox,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheMode {
    WriteThrough,
    WriteBack,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkloadProfile {
    Balanced,
    GamingAndApps,
    MediaAndVideo,
    Custom,
}

/// Maximum configurable write-back defer-write delay (5 minutes).
pub const MAX_DEFER_WRITE_SECS: u32 = 300;
/// Maximum configurable drain-time limit for dirty write-back data (1 hour). Larger values are
/// clamped; `0` still means "off".
pub const MAX_DIRTY_DRAIN_SECS: u32 = 3600;
/// Default defer-write delay for the `Balanced` profile (and legacy configs missing the field).
pub const DEFAULT_DEFER_WRITE_SECS: u32 = 10;

fn default_defer_write_secs() -> u32 {
    DEFAULT_DEFER_WRITE_SECS
}

/// Default upper bound for the estimated time to drain all dirty write-back data to the HDD.
/// Half of the ~180 s Windows service stop budget, so a clean stop always finishes in time.
pub const DEFAULT_MAX_DIRTY_DRAIN_SECS: u32 = 90;

fn default_max_dirty_drain_secs() -> u32 {
    DEFAULT_MAX_DIRTY_DRAIN_SECS
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct EnginePolicy {
    pub block_size_kb: u32,
    pub sequential_bypass: bool,
    pub sequential_threshold_kb: u32,
    pub sequential_promotion_hits: u8,
    pub decay_interval_gb: u64,
    pub readahead_blocks: u32,
    pub probation_ratio_pct: u8,
    pub write_to_read_promotion: bool,
    pub max_dirty_bytes: u64,
    pub flusher_min_bw_pct: u8,
    pub flusher_max_bw_pct: u8,
    pub smr_latency_threshold_us: u64,
    /// Seconds to hold dirty writes in the SSD write-back journal before background flushing to
    /// the HDD (`0` = flush immediately; clamped to `MAX_DEFER_WRITE_SECS`). High-water journal
    /// fill, explicit flushes, mode switches, sleep, and clean shutdown always flush immediately.
    #[serde(default = "default_defer_write_secs")]
    pub defer_write_secs: u32,
    /// Writer backpressure limit on the *estimated drain time* of the dirty set (seeks x seek
    /// time + bytes / sequential bandwidth, self-calibrated from real flushes). Bounds scattered
    /// small writes that a byte limit alone lets grow into minutes of HDD seeking. `0` = off,
    /// clamped to `MAX_DIRTY_DRAIN_SECS`. Note: legacy configs without the field get the 90 s
    /// default on upgrade, i.e. drain-time backpressure is on by default.
    #[serde(default = "default_max_dirty_drain_secs")]
    pub max_dirty_drain_secs: u32,
}

impl EnginePolicy {
    pub fn for_profile(p: WorkloadProfile) -> Self {
        let base = EnginePolicy {
            block_size_kb: 64,
            sequential_bypass: false,
            sequential_threshold_kb: 512,
            sequential_promotion_hits: 2,
            decay_interval_gb: 64,
            readahead_blocks: 0,
            probation_ratio_pct: 10,
            write_to_read_promotion: true,
            max_dirty_bytes: 4 * 1024 * 1024 * 1024,
            flusher_min_bw_pct: 40,
            flusher_max_bw_pct: 80,
            smr_latency_threshold_us: 200_000,
            defer_write_secs: DEFAULT_DEFER_WRITE_SECS,
            max_dirty_drain_secs: DEFAULT_MAX_DIRTY_DRAIN_SECS,
        };
        match p {
            WorkloadProfile::Balanced | WorkloadProfile::Custom => base,
            WorkloadProfile::GamingAndApps => EnginePolicy {
                sequential_bypass: true,
                sequential_threshold_kb: 256,
                sequential_promotion_hits: 1,
                readahead_blocks: 0,
                defer_write_secs: 30,
                ..base
            },
            WorkloadProfile::MediaAndVideo => EnginePolicy {
                sequential_bypass: false,
                sequential_promotion_hits: 1,
                readahead_blocks: 4,
                decay_interval_gb: 256,
                defer_write_secs: 0,
                ..base
            },
        }
    }

    /// Returns the preset this policy exactly matches, or `Custom`.
    pub fn detect_profile(&self) -> WorkloadProfile {
        for p in [
            WorkloadProfile::Balanced,
            WorkloadProfile::GamingAndApps,
            WorkloadProfile::MediaAndVideo,
        ] {
            if *self == EnginePolicy::for_profile(p) {
                return p;
            }
        }
        WorkloadProfile::Custom
    }
}

impl Default for EnginePolicy {
    fn default() -> Self {
        Self::for_profile(WorkloadProfile::Balanced)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum CacheRuleKind {
    ExcludeExtension(String),
    ExcludeFolder(String),
    PinFolder(String),
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CacheRule {
    pub id: u64,
    pub kind: CacheRuleKind,
    pub enabled: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum CacheBackendKind {
    CacheFile { path: String },
    DedicatedPartition { disk_number: u32, partition_number: u32 },
    VirtualMemory,
    VirtualTempFile,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DiskInfo {
    pub disk_number: u32,
    pub model: String,
    pub size_bytes: u64,
    pub is_system_or_boot: bool,
    pub is_offline: bool,
    pub is_virtual: bool,
    pub drive_letters: Vec<String>,
    #[serde(default)]
    pub is_ssd: bool,
    #[serde(default)]
    pub bus_type: String,
    /// Hardware serial number from storage inquiry (may be empty on some USB/RAID bridges).
    #[serde(default)]
    pub serial_number: String,
    /// Stable partition table disk identity (`"gpt:<uuid>"` or `"mbr:<hex>"`, empty if uninitialized).
    #[serde(default)]
    pub disk_guid: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct VolumeInfo {
    pub drive_letter: String,
    pub label: String,
    pub filesystem: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub disk_number: Option<u32>,
    pub disk_model: String,
    pub is_ssd: bool,
    pub is_system: bool,
    pub is_virtual: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PartitionInfo {
    pub disk_number: u32,
    pub disk_model: String,
    pub partition_number: u32,
    pub offset_bytes: u64,
    pub size_bytes: u64,
    pub is_opencache_gpt: bool,
    pub is_system_disk: bool,
    pub is_ssd: bool,
    pub is_virtual: bool,
    pub label: String,
}

fn default_cache_size_gb() -> u32 {
    64
}
fn default_cache_mode() -> CacheMode {
    CacheMode::WriteThrough
}
fn default_profile() -> WorkloadProfile {
    WorkloadProfile::Balanced
}
fn default_iscsi_port() -> u16 {
    DEFAULT_ISCSI_PORT
}
fn default_attach_msiscsi() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SetupConfig {
    pub cache_backend: CacheBackendKind,
    pub target_hdd_disk: u32,
    #[serde(default)]
    pub target_hdd_label: String,
    #[serde(default)]
    pub target_hdd_guid: String,
    #[serde(default)]
    pub target_hdd_serial: String,
    #[serde(default)]
    pub target_hdd_model: String,
    #[serde(default)]
    pub target_hdd_size_bytes: u64,
    #[serde(default)]
    pub target_drive_letters: Vec<String>,
    #[serde(default = "default_cache_size_gb")]
    pub cache_size_gb: u32,
    #[serde(default = "default_cache_mode")]
    pub cache_mode: CacheMode,
    #[serde(default = "default_profile")]
    pub profile: WorkloadProfile,
    #[serde(default)]
    pub policy: EnginePolicy,
    #[serde(default)]
    pub rules: Vec<CacheRuleKind>,
    #[serde(default = "default_attach_msiscsi")]
    pub attach_msiscsi: bool,
    #[serde(default = "default_iscsi_port")]
    pub iscsi_port: u16,
}

impl Default for SetupConfig {
    fn default() -> Self {
        SetupConfig {
            cache_backend: CacheBackendKind::CacheFile { path: r"C:\OpenWinCache\cache.owc".into() },
            target_hdd_disk: 1,
            target_hdd_label: String::new(),
            target_hdd_guid: String::new(),
            target_hdd_serial: String::new(),
            target_hdd_model: String::new(),
            target_hdd_size_bytes: 0,
            target_drive_letters: Vec::new(),
            cache_size_gb: default_cache_size_gb(),
            cache_mode: default_cache_mode(),
            profile: default_profile(),
            policy: EnginePolicy::default(),
            rules: Vec::new(),
            attach_msiscsi: default_attach_msiscsi(),
            iscsi_port: default_iscsi_port(),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SetupState {
    /// A saved configuration exists (it may not be running yet, see `running` / `starting`).
    pub configured: bool,
    pub running: bool,
    pub service_mode: ServiceMode,
    pub config: Option<SetupConfig>,
    pub last_error: Option<String>,
    /// The saved configuration failed to start at boot and the service is still retrying it
    /// (e.g. drives not ready yet). The UI should wait rather than show the setup wizard.
    #[serde(default)]
    pub starting: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PrewarmPhase {
    #[default]
    Idle,
    Scanning,
    Warming,
    Completed,
    Cancelled,
    CacheFull,
    Failed,
}

impl PrewarmPhase {
    pub fn is_active(self) -> bool {
        matches!(self, PrewarmPhase::Scanning | PrewarmPhase::Warming)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
pub struct PrewarmStatus {
    /// Monotonically increasing job identifier (0 when no pre-warm has run).
    pub job_id: u64,
    pub phase: PrewarmPhase,
    pub folder: String,
    /// Number of files inspected during the folder scan.
    pub files_scanned: u64,
    /// Number of files selected to pre-warm.
    pub files_selected: u64,
    /// Number of files skipped (excluded or omitted to avoid evicting cached data).
    pub files_skipped: u64,
    /// Planned bytes to read and warm (capped to available free cache capacity).
    pub total_bytes: u64,
    /// Bytes actually promoted into the SSD cache so far.
    pub warmed_bytes: u64,
    /// Bytes of lower-priority/cold cached data replaced to make room for this pre-warm.
    #[serde(default)]
    pub replaced_bytes: u64,
    /// Bytes from selected files that were already resident in the cache.
    pub already_cached_bytes: u64,
    /// Total candidate file bytes found in the folder (before capping to free space).
    pub folder_candidate_bytes: u64,
    /// True if pre-warming was capped to available free cache space without evicting existing data.
    pub capped_by_capacity: bool,
    /// Optional error detail when `phase == PrewarmPhase::Failed`.
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct TelemetrySnapshot {
    pub service_mode: ServiceMode,
    pub cache_mode: CacheMode,
    pub profile: WorkloadProfile,
    pub iscsi_endpoint: String,
    pub iscsi_connected_sessions: u32,
    pub cache_capacity_bytes: u64,
    pub cache_used_bytes: u64,
    pub hdd_capacity_bytes: u64,
    pub read_hits: u64,
    pub read_misses: u64,
    pub write_hits: u64,
    pub write_misses: u64,
    pub dirty_hits: u64,
    pub sequential_bypasses: u64,
    pub promotions: u64,
    pub promotions_dropped: u64,
    pub evictions: u64,
    pub bytes_read_from_ssd: u64,
    pub bytes_read_from_hdd: u64,
    pub bytes_written_to_ssd: u64,
    pub bytes_written_to_hdd: u64,
    pub dirty_bytes: u64,
    pub journal_capacity_bytes: u64,
    pub journal_fill_pct: f64,
    pub flusher_paused_for_fg: bool,
    pub flusher_rate_mb_s: f64,
    pub hdd_latency_ewma_us: u64,
    pub ssd_latency_ewma_us: u64,
    pub hit_rate_pct: f64,
    pub uptime_secs: u64,
    pub clean_shutdown_state: bool,
    #[serde(default)]
    pub prewarm: PrewarmStatus,
    /// Estimated seconds to drain all dirty write-back data to the HDD right now.
    #[serde(default)]
    pub est_drain_secs: f64,
    /// Separate runs of dirty blocks (each costs about one HDD seek on drain).
    #[serde(default)]
    pub dirty_runs: u64,
    /// Calibrated per-run HDD positioning cost used by the drain estimate.
    #[serde(default)]
    pub drain_seek_us: u64,
    /// Calibrated sequential HDD write bandwidth used by the drain estimate.
    #[serde(default)]
    pub drain_seq_mb_s: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum IpcRequest {
    // read-only
    Ping,
    GetTelemetry,
    GetPolicy,
    ListRules,
    ListDisks,
    ListVolumes,
    ListPartitions,
    GetSetupState,
    GetStatus,
    // mutating (admin in production, except FlushDirty and CancelPrewarm)
    ApplySetup(SetupConfig),
    DeactivateSetup,
    DeactivateWithCleanup { delete_cache_file: bool },
    SetProfile(WorkloadProfile),
    SetPolicy(EnginePolicy),
    SetCacheMode(CacheMode),
    AddRule(CacheRuleKind),
    RemoveRule(u64),
    TriggerPrewarm { folder: String },
    CancelPrewarm,
    FlushDirty,
    ResetCache,
    ResizeCache { new_size_bytes: u64 },
    /// Tells the service that an in-place upgrade is about to stop and immediately restart it,
    /// so the physical HDD should remain offline across the brief stop (preserving the warm cache
    /// without bouncing the drive Online/Offline). Auto-expires if no stop follows.
    PrepareForUpgrade,
    Shutdown,
}

impl IpcRequest {
    /// Everything that changes settings, data placement or the service itself needs an elevated
    /// client. `FlushDirty` and `CancelPrewarm` do not: they change no setting, lose no data, and
    /// do less than stopping the service, which its DACL already allows interactive users.
    pub fn requires_admin(&self) -> bool {
        !matches!(
            self,
            IpcRequest::Ping
                | IpcRequest::GetTelemetry
                | IpcRequest::GetPolicy
                | IpcRequest::ListRules
                | IpcRequest::ListDisks
                | IpcRequest::ListVolumes
                | IpcRequest::ListPartitions
                | IpcRequest::GetSetupState
                | IpcRequest::GetStatus
                | IpcRequest::FlushDirty
                | IpcRequest::CancelPrewarm
        )
    }

    /// How long a client waits for the reply. Requests that write pending data to the hard drive
    /// (leaving write-back mode included) or start/stop the cache legitimately take minutes;
    /// giving up early would report a failure while the service is still working on it.
    pub fn reply_timeout(&self) -> std::time::Duration {
        let secs = match self {
            IpcRequest::ApplySetup(_)
            | IpcRequest::DeactivateSetup
            | IpcRequest::DeactivateWithCleanup { .. }
            | IpcRequest::SetCacheMode(_)
            | IpcRequest::FlushDirty
            | IpcRequest::ResetCache
            | IpcRequest::ResizeCache { .. } => 1800,
            // Walks the folder, or every file of the drive for an extension rule.
            IpcRequest::AddRule(_) => 1800,
            // May have to wait for a sleeping drive to spin up.
            IpcRequest::ListDisks | IpcRequest::ListVolumes | IpcRequest::ListPartitions => 30,
            _ => 10,
        };
        std::time::Duration::from_secs(secs)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub enum IpcResponse {
    Pong,
    Ok(String),
    Telemetry(TelemetrySnapshot),
    Policy { profile: WorkloadProfile, policy: EnginePolicy },
    Rules(Vec<CacheRule>),
    Disks(Vec<DiskInfo>),
    Volumes(Vec<VolumeInfo>),
    Partitions(Vec<PartitionInfo>),
    SetupState(SetupState),
    Status { running: bool, mode: ServiceMode, iscsi_addr: String, pipe_name: String },
    Error { code: String, message: String },
}

/// Normalizes a drive specifier such as `"d"`, `"d:"`, `"D:\\"`, or `"D:/"` into `"D:"`.
pub fn normalize_drive_letter(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches(['\\', '/']);
    let bytes = trimmed.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphabetic() {
        return Some(format!("{}:", (bytes[0] as char).to_ascii_uppercase()));
    }
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Some(format!("{}:", (bytes[0] as char).to_ascii_uppercase()));
    }
    None
}

/// Extracts the normalized uppercase drive letter (e.g. `"D:"`) from an absolute Windows path.
///
/// Supports standard paths (`D:\Games`, `d:/Games`, `D:`) and Win32 extended-length paths
/// (`\\?\D:\Games`). Rejects relative paths, drive-relative paths (`D:Games`), and UNC paths.
pub fn extract_drive_letter(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rest = if let Some(stripped) = trimmed.strip_prefix(r"\\?\") {
        // Byte-slice via get() so a multi-byte character at the start cannot panic on a
        // non-char-boundary index.
        if stripped
            .as_bytes()
            .get(..4)
            .map_or(false, |b| b.eq_ignore_ascii_case(r"UNC\".as_bytes()))
        {
            return None;
        }
        stripped
    } else {
        trimmed
    };
    let bytes = rest.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if bytes.len() == 2 || bytes[2] == b'\\' || bytes[2] == b'/' {
            return Some(format!("{}:", (bytes[0] as char).to_ascii_uppercase()));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_roundtrip_detect() {
        for p in [WorkloadProfile::Balanced, WorkloadProfile::GamingAndApps, WorkloadProfile::MediaAndVideo] {
            assert_eq!(EnginePolicy::for_profile(p).detect_profile(), p);
        }
        assert_eq!(EnginePolicy::for_profile(WorkloadProfile::Balanced).defer_write_secs, 10);
        assert_eq!(EnginePolicy::for_profile(WorkloadProfile::GamingAndApps).defer_write_secs, 30);
        assert_eq!(EnginePolicy::for_profile(WorkloadProfile::MediaAndVideo).defer_write_secs, 0);

        let mut c = EnginePolicy::for_profile(WorkloadProfile::Balanced);
        c.readahead_blocks = 9;
        assert_eq!(c.detect_profile(), WorkloadProfile::Custom);

        let mut d = EnginePolicy::for_profile(WorkloadProfile::Balanced);
        d.defer_write_secs = 60;
        assert_eq!(d.detect_profile(), WorkloadProfile::Custom);
    }

    #[test]
    fn legacy_engine_policy_json_defaults_defer_write_secs() {
        let legacy = r#"{
            "block_size_kb": 64,
            "sequential_bypass": false,
            "sequential_threshold_kb": 512,
            "sequential_promotion_hits": 2,
            "decay_interval_gb": 64,
            "readahead_blocks": 0,
            "probation_ratio_pct": 10,
            "write_to_read_promotion": true,
            "max_dirty_bytes": 4294967296,
            "flusher_min_bw_pct": 40,
            "flusher_max_bw_pct": 80,
            "smr_latency_threshold_us": 200000
        }"#;
        let pol: EnginePolicy = serde_json::from_str(legacy).unwrap();
        assert_eq!(pol.defer_write_secs, DEFAULT_DEFER_WRITE_SECS);
        assert_eq!(pol.max_dirty_drain_secs, DEFAULT_MAX_DIRTY_DRAIN_SECS);
        assert_eq!(pol.detect_profile(), WorkloadProfile::Balanced);
    }

    #[test]
    fn admin_split() {
        assert!(!IpcRequest::GetTelemetry.requires_admin());
        assert!(!IpcRequest::GetSetupState.requires_admin());
        assert!(!IpcRequest::ListVolumes.requires_admin());
        assert!(!IpcRequest::ListPartitions.requires_admin());
        assert!(!IpcRequest::FlushDirty.requires_admin());
        assert!(!IpcRequest::CancelPrewarm.requires_admin());
        assert!(IpcRequest::ResetCache.requires_admin());
        assert!(IpcRequest::SetCacheMode(CacheMode::WriteBack).requires_admin());
        assert!(IpcRequest::AddRule(CacheRuleKind::ExcludeExtension("x".into())).requires_admin());
        assert!(IpcRequest::TriggerPrewarm { folder: "D:\\x".into() }.requires_admin());
        assert!(IpcRequest::ResizeCache { new_size_bytes: 1 }.requires_admin());
        assert!(IpcRequest::DeactivateWithCleanup { delete_cache_file: true }.requires_admin());
        assert!(IpcRequest::Shutdown.requires_admin());
        assert!(IpcRequest::PrepareForUpgrade.requires_admin());
        assert!(IpcRequest::SetProfile(WorkloadProfile::Balanced).requires_admin());
        assert!(IpcRequest::ApplySetup(SetupConfig::default()).requires_admin());
        assert!(IpcRequest::DeactivateSetup.requires_admin());
    }

    #[test]
    fn setup_config_serde_roundtrip() {
        let cfg = SetupConfig {
            cache_backend: CacheBackendKind::CacheFile { path: r"E:\OpenWinCache\cache.owc".into() },
            target_hdd_disk: 2,
            target_hdd_label: "D: Games".into(),
            target_hdd_guid: "gpt:12345678-1234-1234-1234-123456789abc".into(),
            target_hdd_serial: "WD-WCC123456".into(),
            target_hdd_model: "WDC WD20EZBX".into(),
            target_hdd_size_bytes: 2_000_398_934_016,
            target_drive_letters: vec!["D:".into()],
            cache_size_gb: 64,
            cache_mode: CacheMode::WriteBack,
            profile: WorkloadProfile::GamingAndApps,
            policy: EnginePolicy::for_profile(WorkloadProfile::GamingAndApps),
            rules: vec![CacheRuleKind::ExcludeExtension("mkv".into())],
            attach_msiscsi: true,
            iscsi_port: 3260,
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: SetupConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(cfg, back);
    }

    #[test]
    fn drive_letter_parsing_handles_valid_and_invalid_paths() {
        assert_eq!(normalize_drive_letter("d"), Some("D:".into()));
        assert_eq!(normalize_drive_letter("d:"), Some("D:".into()));
        assert_eq!(normalize_drive_letter(r" d:\ "), Some("D:".into()));
        assert_eq!(normalize_drive_letter(""), None);
        assert_eq!(normalize_drive_letter("1:"), None);

        assert_eq!(extract_drive_letter(r"d:\Games\MyGame"), Some("D:".into()));
        assert_eq!(extract_drive_letter("e:/Media/Clips"), Some("E:".into()));
        assert_eq!(extract_drive_letter("F:"), Some("F:".into()));
        assert_eq!(extract_drive_letter(r"\\?\g:\Archive"), Some("G:".into()));
        assert_eq!(extract_drive_letter(r"D:relative"), None);
        assert_eq!(extract_drive_letter(r"\\server\share\dir"), None);
        assert_eq!(extract_drive_letter(r"\\?\UNC\server\share"), None);
        assert_eq!(extract_drive_letter("relative/path"), None);
        assert_eq!(extract_drive_letter("   "), None);
    }
}
