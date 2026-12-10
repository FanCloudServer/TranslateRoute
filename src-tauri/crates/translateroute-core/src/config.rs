//! Local desktop configuration.
//!
//! The config lives in `data_dir/config.json` with mode `0600` on Unix. Cloud
//! provider credentials are **not** stored here; they only live in memory after
//! an ARM bootstrap response.

use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;
use uuid::Uuid;

pub const DEFAULT_LISTEN_PORT: u16 = 19009;
pub const DEFAULT_SYNC_INTERVAL_SECS: u64 = 60;
pub const DEFAULT_CACHE_TTL_DAYS: u32 = 14;
pub const DEFAULT_ARM_BASE_URL: &str = "";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("config I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("config JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RoutingMode {
    #[default]
    Auto,
    Fast,
}

impl RoutingMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Fast => "fast",
        }
    }
}

impl fmt::Display for RoutingMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RoutingMode {
    type Err = ConfigError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.trim().to_ascii_lowercase().as_str() {
            "auto" => Ok(Self::Auto),
            "fast" => Ok(Self::Fast),
            other => Err(ConfigError::Invalid(format!(
                "routing_mode must be 'auto' or 'fast', got {other:?}"
            ))),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalConfig {
    pub arm_base_url: String,
    pub edge_sync_token: String,
    pub client_id: String,
    pub listen_port: u16,
    pub local_api_key: Option<String>,
    pub routing_mode: RoutingMode,
    pub cache_enabled: bool,
    pub cache_ttl_days: u32,
    pub autostart: bool,
    pub sync_interval_secs: u64,
    #[serde(default = "default_show_tray_icon")]
    pub show_tray_icon: bool,
    #[serde(default = "default_tray_icon_mode")]
    pub tray_icon_mode: TrayIconMode,
    #[serde(default = "default_custom_tray_icon_path")]
    pub custom_tray_icon_path: String,
}

impl Default for LocalConfig {
    fn default() -> Self {
        Self {
            arm_base_url: DEFAULT_ARM_BASE_URL.to_string(),
            edge_sync_token: String::new(),
            client_id: generate_client_id(),
            listen_port: DEFAULT_LISTEN_PORT,
            local_api_key: None,
            routing_mode: RoutingMode::Auto,
            cache_enabled: true,
            cache_ttl_days: DEFAULT_CACHE_TTL_DAYS,
            autostart: false,
            sync_interval_secs: DEFAULT_SYNC_INTERVAL_SECS,
            show_tray_icon: default_show_tray_icon(),
            tray_icon_mode: default_tray_icon_mode(),
            custom_tray_icon_path: default_custom_tray_icon_path(),
        }
    }
}

impl fmt::Debug for LocalConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalConfig")
            .field("arm_base_url", &self.arm_base_url)
            .field("edge_sync_token", &redact(&self.edge_sync_token))
            .field("client_id", &self.client_id)
            .field("listen_port", &self.listen_port)
            .field("local_api_key", &self.local_api_key.as_deref().map(redact))
            .field("routing_mode", &self.routing_mode)
            .field("cache_enabled", &self.cache_enabled)
            .field("cache_ttl_days", &self.cache_ttl_days)
            .field("autostart", &self.autostart)
            .field("sync_interval_secs", &self.sync_interval_secs)
            .field("show_tray_icon", &self.show_tray_icon)
            .field("tray_icon_mode", &self.tray_icon_mode)
            .field("custom_tray_icon_path", &self.custom_tray_icon_path)
            .finish()
    }
}

/// Chosen look of the system tray / menu bar icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TrayIconMode {
    /// Dedicated monochrome icon: template image on macOS, light glyph on
    /// Windows/Linux so it stays crisp on a dark taskbar.
    #[default]
    Template,
    /// Monochrome dark glyph for light taskbars (never a template image).
    Dark,
    /// The full-color application icon.
    App,
    /// A user-supplied local PNG/ICO file.
    Custom,
}

impl TrayIconMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Template => "template",
            Self::Dark => "dark",
            Self::App => "app",
            Self::Custom => "custom",
        }
    }
}

impl fmt::Display for TrayIconMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

fn default_show_tray_icon() -> bool {
    true
}

fn default_tray_icon_mode() -> TrayIconMode {
    TrayIconMode::Template
}

fn default_custom_tray_icon_path() -> String {
    String::new()
}

fn redact(value: &str) -> &'static str {
    if value.is_empty() {
        ""
    } else {
        "********"
    }
}

pub fn generate_client_id() -> String {
    let simple = Uuid::new_v4().simple().to_string();
    format!("desktop-{}", &simple[..8])
}

impl LocalConfig {
    /// Trim/repair values and validate invariants. Missing `client_id` becomes a
    /// generated stable id (callers persist it after this returns).
    pub fn normalized(mut self) -> Result<Self, ConfigError> {
        self.arm_base_url = self.arm_base_url.trim().trim_end_matches('/').to_string();
        self.edge_sync_token = self.edge_sync_token.trim().to_string();
        self.client_id = self.client_id.trim().to_string();
        if self.client_id.is_empty() {
            self.client_id = generate_client_id();
        }
        self.local_api_key = self
            .local_api_key
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        self.custom_tray_icon_path = self.custom_tray_icon_path.trim().to_string();
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.listen_port == 0 {
            return Err(ConfigError::Invalid(
                "listen_port must be between 1 and 65535".to_string(),
            ));
        }
        if !is_valid_client_id(&self.client_id) {
            return Err(ConfigError::Invalid(
                "client_id must match [A-Za-z0-9._:-]{1,64}".to_string(),
            ));
        }
        if self.sync_interval_secs == 0 {
            return Err(ConfigError::Invalid(
                "sync_interval_secs must be at least 1 second".to_string(),
            ));
        }
        if self.cache_ttl_days == 0 || self.cache_ttl_days > 3650 {
            return Err(ConfigError::Invalid(
                "cache_ttl_days must be between 1 and 3650".to_string(),
            ));
        }
        if self.show_tray_icon && self.tray_icon_mode == TrayIconMode::Custom {
            if self.custom_tray_icon_path.trim().is_empty() {
                return Err(ConfigError::Invalid(
                    "custom_tray_icon_path must be set when tray_icon_mode is 'custom'".to_string(),
                ));
            }
            if self.custom_tray_icon_path.contains('\0') {
                return Err(ConfigError::Invalid(
                    "custom_tray_icon_path must not contain NUL bytes".to_string(),
                ));
            }
        }
        if !self.arm_base_url.is_empty() {
            let url = Url::parse(&self.arm_base_url).map_err(|error| {
                ConfigError::Invalid(format!("arm_base_url is not a valid URL: {error}"))
            })?;
            if url.scheme() != "https" && url.scheme() != "http" {
                return Err(ConfigError::Invalid(
                    "arm_base_url must use http or https".to_string(),
                ));
            }
            let host = url
                .host_str()
                .filter(|host| !host.is_empty())
                .ok_or_else(|| {
                    ConfigError::Invalid("arm_base_url must include a host".to_string())
                })?;
            // Plaintext transport is only acceptable for a strictly loopback
            // endpoint (local development). Remote endpoints must use TLS so
            // the edge sync token and usage payloads are never sent in clear.
            if url.scheme() == "http" && !is_loopback_host(host) {
                return Err(ConfigError::Invalid(
                    "arm_base_url must use https:// for non-loopback hosts".to_string(),
                ));
            }
            if url.query().is_some() || url.fragment().is_some() {
                return Err(ConfigError::Invalid(
                    "arm_base_url must not contain a query or fragment".to_string(),
                ));
            }
            if !url.username().is_empty() || url.password().is_some() {
                return Err(ConfigError::Invalid(
                    "arm_base_url must not contain embedded credentials".to_string(),
                ));
            }
        }
        Ok(())
    }

    pub fn sync_endpoint(&self) -> Option<String> {
        if self.arm_base_url.is_empty() || self.edge_sync_token.is_empty() {
            None
        } else {
            Some(self.arm_base_url.trim_end_matches('/').to_string())
        }
    }
}

pub fn is_valid_client_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
}

/// `true` for `localhost` and any loopback IP literal (`127.0.0.0/8`, `::1`).
/// The URL host may arrive bracketed for IPv6 (`[::1]`), so strip brackets
/// before parsing the address.
pub fn is_loopback_host(host: &str) -> bool {
    let host = host.trim();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let address = host.trim_start_matches('[').trim_end_matches(']');
    address
        .parse::<std::net::IpAddr>()
        .map(|address| address.is_loopback())
        .unwrap_or(false)
}

#[derive(Debug, Clone)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        Self {
            path: data_dir.as_ref().join("config.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load an existing config, or create and persist defaults on first run.
    pub fn load_or_create(&self) -> Result<LocalConfig, ConfigError> {
        if self.path.exists() {
            let raw = fs::read_to_string(&self.path)?;
            let config: LocalConfig = serde_json::from_str(&raw)?;
            let original_client_id = config.client_id.clone();
            let normalized = config.normalized()?;
            // Repair older configs that lacked a stable client id.
            if normalized.client_id != original_client_id {
                self.save(&normalized)?;
            }
            Ok(normalized)
        } else {
            let config = LocalConfig::default().normalized()?;
            self.save(&config)?;
            Ok(config)
        }
    }

    pub fn save(&self, config: &LocalConfig) -> Result<(), ConfigError> {
        config.validate()?;
        let parent = self
            .path
            .parent()
            .ok_or_else(|| ConfigError::Invalid("config path has no parent".to_string()))?;
        create_private_dir(parent)?;
        let bytes = serde_json::to_vec_pretty(config)?;
        write_atomic_private(&self.path, &bytes)?;
        Ok(())
    }
}

pub fn create_private_dir(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(path)?.permissions();
        permissions.set_mode(0o700);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("config.json");
    let temp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&temp, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    if path.exists() {
        // Windows rename does not replace an existing file.
        let _ = fs::remove_file(path);
    }
    fs::rename(&temp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_plan() {
        let config = LocalConfig::default();
        assert_eq!(config.listen_port, 19009);
        assert_eq!(config.sync_interval_secs, 60);
        assert_eq!(config.cache_ttl_days, 14);
        assert!(config.cache_enabled);
        assert!(!config.autostart);
        assert_eq!(config.routing_mode, RoutingMode::Auto);
        assert!(config.show_tray_icon);
        assert_eq!(config.tray_icon_mode, TrayIconMode::Template);
        assert!(config.custom_tray_icon_path.is_empty());
        assert!(config.client_id.starts_with("desktop-"));
        assert_eq!(config.client_id.len(), "desktop-".len() + 8);
        assert!(is_valid_client_id(&config.client_id));
    }

    #[test]
    fn tray_icon_mode_serializes_lowercase() {
        assert_eq!(
            serde_json::to_string(&TrayIconMode::Template).unwrap(),
            "\"template\""
        );
        assert_eq!(
            serde_json::to_string(&TrayIconMode::Dark).unwrap(),
            "\"dark\""
        );
        assert_eq!(
            serde_json::to_string(&TrayIconMode::App).unwrap(),
            "\"app\""
        );
        assert_eq!(
            serde_json::to_string(&TrayIconMode::Custom).unwrap(),
            "\"custom\""
        );
        assert_eq!(TrayIconMode::default(), TrayIconMode::Template);
    }

    #[test]
    fn legacy_config_without_tray_fields_deserializes_with_defaults() {
        // Config written by a release that predates the tray settings.
        let legacy = r#"{
            "arm_base_url": "https://sync.example.com/translate-api",
            "edge_sync_token": "tr-sync-legacy-token",
            "client_id": "desktop-12345678",
            "listen_port": 19009,
            "local_api_key": null,
            "routing_mode": "auto",
            "cache_enabled": true,
            "cache_ttl_days": 14,
            "autostart": false,
            "sync_interval_secs": 60
        }"#;
        let config: LocalConfig = serde_json::from_str(legacy).unwrap();
        assert!(config.show_tray_icon);
        assert_eq!(config.tray_icon_mode, TrayIconMode::Template);
        assert!(config.custom_tray_icon_path.is_empty());
        assert!(config.validate().is_ok());
        assert_eq!(config.client_id, "desktop-12345678");
        assert_eq!(config.listen_port, 19009);
    }

    #[test]
    fn custom_tray_icon_requires_path_only_when_visible() {
        let missing = LocalConfig {
            tray_icon_mode: TrayIconMode::Custom,
            ..LocalConfig::default()
        };
        assert!(missing.validate().is_err());

        let blank = LocalConfig {
            tray_icon_mode: TrayIconMode::Custom,
            custom_tray_icon_path: "   ".to_string(),
            ..LocalConfig::default()
        };
        assert!(blank.validate().is_err());

        let nul = LocalConfig {
            tray_icon_mode: TrayIconMode::Custom,
            custom_tray_icon_path: "/tmp/icon\0.png".to_string(),
            ..LocalConfig::default()
        };
        assert!(nul.validate().is_err());

        let ok = LocalConfig {
            tray_icon_mode: TrayIconMode::Custom,
            custom_tray_icon_path: " /tmp/icon.png ".to_string(),
            ..LocalConfig::default()
        }
        .normalized()
        .unwrap();
        assert_eq!(ok.custom_tray_icon_path, "/tmp/icon.png");

        // Hiding the tray makes a stale custom path irrelevant.
        let hidden = LocalConfig {
            show_tray_icon: false,
            tray_icon_mode: TrayIconMode::Custom,
            ..LocalConfig::default()
        };
        assert!(hidden.validate().is_ok());

        for mode in [
            TrayIconMode::Template,
            TrayIconMode::Dark,
            TrayIconMode::App,
        ] {
            let config = LocalConfig {
                tray_icon_mode: mode,
                ..LocalConfig::default()
            };
            assert!(
                config.validate().is_ok(),
                "mode {mode} should not need a path"
            );
        }
    }

    #[test]
    fn save_load_roundtrip_and_stable_client_id() {
        let dir = tempfile::tempdir().unwrap();
        let store = ConfigStore::new(dir.path());
        let first = store.load_or_create().unwrap();
        let second = store.load_or_create().unwrap();
        assert_eq!(first.client_id, second.client_id);
        assert_eq!(store.path(), dir.path().join("config.json"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(store.path()).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn debug_redacts_secrets() {
        let config = LocalConfig {
            edge_sync_token: "tr-sync-super-secret".to_string(),
            local_api_key: Some("sk-local-secret".to_string()),
            ..LocalConfig::default()
        };
        let rendered = format!("{config:?}");
        assert!(!rendered.contains("tr-sync-super-secret"));
        assert!(!rendered.contains("sk-local-secret"));
    }

    #[test]
    fn validation_rejects_invalid_values() {
        let config = LocalConfig {
            listen_port: 0,
            ..LocalConfig::default()
        };
        assert!(config.validate().is_err());

        let config = LocalConfig {
            arm_base_url: "ftp://example.test".to_string(),
            ..LocalConfig::default()
        };
        assert!(config.validate().is_err());

        let config = LocalConfig {
            client_id: "bad id".to_string(),
            ..LocalConfig::default()
        };
        assert!(config.validate().is_err());

        let config = LocalConfig {
            sync_interval_secs: 0,
            ..LocalConfig::default()
        };
        assert!(config.validate().is_err());
    }

    #[test]
    fn normalized_trims_urls_and_empty_keys() {
        let config = LocalConfig {
            arm_base_url: " https://example.test/api/ ".to_string(),
            edge_sync_token: " token ".to_string(),
            local_api_key: Some("  ".to_string()),
            ..LocalConfig::default()
        }
        .normalized()
        .unwrap();
        assert_eq!(config.arm_base_url, "https://example.test/api");
        assert_eq!(config.edge_sync_token, "token");
        assert_eq!(config.local_api_key, None);
        assert_eq!(
            config.sync_endpoint().as_deref(),
            Some("https://example.test/api")
        );
    }

    #[test]
    fn remote_plaintext_http_is_rejected_but_loopback_is_allowed() {
        for url in [
            "http://example.com",
            "http://example.com/translate-api",
            "http://192.168.1.20:19009",
            "http://10.0.0.2/translate-api",
        ] {
            let config = LocalConfig {
                arm_base_url: url.to_string(),
                ..LocalConfig::default()
            };
            assert!(
                config.validate().is_err(),
                "remote plaintext endpoint must be rejected: {url}"
            );
        }

        // URL-embedded credentials must never be accepted (and therefore
        // never echoed back through the settings view).
        let config = LocalConfig {
            arm_base_url: "https://user:pass@sync.example.com/translate-api".to_string(),
            ..LocalConfig::default()
        };
        assert!(config.validate().is_err());

        for url in [
            "https://sync.example.com/translate-api",
            "https://example.test/translate-api",
            "http://127.0.0.1:19009",
            "http://127.0.0.2:19009",
            "http://localhost:19009",
            "http://[::1]:19009",
        ] {
            let config = LocalConfig {
                arm_base_url: url.to_string(),
                ..LocalConfig::default()
            };
            assert!(
                config.validate().is_ok(),
                "endpoint should be accepted: {url}"
            );
        }

        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("example.com"));
        assert!(!is_loopback_host("192.168.1.20"));
    }
}
