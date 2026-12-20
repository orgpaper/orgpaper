#!/usr/bin/env bash
# Build an AppImage for the current machine into dist/.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-appimage.sh [options]

Package the orgpaper binary as a type-2 AppImage. The binary is built for
the current architecture unless --skip-build or --binary is given.

Options:
  --profile <debug|release>   Cargo profile (default: release)
  --output-dir <dir>          Artifact directory (default: dist/)
  --skip-build                Reuse the binary already in target/
  --binary <path>             Package an existing binary as-is
  -h, --help                  Show this help

Environment:
  APPIMAGETOOL       Path to appimagetool; preferred over mksquashfs when set
  APPIMAGE_RUNTIME   Path to a type-2 runtime; otherwise it is downloaded and
                     cached under target/.cache/appimage/
  APPIMAGE_RUNTIME_URL_<ARCH>  Override the runtime download URL
                     (e.g. APPIMAGE_RUNTIME_URL_AARCH64)
EOF
}

# Launcher script inside the AppImage.
write_apprun() {
  local path="$1"
  cat >"$path" <<APPRUN
#!/bin/sh
set -eu
HERE="\$(CDPATH= cd -- "\$(dirname -- "\$(readlink -f "\$0")")" && pwd)"
export PATH="\$HERE/usr/bin:\${PATH:-/usr/bin:/bin}"
exec "\$HERE/usr/bin/$APP_BIN" "\$@"
APPRUN
  chmod 0755 "$path"
}

# Pack an AppDir without appimagetool: a squashfs payload concatenated to a
# type-2 runtime binary. The runtime is downloaded once and cached under
# target/.cache/appimage/.
pack_with_runtime() {
  local appdir="$1"
  local out="$2"
  local runtime_arch="$3"
  local runtime cache url_var url tmp squashfs

  require_cmd mksquashfs "install squashfs-tools or set APPIMAGETOOL"

  if [ -n "${APPIMAGE_RUNTIME:-}" ]; then
    runtime="$APPIMAGE_RUNTIME"
  else
    cache="$ROOT_DIR/target/.cache/appimage"
    mkdir -p "$cache"
    runtime="$cache/runtime-$runtime_arch"
    if [ ! -x "$runtime" ]; then
      url_var="APPIMAGE_RUNTIME_URL_$(printf '%s' "$runtime_arch" | tr '[:lower:]' '[:upper:]')"
      url="${!url_var:-https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-$runtime_arch}"
      info "downloading AppImage runtime ($runtime_arch) from $url"
      tmp="$WORK_DIR/runtime-$runtime_arch"
      if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 -o "$tmp" "$url"
      else
        require_cmd wget "needed to download the AppImage runtime"
        wget -q -O "$tmp" "$url"
      fi
      chmod 0755 "$tmp"
      mv "$tmp" "$runtime"
    fi
  fi

  [ -x "$runtime" ] || die "AppImage runtime is not executable: $runtime"
  squashfs="$WORK_DIR/app.squashfs"
  info "packing AppImage (runtime + squashfs)"
  mksquashfs "$appdir" "$squashfs" -root-owned -noappend -comp gzip -quiet
  cat "$runtime" "$squashfs" >"$out"
  chmod 0755 "$out"
}

# --- main ----------------------------------------------------------------------

parse_args "$@"
require_no_extra_args

[ "$(host_os)" = "Linux" ] || die "AppImages can only be built on Linux"
ARCH="$(host_arch)"
VERSION="$(app_version)"
prepare_dist_dir
resolve_host_binary
BIN="$BUILD_OUTPUT"
make_work_dir "appimage"

APPDIR="$WORK_DIR/$APP_NAME.AppDir"
mkdir -p "$APPDIR"
stage_linux_tree "$APPDIR" "$BIN"
install -m 0644 "$ASSETS_DIR/$APP_ID.desktop" "$APPDIR/$APP_ID.desktop"
install -m 0644 "$ASSETS_DIR/$APP_ID.svg" "$APPDIR/$APP_ID.svg"
ln -s "$APP_ID.svg" "$APPDIR/.DirIcon"
write_apprun "$APPDIR/AppRun"

OUT="$DIST_DIR/$APP_NAME-$VERSION-linux-$ARCH.AppImage"
rm -f "$OUT"

if [ -n "${APPIMAGETOOL:-}" ] || command -v appimagetool >/dev/null 2>&1; then
  TOOL="${APPIMAGETOOL:-appimagetool}"
  info "packing AppImage with $TOOL"
  # APPIMAGE_EXTRACT_AND_RUN=1 lets an appimagetool AppImage work without FUSE.
  APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" "$TOOL" --no-appstream "$APPDIR" "$OUT"
else
  case "$ARCH" in
    x86_64) RUNTIME_ARCH="x86_64" ;;
    arm64)  RUNTIME_ARCH="aarch64" ;;
    *) die "unsupported AppImage runtime architecture: $ARCH" ;;
  esac

  pack_with_runtime "$APPDIR" "$OUT" "$RUNTIME_ARCH"
fi

[ -x "$OUT" ] || die "packing did not produce $OUT"
emit_artifact "$OUT"
