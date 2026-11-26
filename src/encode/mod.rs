//! Enkod: ffmpeg kao podproces. `plan` pravi komandu iz izvora i podešavanja,
//! `run` je pokreće i čita napredak (`-progress pipe:1`), `rules` su Auto pravila.
//! Enkoderi su iza `Encoder` trait-a (kasnije SvtAv1EncApp forkovi, VAAPI „Brzi HW“).

pub mod plan;
pub mod rules;
pub mod run;

use crate::media::probe::{ContentLight, MasteringDisplay};

/// Ulaz za video deo komande (već razrešen: CRF, preset, HDR iz izvora).
#[derive(Debug, Clone)]
pub struct VideoParams {
    pub crf: u8,
    pub preset: u8,
    pub film_grain: u8,
    /// 0 VQ, 1 PSNR, 2 SSIM.
    pub tune: u8,
    pub ten_bit: bool,
    /// Razmak ključnih kadrova u kadrovima (~10 s).
    pub keyint: u32,
    /// PQ / HLG izvor — upisuju se HDR metapodaci.
    pub hdr: bool,
    pub mastering: Option<MasteringDisplay>,
    pub content_light: Option<ContentLight>,
}

pub trait Encoder {
    /// „SVT-AV1“ — za opis posla.
    fn label(&self) -> &'static str;
    /// ffmpeg argumenti za video izlaz `v:0` (posle `-map`).
    fn video_args(&self, p: &VideoParams) -> Vec<String>;
}

/// libsvtav1 kroz ffmpeg. Podrazumevano 10-bit (bolja efikasnost i za 8-bit izvor).
pub struct SvtAv1;

impl Encoder for SvtAv1 {
    fn label(&self) -> &'static str {
        "SVT-AV1"
    }

    fn video_args(&self, p: &VideoParams) -> Vec<String> {
        let mut params = vec![format!("tune={}", p.tune), format!("film-grain={}", p.film_grain)];
        if p.hdr {
            params.push("enable-hdr=1".into());
            if let Some(md) = &p.mastering {
                params.push(format!("mastering-display={}", md.svt_param()));
            }
            if let Some(cl) = p.content_light {
                params.push(format!("content-light={},{}", cl.max_cll, cl.max_fall));
            }
        }
        vec![
            "-c:v".into(),
            "libsvtav1".into(),
            "-preset".into(),
            p.preset.to_string(),
            "-crf".into(),
            p.crf.to_string(),
            "-pix_fmt".into(),
            if p.ten_bit { "yuv420p10le" } else { "yuv420p" }.into(),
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
