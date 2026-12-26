//! Effect providers registered by technologies and switched when technology
//! suppression (EMP) toggles on a unit.
//!
//! When technologies are disabled on a unit, each disableable technology's
//! numeric overlay corrections are removed and each non-numeric provider in
//! [`EffectProvider`] disables its corresponding mechanism; re-enabling
//! restores both in deterministic provider order.

/// Non-numeric effect provider toggled alongside overlay corrections when a
/// unit's technologies are disabled or re-enabled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EffectProvider {
    /// Hit-based lifesteal healing.
    LifeSteal,
    /// Unit-bound personal energy shield.
    EnergyShield,
    /// Sweep skill dimension and direction modifiers.
    SweepSkillIntensify,
    /// Flat incoming damage reduction (armor).
    ArmorStrengthen,
    /// Domain-specific range bonuses and distance-intensified targeting.
    SearchTargetSpecific,
    /// Air-targeting toggle.
    AirAttack,
    /// Secondary splash damage around main-skill hits.
    SecondaryDamageIntensify,
    /// Triggered buff and buff-terrain emitter.
    Buff,
    /// Unit-mounted missile interception.
    InterceptMissile,
    /// Continuous support-unit production line.
    SupportUnit,
    /// On-death triggers (summon, rebirth, acid pool, explosion).
    DeadEffect,
    /// Unit summoning triggered by movement ability transitions.
    MoveAbilitySummon,
    /// Extra weapon skill attachment.
    ExtraSkill,
    /// Execute threshold on main-skill hits.
    DeadLine,
    /// Terrain spawned on movement ability transitions.
    MoveAbilityRangeItem,
    /// Linked unit group (damage sharing or group damage scaling).
    MechGroup,
    /// Carried battlefield barrier shield.
    AdvancedEnergyShield,
    /// Ground fire left by main-skill hits.
    FireIntensify,
    /// Dynamic RVO collision radius expansion while far from target.
    RvoRadiusChange,
    /// Ordered callbacks for skill hits attributed to the owner as kills.
    FsmLethalHit,
    /// Immunity to specific buff effect categories.
    IgnoreBuff,
    /// Target-priority override (such as highest current life first).
    SkillSearchTarget,
    /// Percentage-of-target-life bonus damage per hit.
    AdditionalDamage,
    /// Chained hit jumping between nearby targets.
    IterationHit,
    /// Ordered main-skill hit callbacks for declarative machines.
    FsmMainHit,
    /// Ammunition-limited transition into melee mode.
    MeleeMode,
    /// Declarative `ModPack` `behaviors_v1` finite-state machine.
    Fsm,
}

impl EffectProvider {
    /// Canonical deterministic order in which providers are activated,
    /// deactivated, and switched on a unit.
    pub(crate) const ALL: [Self; 27] = [
        Self::InterceptMissile,
        Self::MechGroup,
        Self::LifeSteal,
        Self::EnergyShield,
        Self::SweepSkillIntensify,
        Self::ArmorStrengthen,
        Self::SearchTargetSpecific,
        Self::AirAttack,
        Self::SecondaryDamageIntensify,
        Self::Buff,
        Self::SupportUnit,
        Self::DeadEffect,
        Self::MoveAbilitySummon,
        Self::ExtraSkill,
        Self::DeadLine,
        Self::MoveAbilityRangeItem,
        Self::AdvancedEnergyShield,
        Self::FireIntensify,
        Self::RvoRadiusChange,
        Self::FsmLethalHit,
        Self::IgnoreBuff,
        Self::SkillSearchTarget,
        Self::AdditionalDamage,
        Self::IterationHit,
        Self::FsmMainHit,
        Self::MeleeMode,
        Self::Fsm,
    ];
}
