//! Kartica Video (GTK: `job_pages.rs::video_page`): enkoder, kvalitet, zrno, Variance
//! Boost, slika. Predlozi i tekstovi su isti kao na Linuxu.

use crate::job::Job;
use crate::rows::{Editor, group, head, page};
use gpui_kit::*;
use recast_core::{
    encode::{EncoderKind, plan, rules},
    media::{MediaInfo, frames::CropRect},
    queue::settings::{Container, Crop, CropChoice, JobSettings},
    settings,
    system::SystemInfo,
    util::vmaf_label,
};

const OFF_ON: [&str; 2] = ["Off", "On"];

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

fn encoder_pos(e: EncoderKind) -> usize {
    EncoderKind::ALL.iter().position(|x| *x == e).unwrap_or(0)
}

pub fn render(e: &Editor, job: &Job, system: Option<&SystemInfo>, scroll: &ScrollHandle, window: &mut Window, cx: &mut App) -> AnyElement {
    let Some(info) = job.info.as_deref() else { return div().into_any_element() };
    let s = job.current_settings();
    let Some(r) = plan::resolve(info, &s) else { return div().into_any_element() };
    let enc = r.video.encoder;
    let hw = enc.is_hw();
    let mut groups = Vec::new();

    // ── Encoder ──
    let (auto_enc, auto_why) = rules::auto_encoder_why(&s);
    let engine_auto = auto_why.is_some();
    let names = EncoderKind::ALL
        .iter()
        .map(|k| {
            let installed = system.is_none_or(|s| match k {
                EncoderKind::SvtAv1 => s.svtav1,
                EncoderKind::X265 => s.x265,
                EncoderKind::VaapiAv1 => s.vaapi_gpu == Some(true),
            });
            if installed { k.display_name().to_string() } else { format!("{} (not available)", k.display_name()) }
        })
        .collect();
    groups.push(group(
        e.f,
        "Encoder",
        "Changed values turn blue — ↶ brings the suggestion back",
        vec![e.choice(
            head(
                "Encoder",
                auto_why.unwrap_or("AV1 smallest · HEVC plays everywhere · GPU fastest"),
                "SVT-AV1 (AV1): smallest files, needs a newer player\nx265 (HEVC): plays almost everywhere\nGPU (AV1): several times faster, about the same quality on a clean source — no film grain synthesis, Variance Boost or Dolby Vision\n\nAuto: GPU for a clean source, SVT-AV1 for a grainy one or to keep Dolby Vision",
            ),
            names,
            encoder_pos(auto_enc),
            s.encoder.map(encoder_pos),
            |s, v| {
                s.encoder = v.map(|v| EncoderKind::ALL[v]);
                // Vrednosti zavise od enkodera — nazad na predlog novog enkodera
                s.crf = None;
                s.preset = None;
                s.tune = None;
                s.film_grain = None;
                s.grain_denoise = None;
                s.extra_params = None;
            },
        )],
    ));

    // Engine „Auto“: ručna vrednost (CRF, preset…) važi za OVAJ enkoder i zaključava ga
    let pin = move |s: &mut JobSettings, set: bool| {
        if set && engine_auto && s.encoder.is_none() {
            s.encoder = Some(enc);
        }
    };

    // ── Quality ──
    let mut quality = vec![crf_row(e, &s, &r.video, pin, window, cx)];
    quality.push(match enc.preset_names() {
        None => e.number(
            head(
                "Preset",
                "Lower = slower, slightly better · 4–6 usual",
                "Lower = slower and slightly better (smaller file at the same quality). 4–6 is the usual range; each step down is clearly slower for a small gain.",
            ),
            (0., enc.max_preset() as f64, 1.),
            rules::default_preset(enc) as f64,
            s.preset.map(f64::from),
            window,
            cx,
            move |s, v| {
                s.preset = v.map(|v| v as u8);
                pin(s, v.is_some());
            },
        ),
        Some(names) => e.choice(
            head(
                "Preset",
                if hw { "Speed is the usual choice" } else { "Slower = smaller file, same quality" },
                if hw {
                    "Speed: the fastest mode.\nQuality: a little smaller at the same quality, but slower (still faster than SVT-AV1)."
                } else {
                    "Slower presets give a smaller file at the same quality. slow is a good balance; slower and veryslow take much longer for a few percent."
                },
            ),
            strings(names),
            rules::default_preset(enc) as usize,
            s.preset.map(usize::from),
            move |s, v| {
                s.preset = v.map(|v| v as u8);
                pin(s, v.is_some());
            },
        ),
    });
    if !enc.tunes().is_empty() {
        let x265 = enc == EncoderKind::X265;
        quality.push(e.choice(
            head(
                "Tune",
                if x265 { "Grain for film grain · Animation for cartoons" } else { "VQ looks best to the eye" },
                if x265 {
                    "None: general use.\nGrain: keeps film grain instead of smoothing it (bigger file).\nAnimation: flat areas and sharp edges of cartoons."
                } else {
                    "VQ: tuned for how the picture looks to the eye — the right choice for watching.\nPSNR, SSIM, MS-SSIM, VMAF: tuned for a metric (for tests).\nIQ: meant for still images."
                },
            ),
            strings(enc.tunes()),
            rules::auto_tune(enc, &s.detected) as usize,
            s.tune.map(usize::from),
            move |s, v| {
                s.tune = v.map(|v| v as u8);
                pin(s, v.is_some());
            },
        ));
    }
    if hw {
        quality.push(e.info(head(
            "GPU Encoder",
            "No grain synthesis, Variance Boost or extra parameters",
            "Encoded on the graphics card. It has no film grain synthesis, Variance Boost or extra parameters; frames are decoded and cropped on the CPU.",
        )));
    }
    groups.push(group(e.f, "Quality", "", quality));

    if enc.has_film_grain() {
        groups.push(group(e.f, "Film Grain", "Added by the player, not stored in the file", grain_rows(e, &s, pin, window, cx)));
    }
    if enc == EncoderKind::SvtAv1 {
        groups.push(group(e.f, "Variance Boost", "Against banding in dark and flat areas", boost_rows(e, &s, window, cx)));
    }
    if !hw {
        let extra = e.text(
            &format!("Extra {} Parameters (key=value:key=value)", enc.label()),
            "",
            settings::get().extra_params(enc).to_string(),
            s.extra_params.clone(),
            None,
            window,
            cx,
            move |s, v| {
                pin(s, v.is_some());
                s.extra_params = v;
            },
        );
        groups.push(group(e.f, "Advanced", "Only for what has no option above", vec![extra]));
    }

    // ── Picture ──
    let mut picture = picture_rows(e, info, &s, &r.video, window, cx);
    picture.extend(dolby_vision_row(e, &s, &r.video, engine_auto, system));
    groups.push(group(e.f, "Picture", "", picture));

    page("video-page", scroll, groups).into_any_element()
}

fn crf_row(
    e: &Editor,
    s: &JobSettings,
    r: &plan::ResolvedVideo,
    pin: impl Fn(&mut JobSettings, bool) + Copy + 'static,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let (v, enc) = (&r.stream, r.encoder);
    let (w, h) = r.out_size();
    let found = rules::found_crf(enc, v, &s.detected).is_some();
    let denoise = rules::grain_denoise(s);
    // Zrnast izvor: vrednost iz Settings + povećanje
    let raise = if found { 0 } else { rules::grain_crf_raise(enc, rules::is_hdr(v), &s.detected, denoise) };
    let base = rules::default_crf(enc, v, r.tier_height());
    let why = if raise > 0 {
        format!("{base} + {raise} for a grainy source")
    } else if found {
        format!("VMAF {} from analysis", vmaf_label(rules::target_vmaf()))
    } else if rules::is_hdr(v) {
        "HDR default".to_string()
    } else {
        format!("default for {}", plan::res_label(w, h))
    };
    let mut tip = if enc.is_hw() {
        "Constant quality, QP 0–255. Lower = better quality and a bigger file.".to_string()
    } else {
        "Constant quality. Lower = better quality and a bigger file; about ±6 doubles or halves the size.".to_string()
    };
    tip.push_str(if found {
        "\n\nFound by Full Analysis (Overview) for the target VMAF in Settings › Quality."
    } else if rules::is_hdr(v) {
        "\n\nHDR value from Settings › Quality. There is no Full Analysis for HDR: VMAF does not see banding in HDR video."
    } else {
        "\n\nDefault for this resolution from Settings › Quality. Full Analysis in Overview finds the value by quality (VMAF)."
    });
    if raise > 0 {
        tip.push_str(&format!("\n\nRaised by {raise} for this source: at a low CRF most of the bits go into encoding the grain itself, while the detail under it stays almost the same."));
    }
    e.number(
        head(enc.quality_name(), format!("Lower = better, bigger file · {why}"), tip),
        (0., enc.max_crf() as f64, 1.),
        rules::auto_crf(enc, v, &s.detected, denoise, r.tier_height()) as f64,
        s.crf.map(f64::from),
        window,
        cx,
        move |s, v| {
            s.crf = v.map(|v| v as u8);
            pin(s, v.is_some());
        },
    )
}

/// Jačina sinteze + uklanjanje zrna iz izvora (sivo dok je jačina 0)
fn grain_rows(
    e: &Editor,
    s: &JobSettings,
    pin: impl Fn(&mut JobSettings, bool) + Copy + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Vec<AnyElement> {
    let why = match s.detected.grain.or(s.detected.noise) {
        Some(n) => format!("0 = off · noise measurement: {}", n.label().to_lowercase()),
        None => "0 = off · waits for the noise measurement".to_string(),
    };
    let auto = rules::auto_film_grain(&s.detected, rules::grain_denoise(s));
    let on = s.film_grain.unwrap_or(auto) > 0;
    vec![
        e.number(
            head("Film Grain", why, "Strength of film grain synthesis. SVT-AV1 measures the grain of the source and stores a small description of it; the player adds grain back while playing. The encoder smooths part of the original grain, so this restores the look of the source.\n\nThe strength does not change the file size (unless Remove Source Grain is on).\n\nSuggested from the noise measurement (Overview › Analysis)."),
            (0., 50., 1.),
            auto as f64,
            s.film_grain.map(f64::from),
            window,
            cx,
            move |s, v| {
                s.film_grain = v.map(|v| v as u8);
                pin(s, v.is_some());
            },
        ),
        e.choice(
            head(
                "Remove Source Grain",
                "Smaller files, but softer detail",
                if on {
                    "Before encoding, grain and noise are filtered out of the source (as strong as Film Grain), so the encoder does not spend bits on them; the player synthesizes the grain back.\n\nSmaller files, but fine detail (skin, fabric) is filtered out together with the grain; the stronger the Film Grain, the more. A higher CRF usually gives the same size with more detail.\n\nOff: the source is encoded with its own grain and synthesized grain is added on top."
                } else {
                    "Works only together with Film Grain above 0"
                },
            )
            .enabled(on),
            strings(&OFF_ON),
            usize::from(rules::DEFAULT_GRAIN_DENOISE),
            s.grain_denoise.map(usize::from),
            move |s, v| {
                s.grain_denoise = v.map(|v| v == 1);
                pin(s, v.is_some());
            },
        ),
    ]
}

fn boost_rows(e: &Editor, s: &JobSettings, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let cfg = settings::get();
    let auto = rules::auto_variance_boost(&s.detected);
    let on = s.variance_boost.unwrap_or(auto);
    let grainy = rules::has_grain(&s.detected) && cfg.variance_boost;
    let tip = |long: &'static str| if on { long } else { "Variance Boost is off" };
    vec![
        e.choice(
            head(
                "Variance Boost",
                if grainy { "Off for grainy sources — Film Grain instead" } else { "About +50–70% size" },
                "Gives more bits to low-contrast areas (gradients, fog, dark scenes) and removes banding there. About +50–70% size.\n\nOn dark, noisy HDR sources it can make the file several times bigger, because the noise gets encoded too — there use Film Grain instead (it also hides banding).",
            ),
            strings(&OFF_ON),
            usize::from(auto),
            s.variance_boost.map(usize::from),
            |s, v| s.variance_boost = v.map(|v| v == 1),
        ),
        e.number(
            head("Strength", "2 for most films", tip("1: smooth content, animation\n2: most films\n3: high-contrast mix (horror, thrillers)\n4: extreme")).enabled(on),
            (1., 4., 1.),
            cfg.variance_boost_strength as f64,
            s.vb_strength.map(f64::from),
            window,
            cx,
            |s, v| s.vb_strength = v.map(|v| v as u8),
        ),
        e.number(
            head(
                "Octile",
                "Lower = more blocks boosted, bigger file",
                tip("How much of a 64×64 block must be low-contrast for it to be boosted. Lower = more blocks boosted, bigger file. 4–7 recommended (SVT default 5)."),
            )
            .enabled(on),
            (1., 8., 1.),
            cfg.variance_octile as f64,
            s.vb_octile.map(f64::from),
            window,
            cx,
            |s, v| s.vb_octile = v.map(|v| v as u8),
        ),
    ]
}

fn picture_rows(e: &Editor, info: &MediaInfo, s: &JobSettings, r: &plan::ResolvedVideo, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let v = &r.stream;
    let hdr = rules::is_hdr(v);
    let mut rows = vec![
        e.choice(
            head(
                "Bit Depth",
                if hdr { "HDR needs 10-bit" } else { "10-bit compresses better" },
                if hdr {
                    "10-bit compresses better and avoids banding. HDR in 8-bit will show banding."
                } else {
                    "10-bit compresses better and avoids banding, also for an 8-bit source. 8-bit only for very old players."
                },
            ),
            strings(&["10-bit", "8-bit"]),
            usize::from(!rules::DEFAULT_TEN_BIT),
            s.ten_bit.map(|t| usize::from(!t)),
            |s, v| s.ten_bit = v.map(|v| v == 0),
        ),
        e.number(
            head(
                "Keyframe Interval",
                "Seconds · shorter = faster seeking",
                "Seconds between keyframes. A player can start only from a keyframe, so a shorter interval seeks faster (TVs, streaming boxes) and costs a little size: 4 s is about the same as 10 s for SVT-AV1, about +4% for the GPU.",
            ),
            (1., 20., 1.),
            rules::DEFAULT_KEYINT_SECS as f64,
            s.keyint_secs.map(f64::from),
            window,
            cx,
            |s, v| s.keyint_secs = v.map(|v| v as u32),
        ),
        e.choice(
            head(
                "Deinterlace",
                match &s.detected.interlace {
                    Some(i) => format!("bwdif · source: {}", i.label().to_lowercase()),
                    None => "bwdif · suggestion comes with the interlace check".to_string(),
                },
                "Interlaced video (TV, DVD) is turned into full frames with the bwdif filter, before cropping. The suggestion comes from the interlace check (idet).",
            ),
            strings(&OFF_ON),
            usize::from(rules::auto_deinterlace(&s.detected)),
            s.deinterlace.map(usize::from),
            |s, v| s.deinterlace = v.map(|v| v == 1),
        ),
    ];
    if let Some(source) = info.primary_video() {
        rows.extend(crop_rows(e, s, (source.width, source.height), plan::auto_crop(source, s), window, cx));
    }
    // Resolution: samo naniže, posle crop-a; SD izvor nema manjih klasa
    let (cw, ch) = r.cropped_size();
    let classes: Vec<u32> = plan::SCALE_CLASSES.iter().copied().filter(|&c| plan::scaled_size(cw, ch, c).is_some()).collect();
    if !classes.is_empty() {
        let mut names = vec![format!("Source ({})", plan::res_label(cw, ch))];
        names.extend(classes.iter().map(|c| format!("{c}p")));
        let current = s.scale.and_then(|c| classes.iter().position(|x| *x == c)).map(|i| i + 1);
        rows.push(e.choice(
            head(
                "Resolution",
                match r.scale {
                    Some((w, h)) => format!("{cw}×{ch} → {w}×{h}"),
                    None => format!("Downscale only · now {cw}×{ch}"),
                },
                "Downscale only (never up), after the crop, with Lanczos. Smaller file and faster encode, less detail. CRF / QP and the estimate follow the new resolution.",
            ),
            names,
            0,
            current,
            move |s, v| s.scale = v.map(|v| classes[v - 1]),
        ));
    }
    let transfer = v.hdr.transfer.is_some();
    rows.push(e.info(head(
        "HDR",
        if transfer { "HDR10 · metadata copied" } else { "SDR source" },
        if transfer {
            format!(
                "Color, mastering display and MaxCLL / MaxFALL are copied to the output. {} comes from the HDR value in Settings › Quality.",
                r.encoder.quality_name()
            )
        } else {
            String::new()
        },
    )));
    rows
}

/// Crop: Auto (analiza) / None / Custom — za Custom margine u pikselima (parne)
fn crop_rows(e: &Editor, s: &JobSettings, (w, h): (u32, u32), auto: Option<CropRect>, window: &mut Window, cx: &mut App) -> Vec<AnyElement> {
    let current = match s.crop_choice {
        None => None,
        Some(CropChoice::Off) => Some(1),
        Some(CropChoice::Custom(_)) => Some(2),
    };
    // Margine kreću od predloga analize
    let start = match s.crop_choice {
        Some(CropChoice::Custom(c)) => c,
        _ => auto.unwrap_or(CropRect { w, h, x: 0, y: 0 }),
    };
    let mut rows = vec![e.choice(
        head(
            "Crop",
            match (s.crop, auto) {
                (Crop::Detect, _) => "Auto: found before encoding".to_string(),
                (_, Some(c)) => format!("Auto: {}×{} from frame analysis", c.w, c.h),
                _ => "Auto: no black bars found".to_string(),
            },
            "Auto: black bars found by frame analysis (Overview shows the crop on the frames).\nNone: keep the whole picture.\nCustom: pixels removed from each edge, in steps of 2.",
        ),
        strings(&["Auto", "None", "Custom"]),
        0,
        current,
        move |s, v| {
            s.crop_choice = v.map(|v| if v == 1 { CropChoice::Off } else { CropChoice::Custom(start) });
        },
    )];
    if current == Some(2) {
        let (t, b, l, r) = start.margins(w, h);
        let margins = [t, b, l, r];
        for (ix, (name, max)) in [("Top", h), ("Bottom", h), ("Left", w), ("Right", w)].into_iter().enumerate() {
            rows.push(
                div()
                    .pl(crate::fluent::s(20.))
                    .child(e.number(
                        head(name, "pixels removed", ""),
                        (0., (max / 2) as f64, 2.),
                        // Bez ↶ po margini: predlog se vraća redom Crop
                        margins[ix] as f64,
                        None,
                        window,
                        cx,
                        move |s, v| {
                            let Some(v) = v else { return };
                            let mut m = margins;
                            m[ix] = (v as u32) & !1;
                            let [t, b, l, r] = m;
                            if t + b < h && l + r < w {
                                s.crop_choice = Some(CropChoice::Custom(CropRect { w: w - l - r, h: h - t - b, x: l, y: t }));
                            }
                        },
                    ))
                    .into_any_element(),
            );
        }
    }
    rows
}

/// Keep Dolby Vision, ili razlog zašto ne može
fn dolby_vision_row(e: &Editor, s: &JobSettings, r: &plan::ResolvedVideo, engine_auto: bool, system: Option<&SystemInfo>) -> Option<AnyElement> {
    let v = &r.stream;
    let dv = v.hdr.dolby_vision.as_ref()?;
    // Engine „Auto“ prelazi na SVT-AV1 kad se uključi Keep Dolby Vision
    let svt = system.is_none_or(|s| s.svtav1);
    let dv_auto = engine_auto && s.encoder.is_none() && svt;
    let encoder = if dv_auto { EncoderKind::SvtAv1 } else { r.encoder };
    let blocked = if !svt {
        Some(("HDR10 only — SVT-AV1 not available", "Dolby Vision is kept only with SVT-AV1, which is not available (System Check)."))
    } else if encoder == EncoderKind::X265 {
        Some(("HDR10 only with x265", "Dolby Vision is kept only with SVT-AV1 for now."))
    } else if encoder != EncoderKind::SvtAv1 {
        Some(("HDR10 only with the GPU encoder", "Dolby Vision is kept only with SVT-AV1."))
    } else if v.codec != "hevc" {
        Some(("HDR10 only — source is not HEVC", "Dolby Vision can be kept only from an HEVC source."))
    } else if v.fps_rational.is_none() {
        Some(("HDR10 only — frame rate unknown", "Keeping Dolby Vision needs the exact frame rate of the source."))
    } else if system.is_some_and(|s| !s.dovi_tool) {
        Some(("HDR10 only — dovi_tool missing", "Keeping Dolby Vision needs dovi_tool, which comes with Recast (System Check)."))
    } else if s.container == Some(Container::Mp4) {
        Some(("HDR10 only in MP4", "Dolby Vision is kept only in MKV (Output › Format)."))
    } else {
        None
    };
    if let Some((why, long)) = blocked {
        return Some(e.info(head("Dolby Vision", why, long)));
    }
    let (hint, long) = match (dv.profile, dv.has_el) {
        (5, _) => ("P5 → AV1 DV P10.0", "No HDR10 base layer — plays correctly only on Dolby Vision players."),
        (7, true) => (
            "P7 → AV1 DV P10.1",
            "HDR10 compatible: the RPU is converted like P8.1 and the enhancement layer is dropped. Players without AV1 Dolby Vision play HDR10.",
        ),
        _ => ("→ AV1 DV P10.1", "HDR10 compatible: players without AV1 Dolby Vision play HDR10."),
    };
    let switches = dv_auto && r.encoder.is_hw();
    let hint = if switches { format!("{hint} · Auto: SVT-AV1") } else { hint.to_string() };
    let long = if switches {
        format!("{long}\n\nKeep Dolby Vision switches the Auto encoder to SVT-AV1 (the GPU can't keep it).")
    } else {
        long.to_string()
    };
    Some(e.choice(
        head("Dolby Vision", hint, long),
        strings(&["HDR10 Only", "Keep Dolby Vision"]),
        0,
        s.dolby_vision.map(usize::from),
        |s, v| s.dolby_vision = v.map(|v| v == 1),
    ))
}
