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
    util::format_duration,
};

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
        pub crop_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub zoom_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub player_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub thumbs_grid: TemplateChild<gtk::Grid>,
        #[template_child]
        pub analysis_state: TemplateChild<gtk::Label>,
        #[template_child]
        pub info_grid: TemplateChild<gtk::Grid>,

        pub item: RefCell<Option<QueueItem>>,
        pub selected: Cell<usize>,
        pub shown_thumbs: Cell<usize>,
        pub thumb_buttons: RefCell<Vec<gtk::ToggleButton>>,
        /// Sličice (učitane): zamena za pun kadar dok se on učitava.
        pub thumb_textures: RefCell<Vec<Option<gdk::Texture>>>,
        /// Miš je iznad kadra (strelice vidljive).
        pub hover: Cell<bool>,
        /// Umesto kadra je prikazana mreža sličica.
        pub grid_mode: Cell<bool>,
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
            while let Some(c) = imp.thumbs_grid.first_child() {
                imp.thumbs_grid.remove(&c);
            }
            imp.grid_mode.set(false);
            imp.thumb_buttons.borrow_mut().clear();
            imp.thumb_textures.borrow_mut().clear();
        }
        self.refresh();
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
                if imp.grid_mode.get() {
                    imp.frame_label.set_label("Click a frame to show it · Esc goes back");
                }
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
        imp.message_page.set_description(Some(&glib::markup_escape_text(description)));
        imp.stack.set_visible_child_name("message");
        imp.frame_label.set_label("");
        imp.position_button.set_visible(false);
    }

    /// Sličice u mreži 4 × 3 (dodaju se kako stižu). Slika + vreme ispod, na crnom.
    fn sync_thumbs(&self, fa: &FrameAnalysis) {
        const COLUMNS: usize = 4;
        let imp = self.imp();
        for s in fa.samples.iter().skip(imp.shown_thumbs.get()) {
            let texture = gdk::Texture::from_filename(&s.thumb).ok();
            let pic = gtk::Picture::new();
            pic.set_paintable(texture.as_ref());
            imp.thumb_textures.borrow_mut().push(texture);
            pic.set_can_shrink(true);
            pic.set_content_fit(gtk::ContentFit::Contain);
            pic.set_vexpand(true);
            let time = gtk::Label::builder().label(format_duration(s.time)).css_classes(["caption", "numeric"]).build();
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).build();
            b.append(&pic);
            b.append(&time);

            let pos = imp.thumb_buttons.borrow().len();
            let button = gtk::ToggleButton::builder()
                .child(&b)
                .css_classes(["flat", "frame-thumb"])
                .tooltip_text(format!("Frame {} · {}", pos + 1, format_duration(s.time)))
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
        }
        imp.shown_thumbs.set(fa.samples.len());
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

    fn set_zoom(&self, one_to_one: bool) {
        let imp = self.imp();
        let policy = if one_to_one { gtk::PolicyType::Automatic } else { gtk::PolicyType::Never };
        imp.scroller.set_policy(policy, policy);
        imp.picture.set_can_shrink(!one_to_one);
        imp.picture.set_content_fit(if one_to_one { gtk::ContentFit::ScaleDown } else { gtk::ContentFit::Contain });
        imp.crop_area.queue_draw();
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

    // ------------------------------------------------------------ informacije

    fn fill_info(&self, fa: Option<&FrameAnalysis>) {
        let imp = self.imp();
        imp.analysis_state.set_label(&match fa {
            None => String::new(),
            Some(fa) if fa.is_complete() => format!("{} frames", fa.total),
            Some(fa) => format!("{}/{} frames", fa.samples.len(), fa.total),
        });
        let grid = &imp.info_grid;
        while let Some(c) = grid.first_child() {
            grid.remove(&c);
        }
        let mut rows: Vec<(&str, String)> = Vec::new();
        match fa {
            None => rows.push(("Crop", "waiting for the frames…".into())),
            Some(fa) => {
                let s = fa.crop_summary();
                let crop = match s.mode {
                    None => "not detected".to_string(),
                    Some(m) if m.is_full(fa.source_w, fa.source_h) => "no black bars — no crop needed".into(),
                    Some(m) => {
                        let (t, b, l, r) = m.margins(fa.source_w, fa.source_h);
                        format!("{} (removes top {t}, bottom {b}, left {l}, right {r} px)", m.label())
                    }
                };
                rows.push(("Crop", crop));
                let progress = if fa.is_complete() { String::new() } else { " · analysis in progress".into() };
                rows.push(("Agreement", format!("{}/{} frames agree{progress}", s.agree, s.detected)));
                if s.variable {
                    let safe = s.safe.map(|c| c.label()).unwrap_or_default();
                    rows.push((
                        "⚠ Aspect ratio",
                        format!("variable (e.g. IMAX scenes) — safe crop that cuts no frame: {safe}"),
                    ));
                }
                let disp = if (fa.display_w, fa.display_h) != (fa.source_w, fa.source_h) {
                    format!(" (displayed {}×{}, anamorphic)", fa.display_w, fa.display_h)
                } else {
                    String::new()
                };
                rows.push(("Source", format!("{}×{}{disp}", fa.source_w, fa.source_h)));
                rows.push(("Display", fa.tonemap.clone().unwrap_or_else(|| "SDR".into())));
                if !fa.errors.is_empty() {
                    rows.push(("Errors", fa.errors.join(" · ")));
                }
            }
        }
        for (i, (k, v)) in rows.into_iter().enumerate() {
            let k = gtk::Label::builder().label(k).xalign(0.0).valign(gtk::Align::Start).css_classes(["dim-label"]).build();
            let v = gtk::Label::builder()
                .label(v)
                .xalign(0.0)
                .hexpand(true)
                .wrap(true)
                .wrap_mode(pango::WrapMode::WordChar)
                // Bez ovoga je minimalna širina jedna reč, pa minimalna visina naraste preko visine prozora.
                .width_chars(40)
                .selectable(true)
                .build();
            grid.attach(&k, 0, i as i32, 1, 1);
            grid.attach(&v, 1, i as i32, 1, 1);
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

        if let Some(mpv) = glib::find_program_in_path("mpv") {
            let _ = std::process::Command::new(mpv)
                .arg(format!("--start={time:.3}"))
                .arg("--")
                .arg(&path)
                .spawn();
        } else {
            let uri = gio::File::for_path(&path).uri();
            let _ = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
        }
    }
}
