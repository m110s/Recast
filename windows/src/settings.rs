//! Settings (Ctrl+,; GTK: window/dialogs.rs + window/prefs_lists.rs): strana prozora sa
//! navigacijom i pretragom. Svaka izmena se odmah snima (recast_core::settings) i odmah
//! važi za predloge (Auto) svih poslova — `Session::rules_changed`.

use crate::fluent::{Fluent, fluent, glyph, icon, s};
use crate::prefs::{self, CatalogKind};
use crate::session::Session;
use crate::settings_ui::{
    AddRow, Card, ItemList, ListChange, NavItem, Pager, Picture, Section, Subpage, add_button, add_page, button, choice, pictures,
    stepper, switch,
};
use crate::widgets::text_input;
use crate::{AppView, about, shortcuts};
use gpui_kit::component::{
    Disableable as _, WindowExt as _,
    input::{InputEvent, InputState},
    radio::Radio,
};
use gpui_kit::*;
use recast_core::encode::EncoderKind;
use recast_core::player::Player;
use recast_core::settings::{self as store, CHAPTER_INTERVALS, ColorScheme, EncodePriority, Settings, VMAF_RANGE};
use recast_core::system::Severity;
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Page {
    General,
    Appearance,
    Encoding,
    Quality,
    Output,
    Tracks,
    Languages,
    System,
    Shortcuts,
    About,
}

/// Navigacija, redom kao `NAV`
const PAGES: [Page; 10] = [
    Page::General,
    Page::Appearance,
    Page::Encoding,
    Page::Quality,
    Page::Output,
    Page::Tracks,
    Page::Languages,
    Page::System,
    Page::Shortcuts,
    Page::About,
];
const NAV: &[NavItem] = &[
    NavItem { icon: icon::SETTINGS, label: "General", separated: false },
    NavItem { icon: icon::COLOR, label: "Appearance", separated: false },
    NavItem { icon: icon::VIDEO, label: "Encoding", separated: false },
    NavItem { icon: icon::SPEED_HIGH, label: "Quality", separated: false },
    NavItem { icon: icon::SAVE, label: "Output", separated: false },
    NavItem { icon: icon::MULTI_SELECT, label: "Tracks", separated: false },
    NavItem { icon: icon::GLOBE, label: "Languages", separated: false },
    NavItem { icon: icon::HEALTH, label: "System check", separated: true },
    NavItem { icon: icon::KEYBOARD, label: "Keyboard shortcuts", separated: false },
    NavItem { icon: icon::INFO, label: "About", separated: false },
];

const THEMES: [(ColorScheme, Picture, &str); 3] = [
    (ColorScheme::Auto, Picture::System, "System"),
    (ColorScheme::Light, Picture::Light, "Light"),
    (ColorScheme::Dark, Picture::Dark, "Dark"),
];

const NAME_FIELDS: &str = "{title} name · {year} · {episode} S01E01 · {res} 2160p · {hdr} HDR / DV.HDR · {codec} AV1 / x265 · {audio} default track, e.g. Opus.7.1 · {tag} · {name} source name · {n} number. An empty field drops the separator before it.";

/// Polja za tekst: potvrđuju se sa Enter, izlaskom iz polja ili zatvaranjem strane
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Pattern,
    Tag,
    SvtExtra,
    X265Extra,
}

const FIELDS: [Field; 4] = [Field::Pattern, Field::Tag, Field::SvtExtra, Field::X265Extra];

impl Field {
    fn saved(self, s: &Settings) -> &str {
        match self {
            Field::Pattern => &s.output_name_pattern,
            Field::Tag => &s.output_name_tag,
            Field::SvtExtra => &s.svt_av1_extra,
            Field::X265Extra => &s.x265_extra,
        }
    }

    fn save(self, s: &mut Settings, value: String) {
        match self {
            Field::Pattern => s.output_name_pattern = value,
            Field::Tag => s.output_name_tag = value,
            Field::SvtExtra => s.svt_av1_extra = value,
            Field::X265Extra => s.x265_extra = value,
        }
    }

    fn clean(self, typed: &str) -> String {
        match self {
            Field::Pattern => store::sanitize_name_pattern(typed),
            Field::Tag => store::sanitize_name_tag(typed),
            Field::SvtExtra | Field::X265Extra => store::clean_params(typed),
        }
    }

    fn default(self) -> &'static str {
        match self {
            Field::Pattern => store::DEFAULT_OUTPUT_NAME_PATTERN,
            Field::Tag => store::DEFAULT_OUTPUT_NAME_TAG,
            Field::SvtExtra => "",
            Field::X265Extra => store::DEFAULT_X265_EXTRA,
        }
    }

    fn reset_id(self) -> &'static str {
        ["reset-pattern", "reset-tag", "reset-svt-extra", "reset-x265-extra"][self as usize]
    }
}

/// Broj sa − i +
struct Number {
    id: &'static str,
    title: &'static str,
    hint: &'static str,
    max: u8,
    step: u8,
    get: fn(&mut Settings) -> &mut u8,
}

const HDR_HINT: &str = "HDR10, HLG and Dolby Vision at any resolution";

macro_rules! tiers {
    ($prefix:literal, $max:literal, $step:literal, $tiers:ident, $hdr:ident) => {
        [
            Number { id: concat!($prefix, "-sd"), title: "SD", hint: "Up to 720p", max: $max, step: $step, get: |s| &mut s.$tiers.sd },
            Number { id: concat!($prefix, "-hd"), title: "HD (1080p)", hint: "Up to 1200 lines", max: $max, step: $step, get: |s| &mut s.$tiers.hd },
            Number { id: concat!($prefix, "-uhd"), title: "4K (2160p)", hint: "Above 1200 lines", max: $max, step: $step, get: |s| &mut s.$tiers.uhd },
            Number { id: concat!($prefix, "-hdr"), title: "HDR", hint: HDR_HINT, max: $max, step: $step, get: |s| &mut s.$hdr },
        ]
    };
}

const SVT_CRF: [Number; 4] = tiers!("svt", 63, 1, svt_av1_crf, svt_av1_hdr_crf);
const X265_CRF: [Number; 4] = tiers!("x265", 51, 1, x265_crf, x265_hdr_crf);
const GPU_QP: [Number; 4] = tiers!("gpu", 255, 5, vaapi_qp, vaapi_hdr_qp);
const VARIANCE: [Number; 2] = [
    Number {
        id: "vb-strength",
        title: "Strength",
        hint: "1 smooth / animation · 2 most films · 3 high-contrast mix (horror, thrillers) · 4 extreme",
        max: 4,
        step: 1,
        get: |s| &mut s.variance_boost_strength,
    },
    Number {
        id: "vb-octile",
        title: "Octile",
        hint: "How much of a block must be low-contrast to boost it · lower = more blocks, bigger file · 4–7 recommended",
        max: 8,
        step: 1,
        get: |s| &mut s.variance_octile,
    },
];

/// “Add language”: pretraga kroz ceo katalog
struct Adding {
    kind: CatalogKind,
    search: Entity<InputState>,
    /// U listi kad je strana otvorena
    active: Vec<String>,
    candidates: Vec<String>,
    /// Gde je bila strana sa listom
    offset: Point<Pixels>,
    _subscription: Subscription,
}

pub struct SettingsView {
    app: WeakEntity<AppView>,
    session: Entity<Session>,
    pager: Pager,
    adding: Option<Adding>,
    fields: Vec<Entity<InputState>>,
    /// Instalirani plejeri (traženje po disku samo pri otvaranju)
    players: Vec<(Player, SharedString)>,
    /// Posle Add: skrol do nove stavke
    added: Option<CatalogKind>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    fn new(app: WeakEntity<AppView>, session: Entity<Session>, page: usize, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let cfg = store::get();
        let (pager, search) = Pager::new(page, window, cx);
        let mut subscriptions = vec![search, cx.observe(&session, |_, _, cx| cx.notify())];
        let fields = FIELDS
            .iter()
            .map(|&field| {
                let input = cx.new(|cx| InputState::new(window, cx).default_value(field.saved(&cfg).to_string()));
                subscriptions.push(cx.subscribe_in(&input, window, move |this, _, e: &InputEvent, window, cx| match e {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } | InputEvent::Blur => this.apply_field(field, window, cx),
                    _ => {}
                }));
                input
            })
            .collect();
        let players = Player::available().into_iter().map(|p| (p, p.label().into())).collect();
        Self { app, session, pager, adding: None, fields, players, added: None, _subscriptions: subscriptions }
    }

    fn show(&mut self, page: usize, window: &mut Window, cx: &mut Context<Self>) {
        let same = page == self.pager.page;
        self.pager.show(page, window, cx);
        if let Some(adding) = self.adding.take().filter(|_| same) {
            self.pager.scroll.set_offset(adding.offset);
        }
        cx.notify();
    }

    /// Esc: `true` kad je samo izašao iz pretrage ili strane Add
    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        cx.notify();
        if self.pager.clear_search(window, cx) {
            return true;
        }
        let adding = self.adding.is_some();
        if adding {
            self.show(self.pager.page, window, cx);
        }
        adding
    }

    /// Strana se zatvara: tekst koji je otkucan a nije potvrđen
    fn flush(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for field in FIELDS {
            self.apply_field(field, window, cx);
        }
    }

    // ── Snimanje ─────────────────────────────────────────────────────────────

    fn set(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        store::update(change);
        self.session.update(cx, |session, cx| session.rules_changed(cx));
        cx.notify();
    }

    fn set_theme(&mut self, scheme: ColorScheme, window: &mut Window, cx: &mut Context<Self>) {
        store::update(|s| s.color_scheme = scheme);
        self.app.update(cx, |app, cx| app.apply_theme(window, cx)).ok();
        cx.notify();
    }

    fn put(&mut self, field: Field, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let value = field.clean(value);
        self.fields[field as usize].update(cx, |input, cx| {
            if input.value() != value {
                input.set_value(value.clone(), window, cx);
            }
        });
        if field.saved(&store::get()) != value {
            self.set(|s| field.save(s, value), cx);
        }
        cx.notify();
    }

    fn apply_field(&mut self, field: Field, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.fields[field as usize].read(cx).value().to_string();
        self.put(field, &typed, window, cx);
    }

    fn change_list(&mut self, kind: CatalogKind, change: impl FnOnce(&mut Vec<String>) -> bool, cx: &mut Context<Self>) {
        let mut ids = kind.configured_ids();
        if change(&mut ids) {
            kind.save_ids(&ids);
            self.set(|_| {}, cx);
        }
    }

    fn pick_folder(&mut self, start: Option<PathBuf>, on_pick: fn(&mut Settings, PathBuf), window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let picked = cx.background_spawn(async move { pick_folder(start) }).await;
            if let Some(path) = picked {
                this.update(cx, |this, cx| this.set(|s| on_pick(s, path), cx)).ok();
            }
        })
        .detach();
    }

    // ── Dodavanje u listu ────────────────────────────────────────────────────

    fn open_add(&mut self, kind: CatalogKind, window: &mut Window, cx: &mut Context<Self>) {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search languages"));
        let subscription = cx.subscribe_in(&search, window, |this, _, e: &InputEvent, window, cx| match e {
            InputEvent::Change => cx.notify(),
            // Enter = prvi rezultat
            InputEvent::PressEnter { .. } => this.add_result(0, window, cx),
            _ => {}
        });
        self.pager.clear_search(window, cx);
        let active = kind.configured_ids();
        let candidates = kind.add_candidates(&active);
        let offset = self.pager.scroll.offset();
        self.pager.scroll.set_offset(point(px(0.), px(0.)));
        let focus = search.clone();
        window.defer(cx, move |window, cx| focus.update(cx, |input, cx| input.focus(window, cx)));
        self.adding = Some(Adding { kind, search, active, candidates, offset, _subscription: subscription });
        cx.notify();
    }

    /// Proizvoljan BCP 47 tag (ako je otkucan), pa katalog
    fn results(adding: &Adding, cx: &App) -> (Option<String>, Vec<String>) {
        let query = adding.search.read(cx).value().to_string();
        (adding.kind.custom_tag(&query, &adding.active), adding.kind.filter(&adding.candidates, &query))
    }

    fn add_result(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(adding) = &self.adding else { return };
        let kind = adding.kind;
        let (custom, found) = Self::results(adding, cx);
        let Some(id) = custom.into_iter().chain(found).nth(ix) else { return };
        self.show(self.pager.page, window, cx);
        self.added = Some(kind);
        self.change_list(kind, |ids| prefs::add_item(ids, &id), cx);
    }

    fn add_subpage(&self, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Option<Subpage> {
        let adding = self.adding.as_ref()?;
        let kind = adding.kind;
        let (custom, found) = Self::results(adding, cx);
        let custom = custom.map(|tag| AddRow {
            title: format!("Use custom tag “{tag}”").into(),
            detail: recast_core::catalog::language_name(&tag).into(),
            custom: true,
        });
        let rows = custom
            .into_iter()
            .chain(found.into_iter().map(|id| AddRow { title: kind.row_title(&id).into(), detail: id.into(), custom: false }))
            .collect();
        let this = cx.entity().downgrade();
        let body = add_page(&adding.search, rows, kind.no_results_text(), f, window, cx, move |ix, window, cx| {
            this.update(cx, |this, cx| this.add_result(ix, window, cx)).ok();
        });
        Some(Subpage { title: "Add language".into(), body })
    }

    // ── Kontrole ─────────────────────────────────────────────────────────────

    fn switch(&self, id: &'static str, on: bool, f: &Fluent, cx: &mut Context<Self>, apply: fn(&mut Settings, bool)) -> Div {
        switch(id, on, true, f, cx.listener(move |this, on: &bool, _, cx| {
            let on = *on;
            this.set(|s| apply(s, on), cx)
        }))
    }

    #[allow(clippy::too_many_arguments)]
    fn choice(
        &self,
        id: &'static str,
        labels: Vec<SharedString>,
        current: usize,
        f: &Fluent,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Settings, usize) + 'static,
    ) -> AnyElement {
        let this = cx.entity().downgrade();
        choice(id, labels, Some(current), "", true, f, window, cx, move |ix, _, cx| {
            this.update(cx, |this, cx| this.set(|s| apply(s, ix), cx)).ok();
        })
    }

    fn folder_button(
        &self,
        id: &'static str,
        path: Option<PathBuf>,
        enabled: bool,
        cx: &mut Context<Self>,
        apply: fn(&mut Settings, PathBuf),
    ) -> impl IntoElement + use<> {
        button(id, "Change…")
            .disabled(!enabled)
            .on_click(cx.listener(move |this, _, window, cx| this.pick_folder(path.clone(), apply, window, cx)))
    }

    /// Red sa brojem; opis kaže i podrazumevanu vrednost
    fn number(&self, n: &'static Number, enabled: bool, cx: &mut Context<Self>) -> Card {
        let value = *(n.get)(&mut store::get());
        let default = *(n.get)(&mut Settings::default());
        let this = cx.entity().downgrade();
        let control = stepper(n.id, value.to_string(), (enabled && value > 1, enabled && value < n.max), move |up, _, cx| {
            let next = if up { value.saturating_add(n.step).min(n.max) } else { value.saturating_sub(n.step).max(1) };
            this.update(cx, |this, cx| this.set(|s| *(n.get)(s) = next, cx)).ok();
        });
        Card::plain(n.title).about(format!("{} · default {default}", n.hint)).enabled(enabled).control(control)
    }

    /// Polje za tekst sa Reset
    fn text(&self, field: Field, width: f32, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let input = &self.fields[field as usize];
        let is_default = field.clean(&input.read(cx).value()) == field.default();
        div().flex().items_center().gap(s(8.)).child(div().w(s(width)).child(text_input(input, f, window, cx))).child(
            button(field.reset_id(), "Reset")
                .disabled(is_default)
                .on_click(cx.listener(move |this, _, window, cx| this.put(field, field.default(), window, cx))),
        )
    }
}

/// Dijalog za izbor foldera (blokira — van UI niti)
pub fn pick_folder(start: Option<PathBuf>) -> Option<PathBuf> {
    let mut dialog = rfd::FileDialog::new().set_title("Choose Folder");
    if let Some(dir) = start.filter(|p| p.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder()
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let f = fluent(cx).clone();
        let cfg = store::get();
        let subpage = self.add_subpage(&f, window, cx);
        let pager = self.pager.clone();
        let page = pager.render(
            NAV,
            subpage,
            None,
            &f,
            window,
            cx,
            |ix, window, cx| match PAGES[ix] {
                Page::General => self.general_page(&cfg, &f, window, cx),
                Page::Appearance => self.appearance_page(&cfg, &f, cx),
                Page::Encoding => self.encoding_page(&cfg, &f, window, cx),
                Page::Quality => self.quality_page(&cfg, cx),
                Page::Output => self.output_page(&cfg, &f, window, cx),
                Page::Tracks => self.tracks_page(&cfg, &f, window, cx),
                Page::Languages => vec![Section::new("", vec![self.list_card(CatalogKind::Language, icon::GLOBE, &f, window, cx)])],
                Page::System => self.system_page(&f, cx),
                Page::Shortcuts => shortcuts::sections(),
                Page::About => about::sections(&f),
            },
            Self::show,
        );
        self.added = None;
        page
    }
}

// ── Strane ───────────────────────────────────────────────────────────────────

fn folder_text(path: Option<&PathBuf>) -> String {
    path.map_or("Not chosen yet".into(), |p| p.display().to_string())
}

impl SettingsView {
    fn general_page(&mut self, cfg: &Settings, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Vec<Section> {
        let players = self.players.clone();
        let current = players.iter().position(|(p, _)| *p == cfg.player).unwrap_or(0);
        let about_player = if players.get(current).is_some_and(|(p, _)| p.seeks()) {
            "Overview › Open in Player (P) starts at the shown frame"
        } else {
            "Overview › Open in Player (P); this player starts at the beginning, not at the shown frame"
        };
        let labels = players.iter().map(|(_, l)| l.clone()).collect();
        let tag = if cfg.output_name_tag.is_empty() { "Output › Tag" } else { &cfg.output_name_tag };
        vec![
            Section::new(
                "Files",
                vec![
                    Card::new(glyph(icon::FOLDER), "Start folder")
                        .about("Folder shown in the Files tab when Recast starts")
                        .keywords("directory location browse")
                        .control(self.choice(
                            "start-mode",
                            vec!["Last used folder".into(), "Chosen folder".into()],
                            usize::from(cfg.use_start_folder),
                            f,
                            window,
                            cx,
                            |s, ix| s.use_start_folder = ix == 1,
                        ))
                        .sub(
                            Card::plain("Folder")
                                .about(folder_text(cfg.start_folder.as_ref()))
                                .enabled(cfg.use_start_folder)
                                .control(self.folder_button("start-folder", cfg.start_folder.clone(), cfg.use_start_folder, cx, |s, p| {
                                    s.start_folder = Some(p)
                                })),
                        ),
                    Card::new(glyph(icon::VIDEO), "Skip encoded outputs")
                        .about(format!(
                            "When a folder is added, files that end with the tag ({tag}) next to their source are not added again; a single file can always be opened"
                        ))
                        .control(self.switch("skip-outputs", cfg.skip_encoded_outputs, f, cx, |s, v| s.skip_encoded_outputs = v)),
                ],
            ),
            Section::new(
                "Player",
                vec![
                    Card::new(glyph(icon::PLAY), "Open in player")
                        .about(about_player)
                        .keywords("mpv vlc")
                        .control(self.choice("player", labels, current, f, window, cx, move |s, ix| s.player = players[ix].0)),
                ],
            ),
        ]
    }

    fn appearance_page(&mut self, cfg: &Settings, f: &Fluent, cx: &mut Context<Self>) -> Vec<Section> {
        let theme = THEMES.iter().position(|(scheme, ..)| *scheme == cfg.color_scheme).unwrap_or(0);
        let this = cx.entity().downgrade();
        let themes = pictures("theme", &THEMES.map(|(_, picture, label)| (picture, label)), theme, f, move |ix, window, cx| {
            this.update(cx, |this, cx| this.set_theme(THEMES[ix].0, window, cx)).ok();
        });
        vec![Section::new(
            "",
            vec![Card::new(glyph(icon::COLOR), "Theme").about("System follows the mode set in Windows").keywords("dark light mode colors").below(themes)],
        )]
    }

    fn encoding_page(&mut self, cfg: &Settings, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Vec<Section> {
        let system = self.session.read(cx).system.clone();
        let gpu = EncoderKind::VaapiAv1.label();
        let encoders: [(Option<EncoderKind>, &'static str, &'static str, &'static str); 4] = [
            (
                None,
                "engine-auto",
                "Auto",
                "AV1: the GPU for clean sources (several times faster, about the same quality); SVT-AV1 for grainy sources, Dolby Vision, or when there is no GPU encoder",
            ),
            (Some(EncoderKind::SvtAv1), "engine-svt", "SVT-AV1", "AV1: the smallest files at the same quality; plays on newer devices"),
            (Some(EncoderKind::X265), "engine-x265", "x265", "HEVC (H.265): plays almost everywhere; larger files"),
            (
                Some(EncoderKind::VaapiAv1),
                "engine-gpu",
                gpu,
                "AV1 on the graphics card: several times faster; no film grain, slightly larger files",
            ),
        ];
        let engine = encoders.into_iter().fold(
            Card::new(glyph(icon::VIDEO), "Encoder").about("For new jobs; the Video tab can still change it for a single job").keywords("engine codec gpu"),
            |card, (kind, id, title, about)| {
                let available = system.as_ref().is_none_or(|s| match kind {
                    None => s.svtav1 || s.vaapi_gpu == Some(true) || s.x265,
                    Some(EncoderKind::SvtAv1) => s.svtav1,
                    Some(EncoderKind::X265) => s.x265,
                    Some(EncoderKind::VaapiAv1) => s.vaapi_gpu == Some(true),
                });
                let checked = kind.map_or(cfg.encoder_auto, |k| !cfg.encoder_auto && k == cfg.encoder);
                let missing = if kind == Some(EncoderKind::VaapiAv1) { "This computer has no graphics card that encodes AV1" } else { "Not available" };
                let mut option = Card::new(Radio::new(id).checked(checked).disabled(!available), title)
                    .about(if available { about } else { missing })
                    .enabled(available);
                if available {
                    option = option.on_click(cx.listener(move |this, _, _, cx| {
                        this.set(
                            |s| {
                                s.encoder_auto = kind.is_none();
                                s.encoder = kind.unwrap_or(s.encoder);
                            },
                            cx,
                        )
                    }));
                }
                card.sub(option)
            },
        );
        let priority = EncodePriority::ALL.iter().position(|p| *p == cfg.encode_priority).unwrap_or(1);
        let variance = VARIANCE.iter().fold(
            Card::new(glyph(icon::COLOR), "SVT-AV1 Variance Boost")
                .about("More bits for low-contrast areas: removes banding in gradients, fog and dark scenes. Files are larger, and it is not used for grainy sources")
                .control(self.switch("variance-boost", cfg.variance_boost, f, cx, |s, v| s.variance_boost = v)),
            |card, n| card.sub(self.number(n, cfg.variance_boost, cx)),
        );
        let reset = button("reset-params", "Reset").on_click(cx.listener(|this, _, window, cx| {
            let d = Settings::default();
            this.set(
                |s| {
                    s.variance_boost = d.variance_boost;
                    s.variance_boost_strength = d.variance_boost_strength;
                    s.variance_octile = d.variance_octile;
                },
                cx,
            );
            this.put(Field::SvtExtra, Field::SvtExtra.default(), window, cx);
            this.put(Field::X265Extra, Field::X265Extra.default(), window, cx);
        }));
        vec![
            Section::new("", vec![engine]),
            Section::new(
                "Performance",
                vec![
                    Card::new(glyph(icon::SPEED_HIGH), "Encoding priority")
                        .about("Lower keeps the computer responsive; the encode slows down only while you use it. A higher priority applies from the next video")
                        .keywords("cpu background idle")
                        .control(self.choice(
                            "priority",
                            EncodePriority::ALL.iter().map(|p| p.label().into()).collect(),
                            priority,
                            f,
                            window,
                            cx,
                            |s, ix| s.encode_priority = EncodePriority::ALL[ix],
                        )),
                ],
            ),
            Section::new(
                "Encoder parameters",
                vec![
                    variance,
                    Card::new(glyph(icon::CODE), "Extra SVT-AV1 parameters")
                        .about("key=value:key=value, added at the end (e.g. enable-qm=1:qm-min=8)")
                        .below(self.text(Field::SvtExtra, 420., f, window, cx)),
                    Card::new(glyph(icon::CODE), "Extra x265 parameters")
                        .about("key=value:key=value, added at the end (e.g. aq-mode=3:no-sao=1)")
                        .below(self.text(Field::X265Extra, 420., f, window, cx)),
                    Card::new(glyph(icon::UNDO), "Default parameters").about("Variance Boost and the extra parameters of both encoders").control(reset),
                ],
            ),
        ]
    }

    fn quality_page(&mut self, cfg: &Settings, cx: &mut Context<Self>) -> Vec<Section> {
        let vmaf = cfg.target_vmaf;
        let this = cx.entity().downgrade();
        let target = stepper(
            "target-vmaf",
            recast_core::util::vmaf_label(vmaf),
            (vmaf > VMAF_RANGE.0, vmaf < VMAF_RANGE.1),
            move |up, _, cx| {
                let next = (vmaf + if up { 0.5 } else { -0.5 }).clamp(VMAF_RANGE.0, VMAF_RANGE.1);
                this.update(cx, |this, cx| this.set(|s| s.target_vmaf = next, cx)).ok();
            },
        );
        let mut defaults = Vec::new();
        for (kind, rows) in [(EncoderKind::SvtAv1, &SVT_CRF), (EncoderKind::X265, &X265_CRF), (EncoderKind::VaapiAv1, &GPU_QP)] {
            let about = match kind {
                EncoderKind::SvtAv1 => "CRF 1–63, lower is better; + 3 for grainy sources, + 5 in HDR",
                EncoderKind::X265 => "CRF 1–51, lower is better",
                EncoderKind::VaapiAv1 => "QP 1–255, lower is better",
            };
            let card = Card::new(glyph(icon::VIDEO), format!("{} {}", kind.label(), kind.quality_name())).about(about).keywords("crf qp default");
            defaults.push(rows.iter().fold(card, |card, n| card.sub(self.number(n, true, cx))));
        }
        defaults.push(Card::new(glyph(icon::UNDO), "Default quality").about("The target VMAF and the values of all encoders").control(
            button("reset-quality", "Reset").on_click(cx.listener(|this, _, _, cx| {
                let d = Settings::default();
                this.set(
                    |s| {
                        s.target_vmaf = d.target_vmaf;
                        (s.svt_av1_crf, s.svt_av1_hdr_crf) = (d.svt_av1_crf, d.svt_av1_hdr_crf);
                        (s.x265_crf, s.x265_hdr_crf) = (d.x265_crf, d.x265_hdr_crf);
                        (s.vaapi_qp, s.vaapi_hdr_qp) = (d.vaapi_qp, d.vaapi_hdr_qp);
                    },
                    cx,
                )
            })),
        ));
        vec![
            Section::new(
                "Full Analysis",
                vec![
                    Card::new(glyph(icon::SPEED_HIGH), "Target VMAF")
                        .about("Full Analysis finds the highest CRF that reaches it. 93–95 good · 96–97 very good · 98+ close to the source, much larger files")
                        .control(target),
                ],
            ),
            Section::new("Without Full Analysis, and for HDR", defaults),
        ]
    }

    fn output_page(&mut self, cfg: &Settings, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Vec<Section> {
        vec![Section::new(
            "",
            vec![
                Card::new(glyph(icon::FOLDER), "Save to")
                    .about("Where encoded files are written; the Output tab can change it for a single job")
                    .keywords("output folder directory location")
                    .control(self.choice(
                        "save-to",
                        vec!["Same folder as the source".into(), "Chosen folder".into()],
                        usize::from(cfg.output_custom),
                        f,
                        window,
                        cx,
                        |s, ix| s.output_custom = ix == 1,
                    ))
                    .sub(
                        Card::plain("Folder")
                            .about(folder_text(cfg.output_folder.as_ref()))
                            .enabled(cfg.output_custom)
                            .control(self.folder_button("output-folder", cfg.output_folder.clone(), cfg.output_custom, cx, |s, p| {
                                s.output_folder = Some(p)
                            })),
                    ),
                Card::new(glyph(icon::RENAME), "File name")
                    .about(NAME_FIELDS)
                    .keywords("pattern template output")
                    .below(self.text(Field::Pattern, 560., f, window, cx)),
                Card::new(glyph(icon::FLAG), "Tag")
                    .about("{tag} at the end of the name; may be empty")
                    .keywords("signature name")
                    .control(self.text(Field::Tag, 180., f, window, cx)),
            ],
        )]
    }

    fn tracks_page(&mut self, cfg: &Settings, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Vec<Section> {
        let interval = CHAPTER_INTERVALS.iter().position(|n| *n == cfg.create_chapters_minutes).unwrap_or(0);
        let intervals =
            CHAPTER_INTERVALS.iter().map(|n| if *n == 0 { "Off".into() } else { format!("Every {n} minutes").into() }).collect();
        vec![
            Section::new(
                "Kept when a video is added",
                vec![
                    Card::new(glyph(icon::INFO), "Suggestions")
                        .about("Every choice can be changed in the Tracks tab. Video and fonts are always kept; if no audio track matches, the default (or first) one is kept"),
                    Card::new(glyph(icon::AUDIO), "Default audio track")
                        .about("The one marked as default in the file")
                        .control(self.switch("auto-default-audio", cfg.auto_select_default_audio, f, cx, |s, v| s.auto_select_default_audio = v)),
                    Card::new(glyph(icon::AUDIO), "One audio track per language")
                        .about("Only the best one: TrueHD Atmos, then TrueHD / DTS-HD MA, E-AC-3, AC-3")
                        .control(self.switch("one-audio", cfg.one_audio_per_language, f, cx, |s, v| s.one_audio_per_language = v)),
                    self.list_card(CatalogKind::AutoSelectAudio, icon::AUDIO, f, window, cx),
                    self.list_card(CatalogKind::AutoSelectSubtitle, icon::SUBTITLE, f, window, cx),
                    Card::new(glyph(icon::CANCEL), "Skip commentary")
                        .about("Never keep tracks whose title mentions commentary")
                        .control(self.switch("skip-commentary", cfg.auto_select_skip_commentary, f, cx, |s, v| s.auto_select_skip_commentary = v)),
                ],
            ),
            Section::new(
                "In the output",
                vec![
                    Card::new(glyph(icon::EDIT), "Remove the name of the video track")
                        .about("It often carries the name of the release")
                        .keywords("title clear")
                        .control(self.switch("clear-video-title", cfg.clear_video_track_name, f, cx, |s, v| s.clear_video_track_name = v)),
                    Card::new(glyph(icon::AUDIO), "Always have a default audio track")
                        .about("The first kept one is marked as default when none is")
                        .keywords("fallback flag")
                        .control(self.switch("fallback-audio", cfg.fallback_default_audio, f, cx, |s, v| s.fallback_default_audio = v)),
                    Card::new(glyph(icon::AUDIO), "Atmos tracks")
                        .about("A copy keeps the Atmos objects (large); Opus keeps only the 7.1 bed")
                        .control(self.choice(
                            "atmos",
                            vec!["Copy original".into(), "Convert to Opus".into()],
                            usize::from(cfg.atmos_to_opus),
                            f,
                            window,
                            cx,
                            |s, ix| s.atmos_to_opus = ix == 1,
                        )),
                ],
            ),
            Section::new(
                "Chapters",
                vec![
                    Card::new(glyph(icon::FLAG), "Keep chapters")
                        .about("Copy the chapters of the source to the output")
                        .control(self.switch("keep-chapters", cfg.keep_chapters, f, cx, |s, v| s.keep_chapters = v)),
                    Card::new(glyph(icon::CLOCK), "Create chapters when missing")
                        .about("Sources without chapters get evenly spaced ones for skipping in players")
                        .control(self.choice("create-chapters", intervals, interval, f, window, cx, |s, ix| {
                            s.create_chapters_minutes = CHAPTER_INTERVALS[ix]
                        })),
                ],
            ),
        ]
    }

    /// FFmpeg, enkoderi i alati: šta je nađeno i šta nedostaje
    fn system_page(&mut self, f: &Fluent, cx: &mut Context<Self>) -> Vec<Section> {
        let Some(system) = self.session.read(cx).system.clone() else {
            return vec![Section::new("", vec![Card::new(glyph(icon::REFRESH), "Checking FFmpeg and the encoders…")])];
        };
        let cards = system
            .checks()
            .iter()
            .map(|c| {
                let (ch, color) = match c.severity {
                    Severity::Ok => (icon::CHECK_MARK, f.success),
                    Severity::Warn => (icon::INFO, f.text2),
                    Severity::Missing => (icon::ERROR, f.critical),
                    Severity::Info => (icon::INFO, f.text3),
                };
                let card = Card::new(glyph(ch).text_color(color), c.name).about(crate::text(&c.value)).keywords("system check ffmpeg version");
                match c.severity {
                    Severity::Warn | Severity::Missing => card.sub(Card::plain(crate::text(&recast_core::report::system::help(c)))),
                    _ => card,
                }
            })
            .collect();
        vec![Section::new("", cards)]
    }

    fn list_card(&mut self, kind: CatalogKind, ch: char, f: &Fluent, window: &mut Window, cx: &mut Context<Self>) -> Card {
        let (id, add_id, title, about) = match kind {
            CatalogKind::Language => {
                ("languages", "add-language", "Languages", "Offered in the Language menu of the Tracks tab, in this order. Drag to reorder")
            }
            CatalogKind::AutoSelectAudio => ("auto-audio", "add-auto-audio", "Audio languages", "Audio tracks in these languages are kept"),
            CatalogKind::AutoSelectSubtitle => {
                ("auto-subtitles", "add-auto-subtitle", "Subtitle languages", "Subtitle tracks in these languages are kept")
            }
        };
        let list = ItemList {
            id,
            rows: kind.configured_ids().into_iter().map(|id| (kind.row_title(&id).into(), id.into())).collect(),
            ordered: kind.ordered(),
            min_len: kind.min_len(),
            empty: prefs::EMPTY_AUTO_SELECT,
            reveal: (self.added == Some(kind)).then(|| self.pager.scroll.clone()),
        };
        let this = cx.entity().downgrade();
        let list = list.render(f, window, cx, move |change, _, cx| {
            this.update(cx, |this, cx| {
                this.change_list(
                    kind,
                    |ids| match change {
                        ListChange::Move { from, to } => prefs::move_item(ids, from, to),
                        ListChange::Remove(ix) => prefs::remove_item(kind, ids, ix),
                    },
                    cx,
                )
            })
            .ok();
        });
        Card::new(glyph(ch), title)
            .about(about)
            .keywords("list order add remove")
            .control(add_button(add_id).on_click(cx.listener(move |this, _, window, cx| this.open_add(kind, window, cx))))
            .full(list)
    }
}

// ── U glavnom prozoru ────────────────────────────────────────────────────────

impl AppView {
    /// `None`: Ctrl+, — otvara, ili zatvara ako je otvoren
    pub fn open_settings(&mut self, page: Option<Page>, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        match (&self.settings, page) {
            (Some(_), None) => return self.close_settings(window, cx),
            (Some(settings), Some(page)) => settings.clone().update(cx, |s, cx| s.show(page as usize, window, cx)),
            (None, page) => {
                let (app, session) = (cx.weak_entity(), self.session.clone());
                let page = page.unwrap_or(Page::General) as usize;
                self.settings = Some(cx.new(|cx| SettingsView::new(app, session, page, window, cx)));
            }
        }
        cx.notify();
    }

    pub fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.take() else { return };
        settings.update(cx, |s, cx| s.flush(window, cx));
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Esc
    pub fn leave_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.settings.clone() else { return };
        if !settings.update(cx, |s, cx| s.back(window, cx)) {
            self.close_settings(window, cx);
        }
    }

    /// RECAST_PREFS=<broj strane>|add (snimci, testiranje)
    pub fn open_settings_page(&mut self, page: &str, window: &mut Window, cx: &mut Context<Self>) {
        let number = page.parse::<usize>().ok().filter(|&p| p < PAGES.len());
        let page = if page == "add" { Page::Languages } else { PAGES[number.unwrap_or(0)] };
        self.open_settings(Some(page), window, cx);
        if let Some(settings) = self.settings.clone().filter(|_| number.is_none()) {
            settings.update(cx, |s, cx| s.open_add(CatalogKind::Language, window, cx));
        }
    }
}
