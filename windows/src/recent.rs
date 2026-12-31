//! Recent ▾ u zaglavlju sadržaja (GTK: window/recent_popover.rs): fajlovi i folderi koji
//! su dodavani, najnoviji prvi.
//!
//! - folder: ispod njega uvučeno video fajlovi koji su u njemu nađeni; klik na folder
//!   otvara sve, klik na fajl samo njega (u spisku i dalje stoji folder)
//! - pretraga: sve reči upita, i po imenima fajlova u folderu; Enter otvara prvi rezultat
//! - ono što više ne postoji ostaje prigušeno sa „Not found“

use crate::fluent::{fluent, glyph, glyph_sized, icon, s};
use crate::prefs::matches;
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    notification::Notification,
    popover::{Popover, PopoverState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::recent::{self, RecentEntry};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub enum RecentEvent {
    /// `folder`: fajl iz spiska tog foldera (u Recent-u se pamti folder)
    Open { path: PathBuf, folder: Option<PathBuf> },
}

impl EventEmitter<RecentEvent> for RecentList {}

/// Jedan red popover-a
#[derive(Clone)]
struct Row {
    path: PathBuf,
    /// Fajl iz spiska foldera
    folder: Option<PathBuf>,
    name: String,
    detail: String,
    exists: bool,
    glyph: char,
    /// Folder sa spiskom: raširen ili ne
    expanded: Option<bool>,
}

pub struct RecentList {
    search: Entity<InputState>,
    entries: Vec<RecentEntry>,
    collapsed: HashSet<PathBuf>,
    /// Popover u kome je lista (zatvara se pre otvaranja)
    popover: Option<WeakEntity<PopoverState>>,
    _subscription: Subscription,
}

impl RecentList {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search recent videos"));
        let subscription = cx.subscribe_in(&search, window, |this, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEnter { .. } => {
                if let Some(row) = this.rows(cx).into_iter().find(|r| r.exists) {
                    this.open(row, window, cx);
                }
            }
            _ => {}
        });
        Self { search, entries: Vec::new(), collapsed: HashSet::new(), popover: None, _subscription: subscription }
    }

    /// Svako otvaranje: prazna pretraga i lista pročitana iznova
    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.entries = recent::load();
        self.search.update(cx, |input, cx| input.set_value("", window, cx));
        // Fokus tek kad je popover na ekranu
        let search = self.search.clone();
        window.defer(cx, move |window, cx| search.update(cx, |input, cx| input.focus(window, cx)));
        cx.notify();
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let hit = |path: &Path| matches(&path.to_string_lossy().to_lowercase(), &query);
        let mut rows = Vec::new();
        for e in &self.entries {
            let own = hit(&e.path);
            let items: Vec<_> = e.items.iter().filter(|i| own || hit(&i.path)).collect();
            if !own && items.is_empty() {
                continue;
            }
            let exists = recent::exists(&e.path);
            let expanded = !self.collapsed.contains(&e.path) || !query.is_empty();
            rows.push(Row {
                path: e.path.clone(),
                folder: None,
                name: e.name(),
                detail: if exists { e.subtitle() } else { format!("Not found · {}", e.subtitle()) },
                exists,
                glyph: if e.folder { icon::FOLDER } else { icon::VIDEO },
                expanded: (query.is_empty() && e.items.len() > 1).then_some(expanded),
            });
            // Folder sa jednim fajlom: klik na folder je isto
            if expanded && e.items.len() > 1 {
                rows.extend(items.into_iter().map(|i| {
                    let exists = exists && recent::exists(&i.path);
                    // Podfolder samo kad fajl nije direktno u folderu
                    let sub = i.path.parent().and_then(|p| p.strip_prefix(&e.path).ok()).filter(|p| !p.as_os_str().is_empty());
                    let size = recent::short_size(i.size);
                    Row {
                        path: i.path.clone(),
                        folder: Some(e.path.clone()),
                        name: i.name(),
                        detail: match (exists, sub) {
                            (false, _) => "Not found".into(),
                            (true, Some(sub)) => format!("{} · {size}", sub.display()),
                            (true, None) => size,
                        },
                        exists,
                        glyph: icon::VIDEO,
                        expanded: None,
                    }
                }));
            }
        }
        rows
    }

    fn dismiss(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.popover.as_ref().and_then(|p| p.upgrade()) {
            p.update(cx, |p, cx| p.dismiss(window, cx));
        }
    }

    fn open(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
        if recent::exists(&row.path) {
            cx.emit(RecentEvent::Open { path: row.path, folder: row.folder });
        } else {
            crate::widgets::notify(Notification::warning("This file or folder no longer exists"), false, window, cx);
        }
    }

    fn render_row(&self, i: usize, row: Row, f: &crate::fluent::Fluent, cx: &mut Context<Self>) -> impl IntoElement {
        let child = row.folder.is_some();
        let folder = row.path.parent().map(|p| p.display().to_string()).unwrap_or_default();
        let tooltip: SharedString = format!("{}\n{folder}", row.name).into();
        let (toggle, remove) = (row.path.clone(), row.path.clone());
        div()
            .id(("recent", i))
            .pl(s(if child { 40. } else { 12. }))
            .pr(s(8.))
            .py(s(if child { 4. } else { 7. }))
            .flex()
            .items_center()
            .gap(s(12.))
            .rounded(px(6.))
            .when(row.exists, |d| d.cursor_pointer().hover(|st| st.bg(f.subtle_hover)))
            .child(if row.exists { glyph(row.glyph).text_color(f.accent) } else { glyph(icon::INFO).text_color(f.text2) })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .when(!row.exists, |d| d.opacity(0.55))
                    .child(div().truncate().when(!child, |d| d.font_weight(FontWeight::SEMIBOLD)).child(row.name.clone()))
                    .child(div().truncate().text_xs().text_color(f.text2).child(row.detail.clone())),
            )
            .when_some(row.expanded, |d, expanded| {
                d.child(
                    Button::new(("recent-expand", i))
                        .ghost()
                        .xsmall()
                        .tooltip(if expanded { "Hide the videos" } else { "Show the videos" })
                        .child(glyph_sized(if expanded { icon::CHEVRON_DOWN } else { icon::CHEVRON_RIGHT }, 10.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.collapsed.remove(&toggle) {
                                this.collapsed.insert(toggle.clone());
                            }
                            cx.notify();
                        })),
                )
            })
            .when(!child, |d| {
                d.child(
                    Button::new(("recent-remove", i))
                        .ghost()
                        .xsmall()
                        .tooltip("Remove from recent")
                        .child(glyph_sized(icon::CANCEL, 10.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.entries = recent::remove(&remove);
                            cx.notify();
                        })),
                )
            })
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tooltip.clone()).build(window, cx))
            .when(row.exists, |d| d.on_click(cx.listener(move |this, _, window, cx| this.open(row.clone(), window, cx))))
    }
}

impl Render for RecentList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let rows = self.rows(cx);
        let empty = self.entries.is_empty();
        let list = if rows.is_empty() {
            let text = if empty { "No recent videos" } else { "No videos match your search" };
            div().py(s(20.)).flex().justify_center().text_color(f.text2).child(text)
        } else {
            let rows: Vec<_> = rows.into_iter().enumerate().map(|(i, row)| self.render_row(i, row, &f, cx).into_any_element()).collect();
            div().flex().flex_col().children(rows)
        };
        div()
            .w(s(440.))
            .h(s(460.))
            .flex()
            .flex_col()
            .font_family(crate::fluent::ui_font())
            .child(div().mt(s(12.)).mb(s(8.)).mx(s(12.)).child(Input::new(&self.search).cleanable(true)))
            .child(div().id("recent-list").flex_1().min_h_0().mx(s(8.)).overflow_y_scroll().child(list))
            .child(
                div().mt(s(8.)).mb(s(12.)).flex().justify_center().child(
                    Button::new("recent-clear").min_w(px(96.)).disabled(empty).label("Clear Recent").on_click(cx.listener(
                        |this, _, window, cx| {
                            recent::clear();
                            this.entries.clear();
                            this.dismiss(window, cx);
                            cx.notify();
                        },
                    )),
                ),
            )
    }
}

/// Ravno dugme „Recent ▾“ sa listom
pub fn recent_button(list: &Entity<RecentList>) -> Popover {
    let (for_content, for_open) = (list.clone(), list.clone());
    Popover::new("recent-videos")
        .anchor(Anchor::TopLeft)
        .p_0()
        .trigger(
            Button::new("trigger").ghost().tooltip("Recent videos and folders").child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_base()
                    .font_weight(FontWeight::BOLD)
                    .child("Recent")
                    .child(glyph_sized(icon::CHEVRON_DOWN, 10.)),
            ),
        )
        .on_open_change(move |open, window, cx| {
            if *open {
                for_open.update(cx, |list, cx| list.reset(window, cx));
            }
        })
        .content(move |_, _, cx| {
            let popover = cx.entity().downgrade();
            for_content.update(cx, |list, _| list.popover = Some(popover));
            for_content.clone()
        })
}
