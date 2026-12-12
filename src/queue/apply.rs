//! „Apply Settings“ (tab Videos, korisnik 2026-11-30): ručne izmene jednog videa se
//! prenose na druge (npr. epizode iste sezone). Kopira se samo ono što je ručno menjano —
//! Auto vrednosti (crop, film grain, CRF iz analize) ostaju Auto i mere se na svakom videu.
//! Trake se uparuju po tipu, jeziku i redosledu u tom jeziku (druga engleska audio traka
//! → druga engleska audio traka), ne po indeksu toka.

use super::settings::JobSettings;
use crate::media::MediaInfo;

/// Delovi podešavanja koji se prenose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Video,
    Crop,
    Tracks,
    Chapters,
    Output,
}

impl Part {
    pub const ALL: [Self; 5] = [Self::Video, Self::Crop, Self::Tracks, Self::Chapters, Self::Output];

    pub fn title(self) -> &'static str {
        match self {
            Self::Video => "Video",
            Self::Crop => "Crop",
            Self::Tracks => "Tracks",
            Self::Chapters => "Chapters",
            Self::Output => "Output Folder and Format",
        }
    }
}

/// Vrsta toka i njegovo mesto: (vrsta, jezik, redni broj u tom jeziku).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Slot {
    kind: Kind,
    language: String,
    nth: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Video,
    Audio,
    Subtitle,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Self::Video => "video",
            Self::Audio => "audio",
            Self::Subtitle => "subtitle",
        }
    }
}

fn lang(l: &Option<String>) -> String {
    l.as_deref().filter(|l| !l.is_empty()).unwrap_or("und").to_string()
}

/// Svi tokovi (indeks → mesto).
fn slots(info: &MediaInfo) -> Vec<(u32, Slot)> {
    let mut out: Vec<(u32, Slot)> = Vec::new();
    let mut push = |index: u32, kind: Kind, language: String| {
        let nth = out.iter().filter(|(_, s)| s.kind == kind && s.language == language).count();
        out.push((index, Slot { kind, language, nth }));
    };
    for v in info.video.iter().filter(|v| !v.attached_pic) {
        // Video: jezik se ne gleda (često „und“ u jednoj epizodi, „eng“ u drugoj).
        push(v.index, Kind::Video, String::new());
    }
    for a in &info.audio {
        push(a.index, Kind::Audio, lang(&a.language));
    }
    for s in &info.subtitles {
        push(s.index, Kind::Subtitle, lang(&s.language));
    }
    out
}

/// „2nd English audio“ / „English audio“.
fn slot_label(s: &Slot) -> String {
    let language = if s.language.is_empty() { String::new() } else { format!("{} ", crate::catalog::language_name(&s.language)) };
    let nth = match s.nth {
        0 => String::new(),
        1 => "2nd ".into(),
        2 => "3rd ".into(),
        n => format!("{}th ", n + 1),
    };
    format!("{nth}{language}{}", s.kind.name())
}

/// Prenesi izabrane delove iz `src` u `dst`. Vraća probleme (šta nije moglo da se prenese
/// — npr. epizoda nema englesku audio traku); prazno = sve preneto.
pub fn apply(src: &JobSettings, src_info: &MediaInfo, dst: &mut JobSettings, dst_info: &MediaInfo, parts: &[Part]) -> Vec<String> {
    let mut problems = Vec::new();
    for part in parts {
        match part {
            Part::Video => {
                dst.deinterlace = src.deinterlace;
                dst.encoder = src.encoder;
                dst.crf = src.crf;
                dst.preset = src.preset;
                dst.film_grain = src.film_grain;
                dst.grain_denoise = src.grain_denoise;
                dst.tune = src.tune;
                dst.variance_boost = src.variance_boost;
                dst.vb_strength = src.vb_strength;
                dst.vb_octile = src.vb_octile;
                dst.extra_params = src.extra_params.clone();
                dst.ten_bit = src.ten_bit;
                dst.dolby_vision = src.dolby_vision;
                dst.scale = src.scale;
                dst.keyint_secs = src.keyint_secs;
                let dv = |i: &MediaInfo| i.primary_video().is_some_and(|v| v.hdr.dolby_vision.is_some());
                if src.dolby_vision == Some(true) && !dv(dst_info) {
                    problems.push("no Dolby Vision in this video — it stays HDR10".into());
                }
            }
            Part::Crop => dst.crop_choice = src.crop_choice,
            Part::Chapters => dst.chapters = src.chapters,
            Part::Output => {
                dst.output_dir = src.output_dir.clone();
                dst.container = src.container;
            }
            Part::Tracks => {
                dst.tracks.clear();
                let from = slots(src_info);
                let to = slots(dst_info);
                for (index, edit) in &src.tracks {
                    let Some((_, slot)) = from.iter().find(|(i, _)| i == index) else { continue };
                    match to.iter().find(|(_, s)| s == slot) {
                        Some((target, _)) => {
                            dst.tracks.insert(*target, edit.clone());
                        }
                        None => problems.push(format!("no {} track", slot_label(slot))),
                    }
                }
            }
        }
    }
    problems
}

/// Kratak opis ručnih izmena po delu (prazno = sve Auto) — za dijalog.
pub fn describe(s: &JobSettings, info: &MediaInfo, part: Part) -> Vec<String> {
    let mut out = Vec::new();
    match part {
        Part::Video => {
            if let Some(e) = s.encoder {
                out.push(e.label().to_string());
            }
            if let Some(c) = s.crf {
                out.push(format!("CRF / QP {c}"));
            }
            if let Some(p) = s.preset {
                out.push(format!("preset {p}"));
            }
            if let Some(g) = s.film_grain {
                out.push(format!("film grain {g}"));
            }
            if let Some(d) = s.grain_denoise {
                out.push(if d { "grain removal on".into() } else { "grain removal off".into() });
            }
            if let Some(t) = s.tune {
                out.push(format!("tune {t}"));
            }
            if let Some(vb) = s.variance_boost {
                out.push(if vb { "Variance Boost on".into() } else { "Variance Boost off".into() });
            }
            if s.vb_strength.is_some() || s.vb_octile.is_some() {
                out.push("Variance Boost strength / octile".into());
            }
            if s.extra_params.is_some() {
                out.push("extra parameters".into());
            }
            if let Some(b) = s.ten_bit {
                out.push(if b { "10-bit".into() } else { "8-bit".into() });
            }
            if let Some(dv) = s.dolby_vision {
                out.push(if dv { "Keep Dolby Vision".into() } else { "HDR10 only".into() });
            }
            if let Some(h) = s.scale {
                out.push(format!("{h}p"));
            }
            if let Some(k) = s.keyint_secs {
                out.push(format!("keyframe {k} s"));
            }
            if let Some(d) = s.deinterlace {
                out.push(if d { "deinterlace on".into() } else { "deinterlace off".into() });
            }
        }
        Part::Crop => match s.crop_choice {
            Some(super::settings::CropChoice::Off) => out.push("no crop".into()),
            Some(super::settings::CropChoice::Custom(r)) => out.push(format!("custom {}×{}", r.w, r.h)),
            None => {}
        },
        Part::Chapters => match s.chapters {
            Some(super::settings::Chapters::Copy) => out.push("copied from the source".into()),
            Some(super::settings::Chapters::Every(m)) => out.push(format!("created every {m} min")),
            Some(super::settings::Chapters::Drop) => out.push("none".into()),
            None => {}
        },
        Part::Output => {
            if let Some(d) = &s.output_dir {
                out.push(d.to_string_lossy().into_owned());
            }
            if let Some(c) = s.container {
                out.push(c.label().to_string());
            }
        }
        Part::Tracks => {
            let all = slots(info);
            for (index, e) in &s.tracks {
                let Some((_, slot)) = all.iter().find(|(i, _)| i == index) else { continue };
                let mut what = Vec::new();
                match e.keep {
                    Some(false) => what.push("dropped".to_string()),
                    Some(true) => what.push("kept".into()),
                    None => {}
                }
                if let Some(c) = e.codec {
                    what.push(
                        match c {
                            super::settings::AudioCodec::Copy => "copy",
                            super::settings::AudioCodec::Opus => "Opus",
                            super::settings::AudioCodec::Flac => "FLAC",
                        }
                        .into(),
                    );
                }
                if let Some(b) = e.bitrate {
                    what.push(format!("{b}k"));
                }
                if e.downmix.is_some() {
                    what.push("channels".into());
                }
                if let Some(l) = &e.language {
                    what.push(format!("language {l}"));
                }
                if e.title.is_some() {
                    what.push("title".into());
                }
                if let Some(d) = e.default {
                    what.push(if d { "default".into() } else { "not default".into() });
                }
                if let Some(f) = e.forced {
                    what.push(if f { "forced".into() } else { "not forced".into() });
                }
                out.push(format!("{}: {}", slot_label(slot), what.join(" ")));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::probe::{AudioStream, SubtitleStream, VideoStream};
    use crate::queue::settings::{AudioCodec, TrackEdit};

    fn info(video: u32, audio: &[(u32, &str)], subs: &[(u32, &str)]) -> MediaInfo {
        MediaInfo {
            video: vec![VideoStream { index: video, ..Default::default() }],
            audio: audio.iter().map(|(i, l)| AudioStream { index: *i, language: Some(l.to_string()), ..Default::default() }).collect(),
            subtitles: subs.iter().map(|(i, l)| SubtitleStream { index: *i, language: Some(l.to_string()), ..Default::default() }).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn tracks_map_by_language_and_order() {
        // Izvor: 0 video, 1 eng, 2 eng (komentar), 3 srp titl. Cilj: drugi raspored indeksa.
        let a = info(0, &[(1, "eng"), (2, "eng")], &[(3, "srp")]);
        let b = info(0, &[(1, "ger"), (2, "eng"), (3, "eng")], &[(4, "eng"), (5, "srp")]);
        let mut src = JobSettings::default();
        src.crf = Some(23);
        src.edit_track(1, |t| t.codec = Some(AudioCodec::Opus));
        src.edit_track(2, |t| t.keep = Some(false));
        src.edit_track(3, |t| t.forced = Some(true));
        let mut dst = JobSettings { crf: Some(40), ..Default::default() };
        let problems = apply(&src, &a, &mut dst, &b, &Part::ALL);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(dst.crf, Some(23));
        assert_eq!(dst.track(2).codec, Some(AudioCodec::Opus));
        assert_eq!(dst.track(3).keep, Some(false));
        assert_eq!(dst.track(5).forced, Some(true));
        assert_eq!(dst.track(1), TrackEdit::default());
    }

    #[test]
    fn missing_track_is_reported() {
        let a = info(0, &[(1, "eng"), (2, "srp")], &[]);
        let b = info(0, &[(1, "eng")], &[]);
        let mut src = JobSettings::default();
        src.edit_track(2, |t| t.keep = Some(true));
        let mut dst = JobSettings::default();
        let problems = apply(&src, &a, &mut dst, &b, &[Part::Tracks]);
        assert_eq!(problems, vec!["no Serbian audio track".to_string()]);
        assert!(dst.tracks.is_empty());
    }

    #[test]
    fn only_chosen_parts() {
        let a = info(0, &[(1, "eng")], &[]);
        let mut src = JobSettings { crf: Some(20), ..Default::default() };
        src.edit_track(1, |t| t.keep = Some(false));
        let mut dst = JobSettings::default();
        apply(&src, &a, &mut dst, &a, &[Part::Tracks]);
        assert_eq!(dst.crf, None);
        assert_eq!(dst.track(1).keep, Some(false));
        assert_eq!(describe(&src, &a, Part::Tracks), vec!["English audio: dropped".to_string()]);
    }
}
