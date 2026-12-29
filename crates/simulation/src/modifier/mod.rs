//! Pre-battle modifier compilation for unit technologies, equipments,
//! specialists, chain facility upgrades, and facility actions from `ModPack`
//! v2 [`CompiledCatalog`].
//!
//! Supported pure-stat modifiers, conditional self-modifiers, allied-aura
//! equipment modifiers, and flank travel-time scaling compile directly into
//! [`Entry`] overlay corrections, [`ExperienceRate`] multipliers, and side-wide
//! travel-time rates. Economy-only specialists, economy-only facility actions,
//! and `free_redeploy` deployment traits compile as combat no-ops. Every
//! deferred item or extra skill-slot technology fails closed with a crisp
//! reason.

mod effects;

use std::collections::BTreeMap;

use mechcore_document::CompiledCatalog;
use mechcore_modpack::{
    BehaviorEffect, CompiledBehavior, CompiledBehaviorAction, CompiledBehaviorSet,
    fixed::Q32_ONE,
    pack_rules::{DeploymentTraitKind, Effect, EffectCondition, UnitFilter},
    skills::{SkillSlotRole, SlotUnlock},
};

use crate::{
    Error, Result,
    data::{Channel, Entry, ExperienceRate, Index},
    rules::{ExtraSkillConfig, UnitConfig, compile_extra_skill_slot},
};

pub(crate) use effects::{
    BoundBehavior, BoundBuffDeathSummon, BoundBuffImmunity, BoundBuffTrigger, BoundCarriedShield,
    BoundDamageAction, BoundDamageRule, BoundDeathSummon, BoundPersonalShield, BoundProductionLine,
    BoundRebirth, BoundSiegeMode, BoundSquadLink, BoundUnitInterceptor, CompiledBuff,
    CompiledBuffStackCondition, CompiledBuffStacking, CompiledInterceptConfig,
    CompiledSquadLinkMode, CompiledSweepOverride as SweepOverrideSpec, MAKE_SOURCE,
    ProductionArrival, RebirthFollow, RuleSourceKind, SquadLinkKey, UnitRuntimeTraits,
    evaluate_behavior_stat_overlay,
};
use effects::{
    CompiledBuffImmunity, CompiledBuffTrigger, CompiledDamageRule, CompiledDeathSummon,
    CompiledInterceptMissile, CompiledProduction, CompiledShieldEffect, CompiledSiegeMode,
    CompiledSquadLink, CompiledStatModifier, CompiledSweepOverride, CompiledTargetingRule,
};

/// Overlay source tag written by equipments, `emp_immune` unit technologies,
/// specialists, chain facility upgrades, and facility actions.
pub(crate) const MODIFIER_SOURCE: &str = "Modifier";

/// Overlay source tag distinguishing non-`emp_immune` unit technology modifiers
/// that are suspended while technologies are EMP-disabled.
pub(crate) const TECH_MODIFIER_SOURCE: &str = "TechModifier";

/// Overlay source tag written by side-wide allied-aura equipment modifiers.
pub(crate) const RELATED_SOURCE: &str = "RelatedEquipment";

/// Single-source technology effect category that higher-priority equipment can
/// supersede, suppressing its EMP refresh source when overridden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EmpSingleSourceKind {
    PersonalShield,
    CarriedShield,
    HealAttacker,
    BehaviorTemplate(String),
}

/// Per-technology stat and targeting overlay group suppressed and restored as
/// an atomic source when EMP disables or re-enables a unit's technologies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmpTechSource {
    pub(crate) source_id: i32,
    pub(crate) changes_domain: bool,
    pub(crate) corrections: Vec<(Channel, Entry)>,
    pub(crate) inverse_air_extra_skills: bool,
    pub(crate) superseded_if: Option<EmpSingleSourceKind>,
}

#[derive(Debug, Clone, Default)]
struct CompiledTechnologyBody {
    stat_modifiers: Vec<CompiledStatModifier>,
    targeting_rules: Vec<CompiledTargetingRule>,
    sweep_overrides: Vec<CompiledSweepOverride>,
    rvo_team_group: bool,
    damage_rules: Vec<CompiledDamageRule>,
    squad_links: Vec<CompiledSquadLink>,
    intercept_missiles: Vec<CompiledInterceptMissile>,
    behaviors: Vec<(Option<String>, CompiledBehavior)>,
    shields: Vec<CompiledShieldEffect>,
    buff_triggers: Vec<CompiledBuffTrigger>,
    buff_immunities: Vec<CompiledBuffImmunity>,
    siege_modes: Vec<CompiledSiegeMode>,
    extra_skills: Vec<ExtraSkillConfig>,
    production_lines: Vec<BoundProductionLine>,
    surfacing_production: Option<BoundProductionLine>,
    death_summon: Option<CompiledDeathSummon>,
    rebirth: Option<BoundRebirth>,
    free_redeploy: bool,
}

#[derive(Debug, Clone)]
struct CompiledTechnology {
    unit_slug: String,
    #[cfg(all(test, feature = "mechabellum-tests"))]
    tech_slug: String,
    emp_immune: bool,
    outcome: std::result::Result<CompiledTechnologyBody, String>,
}

#[derive(Debug, Clone)]
struct AlliedAura {
    exclude_equipment_id: Option<i32>,
    condition: Option<EffectCondition>,
    modifier: CompiledStatModifier,
}

#[derive(Debug, Clone, Default)]
struct CompiledEquipmentBody {
    /// `(condition, reaches_extra_skills, modifier)`.
    self_modifiers: Vec<(Option<EffectCondition>, bool, CompiledStatModifier)>,
    allied_auras: Vec<AlliedAura>,
    targeting_rules: Vec<CompiledTargetingRule>,
    sweep_overrides: Vec<CompiledSweepOverride>,
    rvo_team_group: bool,
    damage_rules: Vec<CompiledDamageRule>,
    squad_links: Vec<CompiledSquadLink>,
    behaviors: Vec<(Option<String>, CompiledBehavior)>,
    shields: Vec<CompiledShieldEffect>,
    buff_triggers: Vec<CompiledBuffTrigger>,
    buff_immunities: Vec<CompiledBuffImmunity>,
    siege_modes: Vec<CompiledSiegeMode>,
    production_lines: Vec<BoundProductionLine>,
    free_redeploy: bool,
}

#[derive(Debug, Clone)]
struct CompiledEquipment {
    #[cfg(all(test, feature = "mechabellum-tests"))]
    slug: String,
    filter: Option<UnitFilter>,
    outcome: std::result::Result<CompiledEquipmentBody, String>,
}

#[derive(Debug, Clone, Default)]
struct CompiledSpecialistBody {
    unit_modifiers: Vec<CompiledStatModifier>,
    behaviors: Vec<(Option<String>, CompiledBehavior)>,
    flank_travel_time_rate: i64,
    mine_damage_rate: i64,
    shield_energy_rate: i64,
}

#[derive(Debug, Clone)]
struct CompiledSpecialist {
    #[cfg(all(test, feature = "mechabellum-tests"))]
    slug: String,
    filter: Option<UnitFilter>,
    outcome: std::result::Result<CompiledSpecialistBody, String>,
}

#[derive(Debug, Clone)]
struct CompiledFacilityAction {
    #[cfg(all(test, feature = "mechabellum-tests"))]
    slug: String,
    #[cfg(all(test, feature = "mechabellum-tests"))]
    fight_visible: bool,
    filter: Option<UnitFilter>,
    outcome: std::result::Result<Vec<CompiledStatModifier>, String>,
}

/// Compiled pre-battle modifier tables for one [`CompiledCatalog`].
#[derive(Debug, Clone)]
pub(crate) struct ModifierTable {
    technologies: BTreeMap<i32, CompiledTechnology>,
    equipments: BTreeMap<i32, CompiledEquipment>,
    specialists: BTreeMap<i32, CompiledSpecialist>,
    facility_actions: BTreeMap<i32, CompiledFacilityAction>,
}

impl ModifierTable {
    /// Compiles all technologies, equipments, specialists, chain facility
    /// upgrades, and facility actions declared by `doc`.
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Self {
        let mut technologies = BTreeMap::new();
        for (unit_slug, unit) in &doc.rules.units {
            let mut unlocked_by_tech: BTreeMap<
                &str,
                Vec<(&str, &mechcore_modpack::skills::SkillSlotSpec)>,
            > = BTreeMap::new();
            for (slot_id, slot) in &unit.skill_slots {
                if slot.role() == SkillSlotRole::Extra
                    && let SlotUnlock::Tech { tech } = &slot.unlock
                {
                    unlocked_by_tech
                        .entry(tech.as_str())
                        .or_default()
                        .push((slot_id.as_str(), slot));
                }
            }
            for slots in unlocked_by_tech.values_mut() {
                slots.sort_by_key(|(slot_id, slot)| (slot.order, *slot_id));
            }

            for (tech_slug, tech) in &unit.technologies {
                let Some(tech_id) = doc.ids.technology_id(unit_slug, tech_slug) else {
                    continue;
                };
                let unlocked_slots = unlocked_by_tech
                    .get(tech_slug.as_str())
                    .map_or(&[][..], Vec::as_slice);
                let outcome = if tech.deferred {
                    Err(format!(
                        "technology {unit_slug}.{tech_slug} is deferred and not enabled in this simulator stage"
                    ))
                } else {
                    compile_technology_body(
                        &format!("technology {unit_slug}.{tech_slug}"),
                        unit_slug,
                        tech_slug,
                        tech_id,
                        tech.emp_immune,
                        &tech.effects,
                        unlocked_slots,
                        doc,
                        &doc.behaviors,
                    )
                };
                technologies.insert(
                    tech_id,
                    CompiledTechnology {
                        unit_slug: unit_slug.clone(),
                        #[cfg(all(test, feature = "mechabellum-tests"))]
                        tech_slug: tech_slug.clone(),
                        emp_immune: tech.emp_immune,
                        outcome,
                    },
                );
            }
        }

        let mut equipments = BTreeMap::new();
        for (slug, equip) in &doc.rules.equipments {
            let Some(&equip_id) = doc.ids.equipments.get(slug) else {
                continue;
            };
            let outcome = if equip.deferred {
                Err(format!(
                    "equipment {slug:?} is deferred and not enabled in this simulator stage"
                ))
            } else {
                compile_equipment_effects(
                    &format!("equipment {slug:?}"),
                    slug,
                    equip_id,
                    &equip.effects,
                    doc,
                    &doc.ids.equipments,
                    &doc.behaviors,
                )
            };
            equipments.insert(
                equip_id,
                CompiledEquipment {
                    #[cfg(all(test, feature = "mechabellum-tests"))]
                    slug: slug.clone(),
                    filter: equip.filter.clone(),
                    outcome,
                },
            );
        }

        let specialists = compile_specialists(doc);
        let facility_actions = compile_facility_actions(doc);

        Self {
            technologies,
            equipments,
            specialists,
            facility_actions,
        }
    }

    /// Validates that specialist or chain facility upgrade `specialist_id` is
    /// supported in this stage.
    pub(crate) fn check_specialist(&self, specialist_id: i32) -> Result<()> {
        let Some(entry) = self.specialists.get(&specialist_id) else {
            return Err(Error::new(format!(
                "specialist {specialist_id} is not defined in the loaded catalog"
            )));
        };
        entry.outcome.as_ref().map(|_| ()).map_err(Error::new)
    }

    /// Validates that researched technology `tech_id` is supported in this stage.
    pub(crate) fn check_technology(&self, tech_id: i32) -> Result<()> {
        let Some(entry) = self.technologies.get(&tech_id) else {
            return Err(Error::new(format!(
                "technology {tech_id} is not defined in the loaded catalog"
            )));
        };
        entry.outcome.as_ref().map(|_| ()).map_err(Error::new)
    }

    /// Validates that facility action `action_id` is supported in this stage.
    pub(crate) fn check_facility_action(&self, action_id: i32) -> Result<()> {
        let Some(entry) = self.facility_actions.get(&action_id) else {
            return Err(Error::new(format!(
                "facility action {action_id} is not defined in the loaded catalog"
            )));
        };
        entry.outcome.as_ref().map(|_| ()).map_err(Error::new)
    }

    /// Returns the combined side-wide flank travel-time rate (Q32.32) for
    /// `specialist_ids`.
    pub(crate) fn flank_travel_time_rate(&self, specialist_ids: &[i32]) -> Result<i64> {
        let mut total = 0_i64;
        for &specialist_id in specialist_ids {
            let Some(entry) = self.specialists.get(&specialist_id) else {
                return Err(Error::new(format!(
                    "specialist {specialist_id} is not defined in the loaded catalog"
                )));
            };
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            total = total.saturating_add(body.flank_travel_time_rate);
        }
        if Q32_ONE.saturating_add(total) <= 0 {
            return Err(Error::new(
                "combined flank travel time rate reduces travel duration to zero or below",
            ));
        }
        Ok(total)
    }

    /// Returns the combined side-wide sentry-missile damage rate (Q32.32) for
    /// `specialist_ids`.
    pub(crate) fn mine_damage_rate(&self, specialist_ids: &[i32]) -> Result<i64> {
        let mut total = 0_i64;
        for &specialist_id in specialist_ids {
            let Some(entry) = self.specialists.get(&specialist_id) else {
                return Err(Error::new(format!(
                    "specialist {specialist_id} is not defined in the loaded catalog"
                )));
            };
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            total = total.saturating_add(body.mine_damage_rate);
        }
        if Q32_ONE.saturating_add(total) <= 0 {
            return Err(Error::new(
                "combined mine damage rate reduces mine damage to zero or below",
            ));
        }
        Ok(total)
    }

    /// Returns the combined side-wide shield contraption energy rate (Q32.32)
    /// for `specialist_ids`.
    pub(crate) fn shield_energy_rate(&self, specialist_ids: &[i32]) -> Result<i64> {
        let mut total = 0_i64;
        for &specialist_id in specialist_ids {
            let Some(entry) = self.specialists.get(&specialist_id) else {
                return Err(Error::new(format!(
                    "specialist {specialist_id} is not defined in the loaded catalog"
                )));
            };
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            total = total.saturating_add(body.shield_energy_rate);
        }
        if Q32_ONE.saturating_add(total) <= 0 {
            return Err(Error::new(
                "combined shield energy rate reduces shield energy to zero or below",
            ));
        }
        Ok(total)
    }

    /// Evaluates active specialists and expanded chain facility upgrades for a
    /// unit matching `rules` at `level`, appending overlay entries, bound
    /// behaviors, and updating formation-level `exp_rate`.
    pub(crate) fn apply_specialists(
        &self,
        specialist_ids: &[i32],
        rules: &UnitConfig,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        exp_rate: &mut ExperienceRate,
        behaviors: &mut Vec<BoundBehavior>,
    ) -> Result<()> {
        let category = rules.category();
        for &specialist_id in specialist_ids {
            let Some(entry) = self.specialists.get(&specialist_id) else {
                return Err(Error::new(format!(
                    "specialist {specialist_id} is not defined in the loaded catalog"
                )));
            };
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            if (body.unit_modifiers.is_empty() && body.behaviors.is_empty())
                || entry
                    .filter
                    .as_ref()
                    .is_some_and(|filter| !filter.matches(&category))
            {
                continue;
            }
            let mut raw = Vec::new();
            for modifier in &body.unit_modifiers {
                modifier.evaluate(level, &mut raw, exp_rate);
            }
            out.extend(raw.into_iter().map(|(channel, index, correction)| {
                (
                    channel,
                    Entry {
                        index,
                        source: MODIFIER_SOURCE.into(),
                        correction,
                    },
                )
            }));
            for (template, machine) in &body.behaviors {
                behaviors.push(BoundBehavior {
                    source_kind: RuleSourceKind::Specialist,
                    source_id: specialist_id,
                    emp_immune: true,
                    level,
                    template: template.clone(),
                    machine: machine.clone(),
                });
            }
        }
        Ok(())
    }

    /// Evaluates domain-conditional specialist / chain-upgrade corrections for
    /// `rules` at `level`, pairing each entry with the [`crate::rules::UnitDomain`]
    /// in which it applies (specialists matching both domains or neither are
    /// omitted). Used when a domain-transition behavior switches a unit's
    /// modifier domain between `Ground` and `Air`.
    pub(crate) fn specialist_domain_corrections(
        &self,
        specialist_ids: &[i32],
        rules: &UnitConfig,
        level: i64,
    ) -> Result<Vec<(crate::rules::UnitDomain, Channel, Entry)>> {
        let base_category = rules.category();
        let mut written = Vec::new();
        for &specialist_id in specialist_ids {
            let Some(entry) = self.specialists.get(&specialist_id) else {
                return Err(Error::new(format!(
                    "specialist {specialist_id} is not defined in the loaded catalog"
                )));
            };
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            let Some(filter) = entry.filter.as_ref() else {
                continue;
            };
            if body.unit_modifiers.is_empty() || !filter.by_domain() {
                continue;
            }
            let reaches = |ground: bool| {
                let category = mechcore_modpack::Category {
                    ground,
                    ..base_category
                };
                filter.matches(&category)
            };
            let domain = match (reaches(true), reaches(false)) {
                (true, false) => crate::rules::UnitDomain::Ground,
                (false, true) => crate::rules::UnitDomain::Air,
                _ => continue,
            };
            let mut raw = Vec::new();
            let mut ignored_exp = ExperienceRate::default();
            for modifier in &body.unit_modifiers {
                modifier.evaluate(level, &mut raw, &mut ignored_exp);
            }
            written.extend(raw.into_iter().map(|(channel, index, correction)| {
                (
                    domain,
                    channel,
                    Entry {
                        index,
                        source: MODIFIER_SOURCE.into(),
                        correction,
                    },
                )
            }));
        }
        Ok(written)
    }

    /// Evaluates researched technologies belonging to `unit_slug` at `level`,
    /// appending overlay entries, reactive damage rules, squad links, unit
    /// interceptors, combat behaviors, updating `unit_exp_rate`, and populating
    /// side-table `traits`.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(crate) fn apply_technologies(
        &self,
        tech_ids: &[i32],
        unit_slug: &str,
        rules: &UnitConfig,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        unit_exp_rate: &mut ExperienceRate,
        traits: &mut UnitRuntimeTraits,
        damage_rules: &mut Vec<BoundDamageRule>,
        squad_links: &mut Vec<BoundSquadLink>,
        unit_interceptors: &mut Vec<BoundUnitInterceptor>,
        behaviors: &mut Vec<BoundBehavior>,
        personal_shields: &mut Vec<BoundPersonalShield>,
        carried_shields: &mut Vec<BoundCarriedShield>,
        buff_triggers: &mut Vec<BoundBuffTrigger>,
        buff_immunities: &mut Vec<BoundBuffImmunity>,
        siege_modes: &mut Vec<BoundSiegeMode>,
        extra_skills: &mut Vec<ExtraSkillConfig>,
        production_lines: &mut Vec<BoundProductionLine>,
        surfacing_production: &mut Option<BoundProductionLine>,
        death_summon: &mut Option<BoundDeathSummon>,
        rebirth: &mut Option<BoundRebirth>,
        emp_tech_sources: &mut Vec<EmpTechSource>,
    ) -> Result<()> {
        for &tech_id in tech_ids {
            let Some(entry) = self.technologies.get(&tech_id) else {
                return Err(Error::new(format!(
                    "technology {tech_id} is not defined in the loaded catalog"
                )));
            };
            if entry.unit_slug != unit_slug {
                continue;
            }
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            let emp_affected = !entry.emp_immune;
            let mut raw = Vec::new();
            for modifier in &body.stat_modifiers {
                modifier.evaluate(level, &mut raw, unit_exp_rate);
            }
            let mut inverse_air_extra_skills = false;
            for rule in &body.targeting_rules {
                inverse_air_extra_skills |= rule.inverses_air_extra_skills();
                rule.evaluate(rules, emp_affected, &mut raw, traits)?;
            }
            for &sweep in &body.sweep_overrides {
                traits.apply_sweep_override(sweep, emp_affected);
            }
            if body.rvo_team_group {
                traits.rvo_team_group = true;
            }
            let source = if emp_affected {
                TECH_MODIFIER_SOURCE
            } else {
                MODIFIER_SOURCE
            };
            let tech_damage_reduce_rate_base: Vec<Entry> = raw
                .iter()
                .filter(|&&(channel, index, _)| {
                    channel == Channel::Skill && index == Index::DamageReduceRateBase
                })
                .map(|&(_, index, correction)| Entry {
                    index,
                    source: source.into(),
                    correction,
                })
                .collect();
            let entries: Vec<(Channel, Entry)> = raw
                .into_iter()
                .map(|(channel, index, correction)| {
                    (
                        channel,
                        Entry {
                            index,
                            source: source.into(),
                            correction,
                        },
                    )
                })
                .collect();
            if emp_affected {
                let no_other_effects = body.targeting_rules.is_empty()
                    && body.sweep_overrides.is_empty()
                    && !body.rvo_team_group
                    && body.squad_links.is_empty()
                    && body.intercept_missiles.is_empty()
                    && body.buff_triggers.is_empty()
                    && body.buff_immunities.is_empty()
                    && body.siege_modes.is_empty()
                    && body.extra_skills.is_empty()
                    && body.production_lines.is_empty()
                    && body.surfacing_production.is_none()
                    && body.death_summon.is_none()
                    && body.rebirth.is_none();
                let superseded_if = if no_other_effects
                    && body.damage_rules.is_empty()
                    && body.behaviors.is_empty()
                    && body.shields.len() == 1
                {
                    match body.shields[0] {
                        CompiledShieldEffect::Personal { .. } => {
                            Some(EmpSingleSourceKind::PersonalShield)
                        }
                        CompiledShieldEffect::CarriedDome { .. } => {
                            Some(EmpSingleSourceKind::CarriedShield)
                        }
                    }
                } else if no_other_effects
                    && body.shields.is_empty()
                    && body.behaviors.is_empty()
                    && body.damage_rules.len() == 1
                    && matches!(
                        body.damage_rules[0].action,
                        effects::CompiledDamageAction::HealAttacker { .. }
                    )
                {
                    Some(EmpSingleSourceKind::HealAttacker)
                } else if no_other_effects
                    && body.shields.is_empty()
                    && body.damage_rules.is_empty()
                    && body.behaviors.len() == 1
                    && let Some(template) = &body.behaviors[0].0
                {
                    Some(EmpSingleSourceKind::BehaviorTemplate(template.clone()))
                } else {
                    None
                };
                let changes_domain = body.behaviors.iter().any(|(_, m)| m.changes_domain());
                emp_tech_sources.push(EmpTechSource {
                    source_id: tech_id,
                    changes_domain,
                    corrections: entries.clone(),
                    inverse_air_extra_skills,
                    superseded_if,
                });
            }
            out.extend(entries);
            for rule in &body.damage_rules {
                damage_rules.push(rule.bind(
                    RuleSourceKind::Technology,
                    tech_id,
                    entry.emp_immune,
                    level,
                ));
            }
            for (decl_idx, link) in body.squad_links.iter().enumerate() {
                let decl_index = u16::try_from(decl_idx)
                    .map_err(|_| Error::new("squad_link declaration index exceeds u16"))?;
                squad_links.push(link.bind(
                    RuleSourceKind::Technology,
                    tech_id,
                    decl_index,
                    entry.emp_immune,
                ));
            }
            for &intercept in &body.intercept_missiles {
                unit_interceptors.push(intercept.bind(tech_id, entry.emp_immune));
            }
            for (template, machine) in &body.behaviors {
                behaviors.push(BoundBehavior {
                    source_kind: RuleSourceKind::Technology,
                    source_id: tech_id,
                    emp_immune: entry.emp_immune,
                    level,
                    template: template.clone(),
                    machine: machine.clone(),
                });
            }
            for shield in &body.shields {
                shield.bind(
                    RuleSourceKind::Technology,
                    tech_id,
                    entry.emp_immune,
                    level,
                    personal_shields,
                    carried_shields,
                );
            }
            for (decl_idx, trigger) in body.buff_triggers.iter().enumerate() {
                let decl_index = u16::try_from(decl_idx)
                    .map_err(|_| Error::new("buff_trigger declaration index exceeds u16"))?;
                buff_triggers.push(trigger.bind(
                    RuleSourceKind::Technology,
                    tech_id,
                    decl_index,
                    entry.emp_immune,
                ));
            }
            for immunity in &body.buff_immunities {
                buff_immunities.push(immunity.bind(
                    RuleSourceKind::Technology,
                    tech_id,
                    entry.emp_immune,
                ));
            }
            for &siege in &body.siege_modes {
                siege_modes.push(siege.bind(RuleSourceKind::Technology, tech_id, entry.emp_immune));
            }
            for extra in &body.extra_skills {
                let mut bound = extra.clone();
                bound
                    .tech_damage_reduce_rate_base
                    .extend_from_slice(&tech_damage_reduce_rate_base);
                extra_skills.push(bound);
            }
            production_lines.extend(body.production_lines.iter().cloned());
            if let Some(surf) = &body.surfacing_production {
                if surfacing_production.is_some() {
                    return Err(Error::new(format!(
                        "unit {unit_slug:?} has multiple on_emerge production technologies"
                    )));
                }
                *surfacing_production = Some(surf.clone());
            }
            if let Some(ds) = &body.death_summon {
                if death_summon.is_some() {
                    return Err(Error::new(format!(
                        "unit {unit_slug:?} has multiple on_death production technologies"
                    )));
                }
                *death_summon = Some(ds.bind(level));
            }
            if let Some(reb) = body.rebirth {
                if rebirth.is_some() {
                    return Err(Error::new(format!(
                        "unit {unit_slug:?} has multiple rebirth technologies"
                    )));
                }
                *rebirth = Some(reb);
            }
        }
        Ok(())
    }

    /// Evaluates worn equipments for a unit matching `rules` at `level`,
    /// gating conditional modifiers on `same_type_count`, appending overlay
    /// entries, reactive damage rules, squad links, combat behaviors, updating
    /// `exp_rate`, and populating side-table `traits`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_equipments(
        &self,
        equip_ids: &[i32],
        same_type_count: usize,
        rules: &UnitConfig,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        exp_rate: &mut ExperienceRate,
        traits: &mut UnitRuntimeTraits,
        damage_rules: &mut Vec<BoundDamageRule>,
        squad_links: &mut Vec<BoundSquadLink>,
        behaviors: &mut Vec<BoundBehavior>,
        personal_shields: &mut Vec<BoundPersonalShield>,
        carried_shields: &mut Vec<BoundCarriedShield>,
        buff_triggers: &mut Vec<BoundBuffTrigger>,
        buff_immunities: &mut Vec<BoundBuffImmunity>,
        siege_modes: &mut Vec<BoundSiegeMode>,
        production_lines: &mut Vec<BoundProductionLine>,
    ) -> Result<()> {
        let category = rules.category();
        for &equip_id in equip_ids {
            let Some(entry) = self.equipments.get(&equip_id) else {
                return Err(Error::new(format!(
                    "equipment {equip_id} is not defined in the loaded catalog"
                )));
            };
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            if entry
                .filter
                .as_ref()
                .is_some_and(|filter| !filter.matches(&category))
            {
                continue;
            }
            let mut raw = Vec::new();
            for (condition, _, modifier) in &body.self_modifiers {
                if condition_holds(condition.as_ref(), same_type_count) {
                    modifier.evaluate(level, &mut raw, exp_rate);
                }
            }
            for rule in &body.targeting_rules {
                rule.evaluate(rules, false, &mut raw, traits)?;
            }
            for &sweep in &body.sweep_overrides {
                traits.apply_sweep_override(sweep, false);
            }
            if body.rvo_team_group {
                traits.rvo_team_group = true;
            }
            out.extend(raw.into_iter().map(|(channel, index, correction)| {
                (
                    channel,
                    Entry {
                        index,
                        source: MODIFIER_SOURCE.into(),
                        correction,
                    },
                )
            }));
            for rule in &body.damage_rules {
                damage_rules.push(rule.bind(RuleSourceKind::Equipment, equip_id, true, level));
            }
            for (decl_idx, link) in body.squad_links.iter().enumerate() {
                let decl_index = u16::try_from(decl_idx)
                    .map_err(|_| Error::new("squad_link declaration index exceeds u16"))?;
                squad_links.push(link.bind(RuleSourceKind::Equipment, equip_id, decl_index, true));
            }
            for (template, machine) in &body.behaviors {
                behaviors.push(BoundBehavior {
                    source_kind: RuleSourceKind::Equipment,
                    source_id: equip_id,
                    emp_immune: true,
                    level,
                    template: template.clone(),
                    machine: machine.clone(),
                });
            }
            for shield in &body.shields {
                shield.bind(
                    RuleSourceKind::Equipment,
                    equip_id,
                    true,
                    level,
                    personal_shields,
                    carried_shields,
                );
            }
            for (decl_idx, trigger) in body.buff_triggers.iter().enumerate() {
                let decl_index = u16::try_from(decl_idx)
                    .map_err(|_| Error::new("buff_trigger declaration index exceeds u16"))?;
                buff_triggers.push(trigger.bind(
                    RuleSourceKind::Equipment,
                    equip_id,
                    decl_index,
                    true,
                ));
            }
            for immunity in &body.buff_immunities {
                buff_immunities.push(immunity.bind(RuleSourceKind::Equipment, equip_id, true));
            }
            for &siege in &body.siege_modes {
                siege_modes.push(siege.bind(RuleSourceKind::Equipment, equip_id, true));
            }
            production_lines.extend(body.production_lines.iter().cloned());
        }
        Ok(())
    }

    /// Evaluates side-wide allied-aura equipment modifiers emitted by other
    /// deployed formations on a side onto formation `self_index` wearing
    /// `own_equipment`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_related_equipments(
        &self,
        self_index: usize,
        side_equipments: &[(usize, &[i32])],
        own_equipment: &[i32],
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        exp_rate: &mut ExperienceRate,
    ) -> Result<()> {
        for (wearer_index, &(wearer_count, worn)) in side_equipments.iter().enumerate() {
            if wearer_index == self_index {
                continue;
            }
            for &equip_id in worn {
                let Some(entry) = self.equipments.get(&equip_id) else {
                    return Err(Error::new(format!(
                        "equipment {equip_id} is not defined in the loaded catalog"
                    )));
                };
                let body = entry.outcome.as_ref().map_err(Error::new)?;
                for aura in &body.allied_auras {
                    if !condition_holds(aura.condition.as_ref(), wearer_count) {
                        continue;
                    }
                    if aura
                        .exclude_equipment_id
                        .is_some_and(|exclude_id| own_equipment.contains(&exclude_id))
                    {
                        continue;
                    }
                    let mut raw = Vec::new();
                    aura.modifier.evaluate(level, &mut raw, exp_rate);
                    out.extend(raw.into_iter().map(|(channel, index, correction)| {
                        (
                            channel,
                            Entry {
                                index,
                                source: RELATED_SOURCE.into(),
                                correction,
                            },
                        )
                    }));
                }
            }
        }
        Ok(())
    }

    /// Evaluates active facility actions (`energy_tower_skills`) for a unit
    /// matching `rules` at `level`, appending overlay entries and updating
    /// `exp_rate`. Economy-only actions with empty `effects[]` are no-ops.
    pub(crate) fn apply_facility_actions(
        &self,
        action_ids: &[i32],
        rules: &UnitConfig,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        exp_rate: &mut ExperienceRate,
    ) -> Result<()> {
        let category = rules.category();
        for &action_id in action_ids {
            let Some(entry) = self.facility_actions.get(&action_id) else {
                return Err(Error::new(format!(
                    "facility action {action_id} is not defined in the loaded catalog"
                )));
            };
            let modifiers = entry.outcome.as_ref().map_err(Error::new)?;
            if modifiers.is_empty()
                || entry
                    .filter
                    .as_ref()
                    .is_some_and(|filter| !filter.matches(&category))
            {
                continue;
            }
            let mut raw = Vec::new();
            for modifier in modifiers {
                modifier.evaluate(level, &mut raw, exp_rate);
            }
            out.extend(raw.into_iter().map(|(channel, index, correction)| {
                (
                    channel,
                    Entry {
                        index,
                        source: MODIFIER_SOURCE.into(),
                        correction,
                    },
                )
            }));
        }
        Ok(())
    }

    /// Populates `skill_corrections` on each extra skill slot according to its
    /// [`mechcore_modpack::skills::ResolvedSlotPolicy`] and validates that no
    /// unsupported `Channel::Skill` modifier reaches an extra skill.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(crate) fn apply_extra_skill_modifiers(
        &self,
        unit_slug: &str,
        rules: &UnitConfig,
        level: i64,
        same_type_count: usize,
        equipment_ids: &[i32],
        facility_action_ids: &[i32],
        specialist_ids: &[i32],
        tech_ids: &[i32],
        extra_skills: &mut [ExtraSkillConfig],
    ) -> Result<()> {
        use mechcore_modpack::skills::{
            AttributeChannelScope, EquipmentModifierScope, RangeSource,
        };
        let category = rules.category();
        for extra in extra_skills {
            match &mut extra.kind {
                crate::rules::CompiledSlotKind::JoinMainGroup { .. } => {
                    if rules.attack.weapons.arcs.is_some() {
                        return Err(Error::new(format!(
                            "unit type {unit_slug:?} slot {:?}: joining a main skill group \
                             with arc-constrained weapons is not supported",
                            extra.slot_id
                        )));
                    }
                }
                crate::rules::CompiledSlotKind::Extra(slot) => {
                    let mods = slot.policy.modifiers;
                    let uses_main_attrs = mods.attributes == AttributeChannelScope::Main;
                    let parent_range =
                        matches!(slot.policy.range_source, RangeSource::MainPlusOffset { .. });
                    let range_read = parent_range || slot.attack.melee || !uses_main_attrs;
                    let read = |index: Index| {
                        matches!(
                            index,
                            Index::AttackDamage
                                | Index::DamageReduceRateBase
                                | Index::AttackInterval
                                | Index::SplashRange
                        ) || (index == Index::AttackRange && range_read)
                    };
                    let mut sources: Vec<(String, Vec<Entry>)> = Vec::new();
                    let mut dummy_exp = ExperienceRate::default();

                    for &equip_id in equipment_ids {
                        if matches!(mods.equipment, EquipmentModifierScope::None) {
                            continue;
                        }
                        let Some(entry) = self.equipments.get(&equip_id) else {
                            continue;
                        };
                        let Ok(body) = entry.outcome.as_ref() else {
                            continue;
                        };
                        if entry
                            .filter
                            .as_ref()
                            .is_some_and(|filter| !filter.matches(&category))
                        {
                            continue;
                        }
                        let mut raw = Vec::new();
                        for (condition, reaches_extra, modifier) in &body.self_modifiers {
                            let applies = match mods.equipment {
                                EquipmentModifierScope::Main => true,
                                EquipmentModifierScope::Extra => *reaches_extra,
                                EquipmentModifierScope::None => false,
                            };
                            if applies && condition_holds(condition.as_ref(), same_type_count) {
                                modifier.evaluate(level, &mut raw, &mut dummy_exp);
                            }
                        }
                        let on_skill = raw
                            .into_iter()
                            .filter(|(channel, _, _)| *channel == Channel::Skill)
                            .map(|(_, index, correction)| Entry {
                                index,
                                source: MODIFIER_SOURCE.into(),
                                correction,
                            })
                            .collect::<Vec<_>>();
                        if !on_skill.is_empty() {
                            sources.push((format!("equipment {equip_id}"), on_skill));
                        }
                    }

                    if mods.energy_tower {
                        for &action_id in facility_action_ids {
                            let Some(entry) = self.facility_actions.get(&action_id) else {
                                continue;
                            };
                            let Ok(modifiers) = entry.outcome.as_ref() else {
                                continue;
                            };
                            if modifiers.is_empty()
                                || entry
                                    .filter
                                    .as_ref()
                                    .is_some_and(|filter| !filter.matches(&category))
                            {
                                continue;
                            }
                            let mut raw = Vec::new();
                            for modifier in modifiers {
                                modifier.evaluate(level, &mut raw, &mut dummy_exp);
                            }
                            let on_skill = raw
                                .into_iter()
                                .filter(|(channel, _, _)| *channel == Channel::Skill)
                                .map(|(_, index, correction)| Entry {
                                    index,
                                    source: MODIFIER_SOURCE.into(),
                                    correction,
                                })
                                .collect::<Vec<_>>();
                            if !on_skill.is_empty() {
                                sources.push((format!("energy tower skill {action_id}"), on_skill));
                            }
                        }
                    }

                    if uses_main_attrs {
                        for &spec_id in specialist_ids {
                            let Some(entry) = self.specialists.get(&spec_id) else {
                                continue;
                            };
                            let Ok(body) = entry.outcome.as_ref() else {
                                continue;
                            };
                            if entry
                                .filter
                                .as_ref()
                                .is_some_and(|filter| !filter.matches(&category))
                            {
                                continue;
                            }
                            let mut raw = Vec::new();
                            for modifier in &body.unit_modifiers {
                                modifier.evaluate(level, &mut raw, &mut dummy_exp);
                            }
                            let on_skill = raw
                                .into_iter()
                                .filter(|(channel, _, _)| *channel == Channel::Skill)
                                .map(|(_, index, correction)| Entry {
                                    index,
                                    source: MODIFIER_SOURCE.into(),
                                    correction,
                                })
                                .collect::<Vec<_>>();
                            if !on_skill.is_empty() {
                                sources.push((format!("officer {spec_id}"), on_skill));
                            }
                        }

                        for &tech_id in tech_ids {
                            let Some(entry) = self.technologies.get(&tech_id) else {
                                continue;
                            };
                            if entry.unit_slug != unit_slug {
                                continue;
                            }
                            let Ok(body) = entry.outcome.as_ref() else {
                                continue;
                            };
                            let source = if entry.emp_immune {
                                MODIFIER_SOURCE
                            } else {
                                TECH_MODIFIER_SOURCE
                            };
                            let mut raw = Vec::new();
                            for modifier in &body.stat_modifiers {
                                modifier.evaluate(level, &mut raw, &mut dummy_exp);
                            }
                            let on_skill = raw
                                .into_iter()
                                .filter(|(channel, _, _)| *channel == Channel::Skill)
                                .map(|(_, index, correction)| Entry {
                                    index,
                                    source: source.into(),
                                    correction,
                                })
                                .collect::<Vec<_>>();
                            if !on_skill.is_empty() {
                                sources.push((format!("technology {tech_id}"), on_skill));
                            }
                        }
                    }

                    let mut reaching = Vec::new();
                    for (named, on_skill) in sources {
                        if on_skill.iter().any(|entry| !read(entry.index)) {
                            reaching.push(named);
                        } else if !uses_main_attrs {
                            slot.skill_corrections.extend(on_skill);
                        }
                    }
                    if !reaching.is_empty() {
                        return Err(Error::new(format!(
                            "unit type {unit_slug:?} carries an extra weapon that {} reaches \
                             with an unsupported skill modifier",
                            reaching.join(" and ")
                        )));
                    }
                }
            }
        }
        Ok(())
    }

    /// Iterates `(tech_id, unit_slug, tech_slug)` for every supported pure-stat
    /// technology in this catalog (for catalog-driven tests).
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn supported_technologies(&self) -> Vec<(i32, &str, &str)> {
        self.technologies
            .iter()
            .filter(|(_, entry)| entry.outcome.is_ok())
            .map(|(&id, entry)| (id, entry.unit_slug.as_str(), entry.tech_slug.as_str()))
            .collect()
    }

    /// Iterates `(equip_id, slug)` for every supported equipment in this
    /// catalog (for catalog-driven tests).
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn supported_equipments(&self) -> Vec<(i32, &str)> {
        self.equipments
            .iter()
            .filter(|(_, entry)| entry.outcome.is_ok())
            .map(|(&id, entry)| (id, entry.slug.as_str()))
            .collect()
    }

    /// Iterates `(specialist_id, slug)` for every supported specialist and
    /// chain facility upgrade in this catalog (for catalog-driven tests).
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn supported_specialists(&self) -> Vec<(i32, &str)> {
        self.specialists
            .iter()
            .filter(|(_, entry)| entry.outcome.is_ok())
            .map(|(&id, entry)| (id, entry.slug.as_str()))
            .collect()
    }

    /// Iterates `(action_id, slug, fight_visible)` for every supported facility
    /// action in this catalog (for catalog-driven tests).
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn supported_facility_actions(&self) -> Vec<(i32, &str, bool)> {
        self.facility_actions
            .iter()
            .filter(|(_, entry)| entry.outcome.is_ok())
            .map(|(&id, entry)| (id, entry.slug.as_str(), entry.fight_visible))
            .collect()
    }
}

fn condition_holds(condition: Option<&EffectCondition>, same_type_count: usize) -> bool {
    match condition {
        None => true,
        Some(EffectCondition::UnitSquadCountLe { max_squads }) => {
            usize::try_from(*max_squads).is_ok_and(|max| same_type_count <= max)
        }
    }
}

fn compile_specialists(doc: &CompiledCatalog) -> BTreeMap<i32, CompiledSpecialist> {
    let mut specialists = BTreeMap::new();
    for (slug, spec) in &doc.rules.specialists {
        let Some(&spec_id) = doc.ids.specialists.get(slug) else {
            continue;
        };
        let outcome = if spec.deferred {
            Err(format!(
                "specialist {slug:?} is deferred and not enabled in this simulator stage"
            ))
        } else {
            compile_specialist_effects(
                &format!("specialist {slug:?}"),
                Some(slug.as_str()),
                &spec.effects,
                doc,
                &doc.behaviors,
            )
        };
        specialists.insert(
            spec_id,
            CompiledSpecialist {
                #[cfg(all(test, feature = "mechabellum-tests"))]
                slug: slug.clone(),
                filter: spec.filter.clone(),
                outcome,
            },
        );
    }
    for (slug, &officer_id) in &doc.ids.facility_upgrade_officers {
        let outcome = match doc.rules.facility_upgrades.get(slug) {
            Some(upgrade) if upgrade.grants_chain_officer() => compile_specialist_effects(
                &format!("facility upgrade {slug:?}"),
                None,
                &upgrade.effects,
                doc,
                &doc.behaviors,
            ),
            _ => Err(format!(
                "facility upgrade {slug:?} is not a supported chain enhancement"
            )),
        };
        specialists.insert(
            officer_id,
            CompiledSpecialist {
                #[cfg(all(test, feature = "mechabellum-tests"))]
                slug: slug.clone(),
                filter: None,
                outcome,
            },
        );
    }
    specialists
}

fn validate_behavior_terrain_buffs(
    who: &str,
    machine: &CompiledBehavior,
    doc: &CompiledCatalog,
) -> std::result::Result<(), String> {
    let check_actions = |actions: &[CompiledBehaviorAction]| -> std::result::Result<(), String> {
        for action in actions {
            if let CompiledBehaviorAction::SpawnTerrain {
                buff: Some(buff), ..
            } = action
            {
                let _ = CompiledBuff::from_behavior_buff(buff, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
            }
        }
        Ok(())
    };
    for state in &machine.states {
        check_actions(&state.on_enter)?;
    }
    for tr in &machine.transitions {
        check_actions(&tr.actions)?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn compile_specialist_effects(
    who: &str,
    specialist_slug: Option<&str>,
    effects: &[Effect],
    doc: &CompiledCatalog,
    compiled_behaviors: &CompiledBehaviorSet,
) -> std::result::Result<CompiledSpecialistBody, String> {
    if effects.is_empty() {
        return Ok(CompiledSpecialistBody::default());
    }
    let mut body = CompiledSpecialistBody::default();
    for (idx, effect) in effects.iter().enumerate() {
        match effect {
            Effect::StatModifiers(stats) => {
                let compiled = CompiledStatModifier::compile_for_specialist(stats)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.flank_travel_time_rate = body
                    .flank_travel_time_rate
                    .saturating_add(compiled.flank_travel_time_rate);
                body.mine_damage_rate = body
                    .mine_damage_rate
                    .saturating_add(compiled.mine_damage_rate);
                body.shield_energy_rate = body
                    .shield_energy_rate
                    .saturating_add(compiled.shield_energy_rate);
                if !compiled.modifier.is_empty() {
                    body.unit_modifiers.push(compiled.modifier);
                }
            }
            Effect::TargetingRule(_) => {
                return Err(format!(
                    "{who} uses targeting_rule effect, which is not enabled on specialists"
                ));
            }
            Effect::SweepOverride(_) => {
                return Err(format!(
                    "{who} uses sweep_override effect, which is not enabled on specialists"
                ));
            }
            Effect::Behavior(beh) => {
                let Some(slug) = specialist_slug else {
                    return Err(format!(
                        "{who} uses behavior effect, which is not enabled on facility upgrades in this simulator stage"
                    ));
                };
                let compiled = compiled_behaviors
                    .specialist_behavior(slug, idx)
                    .ok_or_else(|| {
                        format!("{who} effect[{idx}]: missing pre-compiled behavior IR")
                    })?;
                validate_behavior_terrain_buffs(who, compiled, doc)?;
                let template = match beh {
                    BehaviorEffect::Template(t) => Some(t.template.clone()),
                    BehaviorEffect::Inline(_) => None,
                };
                body.behaviors.push((template, compiled.clone()));
            }
            Effect::DeploymentTrait { .. } => {
                return Err(format!(
                    "{who} uses deployment_trait effect, which is not enabled in this simulator stage"
                ));
            }
            Effect::DamageRule(_) => {
                return Err(format!(
                    "{who} uses damage_rule effect, which is not enabled on specialists in this simulator stage"
                ));
            }
            Effect::SquadLink(_) => {
                return Err(format!(
                    "{who} uses squad_link effect, which is not enabled on specialists in this simulator stage"
                ));
            }
            Effect::InterceptMissile(_) => {
                return Err(format!(
                    "{who} uses intercept_missile effect, which is only supported on unit technologies"
                ));
            }
            Effect::Shield(_) => {
                return Err(format!(
                    "{who} uses shield effect, which is not enabled on specialists in this simulator stage"
                ));
            }
            Effect::BuffTrigger(_) => {
                return Err(format!(
                    "{who} uses buff_trigger effect, which is not enabled on specialists in this simulator stage"
                ));
            }
            Effect::BuffImmunity(_) => {
                return Err(format!(
                    "{who} uses buff_immunity effect, which is not enabled on specialists in this simulator stage"
                ));
            }
            Effect::SiegeMode(_) => {
                return Err(format!(
                    "{who} uses siege_mode effect, which is not enabled on specialists in this simulator stage"
                ));
            }
            Effect::Production(_) | Effect::Rebirth(_) => {
                return Err(format!(
                    "{who} uses production/rebirth effect, which is not enabled on specialists"
                ));
            }
        }
    }
    if Q32_ONE.saturating_add(body.flank_travel_time_rate) <= 0 {
        return Err(format!(
            "{who}: combined flank travel time rate reduces travel duration to zero or below"
        ));
    }
    if Q32_ONE.saturating_add(body.mine_damage_rate) <= 0 {
        return Err(format!(
            "{who}: combined mine damage rate reduces mine damage to zero or below"
        ));
    }
    if Q32_ONE.saturating_add(body.shield_energy_rate) <= 0 {
        return Err(format!(
            "{who}: combined shield energy rate reduces shield energy to zero or below"
        ));
    }
    Ok(body)
}

#[allow(clippy::too_many_lines)]
fn compile_equipment_effects(
    who: &str,
    slug: &str,
    equip_id: i32,
    effects: &[Effect],
    doc: &CompiledCatalog,
    equip_ids: &BTreeMap<String, i32>,
    compiled_behaviors: &CompiledBehaviorSet,
) -> std::result::Result<CompiledEquipmentBody, String> {
    if effects.is_empty() {
        return Err(format!(
            "{who} has no supported stat modifiers in this simulator stage"
        ));
    }
    let mut body = CompiledEquipmentBody::default();
    for (idx, effect) in effects.iter().enumerate() {
        match effect {
            Effect::StatModifiers(stats) => {
                let compiled = CompiledStatModifier::compile_for_equipment(stats)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                if compiled.scope.is_self() {
                    body.self_modifiers.push((
                        compiled.condition,
                        compiled.reaches_extra_skills,
                        compiled.modifier,
                    ));
                } else {
                    let exclude_equipment_id = match compiled.exclude_equipment.as_deref() {
                        Some(slug) => Some(*equip_ids.get(slug).ok_or_else(|| {
                            format!(
                                "{who}: exclude_equipment references unknown equipment {slug:?}"
                            )
                        })?),
                        None => None,
                    };
                    body.allied_auras.push(AlliedAura {
                        exclude_equipment_id,
                        condition: compiled.condition,
                        modifier: compiled.modifier,
                    });
                }
            }
            Effect::TargetingRule(rule) => {
                let compiled = CompiledTargetingRule::compile(rule)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.targeting_rules.push(compiled);
            }
            Effect::SweepOverride(sweep) => {
                let compiled = CompiledSweepOverride::compile(sweep)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.sweep_overrides.push(compiled);
            }
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::FreeRedeploy,
            } => {
                body.free_redeploy = true;
            }
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::RvoTeamGroup,
            } => {
                body.rvo_team_group = true;
            }
            Effect::DamageRule(rule) => {
                let compiled = CompiledDamageRule::compile(rule, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.damage_rules.push(compiled);
            }
            Effect::SquadLink(link) => {
                let compiled = CompiledSquadLink::compile(link)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.squad_links.push(compiled);
            }
            Effect::InterceptMissile(_) => {
                return Err(format!(
                    "{who} uses intercept_missile effect, which is only supported on unit technologies"
                ));
            }
            Effect::Behavior(beh) => {
                let compiled = compiled_behaviors
                    .equipment_behavior(slug, idx)
                    .ok_or_else(|| {
                        format!("{who} effect[{idx}]: missing pre-compiled behavior IR")
                    })?;
                validate_behavior_terrain_buffs(who, compiled, doc)?;
                let template = match beh {
                    BehaviorEffect::Template(t) => Some(t.template.clone()),
                    BehaviorEffect::Inline(_) => None,
                };
                body.behaviors.push((template, compiled.clone()));
            }
            Effect::Shield(shield) => {
                let compiled = CompiledShieldEffect::compile(shield)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.shields.push(compiled);
            }
            Effect::BuffTrigger(trigger) => {
                let compiled = CompiledBuffTrigger::compile(trigger, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.buff_triggers.push(compiled);
            }
            Effect::BuffImmunity(immunity) => {
                let compiled = CompiledBuffImmunity::compile(immunity, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.buff_immunities.push(compiled);
            }
            Effect::SiegeMode(siege) => {
                let compiled = CompiledSiegeMode::compile(siege)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.siege_modes.push(compiled);
            }
            Effect::Production(prod) => {
                let compiled = CompiledProduction::compile(prod, equip_id, None, true, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                match compiled {
                    CompiledProduction::Periodic(line) => body.production_lines.push(line),
                    CompiledProduction::OnEmerge(_) | CompiledProduction::OnDeath(_) => {
                        return Err(format!(
                            "{who} uses non-periodic production effect on equipment, which is not supported"
                        ));
                    }
                }
            }
            Effect::Rebirth(_) => {
                return Err(format!(
                    "{who} uses rebirth effect on equipment, which is not supported"
                ));
            }
        }
    }
    Ok(body)
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn compile_technology_body(
    who: &str,
    unit_slug: &str,
    tech_slug: &str,
    tech_id: i32,
    emp_immune: bool,
    effects: &[Effect],
    unlocked_slots: &[(&str, &mechcore_modpack::skills::SkillSlotSpec)],
    doc: &CompiledCatalog,
    compiled_behaviors: &CompiledBehaviorSet,
) -> std::result::Result<CompiledTechnologyBody, String> {
    if effects.is_empty() && unlocked_slots.is_empty() {
        return Err(format!(
            "{who} has no supported effects in this simulator stage"
        ));
    }
    let mut body = CompiledTechnologyBody::default();
    for &(slot_id, slot) in unlocked_slots {
        let extra =
            compile_extra_skill_slot(doc, unit_slug, slot_id, slot, Some(tech_id), emp_immune)?;
        body.extra_skills.push(extra);
    }
    for (idx, effect) in effects.iter().enumerate() {
        match effect {
            Effect::StatModifiers(stats) => {
                let modifier = CompiledStatModifier::compile(stats)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.stat_modifiers.push(modifier);
            }
            Effect::TargetingRule(rule) => {
                let compiled = CompiledTargetingRule::compile(rule)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.targeting_rules.push(compiled);
            }
            Effect::SweepOverride(sweep) => {
                let compiled = CompiledSweepOverride::compile(sweep)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.sweep_overrides.push(compiled);
            }
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::FreeRedeploy,
            } => {
                body.free_redeploy = true;
            }
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::RvoTeamGroup,
            } => {
                body.rvo_team_group = true;
            }
            Effect::DamageRule(rule) => {
                let compiled = CompiledDamageRule::compile(rule, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.damage_rules.push(compiled);
            }
            Effect::SquadLink(link) => {
                let compiled = CompiledSquadLink::compile(link)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.squad_links.push(compiled);
            }
            Effect::InterceptMissile(intercept) => {
                let compiled = CompiledInterceptMissile::compile(intercept)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.intercept_missiles.push(compiled);
            }
            Effect::Behavior(beh) => {
                let compiled = compiled_behaviors
                    .technology_behavior(unit_slug, tech_slug, idx)
                    .ok_or_else(|| {
                        format!("{who} effect[{idx}]: missing pre-compiled behavior IR")
                    })?;
                validate_behavior_terrain_buffs(who, compiled, doc)?;
                let template = match beh {
                    BehaviorEffect::Template(t) => Some(t.template.clone()),
                    BehaviorEffect::Inline(_) => None,
                };
                body.behaviors.push((template, compiled.clone()));
            }
            Effect::Shield(shield) => {
                let compiled = CompiledShieldEffect::compile(shield)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.shields.push(compiled);
            }
            Effect::BuffTrigger(trigger) => {
                let compiled = CompiledBuffTrigger::compile(trigger, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.buff_triggers.push(compiled);
            }
            Effect::BuffImmunity(immunity) => {
                let compiled = CompiledBuffImmunity::compile(immunity, doc)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.buff_immunities.push(compiled);
            }
            Effect::SiegeMode(siege) => {
                let compiled = CompiledSiegeMode::compile(siege)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.siege_modes.push(compiled);
            }
            Effect::Production(prod) => {
                let compiled =
                    CompiledProduction::compile(prod, tech_id, Some(tech_id), emp_immune, doc)
                        .map_err(|reason| format!("{who}: {reason}"))?;
                match compiled {
                    CompiledProduction::Periodic(line) => body.production_lines.push(line),
                    CompiledProduction::OnEmerge(line) => {
                        if body.surfacing_production.is_some() {
                            return Err(format!(
                                "{who} declares multiple on_emerge production effects"
                            ));
                        }
                        body.surfacing_production = Some(line);
                    }
                    CompiledProduction::OnDeath(ds) => {
                        if body.death_summon.is_some() {
                            return Err(format!(
                                "{who} declares multiple on_death production effects"
                            ));
                        }
                        body.death_summon = Some(ds);
                    }
                }
            }
            Effect::Rebirth(reb) => {
                if body.rebirth.is_some() {
                    return Err(format!("{who} declares multiple rebirth effects"));
                }
                let compiled = BoundRebirth::compile(reb, unit_slug, emp_immune)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.rebirth = Some(compiled);
            }
        }
    }
    Ok(body)
}

fn compile_facility_actions(doc: &CompiledCatalog) -> BTreeMap<i32, CompiledFacilityAction> {
    let mut facility_actions = BTreeMap::new();
    for (slug, action) in &doc.rules.facility_actions {
        let Some(&action_id) = doc.ids.facility_actions.get(slug) else {
            continue;
        };
        let outcome = if action.effects.is_empty() {
            Ok(Vec::new())
        } else {
            compile_effect_list(&format!("facility action {slug:?}"), &action.effects)
        };
        facility_actions.insert(
            action_id,
            CompiledFacilityAction {
                #[cfg(all(test, feature = "mechabellum-tests"))]
                slug: slug.clone(),
                #[cfg(all(test, feature = "mechabellum-tests"))]
                fight_visible: action.fight_visible,
                filter: action.filter.clone(),
                outcome,
            },
        );
    }
    facility_actions
}

fn compile_effect_list(
    who: &str,
    effects: &[Effect],
) -> std::result::Result<Vec<CompiledStatModifier>, String> {
    if effects.is_empty() {
        return Err(format!(
            "{who} has no supported stat modifiers in this simulator stage"
        ));
    }
    let mut compiled = Vec::with_capacity(effects.len());
    for effect in effects {
        match effect {
            Effect::StatModifiers(stats) => {
                let modifier = CompiledStatModifier::compile(stats)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                compiled.push(modifier);
            }
            Effect::TargetingRule(_) => {
                return Err(format!(
                    "{who} uses targeting_rule effect, which is not enabled on facility actions"
                ));
            }
            Effect::SweepOverride(_) => {
                return Err(format!(
                    "{who} uses sweep_override effect, which is not enabled on facility actions"
                ));
            }
            Effect::Behavior(_) => {
                return Err(format!(
                    "{who} uses behavior effect, which is not enabled on facility actions in this simulator stage"
                ));
            }
            Effect::DeploymentTrait { .. } => {
                return Err(format!(
                    "{who} uses deployment_trait effect, which is not enabled in this simulator stage"
                ));
            }
            Effect::DamageRule(_) => {
                return Err(format!(
                    "{who} uses damage_rule effect, which is not enabled on facility actions in this simulator stage"
                ));
            }
            Effect::SquadLink(_) => {
                return Err(format!(
                    "{who} uses squad_link effect, which is not enabled on facility actions in this simulator stage"
                ));
            }
            Effect::InterceptMissile(_) => {
                return Err(format!(
                    "{who} uses intercept_missile effect, which is only supported on unit technologies"
                ));
            }
            Effect::Shield(_) => {
                return Err(format!(
                    "{who} uses shield effect, which is not enabled on facility actions in this simulator stage"
                ));
            }
            Effect::BuffTrigger(_) => {
                return Err(format!(
                    "{who} uses buff_trigger effect, which is not enabled on facility actions in this simulator stage"
                ));
            }
            Effect::BuffImmunity(_) => {
                return Err(format!(
                    "{who} uses buff_immunity effect, which is not enabled on facility actions in this simulator stage"
                ));
            }
            Effect::SiegeMode(_) => {
                return Err(format!(
                    "{who} uses siege_mode effect, which is not enabled on facility actions in this simulator stage"
                ));
            }
            Effect::Production(_) | Effect::Rebirth(_) => {
                return Err(format!(
                    "{who} uses production/rebirth effect, which is not enabled on facility actions"
                ));
            }
        }
    }
    Ok(compiled)
}

#[cfg(test)]
mod tests;
