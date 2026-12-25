{
  description = "lookout: graphs, logs, checks and Discord alerts for a handful of machines, with nothing that stays running";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs = {
    self,
    nixpkgs,
  }: let
    inherit (nixpkgs) lib;
    systems = ["x86_64-linux" "aarch64-linux" "aarch64-darwin"];
    forAllSystems = f: lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});

    lookout = pkgs:
      pkgs.rustPlatform.buildRustPackage {
        pname = "lookout";
        version = "0.1.0";
        src = lib.fileset.toSource {
          root = ./.;
          fileset = lib.fileset.unions [./Cargo.toml ./Cargo.lock ./src];
        };
        cargoLock.lockFile = ./Cargo.lock;
        nativeBuildInputs = [pkgs.pkg-config];
        buildInputs = [pkgs.zstd];
        env.ZSTD_SYS_USE_PKG_CONFIG = true;
        meta = {
          description = "Graphs, logs, checks and Discord alerts for a handful of machines";
          mainProgram = "lookout";
        };
      };

    unitstat = pkgs:
      pkgs.runCommandCC "unitstat" {
        buildInputs = [pkgs.systemdLibs];
        meta.mainProgram = "unitstat";
      } ''
        mkdir -p $out/bin
        $CC -O2 -Wall -Werror -o $out/bin/unitstat ${./agent/unitstat.c} -lsystemd
      '';
  in {
    packages = forAllSystems (pkgs:
      {default = lookout pkgs;}
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {unitstat = unitstat pkgs;});

    nixosModules.default = import ./nix/module.nix self;

    # The package build runs `cargo test` in its check phase.
    checks = forAllSystems (pkgs: let
      vm = file: args: pkgs.callPackage file ({module = self.nixosModules.default;} // args);
    in
      {package = lookout pkgs;}
      // lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
        machines = vm ./tests/machines.nix {};
        cost = vm ./tests/machines.nix {cost = true;};
        back = vm ./tests/back.nix {};
      });

    devShells = forAllSystems (pkgs: {
      default = pkgs.mkShell {
        packages = with pkgs; [cargo rustc clippy rustfmt rust-analyzer pkg-config zstd just alejandra];
      };
    });

    formatter = forAllSystems (pkgs: pkgs.alejandra);
  };
}
