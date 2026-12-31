//! Skupljanje video fajlova iz prevučenih/izabranih putanja.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::bluray::{self, Disc};

use crate::util::natural_cmp;

pub const VIDEO_EXT: &[&str] = &[
    "mkv", "mp4", "m4v", "m2ts", "mts", "ts", "avi", "webm", "mov", "mpg", "mpeg", "vob", "wmv",
    "flv",
];
const MAX_DEPTH: usize = 6;

pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXT.iter().any(|v| v.eq_ignore_ascii_case(e)))
}

/// Oznaka epizode u imenu → (sezona, epizoda): „S01E02“, „s1e2“, „S01.E02“, „S01_E02“
/// (bez obzira na velika slova). Ispred `S` ne sme biti slovo ili cifra („Mess01E02“ nije).
pub fn episode_tag(name: &str) -> Option<(u32, u32)> {
    episode_tag_at(name).map(|(_, season, episode)| (season, episode))
}

/// Kao `episode_tag`, sa bajt-pozicijom slova `S` u imenu.
pub fn episode_tag_at(name: &str) -> Option<(usize, u32, u32)> {
    let b = name.as_bytes();
    let digits = |mut i: usize| {
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        (i > start && i - start <= 3).then(|| (i, name[start..i].parse::<u32>().unwrap_or(0)))
    };
    (0..b.len()).find_map(|i| {
        if !b[i].eq_ignore_ascii_case(&b's') || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            return None;
        }
        let (mut j, season) = digits(i + 1)?;
        if j < b.len() && matches!(b[j], b'.' | b'_' | b' ') {
            j += 1;
        }
        if j < b.len() && b[j].eq_ignore_ascii_case(&b'e') {
            digits(j + 1).map(|(_, episode)| (i, season, episode))
        } else {
            None
        }
    })
}

/// Rezultat skeniranja: video fajlovi + Blu-ray diskovi na koje se naišlo (za toast).
#[derive(Default)]
pub struct Collected {
    pub files: Vec<PathBuf>,
    pub discs: Vec<Arc<Disc>>,
}

/// Folderi se pretražuju rekurzivno (samo video ekstenzije, prirodno sortirano);
/// eksplicitno izabrani fajlovi se uzimaju takvi kakvi su.
pub fn collect_videos(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    collect(paths).files
}

/// Kao `collect_videos`; Blu-ray disk (`BDMV/`) daje samo film ili epizode
/// (`bluray::Disc::main_titles`), ne sve `.m2ts` fajlove (menije, petlje, dodatke).
pub fn collect(paths: Vec<PathBuf>) -> Collected {
    let mut c = Collected::default();
    for path in paths {
        if path.is_dir() {
            let mut found = Vec::new();
            walk(&path, 0, &mut found, &mut c.discs);
            found.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
            c.files.extend(found);
        } else if path.is_file() {
            c.files.push(path);
        }
    }
    c.files.dedup();
    c
}

/// Film / epizode diska (samo podržani naslovi) u `out`; disk se pamti jednom.
fn add_disc(root: &Path, out: &mut Vec<PathBuf>, discs: &mut Vec<Arc<Disc>>) -> Option<Arc<Disc>> {
    let disc = bluray::disc(root)?;
    if !discs.iter().any(|d| d.root == disc.root) {
        out.extend(disc.main_titles().filter_map(|t| t.source.clone()));
        discs.push(disc.clone());
    }
    Some(disc)
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>, discs: &mut Vec<Arc<Disc>>) {
    if depth > MAX_DEPTH {
        return;
    }
    // Blu-ray: folder diska (ili sam `BDMV` / `STREAM`) → naslovi iz playlist-i. Ostali
    // fajlovi u folderu diska (npr. naš izlaz pored `BDMV`) se gledaju normalno.
    let mut disc_name = None;
    if let Some(root) = bluray::disc_root_of_dir(dir) {
        let disc = add_disc(&root, out, discs);
        if root != dir {
            return;
        }
        disc_name = disc.map(|d| d.name.clone());
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| disc_name.is_none() || !p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("BDMV")))
        .collect();
    let stem = |p: &Path| p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut video_stems: Vec<String> = paths.iter().filter(|p| p.is_file() && is_video(p)).map(|p| stem(p)).collect();
    video_stems.extend(disc_name);
    let cfg = crate::settings::get();
    // Preferences › General › Files › Skip Encoded Outputs (podrazumevano uključeno).
    let skip_outputs = cfg.skip_encoded_outputs;
    let tag = cfg.output_name_tag;
    for path in paths {
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'));
        // Stari izlaz Recast-a (`AV1/`, `HEVC/` pored originala) se ne dodaje kao izvor.
        let output = path.is_dir()
            && path.file_name().is_some_and(|n| crate::encode::plan::is_output_dir_name(&n.to_string_lossy()));
        if hidden || output {
            continue;
        }
        if path.is_dir() {
            walk(&path, depth + 1, out, discs);
        } else if is_video(&path) {
            // Izlaz pored originala nije nov izvor: stari šablon („Film_(1).mkv“ uz
            // „Film.mkv“) i novi („Film.2010.1080p.AV1.Opus.5.1.m110s.mkv“ uz izvor istog
            // imena / godine / epizode, sa potpisom na kraju).
            let s = stem(&path);
            if skip_outputs
                && (crate::encode::plan::strip_number_suffix(&s).is_some_and(|base| video_stems.iter().any(|v| v == base))
                    || video_stems.iter().any(|v| crate::encode::naming::looks_like_output(&s, v, &tag)))
            {
                continue;
            }
            out.push(path);
        }
    }
}
