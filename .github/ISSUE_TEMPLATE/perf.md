---
name: Perf
about: A measured performance bottleneck, regression, or optimization target with reproducible timings or profile samples
title: "perf: "
labels: perf
assignees: ""
---

<!--
Records a measured performance bottleneck, regression, or optimization target.
A speculative micro-optimization found only by reading code without
measurements does not qualify. See .github/CONTRIBUTING.md.
-->

## Measurement

Commit: `<commit>`
Build profile: `--release` / `--profile profiling --features profile`
Environment: `<CPU / OS>`

```sh
cargo build --release -p mechcore
target/release/mechcore convert <input> --to mcfr
```

<!-- Include baseline timings and/or profile samples (for example from
`cargo build --profile profiling --features profile -p mechcore` and
`convert --profile <svg>`). -->

```text
<baseline timings or profile hotspot summary>
```

## Reproducing input

<!-- Link a tracked fixture/match at a pinned commit, or embed a minimal layout. -->

## Target and completion

<!-- What should improve and how before/after measurements will confirm it
while preserving simulation determinism. -->
