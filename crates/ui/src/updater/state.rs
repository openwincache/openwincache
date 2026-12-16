//! Per-user persistent state for the updater and "What's new" release notes popup.
//!
//! Stored in `%LOCALAPPDATA%\OpenWinCache\ui-state.json` (never touches the elevated service's
//! `%ProgramData%\OpenWinCache\config.json` and never writes to the Windows registry).

use crate::updater::version::{AppVersion, GitHubRelease, ReleaseChannel};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseNotesData {
    pub version: String,
    pub title: String,
    #[serde(default)]
    pub published_at: String,
    pub body: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub is_prerelease: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiUpdateState {
    /// Explicit channel choice (`None` = auto-follow the installed build's stable/prerelease type).
    #[serde(default)]
    pub channel: Option<ReleaseChannel>,
    /// Whether background update checks run automatically on app open and once a day.
    #[serde(default = "default_true")]
    pub auto_check: bool,
    /// Last installed app version that the user has seen (used to detect an upgrade on launch).
    #[serde(default)]
    pub last_seen_version: Option<String>,
    /// Version whose top notification banner the user dismissed.
    #[serde(default)]
    pub dismissed_version: Option<String>,
    /// Release notes captured when initiating an in-app update so the new build can show them offline.
    #[serde(default)]
    pub pending_release_notes: Option<ReleaseNotesData>,
    /// Unix timestamp (seconds) of the last completed update check.
    #[serde(default)]
    pub last_check_unix_secs: Option<u64>,
    /// HTTP `ETag` from the last `/releases` response so `304 Not Modified` avoids GitHub rate limits.
    #[serde(default)]
    pub github_etag: Option<String>,
    /// Cached releases from the last GitHub check (used for `304 Not Modified` and instant channel switches).
    #[serde(default)]
    pub cached_releases: Vec<GitHubRelease>,
}

fn default_true() -> bool {
    true
}

impl Default for UiUpdateState {
    fn default() -> Self {
        UiUpdateState {
            channel: None,
            auto_check: true,
            last_seen_version: None,
            dismissed_version: None,
            pending_release_notes: None,
            last_check_unix_secs: None,
            github_etag: None,
            cached_releases: Vec::new(),
        }
    }
}

impl UiUpdateState {
    pub fn effective_channel(&self, current: &AppVersion) -> ReleaseChannel {
        self.channel.unwrap_or_else(|| ReleaseChannel::default_for(current))
    }

    /// Pins `self.channel` on first launch (derived from `current`) so subsequent upgrades or
    /// manual installs never silently switch the user between Stable and Pre-release.
    /// Returns `(channel, changed)`.
    pub fn ensure_channel_pinned(&mut self, current: &AppVersion) -> (ReleaseChannel, bool) {
        if let Some(ch) = self.channel {
            (ch, false)
        } else {
            let ch = ReleaseChannel::default_for(current);
            self.channel = Some(ch);
            (ch, true)
        }
    }

    /// Returns `true` when the user just upgraded to `current` and should automatically see the
    /// "What's new" release notes popup.
    pub fn should_show_whats_new(&self, current: &AppVersion) -> bool {
        if let Some(ref pending) = self.pending_release_notes {
            if AppVersion::parse(&pending.version).is_some_and(|v| v == *current) {
                return true;
            }
        }
        if let Some(ref last) = self.last_seen_version {
            if let Some(prev) = AppVersion::parse(last) {
                return *current > prev;
            }
        }
        false
    }

    /// Records that the user is now on `current` (called on first-ever launch or after dismissing
    /// the "What's new" popup).
    pub fn mark_version_seen(&mut self, current: &AppVersion) {
        self.last_seen_version = Some(current.to_string());
        if let Some(ref pending) = self.pending_release_notes {
            if AppVersion::parse(&pending.version).is_some_and(|v| v <= *current) {
                self.pending_release_notes = None;
            }
        }
    }

    pub fn is_banner_dismissed(&self, ver: &AppVersion) -> bool {
        self.dismissed_version
            .as_deref()
            .and_then(AppVersion::parse)
            .is_some_and(|d| d == *ver)
    }
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn user_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("OpenWinCache")
}

pub fn default_state_path() -> PathBuf {
    user_data_dir().join("ui-state.json")
}

pub fn updates_download_dir() -> PathBuf {
    user_data_dir().join("updates")
}

pub fn load_state(path: &Path) -> UiUpdateState {
    match std::fs::read_to_string(path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => UiUpdateState::default(),
    }
}

pub fn save_state(path: &Path, state: &UiUpdateState) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, json)?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Removes stale installer files from `%LOCALAPPDATA%\OpenWinCache\updates` so repeated upgrades
/// don't accumulate old setup binaries on disk.
pub fn cleanup_old_installers(dir: &Path, keep_filename: Option<&str>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if let Some(keep) = keep_filename {
            if name_str.eq_ignore_ascii_case(keep) {
                continue;
            }
        }
        let lower = name_str.to_ascii_lowercase();
        if lower.ends_with(".exe") || lower.ends_with(".part") {
            let _ = std::fs::remove_file(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_install_does_not_trigger_whats_new_but_upgrade_does() {
        let v1 = AppVersion::parse("0.2.0-alpha.1").unwrap();
        let v2 = AppVersion::parse("0.2.0-alpha.2").unwrap();

        let mut st = UiUpdateState::default();
        assert!(!st.should_show_whats_new(&v1));

        st.mark_version_seen(&v1);
        assert!(!st.should_show_whats_new(&v1));
        assert!(st.should_show_whats_new(&v2));

        st.mark_version_seen(&v2);
        assert!(!st.should_show_whats_new(&v2));
    }

    #[test]
    fn pending_release_notes_triggers_popup_and_clears_after_seen() {
        let v2 = AppVersion::parse("0.2.0-alpha.2").unwrap();
        let mut st = UiUpdateState {
            pending_release_notes: Some(ReleaseNotesData {
                version: "0.2.0-alpha.2".into(),
                title: "OpenWinCache 0.2.0 Alpha 2".into(),
                published_at: "2026-04-12T00:00:00Z".into(),
                body: "## Highlights\n- Faster cache".into(),
                html_url: "https://github.com/openwincache/openwincache/releases/tag/v0.2.0-alpha.2"
                    .into(),
                is_prerelease: true,
            }),
            ..Default::default()
        };
        assert!(st.should_show_whats_new(&v2));
        st.mark_version_seen(&v2);
        assert!(st.pending_release_notes.is_none());
        assert!(!st.should_show_whats_new(&v2));
    }

    #[test]
    fn state_save_and_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ui-state.json");
        let mut st = UiUpdateState::default();
        st.channel = Some(ReleaseChannel::PreRelease);
        st.last_seen_version = Some("0.2.0-alpha.1".into());
        st.dismissed_version = Some("0.2.0-alpha.2".into());
        save_state(&path, &st).unwrap();

        let loaded = load_state(&path);
        assert_eq!(loaded.channel, Some(ReleaseChannel::PreRelease));
        assert_eq!(loaded.last_seen_version.as_deref(), Some("0.2.0-alpha.1"));
        assert!(loaded.is_banner_dismissed(&AppVersion::parse("0.2.0-alpha.2").unwrap()));
    }

    #[test]
    fn channel_pins_on_first_launch_and_never_drifts_across_builds() {
        let beta = AppVersion::parse("0.7.1-beta.1").unwrap();
        let stable = AppVersion::parse("0.7.1").unwrap();
        let next_beta = AppVersion::parse("0.7.2-beta.1").unwrap();

        // Fresh beta user pins to PreRelease and stays on PreRelease even if a stable build runs.
        let mut beta_state = UiUpdateState::default();
        assert_eq!(beta_state.ensure_channel_pinned(&beta), (ReleaseChannel::PreRelease, true));
        assert_eq!(beta_state.channel, Some(ReleaseChannel::PreRelease));
        assert_eq!(beta_state.ensure_channel_pinned(&stable), (ReleaseChannel::PreRelease, false));
        assert_eq!(beta_state.effective_channel(&stable), ReleaseChannel::PreRelease);

        // Fresh stable user pins to Stable and stays on Stable even if a beta build runs.
        let mut stable_state = UiUpdateState::default();
        assert_eq!(stable_state.ensure_channel_pinned(&stable), (ReleaseChannel::Stable, true));
        assert_eq!(stable_state.channel, Some(ReleaseChannel::Stable));
        assert_eq!(stable_state.ensure_channel_pinned(&next_beta), (ReleaseChannel::Stable, false));
        assert_eq!(stable_state.effective_channel(&next_beta), ReleaseChannel::Stable);
    }
}
