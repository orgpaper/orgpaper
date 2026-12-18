set shell := ["bash", "-euo", "pipefail", "-c"]

version := `sed -n 's/^version = "\([^"]*\)"/\1/p' crates/orgpaper-app/Cargo.toml | head -n 1`
dist_dir := env_var_or_default("DIST_DIR", "dist")

default:
    @just --list

# --- Development -----------------------------------------------------------

build profile="debug":
    cargo build -p orgpaper-app --profile "{{ profile }}"

run:
    cargo run -p orgpaper-app

test:
    cargo test --workspace

fmt:
    cargo fmt --all

clippy:
    cargo clippy --workspace --all-targets

clean:
    rm -rf "{{ dist_dir }}" target/package

# --- macOS -----------------------------------------------------------------

package-macos arch="host" profile="release" format="dmg":
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch "{{ arch }}" --profile "{{ profile }}" --format "{{ format }}"

package-macos-x86_64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch x86_64 --profile "{{ profile }}" --format dmg

package-macos-arm64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch arm64 --profile "{{ profile }}" --format dmg

package-macos-universal profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch universal --profile "{{ profile }}" --format dmg

package-macos-all profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch x86_64 --profile "{{ profile }}" --format dmg
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch arm64 --profile "{{ profile }}" --format dmg
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch universal --profile "{{ profile }}" --format dmg

# --- Linux -----------------------------------------------------------------

package-appimage arch="host" profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-appimage.sh --arch "{{ arch }}" --profile "{{ profile }}"

package-appimage-x86_64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-appimage.sh --arch x86_64 --profile "{{ profile }}"

package-appimage-arm64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-appimage.sh --arch arm64 --profile "{{ profile }}"

package-appimage-all profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-appimage.sh --arch x86_64 --profile "{{ profile }}"
    DIST_DIR="{{ dist_dir }}" scripts/package-appimage.sh --arch arm64 --profile "{{ profile }}"

package-deb arch="host" profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-deb.sh --arch "{{ arch }}" --profile "{{ profile }}"

package-deb-x86_64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-deb.sh --arch x86_64 --profile "{{ profile }}"

package-deb-arm64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-deb.sh --arch arm64 --profile "{{ profile }}"

package-deb-all profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-deb.sh --arch x86_64 --profile "{{ profile }}"
    DIST_DIR="{{ dist_dir }}" scripts/package-deb.sh --arch arm64 --profile "{{ profile }}"

package-tarball arch="host" profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-tarball.sh --arch "{{ arch }}" --profile "{{ profile }}"

package-tarball-x86_64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-tarball.sh --arch x86_64 --profile "{{ profile }}"

package-tarball-arm64 profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-tarball.sh --arch arm64 --profile "{{ profile }}"

package-tarball-all profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-tarball.sh --arch x86_64 --profile "{{ profile }}"
    DIST_DIR="{{ dist_dir }}" scripts/package-tarball.sh --arch arm64 --profile "{{ profile }}"

package-linux arch="host" profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-appimage.sh --arch "{{ arch }}" --profile "{{ profile }}"
    DIST_DIR="{{ dist_dir }}" scripts/package-deb.sh --arch "{{ arch }}" --profile "{{ profile }}"
    DIST_DIR="{{ dist_dir }}" scripts/package-tarball.sh --arch "{{ arch }}" --profile "{{ profile }}"

package-linux-x86_64 profile="release":
    just package-linux x86_64 "{{ profile }}"

package-linux-arm64 profile="release":
    just package-linux arm64 "{{ profile }}"

package-linux-all profile="release":
    just package-linux x86_64 "{{ profile }}"
    just package-linux arm64 "{{ profile }}"

# --- Nix -------------------------------------------------------------------

nix-build:
    nix build ".#orgpaper" --print-build-logs

nix-run:
    nix run ".#orgpaper"

nix-shell:
    nix develop

nix-check:
    nix flake check

# --- All -------------------------------------------------------------------

package-all:
    if [ "$(uname -s)" = "Darwin" ]; then just package-macos-all; elif [ "$(uname -s)" = "Linux" ]; then just package-linux-all; else echo "unsupported host OS: $(uname -s)" >&2; exit 1; fi
