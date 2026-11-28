//! Podrazumevana pravila (Auto = predlog): enkoder, CRF po rezoluciji, preset, koje
//! trake ostaju i šta sa audio trakama. Kartice Video / Tracks prikazuju ove vrednosti
//! kao predlog i dozvoljavaju izmenu. Enkoder i izbor traka dolaze iz Preferences
//! (Processing › Engine, Streams) — `settings::get()`.

use super::EncoderKind;
use crate::{
    catalog,
    media::{
        analysis::NoiseLevel,
        probe::{AudioStream, SubtitleStream, VideoStream},
    },
    queue::settings::{AudioCodec, Detected},
    settings::{self, Settings},
};

/// Ciljni VMAF pune analize (CRF pretraga) — Preferences › Processing › Quality.
pub fn target_vmaf() -> f64 {
    settings::get().target_vmaf
}

/// Preferences › Processing › Engine.
pub fn default_encoder() -> EncoderKind {
    settings::get().encoder
}

pub const DEFAULT_TUNE: u8 = 0;
/// Isključeno dok ne stigne merenje šuma.
pub const DEFAULT_FILM_GRAIN: u8 = 0;
pub const DEFAULT_KEYINT_SECS: u32 = 10;
pub const DEFAULT_TEN_BIT: bool = true;

/// SVT-AV1 preset 5; x265 „slow“; VAAPI „speed“ (GPU je tu zbog brzine).
pub fn default_preset(e: EncoderKind) -> u8 {
    match e {
        EncoderKind::SvtAv1 => 5,
        EncoderKind::X265 => 6,
        EncoderKind::VaapiAv1 => 0,
    }
}

/// CRF po visini slike (≤720 / ≤1200 / veće), za HDR poseban — Preferences ›
/// Processing › Quality.
pub fn default_crf(e: EncoderKind, v: &VideoStream) -> u8 {
    settings::get().default_crf(e, v.height, is_hdr(v))
}

/// HDR (PQ / HLG / DV) — VMAF na PQ slici ne vidi banding, pa puna analiza ne važi.
pub fn is_hdr(v: &VideoStream) -> bool {
    v.hdr.is_hdr()
}

/// SVT-AV1 Variance Boost (jačina, octile) iz Preferences, ako je uključen.
pub fn default_variance_boost() -> Option<(u8, u8)> {
    let cfg = settings::get();
    cfg.variance_boost.then_some((cfg.variance_boost_strength, cfg.variance_octile))
}

// ---------------------------------------------------------------- iz analize

/// CRF iz pune analize, ako je tražen za ovaj enkoder i trenutni ciljni VMAF, i izvor
/// nije HDR (za HDR važi HDR CRF iz Preferences).
pub fn found_crf(e: EncoderKind, v: &VideoStream, d: &Detected) -> Option<u8> {
    if is_hdr(v) {
        return None;
    }
    let target = target_vmaf();
    d.quality.filter(|q| q.applies(e, target)).map(|q| q.crf)
}

/// CRF: iz pune analize (vidi `found_crf`), inače po rezoluciji / HDR.
pub fn auto_crf(e: EncoderKind, v: &VideoStream, d: &Detected) -> u8 {
    found_crf(e, v, d).unwrap_or_else(|| default_crf(e, v))
}

/// SVT-AV1 film-grain iz izmerenog šuma (0 dok merenje ne stigne).
pub fn auto_film_grain(d: &Detected) -> u8 {
    d.noise.map(NoiseLevel::svt_film_grain).unwrap_or(DEFAULT_FILM_GRAIN)
}

/// x265: `tune grain` za izvor sa srednjim ili jačim zrnom; SVT: VQ.
pub fn auto_tune(e: EncoderKind, d: &Detected) -> u8 {
    if e == EncoderKind::X265 && d.noise.is_some_and(|n| n >= NoiseLevel::Moderate) { 1 } else { DEFAULT_TUNE }
}

/// Deinterlace kad je izvor interlaced.
pub fn auto_deinterlace(d: &Detected) -> bool {
    d.interlace.is_some_and(|i| i.is_interlaced())
}

/// Atmos (TrueHD / E-AC-3 JOC) se kopira — Opus gubi objekte (Preferences › Streams ›
/// Atmos Tracks može da ga pretvori u Opus). Opus ostaje Opus. Ostalo → Opus.
pub fn default_codec(a: &AudioStream) -> AudioCodec {
    default_codec_with(a, crate::settings::get().atmos_to_opus)
}

fn default_codec_with(a: &AudioStream, atmos_to_opus: bool) -> AudioCodec {
    if (is_atmos(a) && !atmos_to_opus) || a.codec == "opus" { AudioCodec::Copy } else { AudioCodec::Opus }
}

/// Kvalitet izvora audio trake (veće = bolje) za izbor jedne trake po jeziku:
/// lossless sa objektima > lossless > lossy sa objektima > lossy; pa kanali, pa bitrate.
pub fn audio_quality(a: &AudioStream) -> (u8, u32, u64) {
    let profile = a.profile.as_deref().unwrap_or("");
    let tier = match a.codec.as_str() {
        "truehd" if is_atmos(a) => 100,
        "dts" if profile.contains("DTS:X") => 98,
        "truehd" | "mlp" => 90,
        "dts" if profile.contains("MA") => 90,
        "flac" | "alac" => 85,
        c if c.starts_with("pcm_") => 85,
        "eac3" if is_atmos(a) => 70,
        "dts" if profile.contains("HRA") => 65,
        "eac3" => 60,
        "dts" if profile.contains("Express") => 40,
        "dts" => 55,
        "ac3" => 50,
        "opus" => 45,
        "aac" => 40,
        "vorbis" => 35,
        _ => 30,
    };
    (tier, a.channels.unwrap_or(0), a.bit_rate.unwrap_or(0))
}

/// Opus po kanalima: mono 96k, 2.0 192k, do 5.1 384k, 7.1 512k.
pub fn opus_bitrate(channels: u32) -> u32 {
    match channels {
        0 | 1 => 96,
        2 => 192,
        3..=6 => 384,
        _ => 512,
    }
}

pub fn is_atmos(a: &AudioStream) -> bool {
    a.profile.as_deref().is_some_and(|p| p.contains("Atmos"))
}

// ---------------------------------------------------------------- izbor traka
// Prenos `processing/streams.rs::should_auto_select_stream` iz mkv-processor-a
// (Preferences › Streams › Automatic Selection).

/// Koje audio trake ostaju (Auto): default traka izvora (ako je tako podešeno) i trake
/// na jezicima sa liste, bez komentara. Ako pravila ne ostave nijednu, ostaje default
/// traka izvora ili prva — konverzija nikad ne sme da izgubi sav zvuk.
pub fn auto_keep_audio(audio: &[AudioStream], cfg: &Settings) -> Vec<bool> {
    let mut keep: Vec<bool> = audio
        .iter()
        .map(|a| {
            let commentary = cfg.auto_select_skip_commentary && is_commentary(a.title.as_deref());
            (cfg.auto_select_default_audio && a.default)
                || (!commentary && language_matches(a.language.as_deref(), &cfg.auto_select_audio_languages))
        })
        .collect();
    if !keep.is_empty() && !keep.contains(&true) {
        let i = audio.iter().position(|a| a.default).unwrap_or(0);
        keep[i] = true;
    }
    // Jedna traka po jeziku: od izabranih istog jezika ostaje najbolja (pri jednakom
    // kvalitetu prva). Npr. TrueHD Atmos + AC-3 5.1 eng → samo TrueHD Atmos.
    if cfg.one_audio_per_language {
        let langs: Vec<String> = audio.iter().map(|a| primary_language(a.language.as_deref())).collect();
        for i in 0..audio.len() {
            if !keep[i] {
                continue;
            }
            let better = (0..audio.len()).any(|j| {
                j != i && keep[j] && langs[j] == langs[i] && {
                    let (qi, qj) = (audio_quality(&audio[i]), audio_quality(&audio[j]));
                    qj > qi || (qj == qi && j < i)
                }
            });
            if better {
                keep[i] = false;
            }
        }
    }
    keep
}

/// Primarni jezik trake („eng“ / „en“ / „en-US“ → „en“), prazno → „und“.
fn primary_language(language: Option<&str>) -> String {
    let lang = language.unwrap_or("").trim().to_ascii_lowercase();
    let lang = match lang.as_str() {
        "" => "und".to_string(),
        "scc" => "sr".to_string(),
        "scr" => "hr".to_string(),
        other => other.to_string(),
    };
    let p = lang.split('-').next().unwrap_or(&lang).to_string();
    catalog::find_language(&p).map(|l| l.tag.to_string()).unwrap_or(p)
}

/// Titlovi na jezicima sa liste, bez komentara.
pub fn auto_keep_subtitle(t: &SubtitleStream, cfg: &Settings) -> bool {
    let commentary = cfg.auto_select_skip_commentary && is_commentary(t.title.as_deref());
    !commentary && language_matches(t.language.as_deref(), &cfg.auto_select_subtitle_languages)
}

/// Jezik trake iz fajla (ISO 639-2 „srp“, 639-1 „sr“, BCP 47 „sr-Latn“…) u odnosu na
/// listu BCP 47 tagova iz podešavanja — poredi se primarni jezik („srp“ odgovara i
/// „sr“ i „sr-Latn“ u listi).
pub fn language_matches(language: Option<&str>, wanted: &[String]) -> bool {
    let lang = language.unwrap_or("").trim();
    if lang.is_empty() || wanted.is_empty() {
        return false;
    }
    // Zastareli ISO 639-2 kodovi koji se i dalje sreću u fajlovima.
    let lang = match lang.to_ascii_lowercase().as_str() {
        "scc" => "sr".to_string(),
        "scr" => "hr".to_string(),
        other => other.to_string(),
    };
    let primary = |code: &str| -> String {
        let p = code.split('-').next().unwrap_or(code);
        catalog::find_language(p).map(|l| l.tag.to_string()).unwrap_or_else(|| p.to_ascii_lowercase())
    };
    let lang_primary = primary(&lang);
    wanted.iter().any(|w| w.eq_ignore_ascii_case(&lang) || primary(w) == lang_primary)
}

fn is_commentary(title: Option<&str>) -> bool {
    let t = title.unwrap_or("").to_lowercase();
    t.contains("commentary") || t.contains("comment")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_matching() {
        let want = vec!["sr-Latn".to_string(), "en".to_string()];
        assert!(language_matches(Some("srp"), &want));
        assert!(language_matches(Some("sr"), &want));
        assert!(language_matches(Some("scc"), &want));
        assert!(language_matches(Some("eng"), &want));
        assert!(!language_matches(Some("hrv"), &want));
        assert!(!language_matches(Some("und"), &want));
        assert!(!language_matches(None, &want));
        assert!(!language_matches(Some("srp"), &[]));
        assert!(language_matches(Some("cnr"), &["cnr".to_string()]));
    }

    #[test]
    fn track_selection() {
        let cfg = Settings::default(); // audio: en; titlovi: sr, hr, en
        let a = |lang: &str, default: bool, title: Option<&str>| AudioStream {
            language: Some(lang.into()),
            default,
            title: title.map(Into::into),
            ..Default::default()
        };
        let audio = [a("cze", true, None), a("eng", false, None), a("eng", false, Some("Director's Commentary")), a("ger", false, None)];
        assert_eq!(auto_keep_audio(&audio, &cfg), vec![true, true, false, false]);
        // Nijedna ne prolazi → ostaje prva (nema default oznake).
        assert_eq!(auto_keep_audio(&[a("jpn", false, None), a("ger", false, None)], &cfg), vec![true, false]);
        let s = |lang: &str| SubtitleStream { language: Some(lang.into()), ..Default::default() };
        assert!(auto_keep_subtitle(&s("srp"), &cfg));
        assert!(auto_keep_subtitle(&s("hrv"), &cfg));
        assert!(!auto_keep_subtitle(&s("slv"), &cfg));
    }

    fn audio(codec: &str, ch: u32, profile: Option<&str>) -> AudioStream {
        AudioStream { codec: codec.into(), channels: Some(ch), profile: profile.map(Into::into), ..Default::default() }
    }

    #[test]
    fn one_audio_per_language() {
        let cfg = Settings::default();
        let t = |codec: &str, ch: u32, profile: Option<&str>, lang: &str, default: bool| AudioStream {
            language: Some(lang.into()),
            default,
            ..audio(codec, ch, profile)
        };
        // RoP: TrueHD Atmos 7.1 + DD 5.1 (default) eng → samo TrueHD Atmos.
        let rop = [t("truehd", 8, Some("Dolby TrueHD + Dolby Atmos"), "eng", false), t("ac3", 6, None, "eng", true)];
        assert_eq!(auto_keep_audio(&rop, &cfg), vec![true, false]);
        // DTS-HD MA ispred DTS jezgra i E-AC-3; drugi jezik (default) ostaje.
        let mix = [t("dts", 6, Some("DTS"), "eng", false), t("dts", 8, Some("DTS-HD MA"), "en", false), t("eac3", 6, None, "eng", false), t("ac3", 6, None, "ger", true)];
        assert_eq!(auto_keep_audio(&mix, &cfg), vec![false, true, false, true]);
        // Isti kodek: više kanala, pa veći bitrate.
        let same = [AudioStream { bit_rate: Some(448_000), ..t("ac3", 6, None, "eng", false) }, AudioStream { bit_rate: Some(640_000), ..t("ac3", 6, None, "eng", false) }];
        assert_eq!(auto_keep_audio(&same, &cfg), vec![false, true]);
        // Isključeno u Preferences → obe.
        let all = Settings { one_audio_per_language: false, ..Settings::default() };
        assert_eq!(auto_keep_audio(&rop, &all), vec![true, true]);
    }

    #[test]
    fn atmos_rule() {
        let atmos = audio("truehd", 8, Some("Dolby TrueHD + Dolby Atmos"));
        assert_eq!(default_codec_with(&atmos, false), AudioCodec::Copy);
        assert_eq!(default_codec_with(&atmos, true), AudioCodec::Opus);
        assert_eq!(default_codec_with(&audio("opus", 2, None), true), AudioCodec::Copy);
    }

    #[test]
    fn audio_rules() {
        assert_eq!(default_codec(&audio("truehd", 8, Some("Dolby TrueHD + Dolby Atmos"))), AudioCodec::Copy);
        assert_eq!(default_codec(&audio("dts", 6, Some("DTS-HD MA"))), AudioCodec::Opus);
        assert_eq!(default_codec(&audio("opus", 2, None)), AudioCodec::Copy);
        assert_eq!(opus_bitrate(6), 384);
        assert_eq!(opus_bitrate(8), 512);
        assert_eq!(opus_bitrate(2), 192);
    }

    #[test]
    fn crf_by_height() {
        let v = |h| VideoStream { height: h, ..Default::default() };
        assert_eq!(default_crf(EncoderKind::SvtAv1, &v(720)), 26);
        assert_eq!(default_crf(EncoderKind::SvtAv1, &v(1080)), 28);
        assert_eq!(default_crf(EncoderKind::SvtAv1, &v(2160)), 30);
        assert_eq!(default_crf(EncoderKind::X265, &v(1080)), 21);
    }
}
