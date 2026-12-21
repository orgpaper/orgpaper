#!/usr/bin/env bash
# Shared helpers for Org Paper packaging scripts. Sourced, not executed.
#
# Every packaging script follows the same contract:
#
#   1. define a `usage` function,
#   2. call `parse_args "$@"` for the shared option set,
#   3. handle any format-specific options left in ARGV,
#   4. call `resolve_host_binary` to build or locate the binary,
#   5. assemble the payload and pack it,
#   6. report the artifact with `emit_artifact`.
#
# Scripts always build for the machine they run on. Cross-compilation is
# deliberately out of scope here, with one exception: the macOS script
# cross-targets both architectures from a single Mac (Apple's toolchain
# does this natively). CI builds every Linux architecture on a native
# runner, and local development uses the host architecture.
#
# Keep this file compatible with bash 3.2 (the default /bin/bash on macOS).

set -euo pipefail

# Shared constants used by every packaging script.
# shellcheck disable=SC2034  # consumed by the sourcing scripts
APP_NAME="OrgPaper"
APP_BIN="orgpaper"
APP_ID="org.orgpaper.orgpaper"
# shellcheck disable=SC2034  # consumed by the sourcing scripts
APP_REPO="https://github.com/orgpaper/orgpaper"

COMMON_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$COMMON_DIR/../.." && pwd)"
ASSETS_DIR="$ROOT_DIR/assets"
DIST_DIR="${DIST_DIR:-$ROOT_DIR/dist}"

# --- logging ----------------------------------------------------------------

die() {
  printf 'error: %s\n' "$*" >&2
  exit 1
}

info() {
  printf '==> %s\n' "$*" >&2
}

warn() {
  printf 'warning: %s\n' "$*" >&2
}

require_cmd() {
  command -v "$1" >/dev/null 2>&1 || die "required command not found: $1${2:+ ($2)}"
}

# --- project metadata ---------------------------------------------------------

app_version() {
  local version
  version="$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$ROOT_DIR/crates/orgpaper-app/Cargo.toml" | head -n 1)"
  [ -n "$version" ] || die "could not read version from crates/orgpaper-app/Cargo.toml"
  printf '%s\n' "$version"
}

# --- platform ------------------------------------------------------------------

host_os() {
  uname -s
}

# x86_64 or arm64; fails loudly on anything else.
host_arch() {
  case "$(uname -m)" in
    x86_64 | amd64) printf 'x86_64\n' ;;
    arm64 | aarch64) printf 'arm64\n' ;;
    *) die "unsupported host architecture: $(uname -m)" ;;
  esac
}

# Debian architecture name for the current machine.
deb_arch() {
  case "$(uname -m)" in
    x86_64 | amd64) printf 'amd64\n' ;;
    arm64 | aarch64) printf 'arm64\n' ;;
    *) die "unsupported host architecture: $(uname -m)" ;;
  esac
}

# --- build profiles -------------------------------------------------------------

# Map a user-facing profile name to the name cargo understands.
cargo_profile_name() {
  case "$1" in
    debug | dev) printf 'dev\n' ;;
    *) printf '%s\n' "$1" ;;
  esac
}

# Directory under target/ where a profile's artifacts live.
cargo_profile_dir() {
  case "$1" in
    debug | dev) printf 'debug\n' ;;
    *) printf '%s\n' "$1" ;;
  esac
}

# --- shared option parsing --------------------------------------------------------

# Parse the options every packaging script accepts:
#
#   --profile <debug|release|...>   cargo profile (default: release)
#   --output-dir <dir>              artifact directory (default: dist/)
#   --skip-build                    reuse the binary already in target/
#   --binary <path>                 package an existing binary as-is
#   -h, --help                      show the script's usage text
#
# Values land in PROFILE, DIST_DIR, SKIP_BUILD and BINARY; unrecognized
# options stay in the ARGV array for the caller to handle.
parse_args() {
  PROFILE="release"
  SKIP_BUILD=0
  BINARY=""
  ARGV=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --profile) PROFILE="${2:?missing value for --profile}"; shift 2 ;;
      --profile=*) PROFILE="${1#*=}"; shift ;;
      --output-dir) DIST_DIR="${2:?missing value for --output-dir}"; shift 2 ;;
      --output-dir=*) DIST_DIR="${1#*=}"; shift ;;
      --skip-build) SKIP_BUILD=1; shift ;;
      --binary) BINARY="${2:?missing value for --binary}"; shift 2 ;;
      --binary=*) BINARY="${1#*=}"; shift ;;
      -h | --help) usage; exit 0 ;;
      *) ARGV+=("$1"); shift ;;
    esac
  done
}

# No unrecognized options may survive parsing.
require_no_extra_args() {
  [ "${#ARGV[@]}" -eq 0 ] || die "unknown option: ${ARGV[0]} (try --help)"
}

# Normalize --output-dir to an absolute path and make sure it exists.
prepare_dist_dir() {
  mkdir -p "$DIST_DIR"
  DIST_DIR="$(cd "$DIST_DIR" && pwd)"
}

# --- building ----------------------------------------------------------------------

# Build orgpaper for the machine the script runs on and set BUILD_OUTPUT to
# its path. With BINARY set it is returned untouched; with SKIP_BUILD=1 an
# existing binary in target/ is required.
#
# The result is a global variable, not function output: command substitution
# disables `set -e` in bash (unless `inherit_errexit` is set), which would let
# a failed `cargo build` slip through unnoticed.
resolve_host_binary() {
  local profile_name profile_dir output
  profile_name="$(cargo_profile_name "$PROFILE")"
  profile_dir="$(cargo_profile_dir "$PROFILE")"
  output="$ROOT_DIR/target/$profile_dir/$APP_BIN"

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

  info "building $APP_BIN (host, profile $profile_name)"
  (cd "$ROOT_DIR" && cargo build -p orgpaper-app --profile "$profile_name") \
    || die "cargo build failed"
  [ -x "$output" ] || die "build did not produce $output"
  # shellcheck disable=SC2034  # consumed by the sourcing scripts
  BUILD_OUTPUT="$output"
}

# --- staging -------------------------------------------------------------------------

# Install desktop entry, icon and AppStream metadata under <prefix>/usr/...
install_linux_desktop_files() {
  local prefix="$1"
  install -d "$prefix/usr/bin" \
    "$prefix/usr/share/applications" \
    "$prefix/usr/share/icons/hicolor/scalable/apps" \
    "$prefix/usr/share/metainfo"
  install -m 0644 "$ASSETS_DIR/$APP_ID.desktop" "$prefix/usr/share/applications/$APP_ID.desktop"
  install -m 0644 "$ASSETS_DIR/$APP_ID.svg" "$prefix/usr/share/icons/hicolor/scalable/apps/$APP_ID.svg"
  install -m 0644 "$ASSETS_DIR/$APP_ID.metainfo.xml" "$prefix/usr/share/metainfo/$APP_ID.metainfo.xml"
}

# Stage the common Linux payload: desktop files plus the binary, laid out
# as a usr/ prefix tree (used by the .deb, the tarball and the AppImage).
stage_linux_tree() {
  local prefix="$1"
  local binary="$2"
  install_linux_desktop_files "$prefix"
  install -m 0755 "$binary" "$prefix/usr/bin/$APP_BIN"
}

# Copy LICENSE and README.org into a share/doc directory.
install_docs() {
  local prefix="$1"
  install -d "$prefix"
  install -m 0644 "$ROOT_DIR/LICENSE" "$prefix/LICENSE"
  install -m 0644 "$ROOT_DIR/README.org" "$prefix/README.org"
}

# --- scratch space ----------------------------------------------------------------------

# Create a private work directory that is removed when the script exits.
# Sets WORK_DIR.
make_work_dir() {
  local prefix="$1"
  WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/orgpaper-$prefix.XXXXXX")"
  trap 'rm -rf "$WORK_DIR"' EXIT
}

# --- reporting ------------------------------------------------------------------------------

# Print the artifact path and, when running on GitHub Actions, expose it as
# the `artifact` output of the current step.
emit_artifact() {
  local path="$1"
  printf '%s\n' "$path"
  if [ -n "${GITHUB_OUTPUT:-}" ] && [ -e "$(dirname "$GITHUB_OUTPUT")" ]; then
    printf 'artifact=%s\n' "$path" >>"$GITHUB_OUTPUT"
  fi
}
