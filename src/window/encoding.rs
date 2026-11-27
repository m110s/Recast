//! Pokretanje reda: poslovi se enkodiraju jedan po jedan (Start Queue / Stop).
//! Pre enkoda: čeka se ffprobe, a ako crop nije analiziran (brzi put) rade se kadrovi
//! i cropdetect. Izlaz se piše u `.part` i preimenuje posle uspeha; Stop i greška
//! brišu `.part`. Dok radi: suspend je blokiran, Queue tab traži pažnju; na kraju
//! notifikacija.

use std::time::{Duration, Instant};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone};

use super::Window;
use crate::{
    encode::{plan, run},
    queue::{EncodeState, ItemState, QueueItem},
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
        let imp = self.imp();
        if imp.encoding.replace(true) {
            return;
        }
        imp.stop_requested.set(false);
        if let Some(app) = self.application() {
            let cookie = app.inhibit(Some(self), gtk::ApplicationInhibitFlags::SUSPEND, Some("Encoding video"));
            imp.inhibit_cookie.set(cookie);
        }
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
                    let next = win
                        .queued_items()
                        .into_iter()
                        .find(|i| matches!(i.encode_state(), EncodeState::Waiting | EncodeState::Stopped));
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

    fn finish_queue(&self, done: u32, failed: u32) {
        let imp = self.imp();
        imp.encoding.set(false);
        let cookie = imp.inhibit_cookie.replace(0);
        if let (Some(app), true) = (self.application(), cookie != 0) {
            app.uninhibit(cookie);
        }
        self.update_queue_controls();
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

    /// Start Queue ↔ Stop, badge / pažnja na Queue tabu.
    pub(super) fn update_queue_controls(&self) {
        let imp = self.imp();
        let running = self.is_encoding();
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
        imp.queue_page.set_needs_attention(running);
        let waiting = self
            .queued_items()
            .iter()
            .any(|i| matches!(i.encode_state(), EncodeState::Waiting | EncodeState::Stopped));
        self.action_set_enabled("win.start-queue", waiting && !running);
        self.action_set_enabled("win.stop-queue", running);
        self.action_set_enabled("win.clear-queue", !running && !self.queued_items().is_empty());
    }

    async fn encode_item(&self, item: &QueueItem) -> Outcome {
        let imp = self.imp();
        let started = Instant::now();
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

        // Interlace + šum (bez probnog enkoda) ako još nisu izmereni — od njih zavise
        // deinterlace, film grain i tune. Analiza koja je već u toku se sačeka.
        if !item.analysis().is_some_and(|a| a.has_light()) {
            item.set_encode_state(EncodeState::Analyzing);
            item.set_encode_text("Checking interlacing and measuring noise…");
            while !item.analysis_stage().is_empty() {
                glib::timeout_future(Duration::from_millis(250)).await;
            }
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

        let output = plan::output_path(&item.path_buf(), &group.settings());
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
        item.set_encode_state(EncodeState::Encoding);
        item.set_progress(0.0);
        item.set_encode_text(format!("Starting · {} · {}", p.video, p.audio));
        self.update_queue_controls();

        let (running, rx) = run::start(p.args.clone(), p.duration);
        imp.running.replace(Some(running));
        let mut result = Err("ffmpeg stopped unexpectedly".to_string());
        while let Ok(ev) = rx.recv().await {
            match ev {
                run::Event::Progress(pr) => {
                    item.set_progress(pr.fraction);
                    let mut parts = vec![format!("{:.1}%", pr.fraction * 100.0)];
                    if pr.fps > 0.0 {
                        parts.push(format!("{:.1} fps", pr.fps));
                    }
                    if pr.speed > 0.0 {
                        parts.push(format!("{:.2}×", pr.speed));
                    }
                    if let Some(eta) = pr.eta(p.duration) {
                        parts.push(format!("{} left", format_duration(eta)));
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
                    format_duration(started.elapsed().as_secs_f64())
                ));
                if !p.warnings.is_empty() {
                    item.set_encode_text(format!("{} · ⚠ {}", item.encode_text(), p.warnings.join(" · ")));
                }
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
