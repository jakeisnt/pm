{
  description = "pm, a fast Rust project manager CLI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";
    rust-overlay = {
      url = "github:oxalica/rust-overlay";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { self, nixpkgs, rust-overlay }:
    let
      inherit (nixpkgs) lib;

      forAllSystems = f: lib.genAttrs
        [ "aarch64-darwin" "aarch64-linux" "x86_64-darwin" "x86_64-linux" ]
        (system:
          let
            pkgs = import nixpkgs {
              inherit system;
              overlays = [ (import rust-overlay) ];
            };
          in
          f pkgs (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml));

      cargoToml = lib.importTOML ./Cargo.toml;
    in
    {
      packages = forAllSystems (pkgs: rust: {
        default = (pkgs.makeRustPlatform { cargo = rust; rustc = rust; }).buildRustPackage {
          pname = cargoToml.package.name;
          inherit (cargoToml.package) version;

          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;

          # nixpkgs links -sys crates against system libraries instead of vendored copies.
          nativeBuildInputs = [ pkgs.pkg-config ];
          buildInputs = [ pkgs.aws-lc pkgs.sqlite ];

          # Integration tests drive real git; reqwest loads system CA certs.
          nativeCheckInputs = [ pkgs.git ];
          preCheck = "export SSL_CERT_FILE=${pkgs.cacert}/etc/ssl/certs/ca-bundle.crt";

          meta = {
            description = "A fast Rust project manager CLI";
            homepage = "https://github.com/jakeisnt/pm";
            license = lib.licenses.mit;
            mainProgram = "p";
          };
        };
      });

      devShells = forAllSystems (pkgs: rust: {
        default = pkgs.mkShell { packages = [ rust pkgs.cmake ]; };
      });

      apps = forAllSystems (pkgs: _: {
        default = {
          type = "app";
          program = lib.getExe self.packages.${pkgs.stdenv.hostPlatform.system}.default;
        };
      });

      overlays.default = final: _prev: {
        pm = self.packages.${final.stdenv.hostPlatform.system}.default;
      };

      nixosModules.default = { pkgs, ... }: {
        environment.systemPackages = [ self.packages.${pkgs.stdenv.hostPlatform.system}.default ];
      };
    };
}
