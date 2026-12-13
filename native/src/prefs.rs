//! Persisted UI preferences (`~/.danmo-work/native-ui.json`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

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
    #[serde(default)]
    pub session_view: usize,
    #[serde(default)]
    pub fold_tools: bool,
    /// Shared danmo-ui JSON theme id and appearance.
    #[serde(default = "default_theme_id")]
    pub theme_id: String,
    #[serde(default = "default_true")]
    pub theme_dark: bool,
}

fn default_theme_id() -> String {
    danmo_ui::DEFAULT_THEME.to_owned()
}

fn default_true() -> bool {
    true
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
            theme_dark: true,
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
    std::fs::read_to_string(path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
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
