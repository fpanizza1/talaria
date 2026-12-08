//! Updates from the app itself: the newest GitHub release of this platform (`desktop-v*` or
//! `android-v*` tags of the public repo) against the running version, and installing it.
//!
//! - Windows, installed (an uninstaller next to the exe): the release's `-setup.exe` runs silently
//!   (`windows/talaria.iss` starts the app again after a silent install) and the app exits.
//! - Windows, the portable exe: the new exe replaces this one (a running exe can be renamed, not
//!   overwritten) and starts; the old one is deleted at the next start ([`cleanup`]).
//! - Android: the APK goes to the system installer (`TalariaUpdate.kt`), which asks to confirm.
//! - Elsewhere: no asset to install, so the release page opens.
//!
//! Downloads are checked against the SHA-256 digest GitHub publishes for each asset.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

const RELEASES: &str = "https://api.github.com/repos/fpanizza1/talaria/releases?per_page=30";
const TAG_PREFIX: &str = if cfg!(target_os = "android") { "android-v" } else { "desktop-v" };
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");

/// How often a running app looks again.
pub const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    /// The release's page (its notes).
    pub page: String,
    /// What this build installs from, if the release has one for it.
    pub asset: Option<Asset>,
}

#[derive(Clone, Debug)]
pub struct Asset {
    pub name: String,
    pub url: String,
    pub size: u64,
    /// Lowercase hex, when GitHub gives one.
    pub sha256: Option<String>,
}

/// Where the sidebar's update card is at.
#[derive(Clone, Debug, Default)]
pub enum Update {
    #[default]
    None,
    Available(Release),
    /// Percent done.
    Downloading(Release, u8),
    /// Handed to the installer (Android: waiting for the user to confirm).
    Installing(Release),
    Failed(Release, String),
}

impl Update {
    pub fn release(&self) -> Option<&Release> {
        match self {
            Update::None => None,
            Update::Available(r) | Update::Downloading(r, _) | Update::Installing(r) | Update::Failed(r, _) => Some(r),
        }
    }

    pub fn busy(&self) -> bool {
        matches!(self, Update::Downloading(..) | Update::Installing(_))
    }
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .user_agent("talaria-updater")
        .build()
        .into()
}

/// `"0.4.1"` → `[0, 4, 1]`; `None` for anything else.
fn parse(v: &str) -> Option<Vec<u64>> {
    v.split('.').map(|p| p.parse().ok()).collect()
}

/// The newest release of this platform, if it is newer than this build.
pub fn check() -> Result<Option<Release>, String> {
    newer_than(CURRENT)
}

fn newer_than(current: &str) -> Result<Option<Release>, String> {
    let mut resp = agent().get(RELEASES).header("Accept", "application/vnd.github+json").call().map_err(|e| e.to_string())?;
    let list: Vec<GhRelease> = resp.body_mut().read_json().map_err(|e| e.to_string())?;
    let current = parse(current).unwrap_or_default();
    let newest = list
        .into_iter()
        .filter(|r| !r.draft && !r.prerelease)
        .filter_map(|r| {
            let v = r.tag_name.strip_prefix(TAG_PREFIX)?.to_owned();
            Some((parse(&v)?, v, r))
        })
        .max_by(|a, b| a.0.cmp(&b.0));
    let Some((n, version, r)) = newest else { return Ok(None) };
    if n <= current {
        return Ok(None);
    }
    let asset = r.assets.into_iter().find(|a| wanted(&a.name)).map(|a| Asset {
        sha256: a.digest.and_then(|d| d.strip_prefix("sha256:").map(str::to_lowercase)),
        name: a.name,
        url: a.browser_download_url,
        size: a.size,
    });
    Ok(Some(Release { version, page: r.html_url, asset }))
}

/// Whether this build installs from an asset named `name`.
fn wanted(name: &str) -> bool {
    if cfg!(target_os = "android") {
        let abi = if cfg!(target_arch = "x86_64") { "x86_64" } else { "arm64" };
        name.ends_with(".apk") && name.contains(abi)
    } else if cfg!(all(windows, target_arch = "x86_64")) {
        name.ends_with(".exe") && name.contains("windows-x64") && name.ends_with("-setup.exe") == installed()
    } else {
        false
    }
}

/// Windows: whether this exe was installed by the installer (its uninstaller sits next to it).
fn installed() -> bool {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("unins000.exe").is_file())).unwrap_or(false)
}

/// Where downloads go.
fn download_dir() -> PathBuf {
    #[cfg(target_os = "android")]
    return PathBuf::from(format!("/data/data/{}/cache/update", crate::config::ANDROID_PACKAGE));
    #[cfg(not(target_os = "android"))]
    std::env::temp_dir().join("talaria-update")
}

fn sha256_of(path: &Path) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha256::new();
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Some(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Downloads `asset` (unless an earlier download of it is already there), reporting percent done.
pub fn download(asset: &Asset, mut progress: impl FnMut(u8)) -> Result<PathBuf, String> {
    let dir = download_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Can't save the update: {e}"))?;
    let path = dir.join(&asset.name);
    if asset.sha256.is_some() && sha256_of(&path) == asset.sha256 {
        return Ok(path);
    }
    let part = dir.join(format!("{}.part", asset.name));
    let resp = agent().get(&asset.url).call().map_err(|e| format!("Download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Download failed: HTTP {}", resp.status().as_u16()));
    }
    let total = asset.size.max(1);
    let mut body = resp.into_body().into_reader();
    let mut out = std::fs::File::create(&part).map_err(|e| format!("Can't save the update: {e}"))?;
    let mut h = Sha256::new();
    let (mut done, mut shown) = (0u64, 0u8);
    let mut buf = vec![0; 64 * 1024];
    loop {
        let n = body.read(&mut buf).map_err(|e| format!("Download failed: {e}"))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|e| format!("Can't save the update: {e}"))?;
        h.update(&buf[..n]);
        done += n as u64;
        let pct = (done * 100 / total).min(99) as u8;
        if pct != shown {
            shown = pct;
            progress(pct);
        }
    }
    drop(out);
    let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if asset.sha256.as_ref().is_some_and(|want| *want != got) || (asset.size > 0 && done != asset.size) {
        let _ = std::fs::remove_file(&part);
        return Err("The download was damaged; try again".to_owned());
    }
    let _ = std::fs::remove_file(&path);
    std::fs::rename(&part, &path).map_err(|e| format!("Can't save the update: {e}"))?;
    progress(100);
    Ok(path)
}

/// Starts installing the downloaded `path`. On Windows this ends the app once the new version is
/// on its way; on Android the system installer takes over (and replaces the running app).
pub fn install(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "android")]
    {
        crate::android::install(&path.to_string_lossy());
        Ok(())
    }
    #[cfg(windows)]
    {
        if installed() {
            // The installer closes nothing of ours: we exit first. (`CloseApplications` would
            // otherwise ask in silent mode too.)
            std::process::Command::new(path)
                .args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOCANCEL"])
                .spawn()
                .map_err(|e| format!("Can't start the installer: {e}"))?;
        } else {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let old = exe.with_extension("exe.old");
            let _ = std::fs::remove_file(&old);
            // A running exe can be renamed, so the new one takes its name.
            let staged = exe.with_extension("exe.new");
            std::fs::copy(path, &staged).map_err(|e| format!("Can't replace Talaria here: {e}"))?;
            std::fs::rename(&exe, &old).map_err(|e| format!("Can't replace Talaria here: {e}"))?;
            if let Err(e) = std::fs::rename(&staged, &exe) {
                let _ = std::fs::rename(&old, &exe);
                return Err(format!("Can't replace Talaria here: {e}"));
            }
            std::process::Command::new(&exe).spawn().map_err(|e| format!("Can't start the new version: {e}"))?;
        }
        std::process::exit(0);
    }
    #[cfg(not(any(windows, target_os = "android")))]
    {
        let _ = path;
        Err("Updates install by hand here".to_owned())
    }
}

/// At start: removes what an earlier update left (the replaced portable exe, old downloads).
pub fn cleanup() {
    if cfg!(windows) {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::fs::remove_file(exe.with_extension("exe.old"));
        }
    }
    let _ = std::fs::remove_dir_all(download_dir());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_numerically() {
        assert!(parse("0.10.0") > parse("0.9.3"));
        assert!(parse("1.0.0") > parse("0.99.99"));
        assert_eq!(parse("0.4.1"), Some(vec![0, 4, 1]));
        assert_eq!(parse("0.4.1-rc1"), None);
    }

    /// Against the live repo: finds a release newer than 0.0.0 and downloads it, digest checked.
    #[test]
    #[ignore = "network"]
    fn finds_and_downloads_a_release() {
        let r = newer_than("0.0.0").unwrap().expect("a release");
        assert!(newer_than("999.0.0").unwrap().is_none());
        let asset = r.asset.expect("an asset for this build");
        assert!(asset.sha256.is_some());
        let mut last = 0;
        let path = download(&asset, |p| last = p).unwrap();
        assert_eq!(last, 100);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), asset.size);
        // Again: the file already there is reused.
        download(&asset, |_| panic!("downloaded twice")).unwrap();
        println!("{} {} {}", r.version, asset.name, path.display());
    }
}
