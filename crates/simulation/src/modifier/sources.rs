//! Non-numeric combat effect sources attached to units by equipment and
//! technologies.
//!
//! Equipment and technologies share unified source structs per capability
//! (such as [`LifeSteal`], [`AutoRecovery`], [`EnergyShield`], and
//! [`CarriedShield`]). Single-source capabilities select the highest-priority
//! source via [`current`] (equipment uses priority 1; technologies use
//! priority 0), so combat code consumes one neutral representation regardless
//! of origin.

/// Hit-based lifesteal healing source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LifeSteal {
    /// Fraction of hit damage returned as life, in Q32.32.
    pub(crate) multiplier_q32: i64,
    /// Selection priority (1 for equipment, 0 for technologies).
    pub(crate) priority: i32,
    /// Whether technology-disabling buffs (EMP) suppress this source
    /// (`false` for equipment; `true` for technologies unless immune).
    pub(crate) can_disable: bool,
    /// Whether main-skill hits trigger lifesteal.
    pub(crate) main_skill_effect: bool,
    pub(crate) extra_skill_effect: bool,
}

/// Movement/visibility state during which [`AutoRecovery`] repairs the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecoveryState {
    /// Repairs whenever the unit is damaged.
    Normal,
    /// Repairs only while burrowed underground (from burrow completion until
    /// surfacing begins).
    Underground,
}

/// Periodic self-recovery source that heals while damaged and in `state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AutoRecovery {
    /// Initial delay before periodic recovery begins, in Q32.32 seconds.
    pub(crate) start_time_q32: i64,
    /// Interval between recovery ticks, in Q32.32 seconds.
    pub(crate) duration_q32: i64,
    /// Fraction of maximum life restored per recovery pulse, in Q32.32.
    pub(crate) life_rate_q32: i64,
    /// Required unit state for recovery to tick.
    pub(crate) state: RecoveryState,
    /// Selection priority (1 for equipment, 0 for technologies).
    pub(crate) priority: i32,
}

/// Surfacing-speed modifier and post-surfacing attack empowerment for
/// underground units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MoveAbilityAttack {
    /// Multiplier rate modifying surfacing duration, in Q32.32.
    pub(crate) exit_time_rate_q32: i64,
    /// Number of attacks after each surfacing that receive the bonus.
    pub(crate) trigger_count: i32,
    /// Bonus damage rate on empowered attacks, in Q32.32.
    pub(crate) damage_rate_q32: i64,
    /// Flat splash radius bonus on empowered attacks, in Q32.32 metres.
    pub(crate) splash_range_q32: i64,
}

/// Sand-fog terrain spawned when an underground unit finishes surfacing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MoveAbilityRangeItem {
    /// Terrain radius in Q32.32 metres.
    pub(crate) range: i64,
    /// Terrain lifetime in Q32.32 seconds.
    pub(crate) life_time: i64,
    /// Direct attack-range rate in Q32.32 (used when `buff` is `None`).
    pub(crate) attack_range_rate: i64,
    /// Remote-damage impairment rate in Q32.32 applied to units inside.
    pub(crate) remote_damage_rate: i64,
    /// Optional buff-backed sand-fog effect applied to units inside.
    pub(crate) buff: Option<crate::layout::SkillBuff>,
}

/// Low-life stealth trigger that cloaks the unit once its life first drops to
/// or below `trigger_life_rate_q32` of maximum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stealth {
    /// Activation life-fraction threshold in Q32.32.
    pub(crate) trigger_life_rate_q32: i64,
    /// Stealth duration in Q32.32 seconds.
    pub(crate) duration_q32: i64,
    /// Whether EMP suppresses this source (see [`LifeSteal::can_disable`]).
    pub(crate) can_disable: bool,
}

/// Healing triggered when an enemy unit recently struck by this unit dies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WreckageRecovery {
    /// Time window after a hit during which the target's death heals this unit,
    /// in Q32.32 seconds.
    pub(crate) time_q32: i64,
    /// Per-level healing radius table in whole metres (indexed by the dying
    /// unit's level).
    pub(crate) distance: Vec<i64>,
    /// Whether EMP suppresses this source (see [`LifeSteal::can_disable`]).
    pub(crate) can_disable: bool,
    /// Skill scopes that record qualifying hits.
    pub(crate) main_skill_effect: bool,
    pub(crate) extra_skill_effect: bool,
}

/// Post-death rebirth parameters: revives the unit after a wait period, either
/// where it died or following a living ally.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rebirth {
    /// Total respawn wait duration in whole seconds.
    pub(crate) cost_seconds: i64,
    /// Maximum number of rebirths permitted per round.
    pub(crate) count: i64,
    /// Final rising duration at the end of the respawn timer during which a
    /// following pilot stops tracking allies, in Q32.32 seconds.
    pub(crate) rebirthing_q32: i64,
    /// Ally-following pilot kinematics, when the unit follows allies while
    /// respawning.
    pub(crate) follow: Option<RebirthFollow>,
}

/// Ally-following respawn kinematics in raw Q32.32 fixed-point units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_field_names,
    reason = "each is a raw `FPoint`, as every such field here is named"
)]
pub(crate) struct RebirthFollow {
    pub(crate) interval_x_q32: i64,
    pub(crate) interval_z_q32: i64,
    pub(crate) interval_from_center_z_q32: i64,
    pub(crate) random_offset_q32: [i64; 3],
    pub(crate) start_offset_q32: [i64; 3],
    pub(crate) transfer_distance_q32: i64,
    pub(crate) transfer_speed_q32: i64,
    pub(crate) per_r_q32: i64,
    pub(crate) follow_rate_q32: i64,
}

/// Burrow defense parameters indexed by unit level: incoming damage-amplification
/// rate while burrowed and enemy proximity distance that forces unburrowing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Burrow {
    /// Per-level incoming damage rate while burrowed, in Q32.32.
    pub(crate) amplify_damage_rate: Vec<i64>,
    /// Per-level proximity distance that ends burrow, in Q32.32 metres.
    pub(crate) relieve_distance: Vec<i64>,
}

/// Ammunition-limited melee-mode transition parameters: main-skill ammo
/// capacity, melee skill ID, stat modifiers applied once melee mode activates,
/// and optional full-life recovery on activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the row's flags are independent fields"
)]
pub(crate) struct MeleeMode {
    /// Base main-skill ammunition capacity and bonus capacity when paired with
    /// an incompatible extra skill.
    pub(crate) ammo: u32,
    pub(crate) extra_ammo: u32,
    /// Skill ID activated when ammunition is exhausted.
    pub(crate) skill: i32,
    /// Life rate (Q32.32), damage rate (Q32.32), and flat move-speed delta
    /// (whole metres per second) applied in melee mode.
    pub(crate) life_rate_q32: i64,
    pub(crate) damage_rate_q32: i64,
    pub(crate) speed_value: i64,
    /// Whether melee activation restores life to maximum and whether that
    /// restoration bypasses healing suppression.
    pub(crate) recovers_life: bool,
    pub(crate) recovery_ignores_disable: bool,
}

/// Attack-count-triggered battlefield shield spawning parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SpawnShield {
    /// Per-level shield radius (Q32.32 metres) and shield energy.
    pub(crate) radius: Vec<i64>,
    pub(crate) energy: Vec<i64>,
    /// Initial attack threshold, per-trigger threshold increment, and maximum
    /// shields spawned per round.
    pub(crate) attacks: u32,
    pub(crate) increment: u32,
    pub(crate) max: u32,
    /// Whether EMP suppresses this source (see [`LifeSteal::can_disable`]).
    pub(crate) can_disable: bool,
}

/// Dynamic cloaking delays: time before entering stealth (`enter_q32`) and time
/// remaining visible after revealing (`exit_q32`), in Q32.32 seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CloakSource {
    pub(crate) enter_q32: i64,
    pub(crate) exit_q32: i64,
}

/// Chained-hit bouncing parameters for main-skill hits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Chain {
    /// Maximum jump search range and preferred jump range, in Q32.32 metres.
    pub(crate) select_range_q32: i64,
    pub(crate) preferred_range_q32: i64,
    /// Delay before each chain jump, in Q32.32 seconds.
    pub(crate) delay_q32: i64,
    /// Maximum number of jumps per hit.
    pub(crate) count: u32,
    /// Per-jump damage scaling rate, in Q32.32.
    pub(crate) damage_rate_q32: i64,
    /// Whether EMP suppresses this source (see [`LifeSteal::can_disable`]).
    pub(crate) can_disable: bool,
}

/// Bonus damage equal to a Q32.32 fraction of the target's life per hit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AdditionalDamage {
    /// Fraction of target life deducted per hit, in Q32.32.
    pub(crate) rate_q32: i64,
    /// Whether extra-skill hits also trigger this bonus damage.
    pub(crate) extra_skills: bool,
    /// Whether EMP suppresses this source (see [`LifeSteal::can_disable`]).
    pub(crate) can_disable: bool,
}

/// Target life-restoration rate applied when a control beam converts a unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ControlRecovery {
    /// Per-level fraction of converted unit's max life restored, in Q32.32.
    pub(crate) rate: Vec<i64>,
    /// Whether extra-skill control beams also apply this restoration.
    pub(crate) extra_skills: bool,
    /// Whether EMP suppresses this effect while technologies are disabled.
    pub(crate) can_disable: bool,
}

/// Technology-granted death explosion parameters (no terrain left on death).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeadExplosion {
    /// Base quantity scaled by `multiplier`.
    pub(crate) damage: crate::rules::ExplosionDamage,
    /// Per-level damage multipliers in Q32.32.
    pub(crate) multiplier: Vec<i64>,
    /// Per-level explosion radius beyond the unit's own radius, in Q32.32 metres.
    pub(crate) range: Vec<i64>,
    pub(crate) hits_allies: bool,
}

/// Dynamic RVO radius expansion while far from the locked target, reverting to
/// inner radius once within `near_target_threshold_q32`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RvoRadiusChange {
    /// Expanded RVO avoidance radius among same-type allies, in Q32.32 metres.
    pub(crate) move_radius_q32: i64,
    /// 2D distance threshold below which the unit uses its normal inner radius,
    /// in Q32.32 metres.
    pub(crate) near_target_threshold_q32: i64,
}

/// Periodic area repair source that heals nearby units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Repair {
    /// Per-level flat life restored per pulse (clamped to the last entry).
    pub(crate) life: Vec<i64>,
    /// Fraction of each repaired unit's max life added per pulse, in Q32.32.
    pub(crate) max_life_rate_q32: i64,
    /// Interval between repair pulses, in Q32.32 seconds.
    pub(crate) interval_q32: i64,
    /// Repair aura radius, in Q32.32 metres.
    pub(crate) range_q32: i64,
    /// Whether repair can also heal enemy units.
    pub(crate) enemies: bool,
    /// Whether repair reaches aerial units.
    pub(crate) air: bool,
}

/// Domain-toggling flight/landing technology: ground units gain flight and air
/// targeting; aerial units land and lose air targeting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FlyTech {
    /// Transition duration when technologies are disabled and the unit reverts
    /// to its base domain, in Q32.32 seconds.
    pub(crate) landing_q32: i64,
    /// Whether extra skills also invert their air-targeting flag.
    pub(crate) extra_skills: bool,
}

/// Area explosion triggered whenever a hit from the unit's skill kills an enemy.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the data source's answers are independent flags"
)]
pub(crate) struct KillExplosion {
    /// Per-level explosion damage (clamped to the last entry).
    pub(crate) damage: Vec<i64>,
    /// Explosion radius in space units (millimetres).
    pub(crate) range: i64,
    /// Whether units killed by this explosion also explode.
    pub(crate) chains: bool,
    /// Whether the explosion damages friendly units as well as enemies.
    pub(crate) hits_allies: bool,
    /// Whether the attacker's tower buffs scale the explosion damage.
    pub(crate) buffed: bool,
    /// Whether EMP suppresses this source (see [`LifeSteal::can_disable`]).
    pub(crate) can_disable: bool,
}

/// Terrain-clearing aura that removes matching ground terrains around the unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClearRangeItem {
    /// Clearing radius beyond the unit's own radius, in whole metres.
    pub(crate) radius: i32,
    /// Terrain kinds cleared, in catalog order.
    pub(crate) kinds: Vec<crate::layout::TerrainKind>,
}

/// Stationary siege-mode parameters: starts dug in at combat start and exits
/// after no enemy has stood in main-skill range for `duration_q32`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SiegeMode {
    /// Overlay corrections active while dug in (skill rates/values and unit
    /// life rate).
    pub(crate) written: Vec<(
        crate::data::Channel,
        crate::data::Index,
        crate::data::Correction,
    )>,
    /// Time without an enemy in range before exiting siege mode, in Q32.32 seconds.
    pub(crate) duration_q32: i64,
    /// Post-exit transition delay before resuming movement, in Q32.32 seconds.
    pub(crate) animation_delay_q32: i64,
}

/// A buff-granting equipment or technology source: its embedded core
/// [`crate::rules::BuffSpec`], trigger condition, target reach, probability,
/// stacking rule, death summon, exclusions, and optional hit terrain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct BuffSource {
    /// Core buff parameters (id, divide, additive, duration/step, flags, stat rates).
    pub(crate) spec: crate::rules::BuffSpec,
    /// Registered on the formation's effect manager rather than its unit-type
    /// manager; a team-converted unit falls back to the type manager when
    /// effects are re-enabled.
    pub(crate) mech_unit_owned: bool,
    /// How it stacks when additive-effect stacking is enabled.
    pub(crate) stacking: Option<Stacking>,
    /// What the affected unit summons on death, if anything.
    pub(crate) summons: Option<DeadSummon>,
    /// Application probability in thousandths (1000+ applies unconditionally).
    pub(crate) probability: i32,
    /// Optional terrain left where a triggering hit lands.
    pub(crate) range_item: Option<crate::layout::TerrainSpec>,
    /// When and to whom the cycle applies this buff.
    pub(crate) trigger: BuffTrigger,
    /// Whether disabling the owner's technologies suppresses this buff source.
    pub(crate) can_disable: bool,
    /// Whether secondary-damage hits also trigger this buff source.
    pub(crate) on_second_damage: bool,
    /// Unit type IDs excluded before probability evaluation.
    pub(crate) exclude_mechs: Vec<i32>,
}

/// Unit type summoned when a unit carrying this buff dies: either the type of
/// the unit that applied the buff (for non-positive IDs) or an explicit unit
/// type ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeadSummon {
    /// The type of the unit that added the buff.
    SourceType,
    /// A unit type, by its id.
    Unit(i32),
}

/// Event condition that triggers application of a [`BuffSource`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BuffTrigger {
    /// Combat-start global timer: applies after `delay_q32` and every
    /// `interval_q32` (if positive) to self or units in reach.
    All(AllCycle),
    /// Combat-start continuous aura: maintains the buff on every unit in reach
    /// each tick.
    Around(BuffReach),
    /// Outgoing hit: applies to targets struck by the unit's skills.
    Hit,
    /// Incoming hit: applies to the living attacking unit whenever a hit lands
    /// on this unit.
    BeHit,
    /// Life loss: applies to the owning unit itself whenever it loses life.
    Damaged,
}

/// Global delay/interval timing for a [`BuffTrigger::All`] buff source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AllCycle {
    /// Initial delay and repeat interval, in Q32.32 seconds.
    pub(crate) delay_q32: i64,
    pub(crate) interval_q32: i64,
    /// Target reach filter, or `None` when targeting only the owning unit.
    pub(crate) reach: Option<BuffReach>,
}

/// Spatial and category filter selecting units within an aura's reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BuffReach {
    /// Maximum reach radius in Q32.32 metres.
    pub(crate) range_q32: i64,
    /// Eligible target domains (ground, air, or both).
    pub(crate) domains: crate::rules::AttackTargets,
    /// When `true`, distance is measured to each target's collision edge.
    pub(crate) target_radius: bool,
    /// Allegiance filter (self, other same-team units, opponents).
    pub(crate) targets: BuffTargets,
    /// Optional attack-range category filter: melee only (`Some(true)`),
    /// ranged only (`Some(false)`), or any (`None`).
    pub(crate) melee: Option<bool>,
}

/// Allegiance flags for a buff aura's target filter (self, other same-team
/// units, and opposing units).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each target type is named or not on its own"
)]
pub(crate) struct BuffTargets {
    pub(crate) itself: bool,
    pub(crate) own_others: bool,
    pub(crate) opponents: bool,
}

/// Additive stacking rules for a stacking buff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stacking {
    /// Maximum stack count (0 for unbounded).
    pub(crate) max: u32,
    pub(crate) condition: StackCondition,
    /// When `true`, stacks reset to zero when the unit's projectile deals
    /// positive damage.
    pub(crate) resets_on_projectile_hit: bool,
}

/// Condition that increments an additive buff's stack count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StackCondition {
    /// Gain one stack on each periodic step.
    Time,
    /// Gain one stack per `metres_q32` (Q32.32 metres) moved while technologies
    /// are not disabled.
    Distance { metres_q32: i64 },
}

/// Dimension and orientation modifiers applied to a unit's sweep skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SweepIntensify {
    pub(crate) width_value: i32,
    pub(crate) length_value: i32,
    /// Whether the sweep strip runs perpendicular to the line toward the target.
    pub(crate) perpendicular: bool,
    /// Whether the sweep traverses in the reverse direction.
    pub(crate) reverse: bool,
    /// Whether the sweep keeps a fixed direction across consecutive attacks.
    pub(crate) fixed_direction: bool,
}

/// Personal energy shield scaled as a Q32.32 fraction of the unit's maximum life.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EnergyShield {
    /// Shield capacity fraction of max life, in Q32.32.
    pub(crate) life_rate_q32: i64,
    /// Selection priority (1 for equipment, 0 for technologies).
    pub(crate) priority: i32,
    /// Whether EMP suppresses this source (see [`LifeSteal::can_disable`]).
    pub(crate) can_disable: bool,
}

/// Carried battlefield barrier shield. Highest-priority source wins (equipment
/// priority 1 overrides technology priority 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CarriedShield {
    /// Barrier radius in whole metres.
    pub(crate) radius: i64,
    /// Maximum barrier energy.
    pub(crate) energy: i64,
    /// Selection priority (1 for equipment, 0 for technologies).
    pub(crate) priority: i32,
    /// Barrier recovery interval in logic ticks (0 means no recovery).
    pub(crate) recover_ticks: u32,
}

/// Air-targeting toggle parameters granted by equipment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct EquipmentAirAttack {
    pub(crate) inverse: bool,
    pub(crate) keep: bool,
    pub(crate) extra_skills: bool,
}

/// Damage-reduction armor active for the first `count` damaging hits taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReactiveArmor {
    /// Incoming damage reduction rate in Q32.32 (typically -0.8).
    pub(crate) rate_q32: i64,
    pub(crate) count: i32,
}

/// Unit-mounted production line spawning subordinate units at configured offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProductionLine {
    /// Spawned unit type ID.
    pub(crate) unit_type_id: u32,
    /// Catalog ID of the owning equipment or technology.
    pub(crate) source_id: i32,
    /// Maximum total batches produced (0 for unbounded).
    pub(crate) max_batch: u32,
    /// Maximum simultaneously living units from this line (0 for unbounded).
    pub(crate) max_alive: u32,
    /// Units spawned per batch.
    pub(crate) per_time: u32,
    /// Time between batches, in Q32.32 seconds.
    pub(crate) interval_q32: i64,
    /// Per-unit spawn offsets `(right, forward)` in Q32.32 metres relative to
    /// the owner's facing.
    pub(crate) offsets: Vec<(i64, i64)>,
    /// Spawn appear delay in Q32.32 seconds.
    pub(crate) appear_q32: i64,
    /// When `true`, spawned units inherit the owner's level rather than level 1.
    pub(crate) parent_level: bool,
    /// When `true`, spawn offsets rotate with the owner's turret/body rather
    /// than its root facing.
    pub(crate) body_frame: bool,
    /// Spawn placement transition mode.
    pub(crate) arrival: Arrival,
    /// Overlay corrections applied to each spawned unit (life and damage rates).
    pub(crate) make_corrections: Vec<(crate::data::Channel, crate::data::Entry)>,
    /// When `true`, a support skill gates batch releases while idle/busy.
    pub(crate) gated: bool,
    /// Owning disableable support technology ID, or `None` for equipment,
    /// extra-weapon, or surfacing lines.
    pub(crate) technology: Option<i32>,
}

/// Placement mode for units spawned by a [`ProductionLine`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrival {
    /// Spawns directly at its rotated offset from the owner.
    InPlace,
    /// Spawns at the owner's position and moves to its offset upon joining.
    ComesOut,
}

/// Trait implemented by single-source capabilities resolved by priority via
/// [`current`].
pub(crate) trait Source: Copy + PartialEq {
    /// Capability name included in ambiguity refusal messages.
    const INTERFACE: &'static str;

    fn priority(&self) -> i32;
}

impl Source for LifeSteal {
    const INTERFACE: &'static str = "ILifeSteal";

    fn priority(&self) -> i32 {
        self.priority
    }
}

impl Source for EnergyShield {
    const INTERFACE: &'static str = "IEnergyShieldSource";

    fn priority(&self) -> i32 {
        self.priority
    }
}

impl Source for CarriedShield {
    const INTERFACE: &'static str = "IAdvancedEnergyShieldSource";

    fn priority(&self) -> i32 {
        self.priority
    }
}

impl Source for AutoRecovery {
    const INTERFACE: &'static str = "IAutoRecovery";

    fn priority(&self) -> i32 {
        self.priority
    }
}

/// Selects the highest-priority source for a single-source capability.
///
/// # Errors
///
/// Fails closed if two sources share the highest priority with different
/// parameters, avoiding unspecified tie-breaking order.
pub(crate) fn current<T: Source>(sources: &[T]) -> Result<Option<T>, String> {
    let Some(highest) = sources.iter().map(Source::priority).max() else {
        return Ok(None);
    };
    let mut first = sources.iter().filter(|source| source.priority() == highest);
    let current = *first.next().expect("the highest priority is some source's");
    if first.any(|other| *other != current) {
        return Err(format!(
            "two {} sources of priority {highest} answer differently, and which one \
             SingleEffectProvider enables is not established",
            T::INTERFACE
        ));
    }
    Ok(Some(current))
}

#[cfg(test)]
mod tests {
    use super::{LifeSteal, current};

    const ABSORPTION_MODULE: LifeSteal = LifeSteal {
        multiplier_q32: 3_865_470_566,
        priority: 1,
        can_disable: false,
        main_skill_effect: true,
        extra_skill_effect: true,
    };
    const ENERGY_DRAIN: LifeSteal = LifeSteal {
        multiplier_q32: 3_435_973_836,
        priority: 0,
        can_disable: true,
        main_skill_effect: true,
        extra_skill_effect: false,
    };

    /// An equipment's priority is the higher, so it is the one enabled.
    #[test]
    fn the_equipment_overrides_the_technology() {
        assert_eq!(
            current(&[ENERGY_DRAIN, ABSORPTION_MODULE]),
            Ok(Some(ABSORPTION_MODULE))
        );
        assert_eq!(current::<LifeSteal>(&[]), Ok(None));
        assert_eq!(
            current(&[ABSORPTION_MODULE, ABSORPTION_MODULE]),
            Ok(Some(ABSORPTION_MODULE))
        );
        let other = LifeSteal {
            multiplier_q32: 1,
            ..ABSORPTION_MODULE
        };
        assert!(current(&[ABSORPTION_MODULE, other]).is_err());
    }
}
