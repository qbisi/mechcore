{
  lib,
  pkg-config,
  python3,
  rustPlatform,
  sqlite,
  zstd,
  gitRev ? "unknown",
}:

rustPlatform.buildRustPackage {
  pname = "mechcore";
  version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;

  env = {
    MECHCORE_GIT_REV = gitRev;
  };

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./GAME_VERSION
      ./crates
      ./catalogs
      ./scripts/arena
    ];
  };

  cargoLock.lockFile = ./Cargo.lock;

  nativeBuildInputs = [ pkg-config ];
  nativeCheckInputs = [ python3 ];

  buildInputs = [
    sqlite
    zstd
  ];

  meta = {
    description = "Deterministic Mechabellum simulator and recording toolkit";
    homepage = "https://github.com/qbisi/mechcore";
    mainProgram = "mechcore";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
      "aarch64-darwin"
    ];
  };
}
