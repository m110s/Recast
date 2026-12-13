//! Kalibracija procene vremena enkoda — ~/.local/state/recast/speed.json.
//!
//! Probni enkod (od 0.27.4 16 × 4 s, 0.27.3 24 × 4 s; ranije 3 × 5 s) meri brzinu sa pokretanjem SVT-a i punjenjem / pražnjenjem
//! lookahead-a, pa je na 4K ~3× sporiji od pravog enkoda (RoP E01: 5.2 vs. 16.7 fps), a
//! na kratkom isečku brži. Posle svakog pravog enkoda pamti se odnos
//! **prava brzina / brzina probnog enkoda** po grupi (enkoder · preset · rezolucija), a
//! procena se množi njime. Odnos, a ne apsolutni fps: razliku u sadržaju između
//! fajlova probni enkod ipak meri.

use std::{collections::BTreeMap, fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{encode::EncoderKind, recent};

/// Kraći izvori se ne uče: i pravi enkod tada meri uglavnom pokretanje.
pub const MIN_SOURCE_SECS: f64 = 300.0;
/// Novi enkod ima težinu kao jedan od poslednjih `MAX_WEIGHT` (klizni prosek).
const MAX_WEIGHT: u32 = 4;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
pub struct Factor {
    /// Prava brzina / brzina probnog enkoda.
    pub ratio: f64,
    /// Broj enkoda od kojih je naučeno.
    pub encodes: u32,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    factors: BTreeMap<String, Factor>,
}

/// Grupa: enkoder · preset · klasa rezolucije (visina izvora).
pub fn bucket(encoder: EncoderKind, preset: u8, height: u32) -> String {
    let class = match height {
        0..=576 => "sd",
        577..=720 => "720p",
        721..=1200 => "1080p",
        _ => "2160p",
    };
    let enc = match encoder {
        EncoderKind::SvtAv1 => "svt-av1",
        EncoderKind::X265 => "x265",
        EncoderKind::VaapiAv1 => "vaapi-av1",
    };
    format!("{enc}|p{preset}|{class}")
}

fn file() -> PathBuf {
    recent::state_dir().join("speed.json")
}

fn load() -> Store {
    fs::read(file()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
}

/// Ključ u fajlu: grupa + način probnog enkoda — odnos naučen sa drugim isečcima
/// (3 × 5 s do 0.27.2) ne važi za nove. Ključ „24x4s“ ostaje i za 16 × 4 s (0.27.4):
/// odnos zavisi od dužine isečka (pokretanje SVT-a), ne od njihovog broja.
const METHOD: &str = "24x4s";

fn key(bucket: &str) -> String {
    format!("{bucket}|{METHOD}")
}

/// Naučeni odnos za grupu (u testovima se korisnikov fajl ne čita).
pub fn factor(bucket: &str) -> Option<Factor> {
    if cfg!(test) {
        return None;
    }
    load().factors.get(&key(bucket)).copied().filter(|f| f.ratio.is_finite() && f.ratio > 0.0)
}

/// Klizni prosek: prvi enkod postavlja odnos, sledeći ga pomeraju (do težine 1/`MAX_WEIGHT`).
fn update(old: Option<Factor>, ratio: f64) -> Factor {
    match old {
        None => Factor { ratio, encodes: 1 },
        Some(f) => {
            let w = f.encodes.min(MAX_WEIGHT - 1) as f64;
            Factor { ratio: (f.ratio * w + ratio) / (w + 1.0), encodes: f.encodes + 1 }
        }
    }
}

/// Zapamti pravi enkod: `real_fps` (kadrova / s rada, bez pauza) prema `test_fps`.
pub fn learn(bucket: &str, real_fps: f64, test_fps: f64) {
    if !(real_fps > 0.0 && test_fps > 0.0) || cfg!(test) {
        return;
    }
    // Besmislen odnos (npr. sistem je bio zauzet nečim drugim) se ne uči.
    let ratio = real_fps / test_fps;
    if !(0.1..=20.0).contains(&ratio) {
        return;
    }
    let mut store = load();
    let f = update(store.factors.get(&key(bucket)).copied(), ratio);
    store.factors.insert(key(bucket), f);
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(&store) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(tmp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buckets() {
        assert_eq!(bucket(EncoderKind::SvtAv1, 5, 2160), "svt-av1|p5|2160p");
        assert_eq!(bucket(EncoderKind::SvtAv1, 5, 538), "svt-av1|p5|sd");
        assert_eq!(bucket(EncoderKind::X265, 4, 1080), "x265|p4|1080p");
    }

    #[test]
    fn moving_average() {
        let f = update(None, 3.2);
        assert_eq!(f, Factor { ratio: 3.2, encodes: 1 });
        let f = update(Some(f), 2.8);
        assert!((f.ratio - 3.0).abs() < 1e-9 && f.encodes == 2);
        // Posle mnogo enkoda novi ima težinu 1/4.
        let f = update(Some(Factor { ratio: 3.0, encodes: 10 }), 4.0);
        assert!((f.ratio - 3.25).abs() < 1e-9 && f.encodes == 11);
    }
}
