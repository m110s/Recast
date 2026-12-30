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
    encode::{EncoderKind, plan, rules},
    media::{
        MediaInfo,
        analysis::{Estimate, NoiseLevel},
        frames::{CropRect, FrameAnalysis},
    },
    queue::{ItemState, QueueItem, settings::{Detected, FoundCrf}},
    util::{format_duration, format_size, vmaf_label},
};

/// Stanje reda u kartici Analysis.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Status {
    Waiting,
    Busy,
    Done,
    /// Obaveštenje (ranije žuti ⚠) — sivo „i“; korisnik 2026-11-27: žuti trouglovi
    /// „plaše i nerviraju“. Boja samo za prave greške (`Error`).
    Note,
    Error,
    Info,
}

impl Status {
    fn widget(self) -> gtk::Widget {
        let icon = |name: &str, class: &str| {
            let i = gtk::Image::from_icon_name(name);
            i.add_css_class(class);
            i.upcast::<gtk::Widget>()
        };
        let inner = match self {
            Self::Busy => {
                let s = adw::Spinner::new();
                s.set_size_request(16, 16);
                s.upcast()
            }
            Self::Done => icon("emblem-ok-symbolic", "success"),
            Self::Note => icon("dialog-information-symbolic", "dim-label"),
            Self::Error => icon("dialog-error-symbolic", "error"),
            Self::Waiting => icon("content-loading-symbolic", "dim-label"),
            Self::Info => icon("dialog-information-symbolic", "dim-label"),
        };
        // Spinner i ikonica u istom kontejneru: red ima istu visinu u svakom stanju
        // (ikonica je davala red od 19 px, spinner 18 — kartica je „disala“ za 1 px).
        inner.set_halign(gtk::Align::Center);
        inner.set_valign(gtk::Align::Center);
        let w = gtk::Box::builder().width_request(16).height_request(16).valign(gtk::Align::Start).margin_top(2).build();
        w.append(&inner);
        let w = w.upcast::<gtk::Widget>();
        w.set_tooltip_text(Some(self.tooltip()));
        w
    }

    /// Podrazumevan tooltip; napomene dobijaju svoj (objašnjenje) preko `tip`.
    fn tooltip(self) -> &'static str {
        match self {
            Self::Busy => "Working…",
            Self::Done => "Done",
            Self::Note => "Note — nothing is wrong, the encode works; read the text",
            Self::Error => "Error",
            Self::Waiting => "Waiting",
            Self::Info => "Information",
        }
    }
}

/// Red kartice Analysis (ono što `fill_info` izračuna, pre widgeta).
#[derive(Clone, PartialEq, Debug)]
struct RowSpec {
    status: Status,
    key: String,
    value: String,
    wrap: bool,
    tip: Option<String>,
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
/// Zrno / uklanjanje zrna / VB u jednom kratkom opisu (red Noise u kartici Analysis).
fn grain_desc((fg, dn, vb): (u8, bool, bool), vb_part: bool) -> String {
    let mut t = if fg > 0 { format!("film-grain {fg}") } else { "no film grain".into() };
    if dn {
        t.push_str(" + remove source grain");
    }
    if vb_part {
        t.push_str(if vb { ", Variance Boost" } else { ", no Variance Boost" });
    }
    t
}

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

/// Procena bajtova za ceo fajl: video iz probnog enkoda, audio i titlovi iz izbora traka
/// (`audio_bytes` / `subtitle_bytes`).
pub(super) fn estimate_bytes(e: &Estimate, info: &MediaInfo, r: &plan::Resolved) -> Option<(f64, f64)> {
    let d = info.duration?;
    let video = e.bytes_per_sec * d;
    let other: f64 = r.audio.iter().filter(|a| a.keep).filter_map(|a| audio_bytes(a, d)).sum::<f64>()
        + r.subtitles.iter().filter(|t| t.keep).filter_map(|t| subtitle_bytes(t, d)).sum::<f64>();
    Some((video, other))
}

/// Veličina audio trake u izlazu: Opus po bitrate-u, kopija / FLAC po izvoru (FLAC je
/// procena — bez gubitka je obično ~ kao TrueHD / DTS-HD MA izvor).
pub(super) fn audio_bytes(a: &plan::ResolvedAudio, duration: f64) -> Option<f64> {
    match a.codec {
        crate::queue::settings::AudioCodec::Opus => Some(a.bitrate as f64 * 1000.0 / 8.0 * duration),
        _ => a.stream.bit_rate.map(|b| b as f64 / 8.0 * duration),
    }
}

/// Veličina titla (kopija) iz statistike izvora.
pub(super) fn subtitle_bytes(t: &plan::ResolvedSubtitle, duration: f64) -> Option<f64> {
    t.stream.bit_rate.map(|b| b as f64 / 8.0 * duration)
}

/// Brzina pravog enkoda: probni enkod × naučeni odnos (`speed`); `true` = kalibrisano.
pub(super) fn estimate_fps(e: &Estimate, r: &plan::Resolved) -> Option<(f64, bool)> {
    (e.fps > 0.0).then(|| match crate::speed::factor(&estimate_bucket(e, r)) {
        Some(f) => (e.fps * f.ratio, true),
        None => (e.fps, false),
    })
}

/// „≈ 2.1 GB (video 1.6 GB + audio 0.5 GB) · −68% · encode ≈ 25 min (14 fps)“.
fn estimate_text(e: &Estimate, info: &MediaInfo, r: &plan::Resolved) -> String {
    let Some(d) = info.duration else { return "unknown duration".into() };
    let Some((video, audio)) = estimate_bytes(e, info, r) else { return "unknown duration".into() };
    let total = video + audio;
    let mut parts = vec![if audio > 0.0 {
        format!("≈ {} (video {} + audio / subtitles {})", format_size(total as u64), format_size(video as u64), format_size(audio as u64))
    } else {
        format!("≈ {} (video)", format_size(total as u64))
    }];
    if let Some(src) = info.size.filter(|s| *s > 0) {
        let pct = (total / src as f64 - 1.0) * 100.0;
        parts.push(format!("{}{:.0}% vs. source", if pct < 0.0 { "−" } else { "+" }, pct.abs()));
    }
    let fps = r.video.stream.fps.unwrap_or(24.0);
    // Brzina probnog enkoda × odnos naučen iz pravih enkoda iste grupe (`speed`).
    if let Some((real, calibrated)) = estimate_fps(e, r) {
        let how = if calibrated { "calibrated" } else { "uncalibrated" };
        parts.push(format!("encode ≈ {} ({real:.1} fps, {how})", format_duration(d * fps / real)));
    }
    parts.join(" · ")
}

/// Grupa kalibracije za brzinu probnog enkoda: ona sa kojom je probni enkod rađen (posle
/// promene enkodera stara procena ne sme da dobije faktor novog — SVT 5.8 fps × faktor
/// GPU-a), a za stari keš bez nje — trenutna.
pub(super) fn estimate_bucket(e: &Estimate, r: &plan::Resolved) -> String {
    if e.speed_bucket.is_empty() {
        crate::speed::bucket(r.video.encoder, r.video.preset, r.video.tier_height())
    } else {
        e.speed_bucket.clone()
    }
}

/// Tooltip reda Estimate: odakle je vreme enkoda.
fn estimate_tip(e: &Estimate, r: &plan::Resolved) -> String {
    let bucket = estimate_bucket(e, r);
    match crate::speed::factor(&bucket) {
        Some(f) => format!(
            "Size from a test encode of {} clips × 4 s spread over the video. Time: the test encode ran at {:.1} fps; real encodes with these settings ({}) were {:.2}× that speed (learned from {} encode{}), so ≈ {:.1} fps.",
            (e.seconds / 4.0).round() as u32,
            e.fps,
            bucket.replace('|', " · "),
            f.ratio,
            f.encodes,
            if f.encodes == 1 { "" } else { "s" },
            e.fps * f.ratio
        ),
        None => format!(
            "Size from a test encode of {} clips × 4 s spread over the video. Time: the test encode speed ({:.1} fps) — short clips include encoder start-up, so for 4K the real encode is usually much faster. After the first full encode with these settings ({}) the time is calibrated.",
            (e.seconds / 4.0).round() as u32,
            e.fps,
            bucket.replace('|', " · ")
        ),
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
        let frames_busy = item.as_ref().is_some_and(|i| i.frames_busy());
        let group = item.as_ref().and_then(|i| i.group());
        let settings = group.as_ref().map(|g| g.current_settings());
        let resolved = match (&info, &settings) {
            (Some(i), Some(s)) => plan::resolve(i, s),
            _ => None,
        };
        let light_busy = stage.starts_with("Checking");
        let estimate_busy = stage.starts_with("Test encode");

        // Zaglavlje: spinner dok bilo šta radi.
        let busy = frames_busy || !stage.is_empty() || run.is_some();
        imp.analysis_spinner.set_visible(busy);
        // Napredak pune analize: tanka traka na ivici zaglavlja + procenat u stanju —
        // ne dodaje red u karticu.
        imp.analysis_progress.set_visible(run.is_some());
        imp.analysis_progress.set_fraction(run.as_ref().map(|r| r.fraction).unwrap_or(0.0));
        imp.analysis_state.set_label(&if let Some(run) = &run {
            format!("Full analysis · {:.0}%", run.fraction * 100.0)
        } else if busy {
            "Quick analysis…".to_string()
        } else if analysis.quality.is_some() {
            "Full analysis done".to_string()
        } else if analysis.has_light() {
            "Quick analysis done".to_string()
        } else {
            String::new()
        });

        // Dugmad su u zaglavlju kartice (Re-estimate / Full Analysis · Run Again · Cancel),
        // pa tekst redova ide do kraja kartice.
        imp.analysis_reestimate.set_visible(false);
        // Test Clips: isečci poslednjeg probnog enkoda (i zastarelog — prozor to kaže).
        imp.analysis_clips.set_visible(!estimate_busy && analysis.estimate.as_ref().is_some_and(|e| !e.clips.is_empty()));
        // Redovi čiji se tekst menja dok analiza radi (Crop, Interlace, Noise, Estimate,
        // Quality) su UVEK u jednom redu (elipsa, ceo tekst u tooltip-u) — prelamanje u
        // drugi red je menjalo visinu kartice i pomeralo kadar iznad (korisnik
        // 2026-11-28). Prelamaju se samo napomene koje se ne menjaju (`add_note`).
        // Prvo se skupe opisi redova, pa `render_rows` menja postojeće widgete na mestu.
        let specs: RefCell<Vec<RowSpec>> = RefCell::new(Vec::new());
        let put = |status: Status, key: &str, value: &str, wrap: bool| {
            specs.borrow_mut().push(RowSpec { status, key: key.into(), value: value.into(), wrap, tip: None });
        };
        let add = |status: Status, key: &str, value: &str| put(status, key, value, false);
        let add_note = |status: Status, key: &str, value: &str| put(status, key, value, true);
        // Objašnjenje napomene: tooltip na ikonici i ključu poslednjeg reda.
        let tip = |text: &str| {
            if let Some(last) = specs.borrow_mut().last_mut() {
                last.tip = Some(text.into());
            }
        };

        // ---- Crop
        match fa {
            None if frames_busy => add(Status::Busy, "Crop", "extracting frames and detecting black bars…"),
            None => add(Status::Waiting, "Crop", "waiting for the frames…"),
            Some(fa) => {
                let s = fa.crop_summary();
                let value = match s.mode {
                    None => "black bars not detected".to_string(),
                    Some(m) if m.is_full(fa.source_w, fa.source_h) => "no black bars — no crop needed".into(),
                    Some(m) => {
                        let (t, b, l, r) = m.margins(fa.source_w, fa.source_h);
                        format!("{} — removes top {t}, bottom {b}, left {l}, right {r} px", m.label())
                    }
                };
                let agree = format!("{value} · {}/{} frames agree", s.agree, s.detected);
                add(if fa.is_complete() { Status::Done } else { Status::Busy }, "Crop", &agree);
                if s.variable {
                    let safe = s.safe.map(|c| c.label()).unwrap_or_default();
                    add_note(Status::Note, "Aspect ratio", &format!("variable (e.g. IMAX scenes) — safe crop that cuts no frame: {safe}"));
                    tip("Some scenes fill more of the frame than others (IMAX). The suggested crop keeps every frame whole, so the wider scenes keep thin black bars. Change it in Video › Crop.");
                }
            }
        }

        // ---- Dolby Vision (jedino mesto gde se napominje; traka posla i red to ne ponavljaju)
        let dv_kept = resolved.as_ref().is_some_and(|r| r.video.dolby_vision.is_some());
        if let Some(dv) = info.as_ref().and_then(|i| i.primary_video()).and_then(|v| v.hdr.dolby_vision.clone()).filter(|_| dv_kept) {
            let crop = resolved.as_ref().is_some_and(|r| r.video.crop.is_some());
            add(
                Status::Done,
                "Dolby Vision",
                &format!(
                    "{} → AV1 P10.{} — kept (Video › Dolby Vision){}",
                    dv.label(),
                    if dv.profile == 5 { 0 } else { 1 },
                    if crop { " · active area reset for the crop" } else { "" }
                ),
            );
            tip(if dv.profile == 5 {
                "The RPU is copied as is. Profile 5 has no HDR10 base layer — without Dolby Vision support players show wrong colors."
            } else {
                "dovi_tool converts the RPU like profile 8.1 (the enhancement layer and its residual data are dropped — ffmpeg alone would keep them) and sets the active area (L5) to the cropped picture. The base layer is HDR10 with mastering display and MaxCLL, so players without AV1 Dolby Vision play HDR10."
            });
        } else if let Some(dv) = info.as_ref().and_then(|i| i.primary_video()).and_then(|v| v.hdr.dolby_vision.clone()) {
            let hdr10 = dv.profile != 5;
            add_note(
                Status::Note,
                "Dolby Vision",
                &if hdr10 {
                    format!("{} → HDR10 — the base layer is encoded with HDR10 metadata; the Dolby Vision layer is not carried over", dv.label())
                } else {
                    format!("{} — no HDR10 base layer; colors in the output will be wrong", dv.label())
                },
            );
            tip(if hdr10 {
                "The output plays as HDR10 everywhere, also on Dolby Vision TVs. Dolby Vision dynamic metadata (per-scene tone mapping) is dropped."
            } else {
                "Profile 5 uses its own color space (IPTPQc2) — without the Dolby Vision metadata players show green / purple colors."
            });
        }

        // ---- Interlace
        match analysis.interlace {
            Some(i) => {
                let action = if i.is_interlaced() { " → deinterlace (bwdif)" } else { "" };
                add(Status::Done, "Interlace", &format!("{}{action}", i.label()));
            }
            None if light_busy => add(Status::Busy, "Interlace", "checking…"),
            None => add(Status::Waiting, "Interlace", "waiting…"),
        }

        // ---- Šum
        match &analysis.noise {
            Some(n) => {
                let measured = Detected { noise: Some(n.level()), grain: Some(n.seen_level()), ..Default::default() };
                let grainy = rules::grainy(&measured);
                // Šta će enkod stvarno uraditi (podešavanja posla), a ne samo predlog —
                // ručna izmena u kartici Video se vidi i ovde (korisnik 2026-12-13).
                let mut changed: Option<String> = None;
                let action = match (resolved.as_ref(), settings.as_ref()) {
                    (Some(r), Some(s)) if r.video.encoder == EncoderKind::SvtAv1 => {
                        let d = &s.detected;
                        let sugg_fg = rules::auto_film_grain(d, rules::DEFAULT_GRAIN_DENOISE);
                        let sugg = (sugg_fg, sugg_fg > 0 && rules::DEFAULT_GRAIN_DENOISE, rules::auto_variance_boost(d));
                        let now = (r.video.film_grain, r.video.grain_denoise, r.video.variance_boost.is_some());
                        let vb_part = rules::has_grain(&measured) || now.2 != sugg.2;
                        if now == sugg {
                            format!(" → {}", grain_desc(now, vb_part))
                        } else {
                            changed = Some(format!(
                                "Changed in Video: {}. Suggested for this source: {}.",
                                grain_desc(now, true),
                                grain_desc(sugg, true)
                            ));
                            format!(" → {} (changed · suggested {})", grain_desc(now, vb_part), grain_desc(sugg, false))
                        }
                    }
                    (Some(r), _) if r.video.encoder == EncoderKind::X265 && grainy => " → tune grain".into(),
                    _ => String::new(),
                };
                let what = match n.seen {
                    // HDR taman i čist za oko, a šumovit za enkoder (Sense and Sensibility).
                    Some(seen) if grainy && n.seen_level() < NoiseLevel::Moderate => format!(
                        "{} to the eye, noisy HDR signal (σ {seen:.2} / {:.2})",
                        n.seen_level().label(),
                        n.sigma
                    ),
                    Some(seen) => format!("{} (σ {seen:.2}, HDR signal {:.2})", n.seen_level().label(), n.sigma),
                    None => format!("{} (σ {:.2})", n.level().label(), n.sigma),
                };
                add(Status::Done, "Noise", &format!("{what}{action}"));
                let hdr_tip = n.seen.map(|seen| format!(
                    "HDR noise is measured twice:\n\n• on the picture as it looks (tone-mapped to SDR): σ {seen:.2} — sets the film grain strength;\n• on the HDR signal itself (PQ code values): σ {:.2} — dark noise is much stronger there and costs the encoder a lot, so it also counts for the CRF and Variance Boost.",
                    n.sigma
                ));
                match (changed, hdr_tip) {
                    (Some(c), Some(h)) => tip(&format!("{c}\n\n{h}")),
                    (Some(c), None) => tip(&c),
                    (None, Some(h)) => tip(&h),
                    (None, None) => {}
                }
            }
            None if light_busy => add(Status::Busy, "Noise", "measuring…"),
            None => add(Status::Waiting, "Noise", "waiting…"),
        }

        // ---- Procena (probni enkod)
        match (&analysis.estimate, &info, &resolved) {
            // Dok radi: koji isečak (blagi prekid — Stop u zaglavlju kartice).
            _ if estimate_busy => {
                let clips = crate::media::analysis::ESTIMATE_CLIPS;
                let text = match stage.split_once(": ") {
                    Some((_, rest)) => format!("test encode of 4 s clips — {rest}"),
                    None => format!("test encode of {clips} clips × 4 s…"),
                };
                add(Status::Busy, "Estimate", &text);
                tip("A test encode of short clips spread over the video measures size and speed with the current settings. Stop (top right) finishes the clip in progress and estimates from the clips encoded so far — less accurate.");
            }
            (Some(e), Some(info), Some(r)) => {
                let mut text = estimate_text(e, info, r);
                // Dok se procena ponovo računa, tekst ostaje isti (bez dodatka). Oznaka je
                // na POČETKU — red je u jednom redu sa elipsom, na kraju se nije videla.
                let stale = e.key != plan::video_key(&r.video) && !estimate_busy;
                if stale {
                    text = format!("for the old settings: {text}");
                    imp.analysis_reestimate.set_visible(!estimate_busy);
                }
                add(
                    if estimate_busy { Status::Busy } else if stale { Status::Note } else { Status::Done },
                    "Estimate",
                    &text,
                );
                if stale {
                    tip("The video settings changed after the test encode, so the size and time are for the old settings. Re-estimate runs it again.");
                } else if !estimate_busy {
                    tip(&estimate_tip(e, r));
                }
            }
            _ if imp.encoder_busy.get() => {
                add(Status::Waiting, "Estimate", "waits until the queue finishes or is paused");
                tip("A test encode now would take CPU from the running encode and measure the wrong speed. It starts by itself when the queue stops or is paused.");
            }
            _ => add(Status::Waiting, "Estimate", "after crop, interlace and noise"),
        }

        // ---- Puna analiza (CRF pretraga)
        if let Some(run) = &run {
            // Jedan red (napredak je traka u zaglavlju): korak, pa izmereno kratko.
            let measured: Vec<String> = run.measured.iter().map(|(c, v)| format!("{c} → {v:.1}")).collect();
            let text = if measured.is_empty() {
                run.text.clone()
            } else {
                format!("{} · tested CRF {}", run.text, measured.join(", "))
            };
            let line = format!("finding the CRF for VMAF {} — {text}", vmaf_label(rules::target_vmaf()));
            let line = if resolved.as_ref().is_some_and(|r| r.video.encoder.is_hw()) { line.replace("CRF", "QP") } else { line };
            add(Status::Busy, "Quality", &line);
            set_header_button(&imp.analysis_button, "Cancel", "win.cancel-analysis", "Stop the full analysis", false);
        } else {
            let target = rules::target_vmaf();
            let hdr = resolved.as_ref().is_some_and(|r| rules::is_hdr(&r.video.stream));
            // Ručni CRF / QP (kartica Video): red kaže šta se stvarno koristi.
            let crf_changed = settings.as_ref().is_some_and(|s| s.crf.is_some());
            // Predlog bez pune analize i odakle je: „28 (23 from Preferences + 5 for a grainy source)“, „25 for 1080p“.
            let suggested = |r: &plan::Resolved, from: &str| {
                let base = rules::default_crf(r.video.encoder, &r.video.stream, r.video.tier_height());
                let raise = settings.as_ref().map_or(0, |s| {
                    rules::grain_crf_raise(r.video.encoder, hdr, &s.detected, rules::grain_denoise(s))
                });
                match raise {
                    0 => format!("{base} {from}"),
                    n => format!("{} ({base} {from} + {n} for a grainy source)", base + n),
                }
            };
            let (status, text, label) = match (&analysis.quality, &resolved) {
                (_, Some(r)) if hdr && crf_changed => (
                    Status::Done,
                    format!(
                        "HDR — CRF {} (changed in Video; suggested {}). Full Analysis is not used for HDR: VMAF does not detect banding in HDR video.",
                        r.video.crf,
                        suggested(r, "from Preferences")
                    ),
                    "Full Analysis",
                ),
                (_, Some(r)) if hdr && r.video.encoder.is_hw() => (
                    Status::Done,
                    format!(
                        "HDR — QP {} from Preferences. Full Analysis is not used for HDR: VMAF does not detect banding in HDR video.",
                        rules::default_crf(r.video.encoder, &r.video.stream, r.video.tier_height())
                    ),
                    "Full Analysis",
                ),
                (_, Some(r)) if hdr => (
                    Status::Done,
                    format!(
                        "HDR — CRF {}{}. Full Analysis is not used for HDR: VMAF does not detect banding in HDR video.",
                        suggested(r, "from Preferences"),
                        if r.video.variance_boost.is_some() { ", recommended for HDR together with Variance Boost" } else { "" }
                    ),
                    "Full Analysis",
                ),
                (_, Some(r)) if crf_changed => (
                    Status::Done,
                    format!(
                        "CRF {} — changed in Video (suggested {}) · Full Analysis finds the CRF for VMAF {}",
                        r.video.crf,
                        rules::auto_crf(
                            r.video.encoder,
                            &r.video.stream,
                            &settings.as_ref().map(|s| s.detected.clone()).unwrap_or_default(),
                            settings.as_ref().is_some_and(rules::grain_denoise),
                            r.video.tier_height()
                        ),
                        vmaf_label(target)
                    ),
                    if analysis.quality.is_some() { "Run Again" } else { "Full Analysis" },
                ),
                (Some(q), Some(r)) if q.encoder != r.video.encoder => (
                    Status::Note,
                    format!("searched for {} (CRF {}) — the encoder has changed", q.encoder.label(), q.crf),
                    "Full Analysis",
                ),
                (Some(q), Some(r)) if !FoundCrf::new(q.encoder, q.crf, q.target).applies(r.video.encoder, target) => (
                    Status::Note,
                    format!(
                        "searched for VMAF {} (CRF {}) — the target is now VMAF {} (Preferences), so CRF {} is used until the analysis runs again",
                        vmaf_label(q.target),
                        q.crf,
                        vmaf_label(target),
                        r.video.crf
                    ),
                    "Run Again",
                ),
                (Some(q), _) if q.capped => (
                    Status::Note,
                    format!(
                        "CRF {} · VMAF {:.1} — VMAF {} would need more than {:.0}% of the source video size (the source is already compressed), so the best CRF below that is used · {} test encodes",
                        q.crf,
                        q.vmaf,
                        vmaf_label(q.target),
                        crate::media::analysis::MAX_SIZE_SHARE * 100.0,
                        q.steps.len()
                    ),
                    "Run Again",
                ),
                (Some(q), _) if q.vmaf < q.target => (
                    Status::Note,
                    format!(
                        "VMAF {} not reached — the best tested CRF {} gives VMAF {:.1} · {} test encodes",
                        vmaf_label(q.target),
                        q.crf,
                        q.vmaf,
                        q.steps.len()
                    ),
                    "Run Again",
                ),
                (Some(q), _) => (
                    Status::Done,
                    format!(
                        "CRF {} reaches VMAF {:.1} (target {}) · {} test encodes",
                        q.crf,
                        q.vmaf,
                        vmaf_label(q.target),
                        q.steps.len()
                    ),
                    "Run Again",
                ),
                (None, Some(r)) => (
                    Status::Waiting,
                    format!(
                        "not searched — CRF {} · Full Analysis finds the CRF for VMAF {} (2–10 min)",
                        suggested(r, &{
                            let (w, h) = r.video.out_size();
                            format!("for {}p", plan::res_class(w, h))
                        }),
                        vmaf_label(target)
                    ),
                    "Full Analysis",
                ),
                (None, None) => (Status::Waiting, "not searched".into(), "Full Analysis"),
            };
            set_header_button(
                &imp.analysis_button,
                label,
                "win.full-analysis",
                if hdr {
                    "Not used for HDR — VMAF does not detect banding in HDR video"
                } else {
                    "Test encodes + VMAF: the highest CRF that reaches the quality target"
                },
                analysis.quality.is_none() && !hdr,
            );
            // Probni enkod u toku: dugme je blagi prekid (procena iz urađenih isečaka).
            if estimate_busy {
                set_header_button(
                    &imp.analysis_button,
                    "Stop",
                    "win.stop-estimate",
                    "Stop the test encode after the clip in progress and estimate from the clips encoded so far",
                    false,
                );
            }
            // GPU (VAAPI): parametar kvaliteta je QP (qindex), ne CRF.
            let text = if resolved.as_ref().is_some_and(|r| r.video.encoder.is_hw()) { text.replace("CRF", "QP") } else { text };
            // HDR: tekst se ne menja (nema pune analize), pa sme da se prelama.
            if hdr {
                add_note(status, "Quality", &text);
            } else {
                add(status, "Quality", &text);
            }
            if matches!(status, Status::Note) {
                tip("The CRF from the earlier full analysis does not fit the current settings (or could not reach the target). The encode still works with the CRF shown; Run Again searches anew.");
            }
        }

        // Red postoji od ffprobe-a (ne tek sa kadrovima) — kartica ne raste i ne pomera kadar.
        let predicted = || {
            let hdr = info.as_ref().and_then(|i| i.primary_video()).is_some_and(|v| v.hdr.transfer.is_some());
            let zscale = self
                .root()
                .and_downcast::<super::Window>()
                .and_then(|w| w.imp().system.get().map(|s| s.zscale))
                .unwrap_or(true);
            crate::media::frames::tonemap_note(hdr, zscale)
        };
        if let Some(t) = fa.map(|f| f.tonemap.clone()).unwrap_or_else(predicted) {
            let (text, long) = crate::media::frames::tonemap_tip(&t);
            add(Status::Info, "Preview", text);
            tip(long);
        }
        let mut errors = analysis.errors.clone();
        if let Some(fa) = fa {
            errors.extend(fa.errors.iter().cloned());
        }
        // Jedan red (ffmpeg greške umeju da budu dugačke — npr. menu klip od 0 s sa diska),
        // cela poruka u tooltip-u.
        if !errors.is_empty() {
            let frames = errors.iter().filter(|e| e.starts_with("frame ")).count();
            let mut short: Vec<String> = errors
                .iter()
                .filter(|e| !e.starts_with("frame "))
                .map(|e| e.split(':').next().unwrap_or(e).trim().to_string())
                .collect();
            if frames > 0 {
                short.insert(0, format!("{frames} frame{} could not be extracted", if frames == 1 { "" } else { "s" }));
            }
            add(Status::Error, "Errors", &short.join(" · "));
            tip(&errors.iter().map(|e| shorten(e, 400)).collect::<Vec<_>>().join("\n\n"));
        }
        self.render_rows(specs.into_inner());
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
                    row.status = spec.status.widget();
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
            let status = spec.status.widget();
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

/// Tekst do `max` znakova (sa „…“).
fn shorten(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &text[..i]),
        None => text.to_string(),
    }
}
