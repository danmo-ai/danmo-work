#!/usr/bin/env bash
# Dev: Go API + native Rust UI (danmo-ui).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=out_paths.sh
source "$SCRIPT_DIR/out_paths.sh"

NATIVE_DIR="$DQ_ROOT/native"
UI_CRATE="$DQ_ROOT/../danmo-ui/crates/danmo-ui"

if [[ ! -f "$UI_CRATE/Cargo.toml" ]]; then
  echo "error: sibling danmo-ui repo not found at $(cd "$DQ_ROOT/.." && pwd)/danmo-ui" >&2
  echo "       native/ depends on ../../danmo-ui/crates/danmo-ui" >&2
  exit 1
fi

if ! curl -sf "http://127.0.0.1:${DQ_BACKEND_PORT}/api/v1/sessions" >/dev/null 2>&1; then
  echo "==> Backend not reachable on :${DQ_BACKEND_PORT}; starting it"
  "$SCRIPT_DIR/start_backend.sh"
fi

export DQ_BACKEND_URL="http://127.0.0.1:${DQ_BACKEND_PORT}/api/v1"
echo "==> Starting native UI (read-only)"
echo "    Backend: $DQ_BACKEND_URL"
# rustup picks the toolchain from the current directory; native/ pins 1.100.1.
cd "$NATIVE_DIR"
exec cargo run