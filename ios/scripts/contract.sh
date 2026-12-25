#!/usr/bin/env bash
# Pair through a sibling danmo-hub and exercise the iOS client against a mock PC API.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
IOS="$ROOT/ios"
HUB_ROOT="${DANMO_HUB_ROOT:-$ROOT/../danmo-hub}"
WORKDIR="$(mktemp -d)"
PC_PORT=17801
HUB_PORT=18443
PIDS=()
cleanup() {
  for pid in "${PIDS[@]:-}"; do
    kill "$pid" 2>/dev/null || true
  done
  rm -rf "$WORKDIR"
}
trap cleanup EXIT

if [[ ! -f "$HUB_ROOT/go.mod" ]]; then
  echo "danmo-hub not found at $HUB_ROOT" >&2
  exit 1
fi

python3 "$IOS/scripts/mock_pc.py" "$PC_PORT" >"$WORKDIR/pc.log" 2>&1 &
PIDS+=("$!")

(cd "$HUB_ROOT" && go build -o "$WORKDIR/hub" ./cmd/hub && go build -o "$WORKDIR/fakeconnector" ./scripts/fakeconnector)

HUB_DEV_HTTP=1 HUB_ADDR="127.0.0.1:$HUB_PORT" HUB_DB="$WORKDIR/hub.db" "$WORKDIR/hub" >"$WORKDIR/hub.log" 2>&1 &
PIDS+=("$!")

hub_up=0
for _ in $(seq 1 40); do
  if curl -fsS "http://127.0.0.1:$HUB_PORT/healthz" >/dev/null 2>&1 && grep -q "$WORKDIR/hub.db" "$WORKDIR/hub.log"; then
    hub_up=1
    break
  fi
  sleep 0.25
done
if [[ "$hub_up" != 1 ]]; then
  echo "hub failed to start" >&2
  cat "$WORKDIR/hub.log" >&2 || true
  exit 1
fi

"$WORKDIR/fakeconnector" -hub "ws://127.0.0.1:$HUB_PORT/v1/connector" -local "http://127.0.0.1:$PC_PORT" >"$WORKDIR/connector.log" 2>&1 &
PIDS+=("$!")

connector_up=0
for _ in $(seq 1 40); do
  if grep -q "connector online" "$WORKDIR/connector.log" 2>/dev/null; then
    connector_up=1
    break
  fi
  sleep 0.25
done
if [[ "$connector_up" != 1 ]]; then
  echo "connector failed to start" >&2
  cat "$WORKDIR/connector.log" >&2 || true
  cat "$WORKDIR/hub.log" >&2 || true
  exit 1
fi

CODE_JSON="$(curl -fsS -X POST "http://127.0.0.1:$HUB_PORT/v1/pair/code" \
  -H 'Content-Type: application/json' \
  -d '{"device_id":"ios-contract-device","device_secret":"ios-contract-secret"}')"
CODE="$(python3 -c 'import json,sys; print(json.load(sys.stdin)["code"])' <<<"$CODE_JSON")"

export PATH="${SWIFT_BIN:-$HOME/swift/usr/bin}:$PATH"
cd "$IOS"
swift run contract-test "http://127.0.0.1:$HUB_PORT" "$CODE"
