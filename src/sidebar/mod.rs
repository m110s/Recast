// sidebar/ — Files tab (explorer + Bookmarks).
// Kopija iz Flacsmith-a (koji ju je preuzeo iz mkv-processor-a), prilagođena
// Recast-u; kod se namerno ne deli između aplikacija (svaka ispravlja svoje
// specifičnosti).

pub mod bookmarks;
pub mod file_browser;
pub mod file_entry;
pub mod file_types;
pub mod files_tab;

pub use file_browser::AddMode;
pub use files_tab::{create_files_tab, FilesTab};

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Poslednji folder explorera — stanje, ne podešavanje: ~/.local/state/recast/files.json.
#[derive(Serialize, Deserialize)]
struct FilesState {
    folder: PathBuf,
}

fn state_file() -> PathBuf {
    crate::recent::state_dir().join("files.json")
}

pub fn load_last_folder() -> Option<PathBuf> {
    let data = std::fs::read(state_file()).ok()?;
    let state: FilesState = serde_json::from_slice(&data).ok()?;
    Some(state.folder).filter(|p| p.is_dir())
}

pub fn save_last_folder(folder: &Path) {
    let path = state_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(json) = serde_json::to_vec_pretty(&FilesState { folder: folder.to_path_buf() }) {
        let _ = std::fs::write(path, json);
    }
}
