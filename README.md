# Recast

AV1 konverter za filmove i serije — Rust + GTK4 + libadwaita.

## Zavisnosti (Arch)

```
sudo pacman -S --needed rust gtk4 libadwaita blueprint-compiler ffmpeg
```

## Pokretanje

```
cargo run --release
cargo run --release -- /putanja/do/filma.mkv /putanja/do/sezone/
```

Fajlovi i folderi mogu i da se prevuku u prozor; folderi se pretražuju rekurzivno i sortiraju prirodno (E2 pre E10).

Testovi: `cargo test`

Sistemska instalacija u `/usr/local` (skripta sama traži sudo): `./install.sh` (uklanjanje: `./install.sh --uninstall`)

Instalacija samo za korisnika, u `~/.local`: `./install-user.sh` (uklanjanje: `./install-user.sh --uninstall`)

## Struktura

```
build.rs              Blueprint (.blp) → .ui, pakovanje u GResource
data/ui/*.blp         UI (Blueprint)
data/style.css        globalna CSS pravila
src/main.rs           AdwApplication, akcije, prečice
src/config.rs         APP_ID, verzija
src/window/           glavni prozor: red u sidebaru sa statistikom, Pregled (kadrovi/crop), Detalji
src/queue/            QueueItem (GObject) i stanja
src/media/probe.rs    ffprobe → MediaInfo (HDR10, HDR10+, DV, Atmos, MKV BPS tagovi)
src/media/scan.rs     skupljanje video fajlova iz foldera
src/media/frames.rs   kadrovi za pregled + crop detekcija, HDR→SDR tonemap, keš
src/util.rs           formatiranje, prirodno sortiranje
```

## Prečice

| Prečica | Akcija |
|---|---|
| Ctrl+O | Dodaj fajlove |
| Ctrl+Shift+O | Dodaj foldere |
| Ctrl+W | Zatvori prozor |
| Ctrl+Q | Izlaz |
