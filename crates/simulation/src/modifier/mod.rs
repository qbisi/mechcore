//! Pre-battle modifier compilation for unit technologies, equipments,
//! specialists, chain facility upgrades, and facility actions from `ModPack`
//! v2 [`CompiledCatalog`].
//!
//! Supported pure-stat modifiers, conditional self-modifiers, allied-aura
//! equipment modifiers, per-kill damage scaling, and flank travel-time scaling
//! compile directly into [`Entry`] overlay corrections, [`ExperienceRate`]
//! multipliers, and side-wide travel-time rates. Economy-only specialists,
//! economy-only facility actions, and `free_redeploy` deployment traits compile
//! as combat no-ops. Every deferred effect primitive, extra skill-slot
//! technology, behavior-bound modifier, or contraption-stat specialist fails
//! closed with a crisp reason.

mod effects;

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::{
    CompiledCatalog,
    fixed::Q32_ONE,
    pack_rules::{DeploymentTraitKind, Effect, EffectCondition, UnitFilter},
    skills::SlotUnlock,
};

use crate::{
    Error, Result,
    data::{Channel, Entry, ExperienceRate},
    rules::UnitConfig,
};

use effects::CompiledStatModifier;

/// Overlay source tag written by unit technologies, equipments, specialists,
/// chain facility upgrades, and facility actions.
pub(crate) const MODIFIER_SOURCE: &str = "Modifier";

/// Overlay source tag written by side-wide allied-aura equipment modifiers.
pub(crate) const RELATED_SOURCE: &str = "RelatedEquipment";

/// Overlay source tag written by important-unit equipment modifiers so they
/// can be stripped on live team conversion and restored on death return.
pub(crate) const IMPORTANT_SOURCE: &str = "ImportantUnitData";

#[derive(Debug, Clone)]
struct CompiledTechnology {
    unit_slug: String,
    #[cfg(all(test, feature = "mechabellum-tests"))]
    tech_slug: String,
    outcome: std::result::Result<Vec<CompiledStatModifier>, String>,
}

#[derive(Debug, Clone)]
struct AlliedAura {
    exclude_equipment_id: Option<i32>,
    condition: Option<EffectCondition>,
    modifier: CompiledStatModifier,
}

#[derive(Debug, Clone, Default)]
struct CompiledEquipmentBody {
    self_modifiers: Vec<(Option<EffectCondition>, CompiledStatModifier)>,
    allied_auras: Vec<AlliedAura>,
    important: bool,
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
    flank_travel_time_rate: i64,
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
                let outcome = if tech.deferred {
                    Err(format!(
                        "technology {unit_slug}.{tech_slug} is deferred and not enabled in this simulator stage"
                    ))
                } else if slot_unlock_techs.contains(tech_slug.as_str()) {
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
            let outcome = if equip.deferred {
                Err(format!(
                    "equipment {slug:?} is deferred and not enabled in this simulator stage"
                ))
            } else {
                compile_equipment_effects(
                    &format!("equipment {slug:?}"),
                    &equip.effects,
                    &doc.ids.equipments,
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

    /// Evaluates active specialists and expanded chain facility upgrades for a
    /// unit matching `rules` at `level`, appending overlay entries and updating
    /// formation-level `exp_rate`.
    pub(crate) fn apply_specialists(
        &self,
        specialist_ids: &[i32],
        rules: &UnitConfig,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        exp_rate: &mut ExperienceRate,
    ) -> Result<()> {
        let category = rules.category();
        for &specialist_id in specialist_ids {
            let Some(entry) = self.specialists.get(&specialist_id) else {
                return Err(Error::new(format!(
                    "specialist {specialist_id} is not defined in the loaded catalog"
                )));
            };
            let body = entry.outcome.as_ref().map_err(Error::new)?;
            if body.unit_modifiers.is_empty()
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
        }
        Ok(())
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
    /// gating conditional modifiers on `same_type_count`, appending overlay
    /// entries, updating `exp_rate`, and marking `important` when any matching
    /// equipment grants the `important_unit` trait.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn apply_equipments(
        &self,
        equip_ids: &[i32],
        same_type_count: usize,
        rules: &UnitConfig,
        level: i64,
        out: &mut Vec<(Channel, Entry)>,
        exp_rate: &mut ExperienceRate,
        important: &mut bool,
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
            if body.important {
                *important = true;
            }
            let source = if body.important {
                IMPORTANT_SOURCE
            } else {
                MODIFIER_SOURCE
            };
            let mut raw = Vec::new();
            for (condition, modifier) in &body.self_modifiers {
                if condition_holds(condition.as_ref(), same_type_count) {
                    modifier.evaluate(level, &mut raw, exp_rate);
                }
            }
            out.extend(raw.into_iter().map(|(channel, index, correction)| {
                (
                    channel,
                    Entry {
                        index,
                        source: source.into(),
                        correction,
                    },
                )
            }));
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
            compile_specialist_effects(&format!("specialist {slug:?}"), &spec.effects)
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
            Some(upgrade) if upgrade.grants_chain_officer() => {
                compile_specialist_effects(&format!("facility upgrade {slug:?}"), &upgrade.effects)
            }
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

fn compile_specialist_effects(
    who: &str,
    effects: &[Effect],
) -> std::result::Result<CompiledSpecialistBody, String> {
    if effects.is_empty() {
        return Ok(CompiledSpecialistBody::default());
    }
    let mut body = CompiledSpecialistBody::default();
    for effect in effects {
        match effect {
            Effect::StatModifiers(stats) => {
                let compiled = CompiledStatModifier::compile_for_specialist(stats)
                    .map_err(|reason| format!("{who}: {reason}"))?;
                body.flank_travel_time_rate = body
                    .flank_travel_time_rate
                    .saturating_add(compiled.flank_travel_time_rate);
                if !compiled.modifier.is_empty() {
                    body.unit_modifiers.push(compiled.modifier);
                }
            }
            Effect::DeploymentTrait { .. } => {
                return Err(format!(
                    "{who} uses deployment_trait effect, which is not enabled in this simulator stage"
                ));
            }
        }
    }
    if Q32_ONE.saturating_add(body.flank_travel_time_rate) <= 0 {
        return Err(format!(
            "{who}: combined flank travel time rate reduces travel duration to zero or below"
        ));
    }
    Ok(body)
}

fn compile_equipment_effects(
    who: &str,
    effects: &[Effect],
    equip_ids: &BTreeMap<String, i32>,
) -> std::result::Result<CompiledEquipmentBody, String> {
    if effects.is_empty() {
        return Err(format!(
            "{who} has no supported stat modifiers in this simulator stage"
        ));
    }
    let mut body = CompiledEquipmentBody::default();
    for effect in effects {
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
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::FreeRedeploy,
            } => {
                body.free_redeploy = true;
            }
            Effect::DeploymentTrait {
                trait_kind: DeploymentTraitKind::ImportantUnit,
            } => {
                body.important = true;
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
            Effect::DeploymentTrait { .. } => {
                return Err(format!(
                    "{who} uses deployment_trait effect, which is not enabled in this simulator stage"
                ));
            }
        }
    }
    Ok(compiled)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mechcore_document::{ModPack, pack_rules};

    use crate::{
        SimulationCatalog,
        data::{ExperienceRate, Stats},
        rules::UnitDomain,
    };

    #[test]
    fn reference_specialists_upgrades_and_free_redeploy_equipment_apply_cleanly() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let sim = SimulationCatalog::load_pack(pack_dir).expect("reference catalog");
        let sniper = sim.config.units.get("sniper").unwrap();
        let brawler = sim.config.units.get("brawler").unwrap();
        let base_sniper = Stats::at_level(sniper, 1).unwrap();
        let base_brawler = Stats::at_level(brawler, 1).unwrap();

        let elite_sniper = sim.document.ids.specialists["elite_sniper_officer"];
        let tactical = sim.document.ids.specialists["tactical_officer"];
        let supply = sim.document.ids.specialists["supply_officer"];
        let attack_boost = sim.document.ids.facility_upgrade_officers["attack_boost"];
        let defense_boost = sim.document.ids.facility_upgrade_officers["defense_boost"];
        let jump_thruster = sim.document.ids.equipments["jump_thruster"];

        for id in [elite_sniper, tactical, supply, attack_boost, defense_boost] {
            sim.modifiers.check_specialist(id).unwrap();
        }

        // Elite sniper (+10% damage to snipers only) + tactical (+15%) + attack_boost (+12%)
        // + defense_boost (+12% life) + jump_thruster (+4m/s speed + free_redeploy no-op).
        let mut sniper_entries = Vec::new();
        let mut exp = ExperienceRate::default();
        sim.modifiers
            .apply_specialists(
                &[elite_sniper, tactical, supply, attack_boost, defense_boost],
                sniper,
                1,
                &mut sniper_entries,
                &mut exp,
            )
            .unwrap();
        let mut important = false;
        sim.modifiers
            .apply_equipments(
                &[jump_thruster],
                1,
                sniper,
                1,
                &mut sniper_entries,
                &mut exp,
                &mut important,
            )
            .unwrap();
        assert!(!important);
        let buffed_sniper = Stats::corrected(sniper, 1, &sniper_entries).unwrap();
        assert!(
            buffed_sniper.attack_damage_against(UnitDomain::Ground)
                > base_sniper.attack_damage_against(UnitDomain::Ground)
        );
        assert!(buffed_sniper.max_life() > base_sniper.max_life());
        assert_eq!(
            buffed_sniper.move_speed_q32(),
            base_sniper.move_speed_q32() + (4_i64 << 32)
        );

        // Unit-filtered specialist (`elite_sniper_officer`) leaves brawler untouched.
        let mut brawler_entries = Vec::new();
        sim.modifiers
            .apply_specialists(&[elite_sniper], brawler, 1, &mut brawler_entries, &mut exp)
            .unwrap();
        assert_eq!(brawler_entries.as_slice(), []);
        assert_eq!(
            Stats::corrected(brawler, 1, &brawler_entries)
                .unwrap()
                .attack_damage_against(UnitDomain::Ground),
            base_brawler.attack_damage_against(UnitDomain::Ground)
        );
    }

    #[test]
    fn reference_conditional_and_allied_aura_equipments_gate_and_compound() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let mut pack = ModPack::load(pack_dir).expect("load reference pack");
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.equipments.insert(
            "solo_boost".to_owned(),
            pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::StatModifiers(
                    pack_rules::StatModifiersEffect {
                        condition: Some(pack_rules::EffectCondition::UnitSquadCountLe {
                            max_squads: 1,
                        }),
                        max_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.5)),
                        ..pack_rules::StatModifiersEffect::default()
                    },
                )],
            },
        );
        rules.equipments.insert(
            "drain_aura".to_owned(),
            pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![
                    pack_rules::Effect::StatModifiers(pack_rules::StatModifiersEffect {
                        max_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(1.0)),
                        ..pack_rules::StatModifiersEffect::default()
                    }),
                    pack_rules::Effect::StatModifiers(pack_rules::StatModifiersEffect {
                        scope: pack_rules::ModifierScope::OtherAllies,
                        exclude_equipment: Some("drain_aura".to_owned()),
                        max_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(-0.1)),
                        ..pack_rules::StatModifiersEffect::default()
                    }),
                ],
            },
        );
        let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let solo_id = sim.document.ids.equipments["solo_boost"];
        let drain_id = sim.document.ids.equipments["drain_aura"];
        let sniper = sim.config.units.get("sniper").unwrap();
        let base_life = Stats::at_level(sniper, 1).unwrap().max_life();

        // Active when squad count <= 1, inactive when squad count == 2.
        let mut active = Vec::new();
        let mut inactive = Vec::new();
        let mut exp = ExperienceRate::default();
        let mut important = false;
        sim.modifiers
            .apply_equipments(
                &[solo_id],
                1,
                sniper,
                1,
                &mut active,
                &mut exp,
                &mut important,
            )
            .unwrap();
        sim.modifiers
            .apply_equipments(
                &[solo_id],
                2,
                sniper,
                1,
                &mut inactive,
                &mut exp,
                &mut important,
            )
            .unwrap();
        assert!(Stats::corrected(sniper, 1, &active).unwrap().max_life() > base_life);
        assert_eq!(
            Stats::corrected(sniper, 1, &inactive).unwrap().max_life(),
            base_life
        );

        // Two aura wearers exclude each other and compound 0.9 * 0.9 on a non-wearer.
        let side = [
            (1_usize, &[drain_id][..]),
            (1, &[][..]),
            (1, &[drain_id][..]),
        ];
        let mut wearer_aura = Vec::new();
        let mut ally_aura = Vec::new();
        sim.modifiers
            .apply_related_equipments(0, &side, &[drain_id], 1, &mut wearer_aura, &mut exp)
            .unwrap();
        sim.modifiers
            .apply_related_equipments(1, &side, &[], 1, &mut ally_aura, &mut exp)
            .unwrap();
        assert_eq!(wearer_aura.as_slice(), []);
        assert_eq!(ally_aura.len(), 2);
        assert!(
            ally_aura
                .iter()
                .all(|(_, entry)| entry.source == super::RELATED_SOURCE)
        );
        assert!(Stats::corrected(sniper, 1, &ally_aura).unwrap().max_life() < base_life);
    }

    #[test]
    fn other_allies_aura_skips_wearer_even_without_exclude_equipment() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let mut pack = ModPack::load(pack_dir).expect("load reference pack");
        std::sync::Arc::make_mut(&mut pack.rules).equipments.insert(
            "allied_banner".to_owned(),
            pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::StatModifiers(
                    pack_rules::StatModifiersEffect {
                        scope: pack_rules::ModifierScope::OtherAllies,
                        damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.2)),
                        ..pack_rules::StatModifiersEffect::default()
                    },
                )],
            },
        );
        let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let banner_id = sim.document.ids.equipments["allied_banner"];
        let side = [(1_usize, &[banner_id][..]), (1, &[][..])];
        let mut exp = ExperienceRate::default();
        let mut banner_self = Vec::new();
        let mut banner_ally = Vec::new();
        sim.modifiers
            .apply_related_equipments(0, &side, &[banner_id], 1, &mut banner_self, &mut exp)
            .unwrap();
        sim.modifiers
            .apply_related_equipments(1, &side, &[], 1, &mut banner_ally, &mut exp)
            .unwrap();
        assert_eq!(banner_self.as_slice(), []);
        assert_eq!(banner_ally.len(), 1);
        assert_eq!(banner_ally[0].1.source, super::RELATED_SOURCE);
    }

    #[test]
    fn negative_damage_per_kill_rate_fails_closed() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let mut pack = ModPack::load(pack_dir).expect("load reference pack");
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.specialists.insert(
            "neg_kill_scalar".to_owned(),
            pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::StatModifiers(
                    pack_rules::StatModifiersEffect {
                        damage_per_kill_rate: Some(pack_rules::ScalarOrByLevel::Scalar(-0.1)),
                        ..pack_rules::StatModifiersEffect::default()
                    },
                )],
            },
        );
        rules.specialists.insert(
            "neg_kill_by_level".to_owned(),
            pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: false,
                effects: vec![pack_rules::Effect::StatModifiers(
                    pack_rules::StatModifiersEffect {
                        damage_per_kill_rate: Some(pack_rules::ScalarOrByLevel::ByLevel(vec![
                            0.1, -0.05,
                        ])),
                        ..pack_rules::StatModifiersEffect::default()
                    },
                )],
            },
        );
        let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        for slug in ["neg_kill_scalar", "neg_kill_by_level"] {
            let id = sim.document.ids.specialists[slug];
            let err = sim.modifiers.check_specialist(id).unwrap_err().to_string();
            assert!(
                err.contains("negative damage_per_kill_rate"),
                "{slug}: unexpected error {err}"
            );
        }
    }

    #[test]
    fn reference_facility_actions_filter_stats_and_treat_economy_actions_as_noops() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let sim = SimulationCatalog::load_pack(pack_dir).expect("reference catalog");
        let ids = &sim.document.ids.facility_actions;
        let range_id = ids["enhanced_range"];
        let speed_id = ids["high_mobility"];
        let econ_id = ids["mass_recruit"];

        sim.modifiers.check_facility_action(range_id).unwrap();
        sim.modifiers.check_facility_action(speed_id).unwrap();
        sim.modifiers.check_facility_action(econ_id).unwrap();
        assert!(sim.modifiers.check_facility_action(999_999).is_err());

        let sniper = sim.config.units.get("sniper").unwrap();
        let brawler = sim.config.units.get("brawler").unwrap();
        let base_sniper = Stats::at_level(sniper, 1).unwrap();
        let base_brawler = Stats::at_level(brawler, 1).unwrap();

        // Economy-only action writes no corrections.
        let mut econ_entries = Vec::new();
        let mut exp = ExperienceRate::default();
        sim.modifiers
            .apply_facility_actions(&[econ_id], sniper, 1, &mut econ_entries, &mut exp)
            .unwrap();
        assert_eq!(econ_entries.as_slice(), []);

        // Ranged unit receives both +15m range and +3m/s move speed.
        let mut sniper_entries = Vec::new();
        sim.modifiers
            .apply_facility_actions(
                &[range_id, speed_id],
                sniper,
                1,
                &mut sniper_entries,
                &mut exp,
            )
            .unwrap();
        let buffed_sniper = Stats::corrected(sniper, 1, &sniper_entries).unwrap();
        assert_eq!(
            buffed_sniper.attack_range_against(UnitDomain::Ground),
            base_sniper.attack_range_against(UnitDomain::Ground) + 15_000
        );
        assert_eq!(
            buffed_sniper.move_speed_q32(),
            base_sniper.move_speed_q32() + (3_i64 << 32)
        );

        // Melee unit ignores enhanced_range (ranged-only filter) but gains +3m/s speed.
        let mut brawler_entries = Vec::new();
        sim.modifiers
            .apply_facility_actions(
                &[range_id, speed_id],
                brawler,
                1,
                &mut brawler_entries,
                &mut exp,
            )
            .unwrap();
        let buffed_brawler = Stats::corrected(brawler, 1, &brawler_entries).unwrap();
        assert_eq!(
            buffed_brawler.attack_range_against(UnitDomain::Ground),
            base_brawler.attack_range_against(UnitDomain::Ground)
        );
        assert_eq!(
            buffed_brawler.move_speed_q32(),
            base_brawler.move_speed_q32() + (3_i64 << 32)
        );
    }

    #[test]
    fn facility_action_with_deferred_effect_fails_closed() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let mut pack = ModPack::load(pack_dir).expect("load reference pack");
        std::sync::Arc::make_mut(&mut pack.rules)
            .facility_actions
            .insert(
                "deferred_action".to_owned(),
                pack_rules::FacilityActionSpec {
                    supply: 100,
                    fight_visible: true,
                    mass_recruit: false,
                    shop_unit_level: 0,
                    granted: 0,
                    owed: 0,
                    filter: None,
                    effects: vec![pack_rules::Effect::DeploymentTrait {
                        trait_kind: pack_rules::DeploymentTraitKind::FreeRedeploy,
                    }],
                },
            );
        let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let deferred_id = sim.document.ids.facility_actions["deferred_action"];
        let err = sim
            .modifiers
            .check_facility_action(deferred_id)
            .unwrap_err();
        assert!(
            err.to_string().contains("deferred_action")
                && err.to_string().contains("deployment_trait"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn deferred_flag_fails_closed_for_technologies_equipments_and_specialists() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let mut pack = ModPack::load(pack_dir).expect("load reference pack");
        let rules = std::sync::Arc::make_mut(&mut pack.rules);
        rules.units.get_mut("sniper").unwrap().technologies.insert(
            "future_tech".to_owned(),
            pack_rules::TechSpec {
                supply: 200,
                emp_immune: false,
                deferred: true,
                init_order: None,
                effects: vec![pack_rules::Effect::StatModifiers(
                    pack_rules::StatModifiersEffect {
                        damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.5)),
                        ..pack_rules::StatModifiersEffect::default()
                    },
                )],
            },
        );
        rules.equipments.insert(
            "future_equip".to_owned(),
            pack_rules::EquipmentSpec {
                card: None,
                filter: None,
                deferred: true,
                effects: Vec::new(),
            },
        );
        rules.specialists.insert(
            "future_spec".to_owned(),
            pack_rules::SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: None,
                deferred: true,
                effects: Vec::new(),
            },
        );

        let sim = SimulationCatalog::from_pack(&pack).expect("pack compiles");
        let sniper = sim.config.units.get("sniper").unwrap();
        let tech_id = sim
            .document
            .ids
            .technology_id("sniper", "future_tech")
            .unwrap();
        let equip_id = sim.document.ids.equipments["future_equip"];
        let spec_id = sim.document.ids.specialists["future_spec"];

        assert!(
            sim.modifiers
                .check_technology(tech_id)
                .unwrap_err()
                .to_string()
                .contains("deferred")
        );
        let mut entries = Vec::new();
        let mut exp = ExperienceRate::default();
        let mut important = false;
        assert!(
            sim.modifiers
                .apply_equipments(
                    &[equip_id],
                    1,
                    sniper,
                    1,
                    &mut entries,
                    &mut exp,
                    &mut important,
                )
                .unwrap_err()
                .to_string()
                .contains("deferred")
        );
        assert!(
            sim.modifiers
                .check_specialist(spec_id)
                .unwrap_err()
                .to_string()
                .contains("deferred")
        );
    }
}
