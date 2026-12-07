{
  description = "klisp: an embeddable, statically typed, pure Clojure-flavored Lisp for Rust hosts";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    flake-parts.url = "github:hercules-ci/flake-parts";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = inputs@{ flake-parts, ... }:
    flake-parts.lib.mkFlake { inherit inputs; } {
      systems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
        "x86_64-darwin"
      ];

      perSystem = { system, ... }:
        let
          pkgs = import inputs.nixpkgs {
            inherit system;
            overlays = [ inputs.rust-overlay.overlays.default ];
          };
          rustStable = pkgs.rust-bin.stable.latest.default.override {
            extensions = [ "clippy" "rustfmt" "rust-src" ];
          };
          rustNightly = pkgs.rust-bin.nightly.latest.minimal;
          # compiler-rt 21 ASan deadlocks at startup on current macOS: its dyld
          # lookup heap-copies a block before the allocator exists. 22 asks
          # dyld for the header directly via _dyld_get_dyld_header.
          sanitizerSafeShell =
            if pkgs.stdenv.hostPlatform.isDarwin
            then pkgs.mkShell.override { stdenv = pkgs.llvmPackages_22.stdenv; }
            else pkgs.mkShell;
        in
        {
          devShells.default = sanitizerSafeShell {
            # rustStable propagates the default stdenv's clang 21 ahead of
            # NIX_CC on PATH; put the shell's own compiler first.
            shellHook = ''
              export PATH="$NIX_CC/bin:$PATH"
            '';
            packages = [
              rustStable
              pkgs.cargo-hack
              pkgs.cargo-msrv
              pkgs.cargo-fuzz
              pkgs.rust-cbindgen
              pkgs.pkg-config
              pkgs.cmake
            ];
          };

          devShells.nightly = pkgs.mkShell {
            packages = [
              rustNightly
              pkgs.cargo-fuzz
            ];
          };
        };
    };
}
