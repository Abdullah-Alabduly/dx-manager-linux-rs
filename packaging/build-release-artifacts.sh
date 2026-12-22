#!/usr/bin/env bash
set -euo pipefail

VERSION_TAG="${1:-v2.0.0}"
VERSION_CLEAN="${VERSION_TAG#v}"
ARCH="$(uname -m)"
DEB_ARCH="amd64"
if [ "$ARCH" = "aarch64" ]; then
    DEB_ARCH="arm64"
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
rm -rf "$DIST_DIR"
mkdir -p "$DIST_DIR"

BIN="$ROOT_DIR/target/release/dx-manager"
if [ ! -x "$BIN" ]; then
    echo "Release binary missing at $BIN; building..."
    cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi

chmod +x "$ROOT_DIR/packaging/debian/postinst"

# 1. Debian / Ubuntu .deb package via cargo-deb
DEB_OUT="$DIST_DIR/dx-manager-linux_${VERSION_CLEAN}_${DEB_ARCH}.deb"
(cd "$ROOT_DIR" && cargo deb -p dex-cli --no-build --output "$DEB_OUT")
echo "Built Debian package: $DEB_OUT"

# 2. Portable AppDir layout (used for both AppImage and portable .tar.gz)
APPDIR="$DIST_DIR/DX-Manager.AppDir"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
    "$APPDIR/lib/udev/rules.d" \
    "$APPDIR/usr/share/doc/dx-manager-linux"

cp "$BIN" "$APPDIR/usr/bin/dx-manager"
chmod 755 "$APPDIR/usr/bin/dx-manager"
cp "$ROOT_DIR/packaging/desktop/dx-manager.desktop" "$APPDIR/dx-manager.desktop"
cp "$ROOT_DIR/packaging/desktop/dx-manager.desktop" "$APPDIR/usr/share/applications/dx-manager.desktop"
cp "$ROOT_DIR/packaging/icons/dx-manager.svg" "$APPDIR/dx-manager.svg"
cp "$ROOT_DIR/packaging/icons/dx-manager.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/dx-manager.svg"
if [ -f "$ROOT_DIR/packaging/icons/dx-manager.png" ]; then
    mkdir -p "$APPDIR/usr/share/icons/hicolor/256x256/apps"
    cp "$ROOT_DIR/packaging/icons/dx-manager.png" "$APPDIR/dx-manager.png"
    cp "$ROOT_DIR/packaging/icons/dx-manager.png" "$APPDIR/usr/share/icons/hicolor/256x256/apps/dx-manager.png"
fi
cp "$ROOT_DIR/packaging/udev/99-android-dex.rules" "$APPDIR/lib/udev/rules.d/99-android-dex.rules"
cp "$ROOT_DIR/LICENSE" "$ROOT_DIR/NOTICE.md" "$ROOT_DIR/README.md" "$ROOT_DIR/licenses/"* "$APPDIR/usr/share/doc/dx-manager-linux/"

cat > "$APPDIR/AppRun" <<'EOF'
#!/usr/bin/env sh
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/usr/bin/dx-manager" "$@"
EOF
chmod 755 "$APPDIR/AppRun"

# Attempt native AppImage creation when appimagetool is available (works without FUSE via --appimage-extract-and-run)
APPIMAGE_OUT="$DIST_DIR/dx-manager-linux-${VERSION_CLEAN}-${ARCH}.AppImage"
if command -v appimagetool >/dev/null 2>&1; then
    ARCH="$ARCH" appimagetool --no-appstream "$APPDIR" "$APPIMAGE_OUT" || true
elif [ -x "${APPIMAGETOOL_BIN:-}" ]; then
    ARCH="$ARCH" "$APPIMAGETOOL_BIN" --appimage-extract-and-run --no-appstream "$APPDIR" "$APPIMAGE_OUT" || true
fi

# Always emit a portable standalone .tar.gz bundle as well
TAR_STAGE="$DIST_DIR/dx-manager-linux-${VERSION_CLEAN}-${ARCH}"
mkdir -p "$TAR_STAGE/licenses"
cp "$BIN" "$TAR_STAGE/dx-manager"
cp "$ROOT_DIR/packaging/udev/99-android-dex.rules" "$TAR_STAGE/"
cp "$ROOT_DIR/packaging/desktop/dx-manager.desktop" "$TAR_STAGE/"
cp "$ROOT_DIR/packaging/icons/dx-manager.svg" "$TAR_STAGE/"
cp "$ROOT_DIR/LICENSE" "$ROOT_DIR/NOTICE.md" "$ROOT_DIR/README.md" "$TAR_STAGE/"
cp "$ROOT_DIR/licenses/"* "$TAR_STAGE/licenses/"

cat > "$TAR_STAGE/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
sudo install -Dm755 "$DIR/dx-manager" /usr/local/bin/dx-manager
sudo install -Dm644 "$DIR/99-android-dex.rules" /etc/udev/rules.d/99-android-dex.rules
sudo install -Dm644 "$DIR/dx-manager.desktop" /usr/share/applications/dx-manager.desktop
sudo install -Dm644 "$DIR/dx-manager.svg" /usr/share/icons/hicolor/scalable/apps/dx-manager.svg
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb || true
echo "Installed dx-manager to /usr/local/bin/dx-manager"
EOF
chmod 755 "$TAR_STAGE/install.sh"

TAR_OUT="$DIST_DIR/dx-manager-linux-${VERSION_CLEAN}-${ARCH}.tar.gz"
tar -C "$DIST_DIR" -czf "$TAR_OUT" "$(basename "$TAR_STAGE")"
rm -rf "$APPDIR" "$TAR_STAGE"

# 3. Generate SHA256SUMS.txt
(cd "$DIST_DIR" && sha256sum * > SHA256SUMS.txt)
echo "Generated release artifacts:"
ls -lh "$DIST_DIR"
cat "$DIST_DIR/SHA256SUMS.txt"
