//! Kartica **Tracks** — prepisana iz mkv-processor-a (`ui/stream_table.rs`,
//! `app/ui_creation.rs`): iste mere, razmaci, fontovi i princip rada.
//!
//! - Kartica „Tracks“ (`view card`, margine 8/8/4/4) zauzima CEO prostor (`vexpand`);
//!   `GtkColumnView` (`.stream-table`) sa kolonama Select 56 · Index 50 · Type 70 ·
//!   Codec 80 · Language 80 · Title 120 · Action 100 · Default 50 · Forced 60 (sve
//!   osim Select / Default / Forced se šire ravnomerno), sadržaj i naslovi centrirani,
//!   red 36 px, isključene trake prigušene (0.55), prazno = „—“.
//! - Default (jedna audio + jedan titl) i Forced (jedan titl) su isključivi radio;
//!   klik na uključen ga isključuje.
//! - Izabrana traka otvara panel ISPOD tabele (naslov sa ikonicom + boxed-list): tabela
//!   se skrati koliko treba. Skrol tabele se zaključa dok se panel pojavljuje (bez trzaja).
//! - Panel: za audio prvo konverzija (odmah otvorena — kod nas je bitna: Conversion,
//!   Bitrate, Channels, upozorenja, procena veličine), pa Language (katalog iz
//!   mkv-processor-a) i Title (↶).

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone, pango};

use super::{Window, job_pages::reset_button};
use crate::{
    catalog,
    encode::{plan, rules},
    media::{MediaInfo, probe::codec_display},
    queue::{
        JobGroup,
        settings::{AudioCodec, Chapters, Container, Downmix, TrackEdit},
    },
    util::{format_bitrate, format_size},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Video,
    Audio,
    Subtitle,
    /// Poglavlja (kao u mkv-processor-u: red u tabeli, uključen = prenose se).
    Chapters,
}

/// „Indeks“ reda Chapters (nije tok izvora; kolona Index ga ne prikazuje).
const CHAPTERS_ROW: u32 = u32::MAX;

/// „12 chapters“ / „1 chapter“.
fn chapters_label(n: usize) -> String {
    format!("{n} chapter{}", if n == 1 { "" } else { "s" })
}

/// Šta se radi sa poglavljima (kolona Action, panel).
fn chapters_action(c: Chapters) -> String {
    match c {
        Chapters::Copy => "Copy".into(),
        Chapters::Every(n) => format!("Every {n} min"),
        Chapters::Drop => "Drop".into(),
    }
}

/// Sadržaj jednog reda tabele (osvežava se posle svake izmene).
#[derive(Debug, Clone, Default)]
pub struct RowData {
    pub index: u32,
    pub kind: Kind,
    pub keep: bool,
    /// Predlog pravila (Preferences › Streams); `keep` različit od njega = ručna izmena.
    pub auto_keep: bool,
    pub codec: String,
    pub language: String,
    pub title: String,
    pub action: String,
    pub default: bool,
    pub forced: bool,
    /// Akcija se razlikuje od predloga (istaknuto).
    pub action_edited: bool,
    /// Traka ne može u izlaz (MP4 bez titlova) — checkbox neaktivan, ovo je tooltip.
    pub blocked: Option<&'static str>,
}

mod imp {
    use std::sync::OnceLock;

    use glib::subclass::Signal;

    use super::*;

    #[derive(Debug, Default)]
    pub struct TrackItem {
        pub data: RefCell<RowData>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for TrackItem {
        const NAME: &'static str = "RecastTrackItem";
        type Type = super::TrackItem;
    }

    impl ObjectImpl for TrackItem {
        fn signals() -> &'static [Signal] {
            static SIGNALS: OnceLock<Vec<Signal>> = OnceLock::new();
            SIGNALS.get_or_init(|| vec![Signal::builder("changed").build()])
        }
    }
}

glib::wrapper! {
    pub struct TrackItem(ObjectSubclass<imp::TrackItem>);
}

impl TrackItem {
    fn new(data: RowData) -> Self {
        let obj: Self = glib::Object::new();
        obj.imp().data.replace(data);
        obj
    }

    pub fn data(&self) -> RowData {
        self.imp().data.borrow().clone()
    }

    fn set_data(&self, data: RowData) {
        self.imp().data.replace(data);
        self.emit_by_name::<()>("changed", &[]);
    }
}

/// Stanje kartice koje mora da preživi ponovnu gradnju (izbor, skrol, otvoren panel).
#[derive(Debug, Default)]
pub struct TracksState {
    pub store: RefCell<Option<gio::ListStore>>,
    pub selection: RefCell<Option<gtk::SingleSelection>>,
    pub scroller: RefCell<Option<gtk::ScrolledWindow>>,
    pub panel: RefCell<Option<gtk::Box>>,
    pub panel_title: RefCell<Option<(gtk::Image, gtk::Label)>>,
    /// Kratka napomena pored naslova panela („Atmos objects lost“, neutralna oznaka).
    pub panel_note: RefCell<Option<gtk::Label>>,
    pub panel_list: RefCell<Option<gtk::ListBox>>,
    pub reset: RefCell<Option<gtk::Button>>,
    /// Izabrana traka (indeks toka).
    pub selected: Cell<Option<u32>>,
    /// Zaključana pozicija skrola dok se panel pojavljuje / nestaje.
    pub pinned_scroll: Rc<Cell<Option<f64>>>,
    pub pin_version: Rc<Cell<u32>>,
}

/// Redovi tabele iz izvora + podešavanja.
fn rows(info: &MediaInfo, s: &crate::queue::settings::JobSettings) -> Vec<RowData> {
    let Some(r) = plan::resolve(info, s) else { return Vec::new() };
    let lang = |l: &Option<String>| match l.as_deref() {
        None | Some("") | Some("und") => "Undetermined".to_string(),
        Some(code) => catalog::language_name(code),
    };
    let mut out = Vec::new();
    let v = &r.video;
    out.push(RowData {
        index: v.stream.index,
        kind: Kind::Video,
        keep: true,
        auto_keep: true,
        codec: codec_display(&v.stream.codec),
        language: lang(&v.language),
        title: v.title.clone().unwrap_or_default(),
        action: format!("{} · {} {}", v.encoder.short(), v.encoder.quality_name(), v.crf),
        action_edited: s.encoder.is_some() || s.crf.is_some(),
        default: false,
        forced: false,
        blocked: None,
    });
    for a in &r.audio {
        let e = s.track(a.stream.index);
        out.push(RowData {
            index: a.stream.index,
            kind: Kind::Audio,
            keep: a.keep,
            auto_keep: a.auto_keep,
            codec: format!("{} {}", a.stream.codec_label(), a.stream.channels_label()),
            language: lang(&a.language),
            title: a.title.clone().unwrap_or_default(),
            action: a.action_label(),
            action_edited: e.codec.is_some() || e.bitrate.is_some() || e.downmix.is_some(),
            default: a.default,
            forced: a.forced,
            blocked: None,
        });
    }
    for t in &r.subtitles {
        out.push(RowData {
            index: t.stream.index,
            kind: Kind::Subtitle,
            keep: t.keep,
            auto_keep: t.auto_keep,
            codec: codec_display(&t.stream.codec),
            language: lang(&t.language),
            title: t.title.clone().unwrap_or_default(),
            action: if !t.keep {
                "Drop".into()
            } else if t.stream.codec == "mov_text" {
                "To SRT".into()
            } else {
                "Copy".into()
            },
            action_edited: false,
            default: t.default,
            forced: t.forced,
            blocked: (r.container == Container::Mp4).then_some("MP4 can't hold subtitles — choose MKV in Output › Format to keep them"),
        });
    }
    // Poglavlja: red i kad ih izvor nema (mogu da se naprave).
    let made = match r.chapters {
        Chapters::Every(n) => info.duration.map(|d| plan::generated_chapters(d, n).len()).unwrap_or(0),
        _ => 0,
    };
    out.push(RowData {
        index: CHAPTERS_ROW,
        kind: Kind::Chapters,
        keep: r.chapters != Chapters::Drop,
        auto_keep: r.auto_chapters != Chapters::Drop,
        codec: String::new(),
        language: String::new(),
        title: match (info.chapters, r.chapters) {
            (_, Chapters::Every(_)) if made == 0 => "None — video too short".into(),
            (_, Chapters::Every(_)) => format!("{} (created)", chapters_label(made)),
            (0, _) => "None in the source".into(),
            (n, _) => chapters_label(n),
        },
        action: chapters_action(r.chapters),
        action_edited: s.chapters.is_some_and(|c| c != r.auto_chapters),
        default: false,
        forced: false,
        blocked: None,
    });
    out
}

fn is_image_subtitle(codec: &str) -> bool {
    matches!(codec, "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub")
}

impl Window {
    fn tracks(&self) -> &TracksState {
        &self.imp().tracks
    }

    pub(super) fn tracks_page(&self, group: &JobGroup, info: &MediaInfo) -> gtk::Widget {
        let t = self.tracks();
        let store = gio::ListStore::new::<TrackItem>();
        for d in rows(info, &group.settings()) {
            store.append(&TrackItem::new(d));
        }
        t.store.replace(Some(store.clone()));

        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        t.selection.replace(Some(selection.clone()));
        let view = gtk::ColumnView::new(Some(selection.clone()));
        view.add_css_class("stream-table");
        view.set_reorderable(false);
        view.set_show_column_separators(false);
        self.build_track_columns(&view);

        let scroller = gtk::ScrolledWindow::new();
        scroller.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroller.set_vexpand(true);
        scroller.set_min_content_height(180);
        scroller.set_child(Some(&view));
        t.scroller.replace(Some(scroller.clone()));
        self.setup_tracks_scroll_pin(&scroller);
        let table = jump_overlay(&scroller);

        // Zaglavlje liste (kao „Streams“ u mkv-processor-u): naslov + Reset to Auto.
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.set_margin_top(8);
        header.set_margin_bottom(4);
        header.set_margin_start(12);
        header.set_margin_end(8);
        let title = gtk::Label::new(Some("Tracks"));
        title.add_css_class("heading");
        title.set_halign(gtk::Align::Start);
        title.set_hexpand(true);
        let reset = gtk::Button::with_label("Reset to Auto");
        reset.add_css_class("flat");
        reset.set_tooltip_text(Some("Every track back to the suggestion (rules)"));
        reset.set_sensitive({ let s = group.settings(); !s.tracks.is_empty() || s.chapters.is_some() });
        reset.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                win.edit_settings(|s| {
                    s.tracks.clear();
                    s.chapters = None;
                });
                win.refresh_track_rows();
                win.fill_track_panel();
            }
        ));
        t.reset.replace(Some(reset.clone()));
        header.append(&title);
        header.append(&reset);

        let streams_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        streams_box.append(&header);
        streams_box.append(&table);
        let frame = gtk::Frame::new(None);
        frame.add_css_class("view");
        frame.add_css_class("card");
        frame.set_margin_start(8);
        frame.set_margin_end(8);
        frame.set_margin_top(4);
        frame.set_margin_bottom(4);
        frame.set_vexpand(true);
        frame.set_child(Some(&streams_box));

        // Panel izabrane trake (ispod; vidljiv samo dok je traka izabrana): naslov
        // iznad, redovi u kartici `view card` kao tabela Tracks.
        // Zaglavlje IZNAD kartice, kartica samo sa redovima (korisnik 2026-11-28: „lepše za oko“).
        let panel_header = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        panel_header.set_margin_bottom(8);
        panel_header.set_margin_start(12);
        panel_header.set_margin_end(12);
        let image = gtk::Image::new();
        image.add_css_class("accent");
        let label = gtk::Label::new(None);
        label.add_css_class("heading");
        label.set_halign(gtk::Align::Start);
        label.set_ellipsize(pango::EllipsizeMode::Middle);
        let note = gtk::Label::new(None);
        note.add_css_class("note-tag");
        note.set_halign(gtk::Align::End);
        note.set_visible(false);
        label.set_hexpand(false);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        panel_header.append(&image);
        panel_header.append(&label);
        panel_header.append(&note);
        panel_header.append(&spacer);
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::None);
        list.set_show_separators(true);
        list.add_css_class("card-list");
        let list_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(420)
            .child(&list)
            .build();
        let card = gtk::Frame::new(None);
        card.add_css_class("view");
        card.add_css_class("card");
        card.set_overflow(gtk::Overflow::Hidden);
        card.set_child(Some(&list_scroll));
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.set_margin_start(8);
        panel.set_margin_end(8);
        panel.set_margin_top(4);
        panel.set_margin_bottom(4);
        panel.append(&panel_header);
        panel.append(&card);
        panel.set_visible(false);
        t.panel.replace(Some(panel.clone()));
        t.panel_title.replace(Some((image, label)));
        t.panel_note.replace(Some(note));
        t.panel_list.replace(Some(list));

        selection.connect_selected_item_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |sel| {
                let index = sel.selected_item().and_downcast::<TrackItem>().map(|i| i.data().index);
                let t = win.tracks();
                if t.selected.get() == index {
                    return;
                }
                t.selected.set(index);
                // Skrol se zaključa PRE nego što se pojavi panel (tabela se skrati).
                win.pin_tracks_scroll(sel.selected());
                win.fill_track_panel();
            }
        ));
        // Ista traka ostaje izabrana posle ponovne gradnje kartice.
        let selected = t.selected.get();
        let pos = store.iter::<TrackItem>().position(|i| i.is_ok_and(|i| Some(i.data().index) == selected));
        match pos {
            Some(p) => selection.set_selected(p as u32),
            None => {
                t.selected.set(None);
                selection.set_selected(gtk::INVALID_LIST_POSITION);
            }
        }
        self.fill_track_panel();

        let page = gtk::Box::new(gtk::Orientation::Vertical, 16);
        // Vrh kartice na 24 px ispod zaglavlja (20 + 4 margina kartice), kao
        // AdwPreferencesPage u Video / Output i kadar u Overview-u.
        page.set_margin_top(20);
        page.set_margin_bottom(16);
        page.set_margin_start(16);
        page.set_margin_end(16);
        page.append(&frame);
        page.append(&panel);

        // Naslovi kolona centrirani kao sadržaj (GTK ih poravnava levo). Odmah, ne
        // u idle-u: zaglavlja nastaju već pri dodavanju kolona, a idle se izvršava
        // posle prvog crtanja — naslovi su se pri svakom novom videu iscrtali levo
        // pa skočili na sredinu (korisnik 2026-12-05).
        center_header_labels(view.upcast_ref());
        page.upcast()
    }

    /// Posle izmene: novi sadržaj redova (izbor, fokus i skrol ostaju).
    fn refresh_track_rows(&self) {
        let t = self.tracks();
        let Some(store) = t.store.borrow().clone() else { return };
        let Some(group) = self.work() else { return };
        let Some(info) = group.template().and_then(|t| t.info()) else { return };
        let s = group.settings();
        for d in rows(&info, &s) {
            if let Some(item) = store.iter::<TrackItem>().filter_map(Result::ok).find(|i| i.data().index == d.index) {
                item.set_data(d);
            }
        }
        if let Some(reset) = t.reset.borrow().as_ref() {
            reset.set_sensitive(!s.tracks.is_empty() || s.chapters.is_some());
        }
    }

    /// Poglavlja posla: isto kao predlog = Auto (`None`).
    fn set_chapters(&self, c: Chapters) {
        let Some(info) = self.work().and_then(|g| g.template()).and_then(|t| t.info()) else { return };
        let auto = rules::auto_chapters(info.chapters > 0);
        self.edit_settings(|s| s.chapters = (c != auto).then_some(c));
        self.refresh_track_rows();
        self.fill_track_panel();
    }

    /// Checkbox reda Chapters: uključen = poglavlja izvora, a bez njih napravljena (razmak
    /// iz Preferences, inače 10 min); isključen = bez poglavlja.
    fn set_chapters_kept(&self, on: bool) {
        let Some(info) = self.work().and_then(|g| g.template()).and_then(|t| t.info()) else { return };
        let minutes = match crate::settings::get().create_chapters_minutes {
            0 => 10,
            n => n,
        };
        self.set_chapters(match (on, info.chapters > 0) {
            (false, _) => Chapters::Drop,
            (true, true) => Chapters::Copy,
            (true, false) => Chapters::Every(minutes),
        });
    }

    /// Panel reda Chapters: izbor (Copy / Create every N min / None) i spisak poglavlja
    /// koja će biti u izlazu.
    fn chapters_panel(&self, list: &gtk::ListBox, info: &MediaInfo, r: &plan::Resolved) {
        let source_has = info.chapters > 0;
        let mut choices: Vec<(Chapters, String)> = Vec::new();
        if source_has {
            choices.push((Chapters::Copy, "Copy from the source".into()));
        }
        for &n in crate::settings::CHAPTER_INTERVALS.iter().filter(|&&n| n > 0) {
            choices.push((Chapters::Every(n), format!("Create every {n} minutes")));
        }
        choices.push((Chapters::Drop, "None".into()));
        let labels: Vec<&str> = choices.iter().map(|(_, l)| l.as_str()).collect();
        let pos = |c: Chapters| choices.iter().position(|(x, _)| *x == c).unwrap_or(0) as u32;
        let auto = pos(r.auto_chapters);
        let row = adw::ComboRow::new();
        row.set_title("Chapters");
        row.set_use_markup(false);
        row.set_subtitle(if source_has {
            "Created chapters replace the ones from the source"
        } else {
            "The source has no chapters — created ones (Chapter 01, 02…) help skipping in players"
        });
        row.set_model(Some(&gtk::StringList::new(&labels)));
        set_combo_factories(&row, |s| s.to_string());
        row.set_selected(pos(r.chapters));
        let reset = reset_button(&format!("Back to the suggestion ({})", labels[auto as usize]));
        reset.set_visible(row.selected() != auto);
        row.add_suffix(&reset);
        let values: Vec<Chapters> = choices.iter().map(|(c, _)| *c).collect();
        row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |r| {
                let Some(&c) = values.get(r.selected() as usize) else { return };
                // Panel se gradi iznova (spisak poglavlja) — posle zatvaranja popover-a.
                glib::idle_add_local_once(clone!(
                    #[weak]
                    win,
                    move || win.set_chapters(c)
                ));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            move |_| row.set_selected(auto)
        ));
        list.append(&row);

        let marks: Vec<(f64, String)> = match r.chapters {
            Chapters::Copy => info
                .chapter_list
                .iter()
                .enumerate()
                .map(|(i, c)| (c.start, c.title.clone().unwrap_or_else(|| format!("Chapter {:02}", i + 1))))
                .collect(),
            Chapters::Every(n) => info
                .duration
                .map(|d| plan::generated_chapters(d, n))
                .unwrap_or_default()
                .into_iter()
                .enumerate()
                .map(|(i, t)| (t, format!("Chapter {:02}", i + 1)))
                .collect(),
            Chapters::Drop => Vec::new(),
        };
        if marks.is_empty() {
            list.append(&dim_row(if r.chapters == Chapters::Drop {
                "No chapters in the output"
            } else {
                "The video is too short for chapters at this interval"
            }));
            return;
        }
        // Uvek ista visina panela (korisnik 2026-11-29: 20 poglavlja ili „svakih 10 min“ je
        // punilo ceo UI redovima): sažetak + vremenska traka; ceo spisak u popover-u (List).
        let duration = info.duration.unwrap_or(0.0);
        list.append(&chapters_summary_row(&marks, duration, r.chapters));
        list.append(&chapters_timeline_row(marks, duration));
    }

    fn edit_track(&self, index: u32, f: impl FnOnce(&mut TrackEdit)) {
        self.edit_settings(|s| s.edit_track(index, f));
        self.refresh_track_rows();
    }

    /// Default / Forced su isključivi: uključen na ovoj traci isključuje ostale iste
    /// vrste (Default: audio i titl posebno; Forced: samo titlovi).
    fn set_track_flag(&self, index: u32, kind: Kind, forced: bool, on: bool) {
        let Some(store) = self.tracks().store.borrow().clone() else { return };
        let others: Vec<u32> = store
            .iter::<TrackItem>()
            .filter_map(Result::ok)
            .map(|i| i.data())
            .filter(|d| d.kind == kind && d.index != index && if forced { d.forced } else { d.default })
            .map(|d| d.index)
            .collect();
        let set = move |t: &mut TrackEdit, v: bool| {
            if forced {
                t.forced = Some(v)
            } else {
                t.default = Some(v)
            }
        };
        self.edit_settings(|s| {
            s.edit_track(index, |t| set(t, on));
            if on {
                for o in others {
                    s.edit_track(o, |t| set(t, false));
                }
            }
        });
        self.refresh_track_rows();
    }

    // ------------------------------------------------------------ skrol (kao mkv-processor)

    /// Kad se pojavi / nestane panel, tabela se skrati i GTK pomeri skrol da zadrži
    /// kliknuti red — ovde se svaki takav pokušaj odmah vraća.
    fn setup_tracks_scroll_pin(&self, scroller: &gtk::ScrolledWindow) {
        let adj = scroller.vadjustment();
        let pin = |pinned: Rc<Cell<Option<f64>>>| {
            move |adj: &gtk::Adjustment| {
                let Some(v) = pinned.get() else { return };
                let target = v.min((adj.upper() - adj.page_size()).max(0.0));
                if (adj.value() - target).abs() > 0.5 {
                    adj.set_value(target);
                }
            }
        };
        adj.connect_value_changed(pin(self.tracks().pinned_scroll.clone()));
        adj.connect_changed(pin(self.tracks().pinned_scroll.clone()));
    }

    /// Zaključaj skrol; posle 150 ms otključaj i pomeri najmanje što treba da izabrani
    /// red bude vidljiv (redovi su iste visine — pozicija iz `upper / n`).
    fn pin_tracks_scroll(&self, pos: u32) {
        let t = self.tracks();
        let Some(scroller) = t.scroller.borrow().clone() else { return };
        let Some(store) = t.store.borrow().clone() else { return };
        let n = store.n_items();
        let adj = scroller.vadjustment();
        if t.pinned_scroll.get().is_none() {
            t.pinned_scroll.set(Some(adj.value()));
        }
        let version = t.pin_version.get().wrapping_add(1);
        t.pin_version.set(version);
        let (pinned, pin_version) = (t.pinned_scroll.clone(), t.pin_version.clone());
        glib::timeout_add_local_once(Duration::from_millis(150), move || {
            if pin_version.get() != version {
                return;
            }
            pinned.set(None);
            if n == 0 || pos == gtk::INVALID_LIST_POSITION || adj.upper() <= 0.0 {
                return;
            }
            let row_h = adj.upper() / n as f64;
            let (top, bottom) = (pos as f64 * row_h, (pos + 1) as f64 * row_h);
            let target = if top < adj.value() {
                top
            } else if bottom > adj.value() + adj.page_size() {
                bottom - adj.page_size()
            } else {
                return;
            };
            // Glatko, ne skokom (korisnik 2026-11-30: Chapters je poslednji red — panel
            // skrati tabelu pa je skrol skakao ~500 px u jednom kadru).
            let a = adj.clone();
            let anim = adw::TimedAnimation::new(
                &scroller,
                adj.value(),
                target,
                250,
                adw::CallbackAnimationTarget::new(move |v| a.set_value(v)),
            );
            anim.set_easing(adw::Easing::EaseOutCubic);
            anim.play();
        });
    }

    // ------------------------------------------------------------ kolone

    fn build_track_columns(&self, view: &gtk::ColumnView) {
        self.add_select_column(view);
        add_label_column(view, "Index", 50, |d| if d.kind == Kind::Chapters { String::new() } else { d.index.to_string() }, false);
        add_label_column(
            view,
            "Type",
            70,
            |d| {
                match d.kind {
                    Kind::Video => "Video",
                    Kind::Audio => "Audio",
                    Kind::Subtitle => "Subtitle",
                    Kind::Chapters => "Chapters",
                }
                .into()
            },
            false,
        );
        add_label_column(view, "Codec", 80, |d| d.codec.clone(), false);
        add_label_column(view, "Language", 80, |d| d.language.clone(), false);
        add_label_column(view, "Title", 120, |d| d.title.clone(), false);
        add_label_column(view, "Action", 100, |d| d.action.clone(), true);
        self.add_radio_column(view, "Default", "Default track — one audio and one subtitle", false);
        self.add_radio_column(view, "Forced", "Forced subtitle — shown even when subtitles are off (one subtitle)", true);
    }

    /// Select: checkbox (video je uvek uključen). Visinu reda (36 px) drži 28×28 ćelija.
    fn add_select_column(&self, view: &gtk::ColumnView) {
        let factory = gtk::SignalListItemFactory::new();
        let win = self.downgrade();
        factory.connect_setup(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let check = gtk::CheckButton::new();
            check.set_halign(gtk::Align::Center);
            check.set_valign(gtk::Align::Center);
            check.set_size_request(28, 28);
            check.set_tooltip_text(Some("Include in output"));
            let (win, cell_weak) = (win.clone(), cell.downgrade());
            check.connect_toggled(move |c| {
                let (Some(win), Some(cell)) = (win.upgrade(), cell_weak.upgrade()) else { return };
                let Some(item) = cell.item().and_downcast::<TrackItem>() else { return };
                let d = item.data();
                if d.kind == Kind::Video || d.keep == c.is_active() {
                    return;
                }
                let on = c.is_active();
                if d.kind == Kind::Chapters {
                    win.set_chapters_kept(on);
                    return;
                }
                win.edit_track(d.index, |t| {
                    // Isto kao predlog (Preferences › Streams) = Auto.
                    t.keep = (on != d.auto_keep).then_some(on);
                    // Isključena traka ne može biti default / forced.
                    if !on {
                        t.default = None;
                        t.forced = None;
                    }
                });
                win.fill_track_panel();
            });
            cell.set_child(Some(&check));
        });
        let locked = pages_locked_fn(self);
        bind_cell(&factory, move |c: &gtk::CheckButton, d: &RowData| {
            if c.is_active() != d.keep {
                c.set_active(d.keep);
            }
            c.set_sensitive(d.kind != Kind::Video && d.blocked.is_none() && !locked());
            c.set_tooltip_text(Some(match (d.kind, d.blocked) {
                (Kind::Video, _) => "Video is always included",
                (_, Some(why)) => why,
                _ => "Include in output",
            }));
        });
        add_column(view, "Select", 56, false, factory);
    }

    /// Radio kolona (isključiva): Default (jedan audio + jedan titl) i Forced (jedan
    /// titl). Klik na uključeno dugme ga isključuje.
    fn add_radio_column(&self, view: &gtk::ColumnView, title: &str, tooltip: &str, forced: bool) {
        let factory = gtk::SignalListItemFactory::new();
        let win = self.downgrade();
        let tooltip = tooltip.to_owned();
        factory.connect_setup(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let radio = gtk::CheckButton::new();
            radio.set_halign(gtk::Align::Center);
            radio.set_tooltip_text(Some(&tooltip));
            // Grupa sa skrivenim dugmetom → izgled radio dugmeta.
            let anchor = gtk::CheckButton::new();
            radio.set_group(Some(&anchor));
            unsafe { radio.set_data("recast-radio-anchor", anchor) };
            // Radio u grupi se klikom ne isključuje — ovde da.
            let click = gtk::GestureClick::new();
            click.set_propagation_phase(gtk::PropagationPhase::Capture);
            click.connect_released(|gesture, _, _, _| {
                let Some(radio) = gesture.widget().and_downcast::<gtk::CheckButton>() else { return };
                if radio.is_active() {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    radio_off(&radio);
                }
            });
            radio.add_controller(click);
            let (win, cell_weak) = (win.clone(), cell.downgrade());
            radio.connect_toggled(move |r| {
                let (Some(win), Some(cell)) = (win.upgrade(), cell_weak.upgrade()) else { return };
                let Some(item) = cell.item().and_downcast::<TrackItem>() else { return };
                let d = item.data();
                let current = if forced { d.forced } else { d.default };
                if current == r.is_active() {
                    return;
                }
                win.set_track_flag(d.index, d.kind, forced, r.is_active());
            });
            cell.set_child(Some(&radio));
        });
        let locked = pages_locked_fn(self);
        bind_cell(&factory, move |r: &gtk::CheckButton, d: &RowData| {
            let applies = if forced { d.kind == Kind::Subtitle } else { matches!(d.kind, Kind::Audio | Kind::Subtitle) };
            r.set_visible(applies);
            r.set_sensitive(d.keep && !locked());
            let value = if forced { d.forced } else { d.default };
            if r.is_active() != value {
                if value {
                    r.set_active(true);
                } else {
                    radio_off(r);
                }
            }
        });
        // Default uži; Forced je poslednja kolona — 60 px da naslov ne pređe kraj linije.
        add_column(view, title, if forced { 60 } else { 50 }, false, factory);
    }

    // ------------------------------------------------------------ panel ispod tabele

    pub(super) fn fill_track_panel(&self) {
        let t = self.tracks();
        let (Some(panel), Some(list)) = (t.panel.borrow().clone(), t.panel_list.borrow().clone()) else { return };
        let Some((image, label)) = t.panel_title.borrow().clone() else { return };
        let note = t.panel_note.borrow().clone();
        let set_note = |text: Option<&str>| {
            if let Some(n) = &note {
                n.set_text(text.unwrap_or(""));
                n.set_visible(text.is_some());
            }
        };
        set_note(None);
        list.remove_all();
        let Some(group) = self.work() else { return };
        let Some(info) = group.template().and_then(|t| t.info()) else { return };
        let Some(index) = t.selected.get() else {
            panel.set_visible(false);
            return;
        };
        let s = group.settings();
        let Some(r) = plan::resolve(&info, &s) else { return };
        let e = s.track(index);
        let lang_code = |l: &Option<String>| l.clone().unwrap_or_else(|| "und".into());

        if index == CHAPTERS_ROW {
            image.set_icon_name(Some("view-list-symbolic"));
            label.set_text(&match info.chapters {
                0 => "Chapters · none in the source".to_string(),
                n => format!("Chapters · {} in the source", n),
            });
            self.chapters_panel(&list, &info, &r);
        } else if r.video.stream.index == index {
            let v = &r.video.stream;
            image.set_icon_name(Some("video-x-generic-symbolic"));
            label.set_text(&format!("Video · {} · {}×{}", v.codec_label(), v.width, v.height));
            list.append(&self.language_row(index, &lang_code(&v.language), e.language.as_deref()));
            // Preferences › Streams › Remove Video Track Name: predlog je prazan naslov.
            let auto_title = if crate::settings::get().clear_video_track_name { "" } else { v.title.as_deref().unwrap_or("") };
            list.append(&self.title_row(index, auto_title, e.title.as_deref()));
            let open = adw::ButtonRow::builder().title("Video Settings").end_icon_name("go-next-symbolic").build();
            open.connect_activated(clone!(
                #[weak(rename_to = win)]
                self,
                move |_| win.imp().view_stack.set_visible_child_name("video")
            ));
            list.append(&open);
        } else if let Some(a) = r.audio.iter().find(|a| a.stream.index == index) {
            image.set_icon_name(Some("audio-x-generic-symbolic"));
            let mut name = vec![format!("{} {}", a.stream.codec_label(), a.stream.channels_label())];
            if let Some(b) = a.stream.bit_rate {
                name.push(format_bitrate(b));
            }
            label.set_text(&format!("Audio · {}", name.join(" · ")));
            if a.keep && rules::is_atmos(&a.stream) && a.codec != AudioCodec::Copy {
                set_note(Some("Atmos objects lost — 7.1 bed only"));
            }
            if !a.keep {
                list.append(&dim_row("Not included — check it in the list to keep this track"));
            } else {
                for row in self.conversion_rows(a, &e, info.duration) {
                    list.append(&row);
                }
                list.append(&self.language_row(index, &lang_code(&a.stream.language), e.language.as_deref()));
                // Predlog naslova prati konverziju (Opus → „Opus 7.1 · 512 kb/s“, kopija → izvor).
                let auto_title = a.auto_title().unwrap_or_default();
                list.append(&self.title_row(index, &auto_title, e.title.as_deref()));
            }
        } else if let Some(st) = r.subtitles.iter().find(|t| t.stream.index == index) {
            image.set_icon_name(Some("media-view-subtitles-symbolic"));
            let image_based = is_image_subtitle(&st.stream.codec);
            label.set_text(&format!(
                "Subtitle · {} · {}",
                codec_display(&st.stream.codec),
                if image_based { "image, copied as is" } else { "text" }
            ));
            if !st.keep {
                list.append(&dim_row("Not included — check it in the list to keep this track"));
            } else {
                list.append(&self.language_row(index, &lang_code(&st.stream.language), e.language.as_deref()));
                list.append(&self.title_row(index, st.stream.title.as_deref().unwrap_or(""), e.title.as_deref()));
            }
        }
        // Posao se enkodira: panel se vidi (izbor trake radi), ali bez izmena.
        if self.imp().pages_locked.get() {
            super::job_pages::lock_editors(list.upcast_ref());
        }
        panel.set_visible(true);
    }

    /// Language: katalog iz mkv-processor-a („Serbian — sr“); u fajl ide ISO 639-2/B.
    /// Meni: trenutni jezik, jezik izvora, pa lista iz Preferences › Languages (tim redom).
    fn language_row(&self, index: u32, source: &str, edited: Option<&str>) -> adw::ComboRow {
        let source_tag = catalog::normalize_language(source).unwrap_or_else(|| source.to_string());
        let current_tag =
            edited.map(|c| catalog::normalize_language(c).unwrap_or_else(|| c.to_string())).unwrap_or(source_tag.clone());
        let mut ids: Vec<String> = vec![current_tag.clone(), source_tag.clone()];
        ids.extend(crate::settings::get().languages);
        ids.push("und".into());
        let mut unique: Vec<String> = Vec::new();
        for id in ids {
            if !unique.iter().any(|u| u.eq_ignore_ascii_case(&id)) {
                unique.push(id);
            }
        }
        let refs: Vec<&str> = unique.iter().map(String::as_str).collect();
        let row = adw::ComboRow::new();
        row.set_title("Language");
        row.set_model(Some(&gtk::StringList::new(&refs)));
        set_combo_factories(&row, |id| if id == "und" { "Undetermined — und".into() } else { catalog::language_label(id) });
        row.set_selected(0);
        let reset = reset_button(&format!("Back to the source: {}", catalog::language_name(&source_tag)));
        reset.set_visible(!current_tag.eq_ignore_ascii_case(&source_tag));
        row.add_suffix(&reset);
        let source_code = catalog::legacy_code(&source_tag);
        row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            reset,
            #[strong]
            source_tag,
            move |r| {
                let Some(id) = r.selected_item().and_downcast::<gtk::StringObject>().map(|s| s.string().to_string()) else {
                    return;
                };
                let changed = !id.eq_ignore_ascii_case(&source_tag);
                reset.set_visible(changed);
                let code = catalog::legacy_code(&id);
                let code = if id == "und" { "und".to_string() } else { code };
                win.edit_track(index, |t| t.language = (code != source_code).then_some(code));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            #[strong]
            source_tag,
            move |_| {
                if let Some(model) = row.model().and_downcast::<gtk::StringList>() {
                    if let Some(p) = (0..model.n_items()).find(|&i| model.string(i).is_some_and(|s| s.eq_ignore_ascii_case(&source_tag))) {
                        row.set_selected(p);
                    }
                }
            }
        ));
        row
    }

    /// Title: `AdwEntryRow`, izmena odmah; ↶ vraća predlog (naslov izvora, ili za
    /// konvertovan audio opis nove trake) — kao u mkv-processor-u.
    fn title_row(&self, index: u32, source: &str, edited: Option<&str>) -> adw::EntryRow {
        let row = adw::EntryRow::new();
        row.set_title("Title");
        row.set_text(edited.unwrap_or(source));
        let reset = reset_button(&if source.is_empty() { "Back to the suggestion (no title)".to_string() } else { format!("Back to the suggestion: {source}") });
        reset.set_visible(edited.is_some_and(|e| e != source));
        row.add_suffix(&reset);
        let source = source.to_owned();
        row.connect_changed(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            reset,
            #[strong]
            source,
            move |r| {
                let text = r.text().to_string();
                let changed = text != source;
                reset.set_visible(changed);
                win.edit_track(index, |t| t.title = changed.then_some(text));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            #[strong]
            source,
            move |_| row.set_text(&source)
        ));
        row
    }

    /// Konverzija audija — kod nas je bitna (u mkv-processor-u retka, pa sklopljena),
    /// zato su redovi odmah otvoreni: Conversion (Copy / Opus / FLAC, u podnaslovu šta
    /// će biti i procena veličine), Bitrate (Opus), Channels, upozorenja.
    fn conversion_rows(&self, a: &plan::ResolvedAudio, e: &TrackEdit, duration: Option<f64>) -> Vec<gtk::Widget> {
        let index = a.stream.index;
        let mut rows: Vec<gtk::Widget> = Vec::new();
        let container = self.work().map(|g| g.settings().container.unwrap_or_default()).unwrap_or_default();
        // Predlog kakav će stvarno biti (MP4: TrueHD → Opus).
        let auto_codec = rules::container_codec(rules::default_codec(&a.stream), &a.stream, container);
        let copy_label = if container == Container::Mp4 && !rules::mp4_can_copy(&a.stream) {
            "Copy original (not in MP4 — converted)"
        } else {
            "Copy original"
        };
        let edited = e.codec.is_some() || e.bitrate.is_some() || e.downmix.is_some();
        let mut summary = vec![a.action_label()];
        if let Some(d) = duration {
            let size = match a.codec {
                AudioCodec::Opus => Some((a.bitrate as f64 * 1000.0 / 8.0 * d) as u64),
                _ => a.stream.bit_rate.map(|b| (b as f64 / 8.0 * d) as u64),
            };
            if let Some(sz) = size {
                summary.push(format!("≈ {}", format_size(sz)));
            }
            if a.codec != AudioCodec::Copy {
                if let Some(b) = a.stream.bit_rate {
                    summary.push(format!("original ≈ {}", format_size((b as f64 / 8.0 * d) as u64)));
                }
            }
        }
        summary.push(if edited { "changed".into() } else { "suggested".into() });

        let codecs = [AudioCodec::Copy, AudioCodec::Opus, AudioCodec::Flac];
        let pos = |c: AudioCodec| codecs.iter().position(|x| *x == c).unwrap_or(0) as u32;
        let format = self.panel_combo(
            "Conversion",
            &[copy_label, if crate::system::opus() { "Opus" } else { "Opus (not available — copied)" }, "FLAC (lossless)"],
            pos(auto_codec),
            e.codec.map(pos),
            index,
            move |t, v| t.codec = v.map(|v| codecs[v as usize]),
        );
        format.set_use_markup(false);
        format.set_subtitle(&summary.join(" · "));
        if edited {
            format.add_css_class("changed-row");
        }
        rows.push(format.upcast());
        if a.codec == AudioCodec::Opus {
            rows.push(
                self.panel_spin(
                    "Bitrate (kb/s)",
                    (32.0, 512.0, 16.0),
                    rules::opus_bitrate(a.out_channels()) as f64,
                    e.bitrate.map(f64::from),
                    index,
                    |t, v| t.bitrate = v.map(|v| v as u32),
                )
                .upcast(),
            );
        }
        if a.codec != AudioCodec::Copy || e.downmix.is_some() {
            let mixes = [Downmix::Keep, Downmix::Surround51, Downmix::Stereo];
            let mpos = |m: Downmix| mixes.iter().position(|x| *x == m).unwrap_or(0) as u32;
            rows.push(
                self.panel_combo(
                    "Channels",
                    &["Keep", "Downmix to 5.1", "Downmix to 2.0"],
                    0,
                    e.downmix.map(mpos),
                    index,
                    move |t, v| t.downmix = v.map(|v| mixes[v as usize]),
                )
                .upcast(),
            );
        }
        let layout = a.stream.layout.as_deref().unwrap_or("");
        if a.codec == AudioCodec::Opus
            && a.downmix == Downmix::Keep
            && ((a.stream.channels == Some(6) && layout != "5.1") || (a.stream.channels == Some(8) && layout != "7.1"))
        {
            rows.push(dim_row(&format!("{layout} is remapped to the standard layout for Opus — automatic")).upcast());
        }
        rows
    }

    fn panel_combo(
        &self,
        title: &str,
        items: &[&str],
        auto: u32,
        current: Option<u32>,
        index: u32,
        apply: impl Fn(&mut TrackEdit, Option<u32>) + Clone + 'static,
    ) -> adw::ComboRow {
        let row = adw::ComboRow::new();
        row.set_title(title);
        row.set_model(Some(&gtk::StringList::new(items)));
        let labels: Vec<String> = items.iter().map(|s| s.to_string()).collect();
        set_combo_factories(&row, move |s| s.to_string());
        row.set_selected(current.unwrap_or(auto));
        let reset = reset_button(&format!("Back to the suggestion ({})", labels[auto as usize]));
        reset.set_visible(row.selected() != auto);
        row.add_suffix(&reset);
        row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |r| {
                let v = r.selected();
                let apply = apply.clone();
                win.edit_track(index, move |t| apply(t, (v != auto).then_some(v)));
                // Format menja koji redovi postoje — panel iznova, posle zatvaranja popover-a.
                glib::idle_add_local_once(clone!(
                    #[weak]
                    win,
                    move || win.fill_track_panel()
                ));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            move |_| row.set_selected(auto)
        ));
        row
    }

    fn panel_spin(
        &self,
        title: &str,
        (min, max, step): (f64, f64, f64),
        auto: f64,
        current: Option<f64>,
        index: u32,
        apply: impl Fn(&mut TrackEdit, Option<f64>) + Clone + 'static,
    ) -> adw::SpinRow {
        let row = adw::SpinRow::with_range(min, max, step);
        row.set_title(title);
        row.set_value(current.unwrap_or(auto));
        let reset = reset_button(&format!("Back to the suggestion ({auto})"));
        reset.set_visible(row.value() != auto);
        row.add_suffix(&reset);
        row.connect_value_notify(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            reset,
            move |r| {
                let v = r.value();
                reset.set_visible(v != auto);
                let apply = apply.clone();
                win.edit_track(index, move |t| apply(t, (v != auto).then_some(v)));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            move |_| row.set_value(auto)
        ));
        row
    }
}

/// Red sa prigušenim tekstom (napomena u panelu); bez markup-a.
/// Sažetak poglavlja u izlazu: broj, raspon, prosečan razmak, odakle su; desno „List“
/// (popover sa celim spiskom, skrol — ne zauzima prostor u kartici).
fn chapters_summary_row(marks: &[(f64, String)], duration: f64, mode: Chapters) -> adw::ActionRow {
    let fmt = crate::util::format_duration;
    let mut parts = Vec::new();
    if let (Some(first), Some(last)) = (marks.first(), marks.last()) {
        parts.push(format!("{} – {}", fmt(first.0), fmt(last.0)));
    }
    match mode {
        Chapters::Every(n) => parts.push(format!("every {n} min · created")),
        _ => {
            if marks.len() > 1 && duration > 0.0 {
                let avg = (duration - marks[0].0) / marks.len() as f64;
                parts.push(if avg >= 90.0 {
                    format!("about every {} min", (avg / 60.0).round())
                } else {
                    format!("about every {} s", avg.round())
                });
            }
            parts.push("copied from the source".into());
        }
    }
    let row = adw::ActionRow::builder().use_markup(false).build();
    row.set_title(&format!("{} in the output", chapters_label(marks.len())));
    row.set_subtitle(&parts.join(" · "));

    let body = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
    body.add_css_class("boxed-list");
    for (i, (start, title)) in marks.iter().enumerate() {
        let end = marks.get(i + 1).map(|m| m.0).unwrap_or(duration);
        let line = gtk::Box::builder().spacing(12).margin_top(8).margin_bottom(8).margin_start(12).margin_end(12).build();
        let name = gtk::Label::builder()
            .label(title)
            .xalign(0.0)
            .hexpand(true)
            .width_chars(22)
            .max_width_chars(40)
            .ellipsize(pango::EllipsizeMode::End)
            .build();
        let time = gtk::Label::new(Some(&format!("{} – {}", fmt(*start), fmt(end))));
        time.add_css_class("dim-label");
        time.add_css_class("numeric");
        line.append(&name);
        line.append(&time);
        body.append(&gtk::ListBoxRow::builder().child(&line).activatable(false).build());
    }
    let scroll = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .propagate_natural_width(true)
        .max_content_height(420)
        .child(&body)
        .build();
    // Izgleda kao izbor u AdwComboRow-u iznad („Copy from the source ▾“): tekst + strelica
    // bez okvira dugmeta, klik bilo gde na red otvara spisak (korisnik 2026-11-29).
    let suffix = gtk::Box::builder().spacing(6).valign(gtk::Align::Center).build();
    suffix.append(&gtk::Label::new(Some("List")));
    let arrow = gtk::Image::from_icon_name("pan-down-symbolic");
    arrow.add_css_class("dropdown-arrow");
    suffix.append(&arrow);
    let popover = gtk::Popover::builder().child(&scroll).build();
    popover.set_parent(&suffix);
    suffix.connect_destroy(clone!(
        #[weak]
        popover,
        move |_| {
            if popover.parent().is_some() {
                popover.unparent();
            }
        }
    ));
    row.add_suffix(&suffix);
    row.set_activatable(true);
    row.set_tooltip_text(Some("All chapters with their times"));
    row.connect_activated(move |_| popover.popup());
    row
}

/// Vremenska traka: linija trajanja, crtica na početku svakog poglavlja; tooltip =
/// poglavlje ispod miša („Chapter 03 · 12:34 – 18:02“).
fn chapters_timeline_row(marks: Vec<(f64, String)>, duration: f64) -> gtk::ListBoxRow {
    const PAD: f64 = 2.0;
    let area = gtk::DrawingArea::builder().content_height(22).margin_top(10).margin_bottom(10).margin_start(12).margin_end(12).build();
    let marks = Rc::new(marks);
    let m = marks.clone();
    area.set_draw_func(move |a, cr, w, h| {
        if duration <= 0.0 {
            return;
        }
        let c = a.color();
        let (w, h) = (w as f64, h as f64);
        let x = |t: f64| PAD + (t / duration).clamp(0.0, 1.0) * (w - 2.0 * PAD);
        // Linija trajanja.
        cr.set_source_rgba(c.red() as f64, c.green() as f64, c.blue() as f64, 0.25);
        cr.rectangle(PAD, h / 2.0 - 1.5, w - 2.0 * PAD, 3.0);
        let _ = cr.fill();
        // Crtice poglavlja (accent plava kao okvir crop-a).
        cr.set_source_rgba(0.21, 0.52, 0.89, 1.0);
        for (t, _) in m.iter() {
            cr.rectangle(x(*t).round() - 1.0, 2.0, 2.0, h - 4.0);
        }
        let _ = cr.fill();
    });
    area.set_has_tooltip(true);
    area.connect_query_tooltip(move |a, px, _, _, tooltip| {
        let w = a.width() as f64;
        if duration <= 0.0 || w <= 2.0 * PAD {
            return false;
        }
        let t = ((px as f64 - PAD) / (w - 2.0 * PAD)).clamp(0.0, 1.0) * duration;
        let Some(i) = marks.iter().rposition(|(s, _)| *s <= t) else { return false };
        let end = marks.get(i + 1).map(|m| m.0).unwrap_or(duration);
        let fmt = crate::util::format_duration;
        tooltip.set_text(Some(&format!("{} · {} – {}", marks[i].1, fmt(marks[i].0), fmt(end))));
        true
    });
    gtk::ListBoxRow::builder().child(&area).activatable(false).selectable(false).build()
}

/// Ćelije tabele (nastaju pri prikazu reda) pitaju da li je posao zaključan (enkod).
fn pages_locked_fn(win: &Window) -> impl Fn() -> bool + Clone + 'static {
    let w = win.downgrade();
    move || w.upgrade().is_some_and(|w| w.imp().pages_locked.get())
}

fn dim_row(text: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().use_markup(false).activatable(false).build();
    row.set_title(text);
    row.add_css_class("dim-label");
    row
}

/// Factory za ComboRow (kao `setup_combo_row_factory` u mkv-processor-u): izabrana
/// vrednost i stavke u meniju bez skraćivanja, stavke sa razmakom.
pub(super) fn set_combo_factories(row: &adw::ComboRow, text: impl Fn(&str) -> String + Clone + 'static) {
    let make = |padded: bool, text: Rc<dyn Fn(&str) -> String>| {
        let factory = gtk::SignalListItemFactory::new();
        factory.connect_setup(move |_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            let label = gtk::Label::new(None);
            label.set_ellipsize(pango::EllipsizeMode::None);
            if padded {
                label.set_halign(gtk::Align::Start);
                label.set_margin_start(8);
                label.set_margin_end(8);
                label.set_margin_top(6);
                label.set_margin_bottom(6);
            }
            item.set_child(Some(&label));
        });
        factory.connect_bind(move |_, obj| {
            let item = obj.downcast_ref::<gtk::ListItem>().unwrap();
            if let (Some(s), Some(label)) = (item.item().and_downcast::<gtk::StringObject>(), item.child().and_downcast::<gtk::Label>()) {
                label.set_text(&text(&s.string()));
            }
        });
        factory
    };
    let text: Rc<dyn Fn(&str) -> String> = Rc::new(text);
    row.set_factory(Some(&make(false, text.clone())));
    row.set_list_factory(Some(&make(true, text)));
}

fn add_column(view: &gtk::ColumnView, title: &str, width: i32, expand: bool, factory: gtk::SignalListItemFactory) {
    let column = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    column.set_fixed_width(width);
    column.set_expand(expand);
    view.append_column(&column);
}

/// Tekst centriran, jedan red, „—“ za prazno; isključena traka prigušena (0.55);
/// `action`: ručna izmena u accent boji.
fn add_label_column(view: &gtk::ColumnView, title: &str, width: i32, text: fn(&RowData) -> String, action: bool) {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, obj| {
        let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
        let label = gtk::Label::new(None);
        label.set_xalign(0.5);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.set_single_line_mode(true);
        cell.set_child(Some(&label));
    });
    bind_cell(&factory, move |l: &gtk::Label, d: &RowData| {
        let t = text(d);
        let empty = t.is_empty();
        l.set_text(if empty { "—" } else { &t });
        l.set_tooltip_text((!empty).then_some(t.as_str()));
        if empty {
            l.add_css_class("dim-label");
        } else {
            l.remove_css_class("dim-label");
        }
        if action && d.action_edited && d.keep {
            l.add_css_class("accent");
        } else {
            l.remove_css_class("accent");
        }
        l.set_opacity(if d.keep { 1.0 } else { 0.55 });
    });
    add_column(view, title, width, true, factory);
}

/// `bind` puni ćeliju i prati „changed“ signal stavke; `unbind` ga skida.
fn bind_cell<W: IsA<gtk::Widget>>(factory: &gtk::SignalListItemFactory, update: impl Fn(&W, &RowData) + 'static) {
    let update = Rc::new(update);
    factory.connect_bind(move |_, obj| {
        let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
        let (Some(item), Some(widget)) = (cell.item().and_downcast::<TrackItem>(), cell.child().and_downcast::<W>()) else {
            return;
        };
        update(&widget, &item.data());
        let (u, w) = (update.clone(), widget.downgrade());
        let id = item.connect_local("changed", false, move |args| {
            let item = args[0].get::<TrackItem>().ok()?;
            if let Some(w) = w.upgrade() {
                u(&w, &item.data());
            }
            None
        });
        unsafe { widget.set_data("recast-changed", (item.downgrade(), id)) };
    });
    factory.connect_unbind(|_, obj| {
        let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
        if let Some(widget) = cell.child() {
            let data: Option<(glib::WeakRef<TrackItem>, glib::SignalHandlerId)> = unsafe { widget.steal_data("recast-changed") };
            if let Some((item, id)) = data {
                if let Some(item) = item.upgrade() {
                    item.disconnect(id);
                }
            }
        }
    });
}

/// Plutajuće dugme za skok na kraj / početak tabele (kao u gsubtitler-u): u gornjoj
/// polovini ↓ „Jump to end“, u donjoj ↑ „Jump to start“, skriveno kad tabela staje.
/// Dole na SREDINI tabele (korisnik 2026-12-05), ne desno: tamo su Language / Title,
/// samo tekst — desno bi pokrivalo Default / Forced poslednjih traka, a sredina ne
/// traži prazan prostor na kraju liste. Vidi se samo dok je miš iznad tabele (kao alati
/// kadra u Overview-u) — dok se trake samo gledaju, ništa ne zaklanja.
fn jump_overlay(scroller: &gtk::ScrolledWindow) -> gtk::Overlay {
    let btn = gtk::Button::from_icon_name("go-down-symbolic");
    btn.set_tooltip_text(Some("Jump to end"));
    btn.set_focus_on_click(false);
    btn.set_size_request(38, 38);
    btn.add_css_class("circular");
    btn.add_css_class("tracks-jump-btn");
    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::Crossfade)
        .transition_duration(200)
        .halign(gtk::Align::Center)
        .valign(gtk::Align::End)
        .margin_bottom(14)
        .child(&btn)
        .build();
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(scroller));
    overlay.add_overlay(&revealer);

    let adj = scroller.vadjustment();
    // true = dugme pokazuje nadole (skok na kraj)
    let points_down = Rc::new(Cell::new(true));
    let hovered = Rc::new(Cell::new(false));
    let scrollable = Rc::new(Cell::new(false));
    let sync = {
        let (revealer, hovered, scrollable) = (revealer.downgrade(), hovered.clone(), scrollable.clone());
        move || {
            if let Some(r) = revealer.upgrade() {
                r.set_reveal_child(hovered.get() && scrollable.get());
            }
        }
    };
    let motion = gtk::EventControllerMotion::new();
    motion.connect_enter({
        let (hovered, sync) = (hovered.clone(), sync.clone());
        move |_, _, _| {
            hovered.set(true);
            sync();
        }
    });
    motion.connect_leave({
        let (hovered, sync) = (hovered.clone(), sync.clone());
        move |_| {
            hovered.set(false);
            sync();
        }
    });
    overlay.add_controller(motion);
    let update = clone!(
        #[weak]
        btn,
        #[strong]
        points_down,
        move |adj: &gtk::Adjustment| {
            let max = adj.upper() - adj.page_size();
            // Par px rezerve: tabela koja „skoro staje“ ne dobija dugme.
            scrollable.set(max > 8.0);
            sync();
            let down = adj.value() < max / 2.0;
            if down != points_down.get() {
                points_down.set(down);
                if down {
                    btn.set_icon_name("go-down-symbolic");
                    btn.set_tooltip_text(Some("Jump to end"));
                } else {
                    btn.set_icon_name("go-up-symbolic");
                    btn.set_tooltip_text(Some("Jump to start"));
                }
            }
        }
    );
    adj.connect_value_changed(update.clone());
    adj.connect_changed(update);

    let animation: Rc<RefCell<Option<adw::TimedAnimation>>> = Rc::default();
    btn.connect_clicked(clone!(
        #[weak]
        scroller,
        move |_| {
            let adj = scroller.vadjustment();
            let target = if points_down.get() { adj.upper() - adj.page_size() } else { adj.lower() };
            if let Some(old) = animation.borrow_mut().take() {
                old.pause();
            }
            let a = adj.clone();
            let anim = adw::TimedAnimation::new(
                &scroller,
                adj.value(),
                target,
                300,
                adw::CallbackAnimationTarget::new(move |v| a.set_value(v)),
            );
            anim.set_easing(adw::Easing::EaseOutCubic);
            anim.play();
            animation.replace(Some(anim));
        }
    ));
    overlay
}

/// Naslovi kolona centrirani (samo zaglavlje — ne ćelije u listview-u).
fn center_header_labels(w: &gtk::Widget) {
    if let Some(label) = w.downcast_ref::<gtk::Label>() {
        label.set_xalign(0.5);
        label.set_hexpand(true);
        return;
    }
    if w.css_name() == "listview" {
        return;
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        center_header_labels(&c);
        child = c.next_sibling();
    }
}

/// Isključi radio dugme iz grupe: aktiviraj skriveni „anchor“ iste grupe.
fn radio_off(radio: &gtk::CheckButton) {
    radio.set_active(false);
    if radio.is_active() {
        let anchor: Option<std::ptr::NonNull<gtk::CheckButton>> = unsafe { radio.data("recast-radio-anchor") };
        if let Some(anchor) = anchor {
            unsafe { anchor.as_ref().set_active(true) };
        }
    }
}
