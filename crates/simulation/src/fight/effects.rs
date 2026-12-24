//! Lifecycle dispatch for unit effect providers across battle start,
//! activation, deactivation, and technology disable/enable transitions.
//!
//! Each lifecycle hook iterates [`EffectProvider::ALL`] in deterministic order
//! and dispatches to the owning subsystem (registering, removing, or toggling
//! the unit when it carries that modifier). Stateless providers whose sources
//! are read directly from placement data during combat are no-ops here.

use super::*;
use crate::modifier::EffectProvider;

impl Simulation {
    /// Initializes effect providers at battle start for all non-travelling
    /// units; travelling units activate upon arrival ([`Self::active_effect`]).
    pub(in crate::fight) fn enter_effects_fight(&mut self) {
        for provider in EffectProvider::ALL {
            match provider {
                EffectProvider::InterceptMissile => self.activate_interceptions(),
                EffectProvider::StealthTech => self.enter_stealth_fight(),
                EffectProvider::MechGroup => self.start_groups(),
                EffectProvider::ReactiveArmor => self.enter_reactive_armor_fight(),
                EffectProvider::WreckageRecovery => self.enter_wreckage_fight(),
                EffectProvider::Burrow => self.enter_burrow_fight(),
                EffectProvider::Repair => self.enter_repair_fight(),
                EffectProvider::AutoRecovery => {
                    // Auto-recovery orders initial units by `(z_q32, x_q32, unit_id)`.
                    let mut units = self
                        .units_in_update_order()
                        .into_iter()
                        .filter(|unit| !self.actors[unit].travelling)
                        .collect::<Vec<_>>();
                    units.sort_by_key(|unit| {
                        let actor = &self.actors[unit];
                        (actor.z_q32, actor.x_q32, *unit)
                    });
                    for unit in units {
                        self.add_auto_recovery(unit);
                    }
                }
                EffectProvider::FlyTech => self.enter_fly_fight(),
                EffectProvider::IgnoreBuff => self.enter_ignore_buff_fight(),
                EffectProvider::SkillSearchTarget => self.enter_life_priority_fight(),
                EffectProvider::MoveAbilityDynamic => self.enter_cloak_fight(),
                // Siege mode enters separately after initial attack intervals
                // are drawn (`Simulation::enter_siege_fight`).
                EffectProvider::SiegeMode
                | EffectProvider::LifeSteal
                | EffectProvider::EnergyShield
                | EffectProvider::SweepSkillIntensify
                | EffectProvider::ArmorStrengthen
                | EffectProvider::SearchTargetSpecific
                | EffectProvider::AirAttack
                | EffectProvider::SecondaryDamageIntensify
                | EffectProvider::Buff
                | EffectProvider::SupportUnit
                | EffectProvider::DeadEffect
                | EffectProvider::MoveAbilitySummon
                | EffectProvider::ExtraSkill
                | EffectProvider::DeadLine
                | EffectProvider::MoveAbilityAttackIntensify
                | EffectProvider::MoveAbilityRangeItem
                | EffectProvider::AdvancedEnergyShield
                | EffectProvider::FireIntensify
                | EffectProvider::RvoRadiusChange
                | EffectProvider::ClearRangeItem
                | EffectProvider::KillExplosion
                | EffectProvider::AdditionalDamage
                | EffectProvider::IterationHit
                | EffectProvider::SpawnAdvancedShield
                | EffectProvider::MeleeMode => {}
            }
        }
    }

    /// Activates all effect providers for `unit` upon landing, spawning, or
    /// reviving.
    pub(in crate::fight) fn active_effect(&mut self, unit: u64) -> Result<()> {
        for provider in EffectProvider::ALL {
            match provider {
                EffectProvider::InterceptMissile => self.activate_interception(unit),
                EffectProvider::StealthTech => self.add_stealth_unit(unit),
                EffectProvider::MechGroup => self.activate_group_unit(unit),
                EffectProvider::SiegeMode => self.add_siege_unit(unit)?,
                EffectProvider::ReactiveArmor => self.activate_reactive_armor(unit),
                EffectProvider::WreckageRecovery => self.add_wreckage_unit(unit),
                EffectProvider::Burrow => self.add_burrow_unit(unit),
                EffectProvider::Repair => self.add_repair_unit(unit),
                EffectProvider::FlyTech => self.add_fly_unit(unit),
                EffectProvider::IgnoreBuff => self.add_ignore_buff_unit(unit),
                EffectProvider::SkillSearchTarget => self.switch_life_priority(unit, true),
                EffectProvider::MoveAbilityDynamic => self.activate_cloak(unit),
                EffectProvider::Buff => self.activate_buff_cycles(unit),
                EffectProvider::SecondaryDamageIntensify => self.activate_secondary_damage(unit),
                EffectProvider::DeadEffect => {
                    self.actors
                        .get_mut(&unit)
                        .expect("actor identity is stable")
                        .dead_effects_active = true;
                }
                EffectProvider::SupportUnit => self.activate_production(unit),
                EffectProvider::AdvancedEnergyShield => self.activate_carried_shield(unit),
                EffectProvider::AutoRecovery => self.add_auto_recovery(unit),
                EffectProvider::MeleeMode => self.add_melee_owner(unit)?,
                EffectProvider::EnergyShield => {
                    if let Some(shield) = self
                        .actors
                        .get_mut(&unit)
                        .and_then(|actor| actor.shield.as_mut())
                    {
                        shield.open();
                    }
                }
                // The rest are read from the unit where the fight acts, which
                // passes over a unit still travelling or rising.
                EffectProvider::LifeSteal
                | EffectProvider::SweepSkillIntensify
                | EffectProvider::ArmorStrengthen
                | EffectProvider::SearchTargetSpecific
                | EffectProvider::AirAttack
                | EffectProvider::MoveAbilitySummon
                | EffectProvider::ExtraSkill
                | EffectProvider::DeadLine
                | EffectProvider::MoveAbilityAttackIntensify
                | EffectProvider::MoveAbilityRangeItem
                | EffectProvider::FireIntensify
                | EffectProvider::RvoRadiusChange
                | EffectProvider::ClearRangeItem
                | EffectProvider::KillExplosion
                | EffectProvider::AdditionalDamage
                | EffectProvider::IterationHit
                | EffectProvider::SpawnAdvancedShield => {}
            }
        }
        Ok(())
    }

    /// Deactivates all effect providers for `unit` upon death.
    pub(in crate::fight) fn deactive_effect(&mut self, unit: u64) -> Result<()> {
        for provider in EffectProvider::ALL {
            match provider {
                EffectProvider::MechGroup => self.deactivate_group_unit(unit),
                EffectProvider::SiegeMode => self.remove_siege_unit(unit)?,
                EffectProvider::WreckageRecovery => self.remove_wreckage_unit(unit),
                EffectProvider::Burrow => self.remove_burrow_unit(unit)?,
                EffectProvider::Repair => self.remove_repair_unit(unit),
                EffectProvider::AutoRecovery => self.remove_auto_recovery(unit),
                EffectProvider::FlyTech => self.remove_fly_unit(unit),
                EffectProvider::IgnoreBuff => self.switch_ignore_buff(unit, false),
                EffectProvider::SkillSearchTarget => self.switch_life_priority(unit, false),
                EffectProvider::MoveAbilityDynamic => self.deactivate_cloak(unit),
                EffectProvider::Buff => self.deactivate_buff_cycles(unit),
                EffectProvider::SecondaryDamageIntensify => self.deactivate_secondary_damage(unit),
                EffectProvider::DeadEffect => self.actors.get_mut(&unit).expect("actor identity is stable").dead_effects_active = false,
                EffectProvider::ReactiveArmor => self.remove_reactive_armor(unit),
                EffectProvider::AdvancedEnergyShield => self.deactivate_carried_shield(unit),
                // Every dead unit's interceptors are deactivated together,
                // after the summons the deaths make
                // (`Simulation::deactivate_dead_interceptions`).
                EffectProvider::InterceptMissile
                // A dead unit's stealth ends with it.
                | EffectProvider::StealthTech
                | EffectProvider::LifeSteal
                | EffectProvider::EnergyShield
                | EffectProvider::SweepSkillIntensify
                | EffectProvider::ArmorStrengthen
                | EffectProvider::SearchTargetSpecific
                | EffectProvider::AirAttack
                | EffectProvider::SupportUnit
                | EffectProvider::MoveAbilitySummon
                | EffectProvider::ExtraSkill
                | EffectProvider::DeadLine
                | EffectProvider::MoveAbilityAttackIntensify
                | EffectProvider::MoveAbilityRangeItem
                | EffectProvider::FireIntensify
                | EffectProvider::RvoRadiusChange
                | EffectProvider::ClearRangeItem
                | EffectProvider::KillExplosion
                | EffectProvider::AdditionalDamage
                | EffectProvider::IterationHit
                | EffectProvider::SpawnAdvancedShield
                | EffectProvider::MeleeMode => {}
            }
        }
        Ok(())
    }

    /// Enables or disables a single effect provider on `actor_id` when
    /// technologies toggle on or off (in addition to numeric stat overlays).
    ///
    /// - Armor, lifesteal, secondary-damage, dead-line, fire-intensify,
    ///   terrain-clear, kill-explosion, additional-damage, chain-hit, and
    ///   spawn-shield providers gate their callbacks on technology-disabled
    ///   status (and re-register hit-effect order on toggle where applicable).
    /// - Search-target-specific providers remove/restore range and score
    ///   offsets and revert/restore distance-intensified selection.
    /// - Extra-skill providers toggle `disabled` on technology-owned extra
    ///   skills (and joined main-group siblings) plus support-skill lines.
    /// - Self-sourced buffs are cleared on disable; periodic buff cycles
    ///   halt and restart from zero elapsed time on re-enable.
    /// - Stealth reveals the unit and marks it triggered on disable.
    /// - Mech-group providers remove/re-add the unit from/to team groups.
    /// - Carried battlefield shields deactivate preserving energy on disable
    ///   and reactivate with that energy on enable; personal energy shields
    ///   preserve their current energy ratio across disable/enable.
    /// - Reactive armor removes/restores its damage rate while preserving its
    ///   remaining hit counter.
    /// - Siege mode exits on the next update when disabled and does not
    ///   re-enter on enable.
    /// - Wreckage recovery unregisters hits on disable and registers fresh on
    ///   enable.
    /// - RVO radius change reverts to base inner radius while disabled and
    ///   resumes switching when re-enabled.
    /// - Dead effects detach on disable so death triggers no acid, summon, or
    ///   rebirth while disabled.
    /// - Auto-recovery and repair pause timers while disabled; missile
    ///   interceptors release locks and idle; sweep modifiers reset/reapply;
    ///   attack-count linkers withdraw overlays while still counting attacks;
    ///   underground fog/summon hooks detach/reattach; support production
    ///   keeps ticking without spawning while disabled; burrowing surfaces
    ///   and pauses updates until re-enabled.
    /// - Air-attack numeric flags toggle with common stat corrections; melee
    ///   mode ignores technology disabling.
    #[allow(
        clippy::too_many_lines,
        reason = "one dispatch mirrors each provider's typed DisableEffect/EnableEffect"
    )]
    pub(in crate::fight) fn switch_provider(
        &mut self,
        actor_id: u64,
        provider: EffectProvider,
        on: bool,
    ) -> Result<()> {
        // Providers that unregister and re-append their hit-effect callbacks
        // on disable/enable. FireIntensify only guards its callback directly.
        // Buff unregisters/re-registers all of its controllers together in
        // source order, keeping them a single contiguous block in this list.
        if matches!(
            provider,
            EffectProvider::Buff
                | EffectProvider::LifeSteal
                | EffectProvider::AdditionalDamage
                | EffectProvider::IterationHit
                | EffectProvider::KillExplosion
                | EffectProvider::SpawnAdvancedShield
        ) {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            for order in actor.skills.hit_provider_orders_mut() {
                order.retain(|registered| *registered != provider);
                if on {
                    order.push(provider);
                }
            }
        }
        match provider {
            // Toggle every extra skill owned by a disabled technology (including
            // grouped siblings and extra skills joined into the main skill group).
            EffectProvider::ExtraSkill => {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                let switched = &actor.placement.effects.technology_disable.sources;
                let mut support_skills = Vec::new();
                for extra in &mut actor.skills.extras {
                    if switched.iter().any(|source| source.technology == extra.rules.technology) {
                        if extra.skill.kind == SkillKind::Support {
                            support_skills.push(extra.rules.technology);
                        }
                        extra.skill.disabled = !on;
                        for sibling in extra.skill.siblings_mut() {
                            sibling.disabled = !on;
                        }
                    }
                }
                let main = &mut actor.skills.main;
                for slot in 1..main.group_size() {
                    if main
                        .joined(slot)
                        .is_some_and(|joined| switched.iter().any(|source| source.technology == joined.technology))
                    {
                        main.sibling_mut(slot).disabled = !on;
                    }
                }
                for technology in support_skills {
                    self.switch_support_skill_line(actor_id, technology, on);
                }
            }
            EffectProvider::StealthTech => self.switch_stealth(actor_id, on),
            EffectProvider::MechGroup => self.switch_group_unit(actor_id, on),
            EffectProvider::AdvancedEnergyShield => self.switch_carried_shield(actor_id, on),
            EffectProvider::RvoRadiusChange => self.switch_rvo_radius_change(actor_id, on),
            EffectProvider::Repair => self.switch_repair(actor_id, on),
            EffectProvider::WreckageRecovery => {
                if on {
                    self.add_wreckage_unit(actor_id);
                } else {
                    self.remove_wreckage_unit(actor_id);
                }
            }
            EffectProvider::FlyTech => self.switch_fly(actor_id, on),
            EffectProvider::IgnoreBuff => self.switch_ignore_buff(actor_id, on),
            EffectProvider::SkillSearchTarget => self.switch_life_priority(actor_id, on),
            EffectProvider::MoveAbilityDynamic => self.switch_cloak(actor_id, on),
            EffectProvider::AutoRecovery => self.switch_auto_recovery(actor_id, on),
            EffectProvider::EnergyShield => self.switch_energy_shield(actor_id, on),
            EffectProvider::SweepSkillIntensify => self.switch_sweep(actor_id, on),
            EffectProvider::InterceptMissile => self.switch_unit_interception(actor_id, on),
            EffectProvider::MoveAbilityRangeItem => self.switch_sand_fog(actor_id, on),
            EffectProvider::SupportUnit => self.switch_production(actor_id, on),
            EffectProvider::MoveAbilitySummon => self.switch_surfacing_line(actor_id, on),
            EffectProvider::MoveAbilityAttackIntensify => self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .switch_attack_count(on),
            EffectProvider::Buff => {
                self.switch_buff_cycles(actor_id, on);
                self.actors.get_mut(&actor_id).expect("actor identity is stable")
                    .secondary_buff_origin_registered = on;
            }
            EffectProvider::SecondaryDamageIntensify => {
                if on {
                    self.activate_secondary_damage(actor_id);
                } else {
                    self.deactivate_secondary_damage(actor_id);
                }
            }
            EffectProvider::DeadEffect => self.actors.get_mut(&actor_id).expect("actor identity is stable").dead_effects_active = on,
            EffectProvider::ReactiveArmor => self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .switch_reactive_armor(on),
            EffectProvider::SiegeMode => {
                if !on {
                    self.end_siege_mode(actor_id);
                }
            }
            EffectProvider::Burrow => return self.switch_burrow(actor_id, on),
            // Remaining providers check technology-disabled state at use site
            // or are handled via numeric overlay corrections (such as air
            // attack flags and self-sourced buffs cleared when the disabling
            // buff enters).
            EffectProvider::AirAttack
            | EffectProvider::LifeSteal
            | EffectProvider::ArmorStrengthen
            | EffectProvider::SearchTargetSpecific
            | EffectProvider::DeadLine
            | EffectProvider::FireIntensify
            | EffectProvider::ClearRangeItem
            | EffectProvider::KillExplosion
            // Skipped while technologies are disabled; hit-effect order updated above.
            | EffectProvider::AdditionalDamage
            // Skipped for new hits while disabled; active chain timers continue.
            | EffectProvider::IterationHit
            // Skipped for new hits while disabled; existing counters and spawned shields persist.
            | EffectProvider::SpawnAdvancedShield
            // Melee mode ignores technology disabling.
            | EffectProvider::MeleeMode => {}
        }
        Ok(())
    }
}
