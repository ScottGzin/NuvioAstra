#!/usr/bin/env bash
# Builds a self-contained Flatpak bundle from the Linux release binary already compiled in
# target/release/nuvio-desktop (same tree). Run inside Linux/WSL after `cargo build --release -p nuvio-desktop`.
#
# Usage: packaging/linux/flatpak/build-flatpak.sh [output.flatpak]
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$SCRIPT_DIR/../../.." && pwd)
RUNTIME_VERSION=${FLATPAK_RUNTIME_VERSION:-50}
BIN=${NUVIO_LINUX_BIN:-"$ROOT/target/release/nuvio-desktop"}
WEB_DIST="$ROOT/apps/nuvio-desktop/web/dist"
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -1)
OUT=${1:-"$ROOT/dist/linux/Nuvio-Astra-${VERSION:-0.2.0}-x86_64.flatpak"}

if [ ! -x "$BIN" ]; then
  echo "ERRO: binário Linux não encontrado em $BIN (rode: cargo build --release -p nuvio-desktop)" >&2
  exit 1
fi
if [ ! -f "$WEB_DIST/index.html" ]; then
  echo "ERRO: frontend não compilado em $WEB_DIST (rode: npm run build em apps/nuvio-desktop/web)" >&2
  exit 1
fi
if ! flatpak info "org.gnome.Platform//$RUNTIME_VERSION" >/dev/null 2>&1; then
  echo "ERRO: runtime org.gnome.Platform//$RUNTIME_VERSION não instalado (use: flatpak install flathub org.gnome.Platform//$RUNTIME_VERSION org.gnome.Sdk//$RUNTIME_VERSION)" >&2
  exit 1
fi
if ! flatpak info "org.gnome.Sdk//$RUNTIME_VERSION" >/dev/null 2>&1; then
  echo "ERRO: SDK org.gnome.Sdk//$RUNTIME_VERSION não instalado" >&2
  exit 1
fi

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
PAYLOAD="$WORK/payload"
mkdir -p "$PAYLOAD/lib"

cp "$BIN" "$PAYLOAD/nuvio-desktop"
chmod 755 "$PAYLOAD/nuvio-desktop"
cp "$SCRIPT_DIR/nuvio-astra" "$PAYLOAD/nuvio-astra"
chmod 755 "$PAYLOAD/nuvio-astra"
cp "$SCRIPT_DIR/tv.nuvio.nextgen.desktop" "$PAYLOAD/tv.nuvio.nextgen.desktop"
cp "$SCRIPT_DIR/tv.nuvio.nextgen.metainfo.xml" "$PAYLOAD/tv.nuvio.nextgen.metainfo.xml"

# Icons and licenses.
cp "$ROOT/apps/nuvio-desktop/icons/128x128.png" "$PAYLOAD/icon-128.png"
cp "$ROOT/apps/nuvio-desktop/icons/128x128@2x.png" "$PAYLOAD/icon-256.png"
cp "$SCRIPT_DIR/tv.nuvio.nextgen.png" "$PAYLOAD/icon-512.png"
cp "$ROOT/packaging/licenses/NUVIO-ASTRA-LICENSE-GPL-3.0.txt" "$PAYLOAD/LICENSE"
cp "$ROOT/packaging/licenses/THIRD_PARTY_NOTICES.md" "$PAYLOAD/THIRD_PARTY_NOTICES.md"

# libmpv + only the libraries the GNOME runtime does not provide (same soname), so the Flatpak
# stays independent from the host's /usr/lib. On WSL the host libmpv comes from libmpv2/libmpv-dev.
LIBMPV=$(find /usr/lib /lib -name 'libmpv.so.2' -o -name 'libmpv.so' 2>/dev/null | head -1)
if [ -z "$LIBMPV" ] || [ ! -e "$LIBMPV" ]; then
  echo "ERRO: libmpv.so.2 não encontrado no sistema (instale libmpv2/libmpv-dev)" >&2
  exit 1
fi
LIBMPV=$(readlink -f "$LIBMPV")
cp -L "$LIBMPV" "$PAYLOAD/lib/libmpv.so.2"
chmod 644 "$PAYLOAD/lib/libmpv.so.2"

RUNTIME_ROOT=$(flatpak info --show-location "org.gnome.Platform//$RUNTIME_VERSION" 2>/dev/null || true)
runtime_has() {
  local name=$1
  [ -n "$RUNTIME_ROOT" ] || return 1
  [ -e "$RUNTIME_ROOT/files/usr/lib/x86_64-linux-gnu/$name" ] && return 0
  [ -e "$RUNTIME_ROOT/files/lib/x86_64-linux-gnu/$name" ] && return 0
  [ -e "$RUNTIME_ROOT/files/usr/lib/$name" ] && return 0
  [ -e "$RUNTIME_ROOT/files/app/lib/$name" ] && return 0
  return 1
}
copy_needed_lib() {
  local path=$1
  [ -e "$path" ] || return 0
  local base
  base=$(basename "$path")
  case "$base" in
    ld-linux*|linux-vdso*) return 0 ;;
  esac
  runtime_has "$base" && return 0
  [ -e "$PAYLOAD/lib/$base" ] && return 0
  cp -L "$path" "$PAYLOAD/lib/$base"
  chmod 644 "$PAYLOAD/lib/$base"
}

# Full ldd closure of libmpv as installed on the host build machine.
while read -r line; do
  case "$line" in
    *"=> /"*)
      p=$(awk '{print $3}' <<<"$line")
      copy_needed_lib "$p"
      ;;
    /*)
      copy_needed_lib "${line%% *}"
      ;;
  esac
done < <(ldd "$LIBMPV")

cp "$SCRIPT_DIR/tv.nuvio.nextgen.yml" "$WORK/tv.nuvio.nextgen.yml"

echo "libs empacotadas: $(find "$PAYLOAD/lib" -maxdepth 1 -type f | wc -l) (total $(du -sh "$PAYLOAD/lib" | cut -f1))"
mkdir -p "$(dirname "$OUT")"
REPO="$WORK/repo"
STATE="$WORK/state"
BUILD="$WORK/build"
mkdir -p "$REPO" "$STATE"

flatpak-builder --force-clean --disable-rofiles-fuse --repo="$REPO" --state-dir="$STATE" \
  --default-branch=stable "$BUILD" "$WORK/tv.nuvio.nextgen.yml"
flatpak build-bundle "$REPO" "$OUT" tv.nuvio.nextgen stable \
  --runtime-repo=https://flathub.org/repo/flathub.flatpakrepo
ls -lh "$OUT"
