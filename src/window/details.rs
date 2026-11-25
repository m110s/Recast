//! Stranica sa detaljima izabrane stavke (rezultat ffprobe-a).

use adw::prelude::*;

use crate::{
    media::{
        MediaInfo,
        probe::{AudioStream, SubtitleStream, VideoStream, codec_display},
    },
    queue::{ItemState, QueueItem},
    util::{format_bitrate, format_duration, format_fps, format_size},
};

pub fn build_page(item: &QueueItem) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();

    match (item.state(), item.info()) {
        (_, Some(info)) => fill_info(&page, &info),
        (ItemState::Error, None) => {
            let g = group("Error", None);
            g.add(&row("ffprobe", &item.error()));
            page.add(&g);
        }
        _ => {
            let g = group("Analysis", None);
            g.add(&row("Status", "Reading metadata…"));
            page.add(&g);
        }
    }
    page
}

fn fill_info(page: &adw::PreferencesPage, info: &MediaInfo) {
    // Datoteka
    let g = group("File", None);
    g.add(&row("Path", &info.path.to_string_lossy()));
    g.add(&row("Container", &info.container));
    if let Some(d) = info.duration {
        g.add(&row("Duration", &format_duration(d)));
    }
    if let Some(s) = info.size {
        g.add(&row("Size", &format_size(s)));
    }
    if let Some(b) = info.bit_rate {
        g.add(&row("Overall bitrate", &format_bitrate(b)));
    }
    if info.chapters > 0 {
        g.add(&row("Chapters", &info.chapters.to_string()));
    }
    page.add(&g);

    // Video
    let mut videos = info.video.iter().filter(|v| !v.attached_pic);
    if let Some(v) = videos.next() {
        page.add(&video_group("Video", v));
    }
    for v in videos {
        page.add(&video_group(&format!("Additional video stream #{}", v.index), v));
    }

    // Audio
    if !info.audio.is_empty() {
        let g = group(&format!("Audio ({})", info.audio.len()), None);
        for a in &info.audio {
            g.add(&audio_row(a));
        }
        page.add(&g);
    }

    // Titlovi
    if !info.subtitles.is_empty() {
        let g = group(&format!("Subtitles ({})", info.subtitles.len()), None);
        for s in &info.subtitles {
            g.add(&subtitle_row(s));
        }
        page.add(&g);
    }
}

fn video_group(title: &str, v: &VideoStream) -> adw::PreferencesGroup {
    let g = group(title, Some(&format!("Stream #{}", v.index)));
    g.add(&row("Codec", &v.codec_label()));
    g.add(&row("Resolution", &format!("{}×{}", v.width, v.height)));
    if let Some(fps) = v.fps {
        g.add(&row("Frame rate", &format!("{} fps", format_fps(fps))));
    }
    let depth = v
        .bit_depth
        .map(|d| format!("{d}-bit"))
        .unwrap_or_else(|| "?".into());
    g.add(&row(
        "Bit depth / pixel format",
        &format!("{depth} · {}", opt(&v.pix_fmt)),
    ));
    g.add(&row("HDR", &v.hdr.label()));
    if let Some(md) = &v.hdr.mastering {
        g.add(&row("Mastering display", &md.label()));
    }
    if let Some(cl) = &v.hdr.content_light {
        g.add(&row(
            "MaxCLL / MaxFALL",
            &format!("{} / {} cd/m²", cl.max_cll, cl.max_fall),
        ));
    }
    g.add(&row(
        "Color (primaries / transfer / matrix / range)",
        &format!(
            "{} / {} / {} / {}",
            opt(&v.color.primaries),
            opt(&v.color.transfer),
            opt(&v.color.matrix),
            opt(&v.color.range)
        ),
    ));
    if v.sar.is_some() || v.dar.is_some() {
        g.add(&row(
            "SAR / DAR",
            &format!("{} / {}", opt(&v.sar), opt(&v.dar)),
        ));
    }
    if let Some(fo) = &v.field_order {
        g.add(&row("Field order", fo));
    }
    if let Some(b) = v.bit_rate {
        g.add(&row("Bitrate", &format_bitrate(b)));
    }
    g
}

fn audio_row(a: &AudioStream) -> adw::ActionRow {
    let title = format!(
        "#{} · {} · {}",
        a.index,
        a.codec_label(),
        a.channels_label()
    );
    let mut sub = vec![
        a.language
            .clone()
            .unwrap_or_else(|| "unknown language".into()),
    ];
    if let Some(r) = a.sample_rate {
        sub.push(if r % 1000 == 0 {
            format!("{} kHz", r / 1000)
        } else {
            format!("{:.1} kHz", r as f64 / 1000.0)
        });
    }
    if let Some(b) = a.bit_rate {
        sub.push(format_bitrate(b));
    }
    if a.default {
        sub.push("default".into());
    }
    if let Some(t) = &a.title {
        sub.push(t.clone());
    }
    row(&title, &sub.join(" · "))
}

fn subtitle_row(s: &SubtitleStream) -> adw::ActionRow {
    let title = format!(
        "#{} · {} · {}",
        s.index,
        codec_display(&s.codec),
        s.language.as_deref().unwrap_or("?")
    );
    let mut sub = Vec::new();
    if s.forced {
        sub.push("forced".to_string());
    }
    if s.default {
        sub.push("default".to_string());
    }
    if let Some(t) = &s.title {
        sub.push(t.clone());
    }
    row(&title, &sub.join(" · "))
}

// ------------------------------------------------------------ gradivni blokovi

fn group(title: &str, description: Option<&str>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder()
        .title(glib_escape(title))
        .build();
    if let Some(d) = description {
        g.set_description(Some(&glib_escape(d)));
    }
    g
}

fn row(title: &str, value: &str) -> adw::ActionRow {
    // use-markup mora biti isključen PRE postavljanja teksta (imena fajlova/traka mogu imati '&', '<').
    let row = adw::ActionRow::builder()
        .use_markup(false)
        .subtitle_selectable(true)
        .css_classes(["property"])
        .build();
    row.set_title(title);
    row.set_subtitle(value);
    row
}

/// Naslovi grupa se tumače kao Pango markup.
fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

fn opt(v: &Option<String>) -> &str {
    v.as_deref().unwrap_or("?")
}
