//! Podešavanja aplikacije — ~/.config/recast/settings.toml (serde + toml, ne GSettings).

use std::{fs, path::PathBuf};

use gtk::glib;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    Light,
    #[default]
    Auto,
    Dark,
}

impl ColorScheme {
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Auto => "auto",
            Self::Dark => "dark",
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::Auto,
        }
    }

    pub fn apply(self) {
        adw::StyleManager::default().set_color_scheme(match self {
            Self::Light => adw::ColorScheme::ForceLight,
            Self::Auto => adw::ColorScheme::Default,
            Self::Dark => adw::ColorScheme::ForceDark,
        });
    }
}

/// Nepoznata/nedostajuća polja dobijaju podrazumevanu vrednost, pa stari fajl ostaje validan.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub color_scheme: ColorScheme,
}

/// ~/.config/recast (settings.toml, bookmarks.json).
pub fn config_dir() -> PathBuf {
    glib::user_config_dir().join("recast")
}

fn file() -> PathBuf {
    config_dir().join("settings.toml")
}

pub fn load() -> Settings {
    fs::read_to_string(file()).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

pub fn save(settings: &Settings) {
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(text) = toml::to_string_pretty(settings) {
        let _ = fs::write(path, text);
    }
}
