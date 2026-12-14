//! Analiza izvora u prozoru (merenja su u `media::analysis`):
//!
//! - **Brza** — sama kreće kad se posao prikaže, posle kadrova i crop-a: interlace +
//!   šum (paralelno), pa probni enkod (procena veličine i vremena). Pre enkoda posla
//!   iz brzog puta radi se bez probnog enkoda (`light_analysis(.., false)`).
//! - **Puna** — `win.full-analysis` (dugme u Overview-u): CRF pretraga do VMAF cilja;
//!   `win.cancel-analysis` je prekida. Posle nje procena se računa ponovo (novi CRF).
//!
//! Rezultati idu u `QueueItem.analysis` i keš (`analysis.json`); `JobGroup::
//! current_settings` ih prevodi u `Detected` → Auto vrednosti (`encode::rules`).

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone};

use super::Window;
use crate::{
    encode::{plan, rules},
    media::analysis::{self, Analysis, Cancel, QualityEvent},
    queue::{ItemState, QualityRun, QueueItem},
};

enum QualityMsg {
    Event(QualityEvent),
    Done(Result<analysis::Quality, String>),
}

impl Window {
    /// Izmeni analizu stavke i sačuvaj je (keš pored kadrova).
    fn update_analysis(&self, item: &QueueItem, f: impl FnOnce(&mut Analysis)) {
        let mut a = item.analysis().unwrap_or_default();
        f(&mut a);
        analysis::save(&item.path_buf(), &a);
        item.set_analysis(Some(a));
    }

    /// Brza analiza jedne stavke (ne radi ništa ako je u toku ili je gotova).
    pub(super) async fn light_analysis(&self, item: &QueueItem, with_estimate: bool) {
        if item.state() != ItemState::Ready || !item.analysis_stage().is_empty() {
            return;
        }
        let Some(info) = item.info() else { return };
        if item.analysis().is_none() {
            // Stanje se postavlja PRE čekanja na keš: inače u tom prozoru drugi pozivalac
            // (enkod iz reda za isti posao) prođe proveru iznad i pokrene istu analizu
            // paralelno (duplirana analiza, CLAUDE.md „Otvoreno“ #4).
            item.set_analysis_stage("Reading the analysis cache…");
            let p = item.path_buf();
            let cached = gio::spawn_blocking(move || analysis::load(&p)).await.ok().flatten();
            item.set_analysis(Some(cached.unwrap_or_default()));
            item.set_analysis_stage("");
            self.item_updated(item);
        }

        if !item.analysis().is_some_and(|a| a.has_light()) {
            item.set_analysis_stage("Checking interlacing and measuring noise…");
            self.item_updated(item);
            let (i1, i2) = (info.clone(), info.clone());
            let interlace = crate::util::on_thread(move || analysis::detect_interlace(&i1));
            let noise = crate::util::on_thread(move || analysis::measure_noise(&i2));
            let (interlace, noise) = (interlace.await, noise.await);
            self.update_analysis(item, |a| {
                a.errors.clear();
                match interlace {
                    Ok(Ok(r)) => a.interlace = Some(r),
                    Ok(Err(e)) => a.errors.push(format!("Interlace: {e}")),
                    Err(_) => a.errors.push("Interlace: thread was interrupted".into()),
                }
                match noise {
                    Ok(Ok(r)) => a.noise = Some(r),
                    Ok(Err(e)) => a.errors.push(format!("Noise: {e}")),
                    Err(_) => a.errors.push("Noise: thread was interrupted".into()),
                }
            });
            item.set_analysis_stage("");
            self.refresh_group_settings(item);
            self.item_updated(item);
        }

        // Probni enkod tek kad je crop poznat (utiče na veličinu). Ponavlja se i kad je
        // procena iz keša rađena drugim enkoderom / presetom (npr. Engine Auto sada bira
        // GPU, a keš je od SVT-AV1) — ostale izmene (CRF / QP …) čekaju Re-estimate.
        let bucket = item.info().zip(item.group()).and_then(|(info, g)| plan::resolve(&info, &g.current_settings())).map(|r| {
            crate::speed::bucket(r.video.encoder, r.video.preset, r.video.tier_height())
        });
        // Dok red enkodira, probni enkod čeka (`encoder_busy`, `run_deferred_estimate`).
        if with_estimate
            && !self.encoder_busy()
            && item.frames().is_some_and(|f| f.is_complete())
            && item.analysis().is_some_and(|a| a.estimate.as_ref().is_none_or(|e| Some(&e.speed_bucket) != bucket.as_ref()))
        {
            self.run_estimate(item).await;
        }
    }

    /// Analiza je promenila predlog: zamrznuta podešavanja posla u radu prate je.
    fn refresh_group_settings(&self, item: &QueueItem) {
        if let Some(group) = item.group() {
            if self.work().as_ref() == Some(&group) {
                let detected = group.current_settings().detected;
                group.update_settings(|s| s.detected = detected);
            }
        }
    }

    /// Probni enkod sa trenutnim podešavanjima posla (procena veličine i vremena).
    async fn run_estimate(&self, item: &QueueItem) {
        let (Some(info), Some(group)) = (item.info(), item.group()) else { return };
        let Some(r) = plan::resolve(&info, &group.current_settings()) else { return };
        let job = plan::video_job(&r.video);
        let summary = plan::video_summary(&r.video);
        item.set_analysis_stage("Test encode for size and speed…");
        self.item_updated(item);
        // Napredak (isečak N od M) iz radne niti; Stop u kartici Analysis je blagi prekid.
        let stop = Cancel::default();
        self.imp().estimate_stop.replace(Some((item.clone(), stop.clone())));
        self.update_analysis_actions();
        let (tx, rx) = async_channel::unbounded::<(usize, usize)>();
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            #[strong]
            item,
            #[strong]
            stop,
            async move {
                while let Ok((done, total)) = rx.recv().await {
                    if !item.analysis_stage().starts_with("Test encode") {
                        continue;
                    }
                    item.set_analysis_stage(&if stop.is_cancelled() {
                        format!("Test encode for size and speed: stopping after clip {} of {total}…", done + 1)
                    } else {
                        format!("Test encode for size and speed: clip {} of {total}…", done + 1)
                    });
                    win.item_updated(&item);
                }
            }
        ));
        let thread_stop = stop.clone();
        let result = crate::util::on_thread(move || {
            analysis::estimate(&info, &job, &Cancel::default(), &thread_stop, &|done, total| {
                let _ = tx.send_blocking((done, total));
            })
        })
        .await;
        self.imp().estimate_stop.replace(None);
        if stop.is_cancelled() && matches!(result, Ok(Ok(_))) {
            self.toast("Test encode stopped — the estimate is from the clips encoded so far");
        }
        self.update_analysis(item, |a| match result {
            Ok(Ok(e)) => a.estimate = Some(analysis::Estimate { summary, ..e }),
            Ok(Err(e)) => a.errors.push(format!("Test encode: {e}")),
            Err(_) => a.errors.push("Test encode: thread was interrupted".into()),
        });
        item.set_analysis_stage("");
        self.item_updated(item);
        self.update_analysis_actions();
    }

    /// `win.stop-estimate`: probni enkod staje posle isečka u toku, procena iz urađenih.
    pub(super) fn stop_estimate(&self) {
        let Some((item, stop)) = self.imp().estimate_stop.borrow().clone() else { return };
        stop.cancel();
        let stage = item.analysis_stage();
        if let Some(rest) = stage.strip_prefix("Test encode for size and speed: clip ") {
            item.set_analysis_stage(&format!("Test encode for size and speed: stopping after clip {rest}"));
        }
        self.update_analysis_actions();
        self.item_updated(&item);
    }

    /// Stavka posla u radu koja se analizira (šablon).
    pub(super) fn analysed_item(&self) -> Option<QueueItem> {
        self.work().and_then(|g| g.template())
    }

    /// `win.re-estimate`: podešavanja su promenjena — nova procena.
    pub(super) fn re_estimate(&self) {
        let Some(item) = self.analysed_item() else { return };
        if !item.analysis_stage().is_empty() {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move { win.run_estimate(&item).await }
        ));
    }

    /// `win.full-analysis`: CRF pretraga (test enkodi + VMAF) za posao u radu.
    pub(super) fn full_analysis(&self) {
        let Some(item) = self.analysed_item() else { return };
        let (Some(info), Some(group)) = (item.info(), item.group()) else { return };
        if item.quality_run().is_some() {
            return;
        }
        if self.imp().system.get().is_some_and(|s| !s.libvmaf) {
            self.toast("Full analysis needs ffmpeg with libvmaf");
            return;
        }
        let Some(r) = plan::resolve(&info, &group.current_settings()) else { return };
        let job = plan::video_job(&r.video);
        let (encoder, preset, start) = (r.video.encoder, r.video.preset, r.video.crf);
        let run = QualityRun { text: "Starting…".into(), ..Default::default() };
        let cancel = run.cancel.clone();
        item.set_quality_run(Some(run));
        self.item_updated(&item);

        let (tx, rx) = async_channel::unbounded::<QualityMsg>();
        std::thread::spawn(move || {
            let progress = |e: QualityEvent| {
                let _ = tx.send_blocking(QualityMsg::Event(e));
            };
            let search = analysis::QualitySearch { encoder, preset, start_crf: start, target: rules::target_vmaf() };
            let result = analysis::find_quality(&info, &job, search, &cancel, &progress);
            let _ = tx.send_blocking(QualityMsg::Done(result));
        });

        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                while let Ok(msg) = rx.recv().await {
                    match msg {
                        QualityMsg::Event(e) => {
                            let mut run = item.quality_run().unwrap_or_default();
                            match e {
                                QualityEvent::Step(text, fraction) => {
                                    run.text = text;
                                    run.fraction = fraction;
                                }
                                QualityEvent::Measured(crf, vmaf) => run.measured.push((crf, vmaf)),
                            }
                            item.set_quality_run(Some(run));
                            win.refresh_if_selected(&item);
                        }
                        QualityMsg::Done(result) => {
                            item.set_quality_run(None);
                            match result {
                                Ok(q) => {
                                    win.toast(&format!(
                                        "Full analysis: {} {} reaches VMAF {:.1} (target {})",
                                        q.encoder.quality_name(),
                                        q.crf,
                                        q.vmaf,
                                        crate::util::vmaf_label(q.target)
                                    ));
                                    // Nov CRF → stara procena ne važi.
                                    win.update_analysis(&item, |a| {
                                        a.quality = Some(q);
                                        a.estimate = None;
                                    });
                                    win.refresh_group_settings(&item);
                                    win.item_updated(&item);
                                    win.light_analysis(&item, true).await;
                                }
                                Err(e) if e == "Cancelled" => {
                                    win.toast("Full analysis cancelled");
                                    win.item_updated(&item);
                                }
                                Err(e) => {
                                    win.toast(&format!("Full analysis failed: {}", e.lines().last().unwrap_or(&e)));
                                    win.item_updated(&item);
                                }
                            }
                            break;
                        }
                    }
                }
            }
        ));
    }

    /// `win.cancel-analysis`: prekid pune analize (ffmpeg se ubija).
    pub(super) fn cancel_analysis(&self) {
        if let Some(run) = self.analysed_item().and_then(|i| i.quality_run()) {
            run.cancel.cancel();
        }
    }

    /// Dugmad analize prate stanje posla u radu.
    pub(super) fn update_analysis_actions(&self) {
        let item = self.analysed_item();
        let ready = item.as_ref().is_some_and(|i| i.info().is_some() && i.frames().is_some_and(|f| f.is_complete()));
        let running = item.as_ref().is_some_and(|i| i.quality_run().is_some());
        let idle = item.as_ref().is_some_and(|i| i.analysis_stage().is_empty());
        let vmaf = self.imp().system.get().is_none_or(|s| s.libvmaf);
        // HDR: VMAF ne vidi banding na PQ slici — CRF iz Preferences, bez pretrage.
        let hdr = item.as_ref().and_then(|i| i.info()).and_then(|i| i.primary_video().map(rules::is_hdr)).unwrap_or(false);
        // Probni enkodi čekaju dok red enkodira (ne otimaju CPU, brzina ostaje tačna).
        let free = !self.encoder_busy();
        self.action_set_enabled("win.full-analysis", ready && !running && vmaf && !hdr && free);
        self.action_set_enabled("win.cancel-analysis", running);
        let stop = self.imp().estimate_stop.borrow().as_ref().map(|(_, s)| s.is_cancelled());
        self.action_set_enabled("win.stop-estimate", stop == Some(false));
        self.action_set_enabled("win.re-estimate", ready && idle && !running && free);
        let clips = item.as_ref().and_then(|i| i.analysis()).and_then(|a| a.estimate).is_some_and(|e| !e.clips.is_empty());
        self.action_set_enabled("win.test-clips", clips && stop.is_none());
    }
}
