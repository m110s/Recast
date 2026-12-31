//! „Open in Player“ (Overview): plejer iz Preferences › General › Player.
//!
//! System Default = plejer koji sistem koristi za video (kod korisnika MPVg); pušta od
//! početka — ne zna da krene od kadra. mpv / VLC / Celluloid kreću od prikazanog kadra.
//! U meniju su samo instalirani (korisnik 2026-11-30: „ne treba širiti listu previše“).

use std::path::Path;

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
        self.program().is_none_or(|p| find(p).is_some())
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

/// Podrazumevani plejer sistema: ime i otvaranje daje aplikacija (GTK preko GIO-a,
/// Windows preko ljuske) — logika ne zna za UI biblioteke.
pub struct SystemPlayer {
    pub name: fn() -> Option<String>,
    pub open: fn(&Path),
}

static SYSTEM: std::sync::OnceLock<SystemPlayer> = std::sync::OnceLock::new();

/// Poziva se jednom, pri startu aplikacije.
pub fn set_system_player(p: SystemPlayer) {
    let _ = SYSTEM.set(p);
}

/// Ime podrazumevanog plejera za MKV („MPVg“), za oznaku u Preferences.
pub fn system_default_name() -> Option<String> {
    SYSTEM.get().and_then(|s| (s.name)())
}

/// Program plejera. Windows: instalacioni folderi (VLC i MPVg ne ulaze u PATH), pa PATH.
fn find(bin: &str) -> Option<std::path::PathBuf> {
    if cfg!(windows) {
        let at = |var: &str, rest: &str| std::env::var_os(var).map(|v| std::path::PathBuf::from(v).join(rest));
        let known = match bin {
            "vlc" => vec![at("ProgramFiles", r"VideoLAN\VLC\vlc.exe"), at("ProgramFiles(x86)", r"VideoLAN\VLC\vlc.exe")],
            "mpvg" => vec![at("LOCALAPPDATA", r"Programs\MPVg\mpvg.exe"), at("ProgramFiles", r"MPVg\mpvg.exe")],
            "mpv" => vec![at("ProgramFiles", r"mpv\mpv.exe"), at("LOCALAPPDATA", r"Programs\mpv\mpv.exe")],
            _ => vec![],
        };
        if let Some(p) = known.into_iter().flatten().find(|p| p.is_file()) {
            return Some(p);
        }
    }
    crate::tools::find(bin)
}

/// Otvori fajl u izabranom plejeru, od `time` sekundi kad plejer to ume.
pub fn open(path: &Path, time: f64) {
    // Blu-ray naslov od više delova (`.mpls`): plejer dobija prvi `.m2ts`.
    let path = &crate::media::bluray::playable(path);
    let player = Player::current();
    let mut cmd = match player.program() {
        Some(p) => std::process::Command::new(find(p).unwrap_or_else(|| p.into())),
        None => {
            if let Some(s) = SYSTEM.get() {
                (s.open)(path);
            }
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
