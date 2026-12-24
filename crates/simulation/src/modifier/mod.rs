//! Pre-battle modifier assembly: translates officers, unit technologies,
//! equipment, and Energy Tower skills into overlay entries and provider sources
//! before combat begins.
//!
//! All pre-battle modifiers are compiled into the overlays resolved by
//! [`crate::data`]. [`effects`] maps shared attribute fields to overlay
//! entries; [`officers`], [`technologies`], [`equipment`], and
//! [`energy_tower`] decode their respective catalog tables;
//! `mechcore_document::targets` resolves targeting categories; and [`sources`]
//! holds non-numeric effect providers attached to units.

mod buffs;
mod effects;
mod energy_tower;
mod equipment;
mod officers;
mod providers;
mod sources;
mod technologies;

pub(crate) use effects::fixed_to_space;
pub(crate) use energy_tower::EnergyTowerSkillEffects;
pub(crate) use equipment::{
    EquipmentEffects, IMPORTANT_SOURCE, RELATED_SOURCE, SOURCE as EQUIPMENT_SOURCE,
};
pub(crate) use officers::{ContraptionRates, OfficerEffects};
pub(crate) use providers::EffectProvider;
pub(crate) use sources::{
    AllCycle, Arrival, AutoRecovery, BuffReach, BuffSource, BuffTrigger, Burrow, CarriedShield,
    DeadSummon, EnergyShield, EquipmentAirAttack, FlyTech, KillExplosion, LifeSteal, MeleeMode,
    MoveAbilityAttack, MoveAbilityRangeItem, ProductionLine, ReactiveArmor, RebirthFollow,
    RecoveryState, Repair, RvoRadiusChange, SiegeMode, StackCondition, Stealth, SweepIntensify,
    WreckageRecovery, current as current_source,
};
pub(crate) use technologies::{
    ARMOR_SOURCE, DeadLine, GroupPurpose, MAKE_SOURCE, MainSkill, MechGroup, SEARCH_TARGET_SOURCE,
    SOURCE as TECHNOLOGY_SOURCE, SecondaryDamage, SingleSources, TechnologyEffects,
    UnitInterception,
};
