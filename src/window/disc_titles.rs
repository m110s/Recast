//! „Choose Titles…“ — ručni izbor naslova sa Blu-ray diska (desni klik na folder diska u
//! Files, ili dugme u toast-u posle dodavanja). Kad algoritam (`media::bluray::classify`)
//! pogreši ili treba i dodatak: sve playlist-e sa trajanjem, poglavljima, trakama i oznakom.

use std::path::{Path, PathBuf};

use adw::prelude::*;
use gtk::glib::{self, clone};

use super::Window;
use crate::media::bluray::{Title, TitleKind};
use crate::sidebar::AddMode;
use crate::util::{format_duration, format_size};

/// „5 audio (eng, spa, rus) · 11 subtitles“ iz STN tabele.
fn tracks_text(t: &Title) -> String {
    use crate::media::bluray::StreamKind;
    let langs = |k: StreamKind| {
        let mut v: Vec<String> = Vec::new();
        for s in t.playlist.streams.iter().filter(|s| s.kind == k) {
            let l = s.language.clone().unwrap_or_else(|| "und".into());
            if !v.contains(&l) {
                v.push(l);
            }
        }
        (t.playlist.streams.iter().filter(|s| s.kind == k).count(), v.join(", "))
    };
    let (na, la) = langs(StreamKind::Audio);
    let (ns, ls) = langs(StreamKind::Subtitle);
    let mut parts = Vec::new();
    if na > 0 {
        parts.push(format!("{na} audio ({la})"));
    }
    if ns > 0 {
        parts.push(format!("{ns} subtitle{} ({ls})", if ns == 1 { "" } else { "s" }));
    }
    parts.join(" · ")
}

impl Window {
    /// Dijalog sa svim playlist-ama diska; izabrani naslovi idu u listu Videos.
    pub(super) fn choose_titles(&self, root: &str) {
        let root = Path::new(root);
        let Some(disc) = crate::media::bluray::disc_root_of_dir(root).and_then(|r| crate::media::bluray::disc(&r)) else {
            self.toast("Not a Blu-ray folder (BDMV/PLAYLIST is missing)");
            return;
        };
        let open: std::collections::HashSet<PathBuf> =
            self.video_groups().iter().flat_map(|g| g.items()).map(|i| i.path_buf()).collect();

        let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).css_classes(["boxed-list"]).build();
        let mut checks: Vec<(PathBuf, gtk::CheckButton)> = Vec::new();
        let mut separated = false;
        for t in &disc.titles {
            // Prvo film / epizode / dodaci, pa (iza naslova „Skipped“) sve ostalo.
            if !separated && t.kind >= TitleKind::Short {
                separated = true;
                let label = gtk::Label::builder()
                    .label("Skipped — short, duplicates, Play All, loops")
                    .xalign(0.0)
                    .css_classes(["dim-label", "caption-heading"])
                    .margin_top(10)
                    .margin_bottom(6)
                    .margin_start(12)
                    .build();
                let row = gtk::ListBoxRow::builder().child(&label).activatable(false).selectable(false).build();
                list.append(&row);
            }
            let mut sub = vec![t.kind.label().to_string()];
            if let Some(n) = t.episode {
                sub[0] = format!("Episode {n}");
            }
            if let Some(of) = t.duplicate_of {
                sub[0] = match t.kind {
                    TitleKind::Part => format!("Part of {of:05} (scene selection or a cut)"),
                    _ => format!("Duplicate of {of:05}"),
                };
            }
            if t.playlist.chapters.len() > 1 {
                sub.push(format!("{} chapters", t.playlist.chapters.len()));
            }
            if t.size > 0 {
                sub.push(format_size(t.size));
            }
            let tracks = tracks_text(t);
            if !tracks.is_empty() {
                sub.push(tracks);
            }
            // „00013.mpls → 00013.m2ts“; od više fajlova „→ 00054 + 00056“, deo fajla „→ part of 00001.m2ts“.
            let clips: Vec<&str> = t.playlist.items.iter().map(|i| i.clip.as_str()).collect();
            let target = match (t.source.as_ref().filter(|p| !crate::media::bluray::is_playlist(p)), clips.as_slice()) {
                (Some(p), _) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                (None, [one]) if t.segments.is_empty() => format!("{one}.m2ts"),
                (None, [one]) => format!("part of {one}.m2ts"),
                (None, many) if many.len() <= 4 => many.join(" + "),
                (None, many) if many.len() == t.playlist.clip_set().len() => format!("{} files", many.len()),
                (None, many) => format!("{} parts of {} files", many.len(), t.playlist.clip_set().len()),
            };
            let title = format!("{} · {:05}.mpls → {target}", format_duration(t.duration()), t.playlist.number);
            let row = adw::ActionRow::builder().use_markup(false).subtitle_lines(2).build();
            row.set_title(&title);
            let reason = match (t.kind, t.unsupported) {
                (TitleKind::Loop, _) => Some("the same video repeated — a menu background or copy protection"),
                (TitleKind::Duplicate, _) => Some("the same video as another playlist — add that one"),
                (TitleKind::PlayAll, _) => Some("all other titles in a row — add them one by one"),
                (_, r) => r,
            };
            if let Some(r) = reason {
                sub.push(r.to_string());
            }
            row.set_subtitle(&sub.join(" · "));
            let check = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
            match (&t.source, reason) {
                (Some(path), None) => {
                    check.set_active(t.kind.is_main() || open.contains(path));
                    row.set_activatable_widget(Some(&check));
                    checks.push((path.clone(), check.clone()));
                }
                _ => {
                    check.set_sensitive(false);
                    row.add_css_class("dim-label");
                }
            }
            row.add_prefix(&check);
            list.append(&row);
        }
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height((self.height() - 320).clamp(200, 700))
            .width_request(620.min(self.width() - 120).max(300))
            .child(&list)
            .build();

        let dialog = adw::AlertDialog::builder()
            .heading("Choose Titles")
            .body(format!(
                "{}\nThe main title or the episodes are chosen automatically; extras can be added here.",
                disc.name
            ))
            .extra_child(&scroll)
            .prefer_wide_layout(true)
            .close_response("cancel")
            .default_response("add")
            .build();
        dialog.add_responses(&[("cancel", "_Cancel"), ("add", "_Add to Videos")]);
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);

        let checks = std::rc::Rc::new(checks);
        let update = {
            let (dialog, checks) = (dialog.downgrade(), checks.clone());
            move || {
                let Some(dialog) = dialog.upgrade() else { return };
                let n = checks.iter().filter(|(_, c)| c.is_active()).count();
                dialog.set_response_label(
                    "add",
                    &match n {
                        0 | 1 => "_Add to Videos".to_string(),
                        n => format!("_Add {n} Titles to Videos"),
                    },
                );
                dialog.set_response_enabled("add", n > 0);
            }
        };
        update();
        for (_, c) in checks.iter() {
            let update = update.clone();
            c.connect_toggled(move |_| update());
        }
        dialog.connect_response(
            Some("add"),
            clone!(
                #[weak(rename_to = win)]
                self,
                move |_, _| {
                    let paths: Vec<PathBuf> = checks.iter().filter(|(_, c)| c.is_active()).map(|(p, _)| p.clone()).collect();
                    win.add_files(paths, AddMode::Work);
                }
            ),
        );
        dialog.present(Some(self));
    }
}
