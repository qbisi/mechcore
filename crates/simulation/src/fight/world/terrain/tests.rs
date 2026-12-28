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
              "world":{
                "tick_rate":20,"max_fight_ticks":200,"default_research_limit":1,
                "super_deployment":{"travel_time":1,"life_rate":1},
                "core_score_rates":{"support":1,"rebirth":1,"team_changed":1},
                "ground_fire":{"damage":3,"interval":0.2},
                "experience":{"assist_kill_exp_rate":1,"assist_exp_range":10},
                "tower_slots":["post","gate"],"tower_levels":[{"life":0,"loss_buff":"loss","duration":1}],
                "tower_destroyed_buff":{"divide":1,"additive":true,"affects_structures":true,
                    "move_speed_rate":0,"damage_rate":0,"amplify_damage_rate":0},
                "territories":[
                  {"main_region":1,"regions":[{"id":1,"x_min":-200,"y_min":-200,"width":400,"height":200},
                    {"id":3,"x_min":-250,"y_min":0,"width":50,"height":200},
                    {"id":4,"x_min":200,"y_min":0,"width":50,"height":200}]},
                  {"main_region":2,"regions":[{"id":2,"x_min":-200,"y_min":0,"width":400,"height":200},
                    {"id":3,"x_min":-250,"y_min":-200,"width":50,"height":200},
                    {"id":4,"x_min":200,"y_min":-200,"width":50,"height":200}]}],
                "towers":[{"team":0,"structure":"gate","x":-100,"z":-100},
                          {"team":1,"structure":"gate","x":100,"z":100},
                          {"team":0,"structure":"post","x":100,"z":-100},
                          {"team":1,"structure":"post","x":-100,"z":100}]
              },
              "maps":{"plain":{}},
              "modes":{"duel":{
                "economy":{"technology_repeat_step":1,"reinforce_decline":1,
                  "round_supply":{"first":10,"increase":10,"max":100}},
                "opening":{"default_scenario":"plain","starters":{},"specialist_groups":{},
                  "scenarios":{"plain":{"map":"plain","centers":[{"x":0,"y":-50},{"x":0,"y":-50}],
                    "core_hp":[100],"max_round":10}}},
                "reinforcements":{"ordinary_count":0,"unit_count":0,"cards":{},"unit_cards":[],"pools":{},"weights":{}}
              }},
              "structures":{"gate":{"kind":"tower","footprint":{"width":20,"depth":20},
                  "max_life":100,"exp":1,"radius":10,"collision_enabled":true},"post":{"kind":"tower","footprint":{"width":20,"depth":20},
                  "max_life":100,"exp":1,"radius":10,"collision_enabled":true}},
              "units":{"probe":{
                "deployable":true,"formation":{"members":1,"slot_size":20,"footprint":{"width":20,"depth":20}},
                "domain":"ground","size":"huge","max_life":100,"collision_radius":4,
                "move_speed":5,"rotate_speed":90,"has_body":true,"core_score":1,
                "rvo":{"outer_radius":5,"inner_radius":3,"size":"l","collider_priority":1,"priority":0.1},
                "experience":{"upgrade_exp":[10,20,30,40,50,60,70,80],"loot_exp":[1,2,3,4,5,6,7,8,9]},
                "skill_slots":{"main":{"order":0,"scheduling":{"kind":"primary"},
                  "topology":{"layout":"single","indices":[0]},"skill":{
                    "targeting":{"targets":{"ground":true,"air":false},"range":50,"attack_half_angle":90,"lock_target":true,"quick_switch_target":true},
                    "cadence":{"timing":{"interval":1}},"delivery":{"type":"projectile","speed":100},
                    "impact":{},"effects":{"on_hit":[{"type":"damage","amount":{"kind":"flat","value":1}}]}
                }}}
              }},
              "powers":{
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
blue:
  units: [{name: probe, index: 0, position: {x: 0, y: -20}}]
  battle_skills: [{name: mist, positions: [{x: 0, y: 20}]}]
red:
  units: [{name: probe, index: 0, position: {x: 0, y: -20}}]
  battle_skills:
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
fn half_range_index_still_reaches_oil_across_quadrants() {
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
    assert!(
        !ctrl
            .quadtree
            .query_rect(TargetActorRect {
                min_x: -3 * M,
                max_x: -M,
                min_z: 29 * M,
                max_z: 31 * M
            })
            .contains(&id)
    );
    sim.ignite_oils_in_circle(ObjectRef::new(ObjectKind::Unit, 1), 0, (-2 * M, 30 * M), M)
        .unwrap();
    assert_eq!(
        sim.terrains.snapshots().last().unwrap().terrain_type,
        TerrainType::Fire
    );
}

#[test]
fn extra_skill_projectile_impact_preserves_multi_round_oil() {
    let mut sim = field();
    let owner = FightActorRef::Unit(1);
    let base_attack = sim.actors[&1].rules.attack.clone();
    sim.extra_skills.insert(
        1,
        vec![crate::rules::ExtraSkillConfig {
            slot_id: "oil_launcher".to_owned(),
            order: 1,
            tech_id: None,
            emp_immune: false,
            attack: base_attack,
            direct_buff: None,
            spawn_terrain: Some(crate::rules::CompiledSkillTerrain {
                kind: TerrainKind::Oil,
                radius_q32: 5 * M,
                life_time_q32: None,
                fire_life_time_q32: Some(3 * M),
                rounds: 2,
                buff: None,
            }),
        }],
    );
    let skills = &mut sim.actors.get_mut(&1).unwrap().skills;
    skills.extras.push(skills.main.clone());
    let proj = crate::fight::combat::projectile::Projectile {
        hit_buildings: Vec::new(),
        id: 99,
        team: 0,
        owner: crate::fight::combat::projectile::ProjectileOwner::Actor {
            owner,
            skill_slot: 1,
        },
        target_kind: ObjectKind::Unit,
        target: 2,
        target_reach: crate::fight::Reach::Domain(UnitDomain::Ground),
        targetless: false,
        x: 0,
        y: 0,
        z: 0,
        x_q32: 0,
        y_q32: 0,
        z_q32: 0,
        cached_target_x: 0,
        cached_target_y: 0,
        cached_target_z: 0,
        cached_target_x_q32: 0,
        cached_target_y_q32: 0,
        cached_target_z_q32: 0,
        cached_target_radius: 0,
        speed: 100,
        life: 10,
        max_life: 10,
        interceptible: false,
        lock_target: false,
        offset_x_q32: 0,
        offset_z_q32: 0,
        climb_to_q32: None,
        move_range_q32: 50 * M,
        spawn_containing_shields: Vec::new(),
        last_step_q32: (0, 0, 0),
    };
    let mut events = Vec::new();
    sim.apply_extra_projectile_effects(
        &proj,
        SkillRef::extra(owner, 0),
        &crate::fight::combat::damage::Struck::default(),
        &mut events,
    )
    .unwrap();
    let spawned = sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.position.x == 0 && t.position.z == 0)
        .expect("extra skill spawned oil");
    assert_eq!(spawned.terrain_type, TerrainType::Oil);
    assert_eq!(spawned.remaining_rounds, Some(2));
    sim.clear_terrains_as_the_fight_ends();
    let retained = sim
        .terrains
        .snapshots()
        .into_iter()
        .find(|t| t.terrain_id == spawned.terrain_id)
        .expect("multi-round extra-skill oil survives first fight end");
    assert_eq!(retained.remaining_rounds, Some(1));
}

#[test]
fn extra_skill_slot_refuses_unsupported_modifier_policies() {
    use mechcore_modpack::skills::{
        AttributeChannelScope, ModifierPolicyPatch, ModifierPolicySpec, ModifierPreset,
        RangeChannelScope, RangeSource, SlotPolicySpec, SlotScheduling,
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
        range_source: Some(RangeSource::Own),
    });
    crate::rules::compile_extra_skill_slot(&sim.document, "probe", "aux", &slot, None, false)
        .unwrap();

    // Unsupported presets and explicit patches fail closed.
    for bad_policy in [
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Main)),
            range_source: None,
        },
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Preset(ModifierPreset::Isolated)),
            range_source: None,
        },
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
                attributes: Some(AttributeChannelScope::Main),
                ..Default::default()
            })),
            range_source: None,
        },
        SlotPolicySpec {
            modifiers: Some(ModifierPolicySpec::Explicit(ModifierPolicyPatch {
                range_channel: Some(RangeChannelScope::Main),
                ..Default::default()
            })),
            range_source: None,
        },
    ] {
        slot.policy = Some(bad_policy);
        assert!(
            crate::rules::compile_extra_skill_slot(
                &sim.document,
                "probe",
                "aux",
                &slot,
                None,
                false
            )
            .is_err()
        );
    }
}
