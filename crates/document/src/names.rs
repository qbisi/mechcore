//! The names a match document gives what other documents number.
//!
//! An officer, a unit's technologies, a blueprint, an energy tower skill, a
//! commander skill and an equipment item are named by the game's own English
//! names in snake case. These names are the table keys in `catalogs/`. A contraption takes its layout
//! name. An opening team is named by its two unit types,
//! `vortex-fire_badger`; the specialist dealt beside it is an officer.
//!
//! A reinforcement card is named by what it grants: an officer, a commander
//! skill or an equipment item by that one's name, and a card of units as
//! `scorpion_1x_lv2`, its unit, squads and level. Two unit cards can share
//! those and differ only in the round that deals them, so a unit card's name
//! is only read within its round: a match segment appends it as `@4`, and
//! a unit card's name read on its own is refused.
//!
//! The document still orders what it names by ID, so the fields keep the ID
//! and only their spelling is a name. A name this build does not carry is
//! refused, and so is a number where a name belongs.

use std::collections::BTreeMap;

use crate::CompiledCatalog;
use mechcore_modpack::{PackRules, ResolvedIds};

/// One kind of row, named both ways.
#[derive(Default)]
pub(crate) struct Named {
    pub(crate) names: BTreeMap<i32, String>,
    ids: BTreeMap<String, i32>,
}

impl Named {
    fn insert(&mut self, id: i32, name: String) {
        self.ids.insert(name.clone(), id);
        self.names.insert(id, name);
    }

    pub(crate) fn name(&self, id: i32) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }

    pub(crate) fn id(&self, name: &str) -> Option<i32> {
        self.ids.get(name).copied()
    }
}

pub(crate) struct Names {
    pub(crate) officers: Named,
    pub(crate) teams: Named,
    pub(crate) blueprints: Named,
    pub(crate) energy_tower_skills: Named,
    pub(crate) commander_skills: Named,
    pub(crate) equipment: Named,
    /// A unit card's name by ID, and its ID by name and round.
    pub(crate) unit_cards: BTreeMap<i32, String>,
    pub(crate) unit_card_ids: BTreeMap<(String, i32), i32>,
    /// A unit's technologies by unit ID: a name is only unique within one.
    pub(crate) technologies: BTreeMap<i32, Named>,
    /// Which unit each technology belongs to.
    owners: BTreeMap<i32, i32>,
}

impl Names {
    #[allow(clippy::too_many_lines)]
    pub(crate) fn from_pack_rules(
        rules: &PackRules,
        ids: &ResolvedIds,
        units_by_name: &BTreeMap<String, i32>,
    ) -> Result<Self, String> {
        let single_mode = rules.single_mode()?.map(|(_, mode)| mode);

        let mut officers = Named::default();
        for name in rules.specialists.keys() {
            let &id = ids
                .specialists
                .get(name)
                .ok_or_else(|| format!("missing resolved id for specialist {name:?}"))?;
            officers.insert(id, name.clone());
        }
        let mut technologies = BTreeMap::new();
        let mut owners = BTreeMap::new();
        for (unit_slug, unit) in &rules.units {
            if unit.technologies.is_empty() {
                continue;
            }
            let unit_id = units_by_name
                .get(unit_slug)
                .copied()
                .ok_or_else(|| format!("{unit_slug} is not a deployable unit type"))?;
            let mut named = Named::default();
            for tech_slug in unit.technologies.keys() {
                let tech_id = ids.technology_id(unit_slug, tech_slug).ok_or_else(|| {
                    format!("missing resolved id for technology {unit_slug}.{tech_slug}")
                })?;
                owners.insert(tech_id, unit_id);
                named.insert(tech_id, tech_slug.clone());
            }
            technologies.insert(unit_id, named);
        }
        let mut blueprints = Named::default();
        for name in rules.facility_upgrades().keys() {
            let &id = ids
                .facility_upgrades
                .get(*name)
                .ok_or_else(|| format!("missing resolved id for facility upgrade {name:?}"))?;
            blueprints.insert(id, (*name).to_owned());
        }
        let mut energy_tower_skills = Named::default();
        for name in rules.facility_actions().keys() {
            let &id = ids
                .facility_actions
                .get(*name)
                .ok_or_else(|| format!("missing resolved id for facility action {name:?}"))?;
            energy_tower_skills.insert(id, (*name).to_owned());
        }
        let mut commander_skills = Named::default();
        for name in rules.tactics.keys() {
            let &id = ids
                .tactics
                .get(name)
                .ok_or_else(|| format!("missing resolved id for power {name:?}"))?;
            commander_skills.insert(id, name.clone());
        }
        let mut equipment = Named::default();
        for name in rules.equipments.keys() {
            let &id = ids
                .equipments
                .get(name)
                .ok_or_else(|| format!("missing resolved id for equipment {name:?}"))?;
            equipment.insert(id, name.clone());
        }
        let mut unit_cards = BTreeMap::new();
        let mut unit_card_ids = BTreeMap::new();
        if let Some(mode) = single_mode {
            // Register active unit cards first so active entries always take precedence.
            for retired_pass in [false, true] {
                for card in mode
                    .reinforcements
                    .unit_cards
                    .iter()
                    .filter(|card| card.retired == retired_pass)
                {
                    let &card_id = ids.unit_cards.get(&card.slug).ok_or_else(|| {
                        format!("missing resolved id for unit card {:?}", card.slug)
                    })?;
                    if !units_by_name.contains_key(&card.unit) {
                        return Err(format!(
                            "unit card {} holds non-deployable unit {:?}",
                            card_id, card.unit
                        ));
                    }
                    let name = format!("{}_{}x_lv{}", card.unit, card.squads, card.level);
                    if retired_pass {
                        unit_card_ids
                            .entry((name.clone(), card.from_round))
                            .or_insert(card_id);
                    } else if unit_card_ids
                        .insert((name.clone(), card.from_round), card_id)
                        .is_some()
                    {
                        return Err(format!(
                            "two unit cards are {name} in round {}",
                            card.from_round
                        ));
                    }
                    unit_cards.insert(card_id, name);
                }
            }
        }
        let mut card_names = BTreeMap::new();
        for (id, name) in officers
            .names
            .iter()
            .chain(&commander_skills.names)
            .chain(&equipment.names)
        {
            if card_names.insert(name.clone(), *id).is_some() {
                return Err(format!("{name} names two reinforcement cards"));
            }
        }
        let mut teams = Named::default();
        if let Some(mode) = single_mode {
            for name in mode.opening.starters.keys() {
                let &id = ids
                    .starters
                    .get(name)
                    .ok_or_else(|| format!("missing resolved id for starter {name:?}"))?;
                teams.insert(id, name.clone());
            }
        }
        Ok(Self {
            officers,
            teams,
            blueprints,
            energy_tower_skills,
            commander_skills,
            equipment,
            unit_cards,
            unit_card_ids,
            technologies,
            owners,
        })
    }
}

/// The unit a technology belongs to.
#[must_use]
pub fn technology_owner(technology: i32) -> Option<i32> {
    CompiledCatalog::with_current(|catalog| catalog.names.owners.get(&technology).copied())
}

/// An officer's name, which a report quotes.
#[must_use]
pub fn officer_name(id: i32) -> Option<String> {
    CompiledCatalog::with_current(|catalog| catalog.names.officers.name(id).map(str::to_owned))
}

/// A kind of named row, as the serde helpers below use it.
pub(crate) trait Kind {
    const WHAT: &'static str;
    fn name(catalog: &CompiledCatalog, id: i32) -> Option<&str>;
    fn id(catalog: &CompiledCatalog, name: &str) -> Option<i32>;
}

macro_rules! kind {
    ($kind:ident, $field:ident, $what:literal) => {
        pub(crate) struct $kind;
        impl Kind for $kind {
            const WHAT: &'static str = $what;
            fn name(catalog: &CompiledCatalog, id: i32) -> Option<&str> {
                catalog.names.$field.name(id)
            }
            fn id(catalog: &CompiledCatalog, name: &str) -> Option<i32> {
                catalog.names.$field.id(name)
            }
        }
    };
}

kind!(Officer, officers, "officer");
kind!(AdvanceTeam, teams, "opening team");
kind!(Blueprint, blueprints, "blueprint");
kind!(EnergyTowerSkill, energy_tower_skills, "energy tower skill");
kind!(CommanderSkill, commander_skills, "commander skill");
kind!(Equipment, equipment, "equipment item");

/// A contraption, by the name a layout gives it.
pub(crate) struct Contraption;
impl Kind for Contraption {
    const WHAT: &'static str = "contraption";
    fn name(catalog: &CompiledCatalog, id: i32) -> Option<&str> {
        catalog.contraption_type_from_id(id)
    }
    fn id(catalog: &CompiledCatalog, name: &str) -> Option<i32> {
        match catalog.resolve_contraption_type(name)?.native {
            crate::catalog::NativeFormation::Contraption(id) => Some(id),
            _ => None,
        }
    }
}

/// A reinforcement card that grants a named thing. A unit card is not one:
/// its name needs its round, which [`card`] handles.
pub(crate) struct Card;
impl Kind for Card {
    const WHAT: &'static str = "reinforcement card";
    fn name(catalog: &CompiledCatalog, id: i32) -> Option<&str> {
        let names = &catalog.names;
        names
            .officers
            .name(id)
            .or_else(|| names.commander_skills.name(id))
            .or_else(|| names.equipment.name(id))
            .or_else(|| names.unit_cards.get(&id).map(String::as_str))
    }
    fn id(catalog: &CompiledCatalog, name: &str) -> Option<i32> {
        let names = &catalog.names;
        names
            .officers
            .id(name)
            .or_else(|| names.commander_skills.id(name))
            .or_else(|| names.equipment.id(name))
    }
}

/// Whether a name is a unit card's, `scorpion_1x_lv2`, which is read within
/// its round.
pub(crate) fn is_unit_card(name: &str) -> bool {
    name.rsplit_once("_lv").is_some_and(|(front, level)| {
        level.parse::<u32>().is_ok()
            && front.rsplit_once('_').is_some_and(|(_, squads)| {
                squads
                    .strip_suffix('x')
                    .is_some_and(|n| n.parse::<u32>().is_ok())
            })
    })
}

/// A card's ID from its name, a unit card's as `name@round`.
fn card_id(name: &str) -> Result<i32, String> {
    CompiledCatalog::with_current(|catalog| {
        if let Some((card, round)) = name.split_once('@') {
            let round: i32 = round
                .parse()
                .map_err(|_| format!("{name} names no round"))?;
            return catalog
                .names
                .unit_card_ids
                .get(&(card.to_owned(), round))
                .copied()
                .ok_or_else(|| format!("no unit card is {card} in round {round}"));
        }
        if is_unit_card(name) {
            return Err(format!("unit card {name} is only read within its round"));
        }
        Card::id(catalog, name)
            .ok_or_else(|| format!("{name} is not a reinforcement card of this build"))
    })
}

pub(crate) fn name_of<K: Kind, E: serde::ser::Error>(id: i32) -> Result<String, E> {
    CompiledCatalog::with_current(|catalog| {
        K::name(catalog, id)
            .map(str::to_owned)
            .ok_or_else(|| E::custom(format!("{} {id} has no name in this build", K::WHAT)))
    })
}

pub(crate) fn id_of<K: Kind, E: serde::de::Error>(name: &str) -> Result<i32, E> {
    CompiledCatalog::with_current(|catalog| {
        K::id(catalog, name)
            .ok_or_else(|| E::custom(format!("no {} of this build is named {name}", K::WHAT)))
    })
}

/// A technology's name, within its unit.
pub(crate) fn technology_name<E: serde::ser::Error>(
    unit: i32,
    technology: i32,
) -> Result<String, E> {
    CompiledCatalog::with_current(|catalog| {
        catalog
            .names
            .technologies
            .get(&unit)
            .and_then(|named| named.name(technology))
            .map(str::to_owned)
            .ok_or_else(|| {
                E::custom(format!(
                    "technology {technology} is not one of unit {unit}'s"
                ))
            })
    })
}

/// A technology's ID, from its name within its unit.
pub(crate) fn technology_id<E: serde::de::Error>(unit: i32, name: &str) -> Result<i32, E> {
    CompiledCatalog::with_current(|catalog| {
        catalog
            .names
            .technologies
            .get(&unit)
            .and_then(|named| named.id(name))
            .ok_or_else(|| E::custom(format!("{name} is not a technology of unit {unit}")))
    })
}

/// A technology written by its name. Its ID says which unit it belongs to, so
/// writing needs nothing else; reading needs the unit, which only the
/// decision or the grouping around it has.
pub(crate) mod technology {
    use serde::{Serialize, Serializer};

    #[allow(clippy::trivially_copy_pass_by_ref)] // Required by serde's `with` shape.
    pub(crate) fn serialize<S: Serializer>(id: &i32, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let unit = super::technology_owner(*id)
            .ok_or_else(|| S::Error::custom(format!("technology {id} belongs to no unit")))?;
        super::technology_name::<S::Error>(unit, *id)?.serialize(serializer)
    }
}

/// Serde shapes for a named ID, one module per kind, since a `with` path
/// cannot take a type parameter.
macro_rules! shapes {
    ($module:ident, $kind:ident) => {
        #[allow(dead_code)] // Not every kind is written in every shape.
        pub(crate) mod $module {
            use super::$kind;
            use serde::{Deserialize, Deserializer, Serialize, Serializer};

            /// One named ID.
            pub(crate) mod one {
                use super::{Deserialize, Deserializer, Serialize, Serializer, $kind};

                #[allow(clippy::trivially_copy_pass_by_ref)] // Required by serde's `with` shape.
                pub(crate) fn serialize<S: Serializer>(
                    id: &i32,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    crate::names::name_of::<$kind, S::Error>(*id)?.serialize(serializer)
                }

                pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
                    deserializer: D,
                ) -> Result<i32, D::Error> {
                    crate::names::id_of::<$kind, D::Error>(&String::deserialize(deserializer)?)
                }
            }

            /// An optional named ID.
            pub(crate) mod option {
                use super::{Deserialize, Deserializer, Serializer, $kind};

                #[allow(clippy::ref_option)] // Required by serde's `with` shape.
                pub(crate) fn serialize<S: Serializer>(
                    id: &Option<i32>,
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    match id {
                        Some(id) => serializer
                            .serialize_some(&crate::names::name_of::<$kind, S::Error>(*id)?),
                        None => serializer.serialize_none(),
                    }
                }

                pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
                    deserializer: D,
                ) -> Result<Option<i32>, D::Error> {
                    Option::<String>::deserialize(deserializer)?
                        .map(|name| crate::names::id_of::<$kind, D::Error>(&name))
                        .transpose()
                }
            }

            /// A list of named IDs, kept in the order it holds.
            pub(crate) mod many {
                use super::{Deserialize, Deserializer, Serializer, $kind};

                pub(crate) fn serialize<S: Serializer>(
                    ids: &[i32],
                    serializer: S,
                ) -> Result<S::Ok, S::Error> {
                    serializer.collect_seq(
                        ids.iter()
                            .map(|id| crate::names::name_of::<$kind, S::Error>(*id))
                            .collect::<Result<Vec<_>, S::Error>>()?,
                    )
                }

                pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
                    deserializer: D,
                ) -> Result<Vec<i32>, D::Error> {
                    Vec::<String>::deserialize(deserializer)?
                        .iter()
                        .map(|name| crate::names::id_of::<$kind, D::Error>(name))
                        .collect()
                }
            }
        }
    };
}

shapes!(officer, Officer);
shapes!(advance_team, AdvanceTeam);
shapes!(blueprint, Blueprint);
shapes!(energy_tower_skill, EnergyTowerSkill);
shapes!(commander_skill, CommanderSkill);
shapes!(equipment, Equipment);
shapes!(contraption, Contraption);

/// Reinforcement cards by name. Writing needs nothing else; reading a unit
/// card needs its round, which a match segment appends as `name@round`.
pub(crate) mod card {
    use serde::{Deserialize, Deserializer, Serializer};

    pub(crate) fn name<E: serde::ser::Error>(id: i32) -> Result<String, E> {
        crate::names::name_of::<super::Card, E>(id)
    }

    fn id<E: serde::de::Error>(name: &str) -> Result<i32, E> {
        super::card_id(name).map_err(E::custom)
    }

    /// Ordinary pool cards, whose names need no unit reinforcement round.
    pub(crate) mod many {
        use super::{Deserialize, Deserializer, Serializer};
        pub(crate) fn serialize<S: Serializer>(
            ids: &[i32],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(
                ids.iter()
                    .map(|id| super::name::<S::Error>(*id))
                    .collect::<Result<Vec<_>, _>>()?,
            )
        }
        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<i32>, D::Error> {
            Vec::<String>::deserialize(deserializer)?
                .iter()
                .map(|name| super::id::<D::Error>(name))
                .collect()
        }
    }

    /// Optional ordinary pool card list (used by expanded round-0 `reinforce_pool`).
    pub(crate) mod many_opt {
        use super::{Deserialize, Deserializer, Serializer};
        #[allow(clippy::ref_option)] // serde's `with` signature.
        pub(crate) fn serialize<S: Serializer>(
            ids: &Option<Vec<i32>>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match ids {
                Some(ids) => super::many::serialize(ids, serializer),
                None => serializer.serialize_none(),
            }
        }
        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Vec<i32>>, D::Error> {
            Option::<Vec<String>>::deserialize(deserializer)?
                .map(|names| {
                    names
                        .iter()
                        .map(|name| super::id::<D::Error>(name))
                        .collect()
                })
                .transpose()
        }
    }

    fn refund_amount(name: &str) -> Option<i32> {
        let amount = name.strip_prefix("refund_")?;
        if amount.is_empty() || !amount.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        amount.parse().ok()
    }

    /// A reinforcement answer: a card name or the round's `refund_<amount>`.
    pub(crate) mod choice {
        use super::{Deserialize, Deserializer, Serializer};
        use crate::r#match::ReinforceChoice;

        #[allow(clippy::trivially_copy_pass_by_ref)] // serde's `with` signature.
        pub(crate) fn serialize<S: Serializer>(
            choice: &ReinforceChoice,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match choice {
                ReinforceChoice::Card(card) => {
                    serializer.serialize_str(&super::name::<S::Error>(*card)?)
                }
                ReinforceChoice::Refund(amount) if *amount >= 0 => {
                    serializer.serialize_str(&format!("refund_{amount}"))
                }
                ReinforceChoice::Refund(_) => Err(serde::ser::Error::custom(
                    "reinforcement refund is not negative",
                )),
            }
        }
        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<ReinforceChoice, D::Error> {
            let name = String::deserialize(deserializer)?;
            if let Some(amount) = super::refund_amount(&name) {
                return Ok(ReinforceChoice::Refund(amount));
            }
            super::id::<D::Error>(&name).map(ReinforceChoice::Card)
        }
    }

    /// A round's cards followed by its supply decline option.
    pub(crate) mod offers {
        use super::{Deserialize, Deserializer, Serializer};
        use crate::economy::CardKind;
        use crate::r#match::Offers;
        use serde::Serialize;

        /// Structured representation of one entry in `reinforce_offers`.
        #[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
        #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
        pub enum OfferEntry {
            Officer {
                name: String,
                cost: i32,
            },
            Equipment {
                name: String,
                cost: i32,
            },
            CommanderSkill {
                name: String,
                cost: i32,
            },
            Unit {
                name: String,
                unit: String,
                level: i32,
                squads: i32,
                cost: i32,
            },
            Supply {
                name: String,
                cost: i32,
            },
        }

        #[allow(clippy::ref_option)] // Required by serde's `with` shape.
        pub(crate) fn serialize<S: Serializer, O: std::borrow::Borrow<Offers>>(
            offers: &Option<O>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            match offers {
                Some(offers) => serializer.serialize_some(offers.borrow()),
                None => serializer.serialize_none(),
            }
        }

        pub(crate) fn write<S: Serializer>(
            offers: &Offers,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            use serde::ser::Error;
            if offers.refund < 0 {
                return Err(S::Error::custom("reinforcement refund is not negative"));
            }
            let supply_cost = offers
                .refund
                .checked_neg()
                .ok_or_else(|| S::Error::custom("reinforcement refund overflows cost"))?;
            let catalog = crate::CompiledCatalog::active().map_err(S::Error::custom)?;
            let economy = &catalog.economy;
            let mut entries = Vec::with_capacity(offers.dealt.len() + 1);
            for &card in &offers.dealt {
                let name = super::name::<S::Error>(card)?;
                let cost = economy.card(card).ok_or_else(|| {
                    S::Error::custom(format!("reinforcement card {card} has no price"))
                })?;
                if let Some(ur) = economy.unit_reinforcement(card) {
                    let (unit, _) = catalog.unit_type_from_id(ur.unit).ok_or_else(|| {
                        S::Error::custom(format!("unit card {card} has unknown unit {}", ur.unit))
                    })?;
                    entries.push(OfferEntry::Unit {
                        name,
                        unit: unit.to_owned(),
                        level: ur.level,
                        squads: ur.squads,
                        cost,
                    });
                } else {
                    let entry = match economy.card_kind(card) {
                        Some(CardKind::Officer) => OfferEntry::Officer { name, cost },
                        Some(CardKind::Equipment) => OfferEntry::Equipment { name, cost },
                        Some(CardKind::CommanderSkill) => OfferEntry::CommanderSkill { name, cost },
                        _ => {
                            return Err(S::Error::custom(format!(
                                "reinforcement card {card} has no offer kind"
                            )));
                        }
                    };
                    entries.push(entry);
                }
            }
            entries.push(OfferEntry::Supply {
                name: format!("refund_{}", offers.refund),
                cost: supply_cost,
            });
            entries.serialize(serializer)
        }

        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<Offers>, D::Error> {
            use serde::de::Error;
            let Some(mut entries) = Option::<Vec<OfferEntry>>::deserialize(deserializer)? else {
                return Ok(None);
            };
            let refund = match entries.pop() {
                Some(OfferEntry::Supply { name, cost }) => {
                    let refund = super::refund_amount(&name).ok_or_else(|| {
                        D::Error::custom(
                            "reinforce_offers ends in supply entry refund_<nonnegative integer>",
                        )
                    })?;
                    if refund.checked_neg() != Some(cost) {
                        return Err(D::Error::custom("supply offer cost must equal -<refund>"));
                    }
                    refund
                }
                _ => {
                    return Err(D::Error::custom(
                        "reinforce_offers ends in supply entry refund_<nonnegative integer>",
                    ));
                }
            };
            let catalog = crate::CompiledCatalog::active().map_err(D::Error::custom)?;
            let economy = &catalog.economy;
            let mut dealt = Vec::with_capacity(entries.len());
            for entry in entries {
                let id = match entry {
                    OfferEntry::Supply { .. } => {
                        return Err(D::Error::custom(
                            "supply offer must appear only as the final entry",
                        ));
                    }
                    OfferEntry::Officer { name, cost } => {
                        check_card::<D::Error>(economy, &name, CardKind::Officer, cost)?
                    }
                    OfferEntry::Equipment { name, cost } => {
                        check_card::<D::Error>(economy, &name, CardKind::Equipment, cost)?
                    }
                    OfferEntry::CommanderSkill { name, cost } => {
                        check_card::<D::Error>(economy, &name, CardKind::CommanderSkill, cost)?
                    }
                    OfferEntry::Unit {
                        name,
                        unit,
                        level,
                        squads,
                        cost,
                    } => {
                        let id = super::id::<D::Error>(&name)?;
                        let ur = economy.unit_reinforcement(id).ok_or_else(|| {
                            D::Error::custom(format!("{name} is not a unit reinforcement card"))
                        })?;
                        let expected_unit = catalog.unit_type_from_id(ur.unit).map(|(u, _)| u);
                        if expected_unit != Some(unit.as_str())
                            || ur.level != level
                            || ur.squads != squads
                        {
                            return Err(D::Error::custom(format!(
                                "unit offer {name} disagrees with unit {unit}, level {level}, squads {squads}"
                            )));
                        }
                        if economy.card(id) != Some(cost) {
                            return Err(D::Error::custom(format!(
                                "reinforcement offer {name} has wrong cost {cost}"
                            )));
                        }
                        id
                    }
                };
                dealt.push(id);
            }
            Ok(Some(Offers { dealt, refund }))
        }

        fn check_card<E: serde::de::Error>(
            economy: &crate::economy::Economy,
            name: &str,
            expected_kind: CardKind,
            cost: i32,
        ) -> Result<i32, E> {
            let id = super::id::<E>(name)?;
            if economy.card_kind(id) != Some(expected_kind) {
                return Err(E::custom(format!(
                    "reinforcement offer {name} has wrong card kind"
                )));
            }
            if economy.card(id) != Some(cost) {
                return Err(E::custom(format!(
                    "reinforcement offer {name} has wrong cost {cost}"
                )));
            }
            Ok(id)
        }
    }
}

pub use card::offers::OfferEntry;

/// Technologies grouped by the unit they belong to, `{fang: [name, ...]}`:
/// units in ID order, a unit's technologies in ID order. Stored flat, as IDs.
pub(crate) mod technologies {
    use serde::{Deserializer, Serializer};
    use std::collections::BTreeMap;

    pub(crate) fn serialize<S: Serializer>(ids: &[i32], serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let mut grouped: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for id in ids {
            let unit = super::technology_owner(*id)
                .ok_or_else(|| S::Error::custom(format!("technology {id} belongs to no unit")))?;
            grouped.entry(unit).or_default().push(*id);
        }
        super::loadout::serialize(&grouped, serializer)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<i32>, D::Error> {
        let grouped = super::loadout::deserialize(deserializer)?;
        let mut ids: Vec<i32> = grouped.into_values().flatten().collect();
        ids.sort_unstable();
        Ok(ids)
    }
}

/// A mapping from unit type to that unit's technologies, both by name:
/// `{fortress: [anti_air_barrage, ...]}`, units and technologies in ID order.
///
/// Match headers write `tech_loadout` in compact form as `"full"` when every
/// standard 1v1 technology is enabled, or as the `{unit: [tech, ...]}` mapping
/// otherwise. `--expanded` always writes the mapping by name.
pub mod loadout {
    use serde::de::MapAccess;
    use serde::{Deserializer, Serializer};
    use std::borrow::Borrow;
    use std::collections::BTreeMap;
    use std::fmt;

    fn is_full_loadout(map: &BTreeMap<i32, Vec<i32>>, full: &BTreeMap<i32, Vec<i32>>) -> bool {
        if map.len() != full.len() {
            return false;
        }
        for (unit, expected) in full {
            let Some(actual) = map.get(unit) else {
                return false;
            };
            let mut sorted = actual.clone();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted != *expected {
                return false;
            }
        }
        true
    }

    /// Writes a compact loadout (`"full"` when every standard 1v1 technology is
    /// enabled, otherwise `{unit: [tech, ...]}`).
    ///
    /// # Errors
    ///
    /// Returns an error when a unit or technology is outside this build's standard table.
    pub fn serialize_compact<S, M>(map: &M, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        M: Borrow<BTreeMap<i32, Vec<i32>>>,
    {
        use serde::ser::Error;
        let compiled = crate::CompiledCatalog::active().map_err(S::Error::custom)?;
        let full = compiled.economy.unit_technologies();
        if is_full_loadout(map.borrow(), &full) {
            serializer.serialize_str("full")
        } else {
            serialize(map, serializer)
        }
    }

    /// Writes a loadout by name (`{unit: [tech, ...]}`).
    ///
    /// # Errors
    ///
    /// Returns an error when a unit or a technology has no name in this build.
    pub fn serialize<S, M>(map: &M, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
        M: Borrow<BTreeMap<i32, Vec<i32>>>,
    {
        use serde::ser::Error;
        let compiled = crate::CompiledCatalog::active().map_err(S::Error::custom)?;
        let mut rows = Vec::new();
        for (unit, technologies) in map.borrow() {
            let name = compiled
                .unit_type_from_id(*unit)
                .map(|(name, _)| name.to_owned())
                .ok_or_else(|| {
                    S::Error::custom(format!("unit ID {unit} has no type name in this build"))
                })?;
            let mut sorted = technologies.clone();
            sorted.sort_unstable();
            let named = sorted
                .iter()
                .map(|technology| super::technology_name::<S::Error>(*unit, *technology))
                .collect::<Result<Vec<_>, _>>()?;
            rows.push((name, named));
        }
        serializer.collect_map(rows)
    }

    /// Reads a loadout written either as `"full"` or as `{unit: [tech, ...]}`.
    ///
    /// # Errors
    ///
    /// Returns an error when a string other than `"full"` or an unknown unit/technology name is given.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<i32, Vec<i32>>, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = BTreeMap<i32, Vec<i32>>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("\"full\" or a {unit: [tech, ...]} mapping")
            }

            fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Self::Value, E> {
                if value == "full" {
                    crate::CompiledCatalog::try_with_current(|compiled| {
                        Ok(compiled.economy.unit_technologies())
                    })
                    .map_err(E::custom)
                } else {
                    Err(E::custom(format!(
                        "tech_loadout must be \"full\" or a {{unit: [tech, ...]}} mapping, got {value:?}"
                    )))
                }
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                use serde::de::Error;
                let mut map = BTreeMap::new();
                while let Some((name, technologies)) = access.next_entry::<String, Vec<String>>()? {
                    let unit = crate::catalog::unit_id_from_type(&name).ok_or_else(|| {
                        M::Error::custom(format!("{name} is not a unit type of this build"))
                    })?;
                    let mut ids = technologies
                        .iter()
                        .map(|technology| super::technology_id::<M::Error>(unit, technology))
                        .collect::<Result<Vec<_>, _>>()?;
                    ids.sort_unstable();
                    map.insert(unit, ids);
                }
                Ok(map)
            }
        }
        deserializer.deserialize_any(Visitor)
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    mod tests {
        use super::*;
        use serde::Deserialize;

        #[derive(Debug, Deserialize, PartialEq, Eq)]
        struct Wrapper(#[serde(with = "super")] BTreeMap<i32, Vec<i32>>);

        #[derive(serde::Serialize)]
        struct CompactWrapper<'a>(
            #[serde(serialize_with = "super::serialize_compact")] &'a BTreeMap<i32, Vec<i32>>,
        );

        #[derive(serde::Serialize)]
        struct ExpandedWrapper<'a>(
            #[serde(serialize_with = "super::serialize")] &'a BTreeMap<i32, Vec<i32>>,
        );

        #[test]
        fn loadout_round_trips_full_empty_and_partial_mappings() {
            let _scope =
                crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
            let economy = &crate::CompiledCatalog::test_mechabellum().economy;
            let full = economy.unit_technologies();
            let full_yaml = yaml_serde::to_string(&CompactWrapper(&full)).unwrap();
            assert_eq!(full_yaml.trim(), "full");
            assert_eq!(yaml_serde::from_str::<Wrapper>(&full_yaml).unwrap().0, full);

            let empty = BTreeMap::new();
            let empty_yaml = yaml_serde::to_string(&CompactWrapper(&empty)).unwrap();
            assert_eq!(empty_yaml.trim(), "{}");
            assert_eq!(
                yaml_serde::from_str::<Wrapper>(&empty_yaml).unwrap().0,
                empty
            );

            // Keep 4 per normal unit and up to 6 for factory/abyss/mountain.
            let mut custom = BTreeMap::new();
            for (unit, mut list) in full {
                list.truncate(crate::r#match::research_limit(unit));
                custom.insert(unit, list);
            }
            let custom_yaml = yaml_serde::to_string(&CompactWrapper(&custom)).unwrap();
            assert!(custom_yaml.contains("fortress:"));
            assert_eq!(
                yaml_serde::from_str::<Wrapper>(&custom_yaml).unwrap().0,
                custom
            );

            let expanded_yaml = yaml_serde::to_string(&ExpandedWrapper(&custom)).unwrap();
            assert_eq!(custom_yaml, expanded_yaml);
        }

        #[test]
        fn loadout_refuses_legacy_base64url_and_unknown_strings() {
            let _scope =
                crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
            assert!(yaml_serde::from_str::<Wrapper>("bad").is_err());
            assert!(
                yaml_serde::from_str::<Wrapper>("Q_zQg-wvEatKxuTDd7EHjP___y_RWVse6ZdLS3x5AQ")
                    .is_err()
            );
        }
    }
}
