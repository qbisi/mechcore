//! Clean-room L3 declarative combat behavior state machines and compile-time
//! typed templates (`docs/spec/modpack/fsm.md`).
//!
//! Behavior templates live under `rules/behaviors/<template>.fsm` and declare
//! strongly typed parameters (`meters`, `seconds`, `rate`, `integer`,
//! `integer_curve`, `boolean`). Call sites reference a template via
//! `{"type": "behavior", "template": ..., "params": ...}` or embed an inline
//! machine via `{"type": "behavior", "initial": ..., "states": ..., ...}`.
//!
//! Both forms share a single unified AST ([`schema`]) and validate/compile
//! **in one pass at pack compile time** into identical [`CompiledBehavior`] IR
//! ([`compile`]), so `crates/simulation` never looks up templates at runtime
//! and never interprets scripts or string reflection paths.

mod compile;
mod locals;
pub use locals::{Arithmetic, Expr, LocalType, Operand};
pub(crate) mod dsl;
#[cfg(test)]
mod dsl_tests;
mod movement;
mod schema;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use crate::pack_rules::{Effect, PackRules};

pub use compile::{
    CompiledBehavior, CompiledBehaviorAction, CompiledBehaviorBuff, CompiledBehaviorOverlay,
    CompiledBehaviorStatOverlay, CompiledBehaviorState, CompiledBehaviorTransition,
    CompiledDistanceRhs, CompiledGuard, CompiledMachineActionCall, CompiledMachineArg,
    CompiledTransitionFrom, CompiledTrigger,
};
pub use movement::{
    CompiledMovementArrival, CompiledMovementCombat, CompiledMovementExposedAction,
    CompiledMovementMachine, CompiledMovementOverlays, CompiledMovementState,
    CompiledMovementTimer, CompiledMovementTransition, MAX_MOVEMENT_EXPORTED_STATES,
    MAX_MOVEMENT_STATES, MovementActionSpec, MovementArrivalSpec, MovementBehaviorTemplateSpec,
    MovementCombatSpec, MovementExposedActionSpec, MovementExposedOp, MovementMachineSpec,
    MovementOverlaySpec, MovementStatePhase, MovementStateSpec, MovementTransitionMode,
    MovementTransitionSpec, MovementTrigger,
};
pub use schema::{
    BehaviorActionSpec, BehaviorCollapseReason, BehaviorDamageBasis, BehaviorDistanceMetric,
    BehaviorDomainRef, BehaviorEffect, BehaviorEmpPolicy, BehaviorGuardSpec, BehaviorHook,
    BehaviorMachineKind, BehaviorMachineSpec, BehaviorOverlaySpec, BehaviorParamType,
    BehaviorParamValue, BehaviorPreemptKind, BehaviorStartPhase, BehaviorStatOverlaySpec,
    BehaviorStateSpec, BehaviorTargetRef, BehaviorTemplate, BehaviorTemplateKind,
    BehaviorTemplateRef, BehaviorTemplateSpec, BehaviorTimerSlot, BehaviorTransitionSpec,
    BehaviorTrigger, BehaviorVisibility, CompareOp, MAX_GUARD_DEPTH, MachineActionParamSlot,
    MachineEventRef, MachineStateRef, ParamRef, ParamSlot, TransitionFrom,
};

// ============================================================================
// BehaviorSet & CompiledBehaviorSet Registries
// ============================================================================

/// Deterministic owner key locating a compiled behavior effect in a [`PackRules`].
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BehaviorOwnerKey {
    Technology {
        unit: String,
        tech: String,
        effect_index: usize,
    },
    Variant {
        unit: String,
        variant: String,
        effect_index: usize,
    },
    Equipment {
        slug: String,
        effect_index: usize,
    },
    Perk {
        slug: String,
        effect_index: usize,
    },
    FacilityAction {
        slug: String,
        effect_index: usize,
    },
    FacilityUpgrade {
        slug: String,
        effect_index: usize,
    },
    Structure {
        slug: String,
        behavior_index: usize,
    },
}

impl BehaviorOwnerKey {
    fn canonical_id(&self) -> String {
        match self {
            Self::Technology {
                unit,
                tech,
                effect_index,
            } => format!("tech:{unit}.{tech}#{effect_index}"),
            Self::Variant {
                unit,
                variant,
                effect_index,
            } => format!("variant:{unit}.{variant}#{effect_index}"),
            Self::Equipment { slug, effect_index } => format!("equipment:{slug}#{effect_index}"),
            Self::Perk { slug, effect_index } => format!("perk:{slug}#{effect_index}"),
            Self::FacilityAction { slug, effect_index } => {
                format!("facility_action:{slug}#{effect_index}")
            }
            Self::FacilityUpgrade { slug, effect_index } => {
                format!("facility_upgrade:{slug}#{effect_index}")
            }
            Self::Structure {
                slug,
                behavior_index,
            } => format!("structure:{slug}#{behavior_index}"),
        }
    }
}

/// Validated behavior template registry attached to a loaded [`crate::ModPack`],
/// partitioning `rules/behaviors/*.fsm` by `"kind"` into strictly separated
/// skill/combat templates (`"skill"`) and movement state-machine templates
/// (`"movement"`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BehaviorSet {
    templates: BTreeMap<String, BehaviorTemplateSpec>,
    movement_templates: BTreeMap<String, MovementBehaviorTemplateSpec>,
}

impl BehaviorSet {
    /// Builds and validates both skill and movement behavior template registries
    /// from [`PackRules`].
    ///
    /// # Errors
    ///
    /// Returns an error if any template in `rules.behaviors` fails validation.
    pub fn from_rules(rules: &PackRules) -> Result<Self, String> {
        let mut templates = BTreeMap::new();
        let mut movement_templates = BTreeMap::new();
        for (slug, tpl) in &rules.behaviors {
            tpl.validate(slug)?;
            match tpl {
                BehaviorTemplate::Skill(spec) => {
                    templates.insert(slug.clone(), (**spec).clone());
                }
                BehaviorTemplate::Movement(spec) => {
                    movement_templates.insert(slug.clone(), (**spec).clone());
                }
            }
        }
        Ok(Self {
            templates,
            movement_templates,
        })
    }

    /// Returns `true` when neither skill nor movement templates are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty() && self.movement_templates.is_empty()
    }

    /// Returns all validated compile-time skill behavior templates keyed by slug.
    #[must_use]
    pub const fn templates(&self) -> &BTreeMap<String, BehaviorTemplateSpec> {
        &self.templates
    }

    /// Returns all validated compile-time movement state-machine templates keyed by slug.
    #[must_use]
    pub const fn movement_templates(&self) -> &BTreeMap<String, MovementBehaviorTemplateSpec> {
        &self.movement_templates
    }

    /// Validates templates and compiles every `Effect::Behavior` across `rules`
    /// into canonical [`CompiledBehavior`] IR (expanding all template calls at
    /// compile time).
    ///
    /// # Errors
    ///
    /// Returns an error if any template or `Effect::Behavior` fails validation
    /// or compilation.
    pub fn compile_for_rules(&self, rules: &PackRules) -> Result<CompiledBehaviorSet, String> {
        for (slug, tpl) in &rules.behaviors {
            tpl.validate(slug)?;
        }
        let mut machines = BTreeMap::new();

        for (unit_slug, unit) in &rules.units {
            compile_unit_behaviors(unit_slug, unit, &rules.behaviors, &mut machines)?;
        }
        for (slug, equip) in &rules.equipments {
            compile_effect_list(
                &rules.behaviors,
                &equip.effects,
                |idx| format!("equipment {slug} effect[{idx}]"),
                |idx| BehaviorOwnerKey::Equipment {
                    slug: slug.clone(),
                    effect_index: idx,
                },
                &mut machines,
            )?;
        }
        for (slug, perk) in &rules.perks {
            compile_effect_list(
                &rules.behaviors,
                &perk.effects,
                |idx| format!("perk {slug} effect[{idx}]"),
                |idx| BehaviorOwnerKey::Perk {
                    slug: slug.clone(),
                    effect_index: idx,
                },
                &mut machines,
            )?;
        }
        for (slug, (_, action)) in rules.facility_actions() {
            compile_effect_list(
                &rules.behaviors,
                &action.effects,
                |idx| format!("facility_action {slug} effect[{idx}]"),
                |idx| BehaviorOwnerKey::FacilityAction {
                    slug: slug.to_owned(),
                    effect_index: idx,
                },
                &mut machines,
            )?;
        }
        for (slug, (_, upgrade)) in rules.facility_upgrades() {
            compile_effect_list(
                &rules.behaviors,
                &upgrade.effects,
                |idx| format!("facility_upgrade {slug} effect[{idx}]"),
                |idx| BehaviorOwnerKey::FacilityUpgrade {
                    slug: slug.to_owned(),
                    effect_index: idx,
                },
                &mut machines,
            )?;
        }
        for (slug, spec) in &rules.structures {
            if let crate::pack_rules::StructureSpec::Fortification {
                skill_slots,
                behaviors,
                ..
            } = spec
            {
                for (idx, beh) in behaviors.iter().enumerate() {
                    let who = format!("structure {slug} behavior[{idx}]");
                    let compiled = beh.compile(&who, &rules.behaviors)?;
                    validate_unit_slot_refs(&who, &compiled, skill_slots)?;
                    machines.insert(
                        BehaviorOwnerKey::Structure {
                            slug: slug.clone(),
                            behavior_index: idx,
                        },
                        compiled,
                    );
                }
            }
        }

        let machine_ids = machines
            .keys()
            .map(BehaviorOwnerKey::canonical_id)
            .collect();
        Ok(CompiledBehaviorSet {
            machine_ids,
            machines,
        })
    }
}

fn compile_unit_behaviors(
    unit_slug: &str,
    unit: &crate::pack_rules::UnitSpec,
    templates: &BTreeMap<String, BehaviorTemplate>,
    machines: &mut BTreeMap<BehaviorOwnerKey, CompiledBehavior>,
) -> Result<(), String> {
    for (tech_slug, tech) in &unit.technologies {
        for (idx, effect) in tech.effects.iter().enumerate() {
            if let Effect::Behavior(beh) = effect {
                let who = format!("unit {unit_slug} technology {tech_slug} effect[{idx}]");
                let compiled = beh.compile(&who, templates)?;
                validate_unit_slot_refs(&who, &compiled, &unit.skill_slots)?;
                machines.insert(
                    BehaviorOwnerKey::Technology {
                        unit: unit_slug.to_owned(),
                        tech: tech_slug.clone(),
                        effect_index: idx,
                    },
                    compiled,
                );
            }
        }
    }
    for (variant_slug, variant) in &unit.variants {
        for (idx, effect) in variant.effects.iter().enumerate() {
            if let Effect::Behavior(beh) = effect {
                let who = format!("unit {unit_slug} variant {variant_slug} effect[{idx}]");
                let compiled = beh.compile(&who, templates)?;
                validate_unit_slot_refs(&who, &compiled, &unit.skill_slots)?;
                machines.insert(
                    BehaviorOwnerKey::Variant {
                        unit: unit_slug.to_owned(),
                        variant: variant_slug.clone(),
                        effect_index: idx,
                    },
                    compiled,
                );
            }
        }
    }
    Ok(())
}

fn compile_effect_list(
    templates: &BTreeMap<String, BehaviorTemplate>,
    effects: &[Effect],
    who_for: impl Fn(usize) -> String,
    key_for: impl Fn(usize) -> BehaviorOwnerKey,
    machines: &mut BTreeMap<BehaviorOwnerKey, CompiledBehavior>,
) -> Result<(), String> {
    for (idx, effect) in effects.iter().enumerate() {
        if let Effect::Behavior(beh) = effect {
            let compiled = beh.compile(&who_for(idx), templates)?;
            machines.insert(key_for(idx), compiled);
        }
    }
    Ok(())
}

fn validate_guard_slot_refs<V>(
    who: &str,
    guard: &CompiledGuard,
    slots: &BTreeMap<String, V>,
) -> Result<(), String> {
    match guard {
        CompiledGuard::All(guards) | CompiledGuard::Any(guards) => {
            for g in guards {
                validate_guard_slot_refs(who, g, slots)?;
            }
        }
        CompiledGuard::Not(g) => validate_guard_slot_refs(who, g, slots)?,
        CompiledGuard::SlotIs { slot }
        | CompiledGuard::SlotTargetInRange { slot }
        | CompiledGuard::SlotEnemiesInRadius { slot, .. }
            if !slots.contains_key(slot) =>
        {
            return Err(format!(
                "{who}: behavior guard references unknown skill slot {slot:?}"
            ));
        }
        _ => {}
    }
    Ok(())
}

fn validate_unit_slot_refs<V>(
    who: &str,
    behavior: &CompiledBehavior,
    slots: &BTreeMap<String, V>,
) -> Result<(), String> {
    for tr in &behavior.transitions {
        validate_guard_slot_refs(who, &tr.guard, slots)?;
        for act in &tr.actions {
            match act {
                CompiledBehaviorAction::TryPreempt { slot, .. }
                | CompiledBehaviorAction::ReleasePreemption { slot }
                | CompiledBehaviorAction::ResetSlot { slot }
                | CompiledBehaviorAction::SetMotionDriver { slot }
                | CompiledBehaviorAction::LockSlot { slot }
                | CompiledBehaviorAction::UnlockSlot { slot }
                | CompiledBehaviorAction::BeginSlotReload { slot }
                | CompiledBehaviorAction::FinishSlotReload { slot }
                    if !slots.contains_key(slot) =>
                {
                    return Err(format!(
                        "{who}: behavior action references unknown skill slot {slot:?}"
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Compiled declarative behavior registry produced from a [`BehaviorSet`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledBehaviorSet {
    machine_ids: Vec<String>,
    machines: BTreeMap<BehaviorOwnerKey, CompiledBehavior>,
}

impl CompiledBehaviorSet {
    /// Canonical identifiers of all compiled behavior machines in this pack.
    #[must_use]
    pub fn machine_ids(&self) -> &[String] {
        &self.machine_ids
    }

    /// Looks up a pre-compiled behavior machine by its owner key.
    #[must_use]
    pub fn get(&self, key: &BehaviorOwnerKey) -> Option<&CompiledBehavior> {
        self.machines.get(key)
    }

    /// Looks up the pre-compiled behavior machine for `(unit, tech, effect_index)`.
    #[must_use]
    pub fn technology_behavior(
        &self,
        unit: &str,
        tech: &str,
        effect_index: usize,
    ) -> Option<&CompiledBehavior> {
        self.machines.get(&BehaviorOwnerKey::Technology {
            unit: unit.to_owned(),
            tech: tech.to_owned(),
            effect_index,
        })
    }

    /// Looks up the pre-compiled behavior machine for `(equipment_slug, effect_index)`.
    #[must_use]
    pub fn equipment_behavior(&self, slug: &str, effect_index: usize) -> Option<&CompiledBehavior> {
        self.machines.get(&BehaviorOwnerKey::Equipment {
            slug: slug.to_owned(),
            effect_index,
        })
    }

    /// Looks up the pre-compiled behavior machine for `(unit, variant, effect_index)`.
    #[must_use]
    pub fn variant_behavior(
        &self,
        unit: &str,
        variant: &str,
        effect_index: usize,
    ) -> Option<&CompiledBehavior> {
        self.machines.get(&BehaviorOwnerKey::Variant {
            unit: unit.to_owned(),
            variant: variant.to_owned(),
            effect_index,
        })
    }

    /// Looks up the pre-compiled behavior machine for `(perk_slug, effect_index)`.
    #[must_use]
    pub fn perk_behavior(&self, slug: &str, effect_index: usize) -> Option<&CompiledBehavior> {
        self.machines.get(&BehaviorOwnerKey::Perk {
            slug: slug.to_owned(),
            effect_index,
        })
    }

    /// Iterates over all compiled `(owner, behavior)` entries in deterministic key order.
    pub fn iter(&self) -> impl Iterator<Item = (&BehaviorOwnerKey, &CompiledBehavior)> {
        self.machines.iter()
    }
}
