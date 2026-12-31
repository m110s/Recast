//! Desni deo prozora (GTK: zaglavlje posla, kartice i traka posla iz `window.blp`): video
//! koji se podešava, kroz kartice Overview / Video / Tracks / Output. Bez videa je tu zona
//! za prevlačenje.

use crate::details::{Details, details_button};
use crate::files::DraggedFiles;
use crate::fluent::{Fluent, fluent, glyph, glyph_sized, icon, s};
use crate::job::{ItemState, Job};
use crate::overview::{OverviewEvent, OverviewView};
use crate::rows::Editor;
use crate::session::Session;
use crate::tracks_page::Tracks;
use crate::widgets::{ActionKind, Tip as _, action_button};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
    progress::Progress,
    scroll::ScrollableElement as _,
    spinner::Spinner,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::report::{source, tracks as track_report};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

actions!(tracks, [PrevTrack, NextTrack, ToggleTrack]);

const TRACKS_CONTEXT: &str = "Tracks";
pub const PAGES: [(char, &str); 4] = [(icon::PICTURE, "Overview"), (icon::VIDEO, "Video"), (icon::MULTI_SELECT, "Tracks"), (icon::SAVE, "Output")];
const HEADER: f32 = 66.;
const BAR: f32 = 132.;

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(TRACKS_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", PrevTrack, ctx),
        KeyBinding::new("down", NextTrack, ctx),
        KeyBinding::new("space", ToggleTrack, ctx),
    ]);
}

/// Prostor za karticu: prozor bez naslovne trake, sidebara, zaglavlja i trake posla
pub fn content_size(window: &Window) -> Size<Pixels> {
    let v = window.viewport_size();
    size(v.width - crate::sidebar_width(window), v.height - px(crate::HEADER_HEIGHT + HEADER + BAR))
}

pub enum WorkspaceEvent {
    AddFolders,
    AddFiles,
    Drop(Vec<PathBuf>),
    TestClips,
    Apply,
}

impl EventEmitter<WorkspaceEvent> for Workspace {}

pub struct Workspace {
    session: Entity<Session>,
    pub page: usize,
    overview: Entity<OverviewView>,
    details: Entity<Details>,
    track: Option<u32>,
    video_scroll: ScrollHandle,
    output_scroll: ScrollHandle,
    tracks_scroll: ScrollHandle,
    panel_scroll: ScrollHandle,
    tracks_focus: FocusHandle,
    /// Izvor prikazan u karticama: drugi video kreće od vrha
    shown: Option<PathBuf>,
    drop_hover: bool,
    drop_enter: u64,
    _subscriptions: Vec<Subscription>,
}

impl Workspace {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let overview = cx.new(|cx| OverviewView::new(session.clone(), window, cx));
        let details = cx.new(|cx| Details::new(session.clone(), cx));
        let subscriptions = vec![
            cx.observe(&session, |this, session, cx| {
                let path = session.read(cx).work().map(|j| j.path.clone());
                if path != this.shown {
                    this.shown = path;
                    this.track = None;
                    for scroll in [&this.video_scroll, &this.output_scroll, &this.tracks_scroll, &this.panel_scroll] {
                        scroll.set_offset(Point::default());
                    }
                }
                cx.notify();
            }),
            cx.subscribe(&overview, |_, _, event: &OverviewEvent, cx| match event {
                OverviewEvent::TestClips => cx.emit(WorkspaceEvent::TestClips),
            }),
        ];
        Self {
            session,
            page: 0,
            overview,
            details,
            track: None,
            video_scroll: ScrollHandle::new(),
            output_scroll: ScrollHandle::new(),
            tracks_scroll: ScrollHandle::new(),
            panel_scroll: ScrollHandle::new(),
            tracks_focus: cx.focus_handle(),
            shown: None,
            drop_hover: false,
            drop_enter: 0,
            _subscriptions: subscriptions,
        }
    }

    pub fn show_page(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page.min(PAGES.len() - 1);
        match self.page {
            0 => self.overview.read(cx).focus.clone().focus(window, cx),
            2 => self.tracks_focus.clone().focus(window, cx),
            _ => {}
        }
        cx.notify();
    }

    // ── Zaglavlje posla ──────────────────────────────────────────────────────

    fn render_header(&self, f: &Fluent, job: &Job, cx: &mut Context<Self>) -> Div {
        let session = self.session.read(cx);
        let others = session.videos().filter(|v| v.id != job.id).count() > 0;
        let position = session.position().filter(|(_, count)| *count > 1);
        let facts = match (&job.info, job.state) {
            (Some(info), _) => source::header_facts(info),
            (None, ItemState::Error) => job.error.clone(),
            _ => "Reading the file…".into(),
        };
        let folder = job.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut tip = format!("{}\n{folder}", job.name);
        if !job.output_name.is_empty() && job.output_name != job.name {
            tip.push_str(&format!("\nOutput: {}", job.output_name));
        }
        let step = |id: &'static str, ch: char, tip: &'static str, delta: isize| {
            Button::new(id)
                .ghost()
                .small()
                .tooltip(tip)
                .child(glyph_sized(ch, 12.))
                .on_click(cx.listener(move |this, _, _, cx| this.session.update(cx, |s, cx| s.step(delta, cx))))
        };
        div()
            .flex_none()
            .h(px(HEADER))
            .px(s(16.))
            .border_b_1()
            .border_color(f.stroke)
            .flex()
            .items_center()
            .gap(s(10.))
            .child(glyph_sized(icon::VIDEO, 18.).text_color(f.accent))
            .child(
                div()
                    .id("job-title")
                    .tip(tip)
                    .flex_1()
                    .min_w_0()
                    .child(div().truncate().font_weight(FontWeight::BOLD).text_size(s(15.)).child(job.title.clone()))
                    .child(div().truncate().text_xs().text_color(f.text2).child(facts)),
            )
            .when(others, |d| {
                d.child(
                    Button::new("job-apply")
                        .ghost()
                        .small()
                        .tooltip("Apply these settings to other videos in the list")
                        .child(glyph(icon::COPY))
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(WorkspaceEvent::Apply))),
                )
            })
            .when_some(position, |d, (at, count)| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(s(2.))
                        .child(step("job-prev", '\u{E76B}', "Previous video (Alt+Page Up)", -1))
                        .child(div().min_w(s(44.)).text_center().text_xs().text_color(f.text2).child(format!("{} / {count}", at + 1)))
                        .child(step("job-next", icon::CHEVRON_RIGHT, "Next video (Alt+Page Down)", 1)),
                )
            })
            .child(details_button(&self.details))
    }

    // ── Kartice ──────────────────────────────────────────────────────────────

    fn render_page(&self, f: &Fluent, job: &Job, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.page == 0 {
            return self.overview.clone().into_any_element();
        }
        let Some(info) = job.info.clone() else {
            let failed = job.state == ItemState::Error;
            return div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(s(12.))
                .px(s(24.))
                .when(!failed, |d| d.child(Spinner::new().large()))
                .child(div().font_weight(FontWeight::BOLD).child(if failed { "File Could Not Be Read" } else { "Reading the File…" }))
                .when(failed, |d| d.child(div().text_center().text_color(f.text2).child(job.error.clone())))
                .into_any_element();
        };
        let (locked, busy, system) = {
            let s = self.session.read(cx);
            (s.is_locked(), s.encoder_busy(), s.system.clone())
        };
        let editor = Editor { f, session: &self.session, job: job.id, locked };
        match self.page {
            1 => div()
                .relative()
                .size_full()
                .child(crate::video_page::render(&editor, job, system.as_deref(), &self.video_scroll, window, cx))
                .vertical_scrollbar(&self.video_scroll)
                .into_any_element(),
            2 => {
                let (view, to_video) = (cx.entity().downgrade(), cx.entity().downgrade());
                let page = Tracks {
                    e: editor,
                    job,
                    info: &info,
                    selected: self.track,
                    select: Rc::new(move |track, window, cx| {
                        view.update(cx, |this, cx| {
                            this.tracks_focus.clone().focus(window, cx);
                            this.track = track;
                            this.panel_scroll.set_offset(Point::default());
                            cx.notify();
                        })
                        .ok();
                    }),
                    scroll: &self.tracks_scroll,
                    panel_scroll: &self.panel_scroll,
                    to_video: Rc::new(move |window, cx| {
                        to_video.update(cx, |this, cx| this.show_page(1, window, cx)).ok();
                    }),
                }
                .render(window, cx);
                div()
                    .id("tracks-page")
                    .size_full()
                    .key_context(TRACKS_CONTEXT)
                    .track_focus(&self.tracks_focus)
                    .on_action(cx.listener(|this, _: &PrevTrack, _, cx| this.step_track(-1, cx)))
                    .on_action(cx.listener(|this, _: &NextTrack, _, cx| this.step_track(1, cx)))
                    .on_action(cx.listener(|this, _: &ToggleTrack, _, cx| this.toggle_track(cx)))
                    .child(page)
                    .into_any_element()
            }
            _ => div()
                .relative()
                .size_full()
                .child(crate::output_page::render(&editor, job, busy, &self.output_scroll, window, cx))
                .vertical_scrollbar(&self.output_scroll)
                .into_any_element(),
        }
    }

    fn step_track(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(job) = self.session.read(cx).work() else { return };
        let Some(info) = &job.info else { return };
        let rows = track_report::rows(info, &job.current_settings());
        let next = match self.track.and_then(|t| rows.iter().position(|r| r.index == t)) {
            Some(ix) => ix.saturating_add_signed(delta).min(rows.len().saturating_sub(1)),
            None => 0,
        };
        self.track = rows.get(next).map(|r| r.index);
        self.tracks_scroll.scroll_to_item(next);
        cx.notify();
    }

    fn toggle_track(&mut self, cx: &mut Context<Self>) {
        let session = self.session.read(cx);
        let Some((job, track)) = session.work().zip(self.track).filter(|_| !session.is_locked()) else { return };
        let Some(info) = job.info.clone() else { return };
        let Some(row) = track_report::rows(&info, &job.current_settings()).into_iter().find(|r| r.index == track) else { return };
        self.session.update(cx, |s, cx| s.edit(|js| crate::tracks_page::toggle_kept(js, &info, &row), cx));
    }

    // ── Traka posla ──────────────────────────────────────────────────────────

    /// Uvek iste visine: podešavanja, stanje sa napretkom i dva dugmeta
    fn render_bar(&self, f: &Fluent, job: &Job, cx: &mut Context<Self>) -> Div {
        let session = self.session.read(cx);
        let (summary, state) = (crate::text(&session.work_summary()), session.work_state());
        let ((left, left_tip), (right, right_tip)) = session.work_buttons();
        let queued = session.is_queued(job.id);
        let running = left == "Stop";
        let active = queued && job.encode.is_active();
        let ready = job.info.is_some();
        // „In the Queue“ je samo oznaka
        let right_on = running || (!queued && ready);
        let left_kind = if running { ActionKind::Destructive } else { ActionKind::Suggested };
        div()
            .flex_none()
            .h(px(BAR))
            .border_t_1()
            .border_color(f.stroke)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(68.))
                    .px(s(24.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .items_center()
                    .gap(s(3.))
                    .child(div().id("job-summary").tip(summary.clone()).max_w_full().truncate().font_weight(FontWeight::MEDIUM).child(summary))
                    .child(
                        div()
                            .max_w_full()
                            .flex()
                            .items_center()
                            .gap(s(8.))
                            .text_xs()
                            .text_color(f.text2)
                            .when(active && !session.is_paused(), |d| d.child(Spinner::new().xsmall().color(f.accent)))
                            .child(div().truncate().child(state)),
                    )
                    // Mesto za napredak je uvek tu
                    .child(div().w_full().max_w(s(560.)).h(px(4.)).when(active, |d| {
                        d.child(Progress::new("job-progress").value((job.progress * 100.) as f32).color(f.accent).h(px(4.)))
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .border_t_1()
                    .border_color(f.divider)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(s(12.))
                    .child(if running {
                        action_button("job-left", f, left_kind, left, false)
                            .w(s(170.))
                            .h(s(36.))
                            .tip(left_tip)
                            .on_click(cx.listener(|this, _, window, cx| crate::queue::confirm_stop(&this.session.clone(), window, cx)))
                            .into_any_element()
                    } else {
                        div()
                            .w(s(170.))
                            .child(
                                Button::new("job-left")
                                    .label(left)
                                    .tooltip(left_tip)
                                    .w_full()
                                    .h(s(36.))
                                    .rounded(px(8.))
                                    .on_click(cx.listener(|this, _, _, cx| this.session.update(cx, |s, cx| s.remove_work(cx)))),
                            )
                            .into_any_element()
                    })
                    .child(
                        action_button("job-right", f, ActionKind::Suggested, right, !right_on).w(s(170.)).h(s(36.)).tip(right_tip).when(right_on, |d| {
                            d.on_click(cx.listener(move |this, _, _, cx| {
                                this.session.update(cx, |s, cx| if running { s.toggle_pause(cx) } else { s.queue_work(cx) })
                            }))
                        }),
                    ),
            )
    }

    // ── Početni ekran ────────────────────────────────────────────────────────

    fn set_drop_hover(&mut self, on: bool, cx: &mut Context<Self>) {
        if self.drop_hover != on {
            self.drop_hover = on;
            self.drop_enter += u64::from(on);
            cx.notify();
        }
    }

    fn render_start(&self, f: &Fluent, cx: &mut Context<Self>) -> Div {
        let accent = f.accent;
        let active = self.drop_hover && cx.has_active_drag();
        let column = |id: &'static str, kind: ActionKind, label: &'static str, keys: &'static str, event: fn() -> WorkspaceEvent| {
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(s(6.))
                .child(action_button(id, f, kind, label, false).w(s(170.)).h(s(34.)).on_click(cx.listener(move |_, _, _, cx| cx.emit(event()))))
                .child(div().text_xs().text_color(f.text2).child(keys))
        };
        div().size_full().p(s(12.)).child(
            div()
                .id("start-zone")
                .relative()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .px(s(24.))
                .py(s(36.))
                .rounded(px(12.))
                .border(px(3.))
                .border_dashed()
                .border_color(f.text3.opacity(0.5))
                .hover(move |st| st.border_color(accent).bg(accent.opacity(0.08)))
                .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(accent))
                .drag_over::<DraggedFiles>(move |style, _, _, _| style.border_color(accent))
                .on_drag_move::<ExternalPaths>(cx.listener(|this, e: &DragMoveEvent<ExternalPaths>, _, cx| {
                    this.set_drop_hover(e.bounds.contains(&e.event.position), cx)
                }))
                .on_drag_move::<DraggedFiles>(cx.listener(|this, e: &DragMoveEvent<DraggedFiles>, _, cx| {
                    this.set_drop_hover(e.bounds.contains(&e.event.position), cx)
                }))
                .when(active, |d| {
                    d.child(
                        div()
                            .absolute()
                            .inset_0()
                            .child(div().size_full().rounded(px(9.)).with_animation(
                                "drop-pulse",
                                Animation::new(Duration::from_millis(1500)).repeat(),
                                move |d, t| {
                                    let wave = 0.5 - 0.5 * (t * std::f32::consts::TAU).cos();
                                    d.bg(accent.opacity(0.15 + 0.10 * wave))
                                },
                            ))
                            .with_animation(
                                ElementId::NamedInteger("drop-fade".into(), self.drop_enter),
                                Animation::new(Duration::from_millis(200)).with_easing(ease_in_out),
                                |d, t| d.opacity(t),
                            ),
                    )
                })
                .child(
                    div()
                        .relative()
                        .max_w(s(560.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(s(12.))
                        .child(img(crate::about::app_icon()).size(px(96.)).mb(s(12.)))
                        .child(
                            div()
                                .text_size(s(26.))
                                .font_weight(FontWeight::EXTRA_BOLD)
                                .text_center()
                                .child(if active { "Release to Add the Videos" } else { "Drop Movies or Series Here" }),
                        )
                        .child(div().text_center().text_color(f.text2).child("MKV, MP4, M2TS, TS, AVI and more, or a Blu-ray folder"))
                        .child(
                            div()
                                .mt(s(18.))
                                .flex()
                                .gap(s(12.))
                                .child(column("start-folders", ActionKind::Suggested, "Add Folders…", "Ctrl+O", || WorkspaceEvent::AddFolders))
                                .child(column("start-files", ActionKind::Suggested, "Add Files…", "Ctrl+Shift+O", || WorkspaceEvent::AddFiles)),
                        ),
                ),
        )
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let job = self.session.read(cx).work().cloned();
        div()
            .id("workspace")
            .size_full()
            // Prevlačenje radi i dok je video otvoren
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                this.drop_hover = false;
                cx.emit(WorkspaceEvent::Drop(paths.paths().to_vec()));
            }))
            .on_drop(cx.listener(|this, files: &DraggedFiles, _, cx| {
                this.drop_hover = false;
                cx.emit(WorkspaceEvent::Drop(files.paths.clone()));
            }))
            .map(|d| match job {
                None => d.child(self.render_start(&f, cx)),
                Some(job) => d
                    .flex()
                    .flex_col()
                    .child(self.render_header(&f, &job, cx))
                    .child(div().flex_1().min_h_0().w_full().child(self.render_page(&f, &job, window, cx)))
                    .child(self.render_bar(&f, &job, cx)),
            })
    }
}
