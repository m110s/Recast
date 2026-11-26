//! Kartica **Tracks**: tabela svih traka (kao „Streams“ u mkv-processor-u) i panel
//! ispod nje za izabranu traku. Kolone: ✓ (zadrži) · # · Type · Codec · Language ·
//! Title · Action · Default · Forced. Vrednost iz pravila (Auto) je prigušena,
//! ručna izmena istaknuta. Video red je na vrhu (ne može da se izbaci); njegova
//! podešavanja su u kartici Video.

use std::cell::{Cell, RefCell};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone, pango};

use super::{
    Window,
    job_pages::{reset_button, set_auto_subtitle},
};
use crate::{
    encode::{plan, rules},
    media::{MediaInfo, probe::codec_display},
    queue::{
        JobGroup,
        settings::{AudioCodec, Downmix, JobSettings},
    },
    util::{format_bitrate, format_size},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Video,
    Audio,
    Subtitle,
}

/// Sadržaj jednog reda tabele (osvežava se posle svake izmene).
#[derive(Debug, Clone, Default)]
pub struct RowData {
    pub index: u32,
    pub kind: Kind,
    pub keep: bool,
    pub codec: String,
    pub language: String,
    pub title: String,
    pub action: String,
    pub default: bool,
    pub forced: bool,
    /// Traka ima ručne izmene (istaknuto).
    pub edited: bool,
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

/// Redovi tabele iz izvora + podešavanja.
fn rows(info: &MediaInfo, s: &JobSettings) -> Vec<RowData> {
    let Some(r) = plan::resolve(info, s) else { return Vec::new() };
    let lang = |l: &Option<String>| l.clone().unwrap_or_else(|| "und".into());
    let mut out = Vec::new();
    let v = &r.video;
    out.push(RowData {
        index: v.stream.index,
        kind: Kind::Video,
        keep: true,
        codec: format!(
            "{} {}{}",
            v.stream.codec_label(),
            v.stream.bit_depth.map(|d| format!("{d}-bit ")).unwrap_or_default(),
            v.stream.hdr.label()
        ),
        language: lang(&v.language),
        title: v.title.clone().unwrap_or_default(),
        action: format!("AV1 · CRF {}", v.crf),
        default: false,
        forced: false,
        edited: !s.track(v.stream.index).is_empty(),
    });
    for a in &r.audio {
        out.push(RowData {
            index: a.stream.index,
            kind: Kind::Audio,
            keep: a.keep,
            codec: format!("{} {}", a.stream.codec_label(), a.stream.channels_label()),
            language: lang(&a.language),
            title: a.title.clone().unwrap_or_default(),
            action: a.action_label(),
            default: a.default,
            forced: a.forced,
            edited: !s.track(a.stream.index).is_empty(),
        });
    }
    for t in &r.subtitles {
        let image = is_image_subtitle(&t.stream.codec);
        out.push(RowData {
            index: t.stream.index,
            kind: Kind::Subtitle,
            keep: t.keep,
            codec: format!("{}{}", codec_display(&t.stream.codec), if image { " (image)" } else { "" }),
            language: lang(&t.language),
            title: t.title.clone().unwrap_or_default(),
            action: if !t.keep {
                "Drop".into()
            } else if t.stream.codec == "mov_text" {
                "Convert to SRT".into()
            } else {
                "Copy".into()
            },
            default: t.default,
            forced: t.forced,
            edited: !s.track(t.stream.index).is_empty(),
        });
    }
    out
}

fn is_image_subtitle(codec: &str) -> bool {
    matches!(codec, "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub")
}

impl Window {
    pub(super) fn tracks_page(&self, group: &JobGroup, info: &MediaInfo) -> gtk::Widget {
        let imp = self.imp();
        let store = gio::ListStore::new::<TrackItem>();
        for d in rows(info, &group.settings()) {
            store.append(&TrackItem::new(d));
        }
        imp.tracks_store.replace(Some(store.clone()));

        let selection = gtk::SingleSelection::new(Some(store.clone()));
        selection.set_autoselect(false);
        selection.set_can_unselect(true);
        let view = gtk::ColumnView::new(Some(selection.clone()));
        view.add_css_class("stream-table");
        view.set_reorderable(false);
        self.build_track_columns(&view);

        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(120)
            .max_content_height(300)
            .propagate_natural_height(true)
            .child(&view)
            .build();

        // Kartica sa zaglavljem (kao u sidebaru): „Tracks“ + Reset to Auto.
        let header = gtk::Box::builder().spacing(8).margin_top(6).margin_bottom(6).margin_start(10).margin_end(8).build();
        let icon = gtk::Image::from_icon_name("view-list-symbolic");
        icon.add_css_class("accent");
        header.append(&icon);
        header.append(&gtk::Label::builder().label("Tracks").hexpand(true).xalign(0.0).css_classes(["heading"]).build());
        let reset = gtk::Button::builder()
            .label("Reset to Auto")
            .tooltip_text("Every track back to the suggestion (rules)")
            .css_classes(["flat"])
            .build();
        reset.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                win.edit_settings(|s| s.tracks.clear());
                win.refresh_job_pages(true);
            }
        ));
        header.append(&reset);
        let card_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card_box.append(&header);
        card_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        card_box.append(&scroller);
        let card = gtk::Frame::builder().child(&card_box).css_classes(["view", "card"]).build();

        let panel = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        imp.tracks_panel.replace(Some(panel.clone()));

        selection.connect_selected_item_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |sel| {
                let index = sel.selected_item().and_downcast::<TrackItem>().map(|i| i.data().index);
                win.imp().tracks_selected.set(index);
                win.fill_track_panel();
            }
        ));
        // Ista traka ostaje izabrana posle ponovne gradnje kartice.
        let selected = imp.tracks_selected.get();
        let pos = store.iter::<TrackItem>().position(|i| i.is_ok_and(|i| Some(i.data().index) == selected));
        selection.set_selected(pos.map(|p| p as u32).unwrap_or(gtk::INVALID_LIST_POSITION));
        self.fill_track_panel();

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(24)
            .margin_start(12)
            .margin_end(12)
            .build();
        content.append(&card);
        content.append(&panel);
        let clamp = adw::Clamp::builder().maximum_size(1100).child(&content).build();
        gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build().upcast()
    }

    /// Posle izmene: novi sadržaj redova (bez ponovne gradnje tabele — izbor i skrol ostaju).
    fn refresh_track_rows(&self) {
        let Some(store) = self.imp().tracks_store.borrow().clone() else { return };
        let Some(group) = self.work() else { return };
        let Some(info) = group.template().and_then(|t| t.info()) else { return };
        let data = rows(&info, &group.settings());
        for item in store.iter::<TrackItem>().filter_map(Result::ok) {
            if let Some(d) = data.iter().find(|d| d.index == item.data().index) {
                item.set_data(d.clone());
            }
        }
    }

    fn edit_track(&self, index: u32, f: impl FnOnce(&mut crate::queue::settings::TrackEdit)) {
        self.edit_settings(|s| s.edit_track(index, f));
        self.refresh_track_rows();
    }

    /// Default za ovu traku; ostale trake iste vrste gube default (jedna po vrsti).
    fn set_track_default(&self, index: u32, kind: Kind, on: bool) {
        let Some(store) = self.imp().tracks_store.borrow().clone() else { return };
        let others: Vec<u32> = store
            .iter::<TrackItem>()
            .filter_map(Result::ok)
            .map(|i| i.data())
            .filter(|d| d.kind == kind && d.index != index && d.default)
            .map(|d| d.index)
            .collect();
        self.edit_settings(|s| {
            s.edit_track(index, |t| t.default = Some(on));
            if on {
                for o in others {
                    s.edit_track(o, |t| t.default = Some(false));
                }
            }
        });
        self.refresh_track_rows();
    }

    // ------------------------------------------------------------ kolone

    fn build_track_columns(&self, view: &gtk::ColumnView) {
        // ✓ zadrži
        self.add_check_column(view, "✓", "Keep this track", |d| d.kind != Kind::Video, |d| d.keep, |win, d, on| {
            win.edit_track(d.index, |t| t.keep = Some(on));
            win.fill_track_panel();
        });
        add_label_column(view, "#", 40, false, |d| (d.index.to_string(), false));
        add_label_column(view, "Type", 80, false, |d| {
            (match d.kind {
                Kind::Video => "Video",
                Kind::Audio => "Audio",
                Kind::Subtitle => "Subtitle",
            }
            .into(), false)
        });
        add_label_column(view, "Codec", 170, true, |d| (d.codec.clone(), false));
        add_label_column(view, "Language", 80, false, |d| (d.language.clone(), false));
        add_label_column(view, "Title", 150, true, |d| (d.title.clone(), false));
        add_label_column(view, "Action", 130, true, |d| (d.action.clone(), true));
        self.add_check_column(
            view,
            "Default",
            "Default track — players pick it first (one per type)",
            |d| d.kind != Kind::Video && d.keep,
            |d| d.default,
            |win, d, on| {
                win.set_track_default(d.index, d.kind, on);
                win.fill_track_panel();
            },
        );
        self.add_check_column(
            view,
            "Forced",
            "Forced — shown even when subtitles are off",
            |d| d.kind == Kind::Subtitle && d.keep,
            |d| d.forced,
            |win, d, on| {
                win.edit_track(d.index, |t| t.forced = Some(on));
                win.fill_track_panel();
            },
        );
    }

    fn add_check_column(
        &self,
        view: &gtk::ColumnView,
        title: &str,
        tooltip: &str,
        sensitive: impl Fn(&RowData) -> bool + 'static,
        value: impl Fn(&RowData) -> bool + 'static,
        apply: impl Fn(&Window, &RowData, bool) + 'static,
    ) {
        let factory = gtk::SignalListItemFactory::new();
        let tooltip = tooltip.to_owned();
        let apply = std::rc::Rc::new(apply);
        let win = self.downgrade();
        factory.connect_setup(move |_, obj| {
            let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
            let check = gtk::CheckButton::builder().halign(gtk::Align::Center).tooltip_text(&tooltip).build();
            let updating = std::rc::Rc::new(Cell::new(false));
            let (apply, win, cell_weak, upd) = (apply.clone(), win.clone(), cell.downgrade(), updating.clone());
            check.connect_toggled(move |c| {
                if upd.get() {
                    return;
                }
                let (Some(win), Some(cell)) = (win.upgrade(), cell_weak.upgrade()) else { return };
                if let Some(item) = cell.item().and_downcast::<TrackItem>() {
                    apply(&win, &item.data(), c.is_active());
                }
            });
            unsafe { check.set_data("recast-updating", updating) };
            cell.set_child(Some(&check));
        });
        let sensitive = std::rc::Rc::new(sensitive);
        let value = std::rc::Rc::new(value);
        bind_cell(&factory, move |w: &gtk::CheckButton, d: &RowData| {
            let updating: Option<std::ptr::NonNull<std::rc::Rc<Cell<bool>>>> = unsafe { w.data("recast-updating") };
            let updating = updating.map(|p| unsafe { p.as_ref().clone() });
            if let Some(u) = &updating {
                u.set(true);
            }
            w.set_active(value(d));
            w.set_sensitive(sensitive(d));
            w.set_opacity(if sensitive(d) || d.kind != Kind::Video { 1.0 } else { 0.0 });
            if let Some(u) = &updating {
                u.set(false);
            }
        });
        let column = gtk::ColumnViewColumn::new(Some(title), Some(factory));
        column.set_fixed_width(if title == "✓" { 36 } else { 64 });
        view.append_column(&column);
    }

    // ------------------------------------------------------------ panel ispod tabele

    fn fill_track_panel(&self) {
        let imp = self.imp();
        let Some(panel) = imp.tracks_panel.borrow().clone() else { return };
        while let Some(c) = panel.first_child() {
            panel.remove(&c);
        }
        let Some(group) = self.work() else { return };
        let Some(info) = group.template().and_then(|t| t.info()) else { return };
        let Some(index) = imp.tracks_selected.get() else {
            let hint = gtk::Label::builder()
                .label("Select a track to change its conversion, language, title and flags")
                .css_classes(["dim-label"])
                .margin_top(12)
                .build();
            panel.append(&hint);
            return;
        };
        let s = group.settings();
        let Some(r) = plan::resolve(&info, &s) else { return };
        let e = s.track(index);

        let pref = adw::PreferencesGroup::new();
        if r.video.stream.index == index {
            pref.set_title("Video");
            pref.set_description(Some(&format!("{} · {}×{}", r.video.stream.codec_label(), r.video.stream.width, r.video.stream.height)));
            let open = adw::ButtonRow::builder().title("Open Video Settings").end_icon_name("go-next-symbolic").build();
            open.connect_activated(clone!(
                #[weak(rename_to = win)]
                self,
                move |_| win.imp().view_stack.set_visible_child_name("video")
            ));
            self.add_meta_rows(&pref, index, r.video.stream.language.clone(), r.video.stream.title.clone(), &e);
            pref.add(&open);
        } else if let Some(a) = r.audio.iter().find(|a| a.stream.index == index) {
            pref.set_title(&format!("Audio · {} {}", a.stream.codec_label(), a.stream.channels_label()));
            let mut desc = vec![a.stream.language.clone().unwrap_or_else(|| "und".into())];
            if let Some(b) = a.stream.bit_rate {
                desc.push(format_bitrate(b));
            }
            if let Some(t) = &a.stream.title {
                desc.push(t.clone());
            }
            pref.add(&source_row(&desc.join(" · ")));
            self.add_keep_row(&pref, index, a.keep);
            if a.keep {
                let auto_codec = rules::default_codec(&a.stream);
                let codecs = [AudioCodec::Copy, AudioCodec::Opus, AudioCodec::Flac];
                let pos = |c: AudioCodec| codecs.iter().position(|x| *x == c).unwrap_or(0) as u32;
                let conv = self.track_combo(
                    "Conversion",
                    "Copy keeps the original (Atmos objects, lossless) · Opus is small · FLAC is lossless",
                    &["Copy original", "Opus", "FLAC (lossless)"],
                    pos(auto_codec),
                    e.codec.map(pos),
                    index,
                    move |t, v| t.codec = v.map(|v| codecs[v as usize]),
                );
                pref.add(&conv);
                if a.codec == AudioCodec::Opus {
                    let auto_br = rules::opus_bitrate(a.out_channels());
                    pref.add(&self.track_spin(
                        "Bitrate (kb/s)",
                        "Opus: 192 for 2.0, 384 for 5.1, 512 for 7.1 is transparent for most people",
                        (32.0, 512.0, 16.0),
                        auto_br as f64,
                        e.bitrate.map(f64::from),
                        index,
                        |t, v| t.bitrate = v.map(|v| v as u32),
                    ));
                }
                if a.codec != AudioCodec::Copy || e.downmix.is_some() {
                    let mixes = [Downmix::Keep, Downmix::Surround51, Downmix::Stereo];
                    let mpos = |m: Downmix| mixes.iter().position(|x| *x == m).unwrap_or(0) as u32;
                    pref.add(&self.track_combo(
                        "Channels",
                        "Downmix uses FFmpeg's standard matrix",
                        &["Keep", "Downmix to 5.1", "Downmix to 2.0"],
                        0,
                        e.downmix.map(mpos),
                        index,
                        move |t, v| t.downmix = v.map(|v| mixes[v as usize]),
                    ));
                }
                if rules::is_atmos(&a.stream) && a.codec != AudioCodec::Copy {
                    pref.add(&warning_row("Atmos objects are lost when converting — choose Copy original to keep them"));
                }
                if a.codec == AudioCodec::Opus && a.downmix == Downmix::Keep {
                    let layout = a.stream.layout.as_deref().unwrap_or("");
                    if matches!((a.stream.channels, layout), (Some(6), l) if l != "5.1") || matches!((a.stream.channels, layout), (Some(8), l) if l != "7.1") {
                        pref.add(&info_row(&format!("{layout} is remapped to the standard layout for Opus — handled automatically")));
                    }
                }
                // Procena veličine po izboru.
                if let Some(d) = info.duration {
                    let opus = (a.bitrate as f64 * 1000.0 / 8.0 * d) as u64;
                    let copy = a.stream.bit_rate.map(|b| format_size((b as f64 / 8.0 * d) as u64)).unwrap_or_else(|| "?".into());
                    pref.add(&info_row(&format!("Size: Opus {}k ≈ {} · Copy ≈ {copy}", a.bitrate, format_size(opus))));
                }
                self.add_meta_rows(&pref, index, a.stream.language.clone(), a.stream.title.clone(), &e);
                self.add_flag_row(&pref, index, Kind::Audio, "Default", "Players pick this audio track first", a.default, a.stream.default, true);
            }
        } else if let Some(t) = r.subtitles.iter().find(|t| t.stream.index == index) {
            let image = is_image_subtitle(&t.stream.codec);
            pref.set_title(&format!("Subtitle · {}", codec_display(&t.stream.codec)));
            let mut desc = vec![t.stream.language.clone().unwrap_or_else(|| "und".into())];
            if let Some(title) = &t.stream.title {
                desc.push(title.clone());
            }
            desc.push(
                if image { "image-based — copied as is (no OCR)" } else { "text — copied (MP4 text becomes SRT)" }.into(),
            );
            pref.add(&source_row(&desc.join(" · ")));
            self.add_keep_row(&pref, index, t.keep);
            if t.keep {
                self.add_meta_rows(&pref, index, t.stream.language.clone(), t.stream.title.clone(), &e);
                self.add_flag_row(&pref, index, Kind::Subtitle, "Default", "Players show this subtitle first", t.default, t.stream.default, true);
                self.add_flag_row(&pref, index, Kind::Subtitle, "Forced", "Shown even when subtitles are off", t.forced, t.stream.forced, false);
            }
        }
        panel.append(&pref);
    }

    fn add_keep_row(&self, pref: &adw::PreferencesGroup, index: u32, keep: bool) {
        let row = adw::SwitchRow::builder().title("Keep Track").active(keep).build();
        set_auto_subtitle(row.upcast_ref(), !keep, "keep", "turn off to leave this track out of the output");
        row.connect_active_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |r| {
                let on = r.is_active();
                win.edit_track(index, |t| t.keep = (!on).then_some(false));
                win.fill_track_panel();
            }
        ));
        pref.add(&row);
    }

    fn add_meta_rows(&self, pref: &adw::PreferencesGroup, index: u32, lang: Option<String>, title: Option<String>, e: &crate::queue::settings::TrackEdit) {
        for (name, source, current, is_lang) in [
            ("Language", lang.unwrap_or_default(), e.language.clone(), true),
            ("Title", title.unwrap_or_default(), e.title.clone(), false),
        ] {
            let row = adw::EntryRow::builder().title(name).build();
            row.set_text(current.as_deref().unwrap_or(&source));
            let reset = reset_button(&if source.is_empty() { "Back to the source (empty)".to_string() } else { format!("Back to the source: {source}") });
            reset.set_visible(current.as_deref().is_some_and(|c| c != source));
            row.add_suffix(&reset);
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
                    win.edit_track(index, |t| {
                        let v = changed.then_some(text);
                        if is_lang { t.language = v } else { t.title = v }
                    });
                }
            ));
            reset.connect_clicked(clone!(
                #[weak]
                row,
                #[strong]
                source,
                move |_| row.set_text(&source)
            ));
            if is_lang {
                row.set_tooltip_text(Some("ISO 639-2 code, e.g. eng, srp, hrv, ger"));
            }
            pref.add(&row);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn add_flag_row(&self, pref: &adw::PreferencesGroup, index: u32, kind: Kind, title: &str, hint: &str, value: bool, source: bool, exclusive: bool) {
        let row = adw::SwitchRow::builder().title(title).active(value).build();
        set_auto_subtitle(row.upcast_ref(), value != source, if source { "on" } else { "off" }, hint);
        row.connect_active_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |r| {
                let on = r.is_active();
                if exclusive {
                    win.set_track_default(index, kind, on);
                } else {
                    win.edit_track(index, |t| t.forced = Some(on));
                }
                win.fill_track_panel();
            }
        ));
        pref.add(&row);
    }

    #[allow(clippy::too_many_arguments)]
    fn track_combo(
        &self,
        title: &str,
        hint: &str,
        items: &[&str],
        auto: u32,
        current: Option<u32>,
        index: u32,
        apply: impl Fn(&mut crate::queue::settings::TrackEdit, Option<u32>) + Clone + 'static,
    ) -> adw::ComboRow {
        let row = adw::ComboRow::builder()
            .title(title)
            .model(&gtk::StringList::new(items))
            .selected(current.unwrap_or(auto))
            .use_subtitle(false)
            .build();
        let reset = reset_button(&format!("Back to the suggestion ({})", items[auto as usize]));
        reset.set_visible(row.selected() != auto);
        row.add_suffix(&reset);
        set_auto_subtitle(row.upcast_ref(), row.selected() != auto, items[auto as usize], hint);
        row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |r| {
                let v = r.selected();
                let apply = apply.clone();
                win.edit_track(index, move |t| apply(t, (v != auto).then_some(v)));
                // Konverzija menja koji redovi postoje (bitrate, kanali) — panel iznova, posle popover-a.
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

    #[allow(clippy::too_many_arguments)]
    fn track_spin(
        &self,
        title: &str,
        hint: &str,
        (min, max, step): (f64, f64, f64),
        auto: f64,
        current: Option<f64>,
        index: u32,
        apply: impl Fn(&mut crate::queue::settings::TrackEdit, Option<f64>) + Clone + 'static,
    ) -> adw::SpinRow {
        let row = adw::SpinRow::with_range(min, max, step);
        row.set_title(title);
        row.set_value(current.unwrap_or(auto));
        let reset = reset_button(&format!("Back to the suggestion ({auto})"));
        row.add_suffix(&reset);
        let hint = hint.to_owned();
        let update = move |row: &adw::SpinRow, reset: &gtk::Button| {
            let changed = row.value() != auto;
            reset.set_visible(changed);
            set_auto_subtitle(row.upcast_ref(), changed, &format!("{auto}"), &hint);
        };
        update(&row, &reset);
        row.connect_value_notify(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            reset,
            move |r| {
                update(r, &reset);
                let v = r.value();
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

/// „Source: eng · 4.2 Mb/s · naslov“ — bez markup-a (naslovi traka imaju `&`, `'`).
fn source_row(text: &str) -> adw::ActionRow {
    plain_row("Source", text)
}

/// Red bez markup-a; podnaslov POSLE `use_markup(false)` (u builder-u redosled nije zagarantovan).
fn plain_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().use_markup(false).build();
    row.set_title(title);
    row.set_subtitle(subtitle);
    row
}

fn warning_row(text: &str) -> adw::ActionRow {
    let row = plain_row("⚠ Warning", text);
    row.add_css_class("warning");
    row
}

fn info_row(text: &str) -> adw::ActionRow {
    let row = plain_row("", text);
    row.add_css_class("dim-label");
    row
}

/// Kolona sa tekstom; `accent_if_edited`: kolona Action — ručna izmena istaknuta.
fn add_label_column(
    view: &gtk::ColumnView,
    title: &str,
    width: i32,
    expand: bool,
    text: impl Fn(&RowData) -> (String, bool) + 'static,
) {
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, obj| {
        let cell = obj.downcast_ref::<gtk::ColumnViewCell>().unwrap();
        let label = gtk::Label::builder().xalign(0.0).ellipsize(pango::EllipsizeMode::End).build();
        cell.set_child(Some(&label));
    });
    bind_cell(&factory, move |l: &gtk::Label, d: &RowData| {
        let (t, is_action) = text(d);
        // use-markup je isključen (podrazumevano) — `&` u naslovu traka je bezbedan.
        l.set_text(&t);
        l.set_tooltip_text((!t.is_empty()).then_some(t.as_str()));
        for c in ["dim-label", "accent"] {
            l.remove_css_class(c);
        }
        if !d.keep {
            l.add_css_class("dim-label");
        } else if is_action {
            l.add_css_class(if d.edited { "accent" } else { "dim-label" });
        }
    });
    let column = gtk::ColumnViewColumn::new(Some(title), Some(factory));
    column.set_fixed_width(width);
    column.set_expand(expand);
    column.set_resizable(true);
    view.append_column(&column);
}

/// `bind` puni ćeliju i prati „changed“ signal stavke; `unbind` ga skida.
fn bind_cell<W: IsA<gtk::Widget>>(factory: &gtk::SignalListItemFactory, update: impl Fn(&W, &RowData) + 'static) {
    let update = std::rc::Rc::new(update);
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
