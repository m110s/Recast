# Recast for Windows

The same app as the GTK/libadwaita version, with a [GPUI Kit](https://gpui-kit.com) UI.
The analysis, the suggestions, the encoding commands and the texts come from
`../crates/recast-core`, which the Linux version also uses.

## Install

Releases have an installer (`Recast-<version>-setup.exe`, for the current user without
administrator rights or for all users) and a portable folder (`Recast-<version>-portable.zip`).
GitHub Actions also builds both on every push (Actions › Windows build › Artifacts).

FFmpeg (ffmpeg, ffprobe) is in `bin\`, its license in `licenses\`. Nothing else needs to be
installed; Dolby Vision metadata is converted by the app itself (the `dolby_vision` library). Settings are kept in `%APPDATA%\recast`, the frame cache and the
window state in `%LOCALAPPDATA%\recast`; they stay after uninstalling.

## GPU encoder

AV1 on the graphics card uses AMD AMF, NVIDIA NVENC or Intel Quick Sync — the first one whose
test encode works (Settings › System check). Without one, SVT-AV1 and x265 work on any processor.

## Build

Requirements: Rust (MSVC toolchain) and Visual Studio Build Tools with the C++ workload and the
Windows SDK. The app looks for its tools in `bin\` next to `recast.exe`, then next to it, then in
`Program Files\ffmpeg\bin`, the winget links folder and `PATH`.

```powershell
cd windows
cargo run                 # debug, with a console for the log
cargo build --release     # target\release\recast.exe, no console
```

The installer: put `recast.exe`, `bin\` and `licenses\` in one folder and run
[Inno Setup 6](https://jrsoftware.org/isinfo.php)
(`iscc /DAppVersion=0.32.0 /DStageDir=<folder> windows\installer\recast.iss`), or see
`.github/workflows/windows.yml`.

This folder is its own Cargo workspace with its own `Cargo.lock`, so the GPUI stack stays out of
the Linux and Flatpak build. It also builds and runs on Linux, for development only.

Files and folders can be passed on the command line (`recast.exe "D:\Show\Season 1"`) or dropped
on the window.

For testing: `RECAST_TAB=0…2` picks the sidebar tab, `RECAST_PAGE=0…3` the job page,
`RECAST_THEME=dark|light` overrides the theme and `RECAST_PREFS=0…9` opens Settings on that page.
