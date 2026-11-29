//! Info tab: samo činjenice o izvoru izabranog posla, bez kontrola (odluke su u
//! karticama centra). Kartice su u stilu Files taba (Flacsmith): `view card`,
//! zaglavlje U kartici (accent ikonica + naslov + kratko stanje desno), linija ispod.
//!
//! Redosled: posao (ime, folder, stanje) · za sezonu lista epizoda (šablon, provera,
//! ⚠ odstupanja) · pa za prikazanu epizodu: brojke Video / Audio / Subs / Other ·
//! Source · Audio · Subtitles · sklopivo „ffprobe Details“ (+ Copy ffprobe JSON).

use adw::{prelude::*, subclass::prelude::*};
use gtk::{gio, glib, glib::clone, pango};

use super::{Window, details, name_path_tooltip};
use crate::{
    media::{
        MediaInfo,
        probe::{AudioStream, SubtitleStream, codec_display},
    },
    queue::{ItemState, JobGroup, QueueItem},
    util::{format_bitrate, format_duration, format_fps, format_size},
};

impl Window {
    /// Popuni Info tab za posao u radu. Kartica posla i lista epizoda se grade samo kad
    /// se promeni posao ili šablon; deo o prikazanoj epizodi samo kad se promeni nešto
    /// bitno (stanje, crop, analiza kadrova) — `refresh_if_selected` se zove za svaku
    /// seriju kadrova, a ponovna gradnja bi resetovala skrol.
    pub(super) fn fill_info(&self) {
        let imp = self.imp();
        let Some(group) = self.work() else {
            imp.info_stack.set_visible_child_name("empty");
            imp.info_work_key.replace(String::new());
            imp.info_key.replace(String::new());
            return;
        };
        imp.info_stack.set_visible_child_name("item");

        let work_key = format!("{:?}|{}|{}", group.as_ptr(), group.template_index(), group.len());
        if *imp.info_work_key.borrow() != work_key {
            imp.info_work_key.replace(work_key);
            imp.info_key.replace(String::new());
            let content = &imp.info_content;
            super::queue_tab::drop_row_menus(&**content);
            while let Some(child) = content.first_child() {
                content.remove(&child);
            }
            content.append(&job_card(&group));
            imp.info_episodes.replace(None);
            if group.is_season() {
                let (card, list) = self.episodes_card(&group);
                content.append(&card);
                imp.info_episodes.replace(Some(list));
            }
            let episode = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
            content.append(&episode);
            imp.info_episode_box.replace(Some(episode));
        }

        let item = imp.shown.borrow().clone();
        self.sync_episode_selection(item.as_ref());
        let Some(item) = item else { return };
        // Crop se menja dok se kadrovi vade — samo tekst reda, bez ponovne gradnje taba
        // (gradnja + merenje novih widgeta je seckalo animaciju pri otvaranju videa).
        let key = format!("{}|{:?}|{}", item.path_buf().display(), item.state(), item.info().is_some());
        if *imp.info_key.borrow() == key {
            if let Some(label) = imp.info_crop_label.borrow().as_ref() {
                let text = crop_text(&item);
                if label.label() != text {
                    label.set_label(&text);
                }
            }
            return;
        }
        imp.info_crop_label.replace(None);
        imp.info_key.replace(key);
        let Some(content) = imp.info_episode_box.borrow().clone() else { return };
        while let Some(child) = content.first_child() {
            content.remove(&child);
        }
        let episode = group.is_season().then(|| item.episode_label()).filter(|l| !l.is_empty());

        match (item.state(), item.info()) {
            (_, Some(info)) => {
                content.append(&counts_row(&info));
                let (source, crop) = source_card(&item, &info, episode.as_deref());
                content.append(&source);
                imp.info_crop_label.replace(Some(crop));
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
                let (card, body) = card("dialog-error-symbolic", "ffprobe Failed", episode.as_deref());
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

    /// Lista epizoda sezone: ime, „42:13 · 8.25 GB · crop …“, oznaka Template / Check,
    /// ⚠ sa objašnjenjem kad epizoda odstupa od šablona. Klik = epizoda u centru;
    /// desni klik = Use as Template.
    fn episodes_card(&self, group: &JobGroup) -> (gtk::Frame, gtk::ListBox) {
        let frame = card_frame();
        let outer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        outer.append(&header_box("view-list-symbolic", "Episodes", Some(&group.len().to_string())));
        outer.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::Single).build();
        list.add_css_class("navigation-sidebar");
        list.add_css_class("card-list");
        let template = group.template();
        for item in group.items() {
            let role = if Some(&item) == template.as_ref() {
                Some(("Template", "Settings and analysis of this episode apply to the whole season"))
            } else if group.is_check(&item) {
                Some(("Check", "Analyzed too, to see whether it differs from the template"))
            } else {
                None
            };
            list.append(&episode_row(&item, role));
        }
        list.connect_row_selected(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            group,
            move |_, row| {
                let Some(row) = row else { return };
                if let Some(item) = group.items().get(row.index() as usize) {
                    win.show_item(Some(item.clone()));
                }
            }
        ));
        outer.append(&list);
        frame.set_child(Some(&outer));
        (frame, list)
    }

    /// U listi epizoda je izabrana epizoda prikazana u centru.
    fn sync_episode_selection(&self, item: Option<&QueueItem>) {
        let Some(list) = self.imp().info_episodes.borrow().clone() else { return };
        let pos = item.and_then(|i| self.work()?.position_of(i));
        match pos.and_then(|p| list.row_at_index(p as i32)) {
            Some(row) if list.selected_row().as_ref() != Some(&row) => list.select_row(Some(&row)),
            Some(_) => {}
            None => list.unselect_all(),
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


        // Sadržaj (stotine labela) se gradi tek pri prvom otvaranju — Info tab se gradi
        // iznova pri svakom otvaranju videa i kad stigne crop.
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

// ------------------------------------------------------------ kartice

/// Posao: ime (elipsa u sredini), folder ispod, stanje desno („8 episodes“ za sezonu);
/// tooltip puno ime + folder.
fn job_card(group: &JobGroup) -> gtk::Frame {
    let frame = card_frame();
    let folder = group.folder().to_string_lossy().into_owned();

    let row = gtk::Box::builder().spacing(10).margin_top(10).margin_bottom(10).margin_start(10).margin_end(10).build();
    let icon = gtk::Image::from_icon_name(if group.is_season() { "folder-videos-symbolic" } else { "video-x-generic-symbolic" });
    icon.add_css_class("accent");
    row.append(&icon);

    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    let name = gtk::Label::builder()
        .label(group.title())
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

    let state = gtk::Label::builder().valign(gtk::Align::Start).css_classes(["dim-label", "caption"]).build();
    match (group.is_season(), group.items().first()) {
        (true, _) => state.set_label(&format!("{} episodes", group.len())),
        (false, Some(item)) => {
            item.bind_property("state", &state, "label")
                .transform_to(|_, s: ItemState| Some(s.label()))
                .sync_create()
                .build();
        }
        _ => {}
    }
    row.append(&state);

    frame.set_child(Some(&row));
    let title = group.title();
    frame.set_has_tooltip(true);
    frame.connect_query_tooltip(move |_, _, _, _, tooltip| {
        name_path_tooltip(tooltip, &title, &folder);
        true
    });
    frame
}

/// Red u listi epizoda.
fn episode_row(item: &QueueItem, role: Option<(&str, &str)>) -> gtk::ListBoxRow {
    let name = gtk::Label::builder()
        .label(item.title())
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::Middle)
        .build();
    let note = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .css_classes(["dim-label", "caption"])
        .build();
    item.bind_property("note", &note, "label").sync_create().build();
    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    text.append(&name);
    text.append(&note);

    let row_box = gtk::Box::builder().spacing(6).margin_top(4).margin_bottom(4).margin_start(4).margin_end(4).build();
    row_box.append(&text);

    let warn = gtk::Image::from_icon_name("dialog-information-symbolic");
    warn.add_css_class("dim-label");
    warn.set_valign(gtk::Align::Center);
    item.bind_property("deviation", &warn, "tooltip-text").sync_create().build();
    item.bind_property("deviation", &warn, "visible")
        .transform_to(|_, s: String| Some(!s.is_empty()))
        .sync_create()
        .build();
    row_box.append(&warn);

    if let Some((label, tip)) = role {
        let tag = gtk::Label::builder()
            .label(label)
            .valign(gtk::Align::Center)
            .tooltip_text(tip)
            .css_classes(["caption", "episode-role", if label == "Template" { "accent" } else { "dim-label" }])
            .build();
        row_box.append(&tag);
    }

    let row = gtk::ListBoxRow::builder().child(&row_box).build();
    row.set_tooltip_text(Some(&item.path_buf().to_string_lossy()));

    let menu = gio::Menu::new();
    let i = gio::MenuItem::new(Some("Use as _Template"), None);
    i.set_action_and_target_value(Some("win.episode-template"), Some(&item.path_buf().to_string_lossy().to_variant()));
    menu.append_item(&i);
    super::queue_tab::attach_context_menu(row.upcast_ref(), menu.upcast());
    row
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
fn source_card(item: &QueueItem, info: &MediaInfo, episode: Option<&str>) -> (gtk::Frame, gtk::Label) {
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

    let (frame, body) = card("document-properties-symbolic", "Source", episode);
    let grid = gtk::Grid::builder().column_spacing(12).row_spacing(4).build();
    let mut crop_label = None;
    for (i, (key, value)) in rows.into_iter().enumerate() {
        let k = gtk::Label::builder().label(key).xalign(0.0).valign(gtk::Align::Start).css_classes(["dim-label"]).build();
        let v = wrap_label(&value);
        v.set_hexpand(true);
        grid.attach(&k, 0, i as i32, 1, 1);
        grid.attach(&v, 1, i as i32, 1, 1);
        if key == "Crop" {
            crop_label = Some(v);
        }
    }
    body.append(&grid);
    (frame, crop_label.expect("red Crop postoji uvek"))
}

/// Vrednost reda Crop u kartici Source (menja se dok se kadrovi vade).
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
