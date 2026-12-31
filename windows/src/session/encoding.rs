//! Petlja reda: poslovi se enkodiraju jedan po jedan. Pre enkoda se sačeka ili uradi ono
//! što nedostaje (ffprobe, crop, interlace, šum). Izlaz se piše u `.part` i preimenuje
//! posle uspeha; Stop i greška brišu `.part`.
//!
//! Pauza zaustavlja proces ffmpeg-a (`run::Running::pause`). Brzina i ETA se računaju iz
//! poslednjih 30 s rada, jer je ffmpeg-ov prosek od početka pogrešan posle pauze.

use super::{Session, SessionEvent};
use crate::job::{EncodeState, ItemState, JobId};
use gpui_kit::*;
use recast_core::{
    encode::{plan, run},
    queue::settings::Crop,
    report,
    util::{format_duration, format_size},
};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(250);

enum Outcome {
    Done,
    Failed,
    Stopped,
}

/// Prekid pre kraja: greška sa porukom ili Stop.
enum Halt {
    Failed(String),
    Stopped,
}

type Step<T> = Result<T, Halt>;

fn failed(message: impl Into<String>) -> Halt {
    Halt::Failed(message.into())
}

/// Posao je uklonjen ili je prozor zatvoren
fn gone<E>(_: E) -> Halt {
    Halt::Stopped
}

impl Session {
    pub fn is_encoding(&self) -> bool {
        self.encoding
    }

    pub fn is_paused(&self) -> bool {
        self.running.as_ref().is_some_and(|r| r.is_paused())
    }

    /// ffmpeg radi, pa Pause ima šta da zaustavi.
    pub fn can_pause(&self) -> bool {
        self.running.is_some()
    }

    /// Red enkodira i nije pauziran: probni enkodi čekaju.
    pub fn encoder_busy(&self) -> bool {
        self.encoding && !self.is_paused()
    }

    pub fn has_waiting(&self) -> bool {
        self.queue().any(|j| j.encode.is_waiting())
    }

    pub fn start_queue(&mut self, cx: &mut Context<Self>) {
        if self.has_waiting() {
            self.run_queue(None, cx);
        }
    }

    /// Red stoji → enkodira se samo ovaj posao; red radi → ide odmah iza trenutnog.
    /// Završen ili neuspeo posao se radi ponovo (novo ime izlaza, stari fajl ostaje).
    pub fn encode_one(&mut self, id: JobId, cx: &mut Context<Self>) {
        let Some(job) = self.jobs.get_mut(&id).filter(|j| !j.encode.is_active()) else { return };
        if matches!(job.encode, EncodeState::Done | EncodeState::Failed) {
            job.reset_encode();
        }
        let title = job.title.clone();
        if !self.encoding {
            self.run_queue(Some(id), cx);
            return;
        }
        self.queue.retain(|q| *q != id);
        let current = self.queue.iter().position(|q| self.jobs[q].encode.is_active());
        self.queue.insert(current.map_or(0, |c| c + 1), id);
        self.toast(format!("Encoded next: {title}"), cx);
        cx.notify();
    }

    fn run_queue(&mut self, only: Option<JobId>, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.encoding, true) {
            return;
        }
        self.stop_requested = false;
        crate::shell::keep_awake(true);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (mut done, mut bad) = (0, 0);
            loop {
                let next = this.read_with(cx, |this, _| {
                    if this.stop_requested {
                        return None;
                    }
                    this.queue().filter(|j| only.is_none_or(|o| o == j.id)).find(|j| j.encode.is_waiting()).map(|j| j.id)
                });
                let Ok(Some(id)) = next else { break };
                match Self::encode_job(&this, id, cx).await {
                    Outcome::Done => done += 1,
                    Outcome::Failed => bad += 1,
                    Outcome::Stopped => break,
                }
            }
            this.update(cx, |this, cx| this.finish_queue(done, bad, cx)).ok();
        })
        .detach();
    }

    fn finish_queue(&mut self, done: usize, bad: usize, cx: &mut Context<Self>) {
        self.encoding = false;
        crate::shell::keep_awake(false);
        self.run_deferred_estimate(cx);
        cx.notify();
        if done + bad > 0 {
            let title = if self.stop_requested { "Queue stopped" } else { "Queue finished" };
            let text = match bad {
                0 => format!("{} encoded", report::output::plural(done, "video")),
                _ => format!("{done} encoded, {bad} failed"),
            };
            cx.emit(SessionEvent::QueueFinished(title.into(), text));
        }
    }

    pub fn stop_queue(&mut self, cx: &mut Context<Self>) {
        self.stop_requested = true;
        if let Some(r) = &self.running {
            r.cancel();
        }
        cx.notify();
    }

    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.running.clone() else { return };
        let pausing = !r.is_paused();
        if !(if pausing { r.pause() } else { r.resume() }) {
            let what = if pausing { "pause" } else { "resume" };
            cx.emit(SessionEvent::Error(format!("Could not {what} ffmpeg")));
            return;
        }
        if pausing {
            self.paused_at = Some(Instant::now());
        } else {
            self.count_pause();
            self.resume_generation += 1;
        }
        crate::shell::keep_awake(!pausing);
        if let Some(job) = self.jobs.values_mut().find(|j| j.encode == EncodeState::Encoding) {
            let percent = job.progress * 100.0;
            job.encode_text = if pausing { format!("Paused · {percent:.1}% done") } else { format!("Resuming · {percent:.1}%") };
        }
        if pausing {
            self.run_deferred_estimate(cx);
        }
        cx.notify();
    }

    fn count_pause(&mut self) {
        if let Some(t) = self.paused_at.take() {
            self.paused_total += t.elapsed();
        }
    }

    // ── Jedan posao ──────────────────────────────────────────────────────────

    fn set_encode(&mut self, id: JobId, state: EncodeState, text: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(job) = self.jobs.get_mut(&id) {
            job.encode = state;
            job.encode_text = text.into();
        }
        cx.notify();
    }

    async fn encode_job(this: &WeakEntity<Self>, id: JobId, cx: &mut AsyncApp) -> Outcome {
        let started = Instant::now();
        let result = match Self::prepare(this, id, cx).await {
            Ok(p) => Self::encode(this, id, &p, started, cx).await,
            Err(halt) => Err(halt),
        };
        let (outcome, state, text) = match result {
            Ok(text) => (Outcome::Done, EncodeState::Done, text),
            Err(Halt::Stopped) => (Outcome::Stopped, EncodeState::Stopped, "Stopped — starts over next time".to_string()),
            Err(Halt::Failed(e)) => (Outcome::Failed, EncodeState::Failed, format!("Failed: {e}")),
        };
        this.update(cx, |this, cx| {
            if let Some(job) = this.jobs.get_mut(&id) {
                job.progress = if state == EncodeState::Done { 1.0 } else { 0.0 };
                if state != EncodeState::Done {
                    job.output = None;
                }
                job.refresh();
            }
            this.set_encode(id, state, text, cx);
        })
        .ok();
        outcome
    }

    /// Čekaj dok `busy` važi, uz tekst stanja; Stop prekida čekanje.
    async fn wait_while(
        this: &WeakEntity<Self>,
        id: JobId,
        cx: &mut AsyncApp,
        busy: impl Fn(&crate::job::Job) -> Option<&'static str>,
    ) -> Step<()> {
        loop {
            let text = this
                .update(cx, |this, cx| {
                    if this.stop_requested {
                        return Err(Halt::Stopped);
                    }
                    let job = this.jobs.get(&id).ok_or(Halt::Stopped)?;
                    let text = busy(job);
                    if let Some(t) = text.filter(|t| job.encode_text != *t) {
                        this.set_encode(id, EncodeState::Analyzing, t, cx);
                    }
                    Ok(text)
                })
                .map_err(gone)??;
            if text.is_none() {
                return Ok(());
            }
            cx.background_executor().timer(POLL).await;
        }
    }

    /// Sve što enkod traži: ffprobe, crop, analiza; pa ffmpeg komanda.
    async fn prepare(this: &WeakEntity<Self>, id: JobId, cx: &mut AsyncApp) -> Step<plan::EncodePlan> {
        this.update(cx, |this, cx| {
            this.paused_at = None;
            this.paused_total = Duration::ZERO;
            this.ensure_probing(cx);
        })
        .map_err(gone)?;
        Self::wait_while(this, id, cx, |j| {
            matches!(j.state, ItemState::Pending | ItemState::Probing).then_some("Waiting for ffprobe…")
        })
        .await?;
        let detect = this
            .read_with(cx, |this, _| {
                let job = this.job(id).ok_or(Halt::Stopped)?;
                if job.info.is_none() {
                    return Err(failed("The file could not be read"));
                }
                Ok(job.settings.crop == Crop::Detect)
            })
            .map_err(gone)??;

        // Video poslat u red bez otvaranja: crop još nije poznat
        if detect {
            const TEXT: &str = "Detecting black bars…";
            Self::wait_while(this, id, cx, |j| j.frames_busy.then_some(TEXT)).await?;
            this.update(cx, |this, cx| this.set_encode(id, EncodeState::Analyzing, TEXT, cx)).map_err(gone)?;
            Self::extract_frames(this, id, cx).await;
            this.update(cx, |this, _| {
                if let Some(j) = this.jobs.get_mut(&id) {
                    j.freeze();
                }
            })
            .map_err(gone)?;
        }
        // Analiza istog posla u toku se sačeka (probni enkod bi se otimao o CPU, a puna
        // analiza menja CRF)
        Self::wait_while(this, id, cx, |j| {
            if j.quality_run.is_some() {
                Some("Waiting for the full analysis…")
            } else {
                (!j.stage.is_empty()).then_some("Waiting for the analysis…")
            }
        })
        .await?;
        let measured = this
            .read_with(cx, |this, _| this.job(id).and_then(|j| j.analysis.as_ref()).is_some_and(|a| a.has_light()))
            .map_err(gone)?;
        if !measured {
            const TEXT: &str = "Checking interlacing and measuring noise…";
            this.update(cx, |this, cx| this.set_encode(id, EncodeState::Analyzing, TEXT, cx)).map_err(gone)?;
            Self::light_analysis(this, id, false, cx).await;
        }
        Self::wait_while(this, id, cx, |_| None).await?;

        let plan = this
            .update(cx, |this, _| {
                let job = this.jobs.get_mut(&id).ok_or(Halt::Stopped)?;
                job.take_detected();
                let info = job.info.clone().ok_or(Halt::Stopped)?;
                plan::build(&info, &job.settings, plan::output_path(&info, &job.settings)).map_err(failed)
            })
            .map_err(gone)??;
        if let Some(dir) = plan.output.parent() {
            std::fs::create_dir_all(dir).map_err(|e| failed(format!("Could not create {}: {e}", dir.display())))?;
        }
        if let Some(f) = &plan.chapters_file {
            f.path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&f.path, &f.content))
                .map_err(|e| failed(format!("Could not write the chapters: {e}")))?;
        }
        Ok(plan)
    }

    /// ffmpeg od početka do kraja; vraća tekst „Done · …“.
    async fn encode(this: &WeakEntity<Self>, id: JobId, p: &plan::EncodePlan, started: Instant, cx: &mut AsyncApp) -> Step<String> {
        let (running, rx) = run::start(p.args.clone(), p.duration, p.fps, p.dovi.clone(), p.mux.clone().zip(p.video_tmp.clone()));
        let encode_started = Instant::now();
        let entered = this.update(cx, |this, cx| {
            if let Some(job) = this.jobs.get_mut(&id) {
                job.output = Some(p.output.clone());
                job.progress = 0.0;
                job.refresh();
            }
            this.set_encode(id, EncodeState::Encoding, format!("Starting · {} · {}", p.video, p.audio), cx);
            this.running = Some(running.clone());
        });
        if entered.is_err() {
            running.cancel();
        }

        let mut result = Err("ffmpeg stopped unexpectedly".to_string());
        let mut meter = Meter::default();
        while let Ok(event) = rx.recv().await {
            match event {
                run::Event::Progress(pr) => {
                    this.update(cx, |this, cx| {
                        if this.is_paused() {
                            return;
                        }
                        let text = meter.text(&pr, p.duration, this.resume_generation);
                        if let Some(job) = this.jobs.get_mut(&id) {
                            job.progress = pr.fraction;
                        }
                        this.set_encode(id, EncodeState::Encoding, text, cx);
                    })
                    .ok();
                }
                run::Event::Finished(r) => {
                    result = r;
                    break;
                }
            }
        }
        let (stopped, paused) = this
            .update(cx, |this, cx| {
                this.running = None;
                this.count_pause();
                cx.notify();
                (this.stop_requested, this.paused_total)
            })
            .unwrap_or((true, Duration::ZERO));

        if let Err(e) = result {
            let _ = std::fs::remove_file(&p.part);
            return Err(if stopped { Halt::Stopped } else { failed(e) });
        }
        std::fs::rename(&p.part, &p.output).map_err(|e| failed(format!("Could not rename the output: {e}")))?;
        let size = std::fs::metadata(&p.output).map_or(0, |m| m.len());
        let secs = encode_started.elapsed().saturating_sub(paused).as_secs_f64();
        let source = this
            .read_with(cx, |this, _| {
                this.learn_speed(id, p.duration, meter.last_frame, secs);
                this.job(id).and_then(|j| j.info.as_ref()).and_then(|i| i.size)
            })
            .ok()
            .flatten();
        let saved = source
            .filter(|s| *s > 0)
            .map(|s| format!(" ({:+.0}%)", (size as f64 / s as f64 - 1.0) * 100.0).replace('-', "−"))
            .unwrap_or_default();
        let time = format_duration(started.elapsed().saturating_sub(paused).as_secs_f64());
        Ok(format!("Done · {}{saved} in {time}", format_size(size)))
    }

    /// Prava brzina prema probnom enkodu iste grupe (enkoder · preset · rezolucija) →
    /// tačnija procena vremena sledećih enkoda. Kratki izvori se ne uče.
    fn learn_speed(&self, id: JobId, duration: f64, frames: u64, secs: f64) {
        if duration < recast_core::speed::MIN_SOURCE_SECS || frames == 0 || secs <= 0.0 {
            return;
        }
        let Some(job) = self.job(id) else { return };
        let Some(r) = job.info.as_ref().and_then(|i| plan::resolve(i, &job.settings)) else { return };
        let bucket = recast_core::speed::bucket(r.video.encoder, r.video.preset, r.video.tier_height());
        let estimate = job
            .analysis
            .as_ref()
            .and_then(|a| a.estimate.as_ref())
            .filter(|e| e.key == plan::video_key(&r.video) || e.speed_bucket == bucket);
        if let Some(e) = estimate {
            recast_core::speed::learn(&bucket, frames as f64 / secs, e.fps);
        }
    }
}

/// Brzina enkoda iz poslednjih 30 s rada (posle Resume iznova).
#[derive(Default)]
struct Meter {
    window: VecDeque<(Instant, f64, u64)>,
    generation: u32,
    last_frame: u64,
}

impl Meter {
    /// „57.1% · 72.9 fps · 2.54× · 0:03 left · 4.5 MB“
    fn text(&mut self, pr: &run::Progress, duration: f64, generation: u32) -> String {
        if self.generation != generation {
            self.generation = generation;
            self.window.clear();
        }
        let now = Instant::now();
        self.last_frame = self.last_frame.max(pr.frame);
        self.window.push_back((now, pr.out_time, pr.frame));
        while self.window.len() > 2 && now - self.window[0].0 > Duration::from_secs(30) {
            self.window.pop_front();
        }
        let first = self.window[0];
        let secs = (now - first.0).as_secs_f64();
        // Prvih 5 s: fps od ffmpeg-a, bez brzine i ETA
        let (speed, fps) = if secs >= 5.0 {
            ((pr.out_time - first.1) / secs, pr.frame.saturating_sub(first.2) as f64 / secs)
        } else {
            (0.0, pr.fps)
        };
        let mut parts = vec![format!("{:.1}%", pr.fraction * 100.0)];
        if fps > 0.0 {
            parts.push(format!("{fps:.1} fps"));
        }
        if pr.muxing {
            parts.push("adding audio and subtitles".into());
        } else if speed > 0.0 {
            parts.push(format!("{speed:.2}×"));
            parts.push(format!("{} left", format_duration((duration - pr.out_time).max(0.0) / speed)));
        }
        if pr.size > 0 {
            parts.push(format_size(pr.size));
        }
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    // Ne `super::*`: GPUI Kit izvozi svoj `test` makro
    use super::{Meter, run};
    use std::time::Duration;

    #[test]
    fn progress_text() {
        let mut m = Meter::default();
        let pr = run::Progress { fraction: 0.571, out_time: 60.0, fps: 72.9, size: 4_500_000, frame: 1440, muxing: false };
        // Bez merenja od 5 s nema brzine ni ETA
        assert_eq!(m.text(&pr, 105.0, 0), "57.1% · 72.9 fps · 4.5 MB");
        m.window[0].0 -= Duration::from_secs(10);
        let later = run::Progress { out_time: 80.0, frame: 1920, ..pr.clone() };
        let text = m.text(&later, 105.0, 0);
        assert!(text.contains("48.0 fps") && text.contains("2.00×") && text.contains("0:13 left"), "{text}");
        let mux = m.text(&run::Progress { muxing: true, ..later }, 105.0, 1);
        assert!(mux.contains("adding audio and subtitles") && !mux.contains("left"), "{mux}");
        assert_eq!(m.last_frame, 1920);
    }
}
