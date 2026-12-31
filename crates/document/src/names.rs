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

use crate::compiled_catalog::{
    active_mode_refs, active_rules, try_with_active_mode_refs, try_with_active_rules,
    with_active_rules,
};
pub use mechcore_modpack::compiled::Named;
use mechcore_modpack::{CompiledRules, ModeResolvedIds, ModeRulesSpec};

/// Passive resolved card metadata used by [`card::offers`] wire codecs without
/// consulting dynamic economy or reinforcement policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OfferCardRef {
    Perk {
        cost: i32,
    },
    Variant {
        cost: i32,
    },
    Equipment {
        cost: i32,
    },
    CommanderSkill {
        cost: i32,
    },
    Unit {
        unit: String,
        level: i32,
        squads: i32,
        cost: i32,
    },
}

/// Passive resolved mode-scoped reference table supplied by the caller
/// (`mechcore-mode`) for structural `Match` / `State` / `Action` wire codecs.
///
/// Carries only static ID/name mappings and precomputed card/opening deltas —
/// zero policy execution, zero PRNG, and zero serde hooks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModeReferenceTable {
    pub teams: Named,
    pub team_core_deltas: BTreeMap<i32, i32>,
    pub specialist_core_deltas: BTreeMap<i32, i32>,
    /// A unit card's name by ID, and its ID by `(name, from_round)`.
    pub unit_cards: BTreeMap<i32, String>,
    pub unit_card_ids: BTreeMap<(String, i32), i32>,
    /// Pre-resolved reinforcement offer card kinds, unit shapes, and costs.
    pub offer_cards: BTreeMap<i32, OfferCardRef>,
}

impl ModeReferenceTable {
    /// Builds a passive [`ModeReferenceTable`] from static [`CompiledRules`]
    /// and a single resolved mode (`(mode, mode_ids)`).
    ///
    /// # Errors
    ///
    /// Returns an error if any mode starter or unit card references an unknown
    /// or non-deployable entity or collides in `(name, from_round)`.
    #[allow(clippy::too_many_lines)]
    pub fn from_mode(
        static_rules: &CompiledRules,
        mode: &ModeRulesSpec,
        mode_ids: &ModeResolvedIds,
    ) -> Result<Self, String> {
        let mut unit_cards = BTreeMap::new();
        let mut unit_card_ids = BTreeMap::new();
        let mut offer_cards = BTreeMap::new();

        for (slug, perk) in &static_rules.rules.perks {
            let &perk_id = static_rules
                .ids
                .perks
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for perk {slug:?}"))?;
            if let Some(supply) = perk.supply {
                offer_cards.insert(perk_id, OfferCardRef::Perk { cost: supply });
            }
        }
        for (unit_slug, variant_slug, variant) in static_rules.rules.all_variants() {
            let variant_id = static_rules
                .ids
                .variant_id(unit_slug, variant_slug)
                .ok_or_else(|| {
                    format!("missing resolved id for variant {unit_slug}.{variant_slug}")
                })?;
            if let Some(supply) = variant.supply {
                offer_cards.insert(variant_id, OfferCardRef::Variant { cost: supply });
            }
        }
        for (slug, equip) in &static_rules.rules.equipments {
            let &equip_id = static_rules
                .ids
                .equipments
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for equipment {slug:?}"))?;
            if let Some(card) = equip.card {
                offer_cards.insert(equip_id, OfferCardRef::Equipment { cost: card.supply });
            }
        }
        for (slug, tactic) in &static_rules.rules.tactics {
            let &tactic_id = static_rules
                .ids
                .tactics
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for tactic {slug:?}"))?;
            if let Some(card) = tactic.card {
                offer_cards.insert(
                    tactic_id,
                    OfferCardRef::CommanderSkill { cost: card.supply },
                );
            }
        }

        // Register active unit cards first so active entries always take precedence.
        for retired_pass in [false, true] {
            for card in mode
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
                offer_cards.insert(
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
        for (name, starter) in &mode.opening.starters {
            let &id = mode_ids
                .starters
                .get(name)
                .ok_or_else(|| format!("missing resolved id for starter {name:?}"))?;
            teams.insert(id, name.clone());
            team_core_deltas.insert(id, starter.core_hp_delta);
        }

        let mut specialist_core_deltas = BTreeMap::new();
        for (slug, entry) in &mode.opening.specialists {
            let perk =
                static_rules.rules.perks.get(slug).ok_or_else(|| {
                    format!("opening.specialists references unknown perk {slug:?}")
                })?;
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

        Ok(Self {
            teams,
            team_core_deltas,
            specialist_core_deltas,
            unit_cards,
            unit_card_ids,
            offer_cards,
        })
    }

    /// Updates the displayed offer cost for active ordinary cards whose
    /// effective supply was overridden by the mode's ordinary catalog.
    ///
    /// Leaves static entity entries intact so historical offer decoding never
    /// depends on current pool membership, and never alters unit card entries.
    pub fn apply_ordinary_card_costs(&mut self, costs: impl IntoIterator<Item = (i32, i32)>) {
        for (id, supply) in costs {
            if let Some(
                OfferCardRef::Perk { cost }
                | OfferCardRef::Variant { cost }
                | OfferCardRef::Equipment { cost }
                | OfferCardRef::CommanderSkill { cost },
            ) = self.offer_cards.get_mut(&id)
            {
                *cost = supply;
            }
        }
    }

    /// Computes an opening offer's net reactor-core delta from passive tables.
    ///
    /// # Errors
    ///
    /// Returns an error if `team` or `specialist` is absent from opening tables.
    pub fn opening_core_modify(&self, team: i32, specialist: i32) -> Result<i32, String> {
        let team_delta = self
            .team_core_deltas
            .get(&team)
            .copied()
            .ok_or_else(|| format!("unknown advance team {team}"))?;
        let spec_delta = self
            .specialist_core_deltas
            .get(&specialist)
            .copied()
            .ok_or_else(|| format!("unknown specialist {specialist}"))?;
        Ok(team_delta + spec_delta)
    }
}

/// The unit a technology belongs to.
#[must_use]
pub fn technology_owner(technology: i32) -> Option<i32> {
    with_active_rules(|rules| rules.technology_owner(technology))
}

/// The unit a variant belongs to.
#[must_use]
pub fn variant_owner(variant: i32) -> Option<i32> {
    with_active_rules(|rules| rules.variant_owner(variant))
}

/// A perk's canonical slug, which a report or opening state quotes.
#[must_use]
pub fn perk_name(id: i32) -> Option<String> {
    with_active_rules(|rules| rules.perk_key(id).map(str::to_owned))
}

/// A perk or `<unit>.<variant>` reference name, which a report quotes.
#[must_use]
pub fn officer_name(id: i32) -> Option<String> {
    with_active_rules(|rules| rules.specialist_key(id).map(str::to_owned))
}

/// A kind of named row, resolved against static [`CompiledRules`] and optional
/// passive [`ModeReferenceTable`].
pub(crate) trait Kind {
    const WHAT: &'static str;
    fn resolve_name(id: i32) -> Result<Option<String>, String>;
    fn resolve_id(name: &str) -> Result<Option<i32>, String>;
}

macro_rules! static_kind {
    ($kind:ident, $field:ident, $what:literal) => {
        pub(crate) struct $kind;
        impl Kind for $kind {
            const WHAT: &'static str = $what;
            fn resolve_name(id: i32) -> Result<Option<String>, String> {
                try_with_active_rules(|rules| Ok(rules.names.$field.name(id).map(str::to_owned)))
            }
            fn resolve_id(name: &str) -> Result<Option<i32>, String> {
                try_with_active_rules(|rules| Ok(rules.names.$field.id(name)))
            }
        }
    };
}

static_kind!(Perk, perks, "perk");
static_kind!(Blueprint, blueprints, "blueprint");
static_kind!(EnergyTowerSkill, energy_tower_skills, "energy tower skill");
static_kind!(CommanderSkill, commander_skills, "commander skill");
static_kind!(Equipment, equipment, "equipment item");

pub(crate) struct AdvanceTeam;
impl Kind for AdvanceTeam {
    const WHAT: &'static str = "opening team";
    fn resolve_name(id: i32) -> Result<Option<String>, String> {
        try_with_active_mode_refs(|refs| Ok(refs.teams.name(id).map(str::to_owned)))
    }
    fn resolve_id(name: &str) -> Result<Option<i32>, String> {
        try_with_active_mode_refs(|refs| Ok(refs.teams.id(name)))
    }
}

/// A contraption, by the name a layout gives it.
pub(crate) struct Contraption;
impl Kind for Contraption {
    const WHAT: &'static str = "contraption";
    fn resolve_name(id: i32) -> Result<Option<String>, String> {
        try_with_active_rules(|rules| Ok(rules.contraption_type_from_id(id).map(str::to_owned)))
    }
    fn resolve_id(name: &str) -> Result<Option<i32>, String> {
        try_with_active_rules(|rules| Ok(rules.contraptions.get(name).map(|entry| entry.id)))
    }
}

/// A reinforcement card that grants a named thing. A unit card is not one:
/// its name needs its round, which [`card`] handles.
pub(crate) struct Card;
impl Kind for Card {
    const WHAT: &'static str = "reinforcement card";
    fn resolve_name(id: i32) -> Result<Option<String>, String> {
        let rules = active_rules()?;
        let static_names = &rules.names;
        if let Some(name) = static_names
            .officers
            .name(id)
            .or_else(|| static_names.commander_skills.name(id))
            .or_else(|| static_names.equipment.name(id))
        {
            return Ok(Some(name.to_owned()));
        }
        if let Ok(refs) = active_mode_refs() {
            return Ok(refs.unit_cards.get(&id).cloned());
        }
        Ok(None)
    }
    fn resolve_id(name: &str) -> Result<Option<i32>, String> {
        try_with_active_rules(|rules| {
            let names = &rules.names;
            Ok(names
                .officers
                .id(name)
                .or_else(|| names.commander_skills.id(name))
                .or_else(|| names.equipment.id(name)))
        })
    }
}

/// Whether a name is a unit card's, `scorpion_1x_lv2`, which is read within
/// its round.
#[must_use]
pub fn is_unit_card(name: &str) -> bool {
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
    if let Some((card, round)) = name.split_once('@') {
        let round: i32 = round
            .parse()
            .map_err(|_| format!("{name} names no round"))?;
        return try_with_active_mode_refs(|refs| {
            refs.unit_card_ids
                .get(&(card.to_owned(), round))
                .copied()
                .ok_or_else(|| format!("no unit card is {card} in round {round}"))
        });
    }
    if is_unit_card(name) {
        return Err(format!("unit card {name} is only read within its round"));
    }
    Card::resolve_id(name)?
        .ok_or_else(|| format!("{name} is not a reinforcement card of this build"))
}

pub(crate) fn name_of<K: Kind, E: serde::ser::Error>(id: i32) -> Result<String, E> {
    K::resolve_name(id)
        .map_err(E::custom)?
        .ok_or_else(|| E::custom(format!("{} {id} has no name in this build", K::WHAT)))
}

pub(crate) fn id_of<K: Kind, E: serde::de::Error>(name: &str) -> Result<i32, E> {
    K::resolve_id(name)
        .map_err(E::custom)?
        .ok_or_else(|| E::custom(format!("no {} of this build is named {name}", K::WHAT)))
}

/// A variant's local slug, within its owning unit.
pub(crate) fn variant_name<E: serde::ser::Error>(unit: i32, variant: i32) -> Result<String, E> {
    try_with_active_rules(|rules| {
        rules
            .variant_key(unit, variant)
            .map(str::to_owned)
            .ok_or_else(|| format!("variant {variant} is not one of unit {unit}'s"))
    })
    .map_err(E::custom)
}

/// A variant's ID, from its local slug within its owning unit.
pub(crate) fn variant_id<E: serde::de::Error>(
    unit_name: &str,
    unit: i32,
    name: &str,
) -> Result<i32, E> {
    try_with_active_rules(|rules| {
        rules
            .names
            .variants
            .get(&unit)
            .and_then(|named| named.id(name))
            .ok_or_else(|| format!("{name} is not a variant of unit {unit_name}"))
    })
    .map_err(E::custom)
}

/// A technology's name, within its unit.
pub(crate) fn technology_name<E: serde::ser::Error>(
    unit: i32,
    technology: i32,
) -> Result<String, E> {
    try_with_active_rules(|rules| {
        rules
            .technology_key(unit, technology)
            .map(str::to_owned)
            .ok_or_else(|| format!("technology {technology} is not one of unit {unit}'s"))
    })
    .map_err(E::custom)
}

/// A technology's ID, from its name within its unit.
pub(crate) fn technology_id<E: serde::de::Error>(unit: i32, name: &str) -> Result<i32, E> {
    try_with_active_rules(|rules| {
        rules
            .names
            .technologies
            .get(&unit)
            .and_then(|named| named.id(name))
            .ok_or_else(|| format!("{name} is not a technology of unit {unit}"))
    })
    .map_err(E::custom)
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

shapes!(perk, Perk);
shapes!(advance_team, AdvanceTeam);
shapes!(blueprint, Blueprint);
shapes!(energy_tower_skill, EnergyTowerSkill);
shapes!(commander_skill, CommanderSkill);
shapes!(equipment, Equipment);
shapes!(contraption, Contraption);

/// Formats a reinforcement card ID into its canonical name in the active scope.
///
/// # Errors
///
/// Returns an error if no scope is active or the card ID is unknown.
pub fn card_name(id: i32) -> Result<String, String> {
    card::name::<yaml_serde::Error>(id).map_err(|e| e.to_string())
}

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
        use crate::r#match::Offers;
        use crate::names::{ModeReferenceTable, OfferCardRef};
        use serde::Serialize;

        /// Structured representation of one entry in `reinforce_offers`.
        #[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
        #[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
        pub enum OfferEntry {
            Perk {
                name: String,
                cost: i32,
            },
            Variant {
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
            let refs = crate::compiled_catalog::active_mode_refs().map_err(S::Error::custom)?;
            let mut entries = Vec::with_capacity(offers.dealt.len() + 1);
            for &card in &offers.dealt {
                let name = super::name::<S::Error>(card)?;
                let entry = match refs.offer_cards.get(&card) {
                    Some(OfferCardRef::Perk { cost }) => OfferEntry::Perk { name, cost: *cost },
                    Some(OfferCardRef::Variant { cost }) => {
                        OfferEntry::Variant { name, cost: *cost }
                    }
                    Some(OfferCardRef::Equipment { cost }) => {
                        OfferEntry::Equipment { name, cost: *cost }
                    }
                    Some(OfferCardRef::CommanderSkill { cost }) => {
                        OfferEntry::CommanderSkill { name, cost: *cost }
                    }
                    Some(OfferCardRef::Unit {
                        unit,
                        level,
                        squads,
                        cost,
                    }) => OfferEntry::Unit {
                        name,
                        unit: unit.clone(),
                        level: *level,
                        squads: *squads,
                        cost: *cost,
                    },
                    None => {
                        return Err(S::Error::custom(format!(
                            "reinforcement card {card} has no offer entry"
                        )));
                    }
                };
                entries.push(entry);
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
            let refs = crate::compiled_catalog::active_mode_refs().map_err(D::Error::custom)?;
            let mut dealt = Vec::with_capacity(entries.len());
            for entry in entries {
                let id = match entry {
                    OfferEntry::Supply { .. } => {
                        return Err(D::Error::custom(
                            "supply offer must appear only as the final entry",
                        ));
                    }
                    OfferEntry::Perk { name, cost } => check_card::<D::Error>(
                        &refs,
                        &name,
                        |r| matches!(r, OfferCardRef::Perk { cost: c } if *c == cost),
                        |r| matches!(r, OfferCardRef::Perk { .. }),
                        cost,
                    )?,
                    OfferEntry::Variant { name, cost } => check_card::<D::Error>(
                        &refs,
                        &name,
                        |r| matches!(r, OfferCardRef::Variant { cost: c } if *c == cost),
                        |r| matches!(r, OfferCardRef::Variant { .. }),
                        cost,
                    )?,
                    OfferEntry::Equipment { name, cost } => check_card::<D::Error>(
                        &refs,
                        &name,
                        |r| matches!(r, OfferCardRef::Equipment { cost: c } if *c == cost),
                        |r| matches!(r, OfferCardRef::Equipment { .. }),
                        cost,
                    )?,
                    OfferEntry::CommanderSkill { name, cost } => check_card::<D::Error>(
                        &refs,
                        &name,
                        |r| matches!(r, OfferCardRef::CommanderSkill { cost: c } if *c == cost),
                        |r| matches!(r, OfferCardRef::CommanderSkill { .. }),
                        cost,
                    )?,
                    OfferEntry::Unit {
                        name,
                        unit,
                        level,
                        squads,
                        cost,
                    } => {
                        let id = super::id::<D::Error>(&name)?;
                        let Some(OfferCardRef::Unit {
                            unit: expected_unit,
                            level: expected_level,
                            squads: expected_squads,
                            cost: expected_cost,
                        }) = refs.offer_cards.get(&id)
                        else {
                            return Err(D::Error::custom(format!(
                                "{name} is not a unit reinforcement card"
                            )));
                        };
                        if expected_unit != &unit
                            || *expected_level != level
                            || *expected_squads != squads
                        {
                            return Err(D::Error::custom(format!(
                                "unit offer {name} disagrees with unit {unit}, level {level}, squads {squads}"
                            )));
                        }
                        if *expected_cost != cost {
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
            refs: &ModeReferenceTable,
            name: &str,
            matches_all: impl FnOnce(&OfferCardRef) -> bool,
            matches_kind: impl FnOnce(&OfferCardRef) -> bool,
            cost: i32,
        ) -> Result<i32, E> {
            let id = super::id::<E>(name)?;
            let Some(entry) = refs.offer_cards.get(&id) else {
                return Err(E::custom(format!(
                    "reinforcement offer {name} has wrong card kind"
                )));
            };
            if !matches_kind(entry) {
                return Err(E::custom(format!(
                    "reinforcement offer {name} has wrong card kind"
                )));
            }
            if !matches_all(entry) {
                return Err(E::custom(format!(
                    "reinforcement offer {name} has wrong cost {cost}"
                )));
            }
            Ok(id)
        }
    }
}

pub use card::offers::OfferEntry;

/// Unit-owned variants grouped by the unit they belong to, `{phoenix: [mass_produced]}`:
/// units in ID order, a unit's variants in ID order. Stored flat as unique IDs.
pub(crate) mod variants {
    use serde::de::MapAccess;
    use serde::{Deserializer, Serializer};
    use std::collections::{BTreeMap, BTreeSet};
    use std::fmt;

    pub(crate) fn serialize<S: Serializer>(ids: &[i32], serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::Error;
        let rules = super::active_rules().map_err(S::Error::custom)?;
        let mut grouped: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for &id in ids {
            let unit = rules
                .variant_owner(id)
                .ok_or_else(|| S::Error::custom(format!("variant {id} belongs to no unit")))?;
            grouped.entry(unit).or_default().push(id);
        }
        let mut rows = Vec::with_capacity(grouped.len());
        for (unit, mut variants) in grouped {
            let unit_name = rules
                .unit_type_from_id(unit)
                .map(|(name, _)| name.to_owned())
                .ok_or_else(|| {
                    S::Error::custom(format!("unit ID {unit} has no type name in this build"))
                })?;
            variants.sort_unstable();
            let named = variants
                .iter()
                .map(|variant| super::variant_name::<S::Error>(unit, *variant))
                .collect::<Result<Vec<_>, _>>()?;
            rows.push((unit_name, named));
        }
        serializer.collect_map(rows)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<i32>, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Vec<i32>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a {unit: [variant, ...]} mapping")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                use serde::de::Error;
                let mut seen_units = BTreeSet::new();
                let mut ids = Vec::new();
                while let Some((unit_name, variants)) =
                    access.next_entry::<String, Vec<String>>()?
                {
                    let unit = crate::catalog::unit_id_from_type(&unit_name).ok_or_else(|| {
                        M::Error::custom(format!("{unit_name} is not a unit type of this build"))
                    })?;
                    if !seen_units.insert(unit) {
                        return Err(M::Error::custom(format!(
                            "duplicate unit key {unit_name} in variants"
                        )));
                    }
                    let mut seen_variants = BTreeSet::new();
                    for slug in &variants {
                        let id = super::variant_id::<M::Error>(&unit_name, unit, slug)?;
                        if !seen_variants.insert(id) {
                            return Err(M::Error::custom(format!(
                                "duplicate variant {unit_name}.{slug} in variants"
                            )));
                        }
                        ids.push(id);
                    }
                }
                ids.sort_unstable();
                Ok(ids)
            }
        }
        deserializer.deserialize_map(Visitor)
    }
}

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
        let rules = super::active_rules().map_err(S::Error::custom)?;
        let full = rules.unit_technologies();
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
        let rules = super::active_rules().map_err(S::Error::custom)?;
        let mut rows = Vec::new();
        for (unit, technologies) in map.borrow() {
            let name = rules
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
                    super::try_with_active_rules(|rules| Ok(rules.unit_technologies()))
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
            let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
            let full = crate::test_mechabellum_rules().unit_technologies();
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
            let _scope = crate::enter_rules_scope(crate::test_mechabellum_rules());
            assert!(yaml_serde::from_str::<Wrapper>("bad").is_err());
            assert!(
                yaml_serde::from_str::<Wrapper>("Q_zQg-wvEatKxuTDd7EHjP___y_RWVse6ZdLS3x5AQ")
                    .is_err()
            );
        }
    }
}
