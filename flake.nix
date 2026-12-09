{
  description = "oneloop - one loop, few tools: a provider-neutral coding agent";

  inputs = {
    # Pinned to the revision the toolchain was last built against: bump it
    # deliberately with `nix flake update nixpkgs`.
    nixpkgs.url = "github:NixOS/nixpkgs/151fa4e8ddfdd8dd25d945ad94ed54a13de9f6e4";
    rust-overlay.url = "github:oxalica/rust-overlay";
    # rust-overlay builds its overlay against its own nixpkgs; point it at
    # ours so the flake resolves to a single instance.
    rust-overlay.inputs.nixpkgs.follows = "nixpkgs";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { nixpkgs, rust-overlay, flake-utils, ... }:
    flake-utils.lib.eachSystem [ "x86_64-linux" "aarch64-linux" ] (system:
      let
        # Follows the overlay for whatever nixpkgs this flake locks, so the
        # toolchain can never be built against a different nixpkgs.
        overlays = [ rust-overlay.overlays.default ];
        pkgs = import nixpkgs {
          inherit system overlays;
        };

        # The single source of truth for the Rust version.
        rustChannel =
          (builtins.fromTOML (builtins.readFile ./rust-toolchain.toml)).toolchain.channel;

        # The channel lives in `rust-toolchain.toml` so that rustup outside
        # Nix and the development shell can never disagree. Its components
        # are already in the `default` profile; `rust-src` is not, and
        # `RUST_SRC_PATH` below depends on it.
        rustToolchain = pkgs.rust-bin.stable.${rustChannel}.default.override {
          extensions = [ "rust-src" ];
        };
      in
      {
        devShells.default = pkgs.mkShell {
          packages = with pkgs; [
            rustToolchain
            pkg-config
            openssl
            git
          ];

          shellHook = ''
            export RUST_SRC_PATH="${rustToolchain}/lib/rustlib/src/rust/library"
            export CARGO_TARGET_DIR="target"

            if [ -z "$${ONELOOP_QUIET:-}" ]; then
              echo "oneloop development environment"
              echo "=============================="
              echo "Rust: $(rustc --version)"
              echo "Cargo: $(cargo --version)"
              echo ""
              echo "Commands:"
              echo "  cargo check"
              echo "  cargo test"
              echo "  cargo run"
              echo ""
              echo "Local engine: ./ols starts Magnitude on 127.0.0.1:10100"
              echo ""
            fi
          '';
        };
      }
    );
}
