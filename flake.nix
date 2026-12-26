{
  description = "Stdio and Streamable HTTP MCP server for Proton CLI";

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/a349d4b3ce421fa2a68b233bf13609665ebf0884";
    proton-cli = {
      # This packaging commit points at the v5.10.1 release archives.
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
          proton =
            assert proton-cli.packages.${system}.default.version == "5.10.1";
            proton-cli.packages.${system}.default;
        in
        {
          inherit proton;
          default = pkgs.rustPlatform.buildRustPackage (
            {
              pname = "proton-cli-mcp";
              version = "0.1.0";
              src = pkgs.lib.fileset.toSource {
                root = ./.;
                fileset = pkgs.lib.fileset.unions [
                  ./Cargo.toml
                  ./Cargo.lock
                  ./data
                  ./src
                  ./tests
                ];
              };
              cargoLock.lockFile = ./Cargo.lock;
              PROTON_MCP_PACKAGED_BIN = "${proton}/bin/proton";
              PROTON_MCP_TEST_SHELL = pkgs.runtimeShell;
              PROTON_MCP_TEST_SLEEP = "${pkgs.coreutils}/bin/sleep";
              meta.mainProgram = "proton-cli-mcp";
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
        in
        {
          package = self.packages.${system}.default;
          catalog = pkgs.runCommand "proton-cli-mcp-catalog" { nativeBuildInputs = [ pkgs.python3 ]; } ''
            python3 ${./scripts/generate_catalog.py} ${proton-cli} "$out"
            cmp ${./data/commands.json} "$out"
          '';
        }
      );
      formatter = forSystems (system: nixpkgs.legacyPackages.${system}.nixfmt);
    };
}
