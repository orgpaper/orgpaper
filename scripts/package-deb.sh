#!/usr/bin/env bash
# Build a Debian .deb for the current machine into dist/.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=lib/package-common.sh
. "$SCRIPT_DIR/lib/package-common.sh"

usage() {
  cat <<'EOF'
Usage: scripts/package-deb.sh [options]

Package the orgpaper binary as a Debian .deb. The binary is built for the
current architecture unless --skip-build or --binary is given.

Options:
  --profile <debug|release>   Cargo profile (default: release)
  --output-dir <dir>          Artifact directory (default: dist/)
  --skip-build                Reuse the binary already in target/
  --binary <path>             Package an existing binary as-is
  -h, --help                  Show this help

Notes:
  Uses dpkg-deb when available, otherwise falls back to ar + tar.
EOF
}

# Render DEBIAN/control for the staged package tree.
write_control() {
  local control="$1"
  local installed_size
  installed_size="$(du -sk "$PKGROOT" | awk '{print $1}')"

  cat >"$control" <<EOF
Package: ${APP_BIN}
Version: ${VERSION}
Architecture: ${DEB_ARCH}
Maintainer: Org Paper contributors <judaew@outlook.com>
Installed-Size: ${installed_size}
Depends: libc6, libgcc-s1, libxkbcommon0, libwayland-client0, libfontconfig1, libfreetype6, libgl1, libvulkan1, xdg-utils
Section: editors
Suggests: hunspell-en-us | myspell-en-us
Priority: optional
Homepage: ${APP_REPO}
Description: A WYSIWYG editor for plain .org files
 with an integrated agenda for tasks and events.
EOF
  chmod 0644 "$control"
}

write_copyright() {
  local copyright="$1"

  cat >"$copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: Org Paper
Source: https://github.com/orgpaper/orgpaper

Files: *
Copyright: 2026 Org Paper contributors
License: Apache-2.0
 Licensed under the Apache License, Version 2.0.
 You may obtain a copy of the License at
 https://www.apache.org/licenses/LICENSE-2.0
 .
 On Debian systems, the complete text of the Apache License
 Version 2.0 can be found in /usr/share/common-licenses/Apache-2.0.

Files: *
Copyright: 2015-2026 Renzhi Li (aka. Belleve Invis)
License: OFL-1.1
 The binary embeds subsetted, renamed derivatives of Iosevka
 34.9.2 (families "OrgPaper Iosevka Aile" and "OrgPaper Iosevka
 Term Curly"; the full OFL 1.1 text is in
 crates/orgpaper-app/assets/fonts/LICENSE-OFL.txt in the source
 distribution and applies to these faces). The OFL permits
 bundling/embedding with software under its conditions; the
 font software itself is not sold separately.
EOF
  chmod 0644 "$copyright"
}

# Write DEBIAN/md5sums for everything outside DEBIAN/ itself.
write_md5sums() {
  local md5sums="$1"
  (
    cd "$PKGROOT"
    find . -path ./DEBIAN -prune -o -type f -print \
      | LC_ALL=C sort \
      | sed 's#^\./##' \
      | xargs -r md5sum
  ) >"$md5sums"
  chmod 0644 "$md5sums"
}

# Build the .deb with plain ar + tar (used when dpkg-deb is unavailable).
pack_with_ar() {
  local out="$1"
  require_cmd ar
  require_cmd tar
  require_cmd gzip
  info "packing .deb with ar + tar ($DEB_ARCH; dpkg-deb not found)"

  # Fixed mtime and numeric owners keep the archive byte-for-byte reproducible.
  local tar_flags=(--sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner)
  printf '2.0\n' >"$WORK_DIR/debian-binary"
  (
    cd "$DEBIAN"
    tar "${tar_flags[@]}" -cf - . | gzip -9n >"$WORK_DIR/control.tar.gz"
  )
  (
    cd "$PKGROOT"
    tar "${tar_flags[@]}" --exclude=./DEBIAN -cf - . | gzip -9n >"$WORK_DIR/data.tar.gz"
  )
  (
    cd "$WORK_DIR"
    rm -f "$out"
    ar rcD "$out" debian-binary control.tar.gz data.tar.gz
  )
}

# --- main ----------------------------------------------------------------------

parse_args "$@"
require_no_extra_args

[ "$(host_os)" = "Linux" ] || die "Debian packages can only be built on Linux"
ARCH="$(host_arch)"
DEB_ARCH="$(deb_arch)"
VERSION="$(app_version)"

# RFC 2822 date for changelog.Debian; SOURCE_DATE_EPOCH keeps CI builds
# reproducible, otherwise the current time is used.
CHANGELOG_DATE="$(date -u -R)"
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  CHANGELOG_DATE="$(date -u -R -d "@$SOURCE_DATE_EPOCH")"
fi

prepare_dist_dir
resolve_host_binary
BIN="$BUILD_OUTPUT"
make_work_dir "deb"

# --- stage the package tree ------------------------------------------------------

PKGROOT="$WORK_DIR/root"
DEBIAN="$PKGROOT/DEBIAN"
mkdir -p "$DEBIAN"
stage_linux_tree "$PKGROOT" "$BIN"
install_docs "$PKGROOT/usr/share/doc/$APP_BIN"
write_copyright "$PKGROOT/usr/share/doc/$APP_BIN/copyright"

cat >"$WORK_DIR/changelog" <<EOF
orgpaper (${VERSION}) unstable; urgency=medium

  * Release ${VERSION}.

 -- Org Paper <dev@orgpaper.local>  ${CHANGELOG_DATE}
EOF
gzip -9n -c "$WORK_DIR/changelog" >"$PKGROOT/usr/share/doc/$APP_BIN/changelog.Debian.gz"
chmod 0644 "$PKGROOT/usr/share/doc/$APP_BIN/changelog.Debian.gz"

write_control "$DEBIAN/control"
write_md5sums "$DEBIAN/md5sums"

# --- pack ------------------------------------------------------------------------

OUT="$DIST_DIR/$APP_NAME-$VERSION-linux-$ARCH.deb"
rm -f "$OUT"

if command -v dpkg-deb >/dev/null 2>&1; then
  info "packing .deb with dpkg-deb ($DEB_ARCH)"
  dpkg-deb --root-owner-group --build "$PKGROOT" "$OUT" >/dev/null
else
  pack_with_ar "$OUT"
fi

[ -f "$OUT" ] || die "packing did not produce $OUT"
emit_artifact "$OUT"
