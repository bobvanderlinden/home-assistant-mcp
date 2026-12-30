{
  lib,
  rustPlatform,
}:
let
  cargo = (lib.importTOML ./Cargo.toml).package;
in
rustPlatform.buildRustPackage {
  pname = cargo.name;
  inherit (cargo) version;
  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./src
      ./tests
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;
  # The tests talk to a fake Home Assistant on localhost.
  __darwinAllowLocalNetworking = true;
  meta = {
    inherit (cargo) description;
    homepage = cargo.repository;
    mainProgram = cargo.name;
  };
}
