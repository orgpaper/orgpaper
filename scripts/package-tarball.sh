#!/usr/bin/env bash
# Build a portable Linux .tar.gz for x86_64 or arm64 into dist/.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-tarball.sh [options]

Options:
  --arch <host|x86_64|arm64>  Architecture to build (default: host)
  --profile <release|debug>   Cargo profile (default: release)
  --output-dir <dir>          Artifact directory (default: dist/)
  --skip-build                Reuse the prebuilt binary in target/
  --binary <path>             Use an already-built binary
  -h, --help                  Show this help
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

[ "$(uname -s)" = "Linux" ] || die "Linux tarballs can only be built on Linux"
ARCH="$(normalize_arch "$ARCH")"
ensure_linux_cross_tools "$ARCH"
VERSION="$(app_version)"
mkdir -p "$DIST_DIR"
DIST_DIR="$(cd "$DIST_DIR" && pwd)"
resolve_linux_binary "$ARCH" "$PROFILE" "$SKIP_BUILD" "$BINARY"
BIN="$BUILD_OUTPUT"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/orgpaper-tarball.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

NAME="${APP_NAME}-${VERSION}-linux-${ARCH}"
PREFIX="$WORK_DIR/$NAME"
stage_linux_tree "$PREFIX" "$BIN"
mkdir -p "$PREFIX/share/doc/$APP_BIN"
install -m 0644 "$ROOT_DIR/LICENSE" "$PREFIX/share/doc/$APP_BIN/LICENSE"
install -m 0644 "$ROOT_DIR/README.md" "$PREFIX/share/doc/$APP_BIN/README.md"

OUT="$DIST_DIR/${NAME}.tar.gz"
rm -f "$OUT"
tar --sort=name --mtime='UTC 1970-01-01' --owner=0 --group=0 --numeric-owner \
  -C "$WORK_DIR" -czf "$OUT" "$NAME"
printf '%s\n' "$OUT"
