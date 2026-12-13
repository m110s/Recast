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
    queue::settings::{AudioCodec, Container, Detected, JobSettings},
    settings::{self, Settings},
};

/// Ciljni VMAF pune analize (CRF pretraga) — Preferences › Processing › Quality.
pub fn target_vmaf() -> f64 {
    settings::get().target_vmaf
}

/// Preferences › Processing › Engine, bez podataka o poslu (Auto → SVT-AV1; kodek je
/// isti — AV1). Za posao važi `auto_encoder`.
pub fn default_encoder() -> EncoderKind {
    let cfg = settings::get();
    if cfg.encoder_auto { EncoderKind::SvtAv1 } else { cfg.encoder }
}

/// Enkoder posla kad nije ručno izabran: Engine iz Preferences, a za Engine „Auto“
/// izbor po izvoru (vidi `auto_choice`).
pub fn auto_encoder(s: &JobSettings) -> EncoderKind {
    auto_encoder_why(s).0
}

/// Kao `auto_encoder`, uz razlog za karticu Video (`None` = Engine nije Auto).
pub fn auto_encoder_why(s: &JobSettings) -> (EncoderKind, Option<&'static str>) {
    let cfg = settings::get();
    if !cfg.encoder_auto {
        return (cfg.encoder, None);
    }
    let (e, why) = auto_choice(
        // Jači od dva nivoa: zrnast za enkoder ili za oko → SVT-AV1 (sinteza zrna).
        s.detected.noise.max(s.detected.grain),
        // MP4 ne zadržava DV (`plan::resolve`) — tada ni razlog za SVT-AV1.
        s.dolby_vision.unwrap_or(false) && s.container != Some(Container::Mp4),
        crate::system::gpu_av1(),
        crate::system::svt_av1(),
        crate::system::x265(),
    );
    (e, Some(why))
}

/// Engine „Auto“ (korisnik 2026-11-28, merenja na RoP 4K HDR i Balkan Line 1080p): GPU je
/// na čistom izvoru po kvalitetu blizu SVT-AV1 i ~6× brži; SVT-AV1 ostaje za zrnast izvor
/// (GPU nema sintezu zrna), za zadržavanje Dolby Vision-a i kad GPU nije dostupan. Dok
/// merenje šuma ne stigne — GPU (brza analiza ga meri pre probnog enkoda). Bez SVT-AV1
/// (ffmpeg bez libsvtav1) → GPU, a bez oba → x265.
pub fn auto_choice(noise: Option<NoiseLevel>, keep_dv: bool, gpu: Option<bool>, svt: bool, x265: bool) -> (EncoderKind, &'static str) {
    if !svt {
        return match gpu {
            Some(true) if keep_dv => (EncoderKind::VaapiAv1, "Auto: GPU — no SVT-AV1, Dolby Vision can't be kept"),
            Some(true) => (EncoderKind::VaapiAv1, "Auto: GPU — SVT-AV1 is not available"),
            _ if x265 => (EncoderKind::X265, "Auto: x265 — no AV1 encoder available"),
            _ => (EncoderKind::SvtAv1, "Auto: SVT-AV1 — not available, check System Check"),
        };
    }
    if gpu != Some(true) {
        return (
            EncoderKind::SvtAv1,
            if gpu.is_none() { "Auto: SVT-AV1 — GPU check not finished" } else { "Auto: SVT-AV1 — no GPU AV1 encoder" },
        );
    }
    if keep_dv {
        return (EncoderKind::SvtAv1, "Auto: SVT-AV1 — needed to keep Dolby Vision");
    }
    match noise {
        Some(n) if n >= NoiseLevel::Moderate => {
            (EncoderKind::SvtAv1, "Auto: SVT-AV1 — grainy source")
        }
        Some(_) => (EncoderKind::VaapiAv1, "Auto: GPU — clean source, several times faster"),
        None => (EncoderKind::VaapiAv1, "Auto: GPU — SVT-AV1 if the noise check finds grain"),
    }
}

pub const DEFAULT_TUNE: u8 = 0;
/// Isključeno dok ne stigne merenje šuma.
pub const DEFAULT_FILM_GRAIN: u8 = 0;
// 4 s (korisnik 2026-11-29, Fire TV Cube 3 + Nova Player: premotavanje odmah, sa 10 s
// ponekad zaleđena slika). Cena: SVT-AV1 RoP E01 CRF 23 VB — video 3.835 GB sa 4 s prema
// 3.88 GB sa 10 s (bez razlike); GPU (av1_vaapi) +4.2% (2 min isečak).
pub const DEFAULT_KEYINT_SECS: u32 = 4;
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
/// Processing › Quality. `height` = visina izlaza za izbor klase
/// (`ResolvedVideo::tier_height` — izvor, ili smanjena slika).
pub fn default_crf(e: EncoderKind, v: &VideoStream, height: u32) -> u8 {
    settings::get().default_crf(e, height, is_hdr(v))
}

/// Poglavlja (Preferences › Streams › Chapters): izvor sa poglavljima → Keep Chapters;
/// bez njih → napravi na svakih N minuta ako je uključeno.
pub fn auto_chapters(source_has: bool) -> crate::queue::settings::Chapters {
    use crate::queue::settings::Chapters;
    let cfg = settings::get();
    match (source_has, cfg.create_chapters_minutes) {
        (true, _) if cfg.keep_chapters => Chapters::Copy,
        (true, _) => Chapters::Drop,
        (false, 0) => Chapters::Drop,
        (false, n) => Chapters::Every(n),
    }
}

/// HDR (PQ / HLG / DV) — VMAF na PQ slici ne vidi banding, pa puna analiza ne važi.
pub fn is_hdr(v: &VideoStream) -> bool {
    v.hdr.is_hdr()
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
pub fn auto_crf(e: EncoderKind, v: &VideoStream, d: &Detected, height: u32) -> u8 {
    found_crf(e, v, d).unwrap_or_else(|| default_crf(e, v, height))
}

/// Najmanja jačina sinteze kad se zrno uklanja iz izvora (`auto_grain_denoise`): nivo je i
/// jačina uklanjanja, a 8 ostavlja polu-očišćeno zrno koje se raspada u blokove (Sense
/// and Sensibility, prozor 4:46: 35% zrna originala, blokovi; 10 → 45%, bez blokova), dok
/// 12+ već skida pore u tamnom krupnom planu. Važi i za HDR izvor koji je šumovit za
/// enkoder (PQ), a za oko čist ili sa blagim zrnom.
pub const DENOISE_MIN_GRAIN: u8 = 10;

/// SVT-AV1 film-grain po vidljivom zrnu (0 dok merenje ne stigne); uz uklanjanje zrna
/// najmanje `DENOISE_MIN_GRAIN`.
pub fn auto_film_grain(d: &Detected) -> u8 {
    film_grain_for(d.noise, d.grain)
}

/// Kao `auto_film_grain`, iz dva nivoa (`noise` za enkoder, `grain` za oko).
pub fn film_grain_for(noise: Option<NoiseLevel>, grain: Option<NoiseLevel>) -> u8 {
    match grain.or(noise) {
        None => DEFAULT_FILM_GRAIN,
        Some(seen) if grainy_for(noise, grain) => seen.svt_film_grain().max(DENOISE_MIN_GRAIN),
        Some(seen) => seen.svt_film_grain(),
    }
}

/// Zrnast / šumovit izvor (Moderate i jače, za enkoder ili za oko): enkoder bi trošio
/// bitove na zrno.
pub fn grainy(d: &Detected) -> bool {
    grainy_for(d.noise, d.grain)
}

pub fn grainy_for(noise: Option<NoiseLevel>, grain: Option<NoiseLevel>) -> bool {
    noise.max(grain).is_some_and(|n| n >= NoiseLevel::Moderate)
}

/// Uklanjanje zrna pre enkoda uz sintezu (`film-grain-denoise`): za zrnast izvor (enkoder
/// dobija čistu sliku, zrno dodaje plejer), inače isključeno kao u SVT-AV1 (denoiser ume
/// da omekša detalje). Sideways (BD, 35 mm), CRF 25: bez VB 2.8 GB → sa uklanjanjem 2.1 GB.
pub fn auto_grain_denoise(d: &Detected) -> bool {
    grainy(d)
}

/// Variance Boost iz Preferences, osim za zrnast izvor: VB daje više bitova ravnim
/// blokovima, a kod zrnastog filma su baš oni puni zrna — Sideways CRF 25: 7.0 GB sa
/// VB 2/6, 2.8 GB bez (zrno se ionako sintetiše, a ono samo prikriva banding).
pub fn auto_variance_boost(d: &Detected) -> bool {
    settings::get().variance_boost && !grainy(d)
}

/// x265: `tune grain` za izvor sa srednjim ili jačim zrnom; SVT: VQ.
pub fn auto_tune(e: EncoderKind, d: &Detected) -> u8 {
    if e == EncoderKind::X265 && grainy(d) { 1 } else { DEFAULT_TUNE }
}

/// Deinterlace kad je izvor interlaced.
pub fn auto_deinterlace(d: &Detected) -> bool {
    d.interlace.is_some_and(|i| i.is_interlaced())
}

/// Atmos (TrueHD / E-AC-3 JOC) se kopira — Opus gubi objekte (Preferences › Streams ›
/// Atmos Tracks može da ga pretvori u Opus). Opus ostaje Opus. Ostalo → Opus.
pub fn default_codec(a: &AudioStream) -> AudioCodec {
    match default_codec_with(a, crate::settings::get().atmos_to_opus) {
        // ffmpeg bez libopus-a: traka se kopira.
        AudioCodec::Opus if !crate::system::opus() => AudioCodec::Copy,
        c => c,
    }
}

/// Audio koji može da se kopira u MP4 (ffmpeg 9.1: AAC, AC-3, E-AC-3, DTS, FLAC, Opus,
/// MP3, ALAC, PCM). TrueHD samo eksperimentalno (`-strict -2`, malo koji plejer) — ne.
pub fn mp4_can_copy(a: &AudioStream) -> bool {
    matches!(a.codec.as_str(), "aac" | "ac3" | "eac3" | "dts" | "flac" | "opus" | "mp3" | "mp2" | "alac") || a.codec.starts_with("pcm_")
}

/// Kopija koju kontejner ne prima → Opus (bez libopus-a FLAC).
pub fn container_codec(c: AudioCodec, a: &AudioStream, container: Container) -> AudioCodec {
    if c == AudioCodec::Copy && container == Container::Mp4 && !mp4_can_copy(a) {
        if crate::system::opus() { AudioCodec::Opus } else { AudioCodec::Flac }
    } else {
        c
    }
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
    fn grain_from_two_levels() {
        use NoiseLevel::*;
        // Sideways (SDR, 35 mm): isti nivo za enkoder i oko.
        assert_eq!(film_grain_for(Some(Moderate), Some(Moderate)), 10);
        // Sense and Sensibility (HDR): PQ 0.83 Strong, na slici 0.78 Moderate.
        assert_eq!(film_grain_for(Some(Strong), Some(Moderate)), 10);
        // HDR šumovit u PQ, a za oko čist → uklanjanje + najmanje 10.
        let dark = Detected { noise: Some(Strong), grain: Some(Clean), ..Default::default() };
        assert!(grainy(&dark) && auto_grain_denoise(&dark));
        assert_eq!(auto_film_grain(&dark), DENOISE_MIN_GRAIN);
        // Blago zrno: sinteza bez uklanjanja.
        assert_eq!(film_grain_for(Some(Light), Some(Light)), 6);
        assert!(!grainy_for(Some(Light), Some(Light)));
        // Čist izvor, i stari keš bez `grain` (samo `noise`).
        assert_eq!(film_grain_for(Some(Clean), None), 0);
        assert_eq!(film_grain_for(None, None), DEFAULT_FILM_GRAIN);
        assert_eq!(film_grain_for(Some(Heavy), Some(Heavy)), 18);
    }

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
        let crf = |e, h| default_crf(e, &v(h), h);
        assert_eq!(crf(EncoderKind::SvtAv1, 720), 24);
        assert_eq!(crf(EncoderKind::SvtAv1, 1080), 25);
        assert_eq!(crf(EncoderKind::SvtAv1, 2160), 26);
        assert_eq!(crf(EncoderKind::X265, 1080), 21);
        // 4K smanjen na 1080p → CRF za HD.
        assert_eq!(default_crf(EncoderKind::SvtAv1, &v(2160), 804), 25);
    }

    #[test]
    fn auto_engine() {
        use EncoderKind::{SvtAv1, VaapiAv1};
        use EncoderKind::X265;
        let pick = |noise, dv, gpu| auto_choice(noise, dv, gpu, true, true).0;
        // Čist ili blag šum → GPU; od srednjeg zrna → SVT-AV1 (sinteza zrna).
        assert_eq!(pick(Some(NoiseLevel::Clean), false, Some(true)), VaapiAv1);
        assert_eq!(pick(Some(NoiseLevel::Light), false, Some(true)), VaapiAv1);
        assert_eq!(pick(Some(NoiseLevel::Moderate), false, Some(true)), SvtAv1);
        assert_eq!(pick(Some(NoiseLevel::Heavy), false, Some(true)), SvtAv1);
        // Dok merenje šuma ne stigne — GPU.
        assert_eq!(pick(None, false, Some(true)), VaapiAv1);
        // Keep Dolby Vision, GPU nedostupan ili provera nije gotova → SVT-AV1.
        assert_eq!(pick(Some(NoiseLevel::Clean), true, Some(true)), SvtAv1);
        assert_eq!(pick(Some(NoiseLevel::Clean), false, Some(false)), SvtAv1);
        assert_eq!(pick(Some(NoiseLevel::Clean), false, None), SvtAv1);
        // ffmpeg bez libsvtav1: GPU i za zrno / DV, bez GPU-a x265.
        assert_eq!(auto_choice(Some(NoiseLevel::Heavy), false, Some(true), false, true).0, VaapiAv1);
        assert_eq!(auto_choice(Some(NoiseLevel::Clean), true, Some(true), false, true).0, VaapiAv1);
        assert_eq!(auto_choice(Some(NoiseLevel::Clean), false, Some(false), false, true).0, X265);
        assert_eq!(auto_choice(Some(NoiseLevel::Clean), false, Some(false), false, false).0, SvtAv1);
        // Engine nije Auto (podrazumevano) → enkoder iz Preferences, bez razloga.
        assert_eq!(auto_encoder_why(&JobSettings::default()), (SvtAv1, None));
        // HDR QP za GPU: 50 (korisnik okom, RoP E01).
        let hdr = VideoStream { height: 2160, ..Default::default() };
        assert_eq!(settings::get().default_crf(VaapiAv1, hdr.height, true), 50);
    }
}
