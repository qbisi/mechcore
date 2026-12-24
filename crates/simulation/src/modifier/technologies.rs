//! Unit technology modifiers and specialized effect providers.
//!
//! The active catalog supplies each technology's `effect` in [`BuildCatalog`].
//! Common numeric attributes are mapped via [`super::effects`], while
//! specialized technology kinds also attach combat mechanisms (lifesteal,
//! auto-recovery, shields, armor, domain bonuses, air-attack toggles,
//! secondary damage, buffs, interception, production lines, bursts, stealth,
//! execute thresholds, siege mode, wreckage recovery, rebirth, burrow, repair,
//! terrain clearing, kill explosions, flight/landing, buff immunity, target
//! priority, death explosions, percent-life damage, chaining, cloaking,
//! shield spawning, melee mode, and extra weapons). Unsupported kinds or
//! unimplemented `special` fields fail closed by name.
//!
//! Each technology applies exclusively to its owning unit type. Per-level
//! arrays are indexed by `(level - 1)`, clamped to the last element for higher
//! levels; single-value sources (such as lifesteal and auto-recovery) fail
//! closed if given multi-entry level arrays.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Deref;

use mechcore_document::build_catalog::{
    BuildCatalog, InterceptBlock, SiegeModeBlock, StealthBlock, SupportBlock, TechnologyEffectRow,
};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, ExperienceRate, Index},
    layout::{InterceptNumbers, Interception, TerrainSpec},
    rules::UnitDomain,
};

use super::{
    buffs,
    effects::{self, Fields},
    providers::EffectProvider,
    sources::{
        AdditionalDamage, AutoRecovery, BuffSource, Burrow, CarriedShield, Chain, ClearRangeItem,
        CloakSource, ControlRecovery, DeadExplosion, EnergyShield, FlyTech, KillExplosion,
        LifeSteal, MeleeMode, MoveAbilityAttack, MoveAbilityRangeItem, ProductionLine,
        ReactiveArmor, Rebirth, RebirthFollow, RecoveryState, Repair, RvoRadiusChange, SiegeMode,
        SpawnShield, Stealth, SweepIntensify, WreckageRecovery,
    },
};

/// Catalog kind for plain numeric stat technologies.
const PLAIN: &str = "technologyDatas";

/// Catalog kind for lifesteal technologies.
const LIFESTEAL: &str = "lifestealTechnologies";

/// Catalog kind for periodic self-recovery technologies.
const AUTO_RECOVERY: &str = "autoRecoveryTechnologies";

/// Catalog kind for personal energy-shield technologies.
const ENERGY_SHIELD: &str = "energyShieldTechnologies";

/// Catalog kind for sweep-intensify technologies.
const SWEEP: &str = "sweepSkillIntensifyTechDatas";

/// Catalog kind for flat damage-reduction armor technologies.
const ARMOR: &str = "armorStrengthenTechnologyDatas";

/// Catalog kind for domain-specific range and distance-scoring technologies.
const SEARCH_TARGET_SPECIFIC: &str = "searchTargetSpecificDatas";

/// Catalog kind for unit missile-interception technologies.
const INTERCEPT: &str = "interceptMissileTechnologyDatas";

/// Catalog kind for support-unit production technologies.
const SUPPORT: &str = "supportUnitTechnologies";

/// Catalog kind for death-summon technologies.
const DEAD_SUMMON: &str = "deadSummonTechnologies";

/// Catalog kind for movement-ability-triggered summon technologies.
const MOVE_SUMMON: &str = "moveAbilitySummonTechDatas";

/// Catalog kind for multi-projectile burst-modifying technologies.
const MULTI_ATTACK: &str = "multiAttackTechnologies";

/// Catalog kind for low-life stealth technologies.
const STEALTH: &str = "stealthTechData";

/// Catalog kind for execute-threshold technologies.
const DEAD_LINE: &str = "deadLineTechDatas";

/// Catalog kind for surfacing-speed and post-surfacing attack technologies.
const MOVE_ABILITY_ATTACK: &str = "moveAbilityAttackIntensifyTechDatas";

/// Catalog kind for movement-ability terrain-spawning technologies.
const MOVE_ABILITY_RANGE_ITEM: &str = "moveAbilityRangeItemTechDatas";

/// Movement-ability timing code 3: when surfacing finishes.
const ON_EXIT_MOVE_END: i32 = 3;

/// Movement type code 1: underground burrowing movement.
const UNDERGROUND_MOVE: i32 = 1;
/// Catalog kind for linked-group (damage-sharing / group-scaling) technologies.
const DAMAGE_SHARE: &str = "damageShareTechnologies";
/// Catalog kind for carried battlefield barrier technologies.
const BARRIER: &str = "advancedEnergyShieldTechnologies";
/// Catalog kind for reactive-armor hit-count reduction technologies.
const REACTIVE_ARMOR: &str = "reactiveArmorTechDatas";
/// Catalog kind for main-skill ground-fire technologies.
const FIRE_INTENSIFY: &str = "fireIntensifyTechnologies";
/// Catalog kind for stationary siege-mode technologies.
const SIEGE: &str = "siegeModeTechDatas";
/// Catalog kind for wreckage-recovery on-kill healing technologies.
const WRECKAGE: &str = "wreckageRecoveryTechnologies";
/// Catalog kind for post-death rebirth technologies.
const REBIRTH: &str = "rebirthEffectTechologyDatas";
/// Catalog kind for on-death acid pool technologies.
const DEAD_ACID: &str = "deadAcidRangeItemTechnologyDatas";
/// Catalog kind for burrow-defense technologies.
const BURROW: &str = "burrowTechnologies";
/// Catalog kind for dynamic RVO radius expansion technologies.
const RVO_RADIUS_CHANGE: &str = "rVORadiusChangeTechnologyTechDatas";
/// Catalog kind for terrain-clearing aura technologies.
const CLEAR_RANGE_ITEM: &str = "clearRangeItemTechDatas";
/// Catalog kind for area repair technologies.
const REPAIR: &str = "recoveryTechDatas";
/// Catalog kind for kill-triggered explosion technologies.
const KILL_EXPLOSION: &str = "killExplosionTechDatas";
/// Catalog kind for ground/air domain-toggling technologies.
const FLY: &str = "flyTechDatas";
/// Catalog kind for buff-effect-immunity technologies.
const IGNORE_BUFF_EFFECT: &str = "ignoreBuffEffectTechnologyDatas";
/// Buff effect type code 0: move-speed rate modifiers.
const SPEED_CHANGE_RATE: i32 = 0;
/// Catalog kind for target-priority-modifying technologies.
const SEARCH_TARGET_MODIFY: &str = "searchTargetModifyTechnologies";
/// Target priority code 1: highest current life first.
const CURRENT_LIFE_HIGHEST_FIRST: i32 = 1;
/// Catalog kind for on-death explosion technologies.
const DEAD_EXPLOSIVE: &str = "deadExplosiveTechnologyDatas";
/// Catalog kind for percent-target-life bonus damage technologies.
const ADDITIONAL_DAMAGE: &str = "additionalDamageTechDatas";
/// Catalog kind for control-beam conversion life-recovery technologies.
const CONTROL_RECOVERY: &str = "controllBeamLifeRecoveryTechnologies";
/// Catalog kind for chained-hit jumping technologies.
const CHAIN: &str = "iterationHitDamageTechDatas";
/// Catalog kind for dynamic cloaking technologies.
const CLOAK: &str = "moveAbilityDynamicTechDatas";
/// Catalog kind for attack-count-triggered shield-spawning technologies.
const SPAWN_SHIELD: &str = "spawnAdvancedShieldTechDatas";
/// Catalog kind for ammo-limited melee-mode technologies.
const MELEE: &str = "meleeModeTechData";

/// Technology kinds implemented by this module.
const IMPLEMENTED: [&str; 45] = [
    PLAIN,
    LIFESTEAL,
    AUTO_RECOVERY,
    ENERGY_SHIELD,
    SWEEP,
    ARMOR,
    SEARCH_TARGET_SPECIFIC,
    AIR_ATTACK,
    DAMAGE_INTENSIFY,
    SECONDARY_DAMAGE,
    BUFF,
    INTERCEPT,
    SUPPORT,
    SPLASH,
    MOBILITY,
    DEAD_SUMMON,
    MOVE_SUMMON,
    MULTI_ATTACK,
    STEALTH,
    DEAD_LINE,
    MOVE_ABILITY_ATTACK,
    MOVE_ABILITY_RANGE_ITEM,
    DAMAGE_SHARE,
    BARRIER,
    REACTIVE_ARMOR,
    SIEGE,
    FIRE_INTENSIFY,
    WRECKAGE,
    REBIRTH,
    RVO_RADIUS_CHANGE,
    CLEAR_RANGE_ITEM,
    BURROW,
    REPAIR,
    DEAD_ACID,
    KILL_EXPLOSION,
    FLY,
    IGNORE_BUFF_EFFECT,
    SEARCH_TARGET_MODIFY,
    DEAD_EXPLOSIVE,
    ADDITIONAL_DAMAGE,
    CONTROL_RECOVERY,
    CHAIN,
    CLOAK,
    SPAWN_SHIELD,
    MELEE,
];

/// Catalog kind for splash-radius technologies.
const SPLASH: &str = "splashTechnologies";

/// Catalog kind for deployment-mobility technologies (act as plain stat
/// technologies in combat).
const MOBILITY: &str = "mobilityIntensifyTechnologies";

/// Catalog kind for domain-specific damage bonus technologies.
const DAMAGE_INTENSIFY: &str = "damageIntensifyTechnologies";

/// Catalog kind for secondary splash-damage technologies.
const SECONDARY_DAMAGE: &str = "secondaryDamageIntensifyTechDatas";

/// Catalog kind for buff-emitting technologies.
const BUFF: &str = "buffTechnologies";

/// Catalog kind for air-attack toggling technologies.
const AIR_ATTACK: &str = "airAttackTechnologyDatas";

/// Catalog kind for extra-weapon technologies.
const EXTRA_WEAPON: &str = "extraWeaponTechnologies";

/// Technology personal energy shields always equal 100% (`1 << 32`) of the
/// unit's maximum life.
const SHIELD_LIFE_RATE: i64 = 1 << 32;

/// Auto-recovery state codes: normal (0) and underground (1); cloak (2) fails
/// closed.
const NORMAL: i64 = 0;
const UNDERGROUND: i64 = 1;

/// Single-source provider priority for technologies (outranked by equipment's 1).
const PRIORITY: i32 = 0;

/// Overlay source tag for common technology entries.
pub(crate) const SOURCE: &str = "Modifier";

/// Overlay source tag for production-line stat modifiers on spawned units (not
/// removed by EMP).
pub(crate) const MAKE_SOURCE: &str = "SupportUnitData";

/// Overlay source tag for armor flat-damage-reduction entries, withheld until a
/// travelling unit arrives.
pub(crate) const ARMOR_SOURCE: &str = "ArmorStrengthenEffectProvider";

/// Overlay source tag for domain range and search-offset entries, withheld
/// until a travelling unit arrives.
pub(crate) const SEARCH_TARGET_SOURCE: &str = "SearchTargetSpecificProvider";

/// Every technology's combat effect, by the id a layout compiles to.
#[derive(Debug, Clone)]
pub(crate) struct TechnologyEffects {
    technologies: BTreeMap<i32, Technology>,
}

/// A single source's first: `slot` keeps what it holds, or takes `offered`.
fn first<T: Clone>(slot: &mut Option<T>, offered: Option<&T>) {
    if slot.is_none() {
        *slot = offered.cloned();
    }
}

/// What a technology writes at one level.
pub(crate) type Written = Vec<(Channel, Index, Correction)>;

#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate interface the technology's class answers"
)]
pub(crate) struct Technology {
    /// Owning unit type name.
    pub(crate) unit: String,
    /// Per-level overlay corrections (level 1 first), or a fail-closed refusal
    /// reason.
    pub(crate) effect: std::result::Result<Vec<Written>, String>,
    /// Per-level unit experience multiplier rates in Q32.32.
    pub(crate) exp_rate: Vec<i64>,
    /// Lifesteal source, if this technology grants one.
    pub(crate) lifesteal: Option<LifeSteal>,
    /// Periodic self-recovery source, if this technology grants one.
    pub(crate) auto_recovery: Option<AutoRecovery>,
    /// Personal energy shield source, if this technology grants one.
    pub(crate) energy_shield: Option<EnergyShield>,
    /// Low-life stealth source, if this technology grants one.
    pub(crate) stealth: Option<Stealth>,
    /// Per-level execute threshold life table and shield-ignore flag.
    pub(crate) dead_line: Option<(Vec<i64>, bool)>,
    /// Per-level link distance table (Q32.32 metres) and group configuration.
    pub(crate) mech_group: Option<(Vec<i64>, MechGroup)>,
    /// Per-level carried-shield energy and whole-metre radius tables.
    pub(crate) carried_shield: Option<(Vec<i64>, Vec<i64>)>,
    /// Reactive-armor source, if this technology grants one.
    pub(crate) reactive_armor: Option<ReactiveArmor>,
    /// Per-level main-skill ground-fire radius (Q32.32 metres) and duration
    /// (Q32.32 seconds) tables.
    pub(crate) fire_intensify: Option<(Vec<i64>, Vec<i64>)>,
    /// Stationary siege-mode source, if this technology grants one.
    pub(crate) siege_mode: Option<SiegeMode>,
    /// Wreckage-recovery source, if this technology grants one.
    pub(crate) wreckage: Option<WreckageRecovery>,
    /// Post-death rebirth source, if this technology grants one.
    pub(crate) rebirth: Option<Rebirth>,
    /// Dynamic RVO radius expansion source, if this technology grants one.
    pub(crate) rvo_radius_change: Option<RvoRadiusChange>,
    /// Terrain-clearing aura source, if this technology grants one.
    pub(crate) clear_range_item: Option<ClearRangeItem>,
    /// Area repair source, if this technology grants one.
    pub(crate) repair: Option<Repair>,
    /// Kill-triggered explosion source, if this technology grants one.
    pub(crate) kill_explosion: Option<KillExplosion>,
    /// Domain-toggling flight/landing source, if this technology grants one.
    pub(crate) fly: Option<FlyTech>,
    /// Whether this technology grants immunity to buff move-speed rates.
    pub(crate) ignores_speed_rate: bool,
    /// Whether this technology switches main-skill targeting to highest current
    /// life first.
    pub(crate) life_priority: bool,
    /// Death-explosion source, if this technology grants one.
    pub(crate) dead_explosion: Option<DeadExplosion>,
    /// Percent-target-life bonus damage source, if this technology grants one.
    pub(crate) additional_damage: Option<AdditionalDamage>,
    /// Chained-hit bouncing source, if this technology grants one.
    pub(crate) chain: Option<Chain>,
    /// Dynamic cloaking source, if this technology grants one.
    pub(crate) cloak: Option<CloakSource>,
    /// Attack-count shield-spawning source, if this technology grants one.
    pub(crate) spawn_shield: Option<SpawnShield>,
    /// Ammunition-limited melee-mode source, if this technology grants one.
    pub(crate) melee: Option<MeleeMode>,
    /// Control-beam conversion life-recovery source, if this technology grants one.
    pub(crate) control_recovery: Option<ControlRecovery>,
    /// Burrow-defense source, if this technology grants one.
    pub(crate) burrow: Option<Burrow>,
    /// Acid terrain left on death, or fail-closed refusal reason.
    pub(crate) dead_acid: Option<std::result::Result<TerrainSpec, String>>,
    /// Surfacing-speed and post-surfacing attack empowerment source.
    pub(crate) move_ability_attack: Option<MoveAbilityAttack>,
    /// Sand-fog terrain spawned upon surfacing completion.
    pub(crate) move_ability_range_item: Option<MoveAbilityRangeItem>,
    /// Sweep skill dimension and direction modifiers.
    pub(crate) sweep: Option<SweepIntensify>,
    /// Per-level flat incoming damage reduction table.
    pub(crate) reduce_damage: Option<Vec<i64>>,
    /// Whether this technology enables distance-intensified target search.
    pub(crate) distance_intensify: bool,
    /// Air-attack toggle configuration, if this technology grants one.
    pub(crate) air_attack: Option<AirAttack>,
    /// Secondary splash damage around main-skill hits, if any.
    pub(crate) secondary_damage: Option<SecondaryDamage>,
    /// Triggered buff source, if this technology grants one.
    pub(crate) buff_source: Option<BuffSource>,
    /// Unit-mounted missile interception parameters, if any.
    pub(crate) interception: Option<UnitInterception>,
    /// Continuous support-unit production line, if any.
    pub(crate) production: Option<ProductionLine>,
    /// On-death unit summon specification, if any.
    pub(crate) dead_summon: Option<UnitDeadSummon>,
    /// Surfacing-triggered temporary production line, if any.
    pub(crate) surfacing_line: Option<ProductionLine>,
    /// Non-numeric effect provider toggled by EMP, if any.
    pub(crate) provider: Option<EffectProvider>,
    /// Whether technology-disabling buffs (EMP) can suppress this technology.
    pub(crate) can_disable: bool,
}

/// Pre-hit execute threshold on main-skill hits: destroys any target at or
/// below `life` unless protected by a shield when `ignores_shield` is `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeadLine {
    /// Execute life threshold resolved at the unit's level.
    pub(crate) life: i64,
    /// Whether execution bypasses target energy shields.
    pub(crate) ignores_shield: bool,
}

/// Linked unit-group configuration resolved at the unit's level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MechGroup {
    /// Maximum edge-to-edge link distance, in Q32.32 metres.
    pub(crate) distance_q32: i64,
    /// Group behavior mode (damage sharing or damage scaling).
    pub(crate) purpose: GroupPurpose,
    /// Per-additional-member main-skill damage bonus rate, in Q32.32.
    pub(crate) damage_rate_q32: i64,
    /// Maximum counted group members (0 for unbounded).
    pub(crate) max_count: i32,
}

/// Behavior mode for a linked unit group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GroupPurpose {
    /// Incoming damage to one member is split across the group.
    DamageShare,
    /// Each member's main-skill damage scales with group size.
    DamageChange,
}

/// Secondary splash damage dealt around each hit of a unit's main skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SecondaryDamage {
    /// Base damage dealt to each unit within `splash_radius`.
    pub(crate) damage: i64,
    /// Splash radius around the impact point, in millimetres.
    pub(crate) splash_radius: i64,
    /// Whether the primary struck target also receives secondary damage.
    pub(crate) hits_main_target: bool,
    /// Whether attacker tower buffs and target damage-taken buffs scale this
    /// damage.
    pub(crate) buffed: bool,
}

/// Unit-mounted missile interception group: `weapons` parallel interceptors
/// operating from the unit's position, either preempting the main skill while
/// intercepting or running independently alongside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnitInterception {
    pub(crate) interception: Interception,
    pub(crate) weapons: u32,
    pub(crate) preemptive: bool,
}

/// Air-attack toggling technology parameters: inverts air targeting on the
/// main skill and optionally on independent extra skills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AirAttack {
    pub(crate) extra_skills: bool,
}

/// Aggregated non-numeric technology sources for a unit type.
#[derive(Debug, Clone, Default)]
pub(crate) struct UnitSources {
    pub(crate) lifesteal: Vec<LifeSteal>,
    pub(crate) auto_recovery: Vec<AutoRecovery>,
    pub(crate) energy_shield: Vec<EnergyShield>,
    /// Single-source capabilities (first matching technology wins).
    pub(crate) single: SingleSources,
    pub(crate) buff_sources: Vec<BuffSource>,
    pub(crate) interception: Vec<UnitInterception>,
    pub(crate) dead_summon: Option<UnitDeadSummon>,
    /// Temporary production line triggered once each time the unit begins to
    /// surface.
    pub(crate) surfacing_line: Option<ProductionLine>,
    /// Whether a technology grants immunity to buff move-speed rates.
    pub(crate) ignores_speed_rate: bool,
}

/// Single-source technology capabilities on a unit (first active technology
/// takes precedence). Inherited intact by units spawned, summoned, or summoned
/// on death.
#[derive(Debug, Clone, Default)]
pub(crate) struct SingleSources {
    /// Low-life stealth source.
    pub(crate) stealth: Option<Stealth>,
    /// Stationary siege-mode source.
    pub(crate) siege_mode: Option<SiegeMode>,
    /// Wreckage-recovery on-kill healing source.
    pub(crate) wreckage: Option<WreckageRecovery>,
    /// Post-death rebirth source.
    pub(crate) rebirth: Option<Rebirth>,
    /// Dynamic RVO radius expansion source.
    pub(crate) rvo_radius_change: Option<RvoRadiusChange>,
    /// Terrain-clearing aura source.
    pub(crate) clear_range_item: Option<ClearRangeItem>,
    /// Periodic area repair source.
    pub(crate) repair: Option<Repair>,
    /// Kill-triggered area explosion source.
    pub(crate) kill_explosion: Option<KillExplosion>,
    /// Burrow-defense source.
    pub(crate) burrow: Option<Burrow>,
    /// Acid terrain spawned on death.
    pub(crate) dead_acid: Option<TerrainSpec>,
    /// Ground/air domain-toggling source.
    pub(crate) fly: Option<FlyTech>,
    /// Whether main-skill targeting prioritizes highest current life first.
    pub(crate) life_priority: bool,
    /// On-death explosion source.
    pub(crate) dead_explosion: Option<DeadExplosion>,
    /// Percent-target-life bonus damage source.
    pub(crate) additional_damage: Option<AdditionalDamage>,
    /// Control-beam conversion life-recovery source.
    pub(crate) control_recovery: Option<ControlRecovery>,
    /// Chained-hit bouncing source.
    pub(crate) chain: Option<Chain>,
    /// Dynamic cloaking source.
    pub(crate) cloak: Option<CloakSource>,
    /// Attack-count shield-spawning source.
    pub(crate) spawn_shield: Option<SpawnShield>,
    /// Ammunition-limited melee-mode source.
    pub(crate) melee: Option<MeleeMode>,
}

/// Movement-ability timing code 2: when surfacing begins.
const ON_EXIT_MOVE_BEGIN: i32 = 2;

/// Decodes a surfacing-triggered temporary production line (offsets rotate
/// with the unit's root facing; the temporary creator completes after its first
/// spawn update).
fn surfacing_line_of(
    row: &Row<'_>,
    who: &str,
) -> std::result::Result<Option<ProductionLine>, String> {
    if row.kind != MOVE_SUMMON {
        return Ok(None);
    }
    let block = row
        .move_summon
        .as_ref()
        .ok_or_else(|| format!("{who} carries no move ability summon"))?;
    let unread = [
        (
            block.summon_time != ON_EXIT_MOVE_BEGIN,
            "makes its units at a moveAbilityTimeType other than 2",
        ),
        (
            ![
                IMMEDIATE,
                IMMEDIATE_WITH_EFFECT,
                UNDERGROUND_STRIKE,
                UNDERGROUND_STRIKE_ANIMATOR,
                TRANSITION,
            ]
            .contains(&block.appear_type)
                && !PRODUCED.contains(&block.appear_type),
            "makes its units appear by an appearType other than 0, 1, 3, 4, 5, 6 or 8",
        ),
        (
            block.positions.is_empty(),
            "makes its units at no positions",
        ),
        (
            ![LEVEL_ONE, PARENT_LEVEL].contains(&block.unit_level),
            "makes its units at a unitLevel of their own",
        ),
    ];
    if let Some((_, what)) = unread.iter().find(|(set, _)| *set) {
        return Err(format!("{who} {what}, which is not read"));
    }
    Ok(Some(ProductionLine {
        unit_type_id: block.support_unit_id,
        source_id: row.id,
        max_batch: block.max_batch,
        max_alive: block.max_alive,
        per_time: block.create_count_per_time,
        interval_q32: block.create_duration,
        offsets: block
            .positions
            .iter()
            .map(|offset| (offset.x, offset.z))
            .collect(),
        appear_q32: appear_q32(block.appear_type, block.product_time),
        parent_level: block.unit_level == PARENT_LEVEL,
        body_frame: false,
        arrival: super::sources::Arrival::InPlace,
        make_corrections: Vec::new(),
        gated: false,
        technology: None,
    }))
}

/// On-death unit summon specification: unit type ID, per-level summon counts,
/// and whether summoned units inherit the dying unit's level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnitDeadSummon {
    pub(crate) unit_type_id: u32,
    pub(crate) counts: Vec<u32>,
    /// Whether summoned units inherit the dying unit's level rather than level 1.
    pub(crate) parent_level: bool,
}

impl UnitDeadSummon {
    /// Resolves the summon count and level for a dying unit at `level`
    /// (indexing `(level - 1)`, clamped to the last count entry).
    pub(crate) fn at(&self, level: i64) -> crate::layout::DeadSummonOnDeath {
        let index = usize::try_from(level - 1).unwrap_or(0);
        crate::layout::DeadSummonOnDeath {
            unit_type_id: self.unit_type_id,
            count: self
                .counts
                .get(index)
                .or(self.counts.last())
                .copied()
                .unwrap_or(0),
            level: if self.parent_level { level } else { 1 },
        }
    }
}

/// Decodes a death-summon technology row, accepting level-1 or parent-level
/// inheritance.
fn dead_summon_of(row: &Row<'_>, who: &str) -> std::result::Result<Option<UnitDeadSummon>, String> {
    if row.kind != DEAD_SUMMON {
        return Ok(None);
    }
    let block = row
        .dead_summon
        .as_ref()
        .ok_or_else(|| format!("{who} carries no dead summon"))?;
    // Only level 1 and parent-level inheritance are supported.
    if ![LEVEL_ONE, PARENT_LEVEL].contains(&block.unit_level) {
        return Err(format!(
            "{who} summons where its unit dies at a unitLevel of {}, which is not read",
            block.unit_level
        ));
    }
    Ok(Some(UnitDeadSummon {
        unit_type_id: block.unit_id,
        counts: block.unit_count.clone(),
        parent_level: block.unit_level == PARENT_LEVEL,
    }))
}

/// Non-numeric main-skill modifications contributed by a side's technologies for
/// one unit type.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct MainSkill {
    /// First active sweep modifier, if any.
    pub(crate) sweep: Option<SweepIntensify>,
    /// Whether a technology enables distance-intensified target scoring.
    pub(crate) distance_intensify: bool,
    /// First active air-attack toggle, if any.
    pub(crate) air_attack: Option<AirAttack>,
    /// First active secondary splash damage, if any.
    pub(crate) secondary_damage: Option<SecondaryDamage>,
}

/// One row of the technology table; numeric attributes are per-level lists.
struct Row<'a> {
    id: i32,
    name: &'a str,
    unit: &'a str,
    effect: &'a TechnologyEffectRow,
}

impl Deref for Row<'_> {
    type Target = TechnologyEffectRow;

    fn deref(&self) -> &Self::Target {
        self.effect
    }
}

/// Spawned-unit level inheritance codes: level 1 (0) and parent level (3).
const LEVEL_ONE: i32 = 0;
const PARENT_LEVEL: i32 = 3;

/// Spawn appearance type codes: immediate (0, 1) take 0 appear delay;
/// transition/underground-strike types (3, 4, 5) take 1 second.
const IMMEDIATE: i32 = 0;
const IMMEDIATE_WITH_EFFECT: i32 = 1;
const TRANSITION: i32 = 5;
/// Underground-strike appear types (simulation treats identically to 1-second
/// transition).
const UNDERGROUND_STRIKE: i32 = 3;
const UNDERGROUND_STRIKE_ANIMATOR: i32 = 4;
/// Produced appear types (6, 8): appear delay equals `product_time`.
const PRODUCED: [i32; 2] = [6, 8];
/// Emerge-from-owner appear type (7): appear delay equals `product_time` and
/// unit moves from owner position to its offset upon joining.
const COMES_OUT: i32 = 7;

/// Offset coordinate-frame codes: none (0) and parent root (1) rotate with the
/// owner's root facing; parent body (2) rotates with the owner's turret/body.
const NO_SPACE: i32 = 0;
const PARENT_SPACE: i32 = 1;
const PARENT_BODY_SPACE: i32 = 2;

/// Resolves spawn appear duration in Q32.32 seconds: 0 for immediate types
/// (0, 1), `product_time` for produced/emerging types (6, 7, 8), and 1 second
/// (`1 << 32`) otherwise.
fn appear_q32(appear_type: i32, product_time: i64) -> i64 {
    if [IMMEDIATE, IMMEDIATE_WITH_EFFECT].contains(&appear_type) {
        0
    } else if PRODUCED.contains(&appear_type) || appear_type == COMES_OUT {
        product_time
    } else {
        1 << 32
    }
}

fn support_block_line(
    block: &SupportBlock,
    id: i32,
    who: &str,
) -> std::result::Result<ProductionLine, String> {
    let appear = appear_q32(block.appear_type, block.product_time);
    let unread = [
        (
            ![IMMEDIATE, IMMEDIATE_WITH_EFFECT, TRANSITION, COMES_OUT].contains(&block.appear_type)
                && !PRODUCED.contains(&block.appear_type),
            "an appearType other than 0, 1, 5, 6, 7 or 8",
        ),
        (
            appear > 0 && block.positions.is_empty(),
            "an appearance that takes time and no positions",
        ),
        (
            ![LEVEL_ONE, PARENT_LEVEL].contains(&block.unit_level),
            "a unitLevel of its own",
        ),
        (
            ![NO_SPACE, PARENT_SPACE, PARENT_BODY_SPACE].contains(&block.position_space),
            "a positionSpace other than 0, 1 or 2",
        ),
        (block.max_create_count != 0, "a maxCreateCount"),
        (
            block.unit_attack_range_value != 0,
            "a correction of its makes' attack range",
        ),
        (block.intensify_mode, "its intensifyMode"),
        (
            !block.inherit_technology,
            "makes without its side's technologies",
        ),
    ];
    if let Some((_, what)) = unread.iter().find(|(set, _)| *set) {
        return Err(format!(
            "{who} runs a production line with {what}, which is not read"
        ));
    }
    Ok(ProductionLine {
        unit_type_id: block.support_unit_id,
        source_id: id,
        max_batch: block.max_batch,
        max_alive: block.max_alive,
        per_time: block.create_count_per_time,
        interval_q32: block.create_duration,
        offsets: block
            .positions
            .iter()
            .map(|offset| (offset.x, offset.z))
            .collect(),
        appear_q32: appear,
        parent_level: block.unit_level == PARENT_LEVEL,
        body_frame: block.position_space == PARENT_BODY_SPACE,
        arrival: if block.appear_type == COMES_OUT {
            super::sources::Arrival::ComesOut
        } else {
            super::sources::Arrival::InPlace
        },
        make_corrections: effects::corrections(&Fields {
            life_rate: Some(block.unit_life_rate),
            damage_rate: Some(block.unit_damage_rate),
            ..Fields::default()
        })
        .into_iter()
        .map(|(channel, index, correction)| {
            (
                channel,
                Entry {
                    index,
                    source: MAKE_SOURCE,
                    correction,
                },
            )
        })
        .collect(),
        gated: false,
        technology: None,
    })
}

const fn stealth_block_source(block: StealthBlock, can_disable: bool) -> Stealth {
    Stealth {
        trigger_life_rate_q32: block.trigger_life_rate,
        duration_q32: block.duration,
        can_disable,
    }
}

/// Decodes the terrain kinds cleared by a terrain-clearing technology.
fn clear_range_item_of(
    row: &Row<'_>,
    who: &str,
) -> std::result::Result<Option<ClearRangeItem>, String> {
    use crate::layout::TerrainKind;
    if row.kind != CLEAR_RANGE_ITEM {
        return Ok(None);
    }
    let kinds = row
        .clear_range_item_types
        .iter()
        .map(|&kind| match kind {
            0 => Ok(TerrainKind::Fire),
            1 => Ok(TerrainKind::Oil),
            2 => Ok(TerrainKind::Fog),
            3 => Ok(TerrainKind::Acid),
            5 => Ok(TerrainKind::FogSand),
            _ => Err(format!(
                "{who} clears a terrain of kind {kind}, which is not simulated"
            )),
        })
        .collect::<std::result::Result<_, _>>()?;
    Ok(Some(ClearRangeItem {
        radius: row.clear_radius,
        kinds,
    }))
}

/// Decodes a kill-explosion technology row. Only main-skill-scoped rows with
/// whole-space-unit explosion radii are supported.
fn kill_explosion_of(
    row: &Row<'_>,
    who: &str,
    can_disable: bool,
) -> std::result::Result<Option<KillExplosion>, String> {
    if row.kind != KILL_EXPLOSION {
        return Ok(None);
    }
    if !row.main_skill_effect || row.extra_skill_effect {
        return Err(format!(
            "{who} sets off what skills beside the main skill's kill, which is not read"
        ));
    }
    let scaled = i128::from(row.kill_explosion_range)
        * i128::from(crate::rules::SPACE_UNITS_PER_METER_SCALE);
    if scaled & 0xffff_ffff != 0 {
        return Err(format!(
            "{who} explodes over a range of a fraction of a space unit, which is not read"
        ));
    }
    Ok(Some(KillExplosion {
        damage: row.kill_explosion_damage.clone(),
        range: i64::try_from(scaled >> 32).map_err(|_| format!("{who} explodes too far"))?,
        chains: row.kill_explosion_chains,
        hits_allies: row.kill_explosion_hits_allies,
        buffed: row.kill_explosion_buffed,
        can_disable,
    }))
}

/// What a rebirth row brings its unit back as, or why this build will not.
fn rebirth_of(
    row: &Row<'_>,
    who: &str,
    document: &mechcore_document::CompiledCatalog,
) -> std::result::Result<Option<Rebirth>, String> {
    if row.kind != REBIRTH {
        return Ok(None);
    }
    let block = row
        .rebirth
        .as_ref()
        .ok_or_else(|| format!("{who} carries no rebirth"))?;
    let own = document
        .unit_type_from_id(i32::try_from(block.unit_id).unwrap_or(-1))
        .is_some_and(|(name, _)| name == row.unit);
    if !own || block.unit_count != 1 {
        return Err(format!(
            "{who} brings its unit back as {} of unit type {}, which is not its own unit",
            block.unit_count, block.unit_id
        ));
    }
    // Quantize quarter-second float rebirthing duration exactly into Q32.32.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the row's float is a few seconds"
    )]
    let rebirthing_q32 = (block.rebirthing_time * 4.0).round() as i64 * (1 << 30);
    Ok(Some(Rebirth {
        cost_seconds: block.cost_time,
        count: block.count,
        rebirthing_q32,
        follow: block.follow_others.then_some(RebirthFollow {
            interval_x_q32: block.interval_x,
            interval_z_q32: block.interval_z,
            interval_from_center_z_q32: block.interval_from_mech_center_z,
            random_offset_q32: block.random_offset_range,
            start_offset_q32: block.follow_start_offset_range,
            transfer_distance_q32: block.transfer_distance_min,
            transfer_speed_q32: block.speed_in_transfer,
            per_r_q32: block.per_r,
            follow_rate_q32: block.follow_rate,
        }),
    }))
}

fn siege_mode_block_source(block: SiegeModeBlock) -> SiegeMode {
    let fields = Fields {
        life_rate: Some(block.life_rate),
        damage_rate: Some(block.damage_rate),
        attack_range_rate: Some(block.attack_range_rate),
        attack_interval_rate: Some(block.attack_interval_rate),
        attack_range_value: Some(block.attack_range_value),
        attack_interval_value: Some(block.attack_interval_value),
        splash_range_value: Some(block.splash_range_value),
        projectile_speed_value: Some(block.projectile_speed_value),
        ..Fields::default()
    };
    SiegeMode {
        written: effects::corrections(&fields),
        duration_q32: block.duration,
        animation_delay_q32: block.animation_delay,
    }
}

fn intercept_block_interception(
    block: &InterceptBlock,
    named: &str,
) -> std::result::Result<UnitInterception, String> {
    let interception = InterceptNumbers {
        attack: block.attack,
        range_max: block.range_max,
        range_min: block.range_min,
        prepare_time: block.prepare_time,
        interval: block.interval,
        cooling_time: block.cooling_time,
        rise_interval: block.rise_interval,
        decline: block.decline,
        lower_limit: block.lower_limit,
        rise: block.rise,
        judgment_probability: block.judgment_probability,
    }
    .interception(named)
    .map_err(|error| error.to_string())?;
    Ok(UnitInterception {
        interception,
        weapons: block.weapon_count,
        preemptive: block.preemptive,
    })
}

impl TechnologyEffects {
    /// Loads technology effects from [`BuildCatalog`], deriving fought extra-weapon
    /// technologies from `units`.
    ///
    /// # Errors
    ///
    /// Returns an error if duplicate technology IDs are present.
    pub(crate) fn from_build_catalog(
        raw: &BuildCatalog,
        units: &crate::rules::UnitConfigs,
        document: &mechcore_document::CompiledCatalog,
    ) -> Result<Self> {
        let fought_extra_weapons: BTreeSet<i32> = units
            .iter()
            .flat_map(|unit| unit.extra_weapons.iter().map(|weapon| weapon.technology))
            .collect();
        let rows = raw.technologies.iter().flat_map(|(unit_name, tech_map)| {
            tech_map.values().map(move |tech| Row {
                id: tech.id,
                name: &tech.name,
                unit: unit_name,
                effect: &tech.effect,
            })
        });
        Self::from_rows(rows, &fought_extra_weapons, document)
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    #[allow(clippy::unnecessary_wraps)]
    pub(crate) fn load() -> Result<Self> {
        let catalog = crate::SimulationCatalog::test_mechabellum();
        Ok(catalog.technologies.clone())
    }

    #[allow(clippy::too_many_lines)]
    fn from_rows<'a>(
        rows: impl IntoIterator<Item = Row<'a>>,
        fought_extra_weapons: &BTreeSet<i32>,
        document: &mechcore_document::CompiledCatalog,
    ) -> Result<Self> {
        let mut technologies = BTreeMap::new();
        for row in rows {
            let id = row.id;
            let can_disable = !row.ignore_electric_effect;
            // Single-entry lifesteal multiplier (multi-level arrays fail closed
            // in `corrections_of`).
            let lifesteal = (row.kind == LIFESTEAL).then(|| LifeSteal {
                multiplier_q32: row.lifesteal_multiplier.first().copied().unwrap_or(0),
                priority: PRIORITY,
                can_disable,
                main_skill_effect: row.main_skill_effect,
                extra_skill_effect: row.extra_skill_effect,
            });
            // Single-entry auto-recovery duration and life rate.
            let auto_recovery = (row.kind == AUTO_RECOVERY).then(|| AutoRecovery {
                start_time_q32: row.start_time,
                duration_q32: row.recovery_duration.first().copied().unwrap_or(0),
                life_rate_q32: row.recovery_life_rate.first().copied().unwrap_or(0),
                state: if row.auto_recovery_state_type == UNDERGROUND {
                    RecoveryState::Underground
                } else {
                    RecoveryState::Normal
                },
                priority: PRIORITY,
            });
            let energy_shield = (row.kind == ENERGY_SHIELD).then_some(EnergyShield {
                life_rate_q32: SHIELD_LIFE_RATE,
                priority: PRIORITY,
                can_disable,
            });
            // Sweep dimension and direction overrides for the main skill.
            let sweep = (row.kind == SWEEP).then_some(SweepIntensify {
                width_value: row.sweep_width_value,
                length_value: row.sweep_length_value,
                perpendicular: row.sweep_perpendicular,
                reverse: row.sweep_reverse,
                fixed_direction: row.sweep_fixed_direction,
            });
            let _ = row.sweep_skill_id;
            let reduce_damage = (row.kind == ARMOR).then(|| row.reduce_damage_value.clone());
            let who = format!("technology {} ({})", row.id, row.name);
            let buff_source = if row.kind == BUFF {
                Some(buffs::buff_source(
                    &who,
                    (row.buff_trigger, &row.buff_targets, row.probability),
                    &row.buff_cycle,
                    can_disable,
                    &row.buff_special,
                    (row.buff.as_ref(), row.buff_range_item.as_ref()),
                ))
            } else if row.kind == SECONDARY_DAMAGE && row.secondary_disables_technology {
                // Attach an on-hit EMP/debuff source when secondary damage
                // disables technology and carries a matching buff row.
                row.buff.as_ref().map(|buff| {
                    if i64::from(buff.id) == row.secondary_buff_id {
                        buffs::second_damage_buff_source(&who, buff, can_disable)
                    } else {
                        Err(format!(
                            "{who} carries buff {} for hitEMPBuffID {}",
                            buff.id, row.secondary_buff_id
                        ))
                    }
                })
            } else {
                None
            };
            let (buff_source, effect) = match buff_source {
                Some(Err(why)) => (None, Err(why)),
                Some(Ok(buff)) => (Some(buff), corrections_of(&row, fought_extra_weapons)),
                None => (None, corrections_of(&row, fought_extra_weapons)),
            };
            let ((interception, production), effect) = match subclass_of(&row, &who) {
                Ok(subclass) => (subclass, effect),
                Err(why) => ((None, None), Err(why)),
            };
            let summons = dead_summon_of(&row, &who)
                .and_then(|dead| surfacing_line_of(&row, &who).map(|line| (dead, line)));
            let ((dead_summon, surfacing_line), effect) = match summons {
                Ok(summons) => (summons, effect),
                Err(why) => ((None, None), Err(why)),
            };
            let (mech_group, effect) = match mech_group_of(&row, &who) {
                Ok(group) => (group, effect),
                Err(why) => (None, Err(why)),
            };
            let (rebirth, effect) = match rebirth_of(&row, &who, document) {
                Ok(rebirth) => (rebirth, effect),
                Err(why) => (None, Err(why)),
            };
            // Only unit-only repair technologies are supported; non-unit repair
            // targets (buildings) fail closed.
            let effect = if row.kind == REPAIR && !row.repair_only_mech {
                Err(format!(
                    "{who} repairs targets beside units, which is not read"
                ))
            } else {
                effect
            };
            let (kill_explosion, effect) = match kill_explosion_of(&row, &who, can_disable) {
                Ok(explosion) => (explosion, effect),
                Err(why) => (None, Err(why)),
            };
            let (clear_range_item, effect) = match clear_range_item_of(&row, &who) {
                Ok(clear) => (clear, effect),
                Err(why) => (None, Err(why)),
            };
            let technology = Technology {
                unit: row.unit.to_owned(),
                exp_rate: row.exp_rate.clone(),
                effect,
                lifesteal,
                auto_recovery,
                energy_shield,
                stealth: row
                    .stealth
                    .map(|block| stealth_block_source(block, can_disable)),
                siege_mode: row.siege_mode.map(siege_mode_block_source),
                wreckage: row.wreckage.clone().map(|block| WreckageRecovery {
                    time_q32: block.time,
                    distance: block.distance,
                    can_disable: true,
                    main_skill_effect: row.main_skill_effect,
                    extra_skill_effect: row.extra_skill_effect,
                }),
                rebirth,
                dead_acid: row.dead_acid.as_ref().map(|block| {
                    super::buffs::acid_terrain(
                        &format!("technology {} ({})", row.id, row.name),
                        (block.range, 0, block.rounds),
                        &block.buff,
                    )
                }),
                burrow: (row.kind == BURROW).then(|| Burrow {
                    amplify_damage_rate: row.burrow_amplify_damage_rate.clone(),
                    relieve_distance: row.burrow_relieve_distance.clone(),
                }),
                rvo_radius_change: (row.kind == RVO_RADIUS_CHANGE).then_some(RvoRadiusChange {
                    move_radius_q32: row.rvo_move_radius,
                    near_target_threshold_q32: row.rvo_near_target_threshold,
                }),
                clear_range_item,
                // Unit-only area repair source.
                repair: (row.kind == REPAIR).then(|| Repair {
                    life: row.repair_life.clone(),
                    max_life_rate_q32: row.repair_max_life_rate,
                    interval_q32: row.repair_interval,
                    range_q32: row.repair_range,
                    enemies: row.repair_enemy,
                    air: row.repair_air,
                }),
                kill_explosion,
                fly: (row.kind == FLY).then_some(FlyTech {
                    landing_q32: row.fly_landing_duration,
                    extra_skills: row.extra_skill_effect,
                }),
                ignores_speed_rate: row.kind == IGNORE_BUFF_EFFECT && row.ignores_buff_effect,
                life_priority: row.kind == SEARCH_TARGET_MODIFY,
                melee: (row.kind == MELEE).then_some(MeleeMode {
                    ammo: row.melee_ammo,
                    extra_ammo: row.melee_extra_ammo,
                    skill: row.melee_skill,
                    life_rate_q32: row.melee_life_rate,
                    damage_rate_q32: row.melee_damage_rate,
                    speed_value: row.melee_speed_value,
                    recovers_life: row.melee_recovers_life,
                    recovery_ignores_disable: row.melee_recovery_ignores_disable,
                }),
                spawn_shield: (row.kind == SPAWN_SHIELD).then(|| SpawnShield {
                    radius: row.spawn_shield_radius.clone(),
                    energy: row.spawn_shield_energy.clone(),
                    attacks: row.spawn_shield_attacks,
                    increment: row.spawn_shield_attacks_increment,
                    max: row.spawn_shield_max,
                    can_disable: !row.ignore_electric_effect,
                }),
                cloak: (row.kind == CLOAK).then_some(CloakSource {
                    enter_q32: row.cloak_delay,
                    exit_q32: row.cloak_exit_delay,
                }),
                chain: (row.kind == CHAIN).then_some(Chain {
                    select_range_q32: row.chain_select_range,
                    preferred_range_q32: row.chain_preferred_range,
                    delay_q32: row.chain_delay,
                    count: row.chain_count,
                    damage_rate_q32: row.chain_damage_rate,
                    can_disable: !row.ignore_electric_effect,
                }),
                control_recovery: (row.kind == CONTROL_RECOVERY).then(|| ControlRecovery {
                    rate: row.control_recovery_rate.clone(),
                    extra_skills: row.extra_skill_effect,
                    can_disable: !row.ignore_electric_effect,
                }),
                additional_damage: (row.kind == ADDITIONAL_DAMAGE).then_some(AdditionalDamage {
                    rate_q32: row.additional_damage_rate,
                    extra_skills: row.extra_skill_effect,
                    can_disable: !row.ignore_electric_effect,
                }),
                dead_explosion: (row.kind == DEAD_EXPLOSIVE).then(|| DeadExplosion {
                    damage: match row.dead_explosion_damage {
                        0 => crate::rules::ExplosionDamage::Attack,
                        1 => crate::rules::ExplosionDamage::MaxLife,
                        _ => crate::rules::ExplosionDamage::CurrentLife,
                    },
                    multiplier: row.dead_explosion_multiplier.clone(),
                    range: row.dead_explosion_range.clone(),
                    hits_allies: row.dead_explosion_hits_allies,
                }),
                dead_line: (row.kind == DEAD_LINE)
                    .then(|| (row.dead_line_value.clone(), row.dead_line_ignores_shield)),
                mech_group,
                carried_shield: (row.kind == BARRIER)
                    .then(|| (row.barrier_energy.clone(), row.barrier_radius.clone())),
                fire_intensify: (row.kind == FIRE_INTENSIFY)
                    .then(|| (row.fire_range.clone(), row.fire_life_time.clone())),
                reactive_armor: (row.kind == REACTIVE_ARMOR).then_some(ReactiveArmor {
                    rate_q32: row.reactive_armor_rate,
                    count: row.reactive_armor_count,
                }),
                move_ability_attack: (row.kind == MOVE_ABILITY_ATTACK).then_some(
                    MoveAbilityAttack {
                        exit_time_rate_q32: row.exit_time_rate,
                        trigger_count: row.strike_trigger_count,
                        damage_rate_q32: row.strike_damage_rate,
                        splash_range_q32: row.strike_splash_range,
                    },
                ),
                move_ability_range_item: if row.kind == MOVE_ABILITY_RANGE_ITEM {
                    let buff = row
                        .buff
                        .as_ref()
                        .map(|buff| buffs::terrain_skill_buff(&who, buff))
                        .transpose()
                        .map_err(Error::new)?;
                    Some(MoveAbilityRangeItem {
                        range: row.range_item_range,
                        life_time: row.range_item_life_time,
                        attack_range_rate: row.fog_attack_range_rate,
                        remote_damage_rate: row.reduce_damage_from_remote,
                        buff,
                    })
                } else {
                    None
                },
                sweep,
                reduce_damage,
                distance_intensify: row.kind == SEARCH_TARGET_SPECIFIC,
                air_attack: (row.kind == AIR_ATTACK).then_some(AirAttack {
                    extra_skills: row.extra_skill_effect,
                }),
                buff_source,
                interception,
                production,
                dead_summon,
                surfacing_line,
                secondary_damage: (row.kind == SECONDARY_DAMAGE).then_some(SecondaryDamage {
                    damage: row.secondary_damage,
                    splash_radius: effects::fixed_to(row.secondary_splash_range, effects::METERS),
                    hits_main_target: row.secondary_hits_main_target,
                    buffed: row.secondary_buffed,
                }),
                provider: provider_of(&row.kind),
                can_disable,
            };
            if technologies.insert(id, technology).is_some() {
                return Err(Error::new(format!(
                    "technology effect table holds technology {id} twice"
                )));
            }
        }
        Ok(Self { technologies })
    }

    /// Every correction this side's technologies write onto one unit type.
    ///
    /// Every technology a unit may research is in the table, so an id it
    /// does not hold is refused too.
    ///
    /// # Errors
    ///
    /// Returns an error naming the technology when the side holds one this
    /// build cannot apply, rather than applying the part it understands.
    pub(crate) fn corrections(
        &self,
        held: &[i32],
        unit_type: &str,
        level: i64,
    ) -> Result<Vec<(Channel, Entry)>> {
        let mut written = Vec::new();
        for by_level in self.effects(held, unit_type)? {
            let last = by_level.len().saturating_sub(1);
            let index = usize::try_from(level - 1).unwrap_or_default().min(last);
            for (channel, index, correction) in &by_level[index] {
                written.push((
                    *channel,
                    Entry {
                        index: *index,
                        source: match index {
                            Index::ScoreOffsetFor(_) | Index::RangeAgainst(_) => {
                                SEARCH_TARGET_SOURCE
                            }
                            _ => SOURCE,
                        },
                        correction: *correction,
                    },
                ));
            }
        }
        Ok(written)
    }

    /// What each technology this side holds for one unit type writes at each
    /// level, or the refusal of the first this build cannot apply.
    fn effects(&self, held: &[i32], unit_type: &str) -> Result<Vec<&Vec<Written>>> {
        let mut effects = Vec::new();
        for id in held {
            let Some(technology) = self.technologies.get(id) else {
                return Err(Error::new(format!(
                    "technology {id} is not in the technology effect table"
                )));
            };
            if technology.unit == unit_type {
                effects.push(
                    technology
                        .effect
                        .as_ref()
                        .map_err(|why| Error::new(why.clone()))?,
                );
            }
        }
        Ok(effects)
    }

    /// Collects non-numeric effect sources granted to `unit_type` by `held`
    /// technologies, in the order held.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn sources(&self, held: &[i32], unit_type: &str) -> Result<UnitSources> {
        self.effects(held, unit_type)?;
        let own = held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type);
        let mut sources = UnitSources::default();
        for technology in own {
            sources.lifesteal.extend(technology.lifesteal);
            sources.auto_recovery.extend(technology.auto_recovery);
            sources.energy_shield.extend(technology.energy_shield);
            sources.single.stealth = sources.single.stealth.or(technology.stealth);
            if sources.single.siege_mode.is_none() {
                sources.single.siege_mode.clone_from(&technology.siege_mode);
            }
            if sources.single.wreckage.is_none() {
                sources.single.wreckage.clone_from(&technology.wreckage);
            }
            if let Some(rebirth) = &technology.rebirth {
                if sources.single.rebirth.is_some() {
                    return Err(Error::new(format!(
                        "unit type {unit_type:?} is brought back by two technologies, \
                         which is not measured"
                    )));
                }
                sources.single.rebirth = Some(rebirth.clone());
            }
            sources.single.rvo_radius_change = sources
                .single
                .rvo_radius_change
                .or(technology.rvo_radius_change);
            if sources.single.clear_range_item.is_none() {
                sources
                    .single
                    .clear_range_item
                    .clone_from(&technology.clear_range_item);
            }
            if sources.single.repair.is_none() {
                sources.single.repair.clone_from(&technology.repair);
            }
            sources.single.fly = sources.single.fly.or(technology.fly);
            sources.ignores_speed_rate |= technology.ignores_speed_rate;
            sources.single.life_priority |= technology.life_priority;
            first(
                &mut sources.single.control_recovery,
                technology.control_recovery.as_ref(),
            );
            sources.single.chain = sources.single.chain.or(technology.chain);
            sources.single.cloak = sources.single.cloak.or(technology.cloak);
            sources.single.melee = sources.single.melee.or(technology.melee);
            first(
                &mut sources.single.spawn_shield,
                technology.spawn_shield.as_ref(),
            );
            sources.single.additional_damage = sources
                .single
                .additional_damage
                .or(technology.additional_damage);
            first(
                &mut sources.single.dead_explosion,
                technology.dead_explosion.as_ref(),
            );
            if sources.single.kill_explosion.is_none() {
                sources
                    .single
                    .kill_explosion
                    .clone_from(&technology.kill_explosion);
            }
            if sources.single.burrow.is_none() {
                sources.single.burrow.clone_from(&technology.burrow);
            }
            if sources.single.dead_acid.is_none()
                && let Some(acid) = &technology.dead_acid
            {
                sources.single.dead_acid = Some(acid.clone().map_err(Error::new)?);
            }
            sources.buff_sources.extend(technology.buff_source.clone());
            sources.interception.extend(technology.interception);
            if let Some(dead_summon) = &technology.dead_summon {
                if sources.dead_summon.is_some() {
                    return Err(Error::new(format!(
                        "unit type {unit_type:?} summons where it dies by two technologies, \
                         which is not measured"
                    )));
                }
                sources.dead_summon = Some(dead_summon.clone());
            }
            if let Some(line) = &technology.surfacing_line {
                if sources.surfacing_line.is_some() {
                    return Err(Error::new(format!(
                        "unit type {unit_type:?} makes units as it surfaces by two \
                         technologies, which is not measured"
                    )));
                }
                sources.surfacing_line = Some(line.clone());
            }
        }
        Ok(sources)
    }

    /// What this side's technologies change about one unit type's main skill
    /// beyond its numbers.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn main_skill(&self, held: &[i32], unit_type: &str) -> Result<MainSkill> {
        self.effects(held, unit_type)?;
        let own = || {
            held.iter()
                .filter_map(|id| self.technologies.get(id))
                .filter(|technology| technology.unit == unit_type)
        };
        Ok(MainSkill {
            sweep: own().find_map(|technology| technology.sweep),
            distance_intensify: own().any(|technology| technology.distance_intensify),
            air_attack: own().find_map(|technology| technology.air_attack),
            secondary_damage: own().find_map(|technology| technology.secondary_damage),
        })
    }

    /// Returns support-unit production lines granted to `unit_type` by `held`
    /// technologies.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn production(&self, held: &[i32], unit_type: &str) -> Result<Vec<ProductionLine>> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .filter_map(|technology| technology.production.clone())
            .collect())
    }

    /// Returns the first movement-ability terrain source granted to `unit_type`.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn move_ability_range_item(
        &self,
        held: &[i32],
        unit_type: &str,
    ) -> Result<Option<MoveAbilityRangeItem>> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .find_map(|technology| technology.move_ability_range_item))
    }

    /// Returns the first post-surfacing attack empowerment source granted to
    /// `unit_type`.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn move_ability_attack(
        &self,
        held: &[i32],
        unit_type: &str,
    ) -> Result<Option<MoveAbilityAttack>> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .find_map(|technology| technology.move_ability_attack))
    }

    /// Returns the first execute-threshold source granted to `unit_type`,
    /// indexed at `(level - 1)` clamped to the last entry.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn dead_line(
        &self,
        held: &[i32],
        unit_type: &str,
        level: i64,
    ) -> Result<Option<DeadLine>> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .find_map(|technology| technology.dead_line.as_ref())
            .and_then(|(values, ignores_shield)| {
                let index = usize::try_from(level - 1).unwrap_or_default();
                values
                    .get(index)
                    .or_else(|| values.last())
                    .map(|&life| DeadLine {
                        life,
                        ignores_shield: *ignores_shield,
                    })
            }))
    }

    /// Returns the first linked unit-group configuration for `unit_type`, with
    /// link distance indexed at `(level - 1)` clamped to the last entry.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn mech_group(
        &self,
        held: &[i32],
        unit_type: &str,
        level: i64,
    ) -> Result<Option<MechGroup>> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .find_map(|technology| technology.mech_group.as_ref())
            .and_then(|(values, group)| {
                let index = usize::try_from(level - 1).unwrap_or_default();
                values
                    .get(index)
                    .or_else(|| values.last())
                    .map(|&distance_q32| MechGroup {
                        distance_q32,
                        ..*group
                    })
            }))
    }

    /// Returns `[radius_q32, life_q32]` for the first main-skill ground-fire
    /// technology on `unit_type`, indexed at `(level - 1)` clamped to the last
    /// entry (defaulting to 0 if empty).
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn fire_intensify(
        &self,
        held: &[i32],
        unit_type: &str,
        level: i64,
    ) -> Result<Option<[i64; 2]>> {
        self.effects(held, unit_type)?;
        let index = usize::try_from(level - 1).unwrap_or_default();
        let at_level = |values: &Vec<i64>| values.get(index).or_else(|| values.last()).copied();
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .find_map(|technology| technology.fire_intensify.as_ref())
            .map(|(range, life)| {
                [
                    at_level(range).unwrap_or_default(),
                    at_level(life).unwrap_or_default(),
                ]
            }))
    }

    /// Returns the first reactive-armor source granted to `unit_type`.
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn reactive_armor(
        &self,
        held: &[i32],
        unit_type: &str,
    ) -> Result<Option<ReactiveArmor>> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .find_map(|technology| technology.reactive_armor))
    }

    /// Returns the carried battlefield barrier granted to `unit_type` at
    /// `level`, indexing energy and radius at `(level - 1)` clamped to the last
    /// entry (defaulting to 0 if empty).
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn carried_shield(
        &self,
        held: &[i32],
        unit_type: &str,
        level: i64,
    ) -> Result<Option<CarriedShield>> {
        self.effects(held, unit_type)?;
        let index = usize::try_from(level - 1).unwrap_or_default();
        let at_level = |values: &Vec<i64>| values.get(index).or_else(|| values.last()).copied();
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .find_map(|technology| technology.carried_shield.as_ref())
            .map(|(energy, radius)| CarriedShield {
                radius: at_level(radius).unwrap_or_default(),
                energy: at_level(energy).unwrap_or_default(),
                priority: PRIORITY,
                recover_ticks: 0,
            }))
    }

    /// Returns the subset of `held` technologies on `unit_type` that can be
    /// disabled by EMP, preserving held order.
    pub(crate) fn switched(&self, held: &[i32], unit_type: &str) -> Vec<i32> {
        held.iter()
            .copied()
            .filter(|id| {
                self.technologies.get(id).is_some_and(|technology| {
                    technology.unit == unit_type && technology.can_disable
                })
            })
            .collect()
    }

    /// Maps each active non-numeric [`EffectProvider`] on `unit_type` to the
    /// technology IDs that register with it.
    pub(crate) fn providers(
        &self,
        held: &[i32],
        unit_type: &str,
    ) -> BTreeMap<EffectProvider, Vec<i32>> {
        let mut providers = BTreeMap::<EffectProvider, Vec<i32>>::new();
        for &id in held {
            if let Some(provider) = self
                .technologies
                .get(&id)
                .filter(|technology| technology.unit == unit_type)
                .and_then(|technology| technology.provider)
            {
                providers.entry(provider).or_default().push(id);
                // Secondary-damage technologies can also emit on-hit buffs, so
                // register them with the buff provider as well.
                if provider == EffectProvider::SecondaryDamageIntensify {
                    providers.entry(EffectProvider::Buff).or_default().push(id);
                }
            }
        }
        providers
    }

    /// Aggregates the unit-level experience multiplier rate contributed by
    /// `held` technologies for `unit_type` at `level` (distinct from formation
    /// experience rates granted by officers).
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn experience_rate(
        &self,
        held: &[i32],
        unit_type: &str,
        level: i64,
    ) -> Result<ExperienceRate> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .filter_map(|technology| {
                let last = technology.exp_rate.last()?;
                Some(
                    *usize::try_from(level - 1)
                        .ok()
                        .and_then(|index| technology.exp_rate.get(index))
                        .unwrap_or(last),
                )
            })
            .fold(ExperienceRate::default(), ExperienceRate::with))
    }

    /// Returns unit-channel flat damage-reduction entries contributed by armor
    /// technologies for `unit_type` at `level` (clamped to the last level entry).
    ///
    /// # Errors
    ///
    /// Returns the error [`Self::corrections`] does.
    pub(crate) fn armor(
        &self,
        held: &[i32],
        unit_type: &str,
        level: i64,
    ) -> Result<Vec<(Channel, Entry)>> {
        self.effects(held, unit_type)?;
        Ok(held
            .iter()
            .filter_map(|id| self.technologies.get(id))
            .filter(|technology| technology.unit == unit_type)
            .filter_map(|technology| technology.reduce_damage.as_deref())
            .filter_map(|values| {
                let last = values.last()?;
                let at_level = usize::try_from(level - 1)
                    .ok()
                    .and_then(|index| values.get(index))
                    .unwrap_or(last);
                (*at_level != 0).then_some((
                    Channel::Unit,
                    Entry {
                        index: Index::ReduceDamage,
                        source: ARMOR_SOURCE,
                        correction: Correction::Value(*at_level),
                    },
                ))
            })
            .collect())
    }
}

/// What an interception row makes its unit, and the line a production row
/// hands it, or why this build will not.
fn subclass_of(
    row: &Row<'_>,
    who: &str,
) -> std::result::Result<(Option<UnitInterception>, Option<ProductionLine>), String> {
    let interception = if row.kind == INTERCEPT {
        let block = row
            .intercept
            .ok_or_else(|| format!("{who} carries no interception"))?;
        Some(intercept_block_interception(&block, who)?)
    } else {
        None
    };
    let production = if row.kind == SUPPORT {
        let block = row
            .production
            .as_ref()
            .ok_or_else(|| format!("{who} carries no production line"))?;
        Some(ProductionLine {
            technology: Some(row.id),
            ..support_block_line(block, row.id, who)?
        })
    } else {
        None
    };
    Ok((interception, production))
}

/// Decodes a linked unit-group row. Damage-scaling groups apply only to the
/// main skill; extra-skill damage-scaling groups fail closed.
fn mech_group_of(
    row: &Row<'_>,
    who: &str,
) -> std::result::Result<Option<(Vec<i64>, MechGroup)>, String> {
    if row.kind != DAMAGE_SHARE {
        return Ok(None);
    }
    let purpose = match row.group_purpose {
        0 => GroupPurpose::DamageShare,
        1 if row.extra_skill_effect => {
            return Err(format!("{who} raises its units' extra skills' damage"));
        }
        1 => GroupPurpose::DamageChange,
        other => return Err(format!("{who} groups its units for purpose {other}")),
    };
    Ok(Some((
        row.share_distance.clone(),
        MechGroup {
            distance_q32: 0,
            purpose,
            damage_rate_q32: if row.main_skill_effect {
                row.group_damage_rate
            } else {
                0
            },
            max_count: row.group_max_count,
        },
    )))
}

/// Maps a technology catalog kind to its non-numeric [`EffectProvider`], if
/// any. Pure numeric kinds (plain, mobility, damage intensify, splash,
/// multi-attack, control recovery) return `None`.
fn provider_of(kind: &str) -> Option<EffectProvider> {
    Some(match kind {
        LIFESTEAL => EffectProvider::LifeSteal,
        AUTO_RECOVERY => EffectProvider::AutoRecovery,
        ENERGY_SHIELD => EffectProvider::EnergyShield,
        SWEEP => EffectProvider::SweepSkillIntensify,
        ARMOR => EffectProvider::ArmorStrengthen,
        SEARCH_TARGET_SPECIFIC => EffectProvider::SearchTargetSpecific,
        AIR_ATTACK => EffectProvider::AirAttack,
        SECONDARY_DAMAGE => EffectProvider::SecondaryDamageIntensify,
        BUFF => EffectProvider::Buff,
        INTERCEPT => EffectProvider::InterceptMissile,
        SUPPORT => EffectProvider::SupportUnit,
        DEAD_SUMMON | REBIRTH | DEAD_ACID | DEAD_EXPLOSIVE => EffectProvider::DeadEffect,
        MOVE_SUMMON => EffectProvider::MoveAbilitySummon,
        EXTRA_WEAPON => EffectProvider::ExtraSkill,
        STEALTH => EffectProvider::StealthTech,
        DEAD_LINE => EffectProvider::DeadLine,
        MOVE_ABILITY_ATTACK => EffectProvider::MoveAbilityAttackIntensify,
        MOVE_ABILITY_RANGE_ITEM => EffectProvider::MoveAbilityRangeItem,
        DAMAGE_SHARE => EffectProvider::MechGroup,
        BARRIER => EffectProvider::AdvancedEnergyShield,
        REACTIVE_ARMOR => EffectProvider::ReactiveArmor,
        FIRE_INTENSIFY => EffectProvider::FireIntensify,
        SIEGE => EffectProvider::SiegeMode,
        WRECKAGE => EffectProvider::WreckageRecovery,
        RVO_RADIUS_CHANGE => EffectProvider::RvoRadiusChange,
        CLEAR_RANGE_ITEM => EffectProvider::ClearRangeItem,
        REPAIR => EffectProvider::Repair,
        KILL_EXPLOSION => EffectProvider::KillExplosion,
        FLY => EffectProvider::FlyTech,
        IGNORE_BUFF_EFFECT => EffectProvider::IgnoreBuff,
        SEARCH_TARGET_MODIFY => EffectProvider::SkillSearchTarget,
        ADDITIONAL_DAMAGE => EffectProvider::AdditionalDamage,
        CHAIN => EffectProvider::IterationHit,
        CLOAK => EffectProvider::MoveAbilityDynamic,
        SPAWN_SHIELD => EffectProvider::SpawnAdvancedShield,
        MELEE => EffectProvider::MeleeMode,
        BURROW => EffectProvider::Burrow,
        _ => return None,
    })
}

/// Validates provider-specific technology parameters (supported buff-effect
/// immunity, chaining scope, shield-spawning scope, and target-priority mode).
fn provider_source_read(row: &Row<'_>) -> std::result::Result<(), String> {
    if row.kind == IGNORE_BUFF_EFFECT
        && row.ignores_buff_effect
        && row.ignored_buff_effect != SPEED_CHANGE_RATE
    {
        Err(format!(
            "technology {} ({}) makes its unit ignore BuffEffectType {}, and only \
             SpeedChangeRate is read",
            row.id, row.name, row.ignored_buff_effect
        ))
    } else if row.kind == CHAIN && (row.extra_skill_effect || row.chain_preferred_range <= 0) {
        Err(format!(
            "technology {} ({}) jumps from its extra skills' hits or prefers no range, which is \
             not measured",
            row.id, row.name
        ))
    } else if row.kind == SPAWN_SHIELD && row.extra_skill_effect {
        Err(format!(
            "technology {} ({}) spawns shields from its extra skills' hits, which is not measured",
            row.id, row.name
        ))
    } else if row.kind == SEARCH_TARGET_MODIFY
        && (row.search_target_type != CURRENT_LIFE_HIGHEST_FIRST || row.extra_skill_effect)
    {
        Err(format!(
            "technology {} ({}) turns its unit's search to SkillSearchTargetType {}{}, and only \
             CurrentLifeHighestFirst on the main skill is read",
            row.id,
            row.name,
            row.search_target_type,
            if row.extra_skill_effect {
                " on its extra skills too"
            } else {
                ""
            }
        ))
    } else {
        Ok(())
    }
}

fn corrections_of(
    row: &Row<'_>,
    fought_extra_weapons: &BTreeSet<i32>,
) -> std::result::Result<Vec<Written>, String> {
    let fought_extra_weapon = row.kind == EXTRA_WEAPON && fought_extra_weapons.contains(&row.id);
    if !IMPLEMENTED.contains(&row.kind.as_str()) && !fought_extra_weapon {
        return Err(format!(
            "technology {} ({}) comes from TechnologyGroupData's {} list, and what \
             it does beyond its unit's numbers is not implemented",
            row.id, row.name, row.kind
        ));
    }
    if !row.special.is_empty() {
        return Err(format!(
            "technology {} ({}) sets {}, which no mechanism here reads",
            row.id,
            row.name,
            row.special.join(", ")
        ));
    }
    if row.kind == MOVE_ABILITY_RANGE_ITEM
        && (row.range_item_time != ON_EXIT_MOVE_END || row.range_item_move_type != UNDERGROUND_MOVE)
    {
        return Err(format!(
            "technology {} ({}) leaves its terrain at MoveAbilityTimeType {} of MechMoveType \
             {}, and only as an underground unit ends a surfacing is read",
            row.id, row.name, row.range_item_time, row.range_item_move_type
        ));
    }
    provider_source_read(row)?;
    if row.burrow_enters_underground {
        return Err(format!(
            "technology {} ({}) takes its unit underground as it burrows, which is not \
             measured",
            row.id, row.name
        ));
    }
    if row.strike_attack_point != 0 {
        return Err(format!(
            "technology {} ({}) changes the attack point of its unit's first attacks after \
             surfacing, which is not measured",
            row.id, row.name
        ));
    }
    if row.kind == AUTO_RECOVERY && ![NORMAL, UNDERGROUND].contains(&row.auto_recovery_state_type) {
        return Err(format!(
            "technology {} ({}) repairs only in autoRecoveryStateType {}, cloaked, which no \
             mechanism here reads",
            row.id, row.name, row.auto_recovery_state_type
        ));
    }
    // Lifesteal and auto-recovery mechanisms currently read only the first
    // level entry; reject rows that vary across levels.
    let read_first = [
        ("lifesteal_multiplier", &row.lifesteal_multiplier),
        ("recovery_duration", &row.recovery_duration),
        ("recovery_life_rate", &row.recovery_life_rate),
    ];
    for (field, values) in read_first {
        if values.len() > 1 {
            return Err(format!(
                "technology {} ({}) grows {field} with the unit's level, and its \
                 mechanism here reads the first entry",
                row.id, row.name
            ));
        }
    }

    let levels = [
        &row.life_rate,
        &row.damage_rate,
        &row.speed_value,
        &row.min_attack_range_value,
        &row.attack_range_value,
        &row.attack_range_rate,
        &row.attack_interval_value,
        &row.attack_interval_rate,
        &row.splash_range_value,
        &row.splash_range,
        &row.projectile_speed_value,
        &row.projectile_life_rate,
        &row.air_damage_change_rate,
        &row.ground_damage_change_rate,
        &row.projectile_count_value,
        &row.projectile_duration_value,
        &row.projectile_random_range_value,
    ]
    .iter()
    .map(|values| values.len())
    .max()
    .unwrap_or_default()
    .max(1);
    Ok((0..levels).map(|level| at_level(row, level)).collect())
}

/// Builds the overlay corrections for a technology row at 0-based `level`,
/// clamping each per-level array to its last entry.
fn at_level(row: &Row<'_>, level: usize) -> Written {
    let at_level = |values: &Vec<i64>| {
        values
            .get(level.min(values.len().saturating_sub(1)))
            .copied()
            .filter(|value| *value != 0)
    };
    let mut written = against_domains(row, at_level);
    written.extend(effects::corrections(&Fields {
        life_rate: at_level(&row.life_rate),
        damage_rate: at_level(&row.damage_rate),
        // The table has no such column.
        damage_rate_by_kill_count: None,
        attack_range_rate: at_level(&row.attack_range_rate),
        attack_interval_rate: at_level(&row.attack_interval_rate),
        attack_range_value: at_level(&row.attack_range_value),
        attack_interval_value: at_level(&row.attack_interval_value),
        // Combine common splash delta with dedicated splash-technology range.
        splash_range_value: [
            at_level(&row.splash_range_value),
            at_level(&row.splash_range),
        ]
        .into_iter()
        .flatten()
        .reduce(i64::saturating_add),
        speed_value: at_level(&row.speed_value),
        damage_reduce_rate_base: Some(row.all_weapon_reduce_damage_rate),
        projectile_speed_value: at_level(&row.projectile_speed_value),
        projectile_life_rate: at_level(&row.projectile_life_rate),
        // Burst modifiers for multi-projectile technologies.
        projectile_count_value: at_level(&row.projectile_count_value),
        projectile_duration_value: at_level(&row.projectile_duration_value),
        projectile_random_range_value: at_level(&row.projectile_random_range_value),
        inverse_lock_target: row.inverse_lock_target,
        min_attack_range_value: at_level(&row.min_attack_range_value),
    }));
    written
}

/// Emits per-domain skill overlay entries: distance score offsets and range
/// bonuses for domain-specific targeting technologies, plus per-domain damage
/// rate bonuses.
fn against_domains(row: &Row<'_>, at_level: impl Fn(&Vec<i64>) -> Option<i64>) -> Written {
    let mut written = Vec::new();
    for (domain, offset, damage_rate) in [
        (
            UnitDomain::Air,
            row.air_target_score_offset,
            &row.air_damage_change_rate,
        ),
        (
            UnitDomain::Ground,
            row.ground_target_score_offset,
            &row.ground_damage_change_rate,
        ),
    ] {
        if offset > 0 {
            let metres = Correction::Value(offset.saturating_mul(effects::METERS));
            written.push((Channel::Skill, Index::ScoreOffsetFor(domain), metres));
            written.push((Channel::Skill, Index::RangeAgainst(domain), metres));
        }
        if let Some(rate) = at_level(damage_rate) {
            written.push((
                Channel::Skill,
                Index::DamageRateAgainst(domain),
                Correction::Value(rate),
            ));
        }
    }
    written
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use std::collections::BTreeSet;

    use mechcore_document::build_catalog::{
        BuffBlock, CycleBlock, DeadAcidBlock, RebirthBlock, SiegeModeBlock, StealthBlock,
        SupportBlock, SupportOffset, TechnologyEffectRow, WreckageBlock,
    };

    use super::{Row, TechnologyEffects};
    use crate::data::{Channel, Correction, Index};

    #[allow(
        clippy::too_many_lines,
        reason = "constructs a zeroed TechnologyEffectRow across all catalog columns"
    )]
    fn empty_effect(kind: &str) -> TechnologyEffectRow {
        TechnologyEffectRow {
            kind: kind.to_owned(),
            special: Vec::new(),
            life_rate: Vec::new(),
            damage_rate: Vec::new(),
            speed_value: Vec::new(),
            min_attack_range_value: Vec::new(),
            attack_range_value: Vec::new(),
            attack_range_rate: Vec::new(),
            attack_interval_value: Vec::new(),
            attack_interval_rate: Vec::new(),
            splash_range_value: Vec::new(),
            projectile_speed_value: Vec::new(),
            projectile_life_rate: Vec::new(),
            exp_rate: Vec::new(),
            lifesteal_multiplier: Vec::new(),
            start_time: 0,
            auto_recovery_state_type: 0,
            recovery_duration: Vec::new(),
            recovery_life_rate: Vec::new(),
            reduce_damage_value: Vec::new(),
            air_target_score_offset: 0,
            ground_target_score_offset: 0,
            air_damage_change_rate: Vec::new(),
            ground_damage_change_rate: Vec::new(),
            extra_skill_effect: false,
            secondary_damage: 0,
            secondary_splash_range: 0,
            secondary_hits_main_target: false,
            secondary_buffed: false,
            secondary_disables_technology: false,
            secondary_buff_id: 0,
            buff_trigger: None,
            buff_targets: Vec::new(),
            probability: None,
            buff_cycle: CycleBlock::default(),
            buff_special: Vec::new(),
            buff: None,
            buff_range_item: None,
            all_weapon_reduce_damage_rate: 0,
            sweep_skill_id: 0,
            sweep_width_value: 0,
            sweep_length_value: 0,
            sweep_perpendicular: false,
            sweep_reverse: false,
            sweep_fixed_direction: false,
            splash_range: Vec::new(),
            inverse_lock_target: false,
            ignore_electric_effect: false,
            projectile_count_value: Vec::new(),
            projectile_duration_value: Vec::new(),
            projectile_random_range_value: Vec::new(),
            intercept: None,
            stealth: None,
            siege_mode: None,
            wreckage: None,
            rebirth: None,
            rvo_move_radius: 0,
            rvo_near_target_threshold: 0,
            clear_radius: 0,
            clear_range_item_types: Vec::new(),
            repair_life: Vec::new(),
            repair_max_life_rate: 0,
            repair_interval: 0,
            repair_range: 0,
            repair_enemy: false,
            repair_only_mech: false,
            repair_air: false,
            kill_explosion_damage: Vec::new(),
            kill_explosion_range: 0,
            kill_explosion_chains: false,
            kill_explosion_hits_allies: false,
            kill_explosion_buffed: false,
            fly_landing_duration: 0,
            ignores_buff_effect: false,
            ignored_buff_effect: 0,
            search_target_type: 0,
            dead_explosion_damage: 0,
            dead_explosion_multiplier: Vec::new(),
            dead_explosion_range: Vec::new(),
            dead_explosion_hits_allies: false,
            additional_damage_rate: 0,
            control_recovery_rate: Vec::new(),
            melee_ammo: 0,
            melee_extra_ammo: 0,
            melee_skill: 0,
            melee_life_rate: 0,
            melee_damage_rate: 0,
            melee_speed_value: 0,
            melee_recovers_life: false,
            melee_recovery_ignores_disable: false,
            spawn_shield_radius: Vec::new(),
            spawn_shield_energy: Vec::new(),
            spawn_shield_attacks: 0,
            spawn_shield_attacks_increment: 0,
            spawn_shield_max: 0,
            cloak_delay: 0,
            cloak_exit_delay: 0,
            chain_select_range: 0,
            chain_preferred_range: 0,
            chain_delay: 0,
            chain_count: 0,
            chain_damage_rate: 0,
            burrow_amplify_damage_rate: Vec::new(),
            burrow_relieve_distance: Vec::new(),
            burrow_enters_underground: false,
            dead_acid: None,
            dead_line_value: Vec::new(),
            dead_line_ignores_shield: false,
            share_distance: Vec::new(),
            group_purpose: 0,
            group_damage_rate: 0,
            group_max_count: 0,
            main_skill_effect: false,
            barrier_energy: Vec::new(),
            barrier_radius: Vec::new(),
            reactive_armor_rate: 0,
            reactive_armor_count: 0,
            fire_range: Vec::new(),
            fire_life_time: Vec::new(),
            exit_time_rate: 0,
            strike_trigger_count: 0,
            strike_damage_rate: 0,
            strike_splash_range: 0,
            strike_attack_point: 0,
            range_item_time: 0,
            range_item_move_type: 0,
            range_item_range: 0,
            range_item_life_time: 0,
            fog_attack_range_rate: 0,
            reduce_damage_from_remote: 0,
            production: None,
            dead_summon: None,
            move_summon: None,
        }
    }

    fn table_of(rows: &[(i32, &str, &str, TechnologyEffectRow)]) -> TechnologyEffects {
        let doc = mechcore_document::CompiledCatalog::test_mechabellum();
        TechnologyEffects::from_rows(
            rows.iter().map(|(id, name, unit, effect)| Row {
                id: *id,
                name,
                unit,
                effect,
            }),
            &BTreeSet::new(),
            doc,
        )
        .unwrap()
    }

    fn probe(
        unit: &str,
        kind: &str,
        edit: impl FnOnce(&mut TechnologyEffectRow),
    ) -> TechnologyEffects {
        let mut effect = empty_effect(kind);
        edit(&mut effect);
        table_of(&[(9, "probe", unit, effect)])
    }

    /// Range Enhancement for the Marksman: `+40` metres and nothing else.
    const RANGE_ENHANCEMENT: i32 = 10202;
    /// Elite Marksman for the Fortress, whose effect grows with level.
    const ELITE_MARKSMAN: i32 = 10801;
    /// Assault Mode for the Marksman, a plain technology that corrects a
    /// splash radius.
    const ASSAULT_MODE: i32 = 10102;
    /// Grenade Launcher for the Fang, an `airAttackTechnologyDatas` row that
    /// also writes a range, a splash and a projectile speed.
    const GRENADE_LAUNCHER: i32 = 3109;
    /// Anti-Aircraft Ammunition for the Arclight, an
    /// `airAttackTechnologyDatas` row that reaches no extra skill.
    const ANTI_AIRCRAFT_AMMUNITION: i32 = 3115;
    /// Missile Interception for the Mustang, an
    /// `interceptMissileTechnologyDatas` row.
    const MISSILE_INTERCEPTION: i32 = 3307;
    /// Machine Learning for the Vortex, a plain technology that corrects the
    /// experience its unit gains.
    const MACHINE_LEARNING: i32 = 10131;
    /// Armor Enhancement for the Rhino, an `armorStrengthenTechnologyDatas`
    /// row: +0.5 of life and 60 off each hit a level.
    const ARMOR_ENHANCEMENT: i32 = 3005;
    /// Aerial Specialization for the Marksman, a `searchTargetSpecificDatas`
    /// row: 30 metres and 0.9 of damage against aircraft.
    const AERIAL_SPECIALIZATION: i32 = 3202;
    /// Ground Specialization for the Wasp, a `damageIntensifyTechnologies`
    /// row: 2 of damage against the ground.
    const GROUND_SPECIALIZATION: i32 = 506;
    /// Shockwave for the Arclight, a `secondaryDamageIntensifyTechDatas` row:
    /// 75 within 30 metres, and 5 metres off its range.
    const SHOCKWAVE: i32 = 4515;
    /// Combat Evolvement for the Rhino, a `buffTechnologies` row whose buff
    /// stacks every second.
    const COMBAT_EVOLVEMENT: i32 = 180_805;
    /// Kinetic Charge for the Steel Ball, whose buff stacks on distance.
    const KINETIC_CHARGE: i32 = 180_808;
    /// Mobile Power Station and Degeneration Beam.
    const MOBILE_POWER_STATION: i32 = 180_931;
    const DEGENERATION_BEAM: i32 = 180_418;
    /// Suppression Shots for the Void Eye, whose buff comes with a hit.
    const SUPPRESSION_SHOTS: i32 = 180_430;
    /// Replicate for the Crawler, whose hit's buff summons as its unit dies.
    const REPLICATE: i32 = 180_110;
    /// Electromagnetic Cloud for the Vortex, whose second damage disables
    /// technologies and writes a buff.
    const ELECTROMAGNETIC_CLOUD: i32 = 4531;

    #[test]
    fn a_technology_writes_onto_the_unit_whose_table_row_names_it() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let written = table
            .corrections(&[RANGE_ENHANCEMENT], "marksman", 1)
            .unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, Channel::Skill);
        assert_eq!(written[0].1.index, Index::AttackRange);
        assert_eq!(written[0].1.correction, Correction::Value(40_000));

        assert!(
            table
                .corrections(&[RANGE_ENHANCEMENT], "arclight", 1)
                .unwrap()
                .is_empty(),
            "another unit's Range Enhancement is another row"
        );
    }

    /// A technology whose effect grows writes its entry for the unit's level,
    /// and its last past the list: Elite Marksman's range is 5 metres a level.
    #[test]
    fn a_technology_that_grows_writes_the_entry_for_the_level() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let range = |level| {
            table
                .corrections(&[ELITE_MARKSMAN], "fortress", level)
                .unwrap()
                .into_iter()
                .find(|(_, entry)| entry.index == Index::AttackRange)
                .map(|(_, entry)| entry.correction)
        };
        assert_eq!(range(1), Some(Correction::Value(5_000)));
        assert_eq!(range(3), Some(Correction::Value(15_000)));
        assert_eq!(range(12), Some(Correction::Value(45_000)));
    }

    /// Assault Mode's splash value lands in the skill's channel, as the
    /// skill's `SplashRangeValue`.
    #[test]
    fn a_technology_correcting_a_splash_writes_the_skill() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let written = table.corrections(&[ASSAULT_MODE], "marksman", 1).unwrap();
        assert!(
            written
                .iter()
                .any(|(channel, entry)| *channel == Channel::Skill
                    && entry.index == Index::SplashRange),
            "{written:?}"
        );
    }

    /// High-Explosive Ammo's range lands in the skill's splash beside its
    /// damage rate, as a splash value does: 7 metres on the Wasp.
    #[test]
    fn a_splash_technology_adds_its_range_to_the_splash() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let written = table.corrections(&[406], "wasp", 1).unwrap();
        let splash = written
            .iter()
            .find(|(channel, entry)| {
                *channel == Channel::Skill && entry.index == Index::SplashRange
            })
            .map(|(_, entry)| entry.correction);
        assert_eq!(splash, Some(Correction::Value(7_000)), "{written:?}");
        assert!(
            written
                .iter()
                .any(|(_, entry)| entry.index == Index::AttackDamage),
            "{written:?}"
        );
    }

    /// A multi-attack technology writes its count, duration and random
    /// range into the skill's `DataSet` beside its numbers.
    #[test]
    fn a_multi_attack_technology_adds_to_the_burst() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("farseer", "multiAttackTechnologies", |effect| {
            effect.attack_interval_rate = vec![4_294_967_296];
            effect.projectile_count_value = vec![10];
            effect.projectile_duration_value = vec![-429_496_729];
            effect.projectile_random_range_value = vec![55_834_574_848];
        });
        let written = table.corrections(&[9], "farseer", 1).unwrap();
        let value = |index| {
            written
                .iter()
                .find(|(channel, entry)| *channel == Channel::Skill && entry.index == index)
                .map(|(_, entry)| entry.correction)
        };
        assert_eq!(value(Index::ProjectileCount), Some(Correction::Value(10)));
        assert_eq!(
            value(Index::ProjectileDuration),
            Some(Correction::Value(-429_496_729))
        );
        assert_eq!(
            value(Index::ProjectileRandomRange),
            Some(Correction::Value(13_000))
        );
        assert!(value(Index::AttackInterval).is_some(), "{written:?}");
    }

    /// A technology that turns its unit's locking over keeps one inversion,
    /// and its minimum range lands in the skill's `DataSet` in millimetres;
    /// the inversion turns a locking skill off and a free one on.
    #[test]
    fn an_inverting_technology_turns_the_lock_over() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("scorpion", "technologyDatas", |effect| {
            effect.inverse_lock_target = true;
            effect.min_attack_range_value = vec![75];
        });
        let written = table.corrections(&[9], "scorpion", 1).unwrap();
        let mut skill = crate::data::Overlay::default();
        for (channel, entry) in &written {
            assert_eq!(*channel, Channel::Skill, "{written:?}");
            skill.write(*entry);
        }
        assert_eq!(skill.value(Index::MinAttackRange), 75_000);
        assert!(!crate::data::lock_target(&skill, true, true));
        assert!(crate::data::lock_target(&skill, false, false));
        // A skill that locks under a main skill that does not is written 1.
        assert!(!crate::data::lock_target(&skill, false, true));
    }

    /// A stealth technology hands its unit the share of its life and the
    /// duration `StealthTechSystem` reads, and nothing else.
    #[test]
    fn a_stealth_technology_hands_its_unit_a_source() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("vortex", "stealthTechData", |effect| {
            effect.stealth = Some(StealthBlock {
                trigger_life_rate: 2_147_483_648,
                duration: 17_179_869_184,
            });
        });
        assert_eq!(table.corrections(&[9], "vortex", 1).unwrap().as_slice(), []);
        let sources = table.sources(&[9], "vortex").unwrap();
        assert_eq!(
            sources.single.stealth,
            Some(super::Stealth {
                trigger_life_rate_q32: 1 << 31,
                duration_q32: 4 << 32,
                can_disable: true,
            })
        );
        assert_eq!(
            table
                .providers(&[9], "vortex")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::StealthTech]
        );
    }

    /// A siege-mode technology writes nothing as the fight starts: it hands
    /// its unit what `SiegeModeEffectSystem` writes while the unit is dug
    /// in, its life rate on the unit and the rest on its skill, and the two
    /// times.
    #[test]
    fn a_siege_mode_technology_hands_its_unit_a_trench() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("sabertooth", "siegeModeTechDatas", |effect| {
            effect.siege_mode = Some(SiegeModeBlock {
                life_rate: 2_147_483_648,
                attack_interval_rate: -858_993_459,
                attack_interval_value: 0,
                damage_rate: 0,
                attack_range_value: 85_899_345_920,
                attack_range_rate: 0,
                splash_range_value: 0,
                projectile_speed_value: 0,
                duration: 30_064_771_072,
                animation_delay: 1_288_490_188,
            });
        });
        assert_eq!(
            table.corrections(&[9], "sabertooth", 1).unwrap().as_slice(),
            []
        );
        let trench = table
            .sources(&[9], "sabertooth")
            .unwrap()
            .single
            .siege_mode
            .unwrap();
        assert_eq!(
            trench.written,
            [
                (
                    Channel::Skill,
                    Index::AttackInterval,
                    Correction::Rate {
                        add: 0,
                        reduce: 858_993_459,
                    },
                ),
                (
                    Channel::Unit,
                    Index::MaxLife,
                    Correction::Rate {
                        add: 1 << 31,
                        reduce: 0,
                    },
                ),
                (
                    Channel::Skill,
                    Index::AttackRange,
                    Correction::Value(20_000),
                ),
            ]
        );
        assert_eq!(
            (trench.duration_q32, trench.animation_delay_q32),
            (7 << 32, 1_288_490_188)
        );
        assert_eq!(
            table
                .providers(&[9], "sabertooth")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::SiegeMode]
        );
    }

    /// A wreckage-recovery technology writes its numbers and hands its unit
    /// the time a strike counts and the distance by level.
    #[test]
    fn a_wreckage_recovery_technology_hands_its_unit_a_source() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("rhino", "wreckageRecoveryTechnologies", |effect| {
            effect.main_skill_effect = true;
            effect.extra_skill_effect = true;
            effect.wreckage = Some(WreckageBlock {
                time: 8_589_934_592,
                distance: vec![15],
            });
            effect.damage_rate = vec![2_576_980_377];
        });
        assert_eq!(table.corrections(&[9], "rhino", 1).unwrap().len(), 1);
        assert_eq!(
            table.sources(&[9], "rhino").unwrap().single.wreckage,
            Some(super::WreckageRecovery {
                time_q32: 2 << 32,
                distance: vec![15],
                can_disable: true,
                main_skill_effect: true,
                extra_skill_effect: true,
            })
        );
        assert_eq!(
            table
                .providers(&[9], "rhino")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::WreckageRecovery]
        );
    }

    /// A rebirth technology hands its unit what brings it back, through
    /// `DeadEffectProvider`, and one whose pilot follows an ally how it
    /// flies.
    #[test]
    fn a_rebirth_technology_hands_its_unit_a_source() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let rebirth = |unit_id, follow_others| {
            let mut effect = empty_effect("rebirthEffectTechologyDatas");
            effect.rebirth = Some(RebirthBlock {
                cost_time: 5,
                count: 1,
                rebirthing_time: 1.5,
                unit_id,
                unit_count: 1,
                follow_others,
                interval_x: 0,
                interval_z: 0,
                interval_from_mech_center_z: 0,
                random_offset_range: [0, 0, 0],
                follow_start_offset_range: [0, 0, 0],
                transfer_distance_min: 0,
                speed_in_transfer: 0,
                per_r: 0,
                follow_rate: 0,
                follow_rotate_rate: 0,
            });
            effect
        };
        let table = table_of(&[
            (9, "probe", "typhoon", rebirth(22, false)),
            (10, "pilot", "phoenix", rebirth(16, true)),
        ]);
        assert_eq!(
            table.sources(&[9], "typhoon").unwrap().single.rebirth,
            Some(super::Rebirth {
                cost_seconds: 5,
                count: 1,
                rebirthing_q32: 3 << 31,
                follow: None,
            })
        );
        assert_eq!(
            table
                .providers(&[9], "typhoon")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::DeadEffect]
        );
        assert!(
            table
                .sources(&[10], "phoenix")
                .unwrap()
                .single
                .rebirth
                .is_some_and(|rebirth| rebirth.follow.is_some())
        );
    }

    /// An acid technology hands its unit the acid it leaves where it dies,
    /// through `DeadEffectProvider`.
    #[test]
    fn an_acid_technology_hands_its_unit_an_acid() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("crawler", "deadAcidRangeItemTechnologyDatas", |effect| {
            effect.dead_acid = Some(DeadAcidBlock {
                range: 9,
                rounds: 1,
                buff: BuffBlock {
                    id: 500_001,
                    name: "acid".to_owned(),
                    duration: 4_294_967_296,
                    divide: 0,
                    additive: false,
                    debuff: true,
                    invincible: false,
                    disable_technology: false,
                    amplify_damage_rate: 6_442_450_944,
                    damage_rate: 0,
                    speed_rate: 0,
                    attack_range_value: 0,
                    attack_range_rate: 0,
                    extra_attack_range_rate: 0,
                    max_life_rate: 0,
                    step_time: 2_147_483_648,
                    additive_effect: false,
                    additive_condition: 0,
                    additive_condition_param: 0,
                    max_additive_stack: 0,
                    clear_when_technologies_disabled: true,
                    summon_unit: 0,
                    summon_level_inherit: false,
                    life_change_rate: -64_424_509,
                    disable_recover: false,
                    additive_reset_condition: 0,
                    exclude_mechs: Vec::new(),
                    special: Vec::new(),
                },
            });
        });
        let acid = table
            .sources(&[9], "crawler")
            .unwrap()
            .single
            .dead_acid
            .unwrap();
        assert_eq!(acid.kind, crate::layout::TerrainKind::Acid);
        assert_eq!(acid.radius_q32, 9 << 32);
        assert_eq!(acid.rounds, 1);
        assert_eq!(
            table
                .providers(&[9], "crawler")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::DeadEffect]
        );
    }

    /// A burrowing technology writes its numbers and hands its unit a
    /// burrow; one that takes its unit underground is refused by name.
    #[test]
    fn a_burrowing_technology_hands_its_unit_a_burrow() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let mut surface = empty_effect("burrowTechnologies");
        surface.burrow_amplify_damage_rate = vec![-1_717_986_918];
        surface.burrow_relieve_distance = vec![214_748_364_800];
        surface.speed_value = vec![3];
        let mut below = empty_effect("burrowTechnologies");
        below.burrow_enters_underground = true;
        below.burrow_amplify_damage_rate = vec![-1_717_986_918];
        below.burrow_relieve_distance = vec![214_748_364_800];
        let table = table_of(&[
            (9, "probe", "crawler", surface),
            (10, "below", "crawler", below),
        ]);
        assert_eq!(table.corrections(&[9], "crawler", 1).unwrap().len(), 1);
        assert_eq!(
            table.sources(&[9], "crawler").unwrap().single.burrow,
            Some(super::Burrow {
                amplify_damage_rate: vec![-1_717_986_918],
                relieve_distance: vec![50 << 32],
            })
        );
        assert!(
            table
                .corrections(&[10], "crawler", 1)
                .unwrap_err()
                .to_string()
                .contains("underground")
        );
    }

    /// A loose-formation technology writes its numbers and hands its unit's
    /// motion a radius change.
    #[test]
    fn a_loose_formation_technology_hands_its_unit_a_radius_change() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("crawler", "rVORadiusChangeTechnologyTechDatas", |effect| {
            effect.rvo_move_radius = 14_602_888_806;
            effect.rvo_near_target_threshold = 107_374_182_400;
            effect.life_rate = vec![-1_717_986_918];
        });
        assert_eq!(table.corrections(&[9], "crawler", 1).unwrap().len(), 1);
        assert_eq!(
            table
                .sources(&[9], "crawler")
                .unwrap()
                .single
                .rvo_radius_change,
            Some(super::RvoRadiusChange {
                move_radius_q32: 14_602_888_806,
                near_target_threshold_q32: 25 << 32,
            })
        );
        assert_eq!(
            table
                .providers(&[9], "crawler")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::RvoRadiusChange]
        );
    }

    /// A repair technology hands its unit what it repairs with, and one that
    /// repairs targets beside units is refused.
    #[test]
    fn a_repair_technology_hands_its_unit_a_repair() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let mut units = empty_effect("recoveryTechDatas");
        units.repair_life = vec![500, 1000];
        units.repair_interval = 12_884_901_888;
        units.repair_range = 429_496_729_600;
        units.repair_only_mech = true;
        units.repair_air = true;
        let mut towers = empty_effect("recoveryTechDatas");
        towers.repair_life = vec![500];
        towers.repair_interval = 12_884_901_888;
        towers.repair_range = 429_496_729_600;
        let table = table_of(&[
            (9, "probe", "typhoon", units),
            (10, "towers", "typhoon", towers),
        ]);
        assert_eq!(
            table.sources(&[9], "typhoon").unwrap().single.repair,
            Some(super::Repair {
                life: vec![500, 1000],
                max_life_rate_q32: 0,
                interval_q32: 3 << 32,
                range_q32: 100 << 32,
                enemies: false,
                air: true,
            })
        );
        assert_eq!(
            table
                .providers(&[9], "typhoon")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::Repair]
        );
        assert!(table.corrections(&[10], "typhoon", 1).is_err());
    }

    /// A kill-explosion technology hands its unit what it sets off, and
    /// refuses an explosion of its extra skills or of a fraction of a space
    /// unit.
    #[test]
    fn a_kill_explosion_technology_hands_its_unit_an_explosion() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let mut valid = empty_effect("killExplosionTechDatas");
        valid.kill_explosion_range = 51_539_607_552;
        valid.kill_explosion_hits_allies = true;
        valid.kill_explosion_buffed = true;
        valid.main_skill_effect = true;
        valid.kill_explosion_damage = vec![115];
        let mut extras = empty_effect("killExplosionTechDatas");
        extras.kill_explosion_range = 51_539_607_552;
        extras.main_skill_effect = true;
        extras.extra_skill_effect = true;
        extras.kill_explosion_damage = vec![115];
        let mut fraction = empty_effect("killExplosionTechDatas");
        fraction.kill_explosion_range = 1;
        fraction.main_skill_effect = true;
        fraction.kill_explosion_damage = vec![115];
        let table = table_of(&[
            (9, "probe", "typhoon", valid),
            (10, "extras", "typhoon", extras),
            (11, "fraction", "typhoon", fraction),
        ]);
        assert_eq!(
            table
                .sources(&[9], "typhoon")
                .unwrap()
                .single
                .kill_explosion,
            Some(super::KillExplosion {
                damage: vec![115],
                range: 12_000,
                chains: false,
                hits_allies: true,
                buffed: true,
                can_disable: true,
            })
        );
        assert_eq!(
            table
                .providers(&[9], "typhoon")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::KillExplosion]
        );
        assert!(table.corrections(&[10], "typhoon", 1).is_err());
        assert!(table.corrections(&[11], "typhoon", 1).is_err());
    }

    /// A fire-extinguisher technology hands its unit the terrain it clears.
    #[test]
    fn a_fire_extinguisher_technology_hands_its_unit_what_it_clears() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("hound", "clearRangeItemTechDatas", |effect| {
            effect.clear_radius = 40;
            effect.clear_range_item_types = vec![0, 3, 2];
        });
        assert_eq!(
            table
                .sources(&[9], "hound")
                .unwrap()
                .single
                .clear_range_item,
            Some(super::ClearRangeItem {
                radius: 40,
                kinds: vec![
                    crate::layout::TerrainKind::Fire,
                    crate::layout::TerrainKind::Acid,
                    crate::layout::TerrainKind::Fog,
                ],
            })
        );
        assert_eq!(
            table
                .providers(&[9], "hound")
                .into_keys()
                .collect::<Vec<_>>(),
            [super::EffectProvider::ClearRangeItem]
        );
    }

    /// A dead-line technology answers the line at its unit's level, the
    /// first at level one and the last past its list.
    #[test]
    fn a_dead_line_technology_reads_its_line_by_level() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("mustang", "deadLineTechDatas", |effect| {
            effect.dead_line_ignores_shield = true;
            effect.damage_rate = vec![-1_503_238_553];
            effect.dead_line_value = vec![320, 520, 720];
        });
        let line = |level| table.dead_line(&[9], "mustang", level).unwrap();
        assert_eq!(
            line(1),
            Some(super::DeadLine {
                life: 320,
                ignores_shield: true,
            })
        );
        assert_eq!(line(3).map(|line| line.life), Some(720));
        assert_eq!(line(9).map(|line| line.life), Some(720));
        assert_eq!(table.dead_line(&[9], "rhino", 1).unwrap(), None);
        assert_ne!(
            table.corrections(&[9], "mustang", 1).unwrap().as_slice(),
            []
        );
    }

    /// A technology of a list whose mechanism is not here is refused by name
    /// and kind, numbers and all.
    #[test]
    fn a_technology_that_does_more_than_numbers_is_refused() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = probe("wasp", "unreadTechnologies", |effect| {
            effect.damage_rate = vec![1];
        });
        let refused = table.corrections(&[9], "wasp", 1).unwrap_err().to_string();
        assert!(refused.contains("technology 9 (probe)"), "{refused}");
        assert!(refused.contains("unreadTechnologies"), "{refused}");
    }

    /// Best Partner hands the Vulcan a line of one Marksman at its level, and
    /// a line whose makes appear in a way not read is refused by name.
    #[test]
    fn a_production_technology_hands_its_unit_a_line() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let lines = table.production(&[1203], "vulcan").unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].unit_type_id, 2);
        assert!(lines[0].parent_level);
        assert_eq!(lines[0].offsets, vec![(25 << 32, -30 << 32)]);
        let probe = probe("vulcan", "supportUnitTechnologies", |effect| {
            effect.production = Some(SupportBlock {
                support_unit_id: 2,
                unit_level: 3,
                max_batch: 1,
                max_alive: 1,
                create_count_per_time: 1,
                start_time: 0,
                appear_type: 3,
                product_time: 0,
                max_create_count: 0,
                create_duration: 0,
                position_space: 1,
                unit_life_rate: 0,
                unit_damage_rate: 0,
                unit_attack_range_value: 0,
                intensify_mode: false,
                inherit_technology: true,
                positions: vec![SupportOffset { x: 0, z: 0 }],
            });
        });
        let refused = probe.production(&[9], "vulcan").unwrap_err().to_string();
        assert!(refused.contains("appearType"), "{refused}");
    }

    /// Machine Learning writes no correction, and doubles what its unit gains
    /// as the unit's own rate.
    #[test]
    fn machine_learning_rates_its_units_experience() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        assert_eq!(
            table
                .corrections(&[MACHINE_LEARNING], "vortex", 1)
                .unwrap()
                .as_slice(),
            []
        );
        let rate = table
            .experience_rate(&[MACHINE_LEARNING], "vortex", 1)
            .unwrap();
        assert_eq!(rate.add, 1 << 32);
        assert_eq!(rate.remaining, 1 << 32);
    }

    /// An armour technology writes its reduction at the unit's level, the
    /// last entry beyond its list, beside its life rate.
    #[test]
    fn an_armour_technology_reduces_by_the_units_level() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let written = table.corrections(&[ARMOR_ENHANCEMENT], "rhino", 1).unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].1.index, Index::MaxLife);
        for (level, reduction) in [(1, 60), (3, 180), (12, 540)] {
            let armour = table.armor(&[ARMOR_ENHANCEMENT], "rhino", level).unwrap();
            assert_eq!(armour.len(), 1);
            assert_eq!(armour[0].0, Channel::Unit);
            assert_eq!(armour[0].1.index, Index::ReduceDamage);
            assert_eq!(armour[0].1.correction, Correction::Value(reduction));
        }
        assert_eq!(
            table
                .armor(&[ARMOR_ENHANCEMENT], "marksman", 1)
                .unwrap()
                .as_slice(),
            []
        );
    }

    /// A search-target technology writes its metres into the skill's air
    /// range and air search offset and its rate into the air damage rate, and
    /// turns the unit's search to `DistanceIntensify`.
    #[test]
    fn aerial_specialization_writes_its_numbers_against_aircraft() {
        use crate::rules::UnitDomain::Air;
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let written = table
            .corrections(&[AERIAL_SPECIALIZATION], "marksman", 1)
            .unwrap()
            .into_iter()
            .map(|(channel, entry)| (channel, entry.index, entry.correction))
            .collect::<Vec<_>>();
        assert_eq!(
            written,
            [
                (
                    Channel::Skill,
                    Index::ScoreOffsetFor(Air),
                    Correction::Value(30_000)
                ),
                (
                    Channel::Skill,
                    Index::RangeAgainst(Air),
                    Correction::Value(30_000)
                ),
                (
                    Channel::Skill,
                    Index::DamageRateAgainst(Air),
                    Correction::Value(3_865_470_566)
                ),
            ]
        );
        assert!(
            table
                .main_skill(&[AERIAL_SPECIALIZATION], "marksman")
                .unwrap()
                .distance_intensify
        );
        assert!(
            !table
                .main_skill(&[AERIAL_SPECIALIZATION], "wasp")
                .unwrap()
                .distance_intensify
        );
    }

    /// An air-attack technology turns its unit's skill onto or off aircraft,
    /// its extra skills where its row says so, and writes its numbers.
    #[test]
    fn an_air_attack_technology_switches_and_writes_its_numbers() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let fang = table.main_skill(&[GRENADE_LAUNCHER], "fang").unwrap();
        assert_eq!(
            fang.air_attack,
            Some(super::AirAttack { extra_skills: true })
        );
        let indices = table
            .corrections(&[GRENADE_LAUNCHER], "fang", 1)
            .unwrap()
            .into_iter()
            .map(|(_, entry)| entry.index)
            .collect::<Vec<_>>();
        assert_eq!(
            indices,
            [
                Index::AttackRange,
                Index::SplashRange,
                Index::ProjectileSpeed
            ]
        );
        let arclight = table
            .main_skill(&[ANTI_AIRCRAFT_AMMUNITION], "arclight")
            .unwrap();
        assert_eq!(
            arclight.air_attack,
            Some(super::AirAttack {
                extra_skills: false
            })
        );
    }

    /// A damage-intensify technology writes its rate against one domain and
    /// nothing else: Ground Specialization's 2 on a Wasp's ground damage.
    #[test]
    fn ground_specialization_writes_its_ground_rate() {
        use crate::rules::UnitDomain::Ground;
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let written = table
            .corrections(&[GROUND_SPECIALIZATION], "wasp", 1)
            .unwrap()
            .into_iter()
            .map(|(channel, entry)| (channel, entry.index, entry.correction))
            .collect::<Vec<_>>();
        assert_eq!(
            written,
            [(
                Channel::Skill,
                Index::DamageRateAgainst(Ground),
                Correction::Value(2 << 32)
            )]
        );
    }

    /// A secondary-damage technology hands its unit's main skill its second
    /// damage and writes its numbers; one whose second damage disables
    /// technologies is refused by name.
    #[test]
    fn shockwave_hands_a_second_damage() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let shockwave = table.main_skill(&[SHOCKWAVE], "arclight").unwrap();
        assert_eq!(
            shockwave.secondary_damage,
            Some(super::SecondaryDamage {
                damage: 75,
                splash_radius: 30_000,
                hits_main_target: false,
                buffed: true,
            })
        );
        let written = table.corrections(&[SHOCKWAVE], "arclight", 1).unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].1.correction, Correction::Value(-5_000));
        // Electromagnetic Cloud's second damage deals nothing and writes its
        // buff through a source of its own, on the second damage's hit too.
        table
            .corrections(&[ELECTROMAGNETIC_CLOUD], "vortex", 1)
            .unwrap();
        let cloud = table.sources(&[ELECTROMAGNETIC_CLOUD], "vortex").unwrap();
        assert_eq!(cloud.buff_sources.len(), 1);
        assert_eq!(cloud.buff_sources[0].spec.id, 1031);
        assert!(cloud.buff_sources[0].on_second_damage);
        assert!(cloud.buff_sources[0].spec.disables_technology);
    }

    /// An interception technology hands its unit the interceptors it adds:
    /// the Mustang's one locks its main skill, and the War Factory's four
    /// leave it be.
    #[test]
    fn an_interception_technology_hands_its_unit_interceptors() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let mustang = table
            .sources(&[MISSILE_INTERCEPTION], "mustang")
            .unwrap()
            .interception;
        assert_eq!(mustang.len(), 1);
        assert_eq!((mustang[0].weapons, mustang[0].preemptive), (1, true));
        let interception = mustang[0].interception;
        assert_eq!(interception.attack, 21067);
        assert_eq!(
            (interception.prepare_ticks, interception.interval_ticks),
            (4, 8)
        );
        // `attackNum × 0.08` and `× 0.4`, each rate a hair under its value.
        assert_eq!((interception.decline, interception.lower), (1685, 8426));
        let war_factory = table.sources(&[3317], "war_factory").unwrap().interception;
        assert_eq!(
            (war_factory[0].weapons, war_factory[0].preemptive),
            (4, false)
        );
    }

    /// A buff technology hands its unit the buff it adds as the fight starts:
    /// Combat Evolvement's stacks every second, and Kinetic Charge's a metre
    /// of range for every 7 rolled, to 100.
    #[test]
    fn a_buff_technology_adds_a_stacking_buff() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let buffs = table
            .sources(&[COMBAT_EVOLVEMENT], "rhino")
            .unwrap()
            .buff_sources;
        assert_eq!(buffs.len(), 1);
        assert_eq!(buffs[0].spec.id, 8005);
        assert_eq!(buffs[0].spec.damage_rate, 193_273_528);
        assert_eq!(buffs[0].spec.max_life_rate, 107_374_182);
        assert_eq!(buffs[0].spec.step_q32, 1 << 32);
        assert!(buffs[0].stacking.is_some());
        assert_eq!(
            table
                .sources(&[COMBAT_EVOLVEMENT], "marksman")
                .unwrap()
                .buff_sources
                .as_slice(),
            []
        );
        let rolled = table
            .sources(&[KINETIC_CHARGE], "steel_ball")
            .unwrap()
            .buff_sources;
        let stacking = rolled[0].stacking.unwrap();
        assert_eq!(rolled[0].spec.attack_range_value, 1);
        assert_eq!(stacking.max, 100);
        assert_eq!(
            stacking.condition,
            crate::modifier::StackCondition::Distance {
                metres_q32: 7 << 32
            }
        );
    }

    /// Suppression Shots adds its buff on a hit, cutting the struck unit's
    /// range by 30%.
    #[test]
    fn a_buff_added_on_a_hit() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let shots = table
            .sources(&[SUPPRESSION_SHOTS], "void_eye")
            .unwrap()
            .buff_sources;
        assert_eq!(shots[0].trigger, crate::modifier::BuffTrigger::Hit);
        assert_eq!(shots[0].spec.id, 10301);
        assert_eq!(shots[0].spec.attack_range_rate, -1_288_490_188);
        assert!(shots[0].can_disable);
        let replicate = table.sources(&[REPLICATE], "crawler").unwrap().buff_sources;
        assert_eq!(replicate[0].trigger, crate::modifier::BuffTrigger::Hit);
        assert_eq!(
            replicate[0].summons,
            Some(crate::modifier::DeadSummon::SourceType)
        );
    }

    /// A buff technology of the update model `Each` keeps its buff on the
    /// units in reach: Mobile Power Station on its side's ground units within
    /// 100 m, Degeneration Beam on the enemies of either domain within 120 m,
    /// each to the unit's edge.
    #[test]
    fn a_buff_kept_on_the_units_around() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let table = TechnologyEffects::load().unwrap();
        let station = table
            .sources(&[MOBILE_POWER_STATION], "vortex")
            .unwrap()
            .buff_sources;
        let crate::modifier::BuffTrigger::Around(reach) = station[0].trigger else {
            panic!("Mobile Power Station keeps its buff on the units around");
        };
        assert_eq!(station[0].spec.id, 10001);
        assert_eq!(reach.range_q32, 100 << 32);
        assert!(reach.domains.ground && !reach.domains.air);
        assert!(reach.target_radius);
        let targets = reach.targets;
        assert!(!targets.itself && targets.own_others && !targets.opponents);
        assert_eq!(station[0].exclude_mechs, vec![31]);
        let beam = table
            .sources(&[DEGENERATION_BEAM], "wraith")
            .unwrap()
            .buff_sources;
        let crate::modifier::BuffTrigger::Around(reach) = beam[0].trigger else {
            panic!("Degeneration Beam keeps its buff on the units around");
        };
        assert_eq!(beam[0].spec.move_speed_rate, -1_717_986_918);
        assert_eq!(reach.range_q32, 120 << 32);
        assert!(reach.domains.ground && reach.domains.air);
        assert!(reach.targets.opponents && !reach.targets.itself);
    }
}
