//! Analiza izvora koja predlaže podešavanja (Auto vrednosti u karticama Video / Tracks):
//!
//! - **Brza** (sama kreće kad se posao otvori, ~10–60 s): interlace (`idet`), šum
//!   (Immerkær procena po blokovima), probni enkod (procena veličine i vremena).
//! - **Puna** (dugme „Full Analysis“, ~2–10 min): CRF pretraga — test enkodi isečaka i
//!   VMAF, najveći CRF koji dostiže ciljni kvalitet (princip `ab-av1 crf-search`).
//!
//! Sve funkcije ovde su blokirajuće (pozivaju se iz `gio::spawn_blocking` / niti).
//! Rezultat se čuva pored keša kadrova (`analysis.json`), pa ponovno otvaranje istog
//! fajla ne meri ponovo.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{MediaInfo, frames, probe::Transfer};
use crate::encode::EncoderKind;

/// Povećati kad se promeni način merenja (poništava sačuvane rezultate).
/// 2: VMAF je uparivao pogrešne kadrove na 23.976 fps (vidi `vmaf`).
/// 3: šum se meri i na umanjenoj slici (filmsko zrno, vidi `measure_noise`).
/// 4: HDR šum i na slici posle tonemap-a (`Noise::seen`), nova skala zrna.
const VERSION: u32 = 4;

// ---------------------------------------------------------------- rezultati

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FieldOrder {
    Progressive,
    /// Interlaced, gornje polje prvo.
    Tff,
    /// Interlaced, donje polje prvo.
    Bff,
}

/// `idet` (višeframe detekcija) zbirno sa svih tačaka.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interlace {
    pub order: FieldOrder,
    pub tff: u32,
    pub bff: u32,
    pub progressive: u32,
    pub undetermined: u32,
}

impl Interlace {
    /// Udeo interlaced kadrova među odlučenim (0–100).
    pub fn interlaced_percent(&self) -> u32 {
        let decided = self.tff + self.bff + self.progressive;
        ((self.tff + self.bff) * 100).checked_div(decided).unwrap_or(0)
    }

    pub fn frames(&self) -> u32 {
        self.tff + self.bff + self.progressive + self.undetermined
    }

    pub fn is_interlaced(&self) -> bool {
        self.order != FieldOrder::Progressive
    }

    /// „Progressive (750 frames)“ / „Interlaced, top field first (98%)“.
    pub fn label(&self) -> String {
        match self.order {
            FieldOrder::Progressive => format!("Progressive ({} frames checked)", self.frames()),
            FieldOrder::Tff => format!("Interlaced, top field first ({}% of frames)", self.interlaced_percent()),
            FieldOrder::Bff => format!("Interlaced, bottom field first ({}% of frames)", self.interlaced_percent()),
        }
    }
}

/// Procena šuma / zrna: σ na skali 8-bit, nizak percentil blokova (ravne površine).
/// `sigma` = medijana tačaka, a tačka = veća od dve mere (puna rezolucija / umanjeno).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Noise {
    pub sigma: f64,
    /// Po tački u filmu (za prikaz raspona).
    pub points: Vec<f64>,
    /// Medijana mere u punoj rezoluciji (sitan šum, senzor).
    #[serde(default)]
    pub fine: f64,
    /// Medijana mere na umanjenoj slici (krupno, zgrudvano filmsko zrno).
    #[serde(default)]
    pub coarse: f64,
    /// HDR: isto merenje na slici posle tonemap-a u SDR (kako oko vidi). `sigma` je na PQ
    /// kodnim vrednostima, koje enkoder kodira: `sigma` odlučuje o uklanjanju zrna /
    /// Variance Boost-u, `seen` o jačini sinteze. Sense and Sensibility: PQ 0.83, na slici
    /// 0.78 (Sideways BD 0.73) — mere su bliske, ali tamna HDR scena može da bude šumovita
    /// za enkoder, a mirna za oko. SDR: `None`.
    #[serde(default)]
    pub seen: Option<f64>,
    /// Broj traženih tačaka; stari keš (5 tačaka) nema polje → meri se ponovo (`load`).
    #[serde(default)]
    pub samples: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum NoiseLevel {
    Clean,
    Light,
    Moderate,
    Strong,
    Heavy,
}

impl NoiseLevel {
    /// Pragovi za `Noise::sigma` (veća od dve mere, vidi `measure_noise`), kalibrisani na
    /// pravim izvorima (2026-12-28, 16 tačaka): čist CGI (BD) 0.23, čisti digitalni
    /// UHD / BD 0.24 i 0.30; BD sa digitalnim šumom 0.46; serija na 16 mm (BD) 12 epizoda
    /// 0.46–1.18, medijana 0.64; 35 mm (BD) 0.73 i 1.03; zrnast UHD 1.01. Prag za Moderate je u
    /// praznini 0.51–0.57 (do 0.30.0 0.65 — delio je epizode iste serije na dva nivoa).
    /// Sintetički šum (ffmpeg `noise` 3/6/10/16) daje 0.65 / 1.46 / 2.73 / 4.58.
    pub fn from_sigma(sigma: f64) -> Self {
        match sigma {
            s if s < 0.45 => Self::Clean,
            s if s < 0.55 => Self::Light,
            s if s < 0.8 => Self::Moderate,
            s if s < 1.5 => Self::Strong,
            _ => Self::Heavy,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Clean => "Clean",
            Self::Light => "Light grain",
            Self::Moderate => "Moderate grain",
            Self::Strong => "Strong grain",
            Self::Heavy => "Heavy grain",
        }
    }

    /// SVT-AV1 `film-grain` (sinteza zrna) po vidljivom zrnu (`Noise::seen_level`), bez
    /// uklanjanja zrna iz izvora: nivo tada ne menja ni veličinu ni sliku ispod zrna.
    /// Mereno 2026-12-28 (p5, ukupno zrno mirnih ravnih blokova prema izvoru, 1.00 = isto):
    /// 16 mm CRF 24 — 0.77 (12) · 0.89 (16) · 1.00 (20), pojedine scene na 20 do 1.26;
    /// 35 mm CRF 28 — 0.62 (12) · 0.72 (16) · 0.82 (20) · 0.90 (24); digitalni
    /// šum CRF 25 — 0.76 (8) · 0.88 (12) · 0.98 (16).
    pub fn svt_film_grain(self) -> u8 {
        match self {
            Self::Clean => 0,
            Self::Light => 10,
            Self::Moderate => 16,
            Self::Strong => 20,
            Self::Heavy => 24,
        }
    }

    /// Isto uz `film-grain-denoise` (ručno uključeno): nivo je i jačina uklanjanja, pa je
    /// skala blaža. Mereno 2026-12-13, Sense tamni krupni plan — fina struktura 0.85 (8) ·
    /// 0.82 (10) · 0.75 (12) · 0.64 (16), pore i pegice nestaju od 12; ispod 10 ostaje
    /// polu-očišćeno zrno koje se raspada u blokove.
    pub fn svt_film_grain_denoised(self) -> u8 {
        match self {
            Self::Clean => 0,
            Self::Light | Self::Moderate => 10,
            Self::Strong => 14,
            Self::Heavy => 18,
        }
    }
}

impl Noise {
    /// Šum za enkoder (PQ kodne vrednosti kod HDR-a).
    pub fn level(&self) -> NoiseLevel {
        NoiseLevel::from_sigma(self.sigma)
    }

    /// Vidljivo zrno: HDR posle tonemap-a, SDR isto što i `level`.
    pub fn seen_level(&self) -> NoiseLevel {
        NoiseLevel::from_sigma(self.seen.unwrap_or(self.sigma))
    }
}

/// Probni enkod: veličina i brzina sa podešavanjima opisanim u `key`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    /// Opis video podešavanja (`plan::video_key`) — kad se razlikuje, procena je zastarela.
    pub key: String,
    /// Grupa kalibracije brzine probnog enkoda (`speed::bucket`). Brzina ne zavisi od CRF /
    /// QP-a toliko kao veličina, pa kalibracija uči i kad se ključ razlikuje samo u njima.
    /// Stari keš bez nje: prazno (tada važi samo isti `key`).
    #[serde(default)]
    pub speed_bucket: String,
    /// Bajtova videa po sekundi izvora.
    pub bytes_per_sec: f64,
    /// Brzina enkoda (kadrova u sekundi).
    pub fps: f64,
    pub seconds: f64,
    /// Isečci probnog enkoda ostaju na disku (`estimate_clip`) za pregled u plejeru
    /// (Overview › Analysis › Test Clips, 0.27.6). Stari keš: prazno.
    #[serde(default)]
    pub clips: Vec<EstimateClip>,
    /// Kratak opis video podešavanja probnog enkoda („AV1 CRF 20 · p5 · grain 14“) za
    /// prozor Test Clips; popunjava ga prozor posle merenja.
    #[serde(default)]
    pub summary: String,
}

/// Jedan isečak probnog enkoda: početak u izvoru i veličina (samo video).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EstimateClip {
    pub start: f64,
    pub bytes: u64,
}

/// Rezultat CRF pretrage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quality {
    pub encoder: EncoderKind,
    pub preset: u8,
    pub target: f64,
    pub crf: u8,
    pub vmaf: f64,
    /// Svi probani CRF-ovi i njihov VMAF, redom.
    pub steps: Vec<(u8, f64)>,
    pub bytes_per_sec: f64,
    /// Cilj bi tražio više od `MAX_SIZE_SHARE` videa izvora (već kompresovan izvor) —
    /// izabran je najbolji probani CRF ispod te granice.
    #[serde(default)]
    pub capped: bool,
    /// Broj isečaka pretrage; rezultat sa drugim brojem (stari keš: 0 = 4 × 6 s) se ne
    /// koristi (`load`).
    #[serde(default)]
    pub samples: usize,
}

/// Najviše ovoliki deo bitrate-a videa izvora (kao `ab-av1 --max-encoded-percent 80`).
pub const MAX_SIZE_SHARE: f64 = 0.8;

/// Bajtova videa izvora u sekundi: bitrate video toka, inače ukupno minus audio.
pub fn source_video_bytes_per_sec(info: &MediaInfo) -> Option<f64> {
    if let Some(b) = info.primary_video().and_then(|v| v.bit_rate).filter(|b| *b > 0) {
        return Some(b as f64 / 8.0);
    }
    let d = info.duration.filter(|d| *d > 0.0)?;
    let total = info.size? as f64 / d;
    let audio: f64 = info.audio.iter().filter_map(|a| a.bit_rate).map(|b| b as f64 / 8.0).sum();
    Some((total - audio).max(total * 0.5))
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Analysis {
    pub version: u32,
    pub interlace: Option<Interlace>,
    pub noise: Option<Noise>,
    pub estimate: Option<Estimate>,
    pub quality: Option<Quality>,
    /// Šta nije uspelo pri poslednjem merenju (prikaz u Overview-u).
    pub errors: Vec<String>,
}

impl Analysis {
    /// Brza analiza (interlace + šum) je gotova — dovoljno za predlog podešavanja.
    pub fn has_light(&self) -> bool {
        self.interlace.is_some() && self.noise.is_some()
    }
}

// ---------------------------------------------------------------- keš

fn cache_file(path: &Path) -> PathBuf {
    frames::cache_dir_for(path).join("analysis.json")
}

pub fn load(path: &Path) -> Option<Analysis> {
    let mut a: Analysis = serde_json::from_slice(&fs::read(cache_file(path)).ok()?).ok()?;
    // CRF pretraga na 4 isečka (do 0.30.0) nije pouzdana — ostatak merenja ostaje.
    a.quality = a.quality.filter(|q| q.samples > 0);
    // Isto važi za šum na 5 tačaka (epizode iste serije su skakale po nivoima).
    a.noise = a.noise.filter(|n| n.samples >= NOISE_POINTS);
    (a.version == VERSION).then_some(a)
}

pub fn save(path: &Path, a: &Analysis) {
    let file = cache_file(path);
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let a = Analysis { version: VERSION, ..a.clone() };
    if let Ok(json) = serde_json::to_vec_pretty(&a) {
        let _ = fs::write(file, json);
    }
}

// ---------------------------------------------------------------- prekid i ffmpeg

/// Prekid duge analize (UI nit postavlja, radna nit proverava i ubija ffmpeg).
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

const CANCELLED: &str = "Cancelled";

/// ffmpeg do kraja; vraća stderr. Proces se ubija čim se zatraži prekid.
fn ffmpeg(args: &[String], cancel: &Cancel) -> Result<String, String> {
    let mut child = crate::util::background(&mut crate::tools::command("ffmpeg"))
        .args(["-hide_banner", "-nostdin", "-y"])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start ffmpeg: {e}"))?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(CANCELLED.into());
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let err = reader.join().unwrap_or_default();
    if status.success() {
        Ok(err)
    } else {
        let tail: Vec<&str> = err.lines().rev().take(4).collect::<Vec<_>>().into_iter().rev().collect();
        Err(if tail.is_empty() { format!("ffmpeg exited with {status}") } else { tail.join("\n") })
    }
}

/// Tačke u filmu (udeo trajanja) — bez početka i kraja (špica, logo).
fn points(info: &MediaInfo, fractions: &[f64]) -> Vec<f64> {
    let d = info.duration.unwrap_or(0.0);
    fractions.iter().map(|f| (d * f).max(0.0)).collect()
}

/// Izvor za ffmpeg (Blu-ray `.mpls` → `concat:` / `subfile`).
fn source_input(info: &MediaInfo) -> String {
    crate::media::bluray::input(&info.path).to_string_lossy().into_owned()
}

fn stream_spec(info: &MediaInfo) -> String {
    format!("0:{}", info.primary_video().map(|v| v.index).unwrap_or(0))
}

// ---------------------------------------------------------------- interlace

/// `idet` na 4 tačke po 250 kadrova (paralelno). Interlaced kad je bar 25% odlučenih
/// kadrova interlaced; redosled polja po većini.
pub fn detect_interlace(info: &MediaInfo) -> Result<Interlace, String> {
    let spec = stream_spec(info);
    let results: Vec<Result<(u32, u32, u32, u32), String>> = std::thread::scope(|s| {
        let handles: Vec<_> = points(info, &[0.2, 0.4, 0.6, 0.8])
            .into_iter()
            .map(|t| {
                let spec = spec.clone();
                s.spawn(move || {
                    let args: Vec<String> = vec![
                        "-ss".into(),
                        format!("{t:.3}"),
                        "-i".into(),
                        source_input(info),
                        "-map".into(),
                        spec,
                        "-frames:v".into(),
                        "250".into(),
                        "-an".into(),
                        "-sn".into(),
                        "-vf".into(),
                        "idet".into(),
                        "-f".into(),
                        "null".into(),
                        "-".into(),
                    ];
                    let err = ffmpeg(&args, &Cancel::default())?;
                    parse_idet(&err).ok_or_else(|| "idet gave no result".to_string())
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|_| Err("idet thread panicked".into()))).collect()
    });
    let mut r = Interlace { order: FieldOrder::Progressive, tff: 0, bff: 0, progressive: 0, undetermined: 0 };
    let mut ok = false;
    let mut last_err = String::new();
    for x in results {
        match x {
            Ok((tff, bff, prog, und)) => {
                ok = true;
                r.tff += tff;
                r.bff += bff;
                r.progressive += prog;
                r.undetermined += und;
            }
            Err(e) => last_err = e,
        }
    }
    if !ok {
        return Err(last_err);
    }
    if r.interlaced_percent() >= 25 {
        r.order = if r.tff >= r.bff { FieldOrder::Tff } else { FieldOrder::Bff };
    }
    Ok(r)
}

/// Poslednja „Multi frame detection: TFF: a BFF: b Progressive: c Undetermined: d“.
fn parse_idet(stderr: &str) -> Option<(u32, u32, u32, u32)> {
    let line = stderr.lines().rev().find(|l| l.contains("Multi frame detection:"))?;
    let num = |key: &str| -> Option<u32> {
        let rest = &line[line.find(key)? + key.len()..];
        rest.split_whitespace().next()?.parse().ok()
    };
    Some((num("TFF:")?, num("BFF:")?, num("Progressive:")?, num("Undetermined:")?))
}

// ---------------------------------------------------------------- šum

const NOISE_W: u32 = 960;
const NOISE_H: u32 = 540;
const NOISE_FRAMES: usize = 6;
/// Tačke merenja, ravnomerno od 5 do 95% (do 0.30.0 pet: epizode iste serije su skakale
/// od Clean do Strong, zavisno od pogođenih scena).
pub const NOISE_POINTS: usize = 16;
const NOISE_WORKERS: usize = 5;
const BLOCK: usize = 32;

/// Šum na `NOISE_POINTS` tačaka × 6 kadrova, dve mere po tački:
/// - **fina**: isečak iz sredine slike u punoj rezoluciji — sitan šum (senzor, PQ šum);
/// - **krupna**: cela slika umanjena (`area`) na ~960 px širine (1080p 2×, 4K 4×, SD 2×) —
///   filmsko zrno je zgrudvano (2–4 px), pa ga Laplasov 3×3 u punoj rezoluciji skoro ne
///   vidi (Sideways BD: fina 0.49 „Clean“, a zrno se jasno vidi; krupna 0.73).
///
/// Po kadru: Immerkær σ po blokovima 32×32, 10. percentil (ravne površine; ivice i
/// detalji podižu σ samo u svojim blokovima). Tačka = veća od dve mere, rezultat =
/// medijana tačaka. HDR se meri još jednom posle tonemap-a u SDR (`Noise::seen`; bez
/// zscale-a ostaje `None`). Sve mere tačke dolaze iz jednog dekodiranja (`split`, slike
/// jedna ispod druge) — skok na tačan kadar u 4K je skuplji od samog merenja.
pub fn measure_noise(info: &MediaInfo) -> Result<Noise, String> {
    let v = info.primary_video().ok_or("No video stream")?;
    let w = NOISE_W.min(v.width) & !1;
    let h = NOISE_H.min(v.height) & !1;
    let cw = NOISE_W.min(v.width / 2) & !1;
    let ch = ((cw as u64 * v.height as u64 / v.width.max(1) as u64) as u32) & !1;
    let spec = stream_spec(info);
    // Slika kako se vidi (kao pregled, `frames::FramePlan`): hable, SDR BT.709 limited.
    let display = v.hdr.transfer.map(|tr| {
        let tin = if tr == Transfer::Hlg { "arib-std-b67" } else { "smpte2084" };
        let pin = v.color.primaries.as_deref().unwrap_or("bt2020");
        let min = v.color.matrix.as_deref().unwrap_or("bt2020nc");
        format!(
            "zscale=tin={tin}:pin={pin}:min={min}:rin=tv:t=linear:npl=100,format=gbrpf32le,\
             tonemap=hable:desat=0,zscale=p=bt709:t=bt709:m=bt709:r=tv,format=yuv420p16le"
        )
    });
    // Mere tačke: (filter, širina, visina); sitnije od jednog bloka se preskaču.
    let fits = |w: u32, h: u32| w >= BLOCK as u32 + 2 && h >= BLOCK as u32 + 2;
    let mut parts: Vec<(Part, String, u32, u32)> = Vec::new();
    if fits(w, h) {
        parts.push((Part::Fine, format!("crop={w}:{h}"), w, h));
        if let Some(d) = &display {
            parts.push((Part::Seen, format!("crop={w}:{h},{d}"), w, h));
        }
    }
    if fits(cw, ch) {
        let area = format!("scale={cw}:{ch}:flags=area");
        parts.push((Part::Coarse, area.clone(), cw, ch));
        if let Some(d) = &display {
            parts.push((Part::Seen, format!("{d},{area}"), cw, ch));
        }
    }
    if parts.is_empty() {
        return Err("Noise could not be measured".into());
    }
    // Sve mere u jednom dekodiranju: iste širine, jedna ispod druge.
    let full = parts.iter().map(|p| p.2).max().unwrap_or(0);
    let mut graph = format!("[0:{}]split={}", spec.trim_start_matches("0:"), parts.len());
    (0..parts.len()).for_each(|i| graph.push_str(&format!("[i{i}]")));
    for (i, (_, f, _, h)) in parts.iter().enumerate() {
        graph.push_str(&format!(";[i{i}]{f},format=gray16le,pad={full}:{h}[o{i}]"));
    }
    graph.push(';');
    (0..parts.len()).for_each(|i| graph.push_str(&format!("[o{i}]")));
    graph.push_str(&if parts.len() > 1 { format!("vstack=inputs={}[out]", parts.len()) } else { "null[out]".into() });
    // Tačka: (fina, krupna) na izvoru, pa veća od te dve na prikazanoj slici (HDR).
    type Point = (Option<f64>, Option<f64>, Option<f64>);
    let measure = |t: f64| -> Point {
        let out = crate::util::background(&mut crate::tools::command("ffmpeg"))
            .args(["-v", "error", "-nostdin", "-ss", &format!("{t:.3}"), "-i"])
            .arg(source_input(info))
            .args(["-filter_complex", &graph, "-map", "[out]", "-fps_mode", "passthrough"])
            .args(["-frames:v", &NOISE_FRAMES.to_string(), "-f", "rawvideo", "-"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let Ok(out) = out else { return (None, None, None) };
        let line = full as usize * 2;
        let frame = line * parts.iter().map(|p| p.3 as usize).sum::<usize>();
        let mut point: Point = (None, None, None);
        let mut top = 0;
        for (part, _, w, h) in &parts {
            let (w, h) = (*w as usize, *h as usize);
            // Deo svakog kadra, bez dopune desno.
            let raw: Vec<u8> = out
                .stdout
                .chunks_exact(frame)
                .flat_map(|f| f[top * line..(top + h) * line].chunks_exact(line).flat_map(|l| &l[..w * 2]))
                .copied()
                .collect();
            top += h;
            let sigma = point_sigma(&raw, w, h);
            match part {
                Part::Fine => point.0 = sigma,
                Part::Coarse => point.1 = sigma,
                Part::Seen => point.2 = larger(point.2, sigma),
            }
        }
        point
    };
    // Najviše `NOISE_WORKERS` ffmpeg procesa odjednom (4K dekoder drži ~1 GB).
    let starts = clip_starts(info, NOISE_POINTS, 1.0);
    let next = AtomicUsize::new(0);
    let results: Vec<Point> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..NOISE_WORKERS)
            .map(|_| {
                s.spawn(|| {
                    let mut done = Vec::new();
                    while let Some(&t) = starts.get(next.fetch_add(1, Ordering::Relaxed)) {
                        done.push((t, measure(t)));
                    }
                    done
                })
            })
            .collect();
        let mut all: Vec<_> = handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect();
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        all.into_iter().map(|(_, p)| p).collect()
    });
    let points: Vec<f64> = results.iter().filter_map(|&(f, c, _)| larger(f, c)).collect();
    if points.is_empty() {
        return Err("Noise could not be measured".into());
    }
    let fine: Vec<f64> = results.iter().filter_map(|r| r.0).collect();
    let coarse: Vec<f64> = results.iter().filter_map(|r| r.1).collect();
    let seen: Vec<f64> = results.iter().filter_map(|r| r.2).collect();
    let med = |v: &[f64]| if v.is_empty() { 0.0 } else { median(v) };
    Ok(Noise {
        sigma: median(&points),
        fine: med(&fine),
        coarse: med(&coarse),
        seen: (!seen.is_empty()).then(|| median(&seen)),
        points,
        samples: NOISE_POINTS,
    })
}

/// Mera jedne tačke šuma (vidi `measure_noise`).
#[derive(Clone, Copy)]
enum Part {
    Fine,
    Coarse,
    Seen,
}

/// Veća od dve mere tačke (ili ona koja postoji).
fn larger(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

/// σ jedne tačke: 10. percentil blokova svih kadrova (gray16le, skala 8-bit).
fn point_sigma(raw: &[u8], w: usize, h: usize) -> Option<f64> {
    let frame = w * h * 2;
    let mut blocks = Vec::new();
    for f in raw.chunks_exact(frame) {
        let px: Vec<f64> = f.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]]) as f64 / 256.0).collect();
        blocks.extend(block_sigmas(&px, w, h));
    }
    if blocks.is_empty() {
        return None;
    }
    blocks.sort_by(f64::total_cmp);
    Some(blocks[blocks.len() / 10])
}

/// Immerkær (1996): σ = √(π/2) / 6 · mean|I ∗ M|, M = [1 −2 1; −2 4 −2; 1 −2 1], po
/// bloku. Blokovi skoro crni ili zasićeni (trake, clipping) se preskaču.
fn block_sigmas(px: &[f64], w: usize, h: usize) -> Vec<f64> {
    let k = (std::f64::consts::PI / 2.0).sqrt() / 6.0;
    let mut out = Vec::new();
    let (bw, bh) = ((w - 2) / BLOCK, (h - 2) / BLOCK);
    for by in 0..bh {
        for bx in 0..bw {
            let (mut sum, mut lum) = (0.0, 0.0);
            for y in by * BLOCK + 1..=(by + 1) * BLOCK {
                for x in bx * BLOCK + 1..=(bx + 1) * BLOCK {
                    let p = |dx: isize, dy: isize| px[(y as isize + dy) as usize * w + (x as isize + dx) as usize];
                    let m = p(-1, -1) - 2.0 * p(0, -1) + p(1, -1) - 2.0 * p(-1, 0) + 4.0 * p(0, 0) - 2.0 * p(1, 0)
                        + p(-1, 1)
                        - 2.0 * p(0, 1)
                        + p(1, 1);
                    sum += m.abs();
                    lum += p(0, 0);
                }
            }
            let n = (BLOCK * BLOCK) as f64;
            let lum = lum / n;
            if lum > 20.0 && lum < 235.0 {
                out.push(sum / n * k);
            }
        }
    }
    out
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 }
}

// ---------------------------------------------------------------- probni enkod

/// Video deo test enkoda: filter (deinterlace / crop) + argumenti enkodera — isto što
/// koristi pravi enkod (`plan::video_args`).
#[derive(Debug, Clone)]
pub struct VideoJob {
    /// CPU filteri (deinterlace, crop) — isti se primenjuju i na VMAF referencu.
    pub filter: Option<String>,
    /// Slanje na GPU posle CPU filtera (VAAPI: `format=p010,hwupload`) — samo za enkod.
    pub upload: Option<String>,
    pub codec_args: Vec<String>,
    pub key: String,
    /// Grupa kalibracije brzine (`speed::bucket`: enkoder · preset · rezolucija).
    pub speed_bucket: String,
}

impl VideoJob {
    /// Ceo `-vf` za enkod: CPU filteri, pa upload na GPU.
    pub fn encode_filter(&self) -> Option<String> {
        match (&self.filter, &self.upload) {
            (Some(f), Some(u)) => Some(format!("{f},{u}")),
            (f, u) => f.clone().or_else(|| u.clone()),
        }
    }
}

/// Isečci za procenu: `ESTIMATE_CLIPS` × `ESTIMATE_CLIP_SECS`, ravnomerno od 5 do 95%.
/// Bitrate po sceni skače 1–20 Mb/s (Sense and Sensibility, 4 s prozori pravog enkoda),
/// pa malo tačaka promaši: na tom ripu (6.18 GB videa) prosečna greška 3 × 5 s ≈ 50%,
/// 10 × 4 s 33%, 16 × 4 s 15%, 24 × 4 s 16% (90% pomeraja ispod 29%), 40 × 4 s 9%.
/// 16 (0.27.4; u 0.27.3 24): SVT na 4K sa zrnom ide ~7 fps (isečak 4 s ≈ 15 s), pa je
/// 24 isečka trajalo ~6 min, a tačnost je ista. Paralelni isečci odbačeni: 3 odjednom samo
/// 15% brže (SVT već drži CPU), a 4K SVT proces zauzme ~6.3 GB RAM-a (5 odjednom → earlyoom).
/// Kratak isečak sam nije problem: 10 × 4 s isečaka = 7.94 Mb/s, isti prozori u pravom
/// enkodu 8.02 (ključni kadar na 4 s je i u pravom enkodu, `DEFAULT_KEYINT_SECS`).
pub const ESTIMATE_CLIPS: usize = 16;
pub const ESTIMATE_CLIP_SECS: f64 = 4.0;

/// Folder sa isečcima probnog enkoda (i isečcima izvora za poređenje) u kešu izvora.
pub fn estimate_dir(path: &Path) -> PathBuf {
    frames::cache_dir_for(path).join("estimate")
}

/// Isečak probnog enkoda broj `i` (ostaje posle procene, za Test Clips).
pub fn estimate_clip(path: &Path, i: usize) -> PathBuf {
    estimate_dir(path).join(format!("clip{i}.mkv"))
}

/// Sličica isečka probnog enkoda `i` (kadar na 1 s, sa zrnom koje dodaje plejer; HDR kao
/// pregled u Overview-u — zscale + hable). Pravi se jednom, posle iz keša (`thumbN.png`).
pub fn clip_thumb(info: &MediaInfo, i: usize, zscale: bool) -> Result<PathBuf, String> {
    let out = estimate_dir(&info.path).join(format!("thumb{i}.png"));
    if out.exists() {
        return Ok(out);
    }
    let v = info.primary_video().ok_or("No video stream")?;
    let tone = match (v.hdr.transfer, zscale) {
        (Some(tr), true) => {
            let tin = if tr == crate::media::probe::Transfer::Hlg { "arib-std-b67" } else { "smpte2084" };
            let pin = v.color.primaries.as_deref().unwrap_or("bt2020");
            let min = v.color.matrix.as_deref().unwrap_or("bt2020nc");
            format!(
                "zscale=tin={tin}:pin={pin}:min={min}:rin=tv:t=linear:npl=100,format=gbrpf32le,\
                 zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:r=pc,format=gbrp"
            )
        }
        _ => "scale=in_color_matrix=auto:in_range=auto:out_range=pc,format=rgb24".into(),
    };
    let tmp = out.with_extension("part.png");
    let args: Vec<String> = vec![
        "-ss".into(),
        "1".into(),
        "-i".into(),
        estimate_clip(&info.path, i).to_string_lossy().into_owned(),
        "-frames:v".into(),
        "1".into(),
        "-vf".into(),
        // Anamorfni izvor: kvadratni pikseli pre smanjenja.
        format!("scale=trunc(iw*sar/2)*2:ih,setsar=1,{tone},scale=480:-2:flags=bicubic"),
        "-f".into(),
        "image2".into(),
        tmp.to_string_lossy().into_owned(),
    ];
    ffmpeg(&args, &Cancel::default())?;
    fs::rename(&tmp, &out).map_err(|e| format!("Could not save {}: {e}", out.display()))?;
    Ok(out)
}

/// Isti deo izvora kao isečak `i` (kopija bez enkoda, pravi se tek na zahtev). Počinje od
/// ključnog kadra pre `start`, pa je ponekad delić sekunde duži.
pub fn source_clip(info: &MediaInfo, i: usize, start: f64) -> Result<PathBuf, String> {
    let out = estimate_dir(&info.path).join(format!("source{i}.mkv"));
    if out.exists() {
        return Ok(out);
    }
    let tmp = out.with_extension("part.mkv");
    let args: Vec<String> = vec![
        "-ss".into(),
        format!("{start:.3}"),
        "-i".into(),
        source_input(info),
        "-t".into(),
        format!("{ESTIMATE_CLIP_SECS}"),
        "-map".into(),
        stream_spec(info),
        "-c".into(),
        "copy".into(),
        "-an".into(),
        "-sn".into(),
        "-dn".into(),
        "-avoid_negative_ts".into(),
        "make_zero".into(),
        "-f".into(),
        "matroska".into(),
        tmp.to_string_lossy().into_owned(),
    ];
    ffmpeg(&args, &Cancel::default())?;
    fs::rename(&tmp, &out).map_err(|e| format!("Could not save {}: {e}", out.display()))?;
    Ok(out)
}

/// Počeci `count` isečaka od `secs` sekundi, ravnomerno od 5 do 95% trajanja. Kratak
/// izvor: isečci bi se preklapali — tada manje tačaka (bar jedna).
fn clip_starts(info: &MediaInfo, count: usize, secs: f64) -> Vec<f64> {
    let fit = (info.duration.unwrap_or(0.0) * 0.9 / secs).floor() as usize;
    let (n, offset) = if fit < count { (fit.max(1), 0.0) } else { (count, 0.5) };
    let fractions: Vec<f64> = (0..n).map(|i| 0.05 + 0.9 * (i as f64 + offset) / n as f64).collect();
    points(info, &fractions)
}

/// Probni enkod (vidi `ESTIMATE_CLIPS`), samo video: bajtova po sekundi i brzina enkoda.
/// `stop` je blagi prekid: posle isečka koji je u toku procena se računa iz urađenih
/// (korisnik 2026-12-13: na 4K sa zrnom traje ~4 min). `progress(urađeno, ukupno)`.
pub fn estimate(
    info: &MediaInfo,
    job: &VideoJob,
    cancel: &Cancel,
    stop: &Cancel,
    progress: &dyn Fn(usize, usize),
) -> Result<Estimate, String> {
    const CLIP: f64 = ESTIMATE_CLIP_SECS;
    // Isečci prethodne procene (i isečci izvora) se brišu — ostaju samo za ova podešavanja.
    let _ = fs::remove_dir_all(estimate_dir(&info.path));
    let dir = work_dir(&info.path, "estimate")?;
    let mut clips = Vec::new();
    let (mut bytes, mut seconds, mut frames, mut elapsed) = (0u64, 0.0, 0.0, 0.0);
    let fps = info.primary_video().and_then(|v| v.fps).unwrap_or(24.0);
    let starts = clip_starts(info, ESTIMATE_CLIPS, CLIP);
    for (i, t) in starts.iter().copied().enumerate() {
        if i > 0 && stop.is_cancelled() {
            break;
        }
        progress(i, starts.len());
        let out = dir.join(format!("clip{i}.mkv"));
        let mut args: Vec<String> =
            vec!["-ss".into(), format!("{t:.3}"), "-t".into(), format!("{CLIP}"), "-i".into(), source_input(info)];
        args.extend(["-map".into(), stream_spec(info)]);
        if let Some(f) = job.encode_filter() {
            args.extend(["-vf".into(), f]);
        }
        args.extend(job.codec_args.iter().cloned());
        args.extend(["-an".into(), "-sn".into(), "-f".into(), "matroska".into(), out.to_string_lossy().into_owned()]);
        let start = Instant::now();
        ffmpeg(&args, cancel)?;
        elapsed += start.elapsed().as_secs_f64();
        let size = fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
        bytes += size;
        seconds += CLIP;
        frames += CLIP * fps;
        // Isečak ostaje za pregled (Test Clips).
        clips.push(EstimateClip { start: t, bytes: size });
    }
    if seconds <= 0.0 || elapsed <= 0.0 {
        return Err("Test encode produced nothing".into());
    }
    Ok(Estimate {
        key: job.key.clone(),
        speed_bucket: job.speed_bucket.clone(),
        bytes_per_sec: bytes as f64 / seconds,
        fps: frames / elapsed,
        seconds,
        clips,
        summary: String::new(),
    })
}

fn work_dir(path: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = frames::cache_dir_for(path).join(name);
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    Ok(dir)
}

// ---------------------------------------------------------------- puna analiza (CRF pretraga)

/// Napredak CRF pretrage za UI.
#[derive(Debug, Clone)]
pub enum QualityEvent {
    /// Opis koraka („Cutting samples…“, „CRF 30: encoding…“) i udeo (0–1, gruba procena).
    Step(String, f64),
    /// Izmeren CRF.
    Measured(u8, f64),
}

/// Isečci CRF pretrage: mnogo kratkih, na istim mestima kao probni enkod. Scene se
/// razlikuju mnogo više nego sekunde unutar scene: zrnast film (BD) — CRF za
/// VMAF 95 po sceni ide od 13 do preko 40, pa 4 nasumične scene daju predlog 20–38
/// (5–95%), 8 scena 24–33, 12 scena 25–30. Do 0.30.0 je bilo 4 × 6 s.
pub const SAMPLES: usize = 16;
const SAMPLE_SECS: f64 = 2.0;
/// Najviše test enkoda (pretraga obično završi za 4–5).
const MAX_STEPS: usize = 7;

/// Najveći CRF čiji VMAF (srednja vrednost `SAMPLES` isečaka) dostiže `target`.
/// Isečci se kopiraju bez enkoda (`-c copy`) — isti fajl je referenca i ulaz test
/// enkoda, pa su kadrovi poravnati. Film grain je isključen u pretrazi (VMAF kažnjava
/// sintetisano zrno), dodaje se tek u pravom enkodu. VMAF se računa na najviše 1080p
/// (model je za 1080p; 4K se smanjuje — kao `ab-av1`).
/// Šta se traži: enkoder i preset posla, polazni CRF (predlog) i ciljni VMAF.
#[derive(Debug, Clone, Copy)]
pub struct QualitySearch {
    pub encoder: EncoderKind,
    pub preset: u8,
    pub start_crf: u8,
    pub target: f64,
}

pub fn find_quality(
    info: &MediaInfo,
    job: &VideoJob,
    search: QualitySearch,
    cancel: &Cancel,
    progress: &dyn Fn(QualityEvent),
) -> Result<Quality, String> {
    let QualitySearch { encoder, preset, start_crf, target } = search;
    let dir = work_dir(&info.path, "quality")?;
    let result = (|| {
        progress(QualityEvent::Step("Cutting samples…".into(), 0.02));
        let mut samples = Vec::new();
        for (i, t) in clip_starts(info, SAMPLES, SAMPLE_SECS).into_iter().enumerate() {
            let out = dir.join(format!("sample{i}.mkv"));
            let args: Vec<String> = vec![
                "-ss".into(),
                format!("{t:.3}"),
                "-i".into(),
                source_input(info),
                "-map".into(),
                stream_spec(info),
                "-t".into(),
                format!("{}", SAMPLE_SECS + 2.0),
                "-c".into(),
                "copy".into(),
                "-an".into(),
                "-sn".into(),
                "-dn".into(),
                out.to_string_lossy().into_owned(),
            ];
            ffmpeg(&args, cancel)?;
            samples.push(out);
        }
        let width = info.primary_video().map(|v| v.width).unwrap_or(1920);
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);

        let (min, max) = encoder.crf_search_range();
        let mut steps: Vec<(u8, f64, f64)> = Vec::new(); // (crf, vmaf, bytes/s)
        let mut measure = |crf: u8, n: usize| -> Result<(f64, f64), String> {
            if let Some(&(_, v, b)) = steps.iter().find(|s| s.0 == crf) {
                return Ok((v, b));
            }
            let (mut vmaf_sum, mut bytes) = (0.0, 0u64);
            for (i, sample) in samples.iter().enumerate() {
                let frac = (n as f64 + i as f64 / samples.len() as f64) / MAX_STEPS as f64;
                progress(QualityEvent::Step(
                    format!("CRF {crf}: test encode {}/{}", i + 1, samples.len()),
                    0.05 + 0.9 * frac,
                ));
                let enc = dir.join(format!("enc{i}.mkv"));
                let mut args: Vec<String> =
                    vec!["-i".into(), sample.to_string_lossy().into_owned(), "-t".into(), format!("{SAMPLE_SECS}")];
                args.extend(["-map".into(), "0:v:0".into()]);
                if let Some(f) = job.encode_filter() {
                    args.extend(["-vf".into(), f]);
                }
                args.extend(with_crf_no_grain(&job.codec_args, crf));
                args.extend(["-an".into(), "-f".into(), "matroska".into(), enc.to_string_lossy().into_owned()]);
                ffmpeg(&args, cancel)?;
                bytes += fs::metadata(&enc).map(|m| m.len()).unwrap_or(0);
                vmaf_sum += vmaf(&enc, sample, job.filter.as_deref(), width, threads, cancel)?;
                let _ = fs::remove_file(&enc);
            }
            let v = vmaf_sum / samples.len() as f64;
            let b = bytes as f64 / (SAMPLE_SECS * samples.len() as f64);
            steps.push((crf, v, b));
            progress(QualityEvent::Measured(crf, v));
            Ok((v, b))
        };

        // Pretraga: prva tačka je predlog; dalje interpolacija (sekanta) kroz dve
        // najbliže izmerene tačke, unutar okvira (`lo` prolazi: VMAF ≥ cilj, `hi` ne).
        // Kraj kad su `lo` i `hi` susedni CRF-ovi (obično 3–4 test enkoda).
        let mut n = 0;
        let start = start_crf.clamp(min, max);
        let (mut lo, mut hi): (Option<u8>, Option<u8>) = (None, None);
        let mut known: Vec<(u8, f64)> = Vec::new();
        let mut crf = start;
        while n < MAX_STEPS {
            let (v, _) = measure(crf, n)?;
            n += 1;
            known.push((crf, v));
            if v >= target {
                lo = Some(lo.map_or(crf, |l| l.max(crf)));
            } else {
                hi = Some(hi.map_or(crf, |h| h.min(crf)));
            }
            match (lo, hi) {
                (Some(l), Some(h)) if h <= l + 1 => break,
                (Some(l), None) if l >= max => break,
                (None, Some(h)) if h <= min => break,
                _ => {}
            }
            crf = next_crf(&known, target, lo, hi, min, max);
        }
        // Najbolji koji prolazi; ako nijedan ne prolazi — najniži probani (najbolji kvalitet).
        let mut chosen = lo.unwrap_or_else(|| steps.iter().map(|s| s.0).min().unwrap_or(start));
        // Granica veličine: već kompresovan izvor bi za cilj tražio skoro isti (ili veći)
        // bitrate — tada najbolji probani CRF koji staje u granicu (ili najveći probani).
        let mut capped = false;
        if let Some(cap) = source_video_bytes_per_sec(info).map(|b| b * MAX_SIZE_SHARE) {
            let over = steps.iter().find(|s| s.0 == chosen).is_some_and(|s| s.2 > cap);
            if over {
                capped = true;
                chosen = steps
                    .iter()
                    .filter(|s| s.2 <= cap)
                    .map(|s| s.0)
                    .min()
                    .unwrap_or_else(|| steps.iter().map(|s| s.0).max().unwrap_or(start));
            }
        }
        let &(crf, vmaf, bytes_per_sec) = steps.iter().find(|s| s.0 == chosen).ok_or("No test encode finished")?;
        Ok(Quality {
            capped,
            samples: samples.len(),
            encoder,
            preset,
            target,
            crf,
            vmaf,
            steps: steps.iter().map(|s| (s.0, s.1)).collect(),
            bytes_per_sec,
        })
    })();
    let _ = fs::remove_dir_all(&dir);
    result
}

/// Sledeći CRF: sekanta kroz dve izmerene tačke najbliže cilju (sa jednom tačkom —
/// nagib ~0.5 VMAF po CRF-u, tipično za AV1/HEVC oko VMAF 95), zaokruženo i stegnuto
/// strogo unutar okvira (lo, hi), da svaki korak suzi okvir.
fn next_crf(known: &[(u8, f64)], target: f64, lo: Option<u8>, hi: Option<u8>, min: u8, max: u8) -> u8 {
    let mut pts = known.to_vec();
    pts.sort_by(|a, b| (a.1 - target).abs().total_cmp(&(b.1 - target).abs()));
    let guess = match pts.as_slice() {
        [(c1, v1), (c2, v2), ..] if (v1 - v2).abs() > 0.01 && c1 != c2 => {
            *c1 as f64 + (target - v1) * (*c2 as f64 - *c1 as f64) / (v2 - v1)
        }
        [(c, v), ..] => *c as f64 + ((v - target) / 0.5).clamp(-12.0, 12.0),
        [] => (min as f64 + max as f64) / 2.0,
    };
    // Između granica okvira (ne na njima), da se okvir sigurno suzi.
    let low = lo.map_or(min as f64, |l| l as f64 + 1.0);
    let high = hi.map_or(max as f64, |h| h as f64 - 1.0);
    guess.round().clamp(low.min(high), high.max(low)) as u8
}

/// Argumenti enkodera sa zadatim CRF-om i bez sinteze zrna (za VMAF).
fn with_crf_no_grain(args: &[String], crf: u8) -> Vec<String> {
    let mut out = args.to_vec();
    for i in 0..out.len() {
        // CRF (SVT / x265) ili QP (GPU: VAAPI / NVENC / Quick Sync / AMF).
        const QUALITY: [&str; 7] = ["-crf", "-global_quality:v", "-qp:v", "-q:v", "-qp_i:v", "-qp_p:v", "-qp_b:v"];
        if QUALITY.contains(&out[i].as_str()) && i + 1 < out.len() {
            out[i + 1] = crf.to_string();
        }
        if out[i] == "-svtav1-params" && i + 1 < out.len() {
            out[i + 1] = out[i + 1]
                .split(':')
                .filter(|p| !p.starts_with("film-grain-denoise="))
                .map(|p| if p.starts_with("film-grain=") { "film-grain=0" } else { p })
                .collect::<Vec<_>>()
                .join(":");
        }
    }
    out
}

/// VMAF test enkoda prema isečku (referenci se primenjuju isti filteri — crop,
/// deinterlace). Iznad 1080p obe strane se smanjuju na širinu 1920.
///
/// Kadrovi se uparuju po REDNOM BROJU (`settb` + `setpts=N`), ne po vremenu: MKV čuva
/// vreme u milisekundama, pa na 23.976 fps referenca ima kadar na 84 ms, a test enkod
/// isti kadar na 83 ms — `framesync` je tada povremeno uparivao susedne kadrove
/// (Rings of Power: CRF 10 → VMAF 88.7 umesto 96.8, PSNR min 33 dB).
fn vmaf(dist: &Path, reference: &Path, filter: Option<&str>, width: u32, threads: usize, cancel: &Cancel) -> Result<f64, String> {
    let scale = if width > 1920 { ",scale=1920:-2:flags=bicubic" } else { "" };
    let ref_filter = filter.map(|f| format!("{f},")).unwrap_or_default();
    let graph = format!(
        "[0:v]settb=1/24,setpts=N{scale},format=yuv420p10le[d];\
         [1:v]{ref_filter}settb=1/24,setpts=N{scale},format=yuv420p10le[r];\
         [d][r]libvmaf=n_threads={threads}"
    );
    let args: Vec<String> = vec![
        "-i".into(),
        dist.to_string_lossy().into_owned(),
        "-t".into(),
        format!("{SAMPLE_SECS}"),
        "-i".into(),
        reference.to_string_lossy().into_owned(),
        "-lavfi".into(),
        graph,
        "-f".into(),
        "null".into(),
        "-".into(),
    ];
    let err = ffmpeg(&args, cancel)?;
    err.lines()
        .rev()
        .find_map(|l| l.split("VMAF score:").nth(1).and_then(|v| v.trim().parse::<f64>().ok()))
        .ok_or_else(|| "VMAF score not found (ffmpeg without libvmaf?)".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idet_line() {
        let s = "[Parsed_idet_0 @ 0x1] Multi frame detection: TFF: 0 BFF: 0 Progressive: 0 Undetermined: 0\n\
                 [Parsed_idet_0 @ 0x2] Multi frame detection: TFF:          251 BFF:            0 Progressive:            3 Undetermined:            1\n";
        assert_eq!(parse_idet(s), Some((251, 0, 3, 1)));
    }

    #[test]
    fn noise_flat_vs_noisy() {
        // Ravna površina → σ ≈ 0; šum ±4 (σ ≈ 4) → procena blizu 4.
        let (w, h) = (130, 98);
        let flat = vec![100.0; w * h];
        assert!(block_sigmas(&flat, w, h).iter().all(|s| *s < 0.01));
        let mut x: u64 = 7;
        let noisy: Vec<f64> = (0..w * h)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                100.0 + if x % 2 == 0 { 4.0 } else { -4.0 }
            })
            .collect();
        let s = block_sigmas(&noisy, w, h);
        assert!(s.iter().all(|v| (3.0..5.5).contains(v)), "{s:?}");
    }

    #[test]
    fn noise_levels() {
        // Pravi izvori (vidi `from_sigma`).
        assert_eq!(NoiseLevel::from_sigma(0.64), NoiseLevel::Moderate); // serija na 16 mm, medijana
        assert_eq!(NoiseLevel::from_sigma(0.21), NoiseLevel::Clean); // Antz
        assert_eq!(NoiseLevel::from_sigma(0.34), NoiseLevel::Clean); // Limitless
        assert_eq!(NoiseLevel::from_sigma(0.54), NoiseLevel::Light); // RoP, tamna scena
        assert_eq!(NoiseLevel::from_sigma(0.73), NoiseLevel::Moderate); // Sideways
        assert_eq!(NoiseLevel::from_sigma(0.83), NoiseLevel::Strong); // Sense and Sensibility
        assert_eq!(NoiseLevel::from_sigma(2.73), NoiseLevel::Heavy);
        assert_eq!(NoiseLevel::Light.svt_film_grain(), 10);
        assert_eq!(NoiseLevel::Moderate.svt_film_grain(), 16);
        assert_eq!(NoiseLevel::Strong.svt_film_grain(), 20);
    }

    /// Kalibracija šuma: `RECAST_TEST_FILES='a.mkv;b.m2ts' cargo test --release real_noise
    /// -- --ignored --nocapture` — po fajlu obe mere, tačke i nivo.
    #[test]
    #[ignore]
    fn real_noise() {
        let files = std::env::var("RECAST_TEST_FILES").expect("RECAST_TEST_FILES");
        for path in files.split(';').filter(|p| !p.is_empty()) {
            let info = crate::media::probe(Path::new(path)).unwrap();
            let n = measure_noise(&info).unwrap();
            let name = Path::new(path).file_name().unwrap().to_string_lossy();
            let pts: Vec<String> = n.points.iter().map(|p| format!("{p:.2}")).collect();
            println!(
                "{:<40} σ {:.2} (fine {:.2}, coarse {:.2}) [{}] → {:?} · seen {:?} → {:?}, grain {}",
                name.chars().take(40).collect::<String>(),
                n.sigma,
                n.fine,
                n.coarse,
                pts.join(" "),
                n.level(),
                n.seen.map(|s| (s * 100.0).round() / 100.0),
                n.seen_level(),
                n.seen_level().svt_film_grain()
            );
        }
    }

    /// Ručno: `RECAST_TEST_FILE=… cargo test --release real_file -- --ignored --nocapture`
    /// (`RECAST_TEST_FULL=1` uključuje i CRF pretragu).
    #[test]
    #[ignore]
    fn real_file() {
        let path = std::env::var("RECAST_TEST_FILE").expect("RECAST_TEST_FILE");
        let info = crate::media::probe(Path::new(&path)).unwrap();
        let t = Instant::now();
        println!("interlace: {:?} ({:.1}s)", detect_interlace(&info), t.elapsed().as_secs_f64());
        let t = Instant::now();
        let noise = measure_noise(&info);
        println!("noise: {:?} ({:.1}s)", noise.as_ref().map(|n| (n.sigma, n.level())), t.elapsed().as_secs_f64());
        // Kao u aplikaciji: Auto pravila po šumu; crop ručno (`RECAST_TEST_CROP=1440:1080:240:0`).
        let mut s = crate::queue::settings::JobSettings::default();
        s.detected.noise = noise.as_ref().ok().map(|n| n.level());
        s.detected.grain = noise.as_ref().ok().map(|n| n.seen_level());
        if let Ok(c) = std::env::var("RECAST_TEST_CROP") {
            let n: Vec<u32> = c.split(':').map(|x| x.parse().unwrap()).collect();
            let rect = crate::media::frames::CropRect { w: n[0], h: n[1], x: n[2], y: n[3] };
            s.crop_choice = Some(crate::queue::settings::CropChoice::Custom(rect));
        }
        let r = crate::encode::plan::resolve(&info, &s).unwrap();
        println!("video: {}", crate::encode::plan::video_job(&r.video).key);
        let job = crate::encode::plan::video_job(&r.video);
        let t = Instant::now();
        if std::env::var("RECAST_TEST_NO_ESTIMATE").is_err() {
            let e = estimate(&info, &job, &Cancel::default(), &Cancel::default(), &|_, _| {});
            println!("estimate: {e:?} ({:.1}s)", t.elapsed().as_secs_f64());
        }
        if std::env::var("RECAST_TEST_FULL").is_ok() {
            let t = Instant::now();
            let search = QualitySearch { encoder: r.video.encoder, preset: r.video.preset, start_crf: r.video.crf, target: 95.0 };
            let q = find_quality(&info, &job, search, &Cancel::default(), &|e| {
                if let QualityEvent::Measured(c, v) = e {
                    println!("  CRF {c} → VMAF {v:.2} ({:.0}s)", t.elapsed().as_secs_f64());
                }
            });
            println!("quality: {q:?} ({:.1}s)", t.elapsed().as_secs_f64());
        }
    }

    #[test]
    fn crf_search_steps() {
        // VMAF = 110 − 0.375·CRF (prolazi do CRF 40): sekanta stiže za malo koraka.
        let f = |c: u8| 110.0 - 0.375 * c as f64;
        let (mut lo, mut hi, mut known, mut crf) = (None, None, Vec::new(), 26u8);
        for _ in 0..MAX_STEPS {
            let v = f(crf);
            known.push((crf, v));
            if v >= 95.0 { lo = Some(lo.map_or(crf, |l: u8| l.max(crf))) } else { hi = Some(hi.map_or(crf, |h: u8| h.min(crf))) }
            if let (Some(l), Some(h)) = (lo, hi) {
                if h <= l + 1 {
                    break;
                }
            }
            crf = next_crf(&known, 95.0, lo, hi, 10, 55);
        }
        assert_eq!(lo, Some(40));
        assert!(known.len() <= 4, "{known:?}");
    }

    /// Regresija: na 23.976 fps (vreme u MKV-u zaokruženo na ms) VMAF je uparivao
    /// susedne kadrove. Klip bez gubitka mora dati VMAF ≈ 100. Treba ffmpeg sa libvmaf:
    /// `cargo test --release vmaf_aligned -- --ignored`.
    #[test]
    #[ignore]
    fn vmaf_aligned_at_23976() {
        let dir = std::env::temp_dir().join(format!("recast-vmaf-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (film, cut, enc) = (dir.join("film.mkv"), dir.join("cut.mkv"), dir.join("enc.mkv"));
        let run = |args: &[&str]| assert!(crate::tools::command("ffmpeg").args(["-v", "error", "-y"]).args(args).status().unwrap().success());
        // Kao `find_quality`: isečak kopiran iz „filma“ (originalna vremena), pa test enkod.
        let (f, c, e) = (film.to_str().unwrap(), cut.to_str().unwrap(), enc.to_str().unwrap());
        // Ključni kadar na 7 kadrova → isečak od 5 s počinje na „necelom“ ms, pa su njegova
        // vremena 0 42 84 126…, a test enkoda 0 42 83 125… (kao pravi remux).
        let gop = ["-g", "7", "-keyint_min", "7", "-sc_threshold", "0"];
        run(&[&["-f", "lavfi", "-i", "testsrc2=s=640x360:r=24000/1001:d=40", "-c:v", "libx264", "-crf", "18"][..], &gop, &[f]].concat());
        run(&["-ss", "11", "-i", f, "-t", "8", "-c", "copy", c]);
        // Isto trajanje kao u `find_quality` (inače bi se poslednji kadar reference ponavljao).
        run(&["-i", c, "-t", &format!("{SAMPLE_SECS}"), "-c:v", "libx264", "-qp", "0", e]);
        let v = vmaf(&enc, &cut, None, 640, 4, &Cancel::default()).unwrap();
        let _ = fs::remove_dir_all(&dir);
        assert!(v > 99.0, "VMAF {v}");
    }

    #[test]
    fn crf_override() {
        let a: Vec<String> = ["-crf", "28", "-svtav1-params", "tune=0:film-grain=8:mastering-display=x"].map(String::from).to_vec();
        let b = with_crf_no_grain(&a, 33);
        assert_eq!(b[1], "33");
        assert_eq!(b[3], "tune=0:film-grain=0:mastering-display=x");
    }
}
