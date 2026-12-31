//! Sandbox-pack integration tests for `mechcore-engine` (runs by default
//! using the in-memory `mechcore-modpack/test-support` sandbox pack, no
//! Mechabellum data required).

use std::path::Path;
use std::sync::OnceLock;
#[cfg(feature = "timeline")]
use std::sync::atomic::AtomicBool;

use mechcore_engine::{DocumentKind, ErrorKind, MechEngine, identify};
#[cfg(feature = "timeline")]
use mechcore_engine::{
    Parallelism,
    timeline::{SCHEMA_VERSION, TimelineBuilder, compute_round},
};

fn sandbox_dir() -> &'static Path {
    static DIR: OnceLock<tempfile::TempDir> = OnceLock::new();
    DIR.get_or_init(|| {
        let tmp = tempfile::tempdir().expect("tempdir");
        mechcore_modpack::testing::write_sandbox_dir(tmp.path()).expect("write sandbox dir");
        tmp
    })
    .path()
}

fn reference_engine() -> MechEngine {
    MechEngine::load_pack(sandbox_dir()).expect("sandbox pack loads")
}

#[test]
fn reference_pack_catalog_and_document_recognition_work() {
    let engine = reference_engine();
    assert_eq!(engine.game_build(), "1.0.0");
    assert_eq!(engine.pack_info().id, "reference");
    assert_eq!(engine.default_map_id(), Some(1));
    assert_eq!(engine.require_build(None).unwrap(), "1.0.0");
    assert_eq!(engine.require_build(Some("1.0.0")).unwrap(), "1.0.0");
    assert_eq!(
        engine.require_build(Some("0.0.0.0")).unwrap_err().kind(),
        ErrorKind::Refused
    );

    let exported = engine.export_catalog_json(None).unwrap();
    assert_eq!(exported["schema_version"], 2);
    assert_eq!(exported["build"], "1.0.0");
    assert!(exported["units"].is_object());

    assert_eq!(
        identify(b"kind: layout\nround: 1\n").unwrap(),
        DocumentKind::Layout
    );
    assert_eq!(
        identify(b"kind: state\nround: 1\n").unwrap(),
        DocumentKind::State
    );
    assert_eq!(
        identify(b"<!doctype html><html></html>")
            .unwrap_err()
            .kind(),
        ErrorKind::Refused
    );
    #[cfg(feature = "timeline")]
    assert_eq!(
        engine
            .prepare_session(DocumentKind::Mcfr, Path::new("fight.mcfr"), &[], None, None)
            .err()
            .expect("mcfr playback session must be refused")
            .kind(),
        ErrorKind::Refused
    );
}

#[cfg(feature = "timeline")]
#[test]
fn reference_pack_layout_simulation_and_timeline_roundtrip() {
    let engine = reference_engine();
    let cancel = AtomicBool::new(false);
    let layout_yaml = br"
kind: layout
seed: 42
round: 1
sides:
  south:
    team: blue
    modifiers: [tactical_officer]
    techs:
      sniper: [long_barrel]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
    let layout = engine.parse_layout(layout_yaml).unwrap();

    let (result, recording) = engine
        .simulate_recording(&layout, None, Parallelism::Serial, &cancel)
        .unwrap();
    assert_eq!(result.game_build, "1.0.0");
    assert!(result.steps > 1);
    assert!(result.winner.is_some());

    let read_fight = engine
        .read_outcome(&recording)
        .expect("read outcome from reference recording")
        .fight()
        .expect("extract fight from reading");
    assert!(read_fight.outcome.blue.core_damage > 0 || read_fight.outcome.red.core_damage > 0);
    let direct_fight = engine
        .fight_outcome(layout.clone(), &cancel)
        .expect("fight_outcome on reference layout");
    assert_eq!(direct_fight.outcome, read_fight.outcome);

    let computed_layout = engine
        .timeline_from_layout(&layout, None, Parallelism::Serial, &cancel)
        .unwrap();
    let timeline = &computed_layout.timeline;
    assert_eq!(computed_layout.warnings, Vec::<String>::new());
    assert_eq!(timeline.schema, mechcore_engine::timeline::SCHEMA);
    assert_eq!(timeline.schema_version, SCHEMA_VERSION);
    assert_eq!(timeline.round, 1);
    assert!(timeline.ticks > 1);
    assert_eq!(timeline.cores[0].seat, mechcore_engine::Side::Blue);
    assert_eq!(timeline.cores[1].seat, mechcore_engine::Side::Red);
    assert!(timeline.units.iter().any(|u| u.kind == "sniper"));
    assert!(timeline.units.iter().any(|u| u.kind == "trooper"));

    // Verify Timeline v3 pure S(0) JSON structure (no match/opening/roster/arsenal fields).
    let v = serde_json::to_value(timeline).unwrap();
    assert_eq!(v["schema"], "mechcore.timeline");
    assert_eq!(v["schema_version"], 3);
    assert_eq!(v["cores"][0]["seat"], "blue");
    assert_eq!(v["cores"][1]["seat"], "red");
    assert!(v.get("opening").is_none());
    assert!(v.get("rosters").is_none());
    assert!(v.get("arsenals").is_none());
    assert!(v["cores"][0].get("begin").is_none());
    assert!(v["cores"][0].get("supply").is_none());
    assert!(v["cores"][0].get("officers").is_none());
    assert!(v["cores"][0].get("tower_cards").is_none());
    assert!(v["formations"].is_array());
    assert!(v["statistics"].is_array());
    assert!(v["deployments"].is_array());
    assert!(v["score_sources"].is_array());
    let sniper_unit = v["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["kind"] == "sniper")
        .unwrap();
    assert!(sniper_unit.get("custom_states").is_none());
    assert!(sniper_unit.get("underground").is_none());
    assert!(sniper_unit.get("fly_transitions").is_none());
    assert_eq!(sniper_unit["skills"][0]["skill_key"], "main");
    assert!(sniper_unit["skills"][0].get("skill_slug").is_none());

    let session = engine
        .prepare_session(
            DocumentKind::Layout,
            Path::new("reference.yaml"),
            layout_yaml,
            None,
            None,
        )
        .unwrap();
    assert_eq!(session.specs.len(), 1);
    let computed = compute_round(&session.specs[0]).unwrap();
    assert_eq!(computed.timeline.ticks, timeline.ticks);
}

#[cfg(feature = "timeline")]
#[test]
fn streaming_timeline_builder_inline_pipelined_and_identity_delta_match_byte_for_byte() {
    use mechcore_frame::{
        AnnotatedFrameSink, AnnotatedTick, FrameHeader, IdentityDelta, TickAnnotations, TickFrame,
    };
    use mechcore_mcfr::Recording;

    let engine = reference_engine();
    let cancel = AtomicBool::new(false);
    let layout_yaml = br"
kind: layout
seed: 77
round: 1
sides:
  south:
    team: blue
    modifiers: [tactical_officer]
    techs:
      sniper: [long_barrel]
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
    let layout = engine.parse_layout(layout_yaml).unwrap();

    // 1. Direct pipelined annotated streaming via TimelineBuilder.
    let mut pipe_warnings = Vec::new();
    let pipelined = mechcore_simulation::simulate_annotated_into_pipelined(
        engine.simulation_catalog(),
        &layout,
        &mechcore_engine::SimulationOptions::default().with_cancel(&cancel),
        TimelineBuilder::new(engine.catalog(), layout.clone().normalized())
            .with_warnings(&mut pipe_warnings),
    )
    .unwrap();
    let pipe_timeline = pipelined.output.expect("pipelined timeline finished");
    assert_eq!(pipe_warnings, Vec::<String>::new());
    let pipe_json = serde_json::to_string(&pipe_timeline).unwrap();

    // 2. Inline annotated streaming matches pipelined byte-for-byte.
    let mut inline_warnings = Vec::new();
    let inline = mechcore_simulation::simulate_annotated_into(
        engine.simulation_catalog(),
        &layout,
        &mechcore_engine::SimulationOptions::default().with_cancel(&cancel),
        TimelineBuilder::new(engine.catalog(), layout.clone().normalized())
            .with_warnings(&mut inline_warnings),
    )
    .unwrap();
    let inline_timeline = inline.output.expect("inline timeline finished");
    assert_eq!(inline_warnings, Vec::<String>::new());
    assert_eq!(serde_json::to_string(&inline_timeline).unwrap(), pipe_json);

    // 3. Eager on_identity_delta(0, ...) with empty annotations produces valid identical structure
    //    compared against feeding the same frames without deltas.
    let (_, recording) = engine
        .simulate_recording(&layout, None, Parallelism::Serial, &cancel)
        .unwrap();
    let header = FrameHeader {
        producer: recording.producer(),
        game_build: recording.game_build().to_owned(),
        pack_fingerprint: None,
        context: recording.context().unwrap(),
    };
    let ids = recording.identities();
    let feed = |with_delta: bool| -> String {
        let mut builder = TimelineBuilder::new(engine.catalog(), recording.layout().clone());
        builder.on_start(&header).unwrap();
        if with_delta {
            builder
                .on_identity_delta(
                    0,
                    &IdentityDelta {
                        buildings: ids.buildings.clone(),
                        formations: ids.formations.clone(),
                        missiles: Vec::new(),
                        shields: ids.shields.clone(),
                        skills: ids.skills.clone(),
                        terrains: ids.terrains.clone(),
                        units: ids.units.clone(),
                    },
                )
                .unwrap();
        }
        let empty = TickAnnotations::default();
        for tick in 0..=recording.terminal_tick() {
            let frame = TickFrame {
                tick,
                state: recording.state(tick).unwrap().into_owned(),
                events: recording.events(tick).unwrap().into_owned(),
            };
            assert!(
                builder
                    .on_tick(AnnotatedTick {
                        frame: &frame,
                        annotations: &empty,
                    })
                    .unwrap()
                    .is_continue()
            );
        }
        serde_json::to_string(&builder.on_finish(ids, recording.settlement()).unwrap()).unwrap()
    };
    assert_eq!(feed(false), feed(true));
}

#[cfg(feature = "timeline")]
#[test]
fn timeline_builder_rejects_mismatched_terminal_formations() {
    use mechcore_frame::{
        AnnotatedFrameSink, AnnotatedTick, FrameHeader, TickAnnotations, TickFrame,
    };
    use mechcore_mcfr::Recording;

    let engine = reference_engine();
    let cancel = AtomicBool::new(false);
    let layout = engine
        .parse_layout(
            br"
kind: layout
seed: 77
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -50}}
",
        )
        .unwrap();
    let (_, recording) = engine
        .simulate_recording(&layout, None, Parallelism::Serial, &cancel)
        .unwrap();
    let header = FrameHeader {
        producer: recording.producer(),
        game_build: recording.game_build().to_owned(),
        pack_fingerprint: None,
        context: recording.context().unwrap(),
    };
    let empty = TickAnnotations::default();
    let mut builder = TimelineBuilder::new(engine.catalog(), recording.layout().clone());
    builder.on_start(&header).unwrap();
    for tick in 0..=recording.terminal_tick() {
        let frame = TickFrame {
            tick,
            state: recording.state(tick).unwrap().into_owned(),
            events: recording.events(tick).unwrap().into_owned(),
        };
        assert!(
            builder
                .on_tick(AnnotatedTick {
                    frame: &frame,
                    annotations: &empty,
                })
                .unwrap()
                .is_continue()
        );
    }
    let mut bad_settlement = recording.settlement().clone();
    bad_settlement.formations.pop();
    assert!(
        builder
            .on_finish(recording.identities(), &bad_settlement)
            .is_err(),
        "TimelineBuilder::on_finish must reject missing terminal formations"
    );

    // Also verify incomplete terminal Identities (missing observed units/formations) fails closed.
    let mut missing_ids_builder =
        TimelineBuilder::new(engine.catalog(), recording.layout().clone());
    missing_ids_builder.on_start(&header).unwrap();
    for tick in 0..=recording.terminal_tick() {
        let frame = TickFrame {
            tick,
            state: recording.state(tick).unwrap().into_owned(),
            events: recording.events(tick).unwrap().into_owned(),
        };
        assert!(
            missing_ids_builder
                .on_tick(AnnotatedTick {
                    frame: &frame,
                    annotations: &empty,
                })
                .unwrap()
                .is_continue()
        );
    }
    assert!(
        missing_ids_builder
            .on_finish(
                &mechcore_frame::Identities::default(),
                recording.settlement()
            )
            .is_err(),
        "TimelineBuilder::on_finish must reject terminal Identities missing observed entities"
    );
}

#[test]
fn mech_engine_loads_and_exports_reference_pack_assets() {
    let ref_dir = sandbox_dir();
    let base_engine = MechEngine::load_pack(ref_dir).expect("load sandbox pack");
    assert!(base_engine.has_assets());

    let loaded = base_engine
        .load_assets()
        .expect("load reference assets")
        .expect("reference pack declares assets");
    assert_eq!(loaded.manifest.schema_version, 1);
    assert_eq!(
        loaded.manifest.visuals["units"]["sniper"]["skills"]["main"]["vfx"]["preset"],
        "builtin:beam"
    );
    assert_eq!(loaded.i18n["zh"]["units"]["sniper"]["name"], "狙击手");
    assert_eq!(
        loaded.i18n["en"]["technologies"]["sniper"]["double_burst"]["name"],
        "Double Burst"
    );

    let exported = base_engine
        .export_assets_json()
        .expect("export reference assets")
        .expect("exported JSON present");
    assert_eq!(exported["manifest"]["schema_version"], 1);
    assert_eq!(
        exported["i18n"]["en"]["units"]["brawler"]["name"],
        "Brawler"
    );
    assert_eq!(
        exported["i18n"]["zh"]["units"]["brawler"]["name"],
        "重锤机甲"
    );
    assert!(
        exported.get("pack_roots").is_none(),
        "exported assets JSON must not expose host filesystem paths"
    );

    let en_bytes = base_engine
        .read_asset_bytes("reference", "assets/i18n/en.yaml")
        .expect("read declared asset via engine");
    assert!(String::from_utf8(en_bytes).unwrap().contains("Brawler"));
    assert!(
        base_engine
            .read_asset_bytes("reference", "pack.yaml")
            .is_err()
    );
}

#[test]
fn mech_engine_applies_pure_asset_overlay_without_changing_fingerprint() {
    use std::fs;

    let ref_dir = sandbox_dir();
    let base_engine = MechEngine::load_pack(ref_dir).expect("load sandbox pack");
    let tmp = tempfile::tempdir().unwrap();
    let overlay_dir = tmp.path().join("overlay");
    fs::create_dir_all(overlay_dir.join("assets/icons")).unwrap();
    fs::create_dir_all(overlay_dir.join("assets/i18n")).unwrap();
    fs::write(
        overlay_dir.join("pack.yaml"),
        "schema_version: 2\nkind: overlay\nid: reference-skin-overlay\nversion: \"1.0.0\"\nextends: reference\nassets_manifest: assets/manifest.yaml\n",
    )
    .unwrap();
    fs::write(
        overlay_dir.join("assets/icons/sniper.png"),
        b"\x89PNG\r\n\x1a\n",
    )
    .unwrap();
    fs::write(
        overlay_dir.join("assets/i18n/en.yaml"),
        "units:\n  sniper:\n    name: Rail Sniper\n",
    )
    .unwrap();
    fs::write(
        overlay_dir.join("assets/manifest.yaml"),
        "schema_version: 1\ni18n:\n  en: i18n/en.yaml\nfiles:\n  units.sniper.portrait: icons/sniper.png\nvisuals:\n  units:\n    sniper:\n      skills:\n        main:\n          vfx:\n            preset: \"custom:skin/rail_beam\"\n            fallback: \"builtin:beam\"\n            params:\n              outer: \"#22d3ee\"\n              width: 2.4\n",
    )
    .unwrap();

    let overlaid_engine =
        MechEngine::load_pack_with_overlays(ref_dir, &[&overlay_dir]).expect("load with overlay");
    assert_eq!(
        overlaid_engine.pack_info().fingerprint,
        base_engine.pack_info().fingerprint,
        "pure asset overlay must not change rule fingerprint"
    );
    let overlaid_assets = overlaid_engine
        .load_assets()
        .expect("load overlaid assets")
        .expect("overlaid assets present");
    let portrait = &overlaid_assets.manifest.files["units.sniper.portrait"];
    assert_eq!(portrait.pack_id, "reference-skin-overlay");
    assert_eq!(portrait.path, "assets/icons/sniper.png");
    assert_eq!(
        overlaid_engine
            .read_asset_bytes("reference-skin-overlay", "assets/icons/sniper.png")
            .unwrap(),
        b"\x89PNG\r\n\x1a\n"
    );
    assert_eq!(
        overlaid_assets.manifest.visuals["units"]["sniper"]["skills"]["main"]["vfx"]["preset"],
        "custom:skin/rail_beam"
    );
    assert_eq!(
        overlaid_assets.i18n["en"]["units"]["sniper"]["name"],
        "Rail Sniper"
    );
    assert_eq!(
        overlaid_assets.i18n["en"]["units"]["brawler"]["name"],
        "Brawler"
    );
    assert_eq!(
        overlaid_assets.i18n["zh"]["units"]["sniper"]["name"],
        "狙击手"
    );
}

#[test]
fn mech_engine_handles_in_memory_pack_assets_cleanly() {
    use std::collections::BTreeMap;

    use mechcore_engine::{ModPack, assets::LoadedAssets};

    let ref_dir = sandbox_dir();
    let pack = ModPack::load(ref_dir).expect("load sandbox ModPack");
    let manifest_json = serde_json::to_string(&pack.manifest).unwrap();
    let catalog_json = serde_json::to_string(pack.rules.as_ref()).unwrap();
    let inline_engine =
        MechEngine::from_pack_json(Some(&manifest_json), &catalog_json, None).expect("inline");
    assert!(!inline_engine.has_assets());
    assert!(inline_engine.load_assets().expect("inline none").is_none());
    assert!(
        inline_engine
            .export_assets_json()
            .expect("inline export none")
            .is_none()
    );

    let mut i18n_files = BTreeMap::new();
    i18n_files.insert(
        "en".to_owned(),
        r#"{"units":{"sniper":{"name":"Inline Sniper"}}}"#.to_owned(),
    );
    let inline_assets = LoadedAssets::from_json(
        "reference",
        "assets",
        r#"{"schema_version":1,"i18n":{"en":"i18n/en.json"}}"#,
        &i18n_files,
    )
    .expect("parse inline assets");
    let inline_with_assets = inline_engine.with_loaded_assets(inline_assets);
    assert!(inline_with_assets.has_assets());
    let exported_inline = inline_with_assets
        .export_assets_json()
        .expect("export inline")
        .expect("inline assets present");
    assert_eq!(
        exported_inline["i18n"]["en"]["units"]["sniper"]["name"],
        "Inline Sniper"
    );
}
