{ inputs, ... }:
{
  perSystem =
    { system, ... }:
    let
      pkgs = import inputs.nixpkgs { inherit system; };
    in
    {
      # The JS dependency tree as a fixed-output derivation; its per-system
      # hash lives in nix-support/node_modules-hashes.json.
      packages.js-node-modules = pkgs.callPackage ../nix-support/node_modules.nix {
        src = ../.;
      };
    };
}
