{
  description = "Default-deny bubblewrap launcher for coding agents";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAllSystems (pkgs: rec {
        belay = pkgs.callPackage ./nix/package.nix { };
        default = belay;
      });

      nixosModules.belay = import ./nix/module.nix self;
      nixosModules.default = self.nixosModules.belay;

      checks = forAllSystems (pkgs: {
        belay = self.packages.${pkgs.stdenv.hostPlatform.system}.belay;
      } // nixpkgs.lib.optionalAttrs (pkgs.stdenv.hostPlatform.system == "x86_64-linux") {
        sandbox = import ./nix/tests/sandbox.nix { inherit pkgs self; };
      });

      devShells = forAllSystems (pkgs: {
        default = pkgs.mkShell {
          packages = [ pkgs.cargo pkgs.rustc pkgs.clippy pkgs.rustfmt pkgs.bubblewrap ];
        };
      });
    };
}
