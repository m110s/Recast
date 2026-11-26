//! Podrazumevana pravila (Auto = predlog): CRF po rezoluciji, preset, šta sa audio
//! trakama. Kartice Video / Tracks prikazuju ove vrednosti kao predlog i dozvoljavaju
//! izmenu; kasnije ih menjaju i Preferences (profili, Tracks rules).

use crate::{
    media::probe::{AudioStream, VideoStream},
    queue::settings::AudioCodec,
};

pub const DEFAULT_PRESET: u8 = 5;
pub const DEFAULT_TUNE: u8 = 0;
/// Isključeno dok ne stigne merenje šuma.
pub const DEFAULT_FILM_GRAIN: u8 = 0;
pub const DEFAULT_KEYINT_SECS: u32 = 10;
pub const DEFAULT_TEN_BIT: bool = true;

/// CRF po visini slike: ≤720p 26, ≤1080p 28, veće (4K) 30.
pub fn default_crf(v: &VideoStream) -> u8 {
    match v.height {
        0..=720 => 26,
        721..=1200 => 28,
        _ => 30,
    }
}

/// Atmos (TrueHD / E-AC-3 JOC) se kopira — Opus gubi objekte. Opus ostaje Opus.
/// Ostalo → Opus.
pub fn default_codec(a: &AudioStream) -> AudioCodec {
    if is_atmos(a) || a.codec == "opus" { AudioCodec::Copy } else { AudioCodec::Opus }
}

/// Opus po kanalima: mono 96k, 2.0 192k, do 5.1 384k, 7.1 512k.
pub fn opus_bitrate(channels: u32) -> u32 {
    match channels {
        0 | 1 => 96,
        2 => 192,
        3..=6 => 384,
        _ => 512,
    }
}

pub fn is_atmos(a: &AudioStream) -> bool {
    a.profile.as_deref().is_some_and(|p| p.contains("Atmos"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(codec: &str, ch: u32, profile: Option<&str>) -> AudioStream {
        AudioStream { codec: codec.into(), channels: Some(ch), profile: profile.map(Into::into), ..Default::default() }
    }

    #[test]
    fn audio_rules() {
        assert_eq!(default_codec(&audio("truehd", 8, Some("Dolby TrueHD + Dolby Atmos"))), AudioCodec::Copy);
        assert_eq!(default_codec(&audio("dts", 6, Some("DTS-HD MA"))), AudioCodec::Opus);
        assert_eq!(default_codec(&audio("opus", 2, None)), AudioCodec::Copy);
        assert_eq!(opus_bitrate(6), 384);
        assert_eq!(opus_bitrate(8), 512);
        assert_eq!(opus_bitrate(2), 192);
    }

    #[test]
    fn crf_by_height() {
        let v = |h| VideoStream { height: h, ..Default::default() };
        assert_eq!(default_crf(&v(720)), 26);
        assert_eq!(default_crf(&v(1080)), 28);
        assert_eq!(default_crf(&v(2160)), 30);
    }
}
