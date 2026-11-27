//! Posao u radu: jedan film ili jedna sezona (centar + Info tab). Sezona: šablon-
//! epizoda (prva) i dve nasumične epizode se analiziraju (kadrovi + crop), a sve
//! epizode se porede sa šablonom (rezolucija, HDR, trake, crop) — razlika = ⚠.
//! „Add to Queue“ zamrzava podešavanja i šalje posao u red; svaka epizoda je tamo
//! svoj posao, a sezona se pušta cela.

use std::{collections::HashSet, path::PathBuf};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{glib, glib::clone};

use super::Window;
use crate::{
    media::{MediaInfo, frames::FrameAnalysis},
    queue::{ItemState, JobGroup, QueueItem, grouping},
    sidebar::AddMode,
    util::{format_duration, format_fps, format_size},
};

/// Sezone (epizode jedne sezone kao grupa sa šablonom i proverom dve epizode) su
/// napredna opcija za kasnije (korisnik 2026-11-26: prvo da radi fajl po fajl).
/// Kod ostaje; `true` ih vraća.
const SEASONS: bool = false;

impl Window {
    // ------------------------------------------------------------ spiskovi

    pub(super) fn queued_groups(&self) -> Vec<JobGroup> {
        self.queue().iter::<JobGroup>().filter_map(Result::ok).collect()
    }

    pub(super) fn queued_items(&self) -> Vec<QueueItem> {
        self.queued_groups().iter().flat_map(|g| g.items()).collect()
    }

    pub(super) fn work(&self) -> Option<JobGroup> {
        self.imp().work.borrow().clone()
    }

    /// Posao u radu pa red — redosled za ffprobe petlju.
    pub(super) fn all_items(&self) -> Vec<QueueItem> {
        let mut v = self.work().map(|g| g.items()).unwrap_or_default();
        v.extend(self.queued_items());
        v
    }

    pub(super) fn queue_position(&self, group: &JobGroup) -> Option<u32> {
        self.queue().find(group)
    }

    // ------------------------------------------------------------ dodavanje

    /// Skenirani fajlovi → poslovi (vidi `add_paths_as`).
    pub(super) fn add_files(&self, files: Vec<PathBuf>, mode: AddMode) {
        let queued: HashSet<PathBuf> = self.queued_items().iter().map(|i| i.path_buf()).collect();
        let in_work: Vec<QueueItem> = self.work().map(|g| g.items()).unwrap_or_default();
        let first = files[0].clone();

        if mode == AddMode::Work {
            // Već u radu: samo ga prikaži.
            if let Some(item) = in_work.iter().find(|i| i.path_buf() == first) {
                self.show_sidebar_tab("info");
                self.show_item(Some(item.clone()));
                self.imp().split_view.set_show_content(true);
                return;
            }
            // Već u redu: njegov posao se vraća u rad.
            if queued.contains(&first) {
                if let Some(pos) = self.queued_groups().iter().position(|g| g.items().iter().any(|i| i.path_buf() == first)) {
                    self.edit_queued_showing(pos as u32, Some(first));
                }
                return;
            }
        }

        let fresh: Vec<PathBuf> = files
            .into_iter()
            .filter(|p| !queued.contains(p) && !in_work.iter().any(|i| i.path_buf() == *p))
            .collect();
        let plans = if SEASONS { grouping::plan(fresh) } else { fresh.into_iter().map(grouping::single).collect() };
        let mut groups: Vec<JobGroup> = plans.into_iter().map(JobGroup::new).collect();
        if groups.is_empty() {
            self.toast("Already in the queue");
            return;
        }

        let to_work = (mode == AddMode::Work).then(|| groups.remove(0));
        if !groups.is_empty() {
            for g in &groups {
                g.freeze();
                g.reset_encode();
            }
            self.queue().extend_from_slice(&groups);
            self.ensure_probing();
            let names = match groups.as_slice() {
                [g] => format!("“{}”", g.title()),
                gs => format!("{} jobs", gs.len()),
            };
            self.toast(&if to_work.is_some() {
                format!("Also added to the queue: {names}")
            } else {
                format!("Added to queue: {names}")
            });
        }
        if let Some(group) = to_work {
            self.replace_work(move |win| win.set_work(group, None, None));
        }
    }

    /// Dvoklik na posao u Queue tabu (ili meni „Return to Work“).
    pub(super) fn edit_queued(&self, pos: u32) {
        self.edit_queued_showing(pos, None);
    }

    fn edit_queued_showing(&self, pos: u32, show: Option<PathBuf>) {
        let Some(group) = self.queue().item(pos).and_downcast::<JobGroup>() else { return };
        if group.is_encoding() {
            self.toast("This job is being encoded — stop the queue first");
            return;
        }
        self.replace_work(move |win| {
            // Prethodni posao se možda vratio u red ispred ovog — pozicija se traži iznova.
            let Some(p) = win.queue_position(&group) else { return };
            win.queue().remove(p);
            let item = show.and_then(|path| group.items().into_iter().find(|i| i.path_buf() == path));
            win.set_work(group, Some(p), item);
        });
    }

    // ------------------------------------------------------------ zamena posla

    /// Pre novog posla: ako trenutni ima promene koje nisu u redu → Add to Queue /
    /// Discard / Cancel. Bez promena se posao iz reda tiho vraća u red, a nov se odbacuje
    /// (analiza ostaje u kešu).
    fn replace_work(&self, then: impl FnOnce(&Self) + 'static) {
        let Some(group) = self.work() else {
            then(self);
            return;
        };
        if !self.imp().work_dirty.get() {
            self.release_work(true);
            then(self);
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading("Keep Changes?")
            .body(format!(
                "“{}” has changes that are not in the queue yet. Add it to the queue before opening another job?",
                group.title()
            ))
            .close_response("cancel")
            .default_response("queue")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("discard", "_Discard"), ("queue", "_Add to Queue")]);
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance("queue", adw::ResponseAppearance::Suggested);
        let then = std::cell::Cell::new(Some(then));
        dialog.connect_response(
            None,
            clone!(
                #[weak(rename_to = win)]
                self,
                move |_, response| {
                    match response {
                        "queue" => win.queue_work(),
                        "discard" => win.release_work(true),
                        _ => return,
                    }
                    if let Some(f) = then.take() {
                        f(&win);
                    }
                }
            ),
        );
        dialog.present(Some(self));
    }

    /// Skida posao iz rada. `back_to_queue`: posao vraćen iz reda ide nazad na svoje
    /// mesto, sa podešavanjima kakva su bila (promene se odbacuju).
    fn release_work(&self, back_to_queue: bool) {
        let imp = self.imp();
        let Some(group) = imp.work.take() else { return };
        if let (true, Some(pos)) = (back_to_queue, imp.work_origin.take()) {
            // Šablon iz zamrznutih podešavanja.
            if let Some(t) = group.settings().template {
                if let Some(i) = group.items().iter().position(|i| i.path_buf() == t) {
                    group.set_template(i);
                }
            }
            let pos = pos.min(self.queue().n_items());
            self.queue().insert(pos, &group);
        }
        self.clear_work_view();
    }

    fn clear_work_view(&self) {
        let imp = self.imp();
        imp.work.replace(None);
        imp.work_origin.set(None);
        imp.work_dirty.set(false);
        imp.shown.replace(None);
        imp.preview.set_item(None);
        imp.view_switcher.set_visible(false);
        imp.switcher_bar.set_visible(false);
        imp.content_page.set_title("Recast");
        imp.content_stack.set_visible_child_name("empty");
        self.action_set_enabled("win.job-add-to-queue", false);
        self.action_set_enabled("win.job-remove", false);
        self.fill_info();
        self.refresh_job_pages(true);
    }

    fn set_work(&self, group: JobGroup, origin: Option<u32>, show: Option<QueueItem>) {
        let imp = self.imp();
        imp.work.replace(Some(group.clone()));
        imp.work_origin.set(origin);
        imp.work_dirty.set(false);
        imp.view_switcher.set_visible(true);
        imp.switcher_bar.set_visible(true);
        imp.content_page.set_title(&group.title());
        imp.content_stack.set_visible_child_name("item");
        self.action_set_enabled("win.job-add-to-queue", true);
        self.action_set_enabled("win.job-remove", true);
        imp.job_remove.set_tooltip_text(Some(if origin.is_some() {
            "Remove this job from the queue"
        } else {
            "Close this job without adding it to the queue"
        }));
        self.show_sidebar_tab("info");
        imp.split_view.set_show_content(true);
        self.update_episode_marks(&group);
        self.imp().tracks.selected.set(None);
        self.show_item(show.or_else(|| group.template()));
        self.refresh_job_pages(true);
        self.ensure_probing();
        self.ensure_checks();
    }

    // ------------------------------------------------------------ Add to Queue / Remove

    /// Ctrl+Enter / „Add to Queue“: zamrzni podešavanja i pošalji posao u red (na staro
    /// mesto ako je vraćen iz reda). Centar se prazni, sidebar prelazi na Files.
    pub(super) fn queue_work(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else { return };
        group.freeze();
        group.reset_encode();
        let origin = imp.work_origin.get();
        imp.work.replace(None);
        match origin {
            Some(pos) => self.queue().insert(pos.min(self.queue().n_items()), &group),
            None => self.queue().append(&group),
        }
        self.clear_work_view();
        let what = if group.is_season() { format!(" ({} episodes)", group.len()) } else { String::new() };
        self.toast(&format!("Added to queue: {}{what}", group.title()));
        if imp.sidebar_tabs.visible_child_name().as_deref() == Some("info") {
            imp.sidebar_tabs.set_visible_child_name("files");
        }
    }

    /// „Remove“: posao se zatvara bez slanja u red (vraćen iz reda → uklonjen iz reda).
    pub(super) fn remove_work(&self) {
        let Some(group) = self.work() else { return };
        let from_queue = self.imp().work_origin.get().is_some();
        self.release_work(false);
        if from_queue {
            self.toast(&format!("Removed from the queue: {}", group.title()));
        }
    }

    // ------------------------------------------------------------ prikaz

    /// Fajl posla u centru (za sezonu: izabrana epizoda u Info listi).
    pub(super) fn show_item(&self, item: Option<QueueItem>) {
        let imp = self.imp();
        if *imp.shown.borrow() == item {
            return;
        }
        imp.shown.replace(item.clone());
        imp.preview.set_item(item.as_ref());
        self.fill_info();
        self.update_job_bar();
        if let Some(item) = item {
            self.ensure_frames(&item);
        }
    }

    /// Posle ffprobe-a ili analize kadrova: opis grupe, oznake epizoda, Info, centar.
    pub(super) fn item_updated(&self, item: &QueueItem) {
        if let Some(group) = item.group() {
            group.refresh_summary();
            self.update_episode_marks(&group);
            if self.work().as_ref() == Some(&group) {
                self.update_job_bar();
                self.refresh_job_pages(false);
                self.ensure_checks();
            } else {
                self.update_queue_header();
            }
        }
        self.refresh_if_selected(item);
    }

    /// Desni klik na epizodu u Info tabu → „Use as Template“.
    pub(super) fn use_as_template(&self, path: &str) {
        let Some(group) = self.work() else { return };
        let Some(i) = group.items().iter().position(|i| i.path_buf().to_string_lossy() == path) else { return };
        if i == group.template_index() {
            return;
        }
        group.set_template(i);
        self.imp().work_dirty.set(true);
        self.update_episode_marks(&group);
        self.fill_info();
        self.update_job_bar();
        self.refresh_job_pages(true);
        self.ensure_checks();
    }

    /// Traka na dnu centra: stanje analize i Remove / Add to Queue (Ctrl+Enter).
    pub(super) fn setup_job_bar(&self) {
        self.action_set_enabled("win.job-add-to-queue", false);
        self.action_set_enabled("win.job-remove", false);
        // Bubble faza na prozoru: Ctrl+Enter u exploreru („izabrano u red“) ima prednost.
        let keys = gtk::ShortcutController::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("<Control>Return|<Control>KP_Enter|<Control>ISO_Enter"),
            Some(gtk::NamedAction::new("win.job-add-to-queue")),
        ));
        self.add_controller(keys);
    }

    /// „Template S01E01 · Crop ✓ 3840×1600 · Checked 3/3 · ✓ Episodes match · Quality: not searched“.
    pub(super) fn update_job_bar(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else { return };
        let mut parts = Vec::new();
        let template = group.template();
        if group.is_season() {
            if let Some(t) = &template {
                let label = t.episode_label();
                parts.push(format!("Template {}", if label.is_empty() { t.title() } else { label }));
            }
        }
        parts.push(match &template {
            Some(t) if t.state() == ItemState::Error => "Crop ✗ file could not be read".into(),
            Some(t) if t.frames_busy() => "Crop …".into(),
            Some(t) if !t.crop().is_empty() => format!("Crop ✓ {}", t.crop()),
            _ => "Crop: waiting".into(),
        });
        // Analiza izvora: „Interlace ✓ · Noise ✓ clean · Quality: not searched“.
        if let Some(t) = template.as_ref().filter(|t| t.state() == ItemState::Ready) {
            let a = t.analysis().unwrap_or_default();
            let busy = t.analysis_stage().starts_with("Checking");
            parts.push(match a.interlace {
                Some(i) if i.is_interlaced() => "Interlace ✓ interlaced → deinterlace".into(),
                Some(_) => "Interlace ✓".into(),
                None if busy => "Interlace …".into(),
                None => "Interlace: waiting".into(),
            });
            parts.push(match &a.noise {
                Some(n) => format!("Noise ✓ {}", n.level().label().to_lowercase()),
                None if busy => "Noise …".into(),
                None => "Noise: waiting".into(),
            });
            let hdr = t.info().and_then(|i| i.primary_video().map(crate::encode::rules::is_hdr)).unwrap_or(false);
            parts.push(match (&a.quality, t.quality_run()) {
                _ if hdr => "Quality: HDR CRF from Preferences".into(),
                (_, Some(_)) => "Quality …".into(),
                (Some(q), None) => format!("Quality ✓ CRF {} · VMAF {:.1}", q.crf, q.vmaf),
                (None, None) => "Quality: not searched".into(),
            });
        }
        if group.is_season() {
            let analysed = group.analysed();
            let done = analysed.iter().filter(|i| i.frames().is_some_and(|f| f.is_complete())).count();
            parts.push(format!("Checked {done}/{} episodes", analysed.len()));
            let items = group.items();
            let differ = items.iter().filter(|i| !i.deviation().is_empty()).count();
            let read = items.iter().filter(|i| i.info().is_some()).count();
            parts.push(match differ {
                0 if read == items.len() => "✓ Episodes match the template".into(),
                0 => format!("Reading episodes {read}/{}", items.len()),
                1 => "⚠ 1 episode differs".into(),
                n => format!("⚠ {n} episodes differ"),
            });
        }
        // Šta će enkod uraditi (Auto razrešen pravilima): „AV1 CRF 28 · p5 · Opus 384k“.
        if let Some(info) = template.as_ref().and_then(|t| t.info()) {
            parts.push(crate::encode::plan::describe(&info, &group.current_settings()));
            if info.primary_video().is_some_and(|v| v.hdr.dolby_vision.is_some()) {
                parts.push("⚠ Dolby Vision → HDR10".into());
            }
        }
        imp.job_status.set_label(&parts.join(" · "));
        self.update_analysis_actions();
        let readable = group.items().iter().any(|i| i.state() != ItemState::Error);
        imp.job_queue.set_sensitive(readable);
    }

    // ------------------------------------------------------------ provera epizoda

    /// Kadrovi + crop za šablon i epizode za proveru, jedna po jedna (prikazana
    /// epizoda ide odmah, preko `ensure_frames`).
    fn ensure_checks(&self) {
        if self.imp().checking.replace(true) {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                let mut tried: Vec<QueueItem> = Vec::new();
                loop {
                    let Some(group) = win.work() else { break };
                    let next = group.analysed().into_iter().find(|i| {
                        i.state() == ItemState::Ready
                            && !i.frames_busy()
                            && !i.frames().is_some_and(|f| f.is_complete())
                            && !tried.contains(i)
                    });
                    let Some(item) = next else { break };
                    tried.push(item.clone());
                    win.extract_frames(&item).await;
                }
                win.imp().checking.set(false);
            }
        ));
    }

    /// Red u listi epizoda („42:13 · 8.25 GB · crop 3840×1600“) i ⚠ odstupanja od šablona.
    pub(super) fn update_episode_marks(&self, group: &JobGroup) {
        let template = group.template();
        let t_info = template.as_ref().and_then(|t| t.info());
        let t_frames = template.as_ref().and_then(|t| t.frames());
        for item in group.items() {
            item.set_note(episode_note(&item));
            let dev = match (&t_info, item.info()) {
                _ if !group.is_season() || Some(&item) == template.as_ref() => Vec::new(),
                (Some(t), Some(i)) => deviations(t, t_frames.as_ref(), &i, item.frames().as_ref()),
                _ => Vec::new(),
            };
            item.set_deviation(dev.join("\n"));
        }
    }
}

/// „42:13 · 8.25 GB · crop 3840×1600“ / „… · frames…“.
fn episode_note(item: &QueueItem) -> String {
    if item.state() == ItemState::Error {
        return item.error();
    }
    let Some(info) = item.info() else { return item.state().label().to_string() };
    let mut parts = Vec::new();
    if let Some(d) = info.duration {
        parts.push(format_duration(d));
    }
    if let Some(s) = info.size {
        parts.push(format_size(s));
    }
    if item.frames_busy() {
        parts.push("analyzing frames…".into());
    } else if !item.crop().is_empty() {
        parts.push(format!("crop {}", item.crop()));
    }
    parts.join(" · ")
}

/// Po čemu se epizoda razlikuje od šablona (prazno = isto). Trake se porede po jeziku
/// i tipu, ne po indeksu — tako se kasnije primenjuju i pravila.
fn deviations(t: &MediaInfo, t_frames: Option<&FrameAnalysis>, e: &MediaInfo, e_frames: Option<&FrameAnalysis>) -> Vec<String> {
    let mut out = Vec::new();
    if let (Some(tv), Some(ev)) = (t.primary_video(), e.primary_video()) {
        if (tv.width, tv.height) != (ev.width, ev.height) {
            out.push(format!("Resolution {}×{} (template {}×{})", ev.width, ev.height, tv.width, tv.height));
        }
        if tv.hdr.label() != ev.hdr.label() {
            out.push(format!("Picture {} (template {})", ev.hdr.label(), tv.hdr.label()));
        }
        if let (Some(a), Some(b)) = (tv.fps, ev.fps) {
            if (a - b).abs() > 0.01 {
                out.push(format!("Frame rate {} fps (template {} fps)", format_fps(b), format_fps(a)));
            }
        }
        if tv.codec != ev.codec {
            out.push(format!("Video codec {} (template {})", ev.codec_label(), tv.codec_label()));
        }
    }
    let lang = |l: &Option<String>| l.clone().unwrap_or_else(|| "und".into());
    let t_audio: Vec<String> = t.audio.iter().map(|a| lang(&a.language)).collect();
    let e_audio: Vec<String> = e.audio.iter().map(|a| lang(&a.language)).collect();
    for l in unique(&t_audio) {
        if !e_audio.contains(&l) {
            out.push(format!("No {l} audio track"));
        }
    }
    for l in unique(&e_audio) {
        if !t_audio.contains(&l) {
            out.push(format!("Extra {l} audio track"));
        }
    }
    // Isti jezik, drugi broj kanala (prva traka tog jezika).
    for l in unique(&t_audio) {
        let first = |info: &MediaInfo| info.audio.iter().find(|a| lang(&a.language) == l).cloned();
        if let (Some(ta), Some(ea)) = (first(t), first(e)) {
            if ta.channels != ea.channels {
                out.push(format!("{l} audio is {} (template {})", ea.channels_label(), ta.channels_label()));
            }
        }
    }
    if t.audio.len() != e.audio.len() && t_audio.iter().collect::<HashSet<_>>() == e_audio.iter().collect::<HashSet<_>>() {
        out.push(format!("{} audio tracks (template {})", e.audio.len(), t.audio.len()));
    }
    let t_subs: Vec<String> = t.subtitles.iter().map(|s| lang(&s.language)).collect();
    let e_subs: Vec<String> = e.subtitles.iter().map(|s| lang(&s.language)).collect();
    for l in unique(&t_subs) {
        if !e_subs.contains(&l) {
            out.push(format!("No {l} subtitles"));
        }
    }
    if let (Some(tf), Some(ef)) = (t_frames.filter(|f| f.is_complete()), e_frames.filter(|f| f.is_complete())) {
        let pick = |f: &FrameAnalysis| {
            let s = f.crop_summary();
            if s.variable { s.safe } else { s.mode }
        };
        if let (Some(a), Some(b)) = (pick(tf), pick(ef)) {
            let tol_w = (tf.source_w / 100).max(4);
            let tol_h = (tf.source_h / 100).max(4);
            if a.w.abs_diff(b.w) > tol_w || a.h.abs_diff(b.h) > tol_h {
                out.push(format!("Crop {}×{} (template {}×{})", b.w, b.h, a.w, a.h));
            }
        }
    }
    out
}

fn unique(v: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in v {
        if !out.contains(s) {
            out.push(s.clone());
        }
    }
    out
}
