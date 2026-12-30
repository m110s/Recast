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
    pub sidebar_switcher: TemplateChild<adw::ToggleGroup>,
    #[template_child]
    pub sidebar_tabs: TemplateChild<adw::ViewStack>,
    #[template_child]
    pub files_box: TemplateChild<gtk::Box>,
    #[template_child]
    pub videos_page: TemplateChild<adw::ViewStackPage>,
    #[template_child]
    pub videos_card: TemplateChild<gtk::Frame>,
    #[template_child]
    pub videos_list: TemplateChild<gtk::ListBox>,
    #[template_child]
    pub videos_count: TemplateChild<gtk::Label>,
    #[template_child]
    pub videos_clear: TemplateChild<gtk::Button>,
    #[template_child]
    pub videos_queue_all: TemplateChild<gtk::Button>,
    #[template_child]
    pub job_header: TemplateChild<gtk::Box>,
    #[template_child]
    pub job_title: TemplateChild<gtk::Label>,
    #[template_child]
    pub job_facts: TemplateChild<gtk::Label>,
    #[template_child]
    pub job_nav: TemplateChild<gtk::Box>,
    #[template_child]
    pub job_apply: TemplateChild<gtk::Button>,
    #[template_child]
    pub job_position: TemplateChild<gtk::Label>,
    #[template_child]
    pub job_source_popover: TemplateChild<gtk::Popover>,
    #[template_child]
    pub job_source_box: TemplateChild<gtk::Box>,
    #[template_child]
    pub job_source_scroll: TemplateChild<gtk::ScrolledWindow>,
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
    /// Tab Videos: svi otvoreni videi (`JobGroup`), svaki sa svojim podešavanjima. Posao
    /// u redu je ISTI objekat u obe liste (oznaka „In queue“).
    pub videos: OnceCell<gio::ListStore>,
    /// Redovi taba Videos (isti redosled kao `videos`) — stanje se menja na mestu.
    pub(super) video_rows: RefCell<Vec<super::videos_tab::VideoRow>>,
    /// Spisak traka izabranog videa (Audio / Subs) je raširen — pamti se dok aplikacija radi.
    pub videos_tracks_open: Cell<(bool, bool)>,
    /// Posao u centru (iz liste Videos ili iz reda).
    pub work: RefCell<Option<JobGroup>>,
    /// Prikazani posao je već u redu (posle Add to Queue ili klika na posao u Queue tabu);
    /// prva izmena pravi kopiju (`fork_queued_work`), posao u redu se ne menja.
    pub work_queued: Cell<bool>,
    /// Posao u centru je kopija ovog posla iz reda: Add to Queue ga ZAMENJUJE na istom
    /// mestu (završen posao ostaje kao zapis — kopija ide na kraj), Discard Changes ga
    /// ostavlja kakav je bio.
    pub work_fork_of: RefCell<Option<JobGroup>>,
    /// Blagi prekid probnog enkoda koji je u toku (`win.stop-estimate`): stavka i zastavica.
    pub estimate_stop: RefCell<Option<(QueueItem, crate::media::analysis::Cancel)>>,
    /// `notify::encode-text` na fajlovima posla u redu → traka posla prati enkod.
    pub work_watch: RefCell<Vec<(crate::queue::QueueItem, glib::SignalHandlerId)>>,
    /// Fajl posla koji je prikazan u centru (za sezonu: izabrana epizoda).
    pub shown: RefCell<Option<QueueItem>>,
    pub probing: Cell<bool>,
    /// Petlja provere epizoda (kadrovi + crop šablona i dve nasumične) radi.
    pub checking: Cell<bool>,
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
    /// Posao (adresa) za koji je izgrađena kartica Video — ista kartica iznova čuva skrol.
    pub video_page_of: Cell<usize>,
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
    /// Source Details (popover u zaglavlju posla) je izgrađen za ovo stanje — vidi `fill_info`.
    pub info_key: RefCell<String>,
    /// „ffprobe Details“ u Source Details je otvoren (pamti se dok aplikacija radi).
    pub info_details_open: Cell<bool>,
    /// Zatvaranje posle potvrde „Close Recast?“ (videi sa izmenama koje nisu u redu).
    pub force_close_edits: Cell<bool>,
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
            // Blu-ray: izbor naslova (putanja foldera diska).
            ("win.choose-titles", super::Window::choose_titles),
        ] {
            klass.install_action(name, Some(glib::VariantTy::STRING), move |win, _, param| {
                if let Some(path) = param.and_then(|p| p.get::<String>()) {
                    f(win, &path);
                }
            });
        }
        // Tab Videos (parametar: pozicija u listi) i ‹ › u zaglavlju posla.
        for (name, f) in [
            ("win.video-open", super::Window::open_video as fn(&super::Window, u32)),
            ("win.video-queue", super::Window::video_queue),
            ("win.video-remove", super::Window::video_remove),
            ("win.video-apply", super::Window::video_apply),
        ] {
            klass.install_action(name, Some(glib::VariantTy::UINT32), move |win, _, param| {
                if let Some(pos) = param.and_then(|p| p.get::<u32>()) {
                    f(win, pos);
                }
            });
        }
        klass.install_action("win.videos-clear", None, |win, _, _| win.confirm_clear_videos());
        klass.install_action("win.videos-queue-all", None, |win, _, _| win.queue_all_videos());
        klass.install_action("win.apply-settings", None, |win, _, _| {
            if let Some(g) = win.work() {
                win.apply_settings_dialog(g);
            }
        });
        klass.install_action("win.prev-video", None, |win, _, _| win.step_video(-1));
        klass.install_action("win.next-video", None, |win, _, _| win.step_video(1));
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
        klass.install_action("win.stop-estimate", None, |win, _, _| win.stop_estimate());
        klass.install_action("win.re-estimate", None, |win, _, _| win.re_estimate());
        klass.install_action("win.test-clips", None, |win, _, _| win.test_clips());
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
        // Videi sa izmenama koje nisu u redu se ne čuvaju (svaki start je čist) — pitaj.
        if !self.force_close.get() && !self.force_close_edits.get() && win.unsaved_videos() > 0 {
            win.confirm_close_with_edits();
            return glib::Propagation::Stop;
        }
        win.save_window_state();
        self.parent_close_request()
    }
}
impl ApplicationWindowImpl for Window {}
impl AdwApplicationWindowImpl for Window {}
