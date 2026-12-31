//! Spoljni alati (ffmpeg, ffprobe, dovi_tool): gde su i kako se pokreću.
//!
//! Linux: ime alata, traži se u PATH-u. Windows: prvo `bin\` pored .exe-a (alati upakovani
//! uz aplikaciju), pa folder .exe-a, `Program Files\ffmpeg\bin`, winget i PATH; proces se
//! pokreće bez konzolnog prozora.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Komanda za spoljni alat, spremna za `.args(...)`.
pub fn command(bin: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(resolve(bin));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Putanja do alata; ako ga nema na poznatim mestima — samo ime (PATH).
fn resolve(bin: &str) -> PathBuf {
    #[cfg(windows)]
    if let Some(found) = bundled(bin) {
        return found;
    }
    PathBuf::from(bin)
}

/// Program koji postoji: upakovan uz aplikaciju ili u PATH-u.
pub fn find(bin: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    if let Some(found) = bundled(bin) {
        return Some(found);
    }
    let name = if cfg!(windows) { format!("{bin}.exe") } else { bin.to_string() };
    std::env::split_paths(&std::env::var_os("PATH")?).map(|d| d.join(&name)).find(|p| is_program(p))
}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file()
}

#[cfg(windows)]
fn bundled(bin: &str) -> Option<PathBuf> {
    let exe = format!("{bin}.exe");
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(app) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        dirs.push(app.join("bin"));
        dirs.push(app);
    }
    for var in ["ProgramFiles", "ProgramW6432"] {
        if let Some(pf) = std::env::var_os(var) {
            dirs.push(PathBuf::from(pf).join("ffmpeg").join("bin"));
        }
    }
    // `winget install Gyan.FFmpeg` menja PATH, ali ga stariji procesi ne vide.
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        dirs.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links"));
    }
    dirs.into_iter().map(|d| d.join(&exe)).find(|p| p.is_file())
}
