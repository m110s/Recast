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

/// Prioritet enkoda prema ostalim programima (Preferences › General › Performance;
/// korisnik 2026-11-29: „neka radi pola sata duže, ali da može da se radi na kompu“).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EncodePriority {
    Normal,
    /// `nice` 10 + niži prioritet diska: drugi programi imaju prednost, enkod uzima ostatak.
    #[default]
    Low,
    /// `nice` 19 + disk samo kad je slobodan.
    Lowest,
}

impl EncodePriority {
    pub const ALL: [Self; 3] = [Self::Normal, Self::Low, Self::Lowest];

    pub fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Low => "Low (recommended)",
            Self::Lowest => "Lowest",
        }
    }

    /// `nice` vrednost procesa.
    pub fn nice(self) -> i32 {
        match self {
            Self::Normal => 0,
            Self::Low => 10,
            Self::Lowest => 19,
        }
    }

    /// I/O prioritet (`ioprio`): klasa (2 = best-effort, 3 = idle) i nivo (0–7).
    pub fn io(self) -> (i32, i32) {
        match self {
            Self::Normal => (2, 4),
            Self::Low => (2, 7),
            Self::Lowest => (3, 0),
        }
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
    /// Dodavanje foldera preskače naše izlaze pored izvora (ime sa potpisom `{tag}` uz
    /// izvor istog naslova / godine / epizode — `naming::looks_like_output`).
    pub skip_encoded_outputs: bool,
    /// Output (iz mkv-processor-a): izlaz u folderu izvora ili u izabranom folderu.
    pub output_custom: bool,
    pub output_folder: Option<PathBuf>,
    /// Ime izlaza bez „.mkv“ — polja u `encode::plan::NameParts` (`{title}`, `{year}`,
    /// `{episode}`, `{res}`, `{hdr}`, `{codec}`, `{audio}`, `{tag}`, `{name}`, `{n}`).
    pub output_name_pattern: String,
    /// `{tag}` u imenu izlaza (potpis na kraju; prazno = bez njega).
    pub output_name_tag: String,
    /// Prioritet enkoda (glavni ffmpeg i DV lanac); analiza nikad nije iznad njega.
    pub encode_priority: EncodePriority,
    /// „Open in Player“ u Overview-u (System Default = plejer iz sistema, npr. MPVg).
    pub player: crate::player::Player,
    /// Verzija fajla podešavanja (migracije). Fajl bez nje = 0.
    #[serde(default)]
    pub version: u32,

    // ---- Processing
    /// Podrazumevani enkoder (Auto u kartici Video).
    pub encoder: EncoderKind,
    /// Engine „Auto“ (korisnik 2026-11-28): GPU za čist izvor, SVT-AV1 za zrnast izvor,
    /// Dolby Vision ili kad GPU nije dostupan (`rules::auto_encoder`). `encoder` se tada ne
    /// koristi.
    pub encoder_auto: bool,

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
    /// Jedna audio traka po jeziku — najbolja iz izvora (TrueHD Atmos > TrueHD / DTS-HD MA
    /// > … > AC-3), ostale istog jezika se izbacuju (korisnik 2026-11-28).
    pub one_audio_per_language: bool,
    /// Atmos trake (TrueHD / E-AC-3 JOC) se pretvaraju u Opus (gube objekte) umesto kopije.
    pub atmos_to_opus: bool,
    /// Poglavlja izvora se prenose (red Chapters u kartici Tracks je uključen).
    pub keep_chapters: bool,
    /// Izvor bez poglavlja: napravi ih na svakih N minuta (0 = ne pravi).
    pub create_chapters_minutes: u32,

    // ---- Languages: ponuda u meniju Language (kartica Tracks), ovim redom.
    pub languages: Vec<String>,

    // ---- Processing › Quality (tabele na kraju — TOML traži vrednosti pre tabela)
    /// Cilj pune analize (CRF pretraga).
    pub target_vmaf: f64,
    /// CRF za HDR (PQ / HLG) izvor bilo koje rezolucije. VMAF na PQ slici ne vidi
    /// banding (RoP 2026-11-27), pa se HDR ne traži punom analizom.
    pub svt_av1_hdr_crf: u8,
    pub x265_hdr_crf: u8,
    /// VAAPI (GPU) AV1: QP (qindex 0–255) za HDR.
    pub vaapi_hdr_qp: u8,

    // ---- Processing › Encoder Parameters
    /// SVT-AV1 Variance Boost: bolji blokovi niskog kontrasta (banding u prelazima,
    /// magla, tamne scene). RoP 4K HDR, CRF 23: ~1.7× veličina, +15% vremena.
    pub variance_boost: bool,
    pub variance_boost_strength: u8,
    pub variance_octile: u8,
    /// Dodatni parametri enkodera (`key=value:key=value`), na kraj `-svtav1-params` /
    /// `-x265-params`.
    pub svt_av1_extra: String,
    pub x265_extra: String,
    /// CRF bez pune analize, po rezoluciji.
    pub svt_av1_crf: CrfTiers,
    pub x265_crf: CrfTiers,
    /// VAAPI (GPU) AV1: QP po rezoluciji.
    pub vaapi_qp: CrfTiers,
}

/// CRF po visini slike: SD (≤ 720), HD (≤ 1200), UHD (veće).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrfTiers {
    pub sd: u8,
    pub hd: u8,
    pub uhd: u8,
}

impl CrfTiers {
    pub fn for_height(&self, height: u32) -> u8 {
        match height {
            0..=720 => self.sd,
            721..=1200 => self.hd,
            _ => self.uhd,
        }
    }
}

/// Opseg ciljnog VMAF-a u Preferences.
pub const VMAF_RANGE: (f64, f64) = (90.0, 99.0);

impl Default for Settings {
    fn default() -> Self {
        let to_vec = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        Self {
            color_scheme: ColorScheme::Auto,
            use_start_folder: false,
            start_folder: None,
            skip_encoded_outputs: true,
            output_custom: false,
            output_folder: None,
            output_name_pattern: DEFAULT_OUTPUT_NAME_PATTERN.to_string(),
            output_name_tag: DEFAULT_OUTPUT_NAME_TAG.to_string(),
            encode_priority: EncodePriority::Low,
            player: crate::player::Player::System,
            version: SETTINGS_VERSION,
            encoder: EncoderKind::SvtAv1,
            encoder_auto: false,
            auto_select_default_audio: true,
            auto_select_skip_commentary: true,
            auto_select_audio_languages: to_vec(&["en"]),
            auto_select_subtitle_languages: to_vec(&["sr", "hr", "en"]),
            clear_video_track_name: true,
            fallback_default_audio: true,
            one_audio_per_language: true,
            atmos_to_opus: false,
            keep_chapters: true,
            create_chapters_minutes: 0,
            languages: to_vec(catalog::DEFAULT_LANGUAGES),
            target_vmaf: DEFAULT_TARGET_VMAF,
            svt_av1_hdr_crf: DEFAULT_SVT_AV1_HDR_CRF,
            x265_hdr_crf: DEFAULT_X265_HDR_CRF,
            vaapi_hdr_qp: DEFAULT_VAAPI_HDR_QP,
            variance_boost: true,
            variance_boost_strength: DEFAULT_VB_STRENGTH,
            variance_octile: DEFAULT_VB_OCTILE,
            svt_av1_extra: String::new(),
            x265_extra: DEFAULT_X265_EXTRA.to_string(),
            svt_av1_crf: DEFAULT_SVT_AV1_CRF,
            x265_crf: DEFAULT_X265_CRF,
            vaapi_qp: DEFAULT_VAAPI_QP,
        }
    }
}

/// Korisnik 2026-11-28: očišćeno ime (+ godina, SxxEyy) i opis enkoda, tačke između;
/// isto ime → `_(2)`, `_(3)`… (`plan::render_name`).
pub const DEFAULT_OUTPUT_NAME_PATTERN: &str = "{title}.{year}.{episode}.{res}.{hdr}.{codec}.{audio}.{tag}";
/// Neutralan potpis za nove instalacije (korisnik 2026-12-01: Flatpak za drugare ne treba
/// da nosi njegov potpis); kod korisnika je `m110s` upisan u settings.toml i ostaje.
pub const DEFAULT_OUTPUT_NAME_TAG: &str = "MyEncode";
/// Ponuđeni razmaci napravljenih poglavlja (minuti); 0 = ne pravi.
pub const CHAPTER_INTERVALS: &[u32] = &[0, 5, 10, 15];
/// Šablon do 0.18 — fajl sa njim prelazi na novi podrazumevani (`migrate`).
const OLD_OUTPUT_NAME_PATTERN: &str = "{name}_({n})";
/// 1 = šablon imena sa poljima (0.19.0), 2 = SVT-AV1 SDR CRF 24 / 25 / 26 (0.25.17),
/// 3 = x265 `aq-mode=3` (0.25.18).
const SETTINGS_VERSION: u32 = 3;
/// x265: AQ sa pristrasnošću ka tamnim scenama — više bitova tamnim, ravnim površinama (banding),
/// ista uloga kao Variance Boost kod SVT-AV1. Korisnik 2026-12-01. Na HDR-u nije mereno okom.
pub const DEFAULT_X265_EXTRA: &str = "aq-mode=3";
pub const DEFAULT_TARGET_VMAF: f64 = 95.0;
/// Korisnik 2026-12-01: ručno radi SDR na CRF 24–25 (Sherlock 1080p BD), pa predlog prati
/// to — SD 24, HD 25, 4K 26 (do 0.25.16: 26 / 28 / 30). Veća slika podnosi viši CRF.
pub const DEFAULT_SVT_AV1_CRF: CrfTiers = CrfTiers { sd: 24, hd: 25, uhd: 26 };
/// Podrazumevano do 0.25.16 — fajl sa tim vrednostima prelazi na nove (`migrate`).
const OLD_SVT_AV1_CRF: CrfTiers = CrfTiers { sd: 26, hd: 28, uhd: 30 };
pub const DEFAULT_X265_CRF: CrfTiers = CrfTiers { sd: 20, hd: 21, uhd: 22 };
/// VAAPI AV1 (RX 9060 XT, 1080p SDR, 2026-11-28): QP 70 ≈ VMAF 97.7 ≈ SVT CRF 28 p5 + VB
/// pri sličnoj veličini. 4K: malo više (veća slika podnosi više).
pub const DEFAULT_VAAPI_QP: CrfTiers = CrfTiers { sd: 70, hd: 70, uhd: 80 };
/// HDR: korisnik okom (RoP E01 4K, 2026-11-28) — QP 50 bez vidljivog banding-a i artefakata,
/// video 3.11 GB (SVT CRF 23 + VB: 3.88 GB). Niži QP banding u mraku skoro ne smanjuje.
pub const DEFAULT_VAAPI_HDR_QP: u8 = 50;
/// RoP 4K HDR okom (2026-11-27): CRF 30 jasan banding, 23 + Variance Boost blizu originala.
pub const DEFAULT_SVT_AV1_HDR_CRF: u8 = 23;
/// x265 za HDR nije meren; nešto niže od SDR 4K (22).
pub const DEFAULT_X265_HDR_CRF: u8 = 20;
pub const DEFAULT_VB_STRENGTH: u8 = 2;
pub const DEFAULT_VB_OCTILE: u8 = 6;

impl Settings {
    /// Fajl starije verzije: podrazumevane vrednosti koje su se promenile. Ručno
    /// podešene vrednosti ostaju.
    fn migrate(&mut self) {
        if self.version < 1 && self.output_name_pattern == OLD_OUTPUT_NAME_PATTERN {
            self.output_name_pattern = DEFAULT_OUTPUT_NAME_PATTERN.to_string();
        }
        if self.version < 2 && self.svt_av1_crf == OLD_SVT_AV1_CRF {
            self.svt_av1_crf = DEFAULT_SVT_AV1_CRF;
        }
        // Do verzije 3 je prazno bilo podrazumevano.
        if self.version < 3 && self.x265_extra.is_empty() {
            self.x265_extra = DEFAULT_X265_EXTRA.to_string();
        }
        self.version = SETTINGS_VERSION;
    }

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
        // Kvalitet: u opsegu enkodera, VMAF u opsegu Preferences (korak 0.5).
        if !self.target_vmaf.is_finite() {
            self.target_vmaf = DEFAULT_TARGET_VMAF;
        }
        self.target_vmaf = ((self.target_vmaf * 2.0).round() / 2.0).clamp(VMAF_RANGE.0, VMAF_RANGE.1);
        for (tiers, hdr, max) in [
            (&mut self.svt_av1_crf, &mut self.svt_av1_hdr_crf, EncoderKind::SvtAv1.max_crf()),
            (&mut self.x265_crf, &mut self.x265_hdr_crf, EncoderKind::X265.max_crf()),
            (&mut self.vaapi_qp, &mut self.vaapi_hdr_qp, EncoderKind::VaapiAv1.max_crf()),
        ] {
            for v in [&mut tiers.sd, &mut tiers.hd, &mut tiers.uhd, hdr] {
                *v = (*v).clamp(1, max);
            }
        }
        self.variance_boost_strength = self.variance_boost_strength.clamp(1, 4);
        self.variance_octile = self.variance_octile.clamp(1, 8);
        self.svt_av1_extra = clean_params(&self.svt_av1_extra);
        self.x265_extra = clean_params(&self.x265_extra);
        self.output_name_pattern = sanitize_name_pattern(&self.output_name_pattern);
        self.output_name_tag = sanitize_name_tag(&self.output_name_tag);
        if !CHAPTER_INTERVALS.contains(&self.create_chapters_minutes) {
            self.create_chapters_minutes = 0;
        }
    }

    /// Izabran izlazni folder (Output › Custom folder), ako je tako podešeno.
    pub fn custom_output_folder(&self) -> Option<PathBuf> {
        self.output_custom.then(|| self.output_folder.clone()).flatten()
    }

    /// Podrazumevani CRF (bez pune analize) za enkoder, visinu slike i HDR.
    pub fn default_crf(&self, e: EncoderKind, height: u32, hdr: bool) -> u8 {
        match (e, hdr) {
            (EncoderKind::SvtAv1, true) => self.svt_av1_hdr_crf,
            (EncoderKind::X265, true) => self.x265_hdr_crf,
            (EncoderKind::SvtAv1, false) => self.svt_av1_crf.for_height(height),
            (EncoderKind::X265, false) => self.x265_crf.for_height(height),
            (EncoderKind::VaapiAv1, true) => self.vaapi_hdr_qp,
            (EncoderKind::VaapiAv1, false) => self.vaapi_qp.for_height(height),
        }
    }

    /// Dodatni parametri enkodera iz Preferences.
    pub fn extra_params(&self, e: EncoderKind) -> &str {
        match e {
            EncoderKind::SvtAv1 => &self.svt_av1_extra,
            EncoderKind::X265 => &self.x265_extra,
            // GPU enkoder nema slobodne parametre (opcije drajvera su ograničene).
            EncoderKind::VaapiAv1 => "",
        }
    }

    /// Folder u kom Files tab kreće (izabran folder, ako je tako podešeno i postoji).
    pub fn startup_folder(&self) -> Option<PathBuf> {
        self.use_start_folder.then(|| self.start_folder.clone()).flatten().filter(|p| p.is_dir())
    }
}

/// `key=value:key=value` bez praznina i praznih delova („ a=1 :: b=2 “ → „a=1:b=2“).
pub fn clean_params(text: &str) -> String {
    text.split(':').map(str::trim).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(":")
}

/// Šablon imena (kao mkv-processor): bez separatora putanje i bez „.mkv“ na kraju;
/// prazno → podrazumevano.
pub fn sanitize_name_pattern(pattern: &str) -> String {
    let mut p: String = pattern.chars().filter(|c| !matches!(c, '/' | '\\' | '\0')).collect();
    p = p.trim().to_string();
    if p.to_ascii_lowercase().ends_with(".mkv") {
        p.truncate(p.len() - 4);
        p = p.trim_end().to_string();
    }
    if p.is_empty() { DEFAULT_OUTPUT_NAME_PATTERN.to_string() } else { p }
}

/// `{tag}`: bez separatora putanje i bez tačaka / razmaka na krajevima (tačku ispred
/// daje šablon); prazno je dozvoljeno.
pub fn sanitize_name_tag(tag: &str) -> String {
    let t: String = tag.chars().filter(|c| !matches!(c, '/' | '\\' | '\0')).collect();
    t.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string()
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
            let old = s.version;
            s.migrate();
            s.sanitize();
            if old != s.version {
                save_to_disk(&s);
            }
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
    fn name_pattern_migration() {
        // Fajl do 0.18 sa starim podrazumevanim šablonom → novi; ručni šablon ostaje.
        let mut s: Settings = toml::from_str("output_name_pattern = \"{name}_({n})\"\n").unwrap();
        assert_eq!(s.version, 0);
        s.migrate();
        assert_eq!(s.output_name_pattern, DEFAULT_OUTPUT_NAME_PATTERN);
        assert_eq!(s.output_name_tag, DEFAULT_OUTPUT_NAME_TAG);
        let mut s: Settings = toml::from_str("output_name_pattern = \"{name}.av1\"\n").unwrap();
        s.migrate();
        assert_eq!(s.output_name_pattern, "{name}.av1");
        // Posle migracije (verzija 1) stari šablon je izbor korisnika.
        let mut s: Settings = toml::from_str("version = 1\noutput_name_pattern = \"{name}_({n})\"\n").unwrap();
        s.migrate();
        assert_eq!(s.output_name_pattern, "{name}_({n})");
        assert_eq!(sanitize_name_tag(" .m110s. "), "m110s");
        // Verzija 1 sa starim podrazumevanim SDR CRF-om → novi; ručne vrednosti ostaju.
        let mut s: Settings = toml::from_str("version = 1\n[svt_av1_crf]\nsd = 26\nhd = 28\nuhd = 30\n").unwrap();
        s.migrate();
        assert_eq!(s.svt_av1_crf, DEFAULT_SVT_AV1_CRF);
        let mut s: Settings = toml::from_str("version = 1\n[svt_av1_crf]\nsd = 26\nhd = 27\nuhd = 30\n").unwrap();
        s.migrate();
        assert_eq!(s.svt_av1_crf, CrfTiers { sd: 26, hd: 27, uhd: 30 });
        let mut s: Settings = toml::from_str("version = 2\n[svt_av1_crf]\nsd = 26\nhd = 28\nuhd = 30\n").unwrap();
        s.migrate();
        assert_eq!(s.svt_av1_crf, OLD_SVT_AV1_CRF);
        // x265: prazno do verzije 3 → aq-mode=3; ručni parametri i kasnije prazno ostaju.
        let mut s: Settings = toml::from_str("version = 2\nx265_extra = \"\"\n").unwrap();
        s.migrate();
        assert_eq!(s.x265_extra, DEFAULT_X265_EXTRA);
        let mut s: Settings = toml::from_str("version = 2\nx265_extra = \"no-sao=1\"\n").unwrap();
        s.migrate();
        assert_eq!(s.x265_extra, "no-sao=1");
        let mut s: Settings = toml::from_str("version = 3\nx265_extra = \"\"\n").unwrap();
        s.migrate();
        assert_eq!(s.x265_extra, "");
        assert_eq!(Settings::default().x265_extra, DEFAULT_X265_EXTRA);
        assert_eq!(sanitize_name_tag(""), "");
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

    #[test]
    fn quality_settings() {
        // Stari fajl bez kvaliteta → podrazumevano; tabele posle vrednosti u TOML-u.
        let s: Settings = toml::from_str("encoder = \"x265\"\n").unwrap();
        assert_eq!(s.target_vmaf, DEFAULT_TARGET_VMAF);
        assert_eq!(s.default_crf(EncoderKind::SvtAv1, 1080, false), 25);
        assert_eq!(s.default_crf(EncoderKind::X265, 2160, false), 22);
        assert_eq!(s.default_crf(EncoderKind::SvtAv1, 2160, true), 23);
        assert!(s.variance_boost);
        let text = toml::to_string_pretty(&Settings { svt_av1_crf: CrfTiers { sd: 24, hd: 25, uhd: 20 }, ..s }).unwrap();
        let back: Settings = toml::from_str(&text).unwrap();
        assert_eq!(back.default_crf(EncoderKind::SvtAv1, 576, false), 24);
        assert_eq!(back.default_crf(EncoderKind::SvtAv1, 2160, false), 20);
        // Ručno pokvarene vrednosti se stežu.
        let mut s: Settings = toml::from_str(
            "target_vmaf = 120.3\nvariance_octile = 12\nx265_extra = \" aq-mode=3 :: no-sao=1 \"\n[x265_crf]\nsd = 0\nhd = 80\nuhd = 22\n",
        )
        .unwrap();
        s.sanitize();
        assert_eq!(s.target_vmaf, VMAF_RANGE.1);
        assert_eq!(s.variance_octile, 8);
        assert_eq!(s.x265_extra, "aq-mode=3:no-sao=1");
        assert_eq!((s.x265_crf.sd, s.x265_crf.hd), (1, 51));
    }
}
