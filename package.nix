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
}:

let
  # Org Paper uses str::trim_prefix and std::mem::DropGuard, stabilized in Rust 1.100.
  inherit (rustPackages_1_100) rustPlatform;

  # The workspace depends on the sibling repositories through path
  # dependencies (`../orgpaper-core` and `../orgcst`); they are copied in
  # next to the unpacked source in `postPatch` below.
  #
  # TODO: fill in `rev` and `hash` for orgpaper and orgpaper-core once
  # the repositories are published on GitHub.
  orgpaperCoreSrc = fetchFromGitHub {
    owner = "orgpaper";
    repo = "orgpaper-core";
    rev = "";
    hash = lib.fakeHash;
  };

  orgcstSrc = fetchFromGitHub {
    owner = "orgpaper";
    repo = "orgcst";
    rev = "1c118e8b4f109a46135cde667ac8ac5533f22ad4";
    hash = "sha256-wvI7w+MEL0wPChdfzj8BfBICa1TEyOpSjHsGAXsN8Lo=";
  };
in
rustPlatform.buildRustPackage (finalAttrs: {
  pname = "orgpaper";
  version = "0.2.0";

  src = fetchFromGitHub {
    owner = "orgpaper";
    repo = "orgpaper";
    rev = "";
    hash = lib.fakeHash;
  };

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
