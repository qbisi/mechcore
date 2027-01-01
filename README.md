# mechcore

A deterministic Mechabellum simulator and recording toolkit.

## Pack selection

The CLI defaults to `github:qbisi/mechcore#packs/mechabellum`. First use
downloads a snapshot and pins it in the Pack Store's `packs.lock`.
Use `mechcore pack update` to follow the branch or pass a local directory
with `--profile` for a fully offline first run.

```sh
mechcore pack profile show
mechcore pack update
mechcore pack inspect 'github:qbisi/mechcore#packs/mechabellum'
```

## Downloads

Latest static Linux `musl` binaries built from `master` (via nightly.link):

- `x86_64-unknown-linux-musl`: `https://nightly.link/qbisi/mechcore/workflows/musl/master/mechcore-x86_64-unknown-linux-musl.zip`
- `aarch64-unknown-linux-musl`: `https://nightly.link/qbisi/mechcore/workflows/musl/master/mechcore-aarch64-unknown-linux-musl.zip`

[CLI manual](docs/spec/mechcore/cli.md) ·
[Engine facade](docs/spec/engine/engine.md) ·
[ModPack spec](docs/spec/modpack/pack.md)
