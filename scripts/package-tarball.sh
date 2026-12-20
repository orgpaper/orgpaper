#!/usr/bin/env bash
# Build a portable Linux .tar.gz for the current machine into dist/.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-tarball.sh [options]

Package the orgpaper binary as a portable .tar.gz. The binary is built for
the current architecture unless --skip-build or --binary is given.

Options:
  --profile <debug|release>   Cargo profile (default: release)
  --output-dir <dir>          Artifact directory (default: dist/)
  --skip-build                Reuse the binary already in target/
  --binary <path>             Package an existing binary as-is
  -h, --help                  Show this help
EOF
}

# --- main ----------------------------------------------------------------------

parse_args "$@"
require_no_extra_args

[ "$(host_os)" = "Linux" ] || die "Linux tarballs can only be built on Linux"
ARCH="$(host_arch)"
VERSION="$(app_version)"
prepare_dist_dir
resolve_host_binary
BIN="$BUILD_OUTPUT"
make_work_dir "tarball"

# --- stage the tree ---------------------------------------------------------------

NAME="$APP_NAME-$VERSION-linux-$ARCH"
PREFIX="$WORK_DIR/$NAME"
stage_linux_tree "$PREFIX" "$BIN"
install_docs "$PREFIX/share/doc/$APP_BIN"

# --- pack -------------------------------------------------------------------------

OUT="$DIST_DIR/$NAME.tar.gz"
rm -f "$OUT"

# Fixed mtime and numeric owners keep the archive byte-for-byte reproducible.
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
  -C "$WORK_DIR" -czf "$OUT" "$NAME"

[ -f "$OUT" ] || die "packing did not produce $OUT"
emit_artifact "$OUT"
