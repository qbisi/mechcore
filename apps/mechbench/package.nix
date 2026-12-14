{
  lib,
  stdenv,
  nodejs,
  pnpm,
  fetchPnpmDeps,
  pnpmConfigHook,
  rustPlatform,
  gitRev ? "unknown",
}:

let
  version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).workspace.package.version;

  web = stdenv.mkDerivation (finalAttrs: {
    pname = "mechbench-web";
    inherit version;

    src = lib.fileset.toSource {
      root = ./web;
      fileset = lib.fileset.unions [
        ./web/index.html
        ./web/package.json
        ./web/pnpm-lock.yaml
        ./web/pnpm-workspace.yaml
        ./web/tsconfig.json
        ./web/vite.config.ts
        ./web/public
        ./web/src
      ];
    };

    pnpmDeps = fetchPnpmDeps {
      inherit (finalAttrs) pname version;
      src = lib.fileset.toSource {
        root = ./web;
        fileset = lib.fileset.unions [
          ./web/package.json
          ./web/pnpm-lock.yaml
          ./web/pnpm-workspace.yaml
        ];
      };
      inherit pnpm;
      fetcherVersion = 5;
      hash = "sha256-WFDeT4lDA83tLY3lFJfIFKIa0hny2XN1c5MVi/FLc3k=";
    };

    nativeBuildInputs = [
      nodejs
      pnpmConfigHook
      pnpm
    ];

    buildPhase = ''
      runHook preBuild

      pnpm run build

      runHook postBuild
    '';

    installPhase = ''
      runHook preInstall

      cp -r dist "$out"

      runHook postInstall
    '';
  });
in
rustPlatform.buildRustPackage {
  pname = "mechbench";
  inherit version;

  env = {
    MECHCORE_GIT_REV = gitRev;
  };

  src = lib.fileset.toSource {
    root = ../..;
    fileset = lib.fileset.unions [
      ../../Cargo.toml
      ../../GAME_VERSION
      ../../catalogs
      ../../crates/document
      ../../crates/mcfr
      ../../crates/simulation
      ../../crates/engine
      ./Cargo.toml
      ./Cargo.lock
      ./crates
    ];
  };

  cargoRoot = "apps/mechbench";
  buildAndTestSubdir = "apps/mechbench";
  cargoLock.lockFile = ./Cargo.lock;

  postPatch = ''
    mkdir -p apps/mechbench/web
    cp -r ${web} apps/mechbench/web/dist
  '';

  cargoBuildFlags = [
    "-p"
    "mechbench-server"
    "--bin"
    "mechbench"
  ];

  cargoTestFlags = [
    "-p"
    "mechbench-core"
    "-p"
    "mechbench-server"
  ];

  passthru = {
    inherit web;
  };

  meta = {
    description = "Interactive Mechabellum battle workbench and local web server";
    homepage = "https://github.com/qbisi/mechcore";
    mainProgram = "mechbench";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
      "aarch64-darwin"
    ];
  };
}
