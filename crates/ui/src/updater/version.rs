//! SemVer 2.0 version parsing, release-channel matching, and GitHub release selection.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PreId {
    Numeric(u64),
    AlphaNum(String),
}

impl Ord for PreId {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (PreId::Numeric(a), PreId::Numeric(b)) => a.cmp(b),
            (PreId::Numeric(_), PreId::AlphaNum(_)) => Ordering::Less,
            (PreId::AlphaNum(_), PreId::Numeric(_)) => Ordering::Greater,
            (PreId::AlphaNum(a), PreId::AlphaNum(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for PreId {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for PreId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreId::Numeric(n) => write!(f, "{n}"),
            PreId::AlphaNum(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub prerelease: Vec<PreId>,
}

impl AppVersion {
    /// Parses SemVer strings with optional leading `v`/`V` and optional `+build` metadata.
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim().trim_start_matches(['v', 'V']);
        if s.is_empty() {
            return None;
        }
        // Strip build metadata (+...)
        let s = s.split('+').next()?;
        let (core, pre_opt) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        let mut core_parts = core.split('.');
        let major = core_parts.next()?.parse::<u64>().ok()?;
        let minor = core_parts.next()?.parse::<u64>().ok()?;
        let patch = core_parts.next()?.parse::<u64>().ok()?;
        if core_parts.next().is_some() {
            return None;
        }
        let mut prerelease = Vec::new();
        if let Some(pre) = pre_opt {
            if pre.is_empty() {
                return None;
            }
            for part in pre.split('.') {
                if part.is_empty()
                    || !part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    return None;
                }
                if part.chars().all(|c| c.is_ascii_digit()) {
                    let n = part.parse::<u64>().ok()?;
                    prerelease.push(PreId::Numeric(n));
                } else {
                    prerelease.push(PreId::AlphaNum(part.to_ascii_lowercase()));
                }
            }
        }
        Some(AppVersion { major, minor, patch, prerelease })
    }

    pub fn is_prerelease(&self) -> bool {
        !self.prerelease.is_empty()
    }

    pub fn fallback() -> Self {
        AppVersion { major: 0, minor: 8, patch: 0, prerelease: Vec::new() }
    }
}

impl Ord for AppVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| match (self.prerelease.is_empty(), other.prerelease.is_empty()) {
                (true, true) => Ordering::Equal,
                // Stable release always takes precedence over a prerelease of the same M.m.p
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => self.prerelease.cmp(&other.prerelease),
            })
    }
}

impl PartialOrd for AppVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for AppVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if !self.prerelease.is_empty() {
            f.write_str("-")?;
            for (i, id) in self.prerelease.iter().enumerate() {
                if i > 0 {
                    f.write_str(".")?;
                }
                write!(f, "{id}")?;
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReleaseChannel {
    Stable,
    PreRelease,
}

impl ReleaseChannel {
    pub fn default_for(version: &AppVersion) -> Self {
        if version.is_prerelease() {
            ReleaseChannel::PreRelease
        } else {
            ReleaseChannel::Stable
        }
    }

    pub fn as_code(self) -> &'static str {
        match self {
            ReleaseChannel::Stable => "stable",
            ReleaseChannel::PreRelease => "prerelease",
        }
    }

    pub fn from_code(code: &str) -> Self {
        match code.trim().to_ascii_lowercase().as_str() {
            "prerelease" | "pre-release" | "pre" => ReleaseChannel::PreRelease,
            _ => ReleaseChannel::Stable,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GitHubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerAsset {
    pub name: String,
    pub download_url: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: AppVersion,
    pub tag_name: String,
    pub title: String,
    pub body: String,
    pub published_at: String,
    pub html_url: String,
    pub is_prerelease: bool,
    pub installer: Option<InstallerAsset>,
    pub checksums_url: Option<String>,
}

fn find_installer_asset(assets: &[GitHubAsset]) -> Option<InstallerAsset> {
    let pick = |pred: &dyn Fn(&GitHubAsset) -> bool| -> Option<InstallerAsset> {
        assets.iter().find(|a| pred(a)).map(|a| InstallerAsset {
            name: a.name.clone(),
            download_url: a.browser_download_url.clone(),
            size_bytes: a.size,
        })
    };
    pick(&|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".exe") && lower.contains("setup") && lower.contains("x64")
    })
    .or_else(|| {
        pick(&|a| {
            let lower = a.name.to_ascii_lowercase();
            lower.ends_with(".exe") && lower.contains("setup")
        })
    })
    .or_else(|| pick(&|a| a.name.to_ascii_lowercase().ends_with(".exe")))
}

fn find_checksums_url(assets: &[GitHubAsset]) -> Option<String> {
    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case("SHA256SUMS.txt"))
        .map(|a| a.browser_download_url.clone())
}

/// Picks the highest eligible release newer than `current` for the chosen `channel`.
///
/// Channels are strictly separated so users never drift across channels automatically:
/// - On `Stable`: only non-draft, non-prerelease releases with a stable SemVer tag.
///   A user on a pre-release build (e.g. `0.7.1-beta.1`) who explicitly switches to `Stable`
///   will be offered the matching main release (`0.7.1`, since `0.7.1 > 0.7.1-beta.1`) or any
///   newer stable release.
/// - On `PreRelease`: only non-draft pre-release builds (alpha, beta, RC).
///   Stable releases are not offered on `PreRelease`; to move to the main release of the same
///   or a newer version, the user switches their channel to `Stable` in Settings.
pub fn select_update(
    current: &AppVersion,
    channel: ReleaseChannel,
    releases: &[GitHubRelease],
) -> Option<AvailableUpdate> {
    let mut best: Option<(AppVersion, &GitHubRelease)> = None;
    for rel in releases {
        if rel.draft {
            continue;
        }
        let Some(ver) = AppVersion::parse(&rel.tag_name) else {
            continue;
        };
        let is_pre = rel.prerelease || ver.is_prerelease();
        match channel {
            ReleaseChannel::Stable if is_pre => continue,
            ReleaseChannel::PreRelease if !is_pre => continue,
            _ => {}
        }
        if ver <= *current {
            continue;
        }
        if best.as_ref().is_none_or(|(best_v, _)| ver > *best_v) {
            best = Some((ver, rel));
        }
    }

    let (ver, rel) = best?;
    let title = rel
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("OpenWinCache {ver}"));
    let is_prerelease = rel.prerelease || ver.is_prerelease();
    Some(AvailableUpdate {
        version: ver,
        tag_name: rel.tag_name.clone(),
        title,
        body: rel.body.clone().unwrap_or_default(),
        published_at: rel.published_at.clone().unwrap_or_default(),
        html_url: rel.html_url.clone(),
        is_prerelease,
        installer: find_installer_asset(&rel.assets),
        checksums_url: find_checksums_url(&rel.assets),
    })
}

/// Finds a release matching `version` inside a list of GitHub releases.
pub fn find_release_for_version<'a>(
    version: &AppVersion,
    releases: &'a [GitHubRelease],
) -> Option<&'a GitHubRelease> {
    releases.iter().find(|r| {
        !r.draft && AppVersion::parse(&r.tag_name).is_some_and(|v| v == *version)
    })
}

/// Parses a `SHA256SUMS.txt` file and returns the expected lowercase 64-char hex digest for `filename`.
pub fn parse_sha256sums(content: &str, filename: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_ascii_whitespace());
        let hash = parts.next()?.trim();
        let file = parts.next()?.trim().trim_start_matches('*');
        let file_base = file.rsplit(['/', '\\']).next().unwrap_or(file);
        if hash.len() == 64
            && hash.chars().all(|c| c.is_ascii_hexdigit())
            && file_base.eq_ignore_ascii_case(filename)
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_release(tag: &str, prerelease: bool, draft: bool) -> GitHubRelease {
        GitHubRelease {
            tag_name: tag.into(),
            name: Some(format!("OpenWinCache {}", tag.trim_start_matches('v'))),
            body: Some(format!("Notes for {tag}")),
            html_url: format!("https://github.com/openwincache/openwincache/releases/tag/{tag}"),
            draft,
            prerelease,
            published_at: Some("2026-04-12T12:00:00Z".into()),
            assets: vec![
                GitHubAsset {
                    name: format!("OpenWinCache-{}-x64-Setup.exe", tag.trim_start_matches('v')),
                    browser_download_url: format!(
                        "https://github.com/openwincache/openwincache/releases/download/{tag}/OpenWinCache-{}-x64-Setup.exe",
                        tag.trim_start_matches('v')
                    ),
                    size: 9_000_000,
                },
                GitHubAsset {
                    name: "SHA256SUMS.txt".into(),
                    browser_download_url: format!(
                        "https://github.com/openwincache/openwincache/releases/download/{tag}/SHA256SUMS.txt"
                    ),
                    size: 128,
                },
            ],
        }
    }

    #[test]
    fn semver_ordering_handles_prereleases_and_numeric_ids() {
        let ordered = [
            "v0.1.0-alpha.1",
            "0.2.0-alpha.1",
            "v0.2.0-alpha.2",
            "v0.2.0-alpha.10",
            "v0.2.0-beta.1",
            "v0.2.0-rc.1",
            "v0.2.0",
            "0.2.1-alpha.1",
            "0.2.1",
            "v1.0.0",
        ];
        let parsed: Vec<AppVersion> = ordered
            .iter()
            .map(|s| AppVersion::parse(s).unwrap())
            .collect();
        for pair in parsed.windows(2) {
            assert!(pair[0] < pair[1], "expected {} < {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn stable_channel_ignores_prereleases_and_drafts() {
        let releases = vec![
            mk_release("v0.3.0-alpha.1", true, false),
            mk_release("v0.2.1", false, true), // draft
            mk_release("v0.2.0", false, false),
        ];
        let cur = AppVersion::parse("0.2.0").unwrap();
        assert!(select_update(&cur, ReleaseChannel::Stable, &releases).is_none());

        let cur_old = AppVersion::parse("0.1.0").unwrap();
        let upd = select_update(&cur_old, ReleaseChannel::Stable, &releases).unwrap();
        assert_eq!(upd.version, AppVersion::parse("0.2.0").unwrap());
        assert!(!upd.is_prerelease);
    }

    #[test]
    fn prerelease_channel_only_selects_newer_prereleases() {
        let cur = AppVersion::parse("0.7.1-beta.1").unwrap();

        // Main release of the same version is NOT pushed onto Pre-release channel users.
        let stable_same = vec![
            mk_release("v0.7.1-beta.1", true, false),
            mk_release("v0.7.1", false, false),
        ];
        assert!(select_update(&cur, ReleaseChannel::PreRelease, &stable_same).is_none());

        // Newer stable releases without a newer beta are also skipped on Pre-release.
        let newer_stable_only = vec![
            mk_release("v0.7.1-beta.1", true, false),
            mk_release("v0.7.1", false, false),
            mk_release("v0.7.2", false, false),
        ];
        assert!(select_update(&cur, ReleaseChannel::PreRelease, &newer_stable_only).is_none());

        // Next beta version is offered on Pre-release even when stable releases also exist.
        let releases = vec![
            mk_release("v0.7.1-beta.1", true, false),
            mk_release("v0.7.1", false, false),
            mk_release("v0.7.2-beta.1", true, false),
            mk_release("v0.7.2", false, false),
            mk_release("v0.7.3-beta.1", true, true), // draft
        ];
        let upd = select_update(&cur, ReleaseChannel::PreRelease, &releases).unwrap();
        assert_eq!(upd.version, AppVersion::parse("0.7.2-beta.1").unwrap());
        assert!(upd.is_prerelease);
        assert!(upd.installer.is_some());
        assert!(upd.checksums_url.is_some());
    }

    #[test]
    fn beta_user_switching_to_stable_can_move_to_same_version_main_release() {
        let cur = AppVersion::parse("0.7.1-beta.1").unwrap();

        // Switching to Stable offers the matching 0.7.1 main release (and ignores 0.7.2-beta.1).
        let releases = vec![
            mk_release("v0.7.1-beta.1", true, false),
            mk_release("v0.7.1", false, false),
            mk_release("v0.7.2-beta.1", true, false),
        ];
        let upd = select_update(&cur, ReleaseChannel::Stable, &releases).unwrap();
        assert_eq!(upd.version, AppVersion::parse("0.7.1").unwrap());
        assert!(!upd.is_prerelease);

        // If the matching stable release does not exist yet, do not downgrade to an older stable.
        let older_stable_only = vec![
            mk_release("v0.7.0", false, false),
            mk_release("v0.7.1-beta.1", true, false),
        ];
        assert!(select_update(&cur, ReleaseChannel::Stable, &older_stable_only).is_none());
    }

    #[test]
    fn stable_user_switching_to_prerelease_only_sees_newer_prereleases() {
        let cur = AppVersion::parse("0.7.1").unwrap();

        let no_newer_beta = vec![
            mk_release("v0.7.1-beta.1", true, false),
            mk_release("v0.7.1", false, false),
            mk_release("v0.7.2", false, false),
        ];
        assert!(select_update(&cur, ReleaseChannel::PreRelease, &no_newer_beta).is_none());

        let with_newer_beta = vec![
            mk_release("v0.7.1", false, false),
            mk_release("v0.7.2-beta.1", true, false),
        ];
        let upd = select_update(&cur, ReleaseChannel::PreRelease, &with_newer_beta).unwrap();
        assert_eq!(upd.version, AppVersion::parse("0.7.2-beta.1").unwrap());
        assert!(upd.is_prerelease);
    }

    #[test]
    fn parses_sha256sums_lines() {
        let hash = "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90";
        let body = format!("{hash}  OpenWinCache-0.2.0-alpha.2-x64-Setup.exe\n");
        assert_eq!(
            parse_sha256sums(&body, "OpenWinCache-0.2.0-alpha.2-x64-Setup.exe").as_deref(),
            Some(hash)
        );
        assert_eq!(parse_sha256sums(&body, "other.exe"), None);
    }
}
