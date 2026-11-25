//! Nedavno otvoreni fajlovi i folderi — ~/.local/state/recast/recent.json.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use gtk::glib;
use serde::{Deserialize, Serialize};

const MAX_ENTRIES: usize = 10;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub folder: bool,
    pub videos: usize,
    /// Unix vreme poslednjeg otvaranja.
    pub used: i64,
}

impl RecentEntry {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned())
    }

    /// „8 videos · yesterday“
    pub fn subtitle(&self) -> String {
        let count = if self.folder {
            format!("{} video{} · ", self.videos, if self.videos == 1 { "" } else { "s" })
        } else {
            String::new()
        };
        format!("{count}{}", relative_day(self.used))
    }
}

/// ~/.local/state/recast (zajedničko za recent.json i window.json).
pub fn state_dir() -> PathBuf {
    // XDG_STATE_HOME ili ~/.local/state (glib::user_state_dir traži noviji glib feature).
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| glib::home_dir().join(".local/state"));
    base.join("recast")
}

fn file() -> PathBuf {
    state_dir().join("recent.json")
}

pub fn load() -> Vec<RecentEntry> {
    fs::read(file())
        .ok()
        .and_then(|d| serde_json::from_slice(&d).ok())
        .unwrap_or_default()
}

/// Upisuje putanje (sa brojem nađenih video fajlova) na vrh liste i vraća novu listu.
pub fn record(paths: &[(PathBuf, usize)]) -> Vec<RecentEntry> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut list = load();
    for (path, videos) in paths.iter().filter(|(_, n)| *n > 0) {
        list.retain(|e| &e.path != path);
        list.insert(0, RecentEntry { path: path.clone(), folder: path.is_dir(), videos: *videos, used: now });
    }
    list.truncate(MAX_ENTRIES);
    save(&list);
    list
}

pub fn clear() {
    save(&[]);
}

fn save(list: &[RecentEntry]) {
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(data) = serde_json::to_vec_pretty(list) {
        let _ = fs::write(path, data);
    }
}

pub fn exists(path: &Path) -> bool {
    path.exists()
}

fn relative_day(unix: i64) -> String {
    let (Ok(then), Ok(now)) = (glib::DateTime::from_unix_local(unix), glib::DateTime::now_local()) else {
        return String::new();
    };
    let day = |d: &glib::DateTime| d.year() as i64 * 400 + d.day_of_year() as i64;
    match day(&now) - day(&then) {
        0 => "today".into(),
        1 => "yesterday".into(),
        n @ 2..=6 => format!("{n} days ago"),
        _ => then.format("%b %e").map(|s| s.to_string()).unwrap_or_default(),
    }
}
