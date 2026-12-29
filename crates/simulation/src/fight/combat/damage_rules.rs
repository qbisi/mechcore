//! Unified reactive damage-pipeline rule runner and side-table (`DamageRuleSystem`).
//!
//! Executes declarative [`BoundDamageRule`] entries registered per unit without
//! adding fields to [`Actor`]:
//! - `OnPreDamage`: pre-hit overrides (e.g. threshold execute skipping normal damage).
//! - `OnDamageDealt`: aggregate dealt/absorbed callbacks (e.g. attacker healing with
//!   declarative exclusivity-group priority).
//! - `OnHit`: post-hit callbacks (percent remaining-life drain, delayed chain bounces,
//!   and post-callback secondary splash hits).

use std::collections::{BTreeMap, BTreeSet};

use mechcore_mcfr::{Event, EventPayload, ObjectKind, Visibility};
use mechcore_modpack::pack_rules::{DamageRuleTrigger, DamageTargetFilter, EffectSkillScope};

use crate::{
    Error, Result,
    data::{Channel, Index, Overlays},
    modifier::{BoundDamageAction, BoundDamageRule, RuleSourceKind},
};

use super::{
    ActorMap, DamageHit, FightActorRef, HitKind, NATIVE_LOGIC_DELTA_Q32, Provider, Reach,
    Simulation, SkillRef, Struck, building_alive, event,
    math::{
        fpoint_greater_or_equal, fpoint_less_or_equal, native_q32_magnitude, q32_mul, space_to_q32,
    },
    timers::Callback,
};

/// Active delayed chain-bounce state for one `(unit_id, rule_index, skill_slot)`.
#[derive(Debug, Clone)]
struct ActiveChainBounce {
    origin_q32: (i64, i64),
    elapsed_q32: i64,
    hop_index: u32,
    source_team: u32,
    target_team: u32,
}

/// Per-unit chain-bounce tracking (allocated only for units with chain activity).
#[derive(Debug, Default, Clone)]
struct UnitChainState {
    ignored: BTreeSet<FightActorRef>,
    /// Active chain bounces keyed by `(rule_index, skill_slot)`.
    active: BTreeMap<(usize, u16), ActiveChainBounce>,
}

/// Side-table holding per-unit reactive damage rules and transient chain state.
#[derive(Debug, Default)]
pub(in crate::fight) struct DamageRuleSystem {
    /// Registered rules per unit in ascending source-ID order.
    rules_by_unit: BTreeMap<u64, Vec<BoundDamageRule>>,
    /// Per-unit delayed chain bounce state.
    chain_states: BTreeMap<u64, UnitChainState>,
    /// Units whose technologies are currently EMP-disabled (ready for Phase 6).
    tech_disabled_units: BTreeSet<u64>,
    /// Units currently prevented from recovering life (ready for Phase 6).
    recover_disabled_units: BTreeSet<u64>,
    /// Units whose end-of-tick death cleanup has already run (disabling
    /// post-death rule providers while keeping already-queued chain timers).
    dead_units: BTreeSet<u64>,
    /// Units whose technology-sourced `SecondarySplash { apply_buff }` was
    /// restored after an EMP cycle, keeping both the origin buff controller
    /// and the re-activated secondary buff controller active.
    secondary_buff_restored: BTreeSet<u64>,
    /// Units whose EMP-affected hit-buff triggers were re-registered after an
    /// EMP cycle, ordering them after equipment/non-EMP hit callbacks.
    buff_triggers_restored_after_emp: BTreeSet<u64>,
}

impl DamageRuleSystem {
    /// Populates the damage-rule side-table from compiled per-formation rules.
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        formation_rules: &BTreeMap<(u32, i32), Vec<BoundDamageRule>>,
    ) -> Self {
        let mut system = Self::default();
        if formation_rules.is_empty() {
            return system;
        }
        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if let Some(rules) = formation_rules.get(&key)
                && !rules.is_empty()
            {
                system.rules_by_unit.insert(unit_id, rules.clone());
            }
        }
        system
    }

    #[inline]
    pub(in crate::fight) fn has_rules(&self, unit_id: u64) -> bool {
        !self.rules_by_unit.is_empty() && self.rules_by_unit.contains_key(&unit_id)
    }

    pub(in crate::fight) fn on_unit_arrived(&mut self, unit_id: u64) {
        if self.tech_disabled_units.contains(&unit_id) {
            return;
        }
        if self.rules_by_unit.get(&unit_id).is_some_and(|rules| {
            rules.iter().any(|rule| {
                rule.source_kind == RuleSourceKind::Technology
                    && !rule.emp_immune
                    && matches!(
                        rule.action,
                        BoundDamageAction::SecondarySplash {
                            apply_buff: Some(_),
                            ..
                        }
                    )
            })
        }) {
            self.secondary_buff_restored.insert(unit_id);
        }
    }

    pub(in crate::fight) fn set_tech_disabled(&mut self, unit_id: u64, disabled: bool) {
        if disabled {
            self.tech_disabled_units.insert(unit_id);
            self.secondary_buff_restored.remove(&unit_id);
            self.buff_triggers_restored_after_emp.remove(&unit_id);
        } else if self.tech_disabled_units.remove(&unit_id) {
            self.buff_triggers_restored_after_emp.insert(unit_id);
            if self.rules_by_unit.get(&unit_id).is_some_and(|rules| {
                rules.iter().any(|rule| {
                    rule.source_kind == RuleSourceKind::Technology
                        && !rule.emp_immune
                        && matches!(
                            rule.action,
                            BoundDamageAction::SecondarySplash {
                                apply_buff: Some(_),
                                ..
                            }
                        )
                })
            }) {
                self.secondary_buff_restored.insert(unit_id);
            }
        }
    }

    pub(in crate::fight) fn set_recover_disabled(&mut self, unit_id: u64, disabled: bool) {
        if disabled {
            self.recover_disabled_units.insert(unit_id);
        } else {
            self.recover_disabled_units.remove(&unit_id);
        }
    }
}

/// Returns whether a unit's reactive rule is currently enabled under EMP status.
fn rule_enabled(rule: &BoundDamageRule, tech_disabled: bool) -> bool {
    match rule.source_kind {
        RuleSourceKind::Equipment | RuleSourceKind::Specialist => true,
        RuleSourceKind::Technology => rule.emp_immune || !tech_disabled,
    }
}

/// Returns whether a rule's skill scope matches a slot's resolved
/// `SkillEffectScope` (`Main`, `Extra`, or `MainAndExtra`).
const fn scope_matches(
    rule_scope: EffectSkillScope,
    slot_scope: mechcore_modpack::skills::SkillEffectScope,
) -> bool {
    use mechcore_modpack::skills::SkillEffectScope;
    let main_effect = matches!(
        rule_scope,
        EffectSkillScope::Main | EffectSkillScope::AllSkills
    );
    let extra_effect = matches!(
        rule_scope,
        EffectSkillScope::Extra | EffectSkillScope::AllSkills
    );
    match slot_scope {
        SkillEffectScope::Main => main_effect,
        SkillEffectScope::Extra => extra_effect,
        SkillEffectScope::MainAndExtra => main_effect || extra_effect,
    }
}

/// Returns whether `rule_index` is shadowed by a higher-priority active rule in
/// the same `exclusivity_group` on the same unit.
fn shadowed_by_exclusivity_group(
    rules: &[BoundDamageRule],
    rule_index: usize,
    tech_disabled: bool,
    slot_scope: mechcore_modpack::skills::SkillEffectScope,
    hit_kind: HitKind,
) -> bool {
    let Some(group) = rules[rule_index].guard.exclusivity_group.as_deref() else {
        return false;
    };
    let own_priority = rules[rule_index].guard.priority;
    rules.iter().enumerate().any(|(other_idx, other)| {
        other_idx != rule_index
            && other.guard.exclusivity_group.as_deref() == Some(group)
            && rule_enabled(other, tech_disabled)
            && scope_matches(other.skill_scope, slot_scope)
            && (!other.guard.primary_only || hit_kind == HitKind::Primary)
            && (other.guard.priority > own_priority
                || (other.guard.priority == own_priority && other_idx < rule_index))
    })
}

impl Simulation {
    /// Returns whether technologies on `unit_id` are currently disabled.
    #[inline]
    pub(in crate::fight) fn is_tech_disabled(&self, unit_id: u64) -> bool {
        !self.damage_rules.tech_disabled_units.is_empty()
            && self.damage_rules.tech_disabled_units.contains(&unit_id)
    }

    /// Returns whether life recovery on `unit_id` is currently disabled.
    #[inline]
    pub(in crate::fight) fn is_recover_disabled(&self, unit_id: u64) -> bool {
        !self.damage_rules.recover_disabled_units.is_empty()
            && self.damage_rules.recover_disabled_units.contains(&unit_id)
    }

    /// Returns the Q32.32 post-conversion target life recovery rate granted by
    /// `owner_id`'s control-beam `slot`, or `0` if none is active.
    pub(in crate::fight) fn control_recovery_rate_q32(
        &self,
        owner_id: u64,
        slot: super::SkillSlot,
    ) -> i64 {
        if !self.damage_rules.has_rules(owner_id) {
            return 0;
        }
        let tech_disabled = self.is_tech_disabled(owner_id);
        let slot_scope = match slot {
            super::SkillSlot::Main => mechcore_modpack::skills::SkillEffectScope::Main,
            super::SkillSlot::Extra(index) => self
                .extra_skills
                .get(&owner_id)
                .and_then(|list| list.get(index))
                .map_or(mechcore_modpack::skills::SkillEffectScope::Extra, |extra| {
                    extra.policy.modifiers.skill_effects
                }),
        };
        self.damage_rules.rules_by_unit[&owner_id]
            .iter()
            .find_map(|rule| {
                if rule.trigger != DamageRuleTrigger::OnControlConverted
                    || !rule_enabled(rule, tech_disabled)
                    || !scope_matches(rule.skill_scope, slot_scope)
                {
                    return None;
                }
                match rule.action {
                    BoundDamageAction::HealConvertedTarget { rate_q32 } => Some(rate_q32),
                    _ => None,
                }
            })
            .unwrap_or(0)
    }

    /// Evaluates active `OnPreDamage` rules for `(hit, target)` before normal
    /// hit damage calculation. Returns `Ok(true)` when a rule handled the
    /// target and normal damage must be skipped.
    pub(in crate::fight) fn try_pre_damage(
        &mut self,
        hit: &DamageHit,
        target: FightActorRef,
        struck: &mut Struck,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        if hit.kind == HitKind::SecondarySplash {
            return Ok(false);
        }
        let Some(attacker_id) = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id)
        else {
            return Ok(false);
        };
        if !self.damage_rules.has_rules(attacker_id) {
            return Ok(false);
        }
        let FightActorRef::Unit(target_id) = target else {
            return Ok(false);
        };
        let Some(remaining) = self
            .actors
            .get(&target_id)
            .filter(|actor| actor.alive())
            .map(|actor| actor.life)
        else {
            return Ok(false);
        };
        let tech_disabled = self.is_tech_disabled(attacker_id);
        let slot_scope = self.slot_skill_effect_scope(attacker_id, hit.skill_slot);
        let has_personal_shield = self.shields.personal_shield_energy(target_id) > 0;
        let execute_match = {
            let rules = &self.damage_rules.rules_by_unit[&attacker_id];
            rules.iter().enumerate().find_map(|(idx, rule)| {
                if rule.trigger != DamageRuleTrigger::OnPreDamage
                    || !rule_enabled(rule, tech_disabled)
                    || !scope_matches(rule.skill_scope, slot_scope)
                    || (rule.guard.primary_only && hit.kind != HitKind::Primary)
                    || shadowed_by_exclusivity_group(
                        rules,
                        idx,
                        tech_disabled,
                        slot_scope,
                        hit.kind,
                    )
                {
                    return None;
                }
                match rule.action {
                    BoundDamageAction::Execute {
                        threshold,
                        ignores_shield,
                    } if remaining <= threshold && (ignores_shield || !has_personal_shield) => {
                        Some(threshold)
                    }
                    _ => None,
                }
            })
        };
        let Some(threshold) = execute_match else {
            return Ok(false);
        };
        // Execute skips normal damage calculation and personal shields, removes
        // all remaining HP, credits attacker with actual HP lost, charges victim
        // with `threshold`, and omits projectile & skill-slot attribution.
        let stroke = self.land(
            target_id,
            Some((hit.recorded_source(), hit.source_team)),
            (remaining, threshold),
            true,
            events,
        )?;
        self.count_hit(hit.source, hit.source_team, target, &stroke)?;
        self.turned_unit_fell(target, &stroke);
        struck.targets.push(target);
        struck.lost += stroke.actual;
        struck.unit_lost += stroke.actual;
        if stroke.actual > 0 {
            self.trace_cause(target, hit.recorded_source(), hit.source_team, &stroke);
            events.push(event(
                None,
                hit.recorded_source(),
                Some(hit.source_team),
                Some(target.object_ref()),
                EventPayload::Damage {
                    amount: i32::try_from(stroke.actual)
                        .map_err(|_| Error::new("execute damage exceeds i32"))?,
                    skill_slot: None,
                },
            ));
        }
        if let Some(position) = stroke.death {
            struck.ends.push((target, position));
        }
        Ok(true)
    }

    /// Resolves the [`SkillEffectScope`] for `slot` on `unit_id` (main slots
    /// and unslotted hits resolve to `Main`; extra slots use their compiled
    /// `policy.modifiers.skill_effects`).
    fn slot_skill_effect_scope(
        &self,
        unit_id: u64,
        slot: Option<u16>,
    ) -> mechcore_modpack::skills::SkillEffectScope {
        use mechcore_modpack::skills::SkillEffectScope;
        let Some(slot) = slot else {
            return SkillEffectScope::Main;
        };
        if !self.actors.contains_key(&unit_id) {
            return SkillEffectScope::Main;
        }
        let skill_ref = self.skill_at_slot(FightActorRef::Unit(unit_id), usize::from(slot));
        match skill_ref.slot {
            super::SkillSlot::Main => SkillEffectScope::Main,
            super::SkillSlot::Extra(index) => self
                .extra_skills
                .get(&unit_id)
                .and_then(|list| list.get(index))
                .map_or(SkillEffectScope::Extra, |extra| {
                    extra.policy.modifiers.skill_effects
                }),
        }
    }

    /// Returns whether `slot` on `unit_id` was installed via `deferred_on_travel`
    /// and therefore starts without pre-existing unit hit-effect registrations.
    fn is_deferred_installed_slot(&self, unit_id: u64, slot: Option<u16>) -> bool {
        let Some(slot_index) = slot else {
            return false;
        };
        let skill_ref = self.skill_at_slot(FightActorRef::Unit(unit_id), usize::from(slot_index));
        match skill_ref.slot {
            super::SkillSlot::Extra(index) => self
                .extra_skills
                .get(&unit_id)
                .and_then(|list| list.get(index))
                .is_some_and(|extra| extra.deferred_installed),
            super::SkillSlot::Main => false,
        }
    }

    fn active_post_hit_rules(
        &self,
        attacker_id: u64,
        slot: Option<u16>,
        kind: HitKind,
        include: impl Fn(&BoundDamageRule) -> bool,
    ) -> Vec<(usize, BoundDamageRule)> {
        if self.is_deferred_installed_slot(attacker_id, slot) {
            return Vec::new();
        }
        let slot_scope = self.slot_skill_effect_scope(attacker_id, slot);
        let attacker_dead = self.damage_rules.dead_units.contains(&attacker_id);
        let tech_disabled = self.is_tech_disabled(attacker_id);
        let rules = &self.damage_rules.rules_by_unit[&attacker_id];
        rules
            .iter()
            .enumerate()
            .filter(|&(idx, rule)| {
                if attacker_dead
                    && !matches!(
                        rule.action,
                        BoundDamageAction::SpawnGroundFire
                            | BoundDamageAction::PercentRemainingLife { .. }
                    )
                {
                    return false;
                }
                include(rule)
                    && rule_enabled(rule, tech_disabled)
                    && scope_matches(rule.skill_scope, slot_scope)
                    && (!rule.guard.primary_only || kind == HitKind::Primary)
                    && !shadowed_by_exclusivity_group(rules, idx, tech_disabled, slot_scope, kind)
            })
            .map(|(idx, rule)| (idx, rule.clone()))
            .collect()
    }

    /// Conversion power counts toward damage-dealt healing, without an HP
    /// strike or the follow-up effects of a normal damage hit.
    pub(in crate::fight) fn on_conversion_power(
        &mut self,
        attacker_id: u64,
        power: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self.damage_rules.has_rules(attacker_id) {
            for (_, rule) in
                self.active_post_hit_rules(attacker_id, None, HitKind::Primary, |rule| {
                    rule.trigger == DamageRuleTrigger::OnDamageDealt
                        && matches!(rule.action, BoundDamageAction::HealAttacker { .. })
                })
            {
                if let BoundDamageAction::HealAttacker { ratio_q32 } = rule.action {
                    self.run_heal_attacker(attacker_id, power, ratio_q32, events)?;
                }
            }
        }
        Ok(())
    }

    /// Returns whether `slot` on `unit_id` receives main-skill hit callbacks
    /// (`HitCallbackScope::Main | HitCallbackScope::CorrectedMain`).
    fn slot_receives_main_hit_callbacks(&self, unit_id: u64, slot: u16) -> bool {
        use mechcore_modpack::skills::HitCallbackScope;
        let skill_ref = self.skill_at_slot(FightActorRef::Unit(unit_id), usize::from(slot));
        match skill_ref.slot {
            super::SkillSlot::Main => true,
            super::SkillSlot::Extra(index) => self
                .extra_skills
                .get(&unit_id)
                .and_then(|list| list.get(index))
                .is_some_and(|extra| {
                    !extra.deferred_installed
                        && matches!(
                            extra.policy.modifiers.hit_callbacks,
                            HitCallbackScope::Main | HitCallbackScope::CorrectedMain
                        )
                }),
        }
    }

    /// Returns whether `hit` currently carries an active technology-disabling
    /// on-hit buff from its attacking unit, suppressing non-invincible targets'
    /// reactive `on_be_hit` triggers.
    pub(in crate::fight) fn hit_can_disable_tech(&self, hit: &DamageHit) -> bool {
        let Some(attacker_id) = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id)
        else {
            return false;
        };
        let Some(slot) = hit.skill_slot else {
            return false;
        };
        self.unit_slot_can_disable_tech(attacker_id, slot, hit.kind)
    }

    pub(in crate::fight) fn unit_slot_can_disable_tech(
        &self,
        attacker_id: u64,
        slot: u16,
        kind: HitKind,
    ) -> bool {
        if self.damage_rules.dead_units.contains(&attacker_id)
            || !self.slot_receives_main_hit_callbacks(attacker_id, slot)
        {
            return false;
        }
        let tech_disabled = self.is_tech_disabled(attacker_id);
        let secondary = kind == HitKind::SecondarySplash;
        if !secondary
            && self
                .buffs
                .hit_triggers
                .get(&attacker_id)
                .is_some_and(|list| {
                    list.iter().any(|trigger| {
                        !(trigger.affected_by_emp() && tech_disabled)
                            && trigger.buff.disable_technology
                    })
                })
        {
            return true;
        }
        self.damage_rules.has_rules(attacker_id)
            && !self
                .active_post_hit_rules(attacker_id, Some(slot), kind, |rule| {
                    rule.trigger == DamageRuleTrigger::OnHit
                        && matches!(
                            rule.action,
                            BoundDamageAction::SecondarySplash {
                                apply_buff: Some(ref buff),
                                ..
                            } if buff.disable_technology
                        )
                })
                .is_empty()
    }

    /// Dispatches ordered post-hit callbacks (`OnDamageDealt` / `OnHit`
    /// reactive damage rules and `on_hit` buff triggers) merged in ascending
    /// `source_id` order.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn dispatch_post_hit_rules(
        &mut self,
        hit: &DamageHit,
        struck: &mut Struck,
        shield_absorbed: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        enum PostHitEntry {
            Rule(usize, BoundDamageRule),
            Buff(Box<crate::modifier::BoundBuffTrigger>),
        }

        if hit.kind == HitKind::SecondarySplash {
            return Ok(());
        }
        let Some(attacker_id) = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id)
        else {
            return Ok(());
        };
        let active_rules = if self.damage_rules.has_rules(attacker_id) {
            self.active_post_hit_rules(attacker_id, hit.skill_slot, hit.kind, |rule| {
                matches!(
                    rule.trigger,
                    DamageRuleTrigger::OnDamageDealt | DamageRuleTrigger::OnHit
                ) && (!matches!(rule.action, BoundDamageAction::SecondarySplash { .. })
                    || matches!(
                        rule.action,
                        BoundDamageAction::SecondarySplash {
                            apply_buff: Some(_),
                            ..
                        }
                    ))
            })
        } else {
            Vec::new()
        };
        let tech_disabled = self.is_tech_disabled(attacker_id);
        let receives_hit_buffs = hit
            .skill_slot
            .is_some_and(|slot| self.slot_receives_main_hit_callbacks(attacker_id, slot));
        let active_buffs: Vec<crate::modifier::BoundBuffTrigger> = if receives_hit_buffs {
            self.buffs
                .hit_triggers
                .get(&attacker_id)
                .map(|list| {
                    list.iter()
                        .filter(|t| !(t.affected_by_emp() && tech_disabled))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut restored_secondary_buffs = Vec::new();
        let has_restored_secondary = self
            .damage_rules
            .secondary_buff_restored
            .contains(&attacker_id);
        let buff_restored = self
            .damage_rules
            .buff_triggers_restored_after_emp
            .contains(&attacker_id);

        let mut merged: Vec<(u8, i32, u8, PostHitEntry)> =
            Vec::with_capacity(active_rules.len() + active_buffs.len());
        for (rule_index, rule) in active_rules {
            if has_restored_secondary
                && let BoundDamageAction::SecondarySplash {
                    apply_buff: Some(ref buff),
                    ..
                } = rule.action
            {
                restored_secondary_buffs.push(buff.clone());
            }
            merged.push((0, rule.source_id, 0, PostHitEntry::Rule(rule_index, rule)));
        }
        for trigger in active_buffs {
            let restored_rank = u8::from(buff_restored && trigger.affected_by_emp());
            merged.push((
                restored_rank,
                trigger.source_id,
                1,
                PostHitEntry::Buff(Box::new(trigger)),
            ));
        }
        merged.sort_by_key(|(restored_rank, source_id, kind_rank, _)| {
            (*restored_rank, *source_id, *kind_rank)
        });

        let source_ref = mechcore_mcfr::ObjectRef::new(ObjectKind::Unit, attacker_id);
        let is_primary = hit.kind == HitKind::Primary;
        for (_, _, _, entry) in merged {
            match entry {
                PostHitEntry::Rule(rule_index, rule) => match rule.action {
                    BoundDamageAction::HealAttacker { ratio_q32 } => {
                        let eligible_lost = match rule.guard.target_kind {
                            DamageTargetFilter::Any => struck.lost.saturating_add(shield_absorbed),
                            DamageTargetFilter::Unit => struck.unit_lost,
                        };
                        self.run_heal_attacker(attacker_id, eligible_lost, ratio_q32, events)?;
                    }
                    BoundDamageAction::PercentRemainingLife { rate_q32 } => {
                        self.run_percent_remaining_life(
                            hit,
                            rule.guard.target_kind,
                            rate_q32,
                            struck,
                            events,
                        )?;
                    }
                    BoundDamageAction::ChainBounce { .. } => {
                        // Chain bounces never recursively schedule nested chains
                        // from a chain hop, regardless of `guard.primary_only`.
                        if hit.kind == HitKind::Primary {
                            self.schedule_chain_bounce(
                                attacker_id,
                                rule_index,
                                hit,
                                &struck.targets,
                            );
                        }
                    }
                    BoundDamageAction::SpawnGroundFire => {
                        if hit
                            .aimed
                            .and_then(|target| self.fight_actor(target))
                            .is_some_and(|view| view.domain == crate::rules::UnitDomain::Air)
                        {
                            continue;
                        }
                        let (radius_q32, life_time_q32) =
                            self.resolve_unit_ground_fire_params(attacker_id, true);
                        self.spawn_terrain(super::terrain::TerrainSpawn {
                            source: source_ref,
                            origin: mechcore_mcfr::TerrainOrigin::Unit { owner: source_ref },
                            team_id: hit.source_team,
                            terrain_type: mechcore_mcfr::TerrainType::Fire,
                            position_q32: (hit.center_q32.0, 0, hit.center_q32.1),
                            radius_q32,
                            life_time_q32: Some(life_time_q32),
                            fire_life_time_q32: None,
                            remote_damage_reduction_q32: 0,
                            buff: None,
                            spec_rounds: 1,
                            elapsed_rounds: 0,
                            cut_by_shields: true,
                            converted: false,
                            distinct_fire_provider: false,
                            initial_grid: None,
                        })?;
                    }
                    BoundDamageAction::SecondarySplash {
                        apply_buff: Some(buff),
                        ..
                    } => {
                        let targets = struck.targets.clone();
                        self.apply_struck_buff(
                            &targets,
                            hit.recorded_source(),
                            hit.source_team,
                            &buff,
                            events,
                        )?;
                    }
                    BoundDamageAction::Execute { .. }
                    | BoundDamageAction::SecondarySplash {
                        apply_buff: None, ..
                    }
                    | BoundDamageAction::HealConvertedTarget { .. } => {}
                },
                PostHitEntry::Buff(trigger) => {
                    let targets = struck.targets.clone();
                    for target in targets {
                        let FightActorRef::Unit(target_id) = target else {
                            continue;
                        };
                        if !self.unit_matches_buff_filter(target_id, trigger.filter.as_ref()) {
                            continue;
                        }
                        self.try_apply_compiled_buff(
                            target_id,
                            Some(source_ref),
                            hit.source_team,
                            &trigger.buff,
                            trigger.probability_q32,
                            events,
                        )?;
                    }
                    if is_primary
                        && let Some(terrain) = &trigger.spawn_terrain
                        && let Some(slot) = hit.skill_slot
                    {
                        let skill = self.skill(
                            self.skill_at_slot(FightActorRef::Unit(attacker_id), usize::from(slot)),
                        );
                        let aimed = skill.attack_target().or(skill.lock_target);
                        if aimed.is_some_and(|aimed| {
                            self.domain_of(aimed) == crate::rules::UnitDomain::Ground
                        }) {
                            self.spawn_buff_terrain(
                                source_ref,
                                hit.source_team,
                                terrain.kind,
                                hit.center_q32,
                                terrain.radius_q32,
                                terrain.life_time_q32,
                                terrain.buff.clone(),
                            )?;
                        }
                    }
                }
            }
        }
        for buff in restored_secondary_buffs {
            let targets = struck.targets.clone();
            self.apply_struck_buff(
                &targets,
                hit.recorded_source(),
                hit.source_team,
                &buff,
                events,
            )?;
        }
        Ok(())
    }

    /// Runs post-callback `SecondarySplash` rules for `hit` after primary hit
    /// resolution and all primary hit callbacks complete.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn dispatch_secondary_splashes(
        &mut self,
        hit: &DamageHit,
        struck: &mut Struck,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if hit.kind == HitKind::SecondarySplash {
            return Ok(());
        }
        let Some(attacker_id) = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id)
        else {
            return Ok(());
        };
        if !self.damage_rules.has_rules(attacker_id)
            || self.damage_rules.dead_units.contains(&attacker_id)
        {
            return Ok(());
        }
        let splashes = self.active_post_hit_rules(attacker_id, hit.skill_slot, hit.kind, |rule| {
            rule.trigger == DamageRuleTrigger::OnHit
                && matches!(rule.action, BoundDamageAction::SecondarySplash { .. })
        });
        if splashes.is_empty() {
            return Ok(());
        }

        let crosses_shields = self
            .actors
            .get(&attacker_id)
            .is_some_and(|actor| actor.rules.attack.crosses_shields);
        // Secondary splash queries the primary target's current domain (even if
        // the projectile launched while the target was in another domain).
        let reach = hit
            .aimed
            .map_or(hit.reach, |aimed| Reach::Domain(self.domain_of(aimed)));

        for (_, rule) in splashes {
            let BoundDamageAction::SecondarySplash {
                damage: base_damage,
                splash_radius,
                hits_main_target,
                affected_by_buff,
                apply_buff,
            } = rule.action
            else {
                continue;
            };
            let amount = if affected_by_buff && base_damage > 0 {
                self.apply_tower_debuff_damage_rate(attacker_id, base_damage)?
            } else {
                base_damage
            };
            let secondary_hit = DamageHit {
                amount,
                splash_radius,
                reach,
                skill_damage: None,
                kind: HitKind::SecondarySplash,
                ..*hit
            };
            let mut targets = self.damage_targets(&secondary_hit)?;
            let excluded = (!hits_main_target).then_some(struck.targets.as_slice());
            let (shield_absorbed, secondary_absorbed_by, _) = self.resolve_splash_shields(
                &secondary_hit,
                crosses_shields,
                &mut targets,
                excluded,
                events,
            )?;
            if let Some(absorbed_by) = secondary_absorbed_by {
                struck.absorbed_by = Some(absorbed_by);
            }
            let recipients = if amount > 0 {
                let secondary = self.strike_targets_with_shield_absorbed(
                    &secondary_hit,
                    targets,
                    shield_absorbed,
                    events,
                )?;
                struck.ends.extend(secondary.ends);
                secondary.targets
            } else {
                // Buff-only splashes visit the original targets first in hit order.
                if hits_main_target {
                    targets.sort_by_key(|target| {
                        struck
                            .targets
                            .iter()
                            .position(|t| t == target)
                            .unwrap_or(usize::MAX)
                    });
                }
                targets
            };
            if let Some(buff) = apply_buff {
                self.apply_struck_buff(
                    &recipients,
                    hit.recorded_source(),
                    hit.source_team,
                    &buff,
                    events,
                )?;
                if self
                    .damage_rules
                    .secondary_buff_restored
                    .contains(&attacker_id)
                {
                    self.apply_struck_buff(
                        &recipients,
                        hit.recorded_source(),
                        hit.source_team,
                        &buff,
                        events,
                    )?;
                }
            }
        }
        Ok(())
    }

    pub(in crate::fight) fn apply_struck_buff(
        &mut self,
        targets: &[FightActorRef],
        source: Option<mechcore_mcfr::ObjectRef>,
        source_team: u32,
        buff: &crate::modifier::CompiledBuff,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        for &target in targets {
            if let FightActorRef::Unit(target_id) = target {
                self.try_apply_compiled_buff(
                    target_id,
                    source,
                    source_team,
                    buff,
                    super::Q32_ONE,
                    events,
                )?;
            }
        }
        Ok(())
    }

    /// Multiplies `base_damage` solely by any active tower-destruction debuff
    /// attack-damage rate on `attacker_id` (ignoring all other damage modifiers).
    pub(in crate::fight) fn apply_tower_debuff_damage_rate(
        &self,
        attacker_id: u64,
        base_damage: i64,
    ) -> Result<i64> {
        let Some(actor) = self.actors.get(&attacker_id) else {
            return Ok(base_damage);
        };
        let tower_divide = self.towers.config.destroyed_buff.buff_divide;
        let mut overlays = Overlays::default();
        let mut has_tower_debuff = false;
        for buff in &actor.buffs {
            let is_tower_buff = (tower_divide != 0 && buff.divide == tower_divide)
                || self
                    .towers
                    .config
                    .levels
                    .iter()
                    .any(|lvl| lvl.buff == buff.buff_id);
            if !is_tower_buff {
                continue;
            }
            for &entry in &buff.entries {
                if entry.index == Index::AttackDamage {
                    overlays.channel(Channel::Buff).write(entry);
                    has_tower_debuff = true;
                }
            }
        }
        if !has_tower_debuff {
            return Ok(base_damage);
        }
        overlays.resolve(Index::AttackDamage, base_damage)
    }

    fn run_heal_attacker(
        &mut self,
        attacker_id: u64,
        total_dealt_and_absorbed: i64,
        ratio_q32: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if total_dealt_and_absorbed <= 0 || self.is_recover_disabled(attacker_id) {
            return Ok(());
        }
        let Some(actor) = self.actors.get_mut(&attacker_id) else {
            return Ok(());
        };
        if !actor.alive() {
            return Ok(());
        }
        let heal_raw =
            i64::try_from((i128::from(total_dealt_and_absorbed) * i128::from(ratio_q32)) >> 32)
                .unwrap_or(i64::MAX);
        if heal_raw <= 0 {
            return Ok(());
        }
        let missing = actor.stats.max_life().saturating_sub(actor.life).max(0);
        let actual = heal_raw.min(missing);
        if actual <= 0 {
            return Ok(());
        }
        actor.life = actor.life.saturating_add(actual);
        let target_ref = actor.object_ref();
        events.push(event(
            None,
            None,
            None,
            Some(target_ref),
            EventPayload::Healing {
                amount: i32::try_from(actual).map_err(|_| Error::new("heal amount exceeds i32"))?,
            },
        ));
        Ok(())
    }

    fn run_percent_remaining_life(
        &mut self,
        hit: &DamageHit,
        target_filter: DamageTargetFilter,
        rate_q32: i64,
        struck: &mut Struck,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let targets = struck.targets.clone();
        for target in targets {
            if target_filter == DamageTargetFilter::Unit
                && !matches!(target, FightActorRef::Unit(_))
            {
                continue;
            }
            let remaining = match target {
                FightActorRef::Unit(target_id) => match self.actors.get(&target_id) {
                    Some(actor) if actor.alive() => actor.life,
                    _ => continue,
                },
                FightActorRef::Building(building_id) => match self
                    .buildings
                    .iter()
                    .find(|building| building.building_id == building_id)
                {
                    Some(building) if building_alive(building) => i64::from(building.life.current),
                    _ => continue,
                },
            };
            let bonus = i64::try_from((i128::from(remaining) * i128::from(rate_q32)) >> 32)
                .unwrap_or(i64::MAX);
            if bonus <= 0 {
                continue;
            }
            // Sourceless drain: bypasses incoming damage multipliers & flat armor,
            // drains active personal shields before HP, emits no Damage event and
            // records no damage statistics.
            let stroke = match target {
                FightActorRef::Unit(target_id) => {
                    self.land(target_id, None, (bonus, bonus), false, events)?
                }
                FightActorRef::Building(_) => self.strike_target(
                    target,
                    None,
                    hit.source_team,
                    (bonus, false),
                    Provider::Other,
                    events,
                )?,
            };
            self.turned_unit_fell(target, &stroke);
            if let Some(position) = stroke.death {
                struck.ends.push((target, position));
            }
        }
        Ok(())
    }

    fn schedule_chain_bounce(
        &mut self,
        attacker_id: u64,
        rule_index: usize,
        hit: &DamageHit,
        targets: &[FightActorRef],
    ) {
        let skill_slot = hit.skill_slot.unwrap_or(0);
        let state = self
            .damage_rules
            .chain_states
            .entry(attacker_id)
            .or_default();
        for &target in targets {
            state.ignored.insert(target);
        }
        let key = (rule_index, skill_slot);
        if targets.is_empty() || state.active.contains_key(&key) {
            return;
        }
        state.active.insert(
            key,
            ActiveChainBounce {
                origin_q32: hit.center_q32,
                elapsed_q32: 0,
                hop_index: 1,
                source_team: hit.source_team,
                target_team: hit.team,
            },
        );
        self.timers.start(Callback::DamageRuleTimer {
            unit_id: attacker_id,
            rule_index,
            skill_slot,
        });
    }

    /// Advances one delayed chain-bounce timer; returns `true` when the timer
    /// has finished and should be removed from the active timer queue.
    pub(in crate::fight) fn step_damage_rule_timer(
        &mut self,
        unit_id: u64,
        rule_index: usize,
        skill_slot: u16,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let Some(rule) = self
            .damage_rules
            .rules_by_unit
            .get(&unit_id)
            .and_then(|rules| rules.get(rule_index))
            .cloned()
        else {
            return Ok(true);
        };
        let BoundDamageAction::ChainBounce {
            select_range_q32,
            preferred_range_q32,
            delay_q32,
            max_hops,
            damage_rate_per_hop_q32,
        } = rule.action
        else {
            return Ok(true);
        };
        let key = (rule_index, skill_slot);
        let due = {
            let Some(active) = self
                .damage_rules
                .chain_states
                .get_mut(&unit_id)
                .and_then(|state| state.active.get_mut(&key))
            else {
                return Ok(true);
            };
            active.elapsed_q32 = active.elapsed_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            fpoint_greater_or_equal(active.elapsed_q32, delay_q32)
        };
        if !due {
            return Ok(false);
        }
        let active = self
            .damage_rules
            .chain_states
            .get_mut(&unit_id)
            .and_then(|state| state.active.remove(&key))
            .expect("checked active chain entry exists");

        // Resolve enemy team from the caster's live team when alive, else the
        // team captured at launch.
        let (source_team, target_team) = self
            .actors
            .get(&unit_id)
            .filter(|actor| actor.alive())
            .map_or((active.source_team, active.target_team), |actor| {
                (actor.placement.team, actor.placement.team)
            });

        let chosen = self.select_chain_target(
            unit_id,
            target_team,
            source_team,
            active.origin_q32,
            preferred_range_q32,
            select_range_q32,
        )?;

        if let Some((target, target_pos_q32)) = chosen {
            self.deliver_chain_hop(
                unit_id,
                skill_slot,
                source_team,
                target_team,
                target,
                target_pos_q32,
                active.hop_index,
                damage_rate_per_hop_q32,
                rule.emp_immune,
                events,
            )?;

            if active.hop_index < max_hops {
                self.damage_rules
                    .chain_states
                    .entry(unit_id)
                    .or_default()
                    .active
                    .insert(
                        key,
                        ActiveChainBounce {
                            origin_q32: target_pos_q32,
                            elapsed_q32: 0,
                            hop_index: active.hop_index + 1,
                            source_team,
                            target_team,
                        },
                    );
                return Ok(false);
            }
        }

        // Clear the unit's chain ignore set once all active chains finish.
        if let Some(state) = self.damage_rules.chain_states.get_mut(&unit_id)
            && state.active.is_empty()
        {
            state.ignored.clear();
        }
        Ok(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn deliver_chain_hop(
        &mut self,
        unit_id: u64,
        skill_slot: u16,
        source_team: u32,
        target_team: u32,
        target: FightActorRef,
        target_pos_q32: (i64, i64),
        hop_index: u32,
        damage_rate_per_hop_q32: i64,
        emp_immune: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let target_domain = self.domain_of(target);
        let base =
            self.skill_damage_against(SkillRef::main(FightActorRef::Unit(unit_id)), target_domain)?;
        let hop_rate = super::math::q32_pow(damage_rate_per_hop_q32, i64::from(hop_index) << 32);
        let damage = q32_mul(base << 32, hop_rate) >> 32;
        let shield = self.shield_around(target).filter(|&sid| {
            !self.shields.get(sid).is_some_and(|s| {
                self.fight_actor_3d_pos(FightActorRef::Unit(unit_id))
                    .is_some_and(|(x, y, z)| s.contains_3d(x, y, z))
            })
        });
        let center_y_q32 = self.fight_actor_3d_pos(target).map(|(_, y, _)| y);
        let attacker = &self.actors[&unit_id];
        let hit = DamageHit {
            cause: None,
            source: Some(attacker.object_ref()),
            source_team,
            team: target_team,
            effect: super::EffectTarget::Opponent,
            amount: damage,
            provider: Provider::Other,
            projectile: None,
            skill_slot: Some(skill_slot),
            aimed: Some(target),
            center_q32: target_pos_q32,
            center_y_q32,
            strikes_buildings: true,
            splash_radius: 0,
            reach: Reach::Domain(target_domain),
            skill_damage: None,
            kind: HitKind::ChainHop,
            shield,
            crosses_shields: false,
            shield_damage: None,
        };
        let struck = self.perform_damage(hit, events)?;
        // Record only targets actually struck (shield-absorbed hops leave
        // `struck.targets` empty) while the owner is alive and the rule is
        // not EMP-disabled; dead owners never re-exclude targets across slots.
        if !struck.targets.is_empty()
            && !self.damage_rules.dead_units.contains(&unit_id)
            && (emp_immune || !self.is_tech_disabled(unit_id))
        {
            let state = self.damage_rules.chain_states.entry(unit_id).or_default();
            for &hit_target in &struck.targets {
                state.ignored.insert(hit_target);
            }
        }
        self.record_ends(struck.ends, events);
        Ok(())
    }

    fn select_chain_target(
        &mut self,
        unit_id: u64,
        target_team: u32,
        rng_team: u32,
        (origin_x_q32, origin_z_q32): (i64, i64),
        preferred_range_q32: i64,
        select_range_q32: i64,
    ) -> Result<Option<(FightActorRef, (i64, i64))>> {
        let mut preferred = Vec::new();
        let mut fallback = Vec::new();
        let ignored = self
            .damage_rules
            .chain_states
            .get(&unit_id)
            .map(|state| &state.ignored);
        for (team, candidates) in self.target_search_order() {
            if team == target_team {
                continue;
            }
            for candidate in candidates {
                if ignored.is_some_and(|set| set.contains(&candidate)) {
                    continue;
                }
                let (x_q32, z_q32, radius) = match candidate {
                    FightActorRef::Unit(id) => {
                        let Some(actor) = self.actors.get(&id) else {
                            continue;
                        };
                        if !actor.alive() || actor.visibility != Visibility::Normal {
                            continue;
                        }
                        (actor.x_q32, actor.z_q32, actor.rules.collision_radius())
                    }
                    FightActorRef::Building(id) => {
                        if !self.is_deployed_building(candidate) {
                            continue;
                        }
                        let Some(building) = self.buildings.iter().find(|b| {
                            b.building_id == id && building_alive(b) && b.available && b.targetable
                        }) else {
                            continue;
                        };
                        (
                            building.position.x,
                            building.position.z,
                            super::building_radius(building),
                        )
                    }
                };
                let edge_dist = native_q32_magnitude(
                    x_q32.saturating_sub(origin_x_q32),
                    z_q32.saturating_sub(origin_z_q32),
                )
                .saturating_sub(space_to_q32(radius));
                let preferred_limit = preferred_range_q32.min(select_range_q32);
                if fpoint_less_or_equal(edge_dist, select_range_q32) {
                    if fpoint_less_or_equal(edge_dist, preferred_limit) {
                        preferred.push((candidate, (x_q32, z_q32)));
                    }
                    fallback.push((candidate, (x_q32, z_q32)));
                }
            }
        }
        let pool = if preferred.is_empty() {
            fallback
        } else {
            preferred
        };
        if pool.is_empty() {
            return Ok(None);
        }
        let random = self
            .team_random
            .get_mut(&rng_team)
            .ok_or_else(|| Error::new("chain caster team random stream is absent"))?;
        let max = i32::try_from(pool.len() - 1)
            .map_err(|_| Error::new("chain target candidate count exceeds i32"))?;
        // Draw unconditionally even when `pool.len() == 1` (`max == 0`) so the
        // caster's team RNG stream stays synchronized across hops and volleys.
        let index = usize::try_from(random.next_between_inclusive(0, max)).unwrap_or(0);
        Ok(Some(pool[index]))
    }

    /// Registers reactive damage rules for a mid-battle joining summoned unit.
    pub(in crate::fight) fn join_damage_rules_unit(
        &mut self,
        unit_id: u64,
        rules: Vec<BoundDamageRule>,
    ) {
        if !rules.is_empty() {
            self.damage_rules.rules_by_unit.insert(unit_id, rules);
        }
    }

    /// Re-enables reactive damage rules when a previously dead unit revives.
    pub(in crate::fight) fn on_damage_rules_unit_reborn(&mut self, unit_id: u64) {
        self.damage_rules.dead_units.remove(&unit_id);
    }

    /// Host death cleanup: clears the unit's chain ignore set immediately
    /// without cancelling already-queued bounce timers, and disables
    /// post-death non-chain rule providers (e.g. secondary splash no longer
    /// fires on ticks after the shooter's death cleanup).
    pub(in crate::fight) fn on_damage_rules_unit_dead(&mut self, unit_id: u64) {
        if let Some(state) = self.damage_rules.chain_states.get_mut(&unit_id) {
            state.ignored.clear();
        }
        if self.damage_rules.has_rules(unit_id) {
            self.damage_rules.dead_units.insert(unit_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::OnceLock};

    use mechcore_document::random::GrRandom;
    use mechcore_mcfr::EventPayload;
    use mechcore_modpack::{
        ModPack,
        pack_rules::{
            DamageRuleAction, DamageRuleEffect, DamageRuleGuard, DamageRuleTrigger,
            DamageTargetFilter, Effect, EffectSkillScope, EquipmentSpec, ScalarOrByLevel,
            StatModifiersEffect, TechSpec,
        },
    };

    use crate::{
        SimulationCatalog,
        data::{Channel, Correction, Entry, Index},
        fight::{DamageHit, EffectTarget, FightActorRef, HitKind, Provider, Reach, Simulation},
        layout,
        rules::UnitDomain,
    };

    fn base_reference_pack() -> &'static ModPack {
        static PACK: OnceLock<ModPack> = OnceLock::new();
        PACK.get_or_init(|| {
            let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            ModPack::load(pack_dir).expect("reference pack loads")
        })
    }

    fn build_sim(pack: &ModPack, yaml: &[u8]) -> Simulation {
        let catalog = SimulationCatalog::from_pack(pack).expect("pack compiles");
        let parsed = catalog
            .document
            .parse_layout_yaml(yaml)
            .expect("parse yaml");
        let (_, compiled, _) = layout::prepare(parsed, &catalog).expect("compile layout");
        let mut sim = Simulation::new_unprepared_with_catalog(&compiled, &catalog, 42)
            .expect("construct simulation");
        sim.prepare_and_enter_fight().expect("enter fight");
        sim.team_random.insert(0, GrRandom::team_stream(1, 0));
        sim.team_random.insert(1, GrRandom::team_stream(1, 1));
        sim
    }

    fn find_unit(sim: &Simulation, team: u32, formation_index: i32) -> u64 {
        sim.actors
            .values()
            .find(|a| a.placement.team == team && a.placement.formation_index == formation_index)
            .unwrap()
            .placement
            .unit_id
    }

    fn direct_hit(
        sim: &Simulation,
        attacker: u64,
        target: FightActorRef,
        amount: i64,
    ) -> DamageHit {
        let source = &sim.actors[&attacker];
        let center_q32 = match target {
            FightActorRef::Unit(id) => (sim.actors[&id].x_q32, sim.actors[&id].z_q32),
            FightActorRef::Building(id) => {
                let b = sim.buildings.iter().find(|b| b.building_id == id).unwrap();
                (b.position.x, b.position.z)
            }
        };
        DamageHit {
            cause: None,
            source: Some(source.object_ref()),
            source_team: source.placement.team,
            team: source.placement.team,
            effect: EffectTarget::Opponent,
            amount,
            provider: Provider::Skill { melee: false },
            crosses_shields: false,
            shield_damage: None,
            projectile: None,
            skill_slot: Some(0),
            aimed: Some(target),
            center_q32,
            center_y_q32: None,
            strikes_buildings: true,
            splash_radius: 0,
            reach: Reach::Domain(UnitDomain::Ground),
            skill_damage: None,
            kind: HitKind::Primary,
            shield: None,
        }
    }

    #[test]
    fn flat_armor_scales_by_level_floors_at_one_withholds_on_flank_and_disables_on_emp() {
        let pack = base_reference_pack().clone();
        // `brawler.armor_plates` in packs/reference grants [50, 100, 150, ...].
        let yaml = br"kind: layout
round: 2
seed: 42
blue:
  techs:
    brawler: [armor_plates]
  units:
  - {name: brawler, index: 0, level: 3, position: {x: 5, y: -105}}
  - {name: brawler, index: 1, level: 1, position: {x: -325, y: 255}, travelling: true}
red:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -100}}
";
        let mut sim = build_sim(&pack, yaml);
        let lv3_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.placement.formation_index == 0)
            .unwrap()
            .placement
            .unit_id;
        let travelling_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0 && a.placement.formation_index == 1)
            .unwrap()
            .placement
            .unit_id;
        let sniper_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;

        // Apply +50% damage-taken multiplier to verify armor subtracts AFTER multipliers.
        {
            let actor = sim.actors.get_mut(&lv3_id).unwrap();
            actor.stats.overlays.channel(Channel::Buff).write(Entry {
                index: Index::AmplifyDamage,
                source: "TestAmp".into(),
                correction: Correction::Rate {
                    add: 1_i64 << 31, // +0.5
                    reduce: 0,
                },
            });
            actor.stats.refresh(&actor.rules).unwrap();
        }
        let life_before = sim.actors[&lv3_id].life;
        // 200 * 1.5 = 300, minus 150 level-3 flat armor = 150.
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(lv3_id), 200);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(life_before - sim.actors[&lv3_id].life, 150);

        // Positive damage below flat armor floors at 1.
        let life_before = sim.actors[&lv3_id].life;
        let small = direct_hit(&sim, sniper_id, FightActorRef::Unit(lv3_id), 10);
        sim.perform_damage(small, &mut Vec::new()).unwrap();
        assert_eq!(life_before - sim.actors[&lv3_id].life, 1);

        // Travelling flank unit does NOT receive flat armor until arrival.
        let travel_life = sim.actors[&travelling_id].life;
        let flank_hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(travelling_id), 100);
        sim.perform_damage(flank_hit, &mut Vec::new()).unwrap();
        assert_eq!(travel_life - sim.actors[&travelling_id].life, 100);

        // After ending travel, level-1 flat armor (50) activates.
        sim.end_super_deployment();
        let arrived_life = sim.actors[&travelling_id].life;
        let post_hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(travelling_id), 100);
        sim.perform_damage(post_hit, &mut Vec::new()).unwrap();
        assert_eq!(arrived_life - sim.actors[&travelling_id].life, 50);

        // EMP disables technology flat armor.
        sim.damage_rules.set_tech_disabled(travelling_id, true);
        let emp_life = sim.actors[&travelling_id].life;
        let emp_hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(travelling_id), 100);
        sim.perform_damage(emp_hit, &mut Vec::new()).unwrap();
        assert_eq!(emp_life - sim.actors[&travelling_id].life, 100);
    }

    #[test]
    fn lifesteal_truncates_q32_enforces_exclusivity_priority_emp_and_recover_disable() {
        let mut pack = base_reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.units.get_mut("brawler").unwrap().technologies.insert(
            "tech_leech".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::DamageRule(DamageRuleEffect {
                    trigger: DamageRuleTrigger::OnDamageDealt,
                    skill_scope: EffectSkillScope::Main,
                    guard: DamageRuleGuard {
                        exclusivity_group: Some("lifesteal".to_owned()),
                        priority: 0,
                        ..DamageRuleGuard::default()
                    },
                    action: DamageRuleAction::HealAttacker { ratio: 0.8 },
                })],
            },
        );
        rules.equipments.insert(
            "equip_leech".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![Effect::DamageRule(DamageRuleEffect {
                    trigger: DamageRuleTrigger::OnDamageDealt,
                    skill_scope: EffectSkillScope::AllSkills,
                    guard: DamageRuleGuard {
                        exclusivity_group: Some("lifesteal".to_owned()),
                        priority: 100,
                        ..DamageRuleGuard::default()
                    },
                    action: DamageRuleAction::HealAttacker { ratio: 0.9 },
                })],
            },
        );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    brawler: [tech_leech]
  units:
  - {name: brawler, index: 0, equipments: [equip_leech], position: {x: 5, y: -105}}
  - {name: brawler, index: 1, position: {x: 45, y: -105}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let both_id = find_unit(&sim, 0, 0);
        let tech_only_id = find_unit(&sim, 0, 1);
        let enemy_id = find_unit(&sim, 1, 0);

        // Equipment (0.9, priority 100) overrides tech (0.8, priority 0) without stacking.
        // Q32 truncation of 0.9: raw = 3_865_470_566 -> (100 * raw) >> 32 = 89.
        sim.actors.get_mut(&both_id).unwrap().life = 1000;
        let mut events = Vec::new();
        let hit = direct_hit(&sim, both_id, FightActorRef::Unit(enemy_id), 100);
        sim.perform_damage(hit, &mut events).unwrap();
        assert_eq!(sim.actors[&both_id].life, 1089);
        assert!(
            events
                .iter()
                .any(|e| e.payload == EventPayload::Healing { amount: 89 })
        );

        // Tech-only unit uses 0.8 (Q32 raw = 3_435_973_836 -> (20 * raw) >> 32 = 15, NOT 16).
        sim.actors.get_mut(&tech_only_id).unwrap().life = 1000;
        let hit = direct_hit(&sim, tech_only_id, FightActorRef::Unit(enemy_id), 20);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&tech_only_id].life, 1015);

        // Clamp to max_life.
        let max_life = sim.actors[&tech_only_id].stats.max_life();
        sim.actors.get_mut(&tech_only_id).unwrap().life = max_life - 5;
        let hit = direct_hit(&sim, tech_only_id, FightActorRef::Unit(enemy_id), 100);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&tech_only_id].life, max_life);

        // EMP disables tech lifesteal only; equipment lifesteal persists.
        sim.damage_rules.set_tech_disabled(tech_only_id, true);
        sim.damage_rules.set_tech_disabled(both_id, true);
        sim.actors.get_mut(&tech_only_id).unwrap().life = 1000;
        sim.actors.get_mut(&both_id).unwrap().life = 1000;
        let hit = direct_hit(&sim, tech_only_id, FightActorRef::Unit(enemy_id), 100);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&tech_only_id].life, 1000);
        let hit = direct_hit(&sim, both_id, FightActorRef::Unit(enemy_id), 100);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&both_id].life, 1089);

        // Recovery disable suppresses even equipment lifesteal.
        sim.damage_rules.set_recover_disabled(both_id, true);
        sim.actors.get_mut(&both_id).unwrap().life = 1000;
        let hit = direct_hit(&sim, both_id, FightActorRef::Unit(enemy_id), 100);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&both_id].life, 1000);
    }

    #[test]
    fn execute_rule_uses_level_threshold_skips_normal_damage_and_excludes_towers() {
        let mut pack = base_reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "exec_rounds".to_owned(),
                TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::DamageRule(DamageRuleEffect {
                        trigger: DamageRuleTrigger::OnPreDamage,
                        skill_scope: EffectSkillScope::Main,
                        guard: DamageRuleGuard {
                            target_kind: DamageTargetFilter::Unit,
                            ..DamageRuleGuard::default()
                        },
                        action: DamageRuleAction::Execute {
                            threshold: ScalarOrByLevel::ByLevel(vec![300, 600, 900]),
                            ignores_shield: true,
                        },
                    })],
                },
            );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    sniper: [exec_rounds]
  units:
  - {name: sniper, index: 0, level: 2, position: {x: 0, y: -100}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -105}}
  - {name: brawler, index: 1, position: {x: 45, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let sniper_id = find_unit(&sim, 0, 0);
        let low_id = find_unit(&sim, 1, 0);
        let high_id = find_unit(&sim, 1, 1);

        // Level 2 threshold is 600: unit at 450 HP is executed even on a 50-damage hit,
        // omitting skill_slot and projectile attribution.
        sim.actors.get_mut(&low_id).unwrap().life = 450;
        let mut events = Vec::new();
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(low_id), 50);
        sim.perform_damage(hit, &mut events).unwrap();
        assert!(!sim.actors[&low_id].alive());
        let dmg_ev = events
            .iter()
            .find(|e| matches!(e.payload, EventPayload::Damage { .. }))
            .expect("execute emits damage event");
        assert_eq!(dmg_ev.subject, None);
        assert_eq!(
            dmg_ev.payload,
            EventPayload::Damage {
                amount: 450,
                skill_slot: None,
            }
        );

        // Unit above threshold (601 HP) takes normal damage (50) with skill_slot Some(0).
        sim.actors.get_mut(&high_id).unwrap().life = 601;
        let mut events = Vec::new();
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(high_id), 50);
        sim.perform_damage(hit, &mut events).unwrap();
        assert_eq!(sim.actors[&high_id].life, 551);
        assert!(events.iter().any(|e| {
            e.payload
                == EventPayload::Damage {
                    amount: 50,
                    skill_slot: Some(0),
                }
        }));

        // Tower below threshold is NOT executed (target_kind: Unit).
        let tower = sim.buildings.iter_mut().find(|b| b.team_id == 1).unwrap();
        tower.life.current = 400;
        let tower_id = tower.building_id;
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Building(tower_id), 50);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        let tower = sim
            .buildings
            .iter()
            .find(|b| b.building_id == tower_id)
            .unwrap();
        assert_eq!(tower.life.current, 350);
    }

    #[test]
    fn percent_remaining_life_drains_sourceless_bypassing_armor_without_events_or_stats() {
        let mut pack = base_reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "ion_burn".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![
                        Effect::StatModifiers(StatModifiersEffect {
                            damage_rate: Some(ScalarOrByLevel::Scalar(-0.7)),
                            ..StatModifiersEffect::default()
                        }),
                        Effect::DamageRule(DamageRuleEffect {
                            trigger: DamageRuleTrigger::OnHit,
                            skill_scope: EffectSkillScope::AllSkills,
                            guard: DamageRuleGuard {
                                target_kind: DamageTargetFilter::Unit,
                                ..DamageRuleGuard::default()
                            },
                            action: DamageRuleAction::PercentRemainingLife { rate: 0.5 },
                        }),
                    ],
                },
            );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    sniper: [ion_burn]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -100}}
red:
  techs:
    brawler: [armor_plates]
  units:
  - {name: brawler, index: 0, level: 3, position: {x: 5, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let sniper_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let brawler_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1)
            .unwrap()
            .placement
            .unit_id;

        // Verify -0.7 attack damage rate applied (2000 * 0.3 = 600).
        let sniper = &sim.actors[&sniper_id];
        assert_eq!(sniper.stats.normal_damage(&sniper.rules), 600);

        // Brawler has 150 flat armor (level 3) and 10_000 HP.
        sim.actors.get_mut(&brawler_id).unwrap().life = 10_000;
        let mut events = Vec::new();
        // Primary 600 - 150 flat armor = 450 -> remaining 9550.
        // Post-hit drain = trunc(9550 * 0.5) = 4775 (bypasses armor!) -> final HP 4775.
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(brawler_id), 600);
        sim.perform_damage(hit, &mut events).unwrap();
        assert_eq!(sim.actors[&brawler_id].life, 4775);

        // Only ONE Damage event (the primary 450) was emitted; sourceless drain emitted none.
        let damage_events: Vec<_> = events
            .iter()
            .filter_map(|e| match e.payload {
                EventPayload::Damage { amount, .. } => Some(amount),
                _ => None,
            })
            .collect();
        assert_eq!(damage_events, vec![450]);
    }

    #[test]
    fn secondary_splash_excludes_primary_and_stops_after_shooter_death_cleanup() {
        let mut pack = base_reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "shock_ring".to_owned(),
                TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::DamageRule(DamageRuleEffect {
                        trigger: DamageRuleTrigger::OnHit,
                        skill_scope: EffectSkillScope::Main,
                        guard: DamageRuleGuard::default(),
                        action: DamageRuleAction::SecondarySplash {
                            damage: 75,
                            splash_radius: 30.0,
                            hits_main_target: false,
                            affected_by_buff: true,
                            apply_buff: None,
                        },
                    })],
                },
            );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    sniper: [shock_ring]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -100}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -105}}
  - {name: brawler, index: 1, position: {x: 35, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let sniper_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .unwrap()
            .placement
            .unit_id;
        let primary_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.formation_index == 0)
            .unwrap()
            .placement
            .unit_id;
        let neighbor_id = sim
            .actors
            .values()
            .find(|a| a.placement.team == 1 && a.placement.formation_index == 1)
            .unwrap()
            .placement
            .unit_id;

        // Add an ordinary non-tower +100% attack-damage buff to sniper: secondary splash
        // must IGNORE it and deal base 75 to neighbor only.
        {
            let sniper = sim.actors.get_mut(&sniper_id).unwrap();
            sniper.stats.overlays.channel(Channel::Buff).write(Entry {
                index: Index::AttackDamage,
                source: "OrdinaryDamageBuff".into(),
                correction: Correction::Rate {
                    add: 1_i64 << 32,
                    reduce: 0,
                },
            });
            sniper.stats.refresh(&sniper.rules).unwrap();
        }
        let p_before = sim.actors[&primary_id].life;
        let n_before = sim.actors[&neighbor_id].life;
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(primary_id), 200);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(p_before - sim.actors[&primary_id].life, 200);
        assert_eq!(n_before - sim.actors[&neighbor_id].life, 75);

        // Same-tick shooter death (life == 0 before death cleanup) still fires secondary splash.
        sim.actors.get_mut(&sniper_id).unwrap().life = 0;
        let n_before = sim.actors[&neighbor_id].life;
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(primary_id), 200);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(n_before - sim.actors[&neighbor_id].life, 75);

        // After end-of-tick death cleanup runs, subsequent ticks suppress secondary splash.
        sim.on_damage_rules_unit_dead(sniper_id);
        let n_before = sim.actors[&neighbor_id].life;
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(primary_id), 200);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(n_before - sim.actors[&neighbor_id].life, 0);
    }

    #[test]
    fn chain_bounce_delays_four_ticks_scales_damage_draws_rng_and_clears_ignore_on_death() {
        let mut pack = base_reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "arc_chain".to_owned(),
                TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::DamageRule(DamageRuleEffect {
                        trigger: DamageRuleTrigger::OnHit,
                        skill_scope: EffectSkillScope::Main,
                        guard: DamageRuleGuard::default(),
                        action: DamageRuleAction::ChainBounce {
                            select_range: 60.0,
                            preferred_range: 25.0,
                            delay: 0.2,
                            max_hops: 1,
                            damage_rate_per_hop: 0.35,
                        },
                    })],
                },
            );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    sniper: [arc_chain]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -100}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -105}}
  - {name: brawler, index: 1, position: {x: 35, y: -105}}
  - {name: brawler, index: 2, position: {x: 75, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let sniper_id = find_unit(&sim, 0, 0);
        let primary_id = find_unit(&sim, 1, 0);
        let near_id = find_unit(&sim, 1, 1);
        let far_id = find_unit(&sim, 1, 2);

        // Snapshot expected team RNG state after 1 unconditional draw on `[0, 0]`.
        let mut expected_rng = sim.team_random[&0];
        let _ = expected_rng.next_between_inclusive(0, 0);

        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(primary_id), 200);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();

        let near_before = sim.actors[&near_id].life;
        let far_before = sim.actors[&far_id].life;
        // First 3 ticks do not bounce yet (elapsed < 0.2s).
        for step in 1..=3 {
            sim.update_timers(step, &mut Vec::new()).unwrap();
            assert_eq!(sim.actors[&near_id].life, near_before);
        }
        // Tick 4 bounces to preferred candidate `near_id` (within 25m) for
        // trunc(2000 * 0.35_q32) = 699, consuming 1 RNG draw even though len == 1.
        sim.update_timers(4, &mut Vec::new()).unwrap();
        let expected_bounce = i64::try_from((2000_i128 * 1_503_238_553_i128) >> 32).unwrap();
        assert_eq!(near_before - sim.actors[&near_id].life, expected_bounce);
        assert_eq!(sim.actors[&far_id].life, far_before);
        // Verify RNG advanced by exactly 1 draw.
        assert_eq!(
            sim.team_random
                .get_mut(&0)
                .unwrap()
                .next_between_inclusive(0, 1000),
            expected_rng.next_between_inclusive(0, 1000)
        );

        // Host death clears ignore set WITHOUT cancelling queued bounce timers,
        // allowing an in-flight bounce to hit `primary_id` again when no other
        // enemy is in preferred range.
        sim.actors.get_mut(&near_id).unwrap().life = 0;
        sim.actors.get_mut(&far_id).unwrap().life = 0;
        let primary_before = sim.actors[&primary_id].life;
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(primary_id), 200);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();
        assert_eq!(primary_before - sim.actors[&primary_id].life, 200);
        sim.on_damage_rules_unit_dead(sniper_id);
        let after_primary = sim.actors[&primary_id].life;
        for step in 5..=8 {
            sim.update_timers(step, &mut Vec::new()).unwrap();
        }
        assert_eq!(
            after_primary - sim.actors[&primary_id].life,
            expected_bounce
        );
    }

    #[test]
    fn chain_bounce_never_reschedules_nested_chain_even_when_primary_only_is_false() {
        let mut pack = base_reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "arc_chain_default_guard".to_owned(),
                TechSpec {
                    supply: 200,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::DamageRule(DamageRuleEffect {
                        trigger: DamageRuleTrigger::OnHit,
                        skill_scope: EffectSkillScope::Main,
                        guard: DamageRuleGuard {
                            primary_only: false,
                            ..DamageRuleGuard::default()
                        },
                        action: DamageRuleAction::ChainBounce {
                            select_range: 60.0,
                            preferred_range: 25.0,
                            delay: 0.2,
                            max_hops: 1,
                            damage_rate_per_hop: 0.35,
                        },
                    })],
                },
            );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    sniper: [arc_chain_default_guard]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -100}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -105}}
  - {name: brawler, index: 1, position: {x: 35, y: -105}}
  - {name: brawler, index: 2, position: {x: 65, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let sniper_id = find_unit(&sim, 0, 0);
        let u0 = find_unit(&sim, 1, 0);
        let u1 = find_unit(&sim, 1, 1);
        let u2 = find_unit(&sim, 1, 2);

        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(u0), 200);
        sim.perform_damage(hit, &mut Vec::new()).unwrap();

        let mut events = Vec::new();
        for step in 1..=16 {
            sim.update_timers(step, &mut events).unwrap();
        }
        let bounce_events: Vec<_> = events
            .iter()
            .filter(|e| matches!(e.payload, EventPayload::Damage { .. }))
            .collect();
        assert_eq!(
            bounce_events.len(),
            1,
            "max_hops=1 must bounce once without scheduling nested chains"
        );
        assert_eq!(sim.actors[&u2].life, sim.actors[&u2].stats.max_life());
        assert!(sim.actors[&u1].life < sim.actors[&u1].stats.max_life());
    }

    #[test]
    fn lifesteal_target_kind_unit_ignores_building_damage_in_tower_and_mixed_splash() {
        let mut pack = base_reference_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies
            .insert(
                "unit_only_leech".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![Effect::DamageRule(DamageRuleEffect {
                        trigger: DamageRuleTrigger::OnDamageDealt,
                        skill_scope: EffectSkillScope::Main,
                        guard: DamageRuleGuard {
                            target_kind: DamageTargetFilter::Unit,
                            ..DamageRuleGuard::default()
                        },
                        action: DamageRuleAction::HealAttacker { ratio: 0.5 },
                    })],
                },
            );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    sniper: [unit_only_leech]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -100}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let sniper_id = find_unit(&sim, 0, 0);
        let brawler_id = find_unit(&sim, 1, 0);
        let tower_id = sim
            .buildings
            .iter()
            .find(|b| b.team_id == 1)
            .unwrap()
            .building_id;

        // Tower-only hit grants zero healing under `target_kind: Unit`.
        sim.actors.get_mut(&sniper_id).unwrap().life = 500;
        let tower_hit = direct_hit(&sim, sniper_id, FightActorRef::Building(tower_id), 200);
        sim.perform_damage(tower_hit, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&sniper_id].life, 500);

        // Mixed splash hitting both brawler (200) and tower (200) heals ONLY from
        // the brawler's 200 damage (trunc(200 * 0.5) = 100, NOT 200).
        let (bx, bz) = (sim.actors[&brawler_id].x_q32, sim.actors[&brawler_id].z_q32);
        sim.buildings
            .iter_mut()
            .find(|b| b.building_id == tower_id)
            .unwrap()
            .position = mechcore_mcfr::QVec3 { x: bx, y: 0, z: bz };
        let mut splash = direct_hit(&sim, sniper_id, FightActorRef::Unit(brawler_id), 200);
        splash.splash_radius = 20_000;
        sim.perform_damage(splash, &mut Vec::new()).unwrap();
        assert_eq!(sim.actors[&sniper_id].life, 600);
    }

    #[test]
    fn execute_evaluates_threshold_inside_rule_search_so_higher_threshold_matches() {
        let mut pack = base_reference_pack().clone();
        let techs = &mut std::sync::Arc::make_mut(&mut pack.rules)
            .units
            .get_mut("sniper")
            .unwrap()
            .technologies;
        techs.insert(
            "a_low_exec".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::DamageRule(DamageRuleEffect {
                    trigger: DamageRuleTrigger::OnPreDamage,
                    skill_scope: EffectSkillScope::Main,
                    guard: DamageRuleGuard {
                        target_kind: DamageTargetFilter::Unit,
                        ..DamageRuleGuard::default()
                    },
                    action: DamageRuleAction::Execute {
                        threshold: ScalarOrByLevel::Scalar(100),
                        ignores_shield: true,
                    },
                })],
            },
        );
        techs.insert(
            "z_high_exec".to_owned(),
            TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![Effect::DamageRule(DamageRuleEffect {
                    trigger: DamageRuleTrigger::OnPreDamage,
                    skill_scope: EffectSkillScope::Main,
                    guard: DamageRuleGuard {
                        target_kind: DamageTargetFilter::Unit,
                        ..DamageRuleGuard::default()
                    },
                    action: DamageRuleAction::Execute {
                        threshold: ScalarOrByLevel::Scalar(500),
                        ignores_shield: true,
                    },
                })],
            },
        );
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  techs:
    sniper: [a_low_exec, z_high_exec]
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -100}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -105}}
";
        let mut sim = build_sim(&pack, yaml);
        let sniper_id = find_unit(&sim, 0, 0);
        let brawler_id = find_unit(&sim, 1, 0);
        sim.actors.get_mut(&brawler_id).unwrap().life = 300;
        let mut events = Vec::new();
        let hit = direct_hit(&sim, sniper_id, FightActorRef::Unit(brawler_id), 50);
        sim.perform_damage(hit, &mut events).unwrap();
        assert!(!sim.actors[&brawler_id].alive());
        assert!(events.iter().any(|e| {
            e.payload
                == EventPayload::Damage {
                    amount: 300,
                    skill_slot: None,
                }
        }));
    }
}
