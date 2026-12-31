mod analysis;
mod disc_titles;
mod dialogs;
mod prefs_lists;
mod encoding;
mod imp;
mod info_tab;
mod job_pages;
mod preview;
mod queue_tab;
mod recent_popover;
mod system_rows;
mod test_clips;
mod tracks_page;
mod videos_tab;
mod work;

use std::path::PathBuf;

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gdk, gio, glib, glib::clone};

use crate::{
    config,
    media::{self, frames::FramePlan, scan},
    queue::{ItemState, JobGroup, QueueItem},
    recent,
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
        let store = gio::ListStore::new::<JobGroup>();
        imp.queue
            .set(store.clone())
            .expect("setup se poziva jednom");
        self.setup_sidebar_switcher();
        self.setup_videos_tab();
        self.setup_queue_tab();
        self.setup_job_header();
        self.setup_job_bar();
        self.setup_files_tab();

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

        // Header sadržaja: Recent ▾ + stanje sistema.
        self.setup_recent();
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                let info = win.system_info().await;
                win.fill_system(&info);
                // Auto enkoder zavisi od GPU-a — do provere je bio SVT-AV1.
                if crate::settings::get().encoder_auto {
                    win.rules_changed();
                }
            }
        ));
    }

    /// Tabovi sidebara (Files / Videos / Queue): toggle po strani `sidebar_tabs` sa
    /// ikonicom, nazivom i brojem (`badge-number` strane) u gornjem desnom uglu — accent
    /// krug sa belim brojem (korisnik 2026-12-04: Adwaita badge preko ikonice se nije čitao).
    fn setup_sidebar_switcher(&self) {
        let imp = self.imp();
        let group = imp.sidebar_switcher.get();
        let stack = imp.sidebar_tabs.get();
        let pages = stack.pages();
        for i in 0..pages.n_items() {
            let Some(page) = pages.item(i).and_downcast::<adw::ViewStackPage>() else { continue };
            let name = page.name().unwrap_or_default();
            let content = gtk::Box::builder().spacing(6).halign(gtk::Align::Center).build();
            if let Some(icon) = page.icon_name() {
                content.append(&gtk::Image::from_icon_name(&icon));
            }
            let title = gtk::Label::new(page.title().as_deref());
            title.set_ellipsize(gtk::pango::EllipsizeMode::End);
            content.append(&title);
            // Broj u gornjem desnom uglu taba, preko (Overlay) — pojava / nestanak ne
            // pomera ikonicu i naziv (korisnik 2026-12-04: broj desno od naziva je
            // pomerao tekst pri svakom dodavanju / brisanju).
            let badge = gtk::Label::builder()
                .halign(gtk::Align::End)
                .valign(gtk::Align::Start)
                .justify(gtk::Justification::Center)
                .can_target(false)
                .build();
            badge.add_css_class("tab-badge");
            badge.add_css_class("numeric");
            let overlay = gtk::Overlay::builder().child(&content).build();
            overlay.add_overlay(&badge);
            let what = match name.as_str() {
                "videos" => "not in the queue yet",
                "queue" => "not encoded yet",
                _ => "",
            };
            let update = move |p: &adw::ViewStackPage| {
                let n = p.badge_number();
                badge.set_visible(n > 0);
                badge.set_label(&n.to_string());
                badge.set_tooltip_text(Some(&format!("{n} {}{what}", if n == 1 { "video " } else { "videos " })));
            };
            update(&page);
            page.connect_badge_number_notify(update);
            group.add(adw::Toggle::builder().name(name.as_str()).child(&overlay).build());
        }
        stack
            .bind_property("visible-child-name", &group, "active-name")
            .bidirectional()
            .sync_create()
            .build();
    }

    fn set_drop_highlight(&self, on: bool) {
        let imp = self.imp();
        for w in [imp.drop_zone.upcast_ref::<gtk::Widget>(), imp.videos_card.upcast_ref()] {
            if on {
                w.add_css_class("drop-active");
            } else {
                w.remove_css_class("drop-active");
            }
        }
        imp.drop_title.set_label(if on { "Release to Add the Videos" } else { "Drop Movies or Series Here" });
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

    /// Files tab: explorer + Bookmarks. Dvoklik / Enter = video u listu Videos i u centar,
    /// Ctrl + dvoklik / Ctrl + Enter = direktno u red.
    fn setup_files_tab(&self) {
        let imp = self.imp();
        // Preferences › General › Files: izabran folder, inače poslednji.
        let start = crate::settings::get().startup_folder().or_else(sidebar::load_last_folder);
        let tab = sidebar::create_files_tab(self, &imp.toast_overlay, start);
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
        let paths = self.queued_items().iter().map(|i| i.path_buf()).collect();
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
        let info = crate::util::on_thread(SystemInfo::detect).await.unwrap_or_default();
        crate::system::remember(&info);
        let _ = self.imp().system.set(info.clone());
        self.imp().system.get().cloned().unwrap_or(info)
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
        recent::remove(std::path::Path::new(path));
        self.refresh_recent();
    }

    /// Dugme stanja u headeru sadržaja: ✓ „System“ / i „1 note“ (neutralno) / ✗ „2 missing“.
    fn fill_system(&self, info: &SystemInfo) {
        let imp = self.imp();
        let (text, class) = crate::report::system::summary(info);
        let (icon, label) = match class {
            "success" => ("emblem-ok-symbolic", "System".to_string()),
            "note" => ("dialog-information-symbolic", text),
            _ => ("dialog-error-symbolic", text),
        };
        imp.system_icon.set_icon_name(Some(icon));
        imp.system_summary.set_label(&label);
        for c in ["success", "note", "error"] {
            imp.system_button.remove_css_class(c);
        }
        imp.system_button.add_css_class(class);
        imp.system_button.set_tooltip_text(Some(&format!("{} — System Check (Ctrl+I)", crate::report::system::tooltip(info))));
    }

    fn show_system_dialog(&self) {
        /// Prvi `ScrolledWindow` u stablu (AdwPreferencesPage ga ima unutra).
        fn propagate_natural_height(w: &gtk::Widget) -> bool {
            if let Some(sw) = w.downcast_ref::<gtk::ScrolledWindow>() {
                sw.set_propagate_natural_height(true);
                return true;
            }
            let mut c = w.first_child();
            while let Some(ch) = c {
                if propagate_natural_height(&ch) {
                    return true;
                }
                c = ch.next_sibling();
            }
            false
        }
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
                // Prirodna visina (korisnik 2026-11-28: „razvučen“ kad je bio visine
                // prozora): skrol stranice prenosi visinu sadržaja, a AdwDialog ga sam
                // smanji (i stranica skroluje) tek kad prozor nije dovoljno visok.
                propagate_natural_height(page.upcast_ref());
                let dialog = adw::PreferencesDialog::builder()
                    .title("System Check")
                    .search_enabled(false)
                    .content_width(560)
                    .build();
                dialog.add(&page);
                dialog.present(Some(&win));
            }
        ));
    }

    // ------------------------------------------------------------ dodavanje u red

    /// Prevlačenje, dijalozi, Recent, komandna linija: kao dvoklik u exploreru (posao u rad).
    pub fn add_paths(&self, paths: Vec<PathBuf>) {
        self.add_paths_as(paths, AddMode::Work);
    }

    /// Dodaje fajlove/foldere (skeniranje foldera ide van UI niti): svi u listu Videos
    /// (svaki svoj posao), prvi u centar. Iz explorera ništa ne ide direktno u red (0.25.1).
    pub fn add_paths_as(&self, paths: Vec<PathBuf>, mode: AddMode) {
        self.add_paths_inner(paths, mode, true);
    }

    /// `record_recent = false`: ne upisuj u Recent (fajl otvoren iz spiska foldera u
    /// Recent-u — pamti se folder, ne svaka epizoda posebno).
    pub(super) fn add_paths_inner(&self, paths: Vec<PathBuf>, mode: AddMode, record_recent: bool) {
        if paths.is_empty() {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                // Skeniranje i upis u „Recent“ (broj video fajlova po putanji) van UI niti.
                let (files, discs) = gio::spawn_blocking(move || {
                    let mut files = Vec::new();
                    let mut discs = Vec::new();
                    let mut counts = Vec::new();
                    for p in paths {
                        let found = scan::collect(vec![p.clone()]);
                        counts.push((p, recent_items(&found.files)));
                        files.extend(found.files);
                        discs.extend(found.discs);
                    }
                    if record_recent {
                        recent::record(&counts);
                    }
                    (files, discs)
                })
                .await
                .unwrap_or_default();
                // Blu-ray: šta je izabrano sa diska i šta je preskočeno (meniji, petlje, dodaci).
                for d in &discs {
                    let (words, year, _) = crate::encode::naming::parse_name(&d.name);
                    let name = match (words.is_empty(), year) {
                        (true, _) => d.name.clone(),
                        (false, Some(y)) => format!("{} ({y})", words.join(" ")),
                        (false, None) => words.join(" "),
                    };
                    let toast = adw::Toast::builder()
                        .title(glib::markup_escape_text(&format!("{name} (Blu-ray): {}", d.summary())))
                        .button_label("Choose Titles…")
                        .action_name("win.choose-titles")
                        .action_target(&d.root.to_string_lossy().to_variant())
                        .timeout(8)
                        .build();
                    win.imp().toast_overlay.add_toast(toast);
                }
                if files.is_empty() {
                    if discs.is_empty() {
                        win.toast("No video files found");
                    }
                    return;
                }
                win.add_files(files, mode);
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

    // ------------------------------------------------------------ analiza (ffprobe)

    /// Jedna petlja obrađuje sve stavke u stanju `Pending`, redom: prvo posao u radu,
    /// pa red.
    fn ensure_probing(&self) {
        if self.imp().probing.replace(true) {
            return;
        }
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            async move {
                loop {
                    let next = win.all_items().into_iter().find(|i| i.state() == ItemState::Pending);
                    let Some(item) = next else { break };
                    win.probe_item(&item).await;
                }
                win.imp().probing.set(false);
            }
        ));
    }

    /// ffprobe jednog fajla (van UI niti); posle toga kadrovi ako je prikazan.
    pub(super) async fn probe_item(&self, item: &QueueItem) {
        item.set_state(ItemState::Probing);
        self.refresh_if_selected(item);

        let path = item.path_buf();
        match gio::spawn_blocking(move || media::probe(&path)).await {
            Ok(Ok(info)) => {
                item.set_summary(info.summary());
                item.set_info(Some(info));
                item.set_state(ItemState::Ready);
                if self.is_shown(item) {
                    self.ensure_frames(item);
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
        self.item_updated(item);
    }

    // ------------------------------------------------------------ prikaz detalja

    fn is_shown(&self, item: &QueueItem) -> bool {
        self.imp().shown.borrow().as_ref() == Some(item)
    }

    fn refresh_if_selected(&self, item: &QueueItem) {
        if self.is_shown(item) {
            self.fill_info();
            self.imp().preview.refresh();
        }
    }

    // ------------------------------------------------------------ kadrovi i crop

    /// Vadi kadrove za prikazanu stavku (lenjo — tek kad je prikazana), po 4 paralelno.
    fn ensure_frames(&self, item: &QueueItem) {
        glib::spawn_future_local(clone!(
            #[weak(rename_to = win)]
            self,
            #[strong]
            item,
            async move {
                win.extract_frames(&item).await;
                // Brza analiza (interlace, šum, probni enkod) posle kadrova i crop-a.
                win.light_analysis(&item, true).await;
            }
        ));
    }

    /// Kadrovi + crop jednog fajla (keš u ~/.cache/recast/frames/). Ne radi ništa ako
    /// fajl još nije pročitan, ako je u toku ili je gotovo.
    async fn extract_frames(&self, item: &QueueItem) {
        if item.state() != ItemState::Ready || item.frames_busy() {
            return;
        }
        if item.frames().is_some_and(|f| f.is_complete()) {
            return;
        }
        let Some(info) = item.info() else { return };
        item.set_frames_busy(true);
        self.item_updated(item);

        let zscale = self.system_info().await.zscale;
        let Some(plan) = FramePlan::new(&info, zscale) else {
            item.set_frames_busy(false);
            self.item_updated(item);
            return;
        };

        let p = plan.clone();
        if let Ok(Some(cached)) = gio::spawn_blocking(move || p.load_cached()).await {
            self.finish_frames(item, cached);
            return;
        }

        let mut analysis = plan.empty_analysis();
        let indices: Vec<usize> = (0..plan.times.len()).collect();
        for batch in indices.chunks(4) {
            let handles: Vec<_> = batch
                .iter()
                .map(|&i| {
                    let p = plan.clone();
                    crate::util::on_thread(move || p.extract(i))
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
            self.refresh_if_selected(item);
        }

        if analysis.errors.is_empty() {
            let (p, a) = (plan.clone(), analysis.clone());
            let _ = gio::spawn_blocking(move || p.save(&a)).await;
        }
        self.finish_frames(item, analysis);
    }

    fn finish_frames(&self, item: &QueueItem, analysis: media::frames::FrameAnalysis) {
        let s = analysis.crop_summary();
        let crop = match s.mode {
            Some(m) if m.is_full(analysis.source_w, analysis.source_h) => "not needed".to_string(),
            Some(m) => {
                let warn = if s.variable { " · variable AR" } else { "" };
                format!("{}×{} ({}/{}){warn}", m.w, m.h, s.agree, s.detected)
            }
            None => String::new(),
        };
        item.set_frames(Some(analysis));
        item.set_frames_busy(false);
        item.set_crop(crop);
        self.item_updated(item);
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
            .developers(vec!["Milos".to_string(), "Claude.ai".to_string()])
            .license_type(gtk::License::Gpl30)
            .website("https://github.com/m110s/Recast")
            .issue_url("https://github.com/m110s/Recast/issues")
            .build()
            .present(Some(self));
    }
}

/// Video fajlovi sa veličinom (za Recent: spisak u folderu, ukupna veličina).
pub(super) fn recent_items(files: &[PathBuf]) -> Vec<recent::RecentItem> {
    files
        .iter()
        .map(|f| recent::RecentItem { path: f.clone(), size: crate::media::bluray::source_size(f) })
        .collect()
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
    name_path_note_tooltip(tooltip, name, path, None);
}

/// Kao `name_path_tooltip`, sa prigušenom napomenom na dnu (npr. „From: <izvor>“).
fn name_path_note_tooltip(tooltip: &gtk::Tooltip, name: &str, path: &str, note: Option<&str>) {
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
    if let Some(note) = note {
        let n = label(note);
        n.add_css_class("dim-label");
        n.add_css_class("caption");
        body.append(&n);
    }
    tooltip.set_custom(Some(&body));
}
