//! Pokretanje ffmpeg-a u posebnoj niti. Napredak (`-progress pipe:1`) i kraj stižu
//! UI niti preko `async_channel`; prekid ubija proces (`Running::cancel`).
//! Pauza = `SIGSTOP`, nastavak = `SIGCONT` (`kill`): ffmpeg i SVT niti stoje, sve
//! ostaje u memoriji, enkod nastavlja tačno odatle.
//!
//! Dolby Vision (`DoviPipe`): pre glavnog ffmpeg-a rade ffmpeg (HEVC tok) | dovi_tool
//! (RPU), čiji izlaz je stdin glavnog. Signali idu svim procesima lanca; ako neki od
//! njih ne završi uspešno, enkod je greška (glavni ffmpeg bi inače „uspeo“ sa kraćim
//! videom).

use super::plan::DoviPipe;
use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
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

    /// `SIGSTOP` ffmpeg-u; `false` ako proces još ne postoji ili signal nije prošao.
    pub fn pause(&self) -> bool {
        let ok = self.signal("STOP");
        if ok {
            self.paused.store(true, Ordering::Relaxed);
        }
        ok
    }

    pub fn resume(&self) -> bool {
        let ok = self.signal("CONT");
        if ok {
            self.paused.store(false, Ordering::Relaxed);
        }
        ok
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    fn signal(&self, sig: &str) -> bool {
        let Some(pid) = self.child.lock().unwrap().as_ref().map(|c| c.id()) else { return false };
        let pids: Vec<String> =
            std::iter::once(pid).chain(self.pre.lock().unwrap().iter().map(|c| c.id())).map(|p| p.to_string()).collect();
        Command::new("kill")
            .arg(format!("-{sig}"))
            .args(&pids)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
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

pub fn start(args: Vec<String>, duration: f64, fps: Option<f64>, dovi: Option<DoviPipe>) -> (Running, async_channel::Receiver<Event>) {
    let (tx, rx) = async_channel::unbounded();
    let running = Running {
        child: Arc::new(Mutex::new(None)),
        pre: Arc::new(Mutex::new(Vec::new())),
        cancelled: Arc::new(Mutex::new(false)),
        paused: Arc::new(AtomicBool::new(false)),
    };
    let r = running.clone();
    std::thread::spawn(move || {
        let result = run(&args, duration, fps, dovi.as_ref(), &r, &tx);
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

fn tail(err: &str) -> String {
    let lines: Vec<&str> = err.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    lines.join("\n")
}

/// Ime procesa ispred glavnog + nit koja skuplja njegov stderr.
type PreErr = Vec<(&'static str, std::thread::JoinHandle<String>)>;

/// ffmpeg (HEVC tok) | dovi_tool → stdout dovi_tool-a ide glavnom ffmpeg-u.
fn start_dovi(d: &DoviPipe, r: &Running) -> Result<(Stdio, PreErr), String> {
    let mut extract = crate::util::encode_priority(&mut Command::new("ffmpeg"))
        .args(&d.extract)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start ffmpeg: {e}"))?;
    let ex_out = extract.stdout.take().ok_or("no stdout")?;
    let ex_err = collect(extract.stderr.take().ok_or("no stderr")?);
    r.pre.lock().unwrap().push(extract);
    let mut convert = match crate::util::encode_priority(&mut Command::new("dovi_tool"))
        .args(&d.convert)
        .stdin(Stdio::from(ex_out))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            for c in r.pre.lock().unwrap().iter_mut() {
                let _ = c.kill();
                let _ = c.wait();
            }
            return Err(format!("Could not start dovi_tool (needed to keep Dolby Vision): {e}"));
        }
    };
    let out = convert.stdout.take().ok_or("no stdout")?;
    let dt_err = collect(convert.stderr.take().ok_or("no stderr")?);
    r.pre.lock().unwrap().push(convert);
    Ok((Stdio::from(out), vec![("ffmpeg (HEVC extract)", ex_err), ("dovi_tool", dt_err)]))
}

fn run(args: &[String], duration: f64, fps: Option<f64>, dovi: Option<&DoviPipe>, r: &Running, tx: &async_channel::Sender<Event>) -> Result<(), String> {
    let (stdin, pre_err) = match dovi {
        Some(d) => start_dovi(d, r)?,
        None => (Stdio::null(), Vec::new()),
    };
    let mut child = crate::util::encode_priority(&mut Command::new("ffmpeg"))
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
                    p.out_time = p.out_time.min(duration);
                    p.fraction = (p.out_time / duration).clamp(0.0, 1.0);
                }
                let _ = tx.send_blocking(Event::Progress(p.clone()));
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
    match status {
        Some(Ok(s)) if s.success() => {
            // Glavni ffmpeg je uspeo, ali tok videa je možda prekinut ranije.
            for ((name, err), st) in pre_err.iter().zip(&pre_status) {
                if !st.as_ref().is_ok_and(|s| s.success()) {
                    let t = tail(err);
                    return Err(if t.is_empty() { format!("{name} failed — the video would be incomplete") } else { format!("{name}: {t}") });
                }
            }
            Ok(())
        }
        Some(Ok(s)) => {
            let t = tail(&err);
            Err(if t.is_empty() { format!("ffmpeg exited with {s}") } else { t })
        }
        Some(Err(e)) => Err(e.to_string()),
        None => Err("ffmpeg did not start".into()),
    }
}
