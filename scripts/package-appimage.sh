#!/usr/bin/env bash
# Build an AppImage for Linux (x86_64 or arm64) into dist/.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-appimage.sh [options]

Options:
  --arch <host|x86_64|arm64>  Architecture to build (default: host)
  --profile <release|debug>   Cargo profile (default: release)
  --output-dir <dir>          Artifact directory (default: dist/)
  --skip-build                Reuse the prebuilt binary in target/
  --binary <path>             Use an already-built binary
  -h, --help                  Show this help

Environment:
  APPIMAGETOOL       Path to appimagetool (used when available)
  APPIMAGE_RUNTIME   Path to a type2 runtime; otherwise it is downloaded and
                     cached under target/.cache/appimage in the repository
  APPIMAGE_RUNTIME_URL_<ARCH>  Override the runtime download URL
                     (e.g. APPIMAGE_RUNTIME_URL_AARCH64)
EOF
}

ARCH="host"
PROFILE="release"
SKIP_BUILD=0
BINARY=""

while [ $# -gt 0 ]; do
  case "$1" in
    --arch) ARCH="${2:?missing value for --arch}"; shift 2 ;;
    --arch=*) ARCH="${1#*=}"; shift ;;
    --profile) PROFILE="${2:?missing value for --profile}"; shift 2 ;;
    --profile=*) PROFILE="${1#*=}"; shift ;;
    --output-dir) DIST_DIR="${2:?missing value for --output-dir}"; shift 2 ;;
    --output-dir=*) DIST_DIR="${1#*=}"; shift ;;
    --skip-build) SKIP_BUILD=1; shift ;;
    --binary) BINARY="${2:?missing value for --binary}"; shift 2 ;;
    --binary=*) BINARY="${1#*=}"; shift ;;
    -h | --help) usage; exit 0 ;;
    *) die "unknown option: $1 (try --help)" ;;
  esac
done

[ "$(uname -s)" = "Linux" ] || die "Linux AppImages can only be built on Linux"
ARCH="$(normalize_arch "$ARCH")"
ensure_linux_cross_tools "$ARCH"
VERSION="$(app_version)"
mkdir -p "$DIST_DIR"
DIST_DIR="$(cd "$DIST_DIR" && pwd)"
resolve_linux_binary "$ARCH" "$PROFILE" "$SKIP_BUILD" "$BINARY"
BIN="$BUILD_OUTPUT"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/orgpaper-appimage.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

APPDIR="$WORK_DIR/$APP_NAME.AppDir"
mkdir -p "$APPDIR"
stage_linux_tree "$APPDIR" "$BIN"
install -m 0644 "$ASSETS_DIR/$APP_ID.desktop" "$APPDIR/$APP_ID.desktop"
install -m 0644 "$ASSETS_DIR/$APP_ID.svg" "$APPDIR/$APP_ID.svg"
ln -s "$APP_ID.svg" "$APPDIR/.DirIcon"
write_apprun "$APPDIR/AppRun"

RUNTIME_ARCH="$(appimage_arch_for_arch "$ARCH")"
OUT="$DIST_DIR/$APP_NAME-${VERSION}-linux-${ARCH}.AppImage"
rm -f "$OUT"

if [ -n "${APPIMAGETOOL:-}" ] || command -v appimagetool >/dev/null 2>&1; then
  TOOL="${APPIMAGETOOL:-appimagetool}"
  [ -x "$TOOL" ] || [ -n "$(command -v "$TOOL" 2>/dev/null || true)" ] || die "APPIMAGETOOL is not executable: $TOOL"
  info "packing AppImage with $TOOL (ARCH=$RUNTIME_ARCH)"
  # Works with a normal tool as well as an appimagetool AppImage on systems
  # without FUSE (appimagetool honors APPIMAGE_EXTRACT_AND_RUN=1).
  APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$RUNTIME_ARCH" "$TOOL" --no-appstream "$APPDIR" "$OUT"
else
  require_cmd mksquashfs "install squashfs-tools or set APPIMAGETOOL"
  RUNTIME="${APPIMAGE_RUNTIME:-}"
  if [ -z "$RUNTIME" ]; then
    RUNTIME_CACHE="$ROOT_DIR/target/.cache/appimage"
    mkdir -p "$RUNTIME_CACHE"
    RUNTIME="$RUNTIME_CACHE/runtime-$RUNTIME_ARCH"
    if [ ! -x "$RUNTIME" ]; then
      URL_VAR="APPIMAGE_RUNTIME_URL_$(printf '%s' "$RUNTIME_ARCH" | tr '[:lower:]' '[:upper:]')"
      URL="${!URL_VAR:-https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-$RUNTIME_ARCH}"
      info "downloading AppImage runtime ($RUNTIME_ARCH) from $URL"
      TMP_RUNTIME="$WORK_DIR/runtime-$RUNTIME_ARCH"
      if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 -o "$TMP_RUNTIME" "$URL"
      elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$TMP_RUNTIME" "$URL"
      else
        die "curl or wget is required to download the AppImage runtime"
      fi
      chmod 0755 "$TMP_RUNTIME"
      mv "$TMP_RUNTIME" "$RUNTIME"
    fi
  fi
  [ -x "$RUNTIME" ] || die "AppImage runtime is not executable: $RUNTIME"

  SQUASHFS="$WORK_DIR/app.squashfs"
  info "packing AppImage without appimagetool (runtime + squashfs)"
  mksquashfs "$APPDIR" "$SQUASHFS" -root-owned -noappend -comp gzip -quiet
  cat "$RUNTIME" "$SQUASHFS" > "$OUT"
  chmod 0755 "$OUT"
fi

[ -x "$OUT" ] || chmod 0755 "$OUT"
printf '%s\n' "$OUT"
