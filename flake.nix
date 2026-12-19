{
  description = "Org Paper — Typora-style WYSIWYG editor for plain .org files (GPUI app)";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

    # Sibling sources (path dependencies in Cargo.toml). No `ref`/`rev`
    # pin here: these follow the default branch HEAD of each repository
    # as recorded in `flake.lock`. Refresh them to the latest commits
    # with `nix flake update orgpaperCore orgcst`; plain `nix build`
    # stays reproducible from the lock file. The pinned tagged
    # releases (v0.2.0) remain the defaults in `package.nix`.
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
      orgpaperCore,
      orgcst,
      ...
    }:
    let
      forAllSystems = nixpkgs.lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
      ];

      perSystem =
        system:
        let
          pkgs = import nixpkgs { inherit system; };

          inherit (pkgs.rustPackages_1_100)
            cargo
            clippy
            rustc
            rustfmt
            ;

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

          # Build this checkout itself (`self`), not a tagged fetch, so a
          # local build always uses the latest local commit and a remote
          # `nix build github:orgpaper/orgpaper` uses the fetched HEAD.
          # Siblings come from the flake inputs above (latest commits as
          # locked); see `package.nix` for the pinned v0.2.0 defaults.
          orgpaper = pkgs.callPackage ./package.nix {
            orgpaperSrc = self;
            orgpaperCoreSrc = orgpaperCore;
            orgcstSrc = orgcst;
          };
        in
        {
          inherit
            pkgs
            cargo
            clippy
            orgpaper
            rustc
            rustfmt
            linuxLibs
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
        in
        {
          orgpaper = {
            type = "app";
            program = "${p.orgpaper}/bin/orgpaper";
          };
          default = {
            type = "app";
            program = "${p.orgpaper}/bin/orgpaper";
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
                p.cargo
                p.clippy
                p.rustc
                p.rustfmt
                pkg-config
                just
                dpkg
                squashfs-tools
                curl
              ]
              ++ p.linuxLibs;

            shellHook = ''
              # The -sys crates (wayland-sys, xkbcommon, yeslogic-fontconfig-sys,
              # freetype-sys) run pkg-config at build time; `nix shell` does
              # not populate PKG_CONFIG_PATH for these.
              export PKG_CONFIG_PATH="${p.pkgs.lib.concatMapStringsSep ":" (pkg: "${pkg}/lib/pkgconfig") p.linuxLibs}''${PKG_CONFIG_PATH:+:$PKG_CONFIG_PATH}"
              # Runtime dlopen paths the linker cannot see: libvulkan (ash),
              # libfontconfig (fontconfig-sys dlopen fallback), libwayland.
              export LD_LIBRARY_PATH="${p.pkgs.lib.makeLibraryPath p.linuxLibs}''${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
            '';
          };
        }
      );
    };
}
