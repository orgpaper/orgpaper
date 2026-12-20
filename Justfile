set shell := ["bash", "-euo", "pipefail", "-c"]

version := `sed -n 's/^version = "\([^"]*\)"/\1/p' crates/orgpaper-app/Cargo.toml | head -n 1`
dist_dir := env_var_or_default("DIST_DIR", "dist")

default:
    @just --list

# --- Development -----------------------------------------------------------

# Build the app for the current machine.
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

# --- Linux -----------------------------------------------------------------
# Local packaging always targets the machine it runs on. Other
# architectures are built natively by the release CI (see
# .github/workflows/release.yml).

# AppImage for the current architecture.
package-appimage profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-appimage.sh --profile "{{ profile }}"

# Debian package for the current architecture.
package-deb profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-deb.sh --profile "{{ profile }}"

# Portable tarball for the current architecture.
package-tarball profile="release":
    DIST_DIR="{{ dist_dir }}" scripts/package-tarball.sh --profile "{{ profile }}"

# All Linux formats for the current architecture.
package-linux profile="release":
    just package-appimage "{{ profile }}"
    just package-deb "{{ profile }}"
    just package-tarball "{{ profile }}"

# --- macOS -----------------------------------------------------------------
# Apple's toolchain targets both macOS architectures from any Mac, so the
# arch parameter only selects the Rust target — no external cross toolchain.

# OrgPaper.app / dmg for a given architecture.
package-macos arch="host" profile="release" format="dmg":
    DIST_DIR="{{ dist_dir }}" scripts/package-macos.sh --arch "{{ arch }}" --profile "{{ profile }}" --format "{{ format }}"

# Universal (x86_64 + arm64) build, merged with lipo.
package-macos-universal profile="release" format="dmg":
    just package-macos universal "{{ profile }}" "{{ format }}"

# Everything macOS produces: a universal dmg covers both architectures.
package-macos-all profile="release":
    just package-macos-universal "{{ profile }}"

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

# Package for the current OS; on macOS a universal dmg covers both arches.
package-all profile="release":
    if [ "$(uname -s)" = "Darwin" ]; then just package-macos-all "{{ profile }}"; elif [ "$(uname -s)" = "Linux" ]; then just package-linux "{{ profile }}"; else echo "unsupported host OS: $(uname -s)" >&2; exit 1; fi
