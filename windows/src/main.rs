//! Recast za Windows: GPUI Kit UI nad recast-core (ista logika kao GTK verzija).
//!
//! Raspored prati Linux verziju: sidebar sa tabovima Files / Videos / Queue, desno video
//! koji se podešava (kartice Overview / Video / Tracks / Output) sa trakom posla. Fluent
//! izgled, naslovna traka i Settings su isti kao u ostalim aplikacijama.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod about;
mod apply_dialog;
mod browse;
mod confirm;
mod details;
mod disc_titles;
mod files;
// fluent.rs, widgets.rs i settings_ui.rs su zajednički sa ostalim aplikacijama
#[allow(dead_code)]
mod fluent;
mod job;
mod output_page;
mod overview;
mod prefs;
mod queue;
mod recent;
mod rows;
mod session;
mod settings;
#[allow(dead_code)]
mod settings_ui;
mod shell;
mod shortcuts;
mod test_clips;
mod tracks_page;
mod video_page;
mod videos;
#[allow(dead_code)]
mod widgets;
mod window_state;
mod workspace;

use files::{DraggedFiles, FilesEvent, FilesView};
use fluent::{Fluent, fluent, glyph, glyph_sized, icon, s};
use gpui_kit::component::{
    TitleBar, WindowExt as _,
    button::{Button, ButtonVariants as _},
    menu::DropdownMenu as _,
    notification::Notification,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use queue::QueueView;
use recast_core::report::output::plural;
use recent::{RecentEvent, RecentList, recent_button};
use session::{Session, SessionEvent, Tab};
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use videos::{VideosEvent, VideosView};
use widgets::{Tip as _, menu_item, notify, sidebar_tabs, sidebar_title_shade};
use workspace::{Workspace, WorkspaceEvent};

actions!(
    recast,
    [
        AddFolders, AddFiles, AddToQueue, PrevVideo, NextVideo, ClearQueue, SystemCheck, Settings, ShowShortcuts, About, ShowFiles,
        ShowVideos, ShowQueue, ShowOverview, ShowVideo, ShowTracks, ShowOutput
    ]
);

const SIDEBAR_TABS: [(char, &str); 3] = [(icon::FOLDER, "Files"), (icon::VIDEO, "Videos"), (icon::QUEUE, "Queue")];
/// Adwaita HeaderBar
pub const HEADER_HEIGHT: f32 = 47.;

/// Zajednički tekstovi iz recast-core pominju Preferences i pacman; ovde su to Settings i
/// alati koji dolaze uz aplikaciju.
pub fn text(t: &str) -> String {
    t.replace("Preferences", "Settings").replace(" (sudo pacman -S dovi-tool)", "").replace(": sudo pacman -S dovi-tool", "")
}

/// Kao Linux: 30 % širine, najmanje 365, najviše 600 px
pub fn sidebar_width(window: &Window) -> Pixels {
    let w = f32::from(window.viewport_size().width);
    px((w * 0.3).clamp(365., 600.))
}

struct AppView {
    sidebar_tab: usize,
    session: Entity<Session>,
    files: Entity<FilesView>,
    videos: Entity<VideosView>,
    queue: Entity<QueueView>,
    workspace: Entity<Workspace>,
    recent: Entity<RecentList>,
    /// Settings preko celog prozora (settings.rs)
    settings: Option<Entity<settings::SettingsView>>,
    focus: FocusHandle,
    dark: bool,
    mica: bool,
    /// Zatvaranje je potvrđeno (enkod zaustavljen / izmene odbačene)
    closing: Rc<Cell<bool>>,
    _subscriptions: Vec<Subscription>,
}

impl AppView {
    fn new(dark: bool, mica: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = cx.new(Session::new);
        let recent = cx.new(|cx| RecentList::new(window, cx));
        let files = cx.new(|cx| FilesView::new(window, cx));
        let videos = cx.new(|cx| VideosView::new(session.clone(), cx));
        let queue = cx.new(|cx| QueueView::new(session.clone(), cx));
        let workspace = cx.new(|cx| Workspace::new(session.clone(), window, cx));
        let subscriptions = vec![
            // Prati Windows light/dark podešavanje dok aplikacija radi
            cx.observe_window_appearance(window, |this: &mut Self, window, cx| this.apply_theme(window, cx)),
            // Fokusiran element više nije na ekranu (npr. tabela Tracks posle Ctrl+4):
            // bez ovoga prečice prozora ne rade do sledećeg klika
            cx.on_focus_lost(window, |this: &mut Self, window, cx| this.focus.focus(window, cx)),
            cx.observe(&session, |this: &mut Self, session, cx| {
                // ✓ u Files tabu za otvorene videe
                let known = session.read(cx).known_paths();
                this.files.update(cx, |f, cx| f.set_loaded(known, cx));
                cx.notify();
            }),
            cx.subscribe_in(&session, window, Self::on_session),
            cx.subscribe_in(&files, window, |this, _, event: &FilesEvent, window, cx| match event {
                FilesEvent::Add(paths) => this.add(paths.clone(), cx),
                FilesEvent::DiscTitles(root) => disc_titles::open(&this.session.clone(), root, window, cx),
            }),
            cx.subscribe_in(&videos, window, |this, _, event: &VideosEvent, window, cx| match event {
                VideosEvent::Apply(id) => apply_dialog::open(&this.session.clone(), *id, window, cx),
            }),
            cx.subscribe_in(&workspace, window, |this, _, event: &WorkspaceEvent, window, cx| match event {
                WorkspaceEvent::AddFolders => this.pick(true, window, cx),
                WorkspaceEvent::AddFiles => this.pick(false, window, cx),
                WorkspaceEvent::Drop(paths) => this.add(paths.clone(), cx),
                WorkspaceEvent::TestClips => test_clips::open(&this.session.clone(), window, cx),
                WorkspaceEvent::Apply => {
                    if let Some(id) = this.session.read(cx).work_id() {
                        apply_dialog::open(&this.session.clone(), id, window, cx);
                    }
                }
            }),
            cx.subscribe_in(&recent, window, |this, _, event: &RecentEvent, _, cx| {
                let RecentEvent::Open { path, folder } = event;
                this.files.update(cx, |f, cx| f.reveal(path, cx));
                // Fajl iz spiska foldera: u Recent-u se pomera folder, fajl nije nova stavka
                if let Some(folder) = folder {
                    recast_core::recent::touch(folder);
                }
                this.session.update(cx, |s, cx| s.add_paths(vec![path.clone()], folder.is_none(), cx));
            }),
        ];
        // RECAST_TAB=0|1|2 bira početni tab (snimci, testiranje)
        let sidebar_tab = number("RECAST_TAB").filter(|&t| t < SIDEBAR_TABS.len()).unwrap_or(0);
        if let Some(page) = number("RECAST_PAGE") {
            workspace.update(cx, |w, _| w.page = page.min(workspace::PAGES.len() - 1));
        }
        // recast.exe <fajl ili folder>… („Open with“ iz Explorera)
        let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).filter(|p| p.exists()).collect();
        if !args.is_empty() {
            session.update(cx, |s, cx| s.add_paths(args, true, cx));
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        // RECAST_PREFS=0..9|add otvara Settings (snimci, testiranje)
        if let Ok(page) = std::env::var("RECAST_PREFS") {
            let this = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = this.update(cx, |this, cx| this.open_settings_page(&page, window, cx));
            });
        }
        Self {
            sidebar_tab,
            session,
            files,
            videos,
            queue,
            workspace,
            recent,
            settings: None,
            focus,
            dark,
            mica,
            closing: Rc::default(),
            _subscriptions: subscriptions,
        }
    }

    fn add(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.session.update(cx, |s, cx| s.add_paths(paths, true, cx));
    }

    /// Sistemski dijalog; počinje u folderu Files taba
    fn pick(&mut self, folders: bool, window: &mut Window, cx: &mut Context<Self>) {
        let start = self.files.read(cx).current_dir().to_path_buf();
        let title = if folders { "Add Folders" } else { "Add Files" };
        let dialog = rfd::AsyncFileDialog::new().set_title(title).set_directory(start).set_parent(window);
        cx.spawn(async move |this, cx| {
            let picked = if folders {
                dialog.pick_folders().await
            } else {
                dialog.add_filter("Video", recast_core::media::scan::VIDEO_EXT).add_filter("All files", &["*"]).pick_files().await
            };
            let paths: Vec<PathBuf> = picked.unwrap_or_default().iter().map(|h| h.path().to_path_buf()).collect();
            if !paths.is_empty() {
                this.update(cx, |this, cx| this.add(paths, cx)).ok();
            }
        })
        .detach();
    }

    fn on_session(&mut self, _: &Entity<Session>, event: &SessionEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SessionEvent::Toast(t) => notify(Notification::info(text(t)), false, window, cx),
            SessionEvent::Error(t) => notify(Notification::error(text(t)), true, window, cx),
            SessionEvent::Disc { root, text } => {
                let (session, root) = (self.session.clone(), root.clone());
                let note = Notification::info(text.clone()).action(move |_, _, cx| {
                    let (session, root) = (session.clone(), root.clone());
                    Button::new("choose-titles").label("Choose Titles…").on_click(cx.listener(move |note, _, window, cx| {
                        note.dismiss(window, cx);
                        disc_titles::open(&session, &root, window, cx);
                    }))
                });
                notify(note, false, window, cx);
            }
            SessionEvent::ShowTab(tab) => {
                self.sidebar_tab = match tab {
                    Tab::Files => 0,
                    Tab::Videos => 1,
                };
                cx.notify();
            }
            SessionEvent::AskUpdate { title } => {
                let session = self.session.downgrade();
                confirm::open_three(
                    window,
                    cx,
                    "Update the Queued Job?",
                    format!("You changed the settings of “{title}”, which is in the queue. Update the queued job before opening another video?"),
                    ("Discard Changes", true),
                    "Update the Queue",
                    move |update, _, cx| {
                        session.update(cx, |s, cx| s.answer_update(update, cx)).ok();
                    },
                );
            }
            SessionEvent::QueueFinished(title, body) => notify(Notification::success(body.clone()).title(title.clone()), false, window, cx),
        }
    }

    /// Tema: RECAST_THEME (testiranje) > Settings › Appearance > Windows
    fn apply_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dark = wants_dark(window.appearance());
        if dark != self.dark {
            self.dark = dark;
            fluent::apply(dark, self.mica, 14., cx);
            cx.refresh_windows();
        }
        window_state::set_dark_frame(window, dark, cx);
    }

    /// `true` = prozor sme da se zatvori; inače pitanje pa zatvaranje
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let session = self.session.read(cx);
        let (encoding, unsaved) = (session.is_encoding(), session.unsaved());
        if self.closing.get() || (!encoding && unsaved == 0) {
            window_state::save(window.window_bounds());
            browse::save_last_folder(self.files.read(cx).current_dir());
            return true;
        }
        if window.has_active_dialog(cx) {
            return false;
        }
        let this = cx.entity().downgrade();
        let spec = if encoding {
            confirm::Confirm {
                title: "Stop Encoding and Quit?".into(),
                description: "A job is being encoded. Quitting cancels it and deletes its partial output.".into(),
                ok_text: "Stop and Quit".into(),
                danger: true,
                default: confirm::Default::Cancel,
            }
        } else {
            confirm::Confirm {
                title: "Close Recast?".into(),
                description: format!(
                    "{} {} changed settings that are not in the queue. They are not kept after closing.",
                    plural(unsaved, "video"),
                    if unsaved == 1 { "has" } else { "have" }
                )
                .into(),
                ok_text: "Close Anyway".into(),
                danger: true,
                default: confirm::Default::Cancel,
            }
        };
        confirm::open(window, cx, spec, move |window, cx| {
            this.update(cx, |this, cx| {
                this.session.update(cx, |s, cx| s.stop_queue(cx));
                this.quit(window, cx);
            })
            .ok();
        });
        false
    }

    /// ffmpeg je ubijen; `.part` briše petlja reda kad stigne kraj — sačekaj je kratko
    fn quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closing.set(true);
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..40 {
                if !this.read_with(cx, |this, cx| this.session.read(cx).is_encoding()).unwrap_or(false) {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            this.update_in(cx, |this, window, cx| {
                this.may_close(window, cx);
                window.remove_window();
            })
            .ok();
        })
        .detach();
    }

    fn show_tab(&mut self, tab: usize, cx: &mut Context<Self>) {
        self.sidebar_tab = tab;
        cx.notify();
    }

    fn show_page(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.read(cx).work_id().is_some() {
            self.workspace.update(cx, |w, cx| w.show_page(page, window, cx));
            cx.notify();
        }
    }

    // ── Prikaz ───────────────────────────────────────────────────────────────

    /// Dve trake u jednoj naslovnoj: sidebar („Recast“) i sadržaj (Recent, kartice, System)
    fn render_title_bar(&self, f: &Fluent, sidebar_w: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let has_work = self.session.read(cx).work_id().is_some();
        let page = self.workspace.read(cx).page;
        TitleBar::new()
            .pl_0()
            .bg(f.layer)
            // Providna ivica bi prekinula zatamnjenje između naslova i tabova
            .border_b_0()
            .h(s(HEADER_HEIGHT))
            .child(
                div()
                    .w(sidebar_w)
                    .flex_none()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(f.chrome)
                    .border_r_1()
                    .border_color(f.stroke)
                    .relative()
                    .child(sidebar_title_shade(f))
                    .child(div().text_base().font_weight(FontWeight::BOLD).child("Recast"))
                    .child(div().absolute().left(s(6.)).top_0().bottom_0().flex().items_center().child(self.add_menu()))
                    .child(div().absolute().right(s(6.)).top_0().bottom_0().flex().items_center().child(self.main_menu())),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(s(12.))
                    .when(has_work, |d| {
                        d.child(div().absolute().inset_0().flex().items_center().justify_center().gap(s(2.)).children(
                            workspace::PAGES.iter().enumerate().map(|(ix, (ch, label))| {
                                let on = ix == page;
                                div()
                                    .id(*label)
                                    .relative()
                                    .h(s(34.))
                                    .px(s(12.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap(s(7.))
                                    .cursor_pointer()
                                    .text_color(if on { f.text1 } else { f.text2 })
                                    .when(on, |d| d.bg(f.subtle_pressed).font_weight(FontWeight::SEMIBOLD))
                                    .when(!on, |d| d.hover(|st| st.bg(f.subtle_hover)))
                                    .child(glyph_sized(*ch, 14.).text_color(f.accent))
                                    .child(*label)
                                    // Na mouse down: u naslovnoj traci Windows otpuštanje tastera
                                    // „pojede“ petlja pomeranja prozora, pa on_click ne stigne
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            window.prevent_default();
                                            this.show_page(ix, window, cx);
                                        }),
                                    )
                            }),
                        ))
                    })
                    .child(recent_button(&self.recent))
                    .child(div().flex_1())
                    .child(self.system_button(f, cx)),
            )
    }

    /// Stanje alata; klik otvara Settings › System
    fn system_button(&self, f: &Fluent, cx: &mut Context<Self>) -> impl IntoElement {
        let (label, tip, ch, color) = match self.session.read(cx).system.as_deref() {
            None => ("System".to_string(), "Checking the tools…".to_string(), icon::MORE, f.text2),
            Some(info) => {
                let (label, class) = recast_core::report::system::summary(info);
                let (ch, color) = match class {
                    "success" => (icon::CHECK_MARK, f.accent),
                    "error" => (icon::ERROR, f.critical),
                    _ => (icon::INFO, f.text2),
                };
                let label = if class == "success" { "System".to_string() } else { label };
                (label, text(&recast_core::report::system::tooltip(info)).replace("System Check", "Settings › System"), ch, color)
            }
        };
        div()
            .id("system-check")
            .tip(tip)
            .cursor_pointer()
            .min_w(s(94.))
            .h(s(34.))
            .px(s(10.))
            .mr(s(8.))
            .flex()
            .items_center()
            .justify_center()
            .gap(s(6.))
            .rounded(px(4.))
            .border_1()
            .border_color(color.opacity(0.3))
            .bg(color.opacity(0.12))
            .text_color(color)
            .text_size(s(12.5))
            .font_weight(FontWeight::MEDIUM)
            .child(glyph_sized(ch, 12.))
            .child(label)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_settings(Some(settings::Page::System), window, cx);
                }),
            )
    }

    fn add_menu(&self) -> impl IntoElement {
        let focus = self.focus.clone();
        Button::new("add-menu").ghost().tooltip("Add Videos").child(glyph(icon::ADD)).dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
            menu.min_w(px(240.))
                .action_context(focus.clone())
                .item(menu_item("Add Folders…").action(Box::new(AddFolders)))
                .item(menu_item("Add Files…").action(Box::new(AddFiles)))
        })
    }

    fn main_menu(&self) -> impl IntoElement {
        let focus = self.focus.clone();
        Button::new("main-menu").ghost().tooltip("Main Menu").child(glyph(icon::MENU)).dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            menu.min_w(px(280.))
                .action_context(focus.clone())
                .item(menu_item("Clear Queue").action(Box::new(ClearQueue)))
                .separator()
                .item(menu_item("System Check").action(Box::new(SystemCheck)))
                .item(menu_item("Settings").action(Box::new(Settings)))
                .item(menu_item("Keyboard Shortcuts").action(Box::new(ShowShortcuts)))
                .separator()
                .item(menu_item("About Recast").action(Box::new(About)))
        })
    }

    /// Broj na tabu: accent krug u gornjem desnom uglu, ne pomera natpis
    fn badges(&self, f: &Fluent, cx: &App) -> Div {
        let s_ = self.session.read(cx);
        let videos = s_.videos().filter(|j| !s_.is_queued(j.id)).count();
        let queue = s_.queue().filter(|j| !j.is_done()).count();
        let tips = [String::new(), format!("{} not in the queue yet", plural(videos, "video")), format!("{} not encoded yet", plural(queue, "video"))];
        div().absolute().top(s(9.)).left(s(12.)).right(s(12.)).flex().children([0, videos, queue].into_iter().zip(tips).enumerate().map(|(ix, (n, tip))| {
            div().flex_1().flex().justify_end().pr(s(6.)).when(n > 0, |d| {
                d.child(
                    div()
                        .id(("tab-badge", ix))
                        .tip(tip)
                        .min_w(s(17.))
                        .h(s(17.))
                        .px(s(4.))
                        .rounded_full()
                        .bg(f.accent)
                        .text_color(f.on_accent)
                        .text_size(s(10.5))
                        .font_weight(FontWeight::BOLD)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(n.to_string()),
                )
            })
        }))
    }

    fn render_sidebar(&self, f: &Fluent, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let content = match self.sidebar_tab {
            0 => self.files.clone().into_any_element(),
            1 => self.videos.clone().into_any_element(),
            _ => self.queue.clone().into_any_element(),
        };
        div()
            .w(width)
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(f.chrome)
            .border_r_1()
            .border_color(f.stroke)
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_none()
                    .child(sidebar_tabs("sidebar-tabs", f, &SIDEBAR_TABS, self.sidebar_tab, move |ix, _, cx| {
                        this.update(cx, |this, cx| this.show_tab(ix, cx)).ok();
                    }))
                    .child(self.badges(f, cx)),
            )
            .child(div().flex_1().min_h_0().pt(s(12.)).child(content))
    }

    /// Naslovna traka, sidebar i video (sve osim Settings)
    fn render_main(&mut self, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let sidebar_w = sidebar_width(window);
        div().size_full().flex().flex_col().child(self.render_title_bar(f, sidebar_w, cx)).child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                // Fajlovi iz Explorera smeju da se puste i na sidebar
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.add(paths.paths().to_vec(), cx)))
                .on_drop(cx.listener(|this, files: &DraggedFiles, _, cx| this.add(files.paths.clone(), cx)))
                .child(self.render_sidebar(f, sidebar_w, cx))
                .child(div().flex_1().min_w_0().h_full().child(self.workspace.clone())),
        )
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let page = match self.settings.clone() {
            Some(settings) => settings_ui::window_page(settings.into(), HEADER_HEIGHT, cx, Self::leave_settings, Self::close_settings),
            None => self.render_main(&f, window, cx),
        };
        div()
            .size_full()
            .track_focus(&self.focus)
            // Ne dok je Settings preko glavnog prozora
            .when(self.settings.is_none(), |d| {
                d.on_action(cx.listener(|this, _: &AddFolders, window, cx| this.pick(true, window, cx)))
                    .on_action(cx.listener(|this, _: &AddFiles, window, cx| this.pick(false, window, cx)))
                    .on_action(cx.listener(|this, _: &AddToQueue, _, cx| {
                        this.session.update(cx, |s, cx| {
                            if s.work().is_some_and(|w| w.info.is_some()) {
                                s.queue_work(cx);
                            }
                        })
                    }))
                    .on_action(cx.listener(|this, _: &PrevVideo, _, cx| this.session.update(cx, |s, cx| s.step(-1, cx))))
                    .on_action(cx.listener(|this, _: &NextVideo, _, cx| this.session.update(cx, |s, cx| s.step(1, cx))))
                    .on_action(cx.listener(|this, _: &ClearQueue, window, cx| queue::confirm_clear(&this.session.clone(), window, cx)))
                    .on_action(cx.listener(|this, _: &ShowFiles, _, cx| this.show_tab(0, cx)))
                    .on_action(cx.listener(|this, _: &ShowVideos, _, cx| this.show_tab(1, cx)))
                    .on_action(cx.listener(|this, _: &ShowQueue, _, cx| this.show_tab(2, cx)))
                    .on_action(cx.listener(|this, _: &ShowOverview, window, cx| this.show_page(0, window, cx)))
                    .on_action(cx.listener(|this, _: &ShowVideo, window, cx| this.show_page(1, window, cx)))
                    .on_action(cx.listener(|this, _: &ShowTracks, window, cx| this.show_page(2, window, cx)))
                    .on_action(cx.listener(|this, _: &ShowOutput, window, cx| this.show_page(3, window, cx)))
            })
            .on_action(cx.listener(|this, _: &Settings, window, cx| this.open_settings(None, window, cx)))
            .on_action(cx.listener(|this, _: &SystemCheck, window, cx| this.open_settings(Some(settings::Page::System), window, cx)))
            .on_action(cx.listener(|this, _: &ShowShortcuts, window, cx| this.open_settings(Some(settings::Page::Shortcuts), window, cx)))
            .on_action(cx.listener(|this, _: &About, window, cx| this.open_settings(Some(settings::Page::About), window, cx)))
            .relative()
            .bg(if self.settings.is_some() { f.chrome } else { f.layer })
            .font_family(fluent::ui_font())
            .text_color(f.text1)
            .child(page)
    }
}

fn number(var: &str) -> Option<usize> {
    std::env::var(var).ok()?.parse().ok()
}

/// RECAST_THEME=dark|light (testiranje) > Settings › Appearance > Windows
fn wants_dark(system: WindowAppearance) -> bool {
    use recast_core::settings::ColorScheme;
    match std::env::var("RECAST_THEME").as_deref() {
        Ok("dark") => return true,
        Ok("light") => return false,
        _ => {}
    }
    match recast_core::settings::get().color_scheme {
        ColorScheme::Dark => true,
        ColorScheme::Light => false,
        _ => fluent::is_dark(system),
    }
}

fn main() {
    recast_core::player::set_system_player(recast_core::player::SystemPlayer { name: || None, open: shell::open_default });
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(move |cx| {
        gpui_kit::init(cx);
        cx.bind_keys([
            KeyBinding::new("ctrl-o", AddFolders, None),
            KeyBinding::new("ctrl-shift-o", AddFiles, None),
            KeyBinding::new("ctrl-enter", AddToQueue, None),
            KeyBinding::new("alt-pageup", PrevVideo, None),
            KeyBinding::new("alt-pagedown", NextVideo, None),
            KeyBinding::new("ctrl-shift-delete", ClearQueue, None),
            KeyBinding::new("ctrl-i", SystemCheck, None),
            KeyBinding::new("ctrl-,", Settings, None),
            KeyBinding::new("ctrl-?", ShowShortcuts, None),
            KeyBinding::new("alt-1", ShowFiles, None),
            KeyBinding::new("alt-2", ShowVideos, None),
            KeyBinding::new("alt-3", ShowQueue, None),
            KeyBinding::new("ctrl-1", ShowOverview, None),
            KeyBinding::new("ctrl-2", ShowVideo, None),
            KeyBinding::new("ctrl-3", ShowTracks, None),
            KeyBinding::new("ctrl-4", ShowOutput, None),
        ]);
        files::bind_keys(cx);
        videos::bind_keys(cx);
        queue::bind_keys(cx);
        overview::bind_keys(cx);
        workspace::bind_keys(cx);
        confirm::bind_keys(cx);
        settings_ui::bind_keys(cx);
        let dark = wants_dark(cx.window_appearance());
        let mica = fluent::mica_supported();
        fluent::apply(dark, mica, 14., cx);

        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let options = WindowOptions {
            window_bounds: Some(window_state::restore(cx)),
            window_min_size: Some(size(px(960.), px(640.))),
            window_background: if mica { WindowBackgroundAppearance::MicaBackdrop } else { WindowBackgroundAppearance::Opaque },
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| {
            // Alt+Tab i traka zadataka
            window.set_window_title("Recast");
            window_state::set_dark_frame(window, dark, cx);
            let view = cx.new(|cx| AppView::new(dark, mica, window, cx));
            let weak = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| weak.update(cx, |this, cx| this.may_close(window, cx)).unwrap_or(true));
            view
        })
        .detach_and_log_err(cx);
    });
}
