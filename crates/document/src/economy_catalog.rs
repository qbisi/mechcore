//! Build-pinned game economy and decision-space catalog exported via `mechcore rpc catalog`.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
    CompiledCatalog,
    economy::{CardKind, Economy, OpeningKind, ReinforceLevel},
    experience::MAX_LEVEL,
    landing::GRID,
    names::{
        blueprint_name, commander_skill_name, energy_tower_skill_name, equipment_name,
        officer_name, unit_technology_name,
    },
    opening::{CHOOSE_COUNT, DIFFERENT_UNIT_FLOOR, maps, max_round, reactor_core},
    reinforcement::Config as ReinforcementConfig,
    transition::{
        BUY_COUNT_PER_ROUND, CONTRAPTION_RELEASES_PER_ROUND, EXTRA_BUYS, UNLOCK_COUNT_PER_ROUND,
    },
};

const FLANK_OPEN_ROUND: i32 = 2;

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyCatalog {
    pub constants: EconomyConstants,
    pub round_supply: EconomyRoundSupplySpec,
    pub board: EconomyBoardSpec,
    pub maps: BTreeMap<String, EconomyMapSpec>,
    pub units: BTreeMap<String, EconomyUnitSpec>,
    pub constructions: BTreeMap<String, EconomyConstructionSpec>,
    pub contraptions: BTreeMap<String, EconomyContraptionSpec>,
    pub technologies: BTreeMap<String, BTreeMap<String, EconomyTechnologySpec>>,
    pub equipments: BTreeMap<String, EconomyEquipmentSpec>,
    pub officers: BTreeMap<String, EconomyOfficerSpec>,
    pub blueprints: BTreeMap<String, EconomyBlueprintSpec>,
    pub tower_strengthen: Vec<EconomyTowerStrengthenSpec>,
    pub energy_tower_skills: BTreeMap<String, EconomyEnergyTowerSkillSpec>,
    pub commander_skills: BTreeMap<String, EconomyCommanderSkillSpec>,
    pub advance_teams: BTreeMap<String, EconomyAdvanceTeamSpec>,
    pub reinforcements: EconomyReinforcementsSpec,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyConstants {
    pub buys_per_round: i32,
    pub unlocks_per_round: i32,
    pub contraptions_per_round: i32,
    pub base_equipment_slots: usize,
    pub max_unit_level: i32,
    pub max_tower_strengthen_level: i32,
    pub default_tech_limit: usize,
    pub technology_repeat_step: i32,
    pub reinforce_decline: i32,
    pub reinforce_levels: Vec<EconomyReinforceLevelSpec>,
    pub opening_choose_count: usize,
    pub opening_different_unit_floor: i32,
    pub flank_open_round: i32,
    pub grid_size: i64,
    pub ordinary_reinforcement_count: usize,
    pub unit_reinforcement_count: usize,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyReinforceLevelSpec {
    pub level: i32,
    pub supply: i32,
}

impl From<&ReinforceLevel> for EconomyReinforceLevelSpec {
    fn from(value: &ReinforceLevel) -> Self {
        Self {
            level: value.level,
            supply: value.supply,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyRoundSupplySpec {
    pub first: i32,
    pub increase: i32,
    pub max: i32,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyRectSpec {
    pub min_x: i64,
    pub min_y: i64,
    pub max_x: i64,
    pub max_y: i64,
}

impl From<crate::territory::Rect> for EconomyRectSpec {
    fn from(rect: crate::territory::Rect) -> Self {
        Self {
            min_x: rect.min_x,
            min_y: rect.min_y,
            max_x: rect.max_x,
            max_y: rect.max_y,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyBoardSpec {
    pub main: EconomyRectSpec,
    pub left_flank: EconomyRectSpec,
    pub right_flank: EconomyRectSpec,
    pub bound: EconomyRectSpec,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyMapSpec {
    pub max_round: i32,
    pub blue_reactor_core: i32,
    pub red_reactor_core: i32,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyUnitSpec {
    pub supply: i32,
    pub unlock_supply: i32,
    pub upgrade_supply: i32,
    pub wears_equipment: bool,
    pub tech_limit: usize,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyConstructionSpec {
    pub recover_supply: i32,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyContraptionSpec {
    pub supply: i32,
    pub requires_free_footprint: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyTechnologySpec {
    pub supply: i32,
    #[serde(skip_serializing_if = "is_false")]
    pub grants_mobility: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyEquipmentSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_supply: Option<i32>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
    #[serde(skip_serializing_if = "is_false")]
    pub grants_mobility: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyOpeningUnitSpec {
    pub unit: String,
    pub level: i32,
    pub unlock_round: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyOfficerSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_supply: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_reactor_core: Option<i32>,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub unit_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub technology_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub first_round_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub granted_supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub extra_buys: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub equipment_slots: i32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub active_rounds: Vec<i32>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commander_skills: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub equipment: Vec<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub random_equipment: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_unit: Option<EconomyOpeningUnitSpec>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prevents_unit_reinforcements: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyBlueprintSpec {
    pub supply: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grants_skill: Option<String>,
    #[serde(skip_serializing_if = "is_false")]
    pub grants_combat_modifier: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predecessor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub successor: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyTowerStrengthenSpec {
    pub level: i32,
    pub supply: i32,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyEnergyTowerSkillSpec {
    pub supply: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub granted: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub owed: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub extra_buys: i32,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct EconomyCommanderSkillSpec {
    pub phase: &'static str,
    pub initial_cooldown: i32,
    pub cooldown: i32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub card_supply: Option<i32>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyAdvanceTeamSpec {
    pub units: Vec<String>,
    pub reactor_core: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyReinforcementsSpec {
    pub ordinary_cards: BTreeMap<String, EconomyOrdinaryCardSpec>,
    pub level_four_skills: Vec<String>,
    pub level_weights: BTreeMap<String, Vec<usize>>,
    pub unit_cards: Vec<EconomyUnitCardSpec>,
    pub unit_pools: BTreeMap<String, EconomyUnitPoolSpec>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EconomyCardKind {
    CommanderSkill,
    Equipment,
    Officer,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomySupplyShareSpec {
    pub low: i64,
    pub high: i64,
    pub units: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyOrdinaryCardSpec {
    pub kind: EconomyCardKind,
    pub supply: i32,
    pub level: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub group: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub earliest: i32,
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub latest: i32,
    #[serde(skip_serializing_if = "is_false")]
    pub repeated: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub absent_units: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supply_share: Option<EconomySupplyShareSpec>,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyUnitCardSpec {
    pub name: String,
    pub unit: String,
    pub squads: i32,
    pub level: i32,
    pub from_round: i32,
    pub supply: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct EconomyUnitPoolSpec {
    pub rounds: Vec<i32>,
    pub decline_supply: Vec<i32>,
}

fn resolve_known_units(catalog: &CompiledCatalog, ids: &[i32]) -> Vec<String> {
    let mut resolved: Vec<String> = ids
        .iter()
        .filter_map(|&id| {
            catalog
                .unit_type_from_id(id)
                .map(|(name, _)| name.to_owned())
        })
        .collect();
    resolved.sort();
    resolved.dedup();
    resolved
}

fn unit_name(catalog: &CompiledCatalog, unit_id: i32) -> Result<String, String> {
    catalog
        .unit_type_from_id(unit_id)
        .map(|(name, _)| name.to_owned())
        .ok_or_else(|| format!("economy catalog cannot resolve unit id {unit_id}"))
}

fn build_constants(catalog: &CompiledCatalog) -> EconomyConstants {
    let economy = &catalog.economy;
    let reinf = &catalog.reinforcement;
    EconomyConstants {
        buys_per_round: BUY_COUNT_PER_ROUND,
        unlocks_per_round: UNLOCK_COUNT_PER_ROUND,
        contraptions_per_round: CONTRAPTION_RELEASES_PER_ROUND,
        base_equipment_slots: economy.equipment_slots(&[]),
        max_unit_level: MAX_LEVEL,
        max_tower_strengthen_level: catalog.towers.max_strengthen_level,
        default_tech_limit: catalog.bindings.default_research_limit,
        technology_repeat_step: economy.technology_repeat_step(),
        reinforce_decline: economy.reinforce_decline(),
        reinforce_levels: economy
            .reinforce_levels()
            .iter()
            .map(EconomyReinforceLevelSpec::from)
            .collect(),
        opening_choose_count: CHOOSE_COUNT,
        opening_different_unit_floor: DIFFERENT_UNIT_FLOOR,
        flank_open_round: FLANK_OPEN_ROUND,
        grid_size: GRID,
        ordinary_reinforcement_count: reinf.ordinary_count,
        unit_reinforcement_count: reinf.unit_count,
    }
}

fn build_maps() -> Result<BTreeMap<String, EconomyMapSpec>, String> {
    let mut map = BTreeMap::new();
    for map_id in maps()? {
        map.insert(
            map_id.to_string(),
            EconomyMapSpec {
                max_round: max_round(map_id)?,
                blue_reactor_core: reactor_core(map_id, 0)?,
                red_reactor_core: reactor_core(map_id, 1)?,
            },
        );
    }
    Ok(map)
}

fn build_units(catalog: &CompiledCatalog) -> Result<BTreeMap<String, EconomyUnitSpec>, String> {
    let mut map = BTreeMap::new();
    for row in catalog.economy.units_iter() {
        let name = unit_name(catalog, row.unit_id)?;
        map.insert(
            name,
            EconomyUnitSpec {
                supply: row.supply,
                unlock_supply: row.unlock_supply,
                upgrade_supply: row.upgrade_supply,
                wears_equipment: row.wears_equipment,
                tech_limit: catalog.research_limit(row.unit_id),
            },
        );
    }
    Ok(map)
}

fn build_constructions(economy: &Economy) -> BTreeMap<String, EconomyConstructionSpec> {
    economy
        .constructions_iter()
        .map(|(name, recover_supply)| (name.to_owned(), EconomyConstructionSpec { recover_supply }))
        .collect()
}

fn build_contraptions(
    catalog: &CompiledCatalog,
) -> Result<BTreeMap<String, EconomyContraptionSpec>, String> {
    let mut map = BTreeMap::new();
    for (id, supply) in catalog.economy.contraptions_iter() {
        let name = catalog
            .contraption_type_from_id(id)
            .ok_or_else(|| format!("economy catalog cannot resolve contraption id {id}"))?;
        map.insert(
            name.to_owned(),
            EconomyContraptionSpec {
                supply,
                requires_free_footprint: catalog.contraption_footprint(name).is_some(),
            },
        );
    }
    Ok(map)
}

fn build_technologies(
    catalog: &CompiledCatalog,
) -> Result<BTreeMap<String, BTreeMap<String, EconomyTechnologySpec>>, String> {
    let economy = &catalog.economy;
    let mut map: BTreeMap<String, BTreeMap<String, EconomyTechnologySpec>> = BTreeMap::new();
    for (unit_id, tech_ids) in economy.unit_technologies() {
        let u_name = unit_name(catalog, unit_id)?;
        let unit_entry = map.entry(u_name).or_default();
        for tech_id in tech_ids {
            let tech_name = unit_technology_name(unit_id, tech_id).ok_or_else(|| {
                format!("economy catalog missing name for tech {tech_id} on unit {unit_id}")
            })?;
            let supply = economy
                .technology(tech_id)
                .ok_or_else(|| format!("economy catalog missing price for tech {tech_id}"))?;
            let grants_mobility = catalog.is_mobility_tech(tech_id);
            unit_entry.insert(
                tech_name.to_owned(),
                EconomyTechnologySpec {
                    supply,
                    grants_mobility,
                },
            );
        }
    }
    Ok(map)
}

fn build_equipments(catalog: &CompiledCatalog) -> BTreeMap<String, EconomyEquipmentSpec> {
    let economy = &catalog.economy;
    let cards: BTreeMap<i32, &crate::economy::Card> = economy.cards_iter().collect();
    catalog
        .names
        .equipment
        .names
        .iter()
        .map(|(&id, name)| {
            let card = cards.get(&id).copied();
            (
                name.clone(),
                EconomyEquipmentSpec {
                    card_supply: card.map(|c| c.supply),
                    upgrade_supply: economy.equipment_upgrade_supply(id),
                    round_supply: economy.equipment_round_supply(id),
                    grants_mobility: catalog.is_mobility_equipment(id),
                },
            )
        })
        .collect()
}

fn build_officers(
    catalog: &CompiledCatalog,
) -> Result<BTreeMap<String, EconomyOfficerSpec>, String> {
    let economy = &catalog.economy;
    let reinf = &catalog.reinforcement;
    let cards: BTreeMap<i32, &crate::economy::Card> = economy.cards_iter().collect();
    let mut map = BTreeMap::new();
    for (&id, name) in &catalog.names.officers.names {
        let row = economy.officer(id);
        let card_supply = cards
            .get(&id)
            .filter(|c| c.kind == CardKind::Officer)
            .map(|c| c.supply);
        let opening_reactor_core = economy
            .advance_team(id)
            .filter(|team| team.kind == OpeningKind::Officer)
            .map(|team| team.reactor_core);

        let commander_skills = row
            .map(|r| {
                r.commander_skills
                    .iter()
                    .map(|&sid| {
                        commander_skill_name(sid)
                            .map(str::to_owned)
                            .ok_or_else(|| format!("officer {id} grants unknown skill {sid}"))
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();

        let equipment = row
            .map(|r| {
                r.equipment
                    .iter()
                    .map(|&eid| {
                        equipment_name(eid)
                            .map(str::to_owned)
                            .ok_or_else(|| format!("officer {id} grants unknown equipment {eid}"))
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();

        let opening_unit = row
            .and_then(|r| r.opening_unit)
            .map(|opening| {
                Ok::<_, String>(EconomyOpeningUnitSpec {
                    unit: unit_name(catalog, opening.unit)?,
                    level: opening.level,
                    unlock_round: opening.unlock_round,
                })
            })
            .transpose()?;

        let prevents_unit_reinforcements = reinf
            .prevented
            .get(&id)
            .map(|ids| resolve_known_units(catalog, ids))
            .unwrap_or_default();

        map.insert(
            name.clone(),
            EconomyOfficerSpec {
                card_supply,
                opening_reactor_core,
                unit_supply: row.map_or(0, |r| r.unit_supply),
                unlock_supply: row.map_or(0, |r| r.unlock_supply),
                technology_supply: row.map_or(0, |r| r.technology_supply),
                upgrade_supply: row.map_or(0, |r| r.upgrade_supply),
                shop_unit_level: row.map_or(0, |r| r.shop_unit_level),
                round_supply: row.map_or(0, |r| r.round_supply),
                first_round_supply: row.map_or(0, |r| r.first_round_supply),
                granted_supply: row.map_or(0, |r| r.granted_supply),
                extra_buys: if catalog.is_extra_deployment_officer(id) {
                    EXTRA_BUYS
                } else {
                    0
                },
                equipment_slots: row.map_or(0, |r| r.equipment_slots),
                units: row.map_or_else(Vec::new, |r| resolve_known_units(catalog, &r.units)),
                active_rounds: row.map_or_else(Vec::new, |r| r.active_round.clone()),
                commander_skills,
                equipment,
                random_equipment: row.is_some_and(|r| r.random_equipment),
                opening_unit,
                prevents_unit_reinforcements,
            },
        );
    }
    Ok(map)
}

fn build_blueprints(
    catalog: &CompiledCatalog,
) -> Result<BTreeMap<String, EconomyBlueprintSpec>, String> {
    let economy = &catalog.economy;
    let mut map = BTreeMap::new();
    for (&id, name) in &catalog.names.blueprints.names {
        let supply = economy
            .blueprint(id)
            .ok_or_else(|| format!("blueprint {id} ({name}) missing price"))?;
        let grants_skill = economy
            .blueprint_skill(id)
            .map(|sid| {
                commander_skill_name(sid)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("blueprint {id} grants unknown skill {sid}"))
            })
            .transpose()?;
        let predecessor = economy
            .blueprint_predecessor(id)
            .map(|pid| {
                blueprint_name(pid)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("blueprint {id} has unknown predecessor {pid}"))
            })
            .transpose()?;
        let successor = economy
            .blueprint_successor(id)
            .map(|sid| {
                blueprint_name(sid)
                    .map(str::to_owned)
                    .ok_or_else(|| format!("blueprint {id} has unknown successor {sid}"))
            })
            .transpose()?;
        map.insert(
            name.clone(),
            EconomyBlueprintSpec {
                supply,
                grants_skill,
                grants_combat_modifier: economy.blueprint_officer(id).is_some(),
                predecessor,
                successor,
            },
        );
    }
    Ok(map)
}

fn build_energy_tower_skills(
    catalog: &CompiledCatalog,
) -> Result<BTreeMap<String, EconomyEnergyTowerSkillSpec>, String> {
    let mut map = BTreeMap::new();
    for (id, skill) in catalog.economy.energy_tower_skills_iter() {
        let name = energy_tower_skill_name(id)
            .ok_or_else(|| format!("energy tower skill {id} missing public name"))?;
        map.insert(
            name.to_owned(),
            EconomyEnergyTowerSkillSpec {
                supply: skill.supply,
                granted: skill.granted,
                owed: skill.owed,
                shop_unit_level: skill.shop_unit_level,
                extra_buys: if catalog.is_mass_recruit_skill(id) {
                    EXTRA_BUYS
                } else {
                    0
                },
            },
        );
    }
    Ok(map)
}

fn build_commander_skills(
    catalog: &CompiledCatalog,
) -> Result<BTreeMap<String, EconomyCommanderSkillSpec>, String> {
    let economy = &catalog.economy;
    let cards: BTreeMap<i32, &crate::economy::Card> = economy.cards_iter().collect();
    let mut map = BTreeMap::new();
    for (id, cd) in economy.cooldowns_iter() {
        let name = commander_skill_name(id)
            .ok_or_else(|| format!("commander skill {id} missing public name"))?;
        let phase = if catalog.is_recovery_skill(id)
            || catalog.is_redeploy_skill(id)
            || catalog.is_training_skill(id)
        {
            "deployment"
        } else {
            let _ = catalog.battle_skill_type_from_id(id).ok_or_else(|| {
                format!("commander skill {id} ({name}) is neither deployment nor battle skill")
            })?;
            "battle"
        };
        let card_supply = cards
            .get(&id)
            .filter(|c| c.kind == CardKind::CommanderSkill)
            .map(|c| c.supply);
        map.insert(
            name.to_owned(),
            EconomyCommanderSkillSpec {
                phase,
                initial_cooldown: cd.initial,
                cooldown: cd.spent,
                card_supply,
            },
        );
    }
    Ok(map)
}

fn build_advance_teams(
    catalog: &CompiledCatalog,
) -> Result<BTreeMap<String, EconomyAdvanceTeamSpec>, String> {
    let mut map = BTreeMap::new();
    for (id, team) in catalog.economy.advance_teams() {
        if team.kind != OpeningKind::Units {
            continue;
        }
        let name = catalog
            .names
            .teams
            .name(id)
            .ok_or_else(|| format!("advance team {id} missing public name"))?;
        let units = team
            .units
            .iter()
            .map(|&uid| unit_name(catalog, uid))
            .collect::<Result<Vec<_>, _>>()?;
        map.insert(
            name.to_owned(),
            EconomyAdvanceTeamSpec {
                units,
                reactor_core: team.reactor_core,
            },
        );
    }
    Ok(map)
}

fn build_ordinary_cards(
    catalog: &CompiledCatalog,
    reinf: &ReinforcementConfig,
) -> Result<BTreeMap<String, EconomyOrdinaryCardSpec>, String> {
    let economy = &catalog.economy;
    let cards: BTreeMap<i32, &crate::economy::Card> = economy.cards_iter().collect();
    let mut ordinary_cards = BTreeMap::new();
    for (&id, card) in &reinf.cards {
        let row = cards
            .get(&id)
            .copied()
            .ok_or_else(|| format!("reinforcement card {id} missing price row"))?;
        let (kind, name) = match row.kind {
            CardKind::Officer => (
                EconomyCardKind::Officer,
                officer_name(id).ok_or_else(|| format!("officer card {id} missing public name"))?,
            ),
            CardKind::Equipment => (
                EconomyCardKind::Equipment,
                equipment_name(id)
                    .ok_or_else(|| format!("equipment card {id} missing public name"))?,
            ),
            CardKind::CommanderSkill => (
                EconomyCardKind::CommanderSkill,
                commander_skill_name(id)
                    .ok_or_else(|| format!("commander skill card {id} missing public name"))?,
            ),
            CardKind::AdvanceTeam => {
                return Err(format!(
                    "ordinary reinforcement card {id} has advance_team kind"
                ));
            }
        };
        let supply_share = card
            .supply_share
            .as_ref()
            .map(|share| EconomySupplyShareSpec {
                low: share.low,
                high: share.high,
                units: resolve_known_units(catalog, &share.units),
            });
        ordinary_cards.insert(
            name.to_owned(),
            EconomyOrdinaryCardSpec {
                kind,
                supply: row.supply,
                level: card.level,
                group: card.group,
                earliest: card.earliest,
                latest: card.latest,
                repeated: card.repeated,
                absent_units: resolve_known_units(catalog, &card.absent_units),
                supply_share,
            },
        );
    }
    Ok(ordinary_cards)
}

fn build_unit_cards(catalog: &CompiledCatalog) -> Result<Vec<EconomyUnitCardSpec>, String> {
    let mut unit_cards: Vec<EconomyUnitCardSpec> = catalog
        .economy
        .unit_reinforcements_iter()
        .map(|(id, uc)| {
            let name = catalog
                .names
                .unit_cards
                .get(&id)
                .cloned()
                .ok_or_else(|| format!("unit reinforcement {id} missing name"))?;
            Ok(EconomyUnitCardSpec {
                name,
                unit: unit_name(catalog, uc.unit)?,
                squads: uc.squads,
                level: uc.level,
                from_round: uc.from_round,
                supply: uc.supply,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    unit_cards.sort_by(|a, b| {
        (a.from_round, &a.name, a.squads, a.level).cmp(&(b.from_round, &b.name, b.squads, b.level))
    });
    Ok(unit_cards)
}

fn build_reinforcements(
    catalog: &CompiledCatalog,
    reinf: &ReinforcementConfig,
) -> Result<EconomyReinforcementsSpec, String> {
    let ordinary_cards = build_ordinary_cards(catalog, reinf)?;
    let level_four_skills = reinf
        .level_four_skills
        .iter()
        .filter_map(|&id| commander_skill_name(id).map(str::to_owned))
        .collect();
    let level_weights = reinf
        .weights
        .iter()
        .map(|(round, weights)| (round.to_string(), weights.clone()))
        .collect();
    let unit_cards = build_unit_cards(catalog)?;
    let unit_pools = reinf
        .pools
        .iter()
        .map(|(id, pool)| {
            (
                id.to_string(),
                EconomyUnitPoolSpec {
                    rounds: pool.rounds.clone(),
                    decline_supply: pool.decline_supply.clone(),
                },
            )
        })
        .collect();

    Ok(EconomyReinforcementsSpec {
        ordinary_cards,
        level_four_skills,
        level_weights,
        unit_cards,
        unit_pools,
    })
}

/// Builds the complete static economy and decision-space catalog from a compiled catalog.
///
/// # Errors
///
/// Returns an error if any economy, opening, or reinforcement table fails
/// validation or name resolution.
pub fn economy_catalog_with(catalog: &CompiledCatalog) -> Result<EconomyCatalog, String> {
    let economy = &catalog.economy;
    let reinf = &catalog.reinforcement;
    let t = catalog.territory();

    Ok(EconomyCatalog {
        constants: build_constants(catalog),
        round_supply: EconomyRoundSupplySpec {
            first: economy.round_supply().first,
            increase: economy.round_supply().increase,
            max: economy.round_supply().max,
        },
        board: EconomyBoardSpec {
            main: t.main.into(),
            left_flank: t.left_flank.into(),
            right_flank: t.right_flank.into(),
            bound: t.bound.into(),
        },
        maps: build_maps()?,
        units: build_units(catalog)?,
        constructions: build_constructions(economy),
        contraptions: build_contraptions(catalog)?,
        technologies: build_technologies(catalog)?,
        equipments: build_equipments(catalog),
        officers: build_officers(catalog)?,
        blueprints: build_blueprints(catalog)?,
        tower_strengthen: economy
            .tower_strengthen_iter()
            .map(|(level, supply)| EconomyTowerStrengthenSpec { level, supply })
            .collect(),
        energy_tower_skills: build_energy_tower_skills(catalog)?,
        commander_skills: build_commander_skills(catalog)?,
        advance_teams: build_advance_teams(catalog)?,
        reinforcements: build_reinforcements(catalog, reinf)?,
    })
}

/// Builds the complete static economy and decision-space catalog for the active build.
///
/// # Errors
///
/// Returns an error if any embedded economy, opening, or reinforcement table fails
/// validation or name resolution.
pub fn economy_catalog() -> Result<EconomyCatalog, String> {
    CompiledCatalog::try_with_current(economy_catalog_with)
}

#[cfg(test)]
mod tests {
    use super::economy_catalog;

    #[test]
    fn economy_catalog_covers_full_economy_closure() {
        let cat = economy_catalog().expect("economy catalog builds cleanly");
        assert_eq!(cat.constants.buys_per_round, 2);
        assert_eq!(cat.constants.unlocks_per_round, 1);
        assert_eq!(cat.constants.contraptions_per_round, 8);
        assert_eq!(cat.constants.technology_repeat_step, 200);
        assert_eq!(cat.constants.reinforce_decline, 50);
        assert_eq!(cat.constants.reinforce_levels.len(), 4);
        assert_eq!(cat.round_supply.first, 200);
        assert_eq!(cat.round_supply.increase, 200);
        assert_eq!(cat.round_supply.max, 4000);
        assert_eq!(cat.maps.len(), 6);
        assert_eq!(cat.maps["1012"].max_round, 13);
        assert_eq!(cat.units.len(), 33);
        assert_eq!(cat.units["fortress"].supply, 400);
        assert_eq!(cat.units["fortress"].unlock_supply, 200);
        assert_eq!(cat.units["fortress"].upgrade_supply, 200);
        assert_eq!(cat.units["fortress"].tech_limit, 4);
        assert!(cat.units["fortress"].wears_equipment);
        assert!(!cat.units["war_factory"].wears_equipment);
        assert_eq!(cat.units["war_factory"].tech_limit, 6);
        assert_eq!(cat.constructions.len(), 3);
        assert_eq!(cat.constructions["defensive_wall"].recover_supply, 50);
        assert_eq!(cat.contraptions.len(), 3);
        assert_eq!(cat.contraptions["missile"].supply, 50);
        assert!(!cat.contraptions["missile"].requires_free_footprint);
        assert!(cat.contraptions["interceptor"].requires_free_footprint);
        assert_eq!(cat.technologies.len(), 33);
        assert!(cat.technologies["wasp"]["jump_drive"].grants_mobility);
        assert_eq!(cat.equipments.len(), 23);
        assert!(cat.equipments["deployment_module"].grants_mobility);
        assert_eq!(cat.equipments["enhancement_module"].upgrade_supply, -100);
        assert_eq!(cat.equipments["dominion_core"].round_supply, 50);
        assert_eq!(cat.officers.len(), 104);
        assert_eq!(cat.officers["supply_specialist"].round_supply, 50);
        assert_eq!(cat.officers["additional_deployment_slot"].extra_buys, 1);
        assert_eq!(cat.officers["equipment_expansion"].equipment_slots, 1);
        assert_eq!(cat.blueprints.len(), 7);
        assert_eq!(
            cat.blueprints["field_recovery"].grants_skill.as_deref(),
            Some("field_recovery")
        );
        assert_eq!(
            cat.blueprints["attack_enhancement"].successor.as_deref(),
            Some("attack_enhancement_ii")
        );
        assert_eq!(cat.tower_strengthen.len(), 4);
        assert_eq!(cat.energy_tower_skills.len(), 5);
        assert_eq!(cat.energy_tower_skills["rapid_resupply"].granted, 200);
        assert_eq!(cat.energy_tower_skills["rapid_resupply"].owed, 300);
        assert_eq!(cat.energy_tower_skills["mass_recruitment"].extra_buys, 1);
        assert_eq!(
            cat.energy_tower_skills["elite_recruitment"].shop_unit_level,
            1
        );
        assert_eq!(cat.commander_skills.len(), 25);
        assert_eq!(cat.commander_skills["field_recovery"].phase, "deployment");
        assert_eq!(cat.commander_skills["nuke"].initial_cooldown, 1);
        assert_eq!(cat.commander_skills["nuke"].cooldown, 4);
        assert_eq!(cat.advance_teams.len(), 29);
        assert_eq!(cat.reinforcements.ordinary_cards.len(), 128);
        assert_eq!(cat.reinforcements.unit_cards.len(), 537);
        assert_eq!(cat.reinforcements.unit_pools.len(), 55);
        assert_eq!(cat.reinforcements.level_weights.len(), 3);
    }
}
