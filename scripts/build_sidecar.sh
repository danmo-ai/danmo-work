#!/usr/bin/env bash
# Build the Rust backend (server-rust) as the Tauri sidecar binary.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
BIN_DIR="$ROOT_DIR/desktop/src-tauri/bin"

mkdir -p "$BIN_DIR"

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

BINARY_NAME="danmo-work-backend-$TRIPLE"
if [[ "$OS" == MINGW* || "$OS" == MSYS* || "$OS" == CYGWIN* ]]; then
  BINARY_NAME="${BINARY_NAME}.exe"
fi

VERSION="${RELEASE_VERSION:-$(git -C "$ROOT_DIR" describe --tags --always --dirty 2>/dev/null || echo dev)}"
VERSION="${VERSION#v}"

echo "==> Building Rust sidecar: $BINARY_NAME (version $VERSION)"
( cd "$ROOT_DIR/server-rust" && \
    CARGO_TARGET_DIR="$ROOT_DIR/server-rust/target" \
    DANMO_APP_VERSION="$VERSION" \
    cargo +1.100.1 build --release --offline )

BUILT="$ROOT_DIR/server-rust/target/release/danmo-work-server"
if [[ "$BINARY_NAME" == *".exe" ]]; then
  BUILT="${BUILT}.exe"
fi
[[ -f "$BUILT" ]] || { echo "ERROR: Rust backend binary missing: $BUILT" >&2; exit 1; }
cp -f "$BUILT" "$BIN_DIR/$BINARY_NAME"
if [[ "$BINARY_NAME" != *".exe" ]]; then
  chmod +x "$BIN_DIR/$BINARY_NAME"
fi

if [[ "$(uname -s)" == Darwin ]]; then
  DARWIN_INPUT="$BIN_DIR/dq-darwin-input-$TRIPLE"
  echo "==> Building native macOS input helper"
  xcrun clang -O2 -Wall -Wextra -Werror \
    -o "$DARWIN_INPUT" "$ROOT_DIR/core/runtime/computer/native/darwin_input.c" \
    -framework ApplicationServices -framework CoreFoundation -framework Carbon
  chmod +x "$DARWIN_INPUT"
  mkdir -p "$HOME/.danmo-work/bin"
  cp -f "$DARWIN_INPUT" "$HOME/.danmo-work/bin/dq-darwin-input"
fi

echo "==> Sidecar binary: $BIN_DIR/$BINARY_NAME ($(du -h "$BIN_DIR/$BINARY_NAME" | cut -f1))"
