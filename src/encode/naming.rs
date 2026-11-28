//! Ime izlaza po šablonu iz Preferences › General › Output (korisnik 2026-11-28):
//! očišćeno ime izvora (serija: ime + SxxEyy, film: ime + godina) pa opis enkoda —
//! `The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s`.
//!
//! Polja: `{title}`, `{year}`, `{episode}`, `{res}`, `{hdr}`, `{codec}`, `{audio}`,
//! `{tag}`, `{name}` (ime izvora kakvo jeste) i `{n}` (redni broj). Prazno polje nestaje
//! zajedno sa separatorom ispred sebe; reči unutar polja (`The.Rings…`, `Opus.7.1`) se
//! spajaju prvim separatorom iz šablona (podrazumevano tačka).

use super::{
    EncoderKind,
    plan::{self, Resolved, ResolvedAudio},
    rules,
};
use crate::{
    media::{MediaInfo, probe::AudioStream, probe::Transfer, scan},
    queue::settings::{AudioCodec, JobSettings},
};

/// Delovi imena jednog izlaza (prazno = polje se izostavlja).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NameParts {
    /// Ime izvora bez ekstenzije i bez `_(N)`.
    pub name: String,
    pub title: Vec<String>,
    pub year: Option<String>,
    /// „S01E01“.
    pub episode: Option<String>,
    /// „2160p“ — rezolucija izlaza (posle crop-a i smanjenja).
    pub res: String,
    /// „HDR“ / „DV.HDR“ / „HLG“; SDR prazno.
    pub hdr: Vec<String>,
    /// „AV1“ / „x265“.
    pub codec: String,
    /// Default audio traka izlaza: „Opus.7.1“, „TrueHD.Atmos.7.1“, „DDP.5.1“.
    pub audio: Vec<String>,
    pub tag: String,
}

/// Delovi imena iz izvora i razrešenih podešavanja posla.
pub fn parts(info: &MediaInfo, s: &JobSettings, tag: &str) -> NameParts {
    let name = plan::clean_stem(&info.path);
    let (title, year, episode) = parse_name(&name);
    let mut p = NameParts { name, title, year, episode, tag: tag.to_string(), ..Default::default() };
    if let Some(r) = plan::resolve(info, s) {
        fill_encode(&mut p, &r);
    }
    p
}

fn fill_encode(p: &mut NameParts, r: &Resolved) {
    let v = &r.video;
    let (w, h) = v.out_size();
    p.res = plan::res_label(w, h);
    p.codec = match v.encoder {
        EncoderKind::SvtAv1 | EncoderKind::VaapiAv1 => "AV1",
        EncoderKind::X265 => "x265",
    }
    .to_string();
    p.hdr = match (&v.dolby_vision, v.stream.hdr.transfer) {
        // P5 nema HDR10 osnovu.
        (Some(dk), _) if dk.mode == 0 => vec!["DV".into()],
        (Some(_), _) => vec!["DV".into(), "HDR".into()],
        (None, Some(Transfer::Pq)) => vec!["HDR".into()],
        (None, Some(Transfer::Hlg)) => vec!["HLG".into()],
        (None, None) => vec![],
    };
    let kept = || r.audio.iter().filter(|a| a.keep);
    if let Some(a) = kept().find(|a| a.default).or_else(|| kept().next()) {
        p.audio = audio_words(a);
    }
}

/// „Opus 7.1“ / „FLAC 5.1“; kopija: kodek izvora („TrueHD Atmos 7.1“, „DTS-HD MA 5.1“).
fn audio_words(a: &ResolvedAudio) -> Vec<String> {
    let mut w: Vec<String> = match a.codec {
        AudioCodec::Opus => vec!["Opus".into()],
        AudioCodec::Flac => vec!["FLAC".into()],
        AudioCodec::Copy => copy_codec_words(&a.stream),
    };
    w.push(match a.out_channels() {
        1 => "1.0".into(),
        2 => "2.0".into(),
        3 => "2.1".into(),
        6 => "5.1".into(),
        7 => "6.1".into(),
        8 => "7.1".into(),
        n => format!("{n}ch"),
    });
    w
}

fn copy_codec_words(s: &AudioStream) -> Vec<String> {
    let profile = s.profile.as_deref().unwrap_or("");
    let mut w: Vec<&str> = match s.codec.as_str() {
        "truehd" => vec!["TrueHD"],
        "eac3" => vec!["DDP"],
        "ac3" => vec!["DD"],
        "dts" if profile.contains("DTS:X") => vec!["DTS-X"],
        "dts" if profile.contains("MA") => vec!["DTS-HD", "MA"],
        "dts" if profile.contains("HRA") => vec!["DTS-HD", "HRA"],
        "dts" if profile.contains("ES") => vec!["DTS-ES"],
        "dts" => vec!["DTS"],
        "aac" => vec!["AAC"],
        "flac" => vec!["FLAC"],
        "opus" => vec!["Opus"],
        "mp3" => vec!["MP3"],
        "vorbis" => vec!["Vorbis"],
        c if c.starts_with("pcm") => vec!["LPCM"],
        c => return vec![c.to_ascii_uppercase()],
    };
    if rules::is_atmos(s) {
        w.push("Atmos");
    }
    w.into_iter().map(String::from).collect()
}

/// Predlog naslova u kontejneru (korisnik 2026-11-28: bez „stvari iz source-a“ —
/// naziv izdanja): „The Rings Of Power - S01E01“, „Dune Part Two (2024)“. `None` kad se
/// iz imena ne vidi naslov (tada ostaje naslov izvora).
pub fn container_title(input: &std::path::Path) -> Option<String> {
    let (title, year, episode) = parse_name(&plan::clean_stem(input));
    if title.is_empty() {
        return None;
    }
    let mut t = title.join(" ");
    if let Some(y) = year {
        t.push_str(&format!(" ({y})"));
    }
    if let Some(e) = episode {
        t.push_str(&format!(" - {e}"));
    }
    Some(t)
}

// ---------------------------------------------------------------- ime izvora

/// Ime izvora → (reči naslova, godina, „SxxEyy“). Serija: sve pre SxxEyy (godina na kraju
/// tog dela je godina), naslov epizode i ostatak se odbacuju. Film: sve do oznake
/// izdanja (2160p, BluRay, x265…), godina je poslednja godina pre nje.
pub fn parse_name(stem: &str) -> (Vec<String>, Option<String>, Option<String>) {
    // [Grupa] i slični blokovi u uglastim zagradama nisu deo imena.
    let mut clean = String::with_capacity(stem.len());
    let mut depth = 0u32;
    for c in stem.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => clean.push(c),
            _ => clean.push(' '),
        }
    }
    if let Some((pos, season, episode)) = scan::episode_tag_at(&clean) {
        let mut words = words(&clean[..pos]);
        let year = (words.len() >= 2 && words.last().is_some_and(|w| is_year(w))).then(|| words.pop()).flatten();
        return (words, year, Some(format!("S{season:02}E{episode:02}")));
    }
    let words = words(&clean);
    let end = words.iter().skip(1).position(|w| is_release_tag(w)).map(|i| i + 1).unwrap_or(words.len());
    match (1..end).rev().find(|&i| is_year(&words[i])) {
        Some(i) => (words[..i].to_vec(), Some(words[i].clone()), None),
        None => (words[..end].to_vec(), None, None),
    }
}

fn words(s: &str) -> Vec<String> {
    s.split(['.', '_', ' ', '(', ')', '{', '}'])
        .map(|w| w.trim_matches('-'))
        .filter(|w| !w.is_empty())
        .map(String::from)
        .collect()
}

/// Godina 1900 – sledeća godina (da „Blade Runner 2049“ ne bude godina).
fn is_year(w: &str) -> bool {
    let next = 1970 + std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() / 31_556_952)
        .unwrap_or(56) as u32
        + 1;
    w.len() == 4 && w.parse::<u32>().is_ok_and(|y| (1900..=next).contains(&y))
}

/// Početak opisa izdanja: rezolucija i izvor / kodek. Namerno bez reči koje mogu biti
/// deo naslova (Max, Web, Extended…).
fn is_release_tag(w: &str) -> bool {
    let l = w.to_ascii_lowercase();
    if let Some(num) = l.strip_suffix('p').or_else(|| l.strip_suffix('i')) {
        if (3..=4).contains(&num.len()) && num.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    matches!(
        l.as_str(),
        "4k" | "8k"
            | "uhd"
            | "bluray"
            | "blu-ray"
            | "bdrip"
            | "brrip"
            | "bdremux"
            | "remux"
            | "web-dl"
            | "webdl"
            | "webrip"
            | "hdtv"
            | "dvdrip"
            | "hdrip"
            | "x264"
            | "x265"
            | "h264"
            | "h265"
            | "hevc"
            | "av1"
            | "10bit"
            | "hdr"
            | "hdr10"
            | "dv"
    )
}

// ---------------------------------------------------------------- šablon

fn is_sep(c: char) -> bool {
    matches!(c, '.' | ' ' | '_' | '-')
}

/// Separator reči unutar polja: prvi `.`, razmak ili `_` u tekstu šablona van polja.
fn word_separator(pattern: &str) -> &'static str {
    let mut depth = 0;
    for c in pattern.chars() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            '.' if depth == 0 => return ".",
            ' ' if depth == 0 => return " ",
            '_' if depth == 0 => return "_",
            _ => {}
        }
    }
    "."
}

/// Ime po šablonu za redni broj `n`. Šablon bez `{n}`: `ime`, pa `ime_(2)`…
pub fn render(pattern: &str, p: &NameParts, n: u32) -> String {
    let sep = word_separator(pattern);
    let mut out = String::new();
    let mut rest = pattern;
    let mut numbered = false;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open..];
        let Some(close) = after.find('}') else {
            out.push_str(after);
            rest = "";
            break;
        };
        let key = &after[1..close];
        rest = &after[close + 1..];
        let value = match key {
            "n" => {
                numbered = true;
                n.to_string()
            }
            "name" => p.name.clone(),
            "title" => p.title.join(sep),
            "year" => p.year.clone().unwrap_or_default(),
            "episode" => p.episode.clone().unwrap_or_default(),
            "res" => p.res.clone(),
            "hdr" => p.hdr.join(sep),
            "codec" => p.codec.clone(),
            "audio" => p.audio.join(sep),
            "tag" => p.tag.clone(),
            _ => {
                // Nepoznato polje ostaje kako je napisano.
                out.push_str(&after[..=close]);
                continue;
            }
        };
        if !value.is_empty() {
            out.push_str(&value);
            continue;
        }
        // Prazno polje: bez praznih zagrada „()“ i bez separatora ispred (ili, na
        // početku imena, iza) sebe.
        if let Some(open_br) = out.chars().last().filter(|c| matches!(c, '(' | '[')) {
            let close_br = if open_br == '(' { ')' } else { ']' };
            if let Some(r) = rest.strip_prefix(close_br) {
                out.pop();
                rest = r;
            }
        }
        if out.chars().last().is_some_and(is_sep) {
            out.pop();
        } else if out.is_empty() {
            rest = rest.trim_start_matches(is_sep);
        }
    }
    out.push_str(rest);
    let mut name = out.trim_matches(|c: char| is_sep(c) || c.is_whitespace()).to_string();
    if name.is_empty() {
        name = if p.name.is_empty() { "output".into() } else { p.name.clone() };
    }
    if !numbered && n > 1 { format!("{name}_({n})") } else { name }
}

/// Izlaz Recast-a pored izvora („Film.2010.1080p.AV1.Opus.5.1.m110s“ uz izvor
/// „Film.2010.1080p.BluRay…“): isto ime / godina / epizoda i na kraju potpis.
pub fn looks_like_output(stem: &str, source_stem: &str, tag: &str) -> bool {
    if tag.is_empty() || stem == source_stem {
        return false;
    }
    let ends_with_tag = |s: &str| {
        let base = plan::strip_number_suffix(s).unwrap_or(s);
        base.len() > tag.len() && base.ends_with(tag) && base[..base.len() - tag.len()].chars().last().is_some_and(is_sep)
    };
    // Dva izlaza iste epizode (bez izvora u folderu) ostaju izvori.
    ends_with_tag(stem)
        && !ends_with_tag(source_stem)
        && parse_name(plan::strip_number_suffix(stem).unwrap_or(stem)) == parse_name(source_stem)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parse_names() {
        let (t, y, e) = parse_name("The.Rings.Of.Power.S01E01.2160p.UHD.BluRay.REMUX.DV.P7.HDR.[Group]");
        assert_eq!((t, y, e), (s(&["The", "Rings", "Of", "Power"]), None, Some("S01E01".into())));
        let (t, y, e) = parse_name("Doctor.Who.2005.s02e3.Tooth.and.Claw.1080p");
        assert_eq!((t, y, e), (s(&["Doctor", "Who"]), Some("2005".into()), Some("S02E03".into())));
        assert_eq!(parse_name("Blade.Runner.2049.2017.2160p.UHD"), (s(&["Blade", "Runner", "2049"]), Some("2017".into()), None));
        assert_eq!(parse_name("Antz (1998)"), (s(&["Antz"]), Some("1998".into()), None));
        assert_eq!(parse_name("1917.2019.1080p.BluRay.x264-GRP"), (s(&["1917"]), Some("2019".into()), None));
        assert_eq!(parse_name("Mad.Max.Fury.Road.2015.EXTENDED.1080p"), (s(&["Mad", "Max", "Fury", "Road"]), Some("2015".into()), None));
        assert_eq!(parse_name("Home Movie"), (s(&["Home", "Movie"]), None, None));
        assert_eq!(parse_name("[Grp] Some Anime - S01E05 [1080p]").0, s(&["Some", "Anime"]));
    }

    fn rop() -> NameParts {
        NameParts {
            name: "The.Rings.Of.Power.S01E01.2160p.UHD.BluRay".into(),
            title: s(&["The", "Rings", "Of", "Power"]),
            year: None,
            episode: Some("S01E01".into()),
            res: "2160p".into(),
            hdr: s(&["HDR"]),
            codec: "AV1".into(),
            audio: s(&["Opus", "7.1"]),
            tag: "m110s".into(),
        }
    }

    #[test]
    fn render_pattern() {
        let pat = crate::settings::DEFAULT_OUTPUT_NAME_PATTERN;
        assert_eq!(render(pat, &rop(), 1), "The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s");
        assert_eq!(render(pat, &rop(), 2), "The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s_(2)");
        // Film bez epizode, SDR, bez potpisa.
        let movie = NameParts {
            title: s(&["Antz"]),
            year: Some("1998".into()),
            episode: None,
            res: "1080p".into(),
            hdr: vec![],
            tag: String::new(),
            audio: s(&["TrueHD", "Atmos", "7.1"]),
            ..rop()
        };
        assert_eq!(render(pat, &movie, 1), "Antz.1998.1080p.AV1.TrueHD.Atmos.7.1");
        // Razmaci kao separator, prazna godina u zagradama nestaje.
        assert_eq!(render("{title} ({year}) {res}", &NameParts { year: None, ..movie.clone() }, 1), "Antz 1080p");
        assert_eq!(render("{title} ({year}) - {audio}", &movie, 1), "Antz (1998) - TrueHD Atmos 7.1");
        assert_eq!(render("{year}.{title}", &NameParts { year: None, ..movie.clone() }, 1), "Antz");
        // Stari šablon i nepoznato polje.
        assert_eq!(render("{name}_({n})", &rop(), 3), "The.Rings.Of.Power.S01E01.2160p.UHD.BluRay_(3)");
        assert_eq!(render("{title}.{foo}", &movie, 1), "Antz.{foo}");
    }

    #[test]
    fn container_titles() {
        let t = |p: &str| container_title(std::path::Path::new(p));
        assert_eq!(
            t("/v/The.Rings.Of.Power.S01E01.2160p.UHD.BluRay.REMUX.DV.P7.HDR.[Group].mkv").as_deref(),
            Some("The Rings Of Power - S01E01")
        );
        assert_eq!(t("/v/Dune.Part.Two.2024.2160p.UHD.BluRay.x265.mkv").as_deref(), Some("Dune Part Two (2024)"));
        assert_eq!(t("/v/Doctor.Who.2005.S02E03.1080p.mkv").as_deref(), Some("Doctor Who (2005) - S02E03"));
        assert_eq!(t("/v/S01E01.mkv"), None);
    }

    #[test]
    fn output_next_to_source() {
        let src = "The.Rings.Of.Power.S01E01.2160p.UHD.BluRay.REMUX.DV.P7.HDR.[Group]";
        assert!(looks_like_output("The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s", src, "m110s"));
        assert!(looks_like_output("The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s_(2)", src, "m110s"));
        assert!(!looks_like_output("The.Rings.Of.Power.S01E02.2160p.HDR.AV1.Opus.7.1.m110s", src, "m110s"));
        assert!(!looks_like_output(src, src, "m110s"));
        assert!(!looks_like_output(
            "The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s_(2)",
            "The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s",
            "m110s"
        ));
        assert!(!looks_like_output("The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s", src, ""));
    }
}
