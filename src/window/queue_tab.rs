//! Queue tab: poslovi sa zamrznutim podešavanjima. Red je film ili sezona; sezona se
//! širi strelicom u spisak epizoda (svaka epizoda je svoj posao, sezona se pušta cela).
//! Klik / Enter = prikaži posao u centru (ostaje u redu, izmena pravi kopiju — vidi
//! `Window::fork_queued_work`); desni klik: Encode This Video / Next / Again, Move Up/Down, Remove.

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib, glib::clone, pango};

use super::{Window, placeholder_row};
use crate::{
    queue::{EncodeState, JobGroup, QueueItem},
    util::format_size,
};

impl Window {
    pub(super) fn setup_queue_tab(&self) {
        let imp = self.imp();
        self.queue().connect_items_changed(clone!(
            #[weak(rename_to = win)]
            self,
            move |_, _, _, _| win.queue_changed()
        ));
        imp.queue_list.connect_row_activated(clone!(
            #[weak(rename_to = win)]
            self,
            move |_, row| win.edit_queued(row.index() as u32)
        ));
        // Delete na izabranom poslu = ukloni iz reda.
        let keys = gtk::ShortcutController::new();
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Delete|KP_Delete"),
            Some(gtk::CallbackAction::new(clone!(
                #[weak(rename_to = win)]
                self,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    if let Some(row) = win.imp().queue_list.selected_row() {
                        win.queue_remove(row.index() as u32);
                    }
                    glib::Propagation::Stop
                }
            ))),
        ));
        imp.queue_list.add_controller(keys);
        imp.queue_list.set_placeholder(Some(&placeholder_row(
            "Ctrl+double-click a video or folder in Files to add it here, or click Add to Queue under a job",
        )));
        self.queue_changed();
    }

    /// Posle svake promene reda: lista, brojke u zaglavlju, badge na tabu, ✓ u exploreru.
    pub(super) fn queue_changed(&self) {
        self.work_left_queue();
        self.update_queue_header();
        self.refresh_queue_list(&self.queued_groups());
        self.sync_browser_marks();
        // Oznaka „In queue“ u listi Videos, ‹ › za posao otvoren iz reda.
        self.refresh_video_rows();
        self.update_job_nav();
    }

    /// „9 videos · 125 GB“ u zaglavlju, badge na tabu, dugmad (i posle ffprobe-a).
    pub(super) fn update_queue_header(&self) {
        let imp = self.imp();
        let items: Vec<QueueItem> = self.queued_items();
        let size: u64 = items.iter().filter_map(|i| i.info().and_then(|m| m.size)).sum();
        let n = items.len();
        imp.queue_count.set_label(&match n {
            0 => String::new(),
            1 => "1 video".into(),
            n if size > 0 => format!("{n} videos · {}", format_size(size)),
            n => format!("{n} videos"),
        });
        // Badge: poslovi koji još nisu gotovi.
        let pending = items.iter().filter(|i| !i.encode_state().is_finished()).count();
        imp.queue_page.set_badge_number(pending as u32);
        self.update_queue_controls();
    }

    /// Redovi iznova (meni na desni klik zavisi od stanja enkoda: Pause / Resume / Stop).
    pub(super) fn refresh_queue_rows(&self) {
        self.refresh_queue_list(&self.queued_groups());
    }

    fn refresh_queue_list(&self, groups: &[JobGroup]) {
        let imp = self.imp();
        drop_row_menus(&*imp.queue_list);
        imp.queue_list.remove_all();
        for (pos, group) in groups.iter().enumerate() {
            let row = self.group_row(group, pos as u32, groups.len() as u32);
            imp.queue_list.append(&row);
        }
        // Izabran je posao prikazan u centru (klik na posao ga prikazuje).
        self.sync_queue_selection();
    }

    /// Red posla: naslov, opis („Season 1 · 8 episodes · 64.2 GB“), zamrznuta
    /// podešavanja; sezona ima strelicu i spisak epizoda ispod.
    fn group_row(&self, group: &JobGroup, pos: u32, count: u32) -> gtk::ListBoxRow {
        let title = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(pango::EllipsizeMode::Middle)
            .css_classes(["heading"])
            .build();
        // Ime izlaza (kao File Name u kartici Output); izvor je u tooltip-u reda.
        group.bind_property("output-name", &title, "label").sync_create().build();

        let header = gtk::Box::builder().spacing(6).build();
        header.append(&title);

        let caption = |prop: &str| {
            let l = gtk::Label::builder()
                .xalign(0.0)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                .width_chars(10)
                .css_classes(["dim-label", "caption"])
                .build();
            group.bind_property(prop, &l, "label").sync_create().build();
            l
        };
        let summary = caption("summary");
        let settings = caption("settings-summary");

        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_top(6)
            .margin_bottom(6)
            .margin_start(4)
            .margin_end(4)
            .build();
        body.append(&header);
        // Film: samo podešavanja konverzije i na kraju stanje (podaci o izvoru su u
        // Source Details — korisnik 2026-11-27). Sezona: „Season 1 · 8 episodes“.
        if group.is_season() {
            body.append(&summary);
        }
        body.append(&settings);
        if !group.is_season() {
            if let Some(item) = group.items().first() {
                append_progress(&body, item);
            }
        }

        if group.is_season() {
            let arrow = gtk::ToggleButton::builder()
                .icon_name("pan-end-symbolic")
                .valign(gtk::Align::Center)
                .tooltip_text("Show Episodes")
                .css_classes(["flat", "circular", "expander-toggle"])
                .build();
            group.bind_property("expanded", &arrow, "active").bidirectional().sync_create().build();
            group
                .bind_property("expanded", &arrow, "icon-name")
                .transform_to(|_, open: bool| Some(if open { "pan-down-symbolic" } else { "pan-end-symbolic" }))
                .sync_create()
                .build();
            header.append(&arrow);

            let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).margin_top(4).build();
            for item in group.items() {
                list.append(&self.episode_row(&item));
            }
            let revealer = gtk::Revealer::builder()
                .transition_type(gtk::RevealerTransitionType::SlideDown)
                .child(&list)
                .build();
            group.bind_property("expanded", &revealer, "reveal-child").sync_create().build();
            body.append(&revealer);
        }

        let row = gtk::ListBoxRow::builder().child(&body).build();
        // Tooltip kao red: ime izlaza, folder izlaza, a izvor prigušeno na dnu (računa se
        // pri prikazu — prati izmene podešavanja).
        row.set_has_tooltip(true);
        row.connect_query_tooltip(clone!(
            #[weak]
            group,
            #[upgrade_or]
            false,
            move |_, _, _, _, tooltip| {
                let (name, folder, source) = queue_row_tooltip(&group);
                super::name_path_note_tooltip(tooltip, &name, &folder, Some(&source));
                true
            }
        ));

        let target = pos.to_variant();
        let item = |label: &str, action: &str| {
            let i = gio::MenuItem::new(Some(label), None);
            i.set_action_and_target_value(Some(action), Some(&target));
            i
        };
        let menu = gio::Menu::new();
        // Posao koji se enkodira: Pause / Resume i Stop (vraćanje u rad i uklanjanje su tada blokirani).
        if group.is_encoding() {
            let enc = gio::Menu::new();
            if self.imp().running.borrow().is_some() {
                enc.append(Some(if self.is_encode_paused() { "_Resume Encoding" } else { "_Pause Encoding" }), Some("win.pause-queue"));
            }
            enc.append(Some("_Stop Encoding…"), Some("win.stop-queue"));
            menu.append_section(None, &enc);
        }
        // Samo ovaj posao (Start Queue dole je za ceo red); otvaranje je dvoklik.
        if !group.is_encoding() {
            let encode = gio::Menu::new();
            let label = if self.is_encoding() {
                "_Encode Next"
            } else if group.is_done() {
                "_Encode Again"
            } else {
                "_Encode This Video"
            };
            encode.append_item(&item(label, "win.queue-encode"));
            menu.append_section(None, &encode);
        }
        let order = gio::Menu::new();
        if pos > 0 {
            order.append_item(&item("Move _Up", "win.queue-move-up"));
        }
        if pos + 1 < count {
            order.append_item(&item("Move _Down", "win.queue-move-down"));
        }
        if order.n_items() > 0 {
            menu.append_section(None, &order);
        }
        let remove = gio::Menu::new();
        remove.append_item(&item("_Remove from Queue", "win.queue-remove"));
        menu.append_section(None, &remove);
        attach_context_menu(row.upcast_ref(), menu.upcast());
        row
    }

    /// Epizoda u raširenoj sezoni: ime, „42:13 · 8.25 GB · crop …“, desni klik = ukloni.
    fn episode_row(&self, item: &QueueItem) -> gtk::Box {
        let name = gtk::Label::builder()
            .label(item.title())
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::Middle)
            .css_classes(["caption-heading"])
            .build();
        let note = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(pango::EllipsizeMode::End)
            .css_classes(["dim-label", "caption"])
            .build();
        item.bind_property("note", &note, "label").sync_create().build();
        let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).hexpand(true).build();
        text.append(&name);
        text.append(&note);
        append_progress(&text, item);

        let warn = gtk::Image::from_icon_name("dialog-information-symbolic");
        warn.add_css_class("dim-label");
        item.bind_property("deviation", &warn, "tooltip-text").sync_create().build();
        item.bind_property("deviation", &warn, "visible")
            .transform_to(|_, s: String| Some(!s.is_empty()))
            .sync_create()
            .build();

        let row = gtk::Box::builder().spacing(6).margin_start(12).build();
        row.add_css_class("queue-episode");
        row.append(&text);
        row.append(&warn);
        row.set_tooltip_text(Some(&item.path_buf().to_string_lossy()));

        let menu = gio::Menu::new();
        let i = gio::MenuItem::new(Some("_Remove Episode from Queue"), None);
        i.set_action_and_target_value(
            Some("win.queue-remove-episode"),
            Some(&item.path_buf().to_string_lossy().to_variant()),
        );
        menu.append_item(&i);
        attach_context_menu(row.upcast_ref(), menu.upcast());
        row
    }

    // ------------------------------------------------------------ akcije

    pub(super) fn queue_move_up(&self, pos: u32) {
        if pos > 0 {
            self.queue_move(pos, pos - 1);
        }
    }

    pub(super) fn queue_move_down(&self, pos: u32) {
        if pos + 1 < self.queue().n_items() {
            self.queue_move(pos, pos + 1);
        }
    }

    fn queue_move(&self, from: u32, to: u32) {
        let Some(group) = self.queue().item(from) else { return };
        self.queue().remove(from);
        self.queue().insert(to, &group);
        if let Some(row) = self.imp().queue_list.row_at_index(to as i32) {
            self.imp().queue_list.select_row(Some(&row));
        }
    }

    pub(super) fn queue_remove(&self, pos: u32) {
        let Some(group) = self.queue().item(pos).and_downcast::<JobGroup>() else { return };
        if group.is_encoding() {
            self.toast("This job is being encoded — stop the queue first");
            return;
        }
        self.queue().remove(pos);
        self.toast(&format!("Removed from the queue: {}", group.title()));
    }

    pub(super) fn queue_remove_episode(&self, path: &str) {
        let Some(group) = self.queued_groups().into_iter().find(|g| g.items().iter().any(|i| i.path_buf().to_string_lossy() == path))
        else {
            return;
        };
        let Some(item) = group.items().into_iter().find(|i| i.path_buf().to_string_lossy() == path) else { return };
        if item.encode_state().is_active() {
            self.toast("This episode is being encoded — stop the queue first");
            return;
        }
        if group.remove_item(&item) {
            if let Some(pos) = self.queue_position(&group) {
                self.queue().remove(pos);
            }
        } else {
            self.update_episode_marks(&group);
            self.queue_changed();
        }
        self.toast(&format!("Removed from the queue: {}", item.title()));
    }

    /// Clear All / Ctrl+Shift+Delete / ☰ → Clear Queue, uz potvrdu.
    pub(super) fn confirm_clear_queue(&self) {
        let n = self.queued_items().len();
        if n == 0 || self.is_encoding() {
            return;
        }
        let dialog = adw::AlertDialog::builder()
            .heading("Clear the Queue?")
            .body(format!(
                "{n} job{} will be removed from the queue. Source files are not touched.",
                if n == 1 { "" } else { "s" }
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("clear", "_Clear All")]);
        dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
        dialog.connect_response(
            Some("clear"),
            clone!(
                #[weak(rename_to = win)]
                self,
                move |_, _| win.queue().remove_all()
            ),
        );
        dialog.present(Some(self));
    }
}

/// Desni klik i Menu / Shift+F10: meni (`PopoverMenu`) je dete widget-a i skida se
/// posle zatvaranja, a i pre nego što se lista gradi iznova (`drop_row_menus`).
pub(super) fn attach_context_menu(widget: &gtk::Widget, menu: gio::MenuModel) {
    let show = move |w: &gtk::Widget, x: f64, y: f64| {
        let popover = gtk::PopoverMenu::from_model(Some(&menu));
        popover.set_parent(w);
        popover.set_has_arrow(false);
        popover.set_halign(gtk::Align::Start);
        popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
        popover.connect_closed(|p| {
            let p = p.clone();
            glib::idle_add_local_once(move || {
                if p.parent().is_some() {
                    p.unparent();
                }
            });
        });
        glib::idle_add_local_once(move || popover.popup());
    };

    let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
    let show_click = show.clone();
    click.connect_pressed(move |g, _, x, y| {
        g.set_state(gtk::EventSequenceState::Claimed);
        if let Some(w) = g.widget() {
            show_click(&w, x, y);
        }
    });
    widget.add_controller(click);

    let keys = gtk::ShortcutController::new();
    keys.add_shortcut(gtk::Shortcut::new(
        gtk::ShortcutTrigger::parse_string("Menu|<Shift>F10"),
        Some(gtk::CallbackAction::new(move |w, _| {
            show(w, 24.0, w.height() as f64 / 2.0);
            glib::Propagation::Stop
        })),
    ));
    widget.add_controller(keys);
}

/// Skini menije (`PopoverMenu`) sa svih potomaka liste pre `remove_all`.
pub(super) fn drop_row_menus(list: &impl IsA<gtk::Widget>) {
    fn walk(w: &gtk::Widget) {
        let mut child = w.first_child();
        while let Some(c) = child {
            child = c.next_sibling();
            if c.is::<gtk::PopoverMenu>() {
                c.unparent();
            } else {
                walk(&c);
            }
        }
    }
    walk(list.upcast_ref());
}

/// Napredak enkoda ispod reda: traka (dok se analizira / enkodira) i tekst
/// („42% · 23 fps · 1.8× · 12:30 left“ / „Done · 1.2 GB (−62%)“ / greška).
/// Tooltip reda u Queue tabu (korisnik 2026-11-29): (ime izlaza, folder izlaza,
/// „From: <izvor>“). Folder: pravi izlaz od starta enkoda, inače kao u kartici Output.
pub(super) fn queue_row_tooltip(group: &JobGroup) -> (String, String, String) {
    let item = group.items().into_iter().next();
    let folder = match item.as_ref().and_then(|i| i.output()) {
        Some(out) => out.parent().map(|p| p.to_path_buf()).unwrap_or_default(),
        None if group.is_season() => group.folder(),
        None => {
            let input = item.map(|i| i.path_buf()).unwrap_or_else(|| group.folder());
            crate::encode::plan::output_dir(&input, &group.settings())
        }
    };
    let source = if group.is_season() { group.folder().display().to_string() } else { group.title() };
    (group.output_name(), folder.to_string_lossy().into_owned(), format!("From: {source}"))
}

fn append_progress(container: &gtk::Box, item: &QueueItem) {
    let bar = gtk::ProgressBar::builder().margin_top(4).build();
    item.bind_property("progress", &bar, "fraction").sync_create().build();
    item.bind_property("encode-state", &bar, "visible")
        .transform_to(|_, s: EncodeState| Some(s.is_active()))
        .sync_create()
        .build();
    let text = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(10)
        .css_classes(["caption", "numeric"])
        .build();
    item.bind_property("encode-text", &text, "label").sync_create().build();
    item.bind_property("encode-text", &text, "visible")
        .transform_to(|_, s: String| Some(!s.is_empty()))
        .sync_create()
        .build();
    let update = |text: &gtk::Label, state: EncodeState| {
        for c in ["success", "error", "dim-label"] {
            text.remove_css_class(c);
        }
        text.add_css_class(match state {
            EncodeState::Done => "success",
            EncodeState::Failed => "error",
            _ => "dim-label",
        });
    };
    update(&text, item.encode_state());
    item.connect_encode_state_notify(clone!(
        #[weak]
        text,
        move |i| update(&text, i.encode_state())
    ));
    container.append(&bar);
    container.append(&text);
}
