#!/bin/bash
# Sistemska instalacija u /usr/local (binarka, .desktop, ikonica).
# Pokretanje: ./install.sh   ili   sudo ./install.sh   (uklanjanje: --uninstall, drugi prefiks: PREFIX=/opt/recast)
# Build ide kao običan korisnik (target/ ne sme postati root-ov), kopiranje preko sudo.
set -euo pipefail
cd "$(dirname "$0")"

APP_ID="rs.recast.Recast"
PREFIX="${PREFIX:-/usr/local}"
BIN_DIR="$PREFIX/bin"
APPS_DIR="$PREFIX/share/applications"
ICONS_DIR="$PREFIX/share/icons/hicolor"
SIZES="16 24 32 48 64 128 256 512"

# Komande koje traže root: direktno ako smo već root, inače preko sudo.
if [[ $EUID -eq 0 ]]; then SUDO=(); else SUDO=(sudo); fi

refresh_caches() {
    "${SUDO[@]}" update-desktop-database "$APPS_DIR" 2>/dev/null || true
    "${SUDO[@]}" gtk-update-icon-cache -f -t "$ICONS_DIR" 2>/dev/null || true
}

if [[ "${1:-}" == "--uninstall" ]]; then
    "${SUDO[@]}" rm -f "$BIN_DIR/recast" "$APPS_DIR/$APP_ID.desktop" "$ICONS_DIR/scalable/apps/$APP_ID.svg"
    for s in $SIZES; do "${SUDO[@]}" rm -f "$ICONS_DIR/${s}x${s}/apps/$APP_ID.png"; done
    refresh_caches
    echo "Recast removed from $PREFIX."
    exit 0
fi

# Build kao korisnik koji je pozvao sudo (ili trenutni korisnik).
if [[ $EUID -eq 0 && -n "${SUDO_USER:-}" ]]; then
    sudo -u "$SUDO_USER" cargo build --release
elif [[ $EUID -eq 0 ]]; then
    echo "Run as a normal user (the script calls sudo itself) or via sudo, not from a root shell." >&2
    exit 1
else
    cargo build --release
fi

# PNG veličine se prave u privremenom folderu, pa se sve kopira odjednom.
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
if command -v rsvg-convert >/dev/null; then
    for s in $SIZES; do
        rsvg-convert -w "$s" -h "$s" "data/icons/scalable/apps/$APP_ID.svg" -o "$TMP/$s.png"
    done
fi

"${SUDO[@]}" install -Dm755 target/release/recast "$BIN_DIR/recast"
"${SUDO[@]}" install -Dm644 "data/$APP_ID.desktop" "$APPS_DIR/$APP_ID.desktop"
"${SUDO[@]}" install -Dm644 "data/icons/scalable/apps/$APP_ID.svg" "$ICONS_DIR/scalable/apps/$APP_ID.svg"
for s in $SIZES; do
    if [[ -f "$TMP/$s.png" ]]; then
        "${SUDO[@]}" install -Dm644 "$TMP/$s.png" "$ICONS_DIR/${s}x${s}/apps/$APP_ID.png"
    fi
done
refresh_caches

# Korisnička instalacija (install-user.sh) u ~/.local ima prednost nad sistemskom.
USER_HOME="$(getent passwd "${SUDO_USER:-$USER}" | cut -d: -f6)"
if [[ -e "$USER_HOME/.local/share/applications/$APP_ID.desktop" || -e "$USER_HOME/.local/bin/recast" ]]; then
    echo "Note: a user install exists in ~/.local and takes precedence; remove it with: ./install-user.sh --uninstall"
fi
echo "Recast installed to $PREFIX."
