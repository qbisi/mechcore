//! Runtime-parameterized, pack-agnostic conformance suite for `mechcore-engine`.
//!
//! Runs by default against the in-memory `mechcore-modpack/test-support`
//! sandbox pack materialized to a scratch directory, or against any external
//! `ModPack` (plus optional overlays) supplied at runtime via environment
//! variables:
//!
//! - `MECHCORE_CONFORMANCE_PACK`: path to a `ModPack` directory or `.zip`
//!   archive (relative paths resolve against the current working directory or
//!   the workspace root).
//! - `MECHCORE_CONFORMANCE_OVERLAYS`: optional platform path-list (`:` on Unix,
//!   `;` on Windows) of ordered RFC 7396 overlay directories or `.zip`
//!   archives.
//!
//! Zero commercial identifiers and zero compile-time pack feature gates belong
//! in this file: every invariant is derived strictly from the loaded `ModPack`
//! and `MechEngine` public contracts.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;

use mechcore_engine::{ErrorKind, MechEngine, ModPack, Parallelism};

use mechcore_modpack::split_zip_path;

struct ConformanceTarget {
    _scratch: Option<tempfile::TempDir>,
    base: PathBuf,
    overlays: Vec<PathBuf>,
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("resolve workspace root")
}

fn resolve_input_path(raw: PathBuf) -> PathBuf {
    if raw.is_absolute() || split_zip_path(&raw).0.exists() {
        return raw;
    }
    let from_root = workspace_root().join(&raw);
    if split_zip_path(&from_root).0.exists() {
        return from_root;
    }
    raw
}

fn conformance_target() -> &'static ConformanceTarget {
    static TARGET: OnceLock<ConformanceTarget> = OnceLock::new();
    TARGET.get_or_init(|| {
        if let Some(pack_raw) = std::env::var_os("MECHCORE_CONFORMANCE_PACK")
            && !pack_raw.is_empty()
        {
            let base = resolve_input_path(PathBuf::from(pack_raw));
            assert!(
                split_zip_path(&base).0.exists(),
                "MECHCORE_CONFORMANCE_PACK does not exist: {}",
                base.display()
            );
            let overlays = std::env::var_os("MECHCORE_CONFORMANCE_OVERLAYS")
                .map(|raw| {
                    std::env::split_paths(&raw)
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(resolve_input_path)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for overlay in &overlays {
                assert!(
                    split_zip_path(overlay).0.exists(),
                    "MECHCORE_CONFORMANCE_OVERLAYS entry does not exist: {}",
                    overlay.display()
                );
            }
            return ConformanceTarget {
                _scratch: None,
                base,
                overlays,
            };
        }

        let tmp = tempfile::tempdir().expect("create scratch dir for sandbox pack");
        mechcore_modpack::testing::write_sandbox_dir(tmp.path()).expect("materialize sandbox pack");
        let base = tmp.path().to_path_buf();
        ConformanceTarget {
            _scratch: Some(tmp),
            base,
            overlays: Vec::new(),
        }
    })
}

fn load_target_pack() -> ModPack {
    let target = conformance_target();
    ModPack::load_with_overlays(&target.base, &target.overlays)
        .expect("conformance target ModPack must load cleanly")
}

fn load_target_engine() -> MechEngine {
    let target = conformance_target();
    MechEngine::load_pack_with_overlays(&target.base, &target.overlays)
        .expect("conformance target MechEngine must compile cleanly")
}

#[test]
fn pack_loads_validates_and_fingerprints_deterministically() {
    let pack = load_target_pack();
    let pack_again = load_target_pack();

    assert_eq!(
        pack.manifest.schema_version,
        mechcore_modpack::PACK_RULES_SCHEMA_VERSION
    );
    assert!(!pack.manifest.id.is_empty(), "pack id must be non-empty");
    assert!(
        !pack.manifest.version.is_empty(),
        "pack version must be non-empty"
    );
    assert_eq!(
        pack.fingerprint.len(),
        64,
        "pack fingerprint must be 64-char blake3 hex"
    );
    assert_eq!(
        pack.fingerprint, pack_again.fingerprint,
        "reloading the same pack must yield an identical fingerprint"
    );
    assert!(
        !pack.rules.units.is_empty(),
        "pack must declare at least one unit"
    );
    assert!(
        pack.rules.units.values().any(|u| u.deployable),
        "pack must declare at least one deployable unit"
    );

    {
        let target = conformance_target();
        if target.overlays.is_empty() && target.base.is_dir() {
            let tmp = tempfile::tempdir().expect("tempdir for zip roundtrip");
            let archive_path = tmp.path().join("conformance.zip");
            mechcore_modpack::testing::write_test_zip(&archive_path, &[("", &target.base)]);
            let reloaded = ModPack::load(&archive_path).expect("reload ZIP fixture");
            assert_eq!(reloaded.fingerprint, pack.fingerprint);
            assert_eq!(reloaded.manifest.id, pack.manifest.id);
            assert_eq!(reloaded.manifest.version, pack.manifest.version);
            assert_eq!(reloaded.has_assets(), pack.has_assets());
        }
    }
}

#[test]
fn engine_compiles_all_catalog_entities_and_exports_valid_json() {
    let pack = load_target_pack();
    let engine = load_target_engine();

    assert_eq!(engine.pack_info().id, pack.manifest.id);
    assert_eq!(engine.pack_info().version, pack.manifest.version);
    assert_eq!(engine.pack_info().schema_version, pack.rules.schema_version);
    assert_eq!(engine.pack_info().fingerprint, pack.fingerprint);
    assert!(
        engine.default_map_id().is_some(),
        "pack must expose a default map"
    );

    let active_build = engine
        .require_build(None)
        .expect("default build requirement must succeed");
    assert_eq!(
        engine.require_build(Some(&active_build)).unwrap(),
        active_build
    );
    assert_eq!(
        engine
            .require_build(Some("0.0.0-conformance-mismatch"))
            .unwrap_err()
            .kind(),
        ErrorKind::Refused
    );

    let exported = engine
        .export_catalog_json(None)
        .expect("export catalog JSON");
    assert_eq!(
        exported["schema_version"],
        mechcore_modpack::PACK_RULES_SCHEMA_VERSION
    );
    let exported_units = exported["units"]
        .as_object()
        .expect("exported catalog must have units map");

    let catalog = engine.rules();
    for (unit_slug, unit_spec) in &pack.rules.units {
        assert!(
            exported_units.contains_key(unit_slug),
            "exported catalog missing unit {unit_slug}"
        );
        let unit_id = i32::try_from(
            catalog
                .ids
                .unit_id(unit_slug)
                .unwrap_or_else(|| panic!("resolved IDs missing unit {unit_slug}")),
        )
        .expect("unit_id fits in i32");
        for (tech_slug, tech_spec) in &unit_spec.technologies {
            if tech_spec.deferred {
                continue;
            }
            let tech_id = catalog
                .ids
                .technology_id(unit_slug, tech_slug)
                .unwrap_or_else(|| panic!("resolved IDs missing tech {unit_slug}.{tech_slug}"));
            assert_eq!(
                catalog.technology_key(unit_id, tech_id),
                Some(tech_slug.as_str())
            );
        }
    }

    for (equip_slug, equip_spec) in &pack.rules.equipments {
        if equip_spec.deferred {
            continue;
        }
        let equip_id = *catalog
            .ids
            .equipments
            .get(equip_slug)
            .unwrap_or_else(|| panic!("resolved IDs missing equipment {equip_slug}"));
        assert_eq!(catalog.equipment_key(equip_id), Some(equip_slug.as_str()));
    }

    for (perk_slug, perk) in &pack.rules.perks {
        if perk.deferred {
            continue;
        }
        let perk_id = *catalog
            .ids
            .perks
            .get(perk_slug)
            .unwrap_or_else(|| panic!("resolved IDs missing perk {perk_slug}"));
        assert_eq!(catalog.perk_key(perk_id), Some(perk_slug.as_str()));
        assert_eq!(catalog.specialist_key(perk_id), Some(perk_slug.as_str()));
    }
    for (unit_slug, variant_slug, variant) in pack.rules.all_variants() {
        if variant.deferred {
            continue;
        }
        let variant_id = catalog
            .ids
            .variant_id(unit_slug, variant_slug)
            .unwrap_or_else(|| panic!("resolved IDs missing variant {unit_slug}.{variant_slug}"));
        let expected_ref = format!("{unit_slug}.{variant_slug}");
        assert_eq!(
            catalog.specialist_key(variant_id),
            Some(expected_ref.as_str())
        );
    }
}

fn aligned_coord(base: i32, extent_meters: f64) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    let cells = (extent_meters / 10.0).round() as i32;
    if cells.rem_euclid(2) == 1 {
        base + 5
    } else {
        base
    }
}

#[test]
fn smoke_fight_is_deterministic_and_consistent_across_apis() {
    let pack = load_target_pack();
    let engine = load_target_engine();
    let cancel = AtomicBool::new(false);

    // Deterministically pick a deployable mobile unit with a main skill so the
    // smoke fight actually moves, attacks, and settles on any valid pack.
    let (unit_slug, unit_spec) = pack
        .rules
        .units
        .iter()
        .find(|(_, u)| u.deployable && u.move_speed > 0.0 && u.main_skill().is_some())
        .or_else(|| pack.rules.units.iter().find(|(_, u)| u.deployable))
        .expect("pack must have a deployable unit");

    let x = aligned_coord(0, unit_spec.formation.footprint.width);
    let y = aligned_coord(-50, unit_spec.formation.footprint.depth);
    let bound = mechcore_document::territory::resolve_1v1_physical(engine.rules(), None, None)
        .expect("default physical map must bind 1v1");
    let [blue_slot, red_slot] = &bound.slots;
    let layout_yaml = format!(
        "kind: layout\nseed: 42\nround: 1\nsides:\n  {blue_slot}:\n    team: blue\n    units:\n    - {{name: {unit_slug}, index: 0, position: {{x: {x}, y: {y}}}}}\n  {red_slot}:\n    team: red\n    units:\n    - {{name: {unit_slug}, index: 0, position: {{x: {x}, y: {y}}}}}\n"
    );

    let layout = engine
        .parse_layout(layout_yaml.as_bytes())
        .expect("parse pack-agnostic smoke layout");

    let simulate = || {
        engine
            .simulate_into(
                &layout,
                &mechcore_engine::SimulationOptions::default().with_cancel(&cancel),
                mechcore_frame::HashSink::new(),
            )
            .unwrap()
    };
    let first = simulate();
    let second = simulate();
    assert!(first.steps > 0, "smoke fight must advance at least 1 tick");
    assert_eq!(first.steps, second.steps);
    assert_eq!(first.winner, second.winner);
    assert_eq!(first.draw, second.draw);
    assert_eq!(
        serde_json::to_value(&first.output).unwrap(),
        serde_json::to_value(&second.output).unwrap(),
        "repeated serial simulations must produce identical hashes"
    );
    assert_eq!(
        serde_json::to_value(&first.teams).unwrap(),
        serde_json::to_value(&second.teams).unwrap()
    );

    let streamed = engine
        .simulate_fight(
            &layout,
            &mechcore_engine::SimulationOptions::default(),
            false,
        )
        .unwrap();
    let direct = engine
        .fight_outcome(layout.clone(), &cancel)
        .expect("fight_outcome on smoke layout");
    assert_eq!(direct.outcome, streamed.outcome);

    {
        let computed = engine
            .timeline_from_layout(&layout, None, Parallelism::Serial, &cancel)
            .expect("assemble timeline from smoke layout");
        assert!(
            computed.warnings.is_empty(),
            "smoke timeline emitted unexpected warnings: {:?}",
            computed.warnings
        );
        let timeline = &computed.timeline;
        assert_eq!(timeline.schema, mechcore_engine::timeline::SCHEMA);
        assert_eq!(
            timeline.schema_version,
            mechcore_engine::timeline::SCHEMA_VERSION
        );
        assert!(timeline.ticks > 0);
        assert!(
            timeline.units.iter().any(|u| u.kind == *unit_slug),
            "timeline missing deployed unit {unit_slug}"
        );
    }
}

#[test]
fn assets_container_and_boundary_invariants() {
    let pack = load_target_pack();
    let engine = load_target_engine();
    assert_eq!(engine.has_assets(), pack.has_assets());

    if engine.has_assets() {
        let loaded = engine
            .load_assets()
            .expect("declared pack assets must validate cleanly")
            .expect("has_assets() implies load_assets() returns Some");
        assert_eq!(
            loaded.manifest.schema_version,
            mechcore_modpack::ASSETS_SCHEMA_VERSION
        );

        let exported = engine
            .export_assets_json()
            .expect("export assets JSON")
            .expect("exported assets must be Some");
        assert!(exported.get("manifest").is_some());
        assert!(exported.get("i18n").is_some());
        assert!(
            exported.get("pack_roots").is_none(),
            "exported assets JSON must not expose host filesystem paths"
        );

        // Fail-closed path boundary: undeclared pack files and traversal paths
        // must always be refused regardless of the active pack.
        assert!(
            engine
                .read_asset_bytes(&pack.manifest.id, "pack.yaml")
                .is_err(),
            "undeclared pack.yaml must not be readable as an asset"
        );
        assert!(
            engine
                .read_asset_bytes(&pack.manifest.id, "../Cargo.toml")
                .is_err(),
            "escaping relative paths must be refused"
        );
    } else {
        assert!(engine.load_assets().expect("no assets").is_none());
        assert!(engine.export_assets_json().expect("no assets").is_none());
    }
}
