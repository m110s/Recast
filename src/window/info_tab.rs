//! Zaglavlje posla (iznad kartica centra, korisnik 2026-11-30: „nigde nemamo zaglavlje
//! nad kojim videom radimo“) i popover **Source Details** iz njega — sve o izvoru, što je
//! ranije bio Info tab. Kartice su u stilu Files taba (Flacsmith): `view card`, zaglavlje
//! U kartici (accent ikonica + naslov + kratko stanje desno), linija ispod.
//!
//! Source Details: brojke Video / Audio / Subs / Other · Source · Audio · Subtitles ·
//! sklopivo „ffprobe Details“ (+ Copy ffprobe JSON). Gradi se tek kad se popover otvori.

use adw::{prelude::*, subclass::prelude::*};
use gtk::{glib, glib::clone, pango};

use super::{Window, details, videos_tab::video_title};
use crate::{
    media::{
        MediaInfo,
        probe::{AudioStream, SubtitleStream, codec_display},
    },
    queue::{ItemState, QueueItem},
    util::{format_bitrate, format_duration, format_fps, format_size},
};

impl Window {
    /// Tooltip zaglavlja (ime izvora, folder, ime izlaza) i gradnja Source Details pri
    /// otvaranju popover-a.
    pub(super) fn setup_job_header(&self) {
        let imp = self.imp();
        for label in [&*imp.job_title, &*imp.job_facts] {
            label.connect_query_tooltip(clone!(
                #[weak(rename_to = win)]
                self,
                #[upgrade_or]
                false,
                move |_, _, _, _, tooltip| {
                    let Some(item) = win.imp().shown.borrow().clone() else { return false };
                    let path = item.path_buf();
                    let name = crate::media::bluray::display_name(&path)
                        .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
                        .unwrap_or_default();
                    let folder = crate::encode::plan::source_dir(&path).to_string_lossy().into_owned();
                    let output = win.work().map(|g| g.output_name()).filter(|o| !o.is_empty() && *o != name);
                    super::name_path_note_tooltip(tooltip, &name, &folder, output.map(|o| format!("Output: {o}")).as_deref());
                    true
                }
            ));
        }
        imp.job_source_popover.connect_show(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                win.size_source_details();
                win.fill_source_details(true);
            }
        ));
    }

    /// Source Details: širina tačno za najduži mogući red Picture u jednom redu (ključ +
    /// vrednost + margine kartice), visina do 3/4 prozora (sadržaj kraći → kraći popover).
    fn size_source_details(&self) {
        let imp = self.imp();
        let measure = |text: &str| imp.job_source_box.create_pango_layout(Some(text)).pixel_size().0;
        // Najduža vrednost u kartici Source: Picture sa DV sa EL i HDR10+.
        let value = measure("10-bit · Dolby Vision P7.6 (BL+EL) + HDR10+");
        let key = SOURCE_KEYS.iter().map(|k| measure(k)).max().unwrap_or(0);
        // Ključ + razmak kolona 12 + vrednost + telo kartice 2×12 + ivica 2 + okvir 2×6 + rezerva.
        let width = key + 12 + value + 24 + 2 + 12 + 8;
        // `min-content-width` se ne poštuje uz hscrollbar-policy Never — zato size request.
        imp.job_source_scroll.set_width_request(width);
        imp.job_source_scroll.set_max_content_height((self.height() * 3 / 4).max(300));
    }

    /// Zaglavlje posla (naslov + činjenice) i otvoren Source Details.
    pub(super) fn fill_info(&self) {
        let imp = self.imp();
        let item = imp.shown.borrow().clone();
        match &item {
            None => {
                imp.job_title.set_label("");
                imp.job_facts.set_label("");
            }
            Some(item) => {
                let title = video_title(item);
                if imp.job_title.label() != title {
                    imp.job_title.set_label(&title);
                }
                let facts = header_facts(item);
                if imp.job_facts.label() != facts {
                    imp.job_facts.set_label(&facts);
                }
            }
        }
        if imp.job_source_popover.is_visible() {
            self.fill_source_details(false);
        }
    }

    /// Sadržaj Source Details; iznova samo kad se promeni nešto bitno (`info_key`).
    fn fill_source_details(&self, force: bool) {
        let imp = self.imp();
        let Some(item) = imp.shown.borrow().clone() else { return };
        let key = format!("{}|{:?}|{}|{}", item.path_buf().display(), item.state(), item.info().is_some(), crop_text(&item));
        if !force && *imp.info_key.borrow() == key {
            return;
        }
        imp.info_key.replace(key);
        let content = &imp.job_source_box;
        while let Some(child) = content.first_child() {
            content.remove(&child);
        }
        match (item.state(), item.info()) {
            (_, Some(info)) => {
                content.append(&counts_row(&info));
                content.append(&source_card(&item, &info));
                if !info.audio.is_empty() {
                    content.append(&tracks_card(
                        "audio-x-generic-symbolic",
                        "Audio",
                        info.audio.iter().map(audio_row).collect(),
                    ));
                }
                if !info.subtitles.is_empty() {
                    content.append(&tracks_card(
                        "media-view-subtitles-symbolic",
                        "Subtitles",
                        info.subtitles.iter().map(subtitle_row).collect(),
                    ));
                }
                content.append(&self.details_card(&info));
            }
            (ItemState::Error, None) => {
                let (card, body) = card("dialog-error-symbolic", "ffprobe Failed", None);
                let label = wrap_label(&item.error());
                label.add_css_class("error");
                label.set_selectable(true);
                body.append(&label);
                content.append(&card);
            }
            _ => {
                let label = gtk::Label::builder()
                    .label("Reading metadata…")
                    .css_classes(["dim-label"])
                    .margin_top(12)
                    .margin_bottom(12)
                    .build();
                content.append(&label);
            }
        }
    }

    /// Sklopiva kartica sa punim ispisom po trakama. Otvorenost se pamti dok aplikacija radi.
    fn details_card(&self, info: &MediaInfo) -> gtk::Frame {
        let frame = card_frame();
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);

        let arrow = gtk::Image::from_icon_name("pan-end-symbolic");
        let header = header_box("utilities-terminal-symbolic", "ffprobe Details", None);
        header.append(&arrow);
        let toggle = gtk::ToggleButton::builder()
            .child(&header)
            .active(self.imp().info_details_open.get())
            .tooltip_text("Everything ffprobe reports, stream by stream")
            .css_classes(["flat", "card-header-button"])
            .build();

        // Sadržaj (stotine labela) se gradi tek pri prvom otvaranju.
        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .reveal_child(toggle.is_active())
            .build();
        if toggle.is_active() {
            revealer.set_child(Some(&self.details_body(info)));
        }
        let info = info.clone();
        let separator = gtk::Separator::new(gtk::Orientation::Horizontal);
        separator.set_visible(toggle.is_active());
        arrow.set_icon_name(Some(if toggle.is_active() { "pan-down-symbolic" } else { "pan-end-symbolic" }));
        toggle.connect_toggled(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            revealer,
            #[weak]
            separator,
            #[weak]
            arrow,
            move |t| {
                let open = t.is_active();
                win.imp().info_details_open.set(open);
                if open && revealer.child().is_none() {
                    revealer.set_child(Some(&win.details_body(&info)));
                }
                revealer.set_reveal_child(open);
                separator.set_visible(open);
                arrow.set_icon_name(Some(if open { "pan-down-symbolic" } else { "pan-end-symbolic" }));
            }
        ));

        outer.append(&toggle);
        outer.append(&separator);
        outer.append(&revealer);
        frame.set_child(Some(&outer));
        frame
    }

    /// Sadržaj „ffprobe Details“: sekcije po trakama + Copy ffprobe JSON.
    fn details_body(&self, info: &MediaInfo) -> gtk::Box {
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .margin_top(6)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        for section in details::sections(info) {
            let title = gtk::Label::builder()
                .label(&section.title)
                .xalign(0.0)
                .margin_top(8)
                .css_classes(["heading"])
                .build();
            body.append(&title);
            for (key, value) in section.rows {
                let k = gtk::Label::builder().label(&key).xalign(0.0).css_classes(["dim-label", "caption"]).build();
                let v = wrap_label(&value);
                v.set_selectable(true);
                body.append(&k);
                body.append(&v);
            }
        }
        let copy = gtk::Button::builder()
            .label("Copy ffprobe JSON")
            .halign(gtk::Align::Start)
            .margin_top(12)
            .tooltip_text("Full ffprobe output (format, streams, chapters) to the clipboard")
            .build();
        let json = info.raw_json.clone();
        copy.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                win.clipboard().set_text(&json);
                win.toast("ffprobe JSON copied");
            }
        ));
        body.append(&copy);
        body
    }
}

/// Ključevi kartice Source (`source_card`) — za širinu popover-a.
const SOURCE_KEYS: [&str; 12] = [
    "Container",
    "Duration",
    "Size",
    "Video",
    "Frame rate",
    "Picture",
    "MaxCLL / FALL",
    "Mastering",
    "Fields",
    "Video bitrate",
    "Crop",
    "Chapters",
];

/// Drugi red zaglavlja: „3840×2160 · HEVC Main 10 · Dolby Vision P7.6 + HDR10 · 23.976 fps ·
/// 1:11:02 · 48.2 GB · TrueHD Atmos 7.1 + 2 audio · 9 subtitles“.
fn header_facts(item: &QueueItem) -> String {
    match (item.state(), item.info()) {
        (ItemState::Error, _) => item.error(),
        (_, None) => "Reading the file…".into(),
        (_, Some(info)) => {
            let mut s = info.summary();
            if let Some(a) = info.audio.first() {
                s.push_str(&format!(" · {} {}", a.codec_label(), a.channels_label()));
                if info.audio.len() > 1 {
                    s.push_str(&format!(" + {} audio", info.audio.len() - 1));
                }
            }
            match info.subtitles.len() {
                0 => {}
                1 => s.push_str(" · 1 subtitle"),
                n => s.push_str(&format!(" · {n} subtitles")),
            }
            s
        }
    }
}

// ------------------------------------------------------------ kartice

/// Video / Audio / Subs / Other — male kartice sa brojem (kao „Stream Summary“ u
/// mkv-processor-u, bez emodžija; broj u accent boji, nula prigušena).
fn counts_row(info: &MediaInfo) -> gtk::Box {
    let row = gtk::Box::builder().spacing(6).homogeneous(true).build();
    let videos = info.video.iter().filter(|v| !v.attached_pic).count();
    for (n, label, tip) in [
        (videos, "Video", "Video streams (cover art is counted under Other)"),
        (info.audio.len(), "Audio", "Audio tracks"),
        (info.subtitles.len(), "Subs", "Subtitle tracks"),
        (info.other_streams, "Other", "Attachments (fonts), data streams and cover art"),
    ] {
        let number = gtk::Label::builder()
            .label(n.to_string())
            .css_classes(["title-2", "numeric", if n > 0 { "accent" } else { "dim-label" }])
            .build();
        let caption = gtk::Label::builder().label(label).css_classes(["caption", "dim-label"]).build();
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .margin_top(8)
            .margin_bottom(8)
            .build();
        body.append(&number);
        body.append(&caption);
        let frame = card_frame();
        frame.set_child(Some(&body));
        frame.set_tooltip_text(Some(tip));
        row.append(&frame);
    }
    row
}

/// Ključne činjenice o izvoru (ključ prigušen levo, vrednost desno).
fn source_card(item: &QueueItem, info: &MediaInfo) -> gtk::Frame {
    let mut rows: Vec<(&str, String)> = vec![("Container", info.container.clone())];
    if let Some(d) = info.duration {
        rows.push(("Duration", format_duration(d)));
    }
    if let Some(s) = info.size {
        let br = info.bit_rate.map(|b| format!(" · {}", format_bitrate(b))).unwrap_or_default();
        rows.push(("Size", format!("{}{br}", format_size(s))));
    }
    if let Some(v) = info.primary_video() {
        rows.push(("Video", format!("{} · {}×{}", v.codec_label(), v.width, v.height)));
        if let Some(f) = v.fps {
            rows.push(("Frame rate", format!("{} fps", format_fps(f))));
        }
        let depth = v.bit_depth.map(|d| format!("{d}-bit · ")).unwrap_or_default();
        rows.push(("Picture", format!("{depth}{}", v.hdr.label())));
        if let Some(cl) = v.hdr.content_light {
            rows.push(("MaxCLL / FALL", format!("{} / {} cd/m²", cl.max_cll, cl.max_fall)));
        }
        if let Some(md) = &v.hdr.mastering {
            rows.push(("Mastering", format!("{:.0} / {} cd/m²", md.max_lum, md.min_lum)));
        }
        if let Some(fo) = v.field_order.as_deref().filter(|f| *f != "progressive" && *f != "unknown") {
            rows.push(("Fields", fo.to_string()));
        }
        if let Some(b) = v.bit_rate {
            rows.push(("Video bitrate", format_bitrate(b)));
        }
    }
    rows.push(("Crop", crop_text(item)));
    if info.chapters > 0 {
        rows.push(("Chapters", info.chapters.to_string()));
    }

    let (frame, body) = card("document-properties-symbolic", "Source", None);
    let grid = gtk::Grid::builder().column_spacing(12).row_spacing(4).build();
    for (i, (key, value)) in rows.into_iter().enumerate() {
        let k = gtk::Label::builder().label(key).xalign(0.0).valign(gtk::Align::Start).css_classes(["dim-label"]).build();
        let v = wrap_label(&value);
        v.set_hexpand(true);
        grid.attach(&k, 0, i as i32, 1, 1);
        grid.attach(&v, 1, i as i32, 1, 1);
    }
    body.append(&grid);
    frame
}

/// Vrednost reda Crop u kartici Source.
fn crop_text(item: &QueueItem) -> String {
    let crop = item.crop();
    if !crop.is_empty() {
        crop
    } else if item.frames_busy() {
        "analyzing frames…".into()
    } else {
        "not analyzed yet".into()
    }
}

/// Audio / titlovi: lista traka u kartici (broj traka desno u zaglavlju).
fn tracks_card(icon: &str, title: &str, rows: Vec<adw::ActionRow>) -> gtk::Frame {
    let frame = card_frame();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&header_box(icon, title, Some(&rows.len().to_string())));
    outer.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).show_separators(true).build();
    list.add_css_class("card-list");
    for r in &rows {
        list.append(r);
    }
    outer.append(&list);
    frame.set_child(Some(&outer));
    frame
}

/// „TrueHD Atmos · 7.1“ / „eng · default · 4.2 Mb/s · naslov“.
fn audio_row(a: &AudioStream) -> adw::ActionRow {
    let mut sub = vec![a.language.clone().unwrap_or_else(|| "und".into())];
    if a.default {
        sub.push("default".into());
    }
    if let Some(b) = a.bit_rate {
        sub.push(format_bitrate(b));
    }
    if let Some(t) = &a.title {
        sub.push(t.clone());
    }
    track_row(&format!("{} · {}", a.codec_label(), a.channels_label()), &sub.join(" · "))
}

/// „PGS · image“ / „eng · forced · default · naslov“.
fn subtitle_row(s: &SubtitleStream) -> adw::ActionRow {
    let kind = if is_image_subtitle(&s.codec) { "image" } else { "text" };
    let mut sub = vec![s.language.clone().unwrap_or_else(|| "und".into())];
    if s.forced {
        sub.push("forced".into());
    }
    if s.default {
        sub.push("default".into());
    }
    if let Some(t) = &s.title {
        sub.push(t.clone());
    }
    track_row(&format!("{} · {kind}", codec_display(&s.codec)), &sub.join(" · "))
}

fn is_image_subtitle(codec: &str) -> bool {
    matches!(codec, "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle" | "xsub")
}

fn track_row(title: &str, subtitle: &str) -> adw::ActionRow {
    // use-markup se isključuje PRE teksta (naslovi traka mogu imati `&`, `<`).
    let row = adw::ActionRow::builder().use_markup(false).activatable(false).subtitle_lines(2).build();
    row.set_title(title);
    row.set_subtitle(subtitle);
    row
}

// ------------------------------------------------------------ gradivni blokovi

/// Kartica (`view card`, kao u Files tabu).
fn card_frame() -> gtk::Frame {
    let frame = gtk::Frame::new(None);
    frame.add_css_class("view");
    frame.add_css_class("card");
    frame
}

/// Zaglavlje kartice kao u Files tabu (Flacsmith): ikonica, naslov, stanje desno.
fn header_box(icon: &str, title: &str, right: Option<&str>) -> gtk::Box {
    let header = gtk::Box::builder()
        .spacing(8)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(10)
        .margin_end(8)
        .height_request(34)
        .build();
    let image = gtk::Image::from_icon_name(icon);
    image.add_css_class("accent");
    let label = gtk::Label::builder().label(title).xalign(0.0).hexpand(true).css_classes(["heading"]).build();
    header.append(&image);
    header.append(&label);
    if let Some(r) = right {
        let l = gtk::Label::builder().label(r).css_classes(["dim-label", "caption", "numeric"]).build();
        header.append(&l);
    }
    header
}

/// Kartica sa zaglavljem i linijom; vraća i telo (margine 12) za sadržaj.
fn card(icon: &str, title: &str, right: Option<&str>) -> (gtk::Frame, gtk::Box) {
    let frame = card_frame();
    let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
    outer.append(&header_box(icon, title, right));
    outer.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    let body = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(6)
        .margin_top(10)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    outer.append(&body);
    frame.set_child(Some(&outer));
    (frame, body)
}

/// Vrednost koja se prelama (bez `width_chars` minimalna visina preraste prozor).
fn wrap_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .width_chars(10)
        .build()
}
