//! Podešavanja aplikacije — ~/.config/recast/settings.toml (serde + toml, ne GSettings).
//!
//! Kao u mkv-processor-u (`settings::get()` / `update()`): fajl se čita jednom i drži
//! u memoriji; svaka izmena odmah ide na disk (tmp fajl + rename). Auto pravila
//! (`encode::rules`) čitaju odavde pri svakom razrešavanju — Preferences važe odmah,
//! i za poslove u redu čije su vrednosti Auto.

use std::{
    fs,
    path::PathBuf,
    sync::{Mutex, OnceLock},
};

use gtk::glib;
use serde::{Deserialize, Serialize};

use crate::{catalog, encode::EncoderKind};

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
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    // ---- General
    pub color_scheme: ColorScheme,
    /// Files tab pri pokretanju kreće od `start_folder` (inače od poslednjeg foldera).
    pub use_start_folder: bool,
    pub start_folder: Option<PathBuf>,

    // ---- Processing
    /// Podrazumevani enkoder (Auto u kartici Video).
    pub encoder: EncoderKind,

    // ---- Streams: automatski izbor traka (Auto u kartici Tracks)
    /// Audio traka označena kao default u izvoru se uvek zadržava.
    pub auto_select_default_audio: bool,
    /// Trake čiji naslov pominje komentar se ne biraju po jeziku.
    pub auto_select_skip_commentary: bool,
    /// BCP 47; prazno = ne biraj po jeziku.
    pub auto_select_audio_languages: Vec<String>,
    pub auto_select_subtitle_languages: Vec<String>,
    /// Naslov video trake se briše u izlazu.
    pub clear_video_track_name: bool,
    /// Prva zadržana audio traka postaje default kad nijedna nije.
    pub fallback_default_audio: bool,

    // ---- Languages: ponuda u meniju Language (kartica Tracks), ovim redom.
    pub languages: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        let to_vec = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Self {
            color_scheme: ColorScheme::Auto,
            use_start_folder: false,
            start_folder: None,
            encoder: EncoderKind::SvtAv1,
            auto_select_default_audio: true,
            auto_select_skip_commentary: true,
            auto_select_audio_languages: to_vec(&["en"]),
            auto_select_subtitle_languages: to_vec(&["sr", "hr", "en"]),
            clear_video_track_name: true,
            fallback_default_audio: true,
            languages: to_vec(catalog::DEFAULT_LANGUAGES),
        }
    }
}

impl Settings {
    /// Popravi nevalidne vrednosti (ručno menjan fajl): jezici normalizovani, bez duplikata.
    fn sanitize(&mut self) {
        let fix = |list: &mut Vec<String>| {
            let mut out: Vec<String> = Vec::new();
            for code in list.iter() {
                // „srp“ → „sr“; nepoznat validan tag ostaje kakav jeste.
                let tag = catalog::normalize_language(code).unwrap_or_else(|| code.trim().to_string());
                if !tag.is_empty() && !out.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
                    out.push(tag);
                }
            }
            *list = out;
        };
        fix(&mut self.languages);
        if self.languages.is_empty() {
            self.languages = catalog::DEFAULT_LANGUAGES.iter().map(|s| s.to_string()).collect();
        }
        // Liste za automatski izbor smeju da budu prazne.
        fix(&mut self.auto_select_audio_languages);
        fix(&mut self.auto_select_subtitle_languages);
    }

    /// Folder u kom Files tab kreće (izabran folder, ako je tako podešeno i postoji).
    pub fn startup_folder(&self) -> Option<PathBuf> {
        self.use_start_folder.then(|| self.start_folder.clone()).flatten().filter(|p| p.is_dir())
    }
}

// ---------------------------------------------------------------- globalno stanje

static STORE: OnceLock<Mutex<Settings>> = OnceLock::new();

fn store() -> &'static Mutex<Settings> {
    STORE.get_or_init(|| Mutex::new(load_from_disk()))
}

/// Snimak trenutnih podešavanja.
pub fn get() -> Settings {
    store().lock().map(|s| s.clone()).unwrap_or_default()
}

/// Izmeni podešavanja i odmah snimi.
pub fn update(f: impl FnOnce(&mut Settings)) {
    if let Ok(mut s) = store().lock() {
        f(&mut s);
        s.sanitize();
        save_to_disk(&s);
    }
}

/// ~/.config/recast (settings.toml, bookmarks.json).
pub fn config_dir() -> PathBuf {
    glib::user_config_dir().join("recast")
}

fn file() -> PathBuf {
    config_dir().join("settings.toml")
}

/// Testovi ne čitaju korisnikov fajl — rade sa podrazumevanim pravilima.
#[cfg(test)]
fn load_from_disk() -> Settings {
    Settings::default()
}

#[cfg(not(test))]
fn load_from_disk() -> Settings {
    let path = file();
    let Ok(text) = fs::read_to_string(&path) else { return Settings::default() };
    match toml::from_str::<Settings>(&text) {
        Ok(mut s) => {
            s.sanitize();
            s
        }
        Err(e) => {
            // Ne gazi pokvaren fajl — kopija, da se podešavanja ne izgube.
            let _ = fs::copy(&path, path.with_extension("toml.broken"));
            eprintln!("settings.toml: {e} — using defaults (copy in settings.toml.broken)");
            Settings::default()
        }
    }
}

fn save_to_disk(s: &Settings) {
    if cfg!(test) {
        return;
    }
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let Ok(text) = toml::to_string_pretty(s) else { return };
    let tmp = path.with_extension("toml.tmp");
    if fs::write(&tmp, text).and_then(|_| fs::rename(&tmp, &path)).is_err() {
        eprintln!("Could not save {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_file_stays_valid() {
        let s: Settings = toml::from_str("color_scheme = \"dark\"\n").unwrap();
        assert_eq!(s.color_scheme, ColorScheme::Dark);
        assert_eq!(s.encoder, EncoderKind::SvtAv1);
        assert_eq!(s.auto_select_audio_languages, vec!["en"]);
    }

    #[test]
    fn sanitize_normalizes() {
        let mut s = Settings {
            languages: vec!["srp".into(), "sr".into(), "eng".into()],
            auto_select_subtitle_languages: vec![],
            ..Default::default()
        };
        s.sanitize();
        assert_eq!(s.languages, vec!["sr", "en"]);
        assert!(s.auto_select_subtitle_languages.is_empty());
        let round: Settings = toml::from_str(&toml::to_string_pretty(&Settings::default()).unwrap()).unwrap();
        assert_eq!(round.encoder, EncoderKind::SvtAv1);
    }
}
