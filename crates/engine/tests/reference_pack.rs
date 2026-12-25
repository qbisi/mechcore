//! Reference-pack integration tests for `mechcore-engine` (runs by default
//! with only `packs/reference/`, no Mechabellum data required).

use std::path::Path;
#[cfg(feature = "timeline")]
use std::sync::atomic::AtomicBool;

use mechcore_engine::{DocumentKind, ErrorKind, MechEngine, identify};
#[cfg(feature = "timeline")]
use mechcore_engine::{
    Parallelism,
    timeline::{SCHEMA_VERSION, TimelineBuilder, compute_round},
};

fn reference_engine() -> MechEngine {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    MechEngine::load_pack(dir).expect("packs/reference loads")
}

#[test]
fn reference_pack_catalog_and_document_recognition_work() {
    let engine = reference_engine();
    assert_eq!(engine.game_build(), "1.0.0");
    assert_eq!(engine.pack_info().id, "reference");
    assert_eq!(engine.default_map_id(), Some(1021));
    assert_eq!(engine.require_build(None).unwrap(), "1.0.0");
    assert_eq!(engine.require_build(Some("1.0.0")).unwrap(), "1.0.0");
    assert_eq!(
        engine.require_build(Some("0.0.0.0")).unwrap_err().kind(),
        ErrorKind::Refused
    );

    let exported = engine.export_catalog_json(None).unwrap();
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
fn reference_pack_layout_preview_simulation_and_timeline_roundtrip() {
    let engine = reference_engine();
    let cancel = AtomicBool::new(false);
    let layout_yaml = br"
kind: layout
seed: 42
round: 1
blue:
  officers: [supply_officer]
  techs:
    sniper: [long_barrel]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
    let layout = engine.parse_layout(layout_yaml).unwrap();
    let preview = engine.preview_layout(layout.clone(), &cancel).unwrap();
    assert_eq!(preview["tick"], 0);
    assert!(preview["objects"].is_array());

    let (result, recording) = engine
        .simulate_recording(&layout, None, Parallelism::Serial, &cancel)
        .unwrap();
    assert_eq!(result.game_build, "1.0.0");
    assert!(result.steps > 1);
    assert!(result.winner.is_some());

    let (timeline, warnings) = engine.timeline_from_recording(&recording).unwrap();
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(timeline.schema, mechcore_engine::timeline::SCHEMA);
    assert_eq!(timeline.schema_version, SCHEMA_VERSION);
    assert_eq!(timeline.round, 1);
    assert!(timeline.ticks > 1);
    assert_eq!(timeline.cores[0].seat, mechcore_engine::Side::Blue);
    assert_eq!(timeline.cores[1].seat, mechcore_engine::Side::Red);
    assert_eq!(timeline.cores[0].officers.len(), 1);
    assert_eq!(timeline.cores[0].officers[0].key, "supply_officer");
    assert!(timeline.units.iter().any(|u| u.kind == "sniper"));
    assert!(timeline.units.iter().any(|u| u.kind == "trooper"));

    // Verify Timeline v2 JSON structure: semantic keys, zero prose, no legacy numeric type IDs.
    let v = serde_json::to_value(&timeline).unwrap();
    assert_eq!(v["schema"], "mechcore.timeline");
    assert_eq!(v["schema_version"], 2);
    assert_eq!(v["cores"][0]["seat"], "blue");
    assert_eq!(v["cores"][1]["seat"], "red");
    assert!(v["cores"][0].get("name").is_none());
    assert_eq!(v["cores"][0]["officers"][0]["key"], "supply_officer");
    assert!(v["cores"][0]["officers"][0].get("id").is_none());
    assert!(v["cores"][0]["officers"][0].get("name").is_none());
    assert!(v["cores"][0]["officers"][0].get("effect").is_none());
    for tc in v["cores"][0]["tower_cards"]["energy"].as_array().unwrap() {
        assert!(tc["key"].is_string());
        assert!(tc.get("id").is_none());
        assert!(tc.get("name").is_none());
    }
    let sniper_roster = v["rosters"][0]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "sniper")
        .unwrap();
    assert_eq!(sniper_roster["techs"][0]["key"], "long_barrel");
    assert!(sniper_roster["techs"][0].get("id").is_none());
    let sniper_opening = v["opening"]["formations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "sniper")
        .unwrap();
    assert!(sniper_opening.get("unit_type").is_none());
    assert_eq!(sniper_opening["equipments"][0]["key"], "range_optic");
    assert!(sniper_opening["equipments"][0].get("id").is_none());
    let sniper_unit = v["units"]
        .as_array()
        .unwrap()
        .iter()
        .find(|u| u["kind"] == "sniper")
        .unwrap();
    assert!(sniper_unit.get("unit_type").is_none());
    assert!(sniper_unit.get("custom_states").is_none());
    assert_eq!(sniper_unit["skills"][0]["skill_key"], "main");
    assert!(sniper_unit["skills"][0].get("skill_id").is_none());
    assert!(sniper_unit["skills"][0].get("tech_id").is_none());
    for b in v["buildings"].as_array().unwrap() {
        assert!(b.get("building_type").is_none());
    }
    for f in v["formations"].as_array().unwrap() {
        assert!(f.get("unit_type").is_none());
    }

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
fn streaming_timeline_builder_matches_memory_and_archive_replay_byte_for_byte() {
    use mechcore_mcfr::{FrameHeader, FrameSink, IdentityDelta, Recording};

    let engine = reference_engine();
    let cancel = AtomicBool::new(false);
    let layout_yaml = br"
kind: layout
seed: 77
round: 1
blue:
  officers: [supply_officer]
  techs:
    sniper: [long_barrel]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [range_optic]}
red:
  units:
  - {name: trooper, index: 0, position: {x: 5, y: -50}}
";
    let layout = engine.parse_layout(layout_yaml).unwrap();

    // 1. Direct streaming from simulation via TimelineBuilder (zero MemoryRecording).
    let mut streamed_warnings = Vec::new();
    let streamed = mechcore_simulation::simulate_into_pipelined(
        engine.simulation_catalog(),
        &layout,
        &mechcore_engine::SimulationOptions::default().with_cancel(&cancel),
        TimelineBuilder::new(engine.catalog()).with_warnings(&mut streamed_warnings),
    )
    .unwrap();
    let streamed_timeline = streamed.output.expect("streamed timeline finished");
    assert_eq!(streamed_warnings, Vec::<String>::new());
    let streamed_json = serde_json::to_string(&streamed_timeline).unwrap();

    // 2. Replay from MemoryRecording.
    let (_, recording) = engine
        .simulate_recording(&layout, None, Parallelism::Serial, &cancel)
        .unwrap();
    let (mem_timeline, mem_warnings) = engine.timeline_from_recording(&recording).unwrap();
    assert_eq!(mem_warnings, Vec::<String>::new());
    let mem_json = serde_json::to_string(&mem_timeline).unwrap();
    assert_eq!(streamed_json, mem_json);

    // 3. Replay from on-disk .mcfr archive via McfrReader::replay_into.
    #[cfg(feature = "archive")]
    {
        let path = std::env::temp_dir().join(format!(
            "mechcore-engine-timeline-parity-{}.mcfr",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        engine
            .simulate_fight(
                &layout,
                mechcore_engine::Record::File(&path),
                &mechcore_engine::SimulationOptions::default().with_cancel(&cancel),
            )
            .unwrap();
        let reader = mechcore_mcfr::McfrReader::open_with(&path, engine.catalog()).unwrap();
        let archive_timeline = reader
            .replay_into(mechcore_engine::timeline::TimelineBuilder::new(
                engine.catalog(),
            ))
            .unwrap()
            .expect("archive replay finished");
        let _ = std::fs::remove_file(&path);
        let archive_json = serde_json::to_string(&archive_timeline).unwrap();
        assert_eq!(streamed_json, archive_json);
    }

    // 4. Streaming with eager on_identity_delta(0, ...) produces byte-identical JSON.
    let mut delta_builder = TimelineBuilder::new(engine.catalog());
    let header = FrameHeader {
        producer: recording.producer(),
        game_build: recording.game_build().to_owned(),
        pack_fingerprint: None,
        context: recording.context().unwrap(),
        layout: recording.layout().clone(),
    };
    delta_builder.on_start(&header).unwrap();
    let ids = recording.identities();
    delta_builder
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
    for tick in 0..=recording.terminal_tick() {
        let state = recording.state(tick).unwrap();
        let events = recording.events(tick).unwrap();
        assert!(
            delta_builder
                .on_tick(tick, state.as_ref(), events.as_ref())
                .unwrap()
                .is_continue()
        );
    }
    let delta_timeline = delta_builder
        .on_finish(ids, recording.settlement())
        .unwrap();
    let delta_json = serde_json::to_string(&delta_timeline).unwrap();
    assert_eq!(streamed_json, delta_json);
}

#[cfg(feature = "timeline")]
#[test]
fn timeline_builder_rejects_mismatched_terminal_formations() {
    use mechcore_mcfr::{FrameHeader, FrameSink, Recording};

    let engine = reference_engine();
    let cancel = AtomicBool::new(false);
    let layout = engine
        .parse_layout(
            br"
kind: layout
seed: 77
round: 1
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}}
red:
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
        layout: recording.layout().clone(),
    };
    let mut builder = TimelineBuilder::new(engine.catalog());
    builder.on_start(&header).unwrap();
    for tick in 0..=recording.terminal_tick() {
        let state = recording.state(tick).unwrap();
        let events = recording.events(tick).unwrap();
        assert!(
            builder
                .on_tick(tick, state.as_ref(), events.as_ref())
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
    let mut missing_ids_builder = TimelineBuilder::new(engine.catalog());
    missing_ids_builder.on_start(&header).unwrap();
    for tick in 0..=recording.terminal_tick() {
        let state = recording.state(tick).unwrap();
        let events = recording.events(tick).unwrap();
        assert!(
            missing_ids_builder
                .on_tick(tick, state.as_ref(), events.as_ref())
                .unwrap()
                .is_continue()
        );
    }
    assert!(
        missing_ids_builder
            .on_finish(
                &mechcore_mcfr::Identities::default(),
                recording.settlement()
            )
            .is_err(),
        "TimelineBuilder::on_finish must reject terminal Identities missing observed entities"
    );
}

#[test]
fn mech_engine_loads_and_exports_reference_pack_assets() {
    let ref_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let base_engine = MechEngine::load_pack(&ref_dir).expect("load reference pack");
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
        .read_asset_bytes("reference", "assets/i18n/en.json")
        .expect("read declared asset via engine");
    assert!(String::from_utf8(en_bytes).unwrap().contains("Brawler"));
    assert!(
        base_engine
            .read_asset_bytes("reference", "pack.json")
            .is_err()
    );
}

#[test]
fn mech_engine_applies_pure_asset_overlay_without_changing_fingerprint() {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    let ref_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let base_engine = MechEngine::load_pack(&ref_dir).expect("load reference pack");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let overlay_dir = std::env::temp_dir().join(format!(
        "mechcore-engine-asset-overlay-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(overlay_dir.join("assets/icons")).unwrap();
    fs::create_dir_all(overlay_dir.join("assets/i18n")).unwrap();
    fs::write(
        overlay_dir.join("pack.json"),
        r#"{"schema_version":1,"kind":"overlay","id":"reference-skin-overlay","version":"1.0.0","extends":"reference","assets_manifest":"assets/manifest.json"}"#,
    )
    .unwrap();
    fs::write(
        overlay_dir.join("assets/icons/sniper.png"),
        b"\x89PNG\r\n\x1a\n",
    )
    .unwrap();
    fs::write(
        overlay_dir.join("assets/i18n/en.json"),
        r#"{"units":{"sniper":{"name":"Rail Sniper"}}}"#,
    )
    .unwrap();
    fs::write(
        overlay_dir.join("assets/manifest.json"),
        r##"{"schema_version":1,"i18n":{"en":"i18n/en.json"},"files":{"units.sniper.portrait":"icons/sniper.png"},"visuals":{"units":{"sniper":{"skills":{"main":{"vfx":{"preset":"custom:skin/rail_beam","fallback":"builtin:beam","params":{"outer":"#22d3ee","width":2.4}}}}}}}}"##,
    )
    .unwrap();

    let overlaid_engine =
        MechEngine::load_pack_with_overlays(&ref_dir, &[&overlay_dir]).expect("load with overlay");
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
    let _ = fs::remove_dir_all(&overlay_dir);
}

#[test]
fn mech_engine_handles_in_memory_pack_assets_cleanly() {
    use std::collections::BTreeMap;

    use mechcore_engine::{ModPack, assets::LoadedAssets};

    let ref_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
    let pack = ModPack::load_dir(&ref_dir).expect("load reference ModPack");
    let manifest_json = serde_json::to_string(&pack.manifest).unwrap();
    let catalog_json = serde_json::to_string(pack.catalog.as_ref()).unwrap();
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
