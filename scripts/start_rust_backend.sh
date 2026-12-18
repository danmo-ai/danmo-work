#!/usr/bin/env bash
# Dev: Rust API only (server-rust, embedded danmo-agent).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=out_paths.sh
source "$SCRIPT_DIR/out_paths.sh"
# shellcheck source=dev_process.sh
source "$SCRIPT_DIR/dev_process.sh"

APP_NAME="${DQ_APP_NAME:-danmo-work}"
BACKEND_PORT="${DQ_BACKEND_PORT}"
WORK_HOME="${WORK_HOME:-$HOME/.danmo-work}"

dq_ensure_out_layout
"$SCRIPT_DIR/stop.sh" 2>/dev/null || true

case "$(uname -s)" in
  Darwin) "$SCRIPT_DIR/stage_first_launch.sh" darwin "$WORK_HOME/first_launch" || true ;;
  Linux) "$SCRIPT_DIR/stage_first_launch.sh" linux "$WORK_HOME/first_launch" || true ;;
esac

echo "==> Starting $APP_NAME Rust backend [${DQ_PROJECT}]"
echo "    Backend : http://127.0.0.1:${BACKEND_PORT}"
echo "    Home    : ${WORK_HOME}"

RUST_BACKEND_BIN="$DQ_ROOT/server-rust/target/debug/danmo-work-server"
echo "==> Building Rust backend -> $RUST_BACKEND_BIN"
(cd "$DQ_ROOT/server-rust" && cargo +1.100.1 build --offline)

export DQ_DEV_ENV=$'WORK_HOME='"${WORK_HOME}"$'
WORK_DATA_DIR='"${WORK_DATA_DIR:-${WORK_HOME}/data}"$'
WORK_DB_PATH='"${WORK_DB_PATH:-${WORK_HOME}/work.db}"$'
WORK_STORE_DB_PATH='"${WORK_STORE_DB_PATH:-${WORK_HOME}/store.db}"$'
WORK_CONFIG='"${WORK_CONFIG:-${WORK_HOME}/config.yaml}"$'
WORK_ADDR=0.0.0.0:'"${BACKEND_PORT}"$'
WORK_REST_LISTEN=127.0.0.1:'"${BACKEND_PORT}"$'
WORK_AUTO_APPROVE='"${WORK_AUTO_APPROVE:-false}"$'
RUST_LOG='"${RUST_LOG:-info}"
dq_dev_start backend "$DQ_ROOT" "$RUST_BACKEND_BIN"
unset DQ_DEV_ENV

echo "==> Backend PID: $(cat "$DQ_RUN_DIR/backend.pid")"
echo "    Logs: $DQ_RUN_DIR/backend.log"
echo "    Stop: make stop"
