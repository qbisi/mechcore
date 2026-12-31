use std::borrow::Cow;
use std::ops::ControlFlow;
use std::sync::{OnceLock, atomic::AtomicBool};

use mechcore_frame::{
    BuffRemovedReason, BuildingKind, EventKind, EventPayload, ExpandedEvidence, FormationState,
    FrameHeader, FrameSink, Identities, ObjectKind, ObjectRef, OilOrigin, ProductionCause,
    Settlement, TerrainOrigin, TickFrame, TransitionEvents, UnitOrigin, WorldSnapshot,
    validate_settlement_formations, validate_tick_frame,
};
use mechcore_modpack::{
    pack_rules::{StructureSpec, TacticSpec, TechSpec},
    skills::SkillDelivery,
    testing::sandbox_builder,
};
use mechcore_simulation::{
    SimulationCatalog, SimulationOptions, StreamSimulationResult, simulate_into_pipelined,
};

/// In-memory neutral sandbox catalog augmented with one sentry turret, one
/// immediate-production tech, one control-beam unit, and standing oil/fire/drop
/// tactics so every boundary integration test runs Zero-Pack.
fn catalog() -> &'static SimulationCatalog {
    static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let pack = sandbox_builder()
            .with_rules_mut(|rules| {
                let turret: StructureSpec = mechcore_modpack::testing::decode_rule(
                    r#"{
                        "kind": "fortification",
                        "footprint": {"width": 20, "depth": 20},
                        "segment_offsets": [0],
                        "recovers": 100,
                        "max_life": 5500,
                        "rotate_speed": 120,
                        "exp": 60,
                        "collider_priority": 9,
                        "radius": 12,
                        "affected_by_tower_buff": true,
                        "enable_search_target": true,
                        "main_weapon": {
                            "mounts": {"layout": "standalone", "indices": [0], "per_skill": 1},
                            "targets": "ground",
                            "range": 115,
                            "attack_half_angle": 20,
                            "timing": {"interval": 0.3, "interval_offset": 0.1},
                            "delivery": {"type": "projectile", "speed": 400},
                            "splash_radius": 10,
                            "damage": 82
                        },
                        "behaviors": [{
                            "initial": "ready",
                            "states": {"ready": {"on_enter": [{"kind": "set_counter", "value": 10}]}, "reloading": {}},
                            "transitions": [
                                {"from": "ready", "on": "on_slot_blow_committed", "guard": {"kind": "slot_is", "slot": "main"}, "actions": [{"kind": "add_counter", "by": -1}], "to": "ready"},
                                {"from": "ready", "on": "on_slot_pre_update", "guard": {"kind": "all", "guards": [{"kind": "slot_is", "slot": "main"}, {"kind": "counter", "op": "le", "value": 0}]}, "actions": [{"kind": "set_counter_steps", "duration": 2.5}, {"kind": "begin_slot_reload", "slot": "main"}], "to": "reloading"},
                                {"from": "reloading", "on": "on_slot_pre_update", "guard": {"kind": "all", "guards": [{"kind": "slot_is", "slot": "main"}, {"kind": "counter", "op": "le", "value": 1}]}, "actions": [{"kind": "finish_slot_reload", "slot": "main"}], "to": "ready"},
                                {"from": "reloading", "on": "on_slot_pre_update", "guard": {"kind": "slot_is", "slot": "main"}, "actions": [{"kind": "add_counter", "by": -1}], "to": "reloading"}
                            ]
                        }]
                    }"#,
                )
                .unwrap();
                rules.structures.insert("sentry_turret".to_owned(), turret);

                let escort: TechSpec = mechcore_modpack::testing::decode_rule(
                    r#"{"supply":200,"effects":[{"type":"production","trigger":"periodic","spec":{"unit":"brawler","level":"parent","max_batch":1,"max_alive":100,"per_time":1,"appear":"immediate","interval":1000000,"produce_time":0.3,"frame":"parent","offsets":[{"x":0,"z":15}]}}]}"#,
                )
                .unwrap();
                rules
                    .units
                    .get_mut("guardian")
                    .unwrap()
                    .technologies
                    .insert("escort_spawn".to_owned(), escort);

                let mut beam = rules.units.get("sniper").unwrap().clone();
                beam.max_life = 4000;
                let main = beam
                    .skill_slots
                    .get_mut("main")
                    .unwrap()
                    .skill
                    .as_mut()
                    .unwrap();
                main.targets.air = false;
                main.range = 110.0;
                main.quick_switch_target = false;
                main.timing.interval = 0.3;
                main.timing.interval_offset = 0.0;
                main.timing.prepare = 0.3;
                main.timing.attack_point = 0.2;
                main.timing.cooling = 0.1;
                main.delivery = SkillDelivery::ControlBeam {
                    keeps_buffs: Vec::new(),
                };
                main.damage_multipliers = vec![0.001, 0.001, 0.001, 1.0];
                rules.units.insert("beam_controller".to_owned(), beam);

                for (slug, json) in [
                    (
                        "brawler_drop",
                        r#"{"cooldown":{"initial":0,"spent":3},"card":{"supply":50},"deployment":{"positions":1,"shape":{"type":"circle","radius":20},"map_rule":"contained","tower_exclusion_radius":20},"effect":{"category":"support","unit":"brawler","max_count":1,"per_time":1,"appear":"airdrop","start_time":1.3}}"#,
                    ),
                    (
                        "oil_line",
                        r#"{"cooldown":{"initial":0,"spent":3},"deployment":{"positions":2,"shape":{"type":"line","width":30,"length":105},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":7,"rounds":2,"start_time":3,"move_speed":650,"move_time":4.5,"interval":0.2,"fire_life_time":35,"buff":{"slug":"oil_line_slow","duration":1,"move_speed_rate":-0.55}}}"#,
                    ),
                    (
                        "fire_line",
                        r#"{"cooldown":{"initial":0,"spent":3},"card":{"supply":100},"deployment":{"positions":2,"shape":{"type":"line","width":40,"length":140},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"fire","count":7,"start_time":3,"move_speed":650,"move_time":4.5,"interval":0.2,"life_time":35}}"#,
                    ),
                ] {
                    let power: TacticSpec = mechcore_modpack::testing::decode_rule(json).unwrap();
                    rules.tactics.insert(slug.to_owned(), power);
                }
            })
            .build();
        SimulationCatalog::from_pack(&pack).expect("compile extended sandbox catalog")
    })
}

const DUEL_LAYOUT: &str = "\
kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -50}}
  north:
    team: red
    units:
    - {name: brawler, index: 0, position: {x: 5, y: -55}}
";

fn parse_layout(yaml: &str) -> mechcore_document::Layout {
    mechcore_document::parse_layout_yaml_with(&catalog().rules, yaml.as_bytes()).unwrap()
}

struct RecordedFight {
    identities: Identities,
    settlement: Settlement,
    ticks: Vec<TickFrame>,
}

impl RecordedFight {
    fn terminal_tick(&self) -> u32 {
        u32::try_from(self.ticks.len().saturating_sub(1)).unwrap_or(0)
    }

    fn state(&self, tick: u32) -> mechcore_frame::Result<Cow<'_, WorldSnapshot>> {
        self.ticks
            .get(usize::try_from(tick).unwrap_or(usize::MAX))
            .map(|f| Cow::Borrowed(&f.state))
            .ok_or_else(|| mechcore_frame::Error::invalid("tick out of range"))
    }

    fn events(&self, tick: u32) -> mechcore_frame::Result<Cow<'_, TransitionEvents>> {
        self.ticks
            .get(usize::try_from(tick).unwrap_or(usize::MAX))
            .map(|f| Cow::Borrowed(&f.events))
            .ok_or_else(|| mechcore_frame::Error::invalid("tick out of range"))
    }

    fn identities(&self) -> &Identities {
        &self.identities
    }

    fn settlement(&self) -> &Settlement {
        &self.settlement
    }
}

struct MemoryFrameSink {
    ticks: Vec<TickFrame>,
}

impl FrameSink for MemoryFrameSink {
    type Output = RecordedFight;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        header.validate()
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        let expected = u32::try_from(self.ticks.len()).unwrap_or(u32::MAX);
        validate_tick_frame(frame, expected)?;
        self.ticks.push(frame.clone());
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<RecordedFight> {
        let last = self
            .ticks
            .last()
            .ok_or_else(|| mechcore_frame::Error::invalid("empty fight"))?;
        validate_settlement_formations(&last.state.formations, settlement)?;
        Ok(RecordedFight {
            identities: identities.clone(),
            settlement: settlement.clone(),
            ticks: self.ticks,
        })
    }
}

struct DigestSink {
    expected: u32,
    last_formations: Vec<FormationState>,
    hasher: blake3::Hasher,
}

impl FrameSink for DigestSink {
    type Output = [u8; 32];

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        header.validate()
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        validate_tick_frame(frame, self.expected)?;
        self.expected = self.expected.saturating_add(1);
        self.last_formations.clone_from(&frame.state.formations);
        self.hasher.update(&frame.tick.to_le_bytes());
        self.hasher
            .update(&serde_json::to_vec(&frame.state).unwrap());
        self.hasher
            .update(&serde_json::to_vec(&frame.events).unwrap());
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        mut self,
        _identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<[u8; 32]> {
        validate_settlement_formations(&self.last_formations, settlement)?;
        self.hasher.update(&serde_json::to_vec(settlement).unwrap());
        Ok(*self.hasher.finalize().as_bytes())
    }
}

fn simulate_hash(
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
) -> Result<StreamSimulationResult<[u8; 32]>, mechcore_simulation::Error> {
    simulate_into_pipelined(
        catalog(),
        layout,
        options,
        DigestSink {
            expected: 0,
            last_formations: Vec::new(),
            hasher: blake3::Hasher::new(),
        },
    )
}

fn simulate_duel(
    seed: Option<i32>,
) -> Result<StreamSimulationResult<[u8; 32]>, mechcore_simulation::Error> {
    let options = SimulationOptions::default()
        .with_seed(seed)
        .allow_generated_seed();
    simulate_hash(&parse_layout(DUEL_LAYOUT), &options)
}

fn memory(layout: &str) -> RecordedFight {
    simulate_into_pipelined(
        catalog(),
        &parse_layout(layout),
        &SimulationOptions::default().with_seed(Some(4242)),
        MemoryFrameSink { ticks: Vec::new() },
    )
    .unwrap()
    .output
    .unwrap()
}

/// The streaming observer keeps bounded evidence; full frame recording sees only
/// canonical snapshots, events, and identities. Both must tell the same story.
fn stream_and_read(layout: &str) -> mechcore_simulation::Observation {
    let mut parsed = parse_layout(layout);
    parsed.seed = Some(4242);
    let recording = memory(layout);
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
        .run(catalog(), &parsed, &AtomicBool::new(false))
        .unwrap();
    let streaming = observation.evidence.as_ref().unwrap();
    assert_eq!(&streaming.identities, recording.identities());
    assert_eq!(streaming.first, *recording.state(0).unwrap());
    assert_eq!(
        streaming.last,
        *recording.state(recording.terminal_tick()).unwrap()
    );
    assert_eq!(&streaming.settlement, recording.settlement());
    let mut expanded = ExpandedEvidence::default();
    let mut shields = std::collections::BTreeMap::new();
    for tick in 0..=recording.terminal_tick() {
        let state = recording.state(tick).unwrap();
        let events = recording.events(tick).unwrap();
        expanded.record_tick(tick, &state, &events.events, recording.identities());
        for shield in &state.shields {
            shields
                .entry(shield.shield_id)
                .or_insert_with(|| shield.clone());
        }
    }
    assert_eq!(streaming.shields, shields);
    assert_eq!(streaming.expanded, expanded);
    observation
}

#[test]
fn simulate_validates_layout_before_normalization_and_supports_cancel() {
    let mut layout = parse_layout(DUEL_LAYOUT);
    let from_external =
        simulate_hash(&layout, &SimulationOptions::default().with_seed(Some(7))).unwrap();
    layout.seed = Some(7);
    let from_layout = simulate_hash(&layout, &SimulationOptions::default()).unwrap();
    assert_eq!(from_layout.output, from_external.output);
    assert_eq!(from_layout.seed_source, "layout");
    assert_eq!(from_external.seed_source, "external");

    let cancelled = AtomicBool::new(true);
    let err = simulate_hash(
        &layout,
        &SimulationOptions::default().with_cancel(&cancelled),
    )
    .unwrap_err();
    assert!(err.is_cancelled());

    // Normalization drops zero levels. An unknown structure instance must fail first.
    layout.structure_levels.insert("bogus_tower".into(), 0);
    assert!(matches!(
        simulate_hash(&layout, &SimulationOptions::default()),
        Err(error) if error.to_string().contains("bogus_tower")
    ));
}

#[test]
fn generated_seed_is_reported_and_replayable() {
    let generated = simulate_duel(None).unwrap();
    assert_eq!(generated.seed_source, "generated");
    let replayed = simulate_duel(Some(generated.seed)).unwrap();
    assert_eq!(generated.output, replayed.output);
}

#[test]
fn layout_seed_is_used_and_external_seed_overrides_it() {
    let mut layout = parse_layout(DUEL_LAYOUT);
    layout.seed = Some(-17);
    let from_layout = simulate_hash(&layout, &SimulationOptions::default()).unwrap();
    assert_eq!((from_layout.seed, from_layout.seed_source), (-17, "layout"));

    let overridden =
        simulate_hash(&layout, &SimulationOptions::default().with_seed(Some(23))).unwrap();
    assert_eq!((overridden.seed, overridden.seed_source), (23, "external"));
}

#[test]
fn the_zero_seed_sentinel_is_refused_from_either_source() {
    let mut layout = parse_layout(DUEL_LAYOUT);
    layout.seed = Some(0);
    assert!(
        simulate_hash(&layout, &SimulationOptions::default())
            .unwrap_err()
            .to_string()
            .contains("native system-random request")
    );
    assert!(
        simulate_duel(Some(0))
            .unwrap_err()
            .to_string()
            .contains("system-random request")
    );
}

#[test]
fn immediate_production_follows_every_deployed_id() {
    let fight = memory(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    techs: {guardian: [escort_spawn]}
    units:
    - {name: guardian, index: 7, position: {x: 0, y: -150}}
  north:
    team: red
    units:
    - {name: brawler, index: 2, position: {x: 5, y: -55}}
    - {name: sniper, index: 8, position: {x: 0, y: -150}}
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
            cause: ProductionCause::Production
        }
    ));
}

#[test]
fn an_ignited_oil_keeps_its_original_side_and_the_direct_igniter() {
    let fight = memory(
        r"kind: layout
round: 3
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 3, position: {x: -20, y: -150}}
    - {name: sniper, index: 5, position: {x: 20, y: -150}}
    tactics:
    - {name: oil_line, standing: {control_points: [{x: -50, y: -40}, {x: 55, y: -40}], grid_rows: {0: [], 1: [], 2: [], 4: [], 5: [], 6: []}}}
  north:
    team: red
    units:
    - {name: tank, index: 1, position: {x: 5, y: -60}}
    - {name: trooper, index: 6, position: {x: 5, y: -110}}
    tactics:
    - {name: fire_line, positions: [{x: -60, y: 160}, {x: -60, y: 20}]}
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

#[test]
fn simultaneous_missiles_use_projectile_ids_even_when_deployment_order_is_reversed() {
    let observation = stream_and_read(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: trooper, index: 3, position: {x: -95, y: -20}}
    - {name: trooper, index: 5, position: {x: 105, y: -20}}
  north:
    team: red
    units:
    - {name: brawler, index: 0, position: {x: 5, y: -295}}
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
    let observation = stream_and_read(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: beam_controller, index: 0, position: {x: 0, y: -100}}
  north:
    team: red
    units:
    - {name: trooper, index: 0, position: {x: 5, y: -100}}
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

#[test]
fn wall_building_identity_members_and_skill_effect_geometry() {
    let fight = memory(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 3, position: {x: 0, y: -200}}
    constructions:
    - {name: defensive_wall, index: 2, position: {x: -140, y: -55}}
    tactics:
    - {name: brawler_drop, positions: [{x: 100, y: -170}]}
  north:
    team: red
    units:
    - {name: sniper, index: 6, position: {x: 0, y: -200}}
    constructions:
    - {name: defensive_wall, index: 4, position: {x: -140, y: -55}}
    tactics:
    - {name: shield_drop, positions: [{x: 0, y: -100}]}
",
    );
    let identities = fight.identities();
    let walls = identities
        .buildings
        .iter()
        .filter(|b| b.members.len() == 5)
        .collect::<Vec<_>>();
    assert_eq!(walls.len(), 2);
    assert_eq!(walls[0].members, [5, 6, 4, 7, 3]);
    assert_eq!(
        walls[0].kind,
        BuildingKind::Construction {
            construction_index: 2,
            recorder_id: 3,
        }
    );
    assert_eq!(walls[1].members, [12, 13, 11, 14, 10]);
    assert_eq!(
        walls[1].kind,
        BuildingKind::Construction {
            construction_index: 4,
            recorder_id: 10,
        }
    );
    for (skill, (height, range)) in identities.skills.iter().zip([(0, 20_i64), (70, 70)]) {
        let batch = fight.events(skill.trigger_tick.unwrap()).unwrap();
        let event = batch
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

#[test]
fn turret_magazine_empties_reloads_and_resumes_firing() {
    let fight = memory(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: guardian, index: 0, level: 5, position: {x: 140, y: -30}}
  north:
    team: red
    units:
    - {name: guardian, index: 0, level: 5, position: {x: -140, y: -30}}
    constructions:
    - {name: sentry_turret, index: 0, position: {x: -140, y: -100}}
",
    );
    let turret_id = fight
        .identities()
        .buildings
        .iter()
        .find(|b| b.name == "sentry_turret")
        .unwrap()
        .members[0];
    let turret_ref = ObjectRef::new(ObjectKind::Building, turret_id);
    let mut shot_ticks = Vec::new();
    for tick in 1..=fight.terminal_tick() {
        for event in &fight.events(tick).unwrap().events {
            if event.kind() == EventKind::ProjectileReleased && event.source == Some(turret_ref) {
                shot_ticks.push(tick);
            }
        }
    }
    assert!(
        shot_ticks.len() >= 12,
        "expected turret to fire through at least one full magazine + reload, got {shot_ticks:?}"
    );
    for pair in shot_ticks[..10].windows(2) {
        assert!(pair[1] - pair[0] <= 10, "shot gap too wide: {shot_ticks:?}");
    }
    assert!(
        shot_ticks[10] - shot_ticks[9] >= 50,
        "expected >=50-tick reload pause between shots 10 and 11, got {shot_ticks:?}"
    );
    let mid_state = fight.state(shot_ticks[9] + 25).unwrap();
    let mid_turret = mid_state
        .buildings
        .iter()
        .find(|b| b.building_id == turret_id)
        .unwrap();
    assert!(
        mid_turret
            .skill
            .as_ref()
            .and_then(|s| s.lock_target)
            .is_some(),
        "turret should keep its lock target during reload"
    );
}

#[test]
fn turret_tower_loss_debuff_amplifies_damage_and_clears_before_destruction() {
    // Red Brawler rushes Blue's right tower at world (+140, -170) while a Red
    // Sniper walks into range of Blue's sentry_turret at world (-140, -100),
    // landing one unbuffed hit before tower loss and an amplified killing blow
    // while the tower-loss debuff is active.
    let fight = memory(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: guardian, index: 0, level: 5, position: {x: -260, y: -260}}
    constructions:
    - {name: sentry_turret, index: 0, position: {x: -140, y: -100}}
  north:
    team: red
    units:
    - {name: brawler, index: 0, level: 3, position: {x: -145, y: -25}}
    - {name: sniper, index: 1, position: {x: 140, y: -140}}
",
    );
    let turret_id = fight
        .identities()
        .buildings
        .iter()
        .find(|b| b.name == "sentry_turret")
        .unwrap()
        .members[0];
    let turret_ref = ObjectRef::new(ObjectKind::Building, turret_id);
    let mut applied_tick = None;
    let mut cleared_before_destroy = false;
    let (mut hits_before, mut hits_after) = (Vec::new(), Vec::new());
    for tick in 1..=fight.terminal_tick() {
        let batch = fight.events(tick).unwrap();
        let (mut removed_idx, mut destroyed_idx) = (None, None);
        for (idx, event) in batch.events.iter().enumerate() {
            match event.payload {
                EventPayload::BuffApplied { .. } if event.target == Some(turret_ref) => {
                    applied_tick = Some(tick);
                }
                EventPayload::BuffRemoved {
                    reason: BuffRemovedReason::Cleared,
                    ..
                } if event.target == Some(turret_ref) => {
                    removed_idx = Some(idx);
                }
                EventPayload::BuildingDestroyed { .. } if event.subject == Some(turret_ref) => {
                    destroyed_idx = Some(idx);
                }
                EventPayload::Damage { amount, .. } if event.target == Some(turret_ref) => {
                    if applied_tick.is_none() {
                        hits_before.push(amount);
                    } else {
                        hits_after.push(amount);
                    }
                }
                _ => {}
            }
        }
        if let (Some(rem), Some(dest)) = (removed_idx, destroyed_idx) {
            assert!(
                rem < dest,
                "BuffRemoved(Cleared) must precede BuildingDestroyed on tick {tick}"
            );
            cleared_before_destroy = true;
        }
    }
    assert!(
        applied_tick.is_some(),
        "expected tower-loss debuff on turret"
    );
    assert!(
        cleared_before_destroy,
        "expected BuffRemoved(Cleared) immediately before turret destruction"
    );
    assert!(
        !hits_before.is_empty() && !hits_after.is_empty(),
        "expected hits before ({hits_before:?}) and after ({hits_after:?}) tower loss"
    );
    assert!(
        hits_after.iter().copied().max().unwrap() > hits_before.iter().copied().max().unwrap(),
        "tower-loss debuff should amplify turret damage: before={hits_before:?}, after={hits_after:?}"
    );
}

#[test]
fn turret_tower_loss_debuff_clears_on_terminal_tick_when_surviving() {
    let fight = memory(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, level: 5, position: {x: -180, y: -210}}
    - {name: sniper, index: 1, level: 5, position: {x: -160, y: -210}}
    - {name: sniper, index: 2, level: 5, position: {x: -120, y: -210}}
    - {name: sniper, index: 3, level: 5, position: {x: -100, y: -210}}
    constructions:
    - {name: sentry_turret, index: 0, position: {x: 260, y: -260}}
  north:
    team: red
    units:
    - {name: sniper, index: 0, level: 2, position: {x: 140, y: -20}}
",
    );
    let turret_id = fight
        .identities()
        .buildings
        .iter()
        .find(|b| b.name == "sentry_turret")
        .unwrap()
        .members[0];
    let turret_ref = ObjectRef::new(ObjectKind::Building, turret_id);
    let terminal = fight.terminal_tick();
    assert!(
        (1..=terminal).any(|tick| {
            fight.events(tick).unwrap().events.iter().any(|e| {
                e.target == Some(turret_ref)
                    && matches!(e.payload, EventPayload::BuffApplied { .. })
            })
        }),
        "expected tower-loss debuff on surviving turret"
    );
    assert!(
        fight.events(terminal).unwrap().events.iter().any(|e| {
            e.target == Some(turret_ref)
                && matches!(
                    e.payload,
                    EventPayload::BuffRemoved {
                        reason: BuffRemovedReason::Cleared,
                        ..
                    }
                )
        }),
        "expected BuffRemoved(Cleared) on terminal tick {terminal}"
    );
    assert!(
        fight
            .state(terminal)
            .unwrap()
            .buildings
            .iter()
            .any(|b| b.building_id == turret_id && b.life.current > 0),
        "turret must still be standing at fight end"
    );
}

#[test]
fn wall_obstructs_ground_line_of_fire_until_destroyed() {
    let fight = memory(
        r"kind: layout
round: 1
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, level: 3, position: {x: -140, y: -30}}
  north:
    team: red
    units:
    - {name: sniper, index: 0, position: {x: 140, y: -100}}
    constructions:
    - {name: defensive_wall, index: 0, position: {x: 140, y: -55}}
",
    );
    let wall_ids: std::collections::BTreeSet<u64> = fight
        .identities()
        .buildings
        .iter()
        .find(|b| b.name == "defensive_wall")
        .unwrap()
        .members
        .iter()
        .copied()
        .collect();
    let blue_sniper = ObjectRef::new(ObjectKind::Unit, 1);
    let red_sniper = ObjectRef::new(ObjectKind::Unit, 2);

    let mut saw_redirected_state = false;
    let mut first_wall_damage_tick = None;
    let mut wall_destroyed_tick = None;
    let mut first_red_unit_damage_tick = None;

    for tick in 1..=fight.terminal_tick() {
        let state = fight.state(tick).unwrap();
        if let Some(unit) = state.live_units.iter().find(|u| u.unit_id == 1)
            && let Some(skill) = unit.skills.first().and_then(|s| s.enabled.as_ref())
            && skill.lock_target == Some(red_sniper)
            && skill
                .attack_target
                .is_some_and(|t| t.kind == ObjectKind::Building && wall_ids.contains(&t.id))
        {
            saw_redirected_state = true;
        }
        for event in &fight.events(tick).unwrap().events {
            match event.payload {
                EventPayload::Damage { .. } if event.source == Some(blue_sniper) => {
                    if let Some(target) = event.target {
                        if target.kind == ObjectKind::Building && wall_ids.contains(&target.id) {
                            first_wall_damage_tick.get_or_insert(tick);
                        } else if target == red_sniper {
                            first_red_unit_damage_tick.get_or_insert(tick);
                        }
                    }
                }
                EventPayload::BuildingDestroyed { .. }
                    if event.subject.is_some_and(|s| wall_ids.contains(&s.id)) =>
                {
                    wall_destroyed_tick.get_or_insert(tick);
                }
                _ => {}
            }
        }
    }
    assert!(
        saw_redirected_state,
        "expected sniper to lock the unit behind the wall while redirecting attack_target to a wall block"
    );
    let wall_hit = first_wall_damage_tick.expect("expected blue sniper to damage the wall");
    let wall_fell = wall_destroyed_tick.expect("expected blocking wall segment to fall");
    let unit_hit = first_red_unit_damage_tick
        .expect("expected blue sniper to hit red sniper after wall falls");
    assert!(
        wall_hit <= wall_fell && wall_fell < unit_hit,
        "expected wall hit ({wall_hit}) <= wall destroyed ({wall_fell}) < red unit hit ({unit_hit})"
    );
}
