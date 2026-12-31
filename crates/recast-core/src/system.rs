//! Provera sistema pri startu: šta ffmpeg na ovoj mašini ume, GPU, CPU, RAM.

use crate::{
    encode::GpuApi,
    tools::{command, find},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Ok,
    /// Opcionalno — nešto neće raditi, ali aplikacija radi.
    Warn,
    /// Neophodno za osnovni rad.
    Missing,
    /// Samo informacija (CPU, RAM).
    Info,
}

#[derive(Debug, Clone)]
pub struct Check {
    pub name: &'static str,
    pub value: String,
    pub severity: Severity,
}

#[derive(Debug, Clone, Default)]
pub struct SystemInfo {
    pub ffmpeg_version: Option<String>,
    pub svtav1: bool,
    pub x265: bool,
    pub svt_version: Option<String>,
    pub libvmaf: bool,
    pub xpsnr: bool,
    pub zscale: bool,
    pub opus: bool,
    /// ffmpeg ima bar jedan GPU AV1 enkoder za ovaj sistem.
    pub vaapi_encoder: bool,
    /// Probni AV1 enkod na GPU-u: `None` = nema render uređaja (`/dev/dri/renderD*`).
    pub vaapi_gpu: Option<bool>,
    /// Windows: enkoder na kom je probni enkod uspeo.
    pub gpu_api: Option<GpuApi>,
    /// Uređaj na kom je probni enkod uspeo („/dev/dri/renderD128“).
    pub vaapi_device: Option<String>,
    /// I 10-bit (p010) prolazi.
    pub vaapi_10bit: bool,
    /// dovi_tool — samo za „Keep Dolby Vision“ (RPU → P8.1, L5 posle crop-a).
    pub dovi_tool: bool,
    pub dovi_version: Option<String>,
    pub cpu_model: String,
    pub cores: Option<usize>,
    pub threads: usize,
    pub ram_total: u64,
    pub ram_available: u64,
}

impl SystemInfo {
    pub fn detect() -> Self {
        let mut s = SystemInfo {
            threads: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1),
            // Windows: ugrađeno (`encode::dovi`)
            dovi_tool: cfg!(windows) || find("dovi_tool").is_some(),
            ..Default::default()
        };
        // „dovi_tool 2.3.4“ → „2.3.4“.
        if s.dovi_tool && !cfg!(windows) {
            s.dovi_version = run("dovi_tool", &["--version"]).and_then(|o| o.split_whitespace().nth(1).map(str::to_string));
        }

        if let Some(out) = run("ffmpeg", &["-hide_banner", "-version"]) {
            s.ffmpeg_version = out.lines().next().and_then(|l| l.split_whitespace().nth(2)).map(str::to_string);
            let encoders = run("ffmpeg", &["-hide_banner", "-encoders"]).unwrap_or_default();
            let filters = run("ffmpeg", &["-hide_banner", "-filters"]).unwrap_or_default();
            let has = |list: &str, name: &str| list.lines().any(|l| l.split_whitespace().nth(1) == Some(name));
            s.svtav1 = has(&encoders, "libsvtav1");
            s.x265 = has(&encoders, "libx265");
            s.opus = has(&encoders, "libopus");
            s.vaapi_encoder = has(&encoders, "av1_vaapi");
            s.libvmaf = has(&filters, "libvmaf");
            s.xpsnr = has(&filters, "xpsnr");
            s.zscale = has(&filters, "zscale");
        }

        s.svt_version = run("SvtAv1EncApp", &["--version"])
            .and_then(|o| o.split_whitespace().find(|w| w.starts_with('v') && w[1..].starts_with(char::is_numeric)).map(|w| w.trim_start_matches('v').to_string()))
            .or_else(|| run("pkg-config", &["--modversion", "SvtAv1Enc"]).map(|v| v.trim().to_string()))
            .filter(|v| !v.is_empty());

        // Pravi probni enkod (5 kadrova 640×360, ~70 ms) umesto vainfo-a (libva-utils
        // često nije instaliran): prolazi samo ako GPU i drajver stvarno enkoduju AV1.
        if cfg!(windows) {
            let encoders = run("ffmpeg", &["-hide_banner", "-encoders"]).unwrap_or_default();
            let built: Vec<GpuApi> =
                GpuApi::CANDIDATES.iter().copied().filter(|a| encoders.contains(a.ffmpeg_name())).collect();
            s.vaapi_encoder = !built.is_empty();
            if s.vaapi_encoder {
                s.gpu_api = built.into_iter().find(|a| gpu_encodes(*a, false));
                s.vaapi_gpu = Some(s.gpu_api.is_some());
                s.vaapi_10bit = s.gpu_api.is_some_and(|a| gpu_encodes(a, true));
            }
        } else if s.vaapi_encoder {
            let mut nodes: Vec<String> = std::fs::read_dir("/dev/dri")
                .map(|d| {
                    d.flatten()
                        .map(|e| e.path().to_string_lossy().into_owned())
                        .filter(|p| p.rsplit('/').next().is_some_and(|n| n.starts_with("renderD")))
                        .collect()
                })
                .unwrap_or_default();
            nodes.sort();
            if !nodes.is_empty() {
                s.vaapi_gpu = Some(false);
                if let Some(dev) = nodes.into_iter().find(|d| vaapi_encodes(d, "nv12")) {
                    s.vaapi_10bit = vaapi_encodes(&dev, "p010");
                    s.vaapi_device = Some(dev);
                    s.vaapi_gpu = Some(true);
                }
            }
        }

        (s.cpu_model, s.cores) = crate::os::cpu();
        (s.ram_total, s.ram_available) = crate::os::memory();
        s
    }

    pub fn checks(&self) -> Vec<Check> {
        use Severity::*;
        let ffmpeg_ok = self.ffmpeg_version.is_some();
        let flag = |ok: bool, sev_missing: Severity, yes: &str, no: &str| {
            (if ok { yes.to_string() } else { no.to_string() }, if ok { Ok } else { sev_missing })
        };
        let mut v = Vec::new();

        v.push(Check {
            name: "FFmpeg",
            value: self.ffmpeg_version.clone().unwrap_or_else(|| "not found — required for everything".into()),
            severity: if ffmpeg_ok { Ok } else { Missing },
        });

        let svt_ver = self.svt_version.as_deref().map(|v| format!("available · {v}")).unwrap_or_else(|| "available".into());
        let (value, severity) = flag(self.svtav1, Missing, &svt_ver, "missing — required for AV1 encoding");
        v.push(Check { name: "SVT-AV1", value, severity });

        let (value, severity) = flag(self.x265, Warn, "available", "missing — the HEVC (x265) encoder is unavailable");
        v.push(Check { name: "x265", value, severity });

        let (value, severity) = flag(self.libvmaf, Warn, "available", "missing — automatic CRF search unavailable");
        v.push(Check { name: "VMAF", value, severity });

        let (value, severity) = flag(self.xpsnr, Warn, "available", "missing — optional second quality metric");
        v.push(Check { name: "XPSNR", value, severity });

        let (value, severity) = flag(self.zscale, Warn, "available", "missing — HDR previews will look washed out");
        v.push(Check { name: "zscale (HDR preview)", value, severity });

        let (value, severity) = flag(self.opus, Warn, "available", "missing — audio is copied (FLAC when downmixed) instead of Opus");
        v.push(Check { name: "Opus", value, severity });

        // Bez GPU enkodera ništa ne fali, pa je to samo informacija (ne „note“ u headeru).
        let bits = if self.vaapi_10bit { "8- and 10-bit" } else { "8-bit only" };
        let (value, severity) = match (self.vaapi_encoder, self.vaapi_gpu) {
            (false, _) if cfg!(windows) => ("FFmpeg built without a GPU AV1 encoder — the GPU encoder is unavailable".to_string(), Info),
            (false, _) => ("ffmpeg built without av1_vaapi — the GPU encoder is unavailable".to_string(), Info),
            (true, Some(true)) if cfg!(windows) => {
                let api = self.gpu_api.unwrap_or(GpuApi::Amf).display_name();
                (format!("{} · test encode OK · {bits}", api.trim_end_matches(" (GPU) — AV1")), Ok)
            }
            (true, Some(true)) => (
                format!(
                    "test encode OK · {bits} · {} — Video › Encoder › VAAPI (GPU)",
                    self.vaapi_device.as_deref().unwrap_or("GPU").trim_start_matches("/dev/dri/")
                ),
                Ok,
            ),
            (true, Some(false)) => ("test encode failed — the GPU/driver cannot encode AV1, the GPU encoder is unavailable".to_string(), Info),
            (true, None) => ("no GPU render device (/dev/dri/renderD*) — the GPU encoder is unavailable".to_string(), Info),
        };
        v.push(Check { name: if cfg!(windows) { "GPU AV1" } else { "VAAPI AV1" }, value, severity });

        // Open in Player: izbor u Preferences › General › Player — samo informacija.
        let player = crate::player::Player::current();
        v.push(Check {
            name: "Player",
            value: format!(
                "{} — {} ({} › General › Player)",
                player.label(),
                if player.seeks() { "opens at the shown frame" } else { "opens at the beginning" },
                if cfg!(windows) { "Settings" } else { "Preferences" }
            ),
            severity: Info,
        });

        // Za Dolby Vision (Keep Dolby Vision u kartici Video) — bez njega izlaz je HDR10.
        let dovi_ver = match self.dovi_version.as_deref() {
            _ if cfg!(windows) => "built in".into(),
            Some(v) => format!("available · {v}"),
            None => "available".into(),
        };
        let (value, severity) = flag(
            self.dovi_tool,
            Warn,
            &dovi_ver,
            "missing — Dolby Vision can't be kept, the output is HDR10 (sudo pacman -S dovi-tool)",
        );
        v.push(Check { name: if cfg!(windows) { "Dolby Vision" } else { "dovi_tool" }, value, severity });

        let cores = self.cores.map(|c| format!("{c} cores / ")).unwrap_or_default();
        let model = if self.cpu_model.is_empty() { String::new() } else { format!(" · {}", self.cpu_model) };
        v.push(Check { name: "CPU", value: format!("{cores}{} threads{model}", self.threads), severity: Info });

        v.push(Check {
            name: "RAM",
            value: format!("{:.1} GB total · {:.1} GB available", gb(self.ram_total), gb(self.ram_available)),
            severity: Info,
        });
        v
    }
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1024.0 / 1024.0 / 1024.0
}

/// Rezultat provere sistema za pravila koja nemaju prozor (`rules`, `plan`): bitovi
/// `CHECKED` | `GPU` | `SVT` | `X265` | `OPUS`; 0 = provera još nije gotova.
static CAPS: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
const CHECKED: u8 = 1;
const GPU: u8 = 2;
const SVT: u8 = 4;
const X265: u8 = 8;
const OPUS: u8 = 16;

/// Zapamti rezultat provere sistema (`rules::auto_encoder`, audio bez libopus-a).
pub fn remember(info: &SystemInfo) {
    if let Some(api) = info.gpu_api {
        let i = GpuApi::CANDIDATES.iter().position(|a| *a == api).unwrap_or(0);
        GPU_API.store(i as u8, std::sync::atomic::Ordering::Relaxed);
    }
    let mut caps = CHECKED;
    if info.vaapi_gpu == Some(true) && info.vaapi_10bit {
        caps |= GPU;
    }
    for (ok, bit) in [(info.svtav1, SVT), (info.x265, X265), (info.opus, OPUS)] {
        if ok {
            caps |= bit;
        }
    }
    CAPS.store(caps, std::sync::atomic::Ordering::Relaxed);
}

/// Indeks u `GpuApi::CANDIDATES` — onaj na kom je probni enkod uspeo.
static GPU_API: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// GPU enkoder ovog sistema (pre provere: prvi kandidat).
pub fn gpu_api() -> GpuApi {
    let i = GPU_API.load(std::sync::atomic::Ordering::Relaxed) as usize;
    GpuApi::CANDIDATES.get(i).copied().unwrap_or(GpuApi::Vaapi)
}

/// Probni enkod istim argumentima kao pravi (Windows).
fn gpu_encodes(api: GpuApi, ten_bit: bool) -> bool {
    command("ffmpeg")
        .args(["-v", "error", "-nostdin", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=0.4", "-vf"])
        .arg(api.upload(ten_bit))
        .args(api.video_args(80, false, 25))
        .args(["-f", "null", "-"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|st| st.success())
}

/// Bit dostupnosti; `None` dok provera sistema nije gotova.
fn cap(bit: u8) -> Option<bool> {
    match CAPS.load(std::sync::atomic::Ordering::Relaxed) {
        0 => None,
        c => Some(c & bit != 0),
    }
}

/// GPU enkoduje AV1 i u 10-bit (`None` dok provera sistema nije gotova).
pub fn gpu_av1() -> Option<bool> {
    cap(GPU)
}

/// ffmpeg ima libsvtav1 (dok provera nije gotova — pretpostavka da ima).
pub fn svt_av1() -> bool {
    cap(SVT).unwrap_or(true)
}

/// ffmpeg ima libx265 (dok provera nije gotova — pretpostavka da ima).
pub fn x265() -> bool {
    cap(X265).unwrap_or(true)
}

/// ffmpeg ima libopus (dok provera nije gotova — pretpostavka da ima).
pub fn opus() -> bool {
    cap(OPUS).unwrap_or(true)
}

/// Render uređaj za VAAPI enkod: onaj na kom je probni enkod uspeo, inače prvi
/// `/dev/dri/renderD*` (pa `renderD128`).
pub fn vaapi_render_device() -> String {
    static DEVICE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DEVICE
        .get_or_init(|| {
            let mut nodes: Vec<String> = std::fs::read_dir("/dev/dri")
                .map(|d| {
                    d.flatten()
                        .map(|e| e.path().to_string_lossy().into_owned())
                        .filter(|p| p.rsplit('/').next().is_some_and(|n| n.starts_with("renderD")))
                        .collect()
                })
                .unwrap_or_default();
            nodes.sort();
            if cfg!(test) {
                return "/dev/dri/renderD128".into();
            }
            nodes.iter().find(|d| vaapi_encodes(d, "nv12")).or(nodes.first()).cloned().unwrap_or_else(|| "/dev/dri/renderD128".into())
        })
        .clone()
}

/// Probni AV1 VAAPI enkod (5 kadrova 640×360 — minimalna širina AMD VCN-a je 320).
fn vaapi_encodes(device: &str, format: &str) -> bool {
    command("ffmpeg")
        .args(["-v", "error", "-nostdin", "-init_hw_device"])
        .arg(format!("vaapi=va:{device}"))
        .args(["-filter_hw_device", "va", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=0.2", "-vf"])
        .arg(format!("format={format},hwupload"))
        .args(["-c:v", "av1_vaapi", "-f", "null", "-"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|st| st.success())
}

/// Izlaz programa samo ako se uspešno završio (stdout, ili stderr ako je stdout prazan).
fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = command(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if s.trim().is_empty() {
        s = String::from_utf8_lossy(&out.stderr).into_owned();
    }
    (!s.trim().is_empty()).then_some(s)
}
