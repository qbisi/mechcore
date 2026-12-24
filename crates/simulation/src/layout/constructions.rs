//! Compiles layout `constructions` into individual battlefield buildings.
//!
//! The active catalog supplies construction rows in [`BuildCatalog`].
//!
//! **Multi-object constructions:** a single construction placement expands into
//! `count` buildings, each with independent life and collision bounds. Only
//! single-object constructions or multi-object constructions with known spacing
//! are accepted; unknown multi-object geometries fail closed by name.
//!
//! **Attacking constructions:** a construction that fires carries a projectile
//! skill in the same [`AttackConfig`] format used by units and executes through
//! the shared weapon state machine. Missing or unsupported skills fail closed
//! by name.

use std::collections::BTreeMap;

use mechcore_document::build_catalog::{BuildCatalog, ConstructionRow};
use mechcore_document::{NativeFormation, Placement};

use crate::{
    Error, Result,
    modifier::fixed_to_space,
    rules::{AttackConfig, SPACE_UNITS_PER_METER_SCALE as SPACE, attack_config_from_catalog},
};

/// Building type ID assigned to deployed constructions (distinct from map
/// towers, which use IDs 1 and 2).
const SPECIAL: u32 = 3;

/// Per-construction horizontal spacing (in metres) between adjacent objects in
/// a single-row multi-object construction.
const MEASURED_SPACING: &[(i32, i64)] = &[(1, 12)];

/// One building placed by a construction.
///
/// All lengths are in kernel space units (millimetres) so constructions and
/// map towers enter the combat building table uniformly.
#[derive(Debug, Clone)]
pub(crate) struct ConstructionBuilding {
    pub(crate) name: String,
    pub(crate) placement_index: i32,
    pub(crate) team: u32,
    pub(crate) building_type_id: u32,
    pub(crate) x: i64,
    pub(crate) z: i64,
    /// Half-extent / collision radius in space units.
    pub(crate) radius: i64,
    pub(crate) life: i32,
    /// Group index linking all objects from one construction placement for
    /// combined damage statistics.
    pub(crate) group: usize,
    /// Experience awarded when this building is destroyed.
    pub(crate) exp: i32,
    /// Whether opposing units can select this building during target search
    /// (for example, passive wall segments are non-searchable).
    pub(crate) searchable: bool,
    /// RVO avoidance layer priority used by opposing units.
    pub(crate) collider_priority: i32,
    /// Weapon skill configuration when this construction attacks.
    pub(crate) skill: Option<AttackConfig>,
    /// Weapon turn speed in degrees per second.
    pub(crate) rotate_speed: i32,
    /// Whether tower-destruction buffs apply to this building.
    pub(crate) tower_buff: bool,
    /// Whether this construction acts as a pass-through blocker for friendly
    /// units (`block_width > 0 && default_actor_visibility < 2`): friendly
    /// units ignore same-team RVO avoidance against blocking walls while still
    /// avoiding non-blocking turrets.
    pub(crate) enable_block: bool,
}

/// Every construction the build holds, by the id a layout compiles to.
#[derive(Debug, Clone)]
pub(crate) struct Constructions {
    rows: BTreeMap<i32, ConstructionRow>,
    skills: BTreeMap<i32, SkillRow>,
}

/// One skill a construction fires, as the table carries it.
#[derive(Debug, Clone)]
struct SkillRow {
    id: i32,
    name: String,
    attack: AttackConfig,
}

impl Constructions {
    /// Reads the construction rows and skills from [`BuildCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error when duplicate construction or skill IDs are present.
    pub(crate) fn from_build_catalog(raw: &BuildCatalog) -> Result<Self> {
        let mut rows = BTreeMap::new();
        let mut skills = BTreeMap::new();
        for spec in raw.constructions.values() {
            let id = spec.row.id;
            if rows.insert(id, spec.row.clone()).is_some() {
                return Err(Error::new(format!(
                    "construction table holds construction {id} twice"
                )));
            }
            if let Some(skill) = &spec.skill {
                let skill_id = skill.id;
                if skills
                    .insert(
                        skill_id,
                        SkillRow {
                            id: skill.id,
                            name: skill.name.clone(),
                            attack: attack_config_from_catalog(&skill.attack),
                        },
                    )
                    .is_some()
                {
                    return Err(Error::new(format!(
                        "construction table holds skill {skill_id} twice"
                    )));
                }
            }
        }
        for row in &raw.extra_constructions {
            let id = row.id;
            if rows.insert(id, row.clone()).is_some() {
                return Err(Error::new(format!(
                    "construction table holds construction {id} twice"
                )));
            }
        }
        Ok(Self { rows, skills })
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Self::from_build_catalog(&doc.raw)
    }

    /// The buildings one placement puts on the board.
    ///
    /// # Errors
    ///
    /// Returns an error naming the construction when this build will not place
    /// it: because it attacks, or because where its objects stand has not been
    /// measured.
    pub(crate) fn buildings(
        &self,
        team: u32,
        placement: &Placement,
    ) -> Result<Vec<ConstructionBuilding>> {
        let NativeFormation::Construction(id) = placement.native else {
            return Err(Error::new(format!(
                "placement {:?} is not a construction",
                placement.type_name
            )));
        };
        let row = self.rows.get(&id).ok_or_else(|| {
            Error::new(format!(
                "construction {id} ({:?}) is not in the construction table",
                placement.type_name
            ))
        })?;
        let named = format!("construction {id} ({})", row.name);
        // Fail closed if a construction specifies non-zero special-attack
        // damage reduction, which is not supported here.
        if row.special_damage_reduce_rate != 0 {
            return Err(Error::new(format!(
                "{named} takes {} off a battle skill's hit, which no construction does",
                row.special_damage_reduce_rate
            )));
        }
        let skill = if row.damage == 0 {
            None
        } else {
            Some(self.skill(row, &named)?)
        };
        let offsets = construction_offsets(row).ok_or_else(|| {
            Error::new(format!(
                "{named} places {} objects over {} rows, and where they stand is not measured",
                row.count, row.real_row_count
            ))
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
        Ok(offsets
            .into_iter()
            .map(|offset| ConstructionBuilding {
                name: placement.type_name.clone(),
                placement_index: placement.index.expect("indexed construction"),
                team,
                building_type_id: SPECIAL,
                x: (centre_x + offset) * SPACE,
                z: centre_z * SPACE,
                radius: fixed_to_space(row.radius),
                life: row.max_life,
                group: 0,
                exp: row.exp,
                searchable: row.enable_search_target,
                collider_priority: row.pathfinding_collider_priority,
                skill: skill.clone(),
                rotate_speed: row.rotate_speed,
                tower_buff: row.can_be_effected_by_tower_buff,
                enable_block: row.block_width > 0 && row.default_actor_visibility < 2,
            })
            .collect())
    }

    /// The skill a construction that attacks fires, checked against the two
    /// numbers the construction's row holds for it.
    fn skill(&self, row: &ConstructionRow, named: &str) -> Result<AttackConfig> {
        let skill = self.skills.get(&row.skill_id).ok_or_else(|| {
            Error::new(format!(
                "{named} attacks for {} with skill {}, which the table does not carry",
                row.damage, row.skill_id
            ))
        })?;
        let attack = &skill.attack;
        if attack.base_damage != i64::from(row.damage) {
            return Err(Error::new(format!(
                "{named} deals {} and its skill {} ({}) says {}",
                row.damage, skill.id, skill.name, attack.base_damage
            )));
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "a whole number of degrees, exact in f64"
        )]
        let angle = row.attack_angle as f64 / mechcore_document::fixed::Q32_ONE as f64;
        if (attack.attack_half_angle - angle).abs() > f64::EPSILON {
            return Err(Error::new(format!(
                "{named} turns {angle} degrees and its skill {} says {}",
                skill.id, attack.attack_half_angle
            )));
        }
        // Construction weapons currently support only single-weapon,
        // single-projectile, zero-windup, zero-scatter, ground-launched shots.
        let timing = &attack.timing;
        let simple = timing.initial_cooldown == 0.0
            && timing.prepare == 0.0
            && timing.attack_point == 0.0
            && timing.backswing == 0.0
            && timing.cooling == 0.0
            && attack.weapons.count() == 1
            && attack.weapons.mode != crate::rules::WeaponMode::Group
            && matches!(
                attack.path,
                crate::rules::AttackPath::Projectile {
                    count: 1,
                    target_offset_radius,
                    pre_flight_height,
                    ..
                } if target_offset_radius == 0.0 && pre_flight_height == 0.0
            );
        if !simple {
            return Err(Error::new(format!(
                "{named} fires skill {} ({}), whose timing or projectile no measured \
                 construction has",
                skill.id, skill.name
            )));
        }
        Ok(attack.clone())
    }
}

/// Where this construction's objects stand, relative to the placement, in
/// whole metres along x.
fn construction_offsets(row: &ConstructionRow) -> Option<Vec<i64>> {
    if row.count == 1 {
        return Some(vec![0]);
    }
    let spacing = MEASURED_SPACING
        .iter()
        .find_map(|(id, spacing)| (*id == row.id).then_some(*spacing))?;
    if row.real_row_count != 1 || row.count % 2 == 0 || row.count < 1 {
        return None;
    }
    let middle = i64::from((row.count - 1) / 2);
    Some(
        (0..i64::from(row.count))
            .map(|index| (index - middle) * spacing)
            .collect(),
    )
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::Constructions;
    use mechcore_document::{NativeFormation, Placement, Position};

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

    /// The five blocks read back from the native wall geometry probe,
    /// which is the whole of what the geometry rests on.
    #[test]
    fn a_wall_is_five_blocks_twelve_metres_apart() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = Constructions::load().unwrap();
        let built = table
            .buildings(0, &placement("defensive_wall", 1, -140, -55))
            .unwrap();
        assert_eq!(
            built
                .iter()
                .map(|building| (building.x / 1_000, building.z / 1_000))
                .collect::<Vec<_>>(),
            [
                (-164, -55),
                (-152, -55),
                (-140, -55),
                (-128, -55),
                (-116, -55)
            ]
        );
        for building in &built {
            assert_eq!(building.life, 1112);
            assert!(
                !building.searchable,
                "a wall is not something a unit searches for"
            );
            assert_eq!(building.radius, 4_000, "4 metres, half of the 8 m box");
            assert_eq!(building.building_type_id, 3, "BuildingType.Special");
        }
    }

    /// Red states its board in its own frame, and the fight turns it around,
    /// which is the transform a unit placement gets.
    #[test]
    fn reds_wall_is_turned_around_with_the_rest_of_its_board() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = Constructions::load().unwrap();
        let built = table
            .buildings(1, &placement("defensive_wall", 1, 140, -55))
            .unwrap();
        assert_eq!(
            built
                .iter()
                .map(|building| (building.x / 1_000, building.z / 1_000))
                .collect::<Vec<_>>(),
            [(-164, 55), (-152, 55), (-140, 55), (-128, 55), (-116, 55)]
        );
    }

    /// A turret is one object, and it carries the skill its row names, with
    /// the row's own damage.
    #[test]
    fn a_turret_carries_its_skill() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = Constructions::load().unwrap();
        let built = table
            .buildings(0, &placement("anti_armor_turret", 2, -140, -100))
            .unwrap();
        assert_eq!(built.len(), 1);
        let skill = built[0].skill.as_ref().expect("a turret fires");
        assert_eq!(skill.base_damage, 2748);
        assert_eq!(skill.range(), 125_000);
        assert_eq!(skill.magazine.map(|magazine| magazine.capacity), Some(6));
        assert_eq!(built[0].radius, 12_000);
    }
}
