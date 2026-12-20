#!/usr/bin/env bash
# Build OrgPaper.app for macOS (x86_64, arm64 or universal) and package it
# as a .dmg into dist/ (other formats are available via --format).
#
# Apple's toolchain can target both macOS architectures from any Mac, so
# this is the one place where building a non-host architecture is allowed.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-macos.sh [options]

Build OrgPaper.app and package it as a .dmg (or --format app/zip/all).

Options:
  --arch <host|x86_64|arm64|universal>  Architecture to build (default: host)
  --profile <debug|release>             Cargo profile (default: release)
  --format <app|zip|dmg|all>            Output format (default: dmg)
  --output-dir <dir>                    Artifact directory (default: dist/)
  --sign <identity>                     codesign identity (default: ad-hoc "-")
  --no-sign                             Skip codesign
  --skip-build                          Reuse target/<triple>/<profile>/orgpaper
  --binary <path>                       Use an already-built binary (not for universal)
  -h, --help                            Show this help

Environment:
  MACOS_SIGN_IDENTITY   Optional codesign identity; default is ad-hoc signing
  MACOS_NOTARY_PROFILE  Optional notarytool keychain profile; notarizes dmg/zip
EOF
}

# Mach-O triple for a macOS architecture.
macos_triple_for_arch() {
  case "$1" in
    x86_64) printf 'x86_64-apple-darwin\n' ;;
    arm64) printf 'aarch64-apple-darwin\n' ;;
    *) die "unsupported macOS architecture: $1" ;;
  esac
}

# Build (or locate) the binary for one macOS architecture and set
# BUILD_OUTPUT to its path. Global variable instead of function output:
# command substitution disables `set -e` in bash (see package-common.sh).
build_binary() {
  local arch="$1"
  local triple profile_name profile_dir output
  triple="$(macos_triple_for_arch "$arch")"
  profile_name="$(cargo_profile_name "$PROFILE")"
  profile_dir="$(cargo_profile_dir "$PROFILE")"
  output="$ROOT_DIR/target/$triple/$profile_dir/$APP_BIN"

  if [ -n "$BINARY" ]; then
    [ -x "$BINARY" ] || die "binary is not executable: $BINARY"
    BUILD_OUTPUT="$(cd "$(dirname "$BINARY")" && pwd)/$(basename "$BINARY")"
    return 0
  fi

  if [ "$SKIP_BUILD" = "1" ]; then
    [ -x "$output" ] || die "expected prebuilt binary at $output (run without --skip-build)"
    BUILD_OUTPUT="$output"
    return 0
  fi

  # With rustup, fail early on a missing target instead of mid-build.
  if command -v rustup >/dev/null 2>&1; then
    installed="$(rustup target list --installed 2>/dev/null || true)"
    case " $installed " in
      *" $triple "*) ;;
      *) die "Rust target $triple is not installed; run: rustup target add $triple" ;;
    esac
  fi

  info "building $APP_BIN for $arch ($triple, profile $profile_name)"
  (cd "$ROOT_DIR" && cargo build -p orgpaper-app --profile "$profile_name" --target "$triple") \
    || die "cargo build failed"
  [ -x "$output" ] || die "build did not produce $output"
  BUILD_OUTPUT="$output"
}

# Generate an .icns from assets/OrgPaper-1024.png; a no-op if the icon or
# the macOS tools are missing (the bundle simply ships without an icon).
make_icns() {
  local png="$ASSETS_DIR/OrgPaper-1024.png"
  [ -f "$png" ] || return 1
  command -v sips >/dev/null 2>&1 || return 1
  command -v iconutil >/dev/null 2>&1 || return 1

  local iconset="$WORK_DIR/OrgPaper.iconset"
  mkdir -p "$iconset"
  local size doubled
  for size in 16 32 128 256 512; do
    sips -z "$size" "$size" "$png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    doubled=$((size * 2))
    sips -z "$doubled" "$doubled" "$png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
  done
  iconutil -c icns "$iconset" -o "$WORK_DIR/OrgPaper.icns" >/dev/null
}

# Assemble OrgPaper.app with the given executable and sign it.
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
    warn "no .icns available (assets/OrgPaper-1024.png missing); bundling without an icon"
  fi

  cat >"$app/Contents/Info.plist" <<PLIST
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
${icon_file}    <key>CFBundleIdentifier</key>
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

# Submit an artifact for Apple notarization when MACOS_NOTARY_PROFILE is set.
notarize() {
  local artifact="$1"
  [ -n "${MACOS_NOTARY_PROFILE:-}" ] || return 0
  info "notarizing $artifact"
  xcrun notarytool submit "$artifact" --keychain-profile "$MACOS_NOTARY_PROFILE" --wait
  if [ "${artifact##*.}" = "dmg" ]; then
    xcrun stapler staple "$artifact"
  fi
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

# --- main ----------------------------------------------------------------------

parse_args "$@"

# Format-specific options are collected in ARGV by parse_args.
ARCH="host"
FORMAT="dmg"
SIGN_IDENTITY="${MACOS_SIGN_IDENTITY:--}"
DO_SIGN=1
REST=()
i=0
while [ "$i" -lt "${#ARGV[@]}" ]; do
  opt="${ARGV[$i]}"
  case "$opt" in
    --arch) ARCH="${ARGV[$((i + 1))]:-}"; [ -n "$ARCH" ] || die "missing value for --arch"; i=$((i + 2)) ;;
    --arch=*) ARCH="${opt#*=}"; i=$((i + 1)) ;;
    --format) FORMAT="${ARGV[$((i + 1))]:-}"; [ -n "$FORMAT" ] || die "missing value for --format"; i=$((i + 2)) ;;
    --format=*) FORMAT="${opt#*=}"; i=$((i + 1)) ;;
    --sign) SIGN_IDENTITY="${ARGV[$((i + 1))]:-}"; [ -n "$SIGN_IDENTITY" ] || die "missing value for --sign"; i=$((i + 2)) ;;
    --sign=*) SIGN_IDENTITY="${opt#*=}"; i=$((i + 1)) ;;
    --no-sign) DO_SIGN=0; i=$((i + 1)) ;;
    *) REST+=("$opt"); i=$((i + 1)) ;;
  esac
done
ARGV=("${REST[@]+"${REST[@]}"}")
require_no_extra_args

case "$FORMAT" in
  app | zip | dmg | all) ;;
  *) die "--format must be app, zip, dmg or all" ;;
esac

[ "$(host_os)" = "Darwin" ] || die "macOS packages can only be built on macOS"

case "$ARCH" in
  host) ARCH="$(host_arch)" ;;
  universal) [ -z "$BINARY" ] || die "--binary cannot be combined with --arch universal" ;;
  x86_64 | arm64) ;;
  *) die "--arch must be host, x86_64, arm64 or universal" ;;
esac

VERSION="$(app_version)"
prepare_dist_dir
make_work_dir "macos"

# --- build and bundle -------------------------------------------------------------

if [ "$ARCH" = "universal" ]; then
  build_binary x86_64
  BIN_X86="$BUILD_OUTPUT"
  build_binary arm64
  BIN_ARM="$BUILD_OUTPUT"
  UNIVERSAL_BIN="$WORK_DIR/$APP_BIN-universal"
  info "merging x86_64 and arm64 binaries with lipo"
  lipo -create "$BIN_X86" "$BIN_ARM" -output "$UNIVERSAL_BIN"
  APP="$WORK_DIR/$APP_NAME.app"
  make_bundle "$APP" "$UNIVERSAL_BIN"
  ARTIFACT_ARCH="universal"
else
  build_binary "$ARCH"
  APP="$WORK_DIR/$APP_NAME.app"
  make_bundle "$APP" "$BUILD_OUTPUT"
  ARTIFACT_ARCH="$ARCH"
fi

BASE="$APP_NAME-$VERSION-macos-$ARTIFACT_ARCH"

if [ "$FORMAT" = "app" ] || [ "$FORMAT" = "all" ]; then
  OUT_APP="$DIST_DIR/$BASE.app"
  rm -rf "$OUT_APP"
  cp -R "$APP" "$OUT_APP"
  emit_artifact "$OUT_APP"
fi

if [ "$FORMAT" = "zip" ] || [ "$FORMAT" = "all" ]; then
  OUT_ZIP="$DIST_DIR/$BASE.zip"
  create_zip "$APP" "$OUT_ZIP"
  emit_artifact "$OUT_ZIP"
fi

if [ "$FORMAT" = "dmg" ] || [ "$FORMAT" = "all" ]; then
  OUT_DMG="$DIST_DIR/$BASE.dmg"
  create_dmg "$APP" "$OUT_DMG"
  emit_artifact "$OUT_DMG"
fi
