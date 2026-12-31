//! Tab Queue (GTK: `window/queue_tab.rs`): poslovi sa stanjem enkoda, Clear All / Start
//! Queue. Logika reda je u `session::encoding`; klik na posao ga prikazuje u centru.

use crate::confirm::{self, Confirm, Default};
use crate::fluent::{Fluent, fluent, icon, s};
use crate::job::{EncodeState, Job, JobId};
use crate::session::Session;
use crate::widgets::{ActionKind, Tip as _, action_button, menu_item};
use gpui_kit::component::{menu::ContextMenuExt as _, progress::Progress, scroll::ScrollableElement as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::report::output::plural;
use recast_core::util::format_size;

actions!(queue_list, [SelectPrev, SelectNext, Remove]);

const CONTEXT: &str = "QueueList";

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", SelectPrev, ctx),
        KeyBinding::new("down", SelectNext, ctx),
        KeyBinding::new("delete", Remove, ctx),
    ]);
}

pub struct QueueView {
    session: Entity<Session>,
    /// Red na koji je kliknuto desnim: bez tooltipa dok miš ne ode sa njega (inače se
    /// pojavi preko otvorenog menija — GPUI ne zna da je red pokriven)
    menu_row: Option<JobId>,
    scroll: ScrollHandle,
    focus: FocusHandle,
    _observe: Subscription,
}

/// „Stop Encoding?“ (Queue tab i traka posla)
pub fn confirm_stop(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let session = session.downgrade();
    confirm::open(
        window,
        cx,
        Confirm {
            title: "Stop Encoding?".into(),
            description: "The current job is cancelled and its partial output deleted. It starts from the beginning the next time the queue runs.".into(),
            ok_text: "Stop".into(),
            danger: true,
            default: Default::Cancel,
        },
        move |_, cx| {
            session.update(cx, |s, cx| s.stop_queue(cx)).ok();
        },
    );
}

/// „Clear the Queue?“; dok red radi ne može
pub fn confirm_clear(session: &Entity<Session>, window: &mut Window, cx: &mut App) {
    let s = session.read(cx);
    let count = s.queue().len();
    if count == 0 || s.is_encoding() {
        return;
    }
    let session = session.downgrade();
    confirm::open(
        window,
        cx,
        Confirm {
            title: "Clear the Queue?".into(),
            description: format!("{} will be removed from the queue. Source files are not touched.", plural(count, "job")).into(),
            ok_text: "Clear All".into(),
            danger: true,
            default: Default::Cancel,
        },
        move |_, cx| {
            session.update(cx, |s, cx| s.clear_queue(cx)).ok();
        },
    );
}

impl QueueView {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let observe = cx.observe(&session, |_, _, cx| cx.notify());
        Self { session, menu_row: None, scroll: ScrollHandle::new(), focus: cx.focus_handle(), _observe: observe }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let s = self.session.read(cx);
        let ids: Vec<JobId> = s.queue().map(|j| j.id).collect();
        let current = s.work_id().and_then(|w| ids.iter().position(|i| *i == w));
        let next = match current {
            Some(ix) => ix.saturating_add_signed(delta).min(ids.len().saturating_sub(1)),
            None => 0,
        };
        if let Some(&id) = ids.get(next).filter(|_| current != Some(next)) {
            self.scroll.scroll_to_item(next);
            self.session.update(cx, |s, cx| s.show(id, cx));
        }
    }

    fn render_row(&self, f: &Fluent, ix: usize, job: &Job, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let s_ = self.session.read(cx);
        let selected = s_.work_id() == Some(job.id);
        let (active, encoding) = (job.encode.is_active(), s_.is_encoding());
        let paused = s_.is_paused();
        let folder = job.output.as_deref().unwrap_or(&job.output_path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let id = job.id;
        let state_color = match job.encode {
            EncodeState::Done => f.success,
            EncodeState::Failed => f.critical,
            _ => f.text2,
        };
        let encode_label = match (encoding, job.is_done()) {
            (true, _) => "Encode Next",
            (false, true) => "Encode Again",
            _ => "Encode This Video",
        };
        let session = self.session.clone();
        div()
            .id(("queue-row", id as usize))
            .w_full()
            .px(s(12.))
            .py(s(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .cursor_pointer()
            .when(ix > 0, |d| d.border_t_1().border_color(f.divider))
            .when(selected, |d| d.bg(f.accent.opacity(if f.dark { 0.22 } else { 0.15 })))
            .when(!selected, |d| d.hover(|st| st.bg(f.subtle_hover)))
            .tip_opt((self.menu_row != Some(id)).then(|| format!("{}\n{folder}\nFrom: {}", job.output_name, job.name)))
            .child(div().font_weight(FontWeight::BOLD).overflow_hidden().whitespace_nowrap().text_ellipsis_middle().child(job.output_name.clone()))
            .child(div().text_xs().text_color(f.text2).child(job.summary.clone()))
            .when(active, |d| d.child(div().py(s(4.)).child(Progress::new(("queue-progress", id as usize)).value((job.progress * 100.) as f32).color(f.accent))))
            .when(!job.encode_text.is_empty(), |d| d.child(div().text_xs().text_color(state_color).child(job.encode_text.clone())))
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
                let menu = menu.min_w(px(220.));
                if active {
                    let stop = session.clone();
                    return menu
                        .item(menu_item(if paused { "Resume Encoding" } else { "Pause Encoding" }).on_click(on(|s, _, cx| s.toggle_pause(cx))))
                        .item(menu_item("Stop Encoding…").on_click(move |_, window, cx| confirm_stop(&stop, window, cx)));
                }
                menu.item(menu_item(encode_label).on_click(on(|s, id, cx| s.encode_one(id, cx))))
                    .separator()
                    .item(menu_item("Move Up").disabled(ix == 0).on_click(on(|s, id, cx| s.queue_move(id, -1, cx))))
                    .item(menu_item("Move Down").disabled(ix + 1 >= count).on_click(on(|s, id, cx| s.queue_move(id, 1, cx))))
                    .separator()
                    .item(menu_item("Remove from Queue").on_click(on(|s, id, cx| s.queue_remove(id, cx))))
            })
            .into_any_element()
    }
}

impl Render for QueueView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let session = self.session.read(cx);
        let jobs: Vec<Job> = session.queue().cloned().collect();
        let count = jobs.len();
        let size: u64 = jobs.iter().filter_map(|j| j.info.as_ref()?.size).sum();
        let (encoding, paused, can_pause, waiting) = (session.is_encoding(), session.is_paused(), session.can_pause(), session.has_waiting());
        let mut state = if count > 0 { plural(count, "video") } else { String::new() };
        if size > 0 {
            state.push_str(&format!(" · {}", format_size(size)));
        }

        let rows = if jobs.is_empty() {
            div()
                .size_full()
                .p(s(24.))
                .flex()
                .items_center()
                .justify_center()
                .text_center()
                .text_color(f.text2)
                .child("Set up a video, then click Add to Queue below it — the queue encodes one job after another")
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = jobs.iter().enumerate().map(|(ix, j)| self.render_row(&f, ix, j, count, cx)).collect();
            div()
                .relative()
                .size_full()
                .child(div().id("queue-list").size_full().track_scroll(&self.scroll).overflow_y_scroll().children(rows))
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };

        let (left, left_kind, left_on) = if encoding {
            (if paused { "Resume" } else { "Pause" }, ActionKind::Suggested, can_pause)
        } else {
            ("Clear All", ActionKind::Destructive, count > 0)
        };
        let (right, right_kind, right_on) =
            if encoding { ("Stop", ActionKind::Destructive, true) } else { ("Start Queue", ActionKind::Suggested, waiting) };
        div()
            .size_full()
            .px(s(12.))
            .pb(s(12.))
            .flex()
            .flex_col()
            .gap(s(8.))
            .child(
                crate::widgets::card(&f)
                    .id("queue-card")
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
                            if let Some(id) = s.work_id().filter(|w| s.is_queued(*w)) {
                                s.queue_remove(id, cx);
                            }
                        })
                    }))
                    .child(crate::videos::list_header(&f, icon::QUEUE, "Queue", state))
                    .child(div().flex_1().min_h_0().child(rows)),
            )
            .child(
                div()
                    .flex()
                    .gap(s(8.))
                    .child(action_button("queue-left", &f, left_kind, left, !left_on).flex_1().h(s(34.)).when(left_on, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            if encoding {
                                this.session.update(cx, |s, cx| s.toggle_pause(cx));
                            } else {
                                confirm_clear(&this.session.clone(), window, cx);
                            }
                        }))
                    }))
                    .child(action_button("queue-right", &f, right_kind, right, !right_on).flex_1().h(s(34.)).when(right_on, |d| {
                        d.on_click(cx.listener(move |this, _, window, cx| {
                            if encoding {
                                confirm_stop(&this.session.clone(), window, cx);
                            } else {
                                this.session.update(cx, |s, cx| s.start_queue(cx));
                            }
                        }))
                    })),
            )
    }
}
