//! Pre-battle modifier compilation for unit technologies, equipments, and
//! economy-only specialists from `ModPack` v2 [`CompiledCatalog`].
//!
//! Supported pure-stat modifiers compile directly into [`Entry`] overlay
//! corrections and [`ExperienceRate`] multipliers. Economy-only specialists
//! with empty `effects[]` compile as combat no-ops. Every deferred effect
//! primitive, extra skill-slot technology, behavior-bound modifier, or combat
//! specialist fails closed with a crisp reason.

mod effects;

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::{
    CompiledCatalog,
    pack_rules::{Effect, UnitFilter},
    skills::SlotUnlock,
};

use crate::{
    Error, Result,
    data::{Channel, Entry, ExperienceRate},
    rules::UnitConfig,
};

use effects::CompiledStatModifier;

/// Overlay source tag written by unit technologies and equipments.
pub(crate) const MODIFIER_SOURCE: &str = "Modifier";

#[derive(Debug, Clone)]
struct CompiledTechnology {
    unit_slug: String,
    #[cfg(all(test, feature = "mechabellum-tests"))]
    tech_slug: String,
    outcome: std::result::Result<Vec<CompiledStatModifier>, String>,
}

#[derive(Debug, Clone)]
struct CompiledEquipment {
    #[cfg(all(test, feature = "mechabellum-tests"))]
    slug: String,
    filter: Option<UnitFilter>,
    outcome: std::result::Result<Vec<CompiledStatModifier>, String>,
}

#[derive(Debug, Clone)]
struct CompiledSpecialist {
    outcome: std::result::Result<(), String>,
}

/// Compiled pre-battle modifier tables for one [`CompiledCatalog`].
#[derive(Debug, Clone)]
pub(crate) struct ModifierTable {
    technologies: BTreeMap<i32, CompiledTechnology>,
    equipments: BTreeMap<i32, CompiledEquipment>,
    specialists: BTreeMap<i32, CompiledSpecialist>,
}

impl ModifierTable {
    /// Compiles all technologies, equipments, and specialists declared by `doc`.
    pub(crate) fn from_document(doc: &CompiledCatalog) -> Self {
        let mut technologies = BTreeMap::new();
        for (unit_slug, unit) in &doc.rules.units {
            let slot_unlock_techs: BTreeSet<&str> = unit
                .skill_slots
                .values()
                .filter_map(|slot| match &slot.unlock {
                    SlotUnlock::Always => None,
                    SlotUnlock::Tech { tech } => Some(tech.as_str()),
                })
                .collect();

            for (tech_slug, tech) in &unit.technologies {
                let Some(tech_id) = doc.ids.technology_id(unit_slug, tech_slug) else {
                    continue;
                };
                let outcome = if slot_unlock_techs.contains(tech_slug.as_str()) {
                    Err(format!(
                        "technology {unit_slug}.{tech_slug} unlocks an extra skill slot, \
                         which is not enabled in this simulator stage"
                    ))
                } else {
                    compile_effect_list(
                        &format!("technology {unit_slug}.{tech_slug}"),
                        &tech.effects,
                    )
                };
                technologies.insert(
                    tech_id,
                    CompiledTechnology {
                        unit_slug: unit_slug.clone(),
                        #[cfg(all(test, feature = "mechabellum-tests"))]
                        tech_slug: tech_slug.clone(),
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
            let outcome = compile_effect_list(&format!("equipment {slug:?}"), &equip.effects);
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

        let mut specialists = BTreeMap::new();
        for (slug, spec) in &doc.rules.specialists {
            let Some(&spec_id) = doc.ids.specialists.get(slug) else {
                continue;
            };
            let outcome = if spec.effects.is_empty() {
                Ok(())
            } else {
                Err(format!(
                    "specialist {slug:?} applies combat effects that are not enabled \
                     in this simulator stage"
                ))
            };
            specialists.insert(spec_id, CompiledSpecialist { outcome });
        }
        // Chain facility upgrades expand into implicit officer IDs in `SidePlan`;
        // refuse them here as defense-in-depth alongside blueprint rejection.
        for (slug, &officer_id) in &doc.ids.facility_upgrade_officers {
            specialists.insert(
                officer_id,
                CompiledSpecialist {
                    outcome: Err(format!(
                        "facility upgrade {slug:?} is not enabled in this simulator stage"
                    )),
                },
            );
        }

        Self {
            technologies,
            equipments,
            specialists,
        }
    }

    /// Validates that specialist `specialist_id` is an economy-only combat no-op.
    pub(crate) fn check_specialist(&self, specialist_id: i32) -> Result<()> {
        let Some(entry) = self.specialists.get(&specialist_id) else {
            return Err(Error::new(format!(
                "specialist {specialist_id} is not defined in the loaded catalog"
            )));
        };
        match &entry.outcome {
            Ok(()) => Ok(()),
            Err(reason) => Err(Error::new(reason)),
        }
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

    /// Evaluates researched technologies belonging to `unit_slug` at `level`,
    /// appending overlay entries and updating `unit_exp_rate`.
    pub(crate) fn apply_technologies(
        &self,
        tech_ids: &[i32],
        unit_slug: &str,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        unit_exp_rate: &mut ExperienceRate,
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
            let modifiers = entry.outcome.as_ref().map_err(Error::new)?;
            let mut raw = Vec::new();
            for modifier in modifiers {
                modifier.evaluate(level, &mut raw, unit_exp_rate);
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

    /// Evaluates worn equipments for a unit matching `rules` at `level`,
    /// appending overlay entries and updating `exp_rate`.
    pub(crate) fn apply_equipments(
        &self,
        equip_ids: &[i32],
        rules: &UnitConfig,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        exp_rate: &mut ExperienceRate,
    ) -> Result<()> {
        let category = rules.category();
        for &equip_id in equip_ids {
            let Some(entry) = self.equipments.get(&equip_id) else {
                return Err(Error::new(format!(
                    "equipment {equip_id} is not defined in the loaded catalog"
                )));
            };
            let modifiers = entry.outcome.as_ref().map_err(Error::new)?;
            if entry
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

    /// Iterates `(equip_id, slug)` for every supported pure-stat equipment in
    /// this catalog (for catalog-driven tests).
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn supported_equipments(&self) -> Vec<(i32, &str)> {
        self.equipments
            .iter()
            .filter(|(_, entry)| entry.outcome.is_ok())
            .map(|(&id, entry)| (id, entry.slug.as_str()))
            .collect()
    }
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
            other => {
                return Err(format!(
                    "{who} uses {} effect, which is not enabled in this simulator stage",
                    effect_kind_label(other)
                ));
            }
        }
    }
    Ok(compiled)
}

const fn effect_kind_label(effect: &Effect) -> &'static str {
    match effect {
        Effect::StatModifiers(_) => "stat_modifiers",
        Effect::TargetingRule(_) => "targeting_rule",
        Effect::BuffTrigger(_) => "buff_trigger",
        Effect::BuffImmunity(_) => "buff_immunity",
        Effect::PersonalShield { .. } => "personal_shield",
        Effect::CarriedShield { .. } => "carried_shield",
        Effect::Production(_) => "production",
        Effect::InterceptMissile(_) => "intercept_missile",
        Effect::CombatModifier(_) => "combat_modifier",
        Effect::LinkedGroup(_) => "linked_group",
        Effect::Rebirth(_) => "rebirth",
        Effect::DeploymentTrait { .. } => "deployment_trait",
        Effect::Behavior(_) => "behavior",
    }
}
