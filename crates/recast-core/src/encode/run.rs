//! Pokretanje ffmpeg-a u posebnoj niti. Napredak (`-progress pipe:1`) i kraj stižu
//! UI niti preko `async_channel`; prekid ubija proces (`Running::cancel`).
//! Pauza = `SIGSTOP`, nastavak = `SIGCONT` (Windows: `NtSuspendProcess`): ffmpeg i SVT niti stoje, sve
//! ostaje u memoriji, enkod nastavlja tačno odatle.
//!
//! Dolby Vision (`DoviPipe`): pre glavnog ffmpeg-a rade ffmpeg (HEVC tok) | dovi_tool
//! (RPU), čiji izlaz je stdin glavnog. Signali idu svim procesima lanca; ako neki od
//! njih ne završi uspešno, enkod je greška (glavni ffmpeg bi inače „uspeo“ sa kraćim
//! videom).

use super::plan::DoviPipe;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, Clone, Default)]
pub struct Progress {
    /// 0.0–1.0 po trajanju izvora.
    pub fraction: f64,
    pub out_time: f64,
    pub fps: f64,
    /// Bajtova upisano do sada.
    pub size: u64,
    /// Kadrova enkodirano do sada.
    pub frame: u64,
    /// Dolby Vision, prolaz 2: spajanje videa sa audiom / titlovima (kratko).
    pub muxing: bool,
}

#[derive(Debug)]
pub enum Event {
    Progress(Progress),
    /// Kraj: Ok ili poruka greške (poslednje linije ffmpeg stderr-a).
    Finished(Result<(), String>),
}

/// Proces koji radi; `cancel` ga ubija, `pause` / `resume` ga zaustavljaju (UI nit).
#[derive(Clone, Debug)]
pub struct Running {
    child: Arc<Mutex<Option<Child>>>,
    /// Procesi ispred glavnog (Dolby Vision pipe).
    pre: Arc<Mutex<Vec<Child>>>,
    cancelled: Arc<Mutex<bool>>,
    paused: Arc<AtomicBool>,
}

impl Running {
    pub fn cancel(&self) {
        *self.cancelled.lock().unwrap() = true;
        // Zaustavljen proces prvo nastavi (SIGKILL radi i ovako, ali ffmpeg tada čisto umire).
        if self.is_paused() {
            self.resume();
        }
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
        for c in self.pre.lock().unwrap().iter_mut() {
            let _ = c.kill();
        }
    }

    /// Zaustavi ffmpeg; `false` ako proces još ne postoji ili signal nije prošao.
    pub fn pause(&self) -> bool {
        let ok = self.signal(true);
        if ok {
            self.paused.store(true, Ordering::Relaxed);
        }
        ok
    }

    pub fn resume(&self) -> bool {
        let ok = self.signal(false);
        if ok {
            self.paused.store(false, Ordering::Relaxed);
        }
        ok
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn signal(&self, stop: bool) -> bool {
        let Some(pid) = self.child.lock().unwrap().as_ref().map(|c| c.id()) else { return false };
        let pids: Vec<u32> = std::iter::once(pid).chain(self.pre.lock().unwrap().iter().map(|c| c.id())).collect();
        crate::os::suspend(&pids, stop)
    }

    /// Prioritet iz Preferences za procese koji već rade (sve niti). Vraća `false` kad
    /// nije prošlo (podizanje prioriteta korisnik ne sme — važi od sledećeg videa).
    pub fn apply_priority(&self, p: crate::settings::EncodePriority) -> bool {
        let mut pids: Vec<u32> = self.child.lock().unwrap().as_ref().map(|c| c.id()).into_iter().collect();
        pids.extend(self.pre.lock().unwrap().iter().map(|c| c.id()));
        // Svi procesi lanca, i kad jednom ne prođe (bez prekida na prvom neuspehu).
        let results: Vec<bool> = pids.into_iter().map(|pid| crate::util::renice_process(pid, p.nice(), p.io())).collect();
        results.into_iter().all(|ok| ok)
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancelled.lock().unwrap()
    }
}

/// `mux`: Dolby Vision — posle prolaza 1 (`args`, video u privremeni fajl) spajanje
/// (`mux.0`); privremeni fajl (`mux.1`) se briše u svakom slučaju.
pub fn start(
    args: Vec<String>,
    duration: f64,
    fps: Option<f64>,
    dovi: Option<DoviPipe>,
    mux: Option<(Vec<String>, std::path::PathBuf)>,
) -> (Running, async_channel::Receiver<Event>) {
    let (tx, rx) = async_channel::unbounded();
    let running = Running {
        child: Arc::new(Mutex::new(None)),
        pre: Arc::new(Mutex::new(Vec::new())),
        cancelled: Arc::new(Mutex::new(false)),
        paused: Arc::new(AtomicBool::new(false)),
    };
    let r = running.clone();
    std::thread::spawn(move || {
        let result = match &mux {
            None => run(&args, duration, fps, dovi.as_ref(), &r, &tx, Phase::WHOLE).map(|_| ()),
            Some((mux_args, tmp)) => {
                let result = run(&args, duration, fps, dovi.as_ref(), &r, &tx, Phase::ENCODE).and_then(|frames| {
                    // Lanac ispred je završen (pid-ovi bi mogli biti ponovo dodeljeni).
                    r.pre.lock().unwrap().clear();
                    run(mux_args, duration, None, None, &r, &tx, Phase::mux(frames)).map(|_| ())
                });
                let _ = std::fs::remove_file(tmp);
                result
            }
        };
        let _ = tx.send_blocking(Event::Finished(result));
    });
    (running, rx)
}

/// stderr procesa u posebnoj niti (pun pipe bi ga zaustavio).
fn collect(mut stderr: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    })
}

/// Poslednje linije stderr-a koje nešto govore. SVT-AV1 pri zatvaranju (i kad ffmpeg pukne)
/// ispisuje izveštaj o memoriji (`SvtMalloc[info]` / `SvtMalloc[error]: … leaked`) i
/// podešavanja (`Svt[info]`) — to je bio ceo tekst greške, a prava poruka ffmpeg-a je
/// ostajala iznad (korisnik 2026-11-29).
fn tail(err: &str) -> String {
    let useful: Vec<&str> = err
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty() && !l.starts_with("SvtMalloc") && !l.starts_with("Svt[info]") && !l.starts_with("Svt[warn]"))
        .collect();
    useful[useful.len().saturating_sub(6)..].join("\n")
}

/// Ceo stderr neuspelog enkoda (glavni ffmpeg i lanac ispred) u
/// `~/.local/state/recast/last-encode-error.log` — za dijagnozu, poruka je skraćena.
fn save_error_log(main: &str, pre: &[(&str, String)]) {
    let mut text = format!("=== ffmpeg (encode)\n{main}\n");
    for (name, err) in pre {
        text.push_str(&format!("=== {name}\n{err}\n"));
    }
    let dir = crate::recent::state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("last-encode-error.log"), text);
}

/// Ime procesa ispred glavnog + nit koja skuplja njegov stderr.
type PreErr = Vec<(&'static str, std::thread::JoinHandle<String>)>;

/// ffmpeg (HEVC tok) | dovi_tool → stdout dovi_tool-a ide glavnom ffmpeg-u.
fn start_dovi(d: &DoviPipe, r: &Running) -> Result<(Input, PreErr), String> {
    let mut extract = crate::util::encode_priority(&mut crate::tools::command("ffmpeg"))
        .args(&d.extract)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start ffmpeg: {e}"))?;
    let ex_out = extract.stdout.take().ok_or("no stdout")?;
    let ex_err = collect(extract.stderr.take().ok_or("no stderr")?);
    r.pre.lock().unwrap().push(extract);
    crate::os::adopt(r.pre.lock().unwrap().last().unwrap());
    let fail = |r: &Running, e: String| {
        for c in r.pre.lock().unwrap().iter_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
        Err(format!("Could not start dovi_tool (needed to keep Dolby Vision): {e}"))
    };
    // Windows nema `/dev/stdout`: dovi_tool piše u imenovani pipe, a nit ga prenosi glavnom
    // ffmpeg-u (`Input::Pump`).
    #[cfg(windows)]
    let pipe = match crate::os::OutputPipe::create() {
        Ok(p) => p,
        Err(e) => return fail(r, e.to_string()),
    };
    #[cfg(windows)]
    let args: Vec<&str> = d.convert.iter().map(|a| if a == "/dev/stdout" { pipe.path.as_str() } else { a }).collect();
    #[cfg(not(windows))]
    let args = &d.convert;
    let mut convert = match crate::util::encode_priority(&mut crate::tools::command("dovi_tool"))
        .args(args)
        .stdin(Stdio::from(ex_out))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return fail(r, e.to_string()),
    };
    let out = convert.stdout.take().ok_or("no stdout")?;
    let dt_err = collect(convert.stderr.take().ok_or("no stderr")?);
    crate::os::adopt(&convert);
    #[cfg(windows)]
    let input = {
        // Ispis dovi_tool-a (nije video) se samo prazni; kraj ispisa = alat se završio.
        let path = pipe.path.clone();
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut { out }, &mut std::io::sink());
            crate::os::OutputPipe::poke(&path);
        });
        Input::Pump(pipe)
    };
    #[cfg(not(windows))]
    let input = Input::Direct(Stdio::from(out));
    r.pre.lock().unwrap().push(convert);
    Ok((input, vec![("ffmpeg (HEVC extract)", ex_err), ("dovi_tool", dt_err)]))
}

/// Odakle glavni ffmpeg čita video.
enum Input {
    Direct(Stdio),
    /// Windows: izlaz dovi_tool-a iz imenovanog pipe-a, prenosi se u stdin ffmpeg-a.
    #[cfg(windows)]
    Pump(crate::os::OutputPipe),
}

/// Deo ukupnog napretka koji pripada jednom ffmpeg-u (DV: enkod pa spajanje).
#[derive(Clone, Copy)]
struct Phase {
    offset: f64,
    scale: f64,
    /// Spajanje: broj kadrova ostaje onaj iz enkoda (kopija videa bi ga „ubrzala“).
    frames: Option<u64>,
}

impl Phase {
    const WHOLE: Self = Self { offset: 0.0, scale: 1.0, frames: None };
    /// DV prolaz 1 — spajanje 4K epizode traje ~1–2 min od ~1.5 h.
    const ENCODE: Self = Self { offset: 0.0, scale: 0.97, frames: None };
    fn mux(frames: u64) -> Self {
        Self { offset: 0.97, scale: 0.03, frames: Some(frames) }
    }
}

/// Jedan ffmpeg (sa lancem ispred za DV); vraća poslednji broj kadrova.
fn run(
    args: &[String],
    duration: f64,
    fps: Option<f64>,
    dovi: Option<&DoviPipe>,
    r: &Running,
    tx: &async_channel::Sender<Event>,
    phase: Phase,
) -> Result<u64, String> {
    let (stdin, pre_err) = match dovi {
        Some(d) => start_dovi(d, r)?,
        None => (Input::Direct(Stdio::null()), Vec::new()),
    };
    #[cfg(windows)]
    let (stdin, pump) = match stdin {
        Input::Direct(s) => (s, None),
        Input::Pump(p) => (Stdio::piped(), Some(p)),
    };
    #[cfg(not(windows))]
    let Input::Direct(stdin) = stdin;
    let mut child = crate::util::encode_priority(&mut crate::tools::command("ffmpeg"))
        .args(args)
        .stdin(stdin)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            for c in r.pre.lock().unwrap().iter_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
            format!("Could not start ffmpeg: {e}")
        })?;
    crate::os::adopt(&child);
    #[cfg(windows)]
    if let (Some(pipe), Some(mut stdin)) = (pump, child.stdin.take()) {
        std::thread::spawn(move || {
            if let Ok(mut video) = pipe.connect() {
                let _ = std::io::copy(&mut video, &mut stdin);
            }
        });
    }
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let stderr = child.stderr.take().ok_or("no stderr")?;
    *r.child.lock().unwrap() = Some(child);
    if r.is_cancelled() {
        r.cancel();
    }

    // stderr u posebnoj niti, da pun pipe ne zaustavi ffmpeg.
    let err_thread = collect(stderr);

    let mut p = Progress::default();
    let mut out_time = 0.0;
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Some((key, value)) = line.split_once('=') else { continue };
        match key {
            "out_time_us" | "out_time_ms" => {
                // Oba su u mikrosekundama (out_time_ms je istorijski pogrešno imenovan).
                if let Ok(us) = value.trim().parse::<i64>() {
                    out_time = us.max(0) as f64 / 1e6;
                }
            }
            "fps" => p.fps = value.trim().parse().unwrap_or(p.fps),
            "frame" => p.frame = value.trim().parse().unwrap_or(p.frame),
            "total_size" => p.size = value.trim().parse().unwrap_or(p.size),
            "progress" => {
                // `out_time` je najdalji izlazni tok — audio ume da odmakne (DV pipe: 15 min
                // za 25 s), pa se vreme računa iz enkodiranih video kadrova kad je fps poznat.
                p.out_time = match fps {
                    Some(f) => p.frame as f64 / f,
                    None => out_time,
                };
                if duration > 0.0 {
                    let own = (p.out_time / duration).clamp(0.0, 1.0);
                    p.fraction = phase.offset + phase.scale * own;
                    p.out_time = p.fraction * duration;
                }
                let mut sent = p.clone();
                if let Some(frames) = phase.frames {
                    sent.frame = frames;
                    sent.fps = 0.0;
                    sent.muxing = true;
                }
                let _ = tx.send_blocking(Event::Progress(sent));
            }
            _ => {}
        }
    }

    let status = r.child.lock().unwrap().as_mut().map(|c| c.wait());
    let err = err_thread.join().unwrap_or_default();
    // Lanac ispred: ako je glavni ffmpeg pao, oni bi stali na punom pipe-u.
    if !status.as_ref().is_some_and(|s| s.as_ref().is_ok_and(|s| s.success())) {
        for c in r.pre.lock().unwrap().iter_mut() {
            let _ = c.kill();
        }
    }
    let pre_status: Vec<_> = r.pre.lock().unwrap().iter_mut().map(|c| c.wait()).collect();
    let pre_err: Vec<(&str, String)> = pre_err.into_iter().map(|(n, h)| (n, h.join().unwrap_or_default())).collect();
    if r.is_cancelled() {
        return Err("Cancelled".into());
    }
    let failed = !status.as_ref().is_some_and(|s| s.as_ref().is_ok_and(|s| s.success()))
        || pre_status.iter().any(|st| !st.as_ref().is_ok_and(|s| s.success()));
    if failed {
        save_error_log(&err, &pre_err);
    }
    match status {
        Some(Ok(s)) if s.success() => {
            // Glavni ffmpeg je uspeo, ali tok videa je možda prekinut ranije.
            for ((name, err), st) in pre_err.iter().zip(&pre_status) {
                if !st.as_ref().is_ok_and(|s| s.success()) {
                    let t = tail(err);
                    return Err(if t.is_empty() { format!("{name} failed — the video would be incomplete") } else { format!("{name}: {t}") });
                }
            }
            Ok(phase.frames.unwrap_or(p.frame))
        }
        Some(Ok(s)) => {
            let t = tail(&err);
            let what = if phase.frames.is_some() { "Muxing: " } else { "" };
            Err(if t.is_empty() { format!("{what}ffmpeg exited with {s}") } else { format!("{what}{t}") })
        }
        Some(Err(e)) => Err(e.to_string()),
        None => Err("ffmpeg did not start".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, Running, start, tail};
    use crate::{
        encode::plan::{self, EncodePlan},
        media::probe::{MediaInfo, probe},
        queue::settings::JobSettings,
    };
    use std::path::Path;

    /// Mali sintetički HEVC sa Dolby Vision-om (P8.1, 5 s, AC-3) — nije deo nijednog filma.
    const DV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/dolby-vision.mkv");

    /// Pravi enkod do kraja; `during` dobija proces i napredak.
    fn encode(name: &str, s: &JobSettings, mut during: impl FnMut(&Running, f64)) -> (EncodePlan, Result<MediaInfo, String>) {
        let info = probe(Path::new(DV)).expect("ffprobe");
        let dir = std::env::temp_dir().join(format!("recast-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = plan::build(&info, s, dir.join(name)).unwrap();
        let (running, rx) = start(p.args.clone(), p.duration, p.fps, p.dovi.clone(), p.mux.clone().zip(p.video_tmp.clone()));
        let result = loop {
            match rx.recv_blocking().expect("kraj enkoda") {
                Event::Progress(pr) => during(&running, pr.fraction),
                Event::Finished(r) => break r,
            }
        };
        assert!(p.video_tmp.as_ref().is_none_or(|f| !f.exists()), "privremeni video je obrisan");
        let out = result.map(|()| probe(&p.part).expect("ffprobe izlaza"));
        let _ = std::fs::remove_file(&p.part);
        (p, out)
    }

    /// `cargo test -p recast-core real_encode -- --ignored` (treba ffmpeg i dovi_tool; radi i u
    /// CI-ju na Windows-u, gde lanac za Dolby Vision ide preko imenovanog pipe-a).
    #[test]
    #[ignore]
    fn real_encode_dolby_vision() {
        let s = JobSettings { dolby_vision: Some(true), preset: Some(10), ..Default::default() };
        let (p, out) = encode("dv.mkv", &s, |_, _| ());
        assert!(p.dovi.is_some() && p.mux.is_some());
        let out = out.unwrap();
        let v = out.primary_video().unwrap();
        assert_eq!(v.codec, "av1");
        assert!(v.hdr.dolby_vision.is_some(), "{:?}", v.hdr);
        assert!(out.duration.is_some_and(|d| (d - 5.0).abs() < 0.2), "{:?}", out.duration);
        assert_eq!(out.audio.len(), 1);
    }

    /// Runner nema grafičku kartu, ali ffmpeg opcije proverava pre otvaranja uređaja: greška
    /// sme da bude samo drajver, ne nepoznata opcija ili vrednost.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn real_encode_gpu_options() {
        for api in crate::encode::GpuApi::CANDIDATES {
            for quality in [false, true] {
                let out = crate::tools::command("ffmpeg")
                    .args(["-v", "warning", "-nostdin", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=25:d=0.4", "-vf"])
                    .arg(api.upload(true))
                    .args(api.video_args(80, quality, 25))
                    .args(["-f", "null", "-"])
                    .output()
                    .expect("ffmpeg");
                let err = String::from_utf8_lossy(&out.stderr).into_owned();
                println!("{api:?} quality={quality} {}:\n{err}", out.status);
                for bad in ["Unrecognized option", "Option not found", "Unable to parse", "Undefined constant", "has not been used", "out of range", "Error setting option"] {
                    assert!(!err.contains(bad), "{api:?}: {bad}\n{err}");
                }
            }
        }
    }

    #[test]
    #[ignore]
    fn real_encode_pause_and_cancel() {
        let s = JobSettings { preset: Some(4), ..Default::default() };
        let mut paused = false;
        let (_, out) = encode("pause.mkv", &s, |r, _| {
            if !std::mem::replace(&mut paused, true) {
                assert!(r.pause() && r.is_paused());
                std::thread::sleep(std::time::Duration::from_millis(700));
                assert!(r.resume() && !r.is_paused());
            }
        });
        let out = out.unwrap();
        assert!(paused && out.primary_video().unwrap().hdr.dolby_vision.is_none());
        let (_, out) = encode("cancel.mkv", &s, |r, _| r.cancel());
        assert!(out.is_err());
    }

    #[test]
    fn tail_skips_svt_memory_report() {
        let err = "[out#0/matroska] Error muxing a packet\nConversion failed!\nSvt[info]: -----\nSvtMalloc[info]: (37.07 MB): pcs.c:1275\nSvtMalloc[error]: malloced memory leaked at metadata_handle.c:27\n";
        assert_eq!(tail(err), "[out#0/matroska] Error muxing a packet\nConversion failed!");
    }
}
