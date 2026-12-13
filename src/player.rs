//! „Open in Player“ (Overview): plejer iz Preferences › General › Player.
//!
//! System Default = plejer koji sistem koristi za video (kod korisnika MPVg); pušta od
//! početka — ne zna da krene od kadra. mpv / VLC / Celluloid kreću od prikazanog kadra.
//! U meniju su samo instalirani (korisnik 2026-11-30: „ne treba širiti listu previše“).

use std::path::Path;

use gtk::{gio, glib, prelude::*};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Player {
    #[default]
    System,
    Mpvg,
    Mpv,
    Vlc,
    Celluloid,
}

impl Player {
    pub const ALL: [Self; 5] = [Self::System, Self::Mpvg, Self::Mpv, Self::Vlc, Self::Celluloid];

    pub fn label(self) -> String {
        match self {
            Self::System => match system_default_name() {
                Some(name) => format!("System Default ({name})"),
                None => "System Default".into(),
            },
            Self::Mpvg => "MPVg".into(),
            Self::Mpv => "mpv".into(),
            Self::Vlc => "VLC".into(),
            Self::Celluloid => "Celluloid".into(),
        }
    }

    fn program(self) -> Option<&'static str> {
        match self {
            Self::System => None,
            Self::Mpvg => Some("mpvg"),
            Self::Mpv => Some("mpv"),
            Self::Vlc => Some("vlc"),
            Self::Celluloid => Some("celluloid"),
        }
    }

    pub fn installed(self) -> bool {
        self.program().is_none_or(|p| glib::find_program_in_path(p).is_some())
    }

    /// Plejer kreće od prikazanog kadra.
    pub fn seeks(self) -> bool {
        matches!(self, Self::Mpv | Self::Vlc | Self::Celluloid)
    }

    /// Ponuda u Preferences: System Default + instalirani.
    pub fn available() -> Vec<Self> {
        Self::ALL.into_iter().filter(|p| p.installed()).collect()
    }

    /// Izabran plejer; deinstaliran → System Default.
    pub fn current() -> Self {
        let p = crate::settings::get().player;
        if p.installed() { p } else { Self::System }
    }
}

/// Ime podrazumevanog plejera za MKV („MPVg“), za oznaku u Preferences.
pub fn system_default_name() -> Option<String> {
    gio::AppInfo::default_for_type("video/x-matroska", false).map(|a| a.display_name().to_string())
}

/// Otvori fajl u izabranom plejeru, od `time` sekundi kad plejer to ume.
pub fn open(path: &Path, time: f64) {
    // Blu-ray naslov od više delova (`.mpls`): plejer dobija prvi `.m2ts`.
    let path = &crate::media::bluray::playable(path);
    let player = Player::current();
    let mut cmd = match player.program() {
        Some(p) => std::process::Command::new(p),
        None => {
            let uri = gio::File::for_path(path).uri();
            let _ = gio::AppInfo::launch_default_for_uri(&uri, None::<&gio::AppLaunchContext>);
            return;
        }
    };
    match player {
        Player::Mpv => {
            cmd.arg(format!("--start={time:.3}")).arg("--");
        }
        Player::Vlc => {
            cmd.arg(format!("--start-time={time:.3}"));
        }
        Player::Celluloid => {
            cmd.arg(format!("--mpv-start={time:.3}"));
        }
        _ => {}
    }
    let _ = cmd.arg(path).spawn();
}
