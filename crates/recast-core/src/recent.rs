//! Nedavno otvoreni fajlovi i folderi — ~/.local/state/recast/recent.json.

use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};

/// Recent ▾ ima pretragu, pa lista može da bude duža.
const MAX_ENTRIES: usize = 20;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub folder: bool,
    pub videos: usize,
    /// Ukupna veličina nađenih video fajlova (0 = nepoznato, stari zapis).
    #[serde(default)]
    pub size: u64,
    /// Unix vreme poslednjeg otvaranja.
    pub used: i64,
    /// Folder: video fajlovi nađeni pri dodavanju (Recent ▾ ih prikazuje uvučeno ispod
    /// foldera). Prazno za fajl i za stare zapise (oni se skeniraju jednom, `set_items`).
    #[serde(default)]
    pub items: Vec<RecentItem>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentItem {
    pub path: PathBuf,
    pub size: u64,
}

impl RecentItem {
    pub fn name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

impl RecentEntry {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string_lossy().into_owned())
    }

    /// „8 videos · 412 GB · yesterday“ (folder) / „4.2 GB · today“ (fajl).
    pub fn subtitle(&self) -> String {
        let mut parts = Vec::new();
        if self.folder {
            parts.push(format!("{} video{}", self.videos, if self.videos == 1 { "" } else { "s" }));
        }
        if self.size > 0 {
            parts.push(short_size(self.size));
        }
        parts.push(relative_day(self.used));
        parts.join(" · ")
    }
}

/// ~/.local/state/recast, na Windows-u %LOCALAPPDATA%\recast (recent.json, window.json…).
pub fn state_dir() -> PathBuf {
    let base = if cfg!(windows) { dirs::data_local_dir() } else { dirs::state_dir() };
    base.unwrap_or_default().join("recast")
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

/// Upisuje putanje (sa video fajlovima nađenim u njima: putanja, veličina) na vrh
/// liste. Putanje bez ijednog videa se ne pamte.
pub fn record(paths: &[(PathBuf, Vec<RecentItem>)]) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut list = load();
    for (path, found) in paths.iter().filter(|(_, f)| !f.is_empty()) {
        list.retain(|e| &e.path != path);
        let folder = path.is_dir();
        list.insert(
            0,
            RecentEntry {
                path: path.clone(),
                folder,
                videos: found.len(),
                size: found.iter().map(|i| i.size).sum(),
                used: now,
                items: if folder { found.clone() } else { Vec::new() },
            },
        );
    }
    list.truncate(MAX_ENTRIES);
    save(&list);
}

/// Folder iz starog zapisa (bez spiska videa): upiši spisak, ostalo ne diraj.
pub fn set_items(folder: &Path, items: Vec<RecentItem>) {
    let mut list = load();
    if let Some(e) = list.iter_mut().find(|e| e.path == folder) {
        e.videos = items.len();
        e.size = items.iter().map(|i| i.size).sum();
        e.items = items;
        save(&list);
    }
}

/// Stavka je ponovo korišćena (npr. otvoren fajl iz spiska foldera): na vrh, novo vreme.
pub fn touch(path: &Path) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let mut list = load();
    if let Some(pos) = list.iter().position(|e| e.path == path) {
        let mut e = list.remove(pos);
        e.used = now;
        list.insert(0, e);
        save(&list);
    }
}

/// Uklanja jednu stavku (desni klik → Remove from Recent) i vraća novu listu.
pub fn remove(path: &Path) -> Vec<RecentEntry> {
    let mut list = load();
    list.retain(|e| e.path != path);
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
    use chrono::{DateTime, Local};
    let Some(then) = DateTime::from_timestamp(unix, 0).map(|t| t.with_timezone(&Local)) else {
        return String::new();
    };
    match (Local::now().date_naive() - then.date_naive()).num_days() {
        ..=0 => "today".into(),
        1 => "yesterday".into(),
        n @ 2..=6 => format!("{n} days ago"),
        _ => then.format("%b %-d").to_string(),
    }
}

/// Kratka veličina za podnaslov: bez decimala od 100 naviše („412 GB“, „4.2 GB“, „850 MB“).
pub fn short_size(bytes: u64) -> String {
    let b = bytes as f64;
    let (v, unit) = if b >= 1e12 {
        (b / 1e12, "TB")
    } else if b >= 1e9 {
        (b / 1e9, "GB")
    } else {
        (b / 1e6, "MB")
    };
    if v >= 100.0 { format!("{v:.0} {unit}") } else { format!("{v:.1} {unit}") }
}
