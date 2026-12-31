//! Posao u centru: prikaz, izmene podešavanja, Add to Queue, liste Videos i Queue.
//!
//! Izmena posla koji je u redu ne dira red: u centru se dalje menja njegova kopija, a
//! Add to Queue njome zamenjuje original na istom mestu (završen original ostaje kao
//! zapis). Dok se posao enkodira samo se gleda.

use super::{Session, SessionEvent, Tab};
use crate::job::{EncodeState, ItemState, Job, JobId};
use gpui_kit::*;
use recast_core::queue::{
    apply::{self, Part},
    settings::JobSettings,
};
use recast_core::{media::MediaInfo, report, util::format_size};
use std::sync::Arc;

pub const STARTING_HINT: &str = "Not in the queue yet · Add to Queue when the settings are ready";

/// Ishod Apply Settings (za obaveštenje)
#[derive(Default)]
pub struct Applied {
    pub videos: usize,
    pub queued: usize,
    pub review: Vec<String>,
}

impl Session {
    // ── Prikaz ───────────────────────────────────────────────────────────────

    /// Video u centar. Prvo ffprobe (~0,1–0,3 s), pa prikaz: kadar se odmah pojavi u
    /// pravoj razmeri.
    pub fn show(&mut self, id: JobId, cx: &mut Context<Self>) {
        self.show_generation += 1;
        if self.work == Some(id) || !self.jobs.contains_key(&id) {
            return;
        }
        if self.jobs[&id].state != ItemState::Pending {
            self.replace_work(id, cx);
            return;
        }
        let generation = self.show_generation;
        cx.spawn(async move |this, cx| {
            Self::probe(&this, id, cx).await;
            this.update(cx, |this, cx| {
                if this.show_generation == generation && this.jobs.contains_key(&id) {
                    this.replace_work(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn replace_work(&mut self, id: JobId, cx: &mut Context<Self>) {
        match self.work().filter(|_| self.fork_of.is_some()).map(|w| w.title.clone()) {
            Some(title) => {
                self.pending_show = Some(id);
                cx.emit(SessionEvent::AskUpdate { title });
            }
            None => self.set_work(Some(id), cx),
        }
    }

    /// Odgovor na `AskUpdate`; Cancel ne zove ništa (sledeći `show` pita ponovo).
    pub fn answer_update(&mut self, update: bool, cx: &mut Context<Self>) {
        let next = self.pending_show.take();
        if update {
            self.queue_work(cx);
        } else {
            self.restore_original();
        }
        if next.is_some_and(|id| self.jobs.contains_key(&id)) {
            self.set_work(next, cx);
        }
    }

    fn set_work(&mut self, id: Option<JobId>, cx: &mut Context<Self>) {
        self.work = id;
        self.fork_of = None;
        self.collect_garbage();
        if let Some(id) = id {
            self.ensure_frames(id, cx);
            self.ensure_probing(cx);
        }
        cx.notify();
    }

    /// Kopija posla iz reda se odbacuje: original nazad na njeno mesto u listi.
    fn restore_original(&mut self) -> Option<JobId> {
        let original = self.fork_of.take()?;
        if let Some(slot) = self.work.and_then(|w| self.videos.iter_mut().find(|v| **v == w)) {
            *slot = original;
        }
        Some(original)
    }

    // ── Izmene ───────────────────────────────────────────────────────────────

    /// Kartice su samo za gledanje dok se posao enkodira.
    pub fn is_locked(&self) -> bool {
        self.work().is_some_and(|w| self.is_queued(w.id) && w.encode.is_active())
    }

    fn fork_original(&self) -> Option<&Job> {
        self.fork_of.and_then(|id| self.job(id))
    }

    /// Ručna izmena iz kartica Video / Tracks / Output.
    pub fn edit(&mut self, change: impl FnOnce(&mut JobSettings), cx: &mut Context<Self>) {
        if self.is_locked() {
            return;
        }
        self.fork_queued(cx);
        let Some(job) = self.work.and_then(|id| self.jobs.get_mut(&id)) else { return };
        change(&mut job.settings);
        job.refresh();
        cx.notify();
    }

    fn fork_queued(&mut self, cx: &mut Context<Self>) {
        let Some(old) = self.work.filter(|id| self.is_queued(*id)) else { return };
        let id = self.new_id();
        let done = self.jobs[&old].is_done();
        let copy = self.jobs[&old].duplicate(id);
        self.jobs.insert(id, copy);
        self.fork_of = Some(old);
        self.work = Some(id);
        // U listi Videos kopija zauzima mesto originala
        if let Some(slot) = self.videos.iter_mut().find(|v| **v == old) {
            *slot = id;
        }
        self.ensure_frames(id, cx);
        self.toast(
            if done {
                "Editing a copy — the finished job stays in the queue, Add to Queue encodes the copy"
            } else {
                "Editing — Add to Queue updates the queued job, Discard Changes keeps it as it was"
            },
            cx,
        );
    }

    // ── Red ──────────────────────────────────────────────────────────────────

    /// Zamrzni podešavanja i dodaj na kraj reda.
    fn enqueue(&mut self, id: JobId) {
        let Some(job) = self.jobs.get_mut(&id) else { return };
        job.freeze();
        job.reset_encode();
        self.queue.push(id);
    }

    /// Add to Queue / Ctrl+Enter: posao ostaje i u centru i u listi Videos.
    pub fn queue_work(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.work.filter(|id| !self.is_queued(*id)) else { return };
        if self.jobs[&id].state == ItemState::Error {
            return;
        }
        let title = self.jobs[&id].title.clone();
        let original = self.fork_of.take();
        // Završen original ostaje kao zapis, a onaj koji se upravo enkodira se ne dira
        let (replace, busy) = match original.and_then(|o| self.job(o)) {
            Some(o) if o.encode.is_active() => (None, true),
            Some(o) if !o.is_done() => (self.queue.iter().position(|q| *q == o.id), false),
            _ => (None, false),
        };
        self.enqueue(id);
        let text = if let Some(pos) = replace {
            self.queue.pop();
            self.queue[pos] = id;
            format!("Queue updated: {title}")
        } else if busy {
            format!("The queued “{title}” is already being encoded — the changes were added as a new job")
        } else {
            format!("Added to queue: {title}")
        };
        self.toast(text, cx);
        self.collect_garbage();
        cx.notify();
    }

    /// Desni klik → Add to Queue (bez otvaranja).
    pub fn queue_video(&mut self, id: JobId, cx: &mut Context<Self>) {
        if self.work == Some(id) {
            self.queue_work(cx);
        } else if !self.is_queued(id) && self.jobs.contains_key(&id) {
            self.enqueue(id);
            self.toast(format!("Added to queue: {}", self.jobs[&id].title), cx);
            cx.notify();
        }
    }

    pub fn queue_all(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<JobId> = self.videos.iter().copied().filter(|id| !self.is_queued(*id)).collect();
        for id in &ids {
            // Izmenjena kopija posla iz reda zamenjuje original
            if self.work == Some(*id) && self.fork_of.is_some() {
                self.queue_work(cx);
            } else {
                self.enqueue(*id);
            }
        }
        if !ids.is_empty() {
            self.toast(format!("Added to queue: {}", report::output::plural(ids.len(), "video")), cx);
            cx.notify();
        }
    }

    pub fn queue_remove(&mut self, id: JobId, cx: &mut Context<Self>) {
        if self.jobs.get(&id).is_some_and(|j| j.encode.is_active()) {
            self.toast("This job is being encoded — stop the queue first", cx);
            return;
        }
        self.queue.retain(|q| *q != id);
        self.left_queue(&[id]);
        cx.notify();
    }

    pub fn clear_queue(&mut self, cx: &mut Context<Self>) {
        if self.encoding {
            return;
        }
        let ids = std::mem::take(&mut self.queue);
        self.left_queue(&ids);
        cx.notify();
    }

    /// Poslovi koji su izašli iz reda, a još su u listi Videos: opet obični videi.
    fn left_queue(&mut self, ids: &[JobId]) {
        for id in ids {
            if let Some(job) = self.jobs.get_mut(id) {
                job.reset_encode();
            }
        }
        // Original izmenjene kopije je uklonjen: kopija je dalje običan video
        if self.fork_of.is_some_and(|o| ids.contains(&o)) {
            self.fork_of = None;
        }
        self.collect_garbage();
    }

    pub fn queue_move(&mut self, id: JobId, delta: isize, cx: &mut Context<Self>) {
        let Some(from) = self.queue.iter().position(|q| *q == id) else { return };
        let to = from as isize + delta;
        if to >= 0 && (to as usize) < self.queue.len() {
            self.queue.swap(from, to as usize);
            cx.notify();
        }
    }

    // ── Lista Videos ─────────────────────────────────────────────────────────

    /// Levo dugme trake posla: Discard Changes (kopija posla iz reda), inače video izlazi
    /// iz liste (posao u redu ostaje u redu) i prikazuje se susedni.
    pub fn remove_work(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.work else { return };
        if let Some(original) = self.restore_original() {
            self.set_work(Some(original), cx);
            self.toast(format!("Changes discarded — “{}” stays in the queue as it was", self.jobs[&original].title), cx);
            return;
        }
        let Some(pos) = self.videos.iter().position(|v| *v == id) else {
            self.set_work(None, cx);
            return;
        };
        self.videos.remove(pos);
        match self.videos.get(pos.min(self.videos.len().saturating_sub(1))).copied() {
            Some(next) => {
                self.work = None;
                self.show(next, cx);
                self.collect_garbage();
                cx.notify();
            }
            None => {
                self.set_work(None, cx);
                cx.emit(SessionEvent::ShowTab(Tab::Files));
            }
        }
    }

    pub fn remove_video(&mut self, id: JobId, cx: &mut Context<Self>) {
        if self.work == Some(id) {
            self.remove_work(cx);
            return;
        }
        self.videos.retain(|v| *v != id);
        self.collect_garbage();
        if self.videos.is_empty() {
            cx.emit(SessionEvent::ShowTab(Tab::Files));
        }
        cx.notify();
    }

    pub fn clear_videos(&mut self, cx: &mut Context<Self>) {
        let shown = self.work.is_some_and(|w| self.videos.contains(&w));
        self.restore_original();
        self.videos.clear();
        self.show_generation += 1;
        if shown {
            self.set_work(None, cx);
        }
        self.collect_garbage();
        cx.emit(SessionEvent::ShowTab(Tab::Files));
        cx.notify();
    }

    /// Videi čije izmene nisu u redu (Remove All i zatvaranje prozora pitaju).
    pub fn unsaved(&self) -> usize {
        let edited = self
            .videos()
            .filter(|j| !self.is_queued(j.id) && !j.is_done() && j.settings.has_edits())
            .count();
        let fork = self.fork_of.is_some() && self.work.is_some_and(|w| !self.videos.contains(&w));
        edited + fork as usize
    }

    /// „3 / 8“: (mesto, ukupno) u listi kojoj posao pripada — Videos, inače red.
    pub fn position(&self) -> Option<(usize, usize)> {
        let id = self.work?;
        [&self.videos, &self.queue].into_iter().find_map(|l| Some((l.iter().position(|j| *j == id)?, l.len())))
    }

    pub fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(id) = self.work else { return };
        let list = if self.videos.contains(&id) { &self.videos } else { &self.queue };
        let Some(pos) = list.iter().position(|j| *j == id) else { return };
        if let Some(next) = pos.checked_add_signed(delta).and_then(|p| list.get(p)).copied() {
            self.show(next, cx);
        }
    }

    // ── Traka posla ──────────────────────────────────────────────────────────

    /// Red 1: šta će izaći i procena veličine.
    pub fn work_summary(&self) -> String {
        let Some(job) = self.work() else { return String::new() };
        let Some(info) = &job.info else {
            return if job.state == ItemState::Error { "The file could not be read" } else { "Reading the file…" }.into();
        };
        let mut text = job.summary.clone();
        let resolved = recast_core::encode::plan::resolve(info, &job.current_settings());
        if let (Some(e), Some(r)) = (job.analysis.as_ref().and_then(|a| a.estimate.as_ref()), resolved) {
            if e.key == recast_core::encode::plan::video_key(&r.video) {
                if let Some((video, other)) = report::analysis::estimate_bytes(e, info, &r) {
                    text.push_str(&format!("  →  ≈ {}", format_size((video + other) as u64)));
                }
            }
        }
        text
    }

    /// Red 2: stanje u redu.
    pub fn work_state(&self) -> String {
        match self.work() {
            Some(j) if self.is_queued(j.id) && j.encode_text.is_empty() => "In the queue · waiting for Start Queue".into(),
            Some(j) if self.is_queued(j.id) => format!("In the queue · {}", j.encode_text),
            _ => STARTING_HINT.into(),
        }
    }

    /// Tekstovi levog i desnog dugmeta: ((natpis, tooltip), (natpis, tooltip)).
    pub fn work_buttons(&self) -> ((&'static str, &'static str), (&'static str, &'static str)) {
        let queued = self.work.is_some_and(|w| self.is_queued(w));
        if queued && self.work().is_some_and(|w| w.encode == EncodeState::Encoding) && self.running.is_some() {
            return (
                ("Stop", "Stop encoding — the partial output is deleted, the job starts over next time"),
                if self.is_paused() {
                    ("Resume", "Continue encoding")
                } else {
                    ("Pause", "Pause encoding — nothing is lost")
                },
            );
        }
        if queued {
            let in_list = self.work.is_some_and(|w| self.videos.contains(&w));
            return (
                (
                    "Close",
                    if in_list {
                        "Remove from the Videos list — the job stays in the queue"
                    } else {
                        "Close this view — the job stays in the queue (remove it in the Queue tab)"
                    },
                ),
                (
                    "In the Queue",
                    "A change here starts an edited copy — Add to Queue then updates the queued job (not while it is being encoded)",
                ),
            );
        }
        if let Some(original) = self.fork_original() {
            return (
                ("Discard Changes", "Drop these changes — the queued job stays as it was"),
                (
                    "Add to Queue",
                    if original.is_done() {
                        "Add the edited copy to the queue as a new job — the finished one stays (Ctrl+Enter)"
                    } else {
                        "Replace the queued job with these settings, at the same place in the queue (Ctrl+Enter)"
                    },
                ),
            );
        }
        (
            ("Remove", "Remove this video from the Videos list — its settings are not kept"),
            ("Add to Queue", "Freeze these settings and add the job to the queue (Ctrl+Enter)"),
        )
    }

    // ── Apply Settings ───────────────────────────────────────────────────────

    /// Ručne izmene jednog videa na druge; Auto vrednosti ostaju Auto.
    pub fn apply_settings(
        &mut self,
        source: (JobSettings, Arc<MediaInfo>),
        targets: &[JobId],
        parts: &[Part],
        to_queue: bool,
        cx: &mut Context<Self>,
    ) {
        let mut done = Applied::default();
        for &id in targets {
            let Some(job) = self.jobs.get_mut(&id).filter(|j| !j.encode.is_active() && !j.is_done()) else { continue };
            let Some(info) = job.info.clone() else {
                job.deviation = "not read yet — nothing was copied".into();
                done.review.push(job.title.clone());
                continue;
            };
            let problems = apply::apply(&source.0, &source.1, &mut job.settings, &info, parts);
            job.deviation = problems.join("\n");
            job.refresh();
            done.videos += 1;
            if !problems.is_empty() {
                done.review.push(job.title.clone());
            } else if to_queue && !self.is_queued(id) {
                if self.work == Some(id) && self.fork_of.is_some() {
                    self.queue_work(cx);
                } else {
                    self.enqueue(id);
                }
                done.queued += 1;
            }
        }
        let mut msg = format!("Applied to {}", report::output::plural(done.videos, "video"));
        if done.queued > 0 {
            msg.push_str(&format!(" · {} added to the queue", done.queued));
        }
        match done.review.as_slice() {
            [] => {}
            [one] => msg.push_str(&format!(" · check {one} (i in the list)")),
            many => msg.push_str(&format!(" · {} need a look (i in the list)", many.len())),
        }
        self.toast(msg, cx);
        cx.notify();
    }
}
