# mechcore

A deterministic Mechabellum simulator, recording toolkit, and battle player.

![Rhino Whirlwind in the battle player at tick 178](assets/demo.svg)

Play a pinned corpus round locally in the battle player (serves live over HTTP,
or export standalone offline HTML with `convert --to html`):

```sh
cargo run --release -p mechcore -- play tests/corpus/67158166-r5.yaml
```

Space pauses, the timeline seeks, and the mouse wheel zooms. Press V or use
the 2D / 3D buttons to change views. In 3D, right-drag or Shift-drag to
orbit and press R to reset. The 3D view requires WebGL 2.
Pass `--to html <out.html>` to `convert` for an offline page with both views.
The download button exports the current tick as SVG in 2D or PNG in 3D.

[CLI manual](docs/spec/mechcore/cli.md) ·
[Game rules](docs/rules/combat.md) · [Terminology](docs/terminology/README.md)

Build the Nix package with `nix build .#mechcore`, or on ARM macOS build the
CLI and Adapter together with `nix build .#mechcore-with-adapter`.

Pull requests titled `perf: …` or `perf(scope): …` (including the `!` forms),
or labelled `perf`, run an [optional benchmark](.github/workflows/perf.yml).
GitHub Actions updates one PR comment with the base and head timings for
`convert` and `rpc simulate`. The run summary and JSON samples are linked
from that comment. These results never enter the merge gate.
[Run the same comparison locally](scripts/README.md#performance-comparisons).

CI builds and tests the flake's package checks on native `x86_64-linux`,
`aarch64-linux` and `aarch64-darwin` runners only on pushes to `master`;
these builds do not gate pull requests. Master builds upload newly built store
paths to Cachix, using the same configuration as nixos-images and nur-qbisi. In the repository's
**Settings → Environments**, create a `cachix` environment with:

- variable `CACHIX_CACHE_NAME`: the cache name without `.cachix.org`;
- secret `CACHIX_AUTH_TOKEN`: a token with write access to that cache.
