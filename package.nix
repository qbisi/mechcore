{
  lib,
  stdenv,
  pkg-config,
  rustPlatform,
  sqlite,
  zstd,
  withAdapter ? false,
  gitRev ? "unknown",
}:

assert lib.assertMsg (
  !withAdapter || stdenv.hostPlatform.isDarwin
) "mechcore's adapter requires macOS";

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
    ];
  };

  cargoLock.lockFile = ./Cargo.lock;
  nativeBuildInputs = [ pkg-config ];
  buildInputs = [
    sqlite
    zstd
  ];
  cargoBuildFlags = [
    "-p"
    "mechcore"
  ]
  ++ lib.optionals withAdapter [
    "-p"
    "mechcore-adapter"
  ];
  # Package-local unit tests need neither a running game nor recordings,
  # including mechcore-adapter's library tests when withAdapter is enabled.
  # Repository CI owns the workspace integration and fixture regression suites.
  cargoTestFlags = [
    "-p"
    "mechcore"
    "--bin"
    "mechcore"
  ]
  ++ lib.optionals withAdapter [
    "-p"
    "mechcore-adapter"
    "--lib"
  ];

  meta = {
    description = "Deterministic Mechabellum simulator and recording toolkit";
    homepage = "https://github.com/qbisi/mechcore";
    mainProgram = "mechcore";
    platforms =
      if withAdapter then
        [ "aarch64-darwin" ]
      else
        [
          "x86_64-linux"
          "aarch64-linux"
          "aarch64-darwin"
        ];
  };
}
