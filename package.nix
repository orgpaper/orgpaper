{
  lib,
  rustPackages_1_100,
  fetchFromGitHub,
  nix-update-script,
  makeWrapper,
  pkg-config,
  fontconfig,
  freetype,
  libGL,
  libxkbcommon,
  sqlite,
  stdenv,
  vulkan-loader,
  wayland,

  # Sources are overridable: `flake.nix` passes its own checkout (`self`)
  # and the sibling flake inputs, so `nix build` there always builds the
  # latest commit it was invoked from (siblings as pinned in
  # `flake.lock`, refreshed with `nix flake update`). The defaults below
  # are the pinned tagged releases for standalone/nixpkgs-style use
  # (`nix-update` bumps rev/hash/version from these).
  # Named `orgpaperSrc`, not `src`: `callPackage` would otherwise
  # auto-fill it from the (renamed/throwing) `pkgs.src` attribute.
  orgpaperSrc ? fetchFromGitHub {
    owner = "orgpaper";
    repo = "orgpaper";
    rev = "v0.2.1";
    # TODO: fill in the real hash after tagging v0.2.1 (the tagged
    # tree contains this file, so the hash cannot match itself).
    hash = lib.fakeHash;
  },

  # The workspace depends on the sibling repositories through path
  # dependencies (`../orgpaper-core` and `../orgcst`); they are copied in
  # next to the unpacked source in `postPatch` below.
  orgpaperCoreSrc ? fetchFromGitHub {
    owner = "orgpaper";
    repo = "orgpaper-core";
    rev = "v0.2.1";
    hash = "sha256-SnpPtKqRCia6Maz89A2h+iX6Tq89bvxJ31f9Rz2WC50=";
  },

  # orgcst has no tags; this is its final 0.4.0 release commit on main.
  orgcstSrc ? fetchFromGitHub {
    owner = "orgpaper";
    repo = "orgcst";
    rev = "1c118e8b4f109a46135cde667ac8ac5533f22ad4";
    hash = "sha256-wvI7w+MEL0wPChdfzj8BfBICa1TEyOpSjHsGAXsN8Lo=";
  },
}:

let
  # Org Paper uses str::trim_prefix and std::mem::DropGuard, stabilized in Rust 1.100.
  inherit (rustPackages_1_100) rustPlatform;
in
rustPlatform.buildRustPackage (finalAttrs: {
  pname = "orgpaper";
  # Keep in sync with the crate versions in Cargo.toml / the release tag.
  version = "0.2.1";

  src = orgpaperSrc;

  cargoLock.lockFile = ./Cargo.lock;

  # The workspace depends on the sibling repositories through
  # `path = "../orgpaper-core"` and `path = "../orgcst"`. The unpacked
  # source root is /build/source, so copy the siblings to /build/ alongside
  # it (inside the source tree orgcst's own [workspace] would conflict with
  # the Org Paper workspace root).
  postPatch = ''
    cp -r ${orgpaperCoreSrc} ../orgpaper-core
    cp -r ${orgcstSrc} ../orgcst
    chmod -R u+w ../orgpaper-core ../orgcst
  '';

  nativeBuildInputs = [
    makeWrapper
    pkg-config
  ];

  buildInputs = lib.optionals stdenv.hostPlatform.isLinux [
    fontconfig
    freetype
    libGL
    libxkbcommon
    sqlite
    vulkan-loader
    wayland
  ];

  postInstall = ''
    install -Dm644 ${./assets/org.orgpaper.orgpaper.desktop} \
      "$out/share/applications/org.orgpaper.orgpaper.desktop"
    install -Dm644 ${./assets/org.orgpaper.orgpaper.svg} \
      "$out/share/icons/hicolor/scalable/apps/org.orgpaper.orgpaper.svg"
    install -Dm644 ${./assets/org.orgpaper.orgpaper.metainfo.xml} \
      "$out/share/metainfo/org.orgpaper.orgpaper.metainfo.xml"
    install -Dm644 LICENSE "$out/share/licenses/orgpaper/LICENSE"
  ''
  + lib.optionalString stdenv.hostPlatform.isLinux ''
    wrapProgram "$out/bin/orgpaper" \
      --prefix LD_LIBRARY_PATH : "${lib.makeLibraryPath [
        fontconfig
        freetype
        libGL
        libxkbcommon
        vulkan-loader
        wayland
      ]}"
  '';

  passthru.updateScript = nix-update-script { };

  meta = {
    description = "Typora-style WYSIWYG editor for plain .org files with a Things-like agenda";
    homepage = "https://github.com/orgpaper/orgpaper";
    license = lib.licenses.asl20;
    mainProgram = "orgpaper";
    platforms = lib.platforms.linux;
    maintainers = with lib.maintainers; [ judaew ];
  };
})
