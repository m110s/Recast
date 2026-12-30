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
    media::{MediaInfo, analysis::Estimate, frames::CropRect, probe::Transfer},
    queue::{
        ItemState, JobGroup,
        settings::{AudioCodec, Chapters, Container, Crop, CropChoice, JobSettings},
    },
    util::{format_bitrate, format_duration, format_fps, format_size},
};

/// Kartice posla koje se grade u kodu (imena strana u `view_stack`).
pub(super) const JOB_PAGES: [&str; 3] = ["video", "tracks", "output"];

impl Window {
    /// Izmena podešavanja posla u radu (iz kartica) — upisuje se u posao odmah (lista
    /// Videos ga čuva, red dobija oznaku „Edited“).
    pub(super) fn edit_settings(&self, f: impl FnOnce(&mut JobSettings)) {
        // Posao iz reda: izmena ide u njegovu kopiju (posao u redu se ne menja).
        self.fork_queued_work();
        let Some(group) = self.work() else { return };
        group.update_settings(f);
        if self.work_is_queued() {
            // Izmena ide direktno u posao u redu (red prikazuje nov opis).
            group.refresh_summary();
            self.update_queue_header();
        }
        self.refresh_video_rows();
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
            imp.pages_stale.borrow_mut().clear();
            return;
        };
        let template = group.template();
        let key = self.job_pages_key(&group);
        if !force && *imp.pages_key.borrow() == key {
            return;
        }
        imp.pages_key.replace(key);

        if template.as_ref().and_then(|t| t.info()).is_none() {
            let error = template.as_ref().is_some_and(|t| t.state() == ItemState::Error);
            for bin in [&imp.video_bin, &imp.tracks_bin, &imp.output_bin] {
                let page = adw::StatusPage::builder()
                    .title(if error { "File Could Not Be Read" } else { "Reading the File…" })
                    .icon_name(if error { "dialog-error-symbolic" } else { "content-loading-symbolic" })
                    .build();
                page.add_css_class("compact");
                bin.set_child(Some(&page));
            }
            imp.pages_stale.borrow_mut().clear();
            return;
        }
        // Crop iz analize (kadrovi) ulazi u podešavanja čim stigne.
        let settings = group.current_settings();
        group.update_settings(|s| {
            s.crop = settings.crop;
            s.detected = settings.detected.clone();
        });

        // Gradi se samo kartica koja se vidi; ostale kad se prikažu (`build_stale_page`).
        imp.pages_stale.replace(JOB_PAGES.to_vec());
        imp.output_preview.replace(None);
        if let Some(name) = imp.view_stack.visible_child_name() {
            self.build_stale_page(&name);
        }
    }

    /// Gradi karticu posla ako nije izgrađena za trenutno stanje (pri prikazu kartice).
    pub(super) fn build_stale_page(&self, name: &str) {
        let imp = self.imp();
        let Some(page) = JOB_PAGES.iter().copied().find(|p| *p == name) else { return };
        if !imp.pages_stale.borrow().contains(&page) {
            return;
        }
        let Some(group) = self.work() else { return };
        let Some(info) = group.template().and_then(|t| t.info()) else { return };
        imp.pages_stale.borrow_mut().retain(|p| *p != page);
        let child = match page {
            "video" => self.video_page(&group, &info),
            "tracks" => self.tracks_page(&group, &info),
            _ => self.output_page(&group, &info),
        };
        if imp.pages_locked.get() {
            lock_editors(&child);
        }
        match page {
            "video" => {
                // Ista kartica iznova (Resolution, Remove Source Grain…): skrol ostaje gde je bio.
                // Postavlja se pre prvog rasporeda, pa nema kadra sa vrhom stranice.
                let same = imp.video_page_of.replace(group.as_ptr() as usize) == group.as_ptr() as usize;
                let old = imp.video_bin.child().filter(|_| same).and_then(|c| scrolled_window(&c)).map(|s| s.vadjustment());
                if let (Some(old), Some(new)) = (old, scrolled_window(&child).map(|s| s.vadjustment())) {
                    new.configure(old.value(), old.lower(), old.upper(), old.step_increment(), old.page_increment(), old.page_size());
                }
                imp.video_bin.set_child(Some(&child));
            }
            "tracks" => imp.tracks_bin.set_child(Some(&child)),
            _ => imp.output_bin.set_child(Some(&child)),
        }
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
            .description("Changed values turn blue — ↶ brings the suggestion back")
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
            auto_why.unwrap_or("AV1 smallest · HEVC plays everywhere · GPU fastest"),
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
                s.grain_denoise = None;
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
        tip(
            &encoder_row,
            "SVT-AV1 (AV1): smallest files, needs a newer player\nx265 (HEVC): plays almost everywhere\nVAAPI (GPU, AV1): several times faster, about the same quality on a clean source — no film grain synthesis, Variance Boost or Dolby Vision\n\nAuto: GPU for a clean source, SVT-AV1 for a grainy one or to keep Dolby Vision",
        );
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
        let found = rules::found_crf(enc, v, &s.detected).is_some();
        let denoise = rules::grain_denoise(&s);
        // Zrnast izvor: vrednost iz Preferences + povećanje (`rules::grain_crf_raise`).
        let raise = if found { 0 } else { rules::grain_crf_raise(enc, rules::is_hdr(v), &s.detected, denoise) };
        let base = rules::default_crf(enc, v, r.video.tier_height());
        let crf_why = if raise > 0 {
            format!("Lower = better, bigger file · {base} + {raise} for a grainy source")
        } else if found {
            format!("Lower = better, bigger file · VMAF {} from analysis", crate::util::vmaf_label(rules::target_vmaf()))
        } else if rules::is_hdr(v) {
            "Lower = better, bigger file · HDR default".to_string()
        } else {
            format!("Lower = better, bigger file · default for {res}")
        };
        let mut crf_tip = if hw {
            "Constant quality, QP 0–255. Lower = better quality and a bigger file.".to_string()
        } else {
            "Constant quality. Lower = better quality and a bigger file; about ±6 doubles or halves the size.".to_string()
        };
        crf_tip.push_str(if found {
            "\n\nFound by Full Analysis (Overview) for the target VMAF in Preferences."
        } else if rules::is_hdr(v) {
            "\n\nHDR value from Preferences › Processing › Quality. There is no Full Analysis for HDR: VMAF does not see banding in HDR video."
        } else {
            "\n\nDefault for this resolution from Preferences › Processing › Quality. Full Analysis in Overview finds the value by quality (VMAF)."
        });
        if raise > 0 {
            crf_tip.push_str(&format!("\n\nRaised by {raise} for this source: at a low CRF most of the bits go into encoding the grain itself, while the detail under it stays almost the same."));
        }
        let crf_row = self.spin_row(
            if hw { "QP" } else { "CRF" },
            &crf_why,
            (0.0, enc.max_crf() as f64, 1.0),
            rules::auto_crf(enc, v, &s.detected, denoise, r.video.tier_height()) as f64,
            s.crf.map(f64::from),
            move |s, v| {
                s.crf = v.map(|v| v as u8);
                pin(s, v.is_some());
            },
        );
        tip(&crf_row, &crf_tip);
        quality.add(&crf_row);
        let preset_row: adw::PreferencesRow = match enc.preset_names() {
            None => self.spin_row(
                "Preset",
                "Lower = slower, slightly better · 4–6 usual",
                (0.0, enc.max_preset() as f64, 1.0),
                rules::default_preset(enc) as f64,
                s.preset.map(f64::from),
                move |s, v| {
                    s.preset = v.map(|v| v as u8);
                    pin(s, v.is_some());
                },
            )
            .upcast(),
            Some(names) => self.combo_row(
                "Preset",
                if hw { "Speed is the usual choice" } else { "Slower = smaller file, same quality" },
                names,
                rules::default_preset(enc) as u32,
                s.preset.map(u32::from),
                move |s, v| {
                    s.preset = v.map(|v| v as u8);
                    pin(s, v.is_some());
                },
            )
            .upcast(),
        };
        tip(
            &preset_row,
            if hw {
                "Speed: the fastest mode.\nQuality: about 3% smaller at the same quality, 2–2.5× slower (still faster than SVT-AV1)."
            } else if enc == crate::encode::EncoderKind::X265 {
                "Slower presets give a smaller file at the same quality. slow is a good balance; slower and veryslow take much longer for a few percent."
            } else {
                "Lower = slower and slightly better (smaller file at the same quality). 4–6 is the usual range; each step down is clearly slower for a small gain."
            },
        );
        quality.add(&preset_row);
        if !enc.tunes().is_empty() {
            let x265 = enc == crate::encode::EncoderKind::X265;
            let tune_row = self.combo_row(
                "Tune",
                if x265 { "Grain for film grain · Animation for cartoons" } else { "VQ looks best to the eye" },
                enc.tunes(),
                rules::auto_tune(enc, &s.detected) as u32,
                s.tune.map(u32::from),
                move |s, v| {
                    s.tune = v.map(|v| v as u8);
                    pin(s, v.is_some());
                },
            );
            tip(
                &tune_row,
                if x265 {
                    "None: general use.\nGrain: keeps film grain instead of smoothing it (bigger file).\nAnimation: flat areas and sharp edges of cartoons."
                } else {
                    "VQ: tuned for how the picture looks to the eye — the right choice for watching.\nPSNR, SSIM, MS-SSIM, VMAF: tuned for a metric (for tests).\nIQ: meant for still images."
                },
            );
            quality.add(&tune_row);
        }
        if hw {
            let note = adw::ActionRow::builder().title("GPU Encoder").build();
            note.set_use_markup(false);
            note.set_subtitle("No grain synthesis, Variance Boost or extra parameters");
            tip(&note, "Encoded on the graphics card (VAAPI). It has no film grain synthesis, Variance Boost or extra parameters; frames are decoded and cropped on the CPU.");
            align_info_row(&note);
            quality.add(&note);
        }
        page.add(&quality);

        if enc.has_film_grain() {
            page.add(&self.grain_group(&s, pin));
        }
        if enc == crate::encode::EncoderKind::SvtAv1 {
            page.add(&self.variance_boost_group(&s));
        }
        if !hw {
            let advanced = adw::PreferencesGroup::builder()
                .title("Advanced")
                .description("Only for what has no option above")
                .build();
            let extra_auto = crate::settings::get().extra_params(enc).to_string();
            advanced.add(&self.entry_row(
                &format!("Extra {} Parameters (key=value:key=value)", enc.label()),
                &extra_auto,
                s.extra_params.clone(),
                None,
                move |s, v| {
                    pin(s, v.is_some());
                    s.extra_params = v;
                },
            ));
            page.add(&advanced);
        }

        let picture = adw::PreferencesGroup::builder().title("Picture").build();
        let depth_row = self.combo_row(
            "Bit Depth",
            if rules::is_hdr(v) { "HDR needs 10-bit" } else { "10-bit compresses better" },
            &["10-bit", "8-bit"],
            if rules::DEFAULT_TEN_BIT { 0 } else { 1 },
            s.ten_bit.map(|t| if t { 0 } else { 1 }),
            |s, v| s.ten_bit = v.map(|v| v == 0),
        );
        tip(
            &depth_row,
            if rules::is_hdr(v) {
                "10-bit compresses better and avoids banding. HDR in 8-bit will show banding."
            } else {
                "10-bit compresses better and avoids banding, also for an 8-bit source. 8-bit only for very old players."
            },
        );
        picture.add(&depth_row);
        let keyint_row = self.spin_row(
            "Keyframe Interval",
            "Seconds · shorter = faster seeking",
            (1.0, 20.0, 1.0),
            rules::DEFAULT_KEYINT_SECS as f64,
            s.keyint_secs.map(f64::from),
            |s, v| s.keyint_secs = v.map(|v| v as u32),
        );
        tip(
            &keyint_row,
            "Seconds between keyframes. A player can start only from a keyframe, so a shorter interval seeks faster (TVs, Fire TV) and costs a little size: 4 s is about the same as 10 s for SVT-AV1, about +4% for the GPU.",
        );
        picture.add(&keyint_row);
        let deint_why = match s.detected.interlace {
            Some(i) => format!("bwdif · source: {}", i.label().to_lowercase()),
            None => "bwdif · suggestion comes with the interlace check".to_string(),
        };
        let deint_row = self.combo_row(
            "Deinterlace",
            &deint_why,
            &["Off", "On"],
            u32::from(rules::auto_deinterlace(&s.detected)),
            s.deinterlace.map(u32::from),
            |s, v| s.deinterlace = v.map(|v| v == 1),
        );
        tip(&deint_row, "Interlaced video (TV, DVD) is turned into full frames with the bwdif filter, before cropping. The suggestion comes from the interlace check (idet).");
        picture.add(&deint_row);
        self.add_crop_rows(&picture, group, info, &s);
        self.add_resolution_row(&picture, &r.video, &s);
        let hdr = adw::ActionRow::builder()
            .title("HDR")
            .subtitle(if v.hdr.transfer.is_some() { "HDR10 · metadata copied" } else { "SDR source" })
            .build();
        if v.hdr.transfer.is_some() {
            tip(
                &hdr,
                &format!(
                    "Color, mastering display and MaxCLL / MaxFALL are copied to the output. {} comes from the HDR value in Preferences › Processing › Quality.",
                    enc.quality_name()
                ),
            );
        }
        align_info_row(&hdr);
        picture.add(&hdr);
        if let Some(dvc) = &v.hdr.dolby_vision {
            // Zadržavanje DV (korisnik 2026-11-28: podrazumevano isključeno, uključuje se
            // ručno po poslu): SVT-AV1 + HEVC izvor + dovi_tool.
            // Engine „Auto“ prelazi na SVT-AV1 kad se uključi Keep Dolby Vision.
            let svt = system.as_ref().is_none_or(|s| s.svtav1);
            let dv_auto = engine_auto && s.encoder.is_none() && svt;
            let encoder = if dv_auto { crate::encode::EncoderKind::SvtAv1 } else { enc };
            let dovi_tool = system.as_ref().is_none_or(|s| s.dovi_tool);
            let blocked = if !svt {
                Some(("HDR10 only — SVT-AV1 not available", "Dolby Vision is kept only with SVT-AV1, which is not available (System Check)."))
            } else if encoder == crate::encode::EncoderKind::X265 {
                Some(("HDR10 only with x265", "Dolby Vision is kept only with SVT-AV1 for now."))
            } else if encoder != crate::encode::EncoderKind::SvtAv1 {
                Some(("HDR10 only with the GPU encoder", "Dolby Vision is kept only with SVT-AV1."))
            } else if v.codec != "hevc" {
                Some(("HDR10 only — source is not HEVC", "Dolby Vision can be kept only from an HEVC source."))
            } else if v.fps_rational.is_none() {
                Some(("HDR10 only — frame rate unknown", "Keeping Dolby Vision needs the exact frame rate of the source."))
            } else if !dovi_tool {
                Some(("HDR10 only — dovi_tool missing", "Keeping Dolby Vision needs dovi_tool (sudo pacman -S dovi-tool)."))
            } else if s.container == Some(Container::Mp4) {
                Some(("HDR10 only in MP4", "Dolby Vision is kept only in MKV (Output › Format)."))
            } else {
                None
            };
            match blocked {
                Some((why, long)) => {
                    let dv = adw::ActionRow::builder().title("Dolby Vision").build();
                    dv.set_use_markup(false);
                    dv.set_subtitle(why);
                    tip(&dv, long);
                    align_info_row(&dv);
                    picture.add(&dv);
                }
                None => {
                    let (hint, long) = match (dvc.profile, dvc.has_el) {
                        (5, _) => ("P5 → AV1 DV P10.0", "No HDR10 base layer — plays correctly only on Dolby Vision players."),
                        (7, true) => (
                            "P7 → AV1 DV P10.1",
                            "HDR10 compatible: the RPU is converted like P8.1 and the enhancement layer is dropped. Players without AV1 Dolby Vision play HDR10.",
                        ),
                        _ => ("→ AV1 DV P10.1", "HDR10 compatible: players without AV1 Dolby Vision play HDR10."),
                    };
                    let hint = if dv_auto && enc.is_hw() { format!("{hint} · Auto: SVT-AV1") } else { hint.to_string() };
                    let long = if dv_auto && enc.is_hw() {
                        format!("{long}\n\nKeep Dolby Vision switches the Auto encoder to SVT-AV1 (the GPU can't keep it).")
                    } else {
                        long.to_string()
                    };
                    let dv = self.combo_row(
                        "Dolby Vision",
                        &hint,
                        &["HDR10 Only", "Keep Dolby Vision"],
                        0,
                        s.dolby_vision.map(u32::from),
                        |s, v| s.dolby_vision = v.map(|v| v == 1),
                    );
                    tip(&dv, &long);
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
            (Crop::Detect, _) => "Auto: found before encoding".to_string(),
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
        tip(&row, "Auto: black bars found by frame analysis (Overview shows the crop on the frames).\nNone: keep the whole picture.\nCustom: pixels removed from each edge, in steps of 2.");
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
            Some((w, h)) => format!("{cw}×{ch} → {w}×{h}"),
            None => format!("Downscale only · now {cw}×{ch}"),
        };
        let row = self.combo_row("Resolution", &hint, &refs, 0, current, move |s, v| {
            s.scale = v.map(|v| classes[v as usize - 1]);
        });
        tip(&row, "Downscale only (never up), after the crop, with Lanczos. Smaller file and faster encode, less detail. CRF / QP and the estimate follow the new resolution.");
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
                        let dir = crate::encode::plan::source_dir(&input);
                        dialog.set_initial_folder(Some(&gtk::gio::File::for_path(dir)));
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
        self.imp().output_auto_name.replace(self.output_key(group, info, &s));
        location.add(&self.entry_row(
            "File Name",
            &auto_name,
            s.file_name.clone(),
            Some(match s.container.unwrap_or_default() {
                Container::Mkv => ".mkv",
                Container::Mp4 => ".mp4",
            }),
            |s, v| s.file_name = v,
        ));

        let preview = adw::ActionRow::builder().title("Output File").use_markup(false).build();
        location.add(&preview);
        self.imp().output_preview.replace(Some(preview));
        self.update_output_preview();
        page.add(&location);

        // Šta izlazi posle konverzije (korisnik 2026-11-28: „štaće mi ove stvari iz source?
        // … stvari koje će biti nakon konvertovanja“): slika, bitrate, veličina, trake.
        if let Some(r) = plan::resolve(info, &s) {
            let estimate = group.template().and_then(|t| t.analysis()).and_then(|a| a.estimate);
            page.add(&result_group(info, &r, estimate.as_ref(), self.encoder_busy()));
            page.add(&audio_group(info, &r));
            page.add(&subtitle_group(info, &r));
        }

        let container = adw::PreferencesGroup::builder().title("Container").build();
        // MP4 „ako nekom zatreba“ (korisnik 2026-12-04): objašnjenje samo u tooltip-u.
        let pos = |c: Container| Container::ALL.iter().position(|x| *x == c).unwrap_or(0) as u32;
        let labels: Vec<&str> = Container::ALL.iter().map(|c| c.label()).collect();
        let format = self.combo_row(
            "Format",
            "MKV keeps every track · MP4 for players that can't open MKV",
            &labels,
            0,
            s.container.map(pos),
            |s, v| s.container = v.map(|v| Container::ALL[v as usize]),
        );
        format.set_tooltip_text(Some(
            "MKV: all tracks, subtitles, fonts and Dolby Vision are kept.\n\
             MP4: all subtitles are left out (MP4 can't hold PGS / ASS / SRT as they are), \
             TrueHD is converted to Opus instead of copied, fonts are not copied and \
             Dolby Vision is not kept (HDR10 base).",
        ));
        // Trake i ime zavise od kontejnera — kartice iznova, posle zatvaranja popover-a.
        format.connect_selected_notify(clone!(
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
        container.add(&format);
        // Naslov: predlog je očišćeno ime („The Rings Of Power - S01E01“), ne naziv izdanja.
        let auto_title = crate::encode::naming::container_title(&input).or_else(|| info.title.clone()).unwrap_or_default();
        container.add(&self.entry_row("Title", &auto_title, s.container_title.clone(), None, |s, v| s.container_title = v));
        let chapters = match plan::resolve(info, &s).map(|r| r.chapters) {
            Some(Chapters::Copy) => format!("{} copied from the source", plural(info.chapters, "chapter")),
            Some(Chapters::Every(n)) => match info.duration.map(|d| plan::generated_chapters(d, n).len()).unwrap_or(0) {
                0 => "none — the video is too short for the interval".into(),
                k => format!("{} created, every {n} minutes", plural(k, "chapter")),
            },
            _ => "none".to_string(),
        };
        container.add(&value_row("Chapters", &format!("{chapters} · change in Tracks › Chapters")));
        container.add(&value_row(
            "Attachments and Tags",
            if s.container == Some(Container::Mp4) {
                "Tags are copied from the source · no fonts in MP4"
            } else {
                "Fonts (for ASS subtitles) and tags are copied from the source"
            },
        ));
        page.add(&container);
        page.upcast()
    }

    /// Ključ sadržaja kartice Output (vidi `output_page_key`).
    fn output_key(&self, group: &JobGroup, info: &MediaInfo, s: &JobSettings) -> String {
        let estimate = group.template().and_then(|t| t.analysis()).and_then(|a| a.estimate);
        output_page_key(info, s, estimate.as_ref(), self.encoder_busy())
    }

    /// Puna putanja izlaza u Output kartici (posle izmene foldera / imena).
    pub(super) fn update_output_preview(&self) {
        let Some(row) = self.imp().output_preview.borrow().clone() else { return };
        let Some(group) = self.work() else { return };
        let Some(info) = group.template().and_then(|t| t.info()) else { return };
        let s = group.settings();
        // Predlog imena zavisi od enkodera, rezolucije, audia… — kad se promeni (izmena u
        // drugoj kartici), kartica Output se gradi iznova da red File Name pokaže novi.
        // Isto za poglavlja (red Chapters u kartici Tracks).
        if *self.imp().output_auto_name.borrow() != self.output_key(&group, &info, &s) {
            self.imp().pages_stale.borrow_mut().push("output");
            self.imp().output_preview.replace(None);
            if self.imp().view_stack.visible_child_name().as_deref() == Some("output") {
                self.build_stale_page("output");
            }
            return;
        }
        let path: PathBuf = plan::output_path(&info, &s);
        set_path_subtitle(&row, &path.to_string_lossy());
    }

    /// Grupa Film Grain (SVT-AV1): jačina sinteze + uklanjanje zrna iz izvora. Uklanjanje
    /// je sivo dok je jačina 0 — bez sinteze nema šta da ga zameni.
    fn grain_group(&self, s: &JobSettings, pin: impl Fn(&mut JobSettings, bool) + Copy + 'static) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::builder()
            .title("Film Grain")
            .description("Added by the player, not stored in the file")
            .build();
        let grain_why = match s.detected.grain.or(s.detected.noise) {
            Some(n) => format!("0 = off · noise measurement: {}", n.label().to_lowercase()),
            None => "0 = off · waits for the noise measurement".to_string(),
        };
        let level = self.spin_row(
            "Film Grain",
            &grain_why,
            (0.0, 50.0, 1.0),
            rules::auto_film_grain(&s.detected, rules::grain_denoise(s)) as f64,
            s.film_grain.map(f64::from),
            move |s, v| {
                s.film_grain = v.map(|v| v as u8);
                pin(s, v.is_some());
            },
        );
        let denoise = self.combo_row(
            "Remove Source Grain",
            "Smaller files, but softer detail",
            &["Off", "On"],
            u32::from(rules::DEFAULT_GRAIN_DENOISE),
            s.grain_denoise.map(u32::from),
            move |s, v| {
                s.grain_denoise = v.map(|v| v == 1);
                pin(s, v.is_some());
            },
        );
        // Predlozi za CRF i jačinu zavise od uklanjanja zrna → kartica iznova.
        denoise.connect_selected_notify(clone!(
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
        tip(&level, "Strength of film grain synthesis. SVT-AV1 measures the grain of the source and stores a small description of it; the player adds grain back while playing. The encoder smooths part of the original grain, so this restores the look of the source.\n\nThe strength does not change the file size (unless Remove Source Grain is on).\n\nSuggested from the noise measurement (Overview › Analysis).");
        let sync = clone!(
            #[weak]
            denoise,
            move |level: &adw::SpinRow| {
                let on = level.value() > 0.0;
                denoise.set_sensitive(on);
                tip(&denoise, if on { "Before encoding, grain and noise are filtered out of the source (as strong as Film Grain), so the encoder does not spend bits on them; the player synthesizes the grain back.\n\nSmaller files, but fine detail (skin, fabric) is filtered out together with the grain; the stronger the Film Grain, the more. A higher CRF usually gives the same size with more detail.\n\nOff: the source is encoded with its own grain and synthesized grain is added on top." } else { "Works only together with Film Grain above 0" });
            }
        );
        sync(&level);
        level.connect_value_notify(sync);
        group.add(&level);
        group.add(&denoise);
        group
    }

    /// Grupa Variance Boost (SVT-AV1): jačina i octile su sivi dok je VB isključen.
    fn variance_boost_group(&self, s: &JobSettings) -> adw::PreferencesGroup {
        let cfg = crate::settings::get();
        let group = adw::PreferencesGroup::builder()
            .title("Variance Boost")
            .description("Against banding in dark and flat areas")
            .build();
        let grainy = rules::has_grain(&s.detected) && cfg.variance_boost;
        let enable = self.combo_row(
            "Variance Boost",
            if grainy { "Off for grainy sources — Film Grain instead" } else { "About +50–70% size" },
            &["Off", "On"],
            u32::from(rules::auto_variance_boost(&s.detected)),
            s.variance_boost.map(u32::from),
            |s, v| s.variance_boost = v.map(|v| v == 1),
        );
        let strength = self.spin_row(
            "Strength",
            "2 for most films",
            (1.0, 4.0, 1.0),
            cfg.variance_boost_strength as f64,
            s.vb_strength.map(f64::from),
            |s, v| s.vb_strength = v.map(|v| v as u8),
        );
        let octile = self.spin_row(
            "Octile",
            "Lower = more blocks boosted, bigger file",
            (1.0, 8.0, 1.0),
            cfg.variance_octile as f64,
            s.vb_octile.map(f64::from),
            |s, v| s.vb_octile = v.map(|v| v as u8),
        );
        let sync = clone!(
            #[weak]
            strength,
            #[weak]
            octile,
            move |enable: &adw::ComboRow| {
                let on = enable.selected() == 1;
                for (row, long) in [(strength.upcast_ref::<gtk::Widget>(), "1: smooth content, animation\n2: most films\n3: high-contrast mix (horror, thrillers)\n4: extreme"), (octile.upcast_ref(), "How much of a 64×64 block must be low-contrast for it to be boosted. Lower = more blocks boosted, bigger file. 4–7 recommended (SVT default 5).")] {
                    row.set_sensitive(on);
                    tip(row, if on { long } else { "Variance Boost is off" });
                }
            }
        );
        tip(&enable, "Gives more bits to low-contrast areas (gradients, fog, dark scenes) and removes banding there. About +50–70% size.\n\nOn dark, noisy HDR sources it can make the file several times bigger, because the noise gets encoded too — there use Film Grain instead (it also hides banding).");
        sync(&enable);
        enable.connect_selected_notify(sync);
        group.add(&enable);
        group.add(&strength);
        group.add(&octile);
        group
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

/// Ono od čega zavisi sadržaj kartice Output, a menja se u drugim karticama: predlog
/// imena, opis posla (video / audio / titlovi), izmene traka, poglavlja i procena.
fn output_page_key(info: &MediaInfo, s: &JobSettings, estimate: Option<&Estimate>, busy: bool) -> String {
    let name = plan::output_name(info, &JobSettings { file_name: None, ..s.clone() });
    format!(
        "{name}|{:?}|{:?}|{}|{:?}|{:?}|{busy}",
        s.container,
        plan::resolve(info, s).map(|r| r.chapters),
        plan::describe(info, s),
        s.tracks,
        estimate
    )
}

/// „3 chapters“ / „1 chapter“.
fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// Red sa vrednošću (kartica Output): naslov sitno, vrednost krupno (`property`),
/// tekst se prelama.
fn value_row(title: &str, value: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(value).use_markup(false).activatable(false).build();
    row.add_css_class("property");
    row.set_subtitle_selectable(true);
    row
}

/// Jezik trake za prikaz („English“, „Undetermined“).
fn language(code: &Option<String>) -> String {
    match code.as_deref() {
        None | Some("") | Some("und") => "Undetermined".into(),
        Some(c) => crate::catalog::language_name(c),
    }
}

/// „After Encoding“: slika izlaza, enkoder, procena bitrate-a / veličine / vremena.
fn result_group(info: &MediaInfo, r: &plan::Resolved, e: Option<&Estimate>, busy: bool) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::builder()
        .title("After Encoding")
        .description("Estimated from the test encode in Overview › Analysis — the exact size is known when the encode is done.")
        .build();
    let v = &r.video;
    let src = &v.stream;
    let (w, h) = v.out_size();

    // ---- slika
    let hdr = match (&v.dolby_vision, src.hdr.transfer) {
        (Some(dk), _) if dk.mode == 0 => "Dolby Vision P5",
        (Some(_), _) => "Dolby Vision + HDR10",
        (None, Some(Transfer::Pq)) => "HDR10",
        (None, Some(Transfer::Hlg)) => "HLG",
        (None, None) => "SDR",
    };
    let mut picture = vec![format!("{} {w}×{h}", v.encoder.codec()), (if v.ten_bit { "10-bit" } else { "8-bit" }).into(), hdr.into()];
    if let Some(fps) = src.fps {
        picture.push(format!("{} fps", format_fps(fps)));
    }
    g.add(&value_row("Video", &picture.join(" · ")));
    g.add(&value_row("Profile and Level", &crate::encode::level::describe(v.encoder, v.ten_bit, w, h, src.fps)));
    let mut how = vec![format!("{} · {} {} · {}", v.encoder.display_name(), v.encoder.quality_name(), v.crf, v.encoder.preset_label(v.preset))];
    if v.film_grain > 0 {
        how.push(format!("film grain {}{}", v.film_grain, if v.grain_denoise { " (source grain removed)" } else { "" }));
    }
    if let Some((strength, octile)) = v.variance_boost {
        how.push(format!("variance boost {strength}/{octile}"));
    }
    g.add(&value_row("Encoder", &how.join(" · ")));
    let (cw, ch) = v.cropped_size();
    let mut changes = Vec::new();
    if v.deinterlace.is_some() {
        changes.push("deinterlaced (bwdif)".to_string());
    }
    if v.crop.is_some() {
        changes.push(format!("black bars cropped: {}×{} → {cw}×{ch}", src.width, src.height));
    }
    if let Some((sw, sh)) = v.scale {
        changes.push(format!("scaled down: {cw}×{ch} → {sw}×{sh}"));
    }
    if src.hdr.dolby_vision.is_some() && v.dolby_vision.is_none() {
        changes.push("Dolby Vision layer dropped (HDR10 base kept)".into());
    }
    g.add(&value_row(
        "Picture Changes",
        &if changes.is_empty() { format!("none — same picture as the source ({}×{})", src.width, src.height) } else { changes.join(" · ") },
    ));

    // ---- procena
    let d = info.duration.unwrap_or(0.0);
    let tracks: f64 = r.audio.iter().filter(|a| a.keep).filter_map(|a| super::preview::audio_bytes(a, d)).sum::<f64>()
        + r.subtitles.iter().filter(|t| t.keep).filter_map(|t| super::preview::subtitle_bytes(t, d)).sum::<f64>();
    let audio: f64 = r.audio.iter().filter(|a| a.keep).filter_map(|a| super::preview::audio_bytes(a, d)).sum();
    let subs = tracks - audio;
    let source_rate = src.bit_rate.map(|b| format!(" · source {}", format_bitrate(b))).unwrap_or_default();
    match e.filter(|_| d > 0.0) {
        Some(e) => {
            let old = if e.key == plan::video_key(v) { "" } else { "for the old settings (Re-estimate in Overview): " };
            let video = e.bytes_per_sec * d;
            g.add(&value_row(
                "Video Bitrate",
                &format!("{old}≈ {} average{source_rate}", format_bitrate((e.bytes_per_sec * 8.0) as u64)),
            ));
            let total = video + tracks;
            let mut size = format!("{old}≈ {} — video {}", format_size(total as u64), format_size(video as u64));
            if audio > 0.0 {
                size.push_str(&format!(" + audio {}", format_size(audio as u64)));
            }
            if subs > 0.0 {
                size.push_str(&format!(" + subtitles {}", format_size(subs as u64)));
            }
            if let Some(src_size) = info.size.filter(|s| *s > 0) {
                let pct = (total / src_size as f64 - 1.0) * 100.0;
                size.push_str(&format!(
                    " · {}{:.0}% vs. the source ({})",
                    if pct < 0.0 { "−" } else { "+" },
                    pct.abs(),
                    format_size(src_size)
                ));
            }
            g.add(&value_row("Size", &size));
            if let Some((fps, calibrated)) = super::preview::estimate_fps(e, r) {
                let frames = d * src.fps.unwrap_or(24.0);
                g.add(&value_row(
                    "Encode Time",
                    &format!(
                        "{old}≈ {} at {fps:.0} fps{}",
                        format_duration(frames / fps),
                        if calibrated { " (calibrated from earlier encodes)" } else { " (test encode speed — not calibrated yet)" }
                    ),
                ));
            }
        }
        None => {
            let wait = if busy { "after the test encode — it waits until the queue finishes" } else { "after the test encode (Overview › Analysis)" };
            g.add(&value_row("Video Bitrate", &format!("{wait}{source_rate}")));
            g.add(&value_row(
                "Size",
                &format!("audio and subtitles ≈ {} · video {wait}", format_size(tracks as u64)),
            ));
        }
    }
    g
}

/// Audio trake izlaza: šta postaju, bitrate, veličina i od čega.
fn audio_group(info: &MediaInfo, r: &plan::Resolved) -> adw::PreferencesGroup {
    let d = info.duration.unwrap_or(0.0);
    let kept: Vec<&plan::ResolvedAudio> = r.audio.iter().filter(|a| a.keep).collect();
    let g = adw::PreferencesGroup::builder().title("Audio").description(plural(kept.len(), "track")).build();
    if kept.is_empty() {
        g.add(&value_row("No Audio", "Every audio track is dropped (Tracks)"));
    }
    let channels = |n: u32| match n {
        1 => "Mono".to_string(),
        2 => "2.0".into(),
        6 => "5.1".into(),
        8 => "7.1".into(),
        n => format!("{n} ch"),
    };
    for a in kept {
        let source = format!("{} {}", a.stream.codec_label(), a.stream.channels_label());
        let size = super::preview::audio_bytes(a, d).map(|b| format!(" · ≈ {}", format_size(b as u64))).unwrap_or_default();
        let mut value = match a.codec {
            AudioCodec::Opus => format!("Opus {} · {} kb/s{size} — converted from {source}", channels(a.out_channels()), a.bitrate),
            AudioCodec::Flac => format!("FLAC {} · lossless{size} — converted from {source}", channels(a.out_channels())),
            AudioCodec::Copy => {
                let rate = a.stream.bit_rate.map(|b| format!(" · {}", format_bitrate(b))).unwrap_or_default();
                format!("{source}{rate}{size} — copied")
            }
        };
        if a.codec != AudioCodec::Copy && crate::encode::rules::is_atmos(&a.stream) {
            value.push_str(" · Atmos objects lost (7.1 bed)");
        }
        let mut title = language(&a.language);
        if a.default {
            title.push_str(" · default");
        }
        g.add(&value_row(&title, &value));
    }
    g
}

/// Titlovi izlaza.
fn subtitle_group(info: &MediaInfo, r: &plan::Resolved) -> adw::PreferencesGroup {
    let d = info.duration.unwrap_or(0.0);
    let kept: Vec<&plan::ResolvedSubtitle> = r.subtitles.iter().filter(|t| t.keep).collect();
    let g = adw::PreferencesGroup::builder().title("Subtitles").description(plural(kept.len(), "track")).build();
    if kept.is_empty() {
        let why = if r.container == Container::Mp4 && !r.subtitles.is_empty() {
            "MP4 can't hold the subtitles — MKV in Container › Format keeps them"
        } else {
            "Every subtitle track is dropped (Tracks)"
        };
        g.add(&value_row("No Subtitles", why));
    }
    for t in kept {
        let size = super::preview::subtitle_bytes(t, d).map(|b| format!(" · ≈ {}", format_size(b as u64))).unwrap_or_default();
        let value = if t.stream.codec == "mov_text" {
            format!("SRT{size} — converted from TX3G")
        } else {
            let kind = if matches!(t.stream.codec.as_str(), "hdmv_pgs_subtitle" | "dvd_subtitle" | "dvb_subtitle") { " (image)" } else { "" };
            format!("{}{kind}{size} — copied", crate::media::probe::codec_display(&t.stream.codec))
        };
        let mut title = language(&t.language);
        if t.default {
            title.push_str(" · default");
        }
        if t.forced {
            title.push_str(" · forced");
        }
        if let Some(name) = t.title.as_deref().filter(|n| !n.is_empty()) {
            title.push_str(&format!(" · {name}"));
        }
        g.add(&value_row(&title, &value));
    }
    g
}

/// Prvi `ScrolledWindow` u stablu (skrol `AdwPreferencesPage`-a nije dostupan spolja).
fn scrolled_window(w: &gtk::Widget) -> Option<gtk::ScrolledWindow> {
    if let Some(s) = w.downcast_ref::<gtk::ScrolledWindow>() {
        return Some(s.clone());
    }
    let mut child = w.first_child();
    while let Some(c) = child {
        if let Some(s) = scrolled_window(&c) {
            return Some(s);
        }
        child = c.next_sibling();
    }
    None
}

/// ↶ — vraća vrednost na predlog (vidljivo samo kad je vrednost promenjena).
/// Posao se enkodira: onemogući kontrole koje menjaju podešavanja (polja, izbori,
/// prekidači, checkbox-ovi, dugmad ↶ / Choose… / Reset to Auto), a ostalo ostaje aktivno —
/// skrol, izbor reda u tabeli traka, spisak poglavlja (List ▾), Video Settings.
/// Ćelije tabele traka nastaju tek pri prikazu, pa one gledaju `pages_locked` same.
pub(super) fn lock_editors(widget: &gtk::Widget) {
    let editor = widget.is::<adw::ComboRow>()
        || widget.is::<adw::SpinRow>()
        || widget.is::<adw::EntryRow>()
        || widget.is::<adw::SwitchRow>()
        || widget.is::<adw::ExpanderRow>()
        || widget.is::<adw::ToggleGroup>()
        || widget.is::<gtk::CheckButton>()
        || widget.is::<gtk::Switch>()
        || widget.is::<gtk::SpinButton>()
        || widget.is::<gtk::DropDown>()
        || widget.is::<gtk::Entry>()
        || widget.is::<gtk::Text>()
        || (widget.is::<gtk::Button>() && !widget.is::<gtk::MenuButton>());
    if editor {
        widget.set_sensitive(false);
        return;
    }
    let mut child = widget.first_child();
    while let Some(c) = child {
        lock_editors(&c);
        child = c.next_sibling();
    }
}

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
/// Detaljan opis reda u tooltip-u (opis ispod naslova je kratak, jedan red).
pub(super) fn tip(w: &impl IsA<gtk::Widget>, text: &str) {
    w.set_tooltip_text(Some(text));
}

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
