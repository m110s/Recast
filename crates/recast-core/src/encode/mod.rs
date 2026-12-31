//! Enkod: ffmpeg kao podproces. `plan` pravi komandu iz izvora i podešavanja,
//! `run` je pokreće i čita napredak (`-progress pipe:1`), `rules` su Auto pravila.
//! Enkoderi su iza `Encoder` trait-a; izbor je `EncoderKind` (kartica Video, prvi red).

pub mod dovi;
pub mod level;
pub mod naming;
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
    /// AV1 na GPU-u — brzo, bez film grain-a / tune / VB. Linux: VAAPI (`av1_vaapi`);
    /// Windows: AMF / NVENC / Quick Sync, prema tome koji prođe probni enkod (`GpuApi`).
    /// Ime u podešavanjima i kalibraciji ostaje `vaapi-av1` na oba sistema.
    #[serde(rename = "vaapi-av1")]
    VaapiAv1,
}

/// Kojim putem GPU enkoduje AV1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuApi {
    Vaapi,
    /// AMD (Windows).
    Amf,
    /// NVIDIA (Windows).
    Nvenc,
    /// Intel (Windows).
    Qsv,
}

impl GpuApi {
    /// Kandidati na ovom sistemu, redom kojim se probaju.
    pub const CANDIDATES: &[GpuApi] =
        if cfg!(windows) { &[GpuApi::Nvenc, GpuApi::Amf, GpuApi::Qsv] } else { &[GpuApi::Vaapi] };

    pub fn label(self) -> &'static str {
        match self {
            Self::Vaapi => "VAAPI",
            Self::Amf => "AMF",
            Self::Nvenc => "NVENC",
            Self::Qsv => "Quick Sync",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Vaapi => "VAAPI (GPU) — AV1",
            Self::Amf => "AMD AMF (GPU) — AV1",
            Self::Nvenc => "NVIDIA NVENC (GPU) — AV1",
            Self::Qsv => "Intel Quick Sync (GPU) — AV1",
        }
    }

    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::Vaapi => "av1_vaapi",
            Self::Amf => "av1_amf",
            Self::Nvenc => "av1_nvenc",
            Self::Qsv => "av1_qsv",
        }
    }

    /// ffmpeg argumenti za konstantan kvalitet. `qp` je svuda AV1 qindex 0–255, pa ista
    /// podrazumevana vrednost važi za sva četiri. Sve sa `:v` — opcije bez specifikatora
    /// važe za SVE enkodere (`-global_quality` obara libopus).
    pub fn video_args(self, qp: u8, slow: bool, keyint: u32) -> Vec<String> {
        let qp = qp.to_string();
        let mut a: Vec<String> = Vec::new();
        let mut add = |k: &str, v: &str| a.extend([k.to_string(), v.to_string()]);
        match self {
            Self::Vaapi => {
                add("-init_hw_device", &format!("vaapi=va:{}", crate::system::vaapi_render_device()));
                add("-filter_hw_device", "va");
                add("-c:v", "av1_vaapi");
                add("-rc_mode:v", "CQP");
                add("-global_quality:v", &qp);
                // Bez `:v` bi `-compression_level` menjao i libopus / FLAC.
                add("-compression_level:v", if slow { "7" } else { "1" });
            }
            Self::Amf => {
                add("-c:v", "av1_amf");
                add("-usage:v", "transcoding");
                add("-quality:v", if slow { "quality" } else { "speed" });
                add("-rc:v", "cqp");
                add("-qp_i:v", &qp);
                add("-qp_p:v", &qp);
                add("-qp_b:v", &qp);
            }
            Self::Nvenc => {
                add("-c:v", "av1_nvenc");
                add("-preset:v", if slow { "p6" } else { "p4" });
                add("-tune:v", "hq");
                add("-rc:v", "constqp");
                add("-qp:v", &qp);
            }
            Self::Qsv => {
                add("-c:v", "av1_qsv");
                add("-preset:v", if slow { "slow" } else { "medium" });
                // `-q` = AV_CODEC_FLAG_QSCALE → CQP, 0–255 za AV1.
                add("-q:v", &qp);
            }
        }
        add("-g:v", &keyint.to_string());
        a
    }

    /// Kraj filtera pred enkoder: format, a za VAAPI i slanje na GPU.
    pub fn upload(self, ten_bit: bool) -> String {
        let format = if ten_bit { "format=p010" } else { "format=nv12" };
        if self == Self::Vaapi { format!("{format},hwupload") } else { format.into() }
    }
}

/// VAAPI preseti: `compression_level` 1 (brzo) / 7 (sporije, ~3% manje). Merenje na
/// RX 9060 XT (2026-11-28): nivoi 0–2 i 3–5 su isti, 6–7 bolji; 4K HDR 84 vs. 36 fps.
pub const VAAPI_PRESETS: &[&str] = &["speed", "quality"];

/// x265 preseti po redu (indeks se čuva u podešavanjima).
pub const X265_PRESETS: &[&str] =
    &["ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow", "placebo"];

impl EncoderKind {
    pub const ALL: [EncoderKind; 3] = [EncoderKind::SvtAv1, EncoderKind::X265, EncoderKind::VaapiAv1];

    /// „SVT-AV1“ / „x265“.
    pub fn label(self) -> &'static str {
        match self {
            Self::SvtAv1 => "SVT-AV1",
            Self::X265 => "x265",
            Self::VaapiAv1 => crate::system::gpu_api().label(),
        }
    }

    /// Kodek izlaza: „AV1“ / „HEVC“.
    pub fn codec(self) -> &'static str {
        match self {
            Self::SvtAv1 | Self::VaapiAv1 => "AV1",
            Self::X265 => "HEVC",
        }
    }

    /// Ime ffmpeg enkodera (provera sistema).
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::SvtAv1 => "libsvtav1",
            Self::X265 => "libx265",
            Self::VaapiAv1 => crate::system::gpu_api().ffmpeg_name(),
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
            // CQP: AV1 qindex 0–255.
            Self::VaapiAv1 => 255,
        }
    }

    /// Imena preseta (x265) ili `None` (SVT: brojevi 0–13).
    pub fn preset_names(self) -> Option<&'static [&'static str]> {
        match self {
            Self::SvtAv1 => None,
            Self::X265 => Some(X265_PRESETS),
            Self::VaapiAv1 => Some(VAAPI_PRESETS),
        }
    }

    pub fn max_preset(self) -> u8 {
        match self {
            Self::SvtAv1 => 13,
            Self::X265 => (X265_PRESETS.len() - 1) as u8,
            Self::VaapiAv1 => (VAAPI_PRESETS.len() - 1) as u8,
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
            // Indeks = SVT `tune` (0–5, SVT-AV1 4.x).
            Self::SvtAv1 => &["VQ (visual quality)", "PSNR", "SSIM", "IQ (still images)", "MS-SSIM", "VMAF"],
            Self::X265 => &["None", "Grain", "Animation"],
            Self::VaapiAv1 => &[],
        }
    }

    /// Opseg CRF pretrage (puna analiza).
    pub fn crf_search_range(self) -> (u8, u8) {
        match self {
            Self::SvtAv1 => (10, 55),
            Self::X265 => (10, 35),
            Self::VaapiAv1 => (30, 180),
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
            Self::VaapiAv1 => Box::new(VaapiAv1),
        }
    }

    /// Ime parametra kvaliteta: „CRF“ (SVT / x265) ili „QP“ (GPU CQP, 0–255).
    pub fn quality_name(self) -> &'static str {
        if self.is_hw() { "QP" } else { "CRF" }
    }

    /// Kodek za opis posla: „AV1“ / „HEVC“ / „AV1 (GPU)“.
    pub fn short(self) -> &'static str {
        if self.is_hw() { "AV1 (GPU)" } else { self.codec() }
    }

    /// GPU enkoder: slika se posle CPU filtera (crop, deinterlace) šalje na GPU.
    pub fn is_hw(self) -> bool {
        self == Self::VaapiAv1
    }

    /// Ime u kartici Video / Preferences.
    pub fn display_name(self) -> &'static str {
        match self {
            Self::SvtAv1 => "SVT-AV1 — AV1",
            Self::X265 => "x265 — HEVC (H.265)",
            Self::VaapiAv1 => crate::system::gpu_api().display_name(),
        }
    }
}

/// Ulaz za video deo komande (već razrešen: CRF, preset, HDR iz izvora).
#[derive(Debug, Clone)]
pub struct VideoParams {
    pub crf: u8,
    pub preset: u8,
    pub film_grain: u8,
    /// `film-grain-denoise=1` (ima smisla samo uz film_grain > 0).
    pub grain_denoise: bool,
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
        // Bez ovoga SVT (od 2.x) ne dira izvor: zrno izvora se kodira, a sintetisano se
        // doda preko njega — nema uštede.
        if p.film_grain > 0 && p.grain_denoise {
            params.push("film-grain-denoise=1".into());
        }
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

/// AV1 na GPU-u (argumenti: `GpuApi::video_args`). VAAPI: konstantan kvalitet = `-rc_mode CQP
/// -global_quality <qindex>` (av1_vaapi nema `-qp`; drajver na RX 9060 XT nema ICQ).
/// `-init_hw_device` je globalna opcija i radi i posle `-i`, pa komandu dele pravi enkod i
/// probni enkodi; slika ide na GPU preko `hwupload` na kraju filtera (`VideoJob::encode_filter`).
/// HDR10: boje kroz `-color_*`, mastering display ffmpeg prenosi iz kadrova izvora.
/// Merenje (2026-11-28, 1080p SDR, 30 s): QP 60 → 3.63 Mb/s VMAF 98.2, QP 80 → 2.37 / 97.2,
/// QP 100 → 1.61 / 95.5; SVT CRF 28 p5 + VB → 3.09 / 98.0; GPU 340 fps vs. SVT 59 fps.
pub struct VaapiAv1;

impl Encoder for VaapiAv1 {
    fn video_args(&self, p: &VideoParams) -> Vec<String> {
        crate::system::gpu_api().video_args(p.crf, p.preset >= 1, p.keyint)
    }
}

/// Filter koji sliku sa CPU-a šalje GPU enkoderu (10-bit → p010, 8-bit → nv12).
pub fn hw_upload(ten_bit: bool) -> String {
    crate::system::gpu_api().upload(ten_bit)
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
