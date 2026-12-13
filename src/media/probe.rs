//! ffprobe → MediaInfo. Pokreće se kao podproces (JSON izlaz), poziva se van UI niti.

use std::{
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use serde_json::Value;

use crate::util::{format_duration, format_fps, format_size};

// ---------------------------------------------------------------- javni model

#[derive(Debug, Clone, Default)]
pub struct MediaInfo {
    pub path: PathBuf,
    pub container: String,
    /// Naslov u kontejneru (MKV „title“).
    pub title: Option<String>,
    pub duration: Option<f64>,
    pub size: Option<u64>,
    pub bit_rate: Option<u64>,
    pub chapters: usize,
    /// Poglavlja izvora (početak, naslov) — panel Chapters u kartici Tracks.
    pub chapter_list: Vec<Chapter>,
    pub video: Vec<VideoStream>,
    pub audio: Vec<AudioStream>,
    pub subtitles: Vec<SubtitleStream>,
    /// Trake koje nisu video/audio/titl (attachment — fontovi, data) + omoti (attached_pic).
    pub other_streams: usize,
    /// Ceo ffprobe JSON (Info tab → „Copy ffprobe JSON“).
    pub raw_json: String,
    /// Blu-ray `.m2ts`: jezici traka i poglavlja su iz playlist-e (`bluray::Title`), ne
    /// iz fajla — enkod ih zato uvek upisuje (jezik, FFMETADATA poglavlja).
    pub disc_playlist: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chapter {
    /// Sekunde od početka.
    pub start: f64,
    pub title: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct VideoStream {
    pub index: u32,
    pub codec: String,
    pub profile: Option<String>,
    pub width: u32,
    pub height: u32,
    pub pix_fmt: Option<String>,
    pub bit_depth: Option<u8>,
    pub color: ColorInfo,
    pub field_order: Option<String>,
    pub fps: Option<f64>,
    /// Frame rate kao razlomak iz ffprobe-a („24000/1001“) — za `-r` sirovog HEVC toka
    /// (Dolby Vision kroz dovi_tool).
    pub fps_rational: Option<String>,
    pub sar: Option<String>,
    pub dar: Option<String>,
    pub bit_rate: Option<u64>,
    pub hdr: HdrInfo,
    pub language: Option<String>,
    pub title: Option<String>,
    /// Omot (cover art) u MKV-u — nije pravi video tok.
    pub attached_pic: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ColorInfo {
    pub range: Option<String>,
    pub matrix: Option<String>,
    pub transfer: Option<String>,
    pub primaries: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Pq,
    Hlg,
}

#[derive(Debug, Clone, Default)]
pub struct HdrInfo {
    pub transfer: Option<Transfer>,
    pub dolby_vision: Option<DoviConfig>,
    pub hdr10_plus: bool,
    pub mastering: Option<MasteringDisplay>,
    pub content_light: Option<ContentLight>,
}

#[derive(Debug, Clone, Default)]
pub struct DoviConfig {
    pub profile: u8,
    pub level: u8,
    pub compat_id: u8,
    pub has_el: bool,
}

/// Hromatske koordinate (CIE 1931 xy) i luminansa u cd/m².
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MasteringDisplay {
    pub red: (f64, f64),
    pub green: (f64, f64),
    pub blue: (f64, f64),
    pub white: (f64, f64),
    pub max_lum: f64,
    pub min_lum: f64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ContentLight {
    pub max_cll: u32,
    pub max_fall: u32,
}

#[derive(Debug, Clone, Default)]
pub struct AudioStream {
    pub index: u32,
    pub codec: String,
    pub profile: Option<String>,
    pub channels: Option<u32>,
    pub layout: Option<String>,
    pub sample_rate: Option<u32>,
    pub bit_rate: Option<u64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SubtitleStream {
    pub index: u32,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
    /// b/s (MKV statistika `BPS`) — procena veličine izlaza.
    pub bit_rate: Option<u64>,
}

#[derive(Debug)]
pub enum ProbeError {
    NotFound,
    Failed(String),
    Parse(String),
}

impl fmt::Display for ProbeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "ffprobe not found (install ffmpeg)"),
            Self::Failed(e) => write!(f, "ffprobe error: {e}"),
            Self::Parse(e) => write!(f, "unexpected ffprobe output: {e}"),
        }
    }
}

impl std::error::Error for ProbeError {}

// ---------------------------------------------------------------- ulazna tačka

pub fn probe(path: &Path) -> Result<MediaInfo, ProbeError> {
    let json = run_ffprobe(
        &[
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_format",
            "-show_streams",
            "-show_chapters",
        ],
        path,
    )?;
    let raw: RawOutput =
        serde_json::from_slice(&json).map_err(|e| ProbeError::Parse(e.to_string()))?;
    let pids: Vec<(u32, Option<u16>)> = raw
        .streams
        .iter()
        .map(|s| (s.index, s.id.as_deref().and_then(|id| u16::from_str_radix(id.trim_start_matches("0x"), 16).ok())))
        .collect();
    let mut info = MediaInfo::from_raw(path, raw);
    info.raw_json = String::from_utf8_lossy(&json).into_owned();
    if let Some(disc) = crate::media::bluray::disc_of_file(path) {
        if let Some(title) = disc.title_for(path) {
            info.apply_disc_title(title, &pids);
        }
    }

    // HDR10 statički metapodaci (mastering display, MaxCLL) i HDR10+ žive u side data prvog frejma.
    // 10-bit izvor bez boja u kontejneru (loš remux): boje se čitaju iz prvog frejma.
    if let Some(v) = info.video.iter_mut().find(|v| !v.attached_pic) {
        let unknown_color = v.color.transfer.as_deref().is_none_or(|t| t == "unknown");
        if v.hdr.transfer.is_some() || v.hdr.dolby_vision.is_some() || (unknown_color && v.bit_depth.unwrap_or(8) >= 10) {
            let sel = v.index.to_string();
            let args = [
                "-v",
                "error",
                "-print_format",
                "json",
                "-select_streams",
                sel.as_str(),
                "-read_intervals",
                "%+#1",
                "-show_frames",
            ];
            if let Ok(json) = run_ffprobe(&args, path) {
                if let Ok(frames) = serde_json::from_slice::<RawFrames>(&json) {
                    if let Some(frame) = frames.frames.first() {
                        v.apply_frame_color(frame);
                        v.hdr.apply_frame_side_data(&frame.side_data_list);
                    }
                }
            }
        }
    }
    Ok(info)
}

fn run_ffprobe(args: &[&str], path: &Path) -> Result<Vec<u8>, ProbeError> {
    let out = Command::new("ffprobe")
        .args(args)
        .arg("-i")
        .arg(crate::media::bluray::input(path))
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ProbeError::NotFound,
            _ => ProbeError::Failed(e.to_string()),
        })?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(ProbeError::Failed(if err.is_empty() {
            format!("exit code {}", out.status)
        } else {
            err
        }));
    }
    Ok(out.stdout)
}

// ---------------------------------------------------------------- ffprobe JSON

#[derive(Debug, Deserialize)]
struct RawOutput {
    #[serde(default)]
    streams: Vec<RawStream>,
    format: Option<RawFormat>,
    #[serde(default)]
    chapters: Vec<Value>,
}

#[derive(Debug, Deserialize)]
struct RawFormat {
    format_name: Option<String>,
    format_long_name: Option<String>,
    duration: Option<String>,
    size: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
}

#[derive(Debug, Deserialize, Default)]
struct RawStream {
    index: u32,
    /// PID u MPEG-TS („0x1100“) — veza sa playlist-om Blu-ray diska.
    id: Option<String>,
    codec_type: Option<String>,
    codec_name: Option<String>,
    profile: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    pix_fmt: Option<String>,
    bits_per_raw_sample: Option<String>,
    color_range: Option<String>,
    color_space: Option<String>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    field_order: Option<String>,
    r_frame_rate: Option<String>,
    avg_frame_rate: Option<String>,
    sample_aspect_ratio: Option<String>,
    display_aspect_ratio: Option<String>,
    channels: Option<u32>,
    channel_layout: Option<String>,
    sample_rate: Option<String>,
    bit_rate: Option<String>,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    disposition: HashMap<String, i64>,
    #[serde(default)]
    side_data_list: Vec<RawSideData>,
}

#[derive(Debug, Deserialize, Default)]
struct RawSideData {
    side_data_type: Option<String>,
    #[serde(flatten)]
    fields: HashMap<String, Value>,
}

#[derive(Debug, Deserialize)]
struct RawFrames {
    #[serde(default)]
    frames: Vec<RawFrame>,
}

#[derive(Debug, Deserialize)]
struct RawFrame {
    #[serde(default)]
    side_data_list: Vec<RawSideData>,
    color_transfer: Option<String>,
    color_primaries: Option<String>,
    color_space: Option<String>,
}

// ---------------------------------------------------------------- konverzija

impl MediaInfo {
    /// Jezici (po PID-u) i poglavlja iz playlist-e Blu-ray diska.
    pub fn apply_disc_title(&mut self, title: &crate::media::bluray::Title, pids: &[(u32, Option<u16>)]) {
        let lang = |index: u32| {
            let pid = pids.iter().find(|(i, _)| *i == index)?.1?;
            title.playlist.streams.iter().find(|s| s.pid == pid)?.language.clone()
        };
        for a in &mut self.audio {
            a.language = a.language.take().or_else(|| lang(a.index));
        }
        for t in &mut self.subtitles {
            t.language = t.language.take().or_else(|| lang(t.index));
        }
        let starts = &title.playlist.chapters;
        if starts.len() > 1 {
            self.chapter_list = starts.iter().map(|&start| Chapter { start, title: None }).collect();
            self.chapters = starts.len();
        }
        self.disc_playlist = Some(title.playlist.number);
        // Spoj delova: ffprobe računa trajanje iz vremena prvog i poslednjeg paketa — između
        // fajlova vreme skače, pa važi trajanje iz playlist-e.
        if !title.segments.is_empty() {
            self.duration = Some(title.duration());
        }
    }

    fn from_raw(path: &Path, raw: RawOutput) -> Self {
        let mut info = MediaInfo {
            path: path.to_path_buf(),
            chapters: raw.chapters.len(),
            chapter_list: raw
                .chapters
                .iter()
                .map(|c| Chapter {
                    start: c.get("start_time").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()).unwrap_or(0.0),
                    title: c
                        .get("tags")
                        .and_then(|t| t.get("title"))
                        .and_then(|t| t.as_str())
                        .map(str::trim)
                        .filter(|t| !t.is_empty())
                        .map(String::from),
                })
                .collect(),
            ..Default::default()
        };
        if let Some(f) = raw.format {
            info.container =
                container_name(f.format_name.as_deref(), f.format_long_name.as_deref());
            info.duration = f.duration.as_deref().and_then(|d| d.parse().ok());
            info.size = f.size.as_deref().and_then(|s| s.parse().ok());
            info.bit_rate = f.bit_rate.as_deref().and_then(|s| s.parse().ok());
            info.title = tag(&f.tags, "title");
        }
        for s in raw.streams {
            match s.codec_type.as_deref() {
                Some("video") => info.video.push(VideoStream::from_raw(s)),
                Some("audio") => info.audio.push(AudioStream::from_raw(s)),
                Some("subtitle") => info.subtitles.push(SubtitleStream::from_raw(s)),
                _ => info.other_streams += 1,
            }
        }
        info.other_streams += info.video.iter().filter(|v| v.attached_pic).count();
        info
    }

    pub fn primary_video(&self) -> Option<&VideoStream> {
        self.video.iter().find(|v| !v.attached_pic)
    }

    /// Kratak opis za red u sidebaru.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(v) = self.primary_video() {
            parts.push(format!("{}×{}", v.width, v.height));
            parts.push(v.codec_label());
            parts.push(v.hdr.label());
            if let Some(fps) = v.fps {
                parts.push(format!("{} fps", format_fps(fps)));
            }
        }
        if let Some(d) = self.duration {
            parts.push(format_duration(d));
        }
        if let Some(s) = self.size {
            parts.push(format_size(s));
        }
        parts.join(" · ")
    }
}

impl VideoStream {
    fn from_raw(s: RawStream) -> Self {
        let bit_depth = s
            .bits_per_raw_sample
            .as_deref()
            .and_then(|b| b.parse().ok())
            .or_else(|| s.pix_fmt.as_deref().map(bit_depth_from_pix_fmt));
        let transfer = match s.color_transfer.as_deref() {
            Some("smpte2084") => Some(Transfer::Pq),
            Some("arib-std-b67") => Some(Transfer::Hlg),
            _ => None,
        };
        let dolby_vision = s
            .side_data_list
            .iter()
            .find(|sd| sd.side_data_type.as_deref() == Some("DOVI configuration record"))
            .map(|sd| DoviConfig {
                profile: sd.int("dv_profile") as u8,
                level: sd.int("dv_level") as u8,
                compat_id: sd.int("dv_bl_signal_compatibility_id") as u8,
                has_el: sd.int("el_present_flag") == 1,
            });
        VideoStream {
            index: s.index,
            codec: s.codec_name.clone().unwrap_or_default(),
            width: s.width.unwrap_or(0),
            height: s.height.unwrap_or(0),
            bit_depth,
            color: ColorInfo {
                range: s.color_range.clone(),
                matrix: s.color_space.clone(),
                transfer: s.color_transfer.clone(),
                primaries: s.color_primaries.clone(),
            },
            field_order: s.field_order.clone(),
            fps: s
                .avg_frame_rate
                .as_deref()
                .and_then(parse_rational)
                .or_else(|| s.r_frame_rate.as_deref().and_then(parse_rational)),
            fps_rational: [s.avg_frame_rate.as_deref(), s.r_frame_rate.as_deref()]
                .into_iter()
                .flatten()
                .find(|r| parse_rational(r).is_some())
                .map(String::from),
            sar: s.sample_aspect_ratio.clone(),
            dar: s.display_aspect_ratio.clone(),
            bit_rate: stream_bitrate(&s),
            hdr: HdrInfo {
                transfer,
                dolby_vision,
                ..Default::default()
            },
            language: tag(&s.tags, "language"),
            title: tag(&s.tags, "title"),
            attached_pic: s.disposition.get("attached_pic").copied() == Some(1),
            profile: s.profile,
            pix_fmt: s.pix_fmt,
        }
    }

    pub fn codec_label(&self) -> String {
        let name = codec_display(&self.codec);
        match &self.profile {
            Some(p) if !p.is_empty() => format!("{name} {p}"),
            _ => name,
        }
    }
}

impl VideoStream {
    /// Boje iz prvog frejma kad ih kontejner nema (samo ono što nedostaje).
    fn apply_frame_color(&mut self, f: &RawFrame) {
        let known = |v: &Option<String>| v.as_deref().filter(|s| *s != "unknown").map(str::to_string);
        if self.color.transfer.as_deref().is_none_or(|t| t == "unknown") {
            if let Some(t) = known(&f.color_transfer) {
                self.hdr.transfer = match t.as_str() {
                    "smpte2084" => Some(Transfer::Pq),
                    "arib-std-b67" => Some(Transfer::Hlg),
                    _ => self.hdr.transfer,
                };
                self.color.transfer = Some(t);
            }
        }
        if self.color.primaries.as_deref().is_none_or(|t| t == "unknown") {
            self.color.primaries = known(&f.color_primaries).or(self.color.primaries.take());
        }
        if self.color.matrix.as_deref().is_none_or(|t| t == "unknown") {
            self.color.matrix = known(&f.color_space).or(self.color.matrix.take());
        }
    }
}

impl HdrInfo {
    fn apply_frame_side_data(&mut self, list: &[RawSideData]) {
        for sd in list {
            match sd.side_data_type.as_deref() {
                Some("Mastering display metadata") => {
                    let xy = |k: &str| (sd.float(&format!("{k}_x")), sd.float(&format!("{k}_y")));
                    if sd.fields.contains_key("red_x") {
                        self.mastering = Some(MasteringDisplay {
                            red: xy("red"),
                            green: xy("green"),
                            blue: xy("blue"),
                            white: xy("white_point"),
                            max_lum: sd.float("max_luminance"),
                            min_lum: sd.float("min_luminance"),
                        });
                    }
                }
                Some("Content light level metadata") => {
                    self.content_light = Some(ContentLight {
                        max_cll: sd.int("max_content") as u32,
                        max_fall: sd.int("max_average") as u32,
                    });
                }
                Some(t) if t.contains("HDR10+") || t.contains("SMPTE2094-40") => {
                    self.hdr10_plus = true
                }
                _ => {}
            }
        }
    }

    pub fn is_hdr(&self) -> bool {
        self.transfer.is_some() || self.dolby_vision.is_some()
    }

    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(dv) = &self.dolby_vision {
            parts.push(dv.label());
        }
        if self.hdr10_plus {
            parts.push("HDR10+".into());
        }
        match self.transfer {
            Some(Transfer::Pq) if !self.hdr10_plus => parts.push("HDR10".into()),
            Some(Transfer::Hlg) => parts.push("HLG".into()),
            _ => {}
        }
        if parts.is_empty() {
            "SDR".into()
        } else {
            parts.join(" + ")
        }
    }
}

impl DoviConfig {
    pub fn label(&self) -> String {
        let el = if self.has_el { " (BL+EL)" } else { "" };
        if self.compat_id > 0 {
            format!("Dolby Vision P{}.{}{el}", self.profile, self.compat_id)
        } else {
            format!("Dolby Vision P{}{el}", self.profile)
        }
    }
}

impl MasteringDisplay {
    pub fn label(&self) -> String {
        let p = |(x, y): (f64, f64)| format!("({x:.4}, {y:.4})");
        format!(
            "R{} G{} B{} WP{} · {:.0} / {} cd/m²",
            p(self.red),
            p(self.green),
            p(self.blue),
            p(self.white),
            self.max_lum,
            trim_float(self.min_lum)
        )
    }

    /// x265 `master-display`: hromatske koordinate u jedinicama 0.00002, luminansa 0.0001 cd/m².
    pub fn x265_param(&self) -> String {
        let p = |(x, y): (f64, f64)| format!("({},{})", (x * 50000.0).round() as u32, (y * 50000.0).round() as u32);
        format!(
            "G{}B{}R{}WP{}L({},{})",
            p(self.green),
            p(self.blue),
            p(self.red),
            p(self.white),
            (self.max_lum * 10000.0).round() as u64,
            (self.min_lum * 10000.0).round() as u64
        )
    }

    /// Format koji očekuje SVT-AV1 `mastering-display` parametar.
    pub fn svt_param(&self) -> String {
        let p = |(x, y): (f64, f64)| format!("({x:.4},{y:.4})");
        format!(
            "G{}B{}R{}WP{}L({:.4},{:.4})",
            p(self.green),
            p(self.blue),
            p(self.red),
            p(self.white),
            self.max_lum,
            self.min_lum
        )
    }
}

impl AudioStream {
    fn from_raw(s: RawStream) -> Self {
        AudioStream {
            index: s.index,
            codec: s.codec_name.clone().unwrap_or_default(),
            channels: s.channels,
            layout: s.channel_layout.clone(),
            sample_rate: s.sample_rate.as_deref().and_then(|r| r.parse().ok()),
            bit_rate: stream_bitrate(&s),
            language: tag(&s.tags, "language"),
            title: tag(&s.tags, "title"),
            default: s.disposition.get("default").copied() == Some(1),
            profile: s.profile,
        }
    }

    pub fn codec_label(&self) -> String {
        let profile = self.profile.as_deref().unwrap_or("");
        let base = match self.codec.as_str() {
            "dts" if !profile.is_empty() => profile.to_string(),
            c => codec_display(c),
        };
        if profile.contains("Atmos") {
            format!("{base} Atmos")
        } else {
            base
        }
    }

    pub fn channels_label(&self) -> String {
        match (&self.layout, self.channels) {
            (Some(l), _) if !l.is_empty() => l.clone(),
            (_, Some(c)) => format!("{c} ch"),
            _ => "?".into(),
        }
    }
}

impl SubtitleStream {
    fn from_raw(s: RawStream) -> Self {
        SubtitleStream {
            index: s.index,
            codec: s.codec_name.clone().unwrap_or_default(),
            language: tag(&s.tags, "language"),
            title: tag(&s.tags, "title"),
            default: s.disposition.get("default").copied() == Some(1),
            forced: s.disposition.get("forced").copied() == Some(1),
            bit_rate: stream_bitrate(&s),
        }
    }
}

impl RawSideData {
    fn value_f64(&self, key: &str) -> Option<f64> {
        match self.fields.get(key)? {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => parse_rational(s),
            _ => None,
        }
    }
    fn float(&self, key: &str) -> f64 {
        self.value_f64(key).unwrap_or(0.0)
    }
    fn int(&self, key: &str) -> i64 {
        self.value_f64(key).map(|v| v.round() as i64).unwrap_or(0)
    }
}

// ---------------------------------------------------------------- pomoćne funkcije

fn tag(tags: &HashMap<String, String>, key: &str) -> Option<String> {
    tags.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.clone())
        .filter(|v| !v.is_empty() && v != "und")
}

/// MKV (mkvmerge) često nema `bit_rate` po toku, ali ima statistički tag `BPS`.
fn stream_bitrate(s: &RawStream) -> Option<u64> {
    s.bit_rate
        .as_deref()
        .and_then(|b| b.parse().ok())
        .or_else(|| {
            s.tags
                .iter()
                .find(|(k, _)| {
                    k.eq_ignore_ascii_case("BPS") || k.to_ascii_uppercase().starts_with("BPS-")
                })
                .and_then(|(_, v)| v.parse().ok())
        })
}

pub fn parse_rational(s: &str) -> Option<f64> {
    match s.split_once('/') {
        Some((n, d)) => {
            let (n, d): (f64, f64) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
            (d != 0.0 && n != 0.0).then_some(n / d)
        }
        None => s.trim().parse().ok(),
    }
}

fn bit_depth_from_pix_fmt(pf: &str) -> u8 {
    if pf.contains("12") {
        12
    } else if pf.contains("10") {
        10
    } else {
        8
    }
}

fn trim_float(v: f64) -> String {
    let s = format!("{v:.4}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn container_name(name: Option<&str>, long: Option<&str>) -> String {
    match name {
        Some(n) if n.starts_with("matroska") => "Matroska (MKV)".into(),
        Some("mpegts") => "MPEG-TS / M2TS".into(),
        Some(n) if n.contains("mp4") => "MP4".into(),
        Some(n) => long.map(str::to_string).unwrap_or_else(|| n.to_string()),
        None => "?".into(),
    }
}

pub fn codec_display(codec: &str) -> String {
    match codec {
        "hevc" => "HEVC",
        "h264" => "H.264",
        "av1" => "AV1",
        "vp9" => "VP9",
        "mpeg2video" => "MPEG-2",
        "vc1" => "VC-1",
        "truehd" => "TrueHD",
        "eac3" => "E-AC-3",
        "ac3" => "AC-3",
        "dts" => "DTS",
        "aac" => "AAC",
        "flac" => "FLAC",
        "opus" => "Opus",
        "mp3" => "MP3",
        "hdmv_pgs_subtitle" => "PGS",
        "subrip" => "SRT",
        "ass" => "ASS",
        "dvd_subtitle" => "VobSub",
        "mov_text" => "TX3G",
        "webvtt" => "WebVTT",
        c if c.starts_with("pcm_") => "PCM",
        c => return c.to_uppercase(),
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const STREAMS: &str = r#"{
      "streams": [
        {"index":0,"codec_name":"hevc","codec_type":"video","profile":"Main 10","width":3840,"height":2160,
         "pix_fmt":"yuv420p10le","color_range":"tv","color_space":"bt2020nc","color_transfer":"smpte2084",
         "color_primaries":"bt2020","field_order":"progressive","r_frame_rate":"24000/1001","avg_frame_rate":"24000/1001",
         "disposition":{"default":1,"attached_pic":0},"tags":{"BPS":"58123456","language":"eng"},
         "side_data_list":[{"side_data_type":"DOVI configuration record","dv_version_major":1,"dv_version_minor":0,
           "dv_profile":8,"dv_level":6,"rpu_present_flag":1,"el_present_flag":0,"bl_present_flag":1,"dv_bl_signal_compatibility_id":1}]},
        {"index":1,"codec_name":"truehd","codec_type":"audio","profile":"Dolby TrueHD + Dolby Atmos","channels":8,
         "channel_layout":"7.1","sample_rate":"48000","disposition":{"default":1},"tags":{"language":"eng","BPS-eng":"4012345"}},
        {"index":2,"codec_name":"hdmv_pgs_subtitle","codec_type":"subtitle","disposition":{"default":0,"forced":1},"tags":{"language":"srp"}},
        {"index":3,"codec_name":"mjpeg","codec_type":"video","width":600,"height":882,"disposition":{"attached_pic":1}}
      ],
      "chapters": [{"start_time":"0.000000","tags":{"title":"Prologue"}}, {"start_time":"612.345000"}],
      "format": {"format_name":"matroska,webm","duration":"3731.400000","size":"21400000000","bit_rate":"45879000"}
    }"#;

    const FRAMES: &str = r#"{"frames":[{"side_data_list":[
        {"side_data_type":"Mastering display metadata","red_x":"35400/50000","red_y":"14600/50000",
         "green_x":"8500/50000","green_y":"39850/50000","blue_x":"6550/50000","blue_y":"2300/50000",
         "white_point_x":"15635/50000","white_point_y":"16450/50000","min_luminance":"50/10000","max_luminance":"10000000/10000"},
        {"side_data_type":"Content light level metadata","max_content":1000,"max_average":400}
    ]}]}"#;

    #[test]
    fn parses_uhd_remux() {
        let raw: RawOutput = serde_json::from_str(STREAMS).unwrap();
        let mut info = MediaInfo::from_raw(Path::new("/x/S01E01.mkv"), raw);
        let frames: RawFrames = serde_json::from_str(FRAMES).unwrap();
        info.video[0]
            .hdr
            .apply_frame_side_data(&frames.frames[0].side_data_list);

        assert_eq!(info.container, "Matroska (MKV)");
        assert_eq!(info.chapters, 2);
        assert_eq!(info.chapter_list[0], Chapter { start: 0.0, title: Some("Prologue".into()) });
        assert_eq!(info.chapter_list[1], Chapter { start: 612.345, title: None });
        let v = info.primary_video().unwrap();
        assert_eq!((v.width, v.height, v.bit_depth), (3840, 2160, Some(10)));
        assert_eq!(v.bit_rate, Some(58_123_456));
        assert_eq!(v.hdr.label(), "Dolby Vision P8.1 + HDR10");
        assert_eq!(
            v.hdr.content_light,
            Some(ContentLight {
                max_cll: 1000,
                max_fall: 400
            })
        );
        let md = v.hdr.mastering.as_ref().unwrap();
        assert_eq!(md.max_lum, 1000.0);
        assert_eq!(
            md.svt_param(),
            "G(0.1700,0.7970)B(0.1310,0.0460)R(0.7080,0.2920)WP(0.3127,0.3290)L(1000.0000,0.0050)"
        );
        assert!(info.video[1].attached_pic);

        let a = &info.audio[0];
        assert_eq!(a.codec_label(), "TrueHD Atmos");
        assert_eq!(a.bit_rate, Some(4_012_345));
        assert!(info.subtitles[0].forced);
        assert_eq!(
            info.summary(),
            "3840×2160 · HEVC Main 10 · Dolby Vision P8.1 + HDR10 · 23.976 fps · 1:02:11 · 21.40 GB"
        );
    }
}
