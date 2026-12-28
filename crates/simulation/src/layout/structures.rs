//! Compilation and fail-closed validation of deployed fortification structures.
//!
//! Reads [`mechcore_document::pack_rules::StructureSpec::Fortification`] rows
//! directly from `ModPack` v2 `CompiledCatalog` by canonical slug: multi-segment
//! geometry comes from `segment_offsets`, and armed turret skills compile
//! through the shared [`crate::rules::attack_config_from_slot_and_skill`]
//! pipeline with optional magazine support.

use std::collections::BTreeMap;

use mechcore_document::{CompiledCatalog, NativeFormation, Placement, pack_rules as pr};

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
    /// units (`block_width > 0 && default_visibility < 2`).
    pub(crate) enable_block: bool,
    /// Whether tower-destruction debuffs apply to this structure.
    pub(crate) tower_buff: bool,
    /// Weapon turn speed in millidegrees per second.
    pub(crate) rotate_speed_mdeg: i64,
    /// Inline weapon configuration when this structure fires.
    pub(crate) skill: Option<AttackConfig>,
}

#[derive(Debug, Clone)]
struct CompiledFortification {
    count: u32,
    segment_offsets_space: Vec<i64>,
    radius: i64,
    max_life: i64,
    exp: i64,
    searchable: bool,
    collider_priority: i32,
    enable_block: bool,
    tower_buff: bool,
    rotate_speed_mdeg: i64,
    special_damage_reduce_rate: f64,
    skill: Option<(String, AttackConfig)>,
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
                count,
                max_life,
                block_width,
                rotate_speed,
                exp,
                collider_priority,
                default_visibility,
                radius,
                special_damage_reduce_rate,
                affected_by_tower_buff,
                enable_search_target,
                skill_slots,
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
                let attack = attack_config_from_slot_and_skill(doc, slug, slot, inline)?;
                attack.validate()?;
                Some((slot_id.clone(), attack))
            } else {
                None
            };

            fortifications.insert(
                slug.clone(),
                CompiledFortification {
                    count: *count,
                    segment_offsets_space,
                    radius,
                    max_life: *max_life,
                    exp: *exp,
                    searchable: *enable_search_target,
                    collider_priority: *collider_priority,
                    enable_block: *block_width > 0 && *default_visibility < 2,
                    tower_buff: *affected_by_tower_buff,
                    rotate_speed_mdeg,
                    special_damage_reduce_rate: *special_damage_reduce_rate,
                    skill,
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
    /// structure, has mismatched segment offsets, sets non-zero
    /// `special_damage_reduce_rate`, declares more than one skill slot, or
    /// carries an unsupported turret skill configuration.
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
        if spec.segment_offsets_space.len() != spec.count as usize || spec.count == 0 {
            return Err(Error::new(format!(
                "{named} declares count={} with {} segment_offsets; counts must match and be positive",
                spec.count,
                spec.segment_offsets_space.len()
            )));
        }
        if spec.special_damage_reduce_rate != 0.0 {
            return Err(Error::new(format!(
                "{named} sets special_damage_reduce_rate={}, which is not supported",
                spec.special_damage_reduce_rate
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
    let supported = timing.initial_cooldown == 0.0
        && timing.prepare == 0.0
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
        let pack_dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let sim = crate::SimulationCatalog::load_pack(&pack_dir)
            .expect("reference simulation catalog loads");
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

        // Fail closed on non-zero special_damage_reduce_rate.
        let mut bad_reduce = sim.config.structures.clone();
        bad_reduce
            .fortifications
            .get_mut("defensive_wall")
            .unwrap()
            .special_damage_reduce_rate = 0.25;
        let err = bad_reduce
            .blocks(0, 0, &placement("defensive_wall", 1, -140, -55))
            .unwrap_err()
            .to_string();
        assert!(err.contains("special_damage_reduce_rate"), "{err}");

        // Fail closed on segment_offsets.len() != count.
        let mut bad_offsets = sim.config.structures.clone();
        bad_offsets
            .fortifications
            .get_mut("defensive_wall")
            .unwrap()
            .segment_offsets_space
            .pop();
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

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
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
    fn wall_blocks_expand_on_blue_and_red_from_segment_offsets() {
        let catalog = crate::SimulationCatalog::test_mechabellum();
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
            assert_eq!(block.life, 1_112);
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
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let anti_armor = catalog
            .config
            .structures
            .blocks(0, 0, &placement("anti_armor_turret", 2, -140, -100))
            .unwrap();
        assert_eq!(anti_armor.len(), 1);
        let aa_skill = anti_armor[0]
            .skill
            .as_ref()
            .expect("anti_armor_turret fires");
        assert_eq!(aa_skill.base_damage, 2_748);
        assert_eq!(aa_skill.range(), 125_000);
        assert_eq!(
            aa_skill.magazine.map(|m| (m.capacity, m.reload)),
            Some((6, 10.0))
        );
        assert_eq!(anti_armor[0].radius, 12_000);
        assert!(anti_armor[0].searchable);
        assert!(anti_armor[0].tower_buff);
        assert!(!anti_armor[0].enable_block);

        let rapid_fire = catalog
            .config
            .structures
            .blocks(0, 1, &placement("rapid_fire_turret", 3, 140, -100))
            .unwrap();
        assert_eq!(rapid_fire.len(), 1);
        let rf_skill = rapid_fire[0]
            .skill
            .as_ref()
            .expect("rapid_fire_turret fires");
        assert_eq!(rf_skill.base_damage, 82);
        assert_eq!(rf_skill.range(), 115_000);
        assert_eq!(
            rf_skill.magazine.map(|m| (m.capacity, m.reload)),
            Some((10, 2.5))
        );

        // Non-zero windup timing on a turret fails closed.
        let mut bad_timing = catalog.config.structures.clone();
        bad_timing
            .fortifications
            .get_mut("anti_armor_turret")
            .unwrap()
            .skill
            .as_mut()
            .unwrap()
            .1
            .timing
            .prepare = 0.5;
        assert!(
            bad_timing
                .blocks(0, 0, &placement("anti_armor_turret", 2, -140, -100))
                .is_err()
        );
    }
}
