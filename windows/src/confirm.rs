//! Confirmation dialog with Windows-style keyboard handling.
//!
//! The stock alert dialog runs OK on Enter whatever button looks selected.
//! Here the buttons have one selection, shown with the Windows focus ring:
//! Left/Right/Tab move it, Enter/Space press the selected button, Esc cancels.

use crate::fluent::fluent;
use gpui_kit::component::{
    WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

actions!(confirm_dialog, [PrevButton, NextButton, PressButton]);

const CONTEXT: &str = "ConfirmButtons";

pub fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("left", PrevButton, ctx),
        KeyBinding::new("shift-tab", PrevButton, ctx),
        KeyBinding::new("right", NextButton, ctx),
        KeyBinding::new("tab", NextButton, ctx),
        KeyBinding::new("enter", PressButton, ctx),
        KeyBinding::new("space", PressButton, ctx),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Default {
    /// Safe choice for destructive actions.
    Cancel,
    Ok,
}

pub struct Confirm {
    pub title: SharedString,
    pub description: SharedString,
    pub ok_text: SharedString,
    pub danger: bool,
    pub default: Default,
}

const CANCEL: usize = 0;
const OK: usize = 1;

pub fn open(
    window: &mut Window,
    cx: &mut App,
    spec: Confirm,
    on_ok: impl Fn(&mut Window, &mut App) + 'static,
) {
    let Confirm { title, description, ok_text, danger, default } = spec;
    let selected = Rc::new(Cell::new(if default == Default::Ok { OK } else { CANCEL }));
    let focus = cx.focus_handle();
    let focused = Rc::new(Cell::new(false));
    let on_ok: Rc<dyn Fn(&mut Window, &mut App)> = Rc::new(on_ok);

    // Close the dialog first, then run the action (it may open another dialog).
    let press: Rc<dyn Fn(usize, &mut Window, &mut App)> = {
        let on_ok = on_ok.clone();
        Rc::new(move |button, window, cx| {
            window.close_dialog(cx);
            if button == OK {
                on_ok(window, cx);
            }
        })
    };

    window.open_alert_dialog(cx, move |alert, window, cx| {
        // Take keyboard focus once the dialog is on screen.
        if !focused.replace(true) {
            let focus = focus.clone();
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        let f = fluent(cx).clone();
        let sel = selected.get();

        let ring = |ix: usize, button: Button| {
            div()
                .p(px(2.))
                .rounded(px(6.))
                .border_2()
                .border_color(if sel == ix { f.text1 } else { transparent_black() })
                .child(button)
        };
        let (s1, s2, s3) = (selected.clone(), selected.clone(), selected.clone());
        let (p1, p2, p3) = (press.clone(), press.clone(), press.clone());

        let footer = div()
            .track_focus(&focus)
            .key_context(CONTEXT)
            .on_action(move |_: &PrevButton, window, _| {
                s1.set(CANCEL);
                window.refresh();
            })
            .on_action(move |_: &NextButton, window, _| {
                s2.set(OK);
                window.refresh();
            })
            .on_action(move |_: &PressButton, window, cx| p1(s3.get(), window, cx))
            .w_full()
            .flex()
            .justify_end()
            .gap_2()
            .child(ring(
                CANCEL,
                Button::new("confirm-cancel")
                    .label("Cancel")
                    .min_w(px(96.))
                    .on_click(move |_, window, cx| p2(CANCEL, window, cx)),
            ))
            .child(ring(
                OK,
                Button::new("confirm-ok")
                    .label(ok_text.clone())
                    .min_w(px(96.))
                    .with_variant(if danger {
                        ButtonVariant::Danger
                    } else {
                        ButtonVariant::Primary
                    })
                    .on_click(move |_, window, cx| p3(OK, window, cx)),
            ));

        // Enter that reaches the dialog itself (focus outside the buttons)
        // still follows the selection.
        let (sel_ok, on_ok) = (selected.clone(), on_ok.clone());
        alert
            .title(title.clone())
            .description(description.clone())
            // The theme background is clear over Mica; dialogs stay solid.
            .bg(f.card)
            .footer(footer)
            .on_ok(move |_, window, cx| {
                if sel_ok.get() == OK {
                    on_ok(window, cx);
                }
                true
            })
    });
}

/// Dijalog sa tri dugmeta (Cancel / srednje / glavno); Esc = Cancel, Enter = glavno
pub fn open_three(
    window: &mut Window,
    cx: &mut App,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    middle: (&'static str, bool),
    main: &'static str,
    on_pick: impl Fn(bool, &mut Window, &mut App) + 'static,
) {
    let (title, description): (SharedString, SharedString) = (title.into(), description.into());
    let on_pick = Rc::new(on_pick);
    let focus = cx.focus_handle();
    let focused = Rc::new(Cell::new(false));
    window.open_dialog(cx, move |dialog, window, cx| {
        if !focused.replace(true) {
            let focus = focus.clone();
            window.defer(cx, move |window, cx| focus.focus(window, cx));
        }
        let f = fluent(cx).clone();
        let (enter, second, first) = (on_pick.clone(), on_pick.clone(), on_pick.clone());
        dialog.bg(f.card).title(title.clone()).w(px(460.)).child(div().text_color(f.text2).child(description.clone())).footer(
            div()
                .track_focus(&focus)
                .key_context(CONTEXT)
                .on_action(move |_: &PressButton, window, cx| {
                    window.close_dialog(cx);
                    enter(true, window, cx);
                })
                .w_full()
                .flex()
                .justify_end()
                .gap_2()
                .child(Button::new("three-cancel").label("Cancel").min_w(px(120.)).on_click(|_, window, cx| window.close_dialog(cx)))
                .child(
                    Button::new("three-middle")
                        .label(middle.0)
                        .min_w(px(120.))
                        .when(middle.1, |b| b.with_variant(ButtonVariant::Danger))
                        .on_click(move |_, window, cx| {
                            window.close_dialog(cx);
                            second(false, window, cx);
                        }),
                )
                .child(Button::new("three-main").label(main).min_w(px(120.)).primary().on_click(move |_, window, cx| {
                    window.close_dialog(cx);
                    first(true, window, cx);
                })),
        )
    });
}
