//! Mode static declaration schema, transactional draft, cross-table validation,
//! deterministic ID binding, and passive document reference table assembly.
//!
//! All standard 1v1 mode business configuration (economy, opening, scenarios,
//! opening structures, unit reinforcement cards, round pools, weights,
//! prevention rules, and unit cost overrides) is owned exclusively by
//! `mechcore-mode`, populated during Starlark `initialize(mode)` into a private
//! [`ModeDraft`], validated fail-closed once all declarations are collected,
//! and compiled into immutable runtime tables.

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::Position;
use mechcore_document::names::{ModeReferenceTable, Named, OfferCardRef};
use mechcore_modpack::skills::is_valid_skill_slug;
use mechcore_modpack::{CompiledRules, ModeResolvedIds, ModeSlugInventory};
use serde::{Deserialize, Serialize};

use crate::reinforcement::{OrdinaryCatalog, OrdinaryCatalogBuilder};

/// The income a round hands out, shared across versus maps in a game mode.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RoundSupply {
    pub first: i32,
    pub increase: i32,
    pub max: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EconomySpec {
    pub technology_repeat_step: i32,
    pub reinforce_decline: i32,
    pub round_supply: RoundSupply,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StarterSpec {
    pub units: Vec<String>,
    pub core_hp_delta: i32,
}

/// Shared default values inherited by [`ScenarioSpec`] entries that omit them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScenarioDefaultsSpec {
    pub slots: Option<[String; 2]>,
    pub structure_groups: Vec<String>,
    pub centers: Option<[Position; 2]>,
    pub core_hp: Vec<i32>,
    pub max_round: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScenarioSpec {
    pub map: String,
    pub slots: Option<[String; 2]>,
    pub structure_groups: Option<Vec<String>>,
    pub centers: Option<[Position; 2]>,
    pub core_hp: Option<Vec<i32>>,
    pub max_round: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpeningStructureSpec {
    pub structure: String,
    pub position: Position,
}

/// Explicit mode whitelist entry for an opening specialist perk.
///
/// Leaving `core_hp_delta` omitted inherits the perk entity's default
/// `core_hp_delta`; setting it overrides the mode's opening core HP delta.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpeningSpecialistSpec {
    pub core_hp_delta: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpeningSpec {
    pub default_scenario: String,
    pub starters: BTreeMap<String, StarterSpec>,
    pub specialists: BTreeMap<String, OpeningSpecialistSpec>,
    pub scenario_defaults: ScenarioDefaultsSpec,
    pub scenarios: BTreeMap<String, ScenarioSpec>,
    pub opening_structures: BTreeMap<String, Vec<OpeningStructureSpec>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitCardSpec {
    pub slug: String,
    pub unit: String,
    pub squads: i32,
    pub level: i32,
    pub from_round: i32,
    pub supply: i32,
    pub retired: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnitPoolSpec {
    pub rounds: Vec<i32>,
    /// Optional per-pool decline supply overrides aligned with `rounds`;
    /// when empty, looked up from `ReinforcementSpec::unit_decline_supply`.
    pub decline_supply: Vec<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitCostSpec {
    pub supply: i32,
    pub unlock: i32,
    pub upgrade: i32,
    pub tech_step: i32,
    pub tech_cap: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReinforcementSpec {
    pub ordinary_count: usize,
    pub unit_count: usize,
    pub unit_cards: Vec<UnitCardSpec>,
    pub unit_decline_supply: BTreeMap<i32, i32>,
    pub pools: BTreeMap<String, UnitPoolSpec>,
    pub weights: BTreeMap<i32, [i32; 4]>,
    pub prevented: BTreeMap<String, Vec<String>>,
    pub unit_cost_overrides: BTreeMap<String, UnitCostSpec>,
}

/// Complete validated static declaration produced by a mode's `initialize(mode)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeConfig {
    pub economy: EconomySpec,
    pub opening: OpeningSpec,
    pub reinforcements: ReinforcementSpec,
}

/// Transactional staging buffer mutated by Starlark `initialize(mode)`.
///
/// Order-independent collections (`BTreeMap`) ensure reordering Starlark
/// registration calls never alters resolved IDs, opening order, or draws.
#[derive(Debug, Clone)]
pub(crate) struct ModeDraft {
    pub(crate) catalog: OrdinaryCatalogBuilder,
    technology_repeat_step: Option<i32>,
    reinforce_decline: Option<i32>,
    round_supply: Option<RoundSupply>,
    default_scenario: Option<String>,
    scenario_defaults: Option<ScenarioDefaultsSpec>,
    starters: BTreeMap<String, StarterSpec>,
    specialists: BTreeMap<String, OpeningSpecialistSpec>,
    scenarios: BTreeMap<String, ScenarioSpec>,
    opening_structures: BTreeMap<String, Vec<OpeningStructureSpec>>,
    counts: Option<(usize, usize)>,
    unit_cards: BTreeMap<String, UnitCardSpec>,
    unit_decline_supply: BTreeMap<i32, i32>,
    pools: BTreeMap<String, UnitPoolSpec>,
    weights: BTreeMap<i32, [i32; 4]>,
    prevented: BTreeMap<String, Vec<String>>,
    unit_cost_overrides: BTreeMap<String, UnitCostSpec>,
}

impl ModeDraft {
    pub(crate) fn new(catalog: OrdinaryCatalogBuilder) -> Self {
        Self {
            catalog,
            technology_repeat_step: None,
            reinforce_decline: None,
            round_supply: None,
            default_scenario: None,
            scenario_defaults: None,
            starters: BTreeMap::new(),
            specialists: BTreeMap::new(),
            scenarios: BTreeMap::new(),
            opening_structures: BTreeMap::new(),
            counts: None,
            unit_cards: BTreeMap::new(),
            unit_decline_supply: BTreeMap::new(),
            pools: BTreeMap::new(),
            weights: BTreeMap::new(),
            prevented: BTreeMap::new(),
            unit_cost_overrides: BTreeMap::new(),
        }
    }

    pub(crate) fn set_technology_repeat_step(&mut self, step: i32) -> Result<(), String> {
        if self.technology_repeat_step.is_some() {
            return Err("economy.technology_repeat_step was already set".to_owned());
        }
        if step < 0 {
            return Err(format!(
                "economy.technology_repeat_step must be >= 0 (got {step})"
            ));
        }
        self.technology_repeat_step = Some(step);
        Ok(())
    }

    pub(crate) fn set_reinforce_decline(&mut self, supply: i32) -> Result<(), String> {
        if self.reinforce_decline.is_some() {
            return Err("economy.reinforce_decline was already set".to_owned());
        }
        if supply < 0 {
            return Err(format!(
                "economy.reinforce_decline must be >= 0 (got {supply})"
            ));
        }
        self.reinforce_decline = Some(supply);
        Ok(())
    }

    pub(crate) fn set_round_supply(
        &mut self,
        first: i32,
        increase: i32,
        max: i32,
    ) -> Result<(), String> {
        if self.round_supply.is_some() {
            return Err("economy.round_supply was already set".to_owned());
        }
        if first < 0 || increase < 0 || max < 0 {
            return Err(format!(
                "economy.round_supply values must be >= 0 (got first={first}, increase={increase}, max={max})"
            ));
        }
        self.round_supply = Some(RoundSupply {
            first,
            increase,
            max,
        });
        Ok(())
    }

    pub(crate) fn set_default_scenario(&mut self, scenario: String) -> Result<(), String> {
        if self.default_scenario.is_some() {
            return Err("opening.default_scenario was already set".to_owned());
        }
        if !is_valid_skill_slug(&scenario) {
            return Err(format!("invalid default_scenario slug {scenario:?}"));
        }
        self.default_scenario = Some(scenario);
        Ok(())
    }

    pub(crate) fn set_scenario_defaults(
        &mut self,
        defaults: ScenarioDefaultsSpec,
    ) -> Result<(), String> {
        if self.scenario_defaults.is_some() {
            return Err("opening.scenario_defaults was already set".to_owned());
        }
        self.scenario_defaults = Some(defaults);
        Ok(())
    }

    pub(crate) fn add_scenario(&mut self, slug: String, spec: ScenarioSpec) -> Result<(), String> {
        if !is_valid_skill_slug(&slug) {
            return Err(format!("invalid scenario slug {slug:?}"));
        }
        if self.scenarios.contains_key(&slug) {
            return Err(format!("duplicate scenario {slug:?}"));
        }
        self.scenarios.insert(slug, spec);
        Ok(())
    }

    pub(crate) fn add_structure_group(
        &mut self,
        slug: String,
        entries: Vec<OpeningStructureSpec>,
    ) -> Result<(), String> {
        if !is_valid_skill_slug(&slug) {
            return Err(format!("invalid opening_structures slug {slug:?}"));
        }
        if self.opening_structures.contains_key(&slug) {
            return Err(format!("duplicate opening_structures group {slug:?}"));
        }
        self.opening_structures.insert(slug, entries);
        Ok(())
    }

    pub(crate) fn add_starter(&mut self, slug: String, spec: StarterSpec) -> Result<(), String> {
        if slug.trim().is_empty() {
            return Err("starter slug must not be empty".to_owned());
        }
        if matches!(slug.as_str(), "true" | "false" | "null") {
            return Err(format!("starter slug {slug:?} is a reserved literal"));
        }
        if self.starters.contains_key(&slug) {
            return Err(format!("duplicate starter {slug:?}"));
        }
        self.starters.insert(slug, spec);
        Ok(())
    }

    pub(crate) fn add_specialist(
        &mut self,
        perk: String,
        spec: OpeningSpecialistSpec,
    ) -> Result<(), String> {
        if perk.trim().is_empty() {
            return Err("opening specialist perk slug must not be empty".to_owned());
        }
        if self.specialists.contains_key(&perk) {
            return Err(format!("duplicate opening specialist {perk:?}"));
        }
        self.specialists.insert(perk, spec);
        Ok(())
    }

    pub(crate) fn set_counts(&mut self, ordinary: i32, unit: i32) -> Result<(), String> {
        if self.counts.is_some() {
            return Err("reinforcements counts were already set".to_owned());
        }
        let ordinary = usize::try_from(ordinary)
            .map_err(|_| format!("reinforcements ordinary_count must be >= 0 (got {ordinary})"))?;
        let unit = usize::try_from(unit)
            .map_err(|_| format!("reinforcements unit_count must be >= 0 (got {unit})"))?;
        self.counts = Some((ordinary, unit));
        Ok(())
    }

    pub(crate) fn add_unit_card(&mut self, spec: UnitCardSpec) -> Result<(), String> {
        if spec.slug.trim().is_empty() {
            return Err("unit card slug must not be empty".to_owned());
        }
        if self.unit_cards.contains_key(&spec.slug) {
            return Err(format!("duplicate unit card slug {:?}", spec.slug));
        }
        if spec.supply < 0 {
            return Err(format!(
                "unit_card {:?} supply must be >= 0 (got {})",
                spec.slug, spec.supply
            ));
        }
        self.unit_cards.insert(spec.slug.clone(), spec);
        Ok(())
    }

    pub(crate) fn set_unit_decline_supply(
        &mut self,
        round: i32,
        supply: i32,
    ) -> Result<(), String> {
        if self.unit_decline_supply.contains_key(&round) {
            return Err(format!("duplicate unit_decline_supply for round {round}"));
        }
        if supply < 0 {
            return Err(format!(
                "unit_decline_supply for round {round} must be >= 0 (got {supply})"
            ));
        }
        self.unit_decline_supply.insert(round, supply);
        Ok(())
    }

    pub(crate) fn add_unit_pool(&mut self, slug: String, spec: UnitPoolSpec) -> Result<(), String> {
        if !is_valid_skill_slug(&slug) {
            return Err(format!("invalid reinforcement pool slug {slug:?}"));
        }
        if self.pools.contains_key(&slug) {
            return Err(format!("duplicate unit pool {slug:?}"));
        }
        self.pools.insert(slug, spec);
        Ok(())
    }

    pub(crate) fn set_weights(&mut self, round: i32, weights: [i32; 4]) -> Result<(), String> {
        if self.weights.contains_key(&round) {
            return Err(format!("duplicate reinforcement weights for round {round}"));
        }
        if weights.iter().any(|&w| w < 0) {
            return Err(format!(
                "reinforcement weights for round {round} must be non-negative (got {weights:?})"
            ));
        }
        self.weights.insert(round, weights);
        Ok(())
    }

    pub(crate) fn add_prevented(&mut self, card: String, units: Vec<String>) -> Result<(), String> {
        if self.prevented.contains_key(&card) {
            return Err(format!("duplicate prevented rule for {card:?}"));
        }
        self.prevented.insert(card, units);
        Ok(())
    }

    pub(crate) fn override_unit_cost(
        &mut self,
        unit: String,
        spec: UnitCostSpec,
    ) -> Result<(), String> {
        if self.unit_cost_overrides.contains_key(&unit) {
            return Err(format!("duplicate unit_cost_override for {unit:?}"));
        }
        self.unit_cost_overrides.insert(unit, spec);
        Ok(())
    }

    /// Finalizes all collected declarations, validates cross-table references,
    /// freezes the ordinary catalog, enforces disjointness with opening
    /// specialists, and resolves deterministic mode IDs.
    #[allow(clippy::too_many_lines)]
    pub(crate) fn compile(
        self,
        rules: &CompiledRules,
    ) -> Result<(ModeConfig, ModeResolvedIds, OrdinaryCatalog), String> {
        let technology_repeat_step = self
            .technology_repeat_step
            .ok_or("missing required economy.technology_repeat_step")?;
        let reinforce_decline = self
            .reinforce_decline
            .ok_or("missing required economy.reinforce_decline")?;
        let round_supply = self
            .round_supply
            .ok_or("missing required economy.round_supply")?;
        let default_scenario = self
            .default_scenario
            .ok_or("missing required opening.default_scenario")?;
        let (ordinary_count, unit_count) = self
            .counts
            .ok_or("missing required reinforcements counts (ordinary, unit)")?;
        let scenario_defaults = self.scenario_defaults.unwrap_or_default();

        let pack_rules = &rules.rules;

        if !self.scenarios.contains_key(&default_scenario) {
            return Err(format!(
                "default_scenario {default_scenario:?} does not exist in scenarios"
            ));
        }

        for (starter_slug, starter) in &self.starters {
            for unit in &starter.units {
                if !pack_rules.units.contains_key(unit) {
                    return Err(format!(
                        "starter {starter_slug:?} references unknown unit {unit:?}"
                    ));
                }
            }
        }

        for spec_slug in self.specialists.keys() {
            let Some(perk) = pack_rules.perks.get(spec_slug) else {
                return Err(format!(
                    "opening.specialists references unknown perk {spec_slug:?}"
                ));
            };
            if !perk.is_opening() {
                return Err(format!(
                    "opening.specialists entry {spec_slug:?} must be an opening perk with `core_hp_delta`"
                ));
            }
        }

        for (group_slug, entries) in &self.opening_structures {
            for entry in entries {
                if !pack_rules.structures.contains_key(&entry.structure) {
                    return Err(format!(
                        "opening_structures.{group_slug} references unknown structure {:?}",
                        entry.structure
                    ));
                }
                if !rules.ids.fortifications.contains_key(&entry.structure) {
                    return Err(format!(
                        "opening_structures.{group_slug} references non-fortification structure {:?}",
                        entry.structure
                    ));
                }
            }
        }

        for (sc_slug, sc) in &self.scenarios {
            let Some(map) = pack_rules.maps.get(&sc.map) else {
                return Err(format!(
                    "scenario {sc_slug:?} references unknown map {:?}",
                    sc.map
                ));
            };
            if let Some([s0, s1]) = sc.slots.as_ref().or(scenario_defaults.slots.as_ref()) {
                if s0 == s1 {
                    return Err(format!("scenario {sc_slug:?} binds duplicate slot {s0:?}"));
                }
                for slot in [s0, s1] {
                    if !map.slots.contains_key(slot) {
                        return Err(format!(
                            "scenario {sc_slug:?} binds unknown slot {slot:?} on map {:?}",
                            sc.map
                        ));
                    }
                }
            }
            let structure_groups = sc
                .structure_groups
                .as_deref()
                .unwrap_or(scenario_defaults.structure_groups.as_slice());
            for group in structure_groups {
                if !self.opening_structures.contains_key(group) {
                    return Err(format!(
                        "scenario {sc_slug:?} references unknown structure group {group:?}"
                    ));
                }
            }
            if sc.centers.or(scenario_defaults.centers).is_none() {
                return Err(format!(
                    "scenario {sc_slug:?} is missing `centers` (and no scenario_defaults.centers)"
                ));
            }
            let core_hp = sc
                .core_hp
                .as_deref()
                .unwrap_or(scenario_defaults.core_hp.as_slice());
            if core_hp.is_empty() {
                return Err(format!(
                    "scenario {sc_slug:?} is missing `core_hp` (and no scenario_defaults.core_hp)"
                ));
            }
            if sc.max_round.or(scenario_defaults.max_round).is_none() {
                return Err(format!(
                    "scenario {sc_slug:?} is missing `max_round` (and no scenario_defaults.max_round)"
                ));
            }
        }

        let unit_cards: Vec<UnitCardSpec> = self.unit_cards.into_values().collect();
        for unit_card in &unit_cards {
            let Some(spec) = pack_rules.units.get(&unit_card.unit) else {
                return Err(format!(
                    "unit_card {:?} references unknown unit {:?}",
                    unit_card.slug, unit_card.unit
                ));
            };
            if !spec.deployable {
                return Err(format!(
                    "unit_card {:?} references non-deployable unit {:?}",
                    unit_card.slug, unit_card.unit
                ));
            }
            if unit_card.squads <= 0 {
                return Err(format!(
                    "unit_card {:?} squads must be >= 1 (got {})",
                    unit_card.slug, unit_card.squads
                ));
            }
            if unit_card.level < 1
                || u32::try_from(unit_card.level)
                    .ok()
                    .is_none_or(|lvl| lvl > spec.max_level)
            {
                return Err(format!(
                    "unit_card {:?} level {} for unit {:?} is out of 1..={} range",
                    unit_card.slug, unit_card.level, unit_card.unit, spec.max_level
                ));
            }
        }

        for (spec_slug, unit_slugs) in &self.prevented {
            if !pack_rules.perks.contains_key(spec_slug)
                && pack_rules.variant_by_ref(spec_slug).is_none()
            {
                return Err(format!(
                    "reinforcements.prevented references unknown perk or variant {spec_slug:?}"
                ));
            }
            for unit in unit_slugs {
                if !pack_rules.units.contains_key(unit) {
                    return Err(format!(
                        "reinforcements.prevented[{spec_slug:?}] references unknown unit {unit:?}"
                    ));
                }
            }
        }

        for unit_slug in self.unit_cost_overrides.keys() {
            if !pack_rules.units.contains_key(unit_slug) {
                return Err(format!(
                    "reinforcements.unit_cost_overrides references unknown unit {unit_slug:?}"
                ));
            }
        }

        for (pool_slug, pool) in &self.pools {
            if !pool.decline_supply.is_empty() && pool.decline_supply.len() != pool.rounds.len() {
                return Err(format!(
                    "pool {pool_slug:?}: decline_supply length must match rounds length"
                ));
            }
            if pool.decline_supply.is_empty() {
                for round in &pool.rounds {
                    if !self.unit_decline_supply.contains_key(round) {
                        return Err(format!(
                            "pool {pool_slug:?}: missing unit_decline_supply entry for round {round}"
                        ));
                    }
                }
            }
        }

        let ordinary_catalog = self.catalog.freeze()?;
        for spec_slug in self.specialists.keys() {
            if ordinary_catalog.contains(spec_slug)
                || rules
                    .ids
                    .perk_id(spec_slug)
                    .is_some_and(|id| ordinary_catalog.contains_id(id))
            {
                return Err(format!(
                    "opening specialist {spec_slug:?} cannot overlap with the ordinary reinforcement catalog"
                ));
            }
        }

        let inventory = ModeSlugInventory {
            starters: self.starters.keys().cloned().collect::<BTreeSet<_>>(),
            scenarios: self.scenarios.keys().cloned().collect::<BTreeSet<_>>(),
            structure_groups: self
                .opening_structures
                .keys()
                .cloned()
                .collect::<BTreeSet<_>>(),
            unit_round_pools: self.pools.keys().cloned().collect::<BTreeSet<_>>(),
            unit_cards: unit_cards
                .iter()
                .map(|card| card.slug.clone())
                .collect::<BTreeSet<_>>(),
        };
        let mode_ids = rules.resolve_mode_ids(&inventory)?;

        let config = ModeConfig {
            economy: EconomySpec {
                technology_repeat_step,
                reinforce_decline,
                round_supply,
            },
            opening: OpeningSpec {
                default_scenario,
                starters: self.starters,
                specialists: self.specialists,
                scenario_defaults,
                scenarios: self.scenarios,
                opening_structures: self.opening_structures,
            },
            reinforcements: ReinforcementSpec {
                ordinary_count,
                unit_count,
                unit_cards,
                unit_decline_supply: self.unit_decline_supply,
                pools: self.pools,
                weights: self.weights,
                prevented: self.prevented,
                unit_cost_overrides: self.unit_cost_overrides,
            },
        };

        Ok((config, mode_ids, ordinary_catalog))
    }
}

/// Builds the passive [`ModeReferenceTable`] passed to `mechcore-document`
/// codecs from static [`CompiledRules`], compiled [`ModeConfig`], deterministic
/// [`ModeResolvedIds`], and frozen [`OrdinaryCatalog`].
pub(crate) fn build_mode_reference_table(
    static_rules: &CompiledRules,
    config: &ModeConfig,
    mode_ids: &ModeResolvedIds,
    ordinary_catalog: &OrdinaryCatalog,
) -> Result<ModeReferenceTable, String> {
    let mut table = ModeReferenceTable::from_static_rules(static_rules)?;

    // Register active unit cards first so active entries always take precedence.
    for retired_pass in [false, true] {
        for card in config
            .reinforcements
            .unit_cards
            .iter()
            .filter(|card| card.retired == retired_pass)
        {
            let &card_id = mode_ids
                .unit_cards
                .get(&card.slug)
                .ok_or_else(|| format!("missing resolved id for unit card {:?}", card.slug))?;
            if static_rules.unit_id_from_type(&card.unit).is_none() {
                return Err(format!(
                    "unit card {} holds non-deployable unit {:?}",
                    card_id, card.unit
                ));
            }
            let name = format!("{}_{}x_lv{}", card.unit, card.squads, card.level);
            if retired_pass {
                table
                    .unit_card_ids
                    .entry((name.clone(), card.from_round))
                    .or_insert(card_id);
            } else if table
                .unit_card_ids
                .insert((name.clone(), card.from_round), card_id)
                .is_some()
            {
                return Err(format!(
                    "two unit cards are {name} in round {}",
                    card.from_round
                ));
            }
            table.unit_cards.insert(card_id, name);
            table.offer_cards.insert(
                card_id,
                OfferCardRef::Unit {
                    unit: card.unit.clone(),
                    level: card.level,
                    squads: card.squads,
                    cost: card.supply,
                },
            );
        }
    }

    let mut teams = Named::default();
    let mut team_core_deltas = BTreeMap::new();
    for (name, starter) in &config.opening.starters {
        let &id = mode_ids
            .starters
            .get(name)
            .ok_or_else(|| format!("missing resolved id for starter {name:?}"))?;
        teams.insert(id, name.clone());
        team_core_deltas.insert(id, starter.core_hp_delta);
    }

    let mut specialist_core_deltas = BTreeMap::new();
    for (slug, entry) in &config.opening.specialists {
        let perk = static_rules
            .rules
            .perks
            .get(slug)
            .ok_or_else(|| format!("opening.specialists references unknown perk {slug:?}"))?;
        let &id = static_rules
            .ids
            .perks
            .get(slug)
            .ok_or_else(|| format!("missing resolved id for perk {slug:?}"))?;
        let delta = entry
            .core_hp_delta
            .or(perk.core_hp_delta)
            .ok_or_else(|| format!("opening specialist {slug:?} has no core_hp_delta"))?;
        specialist_core_deltas.insert(id, delta);
    }

    table.teams = teams;
    table.team_core_deltas = team_core_deltas;
    table.specialist_core_deltas = specialist_core_deltas;
    table.apply_ordinary_card_costs(
        ordinary_catalog
            .cards()
            .map(|entry| (entry.native_id, entry.supply)),
    );
    Ok(table)
}
