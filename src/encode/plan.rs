//! Od izvora (`MediaInfo`) + podešavanja posla do ffmpeg komande. Čista funkcija
//! (bez procesa), da se argumenti testiraju. `resolve` razrešava Auto vrednosti —
//! isti rezultat prikazuju kartice Video / Tracks / Output.
//!
//! Izlaz: MKV (podrazumevano u `AV1/` pored originala, isto ime); piše se u `.part`
//! koji se preimenuje tek kad enkod uspe. Original se ne dira.

use std::path::{Path, PathBuf};

use super::{EncoderKind, VideoParams, rules};
use crate::{
    media::{
        MediaInfo,
        frames::CropRect,
        probe::{AudioStream, SubtitleStream, VideoStream},
    },
    media::analysis::{FieldOrder, VideoJob},
    queue::settings::{AudioCodec, Crop, CropChoice, Downmix, JobSettings},
};

/// Podfolderi izlaza (po kodeku: `AV1/`, `HEVC/`) — skeniranje foldera ih preskače.
pub fn is_output_dir_name(name: &str) -> bool {
    EncoderKind::ALL.iter().any(|e| e.output_dir() == name)
}

/// Tagovi statistike iz MKV-a (mkvmerge) — posle ponovnog enkoda su netačni.
const STALE_TAGS: &[&str] = &[
    "BPS",
    "BPS-eng",
    "DURATION-eng",
    "NUMBER_OF_FRAMES",
    "NUMBER_OF_FRAMES-eng",
    "NUMBER_OF_BYTES",
    "NUMBER_OF_BYTES-eng",
    "_STATISTICS_TAGS",
    "_STATISTICS_TAGS-eng",
    "_STATISTICS_WRITING_APP",
    "_STATISTICS_WRITING_APP-eng",
    "_STATISTICS_WRITING_DATE_UTC",
    "_STATISTICS_WRITING_DATE_UTC-eng",
];

#[derive(Debug, Clone)]
pub struct EncodePlan {
    pub args: Vec<String>,
    pub output: PathBuf,
    /// Privremeni fajl (`ime.mkv.part`), preimenuje se u `output` posle uspeha.
    pub part: PathBuf,
    pub duration: f64,
    /// „SVT-AV1 CRF 28 · preset 5 · 10-bit · crop 1920×800“.
    pub video: String,
    /// „Opus 384k + Copy TrueHD Atmos“.
    pub audio: String,
    /// Napomene (DV → HDR10, Atmos, HDR u 8-bit). U UI-ju se ne ponavljaju posle enkoda
    /// (vide se u Analysis / Tracks dok se posao podešava) — ostaju za testove i dijagnozu.
    #[allow(dead_code)]
    pub warnings: Vec<String>,
    /// Dolby Vision: video ulaz 1 dolazi kroz pipe (ffmpeg → dovi_tool → stdin).
    pub dovi: Option<DoviPipe>,
}

/// Pipe za Dolby Vision: `extract` (ffmpeg, HEVC tok bez enkoda) | `convert` (dovi_tool:
/// RPU → P8.1 bez NLQ / EL, L5 na 0 posle crop-a) | glavni ffmpeg (`-f hevc -i pipe:0`).
/// ffmpeg sam ne menja RPU (prenosi NLQ iz P7 FEL i L5 izvora i posle crop-a).
#[derive(Debug, Clone, PartialEq)]
pub struct DoviPipe {
    pub extract: Vec<String>,
    pub convert: Vec<String>,
}

/// Kako se Dolby Vision zadržava (razrešeno u `resolve`).
#[derive(Debug, Clone, PartialEq)]
pub struct DoviKeep {
    /// dovi_tool `-m`: 2 = P7 / P8 → 8.1 (bez NLQ / EL), 0 = RPU netaknut (P5).
    pub mode: u8,
    /// Frame rate sirovog HEVC toka za `-r` („24000/1001“).
    pub fps: String,
}

// ---------------------------------------------------------------- razrešene vrednosti

#[derive(Debug, Clone)]
pub struct ResolvedVideo {
    pub stream: VideoStream,
    pub encoder: EncoderKind,
    pub crf: u8,
    pub preset: u8,
    pub film_grain: u8,
    pub tune: u8,
    pub ten_bit: bool,
    pub keyint_secs: u32,
    /// SVT-AV1 Variance Boost (jačina, octile); `None` = isključen ili x265.
    pub variance_boost: Option<(u8, u8)>,
    /// Dodatni parametri enkodera (očišćeni, `key=value:…`).
    pub extra_params: String,
    /// Crop koji se primenjuje (`None` = bez crop-a).
    pub crop: Option<CropRect>,
    /// Deinterlace (bwdif) sa redosledom polja (`None` = progresivno / isključeno).
    pub deinterlace: Option<FieldOrder>,
    /// Dolby Vision se zadržava (samo SVT-AV1, HEVC izvor sa DV, uključeno u kartici Video).
    pub dolby_vision: Option<DoviKeep>,
    pub language: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ResolvedAudio {
    pub stream: AudioStream,
    pub keep: bool,
    /// Predlog pravila (Preferences › Streams) — `keep` bez ručne izmene.
    pub auto_keep: bool,
    pub codec: AudioCodec,
    pub bitrate: u32,
    pub downmix: Downmix,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
}

impl ResolvedAudio {
    /// Broj kanala izlaza (posle downmix-a).
    pub fn out_channels(&self) -> u32 {
        let src = self.stream.channels.unwrap_or(2);
        self.downmix.channels().map(|c| c.min(src)).unwrap_or(src)
    }

    /// Predlog naslova: naslov izvora za kopiju; za konverziju „Opus 7.1 · 512 kb/s“ /
    /// „FLAC 5.1“.
    pub fn auto_title(&self) -> Option<String> {
        let ch = match self.out_channels() {
            1 => "Mono".to_string(),
            2 => "2.0".to_string(),
            6 => "5.1".to_string(),
            8 => "7.1".to_string(),
            n => format!("{n} ch"),
        };
        if !self.keep {
            return self.stream.title.clone();
        }
        match self.codec {
            AudioCodec::Copy => self.stream.title.clone(),
            AudioCodec::Opus => Some(format!("Opus {ch} · {} kb/s", self.bitrate)),
            AudioCodec::Flac => Some(format!("FLAC {ch}")),
        }
    }

    /// „Opus 384k“ / „Copy“ / „FLAC 2.0“ / „Drop“.
    pub fn action_label(&self) -> String {
        if !self.keep {
            return "Drop".into();
        }
        let mix = match self.downmix {
            Downmix::Keep => String::new(),
            Downmix::Surround51 => " → 5.1".into(),
            Downmix::Stereo => " → 2.0".into(),
        };
        match self.codec {
            AudioCodec::Copy => "Copy".into(),
            AudioCodec::Opus => format!("Opus {}k{mix}", self.bitrate),
            AudioCodec::Flac => format!("FLAC{mix}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ResolvedSubtitle {
    pub stream: SubtitleStream,
    pub keep: bool,
    pub auto_keep: bool,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
}

#[derive(Debug, Clone)]
pub struct Resolved {
    pub video: ResolvedVideo,
    pub audio: Vec<ResolvedAudio>,
    pub subtitles: Vec<ResolvedSubtitle>,
}

/// Crop koji je analiza našla (bez crnih traka → `None`).
pub fn auto_crop(v: &VideoStream, s: &JobSettings) -> Option<CropRect> {
    match s.crop {
        Crop::Rect(r) if !r.is_full(v.width, v.height) => Some(r),
        _ => None,
    }
}

pub fn resolve(info: &MediaInfo, s: &JobSettings) -> Option<Resolved> {
    let v = info.primary_video()?;
    let auto = auto_crop(v, s);
    let crop = match s.crop_choice {
        None => auto,
        Some(CropChoice::Off) => None,
        Some(CropChoice::Custom(r)) => (!r.is_full(v.width, v.height)).then_some(r),
    };
    let cfg = crate::settings::get();
    let ve = s.track(v.index);
    let encoder = s.encoder.unwrap_or_else(|| rules::auto_encoder(s));
    let video = ResolvedVideo {
        stream: v.clone(),
        encoder,
        crf: s.crf.unwrap_or_else(|| rules::auto_crf(encoder, v, &s.detected)).min(encoder.max_crf()),
        preset: s.preset.unwrap_or_else(|| rules::default_preset(encoder)).min(encoder.max_preset()),
        film_grain: if encoder.has_film_grain() { s.film_grain.unwrap_or_else(|| rules::auto_film_grain(&s.detected)) } else { 0 },
        tune: s.tune.unwrap_or_else(|| rules::auto_tune(encoder, &s.detected)),
        ten_bit: s.ten_bit.unwrap_or(rules::DEFAULT_TEN_BIT),
        keyint_secs: s.keyint_secs.unwrap_or(rules::DEFAULT_KEYINT_SECS),
        variance_boost: (encoder == EncoderKind::SvtAv1)
            .then(|| {
                let auto = rules::default_variance_boost();
                let on = s.variance_boost.unwrap_or(auto.is_some());
                on.then(|| {
                    (
                        s.vb_strength.unwrap_or(cfg.variance_boost_strength).clamp(1, 4),
                        s.vb_octile.unwrap_or(cfg.variance_octile).clamp(1, 8),
                    )
                })
            })
            .flatten(),
        extra_params: crate::settings::clean_params(s.extra_params.as_deref().unwrap_or(cfg.extra_params(encoder))),
        crop,
        deinterlace: s.deinterlace.unwrap_or_else(|| rules::auto_deinterlace(&s.detected)).then(|| {
            // Redosled polja iz analize; bez nje (ručno uključen) — gornje prvo.
            match s.detected.interlace.map(|i| i.order) {
                Some(FieldOrder::Bff) => FieldOrder::Bff,
                _ => FieldOrder::Tff,
            }
        }),
        dolby_vision: dovi_keep(v, encoder, s.dolby_vision.unwrap_or(false)),
        language: ve.language.or_else(|| v.language.clone()),
        // Preferences › Streams › Remove Video Track Name.
        title: ve.title.or_else(|| if cfg.clear_video_track_name { None } else { v.title.clone() }),
    };
    let audio_keep = rules::auto_keep_audio(&info.audio, &cfg);
    let mut audio: Vec<ResolvedAudio> = info
        .audio
        .iter()
        .zip(audio_keep)
        .map(|(a, auto_keep)| {
            let e = s.track(a.index);
            let downmix = e.downmix.unwrap_or(Downmix::Keep);
            let codec = e.codec.unwrap_or_else(|| rules::default_codec(a));
            let keep = e.keep.unwrap_or(auto_keep);
            let mut r = ResolvedAudio {
                stream: a.clone(),
                keep,
                auto_keep,
                // Downmix traži dekodiranje — kopija se tada pretvara u Opus.
                codec: if codec == AudioCodec::Copy && downmix != Downmix::Keep { AudioCodec::Opus } else { codec },
                bitrate: 0,
                downmix,
                language: e.language.or_else(|| a.language.clone()),
                title: None,
                // Izbačena traka nije default / forced.
                default: keep && e.default.unwrap_or(a.default),
                forced: keep && e.forced.unwrap_or(false),
            };
            r.bitrate = e.bitrate.unwrap_or_else(|| rules::opus_bitrate(r.out_channels()));
            // Naslov: ručni, inače iz izvora za kopiju, a za konverziju opis nove trake
            // („BTM TrueHD Atmos“ bi lagao kad je traka Opus).
            r.title = e.title.or_else(|| r.auto_title());
            r
        })
        .collect();
    // Preferences › Streams › Default Audio Fallback: nijedna zadržana traka nije
    // default (npr. default traka izvora je izbačena) → prva zadržana. Ne kad je
    // korisnik sam menjao Default oznake.
    let user_set_default = info.audio.iter().any(|a| s.track(a.index).default.is_some());
    if cfg.fallback_default_audio && !user_set_default && !audio.iter().any(|a| a.default) {
        if let Some(first) = audio.iter_mut().find(|a| a.keep) {
            first.default = true;
        }
    }
    let subtitles = info
        .subtitles
        .iter()
        .map(|t| {
            let e = s.track(t.index);
            let auto_keep = rules::auto_keep_subtitle(t, &cfg);
            let keep = e.keep.unwrap_or(auto_keep);
            ResolvedSubtitle {
                stream: t.clone(),
                keep,
                auto_keep,
                language: e.language.or_else(|| t.language.clone()),
                title: e.title.or_else(|| t.title.clone()),
                default: keep && e.default.unwrap_or(t.default),
                forced: keep && e.forced.unwrap_or(t.forced),
            }
        })
        .collect();
    Some(Resolved { video, audio, subtitles })
}

/// Dolby Vision ostaje samo ako je uključen, enkoder je SVT-AV1 (ffmpeg pravi AV1 DV
/// P10; x265 traži VBV — kasnije), izvor je HEVC sa DV i frame rate je poznat.
pub fn dovi_keep(v: &VideoStream, encoder: EncoderKind, on: bool) -> Option<DoviKeep> {
    let dv = v.hdr.dolby_vision.as_ref()?;
    if !on || encoder != EncoderKind::SvtAv1 || v.codec != "hevc" {
        return None;
    }
    Some(DoviKeep { mode: if dv.profile == 5 { 0 } else { 2 }, fps: v.fps_rational.clone()? })
}

/// Kratak opis za red u Queue tabu i traku posla.
pub fn describe(info: &MediaInfo, s: &JobSettings) -> String {
    let Some(r) = resolve(info, s) else { return "No video stream".into() };
    let v = &r.video;
    let mut parts = vec![format!("{} {} {} · {}", v.encoder.short(), v.encoder.quality_name(), v.crf, v.encoder.preset_label(v.preset))];
    if !v.ten_bit {
        parts.push("8-bit".into());
    }
    if v.film_grain > 0 {
        parts.push(format!("grain {}", v.film_grain));
    }
    if let Some((strength, octile)) = v.variance_boost {
        parts.push(format!("VB {strength}/{octile}"));
    }
    if !v.extra_params.is_empty() {
        parts.push(format!("+ {}", v.extra_params));
    }
    if v.deinterlace.is_some() {
        parts.push("deinterlace".into());
    }
    if v.dolby_vision.is_some() {
        parts.push("DV".into());
    }
    match (s.crop, s.crop_choice, v.crop) {
        (Crop::Detect, None, _) => parts.push("crop: auto".into()),
        (_, _, Some(c)) => parts.push(format!("crop {}×{}", c.w, c.h)),
        _ => {}
    }
    let audio = audio_summary(&r.audio);
    if !audio.is_empty() {
        parts.push(audio);
    }
    let subs = r.subtitles.iter().filter(|t| t.keep).count();
    if subs > 0 {
        parts.push(format!("{subs} sub{}", if subs == 1 { "" } else { "s" }));
    }
    parts.join(" · ")
}

fn audio_summary(audio: &[ResolvedAudio]) -> String {
    audio
        .iter()
        .filter(|a| a.keep)
        .map(|a| match a.codec {
            AudioCodec::Copy => format!("Copy {}", a.stream.codec_label()),
            _ => a.action_label(),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

// ---------------------------------------------------------------- izlaz

/// Folder izlaza: posao (Output kartica) → Preferences › Output (Custom folder) →
/// folder izvora (podrazumevano, kao mkv-processor).
pub fn output_dir(input: &Path, s: &JobSettings) -> PathBuf {
    s.output_dir
        .clone()
        .or_else(|| crate::settings::get().custom_output_folder())
        .unwrap_or_else(|| input.parent().unwrap_or(Path::new(".")).to_path_buf())
}

/// Ime po šablonu za redni broj `n` (mkv-processor `render_name`): `{name}` = ime,
/// `{n}` = broj; šablon bez `{n}` → `ime`, pa `ime_(2)`…
pub fn render_name(pattern: &str, name: &str, n: u32) -> String {
    let base = pattern.replace("{name}", name);
    if base.contains("{n}") {
        base.replace("{n}", &n.to_string())
    } else if n == 1 {
        base
    } else {
        format!("{base}_({n})")
    }
}

/// Ime izvora bez ekstenzije i bez postojećeg `_(N)` sufiksa („Film_(2)“ → „Film“).
fn clean_stem(input: &Path) -> String {
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "output".into());
    strip_number_suffix(&stem).unwrap_or(&stem).to_string()
}

/// „Film_(12)“ → „Film“; bez sufiksa → `None`.
pub fn strip_number_suffix(stem: &str) -> Option<&str> {
    let rest = stem.strip_suffix(')')?;
    let open = rest.rfind("_(")?;
    let digits = &rest[open + 2..];
    (open > 0 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then(|| &rest[..open])
}

/// Ime izlaza bez `.mkv`: ručno ime posla ili šablon iz Preferences sa prvim slobodnim
/// brojem u folderu izlaza.
pub fn output_name(input: &Path, s: &JobSettings) -> String {
    output_path(input, s).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Puna putanja izlaza. Ručno ime: `ime.mkv`, pa `ime_(2).mkv`…; šablon: prvi slobodan
/// `{n}` ≥ 1. Izvor se nikad ne prepisuje (postoji na disku, pa nije slobodan).
pub fn output_path(input: &Path, s: &JobSettings) -> PathBuf {
    let dir = output_dir(input, s);
    let (pattern, name) = match s.file_name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(manual) => ("{name}".to_string(), manual.to_string()),
        None => (crate::settings::get().output_name_pattern, clean_stem(input)),
    };
    for n in 1..10_000u32 {
        let path = dir.join(format!("{}.mkv", render_name(&pattern, &name, n)));
        if !path.exists() && path != input {
            return path;
        }
    }
    dir.join(format!("{name}_({}).mkv", std::process::id()))
}

// ---------------------------------------------------------------- komanda

pub fn build(info: &MediaInfo, s: &JobSettings, output: PathBuf) -> Result<EncodePlan, String> {
    let r = resolve(info, s).ok_or("No video stream")?;
    let v = &r.video;
    let src = &v.stream;
    let duration = info.duration.ok_or("Unknown duration")?;
    let part = PathBuf::from(format!("{}.part", output.display()));
    let mut warnings = Vec::new();

    let mut a: Vec<String> =
        ["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-progress", "pipe:1", "-nostats", "-stats_period", "0.5"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    a.push("-i".into());
    a.push(info.path.to_string_lossy().into_owned());

    // ---- video (Dolby Vision: ulaz 1 = HEVC tok sa prerađenim RPU-om iz pipe-a)
    let mut job = video_job(v);
    let dovi = v.dolby_vision.as_ref().map(|dk| {
        a.extend(["-f", "hevc", "-r", dk.fps.as_str(), "-i", "pipe:0"].map(String::from));
        a.extend(["-map".into(), "1:v:0".into()]);
        // `-dolbyvision 1`: libsvtav1 piše RPU iz kadrova (AV1 DV profil 10).
        if let Some(i) = job.codec_args.iter().position(|x| x == "-dolbyvision") {
            job.codec_args[i + 1] = "1".into();
        }
        let mut convert = vec!["-m".to_string(), dk.mode.to_string()];
        if v.crop.is_some() {
            // L5 (active area) izvora opisuje crne trake koje crop uklanja.
            convert.push("--crop".into());
        }
        convert.extend(["convert", "--discard", "-", "-o", "/dev/stdout"].map(String::from));
        DoviPipe {
            extract: vec![
                "-v".into(),
                "error".into(),
                "-nostdin".into(),
                "-i".into(),
                info.path.to_string_lossy().into_owned(),
                "-map".into(),
                format!("0:{}", src.index),
                "-c:v".into(),
                "copy".into(),
                "-bsf:v".into(),
                "hevc_mp4toannexb".into(),
                "-f".into(),
                "hevc".into(),
                "-".into(),
            ],
            convert,
        }
    });
    if dovi.is_none() {
        a.extend(["-map".into(), format!("0:{}", src.index)]);
    }
    if let Some(f) = job.encode_filter() {
        a.extend(["-filter:v:0".into(), f]);
    }
    if src.hdr.dolby_vision.is_some() && dovi.is_none() {
        warnings.push("Dolby Vision is not carried over — the output is HDR10 (base layer)".into());
    }
    let hdr = src.hdr.transfer.is_some();
    if hdr && !v.ten_bit {
        warnings.push("HDR in 8-bit — banding is likely".into());
    }
    a.extend(job.codec_args);
    // Boje izvora eksplicitno (neki remuxovi ih imaju samo u bitstream-u).
    let known = |v: &Option<String>| v.clone().filter(|s| !s.is_empty() && s != "unknown" && s != "reserved");
    for (flag, value) in [
        ("-color_primaries", known(&src.color.primaries)),
        ("-color_trc", known(&src.color.transfer)),
        ("-colorspace", known(&src.color.matrix)),
        ("-color_range", known(&src.color.range)),
    ] {
        if let Some(value) = value {
            a.extend([flag.to_string(), value]);
        }
    }
    clear_stale_tags(&mut a, "v:0");
    // Iz pipe-a nema oznaka trake izvora, pa se jezik / naslov tada uvek pišu.
    let (src_lang, src_title) = if dovi.is_some() { (None, None) } else { (src.language.clone(), src.title.clone()) };
    track_metadata(&mut a, "v:0", changed(&v.language, &src_lang), changed(&v.title, &src_title), None);
    let mut video = format!(
        "{} {} {} · {} · {}",
        v.encoder.label(),
        v.encoder.quality_name(),
        v.crf,
        v.encoder.preset_label(v.preset),
        if v.ten_bit { "10-bit" } else { "8-bit" }
    );
    if let Some((strength, octile)) = v.variance_boost {
        video.push_str(&format!(" · variance boost {strength}/{octile}"));
    }
    if let Some(c) = v.crop {
        video.push_str(&format!(" · crop {}×{}", c.w, c.h));
    }
    if v.deinterlace.is_some() {
        video.push_str(" · deinterlace");
    }
    if dovi.is_some() {
        video.push_str(" · Dolby Vision");
    } else if hdr {
        video.push_str(" · HDR10");
    }

    // ---- audio
    for (k, t) in r.audio.iter().filter(|t| t.keep).enumerate() {
        let spec = format!("a:{k}");
        a.extend(["-map".into(), format!("0:{}", t.stream.index), format!("-c:{spec}")]);
        match t.codec {
            AudioCodec::Copy => a.push("copy".into()),
            AudioCodec::Opus => {
                a.extend(["libopus".into(), format!("-b:{spec}"), format!("{}k", t.bitrate)]);
                if rules::is_atmos(&t.stream) {
                    warnings.push(format!("Atmos objects are lost in audio track {} (Opus)", k + 1));
                }
            }
            AudioCodec::Flac => a.push("flac".into()),
        }
        if t.codec != AudioCodec::Copy {
            if let Some(ch) = t.downmix.channels() {
                a.extend([format!("-ac:{spec}"), ch.to_string()]);
            } else if t.codec == AudioCodec::Opus {
                // libopus ne prima 5.1(side) / 7.1(wide) — preslikaj na standardni raspored.
                if let Some(layout) = opus_layout(&t.stream) {
                    a.extend([format!("-filter:{spec}"), format!("aformat=channel_layouts={layout}")]);
                }
            }
            clear_stale_tags(&mut a, &spec);
        }
        let flags = ((t.default, t.forced) != (t.stream.default, false)).then_some((t.default, t.forced));
        track_metadata(&mut a, &spec, changed(&t.language, &t.stream.language), changed(&t.title, &t.stream.title), flags);
    }

    // ---- titlovi (mov_text iz MP4 → SRT; ostalo kopija)
    for (k, t) in r.subtitles.iter().filter(|t| t.keep).enumerate() {
        let spec = format!("s:{k}");
        let c = if t.stream.codec == "mov_text" { "srt" } else { "copy" };
        a.extend(["-map".into(), format!("0:{}", t.stream.index), format!("-c:{spec}"), c.into()]);
        let flags = ((t.default, t.forced) != (t.stream.default, t.stream.forced)).then_some((t.default, t.forced));
        track_metadata(&mut a, &spec, changed(&t.language, &t.stream.language), changed(&t.title, &t.stream.title), flags);
    }

    // ---- prilozi (fontovi za ASS), poglavlja, metapodaci
    a.extend(["-map", "0:t?", "-c:t", "copy", "-map_metadata", "0", "-map_chapters", "0"].map(String::from));
    if let Some(title) = &s.container_title {
        a.extend(["-metadata".into(), format!("title={title}")]);
    }
    a.extend(["-f".into(), "matroska".into(), part.to_string_lossy().into_owned()]);

    Ok(EncodePlan { args: a, output, part, duration, video, audio: audio_summary(&r.audio), warnings, dovi })
}

/// Video deo komande (filter + enkoder) — isti za pravi enkod i test enkode analize.
/// Deinterlace ide pre crop-a.
pub fn video_job(v: &ResolvedVideo) -> VideoJob {
    let src = &v.stream;
    let mut filters = Vec::new();
    if let Some(order) = v.deinterlace {
        let parity = if order == FieldOrder::Bff { "bff" } else { "tff" };
        filters.push(format!("bwdif=mode=send_frame:parity={parity}:deint=all"));
    }
    if let Some(c) = v.crop {
        filters.push(c.ffmpeg_filter());
    }
    let fps = src.fps.unwrap_or(24.0);
    let params = VideoParams {
        crf: v.crf,
        preset: v.preset,
        film_grain: v.film_grain,
        tune: v.tune,
        ten_bit: v.ten_bit,
        keyint: ((fps * v.keyint_secs as f64).round() as u32).max(1),
        hdr: src.hdr.transfer.is_some(),
        mastering: src.hdr.mastering.clone(),
        content_light: src.hdr.content_light,
        variance_boost: v.variance_boost,
        extra: v.extra_params.clone(),
    };
    VideoJob {
        filter: (!filters.is_empty()).then(|| filters.join(",")),
        upload: v.encoder.is_hw().then(|| super::hw_upload(v.ten_bit)),
        codec_args: v.encoder.encoder().video_args(&params),
        key: video_key(v),
        speed_bucket: crate::speed::bucket(v.encoder, v.preset, v.stream.height),
    }
}

/// Opis video podešavanja koja utiču na veličinu i brzinu (ključ procene).
pub fn video_key(v: &ResolvedVideo) -> String {
    format!(
        "{} CRF {} · {} · grain {} · tune {} · vb {:?} · extra {} · {} · crop {} · deint {}",
        v.encoder.label(),
        v.crf,
        v.encoder.preset_label(v.preset),
        v.film_grain,
        v.tune,
        v.variance_boost,
        v.extra_params,
        if v.ten_bit { "10-bit" } else { "8-bit" },
        v.crop.map(|c| format!("{}×{}", c.w, c.h)).unwrap_or_else(|| "none".into()),
        v.deinterlace.is_some()
    )
}

/// Razrešena vrednost koja se razlikuje od izvora (`""` = obriši).
fn changed(resolved: &Option<String>, source: &Option<String>) -> Option<String> {
    (resolved != source).then(|| resolved.clone().unwrap_or_default())
}

/// Jezik, naslov i default/forced oznaka — samo ono što se razlikuje od izvora (ručna
/// izmena ili pravilo iz Preferences); ostalo ffmpeg prenosi iz izvora.
fn track_metadata(a: &mut Vec<String>, spec: &str, language: Option<String>, title: Option<String>, flags: Option<(bool, bool)>) {
    if let Some(l) = language {
        a.extend([format!("-metadata:s:{spec}"), format!("language={l}")]);
    }
    if let Some(t) = title {
        a.extend([format!("-metadata:s:{spec}"), format!("title={t}")]);
    }
    if let Some((default, forced)) = flags {
        let flags: Vec<&str> = [default.then_some("default"), forced.then_some("forced")].into_iter().flatten().collect();
        a.extend([format!("-disposition:{spec}"), if flags.is_empty() { "0".into() } else { flags.join("+") }]);
    }
}

fn clear_stale_tags(a: &mut Vec<String>, spec: &str) {
    for t in STALE_TAGS {
        a.push(format!("-metadata:s:{spec}"));
        a.push(format!("{t}="));
    }
}

fn opus_layout(a: &AudioStream) -> Option<&'static str> {
    let layout = a.layout.as_deref().unwrap_or("");
    match a.channels {
        Some(6) if layout != "5.1" => Some("5.1"),
        Some(8) if layout != "7.1" => Some("7.1"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::{ContentLight, HdrInfo, Transfer};

    fn info() -> MediaInfo {
        MediaInfo {
            path: "/v/Film.mkv".into(),
            duration: Some(100.0),
            video: vec![VideoStream { index: 0, width: 1920, height: 1080, fps: Some(23.976), ..Default::default() }],
            audio: vec![
                AudioStream {
                    index: 1,
                    codec: "truehd".into(),
                    channels: Some(8),
                    profile: Some("Dolby TrueHD + Dolby Atmos".into()),
                    language: Some("eng".into()),
                    ..Default::default()
                },
                AudioStream {
                    index: 2,
                    codec: "ac3".into(),
                    channels: Some(6),
                    layout: Some("5.1(side)".into()),
                    language: Some("eng".into()),
                    ..Default::default()
                },
            ],
            subtitles: vec![SubtitleStream {
                index: 3,
                codec: "hdmv_pgs_subtitle".into(),
                language: Some("srp".into()),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn has(args: &[String], pair: &[&str]) -> bool {
        args.windows(pair.len()).any(|w| w.iter().zip(pair).all(|(a, b)| a == b))
    }

    #[test]
    fn sdr_movie() {
        let mut s = JobSettings { crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }), ..Default::default() };
        // Ista jezik kao TrueHD — po pravilu „jedna traka po jeziku“ bi bila izbačena.
        s.edit_track(2, |t| t.keep = Some(true));
        let p = build(&info(), &s, "/v/AV1/Film.mkv".into()).unwrap();
        let a = &p.args;
        assert!(has(a, &["-map", "0:0"]));
        assert!(has(a, &["-filter:v:0", "crop=1920:800:0:140"]));
        assert!(has(a, &["-c:v", "libsvtav1", "-preset", "5", "-crf", "28"]));
        assert!(has(a, &["-pix_fmt", "yuv420p10le"]));
        assert!(has(a, &["-g", "240"]));
        assert!(has(a, &["-map", "0:1", "-c:a:0", "copy"]));
        assert!(has(a, &["-map", "0:2", "-c:a:1", "libopus", "-b:a:1", "384k"]));
        assert!(has(a, &["-filter:a:1", "aformat=channel_layouts=5.1"]));
        assert!(has(a, &["-metadata:s:a:1", "title=Opus 5.1 · 384 kb/s"]));
        // Kopija zadržava naslov izvora (ne piše se); izbačena traka isto.
        assert!(!a.iter().any(|x| x == "-metadata:s:a:0"));
        let mut s = JobSettings::default();
        s.edit_track(2, |t| t.keep = Some(false));
        let r = resolve(&info(), &s).unwrap();
        assert_eq!(r.audio[1].title, None);
        assert!(has(a, &["-map", "0:3", "-c:s:0", "copy"]));
        assert!(has(a, &["-dolbyvision", "0"]));
        // Nijedna audio traka nije default → prva zadržana (Default Audio Fallback).
        assert!(has(a, &["-disposition:a:0", "default"]));
        assert_eq!(a.iter().filter(|x| x.starts_with("-disposition")).count(), 1);
        assert_eq!(a.last().unwrap(), "/v/AV1/Film.mkv.part");
        assert!(!a.iter().any(|x| x.contains("enable-hdr")));
        assert_eq!(p.audio, "Copy TrueHD Atmos + Opus 384k");
    }

    #[test]
    fn hdr_params_and_drop() {
        let mut i = info();
        i.video[0].hdr = HdrInfo {
            transfer: Some(Transfer::Pq),
            content_light: Some(ContentLight { max_cll: 1000, max_fall: 400 }),
            ..Default::default()
        };
        i.video[0].height = 2160;
        let mut s = JobSettings::default();
        s.edit_track(1, |t| t.keep = Some(false));
        s.edit_track(2, |t| t.keep = Some(true));
        s.edit_track(3, |t| t.keep = Some(false));
        let p = build(&i, &s, "/v/AV1/Film.mkv".into()).unwrap();
        let params = p.args.iter().position(|x| x == "-svtav1-params").map(|i| &p.args[i + 1]).unwrap();
        assert!(!params.contains("enable-hdr"));
        assert!(params.contains("content-light=1000,400"));
        // HDR: CRF iz Preferences (HDR), ne po rezoluciji (4K SDR bi bio 30).
        assert!(has(&p.args, &["-crf", "23"]));
        assert!(params.contains("enable-variance-boost=1:variance-boost-strength=2:variance-octile=6"));
        // Puna analiza se za HDR ne koristi.
        let mut s2 = s.clone();
        s2.detected.quality = Some(crate::queue::settings::FoundCrf::new(EncoderKind::SvtAv1, 31, rules::target_vmaf()));
        assert!(has(&build(&i, &s2, "/v/AV1/Film.mkv".into()).unwrap().args, &["-crf", "23"]));
        // Izbačena traka 1 → Opus je jedina, a:0.
        assert!(has(&p.args, &["-map", "0:2", "-c:a:0", "libopus"]));
        assert!(!has(&p.args, &["-map", "0:1"]));
        assert!(!has(&p.args, &["-map", "0:3"]));
    }

    #[test]
    fn variance_boost_and_extra() {
        // Podrazumevano: VB 2/6 za SVT-AV1, opisano u redu.
        let p = build(&info(), &JobSettings::default(), "/v/AV1/Film.mkv".into()).unwrap();
        let params = p.args.iter().position(|x| x == "-svtav1-params").map(|i| p.args[i + 1].clone()).unwrap();
        assert_eq!(params, "tune=0:film-grain=0:enable-variance-boost=1:variance-boost-strength=2:variance-octile=6");
        assert!(describe(&info(), &JobSettings::default()).contains("VB 2/6"));
        // Po poslu: isključen VB, dodatni parametri očišćeni, na kraju.
        let s = JobSettings { variance_boost: Some(false), extra_params: Some(" enable-qm=1 :: qm-min=8 ".into()), ..Default::default() };
        let p = build(&info(), &s, "/v/AV1/Film.mkv".into()).unwrap();
        let params = p.args.iter().position(|x| x == "-svtav1-params").map(|i| p.args[i + 1].clone()).unwrap();
        assert_eq!(params, "tune=0:film-grain=0:enable-qm=1:qm-min=8");
        // Jačina / octile po poslu; ključ procene se menja.
        let s = JobSettings { vb_strength: Some(3), vb_octile: Some(7), ..Default::default() };
        let r = resolve(&info(), &s).unwrap();
        assert_eq!(r.video.variance_boost, Some((3, 7)));
        assert_ne!(video_key(&r.video), video_key(&resolve(&info(), &JobSettings::default()).unwrap().video));
        // x265: dodatni parametri u -x265-params.
        let s = JobSettings { encoder: Some(EncoderKind::X265), extra_params: Some("aq-mode=3:no-sao=1".into()), ..Default::default() };
        let p = build(&info(), &s, "/v/HEVC/Film.mkv".into()).unwrap();
        assert!(p.args.iter().any(|x| x == "log-level=error:aq-mode=3:no-sao=1"));
    }

    #[test]
    fn manual_edits() {
        let mut s = JobSettings {
            crf: Some(22),
            preset: Some(3),
            film_grain: Some(8),
            ten_bit: Some(false),
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            crop_choice: Some(CropChoice::Off),
            container_title: Some("Antz (1998)".into()),
            ..Default::default()
        };
        s.edit_track(1, |t| {
            t.codec = Some(AudioCodec::Opus);
            t.downmix = Some(Downmix::Stereo);
            t.language = Some("srp".into());
            t.title = Some("Glavni & 2.0".into());
            t.default = Some(true);
        });
        s.edit_track(2, |t| {
            t.keep = Some(true);
            t.codec = Some(AudioCodec::Flac);
        });
        s.edit_track(3, |t| t.forced = Some(true));
        let p = build(&info(), &s, "/v/AV1/Film.mkv".into()).unwrap();
        let a = &p.args;
        assert!(has(a, &["-preset", "3", "-crf", "22", "-pix_fmt", "yuv420p"]));
        assert!(a.iter().any(|x| x.contains("film-grain=8")));
        assert!(!a.iter().any(|x| x.starts_with("-filter:v")));
        // Atmos → Opus 2.0: bitrate po izlaznim kanalima, downmix, upozorenje.
        assert!(has(a, &["-map", "0:1", "-c:a:0", "libopus", "-b:a:0", "192k", "-ac:a:0", "2"]));
        assert!(has(a, &["-metadata:s:a:0", "language=srp"]));
        assert!(has(a, &["-metadata:s:a:0", "title=Glavni & 2.0"]));
        assert!(has(a, &["-disposition:a:0", "default"]));
        assert!(has(a, &["-map", "0:2", "-c:a:1", "flac"]));
        // Konvertovana traka bez ručnog naslova dobija opis nove trake.
        assert!(has(a, &["-metadata:s:a:1", "title=FLAC 5.1"]));
        assert!(has(a, &["-disposition:s:0", "forced"]));
        assert!(has(a, &["-metadata", "title=Antz (1998)"]));
        assert_eq!(p.warnings.len(), 1);
    }

    #[test]
    fn dolby_vision_kept() {
        let mut i = info();
        i.video[0].codec = "hevc".into();
        i.video[0].fps_rational = Some("24000/1001".into());
        i.video[0].hdr = HdrInfo {
            transfer: Some(Transfer::Pq),
            dolby_vision: Some(crate::media::probe::DoviConfig { profile: 7, level: 6, compat_id: 6, has_el: true }),
            ..Default::default()
        };
        // Podrazumevano isključeno: HDR10, bez pipe-a.
        let p = build(&i, &JobSettings::default(), "/v/Film_(1).mkv".into()).unwrap();
        assert!(p.dovi.is_none() && has(&p.args, &["-dolbyvision", "0"]) && has(&p.args, &["-map", "0:0"]));
        // Uključeno + crop: ulaz 1 iz pipe-a, `-dolbyvision 1`, dovi_tool P8.1 + --crop.
        let s = JobSettings {
            dolby_vision: Some(true),
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            ..Default::default()
        };
        let p = build(&i, &s, "/v/Film_(1).mkv".into()).unwrap();
        let a = &p.args;
        assert!(has(a, &["-f", "hevc", "-r", "24000/1001", "-i", "pipe:0", "-map", "1:v:0"]));
        assert!(!has(a, &["-map", "0:0"]));
        assert!(has(a, &["-dolbyvision", "1"]));
        // Audio i dalje iz izvora (ulaz 0).
        assert!(has(a, &["-map", "0:1", "-c:a:0", "copy"]));
        let d = p.dovi.unwrap();
        assert_eq!(d.convert, ["-m", "2", "--crop", "convert", "--discard", "-", "-o", "/dev/stdout"]);
        assert!(has(&d.extract, &["-map", "0:0", "-c:v", "copy", "-bsf:v", "hevc_mp4toannexb", "-f", "hevc", "-"]));
        assert!(p.video.contains("Dolby Vision") && describe(&i, &s).contains("DV"));
        // x265: DV se ne zadržava.
        let s = JobSettings { dolby_vision: Some(true), encoder: Some(EncoderKind::X265), ..Default::default() };
        assert!(build(&i, &s, "/v/Film_(1).mkv".into()).unwrap().dovi.is_none());
    }

    #[test]
    fn vaapi_gpu() {
        let s = JobSettings {
            encoder: Some(EncoderKind::VaapiAv1),
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            dolby_vision: Some(true),
            ..Default::default()
        };
        let p = build(&info(), &s, "/v/Film_(1).mkv".into()).unwrap();
        let a = &p.args;
        // CPU crop, pa upload na GPU (10-bit → p010); CQP sa QP iz Preferences (HD 70).
        assert!(has(a, &["-filter:v:0", "crop=1920:800:0:140,format=p010,hwupload"]));
        assert!(has(a, &["-filter_hw_device", "va", "-c:v", "av1_vaapi", "-rc_mode:v", "CQP", "-global_quality:v", "70", "-compression_level:v", "1"]));
        // Bez `:v` bi važile i za audio: libopus odbija `-global_quality`.
        assert!(!a.iter().any(|x| x == "-global_quality" || x == "-compression_level" || x == "-rc_mode"));
        assert!(!a.iter().any(|x| x == "-pix_fmt" || x == "-svtav1-params" || x == "-dolbyvision"));
        assert!(p.dovi.is_none());
        assert!(describe(&info(), &s).starts_with("AV1 (GPU) QP 70 · speed"));
        // 8-bit → nv12; preset quality → compression_level 7; VMAF referenca bez upload-a.
        let s = JobSettings { encoder: Some(EncoderKind::VaapiAv1), ten_bit: Some(false), preset: Some(1), ..Default::default() };
        let r = resolve(&info(), &s).unwrap();
        let job = video_job(&r.video);
        assert_eq!(job.filter, None);
        assert_eq!(job.encode_filter().as_deref(), Some("format=nv12,hwupload"));
        assert!(has(&job.codec_args, &["-compression_level:v", "7"]));
        assert_eq!(r.video.film_grain, 0);
        assert_eq!(r.video.variance_boost, None);
    }

    #[test]
    fn x265_hdr() {
        let mut i = info();
        i.video[0].hdr = HdrInfo {
            transfer: Some(Transfer::Pq),
            content_light: Some(ContentLight { max_cll: 1000, max_fall: 400 }),
            mastering: Some(crate::media::probe::MasteringDisplay {
                red: (0.68, 0.32),
                green: (0.265, 0.69),
                blue: (0.15, 0.06),
                white: (0.3127, 0.329),
                max_lum: 1000.0,
                min_lum: 0.0001,
            }),
            ..Default::default()
        };
        let s = JobSettings { encoder: Some(EncoderKind::X265), ..Default::default() };
        let p = build(&i, &s, "/v/HEVC/Film.mkv".into()).unwrap();
        assert!(has(&p.args, &["-c:v", "libx265", "-preset", "slow", "-crf", "20"]));
        let params = p.args.iter().position(|x| x == "-x265-params").map(|i| &p.args[i + 1]).unwrap();
        assert!(params.contains("hdr10=1"));
        assert!(params.contains("master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)"));
        assert!(params.contains("max-cll=1000,400"));
        assert!(!p.args.iter().any(|x| x == "-svtav1-params" || x == "-dolbyvision"));
        assert!(!params.contains("variance"));
        assert_eq!(output_dir(Path::new("/v/Film.mkv"), &s), PathBuf::from("/v"));
    }

    #[test]
    fn auto_track_selection() {
        // Podrazumevana pravila: audio en (+ default traka), titlovi sr/hr/en, bez naslova videa.
        let mut i = info();
        i.video[0].title = Some("Film.2020.1080p.BluRay".into());
        i.audio[0].language = Some("ger".into());
        i.audio.push(AudioStream { index: 4, codec: "ac3".into(), language: Some("eng".into()), title: Some("Commentary".into()), ..Default::default() });
        i.subtitles.push(SubtitleStream { index: 5, codec: "subrip".into(), language: Some("slv".into()), default: true, ..Default::default() });
        let r = resolve(&i, &JobSettings::default()).unwrap();
        assert_eq!(r.audio.iter().map(|a| a.keep).collect::<Vec<_>>(), vec![false, true, false]);
        assert_eq!(r.subtitles.iter().map(|t| t.keep).collect::<Vec<_>>(), vec![true, false]);
        let p = build(&i, &JobSettings::default(), "/v/AV1/Film.mkv".into()).unwrap();
        assert!(!has(&p.args, &["-map", "0:1"]) && !has(&p.args, &["-map", "0:4"]) && !has(&p.args, &["-map", "0:5"]));
        assert!(has(&p.args, &["-map", "0:2", "-c:a:0", "libopus"]));
        assert!(has(&p.args, &["-disposition:a:0", "default"]));
        assert!(has(&p.args, &["-metadata:s:v:0", "title="]));
        // Ručno: zadrži nemački → ostaje, i dalje Auto za ostale.
        let mut s = JobSettings::default();
        s.edit_track(1, |t| t.keep = Some(true));
        assert!(resolve(&i, &s).unwrap().audio[0].keep);
    }

    #[test]
    fn analysis_drives_auto_values() {
        use crate::media::analysis::{FieldOrder, Interlace, NoiseLevel};
        use crate::queue::settings::Detected;
        let mut s = JobSettings {
            detected: Detected {
                interlace: Some(Interlace { order: FieldOrder::Bff, tff: 0, bff: 900, progressive: 100, undetermined: 0 }),
                noise: Some(NoiseLevel::Moderate),
                quality: Some(crate::queue::settings::FoundCrf::new(EncoderKind::SvtAv1, 33, rules::target_vmaf())),
            },
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            ..Default::default()
        };
        let p = build(&info(), &s, "/v/AV1/Film.mkv".into()).unwrap();
        // Deinterlace pre crop-a, redosled polja iz analize; CRF iz pune analize; zrno iz šuma.
        assert!(has(&p.args, &["-filter:v:0", "bwdif=mode=send_frame:parity=bff:deint=all,crop=1920:800:0:140"]));
        assert!(has(&p.args, &["-crf", "33"]));
        assert!(p.args.iter().any(|x| x.contains("film-grain=8")));
        // CRF iz pune analize ne važi za drugi enkoder; x265 dobija tune grain.
        s.encoder = Some(EncoderKind::X265);
        let p = build(&info(), &s, "/v/HEVC/Film.mkv".into()).unwrap();
        assert!(has(&p.args, &["-crf", "21", "-pix_fmt"]));
        assert!(has(&p.args, &["-tune", "grain"]));
        // Ručno isključen deinterlace.
        s.deinterlace = Some(false);
        let p = build(&info(), &s, "/v/HEVC/Film.mkv".into()).unwrap();
        assert!(has(&p.args, &["-filter:v:0", "crop=1920:800:0:140"]));
    }

    #[test]
    fn output_paths() {
        let mut s = JobSettings::default();
        let input = Path::new("/nonexistent/v/Film.mkv");
        // Podrazumevano (Preferences › Output): folder izvora, šablon {name}_({n}).
        assert_eq!(output_path(input, &s), PathBuf::from("/nonexistent/v/Film_(1).mkv"));
        assert_eq!(output_path(Path::new("/nonexistent/v/Film_(3).mkv"), &s), PathBuf::from("/nonexistent/v/Film_(1).mkv"));
        s.output_dir = Some("/nonexistent/out".into());
        s.file_name = Some("Antz (1998)".into());
        assert_eq!(output_path(input, &s), PathBuf::from("/nonexistent/out/Antz (1998).mkv"));
        // Isti folder i ime kao izvor → nikad preko izvora.
        s.output_dir = Some("/nonexistent/v".into());
        s.file_name = Some("Film".into());
        assert_eq!(output_path(input, &s), PathBuf::from("/nonexistent/v/Film_(2).mkv"));
    }

    #[test]
    fn name_rendering() {
        assert_eq!(render_name("{name}_({n})", "Movie", 3), "Movie_(3)");
        assert_eq!(render_name("{name} [{n}] remux", "Movie", 1), "Movie [1] remux");
        assert_eq!(render_name("{name}.av1", "Movie", 1), "Movie.av1");
        assert_eq!(render_name("{name}.av1", "Movie", 2), "Movie.av1_(2)");
        assert_eq!(strip_number_suffix("Film_(12)"), Some("Film"));
        assert_eq!(strip_number_suffix("Film (12)"), None);
        assert_eq!(strip_number_suffix("_(1)"), None);
        assert_eq!(strip_number_suffix("Film_()"), None);
    }
}
