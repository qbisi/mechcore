use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::{build_catalog as bc, skills as sk};

use crate::{Error, Result};

/// The integer form of [`SPACE_UNITS_PER_METER`], for whole-meter checks on
/// values that have already been quantized.
pub(crate) const SPACE_UNITS_PER_METER_SCALE: i64 = 1_000;
#[allow(
    clippy::cast_precision_loss,
    reason = "the scale is a small power of ten and is exact in f64"
)]
const SPACE_UNITS_PER_METER: f64 = SPACE_UNITS_PER_METER_SCALE as f64;
const Q32_UNITS_PER_ONE: f64 = 4_294_967_296.0;
/// The integer form of [`TIME_UNITS_PER_SECOND`].
pub(crate) const TIME_UNITS_PER_SECOND_SCALE: i64 = 2_000;
#[allow(clippy::cast_precision_loss, reason = "2000 is exact in f64")]
const TIME_UNITS_PER_SECOND: f64 = TIME_UNITS_PER_SECOND_SCALE as f64;
const MILLIDEGREES_PER_DEGREE: f64 = 1_000.0;

/// The catalog stores metres. Keep the validated millimetres shared by all
/// searches and movement checks instead of rounding every candidate again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CollisionRadius(i64);

impl TryFrom<f64> for CollisionRadius {
    type Error = Error;

    fn try_from(metres: f64) -> Result<Self> {
        validate_scaled(metres, SPACE_UNITS_PER_METER, "collision_radius", true)?;
        Ok(Self(quantize_i64(metres, SPACE_UNITS_PER_METER)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UnitConfig {
    pub(crate) type_name: String,
    pub(crate) unit_type_id: u32,
    /// Slot ID, update order, and skill slug of the unit's main skill slot.
    pub(crate) main_slot_id: String,
    pub(crate) main_order: i32,
    pub(crate) main_skill_slug: String,
    /// Resolved modifier/range/EMP/ammo-pool policy for the main skill slot.
    pub(crate) main_policy: bc::ResolvedSlotPolicy,
    /// Optional explicit shield damage, direct buff, and terrain effect declared
    /// on the main skill's `effects.on_hit`.
    pub(crate) main_shield_damage: Option<i64>,
    pub(crate) main_buff: Option<BuffSpec>,
    pub(crate) main_terrain: Option<SkillTerrainConfig>,
    /// Shared ammunition pools declared on this unit.
    pub(crate) ammo_pools: BTreeMap<String, sk::AmmoPoolSpec>,
    pub(crate) formation: FormationConfig,
    pub(crate) domain: UnitDomain,
    /// Unit size classification.
    pub(crate) size: UnitSize,
    pub(crate) max_life: i64,
    collision_radius: CollisionRadius,
    pub(crate) move_speed: f64,
    pub(crate) rotate_speed: f64,
    pub(crate) has_body: bool,
    /// When `true`, the unit moves at full speed regardless of facing direction.
    pub(crate) free_move: bool,
    pub(crate) independent_aim: Option<bool>,
    /// When `true`, the unit runs an independent unit-level target search that
    /// drives movement separately from individual skills.
    pub(crate) mech_search: bool,
    pub(crate) rvo: RvoConfig,
    /// Underground movement parameters for units that burrow to move and
    /// surface to attack.
    pub(crate) underground: Option<UndergroundConfig>,
    pub(crate) attack: AttackConfig,
    /// Extra weapon skills declared in `skill_slots` alongside the main skill.
    pub(crate) extra_weapons: Vec<ExtraWeaponConfig>,
    /// Explosion parameters when the main skill destroys its owner and deals
    /// area damage on death.
    pub(crate) explosion: Option<ExplosionConfig>,
}

/// Production-line parameters for a `gate_production` skill: optional MCFR
/// source identity, spawned unit type, level rule, batch and concurrent-alive
/// caps (0 for unbounded), units per batch, spawn interval in seconds, appear
/// delay in seconds, coordinate frame, and right/forward spawn offsets in metres.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct TechnologyProduction {
    pub(crate) source_id: Option<i32>,
    pub(crate) unit_type_id: u32,
    pub(crate) level: ProductionLevel,
    pub(crate) max_batch: u32,
    pub(crate) max_alive: u32,
    pub(crate) per_time: u32,
    pub(crate) interval: f64,
    pub(crate) appear: f64,
    pub(crate) frame: ProductionFrame,
    pub(crate) offsets: Vec<ProductionOffset>,
}

/// Level inheritance rule for units spawned by a production line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProductionLevel {
    Parent,
    Fixed(u32),
}

/// Coordinate frame rotating a production line's spawn offsets: either the
/// owner's root facing or its turret/body facing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProductionFrame {
    Parent,
    ParentBody,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ProductionOffset {
    pub(crate) x: f64,
    pub(crate) y: f64,
}

/// Terrain effect declared on a skill's `effects.on_hit`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SkillTerrainConfig {
    pub(crate) kind: bc::SkillTerrainKind,
    pub(crate) radius: Option<f64>,
    pub(crate) life_time: Option<f64>,
    pub(crate) fire_life_time: Option<f64>,
    pub(crate) rounds: u32,
    pub(crate) attack_range_rate: Option<f64>,
    pub(crate) buff: Option<BuffSpec>,
}

impl SkillTerrainConfig {
    /// Returns the fog attack-range rate quantized to raw Q32.32.
    pub(crate) fn attack_range_rate_q32(&self) -> i64 {
        readable_q32(self.attack_range_rate.unwrap_or(0.0))
    }
}

/// Extra weapon slot configuration and its compiled [`SkillSpec`] definition.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExtraWeaponConfig {
    pub(crate) slot_id: String,
    pub(crate) order: i32,
    pub(crate) skill_slug: String,
    /// Unlocking technology ID, or `None` when `unlock: "always"`.
    pub(crate) technology: Option<i32>,
    /// Fight-entry initial state (`Active`, `Gated`, or `Locked`).
    pub(crate) initial_state: bc::SlotInitialState,
    /// Whether this slot is withheld while its owner is flank/ambush travelling
    /// and installed on arrival.
    pub(crate) deferred_on_travel: bool,
    /// Whether this slot's weapons join the host's main weapon group.
    pub(crate) joins_main_group: bool,
    /// Optional range-offset / attack-angle overrides for `join_group` slots.
    pub(crate) join_overrides: Option<bc::SlotOverrides>,
    /// Resolved modifier-routing, range-source, EMP, and ammo-pool policy.
    pub(crate) policy: bc::ResolvedSlotPolicy,
    /// Primary damage amount model declared in `effects.on_hit`, if any.
    pub(crate) damage_amount: Option<bc::DamageAmount>,
    /// Explicit damage dealt to energy shields when present, overriding normal
    /// hit damage against shields.
    pub(crate) shield_damage: Option<i64>,
    /// Terrain left on impact (`fire`, `oil`, `fog`, or `acid`).
    pub(crate) terrain: Option<SkillTerrainConfig>,
    /// Direct buff written on struck targets.
    pub(crate) buff: Option<BuffSpec>,
    /// Production line gated by this `gate_production` skill when a batch is due.
    pub(crate) production: Option<TechnologyProduction>,
    /// Self-destruct explosion parameters triggered via `on_cast.self_destruct`.
    pub(crate) explosion: Option<ExplosionConfig>,
    pub(crate) attack: AttackConfig,
}

/// Shared core buff specification embedded by unit/technology buff configs,
/// buff sources, skill buffs, missile buffs, and runtime buff applications.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "buff row flags are independent booleans"
)]
pub(crate) struct BuffSpec {
    pub(crate) id: u32,
    pub(crate) divide: i32,
    pub(crate) additive: bool,
    /// Duration in Q32.32 seconds (or zero when tick-resolved separately).
    pub(crate) duration_q32: i64,
    /// Periodic step interval in Q32.32 seconds.
    pub(crate) step_q32: i64,
    /// Whether invincibility blocks this buff.
    pub(crate) debuff: bool,
    /// While active, blocks debuffs on the unit.
    pub(crate) invincible: bool,
    /// While active, disables the unit's technologies.
    pub(crate) disables_technology: bool,
    /// While active, suppresses repair and lifesteal healing.
    pub(crate) disables_recover: bool,
    /// Clears this self-applied buff when the unit's technologies are disabled.
    pub(crate) clears_when_technologies_disabled: bool,
    /// Flat move speed adjustment, in whole metres per second.
    pub(crate) move_speed_value: i64,
    /// Move speed multiplier rate in Q32.32.
    pub(crate) move_speed_rate: i64,
    /// Outgoing damage multiplier rate in Q32.32.
    pub(crate) damage_rate: i64,
    /// Incoming damage amplification rate in Q32.32.
    pub(crate) amplify_damage_rate: i64,
    /// Flat main-weapon range adjustment, in whole metres.
    pub(crate) attack_range_value: i64,
    /// Main-weapon range multiplier rate in Q32.32.
    pub(crate) attack_range_rate: i64,
    /// Extra-weapon range multiplier rate in Q32.32.
    pub(crate) extra_attack_range_rate: i64,
    /// Periodic life change rate as a Q32.32 fraction of max life per step.
    pub(crate) life_change_rate: i64,
    /// One-shot life change rate as a Q32.32 fraction of current life on apply.
    pub(crate) current_life_rate: i64,
    /// Maximum life multiplier rate in Q32.32 written to the unit channel.
    pub(crate) max_life_rate: i64,
}

impl BuffSpec {
    /// Builds a [`BuffSpec`] from a human-readable [`bc::SkillBuffSpec`].
    pub(crate) fn from_skill_buff(src: &bc::SkillBuffSpec) -> Self {
        Self {
            id: src.id,
            divide: src.divide,
            additive: src.additive,
            duration_q32: metres_q32(src.duration),
            step_q32: metres_q32(src.step_time),
            debuff: src.debuff,
            invincible: src.invincible,
            disables_technology: src.disable_technology,
            move_speed_value: quantize_i64(src.move_speed_value, 1.0),
            move_speed_rate: readable_q32(src.move_speed_rate),
            amplify_damage_rate: readable_q32(src.amplify_damage_rate),
            attack_range_value: quantize_i64(src.attack_range_value, 1.0),
            attack_range_rate: readable_q32(src.attack_range_rate),
            extra_attack_range_rate: readable_q32(src.extra_attack_range_rate),
            current_life_rate: readable_q32(src.current_life_rate),
            ..Self::default()
        }
    }

    /// Builds a [`BuffSpec`] from an inline `behaviors_v1` [`mechcore_document::FsmBuffSpec`].
    pub(crate) fn from_fsm_buff(src: &mechcore_document::FsmBuffSpec) -> Self {
        Self {
            id: src.id,
            divide: src.divide,
            additive: src.additive,
            duration_q32: src.duration_q32,
            step_q32: src.step_q32,
            debuff: src.debuff,
            invincible: src.invincible,
            disables_technology: src.disable_technology,
            move_speed_value: src.move_speed_value,
            move_speed_rate: src.move_speed_rate,
            amplify_damage_rate: src.amplify_damage_rate,
            attack_range_value: src.attack_range_value,
            attack_range_rate: src.attack_range_rate,
            extra_attack_range_rate: src.extra_attack_range_rate,
            current_life_rate: src.current_life_rate,
            ..Self::default()
        }
    }

    /// Builds a [`BuffSpec`] from a catalog equipment/technology buff block.
    pub(crate) fn from_buff_block(buff: &bc::BuffBlock) -> Self {
        Self {
            id: buff.id,
            divide: buff.divide,
            additive: buff.additive,
            duration_q32: buff.duration,
            step_q32: buff.step_time,
            debuff: buff.debuff,
            invincible: buff.invincible,
            disables_technology: buff.disable_technology,
            disables_recover: buff.disable_recover,
            clears_when_technologies_disabled: buff.clear_when_technologies_disabled,
            move_speed_rate: buff.speed_rate,
            damage_rate: buff.damage_rate,
            amplify_damage_rate: buff.amplify_damage_rate,
            attack_range_value: buff.attack_range_value,
            attack_range_rate: buff.attack_range_rate,
            extra_attack_range_rate: buff.extra_attack_range_rate,
            life_change_rate: buff.life_change_rate,
            max_life_rate: buff.max_life_rate,
            ..Self::default()
        }
    }

    /// Builds a [`BuffSpec`] from a catalog commander-skill buff row.
    pub(crate) fn from_skill_buff_row(row: &bc::SkillBuffRow) -> Self {
        Self {
            id: row.id,
            divide: row.divide,
            additive: row.additive,
            duration_q32: row.duration,
            step_q32: row.step_time,
            debuff: row.debuff,
            invincible: row.invincible,
            disables_technology: row.disable_technology,
            move_speed_rate: row.move_speed_rate,
            amplify_damage_rate: row.amplify_damage_rate,
            attack_range_rate: row.attack_range_rate,
            extra_attack_range_rate: row.extra_attack_range_rate,
            life_change_rate: row.life_change_rate,
            ..Self::default()
        }
    }

    /// Builds a [`BuffSpec`] from a catalog missile contraption buff row.
    pub(crate) fn from_missile_buff_row(row: &bc::MissileBuffRow) -> Self {
        Self {
            id: row.id,
            divide: row.divide,
            additive: row.additive,
            duration_q32: row.duration,
            debuff: row.debuff,
            move_speed_rate: row.move_speed_rate,
            ..Self::default()
        }
    }

    /// Builds a [`BuffSpec`] from a tower destruction buff row.
    pub(crate) fn from_destroyed_buff(id: u32, row: &bc::DestroyedBuff) -> Self {
        Self {
            id,
            divide: row.buff_divide,
            additive: row.additive,
            debuff: row.debuff,
            clears_when_technologies_disabled: row.clear_when_technologies_disabled,
            move_speed_rate: row.move_speed_rate,
            damage_rate: row.damage_rate,
            amplify_damage_rate: row.amplify_damage_rate,
            ..Self::default()
        }
    }

    /// Whether any represented stat/life modifier on this buff is negative.
    pub(crate) const fn harmful(&self) -> bool {
        self.life_change_rate < 0
            || self.move_speed_rate < 0
            || self.amplify_damage_rate > 0
            || self.attack_range_value < 0
            || self.attack_range_rate < 0
            || self.extra_attack_range_rate < 0
    }
}

/// Death-explosion parameters: deals `amount` within the skill's splash radius,
/// optionally hitting allies and leaving fire.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExplosionConfig {
    /// Level-1 static attack base carried by self-destruct skills for MCFR
    /// `attack_damage` snapshots and `owner_stat(attack)` explosions.
    pub(crate) attack_base: i64,
    pub(crate) amount: bc::ExplosionAmount,
    /// When `true`, the explosion damages friendly units as well as enemies.
    pub(crate) friendly_fire: bool,
    pub(crate) dead_fire: Option<DeadFire>,
}

/// Ground fire left on death: burn duration in seconds and radius in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct DeadFire {
    pub(crate) life_time: f64,
    pub(crate) radius: f64,
}

/// Underground movement timing (in seconds) and range (in metres).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct UndergroundConfig {
    /// Duration to burrow underground, in seconds.
    pub(crate) enter: f64,
    /// Duration to surface, in seconds.
    pub(crate) exit: f64,
    /// Duration into surfacing during which the unit remains hidden, in seconds.
    pub(crate) exit_keep: f64,
    /// Attack-range threshold used while underground to trigger surfacing, in metres.
    pub(crate) attack_range: f64,
}

impl UndergroundConfig {
    pub(crate) fn enter_time_units(&self) -> u64 {
        quantize_u64(self.enter, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn exit_time_units(&self) -> u64 {
        quantize_u64(self.exit, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn exit_keep_time_units(&self) -> u64 {
        quantize_u64(self.exit_keep, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn attack_range(&self) -> i64 {
        quantize_i64(self.attack_range, SPACE_UNITS_PER_METER)
    }

    fn validate(&self) -> Result<()> {
        validate_scaled(
            self.enter,
            TIME_UNITS_PER_SECOND,
            "underground.enter",
            false,
        )?;
        validate_scaled(self.exit, TIME_UNITS_PER_SECOND, "underground.exit", false)?;
        validate_scaled(
            self.exit_keep,
            TIME_UNITS_PER_SECOND,
            "underground.exit_keep",
            true,
        )?;
        validate_scaled(
            self.attack_range,
            SPACE_UNITS_PER_METER,
            "underground.attack_range",
            false,
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct RvoConfig {
    pub(crate) outer_radius: f64,
    pub(crate) inner_radius: f64,
    pub(crate) size: RvoSize,
    pub(crate) collider_priority: i32,
    pub(crate) priority: f64,
}

impl RvoConfig {
    pub(crate) fn outer_radius(&self) -> i64 {
        quantize_i64(self.outer_radius, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn inner_radius(&self) -> i64 {
        quantize_i64(self.inner_radius, SPACE_UNITS_PER_METER)
    }

    #[allow(clippy::cast_possible_truncation)]
    pub(crate) fn priority_q32(&self) -> i64 {
        (self.priority * Q32_UNITS_PER_ONE).trunc() as i64
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RvoSize {
    Xs,
    S,
    M,
    L,
    Xl,
    Xxl,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FormationConfig {
    pub(crate) members: u32,
    pub(crate) slot_size: f64,
    pub(crate) footprint: FormationFootprint,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FormationFootprint {
    pub(crate) width: f64,
    pub(crate) depth: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum UnitDomain {
    Ground,
    Air,
}

pub(crate) use mechcore_document::targets::UnitSize;

#[derive(Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the skill row's flags are independent fields"
)]
pub(crate) struct AttackConfig {
    /// Projectile interception resistance strength (zero for non-projectile
    /// skills).
    pub(crate) projectile_strength: i32,
    pub(crate) base_damage: i64,
    pub(crate) min_range: f64,
    pub(crate) range: f64,
    pub(crate) attack_half_angle: f64,
    pub(crate) targets: AttackTargets,
    pub(crate) lock_target: bool,
    pub(crate) quick_switch_target: bool,
    pub(crate) timing: AttackTiming,
    pub(crate) splash_radius: f64,
    /// When `true`, hits deal fire damage and ignite oil terrain within splash
    /// radius.
    pub(crate) fire_damage: bool,
    pub(crate) weapons: WeaponTopology,
    /// Whether this skill is a melee attack (also determines melee vs. ranged
    /// targeting category membership).
    pub(crate) melee: bool,
    /// When `true`, hits pass through battlefield shields instead of being
    /// intercepted by them.
    pub(crate) crosses_shields: bool,
    /// Additional attack range (in metres) against shields for skills that do
    /// not cross shields, used for both shield-blocking checks and firing.
    pub(crate) extra_shield_range: f64,
    /// When `true`, target search scores candidates relative to each weapon's
    /// default rest rotation.
    pub(crate) default_rotation_search: bool,
    /// Impact center, windup interruption, stealth retention, shield blocking,
    /// and optional expanding wave geometry.
    pub(crate) impact: SkillImpact,
    /// Side-arm targeting and delay parameters for side-arm weapon skills.
    pub(crate) side_arm: Option<SideArm>,
    pub(crate) path: AttackPath,
    /// Magazine capacity and reload time for magazine-fed skills.
    pub(crate) magazine: Option<Magazine>,
}

/// Compiled impact geometry and visibility flags from [`bc::SkillImpact`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SkillImpact {
    pub(crate) origin: bc::ImpactOrigin,
    pub(crate) windup_interrupt: bc::WindupInterrupt,
    pub(crate) retained_reaches_stealth: bool,
    pub(crate) shield_blocks_center: bool,
    pub(crate) wave: Option<ImpactWave>,
}

/// Expanding splash parameters: every `interval` seconds the splash radius
/// grows by `step_radius` metres until reaching the skill's full splash radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ImpactWave {
    pub(crate) interval: f64,
    pub(crate) step_radius: f64,
}

impl ImpactWave {
    /// How much further the splash reaches each step, in space units.
    pub(crate) fn step_radius(&self) -> i64 {
        quantize_i64(self.step_radius, SPACE_UNITS_PER_METER)
    }
}

/// Side-arm parameters: maximum search radius around the main skill's locked
/// target (metres) and firing delay after the main skill starts an attack
/// (seconds).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SideArm {
    pub(crate) search_range: f64,
    pub(crate) fire_delay: f64,
}

impl SideArm {
    pub(crate) fn search_range_units(&self) -> i64 {
        quantize_i64(self.search_range, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn fire_delay_time_units(&self) -> u64 {
        quantize_u64(self.fire_delay, TIME_UNITS_PER_SECOND)
    }
}

/// Magazine parameters: rounds fired before reloading and reload duration in
/// seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Magazine {
    pub(crate) capacity: u32,
    pub(crate) reload: f64,
}

impl Magazine {
    pub(crate) fn reload_time_units(&self) -> u64 {
        quantize_u64(self.reload, TIME_UNITS_PER_SECOND)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AttackTargets {
    pub(crate) ground: bool,
    pub(crate) air: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct AttackTiming {
    pub(crate) interval: f64,
    pub(crate) interval_offset: f64,
    pub(crate) initial_cooldown: f64,
    pub(crate) prepare: f64,
    pub(crate) attack_point: f64,
    pub(crate) backswing: f64,
    pub(crate) cooling: f64,
}

pub(crate) use mechcore_document::skills::WeaponLayout;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WeaponTopology {
    pub(crate) layout: WeaponLayout,
    /// Whether this slot is scheduled as a side arm alternating with the main skill.
    pub(crate) is_side_arm: bool,
    /// Pack-defined weapon indices in firing order.
    pub(crate) indices: Vec<i32>,
    pub(crate) per_skill: u32,
    pub(crate) fusillade: Option<bool>,
    pub(crate) allow_same_target: Option<bool>,
    pub(crate) rotation_speed: Option<f64>,
    /// When `true`, each weapon has a fixed transform parented to the unit and
    /// updates its rotation only when explicitly synced to the unit's facing.
    pub(crate) fixed_to_body: bool,
    /// Per-weapon default rest angle and left/right traversal limits in the
    /// order of `indices`; `None` when all weapons rotate freely.
    pub(crate) arcs: Option<Vec<WeaponArc>>,
    /// Mount reference frame for weapon arcs: the unit body/turret when
    /// [`WeaponMount::MechBody`], or the unit root otherwise.
    pub(crate) mount: WeaponMount,
}

/// Reference frame on which a skill's weapons are mounted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum WeaponMount {
    #[default]
    Default,
    Mech,
    MechBody,
}

/// One weapon's rotation in degrees: where it rests from the unit's rotation,
/// and how far it may turn to either side, a side that is absent turning
/// freely.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WeaponArc {
    pub(crate) default: i32,
    pub(crate) left: Option<i32>,
    pub(crate) right: Option<i32>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AttackPath {
    Projectile {
        count: u32,
        release_interval: f64,
        speed: f64,
        target_offset_radius: f64,
        evenly_allocate_targets: bool,
        extra_search_range: f64,
        pre_flight_height: f64,
        simulated_motion: bool,
        interceptible: bool,
        max_life: i64,
    },
    Direct,
    /// Self-destruction attack that kills the attacking unit when it fires.
    Suicide,
    /// Preemptive support skill whose attack gates a production line without
    /// dealing direct damage.
    Support,
    /// Preemptive area attack that triggers once at least `target_count`
    /// enemies stand within `select_radius` metres of the unit.
    Around {
        select_radius: f64,
        target_count: u32,
    },
    Laser {
        damage_multipliers: Vec<f64>,
    },
    ControlBeam {
        warmup_attack_count: u32,
        warmup_damage_multiplier: f64,
        /// Buff IDs preserved on a unit when team-conversion clears its buffs.
        keeps_buffs: Vec<u32>,
    },
    /// Sweeping area attack: a `length` by `width` metre strip swept across the
    /// target for `damage_times` hits spaced `damage_interval` seconds apart
    /// after `damage_delay`, with per-target-radius hit caps in `hit_caps`.
    Sweep {
        perpendicular: bool,
        length: u32,
        width: u32,
        sweeps: u32,
        damage_times: u32,
        damage_interval: f64,
        damage_delay: f64,
        hit_caps: Vec<SweepHitCap>,
    },
}

/// Maximum sweep hits allowed against a target of the given radius threshold.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SweepHitCap {
    pub(crate) radius: f64,
    pub(crate) hits: u32,
}

pub(crate) struct UnitConfigs {
    units: BTreeMap<String, UnitConfig>,
}

pub(crate) struct SimulationConfig {
    pub(crate) game_build: String,
    pub(crate) units: UnitConfigs,
    pub(crate) towers: TowersConfig,
    pub(crate) maps: MapsConfig,
}

/// `maps` section of [`bc::BuildCatalog`]: what each standard 1v1 map puts on the board.
#[derive(Debug, Clone)]
pub(crate) struct MapsConfig {
    /// Map data name keyed by map ID; multiple map IDs may share one dataset.
    maps: BTreeMap<i32, String>,
    /// Territory layout name associated with each map dataset.
    layouts: BTreeMap<String, String>,
    /// Layout names present in `map_layouts`.
    map_layouts: BTreeSet<String>,
    /// Neutral and tower buildings for each map dataset in creation order.
    map_data: BTreeMap<String, Vec<MapBuilding>>,
}

/// One building a map places, as movement and projectile hits see it.
pub(crate) use bc::MapBuilding;

/// `tower` section of [`bc::BuildCatalog`]: the map's towers, what strengthening one adds and
/// what losing one writes on its side.
#[derive(Debug, Clone)]
pub(crate) struct TowersConfig {
    /// Map tower building descriptors.
    pub(crate) buildings: Vec<BuildingConfig>,
    /// Pack-defined tower names keyed by `building_type_id` (1-based).
    pub(crate) names: BTreeMap<u32, String>,
    /// Buff applied to a side when one of its towers is destroyed.
    pub(crate) destroyed_buff: DestroyedBuff,
    /// Tower strengthen levels starting at level 0.
    pub(crate) levels: Vec<TowerLevel>,
}

pub(crate) use bc::{DestroyedBuff, TowerLevel};

#[derive(Debug, Clone, Copy)]
pub(crate) struct BuildingConfig {
    pub(crate) team_id: u32,
    pub(crate) building_type_id: u32,
    pub(crate) position: BuildingPosition,
    pub(crate) life: i64,
    /// Experience awarded to the attacking unit when this tower is destroyed.
    pub(crate) exp: i64,
    pub(crate) radius: f64,
    pub(crate) collision_enabled: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BuildingPosition {
    x: f64,
    z: f64,
}

impl SimulationConfig {
    pub(crate) fn from_build_catalog(raw: &bc::BuildCatalog) -> Result<Self> {
        let towers = TowersConfig::from_build_catalog(raw)?;
        let maps = MapsConfig::from_build_catalog(raw, &towers)?;
        let units = UnitConfigs::from_build_catalog(raw)?;
        Ok(Self {
            game_build: raw.build.clone(),
            units,
            towers,
            maps,
        })
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Self::from_build_catalog(&doc.raw)
    }
}

impl TowersConfig {
    fn from_build_catalog(raw: &bc::BuildCatalog) -> Result<Self> {
        let names = raw
            .tower
            .local_positions
            .iter()
            .filter_map(|pos| {
                let type_id = u32::try_from(pos.index.checked_add(1)?).ok()?;
                Some((type_id, pos.name.clone()))
            })
            .collect();
        let towers = Self {
            buildings: raw
                .tower
                .buildings
                .iter()
                .map(|b| BuildingConfig {
                    team_id: b.team_id,
                    building_type_id: b.building_type_id,
                    position: BuildingPosition {
                        x: b.position.x,
                        z: b.position.z,
                    },
                    life: b.life,
                    exp: b.exp,
                    radius: b.radius,
                    collision_enabled: b.collision_enabled,
                })
                .collect(),
            names,
            destroyed_buff: raw.tower.destroyed_buff.clone(),
            levels: raw.tower.levels.clone(),
        };
        towers.validate()?;
        Ok(towers)
    }

    pub(crate) fn building_name(&self, building_type_id: u32) -> Option<&str> {
        self.names.get(&building_type_id).map(String::as_str)
    }

    fn validate(&self) -> Result<()> {
        if self.buildings.is_empty() {
            return Err(Error::new("tower config must contain native building rows"));
        }
        if !self
            .levels
            .iter()
            .enumerate()
            .all(|(index, level)| usize::from(level.level) == index)
        {
            return Err(Error::new("the tower levels are not 0 onwards in order"));
        }
        // Reject non-zero additive stack caps on the tower-destroyed buff;
        // bounded additive stacking is not supported here.
        if self.destroyed_buff.max_additive_stack != 0 {
            return Err(Error::new(format!(
                "{} bounds its additive stack, which is not read",
                self.destroyed_buff.name
            )));
        }
        for building in &self.buildings {
            if building.team_id > 1 || building.building_type_id == 0 || building.life <= 0 {
                return Err(Error::new(
                    "a tower building contains invalid identities or life",
                ));
            }
            validate_signed_scaled(building.position.x, SPACE_UNITS_PER_METER, "position.x")?;
            validate_signed_scaled(building.position.z, SPACE_UNITS_PER_METER, "position.z")?;
            validate_scaled(building.radius, SPACE_UNITS_PER_METER, "radius", false)?;
        }
        Ok(())
    }
}

impl MapsConfig {
    fn from_build_catalog(raw: &bc::BuildCatalog, towers: &TowersConfig) -> Result<Self> {
        let maps = Self {
            maps: raw.maps.maps.clone(),
            layouts: raw.maps.layouts.clone(),
            map_layouts: raw.maps.map_layouts.keys().cloned().collect(),
            map_data: raw.maps.map_data.clone(),
        };
        maps.validate(towers)?;
        Ok(maps)
    }

    /// The buildings map `map_id` places, in the order the game creates them.
    ///
    /// # Errors
    ///
    /// Returns an error naming a map id that is not a standard 1v1 map.
    pub(crate) fn buildings(&self, map_id: i32) -> Result<&[MapBuilding]> {
        let name = self.maps.get(&map_id).ok_or_else(|| {
            Error::new(format!(
                "map_id {map_id} is not a standard 1v1 map; the maps are {}",
                self.maps
                    .keys()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        })?;
        Ok(&self.map_data[name])
    }

    /// Every map data a map names exists, stands the towers where
    /// `tower` does, in its order, and gives each crystal a
    /// collider priority an RVO layer can hold.
    fn validate(&self, towers: &TowersConfig) -> Result<()> {
        let expected = towers
            .buildings
            .iter()
            .map(|tower| {
                (
                    tower.team_id,
                    tower.building_type_id,
                    tower.x() / SPACE_UNITS_PER_METER_SCALE,
                    tower.z() / SPACE_UNITS_PER_METER_SCALE,
                )
            })
            .collect::<Vec<_>>();
        for (map_id, name) in &self.maps {
            if !self
                .layouts
                .get(name)
                .is_some_and(|layout| self.map_layouts.contains(layout))
            {
                return Err(Error::new(format!(
                    "map {map_id} names map data {name}, whose layout is not in the config"
                )));
            }
            let buildings = self.map_data.get(name).ok_or_else(|| {
                Error::new(format!(
                    "map {map_id} names map data {name}, which is not in the config"
                ))
            })?;
            let placed = buildings
                .iter()
                .filter_map(|building| match *building {
                    MapBuilding::Tower {
                        team_id,
                        building_type_id,
                        x,
                        z,
                    } => Some((team_id, building_type_id, x, z)),
                    MapBuilding::Crystal { .. } => None,
                })
                .collect::<Vec<_>>();
            if placed != expected {
                return Err(Error::new(format!(
                    "map data {name} does not stand tower config's towers"
                )));
            }
            if buildings.iter().any(|building| {
                matches!(building, MapBuilding::Crystal { collider_priority, .. }
                    if !(1..=16).contains(collider_priority))
            }) {
                return Err(Error::new(format!(
                    "map data {name} has a crystal whose collider priority no RVO layer holds"
                )));
            }
        }
        Ok(())
    }
}

impl BuildingConfig {
    pub(crate) fn x(&self) -> i64 {
        quantize_i64(self.position.x, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn z(&self) -> i64 {
        quantize_i64(self.position.z, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn radius(&self) -> i64 {
        quantize_i64(self.radius, SPACE_UNITS_PER_METER)
    }
}

impl UnitConfigs {
    pub(crate) fn from_build_catalog(raw: &bc::BuildCatalog) -> Result<Self> {
        let configs = raw
            .units
            .iter()
            .map(|(name, spec)| unit_config_from_catalog(raw, name, spec))
            .collect::<Result<Vec<_>>>()?;
        Self::from_configs(configs)
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn load() -> Result<Self> {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        Self::from_build_catalog(&doc.raw)
    }

    pub(crate) fn get(&self, type_name: &str) -> Option<&UnitConfig> {
        self.units.get(type_name)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &UnitConfig> {
        self.units.values()
    }

    /// Looks up a unit configuration by its pack-defined numeric unit type ID.
    pub(crate) fn by_type_id(&self, unit_type_id: u32) -> Option<&UnitConfig> {
        self.units
            .values()
            .find(|config| config.unit_type_id == unit_type_id)
    }

    fn from_configs(configs: Vec<UnitConfig>) -> Result<Self> {
        if configs.is_empty() {
            return Err(Error::new("no unit configuration is embedded"));
        }
        let mut ids = BTreeSet::new();
        let mut units = BTreeMap::new();
        for config in configs {
            config.validate()?;
            if !ids.insert(config.unit_type_id)
                || units.insert(config.type_name.clone(), config).is_some()
            {
                return Err(Error::new("unit configs contain duplicate identities"));
            }
        }
        Ok(Self { units })
    }
}

impl UnitConfig {
    /// Targeting category metadata for this unit type.
    pub(crate) fn category(&self) -> mechcore_document::targets::Category<'_> {
        mechcore_document::targets::Category {
            type_name: &self.type_name,
            melee: self.attack.melee,
            ground: self.domain == UnitDomain::Ground,
            size: self.size,
        }
    }

    fn validate(&self) -> Result<()> {
        if self.type_name.trim().is_empty()
            || self.unit_type_id == 0
            || self.max_life <= 0
            || self.formation.members == 0
            || self.attack.base_damage <= 0
        {
            return Err(Error::new(format!(
                "unit config for {:?} contains invalid values",
                self.type_name
            )));
        }
        validate_scaled(self.move_speed, SPACE_UNITS_PER_METER, "move_speed", true)?;
        validate_scaled(
            self.rotate_speed,
            MILLIDEGREES_PER_DEGREE,
            "rotate_speed",
            true,
        )?;
        validate_scaled(
            self.formation.slot_size,
            SPACE_UNITS_PER_METER,
            "formation.slot_size",
            false,
        )?;
        let _ = self.formation_slot_size_meters()?;
        validate_scaled(
            self.formation.footprint.width,
            SPACE_UNITS_PER_METER,
            "formation.footprint.width",
            false,
        )?;
        validate_scaled(
            self.formation.footprint.depth,
            SPACE_UNITS_PER_METER,
            "formation.footprint.depth",
            false,
        )?;
        if !self.has_body && self.independent_aim.is_some() {
            return Err(Error::new(
                "independent_aim is not applicable when the unit has no mech body",
            ));
        }
        validate_scaled(
            self.rvo.outer_radius,
            SPACE_UNITS_PER_METER,
            "rvo.outer_radius",
            false,
        )?;
        validate_scaled(
            self.rvo.inner_radius,
            SPACE_UNITS_PER_METER,
            "rvo.inner_radius",
            false,
        )?;
        if self.rvo.inner_radius > self.rvo.outer_radius {
            return Err(Error::new(
                "rvo.inner_radius cannot exceed rvo.outer_radius",
            ));
        }
        if !(1..=10).contains(&self.rvo.collider_priority)
            || !(0.0..=1.0).contains(&self.rvo.priority)
        {
            return Err(Error::new(
                "rvo collider_priority or priority is outside its native range",
            ));
        }
        if let Some(underground) = &self.underground {
            underground.validate()?;
        }
        self.attack.validate()
    }

    /// Whether the kernel has a way to fire this unit's main skill.
    ///
    /// A configuration states every shape the build's main skills take; the
    /// kernel fires some of them. A shape it has no code for is refused here,
    /// naming the unit, rather than reaching a path written for another shape.
    pub(crate) fn fired(&self) -> Result<()> {
        let weapons = &self.attack.weapons;
        let why = match (&self.attack.path, weapons.layout) {
            _ if weapons.is_side_arm => "fires a side arm as its main skill",
            // A single-weapon group fires one attack regardless of topology.
            (_, WeaponLayout::Group) if weapons.count() == 1 => return Ok(()),
            // Supported grouped topologies: direct-attack fusillades and
            // non-fusillade projectile groups that distribute targets.
            (AttackPath::Direct, WeaponLayout::Group) if weapons.fusillade == Some(true) => {
                return Ok(());
            }
            (AttackPath::Projectile { .. }, WeaponLayout::Group)
                if weapons.fusillade == Some(false) =>
            {
                return Ok(());
            }
            // Single-slot skills and standalone multi-weapon projectile skills.
            (_, WeaponLayout::Single)
            | (AttackPath::Projectile { .. }, WeaponLayout::Standalone) => {
                return Ok(());
            }
            (_, WeaponLayout::Group) if weapons.fusillade == Some(true) => {
                "fires a fusillade of weapons that do not strike"
            }
            (_, WeaponLayout::Group) => "groups weapons that fire no projectile",
            (_, WeaponLayout::Standalone) => "fires standalone weapons",
        };
        Err(Error::new(format!(
            "unit {:?} {why}, which the kernel does not",
            self.type_name
        )))
    }

    pub(crate) fn collision_radius(&self) -> i64 {
        self.collision_radius.0
    }

    pub(crate) fn formation_footprint_meters(&self) -> Result<(i64, i64)> {
        fn whole_meters(value: f64, field: &str) -> Result<i64> {
            let raw = quantize_i64(value, SPACE_UNITS_PER_METER);
            let scale = SPACE_UNITS_PER_METER_SCALE;
            if raw.rem_euclid(scale) != 0 {
                return Err(Error::new(format!(
                    "unit config field {field} must use whole meters for layout placement"
                )));
            }
            Ok(raw / scale)
        }

        Ok((
            whole_meters(self.formation.footprint.width, "formation.footprint.width")?,
            whole_meters(self.formation.footprint.depth, "formation.footprint.depth")?,
        ))
    }

    pub(crate) fn formation_slot_size_meters(&self) -> Result<i64> {
        let raw = quantize_i64(self.formation.slot_size, SPACE_UNITS_PER_METER);
        let scale = SPACE_UNITS_PER_METER_SCALE;
        if raw.rem_euclid(scale) != 0 {
            return Err(Error::new(
                "unit config field formation.slot_size must use whole meters for member generation",
            ));
        }
        Ok(raw / scale)
    }

    pub(crate) fn move_speed(&self) -> i64 {
        quantize_i64(self.move_speed, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn rotate_speed_mdeg_per_second(&self) -> i64 {
        quantize_i64(self.rotate_speed, MILLIDEGREES_PER_DEGREE)
    }
}

impl WeaponTopology {
    /// The skill's own weapon rotation speed, where it has one.
    pub(crate) fn rotation_speed_mdeg_per_second(&self) -> Option<i64> {
        self.rotation_speed
            .map(|speed| quantize_i64(speed, MILLIDEGREES_PER_DEGREE))
    }
}

impl AttackConfig {
    #[allow(clippy::too_many_lines)]
    fn validate(&self) -> Result<()> {
        // A support skill sets neither flag, and searches the ground.
        if !self.targets.ground && !self.targets.air && !matches!(self.path, AttackPath::Support) {
            return Err(Error::new("attack must target ground, air, or both"));
        }
        validate_scaled(self.min_range, SPACE_UNITS_PER_METER, "min_range", true)?;
        validate_scaled(self.range, SPACE_UNITS_PER_METER, "range", true)?;
        if self.min_range > self.range {
            return Err(Error::new("attack min_range must not exceed range"));
        }
        validate_scaled(
            self.attack_half_angle,
            MILLIDEGREES_PER_DEGREE,
            "attack_half_angle",
            true,
        )?;
        if self.attack_half_angle > 360.0 {
            return Err(Error::new("attack_half_angle must not exceed 360 degrees"));
        }
        // A suicide blows once, and its row may set no interval.
        validate_scaled(
            self.timing.interval,
            TIME_UNITS_PER_SECOND,
            "timing.interval",
            matches!(self.path, AttackPath::Suicide | AttackPath::Support),
        )?;
        validate_scaled(
            self.timing.interval_offset,
            TIME_UNITS_PER_SECOND,
            "timing.interval_offset",
            true,
        )?;
        for (value, field) in [
            (self.timing.initial_cooldown, "timing.initial_cooldown"),
            (self.timing.prepare, "timing.prepare"),
            (self.timing.attack_point, "timing.attack_point"),
            (self.timing.backswing, "timing.backswing"),
            (self.timing.cooling, "timing.cooling"),
        ] {
            validate_scaled(value, TIME_UNITS_PER_SECOND, field, true)?;
        }
        validate_scaled(
            self.splash_radius,
            SPACE_UNITS_PER_METER,
            "splash_radius",
            true,
        )?;
        self.weapons.validate()?;
        if self.weapons.is_side_arm != self.side_arm.is_some() {
            return Err(Error::new(
                "attack states side_arm exactly when its weapons are a side arm",
            ));
        }
        if let Some(side_arm) = &self.side_arm {
            validate_scaled(
                side_arm.search_range,
                SPACE_UNITS_PER_METER,
                "side_arm.search_range",
                true,
            )?;
            validate_scaled(
                side_arm.fire_delay,
                TIME_UNITS_PER_SECOND,
                "side_arm.fire_delay",
                true,
            )?;
        }
        match &self.path {
            AttackPath::Projectile {
                count,
                release_interval,
                speed,
                target_offset_radius,
                extra_search_range,
                pre_flight_height,
                interceptible,
                max_life,
                ..
            } => {
                if *count == 0 || *max_life < 0 || (*interceptible && *max_life == 0) {
                    return Err(Error::new(
                        "projectile path requires a count and valid projectile life",
                    ));
                }
                validate_scaled(
                    *release_interval,
                    TIME_UNITS_PER_SECOND,
                    "path.release_interval",
                    true,
                )?;
                validate_scaled(*speed, SPACE_UNITS_PER_METER, "path.speed", false)?;
                validate_scaled(
                    *target_offset_radius,
                    SPACE_UNITS_PER_METER,
                    "path.target_offset_radius",
                    true,
                )?;
                let target_offset_space =
                    quantize_i64(*target_offset_radius, SPACE_UNITS_PER_METER);
                if target_offset_space != 0 && target_offset_space < 10 {
                    return Err(Error::new(
                        "path.target_offset_radius must be zero or at least one centimeter",
                    ));
                }
                validate_scaled(
                    *extra_search_range,
                    SPACE_UNITS_PER_METER,
                    "path.extra_search_range",
                    true,
                )?;
                validate_scaled(
                    *pre_flight_height,
                    SPACE_UNITS_PER_METER,
                    "path.pre_flight_height",
                    true,
                )
            }
            AttackPath::Direct | AttackPath::Suicide | AttackPath::Support => Ok(()),
            AttackPath::Around {
                select_radius,
                target_count,
            } => {
                if *target_count == 0 {
                    return Err(Error::new("around path requires a target count"));
                }
                validate_scaled(
                    *select_radius,
                    SPACE_UNITS_PER_METER,
                    "path.select_radius",
                    false,
                )
            }
            AttackPath::Laser { damage_multipliers } => {
                if damage_multipliers.is_empty()
                    || damage_multipliers
                        .iter()
                        .any(|value| !value.is_finite() || *value <= 0.0)
                {
                    return Err(Error::new(
                        "laser path requires positive finite damage multipliers",
                    ));
                }
                Ok(())
            }
            AttackPath::Sweep {
                damage_times,
                damage_interval,
                ..
            } => {
                if *damage_times == 0 || !damage_interval.is_finite() || *damage_interval <= 0.0 {
                    return Err(Error::new("sweep path requires positive strikes"));
                }
                Ok(())
            }
            AttackPath::ControlBeam {
                warmup_attack_count,
                warmup_damage_multiplier,
                ..
            } => {
                if *warmup_attack_count == 0
                    || !warmup_damage_multiplier.is_finite()
                    || *warmup_damage_multiplier <= 0.0
                {
                    return Err(Error::new(
                        "control beam path requires a positive warmup definition",
                    ));
                }
                Ok(())
            }
        }
    }

    pub(crate) fn min_range(&self) -> i64 {
        quantize_i64(self.min_range, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn range(&self) -> i64 {
        quantize_i64(self.range, SPACE_UNITS_PER_METER)
    }

    /// Extra attack range against shields, in space units; zero if the skill's
    /// hits cross shields.
    pub(crate) fn extra_shield_range(&self) -> i64 {
        if self.crosses_shields {
            return 0;
        }
        quantize_i64(self.extra_shield_range, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn attack_half_angle_mdeg(&self) -> i64 {
        quantize_i64(self.attack_half_angle, MILLIDEGREES_PER_DEGREE)
    }

    pub(crate) fn splash_radius(&self) -> i64 {
        quantize_i64(self.splash_radius, SPACE_UNITS_PER_METER)
    }

    pub(crate) fn interval_time_units(&self) -> u64 {
        quantize_u64(self.timing.interval, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn interval_offset_time_units(&self) -> u64 {
        quantize_u64(self.timing.interval_offset, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn prepare_time_units(&self) -> u64 {
        quantize_u64(self.timing.prepare, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn attack_point_time_units(&self) -> u64 {
        quantize_u64(self.timing.attack_point, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn cooling_time_units(&self) -> u64 {
        quantize_u64(self.timing.cooling, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn backswing_time_units(&self) -> u64 {
        quantize_u64(self.timing.backswing, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn projectile_speed(&self) -> i64 {
        let AttackPath::Projectile { speed, .. } = self.path else {
            unreachable!("the current kernel validates the projectile path")
        };
        quantize_i64(speed, SPACE_UNITS_PER_METER)
    }

    /// How high a projectile climbs straight up before it flies at its
    /// target, in space units; zero for one that flies at once.
    pub(crate) fn projectile_pre_flight_height(&self) -> i64 {
        let AttackPath::Projectile {
            pre_flight_height, ..
        } = self.path
        else {
            unreachable!("pre-flight height requires the projectile attack path")
        };
        quantize_i64(pre_flight_height, SPACE_UNITS_PER_METER)
    }

    /// Whether an interceptor may take this projectile out of the air.
    pub(crate) fn projectile_interceptible(&self) -> bool {
        let AttackPath::Projectile { interceptible, .. } = self.path else {
            unreachable!("interception requires the projectile attack path")
        };
        interceptible
    }

    pub(crate) fn projectile_life(&self) -> i64 {
        let AttackPath::Projectile { max_life, .. } = self.path else {
            unreachable!("projectile life requires the projectile attack path")
        };
        max_life.max(1)
    }

    pub(crate) fn projectile_count(&self) -> u32 {
        let AttackPath::Projectile { count, .. } = self.path else {
            unreachable!("projectile count requires the projectile attack path")
        };
        count
    }

    pub(crate) fn projectile_release_interval_time_units(&self) -> u64 {
        let AttackPath::Projectile {
            release_interval, ..
        } = self.path
        else {
            unreachable!("projectile interval requires the projectile attack path")
        };
        quantize_u64(release_interval, TIME_UNITS_PER_SECOND)
    }

    pub(crate) fn projectile_target_offset_radius(&self) -> i64 {
        let AttackPath::Projectile {
            target_offset_radius,
            ..
        } = self.path
        else {
            unreachable!("projectile target offset requires the projectile attack path")
        };
        quantize_i64(target_offset_radius, SPACE_UNITS_PER_METER)
    }
}

impl AttackTargets {
    /// Whether this target mask accepts a unit in `domain`. A skill that does
    /// not target air defaults to targeting ground even if `ground` is unset;
    /// an air-targeting skill targets ground only when `ground` is explicitly
    /// set.
    pub(crate) const fn accepts(self, domain: UnitDomain) -> bool {
        match domain {
            UnitDomain::Ground => self.ground || !self.air,
            UnitDomain::Air => self.air,
        }
    }
}

impl WeaponTopology {
    /// How many weapons the skill fires.
    pub(crate) fn count(&self) -> u32 {
        u32::try_from(self.indices.len()).expect("a weapon list fits u32")
    }

    /// The pack-defined weapon index at this position.
    pub(crate) fn index(&self, position: usize) -> i32 {
        self.indices[position]
    }

    fn validate(&self) -> Result<()> {
        let count = self.count();
        if count == 0 || self.per_skill == 0 || self.per_skill > count {
            return Err(Error::new("weapon topology contains invalid counts"));
        }
        let mut distinct = self.indices.clone();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() != self.indices.len() || distinct[0] < 0 {
            return Err(Error::new(
                "weapon indices must be distinct and non-negative",
            ));
        }
        let group_fields_are_complete =
            self.fusillade.is_some() && self.allow_same_target.is_some();
        let has_any_group_field = self.fusillade.is_some() || self.allow_same_target.is_some();
        if (self.layout == WeaponLayout::Group && !group_fields_are_complete)
            || (self.layout != WeaponLayout::Group && has_any_group_field)
        {
            return Err(Error::new(
                "group weapon topology requires fusillade and allow_same_target only for group mode",
            ));
        }
        if let Some(rotation_speed) = self.rotation_speed {
            validate_scaled(
                rotation_speed,
                MILLIDEGREES_PER_DEGREE,
                "weapons.rotation_speed",
                false,
            )?;
        }
        Ok(())
    }
}

fn validate_scaled(value: f64, scale: f64, field: &str, allow_zero: bool) -> Result<()> {
    let scaled = value * scale;
    if !value.is_finite()
        || value < 0.0
        || (!allow_zero && value == 0.0)
        || scaled > 9_000_000_000_000_000.0
        || (scaled - scaled.round()).abs() > 1.0e-9
    {
        return Err(Error::new(format!(
            "unit config field {field} cannot be represented exactly by the kernel"
        )));
    }
    Ok(())
}

fn validate_signed_scaled(value: f64, scale: f64, field: &str) -> Result<()> {
    let scaled = value * scale;
    if !value.is_finite()
        || scaled.abs() > 9_000_000_000_000_000.0
        || (scaled - scaled.round()).abs() > 1.0e-9
    {
        return Err(Error::new(format!(
            "training-ground config field {field} cannot be represented exactly by the kernel"
        )));
    }
    Ok(())
}

#[allow(clippy::cast_possible_truncation)]
fn quantize_i64(value: f64, scale: f64) -> i64 {
    (value * scale).round() as i64
}

/// Converts catalog metres to kernel space units (millimetres).
pub(crate) fn quantize_space(metres: f64) -> i64 {
    quantize_i64(metres, SPACE_UNITS_PER_METER)
}

/// Converts catalog degrees to kernel millidegrees.
pub(crate) fn quantize_angle(degrees: f64) -> i64 {
    quantize_i64(degrees, MILLIDEGREES_PER_DEGREE)
}

/// Converts metres or seconds in the build catalog to the nearest Q32.32 value.
pub(crate) fn metres_q32(value: f64) -> i64 {
    quantize_i64(value, 4_294_967_296.0)
}

/// Converts a catalog decimal value to raw Q32.32 by truncating toward zero.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn readable_q32(value: f64) -> i64 {
    (value * Q32_UNITS_PER_ONE).trunc() as i64
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn quantize_u64(value: f64, scale: f64) -> u64 {
    (value * scale).round() as u64
}

fn unit_config_from_catalog(
    raw: &bc::BuildCatalog,
    type_name: &str,
    src: &bc::UnitSpec,
) -> Result<UnitConfig> {
    let (main_slot_id, main_slot) = src
        .skill_slots
        .iter()
        .find(|(_, slot)| slot.role == bc::SkillSlotRole::Main)
        .ok_or_else(|| Error::new(format!("unit {type_name:?} declares no main skill slot")))?;
    let main_skill = raw.skills.get(&main_slot.skill).ok_or_else(|| {
        Error::new(format!(
            "unit {type_name:?} main slot references unknown skill {:?}",
            main_slot.skill
        ))
    })?;
    let unit_techs = raw.technologies.get(type_name);
    let mut extras: Vec<(&str, &sk::SkillSlotSpec)> = src
        .skill_slots
        .iter()
        .filter(|(_, slot)| slot.role == bc::SkillSlotRole::Extra)
        .map(|(id, slot)| (id.as_str(), slot))
        .collect();
    extras.sort_by_key(|(_, slot)| slot.order);
    let extra_weapons = extras
        .into_iter()
        .map(|(slot_id, slot)| extra_weapon_from_slot(raw, type_name, unit_techs, slot_id, slot))
        .collect::<Result<Vec<_>>>()?;

    Ok(UnitConfig {
        type_name: type_name.to_owned(),
        unit_type_id: src.id,
        main_slot_id: main_slot_id.clone(),
        main_order: main_slot.order,
        main_skill_slug: main_slot.skill.clone(),
        main_policy: main_slot.effective_policy(),
        main_shield_damage: main_skill.shield_override(),
        main_buff: main_skill
            .direct_buff_effect()
            .map(BuffSpec::from_skill_buff),
        main_terrain: main_skill.terrain_effect().map(skill_terrain_from_catalog),
        ammo_pools: src.ammo_pools.clone(),
        formation: FormationConfig {
            members: src.formation.members,
            slot_size: src.formation.slot_size,
            footprint: FormationFootprint {
                width: src.formation.footprint.width,
                depth: src.formation.footprint.depth,
            },
        },
        domain: match src.domain {
            bc::UnitDomain::Ground => UnitDomain::Ground,
            bc::UnitDomain::Air => UnitDomain::Air,
        },
        size: src.size,
        max_life: src.max_life,
        collision_radius: src.collision_radius.try_into()?,
        move_speed: src.move_speed,
        rotate_speed: src.rotate_speed,
        has_body: src.has_body,
        free_move: src.free_move,
        independent_aim: src.independent_aim,
        mech_search: src.mech_search,
        rvo: RvoConfig {
            outer_radius: src.rvo.outer_radius,
            inner_radius: src.rvo.inner_radius,
            size: match src.rvo.size {
                bc::RvoSize::Xs => RvoSize::Xs,
                bc::RvoSize::S => RvoSize::S,
                bc::RvoSize::M => RvoSize::M,
                bc::RvoSize::L => RvoSize::L,
                bc::RvoSize::Xl => RvoSize::Xl,
                bc::RvoSize::Xxl => RvoSize::Xxl,
            },
            collider_priority: src.rvo.collider_priority,
            priority: src.rvo.priority,
        },
        underground: src.underground.map(|u| UndergroundConfig {
            enter: u.enter,
            exit: u.exit,
            exit_keep: u.exit_keep,
            attack_range: u.attack_range,
        }),
        attack: attack_config_from_slot_and_skill(main_slot, main_skill),
        extra_weapons,
        explosion: main_skill
            .self_destruct_effect()
            .map(explosion_from_self_destruct),
    })
}

/// Compiles a host [`bc::SkillSlotSpec`] and its [`bc::SkillSpec`] into the
/// kernel's [`AttackConfig`] (shared by units and constructions).
#[allow(clippy::too_many_lines)]
pub(crate) fn attack_config_from_slot_and_skill(
    slot: &sk::SkillSlotSpec,
    skill: &sk::SkillSpec,
) -> AttackConfig {
    let t = &skill.targeting;
    let tm = &skill.cadence.timing;
    let topo = &slot.topology;
    let side_arm = match slot.scheduling {
        bc::SlotScheduling::SideArm {
            search_range,
            fire_delay,
            ..
        } => Some(SideArm {
            search_range,
            fire_delay,
        }),
        _ => None,
    };
    let path = match &skill.delivery {
        bc::SkillDelivery::Projectile {
            count,
            release_interval,
            speed,
            target_offset_radius,
            evenly_allocate_targets,
            extra_search_range,
            pre_flight_height,
            simulated_motion,
            interceptible,
            max_life,
        } => AttackPath::Projectile {
            count: *count,
            release_interval: *release_interval,
            speed: *speed,
            target_offset_radius: *target_offset_radius,
            evenly_allocate_targets: *evenly_allocate_targets,
            extra_search_range: *extra_search_range,
            pre_flight_height: *pre_flight_height,
            simulated_motion: *simulated_motion,
            interceptible: *interceptible,
            max_life: *max_life,
        },
        bc::SkillDelivery::Instant => {
            if skill.is_self_destruct() {
                AttackPath::Suicide
            } else if let Some(bc::CadenceGate::AroundEnemyCount {
                select_radius,
                target_count,
            }) = skill.cadence.gate
            {
                AttackPath::Around {
                    select_radius,
                    target_count,
                }
            } else {
                AttackPath::Direct
            }
        }
        bc::SkillDelivery::Laser { damage_multipliers } => AttackPath::Laser {
            damage_multipliers: damage_multipliers.clone(),
        },
        bc::SkillDelivery::ControlBeam {
            warmup_attack_count,
            warmup_damage_multiplier,
            keeps_buffs,
        } => AttackPath::ControlBeam {
            warmup_attack_count: *warmup_attack_count,
            warmup_damage_multiplier: *warmup_damage_multiplier,
            keeps_buffs: keeps_buffs.clone(),
        },
        bc::SkillDelivery::Sweep {
            perpendicular,
            length,
            width,
            sweeps,
            damage_times,
            damage_interval,
            damage_delay,
            hit_caps,
        } => AttackPath::Sweep {
            perpendicular: *perpendicular,
            length: *length,
            width: *width,
            sweeps: *sweeps,
            damage_times: *damage_times,
            damage_interval: *damage_interval,
            damage_delay: *damage_delay,
            hit_caps: hit_caps
                .iter()
                .map(|cap| SweepHitCap {
                    radius: cap.radius,
                    hits: cap.hits,
                })
                .collect(),
        },
        bc::SkillDelivery::GateProduction { .. } => AttackPath::Support,
    };

    AttackConfig {
        projectile_strength: skill.projectile_strength(),
        base_damage: skill.static_base_damage(),
        min_range: t.min_range,
        range: t.range,
        attack_half_angle: t.attack_half_angle,
        targets: AttackTargets {
            ground: t.targets.ground,
            air: t.targets.air,
        },
        lock_target: t.lock_target,
        quick_switch_target: t.quick_switch_target,
        timing: AttackTiming {
            interval: tm.interval,
            interval_offset: tm.interval_offset,
            initial_cooldown: tm.initial_cooldown,
            prepare: tm.prepare,
            attack_point: tm.attack_point,
            backswing: tm.backswing,
            cooling: tm.cooling,
        },
        splash_radius: skill.impact.splash_radius,
        fire_damage: skill.ignites_oil(),
        weapons: WeaponTopology {
            layout: topo.layout,
            is_side_arm: side_arm.is_some(),
            indices: topo.indices.clone(),
            per_skill: topo.per_skill,
            fusillade: topo.fusillade,
            allow_same_target: topo.allow_same_target,
            rotation_speed: topo.rotation_speed,
            fixed_to_body: topo.fixed_to_body,
            arcs: topo.arcs.as_ref().map(|arcs| {
                arcs.iter()
                    .map(|arc| WeaponArc {
                        default: arc.default,
                        left: arc.left,
                        right: arc.right,
                    })
                    .collect()
            }),
            mount: match topo.mount {
                bc::WeaponMount::Default => WeaponMount::Default,
                bc::WeaponMount::Mech => WeaponMount::Mech,
                bc::WeaponMount::MechBody => WeaponMount::MechBody,
            },
        },
        melee: t.melee,
        crosses_shields: t.crosses_shields,
        extra_shield_range: t.extra_shield_range,
        default_rotation_search: topo.default_rotation_search,
        impact: SkillImpact {
            origin: skill.impact.origin,
            windup_interrupt: skill.impact.windup_interrupt,
            retained_reaches_stealth: skill.impact.retained_reaches_stealth,
            shield_blocks_center: skill.impact.shield_blocks_center,
            wave: skill.impact.wave.map(|w| ImpactWave {
                interval: w.interval,
                step_radius: w.step_radius,
            }),
        },
        side_arm,
        path,
        magazine: skill.cadence.magazine.map(|m| Magazine {
            capacity: m.capacity,
            reload: m.reload,
        }),
    }
}

fn extra_weapon_from_slot(
    raw: &bc::BuildCatalog,
    unit_name: &str,
    unit_techs: Option<&BTreeMap<String, bc::TechnologySpec>>,
    slot_id: &str,
    slot: &sk::SkillSlotSpec,
) -> Result<ExtraWeaponConfig> {
    let skill = raw.skills.get(&slot.skill).ok_or_else(|| {
        Error::new(format!(
            "unit {unit_name:?} slot {slot_id:?} references unknown skill {:?}",
            slot.skill
        ))
    })?;
    let technology = match &slot.unlock {
        bc::SlotUnlock::Always => None,
        bc::SlotUnlock::Tech { tech } => {
            let tech_spec = unit_techs.and_then(|map| map.get(tech)).ok_or_else(|| {
                Error::new(format!(
                    "unit {unit_name:?} slot {slot_id:?} references unknown technology {tech:?}"
                ))
            })?;
            Some(tech_spec.id)
        }
    };
    let production = match &skill.delivery {
        bc::SkillDelivery::GateProduction { line } => {
            let unit_type_id = raw
                .units
                .get(&line.unit)
                .ok_or_else(|| {
                    Error::new(format!(
                        "skill {:?} gate_production references unknown unit {:?}",
                        slot.skill, line.unit
                    ))
                })?
                .id;
            Some(TechnologyProduction {
                source_id: line.source_id,
                unit_type_id,
                level: match line.level {
                    bc::ProductionLevel::Parent => ProductionLevel::Parent,
                    bc::ProductionLevel::Fixed(level) => ProductionLevel::Fixed(level),
                },
                max_batch: line.max_batch,
                max_alive: line.max_alive,
                per_time: line.per_time,
                interval: line.interval,
                appear: line.appear,
                frame: match line.frame {
                    bc::ProductionFrame::Parent => ProductionFrame::Parent,
                    bc::ProductionFrame::ParentBody => ProductionFrame::ParentBody,
                },
                offsets: line
                    .offsets
                    .iter()
                    .map(|o| ProductionOffset { x: o.x, y: o.y })
                    .collect(),
            })
        }
        _ => None,
    };

    Ok(ExtraWeaponConfig {
        slot_id: slot_id.to_owned(),
        order: slot.order,
        skill_slug: slot.skill.clone(),
        technology,
        initial_state: slot.initial_state,
        deferred_on_travel: slot.deferred_on_travel,
        joins_main_group: slot.joins_main_group(),
        join_overrides: slot.overrides,
        policy: slot.effective_policy(),
        damage_amount: skill.damage_effect().map(|d| d.amount.clone()),
        shield_damage: skill.shield_override(),
        terrain: skill.terrain_effect().map(skill_terrain_from_catalog),
        buff: skill.direct_buff_effect().map(BuffSpec::from_skill_buff),
        production,
        explosion: skill
            .self_destruct_effect()
            .map(explosion_from_self_destruct),
        attack: attack_config_from_slot_and_skill(slot, skill),
    })
}

fn skill_terrain_from_catalog(src: &bc::SpawnTerrainEffect) -> SkillTerrainConfig {
    SkillTerrainConfig {
        kind: src.kind,
        radius: src.radius,
        life_time: src.life_time,
        fire_life_time: src.fire_life_time,
        rounds: src.rounds,
        attack_range_rate: src.attack_range_rate,
        buff: src.buff.as_ref().map(BuffSpec::from_skill_buff),
    }
}

fn explosion_from_self_destruct(src: &bc::SelfDestructExplosion) -> ExplosionConfig {
    ExplosionConfig {
        attack_base: src.attack_base,
        amount: src.amount,
        friendly_fire: src.friendly_fire,
        dead_fire: src.dead_fire.map(|d| DeadFire {
            life_time: d.life_time,
            radius: d.radius,
        }),
    }
}

#[cfg(test)]
mod pure_tests {
    use super::CollisionRadius;

    #[test]
    fn collision_radius_preserves_catalog_metres_and_rejects_off_grid_values() {
        for (metres, millimetres) in [(0.0, 0), (0.001, 1), (4.125, 4_125)] {
            let radius = CollisionRadius::try_from(metres).unwrap();
            assert_eq!(radius.0, millimetres);
        }
        for invalid in [-0.001, 0.0005, f64::NAN, f64::INFINITY, 1e14] {
            assert!(CollisionRadius::try_from(invalid).is_err());
        }
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;

    #[test]
    fn si_values_quantize_to_the_internal_integer_grid() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        assert_eq!(
            config.game_build,
            mechcore_document::CompiledCatalog::test_mechabellum()
                .build
                .as_str()
        );
        assert_eq!(config.units.units.len(), 35);
        let arclight = config.units.get("arclight").unwrap();
        assert_eq!(arclight.collision_radius(), 9_000);
        assert_eq!(arclight.move_speed(), 7_000);
        assert_eq!(arclight.attack.interval_time_units(), 1_800);
        assert_eq!(arclight.attack.interval_offset_time_units(), 600);
        assert_eq!(arclight.independent_aim, Some(false));
        assert_eq!(
            config.units.get("marksman").unwrap().independent_aim,
            Some(false)
        );
        assert_eq!(config.towers.buildings.len(), 4);
        assert_eq!(config.towers.buildings[0].x(), -140_000);
        assert_eq!(config.towers.buildings[0].radius(), 10_000);
    }

    #[test]
    fn formation_slot_size_is_required_whole_meter_data() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let marksman = UnitConfigs::load()
            .unwrap()
            .get("marksman")
            .unwrap()
            .clone();
        let mut zero = marksman.clone();
        zero.formation.slot_size = 0.0;
        assert!(zero.validate().is_err());

        let mut fractional = marksman;
        fractional.formation.slot_size = 20.5;
        assert!(fractional.validate().is_err());
    }

    #[test]
    fn rvo_profile_is_required_and_inner_radius_cannot_exceed_outer_radius() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let marksman = UnitConfigs::load()
            .unwrap()
            .get("marksman")
            .unwrap()
            .clone();
        let mut invalid = marksman.clone();
        invalid.rvo.inner_radius = invalid.rvo.outer_radius + 0.5;
        assert!(invalid.validate().is_err());

        let mut invalid = marksman;
        invalid.rvo.collider_priority = 11;
        assert!(invalid.validate().is_err());
        invalid.rvo.collider_priority = 10;
        invalid.rvo.priority = 1.000_001;
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn readable_rvo_priorities_preserve_native_q32_values() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        let expected = [
            ("marksman", 25_769_803),
            ("rhino", 4_294_967_296),
            ("wasp", 17_179_869),
            ("mustang", 8_589_934),
            ("steel_ball", 21_474_836),
            ("fang", 4_294_967),
            ("crawler", 8_589_934),
            ("stormcaller", 17_179_869),
            ("sledgehammer", 858_993_459),
            ("hacker", 30_064_771),
            ("arclight", 2_147_483_648),
            ("phoenix", 25_769_803),
            ("wraith", 3_435_973),
            ("scorpion", 34_359_738),
            ("fire_badger", 1_717_986_918),
            ("sabertooth", 1_288_490_188),
            ("typhoon", 429_496_729),
            ("tarantula", 2_147_483_648),
            ("phantom_ray", 25_769_803),
            ("farseer", 858_993_459),
            ("hound", 21_474_836),
            ("void_eye", 21_474_836),
            ("vortex", 2_147_483_648),
        ];
        for (unit, priority_q32) in expected {
            assert_eq!(
                config.units.get(unit).unwrap().rvo.priority_q32(),
                priority_q32
            );
        }
    }

    #[test]
    fn p0_configs_preserve_path_and_topology_discriminants() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        let rhino = config.units.get("rhino").unwrap();
        assert_eq!(rhino.formation.members, 1);
        assert_eq!(rhino.formation_slot_size_meters().unwrap(), 30);
        assert!(!rhino.has_body);
        assert_eq!(rhino.independent_aim, None);
        assert!(matches!(rhino.attack.path, AttackPath::Direct));
        assert!(rhino.attack.melee);

        let wraith = config.units.get("wraith").unwrap();
        assert_eq!(wraith.attack.weapons.layout, WeaponLayout::Group);
        assert_eq!(wraith.attack.weapons.indices, [0, 1, 2, 3]);
        assert_eq!(wraith.attack.weapons.fusillade, Some(false));
        assert_eq!(wraith.attack.weapons.allow_same_target, Some(true));
        assert_eq!(wraith.attack.weapons.rotation_speed, Some(90.0));
        assert!(matches!(
            wraith.attack.path,
            AttackPath::Projectile { count: 1, .. }
        ));

        let vortex = config.units.get("vortex").unwrap();
        assert_eq!(vortex.attack.weapons.layout, WeaponLayout::Group);
        assert_eq!(vortex.attack.weapons.fusillade, Some(true));
        assert_eq!(vortex.attack.weapons.allow_same_target, Some(false));
        assert!(matches!(vortex.attack.path, AttackPath::Direct));
        assert!(!vortex.attack.melee);

        let crawler = config.units.get("crawler").unwrap();
        assert_eq!(crawler.formation.members, 24);
        assert_eq!(crawler.formation_slot_size_meters().unwrap(), 6);
    }

    #[test]
    fn projectile_target_offset_radius_is_zero_or_at_least_one_centimeter() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        let mut stormcaller = config.units.get("stormcaller").unwrap().clone();
        for (radius, valid) in [(0.009, false), (0.01, true), (0.0, true)] {
            let AttackPath::Projectile {
                target_offset_radius,
                ..
            } = &mut stormcaller.attack.path
            else {
                panic!("stormcaller uses the projectile path");
            };
            *target_offset_radius = radius;
            assert_eq!(stormcaller.validate().is_ok(), valid, "radius {radius}");
        }
    }

    #[test]
    fn steel_ball_laser_damage_truncates_and_caps_the_native_multiplier_sequence() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        let rules = config.units.get("steel_ball").unwrap();
        let stats = crate::data::Stats::of(rules).unwrap();
        let damage = (0..7)
            .map(|attack_count| stats.laser_damage(rules, attack_count, UnitDomain::Ground))
            .collect::<Vec<_>>();

        assert_eq!(damage, [2, 3, 8, 17, 31, 51, 77]);
        assert_eq!(
            stats.laser_damage(rules, usize::MAX, UnitDomain::Ground),
            2_604
        );
    }

    /// Supported main-skill shapes (`Normal`, standalone projectiles, direct
    /// fusillade groups, and non-fusillade projectile groups) are accepted,
    /// while unsupported combinations are refused by unit name.
    #[test]
    fn a_main_skill_the_kernel_cannot_fire_is_refused_by_unit() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        for fired in [
            "marksman",
            "rhino",
            "steel_ball",
            "wraith",
            "melting_point",
            "vortex",
            "raiden",
            "hacker",
        ] {
            assert!(config.units.get(fired).unwrap().fired().is_ok(), "{fired}");
        }

        let mut side_arm = config.units.get("marksman").unwrap().clone();
        side_arm.attack.weapons.is_side_arm = true;
        let err = side_arm.fired().unwrap_err().to_string();
        assert!(
            err.contains("marksman") && err.contains("side arm"),
            "{err}"
        );

        let mut projectile_fusillade = config.units.get("wraith").unwrap().clone();
        projectile_fusillade.attack.weapons.fusillade = Some(true);
        let err = projectile_fusillade.fired().unwrap_err().to_string();
        assert!(err.contains("wraith") && err.contains("fusillade"), "{err}");

        let mut direct_group_no_fusillade = config.units.get("wraith").unwrap().clone();
        direct_group_no_fusillade.attack.path = AttackPath::Direct;
        direct_group_no_fusillade.attack.weapons.fusillade = Some(false);
        let err = direct_group_no_fusillade.fired().unwrap_err().to_string();
        assert!(
            err.contains("wraith") && err.contains("no projectile"),
            "{err}"
        );

        let mut direct_standalone = config.units.get("rhino").unwrap().clone();
        direct_standalone.attack.weapons.layout = WeaponLayout::Standalone;
        let err = direct_standalone.fired().unwrap_err().to_string();
        assert!(err.contains("rhino") && err.contains("standalone"), "{err}");
    }

    #[test]
    fn group_fields_are_all_or_nothing_and_group_only() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let config = SimulationConfig::load().unwrap();
        let mut partial_group = config.units.get("wraith").unwrap().clone();
        partial_group.attack.weapons.allow_same_target = None;
        assert!(partial_group.validate().is_err());

        let mut group_field_on_normal = config.units.get("marksman").unwrap().clone();
        group_field_on_normal.attack.weapons.fusillade = Some(false);
        assert!(group_field_on_normal.validate().is_err());
    }
}
