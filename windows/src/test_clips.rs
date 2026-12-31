//! Test Clips (GTK: `window/test_clips.rs`): isečci probnog enkoda kao mreža sličica.
//! Miš iznad sličice: Source pušta isti deo originala, Encoded isečak enkoda.

use crate::fluent::{fluent, glyph, icon, s};
use crate::session::Session;
use crate::widgets::{Tip as _, notify};
use gpui_kit::component::{
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    notification::Notification,
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::{
    encode::plan,
    media::{
        MediaInfo,
        analysis::{self, ESTIMATE_CLIP_SECS, EstimateClip},
    },
    util::{format_duration, format_size, on_thread},
};
use std::sync::Arc;

const COLUMNS: usize = 4;
const GAP: f32 = 12.;
const TIP: &str = "Clips of the test encode, spread over the video and encoded with the job's settings. Point at a clip: Source plays the same seconds of the original, Encoded plays the test encode (double-click does the same). Video only, no sound; film grain is added by the player, as in the real encode.";

struct Clip {
    ix: usize,
    clip: EstimateClip,
    thumb: Option<Arc<RenderImage>>,
    /// Sličica se još pravi
    pending: bool,
}

struct TestClips {
    info: Arc<MediaInfo>,
    clips: Vec<Clip>,
    heaviest: usize,
    ratio: f32,
    width: f32,
    hover: Option<usize>,
    summary: String,
    stale: bool,
}

impl TestClips {
    fn play_encoded(&self, ix: usize) {
        recast_core::player::open(&analysis::estimate_clip(&self.info.path, ix), 0.);
    }

    /// Isti deo izvora, isečen bez enkoda (~0,1 s)
    fn play_source(&self, ix: usize, start: f64, window: &mut Window, cx: &mut Context<Self>) {
        let info = self.info.clone();
        cx.spawn_in(window, async move |_, cx| {
            let made = on_thread(move || analysis::source_clip(&info, ix, start)).await.unwrap_or_else(|()| Err("interrupted".into()));
            cx.update(|window, cx| match made {
                Ok(path) => recast_core::player::open(&path, 0.),
                Err(e) => notify(Notification::error(format!("Could not cut the source: {e}")), true, window, cx),
            })
            .ok();
        })
        .detach();
    }
}

impl Render for TestClips {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let cell = (self.width - 48. - GAP * (COLUMNS as f32 - 1.)) / COLUMNS as f32;
        let height = (f32::from(window.viewport_size().height) - 230.).max(200.);
        let grid = div().flex().flex_wrap().gap(px(GAP)).children(self.clips.iter().enumerate().map(|(pos, c)| {
            let (ix, start) = (c.ix, c.clip.start);
            let heavy = ix == self.heaviest;
            let mbps = c.clip.bytes as f64 * 8. / ESTIMATE_CLIP_SECS / 1e6;
            let hover = self.hover == Some(pos);
            let play = |id: &'static str, label: &'static str| {
                div()
                    .id((id, pos))
                    .w(s(84.))
                    .h(s(30.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(black().opacity(0.72))
                    .text_color(white())
                    .cursor_pointer()
                    .hover(|st| st.bg(black().opacity(0.9)))
                    .child(label)
            };
            div()
                .id(("clip", pos))
                .w(px(cell))
                .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                    if *on {
                        this.hover = Some(pos);
                    } else if this.hover == Some(pos) {
                        this.hover = None;
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .id(("clip-thumb", pos))
                        .relative()
                        .w(px(cell))
                        .h(px(cell / self.ratio))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .bg(black())
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(s(6.))
                        .when(c.pending, |d| d.child(Spinner::new().color(white())))
                        .when_some(c.thumb.clone(), |d, image| {
                            d.child(img(ImageSource::Render(image)).absolute().inset_0().size_full().object_fit(ObjectFit::Fill))
                        })
                        .when(hover, |d| {
                            d.child(
                                div()
                                    .relative()
                                    .flex()
                                    .gap(s(6.))
                                    .child(play("clip-source", "Source").on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.play_source(ix, start, window, cx)
                                    })))
                                    .child(play("clip-encoded", "Encoded").on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.play_encoded(ix)
                                    }))),
                            )
                        })
                        .on_click(cx.listener(move |this, e: &ClickEvent, _, _| {
                            if e.click_count() == 2 {
                                this.play_encoded(ix);
                            }
                        })),
                )
                .child(div().mt(s(4.)).truncate().child(format!("Clip {} · {}", ix + 1, format_duration(start))))
                .child(
                    div()
                        .id(("clip-size", pos))
                        .truncate()
                        .text_xs()
                        .text_color(if heavy { f.accent } else { f.text2 })
                        .tip_opt(heavy.then_some("The clip that took the most bits — where the encoder had the most work"))
                        .child(format!("{mbps:.1} Mb/s · {}{}", format_size(c.clip.bytes), if heavy { " · heaviest" } else { "" })),
                )
        }));
        div()
            .flex()
            .flex_col()
            .gap(s(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(s(8.))
                    .child(div().id("clips-summary").tip(TIP).flex_1().min_w_0().truncate().text_color(f.text2).child(self.summary.clone()))
                    .child(
                        Button::new("clips-folder").ghost().tooltip("Open the folder with the clips").child(glyph(icon::FOLDER)).on_click(cx.listener(
                            |this, _, _, _| {
                                if let Some(c) = this.clips.first() {
                                    crate::shell::show_in_explorer(&analysis::estimate_clip(&this.info.path, c.ix));
                                }
                            },
                        )),
                    ),
            )
            .when(self.stale, |d| {
                d.child(
                    div()
                        .px(s(12.))
                        .py(s(8.))
                        .rounded(px(8.))
                        .bg(f.accent.opacity(0.12))
                        .child("Made with earlier settings — Re-estimate makes clips with the current ones"),
                )
            })
            .child(div().id("clips-grid").max_h(px(height)).overflow_y_scroll().child(grid))
    }
}

pub fn open(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let s_ = session.read(cx);
    let zscale = s_.system.as_ref().is_none_or(|i| i.zscale);
    let Some(job) = s_.work() else { return };
    let Some((info, estimate)) = job.info.clone().zip(job.analysis.as_ref().and_then(|a| a.estimate.clone())) else { return };
    let resolved = plan::resolve(&info, &job.current_settings());
    let clips: Vec<Clip> = estimate
        .clips
        .iter()
        .enumerate()
        .filter(|(ix, _)| analysis::estimate_clip(&info.path, *ix).is_file())
        .map(|(ix, clip)| Clip { ix, clip: clip.clone(), thumb: None, pending: true })
        .collect();
    if clips.is_empty() {
        return notify(Notification::info("The test clips are gone (cache cleared) — Re-estimate makes new ones"), false, window, cx);
    }
    let (w, h) = resolved.as_ref().map(|r| r.video.out_size()).unwrap_or((16, 9));
    let width = (f32::from(window.viewport_size().width) - 48.).clamp(360., 1180.);
    let title: SharedString = "Test Clips".into();
    let view = cx.new(|_| TestClips {
        heaviest: clips.iter().max_by_key(|c| c.clip.bytes).map_or(0, |c| c.ix),
        ratio: if h > 0 { w as f32 / h as f32 } else { 16. / 9. },
        width,
        hover: None,
        summary: format!("{} clips × {ESTIMATE_CLIP_SECS:.0} s · {}", clips.len(), estimate.summary),
        stale: resolved.is_some_and(|r| plan::video_key(&r.video) != estimate.key),
        info: info.clone(),
        clips,
    });
    // Sličice jedna po jedna; kad se dijalog zatvori, `view` nestane i petlja staje
    let weak = view.downgrade();
    window
        .spawn(cx, async move |cx| {
            let mut pos = 0;
            while let Ok(Some(ix)) = weak.read_with(cx, |v, _| v.clips.get(pos).map(|c| c.ix)) {
                let info = info.clone();
                let thumb = on_thread(move || analysis::clip_thumb(&info, ix, zscale).ok().and_then(|p| crate::overview::decode(&p, 0))).await.ok().flatten();
                weak.update(cx, |v, cx| {
                    if let Some(c) = v.clips.get_mut(pos) {
                        c.thumb = thumb;
                        c.pending = false;
                    }
                    cx.notify();
                })
                .ok();
                pos += 1;
            }
        })
        .detach();
    let release = view.downgrade();
    window.open_dialog(cx, move |dialog, _, cx| {
        let f = fluent(cx).clone();
        let release = release.clone();
        dialog.bg(f.card).title(title.clone()).w(px(width)).child(view.clone()).on_close(move |_, window, cx| {
            // Teksture sličica GPUI ne oslobađa sam
            release
                .update(cx, |v, _| {
                    for image in v.clips.drain(..).filter_map(|c| c.thumb) {
                        window.drop_image(image).ok();
                    }
                })
                .ok();
        })
    });
}
