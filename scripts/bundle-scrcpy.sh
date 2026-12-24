#!/usr/bin/env bash
# Reproducibly fetch and SHA-256 verify official open-source Genymobile scrcpy (Apache-2.0)
# for Linux x86_64, staging `scrcpy`, `scrcpy-server`, `adb`, and `LICENSE` into `staging/runtime/`.
set -euo pipefail

SCRCPY_VERSION="v5.2"
ARCHIVE_NAME="scrcpy-linux-x86_64-${SCRCPY_VERSION}.tar.gz"
DOWNLOAD_URL="https://github.com/Genymobile/scrcpy/releases/download/${SCRCPY_VERSION}/${ARCHIVE_NAME}"
EXPECTED_SHA256="b5a13b73dd82d39dd2816b68e28c2f1ef8944d116b29b21b7f0ffd4cda174a9d"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:-$ROOT_DIR/staging/runtime}"
CACHE_FILE="${TMPDIR:-/tmp}/${ARCHIVE_NAME}"

mkdir -p "$OUT_DIR"

if [ ! -f "$CACHE_FILE" ]; then
    echo "Downloading official Genymobile scrcpy ${SCRCPY_VERSION} (Linux x86_64)..."
    curl -fsSL --retry 3 --retry-delay 2 "$DOWNLOAD_URL" -o "$CACHE_FILE"
fi

echo "Verifying SHA-256 checksum for ${ARCHIVE_NAME}..."
echo "${EXPECTED_SHA256}  ${CACHE_FILE}" | sha256sum -c -

TMP_EXTRACT="$(mktemp -d)"
trap 'rm -rf "$TMP_EXTRACT"' EXIT
tar -xzf "$CACHE_FILE" -C "$TMP_EXTRACT"

SRC_DIR="$TMP_EXTRACT/scrcpy-linux-x86_64-${SCRCPY_VERSION}"
install -m 0755 "$SRC_DIR/scrcpy" "$OUT_DIR/scrcpy"
install -m 0755 "$SRC_DIR/adb" "$OUT_DIR/adb"
install -m 0644 "$SRC_DIR/scrcpy-server" "$OUT_DIR/scrcpy-server"
install -m 0644 "$SRC_DIR/LICENSE" "$OUT_DIR/LICENSE"

echo "Staged verified scrcpy ${SCRCPY_VERSION} runtime in $OUT_DIR:"
"$OUT_DIR/scrcpy" --version | head -n 2
ls -lh "$OUT_DIR"
