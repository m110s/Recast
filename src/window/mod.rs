mod details;
mod dialogs;
mod imp;
mod preview;
mod queue_row;
mod system_rows;

use std::{collections::HashSet, path::PathBuf};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib, glib::clone};

use crate::{
    config,
    media::{self, frames::FramePlan, scan},
    queue::{ItemState, QueueItem},
    recent::{self, RecentEntry},
    sidebar::{self, AddMode},
    system::SystemInfo,
    window_state::{self, WindowState},
};

glib::wrapper! {
    pub struct Window(ObjectSubclass<imp::Window>)
        @extends adw::ApplicationWindow, gtk::ApplicationWindow, gtk::Window, gtk::Widget,
        @implements gio::ActionGroup, gio::ActionMap, gtk::Accessible, gtk::Buildable,
                    gtk::ConstraintTarget, gtk::Native, gtk::Root, gtk::ShortcutManager;
}

impl Window {
    pub fn new(app: &adw::Application) -> Self {
        glib::Object::builder().property("application", app).build()
    }

    fn queue(&self) -> &gio::ListStore {
        self.imp().queue.get().expect("queue nije inicijalizovan")
    }

    fn setup(&self) {
        let imp = self.imp();
        self.restore_window_state();
        let store = gio::ListStore::new::<QueueItem>();
        imp.queue
            .set(store.clone())
            .expect("setup se poziva jednom");

        imp.queue_list.bind_model(
            Some(&store),
            clone!(
                #[weak(rename_to = win)]
                self,
                #[upgrade_or_panic]
                move |obj| {
                    let item = obj.downcast_ref::<QueueItem>().expect("QueueItem");
                    win.create_row(item).upcast()
                }
            ),
        );

        store.connect_items_changed(clone!(
            #[weak(rename_to = win)]
            self,
            move |store, _, _, _| {
                let empty = store.n_items() == 0;
                win.action_set_enabled("win.clear-queue", !empty);
                let n = store.n_items();
                win.imp().queue_count.set_label(&if empty {
                    String::new()
                } else {
                    format!("{n} video{}", if n == 1 { "" } else { "s" })
                });
                win.sync_browser_marks();
            }
        ));
        self.action_set_enabled("win.clear-queue", false);
        imp.queue_list.set_placeholder(Some(&placeholder_row(
            "Ctrl+double-click a video or folder in Files to add it here",
        )));
        self.setup_files_tab();

        // Info tab: tooltip naslova = puno ime + folder izabranog posla.
        imp.info_heading.set_has_tooltip(true);
        imp.info_heading.connect_query_tooltip(clone!(
            #[weak(rename_to = win)]
            self,
            #[upgrade_or]
            false,
            move |_, _, _, _, tooltip| {
                let Some(item) = win.imp().selected.borrow().clone() else { return false };
                let path = item.path_buf();
                let parent = path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                name_path_tooltip(tooltip, &item.title(), &parent);
                true
            }
        ));

        imp.queue_list.connect_row_selected(clone!(
            #[weak(rename_to = win)]
            self,
            move |_, row| {
                let item = row
                    .and_then(|r| win.queue().item(r.index() as u32))
                    .and_downcast::<QueueItem>();
                win.select_item(item);
            }
        ));

        // Prevlačenje fajlova i foldera bilo gde u prozor, uz isticanje zone.
        let target = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
        target.connect_enter(clone!(
            #[weak(rename_to = win)]
            self,
            #[upgrade_or]
            gdk::DragAction::empty(),
            move |_, _, _| {
                win.set_drop_highlight(true);
                gdk::DragAction::COPY
            }
        ));
        target.connect_leave(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| win.set_drop_highlight(false)
        ));
        target.connect_drop(clone!(
            #[weak(rename_to = win)]
            self,
            #[upgrade_or_default]
            move |_, value, _, _| {
                win.set_drop_highlight(false);
                match value.get::<gdk::FileList>() {
                    Ok(list) => {
                        win.add_paths(list.files().iter().filter_map(|f| f.path()).collect());
                        true
                    }
                    Err(_) => false,
                }
            }
        ));
        self.add_controller(target);

        // Početni ekran: nedavno otvoreno + provera sistema.
        self.fill_recent(&recent::load());
        imp.recent_clear.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                recent::clear();
                win.fill_recent(&[]);
            }
        ));
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                let info = win.system_info().await;
                win.fill_system(&info);
            }
        ));
    }

    fn set_drop_highlight(&self, on: bool) {
        let imp = self.imp();
        for w in [imp.drop_zone.upcast_ref::<gtk::Widget>(), imp.queue_card.upcast_ref()] {
            if on {
                w.add_css_class("drop-active");
            } else {
                w.remove_css_class("drop-active");
            }
        }
        imp.drop_title.set_label(if on {
            "Release to Add to the Queue"
        } else {
            "Drop Movies or Series Here"
        });
    }

    /// Veličina i maksimizovanost iz prošlog pokretanja.
    fn restore_window_state(&self) {
        if let Some(state) = window_state::load() {
            self.set_default_size(state.width, state.height);
            if state.maximized {
                self.maximize();
            }
        }
    }

    /// Poziva se iz `close-request`. `default_size` je „normalna“ veličina i dok je prozor
    /// maksimizovan ili full screen, pa se posle restauracije vraća prava veličina.
    /// Uz to se pamti i folder otvoren u exploreru (Files tab).
    pub(super) fn save_window_state(&self) {
        let (width, height) = self.default_size();
        window_state::save(WindowState { width, height, maximized: self.is_maximized() });
        if let Some(tab) = self.imp().files_tab.borrow().as_ref() {
            sidebar::save_last_folder(&tab.browser.current_path());
        }
    }

    // ------------------------------------------------------------ sidebar: tabovi i Files

    /// Files tab: explorer + Bookmarks. Dvoklik / Enter = posao u rad (→ Info),
    /// Ctrl + dvoklik / Ctrl + Enter = direktno u red.
    fn setup_files_tab(&self) {
        let imp = self.imp();
        let tab = sidebar::create_files_tab(self, &imp.toast_overlay, sidebar::load_last_folder());
        imp.files_box.append(&tab.widget);
        tab.browser.connect_add(clone!(
            #[weak(rename_to = win)]
            self,
            move |paths, mode| win.add_paths_as(paths, mode)
        ));
        imp.files_tab.replace(Some(tab));
    }

    /// Explorer: oznaka ✓ na fajlovima koji su već u redu.
    fn sync_browser_marks(&self) {
        let paths = self.queue().iter::<QueueItem>().filter_map(Result::ok).map(|i| i.path_buf()).collect();
        if let Some(tab) = self.imp().files_tab.borrow().as_ref() {
            tab.browser.set_loaded(paths);
        }
    }

    fn show_sidebar_tab(&self, name: &str) {
        let imp = self.imp();
        if imp.sidebar_tabs.child_by_name(name).is_some() {
            imp.sidebar_tabs.set_visible_child_name(name);
            // Uzan prozor: sidebar je posebna stranica — prikaži je.
            imp.split_view.set_show_content(false);
        }
    }

    /// Provera sistema se radi jednom; svi koji je traže dobijaju isti rezultat.
    async fn system_info(&self) -> SystemInfo {
        if let Some(info) = self.imp().system.get() {
            return info.clone();
        }
        let info = gio::spawn_blocking(SystemInfo::detect).await.unwrap_or_default();
        let _ = self.imp().system.set(info.clone());
        self.imp().system.get().cloned().unwrap_or(info)
    }

    fn fill_recent(&self, entries: &[RecentEntry]) {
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
        imp.recent_clear.set_visible(!entries.is_empty());
        if entries.is_empty() {
            imp.recent_list.append(&placeholder_row("Opened files and folders will show up here"));
        }
        for e in entries {
            // Ime u jednom redu (elipsa na kraju); puno ime i putanja su u tooltipu.
            // use-markup se isključuje PRE teksta (builder ne garantuje redosled — `&` u imenu
            // je davao „Failed to set text from markup“).
            let row = adw::ActionRow::builder().use_markup(false).activatable(true).title_lines(1).subtitle_lines(1).build();
            row.set_title(&e.name());
            row.set_subtitle(&e.subtitle());
            let icon = gtk::Image::from_icon_name(if e.folder { "folder-symbolic" } else { "video-x-generic-symbolic" });
            icon.add_css_class("accent");
            row.add_prefix(&icon);
            row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            let parent = e.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            set_name_path_tooltip(row.upcast_ref(), &e.name(), &parent);
            self.attach_recent_menu(&row, &e.path);
            let path = e.path.clone();
            row.connect_activated(clone!(
                #[weak(rename_to = win)]
                self,
                move |_| {
                    if recent::exists(&path) {
                        win.add_paths(vec![path.clone()]);
                    } else {
                        win.toast("This file or folder no longer exists");
                    }
                }
            ));
            imp.recent_list.append(&row);
        }
    }

    /// Desni klik (i Menu / Shift+F10) na stavku u Recent: Remove from Recent,
    /// Open Containing Folder, Copy Path.
    fn attach_recent_menu(&self, row: &adw::ActionRow, path: &std::path::Path) {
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

    fn recent_reveal(&self, path: &str) {
        let file = gio::File::for_path(path);
        if !file.query_exists(gio::Cancellable::NONE) {
            self.toast("This file or folder no longer exists");
            return;
        }
        // Otvara roditeljski folder u Files-u sa izabranom stavkom.
        gtk::FileLauncher::new(Some(&file)).open_containing_folder(
            Some(self),
            gio::Cancellable::NONE,
            clone!(
                #[weak(rename_to = win)]
                self,
                move |res| {
                    if res.is_err() {
                        win.toast("Could not open the containing folder");
                    }
                }
            ),
        );
    }

    fn recent_copy(&self, path: &str) {
        self.clipboard().set_text(path);
        self.toast("Path copied");
    }

    fn recent_remove(&self, path: &str) {
        let list = recent::remove(std::path::Path::new(path));
        self.fill_recent(&list);
    }

    fn fill_system(&self, info: &SystemInfo) {
        let imp = self.imp();
        imp.system_list.remove_all();
        for w in system_rows::build(info) {
            imp.system_list.append(&w);
        }
        let (text, class) = system_rows::summary(info);
        imp.system_summary.set_label(&text);
        for c in ["success", "warning", "error"] {
            imp.system_summary.remove_css_class(c);
        }
        imp.system_summary.add_css_class(class);
    }

    fn show_system_dialog(&self) {
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                let info = win.system_info().await;
                let group = adw::PreferencesGroup::builder()
                    .title("System")
                    .description("What this machine's FFmpeg can do")
                    .build();
                for w in system_rows::build(&info) {
                    group.add(&w);
                }
                let page = adw::PreferencesPage::new();
                page.add(&group);
                let view = adw::ToolbarView::new();
                view.add_top_bar(&adw::HeaderBar::new());
                view.set_content(Some(&page));
                adw::Dialog::builder()
                    .title("System Check")
                    .content_width(560)
                    .content_height(640)
                    .child(&view)
                    .build()
                    .present(Some(&win));
            }
        ));
    }

    fn create_row(&self, item: &QueueItem) -> gtk::ListBoxRow {
        queue_row::create(item)
    }

    // ------------------------------------------------------------ dodavanje u red

    /// Prevlačenje, dijalozi, Recent, komandna linija: kao dvoklik u exploreru (posao u rad).
    pub fn add_paths(&self, paths: Vec<PathBuf>) {
        self.add_paths_as(paths, AddMode::Work);
    }

    /// Dodaje fajlove/foldere (skeniranje foldera ide van UI niti).
    /// - `Work`: prvi dodat (ili već postojeći) fajl se otvara u centru, sidebar prelazi na Info.
    /// - `Queue`: samo u red (brzi put, Ctrl + dvoklik); izbor i tab ostaju kakvi su.
    ///
    /// Do modela posla (korak 3 plana) oba režima pune isti red.
    pub fn add_paths_as(&self, paths: Vec<PathBuf>, mode: AddMode) {
        if paths.is_empty() {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                // Skeniranje i upis u „Recent“ (broj video fajlova po putanji) van UI niti.
                let (files, recent) = gio::spawn_blocking(move || {
                    let mut files = Vec::new();
                    let mut counts = Vec::new();
                    for p in paths {
                        let found = scan::collect_videos(vec![p.clone()]);
                        let size = found.iter().filter_map(|f| f.metadata().ok()).map(|m| m.len()).sum();
                        counts.push((p, found.len(), size));
                        files.extend(found);
                    }
                    (files, recent::record(&counts))
                })
                .await
                .unwrap_or_default();
                win.fill_recent(&recent);
                if files.is_empty() {
                    win.toast("No video files found");
                    return;
                }
                let existing: HashSet<PathBuf> = win
                    .queue()
                    .iter::<QueueItem>()
                    .filter_map(Result::ok)
                    .map(|i| i.path_buf())
                    .collect();
                let first = files[0].clone();
                let new: Vec<QueueItem> = files
                    .into_iter()
                    .filter(|p| !existing.contains(p))
                    .map(|p| QueueItem::new(&p))
                    .collect();

                if !new.is_empty() {
                    win.queue().extend_from_slice(&new);
                    win.ensure_probing();
                }
                match mode {
                    AddMode::Work => {
                        if new.len() > 1 {
                            win.toast(&format!("Added {} videos", new.len()));
                        }
                        // Prvi fajl (i kad je već bio u redu) ide u centar, Info tab ga opisuje.
                        win.show_sidebar_tab("info");
                        win.select_path(&first);
                    }
                    AddMode::Queue => match new.len() {
                        0 => win.toast("Already in the queue"),
                        1 => win.toast(&format!("Added to queue: {}", new[0].title())),
                        n => win.toast(&format!("Added to queue: {n} videos")),
                    },
                }
            }
        ));
    }

    async fn choose_files(&self) {
        let filter = gtk::FileFilter::new();
        filter.set_name(Some("Video files"));
        filter.add_mime_type("video/*");
        for ext in [
            "mkv", "m2ts", "mts", "ts", "mp4", "m4v", "webm", "avi", "mov", "vob",
        ] {
            filter.add_suffix(ext);
        }
        let filters = gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);

        let dialog = gtk::FileDialog::builder()
            .title("Add Video Files")
            .modal(true)
            .filters(&filters)
            .default_filter(&filter)
            .build();
        match dialog.open_multiple_future(Some(self)).await {
            Ok(model) => self.add_paths(Self::paths_from_model(&model)),
            Err(e) => self.report_dialog_error(&e),
        }
    }

    async fn choose_folders(&self) {
        let dialog = gtk::FileDialog::builder()
            .title("Add Folders")
            .modal(true)
            .build();
        match dialog.select_multiple_folders_future(Some(self)).await {
            Ok(model) => self.add_paths(Self::paths_from_model(&model)),
            Err(e) => self.report_dialog_error(&e),
        }
    }

    fn paths_from_model(model: &gio::ListModel) -> Vec<PathBuf> {
        model
            .iter::<gio::File>()
            .filter_map(|f| f.ok()?.path())
            .collect()
    }

    fn report_dialog_error(&self, e: &glib::Error) {
        if !e.matches(gtk::DialogError::Dismissed) && !e.matches(gtk::DialogError::Cancelled) {
            self.toast(&format!("Error: {e}"));
        }
    }

    fn clear_queue(&self) {
        self.imp().queue_list.unselect_all();
        self.queue().remove_all();
        self.select_item(None);
    }

    /// Izaberi stavku reda po putanji (red u Queue tabu → centar + Info).
    fn select_path(&self, path: &std::path::Path) {
        let imp = self.imp();
        let pos = self.queue().iter::<QueueItem>().position(|i| i.is_ok_and(|i| i.path_buf() == path));
        if let Some(row) = pos.and_then(|p| imp.queue_list.row_at_index(p as i32)) {
            imp.queue_list.select_row(Some(&row));
        }
    }

    // ------------------------------------------------------------ analiza (ffprobe)

    /// Jedna petlja obrađuje sve stavke u stanju `Pending`, redom.
    fn ensure_probing(&self) {
        if self.imp().probing.replace(true) {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                loop {
                    let next = win
                        .queue()
                        .iter::<QueueItem>()
                        .filter_map(Result::ok)
                        .find(|i| i.state() == ItemState::Pending);
                    let Some(item) = next else { break };

                    item.set_state(ItemState::Probing);
                    win.refresh_if_selected(&item);

                    let path = item.path_buf();
                    match gio::spawn_blocking(move || media::probe(&path)).await {
                        Ok(Ok(info)) => {
                            item.set_summary(info.summary());
                            item.set_info(Some(info));
                            item.set_state(ItemState::Ready);
                            if win.is_selected(&item) {
                                win.ensure_frames(&item);
                            }
                        }
                        Ok(Err(e)) => {
                            item.set_error(e.to_string());
                            item.set_summary(e.to_string());
                            item.set_state(ItemState::Error);
                        }
                        Err(_) => {
                            item.set_error("ffprobe thread was interrupted".to_string());
                            item.set_state(ItemState::Error);
                        }
                    }
                    win.refresh_if_selected(&item);
                }
                win.imp().probing.set(false);
            }
        ));
    }

    // ------------------------------------------------------------ prikaz detalja

    fn select_item(&self, item: Option<QueueItem>) {
        let imp = self.imp();
        imp.selected.replace(item.clone());
        imp.preview.set_item(item.as_ref());
        // Kartice posla postoje samo dok je posao otvoren (bez njega je centar DnD zona).
        imp.view_switcher.set_visible(item.is_some());
        imp.switcher_bar.set_visible(item.is_some());
        match item {
            Some(item) => {
                imp.content_page.set_title(&item.title());
                self.show_details(&item);
                imp.content_stack.set_visible_child_name("item");
                imp.split_view.set_show_content(true);
                self.ensure_frames(&item);
            }
            None => {
                imp.content_page.set_title("Recast");
                imp.content_stack.set_visible_child_name("empty");
                imp.info_stack.set_visible_child_name("empty");
            }
        }
    }

    fn is_selected(&self, item: &QueueItem) -> bool {
        self.imp().selected.borrow().as_ref() == Some(item)
    }

    fn refresh_if_selected(&self, item: &QueueItem) {
        if self.is_selected(item) {
            self.show_details(item);
            self.imp().preview.refresh();
        }
    }

    fn show_details(&self, item: &QueueItem) {
        let imp = self.imp();
        let page = details::build_page(item);
        imp.details_bin.set_child(Some(&page));

        // Info tab: ime (elipsa; tooltip puno ime + folder — `setup_info_tooltip`),
        // stanje i statistika izvora.
        imp.info_title.set_label(&item.title());
        imp.info_state.set_label(item.state().label());
        queue_row::fill_stats(&imp.info_grid, item);
        imp.info_stack.set_visible_child_name("item");
    }

    // ------------------------------------------------------------ kadrovi i crop

    /// Vadi kadrove za izabranu stavku (lenjo — tek kad je izabrana), po 4 paralelno.
    fn ensure_frames(&self, item: &QueueItem) {
        if item.state() != ItemState::Ready || item.frames_busy() {
            return;
        }
        if item.frames().is_some_and(|f| f.is_complete()) {
            return;
        }
        let Some(info) = item.info() else { return };
        item.set_frames_busy(true);
        self.refresh_if_selected(item);

        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            #[strong]
            item,
            async move {
                let zscale = win.system_info().await.zscale;
                let Some(plan) = FramePlan::new(&info, zscale) else {
                    item.set_frames_busy(false);
                    return;
                };

                let p = plan.clone();
                if let Ok(Some(cached)) = gio::spawn_blocking(move || p.load_cached()).await {
                    win.finish_frames(&item, cached);
                    return;
                }

                let mut analysis = plan.empty_analysis();
                let indices: Vec<usize> = (0..plan.times.len()).collect();
                for batch in indices.chunks(4) {
                    let handles: Vec<_> = batch
                        .iter()
                        .map(|&i| {
                            let p = plan.clone();
                            gio::spawn_blocking(move || p.extract(i))
                        })
                        .collect();
                    for h in handles {
                        match h.await {
                            Ok(Ok(sample)) => analysis.samples.push(sample),
                            Ok(Err(e)) => analysis.errors.push(e),
                            Err(_) => analysis.errors.push("ffmpeg thread was interrupted".into()),
                        }
                    }
                    item.set_frames(Some(analysis.clone()));
                    win.refresh_if_selected(&item);
                }

                if analysis.errors.is_empty() {
                    let (p, a) = (plan.clone(), analysis.clone());
                    let _ = gio::spawn_blocking(move || p.save(&a)).await;
                }
                win.finish_frames(&item, analysis);
            }
        ));
    }

    fn finish_frames(&self, item: &QueueItem, analysis: media::frames::FrameAnalysis) {
        let s = analysis.crop_summary();
        let crop = match s.mode {
            Some(m) if m.is_full(analysis.source_w, analysis.source_h) => "not needed".to_string(),
            Some(m) => {
                let warn = if s.variable { " ⚠ variable AR" } else { "" };
                format!("{}×{} ({}/{}){warn}", m.w, m.h, s.agree, s.detected)
            }
            None => String::new(),
        };
        item.set_frames(Some(analysis));
        item.set_frames_busy(false);
        item.set_crop(crop);
        self.refresh_if_selected(item);
    }

    // ------------------------------------------------------------ ostalo

    /// Naslov toast-a je markup — imena fajlova mogu imati `&` i `<`.
    fn toast(&self, msg: &str) {
        self.imp().toast_overlay.add_toast(adw::Toast::new(&glib::markup_escape_text(msg)));
    }

    fn show_about(&self) {
        adw::AboutDialog::builder()
            .application_name("Recast")
            .application_icon(config::APP_ID)
            .version(config::VERSION)
            .comments("AV1 converter for movies and TV series")
            .build()
            .present(Some(self));
    }
}

/// Red „ništa još“ u kartici sidebara (nije aktivan, samo dim tekst).
fn placeholder_row(text: &str) -> gtk::ListBoxRow {
    let label = gtk::Label::builder()
        .label(text)
        .wrap(true)
        .xalign(0.0)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .css_classes(["dim-label"])
        .build();
    gtk::ListBoxRow::builder().child(&label).activatable(false).selectable(false).build()
}

/// Tooltip u dva dela: puno ime, linija, pa putanja ispod (prelama se, ne širi se u beskraj).
fn set_name_path_tooltip(widget: &gtk::Widget, name: &str, path: &str) {
    let (name, path) = (name.to_owned(), path.to_owned());
    widget.set_has_tooltip(true);
    widget.connect_query_tooltip(move |_, _, _, _, tooltip| {
        name_path_tooltip(tooltip, &name, &path);
        true
    });
}

fn name_path_tooltip(tooltip: &gtk::Tooltip, name: &str, path: &str) {
    let label = |text: &str| {
        gtk::Label::builder()
            .label(text)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .max_width_chars(60)
            .xalign(0.0)
            .build()
    };
    let body = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    let title = label(name);
    title.add_css_class("heading");
    body.append(&title);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let location = label(path);
    location.add_css_class("dim-label");
    body.append(&location);
    tooltip.set_custom(Some(&body));
}
