//! Enkod: ffmpeg kao podproces. `plan` pravi komandu iz izvora i podešavanja,
//! `run` je pokreće i čita napredak (`-progress pipe:1`), `rules` su Auto pravila.
//! Enkoderi su iza `Encoder` trait-a; izbor je `EncoderKind` (kartica Video, prvi red).

pub mod plan;
pub mod rules;
pub mod run;

use crate::media::probe::{ContentLight, MasteringDisplay};

/// Koji enkoder (a time i koji kodek) — prvi izbor u kartici Video.
/// U settings.toml: `encoder = "svt-av1"` / `"x265"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum EncoderKind {
    /// AV1, libsvtav1.
    #[default]
    #[serde(rename = "svt-av1")]
    SvtAv1,
    /// HEVC (H.265), libx265.
    #[serde(rename = "x265")]
    X265,
}

/// x265 preseti po redu (indeks se čuva u podešavanjima).
pub const X265_PRESETS: &[&str] =
    &["ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow", "placebo"];

impl EncoderKind {
    pub const ALL: [EncoderKind; 2] = [EncoderKind::SvtAv1, EncoderKind::X265];

    /// „SVT-AV1“ / „x265“.
    pub fn label(self) -> &'static str {
        match self {
            Self::SvtAv1 => "SVT-AV1",
            Self::X265 => "x265",
        }
    }

    /// Kodek izlaza: „AV1“ / „HEVC“.
    pub fn codec(self) -> &'static str {
        match self {
            Self::SvtAv1 => "AV1",
            Self::X265 => "HEVC",
        }
    }

    /// Ime ffmpeg enkodera (provera sistema).
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::SvtAv1 => "libsvtav1",
            Self::X265 => "libx265",
        }
    }

    /// Podrazumevani podfolder izlaza pored izvora.
    pub fn output_dir(self) -> &'static str {
        self.codec()
    }

    pub fn max_crf(self) -> u8 {
        match self {
            Self::SvtAv1 => 63,
            Self::X265 => 51,
        }
    }

    /// Imena preseta (x265) ili `None` (SVT: brojevi 0–13).
    pub fn preset_names(self) -> Option<&'static [&'static str]> {
        match self {
            Self::SvtAv1 => None,
            Self::X265 => Some(X265_PRESETS),
        }
    }

    pub fn max_preset(self) -> u8 {
        match self {
            Self::SvtAv1 => 13,
            Self::X265 => (X265_PRESETS.len() - 1) as u8,
        }
    }

    /// „p5“ / „slow“ za opis posla.
    pub fn preset_label(self, p: u8) -> String {
        match self.preset_names() {
            Some(names) => names.get(p as usize).copied().unwrap_or("?").to_string(),
            None => format!("p{p}"),
        }
    }

    pub fn tunes(self) -> &'static [&'static str] {
        match self {
            Self::SvtAv1 => &["VQ (visual quality)", "PSNR", "SSIM"],
            Self::X265 => &["None", "Grain", "Animation"],
        }
    }

    /// Opseg CRF pretrage (puna analiza).
    pub fn crf_search_range(self) -> (u8, u8) {
        match self {
            Self::SvtAv1 => (10, 55),
            Self::X265 => (10, 35),
        }
    }

    /// Sinteza film grain-a postoji samo u AV1.
    pub fn has_film_grain(self) -> bool {
        self == Self::SvtAv1
    }

    pub fn encoder(self) -> Box<dyn Encoder> {
        match self {
            Self::SvtAv1 => Box::new(SvtAv1),
            Self::X265 => Box::new(X265),
        }
    }
}

/// Ulaz za video deo komande (već razrešen: CRF, preset, HDR iz izvora).
#[derive(Debug, Clone)]
pub struct VideoParams {
    pub crf: u8,
    pub preset: u8,
    pub film_grain: u8,
    /// Indeks u `EncoderKind::tunes()`.
    pub tune: u8,
    pub ten_bit: bool,
    /// Razmak ključnih kadrova u kadrovima.
    pub keyint: u32,
    /// PQ / HLG izvor — upisuju se HDR metapodaci.
    pub hdr: bool,
    pub mastering: Option<MasteringDisplay>,
    pub content_light: Option<ContentLight>,
    /// SVT-AV1 Variance Boost (jačina 1–4, octile 1–8).
    pub variance_boost: Option<(u8, u8)>,
    /// Dodatni parametri (`key=value:…`) na kraj `-svtav1-params` / `-x265-params`.
    pub extra: String,
}

pub trait Encoder {
    /// ffmpeg argumenti za video izlaz `v:0` (posle `-map`).
    fn video_args(&self, p: &VideoParams) -> Vec<String>;
}

fn pix_fmt(ten_bit: bool) -> String {
    if ten_bit { "yuv420p10le" } else { "yuv420p" }.into()
}

/// libsvtav1 kroz ffmpeg. Podrazumevano 10-bit (bolja efikasnost i za 8-bit izvor).
pub struct SvtAv1;

impl Encoder for SvtAv1 {
    fn video_args(&self, p: &VideoParams) -> Vec<String> {
        let mut params = vec![format!("tune={}", p.tune), format!("film-grain={}", p.film_grain)];
        if let Some((strength, octile)) = p.variance_boost {
            params.push(format!("enable-variance-boost=1:variance-boost-strength={strength}:variance-octile={octile}"));
        }
        // HDR10: boje idu kroz -color_* (plan.rs), statički metapodaci ovde. `enable-hdr`
        // ne postoji od SVT-AV1 3.x (ffmpeg ga samo preskoči uz upozorenje).
        if p.hdr {
            if let Some(md) = &p.mastering {
                params.push(format!("mastering-display={}", md.svt_param()));
            }
            if let Some(cl) = p.content_light {
                params.push(format!("content-light={},{}", cl.max_cll, cl.max_fall));
            }
        }
        if !p.extra.is_empty() {
            params.push(p.extra.clone());
        }
        vec![
            "-c:v".into(),
            "libsvtav1".into(),
            "-preset".into(),
            p.preset.to_string(),
            "-crf".into(),
            p.crf.to_string(),
            "-pix_fmt".into(),
            pix_fmt(p.ten_bit),
            "-g".into(),
            p.keyint.to_string(),
            "-svtav1-params".into(),
            params.join(":"),
            // DV RPU se ne prenosi (u v1 HDR10 fallback, uz upozorenje).
            "-dolbyvision".into(),
            "0".into(),
        ]
    }
}

/// libx265 kroz ffmpeg. HDR10: boje + mastering display + MaxCLL u `-x265-params`.
pub struct X265;

impl Encoder for X265 {
    fn video_args(&self, p: &VideoParams) -> Vec<String> {
        let mut params = vec!["log-level=error".to_string()];
        if p.hdr {
            params.extend(["hdr10=1", "hdr10-opt=1", "repeat-headers=1"].map(String::from));
            if let Some(md) = &p.mastering {
                params.push(format!("master-display={}", md.x265_param()));
            }
            if let Some(cl) = p.content_light {
                params.push(format!("max-cll={},{}", cl.max_cll, cl.max_fall));
            }
        }
        if !p.extra.is_empty() {
            params.push(p.extra.clone());
        }
        let mut a = vec![
            "-c:v".into(),
            "libx265".into(),
            "-preset".into(),
            X265_PRESETS.get(p.preset as usize).copied().unwrap_or("slow").into(),
            "-crf".into(),
            p.crf.to_string(),
            "-pix_fmt".into(),
            pix_fmt(p.ten_bit),
            "-g".into(),
            p.keyint.to_string(),
            "-x265-params".into(),
            params.join(":"),
        ];
        match p.tune {
            1 => a.extend(["-tune".into(), "grain".into()]),
            2 => a.extend(["-tune".into(), "animation".into()]),
            _ => {}
        }
        a
    }
}
