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
in
rustPlatform.buildRustPackage (finalAttrs: {
  pname = "orgpaper";
  version = "0.6.0";

  # TODO: fill in the real hashes after tagging v0.6.0 (the tagged
  # tree contains this file, so the hashes cannot match themselves).
  src = fetchFromGitHub {
    owner = "orgpaper";
    repo = "orgpaper";
    tag = "v${finalAttrs.version}";
    hash = "sha256-tl33zbHdwfJrzmUcNkzGbjkoXLcR8jtUs6wKOS76VkM=";
  };

  useFetchCargoVendor = true;
  cargoHash = "sha256-wY8LhFqjSz13lta91mJnOTrZAOQ2BHb8plpKo0uWmAA=";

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
    install -Dm644 assets/org.orgpaper.orgpaper.desktop \
      "$out/share/applications/org.orgpaper.orgpaper.desktop"
    install -Dm644 assets/org.orgpaper.orgpaper.svg \
      "$out/share/icons/hicolor/scalable/apps/org.orgpaper.orgpaper.svg"
    install -Dm644 assets/org.orgpaper.orgpaper.metainfo.xml \
      "$out/share/metainfo/org.orgpaper.orgpaper.metainfo.xml"
    install -Dm644 LICENSE "$out/share/licenses/orgpaper/LICENSE"
    # Embedded subsetted Iosevka faces are OFL-1.1 (see the file).
    install -Dm644 crates/orgpaper-app/assets/fonts/LICENSE-OFL.txt \
      "$out/share/licenses/orgpaper/Iosevka-OFL.txt"
  ''
  + lib.optionalString stdenv.hostPlatform.isLinux ''
    wrapProgram "$out/bin/orgpaper" \
      --prefix LD_LIBRARY_PATH : "${
        lib.makeLibraryPath [
          fontconfig
          freetype
          libGL
          libxkbcommon
          vulkan-loader
          wayland
        ]
      }"
  '';

  passthru.updateScript = nix-update-script { };

  meta = {
    description = "A WYSIWYG editor for plain .org files with an integrated agenda for tasks and events.";
    homepage = "https://github.com/orgpaper/orgpaper";
    license = lib.licenses.asl20;
    mainProgram = "orgpaper";
    platforms = lib.platforms.linux;
    maintainers = with lib.maintainers; [ judaew ];
  };
})
