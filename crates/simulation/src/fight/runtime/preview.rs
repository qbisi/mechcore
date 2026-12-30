//! A deployment observation initialized by the simulator, without a logic tick.
use super::*;
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PreviewRelation {
    pub(crate) object: String,
    pub(crate) in_range: u32,
    pub(crate) out_of_range: u32,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PreviewAttackRelation {
    pub(crate) object: String,
    pub(crate) via_lock: String,
    pub(crate) redirected_by: Option<&'static str>,
    pub(crate) in_range: u32,
    pub(crate) out_of_range: u32,
}

#[derive(Debug, Serialize)]
pub(crate) struct PreviewObject {
    pub(crate) id: String,
    pub(crate) kind: &'static str,
    pub(crate) side: &'static str,
    pub(crate) index: Option<i32>,
    pub(crate) name: String,
    pub(crate) lock_basis: &'static str,
    /// Exact member-level initialization values; formation members can differ.
    pub(crate) members: Vec<Value>,
    pub(crate) locks: Vec<PreviewRelation>,
    pub(crate) locked_by: Vec<PreviewRelation>,
    pub(crate) attacks: Vec<PreviewAttackRelation>,
    pub(crate) attacked_by: Vec<PreviewAttackRelation>,
}

#[derive(Debug, Serialize)]
pub(crate) struct DeploymentPreview {
    pub(crate) seed: i32,
    pub(crate) seed_source: &'static str,
    pub(crate) boundary: &'static str,
    pub(crate) tick: u64,
    pub(crate) objects: Vec<PreviewObject>,
}

impl DeploymentPreview {
    /// Each member already owns its JSON, including all of its skills.
    /// Serialize the small headers and relations and move the members in.
    pub(in crate::fight) fn into_value(mut self) -> Value {
        let objects = std::mem::take(&mut self.objects)
            .into_iter()
            .map(|mut object| {
                let members = std::mem::take(&mut object.members);
                let mut value = json!(object);
                value["members"] = Value::Array(members);
                value
            })
            .collect();
        let mut value = json!(self);
        value["objects"] = Value::Array(objects);
        value
    }
}

fn side(team: u32) -> &'static str {
    match team {
        0 => "blue",
        1 => "red",
        _ => "neutral",
    }
}

#[allow(
    clippy::cast_precision_loss,
    reason = "preview converts fixed point to model/display floats"
)]
fn q(value: i64) -> f64 {
    value as f64 / Q32_ONE as f64
}

fn position(p: QVec3, team: u32) -> Value {
    let sign = if team == 1 { -1.0 } else { 1.0 };
    json!({"x":q(p.x)*sign,"y":q(p.z)*sign,"height":q(p.y)})
}

fn object(
    id: String,
    kind: &'static str,
    team: u32,
    index: Option<i32>,
    name: String,
) -> PreviewObject {
    PreviewObject {
        id,
        kind,
        side: side(team),
        index,
        name,
        lock_basis: "none",
        members: Vec::new(),
        locks: Vec::new(),
        locked_by: Vec::new(),
        attacks: Vec::new(),
        attacked_by: Vec::new(),
    }
}

fn relation(rows: &mut Vec<PreviewRelation>, target: &str, in_range: bool) {
    let at = rows
        .iter()
        .position(|r| r.object == target)
        .unwrap_or_else(|| {
            rows.push(PreviewRelation {
                object: target.into(),
                in_range: 0,
                out_of_range: 0,
            });
            rows.len() - 1
        });
    if in_range {
        rows[at].in_range += 1;
    } else {
        rows[at].out_of_range += 1;
    }
}

/// Initializes native preparation and uses existing selectors for the forecast.
#[allow(
    clippy::too_many_lines,
    reason = "projects each native object kind without running combat"
)]
pub(crate) fn preview(
    layout: &CompiledLayout,
    original: &mechcore_document::Layout,
    catalog: &crate::SimulationCatalog,
    seed: i32,
    seed_source: &'static str,
) -> Result<DeploymentPreview> {
    let mut simulation = Simulation::new_unprepared_with_catalog(layout, catalog, seed)?;
    simulation.prepare_and_enter_fight()?;
    // Constructions have no deployment presearch lock; forecast their initial
    // target search at these frozen positions using the shared selector.
    let order = simulation.target_search_order();
    let firing = simulation
        .constructions
        .active
        .iter()
        .filter(|(_, c)| c.searches)
        .map(|(&id, _)| id)
        .collect::<Vec<_>>();
    for id in firing {
        simulation.search_skill_lock_target(SkillRef::main(FightActorRef::Building(id)), &order)?;
    }
    let mut objects = BTreeMap::<String, PreviewObject>::new();
    let mut identities = BTreeMap::<FightActorRef, String>::new();
    let mut shield_identities = BTreeMap::<u64, String>::new();
    let mut edges = Vec::<(String, FightActorRef, bool)>::new();
    let mut attack_owners = Vec::new();
    for (&id, actor) in &simulation.actors {
        let p = &actor.placement;
        let key = format!("{}/unit/{}", side(p.team), p.formation_index);
        identities.insert(FightActorRef::Unit(id), key.clone());
        let node = objects.entry(key.clone()).or_insert_with(|| {
            object(
                key.clone(),
                "formation",
                p.team,
                Some(p.formation_index),
                p.type_name.clone(),
            )
        });
        node.lock_basis = "deployment_presearch";
        let state = simulation.unit_snapshot(id);
        let mut skills = Vec::with_capacity(state.skills.len());
        for snapshot in &state.skills {
            let slot = usize::from(snapshot.skill_slot);
            let (owner, _) = actor.skills.at_slot(slot);
            let skill_ref = SkillRef {
                owner: FightActorRef::Unit(id),
                slot: owner,
            };
            let attacker = simulation.skill_attacker(skill_ref);
            skills.push(json!({"slot":snapshot.skill_slot,"enabled":snapshot.enabled.is_some(),
                "attack_damage":snapshot.enabled.as_ref().map(|s|s.attack_damage),
                "attack_range":snapshot.enabled.as_ref().map(|s|q(s.attack_range)),
                "splash_radius":snapshot.enabled.as_ref().map(|s|q(s.splash_range)),
                "attack_interval":attacker.as_ref().map(|a|q(a.attack_interval_q32)),
                "min_range":attacker.as_ref().map(|a|q(space_to_q32(a.min_range))),
                "targets":attacker.as_ref().map(|a|json!({"ground":a.targets.ground,"air":a.targets.air}))}));
        }
        let travelling = simulation.is_travelling(id);
        let mut member = json!({"unit_id":id,"position":position(state.position,p.team),
            "level":p.level,"domain":state.domain,"travelling":travelling,
            "life":state.life,"personal_shield":state.personal_shield,
            "move_speed":q(state.move_speed),"collision_radius":q(state.collision_radius),
            "attack_damage_ground":actor.stats.attack_damage_against(UnitDomain::Ground),
            "attack_damage_air":actor.stats.attack_damage_against(UnitDomain::Air),
            "attack_range_ground":q(actor.stats.attack_range_q32_against(UnitDomain::Ground)),
            "attack_range_air":q(actor.stats.attack_range_q32_against(UnitDomain::Air)),
            "damage_reduction_per_hit":0,"targetable":state.targetable,
            "visibility":state.visibility});
        member["skills"] = Value::Array(skills);
        node.members.push(member);
        // Travelling units are not active target-search owners until arrival.
        if !travelling && let Some(target) = actor.skills.main.lock_target {
            attack_owners.push((key.clone(), SkillRef::main(FightActorRef::Unit(id)), target));
            edges.push((
                key,
                target,
                simulation.target_in_attack_range(SkillRef::main(FightActorRef::Unit(id)), target),
            ));
        }
    }
    for building in &simulation.buildings {
        let structure = layout.structures.iter().find(|s| {
            s.team == building.team_id
                && space_to_q32(s.x) == building.position.x
                && space_to_q32(s.z) == building.position.z
                && s.building_type_id == building.building_type_id
        });
        let interceptor = layout.interceptors.iter().find(|i| {
            i.team == building.team_id
                && space_to_q32(i.x) == building.position.x
                && space_to_q32(i.z) == building.position.z
                && i.building_type_id == building.building_type_id
        });
        let (key, kind, index, name) = if let Some(s) = structure {
            let input = if s.team == 0 {
                &original.blue
            } else {
                &original.red
            };
            let stated = &input.constructions[s.group];
            (
                format!("{}/construction/{}", side(s.team), stated.index),
                "construction",
                Some(stated.index),
                stated.type_name.clone(),
            )
        } else if let Some(i) = interceptor {
            (
                format!("{}/contraption/{}", side(i.team), i.contraption_index),
                "contraption",
                Some(i.contraption_index),
                i.name.clone(),
            )
        } else {
            let name = simulation
                .towers
                .config
                .building_name(building.building_type_id)
                .map_or_else(
                    || format!("building_type_{}", building.building_type_id),
                    str::to_owned,
                );
            (
                format!("{}/building/{name}", side(building.team_id)),
                "building",
                None,
                name,
            )
        };
        identities.insert(FightActorRef::Building(building.building_id), key.clone());
        let node = objects
            .entry(key.clone())
            .or_insert_with(|| object(key.clone(), kind, building.team_id, index, name));
        let owner = FightActorRef::Building(building.building_id);
        let attacker = simulation.attacker(owner);
        if simulation
            .constructions
            .active
            .get(&building.building_id)
            .is_some_and(|c| c.searches)
        {
            node.lock_basis = "initial_search_forecast";
        }
        let interception = interceptor.map(|i| {
            json!({
                "attack": i.intercept.attack,
                "min_range": q(i.intercept.range_min_q32),
                "max_range": q(i.intercept.range_max_q32),
            })
        });
        node.members.push(json!({"building_id":building.building_id,"position":position(building.position,building.team_id),
            "life":building.life,"targetable":building.targetable,
            "attack_damage":attacker.as_ref().map(|a|a.attack_damage),
            "attack_range":attacker.as_ref().map(|a|q(space_to_q32(a.attack_range))),
            "min_range":attacker.as_ref().map(|a|q(space_to_q32(a.min_range))),
            "attack_interval":attacker.as_ref().map(|a|q(a.attack_interval_q32)),
            "interception":interception}));
        if let Some(c) = simulation.constructions.active.get(&building.building_id)
            && let Some(target) = c.skills.main.lock_target
        {
            if node.lock_basis == "initial_search_forecast" {
                attack_owners.push((key.clone(), SkillRef::main(owner), target));
            }
            edges.push((
                key,
                target,
                simulation.target_in_attack_range(SkillRef::main(owner), target),
            ));
        }
    }
    for missile in &layout.missiles {
        let key = format!(
            "{}/contraption/{}",
            side(missile.team),
            missile.contraption_index
        );
        let node = objects.entry(key.clone()).or_insert_with(|| {
            object(
                key.clone(),
                "contraption",
                missile.team,
                Some(missile.contraption_index),
                missile.name.clone(),
            )
        });
        node.lock_basis = "initial_trigger_forecast";
        node.members.push(json!({
            "position": position(
                QVec3 {
                    x: missile.x_q32,
                    y: 0,
                    z: missile.z_q32,
                },
                missile.team,
            ),
            "trigger_range": q(missile.trigger_range_q32),
            "attack_damage": missile.damage,
            "splash_radius": q(space_to_q32(missile.splash_radius)),
        }));
        if let Some(target) = simulation.find_missile_target(
            missile.team,
            missile.x_q32,
            missile.z_q32,
            missile.trigger_range_q32,
        ) {
            edges.push((key, target, true));
        }
    }
    for shield in simulation.shields.snapshots() {
        let contraption_index = simulation
            .shields
            .get(shield.shield_id)
            .and_then(|entry| entry.contraption_index);
        let (key, index, name) = if let Some(idx) = contraption_index {
            let input = if shield.team_id == 0 {
                &original.blue
            } else {
                &original.red
            };
            let name = input
                .contraptions
                .iter()
                .find(|c| c.index == idx)
                .map_or_else(|| "shield".to_owned(), |c| c.type_name.clone());
            (
                format!("{}/contraption/{idx}", side(shield.team_id)),
                Some(idx),
                name,
            )
        } else {
            (
                format!("shield/{}", shield.shield_id),
                None,
                "shield".to_owned(),
            )
        };
        shield_identities.insert(shield.shield_id, key.clone());
        let node = objects
            .entry(key.clone())
            .or_insert_with(|| object(key, "shield", shield.team_id, index, name));
        node.members.push(json!({
            "shield_id": shield.shield_id,
            "position": position(shield.position, shield.team_id),
            "energy": shield.energy,
            "radius": q(shield.radius),
            "active": shield.active,
            "source_kind": shield.source_kind,
        }));
    }
    for (source, skill, lock) in attack_owners {
        // Forecast obstructing wall and shield redirection without altering combat state.
        let wall = simulation.wall_in_the_way(skill, None, lock);
        let (destination, redirected_by, in_range) = if let Some(wall) = wall {
            let target = FightActorRef::Building(wall);
            (
                &identities[&target],
                Some("wall"),
                simulation.target_in_attack_range(skill, target),
            )
        } else if let Some(shield_id) = simulation.blocking_shield_for_skill(skill, None, lock) {
            (
                shield_identities
                    .get(&shield_id)
                    .ok_or_else(|| Error::new("preview blocking shield has no object identity"))?,
                Some("shield"),
                simulation.skill_shield_in_attack_range(skill, None, shield_id, Some(lock)),
            )
        } else {
            (
                &identities[&lock],
                None,
                simulation.target_in_attack_range(skill, lock),
            )
        };
        let via_lock = &identities[&lock];
        attack_relation(
            &mut objects.get_mut(&source).expect("owner exists").attacks,
            destination,
            via_lock,
            redirected_by,
            in_range,
        );
        attack_relation(
            &mut objects
                .get_mut(destination)
                .expect("target exists")
                .attacked_by,
            &source,
            via_lock,
            redirected_by,
            in_range,
        );
    }
    for (source, target, in_range) in edges {
        let destination = identities
            .get(&target)
            .ok_or_else(|| Error::new("preview target has no object identity"))?;
        relation(
            &mut objects
                .get_mut(&source)
                .expect("preview owner exists")
                .locks,
            destination,
            in_range,
        );
        relation(
            &mut objects
                .get_mut(destination)
                .expect("preview target exists")
                .locked_by,
            &source,
            in_range,
        );
    }
    for node in objects.values_mut() {
        node.locks.sort_by(|a, b| a.object.cmp(&b.object));
        node.locked_by.sort_by(|a, b| a.object.cmp(&b.object));
        node.attacks.sort_by(|a, b| {
            (&a.object, &a.via_lock, a.redirected_by).cmp(&(
                &b.object,
                &b.via_lock,
                b.redirected_by,
            ))
        });
        node.attacked_by.sort_by(|a, b| {
            (&a.object, &a.via_lock, a.redirected_by).cmp(&(
                &b.object,
                &b.via_lock,
                b.redirected_by,
            ))
        });
    }
    Ok(DeploymentPreview {
        seed,
        seed_source,
        boundary: "fight_start_presearch",
        tick: simulation.step_now,
        objects: objects.into_values().collect(),
    })
}

fn attack_relation(
    rows: &mut Vec<PreviewAttackRelation>,
    object: &str,
    via_lock: &str,
    redirected_by: Option<&'static str>,
    in_range: bool,
) {
    let index = rows
        .iter()
        .position(|r| {
            r.object == object && r.via_lock == via_lock && r.redirected_by == redirected_by
        })
        .unwrap_or_else(|| {
            rows.push(PreviewAttackRelation {
                object: object.into(),
                via_lock: via_lock.into(),
                redirected_by,
                in_range: 0,
                out_of_range: 0,
            });
            rows.len() - 1
        });
    if in_range {
        rows[index].in_range += 1;
    } else {
        rows[index].out_of_range += 1;
    }
}

#[cfg(test)]
mod tests {
    use mechcore_modpack::pack_rules::{self, EquipmentSpec, SpecialistSpec, StructureSpec};

    use super::*;
    use crate::test_support::{LayoutDraft, PackDraft, sandbox_catalog};

    fn preview_on(catalog: &crate::SimulationCatalog, yaml: &str) -> Result<DeploymentPreview> {
        let original = catalog
            .document
            .parse_layout_yaml(yaml.as_bytes())
            .map_err(Error::new)?;
        let (layout_seed, layout) =
            crate::layout::compile_deployment(original.clone(), catalog, true)?;
        let seed = layout_seed.unwrap_or(1);
        super::preview(&layout, &original, catalog, seed, "layout")
    }

    fn multi_layout() -> LayoutDraft {
        LayoutDraft::new()
            .seed(42)
            .blue("trooper", 5, -50)
            .blue("sniper", 100, -50)
            .red("brawler", -45, -55)
            .red("brawler", 45, -55)
    }

    #[test]
    fn formation_graph_keeps_multiple_targets_ranges_and_reverse_edges() {
        let catalog = sandbox_catalog();
        let yaml = multi_layout().to_yaml();
        let result = preview_on(catalog, &yaml).unwrap();
        assert_eq!(result.tick, 0);
        let troopers = result
            .objects
            .iter()
            .find(|o| o.id == "blue/unit/0")
            .unwrap();
        assert_eq!(troopers.members.len(), 12);
        assert!(troopers.locks.len() >= 2, "{:?}", troopers.locks);
        assert!(troopers.locks.iter().any(|r| r.out_of_range > 0));
        let sniper = result
            .objects
            .iter()
            .find(|o| o.id == "blue/unit/1")
            .unwrap();
        assert!(sniper.locks.iter().any(|r| r.in_range > 0));
        for source in &result.objects {
            for edge in &source.locks {
                let target = result.objects.iter().find(|o| o.id == edge.object).unwrap();
                let reverse = target
                    .locked_by
                    .iter()
                    .find(|r| r.object == source.id)
                    .unwrap();
                assert_eq!(
                    (edge.in_range, edge.out_of_range),
                    (reverse.in_range, reverse.out_of_range)
                );
            }
        }
        assert_eq!(
            result.into_value(),
            serde_json::to_value(preview_on(catalog, &yaml).unwrap()).unwrap()
        );
    }

    #[test]
    fn effective_properties_include_equipment_effects_without_moving_members() {
        let catalog = sandbox_catalog();
        let base_yaml = multi_layout().to_yaml();
        let base = preview_on(catalog, &base_yaml).unwrap();
        let buffed_yaml = LayoutDraft::new()
            .seed(42)
            .blue("trooper", 5, -50)
            .blue_opts("sniper", 100, -50, "equipments: [range_optic]")
            .red("brawler", -45, -55)
            .red("brawler", 45, -55)
            .to_yaml();
        let buffed = preview_on(catalog, &buffed_yaml).unwrap();
        let a = &base
            .objects
            .iter()
            .find(|o| o.id == "blue/unit/1")
            .unwrap()
            .members[0];
        let b = &buffed
            .objects
            .iter()
            .find(|o| o.id == "blue/unit/1")
            .unwrap()
            .members[0];
        assert_eq!(a["position"], b["position"]);
        assert!(
            b["attack_range_ground"].as_f64().unwrap() > a["attack_range_ground"].as_f64().unwrap()
        );

        let parsed = catalog
            .document
            .parse_layout_yaml(base_yaml.as_bytes())
            .unwrap();
        let (_, layout) = crate::layout::compile_deployment(parsed, catalog, true).unwrap();
        let mut simulation = Simulation::new_unprepared_with_catalog(&layout, catalog, 42).unwrap();
        simulation.prepare_and_enter_fight().unwrap();
        for member in &base
            .objects
            .iter()
            .find(|o| o.id == "blue/unit/0")
            .unwrap()
            .members
        {
            let id = member["unit_id"].as_u64().unwrap();
            let actual = simulation.unit_snapshot(id);
            assert_eq!(member["life"], serde_json::to_value(actual.life).unwrap());
            assert_eq!(
                member["position"],
                position(actual.position, actual.team_id)
            );
        }
    }

    #[test]
    fn deployment_preview_reports_wall_redirection_and_turret_initial_search() {
        let mut draft = PackDraft::sandbox();
        draft.rules_mut(|rules| {
            let turret: StructureSpec = serde_json::from_str(
                r#"{
                    "kind": "fortification",
                    "footprint": {"width": 20, "depth": 20},
                    "segment_offsets": [0],
                    "recovers": 100,
                    "max_life": 3650,
                    "rotate_speed": 120,
                    "exp": 60,
                    "collider_priority": 9,
                    "radius": 12,
                    "affected_by_tower_buff": true,
                    "enable_search_target": true,
                    "skill_slots": {
                        "main": {
                            "order": 0,
                            "scheduling": {"kind": "primary"},
                            "topology": {"layout": "standalone", "indices": [0], "per_skill": 1},
                            "skill": {
                                "targeting": {"targets": {"ground": true, "air": false}, "range": 115, "attack_half_angle": 20, "lock_target": true, "quick_switch_target": true},
                                "cadence": {"timing": {"interval": 0.3, "interval_offset": 0.1}, "magazine": {"capacity": 10, "reload": 2.5}},
                                "delivery": {"type": "projectile", "speed": 400},
                                "impact": {"splash_radius": 10},
                                "effects": {"on_hit": [{"type": "damage", "amount": {"kind": "flat", "value": 82}}]}
                            }
                        }
                    }
                }"#,
            )
            .unwrap();
            rules.structures.insert("sentry_turret".to_owned(), turret);
        });
        let catalog = draft.compile();
        let yaml = LayoutDraft::new()
            .seed(42)
            .blue("sniper", -140, -30)
            .blue("guardian", 140, -30)
            .red("guardian", 140, -100)
            .red_construction("{name: defensive_wall, index: 0, position: {x: 140, y: -55}}")
            .red_construction("{name: sentry_turret, index: 1, position: {x: -140, y: -60}}")
            .to_yaml();
        let result = preview_on(&catalog, &yaml).unwrap();
        let sniper = result
            .objects
            .iter()
            .find(|o| o.id == "blue/unit/0")
            .unwrap();
        assert!(
            sniper.attacks.iter().any(|edge| {
                edge.object == "red/construction/0"
                    && edge.via_lock == "red/unit/0"
                    && edge.redirected_by == Some("wall")
                    && edge.in_range == 1
            }),
            "expected wall redirection in {:?}",
            sniper.attacks
        );
        let wall = result
            .objects
            .iter()
            .find(|o| o.id == "red/construction/0")
            .unwrap();
        assert_eq!(wall.kind, "construction");
        assert_eq!(wall.lock_basis, "none");
        assert_eq!(wall.members.len(), 5);
        assert!(wall.attacked_by.iter().any(|edge| {
            edge.object == "blue/unit/0"
                && edge.via_lock == "red/unit/0"
                && edge.redirected_by == Some("wall")
        }));

        let turret = result
            .objects
            .iter()
            .find(|o| o.id == "red/construction/1")
            .unwrap();
        assert_eq!(turret.kind, "construction");
        assert_eq!(turret.lock_basis, "initial_search_forecast");
        assert_eq!(turret.members.len(), 1);
        assert_eq!(turret.locks.len(), 1);
        assert_eq!(turret.locks[0].object, "blue/unit/1");
        assert_eq!(turret.locks[0].in_range, 1);
        assert_eq!(turret.attacks.len(), 1);
        assert_eq!(turret.attacks[0].object, "blue/unit/1");
        assert_eq!(turret.attacks[0].redirected_by, None);
    }

    #[test]
    fn deployment_preview_reports_shields_and_shield_redirection() {
        let mut draft = PackDraft::sandbox();
        draft.rules_mut(|rules| {
            let boost: SpecialistSpec = serde_json::from_str(
                r#"{"effects":[{"type":"stat_modifiers","shield_energy_rate":0.4}]}"#,
            )
            .unwrap();
            rules.specialists.insert("shield_boost".to_owned(), boost);
            let barrier: EquipmentSpec = serde_json::from_str(
                r#"{"effects":[{"type":"shield","kind":"carried_dome","radius":65,"energy":60000,"priority":1}]}"#,
            )
            .unwrap();
            rules.equipments.insert("barrier".to_owned(), barrier);
        });
        let catalog = draft.compile();
        let yaml = LayoutDraft::new()
            .seed(42)
            .blue("sniper", 0, -30)
            .blue_opts("guardian", -140, -50, "equipments: [barrier]")
            .red_raw("officers: [shield_boost]")
            .red_contraption("{name: shield, index: 2, position: {x: 0, y: -100}}")
            .red("sniper", 0, -100)
            .to_yaml();
        let result = preview_on(&catalog, &yaml).unwrap();
        let contraption = result
            .objects
            .iter()
            .find(|o| o.id == "red/contraption/2")
            .expect("contraption shield projected");
        assert_eq!(contraption.kind, "shield");
        assert_eq!(contraption.side, "red");
        assert_eq!(contraption.index, Some(2));
        assert_eq!(contraption.name, "shield");
        assert_eq!(contraption.lock_basis, "none");
        assert_eq!(contraption.locks.len(), 0);
        assert_eq!(contraption.attacks.len(), 0);
        assert_eq!(contraption.members.len(), 1);
        assert_eq!(contraption.members[0]["energy"]["maximum"], 55_999);
        assert_eq!(contraption.members[0]["radius"], 70.0);
        assert_eq!(contraption.members[0]["active"], true);
        assert_eq!(contraption.members[0]["source_kind"], "contraption");

        let carried = result
            .objects
            .iter()
            .find(|o| o.kind == "shield" && o.index.is_none())
            .expect("carried barrier projected");
        assert!(carried.id.starts_with("shield/"));
        assert_eq!(carried.side, "blue");
        assert_eq!(carried.lock_basis, "none");
        assert_eq!(carried.members.len(), 1);
        assert_eq!(carried.members[0]["energy"]["maximum"], 60_000);
        assert_eq!(carried.members[0]["radius"], 65.0);
        assert_eq!(carried.members[0]["source_kind"], "owner_advanced");

        let sniper = result
            .objects
            .iter()
            .find(|o| o.id == "blue/unit/0")
            .unwrap();
        assert!(
            sniper.attacks.iter().any(|edge| {
                edge.object == "red/contraption/2"
                    && edge.via_lock == "red/unit/0"
                    && edge.redirected_by == Some("shield")
                    && edge.in_range == 1
            }),
            "expected shield redirection in {:?}",
            sniper.attacks
        );
        assert!(contraption.attacked_by.iter().any(|edge| {
            edge.object == "blue/unit/0"
                && edge.via_lock == "red/unit/0"
                && edge.redirected_by == Some("shield")
                && edge.in_range == 1
        }));
    }

    #[test]
    fn preview_includes_missiles_with_trigger_forecast_and_interceptor_ranges() {
        let mut draft = PackDraft::sandbox();
        draft.rules_mut(|rules| {
            rules.specialists.insert(
                "boosted_mines".to_owned(),
                pack_rules::SpecialistSpec {
                    opening_core_hp: None,
                    card: None,
                    economy: None,
                    filter: None,
                    deferred: false,
                    effects: vec![pack_rules::Effect::StatModifiers(
                        pack_rules::StatModifiersEffect {
                            mine_damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(2.0)),
                            ..pack_rules::StatModifiersEffect::default()
                        },
                    )],
                },
            );
        });
        let catalog = draft.compile();
        let yaml = LayoutDraft::new()
            .seed(42)
            .blue_raw("officers: [boosted_mines]")
            .blue("sniper", 0, -150)
            .blue_contraption("{name: missile, index: 0, position: {x: 0, y: -10}}")
            .blue_contraption("{name: missile, index: 1, position: {x: -150, y: -180}}")
            .blue_contraption("{name: interceptor, index: 2, position: {x: 5, y: -75}}")
            .red("guardian", 0, -30)
            .to_yaml();
        let result = preview_on(&catalog, &yaml).unwrap();
        let by_id = |id: &str| result.objects.iter().find(|o| o.id == id).unwrap();

        let near_missile = by_id("blue/contraption/0");
        assert_eq!(
            (
                near_missile.kind,
                near_missile.side,
                near_missile.index,
                near_missile.lock_basis
            ),
            ("contraption", "blue", Some(0), "initial_trigger_forecast")
        );
        assert_eq!(near_missile.name, "missile");
        assert_eq!(near_missile.members.len(), 1);
        assert_eq!(
            near_missile.members[0],
            json!({
                "position": {"x": 0.0, "y": -10.0, "height": 0.0},
                "trigger_range": 120.0,
                "attack_damage": 15_000,
                "splash_radius": 40.0,
            })
        );
        assert_eq!(near_missile.locks.len(), 1);
        assert_eq!(near_missile.locks[0].object, "red/unit/0");
        assert_eq!(
            (
                near_missile.locks[0].in_range,
                near_missile.locks[0].out_of_range
            ),
            (1, 0)
        );
        assert_eq!(near_missile.attacks.len(), 0);
        assert!(by_id("red/unit/0").locked_by.iter().any(|edge| {
            edge.object == "blue/contraption/0" && edge.in_range == 1 && edge.out_of_range == 0
        }));

        let far_missile = by_id("blue/contraption/1");
        assert_eq!(far_missile.lock_basis, "initial_trigger_forecast");
        assert_eq!((far_missile.locks.len(), far_missile.attacks.len()), (0, 0));

        let interceptor = by_id("blue/contraption/2");
        assert_eq!(
            (interceptor.kind, interceptor.lock_basis),
            ("contraption", "none")
        );
        assert_eq!(
            interceptor.members[0]["interception"],
            json!({"attack": 60_000, "min_range": 25.0, "max_range": 150.0})
        );
        assert_eq!((interceptor.locks.len(), interceptor.attacks.len()), (0, 0));

        let tower = result
            .objects
            .iter()
            .find(|o| o.kind == "building")
            .unwrap();
        assert_eq!(tower.members[0]["interception"], Value::Null);
    }
}
