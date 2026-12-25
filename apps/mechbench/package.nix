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
  version = (builtins.fromTOML (builtins.readFile ./Cargo.toml)).package.version;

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
      hash = "sha256-InQoZbPtlvEEhntVbx70QjniLWgOVb2tPkFPcYTWi5Y=";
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
      ../../packs/reference
      ../../crates/document
      ./Cargo.toml
      ./Cargo.lock
      ./build.rs
      ./src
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
    "--bin"
    "mechbench"
  ];

  passthru = {
    inherit web;
  };

  meta = {
    description = "Interactive battle workbench and Antigravity MCP App shell over mechcore rpc";
    homepage = "https://github.com/qbisi/mechcore";
    mainProgram = "mechbench";
    platforms = [
      "x86_64-linux"
      "aarch64-linux"
      "aarch64-darwin"
    ];
  };
}
