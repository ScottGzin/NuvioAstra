#!/usr/bin/env bash
# Opens Nuvio Astra with an isolated local demo profile and a simulated addon.
# No Nuvio account or personal data is used, and the normal app data directory is not touched.
#
# Usage:
#   packaging/linux/flatpak/demo/run-demo.sh [flatpak|host] [app arguments]
#
# The normal demo opens the Nuvio account screen first (same first-run behavior as the app):
# click "Continuar sem conta" to enter the simulated profile. For automated checks that should go
# straight to the simulated catalogs, set NUVIO_DEMO_SKIP_LOGIN=1.
#
# Examples:
#   packaging/linux/flatpak/demo/run-demo.sh flatpak
#   NUVIO_DEMO_SKIP_LOGIN=1 packaging/linux/flatpak/demo/run-demo.sh flatpak --selftest-addon "Nuvio Demo" /tmp/demo-report.json
#   NUVIO_DEMO_SKIP_LOGIN=1 packaging/linux/flatpak/demo/run-demo.sh host --selftest-addon "Nuvio Demo" /tmp/demo-report.json
set -euo pipefail

SCRIPT_DIR=$(cd "$(dirname "$0")" && pwd)
ROOT=$(cd "$SCRIPT_DIR/../../../.." && pwd)
MODE=${1:-flatpak}
if [ "$#" -gt 0 ]; then shift; fi

APP_ID=tv.nuvio.nextgen
PORT=${NUVIO_DEMO_PORT:-8791}
BASE="http://127.0.0.1:$PORT"
SAMPLE_URL=${NUVIO_DEMO_SAMPLE_DOWNLOAD:-"https://test-videos.co.uk/vids/bigbuckbunny/mp4/h264/360/Big_Buck_Bunny_360_10s_1MB.mp4"}
CACHE_DIR="${XDG_CACHE_HOME:-$HOME/.cache}/nuvio-demo"
BUNDLED_SAMPLE="$SCRIPT_DIR/sample.mp4"
if [ -s "$BUNDLED_SAMPLE" ]; then
  SAMPLE="$BUNDLED_SAMPLE"
else
  SAMPLE="$CACHE_DIR/sample.mp4"
fi

SERVER_PID=""
cleanup() {
  if [ -n "$SERVER_PID" ]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
  fi
}
trap cleanup EXIT

if ! command -v python3 >/dev/null 2>&1; then
  echo "ERRO: python3 é necessário para o addon de demonstração." >&2
  exit 1
fi

# Local sample: lets the mock addon require a demo request header and test playback without
# leaving localhost. The repository ships a small generated clip; if it is missing, try to fetch
# a public test clip, and if that also fails the server falls back to a public test video.
if [ ! -s "$SAMPLE" ]; then
  mkdir -p "$CACHE_DIR"
  if python3 - "$SAMPLE_URL" "$SAMPLE.tmp" <<'PY'
import sys
import urllib.request

try:
    with urllib.request.urlopen(sys.argv[1], timeout=60) as response, open(sys.argv[2], "wb") as out:
        while True:
            chunk = response.read(65536)
            if not chunk:
                break
            out.write(chunk)
except Exception:
    raise SystemExit(1)
PY
  then
    mv "$SAMPLE.tmp" "$SAMPLE"
  else
    rm -f "$SAMPLE.tmp"
    echo "[demo] não foi possível baixar o vídeo local; usando vídeo público de teste"
  fi
fi

http_get() {
  python3 -c 'import sys, urllib.request; sys.stdout.write(urllib.request.urlopen(sys.argv[1], timeout=float(sys.argv[2])).read().decode("utf-8", "replace"))' "$1" "$2" 2>/dev/null
}

health_is_ours() {
  http_get "$BASE/health" 2 | grep -q '"addon": "tv.nuvio.demo"'
}

if ! health_is_ours; then
  if http_get "$BASE/health" 1 >/dev/null; then
    echo "ERRO: a porta $PORT já está em uso por outro processo." >&2
    exit 1
  fi
  NUVIO_DEMO_PORT="$PORT" NUVIO_DEMO_VIDEO="$SAMPLE" \
    python3 "$SCRIPT_DIR/mock_addon_server.py" >/tmp/nuvio-demo-addon.log 2>&1 &
  SERVER_PID=$!
  for _ in $(seq 1 30); do
    if health_is_ours; then break; fi
    sleep 0.1
  done
  if ! health_is_ours; then
    echo "ERRO: o addon de demonstração não iniciou; veja /tmp/nuvio-demo-addon.log" >&2
    exit 1
  fi
fi

if [ "$MODE" = "flatpak" ]; then
  if ! flatpak info "$APP_ID" >/dev/null 2>&1; then
    echo "ERRO: Flatpak $APP_ID não instalado. Instale o .flatpak de teste primeiro." >&2
    exit 1
  fi
  DEMO_DATA_HOME="$HOME/.var/app/$APP_ID/data/demo"
  APP_DATA_DIR="$DEMO_DATA_HOME/nuvio-nextgen"
  python3 "$SCRIPT_DIR/seed_demo_data.py" "$APP_DATA_DIR" "$BASE"
  flatpak run --env="NUVIO_DATA_HOME=$DEMO_DATA_HOME" "$APP_ID" "$@"
elif [ "$MODE" = "host" ]; then
  BIN=${NUVIO_HOST_BIN:-"$ROOT/target/release/nuvio-desktop"}
  if [ ! -x "$BIN" ]; then
    echo "ERRO: binário Linux não encontrado em $BIN (compile com: cargo build --release -p nuvio-desktop)." >&2
    exit 1
  fi
  DEMO_DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}/nuvio-demo"
  APP_DATA_DIR="$DEMO_DATA_HOME/nuvio-nextgen"
  python3 "$SCRIPT_DIR/seed_demo_data.py" "$APP_DATA_DIR" "$BASE"
  XDG_DATA_HOME="$DEMO_DATA_HOME" "$BIN" "$@"
else
  echo "ERRO: modo desconhecido '$MODE' (use flatpak ou host)." >&2
  exit 2
fi
