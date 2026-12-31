//! Kartica **Overview**: kadar sa crop okvirom u kartici koja prati razmeru videa
//! (`AspectFrame`: 2.39:1 širok i nizak, 4:3 uži i centriran). Kadrovi se menjaju
//! strelicama ‹ › u kadru (vidljive dok je miš iznad), ←/→ i točkićem. „▦ 3 / 12 · 0:42“
//! dole u kadru zamenjuje kadar mrežom sličica u ISTOJ kartici (klizi odozdo); klik na
//! sličicu (ili Escape) vraća kadar. Kartica ima razmeru videa, a sličice istu — mreža
//! 4 × 3 je zato uvek popunjava isto, za svaki format (ćelija je za četvrtinu niža od
//! sličice: tu je vreme). Ispod: red alata (crop ovog kadra, Crop Overlay / 1:1 /
//! Open in Player) i kartica Analysis.

use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
};

use gtk::{gdk, gio, glib, glib::clone, pango, prelude::*, subclass::prelude::*};

use crate::{
    media::frames::{CropRect, FrameAnalysis},
    queue::{ItemState, QueueItem},
    report::analysis::{Action, Input, RowSpec, Search, Status, analysis_report},
    util::{format_duration, shorten},
};

/// Ikonica (ili spinner) stanja reda u kartici Analysis.
fn status_widget(status: Status) -> gtk::Widget {
    let icon = |name: &str, class: &str| {
        let i = gtk::Image::from_icon_name(name);
        i.add_css_class(class);
        i.upcast::<gtk::Widget>()
    };
    let inner = match status {
        Status::Busy => {
            let s = adw::Spinner::new();
            s.set_size_request(16, 16);
            s.upcast()
        }
        Status::Done => icon("emblem-ok-symbolic", "success"),
        Status::Note | Status::Info => icon("dialog-information-symbolic", "dim-label"),
        Status::Error => icon("dialog-error-symbolic", "error"),
        Status::Waiting => icon("content-loading-symbolic", "dim-label"),
    };
    // Spinner i ikonica u istom kontejneru: red ima istu visinu u svakom stanju
    // (ikonica je davala red od 19 px, spinner 18 — kartica je „disala“ za 1 px).
    inner.set_halign(gtk::Align::Center);
    inner.set_valign(gtk::Align::Center);
    let w = gtk::Box::builder().width_request(16).height_request(16).valign(gtk::Align::Start).margin_top(2).build();
    w.append(&inner);
    let w = w.upcast::<gtk::Widget>();
    w.set_tooltip_text(Some(status.tooltip()));
    w
}

/// Izgrađen red: opis + widgeti (stanje, ključ, vrednost).
#[derive(Debug)]
struct InfoRow {
    spec: RowSpec,
    status: gtk::Widget,
    key: gtk::Label,
    value: gtk::Label,
}

/// Dugme analize u zaglavlju kartice: tekst, akcija, tooltip, istaknuto.
fn set_header_button(b: &gtk::Button, label: &str, action: &str, tooltip: &str, suggested: bool) {
    b.set_label(label);
    b.set_action_name(Some(action));
    b.set_tooltip_text(Some(tooltip));
    if suggested {
        b.add_css_class("suggested-action");
    } else {
        b.remove_css_class("suggested-action");
    }
}

mod imp {
    use super::*;

    #[derive(Debug, Default, gtk::CompositeTemplate)]
    #[template(resource = "/rs/recast/Recast/ui/preview.ui")]
    pub struct Preview {
        #[template_child]
        pub aspect: TemplateChild<gtk::AspectFrame>,
        #[template_child]
        pub frame_card: TemplateChild<gtk::Frame>,
        #[template_child]
        pub stack: TemplateChild<gtk::Stack>,
        #[template_child]
        pub loading_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub message_page: TemplateChild<adw::StatusPage>,
        #[template_child]
        pub scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub picture: TemplateChild<gtk::Picture>,
        #[template_child]
        pub crop_area: TemplateChild<gtk::DrawingArea>,
        #[template_child]
        pub prev_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub next_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub prev_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub next_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub position_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub position_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub frame_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub frame_info_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub tools_revealer: TemplateChild<gtk::Revealer>,
        #[template_child]
        pub crop_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub zoom_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub player_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub thumbs_grid: TemplateChild<gtk::Grid>,
        #[template_child]
        pub analysis_spinner: TemplateChild<adw::Spinner>,
        #[template_child]
        pub analysis_state: TemplateChild<gtk::Label>,
        #[template_child]
        pub analysis_progress: TemplateChild<gtk::ProgressBar>,
        #[template_child]
        pub analysis_reestimate: TemplateChild<gtk::Button>,
        #[template_child]
        pub analysis_clips: TemplateChild<gtk::Button>,
        #[template_child]
        pub analysis_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub info_grid: TemplateChild<gtk::Grid>,

        pub item: RefCell<Option<QueueItem>>,
        pub selected: Cell<usize>,
        pub shown_thumbs: Cell<usize>,
        pub thumb_buttons: RefCell<Vec<gtk::ToggleButton>>,
        /// Sličice (učitane): zamena za pun kadar dok se on učitava.
        /// Redovi kartice Analysis (menjaju se na mestu — `render_rows`).
        pub(super) info_rows: RefCell<Vec<super::InfoRow>>,
        /// Slika i vreme u dugmetu sličice (dugmad se koriste i za sledeći video).
        pub thumb_parts: RefCell<Vec<(gtk::Picture, gtk::Label)>>,
        pub thumb_textures: RefCell<Vec<Option<gdk::Texture>>>,
        /// 1:1: vrednosti skrola na početku prevlačenja; centar čeka veličinu slike.
        pub pan_start: Cell<(f64, f64)>,
        pub center_pending: Cell<bool>,
        /// Miš je iznad kadra (strelice vidljive).
        pub hover: Cell<bool>,
        /// Umesto kadra je prikazana mreža sličica.
        pub grid_mode: Cell<bool>,
        /// Red enkodira — probni enkod čeka (red Estimate to kaže).
        pub encoder_busy: Cell<bool>,
        /// Putanja trenutno učitane teksture (da se ne učitava ponovo).
        pub loaded: RefCell<Option<PathBuf>>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for Preview {
        const NAME: &'static str = "RecastPreview";
        type Type = super::Preview;
        type ParentType = gtk::Box;

        fn class_init(klass: &mut Self::Class) {
            klass.bind_template();
        }

        fn instance_init(obj: &glib::subclass::InitializingObject<Self>) {
            obj.init_template();
        }
    }

    impl ObjectImpl for Preview {
        fn constructed(&self) {
            self.parent_constructed();
            self.obj().setup();
        }
    }

    impl WidgetImpl for Preview {}
    impl BoxImpl for Preview {}
}

glib::wrapper! {
    pub struct Preview(ObjectSubclass<imp::Preview>)
        @extends gtk::Box, gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget, gtk::Orientable;
}

impl Preview {
    fn setup(&self) {
        let imp = self.imp();
        imp.crop_area.set_draw_func(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, cr, w, h| this.draw_crop(cr, w, h)
        ));
        imp.crop_toggle.connect_toggled(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.imp().crop_area.queue_draw()
        ));
        imp.zoom_toggle.connect_toggled(clone!(
            #[weak(rename_to = this)]
            self,
            move |b| this.set_zoom(b.is_active())
        ));
        imp.player_button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.open_in_player()
        ));
        imp.prev_button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.step(-1)
        ));
        imp.next_button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.step(1)
        ));
        imp.position_button.connect_clicked(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.show_grid(true)
        ));
        imp.stack.connect_transition_running_notify(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| this.update_position_button()
        ));
        self.setup_pan();
        self.set_zoom(false);
        self.setup_frame_navigation();
    }

    /// Strelice se vide dok je miš iznad kadra; ←/→ i točkić (osim u 1:1 — tada
    /// točkić skroluje sliku) menjaju kadar.
    fn setup_frame_navigation(&self) {
        let imp = self.imp();
        let motion = gtk::EventControllerMotion::new();
        motion.connect_enter(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _, _| {
                this.imp().hover.set(true);
                this.update_nav();
            }
        ));
        motion.connect_leave(clone!(
            #[weak(rename_to = this)]
            self,
            move |_| {
                this.imp().hover.set(false);
                this.update_nav();
            }
        ));
        imp.frame_card.add_controller(motion);

        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        scroll.connect_scroll(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _, dy| {
                if this.imp().zoom_toggle.is_active() || this.imp().grid_mode.get() || dy == 0.0 {
                    return glib::Propagation::Proceed;
                }
                this.step(if dy > 0.0 { 1 } else { -1 });
                glib::Propagation::Stop
            }
        ));
        imp.frame_card.add_controller(scroll);

        let keys = gtk::ShortcutController::new();
        let back = gtk::CallbackAction::new(clone!(
            #[weak(rename_to = this)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, _| {
                if !this.imp().grid_mode.get() {
                    return glib::Propagation::Proceed;
                }
                this.show_grid(false);
                glib::Propagation::Stop
            }
        ));
        keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string("Escape"), Some(back)));
        for (trigger, delta) in [("Left", -1), ("Right", 1)] {
            let action = gtk::CallbackAction::new(clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    if this.imp().stack.visible_child_name().as_deref() != Some("frame") {
                        return glib::Propagation::Proceed;
                    }
                    this.step(delta);
                    glib::Propagation::Stop
                }
            ));
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(trigger), Some(action)));
        }
        // Alati kadra: C = Crop Overlay, 1 = 1:1, P = Open in Player (samo nad kadrom).
        for (trigger, tool) in [("c", 0), ("1|KP_1", 1), ("p", 2)] {
            let action = gtk::CallbackAction::new(clone!(
                #[weak(rename_to = this)]
                self,
                #[upgrade_or]
                glib::Propagation::Proceed,
                move |_, _| {
                    let imp = this.imp();
                    if imp.stack.visible_child_name().as_deref() != Some("frame") {
                        return glib::Propagation::Proceed;
                    }
                    match tool {
                        0 => imp.crop_toggle.set_active(!imp.crop_toggle.is_active()),
                        1 => imp.zoom_toggle.set_active(!imp.zoom_toggle.is_active()),
                        _ => this.open_in_player(),
                    }
                    glib::Propagation::Stop
                }
            ));
            keys.add_shortcut(gtk::Shortcut::new(gtk::ShortcutTrigger::parse_string(trigger), Some(action)));
        }
        self.add_controller(keys);
    }

    /// Prethodni / sledeći kadar (bez prelaska preko kraja).
    fn step(&self, delta: i32) {
        let imp = self.imp();
        let n = imp.item.borrow().as_ref().and_then(|i| i.frames()).map(|f| f.samples.len()).unwrap_or(0);
        if n == 0 {
            return;
        }
        let next = (imp.selected.get() as i32 + delta).clamp(0, n as i32 - 1) as usize;
        if next != imp.selected.get() {
            self.select(next);
        }
    }

    /// Mreža sličica ↔ kadar, u istoj kartici: mreža klizi odozdo (odakle je dugme),
    /// kadar se vraća klizanjem nadole.
    fn show_grid(&self, grid: bool) {
        let imp = self.imp();
        if imp.grid_mode.get() == grid {
            return;
        }
        imp.grid_mode.set(grid);
        imp.stack.set_transition_type(if grid {
            gtk::StackTransitionType::OverUp
        } else {
            gtk::StackTransitionType::UnderDown
        });
        self.refresh();
        imp.stack.set_transition_type(gtk::StackTransitionType::Crossfade);
        if grid {
            if let Some(b) = imp.thumb_buttons.borrow().get(imp.selected.get()) {
                b.grab_focus();
            }
        }
    }

    fn select(&self, index: usize) {
        let imp = self.imp();
        imp.selected.set(index);
        if let Some(b) = imp.thumb_buttons.borrow().get(index) {
            b.set_active(true);
        }
        self.refresh();
    }

    /// „▦ 3 / 12“ samo nad kadrom, i tek kad mreža završi klizanje (ne preko nje).
    fn update_position_button(&self) {
        let imp = self.imp();
        imp.position_button.set_visible(
            !imp.grid_mode.get()
                && !imp.stack.is_transition_running()
                && imp.stack.visible_child_name().as_deref() == Some("frame"),
        );
    }

    /// Strelice: vidljive dok je miš iznad kadra, bez one koja vodi preko kraja.
    fn update_nav(&self) {
        let imp = self.imp();
        let n = imp.item.borrow().as_ref().and_then(|i| i.frames()).map(|f| f.samples.len()).unwrap_or(0);
        let shown = imp.hover.get() && imp.stack.visible_child_name().as_deref() == Some("frame");
        let i = imp.selected.get();
        imp.prev_revealer.set_reveal_child(shown && i > 0);
        imp.next_revealer.set_reveal_child(shown && i + 1 < n);
        // Alati i crop ovog kadra: samo dok je miš iznad kadra (ne preko mreže sličica).
        imp.tools_revealer.set_reveal_child(shown && !imp.grid_mode.get());
        imp.frame_info_revealer.set_reveal_child(shown && !imp.grid_mode.get() && !imp.frame_label.label().is_empty());
    }

    /// Razmera kartice kadra = razmera prikaza (anamorfni izvor razvučen po SAR-u).
    fn update_aspect(&self, item: &QueueItem) {
        let imp = self.imp();
        let ratio = match item.frames() {
            Some(fa) if fa.display_h > 0 => fa.display_w as f64 / fa.display_h as f64,
            _ => item
                .info()
                .and_then(|i| i.primary_video().cloned())
                .filter(|v| v.height > 0)
                .map(|v| {
                    let sar = v
                        .sar
                        .as_deref()
                        .and_then(|s| crate::media::probe::parse_rational(&s.replace(':', "/")))
                        .filter(|s| *s > 0.0)
                        .unwrap_or(1.0);
                    v.width as f64 * sar / v.height as f64
                })
                .unwrap_or(16.0 / 9.0),
        };
        if (imp.aspect.ratio() as f64 - ratio).abs() > 0.001 {
            imp.aspect.set_ratio(ratio as f32);
        }
    }

    /// Prikazuje stavku (ili ništa). Poziva se i kad stigne novi deo analize.
    pub fn set_item(&self, item: Option<&QueueItem>) {
        let imp = self.imp();
        let changed = imp.item.borrow().as_ref() != item;
        if changed {
            imp.item.replace(item.cloned());
            imp.selected.set(0);
            imp.shown_thumbs.set(0);
            imp.loaded.replace(None);
            imp.picture.set_paintable(None::<&gdk::Paintable>);
            // Dugmad sličica ostaju (sakrivena) za sledeći video — nova dugmad (48 widgeta)
            // traže proračun stilova i merenje, što je seckalo prelaz na drugi video.
            for (b, (pic, _)) in imp.thumb_buttons.borrow().iter().zip(imp.thumb_parts.borrow().iter()) {
                b.set_visible(false);
                pic.set_paintable(None::<&gdk::Paintable>);
            }
            imp.grid_mode.set(false);
            imp.thumb_textures.borrow_mut().clear();
        }
        self.refresh();
    }

    /// Samo kartica Analysis (posle izmene podešavanja: procena postaje zastarela →
    /// Re-estimate u zaglavlju), bez ponovnog prikaza kadra.
    /// Red enkodira / stao (`Window::encoder_busy`). Vraća `true` kad se stanje promenilo.
    pub fn set_encoder_busy(&self, busy: bool) -> bool {
        if self.imp().encoder_busy.replace(busy) == busy {
            return false;
        }
        self.refresh_analysis();
        true
    }

    pub fn refresh_analysis(&self) {
        let fa = self.imp().item.borrow().as_ref().and_then(|i| i.frames());
        self.fill_info(fa.as_ref());
    }

    pub fn refresh(&self) {
        let imp = self.imp();
        let item = imp.item.borrow().clone();
        imp.player_button.set_sensitive(item.is_some());
        let Some(item) = item else {
            self.show_message("No file selected", "");
            self.fill_info(None);
            self.update_nav();
            return;
        };
        self.update_aspect(&item);

        match (item.frames(), item.state()) {
            (Some(fa), _) if !fa.samples.is_empty() => {
                self.sync_thumbs(&fa);
                let idx = imp.selected.get().min(fa.samples.len() - 1);
                self.show_sample(&fa, idx);
                imp.stack.set_visible_child_name(if imp.grid_mode.get() { "grid" } else { "frame" });
                self.fill_info(Some(&fa));
            }
            (Some(fa), _) if fa.is_complete() => {
                let err = fa.errors.first().cloned().unwrap_or_default();
                self.show_message("Frames could not be extracted", &err);
                self.fill_info(Some(&fa));
            }
            (_, ItemState::Error) => {
                self.show_message("File could not be read", &item.error());
                self.fill_info(None);
            }
            _ => {
                let label = if item.state() == ItemState::Ready && item.frames_busy() {
                    "Extracting frames and detecting black bars…"
                } else {
                    "Reading metadata…"
                };
                imp.loading_label.set_label(label);
                imp.stack.set_visible_child_name("loading");
                self.fill_info(None);
            }
        }
        self.update_position_button();
        self.update_nav();
    }

    fn show_message(&self, title: &str, description: &str) {
        let imp = self.imp();
        imp.message_page.set_title(title);
        imp.message_page.set_description(Some(&glib::markup_escape_text(&shorten(description, 240))));
        imp.stack.set_visible_child_name("message");
        imp.frame_label.set_label("");
        imp.position_button.set_visible(false);
    }

    /// Sličice u mreži 4 × 3 (dodaju se kako stižu). Slika + vreme ispod, na crnom.
    fn sync_thumbs(&self, fa: &FrameAnalysis) {
        const COLUMNS: usize = 4;
        let imp = self.imp();
        // Sličice se dekodiraju van UI niti (12 PNG-ova ≈ 30 ms koje su seckale animaciju
        // pri otvaranju videa iz keša); slika se postavi kad stigne.
        let mut pending = Vec::new();
        for (pos, s) in fa.samples.iter().enumerate().skip(imp.shown_thumbs.get()) {
            imp.thumb_textures.borrow_mut().push(None);
            let tooltip = format!("Frame {} · {}", pos + 1, format_duration(s.time));
            let reuse = imp.thumb_buttons.borrow().get(pos).cloned().zip(imp.thumb_parts.borrow().get(pos).cloned());
            if let Some((button, (pic, time))) = reuse {
                time.set_label(&format_duration(s.time));
                button.set_tooltip_text(Some(&tooltip));
                button.set_active(pos == imp.selected.get());
                button.set_visible(true);
                pending.push((pos, s.thumb.clone(), pic));
                continue;
            }
            let pic = gtk::Picture::new();
            pending.push((pos, s.thumb.clone(), pic.clone()));
            pic.set_can_shrink(true);
            pic.set_content_fit(gtk::ContentFit::Contain);
            pic.set_vexpand(true);
            let time = gtk::Label::builder().label(format_duration(s.time)).css_classes(["caption", "numeric"]).build();
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
            b.append(&pic);
            b.append(&time);

            let button = gtk::ToggleButton::builder()
                .child(&b)
                .css_classes(["flat", "frame-thumb"])
                .tooltip_text(tooltip)
                .build();
            if let Some(first) = imp.thumb_buttons.borrow().first() {
                button.set_group(Some(first));
            }
            button.set_active(pos == imp.selected.get());
            button.connect_clicked(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    this.select(pos);
                    this.show_grid(false);
                }
            ));
            imp.thumbs_grid.attach(&button, (pos % COLUMNS) as i32, (pos / COLUMNS) as i32, 1, 1);
            imp.thumb_buttons.borrow_mut().push(button);
            imp.thumb_parts.borrow_mut().push((pic, time));
        }
        imp.shown_thumbs.set(fa.samples.len());
        if pending.is_empty() {
            return;
        }
        let item = imp.item.borrow().clone();
        let paths: Vec<_> = pending.iter().map(|(_, p, _)| p.clone()).collect();
        glib::spawn_future_local(clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let textures = gio::spawn_blocking(move || {
                    paths.iter().map(|p| gdk::Texture::from_filename(p).ok()).collect::<Vec<_>>()
                })
                .await
                .unwrap_or_default();
                let imp = this.imp();
                if *imp.item.borrow() != item {
                    return;
                }
                for ((pos, _, pic), tex) in pending.into_iter().zip(textures) {
                    pic.set_paintable(tex.as_ref());
                    if let Some(slot) = imp.thumb_textures.borrow_mut().get_mut(pos) {
                        *slot = tex.clone();
                    }
                    // Izabran kadar još bez slike (pun kadar se učitava) — odmah sličica.
                    if pos == imp.selected.get() && imp.picture.paintable().is_none() && !imp.zoom_toggle.is_active() {
                        imp.picture.set_paintable(tex.as_ref());
                        imp.crop_area.queue_draw();
                    }
                }
            }
        ));
    }

    fn show_sample(&self, fa: &FrameAnalysis, idx: usize) {
        let imp = self.imp();
        let s = &fa.samples[idx];
        imp.position_label.set_label(&format!("{} / {} · {}", idx + 1, fa.total, format_duration(s.time)));
        let summary = fa.crop_summary();
        imp.frame_label.set_label(&match s.crop {
            None => "This frame: black bars not detected".to_string(),
            Some(c) if c.is_full(fa.source_w, fa.source_h) => "This frame: no black bars".to_string(),
            Some(c) if Some(c) == summary.mode => format!("This frame: {} — same as the suggestion", c.label()),
            Some(c) => format!("This frame: {} — differs from the suggestion (orange)", c.label()),
        });
        self.update_nav();

        if imp.loaded.borrow().as_ref() == Some(&s.full) {
            imp.crop_area.queue_draw();
            return;
        }
        imp.loaded.replace(Some(s.full.clone()));
        // Odmah sličica ovog kadra (mala, već učitana), pa pun kadar kad se učita — bez
        // treptaja prethodnog kadra (npr. dok mreža klizi nazad). U 1:1 sličica bi bila
        // sitna, pa tamo ostaje prethodni kadar do učitavanja.
        if !imp.zoom_toggle.is_active() {
            if let Some(Some(thumb)) = imp.thumb_textures.borrow().get(idx) {
                imp.picture.set_paintable(Some(thumb));
                imp.crop_area.queue_draw();
            }
        }
        let path = s.full.clone();
        glib::spawn_future_local(clone!(
            #[weak(rename_to = this)]
            self,
            async move {
                let p = path.clone();
                let tex = gio::spawn_blocking(move || gdk::Texture::from_filename(&p)).await;
                // Korisnik je u međuvremenu možda izabrao drugi kadar.
                if this.imp().loaded.borrow().as_ref() != Some(&path) {
                    return;
                }
                if let Ok(Ok(tex)) = tex {
                    this.imp().picture.set_paintable(Some(&tex));
                }
                this.imp().crop_area.queue_draw();
            }
        ));
    }

    /// 1:1 (korisnik 2026-11-30: „u malom prozoru i sa skrolovima je katastrofa“): bez
    /// traka za skrol (`External` — skroluje se, ali se trake ne crtaju), slika se pomera
    /// prevlačenjem (kursor ručica, `setup_pan`) i točkićem; pogled kreće od centra kadra.
    fn set_zoom(&self, one_to_one: bool) {
        let imp = self.imp();
        let policy = if one_to_one { gtk::PolicyType::External } else { gtk::PolicyType::Never };
        imp.scroller.set_policy(policy, policy);
        imp.picture.set_can_shrink(!one_to_one);
        imp.picture.set_content_fit(if one_to_one { gtk::ContentFit::ScaleDown } else { gtk::ContentFit::Contain });
        imp.scroller.set_cursor_from_name(one_to_one.then_some("grab"));
        imp.center_pending.set(one_to_one);
        if one_to_one {
            self.center_view();
        }
        imp.crop_area.queue_draw();
    }

    /// Pogled 1:1 na sredinu kadra (kad su veličine već poznate; inače čim stignu —
    /// `center_pending` u `setup_pan`).
    fn center_view(&self) {
        let imp = self.imp();
        let mut done = false;
        for adj in [imp.scroller.hadjustment(), imp.scroller.vadjustment()] {
            let room = adj.upper() - adj.page_size();
            if room > 0.0 {
                adj.set_value(room / 2.0);
                done = true;
            }
        }
        if done {
            imp.center_pending.set(false);
        }
    }

    /// Prevlačenje mišem u 1:1: slika ide za mišem (kursor ručica → stisnuta ručica).
    fn setup_pan(&self) {
        let imp = self.imp();
        let drag = gtk::GestureDrag::new();
        drag.connect_drag_begin(clone!(
            #[weak(rename_to = this)]
            self,
            move |g, _, _| {
                let imp = this.imp();
                if !imp.zoom_toggle.is_active() {
                    g.set_state(gtk::EventSequenceState::Denied);
                    return;
                }
                imp.pan_start.set((imp.scroller.hadjustment().value(), imp.scroller.vadjustment().value()));
                imp.scroller.set_cursor_from_name(Some("grabbing"));
            }
        ));
        drag.connect_drag_update(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, dx, dy| {
                let imp = this.imp();
                let (h, v) = imp.pan_start.get();
                imp.scroller.hadjustment().set_value(h - dx);
                imp.scroller.vadjustment().set_value(v - dy);
            }
        ));
        drag.connect_drag_end(clone!(
            #[weak(rename_to = this)]
            self,
            move |_, _, _| {
                let imp = this.imp();
                if imp.zoom_toggle.is_active() {
                    imp.scroller.set_cursor_from_name(Some("grab"));
                }
            }
        ));
        imp.scroller.add_controller(drag);
        // Veličina slike u 1:1 stiže posle rasporeda (i kad se učita pun kadar) → centar.
        for adj in [imp.scroller.hadjustment(), imp.scroller.vadjustment()] {
            adj.connect_changed(clone!(
                #[weak(rename_to = this)]
                self,
                move |_| {
                    if this.imp().center_pending.get() {
                        // Van rasporeda: promena usred `size_allocate` ne pomera Viewport.
                        let this = this.downgrade();
                        glib::idle_add_local_once(move || {
                            if let Some(this) = this.upgrade() {
                                if this.imp().center_pending.get() {
                                    this.center_view();
                                }
                            }
                        });
                    }
                }
            ));
        }
    }

    // ------------------------------------------------------------ crop okvir

    fn draw_crop(&self, cr: &gtk::cairo::Context, w: i32, h: i32) {
        let imp = self.imp();
        if !imp.crop_toggle.is_active() {
            return;
        }
        let Some(item) = imp.item.borrow().clone() else { return };
        let Some(fa) = item.frames() else { return };
        let Some(sample) = fa.samples.get(imp.selected.get().min(fa.samples.len().saturating_sub(1))) else {
            return;
        };
        let Some(paintable) = imp.picture.paintable() else { return };
        let (tw, th) = (paintable.intrinsic_width() as f64, paintable.intrinsic_height() as f64);
        if tw <= 0.0 || th <= 0.0 {
            return;
        }

        // Ista geometrija kao Picture (Contain / ScaleDown, centrirano).
        let (w, h) = (w as f64, h as f64);
        let mut scale = (w / tw).min(h / th);
        if imp.zoom_toggle.is_active() {
            scale = scale.min(1.0);
        }
        let (iw, ih) = (tw * scale, th * scale);
        let (ox, oy) = ((w - iw) / 2.0, (h - ih) / 2.0);
        // Crop je u pikselima izvora; prikaz može biti anamorfno razvučen.
        let fx = iw / fa.source_w as f64;
        let fy = ih / fa.source_h as f64;
        let to_rect = |c: CropRect| (ox + c.x as f64 * fx, oy + c.y as f64 * fy, c.w as f64 * fx, c.h as f64 * fy);

        let summary = fa.crop_summary();
        if let Some(mode) = summary.mode.filter(|m| !m.is_full(fa.source_w, fa.source_h)) {
            let (x, y, cw, ch) = to_rect(mode);
            // Zatamni ono što crop uklanja.
            cr.set_fill_rule(gtk::cairo::FillRule::EvenOdd);
            cr.rectangle(ox, oy, iw, ih);
            cr.rectangle(x, y, cw, ch);
            cr.set_source_rgba(0.0, 0.0, 0.0, 0.55);
            let _ = cr.fill();
            cr.set_line_width(2.0);
            cr.set_dash(&[8.0, 5.0], 0.0);
            cr.set_source_rgba(0.21, 0.52, 0.89, 1.0);
            cr.rectangle(x + 1.0, y + 1.0, cw - 2.0, ch - 2.0);
            let _ = cr.stroke();
        }
        // Ako ovaj kadar ima drugačiji crop od predloga, iscrtaj i njega.
        if let Some(own) = sample.crop.filter(|c| Some(*c) != summary.mode) {
            let (x, y, cw, ch) = to_rect(own);
            cr.set_line_width(1.5);
            cr.set_dash(&[3.0, 3.0], 0.0);
            cr.set_source_rgba(0.96, 0.62, 0.04, 1.0);
            cr.rectangle(x + 0.75, y + 0.75, cw - 1.5, ch - 1.5);
            let _ = cr.stroke();
        }
    }

    // ------------------------------------------------------------ analiza

    /// Kartica **Analysis**: red po merenju — stanje (spinner / ✓ / i), šta je
    /// izmereno i šta to znači za enkod („→ film-grain 4“). Dole puna analiza
    /// (CRF pretraga): dugme, napredak + Cancel ili rezultat.
    fn fill_info(&self, fa: Option<&FrameAnalysis>) {
        let imp = self.imp();
        let item = imp.item.borrow().clone();
        let info = item.as_ref().and_then(|i| i.info());
        let analysis = item.as_ref().and_then(|i| i.analysis()).unwrap_or_default();
        let stage = item.as_ref().map(|i| i.analysis_stage()).unwrap_or_default();
        let run = item.as_ref().and_then(|i| i.quality_run());
        let settings = item.as_ref().and_then(|i| i.group()).map(|g| g.current_settings());
        let zscale = self
            .root()
            .and_downcast::<super::Window>()
            .and_then(|w| w.imp().system.get().map(|s| s.zscale))
            .unwrap_or(true);
        let report = analysis_report(&Input {
            info: info.as_ref(),
            frames: fa,
            frames_busy: item.as_ref().is_some_and(|i| i.frames_busy()),
            analysis: &analysis,
            stage: &stage,
            run: run.as_ref().map(|r| Search { text: &r.text, fraction: r.fraction, measured: &r.measured }),
            settings: settings.as_ref(),
            encoder_busy: imp.encoder_busy.get(),
            zscale,
        });
        imp.analysis_spinner.set_visible(report.busy);
        // Napredak pune analize: tanka traka na ivici zaglavlja + procenat u stanju —
        // ne dodaje red u karticu.
        imp.analysis_progress.set_visible(report.progress.is_some());
        imp.analysis_progress.set_fraction(report.progress.unwrap_or(0.0));
        imp.analysis_state.set_label(&report.state);
        // Dugmad su u zaglavlju kartice (Re-estimate / Full Analysis · Run Again · Cancel),
        // pa tekst redova ide do kraja kartice.
        imp.analysis_reestimate.set_visible(report.reestimate);
        imp.analysis_clips.set_visible(report.clips);
        let b = &report.button;
        let action = match b.action {
            Action::Full => "win.full-analysis",
            Action::Cancel => "win.cancel-analysis",
            Action::StopEstimate => "win.stop-estimate",
        };
        set_header_button(&imp.analysis_button, b.label, action, b.tip, b.suggested);
        self.render_rows(report.rows);
    }

    /// Redovi kartice Analysis: isti raspored (broj redova, prelamanje) → samo izmene na
    /// postojećim widgetima; inače iznova. `fill_info` se zove na svaki korak analize, a
    /// nova gradnja + merenje ~20 labela je seckalo animaciju pri otvaranju videa.
    fn render_rows(&self, specs: Vec<RowSpec>) {
        let imp = self.imp();
        let grid = &imp.info_grid;
        let mut rows = imp.info_rows.borrow_mut();
        let same_layout = rows.len() == specs.len() && rows.iter().zip(&specs).all(|(r, s)| r.spec.wrap == s.wrap);
        if !same_layout {
            while let Some(c) = grid.first_child() {
                grid.remove(&c);
            }
            rows.clear();
        }
        for (i, spec) in specs.into_iter().enumerate() {
            let r = i as i32;
            if let Some(row) = rows.get_mut(i) {
                if row.spec == spec {
                    continue;
                }
                if row.spec.status != spec.status {
                    grid.remove(&row.status);
                    row.status = status_widget(spec.status);
                    grid.attach(&row.status, 0, r, 1, 1);
                }
                if row.key.label() != spec.key {
                    row.key.set_label(&spec.key);
                }
                if row.value.label() != spec.value {
                    row.value.set_label(&spec.value);
                }
                row.status.set_tooltip_text(Some(spec.tip.as_deref().unwrap_or(spec.status.tooltip())));
                row.key.set_tooltip_text(spec.tip.as_deref());
                row.spec = spec;
                continue;
            }
            let status = status_widget(spec.status);
            grid.attach(&status, 0, r, 1, 1);
            let key = gtk::Label::builder().label(&spec.key).xalign(0.0).valign(gtk::Align::Start).css_classes(["dim-label"]).build();
            grid.attach(&key, 1, r, 1, 1);
            let value = gtk::Label::builder().label(&spec.value).xalign(0.0).hexpand(true).selectable(true).build();
            if spec.wrap {
                value.set_wrap(true);
                value.set_wrap_mode(pango::WrapMode::WordChar);
                // Bez ovoga je minimalna širina jedna reč, pa minimalna visina naraste preko visine prozora.
                value.set_width_chars(30);
            } else {
                value.set_ellipsize(pango::EllipsizeMode::End);
                value.set_single_line_mode(true);
                // Tooltip sa celim tekstom, samo kad je stvarno skraćen.
                value.set_has_tooltip(true);
                value.connect_query_tooltip(|l, _, _, _, tooltip| {
                    if !l.layout().is_ellipsized() {
                        return false;
                    }
                    tooltip.set_text(Some(&l.label()));
                    true
                });
            }
            grid.attach(&value, 2, r, 1, 1);
            if let Some(t) = &spec.tip {
                status.set_tooltip_text(Some(t));
                key.set_tooltip_text(Some(t));
            }
            rows.push(InfoRow { spec, status, key, value });
        }
    }

    // ------------------------------------------------------------ plejer

    fn open_in_player(&self) {
        let imp = self.imp();
        let Some(item) = imp.item.borrow().clone() else { return };
        let path = item.path_buf();
        let time = item
            .frames()
            .and_then(|fa| fa.samples.get(imp.selected.get()).map(|s| s.time))
            .unwrap_or(0.0);
        // Plejer iz Preferences › General › Player (mpv / VLC / Celluloid kreću od kadra).
        crate::player::open(&path, time);
    }
}

