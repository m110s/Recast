//! Info tab: samo činjenice o izvoru izabranog posla, bez kontrola (odluke su u
//! karticama centra). Kartice su u stilu Files taba (Flacsmith): `view card`,
//! zaglavlje U kartici (accent ikonica + naslov + kratko stanje desno), linija ispod.
//!
//! Redosled: posao (ime, folder, stanje) · brojke Video / Audio / Subs / Other ·
//! Source · Audio · Subtitles · sklopivo „ffprobe Details“ (+ Copy ffprobe JSON).

use adw::{prelude::*, subclass::prelude::*};
use gtk::{glib, glib::clone, pango};

use super::{Window, details, name_path_tooltip};
use crate::{
    media::{
        MediaInfo,
        probe::{AudioStream, SubtitleStream, codec_display},
    },
    queue::{ItemState, QueueItem},
    util::{format_bitrate, format_duration, format_fps, format_size},
};

impl Window {
    /// Popuni Info tab za izabranu stavku. Gradi se iznova samo kad se nešto bitno
    /// promeni (stanje, crop, analiza kadrova) — `refresh_if_selected` se zove za
    /// svaku seriju kadrova, a ponovna gradnja bi resetovala skrol.
    pub(super) fn fill_info(&self, item: &QueueItem) {
        let imp = self.imp();
        let key = format!(
            "{}|{:?}|{}|{}|{}",
            item.path_buf().display(),
            item.state(),
            item.crop(),
            item.frames_busy(),
            item.info().is_some()
        );
        if *imp.info_key.borrow() == key {
            return;
        }
        imp.info_key.replace(key);

        let content = &imp.info_content;
        while let Some(child) = content.first_child() {
            content.remove(&child);
        }
        content.append(&job_card(item));

        match (item.state(), item.info()) {
            (_, Some(info)) => {
                content.append(&counts_row(&info));
                content.append(&source_card(item, &info));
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
                    .build();
                content.append(&label);
            }
        }
    }

    /// Info tab bez posla: sledeći `fill_info` gradi sve iznova.
    pub(super) fn clear_info(&self) {
        self.imp().info_key.replace(String::new());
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

        let revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .reveal_child(toggle.is_active())
            .child(&body)
            .build();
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
}

// ------------------------------------------------------------ kartice

/// Posao: ime (elipsa u sredini), folder ispod, stanje desno; tooltip puno ime + folder.
fn job_card(item: &QueueItem) -> gtk::Frame {
    let frame = card_frame();
    let path = item.path_buf();
    let folder = path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();

    let row = gtk::Box::builder().spacing(10).margin_top(10).margin_bottom(10).margin_start(10).margin_end(10).build();
    let icon = gtk::Image::from_icon_name("video-x-generic-symbolic");
    icon.add_css_class("accent");
    row.append(&icon);

    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    let name = gtk::Label::builder()
        .label(item.title())
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::Middle)
        .css_classes(["heading"])
        .build();
    let location = gtk::Label::builder()
        .label(&folder)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::Start)
        .css_classes(["dim-label", "caption"])
        .build();
    text.append(&name);
    text.append(&location);
    row.append(&text);

    let state = gtk::Label::builder()
        .label(item.state().label())
        .valign(gtk::Align::Start)
        .css_classes(["dim-label", "caption"])
        .build();
    if item.state() == ItemState::Error {
        state.add_css_class("error");
    }
    row.append(&state);

    frame.set_child(Some(&row));
    let title = item.title();
    frame.set_has_tooltip(true);
    frame.connect_query_tooltip(move |_, _, _, _, tooltip| {
        name_path_tooltip(tooltip, &title, &folder);
        true
    });
    frame
}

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
    let crop = item.crop();
    rows.push((
        "Crop",
        if !crop.is_empty() {
            crop
        } else if item.frames_busy() {
            "analyzing frames…".into()
        } else {
            "not analyzed yet".into()
        },
    ));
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
