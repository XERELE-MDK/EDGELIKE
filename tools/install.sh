#!/usr/bin/env bash
# Installs Leafstack for the current user, without sudo (messages follow the system language).
# Installe Leafstack pour l'utilisateur courant (sans sudo).
#   tools/install.sh               programme, icône et entrée de menu
#   tools/install.sh --default     en plus, ouvre les PDF avec Leafstack (ou --par-defaut)
set -euo pipefail
cd "$(dirname "$0")/.."
say() { # anglais, français
    case "${LEAFSTACK_LANG:-${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}}" in
        fr | fr_*) echo "$2" ;;
        *) echo "$1" ;;
    esac
}
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin/leafstack"

cargo build --release -j3
install -Dm755 target/release/leafstack "$bin"
install -Dm644 data/dev.leafstack.Leafstack.svg "$data/icons/hicolor/scalable/apps/dev.leafstack.Leafstack.svg"
# Copies PNG pour les lanceurs qui ne lisent pas le SVG.
if command -v rsvg-convert >/dev/null; then
    for s in 48 128 256; do
        dir="$data/icons/hicolor/${s}x$s/apps"
        mkdir -p "$dir"
        rsvg-convert -w "$s" -h "$s" data/dev.leafstack.Leafstack.svg -o "$dir/dev.leafstack.Leafstack.png"
    done
fi
touch "$data/icons/hicolor" # signale le changement aux caches d'icônes
mkdir -p "$data/applications"
# Chemin complet de l'icône : un lanceur déjà ouvert (Caelestia, Quickshell…) ne relit pas
# la liste des icônes, et ne trouverait pas la nôtre par son nom avant d'être relancé.
sed -e "s|@BIN@|$bin|" -e "s|^Icon=.*|Icon=$data/icons/hicolor/scalable/apps/dev.leafstack.Leafstack.svg|" \
    data/dev.leafstack.Leafstack.desktop.in > "$data/applications/.leafstack.tmp"
# Remplacé d'un coup : les lanceurs ouverts surveillent le dossier, pas le contenu des fichiers.
mv "$data/applications/.leafstack.tmp" "$data/applications/dev.leafstack.Leafstack.desktop"
update-desktop-database "$data/applications" 2>/dev/null || true

# Ancien nom du programme : retirer ses fichiers d'installation, jamais ses données
# (reprises par Leafstack à son premier lancement).
old_id=dev.edgelike.Lecteur
if [[ -e "$data/applications/$old_id.desktop" || -e "$HOME/.local/bin/edgelike" ]]; then
    [[ "$(xdg-mime query default application/pdf || true)" == "$old_id.desktop" ]] &&
        xdg-mime default dev.leafstack.Leafstack.desktop application/pdf
    rm -f "$HOME/.local/bin/edgelike" "$data/applications/$old_id.desktop" \
        "$data/icons/hicolor/scalable/apps/$old_id.svg" \
        "$data"/icons/hicolor/{48x48,128x128,256x256}/apps/"$old_id.png"
    update-desktop-database "$data/applications" 2>/dev/null || true
    say "Removed the old EDGELIKE program." "Ancien programme EDGELIKE retiré."
fi
say "Installed: $bin" "Installé : $bin"

if [[ "${1:-}" == "--default" || "${1:-}" == "--par-defaut" ]]; then
    old="$(xdg-mime query default application/pdf || true)"
    xdg-mime default dev.leafstack.Leafstack.desktop application/pdf
    say "PDFs now open with Leafstack. To go back:" "PDF ouverts avec Leafstack. Pour revenir en arrière :"
    echo "  xdg-mime default ${old:-<none>} application/pdf"
fi
