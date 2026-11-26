//! Podešavanja posla koja se zamrzavaju pri „Add to Queue“. `None` / `Detect` znači
//! Auto: vrednost se razrešava pri enkodu iz pravila (`encode::rules`) i analize —
//! tako i brzi put (Ctrl + dvoklik, pre ffprobe-a) dobija ispravna podešavanja.
//! Kartice Video / Tracks / Output (sledeći koraci) upisuju ručne vrednosti ovde.

use std::{collections::BTreeMap, path::PathBuf};

use crate::media::frames::CropRect;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Crop {
    /// Analiza još nije gotova — kadrovi + cropdetect se rade pre enkoda.
    #[default]
    Detect,
    /// Bez crnih traka.
    Full,
    Rect(CropRect),
}

/// Šta se radi sa audio trakom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioAction {
    Copy,
    /// Opus sa bitrate-om u kb/s.
    Opus(u32),
    Drop,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobSettings {
    /// Sezona: epizoda čija analiza važi za sve (prva, ili ona koju korisnik izabere).
    pub template: Option<PathBuf>,
    pub crop: Crop,
    /// `None` = Auto po rezoluciji (`rules::default_crf`).
    pub crf: Option<u8>,
    /// `None` = podrazumevani preset (`rules::DEFAULT_PRESET`).
    pub preset: Option<u8>,
    /// Ručni izbor po audio traci (indeks toka u izvoru); ostale idu po pravilima.
    pub audio: BTreeMap<u32, AudioAction>,
    /// Titlovi koji se izbacuju (indeks toka); ostali se kopiraju.
    pub drop_subtitles: Vec<u32>,
}
