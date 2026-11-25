//! Redovi za prikaz provere sistema (sidebar na početnom ekranu i dijalog „System Check“).

use adw::prelude::*;

use crate::system::{Severity, SystemInfo};

pub fn build(info: &SystemInfo) -> Vec<gtk::Widget> {
    info.checks()
        .into_iter()
        .map(|c| {
            let row = adw::ActionRow::builder().use_markup(false).subtitle_selectable(true).build();
            row.set_title(c.name);
            row.set_subtitle(&c.value);
            let (icon, class) = match c.severity {
                Severity::Ok => ("emblem-ok-symbolic", "success"),
                Severity::Warn => ("dialog-warning-symbolic", "warning"),
                Severity::Missing => ("dialog-error-symbolic", "error"),
                Severity::Info => ("dialog-information-symbolic", "dim-label"),
            };
            let img = gtk::Image::from_icon_name(icon);
            img.add_css_class(class);
            row.add_suffix(&img);
            row.upcast()
        })
        .collect()
}
