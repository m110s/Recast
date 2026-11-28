//! Kartice posla u centru: **Video** i **Output** (Tracks je u `tracks_page.rs`).
//! Svaka vrednost prikazuje predlog (Auto) i može da se promeni; promenjena vrednost
//! ima „Changed · suggested: …“ u podnaslovu i dugme ↶ koje je vraća na predlog.
//! Izmene idu u `JobSettings` posla u radu (`edit_settings`) i važe pri enkodu.

use std::path::PathBuf;

use adw::{prelude::*, subclass::prelude::*};
use gtk::{glib, glib::clone};

use super::Window;
use crate::{
    encode::{plan, rules},
    media::{MediaInfo, frames::CropRect},
    queue::{
        ItemState, JobGroup,
        settings::{Crop, CropChoice, JobSettings},
    },
    util::format_size,
};

impl Window {
    /// Izmena podešavanja posla u radu (iz kartica). Posao postaje „promenjen“ — zamena
    /// posla pita šta s tim (Add to Queue / Discard).
    pub(super) fn edit_settings(&self, f: impl FnOnce(&mut JobSettings)) {
        // Završen posao: izmena ide u njegovu kopiju (zapis ostaje u redu).
        self.fork_finished_work();
        let Some(group) = self.work() else { return };
        group.update_settings(f);
        if self.work_is_queued() {
            // Izmena ide direktno u posao u redu (red prikazuje nov opis).
            group.refresh_summary();
            self.update_queue_header();
        } else {
            self.imp().work_dirty.set(true);
        }
        self.update_job_bar();
        self.update_output_preview();
        self.imp().preview.refresh_analysis();
    }

    /// Kartice Video / Tracks / Output se grade kad se promeni posao ili kad stigne
    /// ffprobe / analiza crop-a (ne pri svakoj seriji kadrova — gubio bi se fokus).
    pub(super) fn refresh_job_pages(&self, force: bool) {
        let imp = self.imp();
        let Some(group) = self.work() else {
            imp.pages_key.replace(String::new());
            imp.video_bin.set_child(None::<&gtk::Widget>);
            imp.tracks_bin.set_child(None::<&gtk::Widget>);
            imp.output_bin.set_child(None::<&gtk::Widget>);
            imp.tracks.store.replace(None);
            imp.tracks.panel.replace(None);
            imp.output_preview.replace(None);
            return;
        };
        let template = group.template();
        let key = self.job_pages_key(&group);
        if !force && *imp.pages_key.borrow() == key {
            return;
        }
        imp.pages_key.replace(key);

        let Some(info) = template.as_ref().and_then(|t| t.info()) else {
            let error = template.as_ref().is_some_and(|t| t.state() == ItemState::Error);
            for bin in [&imp.video_bin, &imp.tracks_bin, &imp.output_bin] {
                let page = adw::StatusPage::builder()
                    .title(if error { "File Could Not Be Read" } else { "Reading the File…" })
                    .icon_name(if error { "dialog-error-symbolic" } else { "content-loading-symbolic" })
                    .build();
                page.add_css_class("compact");
                bin.set_child(Some(&page));
            }
            return;
        };
        // Crop iz analize (kadrovi) ulazi u podešavanja čim stigne.
        let settings = group.current_settings();
        group.update_settings(|s| {
            s.crop = settings.crop;
            s.detected = settings.detected.clone();
        });

        imp.video_bin.set_child(Some(&self.video_page(&group, &info)));
        imp.tracks_bin.set_child(Some(&self.tracks_page(&group, &info)));
        imp.output_bin.set_child(Some(&self.output_page(&group, &info)));
    }

    /// Stanje posla za koje su kartice izgrađene (vidi `refresh_job_pages`).
    pub(super) fn job_pages_key(&self, group: &JobGroup) -> String {
        let template = group.template();
        format!(
            "{:?}|{}|{}|{:?}",
            group.as_ptr(),
            template.as_ref().is_some_and(|t| t.info().is_some()),
            template.as_ref().map(|t| t.crop()).unwrap_or_default(),
            template.as_ref().map(|t| t.state())
        ) + &format!("|{:?}", group.current_settings().detected)
    }

    // ------------------------------------------------------------ Video

    fn video_page(&self, group: &JobGroup, info: &MediaInfo) -> gtk::Widget {
        let s = group.settings();
        let Some(r) = plan::resolve(info, &s) else {
            return adw::StatusPage::builder().title("No Video Stream").build().upcast();
        };
        let v = &r.video.stream;
        let enc = r.video.encoder;
        let page = adw::PreferencesPage::new();

        // Prvo enkoder — od njega zavisi kodek (AV1 / HEVC) i sve ispod.
        let encoder = adw::PreferencesGroup::builder()
            .title("Encoder")
            .description("Every value starts as a suggestion. A changed value turns blue — ↶ brings the suggestion back.")
            .build();
        let system = self.imp().system.get().cloned();
        let names: Vec<String> = crate::encode::EncoderKind::ALL
            .iter()
            .map(|e| {
                let installed = system.as_ref().is_none_or(|s| match e {
                    crate::encode::EncoderKind::SvtAv1 => s.svtav1,
                    crate::encode::EncoderKind::X265 => s.x265,
                    crate::encode::EncoderKind::VaapiAv1 => s.vaapi_gpu == Some(true),
                });
                let what = e.display_name();
                if installed { what.to_string() } else { format!("{what} (not available)") }
            })
            .collect();
        let name_refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let pos = |e: crate::encode::EncoderKind| crate::encode::EncoderKind::ALL.iter().position(|x| *x == e).unwrap_or(0) as u32;
        // Engine „Auto“: predlog po izvoru, opis kaže zašto.
        let (auto_enc, auto_why) = rules::auto_encoder_why(&s);
        let engine_auto = auto_why.is_some();
        let encoder_row = self.combo_row(
            "Encoder",
            auto_why.unwrap_or("AV1: smallest files, newer players · HEVC: plays almost everywhere · GPU: several times faster"),
            &name_refs,
            pos(auto_enc),
            s.encoder.map(pos),
            |s, v| {
                s.encoder = v.map(|v| crate::encode::EncoderKind::ALL[v as usize]);
                // Vrednosti zavise od enkodera — nazad na predlog novog enkodera.
                s.crf = None;
                s.preset = None;
                s.tune = None;
                s.film_grain = None;
                s.extra_params = None;
            },
        );
        // Redovi ispod zavise od enkodera — kartica iznova, posle zatvaranja popover-a.
        encoder_row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                glib::idle_add_local_once(clone!(
                    #[weak]
                    win,
                    move || win.refresh_job_pages(true)
                ));
            }
        ));
        encoder.add(&encoder_row);
        page.add(&encoder);

        let quality = adw::PreferencesGroup::builder().title("Quality").build();
        let res = {
            let (w, h) = r.video.out_size();
            plan::res_label(w, h)
        };
        let hw = enc.is_hw();
        // Engine „Auto“: ručna vrednost (QP / CRF, preset, …) važi za OVAJ enkoder — zato ga
        // zaključava, da ga kasnije merenje šuma ili Preferences ne promene ispod nje.
        let pin = move |s: &mut JobSettings, set: bool| {
            if set && engine_auto && s.encoder.is_none() {
                s.encoder = Some(enc);
            }
        };
        let crf_why = if hw && rules::found_crf(enc, v, &s.detected).is_none() {
            if rules::is_hdr(v) {
                "Constant quality (QP 0–255) · lower = better quality, bigger file · HDR value from Preferences".to_string()
            } else {
                format!("Constant quality (QP 0–255) · lower = better quality, bigger file · suggested for {res}")
            }
        } else if rules::found_crf(enc, v, &s.detected).is_some() {
            format!("Lower = better quality, bigger file · from full analysis (VMAF {})", crate::util::vmaf_label(rules::target_vmaf()))
        } else if rules::is_hdr(v) {
            "Lower = better quality, bigger file · HDR value from Preferences (VMAF does not see banding in HDR, so there is no full analysis)".to_string()
        } else {
            format!("Lower = better quality, bigger file · suggested for {res} (Full Analysis in Overview finds it by quality)")
        };
        quality.add(&self.spin_row(
            if hw { "QP" } else { "CRF" },
            &crf_why,
            (0.0, enc.max_crf() as f64, 1.0),
            rules::auto_crf(enc, v, &s.detected, r.video.tier_height()) as f64,
            s.crf.map(f64::from),
            move |s, v| {
                s.crf = v.map(|v| v as u8);
                pin(s, v.is_some());
            },
        ));
        match enc.preset_names() {
            None => quality.add(&self.spin_row(
                "Preset",
                "Lower = slower and slightly better · 4–6 is the usual range",
                (0.0, enc.max_preset() as f64, 1.0),
                rules::default_preset(enc) as f64,
                s.preset.map(f64::from),
                move |s, v| {
                    s.preset = v.map(|v| v as u8);
                    pin(s, v.is_some());
                },
            )),
            Some(names) => quality.add(&self.combo_row(
                "Preset",
                if hw {
                    "Quality: about 3% smaller at the same quality, 2–2.5× slower (still faster than SVT-AV1)"
                } else {
                    "Slower = smaller file at the same quality"
                },
                names,
                rules::default_preset(enc) as u32,
                s.preset.map(u32::from),
                move |s, v| {
                    s.preset = v.map(|v| v as u8);
                    pin(s, v.is_some());
                },
            )),
        }
        if enc.has_film_grain() {
            let grain_why = match s.detected.noise {
                Some(n) => format!("Grain synthesis, 0 = off · from noise measurement: {}", n.label().to_lowercase()),
                None => "Grain synthesis, 0 = off · suggestion comes with the noise measurement".to_string(),
            };
            quality.add(&self.spin_row(
                "Film Grain",
                &grain_why,
                (0.0, 50.0, 1.0),
                rules::auto_film_grain(&s.detected) as f64,
                s.film_grain.map(f64::from),
                move |s, v| {
                    s.film_grain = v.map(|v| v as u8);
                    pin(s, v.is_some());
                },
            ));
        }
        if !enc.tunes().is_empty() {
            quality.add(&self.combo_row(
                "Tune",
                match enc {
                    crate::encode::EncoderKind::X265 => "Grain keeps film grain; Animation for cartoons",
                    _ => "VQ looks sharper to the eye; PSNR / SSIM optimize for metrics",
                },
                enc.tunes(),
                rules::auto_tune(enc, &s.detected) as u32,
                s.tune.map(u32::from),
                move |s, v| {
                    s.tune = v.map(|v| v as u8);
                    pin(s, v.is_some());
                },
            ));
        }
        if enc == crate::encode::EncoderKind::SvtAv1 {
            let cfg = crate::settings::get();
            quality.add(&self.combo_row(
                "Variance Boost",
                "More bits for low-contrast areas — removes banding in gradients, fog and dark scenes · about +50–70% size",
                &["Off", "On"],
                u32::from(cfg.variance_boost),
                s.variance_boost.map(u32::from),
                |s, v| s.variance_boost = v.map(|v| v == 1),
            ));
            quality.add(&self.spin_row(
                "Variance Boost Strength",
                "1 smooth / animation · 2 most films · 3 high-contrast mix (horror, thrillers) · 4 extreme",
                (1.0, 4.0, 1.0),
                cfg.variance_boost_strength as f64,
                s.vb_strength.map(f64::from),
                |s, v| s.vb_strength = v.map(|v| v as u8),
            ));
            quality.add(&self.spin_row(
                "Variance Octile",
                "How much of a block must be low-contrast to boost it · lower = more blocks, bigger file · 4–7 recommended",
                (1.0, 8.0, 1.0),
                cfg.variance_octile as f64,
                s.vb_octile.map(f64::from),
                |s, v| s.vb_octile = v.map(|v| v as u8),
            ));
        }
        let extra_auto = crate::settings::get().extra_params(enc).to_string();
        if hw {
            let note = adw::ActionRow::builder().title("GPU Encoder").build();
            note.set_use_markup(false);
            note.set_subtitle("Encoded on the graphics card (VAAPI) — no film grain synthesis, Variance Boost or extra parameters; frames are decoded and cropped on the CPU");
            align_info_row(&note);
            quality.add(&note);
        } else {
            quality.add(&self.entry_row(
            &format!("Extra {} Parameters (key=value:key=value)", enc.label()),
            &extra_auto,
            s.extra_params.clone(),
            None,
            move |s, v| {
                pin(s, v.is_some());
                s.extra_params = v;
            },
        ));
        }
        page.add(&quality);

        let picture = adw::PreferencesGroup::builder().title("Picture").build();
        picture.add(&self.combo_row(
            "Bit Depth",
            if rules::is_hdr(v) {
                "10-bit compresses better and avoids banding · HDR in 8-bit will show banding"
            } else {
                "10-bit compresses better and avoids banding, also for 8-bit sources"
            },
            &["10-bit", "8-bit"],
            if rules::DEFAULT_TEN_BIT { 0 } else { 1 },
            s.ten_bit.map(|t| if t { 0 } else { 1 }),
            |s, v| s.ten_bit = v.map(|v| v == 0),
        ));
        picture.add(&self.spin_row(
            "Keyframe Interval",
            "Seconds between keyframes (seeking precision vs. size)",
            (1.0, 20.0, 1.0),
            rules::DEFAULT_KEYINT_SECS as f64,
            s.keyint_secs.map(f64::from),
            |s, v| s.keyint_secs = v.map(|v| v as u32),
        ));
        let deint_why = match s.detected.interlace {
            Some(i) => format!("bwdif · source: {}", i.label().to_lowercase()),
            None => "bwdif · suggestion comes with the interlace check".to_string(),
        };
        picture.add(&self.combo_row(
            "Deinterlace",
            &deint_why,
            &["Off", "On"],
            u32::from(rules::auto_deinterlace(&s.detected)),
            s.deinterlace.map(u32::from),
            |s, v| s.deinterlace = v.map(|v| v == 1),
        ));
        self.add_crop_rows(&picture, group, info, &s);
        self.add_resolution_row(&picture, &r.video, &s);
        let hdr = adw::ActionRow::builder()
            .title("HDR")
            .subtitle(if v.hdr.transfer.is_some() {
                format!(
                    "HDR10 — color, mastering display and MaxCLL are copied to the output · {} from the HDR value in Preferences",
                    enc.quality_name()
                )
            } else {
                "SDR source".to_string()
            })
            .build();
        align_info_row(&hdr);
        picture.add(&hdr);
        if let Some(dvc) = &v.hdr.dolby_vision {
            // Zadržavanje DV (korisnik 2026-11-28: podrazumevano isključeno, uključuje se
            // ručno po poslu): SVT-AV1 + HEVC izvor + dovi_tool.
            // Engine „Auto“ prelazi na SVT-AV1 kad se uključi Keep Dolby Vision.
            let dv_auto = engine_auto && s.encoder.is_none();
            let encoder = if dv_auto { crate::encode::EncoderKind::SvtAv1 } else { enc };
            let dovi_tool = system.as_ref().is_none_or(|s| s.dovi_tool);
            let blocked = if encoder == crate::encode::EncoderKind::X265 {
                Some("Only HDR10 with x265 for now — Dolby Vision is kept only with SVT-AV1")
            } else if encoder != crate::encode::EncoderKind::SvtAv1 {
                Some("Only HDR10 with the GPU encoder — Dolby Vision is kept only with SVT-AV1")
            } else if v.codec != "hevc" {
                Some("Only HDR10 — Dolby Vision can be kept only from an HEVC source")
            } else if v.fps_rational.is_none() {
                Some("Only HDR10 — the frame rate of the source is unknown")
            } else if !dovi_tool {
                Some("Only HDR10 — keeping Dolby Vision needs dovi_tool (sudo pacman -S dovi-tool)")
            } else {
                None
            };
            match blocked {
                Some(why) => {
                    let dv = adw::ActionRow::builder().title("Dolby Vision").build();
                    dv.set_use_markup(false);
                    dv.set_subtitle(why);
                    align_info_row(&dv);
                    picture.add(&dv);
                }
                None => {
                    let hint = match (dvc.profile, dvc.has_el) {
                        (5, _) => "P5 → AV1 DV P10.0: no HDR10 base — plays correctly only with Dolby Vision",
                        (7, true) => "P7 → AV1 DV P10.1 (HDR10 compatible): RPU converted like P8.1, enhancement layer dropped",
                        _ => "→ AV1 DV P10.1 (HDR10 compatible); players without AV1 Dolby Vision play HDR10",
                    };
                    let hint = if dv_auto && enc.is_hw() { format!("{hint} · Auto switches to SVT-AV1") } else { hint.to_string() };
                    let dv = self.combo_row(
                        "Dolby Vision",
                        &hint,
                        &["HDR10 Only", "Keep Dolby Vision"],
                        0,
                        s.dolby_vision.map(u32::from),
                        |s, v| s.dolby_vision = v.map(|v| v == 1),
                    );
                    if dv_auto {
                        // Auto enkoder se menja (GPU ↔ SVT-AV1) — redovi iznad zavise od njega.
                        dv.connect_selected_notify(clone!(
                            #[weak(rename_to = win)]
                            self,
                            move |_| {
                                glib::idle_add_local_once(clone!(
                                    #[weak]
                                    win,
                                    move || win.refresh_job_pages(true)
                                ));
                            }
                        ));
                    }
                    picture.add(&dv);
                }
            }
        }
        page.add(&picture);

        page.upcast()
    }

    /// Crop: Auto (analiza) / None / Custom; za Custom margine u pikselima (parne).
    fn add_crop_rows(&self, group: &adw::PreferencesGroup, job: &JobGroup, info: &MediaInfo, s: &JobSettings) {
        let Some(v) = info.primary_video() else { return };
        let (w, h) = (v.width, v.height);
        let auto = plan::auto_crop(v, s);
        let auto_text = match (s.crop, auto) {
            (Crop::Detect, _) => "Auto: detected before encoding (frames not analyzed yet)".to_string(),
            (_, Some(c)) => format!("Auto: {}×{} from frame analysis", c.w, c.h),
            _ => "Auto: no black bars found".to_string(),
        };
        let current = match s.crop_choice {
            None => 0,
            Some(CropChoice::Off) => 1,
            Some(CropChoice::Custom(_)) => 2,
        };
        let row = adw::ComboRow::builder()
            .title("Crop")
            .model(&gtk::StringList::new(&["Auto", "None", "Custom"]))
            .selected(current)
            .use_subtitle(false)
            .build();
        row.set_use_markup(false);
        row.set_subtitle(&auto_text);
        align_info_row(row.upcast_ref());

        // Margine za Custom: polazna vrednost je predlog analize.
        let start = match s.crop_choice {
            Some(CropChoice::Custom(c)) => c,
            _ => auto.unwrap_or(CropRect { w, h, x: 0, y: 0 }),
        };
        let (t0, b0, l0, r0) = start.margins(w, h);
        let margins: Vec<adw::SpinRow> = [("Top", t0, h), ("Bottom", b0, h), ("Left", l0, w), ("Right", r0, w)]
            .into_iter()
            .map(|(name, value, max)| {
                let r = adw::SpinRow::with_range(0.0, (max / 2) as f64, 2.0);
                r.set_title(&format!("    {name}"));
                r.set_subtitle("pixels removed");
                r.set_value(value as f64);
                r.set_visible(current == 2);
                align_info_row(r.upcast_ref());
                r
            })
            .collect();
        let apply_custom = clone!(
            #[weak(rename_to = win)]
            self,
            #[strong]
            margins,
            move || {
                let m: Vec<u32> = margins.iter().map(|r| r.value() as u32).collect();
                let (t, b, l, r) = (m[0], m[1], m[2], m[3]);
                if t + b >= h || l + r >= w {
                    return;
                }
                let rect = CropRect { w: w - l - r, h: h - t - b, x: l, y: t };
                win.edit_settings(|s| s.crop_choice = Some(CropChoice::Custom(rect)));
            }
        );
        for m in &margins {
            let apply = apply_custom.clone();
            m.connect_value_notify(move |_| apply());
        }
        row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            #[strong]
            margins,
            #[strong]
            apply_custom,
            move |row| {
                let sel = row.selected();
                for m in &margins {
                    m.set_visible(sel == 2);
                }
                match sel {
                    0 => win.edit_settings(|s| s.crop_choice = None),
                    1 => win.edit_settings(|s| s.crop_choice = Some(CropChoice::Off)),
                    _ => apply_custom(),
                }
            }
        ));
        let _ = job;
        group.add(&row);
        for m in &margins {
            group.add(m);
        }
    }

    /// Resolution: Source (1:1) ili manja klasa — samo naniže, posle crop-a. Bez manjih
    /// klasa (SD izvor) red se ne prikazuje.
    fn add_resolution_row(&self, group: &adw::PreferencesGroup, v: &plan::ResolvedVideo, s: &JobSettings) {
        let (cw, ch) = v.cropped_size();
        let classes: Vec<u32> = plan::SCALE_CLASSES.iter().copied().filter(|&c| plan::scaled_size(cw, ch, c).is_some()).collect();
        if classes.is_empty() {
            return;
        }
        let mut names = vec![format!("Source ({})", plan::res_label(cw, ch))];
        names.extend(classes.iter().map(|c| format!("{c}p")));
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let current = s.scale.and_then(|c| classes.iter().position(|x| *x == c)).map(|i| i as u32 + 1);
        let hint = match v.scale {
            Some((w, h)) => format!("Downscale only, after crop (Lanczos) · {cw}×{ch} → {w}×{h} · smaller file, less detail"),
            None => format!("Downscale only, after crop (Lanczos) · now {cw}×{ch}, the same as the source"),
        };
        let row = self.combo_row("Resolution", &hint, &refs, 0, current, move |s, v| {
            s.scale = v.map(|v| classes[v as usize - 1]);
        });
        // Opis (nova veličina), predlog CRF / QP po rezoluciji i procena zavise od izbora.
        row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            move |_| {
                glib::idle_add_local_once(clone!(
                    #[weak]
                    win,
                    move || win.refresh_job_pages(true)
                ));
            }
        ));
        group.add(&row);
    }

    // ------------------------------------------------------------ Output

    fn output_page(&self, group: &JobGroup, info: &MediaInfo) -> gtk::Widget {
        let s = group.settings();
        let input = info.path.clone();
        let page = adw::PreferencesPage::new();

        let location = adw::PreferencesGroup::builder()
            .title("Output")
            .description("The original file is never modified or deleted.")
            .build();

        // Folder: predlog iz Preferences › Output (podrazumevano folder izvora).
        // Putanje su u jednom redu (elipsa u sredini), cela putanja u tooltip-u.
        let auto_dir = plan::output_dir(&input, &JobSettings::default());
        let folder = adw::ActionRow::builder().title("Folder").use_markup(false).build();
        set_path_subtitle(&folder, &plan::output_dir(&input, &s).to_string_lossy());
        let choose = gtk::Button::builder().label("Choose…").valign(gtk::Align::Center).build();
        let reset = reset_button(&format!("Back to the suggestion: {}", auto_dir.display()));
        show_reset(&reset, s.output_dir.is_some());
        // ↶ levo od Choose… (mesto rezervisano) — Choose… je uvek uz desnu ivicu.
        folder.add_suffix(&reset);
        folder.add_suffix(&choose);
        choose.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            folder,
            #[weak]
            reset,
            #[strong]
            input,
            move |_| {
                glib::spawn_future_local(clone!(
                    #[weak]
                    win,
                    #[weak]
                    folder,
                    #[weak]
                    reset,
                    #[strong]
                    input,
                    async move {
                        let dialog = gtk::FileDialog::builder().title("Output Folder").modal(true).build();
                        if let Some(dir) = input.parent() {
                            dialog.set_initial_folder(Some(&gtk::gio::File::for_path(dir)));
                        }
                        if let Ok(f) = dialog.select_folder_future(Some(&win)).await {
                            if let Some(p) = f.path() {
                                set_path_subtitle(&folder, &p.to_string_lossy());
                                show_reset(&reset, true);
                                win.edit_settings(|s| s.output_dir = Some(p));
                            }
                        }
                    }
                ));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            folder,
            #[strong]
            auto_dir,
            move |b| {
                set_path_subtitle(&folder, &auto_dir.to_string_lossy());
                show_reset(b, false);
                win.edit_settings(|s| s.output_dir = None);
            }
        ));
        location.add(&folder);

        // Ime fajla (bez .mkv): predlog je šablon iz Preferences sa podešavanjima posla
        // („The.Rings.Of.Power.S01E01.2160p.HDR.AV1.Opus.7.1.m110s“).
        let auto_name = plan::output_name(info, &JobSettings { file_name: None, ..s.clone() });
        self.imp().output_auto_name.replace(auto_name.clone());
        location.add(&self.entry_row(
            "File Name",
            &auto_name,
            s.file_name.clone(),
            Some(".mkv"),
            |s, v| s.file_name = v,
        ));

        let preview = adw::ActionRow::builder().title("Output File").use_markup(false).build();
        location.add(&preview);
        self.imp().output_preview.replace(Some(preview));
        self.update_output_preview();
        page.add(&location);

        let container = adw::PreferencesGroup::builder().title("Container").build();
        container.add(&adw::ActionRow::builder().title("Format").subtitle("Matroska (MKV)").build());
        container.add(&self.entry_row(
            "Title",
            info.title.as_deref().unwrap_or(""),
            s.container_title.clone(),
            None,
            |s, v| s.container_title = v,
        ));
        container.add(
            &adw::ActionRow::builder()
                .title("Chapters, Attachments, Tags")
                .subtitle(format!(
                    "Copied from the source · {} chapter{}",
                    info.chapters,
                    if info.chapters == 1 { "" } else { "s" }
                ))
                .build(),
        );
        page.add(&container);

        // Procena: audio je poznat, video tek posle enkoda (CRF pretraga dolazi kasnije).
        if let (Some(r), Some(d)) = (plan::resolve(info, &s), info.duration) {
            let audio: u64 = r
                .audio
                .iter()
                .filter(|a| a.keep)
                .map(|a| match a.codec {
                    crate::queue::settings::AudioCodec::Opus => (a.bitrate as f64 * 1000.0 / 8.0 * d) as u64,
                    _ => a.stream.bit_rate.map(|b| (b as f64 / 8.0 * d) as u64).unwrap_or(0),
                })
                .sum();
            let size = adw::PreferencesGroup::builder().title("Size").build();
            size.add(
                &adw::ActionRow::builder()
                    .title("Source")
                    .subtitle(info.size.map(format_size).unwrap_or_else(|| "unknown".into()))
                    .build(),
            );
            size.add(
                &adw::ActionRow::builder()
                    .title("Audio in the Output")
                    .subtitle(format!("≈ {} (video size is known after encoding)", format_size(audio)))
                    .build(),
            );
            page.add(&size);
        }
        page.upcast()
    }

    /// Puna putanja izlaza u Output kartici (posle izmene foldera / imena).
    pub(super) fn update_output_preview(&self) {
        let Some(row) = self.imp().output_preview.borrow().clone() else { return };
        let Some(group) = self.work() else { return };
        let Some(info) = group.template().and_then(|t| t.info()) else { return };
        let s = group.settings();
        // Predlog imena zavisi od enkodera, rezolucije, audia… — kad se promeni (izmena u
        // drugoj kartici), kartica Output se gradi iznova da red File Name pokaže novi.
        if s.file_name.is_none() {
            let auto = plan::output_name(&info, &s);
            if *self.imp().output_auto_name.borrow() != auto {
                self.imp().output_bin.set_child(Some(&self.output_page(&group, &info)));
                return;
            }
        }
        let path: PathBuf = plan::output_path(&info, &s);
        set_path_subtitle(&row, &path.to_string_lossy());
    }

    // ------------------------------------------------------------ gradivni redovi

    /// Broj sa predlogom: vrednost jednaka predlogu = Auto (`None`).
    pub(super) fn spin_row(
        &self,
        title: &str,
        hint: &str,
        (min, max, step): (f64, f64, f64),
        auto: f64,
        current: Option<f64>,
        apply: impl Fn(&mut JobSettings, Option<f64>) + Clone + 'static,
    ) -> adw::SpinRow {
        let row = adw::SpinRow::with_range(min, max, step);
        row.set_title(title);
        row.set_value(current.unwrap_or(auto));
        let reset = reset_button(&format!("Back to the suggestion ({auto})"));
        row.add_suffix(&reset);
        fixed_suffix(&reset);
        let hint = hint.to_owned();
        let update = move |row: &adw::SpinRow, reset: &gtk::Button| {
            let changed = row.value() != auto;
            show_reset(reset, changed);
            set_auto_subtitle(row.upcast_ref(), changed, &format!("{auto}"), &hint);
        };
        update(&row, &reset);
        row.connect_value_notify(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            reset,
            #[strong]
            update,
            move |row| {
                update(row, &reset);
                let v = row.value();
                let apply = apply.clone();
                win.edit_settings(move |s| apply(s, (v != auto).then_some(v)));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            move |_| row.set_value(auto)
        ));
        row
    }

    /// Izbor sa predlogom: izbor jednak predlogu = Auto (`None`).
    pub(super) fn combo_row(
        &self,
        title: &str,
        hint: &str,
        items: &[&str],
        auto: u32,
        current: Option<u32>,
        apply: impl Fn(&mut JobSettings, Option<u32>) + Clone + 'static,
    ) -> adw::ComboRow {
        let row = adw::ComboRow::builder()
            .title(title)
            .model(&gtk::StringList::new(items))
            .use_subtitle(false)
            .build();
        // Izabrana vrednost i meni bez skraćivanja (kao u mkv-processor-u).
        super::tracks_page::set_combo_factories(&row, |s| s.to_string());
        row.set_selected(current.unwrap_or(auto));
        let reset = reset_button(&format!("Back to the suggestion ({})", items[auto as usize]));
        row.add_suffix(&reset);
        fixed_suffix(&reset);
        let (hint, auto_label) = (hint.to_owned(), items[auto as usize].to_owned());
        let update = move |row: &adw::ComboRow, reset: &gtk::Button| {
            let changed = row.selected() != auto;
            show_reset(reset, changed);
            set_auto_subtitle(row.upcast_ref(), changed, &auto_label, &hint);
        };
        update(&row, &reset);
        row.connect_selected_notify(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            reset,
            #[strong]
            update,
            move |row| {
                update(row, &reset);
                let v = row.selected();
                let apply = apply.clone();
                win.edit_settings(move |s| apply(s, (v != auto).then_some(v)));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            move |_| row.set_selected(auto)
        ));
        row
    }

    /// Tekst sa predlogom: tekst jednak predlogu (ili prazan) = Auto (`None`).
    pub(super) fn entry_row(
        &self,
        title: &str,
        auto: &str,
        current: Option<String>,
        suffix: Option<&str>,
        apply: impl Fn(&mut JobSettings, Option<String>) + Clone + 'static,
    ) -> adw::EntryRow {
        let row = adw::EntryRow::builder().title(title).build();
        row.set_text(current.as_deref().unwrap_or(auto));
        if let Some(sfx) = suffix {
            row.add_suffix(&gtk::Label::builder().label(sfx).css_classes(["dim-label"]).build());
        }
        let reset = reset_button(&if auto.is_empty() {
            "Back to the source (empty)".to_string()
        } else {
            format!("Back to the suggestion: {auto}")
        });
        // ↶ bez rezervisanog mesta (korisnik 2026-11-28): olovka i „.mkv“ su uz desnu
        // ivicu; ↶ se pojavi iza njih tek kad je tekst promenjen.
        reset.set_visible(current.as_deref().is_some_and(|c| c != auto));
        row.add_suffix(&reset);
        let auto = auto.to_owned();
        row.connect_changed(clone!(
            #[weak(rename_to = win)]
            self,
            #[weak]
            reset,
            #[strong]
            auto,
            move |row| {
                let text = row.text().to_string();
                let changed = text != auto;
                reset.set_visible(changed);
                let apply = apply.clone();
                win.edit_settings(move |s| apply(s, changed.then_some(text)));
            }
        ));
        reset.connect_clicked(clone!(
            #[weak]
            row,
            #[strong]
            auto,
            move |_| row.set_text(&auto)
        ));
        row
    }
}

/// ↶ — vraća vrednost na predlog (vidljivo samo kad je vrednost promenjena).
pub(super) fn reset_button(tooltip: &str) -> gtk::Button {
    gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text(tooltip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build()
}

/// Širina dela reda desno od opisa (vrednost + mesto za ↶). Opisi svih redova kartice
/// Video se završavaju na istoj tački, a ↶ ima rezervisano mesto — kad se pojavi, ništa
/// se ne pomera (korisnik 2026-11-27).
const SUFFIX_WIDTH: i32 = 190;

/// ↶ vidljivo / nevidljivo bez promene rasporeda (mesto ostaje rezervisano).
pub(super) fn show_reset(reset: &gtk::Button, show: bool) {
    reset.set_opacity(if show { 1.0 } else { 0.0 });
    reset.set_can_target(show);
    reset.set_focusable(show);
}

/// Deo reda sa vrednošću (`suffixes` u AdwActionRow — tu su i unutrašnji widgeti
/// AdwSpinRow / AdwComboRow) dobija stalnu širinu. ↶ je PRVI u tom delu — odmah na
/// kraju teksta opisa — a vrednost je uvek uz desnu ivicu reda (korisnik 2026-11-28).
/// `reset` mora već biti dodat u red (`add_suffix`).
pub(super) fn fixed_suffix(reset: &gtk::Button) {
    let Some(suffixes) = reset.parent() else { return };
    // Eksplicitno: hexpand dece (SpinButton) se ne prenosi na deo sa vrednošću.
    suffixes.set_hexpand(false);
    suffixes.set_width_request(SUFFIX_WIDTH);
    // Blok sa naslovom / opisom uzima SAV višak širine — inače, kad je opis kratak
    // (manji font), višak ostane na kraju reda i vrednost se odmakne od ivice („rupa“).
    if let Some(title) = suffixes.prev_sibling().filter(|w| w.has_css_class("title")) {
        title.set_hexpand(true);
    }
    if let Some(b) = suffixes.downcast_ref::<gtk::Box>() {
        b.reorder_child_after(reset, None::<&gtk::Widget>);
    }
    if let Some(value) = reset.next_sibling() {
        value.set_hexpand(true);
        value.set_halign(gtk::Align::End);
    }
}

/// Red bez vrednosti (opis) u kartici Video: isto mesto desno kao redovi sa vrednošću.
fn align_info_row(row: &adw::ActionRow) {
    let placeholder = reset_button("");
    show_reset(&placeholder, false);
    row.add_suffix(&placeholder);
    fixed_suffix(&placeholder);
}

/// Putanja u jednom redu (elipsa u sredini), cela u tooltip-u.
fn set_path_subtitle(row: &adw::ActionRow, path: &str) {
    row.set_subtitle_lines(1);
    row.set_subtitle(path);
    row.set_tooltip_text(Some(path));
    // AdwActionRow skraća na kraju; za putanju je bolja sredina (vidi se i ime).
    fn find_subtitle(w: &gtk::Widget) -> Option<gtk::Label> {
        let mut child = w.first_child();
        while let Some(c) = child {
            if let Some(l) = c.downcast_ref::<gtk::Label>().filter(|l| l.has_css_class("subtitle")) {
                return Some(l.clone());
            }
            if let Some(l) = find_subtitle(&c) {
                return Some(l);
            }
            child = c.next_sibling();
        }
        None
    }
    if let Some(l) = find_subtitle(row.upcast_ref()) {
        l.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    }
}

/// Opis je ISTI u oba stanja (korisnik 2026-11-28: promena ne sme da prelomi tekst u
/// drugi red); promenjena vrednost = opis u accent boji (`changed-row`) + ↶, čiji
/// tooltip kaže predlog („Back to the suggestion (5)“).
pub(super) fn set_auto_subtitle(row: &adw::PreferencesRow, changed: bool, _auto: &str, hint: &str) {
    if let Some(r) = row.downcast_ref::<adw::ActionRow>() {
        // Bez markup-a: apostrof i `&` se prikazuju kako jesu.
        r.set_use_markup(false);
        if r.subtitle().as_deref() != Some(hint) {
            r.set_subtitle(hint);
        }
    }
    if changed {
        row.add_css_class("changed-row");
    } else {
        row.remove_css_class("changed-row");
    }
}
