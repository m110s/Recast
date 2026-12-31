//! Apply Settings (GTK: dijalog u `videos_tab.rs`): ručne izmene jednog videa na druge.
//! Auto vrednosti ostaju Auto i mere se na svakom videu posebno.

use crate::fluent::{Fluent, fluent, s};
use crate::job::{Job, JobId};
use crate::session::Session;
use crate::videos::season_key;
use crate::widgets::{Tip as _, card, notify};
use gpui_kit::component::{
    Disableable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    notification::Notification,
    switch::Switch,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::{
    media::MediaInfo,
    queue::{
        apply::{self, Part},
        settings::JobSettings,
    },
    report::output::plural,
};
use std::sync::Arc;

struct Target {
    id: JobId,
    title: String,
    note: &'static str,
    skipped: bool,
    checked: bool,
}

struct ApplyDialog {
    source: (JobSettings, Arc<MediaInfo>),
    parts: Vec<(Part, String, bool)>,
    targets: Vec<Target>,
    to_queue: bool,
}

impl ApplyDialog {
    fn chosen(&self) -> Vec<JobId> {
        self.targets.iter().filter(|t| t.checked).map(|t| t.id).collect()
    }

    fn chosen_parts(&self) -> Vec<Part> {
        self.parts.iter().filter(|p| p.2).map(|p| p.0).collect()
    }
}

/// Red sa checkbox-om; klik bilo gde na redu menja izbor
fn check_row(f: &Fluent, id: (&'static str, usize), checked: bool, enabled: bool, title: String, note: String) -> Stateful<Div> {
    div()
        .id(id)
        .w_full()
        .min_h(s(44.))
        .px(s(12.))
        .py(s(6.))
        .flex()
        .items_center()
        .gap(s(12.))
        .when(id.1 > 0, |d| d.border_t_1().border_color(f.divider))
        .when(enabled, |d| d.cursor_pointer().hover(|st| st.bg(f.subtle_hover)))
        .when(!enabled, |d| d.opacity(0.55))
        .child(Checkbox::new((SharedString::from(format!("{}-check", id.0)), id.1)).checked(checked).disabled(!enabled))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis_middle().child(title))
                .when(!note.is_empty(), |d| d.child(div().text_xs().text_color(f.text2).child(note))),
        )
}

impl Render for ApplyDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        // Lista „To“ uzima koliko prozor dozvoljava, da dugmad ostanu vidljiva
        let height = (f32::from(window.viewport_size().height) - 640.).clamp(120., 400.);
        let heading = |t: &'static str| div().font_weight(FontWeight::BOLD).child(t);
        div()
            .flex()
            .flex_col()
            .gap(s(8.))
            .child(heading("What"))
            .child(card(&f).overflow_hidden().children(self.parts.iter().enumerate().map(|(ix, (part, text, on))| {
                check_row(&f, ("apply-part", ix), *on, true, part.title().into(), text.clone()).on_click(cx.listener(move |this, _, window, cx| {
                    this.parts[ix].2 = !this.parts[ix].2;
                    cx.notify();
                    window.refresh();
                }))
            })))
            .child(heading("To").mt(s(8.)))
            .child(card(&f).overflow_hidden().child(div().id("apply-targets").max_h(px(height)).overflow_y_scroll().children(
                self.targets.iter().enumerate().map(|(ix, t)| {
                    check_row(&f, ("apply-target", ix), t.checked, !t.skipped, t.title.clone(), t.note.into()).tip(t.title.clone()).when(!t.skipped, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            this.targets[ix].checked = !this.targets[ix].checked;
                            cx.notify();
                            window.refresh();
                        }))
                    })
                }),
            )))
            .child(
                card(&f)
                    .mt(s(8.))
                    .px(s(12.))
                    .py(s(8.))
                    .flex()
                    .items_center()
                    .gap(s(12.))
                    .child(
                        div()
                            .flex_1()
                            .child("Add Them to the Queue")
                            .child(div().text_xs().text_color(f.text2).child("Videos where everything was copied")),
                    )
                    .child(Switch::new("apply-queue").checked(self.to_queue).on_click(cx.listener(|this, on: &bool, _, cx| {
                        this.to_queue = *on;
                        cx.notify();
                    }))),
            )
    }
}

pub fn open(session: &Entity<Session>, source: JobId, window: &mut Window, cx: &mut App) {
    let s_ = session.read(cx);
    let Some(job) = s_.job(source) else { return };
    let Some(info) = job.info.clone() else {
        return notify(Notification::info("The video has not been read yet"), false, window, cx);
    };
    let season = season_key(job);
    let target = |t: &Job| {
        let (active, done) = (t.encode.is_active(), t.is_done());
        Target {
            id: t.id,
            title: t.title.clone(),
            note: if active {
                "being encoded — skipped"
            } else if done {
                "already encoded — skipped"
            } else if s_.is_queued(t.id) {
                "in the queue — the queued job is updated"
            } else if t.settings.has_edits() {
                "has its own changes — replaced for the chosen parts"
            } else {
                ""
            },
            skipped: active || done,
            checked: !active && !done && season.is_some() && season_key(t) == season,
        }
    };
    let targets: Vec<Target> = s_.videos().filter(|t| t.id != source).map(target).collect();
    if targets.is_empty() {
        return notify(Notification::info("There are no other videos in the list"), false, window, cx);
    }
    let settings = job.current_settings();
    let parts = Part::ALL
        .into_iter()
        .map(|p| {
            let text = apply::describe(&settings, &info, p);
            let on = !text.is_empty() && p != Part::Crop;
            (p, if text.is_empty() { "Auto (suggestions)".to_string() } else { crate::text(&text.join(" · ")) }, on)
        })
        .collect();
    let body: SharedString = format!(
        "From “{}”. Only changed values are copied — the suggestions (crop, film grain, quality from the analysis) are measured on each video.",
        job.title
    )
    .into();
    let longest = targets.iter().map(|t| t.title.chars().count()).max().unwrap_or(0) as f32;
    let width = (longest * 7.5 + 130.).clamp(500., 700.);
    let view = cx.new(|_| ApplyDialog { source: (settings, info), parts, targets, to_queue: true });
    let session = session.downgrade();
    window.open_dialog(cx, move |dialog, _, cx| {
        let f = fluent(cx).clone();
        let (count, parts) = (view.read(cx).chosen().len(), view.read(cx).chosen_parts().len());
        let (view_ok, session) = (view.clone(), session.clone());
        dialog
            .bg(f.card)
            .title("Apply Settings")
            .w(px(width))
            .child(div().flex().flex_col().gap(s(12.)).child(div().text_color(f.text2).child(body.clone())).child(view.clone()))
            .footer(
                div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(Button::new("apply-cancel").label("Cancel").min_w(px(150.)).on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(
                        Button::new("apply-ok")
                            .primary()
                            .min_w(px(150.))
                            .label(if count == 0 { "Apply".to_string() } else { format!("Apply to {}", plural(count, "Video")) })
                            .disabled(count == 0 || parts == 0)
                            .on_click(move |_, window, cx| {
                                let v = view_ok.read(cx);
                                let (source, ids, parts, queue) = (v.source.clone(), v.chosen(), v.chosen_parts(), v.to_queue);
                                window.close_dialog(cx);
                                session.update(cx, |s, cx| s.apply_settings(source, &ids, &parts, queue, cx)).ok();
                            }),
                    ),
            )
    });
}
