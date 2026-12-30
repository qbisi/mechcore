//! Compilation and fail-closed validation of deployed fortification structures.
//!
//! Reads [`mechcore_modpack::pack_rules::StructureSpec::Fortification`] rows
//! directly from `ModPack` v2 `CompiledCatalog` by canonical slug: multi-segment
//! geometry comes from `segment_offsets`, and armed turret skills compile
//! through the shared [`crate::rules::attack_config_from_slot_and_skill`]
//! pipeline with optional magazine support.

use std::collections::BTreeMap;

use mechcore_document::{CompiledCatalog, NativeFormation, Placement};
use mechcore_modpack::pack_rules as pr;

use crate::{
    Error, Result,
    rules::{
        AttackConfig, AttackPath, CONSTRUCTION_BUILDING_TYPE, SPACE_UNITS_PER_METER_SCALE,
        WeaponLayout, attack_config_from_slot_and_skill, quantize_millidegrees,
        quantize_signed_space, quantize_space,
    },
};

/// One deployed battlefield building block emitted from a fortification
/// placement.
///
/// All spatial quantities use kernel space units (millimetres) so structures
/// and map towers enter the combat building table uniformly.
#[derive(Debug, Clone)]
pub(crate) struct StructureBlock {
    pub(crate) name: String,
    pub(crate) placement_index: i32,
    pub(crate) team: u32,
    pub(crate) building_type_id: u32,
    pub(crate) x: i64,
    pub(crate) z: i64,
    /// Collision radius in space units.
    pub(crate) radius: i64,
    pub(crate) life: i64,
    /// Per-side placement ordinal grouping all segments from one placement for
    /// identities and combined damage statistics.
    pub(crate) group: usize,
    /// Experience awarded when this block is destroyed.
    pub(crate) exp: i64,
    /// Whether enemy target selectors may acquire this block as a normal target.
    pub(crate) searchable: bool,
    /// RVO avoidance layer priority used by opposing units.
    pub(crate) collider_priority: i32,
    /// Whether this structure blocks line of fire and is passable by friendly
    /// units.
    pub(crate) enable_block: bool,
    /// Whether tower-destruction debuffs apply to this structure.
    pub(crate) tower_buff: bool,
    /// Weapon turn speed in millidegrees per second.
    pub(crate) rotate_speed_mdeg: i64,
    /// Inline weapon configuration when this structure fires.
    pub(crate) skill: Option<AttackConfig>,
    /// Pre-compiled structure behavior state machines (e.g. magazine reload).
    pub(crate) behaviors: Vec<mechcore_modpack::CompiledBehavior>,
}

#[derive(Debug, Clone)]
struct CompiledFortification {
    segment_offsets_space: Vec<i64>,
    radius: i64,
    max_life: i64,
    exp: i64,
    searchable: bool,
    collider_priority: i32,
    enable_block: bool,
    tower_buff: bool,
    rotate_speed_mdeg: i64,
    skill: Option<(String, AttackConfig)>,
    behaviors: Vec<mechcore_modpack::CompiledBehavior>,
    extra_skill_slots: usize,
}

/// Compiled fortification catalog entries keyed by canonical structure slug.
#[derive(Debug, Clone)]
pub(crate) struct StructureConfigs {
    fortifications: BTreeMap<String, CompiledFortification>,
}

impl StructureConfigs {
    /// Compiles every [`pr::StructureSpec::Fortification`] entry declared in
    /// `doc.rules.structures`.
    ///
    /// # Errors
    ///
    /// Returns an error if any numeric field fails kernel quantization or if a
    /// fortification skill fails shared [`AttackConfig`] validation.
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Result<Self> {
        let mut fortifications = BTreeMap::new();
        for (slug, spec) in &doc.rules.structures {
            let pr::StructureSpec::Fortification {
                segment_offsets,
                max_life,
                rotate_speed,
                exp,
                collider_priority,
                radius,
                enable_block,
                affected_by_tower_buff,
                enable_search_target,
                skill_slots,
                behaviors,
                ..
            } = spec
            else {
                continue;
            };
            if *max_life <= 0 {
                return Err(Error::new(format!(
                    "structure {slug:?} max_life must be positive"
                )));
            }
            if !(1..=16).contains(collider_priority) {
                return Err(Error::new(format!(
                    "structure {slug:?} collider_priority {collider_priority} is outside 1..=16"
                )));
            }
            let radius = quantize_space(*radius, "structure.radius", false)?;
            let rotate_speed_mdeg =
                quantize_millidegrees(*rotate_speed, "structure.rotate_speed", true)?;
            let segment_offsets_space = segment_offsets
                .iter()
                .map(|&offset| quantize_signed_space(offset, "structure.segment_offsets"))
                .collect::<Result<Vec<_>>>()?;

            let skill = if skill_slots.len() == 1 {
                let (slot_id, slot) = skill_slots.iter().next().expect("checked len == 1");
                let inline = slot.skill.as_ref().ok_or_else(|| {
                    Error::new(format!(
                        "structure {slug:?} skill slot {slot_id:?} is missing an inline skill"
                    ))
                })?;
                let attack = attack_config_from_slot_and_skill(doc, slug, None, slot, inline)?;
                attack.validate()?;
                Some((slot_id.clone(), attack))
            } else {
                None
            };

            let compiled_behaviors = behaviors
                .iter()
                .enumerate()
                .map(|(behavior_index, _)| {
                    doc.behaviors
                        .get(&mechcore_modpack::BehaviorOwnerKey::Structure {
                            slug: slug.clone(),
                            behavior_index,
                        })
                        .cloned()
                        .ok_or_else(|| {
                            Error::new(format!(
                                "structure {slug:?} behavior[{behavior_index}] missing compiled machine"
                            ))
                        })
                })
                .collect::<Result<Vec<_>>>()?;
            fortifications.insert(
                slug.clone(),
                CompiledFortification {
                    segment_offsets_space,
                    radius,
                    max_life: *max_life,
                    exp: *exp,
                    searchable: *enable_search_target,
                    collider_priority: *collider_priority,
                    enable_block: *enable_block,
                    tower_buff: *affected_by_tower_buff,
                    rotate_speed_mdeg,
                    skill,
                    behaviors: compiled_behaviors,
                    extra_skill_slots: skill_slots.len().saturating_sub(1),
                },
            );
        }
        Ok(Self { fortifications })
    }

    /// Expands one validated layout fortification placement into its
    /// world-space [`StructureBlock`] entries.
    ///
    /// # Errors
    ///
    /// Fails closed if the placement is not a fortification, names an unknown
    /// structure, has empty segment offsets, declares more than one skill slot,
    /// or carries an unsupported turret skill configuration.
    pub(crate) fn blocks(
        &self,
        team: u32,
        group: usize,
        placement: &Placement,
    ) -> Result<Vec<StructureBlock>> {
        if !matches!(placement.native, NativeFormation::Construction(_)) {
            return Err(Error::new(format!(
                "placement {:?} is not a fortification structure",
                placement.type_name
            )));
        }
        let spec = self
            .fortifications
            .get(&placement.type_name)
            .ok_or_else(|| {
                Error::new(format!(
                    "structure {:?} is not in rules.structures",
                    placement.type_name
                ))
            })?;
        let named = format!("structure {:?}", placement.type_name);
        if spec.segment_offsets_space.is_empty() {
            return Err(Error::new(format!(
                "{named} has empty segment_offsets; at least one segment is required"
            )));
        }
        if spec.extra_skill_slots > 0 {
            return Err(Error::new(format!(
                "{named} declares {} skill slots; at most 1 is supported",
                spec.extra_skill_slots + 1
            )));
        }
        let skill = spec
            .skill
            .as_ref()
            .map(|(slot_id, attack)| validate_turret_skill(slot_id, attack, &named))
            .transpose()?;

        let placement_index = placement.index.ok_or_else(|| {
            Error::new(format!("{named} placement is missing its required index"))
        })?;
        let (local_x, local_z) = (
            i64::from(placement.position.x),
            i64::from(placement.position.y),
        );
        let (centre_x, centre_z) = if team == 0 {
            (local_x, local_z)
        } else {
            (-local_x, -local_z)
        };
        let origin_x = centre_x.saturating_mul(SPACE_UNITS_PER_METER_SCALE);
        let origin_z = centre_z.saturating_mul(SPACE_UNITS_PER_METER_SCALE);
        // Segment offsets always apply in world +X on both sides.
        Ok(spec
            .segment_offsets_space
            .iter()
            .map(|&offset| StructureBlock {
                name: placement.type_name.clone(),
                placement_index,
                team,
                building_type_id: CONSTRUCTION_BUILDING_TYPE,
                x: origin_x.saturating_add(offset),
                z: origin_z,
                radius: spec.radius,
                life: spec.max_life,
                group,
                exp: spec.exp,
                searchable: spec.searchable,
                collider_priority: spec.collider_priority,
                enable_block: spec.enable_block,
                tower_buff: spec.tower_buff,
                rotate_speed_mdeg: spec.rotate_speed_mdeg,
                skill: skill.clone(),
                behaviors: spec.behaviors.clone(),
            })
            .collect())
    }
}

/// Validates that a fortification's inline skill matches the single-weapon,
/// zero-windup, single-projectile contract (with optional magazine cadence).
fn validate_turret_skill(
    slot_id: &str,
    attack: &AttackConfig,
    named: &str,
) -> Result<AttackConfig> {
    let timing = &attack.timing;
    let supported = timing.prepare == 0.0
        && timing.attack_point == 0.0
        && timing.backswing == 0.0
        && timing.cooling == 0.0
        && attack.weapons.count() == 1
        && attack.weapons.layout != WeaponLayout::Group
        && matches!(
            attack.path,
            AttackPath::Projectile {
                count: 1,
                target_offset_radius,
                pre_flight_height,
                ..
            } if target_offset_radius == 0.0 && pre_flight_height == 0.0
        );
    if !supported {
        return Err(Error::new(format!(
            "{named} skill slot {slot_id:?} uses timing, topology, or projectile parameters \
             not supported on structures"
        )));
    }
    Ok(attack.clone())
}

#[cfg(test)]
mod pure_tests {
    use super::*;
    use mechcore_document::Position;

    fn placement(name: &str, id: i32, x: i32, y: i32) -> Placement {
        Placement {
            type_name: name.to_owned(),
            native: NativeFormation::Construction(id),
            footprint: None,
            position: Position { x, y },
            record_position: None,
            record_rotated: None,
            index: Some(0),
            level: None,
            exp: None,
            rotated: false,
            equipment: Vec::new(),
            travelling: false,
            source: mechcore_document::UnitSource::Joined,
        }
    }

    #[test]
    fn reference_pack_defensive_wall_expands_five_segments_and_fails_closed_on_invalid_specs() {
        let sim = crate::SimulationCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
            .expect("sandbox simulation catalog compiles");
        let blue = sim
            .config
            .structures
            .blocks(0, 0, &placement("defensive_wall", 1, -140, -55))
            .expect("reference defensive_wall compiles on blue");
        assert_eq!(
            blue.iter()
                .map(|b| (b.x / 1_000, b.z / 1_000))
                .collect::<Vec<_>>(),
            [
                (-164, -55),
                (-152, -55),
                (-140, -55),
                (-128, -55),
                (-116, -55)
            ]
        );
        assert!(blue.iter().all(|b| b.life == 1_200
            && b.radius == 4_000
            && b.building_type_id == CONSTRUCTION_BUILDING_TYPE
            && !b.searchable
            && b.enable_block
            && !b.tower_buff
            && b.skill.is_none()));

        let red = sim
            .config
            .structures
            .blocks(1, 0, &placement("defensive_wall", 1, 140, -55))
            .expect("reference defensive_wall compiles on red");
        assert_eq!(
            red.iter()
                .map(|b| (b.x / 1_000, b.z / 1_000))
                .collect::<Vec<_>>(),
            [(-164, 55), (-152, 55), (-140, 55), (-128, 55), (-116, 55)]
        );

        // Fail closed on empty segment_offsets.
        let mut bad_offsets = sim.config.structures.clone();
        bad_offsets
            .fortifications
            .get_mut("defensive_wall")
            .unwrap()
            .segment_offsets_space
            .clear();
        let err = bad_offsets
            .blocks(0, 0, &placement("defensive_wall", 1, -140, -55))
            .unwrap_err()
            .to_string();
        assert!(err.contains("segment_offsets"), "{err}");

        // Fail closed on more than one skill slot.
        let mut bad_slots = sim.config.structures.clone();
        bad_slots
            .fortifications
            .get_mut("defensive_wall")
            .unwrap()
            .extra_skill_slots = 1;
        let err = bad_slots
            .blocks(0, 0, &placement("defensive_wall", 1, -140, -55))
            .unwrap_err()
            .to_string();
        assert!(err.contains("skill slots"), "{err}");
    }
}

#[cfg(test)]
mod tests {
    use mechcore_document::Position;
    use mechcore_modpack::pack_rules::StructureSpec;

    use super::*;
    use crate::test_support::{PackDraft, sandbox_catalog};

    fn placement(name: &str, id: i32, x: i32, y: i32) -> Placement {
        Placement {
            type_name: name.to_owned(),
            native: NativeFormation::Construction(id),
            footprint: None,
            position: Position { x, y },
            record_position: None,
            record_rotated: None,
            index: Some(0),
            level: None,
            exp: None,
            rotated: false,
            equipment: Vec::new(),
            travelling: false,
            source: mechcore_document::UnitSource::Joined,
        }
    }

    #[test]
    fn wall_blocks_expand_on_blue_and_red_from_segment_offsets() {
        let catalog = sandbox_catalog();
        let blue = catalog
            .config
            .structures
            .blocks(0, 0, &placement("defensive_wall", 1, -140, -55))
            .unwrap();
        assert_eq!(
            blue.iter()
                .map(|b| (b.x / 1_000, b.z / 1_000))
                .collect::<Vec<_>>(),
            [
                (-164, -55),
                (-152, -55),
                (-140, -55),
                (-128, -55),
                (-116, -55)
            ]
        );
        for block in &blue {
            assert_eq!(block.life, 1_200);
            assert!(!block.searchable);
            assert!(block.enable_block);
            assert!(!block.tower_buff);
            assert_eq!(block.radius, 4_000);
            assert_eq!(block.collider_priority, 5);
            assert_eq!(block.building_type_id, CONSTRUCTION_BUILDING_TYPE);
        }

        let red = catalog
            .config
            .structures
            .blocks(1, 0, &placement("defensive_wall", 1, 140, -55))
            .unwrap();
        assert_eq!(
            red.iter()
                .map(|b| (b.x / 1_000, b.z / 1_000))
                .collect::<Vec<_>>(),
            [(-164, 55), (-152, 55), (-140, 55), (-128, 55), (-116, 55)]
        );
    }

    #[test]
    fn turrets_compile_inline_skills_and_magazines_and_reject_unsupported_timings() {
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
                                "cadence": {"timing": {"interval": 0.3, "interval_offset": 0.1}},
                                "delivery": {"type": "projectile", "speed": 400},
                                "impact": {"splash_radius": 10},
                                "effects": {"on_hit": [{"type": "damage", "amount": {"kind": "flat", "value": 82}}]}
                            }
                        }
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
        });
        let catalog = draft.compile();

        let sentry = catalog
            .config
            .structures
            .blocks(0, 0, &placement("sentry_turret", 2, -140, -100))
            .unwrap();
        assert_eq!(sentry.len(), 1);
        let skill = sentry[0].skill.as_ref().expect("sentry_turret fires");
        assert_eq!(skill.base_damage, 82);
        assert_eq!(skill.range(), 115_000);
        assert_eq!(sentry[0].behaviors.len(), 1);
        assert_eq!(sentry[0].radius, 12_000);
        assert!(sentry[0].searchable);
        assert!(sentry[0].tower_buff);
        assert!(!sentry[0].enable_block);

        // Non-zero windup timing on a turret fails closed.
        let mut bad_timing = catalog.config.structures.clone();
        bad_timing
            .fortifications
            .get_mut("sentry_turret")
            .unwrap()
            .skill
            .as_mut()
            .unwrap()
            .1
            .timing
            .prepare = 0.5;
        assert!(
            bad_timing
                .blocks(0, 0, &placement("sentry_turret", 2, -140, -100))
                .is_err()
        );
    }
}
