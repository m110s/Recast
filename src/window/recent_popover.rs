//! `Recent ▾` u headeru sadržaja (po uzoru na mkv-processor `ui/recent_files.rs`).
//!
//! - pretraga: sve reči upita (bez obzira na velika slova i dijakritike) u imenu ili
//!   putanji; Enter otvara prvi postojeći rezultat, ↓ prelazi na listu
//! - red: accent ikonica (folder / video), ime u jednom redu sa elipsom, podnaslov
//!   „8 videos · 412 GB · today“; tooltip puno ime + linija + folder
//! - folder: ispod njega UVUČENO video fajlovi koje je dodavanje našlo
//!   (`RecentEntry.items`). Klik na folder otvara sve, klik na fajl samo njega;
//!   strelica desno skuplja / širi spisak (pamti se dok aplikacija radi). Pretraga
//!   traži i po imenima fajlova — tada se prikazuju samo pogođeni fajlovi.
//! - desni klik / Menu / Shift+F10: Open Containing Folder, Copy Path | Remove from Recent
//! - fajl/folder koji više ne postoji ostaje prigušen sa „Not found“ (može da se ukloni)
//! - klik: dodaj kao posao u rad + explorer (Files tab) otvara folder i bira stavku

use std::path::{Path, PathBuf};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib, glib::clone};

use super::{Window, set_name_path_tooltip};
use crate::{recent, sidebar::{AddMode, file_types::fold}};

/// Šta otvara red u popover-u: stavku iz Recent-a, ili fajl iz spiska foldera
/// (`folder` — tada se u Recent-u pamti folder, ne svaka epizoda posebno).
#[derive(Debug, Clone)]
pub struct RecentTarget {
    path: PathBuf,
    folder: Option<PathBuf>,
}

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
                if let Some(t) = first {
                    win.recent_open(t.path, t.folder);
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
                let target = win.imp().recent_rows.borrow().get(row.index() as usize).cloned().flatten();
                if let Some(t) = target {
                    win.recent_open(t.path, t.folder);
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
    /// `folder` = fajl je otvoren iz spiska tog foldera (folder ide na vrh Recent-a).
    fn recent_open(&self, path: PathBuf, folder: Option<PathBuf>) {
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
        match folder {
            Some(folder) => {
                recent::touch(&folder);
                self.add_paths_inner(vec![path], AddMode::Work, false);
            }
            None => self.add_paths(vec![path]),
        }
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
        self.scan_old_recent_folders(&entries);
        let words: Vec<String> = imp.recent_search.text().split_whitespace().map(fold).filter(|w| !w.is_empty()).collect();
        let matches = |text: &str| {
            let hay = fold(text);
            words.iter().all(|w| hay.contains(w.as_str()))
        };
        imp.recent_clear.set_sensitive(!entries.is_empty());

        let mut rows = imp.recent_rows.borrow_mut();
        rows.clear();
        let mut shown = 0;
        for e in &entries {
            // Pretraga: folder koji odgovara prikazuje sve svoje fajlove; inače samo pogođene.
            let own = matches(&e.path.to_string_lossy());
            let children: Vec<&recent::RecentItem> = if own {
                e.items.iter().collect()
            } else {
                e.items.iter().filter(|i| matches(&i.name())).collect()
            };
            if !own && children.is_empty() {
                continue;
            }
            shown += 1;
            let exists = recent::exists(&e.path);
            let searching = !words.is_empty();
            let expanded = searching || !imp.recent_collapsed.borrow().contains(&e.path);

            let row = self.recent_entry_row(e, exists);
            imp.recent_list.append(&row);
            rows.push(exists.then(|| RecentTarget { path: e.path.clone(), folder: None }));

            let mut child_rows = Vec::new();
            if exists {
                for item in children {
                    let child = self.recent_child_row(&e.path, item);
                    child.set_visible(expanded);
                    imp.recent_list.append(&child);
                    rows.push(Some(RecentTarget { path: item.path.clone(), folder: Some(e.path.clone()) }));
                    child_rows.push(child);
                }
            }
            // Strelica za skupljanje — samo kad ima šta da se skupi i kad se ne pretražuje.
            if !child_rows.is_empty() && !searching {
                let toggle = gtk::Button::builder()
                    .icon_name(if expanded { "pan-down-symbolic" } else { "pan-end-symbolic" })
                    .tooltip_text(if expanded { "Hide Videos" } else { "Show Videos" })
                    .valign(gtk::Align::Center)
                    .css_classes(["flat"])
                    .build();
                let path = e.path.clone();
                toggle.connect_clicked(clone!(
                    #[weak(rename_to = win)]
                    self,
                    move |b| {
                        let mut collapsed = win.imp().recent_collapsed.borrow_mut();
                        // Bio skupljen → raširi; bio raširen → skupi.
                        let expanded = collapsed.remove(&path);
                        if !expanded {
                            collapsed.insert(path.clone());
                        }
                        for c in &child_rows {
                            c.set_visible(expanded);
                        }
                        b.set_icon_name(if expanded { "pan-down-symbolic" } else { "pan-end-symbolic" });
                        b.set_tooltip_text(Some(if expanded { "Hide Videos" } else { "Show Videos" }));
                    }
                ));
                row.add_suffix(&toggle);
            }
            if exists {
                row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            }
        }

        if shown == 0 {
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
        }
    }

    /// Red stavke (fajl ili folder). Sufiksi (strelica, ›) se dodaju posle.
    fn recent_entry_row(&self, e: &recent::RecentEntry, exists: bool) -> adw::ActionRow {
        // use-markup se isključuje PRE teksta (`&` u imenu je davao markup grešku).
        let row = adw::ActionRow::builder().use_markup(false).activatable(exists).title_lines(1).subtitle_lines(1).build();
        row.set_title(&e.name());
        row.set_subtitle(&if exists { e.subtitle() } else { format!("Not found · {}", e.subtitle()) });
        let icon = gtk::Image::from_icon_name(match (exists, e.folder) {
            (false, _) => "action-unavailable-symbolic",
            (true, true) => "folder-symbolic",
            (true, false) => "video-x-generic-symbolic",
        });
        icon.add_css_class(if exists { "accent" } else { "dim-label" });
        row.add_prefix(&icon);
        if !exists {
            row.add_css_class("dim-label");
        }
        let parent = e.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        set_name_path_tooltip(row.upcast_ref(), &e.name(), &parent);
        self.attach_recent_menu(&row, &e.path, true);
        row
    }

    /// Uvučen red video fajla iz foldera: ime, ispod podfolder (ako nije direktno u
    /// folderu) i veličina. Klik otvara samo taj fajl.
    fn recent_child_row(&self, folder: &Path, item: &recent::RecentItem) -> adw::ActionRow {
        let exists = item.path.exists();
        let row = adw::ActionRow::builder().use_markup(false).activatable(exists).title_lines(1).subtitle_lines(1).build();
        row.add_css_class("recent-child");
        row.set_title(&item.name());
        let mut sub = Vec::new();
        let dir = item.path.parent().unwrap_or(folder);
        if let Ok(rel) = dir.strip_prefix(folder) {
            if !rel.as_os_str().is_empty() {
                sub.push(rel.to_string_lossy().replace('/', " › "));
            }
        }
        if !exists {
            sub.push("Not found".into());
        } else if item.size > 0 {
            sub.push(recent::short_size(item.size));
        }
        row.set_subtitle(&sub.join(" · "));
        let icon = gtk::Image::from_icon_name(if exists { "video-x-generic-symbolic" } else { "action-unavailable-symbolic" });
        icon.add_css_class(if exists { "accent" } else { "dim-label" });
        row.add_prefix(&icon);
        if !exists {
            row.add_css_class("dim-label");
        }
        set_name_path_tooltip(row.upcast_ref(), &item.name(), &dir.to_string_lossy());
        self.attach_recent_menu(&row, &item.path, false);
        row
    }

    /// Stari zapisi foldera nemaju spisak videa — skeniraj ih jednom u pozadini,
    /// upiši spisak i osveži listu ako je popover još otvoren.
    fn scan_old_recent_folders(&self, entries: &[recent::RecentEntry]) {
        let imp = self.imp();
        let todo: Vec<PathBuf> = entries
            .iter()
            .filter(|e| e.folder && e.items.is_empty() && !imp.recent_scanned.borrow().contains(&e.path))
            .map(|e| e.path.clone())
            .collect();
        if todo.is_empty() {
            return;
        }
        imp.recent_scanned.borrow_mut().extend(todo.iter().cloned());
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                let found = gio::spawn_blocking(move || {
                    todo.into_iter()
                        .filter(|p| p.is_dir())
                        .map(|p| {
                            let items = super::recent_items(&crate::media::scan::collect_videos(vec![p.clone()]));
                            (p, items)
                        })
                        .collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                let mut changed = false;
                for (folder, items) in found {
                    if !items.is_empty() {
                        recent::set_items(&folder, items);
                        changed = true;
                    }
                }
                if changed && win.imp().recent_popover.is_visible() {
                    win.refresh_recent();
                }
            }
        ));
    }

    /// Desni klik (i Menu / Shift+F10) na stavku u Recent: Open Containing Folder,
    /// Copy Path | Remove from Recent (samo za stavku, ne za fajl iz spiska foldera).
    fn attach_recent_menu(&self, row: &adw::ActionRow, path: &Path, removable: bool) {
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
        if removable {
            let remove = gio::Menu::new();
            remove.append_item(&item("Remove from Recent", "win.recent-remove"));
            menu.append_section(None, &remove);
        }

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
