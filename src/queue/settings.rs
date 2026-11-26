//! Podešavanja posla koja se zamrzavaju pri „Add to Queue“. Za sada samo ono što
//! analiza već zna (šablon-epizoda, crop); profil, kvalitet i trake dolaze sa
//! karticama Video / Tracks / Output (koraci 4 i 5 plana).

use std::path::PathBuf;

use crate::media::frames::CropRect;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Crop {
    /// Analiza još nije gotova (brzi put, Ctrl + dvoklik) — otkriva se pri enkodu.
    #[default]
    Detect,
    /// Bez crnih traka.
    Full,
    Rect(CropRect),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobSettings {
    /// Sezona: epizoda čija analiza važi za sve (prva, ili ona koju korisnik izabere).
    pub template: Option<PathBuf>,
    pub crop: Crop,
}

impl JobSettings {
    /// „AV1 · Auto · crop 3840×1600“ — za red u Queue tabu.
    pub fn summary(&self) -> String {
        match self.crop {
            Crop::Detect => "AV1 · Auto".into(),
            Crop::Full => "AV1 · Auto · no crop".into(),
            Crop::Rect(c) => format!("AV1 · Auto · crop {}×{}", c.w, c.h),
        }
    }
}
