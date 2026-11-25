//! Veličina glavnog prozora između pokretanja — ~/.local/state/recast/window.json.
//!
//! Čuva se pri zatvaranju prozora (`close-request`). Pamti se „normalna“ veličina
//! (`default-width/height`), pa posle maksimizovanog prozora povratak ostaje na staroj veličini.

use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::recent;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct WindowState {
    pub width: i32,
    pub height: i32,
    #[serde(default)]
    pub maximized: bool,
}

fn file() -> PathBuf {
    recent::state_dir().join("window.json")
}

pub fn load() -> Option<WindowState> {
    let data = fs::read(file()).ok()?;
    let state: WindowState = serde_json::from_slice(&data).ok()?;
    // Pokvaren ili besmislen zapis se ignoriše (ostaje podrazumevana veličina iz Blueprint-a).
    (state.width >= 360 && state.height >= 300).then_some(state)
}

pub fn save(state: WindowState) {
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(&state) {
        let _ = fs::write(path, json);
    }
}
