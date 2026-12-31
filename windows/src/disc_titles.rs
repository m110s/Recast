//! „Choose Titles“ (GTK: `window/disc_titles.rs`): svi playlist-i Blu-ray diska. Film ili
//! epizode su već izabrani; dodaci se ovde dodaju ručno.

use crate::fluent::{Fluent, fluent, s};
use crate::session::Session;
use crate::widgets::{card, notify};
use gpui_kit::component::{
    Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    notification::Notification,
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::{
    media::bluray::{self, Disc, StreamKind, Title, TitleKind},
    util::{format_duration, format_size},
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Row {
    title: String,
    detail: String,
    /// Ne može da se doda (petlja, duplikat…)
    source: Option<PathBuf>,
    skipped: bool,
    checked: bool,
}

struct TitlesDialog {
    /// `None` dok se disk čita
    rows: Option<Vec<Row>>,
}

impl TitlesDialog {
    fn chosen(&self) -> Vec<PathBuf> {
        self.rows.iter().flatten().filter(|r| r.checked).filter_map(|r| r.source.clone()).collect()
    }
}

/// Zašto se naslov ne nudi
fn blocked(t: &Title) -> Option<&'static str> {
    match t.kind {
        TitleKind::Loop => Some("the same video repeated — a menu background or copy protection"),
        TitleKind::Duplicate => Some("the same video as another playlist — add that one"),
        TitleKind::PlayAll => Some("all other titles in a row — add them one by one"),
        _ => t.unsupported,
    }
}

fn languages(t: &Title, kind: StreamKind) -> Option<String> {
    let all: Vec<&str> = t.playlist.streams.iter().filter(|s| s.kind == kind).map(|s| s.language.as_deref().unwrap_or("und")).collect();
    let mut names: Vec<&str> = Vec::new();
    for l in &all {
        if !names.contains(l) {
            names.push(l);
        }
    }
    let word = match (kind, all.len()) {
        (_, 0) => return None,
        (StreamKind::Audio, _) => "audio",
        (_, 1) => "subtitle",
        _ => "subtitles",
    };
    Some(format!("{} {word} ({})", all.len(), names.join(", ")))
}

fn describe(t: &Title) -> (String, String) {
    let clips: Vec<&str> = t.playlist.clip_set().into_iter().collect();
    let parts = t.playlist.items.len();
    let target = match clips.as_slice() {
        [one] if bluray_part(t) => format!("part of {one}.m2ts"),
        [one] => format!("{one}.m2ts"),
        many if many.len() == parts && parts <= 4 => many.join(" + "),
        many if many.len() == parts => format!("{parts} files"),
        many => format!("{parts} parts of {} files", many.len()),
    };
    let title = format!("{} · {:05}.mpls → {target}", format_duration(t.duration()), t.playlist.number);
    let mut detail = vec![match (t.kind, t.episode, t.duplicate_of) {
        (_, Some(n), _) => format!("Episode {n}"),
        (TitleKind::Duplicate, _, Some(of)) => format!("Duplicate of {of:05}.mpls"),
        (TitleKind::Part, _, Some(of)) => format!("Part of {of:05}.mpls (scene selection or a cut)"),
        (kind, ..) => kind.label().to_string(),
    }];
    if t.playlist.chapters.len() > 1 {
        detail.push(format!("{} chapters", t.playlist.chapters.len()));
    }
    if t.size > 0 {
        detail.push(format_size(t.size));
    }
    detail.extend(languages(t, StreamKind::Audio));
    detail.extend(languages(t, StreamKind::Subtitle));
    detail.extend(blocked(t).map(str::to_string));
    (title, detail.join(" · "))
}

/// Naslov je samo deo svog fajla (izvor je tada sam playlist)
fn bluray_part(t: &Title) -> bool {
    t.source.as_deref().is_some_and(bluray::is_playlist)
}

fn rows(disc: &Disc, open: &std::collections::HashSet<PathBuf>) -> Vec<Row> {
    let mut titles: Vec<&Title> = disc.titles.iter().collect();
    titles.sort_by_key(|t| t.kind);
    titles
        .into_iter()
        .map(|t| {
            let (title, detail) = describe(t);
            let source = t.source.clone().filter(|_| blocked(t).is_none());
            let checked = source.as_ref().is_some_and(|p| t.kind.is_main() || open.contains(p));
            Row { title, detail, source, skipped: t.kind >= TitleKind::Short, checked }
        })
        .collect()
}

impl Render for TitlesDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let Some(rows) = &self.rows else {
            return div().h(s(160.)).flex().items_center().justify_center().child(Spinner::new().large()).into_any_element();
        };
        let height = (f32::from(window.viewport_size().height) - 330.).clamp(200., 560.);
        let list = |skipped: bool, f: &Fluent, cx: &mut Context<Self>| {
            let mut first = true;
            card(f).flex_none().overflow_hidden().children(rows.iter().enumerate().filter(|(_, r)| r.skipped == skipped).map(|(ix, r)| {
                let on = r.source.is_some();
                let border = !std::mem::replace(&mut first, false);
                div()
                    .id(("disc-title", ix))
                    .px(s(12.))
                    .py(s(8.))
                    .flex()
                    .items_center()
                    .gap(s(12.))
                    .when(border, |d| d.border_t_1().border_color(f.divider))
                    .when(!on, |d| d.opacity(0.55))
                    .child(Checkbox::new(("disc-check", ix)).checked(r.checked).disabled(!on))
                    .child(div().flex_1().min_w_0().child(div().truncate().child(r.title.clone())).child(div().text_xs().text_color(f.text2).child(r.detail.clone())))
                    .when(on, |d| {
                        d.cursor_pointer().hover(|st| st.bg(f.subtle_hover)).on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(r) = this.rows.as_mut().and_then(|r| r.get_mut(ix)) {
                                r.checked = !r.checked;
                            }
                            cx.notify();
                            window.refresh();
                        }))
                    })
            }))
        };
        div()
            .id("disc-titles")
            .max_h(px(height))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(s(8.))
            .child(list(false, &f, cx))
            .when(rows.iter().any(|r| r.skipped), |d| {
                d.child(div().flex_none().mt(s(8.)).font_weight(FontWeight::BOLD).child("Skipped — short, duplicates, Play All, loops")).child(list(true, &f, cx))
            })
            .into_any_element()
    }
}

pub fn open(session: &Entity<Session>, root: &Path, window: &mut Window, cx: &mut App) {
    let view = cx.new(|_| TitlesDialog { rows: None });
    let name: SharedString = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into();
    let known = session.read(cx).known_paths();
    let (weak, root) = (view.downgrade(), root.to_path_buf());
    window
        .spawn(cx, async move |cx| {
            let disc: Option<Arc<Disc>> = recast_core::util::on_thread(move || bluray::disc(&root)).await.ok().flatten();
            cx.update(|window, cx| {
                let Some(disc) = disc else {
                    window.close_dialog(cx);
                    notify(Notification::error("Not a Blu-ray folder (BDMV/PLAYLIST is missing)"), true, window, cx);
                    return;
                };
                weak.update(cx, |v, cx| {
                    v.rows = Some(rows(&disc, &known));
                    cx.notify();
                })
                .ok();
                window.refresh();
            })
            .ok();
        })
        .detach();
    let session = session.downgrade();
    window.open_dialog(cx, move |dialog, _, cx| {
        let f = fluent(cx).clone();
        let count = view.read(cx).chosen().len();
        let (view_ok, session) = (view.clone(), session.clone());
        dialog
            .bg(f.card)
            .title("Choose Titles")
            .w(px(680.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(s(12.))
                    .child(
                        div()
                            .text_color(f.text2)
                            .child(div().truncate().child(name.clone()))
                            .child("The main title or the episodes are chosen automatically; extras can be added here."),
                    )
                    .child(view.clone()),
            )
            .footer(
                div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("disc-cancel").label("Cancel").min_w(px(170.)).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(
                        Button::new("disc-ok")
                            .primary()
                            .min_w(px(170.))
                            .label(if count > 1 { format!("Add {count} Titles to Videos") } else { "Add to Videos".into() })
                            .disabled(count == 0)
                            .on_click(move |_, window, cx| {
                                let files = view_ok.read(cx).chosen();
                                window.close_dialog(cx);
                                session.update(cx, |s, cx| s.add_files(files, cx)).ok();
                            }),
                    ),
            )
    });
}
