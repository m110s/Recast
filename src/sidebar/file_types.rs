// sidebar/file_types.rs
//! Prepoznavanje tipa fajla po ekstenziji za Files tab (šta se prikazuje,
//! koja ikonica, šta radi klik). Video ekstenzije dolaze iz `media::scan`
//! (isti spisak koji koristi skeniranje foldera pri dodavanju).

use std::path::Path;

use crate::media::scan;

pub use crate::util::natural_cmp;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FileKind {
    /// Video kontejner — dvoklik ga dodaje kao posao
    Video,
    /// Sve ostalo se u Files tabu ne prikazuje
    Other,
}

impl FileKind {
    pub fn of(path: impl AsRef<Path>) -> Self {
        if scan::is_video(path.as_ref()) { FileKind::Video } else { FileKind::Other }
    }

    /// Da li se prikazuje u Files tabu
    pub fn is_shown(self) -> bool {
        self != FileKind::Other
    }

    /// Da li se dodaje (klik / Enter / prevlačenje)
    pub fn is_addable(self) -> bool {
        self == FileKind::Video
    }

    pub fn icon_name(self) -> &'static str {
        match self {
            FileKind::Video => "video-x-generic-symbolic",
            FileKind::Other => "text-x-generic-symbolic",
        }
    }
}

/// Za pretragu: mala slova, bez dijakritika i interpunkcije
/// („Đorđe – Čarobnjak“ → „dordecarobnjak“).
pub fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        let mapped = match ch {
            'č' | 'ć' | 'ç' => 'c',
            'š' => 's',
            'ž' => 'z',
            'đ' => 'd',
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ý' => 'y',
            'ñ' => 'n',
            c => c,
        };
        if mapped.is_alphanumeric() {
            out.push(mapped);
        }
    }
    out
}

/// Oznaka epizode u imenu: „S01E02“, „s1e2“, „S01.E02“ (bez obzira na velika slova).
pub fn has_episode_tag(name: &str) -> bool {
    let b = name.as_bytes();
    let digits = |mut i: usize| {
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        (i > start && i - start <= 3).then_some(i)
    };
    (0..b.len()).any(|i| {
        if !b[i].eq_ignore_ascii_case(&b's') || (i > 0 && b[i - 1].is_ascii_alphanumeric()) {
            return false;
        }
        let Some(mut j) = digits(i + 1) else { return false };
        if j < b.len() && (b[j] == b'.' || b[j] == b'_' || b[j] == b' ') {
            j += 1;
        }
        j < b.len() && b[j].eq_ignore_ascii_case(&b'e') && digits(j + 1).is_some()
    })
}

/// Folder sezone: direktno sadrži bar jedan video sa oznakom epizode (SxxEyy).
/// Čita samo taj folder (bez podfoldera) — poziva se tek pri aktivaciji.
pub fn is_season_folder(dir: &Path) -> bool {
    let Ok(read) = std::fs::read_dir(dir) else { return false };
    read.flatten().any(|e| {
        let name = e.file_name();
        let name = name.to_string_lossy();
        !name.starts_with('.') && has_episode_tag(&name) && scan::is_video(&e.path())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds() {
        assert_eq!(FileKind::of("/a/Film.MKV"), FileKind::Video);
        assert_eq!(FileKind::of("x.m2ts"), FileKind::Video);
        assert_eq!(FileKind::of("x.srt"), FileKind::Other);
        assert_eq!(FileKind::of("noext"), FileKind::Other);
    }

    #[test]
    fn episode_tags() {
        assert!(has_episode_tag("The.Rings.of.Power.S01E02.2160p.mkv"));
        assert!(has_episode_tag("show s1e10.mkv"));
        assert!(has_episode_tag("Show.S01.E03.mkv"));
        assert!(!has_episode_tag("Antz (1998).mkv"));
        assert!(!has_episode_tag("Glass.Onion.mkv"));
        assert!(!has_episode_tag("Mess01E02.mkv"));
    }

    #[test]
    fn folding() {
        assert_eq!(fold("Đorđe – Čarobnjak"), "dordecarobnjak");
        assert_eq!(fold("The.Rings"), "therings");
    }
}
