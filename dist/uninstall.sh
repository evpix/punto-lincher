#!/bin/sh
# Punto Lincher — удаление файлов, установленных install.sh.
# Если демон сейчас запущен, его надо завершить заранее
# (меню трея → «Выключить» или rm /tmp/punto-lincher.lock && pkill punto-lincher).
set -e

NAME="punto-lincher"
rm -f "$HOME/.local/bin/$NAME" \
      "$HOME/.local/share/applications/$NAME.desktop" \
      "$HOME/.local/share/icons/$NAME.png" \
      "$HOME/.config/autostart/$NAME.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$HOME/.local/share/applications" || true
fi
echo "Punto Lincher удалён."
