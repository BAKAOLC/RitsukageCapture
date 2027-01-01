use ritsukage_http_client::{agent, HttpError, ProxyClient};
use ritsukage_locale::tr;
use ritsukage_settings_core::network::NetworkSettings;
use semver::Prerelease;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;

pub const VERSION: &str = env!("RITSUKAGE_VERSION");
const RELEASES: &str = "https://github.com/BAKAOLC/RitsukageCapture/releases";
const API: &str = "https://api.github.com/repos/BAKAOLC/RitsukageCapture/releases?per_page=30";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateChannel {
    Stable,
    Preview,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub version: String,
    pub url: String,
    pub channel: UpdateChannel,
}

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("{0}")]
    Unavailable(String),
    #[error("{}", tr!(update_connection_failed))]
    Connection,
    #[error("{}", tr!(update_releases_unavailable))]
    Private,
    #[error("{}", tr!(update_http_failed, .0))]
    Http(u16),
    #[error("{}", tr!(update_invalid_response))]
    InvalidResponse,
    #[error("{}: {}", tr!(update_manifest_read_failed), .0)]
    Read(#[from] std::io::Error),
    #[error("{}: {}", tr!(update_manifest_parse_failed), .0)]
    Parse(#[from] serde_json::Error),
}

pub trait UpdateChecker: Send + Sync {
    fn check(&self, channel: UpdateChannel) -> Result<Option<UpdateInfo>, UpdateError>;
}

pub fn check_for_updates(
    network: &NetworkSettings,
    preview: bool,
    manifest: Option<PathBuf>,
) -> Result<Option<UpdateInfo>, UpdateError> {
    let channel = if preview {
        UpdateChannel::Preview
    } else {
        UpdateChannel::Stable
    };
    let manifest = manifest
        .or_else(|| std::env::var_os("RITSUKAGE_UPDATE_MANIFEST").map(PathBuf::from))
        .or_else(|| {
            let path = std::env::current_exe().ok()?.with_file_name("updates.json");
            path.is_file().then_some(path)
        });
    if let Some(file) = manifest {
        return ManifestUpdateChecker::new(file, VERSION).check(channel);
    }
    let proxy = ProxyClient::configured(network).map_err(UpdateError::Unavailable)?;
    let response = agent(proxy.as_ref())
        .map_err(UpdateError::Unavailable)?
        .get(API)
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(10))
        .call()
        .map_err(|e| match e {
            HttpError::Status(404, _) => UpdateError::Private,
            HttpError::Status(code, _) => UpdateError::Http(code),
            _ => UpdateError::Connection,
        })?;
    if response.status() != 200 {
        return Err(UpdateError::Http(response.status()));
    }
    let mut data = Vec::new();
    response
        .into_reader()
        .take(2 * 1024 * 1024)
        .read_to_end(&mut data)
        .map_err(|_| UpdateError::Connection)?;
    parse_releases(&data, channel, VERSION, platform_package())
}

fn platform_package() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("win-x64.zip"),
        ("macos", "aarch64") => Some("osx-arm64.zip"),
        ("linux", "x86_64") => Some("linux-x64.tar.gz"),
        ("linux", "aarch64") => Some("linux-arm64.tar.gz"),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

fn parse_releases(
    data: &[u8],
    channel: UpdateChannel,
    current: &str,
    package: Option<&str>,
) -> Result<Option<UpdateInfo>, UpdateError> {
    let releases: Vec<Release> =
        serde_json::from_slice(data).map_err(|_| UpdateError::InvalidResponse)?;
    let current = version_key(current).ok_or(UpdateError::InvalidResponse)?;
    let best = releases
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|release| {
            let tag = release.tag_name.strip_prefix('v')?;
            let key = version_key(tag)?;
            let preview = release.prerelease || !key.1.is_empty();
            if key <= current || (preview && channel == UpdateChannel::Stable) {
                return None;
            }
            Some((key, release, tag, preview))
        })
        .max_by(|a, b| a.0.cmp(&b.0));
    Ok(best.map(|(_, release, version, preview)| {
        let url = package
            .map(|suffix| format!("RitsukageCapture-{version}-{suffix}"))
            .filter(|name| release.assets.iter().any(|asset| asset.name == *name))
            .map(|name| format!("{RELEASES}/download/v{version}/{name}"))
            .unwrap_or_else(|| format!("{RELEASES}/tag/v{version}"));
        UpdateInfo {
            version: version.into(),
            url,
            channel: if preview {
                UpdateChannel::Preview
            } else {
                UpdateChannel::Stable
            },
        }
    }))
}

// Keep the fourth revision field, and order rc10 after rc9 as in RitsukageGif.
fn version_key(version: &str) -> Option<([u64; 4], Prerelease)> {
    let (number, suffix) = match version.split_once('-') {
        Some((_, "")) => return None,
        Some(parts) => parts,
        None => (version, ""),
    };
    let mut parts = [0; 4];
    for (index, part) in number.split('.').enumerate() {
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *parts.get_mut(index)? = part.parse().ok()?;
    }
    let pre = match suffix
        .strip_prefix("rc")
        .and_then(|n| n.parse::<u64>().ok())
    {
        Some(n) => Prerelease::new(&format!("rc.{n}")),
        None => Prerelease::new(suffix),
    };
    Some((parts, pre.ok()?))
}

#[derive(Debug, Clone)]
pub struct ManifestUpdateChecker {
    path: PathBuf,
    current_version: String,
}

impl ManifestUpdateChecker {
    pub fn new(path: impl Into<PathBuf>, current_version: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            current_version: current_version.into(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl UpdateChecker for ManifestUpdateChecker {
    fn check(&self, channel: UpdateChannel) -> Result<Option<UpdateInfo>, UpdateError> {
        let data = fs::read_to_string(&self.path)?;
        let entries: Vec<UpdateInfo> = match serde_json::from_str::<Vec<UpdateInfo>>(&data) {
            Ok(entries) => entries,
            Err(_) => vec![serde_json::from_str(&data)?],
        };
        let current = version_key(self.current_version.trim_start_matches('v'))
            .ok_or(UpdateError::InvalidResponse)?;
        Ok(entries
            .into_iter()
            .filter(|entry| entry.channel == channel)
            .filter_map(|entry| Some((version_key(entry.version.trim_start_matches('v'))?, entry)))
            .filter(|(key, _)| key > &current)
            .max_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, entry)| entry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_order_and_platform_download() {
        let data = br#"[
            {"draft":false,"prerelease":true,"tag_name":"v1.1.4.0-rc10",
             "assets":[{"name":"RitsukageCapture-1.1.4.0-rc10-linux-arm64.tar.gz"}]},
            {"draft":false,"prerelease":true,"tag_name":"v1.1.4.0-rc9"},
            {"draft":true,"prerelease":false,"tag_name":"v1.1.4.1"},
            {"draft":false,"prerelease":false,"tag_name":"v1.1.3.0"}
        ]"#;
        let result = parse_releases(
            data,
            UpdateChannel::Preview,
            "1.1.4.0-rc9",
            Some("linux-arm64.tar.gz"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.url, format!("{RELEASES}/download/v1.1.4.0-rc10/RitsukageCapture-1.1.4.0-rc10-linux-arm64.tar.gz"));
        assert!(
            parse_releases(data, UpdateChannel::Stable, "1.1.4.0-rc9", None)
                .unwrap()
                .is_none()
        );
        assert!(
            parse_releases(data, UpdateChannel::Preview, "1.1.4.0", None)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn stable_supersedes_rc_and_falls_back_to_release_page() {
        let data = br#"[{"tag_name":"v1.1.4.0","draft":false,"prerelease":false}]"#;
        for channel in [UpdateChannel::Stable, UpdateChannel::Preview] {
            let update = parse_releases(data, channel, "1.1.4.0-rc3", Some("win-x64.zip"))
                .unwrap()
                .unwrap();
            assert_eq!(update.url, format!("{RELEASES}/tag/v1.1.4.0"));
            assert!(parse_releases(data, channel, "1.1.4.0", None)
                .unwrap()
                .is_none());
        }
    }

    #[test]
    fn manifest_checker_selects_newer_channel() {
        let file = tempfile::NamedTempFile::new().unwrap();
        fs::write(
            file.path(),
            r#"[{"version":"0.2.0","url":"https://example.invalid/a","channel":"Stable"},{"version":"0.1.1","url":"https://example.invalid/b","channel":"Preview"}]"#,
        )
        .unwrap();
        let checker = ManifestUpdateChecker::new(file.path(), "0.1.0");
        assert_eq!(
            checker
                .check(UpdateChannel::Stable)
                .unwrap()
                .unwrap()
                .version,
            "0.2.0"
        );
        assert_eq!(
            checker
                .check(UpdateChannel::Preview)
                .unwrap()
                .unwrap()
                .version,
            "0.1.1"
        );
    }
}
