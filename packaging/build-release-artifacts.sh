#!/usr/bin/env bash
set -euo pipefail

VERSION_TAG="${1:-v4.0.0}"
VERSION_CLEAN="${VERSION_TAG#v}"
ARCH="$(uname -m)"
DEB_ARCH="amd64"
if [ "$ARCH" = "aarch64" ]; then
    DEB_ARCH="arm64"
fi

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
RUNTIME_DIR="$ROOT_DIR/staging/runtime"

# 0. Ensure official SHA-256 verified scrcpy + scrcpy-server + adb are staged
if [ ! -x "$RUNTIME_DIR/scrcpy" ] || [ ! -x "$RUNTIME_DIR/adb" ] || [ ! -f "$RUNTIME_DIR/scrcpy-server" ]; then
    chmod +x "$ROOT_DIR/scripts/bundle-scrcpy.sh"
    "$ROOT_DIR/scripts/bundle-scrcpy.sh" "$RUNTIME_DIR"
fi

# Validate .desktop entry when desktop-file-validate is available
if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$ROOT_DIR/packaging/desktop/dx-manager.desktop"
fi

rm -rf "$DIST_DIR"
mkdir -p "$DIST_DIR"

BIN="$ROOT_DIR/target/release/dx-manager"
if [ ! -x "$BIN" ]; then
    echo "Release binary missing at $BIN; building..."
    cargo build --release --manifest-path "$ROOT_DIR/Cargo.toml"
fi

chmod +x "$ROOT_DIR/packaging/debian/postinst" "$ROOT_DIR/packaging/debian/postrm"

# 1. Debian / Ubuntu .deb package (self-contained with bundled scrcpy 5.2 + adb)
DEB_OUT="$DIST_DIR/dx-manager-linux_${VERSION_CLEAN}_${DEB_ARCH}.deb"
(cd "$ROOT_DIR" && cargo deb -p dex-cli --no-build --output "$DEB_OUT")
echo "Built Debian/Ubuntu package: $DEB_OUT"

# 2. Portable AppDir layout (self-contained with bundled scrcpy 5.2 + adb)
APPDIR="$DIST_DIR/DX-Manager.AppDir"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/lib/dx-manager/runtime" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/scalable/apps" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps" \
    "$APPDIR/lib/udev/rules.d" \
    "$APPDIR/usr/share/doc/dx-manager-linux"

install -m 0755 "$BIN" "$APPDIR/usr/bin/dx-manager"
install -m 0755 "$RUNTIME_DIR/scrcpy" "$APPDIR/usr/lib/dx-manager/runtime/scrcpy"
install -m 0755 "$RUNTIME_DIR/adb" "$APPDIR/usr/lib/dx-manager/runtime/adb"
install -m 0644 "$RUNTIME_DIR/scrcpy-server" "$APPDIR/usr/lib/dx-manager/runtime/scrcpy-server"
install -m 0644 "$RUNTIME_DIR/LICENSE" "$APPDIR/usr/lib/dx-manager/runtime/LICENSE"

# AppImage desktop entry uses relative Exec=dx-manager inside AppDir
sed -e 's|^Exec=/usr/bin/dx-manager|Exec=dx-manager|' -e '/^TryExec=/d' \
    "$ROOT_DIR/packaging/desktop/dx-manager.desktop" > "$APPDIR/dx-manager.desktop"
cp "$APPDIR/dx-manager.desktop" "$APPDIR/usr/share/applications/dx-manager.desktop"

cp "$ROOT_DIR/packaging/icons/dx-manager.svg" "$APPDIR/dx-manager.svg"
cp "$ROOT_DIR/packaging/icons/dx-manager.svg" "$APPDIR/usr/share/icons/hicolor/scalable/apps/dx-manager.svg"
if [ -f "$ROOT_DIR/packaging/icons/dx-manager.png" ]; then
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
chmod 0755 "$APPDIR/AppRun"

APPIMAGE_OUT="$DIST_DIR/dx-manager-linux-${VERSION_CLEAN}-${ARCH}.AppImage"
if command -v appimagetool >/dev/null 2>&1; then
    ARCH="$ARCH" appimagetool --no-appstream "$APPDIR" "$APPIMAGE_OUT"
elif [ -x "${APPIMAGETOOL_BIN:-}" ]; then
    ARCH="$ARCH" "$APPIMAGETOOL_BIN" --appimage-extract-and-run --no-appstream "$APPDIR" "$APPIMAGE_OUT"
fi

# 3. Portable standalone Linux .tar.gz bundle (with bundled runtime/)
TAR_STAGE="$DIST_DIR/dx-manager-linux-${VERSION_CLEAN}-${ARCH}"
mkdir -p "$TAR_STAGE/runtime" "$TAR_STAGE/licenses"
install -m 0755 "$BIN" "$TAR_STAGE/dx-manager"
install -m 0755 "$RUNTIME_DIR/scrcpy" "$TAR_STAGE/runtime/scrcpy"
install -m 0755 "$RUNTIME_DIR/adb" "$TAR_STAGE/runtime/adb"
install -m 0644 "$RUNTIME_DIR/scrcpy-server" "$TAR_STAGE/runtime/scrcpy-server"
install -m 0644 "$RUNTIME_DIR/LICENSE" "$TAR_STAGE/runtime/LICENSE"
cp "$ROOT_DIR/packaging/udev/99-android-dex.rules" "$TAR_STAGE/"
cp "$ROOT_DIR/packaging/desktop/dx-manager.desktop" "$TAR_STAGE/"
cp "$ROOT_DIR/packaging/icons/dx-manager.svg" "$TAR_STAGE/"
cp "$ROOT_DIR/LICENSE" "$ROOT_DIR/NOTICE.md" "$ROOT_DIR/README.md" "$TAR_STAGE/"
cp "$ROOT_DIR/licenses/"* "$TAR_STAGE/licenses/"

cat > "$TAR_STAGE/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
sudo install -Dm755 "$DIR/dx-manager" /usr/bin/dx-manager
sudo install -Dm755 "$DIR/runtime/scrcpy" /usr/lib/dx-manager/runtime/scrcpy
sudo install -Dm755 "$DIR/runtime/adb" /usr/lib/dx-manager/runtime/adb
sudo install -Dm644 "$DIR/runtime/scrcpy-server" /usr/lib/dx-manager/runtime/scrcpy-server
sudo install -Dm644 "$DIR/runtime/LICENSE" /usr/lib/dx-manager/runtime/LICENSE
sudo install -Dm644 "$DIR/99-android-dex.rules" /etc/udev/rules.d/99-android-dex.rules
sudo install -Dm644 "$DIR/dx-manager.desktop" /usr/share/applications/dx-manager.desktop
sudo install -Dm644 "$DIR/dx-manager.svg" /usr/share/icons/hicolor/scalable/apps/dx-manager.svg
sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=usb || true
sudo update-desktop-database -q /usr/share/applications || true
sudo gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
echo "Installed dx-manager + bundled scrcpy 5.2 cleanly."
EOF
chmod 0755 "$TAR_STAGE/install.sh"

TAR_OUT="$DIST_DIR/dx-manager-linux-${VERSION_CLEAN}-${ARCH}.tar.gz"
tar -C "$DIST_DIR" -czf "$TAR_OUT" "$(basename "$TAR_STAGE")"
rm -rf "$APPDIR" "$TAR_STAGE"

(cd "$DIST_DIR" && sha256sum * > SHA256SUMS.txt)
echo "Generated Linux release artifacts:"
ls -lh "$DIST_DIR"
cat "$DIST_DIR/SHA256SUMS.txt"
