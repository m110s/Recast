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

/// CRF: iz pune analize (vidi `found_crf`), inače po rezoluciji / HDR, viši za zrnast
/// izvor (`grain_crf_raise`). `denoise` = zrno se uklanja iz izvora pre enkoda.
pub fn auto_crf(e: EncoderKind, v: &VideoStream, d: &Detected, denoise: bool, height: u32) -> u8 {
    found_crf(e, v, d).unwrap_or_else(|| default_crf(e, v, height) + grain_crf_raise(e, is_hdr(v), d, denoise))
}

/// Koliko je CRF zrnastog izvora viši od vrednosti iz Preferences (SVT-AV1; x265 i GPU
/// nisu mereni). Zrno na niskom CRF-u nosi većinu bitova, a pravi detalj se skoro ne menja
/// (2026-12-28, p5, detalj prema kasnijim kadrovima izvora): 35 mm film (BD) CRF 25 5.65 GB
/// 1.00 · CRF 28 3.44 GB 0.99 · CRF 31 2.13 GB (mrlje na licu) · CRF 25 sa uklanjanjem
/// zrna 3.66 GB 0.93; zrnast film 4K HDR CRF 24 ≈ 24 GB · CRF 28 11.3 GB.
/// Uz ručno uključeno uklanjanje zrna enkoder dobija čistu sliku — bez povećanja.
pub fn grain_crf_raise(e: EncoderKind, hdr: bool, d: &Detected, denoise: bool) -> u8 {
    match (e, hdr) {
        (EncoderKind::SvtAv1, _) if denoise || !grainy(d) => 0,
        (EncoderKind::SvtAv1, true) => 5,
        (EncoderKind::SvtAv1, false) => 3,
        _ => 0,
    }
}

/// SVT-AV1 film-grain po vidljivom zrnu (0 dok merenje ne stigne); uz uklanjanje zrna iz
/// izvora blaža skala (`NoiseLevel::svt_film_grain_denoised`).
pub fn auto_film_grain(d: &Detected, denoise: bool) -> u8 {
    match d.grain.or(d.noise) {
        None => DEFAULT_FILM_GRAIN,
        // HDR taman za oko čist, a šumovit za enkoder: uz uklanjanje ipak treba sinteza.
        Some(seen) if denoise && grainy(d) => seen.max(NoiseLevel::Light).svt_film_grain_denoised(),
        Some(seen) if denoise => seen.svt_film_grain_denoised(),
        Some(seen) => seen.svt_film_grain(),
    }
}

/// Zrnast / šumovit izvor (Moderate i jače, za enkoder ili za oko): enkoder bi trošio
/// bitove na zrno.
pub fn grainy(d: &Detected) -> bool {
    d.noise.max(d.grain).is_some_and(|n| n >= NoiseLevel::Moderate)
}

/// Izvor sa bar blagim zrnom (Light i jače) — bez Variance Boost-a.
pub fn has_grain(d: &Detected) -> bool {
    d.noise.max(d.grain).is_some_and(|n| n >= NoiseLevel::Light)
}

/// Uklanjanje zrna pre enkoda (`film-grain-denoise`) samo ručno: skida i detalj (film
/// 0.93, serija sa 16 mm 0.88–0.91 prema 0.98 bez njega), a isti ili manji fajl daje
/// viši CRF bez uklanjanja (`grain_crf_raise`). U 0.27.2–0.30.0 je bilo Auto za Moderate+.
pub const DEFAULT_GRAIN_DENOISE: bool = false;

/// Da li je uklanjanje zrna uključeno u poslu (bez obzira da li sinteze ima).
pub fn grain_denoise(s: &JobSettings) -> bool {
    s.grain_denoise.unwrap_or(DEFAULT_GRAIN_DENOISE)
}

/// Variance Boost iz Preferences, osim za izvor sa zrnom: VB daje više bitova ravnim
/// blokovima, a kod filma su baš oni puni zrna — Sideways CRF 25: 7.0 GB sa VB 2/6,
/// 2.8 GB bez; serija sa 16 mm CRF 24 ≈ 2.4 prema 0.8 GB. Banding prikriva sintetisano zrno.
pub fn auto_variance_boost(d: &Detected) -> bool {
    settings::get().variance_boost && !has_grain(d)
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
        let d = |noise, grain| Detected { noise: Some(noise), grain, ..Default::default() };
        // Zrnasta serija i film: zrno po nivou, viši CRF, bez Variance Boost-a.
        assert_eq!(auto_film_grain(&d(Moderate, Some(Moderate)), false), 16);
        assert_eq!(auto_film_grain(&d(Strong, Some(Strong)), false), 20);
        assert_eq!(auto_film_grain(&d(Heavy, Some(Heavy)), false), 24);
        assert!(!auto_variance_boost(&d(Moderate, Some(Moderate))));
        // Ručno uklanjanje zrna: blaža skala (nivo je i jačina uklanjanja).
        assert_eq!(auto_film_grain(&d(Moderate, Some(Moderate)), true), 10);
        assert_eq!(auto_film_grain(&d(Strong, Some(Strong)), true), 14);
        // HDR šumovit u PQ, a za oko čist: bez sinteze, viši CRF; uz uklanjanje 10.
        let dark = d(Strong, Some(Clean));
        assert!(grainy(&dark));
        assert_eq!((auto_film_grain(&dark, false), auto_film_grain(&dark, true)), (0, 10));
        // Blago zrno: sinteza, bez Variance Boost-a, CRF iz Preferences.
        let light = d(Light, Some(Light));
        assert_eq!(auto_film_grain(&light, false), 10);
        assert!(!grainy(&light) && !auto_variance_boost(&light));
        assert_eq!(grain_crf_raise(EncoderKind::SvtAv1, false, &light, false), 0);
        // Čist izvor, i stari keš bez `grain` (samo `noise`).
        assert_eq!(auto_film_grain(&d(Clean, None), false), 0);
        assert!(auto_variance_boost(&d(Clean, None)));
        assert_eq!(auto_film_grain(&Detected::default(), false), DEFAULT_FILM_GRAIN);
    }

    #[test]
    fn grainy_raises_crf() {
        let d = Detected { noise: Some(NoiseLevel::Strong), grain: Some(NoiseLevel::Strong), ..Default::default() };
        assert_eq!(grain_crf_raise(EncoderKind::SvtAv1, false, &d, false), 3);
        assert_eq!(grain_crf_raise(EncoderKind::SvtAv1, true, &d, false), 5);
        // Uklonjeno zrno i ostali enkoderi: vrednost iz Preferences.
        assert_eq!(grain_crf_raise(EncoderKind::SvtAv1, false, &d, true), 0);
        assert_eq!(grain_crf_raise(EncoderKind::X265, false, &d, false), 0);
        assert_eq!(grain_crf_raise(EncoderKind::VaapiAv1, true, &d, false), 0);
        assert_eq!(grain_crf_raise(EncoderKind::SvtAv1, false, &Detected::default(), false), 0);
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
