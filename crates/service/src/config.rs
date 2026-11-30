//! Persistent configuration loader/saver for `openwincache-svc` production mode.

use anyhow::{Context, Result};
use openwincache_protocol::{EnginePolicy, SetupConfig, WorkloadProfile};
use std::path::{Path, PathBuf};

/// Default persistent config location (`%ProgramData%\OpenWinCache\config.json`).
pub fn default_config_path() -> PathBuf {
    let base = std::env::var_os("ProgramData")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    base.join("OpenWinCache").join("config.json")
}

/// Loads `SetupConfig` from `path`, returning `Ok(None)` if it does not exist yet.
pub fn load_config(path: &Path) -> Result<Option<SetupConfig>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let val: serde_json::Value = serde_json::from_str(&raw)
                .with_context(|| format!("failed to parse config {}", path.display()))?;
            let has_defer_field = val
                .get("policy")
                .and_then(|p| p.get("defer_write_secs"))
                .is_some();
            let mut cfg: SetupConfig = serde_json::from_value(val)
                .with_context(|| format!("failed to parse config {}", path.display()))?;
            // Preserve non-Custom profile identity when upgrading a pre-defer-write config.json.
            if !has_defer_field && cfg.profile != WorkloadProfile::Custom {
                cfg.policy.defer_write_secs =
                    EnginePolicy::for_profile(cfg.profile).defer_write_secs;
            }
            Ok(Some(cfg))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("failed to read config {}", path.display())),
    }
}

/// Atomically writes `SetupConfig` to `path` via a sibling temp file + rename.
/// Skips disk I/O if the existing file already matches the serialized config byte-for-byte.
pub fn save_config(path: &Path, cfg: &SetupConfig) -> Result<()> {
    let json = serde_json::to_string_pretty(cfg)?;
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == json {
            return Ok(());
        }
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config dir {}", parent.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)
        .with_context(|| format!("failed to write temp config {}", tmp.display()))?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path)
        .with_context(|| format!("failed to commit config {}", path.display()))?;
    Ok(())
}

/// Deletes the persistent config file if it exists.
pub fn delete_config(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("failed to delete config {}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openwincache_protocol::{CacheBackendKind, CacheMode, WorkloadProfile};

    #[test]
    fn config_save_load_delete_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sub").join("config.json");
        assert!(load_config(&path).unwrap().is_none());

        let cfg = SetupConfig {
            cache_backend: CacheBackendKind::CacheFile { path: r"E:\OpenWinCache\cache.owc".into() },
            target_hdd_disk: 2,
            target_hdd_label: "D: Games".into(),
            cache_size_gb: 32,
            cache_mode: CacheMode::WriteBack,
            profile: WorkloadProfile::GamingAndApps,
            ..Default::default()
        };
        save_config(&path, &cfg).unwrap();
        let loaded = load_config(&path).unwrap().expect("config should exist");
        assert_eq!(loaded, cfg);

        delete_config(&path).unwrap();
        assert!(load_config(&path).unwrap().is_none());
        // Deleting a second time is a no-op
        delete_config(&path).unwrap();
    }

    #[test]
    fn legacy_config_without_defer_write_inherits_profile_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");

        for (profile, expected_defer) in [
            (WorkloadProfile::Balanced, 10),
            (WorkloadProfile::GamingAndApps, 30),
            (WorkloadProfile::MediaAndVideo, 0),
        ] {
            let cfg = SetupConfig {
                profile,
                policy: EnginePolicy::for_profile(profile),
                ..Default::default()
            };
            let mut val = serde_json::to_value(&cfg).unwrap();
            val.get_mut("policy")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove("defer_write_secs");
            std::fs::write(&path, serde_json::to_string_pretty(&val).unwrap()).unwrap();

            let loaded = load_config(&path).unwrap().unwrap();
            assert_eq!(loaded.policy.defer_write_secs, expected_defer);
            assert_eq!(loaded.policy.detect_profile(), profile);
        }

        // Explicit defer_write_secs is always preserved verbatim.
        let mut custom = SetupConfig {
            profile: WorkloadProfile::Custom,
            policy: EnginePolicy { defer_write_secs: 45, ..EnginePolicy::default() },
            ..Default::default()
        };
        save_config(&path, &custom).unwrap();
        let loaded = load_config(&path).unwrap().unwrap();
        assert_eq!(loaded.policy.defer_write_secs, 45);
        assert_eq!(loaded.policy.detect_profile(), WorkloadProfile::Custom);
        custom.policy.defer_write_secs = 0;
        save_config(&path, &custom).unwrap();
        let loaded_zero = load_config(&path).unwrap().unwrap();
        assert_eq!(loaded_zero.policy.defer_write_secs, 0);
    }
}
