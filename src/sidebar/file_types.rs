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
    fn folding() {
        assert_eq!(fold("Đorđe – Čarobnjak"), "dordecarobnjak");
        assert_eq!(fold("The.Rings"), "therings");
    }
}
