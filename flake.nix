{
  description = "ROI - Return on Inference: developer activity research platform";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    flake-utils.url = "github:numtide/flake-utils";
  };

  outputs = { self, nixpkgs, flake-utils }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};

        # Every adapter talks HTTPS, and rusqlite builds a bundled SQLite,
        # so a C toolchain and OpenSSL certs are needed even though TLS
        # itself is rustls.
        nativeInputs = with pkgs; [ pkg-config ];
        buildInputs = with pkgs; [ sqlite ];
      in
      {
        packages.default = pkgs.rustPlatform.buildRustPackage {
          pname = "roi";
          version = "0.1.0";
          src = ./.;
          cargoLock.lockFile = ./Cargo.lock;

          nativeBuildInputs = nativeInputs;
          inherit buildInputs;

          # Tests are hermetic and use no network, so they run in the
          # sandbox without special handling.
          doCheck = true;

          meta = with pkgs.lib; {
            description = "Compare observable software engineering activity across periods";
            homepage = "https://github.com/ducks/roi";
            license = licenses.mit;
            mainProgram = "roi";
          };
        };

        devShells.default = pkgs.mkShell {
          nativeBuildInputs = nativeInputs;
          buildInputs = buildInputs ++ (with pkgs; [
            cargo
            rustc
            rustfmt
            clippy
            rust-analyzer
            sqlite
            gh
            jq
          ]);

          shellHook = ''
            echo "ROI development shell"
            echo "  make lint   everything CI runs"
            echo "  make build  release binary"
            echo ""
            if [ -z "$ROI_GITHUB_TOKEN" ]; then
              echo "  ROI_GITHUB_TOKEN is unset. Try:"
              echo "    export ROI_GITHUB_TOKEN=\$(gh auth token)"
            fi
          '';
        };
      });
}
