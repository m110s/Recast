#!/bin/bash
# Flatpak (GNOME 51): build + bundle recast.flatpak; sa --install i instalacija za korisnika.
# Pokretanje: ./flatpak/build.sh --install
set -euo pipefail
cd "$(dirname "$0")"

# Rust zavisnosti za offline build — samo kad se Cargo.lock promeni.
if [[ ! -f cargo-sources.json || ../Cargo.lock -nt cargo-sources.json ]]; then
    python3 flatpak-cargo-generator.py ../Cargo.lock -o cargo-sources.json
fi

flatpak-builder --force-clean --repo=repo builddir rs.recast.Recast.json
# --runtime-repo: pri instalaciji flatpak sam nudi GNOME runtime sa Flathub-a.
flatpak build-bundle --runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo repo recast.flatpak rs.recast.Recast

if [[ "${1:-}" == "--install" ]]; then
    flatpak install -y --user --reinstall recast.flatpak
fi
echo "Done: flatpak/recast.flatpak"
