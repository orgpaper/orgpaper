#!/usr/bin/env bash
# Build OrgPaper.app for macOS (x86_64, arm64 or universal) and package it
# as a .dmg into dist/ (other formats are available via --format).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-macos.sh [options]

Options:
  --arch <host|x86_64|arm64|universal>  Architecture to build (default: host)
  --profile <release|debug>             Cargo profile (default: release)
  --format <app|zip|dmg|all>            Output format (default: dmg)
  --output-dir <dir>                    Artifact directory (default: dist/)
  --sign <identity>                     codesign identity (default: $MACOS_SIGN_IDENTITY or ad-hoc "-")
  --no-sign                             Skip codesign
  --skip-build                          Reuse target/<triple>/<profile>/orgpaper
  --binary <path>                       Use an already-built binary (non-universal only)
  -h, --help                            Show this help

Environment:
  MACOS_SIGN_IDENTITY   Optional codesign identity; default is ad-hoc signing
  MACOS_NOTARY_PROFILE  Optional notarytool keychain profile; notarizes dmg/zip
EOF
}

ARCH="host"
PROFILE="release"
FORMAT="dmg"
SIGN_IDENTITY="${MACOS_SIGN_IDENTITY:--}"
DO_SIGN=1
SKIP_BUILD=0
BINARY=""

if [ $# -gt 0 ] && { [ "$1" = "release" ] || [ "$1" = "debug" ]; }; then
  PROFILE="$1"
  shift
fi

while [ $# -gt 0 ]; do
  case "$1" in
    --arch) ARCH="${2:?missing value for --arch}"; shift 2 ;;
    --arch=*) ARCH="${1#*=}"; shift ;;
    --profile) PROFILE="${2:?missing value for --profile}"; shift 2 ;;
    --profile=*) PROFILE="${1#*=}"; shift ;;
    --format) FORMAT="${2:?missing value for --format}"; shift 2 ;;
    --format=*) FORMAT="${1#*=}"; shift ;;
    --output-dir) DIST_DIR="${2:?missing value for --output-dir}"; shift 2 ;;
    --output-dir=*) DIST_DIR="${1#*=}"; shift ;;
    --sign) SIGN_IDENTITY="${2:?missing value for --sign}"; shift 2 ;;
    --sign=*) SIGN_IDENTITY="${1#*=}"; shift ;;
    --no-sign) DO_SIGN=0; shift ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --binary) BINARY="${2:?missing value for --binary}"; shift 2 ;;
    --binary=*) BINARY="${1#*=}"; shift ;;
    -h | --help) usage; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
done

case "$FORMAT" in
  app | zip | dmg | all) ;;
  *) die "--format must be app, zip, dmg or all" ;;
esac

[ "$(uname -s)" = "Darwin" ] || die "macOS packages can only be built on macOS"

case "$ARCH" in
  host) ARCH="$(host_arch)" ;;
  universal)
    [ -z "$BINARY" ] || die "--binary cannot be combined with --arch universal"
    ;;
  *) ARCH="$(normalize_arch "$ARCH")" ;;
esac

VERSION="$(app_version)"
mkdir -p "$DIST_DIR"
DIST_DIR="$(cd "$DIST_DIR" && pwd)"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/orgpaper-macos.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

build_binary() {
  local arch="$1"
  local triple profile_dir profile_name output
  triple="$(macos_triple_for_arch "$arch")"
  profile_dir="$(cargo_profile_dir "$PROFILE")"
  profile_name="$(cargo_profile_name "$PROFILE")"
  output="$ROOT_DIR/target/$triple/$profile_dir/$APP_BIN"

  if [ -n "$BINARY" ]; then
    [ -x "$BINARY" ] || die "binary is not executable: $BINARY"
    printf '%s\n' "$(cd "$(dirname "$BINARY")" && pwd)/$(basename "$BINARY")"
    return 0
  fi

  if [ "$SKIP_BUILD" = "1" ]; then
    [ -x "$output" ] || die "expected prebuilt binary at $output (run without --skip-build)"
    printf '%s\n' "$output"
    return 0
  fi

  if command -v rustup >/dev/null 2>&1; then
    if ! rustc --print target-libdir --target "$triple" 2>/dev/null | {
      read -r libdir
      [ -d "$libdir" ]
    }; then
      die "Rust target $triple is not installed; run: rustup target add $triple"
    fi
  fi

  info "building $APP_BIN for $arch ($triple, profile $profile_name)"
  (cd "$ROOT_DIR" && cargo build -p orgpaper-app --profile "$profile_name" --target "$triple")
  [ -x "$output" ] || die "build did not produce $output"
  printf '%s\n' "$output"
}

make_icns() {
  local iconset png
  png="$ASSETS_DIR/OrgPaper-1024.png"
  [ -f "$png" ] || return 1
  command -v sips >/dev/null 2>&1 || return 1
  command -v iconutil >/dev/null 2>&1 || return 1

  iconset="$WORK_DIR/OrgPaper.iconset"
  mkdir -p "$iconset"
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    doubled=$((size * 2))
    sips -z "$doubled" "$doubled" "$png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$iconset" -o "$WORK_DIR/OrgPaper.icns" >/dev/null
}

make_bundle() {
  local app="$1"
  local executable="$2"
  local icon_file=""

  rm -rf "$app"
  mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
  install -m 0755 "$executable" "$app/Contents/MacOS/$APP_BIN"

  if make_icns; then
    install -m 0644 "$WORK_DIR/OrgPaper.icns" "$app/Contents/Resources/OrgPaper.icns"
    icon_file='<key>CFBundleIconFile</key>
	<string>OrgPaper</string>
'
  else
    icon_file=""
  fi

  cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDevelopmentRegion</key>
	<string>en</string>
	<key>CFBundleDisplayName</key>
	<string>${APP_NAME}</string>
	<key>CFBundleExecutable</key>
	<string>${APP_BIN}</string>
${icon_file}	<key>CFBundleIdentifier</key>
	<string>${APP_ID}</string>
	<key>CFBundleName</key>
	<string>${APP_NAME}</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>${VERSION}</string>
	<key>CFBundleVersion</key>
	<string>${VERSION}</string>
	<key>LSMinimumSystemVersion</key>
	<string>13.0</string>
	<key>NSHighResolutionCapable</key>
	<true/>
	<key>NSPrincipalClass</key>
	<string>NSApplication</string>
</dict>
</plist>
PLIST
  plutil -lint "$app/Contents/Info.plist" >/dev/null

  if [ "$DO_SIGN" = "1" ]; then
    info "signing $app (${SIGN_IDENTITY})"
    xattr -cr "$app" 2>/dev/null || true
    if [ "$SIGN_IDENTITY" = "-" ]; then
      codesign --force --deep --sign - "$app"
    else
      codesign --force --deep --options runtime --timestamp --sign "$SIGN_IDENTITY" "$app"
    fi
  fi
}

notarize() {
  local artifact="$1"
  [ -n "${MACOS_NOTARY_PROFILE:-}" ] || return 0
  case "$artifact" in
    *.dmg | *.zip)
      info "notarizing $artifact"
      xcrun notarytool submit "$artifact" --keychain-profile "$MACOS_NOTARY_PROFILE" --wait
      if [ "${artifact##*.}" = "dmg" ]; then
        xcrun stapler staple "$artifact"
      fi
      ;;
  esac
}

create_zip() {
  local app="$1"
  local out="$2"
  rm -f "$out"
  ditto -c -k --sequesterRsrc --keepParent "$app" "$out"
  notarize "$out"
}

create_dmg() {
  local app="$1"
  local out="$2"
  local stage="$WORK_DIR/dmg-stage"
  rm -rf "$stage" "$out"
  mkdir -p "$stage"
  cp -R "$app" "$stage/$APP_NAME.app"
  ln -s /Applications "$stage/Applications"
  hdiutil create -volname "$APP_NAME $VERSION" -srcfolder "$stage" -ov -format UDZO "$out" >/dev/null
  notarize "$out"
}

if [ "$ARCH" = "universal" ]; then
  BIN_X86="$(build_binary x86_64)"
  BIN_ARM="$(build_binary arm64)"
  UNIVERSAL_BIN="$WORK_DIR/orgpaper-universal"
  lipo -create "$BIN_X86" "$BIN_ARM" -output "$UNIVERSAL_BIN"
  APP="$WORK_DIR/$APP_NAME.app"
  make_bundle "$APP" "$UNIVERSAL_BIN"
  ARTIFACT_ARCH="universal"
else
  BIN="$(build_binary "$ARCH")"
  APP="$WORK_DIR/$APP_NAME.app"
  make_bundle "$APP" "$BIN"
  ARTIFACT_ARCH="$ARCH"
fi

BASE="$APP_NAME-${VERSION}-macos-${ARTIFACT_ARCH}"

if [ "$FORMAT" = "app" ] || [ "$FORMAT" = "all" ]; then
  OUT_APP="$DIST_DIR/$BASE.app"
  rm -rf "$OUT_APP"
  cp -R "$APP" "$OUT_APP"
  printf '%s\n' "$OUT_APP"
fi

if [ "$FORMAT" = "zip" ] || [ "$FORMAT" = "all" ]; then
  OUT_ZIP="$DIST_DIR/$BASE.zip"
  create_zip "$APP" "$OUT_ZIP"
  printf '%s\n' "$OUT_ZIP"
fi

if [ "$FORMAT" = "dmg" ] || [ "$FORMAT" = "all" ]; then
  OUT_DMG="$DIST_DIR/$BASE.dmg"
  create_dmg "$APP" "$OUT_DMG"
  printf '%s\n' "$OUT_DMG"
fi
