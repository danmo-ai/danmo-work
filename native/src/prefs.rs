//! Persisted UI preferences (`~/.danmo-work/native-ui.json`).

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The colour-scheme preference: follow the OS, or pin light/dark.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ColorScheme {
    #[default]
    System,
    Light,
    Dark,
}

impl ColorScheme {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(name: &str) -> Self {
        match name {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

/// Reduce-motion preference: follow the OS, or force it on/off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReduceMotion {
    #[default]
    System,
    On,
    Off,
}

impl ReduceMotion {
    pub fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::On => "on",
            Self::Off => "off",
        }
    }

    pub fn parse(name: &str) -> Self {
        match name {
            "on" => Self::On,
            "off" => Self::Off,
            _ => Self::System,
        }
    }
}

/// The OS reduce-motion setting. egui does not expose it, so read the macOS
/// accessibility default once; elsewhere an explicit env flag counts.
pub fn system_reduce_motion() -> bool {
    use std::sync::OnceLock;
    static CACHE: OnceLock<bool> = OnceLock::new();
    *CACHE.get_or_init(detect_system_reduce_motion)
}

fn detect_system_reduce_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        let output = std::process::Command::new("defaults")
            .args(["read", "com.apple.universalaccess", "reduceMotion"])
            .output();
        if let Ok(output) = output {
            if output.status.success() {
                let value = String::from_utf8_lossy(&output.stdout);
                let value = value.trim();
                return value == "1" || value.eq_ignore_ascii_case("true");
            }
        }
        false
    }
    #[cfg(not(target_os = "macos"))]
    {
        matches!(
            std::env::var("DANMO_REDUCE_MOTION").ok().as_deref(),
            Some("1") | Some("true") | Some("yes")
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Prefs {
    #[serde(default)]
    pub rail_collapsed: bool,
    #[serde(default)]
    pub right_tab: usize,
    /// Panels open as tabs in the right column, in opening order.
    #[serde(default)]
    pub right_tabs: Vec<usize>,
    /// The right column is visible (3-column layout is the default).
    #[serde(default = "default_true")]
    pub panel_open: bool,
    /// Kept so older `native-ui.json` files still load. The board view is gone.
    #[serde(default, skip_serializing)]
    pub session_view: usize,
    #[serde(default)]
    pub fold_tools: bool,
    /// Shared danmo-ui JSON theme id and appearance.
    #[serde(default = "default_theme_id")]
    pub theme_id: String,
    /// How the appearance follows the OS: `system`, `light` or `dark`.
    /// Older builds wrote only `theme_dark`; `load` migrates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_scheme: Option<String>,
    /// Effective dark appearance at save time. Kept for older builds that
    /// still read this field; `theme_scheme` is authoritative.
    #[serde(default = "default_true")]
    pub theme_dark: bool,
    /// Dragged centre-column width shared by every right-panel tab.
    /// `None` uses the reading-column default (centre 764pt, right remainder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub centre_width: Option<f32>,
    /// Legacy per-tab widths, read only to migrate the active tab's value.
    /// Older absolute `right_widths` entries remain ignored.
    #[serde(default, skip_serializing)]
    pub centre_widths: HashMap<usize, f32>,
    /// Whole-app zoom, in percent.
    #[serde(default = "default_zoom")]
    pub zoom_percent: u32,
    #[serde(default)]
    pub reduce_motion: ReduceMotion,
    /// Show the window material behind the left rail when the platform has one.
    #[serde(default = "default_true")]
    pub sidebar_material: bool,
}

fn default_theme_id() -> String {
    "system-blue".to_owned()
}

fn default_true() -> bool {
    true
}

fn default_zoom() -> u32 {
    100
}

impl Default for Prefs {
    /// Fresh installs start in the 3-column layout with only Plan open.
    fn default() -> Self {
        Self {
            rail_collapsed: false,
            right_tab: 0,
            right_tabs: vec![0],
            panel_open: true,
            session_view: 0,
            fold_tools: false,
            theme_id: default_theme_id(),
            theme_scheme: Some("system".to_owned()),
            theme_dark: true,
            centre_width: None,
            centre_widths: HashMap::new(),
            zoom_percent: 100,
            reduce_motion: ReduceMotion::System,
            sidebar_material: true,
        }
    }
}

pub fn path() -> PathBuf {
    let home = std::env::var("WORK_HOME")
        .unwrap_or_else(|_| format!("{}/.danmo-work", std::env::var("HOME").unwrap_or_default()));
    PathBuf::from(home).join("native-ui.json")
}

pub fn load() -> Prefs {
    if std::env::var("DQ_NATIVE_NO_PREFS").is_ok() {
        return Prefs::default();
    }
    let prefs: Prefs = std::fs::read_to_string(path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    migrate_scheme(prefs)
}

/// Pre-scheme files: preserve the pinned appearance they had.
fn migrate_scheme(mut prefs: Prefs) -> Prefs {
    if prefs.theme_scheme.is_none() {
        prefs.theme_scheme = Some(if prefs.theme_dark { "dark" } else { "light" }.to_owned());
    }
    prefs
}

pub fn save(prefs: &Prefs) {
    if std::env::var("DQ_NATIVE_NO_PREFS").is_ok() {
        return;
    }
    let path = path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(text) = serde_json::to_string_pretty(prefs) {
        let _ = std::fs::write(path, text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_theme_dark_becomes_a_pinned_scheme() {
        let old: Prefs = serde_json::from_str(r#"{"theme_dark":false}"#).unwrap();
        assert_eq!(migrate_scheme(old).theme_scheme.as_deref(), Some("light"));

        let old: Prefs = serde_json::from_str(r#"{"theme_dark":true}"#).unwrap();
        assert_eq!(migrate_scheme(old).theme_scheme.as_deref(), Some("dark"));
    }

    #[test]
    fn fresh_prefs_follow_the_system() {
        assert_eq!(Prefs::default().theme_scheme.as_deref(), Some("system"));
    }

    #[test]
    fn legacy_right_widths_are_ignored() {
        let old: Prefs = serde_json::from_str(r#"{"right_widths":{"1":859.625}}"#).unwrap();
        assert!(old.centre_widths.is_empty());
    }

    #[test]
    fn shared_centre_width_loads_and_legacy_map_stays_deserializable() {
        let current: Prefs = serde_json::from_str(r#"{"centre_width":640.0}"#).unwrap();
        assert_eq!(current.centre_width, Some(640.0));
        let legacy: Prefs = serde_json::from_str(r#"{"centre_widths":{"1":628.0}}"#).unwrap();
        assert_eq!(legacy.centre_width, None);
        assert_eq!(legacy.centre_widths.get(&1), Some(&628.0));
    }

    #[test]
    fn missing_sidebar_material_defaults_on() {
        let old: Prefs = serde_json::from_str(r#"{"theme_dark":true}"#).unwrap();
        assert!(old.sidebar_material);
        assert!(Prefs::default().sidebar_material);
    }
}
