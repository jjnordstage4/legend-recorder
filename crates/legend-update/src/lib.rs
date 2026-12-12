//! In-app update checks against the public Legend releases.
//!
//! The crate uses the system `curl` binary for HTTPS and `shasum` for the
//! installer checksum. It adds no network stack to the recording app and sends
//! no data beyond a normal GitHub release request.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use thiserror::Error;

/// Latest published (non-draft, non-prerelease) GitHub release.
pub const RELEASES_URL: &str =
    "https://api.github.com/repos/jjnordstage4/legend-recorder/releases/latest";

/// A `MAJOR.MINOR.PATCH` version with an optional leading `v`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let input = input
            .strip_prefix('v')
            .or_else(|| input.strip_prefix('V'))
            .unwrap_or(input);

        let mut parts = input.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        let patch = parts.next()?.parse().ok()?;
        if parts.next().is_some() {
            return None;
        }

        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// A newer release, ready for the UI to show and download.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: Version,
    pub title: String,
    pub notes: String,
    pub page_url: String,
    pub dmg_name: String,
    pub dmg_url: String,
    pub checksum_url: String,
    pub download_size: u64,
}

impl AvailableUpdate {
    /// Download the DMG beside the other user downloads and verify its
    /// published SHA-256 before returning the path.
    pub fn download(&self) -> Result<PathBuf, UpdateError> {
        download(&self.dmg_url, &self.checksum_url, &self.dmg_name)
    }
}

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("Could not run the system update tool: {0}")]
    Command(#[source] io::Error),
    #[error("Could not save the installer: {0}")]
    Save(#[from] io::Error),
    #[error("Could not check for updates. Check your internet connection.")]
    CheckFailed,
    #[error("GitHub sent a release Legend could not read.")]
    Parse(#[from] serde_json::Error),
    #[error("Legend's own version number could not be read.")]
    InvalidVersion,
    #[error("This release has no macOS installer.")]
    MissingInstaller,
    #[error("This release has no checksum file, so Legend cannot verify the download.")]
    MissingChecksum,
    #[error("The download failed. Check your internet connection.")]
    DownloadFailed,
    #[error("The installer did not match its published checksum. Legend did not open it.")]
    ChecksumMismatch,
    #[error("Could not read the installer checksum: {0}")]
    ChecksumRead(String),
    #[error("This release uses an unsafe file name.")]
    UnsafeFileName,
}

#[derive(Debug, Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GithubAsset>,
}

#[derive(Debug, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Check the latest public release. `Ok(None)` means the running app is
/// current (or the latest tag is not a version Legend understands).
pub fn check(current: &str) -> Result<Option<AvailableUpdate>, UpdateError> {
    let current = Version::parse(current).ok_or(UpdateError::InvalidVersion)?;
    let release = fetch_latest()?;
    release.into_update(current)
}

fn fetch_latest() -> Result<GithubRelease, UpdateError> {
    let output = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--fail",
            "--max-time",
            "20",
            "--header",
            "Accept: application/vnd.github+json",
            "--header",
            concat!("User-Agent: Legend-Recorder/", env!("CARGO_PKG_VERSION")),
            RELEASES_URL,
        ])
        .output()
        .map_err(UpdateError::Command)?;

    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        eprintln!("legend: update check failed: {}", detail.trim());
        return Err(UpdateError::CheckFailed);
    }

    Ok(serde_json::from_slice(&output.stdout)?)
}

impl GithubRelease {
    fn into_update(self, current: Version) -> Result<Option<AvailableUpdate>, UpdateError> {
        let Some(version) = Version::parse(&self.tag_name) else {
            return Ok(None);
        };
        if version <= current {
            return Ok(None);
        }

        let dmg = self
            .assets
            .iter()
            .find(|asset| asset.name.to_ascii_lowercase().ends_with(".dmg"))
            .ok_or(UpdateError::MissingInstaller)?;
        let checksum = self
            .assets
            .iter()
            .find(|asset| {
                asset
                    .name
                    .eq_ignore_ascii_case(&format!("{}.sha256", dmg.name))
                    || asset.name.to_ascii_lowercase().ends_with(".sha256")
            })
            .ok_or(UpdateError::MissingChecksum)?;

        let title = if self.name.trim().is_empty() {
            format!("Legend {version}")
        } else {
            self.name.trim().to_string()
        };

        Ok(Some(AvailableUpdate {
            version,
            title,
            notes: self.body.trim().to_string(),
            page_url: self.html_url,
            dmg_name: dmg.name.clone(),
            dmg_url: dmg.browser_download_url.clone(),
            checksum_url: checksum.browser_download_url.clone(),
            download_size: dmg.size,
        }))
    }
}

/// Download the DMG and its checksum into `~/Downloads`, verify the hash, and
/// return the verified installer path. A failed download leaves no `.part`
/// files behind.
pub fn download(dmg_url: &str, checksum_url: &str, dmg_name: &str) -> Result<PathBuf, UpdateError> {
    let name = safe_file_name(dmg_name)?;
    let directory = download_directory();
    std::fs::create_dir_all(&directory)?;

    let final_path = directory.join(&name);
    let part_path = directory.join(format!(".{name}.part"));
    let checksum_path = directory.join(format!(".{name}.sha256.part"));

    let result = (|| {
        download_to(dmg_url, &part_path)?;
        download_to(checksum_url, &checksum_path)?;

        let checksum_text = std::fs::read_to_string(&checksum_path)
            .map_err(|error| UpdateError::ChecksumRead(error.to_string()))?;
        let expected = expected_checksum(&checksum_text)
            .ok_or_else(|| UpdateError::ChecksumRead("no SHA-256 value found".into()))?;
        let actual = sha256_file(&part_path)?;

        if !actual.eq_ignore_ascii_case(&expected) {
            return Err(UpdateError::ChecksumMismatch);
        }

        if final_path.exists() {
            std::fs::remove_file(&final_path)?;
        }
        std::fs::rename(&part_path, &final_path)?;
        Ok(final_path.clone())
    })();

    if result.is_err() {
        let _ = std::fs::remove_file(&part_path);
    }
    let _ = std::fs::remove_file(&checksum_path);

    result
}

fn download_to(url: &str, destination: &Path) -> Result<(), UpdateError> {
    let output = Command::new("/usr/bin/curl")
        .args([
            "--silent",
            "--show-error",
            "--location",
            "--fail",
            "--max-time",
            "600",
            "--output",
        ])
        .arg(destination)
        .arg(url)
        .output()
        .map_err(UpdateError::Command)?;

    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        eprintln!("legend: update download failed: {}", detail.trim());
        return Err(UpdateError::DownloadFailed);
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    let output = Command::new("/usr/bin/shasum")
        .args(["-a", "256"])
        .arg(path)
        .output()
        .map_err(UpdateError::Command)?;
    if !output.status.success() {
        return Err(UpdateError::ChecksumRead(
            "shasum could not read the installer".into(),
        ));
    }

    let text = String::from_utf8_lossy(&output.stdout);
    text.split_whitespace()
        .next()
        .map(str::to_string)
        .ok_or_else(|| UpdateError::ChecksumRead("shasum printed no hash".into()))
}

fn expected_checksum(text: &str) -> Option<String> {
    let value = text.split_whitespace().next()?;
    if value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Some(value.to_ascii_lowercase())
    } else {
        None
    }
}

fn safe_file_name(name: &str) -> Result<String, UpdateError> {
    let name = name.trim();
    let safe = !name.is_empty()
        && !name.starts_with('.')
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0');
    if safe {
        Ok(name.to_string())
    } else {
        Err(UpdateError::UnsafeFileName)
    }
}

fn download_directory() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_release() -> &'static str {
        r#"{
            "tag_name": "v0.2.0",
            "name": "Legend Recorder 0.2.0",
            "body": "A smaller window and a faster HUD.",
            "html_url": "https://github.com/jjnordstage4/legend-recorder/releases/tag/v0.2.0",
            "assets": [
                {
                    "name": "Legend-Recorder-0.2.0.dmg",
                    "browser_download_url": "https://example.com/Legend-Recorder-0.2.0.dmg",
                    "size": 13731035
                },
                {
                    "name": "Legend-Recorder-0.2.0.dmg.sha256",
                    "browser_download_url": "https://example.com/Legend-Recorder-0.2.0.dmg.sha256",
                    "size": 92
                }
            ]
        }"#
    }

    #[test]
    fn parses_versions_with_and_without_a_v_prefix() {
        assert_eq!(
            Version::parse("v0.2.0"),
            Some(Version {
                major: 0,
                minor: 2,
                patch: 0
            })
        );
        assert_eq!(Version::parse("0.10.3").unwrap().minor, 10);
        assert_eq!(Version::parse("0.2.0-beta"), None);
        assert_eq!(Version::parse("0.2"), None);
    }

    #[test]
    fn compares_versions_numerically() {
        let older = Version::parse("0.1.0").unwrap();
        let newer = Version::parse("0.1.10").unwrap();
        assert!(newer > older);
        assert!(Version::parse("v0.2.0").unwrap() > Version::parse("0.1.99").unwrap());
    }

    #[test]
    fn finds_the_installer_and_checksum() {
        let release: GithubRelease = serde_json::from_str(sample_release()).unwrap();
        let update = release
            .into_update(Version::parse("0.1.0").unwrap())
            .unwrap()
            .unwrap();

        assert_eq!(update.version.to_string(), "0.2.0");
        assert_eq!(update.dmg_name, "Legend-Recorder-0.2.0.dmg");
        assert_eq!(update.download_size, 13_731_035);
        assert!(update.checksum_url.ends_with(".dmg.sha256"));
        assert_eq!(update.notes, "A smaller window and a faster HUD.");
    }

    #[test]
    fn ignores_the_same_or_an_older_release() {
        let release: GithubRelease = serde_json::from_str(sample_release()).unwrap();
        assert!(release
            .into_update(Version::parse("0.2.0").unwrap())
            .unwrap()
            .is_none());

        let release: GithubRelease = serde_json::from_str(sample_release()).unwrap();
        assert!(release
            .into_update(Version::parse("0.3.0").unwrap())
            .unwrap()
            .is_none());
    }

    #[test]
    fn rejects_a_release_without_a_dmg() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "assets": [{"name": "notes.txt", "browser_download_url": "https://example.com/notes"}]
        }"#;
        let release: GithubRelease = serde_json::from_str(json).unwrap();
        assert!(matches!(
            release.into_update(Version::parse("0.1.0").unwrap()),
            Err(UpdateError::MissingInstaller)
        ));
    }

    #[test]
    fn rejects_a_release_without_a_checksum() {
        let json = r#"{
            "tag_name": "v0.2.0",
            "assets": [{"name": "Legend.dmg", "browser_download_url": "https://example.com/a.dmg"}]
        }"#;
        let release: GithubRelease = serde_json::from_str(json).unwrap();
        assert!(matches!(
            release.into_update(Version::parse("0.1.0").unwrap()),
            Err(UpdateError::MissingChecksum)
        ));
    }

    #[test]
    fn reads_a_standard_checksum_sidecar() {
        let hash = "e1f6fa501384d30a223d718d258b881894d4ef65760940a62e473fc3ffc44cdb";
        assert_eq!(
            expected_checksum(&format!("{hash}  Legend-Recorder-0.1.0.dmg\n")),
            Some(hash.to_string())
        );
        assert_eq!(expected_checksum("not-a-hash  file.dmg"), None);
    }

    #[test]
    fn keeps_download_names_inside_the_download_folder() {
        assert_eq!(
            safe_file_name("Legend-Recorder-0.1.0.dmg").unwrap(),
            "Legend-Recorder-0.1.0.dmg"
        );
        assert!(safe_file_name("../evil.dmg").is_err());
        assert!(safe_file_name(".hidden.dmg").is_err());
        assert!(safe_file_name("").is_err());
    }
}
