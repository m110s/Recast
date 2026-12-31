//! Vađenje kadrova za pregled i crop detekcija — jedan ffmpeg prolaz po uzorku:
//! pun kadar (PNG, tonemapiran za SDR prikaz), sličica i `cropdetect` na ~1 s originala.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

use super::probe::{MediaInfo, Transfer, parse_rational};

pub const SAMPLE_COUNT: usize = 12;
/// Povećati kad se promeni način vađenja kadrova (poništava keš).
const CACHE_VERSION: u32 = 2;
/// Prag crne za cropdetect, kao udeo opsega (24/255 — iznad TV crne 16/255).
const CROP_LIMIT: &str = "0.094";
const CROP_FRAMES: &str = "24";
const THUMB_WIDTH: u32 = 320;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CropRect {
    pub w: u32,
    pub h: u32,
    pub x: u32,
    pub y: u32,
}

impl CropRect {
    pub fn area(&self) -> u64 {
        self.w as u64 * self.h as u64
    }

    pub fn label(&self) -> String {
        format!("{}×{} +{}+{}", self.w, self.h, self.x, self.y)
    }

    /// Koliko piksela se uklanja: (gore, dole, levo, desno).
    pub fn margins(&self, src_w: u32, src_h: u32) -> (u32, u32, u32, u32) {
        (
            self.y,
            src_h.saturating_sub(self.y + self.h),
            self.x,
            src_w.saturating_sub(self.x + self.w),
        )
    }

    pub fn is_full(&self, src_w: u32, src_h: u32) -> bool {
        self.x == 0 && self.y == 0 && self.w == src_w && self.h == src_h
    }

    #[allow(dead_code)]
    pub fn ffmpeg_filter(&self) -> String {
        format!("crop={}:{}:{}:{}", self.w, self.h, self.x, self.y)
    }

    fn parse(s: &str) -> Option<Self> {
        let mut it = s.split(':').map(|p| p.trim().parse::<i64>());
        let (w, h, x, y) = (it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?, it.next()?.ok()?);
        (w > 0 && h > 0 && x >= 0 && y >= 0).then_some(CropRect { w: w as u32, h: h as u32, x: x as u32, y: y as u32 })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameSample {
    pub index: usize,
    pub time: f64,
    pub full: PathBuf,
    pub thumb: PathBuf,
    pub crop: Option<CropRect>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameAnalysis {
    pub version: u32,
    pub total: usize,
    pub source_w: u32,
    pub source_h: u32,
    /// Dimenzije prikaza (anamorfni izvori se razvlače na kvadratne piksele).
    pub display_w: u32,
    pub display_h: u32,
    pub tonemap: Option<String>,
    pub samples: Vec<FrameSample>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct CropSummary {
    /// Najčešći rezultat — predlog.
    pub mode: Option<CropRect>,
    pub agree: usize,
    pub detected: usize,
    /// Najmanji crop koji ne seče nijedan kadar (unija svih).
    pub safe: Option<CropRect>,
    /// Kadrovi se značajno razlikuju (npr. IMAX scene).
    pub variable: bool,
}

impl FrameAnalysis {
    pub fn is_complete(&self) -> bool {
        self.samples.len() + self.errors.len() >= self.total
    }

    pub fn crop_summary(&self) -> CropSummary {
        let crops: Vec<CropRect> = self.samples.iter().filter_map(|s| s.crop).collect();
        let mut counts: HashMap<CropRect, usize> = HashMap::new();
        for c in &crops {
            *counts.entry(*c).or_default() += 1;
        }
        let mode = counts
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(a.0.area().cmp(&b.0.area())))
            .map(|(c, _)| *c);
        let safe = crops.iter().copied().reduce(|a, b| {
            let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
            let (x1, y1) = ((a.x + a.w).max(b.x + b.w), (a.y + a.h).max(b.y + b.h));
            CropRect { w: x1 - x0, h: y1 - y0, x: x0, y: y0 }
        });
        let tol_w = (self.source_w / 100).max(4);
        let tol_h = (self.source_h / 100).max(4);
        // Kad je bezbedan crop isti kao predlog (npr. predlog je ceo kadar, a jedan
        // taman kadar je dao uži crop), razlika ništa ne menja — nije promenljiv AR.
        let variable = safe != mode
            && mode.is_some_and(|m| crops.iter().any(|c| c.w.abs_diff(m.w) > tol_w || c.h.abs_diff(m.h) > tol_h));
        CropSummary {
            agree: mode.map(|m| counts[&m]).unwrap_or(0),
            detected: crops.len(),
            mode,
            safe,
            variable,
        }
    }
}

/// Sve što je potrebno za vađenje kadrova jednog fajla (Send — ide u radne niti).
#[derive(Debug, Clone)]
pub struct FramePlan {
    pub path: PathBuf,
    pub stream: u32,
    pub cache_dir: PathBuf,
    pub times: Vec<f64>,
    pub display_filter: String,
    pub tonemap: Option<String>,
    pub source_w: u32,
    pub source_h: u32,
    pub display_w: u32,
    pub display_h: u32,
}

impl FramePlan {
    pub fn new(info: &MediaInfo, zscale_available: bool) -> Option<Self> {
        let v = info.primary_video()?;
        if v.width == 0 || v.height == 0 {
            return None;
        }

        // Anamorfni izvori (DVD) se za prikaz razvlače na kvadratne piksele.
        let sar = v.sar.as_deref().and_then(|s| parse_rational(&s.replace(':', "/"))).unwrap_or(1.0);
        let (display_w, display_h) = if (sar - 1.0).abs() > 0.01 {
            (even((v.width as f64 * sar).round() as u32), v.height)
        } else {
            (v.width, v.height)
        };
        let mut chain = Vec::new();
        if display_w != v.width {
            chain.push(format!("scale={display_w}:{display_h}:flags=lanczos,setsar=1"));
        }

        let tonemap = match (v.hdr.transfer, zscale_available) {
            (Some(tr), true) => {
                let tin = if tr == Transfer::Hlg { "arib-std-b67" } else { "smpte2084" };
                let pin = v.color.primaries.as_deref().unwrap_or("bt2020");
                let min = v.color.matrix.as_deref().unwrap_or("bt2020nc");
                chain.push(format!(
                    "zscale=tin={tin}:pin={pin}:min={min}:rin=tv:t=linear:npl=100,format=gbrpf32le,\
                     zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:r=pc,format=gbrp"
                ));
                tonemap_note(true, true)
            }
            (Some(_), false) => {
                chain.push("scale=out_range=pc,format=rgb24".into());
                tonemap_note(true, false)
            }
            (None, _) => {
                chain.push("scale=in_color_matrix=auto:in_range=auto:out_range=pc,format=rgb24".into());
                None
            }
        };

        let times = sample_times(info.duration.unwrap_or(0.0), SAMPLE_COUNT);
        Some(FramePlan {
            path: info.path.clone(),
            stream: v.index,
            cache_dir: cache_dir_for(&info.path),
            times,
            display_filter: chain.join(","),
            tonemap,
            source_w: v.width,
            source_h: v.height,
            display_w,
            display_h,
        })
    }

    pub fn empty_analysis(&self) -> FrameAnalysis {
        FrameAnalysis {
            version: CACHE_VERSION,
            total: self.times.len(),
            source_w: self.source_w,
            source_h: self.source_h,
            display_w: self.display_w,
            display_h: self.display_h,
            tonemap: self.tonemap.clone(),
            samples: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn manifest(&self) -> PathBuf {
        self.cache_dir.join("frames.json")
    }

    /// Keširana analiza ako postoji i ako su svi fajlovi na disku.
    pub fn load_cached(&self) -> Option<FrameAnalysis> {
        let data = fs::read(self.manifest()).ok()?;
        let a: FrameAnalysis = serde_json::from_slice(&data).ok()?;
        let ok = a.version == CACHE_VERSION
            && a.errors.is_empty()
            && a.samples.len() == a.total
            && a.samples.iter().all(|s| s.full.exists() && s.thumb.exists());
        ok.then_some(a)
    }

    pub fn save(&self, analysis: &FrameAnalysis) {
        if let Ok(data) = serde_json::to_vec_pretty(analysis) {
            let _ = fs::write(self.manifest(), data);
        }
    }

    pub fn extract(&self, index: usize) -> Result<FrameSample, String> {
        fs::create_dir_all(&self.cache_dir).map_err(|e| format!("cache: {e}"))?;
        let time = self.times[index];
        let full = self.cache_dir.join(format!("frame-{index:02}.png"));
        let thumb = self.cache_dir.join(format!("thumb-{index:02}.png"));
        let graph = format!(
            "[0:{s}]split=2[a][c];[a]{disp},split=2[full][t0];[t0]scale={THUMB_WIDTH}:-2:flags=bilinear[thumb];\
             [c]cropdetect=limit={CROP_LIMIT}:round=2:reset=0[cd]",
            s = self.stream,
            disp = self.display_filter
        );
        let out = crate::util::background(&mut crate::tools::command("ffmpeg"))
            .args(["-hide_banner", "-nostdin", "-nostats", "-loglevel", "info"])
            .args(["-ss", &format!("{time:.3}"), "-i"])
            .arg(crate::media::bluray::input(&self.path))
            .args(["-filter_complex", &graph])
            .args(["-map", "[full]", "-frames:v", "1", "-update", "1", "-y"])
            .arg(&full)
            .args(["-map", "[thumb]", "-frames:v", "1", "-update", "1", "-y"])
            .arg(&thumb)
            .args(["-map", "[cd]", "-frames:v", CROP_FRAMES, "-f", "null", "-"])
            .output()
            .map_err(|e| format!("ffmpeg: {e}"))?;

        let stderr = String::from_utf8_lossy(&out.stderr);
        if !out.status.success() || !full.exists() || !thumb.exists() {
            let tail: Vec<&str> = stderr.lines().rev().take(3).collect();
            return Err(format!("frame {}: {}", index + 1, tail.into_iter().rev().collect::<Vec<_>>().join(" | ")));
        }
        Ok(FrameSample { index, time, full, thumb, crop: parse_last_crop(&stderr) })
    }
}

/// Uzorci ravnomerno od 5% do 95% trajanja (preskače špicu i odjavu).
fn sample_times(duration: f64, n: usize) -> Vec<f64> {
    if duration <= 0.0 {
        return vec![0.0];
    }
    let (start, end) = (duration * 0.05, duration * 0.95);
    if n <= 1 {
        return vec![duration / 2.0];
    }
    (0..n).map(|i| start + (end - start) * i as f64 / (n - 1) as f64).collect()
}

fn parse_last_crop(stderr: &str) -> Option<CropRect> {
    stderr
        .lines()
        .filter(|l| l.contains("cropdetect"))
        .filter_map(|l| l.rsplit_once("crop=").map(|(_, r)| r.split_whitespace().next().unwrap_or("")))
        .filter_map(CropRect::parse)
        .next_back()
}

fn even(v: u32) -> u32 {
    v + (v & 1)
}

/// ~/.cache/recast, na Windows-u %LOCALAPPDATA%\recast\cache.
fn cache_root() -> PathBuf {
    let dir = dirs::cache_dir().unwrap_or_default().join("recast");
    if cfg!(windows) { dir.join("cache") } else { dir }
}

/// Ključ keša: putanja + veličina + mtime + verzija (FNV-1a, stabilan između verzija Rust-a).
pub fn cache_dir_for(path: &Path) -> PathBuf {
    let meta = fs::metadata(path).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let key = format!("{}|{size}|{mtime}|{CACHE_VERSION}", path.to_string_lossy());
    let mut h: u64 = 0xcbf29ce484222325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    cache_root().join("frames").join(format!("{h:016x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analysis(crops: &[(u32, u32, u32, u32)]) -> FrameAnalysis {
        FrameAnalysis {
            version: CACHE_VERSION,
            total: crops.len(),
            source_w: 3840,
            source_h: 2160,
            display_w: 3840,
            display_h: 2160,
            tonemap: None,
            errors: vec![],
            samples: crops
                .iter()
                .enumerate()
                .map(|(i, &(w, h, x, y))| FrameSample {
                    index: i,
                    time: i as f64,
                    full: PathBuf::new(),
                    thumb: PathBuf::new(),
                    crop: Some(CropRect { w, h, x, y }),
                })
                .collect(),
        }
    }

    #[test]
    fn crop_mode_and_variable_ar() {
        let a = analysis(&[(3840, 1600, 0, 280), (3840, 1600, 0, 280), (3840, 1600, 0, 280), (3840, 2160, 0, 0)]);
        let s = a.crop_summary();
        assert_eq!(s.mode, Some(CropRect { w: 3840, h: 1600, x: 0, y: 280 }));
        assert_eq!((s.agree, s.detected), (3, 4));
        assert!(s.variable);
        assert_eq!(s.safe, Some(CropRect { w: 3840, h: 2160, x: 0, y: 0 }));
    }

    #[test]
    fn full_frame_with_one_narrow_frame_is_not_variable() {
        // Predlog je ceo kadar, jedan taman kadar daje uži crop → bezbedan = predlog.
        let a = analysis(&[(3840, 2160, 0, 0), (3840, 2160, 0, 0), (3840, 1600, 0, 280)]);
        let s = a.crop_summary();
        assert_eq!(s.safe, s.mode);
        assert!(!s.variable);
    }

    #[test]
    fn parse_cropdetect_line() {
        let log = "[Parsed_cropdetect_3 @ 0x5] x1:0 x2:1279 y1:92 y2:627 w:1280 h:536 x:0 y:92 pts:1 t:0.04 limit:0.094 crop=1280:536:0:92\n\
                   [Parsed_cropdetect_3 @ 0x5] x1:0 x2:1279 y1:92 y2:627 w:1280 h:536 x:0 y:92 pts:2 t:0.08 limit:0.094 crop=1280:536:0:92";
        assert_eq!(parse_last_crop(log), Some(CropRect { w: 1280, h: 536, x: 0, y: 92 }));
        assert_eq!(CropRect { w: 1280, h: 536, x: 0, y: 92 }.margins(1280, 720), (92, 92, 0, 0));
    }

    #[test]
    fn sample_spread() {
        let t = sample_times(1000.0, 12);
        assert_eq!(t.len(), 12);
        assert!((t[0] - 50.0).abs() < 1e-9 && (t[11] - 950.0).abs() < 1e-9);
    }
}

/// Napomena o prikazu HDR kadrova (red „Preview“ u kartici Analysis). Poznata je već posle
/// ffprobe-a, pa se red prikazuje od početka — da kartica ne naraste kad stignu kadrovi.
/// Napomena za red Preview (jedan red; tehnika u tooltip-u — `tonemap_tip`).
pub const PREVIEW_SDR: &str = "HDR shown as SDR here — the encode stays HDR";
pub const PREVIEW_RAW: &str = "HDR shown without conversion — colors look washed out";

/// Objašnjenje reda Preview. Prepoznaje i stari tekst iz keša kadrova (do 0.26.x).
pub fn tonemap_tip(note: &str) -> (&'static str, &'static str) {
    if note == PREVIEW_RAW || note.contains("lacks zscale") {
        (
            PREVIEW_RAW,
            "The frames in Overview are HDR, but ffmpeg has no zscale filter, so they are shown without conversion to SDR — pale, washed-out colors. Only the preview; the encode is not affected.",
        )
    } else {
        (
            PREVIEW_SDR,
            "Screens and GTK show SDR, so the frames in Overview are converted from HDR (PQ, BT.2020, up to 1000+ nits) to SDR with ffmpeg zscale + hable tone mapping. Colors and brightness are approximate — dark films look darker than on an HDR TV.\n\nOnly the preview: the encode keeps the original HDR picture and metadata.",
        )
    }
}

pub fn tonemap_note(hdr: bool, zscale: bool) -> Option<String> {
    match (hdr, zscale) {
        (false, _) => None,
        (true, true) => Some(PREVIEW_SDR.to_string()),
        (true, false) => Some(PREVIEW_RAW.to_string()),
    }
}
