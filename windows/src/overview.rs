//! Kartica Overview (GTK: `preview.rs`): kadar u kartici razmere videa (crop okvir, 1:1,
//! mreža sličica, Open in Player) i kartica Analysis ispod.
//!
//! Slike se dekodiraju van UI niti i smanje na veličinu prikaza: GPUI teksturu drži dok se
//! izričito ne oslobodi, a 12 kadrova od 4K bi bilo ~400 MB po videu. U memoriji je zato
//! samo prikazan kadar i 12 sličica.

use crate::fluent::{Fluent, fluent, glyph, glyph_sized, icon, s};
use crate::job::{ItemState, Job, JobId};
use crate::session::Session;
use crate::widgets::{Tip as _, card};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    scroll::ScrollableElement as _,
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::{
    media::{
        analysis::Analysis,
        frames::{CropRect, FrameAnalysis},
        probe::parse_rational,
    },
    report::analysis::{Action as Step, Input, Report, RowSpec, Search, Status, analysis_report},
    util::format_duration,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

actions!(overview, [PrevFrame, NextFrame, ToggleCrop, ToggleZoom, OpenPlayer, CloseGrid]);

const CONTEXT: &str = "Overview";
/// Najmanja visina kartice Analysis (zaglavlje + ~5 redova)
const ANALYSIS_MIN: f32 = 210.;
const MARGIN: f32 = 24.;
const GAP: f32 = 16.;

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("left", PrevFrame, ctx),
        KeyBinding::new("right", NextFrame, ctx),
        KeyBinding::new("c", ToggleCrop, ctx),
        KeyBinding::new("1", ToggleZoom, ctx),
        KeyBinding::new("p", OpenPlayer, ctx),
        KeyBinding::new("escape", CloseGrid, ctx),
    ]);
}

pub enum OverviewEvent {
    TestClips,
}

impl EventEmitter<OverviewEvent> for OverviewView {}

/// Učitana slika; `width` = tražena širina (0 = puna veličina, za 1:1)
struct Loaded {
    path: PathBuf,
    width: u32,
    image: Arc<RenderImage>,
}

pub struct OverviewView {
    session: Entity<Session>,
    job: Option<JobId>,
    /// Pozicija kadra u `samples`
    selected: usize,
    grid: bool,
    overlay: bool,
    zoom: bool,
    /// 1:1: pomeraj slike od centra i početak prevlačenja (miš, pomeraj)
    pan: Point<Pixels>,
    drag: Option<(Point<Pixels>, Point<Pixels>)>,
    hover: bool,
    /// Točkić: skupljen pomeraj do sledećeg kadra
    wheel: f32,
    frame: Option<Loaded>,
    loading: Option<(PathBuf, u32)>,
    thumbs: Vec<Option<Arc<RenderImage>>>,
    pub focus: FocusHandle,
    scroll: ScrollHandle,
    _observe: Subscription,
}

/// PNG → tekstura (GPUI traži BGRA); `width` > 0 smanjuje na tu širinu
pub fn decode(path: &Path, width: u32) -> Option<Arc<RenderImage>> {
    let mut img = image::open(path).ok()?.into_rgba8();
    if width > 0 && img.width() > width {
        let height = (img.height() as f64 * width as f64 / img.width() as f64).round().max(1.) as u32;
        img = image::imageops::thumbnail(&img, width, height);
    }
    for px in img.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(img)])))
}

fn orange() -> Hsla {
    rgb(0xf59e0b).into()
}

impl OverviewView {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe_in(&session, window, |this, _, window, cx| {
            this.sync(window, cx);
            cx.notify();
        });
        Self {
            session,
            job: None,
            selected: 0,
            grid: false,
            overlay: true,
            zoom: false,
            pan: Point::default(),
            drag: None,
            hover: false,
            wheel: 0.,
            frame: None,
            loading: None,
            thumbs: Vec::new(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _observe: observe,
        }
    }

    fn work<'a>(&self, cx: &'a App) -> Option<&'a Job> {
        self.session.read(cx).work()
    }

    fn frames(&self, cx: &App) -> Option<Arc<FrameAnalysis>> {
        self.work(cx)?.frames.clone()
    }

    /// Drugi video: oslobodi slike prethodnog; nove sličice: učitaj ih
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.session.read(cx).work_id();
        if id != self.job {
            // Kopija posla iz reda ima nov id, ali iste kadrove: slike ostaju
            let same = self.frame.as_ref().zip(self.frames(cx)).is_some_and(|(l, fa)| fa.samples.iter().any(|s| s.full == l.path || s.thumb == l.path));
            self.job = id;
            if !same {
                self.selected = 0;
                self.grid = false;
                self.pan = Point::default();
                self.scroll.set_offset(Point::default());
                let old = self.frame.take().map(|l| l.image).into_iter().chain(self.thumbs.drain(..).flatten()).collect::<Vec<_>>();
                for image in old {
                    window.drop_image(image).ok();
                }
            }
        }
        let Some(fa) = self.frames(cx) else { return };
        for pos in self.thumbs.len()..fa.samples.len() {
            self.thumbs.push(None);
            let path = fa.samples[pos].thumb.clone();
            cx.spawn_in(window, async move |this, cx| {
                let image = recast_core::util::on_thread(move || decode(&path, 0)).await.ok().flatten();
                this.update(cx, |this, cx| {
                    if this.job == id {
                        if let Some(slot) = this.thumbs.get_mut(pos) {
                            *slot = image;
                            cx.notify();
                        }
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// Pun kadar u potrebnoj širini; dok ne stigne vidi se sličica (ili prethodna veličina)
    fn load(&mut self, path: &Path, width: u32, window: &mut Window, cx: &mut Context<Self>) {
        let have = self.frame.as_ref().is_some_and(|l| l.path == path && (l.width == width || (width != 0 && l.width > width)));
        if have || self.loading.is_some() {
            return;
        }
        let key = (path.to_path_buf(), width);
        self.loading = Some(key.clone());
        cx.spawn_in(window, async move |this, cx| {
            let (from, width) = key.clone();
            let image = recast_core::util::on_thread(move || decode(&from, width)).await.ok().flatten();
            this.update_in(cx, |this, window, cx| {
                this.loading = None;
                let wanted = this.frames(cx).is_some_and(|fa| fa.samples.get(this.selected).is_some_and(|s| s.full == key.0));
                let Some(image) = image else { return };
                let old = if wanted {
                    this.frame.replace(Loaded { path: key.0, width: key.1, image }).map(|l| l.image)
                } else {
                    Some(image)
                };
                if let Some(old) = old {
                    window.drop_image(old).ok();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = self.frames(cx).map_or(0, |fa| fa.samples.len());
        if self.grid || count == 0 {
            return;
        }
        self.selected = self.selected.saturating_add_signed(delta).min(count - 1);
        cx.notify();
    }

    fn toggle_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = !self.zoom;
        self.pan = Point::default();
        self.drag = None;
        cx.notify();
    }

    fn open_player(&mut self, cx: &mut Context<Self>) {
        let time = self.frames(cx).and_then(|fa| fa.samples.get(self.selected).map(|s| s.time)).unwrap_or(0.);
        if let Some(job) = self.work(cx) {
            recast_core::player::open(&job.path, time);
        }
    }

    // ── Kadar ────────────────────────────────────────────────────────────────

    /// Razmera kartice: kadrovi, pa ffprobe (sa SAR-om), pa 16:9
    fn ratio(job: &Job) -> f32 {
        let of = |w: f64, h: f64| if w > 0. && h > 0. { (w / h) as f32 } else { 16. / 9. };
        if let Some(fa) = job.frames.as_ref().filter(|f| f.display_h > 0) {
            return of(fa.display_w as f64, fa.display_h as f64);
        }
        match job.info.as_ref().and_then(|i| i.primary_video().cloned()) {
            Some(v) => {
                let sar = v.sar.as_deref().and_then(|s| parse_rational(&s.replace(':', "/"))).unwrap_or(1.);
                of(v.width as f64 * sar, v.height as f64)
            },
            None => 16. / 9.,
        }
    }

    fn render_frame(&mut self, f: &Fluent, job: &Job, area: Size<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let ratio = Self::ratio(job);
        let width = f32::from(area.width).min(f32::from(area.height) * ratio).max(120.);
        let size = size(px(width), px(width / ratio));
        let frame = div()
            .id("frame")
            .relative()
            .flex_none()
            .w(size.width)
            .h(size.height)
            .rounded(px(12.))
            .overflow_hidden()
            .bg(black())
            .on_hover(cx.listener(|this, on: &bool, _, cx| {
                this.hover = *on;
                cx.notify();
            }));
        let fa = job.frames.clone().filter(|fa| !fa.samples.is_empty());
        let Some(fa) = fa else {
            let (title, text) = message(job);
            return frame
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(s(8.))
                .px(s(24.))
                .text_color(white())
                .when(job.is_measuring() || matches!(job.state, ItemState::Pending | ItemState::Probing), |d| d.child(Spinner::new().color(white())))
                .child(div().text_center().font_weight(FontWeight::BOLD).child(title))
                .when(!text.is_empty(), |d| d.child(div().text_center().text_xs().text_color(white().opacity(0.7)).child(text)))
                .into_any_element();
        };
        self.selected = self.selected.min(fa.samples.len() - 1);
        if self.grid {
            return frame.child(self.render_grid(f, &fa, cx)).into_any_element();
        }
        let sample = &fa.samples[self.selected];
        let scale = window.scale_factor();
        // Stepenasto, da promena veličine prozora ne učitava kadar pri svakom pikselu
        let wanted = if self.zoom { 0 } else { ((width * scale / 256.).ceil() as u32) * 256 };
        self.load(&sample.full.clone(), wanted, window, cx);
        let shown = self.frame.as_ref().filter(|l| l.path == sample.full).map(|l| l.image.clone());
        let image = shown.or_else(|| self.thumbs.get(self.selected).cloned().flatten());

        // 1:1 — piksel slike = piksel ekrana, pomeranje prevlačenjem
        let real = if self.zoom { gpui_kit::size(px(fa.display_w as f32 / scale), px(fa.display_h as f32 / scale)) } else { size };
        let limit = point((real.width - size.width).max(px(0.)) / 2., (real.height - size.height).max(px(0.)) / 2.);
        self.pan = point(self.pan.x.clamp(-limit.x, limit.x), self.pan.y.clamp(-limit.y, limit.y));
        let origin = point((size.width - real.width) / 2. + self.pan.x, (size.height - real.height) / 2. + self.pan.y);

        let suggestion = fa.crop_summary().mode;
        let differs = match (sample.crop, suggestion) {
            (Some(a), Some(b)) => a != b,
            _ => false,
        };
        let zoom = self.zoom;
        let crop = self.overlay.then(|| CropLines {
            source: (fa.source_w, fa.source_h),
            suggestion: suggestion.filter(|c| !c.is_full(fa.source_w, fa.source_h)),
            frame: sample.crop.filter(|_| differs),
            radius: px(if zoom { 0. } else { 12. }),
        });
        let caption = match sample.crop {
            None => "This frame: black bars not detected".to_string(),
            Some(c) if c.is_full(fa.source_w, fa.source_h) => "This frame: no black bars".into(),
            Some(c) if differs => format!("This frame: {} — differs from the suggestion (orange)", c.label()),
            Some(c) => format!("This frame: {} — same as the suggestion", c.label()),
        };
        let count = fa.samples.len();

        frame
            .when(zoom, |d| if self.drag.is_some() { d.cursor_grabbing() } else { d.cursor_grab() })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    if this.zoom {
                        this.drag = Some((e.position, this.pan));
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let Some((from, pan)) = this.drag {
                    if e.pressed_button == Some(MouseButton::Left) {
                        this.pan = pan + (e.position - from);
                    } else {
                        this.drag = None;
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.drag = None;
                cx.notify();
            }))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, window, cx| {
                cx.stop_propagation();
                let delta = e.delta.pixel_delta(window.line_height());
                if this.zoom {
                    this.pan = this.pan + delta;
                    cx.notify();
                    return;
                }
                this.wheel += f32::from(delta.y);
                if this.wheel.abs() >= 20. {
                    let forward = this.wheel < 0.;
                    this.wheel = 0.;
                    this.step(if forward { 1 } else { -1 }, cx);
                }
            }))
            .child(
                div()
                    .absolute()
                    .left(origin.x)
                    .top(origin.y)
                    .w(real.width)
                    .h(real.height)
                    .when_some(image, |d, image| d.child(img(ImageSource::Render(image)).size_full().when(!zoom, |i| i.rounded(px(12.))).object_fit(ObjectFit::Fill)))
                    .when_some(crop, |d, crop| {
                        d.child(canvas(|_, _, _| {}, move |bounds, _, window, _| crop.paint(bounds, window)).absolute().inset_0())
                    }),
            )
            // Samo dok je miš iznad kadra
            .when(self.hover, |d| {
                d.child(osd().absolute().left(s(10.)).top(s(10.)).px(s(10.)).h(s(28.)).flex().items_center().text_xs().child(caption))
                    .when(self.selected > 0, |d| {
                        d.child(nav_button("frame-prev", icon::BACK, "Previous frame (←)", cx.listener(|this, _, _, cx| this.step(-1, cx))).left(s(10.)).top(size.height / 2. - px(20.)))
                    })
                    .when(self.selected + 1 < count, |d| {
                        d.child(nav_button("frame-next", icon::CHEVRON_RIGHT, "Next frame (→)", cx.listener(|this, _, _, cx| this.step(1, cx))).right(s(10.)).top(size.height / 2. - px(20.)))
                    })
                    .child(
                        osd()
                            .absolute()
                            .right(s(10.))
                            .bottom(s(10.))
                            .p(s(3.))
                            .flex()
                            .gap(s(2.))
                            .child(tool("tool-crop", glyph_sized(icon::TILES, 15.), self.overlay, "Crop Overlay — show what is cut off (C)", cx.listener(|this, _, _, cx| {
                                this.overlay = !this.overlay;
                                cx.notify();
                            })))
                            .child(tool("tool-zoom", div().text_xs().font_weight(FontWeight::BOLD).child("1:1"), zoom, "One image pixel is one screen pixel; drag to move (1)", cx.listener(|this, _, _, cx| this.toggle_zoom(cx))))
                            .child(tool("tool-player", glyph_sized(icon::PLAY, 15.), false, "Open in Player at this frame (P)", cx.listener(|this, _, _, cx| this.open_player(cx)))),
                    )
            })
            .child(
                osd()
                    .id("frame-position")
                    .absolute()
                    .left(s(10.))
                    .bottom(s(10.))
                    .h(s(28.))
                    .px(s(10.))
                    .flex()
                    .items_center()
                    .gap(s(6.))
                    .text_xs()
                    .cursor_pointer()
                    .hover(|st| st.bg(black().opacity(0.8)))
                    .tip("All frames")
                    .child(glyph_sized(icon::VIEW_ALL, 12.))
                    .child(format!("{} / {count} · {}", self.selected + 1, format_duration(sample.time)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.focus.focus(window, cx);
                        this.grid = true;
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    /// Mreža 4 × 3 u istoj kartici; klik vraća taj kadar
    fn render_grid(&self, f: &Fluent, fa: &FrameAnalysis, cx: &mut Context<Self>) -> Div {
        let cells = fa.samples.iter().enumerate().map(|(pos, sample)| {
            let selected = pos == self.selected;
            div()
                .id(("thumb", pos))
                .flex_1()
                .min_w_0()
                .h_full()
                .p(px(3.))
                .rounded(px(6.))
                .border_2()
                .border_color(if selected { f.accent } else { transparent_black() })
                .when(selected, |d| d.bg(f.accent.opacity(0.25)))
                .flex()
                .flex_col()
                .items_center()
                .cursor_pointer()
                .hover(|st| st.bg(white().opacity(0.12)))
                .tip(format!("Frame {} · {}", pos + 1, format_duration(sample.time)))
                .child(div().flex_1().min_h_0().w_full().when_some(self.thumbs.get(pos).cloned().flatten(), |d, image| {
                    d.child(img(ImageSource::Render(image)).size_full().object_fit(ObjectFit::Contain))
                }))
                .child(div().flex_none().text_size(px(11.)).child(format_duration(sample.time)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = pos;
                    this.grid = false;
                    cx.notify();
                }))
                .into_any_element()
        });
        // Red po red (ne flex-wrap): zaokruživanje širine inače prebaci četvrtu u novi red
        let mut cells: Vec<AnyElement> = cells.collect();
        let mut rows = Vec::new();
        while !cells.is_empty() {
            let mut row: Vec<AnyElement> = cells.drain(..cells.len().min(4)).collect();
            row.resize_with(4, || div().flex_1().into_any_element());
            rows.push(div().flex_1().min_h_0().w_full().flex().gap(px(4.)).children(row));
        }
        div().size_full().p(px(8.)).flex().flex_col().gap(px(4.)).text_color(white()).children(rows)
    }

    // ── Analysis ─────────────────────────────────────────────────────────────

    fn report(&self, job: &Job, cx: &App) -> Report {
        let session = self.session.read(cx);
        let empty = Analysis::default();
        let settings = job.current_settings();
        analysis_report(&Input {
            info: job.info.as_deref(),
            frames: job.frames.as_deref(),
            frames_busy: job.frames_busy,
            analysis: job.analysis.as_ref().unwrap_or(&empty),
            stage: &job.stage,
            run: job.quality_run.as_ref().map(|r| Search { text: &r.text, fraction: r.fraction, measured: &r.measured }),
            settings: Some(&settings),
            encoder_busy: session.encoder_busy(),
            zscale: session.system.as_ref().is_none_or(|s| s.zscale),
        })
    }

    fn render_analysis(&self, f: &Fluent, report: Report, cx: &mut Context<Self>) -> Div {
        let button = report.button;
        let action = button.action;
        // Isto mesto za spinner i ikonicu, da se naslov ne pomera
        let state = div().size(s(16.)).flex_none().flex().items_center().justify_center().when(report.busy, |d| d.child(Spinner::new().small().color(f.accent)));
        let header = div()
            .relative()
            .flex_none()
            .h(s(44.))
            .pl(s(12.))
            .pr(s(8.))
            .flex()
            .items_center()
            .gap(s(8.))
            .border_b_1()
            .border_color(f.divider)
            .child(glyph(icon::SEARCH).text_color(f.accent))
            .child(div().font_weight(FontWeight::BOLD).child("Analysis"))
            .child(div().flex_1())
            .child(state)
            .child(div().min_w_0().truncate().text_xs().text_color(f.text2).child(report.state.clone()))
            .when(report.reestimate, |d| {
                d.child(
                    Button::new("re-estimate")
                        .label("Re-estimate")
                        .min_w(s(110.))
                        .tooltip("Repeat the test encode with the current settings")
                        .on_click(cx.listener(|this, _, _, cx| this.session.update(cx, |s, cx| s.re_estimate(cx)))),
                )
            })
            .when(report.clips, |d| {
                d.child(
                    Button::new("test-clips")
                        .label("Test Clips")
                        .min_w(s(110.))
                        .border_color(f.accent)
                        .tooltip("Watch the clips of the test encode next to the same part of the source")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(OverviewEvent::TestClips))),
                )
            })
            .child(
                Button::new("analysis-action")
                    .label(button.label)
                    .min_w(s(110.))
                    .disabled(!button.enabled)
                    .when(button.suggested, |b| b.primary())
                    .tooltip(crate::text(button.tip))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.session.update(cx, |s, cx| match action {
                            Step::Full => s.full_analysis(cx),
                            Step::Cancel => s.cancel_analysis(),
                            Step::StopEstimate => s.stop_estimate(cx),
                        })
                    })),
            )
            .when_some(report.progress, |d, share| {
                d.child(div().absolute().left_0().bottom(px(-1.)).h(px(2.)).w(relative(share.clamp(0., 1.) as f32)).bg(f.accent))
            });
        card(f).w_full().max_h_full().flex().flex_col().overflow_hidden().child(header).child(
            div().relative().flex_1().min_h_0().child(
                div()
                    .id("analysis-rows")
                    .max_h_full()
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .px(s(12.))
                    .py(s(8.))
                    .flex()
                    .flex_col()
                    .children(report.rows.into_iter().enumerate().map(|(ix, spec)| analysis_row(f, ix, spec))),
            )
            .vertical_scrollbar(&self.scroll),
        )
    }
}

fn analysis_row(f: &Fluent, ix: usize, spec: RowSpec) -> Stateful<Div> {
    let tip = spec.tip.clone().unwrap_or_else(|| spec.status.tooltip().to_string());
    // Svi redovi su jednoredni (kartica je niska), pa vrednost može biti skraćena: ceo tekst je u tooltip-u
    let tip = if tip.is_empty() { spec.value.clone() } else { format!("{}\n\n{tip}", spec.value) };
    let status = match spec.status {
        Status::Busy => Spinner::new().xsmall().color(f.accent).into_any_element(),
        Status::Waiting => glyph_sized(icon::MORE, 13.).text_color(f.text3).into_any_element(),
        Status::Done => glyph_sized(icon::CHECK_MARK, 13.).text_color(f.success).into_any_element(),
        Status::Note => glyph_sized(icon::INFO, 13.).text_color(f.text2).into_any_element(),
        Status::Error => glyph_sized(icon::ERROR, 13.).text_color(f.critical).into_any_element(),
        Status::Info => div().into_any_element(),
    };
    div()
        .id(("analysis-row", ix))
        .tip(crate::text(&tip))
        .flex_none()
        .min_h(s(26.))
        .flex()
        .gap(s(8.))
        .child(div().flex_none().w(s(16.)).h(s(26.)).flex().items_center().justify_center().child(status))
        .child(div().flex_none().w(s(108.)).h(s(26.)).flex().items_center().text_color(f.text2).child(spec.key))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .py(s(3.))
                .truncate()
                .child(crate::text(&spec.value)),
        )
}

/// Umesto kadra: šta se čeka ili šta nije uspelo
fn message(job: &Job) -> (String, String) {
    if job.state == ItemState::Error {
        return ("File could not be read".into(), job.error.clone());
    }
    match &job.frames {
        Some(fa) if !job.frames_busy && !fa.errors.is_empty() => {
            ("Frames could not be extracted".into(), recast_core::util::shorten(&fa.errors[0], 300))
        }
        _ if job.info.is_some() => ("Extracting frames and detecting black bars…".into(), String::new()),
        _ => ("Reading metadata…".into(), String::new()),
    }
}

fn osd() -> Div {
    div().rounded(px(8.)).bg(black().opacity(0.62)).text_color(white())
}

fn nav_button(id: &'static str, ch: char, tip: &'static str, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    osd()
        .id(id)
        .absolute()
        .size(px(40.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|st| st.bg(black().opacity(0.8)))
        .tip(tip)
        .child(glyph(if ch == icon::BACK { '\u{E76B}' } else { ch }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

fn tool(id: &'static str, content: Div, on: bool, tip: &'static str, on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Stateful<Div> {
    div()
        .id(id)
        .size(s(32.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(on, |d| d.bg(white().opacity(0.24)))
        .hover(|st| st.bg(white().opacity(0.34)))
        .tip(tip)
        .child(content)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
}

/// Crop preko slike: zatamnjeno ono što se seče, predlog plav, ovaj kadar narandžast
struct CropLines {
    source: (u32, u32),
    suggestion: Option<CropRect>,
    frame: Option<CropRect>,
    /// Zaobljeni uglovi kartice (ne u 1:1)
    radius: Pixels,
}

impl CropLines {
    fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let (sw, sh) = (self.source.0.max(1) as f32, self.source.1.max(1) as f32);
        let rect = |c: &CropRect| {
            Bounds::new(
                point(bounds.origin.x + bounds.size.width * (c.x as f32 / sw), bounds.origin.y + bounds.size.height * (c.y as f32 / sh)),
                size(bounds.size.width * (c.w as f32 / sw), bounds.size.height * (c.h as f32 / sh)),
            )
        };
        if let Some(c) = &self.suggestion {
            let r = rect(c);
            let shade = black().opacity(0.55);
            let (left, right) = (bounds.left(), bounds.right());
            // Delovi koji dodiruju ugao kartice prate njegovo zaobljenje
            let (tall, wide) = (r.top() > bounds.top(), r.bottom() < bounds.bottom());
            let on = |yes: bool| if yes { self.radius } else { px(0.) };
            let corners = |tl, tr, bl, br| Corners { top_left: on(tl), top_right: on(tr), bottom_left: on(bl), bottom_right: on(br) };
            for (part, corners) in [
                (Bounds::from_corners(bounds.origin, point(right, r.top())), corners(true, true, false, false)),
                (Bounds::from_corners(point(left, r.bottom()), bounds.bottom_right()), corners(false, false, true, true)),
                (Bounds::from_corners(point(left, r.top()), point(r.left(), r.bottom())), corners(!tall, false, !wide, false)),
                (Bounds::from_corners(point(r.right(), r.top()), point(right, r.bottom())), corners(false, !tall, false, !wide)),
            ] {
                if part.size.width > px(0.) && part.size.height > px(0.) {
                    window.paint_quad(fill(part, shade).corner_radii(corners));
                }
            }
            dashed(r, 2., [8., 5.], rgb(0x3584e4).into(), window);
        }
        if let Some(c) = &self.frame {
            dashed(rect(c), 1.5, [3., 3.], orange(), window);
        }
    }
}

fn dashed(r: Bounds<Pixels>, width: f32, dash: [f32; 2], color: Hsla, window: &mut Window) {
    let half = px(width / 2.);
    let (a, b) = (r.origin + point(half, half), r.bottom_right() - point(half, half));
    let mut path = PathBuilder::stroke(px(width)).dash_array(&[px(dash[0]), px(dash[1])]);
    path.move_to(a);
    path.line_to(point(b.x, a.y));
    path.line_to(b);
    path.line_to(point(a.x, b.y));
    path.line_to(a);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

impl Render for OverviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        self.sync(window, cx);
        let Some(job) = self.work(cx).cloned() else { return div().into_any_element() };
        let content = crate::workspace::content_size(window);
        let area = size(
            content.width - px(2. * MARGIN),
            (content.height - px(2. * MARGIN + GAP + ANALYSIS_MIN)).max(px(140.)),
        );
        let frame = self.render_frame(&f, &job, area, window, cx);
        let report = self.report(&job, cx);
        div()
            .size_full()
            .track_focus(&self.focus)
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &PrevFrame, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &NextFrame, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &ToggleCrop, _, cx| {
                this.overlay = !this.overlay;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleZoom, _, cx| this.toggle_zoom(cx)))
            .on_action(cx.listener(|this, _: &OpenPlayer, _, cx| this.open_player(cx)))
            .on_action(cx.listener(|this, _: &CloseGrid, _, cx| {
                this.grid = false;
                cx.notify();
            }))
            .p(px(MARGIN))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(GAP))
            .child(frame)
            // Kartica je u sredini slobodnog prostora ispod kadra
            .child(div().flex_1().min_h_0().w_full().flex().flex_col().justify_center().child(self.render_analysis(&f, report, cx)))
            .into_any_element()
    }
}
