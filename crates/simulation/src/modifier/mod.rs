//! Pre-battle modifier compilation for unit technologies, equipments,
//! specialists, chain facility upgrades, and facility actions from `ModPack`
//! v2 [`CompiledRules`].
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

use mechcore_modpack::CompiledRules;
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
    BoundRebirth, BoundSquadLink, BoundUnitInterceptor, CompiledBuff, CompiledBuffStackCondition,
    CompiledBuffStacking, CompiledInterceptConfig, CompiledSquadLinkMode,
    CompiledSweepOverride as SweepOverrideSpec, MAKE_SOURCE, ProductionArrival, RebirthFollow,
    RuleSourceKind, SquadLinkKey, UnitRuntimeTraits, evaluate_behavior_stat_overlay,
};
use effects::{
    CompiledBuffImmunity, CompiledBuffTrigger, CompiledDamageRule, CompiledDeathSummon,
    CompiledInterceptMissile, CompiledProduction, CompiledShieldEffect, CompiledSquadLink,
    CompiledStatModifier, CompiledSweepOverride, CompiledTargetingRule,
};

/// Overlay source tag written by equipments, `emp_immune` unit technologies,
/// specialists, chain facility upgrades, and facility actions.
pub(crate) const MODIFIER_SOURCE: &str = "Modifier";

/// Overlay source tag distinguishing non-`emp_immune` unit technology modifiers
/// that are suspended while technologies are EMP-disabled.
pub(crate) const TECH_MODIFIER_SOURCE: &str = "TechModifier";

/// Overlay source tag written by side-wide allied-aura equipment modifiers.
pub(crate) const RELATED_SOURCE: &str = "RelatedEquipment";

/// Side-wide equipment roster passed when evaluating `OtherAllies` auras:
/// `(owner_squad_index, &[(squad_count, equip_ids)])`.
pub(crate) type RelatedEquipments<'a> = (usize, &'a [(usize, &'a [i32])]);

/// Single-source technology effect category that higher-priority equipment can
/// supersede, suppressing its EMP refresh source when overridden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EmpSingleSourceKind {
    PersonalShield,
    CarriedShield,
    HealAttacker,
    BehaviorTemplate(String),
}

/// Per-technology or non-`emp_immune` unit-variant stat and targeting overlay
/// group suppressed and restored as an atomic source when EMP disables or
/// re-enables a unit's technologies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EmpTechSource {
    pub(crate) source_kind: RuleSourceKind,
    pub(crate) source_id: i32,
    pub(crate) changes_domain: bool,
    pub(crate) corrections: Vec<(Channel, Entry)>,
    pub(crate) inverse_air_extra_skills: bool,
    pub(crate) superseded_if: Option<EmpSingleSourceKind>,
}

/// Accumulator for all pre-battle modifiers, traits, shields, behaviors,
/// buffs, extra skills, and production lines bound onto one unit or formation.
#[derive(Debug, Default)]
pub(crate) struct UnitLoadoutDraft {
    pub(crate) corrections: Vec<(Channel, Entry)>,
    pub(crate) experience_rate: ExperienceRate,
    pub(crate) unit_experience_rate: ExperienceRate,
    pub(crate) traits: UnitRuntimeTraits,
    pub(crate) damage_rules: Vec<BoundDamageRule>,
    pub(crate) squad_links: Vec<BoundSquadLink>,
    pub(crate) unit_interceptors: Vec<BoundUnitInterceptor>,
    pub(crate) behaviors: Vec<BoundBehavior>,
    pub(crate) personal_shields: Vec<BoundPersonalShield>,
    pub(crate) carried_shields: Vec<BoundCarriedShield>,
    pub(crate) buff_triggers: Vec<BoundBuffTrigger>,
    pub(crate) buff_immunities: Vec<BoundBuffImmunity>,
    pub(crate) extra_skills: Vec<ExtraSkillConfig>,
    pub(crate) production_lines: Vec<BoundProductionLine>,
    pub(crate) movement_event_lines: Vec<(String, BoundProductionLine)>,
    pub(crate) death_summon: Option<BoundDeathSummon>,
    pub(crate) rebirth: Option<BoundRebirth>,
    pub(crate) emp_tech_sources: Vec<EmpTechSource>,
}

/// Compiled combat effects shared verbatim by unit technologies and equipments.
#[derive(Debug, Clone, Default)]
struct CompiledCommonEffects {
    targeting_rules: Vec<CompiledTargetingRule>,
    sweep_overrides: Vec<CompiledSweepOverride>,
    rvo_team_group: bool,
    damage_rules: Vec<CompiledDamageRule>,
    squad_links: Vec<CompiledSquadLink>,
    behaviors: Vec<(
        Option<std::sync::Arc<str>>,
        std::sync::Arc<CompiledBehavior>,
    )>,
    shields: Vec<CompiledShieldEffect>,
    buff_triggers: Vec<CompiledBuffTrigger>,
    buff_immunities: Vec<CompiledBuffImmunity>,
    production_lines: Vec<BoundProductionLine>,
}

impl CompiledCommonEffects {
    /// Compiles one effect belonging to the shared technology/equipment subset.
    /// Returns `None` for caller-specific variants (`StatModifiers`,
    /// `InterceptMissile`, `Behavior`, `Production`, `Rebirth`).
    fn compile_shared(
        &mut self,
        who: &str,
        effect: &Effect,
        doc: &CompiledRules,
    ) -> Option<std::result::Result<(), String>> {
        let map_err = |reason: String| format!("{who}: {reason}");
        match effect {
            Effect::TargetingRule(rule) => Some(
                CompiledTargetingRule::compile(rule)
                    .map(|c| self.targeting_rules.push(c))
                    .map_err(map_err),
            ),
            Effect::SweepOverride(sweep) => Some(
                CompiledSweepOverride::compile(sweep)
                    .map(|c| self.sweep_overrides.push(c))
                    .map_err(map_err),
            ),
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::FreeRedeploy,
            } => Some(Ok(())),
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::RvoTeamGroup,
            } => {
                self.rvo_team_group = true;
                Some(Ok(()))
            }
            Effect::DamageRule(rule) => Some(
                CompiledDamageRule::compile(rule, doc)
                    .map(|c| self.damage_rules.push(c))
                    .map_err(map_err),
            ),
            Effect::SquadLink(link) => Some(
                CompiledSquadLink::compile(link)
                    .map(|c| self.squad_links.push(c))
                    .map_err(map_err),
            ),
            Effect::Shield(shield) => Some(
                CompiledShieldEffect::compile(shield)
                    .map(|c| self.shields.push(c))
                    .map_err(map_err),
            ),
            Effect::BuffTrigger(trigger) => Some(
                CompiledBuffTrigger::compile(trigger, doc)
                    .map(|c| self.buff_triggers.push(c))
                    .map_err(map_err),
            ),
            Effect::BuffImmunity(immunity) => Some(
                CompiledBuffImmunity::compile(immunity, doc)
                    .map(|c| self.buff_immunities.push(c))
                    .map_err(map_err),
            ),
            Effect::StatModifiers(_)
            | Effect::InterceptMissile(_)
            | Effect::Behavior(_)
            | Effect::Production(_)
            | Effect::Rebirth(_) => None,
        }
    }

    fn apply_traits(
        &self,
        rules: &UnitConfig,
        emp_affected: bool,
        raw: &mut Vec<(Channel, Index, crate::data::Correction)>,
        traits: &mut UnitRuntimeTraits,
    ) -> Result<bool> {
        let mut inverse_air_extra_skills = false;
        for rule in &self.targeting_rules {
            inverse_air_extra_skills |= rule.inverses_air_extra_skills();
            rule.evaluate(rules, emp_affected, raw, traits)?;
        }
        for &sweep in &self.sweep_overrides {
            traits.apply_sweep_override(sweep, emp_affected);
        }
        if self.rvo_team_group {
            traits.rvo_team_group = true;
        }
        Ok(inverse_air_extra_skills)
    }

    fn bind(
        &self,
        source_kind: RuleSourceKind,
        source_id: i32,
        emp_immune: bool,
        level: i64,
        draft: &mut UnitLoadoutDraft,
    ) -> Result<()> {
        for rule in &self.damage_rules {
            draft
                .damage_rules
                .push(rule.bind(source_kind, source_id, emp_immune, level));
        }
        for (decl_idx, link) in self.squad_links.iter().enumerate() {
            let decl_index = u16::try_from(decl_idx)
                .map_err(|_| Error::new("squad_link declaration index exceeds u16"))?;
            draft
                .squad_links
                .push(link.bind(source_kind, source_id, decl_index, emp_immune));
        }
        for (template, machine) in &self.behaviors {
            draft.behaviors.push(BoundBehavior {
                source_kind,
                source_id,
                emp_immune,
                level,
                template: template.clone(),
                machine: machine.clone(),
            });
        }
        for shield in &self.shields {
            shield.bind(
                source_kind,
                source_id,
                emp_immune,
                level,
                &mut draft.personal_shields,
                &mut draft.carried_shields,
            );
        }
        for (decl_idx, trigger) in self.buff_triggers.iter().enumerate() {
            let decl_index = u16::try_from(decl_idx)
                .map_err(|_| Error::new("buff_trigger declaration index exceeds u16"))?;
            draft
                .buff_triggers
                .push(trigger.bind(source_kind, source_id, decl_index, emp_immune));
        }
        for immunity in &self.buff_immunities {
            draft
                .buff_immunities
                .push(immunity.bind(source_kind, source_id, emp_immune));
        }
        draft
            .production_lines
            .extend(self.production_lines.iter().cloned());
        Ok(())
    }
}

#[derive(Debug, Clone, Default)]
struct CompiledTechnologyBody {
    stat_modifiers: Vec<CompiledStatModifier>,
    common: CompiledCommonEffects,
    intercept_missiles: Vec<CompiledInterceptMissile>,
    extra_skills: Vec<ExtraSkillConfig>,
    movement_event_productions: Vec<(String, BoundProductionLine)>,
    death_summon: Option<CompiledDeathSummon>,
    rebirth: Option<BoundRebirth>,
}

#[derive(Debug, Clone)]
struct CompiledTechnology {
    unit_slug: String,
    emp_immune: bool,
    outcome: std::result::Result<CompiledTechnologyBody, String>,
}

#[derive(Debug, Clone)]
struct CompiledVariant {
    unit_slug: String,
    emp_immune: bool,
    filter: Option<UnitFilter>,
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
    /// `(condition, modifier)`.
    self_modifiers: Vec<(Option<EffectCondition>, CompiledStatModifier)>,
    allied_auras: Vec<AlliedAura>,
    common: CompiledCommonEffects,
}

#[derive(Debug, Clone)]
struct CompiledEquipment {
    filter: Option<UnitFilter>,
    outcome: std::result::Result<CompiledEquipmentBody, String>,
}

#[derive(Debug, Clone, Default)]
struct CompiledSpecialistBody {
    unit_modifiers: Vec<CompiledStatModifier>,
    behaviors: Vec<(
        Option<std::sync::Arc<str>>,
        std::sync::Arc<CompiledBehavior>,
    )>,
    flank_travel_time_rate: i64,
    mine_damage_rate: i64,
    shield_energy_rate: i64,
}

#[derive(Debug, Clone)]
struct CompiledSpecialist {
    filter: Option<UnitFilter>,
    outcome: std::result::Result<CompiledSpecialistBody, String>,
}

#[derive(Debug, Clone)]
struct CompiledFacilityAction {
    #[cfg(test)]
    slug: String,
    #[cfg(test)]
    fight_visible: bool,
    filter: Option<UnitFilter>,
    outcome: std::result::Result<Vec<CompiledStatModifier>, String>,
}

/// Compiled pre-battle modifier tables for one [`CompiledRules`].
#[derive(Debug, Clone)]
pub(crate) struct ModifierTable {
    technologies: BTreeMap<i32, CompiledTechnology>,
    variants: BTreeMap<i32, CompiledVariant>,
    equipments: BTreeMap<i32, CompiledEquipment>,
    specialists: BTreeMap<i32, CompiledSpecialist>,
    facility_actions: BTreeMap<i32, CompiledFacilityAction>,
}

impl ModifierTable {
    /// Compiles all technologies, unit variants, equipments, perks, chain
    /// facility upgrades, and facility actions declared by `doc`.
    pub(crate) fn from_rules(doc: &CompiledRules, units: &crate::rules::UnitConfigs) -> Self {
        let (technologies, variants) = compile_unit_technologies_and_variants(doc, units);
        let equipments = compile_equipments(doc);
        let specialists = compile_specialists(doc);
        let facility_actions = compile_facility_actions(doc);

        Self {
            technologies,
            variants,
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

    /// Validates that unit variant `variant_id` is supported in this stage.
    pub(crate) fn check_variant(&self, variant_id: i32) -> Result<()> {
        let Some(entry) = self.variants.get(&variant_id) else {
            return Err(Error::new(format!(
                "variant {variant_id} is not defined in the loaded catalog"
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
    /// unit matching `rules` at `level`, populating overlay entries, bound
    /// behaviors, and formation-level `experience_rate` in `draft`.
    pub(crate) fn apply_specialists(
        &self,
        specialist_ids: &[i32],
        rules: &UnitConfig,
        level: i64,
        draft: &mut UnitLoadoutDraft,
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
                modifier.evaluate_for_main(
                    level,
                    effects::DefaultSkillScope::MainOnly,
                    &mut raw,
                    &mut draft.experience_rate,
                );
            }
            draft
                .corrections
                .extend(raw.into_iter().map(|(channel, index, correction)| {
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
                draft.behaviors.push(BoundBehavior {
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
                modifier.evaluate_for_main(
                    level,
                    effects::DefaultSkillScope::MainOnly,
                    &mut raw,
                    &mut ignored_exp,
                );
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

    /// Evaluates domain-conditional unit-variant corrections for `rules` at
    /// `level` when a variant carries a domain-restricted filter.
    pub(crate) fn variant_domain_corrections(
        &self,
        variant_ids: &[i32],
        rules: &UnitConfig,
        level: i64,
    ) -> Result<Vec<(crate::rules::UnitDomain, Channel, Entry)>> {
        let base_category = rules.category();
        let mut written = Vec::new();
        for &variant_id in variant_ids {
            let Some(entry) = self.variants.get(&variant_id) else {
                return Err(Error::new(format!(
                    "variant {variant_id} is not defined in the loaded catalog"
                )));
            };
            if entry.unit_slug != rules.type_name {
                continue;
            }
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            let Some(filter) = entry.filter.as_ref() else {
                continue;
            };
            if body.stat_modifiers.is_empty() || !filter.by_domain() {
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
            let source = if entry.emp_immune {
                MODIFIER_SOURCE
            } else {
                TECH_MODIFIER_SOURCE
            };
            let mut raw = Vec::new();
            let mut ignored_exp = ExperienceRate::default();
            for modifier in &body.stat_modifiers {
                modifier.evaluate_for_main(
                    level,
                    effects::DefaultSkillScope::MainOnly,
                    &mut raw,
                    &mut ignored_exp,
                );
            }
            written.extend(raw.into_iter().map(|(channel, index, correction)| {
                (
                    domain,
                    channel,
                    Entry {
                        index,
                        source: source.into(),
                        correction,
                    },
                )
            }));
        }
        Ok(written)
    }

    /// Evaluates active unit variants belonging to `unit_slug` at `level`,
    /// populating overlays, traits, side-table rules, extra skills, and
    /// EMP-suppression metadata in `draft`.
    ///
    /// Variants default to `emp_immune = true`, writing `MODIFIER_SOURCE` and
    /// formation `experience_rate` (EMP-immune). Variants that explicitly opt
    /// into `emp_immune = false` write `TECH_MODIFIER_SOURCE`, record
    /// `EmpTechSource`, and route `exp_rate` through EMP-suppressible
    /// `unit_experience_rate`.
    pub(crate) fn apply_variants(
        &self,
        variant_ids: &[i32],
        unit_slug: &str,
        rules: &UnitConfig,
        level: i64,
        draft: &mut UnitLoadoutDraft,
    ) -> Result<()> {
        let category = rules.category();
        for &variant_id in variant_ids {
            let Some(entry) = self.variants.get(&variant_id) else {
                return Err(Error::new(format!(
                    "variant {variant_id} is not defined in the loaded catalog"
                )));
            };
            if entry.unit_slug != unit_slug
                || entry
                    .filter
                    .as_ref()
                    .is_some_and(|filter| !filter.matches(&category))
            {
                continue;
            }
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            apply_unit_body(
                RuleSourceKind::Variant,
                variant_id,
                unit_slug,
                entry.emp_immune,
                body,
                rules,
                level,
                draft,
            )?;
        }
        Ok(())
    }

    /// Evaluates researched technologies belonging to `unit_slug` at `level`,
    /// populating overlays, traits, side-table rules, extra skills, and
    /// EMP-suppression metadata in `draft`.
    pub(crate) fn apply_technologies(
        &self,
        tech_ids: &[i32],
        unit_slug: &str,
        rules: &UnitConfig,
        level: i64,
        draft: &mut UnitLoadoutDraft,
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
            apply_unit_body(
                RuleSourceKind::Technology,
                tech_id,
                unit_slug,
                entry.emp_immune,
                body,
                rules,
                level,
                draft,
            )?;
        }
        Ok(())
    }

    /// Evaluates worn equipments for a unit matching `rules` at `level`,
    /// gating conditional modifiers on `same_type_count` and populating `draft`.
    pub(crate) fn apply_equipments(
        &self,
        equip_ids: &[i32],
        same_type_count: usize,
        rules: &UnitConfig,
        level: i64,
        draft: &mut UnitLoadoutDraft,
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
            for (condition, modifier) in &body.self_modifiers {
                if condition_holds(condition.as_ref(), same_type_count) {
                    modifier.evaluate_for_main(
                        level,
                        effects::DefaultSkillScope::MainAndExtra,
                        &mut raw,
                        &mut draft.experience_rate,
                    );
                }
            }
            let _ = body
                .common
                .apply_traits(rules, false, &mut raw, &mut draft.traits)?;
            draft
                .corrections
                .extend(raw.into_iter().map(|(channel, index, correction)| {
                    (
                        channel,
                        Entry {
                            index,
                            source: MODIFIER_SOURCE.into(),
                            correction,
                        },
                    )
                }));
            body.common
                .bind(RuleSourceKind::Equipment, equip_id, true, level, draft)?;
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
                    aura.modifier.evaluate_for_main(
                        level,
                        effects::DefaultSkillScope::MainAndExtra,
                        &mut raw,
                        exp_rate,
                    );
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
                modifier.evaluate_for_main(
                    level,
                    effects::DefaultSkillScope::AllGroups,
                    &mut raw,
                    exp_rate,
                );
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
        related_equipments: Option<RelatedEquipments<'_>>,
        facility_action_ids: &[i32],
        specialist_ids: &[i32],
        variant_ids: &[i32],
        tech_ids: &[i32],
        extra_skills: &mut [ExtraSkillConfig],
    ) -> Result<()> {
        use effects::DefaultSkillScope;
        use mechcore_modpack::skills::ModifierGroup;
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
                    let group = slot.policy.modifiers.group;
                    let uses_main_attrs = group == ModifierGroup::Main;
                    let read = |index: Index| {
                        matches!(
                            index,
                            Index::AttackDamage
                                | Index::DamageReduceRateBase
                                | Index::AttackInterval
                                | Index::SplashRange
                                | Index::AttackRange
                        )
                    };
                    let mut sources: Vec<(String, Vec<Entry>)> = Vec::new();
                    let mut dummy_exp = ExperienceRate::default();

                    for &equip_id in equipment_ids {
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
                        for (condition, modifier) in &body.self_modifiers {
                            if modifier.reaches_group(group, DefaultSkillScope::MainAndExtra)
                                && condition_holds(condition.as_ref(), same_type_count)
                            {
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

                    if let Some((self_index, side_equipments)) = related_equipments {
                        for (wearer_index, &(wearer_count, worn)) in
                            side_equipments.iter().enumerate()
                        {
                            if wearer_index == self_index {
                                continue;
                            }
                            for &equip_id in worn {
                                let Some(entry) = self.equipments.get(&equip_id) else {
                                    continue;
                                };
                                let Ok(body) = entry.outcome.as_ref() else {
                                    continue;
                                };
                                let mut raw = Vec::new();
                                for aura in &body.allied_auras {
                                    if aura
                                        .modifier
                                        .reaches_group(group, DefaultSkillScope::MainAndExtra)
                                        && condition_holds(aura.condition.as_ref(), wearer_count)
                                        && aura.exclude_equipment_id.is_none_or(|exclude_id| {
                                            !equipment_ids.contains(&exclude_id)
                                        })
                                    {
                                        aura.modifier.evaluate(level, &mut raw, &mut dummy_exp);
                                    }
                                }
                                let on_skill = raw
                                    .into_iter()
                                    .filter(|(channel, _, _)| *channel == Channel::Skill)
                                    .map(|(_, index, correction)| Entry {
                                        index,
                                        source: RELATED_SOURCE.into(),
                                        correction,
                                    })
                                    .collect::<Vec<_>>();
                                if !on_skill.is_empty() {
                                    sources
                                        .push((format!("allied equipment {equip_id}"), on_skill));
                                }
                            }
                        }
                    }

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
                            if modifier.reaches_group(group, DefaultSkillScope::AllGroups) {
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
                            sources.push((format!("energy tower skill {action_id}"), on_skill));
                        }
                    }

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
                            if modifier.reaches_group(group, DefaultSkillScope::MainOnly) {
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
                            sources.push((format!("officer {spec_id}"), on_skill));
                        }
                    }

                    for &variant_id in variant_ids {
                        let Some(entry) = self.variants.get(&variant_id) else {
                            continue;
                        };
                        if entry.unit_slug != unit_slug
                            || entry
                                .filter
                                .as_ref()
                                .is_some_and(|filter| !filter.matches(&category))
                        {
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
                            if modifier.reaches_group(group, DefaultSkillScope::MainOnly) {
                                modifier.evaluate(level, &mut raw, &mut dummy_exp);
                            }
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
                            sources.push((format!("variant {variant_id}"), on_skill));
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
                            if modifier.reaches_group(group, DefaultSkillScope::MainOnly) {
                                modifier.evaluate(level, &mut raw, &mut dummy_exp);
                            }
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

    /// Iterates `(action_id, slug, fight_visible)` for every supported facility
    /// action in this catalog (for catalog-driven tests).
    #[cfg(test)]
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

fn compile_unit_technologies_and_variants(
    doc: &CompiledRules,
    units: &crate::rules::UnitConfigs,
) -> (
    BTreeMap<i32, CompiledTechnology>,
    BTreeMap<i32, CompiledVariant>,
) {
    let mut technologies = BTreeMap::new();
    let mut variants = BTreeMap::new();
    for (unit_slug, unit) in &doc.rules.units {
        let unit_movement = units
            .get(unit_slug)
            .and_then(|u| u.movement_ability.as_deref());
        let (unlocked_by_tech, unlocked_by_variant) = collect_extra_slot_unlocks(unit);
        compile_one_unit_technologies(
            doc,
            unit_slug,
            unit,
            unit_movement,
            &unlocked_by_tech,
            &mut technologies,
        );
        compile_one_unit_variants(
            doc,
            unit_slug,
            unit,
            unit_movement,
            &unlocked_by_variant,
            &mut variants,
        );
    }
    (technologies, variants)
}

type ExtraSlotUnlockMap<'a> =
    BTreeMap<&'a str, Vec<(&'a str, &'a mechcore_modpack::skills::SkillSlotSpec)>>;

fn collect_extra_slot_unlocks(
    unit: &mechcore_modpack::pack_rules::UnitSpec,
) -> (ExtraSlotUnlockMap<'_>, ExtraSlotUnlockMap<'_>) {
    let mut by_tech: ExtraSlotUnlockMap<'_> = BTreeMap::new();
    let mut by_variant: ExtraSlotUnlockMap<'_> = BTreeMap::new();
    for (slot_id, slot) in &unit.skill_slots {
        if slot.role() != SkillSlotRole::Extra {
            continue;
        }
        match &slot.unlock {
            SlotUnlock::Tech { tech } => {
                by_tech
                    .entry(tech.as_str())
                    .or_default()
                    .push((slot_id.as_str(), slot));
            }
            SlotUnlock::Variant { variant } => {
                by_variant
                    .entry(variant.as_str())
                    .or_default()
                    .push((slot_id.as_str(), slot));
            }
            SlotUnlock::Always => {}
        }
    }
    for slots in by_tech.values_mut().chain(by_variant.values_mut()) {
        slots.sort_by_key(|(slot_id, slot)| (slot.order, *slot_id));
    }
    (by_tech, by_variant)
}

fn compile_one_unit_technologies(
    doc: &CompiledRules,
    unit_slug: &str,
    unit: &mechcore_modpack::pack_rules::UnitSpec,
    unit_movement: Option<&crate::rules::MovementAbilityDef>,
    unlocked_by_tech: &ExtraSlotUnlockMap<'_>,
    out: &mut BTreeMap<i32, CompiledTechnology>,
) {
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
                TechCompileTarget {
                    who: &format!("technology {unit_slug}.{tech_slug}"),
                    unit_slug,
                    owner_id: tech_id,
                    emp_immune: tech.emp_immune,
                    unit_movement,
                },
                &tech.effects,
                unlocked_slots,
                doc,
                |idx| doc.behaviors.technology_behavior(unit_slug, tech_slug, idx),
            )
        };
        out.insert(
            tech_id,
            CompiledTechnology {
                unit_slug: unit_slug.to_owned(),
                emp_immune: tech.emp_immune,
                outcome,
            },
        );
    }
}

fn compile_one_unit_variants(
    doc: &CompiledRules,
    unit_slug: &str,
    unit: &mechcore_modpack::pack_rules::UnitSpec,
    unit_movement: Option<&crate::rules::MovementAbilityDef>,
    unlocked_by_variant: &ExtraSlotUnlockMap<'_>,
    out: &mut BTreeMap<i32, CompiledVariant>,
) {
    for (variant_slug, variant) in &unit.variants {
        let Some(variant_id) = doc.ids.variant_id(unit_slug, variant_slug) else {
            continue;
        };
        let unlocked_slots = unlocked_by_variant
            .get(variant_slug.as_str())
            .map_or(&[][..], Vec::as_slice);
        let outcome = if variant.deferred {
            Err(format!(
                "variant {unit_slug}.{variant_slug} is deferred and not enabled in this simulator stage"
            ))
        } else if !variant.has_combat_presence(unit, variant_slug) {
            Ok(CompiledTechnologyBody::default())
        } else {
            compile_technology_body(
                TechCompileTarget {
                    who: &format!("variant {unit_slug}.{variant_slug}"),
                    unit_slug,
                    owner_id: variant_id,
                    emp_immune: variant.emp_immune,
                    unit_movement,
                },
                &variant.effects,
                unlocked_slots,
                doc,
                |idx| doc.behaviors.variant_behavior(unit_slug, variant_slug, idx),
            )
        };
        out.insert(
            variant_id,
            CompiledVariant {
                unit_slug: unit_slug.to_owned(),
                emp_immune: variant.emp_immune,
                filter: Some(variant.effective_filter(unit_slug)),
                outcome,
            },
        );
    }
}

fn compile_equipments(doc: &CompiledRules) -> BTreeMap<i32, CompiledEquipment> {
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
                filter: equip.filter.clone(),
                outcome,
            },
        );
    }
    equipments
}

fn compile_specialists(doc: &CompiledRules) -> BTreeMap<i32, CompiledSpecialist> {
    let mut specialists = BTreeMap::new();
    for (slug, perk) in &doc.rules.perks {
        let Some(&perk_id) = doc.ids.perks.get(slug) else {
            continue;
        };
        let outcome = if perk.deferred {
            Err(format!(
                "perk {slug:?} is deferred and not enabled in this simulator stage"
            ))
        } else {
            compile_specialist_effects(
                &format!("perk {slug:?}"),
                |idx| doc.behaviors.perk_behavior(slug, idx),
                &perk.effects,
                doc,
            )
        };
        specialists.insert(
            perk_id,
            CompiledSpecialist {
                filter: perk.filter.clone(),
                outcome,
            },
        );
    }
    for (slug, &officer_id) in &doc.ids.facility_upgrade_officers {
        let outcome = match doc.rules.facility_upgrade(slug) {
            Some((_, upgrade)) if upgrade.grants_chain_officer() => compile_specialist_effects(
                &format!("facility upgrade {slug:?}"),
                |_| None,
                &upgrade.effects,
                doc,
            ),
            _ => Err(format!(
                "facility upgrade {slug:?} is not a supported chain enhancement"
            )),
        };
        specialists.insert(
            officer_id,
            CompiledSpecialist {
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
    doc: &CompiledRules,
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

#[allow(clippy::too_many_arguments)]
fn apply_unit_body(
    source_kind: RuleSourceKind,
    source_id: i32,
    unit_slug: &str,
    emp_immune: bool,
    body: &CompiledTechnologyBody,
    rules: &UnitConfig,
    level: i64,
    draft: &mut UnitLoadoutDraft,
) -> Result<()> {
    let emp_affected = !emp_immune;
    let mut raw = Vec::new();
    let exp_target = match source_kind {
        RuleSourceKind::Variant if emp_immune => &mut draft.experience_rate,
        _ => &mut draft.unit_experience_rate,
    };
    for modifier in &body.stat_modifiers {
        modifier.evaluate_for_main(
            level,
            effects::DefaultSkillScope::MainOnly,
            &mut raw,
            exp_target,
        );
    }
    let inverse_air_extra_skills =
        body.common
            .apply_traits(rules, emp_affected, &mut raw, &mut draft.traits)?;
    let source = if emp_affected {
        TECH_MODIFIER_SOURCE
    } else {
        MODIFIER_SOURCE
    };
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
    let tech_damage_reduce_rate_base: Vec<Entry> = entries
        .iter()
        .filter(|(c, e)| *c == Channel::Skill && e.index == Index::DamageReduceRateBase)
        .map(|(_, e)| *e)
        .collect();
    if emp_affected {
        record_emp_tech_source(
            source_kind,
            source_id,
            body,
            &entries,
            inverse_air_extra_skills,
            &mut draft.emp_tech_sources,
        );
    }
    draft.corrections.extend(entries);
    body.common
        .bind(source_kind, source_id, emp_immune, level, draft)?;
    for &intercept in &body.intercept_missiles {
        draft
            .unit_interceptors
            .push(intercept.bind(source_id, emp_immune));
    }
    for extra in &body.extra_skills {
        let mut bound = extra.clone();
        bound
            .tech_damage_reduce_rate_base
            .extend_from_slice(&tech_damage_reduce_rate_base);
        draft.extra_skills.push(bound);
    }
    draft
        .movement_event_lines
        .extend(body.movement_event_productions.iter().cloned());
    if let Some(ds) = &body.death_summon {
        if draft.death_summon.is_some() {
            return Err(Error::new(format!(
                "unit {unit_slug:?} has multiple on_death production effects"
            )));
        }
        draft.death_summon = Some(ds.bind(level));
    }
    if let Some(reb) = body.rebirth {
        if draft.rebirth.is_some() {
            return Err(Error::new(format!(
                "unit {unit_slug:?} has multiple rebirth effects"
            )));
        }
        draft.rebirth = Some(reb);
    }
    Ok(())
}

fn record_emp_tech_source(
    source_kind: RuleSourceKind,
    source_id: i32,
    body: &CompiledTechnologyBody,
    entries: &[(Channel, Entry)],
    inverse_air_extra_skills: bool,
    out: &mut Vec<EmpTechSource>,
) {
    let changes_domain = body
        .common
        .behaviors
        .iter()
        .any(|(_, m)| m.changes_domain());
    out.push(EmpTechSource {
        source_kind,
        source_id,
        changes_domain,
        corrections: entries.to_vec(),
        inverse_air_extra_skills,
        superseded_if: emp_superseded_kind(body),
    });
}

fn emp_superseded_kind(body: &CompiledTechnologyBody) -> Option<EmpSingleSourceKind> {
    let common = &body.common;
    let no_other_effects = common.targeting_rules.is_empty()
        && common.sweep_overrides.is_empty()
        && !common.rvo_team_group
        && common.squad_links.is_empty()
        && body.intercept_missiles.is_empty()
        && common.buff_triggers.is_empty()
        && common.buff_immunities.is_empty()
        && body.extra_skills.is_empty()
        && common.production_lines.is_empty()
        && body.movement_event_productions.is_empty()
        && body.death_summon.is_none()
        && body.rebirth.is_none();
    if !no_other_effects {
        return None;
    }
    if common.damage_rules.is_empty() && common.behaviors.is_empty() && common.shields.len() == 1 {
        return Some(match common.shields[0] {
            CompiledShieldEffect::Personal { .. } => EmpSingleSourceKind::PersonalShield,
            CompiledShieldEffect::CarriedDome { .. } => EmpSingleSourceKind::CarriedShield,
        });
    }
    if common.shields.is_empty()
        && common.behaviors.is_empty()
        && common.damage_rules.len() == 1
        && matches!(
            common.damage_rules[0].action,
            effects::CompiledDamageAction::HealAttacker { .. }
        )
    {
        return Some(EmpSingleSourceKind::HealAttacker);
    }
    if common.shields.is_empty()
        && common.damage_rules.is_empty()
        && common.behaviors.len() == 1
        && let Some(template) = &common.behaviors[0].0
    {
        return Some(EmpSingleSourceKind::BehaviorTemplate(template.to_string()));
    }
    None
}

fn compile_behavior_effect(
    who: &str,
    idx: usize,
    beh: &BehaviorEffect,
    compiled: Option<&CompiledBehavior>,
    doc: &CompiledRules,
) -> std::result::Result<
    (
        Option<std::sync::Arc<str>>,
        std::sync::Arc<CompiledBehavior>,
    ),
    String,
> {
    let compiled =
        compiled.ok_or_else(|| format!("{who} effect[{idx}]: missing pre-compiled behavior IR"))?;
    validate_behavior_terrain_buffs(who, compiled, doc)?;
    let template = match beh {
        BehaviorEffect::Template(t) => Some(std::sync::Arc::<str>::from(t.template.as_str())),
        BehaviorEffect::Inline(_) => None,
    };
    Ok((template, std::sync::Arc::new(compiled.clone())))
}

fn compile_specialist_effects<'a>(
    who: &str,
    mut lookup_behavior: impl FnMut(usize) -> Option<&'a CompiledBehavior>,
    effects: &[Effect],
    doc: &CompiledRules,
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
            Effect::Behavior(beh) => {
                let Some(compiled) = lookup_behavior(idx) else {
                    return Err(format!(
                        "{who} uses behavior effect, which is not enabled on facility upgrades in this simulator stage"
                    ));
                };
                body.behaviors
                    .push(compile_behavior_effect(who, idx, beh, Some(compiled), doc)?);
            }
            Effect::InterceptMissile(_) => {
                return Err(format!(
                    "{who} uses intercept_missile effect, which is only supported on unit technologies"
                ));
            }
            other => {
                let kind = match other {
                    Effect::TargetingRule(_) => "targeting_rule",
                    Effect::SweepOverride(_) => "sweep_override",
                    Effect::DeploymentTrait { .. } => "deployment_trait",
                    Effect::DamageRule(_) => "damage_rule",
                    Effect::SquadLink(_) => "squad_link",
                    Effect::Shield(_) => "shield",
                    Effect::BuffTrigger(_) => "buff_trigger",
                    Effect::BuffImmunity(_) => "buff_immunity",
                    Effect::Production(_) | Effect::Rebirth(_) => "production/rebirth",
                    Effect::StatModifiers(_)
                    | Effect::Behavior(_)
                    | Effect::InterceptMissile(_) => {
                        unreachable!()
                    }
                };
                return Err(format!(
                    "{who} uses {kind} effect, which is not enabled on specialists in this simulator stage"
                ));
            }
        }
    }
    for (rate, label) in [
        (body.flank_travel_time_rate, "flank travel time"),
        (body.mine_damage_rate, "mine damage"),
        (body.shield_energy_rate, "shield energy"),
    ] {
        if Q32_ONE.saturating_add(rate) <= 0 {
            return Err(format!(
                "{who}: combined {label} rate reduces {label} to zero or below"
            ));
        }
    }
    Ok(body)
}

fn compile_equipment_effects(
    who: &str,
    slug: &str,
    equip_id: i32,
    effects: &[Effect],
    doc: &CompiledRules,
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
        if let Some(res) = body.common.compile_shared(who, effect, doc) {
            res?;
            continue;
        }
        match effect {
            Effect::StatModifiers(stats) => {
                let compiled = CompiledStatModifier::compile_for_equipment(stats)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                if compiled.scope.is_self() {
                    body.self_modifiers
                        .push((compiled.condition, compiled.modifier));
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
            Effect::Behavior(beh) => {
                body.common.behaviors.push(compile_behavior_effect(
                    who,
                    idx,
                    beh,
                    compiled_behaviors.equipment_behavior(slug, idx),
                    doc,
                )?);
            }
            Effect::Production(prod) => {
                let decl_index = u16::try_from(idx)
                    .map_err(|_| format!("{who}: production effect index exceeds u16"))?;
                let compiled =
                    CompiledProduction::compile(prod, equip_id, decl_index, None, true, doc)
                        .map_err(|reason| format!("{who}: {reason}"))?;
                match compiled {
                    CompiledProduction::Periodic(line) => body.common.production_lines.push(line),
                    CompiledProduction::MovementEvent { .. } | CompiledProduction::OnDeath(_) => {
                        return Err(format!(
                            "{who} uses non-periodic production effect on equipment, which is not supported"
                        ));
                    }
                }
            }
            Effect::InterceptMissile(_) => {
                return Err(format!(
                    "{who} uses intercept_missile effect, which is only supported on unit technologies"
                ));
            }
            Effect::Rebirth(_) => {
                return Err(format!(
                    "{who} uses rebirth effect on equipment, which is not supported"
                ));
            }
            _ => unreachable!("shared effect variants handled above"),
        }
    }
    Ok(body)
}

#[derive(Clone, Copy)]
struct TechCompileTarget<'a> {
    who: &'a str,
    unit_slug: &'a str,
    owner_id: i32,
    emp_immune: bool,
    unit_movement: Option<&'a crate::rules::MovementAbilityDef>,
}

fn compile_technology_body<'a>(
    target: TechCompileTarget<'_>,
    effects: &[Effect],
    unlocked_slots: &[(&str, &mechcore_modpack::skills::SkillSlotSpec)],
    doc: &CompiledRules,
    mut lookup_behavior: impl FnMut(usize) -> Option<&'a CompiledBehavior>,
) -> std::result::Result<CompiledTechnologyBody, String> {
    let TechCompileTarget {
        who,
        unit_slug,
        owner_id,
        emp_immune,
        unit_movement,
    } = target;
    if effects.is_empty() && unlocked_slots.is_empty() {
        return Err(format!(
            "{who} has no supported effects in this simulator stage"
        ));
    }
    let mut body = CompiledTechnologyBody::default();
    for &(slot_id, slot) in unlocked_slots {
        let extra =
            compile_extra_skill_slot(doc, unit_slug, slot_id, slot, Some(owner_id), emp_immune)?;
        body.extra_skills.push(extra);
    }
    for (idx, effect) in effects.iter().enumerate() {
        if let Some(res) = body.common.compile_shared(who, effect, doc) {
            res?;
            continue;
        }
        match effect {
            Effect::StatModifiers(stats) => {
                let modifier = CompiledStatModifier::compile(stats)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.stat_modifiers.push(modifier);
            }
            Effect::InterceptMissile(intercept) => {
                let compiled = CompiledInterceptMissile::compile(intercept)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.intercept_missiles.push(compiled);
            }
            Effect::Behavior(beh) => {
                let (template, compiled) =
                    compile_behavior_effect(who, idx, beh, lookup_behavior(idx), doc)?;
                let bind_who = match template.as_deref() {
                    Some(tpl) => format!("{who} effect[{idx}] (template {tpl:?})"),
                    None => format!("{who} effect[{idx}]"),
                };
                crate::rules::bind_behavior_to_movement(&bind_who, &compiled, unit_movement)
                    .map_err(|err| err.to_string())?;
                body.common.behaviors.push((template, compiled));
            }
            Effect::Production(prod) => {
                let decl_index = u16::try_from(idx)
                    .map_err(|_| format!("{who}: production effect index exceeds u16"))?;
                let compiled = CompiledProduction::compile(
                    prod,
                    owner_id,
                    decl_index,
                    Some(owner_id),
                    emp_immune,
                    doc,
                )
                .map_err(|reason| format!("{who}: {reason}"))?;
                match compiled {
                    CompiledProduction::Periodic(line) => body.common.production_lines.push(line),
                    CompiledProduction::MovementEvent { event, line } => {
                        let Some(def) = unit_movement else {
                            return Err(format!(
                                "{who} effect[{idx}]: production subscribes to movement event {event:?}, but unit {unit_slug:?} has no movement ability"
                            ));
                        };
                        if def.exports.resolve_event(&event).is_none() {
                            return Err(format!(
                                "{who} effect[{idx}]: production references unknown movement event {event:?} for unit {unit_slug:?}"
                            ));
                        }
                        body.movement_event_productions.push((event, line));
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
            _ => unreachable!("shared effect variants handled above"),
        }
    }
    Ok(body)
}

fn compile_facility_actions(doc: &CompiledRules) -> BTreeMap<i32, CompiledFacilityAction> {
    let mut facility_actions = BTreeMap::new();
    for (slug, (_, action)) in doc.rules.facility_actions() {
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
                #[cfg(test)]
                slug: slug.to_owned(),
                #[cfg(test)]
                fight_visible: action.is_fight_visible(),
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
#[cfg(test)]
mod variants_tests;
