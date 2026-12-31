//! Kartica **Output**: šta izlazi posle enkoda — slika, procena, trake (naslov, vrednost).

use crate::{
    encode::plan,
    media::{MediaInfo, analysis::Estimate, probe::Transfer},
    queue::settings::{AudioCodec, Chapters, Container, JobSettings},
    util::{format_bitrate, format_duration, format_fps, format_size},
};

/// Redovi (naslov, vrednost).
pub type Rows = Vec<(String, String)>;

/// Opis grupe „After Encoding“.
pub const RESULT_NOTE: &str =
    "Estimated from the test encode in Overview › Analysis — the exact size is known when the encode is done.";

fn add(rows: &mut Rows, key: &str, value: &str) {
    rows.push((key.into(), value.into()));
}

/// „3 chapters“ / „1 chapter“.
pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Jezik trake za prikaz („English“, „Undetermined“).
pub fn language(code: &Option<String>) -> String {
    match code.as_deref() {
        None | Some("") | Some("und") => "Undetermined".into(),
        Some(c) => crate::catalog::language_name(c),
    }
}

/// „After Encoding“: slika izlaza, enkoder, procena bitrate-a / veličine / vremena.
pub fn result_rows(info: &MediaInfo, r: &plan::Resolved, e: Option<&Estimate>, busy: bool) -> Rows {
    let mut g = Rows::new();
    let v = &r.video;
    let src = &v.stream;
    let (w, h) = v.out_size();

    // ---- slika
    let hdr = match (&v.dolby_vision, src.hdr.transfer) {
        (Some(dk), _) if dk.mode == 0 => "Dolby Vision P5",
        (Some(_), _) => "Dolby Vision + HDR10",
        (None, Some(Transfer::Pq)) => "HDR10",
        (None, Some(Transfer::Hlg)) => "HLG",
        (None, None) => "SDR",
    };
    let mut picture = vec![format!("{} {w}×{h}", v.encoder.codec()), (if v.ten_bit { "10-bit" } else { "8-bit" }).into(), hdr.into()];
    if let Some(fps) = src.fps {
        picture.push(format!("{} fps", format_fps(fps)));
    }
    add(&mut g, "Video", &picture.join(" · "));
    add(&mut g, "Profile and Level", &crate::encode::level::describe(v.encoder, v.ten_bit, w, h, src.fps));
    let mut how = vec![format!("{} · {} {} · {}", v.encoder.display_name(), v.encoder.quality_name(), v.crf, v.encoder.preset_label(v.preset))];
    if v.film_grain > 0 {
        how.push(format!("film grain {}{}", v.film_grain, if v.grain_denoise { " (source grain removed)" } else { "" }));
    }
    if let Some((strength, octile)) = v.variance_boost {
        how.push(format!("variance boost {strength}/{octile}"));
    }
    add(&mut g, "Encoder", &how.join(" · "));
    let (cw, ch) = v.cropped_size();
    let mut changes = Vec::new();
    if v.deinterlace.is_some() {
        changes.push("deinterlaced (bwdif)".to_string());
    }
    if v.crop.is_some() {
        changes.push(format!("black bars cropped: {}×{} → {cw}×{ch}", src.width, src.height));
    }
    if let Some((sw, sh)) = v.scale {
        changes.push(format!("scaled down: {cw}×{ch} → {sw}×{sh}"));
    }
    if src.hdr.dolby_vision.is_some() && v.dolby_vision.is_none() {
        changes.push("Dolby Vision layer dropped (HDR10 base kept)".into());
    }
    add(&mut g, 
        "Picture Changes",
        &if changes.is_empty() { format!("none — same picture as the source ({}×{})", src.width, src.height) } else { changes.join(" · ") },
    );

    // ---- procena
    let d = info.duration.unwrap_or(0.0);
    let tracks: f64 = r.audio.iter().filter(|a| a.keep).filter_map(|a| super::analysis::audio_bytes(a, d)).sum::<f64>()
        + r.subtitles.iter().filter(|t| t.keep).filter_map(|t| super::analysis::subtitle_bytes(t, d)).sum::<f64>();
    let audio: f64 = r.audio.iter().filter(|a| a.keep).filter_map(|a| super::analysis::audio_bytes(a, d)).sum();
    let subs = tracks - audio;
    let source_rate = src.bit_rate.map(|b| format!(" · source {}", format_bitrate(b))).unwrap_or_default();
    match e.filter(|_| d > 0.0) {
        Some(e) => {
            let old = if e.key == plan::video_key(v) { "" } else { "for the old settings (Re-estimate in Overview): " };
            let video = e.bytes_per_sec * d;
            add(&mut g, 
                "Video Bitrate",
                &format!("{old}≈ {} average{source_rate}", format_bitrate((e.bytes_per_sec * 8.0) as u64)),
            );
            let total = video + tracks;
            let mut size = format!("{old}≈ {} — video {}", format_size(total as u64), format_size(video as u64));
            if audio > 0.0 {
                size.push_str(&format!(" + audio {}", format_size(audio as u64)));
            }
            if subs > 0.0 {
                size.push_str(&format!(" + subtitles {}", format_size(subs as u64)));
            }
            if let Some(src_size) = info.size.filter(|s| *s > 0) {
                let pct = (total / src_size as f64 - 1.0) * 100.0;
                size.push_str(&format!(
                    " · {}{:.0}% vs. the source ({})",
                    if pct < 0.0 { "−" } else { "+" },
                    pct.abs(),
                    format_size(src_size)
                ));
            }
            add(&mut g, "Size", &size);
            if let Some((fps, calibrated)) = super::analysis::estimate_fps(e, r) {
                let frames = d * src.fps.unwrap_or(24.0);
                add(&mut g, 
                    "Encode Time",
                    &format!(
                        "{old}≈ {} at {fps:.0} fps{}",
                        format_duration(frames / fps),
                        if calibrated { " (calibrated from earlier encodes)" } else { " (test encode speed — not calibrated yet)" }
                    ),
                );
            }
        }
        None => {
            let wait = if busy { "after the test encode — it waits until the queue finishes" } else { "after the test encode (Overview › Analysis)" };
            add(&mut g, "Video Bitrate", &format!("{wait}{source_rate}"));
            add(&mut g, 
                "Size",
                &format!("audio and subtitles ≈ {} · video {wait}", format_size(tracks as u64)),
            );
        }
    }
    g
}

/// Audio trake izlaza: šta postaju, bitrate, veličina i od čega.
pub fn audio_rows(info: &MediaInfo, r: &plan::Resolved) -> Rows {
    let d = info.duration.unwrap_or(0.0);
    let kept: Vec<&plan::ResolvedAudio> = r.audio.iter().filter(|a| a.keep).collect();
    let mut g = Rows::new();
    if kept.is_empty() {
        add(&mut g, "No Audio", "Every audio track is dropped (Tracks)");
    }
    let channels = |n: u32| match n {
        1 => "Mono".to_string(),
        2 => "2.0".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n} ch"),
    };
    for a in kept {
        let source = format!("{} {}", a.stream.codec_label(), a.stream.channels_label());
        let size = super::analysis::audio_bytes(a, d).map(|b| format!(" · ≈ {}", format_size(b as u64))).unwrap_or_default();
        let mut value = match a.codec {
            AudioCodec::Opus => format!("Opus {} · {} kb/s{size} — converted from {source}", channels(a.out_channels()), a.bitrate),
            AudioCodec::Flac => format!("FLAC {} · lossless{size} — converted from {source}", channels(a.out_channels())),
            AudioCodec::Copy => {
                let rate = a.stream.bit_rate.map(|b| format!(" · {}", format_bitrate(b))).unwrap_or_default();
                format!("{source}{rate}{size} — copied")
            }
        };
        if a.codec != AudioCodec::Copy && crate::encode::rules::is_atmos(&a.stream) {
            value.push_str(" · Atmos objects lost (7.1 bed)");
        }
        let mut title = language(&a.language);
        if a.default {
            title.push_str(" · default");
        }
        add(&mut g, &title, &value);
    }
    g
}

/// Titlovi izlaza.
pub fn subtitle_rows(info: &MediaInfo, r: &plan::Resolved) -> Rows {
    let d = info.duration.unwrap_or(0.0);
    let kept: Vec<&plan::ResolvedSubtitle> = r.subtitles.iter().filter(|t| t.keep).collect();
    let mut g = Rows::new();
    if kept.is_empty() {
        let why = if r.container == Container::Mp4 && !r.subtitles.is_empty() {
            "MP4 can't hold the subtitles — MKV in Container › Format keeps them"
        } else {
            "Every subtitle track is dropped (Tracks)"
        };
        add(&mut g, "No Subtitles", why);
    }
    for t in kept {
        let size = super::analysis::subtitle_bytes(t, d).map(|b| format!(" · ≈ {}", format_size(b as u64))).unwrap_or_default();
        let value = if t.stream.codec == "mov_text" {
            format!("SRT{size} — converted from TX3G")
        } else {
            let kind = if matches!(t.stream.codec.as_str(), "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle") { " (image)" } else { "" };
            format!("{}{kind}{size} — copied", crate::media::probe::codec_display(&t.stream.codec))
        };
        let mut title = language(&t.language);
        if t.default {
            title.push_str(" · default");
        }
        if t.forced {
            title.push_str(" · forced");
        }
        if let Some(name) = t.title.as_deref().filter(|n| !n.is_empty()) {
            title.push_str(&format!(" · {name}"));
        }
        add(&mut g, &title, &value);
    }
    g
}

/// Poglavlja u izlazu: „12 chapters copied from the source“.
pub fn chapters_text(info: &MediaInfo, s: &JobSettings) -> String {
    match plan::resolve(info, s).map(|r| r.chapters) {
        Some(Chapters::Copy) => format!("{} copied from the source", plural(info.chapters, "chapter")),
        Some(Chapters::Every(n)) => match info.duration.map(|d| plan::generated_chapters(d, n).len()).unwrap_or(0) {
            0 => "none — the video is too short for the interval".into(),
            k => format!("{} created, every {n} minutes", plural(k, "chapter")),
        },
        _ => "none".to_string(),
    }
}
