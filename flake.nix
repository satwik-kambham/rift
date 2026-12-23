{
  description = "Rift Editor development environment";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      nixpkgs,
      flake-utils,
      rust-overlay,
      ...
    }:
    flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };

        toolchain = pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml;

        devDeps = with pkgs; [
          toolchain
          rust-analyzer
          nixfmt
          just
          cargo-flamegraph
          perf

          openssl
          pkg-config

          alsa-lib
          alsa-plugins
          pipewire

          clang
          wild

          fzf
          ripgrep
          fd
          ffmpeg
        ];

        alsaPluginDir = pkgs.runCommand "alsa-plugins-merged" { } ''
          mkdir -p $out/lib/alsa-lib
          ln -s ${pkgs.alsa-plugins}/lib/alsa-lib/* $out/lib/alsa-lib/
          ln -s ${pkgs.pipewire}/lib/alsa-lib/* $out/lib/alsa-lib/
        '';
      in
      {
        devShells.default = pkgs.mkShell {
          packages = devDeps;

          shellHook = ''
            export LD_LIBRARY_PATH=${pkgs.lib.makeLibraryPath devDeps}:$LD_LIBRARY_PATH
            export ALSA_PLUGIN_DIR=${alsaPluginDir}/lib/alsa-lib
          '';
        };
      }
    );
}
