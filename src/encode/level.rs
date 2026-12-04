//! Level izlaza (AV1 Annex A / HEVC Annex A, Main tier) iz rezolucije i broja kadrova.
//! Enkoderi sami upisuju najmanji level koji slika traži — ovo je ista računica, za prikaz
//! u kartici Output. Provereno (2026-12-04) da se poklapa sa SVT-AV1 4.3, av1_vaapi i x265 4.3:
//! 576p25 → 3.0, 720p24 → 3.1, 1080p24 → 4.0, 1080p60 → 4.1, 3840×1608p24 → 5.0, 2160p60 → 5.1.
//! Ručni izbor levela namerno ne postoji: SVT-AV1 ga samo upiše u zaglavlje (4K sa „4.1“
//! prođe bez provere), pa niži level ne čini fajl kompatibilnijim.

use super::EncoderKind;

/// (level, najveća slika u pikselima, najveća širina, najveća visina, piksela u sekundi).
type Row = (&'static str, u64, u64, u64, u64);

/// AV1, tabela A.3 (MaxPicSize, MaxHSize, MaxVSize, MaxDisplayRate).
const AV1: &[Row] = &[
    ("2.0", 147_456, 2048, 1152, 4_423_680),
    ("2.1", 278_784, 2816, 1584, 8_363_520),
    ("3.0", 665_856, 4352, 2448, 19_975_680),
    ("3.1", 1_065_024, 5504, 3096, 31_950_720),
    ("4.0", 2_359_296, 6144, 3456, 70_778_880),
    ("4.1", 2_359_296, 6144, 3456, 141_557_760),
    ("5.0", 8_912_896, 8192, 4352, 267_386_880),
    ("5.1", 8_912_896, 8192, 4352, 534_773_760),
    ("5.2", 8_912_896, 8192, 4352, 1_069_547_520),
    ("6.0", 35_651_584, 16384, 8704, 1_069_547_520),
    ("6.1", 35_651_584, 16384, 8704, 2_139_095_040),
    ("6.2", 35_651_584, 16384, 8704, 4_278_190_080),
];

/// HEVC, tabela A.8 (MaxLumaPs, MaxLumaSr); širina i visina ≤ √(8 · MaxLumaPs).
const HEVC: &[(&str, u64, u64)] = &[
    ("1", 36_864, 552_960),
    ("2", 122_880, 3_686_400),
    ("2.1", 245_760, 7_372_800),
    ("3", 552_960, 16_588_800),
    ("3.1", 983_040, 33_177_600),
    ("4", 2_228_224, 66_846_720),
    ("4.1", 2_228_224, 133_693_440),
    ("5", 8_912_896, 267_386_880),
    ("5.1", 8_912_896, 534_773_760),
    ("5.2", 8_912_896, 1_069_547_520),
    ("6", 35_651_584, 1_069_547_520),
    ("6.1", 35_651_584, 2_139_095_040),
    ("6.2", 35_651_584, 4_278_190_080),
];

/// Najmanji level za sliku `w`×`h` pri `fps` (bez fps-a samo po veličini slike).
/// `None` = veće od najvećeg levela.
pub fn level(encoder: EncoderKind, w: u32, h: u32, fps: Option<f64>) -> Option<&'static str> {
    let (w, h) = (u64::from(w), u64::from(h));
    let pic = w * h;
    let rate = fps.map(|f| (pic as f64 * f).ceil() as u64).unwrap_or(0);
    match encoder {
        EncoderKind::SvtAv1 | EncoderKind::VaapiAv1 => AV1
            .iter()
            .find(|&&(_, ps, mw, mh, r)| pic <= ps && w <= mw && h <= mh && rate <= r)
            .map(|r| r.0),
        EncoderKind::X265 => HEVC
            .iter()
            .find(|&&(_, ps, sr)| {
                let side = ((8 * ps) as f64).sqrt() as u64;
                pic <= ps && w <= side && h <= side && rate <= sr
            })
            .map(|r| r.0),
    }
}

/// „Main profile · level 5.0“ / „Main 10 profile · level 5.1 (Main tier)“.
pub fn describe(encoder: EncoderKind, ten_bit: bool, w: u32, h: u32, fps: Option<f64>) -> String {
    let profile = match encoder {
        // AV1 Main pokriva 8- i 10-bit 4:2:0.
        EncoderKind::SvtAv1 | EncoderKind::VaapiAv1 => "Main",
        EncoderKind::X265 if ten_bit => "Main 10",
        EncoderKind::X265 => "Main",
    };
    let tier = if encoder == EncoderKind::X265 { " (Main tier)" } else { "" };
    match level(encoder, w, h, fps) {
        Some(l) => format!(
            "{} {profile} profile · level {l}{tier} — the player has to support {} level {l} or higher",
            encoder.codec(),
            encoder.codec()
        ),
        None => format!("{} {profile} profile · above the highest level", encoder.codec()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NTSC: Option<f64> = Some(24000.0 / 1001.0);

    #[test]
    fn av1_matches_encoders() {
        // Vrednosti koje su SVT-AV1 4.3 i av1_vaapi upisali (seq_level_idx 4, 5, 8, 9, 12, 13).
        let e = EncoderKind::SvtAv1;
        assert_eq!(level(e, 720, 576, Some(25.0)), Some("3.0"));
        assert_eq!(level(e, 1280, 720, NTSC), Some("3.1"));
        assert_eq!(level(e, 1920, 1080, Some(24.0)), Some("4.0"));
        assert_eq!(level(e, 1920, 1080, Some(60.0)), Some("4.1"));
        assert_eq!(level(e, 3840, 1608, NTSC), Some("5.0"));
        assert_eq!(level(e, 3840, 2160, Some(60.0)), Some("5.1"));
        assert_eq!(level(EncoderKind::VaapiAv1, 3840, 2160, NTSC), Some("5.0"));
    }

    #[test]
    fn hevc_matches_x265() {
        // x265 4.3: general_level_idc 90, 93, 120, 123, 150, 153.
        let e = EncoderKind::X265;
        assert_eq!(level(e, 720, 576, Some(25.0)), Some("3"));
        assert_eq!(level(e, 1280, 720, NTSC), Some("3.1"));
        assert_eq!(level(e, 1920, 1080, NTSC), Some("4"));
        assert_eq!(level(e, 1920, 1080, Some(60.0)), Some("4.1"));
        assert_eq!(level(e, 3840, 1608, NTSC), Some("5"));
        assert_eq!(level(e, 3840, 2160, Some(60.0)), Some("5.1"));
    }

    #[test]
    fn text() {
        assert_eq!(
            describe(EncoderKind::SvtAv1, true, 3840, 1608, NTSC),
            "AV1 Main profile · level 5.0 — the player has to support AV1 level 5.0 or higher"
        );
        assert!(describe(EncoderKind::X265, true, 1920, 1080, NTSC).starts_with("HEVC Main 10 profile · level 4 (Main tier)"));
        assert_eq!(level(EncoderKind::SvtAv1, 1920, 1080, None), Some("4.0"));
    }
}
