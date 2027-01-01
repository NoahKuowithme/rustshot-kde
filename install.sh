#!/bin/sh
# rustshot installer (prototype).
#
# KWin authorizes ScreenShot2 callers by matching /proc/<pid>/exe against
# the Exec= line of a .desktop file that declares
# X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2.
# Therefore the binary is COPIED (never symlinked) to ~/.local/bin and the
# .desktop Exec= uses the absolute path expanded at install time.
set -eu

SRC_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
BIN_DIR="$HOME/.local/bin"
APP_DIR="$HOME/.local/share/applications"
ICON_DIR="$HOME/.local/share/icons/hicolor/scalable/apps"
KGLOBAL_DIR="$HOME/.local/share/kglobalaccel"
BIN_DEST="$BIN_DIR/rustshot"
DESKTOP_DEST="$APP_DIR/rustshot.desktop"
ICON_DEST="$ICON_DIR/rustshot.svg"
KGLOBAL_DEST="$KGLOBAL_DIR/rustshot.desktop"

mkdir -p "$BIN_DIR" "$APP_DIR" "$ICON_DIR" "$KGLOBAL_DIR"

# Pick a binary: bundled prebuilt first, then a local release build,
# otherwise build from source.
BIN_SRC=""
if [ -x "$SRC_DIR/bin/rustshot" ]; then
    BIN_SRC="$SRC_DIR/bin/rustshot"
elif [ -x "$SRC_DIR/target/release/rustshot" ]; then
    BIN_SRC="$SRC_DIR/target/release/rustshot"
else
    export PATH="$HOME/.cargo/bin:$PATH"
    if ! command -v cargo >/dev/null 2>&1; then
        echo "錯誤：找不到預編譯 binary，也找不到 cargo 可從原始碼建置。" >&2
        echo "請安裝 Rust 工具鏈（rustup）後再跑一次。" >&2
        exit 1
    fi
    echo "從原始碼建置（cargo build --release -j2）..."
    (cd "$SRC_DIR" && cargo build --release -j2)
    BIN_SRC="$SRC_DIR/target/release/rustshot"
fi

# Copy, do not symlink: KWin resolves the real executable path.
install -m 755 "$BIN_SRC" "$BIN_DEST"
echo "已安裝執行檔：$BIN_DEST"

# Desktop entry from the shared template (the deb uses the same one
# with Exec=/usr/bin/rustshot): full app identity for Kickoff/KRunner/
# task manager plus the KWin authorization declaration.
# NOTE: X-KDE-DBUS-Restricted-Interfaces is a KConfig comma-separated list.
# A trailing semicolon becomes part of the interface name and silently
# breaks authorization. Do not add one (the template has none).
sed "s|@EXEC@|$BIN_DEST|g" "$SRC_DIR/packaging/rustshot.desktop.in" > "$DESKTOP_DEST"
chmod 644 "$DESKTOP_DEST"
echo "已寫入授權桌面檔：$DESKTOP_DEST"

# Global-shortcut registration link: System Settings -> Shortcuts and
# kglobalaccel read X-KDE-Shortcuts via share/kglobalaccel (Spectacle
# layout). Relative target so it tracks the applications entry.
ln -sf ../applications/rustshot.desktop "$KGLOBAL_DEST"
echo "已建立快捷鍵註冊連結：$KGLOBAL_DEST"

# Own icon so Kickoff/KRunner/task manager show rustshot's artwork.
install -m 644 "$SRC_DIR/packaging/icons/rustshot.svg" "$ICON_DEST"
echo "已安裝圖示：$ICON_DEST"
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "$HOME/.local/share/icons/hicolor" 2>/dev/null || true
fi

if command -v kbuildsycoca6 >/dev/null 2>&1; then
    kbuildsycoca6 >/dev/null 2>&1 || true
    echo "已刷新 KDE 服務快取（kbuildsycoca6）。"
elif command -v kbuildsycoca5 >/dev/null 2>&1; then
    kbuildsycoca5 >/dev/null 2>&1 || true
    echo "已刷新 KDE 服務快取（kbuildsycoca5）。"
else
    echo "警告：找不到 kbuildsycoca6，請登出再登入讓授權生效。"
fi

if ! command -v wl-copy >/dev/null 2>&1; then
    echo "警告：找不到 wl-copy，複製到剪貼簿功能不可用。請安裝 wl-clipboard 套件。"
fi

echo ""
echo "下一步："
echo "  1. 驗證授權：  $BIN_DEST check"
echo "     若 check 說未授權，先登出再登入（KWin 可能還用舊快取），再跑一次 check。"
echo "  2. 快捷鍵：系統設定 → 快捷鍵搜 rustshot（預設 Print 框選、Shift+Print 全螢幕、"
echo "     Meta+Shift+R 錄影，可在此改綁）。與 Spectacle 預設衝突：請先解除其 Print"
echo "     綁定避免兩個一起觸發；改完跑 kbuildsycoca6 或重新登入後生效。"
echo "  3. 回退：執行 ./uninstall.sh，並把 Print 綁定改回原本的截圖工具。"
