<p align="center">
  <img src="data/icons/scalable/apps/rs.recast.Recast.svg" width="128" alt="Recast icon">
</p>

<h1 align="center">Recast</h1>

<p align="center">AV1 / HEVC video converter for movies and TV series — GTK4 / libadwaita on Linux, a native Windows app with GPUI, one Rust core.</p>

An alternative to HandBrake with the focus on **automatic analysis of the source** and **suggested settings**:
every value is a suggestion you can see and change.

![Overview: the frame with the suggested crop and the source analysis](data/screenshots/overview.png)

## Features

- **Source analysis** — black bar (crop) detection with variable aspect ratio warnings, interlace detection,
  noise measurement (→ film grain synthesis), a short test encode for the size and time estimate,
  and an optional VMAF-based quality search (SDR).
- **Encoders** — SVT-AV1 (with Variance Boost), x265 (HEVC) and AV1 on the GPU (VAAPI on Linux; AMD AMF, NVIDIA NVENC or Intel Quick Sync on Windows);
  *Auto* picks the GPU for clean sources and SVT-AV1 for grainy ones.
- **HDR** — HDR10 metadata is carried over; Dolby Vision can be kept as AV1 profile 10.1 (needs `dovi_tool`).
- **Tracks** — per-track Copy / Opus / FLAC, downmix, language, title, default and forced flags;
  automatic selection by language rules; chapters copied or created every N minutes.
- **Many videos at once** — every episode has its own settings; *Apply Settings* copies your changes to other
  episodes (tracks are matched by language, not by index).
- **Queue** — pause / resume, lower CPU and I/O priority so the computer stays usable,
  output names from a template (`Show.S01E01.2160p.HDR.AV1.Opus.7.1.MyEncode.mkv`).
- The source file is never modified.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="data/screenshots/video.png" alt="Video settings"><br><sub><b>Video</b> — every value starts as a suggestion; a changed one is highlighted and ↶ brings the suggestion back.</sub></td>
    <td width="50%"><img src="data/screenshots/tracks.png" alt="Tracks"><br><sub><b>Tracks</b> — what happens with every audio and subtitle track, selected by language rules from Preferences.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="data/screenshots/queue.png" alt="Queue"><br><sub><b>Queue</b> — the encode in progress, with the expected output on the Output tab.</sub></td>
    <td width="50%"><img src="data/screenshots/preferences.png" alt="Preferences"><br><sub><b>Preferences</b> — encoders, default quality and encoder parameters.</sub></td>
  </tr>
  <tr>
    <td width="50%"><img src="data/screenshots/overview-dark.png" alt="Overview in the dark style"><br><sub><b>Dark style</b> — Overview.</sub></td>
    <td width="50%"><img src="data/screenshots/tracks-dark.png" alt="Tracks in the dark style"><br><sub><b>Dark style</b> — Tracks.</sub></td>
  </tr>
</table>

## Install on Windows

Windows 10 or 11, 64-bit. From the [latest release](https://github.com/m110s/Recast/releases/latest):

- `Recast-<version>-setup.exe` — installer, for the current user without administrator rights or for all users
- `Recast-<version>-portable.zip` — unpack and run `recast.exe`

Both include FFmpeg. The installer is not signed, so SmartScreen may warn the first time:
*More info › Run anyway*. The GPU encoder is offered when a test encode on your graphics card works
(*System check* in Settings). Details: [windows/README.md](windows/README.md).

## Install on Linux (Flatpak)

The easiest way: a Flatpak bundle from the [Releases](https://github.com/m110s/Recast/releases) page.
It includes everything the app needs (ffmpeg with SVT-AV1, x265, Opus, libvmaf and zimg, plus dovi_tool);
the GNOME 51 runtime comes from [Flathub](https://flathub.org).

1. Flatpak with the Flathub repository — already there on most distributions; if not, see
   [flathub.org/setup](https://flathub.org/setup) or add Flathub with:
   `flatpak remote-add --if-not-exists --user flathub https://dl.flathub.org/repo/flathub.flatpakrepo`
2. Download `recast.flatpak` from the [latest release](https://github.com/m110s/Recast/releases/latest).
3. Install it (the GNOME runtime is downloaded from Flathub the first time, a few hundred MB):
   `flatpak install --user recast.flatpak`
4. Start *Recast* from the app menu, or with `flatpak run rs.recast.Recast`.

A newer version is installed the same way, over the old one. Remove: `flatpak uninstall --user rs.recast.Recast`

Notes: the GPU encoder (VAAPI) uses the graphics drivers from Flathub (tested with AMD / Mesa); settings are kept in
`~/.var/app/rs.recast.Recast/`; *Open in Player* uses the system default player.

## Requirements (building the Linux version from source)

- GTK 4.22+ and libadwaita 1.9+
- `ffmpeg` with libsvtav1, libx265, libopus, libvmaf and zimg (`zscale`)
- optional: `dovi_tool` (Dolby Vision), a VAAPI driver with AV1 encoding (GPU encoder)

On Arch Linux:

```
sudo pacman -S --needed rust gtk4 libadwaita blueprint-compiler ffmpeg dovi-tool
```

*System Check* in the app (☰ menu or Ctrl+I) shows what was found and what is missing.

## Build and run

```
cargo run --release
```

Install system-wide into `/usr/local`: `./install.sh` (asks for sudo itself) · for the current user into `~/.local`: `./install.sh --user` · remove: the same command with `--uninstall`

### Flatpak

`./flatpak/build.sh --install` builds a Flatpak with its own ffmpeg, SVT-AV1, x265, libvmaf and dovi_tool
(needs `flatpak-builder`, the GNOME 51 SDK and the rust-stable SDK extension).

### Windows

See [windows/README.md](windows/README.md). The logic shared by both versions is in `crates/recast-core`.

## Third-party software

Recast runs [FFmpeg](https://ffmpeg.org) (with [SVT-AV1](https://gitlab.com/AOMediaCodec/SVT-AV1),
[x265](https://www.x265.org), [Opus](https://opus-codec.org), [libvmaf](https://github.com/Netflix/vmaf) and
[zimg](https://github.com/sekrit-twc/zimg)) and [dovi_tool](https://github.com/quietvoid/dovi_tool)
(on Windows its library is built into the app).
The Flatpak and the Windows packages bundle them; their licenses are in `/app/share/licenses` (Flatpak)
and in the `licenses` folder (Windows).

## Status

A personal project, **vibe-coded with [Claude](https://claude.ai)**.

Developed and tested on Arch Linux (AMD Ryzen, AMD Radeon RX 9060 XT); the Windows version is new.
It works for the author's everyday use; expect rough edges elsewhere.

## Credits

The videos in the screenshots are Blender Foundation open movies, licensed under CC BY 3.0:
*Tears of Steel* (mango.blender.org), *Sintel* (durian.blender.org) and *Big Buck Bunny* (peach.blender.org).
The Tears of Steel file was letterboxed to 1920×1080 for the crop demonstration.

## License

GPL-3.0-or-later — see [LICENSE](LICENSE).
