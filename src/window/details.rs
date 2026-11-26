//! Pun ispis ffprobe-a po trakama (ranije kartica Details u centru, sada sklopiva
//! sekcija „ffprobe Details“ na dnu Info taba). Samo podaci — izgled je u `info_tab.rs`.

use crate::{
    media::{
        MediaInfo,
        probe::{AudioStream, SubtitleStream, VideoStream, codec_display},
    },
    util::{format_bitrate, format_duration, format_fps, format_size},
};

/// Jedna grupa: naslov („Video · stream #0“) i parovi ključ → vrednost.
pub struct Section {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

pub fn sections(info: &MediaInfo) -> Vec<Section> {
    let mut out = Vec::new();

    let mut file = vec![
        ("Path".to_string(), info.path.to_string_lossy().into_owned()),
        ("Container".into(), info.container.clone()),
    ];
    if let Some(d) = info.duration {
        file.push(("Duration".into(), format_duration(d)));
    }
    if let Some(s) = info.size {
        file.push(("Size".into(), format!("{} ({s} bytes)", format_size(s))));
    }
    if let Some(b) = info.bit_rate {
        file.push(("Overall bitrate".into(), format_bitrate(b)));
    }
    file.push(("Chapters".into(), info.chapters.to_string()));
    if info.other_streams > 0 {
        file.push(("Other streams".into(), info.other_streams.to_string()));
    }
    out.push(Section { title: "File".into(), rows: file });

    for v in info.video.iter().filter(|v| !v.attached_pic) {
        out.push(video_section(v));
    }
    for a in &info.audio {
        out.push(audio_section(a));
    }
    for s in &info.subtitles {
        out.push(subtitle_section(s));
    }
    out
}

fn video_section(v: &VideoStream) -> Section {
    let mut rows = vec![
        ("Codec".to_string(), v.codec_label()),
        ("Resolution".into(), format!("{}×{}", v.width, v.height)),
    ];
    if let Some(fps) = v.fps {
        rows.push(("Frame rate".into(), format!("{} fps", format_fps(fps))));
    }
    let depth = v.bit_depth.map(|d| format!("{d}-bit")).unwrap_or_else(|| "?".into());
    rows.push(("Bit depth / pixel format".into(), format!("{depth} · {}", opt(&v.pix_fmt))));
    rows.push(("HDR".into(), v.hdr.label()));
    if let Some(md) = &v.hdr.mastering {
        rows.push(("Mastering display".into(), md.label()));
    }
    if let Some(cl) = &v.hdr.content_light {
        rows.push(("MaxCLL / MaxFALL".into(), format!("{} / {} cd/m²", cl.max_cll, cl.max_fall)));
    }
    rows.push((
        "Primaries / transfer / matrix / range".into(),
        format!(
            "{} / {} / {} / {}",
            opt(&v.color.primaries),
            opt(&v.color.transfer),
            opt(&v.color.matrix),
            opt(&v.color.range)
        ),
    ));
    if v.sar.is_some() || v.dar.is_some() {
        rows.push(("SAR / DAR".into(), format!("{} / {}", opt(&v.sar), opt(&v.dar))));
    }
    if let Some(fo) = &v.field_order {
        rows.push(("Field order".into(), fo.clone()));
    }
    if let Some(b) = v.bit_rate {
        rows.push(("Bitrate".into(), format_bitrate(b)));
    }
    if let Some(l) = &v.language {
        rows.push(("Language".into(), l.clone()));
    }
    if let Some(t) = &v.title {
        rows.push(("Title".into(), t.clone()));
    }
    Section { title: format!("Video · stream #{}", v.index), rows }
}

fn audio_section(a: &AudioStream) -> Section {
    let mut rows = vec![
        ("Codec".to_string(), a.codec_label()),
        ("Channels".into(), a.channels_label()),
        ("Language".into(), a.language.clone().unwrap_or_else(|| "unknown".into())),
    ];
    if let Some(r) = a.sample_rate {
        let rate = if r % 1000 == 0 { format!("{} kHz", r / 1000) } else { format!("{:.1} kHz", r as f64 / 1000.0) };
        rows.push(("Sample rate".into(), rate));
    }
    if let Some(b) = a.bit_rate {
        rows.push(("Bitrate".into(), format_bitrate(b)));
    }
    rows.push(("Default".into(), yes_no(a.default)));
    if let Some(t) = &a.title {
        rows.push(("Title".into(), t.clone()));
    }
    Section { title: format!("Audio · stream #{}", a.index), rows }
}

fn subtitle_section(s: &SubtitleStream) -> Section {
    let mut rows = vec![
        ("Codec".to_string(), codec_display(&s.codec)),
        ("Language".into(), s.language.clone().unwrap_or_else(|| "unknown".into())),
        ("Default".into(), yes_no(s.default)),
        ("Forced".into(), yes_no(s.forced)),
    ];
    if let Some(t) = &s.title {
        rows.push(("Title".into(), t.clone()));
    }
    Section { title: format!("Subtitle · stream #{}", s.index), rows }
}

fn yes_no(b: bool) -> String {
    if b { "yes".into() } else { "no".into() }
}

fn opt(v: &Option<String>) -> &str {
    v.as_deref().unwrap_or("?")
}
