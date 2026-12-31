//! Kartica Output (GTK: `job_pages.rs::output_page`): gde i pod kojim imenom, i šta
//! izlazi posle konverzije.

use crate::fluent::s;
use crate::job::Job;
use crate::rows::{Editor, group, head, page, reset_slot, row, value_row};
use crate::widgets::Tip as _;
use gpui_kit::component::{Disableable as _, button::Button};
use gpui_kit::*;
use recast_core::{
    encode::{naming, plan},
    queue::settings::{Container, JobSettings},
    report::output::{self, plural},
};

pub fn render(e: &Editor, job: &Job, encoder_busy: bool, scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(info) = job.info.as_deref() else { return div().into_any_element() };
    let f = e.f;
    let st = job.current_settings();
    let container = st.container.unwrap_or_default();
    let values = |rows: Vec<(String, String)>| rows.iter().map(|(k, v)| value_row(f, k, v)).collect::<Vec<_>>();

    // ── Output ──
    let auto_dir = plan::output_dir(&job.path, &JobSettings::default());
    let dir = plan::output_dir(&job.path, &st).to_string_lossy().into_owned();
    let session = e.session.downgrade();
    let start = plan::source_dir(&job.path);
    let path_text = |text: String| div().min_w_0().overflow_hidden().whitespace_nowrap().text_ellipsis_middle().child(text);
    let folder = row(f)
        .id("output-folder")
        .tip(dir.clone())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(s(6.))
                .flex()
                .flex_col()
                .child(div().child("Folder"))
                .child(path_text(dir).text_xs().text_color(if st.output_dir.is_some() { f.accent } else { f.text2 })),
        )
        .child(reset_slot(
            "output-folder-reset",
            (st.output_dir.is_some() && !e.locked)
                .then(|| (format!("Back to the suggestion: {}", auto_dir.display()), e.press(|s| s.output_dir = None))),
        ))
        .child(Button::new("output-choose").label("Choose…").min_w(px(96.)).disabled(e.locked).on_click(move |_, _, cx| {
            let (session, start) = (session.clone(), start.clone());
            cx.spawn(async move |cx| {
                // Dijalog je u svojoj niti (Windows: svoj STA)
                let picked = recast_core::util::on_thread(move || crate::settings::pick_folder(Some(start))).await;
                if let Ok(Some(dir)) = picked {
                    session.update(cx, |s, cx| s.edit(|js| js.output_dir = Some(dir), cx)).ok();
                }
            })
            .detach();
        }))
        .into_any_element();
    let auto_name = plan::output_name(info, &JobSettings { file_name: None, ..st.clone() });
    let name = e.text(
        "File Name",
        "",
        auto_name,
        st.file_name.clone(),
        Some(match container {
            Container::Mkv => ".mkv",
            Container::Mp4 => ".mp4",
        }),
        window,
        cx,
        |s, v| s.file_name = v,
    );
    let target = job.output_path.to_string_lossy().into_owned();
    let file = row(f)
        .id("output-file")
        .tip(target.clone())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(s(6.))
                .flex()
                .flex_col()
                .child(div().child("Output File"))
                .child(path_text(target).text_xs().text_color(f.text2)),
        )
        .into_any_element();
    let mut groups = vec![group(f, "Output", "The original file is never modified or deleted.", vec![folder, name, file])];

    // ── Šta izlazi ──
    if let Some(r) = plan::resolve(info, &st) {
        let estimate = job.analysis.as_ref().and_then(|a| a.estimate.as_ref());
        groups.push(group(f, "After Encoding", output::RESULT_NOTE, values(output::result_rows(info, &r, estimate, encoder_busy))));
        let audio = r.audio.iter().filter(|a| a.keep).count();
        groups.push(group(f, "Audio", &plural(audio, "track"), values(output::audio_rows(info, &r))));
        let subtitles = r.subtitles.iter().filter(|t| t.keep).count();
        groups.push(group(f, "Subtitles", &plural(subtitles, "track"), values(output::subtitle_rows(info, &r))));
    }

    // ── Container ──
    let pos = |c: Container| Container::ALL.iter().position(|x| *x == c).unwrap_or(0);
    let format = e.choice(
        head(
            "Format",
            "MKV keeps every track · MP4 for players that can't open MKV",
            "MKV: all tracks, subtitles, fonts and Dolby Vision are kept.\nMP4: all subtitles are left out (MP4 can't hold PGS / ASS / SRT as they are), TrueHD is converted to Opus instead of copied, fonts are not copied and Dolby Vision is not kept (HDR10 base).",
        ),
        Container::ALL.iter().map(|c| c.label().to_string()).collect(),
        0,
        st.container.map(pos),
        |s, v| s.container = v.map(|v| Container::ALL[v]),
    );
    let auto_title = naming::container_title(&job.path).or_else(|| info.title.clone()).unwrap_or_default();
    let title = e.text("Title", "", auto_title, st.container_title.clone(), None, window, cx, |s, v| s.container_title = v);
    groups.push(group(
        f,
        "Container",
        "",
        vec![
            format,
            title,
            value_row(f, "Chapters", &format!("{} · change in Tracks › Chapters", output::chapters_text(info, &st))),
            value_row(
                f,
                "Attachments and Tags",
                if container == Container::Mp4 {
                    "Tags are copied from the source · no fonts in MP4"
                } else {
                    "Fonts (for ASS subtitles) and tags are copied from the source"
                },
            ),
        ],
    ));
    page("output-page", scroll, groups).into_any_element()
}
