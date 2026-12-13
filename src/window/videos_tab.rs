//! Tab **Videos** (korisnik 2026-11-30, umesto Info): svi otvoreni videi — ceo folder,
//! nekoliko fajlova, Recent. Svaki je svoj posao sa svojim podešavanjima: izmena se
//! upisuje u posao odmah, pa se pri prelasku na drugi video ništa ne gubi (bez dijaloga
//! „Keep Changes?“). Jedan klik = video u centru. Posao poslat u red ostaje u listi sa
//! oznakom (isti objekat kao u Queue tabu). Lista se ne čuva između pokretanja (svaki
//! start je čist) — zatvaranje pita kad postoje izmene koje nisu u redu.
//!
//! Red: naslov (očišćeno ime), činjenice o izvoru, stanje desno (analiza / Edited /
//! In queue / napredak / Done). Izabran red prikazuje i Audio / Subs — prva traka +
//! „+2 ▸“, klik raširi ceo spisak.

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone, pango};

use super::{Window, placeholder_row};
use crate::{
    catalog,
    media::{MediaInfo, probe::codec_display},
    queue::{EncodeState, ItemState, JobGroup, QueueItem},
    util::{format_duration, format_size},
};

/// Izgrađen red taba Videos (stanje se menja na mestu — `refresh_video_rows`).
#[derive(Debug)]
pub(super) struct VideoRow {
    group: JobGroup,
    row: gtk::ListBoxRow,
    facts: gtk::Label,
    state: gtk::Label,
    spinner: adw::Spinner,
    /// Sivo „i“: šta Apply Settings nije moglo da prenese (`QueueItem.deviation`).
    note: gtk::Image,
    /// Sezona (folder + broj) — zaglavlje grupe u listi; naslov zaglavlja.
    season: Option<(std::path::PathBuf, u32, String)>,
    details: gtk::Revealer,
    /// Detalji su izgrađeni za ovaj ffprobe (gradi se jednom, kad stigne).
    details_built: std::cell::Cell<bool>,
    /// Napredak enkoda → stanje reda; skida se pri ponovnoj gradnji liste.
    handlers: Vec<(QueueItem, glib::SignalHandlerId)>,
}

impl Window {
    pub(super) fn videos(&self) -> &gio::ListStore {
        self.imp().videos.get().expect("videos nije inicijalizovan")
    }

    pub(super) fn video_groups(&self) -> Vec<JobGroup> {
        self.videos().iter::<JobGroup>().filter_map(Result::ok).collect()
    }

    pub(super) fn video_position(&self, group: &JobGroup) -> Option<u32> {
        self.videos().find(group)
    }

    pub(super) fn setup_videos_tab(&self) {
        let imp = self.imp();
        let store = gio::ListStore::new::<JobGroup>();
        imp.videos.set(store.clone()).expect("setup se poziva jednom");
        store.connect_items_changed(clone!(
            #[weak(rename_to = win)]
            self,
            move |_, _, _, _| win.videos_changed()
        ));
        imp.videos_list.connect_row_activated(clone!(
            #[weak(rename_to = win)]
            self,
            move |_, row| win.open_video(row.index() as u32)
        ));
        // Delete na izabranom videu = ukloni iz liste.
        let keys = gtk::ShortcutController::new();
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Delete|KP_Delete"),
            Some(gtk::CallbackAction::new(clone!(
                #[weak(rename_to = win)]
                self,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    if let Some(row) = win.imp().videos_list.selected_row() {
                        win.video_remove(row.index() as u32);
                    }
                    glib::Propagation::Stop
                }
            ))),
        ));
        imp.videos_list.add_controller(keys);
        // Zaglavlje sezone iznad prve epizode (bar dve epizode iste sezone u istom folderu).
        imp.videos_list.set_header_func(clone!(
            #[weak(rename_to = win)]
            self,
            move |row, before| {
                let rows = win.imp().video_rows.borrow();
                let key = |r: &gtk::ListBoxRow| rows.get(r.index() as usize).and_then(|v| v.season.clone());
                let Some((folder, season, title)) = key(row) else {
                    row.set_header(None::<&gtk::Widget>);
                    return;
                };
                let same = |k: &Option<(std::path::PathBuf, u32, String)>| {
                    k.as_ref().is_some_and(|(f, s, _)| *f == folder && *s == season)
                };
                let first = !before.is_some_and(|b| same(&key(b)));
                let members: Vec<&VideoRow> = rows.iter().filter(|r| same(&r.season)).collect();
                if !first || members.len() < 2 {
                    row.set_header(None::<&gtk::Widget>);
                    return;
                }
                let queued = members.iter().filter(|r| win.queue_position(&r.group).is_some()).count();
                row.set_header(Some(&season_header(&title, members.len(), queued)));
            }
        ));
        imp.videos_list.set_placeholder(Some(&placeholder_row(
            "Double-click a video in Files, add a folder or drop videos on the window — each video keeps its own settings",
        )));
        self.videos_changed();
    }

    /// Lista iznova (dodavanje / uklanjanje / redosled), pa zaglavlje i izbor.
    fn videos_changed(&self) {
        let imp = self.imp();
        for r in imp.video_rows.take() {
            for (item, id) in r.handlers {
                item.disconnect(id);
            }
        }
        super::queue_tab::drop_row_menus(&*imp.videos_list);
        imp.videos_list.remove_all();
        let groups = self.video_groups();
        let mut rows = Vec::with_capacity(groups.len());
        for (pos, group) in groups.iter().enumerate() {
            let r = self.video_row(group, pos as u32);
            imp.videos_list.append(&r.row);
            rows.push(r);
        }
        imp.video_rows.replace(rows);
        imp.videos_list.invalidate_headers();
        self.refresh_video_rows();
        self.update_job_nav();
    }

    /// Stanje svih redova (posle ffprobe-a, analize, izmene, promene reda, enkoda) —
    /// na mestu, bez ponovne gradnje (skrol i fokus ostaju).
    pub(super) fn refresh_video_rows(&self) {
        let imp = self.imp();
        let work = self.work();
        let queued: Vec<JobGroup> = self.queued_groups();
        let mut unqueued = 0;
        for r in imp.video_rows.borrow().iter() {
            let item = r.group.items().into_iter().next();
            let in_queue = queued.contains(&r.group);
            if !in_queue {
                unqueued += 1;
            }
            let Some(item) = item else { continue };
            r.facts.set_label(&facts_line(&item));
            let note = item.deviation();
            r.note.set_visible(!note.is_empty());
            r.note.set_tooltip_text(Some(&format!("Apply Settings could not copy everything to this video:\n{note}")));
            let (busy, text, class) = row_state(&r.group, &item, in_queue);
            r.spinner.set_visible(busy);
            r.state.set_label(&text);
            for c in ["accent", "success", "error", "dim-label"] {
                r.state.remove_css_class(c);
            }
            r.state.add_css_class(class);
            if !r.details_built.get() {
                if let Some(info) = item.info() {
                    r.details.set_child(Some(&self.track_details(&info)));
                    r.details_built.set(true);
                }
            }
            r.details.set_reveal_child(work.as_ref() == Some(&r.group) && r.details_built.get());
        }
        let n = imp.video_rows.borrow().len();
        imp.videos_count.set_label(&match (n, n - unqueued) {
            (0, _) => String::new(),
            (n, 0) => format!("{n} video{}", if n == 1 { "" } else { "s" }),
            (n, q) => format!("{n} video{} · {q} queued", if n == 1 { "" } else { "s" }),
        });
        imp.videos_page.set_badge_number(unqueued as u32);
        imp.videos_clear.set_sensitive(n > 0);
        imp.videos_queue_all.set_sensitive(unqueued > 0);
        self.sync_videos_selection();
        // Broj poslatih u red u zaglavlju sezone.
        imp.videos_list.invalidate_headers();
    }

    /// Red prikazanog videa je izabran (ostali ne).
    pub(super) fn sync_videos_selection(&self) {
        let list = &self.imp().videos_list;
        let row = self.work().and_then(|g| self.video_position(&g)).and_then(|p| list.row_at_index(p as i32));
        match row {
            Some(r) if list.selected_row().as_ref() != Some(&r) => list.select_row(Some(&r)),
            Some(_) => {}
            None => list.unselect_all(),
        }
    }

    fn video_row(&self, group: &JobGroup, pos: u32) -> VideoRow {
        let item = group.items().into_iter().next();
        let title = gtk::Label::builder()
            .label(item.as_ref().map(video_title).unwrap_or_else(|| group.title()))
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::Middle)
            .css_classes(["heading"])
            .build();
        let spinner = adw::Spinner::builder().width_request(14).height_request(14).visible(false).build();
        let state = gtk::Label::builder().css_classes(["caption"]).build();
        let note = gtk::Image::builder().icon_name("dialog-information-symbolic").visible(false).css_classes(["dim-label"]).build();
        let header = gtk::Box::builder().spacing(6).build();
        header.append(&title);
        header.append(&note);
        header.append(&spinner);
        header.append(&state);
        let season = item.as_ref().and_then(|i| season_of(&i.path_buf()));

        let facts = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption", "numeric"])
            .build();
        let details = gtk::Revealer::builder().transition_type(gtk::RevealerTransitionType::SlideDown).build();

        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(4)
            .margin_end(4)
            .build();
        body.append(&header);
        body.append(&facts);
        body.append(&details);
        let row = gtk::ListBoxRow::builder().child(&body).build();

        // Tooltip: puno ime izvora, folder.
        if let Some(item) = &item {
            let path = item.path_buf();
            let name = crate::media::bluray::display_name(&path)
                .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            let folder = crate::encode::plan::source_dir(&path).to_string_lossy().into_owned();
            super::set_name_path_tooltip(row.upcast_ref(), &name, &folder);
        }

        let target = pos.to_variant();
        let entry = |label: &str, action: &str| {
            let i = gio::MenuItem::new(Some(label), None);
            i.set_action_and_target_value(Some(action), Some(&target));
            i
        };
        let menu = gio::Menu::new();
        let open = gio::Menu::new();
        open.append_item(&entry("_Open", "win.video-open"));
        if self.queue_position(group).is_none() {
            open.append_item(&entry("_Add to Queue", "win.video-queue"));
        }
        menu.append_section(None, &open);
        let apply = gio::Menu::new();
        apply.append_item(&entry("_Apply These Settings to Other Videos…", "win.video-apply"));
        menu.append_section(None, &apply);
        let remove = gio::Menu::new();
        remove.append_item(&entry("_Remove from List", "win.video-remove"));
        menu.append_section(None, &remove);
        super::queue_tab::attach_context_menu(row.upcast_ref(), menu.upcast());

        let mut handlers = Vec::new();
        if let Some(item) = &item {
            for prop in ["progress", "encode-state"] {
                let id = item.connect_notify_local(
                    Some(prop),
                    clone!(
                        #[weak(rename_to = win)]
                        self,
                        move |_, _| win.refresh_video_rows()
                    ),
                );
                handlers.push((item.clone(), id));
            }
        }

        VideoRow {
            group: group.clone(),
            row,
            facts,
            state,
            spinner,
            note,
            season,
            details,
            details_built: std::cell::Cell::new(false),
            handlers,
        }
    }

    /// Audio / Subs izabranog videa: prva traka + „+2 ▸“, klik raširi spisak.
    fn track_details(&self, info: &MediaInfo) -> gtk::Box {
        let imp = self.imp();
        let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).margin_top(6).build();
        let (audio_open, subs_open) = imp.videos_tracks_open.get();
        let audio: Vec<String> = info.audio.iter().map(audio_line).collect();
        let subs: Vec<String> = info.subtitles.iter().map(subtitle_line).collect();
        body.append(&self.track_line("Audio", audio, audio_open, true));
        body.append(&self.track_line("Subs", subs, subs_open, false));
        body
    }

    fn track_line(&self, key: &str, lines: Vec<String>, open: bool, audio: bool) -> gtk::Box {
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let key_label = gtk::Label::builder().label(key).xalign(0.0).width_chars(6).css_classes(["dim-label", "caption"]).build();
        let first = gtk::Label::builder()
            .label(lines.first().map(String::as_str).unwrap_or("none"))
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["caption"])
            .build();
        let line = gtk::Box::builder().spacing(6).build();
        line.append(&key_label);
        line.append(&first);
        if lines.len() <= 1 {
            line.set_margin_start(6);
            line.set_margin_end(6);
            outer.append(&line);
            return outer;
        }
        let more = gtk::Label::builder().label(format!("+{}", lines.len() - 1)).css_classes(["dim-label", "caption", "numeric"]).build();
        let arrow = gtk::Image::from_icon_name(if open { "pan-down-symbolic" } else { "pan-end-symbolic" });
        line.append(&more);
        line.append(&arrow);
        let button = gtk::ToggleButton::builder()
            .child(&line)
            .active(open)
            .tooltip_text(if open { "Hide the other tracks" } else { "Show all tracks" })
            .css_classes(["flat", "video-tracks-toggle"])
            .build();
        let rest = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).margin_start(62).margin_bottom(2).build();
        for l in lines.iter().skip(1) {
            rest.append(
                &gtk::Label::builder()
                    .label(l)
                    .xalign(0.0)
                    .ellipsize(pango::EllipsizeMode::End)
                    .css_classes(["caption"])
                    .build(),
            );
        }
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .reveal_child(open)
            .child(&rest)
            .build();
        button.connect_toggled(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            revealer,
            #[weak]
            arrow,
            move |b| {
                let open = b.is_active();
                revealer.set_reveal_child(open);
                arrow.set_icon_name(Some(if open { "pan-down-symbolic" } else { "pan-end-symbolic" }));
                b.set_tooltip_text(Some(if open { "Hide the other tracks" } else { "Show all tracks" }));
                let (a, s) = win.imp().videos_tracks_open.get();
                win.imp().videos_tracks_open.set(if audio { (open, s) } else { (a, open) });
            }
        ));
        outer.append(&button);
        outer.append(&revealer);
        outer
    }

    // ------------------------------------------------------------ akcije

    /// Klik na video u listi: u centru, sa svojim podešavanjima.
    pub(super) fn open_video(&self, pos: u32) {
        let Some(group) = self.videos().item(pos).and_downcast::<JobGroup>() else { return };
        self.show_group(group);
        self.imp().split_view.set_show_content(true);
    }

    /// Desni klik → Add to Queue (bez otvaranja).
    pub(super) fn video_queue(&self, pos: u32) {
        let Some(group) = self.videos().item(pos).and_downcast::<JobGroup>() else { return };
        if self.work().as_ref() == Some(&group) {
            self.queue_work();
            return;
        }
        if self.queue_position(&group).is_some() {
            return;
        }
        group.freeze();
        group.reset_encode();
        self.queue().append(&group);
        self.toast(&format!("Added to queue: {}", group.title()));
    }

    /// Ukloni video iz liste (posao u redu ostaje u redu).
    pub(super) fn video_remove(&self, pos: u32) {
        let Some(group) = self.videos().item(pos).and_downcast::<JobGroup>() else { return };
        if self.work().as_ref() == Some(&group) {
            self.remove_work();
        } else {
            self.videos().remove(pos);
            // Poslednji video uklonjen → nazad na Files (korisnik 2026-11-30).
            if self.videos().n_items() == 0 {
                self.show_sidebar_tab("files");
            }
        }
    }

    /// Remove All: lista se prazni (posao u redu ostaje u redu); potvrda kad ima izmena.
    pub(super) fn confirm_clear_videos(&self) {
        let n = self.videos().n_items();
        if n == 0 {
            return;
        }
        let unsaved = self.unsaved_videos();
        if unsaved == 0 {
            self.clear_videos();
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading("Remove All Videos?")
            .body(format!(
                "{unsaved} video{} {} changed settings that are not in the queue — they will be lost. Jobs in the queue stay there.",
                if unsaved == 1 { "" } else { "s" },
                if unsaved == 1 { "has" } else { "have" }
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("remove", "_Remove All")]);
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.connect_response(
            Some("remove"),
            clone!(
                #[weak(rename_to = win)]
                self,
                move |_, _| win.clear_videos()
            ),
        );
        dialog.present(Some(self));
    }

    fn clear_videos(&self) {
        let shown = self.work().is_some_and(|g| self.video_position(&g).is_some());
        self.videos().remove_all();
        if shown {
            self.close_work();
        }
        // Prazna lista → nazad na Files, odakle se dodaju novi videi (korisnik 2026-11-30).
        self.show_sidebar_tab("files");
    }

    /// Add All to Queue: svaki video koji nije u redu, sa svojim podešavanjima.
    pub(super) fn queue_all_videos(&self) {
        let work = self.work();
        let mut added = 0;
        for group in self.video_groups() {
            if self.queue_position(&group).is_some() {
                continue;
            }
            // Kopija posla iz reda (izmena u toku) ide kroz Add to Queue (menja original).
            if work.as_ref() == Some(&group) {
                self.queue_work();
                added += 1;
                continue;
            }
            group.freeze();
            group.reset_encode();
            self.queue().append(&group);
            added += 1;
        }
        if added > 0 {
            self.toast(&format!("Added to queue: {added} video{}", if added == 1 { "" } else { "s" }));
        }
    }

    /// ‹ › u zaglavlju posla (Alt+Page Up / Down): prethodni / sledeći video iz liste
    /// kojoj posao pripada (Videos, inače Queue).
    pub(super) fn step_video(&self, delta: i32) {
        let Some(group) = self.work() else { return };
        let (list, pos) = match self.video_position(&group) {
            Some(p) => (self.videos().clone(), p),
            None => match self.queue_position(&group) {
                Some(p) => (self.queue().clone(), p),
                None => return,
            },
        };
        let next = pos as i64 + delta as i64;
        if next < 0 || next >= list.n_items() as i64 {
            return;
        }
        let Some(g) = list.item(next as u32).and_downcast::<JobGroup>() else { return };
        if list == *self.videos() {
            self.show_group(g);
        } else {
            self.edit_queued(next as u32);
        }
    }

    /// „‹ 3 / 8 ›“: pozicija u listi kojoj posao pripada.
    pub(super) fn update_job_nav(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else {
            imp.job_nav.set_visible(false);
            imp.job_apply.set_visible(false);
            return;
        };
        // Apply: kad u listi Videos ima drugih videa.
        let others = self.video_groups().iter().any(|g| *g != group);
        imp.job_apply.set_visible(others);
        let (pos, n) = match self.video_position(&group) {
            Some(p) => (p, self.videos().n_items()),
            None => match self.queue_position(&group) {
                Some(p) => (p, self.queue().n_items()),
                None => {
                    imp.job_nav.set_visible(false);
                    return;
                }
            },
        };
        imp.job_nav.set_visible(n > 1);
        imp.job_position.set_label(&format!("{} / {n}", pos + 1));
        self.action_set_enabled("win.prev-video", pos > 0);
        self.action_set_enabled("win.next-video", pos + 1 < n);
    }

    /// Videi čije izmene nisu u redu (zatvaranje aplikacije / Remove All pitaju).
    pub(super) fn unsaved_videos(&self) -> usize {
        let mut n = self
            .video_groups()
            .iter()
            .filter(|g| self.queue_position(g).is_none() && !g.is_done() && g.settings().has_edits())
            .count();
        // Izmenjena kopija posla iz reda koja nije u listi Videos (otvorena iz Queue taba).
        if let Some(w) = self.work() {
            if self.imp().work_fork_of.borrow().is_some() && self.video_position(&w).is_none() {
                n += 1;
            }
        }
        n
    }

    pub(super) fn confirm_close_with_edits(&self) {
        let n = self.unsaved_videos();
        let dialog = adw::AlertDialog::builder()
            .heading("Close Recast?")
            .body(format!(
                "{n} video{} {} changed settings that are not in the queue. They are not kept after closing.",
                if n == 1 { "" } else { "s" },
                if n == 1 { "has" } else { "have" }
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("close", "_Close Anyway")]);
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
        dialog.connect_response(
            Some("close"),
            clone!(
                #[weak(rename_to = win)]
                self,
                move |_, _| {
                    win.imp().force_close_edits.set(true);
                    win.close();
                }
            ),
        );
        dialog.present(Some(self));
    }
}

// ------------------------------------------------------------ sezone

/// Epizoda (SxxEyy u imenu) → (folder, sezona, „The Test Show · Season 1“).
fn season_of(path: &std::path::Path) -> Option<(std::path::PathBuf, u32, String)> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    let (season, _) = crate::media::scan::episode_tag(&name)?;
    let (title, year, _) = crate::encode::naming::parse_name(&crate::encode::plan::clean_stem(path));
    let mut show = title.join(" ");
    if let Some(y) = year {
        show.push_str(&format!(" ({y})"));
    }
    let header = if show.is_empty() { format!("Season {season}") } else { format!("{show} · Season {season}") };
    Some((path.parent()?.to_path_buf(), season, header))
}

/// Zaglavlje grupe u listi: „The Test Show · Season 1     8 episodes · 3 queued“.
fn season_header(title: &str, n: usize, queued: usize) -> gtk::Box {
    let b = gtk::Box::builder().spacing(8).margin_top(10).margin_bottom(4).margin_start(10).margin_end(10).build();
    let icon = gtk::Image::from_icon_name("folder-videos-symbolic");
    icon.add_css_class("accent");
    let label = gtk::Label::builder()
        .label(title)
        .xalign(0.0)
        .hexpand(true)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(["caption-heading"])
        .build();
    let count = gtk::Label::builder()
        .label(if queued > 0 { format!("{n} episodes · {queued} queued") } else { format!("{n} episodes") })
        .css_classes(["dim-label", "caption", "numeric"])
        .build();
    b.append(&icon);
    b.append(&label);
    b.append(&count);
    b
}

impl Window {
    /// Desni klik na video → Apply These Settings to Other Videos…
    pub(super) fn video_apply(&self, pos: u32) {
        if let Some(g) = self.videos().item(pos).and_downcast::<JobGroup>() {
            self.apply_settings_dialog(g);
        }
    }

    /// „Apply Settings“: ručne izmene ovog videa na druge iz liste (podrazumevano epizode
    /// iste sezone), po želji i u red. Auto vrednosti ostaju Auto (mere se na svakom videu).
    pub(super) fn apply_settings_dialog(&self, source: JobGroup) {
        use crate::queue::apply::{self, Part};
        let Some(src_info) = source.template().and_then(|t| t.info()) else {
            self.toast("The video has not been read yet");
            return;
        };
        let src_settings = source.settings();
        let src_title = source.template().map(|t| video_title(&t)).unwrap_or_else(|| source.title());
        let src_season = source.template().and_then(|t| season_of(&t.path_buf())).map(|(f, s, _)| (f, s));
        let targets: Vec<JobGroup> = self.video_groups().into_iter().filter(|g| *g != source).collect();
        if targets.is_empty() {
            self.toast("There are no other videos in the list");
            return;
        }

        // ---- šta
        let parts_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let mut part_checks: Vec<(Part, gtk::CheckButton)> = Vec::new();
        for part in Part::ALL {
            let desc = apply::describe(&src_settings, &src_info, part);
            let check = gtk::CheckButton::builder().valign(gtk::Align::Center).active(!desc.is_empty() && part != Part::Crop).build();
            let row = adw::ActionRow::builder().use_markup(false).subtitle_lines(2).build();
            row.set_title(part.title());
            row.set_subtitle(&if desc.is_empty() {
                "Auto (suggestions)".to_string()
            } else {
                desc.join(" · ")
            });
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            parts_list.append(&row);
            part_checks.push((part, check));
        }

        // ---- na koje
        let targets_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let mut target_checks: Vec<(JobGroup, gtk::CheckButton)> = Vec::new();
        // Širina dijaloga: najduže ime cilja u jednom redu (+ checkbox, margine reda i
        // dijaloga), 500–700 px; duže ime se skraćuje u sredini (ceo naziv u tooltip-u).
        let measure = |t: &str| self.create_pango_layout(Some(t)).pixel_size().0;
        let mut widest = 0;
        for g in &targets {
            let item = g.template();
            let skipped = g.is_encoding() || g.is_done();
            let queued = self.queue_position(g).is_some();
            let same_season = src_season.is_some()
                && item.as_ref().and_then(|t| season_of(&t.path_buf())).map(|(f, s, _)| (f, s)) == src_season;
            let check = gtk::CheckButton::builder()
                .valign(gtk::Align::Center)
                .active(same_season && !skipped)
                .sensitive(!skipped)
                .build();
            let row = adw::ActionRow::builder().use_markup(false).title_lines(1).build();
            let title = item.as_ref().map(video_title).unwrap_or_else(|| g.title());
            widest = widest.max(measure(&title));
            row.set_title(&title);
            row.set_tooltip_text(Some(&title));
            ellipsize_title_middle(&row);
            let state = if g.is_encoding() {
                "being encoded — skipped"
            } else if g.is_done() {
                "already encoded — skipped"
            } else if queued {
                "in the queue — the queued job is updated"
            } else if g.settings().has_edits() {
                "has its own changes — replaced for the chosen parts"
            } else {
                ""
            };
            if !state.is_empty() {
                row.set_subtitle(state);
            }
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            row.set_sensitive(!skipped);
            targets_list.append(&row);
            target_checks.push((g.clone(), check));
        }
        let targets_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            // Lista „To“ uzima koliko prozor dozvoljava (ostatak dijaloga ≈ 720 px), da
            // prekidač i dugmad ostanu vidljivi bez skrola celog dijaloga.
            .min_content_height((self.height() - 720).clamp(120, 400))
            .max_content_height((self.height() - 720).clamp(120, 400))
            .child(&targets_list)
            .build();

        let queue_row = adw::SwitchRow::builder()
            .title("Add Them to the Queue")
            .subtitle("Videos where everything was copied")
            .active(true)
            .build();
        let queue_list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        queue_list.append(&queue_row);

        let heading = |t: &str| gtk::Label::builder().label(t).xalign(0.0).css_classes(["heading"]).build();
        // Šire nego podrazumevani AlertDialog (korisnik 2026-11-30: „neka diše“) — vidi
        // `widest`; na uskom prozoru koliko stane.
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(8)
            .width_request((widest + 110).clamp(500, 700).min(self.width() - 120).max(300))
            .build();
        body.append(&heading("What"));
        body.append(&parts_list);
        let to = heading("To");
        to.set_margin_top(8);
        body.append(&to);
        body.append(&targets_scroll);
        let q = gtk::Box::builder().margin_top(8).build();
        queue_list.set_hexpand(true);
        q.append(&queue_list);
        body.append(&q);

        let dialog = adw::AlertDialog::builder()
            .heading("Apply Settings")
            .body(format!(
                "From “{src_title}”. Only changed values are copied — the suggestions (crop, film grain, quality from the analysis) are measured on each video."
            ))
            .extra_child(&body)
            .prefer_wide_layout(true)
            .close_response("cancel")
            .default_response("apply")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("apply", "_Apply")]);
        dialog.set_response_appearance("apply", adw::ResponseAppearance::Suggested);

        let part_checks = std::rc::Rc::new(part_checks);
        let target_checks = std::rc::Rc::new(target_checks);
        let update = {
            let (dialog, parts, targets) = (dialog.downgrade(), part_checks.clone(), target_checks.clone());
            move || {
                let Some(dialog) = dialog.upgrade() else { return };
                let n = targets.iter().filter(|(_, c)| c.is_active()).count();
                let any_part = parts.iter().any(|(_, c)| c.is_active());
                dialog.set_response_label(
                    "apply",
                    &match n {
                        0 => "_Apply".to_string(),
                        1 => "_Apply to 1 Video".into(),
                        n => format!("_Apply to {n} Videos"),
                    },
                );
                dialog.set_response_enabled("apply", n > 0 && any_part);
            }
        };
        update();
        for (_, c) in part_checks.iter() {
            let update = update.clone();
            c.connect_toggled(move |_| update());
        }
        for (_, c) in target_checks.iter() {
            let update = update.clone();
            c.connect_toggled(move |_| update());
        }

        dialog.connect_response(
            Some("apply"),
            clone!(
                #[weak(rename_to = win)]
                self,
                #[weak]
                queue_row,
                move |_, _| {
                    let parts: Vec<Part> = part_checks.iter().filter(|(_, c)| c.is_active()).map(|(p, _)| *p).collect();
                    let chosen: Vec<JobGroup> = target_checks.iter().filter(|(_, c)| c.is_active()).map(|(g, _)| g.clone()).collect();
                    win.apply_settings(&src_settings, &src_info, &chosen, &parts, queue_row.is_active());
                }
            ),
        );
        dialog.present(Some(self));
    }

    fn apply_settings(
        &self,
        src: &crate::queue::settings::JobSettings,
        src_info: &MediaInfo,
        targets: &[JobGroup],
        parts: &[crate::queue::apply::Part],
        to_queue: bool,
    ) {
        let work = self.work();
        let (mut applied, mut queued, mut review) = (0, 0, Vec::new());
        for g in targets {
            let Some(item) = g.template() else { continue };
            let Some(info) = item.info() else {
                item.set_deviation("not read yet — nothing was copied".to_string());
                review.push(video_title(&item));
                continue;
            };
            let mut problems = Vec::new();
            g.update_settings(|s| problems = crate::queue::apply::apply(src, src_info, s, &info, parts));
            item.set_deviation(problems.join("\n"));
            applied += 1;
            if !problems.is_empty() {
                review.push(video_title(&item));
                continue;
            }
            if to_queue && self.queue_position(g).is_none() {
                if work.as_ref() == Some(g) {
                    self.queue_work();
                } else {
                    g.freeze();
                    g.reset_encode();
                    self.queue().append(g);
                }
                queued += 1;
            }
        }
        if work.as_ref().is_some_and(|w| targets.contains(w)) {
            self.refresh_job_pages(true);
            self.update_job_bar();
            self.update_output_preview();
            self.imp().preview.refresh_analysis();
        }
        self.update_queue_header();
        self.refresh_queue_rows();
        self.refresh_video_rows();
        let mut msg = format!("Applied to {applied} video{}", if applied == 1 { "" } else { "s" });
        if queued > 0 {
            msg.push_str(&format!(" · {queued} added to the queue"));
        }
        match review.as_slice() {
            [] => {}
            [one] => msg.push_str(&format!(" · check {one} (i in the list)")),
            many => msg.push_str(&format!(" · {} need a look (i in the list)", many.len())),
        }
        self.toast(&msg);
    }
}

/// Naslov AdwActionRow-a (title-lines 1 skraćuje na kraju) → skraćivanje u sredini, da
/// se vidi i oznaka epizode na kraju imena.
fn ellipsize_title_middle(row: &adw::ActionRow) {
    fn walk(w: &gtk::Widget) -> bool {
        if let Some(l) = w.downcast_ref::<gtk::Label>() {
            if l.has_css_class("title") {
                l.set_ellipsize(pango::EllipsizeMode::Middle);
                return true;
            }
        }
        let mut c = w.first_child();
        while let Some(ch) = c {
            if walk(&ch) {
                return true;
            }
            c = ch.next_sibling();
        }
        false
    }
    walk(row.upcast_ref());
}

// ------------------------------------------------------------ tekstovi

/// Naslov videa: očišćeno ime („The Rings Of Power - S01E03“, „Dune Part Two (2024)“),
/// inače ime fajla.
pub(super) fn video_title(item: &QueueItem) -> String {
    crate::encode::naming::container_title(&item.path_buf()).unwrap_or_else(|| item.title())
}

/// „2160p · HDR10 · DV · 1:11:02 · 48.2 GB“.
fn facts_line(item: &QueueItem) -> String {
    match (item.state(), item.info()) {
        (ItemState::Error, _) => item.error(),
        (_, None) => "Reading the file…".into(),
        (_, Some(info)) => {
            let mut parts = Vec::new();
            if let Some(v) = info.primary_video() {
                parts.push(crate::encode::plan::res_label(v.width, v.height));
                let hdr = &v.hdr;
                if let Some(dv) = &hdr.dolby_vision {
                    parts.push(format!("DV P{}", dv.profile));
                }
                if hdr.hdr10_plus {
                    parts.push("HDR10+".into());
                } else if hdr.transfer == Some(crate::media::probe::Transfer::Pq) {
                    parts.push("HDR10".into());
                } else if hdr.transfer == Some(crate::media::probe::Transfer::Hlg) {
                    parts.push("HLG".into());
                }
                parts.push(codec_display(&v.codec));
            }
            if let Some(d) = info.duration {
                parts.push(format_duration(d));
            }
            if let Some(s) = info.size {
                parts.push(format_size(s));
            }
            parts.join(" · ")
        }
    }
}

/// (spinner, tekst, CSS klasa) — stanje desno u redu.
fn row_state(group: &JobGroup, item: &QueueItem, in_queue: bool) -> (bool, String, &'static str) {
    match item.encode_state() {
        EncodeState::Encoding | EncodeState::Analyzing if in_queue => {
            return (true, format!("{:.0}%", item.progress() * 100.0), "accent");
        }
        EncodeState::Done if in_queue => return (false, "Done".into(), "success"),
        EncodeState::Failed if in_queue => return (false, "Failed".into(), "error"),
        _ => {}
    }
    if item.state() == ItemState::Error {
        return (false, "Can't read".into(), "error");
    }
    let analyzing = item.frames_busy() || !item.analysis_stage().is_empty() || item.quality_run().is_some();
    let (text, class) = if in_queue {
        // Zeleno kao „Done“: video je sređen i poslat u red (korisnik 2026-12-04).
        ("In queue", "success")
    } else if group.settings().has_edits() {
        ("Edited", "accent")
    } else {
        ("", "dim-label")
    };
    (analyzing, text.into(), class)
}

fn language(l: &Option<String>) -> String {
    match l.as_deref() {
        None | Some("und") | Some("") => "Undetermined".into(),
        Some(code) => catalog::language_name(code),
    }
}

/// „English · TrueHD Atmos 7.1“.
fn audio_line(a: &crate::media::probe::AudioStream) -> String {
    let mut s = format!("{} · {} {}", language(&a.language), a.codec_label(), a.channels_label());
    if a.default {
        s.push_str(" · default");
    }
    s
}

/// „Serbian · PGS · forced“.
fn subtitle_line(t: &crate::media::probe::SubtitleStream) -> String {
    let mut s = format!("{} · {}", language(&t.language), codec_display(&t.codec));
    if t.forced {
        s.push_str(" · forced");
    }
    if t.default {
        s.push_str(" · default");
    }
    s
}
