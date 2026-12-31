//! Merenja izvora za posao (sama merenja su u `recast_core::media`):
//!
//! - kadrovi + crop — čim se video prikaže (keš na disku)
//! - **brza** analiza — posle kadrova: interlace i šum paralelno, pa probni enkod
//!   (procena veličine i vremena)
//! - **puna** — Full Analysis: CRF pretraga do ciljnog VMAF-a
//!
//! Probni enkodi čekaju dok red enkodira: otimali bi CPU, a izmerena brzina ne bi važila.

use super::Session;
use crate::job::{ItemState, JobId, QualityRun};
use gpui_kit::*;
use recast_core::{
    encode::{plan, rules},
    media::{
        analysis::{self, Analysis, Cancel, QualityEvent},
        frames::FramePlan,
    },
    util::on_thread,
};
use std::sync::Arc;
use std::time::Duration;

const CHECKING: &str = "Checking interlacing and measuring noise…";
const TEST_ENCODE: &str = "Test encode for size and speed";

impl Session {
    // ── Kadrovi ──────────────────────────────────────────────────────────────

    /// Kadrovi i crop prikazanog videa, pa brza analiza.
    pub(super) fn ensure_frames(&mut self, id: JobId, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            Self::extract_frames(&this, id, cx).await;
            Self::light_analysis(&this, id, true, cx).await;
        })
        .detach();
    }

    /// 12 kadrova sa cropdetect-om, po 4 paralelno; delimični rezultati se odmah vide.
    pub(super) async fn extract_frames(this: &WeakEntity<Self>, id: JobId, cx: &mut AsyncApp) {
        let info = this.update(cx, |this, cx| {
            let job = this.jobs.get_mut(&id)?;
            if job.state != ItemState::Ready || job.frames_busy || job.frames_complete() {
                return None;
            }
            job.frames_busy = true;
            cx.notify();
            job.info.clone()
        });
        let Ok(Some(info)) = info else { return };

        // HDR pregled zavisi od zscale-a, dakle od provere sistema
        let zscale = loop {
            match this.read_with(cx, |this, _| this.system.as_ref().map(|s| s.zscale)) {
                Ok(Some(zscale)) => break zscale,
                Ok(None) => cx.background_executor().timer(Duration::from_millis(50)).await,
                Err(_) => return,
            }
        };
        let finish = |frames: Option<recast_core::media::frames::FrameAnalysis>, cx: &mut AsyncApp| {
            this.update(cx, |this, cx| {
                let Some(job) = this.jobs.get_mut(&id) else { return };
                if let Some(f) = frames {
                    job.frames = Some(Arc::new(f));
                }
                job.frames_busy = false;
                job.refresh();
                cx.notify();
            })
            .ok();
        };
        let Some(plan) = FramePlan::new(&info, zscale) else { return finish(None, cx) };
        let p = plan.clone();
        if let Ok(Some(cached)) = on_thread(move || p.load_cached()).await {
            return finish(Some(cached), cx);
        }

        let mut found = plan.empty_analysis();
        let indices: Vec<usize> = (0..plan.times.len()).collect();
        for batch in indices.chunks(4) {
            let running: Vec<_> = batch
                .iter()
                .map(|&i| {
                    let p = plan.clone();
                    on_thread(move || p.extract(i))
                })
                .collect();
            for sample in running {
                match sample.await {
                    Ok(Ok(s)) => found.samples.push(s),
                    Ok(Err(e)) => found.errors.push(e),
                    Err(()) => found.errors.push("ffmpeg thread was interrupted".into()),
                }
            }
            let partial = Arc::new(found.clone());
            let alive = this.update(cx, |this, cx| {
                let Some(job) = this.jobs.get_mut(&id) else { return false };
                job.frames = Some(partial);
                cx.notify();
                true
            });
            // Video je u međuvremenu uklonjen
            if !alive.unwrap_or(false) {
                return;
            }
        }
        if found.errors.is_empty() {
            let (p, a) = (plan, found.clone());
            let _ = on_thread(move || p.save(&a)).await;
        }
        finish(Some(found), cx);
    }

    // ── Brza analiza ─────────────────────────────────────────────────────────

    fn update_analysis(&mut self, id: JobId, change: impl FnOnce(&mut Analysis)) {
        let Some(job) = self.jobs.get_mut(&id) else { return };
        let mut a = job.analysis.clone().unwrap_or_default();
        change(&mut a);
        analysis::save(&job.path, &a);
        job.analysis = Some(a);
        job.refresh();
    }

    fn set_stage(&mut self, id: JobId, stage: &str, cx: &mut Context<Self>) {
        if let Some(job) = self.jobs.get_mut(&id) {
            job.stage = stage.to_string();
        }
        cx.notify();
    }

    /// Ne radi ništa ako je u toku ili gotova.
    pub(super) async fn light_analysis(this: &WeakEntity<Self>, id: JobId, with_estimate: bool, cx: &mut AsyncApp) {
        // Stanje se postavlja PRE čekanja na keš: inače bi enkod istog posla iz reda u tom
        // prozoru pokrenuo istu analizu paralelno
        let start = this.update(cx, |this, cx| {
            let job = this.jobs.get_mut(&id)?;
            if job.state != ItemState::Ready || !job.stage.is_empty() {
                return None;
            }
            let cached = job.analysis.is_some();
            if !cached {
                job.stage = "Reading the analysis cache…".into();
                cx.notify();
            }
            Some((job.info.clone()?, job.path.clone(), cached))
        });
        let Ok(Some((info, path, cached))) = start else { return };
        if !cached {
            let found = on_thread(move || analysis::load(&path)).await.ok().flatten();
            this.update(cx, |this, cx| {
                if let Some(job) = this.jobs.get_mut(&id) {
                    job.analysis = Some(found.unwrap_or_default());
                    job.refresh();
                }
                this.set_stage(id, "", cx);
            })
            .ok();
        }

        let measure = this.update(cx, |this, cx| {
            let need = this.jobs.get(&id).is_some_and(|j| !j.analysis.as_ref().is_some_and(|a| a.has_light()));
            if need {
                this.set_stage(id, CHECKING, cx);
            }
            need
        });
        if measure.unwrap_or(false) {
            let (i1, i2) = (info.clone(), info.clone());
            let interlace = on_thread(move || analysis::detect_interlace(&i1));
            let noise = on_thread(move || analysis::measure_noise(&i2));
            let (interlace, noise) = (interlace.await, noise.await);
            this.update(cx, |this, cx| {
                this.update_analysis(id, |a| {
                    a.errors.clear();
                    match interlace.unwrap_or_else(|()| Err("thread was interrupted".into())) {
                        Ok(r) => a.interlace = Some(r),
                        Err(e) => a.errors.push(format!("Interlace: {e}")),
                    }
                    match noise.unwrap_or_else(|()| Err("thread was interrupted".into())) {
                        Ok(r) => a.noise = Some(r),
                        Err(e) => a.errors.push(format!("Noise: {e}")),
                    }
                });
                this.work_measured(id);
                this.set_stage(id, "", cx);
            })
            .ok();
        }

        if with_estimate && this.read_with(cx, |this, _| this.needs_estimate(id)).unwrap_or(false) {
            Self::run_estimate(this, id, cx).await;
        }
    }

    /// Nova merenja menjaju predlog posla u centru.
    fn work_measured(&mut self, id: JobId) {
        if self.work == Some(id) {
            if let Some(job) = self.jobs.get_mut(&id) {
                job.take_detected();
            }
        }
    }

    /// Probni enkod tek kad je crop poznat. Ponavlja se i kad je procena iz keša rađena
    /// drugim enkoderom / presetom; ostale izmene čekaju Re-estimate.
    fn needs_estimate(&self, id: JobId) -> bool {
        let Some(job) = self.job(id) else { return false };
        let Some(info) = job.info.as_ref().filter(|_| job.frames_complete() && !self.encoder_busy()) else { return false };
        let bucket = plan::resolve(info, &job.current_settings())
            .map(|r| recast_core::speed::bucket(r.video.encoder, r.video.preset, r.video.tier_height()));
        job.analysis
            .as_ref()
            .is_some_and(|a| a.estimate.as_ref().is_none_or(|e| Some(&e.speed_bucket) != bucket.as_ref()))
    }

    // ── Probni enkod ─────────────────────────────────────────────────────────

    async fn run_estimate(this: &WeakEntity<Self>, id: JobId, cx: &mut AsyncApp) {
        let stop = Cancel::default();
        let start = this.update(cx, |this, cx| {
            let job = this.jobs.get(&id).filter(|j| j.stage.is_empty())?;
            let info = job.info.clone()?;
            let r = plan::resolve(&info, &job.current_settings())?;
            this.estimate_stop = Some((id, stop.clone()));
            this.set_stage(id, &format!("{TEST_ENCODE}…"), cx);
            Some((info, plan::video_job(&r.video), plan::video_summary(&r.video)))
        });
        let Ok(Some((info, job, summary))) = start else { return };

        // Napredak „clip N of M“ iz radne niti
        let (tx, rx) = async_channel::unbounded::<(usize, usize)>();
        let progress = {
            let (this, stop) = (this.clone(), stop.clone());
            cx.spawn(async move |cx| {
                while let Ok((done, total)) = rx.recv().await {
                    let clip = done + 1;
                    let text = if stop.is_cancelled() {
                        format!("{TEST_ENCODE}: stopping after clip {clip} of {total}…")
                    } else {
                        format!("{TEST_ENCODE}: clip {clip} of {total}…")
                    };
                    let _ = this.update(cx, |this, cx| {
                        if this.job(id).is_some_and(|j| j.stage.starts_with(TEST_ENCODE)) {
                            this.set_stage(id, &text, cx);
                        }
                    });
                }
            })
        };
        let thread_stop = stop.clone();
        let result = on_thread(move || {
            analysis::estimate(&info, &job, &Cancel::default(), &thread_stop, &|done, total| {
                let _ = tx.send_blocking((done, total));
            })
        })
        .await;
        progress.await;
        this.update(cx, |this, cx| {
            this.estimate_stop = None;
            if stop.is_cancelled() && matches!(result, Ok(Ok(_))) && this.jobs.contains_key(&id) {
                this.toast("Test encode stopped — the estimate is from the clips encoded so far", cx);
            }
            this.update_analysis(id, |a| match result.unwrap_or_else(|()| Err("thread was interrupted".into())) {
                Ok(e) => a.estimate = Some(analysis::Estimate { summary, ..e }),
                Err(e) => a.errors.push(format!("Test encode: {e}")),
            });
            this.set_stage(id, "", cx);
        })
        .ok();
    }

    /// Blagi prekid: isečak u toku se završi, procena je iz urađenih.
    pub fn stop_estimate(&mut self, cx: &mut Context<Self>) {
        let Some((id, stop)) = self.estimate_stop.clone() else { return };
        stop.cancel();
        let clip = self.job(id).and_then(|j| j.stage.strip_prefix(&format!("{TEST_ENCODE}: clip ")).map(str::to_string));
        if let Some(rest) = clip {
            self.set_stage(id, &format!("{TEST_ENCODE}: stopping after clip {rest}"), cx);
        }
    }

    pub fn re_estimate(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.work.filter(|_| !self.encoder_busy()) else { return };
        cx.spawn(async move |this, cx| Self::run_estimate(&this, id, cx).await).detach();
    }

    /// Red je stao ili je pauziran: probni enkod posla u centru koji je čekao.
    pub(super) fn run_deferred_estimate(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.work().filter(|j| !j.encode.is_active() && j.frames_complete()).map(|j| j.id) else { return };
        cx.spawn(async move |this, cx| Self::light_analysis(&this, id, true, cx).await).detach();
    }

    // ── Puna analiza ─────────────────────────────────────────────────────────

    /// Zašto Full Analysis sada ne može (`None` = može).
    pub fn full_analysis_blocked(&self) -> bool {
        let Some(job) = self.work() else { return true };
        let hdr = job.info.as_ref().and_then(|i| i.primary_video().map(rules::is_hdr)).unwrap_or(false);
        let vmaf = self.system.as_ref().is_none_or(|s| s.libvmaf);
        !job.frames_complete() || job.quality_run.is_some() || !vmaf || hdr || self.encoder_busy()
    }

    /// CRF pretraga (test enkodi + VMAF) za posao u centru.
    pub fn full_analysis(&mut self, cx: &mut Context<Self>) {
        if self.full_analysis_blocked() {
            return;
        }
        let Some(id) = self.work else { return };
        let Some(info) = self.jobs[&id].info.clone() else { return };
        let Some(r) = plan::resolve(&info, &self.jobs[&id].current_settings()) else { return };
        let job = plan::video_job(&r.video);
        let search = analysis::QualitySearch {
            encoder: r.video.encoder,
            preset: r.video.preset,
            start_crf: r.video.crf,
            target: rules::target_vmaf(),
        };
        let run = QualityRun { text: "Starting…".into(), ..QualityRun::default() };
        let cancel = run.cancel.clone();
        if let Some(j) = self.jobs.get_mut(&id) {
            j.quality_run = Some(run);
        }
        cx.notify();

        let (tx, rx) = async_channel::unbounded::<QualityEvent>();
        let result = on_thread(move || {
            analysis::find_quality(&info, &job, search, &cancel, &|e| {
                let _ = tx.send_blocking(e);
            })
        });
        cx.spawn(async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                this.update(cx, |this, cx| {
                    let Some(run) = this.jobs.get_mut(&id).and_then(|j| j.quality_run.as_mut()) else { return };
                    match event {
                        QualityEvent::Step(text, fraction) => {
                            run.text = text;
                            run.fraction = fraction;
                        }
                        QualityEvent::Measured(crf, vmaf) => run.measured.push((crf, vmaf)),
                    }
                    cx.notify();
                })
                .ok();
            }
            let result = result.await.unwrap_or_else(|()| Err("thread was interrupted".into()));
            let found = this.update(cx, |this, cx| {
                let Some(job) = this.jobs.get_mut(&id) else { return false };
                job.quality_run = None;
                cx.notify();
                match result {
                    Ok(q) => {
                        let text = format!(
                            "Full analysis: {} {} gives VMAF {:.1} (target {})",
                            q.encoder.quality_name(),
                            q.crf,
                            q.vmaf,
                            recast_core::util::vmaf_label(q.target)
                        );
                        this.toast(text, cx);
                        // Nov CRF → stara procena ne važi
                        this.update_analysis(id, |a| {
                            a.quality = Some(q);
                            a.estimate = None;
                        });
                        this.work_measured(id);
                        true
                    }
                    Err(e) if e == "Cancelled" => {
                        this.toast("Full analysis cancelled", cx);
                        false
                    }
                    Err(e) => {
                        cx.emit(super::SessionEvent::Error(format!("Full analysis failed: {}", e.lines().last().unwrap_or(&e))));
                        false
                    }
                }
            });
            if found.unwrap_or(false) {
                Self::light_analysis(&this, id, true, cx).await;
            }
        })
        .detach();
    }

    pub fn cancel_analysis(&mut self) {
        if let Some(run) = self.work().and_then(|j| j.quality_run.as_ref()) {
            run.cancel.cancel();
        }
    }
}
