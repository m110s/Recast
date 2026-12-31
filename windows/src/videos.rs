//! Tab Videos (GTK: `window/videos_tab.rs`): svi otvoreni videi, svaki sa svojim
//! podešavanjima. Klik prikazuje video u centru; izabran red pokazuje i trake.

use crate::confirm::{self, Confirm, Default};
use crate::fluent::{Fluent, fluent, glyph, glyph_sized, icon, s};
use crate::job::{EncodeState, ItemState, Job, JobId};
use crate::session::Session;
use crate::widgets::{ActionKind, Tip as _, action_button, card, menu_item};
use gpui_kit::component::{Sizable as _, menu::ContextMenuExt as _, scroll::ScrollableElement as _, spinner::Spinner};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::report::{output::plural, source};
use std::path::PathBuf;

actions!(videos_list, [SelectPrev, SelectNext, Remove]);

const CONTEXT: &str = "VideosList";

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("delete", Remove, ctx),
    ]);
}

pub enum VideosEvent {
    /// Apply Settings sa ovog videa na druge
    Apply(JobId),
}

impl EventEmitter<VideosEvent> for VideosView {}

pub struct VideosView {
    session: Entity<Session>,
    /// Rašireni spiskovi traka izabranog videa (Audio, Subs) — isto za sve videe
    audio_open: bool,
    subs_open: bool,
    /// Red na koji je kliknuto desnim: bez tooltipa dok miš ne ode sa njega (inače se
    /// pojavi preko otvorenog menija — GPUI ne zna da je red pokriven)
    menu_row: Option<JobId>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _observe: Subscription,
}

/// Zaglavlje kartice liste (Videos, Queue): ikonica, naslov, kratko stanje desno
pub fn list_header(f: &Fluent, ch: char, title: &str, state: String) -> Div {
    div()
        .flex_none()
        .h(s(44.))
        .px(s(12.))
        .flex()
        .items_center()
        .gap(s(8.))
        .border_b_1()
        .border_color(f.divider)
        .child(glyph(ch).text_color(f.accent))
        .child(div().flex_1().font_weight(FontWeight::BOLD).child(title.to_string()))
        .child(div().text_xs().text_color(f.text2).child(state))
}

/// Folder i broj sezone: videi sa istim ključem su epizode jedne sezone
pub fn season_key(job: &Job) -> Option<(PathBuf, u32)> {
    source::season_of(&job.path).map(|(folder, season, _)| (folder, season))
}

impl VideosView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { session, audio_open: false, subs_open: false, menu_row: None, scroll: ScrollHandle::new(), focus: cx.focus_handle(), _observe: observe }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let s = self.session.read(cx);
        let ids: Vec<JobId> = s.videos().map(|j| j.id).collect();
        let current = s.work_id().and_then(|w| ids.iter().position(|i| *i == w));
        let next = match current {
            Some(ix) => ix.saturating_add_signed(delta).min(ids.len().saturating_sub(1)),
            None => 0,
        };
        if let Some(&id) = ids.get(next).filter(|_| current != Some(next)) {
            self.session.update(cx, |s, cx| s.show(id, cx));
        }
    }

    fn remove_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let unsaved = self.session.read(cx).unsaved();
        if unsaved == 0 {
            self.session.update(cx, |s, cx| s.clear_videos(cx));
            return;
        }
        let session = self.session.downgrade();
        let has = if unsaved == 1 { "has" } else { "have" };
        confirm::open(
            window,
            cx,
            Confirm {
                title: "Remove All Videos?".into(),
                description: format!(
                    "{} {has} changed settings that are not in the queue — they will be lost. Jobs in the queue stay there.",
                    plural(unsaved, "video")
                )
                .into(),
                ok_text: "Remove All".into(),
                danger: true,
                default: Default::Cancel,
            },
            move |_, cx| {
                session.update(cx, |s, cx| s.clear_videos(cx)).ok();
            },
        );
    }

    fn render_row(&self, f: &Fluent, job: &Job, others: bool, cx: &mut Context<Self>) -> AnyElement {
        let session = self.session.read(cx);
        let selected = session.work_id() == Some(job.id);
        let queued = session.is_queued(job.id);
        let id = job.id;
        let facts = match (&job.info, job.state) {
            (Some(info), _) => source::facts_line(info),
            (None, ItemState::Error) => job.error.clone(),
            _ => "Reading the file…".into(),
        };
        let (state, color) = match job.encode {
            EncodeState::Analyzing | EncodeState::Encoding => (format!("{:.0}%", job.progress * 100.), f.accent),
            EncodeState::Done => ("Done".into(), f.success),
            EncodeState::Failed => ("Failed".into(), f.critical),
            _ if job.state == ItemState::Error => ("Can't read".into(), f.critical),
            _ if queued => ("In queue".into(), f.success),
            _ if job.settings.has_edits() => ("Edited".into(), f.accent),
            _ => (String::new(), f.text2),
        };
        let folder = job.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let session = self.session.clone();
        let view = cx.entity().downgrade();
        div()
            .id(("video-row", id as usize))
            .w_full()
            .px(s(12.))
            .py(s(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .cursor_pointer()
            .when(selected, |d| d.bg(f.accent.opacity(if f.dark { 0.22 } else { 0.15 })))
            .when(!selected, |d| d.hover(|st| st.bg(f.subtle_hover)))
            .tip_opt((self.menu_row != Some(id)).then(|| format!("{}\n{folder}", job.name)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(s(8.))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::BOLD).child(job.title.clone()))
                    .when(job.is_measuring(), |d| d.child(Spinner::new().xsmall().color(f.accent)))
                    .when(!job.deviation.is_empty(), |d| {
                        d.child(
                            div()
                                .id(("video-note", id as usize))
                                .tip(format!("Apply Settings could not copy everything to this video:\n{}", job.deviation))
                                .child(glyph_sized(icon::INFO, 14.).text_color(f.text2)),
                        )
                    })
                    .when(!state.is_empty(), |d| d.child(div().flex_none().text_xs().text_color(color).child(state))),
            )
            .child(div().truncate().text_xs().text_color(f.text2).child(facts))
            .when_some(job.info.as_ref().filter(|_| selected), |d, info| {
                d.child(self.track_line(f, "Audio", info.audio.iter().map(source::audio_line).collect(), self.audio_open, false, cx))
                    .child(self.track_line(f, "Subs", info.subtitles.iter().map(source::subtitle_line).collect(), self.subs_open, true, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                this.session.update(cx, |s, cx| s.show(id, cx));
            }))
            .on_mouse_down(MouseButton::Right, cx.listener(move |this, _, _, cx| {
                this.menu_row = Some(id);
                cx.notify();
            }))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                if !over && this.menu_row == Some(id) {
                    this.menu_row = None;
                    cx.notify();
                }
            }))
            .context_menu(move |menu, _, _| {
                let on = |f: fn(&mut Session, JobId, &mut Context<Session>)| {
                    let session = session.downgrade();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        session.update(cx, |s, cx| f(s, id, cx)).ok();
                    }
                };
                let view = view.clone();
                menu.min_w(px(240.))
                    .item(menu_item("Open").on_click(on(|s, id, cx| s.show(id, cx))))
                    .item(menu_item("Add to Queue").disabled(queued).on_click(on(|s, id, cx| s.queue_video(id, cx))))
                    .item(menu_item("Apply These Settings to Other Videos…").disabled(!others).on_click(move |_, _, cx| {
                        view.update(cx, |_, cx| cx.emit(VideosEvent::Apply(id))).ok();
                    }))
                    .separator()
                    .item(menu_item("Remove from List").on_click(on(|s, id, cx| s.remove_video(id, cx))))
            })
            .into_any_element()
    }

    /// „Audio  English · TrueHD Atmos 7.1   +2 ▸“; klik raširi ceo spisak
    fn track_line(&self, f: &Fluent, label: &'static str, tracks: Vec<String>, open: bool, subs: bool, cx: &mut Context<Self>) -> AnyElement {
        let more = tracks.len().saturating_sub(1);
        let shown = if open { tracks.len() } else { 1 };
        div()
            .id(label)
            .mt(px(2.))
            .flex()
            .gap(s(8.))
            .text_xs()
            .child(div().w(s(40.)).flex_none().text_color(f.text2).child(label))
            .child(div().flex_1().min_w_0().flex().flex_col().map(|d| {
                if tracks.is_empty() {
                    d.text_color(f.text3).child("none")
                } else {
                    d.children(tracks.into_iter().take(shown).map(|t| div().truncate().child(t)))
                }
            }))
            .when(more > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .h(s(16.))
                        .gap(s(4.))
                        .text_color(f.accent)
                        .child(format!("+{more}"))
                        .child(glyph_sized(if open { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, 9.)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if subs {
                        this.subs_open = !this.subs_open;
                    } else {
                        this.audio_open = !this.audio_open;
                    }
                    cx.notify();
                }))
            })
            .into_any_element()
    }
}

impl Render for VideosView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let session = self.session.read(cx);
        let jobs: Vec<Job> = session.videos().cloned().collect();
        let queued: Vec<bool> = jobs.iter().map(|j| session.is_queued(j.id)).collect();
        let in_queue = queued.iter().filter(|q| **q).count();
        let mut state = if jobs.is_empty() { String::new() } else { plural(jobs.len(), "video") };
        if in_queue > 0 {
            state.push_str(&format!(" · {in_queue} queued"));
        }
        let can_add = in_queue < jobs.len();

        let list = if jobs.is_empty() {
            div()
                .size_full()
                .p(s(24.))
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_color(f.text2)
                .child("Double-click a video in Files, add a folder or drop videos on the window — each video keeps its own settings")
                .into_any_element()
        } else {
            let seasons: Vec<Option<(PathBuf, u32)>> = jobs.iter().map(season_key).collect();
            let mut rows: Vec<AnyElement> = Vec::new();
            for (ix, job) in jobs.iter().enumerate() {
                let same: Vec<usize> = (0..jobs.len()).filter(|o| seasons[ix].is_some() && seasons[*o] == seasons[ix]).collect();
                let first = same.first() == Some(&ix) && same.len() > 1;
                if first {
                    let show = source::season_of(&job.path).map(|(_, _, name)| name).unwrap_or_default();
                    let n = same.iter().filter(|o| queued[**o]).count();
                    let mut count = plural(same.len(), "episode");
                    if n > 0 {
                        count.push_str(&format!(" · {n} queued"));
                    }
                    rows.push(
                        div()
                            .px(s(12.))
                            .pt(s(10.))
                            .pb(s(6.))
                            .flex()
                            .gap(s(8.))
                            .text_xs()
                            .text_color(f.text2)
                            .when(ix > 0, |d| d.border_t_1().border_color(f.divider))
                            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::BOLD).child(show))
                            .child(div().flex_none().child(count))
                            .into_any_element(),
                    );
                }
                rows.push(
                    div()
                        .when(ix > 0 || first, |d| d.border_t_1().border_color(f.divider))
                        .child(self.render_row(&f, job, jobs.len() > 1, cx))
                        .into_any_element(),
                );
            }
            div()
                .relative()
                .size_full()
                .child(div().id("videos-list").size_full().track_scroll(&self.scroll).overflow_y_scroll().children(rows))
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };

        div()
            .size_full()
            .px(s(12.))
            .pb(s(12.))
            .flex()
            .flex_col()
            .gap(s(8.))
            .child(
                card(&f)
                    .id("videos-card")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .key_context(CONTEXT)
                    .track_focus(&self.focus)
                    .on_action(cx.listener(|this, _: &SelectPrev, _, cx| this.step(-1, cx)))
                    .on_action(cx.listener(|this, _: &SelectNext, _, cx| this.step(1, cx)))
                    .on_action(cx.listener(|this, _: &Remove, _, cx| {
                        this.session.update(cx, |s, cx| {
                            let listed = s.work_id().filter(|w| s.videos().any(|v| v.id == *w));
                            if let Some(id) = listed {
                                s.remove_video(id, cx);
                            }
                        })
                    }))
                    .child(list_header(&f, icon::VIDEO, "Videos", state))
                    .child(div().flex_1().min_h_0().child(list)),
            )
            .child(
                div()
                    .flex()
                    .gap(s(8.))
                    .child(
                        action_button("videos-clear", &f, ActionKind::Destructive, "Remove All", jobs.is_empty())
                            .flex_1()
                            .h(s(34.))
                            .when(!jobs.is_empty(), |d| d.on_click(cx.listener(|this, _, window, cx| this.remove_all(window, cx)))),
                    )
                    .child(
                        action_button("videos-queue", &f, ActionKind::Suggested, "Add All to Queue", !can_add)
                            .flex_1()
                            .h(s(34.))
                            .when(can_add, |d| d.on_click(cx.listener(|this, _, _, cx| this.session.update(cx, |s, cx| s.queue_all(cx))))),
                    ),
            )
    }
}
