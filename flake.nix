{
  description = "Deterministic Mechabellum simulator and recording toolkit";

  nixConfig = {
    extra-substituters = [ "https://qbisi.cachix.org" ];
    extra-trusted-public-keys = [
      "qbisi.cachix.org-1:FUbVbR4ivzvO+Dxu88VHuTbOT7zfH75rRnTn4dZB8+g="
    ];
  };

  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
  };

  outputs =
    {
      self,
      nixpkgs,
    }:
    let
      supportedSystems = [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      forAllSystems = nixpkgs.lib.genAttrs supportedSystems;
    in
    {
      overlays.default = final: _prev: {
        mechcore = final.callPackage ./package.nix {
          gitRev = self.shortRev or self.dirtyShortRev or "unknown";
        };
        mechbench = final.callPackage ./apps/mechbench/package.nix {
          gitRev = self.shortRev or self.dirtyShortRev or "unknown";
        };
      };

      packages = forAllSystems (
        system:
        let
          pkgs = import nixpkgs {
            inherit system;
            overlays = [ self.overlays.default ];
          };
        in
        {
          inherit (pkgs) mechcore mechbench;
          default = pkgs.mechcore;
        }
        // nixpkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
          mechcore-with-adapter = pkgs.mechcore.override { withAdapter = true; };
        }
      );

      checks = forAllSystems (
        system:
        {
          inherit (self.packages.${system}) mechcore mechbench;
        }
        // nixpkgs.lib.optionalAttrs (nixpkgs.lib.hasSuffix "-darwin" system) {
          inherit (self.packages.${system}) mechcore-with-adapter;
        }
      );

      formatter = forAllSystems (system: nixpkgs.legacyPackages.${system}.nixfmt-tree);
    };
}
