//! What a decision costs, and what a round pays out.
//!
//! Prices and payouts come from the single active catalog under `catalogs/`.
//! A price is never inferred: a decision this build has no price for is an
//! error rather than a zero, because a ledger that quietly prices something at
//! nothing closes by accident.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub use mechcore_modpack::RoundSupply;
use mechcore_modpack::pack_rules::{
    GrantPayload, GrantSpec, GrantTiming, ModeResolvedIds, ModeRulesSpec, PackRules, ResolvedIds,
    StructureSpec,
};

/// The prices and payouts of one build.
#[derive(Clone, Debug)]
pub struct Economy {
    units: BTreeMap<i32, UnitPrice>,
    unit_wears_equipment: BTreeMap<i32, bool>,
    technologies: BTreeMap<i32, i32>,
    /// Which unit each technology belongs to, so a repeat can be counted.
    technology_owner: BTreeMap<i32, i32>,
    technology_repeat_step: i32,
    cards: BTreeMap<i32, Card>,
    equipment_modifiers: BTreeMap<i32, EquipmentEconomy>,
    advance_teams: BTreeMap<i32, AdvanceTeam>,
    unit_reinforcements: BTreeMap<i32, UnitReinforcement>,
    officers: BTreeMap<i32, Officer>,
    blueprints: BTreeMap<i32, Blueprint>,
    blueprint_successors: BTreeMap<i32, i32>,
    tower_strengthen: BTreeMap<String, BTreeMap<i32, i32>>,
    energy_tower_skills: BTreeMap<i32, EnergyTowerSkill>,
    round_supply: RoundSupply,
    constructions: BTreeMap<String, i32>,
    contraptions: BTreeMap<i32, i32>,
    reinforce_decline: i32,
    cooldowns: BTreeMap<i32, Cooldown>,
}

/// A commander skill's two cooldowns, in rounds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Cooldown {
    /// Where a slot starts when the skill joins the panel.
    #[serde(rename = "initial_cooldown")]
    pub initial: i32,
    /// Where a slot goes when a round spends the skill.
    #[serde(rename = "cooldown")]
    pub spent: i32,
}

/// What one unit costs to buy, to unlock and to raise one level.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct UnitPrice {
    pub unit_id: i32,
    pub supply: i32,
    pub upgrade_supply: i32,
    #[serde(default)]
    pub unlock_supply: i32,
}

/// Economic modifiers carried by an equipment item while worn on an active
/// formation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct EquipmentEconomy {
    /// What wearing this adds to its side's income every round.
    #[serde(default)]
    pub round_supply: i32,
    /// What wearing this adds to (or subtracts from) the price of upgrading
    /// its formation.
    #[serde(default)]
    pub upgrade_supply: i32,
}

/// What kind of thing a card is, and so what taking it changes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CardKind {
    /// Grants the commander skill its own ID names.
    CommanderSkill,
    /// Grants the equipment its own ID names.
    Equipment,
    /// Grants the global perk its own ID names.
    Perk,
    /// Grants the unit-owned variant its own ID names.
    Variant,
    /// Hands out the units [`Economy::advance_team`] states.
    AdvanceTeam,
}

/// A card a match can offer.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Card {
    pub kind: CardKind,
    pub supply: i32,
}

/// What a side can pick as its opening in round 0.
#[derive(Clone, Debug, Deserialize)]
pub struct AdvanceTeam {
    pub kind: OpeningKind,
    /// One entry per formation it hands out, empty for a specialist.
    #[serde(default)]
    pub units: Vec<i32>,
    /// What picking it does to the reactor core, which is how the stronger
    /// openings are paid for.
    #[serde(default)]
    pub reactor_core: i32,
}

/// Resolved timing of a [`CompiledGrant`].
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CompiledGrantTiming {
    Round(i32),
    EveryRound,
    OnAcquire,
}

impl CompiledGrantTiming {
    /// Whether this grant fires at the opening of deployment `round`.
    #[must_use]
    pub const fn fires_on_round(self, round: i32) -> bool {
        match self {
            Self::Round(r) => r == round,
            Self::EveryRound => round >= 1,
            Self::OnAcquire => false,
        }
    }
}

/// Resolved payload of a [`CompiledGrant`], naming compiled entity IDs.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CompiledGrantPayload {
    Unlock { unit: i32 },
    Unit { unit: i32, level: i32 },
    Equipment { equipment: i32, count: usize },
    RandomEquipment { pool: Vec<i32> },
    Tactic { tactic: i32 },
}

/// One resolved timed grant on an [`Officer`] (or facility upgrade).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompiledGrant {
    pub timing: CompiledGrantTiming,
    pub payload: CompiledGrantPayload,
}

/// The two shapes an opening takes.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OpeningKind {
    /// Hands out the formations the row lists.
    Units,
    /// Grants the officer its own ID names.
    Officer,
}

/// A card that hands a side units.
///
/// No card in this build mixes two kinds, so one unit and a squad count say
/// what arrives, at one level for all of them.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct UnitReinforcement {
    pub supply: i32,
    pub unit: i32,
    pub squads: i32,
    pub level: i32,
    /// The first round the card can be offered.
    pub from_round: i32,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &T"
)]
fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

/// An officer that changes what its side pays, earns, or receives as grants.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Officer {
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unit_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub unlock_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub technology_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub upgrade_supply: i32,
    /// The level a unit the officer covers arrives at when bought.
    ///
    /// Bought levels are not free: purchasing pays the unit's base price plus
    /// one upgrade for each level above the first.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_unit_level: i32,
    /// Change to each round's unit purchase limit (positive adds extra buys,
    /// negative reduces them).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub shop_buy_count: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub round_supply: i32,
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub first_round_supply: i32,
    /// Extra equipment slots added to every formation of its side.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub equipment_slots: i32,
    /// Timed and on-acquire grants awarded by this officer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grants: Vec<CompiledGrant>,
    /// The units an economic modifier applies to. Empty applies to every unit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<i32>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct EnergyTowerSkill {
    /// Extra unit purchases granted for the rest of the round.
    #[serde(default)]
    pub shop_buy_count: i32,
    /// How much higher a unit bought after this skill arrives. Elite
    /// Recruitment raises the shop by one level for the rest of the round,
    /// which is a price as well as a level.
    #[serde(default)]
    pub shop_unit_level: i32,
    pub supply: i32,
    /// What activating pays back at once.
    pub granted: i32,
    /// What it takes from the next round's income.
    pub owed: i32,
}

/// What a blueprint costs and what activating it grants.
#[derive(Clone, Debug, Deserialize)]
pub struct Blueprint {
    pub supply: i32,
    /// The commander skills it puts on the panel on acquire.
    #[serde(default)]
    pub grants_skills: Vec<i32>,
    /// The officer it produces when it carries combat effects.
    #[serde(default)]
    pub grants_officer: Option<i32>,
}

impl Economy {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_pack_rules(
        rules: &PackRules,
        ids: &ResolvedIds,
        single_mode: Option<(&ModeRulesSpec, &ModeResolvedIds)>,
        ordinary_catalog: &super::reinforcement::OrdinaryCatalog,
    ) -> Result<Self, String> {
        let unit_i32 = |slug: &str| -> Result<i32, String> {
            let raw_id = ids
                .unit_id(slug)
                .ok_or_else(|| format!("unknown unit {slug:?} in economy"))?;
            i32::try_from(raw_id).map_err(|_| format!("unit id {raw_id} overflows i32"))
        };

        let mut units = BTreeMap::new();
        let mut unit_wears_equipment = BTreeMap::new();
        for (slug, unit) in &rules.units {
            let unit_id = unit_i32(slug)?;
            unit_wears_equipment.insert(unit_id, unit.wears_equipment);
            let Some(price) = unit.price else {
                continue;
            };
            units.insert(
                unit_id,
                UnitPrice {
                    unit_id,
                    supply: price.supply,
                    upgrade_supply: price.upgrade_supply.unwrap_or(price.supply / 2),
                    unlock_supply: price.unlock_supply,
                },
            );
        }

        let mut technologies = BTreeMap::new();
        let mut technology_owner = BTreeMap::new();
        for (unit_slug, unit) in &rules.units {
            let unit_id = unit_i32(unit_slug)?;
            for (tech_slug, tech) in &unit.technologies {
                let tech_id = ids.technology_id(unit_slug, tech_slug).ok_or_else(|| {
                    format!("missing resolved id for technology {unit_slug}.{tech_slug}")
                })?;
                technologies.insert(tech_id, tech.supply);
                technology_owner.insert(tech_id, unit_id);
            }
        }

        let mut cards = BTreeMap::new();
        let mut cooldowns = BTreeMap::new();
        for (slug, power) in &rules.tactics {
            let &power_id = ids
                .tactics
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for tactic {slug:?}"))?;
            cooldowns.insert(
                power_id,
                Cooldown {
                    initial: power.cooldown.initial,
                    spent: power.cooldown.spent,
                },
            );
            if let Some(card) = power.card {
                cards.insert(
                    power_id,
                    Card {
                        kind: CardKind::CommanderSkill,
                        supply: card.supply,
                    },
                );
            }
        }
        let mut equipment_modifiers = BTreeMap::new();
        for (slug, equip) in &rules.equipments {
            let &equip_id = ids
                .equipments
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for equipment {slug:?}"))?;
            if let Some(card) = equip.card {
                cards.insert(
                    equip_id,
                    Card {
                        kind: CardKind::Equipment,
                        supply: card.supply,
                    },
                );
            }
            if let Some(econ) = equip.economy {
                equipment_modifiers.insert(
                    equip_id,
                    EquipmentEconomy {
                        round_supply: econ.round_supply,
                        upgrade_supply: econ.upgrade_supply,
                    },
                );
            }
        }

        let mut officers = BTreeMap::new();
        let mut advance_teams = BTreeMap::new();
        for (slug, perk) in &rules.perks {
            let &perk_id = ids
                .perks
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for perk {slug:?}"))?;
            if let Some(supply) = perk.supply {
                cards.insert(
                    perk_id,
                    Card {
                        kind: CardKind::Perk,
                        supply,
                    },
                );
            }
            if perk.economy.is_some() || !perk.grants.is_empty() {
                let grants = perk
                    .grants
                    .iter()
                    .map(|grant| compile_grant(grant, ids, &unit_i32, &format!("perk {slug}")))
                    .collect::<Result<Vec<_>, _>>()?;
                let econ = perk.economy.as_ref();
                let econ_units = econ
                    .map(|e| {
                        e.units
                            .iter()
                            .map(|u| unit_i32(u))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?
                    .unwrap_or_default();
                officers.insert(
                    perk_id,
                    Officer {
                        unit_supply: econ.map_or(0, |e| e.unit_supply),
                        unlock_supply: econ.map_or(0, |e| e.unlock_supply),
                        technology_supply: econ.map_or(0, |e| e.technology_supply),
                        upgrade_supply: econ.map_or(0, |e| e.upgrade_supply),
                        shop_unit_level: econ.map_or(0, |e| e.shop_unit_level),
                        shop_buy_count: econ.map_or(0, |e| e.shop_buy_count),
                        round_supply: econ.map_or(0, |e| e.round_supply),
                        first_round_supply: econ.map_or(0, |e| e.first_round_supply),
                        equipment_slots: econ.map_or(0, |e| e.equipment_slots),
                        grants,
                        units: econ_units,
                    },
                );
            }
        }
        for (unit_slug, variant_slug, variant) in rules.all_variants() {
            let variant_id = ids.variant_id(unit_slug, variant_slug).ok_or_else(|| {
                format!("missing resolved id for variant {unit_slug}.{variant_slug}")
            })?;
            if let Some(supply) = variant.supply {
                cards.insert(
                    variant_id,
                    Card {
                        kind: CardKind::Variant,
                        supply,
                    },
                );
            }
            if let Some(econ) = &variant.economy {
                let owner_unit_id = unit_i32(unit_slug)?;
                officers.insert(
                    variant_id,
                    Officer {
                        unit_supply: econ.unit_supply,
                        unlock_supply: econ.unlock_supply,
                        technology_supply: econ.technology_supply,
                        upgrade_supply: econ.upgrade_supply,
                        shop_unit_level: econ.shop_unit_level,
                        shop_buy_count: econ.shop_buy_count,
                        round_supply: econ.round_supply,
                        first_round_supply: econ.first_round_supply,
                        equipment_slots: econ.equipment_slots,
                        grants: Vec::new(),
                        units: vec![owner_unit_id],
                    },
                );
            }
        }
        // Apply effective supply overrides from the frozen ordinary catalog so
        // economy charges stay locked to derived levels and offer display, while
        // preserving static prices on excluded entities for historical records.
        for entry in ordinary_catalog.cards() {
            if let Some(row) = cards.get_mut(&entry.native_id) {
                row.supply = entry.supply;
            }
        }
        let mut unit_reinforcements = BTreeMap::new();
        if let Some((mode, mode_ids)) = single_mode {
            for (slug, entry) in &mode.opening.specialists {
                let perk = rules.perks.get(slug).ok_or_else(|| {
                    format!("opening.specialists references unknown perk {slug:?}")
                })?;
                let &perk_id = ids
                    .perks
                    .get(slug)
                    .ok_or_else(|| format!("missing resolved id for perk {slug:?}"))?;
                let reactor_core = entry
                    .core_hp_delta
                    .or(perk.core_hp_delta)
                    .ok_or_else(|| format!("opening specialist {slug:?} has no core_hp_delta"))?;
                advance_teams.insert(
                    perk_id,
                    AdvanceTeam {
                        kind: OpeningKind::Officer,
                        units: Vec::new(),
                        reactor_core,
                    },
                );
            }
            for (slug, starter) in &mode.opening.starters {
                let &team_id = mode_ids
                    .starters
                    .get(slug)
                    .ok_or_else(|| format!("missing resolved id for starter {slug:?}"))?;
                let team_units = starter
                    .units
                    .iter()
                    .map(|u| unit_i32(u))
                    .collect::<Result<Vec<_>, _>>()?;
                advance_teams.insert(
                    team_id,
                    AdvanceTeam {
                        kind: OpeningKind::Units,
                        units: team_units,
                        reactor_core: starter.core_hp_delta,
                    },
                );
            }

            for card in &mode.reinforcements.unit_cards {
                let &card_id = mode_ids
                    .unit_cards
                    .get(&card.slug)
                    .ok_or_else(|| format!("missing resolved id for unit card {:?}", card.slug))?;
                let uid = unit_i32(&card.unit)?;
                unit_reinforcements.insert(
                    card_id,
                    UnitReinforcement {
                        supply: card.supply,
                        unit: uid,
                        squads: card.squads,
                        level: card.level,
                        from_round: card.from_round,
                    },
                );
            }
        }

        let mut blueprints = BTreeMap::new();
        let mut blueprint_successors = BTreeMap::new();
        for (slug, (_, upg)) in rules.facility_upgrades() {
            let &bp_id = ids
                .facility_upgrades
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for facility upgrade {slug:?}"))?;
            let grants_skills = upg
                .granted_tactics()
                .map(|p| {
                    ids.tactics.get(p).copied().ok_or_else(|| {
                        format!("facility upgrade {slug} references unknown tactic {p:?}")
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let grants_officer = if upg.grants_chain_officer() {
                Some(
                    ids.facility_upgrade_officers
                        .get(slug)
                        .copied()
                        .ok_or_else(|| {
                            format!("missing resolved officer id for facility upgrade {slug:?}")
                        })?,
                )
            } else {
                None
            };
            blueprints.insert(
                bp_id,
                Blueprint {
                    supply: upg.supply,
                    grants_skills,
                    grants_officer,
                },
            );
            if let Some(next_slug) = &upg.successor {
                let &next_id = ids.facility_upgrades.get(next_slug).ok_or_else(|| {
                    format!("facility upgrade {slug} references unknown successor {next_slug:?}")
                })?;
                blueprint_successors.insert(bp_id, next_id);
            }
        }

        let mut tower_strengthen: BTreeMap<String, BTreeMap<i32, i32>> = BTreeMap::new();
        for (slug, spec) in &rules.structures {
            if let StructureSpec::Tower { levels, .. } = spec {
                let costs = levels
                    .iter()
                    .enumerate()
                    .filter_map(|(level, lvl)| Some((i32::try_from(level).ok()?, lvl.supply?)))
                    .collect();
                tower_strengthen.insert(slug.clone(), costs);
            }
        }

        let mut energy_tower_skills = BTreeMap::new();
        for (slug, (_, action)) in rules.facility_actions() {
            let &aid = ids
                .facility_actions
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for facility action {slug:?}"))?;
            energy_tower_skills.insert(
                aid,
                EnergyTowerSkill {
                    shop_buy_count: action.shop_buy_count(),
                    shop_unit_level: action.shop_unit_level(),
                    supply: action.supply,
                    granted: action.granted(),
                    owed: action.owed(),
                },
            );
        }

        let constructions = rules
            .structures
            .iter()
            .filter_map(|(name, spec)| match spec {
                StructureSpec::Fortification { recovers, .. } => Some((name.clone(), *recovers)),
                StructureSpec::Tower { .. } => None,
            })
            .collect();

        let mut contraptions = BTreeMap::new();
        for (slug, spec) in &rules.contraptions {
            let &cid = ids
                .contraptions
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for contraption {slug:?}"))?;
            contraptions.insert(cid, spec.supply());
        }

        let (technology_repeat_step, reinforce_decline, round_supply) = match single_mode {
            Some((mode, _)) => (
                mode.economy.technology_repeat_step,
                mode.economy.reinforce_decline,
                mode.economy.round_supply,
            ),
            None => (
                0,
                0,
                RoundSupply {
                    first: 0,
                    increase: 0,
                    max: 0,
                },
            ),
        };
        Ok(Self {
            units,
            unit_wears_equipment,
            technologies,
            technology_owner,
            technology_repeat_step,
            cards,
            equipment_modifiers,
            advance_teams,
            unit_reinforcements,
            officers,
            blueprints,
            blueprint_successors,
            tower_strengthen,
            energy_tower_skills,
            round_supply,
            constructions,
            contraptions,
            reinforce_decline,
            cooldowns,
        })
    }

    /// A commander skill's cooldowns.
    #[must_use]
    pub fn cooldown(&self, skill: i32) -> Option<Cooldown> {
        self.cooldowns.get(&skill).copied()
    }

    #[must_use]
    pub fn unit(&self, unit: i32) -> Option<UnitPrice> {
        self.units.get(&unit).copied()
    }

    /// Whether formations of `unit` may wear equipment, independently of
    /// whether the unit has a shop price.
    #[must_use]
    pub fn unit_wears_equipment(&self, unit: i32) -> bool {
        self.unit_wears_equipment
            .get(&unit)
            .copied()
            .unwrap_or(true)
    }

    #[must_use]
    pub fn technology(&self, technology: i32) -> Option<i32> {
        self.technologies.get(&technology).copied()
    }

    /// The unit a technology belongs to.
    #[must_use]
    pub fn technology_owner(&self, technology: i32) -> Option<i32> {
        self.technology_owner.get(&technology).copied()
    }

    /// Every technology this build gives each unit, keyed by unit and in ID
    /// order.
    ///
    /// A match's `tech_loadout` is an account's own choice of these, which a
    /// replay records. This catalogue includes every choice, rather than a
    /// player's limited loadout.
    #[must_use]
    pub fn unit_technologies(&self) -> BTreeMap<i32, Vec<i32>> {
        let mut rows: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for (technology, unit) in &self.technology_owner {
            rows.entry(*unit).or_default().push(*technology);
        }
        rows
    }

    /// What each technology already active on a unit adds to the next one.
    #[must_use]
    pub const fn technology_repeat_step(&self) -> i32 {
        self.technology_repeat_step
    }

    /// What an equipment takes off the price of upgrading its formation.
    #[must_use]
    pub fn equipment_upgrade_supply(&self, equipment: i32) -> i32 {
        self.equipment_modifiers
            .get(&equipment)
            .map_or(0, |econ| econ.upgrade_supply)
    }

    /// What an equipment adds to its side's income every round it is worn.
    #[must_use]
    pub fn equipment_round_supply(&self, equipment: i32) -> i32 {
        self.equipment_modifiers
            .get(&equipment)
            .map_or(0, |econ| econ.round_supply)
    }

    /// What taking a card costs, whichever kind of card it is.
    #[must_use]
    pub fn card(&self, card: i32) -> Option<i32> {
        self.cards
            .get(&card)
            .map(|row| row.supply)
            .or_else(|| {
                self.unit_reinforcements
                    .get(&card)
                    .map(|reinforcement| reinforcement.supply)
            })
            // An opening is paid for with reactor core, never with supply.
            .or_else(|| self.advance_teams.contains_key(&card).then_some(0))
    }

    /// What taking a card changes.
    ///
    /// A unit card and an advance team are named by their own tables, so this
    /// answers for the three kinds whose ID is the thing they grant.
    #[must_use]
    pub fn card_kind(&self, card: i32) -> Option<CardKind> {
        self.cards.get(&card).map(|row| row.kind).or_else(|| {
            self.advance_teams
                .contains_key(&card)
                .then_some(CardKind::AdvanceTeam)
        })
    }

    /// The formations an opening hands out.
    #[must_use]
    pub fn advance_team(&self, team: i32) -> Option<&AdvanceTeam> {
        self.advance_teams.get(&team)
    }

    /// Every opening this build ships, in ascending ID, which is the order the
    /// game's own pools are sorted into before a deal draws from them.
    pub fn advance_teams(&self) -> impl Iterator<Item = (i32, &AdvanceTeam)> {
        self.advance_teams.iter().map(|(id, team)| (*id, team))
    }

    /// What a card hands out, when it hands out units.
    #[must_use]
    pub fn unit_reinforcement(&self, card: i32) -> Option<UnitReinforcement> {
        self.unit_reinforcements.get(&card).copied()
    }

    #[must_use]
    pub fn officer(&self, officer: i32) -> Option<&Officer> {
        self.officers.get(&officer)
    }

    /// How many equipment items a formation of a side holding `perks` and
    /// `variants` can wear: one base slot plus whatever active modifiers add.
    #[must_use]
    pub fn equipment_slots(&self, perks: &[i32], variants: &[i32]) -> usize {
        let added: i32 = perks
            .iter()
            .chain(variants)
            .filter_map(|id| self.officer(*id))
            .map(|row| row.equipment_slots)
            .sum();
        usize::try_from(1 + added).unwrap_or(1)
    }

    /// What activating a blueprint costs.
    #[must_use]
    pub fn blueprint(&self, blueprint: i32) -> Option<i32> {
        self.blueprints.get(&blueprint).map(|row| row.supply)
    }

    /// All commander skills a blueprint puts on the panel on acquire.
    #[must_use]
    pub fn blueprint_skills(&self, blueprint: i32) -> &[i32] {
        self.blueprints
            .get(&blueprint)
            .map_or(&[], |row| row.grants_skills.as_slice())
    }

    /// The officer a chain blueprint produces.
    #[must_use]
    pub fn blueprint_officer(&self, blueprint: i32) -> Option<i32> {
        self.blueprints.get(&blueprint)?.grants_officer
    }

    /// The blueprint that replaces this one, if it is the first of a chain.
    #[must_use]
    pub fn blueprint_successor(&self, blueprint: i32) -> Option<i32> {
        self.blueprint_successors.get(&blueprint).copied()
    }

    /// Whether any transitive successor of `blueprint` is currently held in `held`.
    #[must_use]
    pub fn blueprint_has_held_successor(&self, blueprint: i32, held: &[i32]) -> bool {
        let mut cur = self.blueprint_successor(blueprint);
        while let Some(next) = cur {
            if held.contains(&next) {
                return true;
            }
            cur = self.blueprint_successor(next);
        }
        false
    }

    /// The blueprint this one replaces, if it is the second of a chain.
    #[must_use]
    pub fn blueprint_predecessor(&self, blueprint: i32) -> Option<i32> {
        self.blueprint_successors
            .iter()
            .find_map(|(&first, &next)| (next == blueprint).then_some(first))
    }

    /// What raising a tower of `structure_type` to `level` costs.
    #[must_use]
    pub fn tower_strengthen_for(&self, structure_type: &str, level: i32) -> Option<i32> {
        self.tower_strengthen
            .get(structure_type)?
            .get(&level)
            .copied()
    }

    /// Uniform tower strengthen cost at `level` when all towers agree on the
    /// price (returns `None` when towers diverge or no tower prices `level`).
    #[must_use]
    pub fn tower_strengthen(&self, level: i32) -> Option<i32> {
        let mut iter = self
            .tower_strengthen
            .values()
            .map(|m| m.get(&level).copied());
        let first = iter.next()??;
        iter.all(|cost| cost == Some(first)).then_some(first)
    }

    #[must_use]
    pub fn energy_tower_skill(&self, skill: i32) -> Option<EnergyTowerSkill> {
        self.energy_tower_skills.get(&skill).copied()
    }

    /// What recovering a construction pays back, which its type alone decides.
    #[must_use]
    pub fn construction_recovery(&self, type_name: &str) -> Option<i32> {
        self.constructions.get(type_name).copied()
    }

    /// What releasing a contraption costs.
    #[must_use]
    pub fn contraption(&self, contraption: i32) -> Option<i32> {
        self.contraptions.get(&contraption).copied()
    }

    /// What declining the round's reinforcement pays back.
    ///
    /// Declining grants a configured supply refund rather than an offer card.
    #[must_use]
    pub const fn reinforce_decline(&self) -> i32 {
        self.reinforce_decline
    }

    #[must_use]
    pub const fn round_supply(&self) -> RoundSupply {
        self.round_supply
    }
}

pub(crate) fn compile_grant(
    grant: &GrantSpec,
    ids: &ResolvedIds,
    unit_i32: &impl Fn(&str) -> Result<i32, String>,
    who: &str,
) -> Result<CompiledGrant, String> {
    let timing = match grant.timing {
        GrantTiming::Round(r) => CompiledGrantTiming::Round(r),
        GrantTiming::EveryRound => CompiledGrantTiming::EveryRound,
        GrantTiming::OnAcquire => CompiledGrantTiming::OnAcquire,
    };
    let payload = match &grant.payload {
        GrantPayload::Unlock { unit } => CompiledGrantPayload::Unlock {
            unit: unit_i32(unit)?,
        },
        GrantPayload::Unit { unit, level } => CompiledGrantPayload::Unit {
            unit: unit_i32(unit)?,
            level: i32::try_from(*level)
                .map_err(|_| format!("{who}: grant unit level {level} overflows i32"))?,
        },
        GrantPayload::Equipment { equipment, count } => {
            let &id = ids.equipments.get(equipment).ok_or_else(|| {
                format!("{who}: grant references unknown equipment {equipment:?}")
            })?;
            CompiledGrantPayload::Equipment {
                equipment: id,
                count: usize::try_from(*count)
                    .map_err(|_| format!("{who}: grant equipment count {count} overflows usize"))?,
            }
        }
        GrantPayload::RandomEquipment { pool } => {
            let resolved = pool
                .iter()
                .map(|equip| {
                    ids.equipments.get(equip).copied().ok_or_else(|| {
                        format!(
                            "{who}: grant random_equipment references unknown equipment {equip:?}"
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()?;
            CompiledGrantPayload::RandomEquipment { pool: resolved }
        }
        GrantPayload::Tactic { tactic } => {
            let &id = ids
                .tactics
                .get(tactic)
                .ok_or_else(|| format!("{who}: grant references unknown tactic {tactic:?}"))?;
            CompiledGrantPayload::Tactic { tactic: id }
        }
    };
    Ok(CompiledGrant { timing, payload })
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::super::StandardMode;
    use super::{CardKind, OpeningKind};

    #[test]
    fn reads_every_embedded_table() {
        let economy = &StandardMode::test_mechabellum().economy;
        let fortress = economy.unit(1).unwrap();
        assert_eq!((fortress.supply, fortress.unlock_supply), (400, 200));
        let marksman = economy.unit(2).unwrap();
        assert_eq!((marksman.supply, marksman.unlock_supply), (100, 0));
        assert_eq!(economy.technology(10201), Some(300));
        assert_eq!(economy.blueprint(4), Some(100));
        assert_eq!(economy.tower_strengthen(1), Some(100));
        assert_eq!(economy.round_supply().first, 200);
        assert_eq!(economy.round_supply().max, 4000);
        assert_eq!(economy.construction_recovery("defensive_wall"), Some(50));
        assert_eq!(
            economy.construction_recovery("anti_armor_turret"),
            Some(100)
        );
    }

    #[test]
    fn releasing_a_contraption_costs_its_own_price() {
        let economy = &StandardMode::test_mechabellum().economy;
        assert_eq!(economy.contraption(10_001), Some(100));
        assert_eq!(economy.contraption(20_001), Some(50));
        assert_eq!(economy.contraption(30_001), Some(100));
    }

    #[test]
    fn an_equipment_can_pay_and_discount() {
        let economy = &StandardMode::test_mechabellum().economy;
        assert_eq!(economy.equipment_round_supply(13_030_010), 50);
        assert_eq!(economy.equipment_upgrade_supply(13_030_004), -100);
        assert_eq!(economy.equipment_round_supply(13_030_004), 0);
    }

    #[test]
    fn declining_the_round_card_pays_back() {
        assert_eq!(
            StandardMode::test_mechabellum().economy.reinforce_decline(),
            50
        );
    }

    #[test]
    fn prices_a_card_of_every_kind() {
        let economy = &StandardMode::test_mechabellum().economy;
        // A commander skill, an equipment, an officer and a unit card.
        assert_eq!(economy.card(300_001), Some(50));
        assert_eq!(economy.card(13_030_001), Some(50));
        assert_eq!(economy.card(20023), Some(300));
        assert_eq!(economy.card(1_072_213), Some(50));
        assert_eq!(economy.card_kind(300_001), Some(CardKind::CommanderSkill));
        assert_eq!(economy.card_kind(13_030_001), Some(CardKind::Equipment));
        assert_eq!(economy.card_kind(20023), Some(CardKind::Perk));
        assert_eq!(economy.card_kind(9871), Some(CardKind::AdvanceTeam));
        // A unit card is named by its own table instead.
        assert_eq!(economy.card_kind(1_072_213), None);
    }

    #[test]
    fn an_opening_names_the_formations_it_hands_out() {
        let economy = &StandardMode::test_mechabellum().economy;
        let team = economy.advance_team(9871).unwrap();
        assert_eq!(team.kind, OpeningKind::Units);
        assert_eq!(team.units, vec![2, 2, 2, 13, 13]);
        assert_eq!(team.reactor_core, -200);
        // A specialist is the same choice in the other shape.
        let specialist = economy.advance_team(20029).unwrap();
        assert_eq!(specialist.kind, OpeningKind::Officer);
        assert_eq!(specialist.units, [] as [i32; 0]);
        assert_eq!(specialist.reactor_core, -200);
    }

    #[test]
    fn a_unit_card_says_what_it_hands_out() {
        let economy = &StandardMode::test_mechabellum().economy;
        let sledgehammer = economy.unit_reinforcement(1_072_213).unwrap();
        assert_eq!(
            (sledgehammer.unit, sledgehammer.squads, sledgehammer.level),
            (13, 2, 2)
        );
        assert_eq!(sledgehammer.from_round, 7);
        assert!(economy.unit_reinforcement(300_001).is_none());
    }

    #[test]
    fn reads_the_officers_that_change_a_price() {
        let mode = StandardMode::test_mechabellum();
        let economy = &mode.economy;
        let small = economy.officer(20023).unwrap();
        assert_eq!(small.unit_supply, -50);
        assert!(small.units.contains(&2) && !small.units.contains(&1));
        assert_eq!(economy.officer(10002).unwrap().round_supply, 50);
        // The catalogue's chains are the blueprints the tables grant an
        // officer through.
        for &(blueprint, officer) in &mode.rules.bindings.chain_blueprints {
            assert_eq!(economy.blueprint_officer(blueprint), Some(officer));
        }
    }

    #[test]
    fn rapid_supply_pays_now_and_owes_later() {
        let economy = &StandardMode::test_mechabellum().economy;
        let rapid = economy.energy_tower_skill(1).unwrap();
        assert_eq!((rapid.supply, rapid.granted, rapid.owed), (0, 200, 300));
    }
}
