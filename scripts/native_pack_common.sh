#!/usr/bin/env bash
# Shared steps for the native desktop release packs (macOS / Linux / Windows).
# Source from pack_native_<platform>.sh after out_paths.sh.
#
# Layout:
#   out/native/staging/     backend + rg + first_launch + icons (shared inputs)
#   out/native/cargo/       CARGO_TARGET_DIR for the native shell
#   out/desktop/native/     final installers / archives
set -euo pipefail

DQ_NATIVE_STAGE="${DQ_NATIVE_STAGE:-$DQ_OUT/native/staging}"
DQ_NATIVE_CARGO="${DQ_NATIVE_CARGO:-$DQ_OUT/native/cargo}"
DQ_NATIVE_BUNDLE="${DQ_NATIVE_BUNDLE:-$DQ_OUT/desktop/native}"
export DQ_NATIVE_STAGE DQ_NATIVE_CARGO DQ_NATIVE_BUNDLE

APP_NAME="${DQ_APP_NAME:-danmo-work}"
APP_DISPLAY="Danmo Work"
NATIVE_BIN_NAME="danmo-work-native"
BACKEND_BIN_NAME="danmo-work-backend"

# Icon source (brand assets shared with the Web/Tauri build).
ICON_ICNS="$DQ_ROOT/desktop/src-tauri/icons/icon.icns"
ICON_ICO="$DQ_ROOT/desktop/src-tauri/icons/icon.ico"
ICON_PNG="$DQ_ROOT/desktop/src-tauri/icons/128x128@2x.png"

native_ensure_layout() {
  mkdir -p "$DQ_NATIVE_STAGE" "$DQ_NATIVE_CARGO" "$DQ_NATIVE_BUNDLE"
}

native_release_version() {
  local v="${RELEASE_VERSION:-}"
  if [[ -z "$v" ]]; then
    v="$(git -C "$DQ_ROOT" describe --tags --always --dirty 2>/dev/null || echo 0.0.0)"
  fi
  printf '%s' "${v#v}"
}

# Go backend next to the native shell. GOOS/GOARCH default to the host.
native_build_backend() {
  local goos="${1:-}" goarch="${2:-}"
  local version
  version="$(native_release_version)"
  if [[ -z "$goos" ]]; then
    case "$(uname -s)" in
      Darwin) goos=darwin ;;
      Linux) goos=linux ;;
      MINGW* | MSYS* | CYGWIN*) goos=windows ;;
      *) echo "unsupported host for backend build: $(uname -s)" >&2; exit 1 ;;
    esac
  fi
  if [[ -z "$goarch" ]]; then
    case "$(uname -m)" in
      arm64 | aarch64) goarch=arm64 ;;
      x86_64 | amd64) goarch=amd64 ;;
      *) echo "unsupported host arch for backend build: $(uname -m)" >&2; exit 1 ;;
    esac
  fi

  local out_name="$BACKEND_BIN_NAME"
  [[ "$goos" == "windows" ]] && out_name="$BACKEND_BIN_NAME.exe"
  local dest="$DQ_NATIVE_STAGE/$out_name"
  local ldflags="-w -s -X 'danmo-work/server/api/v1.Version=$version'"

  echo "==> Building backend sidecar ($goos/$goarch, version $version)"
  ( cd "$DQ_ROOT" && GOOS="$goos" GOARCH="$goarch" \
      go build -trimpath -ldflags "$ldflags" -o "$dest" ./server )
  [[ "$goos" == "windows" ]] || chmod +x "$dest"

  if [[ "$goos" == "darwin" ]]; then
    local input="$DQ_NATIVE_STAGE/dq-darwin-input"
    echo "==> Building native macOS input helper"
    xcrun clang -O2 -Wall -Wextra -Werror \
      -o "$input" "$DQ_ROOT/core/runtime/computer/native/darwin_input.c" \
      -framework ApplicationServices -framework CoreFoundation -framework Carbon
    chmod +x "$input"
    # The ordinary backend executable also uses this helper in local development.
    mkdir -p "$HOME/.danmo-work/bin"
    cp "$input" "$HOME/.danmo-work/bin/dq-darwin-input"
  fi
  echo "==> Backend sidecar: $dest ($(du -h "$dest" | cut -f1))"
}

# Cargo release build of native/ (the product UI shell).
# DQ_APP_VERSION is baked into the binary (build.rs) and shown on the About page.
native_build_app() {
  local target="${1:-}"
  local version
  version="$(native_release_version)"
  export DQ_APP_VERSION="$version"
  echo "==> Building native shell (cargo release${target:+, target $target}, version $version) -> $DQ_NATIVE_CARGO"
  local args=(build --release --manifest-path "$DQ_ROOT/native/Cargo.toml")
  [[ -n "$target" ]] && args+=(--target "$target")
  ( cd "$DQ_ROOT/native" && CARGO_TARGET_DIR="$DQ_NATIVE_CARGO" cargo "${args[@]}" )
}

# Path of the built shell binary (<target-dir>/[<triple>/]release/danmo-work-native[.exe]).
native_built_binary() {
  local triple="${1:-}"
  local exe="$NATIVE_BIN_NAME"
  [[ "$(uname -s)" == MINGW* || "$(uname -s)" == MSYS* || "$(uname -s)" == CYGWIN* || "${2:-}" == windows ]] && exe="$NATIVE_BIN_NAME.exe"
  local dir="$DQ_NATIVE_CARGO/release"
  [[ -n "$triple" ]] && dir="$DQ_NATIVE_CARGO/$triple/release"
  printf '%s/%s' "$dir" "$exe"
}

# ripgrep (grep engine) + platform first-launch hook + bundled coreutils (Windows).
native_stage_assets() {
  local platform="$1"
  echo "==> Staging bundled ripgrep"
  "$DQ_ROOT/scripts/fetch_ripgrep.sh" "$DQ_NATIVE_STAGE/rg"

  echo "==> Staging $platform first-launch hook"
  "$DQ_ROOT/scripts/stage_first_launch.sh" "$platform" "$DQ_NATIVE_STAGE/first_launch"

  if [[ "$platform" == "windows" ]]; then
    echo "==> Fetching bundled Microsoft Coreutils for Windows"
    "$DQ_ROOT/scripts/fetch_windows_coreutils.sh"
    local cu="$DQ_ROOT/desktop/src-tauri/resources/coreutils/coreutils.exe"
    if [[ ! -f "$cu" ]]; then
      echo "ERROR: Windows Coreutils missing: $cu" >&2
      exit 1
    fi
    mkdir -p "$DQ_NATIVE_STAGE/coreutils"
    cp -f "$cu" "$DQ_NATIVE_STAGE/coreutils/coreutils.exe"
  fi
}

# Updater (minisign) key shared with the Tauri release: CI exports the key through
# scripts/ci_prepare_tauri_signing_key.sh, local runs fall back to desktop keys.
native_load_signing_key() {
  if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" && -z "${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" \
    && -f "$DQ_ROOT/desktop/src-tauri/keys/updater.key" ]]; then
    export TAURI_SIGNING_PRIVATE_KEY_PATH="$DQ_ROOT/desktop/src-tauri/keys/updater.key"
  fi
  if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" && -n "${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" \
    && -f "${TAURI_SIGNING_PRIVATE_KEY_PATH}" ]]; then
    TAURI_SIGNING_PRIVATE_KEY="$(tr -d '\r\n' < "$TAURI_SIGNING_PRIVATE_KEY_PATH")"
    export TAURI_SIGNING_PRIVATE_KEY
  fi
  unset TAURI_SIGNING_PRIVATE_KEY_PATH
}

native_has_signing_key() {
  [[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ]]
}

# Sign an updater payload → <file>.sig (base64 minisign signature, latest.json shape).
# Old Tauri clients verify these with the same key; the native shell verifies them too.
native_sign_artifact() {
  local file="$1"
  if ! native_has_signing_key; then
    echo "WARNING: no TAURI_SIGNING_PRIVATE_KEY — skipping updater signature for $(basename "$file")" >&2
    return 0
  fi
  local cli
  if command -v tauri >/dev/null 2>&1; then
    cli=(tauri)
  else
    cli=(npx --yes @tauri-apps/cli@2)
  fi
  echo "==> Signing $(basename "$file")"
  "${cli[@]}" signer sign "$file" -p "${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" >/dev/null
  [[ -f "$file.sig" ]] || { echo "ERROR: signature not produced for $file" >&2; exit 1; }
}

native_require_icons() {
  [[ -f "$ICON_ICNS" ]] || { echo "ERROR: missing icon: $ICON_ICNS" >&2; exit 1; }
  [[ -f "$ICON_ICO" ]] || { echo "ERROR: missing icon: $ICON_ICO" >&2; exit 1; }
  [[ -f "$ICON_PNG" ]] || { echo "ERROR: missing icon: $ICON_PNG" >&2; exit 1; }
}

native_prereq_check() {
  native_require_icons
  command -v go >/dev/null 2>&1 || { echo "go not found" >&2; exit 1; }
  command -v cargo >/dev/null 2>&1 || { echo "cargo not found" >&2; exit 1; }
  if [[ ! -f "$DQ_ROOT/../danmo-ui/crates/danmo-ui/Cargo.toml" ]]; then
    echo "error: sibling danmo-ui repo not found at $(cd "$DQ_ROOT/.." && pwd)/danmo-ui" >&2
    echo "       native/ depends on ../../danmo-ui/crates/danmo-ui" >&2
    exit 1
  fi
}