#![cfg(feature = "mechabellum-tests")]

use std::{fs, path::PathBuf, sync::atomic::AtomicBool};

use mechcore_mcfr::{EventKind, McfrReader, Recording};
#[cfg(feature = "staged-combat-tests")]
use mechcore_mcfr::{EventPayload, ObjectKind, ObjectRef, OilOrigin, TerrainOrigin, UnitOrigin};
#[cfg(all(feature = "parallel", feature = "staged-combat-tests"))]
use mechcore_simulation::Parallelism;
use mechcore_simulation::{Record, SimulationCatalog, SimulationOptions, simulate};

fn catalog() -> &'static SimulationCatalog {
    SimulationCatalog::test_mechabellum()
}

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marksman-vs-arclight.yaml")
}

fn fixture_layout() -> mechcore_document::Layout {
    mechcore_document::parse_yaml(&fs::read(fixture()).unwrap()).unwrap()
}

fn simulate_fixture(
    record: Record<'_>,
    seed: Option<i32>,
) -> Result<mechcore_simulation::SimulationResult, mechcore_simulation::Error> {
    let options = SimulationOptions::default()
        .with_seed(seed)
        .allow_generated_seed();
    simulate(catalog(), &fixture_layout(), record, &options)
}

#[test]
fn simulate_validates_layout_before_normalization_and_supports_cancel() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let mut layout = fixture_layout();
    let from_external = simulate(
        catalog(),
        &layout,
        Record::Hash,
        &SimulationOptions::default().with_seed(Some(7)),
    )
    .unwrap();
    layout.seed = Some(7);
    let from_layout = simulate(
        catalog(),
        &layout,
        Record::Hash,
        &SimulationOptions::default(),
    )
    .unwrap();
    assert_eq!(from_layout.hashes, from_external.hashes);
    assert_eq!(from_layout.seed_source, "layout");
    assert_eq!(from_external.seed_source, "external");

    let cancelled = AtomicBool::new(true);
    let err = simulate(
        catalog(),
        &layout,
        Record::Hash,
        &SimulationOptions::default().with_cancel(&cancelled),
    )
    .unwrap_err();
    assert!(err.is_cancelled());

    // Normalization drops all-zero levels. An invalid length must fail first.
    layout.blue.tower_strengthen_levels = vec![0];
    assert!(matches!(
        simulate(
            catalog(),
            &layout,
            Record::Hash,
            &SimulationOptions::default(),
        ),
        Err(error) if error.to_string().contains("tower_strengthen_levels")
    ));
}

#[test]
fn marksman_vs_arclight_runs_to_a_readable_terminal_result() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("fight.mcfr");
    let result = simulate_fixture(Record::File(&output), Some(7)).unwrap();
    assert_eq!(result.game_build, catalog().build());
    assert_eq!(result.seed, 7);
    assert_eq!(result.seed_source, "external");
    assert_eq!(result.end_reason, "natural_module_drain");
    assert_eq!(result.output.as_deref(), output.to_str());
    assert!(result.profiling.generation_duration_milliseconds > 0.0);
    assert!(result.profiling.simulation_to_real_time_rate > 0.0);
    assert!(result.winner.is_some());
    assert!(!result.draw);

    let reader = McfrReader::open(&output).unwrap();
    assert_eq!(reader.game_build(), catalog().build());
    assert_eq!(reader.hashes(), &result.hashes);
    assert_eq!(
        Some(reader.file_size_bytes()),
        result.profiling.file_size_bytes
    );
    assert_eq!(
        Some(reader.member_sizes_bytes()),
        result.profiling.member_sizes_bytes.as_ref()
    );
    assert_eq!(u64::from(reader.terminal_tick()), result.steps);
    let final_state = reader.state(reader.terminal_tick()).unwrap();
    assert_eq!(final_state.live_units.len(), 1);
    let event_kinds = (1..=reader.tick_count())
        .flat_map(|tick| reader.events(tick).unwrap().events)
        .map(|event| event.kind())
        .collect::<Vec<_>>();
    assert!(event_kinds.contains(&EventKind::ProjectileReleased));
    assert!(event_kinds.contains(&EventKind::Damage));
    assert!(event_kinds.contains(&EventKind::ProjectileRemoved));
}

/// A fight kept in memory reads as the recording written of the same fight:
/// the reader that takes either cannot tell them apart.
#[test]
fn a_fight_kept_in_memory_reads_as_its_recording() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("fight.mcfr");
    let written = simulate_fixture(Record::File(&output), Some(7)).unwrap();
    let kept = simulate_fixture(Record::Memory, Some(7)).unwrap();
    assert!(written.recording.is_none());
    assert_eq!(kept.output, None);
    assert_eq!(kept.hashes, written.hashes);
    let kept = kept.recording.unwrap();
    let reader = McfrReader::open(&output).unwrap();
    let written: &dyn Recording = &reader;
    assert_eq!(kept.producer(), written.producer());
    assert_eq!(kept.layout(), written.layout());
    assert_eq!(kept.identities(), written.identities());
    assert_eq!(kept.identities().formations.len(), 2);
    assert_eq!(kept.identities().buildings.len(), 4);
    assert_eq!(kept.identities().units.len(), 2);
    let hashed = simulate_fixture(Record::Hash, Some(7)).unwrap();
    assert_eq!(&hashed.hashes, written.hashes());
    let comparison = mechcore_simulation::compare_recording(catalog(), &reader, None).unwrap();
    assert!(comparison.equal);
    assert_eq!(comparison.identities_equal, Some(true));
    assert_eq!(kept.hashes(), written.hashes());
    assert_eq!(kept.terminal_tick(), written.terminal_tick());
    for tick in 0..=written.terminal_tick() {
        assert_eq!(kept.state(tick).unwrap(), written.state(tick).unwrap());
        assert_eq!(kept.events(tick).unwrap(), written.events(tick).unwrap());
    }
    assert_eq!(kept.events(0).unwrap().events.len(), 0);
    assert!(kept.state(written.terminal_tick() + 1).is_err());
}

#[test]
fn generated_seed_is_reported_and_replayable() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let generated = simulate_fixture(Record::Hash, None).unwrap();
    assert_eq!(generated.seed_source, "generated");
    assert_eq!(generated.output, None);
    let replayed = simulate_fixture(Record::Hash, Some(generated.seed)).unwrap();
    assert_eq!(generated.hashes, replayed.hashes);
}

#[test]
fn layout_seed_is_used_and_external_seed_overrides_it() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let mut layout = fixture_layout();
    layout.seed = Some(-17);

    let from_layout = simulate(
        catalog(),
        &layout,
        Record::Hash,
        &SimulationOptions::default(),
    )
    .unwrap();
    assert_eq!(from_layout.seed, -17);
    assert_eq!(from_layout.seed_source, "layout");

    let overridden = simulate(
        catalog(),
        &layout,
        Record::Hash,
        &SimulationOptions::default().with_seed(Some(23)),
    )
    .unwrap();
    assert_eq!(overridden.seed, 23);
    assert_eq!(overridden.seed_source, "external");
}

#[test]
fn the_zero_seed_sentinel_is_refused_from_either_source() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let mut layout = fixture_layout();
    layout.seed = Some(0);
    assert!(
        simulate(
            catalog(),
            &layout,
            Record::Hash,
            &SimulationOptions::default()
        )
        .unwrap_err()
        .to_string()
        .contains("native system-random request")
    );

    assert!(
        simulate_fixture(Record::Hash, Some(0))
            .unwrap_err()
            .to_string()
            .contains("system-random request")
    );
}

#[cfg(feature = "staged-combat-tests")]
fn memory(layout: &str) -> mechcore_mcfr::MemoryRecording {
    let parsed = mechcore_document::parse_yaml(layout.as_bytes()).unwrap();
    simulate(
        catalog(),
        &parsed,
        Record::Memory,
        &SimulationOptions::default().with_seed(Some(4242)),
    )
    .unwrap()
    .recording
    .unwrap()
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn immediate_production_follows_every_deployed_id() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let fight = memory(
        r"kind: layout
round: 1
blue:
  techs: {abyss: [dark_companion]}
  units:
  - {name: abyss, index: 7, position: {x: 5, y: -145}}
red:
  units:
  - {name: rhino, index: 2, position: {x: 5, y: -55}}
  - {name: marksman, index: 8, position: {x: 0, y: -150}}
",
    );
    let identities = fight.identities();
    assert_eq!(identities.formations.len(), 3);
    assert_eq!(identities.formations[0].placement_index, 7);
    let first = fight.state(1).unwrap();
    assert_eq!(first.formations.len(), 3);
    let first_events = fight.events(1).unwrap();
    let created = first_events
        .events
        .iter()
        .find(|e| e.kind() == EventKind::UnitCreated)
        .unwrap();
    let id = created.subject.unwrap().id;
    assert_eq!(id, 4);
    assert_eq!(created.source, Some(ObjectRef::new(ObjectKind::Unit, 1)));
    assert_eq!(
        first
            .live_units
            .iter()
            .find(|u| u.unit_id == id)
            .unwrap()
            .formation_id,
        None
    );
    assert!(matches!(
        identities.units[3].origin,
        UnitOrigin::Produced {
            parent_unit_id: 1,
            cause: mechcore_mcfr::ProductionCause::Production
        }
    ));
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn intercepted_acid_keeps_the_skill_as_periodic_damage_source() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let fight = memory(
        r"kind: layout
round: 1
blue:
  units:
  - {name: melting_point, index: 0, position: {x: 0, y: -30}}
  battle_skills:
  - {name: acid_blast, positions: [{x: 0, y: 30}, {x: 92, y: 135}]}
red:
  units:
  - {name: fang, index: 0, position: {x: -5, y: -20}}
  contraptions:
  - {name: shield, index: 3, position: {x: 0, y: -80}}
",
    );
    let skill = ObjectRef::new(ObjectKind::BattleSkill, 1);
    let first = fight.identities().skills[0].trigger_tick.unwrap();
    let events_batch = fight.events(first).unwrap();
    let events = &events_batch.events;
    assert!(events.iter().any(|e| e.subject == Some(skill)
        && matches!(
            e.payload,
            EventPayload::BattleSkillResolved {
                sub_index: 0,
                interrupted_by: Some(ObjectRef {
                    kind: ObjectKind::Shield,
                    ..
                }),
                ..
            }
        )));
    let target = events
        .iter()
        .find(|e| e.source == Some(skill) && e.kind() == EventKind::BuffApplied)
        .unwrap()
        .target
        .unwrap();
    let first_state = fight.state(first).unwrap();
    assert_eq!(first_state.terrains.as_slice(), []);
    assert!(
        first_state
            .live_units
            .iter()
            .find(|u| u.unit_id == target.id)
            .unwrap()
            .buffs
            .iter()
            .any(|b| b.source.is_none())
    );
    assert!(
        (first + 1..=fight.terminal_tick())
            .take_while(|&tick| fight.state(tick).unwrap().terrains.is_empty())
            .any(|tick| fight
                .events(tick)
                .unwrap()
                .events
                .iter()
                .any(|e| e.target == Some(target)
                    && e.kind() == EventKind::Damage
                    && e.source == Some(skill)))
    );
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn an_ignited_oil_keeps_its_original_side_and_the_direct_igniter() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let fight = memory(
        r"kind: layout
round: 3
blue:
  units:
  - {name: marksman, index: 3, position: {x: -20, y: -150}}
  - {name: marksman, index: 5, position: {x: 20, y: -150}}
  battle_skills:
  - {name: sticky_oil_bomb, standing: {control_points: [{x: -50, y: -40}, {x: 55, y: -40}], grid_rows: {0: [], 1: [], 2: [], 4: [], 5: [], 6: []}}}
red:
  units:
  - {name: sledgehammer, index: 1, position: {x: 5, y: -60}}
  - {name: crawler, index: 6, position: {x: 5, y: -110}}
  battle_skills:
  - {name: incendiary_bomb, positions: [{x: -60, y: 160}, {x: -60, y: 20}]}
",
    );
    let identities = fight.identities();
    let ignited = identities
        .terrains
        .iter()
        .filter(|tile| {
            matches!(
                tile.origin,
                TerrainOrigin::IgnitedOil {
                    ignited_by: ObjectRef {
                        kind: ObjectKind::Terrain,
                        ..
                    },
                    oil_origin: OilOrigin::StandingOil {
                        team_id: 0,
                        layout_ordinal: 0,
                        ..
                    }
                }
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(ignited.len(), 6);
    assert!(ignited.iter().all(|tile| tile.team_id == Some(1)));
    assert_eq!(identities.skills[0].positions[0].x, 60 << 32);
    assert_eq!(identities.skills[0].positions[0].z, -160 << 32);
}

/// The streaming path keeps bounded evidence; the disk path sees only
/// canonical snapshots, events, and identities. Both must tell the same story.
fn stream_and_read(layout: &str) -> mechcore_simulation::Observation {
    let directory = tempfile::tempdir().unwrap();
    let output = directory.path().join("dual.mcfr");
    let parsed = mechcore_document::parse_yaml(layout.as_bytes()).unwrap();
    simulate(
        catalog(),
        &parsed,
        Record::File(&output),
        &SimulationOptions::default().with_seed(Some(4242)),
    )
    .unwrap();
    let recording = McfrReader::open(&output).unwrap();
    let plan = mechcore_simulation::ObservationPlan::parse(
        None,
        Some(serde_json::json!({
            "changes": {"from": "events", "where": {"type": "unit_team_changed"},
                "select": ["tick", "object", "source", "side", "formation"]},
            "outcome": "outcome"
        })),
    )
    .unwrap();
    let observation = plan
        .run(
            catalog(),
            recording.layout(),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    let streaming = observation.evidence.as_ref().unwrap();
    assert_eq!(&streaming.identities, recording.identities());
    assert_eq!(streaming.first, recording.state(0).unwrap());
    assert_eq!(
        streaming.last,
        recording.state(recording.terminal_tick()).unwrap()
    );
    assert_eq!(&streaming.settlement, recording.settlement());
    let mut expanded = mechcore_mcfr::ExpandedEvidence::default();
    let mut shields = std::collections::BTreeMap::new();
    for tick in 0..=recording.terminal_tick() {
        let state = recording.state(tick).unwrap();
        let events = recording.events(tick).unwrap();
        expanded.record_tick(tick, &state, &events.events, recording.identities());
        for shield in state.shields {
            shields.entry(shield.shield_id).or_insert(shield);
        }
    }
    assert_eq!(streaming.shields, shields);
    assert_eq!(streaming.expanded, expanded);
    observation
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn simultaneous_missiles_use_projectile_ids_even_when_deployment_order_is_reversed() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let observation = stream_and_read(
        r"kind: layout
round: 1
blue:
  units:
  - {name: crawler, index: 3, position: {x: -95, y: -20}}
  - {name: crawler, index: 5, position: {x: 105, y: -20}}
red:
  units:
  - {name: rhino, index: 0, position: {x: 5, y: -295}}
  contraptions:
  - {name: missile, index: 2, position: {x: -100, y: -40}}
  - {name: missile, index: 9, position: {x: 100, y: -40}}
",
    );
    let evidence = observation.evidence.unwrap();
    let missiles = &evidence.identities.missiles;
    assert_eq!(missiles.len(), 2);
    assert_eq!(
        (missiles[0].contraption_index, missiles[1].contraption_index),
        (9, 2)
    );
    assert_eq!(evidence.expanded.missiles.len(), 2);
    for (projectile, identity) in evidence.expanded.missiles.iter().zip(missiles) {
        assert_eq!(projectile.projectile_id, identity.projectile_id);
        assert_eq!(projectile.triggered_tick, 1);
        assert!(projectile.resolved_tick.is_some());
        assert!(projectile.kills > 0);
    }
}

#[test]
fn capture_drops_the_formation_without_creating_a_recorder_formation() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let observation = stream_and_read(
        r"kind: layout
round: 1
blue:
  units:
  - {name: hacker, index: 0, position: {x: -5, y: -105}}
red:
  units:
  - {name: crawler, index: 0, position: {x: 5, y: -100}}
",
    );
    let changes = observation.values["changes"].as_array().unwrap();
    let evidence = observation.evidence.unwrap();
    assert_ne!(changes.as_slice(), [] as [serde_json::Value; 0]);
    assert!(
        changes
            .iter()
            .all(|row| row["formation"].is_null() && row["source"].is_null())
    );
    assert_eq!(evidence.identities.formations.len(), 2);
    assert_eq!(
        evidence
            .expanded
            .unit_team_changes
            .values()
            .map(Vec::len)
            .sum::<usize>(),
        changes.len()
    );
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn wall_slots_and_skill_effect_geometry_are_independent_of_runtime_order_and_scatter() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let fight = memory(
        r"kind: layout
round: 1
blue:
  units:
  - {name: marksman, index: 3, position: {x: 0, y: -200}}
  constructions:
  - {name: defensive_wall, index: 2, position: {x: -140, y: -55}}
  battle_skills:
  - {name: rhino_assault, positions: [{x: 100, y: -170}]}
red:
  units:
  - {name: marksman, index: 6, position: {x: 0, y: -200}}
  constructions:
  - {name: defensive_wall, index: 4, position: {x: -140, y: -55}}
  battle_skills:
  - {name: shield_airdrop, positions: [{x: 0, y: -100}]}
",
    );
    let identities = fight.identities();
    let slots = identities
        .buildings
        .iter()
        .filter(|b| b.members.len() == 5)
        .map(|b| b.members.as_slice())
        .collect::<Vec<_>>();
    assert_eq!(slots, [[5, 6, 4, 7, 3], [12, 13, 11, 14, 10]]);
    for (skill, (height, range)) in identities.skills.iter().zip([(0, 20_i64), (70, 70)]) {
        let events_batch = fight.events(skill.trigger_tick.unwrap()).unwrap();
        let event = events_batch
            .events
            .iter()
            .find(|e| e.subject == Some(ObjectRef::new(ObjectKind::BattleSkill, skill.skill_id)))
            .unwrap();
        let EventPayload::BattleSkillResolved {
            position, radius, ..
        } = event.payload
        else {
            panic!("missing resolution")
        };
        assert_eq!(position.y, i64::from(height) << 32);
        assert_eq!(radius, range << 32);
    }
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn a_summon_killed_by_its_landing_has_no_live_row_but_keeps_its_original_health() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let observation = stream_and_read(
        r"kind: layout
round: 3
blue:
  units:
  - {name: fortress, index: 0, level: 5, position: {x: 0, y: -60}}
  battle_skills:
  - {name: vulcans_descent, positions: [{x: 0, y: 60}]}
red:
  units:
  - {name: fortress, index: 0, level: 5, position: {x: 0, y: -60}}
",
    );
    let evidence = observation.evidence.unwrap();
    let summon = evidence
        .identities
        .units
        .iter()
        .find(|unit| matches!(unit.origin, UnitOrigin::Summon { .. }))
        .unwrap();
    assert!(summon.initial_max_life.is_some_and(|hp| hp > 0));
    assert!(!evidence.expanded.units_seen_live.contains(&summon.unit_id));
    assert!(evidence.expanded.unit_deaths.contains_key(&summon.unit_id));
    assert_eq!(
        evidence
            .identities
            .units
            .iter()
            .filter(|unit| unit.initial_max_life.is_some())
            .count(),
        1
    );
}

#[cfg(feature = "staged-combat-tests")]
#[test]
fn a_slot_permutation_fails_comparison_even_if_the_timeline_hash_matches() {
    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );
    let layout = br"kind: layout
round: 1
blue:
  units:
  - {name: crawler, index: 3, position: {x: -95, y: -20}}
red:
  units:
  - {name: rhino, index: 0, position: {x: 5, y: -295}}
  contraptions:
  - {name: missile, index: 9, position: {x: 100, y: -40}}
";
    let directory = tempfile::tempdir().unwrap();
    let original = directory.path().join("original.mcfr");
    let permuted = directory.path().join("permuted.mcfr");
    let parsed = mechcore_document::parse_yaml(layout).unwrap();
    simulate(
        catalog(),
        &parsed,
        Record::File(&original),
        &SimulationOptions::default().with_seed(Some(4242)),
    )
    .unwrap();
    let source = McfrReader::open(&original).unwrap();
    let mut writer = mechcore_mcfr::McfrWriter::create(
        &permuted,
        source.producer(),
        source.game_build(),
        source.context(),
        source.layout(),
    )
    .unwrap();
    for tick in 0..=source.terminal_tick() {
        writer
            .append_tick(source.state(tick).unwrap(), &source.events(tick).unwrap())
            .unwrap();
    }
    let mut identities = source.identities().clone();
    identities.formations[0].members.swap(0, 1);
    let hashes = writer.finish(source.settlement(), &identities).unwrap();
    assert_eq!(&hashes, source.hashes());
    let result = mechcore_simulation::compare_recording(
        catalog(),
        &McfrReader::open(&permuted).unwrap(),
        None,
    )
    .unwrap();
    assert_eq!(result.first_divergence, None);
    assert_eq!(result.identities_equal, Some(false));
    assert!(!result.equal);
}

#[cfg(all(feature = "parallel", feature = "staged-combat-tests"))]
#[test]
fn prepared_search_parallel_matches_serial_when_turned_unit_regains_life_priority() {
    use std::sync::{Arc, atomic::AtomicUsize};
    struct PrefixHashSink {
        max_tick: u32,
        writer: Option<mechcore_mcfr::McfrWriter>,
        hashes: Vec<String>,
    }
    impl mechcore_mcfr::FrameSink for &mut PrefixHashSink {
        type Output = ();
        fn on_start(&mut self, header: &mechcore_mcfr::FrameHeader) -> mechcore_mcfr::Result<()> {
            self.writer = Some(mechcore_mcfr::McfrWriter::hash_only(&header.context)?);
            Ok(())
        }
        fn on_tick(
            &mut self,
            tick: u32,
            state: &mechcore_mcfr::WorldSnapshot,
            events: &mechcore_mcfr::TransitionEvents,
        ) -> mechcore_mcfr::Result<std::ops::ControlFlow<()>> {
            let hash = self
                .writer
                .as_mut()
                .unwrap()
                .append_tick(state.clone(), events)?
                .tick_hash;
            self.hashes.push(hash);
            Ok(if tick >= self.max_tick {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            })
        }
        fn on_finish(
            self,
            _identities: &mechcore_mcfr::Identities,
            _settlement: &mechcore_mcfr::Settlement,
        ) -> mechcore_mcfr::Result<()> {
            Ok(())
        }
        fn on_abort(self, _reason: mechcore_mcfr::AbortReason) {}
    }

    let _scope = mechcore_document::CompiledCatalog::enter_scope(
        mechcore_document::CompiledCatalog::test_mechabellum(),
    );

    // An EMP'd Steel Ball with Fortified Target Lock is prepared at tick 61
    // start while life_priority is disabled, then turned by Hackers in
    // update_translations (clearing EMP and re-enabling life_priority) on the
    // same tick that 72 Red Crawlers lose their lock and cross the parallel
    // prepared-search threshold (48). Parallel precomputation must not cache
    // its life_priority search before Team 0 updates (moving the Rhino into
    // 45m range).
    let layout = br"kind: layout
map_id: 1021
seed: 8
round: 1
blue:
  techs:
    steel_ball: [fortified_target_lock]
    rhino: [mechanical_rage]
  units:
  - {name: steel_ball, index: 0, level: 1, position: {x: 5, y: -20}, source: joined}
  - {name: steel_ball, index: 1, level: 2, position: {x: -45, y: -30}, source: joined}
  - {name: steel_ball, index: 2, level: 2, position: {x: 55, y: -30}, source: joined}
  - {name: fang, index: 3, position: {x: -45, y: -70}, source: joined}
  - {name: rhino, index: 4, level: 3, position: {x: -5, y: -135}, source: joined}
  - {name: marksman, index: 5, level: 1, position: {x: 260, y: -20}, source: joined}
red:
  techs:
    arclight: [electromagnetic_shot]
  units:
  - {name: arclight, index: 0, position: {x: 0, y: -90}, source: joined}
  - {name: hacker, index: 1, position: {x: -25, y: -65}, source: joined}
  - {name: hacker, index: 2, position: {x: 25, y: -65}, source: joined}
  - {name: crawler, index: 3, position: {x: 5, y: -20}, source: joined}
  - {name: crawler, index: 4, position: {x: -255, y: -220}, source: joined}
  - {name: crawler, index: 5, position: {x: -205, y: -220}, source: joined}
  - {name: crawler, index: 6, position: {x: -255, y: -190}, source: joined}
  - {name: arclight, index: 7, level: 2, position: {x: -260, y: -80}, source: joined}
";
    let parsed = mechcore_document::parse_yaml(layout).unwrap();
    // Run through tick 100 (well past the tick-61 turn and re-acquisition window)
    // and stop early via cooperative sink ControlFlow::Break to keep test time bounded.
    let run_prefix = |parallelism: Parallelism| {
        let mut sink = PrefixHashSink {
            max_tick: 100,
            writer: None,
            hashes: Vec::new(),
        };
        let _ = mechcore_simulation::simulate_into(
            catalog(),
            &parsed,
            &SimulationOptions::default().with_parallelism(parallelism),
            &mut sink,
        );
        sink.hashes
    };
    let serial = run_prefix(Parallelism::Serial);
    let parallel = run_prefix(Parallelism::Adaptive {
        active_jobs: Arc::new(AtomicUsize::new(1)),
        max_threads: 4,
    });
    assert_eq!(serial.len(), 101);
    assert_eq!(parallel, serial);
}
