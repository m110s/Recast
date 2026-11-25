//! Red u sidebaru: naslov, kratak opis, stanje i statistika koja se proširuje.

use std::collections::BTreeSet;

use gtk::{glib, glib::clone, pango, prelude::*};

use crate::{
    queue::{ItemState, QueueItem},
    util::{format_bitrate, format_duration, format_fps, format_size},
};

pub fn create(item: &QueueItem) -> gtk::ListBoxRow {
    let title = gtk::Label::builder()
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::Middle)
        .css_classes(["heading"])
        .build();
    item.bind_property("title", &title, "label").sync_create().build();

    let summary = gtk::Label::builder()
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .css_classes(["dim-label", "caption"])
        .build();
    item.bind_property("summary", &summary, "label").sync_create().build();
    item.bind_property("summary", &summary, "visible")
        .transform_to(|_, s: String| Some(!s.is_empty()))
        .sync_create()
        .build();

    let state = gtk::Label::builder().valign(gtk::Align::Start).css_classes(["dim-label", "caption"]).build();
    item.bind_property("state", &state, "label")
        .transform_to(|_, s: ItemState| Some(s.label()))
        .sync_create()
        .build();

    let toggle = gtk::ToggleButton::builder()
        .valign(gtk::Align::Start)
        .css_classes(["flat"])
        .tooltip_text("Show/hide stats")
        .build();
    item.bind_property("expanded", &toggle, "active").bidirectional().sync_create().build();
    item.bind_property("expanded", &toggle, "icon-name")
        .transform_to(|_, e: bool| Some(if e { "pan-down-symbolic" } else { "pan-end-symbolic" }))
        .sync_create()
        .build();

    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    text.append(&title);
    text.append(&summary);

    let header = gtk::Box::builder().spacing(6).build();
    header.append(&text);
    header.append(&state);
    header.append(&toggle);

    let stats = gtk::Grid::builder().column_spacing(12).row_spacing(3).margin_top(8).build();
    fill_stats(&stats, item);
    for prop in ["state", "crop"] {
        item.connect_notify_local(
            Some(prop),
            clone!(
                #[weak]
                stats,
                move |item, _| fill_stats(&stats, item)
            ),
        );
    }

    let revealer = gtk::Revealer::builder()
        .transition_type(gtk::RevealerTransitionType::SlideDown)
        .child(&stats)
        .build();
    item.bind_property("expanded", &revealer, "reveal-child").sync_create().build();

    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(4)
        .margin_end(2)
        .build();
    content.append(&header);
    content.append(&revealer);

    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.set_tooltip_text(Some(&item.path_buf().to_string_lossy()));
    row
}

fn fill_stats(grid: &gtk::Grid, item: &QueueItem) {
    while let Some(child) = grid.first_child() {
        grid.remove(&child);
    }
    let mut rows: Vec<(String, String)> = Vec::new();

    match item.info() {
        None if item.state() == ItemState::Error => rows.push(("Error".into(), item.error())),
        None => rows.push(("Status".into(), "waiting for ffprobe".into())),
        Some(info) => {
            rows.push(("Container".into(), info.container.clone()));
            if let Some(d) = info.duration {
                rows.push(("Duration".into(), format_duration(d)));
            }
            if let Some(s) = info.size {
                let br = info.bit_rate.map(|b| format!(" · {}", format_bitrate(b))).unwrap_or_default();
                rows.push(("Size".into(), format!("{}{br}", format_size(s))));
            }
            if let Some(v) = info.primary_video() {
                let fps = v.fps.map(|f| format!(" · {} fps", format_fps(f))).unwrap_or_default();
                rows.push(("Video".into(), format!("{} · {}×{}{fps}", v.codec_label(), v.width, v.height)));
                let depth = v.bit_depth.map(|d| format!("{d}-bit · ")).unwrap_or_default();
                rows.push(("Picture".into(), format!("{depth}{}", v.hdr.label())));
                if let Some(cl) = v.hdr.content_light {
                    rows.push(("MaxCLL/FALL".into(), format!("{} / {} cd/m²", cl.max_cll, cl.max_fall)));
                }
                if let Some(fo) = v.field_order.as_deref().filter(|f| *f != "progressive" && *f != "unknown") {
                    rows.push(("Fields".into(), fo.to_string()));
                }
                if let Some(b) = v.bit_rate {
                    rows.push(("Video bitrate".into(), format_bitrate(b)));
                }
            }
            let crop = item.crop();
            if !crop.is_empty() {
                rows.push(("Crop".into(), crop));
            }
            for (i, a) in info.audio.iter().enumerate() {
                let key = if i == 0 { format!("Audio ({})", info.audio.len()) } else { String::new() };
                let lang = a.language.as_deref().unwrap_or("?");
                let br = a.bit_rate.map(|b| format!(" · {}", format_bitrate(b))).unwrap_or_default();
                rows.push((key, format!("{lang} · {} {}{br}", a.codec_label(), a.channels_label())));
            }
            if !info.subtitles.is_empty() {
                let langs: BTreeSet<&str> =
                    info.subtitles.iter().map(|s| s.language.as_deref().unwrap_or("?")).collect();
                let forced = info.subtitles.iter().filter(|s| s.forced).count();
                let forced = if forced > 0 { format!(" · forced: {forced}") } else { String::new() };
                rows.push((
                    "Subtitles".into(),
                    format!("{}: {}{forced}", info.subtitles.len(), langs.into_iter().collect::<Vec<_>>().join(", ")),
                ));
            }
            if info.chapters > 0 {
                rows.push(("Chapters".into(), info.chapters.to_string()));
            }
        }
    }

    for (i, (key, value)) in rows.into_iter().enumerate() {
        let k = gtk::Label::builder()
            .label(key)
            .xalign(0.0)
            .valign(gtk::Align::Start)
            .css_classes(["dim-label", "caption"])
            .build();
        let v = gtk::Label::builder()
            .label(value)
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .wrap_mode(pango::WrapMode::WordChar)
            .css_classes(["caption"])
            .build();
        grid.attach(&k, 0, i as i32, 1, 1);
        grid.attach(&v, 1, i as i32, 1, 1);
    }
}
