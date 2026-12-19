#!/usr/bin/env bash
# Windows native desktop pack — Rust/egui shell (native/) + Rust backend sidecar.
#
# Produces out/desktop/native/:
#   Danmo.Work_<version>_x64-setup.exe    (NSIS, per-user install, no UAC)
#   Danmo.Work_<version>_x64-portable.zip (unzip and run)
#
# Needs makensis (choco install nsis), the Rust toolchain and sibling danmo-ui repo.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=out_paths.sh
source "$SCRIPT_DIR/out_paths.sh"
# shellcheck source=native_pack_common.sh
source "$SCRIPT_DIR/native_pack_common.sh"

case "$(uname -s)" in
  MINGW* | MSYS* | CYGWIN* | Windows*) ;;
  *)
    echo "pack-native-windows must run on Windows" >&2
    exit 1
    ;;
esac

native_prereq_check
native_ensure_layout
native_load_signing_key

VERSION="$(native_release_version)"
# NSIS VIProductVersion wants four numeric parts.
VERSION_QUAD="$(printf '%s' "$VERSION" | sed -E 's/[^0-9.].*$//' | awk -F. '{printf "%d.%d.%d.%d", $1, $2, $3, $4}')"
[[ -n "$VERSION_QUAD" ]] || VERSION_QUAD="0.0.0.0"

native_build_backend windows amd64
native_build_app
native_stage_assets windows

NATIVE_BIN="$(native_built_binary "" windows)"
[[ -f "$NATIVE_BIN" ]] || { echo "ERROR: native binary missing: $NATIVE_BIN" >&2; exit 1; }
[[ -f "$DQ_NATIVE_STAGE/$BACKEND_BIN_NAME.exe" ]] || { echo "ERROR: backend sidecar missing" >&2; exit 1; }
[[ -f "$DQ_NATIVE_STAGE/rg/rg.exe" ]] || { echo "ERROR: bundled ripgrep missing" >&2; exit 1; }
[[ -f "$DQ_NATIVE_STAGE/coreutils/coreutils.exe" ]] || { echo "ERROR: bundled coreutils missing" >&2; exit 1; }

PAYLOAD="$DQ_NATIVE_STAGE/windows/payload"
rm -rf "$DQ_NATIVE_STAGE/windows"
mkdir -p "$PAYLOAD/rg" "$PAYLOAD/first_launch" "$PAYLOAD/coreutils"
cp -f "$NATIVE_BIN" "$PAYLOAD/$NATIVE_BIN_NAME.exe"
cp -f "$DQ_NATIVE_STAGE/$BACKEND_BIN_NAME.exe" "$PAYLOAD/$BACKEND_BIN_NAME.exe"
cp -f "$DQ_NATIVE_STAGE/rg/rg.exe" "$PAYLOAD/rg/rg.exe"
cp -f "$DQ_NATIVE_STAGE/coreutils/coreutils.exe" "$PAYLOAD/coreutils/coreutils.exe"
cp -f "$DQ_NATIVE_STAGE/first_launch/post-install.ps1" "$PAYLOAD/first_launch/post-install.ps1"
cp -f "$DQ_NATIVE_STAGE/first_launch/PLATFORM" "$PAYLOAD/first_launch/PLATFORM"
cp -R "$DQ_NATIVE_STAGE/fonts" "$PAYLOAD/fonts"

echo "==> Building NSIS installer"
MAKENSIS="${MAKENSIS:-$(command -v makensis || true)}"
if [[ -z "$MAKENSIS" ]]; then
  for candidate in "/c/Program Files (x86)/NSIS/makensis.exe" "/c/Program Files/NSIS/makensis.exe"; do
    if [[ -x "$candidate" ]]; then
      MAKENSIS="$candidate"
      break
    fi
  done
fi
[[ -n "$MAKENSIS" ]] || { echo "makensis not found — install NSIS (choco install nsis)" >&2; exit 1; }

SETUP="$DQ_NATIVE_BUNDLE/Danmo.Work_${VERSION}_x64-setup.exe"
"$MAKENSIS" -V2 \
  -DAPP_VERSION="$VERSION" \
  -DAPP_VERSION_QUAD="$VERSION_QUAD" \
  -DSOURCE_DIR="$(cygpath -w "$PAYLOAD")" \
  -DOUT_FILE="$(cygpath -w "$SETUP")" \
  -DAPP_ICON="$(cygpath -w "$ICON_ICO")" \
  "$DQ_ROOT/native/packaging/windows/installer.nsi"

echo "==> Building portable zip"
ZIP="$DQ_NATIVE_BUNDLE/Danmo.Work_${VERSION}_x64-portable.zip"
rm -f "$ZIP"
powershell -NoProfile -Command \
  "Compress-Archive -Path '$(cygpath -w "$PAYLOAD")\\*' -DestinationPath '$(cygpath -w "$ZIP")' -Force"

# Updater payload: zip holding the (silent-installable) NSIS setup + signature.
# Tauri v2 and the native shell both extract it and run "<setup>.exe /S".
NSIS_ZIP="$DQ_NATIVE_BUNDLE/Danmo.Work_${VERSION}_x64.nsis.zip"
rm -f "$NSIS_ZIP" "$NSIS_ZIP.sig"
echo "==> Building updater package: $(basename "$NSIS_ZIP")"
powershell -NoProfile -Command \
  "Compress-Archive -LiteralPath '$(cygpath -w "$SETUP")' -DestinationPath '$(cygpath -w "$NSIS_ZIP")' -Force"
native_sign_artifact "$NSIS_ZIP"

echo "==> Native Windows bundle -> $DQ_NATIVE_BUNDLE"
echo "    setup: $SETUP"
echo "    zip:   $ZIP"
echo "    update: $NSIS_ZIP"