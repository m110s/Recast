//! Preferences (Ctrl+,) i Keyboard Shortcuts (Ctrl+?).
//! Spisak prečica mora da prati `main.rs` (set_accels_for_action).
//!
//! Preferences — prepisano iz mkv-processor-a (`app/dialogs.rs`): iste stranice
//! (General / Processing / Streams / Languages), isti widgeti i podešavanja widgeta,
//! sadržaj prilagođen Recast-u:
//! - **General**: Appearance + Files (od kog foldera Files tab kreće);
//! - **Processing**: Engine (podrazumevani enkoder), Quality (ciljni VMAF, CRF po
//!   rezoluciji i za HDR), Encoder Parameters (Variance Boost, dodatni parametri);
//! - **Streams**: automatski izbor traka (Auto u kartici Tracks) + oznake traka;
//! - **Languages**: jezici u meniju Language (kartica Tracks), ovim redom.
//!
//! Pri otvaranju se pravi SAMO prva stranica; ostale tek kad ih korisnik otvori
//! (`add_lazy_page`) — bez seckanja animacije otvaranja. Svaka izmena se odmah
//! snima (settings.toml); posle zatvaranja posao u radu i red dobijaju nova Auto
//! pravila (kartice iznova, opisi u redu).

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
};

use adw::{prelude::*, subclass::prelude::*};
use gtk::{Align, Button, CheckButton, gio, glib};

use super::{
    Window,
    prefs_lists::{self, ListKind},
};
use crate::{
    encode::EncoderKind,
    settings::{self, ColorScheme},
};

impl Window {
    pub(super) fn show_preferences(&self) {
        let dialog = adw::PreferencesDialog::new();
        dialog.set_title("Preferences");
        dialog.set_content_width(650);
        // Prirodna visina (korisnik 2026-11-28): AdwViewStack uzima visinu NAJVIŠE
        // stranice, pa je dijalog iste visine na svim tabovima; AdwDialog ga smanji
        // (stranica skroluje) tek kad prozor nije dovoljno visok. Zato se sve stranice
        // prave odmah — lenja stranica je prazna dok se ne otvori, pa bi dijalog rastao
        // pri prvom otvaranju više stranice. Ranije: uvek visina prozora.

        // Izmene Auto pravila se primenjuju posle zatvaranja.
        let changed = Rc::new(Cell::new(false));
        let mark: Rc<dyn Fn()> = {
            let changed = changed.clone();
            Rc::new(move || changed.set(true))
        };

        let general = general_page(mark.clone());
        natural_page_layout(&general);
        dialog.add(&general);
        {
            let mark = mark.clone();
            let system = self.imp().system.get().cloned();
            add_page(&dialog, "Processing", "applications-multimedia-symbolic", move |page| {
                fill_processing_page(page, system.as_ref(), mark)
            });
        }
        {
            let mark = mark.clone();
            let weak_dialog = dialog.downgrade();
            add_page(&dialog, "Streams", "view-list-bullet-symbolic", move |page| {
                if let Some(dialog) = weak_dialog.upgrade() {
                    fill_streams_page(page, &dialog, mark);
                }
            });
        }
        {
            let mark = mark.clone();
            let weak_dialog = dialog.downgrade();
            add_page(&dialog, "Languages", "preferences-desktop-locale-symbolic", move |page| {
                if let Some(dialog) = weak_dialog.upgrade() {
                    fill_languages_page(page, &dialog, mark);
                }
            });
        }

        dialog.connect_closed(glib::clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                if changed.get() {
                    win.rules_changed();
                }
            }
        ));
        dialog.present(Some(self));
    }

    /// Preferences su promenile Auto pravila: opisi u redu, traka posla i kartice posla
    /// u radu iznova (poslovi u redu ih koriste pri enkodu — Auto se razrešava tada).
    pub(super) fn rules_changed(&self) {
        // Prioritet enkoda i za video koji se upravo enkodira (niži uvek prolazi, viši
        // korisnik ne sme da podigne — tada važi od sledećeg videa).
        if let Some(r) = self.imp().running.borrow().as_ref() {
            let p = settings::get().encode_priority;
            if !r.apply_priority(p) {
                self.toast("The higher encoding priority applies from the next video");
            }
        }
        for group in self.queued_groups() {
            group.refresh_summary();
        }
        if let Some(group) = self.work() {
            group.refresh_summary();
            self.update_job_bar();
            self.refresh_job_pages(true);
            // Kartica Analysis (ciljni VMAF, podrazumevani CRF).
            for item in group.items() {
                self.refresh_if_selected(&item);
            }
        }
        self.update_queue_header();
    }


    pub(super) fn show_shortcuts(&self) {
        let dialog = adw::ShortcutsDialog::new();
        let section = |title: &str, items: &[(&str, &str)]| {
            let s = adw::ShortcutsSection::new(Some(title));
            for (name, accel) in items {
                s.add(adw::ShortcutsItem::new(name, accel));
            }
            dialog.add(s);
        };
        section(
            "General",
            &[
                ("Add Folders", "<Control>o"),
                ("Add Files", "<Control><Shift>o"),
                ("Add Job to Queue", "<Control>Return"),
                ("Previous Video", "<Alt>Page_Up"),
                ("Next Video", "<Alt>Page_Down"),
                ("Clear Queue", "<Control><Shift>Delete"),
                ("Recent", "<Control><Shift>r"),
                ("System Check", "<Control>i"),
                ("Preferences", "<Control>comma"),
                ("Keyboard Shortcuts", "<Control>question"),
                ("Close Window", "<Control>w"),
                ("Quit", "<Control>q"),
            ],
        );
        section(
            "Sidebar",
            &[
                ("Files", "<Alt>1"),
                ("Videos", "<Alt>2"),
                ("Queue", "<Alt>3"),
                ("Open Video / Job", "Return"),
                ("Remove from the List / Queue", "Delete"),
            ],
        );
        // Overview: kadar (src/window/preview.rs) — kad je fokus u kartici.
        section(
            "Overview",
            &[
                ("Previous / Next Frame", "Left Right"),
                ("Crop Overlay", "c"),
                ("1:1 View", "1"),
                ("Open in Player", "p"),
                ("Back from the Frame Grid", "Escape"),
            ],
        );
        // Prečice explorera (src/sidebar/file_browser.rs, setup_shortcuts) — važe kad je fokus u listi.
        section(
            "Files",
            &[
                ("Open (to Videos)", "Return"),
                ("Add to Videos (a folder: all its videos)", "<Control>Return"),
                ("Parent Folder", "BackSpace"),
                ("Close Search / Parent Folder", "Escape"),
                ("Select All", "<Control>a"),
                ("Copy", "<Control>c"),
                ("Cut", "<Control>x"),
                ("Paste", "<Control>v"),
                ("Rename", "F2"),
                ("New Folder", "<Control><Shift>n"),
                ("Copy Path", "<Control><Shift>c"),
                ("Move to Trash", "Delete"),
                ("Delete Permanently", "<Shift>Delete"),
                ("Refresh", "F5"),
                ("Context Menu", "Menu"),
            ],
        );
        dialog.present(Some(self));
    }
}

// ---------------------------------------------------------------- pomoćne funkcije

/// Stranica sa naslovom / ikonicom; sadržaj se pravi odmah (vidi `show_preferences`).
fn add_page(
    dialog: &adw::PreferencesDialog,
    title: &str,
    icon: &str,
    build: impl FnOnce(&adw::PreferencesPage) + 'static,
) {
    let page = adw::PreferencesPage::builder().title(title).name(title.to_lowercase()).icon_name(icon).build();
    dialog.add(&page);
    build(&page);
    natural_page_layout(&page);
}

/// Sadržaj stranice dobija PRIRODNU visinu i stranica skroluje. Podrazumevano
/// (`vscroll-policy = minimum`) GTK, kad stranica ne staje, sabija decu na minimalnu
/// visinu — liste sa skrolom tada padnu na jedan red.
fn natural_page_layout(page: &adw::PreferencesPage) {
    fn find(w: &gtk::Widget) -> Option<gtk::Scrollable> {
        if let Ok(s) = w.clone().dynamic_cast::<gtk::Scrollable>() {
            return Some(s);
        }
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(s) = find(&c) {
                return Some(s);
            }
            child = c.next_sibling();
        }
        None
    }
    if let Some(scrollable) = find(page.upcast_ref()) {
        scrollable.set_vscroll_policy(gtk::ScrollablePolicy::Natural);
        // Skrol oko sadržaja prenosi njegovu visinu → dijalog prirodne visine.
        if let Some(sw) = scrollable.dynamic_cast_ref::<gtk::Widget>().and_then(|w| w.parent()).and_downcast::<gtk::ScrolledWindow>() {
            sw.set_propagate_natural_height(true);
        }
    }
}

fn group(title: &str, description: Option<&str>) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title(title);
    g.set_description(description);
    g
}

fn switch_row(title: &str, subtitle: &str, active: bool, on_change: impl Fn(bool) + 'static) -> adw::SwitchRow {
    let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(active).build();
    row.connect_active_notify(move |r| on_change(r.is_active()));
    row
}

fn combo_row(title: &str, subtitle: &str, items: &[&str], selected: u32) -> adw::ComboRow {
    let row = adw::ComboRow::builder().title(title).subtitle(subtitle).model(&gtk::StringList::new(items)).build();
    row.set_selected(selected);
    row
}

/// Red sa putanjom foldera (podnaslov) i dugmetom za izbor; ceo red je aktivan.
fn folder_row(title: &str, path: Option<&str>, empty: &str, on_pick: impl Fn(PathBuf) + 'static) -> adw::ActionRow {
    let row = adw::ActionRow::builder().subtitle_lines(1).use_markup(false).build();
    row.set_title(title);
    row.set_subtitle(path.unwrap_or(empty));
    if let Some(p) = path {
        row.set_tooltip_text(Some(p));
    }
    let button = Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text("Choose Folder")
        .valign(Align::Center)
        .css_classes(["flat"])
        .build();
    row.add_suffix(&button);
    row.set_activatable_widget(Some(&button));

    let on_pick = Rc::new(on_pick);
    let row_weak = row.downgrade();
    let dialog_title = format!("Choose {title}");
    let initial = path.map(PathBuf::from);
    button.connect_clicked(move |b| {
        let fd = gtk::FileDialog::new();
        fd.set_title(&dialog_title);
        if let Some(dir) = initial.clone().or_else(glib_videos) {
            fd.set_initial_folder(Some(&gio::File::for_path(dir)));
        }
        let parent = b.root().and_downcast::<gtk::Window>();
        let (row_weak, on_pick) = (row_weak.clone(), on_pick.clone());
        fd.select_folder(parent.as_ref(), gio::Cancellable::NONE, move |res| {
            let Some(path) = res.ok().and_then(|f| f.path()) else { return };
            if let Some(row) = row_weak.upgrade() {
                let p = path.to_string_lossy();
                row.set_subtitle(&p);
                row.set_tooltip_text(Some(&p));
            }
            on_pick(path);
        });
    });
    row
}

fn glib_videos() -> Option<PathBuf> {
    glib::user_special_dir(glib::UserDirectory::Videos)
}

// ---------------------------------------------------------------- General

/// Polja šablona imena (red Fields i tooltip šablona).
const NAME_FIELDS_HELP: &str = "{title} name · {year} · {episode} S01E01 · {res} 2160p · {hdr} HDR / DV.HDR · {codec} AV1 / x265 · {audio} default track, e.g. Opus.7.1 · {tag} · {name} source name · {n} number. An empty field drops the separator before it.";


fn general_page(mark: Rc<dyn Fn()>) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder().title("General").icon_name("preferences-system-symbolic").build();
    let cfg = settings::get();

    // Appearance: AdwToggleGroup (Light / Auto / Dark) direktno u grupi — 40 px grupa
    // sa 34 px toggle-ovima (.theme-toggle-group), isto kao mkv-processor i Flacsmith.
    let appearance = group("Appearance", None);
    let theme = adw::ToggleGroup::builder().homogeneous(true).hexpand(true).build();
    theme.add_css_class("theme-toggle-group");
    for (name, label) in [("light", "Light"), ("auto", "Auto"), ("dark", "Dark")] {
        theme.add(adw::Toggle::builder().name(name).label(label).build());
    }
    theme.set_active_name(Some(cfg.color_scheme.name()));
    theme.connect_active_name_notify(|g| {
        let scheme = ColorScheme::from_name(g.active_name().as_deref().unwrap_or("auto"));
        scheme.apply();
        settings::update(|s| s.color_scheme = scheme);
    });
    appearance.add(&theme);
    page.add(&appearance);

    // Files: od kog foldera Files tab kreće (kao Flacsmith: poslednji ili izabran) —
    // widgeti iz mkv-processor-a (ComboRow + red foldera vidljiv samo za izabran folder).
    let files = group("Files", None);
    let start = combo_row(
        "Files Tab Start Folder",
        "Folder shown in the Files tab when Recast starts",
        &["Last used folder", "Chosen folder"],
        u32::from(cfg.use_start_folder),
    );
    let folder = folder_row(
        "Start Folder",
        cfg.start_folder.as_deref().and_then(|p| p.to_str()),
        "No folder selected",
        |p| settings::update(|s| s.start_folder = Some(p)),
    );
    folder.set_visible(cfg.use_start_folder);
    start.connect_selected_notify(glib::clone!(
        #[weak]
        folder,
        move |c| {
            let chosen = c.selected() == 1;
            folder.set_visible(chosen);
            settings::update(|s| s.use_start_folder = chosen);
            // Izabran folder bez foldera → odmah ponudi izbor.
            if chosen && settings::get().start_folder.is_none() {
                ActionRowExt::activate(&folder);
            }
        }
    ));
    files.add(&start);
    files.add(&folder);
    // Naši izlazi pored izvora se ne dodaju ponovo kao izvor (korisnik 2026-11-30: da
    // bude jasno zašto ih nema kad se doda folder).
    files.add(&switch_row(
        "Skip Encoded Outputs",
        &format!(
            "When a folder is added, files that end with the tag ({}) next to their source are not added again — a single file can always be opened",
            if cfg.output_name_tag.is_empty() { "Output › Tag".to_string() } else { cfg.output_name_tag.clone() }
        ),
        cfg.skip_encoded_outputs,
        |on| settings::update(|s| s.skip_encoded_outputs = on),
    ));
    page.add(&files);

    // Output — doslovno iz mkv-processor-a (Save To + folder, šablon imena + primer).
    // Važi za sve poslove; kartica Output ga menja po poslu.
    let output = group("Output", None);
    let location = combo_row(
        "Save To",
        "Where encoded files are written",
        &["Same folder as source", "Custom folder"],
        u32::from(cfg.output_custom),
    );
    let output_folder = {
        let mark = mark.clone();
        folder_row(
            "Output Folder",
            cfg.output_folder.as_deref().and_then(|p| p.to_str()),
            "No folder selected",
            move |p| {
                settings::update(|s| s.output_folder = Some(p));
                mark();
            },
        )
    };
    output_folder.set_visible(cfg.output_custom);
    {
        let mark = mark.clone();
        location.connect_selected_notify(glib::clone!(
            #[weak]
            output_folder,
            move |c| {
                let custom = c.selected() == 1;
                output_folder.set_visible(custom);
                settings::update(|s| s.output_custom = custom);
                mark();
                if custom && settings::get().output_folder.is_none() {
                    ActionRowExt::activate(&output_folder);
                }
            }
        ));
    }
    output.add(&location);
    output.add(&output_folder);

    // Šablon imena + potpis ({tag}): EntryRow-ovi sa Apply, opis polja ispod.
    let pattern_row = adw::EntryRow::builder()
        .title("File Name")
        .text(&cfg.output_name_pattern)
        .show_apply_button(true)
        .tooltip_text(NAME_FIELDS_HELP)
        .build();
    let tag_row = adw::EntryRow::builder()
        .title("Tag ({tag}, at the end of the name — may be empty)")
        .text(&cfg.output_name_tag)
        .show_apply_button(true)
        .build();
    let fields_row = adw::ActionRow::builder().title("Fields").subtitle(NAME_FIELDS_HELP).use_markup(false).build();
    fields_row.add_css_class("property");
    let reset_button = |tooltip: &str| {
        Button::builder()
            .icon_name("edit-undo-symbolic")
            .tooltip_text(tooltip)
            .valign(Align::Center)
            .css_classes(["flat"])
            .build()
    };
    let reset = reset_button("Reset to Default");
    pattern_row.add_suffix(&reset);
    let tag_reset = reset_button(&format!("Reset to Default ({})", settings::DEFAULT_OUTPUT_NAME_TAG));
    tag_row.add_suffix(&tag_reset);

    // ↶ samo kad se tekst razlikuje od podrazumevanog. Primer imena je izbačen (korisnik
    // 2026-11-28) — ime se vidi u kartici Output posla.
    let update_resets = {
        let reset = reset.clone();
        let tag_reset = tag_reset.clone();
        let pattern_row = pattern_row.clone();
        let tag_row = tag_row.clone();
        move || {
            reset.set_visible(settings::sanitize_name_pattern(&pattern_row.text()) != settings::DEFAULT_OUTPUT_NAME_PATTERN);
            tag_reset.set_visible(settings::sanitize_name_tag(&tag_row.text()) != settings::DEFAULT_OUTPUT_NAME_TAG);
        }
    };
    update_resets();
    for row in [&pattern_row, &tag_row] {
        let update_resets = update_resets.clone();
        row.connect_changed(move |_| update_resets());
    }
    {
        let mark = mark.clone();
        pattern_row.connect_apply(move |r| {
            let pattern = settings::sanitize_name_pattern(&r.text());
            r.set_text(&pattern);
            settings::update(|s| s.output_name_pattern = pattern);
            mark();
        });
    }
    {
        let mark = mark.clone();
        tag_row.connect_apply(move |r| {
            let tag = settings::sanitize_name_tag(&r.text());
            r.set_text(&tag);
            settings::update(|s| s.output_name_tag = tag);
            mark();
        });
    }
    {
        let pattern_row = pattern_row.clone();
        let mark = mark.clone();
        reset.connect_clicked(move |_| {
            pattern_row.set_text(settings::DEFAULT_OUTPUT_NAME_PATTERN);
            settings::update(|s| s.output_name_pattern = settings::DEFAULT_OUTPUT_NAME_PATTERN.to_string());
            mark();
        });
    }
    {
        let tag_row = tag_row.clone();
        let mark = mark.clone();
        tag_reset.connect_clicked(move |_| {
            tag_row.set_text(settings::DEFAULT_OUTPUT_NAME_TAG);
            settings::update(|s| s.output_name_tag = settings::DEFAULT_OUTPUT_NAME_TAG.to_string());
            mark();
        });
    }
    output.add(&pattern_row);
    output.add(&tag_row);
    output.add(&fields_row);
    page.add(&output);

    // Performance: prioritet enkoda (korisnik 2026-11-29: „neka radi pola sata duže, ali
    // da može da se radi na kompu“). Podrazumevano Low (`nice` 10).
    let performance = group("Performance", None);
    let current = settings::EncodePriority::ALL.iter().position(|p| *p == cfg.encode_priority).unwrap_or(1) as u32;
    let labels: Vec<&str> = settings::EncodePriority::ALL.iter().map(|p| p.label()).collect();
    let priority = combo_row(
        "Encoding Priority",
        "Lower keeps the computer responsive — the encode slows down only while you use it",
        &labels,
        current,
    );
    priority.set_tooltip_text(Some(
        "Normal: the encode competes with everything else.\nLow: other programs come first, the encode uses the rest of the CPU and disk.\nLowest: encodes almost only when the computer is idle.\nLowering also applies to the video being encoded; raising applies from the next video.",
    ));
    super::tracks_page::set_combo_factories(&priority, |s| s.to_string());
    priority.connect_selected_notify(move |c| {
        let p = settings::EncodePriority::ALL[c.selected().min(2) as usize];
        settings::update(|s| s.encode_priority = p);
        mark();
    });
    performance.add(&priority);
    page.add(&performance);

    // Player: „Open in Player“ u Overview-u (korisnik 2026-11-30: podrazumevani plejer
    // sistema ili jedan od instaliranih). Samo instalirani su u meniju.
    let player_group = group("Player", None);
    let players = crate::player::Player::available();
    let labels: Vec<String> = players.iter().map(|p| p.label()).collect();
    let label_refs: Vec<&str> = labels.iter().map(String::as_str).collect();
    let current = players.iter().position(|p| *p == crate::player::Player::current()).unwrap_or(0) as u32;
    let player_row = combo_row("Open in Player", "", &label_refs, current);
    let player_subtitle = |p: crate::player::Player| {
        if p.seeks() {
            "Overview › Open in Player (P) — starts at the shown frame"
        } else {
            "Overview › Open in Player (P) — this player starts at the beginning, not at the shown frame"
        }
    };
    player_row.set_subtitle(player_subtitle(players[current as usize]));
    super::tracks_page::set_combo_factories(&player_row, |s| s.to_string());
    player_row.connect_selected_notify(move |c| {
        let Some(p) = players.get(c.selected() as usize).copied() else { return };
        c.set_subtitle(player_subtitle(p));
        settings::update(|s| s.player = p);
    });
    player_group.add(&player_row);
    page.add(&player_group);

    page
}

// ---------------------------------------------------------------- Processing

fn fill_processing_page(page: &adw::PreferencesPage, system: Option<&crate::system::SystemInfo>, mark: Rc<dyn Fn()>) {
    let cfg = settings::get();

    // Engine: kao u mkv-processor-u (ActionRow + prefix CheckButton radio; nedostupan
    // alat = neaktivan, „Not installed“). Kod nas je to enkoder.
    let engine = group(
        "Engine",
        Some("Encoder for new jobs. The Video tab can still change it for a single job."),
    );
    let mut first_radio: Option<CheckButton> = None;
    // `None` = Auto (GPU za čist izvor, inače SVT-AV1 — `rules::auto_choice`).
    for (kind, title, subtitle) in [
        (
            None,
            "Auto",
            "AV1 — the GPU for clean sources (several times faster, about the same quality); SVT-AV1 for grainy \
             sources, Dolby Vision, or when there is no GPU encoder",
        ),
        (Some(EncoderKind::SvtAv1), "SVT-AV1", "AV1 — the smallest files at the same quality; plays on newer devices"),
        (Some(EncoderKind::X265), "x265", "HEVC (H.265) — plays almost everywhere; larger files"),
        (
            Some(EncoderKind::VaapiAv1),
            "VAAPI (GPU)",
            "AV1 on the graphics card — several times faster; no film grain, slightly larger files",
        ),
    ] {
        let available = system.is_none_or(|s| match kind {
            // Auto bira među dostupnim (SVT-AV1 / GPU / x265).
            None => s.svtav1 || s.vaapi_gpu == Some(true) || s.x265,
            Some(EncoderKind::SvtAv1) => s.svtav1,
            Some(EncoderKind::X265) => s.x265,
            Some(EncoderKind::VaapiAv1) => s.vaapi_gpu == Some(true),
        });
        let row = adw::ActionRow::builder().title(title).subtitle(if available { subtitle } else { "Not installed" }).build();
        let active = match kind {
            None => cfg.encoder_auto,
            Some(k) => !cfg.encoder_auto && k == cfg.encoder,
        };
        let radio = CheckButton::builder().valign(Align::Center).active(active).build();
        if let Some(first) = &first_radio {
            radio.set_group(Some(first));
        } else {
            first_radio = Some(radio.clone());
        }
        row.add_prefix(&radio);
        row.set_activatable_widget(Some(&radio));
        row.set_sensitive(available);
        let mark = mark.clone();
        radio.connect_toggled(move |r| {
            if r.is_active() {
                settings::update(|s| match kind {
                    None => s.encoder_auto = true,
                    Some(k) => {
                        s.encoder_auto = false;
                        s.encoder = k;
                    }
                });
                mark();
            }
        });
        engine.add(&row);
    }
    page.add(&engine);
    page.add(&quality_group(&cfg, mark.clone()));
    page.add(&parameters_group(&cfg, mark));
}

/// Encoder Parameters: SVT-AV1 Variance Boost + dodatni parametri po enkoderu.
fn parameters_group(cfg: &settings::Settings, mark: Rc<dyn Fn()>) -> adw::PreferencesGroup {
    let params = group(
        "Encoder Parameters",
        Some(
            "Defaults for new jobs; the Video tab can change them for a single job. Extra parameters \
             are key=value:key=value, added at the end (e.g. enable-qm=1:qm-min=8 or aq-mode=3:no-sao=1).",
        ),
    );
    let mut resets: Vec<Box<dyn Fn()>> = Vec::new();

    let vb = adw::ExpanderRow::builder()
        .title("SVT-AV1 Variance Boost")
        .subtitle(
            "More bits for low-contrast areas: removes banding in gradients, fog and dark scenes. \
             Rings of Power 4K HDR at CRF 23: about 1.7× the size, 15% slower.",
        )
        .show_enable_switch(true)
        .enable_expansion(cfg.variance_boost)
        .build();
    {
        let mark = mark.clone();
        vb.connect_enable_expansion_notify(move |r| {
            settings::update(|s| s.variance_boost = r.enables_expansion());
            mark();
        });
    }
    resets.push(Box::new(glib::clone!(
        #[weak]
        vb,
        move || vb.set_enable_expansion(true)
    )));
    type Field = fn(&mut settings::Settings) -> &mut u8;
    let vb_rows: [(&str, &str, u8, u8, Field); 2] = [
        (
            "Strength",
            "1 smooth / animation · 2 most films · 3 high-contrast mix (horror, thrillers) · 4 extreme",
            cfg.variance_boost_strength,
            settings::DEFAULT_VB_STRENGTH,
            |s| &mut s.variance_boost_strength,
        ),
        (
            "Octile",
            "How much of a block must be low-contrast to boost it · lower = more blocks, bigger file · 4–7 recommended",
            cfg.variance_octile,
            settings::DEFAULT_VB_OCTILE,
            |s| &mut s.variance_octile,
        ),
    ];
    for (title, hint, value, default, field) in vb_rows {
        let max = if title == "Strength" { 4.0 } else { 8.0 };
        let row = adw::SpinRow::builder()
            .title(title)
            .subtitle(format!("{hint} · default {default}"))
            .adjustment(&gtk::Adjustment::new(value as f64, 1.0, max, 1.0, 1.0, 0.0))
            .build();
        let mark = mark.clone();
        row.connect_value_notify(move |r| {
            settings::update(|s| *field(s) = r.value() as u8);
            mark();
        });
        resets.push(Box::new(glib::clone!(
            #[weak]
            row,
            move || row.set_value(default as f64)
        )));
        vb.add_row(&row);
    }
    params.add(&vb);

    for (kind, value) in [(EncoderKind::SvtAv1, cfg.svt_av1_extra.clone()), (EncoderKind::X265, cfg.x265_extra.clone())] {
        let row = adw::EntryRow::builder()
            .title(format!("Extra {} Parameters", kind.label()))
            .text(value)
            .show_apply_button(true)
            .build();
        let mark = mark.clone();
        row.connect_apply(move |r| {
            let text = r.text().to_string();
            settings::update(|s| match kind {
                EncoderKind::SvtAv1 => s.svt_av1_extra = text.clone(),
                EncoderKind::X265 => s.x265_extra = text.clone(),
                EncoderKind::VaapiAv1 => {}
            });
            // Prikaži očišćen tekst.
            r.set_text(settings::get().extra_params(kind));
            mark();
        });
        resets.push(Box::new(glib::clone!(
            #[weak]
            row,
            move || {
                row.set_text(if kind == EncoderKind::X265 { settings::DEFAULT_X265_EXTRA } else { "" });
                row.emit_by_name::<()>("apply", &[]);
            }
        )));
        params.add(&row);
    }

    let reset = Button::builder().label("Reset to Defaults").valign(Align::Center).css_classes(["flat"]).build();
    reset.connect_clicked(move |_| resets.iter().for_each(|f| f()));
    params.set_header_suffix(Some(&reset));
    params
}

/// Quality: ciljni VMAF pune analize + CRF bez analize po rezoluciji, po enkoderu.
/// „Reset to Defaults“ vraća vrednosti u widgetima (njihovi handleri snimaju).
fn quality_group(cfg: &settings::Settings, mark: Rc<dyn Fn()>) -> adw::PreferencesGroup {
    let quality = group(
        "Quality",
        Some("Full Analysis finds the highest CRF that reaches the target VMAF; without it, the default CRF is used."),
    );
    let mut resets: Vec<Box<dyn Fn()>> = Vec::new();

    let vmaf = adw::SpinRow::builder()
        .title("Target VMAF")
        .subtitle("93 – 95 good · 96 – 97 very good · 98+ close to the source, much larger files")
        .adjustment(&gtk::Adjustment::new(cfg.target_vmaf, settings::VMAF_RANGE.0, settings::VMAF_RANGE.1, 0.5, 1.0, 0.0))
        .digits(1)
        .build();
    {
        let mark = mark.clone();
        vmaf.connect_value_notify(move |r| {
            settings::update(|s| s.target_vmaf = r.value());
            mark();
        });
    }
    resets.push(Box::new(glib::clone!(
        #[weak]
        vmaf,
        move || vmaf.set_value(settings::DEFAULT_TARGET_VMAF)
    )));
    quality.add(&vmaf);

    type Field = fn(&mut settings::Settings) -> &mut u8;
    type CrfRow = (&'static str, &'static str, u8, Field);
    let summary = |kind: EncoderKind, c: &settings::Settings| {
        let (t, hdr) = match kind {
            EncoderKind::SvtAv1 => (c.svt_av1_crf, c.svt_av1_hdr_crf),
            EncoderKind::X265 => (c.x265_crf, c.x265_hdr_crf),
            EncoderKind::VaapiAv1 => (c.vaapi_qp, c.vaapi_hdr_qp),
        };
        let qp = if kind == EncoderKind::VaapiAv1 { " (QP 0–255)" } else { "" };
        format!("SD {} · HD {} · 4K {} · HDR {}{qp} — used without full analysis", t.sd, t.hd, t.uhd, hdr)
    };
    let d = settings::Settings::default();
    let encoders: [(EncoderKind, [CrfRow; 4]); 3] = [
        (
            EncoderKind::SvtAv1,
            [
                ("SD", "Up to 720p", d.svt_av1_crf.sd, |s| &mut s.svt_av1_crf.sd),
                ("HD (1080p)", "Up to 1200 lines", d.svt_av1_crf.hd, |s| &mut s.svt_av1_crf.hd),
                ("4K (2160p)", "Above 1200 lines", d.svt_av1_crf.uhd, |s| &mut s.svt_av1_crf.uhd),
                ("HDR", "HDR10 / HLG / Dolby Vision, any resolution — VMAF does not see banding in HDR", d.svt_av1_hdr_crf, |s| &mut s.svt_av1_hdr_crf),
            ],
        ),
        (
            EncoderKind::X265,
            [
                ("SD", "Up to 720p", d.x265_crf.sd, |s| &mut s.x265_crf.sd),
                ("HD (1080p)", "Up to 1200 lines", d.x265_crf.hd, |s| &mut s.x265_crf.hd),
                ("4K (2160p)", "Above 1200 lines", d.x265_crf.uhd, |s| &mut s.x265_crf.uhd),
                ("HDR", "HDR10 / HLG / Dolby Vision, any resolution — VMAF does not see banding in HDR", d.x265_hdr_crf, |s| &mut s.x265_hdr_crf),
            ],
        ),
        (
            EncoderKind::VaapiAv1,
            [
                ("SD", "Up to 720p", d.vaapi_qp.sd, |s| &mut s.vaapi_qp.sd),
                ("HD (1080p)", "Up to 1200 lines", d.vaapi_qp.hd, |s| &mut s.vaapi_qp.hd),
                ("4K (2160p)", "Above 1200 lines", d.vaapi_qp.uhd, |s| &mut s.vaapi_qp.uhd),
                ("HDR", "HDR10 / HLG / Dolby Vision, any resolution — VMAF does not see banding in HDR", d.vaapi_hdr_qp, |s| &mut s.vaapi_hdr_qp),
            ],
        ),
    ];
    for (kind, fields) in encoders {
        let what = if kind == EncoderKind::VaapiAv1 { "Default QP" } else { "Default CRF" };
        let expander = adw::ExpanderRow::builder().title(format!("{} {what}", kind.label())).subtitle(summary(kind, cfg)).build();
        for (title, hint, default, field) in fields {
            let mut current = cfg.clone();
            let value = *field(&mut current);
            let row = adw::SpinRow::builder()
                .title(title)
                .subtitle(format!("{hint} · default {default}"))
                .adjustment(&gtk::Adjustment::new(value as f64, 1.0, kind.max_crf() as f64, 1.0, 5.0, 0.0))
                .build();
            let mark = mark.clone();
            let weak = expander.downgrade();
            row.connect_value_notify(move |r| {
                settings::update(|s| *field(s) = r.value() as u8);
                if let Some(e) = weak.upgrade() {
                    e.set_subtitle(&summary(kind, &settings::get()));
                }
                mark();
            });
            resets.push(Box::new(glib::clone!(
                #[weak]
                row,
                move || row.set_value(default as f64)
            )));
            expander.add_row(&row);
        }
        quality.add(&expander);
    }

    let reset = Button::builder().label("Reset to Defaults").valign(Align::Center).css_classes(["flat"]).build();
    reset.connect_clicked(move |_| resets.iter().for_each(|f| f()));
    quality.set_header_suffix(Some(&reset));
    quality
}

// ---------------------------------------------------------------- Streams

fn fill_streams_page(page: &adw::PreferencesPage, dialog: &adw::PreferencesDialog, mark: Rc<dyn Fn()>) {
    let cfg = settings::get();

    // Automatski izbor — predlog (Auto) u kartici Tracks.
    let auto = group(
        "Automatic Selection",
        Some(
            "Applied when a video is added; every choice can still be changed in the Tracks tab. \
             Video and fonts are always kept (chapters: see below). If no audio track matches, the default \
             (or first) one is kept.",
        ),
    );
    {
        let mark = mark.clone();
        auto.add(&switch_row(
            "Default Audio Track",
            "Keep the audio track marked as default in the file",
            cfg.auto_select_default_audio,
            move |v| {
                settings::update(|s| s.auto_select_default_audio = v);
                mark();
            },
        ));
    }
    {
        let mark = mark.clone();
        auto.add(&switch_row(
            "Skip Commentary",
            "Never select tracks whose title mentions commentary",
            cfg.auto_select_skip_commentary,
            move |v| {
                settings::update(|s| s.auto_select_skip_commentary = v);
                mark();
            },
        ));
    }
    {
        let mark = mark.clone();
        auto.add(&switch_row(
            "One Audio Track per Language",
            "Keep only the best source track of each language (TrueHD Atmos > TrueHD / DTS-HD MA > E-AC-3 > AC-3)",
            cfg.one_audio_per_language,
            move |v| {
                settings::update(|s| s.one_audio_per_language = v);
                mark();
            },
        ));
    }
    page.add(&auto);

    page.add(&prefs_lists::create_sortable_group(
        dialog,
        ListKind::AutoSelectAudio,
        "Audio Languages",
        "Audio tracks in these languages are kept",
        "None — no audio tracks are kept by language",
        mark.clone(),
    ));
    page.add(&prefs_lists::create_sortable_group(
        dialog,
        ListKind::AutoSelectSubtitle,
        "Subtitle Languages",
        "Subtitle tracks in these languages are kept",
        "None — no subtitles are kept by language",
        mark.clone(),
    ));

    // Oznake traka u izlazu (u mkv-processor-u Processing › Tracks).
    let tracks = group("Tracks", None);
    {
        let mark = mark.clone();
        tracks.add(&switch_row(
            "Remove Video Track Name",
            "Clear the title of the video track in the output",
            cfg.clear_video_track_name,
            move |v| {
                settings::update(|s| s.clear_video_track_name = v);
                mark();
            },
        ));
    }
    {
        let mark = mark.clone();
        tracks.add(&switch_row(
            "Default Audio Fallback",
            "Mark the first kept audio track as default when none is marked",
            cfg.fallback_default_audio,
            move |v| {
                settings::update(|s| s.fallback_default_audio = v);
                mark();
            },
        ));
    }
    // Atmos: kopija čuva objekte (veliko), Opus ih gubi (ostaje 7.1 osnova).
    let atmos = combo_row(
        "Atmos Tracks",
        "Copy keeps the Atmos objects (large); Opus keeps only the 7.1 bed",
        &["Copy Original", "Convert to Opus"],
        u32::from(cfg.atmos_to_opus),
    );
    {
        let mark = mark.clone();
        atmos.connect_selected_notify(move |r| {
            settings::update(|s| s.atmos_to_opus = r.selected() == 1);
            mark();
        });
    }
    tracks.add(&atmos);
    page.add(&tracks);

    // Poglavlja (korisnik 2026-11-28: „gde je opcija da biramo da li ih prenosimo?“) —
    // predlog za red Chapters u kartici Tracks.
    let chapters = group("Chapters", Some("Suggestion for the Chapters row in the Tracks tab."));
    {
        let mark = mark.clone();
        chapters.add(&switch_row(
            "Keep Chapters",
            "Copy the chapters of the source to the output",
            cfg.keep_chapters,
            move |v| {
                settings::update(|s| s.keep_chapters = v);
                mark();
            },
        ));
    }
    let intervals = settings::CHAPTER_INTERVALS;
    let names: Vec<String> =
        intervals.iter().map(|&n| if n == 0 { "Off".to_string() } else { format!("Every {n} minutes") }).collect();
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let create = combo_row(
        "Create Chapters When Missing",
        "Sources without chapters get evenly spaced ones (Chapter 01, 02…) for skipping in players",
        &refs,
        intervals.iter().position(|&n| n == cfg.create_chapters_minutes).unwrap_or(0) as u32,
    );
    create.connect_selected_notify(move |r| {
        let n = intervals.get(r.selected() as usize).copied().unwrap_or(0);
        settings::update(|s| s.create_chapters_minutes = n);
        mark();
    });
    chapters.add(&create);
    page.add(&chapters);
}

// ---------------------------------------------------------------- Languages

/// Jezici sa redosledom = redosled u meniju Language (kartica Tracks). Dodavanje ide
/// preko podstranice sa pretragom.
fn fill_languages_page(page: &adw::PreferencesPage, dialog: &adw::PreferencesDialog, mark: Rc<dyn Fn()>) {
    page.add(&prefs_lists::create_sortable_group(
        dialog,
        ListKind::Language,
        "Languages",
        "Offered in the Language menu of the Tracks tab, in this order. Drag to reorder.",
        "",
        mark,
    ));
}
