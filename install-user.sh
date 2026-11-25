#!/bin/bash
# Instalacija za trenutnog korisnika (bez sudo): binarka, .desktop i ikonica u ~/.local.
# Pokretanje: ./install-user.sh   (uklanjanje: ./install-user.sh --uninstall)
set -euo pipefail
cd "$(dirname "$0")"

APP_ID="rs.recast.Recast"
BIN_DIR="$HOME/.local/bin"
APPS_DIR="$HOME/.local/share/applications"
ICONS_DIR="$HOME/.local/share/icons/hicolor"

if [[ "${1:-}" == "--uninstall" ]]; then
    rm -f "$BIN_DIR/recast" "$APPS_DIR/$APP_ID.desktop" "$ICONS_DIR/scalable/apps/$APP_ID.svg"
    for s in 16 24 32 48 64 128 256 512; do rm -f "$ICONS_DIR/${s}x${s}/apps/$APP_ID.png"; done
else
    cargo build --release
    install -Dm755 target/release/recast "$BIN_DIR/recast"
    install -Dm644 "data/$APP_ID.desktop" "$APPS_DIR/$APP_ID.desktop"
    install -Dm644 "data/icons/scalable/apps/$APP_ID.svg" "$ICONS_DIR/scalable/apps/$APP_ID.svg"
    # PNG veličine za okruženja koja ne čitaju SVG iz hicolor teme.
    if command -v rsvg-convert >/dev/null; then
        for s in 16 24 32 48 64 128 256 512; do
            mkdir -p "$ICONS_DIR/${s}x${s}/apps"
            rsvg-convert -w "$s" -h "$s" "data/icons/scalable/apps/$APP_ID.svg" -o "$ICONS_DIR/${s}x${s}/apps/$APP_ID.png"
        done
    fi
fi

update-desktop-database "$APPS_DIR" 2>/dev/null || true
gtk-update-icon-cache -f -t "$ICONS_DIR" 2>/dev/null || true
echo "Done."
