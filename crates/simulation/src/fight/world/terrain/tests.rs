use std::sync::OnceLock;

use super::*;
use crate::{
    SimulationCatalog,
    fight::{Q32_ONE as M, SkillRef, SkillSlot},
    layout::prepare,
};

// A two-unit field with one persistent line and one falling zone.
fn field() -> Simulation {
    static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
    let catalog = CATALOG.get_or_init(|| {
            let pack = mechcore_modpack::ModPack::from_json(None, r#"{
              "schema_version":2,
              "world":{
                "tick_rate":20,"max_fight_ticks":200,"default_research_limit":1,
                "super_deployment":{"travel_time":1,"life_rate":1},
                "core_score_rates":{"support":1,"rebirth":1,"team_changed":1},
                "ground_fire":{"damage":3,"interval":0.2},
                "experience":{"assist_kill_exp_rate":1,"assist_exp_range":10}
              },
              "maps":{"plain":{
                "regions":{
                  "south_main":{"type":"main","x":-200,"y":-200,"width":400,"height":200},
                  "north_main":{"type":"main","x":-200,"y":0,"width":400,"height":200},
                  "nw_flank":{"type":"flank","x":-250,"y":0,"width":50,"height":200},
                  "ne_flank":{"type":"flank","x":200,"y":0,"width":50,"height":200},
                  "sw_flank":{"type":"flank","x":-250,"y":-200,"width":50,"height":200},
                  "se_flank":{"type":"flank","x":200,"y":-200,"width":50,"height":200}
                },
                "slots":{
                  "south":{"facing":"north","regions":["south_main","nw_flank","ne_flank"]},
                  "north":{"facing":"south","regions":["north_main","se_flank","sw_flank"]}
                },
                "structures":{
                  "south_gate":{"type":"gate","slot":"south","x":-100,"y":-100},
                  "north_gate":{"type":"gate","slot":"north","x":100,"y":100},
                  "south_post":{"type":"post","slot":"south","x":100,"y":-100},
                  "north_post":{"type":"post","slot":"north","x":-100,"y":100}
                },
                "structure_order":["south_gate","north_gate","south_post","north_post"]
              }},
              "modes":{"duel":{
                "mode":{"driver":"standard"},
                "economy":{"technology_repeat_step":1,"reinforce_decline":1,
                  "round_supply":{"first":10,"increase":10,"max":100}},
                "opening":{"default_scenario":"plain","starters":{},"specialist_groups":{},
                  "scenarios":{"plain":{"map":"plain","slots":["south","north"],"centers":[{"x":0,"y":-50},{"x":0,"y":-50}],
                    "core_hp":[100],"max_round":10}}},
                "reinforcements":{"ordinary_count":0,"unit_count":0,"cards":{},"unit_cards":[],"pools":{},"weights":{}}
              }},
              "structures":{
                "gate":{"kind":"tower","footprint":{"width":20,"depth":20},
                  "max_life":100,"exp":1,"radius":10,"collision_enabled":true,
                  "levels":[{"life_add":0,"loss_buff":"loss","loss_duration":1}],
                  "destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,
                    "move_speed_rate":0,"damage_rate":0,"amplify_damage_rate":0}},
                "post":{"kind":"tower","footprint":{"width":20,"depth":20},
                  "max_life":100,"exp":1,"radius":10,"collision_enabled":true,
                  "levels":[{"life_add":0,"loss_buff":"loss","loss_duration":1}],
                  "destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,
                    "move_speed_rate":0,"damage_rate":0,"amplify_damage_rate":0}}
              },
              "units":{"probe":{
                "deployable":true,"formation":{"members":1,"slot_size":20,"footprint":{"width":20,"depth":20}},
                "domain":"ground","size":"huge","max_life":100,"collision_radius":4,
                "move_speed":5,"rotate_speed":90,"has_body":true,"core_score":1,
                "rvo":{"outer_radius":5,"inner_radius":3,"size":"l","collider_priority":1,"priority":0.1},
                "experience":{"upgrade_exp":[10,20,30,40,50,60,70,80],"loot_exp":[1,2,3,4,5,6,7,8,9]},
                "main_weapon":{"targets":"ground","range":50,"attack_half_angle":90,
                  "timing":{"interval":1},"delivery":{"type":"projectile","speed":100},"damage":1}
              }},
              "tactics":{
                "trail":{"cooldown":{"initial":0,"spent":1},
                  "deployment":{"positions":2,"shape":{"type":"line","width":30,"length":60},"map_rule":"overlap"},
                  "effect":{"category":"terrain","kind":"oil","count":3,"rounds":2,"start_time":0,"fire_life_time":3}},
                "mist":{"cooldown":{"initial":0,"spent":1},
                  "deployment":{"positions":1,"shape":{"type":"circle","radius":50},"map_rule":"overlap"},
                  "effect":{"category":"terrain","kind":"fog","count":1,"start_time":1,"move_speed":100,
                    "move_time":1,"buff":{"slug":"slow","duration":1,"move_speed_rate":-0.2}}}
              }
            }"#,None).unwrap();
            SimulationCatalog::from_pack(&pack).unwrap()
        });
    let input = catalog
        .document
        .parse_layout_yaml(
            br"kind: layout
round: 2
sides:
  south:
    team: blue
    units: [{name: probe, index: 0, position: {x: 0, y: -20}}]
    tactics: [{name: mist, positions: [{x: 0, y: 20}]}]
  north:
    team: red
    units: [{name: probe, index: 0, position: {x: 0, y: -20}}]
    tactics:
      - name: trail
        standing:
          control_points: [{x: 80, y: -60}, {x: 140, y: -60}]
          grid_rows: {0: [0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0], 2: []}
",
        )
        .unwrap();
    let (_, layout, _) = prepare(input, catalog).unwrap();
    let mut sim = Simulation::new_unprepared_with_catalog(&layout, catalog, 7).unwrap();
    sim.prepare_and_enter_fight().unwrap();
    sim
}

fn patch(kind: TerrainType, x: i64, z: i64) -> TerrainSpawn {
    let owner = ObjectRef::new(ObjectKind::Unit, 1);
    TerrainSpawn {
        source: owner,
        origin: TerrainOrigin::Unit { owner },
        provider: TerrainProvider::Unit { team: 0, owner },
        team_id: 0,
        terrain_type: kind,
        position_q32: (x * M, 0, z * M),
        radius_q32: 5 * M,
        life_time_q32: None,
        fire_life_time_q32: Some(3 * M),
        remote_damage_reduction_q32: 0,
        buff: None,
        spec_rounds: 2,
        elapsed_rounds: 0,
        cut_by_shields: false,
        converted: false,
        initial_grid: None,
    }
}

#[test]
fn standing_oil_rotates_sparse_rows_and_settles_by_age() {
    let mut sim = field();
    let initial = sim.terrains.snapshots();
    assert_eq!(initial.len(), 2);
    assert_eq!(sim.terrains.created_events, []);
    assert_eq!(
        (initial[0].position.x, initial[0].position.z),
        (-80 * M, 60 * M)
    );
    assert_eq!(initial[0].grid.as_ref().unwrap().rows[7], 1 << 10);
    assert_eq!(initial[0].remaining_rounds, Some(1));
    assert!(initial[1].grid.is_none());
    let fresh = sim
        .insert_terrain_raw(patch(TerrainType::Oil, 0, 0))
        .unwrap();
    assert_eq!(sim.terrains.snapshots()[2].remaining_rounds, Some(2));
    sim.clear_terrains_as_the_fight_ends();
    let end = sim.terrains.snapshots();
    assert_eq!(end.len(), 1);
    assert_eq!(
        (end[0].terrain_id, end[0].remaining_rounds),
        (fresh, Some(1))
    );
}

#[test]
fn falling_terrain_splashes_only_exposed_units_when_intercepted() {
    let mut sim = field();
    let shield = sim.spawn_temporary_shield(2, 15 * M, 100).unwrap();
    let mut events = Vec::new();
    for step in 0..25 {
        sim.step_powers(step, &mut events).unwrap();
    }
    assert!(
        matches!(events[0].payload, EventPayload::BattleSkillResolved {
            interrupted_by: Some(id), position, ..
        } if id == ObjectRef::new(ObjectKind::Shield,shield) && position.y > 15*M)
    );
    assert_eq!(events[1].source, events[0].subject);
    assert_eq!(events[1].target, Some(ObjectRef::new(ObjectKind::Unit, 1)));
    assert_eq!(sim.actors[&1].buffs.len(), 1);
    assert_eq!(sim.actors[&2].buffs.len(), 0);
    assert!(sim.terrains.controller_index(TerrainType::Fog).is_none());
}

#[test]
fn extra_lock_yields_motion_to_main_lock() {
    let mut sim = field();
    let owner = FightActorRef::Unit(1);
    let skills = &mut sim.actors.get_mut(&1).unwrap().skills;
    skills.extras.push(skills.main.clone());
    skills.extras[0].lock_target = Some(FightActorRef::Unit(2));
    skills.main.lock_target = None;
    sim.hand_motion_after_lock_search(SkillRef::extra(owner, 0));
    assert_eq!(sim.actors[&1].skills.motion_attacker, SkillSlot::Extra(0));
    sim.actors.get_mut(&1).unwrap().skills.main.lock_target = Some(FightActorRef::Unit(2));
    sim.hand_motion_after_lock_search(SkillRef::main(owner));
    sim.hand_motion_after_lock_search(SkillRef::extra(owner, 0));
    assert_eq!(sim.actors[&1].skills.motion_attacker, SkillSlot::Main);
}

#[test]
fn controllers_expire_in_effect_order_before_event_sorting() {
    use TerrainType::{Acid, Fire, Fog, FogSand, Oil};
    let mut sim = field();
    for kind in [Acid, FogSand, Fog, Oil, Fire] {
        let mut spawn = patch(kind, 0, 0);
        spawn.life_time_q32 = Some(crate::fight::NATIVE_LOGIC_DELTA_Q32);
        sim.insert_terrain_raw(spawn).unwrap();
    }
    sim.step_terrains(&mut Vec::new()).unwrap();
    let expired: Vec<_> = sim
        .terrains
        .removed_events
        .iter()
        .map(|ev| {
            sim.manifest
                .terrains
                .iter()
                .find(|t| t.terrain_id == ev.subject.unwrap().id)
                .unwrap()
                .terrain_type
        })
        .collect();
    assert_eq!(expired, [Fire, Oil, Fog, FogSand, Acid]);
}

#[test]
fn grid_cuts_shift_cells_and_remove_only_depleted_terrain() {
    let mut sim = field();
    let mut fire = patch(TerrainType::Fire, 0, 0);
    fire.radius_q32 = 10 * M;
    let id = sim.insert_terrain_raw(fire).unwrap();
    sim.clear_terrains_in_radius((0, 5 * M), 5 * M, &[TerrainKind::Fire]);
    let grid = sim.terrains.snapshots().pop().unwrap().grid.unwrap();
    assert_eq!((grid.origin_x, grid.origin_y), (-15 * M / 2, -15 * M / 2));
    let mask = TerrainGridState::from_recorded_rows(0, 0, 10 * M, grid.rows);
    assert!(!mask.overlaps_circle(0, 5 * M, 5 * M));
    assert!(mask.overlaps_circle(0, -5 * M, 5 * M));
    assert!(!mask.overlaps_circle(0, mask.origin_y - 4 * M, 4 * M));
    sim.clear_terrains_in_radius((0, 0), 10 * M, &[TerrainKind::Fire]);
    let removed = &sim.terrains.removed_events[0];
    assert_eq!(removed.subject.unwrap().id, id);
    assert!(matches!(
        removed.payload,
        EventPayload::TerrainRemoved {
            reason: TerrainRemovedReason::GridDepleted,
            ..
        }
    ));
}

#[test]
fn ignition_reserves_siblings_before_depth_first_conversion() {
    let mut sim = field();
    let oils = [-4, 4, -13, 13].map(|x| {
        sim.insert_terrain_raw(patch(TerrainType::Oil, x, 0))
            .unwrap()
    });
    let source = ObjectRef::new(ObjectKind::Unit, 1);
    sim.ignite_oils_in_circle(source, 0, (0, 0), M).unwrap();
    let removed: Vec<_> = sim
        .terrains
        .removed_events
        .iter()
        .map(|ev| ev.subject.unwrap().id)
        .collect();
    assert_eq!(removed, oils);
    let fires: Vec<_> = sim
        .terrains
        .snapshots()
        .into_iter()
        .filter(|t| t.terrain_type == TerrainType::Fire)
        .collect();
    assert_eq!(
        fires.iter().map(|f| f.position.x / M).collect::<Vec<_>>(),
        [-4, -13, 4, 13]
    );
    let igniters: Vec<_> = sim
        .manifest
        .terrains
        .iter()
        .filter_map(|t| match t.origin {
            TerrainOrigin::IgnitedOil { ignited_by, .. } => Some(ignited_by),
            _ => None,
        })
        .collect();
    assert_eq!(
        igniters,
        [
            source,
            ObjectRef::new(ObjectKind::Terrain, fires[0].terrain_id),
            source,
            ObjectRef::new(ObjectKind::Terrain, fires[2].terrain_id)
        ]
    );
}

#[test]
fn half_range_index_respects_unpadded_quadtree_query_circle() {
    let mut sim = field();
    for x in 0..17 {
        sim.insert_terrain_raw(patch(TerrainType::Oil, 100 + x, 100))
            .unwrap();
    }
    let mut oil = patch(TerrainType::Oil, 3, 30);
    oil.radius_q32 += 1;
    let id = sim.insert_terrain_raw(oil).unwrap();
    let ctrl = &sim.terrains.controllers[sim.terrains.controller_index(TerrainType::Oil).unwrap()];
    let bounds = ctrl.terrains.last().unwrap().bounds();
    assert_eq!((bounds.min_x, bounds.max_x), (M / 2, 11 * M / 2 + 1));
    assert!(!ctrl.quadtree.query_circle(-2 * M, 30 * M, M).contains(&id));
    // Circle overlaps the oil geometrically, but its unpadded quadtree query
    // misses the oil's half-radius node, matching native IsInteractable.
    sim.ignite_oils_in_circle(ObjectRef::new(ObjectKind::Unit, 1), 0, (-2 * M, 30 * M), M)
        .unwrap();
    assert_eq!(
        sim.terrains.snapshots().last().unwrap().terrain_type,
        TerrainType::Oil
    );
    // Once the query circle reaches the oil's quadtree node, ignition triggers.
    sim.ignite_oils_in_circle(ObjectRef::new(ObjectKind::Unit, 1), 0, (M, 30 * M), M)
        .unwrap();
    assert_eq!(
        sim.terrains.snapshots().last().unwrap().terrain_type,
        TerrainType::Fire
    );
}

#[test]
fn line_oil_power_retains_restores_next_round_and_expires_while_weapon_rejects_multi_round() {
    use mechcore_modpack::skills::{
        SkillEffectEntry, SkillTerrainKind, SlotScheduling, SpawnTerrainEffect,
    };
    let sim_base = field();
    let catalog =
        SimulationCatalog::from_document(std::sync::Arc::clone(&sim_base.document)).unwrap();
    let open = |round: u32, skill_line: &str| {
        let yaml = format!(
            "kind: layout\nround: {round}\nsides:\n  south:\n    team: blue\n    units: [{{name: probe, index: 0, position: {{x: 0, y: -20}}}}]\n    tactics:\n      - {skill_line}\n  north:\n    team: red\n    units: [{{name: probe, index: 0, position: {{x: 0, y: -20}}}}]\n"
        );
        let layout = catalog.document.parse_layout_yaml(yaml.as_bytes()).unwrap();
        let (_, prepared, _) = prepare(layout, &catalog).unwrap();
        let mut sim = Simulation::new_unprepared_with_catalog(&prepared, &catalog, 7).unwrap();
        sim.prepare_and_enter_fight().unwrap();
        sim
    };

    // Round 1: line-oil power `trail` (count=3, rounds=2) spawns remaining_rounds=2 -> settles to 1.
    let mut sim1 = open(
        1,
        "{name: trail, positions: [{x: -60, y: -40}, {x: 0, y: -40}]}",
    );
    let mut events = Vec::new();
    for step in 0..5 {
        sim1.step_powers(step, &mut events).unwrap();
    }
    let spawned = sim1.terrains.snapshots();
    assert_eq!(spawned.len(), 3);
    assert!(
        spawned
            .iter()
            .all(|t| t.terrain_type == TerrainType::Oil && t.remaining_rounds == Some(2))
    );
    sim1.clear_terrains_as_the_fight_ends();
    assert!(
        sim1.terrains
            .snapshots()
            .iter()
            .all(|t| t.remaining_rounds == Some(1))
    );

    // Round 2: standing `trail` restores with remaining_rounds=1 (elapsed_rounds=1) and expires.
    let mut sim2 = open(
        2,
        "{name: trail, standing: {control_points: [{x: -60, y: -40}, {x: 0, y: -40}]}}",
    );
    assert_eq!(sim2.terrains.snapshots().len(), 3);
    assert!(
        sim2.terrains
            .snapshots()
            .iter()
            .all(|t| t.remaining_rounds == Some(1))
    );
    sim2.clear_terrains_as_the_fight_ends();
    assert_eq!(sim2.terrains.snapshots().len(), 0);

    // Weapon spawn_terrain accepts rounds = 1 and rejects rounds > 1 fail-closed (30-C3).
    let mut slot = sim_base.document.rules.units["probe"].skill_slots["main"].clone();
    slot.order = 1;
    slot.scheduling = SlotScheduling::Independent;
    slot.skill.as_mut().unwrap().on_hit =
        vec![SkillEffectEntry::SpawnTerrain(SpawnTerrainEffect {
            kind: SkillTerrainKind::Oil,
            radius: Some(10.0),
            life_time: None,
            fire_life_time: Some(3.0),
            rounds: 1,
            buff: Some(serde_json::from_str(r#"{"slug":"slow","duration":1}"#).unwrap()),
        })];
    let compile = |s: &mechcore_modpack::skills::SkillSlotSpec| {
        crate::rules::compile_extra_skill_slot(
            &sim_base.document,
            "probe",
            "oil_aux",
            s,
            None,
            false,
        )
    };
    compile(&slot).unwrap();
    if let SkillEffectEntry::SpawnTerrain(t) = &mut slot.skill.as_mut().unwrap().on_hit[0] {
        t.rounds = 2;
    }
    assert!(compile(&slot).unwrap_err().contains("rounds"));
}

#[test]
fn extra_skill_slot_refuses_unsupported_modifier_policies() {
    use mechcore_modpack::skills::{
        ModifierGroup, ModifierPolicyPatch, ModifierPolicySpec, ModifierPreset, RangeChannelScope,
        SlotPolicySpec, SlotScheduling,
    };
    let sim = field();
    let mut slot = sim.document.rules.units["probe"].skill_slots["main"].clone();
    slot.order = 1;
    slot.scheduling = SlotScheduling::Independent;

    // Default (`policy: None`) and explicit `Extra` preset both compile cleanly.
    slot.policy = None;
    crate::rules::compile_extra_skill_slot(&sim.document, "probe", "aux", &slot, None, false)
        .unwrap();
    slot.policy = Some(SlotPolicySpec {
        modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Extra)),
    });
    crate::rules::compile_extra_skill_slot(&sim.document, "probe", "aux", &slot, None, false)
        .unwrap();

    // Supported presets and explicit patches compile cleanly.
    for ok_policy in [
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Main)),
        },
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Isolated)),
        },
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
                group: Some(ModifierGroup::Main),
                ..Default::default()
            })),
        },
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
                range_channel: Some(RangeChannelScope::Main),
                ..Default::default()
            })),
        },
    ] {
        slot.policy = Some(ok_policy);
        crate::rules::compile_extra_skill_slot(&sim.document, "probe", "aux", &slot, None, false)
            .unwrap();
    }

    // Unsupported extra-slot scheduling (`Primary`) still fails closed.
    slot.scheduling = SlotScheduling::Primary;
    assert!(
        crate::rules::compile_extra_skill_slot(&sim.document, "probe", "aux", &slot, None, false)
            .is_err()
    );
}

fn fire_splash_catalog() -> SimulationCatalog {
    let mut draft = crate::test_support::PackDraft::sandbox();
    draft.rules_mut(|rules| {
        let skill = rules
            .units
            .get_mut("guardian")
            .unwrap()
            .skill_slots
            .get_mut("main")
            .unwrap()
            .skill
            .as_mut()
            .unwrap();
        skill.splash_radius = 12.0;
        skill.on_hit = vec![mechcore_modpack::skills::SkillEffectEntry::Damage(
            mechcore_modpack::skills::DamageEffect {
                amount: mechcore_modpack::skills::DamageAmount::Flat { value: 100 },
                shield_override: None,
                ignites_oil: true,
            },
        )];
    });
    draft.compile()
}

fn fire_splash_hit(
    attacker: u64,
    team: u32,
    shield_id: u64,
    center_q32: (i64, i64),
    amount: i64,
    splash_radius: i64,
) -> crate::fight::DamageHit {
    crate::fight::DamageHit {
        cause: Some(ObjectRef::new(ObjectKind::Unit, attacker)),
        source: Some(ObjectRef::new(ObjectKind::Unit, attacker)),
        source_team: team,
        team,
        effect: crate::fight::EffectTarget::Opponent,
        amount,
        provider: crate::fight::Provider::Projectile,
        projectile: None,
        skill_slot: Some(0),
        aimed: None,
        center_q32,
        center_y_q32: Some(0),
        strikes_buildings: true,
        splash_radius,
        reach: crate::fight::Reach::Domain(UnitDomain::Ground),
        skill_damage: None,
        kind: crate::fight::HitKind::Primary,
        shield: Some(shield_id),
        crosses_shields: false,
        shield_damage: None,
    }
}

fn lay_unit_oil(sim: &mut Simulation, owner_id: u64, team_id: u32, pos: (i64, i64, i64)) -> u64 {
    let owner = ObjectRef::new(ObjectKind::Unit, owner_id);
    sim.insert_terrain_raw(TerrainSpawn {
        source: owner,
        origin: TerrainOrigin::Unit { owner },
        provider: TerrainProvider::Unit {
            team: team_id,
            owner,
        },
        team_id,
        terrain_type: TerrainType::Oil,
        position_q32: pos,
        radius_q32: 8 * M,
        life_time_q32: None,
        fire_life_time_q32: Some(3 * M),
        remote_damage_reduction_q32: 0,
        buff: None,
        spec_rounds: 1,
        elapsed_rounds: 0,
        cut_by_shields: false,
        converted: false,
        initial_grid: None,
    })
    .unwrap()
}

#[test]
fn direct_splash_ignition_spares_only_oils_strictly_enclosed_in_3d() {
    use crate::test_support::{LayoutDraft, unit_on};
    let catalog = fire_splash_catalog();
    let setup = |offset: (i64, i64, i64)| {
        let mut sim = LayoutDraft::new()
            .blue("guardian", 0, -120)
            .red("guardian", 0, -40)
            .sim(&catalog);
        let blue = unit_on(&sim, 0);
        let red = unit_on(&sim, 1);
        let (sx, sz) = (sim.actors[&red].x_q32, sim.actors[&red].z_q32);
        let oil = lay_unit_oil(&mut sim, red, 1, (sx + offset.0, offset.1, sz + offset.2));
        sim.terrains.created_events.clear();
        let shield_id = sim.spawn_temporary_shield(red, 24 * M, 300).unwrap();
        (sim, blue, red, oil, shield_id, (sx, sz))
    };

    // 1. Strictly enclosed oil (radius 8m inside 24m shield; dist 8m < 16m):
    //    spared on non-lethal shield-surface splash, then ignites once shield breaks.
    let (mut sim, blue, red, enclosed, shield_id, (sx, sz)) = setup((8 * M, 0, 0));
    let blue_ref = ObjectRef::new(ObjectKind::Unit, blue);
    let mut events = Vec::new();
    let non_lethal = fire_splash_hit(blue, 0, shield_id, (sx, sz - 24 * M), 100, 35_000);
    sim.perform_damage(non_lethal, &mut events).unwrap();
    assert!(sim.shields.is_active(shield_id));
    assert_eq!(sim.terrains.removed_events, []);
    assert!(
        sim.terrains
            .snapshots()
            .iter()
            .any(|t| t.terrain_id == enclosed && t.terrain_type == TerrainType::Oil)
    );

    let lethal = fire_splash_hit(blue, 0, shield_id, (sx, sz - 24 * M), 300, 35_000);
    sim.perform_damage(lethal, &mut events).unwrap();
    assert!(!sim.shields.is_active(shield_id));
    assert_eq!(sim.terrains.removed_events.len(), 1);
    assert_eq!(
        sim.terrains.removed_events[0].subject,
        Some(ObjectRef::new(ObjectKind::Terrain, enclosed))
    );
    assert!(matches!(
        sim.terrains.removed_events[0].payload,
        EventPayload::TerrainRemoved {
            reason: TerrainRemovedReason::Unknown,
            ..
        }
    ));
    let broken_fire = sim.manifest.terrains.last().unwrap();
    assert_eq!(broken_fire.terrain_type, TerrainType::Fire);
    assert_eq!(broken_fire.team_id, Some(0));
    assert!(matches!(
        broken_fire.origin,
        TerrainOrigin::IgnitedOil {
            ignited_by,
            oil_origin: OilOrigin::Unit { owner },
        } if ignited_by == blue_ref && owner == ObjectRef::new(ObjectKind::Unit, red)
    ));

    // 2. Tangent (exact power-of-2 dist == 16m == 24m - 8m), partial overlap
    //    (dist == 20m), and 3D-elevated tangent (y == 16m -> 3D dist == 16m):
    //    NOT strictly enclosed -> ignite even while the shield stays active.
    for (label, offset) in [
        ("tangent", (16 * M, 0, 0)),
        ("partial", (20 * M, 0, 0)),
        ("elevated_3d", (0, 16 * M, 0)),
    ] {
        let (mut sim, blue, red, oil_id, shield_id, (sx, sz)) = setup(offset);
        let hit = fire_splash_hit(blue, 0, shield_id, (sx, sz - 24 * M), 100, 35_000);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert!(sim.shields.is_active(shield_id), "{label}: shield stays up");
        assert_eq!(sim.terrains.removed_events.len(), 1, "{label}: oil removed");
        assert_eq!(
            sim.terrains.removed_events[0].subject,
            Some(ObjectRef::new(ObjectKind::Terrain, oil_id)),
            "{label}"
        );
        let fire = sim.manifest.terrains.last().unwrap();
        assert_eq!(fire.terrain_type, TerrainType::Fire, "{label}");
        assert_eq!(fire.team_id, Some(0), "{label}");
        assert!(
            matches!(
                fire.origin,
                TerrainOrigin::IgnitedOil {
                    ignited_by,
                    oil_origin: OilOrigin::Unit { owner },
                } if ignited_by == ObjectRef::new(ObjectKind::Unit, blue)
                    && owner == ObjectRef::new(ObjectKind::Unit, red)
            ),
            "{label}: attribution mismatch"
        );
    }
}

fn sandbox_terrain_sim() -> Simulation {
    use crate::test_support::{LayoutDraft, PackDraft};
    static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
    let catalog = CATALOG.get_or_init(|| PackDraft::sandbox().compile());
    LayoutDraft::new()
        .blue("guardian", 0, -40)
        .red("guardian", 0, -40)
        .sim(catalog)
}

#[test]
fn ground_fire_contact_and_chain_ignition_ignore_shield_exemption() {
    use crate::test_support::unit_on;
    let mut sim = sandbox_terrain_sim();
    let blue = unit_on(&sim, 0);
    let red = unit_on(&sim, 1);
    // Red stands at world (0, 40m); raise a 20m shield around it.
    let _shield_id = sim.spawn_temporary_shield(red, 20 * M, 500).unwrap();

    // 1. Recursive chain ignition: oil_inside is strictly enclosed (5m inside 20m),
    //    oil_outside overlaps it from outside. Direct splash hits only oil_outside.
    let mut oil_inside = patch(TerrainType::Oil, 0, 40);
    oil_inside.radius_q32 = 5 * M;
    let inside_id = sim.insert_terrain_raw(oil_inside).unwrap();
    let mut oil_outside = patch(TerrainType::Oil, 15, 40);
    oil_outside.radius_q32 = 15 * M;
    let outside_id = sim.insert_terrain_raw(oil_outside).unwrap();

    let source = ObjectRef::new(ObjectKind::Unit, blue);
    sim.ignite_oils_in_circle(source, 0, (28 * M, 40 * M), 2 * M)
        .unwrap();
    let removed: Vec<u64> = sim
        .terrains
        .removed_events
        .iter()
        .map(|ev| ev.subject.unwrap().id)
        .collect();
    assert_eq!(removed, vec![outside_id, inside_id]);
    let fires: Vec<_> = sim
        .manifest
        .terrains
        .iter()
        .filter(|t| t.terrain_type == TerrainType::Fire)
        .collect();
    assert_eq!(fires.len(), 2);
    assert!(matches!(
        fires[1].origin,
        TerrainOrigin::IgnitedOil { ignited_by, .. }
            if ignited_by == ObjectRef::new(ObjectKind::Terrain, fires[0].terrain_id)
    ));

    // 2. Ground-fire contact: a fresh oil strictly enclosed inside the shield
    //    ignites immediately when a fire terrain is spawned overlapping it.
    sim.terrains.removed_events.clear();
    let mut oil_enclosed = patch(TerrainType::Oil, 0, 40);
    oil_enclosed.radius_q32 = 5 * M;
    let enclosed_id = sim.insert_terrain_raw(oil_enclosed).unwrap();
    let mut fire_contact = patch(TerrainType::Fire, 4, 40);
    fire_contact.provider = TerrainProvider::BattleSkill {
        team: 0,
        name: "contact_fire".to_owned(),
    };
    fire_contact.life_time_q32 = Some(2 * M);
    sim.spawn_terrain(fire_contact).unwrap();
    assert!(
        sim.terrains
            .removed_events
            .iter()
            .any(|ev| ev.subject == Some(ObjectRef::new(ObjectKind::Terrain, enclosed_id)))
    );
}

#[test]
fn fire_refresh_matches_xyz_with_43_raw_tolerance_and_preserves_original_state() {
    let mut sim = sandbox_terrain_sim();
    let owner = ObjectRef::new(ObjectKind::Unit, 1);
    let provider = TerrainProvider::Unit { team: 0, owner };
    let custom_grid = TerrainGridState::from_recorded_rows(10 * M, 20 * M, 8 * M, vec![1, 2, 4, 8]);
    let make_fire = |pos: (i64, i64, i64), radius: i64, lt: i64, grid| TerrainSpawn {
        source: owner,
        origin: TerrainOrigin::Unit { owner },
        provider: provider.clone(),
        team_id: 0,
        terrain_type: TerrainType::Fire,
        position_q32: pos,
        radius_q32: radius,
        life_time_q32: Some(lt),
        fire_life_time_q32: None,
        remote_damage_reduction_q32: 0,
        buff: None,
        spec_rounds: 1,
        elapsed_rounds: 0,
        cut_by_shields: false,
        converted: false,
        initial_grid: grid,
    };

    let base = (10 * M, 5 * M, 20 * M);
    let fire_id = sim
        .spawn_terrain(make_fire(base, 8 * M, 4 * M, Some(custom_grid.clone())))
        .unwrap()
        .expect("initial fire created");
    for _ in 0..10 {
        sim.step_terrains(&mut Vec::new()).unwrap();
    }
    let before = sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.terrain_id == fire_id)
        .unwrap();
    assert_eq!(before.logic_lifetime.as_ref().unwrap().elapsed, 10);
    assert_eq!(before.logic_lifetime.as_ref().unwrap().limit, 80);

    // Within 43 raw on every axis (X, Y, Z): refreshes elapsed ONLY, keeping
    // original ID, grid, radius, and max lifetime (not overwritten with 200).
    let created_before = sim.terrains.created_events.len();
    assert_eq!(
        sim.spawn_terrain(make_fire(
            (base.0 + 43, base.1 - 43, base.2 + 43),
            15 * M,
            10 * M,
            None,
        ))
        .unwrap(),
        None
    );
    assert_eq!(sim.terrains.created_events.len(), created_before);
    let after = sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.terrain_id == fire_id)
        .unwrap();
    assert_eq!(after.radius, 8 * M);
    assert_eq!(after.grid, Some(custom_grid.to_mcfr()));
    assert_eq!(after.logic_lifetime.as_ref().unwrap().elapsed, 0);
    assert_eq!(after.logic_lifetime.as_ref().unwrap().limit, 80);

    // 44 raw off on any single axis (X, Y, or Z), or same XZ with different Y,
    // must create a distinct fire rather than refreshing.
    for distinct in [
        (base.0 + 44, base.1, base.2),
        (base.0, base.1 + 44, base.2),
        (base.0, base.1, base.2 + 44),
        (base.0, base.1 + M, base.2),
    ] {
        let new_id = sim
            .spawn_terrain(make_fire(distinct, 8 * M, 4 * M, None))
            .unwrap();
        assert!(new_id.is_some_and(|id| id != fire_id));
    }

    // First-cache zero lifetime (`limit == 0`) stays 0 on refresh and expires
    // immediately on the next terrain tick instead of being bumped to 1.
    let zero_pos = (60 * M, 0, 60 * M);
    let zero_id = sim
        .spawn_terrain(make_fire(zero_pos, 0, 0, None))
        .unwrap()
        .expect("zero-lifetime fire created");
    assert_eq!(
        sim.spawn_terrain(make_fire(zero_pos, 8 * M, 5 * M, None))
            .unwrap(),
        None
    );
    let zero_snap = sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.terrain_id == zero_id)
        .unwrap();
    assert_eq!(zero_snap.logic_lifetime, None);
    sim.step_terrains(&mut Vec::new()).unwrap();
    assert!(
        !sim.terrains
            .snapshots()
            .iter()
            .any(|t| t.terrain_id == zero_id)
    );
}

#[test]
fn fire_refresh_matches_battle_skill_standing_oil_and_inherited_origins() {
    let mut sim = sandbox_terrain_sim();
    let skill_fire = |skill_id: u64, team: u32, name: &str| {
        let mut spawn = patch(TerrainType::Fire, 20, 20);
        spawn.source = ObjectRef::new(ObjectKind::BattleSkill, skill_id);
        spawn.origin = TerrainOrigin::BattleSkill {
            skill_id,
            sub_index: 0,
        };
        spawn.provider = TerrainProvider::BattleSkill {
            team,
            name: name.to_owned(),
        };
        spawn.team_id = team;
        spawn.life_time_q32 = Some(2 * M);
        spawn.fire_life_time_q32 = None;
        spawn.spec_rounds = 1;
        spawn
    };
    let f1 = sim
        .spawn_terrain(skill_fire(1, 0, "incendiary_bomb"))
        .unwrap()
        .unwrap();
    assert_eq!(
        sim.spawn_terrain(skill_fire(2, 0, "incendiary_bomb"))
            .unwrap(),
        None
    );
    assert!(
        sim.spawn_terrain(skill_fire(3, 1, "incendiary_bomb"))
            .unwrap()
            .is_some()
    );
    assert!(
        sim.spawn_terrain(skill_fire(4, 0, "other_fire"))
            .unwrap()
            .is_some()
    );
    assert_eq!(
        sim.manifest
            .terrains
            .iter()
            .find(|t| t.terrain_id == f1)
            .unwrap()
            .origin,
        TerrainOrigin::BattleSkill {
            skill_id: 1,
            sub_index: 0
        }
    );

    // Standing oils from two regions at identical coordinates convert to distinct fires.
    for area in [0_usize, 1] {
        let mut oil = patch(TerrainType::Oil, -50, -50);
        oil.origin = TerrainOrigin::StandingOil {
            layout_ordinal: u32::try_from(area).unwrap(),
            sub_index: 0,
        };
        oil.provider = TerrainProvider::StandingOil { team: 0, area };
        sim.insert_terrain_raw(oil).unwrap();
    }
    sim.ignite_oils_in_circle(
        ObjectRef::new(ObjectKind::Unit, 2),
        1,
        (-50 * M, -50 * M),
        M,
    )
    .unwrap();
    let standing_fires: Vec<_> = sim
        .terrains
        .snapshots()
        .into_iter()
        .filter(|t| t.terrain_type == TerrainType::Fire && t.position.x == -50 * M)
        .collect();
    assert_eq!(standing_fires.len(), 2);

    // Unit oil ignited by enemy (team 1) retains Unit(0, Unit(1)) provider, so a
    // subsequent Unit(0, Unit(1)) fire at the same spot refreshes it in place.
    let mut unit_oil = patch(TerrainType::Oil, 50, -50);
    unit_oil.team_id = 0;
    sim.insert_terrain_raw(unit_oil).unwrap();
    sim.ignite_oils_in_circle(ObjectRef::new(ObjectKind::Unit, 2), 1, (50 * M, -50 * M), M)
        .unwrap();
    let ignited_id = sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.terrain_type == TerrainType::Fire && t.position.x == 50 * M)
        .unwrap()
        .terrain_id;
    let mut unit_fire = patch(TerrainType::Fire, 50, -50);
    unit_fire.life_time_q32 = Some(5 * M);
    assert_eq!(sim.spawn_terrain(unit_fire).unwrap(), None);
    let kept = sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.terrain_id == ignited_id)
        .unwrap();
    assert_eq!(kept.team_id, Some(1));
}

#[test]
fn death_explosion_fire_shares_provider_across_units_and_teams() {
    use crate::test_support::{LayoutDraft, PackDraft, unit_on};
    let mut draft = PackDraft::sandbox();
    draft.behavior_tech(
        "guardian",
        "death_pyre",
        r#"{"initial":"ready","states":{"ready":{}},"transitions":[{"from":"ready","on":"on_deferred_death","actions":[{"kind":"spawn_terrain","terrain":"fire","radius":15,"life_time":4}],"to":"ready"}]}"#,
    );
    let catalog = draft.compile();
    let mut death_sim = LayoutDraft::new()
        .blue_tech("guardian", &["death_pyre"])
        .red_tech("guardian", &["death_pyre"])
        .blue("guardian", 0, -40)
        .red("guardian", 0, -40)
        .sim(&catalog);
    let blue = unit_on(&death_sim, 0);
    let red = unit_on(&death_sim, 1);
    for id in [blue, red] {
        let actor = death_sim.actors.get_mut(&id).unwrap();
        actor.x_q32 = 0;
        actor.z_q32 = 0;
    }

    // Blue unit's ordinary ground fire at (0, 0).
    let blue_ref = ObjectRef::new(ObjectKind::Unit, blue);
    let mut regular = patch(TerrainType::Fire, 0, 0);
    regular.source = blue_ref;
    regular.origin = TerrainOrigin::Unit { owner: blue_ref };
    regular.provider = TerrainProvider::Unit {
        team: 0,
        owner: blue_ref,
    };
    regular.life_time_q32 = Some(3 * M);
    let regular_fire = death_sim.spawn_terrain(regular).unwrap().unwrap();

    // Blue dies -> deferred death creates a separate death-explosion fire.
    death_sim.actors.get_mut(&blue).unwrap().life = 0;
    death_sim.dead_actors.push(FightActorRef::Unit(blue));
    death_sim
        .step_deferred_death_behaviors(&mut Vec::new())
        .unwrap();
    death_sim.dead_actors.clear();
    let pyre_id = death_sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.terrain_type == TerrainType::Fire && t.terrain_id != regular_fire)
        .expect("death explosion creates distinct fire from regular unit fire")
        .terrain_id;

    for _ in 0..5 {
        death_sim.step_terrains(&mut Vec::new()).unwrap();
    }
    assert_eq!(
        death_sim
            .terrains
            .snapshots()
            .into_iter()
            .find(|t| t.terrain_id == pyre_id)
            .unwrap()
            .logic_lifetime
            .unwrap()
            .elapsed,
        5
    );

    // Red dies at the exact same (0, 0) with the same death-explosion tech ->
    // refreshes blue's death-explosion fire across units and teams!
    let created_before = death_sim.terrains.created_events.len();
    death_sim.actors.get_mut(&red).unwrap().life = 0;
    death_sim.dead_actors.push(FightActorRef::Unit(red));
    death_sim
        .step_deferred_death_behaviors(&mut Vec::new())
        .unwrap();
    assert_eq!(death_sim.terrains.created_events.len(), created_before);
    let fires: Vec<_> = death_sim
        .terrains
        .snapshots()
        .into_iter()
        .filter(|t| t.terrain_type == TerrainType::Fire)
        .collect();
    assert_eq!(fires.len(), 2);
    let refreshed = fires.iter().find(|t| t.terrain_id == pyre_id).unwrap();
    assert_eq!(refreshed.team_id, Some(0));
    assert_eq!(refreshed.logic_lifetime.as_ref().unwrap().elapsed, 0);
    assert_eq!(refreshed.logic_lifetime.as_ref().unwrap().limit, 80);
    assert_eq!(
        death_sim
            .manifest
            .terrains
            .iter()
            .find(|t| t.terrain_id == pyre_id)
            .unwrap()
            .origin,
        TerrainOrigin::Unit { owner: blue_ref }
    );
}

#[test]
fn repeated_oil_ignition_refreshes_without_rechaining() {
    let mut sim = sandbox_terrain_sim();
    let mut initial_fire = patch(TerrainType::Fire, 0, 0);
    initial_fire.life_time_q32 = Some(4 * M);
    let fire_id = sim.spawn_terrain(initial_fire).unwrap().unwrap();
    for _ in 0..10 {
        sim.step_terrains(&mut Vec::new()).unwrap();
    }

    // Lay a same-provider oil directly on top of the standing fire, plus an
    // adjacent neighbor oil that overlaps the first oil (but not the small splash).
    let repeat_oil = sim
        .insert_terrain_raw(patch(TerrainType::Oil, 0, 0))
        .unwrap();
    let neighbor_oil = sim
        .insert_terrain_raw(patch(TerrainType::Oil, 8, 0))
        .unwrap();
    let created_before = sim.terrains.created_events.len();

    // Direct splash hits only `repeat_oil`; its conversion matches `fire_id`
    // and refreshes `elapsed` to 0 without creating a new fire or re-chaining.
    sim.ignite_oils_in_circle(ObjectRef::new(ObjectKind::Unit, 2), 1, (0, 0), M)
        .unwrap();
    assert_eq!(sim.terrains.created_events.len(), created_before);
    assert!(
        sim.terrains
            .removed_events
            .iter()
            .any(|ev| ev.subject == Some(ObjectRef::new(ObjectKind::Terrain, repeat_oil)))
    );
    let snaps = sim.terrains.snapshots();
    let refreshed = snaps.iter().find(|t| t.terrain_id == fire_id).unwrap();
    assert_eq!(refreshed.logic_lifetime.as_ref().unwrap().elapsed, 0);
    assert_eq!(refreshed.logic_lifetime.as_ref().unwrap().limit, 80);
    assert!(
        snaps
            .iter()
            .any(|t| t.terrain_id == neighbor_oil && t.terrain_type == TerrainType::Oil),
        "refreshing an existing fire must not re-chain to neighboring oils"
    );
}
