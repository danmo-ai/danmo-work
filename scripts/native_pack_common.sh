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

# Icon source used by the native desktop packs.
ICON_ICNS="$DQ_ROOT/native/packaging/icons/icon.icns"
ICON_ICO="$DQ_ROOT/native/packaging/icons/icon.ico"
ICON_PNG="$DQ_ROOT/native/packaging/icons/128x128@2x.png"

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

# Rust backend next to the native shell (server-rust embeds danmo-agent).
native_build_backend() {
  local target="${1:-}"
  local version
  version="$(native_release_version)"
  local out_name="$BACKEND_BIN_NAME"
  if [[ "$target" == "windows" || "$(uname -s)" == MINGW* || "$(uname -s)" == MSYS* || "$(uname -s)" == CYGWIN* ]]; then
    out_name="$BACKEND_BIN_NAME.exe"
  fi
  local dest="$DQ_NATIVE_STAGE/$out_name"

  echo "==> Building Rust backend sidecar (version $version)"
  ( cd "$DQ_ROOT/server-rust" && \
      CARGO_TARGET_DIR="$DQ_ROOT/server-rust/target" \
      DANMO_APP_VERSION="$version" cargo +1.100.1 build --release --locked )
  local built="$DQ_ROOT/server-rust/target/release/danmo-work-server"
  [[ "$out_name" == *".exe" ]] && built="${built}.exe"
  [[ -f "$built" ]] || { echo "ERROR: Rust backend binary missing: $built" >&2; exit 1; }
  cp -f "$built" "$dest"
  [[ "$out_name" == *".exe" ]] || chmod +x "$dest"

  if [[ "$target" == "darwin" || "$(uname -s)" == Darwin ]]; then
    local input="$DQ_NATIVE_STAGE/dq-darwin-input"
    echo "==> Building native macOS input helper"
    xcrun clang -O2 -Wall -Wextra -Werror \
      -o "$input" "$DQ_ROOT/native/packaging/computer/darwin_input.c" \
      -framework ApplicationServices -framework CoreFoundation -framework Carbon
    chmod +x "$input"
    mkdir -p "$HOME/.danmo-work/bin"
    # Atomic replace: in-place cp of a previously executed Mach-O makes macOS
    # SIGKILL the next launch with Code Signature Invalid.
    cp "$input" "$HOME/.danmo-work/bin/.dq-darwin-input.installing"
    chmod +x "$HOME/.danmo-work/bin/.dq-darwin-input.installing"
    mv -f "$HOME/.danmo-work/bin/.dq-darwin-input.installing" "$HOME/.danmo-work/bin/dq-darwin-input"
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

# Shared BetterOffice font packs (trimmed Latin + Simplified Chinese subsets).
# Shipped once as app resources and loaded from disk by both the native shell
# and the backend, instead of being embedded in each binary.
native_stage_office_fonts() {
  local src="${WORK_OFFICE_FONTS_SRC:-$DQ_ROOT/../danmo-ui/crates/danmo-word/assets/fonts}"
  local dest="$DQ_NATIVE_STAGE/fonts"
  [[ -d "$src/latin/0.4.2" && -d "$src/cjk/0.4.2" ]] || {
    echo "ERROR: office font assets missing at $src (need sibling danmo-ui checkout)" >&2
    exit 1
  }
  rm -rf "$dest"
  mkdir -p "$dest"
  cp -R "$src/latin" "$dest/latin"
  cp -R "$src/cjk" "$dest/cjk"
  [[ -f "$dest/latin/0.4.2/Carlito-Regular.ttf.zst" ]] || { echo "ERROR: latin font pack incomplete" >&2; exit 1; }
  [[ -f "$dest/cjk/0.4.2/NotoSansSC-Regular.otf.zst" ]] || { echo "ERROR: CJK font pack incomplete" >&2; exit 1; }
  echo "==> Staged office font packs -> $dest ($(du -sh "$dest" | cut -f1))"
}

# ripgrep (grep engine) + platform first-launch hook + bundled coreutils (Windows).
native_stage_assets() {
  local platform="$1"
  echo "==> Staging bundled ripgrep"
  "$DQ_ROOT/scripts/fetch_ripgrep.sh" "$DQ_NATIVE_STAGE/rg"

  echo "==> Staging $platform first-launch hook"
  "$DQ_ROOT/scripts/stage_first_launch.sh" "$platform" "$DQ_NATIVE_STAGE/first_launch"

  native_stage_office_fonts

  if [[ "$platform" == "windows" ]]; then
    echo "==> Fetching bundled Microsoft Coreutils for Windows"
    "$DQ_ROOT/scripts/fetch_windows_coreutils.sh" "$DQ_NATIVE_STAGE/coreutils"
  fi
}

# Updater (minisign) key: CI exports the key through
# scripts/ci_prepare_tauri_signing_key.sh, local runs fall back to native/packaging/keys/updater.key.
native_load_signing_key() {
  if [[ -z "${TAURI_SIGNING_PRIVATE_KEY:-}" && -z "${TAURI_SIGNING_PRIVATE_KEY_PATH:-}" \
    && -f "$DQ_ROOT/native/packaging/keys/updater.key" ]]; then
    export TAURI_SIGNING_PRIVATE_KEY_PATH="$DQ_ROOT/native/packaging/keys/updater.key"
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
  command -v cargo >/dev/null 2>&1 || { echo "cargo not found" >&2; exit 1; }
  if [[ ! -f "$DQ_ROOT/../danmo-ui/crates/danmo-ui/Cargo.toml" ]]; then
    echo "error: sibling danmo-ui repo not found at $(cd "$DQ_ROOT/.." && pwd)/danmo-ui" >&2
    echo "       native/ depends on ../../danmo-ui/crates/danmo-ui" >&2
    exit 1
  fi
}