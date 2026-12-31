//! Layout compilation and fail-closed validation for the active simulator stage.
//!
//! Translates a validated [`mechcore_document::Layout`] into a [`CompiledLayout`]
//! containing world-space unit placements, tower strengthen levels, and
//! pre-battle stat overlay corrections. Every layout feature outside the
//! active stage fails closed with a structured refusal before combat begins.

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::{NativeFormation, SidePlan};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, ExperienceRate, Index, Stats},
    modifier::{
        BoundBehavior, BoundBuffDeathSummon, BoundBuffImmunity, BoundBuffTrigger,
        BoundCarriedShield, BoundDamageRule, BoundDeathSummon, BoundPersonalShield,
        BoundProductionLine, BoundRebirth, BoundSquadLink, BoundUnitInterceptor,
        CompiledSquadLinkMode, ProductionArrival, UnitLoadoutDraft, UnitRuntimeTraits,
    },
    rules::{AttackPath, CompiledSlotKind, UnitConfig, UnitConfigs},
};

mod contraptions;
mod structures;
mod tactics;
pub(crate) use contraptions::{
    CompiledContraption, CompiledContraptionBuff, CompiledInterceptorContraption,
    CompiledMissileContraption, CompiledShieldContraption, ContraptionConfigs,
};
pub(crate) use structures::{StructureBlock, StructureConfigs};
pub(crate) use tactics::{
    CompiledBattleSkill, CompiledPowerEffect, CompiledPowerShape, CompiledStandingOil,
    CompiledStandingShield, PowerConfigs,
};

#[derive(Debug, Clone)]
pub(crate) struct Placement {
    pub(crate) team: u32,
    pub(crate) unit_id: u64,
    pub(crate) formation_id: u64,
    /// Side-local formation index seeding the formation's RNG stream: the
    /// layout's explicit `index` (preserving gaps from sold formations), or
    /// declaration order when omitted.
    pub(crate) formation_index: i32,
    pub(crate) type_name: String,
    pub(crate) world_x: i64,
    pub(crate) world_z: i64,
    /// Recorded prior-round pose `(world_x, world_z, rotation, rotated)` when
    /// `recordPosition` or `recordRotated` is set; used for round-opening
    /// turret facing.
    pub(crate) record_origin: Option<(i64, i64, i64, bool)>,
    pub(crate) rotation: i64,
    pub(crate) rotated: bool,
    /// Whether this formation starts in delayed flank/ambush deployment travel.
    pub(crate) travelling: bool,
    /// Formation level (1 to 9), scaling base life and damage linearly.
    pub(crate) level: i64,
    /// Starting experience points within the current level (0 if omitted).
    pub(crate) exp: i64,
    /// Formation-level experience multiplier rate.
    pub(crate) experience_rate: ExperienceRate,
    /// Unit-level experience multiplier rate contributed by unit technologies.
    pub(crate) unit_experience_rate: ExperienceRate,
    /// Pre-battle stat overlay corrections written at deployment.
    pub(crate) corrections: Vec<(Channel, Entry)>,
}

/// Complete precompiled loadout for a unit joining combat mid-battle
/// (produced by a production line, summoned by a support power, or split on death).
#[derive(Debug, Clone)]
pub(crate) struct CompiledUnitLoadout {
    pub(crate) rules: UnitConfig,
    pub(crate) level: i64,
    pub(crate) corrections: Vec<(Channel, Entry)>,
    pub(crate) traits: UnitRuntimeTraits,
    pub(crate) damage_rules: Vec<BoundDamageRule>,
    pub(crate) squad_links: Vec<BoundSquadLink>,
    pub(crate) unit_interceptors: Vec<BoundUnitInterceptor>,
    pub(crate) behaviors: Vec<BoundBehavior>,
    pub(crate) domain_corrections: Vec<(crate::rules::UnitDomain, Channel, Entry)>,
    pub(crate) personal_shields: Vec<BoundPersonalShield>,
    pub(crate) carried_shields: Vec<BoundCarriedShield>,
    pub(crate) buff_triggers: Vec<BoundBuffTrigger>,
    pub(crate) buff_immunities: Vec<BoundBuffImmunity>,
    pub(crate) extra_skills: Vec<crate::rules::ExtraSkillConfig>,
    pub(crate) emp_tech_sources: Vec<crate::modifier::EmpTechSource>,
    pub(crate) productions: Vec<CompiledProduction>,
    pub(crate) death_summon: Option<BoundDeathSummon>,
    pub(crate) rebirth: Option<BoundRebirth>,
}

/// One resolved unit production line together with the compiled loadout of
/// each child unit it spawns.
#[derive(Debug, Clone)]
pub(crate) struct CompiledProduction {
    pub(crate) line: BoundProductionLine,
    pub(crate) child: Box<CompiledUnitLoadout>,
}

/// Per-side resolved production profiles keyed by
/// `(team, source_id, declaration_index, level)` so team-converted producers
/// resolve child loadouts on their current team without sibling-effect collisions.
pub(crate) type ProductionProfiles =
    BTreeMap<(u32, i32, u16, i64), std::result::Result<CompiledProduction, String>>;

/// Maximum recursive nesting depth for units producing units that produce units.
const MAKES_IN_TURN: usize = 4;

/// One domain-conditional specialist correction `(required_domain, channel, entry)`.
pub(crate) type DomainCorrection = (crate::rules::UnitDomain, Channel, Entry);
/// Per-formation domain-conditional specialist corrections keyed by `(team, formation_index)`.
pub(crate) type FormationDomainCorrections = BTreeMap<(u32, i32), Vec<DomainCorrection>>;

#[derive(Debug, Clone)]
pub(crate) struct CompiledLayout {
    pub(crate) round: u32,
    pub(crate) placements: Vec<Placement>,
    /// Sparse per-placement runtime combat traits keyed by `placements` index,
    /// populated into simulation side tables at battle start (zero `Actor` bloat).
    pub(crate) placement_traits: BTreeMap<usize, UnitRuntimeTraits>,
    /// Deployed fortification structure blocks across both sides.
    pub(crate) structures: Vec<StructureBlock>,
    /// Deployed sentry missile contraptions across both sides, in layout order.
    pub(crate) missiles: Vec<CompiledMissileContraption>,
    /// Deployed missile interceptor contraptions across both sides, in layout order.
    pub(crate) interceptors: Vec<CompiledInterceptorContraption>,
    /// Deployed battlefield shield contraptions across both sides.
    pub(crate) shield_contraptions: Vec<CompiledShieldContraption>,
    /// Prior-round standing battlefield power shields across both sides.
    pub(crate) standing_shields: Vec<CompiledStandingShield>,
    /// Prior-round standing battlefield oil fields across both sides.
    pub(crate) standing_oil: Vec<CompiledStandingOil>,
    /// Released battlefield tactics (`battle_skills`) across both sides, blue then red.
    pub(crate) battle_skills: Vec<CompiledBattleSkill>,
    /// `(team, formation_index)` pairs of formations persisting from earlier rounds.
    pub(crate) legacy: BTreeSet<(u32, i32)>,
    /// `(team, formation_index)` pairs of officer-delivered formations.
    pub(crate) delivered: BTreeSet<(u32, i32)>,
    /// Per-side flank travel-time rate modifiers (Q32.32) contributed by
    /// specialists, omitting sides with zero adjustment.
    pub(crate) travel_time_rates: BTreeMap<u32, i64>,
    /// Non-zero map tower strengthen levels keyed by unique structure instance ID.
    pub(crate) structure_levels: BTreeMap<String, u8>,
    /// Physical map slug for this round.
    pub(crate) map: String,
    /// Map slot slug -> combat team ID (`0 = blue`, `1 = red`).
    pub(crate) slot_teams: BTreeMap<String, u32>,
    /// Per-formation bound reactive damage-pipeline rules keyed by
    /// `(team, formation_index)` (populated only for formations with rules).
    pub(crate) damage_rules: BTreeMap<(u32, i32), Vec<BoundDamageRule>>,
    /// Per-formation bound proximity squad-link rules keyed by
    /// `(team, formation_index)` (populated only for formations with links).
    pub(crate) squad_links: BTreeMap<(u32, i32), Vec<BoundSquadLink>>,
    /// Per-formation bound unit anti-missile interception capabilities keyed by
    /// `(team, formation_index)` (populated only for formations with interceptors).
    pub(crate) unit_interceptors: BTreeMap<(u32, i32), Vec<BoundUnitInterceptor>>,
    /// Per-formation bound L3 combat behavior machines keyed by
    /// `(team, formation_index)` (populated only for formations with behaviors).
    pub(crate) behaviors: BTreeMap<(u32, i32), Vec<BoundBehavior>>,
    /// Per-formation domain-conditional specialist corrections keyed by
    /// `(team, formation_index)` for units with domain-transition behaviors.
    pub(crate) domain_corrections: FormationDomainCorrections,
    /// Per-formation bound personal shields keyed by `(team, formation_index)`.
    pub(crate) personal_shields: BTreeMap<(u32, i32), Vec<BoundPersonalShield>>,
    /// Per-formation bound carried dome barriers keyed by `(team, formation_index)`.
    pub(crate) carried_shields: BTreeMap<(u32, i32), Vec<BoundCarriedShield>>,
    /// Per-formation bound declarative buff triggers keyed by `(team, formation_index)`.
    pub(crate) buff_triggers: BTreeMap<(u32, i32), Vec<BoundBuffTrigger>>,
    /// Per-formation bound buff/control immunities keyed by `(team, formation_index)`.
    pub(crate) buff_immunities: BTreeMap<(u32, i32), Vec<BoundBuffImmunity>>,
    /// Per-formation unlocked independent extra skill slots keyed by `(team, formation_index)`,
    /// sorted ascending by `(order, slot_id)`.
    pub(crate) extra_skills: BTreeMap<(u32, i32), Vec<crate::rules::ExtraSkillConfig>>,
    /// Per-formation non-`emp_immune` unit technology stat/targeting overlay
    /// sources in ascending technology ID order for per-source EMP refresh.
    pub(crate) emp_tech_sources: BTreeMap<(u32, i32), Vec<crate::modifier::EmpTechSource>>,
    /// Per-formation persistent unit-owned production lines (periodic techs,
    /// equipment production lines, and `gate_production` extra skills).
    pub(crate) productions: BTreeMap<(u32, i32), Vec<CompiledProduction>>,
    /// Per-formation movement-event-triggered production lines (e.g. surfacing
    /// replication bound to `emerge_start`).
    pub(crate) event_productions:
        BTreeMap<(u32, i32), Vec<(crate::rules::MovementEventId, CompiledProduction)>>,
    /// Per-formation technology-driven on-death split/summon descriptor.
    pub(crate) death_summons_on_death: BTreeMap<(u32, i32), BoundDeathSummon>,
    /// Per-formation delayed rebirth descriptor.
    pub(crate) rebirths: BTreeMap<(u32, i32), BoundRebirth>,
    /// Precompiled level-1 loadouts for support battlefield tactics keyed by `(team, unit_type_id)`.
    pub(crate) support_power_loadouts: BTreeMap<(u32, u32), CompiledUnitLoadout>,
    /// Precompiled death-summon loadouts keyed by `(team, unit_type_id, level)`
    /// across own and control-reachable opposing parents.
    pub(crate) death_summon_templates: BTreeMap<(u32, u32, i64), CompiledUnitLoadout>,
    /// Deferred refusal messages for opposing-side death-summon loadouts only
    /// reachable via control-beam conversion.
    pub(crate) taken_summon_refusals: BTreeMap<u32, String>,
    /// Per-side production profiles for team-converted producers.
    pub(crate) production_profiles: ProductionProfiles,
}

#[cfg(test)]
impl CompiledLayout {
    /// A layout of units and nothing else on a specific physical map, for focused kernel tests.
    #[cfg(any(feature = "parallel", feature = "mechabellum-tests"))]
    pub(crate) fn of_units_on(round: u32, map: &str, placements: Vec<Placement>) -> Self {
        Self {
            round,
            placements,
            placement_traits: BTreeMap::new(),
            structures: Vec::new(),
            missiles: Vec::new(),
            interceptors: Vec::new(),
            shield_contraptions: Vec::new(),
            standing_shields: Vec::new(),
            standing_oil: Vec::new(),
            battle_skills: Vec::new(),
            legacy: BTreeSet::new(),
            delivered: BTreeSet::new(),
            travel_time_rates: BTreeMap::new(),
            structure_levels: BTreeMap::new(),
            map: map.to_owned(),
            slot_teams: BTreeMap::new(),
            damage_rules: BTreeMap::new(),
            squad_links: BTreeMap::new(),
            unit_interceptors: BTreeMap::new(),
            behaviors: BTreeMap::new(),
            domain_corrections: BTreeMap::new(),
            personal_shields: BTreeMap::new(),
            carried_shields: BTreeMap::new(),
            buff_triggers: BTreeMap::new(),
            buff_immunities: BTreeMap::new(),
            extra_skills: BTreeMap::new(),
            emp_tech_sources: BTreeMap::new(),
            productions: BTreeMap::new(),
            event_productions: BTreeMap::new(),
            death_summons_on_death: BTreeMap::new(),
            rebirths: BTreeMap::new(),
            support_power_loadouts: BTreeMap::new(),
            death_summon_templates: BTreeMap::new(),
            taken_summon_refusals: BTreeMap::new(),
            production_profiles: BTreeMap::new(),
        }
    }

    /// A layout of units and nothing else, for focused kernel tests.
    #[cfg(feature = "mechabellum-tests")]
    pub(crate) fn of_units(round: u32, placements: Vec<Placement>) -> Self {
        Self::of_units_on(
            round,
            crate::SimulationCatalog::test_mechabellum()
                .rules
                .default_physical_map(),
            placements,
        )
    }
}

/// Validates the original layout before normalization strips defaults,
/// normalizes the compiled plan's unordered collections once, and returns
/// the canonical normal-form layout for the recording without compiling twice.
pub(crate) fn prepare(
    parsed: mechcore_document::Layout,
    catalog: &crate::SimulationCatalog,
) -> Result<(Option<i32>, CompiledLayout, mechcore_document::Layout)> {
    if parsed.game_build != catalog.build() {
        return Err(Error::new(format!(
            "layout is written against game build {}, and simulation catalog is {}",
            parsed.game_build,
            catalog.build()
        )));
    }
    let mut plan = mechcore_document::compile_layout_with(&catalog.rules, parsed.clone())
        .map_err(Error::new)?;
    for side in [&mut plan.blue, &mut plan.red] {
        side.techs.variants.sort_unstable();
        side.techs.units.sort_unstable();
        side.energy_tower_skills.sort_unstable();
    }
    let (seed, layout) = compile_plan_with_units(&plan, &catalog.config.units, catalog)?;
    Ok((seed, layout, parsed.normalized()))
}

pub(crate) fn compile_deployment(
    layout: mechcore_document::Layout,
    catalog: &crate::SimulationCatalog,
    placement_only: bool,
) -> Result<(Option<i32>, CompiledLayout)> {
    compile_deployment_with_units(layout, &catalog.config.units, catalog, placement_only)
}

fn compile_deployment_with_units(
    layout: mechcore_document::Layout,
    units: &UnitConfigs,
    catalog: &crate::SimulationCatalog,
    placement_only: bool,
) -> Result<(Option<i32>, CompiledLayout)> {
    if layout.game_build != catalog.build() {
        return Err(Error::new(format!(
            "layout is written against game build {}, and simulation catalog is {}",
            layout.game_build,
            catalog.build()
        )));
    }
    let plan = if placement_only {
        mechcore_document::compile_placement_layout_with(&catalog.rules, layout)
    } else {
        mechcore_document::compile_layout_with(&catalog.rules, layout)
    }
    .map_err(Error::new)?;
    compile_plan_with_units(&plan, units, catalog)
}

/// Gathers every refusal across both sides before returning one combined error,
/// deduplicating identical refusal messages.
#[derive(Default)]
struct Refusals(Vec<Error>);

impl Refusals {
    #[track_caller]
    fn push(&mut self, why: impl Into<String>) {
        self.keep(Error::new(why));
    }

    fn keep(&mut self, error: Error) {
        if !self.0.iter().any(|kept| kept.message == error.message) {
            self.0.push(error);
        }
    }

    fn hold<T>(&mut self, result: Result<T>) -> Option<T> {
        result.map_err(|error| self.keep(error)).ok()
    }

    fn settle(self) -> Result<()> {
        let mut refusals = self.0.into_iter();
        let Some(first) = refusals.next() else {
            return Ok(());
        };
        Err(refusals.fold(first, |joined, error| Error {
            message: format!("{}; {}", joined.message, error.message),
            sites: [joined.sites, error.sites].concat(),
            cancelled: joined.cancelled || error.cancelled,
        }))
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_side_structures_and_contraptions(
    (side_name, team): (&str, u32),
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    structures: &mut Vec<StructureBlock>,
    missiles: &mut Vec<CompiledMissileContraption>,
    interceptors: &mut Vec<CompiledInterceptorContraption>,
    shield_contraptions: &mut Vec<CompiledShieldContraption>,
    refused: &mut Refusals,
) {
    for (group, construction) in side.constructions.iter().enumerate() {
        if let Some(blocks) = refused.hold(
            catalog
                .config
                .structures
                .blocks(team, group, construction)
                .map_err(|error| error.context(format!("side {side_name}"))),
        ) {
            structures.extend(blocks);
        }
    }
    let mine_damage_rate = refused
        .hold(
            catalog
                .modifiers
                .mine_damage_rate(&side.techs.officers)
                .map_err(|error| error.context(format!("side {side_name}"))),
        )
        .unwrap_or(0);
    let shield_energy_rate = refused
        .hold(
            catalog
                .modifiers
                .shield_energy_rate(&side.techs.officers)
                .map_err(|error| error.context(format!("side {side_name}"))),
        )
        .unwrap_or(0);
    for contraption in &side.contraptions {
        if let Some(compiled) = refused.hold(
            catalog
                .config
                .contraptions
                .compile_contraption(team, contraption, mine_damage_rate, shield_energy_rate)
                .map_err(|error| error.context(format!("side {side_name}"))),
        ) {
            match compiled {
                CompiledContraption::Shield(shield) => shield_contraptions.push(shield),
                CompiledContraption::Missile(missile) => missiles.push(missile),
                CompiledContraption::Interceptor(interceptor) => interceptors.push(interceptor),
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
fn compile_plan_with_units(
    plan: &mechcore_document::Plan,
    units: &UnitConfigs,
    catalog: &crate::SimulationCatalog,
) -> Result<(Option<i32>, CompiledLayout)> {
    let map_1v1 = mechcore_document::territory::resolve_1v1_physical(
        &catalog.rules,
        Some(&plan.map),
        Some(&plan.slots),
    )
    .map_err(Error::new)?;
    let sides = [("blue", 0_u32, &plan.blue), ("red", 1_u32, &plan.red)];
    let mut refused = Refusals::default();
    let mut placements = Vec::new();
    let mut placement_traits = BTreeMap::new();
    let mut structures = Vec::new();
    let mut missiles = Vec::new();
    let mut interceptors = Vec::new();
    let mut shield_contraptions = Vec::new();
    let mut standing_shields = Vec::new();
    let mut standing_oil = Vec::new();
    let mut battle_skills = Vec::new();
    let mut travel_time_rates = BTreeMap::new();
    let mut structure_levels = BTreeMap::new();
    let mut damage_rules = BTreeMap::new();
    let mut squad_links = BTreeMap::new();
    let mut unit_interceptors = BTreeMap::new();
    let mut behaviors = BTreeMap::new();
    let mut domain_corrections = BTreeMap::new();
    let mut personal_shields = BTreeMap::new();
    let mut carried_shields = BTreeMap::new();
    let mut buff_triggers = BTreeMap::new();
    let mut buff_immunities = BTreeMap::new();
    let mut extra_skills = BTreeMap::new();
    let mut emp_tech_sources = BTreeMap::new();
    let mut productions = BTreeMap::new();
    let mut event_productions = BTreeMap::new();
    let mut death_summons_on_death = BTreeMap::new();
    let mut rebirths = BTreeMap::new();
    let mut support_power_loadouts = BTreeMap::new();
    let mut death_summon_templates = BTreeMap::new();

    for (name, team, side) in sides {
        refuse_deferred_side_features(name, side, catalog, &mut refused);

        if let Some(rate) = refused.hold(
            catalog
                .modifiers
                .flank_travel_time_rate(&side.techs.officers)
                .map_err(|error| error.context(format!("side {name}"))),
        ) && rate != 0
        {
            travel_time_rates.insert(team, rate);
        }

        let side_equipments = side_equipment_summary(side);

        for (index, formation) in side.units.iter().enumerate() {
            let same_type_count = side_equipments[index].0;
            if let Some(compiled) = compile_formation(
                name,
                team,
                index,
                formation,
                same_type_count,
                &side_equipments,
                units,
                side,
                catalog,
                &map_1v1,
                &mut refused,
            ) {
                let placement_index = placements.len();
                let key = (compiled.placement.team, compiled.placement.formation_index);
                if !compiled.damage_rules.is_empty() {
                    damage_rules.insert(key, compiled.damage_rules);
                }
                if !compiled.squad_links.is_empty() {
                    squad_links.insert(key, compiled.squad_links);
                }
                if !compiled.unit_interceptors.is_empty() {
                    unit_interceptors.insert(key, compiled.unit_interceptors);
                }
                if !compiled.behaviors.is_empty() {
                    behaviors.insert(key, compiled.behaviors);
                }
                if !compiled.domain_corrections.is_empty() {
                    domain_corrections.insert(key, compiled.domain_corrections);
                }
                if !compiled.personal_shields.is_empty() {
                    personal_shields.insert(key, compiled.personal_shields);
                }
                if !compiled.carried_shields.is_empty() {
                    carried_shields.insert(key, compiled.carried_shields);
                }
                if !compiled.buff_triggers.is_empty() {
                    buff_triggers.insert(key, compiled.buff_triggers);
                }
                if !compiled.buff_immunities.is_empty() {
                    buff_immunities.insert(key, compiled.buff_immunities);
                }
                if !compiled.extra_skills.is_empty() {
                    extra_skills.insert(key, compiled.extra_skills);
                }
                if !compiled.emp_tech_sources.is_empty() {
                    emp_tech_sources.insert(key, compiled.emp_tech_sources);
                }
                if !compiled.productions.is_empty() {
                    productions.insert(key, compiled.productions);
                }
                if !compiled.event_productions.is_empty() {
                    event_productions.insert(key, compiled.event_productions);
                }
                if let Some(ds) = compiled.death_summon {
                    death_summons_on_death.insert(key, ds);
                }
                if let Some(reb) = compiled.rebirth {
                    rebirths.insert(key, reb);
                }
                placements.push(compiled.placement);
                if !compiled.traits.is_empty() {
                    placement_traits.insert(placement_index, compiled.traits);
                }
            }
        }

        compile_side_structures_and_contraptions(
            (name, team),
            side,
            catalog,
            &mut structures,
            &mut missiles,
            &mut interceptors,
            &mut shield_contraptions,
            &mut refused,
        );

        for shield in &side.standing_shields {
            if let Some(compiled) = refused.hold(
                catalog
                    .config
                    .tactics
                    .compile_standing_shield(team, shield)
                    .map_err(|error| error.context(format!("side {name}"))),
            ) {
                standing_shields.push(compiled);
            }
        }
        for oil in &side.standing_oil {
            if let Some(compiled) = refused.hold(
                catalog
                    .config
                    .tactics
                    .compile_standing_oil(team, oil)
                    .map_err(|error| error.context(format!("side {name}"))),
            ) {
                standing_oil.push(compiled);
            }
        }
        let release_ordinal_offset = side.standing_shields.len() + side.standing_oil.len();
        for (ordinal, skill) in side.battle_skills.iter().enumerate() {
            if let Some(compiled) = refused.hold(
                catalog
                    .config
                    .tactics
                    .compile_battle_skill(team, release_ordinal_offset + ordinal, skill)
                    .map_err(|error| error.context(format!("side {name}"))),
            ) {
                if let CompiledPowerEffect::Support {
                    unit_slug,
                    unit_type_id,
                    ..
                } = &compiled.effect
                    && !support_power_loadouts.contains_key(&(team, *unit_type_id))
                    && let Some(loadout) = compile_joining_loadout(
                        name,
                        unit_slug,
                        1,
                        0,
                        &[],
                        units,
                        side,
                        catalog,
                        &mut refused,
                    )
                {
                    support_power_loadouts.insert((team, *unit_type_id), loadout);
                }
                battle_skills.push(compiled);
            }
        }

        // Level conversion happens per structure instance ID below.
    }

    for (instance_id, &level) in &plan.structure_levels {
        if let Some(lv) = refused.hold(
            u8::try_from(level)
                .map_err(|_| Error::new(format!("a tower strengthen level of {level}"))),
        ) {
            structure_levels.insert(instance_id.clone(), lv);
        }
    }

    // Compile own-side death-summon templates eagerly (failures refuse the layout).
    for &(name, team, side) in &sides {
        let templates = compile_death_summon_templates(
            (name, team, side),
            team,
            &placements,
            &buff_triggers,
            &extra_skills,
            &productions,
            &event_productions,
            &death_summons_on_death,
            &support_power_loadouts,
            units,
            catalog,
            &mut refused,
        );
        death_summon_templates.extend(templates);
    }

    refused.settle()?;

    // Compile control-reachable opposing death-summon templates and per-side
    // production profiles lazily (refused only if control makes them reachable).
    let (taken_summon_refusals, production_profiles) = compile_taken_loadouts(
        &sides,
        &placements,
        &buff_triggers,
        &extra_skills,
        &productions,
        &event_productions,
        &death_summons_on_death,
        &support_power_loadouts,
        &mut death_summon_templates,
        units,
        catalog,
    );

    let side_plans = [(0_u32, &plan.blue), (1_u32, &plan.red)];
    Ok((
        plan.seed,
        CompiledLayout {
            round: u32::try_from(plan.round).expect("validated layout round is positive"),
            placements,
            placement_traits,
            structures,
            missiles,
            interceptors,
            shield_contraptions,
            standing_shields,
            standing_oil,
            battle_skills,
            legacy: formations_of(&side_plans, mechcore_document::UnitSource::Legacy),
            delivered: formations_of(&side_plans, mechcore_document::UnitSource::Delivered),
            travel_time_rates,
            structure_levels,
            map: map_1v1.map_slug.clone(),
            slot_teams: map_1v1.slot_teams(),
            damage_rules,
            squad_links,
            unit_interceptors,
            behaviors,
            domain_corrections,
            personal_shields,
            carried_shields,
            buff_triggers,
            buff_immunities,
            extra_skills,
            emp_tech_sources,
            productions,
            event_productions,
            death_summons_on_death,
            rebirths,
            support_power_loadouts,
            death_summon_templates,
            taken_summon_refusals,
            production_profiles,
        },
    ))
}

fn side_equipment_summary(side: &SidePlan) -> Vec<(usize, &[i32])> {
    let mut type_counts: BTreeMap<&str, usize> = BTreeMap::new();
    for formation in &side.units {
        *type_counts.entry(formation.type_name.as_str()).or_default() += 1;
    }
    side.units
        .iter()
        .map(|formation| {
            let count = type_counts
                .get(formation.type_name.as_str())
                .copied()
                .unwrap_or(0);
            (count, formation.equipment.as_slice())
        })
        .collect()
}

fn formations_of(
    sides: &[(u32, &SidePlan); 2],
    source: mechcore_document::UnitSource,
) -> BTreeSet<(u32, i32)> {
    sides
        .iter()
        .flat_map(|(team, side)| {
            side.units
                .iter()
                .filter(move |unit| unit.source == source)
                .filter_map(move |unit| unit.index.map(|index| (*team, index)))
        })
        .collect()
}

fn refuse_deferred_side_features(
    side_name: &str,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    refused: &mut Refusals,
) {
    for &action_id in &side.energy_tower_skills {
        let _ = refused.hold(
            catalog
                .modifiers
                .check_facility_action(action_id)
                .map_err(|error| error.context(format!("side {side_name}"))),
        );
    }
    for &specialist_id in &side.techs.officers {
        let _ = refused.hold(
            catalog
                .modifiers
                .check_specialist(specialist_id)
                .map_err(|error| error.context(format!("side {side_name}"))),
        );
    }
    for &variant_id in &side.techs.variants {
        let _ = refused.hold(
            catalog
                .modifiers
                .check_variant(variant_id)
                .map_err(|error| error.context(format!("side {side_name}"))),
        );
    }
    for &tech_id in &side.techs.units {
        let _ = refused.hold(
            catalog
                .modifiers
                .check_technology(tech_id)
                .map_err(|error| error.context(format!("side {side_name}"))),
        );
    }
}

struct CompiledFormation {
    placement: Placement,
    traits: UnitRuntimeTraits,
    damage_rules: Vec<BoundDamageRule>,
    squad_links: Vec<BoundSquadLink>,
    unit_interceptors: Vec<BoundUnitInterceptor>,
    behaviors: Vec<BoundBehavior>,
    domain_corrections: Vec<(crate::rules::UnitDomain, Channel, Entry)>,
    personal_shields: Vec<BoundPersonalShield>,
    carried_shields: Vec<BoundCarriedShield>,
    buff_triggers: Vec<BoundBuffTrigger>,
    buff_immunities: Vec<BoundBuffImmunity>,
    extra_skills: Vec<crate::rules::ExtraSkillConfig>,
    emp_tech_sources: Vec<crate::modifier::EmpTechSource>,
    productions: Vec<CompiledProduction>,
    event_productions: Vec<(crate::rules::MovementEventId, CompiledProduction)>,
    death_summon: Option<BoundDeathSummon>,
    rebirth: Option<BoundRebirth>,
}

#[derive(Clone, Copy)]
struct FormationEquipContext<'a> {
    index: usize,
    same_type_count: usize,
    worn: &'a [i32],
    side_equipments: &'a [(usize, &'a [i32])],
}

/// Drops EMP refresh entries and duplicate behavior instances for single-source
/// technologies superseded by higher-priority equipment (personal shield,
/// carried dome, lifesteal, or shared behavior template).
fn supersede_tech_by_equipment(draft: &mut UnitLoadoutDraft) {
    let equip_personal_shield = draft
        .personal_shields
        .iter()
        .any(|s| s.source_kind == crate::modifier::RuleSourceKind::Equipment);
    let equip_carried_shield = draft
        .carried_shields
        .iter()
        .any(|s| s.source_kind == crate::modifier::RuleSourceKind::Equipment);
    let equip_heal_attacker = draft.damage_rules.iter().any(|r| {
        r.source_kind == crate::modifier::RuleSourceKind::Equipment
            && matches!(
                r.action,
                crate::modifier::BoundDamageAction::HealAttacker { .. }
            )
    });
    let equip_behavior_templates: BTreeSet<std::sync::Arc<str>> = draft
        .behaviors
        .iter()
        .filter(|b| b.source_kind == crate::modifier::RuleSourceKind::Equipment)
        .filter_map(|b| b.template.clone())
        .collect();
    if !equip_behavior_templates.is_empty() {
        draft.behaviors.retain(|b| {
            !(b.source_kind == crate::modifier::RuleSourceKind::Technology
                && b.template
                    .as_deref()
                    .is_some_and(|tpl| equip_behavior_templates.contains(tpl)))
        });
    }
    draft.emp_tech_sources.retain(|src| {
        if src.source_kind != crate::modifier::RuleSourceKind::Technology {
            return true;
        }
        match &src.superseded_if {
            Some(crate::modifier::EmpSingleSourceKind::PersonalShield) => !equip_personal_shield,
            Some(crate::modifier::EmpSingleSourceKind::CarriedShield) => !equip_carried_shield,
            Some(crate::modifier::EmpSingleSourceKind::HealAttacker) => !equip_heal_attacker,
            Some(crate::modifier::EmpSingleSourceKind::BehaviorTemplate(tpl)) => {
                !equip_behavior_templates.contains(tpl.as_str())
            }
            None => true,
        }
    });
}

fn bind_behaviors_to_movement(
    side_name: &str,
    unit_label: &str,
    rules: &UnitConfig,
    behaviors: &[BoundBehavior],
    refused: &mut Refusals,
) -> bool {
    let mut all_ok = true;
    for (beh_idx, beh) in behaviors.iter().enumerate() {
        let bind_who = match beh.template.as_deref() {
            Some(tpl) => {
                format!("side {side_name} {unit_label} behavior[{beh_idx}] (template {tpl:?})")
            }
            None => format!("side {side_name} {unit_label} behavior[{beh_idx}]"),
        };
        if refused
            .hold(crate::rules::bind_behavior_to_movement(
                &bind_who,
                &beh.machine,
                rules.movement_ability.as_deref(),
            ))
            .is_none()
        {
            all_ok = false;
        }
    }
    all_ok
}

fn resolve_domain_corrections(
    side_name: &str,
    rules: &UnitConfig,
    level: i64,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    behaviors: &[BoundBehavior],
    refused: &mut Refusals,
) -> Option<Vec<DomainCorrection>> {
    if behaviors.iter().any(|b| b.machine.changes_domain()) {
        let mut out = refused.hold(
            catalog
                .modifiers
                .specialist_domain_corrections(&side.techs.officers, rules, level)
                .map_err(|error| error.context(format!("side {side_name}"))),
        )?;
        let variants = refused.hold(
            catalog
                .modifiers
                .variant_domain_corrections(&side.techs.variants, rules, level)
                .map_err(|error| error.context(format!("side {side_name}"))),
        )?;
        out.extend(variants);
        Some(out)
    } else {
        Some(Vec::new())
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_side_and_extra_modifiers(
    side_name: &str,
    rules: &UnitConfig,
    level: i64,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    equip: Option<FormationEquipContext<'_>>,
    draft: &mut UnitLoadoutDraft,
    refused: &mut Refusals,
) -> bool {
    let mut ok = refused
        .hold(
            catalog
                .modifiers
                .apply_facility_actions(
                    &side.energy_tower_skills,
                    rules,
                    level,
                    &mut draft.corrections,
                    &mut draft.experience_rate,
                )
                .map_err(|error| error.context(format!("side {side_name}"))),
        )
        .is_some();
    let (same_type_count, worn) = equip.map_or((0, &[][..]), |eq| (eq.same_type_count, eq.worn));
    ok &= refused
        .hold(
            catalog
                .modifiers
                .apply_extra_skill_modifiers(
                    &rules.type_name,
                    rules,
                    level,
                    same_type_count,
                    worn,
                    equip.map(|eq| (eq.index, eq.side_equipments)),
                    &side.energy_tower_skills,
                    &side.techs.officers,
                    &side.techs.variants,
                    &side.techs.units,
                    &mut draft.extra_skills,
                )
                .map_err(|error| error.context(format!("side {side_name}"))),
        )
        .is_some();
    if let Some(eq) = equip {
        ok &= refused
            .hold(
                catalog
                    .modifiers
                    .apply_related_equipments(
                        eq.index,
                        eq.side_equipments,
                        eq.worn,
                        level,
                        &mut draft.corrections,
                        &mut draft.experience_rate,
                    )
                    .map_err(|error| error.context(format!("side {side_name}"))),
            )
            .is_some();
    }
    ok
}

/// Shared pre-battle modifier assembly for deployed formations and mid-battle
/// joining units. Preserves exact overlay insertion order: perks/upgrades ->
/// unit variants -> unit technologies -> worn equipments -> facility actions ->
/// allied-aura equipments -> caller extra corrections.
#[allow(clippy::too_many_arguments)]
fn assemble_unit_loadout(
    side_name: &str,
    unit_label: &str,
    rules: &UnitConfig,
    level: i64,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    equip: Option<FormationEquipContext<'_>>,
    extra_corrections: &[(Channel, Entry)],
    refused: &mut Refusals,
) -> (UnitLoadoutDraft, bool) {
    let mut draft = UnitLoadoutDraft::default();
    let mut applied_ok = refused
        .hold(
            catalog
                .modifiers
                .apply_specialists(&side.techs.officers, rules, level, &mut draft)
                .map_err(|error| error.context(format!("side {side_name}"))),
        )
        .is_some();
    applied_ok &= refused
        .hold(
            catalog
                .modifiers
                .apply_variants(
                    &side.techs.variants,
                    &rules.type_name,
                    rules,
                    level,
                    &mut draft,
                )
                .map_err(|error| error.context(format!("side {side_name}"))),
        )
        .is_some();
    applied_ok &= refused
        .hold(
            catalog
                .modifiers
                .apply_technologies(
                    &side.techs.units,
                    &rules.type_name,
                    rules,
                    level,
                    &mut draft,
                )
                .map_err(|error| error.context(format!("side {side_name}"))),
        )
        .is_some();
    draft.extra_skills.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.slot_id.cmp(&b.slot_id))
    });
    append_gate_production_lines(&draft.extra_skills, &mut draft.production_lines);
    append_extra_weapon_ground_fire_corrections(&draft.extra_skills, &mut draft.corrections);
    if let Some(eq) = equip {
        applied_ok &= refused
            .hold(
                catalog
                    .modifiers
                    .apply_equipments(eq.worn, eq.same_type_count, rules, level, &mut draft)
                    .map_err(|error| error.context(format!("side {side_name}"))),
            )
            .is_some();
        supersede_tech_by_equipment(&mut draft);
    }
    push_intrinsic_skill_behaviors(rules, level, &mut draft.behaviors);
    // Run registered hit callbacks in ascending order of their first source ID.
    draft.damage_rules.sort_by_key(|rule| rule.source_id);
    draft
        .buff_triggers
        .sort_by_key(|trigger| (trigger.source_id, trigger.declaration_index));
    if draft
        .squad_links
        .iter()
        .filter(|link| matches!(link.mode, CompiledSquadLinkMode::ShareDamage))
        .count()
        > 1
    {
        refused.push(format!(
            "side {side_name} {unit_label} binds multiple share_damage squad_link effects, which is not supported"
        ));
    }
    applied_ok &= apply_side_and_extra_modifiers(
        side_name, rules, level, side, catalog, equip, &mut draft, refused,
    );
    draft.corrections.extend(extra_corrections.iter().copied());
    let stats_ok = applied_ok
        && refused
            .hold(
                draft
                    .traits
                    .validate(rules)
                    .and_then(|()| Stats::corrected(rules, level, &draft.corrections))
                    .and_then(|stats| {
                        stats.refuse_fieldless_corrections()?;
                        Ok(stats)
                    })
                    .map_err(|error| error.context(format!("side {side_name} {unit_label}"))),
            )
            .is_some();
    (draft, stats_ok)
}

#[allow(clippy::too_many_arguments)]
fn compile_movement_event_productions(
    side_name: &str,
    unit_label: &str,
    rules: &UnitConfig,
    lines: Vec<(String, BoundProductionLine)>,
    level: i64,
    units: &UnitConfigs,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    refused: &mut Refusals,
) -> Option<Vec<(crate::rules::MovementEventId, CompiledProduction)>> {
    let mut ok = true;
    let mut out = Vec::with_capacity(lines.len());
    for (event_name, line) in lines {
        let Some(event_id) = rules
            .movement_ability
            .as_ref()
            .and_then(|ability| ability.exports.resolve_event(&event_name))
        else {
            refused.push(format!(
                "side {side_name} {unit_label} binds production to unknown movement event {event_name:?}"
            ));
            ok = false;
            continue;
        };
        if let Some(compiled) =
            compile_one_production(side_name, line, level, 0, units, side, catalog, refused)
        {
            out.push((event_id, compiled));
        } else {
            ok = false;
        }
    }
    ok.then_some(out)
}

fn build_formation_placement(
    map: &mechcore_document::territory::Standard1v1Map,
    team: u32,
    formation_index: i32,
    formation: &mechcore_document::Placement,
    level: i64,
    draft: &mut UnitLoadoutDraft,
) -> Placement {
    let (world_x, world_z, rotation) = world_placement(map, formation.position, team);
    let record_origin = (formation.record_position.is_some() || formation.record_rotated.is_some())
        .then(|| {
            let (x, z, facing) = world_placement(
                map,
                formation.record_position.unwrap_or(formation.position),
                team,
            );
            (
                x,
                z,
                facing,
                formation.record_rotated.unwrap_or(formation.rotated),
            )
        });
    Placement {
        team,
        unit_id: 0,
        formation_id: 0,
        formation_index,
        type_name: formation.type_name.clone(),
        world_x,
        world_z,
        record_origin,
        rotation,
        rotated: formation.rotated,
        travelling: formation.travelling,
        level,
        exp: i64::from(formation.exp.unwrap_or(0)),
        experience_rate: draft.experience_rate,
        unit_experience_rate: draft.unit_experience_rate,
        corrections: std::mem::take(&mut draft.corrections),
    }
}

fn build_compiled_formation(
    placement: Placement,
    draft: UnitLoadoutDraft,
    domain_corrections: Vec<DomainCorrection>,
    productions: Vec<CompiledProduction>,
    event_productions: Vec<(crate::rules::MovementEventId, CompiledProduction)>,
) -> CompiledFormation {
    CompiledFormation {
        placement,
        traits: draft.traits,
        damage_rules: draft.damage_rules,
        squad_links: draft.squad_links,
        unit_interceptors: draft.unit_interceptors,
        behaviors: draft.behaviors,
        domain_corrections,
        personal_shields: draft.personal_shields,
        carried_shields: draft.carried_shields,
        buff_triggers: draft.buff_triggers,
        buff_immunities: draft.buff_immunities,
        extra_skills: draft.extra_skills,
        emp_tech_sources: draft.emp_tech_sources,
        productions,
        event_productions,
        death_summon: draft.death_summon,
        rebirth: draft.rebirth,
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_formation(
    side_name: &str,
    team: u32,
    index: usize,
    formation: &mechcore_document::Placement,
    same_type_count: usize,
    side_equipments: &[(usize, &[i32])],
    units: &UnitConfigs,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    map: &mechcore_document::territory::Standard1v1Map,
    refused: &mut Refusals,
) -> Option<CompiledFormation> {
    if !matches!(formation.native, NativeFormation::Unit(_)) {
        refused.push(format!(
            "side {side_name} holds a placement that is not a unit"
        ));
        return None;
    }
    let Some(rules) = units.get(&formation.type_name) else {
        refused.push(format!(
            "side {side_name} unit type {:?} has no unit configuration",
            formation.type_name
        ));
        return None;
    };
    let fired = refused.hold(
        rules
            .fired()
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    let fits = refused.hold(validate_formation_footprint(side_name, formation, rules));
    let level = i64::from(formation.level.unwrap_or(1));
    let unit_label = format!("unit type {:?}", formation.type_name);
    let (mut draft, stats_ok) = assemble_unit_loadout(
        side_name,
        &unit_label,
        rules,
        level,
        side,
        catalog,
        Some(FormationEquipContext {
            index,
            same_type_count,
            worn: &formation.equipment,
            side_equipments,
        }),
        &[],
        refused,
    );
    let formation_index = refused.hold(formation.index.map_or_else(
        || {
            i32::try_from(index)
                .map_err(|_| Error::new("formation index exceeds the supported integer range"))
        },
        Ok,
    ));
    let productions = compile_production_list(
        side_name,
        std::mem::take(&mut draft.production_lines),
        level,
        0,
        units,
        side,
        catalog,
        refused,
    );
    let event_productions = compile_movement_event_productions(
        side_name,
        &unit_label,
        rules,
        std::mem::take(&mut draft.movement_event_lines),
        level,
        units,
        side,
        catalog,
        refused,
    );
    let behaviors_bound_ok =
        bind_behaviors_to_movement(side_name, &unit_label, rules, &draft.behaviors, refused);
    let (Some(formation_index), Some(productions), Some(event_productions)) =
        (formation_index, productions, event_productions)
    else {
        return None;
    };
    if fired.is_none() || fits.is_none() || !stats_ok || !behaviors_bound_ok {
        return None;
    }
    let domain_corrections = resolve_domain_corrections(
        side_name,
        rules,
        level,
        side,
        catalog,
        &draft.behaviors,
        refused,
    )?;
    let placement =
        build_formation_placement(map, team, formation_index, formation, level, &mut draft);
    Some(build_compiled_formation(
        placement,
        draft,
        domain_corrections,
        productions,
        event_productions,
    ))
}

fn push_intrinsic_skill_behaviors(
    rules: &UnitConfig,
    level: i64,
    behaviors: &mut Vec<BoundBehavior>,
) {
    let AttackPath::Suicide {
        damage_basis,
        multiplier_q32,
        friendly_fire,
        dead_fire,
        ..
    } = rules.attack.path
    else {
        return;
    };
    let radius_q32 =
        mechcore_modpack::pack_rules::decimal_to_q32_trunc(rules.attack.splash_radius).unwrap_or(0);
    let mut actions = vec![mechcore_modpack::CompiledBehaviorAction::DetonateSelf {
        damage_basis,
        multiplier_q32,
        radius_q32,
        include_allies: friendly_fire,
    }];
    if let Some((fire_radius_q32, fire_life_time_q32)) = dead_fire {
        actions.push(mechcore_modpack::CompiledBehaviorAction::SpawnTerrain {
            kind: mechcore_modpack::pack_rules::TerrainKind::Fire,
            radius_q32: fire_radius_q32,
            life_time_q32: Some(fire_life_time_q32),
            rounds: Some(1),
            remote_damage_reduction_q32: 0,
            buff: None,
        });
    }
    behaviors.push(BoundBehavior {
        source_kind: crate::modifier::RuleSourceKind::Specialist,
        source_id: 0,
        emp_immune: true,
        level,
        template: None,
        machine: std::sync::Arc::new(mechcore_modpack::CompiledBehavior {
            local_count: 0,
            emp_policy: mechcore_modpack::BehaviorEmpPolicy::Explicit,
            start_phase: mechcore_modpack::BehaviorStartPhase::default(),
            initial_state: 0,
            states: vec![
                mechcore_modpack::CompiledBehaviorState {
                    scaled_source: None,
                    elapsed_source: None,
                    name: "armed".to_owned(),
                    overlays: Vec::new(),
                    on_enter: Vec::new(),
                },
                mechcore_modpack::CompiledBehaviorState {
                    scaled_source: None,
                    elapsed_source: None,
                    name: "disarmed".to_owned(),
                    overlays: Vec::new(),
                    on_enter: Vec::new(),
                },
            ],
            transitions: vec![
                mechcore_modpack::CompiledBehaviorTransition {
                    from: mechcore_modpack::CompiledTransitionFrom::States(vec![0]),
                    on: mechcore_modpack::CompiledTrigger::Hook(
                        mechcore_modpack::BehaviorHook::OnSlotReset,
                    ),
                    guard: mechcore_modpack::CompiledGuard::SlotIs {
                        slot: "main".to_owned(),
                    },
                    actions: Vec::new(),
                    to: 1,
                },
                mechcore_modpack::CompiledBehaviorTransition {
                    from: mechcore_modpack::CompiledTransitionFrom::States(vec![0]),
                    on: mechcore_modpack::CompiledTrigger::Hook(
                        mechcore_modpack::BehaviorHook::OnDeferredDeath,
                    ),
                    guard: mechcore_modpack::CompiledGuard::Always,
                    actions,
                    to: 0,
                },
            ],
            machine_events: Vec::new(),
            machine_states: Vec::new(),
            machine_actions: Vec::new(),
        }),
    });
}

fn extra_weapon_ground_fire(extra: &crate::rules::ExtraSkillConfig) -> Option<(i64, i64)> {
    let CompiledSlotKind::Extra(slot) = &extra.kind else {
        return None;
    };
    let terrain = slot.spawn_terrain.as_ref()?;
    let life_q32 = match terrain.kind {
        mechcore_modpack::pack_rules::TerrainKind::Fire => terrain.life_time_q32.unwrap_or(0),
        mechcore_modpack::pack_rules::TerrainKind::Oil => terrain.fire_life_time_q32.unwrap_or(0),
        mechcore_modpack::pack_rules::TerrainKind::Fog
        | mechcore_modpack::pack_rules::TerrainKind::Acid
        | mechcore_modpack::pack_rules::TerrainKind::Sandstorm => 0,
    };
    (life_q32 > 0).then_some((terrain.radius_q32, life_q32))
}

/// Automatically derives unit-channel ground-fire additions (`GroundFireRange`,
/// `GroundFireLifeTime`) from burning/oil extra weapons during loadout
/// assembly, matching original-game additive stacking without manual
/// duplication in pack JSON.
fn append_extra_weapon_ground_fire_corrections(
    extra_skills: &[crate::rules::ExtraSkillConfig],
    out: &mut Vec<(Channel, Entry)>,
) {
    const EXTRA_WEAPON_SOURCE: &str = "extra weapon";
    for extra in extra_skills {
        if let Some((range_q32, life_q32)) = extra_weapon_ground_fire(extra) {
            out.push((
                Channel::Unit,
                Entry {
                    index: Index::GroundFireRange,
                    source: EXTRA_WEAPON_SOURCE.into(),
                    correction: Correction::Value(range_q32),
                },
            ));
            out.push((
                Channel::Unit,
                Entry {
                    index: Index::GroundFireLifeTime,
                    source: EXTRA_WEAPON_SOURCE.into(),
                    correction: Correction::Value(life_q32),
                },
            ));
        }
    }
}

fn append_gate_production_lines(
    extra_skills: &[crate::rules::ExtraSkillConfig],
    out: &mut Vec<BoundProductionLine>,
) {
    for extra in extra_skills {
        if let CompiledSlotKind::Extra(slot) = &extra.kind
            && let AttackPath::GateProduction(gp) = &slot.attack.path
        {
            out.push(BoundProductionLine {
                unit_type_id: gp.unit_type_id,
                source_id: gp.source_id,
                declaration_index: 0,
                max_batch: gp.max_batch,
                max_alive: gp.max_alive,
                per_time: gp.per_time,
                interval_q32: gp.interval_q32,
                offsets: gp.offsets.clone(),
                appear_q32: gp.appear_q32,
                level: gp.level,
                body_frame: gp.body_frame,
                arrival: ProductionArrival::InPlace,
                make_corrections: Vec::new(),
                gated: true,
                technology: extra.tech_id,
                emp_immune: extra.emp_immune,
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_production_list(
    side_name: &str,
    lines: Vec<BoundProductionLine>,
    level: i64,
    depth: usize,
    units: &UnitConfigs,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    refused: &mut Refusals,
) -> Option<Vec<CompiledProduction>> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        out.push(compile_one_production(
            side_name, line, level, depth, units, side, catalog, refused,
        )?);
    }
    Some(out)
}

#[allow(clippy::too_many_arguments)]
fn compile_one_production(
    side_name: &str,
    line: BoundProductionLine,
    parent_level: i64,
    depth: usize,
    units: &UnitConfigs,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    refused: &mut Refusals,
) -> Option<CompiledProduction> {
    let Some(made_rules) = units.by_type_id(line.unit_type_id) else {
        refused.push(format!(
            "side {side_name}: production line references unknown unit {}",
            line.unit_type_id
        ));
        return None;
    };
    let child_level = match line.level {
        mechcore_modpack::skills::ProductionLevel::Parent => parent_level,
        mechcore_modpack::skills::ProductionLevel::Fixed(fixed) => i64::from(fixed),
    };
    let child = compile_joining_loadout(
        side_name,
        &made_rules.type_name,
        child_level,
        depth,
        &line.make_corrections,
        units,
        side,
        catalog,
        refused,
    )?;
    Some(CompiledProduction {
        line,
        child: Box::new(child),
    })
}

/// Compiles a complete side-loadout (officers, technologies, facility actions,
/// no equipment or allied-aura equipments) for a unit joining combat mid-battle.
#[allow(clippy::too_many_arguments)]
fn compile_joining_loadout(
    side_name: &str,
    type_name: &str,
    level: i64,
    depth: usize,
    extra_corrections: &[(Channel, Entry)],
    units: &UnitConfigs,
    side: &SidePlan,
    catalog: &crate::SimulationCatalog,
    refused: &mut Refusals,
) -> Option<CompiledUnitLoadout> {
    let Some(rules) = units.get(type_name) else {
        refused.push(format!(
            "side {side_name} joining unit type {type_name:?} has no unit configuration"
        ));
        return None;
    };
    refused.hold(
        rules
            .fired()
            .map_err(|error| error.context(format!("side {side_name}"))),
    )?;
    let unit_label = format!("joining unit type {type_name:?}");
    let (mut draft, stats_ok) = assemble_unit_loadout(
        side_name,
        &unit_label,
        rules,
        level,
        side,
        catalog,
        None,
        extra_corrections,
        refused,
    );
    if !draft.movement_event_lines.is_empty() {
        refused.push(format!(
            "side {side_name} joining unit {type_name:?} carries a movement-event production line, which is not supported"
        ));
        return None;
    }
    if !bind_behaviors_to_movement(side_name, &unit_label, rules, &draft.behaviors, refused)
        || !stats_ok
    {
        return None;
    }

    // Joining units drop self-producing lines (preventing infinite recursion
    // such as electromagnetic_twin) and enforce maximum production depth.
    draft
        .production_lines
        .retain(|line| line.unit_type_id != rules.unit_type_id);
    let next_depth = depth + 1;
    if !draft.production_lines.is_empty() && next_depth > MAKES_IN_TURN {
        refused.push(format!(
            "side {side_name} unit type {type_name:?} exceeds maximum recursive production depth ({MAKES_IN_TURN})"
        ));
        return None;
    }
    let productions = compile_production_list(
        side_name,
        draft.production_lines,
        level,
        next_depth,
        units,
        side,
        catalog,
        refused,
    )?;
    let domain_corrections = resolve_domain_corrections(
        side_name,
        rules,
        level,
        side,
        catalog,
        &draft.behaviors,
        refused,
    )?;

    Some(CompiledUnitLoadout {
        rules: rules.clone(),
        level,
        corrections: draft.corrections,
        traits: draft.traits,
        damage_rules: draft.damage_rules,
        squad_links: draft.squad_links,
        unit_interceptors: draft.unit_interceptors,
        behaviors: draft.behaviors,
        domain_corrections,
        personal_shields: draft.personal_shields,
        carried_shields: draft.carried_shields,
        buff_triggers: draft.buff_triggers,
        buff_immunities: draft.buff_immunities,
        extra_skills: draft.extra_skills,
        emp_tech_sources: draft.emp_tech_sources,
        productions,
        death_summon: draft.death_summon,
        rebirth: draft.rebirth,
    })
}

fn collect_death_summon_keys_from_loadout(
    loadout: &CompiledUnitLoadout,
    out: &mut Vec<(u32, i64)>,
) {
    collect_death_summon_keys_parts(
        loadout.rules.unit_type_id,
        &loadout.buff_triggers,
        &loadout.extra_skills,
        &loadout.productions,
        loadout.death_summon,
        out,
    );
}

fn collect_death_summon_keys_parts(
    own_unit_type_id: u32,
    buff_triggers: &[BoundBuffTrigger],
    extra_skills: &[crate::rules::ExtraSkillConfig],
    productions: &[CompiledProduction],
    death_summon: Option<BoundDeathSummon>,
    out: &mut Vec<(u32, i64)>,
) {
    let push_buff_summon = |summon: Option<BoundBuffDeathSummon>, out: &mut Vec<(u32, i64)>| {
        if let Some(s) = summon {
            let id = match s {
                BoundBuffDeathSummon::SourceType => own_unit_type_id,
                BoundBuffDeathSummon::Unit(id) => id,
            };
            out.push((id, 1));
        }
    };
    if let Some(ds) = death_summon {
        out.push((ds.unit_type_id, ds.level));
    }
    for trigger in buff_triggers {
        push_buff_summon(trigger.buff.on_death_summon, out);
        if let Some(terrain) = &trigger.spawn_terrain {
            push_buff_summon(terrain.buff.on_death_summon, out);
        }
    }
    for extra in extra_skills {
        if let CompiledSlotKind::Extra(slot) = &extra.kind {
            if let Some(buff) = &slot.direct_buff {
                push_buff_summon(buff.on_death_summon, out);
            }
            if let Some(terrain) = &slot.spawn_terrain
                && let Some(buff) = &terrain.buff
            {
                push_buff_summon(buff.on_death_summon, out);
            }
        }
    }
    for prod in productions {
        collect_death_summon_keys_from_loadout(&prod.child, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_death_summon_templates(
    (name, team, side): (&str, u32, &SidePlan),
    parent_team: u32,
    placements: &[Placement],
    buff_triggers: &BTreeMap<(u32, i32), Vec<BoundBuffTrigger>>,
    extra_skills: &BTreeMap<(u32, i32), Vec<crate::rules::ExtraSkillConfig>>,
    productions: &BTreeMap<(u32, i32), Vec<CompiledProduction>>,
    event_productions: &BTreeMap<
        (u32, i32),
        Vec<(crate::rules::MovementEventId, CompiledProduction)>,
    >,
    death_summons_on_death: &BTreeMap<(u32, i32), BoundDeathSummon>,
    support_power_loadouts: &BTreeMap<(u32, u32), CompiledUnitLoadout>,
    units: &UnitConfigs,
    catalog: &crate::SimulationCatalog,
    refused: &mut Refusals,
) -> BTreeMap<(u32, u32, i64), CompiledUnitLoadout> {
    let mut pending = Vec::new();
    for placement in placements.iter().filter(|p| p.team == parent_team) {
        let Some(rules) = units.get(&placement.type_name) else {
            continue;
        };
        let key = (placement.team, placement.formation_index);
        collect_death_summon_keys_parts(
            rules.unit_type_id,
            buff_triggers.get(&key).map_or(&[][..], Vec::as_slice),
            extra_skills.get(&key).map_or(&[][..], Vec::as_slice),
            productions.get(&key).map_or(&[][..], Vec::as_slice),
            death_summons_on_death.get(&key).copied(),
            &mut pending,
        );
        if let Some(ev_prods) = event_productions.get(&key) {
            for (_, prod) in ev_prods {
                collect_death_summon_keys_from_loadout(&prod.child, &mut pending);
            }
        }
    }
    for (&(power_team, _), loadout) in support_power_loadouts {
        if power_team == parent_team {
            collect_death_summon_keys_from_loadout(loadout, &mut pending);
        }
    }

    let mut templates = BTreeMap::new();
    while let Some((unit_type_id, level)) = pending.pop() {
        if templates.contains_key(&(team, unit_type_id, level)) {
            continue;
        }
        let Some(rules) = units.by_type_id(unit_type_id) else {
            refused.push(format!(
                "side {name} death-summons unknown unit {unit_type_id}"
            ));
            continue;
        };
        let Some(loadout) = compile_joining_loadout(
            name,
            &rules.type_name,
            level,
            0,
            &[],
            units,
            side,
            catalog,
            refused,
        ) else {
            continue;
        };
        collect_death_summon_keys_from_loadout(&loadout, &mut pending);
        templates.insert((team, unit_type_id, level), loadout);
    }
    templates
}

fn collect_production_lines(
    productions: &[CompiledProduction],
    parent_level: i64,
    out: &mut Vec<(BoundProductionLine, i64)>,
) {
    for prod in productions {
        let level = match prod.line.level {
            mechcore_modpack::skills::ProductionLevel::Parent => parent_level,
            mechcore_modpack::skills::ProductionLevel::Fixed(fixed) => i64::from(fixed),
        };
        out.push((prod.line.clone(), level));
        collect_production_lines(&prod.child.productions, level, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn compile_taken_loadouts(
    sides: &[(&str, u32, &SidePlan); 2],
    placements: &[Placement],
    buff_triggers: &BTreeMap<(u32, i32), Vec<BoundBuffTrigger>>,
    extra_skills: &BTreeMap<(u32, i32), Vec<crate::rules::ExtraSkillConfig>>,
    productions: &BTreeMap<(u32, i32), Vec<CompiledProduction>>,
    event_productions: &BTreeMap<
        (u32, i32),
        Vec<(crate::rules::MovementEventId, CompiledProduction)>,
    >,
    death_summons_on_death: &BTreeMap<(u32, i32), BoundDeathSummon>,
    support_power_loadouts: &BTreeMap<(u32, u32), CompiledUnitLoadout>,
    death_summon_templates: &mut BTreeMap<(u32, u32, i64), CompiledUnitLoadout>,
    units: &UnitConfigs,
    catalog: &crate::SimulationCatalog,
) -> (BTreeMap<u32, String>, ProductionProfiles) {
    let mut refusals = BTreeMap::new();
    for &(name, team, side) in sides {
        let mut taken = Refusals::default();
        for (key, loadout) in compile_death_summon_templates(
            (name, team, side),
            1 - team,
            placements,
            buff_triggers,
            extra_skills,
            productions,
            event_productions,
            death_summons_on_death,
            support_power_loadouts,
            units,
            catalog,
            &mut taken,
        ) {
            death_summon_templates.entry(key).or_insert(loadout);
        }
        if let Err(error) = taken.settle() {
            refusals.insert(team, error.to_string());
        }
    }

    let mut pending = Vec::new();
    for placement in placements {
        let key = (placement.team, placement.formation_index);
        if let Some(prods) = productions.get(&key) {
            collect_production_lines(prods, placement.level, &mut pending);
        }
        if let Some(ev_prods) = event_productions.get(&key) {
            for (_, prod) in ev_prods {
                collect_production_lines(std::slice::from_ref(prod), placement.level, &mut pending);
            }
        }
    }
    for loadout in support_power_loadouts.values() {
        collect_production_lines(&loadout.productions, 1, &mut pending);
    }
    for loadout in death_summon_templates.values() {
        collect_production_lines(&loadout.productions, loadout.level, &mut pending);
    }

    let mut profiles = ProductionProfiles::new();
    while let Some((line, level)) = pending.pop() {
        for &(name, team, side) in sides {
            let key = (team, line.source_id, line.declaration_index, level);
            if profiles.contains_key(&key) {
                continue;
            }
            let mut refused = Refusals::default();
            let compiled = compile_one_production(
                name,
                line.clone(),
                level,
                0,
                units,
                side,
                catalog,
                &mut refused,
            );
            let result = match (compiled, refused.settle()) {
                (Some(prod), Ok(())) => {
                    collect_production_lines(&prod.child.productions, level, &mut pending);
                    Ok(prod)
                }
                (_, Err(error)) => Err(error.to_string()),
                (None, Ok(())) => Err(format!(
                    "side {name}: production source {} could not be compiled",
                    line.source_id
                )),
            };
            profiles.insert(key, result);
        }
    }

    (refusals, profiles)
}

/// Converts a side-local placement coordinate to world space (red mirrored
/// about the centre) and computes initial facing in millidegrees.
fn world_placement(
    map: &mechcore_document::territory::Standard1v1Map,
    position: mechcore_document::Position,
    team: u32,
) -> (i64, i64, i64) {
    let local_x = i64::from(position.x);
    let local_z = i64::from(position.y);
    let (world_x, world_z) = if team == 0 {
        (local_x, local_z)
    } else {
        (-local_x, -local_z)
    };
    (
        world_x,
        world_z,
        formation_rotation(map, position, team, world_x),
    )
}

/// A formation faces the enemy from its side's half, and the middle from a
/// flank: the world's left flank faces +x and its right flank -x.
fn formation_rotation(
    map: &mechcore_document::territory::Standard1v1Map,
    position: mechcore_document::Position,
    team: u32,
    world_x: i64,
) -> i64 {
    match map.region_of(team != 0, position) {
        mechcore_document::Region::Main if team == 0 => 0,
        mechcore_document::Region::Main => 180_000,
        _ if world_x < 0 => 90_000,
        _ => 270_000,
    }
}

fn validate_formation_footprint(
    side_name: &str,
    formation: &mechcore_document::Placement,
    rules: &UnitConfig,
) -> Result<()> {
    let configured = rules.formation_footprint_meters()?;
    if formation.footprint == Some(configured) {
        Ok(())
    } else {
        Err(Error::new(format!(
            "side {side_name} unit type {:?} layout footprint {:?} does not match simulator configuration {:?}",
            formation.type_name, formation.footprint, configured
        )))
    }
}

#[cfg(test)]
mod tests;
