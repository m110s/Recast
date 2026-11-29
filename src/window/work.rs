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
    queue::{EncodeState, ItemState, JobGroup, QueueItem, grouping},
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

    /// Posao u radu pa red — redosled za ffprobe petlju (posao koji je i u redu samo jednom).
    pub(super) fn all_items(&self) -> Vec<QueueItem> {
        let work = self.work();
        let mut v = work.as_ref().map(|g| g.items()).unwrap_or_default();
        v.extend(self.queued_groups().iter().filter(|g| Some(*g) != work.as_ref()).flat_map(|g| g.items()));
        v
    }

    /// Prikazani posao je već u redu (Add to Queue ga ne sklanja iz centra).
    pub(super) fn work_is_queued(&self) -> bool {
        self.imp().work_queued.get() && self.work().is_some()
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
            // Prvo ffprobe (~0.1–0.3 s), pa prikaz: kadar se odmah pojavi u pravoj razmeri.
            // Ranije se prikazivao kao 16:9 dok ffprobe ne stigne, pa se skupljao (2.39:1)
            // i sve ispod je skakalo.
            match group.template().filter(|i| i.state() == ItemState::Pending) {
                Some(item) => {
                    glib::spawn_future_local(clone!(
                        #[weak(rename_to = win)]
                        self,
                        async move {
                            win.probe_item(&item).await;
                            win.replace_work(move |win| win.set_work(group, None, None));
                        }
                    ));
                }
                None => self.replace_work(move |win| win.set_work(group, None, None)),
            }
        }
    }

    /// Dvoklik na posao u Queue tabu (ili meni „Return to Work“).
    pub(super) fn edit_queued(&self, pos: u32) {
        self.edit_queued_showing(pos, None);
    }

    fn edit_queued_showing(&self, pos: u32, show: Option<PathBuf>) {
        let Some(group) = self.queue().item(pos).and_downcast::<JobGroup>() else { return };
        // Već prikazan (dodat u red i ostao u centru): samo ga pokaži.
        if self.work_is_queued() && self.work().as_ref() == Some(&group) {
            self.show_sidebar_tab("info");
            let item = show.and_then(|path| group.items().into_iter().find(|i| i.path_buf() == path));
            if let Some(item) = item {
                self.show_item(Some(item));
            }
            self.imp().split_view.set_show_content(true);
            return;
        }
        // Klik na posao u Queue tabu (korisnik 2026-11-28): posao OSTAJE u redu i prikazuje
        // se kao posle Add to Queue — sva podešavanja, stanje i traka napretka. Dok se
        // enkodira samo se gleda (kartice zaključane); izmena inače pravi kopiju
        // (`fork_queued_work`), koju Add to Queue vraća na isto mesto.
        let from_queue_tab = show.is_none();
        self.replace_work(move |win| {
            let item = show.and_then(|path| group.items().into_iter().find(|i| i.path_buf() == path));
            win.set_work(group, None, item);
            win.watch_queued_work();
            // Klik u Queue tabu: sidebar ostaje na redu (lako se prelazi s posla na posao).
            if from_queue_tab {
                win.show_sidebar_tab("queue");
            }
        });
    }

    /// Red posla prikazanog u centru je izabran u Queue tabu (ostali ne).
    pub(super) fn sync_queue_selection(&self) {
        let list = &self.imp().queue_list;
        let row = self
            .work()
            .filter(|_| self.work_is_queued())
            .and_then(|g| self.queue_position(&g))
            .and_then(|p| list.row_at_index(p as i32));
        match row {
            Some(r) => list.select_row(Some(&r)),
            None => list.unselect_all(),
        }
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
            self.release_work(true, true);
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
                        "discard" => win.release_work(true, true),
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
    /// mesto, sa podešavanjima kakva su bila (promene se odbacuju). `switching`: odmah
    /// se prikazuje drugi posao — prikaz se ne vraća na prazan ekran (vidi `clear_work_view`).
    fn release_work(&self, back_to_queue: bool, switching: bool) {
        let imp = self.imp();
        // Posao koji je već u redu samo nestaje iz centra.
        if imp.work_queued.get() {
            self.clear_work_view(switching);
            return;
        }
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
        self.clear_work_view(switching);
    }

    /// Posao više nije u centru. `switching` (prelaz na drugi posao, npr. klik u Queue
    /// tabu): samo stanje — bez praznog ekrana i praznog kadra, jer centralni stack i
    /// kadar imaju crossfade, pa bi se prazan ekran video na trenutak (korisnik
    /// 2026-11-28: „pojavi se prvo ekran praznog playera … jako iritantno“). Nov posao
    /// (`set_work`) iscrtava sve preko starog.
    fn clear_work_view(&self, switching: bool) {
        let imp = self.imp();
        imp.work.replace(None);
        imp.work_origin.set(None);
        imp.work_dirty.set(false);
        imp.work_queued.set(false);
        imp.work_fork_of.replace(None);
        for (item, id) in imp.work_watch.take() {
            item.disconnect(id);
        }
        if switching {
            return;
        }
        self.sync_queue_selection();
        self.set_job_pages_locked(false);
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
        imp.work_queued.set(false);
        imp.work_fork_of.replace(None);
        // Posmatranje enkoda prethodnog posla (npr. Add to Queue iz dijaloga pa prelaz).
        for (item, id) in imp.work_watch.take() {
            item.disconnect(id);
        }
        self.sync_queue_selection();
        imp.view_switcher.set_visible(true);
        imp.switcher_bar.set_visible(true);
        imp.content_page.set_title(&group.title());
        imp.content_stack.set_visible_child_name("item");
        self.action_set_enabled("win.job-add-to-queue", true);
        self.action_set_enabled("win.job-remove", true);
        self.update_work_buttons();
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
    /// mesto ako je vraćen iz reda). Posao OSTAJE u centru (korisnik 2026-11-27: da se
    /// vidi šta se dešava; sklanja se tek na Close ili kad se otvori drugi), sidebar
    /// prelazi na Queue. Izmene posle toga idu direktno u posao u redu (dok enkod ne krene).
    pub(super) fn queue_work(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else { return };
        if imp.work_queued.get() {
            self.show_sidebar_tab("queue");
            return;
        }
        group.freeze();
        group.reset_encode();
        let origin = imp.work_origin.take();
        let what = if group.is_season() { format!(" ({} episodes)", group.len()) } else { String::new() };
        // Izmenjena kopija posla iz reda zamenjuje original na istom mestu; završen
        // original ostaje kao zapis, a original koji se upravo enkodira se ne dira.
        let original = imp.work_fork_of.take();
        let replace = original
            .as_ref()
            .filter(|o| !o.is_done() && !o.is_encoding())
            .and_then(|o| self.queue_position(o));
        let toast = match (replace, &original) {
            (Some(pos), _) => {
                self.queue().remove(pos);
                self.queue().insert(pos, &group);
                format!("Queue updated: {}{what}", group.title())
            }
            (None, Some(o)) if o.is_encoding() => {
                self.queue().append(&group);
                format!("The queued “{}” is already being encoded — the changes were added as a new job", group.title())
            }
            _ => {
                match origin {
                    Some(pos) => self.queue().insert(pos.min(self.queue().n_items()), &group),
                    None => self.queue().append(&group),
                }
                format!("Added to queue: {}{what}", group.title())
            }
        };
        self.watch_queued_work();
        self.toast(&toast);
        self.show_sidebar_tab("queue");
    }

    /// Posao u centru je (sada) u redu: izmene idu direktno u njega, traka posla prati
    /// stanje enkoda.
    fn watch_queued_work(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else { return };
        imp.work_queued.set(true);
        imp.work_dirty.set(false);
        for (item, id) in imp.work_watch.take() {
            item.disconnect(id);
        }
        for item in group.items() {
            let id = item.connect_notify_local(
                Some("encode-text"),
                clone!(
                    #[weak(rename_to = win)]
                    self,
                    move |item, _| {
                        if win.work_is_queued() && win.work() == item.group() {
                            win.update_job_bar();
                        }
                    }
                ),
            );
            imp.work_watch.borrow_mut().push((item, id));
        }
        self.update_work_buttons();
        self.update_job_bar();
        self.sync_queue_selection();
    }

    /// Prva izmena posla iz reda (korisnik 2026-11-28: „hoću da mogu da vratim film koji
    /// je u queue … ako ih editujem pojavi se ponovo dugme add to queue kao novi posao“):
    /// posao u redu se NE menja, u centru se dalje menja njegova kopija (podešavanja i
    /// analiza). Add to Queue: kopija zamenjuje original na istom mestu; završen original
    /// ostaje kao zapis („Done · 3.37 GB“), a kopija ide na kraj (npr. isti fajl sa drugim
    /// QP-om). Discard Changes: original ostaje kakav je bio. Posao koji se enkodira se
    /// ne menja (kartice su zaključane). Vraća `true` kad je kopija napravljena.
    pub(super) fn fork_queued_work(&self) -> bool {
        let imp = self.imp();
        let Some(old) = self.work() else { return false };
        if !imp.work_queued.get() || old.is_encoding() {
            return false;
        }
        let done = old.is_done();
        let copy = old.duplicate();
        imp.work_fork_of.replace(Some(old.clone()));
        for (item, id) in imp.work_watch.take() {
            item.disconnect(id);
        }
        let shown = imp.shown.borrow().as_ref().and_then(|s| old.position_of(s));
        imp.work.replace(Some(copy.clone()));
        imp.work_origin.set(None);
        imp.work_queued.set(false);
        imp.work_dirty.set(true);
        // Ista kartica ostaje (fokus u polju koje se menja) — samo ključ za novu grupu.
        imp.pages_key.replace(self.job_pages_key(&copy));
        imp.shown.replace(None);
        self.show_item(shown.and_then(|p| copy.items().get(p).cloned()).or_else(|| copy.template()));
        self.update_work_buttons();
        self.refresh_queue_rows();
        self.sync_queue_selection();
        self.toast(if done {
            "Editing a copy — the finished job stays in the queue, Add to Queue encodes the copy"
        } else {
            "Editing — Add to Queue updates the queued job, Discard Changes keeps it as it was"
        });
        true
    }

    /// „Remove“: posao se zatvara bez slanja u red (vraćen iz reda → uklonjen iz reda).
    /// Za posao koji je već u redu to je „Close“: nestaje iz centra, ostaje u redu. Za
    /// kopiju posla iz reda „Discard Changes“: posao u redu ostaje kakav je bio.
    pub(super) fn remove_work(&self) {
        let Some(group) = self.work() else { return };
        let queued = self.imp().work_queued.get();
        let from_queue = self.imp().work_origin.get().is_some();
        let fork = self.imp().work_fork_of.borrow().is_some();
        self.release_work(false, false);
        if from_queue && !queued {
            self.toast(&format!("Removed from the queue: {}", group.title()));
        } else if fork {
            self.toast(&format!("Changes discarded — “{}” stays in the queue as it was", group.title()));
        }
    }

    /// Prikazani posao je uklonjen iz reda (Delete / Clear All u Queue tabu) — opet je
    /// običan posao u radu (Add to Queue ga vraća).
    pub(super) fn work_left_queue(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else { return };
        if !imp.work_queued.get() || self.queue_position(&group).is_some() {
            return;
        }
        imp.work_queued.set(false);
        for (item, id) in imp.work_watch.take() {
            item.disconnect(id);
        }
        group.reset_encode();
        self.update_work_buttons();
        self.update_job_bar();
    }

    /// Dugmad trake posla: Remove / Add to Queue, ili Close / In the Queue za posao u redu.
    fn update_work_buttons(&self) {
        let imp = self.imp();
        if imp.work_queued.get() {
            imp.job_remove.set_label("Close");
            imp.job_remove.set_tooltip_text(Some("Close this view — the job stays in the queue (remove it in the Queue tab)"));
            imp.job_queue.set_label("In the Queue");
            imp.job_queue.set_tooltip_text(Some(
                "A change here starts an edited copy — Add to Queue then updates the queued job (not while it is being encoded)",
            ));
        } else if let Some(original) = imp.work_fork_of.borrow().as_ref() {
            // Kopija posla iz reda: Add to Queue zamenjuje original (završen ostaje zapis).
            imp.job_remove.set_label("Discard Changes");
            imp.job_remove.set_tooltip_text(Some("Drop these changes — the queued job stays as it was"));
            imp.job_queue.set_label("Add to Queue");
            imp.job_queue.set_tooltip_text(Some(if original.is_done() {
                "Add the edited copy to the queue as a new job — the finished one stays (Ctrl+Enter)"
            } else {
                "Replace the queued job with these settings, at the same place in the queue (Ctrl+Enter)"
            }));
        } else {
            imp.job_remove.set_label("Remove");
            imp.job_remove.set_tooltip_text(Some(if imp.work_origin.get().is_some() {
                "Remove this job from the queue"
            } else {
                "Close this job without adding it to the queue"
            }));
            imp.job_queue.set_label("Add to Queue");
            imp.job_queue.set_tooltip_text(Some("Freeze these settings and add the job to the queue (Ctrl+Enter)"));
        }
    }

    /// Kartice Video / Tracks / Output se zaključavaju dok se posao enkodira — izmena tada
    /// ne bi imala efekta. Zaključane su samo kontrole koje menjaju podešavanja; skrol,
    /// izbor trake u tabeli i spisak poglavlja rade (korisnik 2026-11-29: ranije je cela
    /// kartica bila neaktivna, pa ni skrol nije radio). Kartice se grade iznova (lenjo).
    fn set_job_pages_locked(&self, locked: bool) {
        let imp = self.imp();
        if imp.pages_locked.replace(locked) == locked {
            return;
        }
        if self.work().is_some_and(|g| g.template().and_then(|t| t.info()).is_some()) {
            imp.pages_stale.replace(super::job_pages::JOB_PAGES.to_vec());
            imp.output_preview.replace(None);
            if let Some(name) = imp.view_stack.visible_child_name() {
                self.build_stale_page(&name);
            }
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
                // Kartica Output prikazuje procenu (stiže sa probnim enkodom).
                self.update_output_preview();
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
        // Kartica posla se gradi tek kad se prikaže (vidi `refresh_job_pages`). Signal stiže
        // pre iscrtavanja, pa se stara (zastarela) kartica ne vidi.
        self.imp().view_stack.connect_visible_child_name_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |stack| {
                if let Some(name) = stack.visible_child_name() {
                    win.build_stale_page(&name);
                }
            }
        ));
    }

    /// Traka posla (0.15.0, korisnik: „sitno i nepregledno“): red 1 = šta će izaći +
    /// procena veličine; red 2 = napomene kao neutralne oznake (bez žutih trouglova,
    /// objašnjenje u tooltip-u) i stanje (analiza / enkod). Stanje pojedinih merenja
    /// (crop, interlace, šum, kvalitet) je u kartici Analysis u Overview-u.
    pub(super) fn update_job_bar(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else { return };
        let template = group.template();
        let info = template.as_ref().and_then(|t| t.info());
        let settings = group.current_settings();

        // ---- red 1: izlaz
        let mut summary = match &info {
            Some(info) => crate::encode::plan::describe(info, &settings),
            None if template.as_ref().is_some_and(|t| t.state() == ItemState::Error) => "The file could not be read".into(),
            None => "Reading the file…".into(),
        };
        if let (Some(info), Some(t)) = (&info, &template) {
            if let (Some(e), Some(r)) = (t.analysis().and_then(|a| a.estimate), crate::encode::plan::resolve(info, &settings)) {
                if e.key == crate::encode::plan::video_key(&r.video) {
                    if let Some((video, audio)) = super::preview::estimate_bytes(&e, info, &r) {
                        summary.push_str(&format!("  →  ≈ {}", format_size((video + audio) as u64)));
                    }
                }
            }
        }
        imp.job_status.set_label(&summary);

        // ---- red 2: stanje — enkod (posao u redu) ili analiza. Napomene o izvoru
        // (DV, promenljiv AR) su u kartici Analysis, ne ovde (korisnik 2026-11-27).
        let mut locked = false;
        let mut progress = None;
        let mut state: Option<(bool, String)> = None; // (spinner, tekst)
        if imp.work_queued.get() {
            let items = group.items();
            // Posao iz reda se menja kao kopija (`fork_queued_work`) — zaključan je samo
            // dok se enkodira.
            locked = items.iter().any(|i| i.encode_state().is_active());
            let active = items.iter().find(|i| i.encode_state().is_active());
            if let Some(i) = active {
                progress = Some(i.progress());
            }
            let text = items.iter().map(|i| i.encode_text()).find(|t| !t.is_empty());
            state = Some((
                false,
                match text {
                    Some(t) => format!("In the queue · {t}"),
                    None => "In the queue · waiting for Start Queue".into(),
                },
            ));
        }
        // „Analyzing…“ je izbačeno (korisnik 2026-11-28): red se pojavljivao i nestajao
        // dok analiza radi i pomerao ceo sadržaj iznad. Stanje analize je spinner u
        // zaglavlju kartice Analysis.
        // Red stanja je UVEK tu, a traka napretka uvek zauzima svoje mesto (providna dok
        // se ne enkodira) — traka posla je iste visine u svakom stanju, bez „disanja“
        // (korisnik 2026-11-28).
        let (spin, text) = state.unwrap_or((false, "Not in the queue yet · Add to Queue when the settings are ready".into()));
        imp.job_state.set_visible(true);
        imp.job_spinner.set_visible(spin);
        imp.job_state_label.set_text(&text);
        imp.job_progress.set_visible(true);
        imp.job_progress.set_opacity(if progress.is_some() { 1.0 } else { 0.0 });
        imp.job_progress.set_fraction(progress.unwrap_or(0.0));
        self.set_job_pages_locked(locked);
        self.update_analysis_actions();
        let readable = group.items().iter().any(|i| i.state() != ItemState::Error);
        // Dok se ovaj posao enkodira: Stop / Pause (Resume). Close je tada bez svrhe — nov
        // video se otvara iz Files / Recent i ionako zameni prikaz (korisnik 2026-11-29).
        let encoding_here = imp.work_queued.get() && group.items().iter().any(|i| i.encode_state() == EncodeState::Encoding);
        if encoding_here && imp.running.borrow().is_some() {
            let paused = self.is_encode_paused();
            imp.job_queue.set_label(if paused { "Resume" } else { "Pause" });
            imp.job_queue.set_action_name(Some("win.pause-queue"));
            imp.job_queue.set_tooltip_text(Some(if paused { "Continue encoding" } else { "Pause encoding — nothing is lost" }));
            imp.job_queue.set_sensitive(true);
            imp.job_remove.set_label("Stop");
            imp.job_remove.set_action_name(Some("win.stop-queue"));
            imp.job_remove.set_tooltip_text(Some("Stop encoding — the partial output is deleted, the job starts over next time"));
            imp.job_remove.add_css_class("destructive-action");
        } else {
            imp.job_queue.set_action_name(Some("win.job-add-to-queue"));
            imp.job_remove.set_action_name(Some("win.job-remove"));
            imp.job_remove.remove_css_class("destructive-action");
            self.update_work_buttons();
            imp.job_queue.set_sensitive(readable && !imp.work_queued.get());
        }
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

