//! Kartica Tracks (GTK: `tracks_page.rs`): tabela traka sa panelom izabrane trake ispod.
//! Tabela prikazuje ceo izlaz (šta se radi sa svakom trakom), panel menja izabranu.

use crate::fluent::{Fluent, glyph, glyph_sized, icon, s};
use crate::job::Job;
use crate::rows::{Editor, head, note_row, reset_slot, row, row_title};
use crate::widgets::{Tip as _, card};
use gpui_kit::component::{
    Disableable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    popover::Popover,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use recast_core::{
    catalog,
    encode::{plan, rules},
    media::{MediaInfo, probe::codec_display},
    queue::settings::{AudioCodec, Chapters, Container, Downmix, JobSettings, TrackEdit},
    report::{
        source::is_image_subtitle,
        tracks::{self, CHAPTERS_ROW, Kind, RowData, chapter_marks, chapters_label, chapters_summary},
    },
    settings,
    util::{format_bitrate, format_duration, format_size},
};
use std::rc::Rc;

/// Izbor trake (indeks toka ili `CHAPTERS_ROW`) živi u `Workspace`-u
pub type Select = Rc<dyn Fn(Option<u32>, &mut Window, &mut App)>;

/// Kolone: naslov, najmanja širina, da li se širi
const COLUMNS: [(&str, f32, bool); 9] = [
    ("Select", 56., false),
    ("Index", 50., true),
    ("Type", 70., true),
    ("Codec", 80., true),
    ("Language", 80., true),
    ("Title", 120., true),
    ("Action", 100., true),
    ("Default", 60., false),
    ("Forced", 60., false),
];

fn cell(ix: usize) -> Div {
    let (_, width, grow) = COLUMNS[ix];
    let d = div().h_full().flex().items_center().justify_center().overflow_hidden().px(px(2.));
    if grow {
        d.flex_grow(1.).flex_shrink(1.).flex_basis(s(width)).min_w(s(width))
    } else {
        d.flex_none().w(s(width))
    }
}

fn text_cell(ix: usize, f: &Fluent, text: &str) -> Div {
    cell(ix).child(if text.is_empty() {
        div().text_color(f.text3).child("—")
    } else {
        div().min_w_0().truncate().child(text.to_string())
    })
}

pub struct Tracks<'a> {
    pub e: Editor<'a>,
    pub job: &'a Job,
    pub info: &'a MediaInfo,
    pub selected: Option<u32>,
    pub select: Select,
    pub scroll: &'a ScrollHandle,
    pub panel_scroll: &'a ScrollHandle,
    pub to_video: Rc<dyn Fn(&mut Window, &mut App)>,
}

/// Uključi / isključi traku; isključena nije ni default ni forced. `row` je red tabele.
pub fn toggle_kept(s: &mut JobSettings, info: &MediaInfo, d: &RowData) {
    let on = !d.keep;
    if d.kind == Kind::Chapters {
        let minutes = match settings::get().create_chapters_minutes {
            0 => 10,
            n => n,
        };
        let mode = match (on, info.chapters > 0) {
            (false, _) => Chapters::Drop,
            (true, true) => Chapters::Copy,
            (true, false) => Chapters::Every(minutes),
        };
        set_chapters(s, info, mode);
    } else if d.kind != Kind::Video && d.blocked.is_none() {
        let auto = d.auto_keep;
        s.edit_track(d.index, |t| {
            t.keep = (on != auto).then_some(on);
            if !on {
                t.default = None;
                t.forced = None;
            }
        });
    }
}

fn set_chapters(s: &mut JobSettings, info: &MediaInfo, mode: Chapters) {
    s.chapters = (mode != rules::auto_chapters(info.chapters > 0)).then_some(mode);
}

/// Default / Forced su isključivi u svojoj vrsti
fn set_flag(s: &mut JobSettings, rows: &[RowData], d: &RowData, forced: bool) {
    let on = !(if forced { d.forced } else { d.default });
    let set = |t: &mut TrackEdit, v: bool| {
        if forced {
            t.forced = Some(v)
        } else {
            t.default = Some(v)
        }
    };
    s.edit_track(d.index, |t| set(t, on));
    if on {
        for o in rows.iter().filter(|o| o.kind == d.kind && o.index != d.index && if forced { o.forced } else { o.default }) {
            s.edit_track(o.index, |t| set(t, false));
        }
    }
}

impl Tracks<'_> {
    pub fn render(&self, window: &mut Window, cx: &mut App) -> AnyElement {
        let f = self.e.f;
        let settings = self.job.current_settings();
        let rows = tracks::rows(self.info, &settings);
        let edited = !settings.tracks.is_empty() || settings.chapters.is_some();
        let selected = self.selected.filter(|i| rows.iter().any(|r| r.index == *i));

        let header = div().h(s(36.)).flex_none().px(s(6.)).flex().border_b_1().border_color(f.stroke).children(
            COLUMNS.iter().enumerate().map(|(ix, (title, ..))| cell(ix).font_weight(FontWeight::BOLD).child(*title)),
        );
        let all: Rc<Vec<RowData>> = Rc::new(rows);
        let body = div()
            .id("tracks-rows")
            .flex_1()
            .min_h_0()
            .track_scroll(self.scroll)
            .overflow_y_scroll()
            .p(s(6.))
            .children((0..all.len()).map(|pos| self.table_row(&all, pos, selected)));
        let reset = Button::new("tracks-reset")
            .ghost()
            .label("Reset to Auto")
            .disabled(!edited || self.e.locked)
            .on_click({
                let press = self.e.press(|s| {
                    s.tracks.clear();
                    s.chapters = None;
                });
                move |_, window, cx| press(window, cx)
            });
        let table = card(f)
            .flex_1()
            .min_h(s(180.))
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .h(s(44.))
                    .pl(s(12.))
                    .pr(s(8.))
                    .flex()
                    .items_center()
                    .child(div().flex_1().font_weight(FontWeight::BOLD).child("Tracks"))
                    .child(reset),
            )
            .child(header)
            .child(body);
        div()
            .size_full()
            .px(s(20.))
            .pt(s(20.))
            .pb(s(16.))
            .flex()
            .flex_col()
            .gap(s(16.))
            .child(table)
            .when_some(selected, |d, index| d.children(self.panel(index, &settings, window, cx)))
            .into_any_element()
    }

    fn table_row(&self, all: &Rc<Vec<RowData>>, pos: usize, selected: Option<u32>) -> AnyElement {
        let f = self.e.f;
        let d = &all[pos];
        let is_selected = selected == Some(d.index);
        let kind = match d.kind {
            Kind::Video => "Video",
            Kind::Audio => "Audio",
            Kind::Subtitle => "Subtitle",
            Kind::Chapters => "Chapters",
        };
        let index = if d.index == CHAPTERS_ROW { String::new() } else { d.index.to_string() };
        let fixed = d.kind == Kind::Video || d.blocked.is_some() || self.e.locked;
        let session = self.e.session.downgrade();
        let info = self.job.info.clone();
        let rows = all.clone();
        let keep = Checkbox::new(("track-keep", pos)).checked(d.keep).disabled(fixed).on_click(move |_, _, cx| {
            let Some(info) = info.clone() else { return };
            session.update(cx, |s, cx| s.edit(|js| toggle_kept(js, &info, &rows[pos]), cx)).ok();
        });
        let flag = |forced: bool| {
            let applies = d.kind != Kind::Video && d.kind != Kind::Chapters && d.keep && (!forced || d.kind == Kind::Subtitle);
            let on = if forced { d.forced } else { d.default };
            let (rows, session) = (all.clone(), self.e.session.downgrade());
            cell(if forced { 8 } else { 7 }).when(applies, |c| {
                c.child(
                    div()
                        .id((if forced { "track-forced" } else { "track-default" }, pos))
                        .size(s(18.))
                        .rounded_full()
                        .border_1()
                        .border_color(if on { f.accent } else { f.text3 })
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(on, |d| d.bg(f.accent).child(div().size(s(8.)).rounded_full().bg(f.on_accent)))
                        .when(!self.e.locked, |d| {
                            d.cursor_pointer().on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                session.update(cx, |s, cx| s.edit(|js| set_flag(js, &rows, &rows[pos], forced), cx)).ok();
                            })
                        })
                        .tip(match (forced, on) {
                            (true, true) => "Forced — click to turn off",
                            (true, false) => "Make this the forced subtitle",
                            (false, true) => "Default — click to turn off",
                            (false, false) => "Make this the default track",
                        }),
                )
            })
        };
        let (select, picked) = (self.select.clone(), d.index);
        div()
            .id(("track-row", pos))
            .h(s(36.))
            .w_full()
            .flex()
            .rounded(px(6.))
            .cursor_pointer()
            .when(is_selected, |r| r.bg(f.accent.opacity(if f.dark { 0.22 } else { 0.15 })))
            .when(!is_selected, |r| r.hover(|st| st.bg(f.subtle_hover)))
            .on_click(move |_, window, cx| select((!is_selected).then_some(picked), window, cx))
            .child(cell(0).id(("track-keep-cell", pos)).tip_opt(d.blocked).child(keep))
            .child(
                div().flex_1().min_w_0().h_full().flex().when(!d.keep, |r| r.opacity(0.55)).children([
                    text_cell(1, f, &index),
                    text_cell(2, f, kind),
                    text_cell(3, f, &d.codec),
                    text_cell(4, f, &d.language),
                    text_cell(5, f, &d.title),
                    text_cell(6, f, &d.action).when(d.action_edited, |c| c.text_color(f.accent)),
                ]),
            )
            .child(flag(false))
            .child(flag(true))
            .into_any_element()
    }

    // ── Panel izabrane trake ─────────────────────────────────────────────────

    fn panel(&self, index: u32, st: &JobSettings, window: &mut Window, cx: &mut App) -> Option<Div> {
        let f = self.e.f;
        let r = plan::resolve(self.info, st)?;
        let edit = st.track(index);
        let und = |l: &Option<String>| l.clone().unwrap_or_else(|| "und".into());
        let not_kept = || note_row(f, "Not included — check it in the list to keep this track");
        let mut note = "";
        let (ch, title, rows) = if index == CHAPTERS_ROW {
            let title = match self.info.chapters {
                0 => "Chapters · none in the source".to_string(),
                n => format!("Chapters · {n} in the source"),
            };
            (icon::VIEW_ALL, title, self.chapter_rows(&r, cx))
        } else if r.video.stream.index == index {
            let v = &r.video.stream;
            let title = if settings::get().clear_video_track_name { "" } else { v.title.as_deref().unwrap_or("") };
            let to_video = self.to_video.clone();
            let open = row(f)
                .id("track-video-settings")
                .cursor_pointer()
                .hover(|st| st.bg(f.subtle_hover))
                .child(div().flex_1().child("Video Settings"))
                .child(glyph_sized(icon::CHEVRON_RIGHT, 12.).text_color(f.text2).mr(s(10.)))
                .on_click(move |_, window, cx| to_video(window, cx))
                .into_any_element();
            let rows = vec![self.language_row(index, &und(&v.language), &edit), self.title_row(index, title.into(), &edit, window, cx), open];
            (icon::VIDEO, format!("Video · {} · {}×{}", v.codec_label(), v.width, v.height), rows)
        } else if let Some(a) = r.audio.iter().find(|a| a.stream.index == index) {
            let mut name = vec![format!("{} {}", a.stream.codec_label(), a.stream.channels_label())];
            name.extend(a.stream.bit_rate.map(format_bitrate));
            if a.keep && rules::is_atmos(&a.stream) && a.codec != AudioCodec::Copy {
                note = "Atmos objects lost — 7.1 bed only";
            }
            let rows = if a.keep {
                let mut rows = self.conversion_rows(a, &edit, st.container.unwrap_or_default(), window, cx);
                rows.push(self.language_row(index, &und(&a.stream.language), &edit));
                // Predlog naslova prati konverziju („Opus 7.1 · 512 kb/s“, kopija → izvor)
                rows.push(self.title_row(index, a.auto_title().unwrap_or_default(), &edit, window, cx));
                rows
            } else {
                vec![not_kept()]
            };
            (icon::AUDIO, format!("Audio · {}", name.join(" · ")), rows)
        } else {
            let t = r.subtitles.iter().find(|t| t.stream.index == index)?;
            let kind = if is_image_subtitle(&t.stream.codec) { "image, copied as is" } else { "text" };
            let rows = if t.keep {
                vec![
                    self.language_row(index, &und(&t.stream.language), &edit),
                    self.title_row(index, t.stream.title.clone().unwrap_or_default(), &edit, window, cx),
                ]
            } else {
                vec![not_kept()]
            };
            (icon::SUBTITLE, format!("Subtitle · {} · {kind}", codec_display(&t.stream.codec)), rows)
        };
        let count = rows.len();
        Some(
            div()
                .flex_none()
                .flex()
                .flex_col()
                .child(
                    div()
                        .mx(s(12.))
                        .mb(s(8.))
                        .flex()
                        .items_center()
                        .gap(s(8.))
                        .child(glyph(ch).text_color(f.accent))
                        .child(div().min_w_0().truncate().font_weight(FontWeight::BOLD).child(title))
                        .when(!note.is_empty(), |d| {
                            d.child(glyph_sized(icon::INFO, 13.).text_color(f.text2)).child(div().text_xs().text_color(f.text2).child(note))
                        }),
                )
                .child(
                    card(f).overflow_hidden().child(
                        div().id("track-panel").max_h(s(340.)).track_scroll(self.panel_scroll).overflow_y_scroll().children(
                            rows.into_iter().enumerate().map(|(i, r)| {
                                div().when(i + 1 < count, |d| d.border_b_1().border_color(f.divider)).child(r)
                            }),
                        ),
                    ),
                ),
        )
    }

    /// Meni: trenutni jezik, jezik izvora, pa lista iz Settings › Languages
    fn language_row(&self, index: u32, source: &str, edit: &TrackEdit) -> AnyElement {
        let source = catalog::normalize_language(source).unwrap_or_else(|| source.to_string());
        let current = edit
            .language
            .as_deref()
            .map(|c| catalog::normalize_language(c).unwrap_or_else(|| c.to_string()))
            .unwrap_or_else(|| source.clone());
        let mut ids: Vec<String> = Vec::new();
        for id in [current.clone(), source.clone()].into_iter().chain(settings::get().languages).chain(["und".to_string()]) {
            if !ids.iter().any(|u| u.eq_ignore_ascii_case(&id)) {
                ids.push(id);
            }
        }
        let auto = ids.iter().position(|i| i.eq_ignore_ascii_case(&source)).unwrap_or(0);
        let labels = ids.iter().map(|id| if id == "und" { "Undetermined — und".into() } else { catalog::language_label(id) }).collect();
        // `current` je uvek prvi; ako nije menjan, on je i predlog (auto = 0)
        self.e.choice(head("Language", "", ""), labels, auto, (auto != 0).then_some(0), move |s, v| {
            // U fajl ide ISO 639-2/B kod
            let code = v.map(|v| if ids[v] == "und" { "und".to_string() } else { catalog::legacy_code(&ids[v]) });
            s.edit_track(index, |t| t.language = code);
        })
    }

    fn title_row(&self, index: u32, auto: String, edit: &TrackEdit, window: &mut Window, cx: &mut App) -> AnyElement {
        // Naslov polja nosi indeks: polje svake trake je svoje
        let e = &self.e;
        div()
            .id(("track-title", index as usize))
            .child(e.text("Title", "", auto, edit.title.clone(), None, window, cx, move |s, v| {
                s.edit_track(index, |t| t.title = v);
            }))
            .into_any_element()
    }

    /// Conversion (Copy / Opus / FLAC sa procenom veličine), Bitrate (Opus), Channels
    fn conversion_rows(&self, a: &plan::ResolvedAudio, edit: &TrackEdit, container: Container, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
        let index = a.stream.index;
        // Predlog kakav će stvarno biti (MP4: TrueHD → Opus)
        let auto_codec = rules::container_codec(rules::default_codec(&a.stream), &a.stream, container);
        let mut summary = vec![a.action_label()];
        if let Some(d) = self.info.duration {
            let bytes = |bits: f64| format_size((bits / 8. * d) as u64);
            let size = match a.codec {
                AudioCodec::Opus => Some(bytes(a.bitrate as f64 * 1000.)),
                _ => a.stream.bit_rate.map(|b| bytes(b as f64)),
            };
            summary.extend(size.map(|s| format!("≈ {s}")));
            if a.codec != AudioCodec::Copy {
                summary.extend(a.stream.bit_rate.map(|b| format!("original ≈ {}", bytes(b as f64))));
            }
        }
        let codecs = [AudioCodec::Copy, AudioCodec::Opus, AudioCodec::Flac];
        let pos = move |c: AudioCodec| codecs.iter().position(|x| *x == c).unwrap_or(0);
        let labels = [
            if container == Container::Mp4 && !rules::mp4_can_copy(&a.stream) { "Copy original (not in MP4 — converted)" } else { "Copy original" },
            if recast_core::system::opus() { "Opus" } else { "Opus (not available — copied)" },
            "FLAC (lossless)",
        ];
        let mut rows = vec![self.e.choice(
            head("Conversion", summary.join(" · "), ""),
            labels.iter().map(|l| l.to_string()).collect(),
            pos(auto_codec),
            edit.codec.map(pos),
            move |s, v| s.edit_track(index, |t| t.codec = v.map(|v| codecs[v])),
        )];
        if a.codec == AudioCodec::Opus {
            rows.push(
                div()
                    .id(("track-bitrate", index as usize))
                    .child(self.e.number(
                        head("Bitrate", "kb/s", ""),
                        (32., 512., 16.),
                        rules::opus_bitrate(a.out_channels()) as f64,
                        edit.bitrate.map(f64::from),
                        window,
                        cx,
                        move |s, v| s.edit_track(index, |t| t.bitrate = v.map(|v| v as u32)),
                    ))
                    .into_any_element(),
            );
        }
        if a.codec != AudioCodec::Copy || edit.downmix.is_some() {
            let mixes = [Downmix::Keep, Downmix::Surround51, Downmix::Stereo];
            rows.push(self.e.choice(
                head("Channels", "", ""),
                ["Keep", "Downmix to 5.1", "Downmix to 2.0"].iter().map(|l| l.to_string()).collect(),
                0,
                edit.downmix.map(|m| mixes.iter().position(|x| *x == m).unwrap_or(0)),
                move |s, v| s.edit_track(index, |t| t.downmix = v.map(|v| mixes[v])),
            ));
        }
        let layout = a.stream.layout.as_deref().unwrap_or("");
        let odd = (a.stream.channels == Some(6) && layout != "5.1") || (a.stream.channels == Some(8) && layout != "7.1");
        if a.codec == AudioCodec::Opus && a.downmix == Downmix::Keep && odd {
            rows.push(note_row(self.e.f, format!("{layout} is remapped to the standard layout for Opus — automatic")));
        }
        rows
    }

    /// Izbor poglavlja, sažetak sa spiskom i vremenska traka
    fn chapter_rows(&self, r: &plan::Resolved, cx: &mut App) -> Vec<AnyElement> {
        let _ = cx;
        let f = self.e.f;
        let has = self.info.chapters > 0;
        let mut choices: Vec<(Chapters, String)> = Vec::new();
        if has {
            choices.push((Chapters::Copy, "Copy from the source".into()));
        }
        choices.extend(settings::CHAPTER_INTERVALS.iter().filter(|n| **n > 0).map(|&n| (Chapters::Every(n), format!("Create every {n} minutes"))));
        choices.push((Chapters::Drop, "None".into()));
        let pos = |c: Chapters| choices.iter().position(|(x, _)| *x == c).unwrap_or(0);
        let (auto, current) = (pos(r.auto_chapters), pos(r.chapters));
        let modes: Vec<Chapters> = choices.iter().map(|(c, _)| *c).collect();
        let mut rows = vec![self.e.choice(
            head(
                "Chapters",
                if has {
                    "Created chapters replace the ones from the source"
                } else {
                    "The source has no chapters — created ones (Chapter 01, 02…) help skipping in players"
                },
                "",
            ),
            choices.into_iter().map(|(_, l)| l).collect(),
            auto,
            (current != auto).then_some(current),
            move |s, v| s.chapters = v.map(|v| modes[v]),
        )];
        let marks = chapter_marks(self.info, r.chapters);
        if marks.is_empty() {
            rows.push(note_row(
                f,
                if r.chapters == Chapters::Drop { "No chapters in the output" } else { "The video is too short for chapters at this interval" },
            ));
            return rows;
        }
        let duration = self.info.duration.unwrap_or(0.);
        let marks = Rc::new(marks);
        rows.push(
            row(f)
                .child(row_title(f, format!("{} in the output", chapters_label(marks.len())), chapters_summary(&marks, duration, r.chapters), false))
                .child(reset_slot("chapters-none", None))
                .child(chapter_list(marks.clone(), duration))
                .into_any_element(),
        );
        rows.push(timeline(f, marks, duration));
        rows
    }
}

/// „List ▾“: sva poglavlja sa vremenima
fn chapter_list(marks: Rc<Vec<(f64, String)>>, duration: f64) -> Popover {
    Popover::new("chapters-list")
        .anchor(Anchor::TopRight)
        .p_0()
        .trigger(
            Button::new("trigger").tooltip("All chapters with their times").child(
                div().flex().items_center().gap(s(8.)).text_base().child("List").child(glyph_sized(icon::CHEVRON_DOWN, 10.)),
            ),
        )
        .content(move |_, _, cx| {
            let f = crate::fluent::fluent(cx).clone();
            div().id("chapters-popover").w(s(380.)).max_h(s(420.)).overflow_y_scroll().children(marks.iter().enumerate().map(|(i, (start, title))| {
                let end = marks.get(i + 1).map_or(duration, |m| m.0);
                div()
                    .px(s(12.))
                    .py(s(8.))
                    .flex()
                    .gap(s(12.))
                    .when(i > 0, |d| d.border_t_1().border_color(f.divider))
                    .child(div().flex_1().min_w_0().truncate().child(title.clone()))
                    .child(div().flex_none().text_color(f.text2).child(format!("{} – {}", format_duration(*start), format_duration(end))))
            }))
        })
}

/// Linija trajanja sa crticom na početku svakog poglavlja; tooltip = to poglavlje
fn timeline(f: &Fluent, marks: Rc<Vec<(f64, String)>>, duration: f64) -> AnyElement {
    let share = move |t: f64| if duration > 0. { (t / duration).clamp(0., 1.) as f32 } else { 0. };
    div()
        .px(s(14.))
        .py(s(10.))
        .child(
            div()
                .relative()
                .h(s(22.))
                .w_full()
                .child(div().absolute().left_0().right_0().top(s(9.5)).h(px(3.)).rounded_full().bg(f.text1.opacity(0.25)))
                .children(marks.iter().enumerate().map(|(i, (start, title))| {
                    let end = marks.get(i + 1).map_or(duration, |m| m.0);
                    div()
                        .id(("chapter-mark", i))
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(relative(share(*start)))
                        .w(relative((share(end) - share(*start)).max(0.002)))
                        .tip(format!("{title} · {} – {}", format_duration(*start), format_duration(end)))
                        .child(div().absolute().left_0().top(px(2.)).bottom(px(2.)).w(px(2.)).bg(f.accent))
                })),
        )
        .into_any_element()
}
