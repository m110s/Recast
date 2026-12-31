//! Šta analiza kaže o videu i šta to znači za enkod: redovi kartice **Analysis**, procena
//! veličine i vremena. Samo tekst — izgled crta interfejs (GTK i Windows isto).

use std::cell::RefCell;

use crate::{
    encode::{EncoderKind, plan, rules},
    media::{
        MediaInfo,
        analysis::{Analysis, ESTIMATE_CLIPS, Estimate, MAX_SIZE_SHARE, NoiseLevel},
        frames::{FrameAnalysis, tonemap_note, tonemap_tip},
    },
    queue::settings::{Detected, FoundCrf, JobSettings},
    util::{format_duration, format_size, shorten, vmaf_label},
};

/// Stanje reda u kartici Analysis.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Waiting,
    Busy,
    Done,
    /// Obaveštenje (ranije žuti ⚠) — sivo „i“; korisnik 2026-11-27: žuti trouglovi
    /// „plaše i nerviraju“. Boja samo za prave greške (`Error`).
    Note,
    Error,
    Info,
}

impl Status {
    /// Podrazumevan tooltip; napomene dobijaju svoj (objašnjenje) preko `tip`.
    pub fn tooltip(self) -> &'static str {
        match self {
            Self::Busy => "Working…",
            Self::Done => "Done",
            Self::Note => "Note — nothing is wrong, the encode works; read the text",
            Self::Error => "Error",
            Self::Waiting => "Waiting",
            Self::Info => "Information",
        }
    }
}

/// Red kartice Analysis.
#[derive(Clone, PartialEq, Debug)]
pub struct RowSpec {
    pub status: Status,
    pub key: String,
    pub value: String,
    pub wrap: bool,
    pub tip: Option<String>,
}

/// Šta radi dugme u zaglavlju kartice.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Full,
    Cancel,
    StopEstimate,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Button {
    pub label: &'static str,
    pub action: Action,
    pub tip: &'static str,
    pub suggested: bool,
    pub enabled: bool,
}

/// Puna analiza u toku (CRF pretraga).
#[derive(Clone, Copy, Debug)]
pub struct Search<'a> {
    pub text: &'a str,
    pub fraction: f64,
    /// Izmereno do sada: CRF → VMAF.
    pub measured: &'a [(u8, f64)],
}

/// Sve što kartica Analysis zna o videu.
#[derive(Clone, Copy, Debug)]
pub struct Input<'a> {
    pub info: Option<&'a MediaInfo>,
    pub frames: Option<&'a FrameAnalysis>,
    pub frames_busy: bool,
    pub analysis: &'a Analysis,
    /// Tekst koraka brze analize; prazan = ne radi.
    pub stage: &'a str,
    pub run: Option<Search<'a>>,
    pub settings: Option<&'a JobSettings>,
    /// Red enkodira (probni enkod čeka).
    pub encoder_busy: bool,
    pub zscale: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Report {
    pub busy: bool,
    /// Napredak pune analize.
    pub progress: Option<f64>,
    pub state: String,
    pub reestimate: bool,
    /// Postoje isečci probnog enkoda (dugme Test Clips).
    pub clips: bool,
    pub button: Button,
    pub rows: Vec<RowSpec>,
}

/// Zrno / uklanjanje zrna / VB u jednom kratkom opisu (red Noise u kartici Analysis).
pub fn grain_desc((fg, dn, vb): (u8, bool, bool), vb_part: bool) -> String {
    let mut t = if fg > 0 { format!("film-grain {fg}") } else { "no film grain".into() };
    if dn {
        t.push_str(" + remove source grain");
    }
    if vb_part {
        t.push_str(if vb { ", Variance Boost" } else { ", no Variance Boost" });
    }
    t
}

/// Procena bajtova za ceo fajl: video iz probnog enkoda, audio i titlovi iz izbora traka
/// (`audio_bytes` / `subtitle_bytes`).
pub fn estimate_bytes(e: &Estimate, info: &MediaInfo, r: &plan::Resolved) -> Option<(f64, f64)> {
    let d = info.duration?;
    let video = e.bytes_per_sec * d;
    let other: f64 = r.audio.iter().filter(|a| a.keep).filter_map(|a| audio_bytes(a, d)).sum::<f64>()
        + r.subtitles.iter().filter(|t| t.keep).filter_map(|t| subtitle_bytes(t, d)).sum::<f64>();
    Some((video, other))
}

/// Veličina audio trake u izlazu: Opus po bitrate-u, kopija / FLAC po izvoru (FLAC je
/// procena — bez gubitka je obično ~ kao TrueHD / DTS-HD MA izvor).
pub fn audio_bytes(a: &plan::ResolvedAudio, duration: f64) -> Option<f64> {
    match a.codec {
        crate::queue::settings::AudioCodec::Opus => Some(a.bitrate as f64 * 1000.0 / 8.0 * duration),
        _ => a.stream.bit_rate.map(|b| b as f64 / 8.0 * duration),
    }
}

/// Veličina titla (kopija) iz statistike izvora.
pub fn subtitle_bytes(t: &plan::ResolvedSubtitle, duration: f64) -> Option<f64> {
    t.stream.bit_rate.map(|b| b as f64 / 8.0 * duration)
}

/// Brzina pravog enkoda: probni enkod × naučeni odnos (`speed`); `true` = kalibrisano.
pub fn estimate_fps(e: &Estimate, r: &plan::Resolved) -> Option<(f64, bool)> {
    (e.fps > 0.0).then(|| match crate::speed::factor(&estimate_bucket(e, r)) {
        Some(f) => (e.fps * f.ratio, true),
        None => (e.fps, false),
    })
}

/// „≈ 2.1 GB (video 1.6 GB + audio 0.5 GB) · −68% · encode ≈ 25 min (14 fps)“.
pub fn estimate_text(e: &Estimate, info: &MediaInfo, r: &plan::Resolved) -> String {
    let Some(d) = info.duration else { return "unknown duration".into() };
    let Some((video, audio)) = estimate_bytes(e, info, r) else { return "unknown duration".into() };
    let total = video + audio;
    let mut parts = vec![if audio > 0.0 {
        format!("≈ {} (video {} + audio / subtitles {})", format_size(total as u64), format_size(video as u64), format_size(audio as u64))
    } else {
        format!("≈ {} (video)", format_size(total as u64))
    }];
    if let Some(src) = info.size.filter(|s| *s > 0) {
        let pct = (total / src as f64 - 1.0) * 100.0;
        parts.push(format!("{}{:.0}% vs. source", if pct < 0.0 { "−" } else { "+" }, pct.abs()));
    }
    let fps = r.video.stream.fps.unwrap_or(24.0);
    // Brzina probnog enkoda × odnos naučen iz pravih enkoda iste grupe (`speed`).
    if let Some((real, calibrated)) = estimate_fps(e, r) {
        let how = if calibrated { "calibrated" } else { "uncalibrated" };
        parts.push(format!("encode ≈ {} ({real:.1} fps, {how})", format_duration(d * fps / real)));
    }
    parts.join(" · ")
}

/// Grupa kalibracije za brzinu probnog enkoda: ona sa kojom je probni enkod rađen (posle
/// promene enkodera stara procena ne sme da dobije faktor novog — SVT 5.8 fps × faktor
/// GPU-a), a za stari keš bez nje — trenutna.
pub fn estimate_bucket(e: &Estimate, r: &plan::Resolved) -> String {
    if e.speed_bucket.is_empty() {
        crate::speed::bucket(r.video.encoder, r.video.preset, r.video.tier_height())
    } else {
        e.speed_bucket.clone()
    }
}

/// Tooltip reda Estimate: odakle je vreme enkoda.
pub fn estimate_tip(e: &Estimate, r: &plan::Resolved) -> String {
    let bucket = estimate_bucket(e, r);
    match crate::speed::factor(&bucket) {
        Some(f) => format!(
            "Size from a test encode of {} clips × 4 s spread over the video. Time: the test encode ran at {:.1} fps; real encodes with these settings ({}) were {:.2}× that speed (learned from {} encode{}), so ≈ {:.1} fps.",
            (e.seconds / 4.0).round() as u32,
            e.fps,
            bucket.replace('|', " · "),
            f.ratio,
            f.encodes,
            if f.encodes == 1 { "" } else { "s" },
            e.fps * f.ratio
        ),
        None => format!(
            "Size from a test encode of {} clips × 4 s spread over the video. Time: the test encode speed ({:.1} fps) — short clips include encoder start-up, so for 4K the real encode is usually much faster. After the first full encode with these settings ({}) the time is calibrated.",
            (e.seconds / 4.0).round() as u32,
            e.fps,
            bucket.replace('|', " · ")
        ),
    }
}

/// Kartica **Analysis**: red po merenju — stanje (spinner / ✓ / i), šta je izmereno i šta
/// to znači za enkod („→ film-grain 4“).
pub fn analysis_report(input: &Input) -> Report {
    let Input { info, frames: fa, frames_busy, analysis, stage, run, settings, encoder_busy, zscale } = *input;
    let mut button;
    let resolved = match (info, settings) {
        (Some(i), Some(s)) => plan::resolve(i, s),
        _ => None,
    };
    let light_busy = stage.starts_with("Checking");
    let estimate_busy = stage.starts_with("Test encode");

    // Zaglavlje: spinner dok bilo šta radi.
    let busy = frames_busy || !stage.is_empty() || run.is_some();
    let state = if let Some(run) = run {
        format!("Full analysis · {:.0}%", run.fraction * 100.0)
    } else if busy {
        "Quick analysis…".to_string()
    } else if analysis.quality.is_some() {
        "Full analysis done".to_string()
    } else if analysis.has_light() {
        "Quick analysis done".to_string()
    } else {
        String::new()
    };

    let mut reestimate = false;
    // Test Clips: isečci poslednjeg probnog enkoda (i zastarelog — prozor to kaže).
    let clips = !estimate_busy && analysis.estimate.as_ref().is_some_and(|e| !e.clips.is_empty());
    // Redovi čiji se tekst menja dok analiza radi (Crop, Interlace, Noise, Estimate,
    // Quality) su UVEK u jednom redu (elipsa, ceo tekst u tooltip-u) — prelamanje u
    // drugi red je menjalo visinu kartice i pomeralo kadar iznad (korisnik
    // 2026-11-28). Prelamaju se samo napomene koje se ne menjaju (`add_note`).
    // Prvo se skupe opisi redova, pa `render_rows` menja postojeće widgete na mestu.
    let specs: RefCell<Vec<RowSpec>> = RefCell::new(Vec::new());
    let put = |status: Status, key: &str, value: &str, wrap: bool| {
        specs.borrow_mut().push(RowSpec { status, key: key.into(), value: value.into(), wrap, tip: None });
    };
    let add = |status: Status, key: &str, value: &str| put(status, key, value, false);
    let add_note = |status: Status, key: &str, value: &str| put(status, key, value, true);
    // Objašnjenje napomene: tooltip na ikonici i ključu poslednjeg reda.
    let tip = |text: &str| {
        if let Some(last) = specs.borrow_mut().last_mut() {
            last.tip = Some(text.into());
        }
    };

    // ---- Crop
    match fa {
        None if frames_busy => add(Status::Busy, "Crop", "extracting frames and detecting black bars…"),
        None => add(Status::Waiting, "Crop", "waiting for the frames…"),
        Some(fa) => {
            let s = fa.crop_summary();
            let value = match s.mode {
                None => "black bars not detected".to_string(),
                Some(m) if m.is_full(fa.source_w, fa.source_h) => "no black bars — no crop needed".into(),
                Some(m) => {
                    let (t, b, l, r) = m.margins(fa.source_w, fa.source_h);
                    format!("{} — removes top {t}, bottom {b}, left {l}, right {r} px", m.label())
                }
            };
            let agree = format!("{value} · {}/{} frames agree", s.agree, s.detected);
            add(if fa.is_complete() { Status::Done } else { Status::Busy }, "Crop", &agree);
            if s.variable {
                let safe = s.safe.map(|c| c.label()).unwrap_or_default();
                add_note(Status::Note, "Aspect ratio", &format!("variable (e.g. IMAX scenes) — safe crop that cuts no frame: {safe}"));
                tip("Some scenes fill more of the frame than others (IMAX). The suggested crop keeps every frame whole, so the wider scenes keep thin black bars. Change it in Video › Crop.");
            }
        }
    }

    // ---- Dolby Vision (jedino mesto gde se napominje; traka posla i red to ne ponavljaju)
    let dv_kept = resolved.as_ref().is_some_and(|r| r.video.dolby_vision.is_some());
    if let Some(dv) = info.and_then(|i| i.primary_video()).and_then(|v| v.hdr.dolby_vision.clone()).filter(|_| dv_kept) {
        let crop = resolved.as_ref().is_some_and(|r| r.video.crop.is_some());
        add(
            Status::Done,
            "Dolby Vision",
            &format!(
                "{} → AV1 P10.{} — kept (Video › Dolby Vision){}",
                dv.label(),
                if dv.profile == 5 { 0 } else { 1 },
                if crop { " · active area reset for the crop" } else { "" }
            ),
        );
        tip(if dv.profile == 5 {
            "The RPU is copied as is. Profile 5 has no HDR10 base layer — without Dolby Vision support players show wrong colors."
        } else {
            "dovi_tool converts the RPU like profile 8.1 (the enhancement layer and its residual data are dropped — ffmpeg alone would keep them) and sets the active area (L5) to the cropped picture. The base layer is HDR10 with mastering display and MaxCLL, so players without AV1 Dolby Vision play HDR10."
        });
    } else if let Some(dv) = info.and_then(|i| i.primary_video()).and_then(|v| v.hdr.dolby_vision.clone()) {
        let hdr10 = dv.profile != 5;
        add_note(
            Status::Note,
            "Dolby Vision",
            &if hdr10 {
                format!("{} → HDR10 — the base layer is encoded with HDR10 metadata; the Dolby Vision layer is not carried over", dv.label())
            } else {
                format!("{} — no HDR10 base layer; colors in the output will be wrong", dv.label())
            },
        );
        tip(if hdr10 {
            "The output plays as HDR10 everywhere, also on Dolby Vision TVs. Dolby Vision dynamic metadata (per-scene tone mapping) is dropped."
        } else {
            "Profile 5 uses its own color space (IPTPQc2) — without the Dolby Vision metadata players show green / purple colors."
        });
    }

    // ---- Interlace
    match analysis.interlace {
        Some(i) => {
            let action = if i.is_interlaced() { " → deinterlace (bwdif)" } else { "" };
            add(Status::Done, "Interlace", &format!("{}{action}", i.label()));
        }
        None if light_busy => add(Status::Busy, "Interlace", "checking…"),
        None => add(Status::Waiting, "Interlace", "waiting…"),
    }

    // ---- Šum
    match &analysis.noise {
        Some(n) => {
            let measured = Detected { noise: Some(n.level()), grain: Some(n.seen_level()), ..Default::default() };
            let grainy = rules::grainy(&measured);
            // Šta će enkod stvarno uraditi (podešavanja posla), a ne samo predlog —
            // ručna izmena u kartici Video se vidi i ovde (korisnik 2026-12-13).
            let mut changed: Option<String> = None;
            let action = match (resolved.as_ref(), settings) {
                (Some(r), Some(s)) if r.video.encoder == EncoderKind::SvtAv1 => {
                    let d = &s.detected;
                    let sugg_fg = rules::auto_film_grain(d, rules::DEFAULT_GRAIN_DENOISE);
                    let sugg = (sugg_fg, sugg_fg > 0 && rules::DEFAULT_GRAIN_DENOISE, rules::auto_variance_boost(d));
                    let now = (r.video.film_grain, r.video.grain_denoise, r.video.variance_boost.is_some());
                    let vb_part = rules::has_grain(&measured) || now.2 != sugg.2;
                    if now == sugg {
                        format!(" → {}", grain_desc(now, vb_part))
                    } else {
                        changed = Some(format!(
                            "Changed in Video: {}. Suggested for this source: {}.",
                            grain_desc(now, true),
                            grain_desc(sugg, true)
                        ));
                        format!(" → {} (changed · suggested {})", grain_desc(now, vb_part), grain_desc(sugg, false))
                    }
                }
                (Some(r), _) if r.video.encoder == EncoderKind::X265 && grainy => " → tune grain".into(),
                _ => String::new(),
            };
            let what = match n.seen {
                // HDR taman i čist za oko, a šumovit za enkoder (Sense and Sensibility).
                Some(seen) if grainy && n.seen_level() < NoiseLevel::Moderate => format!(
                    "{} to the eye, noisy HDR signal (σ {seen:.2} / {:.2})",
                    n.seen_level().label(),
                    n.sigma
                ),
                Some(seen) => format!("{} (σ {seen:.2}, HDR signal {:.2})", n.seen_level().label(), n.sigma),
                None => format!("{} (σ {:.2})", n.level().label(), n.sigma),
            };
            add(Status::Done, "Noise", &format!("{what}{action}"));
            let hdr_tip = n.seen.map(|seen| format!(
                "HDR noise is measured twice:\n\n• on the picture as it looks (tone-mapped to SDR): σ {seen:.2} — sets the film grain strength;\n• on the HDR signal itself (PQ code values): σ {:.2} — dark noise is much stronger there and costs the encoder a lot, so it also counts for the CRF and Variance Boost.",
                n.sigma
            ));
            match (changed, hdr_tip) {
                (Some(c), Some(h)) => tip(&format!("{c}\n\n{h}")),
                (Some(c), None) => tip(&c),
                (None, Some(h)) => tip(&h),
                (None, None) => {}
            }
        }
        None if light_busy => add(Status::Busy, "Noise", "measuring…"),
        None => add(Status::Waiting, "Noise", "waiting…"),
    }

    // ---- Procena (probni enkod)
    match (&analysis.estimate, info, &resolved) {
        // Dok radi: koji isečak (blagi prekid — Stop u zaglavlju kartice).
        _ if estimate_busy => {
            let clips = ESTIMATE_CLIPS;
            let text = match stage.split_once(": ") {
                Some((_, rest)) => format!("test encode of 4 s clips — {rest}"),
                None => format!("test encode of {clips} clips × 4 s…"),
            };
            add(Status::Busy, "Estimate", &text);
            tip("A test encode of short clips spread over the video measures size and speed with the current settings. Stop (top right) finishes the clip in progress and estimates from the clips encoded so far — less accurate.");
        }
        (Some(e), Some(info), Some(r)) => {
            let mut text = estimate_text(e, info, r);
            // Dok se procena ponovo računa, tekst ostaje isti (bez dodatka). Oznaka je
            // na POČETKU — red je u jednom redu sa elipsom, na kraju se nije videla.
            let stale = e.key != plan::video_key(&r.video) && !estimate_busy;
            if stale {
                text = format!("for the old settings: {text}");
                reestimate = !estimate_busy;
            }
            add(
                if estimate_busy { Status::Busy } else if stale { Status::Note } else { Status::Done },
                "Estimate",
                &text,
            );
            if stale {
                tip("The video settings changed after the test encode, so the size and time are for the old settings. Re-estimate runs it again.");
            } else if !estimate_busy {
                tip(&estimate_tip(e, r));
            }
        }
        _ if encoder_busy => {
            add(Status::Waiting, "Estimate", "waits until the queue finishes or is paused");
            tip("A test encode now would take CPU from the running encode and measure the wrong speed. It starts by itself when the queue stops or is paused.");
        }
        _ => add(Status::Waiting, "Estimate", "after crop, interlace and noise"),
    }

    // ---- Puna analiza (CRF pretraga)
    if let Some(run) = run {
        // Jedan red (napredak je traka u zaglavlju): korak, pa izmereno kratko.
        let measured: Vec<String> = run.measured.iter().map(|(c, v)| format!("{c} → {v:.1}")).collect();
        let text = if measured.is_empty() {
            run.text.to_string()
        } else {
            format!("{} · tested CRF {}", run.text, measured.join(", "))
        };
        let line = format!("finding the CRF for VMAF {} — {text}", vmaf_label(rules::target_vmaf()));
        let line = if resolved.as_ref().is_some_and(|r| r.video.encoder.is_hw()) { line.replace("CRF", "QP") } else { line };
        add(Status::Busy, "Quality", &line);
        button = Button { label: "Cancel", action: Action::Cancel, tip: "Stop the full analysis", suggested: false, enabled: true };
    } else {
        let target = rules::target_vmaf();
        let hdr = resolved.as_ref().is_some_and(|r| rules::is_hdr(&r.video.stream));
        // Ručni CRF / QP (kartica Video): red kaže šta se stvarno koristi.
        let crf_changed = settings.is_some_and(|s| s.crf.is_some());
        // Predlog bez pune analize i odakle je: „28 (23 from Preferences + 5 for a grainy source)“, „25 for 1080p“.
        let suggested = |r: &plan::Resolved, from: &str| {
            let base = rules::default_crf(r.video.encoder, &r.video.stream, r.video.tier_height());
            let raise = settings.map_or(0, |s| {
                rules::grain_crf_raise(r.video.encoder, hdr, &s.detected, rules::grain_denoise(s))
            });
            match raise {
                0 => format!("{base} {from}"),
                n => format!("{} ({base} {from} + {n} for a grainy source)", base + n),
            }
        };
        let (status, text, label) = match (&analysis.quality, &resolved) {
            (_, Some(r)) if hdr && crf_changed => (
                Status::Done,
                format!(
                    "HDR — CRF {} (changed in Video; suggested {}). Full Analysis is not used for HDR: VMAF does not detect banding in HDR video.",
                    r.video.crf,
                    suggested(r, "from Preferences")
                ),
                "Full Analysis",
            ),
            (_, Some(r)) if hdr && r.video.encoder.is_hw() => (
                Status::Done,
                format!(
                    "HDR — QP {} from Preferences. Full Analysis is not used for HDR: VMAF does not detect banding in HDR video.",
                    rules::default_crf(r.video.encoder, &r.video.stream, r.video.tier_height())
                ),
                "Full Analysis",
            ),
            (_, Some(r)) if hdr => (
                Status::Done,
                format!(
                    "HDR — CRF {}{}. Full Analysis is not used for HDR: VMAF does not detect banding in HDR video.",
                    suggested(r, "from Preferences"),
                    if r.video.variance_boost.is_some() { ", recommended for HDR together with Variance Boost" } else { "" }
                ),
                "Full Analysis",
            ),
            (_, Some(r)) if crf_changed => (
                Status::Done,
                format!(
                    "CRF {} — changed in Video (suggested {}) · Full Analysis finds the CRF for VMAF {}",
                    r.video.crf,
                    rules::auto_crf(
                        r.video.encoder,
                        &r.video.stream,
                        &settings.map(|s| s.detected.clone()).unwrap_or_default(),
                        settings.is_some_and(rules::grain_denoise),
                        r.video.tier_height()
                    ),
                    vmaf_label(target)
                ),
                if analysis.quality.is_some() { "Run Again" } else { "Full Analysis" },
            ),
            (Some(q), Some(r)) if q.encoder != r.video.encoder => (
                Status::Note,
                format!("searched for {} (CRF {}) — the encoder has changed", q.encoder.label(), q.crf),
                "Full Analysis",
            ),
            (Some(q), Some(r)) if !FoundCrf::new(q.encoder, q.crf, q.target).applies(r.video.encoder, target) => (
                Status::Note,
                format!(
                    "searched for VMAF {} (CRF {}) — the target is now VMAF {} (Preferences), so CRF {} is used until the analysis runs again",
                    vmaf_label(q.target),
                    q.crf,
                    vmaf_label(target),
                    r.video.crf
                ),
                "Run Again",
            ),
            (Some(q), _) if q.capped => (
                Status::Note,
                format!(
                    "CRF {} · VMAF {:.1} — VMAF {} would need more than {:.0}% of the source video size (the source is already compressed), so the best CRF below that is used · {} test encodes",
                    q.crf,
                    q.vmaf,
                    vmaf_label(q.target),
                    MAX_SIZE_SHARE * 100.0,
                    q.steps.len()
                ),
                "Run Again",
            ),
            (Some(q), _) if q.vmaf < q.target => (
                Status::Note,
                format!(
                    "VMAF {} not reached — the best tested CRF {} gives VMAF {:.1} · {} test encodes",
                    vmaf_label(q.target),
                    q.crf,
                    q.vmaf,
                    q.steps.len()
                ),
                "Run Again",
            ),
            (Some(q), _) => (
                Status::Done,
                format!(
                    "CRF {} reaches VMAF {:.1} (target {}) · {} test encodes",
                    q.crf,
                    q.vmaf,
                    vmaf_label(q.target),
                    q.steps.len()
                ),
                "Run Again",
            ),
            (None, Some(r)) => (
                Status::Waiting,
                format!(
                    "not searched — CRF {} · Full Analysis finds the CRF for VMAF {} (2–10 min)",
                    suggested(r, &{
                        let (w, h) = r.video.out_size();
                        format!("for {}p", plan::res_class(w, h))
                    }),
                    vmaf_label(target)
                ),
                "Full Analysis",
            ),
            (None, None) => (Status::Waiting, "not searched".into(), "Full Analysis"),
        };
        button = Button {
            label,
            action: Action::Full,
            tip: if hdr {
                "Not used for HDR — VMAF does not detect banding in HDR video"
            } else {
                "Test encodes + VMAF: the highest CRF that reaches the quality target"
            },
            suggested: analysis.quality.is_none() && !hdr,
            enabled: !hdr,
        };
        // Probni enkod u toku: dugme je blagi prekid (procena iz urađenih isečaka).
        if estimate_busy {
            button = Button {
                label: "Stop",
                action: Action::StopEstimate,
                tip: "Stop the test encode after the clip in progress and estimate from the clips encoded so far",
                suggested: false,
                enabled: true,
            };
        }
        // GPU (VAAPI): parametar kvaliteta je QP (qindex), ne CRF.
        let text = if resolved.as_ref().is_some_and(|r| r.video.encoder.is_hw()) { text.replace("CRF", "QP") } else { text };
        // HDR: tekst se ne menja (nema pune analize), pa sme da se prelama.
        if hdr {
            add_note(status, "Quality", &text);
        } else {
            add(status, "Quality", &text);
        }
        if matches!(status, Status::Note) {
            tip("The CRF from the earlier full analysis does not fit the current settings (or could not reach the target). The encode still works with the CRF shown; Run Again searches anew.");
        }
    }

    // Red postoji od ffprobe-a (ne tek sa kadrovima) — kartica ne raste i ne pomera kadar.
    let predicted = || {
        let hdr = info.and_then(|i| i.primary_video()).is_some_and(|v| v.hdr.transfer.is_some());
        tonemap_note(hdr, zscale)
    };
    if let Some(t) = fa.map(|f| f.tonemap.clone()).unwrap_or_else(predicted) {
        let (text, long) = tonemap_tip(&t);
        add(Status::Info, "Preview", text);
        tip(long);
    }
    let mut errors = analysis.errors.clone();
    if let Some(fa) = fa {
        errors.extend(fa.errors.iter().cloned());
    }
    // Jedan red (ffmpeg greške umeju da budu dugačke — npr. menu klip od 0 s sa diska),
    // cela poruka u tooltip-u.
    if !errors.is_empty() {
        let frames = errors.iter().filter(|e| e.starts_with("frame ")).count();
        let mut short: Vec<String> = errors
            .iter()
            .filter(|e| !e.starts_with("frame "))
            .map(|e| e.split(':').next().unwrap_or(e).trim().to_string())
            .collect();
        if frames > 0 {
            short.insert(0, format!("{frames} frame{} could not be extracted", if frames == 1 { "" } else { "s" }));
        }
        add(Status::Error, "Errors", &short.join(" · "));
        tip(&errors.iter().map(|e| shorten(e, 400)).collect::<Vec<_>>().join("\n\n"));
    }
    Report { busy, progress: run.map(|r| r.fraction), state, reestimate, clips, button, rows: specs.into_inner() }
}
