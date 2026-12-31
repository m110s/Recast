//! Od izvora (`MediaInfo`) + podešavanja posla do ffmpeg komande. Čista funkcija
//! (bez procesa), da se argumenti testiraju. `resolve` razrešava Auto vrednosti —
//! isti rezultat prikazuju kartice Video / Tracks / Output.
//!
//! Izlaz: MKV (podrazumevano u `AV1/` pored originala, isto ime); piše se u `.part`
//! koji se preimenuje tek kad enkod uspe. Original se ne dira.

use std::path::{Path, PathBuf};

use super::{
    EncoderKind, VideoParams,
    naming::{self, NameParts},
    rules,
};
use crate::{
    media::{
        MediaInfo,
        frames::CropRect,
        probe::{AudioStream, SubtitleStream, VideoStream},
    },
    media::analysis::{FieldOrder, VideoJob},
    queue::settings::{AudioCodec, Chapters, Container, Crop, CropChoice, Downmix, JobSettings},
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
    /// Frame rate videa — napredak i ETA se računaju iz enkodiranih kadrova (`frame`), ne iz
    /// ffmpeg-ovog `out_time` (to je najdalji tok; sa DV pipe-om audio beži minutima napred).
    pub fps: Option<f64>,
    /// „SVT-AV1 CRF 28 · preset 5 · 10-bit · crop 1920×800“.
    pub video: String,
    /// „Opus 384k + Copy TrueHD Atmos“.
    pub audio: String,
    /// Napomene (DV → HDR10, Atmos, HDR u 8-bit). U UI-ju se ne ponavljaju posle enkoda
    /// (vide se u Analysis / Tracks dok se posao podešava) — ostaju za testove i dijagnozu.
    #[allow(dead_code)]
    pub warnings: Vec<String>,
    /// Dolby Vision: `args` je prolaz 1 — samo video iz pipe-a (ffmpeg → dovi_tool →
    /// stdin) u `video_tmp`; prolaz 2 (`mux`) spaja taj video (kopija) sa audiom,
    /// titlovima i poglavljima iz izvora u `part`.
    pub dovi: Option<DoviPipe>,
    pub mux: Option<Vec<String>>,
    pub video_tmp: Option<PathBuf>,
    /// Napravljena poglavlja — fajl se piše pre pokretanja (ulaz `-f ffmetadata`).
    pub chapters_file: Option<ChaptersFile>,
}

/// Pipe za Dolby Vision: `extract` (ffmpeg, HEVC tok bez enkoda) | `convert` (dovi_tool:
/// RPU → P8.1 bez NLQ / EL, L5 na 0 posle crop-a) | glavni ffmpeg (`-f hevc -i pipe:0`).
/// ffmpeg sam ne menja RPU (prenosi NLQ iz P7 FEL i L5 izvora i posle crop-a).
#[derive(Debug, Clone, PartialEq)]
pub struct DoviPipe {
    pub extract: Vec<String>,
    pub convert: Vec<String>,
    /// Isto za ugrađenu obradu (`dovi::convert`, Windows).
    pub mode: u8,
    pub crop: bool,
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
    /// `film-grain-denoise=1` (samo uz film_grain > 0).
    pub grain_denoise: bool,
    pub tune: u8,
    pub ten_bit: bool,
    pub keyint_secs: u32,
    /// SVT-AV1 Variance Boost (jačina, octile); `None` = isključen ili x265.
    pub variance_boost: Option<(u8, u8)>,
    /// Dodatni parametri enkodera (očišćeni, `key=value:…`).
    pub extra_params: String,
    /// Crop koji se primenjuje (`None` = bez crop-a).
    pub crop: Option<CropRect>,
    /// Smanjena slika (širina, visina) posle crop-a; `None` = 1:1.
    pub scale: Option<(u32, u32)>,
    /// Deinterlace (bwdif) sa redosledom polja (`None` = progresivno / isključeno).
    pub deinterlace: Option<FieldOrder>,
    /// Dolby Vision se zadržava (samo SVT-AV1, HEVC izvor sa DV, uključeno u kartici Video).
    pub dolby_vision: Option<DoviKeep>,
    pub language: Option<String>,
    pub title: Option<String>,
}

impl ResolvedVideo {
    /// Slika posle crop-a, pre smanjenja.
    pub fn cropped_size(&self) -> (u32, u32) {
        self.crop.map(|c| (c.w, c.h)).unwrap_or((self.stream.width, self.stream.height))
    }

    /// Slika izlaza.
    pub fn out_size(&self) -> (u32, u32) {
        self.scale.unwrap_or_else(|| self.cropped_size())
    }

    /// Visina za CRF / QP po rezoluciji i grupu brzine: visina izvora, a kad se slika
    /// smanjuje — nova visina.
    pub fn tier_height(&self) -> u32 {
        self.scale.map(|(_, h)| h).unwrap_or(self.stream.height)
    }
}

/// Klase za smanjenje rezolucije (kartica Video › Resolution), od najveće.
pub const SCALE_CLASSES: &[u32] = &[1440, 1080, 720, 576, 480];

/// Visina 16:9 slike iste klase: šira slika se meri širinom („3840×1608“ → 2160).
fn class_height(w: u32, h: u32) -> f64 {
    (h as f64).max(w as f64 * 9.0 / 16.0)
}

/// Klasa rezolucije slike: 2160 / 1440 / 1080 / 720 / 576 / 480, inače sama visina.
pub fn res_class(w: u32, h: u32) -> u32 {
    let c = class_height(w, h);
    match c {
        c if c >= 1800.0 => 2160,
        c if c >= 1300.0 => 1440,
        c if c >= 900.0 => 1080,
        c if c >= 650.0 => 720,
        c if c >= 540.0 => 576,
        c if c >= 440.0 => 480,
        c => (c.round() as u32) & !1,
    }
}

/// „2160p“ za ime izlaza.
pub fn res_label(w: u32, h: u32) -> String {
    format!("{}p", res_class(w, h))
}

/// Slika smanjena na klasu `class` (parne dimenzije, ista razmera); `None` kad klasa nije
/// manja od slike — nema uvećanja.
pub fn scaled_size(w: u32, h: u32, class: u32) -> Option<(u32, u32)> {
    if w == 0 || h == 0 || class >= res_class(w, h) {
        return None;
    }
    let f = class as f64 / class_height(w, h);
    let even = |x: f64| (((x / 2.0).round() as u32) * 2).max(2);
    Some((even(w as f64 * f), even(h as f64 * f)))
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
    /// Poglavlja izlaza (`Copy` samo kad izvor ima poglavlja).
    pub chapters: Chapters,
    /// Predlog (Preferences) — `chapters` različit od njega = ručna izmena.
    pub auto_chapters: Chapters,
    pub container: Container,
}

/// Počeci napravljenih poglavlja na svakih `minutes` (sekunde). Poslednje poglavlje kraće
/// od minuta se ne pravi; jedno poglavlje nema smisla — prazno.
pub fn generated_chapters(duration: f64, minutes: u32) -> Vec<f64> {
    let step = minutes.max(1) as f64 * 60.0;
    let mut starts = Vec::new();
    let mut t = 0.0;
    while t == 0.0 || t < duration - 60.0 {
        starts.push(t);
        t += step;
    }
    if starts.len() < 2 { Vec::new() } else { starts }
}

/// FFMETADATA sa poglavljima („Chapter 01“…) za `-f ffmetadata -i`.
pub fn chapters_ffmetadata(starts: &[f64], duration: f64) -> String {
    let ms = |s: f64| (s * 1000.0).round() as u64;
    let mut out = String::from(";FFMETADATA1\n");
    for (i, start) in starts.iter().enumerate() {
        let end = starts.get(i + 1).copied().unwrap_or(duration);
        out.push_str(&format!("[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle=Chapter {:02}\n", ms(*start), ms(end), i + 1));
    }
    out
}

/// Fajl sa napravljenim poglavljima (keš izvora; piše ga enkod pre pokretanja ffmpeg-a).
#[derive(Debug, Clone, PartialEq)]
pub struct ChaptersFile {
    pub path: PathBuf,
    pub content: String,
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
    let container = s.container.unwrap_or_default();
    let mp4 = container == Container::Mp4;
    let ve = s.track(v.index);
    let encoder = s.encoder.unwrap_or_else(|| rules::auto_encoder(s));
    let (cw, ch) = crop.map(|c| (c.w, c.h)).unwrap_or((v.width, v.height));
    let scale = s.scale.and_then(|class| scaled_size(cw, ch, class));
    let tier_height = scale.map(|(_, h)| h).unwrap_or(v.height);
    let denoise = rules::grain_denoise(s);
    let film_grain = if encoder.has_film_grain() { s.film_grain.unwrap_or_else(|| rules::auto_film_grain(&s.detected, denoise)) } else { 0 };
    let video = ResolvedVideo {
        stream: v.clone(),
        encoder,
        crf: s.crf.unwrap_or_else(|| rules::auto_crf(encoder, v, &s.detected, denoise, tier_height)).min(encoder.max_crf()),
        preset: s.preset.unwrap_or_else(|| rules::default_preset(encoder)).min(encoder.max_preset()),
        film_grain,
        // Bez sinteze se zrno ni ne uklanja.
        grain_denoise: film_grain > 0 && denoise,
        tune: s.tune.unwrap_or_else(|| rules::auto_tune(encoder, &s.detected)),
        ten_bit: s.ten_bit.unwrap_or(rules::DEFAULT_TEN_BIT),
        keyint_secs: s.keyint_secs.unwrap_or(rules::DEFAULT_KEYINT_SECS),
        variance_boost: (encoder == EncoderKind::SvtAv1)
            .then(|| {
                let on = s.variance_boost.unwrap_or_else(|| rules::auto_variance_boost(&s.detected));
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
        scale,
        deinterlace: s.deinterlace.unwrap_or_else(|| rules::auto_deinterlace(&s.detected)).then(|| {
            // Redosled polja iz analize; bez nje (ručno uključen) — gornje prvo.
            match s.detected.interlace.map(|i| i.order) {
                Some(FieldOrder::Bff) => FieldOrder::Bff,
                _ => FieldOrder::Tff,
            }
        }),
        // MP4: bez DV (zapis DV konfiguracije u MP4 nije proveren) — HDR10 osnova.
        dolby_vision: dovi_keep(v, encoder, s.dolby_vision.unwrap_or(false) && !mp4),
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
            // Downmix traži dekodiranje — kopija se tada pretvara (Opus, bez libopus-a FLAC);
            // ručni Opus bez libopus-a → kopija (ili FLAC uz downmix).
            let opus = crate::system::opus();
            let codec = match (codec, downmix != Downmix::Keep) {
                (AudioCodec::Copy, true) | (AudioCodec::Opus, true) if !opus => AudioCodec::Flac,
                (AudioCodec::Copy, true) => AudioCodec::Opus,
                (AudioCodec::Opus, false) if !opus => AudioCodec::Copy,
                (c, _) => c,
            };
            // MP4 ne prima TrueHD (i sl.) — kopija postaje Opus.
            let codec = rules::container_codec(codec, a, container);
            let keep = e.keep.unwrap_or(auto_keep);
            let mut r = ResolvedAudio {
                stream: a.clone(),
                keep,
                auto_keep,
                codec,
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
            // MP4: titlovi izvora (PGS, ASS, SRT) ne idu u MP4 bez pretvaranja — izbacuju se svi.
            let auto_keep = !mp4 && rules::auto_keep_subtitle(t, &cfg);
            let keep = !mp4 && e.keep.unwrap_or(auto_keep);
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
    let source_has = info.chapters > 0;
    let auto_chapters = rules::auto_chapters(source_has);
    let chapters = match s.chapters.unwrap_or(auto_chapters) {
        Chapters::Copy if !source_has => Chapters::Drop,
        c => c,
    };
    Some(Resolved { video, audio, subtitles, chapters, auto_chapters, container })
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
/// Enkoder i kvalitet videa: „AV1 CRF 20 · p5“, „grain 14“, „VB 2/6“, dodatni parametri,
/// deinterlace (početak opisa posla; i opis isečaka probnog enkoda).
fn video_parts(v: &ResolvedVideo) -> Vec<String> {
    let mut parts = vec![format!("{} {} {} · {}", v.encoder.short(), v.encoder.quality_name(), v.crf, v.encoder.preset_label(v.preset))];
    if !v.ten_bit {
        parts.push("8-bit".into());
    }
    if v.film_grain > 0 {
        parts.push(format!("grain {}{}", v.film_grain, if v.grain_denoise { " + denoise" } else { "" }));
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
    parts
}

/// Kratak opis video podešavanja („AV1 CRF 20 · p5 · grain 14 · crop 3600×2160“).
pub fn video_summary(v: &ResolvedVideo) -> String {
    let mut parts = video_parts(v);
    if let Some(c) = v.crop {
        parts.push(format!("crop {}×{}", c.w, c.h));
    }
    if let Some((w, h)) = v.scale {
        parts.push(format!("scale {w}×{h}"));
    }
    parts.join(" · ")
}

pub fn describe(info: &MediaInfo, s: &JobSettings) -> String {
    let Some(r) = resolve(info, s) else { return "No video stream".into() };
    let v = &r.video;
    let mut parts = video_parts(v);
    if v.dolby_vision.is_some() {
        parts.push("DV".into());
    }
    match (s.crop, s.crop_choice, v.crop) {
        (Crop::Detect, None, _) => parts.push("crop: auto".into()),
        (_, _, Some(c)) => parts.push(format!("crop {}×{}", c.w, c.h)),
        _ => {}
    }
    if let Some((w, h)) = v.scale {
        parts.push(format!("scale {w}×{h}"));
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
        .unwrap_or_else(|| source_dir(input))
}

/// Folder izvora; za `.m2ts` sa Blu-ray diska folder diska (pored `BDMV`, ne u `STREAM`).
pub fn source_dir(input: &Path) -> PathBuf {
    crate::media::bluray::source_dir(input).unwrap_or_else(|| input.parent().unwrap_or(Path::new(".")).to_path_buf())
}

/// Ime izvora bez ekstenzije i bez postojećeg `_(N)` sufiksa („Film_(2)“ → „Film“).
/// Blu-ray `.m2ts` → ime diska (`bluray::source_stem`), ne „00013“.
pub fn clean_stem(input: &Path) -> String {
    if let Some(name) = crate::media::bluray::source_stem(input) {
        return name;
    }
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

/// Ime izlaza bez ekstenzije: ručno ime posla ili šablon iz Preferences sa prvim slobodnim
/// brojem u folderu izlaza.
pub fn output_name(info: &MediaInfo, s: &JobSettings) -> String {
    output_path(info, s).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Puna putanja izlaza. Ručno ime: `ime.mkv`, pa `ime_(2).mkv`…; šablon
/// (`naming::render`): prvi slobodan broj. Izvor se nikad ne prepisuje (postoji na
/// disku, pa nije slobodan).
pub fn output_path(info: &MediaInfo, s: &JobSettings) -> PathBuf {
    let input = info.path.as_path();
    let dir = output_dir(input, s);
    let (pattern, parts) = match s.file_name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
        Some(manual) => ("{name}".to_string(), NameParts { name: manual.to_string(), ..Default::default() }),
        None => {
            let cfg = crate::settings::get();
            (cfg.output_name_pattern, naming::parts(info, s, &cfg.output_name_tag))
        }
    };
    let ext = s.container.unwrap_or_default().ext();
    for n in 1..10_000u32 {
        let path = dir.join(format!("{}.{ext}", naming::render(&pattern, &parts, n)));
        if !path.exists() && path != input {
            return path;
        }
    }
    dir.join(format!("{}_({}).{ext}", parts.name, std::process::id()))
}

// ---------------------------------------------------------------- komanda

pub fn build(info: &MediaInfo, s: &JobSettings, output: PathBuf) -> Result<EncodePlan, String> {
    let r = resolve(info, s).ok_or("No video stream")?;
    let v = &r.video;
    let src = &v.stream;
    let duration = info.duration.ok_or("Unknown duration")?;
    let part = PathBuf::from(format!("{}.part", output.display()));
    let mut warnings = Vec::new();

    let header = || -> Vec<String> {
        ["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-progress", "pipe:1", "-nostats", "-stats_period", "0.5"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    };
    // Blu-ray naslov od više delova (`.mpls`) → `concat:` / `subfile` ulaz.
    let source = crate::media::bluray::input(&info.path).to_string_lossy().into_owned();

    // Dolby Vision: dva prolaza (2026-11-29). Ranije je jedan ffmpeg imao dva ulaza —
    // video iz pipe-a i audio / titlove iz izvora. Dok SVT ne izbaci prvi kadar audio je
    // odmicao ~15 min (loše isprepletan fajl), a `-max_interleave_delta 0` koji je to
    // sprečavao je sa retkim forced titlovima (RoP E01: 6 paketa, poslednji na 24:27)
    // gomilao sve do kraja fajla — ffmpeg na 19.4 GB, earlyoom ga je ubio. Sada:
    // 1) samo video → `video_tmp`; 2) spajanje dva obična fajla (video kopija).
    let mut job = video_job(v);
    let dovi = v.dolby_vision.as_ref().map(|dk| {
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
                source.clone(),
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
            mode: dk.mode,
            crop: v.crop.is_some(),
        }
    });
    let video_tmp = dovi.as_ref().map(|_| PathBuf::from(format!("{}.video.part", output.display())));

    // Napravljena poglavlja: FFMETADATA kao poslednji ulaz — svi ulazi idu pre izlaznih
    // opcija (`-map` ispred `-i` bi ffmpeg primenio na taj ulaz i javio grešku).
    // Blu-ray `.m2ts` nema poglavlja u fajlu — „Copy“ piše poglavlja iz playlist-e.
    let starts = match r.chapters {
        Chapters::Every(minutes) => generated_chapters(duration, minutes),
        Chapters::Copy if info.disc_playlist.is_some() => info.chapter_list.iter().map(|c| c.start).collect(),
        _ => Vec::new(),
    };
    let chapters_file = (!starts.is_empty()).then(|| ChaptersFile {
        path: crate::media::frames::cache_dir_for(&info.path).join("chapters.txt"),
        content: chapters_ffmetadata(&starts, duration),
    });

    // `enc` = komanda koja enkodira video; `a` = komanda koja piše izlaz (bez DV ista).
    let mut enc = header();
    let mut a = header();
    a.extend(["-i".into(), source.clone()]);
    // Ulaz iz kog idu titlovi. Spajanje (DV) ih čita iz ZASEBNO otvorenog izvora: ffmpeg-ov
    // raspoređivač pušta samo ulaz koji hrani „najzaostaliji“ tok, a retki titl (forced:
    // poslednji paket na 24:27) ostaje zaostao do kraja — sa titlovima iz ulaza 0 audio je
    // zato do kraja fajla upisan pre videa (izmereno: razmak 2292 s). Sa svojim ulazom
    // titlova taj ulaz sam pretrči do kraja, a audio i video ostaju zajedno (razmak < 0.05 s).
    let mut inputs = 1;
    let mut sub_input = 0;
    if let (Some(dk), Some(tmp)) = (&v.dolby_vision, &video_tmp) {
        enc.extend(["-f", "hevc", "-r", dk.fps.as_str(), "-i", "pipe:0", "-map", "0:v:0"].map(String::from));
        a.extend(["-i".into(), tmp.to_string_lossy().into_owned()]);
        inputs += 1;
        if r.subtitles.iter().any(|t| t.keep) {
            a.extend(["-i".into(), source.clone()]);
            sub_input = inputs;
            inputs += 1;
        }
    }
    let chapters_input = chapters_file.as_ref().map(|f| {
        a.extend(["-f".into(), "ffmetadata".into(), "-i".into(), f.path.to_string_lossy().into_owned()]);
        inputs
    });
    if dovi.is_some() {
        a.extend(["-map", "1:v:0", "-c:v", "copy"].map(String::from));
    } else {
        a.extend(["-map".into(), format!("0:{}", src.index)]);
    }
    {
        let e = if dovi.is_some() { &mut enc } else { &mut a };
        if let Some(f) = job.encode_filter() {
            e.extend(["-filter:v:0".into(), f]);
        }
        e.extend(job.codec_args.iter().cloned());
        // Boje izvora eksplicitno (neki remuxovi ih imaju samo u bitstream-u).
        let known = |v: &Option<String>| v.clone().filter(|s| !s.is_empty() && s != "unknown" && s != "reserved");
        for (flag, value) in [
            ("-color_primaries", known(&src.color.primaries)),
            ("-color_trc", known(&src.color.transfer)),
            ("-colorspace", known(&src.color.matrix)),
            ("-color_range", known(&src.color.range)),
        ] {
            if let Some(value) = value {
                e.extend([flag.to_string(), value]);
            }
        }
    }
    if src.hdr.dolby_vision.is_some() && dovi.is_none() {
        warnings.push("Dolby Vision is not carried over — the output is HDR10 (base layer)".into());
    }
    let hdr = src.hdr.transfer.is_some();
    if hdr && !v.ten_bit {
        warnings.push("HDR in 8-bit — banding is likely".into());
    }
    clear_stale_tags(&mut a, "v:0");
    // Video iz privremenog fajla nema oznake trake izvora, pa se jezik / naslov tada uvek pišu.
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
    if let Some((w, h)) = v.scale {
        video.push_str(&format!(" · scale {w}×{h}"));
    }
    if v.deinterlace.is_some() {
        video.push_str(" · deinterlace");
    }
    if dovi.is_some() {
        video.push_str(" · Dolby Vision");
    } else if hdr {
        video.push_str(" · HDR10");
    }

    // Jezik trake u samom fajlu: Blu-ray `.m2ts` ga nema (jezik je iz playlist-e), pa se
    // tada uvek upisuje.
    let in_file = |l: &Option<String>| if info.disc_playlist.is_some() { None } else { l.clone() };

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
        track_metadata(&mut a, &spec, changed(&t.language, &in_file(&t.stream.language)), changed(&t.title, &t.stream.title), flags);
    }

    // ---- titlovi (mov_text iz MP4 → SRT; ostalo kopija)
    for (k, t) in r.subtitles.iter().filter(|t| t.keep).enumerate() {
        let spec = format!("s:{k}");
        let c = if t.stream.codec == "mov_text" { "srt" } else { "copy" };
        a.extend(["-map".into(), format!("{sub_input}:{}", t.stream.index), format!("-c:{spec}"), c.into()]);
        let flags = ((t.default, t.forced) != (t.stream.default, t.stream.forced)).then_some((t.default, t.forced));
        track_metadata(&mut a, &spec, changed(&t.language, &in_file(&t.stream.language)), changed(&t.title, &t.stream.title), flags);
    }

    // ---- prilozi (fontovi za ASS), poglavlja, metapodaci
    // MP4 nema priloge (fontovi su ionako za ASS titlove, kojih u MP4 nema).
    if r.container == Container::Mkv {
        a.extend(["-map", "0:t?", "-c:t", "copy"].map(String::from));
    }
    a.extend(["-map_metadata", "0", "-map_chapters"].map(String::from));
    a.push(match (r.chapters, chapters_input) {
        (_, Some(input)) => input.to_string(),
        (Chapters::Copy, _) => "0".into(),
        _ => "-1".into(),
    });
    // Naslov: ručni, inače očišćeno ime (`naming::container_title`), inače izvor.
    if let Some(title) = s.container_title.clone().or_else(|| naming::container_title(&info.path)) {
        a.extend(["-metadata".into(), format!("title={title}")]);
    }
    if r.container == Container::Mp4 {
        // Apple traži `hvc1` (ffmpeg podrazumevano `hev1`); indeks na početku fajla.
        if v.encoder == EncoderKind::X265 {
            a.extend(["-tag:v:0", "hvc1"].map(String::from));
        }
        a.extend(["-movflags", "+faststart"].map(String::from));
    }
    a.extend(["-f".into(), r.container.format().into(), part.to_string_lossy().into_owned()]);

    let fps = src.fps.filter(|f| f.is_finite() && *f > 0.0);
    let (args, mux) = match &video_tmp {
        Some(tmp) => {
            enc.extend(["-f".into(), "matroska".into(), tmp.to_string_lossy().into_owned()]);
            (enc, Some(a))
        }
        None => (a, None),
    };
    Ok(EncodePlan {
        args,
        output,
        part,
        duration,
        fps,
        video,
        audio: audio_summary(&r.audio),
        warnings,
        dovi,
        mux,
        video_tmp,
        chapters_file,
    })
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
    // Smanjenje posle crop-a (Lanczos; HDR se skalira u PQ, kao u playerima).
    if let Some((w, h)) = v.scale {
        filters.push(format!("scale={w}:{h}:flags=lanczos"));
    }
    let fps = src.fps.unwrap_or(24.0);
    let params = VideoParams {
        crf: v.crf,
        preset: v.preset,
        film_grain: v.film_grain,
        grain_denoise: v.grain_denoise,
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
        speed_bucket: crate::speed::bucket(v.encoder, v.preset, v.tier_height()),
    }
}

/// Opis video podešavanja koja utiču na veličinu i brzinu (ključ procene).
pub fn video_key(v: &ResolvedVideo) -> String {
    format!(
        "{} CRF {} · {} · grain {} · tune {} · vb {:?} · extra {} · {} · crop {} · deint {}{}{}",
        v.encoder.label(),
        v.crf,
        v.encoder.preset_label(v.preset),
        v.film_grain,
        v.tune,
        v.variance_boost,
        v.extra_params,
        if v.ten_bit { "10-bit" } else { "8-bit" },
        v.crop.map(|c| format!("{}×{}", c.w, c.h)).unwrap_or_else(|| "none".into()),
        v.deinterlace.is_some(),
        // Bez smanjenja ključ ostaje isti kao ranije (procene u kešu važe).
        v.scale.map(|(w, h)| format!(" · scale {w}×{h}")).unwrap_or_default(),
        if v.grain_denoise { " · denoise" } else { "" }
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
    use crate::media::probe::{Chapter, ContentLight, HdrInfo, Transfer};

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
    fn bluray_source() {
        // Blu-ray `.m2ts`: jezici i poglavlja su iz playlist-e — upisuju se uvek.
        let mut i = info();
        i.disc_playlist = Some(13);
        i.duration = Some(1200.0);
        i.chapters = 2;
        i.chapter_list = vec![Chapter { start: 0.0, title: None }, Chapter { start: 610.5, title: None }];
        let p = build(&i, &JobSettings::default(), "/v/Film.mkv".into()).unwrap();
        assert!(has(&p.args, &["-metadata:s:a:0", "language=eng"]));
        assert!(has(&p.args, &["-metadata:s:s:0", "language=srp"]));
        let f = p.chapters_file.as_ref().unwrap();
        assert!(f.content.contains("START=610500\nEND=1200000\ntitle=Chapter 02"));
        let at = p.args.iter().position(|x| x == "-map_chapters").unwrap();
        assert_eq!(p.args[at + 1], "1");
        // Običan fajl: jezik isti kao u izvoru se ne piše.
        let p = build(&info(), &JobSettings::default(), "/v/Film.mkv".into()).unwrap();
        assert!(!has(&p.args, &["-metadata:s:a:0", "language=eng"]));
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
        assert!(has(a, &["-c:v", "libsvtav1", "-preset", "5", "-crf", "25"]));
        assert!(has(a, &["-pix_fmt", "yuv420p10le"]));
        assert!(has(a, &["-g", "96"])); // 4 s × 24 fps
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
    fn mp4_container() {
        let mut s = JobSettings { container: Some(Container::Mp4), encoder: Some(EncoderKind::X265), ..Default::default() };
        s.edit_track(2, |t| t.keep = Some(true));
        s.edit_track(3, |t| t.keep = Some(true)); // ručno uključen titl ipak ne ide u MP4
        let r = resolve(&info(), &s).unwrap();
        assert_eq!(r.audio[0].codec, AudioCodec::Opus); // TrueHD se ne kopira u MP4
        assert!(!r.subtitles[0].keep);
        let p = build(&info(), &s, "/v/Film.mp4".into()).unwrap();
        let a = &p.args;
        assert!(has(a, &["-map", "0:1", "-c:a:0", "libopus", "-b:a:0", "512k"]));
        assert!(!a.iter().any(|x| x == "0:3" || x == "0:t?"));
        assert!(has(a, &["-tag:v:0", "hvc1"]));
        assert!(has(a, &["-movflags", "+faststart", "-f", "mp4", "/v/Film.mp4.part"]));
        // AC-3 može da se kopira u MP4.
        let mut s2 = s.clone();
        s2.edit_track(2, |t| t.codec = Some(AudioCodec::Copy));
        assert_eq!(resolve(&info(), &s2).unwrap().audio[1].codec, AudioCodec::Copy);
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
    fn grain_denoise() {
        let params = |s: &JobSettings| {
            let p = build(&info(), s, "/v/AV1/Film.mkv".into()).unwrap();
            p.args.iter().find(|x| x.starts_with("tune=")).cloned().unwrap()
        };
        // Uključeno uz zrno → film-grain-denoise=1; bez zrna se ne šalje.
        let s = JobSettings { film_grain: Some(8), grain_denoise: Some(true), ..Default::default() };
        assert!(params(&s).contains("film-grain=8:film-grain-denoise=1"));
        assert!(describe(&info(), &s).contains("grain 8 + denoise"));
        let s = JobSettings { film_grain: Some(0), grain_denoise: Some(true), ..Default::default() };
        assert!(!params(&s).contains("denoise"));
        // Auto: isključeno; ključ procene ostaje kao ranije.
        let s = JobSettings { film_grain: Some(8), ..Default::default() };
        assert!(!params(&s).contains("denoise"));
        assert!(!video_key(&resolve(&info(), &s).unwrap().video).contains("denoise"));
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
        assert!(!p.args.iter().any(|x| x == "-max_interleave_delta"));
        // Uključeno + crop: ulaz 1 iz pipe-a, `-dolbyvision 1`, dovi_tool P8.1 + --crop.
        let s = JobSettings {
            dolby_vision: Some(true),
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            ..Default::default()
        };
        let p = build(&i, &s, "/v/Film_(1).mkv".into()).unwrap();
        // Prolaz 1: SAMO video iz pipe-a u privremeni fajl (bez izvora kao ulaza, bez audia).
        let a = &p.args;
        assert!(has(a, &["-f", "hevc", "-r", "24000/1001", "-i", "pipe:0", "-map", "0:v:0", "-filter:v:0", "crop=1920:800:0:140"]));
        assert!(has(a, &["-dolbyvision", "1"]));
        assert!(has(a, &["-f", "matroska", "/v/Film_(1).mkv.video.part"]));
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 1);
        assert!(!a.iter().any(|x| x.starts_with("-c:a") || x == "-max_interleave_delta"));
        assert_eq!(p.video_tmp.as_deref(), Some(std::path::Path::new("/v/Film_(1).mkv.video.part")));
        // Prolaz 2: izvor (0) + video (1, kopija) → .part; audio i titlovi iz izvora.
        let m = p.mux.as_ref().unwrap();
        assert!(has(m, &["-i", "/v/Film.mkv", "-i", "/v/Film_(1).mkv.video.part"]));
        assert!(has(m, &["-map", "1:v:0", "-c:v", "copy"]));
        assert!(has(m, &["-map", "0:1", "-c:a:0", "copy"]));
        // Titlovi iz zasebno otvorenog izvora (ulaz 2) — inače retki titl drži audio ispred videa.
        assert!(has(m, &["-i", "/v/Film_(1).mkv.video.part", "-i", "/v/Film.mkv"]));
        assert!(has(m, &["-map", "2:3", "-c:s:0", "copy"]));
        assert!(has(m, &["-f", "matroska", "/v/Film_(1).mkv.part"]));
        assert!(!m.iter().any(|x| x == "-dolbyvision" || x == "-filter:v:0" || x == "-max_interleave_delta"));
        let d = p.dovi.unwrap();
        assert_eq!(d.convert, ["-m", "2", "--crop", "convert", "--discard", "-", "-o", "/dev/stdout"]);
        assert!(has(&d.extract, &["-map", "0:0", "-c:v", "copy", "-bsf:v", "hevc_mp4toannexb", "-f", "hevc", "-"]));
        assert!(p.video.contains("Dolby Vision") && describe(&i, &s).contains("DV"));
        // x265: DV se ne zadržava.
        let s = JobSettings { dolby_vision: Some(true), encoder: Some(EncoderKind::X265), ..Default::default() };
        assert!(build(&i, &s, "/v/Film_(1).mkv".into()).unwrap().dovi.is_none());
    }

    // Na Windows-u je GPU enkoder AMF / NVENC / Quick Sync (`gpu_windows`)
    #[cfg(not(windows))]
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

    /// Svaki API: 10-bit upload posle crop-a, opcije sa `:v` (inače stignu i do libopus-a).
    #[test]
    fn gpu_options() {
        use crate::encode::GpuApi;
        for api in [GpuApi::Vaapi, GpuApi::Amf, GpuApi::Nvenc, GpuApi::Qsv] {
            let args = api.video_args(70, true, 96);
            for a in args.iter().filter(|a| a.starts_with('-') && a.parse::<f64>().is_err()) {
                assert!(a.ends_with(":v") || a.starts_with("-init_hw") || a.starts_with("-filter_hw"), "{api:?}: {a}");
            }
            assert!(api.upload(true).contains("p010") && !api.upload(false).contains("p010"), "{api:?}");
        }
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
                grain: Some(NoiseLevel::Moderate),
                quality: Some(crate::queue::settings::FoundCrf::new(EncoderKind::SvtAv1, 33, rules::target_vmaf())),
            },
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            ..Default::default()
        };
        let p = build(&info(), &s, "/v/AV1/Film.mkv".into()).unwrap();
        // Deinterlace pre crop-a, redosled polja iz analize; CRF iz pune analize; zrno iz šuma.
        assert!(has(&p.args, &["-filter:v:0", "bwdif=mode=send_frame:parity=bff:deint=all,crop=1920:800:0:140"]));
        assert!(has(&p.args, &["-crf", "33"]));
        // Zrnast izvor: sinteza bez uklanjanja zrna iz izvora, bez Variance Boost-a.
        assert!(p.args.iter().any(|x| x.contains("film-grain=16")));
        assert!(!p.args.iter().any(|x| x.contains("film-grain-denoise=1") || x.contains("variance-boost")));
        // Bez pune analize: CRF iz Preferences + 3; ručno uklanjanje zrna vraća 25 i blažu skalu.
        let mut s2 = s.clone();
        s2.detected.quality = None;
        assert!(has(&build(&info(), &s2, "/v/AV1/Film.mkv".into()).unwrap().args, &["-crf", "28"]));
        s2.grain_denoise = Some(true);
        let p = build(&info(), &s2, "/v/AV1/Film.mkv".into()).unwrap();
        assert!(has(&p.args, &["-crf", "25"]));
        assert!(p.args.iter().any(|x| x.contains("film-grain=10:film-grain-denoise=1")));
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
        let mut i = info();
        i.path = "/nonexistent/v/The.Film.2010.1080p.BluRay.x264-GRP.mkv".into();
        // Podrazumevano (Preferences › Output): folder izvora, šablon sa poljima; default
        // audio je TrueHD Atmos 7.1 (kopija).
        assert_eq!(output_path(&i, &s), PathBuf::from("/nonexistent/v/The.Film.2010.1080p.AV1.TrueHD.Atmos.7.1.MyEncode.mkv"));
        // Opus, x265, smanjeno na 720p.
        s.encoder = Some(EncoderKind::X265);
        s.scale = Some(720);
        s.edit_track(1, |t| t.codec = Some(AudioCodec::Opus));
        assert_eq!(output_path(&i, &s), PathBuf::from("/nonexistent/v/The.Film.2010.720p.x265.Opus.7.1.MyEncode.mkv"));
        s.output_dir = Some("/nonexistent/out".into());
        s.file_name = Some("Antz (1998)".into());
        assert_eq!(output_path(&i, &s), PathBuf::from("/nonexistent/out/Antz (1998).mkv"));
        // Isti folder i ime kao izvor → nikad preko izvora.
        i.path = "/nonexistent/v/Film.mkv".into();
        s.output_dir = Some("/nonexistent/v".into());
        s.file_name = Some("Film".into());
        assert_eq!(output_path(&i, &s), PathBuf::from("/nonexistent/v/Film_(2).mkv"));
    }

    #[test]
    fn chapters() {
        let map_chapters = |p: &EncodePlan| p.args.iter().position(|x| x == "-map_chapters").map(|i| p.args[i + 1].clone());
        // Izvor sa poglavljima → kopija (Preferences › Keep Chapters).
        let mut i = info();
        i.chapters = 3;
        let p = build(&i, &JobSettings::default(), "/v/Film.mkv".into()).unwrap();
        assert_eq!(map_chapters(&p).as_deref(), Some("0"));
        assert!(p.chapters_file.is_none());
        // Ručno izbačena.
        let s = JobSettings { chapters: Some(Chapters::Drop), ..Default::default() };
        assert_eq!(map_chapters(&build(&i, &s, "/v/Film.mkv".into()).unwrap()).as_deref(), Some("-1"));
        // Izvor bez poglavlja, bez pravljenja → nema ih; „Copy“ bez izvora = Drop.
        i.chapters = 0;
        let s = JobSettings { chapters: Some(Chapters::Copy), ..Default::default() };
        assert_eq!(map_chapters(&build(&i, &s, "/v/Film.mkv".into()).unwrap()).as_deref(), Some("-1"));
        // Napravljena na 10 min (1 h): FFMETADATA ulaz PRE izlaznih opcija, -map_chapters 1.
        i.duration = Some(3600.0);
        let s = JobSettings { chapters: Some(Chapters::Every(10)), ..Default::default() };
        let p = build(&i, &s, "/v/Film.mkv".into()).unwrap();
        assert_eq!(map_chapters(&p).as_deref(), Some("1"));
        let f = p.chapters_file.as_ref().unwrap();
        let at = |x: &str| p.args.iter().position(|a| a == x).unwrap();
        assert!(has(&p.args, &["-f", "ffmetadata", "-i", &f.path.to_string_lossy()]));
        assert!(at("ffmetadata") < at("-map"));
        assert_eq!(f.content.matches("[CHAPTER]").count(), 6);
        assert!(f.content.starts_with(";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=600000\ntitle=Chapter 01\n"));
        assert!(f.content.ends_with("START=3000000\nEND=3600000\ntitle=Chapter 06\n"));
        // Poslednje poglavlje kraće od minuta se ne pravi; prekratak video — nijedno.
        assert_eq!(generated_chapters(62.8 * 60.0, 10).len(), 7);
        assert_eq!(generated_chapters(661.0, 10), vec![0.0, 600.0]);
        assert_eq!(generated_chapters(660.0, 10), Vec::<f64>::new());
        assert_eq!(generated_chapters(300.0, 10), Vec::<f64>::new());
    }

    #[test]
    fn downscale() {
        // 4K scope posle crop-a → klasa po širini.
        assert_eq!(res_label(3840, 1608), "2160p");
        assert_eq!(res_label(1920, 800), "1080p");
        assert_eq!(res_label(1440, 1080), "1080p");
        assert_eq!(res_label(720, 576), "576p");
        assert_eq!(scaled_size(3840, 1608, 1080), Some((1920, 804)));
        assert_eq!(scaled_size(3840, 1608, 1440), Some((2560, 1072)));
        assert_eq!(scaled_size(1920, 800, 720), Some((1280, 534)));
        assert_eq!(scaled_size(1440, 1080, 720), Some((960, 720)));
        // Bez uvećanja i bez „smanjenja“ na istu klasu.
        assert_eq!(scaled_size(1920, 800, 1080), None);
        assert_eq!(scaled_size(1280, 720, 1080), None);
        // Filter posle crop-a, CRF za novu visinu (HD), opis.
        let s = JobSettings {
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            scale: Some(720),
            ..Default::default()
        };
        let p = build(&info(), &s, "/v/Film.mkv".into()).unwrap();
        assert!(has(&p.args, &["-filter:v:0", "crop=1920:800:0:140,scale=1280:534:flags=lanczos"]));
        assert!(has(&p.args, &["-crf", "24"]));
        assert!(p.video.contains("scale 1280×534"));
        // GPU: smanjenje na CPU-u, pa upload.
        let upload = crate::system::gpu_api().upload(true);
        let s = JobSettings { encoder: Some(EncoderKind::VaapiAv1), ..s };
        let p = build(&info(), &s, "/v/Film.mkv".into()).unwrap();
        assert!(has(&p.args, &["-filter:v:0", &format!("crop=1920:800:0:140,scale=1280:534:flags=lanczos,{upload}")]));
    }

    #[test]
    fn name_rendering() {
        assert_eq!(strip_number_suffix("Film_(12)"), Some("Film"));
        assert_eq!(strip_number_suffix("Film (12)"), None);
        assert_eq!(strip_number_suffix("_(1)"), None);
        assert_eq!(strip_number_suffix("Film_()"), None);
    }
}
