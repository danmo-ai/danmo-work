//! Persisted UI preferences (`~/.danmo-work/native-ui.json`).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Prefs {
    #[serde(default)]
    pub rail_collapsed: bool,
    #[serde(default)]
    pub right_tab: usize,
    #[serde(default)]
    pub drawer_open: bool,
    #[serde(default)]
    pub session_view: usize,
    #[serde(default)]
    pub fold_tools: bool,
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
