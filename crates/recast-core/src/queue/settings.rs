//! Podešavanja posla. Svaka vrednost je ili **Auto** (`None` — predlog iz pravila
//! `encode::rules` i analize, razrešava se pri enkodu) ili ručna izmena iz kartica
//! Video / Tracks / Output. Zamrzavaju se pri „Add to Queue“.

use std::{collections::BTreeMap, path::PathBuf};

use crate::{
    encode::EncoderKind,
    media::{
        analysis::{Interlace, NoiseLevel},
        frames::CropRect,
    },
};

/// Šta je analiza izvora našla (zamrzava se sa poslom, kao crop). Auto vrednosti
/// (`encode::rules`) se računaju iz ovoga.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Detected {
    pub interlace: Option<Interlace>,
    /// Šum za enkoder (HDR: PQ kodne vrednosti) — uklanjanje zrna, Variance Boost, enkoder.
    pub noise: Option<NoiseLevel>,
    /// Vidljivo zrno (HDR posle tonemap-a; SDR = `noise`) — jačina sinteze zrna.
    pub grain: Option<NoiseLevel>,
    /// CRF iz pune analize — važi samo za enkoder i ciljni VMAF kojim je tražen.
    pub quality: Option<FoundCrf>,
}

/// CRF koji je puna analiza našla za enkoder i cilj (VMAF × 10, da `Detected` ostane `Eq`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundCrf {
    pub encoder: EncoderKind,
    pub crf: u8,
    pub target_x10: u16,
}

impl FoundCrf {
    pub fn new(encoder: EncoderKind, crf: u8, target: f64) -> Self {
        Self { encoder, crf, target_x10: (target * 10.0).round() as u16 }
    }

    /// Tražen za ovaj enkoder i ovaj cilj.
    pub fn applies(&self, encoder: EncoderKind, target: f64) -> bool {
        self.encoder == encoder && self.target_x10 == (target * 10.0).round() as u16
    }
}

/// Rezultat analize crnih traka (zamrznut iz kadrova).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Crop {
    /// Analiza još nije gotova — kadrovi + cropdetect se rade pre enkoda.
    #[default]
    Detect,
    /// Bez crnih traka.
    Full,
    Rect(CropRect),
}

/// Ručni izbor crop-a (kartica Video); `None` u `JobSettings` = Auto (analiza).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CropChoice {
    /// Bez crop-a, i kad analiza nađe crne trake.
    Off,
    Custom(CropRect),
}

/// Šta se radi sa audio trakom koja ostaje.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    Copy,
    Opus,
    Flac,
}

/// Kontejner izlaza (kartica Output › Container). MP4 je tu „ako nekom zatreba“
/// (korisnik 2026-12-04): titlovi se izbacuju, TrueHD se ne kopira, bez priloga i DV-a.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Container {
    #[default]
    Mkv,
    Mp4,
}

impl Container {
    pub const ALL: [Self; 2] = [Self::Mkv, Self::Mp4];

    /// Ekstenzija bez tačke.
    pub fn ext(self) -> &'static str {
        match self {
            Self::Mkv => "mkv",
            Self::Mp4 => "mp4",
        }
    }

    /// ffmpeg `-f`.
    pub fn format(self) -> &'static str {
        match self {
            Self::Mkv => "matroska",
            Self::Mp4 => "mp4",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Mkv => "Matroska (MKV)",
            Self::Mp4 => "MP4",
        }
    }
}

/// Poglavlja izlaza (red Chapters u kartici Tracks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chapters {
    /// Kao u izvoru.
    Copy,
    /// Napravljena na svakih N minuta (izvor bez poglavlja, ili umesto njih).
    Every(u32),
    /// Bez poglavlja.
    Drop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Downmix {
    Keep,
    Surround51,
    Stereo,
}

impl Downmix {
    pub fn channels(self) -> Option<u32> {
        match self {
            Self::Keep => None,
            Self::Surround51 => Some(6),
            Self::Stereo => Some(2),
        }
    }
}

/// Ručne izmene jedne trake (indeks toka u izvoru). `None` = kao predlog / izvor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackEdit {
    /// Zadrži / izbaci (video se uvek zadržava).
    pub keep: Option<bool>,
    pub codec: Option<AudioCodec>,
    /// Opus kb/s.
    pub bitrate: Option<u32>,
    pub downmix: Option<Downmix>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: Option<bool>,
    pub forced: Option<bool>,
}

impl TrackEdit {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobSettings {
    /// Sezona: epizoda čija analiza važi za sve (prva, ili ona koju korisnik izabere).
    pub template: Option<PathBuf>,
    /// Šta je analiza našla.
    pub crop: Crop,
    /// Ručni crop; `None` = Auto (analiza).
    pub crop_choice: Option<CropChoice>,
    /// Šta je analiza izvora našla (interlace, šum, CRF iz pune analize).
    pub detected: Detected,
    /// Deinterlace (bwdif); `None` = Auto (iz analize).
    pub deinterlace: Option<bool>,
    /// Enkoder (AV1 / HEVC). Promena enkodera vraća CRF / preset / tune / grain na Auto.
    pub encoder: Option<crate::encode::EncoderKind>,
    pub crf: Option<u8>,
    pub preset: Option<u8>,
    /// SVT-AV1 film-grain (0 = isključeno).
    pub film_grain: Option<u8>,
    /// SVT-AV1 `film-grain-denoise`: pre enkoda se iz izvora ukloni zrno (jačinom iz
    /// Film Grain), a dekoder ga posle doda sintezom; `None` = Auto (isključeno).
    pub grain_denoise: Option<bool>,
    /// Indeks u `EncoderKind::tunes()` (SVT: VQ / PSNR / SSIM / IQ / MS-SSIM / VMAF; x265: None / Grain / Animation).
    pub tune: Option<u8>,
    /// SVT-AV1 Variance Boost i njegova jačina / octile; `None` = Preferences.
    pub variance_boost: Option<bool>,
    pub vb_strength: Option<u8>,
    pub vb_octile: Option<u8>,
    /// Dodatni parametri enkodera; `None` = Preferences.
    pub extra_params: Option<String>,
    pub ten_bit: Option<bool>,
    /// Zadrži Dolby Vision (RPU kroz dovi_tool → AV1 DV P10); `None` = isključeno (HDR10).
    pub dolby_vision: Option<bool>,
    /// Smanjenje rezolucije na klasu (`plan::SCALE_CLASSES`: 1440 / 1080 / 720 / 576 /
    /// 480); `None` = kao izvor (1:1). Samo naniže.
    pub scale: Option<u32>,
    /// Razmak ključnih kadrova u sekundama.
    pub keyint_secs: Option<u32>,
    pub tracks: BTreeMap<u32, TrackEdit>,
    /// Poglavlja; `None` = Auto (Preferences › Streams › Chapters).
    pub chapters: Option<Chapters>,
    /// `None` = `AV1/` pored izvora.
    pub output_dir: Option<PathBuf>,
    /// Ime izlaza bez `.mkv`; `None` = kao izvor.
    pub file_name: Option<String>,
    /// Naslov u kontejneru; `None` = kao izvor.
    pub container_title: Option<String>,
    /// Kontejner; `None` = MKV.
    pub container: Option<Container>,
}

impl JobSettings {
    pub fn track(&self, index: u32) -> TrackEdit {
        self.tracks.get(&index).cloned().unwrap_or_default()
    }

    /// Izmeni traku; prazna izmena se briše (traka je opet Auto).
    pub fn edit_track(&mut self, index: u32, f: impl FnOnce(&mut TrackEdit)) {
        let mut t = self.track(index);
        f(&mut t);
        if t.is_empty() {
            self.tracks.remove(&index);
        } else {
            self.tracks.insert(index, t);
        }
    }

    /// Ima ručnih izmena (nešto nije Auto). Šablon, crop i rezultati analize se ne broje —
    /// njih popunjava aplikacija.
    pub fn has_edits(&self) -> bool {
        let manual = JobSettings { template: None, crop: Crop::default(), detected: Detected::default(), ..self.clone() };
        manual != JobSettings::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_ignore_analysis() {
        let mut s = JobSettings { crop: Crop::Full, ..Default::default() };
        s.detected.noise = Some(crate::media::analysis::NoiseLevel::Light);
        assert!(!s.has_edits());
        s.crf = Some(24);
        assert!(s.has_edits());
        s.crf = None;
        s.edit_track(1, |t| t.keep = Some(false));
        assert!(s.has_edits());
        s.edit_track(1, |t| t.keep = None);
        assert!(!s.has_edits());
    }
}
