
{
  description = "A WYSIWYG editor for plain .org files with an integrated agenda for tasks and events.";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    fenix = {
      url = "github:nix-community/fenix";
      inputs.nixpkgs.follows = "nixpkgs";
    };

    orgpaperCore = {
      url = "github:orgpaper/orgpaper-core";
      flake = false;
    };

    orgcst = {
      url = "github:orgpaper/orgcst";
      flake = false;
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      fenix,
      orgpaperCore,
      orgcst,
      ...
    }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];

      forAllSystems = nixpkgs.lib.genAttrs systems;

      perSystem =
        system:
        let
          pkgs = import nixpkgs { inherit system; };

          # Rust 1.100 with components and targets from rust-toolchain.toml.
          rustToolchain = fenix.packages.${system}.fromToolchainFile {
            file = ./rust-toolchain.toml;
            sha256 = "sha256-MFHoWVcPZKjFrLnQnodCXbUsfZcofGfo9tV9fTTvklg=";
          };

          # Native libraries GPUI (wayland feature) links/plugins against on
          # Linux: wayland-scanner + libwayland-client, libxkbcommon,
          # fontconfig/freetype (GPUI text), Vulkan loader (wgpu/ash) and
          # libGL (GL fallback backend).
          linuxLibs = with pkgs; [
            wayland
            libxkbcommon
            fontconfig
            freetype
            vulkan-loader
            libGL
          ];

          # pkg-config search path for the -sys crates' build scripts
          # (wayland-sys, xkbcommon-sys, freetype-sys,
          # yeslogic-fontconfig-sys). The shell exports it below.
          pkgConfigPath = pkgs.lib.concatMapStringsSep ":" (
            pkg: "${pkg}/lib/pkgconfig"
          ) linuxLibs;

          # Build the pinned release from package.nix.
          # Local development uses the checkout through `nix develop`.
          orgpaper = pkgs.callPackage ./package.nix { };
        in
        {
          inherit
            pkgs
            rustToolchain
            linuxLibs
            pkgConfigPath
            orgpaper
            ;
        };
    in
    {
      packages = forAllSystems (
        system:
        let
          p = perSystem system;
        in
        {
          inherit (p) orgpaper;
          default = p.orgpaper;
        }
      );

      apps = forAllSystems (
        system:
        let
          p = perSystem system;
          program = "${p.orgpaper}/bin/orgpaper";
        in
        {
          orgpaper = {
            type = "app";
            inherit program;
          };

          default = {
            type = "app";
            inherit program;
          };
        }
      );

      devShells = forAllSystems (
        system:
        let
          p = perSystem system;
        in
        {
          default = p.pkgs.mkShell {
            packages =
              with p.pkgs;
              [
                p.rustToolchain

                pkg-config
                just
                dpkg
                squashfs-tools
                curl
                # python3 + fontTools/pyftsubset for scripts/subset-fonts.py
                # (regenerating the embedded subset fonts; not used by builds).
                (python3.withPackages (ps: [ ps.fonttools ]))
              ]
              ++ p.linuxLibs;

            shellHook = ''
              # The -sys crates (wayland-sys, xkbcommon, yeslogic-fontconfig-sys,
              # freetype-sys) run pkg-config at build time; `nix shell` does
              # not populate PKG_CONFIG_PATH for these.
              export PKG_CONFIG_PATH="${p.pkgConfigPath}''${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"

              # Runtime dlopen paths the linker cannot see: libvulkan (ash),
              # libfontconfig (fontconfig-sys dlopen fallback), libwayland.
              export LD_LIBRARY_PATH="${
                p.pkgs.lib.makeLibraryPath p.linuxLibs
              }''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

              echo "Org Paper development environment"
              echo "Rust: $(rustc --version)"
              echo "Cargo: $(cargo --version)"
            '';
          };
        }
      );
    };
}
