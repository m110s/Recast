use std::cell::{Cell, OnceCell, RefCell};

use adw::subclass::prelude::*;
use gtk::{gio, glib, prelude::*};

use super::preview::Preview;
use crate::{
    queue::{JobGroup, QueueItem},
    sidebar::FilesTab,
    system::SystemInfo,
};

#[derive(Debug, Default, gtk::CompositeTemplate)]
#[template(resource = "/rs/recast/Recast/ui/window.ui")]
pub struct Window {
    #[template_child]
    pub toast_overlay: TemplateChild<adw::ToastOverlay>,
    #[template_child]
    pub split_view: TemplateChild<adw::NavigationSplitView>,
    #[template_child]
    pub sidebar_tabs: TemplateChild<adw::ViewStack>,
    #[template_child]
    pub files_box: TemplateChild<gtk::Box>,
    #[template_child]
    pub info_stack: TemplateChild<gtk::Stack>,
    #[template_child]
    pub info_content: TemplateChild<gtk::Box>,
    #[template_child]
    pub queue_list: TemplateChild<gtk::ListBox>,
    #[template_child]
    pub content_stack: TemplateChild<gtk::Stack>,
    #[template_child]
    pub content_page: TemplateChild<adw::NavigationPage>,
    #[template_child]
    pub preview: TemplateChild<Preview>,
    #[template_child]
    pub view_switcher: TemplateChild<adw::ViewSwitcher>,
    #[template_child]
    pub view_stack: TemplateChild<adw::ViewStack>,
    #[template_child]
    pub switcher_bar: TemplateChild<adw::ViewSwitcherBar>,
    #[template_child]
    pub recent_button: TemplateChild<gtk::MenuButton>,
    #[template_child]
    pub recent_popover: TemplateChild<gtk::Popover>,
    #[template_child]
    pub recent_search: TemplateChild<gtk::SearchEntry>,
    #[template_child]
    pub recent_list: TemplateChild<gtk::ListBox>,
    #[template_child]
    pub recent_clear: TemplateChild<gtk::Button>,
    #[template_child]
    pub system_button: TemplateChild<gtk::Button>,
    #[template_child]
    pub system_icon: TemplateChild<gtk::Image>,
    #[template_child]
    pub system_summary: TemplateChild<gtk::Label>,
    #[template_child]
    pub queue_card: TemplateChild<gtk::Frame>,
    #[template_child]
    pub queue_page: TemplateChild<adw::ViewStackPage>,
    #[template_child]
    pub queue_clear: TemplateChild<gtk::Button>,
    #[template_child]
    pub queue_start: TemplateChild<gtk::Button>,
    #[template_child]
    pub job_status: TemplateChild<gtk::Label>,
    #[template_child]
    pub job_state: TemplateChild<gtk::Box>,
    #[template_child]
    pub job_spinner: TemplateChild<adw::Spinner>,
    #[template_child]
    pub job_state_label: TemplateChild<gtk::Label>,
    #[template_child]
    pub job_progress: TemplateChild<gtk::ProgressBar>,
    #[template_child]
    pub video_bin: TemplateChild<adw::Bin>,
    #[template_child]
    pub tracks_bin: TemplateChild<adw::Bin>,
    #[template_child]
    pub output_bin: TemplateChild<adw::Bin>,
    #[template_child]
    pub job_remove: TemplateChild<gtk::Button>,
    #[template_child]
    pub job_queue: TemplateChild<gtk::Button>,
    #[template_child]
    pub queue_count: TemplateChild<gtk::Label>,
    #[template_child]
    pub drop_zone: TemplateChild<gtk::Box>,
    #[template_child]
    pub drop_title: TemplateChild<gtk::Label>,

    /// Red: grupe poslova (`JobGroup` — film ili sezona), zamrznuta podešavanja.
    pub queue: OnceCell<gio::ListStore>,
    /// Posao u radu (centar + Info); nije u redu dok se ne klikne Add to Queue.
    pub work: RefCell<Option<JobGroup>>,
    /// Posao je vraćen iz reda (dvoklik) sa ove pozicije — tu se i vraća.
    pub work_origin: Cell<Option<u32>>,
    /// Korisnik je nešto promenio (npr. šablon-epizodu) — zamena posla pita šta s tim.
    pub work_dirty: Cell<bool>,
    /// Prikazani posao je već u redu (posle Add to Queue ili klika na posao u Queue tabu);
    /// prva izmena pravi kopiju (`fork_queued_work`), posao u redu se ne menja.
    pub work_queued: Cell<bool>,
    /// Posao u centru je kopija ovog posla iz reda: Add to Queue ga ZAMENJUJE na istom
    /// mestu (završen posao ostaje kao zapis — kopija ide na kraj), Discard Changes ga
    /// ostavlja kakav je bio.
    pub work_fork_of: RefCell<Option<JobGroup>>,
    /// `notify::encode-text` na fajlovima posla u redu → traka posla prati enkod.
    pub work_watch: RefCell<Vec<(crate::queue::QueueItem, glib::SignalHandlerId)>>,
    /// Fajl posla koji je prikazan u centru (za sezonu: izabrana epizoda).
    pub shown: RefCell<Option<QueueItem>>,
    pub probing: Cell<bool>,
    /// Petlja provere epizoda (kadrovi + crop šablona i dve nasumične) radi.
    pub checking: Cell<bool>,
    /// Info tab: lista epizoda je izgrađena za ovaj posao (vidi `fill_info`).
    pub info_work_key: RefCell<String>,
    pub info_episodes: RefCell<Option<gtk::ListBox>>,
    pub info_episode_box: RefCell<Option<gtk::Box>>,
    /// Red se enkodira (Start Queue … kraj ili Stop).
    pub encoding: Cell<bool>,
    pub stop_requested: Cell<bool>,
    /// ffmpeg koji trenutno radi (Stop ga ubija).
    pub running: RefCell<Option<crate::encode::run::Running>>,
    /// Pauza enkoda: od kada stoji, ukupno stajanje u ovom poslu (vreme „Done in …“ ga ne
    /// broji) i brojač nastavaka (brzina / ETA se posle pauze računaju iznova).
    pub paused_at: Cell<Option<std::time::Instant>>,
    pub paused_total: Cell<std::time::Duration>,
    pub resume_gen: Cell<u32>,
    /// `gtk::Application::inhibit` (suspend) dok red radi; 0 = nema.
    pub inhibit_cookie: Cell<u32>,
    /// Kartice Video / Tracks / Output su izgrađene za ovo stanje posla (vidi `refresh_job_pages`).
    pub pages_key: RefCell<String>,
    /// Posao u centru se enkodira: kontrole kartica posla su onemogućene (`lock_editors`).
    pub pages_locked: Cell<bool>,
    /// Kartice (`video` / `tracks` / `output`) koje nisu izgrađene za trenutno stanje posla —
    /// grade se tek kad se prikažu (`build_stale_page`), pa otvaranje posla ne gradi tri
    /// kartice (~80 ms UI niti) svaki put kad stigne ffprobe / crop / analiza.
    pub pages_stale: RefCell<Vec<&'static str>>,
    /// Tracks: tabela, izbor, panel, zaključan skrol (`tracks_page.rs`).
    pub tracks: super::tracks_page::TracksState,
    /// Output: red sa punom putanjom izlaza (osvežava se pri izmeni).
    pub output_preview: RefCell<Option<adw::ActionRow>>,
    /// Output: predlog imena + poglavlja sa kojima je kartica izgrađena (`output_page_key`).
    pub output_auto_name: RefCell<String>,
    /// Zatvaranje posle potvrde „Stop and Quit“.
    pub force_close: Cell<bool>,
    /// Rezultat provere sistema (jednom, pri startu).
    pub system: OnceCell<SystemInfo>,
    /// Files tab (explorer + Bookmarks); drži ih žive.
    pub files_tab: RefCell<Option<FilesTab>>,
    /// Info tab je izgrađen za ovo stanje (putanja|stanje|crop|…) — vidi `fill_info`.
    /// Vrednost reda Crop u Info tabu — menja se na mestu (`fill_info`).
    pub info_crop_label: RefCell<Option<gtk::Label>>,
    pub info_key: RefCell<String>,
    /// „ffprobe Details“ u Info tabu je otvoren (pamti se dok aplikacija radi).
    pub info_details_open: Cell<bool>,
    /// Redovi Recent popover-a (indeks reda → šta otvara; None = ne može da se otvori).
    pub recent_rows: RefCell<Vec<Option<super::recent_popover::RecentTarget>>>,
    /// Folderi u Recent-u čiji je spisak videa skupljen (pamti se dok aplikacija radi).
    pub recent_collapsed: RefCell<std::collections::HashSet<std::path::PathBuf>>,
    /// Stari zapisi foldera (bez spiska videa) koji su već skenirani u ovoj sesiji.
    pub recent_scanned: RefCell<std::collections::HashSet<std::path::PathBuf>>,
}

#[glib::object_subclass]
impl ObjectSubclass for Window {
    const NAME: &'static str = "RecastWindow";
    type Type = super::Window;
    type ParentType = adw::ApplicationWindow;

    fn class_init(klass: &mut Self::Class) {
        Preview::ensure_type();
        klass.bind_template();
        klass.install_action_async("win.add-files", None, |win, _, _| async move {
            win.choose_files().await;
        });
        klass.install_action_async("win.add-folder", None, |win, _, _| async move {
            win.choose_folders().await;
        });
        klass.install_action("win.clear-queue", None, |win, _, _| win.confirm_clear_queue());
        klass.install_action("win.start-queue", None, |win, _, _| win.start_queue());
        klass.install_action("win.stop-queue", None, |win, _, _| win.confirm_stop_queue());
        klass.install_action("win.pause-queue", None, |win, _, _| win.toggle_pause());
        klass.install_action("win.job-add-to-queue", None, |win, _, _| win.queue_work());
        klass.install_action("win.job-remove", None, |win, _, _| win.remove_work());
        // Queue tab (desni klik na posao): parametar je pozicija u redu.
        for (name, f) in [
            ("win.queue-edit", super::Window::edit_queued as fn(&super::Window, u32)),
            ("win.queue-encode", super::Window::queue_encode_one),
            ("win.queue-move-up", super::Window::queue_move_up),
            ("win.queue-move-down", super::Window::queue_move_down),
            ("win.queue-remove", super::Window::queue_remove),
        ] {
            klass.install_action(name, Some(glib::VariantTy::UINT32), move |win, _, param| {
                if let Some(pos) = param.and_then(|p| p.get::<u32>()) {
                    f(win, pos);
                }
            });
        }
        // Epizoda (putanja): ukloni iz reda / postavi kao šablon posla u radu.
        for (name, f) in [
            ("win.queue-remove-episode", super::Window::queue_remove_episode as fn(&super::Window, &str)),
            ("win.episode-template", super::Window::use_as_template),
        ] {
            klass.install_action(name, Some(glib::VariantTy::STRING), move |win, _, param| {
                if let Some(path) = param.and_then(|p| p.get::<String>()) {
                    f(win, &path);
                }
            });
        }
        klass.install_action("win.about", None, |win, _, _| win.show_about());
        klass.install_action("win.system-check", None, |win, _, _| win.show_system_dialog());
        for (name, f) in [
            ("win.recent-reveal", super::Window::recent_reveal as fn(&super::Window, &str)),
            ("win.recent-copy", super::Window::recent_copy),
            ("win.recent-remove", super::Window::recent_remove),
        ] {
            klass.install_action(name, Some(glib::VariantTy::STRING), move |win, _, param| {
                if let Some(path) = param.and_then(|p| p.get::<String>()) {
                    f(win, &path);
                }
            });
        }
        // Alt+1/2/3: tabovi sidebara (Files / Info / Queue).
        klass.install_action("win.sidebar-tab", Some(glib::VariantTy::STRING), |win, _, param| {
            if let Some(name) = param.and_then(|p| p.get::<String>()) {
                win.show_sidebar_tab(&name);
            }
        });
        klass.install_action("win.recent", None, |win, _, _| win.imp().recent_button.popup());
        klass.install_action("win.preferences", None, |win, _, _| win.show_preferences());
        klass.install_action("win.full-analysis", None, |win, _, _| win.full_analysis());
        klass.install_action("win.cancel-analysis", None, |win, _, _| win.cancel_analysis());
        klass.install_action("win.re-estimate", None, |win, _, _| win.re_estimate());
        klass.install_action("win.shortcuts", None, |win, _, _| win.show_shortcuts());
    }

    fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
        obj.init_template();
    }
}

impl ObjectImpl for Window {
    fn constructed(&self) {
        self.parent_constructed();
        self.obj().setup();
    }
}

impl WidgetImpl for Window {}
impl WindowImpl for Window {
    fn close_request(&self) -> glib::Propagation {
        let win = self.obj();
        if win.is_encoding() && !self.force_close.get() {
            win.confirm_close_while_encoding();
            return glib::Propagation::Stop;
        }
        win.save_window_state();
        self.parent_close_request()
    }
}
impl ApplicationWindowImpl for Window {}
impl AdwApplicationWindowImpl for Window {}
