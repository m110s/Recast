//! Provera sistema pri startu: šta ffmpeg na ovoj mašini ume, GPU, CPU, RAM.

use std::process::Command;

use gtk::glib;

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
    pub vaapi_encoder: bool,
    /// None = vainfo nije dostupan, pa podrška GPU-a nije proverena.
    pub vaapi_gpu: Option<bool>,
    pub mpv: bool,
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
            mpv: glib::find_program_in_path("mpv").is_some(),
            dovi_tool: glib::find_program_in_path("dovi_tool").is_some(),
            ..Default::default()
        };
        // „dovi_tool 2.3.4“ → „2.3.4“.
        if s.dovi_tool {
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

        if s.vaapi_encoder {
            s.vaapi_gpu = run("vainfo", &[]).map(|o| {
                o.lines().any(|l| l.contains("VAProfileAV1Profile0") && l.contains("EncSlice"))
            });
        }

        if let Ok(cpu) = std::fs::read_to_string("/proc/cpuinfo") {
            let field = |key: &str| {
                cpu.lines()
                    .find(|l| l.starts_with(key))
                    .and_then(|l| l.split_once(':'))
                    .map(|(_, v)| v.trim().to_string())
            };
            s.cpu_model = field("model name").unwrap_or_default();
            s.cores = field("cpu cores").and_then(|c| c.parse().ok());
        }
        if let Ok(mem) = std::fs::read_to_string("/proc/meminfo") {
            let kb = |key: &str| {
                mem.lines()
                    .find(|l| l.starts_with(key))
                    .and_then(|l| l.split_whitespace().nth(1))
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0)
                    * 1024
            };
            s.ram_total = kb("MemTotal:");
            s.ram_available = kb("MemAvailable:");
        }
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

        let (value, severity) = flag(self.libvmaf, Warn, "available", "missing — automatic CRF search unavailable");
        v.push(Check { name: "VMAF", value, severity });

        let (value, severity) = flag(self.xpsnr, Warn, "available", "missing — optional second quality metric");
        v.push(Check { name: "XPSNR", value, severity });

        let (value, severity) = flag(self.zscale, Warn, "available", "missing — HDR previews will look washed out");
        v.push(Check { name: "zscale (HDR preview)", value, severity });

        let (value, severity) = flag(self.opus, Warn, "available", "missing — only audio passthrough possible");
        v.push(Check { name: "Opus", value, severity });

        // VAAPI koristi tek budući profil „Fast HW“ — bez njega ništa ne fali, pa je
        // to samo informacija (ne „note“ u headeru).
        let (value, severity) = match (self.vaapi_encoder, self.vaapi_gpu) {
            (false, _) => ("ffmpeg built without av1_vaapi — for the planned GPU profile".to_string(), Info),
            (true, Some(true)) => ("GPU supports AV1 encoding".to_string(), Ok),
            (true, Some(false)) => ("GPU/driver reports no AV1 encoder — for the planned GPU profile".to_string(), Info),
            (true, None) => ("encoder built · GPU not checked (install libva-utils for vainfo)".to_string(), Info),
        };
        v.push(Check { name: "VAAPI AV1", value, severity });

        let (value, severity) = flag(self.mpv, Warn, "available", "missing — Open in Player uses the default player, without seeking");
        v.push(Check { name: "mpv", value, severity });

        // Za Dolby Vision (Keep Dolby Vision u kartici Video) — bez njega izlaz je HDR10.
        let dovi_ver = self.dovi_version.as_deref().map(|v| format!("available · {v}")).unwrap_or_else(|| "available".into());
        let (value, severity) = flag(
            self.dovi_tool,
            Warn,
            &dovi_ver,
            "missing — Dolby Vision can't be kept, the output is HDR10 (sudo pacman -S dovi-tool)",
        );
        v.push(Check { name: "dovi_tool", value, severity });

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

/// Izlaz programa samo ako se uspešno završio (stdout, ili stderr ako je stdout prazan).
fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if s.trim().is_empty() {
        s = String::from_utf8_lossy(&out.stderr).into_owned();
    }
    (!s.trim().is_empty()).then_some(s)
}
