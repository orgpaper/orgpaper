#!/usr/bin/env bash
# Shared helpers for Org Paper packaging scripts. Sourced, not executed.
# Keep this file compatible with bash 3.2 (the default /bin/bash on macOS).

set -euo pipefail

APP_NAME="OrgPaper"
APP_BIN="orgpaper"
APP_ID="org.orgpaper.orgpaper"
APP_REPO="https://github.com/orgpaper/orgpaper"

COMMON_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$COMMON_DIR/../.." && pwd)"
ASSETS_DIR="$ROOT_DIR/assets"
DIST_DIR="${DIST_DIR:-$ROOT_DIR/dist}"

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

info() {
  printf '==> %s\n' "$*" >&2
}

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || die "required command not found: $1${2:+ ($2)}"
}

app_version() {
  local version
  version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT_DIR/crates/orgpaper-app/Cargo.toml" | head -n 1)"
  [ -n "$version" ] || die "could not read version from crates/orgpaper-app/Cargo.toml"
  printf '%s\n' "$version"
}

# Map user-facing profile names to Cargo profile names.
cargo_profile_name() {
  case "$1" in
    debug | dev) printf 'dev\n' ;;
    *) printf '%s\n' "$1" ;;
  esac
}

# Directory under target/ where outputs for a profile live.
cargo_profile_dir() {
  case "$1" in
    debug | dev) printf 'debug\n' ;;
    *) printf '%s\n' "$1" ;;
  esac
}

host_arch() {
  case "$(uname -m)" in
    x86_64 | amd64) printf 'x86_64\n' ;;
    arm64 | aarch64) printf 'arm64\n' ;;
    *) die "unsupported host architecture: $(uname -m)" ;;
  esac
}

normalize_arch() {
  case "$1" in
    host) host_arch ;;
    x86_64 | amd64) printf 'x86_64\n' ;;
    arm64 | aarch64) printf 'arm64\n' ;;
    *) die "unsupported architecture: $1 (expected x86_64, arm64 or host)" ;;
  esac
}

linux_triple_for_arch() {
  case "$1" in
    x86_64) printf 'x86_64-unknown-linux-gnu\n' ;;
    arm64) printf 'aarch64-unknown-linux-gnu\n' ;;
    *) die "unsupported Linux architecture: $1" ;;
  esac
}

macos_triple_for_arch() {
  case "$1" in
    x86_64) printf 'x86_64-apple-darwin\n' ;;
    arm64) printf 'aarch64-apple-darwin\n' ;;
    *) die "unsupported macOS architecture: $1" ;;
  esac
}

deb_arch_for_arch() {
  case "$1" in
    x86_64) printf 'amd64\n' ;;
    arm64) printf 'arm64\n' ;;
    *) die "unsupported Debian architecture: $1" ;;
  esac
}

appimage_arch_for_arch() {
  case "$1" in
    x86_64) printf 'x86_64\n' ;;
    arm64) printf 'aarch64\n' ;;
    *) die "unsupported AppImage architecture: $1" ;;
  esac
}

# Build the orgpaper binary for a Linux architecture.
# Usage: build_linux_binary <arch> <profile> [target-dir-output]
# Sets BUILD_OUTPUT to the resulting binary path.
build_linux_binary() {
  local arch="$1"
  local profile="$2"
  local target="$3"
  local cargo_profile profile_dir triple expected host build_args

  cargo_profile="$(cargo_profile_name "$profile")"
  profile_dir="$(cargo_profile_dir "$profile")"
  host="$(host_arch)"
  build_args=(-p orgpaper-app --profile "$cargo_profile")

  if [ "$arch" = "$host" ]; then
    expected="$ROOT_DIR/target/$profile_dir/$APP_BIN"
  else
    triple="$(linux_triple_for_arch "$arch")"
    expected="$ROOT_DIR/target/$triple/$profile_dir/$APP_BIN"
    build_args+=(--target "$triple")
  fi

  if [ -n "$target" ] && [ "$target" != "$expected" ]; then
    die "please build the $arch binary directly or pass --skip-build --binary <path>"
  fi

  info "building $APP_BIN ($arch, profile $cargo_profile)"
  (cd "$ROOT_DIR" && cargo build "${build_args[@]}")
  [ -x "$expected" ] || die "build did not produce $expected"
  BUILD_OUTPUT="$expected"
}

# Resolve the binary to package: --binary > existing build (--skip-build) > cargo build.
# Usage: resolve_linux_binary <arch> <profile> <skip-build:0|1> <binary>
resolve_linux_binary() {
  local arch="$1"
  local profile="$2"
  local skip_build="$3"
  local binary="$4"
  local profile_dir triple dir expected host

  if [ -n "$binary" ]; then
    [ -x "$binary" ] || die "binary is not executable: $binary"
    BUILD_OUTPUT="$(cd "$(dirname "$binary")" && pwd)/$(basename "$binary")"
    return 0
  fi

  profile_dir="$(cargo_profile_dir "$profile")"
  host="$(host_arch)"
  if [ "$arch" = "$host" ]; then
    expected="$ROOT_DIR/target/$profile_dir/$APP_BIN"
  else
    triple="$(linux_triple_for_arch "$arch")"
    expected="$ROOT_DIR/target/$triple/$profile_dir/$APP_BIN"
  fi

  if [ "$skip_build" = "1" ]; then
    [ -x "$expected" ] || die "expected prebuilt binary at $expected (run without --skip-build)"
    BUILD_OUTPUT="$expected"
  else
    build_linux_binary "$arch" "$profile" ""
  fi
}

# Stage the common Linux files (desktop entry, icon, AppStream metadata)
# under a prefix such as usr/ or share/.
# Usage: install_linux_desktop_files <prefix-with-usr>
install_linux_desktop_files() {
  local root="$1"
  install -d "$root/usr/bin" \
    "$root/usr/share/applications" \
    "$root/usr/share/icons/hicolor/scalable/apps" \
    "$root/usr/share/metainfo"
  install -m 0644 "$ASSETS_DIR/$APP_ID.desktop" "$root/usr/share/applications/$APP_ID.desktop"
  install -m 0644 "$ASSETS_DIR/$APP_ID.svg" "$root/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
  install -m 0644 "$ASSETS_DIR/$APP_ID.metainfo.xml" "$root/usr/share/metainfo/$APP_ID.metainfo.xml"
}

# Stage a self-contained Linux preview/layout tree at <prefix>/usr/...
# Usage: stage_linux_tree <prefix> <binary>
stage_linux_tree() {
  local prefix="$1"
  local binary="$2"
  install_linux_desktop_files "$prefix"
  install -m 0755 "$binary" "$prefix/usr/bin/$APP_BIN"
}

write_apprun() {
  local path="$1"
  cat > "$path" <<'APPRUN'
#!/bin/sh
set -eu
HERE="$(CDPATH= cd -- "$(dirname -- "$(readlink -f "$0")")" && pwd)"
export PATH="$HERE/usr/bin:${PATH:-/usr/bin:/bin}"
exec "$HERE/usr/bin/orgpaper" "$@"
APPRUN
  chmod 0755 "$path"
}

# Cross-compilation hint for the arm64 Linux target on x86_64 hosts.
ensure_linux_cross_tools() {
  local arch="$1"
  if [ "$arch" != "$(host_arch)" ]; then
    info "cross-compiling for $arch; set CARGO_TARGET_$(printf '%s' "$(linux_triple_for_arch "$arch" | tr '[:lower:]-' '[:upper:]_')")_LINKER if cargo cannot find a linker"
  fi
}
