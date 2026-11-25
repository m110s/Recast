//! Skupljanje video fajlova iz prevučenih/izabranih putanja.

use std::path::{Path, PathBuf};

use crate::util::natural_cmp;

const VIDEO_EXT: &[&str] = &[
    "mkv", "mp4", "m4v", "m2ts", "mts", "ts", "avi", "webm", "mov", "mpg", "mpeg", "vob", "wmv",
    "flv",
];
const MAX_DEPTH: usize = 6;

pub fn is_video(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| VIDEO_EXT.iter().any(|v| v.eq_ignore_ascii_case(e)))
}

/// Folderi se pretražuju rekurzivno (samo video ekstenzije, prirodno sortirano);
/// eksplicitno izabrani fajlovi se uzimaju takvi kakvi su.
pub fn collect_videos(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for path in paths {
        if path.is_dir() {
            let mut found = Vec::new();
            walk(&path, 0, &mut found);
            found.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
            out.extend(found);
        } else if path.is_file() {
            out.push(path);
        }
    }
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let hidden = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with('.'));
        if hidden {
            continue;
        }
        if path.is_dir() {
            walk(&path, depth + 1, out);
        } else if is_video(&path) {
            out.push(path);
        }
    }
}
