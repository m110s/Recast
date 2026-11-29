//! Pokretanje reda: poslovi se enkodiraju jedan po jedan (Start Queue / Stop).
//! Pre enkoda: čeka se ffprobe, a ako crop nije analiziran (brzi put) rade se kadrovi
//! i cropdetect. Izlaz se piše u `.part` i preimenuje posle uspeha; Stop i greška
//! brišu `.part`. Dok radi: suspend je blokiran, Queue tab traži pažnju; na kraju
//! notifikacija.
//!
//! **Pauza** (`win.pause-queue`, Pause / Resume u Queue tabu, u traci posla i na desni
//! klik): ffmpeg dobija `SIGSTOP` / `SIGCONT`; dok stoji, suspend je dozvoljen. Brzina
//! i ETA se računaju iz poslednjih 30 s rada (ffmpeg-ove `speed` / `fps` su prosek od
//! početka, pa bi posle pauze lagali).

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone};

use super::Window;
use crate::{
    encode::{plan, run},
    media::MediaInfo,
    queue::{EncodeState, ItemState, JobGroup, QueueItem},
    util::{format_duration, format_size},
};

enum Outcome {
    Done,
    Failed,
    Stopped,
}

impl Window {
    pub(super) fn is_encoding(&self) -> bool {
        self.imp().encoding.get()
    }

    /// Start Queue: radi sve poslove koji čekaju (i one dodate dok red radi).
    pub(super) fn start_queue(&self) {
        self.run_queue(None);
    }

    /// Desni klik na posao u Queue tabu (korisnik 2026-11-28: umesto „Return to Work“ —
    /// „pokrene samo taj video, dole je za ceo queue“): red stoji → enkodira se SAMO taj
    /// posao; red radi → posao ide odmah iza onog koji se enkodira. Završen / neuspeo
    /// posao se radi ponovo (novo ime izlaza, stari fajl ostaje).
    pub(super) fn queue_encode_one(&self, pos: u32) {
        let Some(group) = self.queue().item(pos).and_downcast::<JobGroup>() else { return };
        if group.is_encoding() {
            return;
        }
        for i in group.items() {
            if matches!(i.encode_state(), EncodeState::Done | EncodeState::Failed) {
                i.set_encode_state(EncodeState::Waiting);
                i.set_progress(0.0);
                i.set_encode_text("");
                i.set_output(None);
            }
        }
        if self.is_encoding() {
            let current = self.queued_groups().iter().position(|g| g.is_encoding());
            if let (Some(cur), Some(from)) = (current, self.queue_position(&group)) {
                let to = if (from as usize) > cur { cur + 1 } else { cur };
                self.queue().remove(from);
                self.queue().insert(to as u32, &group);
            }
            self.toast(&format!("Encoded next: {}", group.title()));
            self.update_queue_controls();
            self.refresh_queue_rows();
            self.update_job_bar();
        } else {
            self.run_queue(Some(group));
        }
    }

    /// Petlja reda: svi poslovi koji čekaju, ili samo `only`.
    fn run_queue(&self, only: Option<JobGroup>) {
        let imp = self.imp();
        if imp.encoding.replace(true) {
            return;
        }
        imp.stop_requested.set(false);
        self.inhibit_suspend(true);
        self.update_queue_controls();
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                let (mut done, mut failed) = (0, 0);
                loop {
                    if win.imp().stop_requested.get() {
                        break;
                    }
                    let candidates = match &only {
                        // Samo taj posao, dok je u redu.
                        Some(g) if win.queue_position(g).is_some() => g.items(),
                        Some(_) => Vec::new(),
                        None => win.queued_items(),
                    };
                    let next =
                        candidates.into_iter().find(|i| matches!(i.encode_state(), EncodeState::Waiting | EncodeState::Stopped));
                    let Some(item) = next else { break };
                    match win.encode_item(&item).await {
                        Outcome::Done => done += 1,
                        Outcome::Failed => failed += 1,
                        Outcome::Stopped => break,
                    }
                }
                win.finish_queue(done, failed);
            }
        ));
    }

    /// Suspend blokiran dok red radi (i nije pauziran).
    fn inhibit_suspend(&self, on: bool) {
        let imp = self.imp();
        let Some(app) = self.application() else { return };
        if on && imp.inhibit_cookie.get() == 0 {
            let cookie = app.inhibit(Some(self), gtk::ApplicationInhibitFlags::SUSPEND, Some("Encoding video"));
            imp.inhibit_cookie.set(cookie);
        } else if !on {
            let cookie = imp.inhibit_cookie.replace(0);
            if cookie != 0 {
                app.uninhibit(cookie);
            }
        }
    }

    /// Red enkodira (i nije pauziran): probni enkodi drugih poslova čekaju — otimali bi
    /// CPU pravom enkodu, a izmerena brzina (procena vremena i kalibracija) bi bila
    /// pogrešna. Kadrovi, interlace i šum se rade odmah (kratko).
    pub(super) fn encoder_busy(&self) -> bool {
        self.is_encoding() && !self.is_encode_paused()
    }

    /// Red je stao ili je pauziran: probni enkod posla u radu koji je čekao.
    fn run_deferred_estimate(&self) {
        let Some(item) = self.work().and_then(|g| g.template()) else { return };
        if item.encode_state().is_active() || !item.frames().is_some_and(|f| f.is_complete()) {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move { win.light_analysis(&item, true).await }
        ));
    }

    /// Enkod je pauziran (ffmpeg stoji).
    pub(super) fn is_encode_paused(&self) -> bool {
        self.imp().running.borrow().as_ref().is_some_and(|r| r.is_paused())
    }

    /// `win.pause-queue`: Pause ↔ Resume za posao koji se enkodira.
    pub(super) fn toggle_pause(&self) {
        let imp = self.imp();
        let Some(r) = imp.running.borrow().clone() else { return };
        let item = self.queued_items().into_iter().find(|i| i.encode_state() == EncodeState::Encoding);
        if r.is_paused() {
            if !r.resume() {
                self.toast("Could not resume ffmpeg");
                return;
            }
            if let Some(t) = imp.paused_at.take() {
                imp.paused_total.set(imp.paused_total.get() + t.elapsed());
            }
            imp.resume_gen.set(imp.resume_gen.get() + 1);
            self.inhibit_suspend(true);
            if let Some(i) = &item {
                i.set_encode_text(format!("Resuming · {:.1}%", i.progress() * 100.0));
            }
        } else {
            if !r.pause() {
                self.toast("Could not pause ffmpeg");
                return;
            }
            imp.paused_at.set(Some(Instant::now()));
            self.inhibit_suspend(false);
            if let Some(i) = &item {
                i.set_encode_text(format!("Paused · {:.1}% done", i.progress() * 100.0));
            }
        }
        self.update_queue_controls();
        self.refresh_queue_rows();
        self.update_job_bar();
    }

    fn finish_queue(&self, done: u32, failed: u32) {
        let imp = self.imp();
        imp.encoding.set(false);
        self.inhibit_suspend(false);
        self.update_queue_controls();
        // Meni na desni klik zavisi od toga da li red radi (Encode Next / Encode This Video).
        self.refresh_queue_rows();
        if done + failed == 0 {
            return;
        }
        let body = match failed {
            0 => format!("{done} video{} encoded", if done == 1 { "" } else { "s" }),
            f => format!("{done} encoded, {f} failed"),
        };
        if let Some(app) = self.application() {
            let n = gio::Notification::new(if imp.stop_requested.get() { "Queue stopped" } else { "Queue finished" });
            n.set_body(Some(&body));
            app.send_notification(Some("queue-finished"), &n);
        }
        self.toast(&body);
    }

    /// Stop (uz potvrdu): prekida trenutni posao (počinje ispočetka sledeći put).
    pub(super) fn confirm_stop_queue(&self) {
        if !self.is_encoding() {
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading("Stop Encoding?")
            .body("The current job is cancelled and its partial output deleted. It starts from the beginning the next time the queue runs.")
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "_Keep Encoding"), ("stop", "_Stop")]);
        dialog.set_response_appearance("stop", adw::ResponseAppearance::Destructive);
        dialog.connect_response(
            Some("stop"),
            clone!(
                #[weak(rename_to = win)]
                self,
                move |_, _| win.stop_queue()
            ),
        );
        dialog.present(Some(self));
    }

    pub(super) fn stop_queue(&self) {
        let imp = self.imp();
        imp.stop_requested.set(true);
        if let Some(r) = imp.running.borrow().as_ref() {
            r.cancel();
        }
    }

    /// Start Queue ↔ Stop, Clear All ↔ Pause / Resume, badge / pažnja na Queue tabu.
    pub(super) fn update_queue_controls(&self) {
        let imp = self.imp();
        let running = self.is_encoding();
        let ffmpeg = imp.running.borrow().is_some();
        let paused = self.is_encode_paused();
        // Dok red radi Clear All ionako ne sme — na tom mestu je Pause / Resume.
        let clear = &imp.queue_clear;
        if running {
            clear.set_label(if paused { "Resume" } else { "Pause" });
            clear.set_action_name(Some("win.pause-queue"));
            clear.set_tooltip_text(Some(if paused {
                "Continue encoding from where it stopped"
            } else {
                "Pause encoding — ffmpeg waits in memory, nothing is lost; the computer may sleep meanwhile"
            }));
            clear.remove_css_class("destructive-action");
        } else {
            clear.set_label("Clear All");
            clear.set_action_name(Some("win.clear-queue"));
            clear.set_tooltip_text(Some("Remove every job from the queue (Ctrl+Shift+Delete)"));
            clear.add_css_class("destructive-action");
        }
        self.action_set_enabled("win.pause-queue", running && ffmpeg);
        let button = &imp.queue_start;
        if running {
            button.set_label("Stop");
            button.set_action_name(Some("win.stop-queue"));
            button.set_tooltip_text(Some("Stop encoding (the current job starts over next time)"));
            button.remove_css_class("suggested-action");
            button.add_css_class("destructive-action");
        } else {
            button.set_label("Start Queue");
            button.set_action_name(Some("win.start-queue"));
            button.set_tooltip_text(Some("Encode the jobs in the queue, one after another"));
            button.remove_css_class("destructive-action");
            button.add_css_class("suggested-action");
        }
        imp.queue_page.set_needs_attention(running && !paused);
        let waiting = self
            .queued_items()
            .iter()
            .any(|i| matches!(i.encode_state(), EncodeState::Waiting | EncodeState::Stopped));
        self.action_set_enabled("win.start-queue", waiting && !running);
        self.action_set_enabled("win.stop-queue", running);
        self.action_set_enabled("win.clear-queue", !running && !self.queued_items().is_empty());
        // Analiza posla u radu: probni enkod / puna analiza čekaju dok red enkodira.
        let busy = self.encoder_busy();
        let changed = imp.preview.set_encoder_busy(busy);
        self.update_analysis_actions();
        if changed {
            self.update_output_preview();
            if !busy {
                self.run_deferred_estimate();
            }
        }
    }

    async fn encode_item(&self, item: &QueueItem) -> Outcome {
        let imp = self.imp();
        let started = Instant::now();
        imp.paused_at.set(None);
        imp.paused_total.set(Duration::ZERO);
        item.set_encode_text("Waiting for ffprobe…");
        self.ensure_probing();
        while matches!(item.state(), ItemState::Pending | ItemState::Probing) {
            glib::timeout_future(Duration::from_millis(250)).await;
        }
        let Some(info) = item.info() else {
            return self.fail(item, "The file could not be read");
        };
        let Some(group) = item.group() else { return self.fail(item, "Job was removed") };

        // Brzi put: crop nije analiziran — kadrovi + cropdetect sada.
        if group.settings().crop == crate::queue::settings::Crop::Detect {
            item.set_encode_state(EncodeState::Analyzing);
            item.set_encode_text("Detecting black bars…");
            while item.frames_busy() {
                glib::timeout_future(Duration::from_millis(250)).await;
            }
            self.extract_frames(item).await;
            group.freeze();
            if imp.stop_requested.get() {
                item.set_encode_state(EncodeState::Stopped);
                item.set_encode_text("Stopped");
                return Outcome::Stopped;
            }
        }

        // Analiza istog posla koja je već u toku (posao u radu je i u redu) se sačeka, i
        // ne pokreće se druga: probni enkod bi se otimao o CPU sa pravim enkodom, a puna
        // analiza menja CRF (enkod pre njenog kraja bi išao sa starim).
        if !item.analysis_stage().is_empty() || item.quality_run().is_some() {
            item.set_encode_state(EncodeState::Analyzing);
            while !item.analysis_stage().is_empty() || item.quality_run().is_some() {
                item.set_encode_text(if item.quality_run().is_some() {
                    "Waiting for the full analysis…"
                } else {
                    "Waiting for the analysis…"
                });
                if imp.stop_requested.get() {
                    item.set_encode_state(EncodeState::Stopped);
                    item.set_encode_text("Stopped");
                    return Outcome::Stopped;
                }
                glib::timeout_future(Duration::from_millis(250)).await;
            }
        }

        // Interlace + šum (bez probnog enkoda) ako još nisu izmereni — od njih zavise
        // deinterlace, film grain i tune.
        if !item.analysis().is_some_and(|a| a.has_light()) {
            item.set_encode_state(EncodeState::Analyzing);
            item.set_encode_text("Checking interlacing and measuring noise…");
            self.light_analysis(item, false).await;
            if imp.stop_requested.get() {
                item.set_encode_state(EncodeState::Stopped);
                item.set_encode_text("Stopped");
                return Outcome::Stopped;
            }
        }
        // Rezultati analize (i oni koji su stigli posle Add to Queue) ulaze u podešavanja.
        let detected = group.current_settings().detected;
        group.update_settings(|s| s.detected = detected);

        let output = plan::output_path(&info, &group.settings());
        if let Some(dir) = output.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                return self.fail(item, &format!("Could not create {}: {e}", dir.display()));
            }
        }
        let p = match plan::build(&info, &group.settings(), output) {
            Ok(p) => p,
            Err(e) => return self.fail(item, &e),
        };
        item.set_output(Some(p.output.clone()));
        // Red u Queue tabu prikazuje pravo ime izlaza.
        group.refresh_summary();
        item.set_encode_state(EncodeState::Encoding);
        item.set_progress(0.0);
        item.set_encode_text(format!("Starting · {} · {}", p.video, p.audio));

        // Napravljena poglavlja: FFMETADATA fajl (ulaz komande) u kešu izvora.
        if let Some(f) = &p.chapters_file {
            let written = f.path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|_| std::fs::write(&f.path, &f.content));
            if let Err(e) = written {
                return self.fail(item, &format!("Could not write the chapters: {e}"));
            }
        }
        let (running, rx) = run::start(p.args.clone(), p.duration, p.fps, p.dovi.clone(), p.mux.clone().zip(p.video_tmp.clone()));
        // Za kalibraciju procene: vreme samog enkoda (bez ffprobe-a / analize pre njega).
        let encode_started = Instant::now();
        let mut last_frame = 0u64;
        imp.running.replace(Some(running));
        self.update_queue_controls();
        self.refresh_queue_rows();
        let mut result = Err("ffmpeg stopped unexpectedly".to_string());
        // Brzina iz poslednjih 30 s rada; posle nastavka (Resume) iznova.
        let mut window: VecDeque<(Instant, f64, u64)> = VecDeque::new();
        let mut generation = imp.resume_gen.get();
        while let Ok(ev) = rx.recv().await {
            match ev {
                run::Event::Progress(pr) => {
                    if self.is_encode_paused() {
                        continue;
                    }
                    if imp.resume_gen.get() != generation {
                        generation = imp.resume_gen.get();
                        window.clear();
                    }
                    let now = Instant::now();
                    last_frame = last_frame.max(pr.frame);
                    window.push_back((now, pr.out_time, pr.frame));
                    while window.len() > 2 && window.front().is_some_and(|f| now - f.0 > Duration::from_secs(30)) {
                        window.pop_front();
                    }
                    let (speed, fps) = match (window.front(), window.back()) {
                        (Some(a), Some(b)) if (b.0 - a.0).as_secs_f64() >= 5.0 => {
                            let dt = (b.0 - a.0).as_secs_f64();
                            ((b.1 - a.1) / dt, (b.2.saturating_sub(a.2)) as f64 / dt)
                        }
                        // Na početku (i odmah posle nastavka) — fps od ffmpeg-a; brzina bez ETA,
                        // jer ffmpeg-ov `speed` ide po najdaljem toku (audio ume da odmakne).
                        _ => (0.0, pr.fps),
                    };
                    item.set_progress(pr.fraction);
                    let mut parts = vec![format!("{:.1}%", pr.fraction * 100.0)];
                    if fps > 0.0 {
                        parts.push(format!("{fps:.1} fps"));
                    }
                    if pr.muxing {
                        parts.push("adding audio and subtitles".into());
                    }
                    if speed > 0.0 && !pr.muxing {
                        parts.push(format!("{speed:.2}×"));
                        parts.push(format!("{} left", format_duration((p.duration - pr.out_time).max(0.0) / speed)));
                    }
                    if pr.size > 0 {
                        parts.push(format_size(pr.size));
                    }
                    item.set_encode_text(parts.join(" · "));
                }
                run::Event::Finished(r) => {
                    result = r;
                    break;
                }
            }
        }
        imp.running.replace(None);
        if let Some(t) = imp.paused_at.take() {
            imp.paused_total.set(imp.paused_total.get() + t.elapsed());
        }
        self.inhibit_suspend(self.is_encoding());
        self.refresh_queue_rows();

        match result {
            Ok(()) => {
                if let Err(e) = std::fs::rename(&p.part, &p.output) {
                    return self.fail(item, &format!("Could not rename the output: {e}"));
                }
                let size = std::fs::metadata(&p.output).map(|m| m.len()).unwrap_or(0);
                let saved = info
                    .size
                    .filter(|&s| s > 0)
                    .map(|s| format!(" ({:+.0}%)", (size as f64 / s as f64 - 1.0) * 100.0).replace('-', "−"))
                    .unwrap_or_default();
                item.set_progress(1.0);
                item.set_encode_state(EncodeState::Done);
                item.set_encode_text(format!(
                    "Done · {}{saved} in {}",
                    format_size(size),
                    // Vreme rada, bez pauza.
                    format_duration(started.elapsed().saturating_sub(imp.paused_total.get()).as_secs_f64())
                ));
                // Napomene (DV → HDR10, Atmos) se ne ponavljaju ovde — videle su se
                // u kartici Analysis / Tracks dok se posao podešavao.
                let secs = encode_started.elapsed().saturating_sub(imp.paused_total.get()).as_secs_f64();
                self.learn_speed(item, &info, &group, &p, last_frame, secs);
                self.update_queue_header();
                Outcome::Done
            }
            Err(e) => {
                let _ = std::fs::remove_file(&p.part);
                item.set_output(None);
                if imp.stop_requested.get() {
                    item.set_progress(0.0);
                    item.set_encode_state(EncodeState::Stopped);
                    item.set_encode_text("Stopped — starts over next time");
                    Outcome::Stopped
                } else {
                    self.fail(item, &e)
                }
            }
        }
    }

    /// Kalibracija procene vremena (`speed`): prava brzina prema probnom enkodu sa
    /// ISTIM video podešavanjima. Kratki izvori se ne uče (meri se pokretanje).
    fn learn_speed(&self, item: &QueueItem, info: &MediaInfo, group: &JobGroup, p: &plan::EncodePlan, frames: u64, secs: f64) {
        if p.duration < crate::speed::MIN_SOURCE_SECS || frames == 0 || secs <= 0.0 {
            return;
        }
        let Some(r) = plan::resolve(info, &group.settings()) else { return };
        let bucket = crate::speed::bucket(r.video.encoder, r.video.preset, r.video.tier_height());
        // Isti ključ, ili ista grupa (enkoder · preset · rezolucija) — npr. samo drugi QP /
        // CRF: brzina se tada malo menja, a bez ovoga promenjen QP nikad ne kalibriše
        // (korisnikova dva GPU enkoda RoP E01 sa QP 50 uz procenu za QP 60).
        let Some(e) = item
            .analysis()
            .and_then(|a| a.estimate)
            .filter(|e| e.key == plan::video_key(&r.video) || e.speed_bucket == bucket)
        else {
            return;
        };
        crate::speed::learn(&bucket, frames as f64 / secs, e.fps);
    }

    fn fail(&self, item: &QueueItem, msg: &str) -> Outcome {
        item.set_encode_state(EncodeState::Failed);
        item.set_progress(0.0);
        item.set_encode_text(format!("Failed: {msg}"));
        self.update_queue_controls();
        Outcome::Failed
    }

    /// Zatvaranje prozora dok enkod radi: pitaj, pa zaustavi ffmpeg i zatvori.
    pub(super) fn confirm_close_while_encoding(&self) {
        let dialog = adw::AlertDialog::builder()
            .heading("Stop Encoding and Quit?")
            .body("A job is being encoded. Quitting cancels it and deletes its partial output.")
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "_Keep Encoding"), ("quit", "_Stop and Quit")]);
        dialog.set_response_appearance("quit", adw::ResponseAppearance::Destructive);
        dialog.connect_response(
            Some("quit"),
            clone!(
                #[weak(rename_to = win)]
                self,
                move |_, _| {
                    win.stop_queue();
                    // ffmpeg je ubijen; `.part` briše petlja kad stigne kraj — sačekaj je kratko.
                    glib::spawn_future_local(clone!(
                        #[weak]
                        win,
                        async move {
                            for _ in 0..40 {
                                if !win.is_encoding() {
                                    break;
                                }
                                glib::timeout_future(Duration::from_millis(50)).await;
                            }
                            win.imp().force_close.set(true);
                            win.close();
                        }
                    ));
                }
            ),
        );
        dialog.present(Some(self));
    }
}
