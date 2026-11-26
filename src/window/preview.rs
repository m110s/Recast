//! Kartica „Pregled“: kadar sa crop okvirom, 1:1 zum, traka sličica, otvaranje u plejeru.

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
        pub frame_label: TemplateChild<gtk::Label>,
        #[template_child]
        pub crop_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub zoom_toggle: TemplateChild<gtk::ToggleButton>,
        #[template_child]
        pub player_button: TemplateChild<gtk::Button>,
        #[template_child]
        pub thumbs_scroller: TemplateChild<gtk::ScrolledWindow>,
        #[template_child]
        pub thumbs_box: TemplateChild<gtk::Box>,
        #[template_child]
        pub info_grid: TemplateChild<gtk::Grid>,

        pub item: RefCell<Option<QueueItem>>,
        pub selected: Cell<usize>,
        pub shown_thumbs: Cell<usize>,
        pub thumb_buttons: RefCell<Vec<gtk::ToggleButton>>,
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
    /// Traka sličica nema vertikalni skrol, pa GTK točkić pretvara u horizontalno
    /// pomeranje samo iznad klizača. Ovde: vertikalni točkić bilo gde iznad trake
    /// pomera je levo/desno (jedan zubac ≈ jedna sličica; touchpad u pikselima).
    fn setup_thumbs_scroll(&self) {
        let scroller = self.imp().thumbs_scroller.get();
        let controller = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
        controller.set_propagation_phase(gtk::PropagationPhase::Capture);
        controller.connect_scroll(clone!(
            #[weak]
            scroller,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |c, _dx, dy| {
                let adj = scroller.hadjustment();
                if adj.upper() - adj.page_size() <= 0.0 {
                    return glib::Propagation::Proceed;
                }
                let step = match c.unit() {
                    gtk::gdk::ScrollUnit::Wheel => 176.0,
                    _ => 1.0,
                };
                adj.set_value(adj.value() + dy * step);
                glib::Propagation::Stop
            }
        ));
        scroller.add_controller(controller);
    }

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
        self.set_zoom(false);
        self.setup_thumbs_scroll();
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
            while let Some(c) = imp.thumbs_box.first_child() {
                imp.thumbs_box.remove(&c);
            }
            imp.thumb_buttons.borrow_mut().clear();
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
            return;
        };

        match (item.frames(), item.state()) {
            (Some(fa), _) if !fa.samples.is_empty() => {
                self.sync_thumbs(&fa);
                let idx = imp.selected.get().min(fa.samples.len() - 1);
                self.show_sample(&fa, idx);
                imp.stack.set_visible_child_name("frame");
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
    }

    fn show_message(&self, title: &str, description: &str) {
        let imp = self.imp();
        imp.message_page.set_title(title);
        imp.message_page.set_description(Some(&glib::markup_escape_text(description)));
        imp.stack.set_visible_child_name("message");
        imp.frame_label.set_label("");
    }

    /// Dodaje sličice koje su stigle od poslednjeg osvežavanja.
    fn sync_thumbs(&self, fa: &FrameAnalysis) {
        let imp = self.imp();
        for s in fa.samples.iter().skip(imp.shown_thumbs.get()) {
            let pic = gtk::Picture::for_filename(&s.thumb);
            pic.set_can_shrink(true);
            pic.set_content_fit(gtk::ContentFit::Contain);
            pic.set_size_request(144, 81);
            let time = gtk::Label::builder().label(format_duration(s.time)).css_classes(["caption"]).build();
            let b = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(4).build();
            b.append(&pic);
            b.append(&time);

            let pos = imp.thumb_buttons.borrow().len();
            let button = gtk::ToggleButton::builder().child(&b).css_classes(["flat"]).build();
            if let Some(first) = imp.thumb_buttons.borrow().first() {
                button.set_group(Some(first));
            }
            button.set_active(pos == imp.selected.get());
            button.connect_toggled(clone!(
                #[weak(rename_to = this)]
                self,
                move |b| {
                    if b.is_active() {
                        this.imp().selected.set(pos);
                        this.refresh();
                    }
                }
            ));
            imp.thumbs_box.append(&button);
            imp.thumb_buttons.borrow_mut().push(button);
        }
        imp.shown_thumbs.set(fa.samples.len());
    }

    fn show_sample(&self, fa: &FrameAnalysis, idx: usize) {
        let imp = self.imp();
        let s = &fa.samples[idx];
        let crop = s.crop.map(|c| format!(" · frame crop {}", c.label())).unwrap_or_default();
        imp.frame_label.set_label(&format!("Frame {}/{} · {}{crop}", idx + 1, fa.total, format_duration(s.time)));

        if imp.loaded.borrow().as_ref() == Some(&s.full) {
            imp.crop_area.queue_draw();
            return;
        }
        imp.loaded.replace(Some(s.full.clone()));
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
        let grid = &self.imp().info_grid;
        while let Some(c) = grid.first_child() {
            grid.remove(&c);
        }
        let mut rows: Vec<(&str, String)> = Vec::new();
        match fa {
            None => rows.push(("Crop", "waiting for frame analysis".into())),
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
                rows.push(("Crop (suggested)", crop));
                let progress = if fa.is_complete() { String::new() } else { " · analysis in progress".into() };
                rows.push(("Agreement", format!("{}/{} frames{progress}", s.agree, s.detected)));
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
        rows.push(("AV1 recommendation", "after test encodes (CRF search) — next phase".into()));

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
