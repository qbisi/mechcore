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
    /// Periodic self-recovery while damaged.
    AutoRecovery,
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
    /// Low-life stealth activation.
    StealthTech,
    /// Execute threshold on main-skill hits.
    DeadLine,
    /// Surfacing speed and post-surfacing attack empowerment.
    MoveAbilityAttackIntensify,
    /// Terrain spawned on movement ability transitions.
    MoveAbilityRangeItem,
    /// Linked unit group (damage sharing or group damage scaling).
    MechGroup,
    /// Carried battlefield barrier shield.
    AdvancedEnergyShield,
    /// Damage reduction on the first incoming hits.
    ReactiveArmor,
    /// Stationary siege-mode stat buffs.
    SiegeMode,
    /// Ground fire left by main-skill hits.
    FireIntensify,
    /// Healing when recently struck enemies die.
    WreckageRecovery,
    /// Dynamic RVO collision radius expansion while far from target.
    RvoRadiusChange,
    /// Periodic clearing of nearby ground terrain effects.
    ClearRangeItem,
    /// Area explosion triggered when the unit kills an enemy.
    KillExplosion,
    /// Periodic healing of nearby units.
    Repair,
    /// Burrowed damage reduction and proximity unburrow.
    Burrow,
    /// Ground/air domain toggle and landing transition.
    FlyTech,
    /// Immunity to specific buff effect categories.
    IgnoreBuff,
    /// Target-priority override (such as highest current life first).
    SkillSearchTarget,
    /// Percentage-of-target-life bonus damage per hit.
    AdditionalDamage,
    /// Chained hit jumping between nearby targets.
    IterationHit,
    /// Dynamic cloaking movement ability.
    MoveAbilityDynamic,
    /// Shield spawning after a threshold number of attacks.
    SpawnAdvancedShield,
    /// Ammunition-limited transition into melee mode.
    MeleeMode,
}

impl EffectProvider {
    /// Canonical deterministic order in which providers are activated,
    /// deactivated, and switched on a unit.
    pub(crate) const ALL: [Self; 37] = [
        Self::InterceptMissile,
        Self::StealthTech,
        Self::MechGroup,
        Self::SiegeMode,
        Self::ReactiveArmor,
        Self::WreckageRecovery,
        Self::Burrow,
        Self::Repair,
        Self::LifeSteal,
        Self::AutoRecovery,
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
        Self::MoveAbilityAttackIntensify,
        Self::MoveAbilityRangeItem,
        Self::AdvancedEnergyShield,
        Self::FireIntensify,
        Self::RvoRadiusChange,
        Self::ClearRangeItem,
        Self::KillExplosion,
        Self::FlyTech,
        Self::IgnoreBuff,
        Self::SkillSearchTarget,
        Self::AdditionalDamage,
        Self::IterationHit,
        Self::MoveAbilityDynamic,
        Self::SpawnAdvancedShield,
        Self::MeleeMode,
    ];
}
