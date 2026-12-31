//! Redovi kartica Video, Tracks i Output (GTK: gradivni redovi u job_pages.rs): naslov i
//! kratak opis levo, vrednost uz desnu ivicu. Vrednost jednaka predlogu je Auto (`None` u
//! podešavanjima); promenjena ima opis u boji naglaska i ↶ koji vraća predlog. Mesto za ↶
//! je uvek rezervisano, pa se pri izmeni ništa ne pomera.

use crate::fluent::{Fluent, glyph, glyph_sized, icon, s};
use crate::job::JobId;
use crate::session::Session;
use crate::widgets::{Tip as _, card, menu_item};
use gpui_kit::component::{
    Disableable as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState, NumberInput},
    menu::DropdownMenu as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::queue::settings::JobSettings;
use std::rc::Rc;

/// Visina reda (Adwaita boxed-list)
const ROW_HEIGHT: f32 = 55.;
/// Najmanja širina dela sa vrednošću
const VALUE_WIDTH: f32 = 170.;
/// Kartice posla nisu šire od ovoga (kao AdwPreferencesPage)
pub const PAGE_WIDTH: f32 = 760.;

pub type Press = Rc<dyn Fn(&mut Window, &mut App)>;

// ── Polje sa tekstom ili brojem ──────────────────────────────────────────────

/// Polje čija je vrednost u podešavanjima posla. Vrednost promenjena spolja (↶, novi
/// predlog) se prepisuje u polje; ono što korisnik kuca ne dira se dok ne napusti polje.
struct Field {
    input: Entity<InputState>,
    /// Vrednost u podešavanjima kako je polje poslednji put videlo
    model: String,
    range: Option<(f64, f64)>,
    on_change: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    _subscription: Subscription,
}

fn number(v: f64) -> String {
    if v.fract() == 0. { format!("{v:.0}") } else { format!("{v}") }
}

impl Field {
    fn new(value: &str, range: Option<(f64, f64, f64)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = value.to_string();
        let input = cx.new(|cx| {
            let state = InputState::new(window, cx).default_value(text.clone());
            match range {
                Some((min, max, step)) => state.min(min).max(max).step(step),
                None => state,
            }
        });
        let subscription = cx.subscribe_in(&input, window, |this, input, e: &InputEvent, window, cx| match e {
            InputEvent::Change => {
                let text = input.read(cx).value().to_string();
                let text = match this.range {
                    // Nedovršen broj („1“ na putu ka „16“) nije izmena
                    Some((min, max)) => match text.trim().parse::<f64>() {
                        Ok(v) if v >= min && v <= max => number(v),
                        _ => return,
                    },
                    None => text,
                };
                if text != this.model {
                    this.model = text.clone();
                    (this.on_change.clone())(&text, window, cx);
                }
            }
            InputEvent::Blur | InputEvent::PressEnter { .. } => this.show_model(window, cx),
            _ => {}
        });
        Self { input, model: text, range: range.map(|r| (r.0, r.1)), on_change: Rc::new(|_, _, _| {}), _subscription: subscription }
    }

    fn show_model(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let model = self.model.clone();
        self.input.update(cx, |input, cx| {
            if input.value() != model {
                input.set_value(model, window, cx);
            }
        });
    }
}

/// Polje vezano za `id`; vraća `InputState` za prikaz.
fn field(
    id: SharedString,
    value: &str,
    range: Option<(f64, f64, f64)>,
    on_change: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    let state = window.use_keyed_state(id, cx, |window, cx| Field::new(value, range, window, cx));
    state.update(cx, |field, cx| {
        field.on_change = on_change;
        if field.model != value {
            field.model = value.to_string();
            field.show_model(window, cx);
        }
        field.input.clone()
    })
}

// ── Delovi ───────────────────────────────────────────────────────────────────

pub fn row(_: &Fluent) -> Div {
    div().min_h(s(ROW_HEIGHT)).pl(s(12.)).pr(s(8.)).flex().items_center().gap(s(8.))
}

pub fn row_title(f: &Fluent, title: impl Into<SharedString>, hint: impl Into<SharedString>, changed: bool) -> Div {
    let hint: SharedString = hint.into();
    div()
        .flex_1()
        .min_w_0()
        .py(s(6.))
        .flex()
        .flex_col()
        .child(div().child(title.into()))
        .when(!hint.is_empty(), |d| {
            d.child(div().text_xs().text_color(if changed { f.accent } else { f.text2 }).child(hint))
        })
}

/// ↶ u svom stalnom mestu; bez predloga (`None`) mesto ostaje prazno
pub fn reset_slot(id: impl Into<ElementId>, reset: Option<(String, Press)>) -> Div {
    div().flex_none().w(s(32.)).flex().justify_center().when_some(reset, |d, (tip, press)| {
        d.child(Button::new(id).ghost().small().tooltip(tip).child(glyph(icon::UNDO)).on_click(move |_, window, cx| press(window, cx)))
    })
}

/// Dugme sa izabranom vrednošću i menijem
pub fn choice_button(
    id: impl Into<ElementId>,
    options: Vec<String>,
    current: usize,
    disabled: bool,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let on_pick = Rc::new(on_pick);
    let label = options.get(current).cloned().unwrap_or_default();
    Button::new(id)
        .disabled(disabled)
        .child(
            div()
                .flex()
                .items_center()
                .gap(s(8.))
                .text_base()
                .font_weight(FontWeight::NORMAL)
                .child(label)
                .child(glyph_sized(icon::CHEVRON_DOWN, 10.)),
        )
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            let mut menu = menu.min_w(px(220.)).max_h(px(420.)).scrollable(true);
            for (ix, label) in options.iter().enumerate() {
                let on_pick = on_pick.clone();
                menu = menu.item(menu_item(label.clone()).checked(ix == current).on_click(move |_, window, cx| on_pick(ix, window, cx)));
            }
            menu
        })
}

/// Naslov grupe, kratak opis i kartica sa redovima
pub fn group(f: &Fluent, title: &str, description: &str, rows: Vec<AnyElement>) -> Div {
    let count = rows.len();
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(div().font_weight(FontWeight::BOLD).child(title.to_string()))
        .when(!description.is_empty(), |d| d.child(div().text_xs().text_color(f.text2).child(crate::text(description))))
        .child(card(f).mt(s(8.)).flex().flex_col().children(rows.into_iter().enumerate().map(|(i, r)| {
            div().when(i + 1 < count, |d| d.border_b_1().border_color(f.divider)).child(r)
        })))
}

/// Grupe jedna ispod druge, u sredini, sa skrolom
pub fn page(id: impl Into<ElementId>, scroll: &ScrollHandle, groups: Vec<Div>) -> Stateful<Div> {
    div().id(id).size_full().track_scroll(scroll).overflow_y_scroll().child(
        div().w_full().flex().justify_center().px(s(20.)).py(s(20.)).child(
            div().w_full().max_w(s(PAGE_WIDTH)).flex().flex_col().gap(s(22.)).children(groups),
        ),
    )
}

/// Red „naslov sitno, vrednost ispod“ (podaci o izlazu)
pub fn value_row(f: &Fluent, title: &str, value: &str) -> AnyElement {
    div()
        .min_h(s(ROW_HEIGHT))
        .px(s(12.))
        .py(s(7.))
        .flex()
        .flex_col()
        .justify_center()
        .child(div().text_xs().text_color(f.text2).child(crate::text(title)))
        .child(div().child(crate::text(value)))
        .into_any_element()
}

// ── Redovi vezani za podešavanja posla ───────────────────────────────────────

/// Naslov, opis i tooltip reda
pub struct Head<'a> {
    pub title: &'a str,
    pub hint: String,
    pub tip: String,
    pub enabled: bool,
}

pub fn head<'a>(title: &'a str, hint: impl Into<String>, tip: impl Into<String>) -> Head<'a> {
    Head { title, hint: hint.into(), tip: tip.into(), enabled: true }
}

impl Head<'_> {
    pub fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
}

/// Posao čije se vrednosti menjaju u redovima
pub struct Editor<'a> {
    pub f: &'a Fluent,
    pub session: &'a Entity<Session>,
    pub job: JobId,
    /// Posao se enkodira: vrednosti se vide, ali se ne menjaju
    pub locked: bool,
}

impl Editor<'_> {
    fn id(&self, title: &str) -> SharedString {
        format!("{}-{title}", self.job).into()
    }

    /// Izmena podešavanja posla u centru
    pub fn press(&self, change: impl Fn(&mut JobSettings) + 'static) -> Press {
        let session = self.session.downgrade();
        Rc::new(move |_, cx| {
            session.update(cx, |s, cx| s.edit(|js| change(js), cx)).ok();
        })
    }

    fn layout(&self, head: Head, changed: bool, reset: Option<(String, Press)>, value: AnyElement) -> AnyElement {
        let id = self.id(head.title);
        row(self.f)
            .id(id.clone())
            .when(!head.tip.is_empty(), |d| d.tip(crate::text(&head.tip)))
            .when(!head.enabled, |d| d.opacity(0.5))
            .child(row_title(self.f, head.title.to_string(), crate::text(&head.hint), changed))
            .child(reset_slot(SharedString::from(format!("{id}-reset")), reset.filter(|_| changed && !self.locked && head.enabled)))
            .child(div().flex_none().min_w(s(VALUE_WIDTH)).flex().justify_end().child(value))
            .into_any_element()
    }

    /// Izbor; izbor jednak predlogu = Auto
    pub fn choice(
        &self,
        head: Head,
        options: Vec<String>,
        auto: usize,
        current: Option<usize>,
        apply: impl Fn(&mut JobSettings, Option<usize>) + Clone + 'static,
    ) -> AnyElement {
        let shown = current.unwrap_or(auto);
        let reset = {
            let apply = apply.clone();
            (format!("Back to the suggestion ({})", options.get(auto).cloned().unwrap_or_default()), self.press(move |s| apply(s, None)))
        };
        let session = self.session.downgrade();
        let button = choice_button(
            SharedString::from(format!("{}-choice", self.id(head.title))),
            options,
            shown,
            self.locked || !head.enabled,
            move |ix, _, cx| {
                session.update(cx, |s, cx| s.edit(|js| apply(js, (ix != auto).then_some(ix)), cx)).ok();
            },
        );
        self.layout(head, shown != auto, Some(reset), button.into_any_element())
    }

    /// Broj; broj jednak predlogu = Auto
    #[allow(clippy::too_many_arguments)]
    pub fn number(
        &self,
        head: Head,
        range: (f64, f64, f64),
        auto: f64,
        current: Option<f64>,
        window: &mut Window,
        cx: &mut App,
        apply: impl Fn(&mut JobSettings, Option<f64>) + Clone + 'static,
    ) -> AnyElement {
        let shown = current.unwrap_or(auto);
        let reset = {
            let apply = apply.clone();
            (format!("Back to the suggestion ({})", number(auto)), self.press(move |s| apply(s, None)))
        };
        let session = self.session.downgrade();
        let on_change = Rc::new(move |text: &str, _: &mut Window, cx: &mut App| {
            let Ok(v) = text.parse::<f64>() else { return };
            session.update(cx, |s, cx| s.edit(|js| apply(js, (v != auto).then_some(v)), cx)).ok();
        });
        let input = field(format!("{}-field", self.id(head.title)).into(), &number(shown), Some(range), on_change, window, cx);
        let control = div().w(s(130.)).child(NumberInput::new(&input).disabled(self.locked || !head.enabled));
        self.layout(head, shown != auto, Some(reset), control.into_any_element())
    }

    /// Tekst preko celog reda (mali naslov iznad polja); jednak predlogu = Auto
    #[allow(clippy::too_many_arguments)]
    pub fn text(
        &self,
        title: &str,
        tip: &str,
        auto: String,
        current: Option<String>,
        suffix: Option<&str>,
        window: &mut Window,
        cx: &mut App,
        apply: impl Fn(&mut JobSettings, Option<String>) + Clone + 'static,
    ) -> AnyElement {
        let f = self.f;
        let id = self.id(title);
        let shown = current.unwrap_or_else(|| auto.clone());
        let changed = shown != auto;
        let reset_tip = if auto.is_empty() { "Back to the suggestion (empty)".to_string() } else { format!("Back to the suggestion: {auto}") };
        let reset = {
            let apply = apply.clone();
            self.press(move |s| apply(s, None))
        };
        let session = self.session.downgrade();
        let on_change = Rc::new(move |text: &str, _: &mut Window, cx: &mut App| {
            let value = (text != auto).then(|| text.to_string());
            session.update(cx, |s, cx| s.edit(|js| apply(js, value.clone()), cx)).ok();
        });
        let input = field(format!("{id}-field").into(), &shown, None, on_change, window, cx);
        row(f)
            .id(id.clone())
            .when(!tip.is_empty(), |d| d.tip(crate::text(tip)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .py(s(5.))
                    .flex()
                    .flex_col()
                    .child(div().text_xs().text_color(if changed { f.accent } else { f.text2 }).child(title.to_string()))
                    .child(Input::new(&input).appearance(false).px_0().text_base().disabled(self.locked)),
            )
            .when_some(suffix, |d, t| d.child(div().text_color(f.text2).child(t.to_string())))
            .child(if changed && !self.locked {
                reset_slot(SharedString::from(format!("{id}-reset")), Some((reset_tip, reset)))
            } else {
                div().flex_none().w(s(32.)).flex().justify_center().child(glyph(icon::EDIT).text_color(f.text2))
            })
            .into_any_element()
    }

    /// Red samo sa objašnjenjem
    pub fn info(&self, head: Head) -> AnyElement {
        self.layout(head, false, None, div().into_any_element())
    }
}

/// Red panela sa prigušenim tekstom
pub fn note_row(f: &Fluent, text: impl Into<SharedString>) -> AnyElement {
    row(f).child(div().text_color(f.text2).child(text.into())).into_any_element()
}
