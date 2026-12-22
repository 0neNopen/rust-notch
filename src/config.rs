use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const MIN_SCALE: f32 = 0.85;
pub const MAX_SCALE: f32 = 1.5;
pub const MIN_OPACITY: f32 = 0.5;
pub const MAX_OPACITY: f32 = 1.0;

const DEFAULT_CONFIG_TOML: &str = r#"# rust-notch configuration
# Edit this file to customize behavior. Restart rust-notch to apply changes.
# If this file contains invalid TOML, defaults are used without overwriting it.

# UI scale factor (clamped to 0.85..=1.5)
scale = 1.0

# Delay before expanding on hover, in milliseconds
hover_delay_ms = 120

# Delay before collapsing after pointer leaves, in milliseconds
collapse_delay_ms = 250

# Automatically hide the notch when a fullscreen app covers the primary monitor
hide_in_fullscreen = true

# Background opacity (clamped to 0.5..=1.0)
opacity = 1.0

# Default tab shown when expanding ("shelf", "music", or "stats")
default_tab = "shelf"

# Enable verbose diagnostic logging
debug_log = false
"#;

/// User-editable application configuration loaded from `config.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub scale: f32,
    pub hover_delay_ms: u64,
    pub collapse_delay_ms: u64,
    pub hide_in_fullscreen: bool,
    pub opacity: f32,
    pub default_tab: String,
    pub debug_log: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            scale: 1.0,
            hover_delay_ms: 120,
            collapse_delay_ms: 250,
            hide_in_fullscreen: true,
            opacity: 1.0,
            default_tab: "shelf".to_string(),
            debug_log: false,
        }
    }
}

impl AppConfig {
    fn normalized(mut self) -> Self {
        self.scale = clamp_or_default(self.scale, MIN_SCALE, MAX_SCALE, 1.0);
        self.opacity = clamp_or_default(self.opacity, MIN_OPACITY, MAX_OPACITY, 1.0);
        self
    }
}

/// Result of loading `config.toml`, including any non-fatal read or parse warning.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigLoadOutcome {
    pub config: AppConfig,
    pub parse_warning: Option<String>,
}

/// Returns the default per-user configuration and state directory (`%APPDATA%\rust-notch`).
pub fn default_app_data_dir() -> PathBuf {
    if let Some(app_data) = std::env::var_os("APPDATA") {
        return PathBuf::from(app_data).join("rust-notch");
    }
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile)
            .join("AppData")
            .join("Roaming")
            .join("rust-notch");
    }
    PathBuf::from("rust-notch")
}

/// Loads `AppConfig` from `path`, writing a commented default file if missing.
/// Never overwrites an existing unreadable or syntactically invalid file.
pub fn load_config_from_path(path: &Path) -> ConfigLoadOutcome {
    match fs::read_to_string(path) {
        Ok(contents) => match toml::from_str::<AppConfig>(&contents) {
            Ok(config) => ConfigLoadOutcome {
                config: config.normalized(),
                parse_warning: None,
            },
            Err(err) => ConfigLoadOutcome {
                config: AppConfig::default(),
                parse_warning: Some(format!("Failed to parse config {}: {err}", path.display())),
            },
        },
        Err(err) if err.kind() == ErrorKind::NotFound => {
            if let Err(write_err) = write_default_config(path) {
                tracing::warn!(
                    path = %path.display(),
                    error = %write_err,
                    "failed to write default config file"
                );
            }
            ConfigLoadOutcome {
                config: AppConfig::default(),
                parse_warning: None,
            }
        }
        Err(err) => ConfigLoadOutcome {
            config: AppConfig::default(),
            parse_warning: Some(format!("Failed to read config {}: {err}", path.display())),
        },
    }
}

fn clamp_or_default(value: f32, min: f32, max: f32, default: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

fn write_default_config(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    fs::write(path, DEFAULT_CONFIG_TOML)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_config_writes_default_and_returns_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let out = load_config_from_path(&path);
        assert!(out.parse_warning.is_none());
        assert_eq!(out.config.hover_delay_ms, 120);
        assert_eq!(out.config.collapse_delay_ms, 250);
        assert!(out.config.hide_in_fullscreen);
        assert!(path.exists());
    }

    #[test]
    fn corrupted_config_falls_back_without_overwriting_user_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let broken = "# user comment\nhover_delay_ms = [invalid\n";
        std::fs::write(&path, broken).unwrap();

        let out = load_config_from_path(&path);
        assert!(out.parse_warning.is_some());
        assert_eq!(out.config.hover_delay_ms, 120);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn out_of_range_scale_and_opacity_are_clamped() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "scale = 9.0\nopacity = -1.0\n").unwrap();
        let out = load_config_from_path(&path);
        assert!((out.config.scale - 1.5).abs() < f32::EPSILON);
        assert!((out.config.opacity - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn written_default_config_reloads_cleanly() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let first = load_config_from_path(&path);
        let second = load_config_from_path(&path);
        assert!(first.parse_warning.is_none());
        assert!(second.parse_warning.is_none());
        assert_eq!(first.config, second.config);
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains('#'));
    }

    #[test]
    fn non_finite_values_fall_back_to_defaults_and_partial_keeps_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "scale = nan\nopacity = inf\nhover_delay_ms = 200\n").unwrap();
        let out = load_config_from_path(&path);
        assert!(out.parse_warning.is_none());
        assert!((out.config.scale - 1.0).abs() < f32::EPSILON);
        assert!((out.config.opacity - 1.0).abs() < f32::EPSILON);
        assert_eq!(out.config.hover_delay_ms, 200);
        assert_eq!(out.config.collapse_delay_ms, 250);
        assert_eq!(out.config.default_tab, "shelf");
        assert!(out.config.hide_in_fullscreen);
        assert!(!out.config.debug_log);
    }
}
