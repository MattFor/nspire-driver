{
  description = "Plug-and-play support for TI-Nspire calculators";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      forAllSystems = nixpkgs.lib.genAttrs [ "x86_64-linux" "aarch64-linux" ];
    in
    {
      packages = forAllSystems (system: rec {
        nspire-driver = nixpkgs.legacyPackages.${system}.callPackage ./packaging/nix/package.nix { src = self; };
        default = nspire-driver;
      });
    };
}
