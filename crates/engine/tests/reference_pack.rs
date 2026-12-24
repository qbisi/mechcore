//! Reference-pack integration tests for `mechcore-engine` (runs by default
//! with only `packs/reference/`, no Mechabellum data required).

use std::{path::Path, sync::atomic::AtomicBool};

use mechcore_engine::{DocumentKind, ErrorKind, MechEngine, Parallelism, compute_round, identify};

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
    assert_eq!(
        engine
            .prepare_session(DocumentKind::Mcfr, Path::new("fight.mcfr"), &[], None, None)
            .err()
            .expect("mcfr playback session must be refused")
            .kind(),
        ErrorKind::Refused
    );
}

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
    assert_eq!(timeline.round, 1);
    assert!(timeline.ticks > 1);
    assert_eq!(timeline.cores[0].officers.len(), 1);
    assert!(timeline.units.iter().any(|u| u.kind == "sniper"));
    assert!(timeline.units.iter().any(|u| u.kind == "trooper"));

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
