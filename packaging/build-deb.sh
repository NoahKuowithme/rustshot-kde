#!/bin/sh
# Build rustshot_<version>_amd64.deb by hand with dpkg-deb.
#
# Usage: packaging/build-deb.sh [binary] [output-dir]
#   binary     default: target/release/rustshot (build it first)
#   output-dir default: current directory
#
# The .desktop file declares
# X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2 (no trailing
# semicolon: KConfig list syntax would fold it into the interface name
# and silently break KWin authorization) with Exec=/usr/bin/rustshot gui
# so KWin authorizes the installed executable.
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
BIN=${1:-"$ROOT/target/release/rustshot"}
OUT_DIR=${2:-.}
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)

if [ ! -x "$BIN" ]; then
    echo "錯誤：找不到可執行檔 $BIN（先 cargo build --release）" >&2
    exit 1
fi
if [ -z "$VERSION" ]; then
    echo "錯誤：無法從 Cargo.toml 讀版本" >&2
    exit 1
fi
command -v dpkg-deb >/dev/null 2>&1 || { echo "錯誤：需要 dpkg-deb" >&2; exit 1; }

STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT INT TERM

mkdir -p "$STAGE/DEBIAN" \
         "$STAGE/usr/bin" \
         "$STAGE/usr/share/applications" \
         "$STAGE/usr/share/kglobalaccel" \
         "$STAGE/usr/share/icons/hicolor/scalable/apps" \
         "$STAGE/usr/share/metainfo" \
         "$STAGE/usr/share/doc/rustshot"
# mktemp -d is 0700 and umask may tighten the rest; dpkg-deb requires
# the control directory (and sane package dirs) to be 0755..0775.
chmod 755 "$STAGE" "$STAGE/DEBIAN" "$STAGE/usr" "$STAGE/usr/bin" \
          "$STAGE/usr/share" "$STAGE/usr/share/applications" \
          "$STAGE/usr/share/kglobalaccel" \
          "$STAGE/usr/share/icons" "$STAGE/usr/share/icons/hicolor" \
          "$STAGE/usr/share/icons/hicolor/scalable" \
          "$STAGE/usr/share/icons/hicolor/scalable/apps" \
          "$STAGE/usr/share/metainfo" \
          "$STAGE/usr/share/doc" "$STAGE/usr/share/doc/rustshot"

install -m 755 "$BIN" "$STAGE/usr/bin/rustshot"
# Strip a copy for the package; never modify the build output in place.
strip "$STAGE/usr/bin/rustshot" 2>/dev/null || true

# Desktop entry from the shared template (install.sh uses the same one
# with its own Exec path): full app identity for Kickoff/KRunner/task
# manager, right-click Desktop Actions, own icon, and the KWin
# ScreenShot2 authorization declaration.
sed 's|@EXEC@|/usr/bin/rustshot|g' "$ROOT/packaging/rustshot.desktop.in" \
    > "$STAGE/usr/share/applications/rustshot.desktop"
chmod 644 "$STAGE/usr/share/applications/rustshot.desktop"

# Global-shortcut registration: Plasma's Shortcuts settings and the
# kglobalaccel daemon read X-KDE-Shortcuts from the entry linked under
# share/kglobalaccel (the Spectacle layout). Without this link the app
# never appears in System Settings -> Shortcuts.
ln -s ../applications/rustshot.desktop \
    "$STAGE/usr/share/kglobalaccel/rustshot.desktop"

# Own icon (original artwork) and AppStream metainfo so Discover can
# show and manage the app.
install -m 644 "$ROOT/packaging/icons/rustshot.svg" \
    "$STAGE/usr/share/icons/hicolor/scalable/apps/rustshot.svg"
install -m 644 "$ROOT/packaging/metainfo/rustshot.metainfo.xml" \
    "$STAGE/usr/share/metainfo/rustshot.metainfo.xml"

install -m 644 "$ROOT/README.md" "$STAGE/usr/share/doc/rustshot/README.md"
install -m 644 "$ROOT/README.zh-TW.md" "$STAGE/usr/share/doc/rustshot/README.zh-TW.md"
install -m 644 "$ROOT/LICENSE" "$STAGE/usr/share/doc/rustshot/copyright"
if [ -f "$ROOT/packaging/changelog" ]; then
    gzip -9 -n -c "$ROOT/packaging/changelog" > "$STAGE/usr/share/doc/rustshot/changelog.gz"
    chmod 644 "$STAGE/usr/share/doc/rustshot/changelog.gz"
fi

cat > "$STAGE/DEBIAN/control" <<EOF
Package: rustshot
Version: $VERSION
Section: graphics
Priority: optional
Architecture: amd64
Maintainer: rustshot contributors
Depends: libc6, libgcc-s1, gstreamer1.0-tools, gstreamer1.0-pipewire, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, wl-clipboard, curl, ca-certificates
Recommends: tesseract-ocr, tesseract-ocr-chi-tra, gstreamer1.0-plugins-bad, gstreamer1.0-vaapi | gstreamer1.0-plugins-ugly, gstreamer1.0-pulseaudio, pulseaudio-utils, gstreamer1.0-libav
Description: Screenshot and screen recording tool for KDE Plasma Wayland
 Clean-room Rust screenshot and screen recording tool (unofficial).
 Region selection with in-place annotation, copy/save/OCR, and screen
 recording with optional system/microphone audio through the
 ScreenCast portal and PipeWire.
 .
 KDE Plasma Wayland 螢幕截圖與錄影工具（非官方，clean-room 重寫）。
 框選加即時標註、複製/儲存/取出文字，並透過 ScreenCast portal 與
 PipeWire 錄影（可錄系統聲音與麥克風）。不常駐，截完即退出。
EOF
chmod 644 "$STAGE/DEBIAN/control"

cat > "$STAGE/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
# Refresh the dynamic linker cache only; never touch user settings.
# KDE picks up the authorization .desktop via its service cache; if
# `rustshot check` reports unauthorized, run kbuildsycoca6 or re-login.
ldconfig 2>/dev/null || true
exit 0
EOF
chmod 755 "$STAGE/DEBIAN/postinst"

mkdir -p "$OUT_DIR"
OUT="$OUT_DIR/rustshot_${VERSION}_amd64.deb"
dpkg-deb --root-owner-group --build "$STAGE" "$OUT" >/dev/null
echo "$OUT"
