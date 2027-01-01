#!/bin/sh
# Remove rustshot binary + authorization desktop file.
# Print-key binding is a desktop setting: restore it manually afterwards.
set -eu

BIN_DEST="$HOME/.local/bin/rustshot"
DESKTOP_DEST="$HOME/.local/share/applications/rustshot.desktop"
ICON_DEST="$HOME/.local/share/icons/hicolor/scalable/apps/rustshot.svg"
KGLOBAL_DEST="$HOME/.local/share/kglobalaccel/rustshot.desktop"

rm -f "$BIN_DEST" "$DESKTOP_DEST" "$ICON_DEST" "$KGLOBAL_DEST"
echo "已移除 $BIN_DEST、$DESKTOP_DEST、$ICON_DEST 與 $KGLOBAL_DEST"
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
fi

if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 >/dev/null 2>&1 || true
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
    kbuildsycoca5 >/dev/null 2>&1 || true
fi

echo "請記得把 Print 鍵綁定改回原本的截圖工具（系統設定 → 快捷鍵）。"
