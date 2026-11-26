//! `Recent ▾` u headeru sadržaja (po uzoru na mkv-processor `ui/recent_files.rs`).
//!
//! - pretraga: sve reči upita (bez obzira na velika slova i dijakritike) u imenu ili
//!   putanji; Enter otvara prvi postojeći rezultat, ↓ prelazi na listu
//! - red: accent ikonica (folder / video), ime u jednom redu sa elipsom, podnaslov
//!   „8 videos · 412 GB · today“; tooltip puno ime + linija + folder
//! - desni klik / Menu / Shift+F10: Open Containing Folder, Copy Path | Remove from Recent
//! - fajl/folder koji više ne postoji ostaje prigušen sa „Not found“ (može da se ukloni)
//! - klik: dodaj kao posao u rad + explorer (Files tab) otvara folder i bira stavku

use std::path::{Path, PathBuf};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib, glib::clone};

use super::{Window, set_name_path_tooltip};
use crate::{recent, sidebar::file_types::fold};

impl Window {
    pub(super) fn setup_recent(&self) {
        let imp = self.imp();

        // Svako otvaranje: prazna pretraga i sveža lista (fajl je možda u međuvremenu
        // obrisan ili je disk ponovo montiran).
        imp.recent_popover.connect_show(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                win.imp().recent_search.set_text("");
                win.refresh_recent();
                win.imp().recent_search.grab_focus();
            }
        ));
        imp.recent_search.connect_search_changed(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| win.refresh_recent()
        ));
        // Enter u pretrazi = prvi postojeći rezultat.
        imp.recent_search.connect_activate(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                let first = win.imp().recent_rows.borrow().iter().flatten().next().cloned();
                if let Some(path) = first {
                    win.recent_open(path);
                }
            }
        ));
        // ↓ iz pretrage na prvi red liste.
        let keys = gtk::EventControllerKey::new();
        keys.connect_key_pressed(clone!(
            #[weak(rename_to = win)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, _| {
                if key == gdk::Key::Down {
                    if let Some(row) = win.imp().recent_list.row_at_index(0) {
                        row.grab_focus();
                        return glib::Propagation::Stop;
                    }
                }
                glib::Propagation::Proceed
            }
        ));
        imp.recent_search.add_controller(keys);

        imp.recent_list.connect_row_activated(clone!(
            #[weak(rename_to = win)]
            self,
            move |_, row| {
                let path = win.imp().recent_rows.borrow().get(row.index() as usize).cloned().flatten();
                if let Some(path) = path {
                    win.recent_open(path);
                }
            }
        ));
        imp.recent_clear.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                recent::clear();
                win.refresh_recent();
                win.imp().recent_popover.popdown();
            }
        ));
    }

    /// Otvori stavku iz Recent-a: posao u rad, a explorer pokaže gde je.
    fn recent_open(&self, path: PathBuf) {
        // Popover se zatvara PRE dodavanja (skeniranje foldera može da potraje).
        self.imp().recent_popover.popdown();
        if !recent::exists(&path) {
            self.toast("This file or folder no longer exists");
            self.refresh_recent();
            return;
        }
        if let (Some(tab), Some(dir)) = (self.imp().files_tab.borrow().as_ref(), path.parent()) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            tab.browser.navigate(dir, name.as_deref());
        }
        self.add_paths(vec![path]);
    }

    /// Lista u popover-u prema pretrazi.
    pub(super) fn refresh_recent(&self) {
        let imp = self.imp();
        // Meni (PopoverMenu) je dete reda; skida se pre uklanjanja reda (akcija iz menija
        // može da osveži listu dok je meni još zakačen).
        let mut row = imp.recent_list.first_child();
        while let Some(r) = row {
            let mut child = r.first_child();
            while let Some(c) = child {
                child = c.next_sibling();
                if c.is::<gtk::PopoverMenu>() {
                    c.unparent();
                }
            }
            row = r.next_sibling();
        }
        imp.recent_list.remove_all();

        let entries = recent::load();
        let words: Vec<String> = imp.recent_search.text().split_whitespace().map(fold).filter(|w| !w.is_empty()).collect();
        let shown: Vec<_> = entries
            .iter()
            .filter(|e| {
                let hay = fold(&e.path.to_string_lossy());
                words.iter().all(|w| hay.contains(w.as_str()))
            })
            .collect();
        imp.recent_clear.set_sensitive(!entries.is_empty());

        let mut rows = imp.recent_rows.borrow_mut();
        rows.clear();
        if shown.is_empty() {
            let text = if entries.is_empty() {
                "Opened files and folders will show up here"
            } else {
                "Nothing matches your search"
            };
            let label = gtk::Label::builder()
                .label(text)
                .wrap(true)
                .width_chars(10)
                .margin_top(20)
                .margin_bottom(20)
                .margin_start(12)
                .margin_end(12)
                .css_classes(["dim-label"])
                .build();
            let row = gtk::ListBoxRow::builder().child(&label).activatable(false).selectable(false).focusable(false).build();
            imp.recent_list.append(&row);
            rows.push(None);
            return;
        }

        for e in shown {
            let exists = recent::exists(&e.path);
            // use-markup se isključuje PRE teksta (`&` u imenu je davao markup grešku).
            let row = adw::ActionRow::builder().use_markup(false).activatable(exists).title_lines(1).subtitle_lines(1).build();
            row.set_title(&e.name());
            row.set_subtitle(&if exists { e.subtitle() } else { format!("Not found · {}", e.subtitle()) });
            let icon = gtk::Image::from_icon_name(match (exists, e.folder) {
                (false, _) => "dialog-warning-symbolic",
                (true, true) => "folder-symbolic",
                (true, false) => "video-x-generic-symbolic",
            });
            icon.add_css_class(if exists { "accent" } else { "dim-label" });
            row.add_prefix(&icon);
            if exists {
                row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            } else {
                row.add_css_class("dim-label");
            }
            let parent = e.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            set_name_path_tooltip(row.upcast_ref(), &e.name(), &parent);
            self.attach_recent_menu(&row, &e.path);
            imp.recent_list.append(&row);
            rows.push(exists.then(|| e.path.clone()));
        }
    }

    /// Desni klik (i Menu / Shift+F10) na stavku u Recent: Open Containing Folder,
    /// Copy Path | Remove from Recent.
    fn attach_recent_menu(&self, row: &adw::ActionRow, path: &Path) {
        let target = path.to_string_lossy().to_variant();
        let menu = gio::Menu::new();
        let item = |label: &str, action: &str| {
            let i = gio::MenuItem::new(Some(label), None);
            i.set_action_and_target_value(Some(action), Some(&target));
            i
        };
        let open = gio::Menu::new();
        open.append_item(&item("Open Containing Folder", "win.recent-reveal"));
        open.append_item(&item("Copy Path", "win.recent-copy"));
        menu.append_section(None, &open);
        let remove = gio::Menu::new();
        remove.append_item(&item("Remove from Recent", "win.recent-remove"));
        menu.append_section(None, &remove);

        let show = move |row: &adw::ActionRow, x: f64, y: f64| {
            let popover = gtk::PopoverMenu::from_model(Some(&menu));
            popover.set_parent(row);
            popover.set_has_arrow(false);
            popover.set_halign(gtk::Align::Start);
            popover.set_pointing_to(Some(&gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
            popover.connect_closed(|p| {
                // Unparent tek posle zatvaranja (akcija iz menija se još izvršava).
                let p = p.clone();
                glib::idle_add_local_once(move || {
                    if p.parent().is_some() {
                        p.unparent();
                    }
                });
            });
            // popup u idle-u: odmah posle pravljenja stavke još nemaju stil menija (vidi Flacsmith).
            glib::idle_add_local_once(move || popover.popup());
        };

        let click = gtk::GestureClick::builder().button(gdk::BUTTON_SECONDARY).build();
        let show_click = show.clone();
        click.connect_pressed(clone!(
            #[weak]
            row,
            move |g, _, x, y| {
                g.set_state(gtk::EventSequenceState::Claimed);
                show_click(&row, x, y);
            }
        ));
        row.add_controller(click);

        let keys = gtk::ShortcutController::new();
        keys.add_shortcut(gtk::Shortcut::new(
            gtk::ShortcutTrigger::parse_string("Menu|<Shift>F10"),
            Some(gtk::CallbackAction::new(move |w, _| {
                if let Some(row) = w.downcast_ref::<adw::ActionRow>() {
                    show(row, 24.0, row.height() as f64 / 2.0);
                }
                glib::Propagation::Stop
            })),
        ));
        row.add_controller(keys);
    }
}
