#!/usr/bin/env bash
# Build a Debian (.deb) package for Linux (amd64 or arm64) into dist/.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-deb.sh [options]

Options:
  --arch <host|x86_64|arm64>  Architecture to build (default: host)
  --profile <release|debug>   Cargo profile (default: release)
  --output-dir <dir>          Artifact directory (default: dist/)
  --skip-build                Reuse the prebuilt binary in target/
  --binary <path>             Use an already-built binary
  -h, --help                  Show this help

Uses dpkg-deb when available, otherwise builds the .deb with ar and tar.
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

[ "$(uname -s)" = "Linux" ] || die "Debian packages can only be built on Linux"
ARCH="$(normalize_arch "$ARCH")"
ensure_linux_cross_tools "$ARCH"
VERSION="$(app_version)"
DEB_ARCH="$(deb_arch_for_arch "$ARCH")"
mkdir -p "$DIST_DIR"
DIST_DIR="$(cd "$DIST_DIR" && pwd)"
resolve_linux_binary "$ARCH" "$PROFILE" "$SKIP_BUILD" "$BINARY"
BIN="$BUILD_OUTPUT"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/orgpaper-deb.XXXXXX")"
trap 'rm -rf "$WORK_DIR"' EXIT

PKGROOT="$WORK_DIR/root"
DEBIAN="$PKGROOT/DEBIAN"
mkdir -p "$DEBIAN"
stage_linux_tree "$PKGROOT" "$BIN"
mkdir -p "$PKGROOT/usr/share/doc/$APP_BIN"
install -m 0644 "$ROOT_DIR/LICENSE" "$PKGROOT/usr/share/doc/$APP_BIN/LICENSE"
install -m 0644 "$ROOT_DIR/README.md" "$PKGROOT/usr/share/doc/$APP_BIN/README.md"
# Debian expects the changelog compressed.
if command -v gzip >/dev/null 2>&1; then
  cat > "$WORK_DIR/changelog" <<EOF
orgpaper (${VERSION}) unstable; urgency=medium

  * Release ${VERSION}.

 -- Org Paper <dev@orgpaper.local>  Wed, 16 Dec 2026 00:00:00 +0000
EOF
  gzip -9n -c "$WORK_DIR/changelog" > "$PKGROOT/usr/share/doc/$APP_BIN/changelog.Debian.gz"
  chmod 0644 "$PKGROOT/usr/share/doc/$APP_BIN/changelog.Debian.gz"
fi

INSTALLED_SIZE="$(du -sk "$PKGROOT" | awk '{print $1}')"
cat > "$DEBIAN/control" <<EOF
Package: ${APP_BIN}
Version: ${VERSION}
Architecture: ${DEB_ARCH}
Maintainer: Org Paper <dev@orgpaper.local>
Installed-Size: ${INSTALLED_SIZE}
Depends: libc6, libgcc-s1, libxkbcommon0, libwayland-client0, libfontconfig1, libfreetype6, libgl1, libvulkan1, xdg-utils
Recommends: hunspell-en-us, hunspell-uk
Section: editors
Priority: optional
Homepage: ${APP_REPO}
Description: Typora-style WYSIWYG editor for plain .org files
 Org Paper is a WYSIWYG editor for Org-mode files with a quiet,
 Things-like agenda. Files on disk are the source of truth and the
 SQLite index is only a cache; concurrent Emacs editing is supported.
EOF
chmod 0644 "$DEBIAN/control"

# Generate md5sums for package contents (not DEBIAN metadata itself).
(
  cd "$PKGROOT"
  find . -path ./DEBIAN -prune -o -type f -print | LC_ALL=C sort | sed 's#^\./##' | while IFS= read -r file; do
    md5sum "$file"
  done
) > "$DEBIAN/md5sums"
chmod 0644 "$DEBIAN/md5sums"

OUT="$DIST_DIR/${APP_NAME}-${VERSION}-linux-${ARCH}.deb"
rm -f "$OUT"

if command -v dpkg-deb >/dev/null 2>&1; then
  info "packing .deb with dpkg-deb ($DEB_ARCH)"
  dpkg-deb --root-owner-group --build "$PKGROOT" "$OUT" >/dev/null
else
  require_cmd ar
  require_cmd tar
  require_cmd gzip
  info "packing .deb with ar + tar ($DEB_ARCH; dpkg-deb not found)"
  printf '2.0\n' > "$WORK_DIR/debian-binary"
  (
    cd "$DEBIAN"
    tar --sort=name --mtime='UTC 1970-01-01' --owner=0 --group=0 --numeric-owner -cf - . | gzip -9n > "$WORK_DIR/control.tar.gz"
  )
  (
    cd "$PKGROOT"
    tar --sort=name --mtime='UTC 1970-01-01' --owner=0 --group=0 --numeric-owner --exclude='./DEBIAN' -cf - . | gzip -9n > "$WORK_DIR/data.tar.gz"
  )
  (
    cd "$WORK_DIR"
    rm -f "$OUT"
    ar rcD "$OUT" debian-binary control.tar.gz data.tar.gz
  )
fi

printf '%s\n' "$OUT"
