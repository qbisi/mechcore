use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// What wrote a recording: the game or the simulator.
///
/// Two recordings of one fight are the same fight whoever wrote them, so the
/// producer is provenance beside the timeline and outside the hash. It is what
/// says whether a recording is evidence of what the game does or a statement
/// of what the simulator computed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Producer {
    Game,
    Simulator,
}

impl Producer {
    /// The name the file metadata writes.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Game => "game",
            Self::Simulator => "simulator",
        }
    }
}

/// The native result after the fight exits, independently of combat ticks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Settlement {
    pub formations: Vec<FormationState>,
    pub teams: Vec<TeamSettlement>,
}

/// One team's settled post-fight score and retained contraptions after round exit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TeamSettlement {
    /// Retained contraption deployment indices, strictly ascending.
    pub retained_contraptions: Vec<i32>,
    pub score: i32,
    pub team_id: u32,
}

impl Settlement {
    /// Checks complete scores and ordered, whole, settled formation experience.
    ///
    /// # Errors
    /// Returns an error for missing sides, negative scores or malformed experience.
    pub fn validate(&self) -> Result<()> {
        if self.teams.len() != 2
            || self.teams[0].team_id != 0
            || self.teams[1].team_id != 1
            || self.teams.iter().any(|team| team.score < 0)
        {
            return Err(Error::invalid(
                "settlement must score teams 0 and 1 in order",
            ));
        }
        for team in &self.teams {
            if team.retained_contraptions.iter().any(|index| *index < 0)
                || team
                    .retained_contraptions
                    .windows(2)
                    .any(|pair| pair[0] >= pair[1])
            {
                return Err(Error::invalid(
                    "settlement contraption indices must be nonnegative and strictly ascending",
                ));
            }
        }
        let one = 1_i64 << 32;
        let mut previous = 0;
        for formation in &self.formations {
            if formation.formation_id <= previous
                || formation.team_id > 1
                || formation.max_experience <= 0
                || formation.max_experience % one != 0
                || formation.experience < -one
                || formation.experience % one != 0
                || formation.experience > formation.max_experience
            {
                return Err(Error::invalid(
                    "settlement formation identity or experience is invalid",
                ));
            }
            previous = formation.formation_id;
        }
        Ok(())
    }
}

/// One canonical logical tick's world state and transition events.
///
/// Tick `0` holds the combat-entry state `S(0)` with empty `events` (`E(0)`).
/// For `tick >= 1`, `events` are the discrete transitions observed while
/// advancing from `S(tick - 1)` to `S(tick)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TickFrame {
    pub events: TransitionEvents,
    pub state: WorldSnapshot,
    pub tick: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DurableContext {
    pub combat_round: u32,
    pub logic_step: Rational,
    pub match_seed: i32,
    pub time_units_per_second: u32,
}

impl DurableContext {
    /// Validates the durable context against the schema implemented by this crate.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid timing and numeric ratios.
    pub fn validate(&self) -> Result<()> {
        if self.combat_round == 0 {
            return Err(Error::invalid("combat_round must be positive"));
        }
        self.logic_step.validate("logic_step")?;
        if self.time_units_per_second == 0 {
            return Err(Error::invalid("time_units_per_second must be positive"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Rational {
    pub denominator: u32,
    pub numerator: u32,
}

impl Rational {
    fn validate(self, label: &str) -> Result<()> {
        if self.numerator == 0 || self.denominator == 0 {
            return Err(Error::invalid(format!(
                "{label} numerator and denominator must be positive"
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct WorldSnapshot {
    #[serde(default)]
    pub buildings: Vec<BuildingState>,
    /// Every formation's experience, which kills add to inside the tick.
    #[serde(default)]
    pub formations: Vec<FormationState>,
    #[serde(default)]
    pub live_units: Vec<LiveUnitState>,
    #[serde(default)]
    pub projectiles: Vec<ProjectileState>,
    /// Every unit dead and waiting to be reborn.
    #[serde(default)]
    pub rebirths: Vec<RebirthState>,
    #[serde(default)]
    pub shields: Vec<ShieldState>,
    /// The build's own damage and kill counters for the fight so far.
    #[serde(default)]
    pub statistics: Vec<DamageStatistics>,
    #[serde(default)]
    pub terrains: Vec<TerrainState>,
}

/// A formation's accumulated combat experience and level-up cap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct FormationState {
    /// Accumulated experience in raw Q32.32 fixed point. A formation that has
    /// never gained experience holds `-1.0` (`-(1 << 32)`), the initial sentinel.
    pub experience: i64,
    pub formation_id: u64,
    /// Full experience bar in raw Q32.32 fixed point, where gains cap.
    pub max_experience: i64,
    pub team_id: u32,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RebirthAction {
    Standing,
    Following,
    Rebirthing,
}

/// A dead unit queued for in-fight rebirth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RebirthState {
    pub action: RebirthAction,
    pub duration: i32,
    pub elapsed: i32,
    pub follow_target: Option<u64>,
    /// Where the unit will revive: where it fell for a stationary rebirth, or
    /// its followed ally's position when following.
    pub position: QVec3,
    pub team_id: u32,
    pub unit_id: u64,
}

/// Which entity class a damage statistics row aggregates over.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RecorderKind {
    /// A deployed formation: every unit in it counts together.
    Formation,
    /// A construction group or standalone construction.
    Construction,
    /// A unit with no formation, which counts alone: a summon, or a
    /// mind-controlled unit while it serves the other side.
    Unit,
}

/// One combat statistics entry for the current round: what a formation,
/// construction group, or ungrouped unit dealt, killed, and took in this fight.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct DamageStatistics {
    /// Total post-mitigation damage dealt, before clamping to target remaining life.
    pub damage: i32,
    /// Actual life or personal shield energy removed by hits.
    pub damage_real: i32,
    /// Incoming damage against the recorder's own members, after damage
    /// amplification and before damage reductions.
    pub damage_taken: i32,
    /// Hits after which their target was no longer alive.
    pub kills: i32,
    pub recorder: RecorderKind,
    /// The formation's `formation_id`; for a construction group, the lowest
    /// `building_id` among its constructions; for a unit, its `unit_id`.
    pub recorder_id: u64,
    pub team_id: u32,
}

impl DamageStatistics {
    /// The row's place in its tick: team, recorder kind, recorder.
    #[must_use]
    pub fn key(&self) -> (u32, RecorderKind, u64) {
        (self.team_id, self.recorder, self.recorder_id)
    }
}

impl WorldSnapshot {
    pub fn canonicalize(&mut self) {
        self.live_units.sort_by_key(|value| value.unit_id);
        self.rebirths.sort_by_key(|value| value.unit_id);
        self.projectiles.sort_by_key(|value| value.projectile_id);
        self.buildings.sort_by_key(|value| value.building_id);
        self.shields.sort_by_key(|value| value.shield_id);
        self.terrains.sort_by_key(|value| value.terrain_id);
        self.statistics.sort_by_key(DamageStatistics::key);
        self.formations
            .sort_by_key(|formation| formation.formation_id);
    }

    #[must_use]
    pub fn is_canonical(&self) -> bool {
        self.live_units.is_sorted_by_key(|value| value.unit_id)
            && self.rebirths.is_sorted_by_key(|value| value.unit_id)
            && self
                .projectiles
                .is_sorted_by_key(|value| value.projectile_id)
            && self.buildings.is_sorted_by_key(|value| value.building_id)
            && self.shields.is_sorted_by_key(|value| value.shield_id)
            && self.terrains.is_sorted_by_key(|value| value.terrain_id)
            && self.statistics.is_sorted_by_key(DamageStatistics::key)
            && self
                .formations
                .is_sorted_by_key(|formation| formation.formation_id)
    }

    /// Returns all top-level object identities in the snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error when an identity is zero or duplicated within its object kind.
    #[allow(clippy::too_many_lines)]
    pub fn object_keys(&self) -> Result<BTreeSet<ObjectRef>> {
        let mut keys = BTreeSet::new();
        for key in self.iter_object_keys() {
            if key.id == 0 {
                return Err(Error::invalid(format!(
                    "{:?} identity must be positive",
                    key.kind
                )));
            }
            if !keys.insert(key) {
                return Err(Error::invalid(format!(
                    "duplicate {:?} identity {}",
                    key.kind, key.id
                )));
            }
        }
        for task in &self.rebirths {
            if !(0..task.duration).contains(&task.elapsed)
                || task.follow_target.is_some_and(|target| {
                    target == 0 || target == task.unit_id || task.action == RebirthAction::Standing
                })
                || (task.action == RebirthAction::Following
                    && task.elapsed != 0
                    && task.follow_target.is_none())
            {
                return Err(Error::invalid(format!(
                    "invalid rebirth task for unit {}",
                    task.unit_id
                )));
            }
        }
        for unit in &self.live_units {
            if unit.formation_id.is_some()
                && (unit.formation_id == Some(0) || unit.original_team_id != unit.team_id)
            {
                return Err(Error::invalid(format!(
                    "invalid formation on unit {}",
                    unit.unit_id
                )));
            }
            if unit.siege_elapsed.is_some_and(|elapsed| elapsed < 0) {
                return Err(Error::invalid(format!(
                    "unit {} has a negative siege clock",
                    unit.unit_id
                )));
            }
            if unit
                .production_lines
                .windows(2)
                .any(|pair| pair[0].source_id >= pair[1].source_id)
                || unit
                    .production_lines
                    .iter()
                    .any(|line| line.interval_time_counter < 0)
            {
                return Err(Error::invalid(format!(
                    "unit {} production lines have invalid clocks or source order",
                    unit.unit_id
                )));
            }
            if unit
                .skills
                .windows(2)
                .any(|pair| pair[0].skill_slot >= pair[1].skill_slot)
            {
                return Err(Error::invalid(format!(
                    "unit {} skills are not strictly ordered by slot",
                    unit.unit_id
                )));
            }
            for skill in &unit.skills {
                if skill.enabled.as_ref().is_some_and(|enabled| {
                    enabled
                        .weapons
                        .windows(2)
                        .any(|pair| pair[0].weapon_index >= pair[1].weapon_index)
                }) {
                    return Err(Error::invalid(format!(
                        "unit {} skill {} weapons are not strictly ordered",
                        unit.unit_id, skill.skill_slot
                    )));
                }
            }
        }
        for projectile in &self.projectiles {
            let mut previous = None;
            for shield in &projectile.spawn_containing_shields {
                if shield.kind != ObjectKind::Shield {
                    return Err(Error::invalid(format!(
                        "projectile {} spawn_containing_shields contains non-shield reference",
                        projectile.projectile_id
                    )));
                }
                if previous.is_some_and(|value| *shield <= value) {
                    return Err(Error::invalid(format!(
                        "projectile {} spawn_containing_shields is not strictly ordered",
                        projectile.projectile_id
                    )));
                }
                previous = Some(*shield);
            }
        }
        let mut active_orders = BTreeMap::<u32, BTreeSet<u32>>::new();
        for shield in &self.shields {
            if shield
                .controller
                .is_some_and(|controller| controller.recover_due_tick == Some(0))
            {
                return Err(Error::invalid("shield recovery tick must be positive"));
            }
            if shield.controller.is_some()
                != (shield.source_kind == ShieldSourceKind::OwnerAdvanced)
            {
                return Err(Error::invalid(format!(
                    "shield {} controller must be present exactly for owner_advanced",
                    shield.shield_id
                )));
            }
            if shield.active != shield.active_order.is_some() {
                return Err(Error::invalid(format!(
                    "shield {} active and active_order disagree",
                    shield.shield_id
                )));
            }
            if let Some(order) = shield.active_order {
                // A carried shield remains registered with its original team,
                // but its active list follows its owner's current group.
                let active_team = if shield.source_kind == ShieldSourceKind::OwnerAdvanced {
                    let team = shield.owner.and_then(|owner| match owner.kind {
                        ObjectKind::Unit => self
                            .live_units
                            .iter()
                            .find(|unit| unit.unit_id == owner.id)
                            .map(|unit| unit.team_id),
                        ObjectKind::Building => self
                            .buildings
                            .iter()
                            .find(|building| building.building_id == owner.id)
                            .map(|building| building.team_id),
                        _ => None,
                    });
                    team.ok_or_else(|| {
                        Error::invalid(format!(
                            "active carried shield {} has no live owner",
                            shield.shield_id
                        ))
                    })?
                } else {
                    shield.team_id
                };
                if !active_orders.entry(active_team).or_default().insert(order) {
                    return Err(Error::invalid(format!(
                        "group {active_team} has duplicate shield active_order {order}"
                    )));
                }
            }
            if shield.radius <= 0 {
                return Err(Error::invalid(format!(
                    "shield {} radius must be positive",
                    shield.shield_id
                )));
            }
        }
        for (team_id, orders) in active_orders {
            for (expected, actual) in (0_u32..).zip(orders) {
                if expected != actual {
                    return Err(Error::invalid(format!(
                        "group {team_id} shield active_order must be contiguous from zero"
                    )));
                }
            }
        }
        let live_unit_ids = self
            .live_units
            .iter()
            .map(|unit| unit.unit_id)
            .collect::<BTreeSet<_>>();
        for terrain in &self.terrains {
            if terrain.radius < 0 {
                return Err(Error::invalid(format!(
                    "terrain {} radius must be nonnegative",
                    terrain.terrain_id
                )));
            }
            if let Some(grid) = &terrain.grid {
                let expected_rows = usize::try_from(grid.size_y)
                    .map_err(|_| Error::invalid("terrain grid height exceeds usize"))?;
                if grid.rows.len() != expected_rows {
                    return Err(Error::invalid(format!(
                        "terrain {} grid row count does not match size_y",
                        terrain.terrain_id
                    )));
                }
                if grid.size_x == 0 || grid.size_x > 32 || grid.size_y == 0 || grid.size_y > 32 {
                    return Err(Error::invalid(format!(
                        "terrain {} grid size must be within 1..=32",
                        terrain.terrain_id
                    )));
                }
                let valid_mask = if grid.size_x == 32 {
                    u32::MAX
                } else {
                    (1_u32 << grid.size_x) - 1
                };
                if grid.rows.iter().any(|row| row & !valid_mask != 0) {
                    return Err(Error::invalid(format!(
                        "terrain {} grid row uses bits outside size_x",
                        terrain.terrain_id
                    )));
                }
            }
            let mut previous_unit = None;
            for application in &terrain.applications {
                if !live_unit_ids.contains(&application.unit_id) {
                    return Err(Error::invalid(format!(
                        "terrain {} application references non-live unit {}",
                        terrain.terrain_id, application.unit_id
                    )));
                }
                if previous_unit.is_some_and(|previous| application.unit_id <= previous) {
                    return Err(Error::invalid(format!(
                        "terrain {} applications are not strictly ordered by unit_id",
                        terrain.terrain_id
                    )));
                }
                if let Some(clock) = application.periodic_clock
                    && (clock.elapsed < 0 || clock.duration <= 0)
                {
                    return Err(Error::invalid(format!(
                        "terrain {} application clock must have non-negative elapsed and positive duration",
                        terrain.terrain_id
                    )));
                }
                previous_unit = Some(application.unit_id);
            }
            if let Some(lifetime) = terrain.logic_lifetime
                && (lifetime.elapsed < 0 || lifetime.limit <= 0)
            {
                return Err(Error::invalid(format!(
                    "terrain {} logic lifetime must have non-negative elapsed and positive limit",
                    terrain.terrain_id
                )));
            }
        }
        if self
            .formations
            .windows(2)
            .any(|pair| pair[0].formation_id >= pair[1].formation_id)
        {
            return Err(Error::invalid(
                "formations are not strictly ordered by formation_id",
            ));
        }
        if self
            .statistics
            .windows(2)
            .any(|pair| pair[0].key() >= pair[1].key())
        {
            return Err(Error::invalid(
                "statistics are not strictly ordered by team, recorder kind and recorder",
            ));
        }
        for row in &self.statistics {
            if row.recorder_id == 0
                || row.recorder_id >= 1 << 48
                || row.team_id >= 1 << 8
                || row.damage < 0
                || row.damage_real < 0
                || row.kills < 0
                || row.damage_taken < 0
            {
                return Err(Error::invalid(format!(
                    "statistics row {:?} {} of team {} is out of range",
                    row.recorder, row.recorder_id, row.team_id
                )));
            }
        }
        Ok(keys)
    }

    fn iter_object_keys(&self) -> impl Iterator<Item = ObjectRef> + '_ {
        self.live_units
            .iter()
            .map(|value| ObjectRef::new(ObjectKind::Unit, value.unit_id))
            .chain(
                self.rebirths
                    .iter()
                    .map(|value| ObjectRef::new(ObjectKind::Unit, value.unit_id)),
            )
            .chain(
                self.projectiles
                    .iter()
                    .map(|value| ObjectRef::new(ObjectKind::Projectile, value.projectile_id)),
            )
            .chain(
                self.buildings
                    .iter()
                    .map(|value| ObjectRef::new(ObjectKind::Building, value.building_id)),
            )
            .chain(
                self.shields
                    .iter()
                    .map(|value| ObjectRef::new(ObjectKind::Shield, value.shield_id)),
            )
            .chain(
                self.terrains
                    .iter()
                    .map(|value| ObjectRef::new(ObjectKind::Terrain, value.terrain_id)),
            )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ObjectKind {
    Unit,
    Projectile,
    Building,
    Shield,
    Terrain,
    BattleSkill,
}

impl ObjectKind {
    const COUNT: usize = 6;

    const fn index(self) -> usize {
        match self {
            Self::Unit => 0,
            Self::Projectile => 1,
            Self::Building => 2,
            Self::Shield => 3,
            Self::Terrain => 4,
            Self::BattleSkill => 5,
        }
    }
}

/// Its fields are declared in key order, as every hashed object's are, and it
/// orders by kind and then id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ObjectRef {
    pub id: u64,
    pub kind: ObjectKind,
}

impl Ord for ObjectRef {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.kind, self.id).cmp(&(other.kind, other.id))
    }
}

impl PartialOrd for ObjectRef {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl ObjectRef {
    #[must_use]
    pub const fn new(kind: ObjectKind, id: u64) -> Self {
        Self { id, kind }
    }
}

/// Allocates source-neutral identities for MCFR objects and formations.
///
/// Object identities use independent namespaces per [`ObjectKind`]. Formations use a separate
/// namespace. Every namespace starts at one and advances without gaps.
#[derive(Debug, Clone)]
pub struct IdentityAllocator {
    next_formation_id: u64,
    next_object_ids: [u64; ObjectKind::COUNT],
}

impl Default for IdentityAllocator {
    fn default() -> Self {
        Self {
            next_object_ids: [1; ObjectKind::COUNT],
            next_formation_id: 1,
        }
    }
}

impl IdentityAllocator {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Allocates the next identity in an object-kind namespace.
    ///
    /// # Errors
    ///
    /// Returns an error if the namespace is exhausted.
    pub fn allocate_object(&mut self, kind: ObjectKind) -> Result<ObjectRef> {
        let next = &mut self.next_object_ids[kind.index()];
        let id = *next;
        *next = next
            .checked_add(1)
            .ok_or_else(|| Error::invalid(format!("{kind:?} identity overflow")))?;
        Ok(ObjectRef::new(kind, id))
    }

    /// Allocates the next formation identity.
    ///
    /// # Errors
    ///
    /// Returns an error if the formation namespace is exhausted.
    pub fn allocate_formation(&mut self) -> Result<u64> {
        let id = self.next_formation_id;
        self.next_formation_id = self
            .next_formation_id
            .checked_add(1)
            .ok_or_else(|| Error::invalid("formation identity overflow"))?;
        Ok(id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct QVec3 {
    pub x: i64,
    pub y: i64,
    pub z: i64,
}

/// A vector on the ground plane, raw Q32.32: world `x` and `z`. Movement has
/// no vertical part in this build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct QPlanar {
    pub x: i64,
    pub z: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct QPose {
    pub position: QVec3,
    pub rotation: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Domain {
    Ground,
    Air,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MotionState {
    Idle,
    Moving,
    Attacking,
    Stopped,
    /// Between two motion states while a movement ability executes.
    Transitioning,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Normal,
    Disappear,
    Stealth,
    Hide,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LiveUnitState {
    pub active: bool,
    pub body_rotation: i64,
    /// Active buffs on this unit, in runtime application order.
    #[serde(default)]
    pub buffs: Vec<BuffState>,
    pub collision_radius: i64,
    /// Active team-conversion progress while a control beam is turning this
    /// unit, or null while none is active.
    #[serde(default)]
    pub control: Option<ControlState>,
    pub domain: Domain,
    /// Present only for a deployed unit on its original team.
    pub formation_id: Option<u64>,
    pub life: GaugeI32,
    pub mech_lock_target: Option<ObjectRef>,
    pub motion_state: MotionState,
    /// Effective movement speed in raw Q32.32 after all active modifiers.
    pub move_speed: i64,
    pub original_team_id: u32,
    pub personal_shield: PersonalShieldState,
    pub position: QVec3,
    /// Unit-owned production lines, sorted by support source id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub production_lines: Vec<ProductionLineState>,
    /// Number of times this unit has been reborn in this fight. Omitted while
    /// zero.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub rebirth_count: u32,
    /// Elapsed siege-mode duration in raw Q32.32 seconds while entrenched;
    /// absent when not entrenched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub siege_elapsed: Option<i64>,
    /// Skills held by this unit, strictly ascending by slot.
    #[serde(default)]
    pub skills: Vec<SkillState>,
    pub targetable: bool,
    pub team_id: u32,
    /// Turret yaw in raw Q32.32 degrees for units with a separate turret body
    /// that turns toward the attack target while `body_rotation` tracks the
    /// chassis; null for units without an independent turret.
    pub turret_rotation: Option<i64>,
    pub unit_id: u64,
    pub unit_type_id: u32,
    pub velocity: QPlanar,
    pub visibility: Visibility,
}

/// Carried production timer for one unit-owned spawn source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProductionLineState {
    /// Elapsed logical ticks since the previous spawn.
    pub interval_time_counter: i32,
    /// Pack-defined support production source identifier.
    pub source_id: i32,
}

/// Active team-conversion state while control beams are turning a unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ControlState {
    /// Accumulated conversion progress. The unit switches teams once this
    /// reaches its remaining life.
    pub progress: i32,
    /// Attackers currently channelling conversion beams, in acquisition order;
    /// the unit joins the first source's side on completion.
    pub sources: Vec<ObjectRef>,
}

/// One skill slot owned by a unit.
///
/// Grouped skills occupy consecutive slots, and extra-weapon skills follow the
/// main skill's slots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SkillState {
    /// Skill runtime state while enabled, or null while disabled by an effect.
    /// A disabled skill retains its slot index with no active fields.
    pub enabled: Option<EnabledSkill>,
    /// Zero-based slot index in the owner's skill list.
    pub skill_slot: u16,
}

/// What an enabled skill holds at the sampling boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct EnabledSkill {
    /// Attacks started since entering the attack state, minus one.
    pub attack_count: i32,
    /// Effective base normal damage after modifiers.
    pub attack_damage: i32,
    /// Active attack sub-phase, or null when no attack is in progress.
    pub attack_phase: Option<AttackPhase>,
    /// Effective attack range in raw Q32.32.
    pub attack_range: i64,
    /// Current target that the skill's weapons fire at.
    pub attack_target: Option<ObjectRef>,
    /// Elapsed attack clock in logic ticks.
    pub attack_time: i32,
    /// Scheduled interval for the current attack cycle (including stagger), in
    /// logic ticks.
    pub current_attack_interval: i32,
    /// Primary locked target for the skill.
    pub lock_target: Option<ObjectRef>,
    /// Attacks whose full cycle (including backswing) has completed since
    /// entering the attack state.
    pub perform_count: i32,
    /// Effective splash radius in raw Q32.32, or `0` for non-splash skills.
    pub splash_range: i64,
    /// Current state-machine state of the skill.
    pub state: SkillMachineState,
    /// The skill's weapons, strictly ascending by index.
    #[serde(default)]
    pub weapons: Vec<WeaponState>,
}

/// Finite state of a skill's execution state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SkillMachineState {
    /// Waiting without an active target engagement.
    Idle,
    /// Preparing / aiming before entering attack execution.
    Prepare,
    /// Actively executing attacks.
    Attack,
    /// Post-attack cooldown period.
    Cooling,
    /// Reloading ammunition / burst capacity.
    Reloading,
    /// Locked out of firing.
    Lock,
}

/// Sub-phase within an active attack cycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum AttackPhase {
    /// Wind-up wait before the attack point.
    Before,
    /// Active release / firing window.
    Attacking,
    /// Post-fire backswing recovery.
    After,
}

/// One weapon of a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct WeaponState {
    /// Weapon transform pose, or null for weapons without an independent pose.
    #[serde(default)]
    pub pose: Option<QPose>,
    /// Zero-based weapon index within the skill.
    pub weapon_index: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PersonalShieldState {
    pub active: bool,
    pub enabled: bool,
    pub energy: GaugeI32,
}

/// Catalog table that supplies a buff's modifier parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BuffDataKind {
    /// A buff table entry, identified by its pack-defined id.
    Buff,
    /// A technology entry applied as a buff, identified by its id.
    Technology,
}

/// Reference to the buff or technology table entry defining a buff's parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BuffDataRef {
    pub id: u32,
    pub kind: BuffDataKind,
}

/// One active buff carried by a unit from tick to tick.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BuffState {
    pub data: BuffDataRef,
    /// Total duration in ticks, extended on refresh.
    pub duration: i32,
    /// Elapsed ticks since application or last reset.
    pub elapsed: i32,
    /// Source unit or building credited with applying the buff, or null when
    /// applied without an actor source.
    #[serde(default)]
    pub source: Option<ObjectRef>,
    /// Team that originated the buff.
    pub source_team: u32,
    /// Current additive stack count, or `0` for non-stacking buffs.
    pub stacks: i32,
    /// Periodic effect step clock in ticks.
    pub step: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ProjectileState {
    pub cached_target_position: QVec3,
    pub cached_target_radius: i64,
    pub life: GaugeI32,
    /// Maximum travel reach in raw Q32.32 assigned on launch, within which a
    /// target-locking projectile must remain relative to its owner to land.
    pub move_range: i64,
    #[serde(default)]
    pub owner: Option<ObjectRef>,
    pub position: QVec3,
    pub projectile_id: u64,
    #[serde(default)]
    pub spawn_containing_shields: Vec<ObjectRef>,
    #[serde(default)]
    pub target: Option<ObjectRef>,
    pub team_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct GaugeI32 {
    pub current: i32,
    pub maximum: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BuildingState {
    pub available: bool,
    pub bounds_height: i64,
    pub bounds_width: i64,
    pub building_id: u64,
    pub building_type_id: u32,
    pub collision_enabled: bool,
    pub life: GaugeI32,
    pub position: QVec3,
    /// Main skill state of a target-searching construction: its lock target and
    /// weapon facings. Omitted for non-searching buildings such as towers or walls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill: Option<BuildingSkill>,
    pub targetable: bool,
    pub team_id: u32,
}

/// Recorded main skill state of a target-searching construction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BuildingSkill {
    /// Current locked target of the skill, or null when unlocked.
    pub lock_target: Option<ObjectRef>,
    /// Each of the skill's weapons, strictly ascending by index.
    pub weapons: Vec<BuildingWeapon>,
}

/// One weapon of a searching construction's main skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct BuildingWeapon {
    /// Weapon facing in raw Q32.32 degrees, turned toward the locked target and
    /// used for attack-angle checks.
    pub rotation: i64,
    /// Zero-based weapon index within the skill.
    pub weapon_index: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ShieldSourceKind {
    Contraption,
    CommanderSkill,
    OwnerAdvanced,
    SpawnedTemporary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ShieldRoundPolicy {
    DestroyAtRoundEnd,
    ResetToMax,
    RetainState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UnitDeathReason {
    Combat,
    Suicide,
    DominionCore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BuildingDestroyedReason {
    Combat,
    TeamDefeated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ShieldDestroyedReason {
    EnergyDepleted,
    OwnerDestroyed,
    RoundEnd,
    Scripted,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TerrainRemovedReason {
    TimeExpired,
    RoundExpired,
    GridDepleted,
    Cleared,
    Unknown,
}

/// Reason a buff was removed from its actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum BuffRemovedReason {
    /// Duration elapsed during normal tick updates.
    Expired,
    /// Explicitly stripped by a skill, technology, or cleansing effect.
    Removed,
    /// Stripped when the actor changed teams.
    TeamChanged,
    /// Stripped when the actor's technologies were disabled.
    TechnologyDisabled,
    /// Cleared during actor teardown.
    Cleared,
    Unknown,
}

/// Carried shield controller state while its battlefield shield is inactive.
/// Re-enabling after EMP restores the saved energy record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ShieldControllerState {
    pub enabled: bool,
    pub energy_record: i32,
    /// The one-based recovery tick, absent when the shield cannot regenerate.
    pub recover_due_tick: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ShieldState {
    pub active: bool,
    #[serde(default)]
    pub active_order: Option<u32>,
    pub controller: Option<ShieldControllerState>,
    pub energy: GaugeI32,
    #[serde(default)]
    pub owner: Option<ObjectRef>,
    pub position: QVec3,
    pub radius: i64,
    pub round_policy: ShieldRoundPolicy,
    pub shield_id: u64,
    pub source_kind: ShieldSourceKind,
    pub team_id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum TerrainType {
    Fire,
    Oil,
    Fog,
    Acid,
    RecoveryZone,
    FogSand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TerrainGridState {
    pub origin_x: i64,
    pub origin_y: i64,
    pub rows: Vec<u32>,
    pub size_x: u32,
    pub size_y: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TerrainLogicLifetime {
    pub elapsed: i32,
    pub limit: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TerrainApplicationState {
    #[serde(default)]
    pub periodic_clock: Option<TerrainEffectClock>,
    pub unit_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TerrainEffectClock {
    pub duration: i32,
    pub elapsed: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TerrainState {
    #[serde(default)]
    pub applications: Vec<TerrainApplicationState>,
    #[serde(default)]
    pub grid: Option<TerrainGridState>,
    #[serde(default)]
    pub logic_lifetime: Option<TerrainLogicLifetime>,
    pub position: QVec3,
    pub radius: i64,
    #[serde(default)]
    pub remaining_rounds: Option<u32>,
    #[serde(default)]
    pub team_id: Option<u32>,
    pub terrain_id: u64,
    pub terrain_type: TerrainType,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TransitionEvents {
    #[serde(default)]
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub payload: EventPayload,
    #[serde(default)]
    pub source: Option<ObjectRef>,
    #[serde(default)]
    pub source_team_id: Option<u32>,
    #[serde(default)]
    pub subject: Option<ObjectRef>,
    #[serde(default)]
    pub target: Option<ObjectRef>,
}

impl Event {
    #[must_use]
    pub const fn kind(&self) -> EventKind {
        self.payload.kind()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    ProjectileReleased,
    ProjectileRemoved,
    Damage,
    UnitCreated,
    UnitDied,
    BuildingDestroyed,
    UnitTeamChanged,
    ShieldCreated,
    ShieldDestroyed,
    TerrainCreated,
    TerrainRemoved,
    Healing,
    BuffApplied,
    BuffRemoved,
    BattleSkillResolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventPayload {
    ProjectileReleased {
        skill_slot: Option<u16>,
        weapon_index: Option<i32>,
    },
    ProjectileRemoved {
        #[serde(default)]
        absorbed_by: Option<ObjectRef>,
        intercepted: bool,
        position: QVec3,
    },
    Damage {
        amount: i32,
        /// Zero-based slot index of the source skill that dealt the damage, or
        /// null for non-skill damage such as death explosions, commander
        /// skills, airdrops, or ground fire.
        #[serde(default)]
        skill_slot: Option<u16>,
    },
    UnitCreated {
        position: QVec3,
        team_id: u32,
        unit_type_id: u32,
    },
    UnitDied {
        position: QVec3,
        reason: UnitDeathReason,
    },
    BuildingDestroyed {
        position: QVec3,
        reason: BuildingDestroyedReason,
    },
    UnitTeamChanged {
        new_team_id: u32,
        previous_team_id: u32,
    },
    ShieldCreated {
        position: QVec3,
        source_kind: ShieldSourceKind,
        team_id: u32,
    },
    ShieldDestroyed {
        position: QVec3,
        reason: ShieldDestroyedReason,
    },
    TerrainCreated {
        position: QVec3,
        radius: i64,
        team_id: Option<u32>,
        terrain_type: TerrainType,
    },
    TerrainRemoved {
        position: QVec3,
        reason: TerrainRemovedReason,
    },
    Healing {
        amount: i32,
    },
    /// A buff applied or refreshed on the target. `buff_id` identifies its
    /// pack-defined buff or technology entry, and `duration` is the remaining
    /// tick count once applied.
    BuffApplied {
        buff_id: u32,
        duration: i32,
    },
    BuffRemoved {
        buff_id: u32,
        reason: BuffRemovedReason,
    },
    BattleSkillResolved {
        interrupted_by: Option<ObjectRef>,
        position: QVec3,
        radius: i64,
        sub_index: u32,
    },
}

impl EventPayload {
    #[must_use]
    pub const fn kind(&self) -> EventKind {
        match self {
            Self::ProjectileReleased { .. } => EventKind::ProjectileReleased,
            Self::ProjectileRemoved { .. } => EventKind::ProjectileRemoved,
            Self::Damage { .. } => EventKind::Damage,
            Self::UnitCreated { .. } => EventKind::UnitCreated,
            Self::UnitDied { .. } => EventKind::UnitDied,
            Self::BuildingDestroyed { .. } => EventKind::BuildingDestroyed,
            Self::UnitTeamChanged { .. } => EventKind::UnitTeamChanged,
            Self::ShieldCreated { .. } => EventKind::ShieldCreated,
            Self::ShieldDestroyed { .. } => EventKind::ShieldDestroyed,
            Self::TerrainCreated { .. } => EventKind::TerrainCreated,
            Self::TerrainRemoved { .. } => EventKind::TerrainRemoved,
            Self::Healing { .. } => EventKind::Healing,
            Self::BuffApplied { .. } => EventKind::BuffApplied,
            Self::BuffRemoved { .. } => EventKind::BuffRemoved,
            Self::BattleSkillResolved { .. } => EventKind::BattleSkillResolved,
        }
    }
}

#[must_use]
pub const fn event_kind_name(kind: EventKind) -> &'static str {
    match kind {
        EventKind::ProjectileReleased => "projectile_released",
        EventKind::ProjectileRemoved => "projectile_removed",
        EventKind::Damage => "damage",
        EventKind::UnitCreated => "unit_created",
        EventKind::UnitDied => "unit_died",
        EventKind::BuildingDestroyed => "building_destroyed",
        EventKind::UnitTeamChanged => "unit_team_changed",
        EventKind::ShieldCreated => "shield_created",
        EventKind::ShieldDestroyed => "shield_destroyed",
        EventKind::TerrainCreated => "terrain_created",
        EventKind::TerrainRemoved => "terrain_removed",
        EventKind::BattleSkillResolved => "battle_skill_resolved",
        EventKind::Healing => "healing",
        EventKind::BuffApplied => "buff_applied",
        EventKind::BuffRemoved => "buff_removed",
    }
}

/// Validates object reference kinds, non-zero IDs, and causal attribution on `event`.
///
/// # Errors
///
/// Returns [`Error::Invalid`] if any object reference or payload invariant is violated.
pub fn validate_event_refs(event: &Event) -> Result<()> {
    let name = event_kind_name(event.kind());
    for reference in [event.subject, event.source, event.target]
        .into_iter()
        .flatten()
    {
        if reference.id == 0 {
            return Err(Error::invalid(format!("{name} has a zero object identity")));
        }
    }
    let subject = event.subject.map(|reference| reference.kind);
    let source = event.source.map(|reference| reference.kind);
    let target_required = matches!(
        event.payload,
        EventPayload::Damage { .. }
            | EventPayload::Healing { .. }
            | EventPayload::BuffApplied { .. }
            | EventPayload::BuffRemoved { .. }
    );
    if target_required && event.target.is_none() {
        return Err(Error::invalid(format!("{name} event requires target")));
    }
    let expected = match event.payload {
        EventPayload::ProjectileReleased { .. } | EventPayload::ProjectileRemoved { .. } => {
            Some(ObjectKind::Projectile)
        }
        EventPayload::UnitCreated { .. }
        | EventPayload::UnitDied { .. }
        | EventPayload::UnitTeamChanged { .. } => Some(ObjectKind::Unit),
        EventPayload::BuildingDestroyed { .. } => Some(ObjectKind::Building),
        EventPayload::ShieldCreated { .. } | EventPayload::ShieldDestroyed { .. } => {
            Some(ObjectKind::Shield)
        }
        EventPayload::TerrainCreated { .. } | EventPayload::TerrainRemoved { .. } => {
            Some(ObjectKind::Terrain)
        }
        EventPayload::BattleSkillResolved { .. } => Some(ObjectKind::BattleSkill),
        EventPayload::Damage { .. } if subject.is_some() => Some(ObjectKind::Projectile),
        _ => None,
    };
    if subject != expected {
        return Err(Error::invalid(format!("{name} has an invalid object kind")));
    }
    if !valid_event_cause(event, source) {
        return Err(Error::invalid(format!(
            "invalid {name} payload or attribution"
        )));
    }
    Ok(())
}

fn valid_event_cause(event: &Event, source: Option<ObjectKind>) -> bool {
    let from_damage = matches!(
        source,
        Some(
            ObjectKind::Unit
                | ObjectKind::Building
                | ObjectKind::Projectile
                | ObjectKind::BattleSkill
                | ObjectKind::Terrain
        )
    ) && event.source_team_id.is_some();
    let shield = |reference: ObjectRef| reference.kind == ObjectKind::Shield && reference.id > 0;
    match event.payload {
        EventPayload::ProjectileReleased {
            skill_slot,
            weapon_index,
        } => skill_slot.is_some() == weapon_index.is_some(),
        EventPayload::ProjectileRemoved {
            intercepted,
            absorbed_by,
            ..
        } => absorbed_by.is_none_or(|reference| !intercepted && shield(reference)),
        EventPayload::Damage { amount, .. } => amount > 0 && from_damage,
        EventPayload::UnitCreated { .. } => {
            matches!(source, Some(ObjectKind::BattleSkill | ObjectKind::Unit))
                && event.source_team_id.is_some()
        }
        EventPayload::UnitDied { reason, .. } => match reason {
            UnitDeathReason::Combat => from_damage,
            UnitDeathReason::Suicide => {
                event.subject == event.source && event.source_team_id.is_some()
            }
            UnitDeathReason::DominionCore => {
                source == Some(ObjectKind::Unit) && event.source_team_id.is_some()
            }
        },
        EventPayload::BuildingDestroyed { reason, .. } => match reason {
            BuildingDestroyedReason::Combat => from_damage,
            BuildingDestroyedReason::TeamDefeated => {
                source.is_none() && event.source_team_id.is_none()
            }
        },
        EventPayload::UnitTeamChanged {
            previous_team_id,
            new_team_id,
        } => {
            previous_team_id != new_team_id
                && source.is_none()
                && event.source_team_id.is_none()
                && event.target.is_none()
        }
        EventPayload::ShieldCreated { .. } => {
            matches!(source, Some(ObjectKind::BattleSkill | ObjectKind::Unit))
        }
        EventPayload::ShieldDestroyed { reason, .. } => {
            reason != ShieldDestroyedReason::EnergyDepleted || from_damage
        }
        EventPayload::TerrainCreated { radius, .. } => {
            radius >= 0
                && matches!(
                    source,
                    Some(ObjectKind::BattleSkill | ObjectKind::Unit | ObjectKind::Terrain)
                )
        }
        EventPayload::Healing { amount } => amount > 0 && source.is_none(),
        EventPayload::BattleSkillResolved {
            radius,
            interrupted_by,
            ..
        } => {
            radius >= 0
                && interrupted_by.is_none_or(shield)
                && source.is_none()
                && event.source_team_id.is_some()
                && event.target.is_none()
        }
        EventPayload::BuffApplied { .. } => matches!(
            source,
            None | Some(
                ObjectKind::BattleSkill
                    | ObjectKind::Unit
                    | ObjectKind::Terrain
                    | ObjectKind::Building
            )
        ),
        EventPayload::TerrainRemoved { .. } | EventPayload::BuffRemoved { .. } => true,
    }
}

#[cfg(test)]
mod tests {
    /// The fields of every struct `source` declares, and of every variant of
    /// its `EventPayload`, by the type that declares them.
    fn declared(source: &str) -> Vec<(String, Vec<String>)> {
        let mut types = Vec::new();
        let mut current: Option<(String, String, Vec<String>)> = None;
        let mut in_payload = false;
        for line in source.lines() {
            if line.starts_with("pub enum EventPayload") {
                in_payload = true;
            } else if in_payload && line == "}" {
                in_payload = false;
            }
            if let Some((indent, name, fields)) = &mut current {
                if line == format!("{indent}}}") || line == format!("{indent}}},") {
                    types.push((std::mem::take(name), std::mem::take(fields)));
                    current = None;
                    continue;
                }
                let field = line.trim_start();
                if field.starts_with("//") || field.starts_with("#[") || field.is_empty() {
                    continue;
                }
                let field = field.strip_prefix("pub ").unwrap_or(field);
                if let Some((name, _)) = field.split_once(": ") {
                    fields.push(name.to_owned());
                }
                continue;
            }
            let indent = &line[..line.len() - line.trim_start().len()];
            let Some(head) = line.trim_start().strip_suffix(" {") else {
                continue;
            };
            let name = if let Some(name) = head.strip_prefix("pub struct ") {
                name
            } else if in_payload && indent == "    " && !head.contains(' ') {
                head
            } else {
                continue;
            };
            current = Some((indent.to_owned(), name.to_owned(), Vec::new()));
        }
        types
    }

    /// Every hashed type declares its fields in byte order, which is what
    /// makes canonical JSON encoding write every object's keys sorted without
    /// sorting anything itself.
    #[test]
    fn the_model_declares_every_field_in_byte_order() {
        let types = declared(include_str!("model.rs"));
        assert!(types.iter().any(|(name, _)| name == "LiveUnitState"));
        assert!(types.iter().any(|(name, _)| name == "UnitCreated"));
        assert!(types.iter().any(|(name, _)| name == "TickFrame"));
        for (name, fields) in types {
            let mut sorted = fields.clone();
            sorted.sort();
            assert_eq!(fields, sorted, "{name} declares its fields out of order");
        }
    }
}
