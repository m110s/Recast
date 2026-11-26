//! Red u Queue tabu: naslov, kratak opis, stanje.

use gtk::{pango, prelude::*};

use crate::queue::{ItemState, QueueItem};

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

    let text = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).build();
    text.append(&title);
    text.append(&summary);

    let content = gtk::Box::builder().spacing(6).margin_top(6).margin_bottom(6).margin_start(4).margin_end(4).build();
    content.append(&text);
    content.append(&state);

    let row = gtk::ListBoxRow::builder().child(&content).build();
    row.set_tooltip_text(Some(&item.path_buf().to_string_lossy()));
    row
}
