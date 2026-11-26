//! Od izvora (`MediaInfo`) + podešavanja posla do ffmpeg komande. Čista funkcija
//! (bez procesa), da se argumenti testiraju.
//!
//! Izlaz: MKV u podfolderu `AV1/` pored originala (isto ime fajla); piše se u
//! `.part` fajl koji se preimenuje tek kad enkod uspe. Original se ne dira.

use std::path::{Path, PathBuf};

use super::{AudioAction, Encoder, SvtAv1, VideoParams, rules};
use crate::{
    media::{MediaInfo, frames::CropRect, probe::AudioStream},
    queue::settings::{Crop, JobSettings},
};

/// Podfolder za izlaz (skeniranje foldera ga preskače — `media::scan`).
pub const OUTPUT_DIR: &str = "AV1";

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
    /// „Opus 384k · Copy (TrueHD Atmos)“.
    pub audio: String,
    pub warnings: Vec<String>,
}

/// Konačne vrednosti za ovaj izvor (Auto razrešen pravilima).
#[derive(Debug, Clone)]
pub struct Resolved {
    pub crf: u8,
    pub preset: u8,
    pub crop: Option<CropRect>,
    pub audio: Vec<(AudioStream, AudioAction)>,
    pub subtitles: Vec<u32>,
}

pub fn resolve(info: &MediaInfo, s: &JobSettings) -> Option<Resolved> {
    let v = info.primary_video()?;
    let crop = match s.crop {
        Crop::Rect(r) if !r.is_full(v.width, v.height) => Some(r),
        _ => None,
    };
    let audio = info
        .audio
        .iter()
        .map(|a| (a.clone(), s.audio.get(&a.index).copied().unwrap_or_else(|| rules::default_audio(a))))
        .collect();
    let subtitles =
        info.subtitles.iter().map(|t| t.index).filter(|i| !s.drop_subtitles.contains(i)).collect();
    Some(Resolved {
        crf: s.crf.unwrap_or_else(|| rules::default_crf(v)),
        preset: s.preset.unwrap_or(rules::DEFAULT_PRESET),
        crop,
        audio,
        subtitles,
    })
}

/// Kratak opis za red u Queue tabu i traku posla.
pub fn describe(info: &MediaInfo, s: &JobSettings) -> String {
    let Some(r) = resolve(info, s) else { return "No video stream".into() };
    let mut parts = vec![format!("AV1 CRF {} · p{}", r.crf, r.preset)];
    match s.crop {
        Crop::Detect => parts.push("crop: auto".into()),
        Crop::Full => {}
        Crop::Rect(c) => {
            if r.crop.is_some() {
                parts.push(format!("crop {}×{}", c.w, c.h));
            }
        }
    }
    let audio = audio_summary(&r.audio);
    if !audio.is_empty() {
        parts.push(audio);
    }
    parts.join(" · ")
}

fn audio_summary(audio: &[(AudioStream, AudioAction)]) -> String {
    audio
        .iter()
        .filter_map(|(a, act)| match act {
            AudioAction::Copy => Some(format!("Copy {}", a.codec_label())),
            AudioAction::Opus(b) => Some(format!("Opus {b}k")),
            AudioAction::Drop => None,
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

/// `film/AV1/film.mkv`; ako već postoji: `film (2).mkv`, `film (3).mkv`…
pub fn output_path(input: &Path) -> PathBuf {
    let dir = input.parent().unwrap_or(Path::new(".")).join(OUTPUT_DIR);
    let stem = input.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "output".into());
    let mut path = dir.join(format!("{stem}.mkv"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}).mkv"));
        n += 1;
    }
    path
}

pub fn build(info: &MediaInfo, s: &JobSettings, output: PathBuf) -> Result<EncodePlan, String> {
    let v = info.primary_video().ok_or("No video stream")?;
    let r = resolve(info, s).ok_or("No video stream")?;
    let duration = info.duration.ok_or("Unknown duration")?;
    let part = PathBuf::from(format!("{}.part", output.display()));
    let mut warnings = Vec::new();

    let mut a: Vec<String> = ["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-progress", "pipe:1", "-nostats", "-stats_period", "0.5"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    a.push("-i".into());
    a.push(info.path.to_string_lossy().into_owned());

    // ---- video
    a.extend(["-map".into(), format!("0:{}", v.index)]);
    if let Some(c) = r.crop {
        a.extend(["-filter:v:0".into(), c.ffmpeg_filter()]);
    }
    if v.hdr.dolby_vision.is_some() {
        warnings.push("Dolby Vision is not carried over — the output is HDR10 (base layer)".into());
    }
    let keyint = v.fps.map(|f| (f * 10.0).round() as u32).filter(|&k| k > 0).unwrap_or(240);
    let params = VideoParams {
        crf: r.crf,
        preset: r.preset,
        keyint,
        hdr: v.hdr.transfer.is_some(),
        mastering: v.hdr.mastering.clone(),
        content_light: v.hdr.content_light,
    };
    let encoder = SvtAv1;
    a.extend(encoder.video_args(&params));
    // Boje izvora eksplicitno (neki remuxovi ih imaju samo u bitstream-u).
    let known = |v: &Option<String>| v.clone().filter(|s| !s.is_empty() && s != "unknown" && s != "reserved");
    for (flag, value) in [
        ("-color_primaries", known(&v.color.primaries)),
        ("-color_trc", known(&v.color.transfer)),
        ("-colorspace", known(&v.color.matrix)),
        ("-color_range", known(&v.color.range)),
    ] {
        if let Some(value) = value {
            a.extend([flag.to_string(), value]);
        }
    }
    clear_stale_tags(&mut a, "v:0");
    let mut video = format!("{} CRF {} · preset {} · 10-bit", encoder.label(), r.crf, r.preset);
    if let Some(c) = r.crop {
        video.push_str(&format!(" · crop {}×{}", c.w, c.h));
    }
    if params.hdr {
        video.push_str(" · HDR10");
    }

    // ---- audio
    let mut out_audio = 0;
    for (stream, action) in &r.audio {
        let spec = format!("a:{out_audio}");
        match action {
            AudioAction::Drop => continue,
            AudioAction::Copy => {
                a.extend(["-map".into(), format!("0:{}", stream.index), format!("-c:{spec}"), "copy".into()]);
            }
            AudioAction::Opus(kbps) => {
                a.extend([
                    "-map".into(),
                    format!("0:{}", stream.index),
                    format!("-c:{spec}"),
                    "libopus".into(),
                    format!("-b:{spec}"),
                    format!("{kbps}k"),
                ]);
                // libopus ne prima 5.1(side) / 7.1(wide) — preslikaj na standardni raspored.
                if let Some(layout) = opus_layout(stream) {
                    a.extend([format!("-filter:{spec}"), format!("aformat=channel_layouts={layout}")]);
                }
                if rules::is_atmos(stream) {
                    warnings.push(format!("Atmos objects are lost in audio track {} (Opus)", out_audio + 1));
                }
                clear_stale_tags(&mut a, &spec);
            }
        }
        out_audio += 1;
    }

    // ---- titlovi (mov_text iz MP4 → SRT; ostalo kopija)
    for (k, idx) in r.subtitles.iter().enumerate() {
        let codec = info.subtitles.iter().find(|t| t.index == *idx).map(|t| t.codec.as_str()).unwrap_or("");
        let c = if codec == "mov_text" { "srt" } else { "copy" };
        a.extend(["-map".into(), format!("0:{idx}"), format!("-c:s:{k}"), c.into()]);
    }

    // ---- prilozi (fontovi za ASS), poglavlja, metapodaci
    a.extend(["-map", "0:t?", "-c:t", "copy", "-map_metadata", "0", "-map_chapters", "0", "-f", "matroska"].map(String::from));
    a.push(part.to_string_lossy().into_owned());

    Ok(EncodePlan { args: a, output, part, duration, video, audio: audio_summary(&r.audio), warnings })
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
    use crate::media::probe::{ContentLight, HdrInfo, SubtitleStream, Transfer, VideoStream};

    fn info() -> MediaInfo {
        MediaInfo {
            path: "/v/Film.mkv".into(),
            duration: Some(100.0),
            video: vec![VideoStream {
                index: 0,
                width: 1920,
                height: 1080,
                fps: Some(23.976),
                ..Default::default()
            }],
            audio: vec![
                AudioStream {
                    index: 1,
                    codec: "truehd".into(),
                    channels: Some(8),
                    profile: Some("Dolby TrueHD + Dolby Atmos".into()),
                    ..Default::default()
                },
                AudioStream { index: 2, codec: "ac3".into(), channels: Some(6), layout: Some("5.1(side)".into()), ..Default::default() },
            ],
            subtitles: vec![SubtitleStream { index: 3, codec: "hdmv_pgs_subtitle".into(), ..Default::default() }],
            ..Default::default()
        }
    }

    fn has(args: &[String], pair: &[&str]) -> bool {
        args.windows(pair.len()).any(|w| w.iter().zip(pair).all(|(a, b)| a == b))
    }

    #[test]
    fn sdr_movie() {
        let s = JobSettings {
            crop: Crop::Rect(CropRect { w: 1920, h: 800, x: 0, y: 140 }),
            ..Default::default()
        };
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
        assert!(has(a, &["-map", "0:3", "-c:s:0", "copy"]));
        assert!(has(a, &["-dolbyvision", "0"]));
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
        s.audio.insert(1, AudioAction::Drop);
        s.drop_subtitles.push(3);
        let p = build(&i, &s, "/v/AV1/Film.mkv".into()).unwrap();
        let params = p.args.iter().position(|x| x == "-svtav1-params").map(|i| &p.args[i + 1]).unwrap();
        assert!(params.contains("enable-hdr=1"));
        assert!(params.contains("content-light=1000,400"));
        assert!(has(&p.args, &["-crf", "30"]));
        // Izbačena traka 1 → Opus je jedina, a:0.
        assert!(has(&p.args, &["-map", "0:2", "-c:a:0", "libopus"]));
        assert!(!has(&p.args, &["-map", "0:1"]));
        assert!(!has(&p.args, &["-map", "0:3"]));
    }
}
