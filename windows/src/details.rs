//! Source Details (GTK: popover iz zaglavlja posla, info_tab.rs): brojke traka, Source,
//! Audio, Subtitles i sklopivo „ffprobe Details“ sa Copy ffprobe JSON.

use crate::fluent::{Fluent, fluent, glyph, glyph_sized, icon, s};
use crate::job::{ItemState, Job};
use crate::session::Session;
use crate::widgets::{Tip as _, card};
use gpui_kit::component::{Sizable as _, button::{Button, ButtonVariants as _}, notification::Notification, popover::Popover};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::{media::MediaInfo, report::source};

pub struct Details {
    session: Entity<Session>,
    ffprobe_open: bool,
    _observe: Subscription,
}

impl Details {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { session, ffprobe_open: false, _observe: observe }
    }

    fn ffprobe(&self, f: &Fluent, info: &MediaInfo, cx: &mut Context<Self>) -> Div {
        let open = self.ffprobe_open;
        let json = info.raw_json.clone();
        card(f)
            .flex()
            .flex_col()
            .child(
                div()
                    .id("ffprobe-toggle")
                    .tip("Everything ffprobe reports, stream by stream")
                    .p(s(12.))
                    .flex()
                    .items_center()
                    .gap(s(8.))
                    .cursor_pointer()
                    .child(glyph(icon::CODE).text_color(f.accent))
                    .child(div().flex_1().font_weight(FontWeight::BOLD).child("ffprobe Details"))
                    .child(glyph_sized(if open { icon::CHEVRON_UP } else { icon::CHEVRON_DOWN }, 10.).text_color(f.text2))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.ffprobe_open = !this.ffprobe_open;
                        cx.notify();
                    })),
            )
            .when(open, |d| {
                d.child(
                    div()
                        .px(s(12.))
                        .pb(s(12.))
                        .flex()
                        .flex_col()
                        .gap(s(4.))
                        .children(source::sections(info).into_iter().flat_map(|section| {
                            let title = div().pt(s(8.)).font_weight(FontWeight::BOLD).child(section.title);
                            std::iter::once(title).chain(section.rows.into_iter().map(|(k, v)| {
                                div().child(div().text_xs().text_color(f.text2).child(k)).child(div().child(v))
                            }))
                        }))
                        .child(
                            div().pt(s(8.)).child(
                                Button::new("copy-ffprobe")
                                    .label("Copy ffprobe JSON")
                                    .tooltip("Full ffprobe output (format, streams, chapters) to the clipboard")
                                    .on_click(move |_, window, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(json.clone()));
                                        crate::widgets::notify(Notification::info("ffprobe JSON copied"), false, window, cx);
                                    }),
                            ),
                        ),
                )
            })
    }
}

impl Render for Details {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let session = self.session.clone();
        let height = window.viewport_size().height * 0.75;
        let body = match session.read(cx).work().map(|j| (j.info.clone(), j.state, j.error.clone(), crop_text(j))) {
            Some((Some(info), _, _, crop)) => vec![
                counts(&f, &info),
                section(&f, icon::INFO, "Source", None).child(
                    div().px(s(12.)).pb(s(12.)).flex().flex_col().gap(s(4.)).children(source::source_rows(&info, crop).into_iter().map(|(k, v)| {
                        div()
                            .flex()
                            .gap(s(12.))
                            .child(div().w(s(100.)).flex_none().text_color(f.text2).child(k))
                            .child(div().flex_1().min_w_0().child(v))
                    })),
                ),
            ]
            .into_iter()
            .chain((!info.audio.is_empty()).then(|| tracks(&f, icon::AUDIO, "Audio", info.audio.iter().map(source::audio_track).collect())))
            .chain((!info.subtitles.is_empty()).then(|| tracks(&f, icon::SUBTITLE, "Subtitles", info.subtitles.iter().map(source::subtitle_track).collect())))
            .chain([self.ffprobe(&f, &info, cx)])
            .collect(),
            Some((None, ItemState::Error, error, _)) => {
                vec![section(&f, icon::ERROR, "ffprobe Failed", None).child(div().px(s(12.)).pb(s(12.)).text_color(f.critical).child(error))]
            }
            _ => vec![div().p(s(12.)).text_color(f.text2).child("Reading metadata…")],
        };
        div()
            .id("source-details")
            .w(s(450.))
            .max_h(height)
            .overflow_y_scroll()
            .p(s(10.))
            .flex()
            .flex_col()
            .gap(s(10.))
            .children(body.into_iter().map(|d| d.flex_none()))
    }
}

fn crop_text(job: &Job) -> String {
    match &job.frames {
        Some(fa) if fa.is_complete() => {
            let c = fa.crop_summary();
            match c.mode {
                Some(m) if m.is_full(fa.source_w, fa.source_h) => "no black bars".into(),
                Some(m) => format!("{} ({}/{} frames)", m.label(), c.agree, c.detected),
                None => "not detected".into(),
            }
        }
        _ if job.frames_busy => "analyzing frames…".into(),
        _ => "not analyzed yet".into(),
    }
}

fn section(f: &Fluent, ch: char, title: &str, count: Option<usize>) -> Div {
    card(f).flex().flex_col().child(
        div()
            .flex()
            .items_center()
            .gap(s(8.))
            .px(s(12.))
            .pt(s(12.))
            .pb(s(8.))
            .child(glyph(ch).text_color(f.accent))
            .child(div().flex_1().font_weight(FontWeight::BOLD).child(title.to_string()))
            .when_some(count, |d, n| d.child(div().text_xs().text_color(f.text2).child(n.to_string()))),
    )
}

fn tracks(f: &Fluent, ch: char, title: &str, rows: Vec<(String, String)>) -> Div {
    section(f, ch, title, Some(rows.len())).children(rows.into_iter().map(|(title, sub)| {
        div()
            .mx(s(12.))
            .py(s(8.))
            .border_t_1()
            .border_color(f.divider)
            .child(div().child(title))
            .when(!sub.is_empty(), |d| d.child(div().text_xs().text_color(f.text2).child(sub)))
    }))
}

fn counts(f: &Fluent, info: &MediaInfo) -> Div {
    let videos = info.video.iter().filter(|v| !v.attached_pic).count();
    div().flex().gap(s(8.)).children(
        [
            (videos, "Video", "Video streams (cover art is counted under Other)"),
            (info.audio.len(), "Audio", "Audio tracks"),
            (info.subtitles.len(), "Subs", "Subtitle tracks"),
            (info.other_streams, "Other", "Attachments (fonts), data streams and cover art"),
        ]
        .map(|(n, label, tip)| {
            card(f)
                .id(label)
                .tip(tip)
                .flex_1()
                .py(s(8.))
                .flex()
                .flex_col()
                .items_center()
                .child(
                    div()
                        .text_size(s(20.))
                        .font_weight(FontWeight::EXTRA_BOLD)
                        .text_color(if n > 0 { f.accent } else { f.text3 })
                        .child(n.to_string()),
                )
                .child(div().text_xs().text_color(f.text2).child(label))
        }),
    )
}

/// Dugme u zaglavlju posla sa popover-om
pub fn details_button(details: &Entity<Details>) -> Popover {
    let details = details.clone();
    Popover::new("source-details-popover")
        .anchor(Anchor::TopRight)
        .p_0()
        .trigger(Button::new("trigger").ghost().small().tooltip("Source Details").child(glyph(icon::INFO)))
        .content(move |_, _, _| details.clone())
}
