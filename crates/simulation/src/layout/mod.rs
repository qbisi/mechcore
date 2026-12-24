use mechcore_document::{NativeFormation, SidePlan};

mod commander_skills;
mod constructions;
mod contraptions;

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, ExperienceRate, Index, Stats},
    modifier::{
        AutoRecovery, BuffSource, CarriedShield, DeadLine, DeadSummon, EQUIPMENT_SOURCE,
        EffectProvider, EnergyShield, EnergyTowerSkillEffects, EquipmentAirAttack,
        EquipmentEffects, LifeSteal, MainSkill, MechGroup, MoveAbilityAttack, OfficerEffects,
        ProductionLine, ReactiveArmor, SecondaryDamage, SingleSources, SweepIntensify,
        TECHNOLOGY_SOURCE, TechnologyEffects, UnitInterception, current_source,
    },
    rules::{ExtraWeaponConfig, UnitConfig, UnitConfigs, UnitDomain},
};
pub(crate) use commander_skills::CommanderSkillEffects;
pub(crate) use commander_skills::ticks as terrain_ticks;
pub(crate) use commander_skills::{
    ItemBuff, Scatter, SkillBuff, SkillEffect, SkillRelease, StandingOil, SubEffect, Summon,
    TerrainEffect, TerrainKind, TerrainSpec, buff_item_terrain, item_skill_buff, technology_buff,
};
pub(crate) use constructions::{ConstructionBuilding, Constructions};
pub(crate) use contraptions::Contraptions;
pub(crate) use contraptions::ShieldKind;
pub(crate) use contraptions::{
    InterceptNumbers, Interception, InterceptorBuilding, MissileMine, MissileShot, ShieldPlacement,
};

#[derive(Debug, Clone)]
pub(crate) struct Placement {
    pub(crate) team: u32,
    pub(crate) unit_id: u64,
    pub(crate) formation_id: u64,
    /// The native side-local `UnitIndex`, which seeds the formation's layout
    /// stream: the document's `index`, which a sold unit leaves a gap in,
    /// and the declaration order only for a document that states none.
    pub(crate) formation_index: i32,
    pub(crate) type_name: String,
    pub(crate) world_x: i64,
    pub(crate) record_origin: Option<(i64, i64, i64, bool)>,
    pub(crate) world_z: i64,
    pub(crate) rotation: i64,
    pub(crate) rotated: bool,
    /// The formation's level, 1 to 9: its `IMechLevelData` rating.
    pub(crate) level: i64,
    /// The experience the formation brings into the fight, whole: the
    /// layout's `exp` within its level, 0 when it has none.
    pub(crate) exp: i64,
    /// The rate its side's officers put on what its formation gains.
    pub(crate) experience_rate: ExperienceRate,
    /// The rate its technologies put on what it gains: the unit's own
    /// `MechDataChangeFloatRate.ExpChangeRate`.
    pub(crate) unit_experience_rate: ExperienceRate,
    /// What its side's loadout and its equipment hand it: the copy of its
    /// side's `FightEffectMananger` for its type that it is created with
    /// (`TeamFightEffectManager.CreateMechUnitEffectMananger`), with its
    /// equipment's sources added.
    pub(crate) effects: UnitEffects,
    /// The production lines its equipment, its technologies and its extra
    /// weapons make it run, in the order they reach it: one
    /// `SupportUnitCreator` each, whose sources `EffectProvider.Sort` keeps
    /// in the order they came, every one of the same priority.
    pub(crate) productions: Vec<Production>,
    /// Whether it opens the fight travelling: a unit deployed into an ambush
    /// zone, which `SuperDeploymentSystem` holds until its side arrives.
    pub(crate) travelling: bool,
    /// The line its technology runs once each time it begins to surface,
    /// and what it makes (`MoveAbilitySummonTech`).
    pub(crate) surfacing: Option<Production>,
}

/// An extra weapon a unit's technology adds, and the fire its hit leaves.
#[derive(Debug, Clone)]
pub(crate) struct ExtraWeapon {
    pub(crate) rules: ExtraWeaponConfig,
    /// The terrain its hit leaves: a fire or an oil.
    pub(crate) terrain: Option<TerrainSpec>,
    /// The buff its hit writes on what it struck.
    pub(crate) buff: Option<SkillBuff>,
    /// The fire an explosion skill's unit's death leaves.
    pub(crate) dead_fire: Option<TerrainSpec>,
    /// Whether its skills join the main skill's group: a grouped row on a
    /// unit whose main skill is grouped (`FightSkillFactory.PrepareGroupedSkill`).
    pub(crate) joins_main_group: bool,
    /// What its own `DataSet` holds, for a skill without a damage rate: the
    /// skill corrections of the equipment and Energy Tower skills that reach
    /// it. A skill with a damage rate holds the main skill's.
    pub(crate) skill_corrections: Vec<Entry>,
}

/// A production line a unit runs, with what it makes resolved: the unit's
/// description and what its side's officers, technologies and Energy Tower
/// skills write onto that type, as `FightEffectSystem` registers them for a
/// unit of it deployed with no equipment.
#[derive(Debug, Clone)]
pub(crate) struct Production {
    pub(crate) line: ProductionLine,
    pub(crate) rules: UnitConfig,
    /// What its side's loadout hands what it makes, the line's own
    /// corrections among them.
    pub(crate) effects: UnitEffects,
    /// The lines what it makes runs of its own, as it joins.
    pub(crate) productions: Vec<Production>,
}

/// A line's make as each side describes it, keyed by side, source and level.
/// An unread other-side loadout is refused only if control makes it reachable.
pub(crate) type ProductionProfiles =
    BTreeMap<(u32, i32, i64), std::result::Result<Production, String>>;

#[derive(Debug, Clone)]
pub(crate) struct CompiledLayout {
    pub(crate) round: u32,
    pub(crate) placements: Vec<Placement>,
    /// The buildings this layout's constructions put on the board, both sides
    /// together. One `constructions` entry answers several of them, and the
    /// fight sees buildings rather than constructions, so the placement they
    /// came from is not carried past here.
    pub(crate) constructions: Vec<ConstructionBuilding>,
    /// The interceptors both sides release, each side's in the order its
    /// layout lists them.
    pub(crate) interceptors: Vec<InterceptorBuilding>,
    /// The missiles both sides release, each side's in the order its layout
    /// lists them.
    pub(crate) missiles: Vec<MissileMine>,
    /// The shields both sides release, each side's in the order its layout
    /// lists them.
    pub(crate) shields: Vec<ShieldPlacement>,
    /// The battle skills both sides release, each side's in the order its
    /// layout lists them.
    pub(crate) battle_skills: Vec<SkillRelease>,
    pub(crate) skills: Vec<mechcore_mcfr::SkillIdentity>,
    /// The oil earlier rounds left, blue's and then red's, each side's in the
    /// order its layout lists them.
    pub(crate) standing_oil: Vec<StandingOil>,
    /// The formations each side carried into the round, by side and layout
    /// index: its units whose source is `legacy`.
    pub(crate) legacy: BTreeSet<(u32, i32)>,
    /// The formations an officer delivered as the round opened, by side and
    /// layout index: its units whose source is `delivered`.
    pub(crate) delivered: BTreeSet<(u32, i32)>,
    /// Each side's `superDeploymentTimeChangeRate`, Q32.32, where an officer
    /// sets one.
    pub(crate) travel_time_rates: BTreeMap<u32, i64>,
    /// Each side's tower strengthen levels, in the order the side's towers
    /// stand in the map; a side that strengthened none has none.
    pub(crate) tower_levels: BTreeMap<u32, Vec<u8>>,
    /// The map the fight is on: the layout's, or the Training Ground's when
    /// it names none, as a layout replay loads it.
    pub(crate) map_id: i32,
    /// What each side's buffs and technologies make a unit summon as it
    /// dies, by side, the summoned unit's type id and its level
    /// ([`compile_death_summons`]).
    pub(crate) death_summons: BTreeMap<(u32, u32, i64), DeathSummon>,
    /// Why a side could not describe a summon of the other side's units,
    /// which only a control hands it: refused when one is made, not before.
    pub(crate) taken_summon_refusals: BTreeMap<u32, String>,
    pub(crate) production_profiles: ProductionProfiles,
}

/// A unit a side's buff makes a dying unit summon: its description, and its
/// placement but for where it stands and who it is.
#[derive(Debug, Clone)]
pub(crate) struct DeathSummon {
    pub(crate) rules: UnitConfig,
    pub(crate) placement: Placement,
}

/// The unit type a technology makes its unit summon where it dies, how many,
/// and at what level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeadSummonOnDeath {
    pub(crate) unit_type_id: u32,
    pub(crate) count: u32,
    pub(crate) level: i64,
}

impl CompiledLayout {
    /// A layout of units and nothing else, which is what a kernel test builds.
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(crate) fn of_units(round: u32, placements: Vec<Placement>) -> Self {
        Self {
            round,
            placements,
            constructions: Vec::new(),
            interceptors: Vec::new(),
            missiles: Vec::new(),
            shields: Vec::new(),
            battle_skills: Vec::new(),
            skills: Vec::new(),
            standing_oil: Vec::new(),
            legacy: BTreeSet::new(),
            delivered: BTreeSet::new(),
            travel_time_rates: BTreeMap::new(),
            tower_levels: BTreeMap::new(),
            map_id: mechcore_document::layout::DEFAULT_MAP_ID,
            death_summons: BTreeMap::new(),
            taken_summon_refusals: BTreeMap::new(),
            production_profiles: BTreeMap::new(),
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
        for area in &mut side.standing_oil {
            area.normalize_grid_rows();
        }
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

/// The tables a side's corrections are read from.
///
/// One per source of an `ICommonMechDataChangeDataSource`: officers,
/// technologies, equipment and the energy tower's skills; and the battle
/// skills', whose `Config` fire an extra weapon's fire deals.
struct Loadouts<'a> {
    document: &'a mechcore_document::CompiledCatalog,
    officers: &'a OfficerEffects,
    technologies: &'a TechnologyEffects,
    equipment: &'a EquipmentEffects,
    energy_tower: &'a EnergyTowerSkillEffects,
    skill_effects: &'a CommanderSkillEffects,
}

impl<'a> Loadouts<'a> {
    fn from_catalog(catalog: &'a crate::SimulationCatalog) -> Self {
        Self {
            document: &catalog.document,
            officers: &catalog.officers,
            technologies: &catalog.technologies,
            equipment: &catalog.equipment,
            energy_tower: &catalog.energy_tower,
            skill_effects: &catalog.commander_skills,
        }
    }
}

/// Everything a layout is refused for, gathered rather than stopped at.
///
/// A caller wants to know how far a deployment is from being fought, not its
/// first step, so compiling goes on past a refusal and names every one. The
/// same refusal is named once: an officer the build cannot compose refuses
/// every formation it would reach with the same words.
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

    /// The value, or nothing with its refusal kept.
    fn hold<T>(&mut self, result: Result<T>) -> Option<T> {
        result.map_err(|error| self.keep(error)).ok()
    }

    /// Whether anything was refused, and if so every refusal as one error,
    /// each raised where it was.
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

/// Both sides' formations of one source, by side and layout index.
fn formations_of(
    sides: &[(&str, u32, &SidePlan); 2],
    source: mechcore_document::UnitSource,
) -> BTreeSet<(u32, i32)> {
    sides
        .iter()
        .flat_map(|(_, team, side)| {
            side.units
                .iter()
                .filter(move |unit| unit.source == source)
                .filter_map(move |unit| unit.index.map(|index| (*team, index)))
        })
        .collect()
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(crate) fn compile_with_seed(
    bytes: &[u8],
    catalog: &crate::SimulationCatalog,
) -> Result<(Option<i32>, CompiledLayout)> {
    compile_deployment(
        mechcore_document::parse_embedded_yaml(bytes).map_err(Error::new)?,
        catalog,
        false,
    )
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

#[allow(
    clippy::too_many_lines,
    reason = "compiles each admitted layout component through its existing owner"
)]
fn compile_plan_with_units(
    plan: &mechcore_document::Plan,
    units: &UnitConfigs,
    catalog: &crate::SimulationCatalog,
) -> Result<(Option<i32>, CompiledLayout)> {
    let loadouts = Loadouts::from_catalog(catalog);
    let table = &catalog.constructions;
    let contraptions = &catalog.contraptions;
    let skill_effects = loadouts.skill_effects;

    // Both sides are asked everything before either is refused, member by member.
    let sides = [("blue", 0, &plan.blue), ("red", 1, &plan.red)];
    let mut refused = Refusals::default();
    let mut placements = Vec::new();
    // Both sides' constructions are resolved here rather than in the kernel,
    // because this is the only place a refusal can still name the side and the
    // construction it is about.
    let mut constructions = Vec::new();
    let mut interceptors = Vec::new();
    let mut missiles = Vec::new();
    let mut shields = Vec::new();
    let mut battle_skills = Vec::new();
    let mut skills = Vec::new();
    let mut standing_oil = Vec::new();
    let mut tower_levels = BTreeMap::new();
    let mut death_summons = BTreeMap::new();
    for (name, team, side) in sides {
        let mut type_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for formation in &side.units {
            *type_counts.entry(formation.type_name.as_str()).or_default() += 1;
        }
        let side_active_equipment: Vec<Vec<i32>> = side
            .units
            .iter()
            .map(|formation| {
                let count = type_counts
                    .get(formation.type_name.as_str())
                    .copied()
                    .unwrap_or(0);
                let mut active = Vec::with_capacity(formation.equipment.len());
                for &id in &formation.equipment {
                    if let Some(true) = refused.hold(
                        loadouts
                            .equipment
                            .is_active(id, count)
                            .map_err(|error| error.context(format!("side {name}"))),
                    ) {
                        active.push(id);
                    }
                }
                active
            })
            .collect();
        for (index, formation) in side.units.iter().enumerate() {
            placements.extend(compile_formation(
                name,
                team,
                index,
                formation,
                &side_active_equipment[index],
                &side_active_equipment,
                units,
                side,
                &loadouts,
                &mut refused,
            ));
        }
        constructions.extend(compile_constructions(name, team, side, table, &mut refused));
        compile_contraptions(
            name,
            team,
            side,
            (contraptions, loadouts.officers),
            &mut refused,
            (&mut interceptors, &mut missiles, &mut shields),
        );
        let standing = compile_standing(name, team, side, skill_effects, &mut refused);
        shields.extend(standing.0);
        standing_oil.extend(standing.1);
        let mut side_skills = compile_battle_skills(
            name,
            team,
            side,
            skill_effects,
            units,
            &loadouts,
            &mut refused,
        );
        death_summons.extend(compile_death_summons(
            (name, team, side),
            (team, &placements, &side_skills),
            units,
            &loadouts,
            &mut refused,
        ));
        let offset = side.standing_shields.len() + side.standing_oil.len();
        for (i, (release, skill)) in side_skills.iter_mut().zip(&side.battle_skills).enumerate() {
            let direction = if team == 0 { 1 } else { -1 };
            release.skill_id = u64::try_from(skills.len()).expect("skill count fits u64") + 1;
            skills.push(mechcore_mcfr::SkillIdentity {
                skill_id: release.skill_id,
                layout_ordinal: u32::try_from(offset + i).expect("skill ordinal fits u32"),
                name: skill.type_name.clone(),
                team_id: team,
                skill_type_id: u32::try_from(skill.commander_skill_id).expect("positive skill id"),
                positions: skill
                    .positions
                    .iter()
                    .map(|p| mechcore_mcfr::QVec3 {
                        x: (i64::from(p.x) * direction) << 32,
                        y: 0,
                        z: (i64::from(p.y) * direction) << 32,
                    })
                    .collect(),
                trigger_tick: None,
            });
        }
        battle_skills.extend(side_skills);
        if let Some(levels) = refused.hold(tower_strengthen_levels(side)) {
            tower_levels.insert(team, levels);
        }
    }
    let (taken_summon_refusals, production_profiles) = compile_taken_loadouts(
        &sides,
        (&placements, &battle_skills),
        units,
        &loadouts,
        &mut death_summons,
    );
    refused.settle()?;

    Ok((
        plan.seed,
        CompiledLayout {
            round: u32::try_from(plan.round).expect("validated layout round is positive"),
            placements,
            constructions,
            interceptors,
            missiles,
            shields,
            battle_skills,
            skills,
            standing_oil,
            legacy: formations_of(&sides, mechcore_document::UnitSource::Legacy),
            delivered: formations_of(&sides, mechcore_document::UnitSource::Delivered),
            // The rate a side's officers set on its travel time, where one does.
            travel_time_rates: travel_time_rates(&sides, loadouts.officers),
            tower_levels,
            map_id: plan
                .map_id
                .unwrap_or(mechcore_document::layout::DEFAULT_MAP_ID),
            death_summons,
            taken_summon_refusals,
            production_profiles,
        },
    ))
}

/// The lines of these units and of everything their lines make.
fn collect_production_lines(
    productions: &[Production],
    parent_level: i64,
    pending: &mut Vec<(ProductionLine, i64)>,
) {
    for production in productions {
        let level = if production.line.parent_level {
            parent_level
        } else {
            1
        };
        pending.push((production.line.clone(), level));
        collect_production_lines(&production.productions, level, pending);
    }
}

/// `SpecialSupportUnitData.GetTeamController` uses the parent's current
/// side. Its line remains in its original manager, but `CreateMech` describes
/// each make from that current side's loadout, including its own lines.
fn compile_production_profiles(
    sides: &[(&str, u32, &SidePlan); 2],
    placements: &[Placement],
    battle_skills: &[SkillRelease],
    death_summons: &BTreeMap<(u32, u32, i64), DeathSummon>,
    units: &UnitConfigs,
    loadouts: &Loadouts,
) -> ProductionProfiles {
    let mut pending = Vec::new();
    for placement in placements {
        collect_production_lines(&placement.productions, placement.level, &mut pending);
        if let Some(production) = &placement.surfacing {
            collect_production_lines(
                std::slice::from_ref(production),
                placement.level,
                &mut pending,
            );
        }
    }
    for release in battle_skills {
        if let SkillEffect::Summon(summon) = &release.effect {
            collect_production_lines(&summon.productions, 1, &mut pending);
        }
    }
    for summon in death_summons.values() {
        collect_production_lines(
            &summon.placement.productions,
            summon.placement.level,
            &mut pending,
        );
    }
    let mut profiles = ProductionProfiles::new();
    while let Some((line, level)) = pending.pop() {
        for &(name, team, side) in sides {
            let key = (team, line.source_id, level);
            if profiles.contains_key(&key) {
                continue;
            }
            let mut refused = Refusals::default();
            let production = made_by(
                name,
                (line.clone(), 0),
                level,
                units,
                side,
                loadouts,
                &mut refused,
            );
            let result = match (production, refused.settle()) {
                (Some(production), Ok(())) => {
                    collect_production_lines(&production.productions, level, &mut pending);
                    Ok(production)
                }
                (_, Err(error)) => Err(error.to_string()),
                (None, Ok(())) => Err(format!(
                    "side {name}: production source {} is unread",
                    line.source_id
                )),
            };
            profiles.insert(key, result);
        }
    }
    profiles
}

/// The unit types a unit summons as it dies, its buffs' and its
/// technology's, and those every unit its lines make summons in turn.
fn death_summoned(
    (effects, productions): (&UnitEffects, &[Production]),
    own: Option<u32>,
) -> Vec<(u32, i64)> {
    let made = productions.iter().flat_map(|production| {
        death_summoned(
            (&production.effects, &production.productions),
            Some(production.rules.unit_type_id),
        )
    });
    effects
        .buff_sources
        .iter()
        .filter_map(|source| match source.summons? {
            DeadSummon::SourceType => own,
            DeadSummon::Unit(id) => u32::try_from(id).ok(),
        })
        .map(|type_id| (type_id, 1))
        .chain(
            effects
                .dead_summon
                .map(|summon| (summon.unit_type_id, summon.level)),
        )
        .chain(made)
        .collect()
}

/// The placement every unit of one type and level summoned as a unit dies
/// takes, before where it stands: what its side's loadout hands it. It faces
/// the world's 0 on either side: `IBEC_DeadSummon.OnMechDead` hands
/// `SummonSystem.CreateMech` a rotation of 0, which
/// `FightController.CreateMech` sets as it is, and a technology's summon
/// is turned to its dead unit's facing after.
fn death_summon_template(team: u32, rules: &UnitConfig, level: i64, worn: Worn) -> Placement {
    Placement {
        team,
        unit_id: 0,
        formation_id: 0,
        formation_index: -1,
        type_name: rules.type_name.clone(),
        world_x: 0,
        record_origin: None,
        world_z: 0,
        rotation: 0,
        rotated: false,
        level,
        exp: 0,
        experience_rate: worn.experience_rates.0,
        unit_experience_rate: worn.experience_rates.1,
        effects: worn.effects,
        productions: Vec::new(),
        travelling: false,
        surfacing: None,
    }
}

/// The other-side loadouts control can make reachable: a captured unit's
/// death summons and the makes of its production lines. An unread loadout
/// is refused only when a unit is made from it, rather than refusing a
/// layout that never enters that branch.
fn compile_taken_loadouts(
    sides: &[(&str, u32, &SidePlan); 2],
    (placements, battle_skills): (&[Placement], &[SkillRelease]),
    units: &UnitConfigs,
    loadouts: &Loadouts,
    death_summons: &mut BTreeMap<(u32, u32, i64), DeathSummon>,
) -> (BTreeMap<u32, String>, ProductionProfiles) {
    let mut refusals = BTreeMap::new();
    for &(name, team, side) in sides {
        let mut taken = Refusals::default();
        for (key, summon) in compile_death_summons(
            (name, team, side),
            (1 - team, placements, battle_skills),
            units,
            loadouts,
            &mut taken,
        ) {
            death_summons.entry(key).or_insert(summon);
        }
        if let Err(error) = taken.settle() {
            refusals.insert(team, error.to_string());
        }
    }
    (
        refusals,
        compile_production_profiles(
            sides,
            placements,
            battle_skills,
            death_summons,
            units,
            loadouts,
        ),
    )
}

/// The units a side's buffs and technologies make a unit summon as it dies
/// (`IBEC_DeadSummon`, `DeadSummonTech`), by side and type id: each type one
/// of the side's placements, a unit its lines make or one its battle skills
/// summon does, and each one of these summons summons in turn. `SummonSystem.DoCreateMech` makes it at `CardLevel.Level1` with no
/// equipment, and `FightController.CreateMech` gives it its side's
/// technologies when its parent `IsChildInheritTechnologyEffect`, which
/// `MechData` answers for every unit but types 4001 and 5203.
///
/// The summons sought are those of `parents`' units: the side's own, and the
/// other side's, which a control can hand the side. `IBEC_DeadSummon` makes its
/// summon for its parent's `currentTeamController`, and
/// `FightController.CreateMech` describes it from that side's technologies.
#[allow(clippy::too_many_lines)]
fn compile_death_summons(
    (name, team, side): (&str, u32, &SidePlan),
    (parents, placements, battle_skills): (u32, &[Placement], &[SkillRelease]),
    units: &UnitConfigs,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> BTreeMap<(u32, u32, i64), DeathSummon> {
    let own = |type_name: &str| units.get(type_name).map(|rules| rules.unit_type_id);
    let mut pending = placements
        .iter()
        .filter(|placement| placement.team == parents)
        .flat_map(|placement| {
            death_summoned(
                (&placement.effects, &placement.productions),
                own(&placement.type_name),
            )
        })
        .chain(
            battle_skills
                .iter()
                .filter(|release| release.team == parents)
                .flat_map(|release| match &release.effect {
                    SkillEffect::Summon(summon) => death_summoned(
                        (&summon.effects, &summon.productions),
                        Some(summon.rules.unit_type_id),
                    ),
                    _ => Vec::new(),
                }),
        )
        .collect::<Vec<_>>();
    let mut templates = BTreeMap::new();
    while let Some((type_id, level)) = pending.pop() {
        if templates.contains_key(&(team, type_id, level)) {
            continue;
        }
        let Some(rules) = units.by_type_id(type_id) else {
            refused.push(format!(
                "side {name} summons unit {type_id} as a unit dies, which has no unit \
                 configuration"
            ));
            continue;
        };
        if matches!(rules.unit_type_id, 4001 | 5203) {
            refused.push(format!(
                "side {name} summons a {} as a unit dies, whose parent lends it no \
                 technologies, which is not read",
                rules.type_name
            ));
            continue;
        }
        let Some(worn) = loadout(
            name,
            &rules.type_name,
            level,
            &[],
            &[],
            rules,
            side,
            loadouts,
            refused,
        ) else {
            continue;
        };
        if let Some(why) = unread_on_a_joining_unit(rules, side, loadouts) {
            refused.push(format!(
                "side {name} summons a {} as a unit dies that {why}, which is not measured",
                rules.type_name
            ));
            continue;
        }
        let Some(productions) =
            joining_productions(name, (rules, level, 0), units, side, loadouts, refused)
        else {
            continue;
        };
        let mut template = death_summon_template(team, rules, level, worn);
        template.productions = productions;
        pending.extend(death_summoned(
            (&template.effects, &template.productions),
            Some(rules.unit_type_id),
        ));
        templates.insert(
            (team, type_id, level),
            DeathSummon {
                rules: rules.clone(),
                placement: template,
            },
        );
    }
    templates
}

/// The rate each side's officers set on its travel time, where one does.
fn travel_time_rates(
    sides: &[(&str, u32, &SidePlan); 2],
    officers: &OfficerEffects,
) -> BTreeMap<u32, i64> {
    sides
        .iter()
        .map(|(_, team, side)| {
            (
                *team,
                officers.super_deployment_time_rate(&side.techs.officers),
            )
        })
        .filter(|(_, rate)| *rate != 0)
        .collect()
}

/// A side's contraptions: an interceptor released as `CRC_Interceptor`
/// releases it, a missile as `CRC_Mine` does, and a shield as
/// `CRC_EnergyShield`.
fn compile_contraptions(
    name: &str,
    team: u32,
    side: &SidePlan,
    (contraptions, officers): (&Contraptions, &OfficerEffects),
    refused: &mut Refusals,
    (interceptors, missiles, shields): (
        &mut Vec<InterceptorBuilding>,
        &mut Vec<MissileMine>,
        &mut Vec<ShieldPlacement>,
    ),
) {
    // The side's officers rate its shield and missile kinds alike.
    let rates = officers.contraption_rates(&side.techs.officers);
    for placement in &side.contraptions {
        let located = |error: Error| error.context(format!("side {name}"));
        match placement.type_name.as_str() {
            "interceptor" => interceptors
                .extend(refused.hold(contraptions.interceptor(team, placement).map_err(located))),
            "missile" => missiles.extend(
                refused.hold(
                    contraptions
                        .missile(team, placement, rates)
                        .map_err(located),
                ),
            ),
            "shield" => {
                shields.extend(
                    refused.hold(contraptions.shield(team, placement, rates).map_err(located)),
                );
            }
            _ => {}
        }
    }
}

/// A side's tower strengthen levels, in the order the side's towers stand in
/// the map.
fn tower_strengthen_levels(side: &SidePlan) -> Result<Vec<u8>> {
    side.tower_strengthen_levels
        .iter()
        .map(|level| {
            u8::try_from(*level)
                .map_err(|_| Error::new(format!("a tower strengthen level of {level}")))
        })
        .collect()
}

/// What earlier rounds left standing on a side: its Shield Airdrops,
/// installed before any release as shields of the side, and its oil,
/// restored before the fight.
fn compile_standing(
    name: &str,
    team: u32,
    side: &SidePlan,
    skill_effects: &CommanderSkillEffects,
    refused: &mut Refusals,
) -> (Vec<ShieldPlacement>, Vec<StandingOil>) {
    let named = |error: Error| error.context(format!("side {name}"));
    let shields = side
        .standing_shields
        .iter()
        .filter_map(|&position| {
            refused.hold(skill_effects.standing_shield(team, position).map_err(named))
        })
        .collect();
    let oil = side
        .standing_oil
        .iter()
        .enumerate()
        .filter_map(|(i, area)| {
            let mut oil = refused.hold(skill_effects.standing_oil(team, area).map_err(named))?;
            oil.layout_ordinal =
                u32::try_from(side.standing_shields.len() + i).expect("standing ordinal fits u32");
            Some(oil)
        })
        .collect();
    (shields, oil)
}

/// A side's released battle skills, or nothing for each one refused with its
/// refusal kept.
#[allow(clippy::too_many_arguments)]
fn compile_battle_skills(
    name: &str,
    team: u32,
    side: &SidePlan,
    skill_effects: &CommanderSkillEffects,
    units: &UnitConfigs,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Vec<SkillRelease> {
    let mut battle_skills = Vec::new();
    for skill in &side.battle_skills {
        let Some(mut release) = refused.hold(
            skill_effects
                .release(team, skill, units)
                .map_err(|error| error.context(format!("side {name}"))),
        ) else {
            continue;
        };
        if let SkillEffect::Summon(summon) = &mut release.effect {
            // `SummonSystem` makes a summon at level 1, with no equipment.
            let Some(worn) = loadout(
                name,
                &summon.rules.type_name,
                1,
                &[],
                &[],
                &summon.rules,
                side,
                loadouts,
                refused,
            ) else {
                continue;
            };
            if let Some(why) = unread_on_a_joining_unit(&summon.rules, side, loadouts) {
                refused.push(format!(
                    "side {name} summons a {} that {why}, which is not measured",
                    summon.rules.type_name
                ));
                continue;
            }
            let Some(productions) =
                joining_productions(name, (&summon.rules, 1, 0), units, side, loadouts, refused)
            else {
                continue;
            };
            summon.effects = worn.effects;
            summon.productions = productions;
        }
        battle_skills.push(release);
    }
    battle_skills
}

fn compile_constructions(
    name: &str,
    team: u32,
    side: &SidePlan,
    table: &Constructions,
    refused: &mut Refusals,
) -> Vec<ConstructionBuilding> {
    let mut built = Vec::new();
    for (group, placement) in side.constructions.iter().enumerate() {
        let Some(mut buildings) = refused.hold(
            table
                .buildings(team, placement)
                .map_err(|error| error.context(format!("side {name}"))),
        ) else {
            continue;
        };
        for building in &mut buildings {
            building.group = group;
        }
        built.extend(buildings);
    }
    built
}

/// One formation as the fight places it, or nothing with every reason it
/// cannot be placed kept.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn compile_formation(
    side_name: &str,
    team: u32,
    index: usize,
    formation: &mechcore_document::Placement,
    active_equipment: &[i32],
    side_active_equipment: &[Vec<i32>],
    units: &UnitConfigs,
    side: &SidePlan,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Option<Placement> {
    // What is left to refuse here is a placement that is not a unit at all.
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
    let related_corrections = refused.hold(
        loadouts
            .equipment
            .related_officer_corrections(side_active_equipment, &formation.equipment)
            .map_err(|error| error.context(format!("side {side_name}"))),
    );
    let worn = loadout(
        side_name,
        &formation.type_name,
        level,
        active_equipment,
        related_corrections.as_deref().unwrap_or(&[]),
        rules,
        side,
        loadouts,
        refused,
    );
    let productions = production_of(
        side_name,
        (active_equipment, level, None),
        rules,
        units,
        side,
        loadouts,
        refused,
    );
    let surfacing = surfacing_of(side_name, (rules, level), units, side, loadouts, refused);
    let formation_index = refused.hold(formation.index.map_or_else(
        || {
            i32::try_from(index)
                .map_err(|_| Error::new("formation index exceeds the native integer range"))
        },
        Ok,
    ));
    let (Some(()), Some(()), Some(worn), Some(productions), Some(surfacing), Some(formation_index)) =
        (fired, fits, worn, productions, surfacing, formation_index)
    else {
        return None;
    };
    let (world_x, world_z, rotation) = world_placement(loadouts.document, formation.position, team);
    Some(Placement {
        team,
        unit_id: 0,
        formation_id: 0,
        formation_index,
        type_name: formation.type_name.clone(),
        world_x,
        record_origin: (formation.record_position.is_some() || formation.record_rotated.is_some())
            .then(|| {
                let (x, z, facing) = world_placement(
                    loadouts.document,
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
        world_z,
        rotation,
        rotated: formation.rotated,
        level,
        exp: i64::from(formation.exp.unwrap_or(0)),
        experience_rate: worn.experience_rates.0,
        unit_experience_rate: worn.experience_rates.1,
        effects: worn.effects,
        productions,
        travelling: formation.travelling,
        surfacing,
    })
}

/// Where a formation stands in the world, red's half turned about the
/// centre, and which way it faces.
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
/// flank: the world's left flank faces +x and its right flank -x, whichever
/// side stands there.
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

/// The production line a formation's equipment runs, resolved, or `None`
/// with its refusals kept: `Some(None)` for a formation that runs none.
#[allow(clippy::option_option, reason = "a refusal is kept apart from no line")]
fn production_of(
    side_name: &str,
    (equipment, level, joining): (&[i32], i64, Option<usize>),
    rules: &UnitConfig,
    units: &UnitConfigs,
    side: &SidePlan,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Option<Vec<Production>> {
    let mut lines = Vec::new();
    for &id in equipment {
        lines.extend(
            refused.hold(
                loadouts
                    .equipment
                    .production(id, rules)
                    .map_err(|error| error.context(format!("side {side_name}"))),
            )?,
        );
    }
    // A researched technology's line runs beside them, as its
    // `SupportUnitTech` or its support skill hands it.
    lines.extend(
        refused.hold(
            loadouts
                .technologies
                .production(&side.techs.units, &rules.type_name)
                .map_err(|error| error.context(format!("side {side_name}"))),
        )?,
    );
    lines.extend(
        rules
            .extra_weapons
            .iter()
            .filter(|weapon| side.techs.units.contains(&weapon.technology))
            .filter_map(|weapon| {
                weapon
                    .production
                    .as_ref()
                    .map(|production| technology_line(weapon.technology, production))
            }),
    );
    // A unit that joins the fight runs no line of its own type
    // (`SupportUnitProvider.AvaliableCheck` for `FightMech.mechCreateType`).
    if joining.is_some() {
        lines.retain(|line| line.unit_type_id != rules.unit_type_id);
    }
    let depth = joining.map_or(0, |depth| depth + 1);
    if depth > MAKES_IN_TURN {
        refused.push(format!(
            "side {side_name} unit type {:?} makes units that make units in turn more than \
             {MAKES_IN_TURN} deep, which is not read",
            rules.type_name
        ));
        return None;
    }
    lines
        .into_iter()
        .map(|line| {
            made_by(
                side_name,
                (line, depth),
                level,
                units,
                side,
                loadouts,
                refused,
            )
        })
        .collect()
}

/// How deep a unit's makes may make units in turn: no line of this version
/// goes past a Vulcan's Marksman making Fangs.
const MAKES_IN_TURN: usize = 4;

/// The lines a unit that joins the fight runs of its own, made by a line,
/// summoned by a battle skill or summoned as another dies: its side's
/// technologies' and its extra weapons', it wearing no equipment, `depth`
/// lines below a placed unit.
#[allow(clippy::too_many_arguments)]
fn joining_productions(
    side_name: &str,
    (rules, level, depth): (&UnitConfig, i64, usize),
    units: &UnitConfigs,
    side: &SidePlan,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Option<Vec<Production>> {
    production_of(
        side_name,
        (&[], level, Some(depth)),
        rules,
        units,
        side,
        loadouts,
        refused,
    )
}

/// What a line its unit runs makes, as its side's loadout writes it: a unit
/// at its owner's level, or the first.
fn made_by(
    side_name: &str,
    (line, depth): (ProductionLine, usize),
    level: i64,
    units: &UnitConfigs,
    side: &SidePlan,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Option<Production> {
    let Some(made) = units.by_type_id(line.unit_type_id) else {
        refused.push(format!(
            "side {side_name}: a production line makes unit {}, which has no unit configuration",
            line.unit_type_id
        ));
        return None;
    };
    let made = made.clone();
    // A make takes its owner's level, or the first.
    let made_level = if line.parent_level { level } else { 1 };
    let worn = loadout(
        side_name,
        &made.type_name,
        made_level,
        &[],
        &[],
        &made,
        side,
        loadouts,
        refused,
    )?;
    if let Some(why) = unread_on_a_joining_unit(&made, side, loadouts) {
        refused.push(format!(
            "side {side_name} makes a {} that {why}, which is not measured",
            made.type_name
        ));
        return None;
    }
    let mut effects = worn.effects;
    effects
        .corrections
        .extend(line.make_corrections.iter().copied());
    let productions = joining_productions(
        side_name,
        (&made, made_level, depth),
        units,
        side,
        loadouts,
        refused,
    )?;
    Some(Production {
        line,
        rules: made,
        effects,
        productions,
    })
}

/// The line a unit's technology runs once each time it begins to surface
/// (`MoveAbilitySummonTech`), and what it makes. A technology this build
/// cannot apply is refused by the unit's loadout.
#[allow(clippy::option_option, reason = "a refusal is kept apart from no line")]
fn surfacing_of(
    side_name: &str,
    (rules, level): (&UnitConfig, i64),
    units: &UnitConfigs,
    side: &SidePlan,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Option<Option<Production>> {
    let Ok(sources) = loadouts
        .technologies
        .sources(&side.techs.units, &rules.type_name)
    else {
        return Some(None);
    };
    let Some(line) = sources.surfacing_line else {
        return Some(None);
    };
    if rules.underground.is_none() {
        refused.push(format!(
            "side {side_name} unit type {:?} makes units as it surfaces and never burrows, \
             which is not read",
            rules.type_name
        ));
        return None;
    }
    made_by(side_name, (line, 0), level, units, side, loadouts, refused).map(Some)
}

/// A technology's support skill as the production line it runs.
fn technology_line(
    technology: i32,
    production: &crate::rules::TechnologyProduction,
) -> ProductionLine {
    let metres = crate::rules::metres_q32;
    ProductionLine {
        unit_type_id: production.unit_type_id,
        source_id: technology,
        max_batch: production.max_batch,
        max_alive: production.max_alive,
        per_time: production.per_time,
        interval_q32: metres(production.interval),
        offsets: production
            .offsets
            .iter()
            .map(|offset| (metres(offset.x), metres(offset.y)))
            .collect(),
        appear_q32: metres(production.appear),
        parent_level: production.level == crate::rules::ProductionLevel::Parent,
        body_frame: production.frame == crate::rules::ProductionFrame::ParentBody,
        arrival: crate::modifier::Arrival::InPlace,
        make_corrections: Vec::new(),
        gated: true,
        technology: Some(technology),
    }
}

/// What a buff that disables technology takes from a unit while it runs
/// (`CBEC_DisableTechnology`, `FightEffectSystem.DisableEffect`): of its
/// sources, only its technologies, whose `Technology.CanDisable` answers
/// `ignoreElectricEffect` false, and none of its officers', equipment's or
/// Energy Tower skills', which answer false.
#[derive(Debug, Clone, Default)]
pub(crate) struct TechnologyDisable {
    /// Sources admitted by their providers, kept separate because each
    /// `SkillDataModifier.RemoveData`/`AddData` refreshes the skill's clock.
    pub(crate) sources: Vec<TechnologySwitch>,
    /// The providers beside the numbers' its technologies reach, each of
    /// which `FightEffectMananger.DisableEffect` switches.
    pub(crate) providers: Vec<EffectProvider>,
    /// What it carries whose switching off is not measured, by name: an
    /// extra skill of a shape the fight does not fight disabled.
    pub(crate) unmeasured: Vec<String>,
}

/// One source's `IEffectProviderDataSource.RemoveData`/`AddData` call.
#[derive(Debug, Clone)]
pub(crate) struct TechnologySwitch {
    pub(crate) technology: i32,
    pub(crate) corrections: Vec<(Channel, Entry)>,
    /// Its unit-state data refreshes domain-dependent sources immediately,
    /// independently of the `FlyTech` provider's physical transition timer.
    pub(crate) changes_domain: bool,
    /// Whether this source writes separate extra-skill inverse-air data.
    pub(crate) inverse_air_extra_skills: bool,
}

/// The interceptors a unit's technologies make it, from the one that makes
/// any: a second is refused, which is not measured.
/// What a unit that joins the fight carries that the fight does not read on
/// one: made by a line, summoned by a battle skill or summoned as another
/// dies, it is handed its side's loadout for its type whole
/// (`TeamFightEffectManager.CreateMechUnitEffectMananger`) and its effects
/// are activated as it joins (`Simulation::active_effect`), it runs the
/// lines it is handed of other types ([`joining_productions`]), and what it
/// summons as it dies has its template ([`compile_death_summons`]), but its
/// placement carries no line it runs as it surfaces.
fn unread_on_a_joining_unit(
    rules: &UnitConfig,
    side: &SidePlan,
    loadouts: &Loadouts,
) -> Option<&'static str> {
    if loadouts
        .technologies
        .sources(&side.techs.units, &rules.type_name)
        .is_ok_and(|sources| sources.surfacing_line.is_some())
    {
        Some("its technologies give a line it runs as it surfaces")
    } else {
        None
    }
}

fn one_interception(
    held: &[UnitInterception],
    side_name: &str,
    type_name: &str,
) -> Result<Option<UnitInterception>> {
    match held {
        [] => Ok(None),
        [one] => Ok(Some(*one)),
        _ => Err(Error::new(format!(
            "side {side_name} unit type {type_name:?} holds two interception technologies, \
             which is not measured"
        ))),
    }
}

/// What a side's loadout and a unit's equipment hand one unit beyond where
/// it stands and who it is: what its technologies, officers, equipment and
/// Energy Tower skills write onto its numbers, and the sources each of its
/// effect providers holds.
#[derive(Debug, Clone, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent fact the unit's loadout gives it"
)]
pub(crate) struct UnitEffects {
    /// Registration order of hit providers: `FightEffectMananger.Sort` compares
    /// the `GetID` of each provider's first source before `RegisterMechEvent`.
    pub(crate) hit_provider_order: Vec<EffectProvider>,
    /// What the side's loadout wrote onto this formation, in the channel each
    /// correction belongs to. The entries are verified to resolve while the
    /// layout is compiled, which is the only place that can name the side and
    /// the officer in a refusal.
    pub(crate) corrections: Vec<(Channel, Entry)>,
    /// For a unit a technology turns, what the side's officers that name
    /// their units by whether they fly write onto it, each with the domain
    /// it holds in: the fight writes and takes them away as the technology's
    /// unit-state data changes (`FightEffectMananger.RefreshOtherEffect`),
    /// independently of the physical domain transition timer.
    pub(crate) domain_corrections: Vec<(UnitDomain, Channel, Entry)>,
    /// The `ILifeSteal` its `LifeStealEffectProvider` enables, if its
    /// technologies or equipment hand it one.
    pub(crate) lifesteal: Option<LifeSteal>,
    /// The `IAutoRecovery` its `AutoRecoveryEffectProvider` enables, if its
    /// technologies or equipment hand it one.
    pub(crate) auto_recovery: Option<AutoRecovery>,
    /// The `IEnergyShieldSource` its `EnergyShieldProvider` enables, if its
    /// technologies or equipment hand it one.
    pub(crate) energy_shield: Option<EnergyShield>,
    /// The sources of which it holds one, the first its technologies hand
    /// it.
    pub(crate) single: SingleSources,
    /// What its technologies hand its sweep (`SweepSkillIntensifyTech`).
    pub(crate) sweep: Option<SweepIntensify>,
    /// Whether its technologies turn its main skill's search to
    /// `DistanceIntensify` (`SearchTargetSpecificTech`).
    pub(crate) distance_intensify: bool,
    /// The second damage its technologies make its main skill deal around
    /// each hit (`SecondaryDamageIntensifyTech`).
    pub(crate) secondary_damage: Option<SecondaryDamage>,
    /// The life at or under which its main skill destroys what it hits
    /// (`DeadLineTech`).
    pub(crate) dead_line: Option<DeadLine>,
    /// How it links with the other units its technology reaches into a
    /// group, and what the group does (`DamageShareTech`).
    pub(crate) mech_group: Option<MechGroup>,
    /// What its technologies do to its surfacing and the attacks after it
    /// (`MoveAbilityAttackIntensifyTech`).
    pub(crate) move_ability_attack: Option<MoveAbilityAttack>,
    /// The rate its technology puts on the damage it takes for its first
    /// hits (`ReactiveArmorTech`).
    pub(crate) reactive_armor: Option<ReactiveArmor>,
    /// The sand fog its technologies leave as it ends a surfacing
    /// (`MoveAbilityRangeItemTech`).
    pub(crate) move_ability_range_item: Option<TerrainSpec>,
    /// The fire each hit of its main skill leaves, when a technology is an
    /// `IFireIntensify` (`FireIntensifyEffectProvider`): the unit's fire,
    /// `GroundFireController.GetFireMech`.
    pub(crate) main_fire: Option<TerrainSpec>,
    /// The interceptors its technologies make it (`InterceptMissileTech`).
    pub(crate) interception: Option<UnitInterception>,
    /// The battlefield shield its equipment makes it carry.
    pub(crate) carried_shield: Option<CarriedShield>,
    /// The buffs its equipment adds to it as the fight starts.
    pub(crate) buff_sources: Vec<BuffSource>,
    /// The `buffDatas` rows its equipment makes it ignore,
    /// `BuffManager.ignoredBuffs`.
    pub(crate) ignored_buffs: Vec<u32>,
    /// Whether its equipment makes it an important unit
    /// (`FightMech.IsImportant`): its side does not outlive it.
    pub(crate) important: bool,
    /// Whether its equipment keeps every control beam from turning it,
    /// `TeamTranslationSystem.IsIgnoredMech`.
    pub(crate) ignores_control_beam: bool,
    /// Whether its technologies make it ignore buffs' speed rates
    /// (`IgnoreBuffEffectTech`).
    pub(crate) ignores_speed_rate: bool,
    /// Whether its equipment makes it ignore buffs' speed rates
    /// (`IgnoreBuffEquipment`), which EMP does not switch off.
    pub(crate) equipment_ignores_speed_rate: bool,
    /// The extra weapons its technologies add beside its main skill.
    pub(crate) extra_weapons: Vec<ExtraWeapon>,
    /// What a buff that disables technology switches off on it.
    pub(crate) technology_disable: TechnologyDisable,
    /// What its technology summons where it dies (`DeadSummonTech`).
    pub(crate) dead_summon: Option<DeadSummonOnDeath>,
}

/// What a side's loadout and a formation's equipment hand one unit: its
/// effects, and the rates its officers and its technologies put on what it
/// gains.
struct Worn {
    effects: UnitEffects,
    /// The card's rate and the unit's own.
    experience_rates: (ExperienceRate, ExperienceRate),
}

/// What this side's loadout and a formation's equipment write onto it.
///
/// The corrections are resolved here as well as gathered, because this is
/// where a refusal can still say whose side and which unit it is about. Each
/// officer, technology and equipment is asked on its own, so a refusal names
/// every one this build cannot apply. Once they are known to resolve, the
/// fight applies them without a decision to make.
#[allow(clippy::too_many_arguments)]
fn loadout(
    side_name: &str,
    type_name: &str,
    level: i64,
    equipment: &[i32],
    related_equipment_corrections: &[(Channel, Entry)],
    rules: &UnitConfig,
    side: &SidePlan,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Option<Worn> {
    let on_side = |error: Error| error.context(format!("side {side_name}"));
    let asked = side
        .techs
        .officers
        .iter()
        .map(|id| {
            loadouts
                .officers
                .corrections(std::slice::from_ref(id), rules)
                .map_err(on_side)
        })
        .chain(side.techs.units.iter().map(|id| {
            let held = std::slice::from_ref(id);
            let technologies = &loadouts.technologies;
            technologies
                .corrections(held, type_name, level)
                .and_then(|mut written| {
                    written.extend(technologies.armor(held, type_name, level)?);
                    Ok(written)
                })
                .map_err(on_side)
        }))
        .chain(
            equipment
                .iter()
                .map(|&id| loadouts.equipment.corrections(id, rules).map_err(on_side)),
        )
        .chain(side.energy_tower_skills.iter().map(|id| {
            loadouts
                .energy_tower
                .corrections(std::slice::from_ref(id), rules)
                .map_err(on_side)
        }))
        .collect::<Vec<_>>();
    let mut corrections = Vec::new();
    let mut resolved = true;
    for answer in asked {
        match refused.hold(answer) {
            Some(written) => corrections.extend(written),
            None => resolved = false,
        }
    }
    corrections.extend_from_slice(related_equipment_corrections);
    if !resolved {
        return None;
    }
    let refusal = |error: Error| {
        error.context(format!(
            "side {side_name} unit type {type_name:?} carries a loadout this build cannot \
             resolve"
        ))
    };
    let experience_rate = refused.hold(
        loadouts
            .officers
            .experience_rate(&side.techs.officers, rules)
            .map_err(on_side),
    )?;
    let unit_experience_rate = refused.hold(
        loadouts
            .technologies
            .experience_rate(&side.techs.units, type_name, level)
            .map_err(on_side),
    )?;
    let mut effects = worn(
        side_name,
        type_name,
        level,
        equipment,
        rules,
        side,
        loadouts,
        corrections,
        refused,
    )?;
    effects.technology_disable = technology_disable(
        type_name, level, side, loadouts, &effects, &on_side, refused,
    )?;
    let stats =
        refused.hold(Stats::corrected(rules, level, &effects.corrections).map_err(refusal))?;
    // A correction the build has no field for is refused here, where the
    // side and the officer can be named.
    refused.hold(stats.refuse_fieldless_corrections().map_err(refusal))?;
    Some(Worn {
        effects,
        experience_rates: (experience_rate, unit_experience_rate),
    })
}

/// What a buff that disables technology takes from one unit: what its
/// technologies wrote, which resolved with the rest of its loadout, and the
/// providers beside the numbers' they reach.
fn technology_disable(
    type_name: &str,
    level: i64,
    side: &SidePlan,
    loadouts: &Loadouts,
    effects: &UnitEffects,
    on_side: &dyn Fn(Error) -> Error,
    refused: &mut Refusals,
) -> Option<TechnologyDisable> {
    let technologies = &loadouts.technologies;
    // Only a technology that `CanDisable` switches: a Centurion's Dual
    // Wield keeps its gun and its range.
    let mut switched = technologies.switched(&side.techs.units, type_name);
    let mut providers = technologies.providers(&switched, type_name);
    // EffectProvider.EnableCheck calls SingleEffectProvider.IsAvaliableEffect:
    // only Current passes. A superseded technology is not disabled,
    // including its common data.
    for (provider, selected_can_disable) in [
        (
            EffectProvider::LifeSteal,
            effects.lifesteal.is_some_and(|source| source.can_disable),
        ),
        (
            EffectProvider::AutoRecovery,
            effects
                .auto_recovery
                .is_some_and(|source| source.priority == 0),
        ),
        (
            EffectProvider::EnergyShield,
            effects
                .energy_shield
                .is_some_and(|source| source.can_disable),
        ),
        (
            EffectProvider::AdvancedEnergyShield,
            effects
                .carried_shield
                .is_some_and(|source| source.priority == 0),
        ),
    ] {
        if !selected_can_disable && let Some(sources) = providers.remove(&provider) {
            switched.retain(|id| !sources.contains(id));
        }
    }
    let held = &switched;
    let sources = held
        .iter()
        .map(|&technology| {
            let held = std::slice::from_ref(&technology);
            let air_attack = refused
                .hold(technologies.main_skill(held, type_name).map_err(on_side))?
                .air_attack;
            let fly = effects.single.fly.filter(|_| {
                providers
                    .get(&EffectProvider::FlyTech)
                    .is_some_and(|ids| ids.contains(&technology))
            });
            Some(TechnologySwitch {
                technology,
                changes_domain: fly.is_some(),
                corrections: refused.hold(
                    technologies
                        .corrections(held, type_name, level)
                        .and_then(|mut written| {
                            written.extend(technologies.armor(held, type_name, level)?);
                            if air_attack.is_some() || fly.is_some() {
                                written.extend(effects.corrections.iter().copied().filter(
                                    |(_, entry)| {
                                        entry.index == Index::AttackValueFor(UnitDomain::Air)
                                            && entry.source == TECHNOLOGY_SOURCE
                                    },
                                ));
                            }
                            Ok(written)
                        })
                        .map_err(on_side),
                )?,
                inverse_air_extra_skills: air_attack.is_some_and(|source| source.extra_skills)
                    || fly.is_some_and(|source| source.extra_skills),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(TechnologyDisable {
        sources,
        unmeasured: effects
            .extra_weapons
            .iter()
            // An extra skill switched off neither searches nor starts from
            // idle and ends its attack between blows (`FightSkill.Disable`
            // clears `isEnable` and does more only for a side arm): an
            // around skill, Whirlwind Slash's, then returns to its idle
            // state and hands the main skill back. A permanent preemptive
            // explosion, Scorching Charge's, does not activate and its death
            // does not explode while its unit's technologies are off. Each
            // skill of a grouped row, and of one that joined the main skill's
            // group, is disabled on its own and fails as a lone skill does,
            // a control beam's effect stopping as its attack is exited
            // (`ControllEffect.Stop`). A support skill takes its line's
            // creator with it. Any other
            // explosion's or preemptive skill's paths are not measured
            // switched off.
            .filter(|weapon| held.contains(&weapon.rules.technology))
            .filter(|weapon| {
                let rules = &weapon.rules;
                let preemptive_explosion = rules.explosion.is_some() && rules.preemptive.is_some();
                let read_path = matches!(
                    rules.attack.path,
                    crate::rules::AttackPath::Direct
                        | crate::rules::AttackPath::Projectile { .. }
                        | crate::rules::AttackPath::Laser { .. }
                        | crate::rules::AttackPath::Around { .. }
                        | crate::rules::AttackPath::Support
                        | crate::rules::AttackPath::ControlBeam { .. }
                );
                !preemptive_explosion
                    && (rules.explosion.is_some() || rules.preemptive.is_some() || !read_path)
            })
            .map(|weapon| format!("technology {}", weapon.rules.technology))
            .collect(),
        providers: effects
            .hit_provider_order
            .iter()
            .copied()
            .filter(|provider| providers.contains_key(provider))
            .collect(),
    })
}

/// What a unit's technologies and equipment hand it beyond its numbers, the
/// sources of each interface its one provider of that interface enables.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one field for each interface a loadout answers"
)]
fn worn(
    side_name: &str,
    type_name: &str,
    level: i64,
    equipment: &[i32],
    rules: &UnitConfig,
    side: &SidePlan,
    loadouts: &Loadouts,
    corrections: Vec<(Channel, Entry)>,
    refused: &mut Refusals,
) -> Option<UnitEffects> {
    let on_side = |error: Error| error.context(format!("side {side_name}"));
    let refusal = |error: Error| {
        error.context(format!(
            "side {side_name} unit type {type_name:?} carries a loadout this build cannot \
             resolve"
        ))
    };
    // Every source of an interface reaches the unit's one provider of it,
    // which enables the one of the highest priority whatever order they came
    // in.
    let sources = refused.hold(
        loadouts
            .technologies
            .sources(&side.techs.units, type_name)
            .map_err(on_side),
    )?;
    let mut hit_provider_ids = loadouts
        .technologies
        .providers(&side.techs.units, type_name)
        .into_iter()
        .filter_map(|(provider, ids)| ids.into_iter().min().map(|id| (provider, id)))
        .collect::<BTreeMap<_, _>>();
    let mut lifesteal = sources.lifesteal;
    let mut auto_recovery = sources.auto_recovery;
    let mut energy_shield = sources.energy_shield;
    let main_skill = refused.hold(
        loadouts
            .technologies
            .main_skill(&side.techs.units, type_name)
            .map_err(on_side),
    )?;
    // Its technologies' barrier, then its items'.
    let mut carried_shields = Vec::from_iter(
        refused.hold(
            loadouts
                .technologies
                .carried_shield(&side.techs.units, type_name, level)
                .map_err(on_side),
        )?,
    );
    // The buffs its technologies add as the fight starts, then its items'.
    let mut buff_sources = sources.buff_sources;
    let mut ignored_buffs = Vec::new();
    let mut important = false;
    let mut ignores_control_beam = false;
    let mut equipment_ignores_speed_rate = false;
    let mut equipment_air_attacks = Vec::new();
    let mut barrier_recover_ticks = 0_u32;
    for &id in equipment {
        if let Some(provider) =
            refused.hold(loadouts.equipment.hit_provider(id, rules).map_err(on_side))?
        {
            // EffectProvider.Sort orders the full source list by GetID, even
            // when SingleEffectProvider.Current selects a higher-priority item.
            hit_provider_ids
                .entry(provider)
                .and_modify(|first| *first = (*first).min(id))
                .or_insert(id);
        }
        important |= refused.hold(loadouts.equipment.important(id, rules).map_err(on_side))?;
        ignores_control_beam |= refused.hold(
            loadouts
                .equipment
                .ignores_control_beam(id, rules)
                .map_err(on_side),
        )?;
        equipment_ignores_speed_rate |= refused.hold(
            loadouts
                .equipment
                .ignores_speed_rate(id, rules)
                .map_err(on_side),
        )?;
        if let Some(air_attack) =
            refused.hold(loadouts.equipment.air_attack(id, rules).map_err(on_side))?
        {
            equipment_air_attacks.push(air_attack);
        }
        if let Some(ticks) = refused.hold(
            loadouts
                .equipment
                .barrier_recover_ticks(id, rules)
                .map_err(on_side),
        )? {
            barrier_recover_ticks = barrier_recover_ticks.saturating_add(ticks);
        }
        ignored_buffs
            .extend(refused.hold(loadouts.equipment.ignored_buffs(id, rules).map_err(on_side))?);
        buff_sources
            .extend(refused.hold(loadouts.equipment.buff_source(id, rules).map_err(on_side))?);
        energy_shield
            .extend(refused.hold(loadouts.equipment.energy_shield(id, rules).map_err(on_side))?);
        carried_shields.extend(
            refused.hold(
                loadouts
                    .equipment
                    .carried_shield(id, rules)
                    .map_err(on_side),
            )?,
        );
        lifesteal.extend(refused.hold(loadouts.equipment.lifesteal(id, rules).map_err(on_side))?);
        auto_recovery
            .extend(refused.hold(loadouts.equipment.auto_recovery(id, rules).map_err(on_side))?);
    }
    let mut extra_weapons = extra_weapons(
        side_name,
        (type_name, level),
        equipment,
        rules,
        side,
        loadouts,
        refused,
    )?;
    let mut corrections = corrections;
    for weapon in &extra_weapons {
        corrections.extend(extra_weapon_corrections(&weapon.rules));
    }
    let main_fire = refused.hold(
        main_fire(
            type_name,
            level,
            side,
            &extra_weapons,
            loadouts,
            &mut corrections,
        )
        .map_err(on_side),
    )?;
    switch_air_attack(&main_skill, rules, &mut corrections, &mut extra_weapons);
    for air_attack in equipment_air_attacks {
        apply_equipment_air_attack(air_attack, rules, &mut corrections, &mut extra_weapons);
    }
    let mut domain_corrections = Vec::new();
    if let Some(fly) = sources.single.fly {
        domain_corrections = refused.hold(
            loadouts
                .officers
                .by_domain(&side.techs.officers, rules)
                .map_err(on_side),
        )?;
        invert_air_attack(fly, rules, &mut corrections, &mut extra_weapons);
    }
    let in_force = |error: String| refusal(Error::new(error));
    let mut hit_provider_order = EffectProvider::ALL.to_vec();
    hit_provider_order
        .sort_by_key(|provider| hit_provider_ids.get(provider).copied().unwrap_or(i32::MAX));
    Some(UnitEffects {
        hit_provider_order,
        corrections,
        domain_corrections,
        lifesteal: refused.hold(current_source(&lifesteal).map_err(in_force))?,
        auto_recovery: refused.hold(current_source(&auto_recovery).map_err(in_force))?,
        energy_shield: refused.hold(current_source(&energy_shield).map_err(in_force))?,
        single: sources.single,
        sweep: main_skill.sweep,
        distance_intensify: main_skill.distance_intensify,
        secondary_damage: main_skill.secondary_damage,
        dead_line: refused.hold(
            loadouts
                .technologies
                .dead_line(&side.techs.units, type_name, level)
                .map_err(on_side),
        )?,
        mech_group: refused.hold(
            loadouts
                .technologies
                .mech_group(&side.techs.units, type_name, level)
                .map_err(on_side),
        )?,
        move_ability_attack: refused.hold(
            loadouts
                .technologies
                .move_ability_attack(&side.techs.units, type_name)
                .map_err(on_side),
        )?,
        reactive_armor: refused.hold(
            loadouts
                .technologies
                .reactive_armor(&side.techs.units, type_name)
                .map_err(on_side),
        )?,
        main_fire,
        move_ability_range_item: refused.hold(
            loadouts
                .technologies
                .move_ability_range_item(&side.techs.units, type_name)
                .and_then(|source| source.map(commander_skills::sand_fog).transpose())
                .map_err(on_side),
        )?,
        interception: refused.hold(one_interception(
            &sources.interception,
            side_name,
            type_name,
        ))?,
        carried_shield: refused
            .hold(current_source(&carried_shields).map_err(in_force))?
            .map(|mut shield| {
                shield.recover_ticks = shield.recover_ticks.saturating_add(barrier_recover_ticks);
                shield
            }),
        buff_sources,
        ignored_buffs,
        important,
        ignores_control_beam,
        ignores_speed_rate: sources.ignores_speed_rate,
        equipment_ignores_speed_rate,
        extra_weapons,
        technology_disable: TechnologyDisable::default(),
        dead_summon: sources.dead_summon.map(|summon| summon.at(level)),
    })
}

/// Whether a grouped row's skills are the main skill's slots in all but
/// their range, their attack angle and their weapons: the main skill's base
/// damage at a rate of one, nothing left behind or written, and no weapon
/// turning within an arc.
fn joins_as_main_slots(weapon: &ExtraWeaponConfig, rules: &UnitConfig) -> bool {
    let mut attack = weapon.attack.clone();
    attack.base_damage = rules.attack.base_damage;
    attack.range = rules.attack.range;
    attack.attack_half_angle = rules.attack.attack_half_angle;
    attack
        .weapons
        .indices
        .clone_from(&rules.attack.weapons.indices);
    attack == rules.attack
        && rules.attack.weapons.arcs.is_none()
        && (weapon.damage_rate - 1.0).abs() < f64::EPSILON
        && weapon.damage_by_level.is_empty()
        && weapon.fire.is_none()
        && weapon.oil.is_none()
        && weapon.fog.is_none()
        && weapon.buff.is_none()
        && weapon.production.is_none()
        && weapon.preemptive.is_none()
        && weapon.explosion.is_none()
}

/// The fire an extra weapon's hit leaves: the unit's, as wide and as long as
/// the unit's `DataSet` says. `ExtraSkillProvider.AddEffect` adds each
/// burning extra weapon's splash and first `fireLifeTime` there through
/// `MechDataModifer.AddData`, each under its own source, so a Vulcan with
/// Incendiary Bomb and Sticky Oil Bomb burns its fires twice as wide and
/// twice as long as either row alone. `unit_fire` is that sum
/// ([`unit_ground_fire`]).
fn extra_weapon_fire(unit_fire: [i64; 2], loadouts: &Loadouts) -> Result<TerrainSpec> {
    let [range, life] = unit_fire;
    loadouts.skill_effects.unit_fire(range, life)
}

/// The fire range and life time a unit's burning extra weapons sum on it.
fn unit_ground_fire<'a>(weapons: impl Iterator<Item = &'a ExtraWeaponConfig>) -> [i64; 2] {
    weapons.map(ground_fire).filter(|[_, life]| *life > 0).fold(
        [0, 0],
        |[range, life], [more_range, more_life]| {
            [
                range.saturating_add(more_range),
                life.saturating_add(more_life),
            ]
        },
    )
}

/// The terrain an extra weapon's hit leaves: the unit's fire, the
/// technology's oil, which writes the row's buff, or the technology's fog,
/// which rates the attack range of what stands in it, as wide as the skill
/// splashes and standing one round (`ExtraWeaponTech`'s `IRangeItemProvider`
/// and `IFogProvider`).
fn extra_weapon_terrain(
    weapon: &ExtraWeaponConfig,
    named: &str,
    buff: Option<SkillBuff>,
    unit_fire: [i64; 2],
    loadouts: &Loadouts,
) -> Result<Option<TerrainSpec>> {
    match (&weapon.fire, &weapon.oil, buff) {
        (None, None, buff) => weapon
            .fog
            .as_ref()
            .map(|fog| {
                let effect = if let Some(buff) = buff {
                    commander_skills::buff_terrain(named, buff)?
                } else {
                    TerrainEffect::Fog {
                        attack_range_rate: fog.attack_range_rate_q32(),
                    }
                };
                Ok(TerrainSpec {
                    kind: TerrainKind::Fog,
                    radius_q32: crate::rules::metres_q32(weapon.attack.splash_radius),
                    life_ticks: None,
                    rounds: 1,
                    effect,
                    burns: None,
                })
            })
            .transpose(),
        (Some(_), None, _) if weapon.fog.is_none() => {
            extra_weapon_fire(unit_fire, loadouts).map(Some)
        }
        (None, Some(_), Some(buff)) if weapon.fog.is_none() => {
            let [range, life] = ground_fire(weapon);
            loadouts
                .skill_effects
                .unit_oil(named, range, buff, life)
                .map(Some)
        }
        _ => Err(Error::new(
            "a hit that leaves an oil with no buff, or two terrains, is not read",
        )),
    }
}

/// The fire's range and life time, Q32.32 metres and seconds, as
/// `ExtraSkillProvider.AddEffect` writes them onto the unit: the skill's
/// splash, and the row's first `fireLifeTime`, a fire's or an oil's.
fn ground_fire(weapon: &ExtraWeaponConfig) -> [i64; 2] {
    let life = weapon
        .fire
        .as_ref()
        .map(|fire| &fire.life_time)
        .or_else(|| weapon.oil.as_ref().map(|oil| &oil.fire_life_time))
        .and_then(|life| life.first().copied())
        .unwrap_or(0.0);
    [
        crate::rules::metres_q32(weapon.attack.splash_radius),
        crate::rules::metres_q32(life),
    ]
}

/// What an extra weapon writes onto its unit's `DataSet`: where its row burns
/// (`GetFireLifeTime` above zero), `ExtraSkillProvider.AddEffect` adds the
/// fire's range and life time through `MechDataModifer.AddData`.
fn extra_weapon_corrections(weapon: &ExtraWeaponConfig) -> Vec<(Channel, Entry)> {
    let [range, life] = ground_fire(weapon);
    if life <= 0 {
        return Vec::new();
    }
    [
        (Index::GroundFireRange, range),
        (Index::GroundFireLifeTime, life),
    ]
    .into_iter()
    .map(|(index, value)| {
        (
            Channel::Unit,
            Entry {
                index,
                source: "extra weapon",
                correction: Correction::Value(value),
            },
        )
    })
    .collect()
}

/// The fire a unit's technology makes each hit of its main skill leave
/// (`FireIntensifyEffectProvider`). `AddEffect` writes the fire's range and
/// life time onto the unit (`MechDataModifer.AddData`), and
/// `PerformHitEffect` leaves the unit's fire, which
/// `GroundFireController.GetFireMech` makes of those numbers. An extra weapon
/// writes its own fire's numbers there too, which would sum with them; a unit
/// with both is not measured.
fn main_fire(
    type_name: &str,
    level: i64,
    side: &SidePlan,
    extra_weapons: &[ExtraWeapon],
    loadouts: &Loadouts,
    corrections: &mut Vec<(Channel, Entry)>,
) -> Result<Option<TerrainSpec>> {
    let Some([range, life]) =
        loadouts
            .technologies
            .fire_intensify(&side.techs.units, type_name, level)?
    else {
        return Ok(None);
    };
    if extra_weapons
        .iter()
        .any(|weapon| !extra_weapon_corrections(&weapon.rules).is_empty())
    {
        return Err(Error::new(format!(
            "unit type {type_name:?} has a fire technology and an extra weapon that burns, \
             whose fires' numbers sum, which is not measured"
        )));
    }
    corrections.extend(
        [
            (Index::GroundFireRange, range),
            (Index::GroundFireLifeTime, life),
        ]
        .into_iter()
        .map(|(index, value)| {
            (
                Channel::Unit,
                Entry {
                    index,
                    source: "FireIntensifyEffectProvider",
                    correction: Correction::Value(value),
                },
            )
        }),
    );
    loadouts.skill_effects.unit_fire(range, life).map(Some)
}

/// The extra weapons a unit's technologies add beside its main skill
/// (`ExtraWeaponTech`), or `None` with a refusal kept.
///
/// What a source writes onto a skill reaches an extra skill only where
/// `SkillDataModifier.AvaliableCheck` lets it ([`reaching_extra_skill`]):
/// an officer and a technology of the units these weapons serve only a skill
/// with a damage rate, and an equipment through its `extraSkillEffect` and
/// an Energy Tower skill always. An extra skill reads its damage, its range,
/// its interval and its splash through that `DataSet` as the main skill does;
/// a unit another correction reaches is refused.
fn extra_weapons(
    side_name: &str,
    (type_name, level): (&str, i64),
    equipment: &[i32],
    rules: &UnitConfig,
    side: &SidePlan,
    loadouts: &Loadouts,
    refused: &mut Refusals,
) -> Option<Vec<ExtraWeapon>> {
    let mut weapons = Vec::new();
    let researched = |weapon: &&ExtraWeaponConfig| side.techs.units.contains(&weapon.technology);
    let unit_fire = unit_ground_fire(rules.extra_weapons.iter().filter(researched));
    for weapon in rules.extra_weapons.iter().filter(researched) {
        let named = format!("technology {}", weapon.technology);
        let on_unit = |error: Error| {
            error.context(format!(
                "side {side_name} unit type {type_name:?} technology {}",
                weapon.technology
            ))
        };
        let buff = match &weapon.buff {
            None => None,
            Some(buff) => Some(refused.hold(technology_buff(&named, buff).map_err(on_unit))?),
        };
        let terrain = refused.hold(
            extra_weapon_terrain(weapon, &named, buff, unit_fire, loadouts).map_err(on_unit),
        )?;
        let dead_fire = match weapon
            .explosion
            .as_ref()
            .and_then(|explosion| explosion.dead_fire)
        {
            None => None,
            Some(fire) => Some(
                refused.hold(
                    loadouts
                        .skill_effects
                        .unit_fire(
                            crate::rules::metres_q32(fire.radius),
                            crate::rules::metres_q32(fire.life_time),
                        )
                        .map_err(on_unit),
                )?,
            ),
        };
        let (skill_corrections, reaching) =
            reaching_extra_skill(weapon, (type_name, level), equipment, rules, side, loadouts);
        if !reaching.is_empty() {
            refused.push(format!(
                "side {side_name} unit type {type_name:?} carries an extra weapon that {} \
                 reaches with a correction other than damage, and how one composes on an \
                 extra skill is not measured",
                reaching.join(" and ")
            ));
            return None;
        }
        // A grouped row on a unit whose main skill holds a group joins that
        // group (`FightSkillFactory.PrepareGroupedSkill`): its skills are the
        // group's next slots, which run on the main skill's numbers here, so
        // a row joins only where its numbers are those but for its range, its
        // attack angle and its weapons.
        let joins_main_group = weapon
            .attack
            .weapons
            .mode
            .joins_main_group(rules.attack.weapons.mode);
        if joins_main_group && !joins_as_main_slots(weapon, rules) {
            refused.push(format!(
                "side {side_name} unit type {type_name:?} technology {}: its skills join the \
                 main skill's group with numbers of their own beyond their range, attack \
                 angle and weapons, which is not measured",
                weapon.technology
            ));
            return None;
        }
        weapons.push(ExtraWeapon {
            rules: weapon.clone(),
            terrain,
            buff,
            dead_fire,
            joins_main_group,
            skill_corrections,
        });
    }
    Some(weapons)
}

/// `MeleeModeEffectSystem.UpdateMainSkillAmmoCapacity`: the rounds a melee
/// mode gives its unit's main skill, its `GetAmmoCount`, and its
/// `GetExtraAmmoCount` more when the unit holds an extra skill its melee
/// skill names incompatible (`HasIncompatibleSkill`): a Centurion with Dual
/// Wield holds forty.
pub(crate) fn melee_rounds(melee: &crate::modifier::MeleeMode, weapons: &[ExtraWeapon]) -> u32 {
    let incompatible = weapons
        .iter()
        .filter(|weapon| weapon.rules.skill == melee.skill)
        .filter_map(|weapon| weapon.rules.preemptive.as_ref()?.ammo_empty.as_ref())
        .any(|ammo| {
            weapons
                .iter()
                .any(|weapon| ammo.incompatible.contains(&weapon.rules.skill))
        });
    if incompatible {
        melee.ammo.saturating_add(melee.extra_ammo)
    } else {
        melee.ammo
    }
}

/// `AirAttackEffectProvider.SwitchMechAirAttackEnabled`: an air-attack
/// technology adds -1 to the main skill's `AirAttackValue` if its row attacks
/// aircraft and 1 otherwise, so a Fang with Grenade Launcher attacks none and
/// an Arclight with Anti-Aircraft Ammunition attacks them. Where the row's
/// `extraSkillEffect` says so, each extra skill holding its own `DataSet`
/// gains the same, as a Tarantula's Spider Mine does; one with a damage rate
/// holds the main skill's.
fn switch_air_attack(
    main_skill: &MainSkill,
    rules: &UnitConfig,
    corrections: &mut Vec<(Channel, Entry)>,
    extra_weapons: &mut [ExtraWeapon],
) {
    let Some(air_attack) = main_skill.air_attack else {
        return;
    };
    let entry = Entry {
        index: Index::AttackValueFor(UnitDomain::Air),
        source: TECHNOLOGY_SOURCE,
        correction: Correction::Value(if rules.attack.targets.air { -1 } else { 1 }),
    };
    corrections.push((Channel::Skill, entry));
    if air_attack.extra_skills {
        for weapon in extra_weapons
            .iter_mut()
            .filter(|weapon| weapon.rules.damage_rate <= 0.0)
        {
            weapon.skill_corrections.push(entry);
        }
    }
}

/// `AirAttackEffectProvider.Active` for an `AirAttackEquipment`: adds +1 to
/// `AirAttackValue` under `EQUIPMENT_SOURCE` when `inverse` is set and the
/// skill does not already attack air (or -1 when it does and `keep` is false).
fn apply_equipment_air_attack(
    air_attack: EquipmentAirAttack,
    rules: &UnitConfig,
    corrections: &mut Vec<(Channel, Entry)>,
    extra_weapons: &mut [ExtraWeapon],
) {
    if !air_attack.inverse {
        return;
    }
    let entry_for = |targets_air: bool| -> Option<Entry> {
        if targets_air && air_attack.keep {
            return None;
        }
        Some(Entry {
            index: Index::AttackValueFor(UnitDomain::Air),
            source: EQUIPMENT_SOURCE,
            correction: Correction::Value(if targets_air { -1 } else { 1 }),
        })
    };
    if let Some(entry) = entry_for(rules.attack.targets.air) {
        corrections.push((Channel::Skill, entry));
    }
    if air_attack.extra_skills {
        for weapon in extra_weapons
            .iter_mut()
            .filter(|weapon| weapon.rules.damage_rate <= 0.0)
        {
            if let Some(entry) = entry_for(weapon.rules.attack.targets.air) {
                weapon.skill_corrections.push(entry);
            }
        }
    }
}

/// What a `FlyTech` writes onto its unit's skills
/// (`SkillDataModifier.AddData`, `FlyTechData.GetIsInverseAirAttack`): its
/// `canAttackAir` is set where its type is on the ground
/// (`FlyTechData.PreProcess`), and when that differs from whether the main
/// skill attacks aircraft, each skill it reaches has its `AirAttackValue`
/// turned the other way by its own row, -1 for one that attacks aircraft and
/// +1 for one that does not: a Void Eye in the air attacks aircraft too, and
/// a Wraith on the ground and its extra skills no longer do.
fn invert_air_attack(
    fly: crate::modifier::FlyTech,
    rules: &UnitConfig,
    corrections: &mut Vec<(Channel, Entry)>,
    extra_weapons: &mut [ExtraWeapon],
) {
    let can_attack_air = rules.domain != UnitDomain::Air;
    if can_attack_air == rules.attack.targets.air {
        return;
    }
    let turned = |air: bool| Entry {
        index: Index::AttackValueFor(UnitDomain::Air),
        source: TECHNOLOGY_SOURCE,
        correction: Correction::Value(if air { -1 } else { 1 }),
    };
    corrections.push((Channel::Skill, turned(rules.attack.targets.air)));
    if fly.extra_skills {
        for weapon in extra_weapons
            .iter_mut()
            .filter(|weapon| weapon.rules.damage_rate <= 0.0)
        {
            let entry = turned(weapon.rules.attack.targets.air);
            weapon.skill_corrections.push(entry);
        }
    }
}

/// What writes onto one extra skill's numbers (`SkillDataModifier.AvaliableCheck`):
/// an equipment through its `extraSkillEffect`, unless the skill ignores
/// equipment, and an Energy Tower skill always, and, onto a skill with a damage rate, what reaches the main skill
/// too (`IsMainSkillEffect`), which every officer, technology of a unit and
/// equipment answers: the skill corrections that reach a skill without a
/// damage rate, and the sources that write it a number other than damage and
/// range, which no skill here reads. A skill whose range is the main skill's
/// with its own added (`useMainSkillRange`, or a grouped row's `ParentSkill`)
/// never reads its own range property, and a melee skill's reads no
/// correction, so a range reaching either changes nothing; one of its own
/// range without a damage rate composes it, and one with a rate is refused.
fn reaching_extra_skill(
    weapon: &ExtraWeaponConfig,
    (type_name, level): (&str, i64),
    equipment: &[i32],
    rules: &UnitConfig,
    side: &SidePlan,
    loadouts: &Loadouts,
) -> (Vec<Entry>, Vec<String>) {
    let rated = weapon.damage_rate > 0.0;
    let parent_range = weapon.use_main_skill_range || weapon.attack.weapons.makes_group();
    // A range reaches a skill of its own range without a damage rate, which
    // holds what reaches it alone; a melee skill's range reads no correction.
    let range_read = parent_range || weapon.attack.melee || !rated;
    // Its damage, interval and splash read its `DataSet` as the main skill's
    // do ([`crate::data::Stats::interval_of`], [`crate::data::Stats::splash_of`]).
    let read = |index: Index| {
        matches!(
            index,
            Index::AttackDamage
                | Index::DamageReduceRateBase
                | Index::DamagePerKill
                | Index::AttackInterval
                | Index::SplashRange
        ) || (index == Index::AttackRange && range_read)
    };
    let mut sources = Vec::new();
    for &id in equipment {
        if !weapon.ignore_equipment && (rated || loadouts.equipment.reaches_extra_skills(id)) {
            sources.push((
                format!("equipment {id}"),
                loadouts.equipment.corrections(id, rules),
            ));
        }
    }
    for &id in &side.energy_tower_skills {
        sources.push((
            format!("energy tower skill {id}"),
            loadouts
                .energy_tower
                .corrections(std::slice::from_ref(&id), rules),
        ));
    }
    if rated {
        for &id in &side.techs.officers {
            sources.push((
                format!("officer {id}"),
                loadouts
                    .officers
                    .corrections(std::slice::from_ref(&id), rules),
            ));
        }
        for &id in &side.techs.units {
            sources.push((
                format!("technology {id}"),
                loadouts
                    .technologies
                    .corrections(std::slice::from_ref(&id), type_name, level),
            ));
        }
    }
    let mut corrections = Vec::new();
    let mut reaching = Vec::new();
    for (named, written) in sources {
        // A source this build cannot apply is refused where it is asked for.
        let Ok(written) = written else {
            continue;
        };
        let on_skill = written
            .into_iter()
            .filter(|(channel, _)| *channel == Channel::Skill)
            .map(|(_, entry)| entry)
            .collect::<Vec<_>>();
        if on_skill.iter().any(|entry| !read(entry.index)) {
            reaching.push(named);
        } else if !rated {
            corrections.extend(on_skill);
        }
    }
    (corrections, reaching)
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
    use crate::rules::SimulationConfig;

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
    fn formation_index_preserves_native_declaration_order_before_seeded_generation() {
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

    /// An officer reaches the fight as corrections on the units it targets.
    ///
    /// The game agrees to the tick: the same officer on the same Marksman,
    /// shooting a Rhino, is `tests/modifier/officer-composition-once.yaml`,
    /// recorded natively.
    #[test]
    fn an_officer_writes_onto_the_units_it_reaches() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "blue:\n  units:",
            "blue:\n  officers: [advanced_offensive_tactics]\n  units:",
        );
        let layout = compile_default(&value).unwrap();
        let blue = &layout.placements[0];
        assert_eq!(blue.type_name, "marksman");
        assert_eq!(blue.effects.corrections.len(), 1, "one officer, one rate");
        assert_eq!(blue.effects.corrections[0].0, Channel::Skill);
        assert!(
            layout.placements[1].effects.corrections.is_empty(),
            "the other side holds no officer"
        );
    }

    /// An officer that only touches a ledger reaches the fight as nothing,
    /// rather than as a refusal.
    #[test]
    fn an_officer_with_no_combat_effect_compiles_to_no_correction() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "blue:\n  units:",
            "blue:\n  officers: [supply_specialist]\n  units:",
        );
        let layout = compile_default(&value).unwrap();
        assert_eq!(layout.placements[0].effects.corrections.as_slice(), []);
    }

    /// A technology reaches the fight as corrections on the units its table
    /// row names, and on nothing else.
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
        assert_eq!(blue.effects.corrections.len(), 1, "forty metres of range");
        assert_eq!(blue.effects.corrections[0].0, Channel::Skill);
        assert_eq!(layout.placements[1].effects.corrections.as_slice(), []);
    }

    /// A Defensive Wall reaches the fight as the five buildings it is, and
    /// the layout that carries it compiles.
    #[test]
    fn a_wall_reaches_the_fight_as_five_buildings() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let value = LAYOUT.replace(
            "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
            "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\n  constructions: [{name: defensive_wall, index: 0, position: {x: 140, y: -105}}]",
        );
        let layout = compile_default(&value).unwrap();
        assert_eq!(layout.constructions.len(), 5);
        assert_eq!(
            layout
                .constructions
                .iter()
                .map(|building| building.x / 1_000)
                .collect::<Vec<_>>(),
            [116, 128, 140, 152, 164]
        );
    }

    /// A turret beside an officer and a technology is placed as it is alone:
    /// neither reaches a construction, so its skill keeps the row's numbers.
    #[test]
    fn a_turret_beside_an_officer_is_placed() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let turret = LAYOUT.replace(
            "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
            "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]\n  constructions: [{name: rapid_fire_turret, index: 1, position: {x: 140, y: -100}}]",
        );
        let alone = compile_default(&turret).unwrap();
        assert!(alone.constructions[0].skill.is_some(), "the turret fires");
        let with_officer = turret.replace(
            "blue:\n",
            "blue:\n  officers: [advanced_offensive_tactics]\n  techs:\n    marksman: [range_enhancement]\n",
        );
        assert_ne!(with_officer, turret, "the fixture carries an officer");
        let beside = compile_default(&with_officer).unwrap();
        assert_eq!(
            format!("{:?}", beside.constructions),
            format!("{:?}", alone.constructions)
        );
    }

    #[test]
    fn restores_standing_oil_with_the_cells_a_point_holds() {
        let _scope = mechcore_document::CompiledCatalog::enter_scope(
            mechcore_document::CompiledCatalog::test_mechabellum(),
        );
        let standing = |grid: &str| {
            LAYOUT.replace(
                "units: [{name: marksman, index: 0, position: {x: 0, y: -50}}]",
                &format!(
                    "units: [{{name: marksman, index: 0, position: {{x: 0, y: -50}}}}]\n  \
                     battle_skills: [{{name: sticky_oil_bomb, standing: {{control_points: \
                     [{{x: -60, y: 40}}, {{x: 60, y: 40}}]{grid}}}}}]"
                ),
            )
        };
        let layout = compile_default(&standing(", grid_rows: {0: [], 6: []}")).unwrap();
        assert_eq!(layout.standing_oil.len(), 1);
        assert_eq!(layout.standing_oil[0].points, [(0, None), (6, None)]);
        let mut rows = vec![4095; 12];
        rows[0] = 1;
        let layout = compile_default(&standing(&format!(
            ", grid_rows: {{0: [{}]}}",
            rows.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        )))
        .unwrap();
        assert_eq!(layout.standing_oil[0].points, [(0, Some(rows))]);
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
