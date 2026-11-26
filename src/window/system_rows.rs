//! Provera sistema: redovi za dijalog „System Check“ i stanje za dugme u headeru sadržaja.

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

/// Kratko stanje za zaglavlje kartice: „All good“ / „1 warning“ / „2 missing“ + CSS klasa boje.
pub fn summary(info: &SystemInfo) -> (String, &'static str) {
    let checks = info.checks();
    let missing = checks.iter().filter(|c| matches!(c.severity, Severity::Missing)).count();
    let warn = checks.iter().filter(|c| matches!(c.severity, Severity::Warn)).count();
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    if missing > 0 {
        (format!("{missing} missing"), "error")
    } else if warn > 0 {
        (plural(warn, "warning"), "warning")
    } else {
        ("All good".into(), "success")
    }
}

/// Kratko za tooltip dugmeta u headeru: „FFmpeg n8.0 · SVT-AV1 3.1 · VMAF ✓ · …“.
pub fn tooltip(info: &SystemInfo) -> String {
    info.checks()
        .iter()
        .take(4)
        .map(|c| {
            let mark = match c.severity {
                Severity::Ok => "✓",
                Severity::Warn => "⚠",
                Severity::Missing => "✗",
                Severity::Info => "·",
            };
            format!("{} {mark}", c.name)
        })
        .collect::<Vec<_>>()
        .join("  ")
}
