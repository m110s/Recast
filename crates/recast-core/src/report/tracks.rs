//! Tabela **Tracks**: šta se radi sa svakom trakom i poglavljima (podaci za interfejs).

use super::output::language as lang;
use crate::{
    encode::plan,
    media::{MediaInfo, probe::codec_display},
    queue::settings::{Chapters, Container, JobSettings},
    util::format_duration as fmt,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Video,
    Audio,
    Subtitle,
    /// Poglavlja (kao u mkv-processor-u: red u tabeli, uključen = prenose se).
    Chapters,
}

/// „Indeks“ reda Chapters (nije tok izvora; kolona Index ga ne prikazuje).
pub const CHAPTERS_ROW: u32 = u32::MAX;

/// „12 chapters“ / „1 chapter“.
pub fn chapters_label(n: usize) -> String {
    format!("{n} chapter{}", if n == 1 { "" } else { "s" })
}

/// Šta se radi sa poglavljima (kolona Action, panel).
pub fn chapters_action(c: Chapters) -> String {
    match c {
        Chapters::Copy => "Copy".into(),
        Chapters::Every(n) => format!("Every {n} min"),
        Chapters::Drop => "Drop".into(),
    }
}

/// Sadržaj jednog reda tabele (osvežava se posle svake izmene).
#[derive(Debug, Clone, Default)]
pub struct RowData {
    pub index: u32,
    pub kind: Kind,
    pub keep: bool,
    /// Predlog pravila (Preferences › Streams); `keep` različit od njega = ručna izmena.
    pub auto_keep: bool,
    pub codec: String,
    pub language: String,
    pub title: String,
    pub action: String,
    pub default: bool,
    pub forced: bool,
    /// Akcija se razlikuje od predloga (istaknuto).
    pub action_edited: bool,
    /// Traka ne može u izlaz (MP4 bez titlova) — checkbox neaktivan, ovo je tooltip.
    pub blocked: Option<&'static str>,
}

/// Redovi tabele iz izvora + podešavanja.
pub fn rows(info: &MediaInfo, s: &JobSettings) -> Vec<RowData> {
    let Some(r) = plan::resolve(info, s) else { return Vec::new() };
    let mut out = Vec::new();
    let v = &r.video;
    out.push(RowData {
        index: v.stream.index,
        kind: Kind::Video,
        keep: true,
        auto_keep: true,
        codec: codec_display(&v.stream.codec),
        language: lang(&v.language),
        title: v.title.clone().unwrap_or_default(),
        action: format!("{} · {} {}", v.encoder.short(), v.encoder.quality_name(), v.crf),
        action_edited: s.encoder.is_some() || s.crf.is_some(),
        default: false,
        forced: false,
        blocked: None,
    });
    for a in &r.audio {
        let e = s.track(a.stream.index);
        out.push(RowData {
            index: a.stream.index,
            kind: Kind::Audio,
            keep: a.keep,
            auto_keep: a.auto_keep,
            codec: format!("{} {}", a.stream.codec_label(), a.stream.channels_label()),
            language: lang(&a.language),
            title: a.title.clone().unwrap_or_default(),
            action: a.action_label(),
            action_edited: e.codec.is_some() || e.bitrate.is_some() || e.downmix.is_some(),
            default: a.default,
            forced: a.forced,
            blocked: None,
        });
    }
    for t in &r.subtitles {
        out.push(RowData {
            index: t.stream.index,
            kind: Kind::Subtitle,
            keep: t.keep,
            auto_keep: t.auto_keep,
            codec: codec_display(&t.stream.codec),
            language: lang(&t.language),
            title: t.title.clone().unwrap_or_default(),
            action: if !t.keep {
                "Drop".into()
            } else if t.stream.codec == "mov_text" {
                "To SRT".into()
            } else {
                "Copy".into()
            },
            action_edited: false,
            default: t.default,
            forced: t.forced,
            blocked: (r.container == Container::Mp4).then_some("MP4 can't hold subtitles — choose MKV in Output › Format to keep them"),
        });
    }
    // Poglavlja: red i kad ih izvor nema (mogu da se naprave).
    let made = match r.chapters {
        Chapters::Every(n) => info.duration.map(|d| plan::generated_chapters(d, n).len()).unwrap_or(0),
        _ => 0,
    };
    out.push(RowData {
        index: CHAPTERS_ROW,
        kind: Kind::Chapters,
        keep: r.chapters != Chapters::Drop,
        auto_keep: r.auto_chapters != Chapters::Drop,
        codec: String::new(),
        language: String::new(),
        title: match (info.chapters, r.chapters) {
            (_, Chapters::Every(_)) if made == 0 => "None — video too short".into(),
            (_, Chapters::Every(_)) => format!("{} (created)", chapters_label(made)),
            (0, _) => "None in the source".into(),
            (n, _) => chapters_label(n),
        },
        action: chapters_action(r.chapters),
        action_edited: s.chapters.is_some_and(|c| c != r.auto_chapters),
        default: false,
        forced: false,
        blocked: None,
    });
    out
}

/// Poglavlja u izlazu: (početak, naziv).
pub fn chapter_marks(info: &MediaInfo, mode: Chapters) -> Vec<(f64, String)> {
    match mode {
        Chapters::Copy => info
            .chapter_list
            .iter()
            .enumerate()
            .map(|(i, c)| (c.start, c.title.clone().unwrap_or_else(|| format!("Chapter {:02}", i + 1))))
            .collect(),
        Chapters::Every(n) => info
            .duration
            .map(|d| plan::generated_chapters(d, n))
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(i, t)| (t, format!("Chapter {:02}", i + 1)))
            .collect(),
        Chapters::Drop => Vec::new(),
    }
}

/// „0:00 – 1:00:00 · every 5 min · created“.
pub fn chapters_summary(marks: &[(f64, String)], duration: f64, mode: Chapters) -> String {
    let mut parts = Vec::new();
    if let (Some(first), Some(last)) = (marks.first(), marks.last()) {
        parts.push(format!("{} – {}", fmt(first.0), fmt(last.0)));
    }
    match mode {
        Chapters::Every(n) => parts.push(format!("every {n} min · created")),
        _ => {
            if marks.len() > 1 && duration > 0.0 {
                let avg = (duration - marks[0].0) / marks.len() as f64;
                parts.push(if avg >= 90.0 {
                    format!("about every {} min", (avg / 60.0).round())
                } else {
                    format!("about every {} s", avg.round())
                });
            }
            parts.push("copied from the source".into());
        }
    }
    parts.join(" · ")
}
