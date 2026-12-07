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
        in
        {
          devShells.default = pkgs.mkShell {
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
