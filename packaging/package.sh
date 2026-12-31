#!/usr/bin/env bash
# Builds the installer, portable zip and source zip into dist/.
# PDFIUM_DIR: an unpacked pdfium-win-x64.tgz from github.com/bblanchon/pdfium-binaries
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
: "${PDFIUM_DIR:?set PDFIUM_DIR to the unpacked pdfium-win-x64 folder}"
export PDFIUM_DIR=$(cd "$PDFIUM_DIR" && pwd) # build.rs puts pdfium.dll inside Folio.exe
TARGET=x86_64-pc-windows-gnu
DIST="$ROOT/dist"
STAGE="$ROOT/target/stage/Folio PDF"

cargo build --manifest-path "$ROOT/Cargo.toml" --release --target "$TARGET"

rm -rf "$ROOT/target/stage" "$DIST"
mkdir -p "$STAGE/folio-licenses" "$DIST"
cp "$ROOT/target/$TARGET/release/folio.exe" "$STAGE/Folio.exe"
cp "$PDFIUM_DIR/LICENSE" "$STAGE/folio-licenses/pdfium-binaries.txt"
cp "$PDFIUM_DIR"/licenses/* "$STAGE/folio-licenses/"
sed 's/$/\r/' "$ROOT/packaging/README.txt" > "$STAGE/README.txt"

makensis -V2 -DROOT="$ROOT" -DSTAGE="$STAGE" -DDIST="$DIST" "$ROOT/packaging/installer.nsi"
(cd "$ROOT/target/stage" && zip -qr "$DIST/FolioPDF-1.0.1-portable.zip" "Folio PDF")
(cd "$ROOT/.." && zip -qr "$DIST/FolioPDF-1.0.1-source.zip" "$(basename "$ROOT")" \
  -x "*/target/*" "*/dist/*" "*/.git/*")
ls -l "$DIST"
