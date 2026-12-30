{
  description = "MCP server for Home Assistant: its WebSocket and REST APIs as two tools";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";

  outputs =
    { self, nixpkgs }:
    let
      eachSystem = nixpkgs.lib.genAttrs [
        "x86_64-linux"
        "aarch64-linux"
        "aarch64-darwin"
      ];
      pkgsFor = system: nixpkgs.legacyPackages.${system};
    in
    {
      packages = eachSystem (system: {
        default = (pkgsFor system).callPackage ./package.nix { };
      });

      devShells = eachSystem (system: {
        default = (pkgsFor system).mkShell {
          inputsFrom = [ self.packages.${system}.default ];
          packages = with pkgsFor system; [
            clippy
            rustfmt
            rust-analyzer
          ];
        };
      });
    };
}