//! Provera sistema: redovi za dijalog „System Check“ i stanje za dugme u headeru sadržaja.

use adw::prelude::*;

use crate::system::{Check, Severity, SystemInfo};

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

/// Tooltip ikonice: šta stanje znači za rad aplikacije.
fn help(c: &Check) -> String {
    match c.severity {
        Severity::Ok => "Available".into(),
        Severity::Missing => format!("Required — {} must be installed for Recast to encode", c.name),
        Severity::Info => "Information".into(),
        Severity::Warn => {
            let what = match c.name {
                "VMAF" => "Full Analysis (CRF search by quality) needs FFmpeg built with libvmaf.",
                "XPSNR" => "Optional second quality metric; nothing uses it yet.",
                "zscale (HDR preview)" => "HDR frames in Overview are tone-mapped with zscale; without it they look washed out. Encoding is not affected.",
                "x265" => "x265 encodes HEVC (H.265) for devices without AV1 decoding; without it only AV1 encoders are offered.",
                "Opus" => "Without libopus, audio tracks are copied as they are (FLAC when the channels are downmixed), so the files are larger.",
                "dovi_tool" => "Keep Dolby Vision (Video tab) needs dovi_tool to convert the Dolby Vision metadata; without it the output is HDR10, which plays everywhere. Install: sudo pacman -S dovi-tool",
                _ => "Optional.",
            };
            format!("Note — encoding works without it. {what}")
        }
    }
}

/// Kratko stanje za zaglavlje kartice: „All good“ / „1 note“ / „2 missing“ + CSS klasa.
pub fn summary(info: &SystemInfo) -> (String, &'static str) {
    let checks = info.checks();
    let missing = checks.iter().filter(|c| matches!(c.severity, Severity::Missing)).count();
    let warn = checks.iter().filter(|c| matches!(c.severity, Severity::Warn)).count();
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    if missing > 0 {
        (format!("{missing} missing"), "error")
    } else if warn > 0 {
        (plural(warn, "note"), "note")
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
                Severity::Warn => "i",
                Severity::Missing => "✗",
                Severity::Info => "·",
            };
            format!("{} {mark}", c.name)
        })
        .collect::<Vec<_>>()
        .join("  ")
}
