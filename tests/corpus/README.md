# Corpus rounds

Rounds of the replay corpus that the simulator plays back, pinned so that CI
holds it to them. The corpus itself is not in the repository, and
`python3 mechcore-tools/scripts/corpus/verify-matches.py` checks match documents under
`work/replay/matches/` and `work/replay/tournaments/` after
[corpus sync](../../mechcore-tools/scripts/corpus/README.md). A round comes here
once the simulator fights it as the match says: usually when a divergence the
corpus found is fixed, the round that showed it is pinned by the pull request
that fixes it.

A pin comes from the game's recording. The fight document retains its
ticks, hash and outcome. For a collected match, use
`mechcore-tools capture <match.yaml> --round <n> --to mcfr <out.mcfr>`
to record the projected layout. The fixture's comment identifies the match
sample and states that it pins the game's fight of the projection.

With a local native GRBR, record the replay round directly.

```sh
mechcore-tools capture <replay.grbr> --to mcfr --round <n> /tmp/mechcore/corpus/<id>-r<n>.mcfr
mechcore convert /tmp/mechcore/corpus/<id>-r<n>.mcfr --to fight tests/corpus/<id>-r<n>.yaml
```

`<id>` is the match number after `--` in the battle ID and `<n>` is the round.
The comment at the top of the file names the source and says what the round
showed. A rule the round bears
on cites it from [`docs/rules/`](../../docs/rules/); it is not copied into that
rule's topic.
