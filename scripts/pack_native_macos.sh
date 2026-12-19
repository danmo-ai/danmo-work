#!/usr/bin/env bash
# macOS native desktop pack — Rust/egui shell (native/) + Rust backend sidecar.
#
# Produces out/desktop/native/:
#   Danmo Work.app                     (assembled bundle)
#   dmg/Danmo.Work_<version>_<arch>.dmg
#
# Signing / notarization mirrors the old Tauri flow but for our own bundle:
#   - APPLE_SIGNING_IDENTITY + certificate in keychain → Developer ID signing
#     (scripts/ci_import_apple_cert.sh imports it in CI).
#   - APPLE_ID / APPLE_PASSWORD / APPLE_TEAM_ID → notarize + staple .app and .dmg.
#   - nothing set → ad-hoc signature (local use only).
#
# Ordering is a hard constraint: sign every nested Mach-O first, the bundle last.
# Signing the bundle first and then adding binaries voids the signature and the
# notarization ticket; the result is "app is damaged" for users while CI stays green.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=out_paths.sh
source "$SCRIPT_DIR/out_paths.sh"
# shellcheck source=native_pack_common.sh
source "$SCRIPT_DIR/native_pack_common.sh"

if [[ "$(uname -s)" != Darwin ]]; then
  echo "pack-native-macos must run on macOS" >&2
  exit 1
fi

native_prereq_check
native_ensure_layout
native_load_signing_key

VERSION="$(native_release_version)"
APP_BUNDLE="$DQ_NATIVE_BUNDLE/$APP_DISPLAY.app"
ENTITLEMENTS="$DQ_ROOT/native/packaging/entitlements.plist"

SIGN_IDENTITY="${APPLE_SIGNING_IDENTITY:-}"
SIGNED=0
NOTARIZED=0
if [[ -n "$SIGN_IDENTITY" ]]; then
  SIGNED=1
  echo "==> Signing identity: $SIGN_IDENTITY"
  if [[ -n "${APPLE_ID:-}" && -n "${APPLE_PASSWORD:-}" && -n "${APPLE_TEAM_ID:-}" ]]; then
    NOTARIZED=1
    echo "==> Notarization credentials present"
  else
    echo "==> No APPLE_ID/APPLE_PASSWORD/APPLE_TEAM_ID — signed but NOT notarized"
  fi
else
  echo "==> No APPLE_SIGNING_IDENTITY — ad-hoc signature only (not distributable)"
fi

is_macho() {
  local f="$1"
  [[ -f "$f" ]] || return 1
  file -b "$f" 2>/dev/null | grep -q "Mach-O"
}

list_nested_binaries() {
  local app="$1" f
  while IFS= read -r -d '' f; do
    if is_macho "$f"; then
      printf '%s\0' "$f"
    fi
  done < <(find "$app/Contents/MacOS" "$app/Contents/Resources" -type f -print0 2>/dev/null)
}

sign_binary() {
  local target="$1"
  [[ -f "$target" ]] || return 0
  codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$target"
}

sign_app() {
  local app="$1"
  local args=(--force --options runtime --timestamp --sign "$SIGN_IDENTITY")
  if [[ -f "$ENTITLEMENTS" ]]; then
    args+=(--entitlements "$ENTITLEMENTS")
  fi
  codesign "${args[@]}" "$app"
}

native_build_backend darwin ""
native_build_app
native_stage_assets darwin

NATIVE_BIN="$(native_built_binary)"
[[ -x "$NATIVE_BIN" ]] || { echo "ERROR: native binary missing: $NATIVE_BIN" >&2; exit 1; }
[[ -f "$DQ_NATIVE_STAGE/$BACKEND_BIN_NAME" ]] || { echo "ERROR: backend sidecar missing" >&2; exit 1; }
[[ -f "$DQ_NATIVE_STAGE/dq-darwin-input" ]] || { echo "ERROR: darwin input helper missing" >&2; exit 1; }
[[ -x "$DQ_NATIVE_STAGE/rg/rg" ]] || { echo "ERROR: bundled ripgrep missing" >&2; exit 1; }

echo "==> Assembling $APP_BUNDLE"
rm -rf "$APP_BUNDLE"
mkdir -p "$APP_BUNDLE/Contents/MacOS" "$APP_BUNDLE/Contents/Resources/rg" "$APP_BUNDLE/Contents/Resources/first_launch" "$APP_BUNDLE/Contents/Resources/fonts"

cp -f "$NATIVE_BIN" "$APP_BUNDLE/Contents/MacOS/$NATIVE_BIN_NAME"
cp -f "$DQ_NATIVE_STAGE/$BACKEND_BIN_NAME" "$APP_BUNDLE/Contents/MacOS/$BACKEND_BIN_NAME"
cp -f "$DQ_NATIVE_STAGE/dq-darwin-input" "$APP_BUNDLE/Contents/MacOS/dq-darwin-input"
cp -f "$DQ_NATIVE_STAGE/rg/rg" "$APP_BUNDLE/Contents/Resources/rg/rg"
cp -f "$DQ_NATIVE_STAGE/first_launch/post-install.sh" "$APP_BUNDLE/Contents/Resources/first_launch/post-install.sh"
cp -f "$DQ_NATIVE_STAGE/first_launch/PLATFORM" "$APP_BUNDLE/Contents/Resources/first_launch/PLATFORM"
cp -R "$DQ_NATIVE_STAGE/fonts/." "$APP_BUNDLE/Contents/Resources/fonts/"
cp -f "$ICON_ICNS" "$APP_BUNDLE/Contents/Resources/icon.icns"
chmod +x "$APP_BUNDLE/Contents/MacOS/$NATIVE_BIN_NAME" \
  "$APP_BUNDLE/Contents/MacOS/$BACKEND_BIN_NAME" \
  "$APP_BUNDLE/Contents/MacOS/dq-darwin-input" \
  "$APP_BUNDLE/Contents/Resources/rg/rg" \
  "$APP_BUNDLE/Contents/Resources/first_launch/post-install.sh"

cat > "$APP_BUNDLE/Contents/Info.plist" << PLIST_EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key>
  <string>zh_CN</string>
  <key>CFBundleDisplayName</key>
  <string>$APP_DISPLAY</string>
  <key>CFBundleExecutable</key>
  <string>$NATIVE_BIN_NAME</string>
  <key>CFBundleIconFile</key>
  <string>icon.icns</string>
  <key>CFBundleIdentifier</key>
  <string>com.danmo.work</string>
  <key>CFBundleInfoDictionaryVersion</key>
  <string>6.0</string>
  <key>CFBundleName</key>
  <string>$APP_DISPLAY</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>$VERSION</string>
  <key>CFBundleVersion</key>
  <string>$VERSION</string>
  <key>LSApplicationCategoryType</key>
  <string>public.app-category.developer-tools</string>
  <key>LSMinimumSystemVersion</key>
  <string>11.0</string>
  <key>NSHighResolutionCapable</key>
  <true/>
  <key>NSHumanReadableCopyright</key>
  <string>Danmo AI</string>
</dict>
</plist>
PLIST_EOF

if [[ "$SIGNED" == 1 ]]; then
  echo "==> Signing nested binaries"
  while IFS= read -r -d '' exe; do
    sign_binary "$exe"
  done < <(list_nested_binaries "$APP_BUNDLE")
  echo "==> Signing app bundle"
  sign_app "$APP_BUNDLE"

  echo "==> Verifying code signature"
  codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE"
  sig_report="$(codesign -dv --verbose=2 "$APP_BUNDLE" 2>&1 || true)"
  if [[ "$sig_report" != *"Authority=Developer ID Application"* ]]; then
    echo "ERROR: $APP_BUNDLE 不是 Developer ID 签名（签名身份没生效）" >&2
    printf '%s\n' "$sig_report" >&2
    exit 1
  fi
  echo "==> Signature OK"

  if [[ "$NOTARIZED" == 1 ]]; then
    echo "==> Notarizing .app (may take several minutes)"
    ZIP="$DQ_NATIVE_BUNDLE/_notarize.zip"
    ditto -c -k --keepParent "$APP_BUNDLE" "$ZIP"
    xcrun notarytool submit "$ZIP" \
      --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
    rm -f "$ZIP"
    xcrun stapler staple "$APP_BUNDLE"
    xcrun stapler validate "$APP_BUNDLE"
  fi
else
  codesign --force --deep --sign - "$APP_BUNDLE" 2>/dev/null && echo "==> Re-signed .app bundle (ad-hoc)" || echo "WARNING: codesign failed"
  xattr -cr "$APP_BUNDLE" 2>/dev/null && echo "==> Removed quarantine attributes" || true
fi

# ---- DMG -------------------------------------------------------------------
DMG_STAGING="$DQ_NATIVE_BUNDLE/_dmg_staging"
DMG_DIR="$DQ_NATIVE_BUNDLE/dmg"
rm -rf "$DMG_STAGING" "$DMG_DIR"
mkdir -p "$DMG_STAGING" "$DMG_DIR"
cp -R "$APP_BUNDLE" "$DMG_STAGING/"

if [[ "$NOTARIZED" == 1 ]]; then
  cat > "$DMG_STAGING/阅读说明.txt" << README_EOF
📦 ${APP_DISPLAY} 安装说明 (macOS)

  1. 将 ${APP_DISPLAY}.app 拖入「应用程序」文件夹
  2. 双击打开即可

本应用已使用 Developer ID 签名，并通过 Apple 公证。
README_EOF
elif [[ "$SIGNED" == 1 ]]; then
  cat > "$DMG_STAGING/阅读说明.txt" << README_EOF
📦 ${APP_DISPLAY} 安装说明 (macOS)

  1. 将 ${APP_DISPLAY}.app 拖入「应用程序」文件夹
  2. 双击打开即可

本应用已使用 Developer ID 签名，但未经过 Apple 公证。
首次打开若被拦截，请到「系统设置 → 隐私与安全性」点「仍要打开」。
README_EOF
else
  cat > "$DMG_STAGING/阅读说明.txt" << README_EOF
📦 ${APP_DISPLAY} 安装说明 (macOS)

由于本应用未使用 Apple 开发者签名，首次打开需要特殊操作。

安装步骤：
  1. 将 ${APP_DISPLAY}.app 拖入「应用程序」文件夹
  2. 在 Finder 中 右键（Control+点击）app → 选择「打开」
  3. 弹窗中点击「打开」确认

如果右键打开仍然被拦截：
  前往「系统设置 → 隐私与安全性」点击「仍要打开」

终端修复（备选）：
  xattr -cr /Applications/${APP_DISPLAY}.app
README_EOF
fi

SCREENSHOT_SRC="$DQ_ROOT/docs/gatekeeper-privacy-security.png"
if [[ "$NOTARIZED" != 1 && -f "$SCREENSHOT_SRC" ]]; then
  cp "$SCREENSHOT_SRC" "$DMG_STAGING/"
fi

ln -s /Applications "$DMG_STAGING/Applications"

ARCH_LABEL="$(uname -m)"
DMG_NAME="Danmo.Work_${VERSION}_${ARCH_LABEL}.dmg"
DMG_PATH="$DMG_DIR/$DMG_NAME"
echo "==> Creating DMG: $DMG_NAME"
# ULMO (LZMA) compresses ~10% better than UDBZ (bzip2); needs macOS 10.15+ (we target 11.0).
hdiutil create -volname "$APP_DISPLAY" -srcfolder "$DMG_STAGING" -ov -format ULMO "$DMG_PATH"
rm -rf "$DMG_STAGING"

if [[ "$NOTARIZED" == 1 ]]; then
  echo "==> Notarizing $(basename "$DMG_PATH") (may take several minutes)"
  xcrun notarytool submit "$DMG_PATH" \
    --apple-id "$APPLE_ID" --password "$APPLE_PASSWORD" --team-id "$APPLE_TEAM_ID" --wait
  xcrun stapler staple "$DMG_PATH"
  xcrun stapler validate "$DMG_PATH"
fi

# ---- Updater payload -------------------------------------------------------
# Same shape the Tauri updater shipped: tar.gz of the signed .app + minisign
# signature. Existing Tauri installs read the same latest.json, so they migrate
# onto the native shell; the native shell verifies the same signature.
if native_has_signing_key; then
  UPDATER_ARCH="$(uname -m)"
  case "$UPDATER_ARCH" in
    arm64) UPDATER_ARCH="aarch64" ;;
  esac
  UPDATER_DIR="$DQ_NATIVE_BUNDLE/updater"
  mkdir -p "$UPDATER_DIR"
  UPDATER_TAR="$UPDATER_DIR/Danmo.Work_${VERSION}_${UPDATER_ARCH}.app.tar.gz"
  rm -f "$UPDATER_TAR" "$UPDATER_TAR.sig"
  echo "==> Creating updater archive: $(basename "$UPDATER_TAR")"
  tar -czf "$UPDATER_TAR" -C "$(dirname "$APP_BUNDLE")" "$(basename "$APP_BUNDLE")"
  native_sign_artifact "$UPDATER_TAR"
fi

echo "==> Native macOS bundle -> $DQ_NATIVE_BUNDLE"
echo "    app: $APP_BUNDLE"
echo "    dmg: $DMG_PATH"