//! External namespaces remain distinct even when two names or numbers coincide.
use super::{CombatEffect, PerkCatalog};
use crate::{
    pack_rules::{AliasesCatalog, NativeIds},
    skills::SkillDelivery,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NativeSpace {
    Technology,
    Card,
    FacilityAction,
    FacilityUpgrade,
    Production,
}

#[derive(Debug, PartialEq, Eq)]
pub struct CatalogBindings {
    pub aliases: AliasesCatalog,
    /// Native order for mode-defined tables, separate from perk identities.
    pub mode_pins: BTreeMap<String, BTreeMap<String, i32>>,
    /// Optional native group pins. Mode scripts determine actual membership.
    pub variant_groups: BTreeMap<String, i32>,
    ids: BTreeMap<(NativeSpace, i32), Identity>,
    ordinals: BTreeMap<String, BTreeMap<String, u32>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    Perk { scope: String, name: String },
    Equipment(String),
    Tactic(String),
}

impl CatalogBindings {
    fn bind_mode_pins(&mut self, n: &NativeIds) {
        for (key, table) in [
            ("maps", &n.maps),
            ("starters", &n.starters),
            ("unit_cards", &n.unit_cards),
            ("unit_round_pools", &n.unit_round_pools),
        ] {
            self.mode_pins.insert(key.to_owned(), table.clone());
        }
    }

    /// Stable one-based ordinal within this catalog, independent of original IDs.
    #[must_use]
    pub fn ordinal(&self, scope: &str, name: &str) -> Option<u32> {
        self.ordinals.get(scope)?.get(name).copied()
    }
    #[must_use]
    pub fn native(&self, space: NativeSpace, id: i32) -> Option<&Identity> {
        self.ids.get(&(space, id))
    }

    /// Pinned external identities in numeric order, without flattening scopes.
    pub fn pins(&self, space: NativeSpace) -> impl Iterator<Item = (i32, &Identity)> {
        self.ids
            .range((space, i32::MIN)..=(space, i32::MAX))
            .map(|((_, id), item)| (*id, item))
    }

    fn insert(&mut self, space: NativeSpace, id: i32, item: Identity) -> Result<(), String> {
        if id <= 0 || self.ids.insert((space, id), item).is_some() {
            return Err(format!("invalid or duplicate {space:?} ID {id}"));
        }
        Ok(())
    }
}

impl PerkCatalog {
    /// Bind pinned external IDs without introducing card categories into perk lookup.
    /// # Errors
    /// Rejects unknown targets and duplicate numbers within an external namespace.
    pub fn bind(
        &self,
        native: Option<&NativeIds>,
        aliases: AliasesCatalog,
    ) -> Result<CatalogBindings, String> {
        self.check_aliases(&aliases)?;
        let mut result = CatalogBindings {
            aliases,
            variant_groups: BTreeMap::new(),
            mode_pins: BTreeMap::new(),
            ids: BTreeMap::new(),
            ordinals: BTreeMap::new(),
        };
        for (index, (scope, name, _)) in self.perks().enumerate() {
            result.ordinals.entry(scope.into()).or_default().insert(
                name.into(),
                u32::try_from(index + 1).map_err(|_| "too many perks")?,
            );
        }
        let Some(n) = native else {
            return Ok(result);
        };
        result.bind_mode_pins(n);
        for (name, &id) in &n.equipments {
            let def = self.require_equipment(name)?;
            if produces(def) {
                result.insert(
                    NativeSpace::Production,
                    id,
                    Identity::Equipment(name.clone()),
                )?;
            }
            result.insert(NativeSpace::Card, id, Identity::Equipment(name.clone()))?;
        }
        self.bind_card_groups(n, &mut result)?;
        let mut primary = BTreeSet::new();
        for (space, table, officer) in [
            (NativeSpace::Card, &n.perks, false),
            (NativeSpace::FacilityAction, &n.facility_actions, false),
            (NativeSpace::FacilityUpgrade, &n.facility_upgrades, false),
            (NativeSpace::Card, &n.facility_upgrade_officers, true),
        ] {
            for (name, &id) in table {
                self.require_perk("global", name)?;
                if officer {
                    if !n.facility_upgrades.contains_key(name) {
                        return Err(format!("missing facility upgrade for officer {name}"));
                    }
                } else if !primary.insert(("global", name.as_str())) {
                    return Err(format!("ambiguous global pin {name}"));
                }
                result.insert(
                    space,
                    id,
                    Identity::Perk {
                        scope: "global".into(),
                        name: name.clone(),
                    },
                )?;
            }
        }
        for (space, table) in [
            (NativeSpace::Technology, &n.technologies),
            (NativeSpace::Card, &n.variants),
        ] {
            for (scope, entries) in table {
                for (name, &id) in entries {
                    let def = self.require_perk(scope, name)?;
                    if !primary.insert((scope.as_str(), name.as_str())) {
                        return Err(format!("ambiguous pin ({scope}, {name})"));
                    }
                    let identity = Identity::Perk {
                        scope: scope.clone(),
                        name: name.clone(),
                    };
                    if produces(def) {
                        result.insert(NativeSpace::Production, id, identity.clone())?;
                    }
                    result.insert(space, id, identity)?;
                }
            }
        }
        for (scope, entries) in &n.skill_production_sources {
            for (name, &id) in entries {
                let def = self.require_perk(scope, name)?;
                if !def
                    .weapon_slot
                    .as_ref()
                    .and_then(|s| s.skill.as_ref())
                    .is_some_and(|s| matches!(s.delivery, SkillDelivery::GateProduction { .. }))
                {
                    return Err(format!("missing production weapon ({scope}, {name})"));
                }
                result.insert(
                    NativeSpace::Production,
                    id,
                    Identity::Perk {
                        scope: scope.clone(),
                        name: name.clone(),
                    },
                )?;
            }
        }
        Ok(result)
    }

    fn bind_card_groups(&self, n: &NativeIds, result: &mut CatalogBindings) -> Result<(), String> {
        let mut used = BTreeSet::new();
        for (scope, &id) in &n.opening_groups.variant_groups {
            if id <= 0 || !used.insert(id) || self.expanded()["units"].get(scope).is_none() {
                return Err(format!("invalid variant group {scope} with id {id}"));
            }
            result.variant_groups.insert(scope.clone(), id);
        }
        for (name, &id) in &n.tactics {
            if self.expanded()["tactics"].get(name).is_none() {
                return Err(format!("unknown tactic {name} in compat"));
            }
            result.insert(NativeSpace::Card, id, Identity::Tactic(name.clone()))?;
        }
        Ok(())
    }

    fn check_aliases(&self, aliases: &AliasesCatalog) -> Result<(), String> {
        for name in aliases.equipments.values() {
            self.require_equipment(name)?;
        }
        for name in aliases
            .perks
            .values()
            .chain(aliases.facility_actions.values())
            .chain(aliases.facility_upgrades.values())
        {
            self.require_perk("global", name)?;
        }
        for (scope, entries) in aliases.technologies.iter().chain(&aliases.variants) {
            for name in entries.values() {
                self.require_perk(aliases.unit(scope), name)?;
            }
        }
        Ok(())
    }

    fn require_perk(&self, scope: &str, name: &str) -> Result<&super::Definition, String> {
        self.perk(scope, name)
            .ok_or_else(|| format!("unknown perk ({scope}, {name}) in compat"))
    }

    fn require_equipment(&self, name: &str) -> Result<&super::Definition, String> {
        self.equipment(name)
            .ok_or_else(|| format!("unknown equipment {name} in compat"))
    }
}

fn produces(def: &super::Definition) -> bool {
    def.effects.iter().any(|effect| match effect {
        CombatEffect::Unit(inner, _) => {
            matches!(inner.as_ref(), crate::pack_rules::Effect::Production(_))
        }
        _ => false,
    })
}
