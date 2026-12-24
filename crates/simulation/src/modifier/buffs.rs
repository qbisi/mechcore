//! Buff-source decoding shared by equipment and unit technologies.
//!
//! Translates catalog buff trigger codes, target masks, probability, periodic
//! cycle parameters, stacking rules, and optional hit-spawned terrains into
//! [`BuffSource`] values. Supported triggers are combat start, outgoing hit,
//! incoming hit, and taking damage.

pub(crate) use mechcore_document::build_catalog::{BuffBlock, CycleBlock, RangeItemBlock};

use super::sources::{
    AllCycle, BuffReach, BuffSource, BuffTargets, BuffTrigger, DeadSummon, StackCondition, Stacking,
};
use crate::{
    layout::{SkillBuff, TerrainSpec},
    rules::{AttackTargets, BuffSpec},
};

/// Additive stack reset conditions: none (0) or reset on projectile hit (1).
const NO_RESET: i32 = 0;
const RESET_ON_HIT: i32 = 1;

/// Target attack-distance filter: any (0), melee only (1), or ranged only (2).
const NO_DISTANCE_TYPE: i32 = 0;
const MELEE: i32 = 1;
const REMOTE: i32 = 2;

/// Buff trigger listener codes: outgoing hit (0), combat start (1), incoming
/// hit (2), and taking life damage (3).
const HIT: i32 = 0;
const FIGHT_START: i32 = 1;
const GET_DAMAGE: i32 = 3;

/// Buff trigger listener code for receiving an enemy hit.
const BE_HIT: i32 = 2;

/// Terrain kind code for acid pools.
const ACID: i32 = 3;

/// Target filter code for the owning unit itself.
const MECH_UNIT: i32 = 1;

/// Target filter codes for other friendly units on the same team, allied teams,
/// and enemy units.
const OTHER_SELF_UNITS: i32 = 2;
const FRIEND_UNITS: i32 = 3;
const OPPONENT_UNITS: i32 = 4;

/// Cycle update model 0: tracks delay and interval globally across targets.
const ALL: i32 = 0;

/// Cycle update model 1: continuously maintains the buff on every unit in reach.
const EACH: i32 = 1;

/// Target domain filter codes: ground (0), air (1), or both (2).
const GROUND: i32 = 0;
const AIR: i32 = 1;
const BOTH: i32 = 2;

/// Additive stacking condition 1: gain one stack per periodic step.
const STACK_BY_TIME: i32 = 1;

/// Additive stacking condition 2: gain one stack per configured distance moved.
const STACK_BY_DISTANCE: i32 = 2;

/// Compiles a buff source specification into a [`BuffSource`], validating its
/// trigger, targeting, cycle, stacking, and optional terrain rules.
///
/// - Combat-start triggers under update model `ALL` apply after `delay` and
///   every `interval` (either to self alone when targeting only `MECH_UNIT`, or
///   to units in reach). Under `EACH`, the aura continuously applies to units
///   in reach without reading `delay` or `interval`.
/// - Outgoing-hit triggers apply directly to struck targets without evaluating
///   target-reach filters.
/// - Life-damage triggers apply to the owning unit itself when targeting only
///   `MECH_UNIT`.
/// - Stacking buffs are supported for time-based or distance-based stacking
///   when all stacked rates are non-negative (enhancements sum linearly with
///   stack count).
pub(crate) fn buff_source(
    who: &str,
    (trigger, targets, probability): (Option<i32>, &[i32], Option<i64>),
    cycle: &CycleBlock,
    can_disable: bool,
    source_special: &[String],
    (buff, range_item): (Option<&BuffBlock>, Option<&RangeItemBlock>),
) -> std::result::Result<BuffSource, String> {
    let Some(buff) = buff else {
        return Err(format!("{who} names no buff"));
    };
    let trigger = match trigger {
        Some(FIGHT_START) if cycle.update_model == EACH => {
            BuffTrigger::Around(reach(who, targets, cycle)?)
        }
        // Global cycle: targets self alone when `targets == [MECH_UNIT]`, or
        // units within reach otherwise.
        Some(FIGHT_START) if cycle.update_model == ALL => BuffTrigger::All(AllCycle {
            delay_q32: cycle.delay,
            interval_q32: cycle.interval,
            reach: if targets == [MECH_UNIT] {
                None
            } else {
                Some(reach(who, targets, cycle)?)
            },
        }),
        Some(HIT) if cycle.update_model != EACH && cycle.interval == 0 && cycle.delay == 0 => {
            BuffTrigger::Hit
        }
        Some(GET_DAMAGE) if targets == [MECH_UNIT] => BuffTrigger::Damaged,
        Some(BE_HIT) if targets == [OPPONENT_UNITS] => BuffTrigger::BeHit,
        Some(FIGHT_START) => {
            return Err(format!(
                "{who} adds its buff under BuffTargetUpdateModel {}, and only All and Each are \
                 read",
                cycle.update_model
            ));
        }
        _ => {
            return Err(format!(
                "{who} adds its buff on BuffTechListener {trigger:?} to {targets:?}, and only \
                 the fight's start, a hit, the unit's being hit and its own losing life are \
                 read"
            ));
        }
    };
    let Some(probability) = probability else {
        return Err(format!("{who} names no probability"));
    };
    if !source_special.is_empty() {
        return Err(format!(
            "{who} sets {}, which no mechanism here reads",
            source_special.join(", ")
        ));
    }
    if !buff.special.is_empty() {
        return Err(format!(
            "{who} adds buff {} ({}), which sets {}, and no mechanism here reads it on a \
             source's buff",
            buff.id,
            buff.name,
            buff.special.join(", ")
        ));
    }
    if buff.life_change_rate > 0 {
        return Err(format!(
            "{who} adds buff {} ({}), which heals, and a buff's healing is not measured",
            buff.id, buff.name
        ));
    }
    let stacking = stacking(who, buff)?;
    Ok(BuffSource {
        spec: BuffSpec::from_buff_block(buff),
        mech_unit_owned: false,
        stacking,
        summons: summons(who, buff)?,
        probability: convert_probability(probability),
        range_item: range_item
            .map(|item| range_item_terrain(who, item, trigger))
            .transpose()?,
        trigger,
        can_disable,
        on_second_damage: false,
        exclude_mechs: buff.exclude_mechs.clone(),
    })
}

/// Builds a guaranteed on-hit [`BuffSource`] for a secondary-damage technology
/// whose secondary splash also applies an EMP/debuff to struck enemies.
pub(crate) fn second_damage_buff_source(
    who: &str,
    buff: &BuffBlock,
    can_disable: bool,
) -> std::result::Result<BuffSource, String> {
    let mut source = buff_source(
        who,
        (Some(HIT), &[OPPONENT_UNITS], Some(1 << 32)),
        &CycleBlock::default(),
        can_disable,
        &[],
        (Some(buff), None),
    )?;
    source.on_second_damage = true;
    Ok(source)
}

/// Validates and decodes additive stacking parameters for a buff block.
fn stacking(who: &str, buff: &BuffBlock) -> std::result::Result<Option<Stacking>, String> {
    if !buff.additive_effect {
        return Ok(None);
    }
    let condition = match buff.additive_condition {
        STACK_BY_TIME => Some(StackCondition::Time),
        STACK_BY_DISTANCE if buff.additive_condition_param > 0 => Some(StackCondition::Distance {
            metres_q32: buff.additive_condition_param,
        }),
        _ => None,
    };
    let lowers = [
        buff.amplify_damage_rate,
        buff.damage_rate,
        buff.speed_rate,
        buff.attack_range_value,
        buff.attack_range_rate,
        buff.extra_attack_range_rate,
        buff.max_life_rate,
    ]
    .iter()
    .any(|rate| *rate < 0);
    // Reset-on-hit stacking resets whenever the unit's projectile deals damage.
    let resets_on_projectile_hit = match buff.additive_reset_condition {
        NO_RESET => false,
        RESET_ON_HIT if buff.max_life_rate == 0 => true,
        other => {
            return Err(format!(
                "{who} adds buff {} ({}), which resets its stack on \
                 BuffEffectAdditiveResetCondition {other} or holds a life rate, and only a \
                 reset on projectile damage for a buff with no life rate is read",
                buff.id, buff.name
            ));
        }
    };
    match condition {
        Some(condition) if buff.step_time > 0 && !lowers => Ok(Some(Stacking {
            max: buff.max_additive_stack,
            condition,
            resets_on_projectile_hit,
        })),
        _ => Err(format!(
            "{who} adds buff {} ({}), which stacks on condition {} or lowers what it stacks, \
             and only a stack by time or distance raising what it writes is read",
            buff.id, buff.name, buff.additive_condition
        )),
    }
}

/// Builds the acid terrain left by an on-hit buff source; fails closed for
/// non-hit triggers, non-acid terrains, or unsupported terrain buff fields.
fn range_item_terrain(
    who: &str,
    item: &RangeItemBlock,
    trigger: BuffTrigger,
) -> std::result::Result<TerrainSpec, String> {
    if trigger != BuffTrigger::Hit {
        return Err(format!(
            "{who} leaves a range item on a trigger other than a hit, which leaves none"
        ));
    }
    if item.kind != ACID {
        return Err(format!(
            "{who} leaves a range item of RangeItemType {}, and only an acid is read",
            item.kind
        ));
    }
    acid_terrain(who, (item.range, item.life, item.rounds), &item.buff)
}

/// Validates a buff block for use inside a buff-applying terrain (acid/sand
/// fog) and converts it into a tick-resolved [`crate::layout::SkillBuff`].
pub(crate) fn terrain_skill_buff(
    who: &str,
    buff: &BuffBlock,
) -> std::result::Result<crate::layout::SkillBuff, String> {
    let unread = [
        ("damageChangeRate", buff.damage_rate != 0),
        ("maxLifeChangeRate", buff.max_life_rate != 0),
        ("isAdditiveEffect", buff.additive_effect),
        ("summonUnitID", buff.summon_unit != 0),
        ("disableRecover", buff.disable_recover),
        ("a heal", buff.life_change_rate > 0),
    ]
    .into_iter()
    .filter_map(|(field, set)| set.then_some(field))
    .chain(buff.special.iter().map(String::as_str))
    .collect::<Vec<_>>();
    if !unread.is_empty() {
        return Err(format!(
            "{who} leaves a terrain whose buff {} ({}) sets {}, which a terrain's buff here does \
             not write",
            buff.id,
            buff.name,
            unread.join(", ")
        ));
    }
    SkillBuff::from_spec(who, BuffSpec::from_buff_block(buff)).map_err(|error| error.to_string())
}

pub(crate) fn acid_terrain(
    who: &str,
    (range, life, rounds): (i64, i64, i32),
    buff: &BuffBlock,
) -> std::result::Result<TerrainSpec, String> {
    let skill_buff = terrain_skill_buff(who, buff)?;
    crate::layout::buff_item_terrain(who, (range, life, rounds), skill_buff)
        .map_err(|error| error.to_string())
}

/// Converts a Q32.32 probability into truncated whole thousandths
/// (`(raw * 1000) >> 32`), so a catalog value slightly below 0.35 yields 349.
fn convert_probability(raw: i64) -> i32 {
    let thousandths = (i128::from(raw) * 1000) >> 32;
    i32::try_from(thousandths).unwrap_or(if thousandths < 0 { i32::MIN } else { i32::MAX })
}

/// Decodes an optional on-death summon attached to a buff (positive unit ID or
/// negative/source-type marker). Level-inheriting summons fail closed.
fn summons(who: &str, buff: &BuffBlock) -> std::result::Result<Option<DeadSummon>, String> {
    if buff.summon_unit == 0 {
        return Ok(None);
    }
    let summon = if buff.summon_unit < 1 {
        DeadSummon::SourceType
    } else {
        DeadSummon::Unit(buff.summon_unit)
    };
    if buff.summon_level_inherit && buff.summon_unit > 0 {
        return Err(format!(
            "{who} adds buff {} ({}), whose summon takes its adder's level, which is not read",
            buff.id, buff.name
        ));
    }
    Ok(Some(summon))
}

/// The units in reach a source's controller gives its buff, of the target
/// types it names.
fn reach(who: &str, targets: &[i32], cycle: &CycleBlock) -> std::result::Result<BuffReach, String> {
    if cycle.self_radius {
        return Err(format!(
            "{who} measures its reach from its unit's edge (isDistanceCalculateSelfRadius), \
             whose radius is not measured"
        ));
    }
    let melee = match cycle.distance_type {
        NO_DISTANCE_TYPE => None,
        MELEE => Some(true),
        REMOTE => Some(false),
        other => {
            return Err(format!(
                "{who} reaches only units of DamageDistanceType {other}"
            ));
        }
    };
    let mut named = BuffTargets::default();
    for &target in targets {
        match target {
            MECH_UNIT => named.itself = true,
            OTHER_SELF_UNITS => named.own_others = true,
            // Allied non-self teams do not exist in 1v1 combat.
            FRIEND_UNITS => {}
            OPPONENT_UNITS => named.opponents = true,
            other => {
                return Err(format!(
                    "{who} adds its buff to TargetType {other}, and only units are read"
                ));
            }
        }
    }
    let domains = match cycle.fly_type {
        GROUND => AttackTargets {
            ground: true,
            air: false,
        },
        AIR => AttackTargets {
            ground: false,
            air: true,
        },
        BOTH => AttackTargets {
            ground: true,
            air: true,
        },
        other => return Err(format!("{who} reaches AttackTargetType {other}")),
    };
    Ok(BuffReach {
        range_q32: cycle.range,
        domains,
        target_radius: cycle.target_radius,
        targets: named,
        melee,
    })
}

#[cfg(test)]
mod tests {
    use super::convert_probability;

    #[test]
    fn a_chance_is_truncated_to_thousandths() {
        // The raw values the Ignites' tables write for 0.35, 0.14 and 0.7,
        // each just short of the decimal, and a certainty.
        assert_eq!(convert_probability(1_503_238_553), 349);
        assert_eq!(convert_probability(601_295_421), 139);
        assert_eq!(convert_probability(3_006_477_107), 699);
        assert_eq!(convert_probability(1 << 32), 1000);
    }
}
