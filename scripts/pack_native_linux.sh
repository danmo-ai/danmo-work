#!/usr/bin/env bash
# Linux native desktop pack — Rust/egui shell (native/) + Rust backend sidecar.
#
# Produces out/desktop/native/:
#   Danmo.Work_<version>_<arch>.AppImage   (portable; FUSE or extract-and-run)
#   Danmo.Work_<version>_<arch>.deb        (apt-style install)
#
# Both layouts keep the backend next to the shell so the app starts it itself:
#   /opt/danmo-work/danmo-work-native
#   /opt/danmo-work/danmo-work-backend
#   /opt/danmo-work/rg/rg
#   /opt/danmo-work/first_launch/
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=out_paths.sh
source "$SCRIPT_DIR/out_paths.sh"
# shellcheck source=native_pack_common.sh
source "$SCRIPT_DIR/native_pack_common.sh"

if [[ "$(uname -s)" != Linux ]]; then
  echo "pack-native-linux must run on Linux" >&2
  exit 1
fi

native_prereq_check
native_ensure_layout
native_load_signing_key

VERSION="$(native_release_version)"
HOST_ARCH="$(uname -m)"
case "$HOST_ARCH" in
  x86_64)
    DEB_ARCH=amd64
    ASSET_ARCH=amd64
    TOOL_ARCH=x86_64
    ;;
  aarch64 | arm64)
    DEB_ARCH=arm64
    ASSET_ARCH=arm64
    TOOL_ARCH=aarch64
    ;;
  *)
    echo "pack-native-linux: unsupported arch $HOST_ARCH" >&2
    exit 1
    ;;
esac

native_build_backend linux "$ASSET_ARCH"
native_build_app
native_stage_assets linux

NATIVE_BIN="$(native_built_binary)"
[[ -x "$NATIVE_BIN" ]] || { echo "ERROR: native binary missing: $NATIVE_BIN" >&2; exit 1; }
[[ -f "$DQ_NATIVE_STAGE/$BACKEND_BIN_NAME" ]] || { echo "ERROR: backend sidecar missing" >&2; exit 1; }
[[ -x "$DQ_NATIVE_STAGE/rg/rg" ]] || { echo "ERROR: bundled ripgrep missing" >&2; exit 1; }

PAYLOAD="$DQ_NATIVE_STAGE/payload/danmo-work"
rm -rf "$DQ_NATIVE_STAGE/payload"
mkdir -p "$PAYLOAD/rg" "$PAYLOAD/first_launch"
cp -f "$NATIVE_BIN" "$PAYLOAD/$NATIVE_BIN_NAME"
cp -f "$DQ_NATIVE_STAGE/$BACKEND_BIN_NAME" "$PAYLOAD/$BACKEND_BIN_NAME"
cp -f "$DQ_NATIVE_STAGE/rg/rg" "$PAYLOAD/rg/rg"
cp -f "$DQ_NATIVE_STAGE/first_launch/post-install.sh" "$PAYLOAD/first_launch/post-install.sh"
cp -f "$DQ_NATIVE_STAGE/first_launch/PLATFORM" "$PAYLOAD/first_launch/PLATFORM"
cp -R "$DQ_NATIVE_STAGE/fonts" "$PAYLOAD/fonts"
chmod +x "$PAYLOAD/$NATIVE_BIN_NAME" "$PAYLOAD/$BACKEND_BIN_NAME" "$PAYLOAD/rg/rg" \
  "$PAYLOAD/first_launch/post-install.sh"

# ---- AppDir + AppImage -----------------------------------------------------
APPDIR="$DQ_NATIVE_STAGE/AppDir"
rm -rf "$APPDIR"
mkdir -p "$APPDIR/opt" "$APPDIR/usr/share/icons/hicolor/256x256/apps"
cp -R "$PAYLOAD" "$APPDIR/opt/danmo-work"

cat > "$APPDIR/AppRun" << 'APPRUN_EOF'
#!/bin/sh
# AppImage entry point: run the native shell (it spawns its bundled backend).
HERE="$(dirname "$(readlink -f "$0")")"
exec "$HERE/opt/danmo-work/danmo-work-native" "$@"
APPRUN_EOF
chmod +x "$APPDIR/AppRun"

cp -f "$ICON_PNG" "$APPDIR/danmo-work-native.png"
cp -f "$ICON_PNG" "$APPDIR/usr/share/icons/hicolor/256x256/apps/danmo-work-native.png"
ln -sf danmo-work-native.png "$APPDIR/.DirIcon"

cat > "$APPDIR/danmo-work-native.desktop" << DESKTOP_EOF
[Desktop Entry]
Type=Application
Name=$APP_DISPLAY
Comment=Danmo Work agent workspace
Exec=$NATIVE_BIN_NAME
Icon=danmo-work-native
Terminal=false
Categories=Development;
StartupWMClass=$NATIVE_BIN_NAME
DESKTOP_EOF
mkdir -p "$APPDIR/usr/share/applications"
cp -f "$APPDIR/danmo-work-native.desktop" "$APPDIR/usr/share/applications/danmo-work-native.desktop"

APPIMAGETOOL="${APPIMAGETOOL:-$(command -v appimagetool || true)}"
if [[ -z "$APPIMAGETOOL" ]]; then
  TOOL="$DQ_NATIVE_STAGE/tools/appimagetool"
  if [[ ! -x "$TOOL" ]]; then
    echo "==> Downloading appimagetool"
    mkdir -p "$(dirname "$TOOL")"
    curl -fsSL -o "$TOOL" \
      "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-${TOOL_ARCH}.AppImage"
    chmod +x "$TOOL"
  fi
  APPIMAGETOOL="$TOOL"
fi

APPIMAGE="$DQ_NATIVE_BUNDLE/Danmo.Work_${VERSION}_${ASSET_ARCH}.AppImage"
echo "==> Building AppImage -> $APPIMAGE"
# APPIMAGE_EXTRACT_AND_RUN works without FUSE (containers, most CI runners).
ARCH="$TOOL_ARCH" APPIMAGE_EXTRACT_AND_RUN=1 \
  "$APPIMAGETOOL" "$APPDIR" "$APPIMAGE"
chmod +x "$APPIMAGE"

# ---- .deb ------------------------------------------------------------------
DEB_ROOT="$DQ_NATIVE_STAGE/deb"
rm -rf "$DEB_ROOT"
mkdir -p \
  "$DEB_ROOT/DEBIAN" \
  "$DEB_ROOT/opt" \
  "$DEB_ROOT/usr/bin" \
  "$DEB_ROOT/usr/share/applications" \
  "$DEB_ROOT/usr/share/icons/hicolor/256x256/apps"
cp -R "$PAYLOAD" "$DEB_ROOT/opt/danmo-work"
ln -sf /opt/danmo-work/danmo-work-native "$DEB_ROOT/usr/bin/danmo-work-native"
cp -f "$APPDIR/danmo-work-native.desktop" "$DEB_ROOT/usr/share/applications/danmo-work-native.desktop"
cp -f "$ICON_PNG" "$DEB_ROOT/usr/share/icons/hicolor/256x256/apps/danmo-work-native.png"

INSTALLED_SIZE="$(du -sk "$DEB_ROOT" | cut -f1)"
cat > "$DEB_ROOT/DEBIAN/control" << CONTROL_EOF
Package: danmo-work
Version: $VERSION
Section: devel
Priority: optional
Architecture: $DEB_ARCH
Installed-Size: $INSTALLED_SIZE
Maintainer: Danmo AI <hi@danmo.work>
Description: Danmo Work agent workspace (native desktop shell)
 Local-first multi-agent workspace with a Rust/egui desktop shell and an
 embedded Rust backend.
CONTROL_EOF

cat > "$DEB_ROOT/DEBIAN/postinst" << 'POSTINST_EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database -q /usr/share/applications || true
fi
exit 0
POSTINST_EOF
chmod 755 "$DEB_ROOT/DEBIAN/postinst"

DEB="$DQ_NATIVE_BUNDLE/Danmo.Work_${VERSION}_${ASSET_ARCH}.deb"
echo "==> Building .deb -> $DEB"
dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DEB" >/dev/null

# Updater payload: Tauri v2 and the native shell both replace the AppImage and
# verify a minisign signature beside it (latest.json picks *.AppImage + *.sig).
native_sign_artifact "$APPIMAGE"

echo "==> Native Linux bundle -> $DQ_NATIVE_BUNDLE"
echo "    AppImage: $APPIMAGE"
echo "    deb:      $DEB"