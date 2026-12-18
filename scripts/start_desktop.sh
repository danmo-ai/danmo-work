#!/usr/bin/env bash
# Dev: Rust API (server-rust) + Tauri Desktop (Vite HMR via beforeDevCommand)
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=out_paths.sh
source "$SCRIPT_DIR/out_paths.sh"
# shellcheck source=dev_process.sh
source "$SCRIPT_DIR/dev_process.sh"

APP_NAME="${DQ_APP_NAME:-danmo-work}"
BACKEND_PORT="${DQ_BACKEND_PORT}"

dq_ensure_out_layout
"$SCRIPT_DIR/stop.sh" 2>/dev/null || true

echo "==> Starting $APP_NAME (dev-desktop) [${DQ_PROJECT}]"
echo "    Backend : http://127.0.0.1:${BACKEND_PORT}"
echo "    Desktop : Tauri webview (Vite HMR on :${DQ_FRONTEND_PORT})"

cd "$DQ_ROOT/frontend"
if [[ ! -d node_modules ]] || [[ package-lock.json -nt node_modules ]]; then
  # Visible progress: otherwise the banner looks "stuck" while npm talks to the registry.
  # --prefer-offline avoids a full re-fetch when cache/node_modules already exist;
  # --no-audit/--no-fund skip slow network side-channels that often hang on bad links.
  echo "==> Installing frontend deps (npm install --prefer-offline)..."
  npm install --prefer-offline --no-audit --no-fund
  # Refresh mtime so a killed mid-install cannot force reinstall on every restart
  # (npm may touch package-lock.json before finishing).
  touch node_modules
fi

# Tauri externalBin requires a target-tripled sidecar even in dev.
OS="$(uname -s)"
ARCH="$(uname -m)"
case "$OS-$ARCH" in
  Darwin-arm64) TRIPLE="aarch64-apple-darwin" ;;
  Darwin-x86_64) TRIPLE="x86_64-apple-darwin" ;;
  Linux-x86_64) TRIPLE="x86_64-unknown-linux-gnu" ;;
  MINGW*-x86_64|MSYS*-x86_64|CYGWIN*-x86_64) TRIPLE="x86_64-pc-windows-msvc" ;;
  *)
    echo "Unsupported platform: $OS-$ARCH" >&2
    exit 1
    ;;
esac
SIDECAR_NAME="danmo-work-backend-$TRIPLE"
if [[ "$TRIPLE" == *"-pc-windows-msvc" ]]; then
  SIDECAR_NAME="$SIDECAR_NAME.exe"
fi
SIDECAR_PATH="$DQ_ROOT/desktop/src-tauri/bin/$SIDECAR_NAME"
# Rebuild the Rust backend so embedded resources/skills/agents stay current.
DEV_BACKEND_BIN="$DQ_RUN_DIR/backend-bin"
echo "==> Building Rust dev backend -> $DEV_BACKEND_BIN"
VERSION="$(git -C "$DQ_ROOT" describe --tags --always --dirty 2>/dev/null || echo dev)"
VERSION="${VERSION#v}"
(cd "$DQ_ROOT/server-rust" && DANMO_APP_VERSION="$VERSION" cargo +1.100.1 build --offline)
cp -f "$DQ_ROOT/server-rust/target/debug/danmo-work-server" "$DEV_BACKEND_BIN"
mkdir -p "$(dirname "$SIDECAR_PATH")"
cp -f "$DEV_BACKEND_BIN" "$SIDECAR_PATH"
# Keep ~/.danmo-work/bin in sync when present (some launch paths use it).
if [[ -d "$HOME/.danmo-work/bin" ]]; then
  cp -f "$DEV_BACKEND_BIN" "$HOME/.danmo-work/bin/danmo-work-backend"
fi
# Stage platform first-launch script (post-install hooks; CodeGraph CLI comes from market).
case "$(uname -s)" in
  Darwin)
    # Native macOS input helper: macOS-only externalBin (tauri.macos.conf.json).
    # tauri-build fails when it is missing, so build it before `tauri dev`.
    DARWIN_INPUT="$DQ_ROOT/desktop/src-tauri/bin/dq-darwin-input-$TRIPLE"
    echo "==> Building native macOS input helper -> $DARWIN_INPUT"
    if xcrun clang -O2 -Wall -Wextra -Werror \
      -o "$DARWIN_INPUT" "$DQ_ROOT/core/runtime/computer/native/darwin_input.c" \
      -framework ApplicationServices -framework CoreFoundation -framework Carbon; then
      chmod +x "$DARWIN_INPUT"
      mkdir -p "$HOME/.danmo-work/bin"
      cp -f "$DARWIN_INPUT" "$HOME/.danmo-work/bin/dq-darwin-input"
    else
      echo "WARNING: failed to build dq-darwin-input; computer tool falls back to cliclick" >&2
      rm -f "$DARWIN_INPUT"
    fi
    "$SCRIPT_DIR/stage_first_launch.sh" darwin "$HOME/.danmo-work/first_launch" || true
    "$SCRIPT_DIR/stage_first_launch.sh" darwin "$DQ_ROOT/desktop/src-tauri/resources/first_launch" || true
    ;;
  Linux)
    "$SCRIPT_DIR/stage_first_launch.sh" linux "$HOME/.danmo-work/first_launch" || true
    "$SCRIPT_DIR/stage_first_launch.sh" linux "$DQ_ROOT/desktop/src-tauri/resources/first_launch" || true
    ;;
esac
# Fetch/stage bundled ripgrep (grep tool engine); cached and non-fatal so dev
# works offline (grep falls back to the pure-Go walker).
"$SCRIPT_DIR/fetch_ripgrep.sh" "$DQ_ROOT/desktop/src-tauri/resources/rg" || true
echo "==> Sidecar binary: $SIDECAR_PATH"
echo ""

# Tauri always used to reclaim :7801 + spawn ~/.danmo-work/bin sidecar. That
# fights the script-started backend below (one `make dev-desktop`, two owners).
# Tell the Rust shell to leave :7801 alone whenever we already have / expect API.
export WORK_EXTERNAL_BACKEND=1

if [[ "${SKIP_BACKEND:-0}" == "1" ]]; then
  echo "==> SKIP_BACKEND=1: using external backend on port ${BACKEND_PORT}"
  echo "    WORK_EXTERNAL_BACKEND=1 (Tauri will not reclaim/spawn sidecar)"
  echo ""
else
  "$SCRIPT_DIR/start_rust_backend.sh"
  echo "==> Backend PID: $(cat "$DQ_RUN_DIR/backend.pid")"
  echo "    Logs: $DQ_RUN_DIR/backend.log"
  echo "    WORK_EXTERNAL_BACKEND=1 (Tauri will not reclaim/spawn sidecar)"
  echo ""
fi

echo "==> Starting Tauri dev..."
echo "    Press Ctrl+C to stop"
echo ""

# Cleanup on exit
cleanup() {
  echo ""
  echo "==> Stopping dev processes..."
  "$SCRIPT_DIR/stop.sh" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

# Start Tauri dev in foreground
cd "$DQ_ROOT/desktop"
if [[ ! -d node_modules ]]; then
  npm install
fi
npm run tauri dev
