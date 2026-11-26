//! Pokretanje ffmpeg-a u posebnoj niti. Napredak (`-progress pipe:1`) i kraj stižu
//! UI niti preko `async_channel`; prekid ubija proces (`Running::cancel`).

use std::{
    io::{BufRead, BufReader, Read},
    process::{Child, Command, Stdio},
    sync::{Arc, Mutex},
};

#[derive(Debug, Clone, Default)]
pub struct Progress {
    /// 0.0–1.0 po trajanju izvora.
    pub fraction: f64,
    pub out_time: f64,
    pub fps: f64,
    pub speed: f64,
    /// Bajtova upisano do sada.
    pub size: u64,
}

impl Progress {
    /// Preostalo vreme u sekundama (iz brzine u odnosu na realno vreme).
    pub fn eta(&self, duration: f64) -> Option<f64> {
        (self.speed > 0.0).then(|| (duration - self.out_time).max(0.0) / self.speed)
    }
}

#[derive(Debug)]
pub enum Event {
    Progress(Progress),
    /// Kraj: Ok ili poruka greške (poslednje linije ffmpeg stderr-a).
    Finished(Result<(), String>),
}

/// Proces koji radi; `cancel` ga ubija (UI nit).
#[derive(Clone, Debug)]
pub struct Running {
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<Mutex<bool>>,
}

impl Running {
    pub fn cancel(&self) {
        *self.cancelled.lock().unwrap() = true;
        if let Some(c) = self.child.lock().unwrap().as_mut() {
            let _ = c.kill();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        *self.cancelled.lock().unwrap()
    }
}

pub fn start(args: Vec<String>, duration: f64) -> (Running, async_channel::Receiver<Event>) {
    let (tx, rx) = async_channel::unbounded();
    let running = Running { child: Arc::new(Mutex::new(None)), cancelled: Arc::new(Mutex::new(false)) };
    let r = running.clone();
    std::thread::spawn(move || {
        let result = run(&args, duration, &r, &tx);
        let _ = tx.send_blocking(Event::Finished(result));
    });
    (running, rx)
}

fn run(args: &[String], duration: f64, r: &Running, tx: &async_channel::Sender<Event>) -> Result<(), String> {
    let mut child = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start ffmpeg: {e}"))?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let mut stderr = child.stderr.take().ok_or("no stderr")?;
    *r.child.lock().unwrap() = Some(child);
    if r.is_cancelled() {
        r.cancel();
    }

    // stderr u posebnoj niti, da pun pipe ne zaustavi ffmpeg.
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });

    let mut p = Progress::default();
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Some((key, value)) = line.split_once('=') else { continue };
        match key {
            "out_time_us" | "out_time_ms" => {
                // Oba su u mikrosekundama (out_time_ms je istorijski pogrešno imenovan).
                if let Ok(us) = value.trim().parse::<i64>() {
                    p.out_time = us.max(0) as f64 / 1e6;
                    p.fraction = if duration > 0.0 { (p.out_time / duration).clamp(0.0, 1.0) } else { 0.0 };
                }
            }
            "fps" => p.fps = value.trim().parse().unwrap_or(p.fps),
            "speed" => p.speed = value.trim().trim_end_matches('x').parse().unwrap_or(p.speed),
            "total_size" => p.size = value.trim().parse().unwrap_or(p.size),
            "progress" => {
                let _ = tx.send_blocking(Event::Progress(p.clone()));
            }
            _ => {}
        }
    }

    let status = r.child.lock().unwrap().as_mut().map(|c| c.wait());
    let err = err_thread.join().unwrap_or_default();
    if r.is_cancelled() {
        return Err("Cancelled".into());
    }
    match status {
        Some(Ok(s)) if s.success() => Ok(()),
        Some(Ok(s)) => {
            let tail: Vec<&str> = err.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
            Err(if tail.is_empty() { format!("ffmpeg exited with {s}") } else { tail.join("\n") })
        }
        Some(Err(e)) => Err(e.to_string()),
        None => Err("ffmpeg did not start".into()),
    }
}
