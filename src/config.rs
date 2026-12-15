//! The saved connection and view preferences: `%APPDATA%\talaria\config.json` on Windows,
//! `$XDG_CONFIG_HOME/talaria/config.json` (or `~/.config/...`) on Linux/macOS, and the app's private files
//! directory on Android.
//!
//! Like Hermes Desktop's `gateway-connections.json`, the credential is stored in plain text and
//! protected by the file living in the user's own profile directory.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::net::{Access, Auth, Target};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub url: String,
    /// `"token"` or `"password"`.
    pub mode: String,
    pub token: String,
    pub username: String,
    pub password: String,
    /// A Cloudflare Access service token's client ID and secret, when the backend sits behind
    /// Access (both empty otherwise).
    pub access_id: String,
    pub access_secret: String,
    pub group_by_channel: bool,
    /// `"light"`, `"dark"`, or empty to follow the system.
    pub theme: String,
}

impl Config {
    /// The chosen colour scheme: the window chrome's, and (resolved against the system's) the kit's.
    pub fn color_scheme(&self) -> rune::ColorScheme {
        match self.theme.as_str() {
            "light" => rune::ColorScheme::Light,
            "dark" => rune::ColorScheme::Dark,
            _ => rune::ColorScheme::System,
        }
    }

    pub fn target(&self) -> Option<Target> {
        if self.url.trim().is_empty() {
            return None;
        }
        let auth = if self.mode == "password" {
            Auth::Password { username: self.username.clone(), password: self.password.clone() }
        } else {
            Auth::Token(self.token.trim().to_owned())
        };
        let access = (!self.access_id.trim().is_empty())
            .then(|| Access { id: self.access_id.trim().to_owned(), secret: self.access_secret.trim().to_owned() });
        Some(Target { base: normalize_url(&self.url), auth, access })
    }
}

/// `homelab:9120` → `http://homelab:9120`; trailing slashes dropped.
pub fn normalize_url(raw: &str) -> String {
    let raw = raw.trim().trim_end_matches('/');
    if raw.contains("://") { raw.to_owned() } else { format!("http://{raw}") }
}

/// The Android package (`android/AndroidManifest.xml`): its private files directory holds the config.
#[cfg(target_os = "android")]
pub const ANDROID_PACKAGE: &str = "app.talaria";

#[cfg(target_os = "android")]
pub(crate) fn path() -> Option<PathBuf> {
    // No `HOME` or `XDG_*` in an app process; the app's own internal storage is private to it.
    Some(PathBuf::from(format!("/data/data/{ANDROID_PACKAGE}/files/config.json")))
}

#[cfg(not(target_os = "android"))]
pub(crate) fn path() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }?;
    let new = dir.join("talaria").join("config.json");
    // Settings saved before the rename move over the first time.
    let old = dir.join("hermes-rune").join("config.json");
    if !new.exists() && old.exists() && std::fs::create_dir_all(dir.join("talaria")).is_ok() && std::fs::rename(&old, &new).is_ok() {
        let _ = std::fs::remove_dir(dir.join("hermes-rune"));
    }
    Some(new)
}

pub fn load() -> Config {
    // `HERMES_URL` / `HERMES_TOKEN` override the file, handy for a first run or a script.
    let mut cfg: Config = path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    if let Ok(url) = std::env::var("HERMES_URL") {
        cfg.url = url;
    }
    if let Ok(token) = std::env::var("HERMES_TOKEN") {
        cfg.mode = "token".into();
        cfg.token = token;
    }
    cfg
}

pub fn save(cfg: &Config) {
    let Some(p) = path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let tmp = p.with_extension("json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}
