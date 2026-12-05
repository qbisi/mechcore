# Model Datasets (`scripts/models/`)

Offline dataset construction and validation scaffolds for training and evaluating combat models without mixing datasets or weights into Git. All scripts use Python 3's standard library exclusively (`compression.zstd` with `zstd` CLI fallback) and delegate combat simulation and `catalog.json` extraction to `target/release/mechcore rpc --parallel`.

## Files

- `rpc_client.py`: Long-lived pipelined JSON-RPC 2.0 client wrapping `mechcore rpc --parallel` with bounded in-flight queueing and clean process shutdown.
- `layout_codec.py`: Exact codec between `state`, single-round `layout`, `expanded fight`, and `.jsonl.zst` envelopes; computes top-2 investment cluster keys (from [`config/unit_prices.yaml`](../../config/unit_prices.yaml)), R1 opening fingerprints, and layout hashes.
- `mutators.py`: `catalog.json`-driven 2D AABB legality checks, 5 thematic single-step mutators (`spatial`, `unit`, `tech_equip`, `device_struct`, `battle_skill`), and minimal physical probes (`probes`).
- `outcome_dataset.py`: Resumable CLI for [`docs/spec/dataset/combat-outcome.md`](../../docs/spec/dataset/combat-outcome.md) (`rosters`, `generate`, `audit`, `run`) plus user `systemd` service lifecycle commands (`service install|start|stop|restart|status|logs`).
- `test_outcome_dataset.py`: Unit and integration tests exercising clustering, R1 zero-leak splitting, AABB/mutators, and `mechcore verify` round-trips.

## Usage

Run tests:

```bash
python3 -m unittest discover -s scripts/models -p "test_*.py" -v
```

Run a fast smoke test into a temporary root (default Phase 0 targets `work/datasets/`):

```bash
python3 scripts/models/outcome_dataset.py run --root /tmp/mechcore-outcome-smoke --smoke
```

Incrementally update or rebuild specific buckets (e.g., `real/`, `cross/train`, `mutations/*/battle_skill`) without resetting unrelated completed buckets, then re-run audit:

```bash
python3 scripts/models/outcome_dataset.py generate --only cross/train,mutations/*/battle_skill --rebuild
python3 scripts/models/outcome_dataset.py audit
```

Manage the persistent `systemd --user` background job (`mechcore-outcome-dataset.service`):

```bash
python3 scripts/models/outcome_dataset.py service install --enable
python3 scripts/models/outcome_dataset.py service start
python3 scripts/models/outcome_dataset.py service status
python3 scripts/models/outcome_dataset.py service logs
```
