//! Podrazumevana pravila (Auto): CRF po rezoluciji, preset, šta sa audio trakama.
//! Kasnije ih menjaju Preferences (profili, Tracks rules).

use crate::media::probe::{AudioStream, VideoStream};

pub const DEFAULT_PRESET: u8 = 5;

/// CRF po visini slike: ≤720p 26, ≤1080p 28, veće (4K) 30.
pub fn default_crf(v: &VideoStream) -> u8 {
    match v.height {
        0..=720 => 26,
        721..=1200 => 28,
        _ => 30,
    }
}

/// Atmos (TrueHD / E-AC-3 JOC) se kopira — Opus gubi objekte. Opus ostaje Opus.
/// Ostalo → Opus po kanalima: mono 96k, 2.0 192k, do 5.1 384k, 7.1 512k.
pub fn default_audio(a: &AudioStream) -> super::AudioAction {
    use super::AudioAction;
    if is_atmos(a) || a.codec == "opus" {
        return AudioAction::Copy;
    }
    AudioAction::Opus(opus_bitrate(a.channels.unwrap_or(2)))
}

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
    use crate::encode::AudioAction;

    fn audio(codec: &str, ch: u32, profile: Option<&str>) -> AudioStream {
        AudioStream { codec: codec.into(), channels: Some(ch), profile: profile.map(Into::into), ..Default::default() }
    }

    #[test]
    fn audio_rules() {
        assert_eq!(default_audio(&audio("truehd", 8, Some("Dolby TrueHD + Dolby Atmos"))), AudioAction::Copy);
        assert_eq!(default_audio(&audio("dts", 6, Some("DTS-HD MA"))), AudioAction::Opus(384));
        assert_eq!(default_audio(&audio("ac3", 2, None)), AudioAction::Opus(192));
        assert_eq!(default_audio(&audio("truehd", 8, None)), AudioAction::Opus(512));
        assert_eq!(default_audio(&audio("opus", 2, None)), AudioAction::Copy);
    }

    #[test]
    fn crf_by_height() {
        let v = |h| VideoStream { height: h, ..Default::default() };
        assert_eq!(default_crf(&v(720)), 26);
        assert_eq!(default_crf(&v(1080)), 28);
        assert_eq!(default_crf(&v(2160)), 30);
    }
}
