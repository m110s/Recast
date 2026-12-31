//! Činjenice o izvoru: zaglavlje posla, Source Details, red u listi Videos, pun ispis
//! ffprobe-a po trakama. Samo tekst — izgled crta interfejs.

use super::output::language;
use crate::{
    encode::{naming, plan},
    media::{
        MediaInfo,
        probe::{AudioStream, SubtitleStream, Transfer, VideoStream, codec_display},
        scan,
    },
    util::{format_bitrate, format_duration, format_fps, format_size},
};

/// Drugi red zaglavlja: „3840×2160 · HEVC Main 10 · Dolby Vision P7.6 + HDR10 · 23.976 fps ·
/// 1:11:02 · 48.2 GB · TrueHD Atmos 7.1 + 2 audio · 9 subtitles“.
pub fn header_facts(info: &MediaInfo) -> String {
    let mut s = info.summary();
    if let Some(a) = info.audio.first() {
        s.push_str(&format!(" · {} {}", a.codec_label(), a.channels_label()));
        if info.audio.len() > 1 {
            s.push_str(&format!(" + {} audio", info.audio.len() - 1));
        }
    }
    match info.subtitles.len() {
        0 => {}
        1 => s.push_str(" · 1 subtitle"),
        n => s.push_str(&format!(" · {n} subtitles")),
    }
    s
}

/// Kartica Source: ključne činjenice (ključ, vrednost). `crop` je tekst analize kadrova.
pub fn source_rows(info: &MediaInfo, crop: String) -> Vec<(&'static str, String)> {
    let mut rows: Vec<(&'static str, String)> = vec![("Container", info.container.clone())];
    if let Some(d) = info.duration {
        rows.push(("Duration", format_duration(d)));
    }
    if let Some(s) = info.size {
        let br = info.bit_rate.map(|b| format!(" · {}", format_bitrate(b))).unwrap_or_default();
        rows.push(("Size", format!("{}{br}", format_size(s))));
    }
    if let Some(v) = info.primary_video() {
        rows.push(("Video", format!("{} · {}×{}", v.codec_label(), v.width, v.height)));
        if let Some(f) = v.fps {
            rows.push(("Frame rate", format!("{} fps", format_fps(f))));
        }
        let depth = v.bit_depth.map(|d| format!("{d}-bit · ")).unwrap_or_default();
        rows.push(("Picture", format!("{depth}{}", v.hdr.label())));
        if let Some(cl) = v.hdr.content_light {
            rows.push(("MaxCLL / FALL", format!("{} / {} cd/m²", cl.max_cll, cl.max_fall)));
        }
        if let Some(md) = &v.hdr.mastering {
            rows.push(("Mastering", format!("{:.0} / {} cd/m²", md.max_lum, md.min_lum)));
        }
        if let Some(fo) = v.field_order.as_deref().filter(|f| *f != "progressive" && *f != "unknown") {
            rows.push(("Fields", fo.to_string()));
        }
        if let Some(b) = v.bit_rate {
            rows.push(("Video bitrate", format_bitrate(b)));
        }
    }
    rows.push(("Crop", crop));
    if info.chapters > 0 {
        rows.push(("Chapters", info.chapters.to_string()));
    }
    rows
}

/// „TrueHD Atmos · 7.1“ / „eng · default · 4.2 Mb/s · naslov“.
pub fn audio_track(a: &AudioStream) -> (String, String) {
    let mut sub = vec![a.language.clone().unwrap_or_else(|| "und".into())];
    if a.default {
        sub.push("default".into());
    }
    if let Some(b) = a.bit_rate {
        sub.push(format_bitrate(b));
    }
    if let Some(t) = &a.title {
        sub.push(t.clone());
    }
    (format!("{} · {}", a.codec_label(), a.channels_label()), sub.join(" · "))
}

/// „PGS · image“ / „eng · forced · default · naslov“.
pub fn subtitle_track(s: &SubtitleStream) -> (String, String) {
    let kind = if is_image_subtitle(&s.codec) { "image" } else { "text" };
    let mut sub = vec![s.language.clone().unwrap_or_else(|| "und".into())];
    if s.forced {
        sub.push("forced".into());
    }
    if s.default {
        sub.push("default".into());
    }
    if let Some(t) = &s.title {
        sub.push(t.clone());
    }
    (format!("{} · {kind}", codec_display(&s.codec)), sub.join(" · "))
}

pub fn is_image_subtitle(codec: &str) -> bool {
    matches!(codec, "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub")
}

/// Epizoda (SxxEyy u imenu) → (folder, sezona, „The Test Show · Season 1“).
pub fn season_of(path: &std::path::Path) -> Option<(std::path::PathBuf, u32, String)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let (season, _) = scan::episode_tag(&name)?;
    let (title, year, _) = naming::parse_name(&plan::clean_stem(path));
    let mut show = title.join(" ");
    if let Some(y) = year {
        show.push_str(&format!(" ({y})"));
    }
    let header = if show.is_empty() { format!("Season {season}") } else { format!("{show} · Season {season}") };
    Some((path.parent()?.to_path_buf(), season, header))
}

/// „2160p · HDR10 · DV · 1:11:02 · 48.2 GB“.
pub fn facts_line(info: &MediaInfo) -> String {
    let mut parts = Vec::new();
    if let Some(v) = info.primary_video() {
        parts.push(plan::res_label(v.width, v.height));
        let hdr = &v.hdr;
        if let Some(dv) = &hdr.dolby_vision {
            parts.push(format!("DV P{}", dv.profile));
        }
        if hdr.hdr10_plus {
            parts.push("HDR10+".into());
        } else if hdr.transfer == Some(Transfer::Pq) {
            parts.push("HDR10".into());
        } else if hdr.transfer == Some(Transfer::Hlg) {
            parts.push("HLG".into());
        }
        parts.push(codec_display(&v.codec));
    }
    if let Some(d) = info.duration {
        parts.push(format_duration(d));
    }
    if let Some(s) = info.size {
        parts.push(format_size(s));
    }
    parts.join(" · ")
}

/// „English · TrueHD Atmos 7.1“.
pub fn audio_line(a: &AudioStream) -> String {
    let mut s = format!("{} · {} {}", language(&a.language), a.codec_label(), a.channels_label());
    if a.default {
        s.push_str(" · default");
    }
    s
}

/// „Serbian · PGS · forced“.
pub fn subtitle_line(t: &SubtitleStream) -> String {
    let mut s = format!("{} · {}", language(&t.language), codec_display(&t.codec));
    if t.forced {
        s.push_str(" · forced");
    }
    if t.default {
        s.push_str(" · default");
    }
    s
}

// ------------------------------------------------------------ pun ispis po trakama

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
