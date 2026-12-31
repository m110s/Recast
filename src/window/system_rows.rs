//! Provera sistema: redovi za dijalog „System Check“ i stanje za dugme u headeru sadržaja.

use adw::prelude::*;

use crate::{
    report::system::help,
    system::{Severity, SystemInfo},
};

pub fn build(info: &SystemInfo) -> Vec<gtk::Widget> {
    info.checks()
        .into_iter()
        .map(|c| {
            let row = adw::ActionRow::builder().use_markup(false).subtitle_selectable(true).build();
            row.set_title(c.name);
            row.set_subtitle(&c.value);
            let icon = match c.severity {
                Severity::Ok => Some(("emblem-ok-symbolic", "success")),
                // Upozorenje je obaveštenje (sivo „i“), ne žuti trougao.
                Severity::Warn => Some(("dialog-information-symbolic", "dim-label")),
                Severity::Missing => Some(("dialog-error-symbolic", "error")),
                // Činjenica (CPU, RAM, VAAPI za budući profil) — bez ikonice, ništa ne fali.
                Severity::Info => None,
            };
            if let Some((icon, class)) = icon {
                let img = gtk::Image::from_icon_name(icon);
                img.add_css_class(class);
                img.set_tooltip_text(Some(&help(&c)));
                row.add_suffix(&img);
            }
            row.upcast()
        })
        .collect()
}
