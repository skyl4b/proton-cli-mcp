{
  description = "Stdio and Streamable HTTP MCP server for Proton CLI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/a349d4b3ce421fa2a68b233bf13609665ebf0884";
    proton-cli = {
      # The upstream packaging revision pins the release archives.
      url = "github:roman-16/proton-cli/7ccd77fa4ade7a74b902f1fb3a1f6b769e1d64b4";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs =
    {
      self,
      nixpkgs,
      proton-cli,
    }:
    let
      manifest = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package;
      catalogVersion = (builtins.fromJSON (builtins.readFile ./data/commands.json)).upstream_version;
      forSystems = nixpkgs.lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
    in
    {
      packages = forSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          upstream = proton-cli.packages.${system}.default;
          proton =
            assert nixpkgs.lib.assertMsg (upstream.version == catalogVersion)
              "Proton CLI package version ${upstream.version} does not match the catalog version ${catalogVersion}.";
            upstream;
        in
        {
          inherit proton;
          default = pkgs.rustPlatform.buildRustPackage (
            {
              pname = manifest.name;
              inherit (manifest) version;
              src = pkgs.lib.fileset.toSource {
                root = ./.;
                fileset = pkgs.lib.fileset.unions [
                  ./Cargo.toml
                  ./Cargo.lock
                  ./LICENSE
                  ./data
                  ./src
                  ./tests
                ];
              };
              cargoLock.lockFile = ./Cargo.lock;
              PROTON_MCP_PACKAGED_BIN = "${proton}/bin/proton";
              PROTON_MCP_TEST_SHELL = pkgs.runtimeShell;
              PROTON_MCP_TEST_SLEEP = "${pkgs.coreutils}/bin/sleep";
              postInstall = ''
                install -Dm644 LICENSE data/LICENSE.proton-cli -t "$out/share/licenses/${manifest.name}"
              '';
              meta = {
                mainProgram = manifest.name;
                license = nixpkgs.lib.licenses.mit;
              };
            }
            // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
              # The HTTP tests open an ephemeral loopback socket.
              __darwinAllowLocalNetworking = true;
            }
          );
        }
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          container = import ./nix/container.nix {
            inherit pkgs proton;
            server = self.packages.${system}.default;
          };
        }
      );

      apps = forSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          release = pkgs.writeShellApplication {
            name = "proton-cli-mcp-release";
            runtimeInputs = [
              pkgs.gitMinimal
              pkgs.gh
              pkgs.python3
            ];
            text = ''exec python3 ${./scripts/release.py} "$@"'';
          };
        in
        {
          release = {
            type = "app";
            program = "${release}/bin/proton-cli-mcp-release";
            meta.description = "Preview or publish a GitHub source release";
          };
        }
      );

      devShells = forSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          proton = self.packages.${system}.proton;
        in
        {
          default = pkgs.mkShell {
            packages = [
              pkgs.cargo
              pkgs.rustc
              pkgs.rustfmt
              pkgs.clippy
              pkgs.python3
              proton
            ];
            PROTON_MCP_PACKAGED_BIN = "${proton}/bin/proton";
            PROTON_MCP_TEST_SHELL = pkgs.runtimeShell;
            PROTON_MCP_TEST_SLEEP = "${pkgs.coreutils}/bin/sleep";
          };
        }
      );

      checks = forSystems (
        system:
        let
          pkgs = nixpkgs.legacyPackages.${system};
          proton = self.packages.${system}.proton;
        in
        {
          package = self.packages.${system}.default;
          catalog = pkgs.runCommand "proton-cli-mcp-catalog" { nativeBuildInputs = [ pkgs.python3 ]; } ''
            python3 ${./scripts/generate_catalog.py} ${proton-cli} "$out"
            cmp ${./data/commands.json} "$out"
            actual="$(${proton}/bin/proton --version)"
            expected=${nixpkgs.lib.escapeShellArg "proton version ${catalogVersion}"}
            if [ "$actual" != "$expected" ]; then
              printf 'Expected %s, got %s\n' "$expected" "$actual" >&2
              exit 1
            fi
          '';
        }
      );
      formatter = forSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
