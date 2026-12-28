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
    data::{Channel, Entry, ExperienceRate, Stats},
    modifier::{
        BoundBehavior, BoundBuffImmunity, BoundBuffTrigger, BoundCarriedShield, BoundDamageRule,
        BoundPersonalShield, BoundSiegeMode, BoundSquadLink, BoundUnitInterceptor,
        CompiledSquadLinkMode, UnitRuntimeTraits,
    },
    rules::{UnitConfig, UnitConfigs},
};

mod contraptions;
mod powers;
mod structures;
pub(crate) use contraptions::{
    CompiledContraption, CompiledContraptionBuff, CompiledInterceptorContraption,
    CompiledMissileContraption, CompiledShieldContraption, ContraptionConfigs,
};
pub(crate) use powers::{
    CompiledBattleSkill, CompiledPowerEffect, CompiledPowerShape, CompiledStandingOil,
    CompiledStandingShield, PowerConfigs,
};
pub(crate) use structures::{StructureBlock, StructureConfigs};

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
    /// Released battlefield powers (`battle_skills`) across both sides, blue then red.
    pub(crate) battle_skills: Vec<CompiledBattleSkill>,
    /// `(team, formation_index)` pairs of formations persisting from earlier rounds.
    pub(crate) legacy: BTreeSet<(u32, i32)>,
    /// `(team, formation_index)` pairs of officer-delivered formations.
    pub(crate) delivered: BTreeSet<(u32, i32)>,
    /// Per-side flank travel-time rate modifiers (Q32.32) contributed by
    /// specialists, omitting sides with zero adjustment.
    pub(crate) travel_time_rates: BTreeMap<u32, i64>,
    /// Each side's tower strengthen levels, in the order the side's towers
    /// stand in the map; a side that strengthened none has none.
    pub(crate) tower_levels: BTreeMap<u32, Vec<u8>>,
    /// Map ID for this round, defaulting to the catalog's default map when omitted.
    pub(crate) map_id: i32,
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
    /// Per-formation bound personal shields keyed by `(team, formation_index)`.
    pub(crate) personal_shields: BTreeMap<(u32, i32), Vec<BoundPersonalShield>>,
    /// Per-formation bound carried dome barriers keyed by `(team, formation_index)`.
    pub(crate) carried_shields: BTreeMap<(u32, i32), Vec<BoundCarriedShield>>,
    /// Per-formation bound declarative buff triggers keyed by `(team, formation_index)`.
    pub(crate) buff_triggers: BTreeMap<(u32, i32), Vec<BoundBuffTrigger>>,
    /// Per-formation bound buff/control immunities keyed by `(team, formation_index)`.
    pub(crate) buff_immunities: BTreeMap<(u32, i32), Vec<BoundBuffImmunity>>,
    /// Per-formation bound stationary siege-stance rules keyed by `(team, formation_index)`.
    pub(crate) siege_modes: BTreeMap<(u32, i32), Vec<BoundSiegeMode>>,
    /// Per-formation unlocked independent extra skill slots keyed by `(team, formation_index)`,
    /// sorted ascending by `(order, slot_id)`.
    pub(crate) extra_skills: BTreeMap<(u32, i32), Vec<crate::rules::ExtraSkillConfig>>,
    /// Per-formation non-`emp_immune` unit technology stat/targeting overlay
    /// sources in ascending technology ID order for per-source EMP refresh.
    pub(crate) emp_tech_sources: BTreeMap<(u32, i32), Vec<crate::modifier::EmpTechSource>>,
}

impl CompiledLayout {
    /// A layout of units and nothing else, for focused kernel tests.
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn of_units(round: u32, placements: Vec<Placement>) -> Self {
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
            tower_levels: BTreeMap::new(),
            map_id: crate::SimulationCatalog::test_mechabellum()
                .document
                .default_map_id(),
            damage_rules: BTreeMap::new(),
            squad_links: BTreeMap::new(),
            unit_interceptors: BTreeMap::new(),
            behaviors: BTreeMap::new(),
            personal_shields: BTreeMap::new(),
            carried_shields: BTreeMap::new(),
            buff_triggers: BTreeMap::new(),
            buff_immunities: BTreeMap::new(),
            siege_modes: BTreeMap::new(),
            extra_skills: BTreeMap::new(),
            emp_tech_sources: BTreeMap::new(),
        }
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
    let mut plan = catalog
        .document
        .compile_layout(parsed.clone())
        .map_err(Error::new)?;
    for side in [&mut plan.blue, &mut plan.red] {
        side.techs.units.sort_unstable();
        side.energy_tower_skills.sort_unstable();
    }
    let (seed, layout) = compile_plan_with_units(&plan, &catalog.config.units, catalog)?;
    Ok((seed, layout, parsed.normalized()))
}

#[cfg(all(test, feature = "mechabellum-tests"))]
fn compile(bytes: &[u8], units: &UnitConfigs) -> Result<CompiledLayout> {
    let catalog = crate::SimulationCatalog::test_mechabellum();
    compile_deployment_with_units(
        mechcore_document::parse_embedded_yaml(bytes).map_err(Error::new)?,
        units,
        catalog,
        false,
    )
    .map(|(_, layout)| layout)
}

pub(crate) fn compile_deployment(
    layout: mechcore_document::Layout,
    catalog: &crate::SimulationCatalog,
    preview: bool,
) -> Result<(Option<i32>, CompiledLayout)> {
    compile_deployment_with_units(layout, &catalog.config.units, catalog, preview)
}

fn compile_deployment_with_units(
    layout: mechcore_document::Layout,
    units: &UnitConfigs,
    catalog: &crate::SimulationCatalog,
    preview: bool,
) -> Result<(Option<i32>, CompiledLayout)> {
    if layout.game_build != catalog.build() {
        return Err(Error::new(format!(
            "layout is written against game build {}, and simulation catalog is {}",
            layout.game_build,
            catalog.build()
        )));
    }
    let plan = if preview {
        catalog.document.compile_placement_layout(layout)
    } else {
        catalog.document.compile_layout(layout)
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
    let mut tower_levels = BTreeMap::new();
    let mut damage_rules = BTreeMap::new();
    let mut squad_links = BTreeMap::new();
    let mut unit_interceptors = BTreeMap::new();
    let mut behaviors = BTreeMap::new();
    let mut personal_shields = BTreeMap::new();
    let mut carried_shields = BTreeMap::new();
    let mut buff_triggers = BTreeMap::new();
    let mut buff_immunities = BTreeMap::new();
    let mut siege_modes = BTreeMap::new();
    let mut extra_skills = BTreeMap::new();
    let mut emp_tech_sources = BTreeMap::new();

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
                if !compiled.siege_modes.is_empty() {
                    siege_modes.insert(key, compiled.siege_modes);
                }
                if !compiled.extra_skills.is_empty() {
                    extra_skills.insert(key, compiled.extra_skills);
                }
                if !compiled.emp_tech_sources.is_empty() {
                    emp_tech_sources.insert(key, compiled.emp_tech_sources);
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

        for (ordinal, &position) in side.standing_shields.iter().enumerate() {
            if let Some(compiled) = refused.hold(
                catalog
                    .config
                    .powers
                    .compile_standing_shield(team, ordinal, position)
                    .map_err(|error| error.context(format!("side {name}"))),
            ) {
                standing_shields.push(compiled);
            }
        }
        let oil_ordinal_offset = side.standing_shields.len();
        for (ordinal, area) in side.standing_oil.iter().enumerate() {
            if let Some(compiled) = refused.hold(
                catalog
                    .config
                    .powers
                    .compile_standing_oil(team, oil_ordinal_offset + ordinal, area)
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
                    .powers
                    .compile_battle_skill(team, release_ordinal_offset + ordinal, skill)
                    .map_err(|error| error.context(format!("side {name}"))),
            ) {
                battle_skills.push(compiled);
            }
        }

        if let Some(levels) = refused.hold(tower_strengthen_levels(side)) {
            tower_levels.insert(team, levels);
        }
    }

    refused.settle()?;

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
            tower_levels,
            map_id: plan
                .map_id
                .unwrap_or_else(|| catalog.document.default_map_id()),
            damage_rules,
            squad_links,
            unit_interceptors,
            behaviors,
            personal_shields,
            carried_shields,
            buff_triggers,
            buff_immunities,
            siege_modes,
            extra_skills,
            emp_tech_sources,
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
    for &tech_id in &side.techs.units {
        let _ = refused.hold(
            catalog
                .modifiers
                .check_technology(tech_id)
                .map_err(|error| error.context(format!("side {side_name}"))),
        );
    }
}

fn tower_strengthen_levels(side: &SidePlan) -> Result<Vec<u8>> {
    side.tower_strengthen_levels
        .iter()
        .map(|level| {
            u8::try_from(*level)
                .map_err(|_| Error::new(format!("a tower strengthen level of {level}")))
        })
        .collect()
}

struct CompiledFormation {
    placement: Placement,
    traits: UnitRuntimeTraits,
    damage_rules: Vec<BoundDamageRule>,
    squad_links: Vec<BoundSquadLink>,
    unit_interceptors: Vec<BoundUnitInterceptor>,
    behaviors: Vec<BoundBehavior>,
    personal_shields: Vec<BoundPersonalShield>,
    carried_shields: Vec<BoundCarriedShield>,
    buff_triggers: Vec<BoundBuffTrigger>,
    buff_immunities: Vec<BoundBuffImmunity>,
    siege_modes: Vec<BoundSiegeMode>,
    extra_skills: Vec<crate::rules::ExtraSkillConfig>,
    emp_tech_sources: Vec<crate::modifier::EmpTechSource>,
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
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

    let mut corrections = Vec::new();
    let mut experience_rate = ExperienceRate::default();
    let mut unit_experience_rate = ExperienceRate::default();
    let mut traits = UnitRuntimeTraits::default();
    let mut damage_rules = Vec::new();
    let mut squad_links = Vec::new();
    let mut unit_interceptors = Vec::new();
    let mut behaviors = Vec::new();
    let mut personal_shields = Vec::new();
    let mut carried_shields = Vec::new();
    let mut buff_triggers = Vec::new();
    let mut buff_immunities = Vec::new();
    let mut siege_modes = Vec::new();
    let mut extra_skills = Vec::new();
    let mut emp_tech_sources = Vec::new();

    // Preserve exact overlay insertion order: specialists (incl. expanded
    // chain blueprints) -> unit technologies -> active worn equipments ->
    // facility actions -> allied-aura equipment corrections.
    let specialists_ok = refused.hold(
        catalog
            .modifiers
            .apply_specialists(
                &side.techs.officers,
                rules,
                level,
                &mut corrections,
                &mut experience_rate,
                &mut behaviors,
            )
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    let techs_ok = refused.hold(
        catalog
            .modifiers
            .apply_technologies(
                &side.techs.units,
                &formation.type_name,
                rules,
                level,
                &mut corrections,
                &mut unit_experience_rate,
                &mut traits,
                &mut damage_rules,
                &mut squad_links,
                &mut unit_interceptors,
                &mut behaviors,
                &mut personal_shields,
                &mut carried_shields,
                &mut buff_triggers,
                &mut buff_immunities,
                &mut siege_modes,
                &mut extra_skills,
                &mut emp_tech_sources,
            )
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    extra_skills.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.slot_id.cmp(&b.slot_id))
    });
    let equips_ok = refused.hold(
        catalog
            .modifiers
            .apply_equipments(
                &formation.equipment,
                same_type_count,
                rules,
                level,
                &mut corrections,
                &mut experience_rate,
                &mut traits,
                &mut damage_rules,
                &mut squad_links,
                &mut behaviors,
                &mut personal_shields,
                &mut carried_shields,
                &mut buff_triggers,
                &mut buff_immunities,
                &mut siege_modes,
            )
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    // Drop EMP refresh entries for single-source technologies superseded by
    // higher-priority equipment (personal shield, carried dome, or lifesteal).
    let equip_personal_shield = personal_shields
        .iter()
        .any(|s| s.source_kind == crate::modifier::RuleSourceKind::Equipment);
    let equip_carried_shield = carried_shields
        .iter()
        .any(|s| s.source_kind == crate::modifier::RuleSourceKind::Equipment);
    let equip_heal_attacker = damage_rules.iter().any(|r| {
        r.source_kind == crate::modifier::RuleSourceKind::Equipment
            && matches!(
                r.action,
                crate::modifier::BoundDamageAction::HealAttacker { .. }
            )
    });
    emp_tech_sources.retain(|src| match src.superseded_if {
        Some(crate::modifier::EmpSingleSourceKind::PersonalShield) => !equip_personal_shield,
        Some(crate::modifier::EmpSingleSourceKind::CarriedShield) => !equip_carried_shield,
        Some(crate::modifier::EmpSingleSourceKind::HealAttacker) => !equip_heal_attacker,
        None => true,
    });
    // Run registered hit callbacks in ascending order of their first source ID.
    damage_rules.sort_by_key(|rule| rule.source_id);
    buff_triggers.sort_by_key(|trigger| (trigger.source_id, trigger.declaration_index));
    if squad_links
        .iter()
        .filter(|link| matches!(link.mode, CompiledSquadLinkMode::ShareDamage))
        .count()
        > 1
    {
        refused.push(format!(
            "side {side_name} unit type {:?} binds multiple share_damage squad_link effects, which is not supported",
            formation.type_name
        ));
    }
    let actions_ok = refused.hold(
        catalog
            .modifiers
            .apply_facility_actions(
                &side.energy_tower_skills,
                rules,
                level,
                &mut corrections,
                &mut experience_rate,
            )
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    let extra_mods_ok = refused.hold(
        catalog
            .modifiers
            .apply_extra_skill_modifiers(
                &formation.type_name,
                rules,
                level,
                same_type_count,
                &formation.equipment,
                &side.energy_tower_skills,
                &side.techs.officers,
                &side.techs.units,
                &mut extra_skills,
            )
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    let related_ok = refused.hold(
        catalog
            .modifiers
            .apply_related_equipments(
                index,
                side_equipments,
                &formation.equipment,
                level,
                &mut corrections,
                &mut experience_rate,
            )
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    let stats_ok = if specialists_ok.is_some()
        && techs_ok.is_some()
        && equips_ok.is_some()
        && actions_ok.is_some()
        && extra_mods_ok.is_some()
        && related_ok.is_some()
    {
        refused.hold(
            traits
                .validate(rules)
                .and_then(|()| Stats::corrected(rules, level, &corrections))
                .and_then(|stats| {
                    stats.refuse_fieldless_corrections()?;
                    Ok(stats)
                })
                .map_err(|error| {
                    error.context(format!(
                        "side {side_name} unit type {:?}",
                        formation.type_name
                    ))
                }),
        )
    } else {
        None
    };

    let formation_index = refused.hold(formation.index.map_or_else(
        || {
            i32::try_from(index)
                .map_err(|_| Error::new("formation index exceeds the supported integer range"))
        },
        Ok,
    ));

    let (Some(()), Some(()), Some(_), Some(formation_index)) =
        (fired, fits, stats_ok, formation_index)
    else {
        return None;
    };

    let (world_x, world_z, rotation) = world_placement(&catalog.document, formation.position, team);
    Some(CompiledFormation {
        placement: Placement {
            team,
            unit_id: 0,
            formation_id: 0,
            formation_index,
            type_name: formation.type_name.clone(),
            world_x,
            world_z,
            record_origin: (formation.record_position.is_some()
                || formation.record_rotated.is_some())
            .then(|| {
                let (x, z, facing) = world_placement(
                    &catalog.document,
                    formation.record_position.unwrap_or(formation.position),
                    team,
                );
                (
                    x,
                    z,
                    facing,
                    formation.record_rotated.unwrap_or(formation.rotated),
                )
            }),
            rotation,
            rotated: formation.rotated,
            travelling: formation.travelling,
            level,
            exp: i64::from(formation.exp.unwrap_or(0)),
            experience_rate,
            unit_experience_rate,
            corrections,
        },
        traits,
        damage_rules,
        squad_links,
        unit_interceptors,
        behaviors,
        personal_shields,
        carried_shields,
        buff_triggers,
        buff_immunities,
        siege_modes,
        extra_skills,
        emp_tech_sources,
    })
}

/// Converts a side-local placement coordinate to world space (red mirrored
/// about the centre) and computes initial facing in millidegrees.
fn world_placement(
    document: &mechcore_document::CompiledCatalog,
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
        formation_rotation(document, position, team, world_x),
    )
}

/// A formation faces the enemy from its side's half, and the middle from a
/// flank: the world's left flank faces +x and its right flank -x.
fn formation_rotation(
    document: &mechcore_document::CompiledCatalog,
    position: mechcore_document::Position,
    team: u32,
    world_x: i64,
) -> i64 {
    match document.region_of(position) {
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

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;
    use crate::rules::{SimulationConfig, UnitDomain};

    const LAYOUT: &str = r"
kind: layout
round: 1
blue:
  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]
red:
  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]
";

    fn compile_default(value: &str) -> Result<CompiledLayout> {
        let config = SimulationConfig::load()?;
        compile(value.as_bytes(), &config.units)
    }

    #[test]
    fn compiles_side_local_positions_into_one_world() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let layout = compile_default(LAYOUT).unwrap();
        assert_eq!(layout.placements[0].world_z, -50);
        assert_eq!(layout.placements[1].world_z, 50);
        assert_eq!(layout.placements[1].rotation, 180_000);
        assert_eq!(layout.placements[0].unit_id, 0);
        assert_eq!(layout.placements[1].unit_id, 0);
        assert_eq!(layout.placements[0].formation_index, 0);
    }

    #[test]
    fn formation_index_is_the_stated_unit_index_across_a_gap() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
            "units:\n      - {name: arclight, index: 0, position: {x: 20, y: -100}}\n      - {name: rhino, index: 5, position: {x: -15, y: -105}}",
        );
        let layout = compile_default(&value).unwrap();
        assert_eq!(layout.placements[1].type_name, "rhino");
        assert_eq!(layout.placements[1].formation_index, 5);
    }

    #[test]
    fn formation_index_preserves_declaration_order_before_seeded_generation() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
            "units:\n      - {name: arclight, index: 0, position: {x: 20, y: -100}}\n      - {name: rhino, index: 1, position: {x: -15, y: -105}}",
        );
        let layout = compile_default(&value).unwrap();
        assert_eq!(layout.placements.len(), 3);
        assert_eq!(layout.placements[0].type_name, "arclight");
        assert_eq!(layout.placements[0].formation_index, 0);
        assert_eq!(layout.placements[1].type_name, "rhino");
        assert_eq!(layout.placements[1].formation_index, 1);
        assert_eq!(layout.placements[2].formation_index, 0);
        assert!(
            layout
                .placements
                .iter()
                .all(|placement| placement.unit_id == 0 && placement.formation_id == 0)
        );
    }

    /// Economy-only specialists write no overlays, combat specialists and chain
    /// blueprints apply stat modifiers, `advanced_missile_device` /
    /// `advanced_shield_device` scale contraptions, and `berserk_rhino` binds
    /// an L3 kill-scaling behavior onto Rhinos only.
    #[test]
    fn specialists_and_chain_blueprints_compile_while_contraption_specialists_refuse() {
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let _scope = mechcore_document::CompiledCatalog::enter_scope(&catalog.document);
        // All 105 specialists (42 economy + 60 combat + advanced_missile_device
        // + advanced_shield_device + berserk_rhino) + 4 chain facility upgrades.
        assert_eq!(catalog.modifiers.supported_specialists().len(), 109);

        for noop in ["supply_specialist", "equipment_expansion"] {
            let value = LAYOUT.replace(
                "blue:\n  units:",
                &format!("blue:\n  officers: [{noop}]\n  units:"),
            );
            let layout = compile_default(&value).unwrap();
            assert_eq!(layout.placements[0].corrections.as_slice(), []);
        }

        let combat = LAYOUT.replace(
            "blue:\n  units:",
            "blue:\n  officers: [advanced_offensive_tactics]\n  blueprints: [attack_enhancement]\n  units:",
        );
        let layout = compile_default(&combat).unwrap();
        assert_eq!(layout.placements[0].corrections.len(), 2);

        let missile_boost = LAYOUT.replace(
            "blue:\n  units:",
            "blue:\n  officers: [advanced_missile_device]\n  contraptions: [{name: missile, index: 0, position: {x: 0, y: -100}}]\n  units:",
        );
        let boosted = compile_default(&missile_boost).unwrap();
        assert_eq!(boosted.missiles.len(), 1);
        assert_eq!(boosted.missiles[0].damage, 15_000);

        let shield_spec = LAYOUT.replace(
            "blue:\n  units:",
            "blue:\n  officers: [advanced_shield_device]\n  contraptions: [{name: shield, index: 1, position: {x: 0, y: -80}}]\n  units:",
        );
        let layout = compile_default(&shield_spec).unwrap();
        assert_eq!(layout.shield_contraptions.len(), 1);
        assert_eq!(layout.shield_contraptions[0].energy, 55_999);

        let berserk_rhino = LAYOUT
            .replace(
                "blue:\n  units:",
                "blue:\n  officers: [berserk_rhino]\n  units:",
            )
            .replace(
                "{name: marksman, index: 0, position: {x: 0, y: -50}}",
                "{name: rhino, index: 0, position: {x: 5, y: -55}}",
            );
        let berserk_layout = compile_default(&berserk_rhino).unwrap();
        assert_eq!(berserk_layout.behaviors[&(0, 0)].len(), 1);
    }

    /// A pure-stat technology writes corrections onto the unit that researched
    /// it and onto nothing else.
    #[test]
    fn a_technology_writes_onto_the_unit_that_researched_it() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
            "techs: {marksman: [range_enhancement]}\n  units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
        );
        let layout = compile_default(&value).unwrap();
        let blue = &layout.placements[0];
        assert_eq!(blue.type_name, "marksman");
        assert_eq!(blue.corrections.len(), 1);
        assert_eq!(blue.corrections[0].0, Channel::Skill);
        assert_eq!(layout.placements[1].corrections.as_slice(), []);
    }

    #[test]
    fn compiles_multi_member_formations_as_one_deployment_placement() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "{name: marksman, index: 0, position: {x: 0, y: -50}}",
            "{name: crawler, index: 0, position: {x: 5, y: -50}}",
        );
        let layout = compile_default(&value).unwrap();
        assert_eq!(layout.placements.len(), 2);
        assert_eq!(layout.placements[0].type_name, "crawler");
    }

    #[test]
    fn rotated_formation_swaps_config_footprint_without_rotating_unit_facing() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "{name: arclight, index: 0, position: {x: 0, y: -50}}",
            "{name: crawler, index: 0, rotated: true, position: {x: 0, y: -105}}",
        );
        let layout = compile_default(&value).unwrap();
        let red = &layout.placements[1];

        assert!(red.rotated);
        assert_eq!((red.world_x, red.world_z), (0, 105));
        assert_eq!(red.rotation, 180_000);
    }

    fn stats_differ(base: &Stats, modified: &Stats, rules: &crate::rules::UnitConfig) -> bool {
        modified.max_life() != base.max_life()
            || modified.flat_armor(false) != base.flat_armor(false)
            || modified.move_speed_q32() != base.move_speed_q32()
            || modified.attack_damage_against(UnitDomain::Ground)
                != base.attack_damage_against(UnitDomain::Ground)
            || modified.attack_damage_against(UnitDomain::Air)
                != base.attack_damage_against(UnitDomain::Air)
            || modified.attack_range_against(UnitDomain::Ground)
                != base.attack_range_against(UnitDomain::Ground)
            || modified.attack_range_against(UnitDomain::Air)
                != base.attack_range_against(UnitDomain::Air)
            || modified.attack_interval_q32() != base.attack_interval_q32()
            || modified.splash_radius() != base.splash_radius()
            || modified.min_range_add() != base.min_range_add()
            || modified.projectile_speed_add() != base.projectile_speed_add()
            || modified.projectile_burst_add() != base.projectile_burst_add()
            || modified.projectile_life_rate() != base.projectile_life_rate()
            || modified.score_offset() != base.score_offset()
            || modified.targets(rules.attack.targets) != base.targets(rules.attack.targets)
            || modified.lock_target(rules.attack.lock_target, rules.attack.lock_target)
                != base.lock_target(rules.attack.lock_target, rules.attack.lock_target)
            || modified.ground_fire_stats(false) != base.ground_fire_stats(false)
    }

    /// Every one of the 217 supported unit technologies (73 Phase 3, 25 Track 4B,
    /// 26 Track 4A, 11 Track 5A, 4 Track 5B, 15 Track 6B, 25 Track 6A, 2
    /// Track 6A+6B, 11 Track 6C, and 25 Track 7A) compiles cleanly, modifies
    /// derived stats, exp rate, runtime traits, reactive damage rules, squad
    /// links, unit interceptors, shields, buffs, siege stances, extra skills,
    /// or behaviors, and runs a deterministic combat simulation without error.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn all_supported_unit_technologies_compile_and_modify_stats() {
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let _scope = mechcore_document::CompiledCatalog::enter_scope(&catalog.document);

        let supported = catalog.modifiers.supported_technologies();
        assert_eq!(
            supported.len(),
            217,
            "expected 73 Phase 3 + 25 Track 4B + 26 Track 4A + 11 Track 5A + 4 Track 5B + 15 Track 6B + 25 Track 6A + 2 Track 6A+6B + 11 Track 6C + 25 Track 7A technologies"
        );
        let high_explosive_count = supported
            .iter()
            .filter(|&&(_, _, tech_slug)| tech_slug == "high_explosive_ammo")
            .count();
        assert_eq!(high_explosive_count, 8);

        for (tech_id, unit_slug, tech_slug) in supported {
            let rules = catalog
                .config
                .units
                .get(unit_slug)
                .unwrap_or_else(|| panic!("missing unit config for {unit_slug}"));
            let base = Stats::of(rules).unwrap();
            let (
                mut corrections,
                mut unit_exp,
                mut traits,
                mut damage_rules,
                mut squad_links,
                mut unit_interceptors,
                mut behaviors,
                mut personal_shields,
                mut carried_shields,
                mut buff_triggers,
                mut buff_immunities,
                mut siege_modes,
                mut extra_skills,
            ) = (
                Vec::new(),
                ExperienceRate::default(),
                UnitRuntimeTraits::default(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
                Vec::new(),
            );
            catalog
                .modifiers
                .apply_technologies(
                    &[tech_id],
                    unit_slug,
                    rules,
                    1,
                    &mut corrections,
                    &mut unit_exp,
                    &mut traits,
                    &mut damage_rules,
                    &mut squad_links,
                    &mut unit_interceptors,
                    &mut behaviors,
                    &mut personal_shields,
                    &mut carried_shields,
                    &mut buff_triggers,
                    &mut buff_immunities,
                    &mut siege_modes,
                    &mut extra_skills,
                    &mut Vec::new(),
                )
                .unwrap_or_else(|err| panic!("{unit_slug}.{tech_slug} failed to apply: {err}"));
            traits
                .validate(rules)
                .unwrap_or_else(|err| panic!("{unit_slug}.{tech_slug} invalid traits: {err}"));

            let modified = Stats::corrected(rules, 1, &corrections)
                .unwrap_or_else(|err| panic!("{unit_slug}.{tech_slug} invalid stats: {err}"));
            let changed = stats_differ(&base, &modified, rules)
                || unit_exp != ExperienceRate::default()
                || !traits.is_empty()
                || !damage_rules.is_empty()
                || !squad_links.is_empty()
                || !unit_interceptors.is_empty()
                || !behaviors.is_empty()
                || !personal_shields.is_empty()
                || !carried_shields.is_empty()
                || !buff_triggers.is_empty()
                || !buff_immunities.is_empty()
                || !siege_modes.is_empty()
                || !extra_skills.is_empty();
            assert!(
                changed,
                "{unit_slug}.{tech_slug} did not change any derived stat, exp rate, trait, rule, link, interceptor, shield, buff, siege, extra skill, or behavior"
            );

            // Also verify level-2 per-level curves stay valid.
            let mut lv2_corrections = Vec::new();
            catalog
                .modifiers
                .apply_technologies(
                    &[tech_id],
                    unit_slug,
                    rules,
                    2,
                    &mut lv2_corrections,
                    &mut ExperienceRate::default(),
                    &mut UnitRuntimeTraits::default(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut Vec::new(),
                )
                .unwrap();
            let _ = Stats::corrected(rules, 2, &lv2_corrections).unwrap();
        }

        // End-to-end deterministic simulation spot-check across representative
        // stat categories: range, per-level curve, splash, move speed + interval,
        // projectile life, and experience rate.
        for (unit, tech) in [
            ("marksman", "range_enhancement"),
            ("marksman", "elite_marksman"),
            ("mustang", "high_explosive_ammo"),
            ("rhino", "mechanical_rage"),
            ("stormcaller", "heavy_missile"),
            ("vortex", "machine_learning"),
        ] {
            spot_check_unit_tech_simulation(catalog, unit, tech);
        }
    }

    fn spot_check_unit_tech_simulation(catalog: &crate::SimulationCatalog, unit: &str, tech: &str) {
        let (width, depth) = catalog
            .config
            .units
            .get(unit)
            .unwrap()
            .formation_footprint_meters()
            .unwrap();
        let pos_x = if (width / 10) % 2 != 0 { 5 } else { 0 };
        let pos_y = if (depth / 10) % 2 != 0 { -65 } else { -60 };
        let yaml = format!(
            "kind: layout\nround: 1\nseed: 4242\nblue:\n  techs: {{{unit}: [{tech}]}}\n  units: [{{name: {unit}, index: 0, position: {{x: {pos_x}, y: {pos_y}}}}}]\nred:\n  units: [{{name: arclight, index: 0, position: {{x: 0, y: -50}}}}]\n"
        );
        let parsed = mechcore_document::parse_yaml(yaml.as_bytes()).unwrap();
        let result = crate::simulate(
            catalog,
            &parsed,
            crate::Record::Hash,
            &crate::SimulationOptions::default(),
        )
        .unwrap_or_else(|err| panic!("{unit}.{tech} failed to simulate: {err}"));
        assert!(result.steps > 0, "{unit}.{tech} produced zero steps");
    }

    /// Every one of the 25 supported equipments (15 Phase 3, `anti_air_radar`,
    /// `absorption_module`, 3 Track 5A shields/barriers, 2 Track 6B behavior
    /// equipments, and 3 Track 6A anti-buff/photon equipments) compiles cleanly
    /// and simulates deterministically.
    #[test]
    fn all_supported_equipments_compile_modify_stats_and_simulate() {
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let _scope = mechcore_document::CompiledCatalog::enter_scope(&catalog.document);

        let supported = catalog.modifiers.supported_equipments();
        assert_eq!(
            supported.len(),
            25,
            "expected 15 Phase 3 + 1 Track 4B + 1 Track 4A + 3 Track 5A + 2 Track 6B + 3 Track 6A equipments"
        );

        let arclight = catalog.config.units.get("arclight").unwrap();
        let fortress = catalog.config.units.get("fortress").unwrap();

        for (equip_id, slug) in supported {
            let (unit_slug, unit) = if matches!(slug, "barrier" | "regeneration_barrier") {
                ("fortress", fortress)
            } else {
                ("arclight", arclight)
            };
            let base = Stats::of(unit).unwrap();
            let mut corrections = Vec::new();
            let mut exp_rate = ExperienceRate::default();
            let mut traits = UnitRuntimeTraits::default();
            let mut behaviors = Vec::new();
            let mut personal_shields = Vec::new();
            let mut carried_shields = Vec::new();
            let mut buff_triggers = Vec::new();
            let mut buff_immunities = Vec::new();
            let mut siege_modes = Vec::new();
            catalog
                .modifiers
                .apply_equipments(
                    &[equip_id],
                    1,
                    unit,
                    1,
                    &mut corrections,
                    &mut exp_rate,
                    &mut traits,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    &mut behaviors,
                    &mut personal_shields,
                    &mut carried_shields,
                    &mut buff_triggers,
                    &mut buff_immunities,
                    &mut siege_modes,
                )
                .unwrap_or_else(|err| panic!("equipment {slug} failed to apply: {err}"));
            let modified = Stats::corrected(unit, 1, &corrections)
                .unwrap_or_else(|err| panic!("equipment {slug} invalid stats: {err}"));
            let changed = modified.max_life() != base.max_life()
                || modified.move_speed_q32() != base.move_speed_q32()
                || modified.attack_damage_against(UnitDomain::Ground)
                    != base.attack_damage_against(UnitDomain::Ground)
                || modified.attack_range_against(UnitDomain::Ground)
                    != base.attack_range_against(UnitDomain::Ground)
                || modified.splash_radius() != base.splash_radius()
                || modified.targets(unit.attack.targets) != base.targets(unit.attack.targets)
                || !behaviors.is_empty()
                || !personal_shields.is_empty()
                || !carried_shields.is_empty()
                || !buff_triggers.is_empty()
                || !buff_immunities.is_empty()
                || !siege_modes.is_empty();
            assert_eq!(
                changed,
                slug != "deployment_module",
                "unexpected stat change for equipment {slug}"
            );

            let pos_y = if unit_slug == "fortress" { -70 } else { -50 };
            let yaml = format!(
                "kind: layout\nround: 1\nseed: 4242\nblue:\n  units: [{{name: {unit_slug}, index: 0, position: {{x: 0, y: {pos_y}}}, equipments: [{slug}]}}]\nred:\n  units: [{{name: arclight, index: 0, position: {{x: 0, y: -50}}}}]\n"
            );
            let parsed = mechcore_document::parse_yaml(yaml.as_bytes()).unwrap();
            let result = crate::simulate(
                catalog,
                &parsed,
                crate::Record::Hash,
                &crate::SimulationOptions::default(),
            )
            .unwrap_or_else(|err| panic!("equipment {slug} failed to simulate: {err}"));
            assert!(result.steps > 0, "equipment {slug} produced zero steps");
        }
    }

    /// Deferred features fail closed cleanly before combat starts.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn deferred_features_fail_closed() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let cases = [
            (
                "support_power",
                LAYOUT.replace(
                    "blue:\n  units:",
                    "blue:\n  battle_skills: [{name: rhino_assault, positions: [{x: 0, y: -100}]}]\n  units:",
                ),
            ),
            (
                "waypoint_power",
                LAYOUT.replace(
                    "blue:\n  units:",
                    "blue:\n  battle_skills: [{name: mobile_beacon, positions: [{x: 0, y: -100}, {x: 0, y: 0}, {x: 0, y: 100}]}]\n  units:",
                ),
            ),
            (
                "deferred_summon_tech",
                LAYOUT.replace(
                    "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
                    "techs: {fortress: [fang_production]}\n  units: [{name: fortress, index: 0, position: {x: 0, y: -70}}]",
                ),
            ),
            (
                "extra_skill_slot_tech",
                LAYOUT.replace(
                    "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
                    "techs: {abyss: [dark_companion]}\n  units: [{name: abyss, index: 0, position: {x: 5, y: -145}}]",
                ),
            ),
            (
                "deferred_equipment_tank_production_line",
                LAYOUT.replace(
                    "{name: marksman, index: 0, position: {x: 0, y: -50}}",
                    "{name: fortress, index: 0, position: {x: 0, y: -70}, equipments: [tank_production_line]}",
                ),
            ),
            (
                "deferred_equipment_production_line",
                LAYOUT.replace(
                    "{name: marksman, index: 0, position: {x: 0, y: -50}}",
                    "{name: fortress, index: 0, position: {x: 0, y: -70}, equipments: [mustang_production_line]}",
                ),
            ),
        ];

        for (label, yaml) in cases {
            assert!(
                compile_default(&yaml).is_err(),
                "expected deferred feature {label} to fail closed"
            );
        }
    }

    /// All 5 `packs/mechabellum` facility actions compile cleanly (3 economy
    /// no-ops + 2 fight-visible stat modifiers); `enhanced_range` reaches ranged
    /// units including all 4 grouped Wraith slots while leaving melee Rhino
    /// untouched, and `high_mobility` reaches every unit.
    #[test]
    fn facility_actions_compile_filter_and_apply_across_all_grouped_slots() {
        use mechcore_mcfr::Recording;

        let catalog = crate::SimulationCatalog::test_mechabellum();
        let _scope = mechcore_document::CompiledCatalog::enter_scope(&catalog.document);

        let supported = catalog.modifiers.supported_facility_actions();
        assert_eq!(supported.len(), 5, "expected all 5 facility actions");
        let fight_visible = supported.iter().filter(|&&(_, _, visible)| visible).count();
        assert_eq!(
            fight_visible, 2,
            "expected 2 fight-visible facility actions"
        );

        let range_id = catalog.document.ids.facility_actions["enhanced_range"];
        let speed_id = catalog.document.ids.facility_actions["high_mobility"];
        let both = [range_id, speed_id];

        let marksman = catalog.config.units.get("marksman").unwrap();
        let mut entries = Vec::new();
        let mut exp = ExperienceRate::default();
        catalog
            .modifiers
            .apply_facility_actions(&both, marksman, 1, &mut entries, &mut exp)
            .unwrap();
        let buffed_marksman = Stats::corrected(marksman, 1, &entries).unwrap();
        assert_eq!(
            buffed_marksman.attack_range_against(UnitDomain::Ground),
            155_000
        );
        assert_eq!(buffed_marksman.move_speed_q32(), 11_i64 << 32);

        let rhino = catalog.config.units.get("rhino").unwrap();
        let plain_rhino = Stats::of(rhino).unwrap();
        entries.clear();
        catalog
            .modifiers
            .apply_facility_actions(&both, rhino, 1, &mut entries, &mut exp)
            .unwrap();
        let buffed_rhino = Stats::corrected(rhino, 1, &entries).unwrap();
        assert_eq!(
            buffed_rhino.attack_range_against(UnitDomain::Ground),
            plain_rhino.attack_range_against(UnitDomain::Ground)
        );
        assert_eq!(
            buffed_rhino.move_speed_q32(),
            plain_rhino.move_speed_q32() + (3_i64 << 32)
        );

        // Verify grouped Wraith slots all receive +15m range and +3m/s speed in S(0).
        let base_yaml = "kind: layout\nround: 1\nseed: 4242\nblue:\n  units: [{name: wraith, index: 0, position: {x: 5, y: -65}}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -60}}]\n";
        let buffed_yaml = base_yaml.replace(
            "blue:\n  units:",
            "blue:\n  energy_tower_skills: [enhanced_range, high_mobility]\n  units:",
        );
        let base_rec = crate::simulate(
            catalog,
            &mechcore_document::parse_yaml(base_yaml.as_bytes()).unwrap(),
            crate::Record::Memory,
            &crate::SimulationOptions::default(),
        )
        .unwrap()
        .recording
        .unwrap();
        let buffed_rec = crate::simulate(
            catalog,
            &mechcore_document::parse_yaml(buffed_yaml.as_bytes()).unwrap(),
            crate::Record::Memory,
            &crate::SimulationOptions::default(),
        )
        .unwrap()
        .recording
        .unwrap();

        let base_s0 = base_rec.state(0).unwrap();
        let base_wraith = base_s0.live_units.iter().find(|u| u.team_id == 0).unwrap();
        let buffed_s0 = buffed_rec.state(0).unwrap();
        let buffed_wraith = buffed_s0
            .live_units
            .iter()
            .find(|u| u.team_id == 0)
            .unwrap();
        assert_eq!(buffed_wraith.skills.len(), 4);
        assert_eq!(
            buffed_wraith.move_speed,
            base_wraith.move_speed + (3_i64 << 32)
        );
        for (base_slot, buffed_slot) in base_wraith.skills.iter().zip(&buffed_wraith.skills) {
            let base_range = base_slot.enabled.as_ref().unwrap().attack_range;
            let buffed_range = buffed_slot.enabled.as_ref().unwrap().attack_range;
            assert_eq!(buffed_range, base_range + (15_i64 << 32));
        }
    }

    #[test]
    fn travelling_formation_compiles_and_combines_with_facility_actions() {
        let catalog = crate::SimulationCatalog::test_mechabellum();
        let _scope = mechcore_document::CompiledCatalog::enter_scope(&catalog.document);

        let yaml = "kind: layout\nround: 2\nseed: 4242\nblue:\n  energy_tower_skills: [enhanced_range, high_mobility]\n  units: [{name: marksman, index: 0, position: {x: -330, y: 150}, travelling: true}]\nred:\n  units: [{name: arclight, index: 0, position: {x: 0, y: -50}}]\n";
        let layout = compile_default(yaml).unwrap();
        assert!(layout.placements[0].travelling);
        assert!(!layout.placements[1].travelling);

        let result = crate::simulate(
            catalog,
            &mechcore_document::parse_yaml(yaml.as_bytes()).unwrap(),
            crate::Record::Hash,
            &crate::SimulationOptions::default(),
        )
        .unwrap();
        assert!(result.steps > 161);
    }

    #[test]
    fn historical_pose_defaults_each_component_independently() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "{name: arclight, index: 0, position: {x: 0, y: -50}}",
            "{name: typhoon, index: 0, position: {x: 0, y: -100}, rotated: true, recordRotated: false}",
        );
        let layout = compile_default(&value).unwrap();
        assert_eq!(
            layout.placements[1].record_origin,
            Some((0, 100, 180_000, false))
        );
        let value = value.replace("recordRotated: false", "recordPosition: {x: 40, y: -100}");
        let layout = compile_default(&value).unwrap();
        assert_eq!(
            layout.placements[1].record_origin,
            Some((-40, 100, 180_000, true))
        );
    }
}
