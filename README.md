# mechcore

A deterministic Mechabellum simulator and recording toolkit.

## Pack selection

The CLI manages a single user environment under `<pack_home>` (`$MECHCORE_PACK_HOME`,
`$XDG_DATA_HOME/mechcore`, or `~/.local/share/mechcore`). On first execution requiring
a pack, a fresh environment installs the default root
`github:qbisi/mechcore#packs/mechabellum` and pins its source commit in
`<pack_home>/packs.lock`. Use `mechcore pack update` to refresh remote sources, or
pass `--pack <path>` for a fully offline ephemeral run without touching `<pack_home>`.

```sh
mechcore pack list --tree
mechcore pack update
mechcore pack inspect 'github:qbisi/mechcore#packs/mechabellum'
mechcore --pack ./packs/mechabellum verify tests/units/marksman/vs-arclight.yaml
```

## Downloads

Latest static Linux `musl` binaries built from `master` (via nightly.link):

- `x86_64-unknown-linux-musl`: `https://nightly.link/qbisi/mechcore/workflows/musl/master/mechcore-x86_64-unknown-linux-musl.zip`
- `aarch64-unknown-linux-musl`: `https://nightly.link/qbisi/mechcore/workflows/musl/master/mechcore-aarch64-unknown-linux-musl.zip`

[CLI manual](docs/spec/mechcore/cli.md) ·
[Engine facade](docs/spec/engine/engine.md) ·
[ModPack spec](docs/spec/modpack/pack.md)
