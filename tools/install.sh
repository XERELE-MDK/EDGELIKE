#!/usr/bin/env bash
# Installe EDGELIKE pour l'utilisateur courant (sans sudo).
#   tools/install.sh               programme, icône et entrée de menu
#   tools/install.sh --par-defaut  en plus, ouvre les PDF avec EDGELIKE
set -euo pipefail
cd "$(dirname "$0")/.."
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin/edgelike"

cargo build --release -j3
install -Dm755 target/release/edgelike "$bin"
install -Dm644 data/dev.edgelike.Lecteur.svg "$data/icons/hicolor/scalable/apps/dev.edgelike.Lecteur.svg"
# Copies PNG pour les lanceurs qui ne lisent pas le SVG.
if command -v rsvg-convert >/dev/null; then
    for s in 48 128 256; do
        dir="$data/icons/hicolor/${s}x$s/apps"
        mkdir -p "$dir"
        rsvg-convert -w "$s" -h "$s" data/dev.edgelike.Lecteur.svg -o "$dir/dev.edgelike.Lecteur.png"
    done
fi
touch "$data/icons/hicolor" # signale le changement aux caches d'icônes
mkdir -p "$data/applications"
sed "s|@BIN@|$bin|" data/dev.edgelike.Lecteur.desktop.in > "$data/applications/dev.edgelike.Lecteur.desktop"
update-desktop-database "$data/applications" 2>/dev/null || true
echo "Installé : $bin"

if [[ "${1:-}" == "--par-defaut" ]]; then
    old="$(xdg-mime query default application/pdf || true)"
    xdg-mime default dev.edgelike.Lecteur.desktop application/pdf
    echo "PDF ouverts avec EDGELIKE. Pour revenir en arrière :"
    echo "  xdg-mime default ${old:-<aucun>} application/pdf"
fi
