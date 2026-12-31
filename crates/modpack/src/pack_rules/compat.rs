//! Compatibility numeric ID/alias tables and deterministic ID/binding synthesis.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{
    DeploymentActionKind, DeploymentTraitKind, Effect, ModeRulesSpec, PackRules, StructureSpec,
    TacticEffectSpec, format_variant_ref, parse_variant_ref,
};

// ============================================================================
// Compat Tables (compat/native_ids.yaml & compat/aliases.yaml)
// ============================================================================

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StructureNativeIds {
    #[serde(default)]
    pub towers: BTreeMap<String, u32>,
    #[serde(default)]
    pub fortifications: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpeningGroupNativeIds {
    /// Pinned native mutual-exclusion group IDs keyed by owning unit slug
    /// (preserving non-contiguous historical IDs).
    #[serde(default)]
    pub variant_groups: BTreeMap<String, i32>,
    #[serde(default)]
    pub structure_groups: BTreeMap<String, i32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegacyCompatIds {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub level_four_powers_extra: Vec<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_powers_extra: Vec<i32>,
}

/// Optional `compat/native_ids.yaml` mapping rules slugs to pinned numeric IDs
/// for byte-identical MCFR content hashes, external replay codes, and PRNG draw order.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeIds {
    #[serde(default)]
    pub units: BTreeMap<String, u32>,
    #[serde(default)]
    pub technologies: BTreeMap<String, BTreeMap<String, i32>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub variants: BTreeMap<String, BTreeMap<String, i32>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub skill_production_sources: BTreeMap<String, BTreeMap<String, i32>>,
    #[serde(default)]
    pub structures: StructureNativeIds,
    #[serde(default)]
    pub contraptions: BTreeMap<String, i32>,
    #[serde(default)]
    pub equipments: BTreeMap<String, i32>,
    #[serde(default)]
    pub perks: BTreeMap<String, i32>,
    #[serde(default)]
    pub tactics: BTreeMap<String, i32>,
    #[serde(default)]
    pub facility_actions: BTreeMap<String, i32>,
    #[serde(default)]
    pub facility_upgrades: BTreeMap<String, i32>,
    #[serde(default)]
    pub facility_upgrade_officers: BTreeMap<String, i32>,
    #[serde(default)]
    pub starters: BTreeMap<String, i32>,
    #[serde(default)]
    pub maps: BTreeMap<String, i32>,
    #[serde(default)]
    pub opening_groups: OpeningGroupNativeIds,
    #[serde(default)]
    pub unit_round_pools: BTreeMap<String, i32>,
    #[serde(default)]
    pub unit_cards: BTreeMap<String, i32>,
    #[serde(default)]
    pub buffs: BTreeMap<String, u32>,
    #[serde(default)]
    pub legacy: LegacyCompatIds,
}

/// Optional `compat/aliases.yaml` mapping historical entity slugs to current slugs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AliasesCatalog {
    #[serde(default)]
    pub units: BTreeMap<String, String>,
    #[serde(default)]
    pub technologies: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub variants: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub equipments: BTreeMap<String, String>,
    #[serde(default)]
    pub perks: BTreeMap<String, String>,
    /// Legacy flat specialist slugs mapped to canonical perk slugs or
    /// `<unit>.<variant>` references for historical document migration.
    #[serde(default)]
    pub legacy_specialists: BTreeMap<String, String>,
    #[serde(default)]
    pub tactics: BTreeMap<String, String>,
    #[serde(default)]
    pub structures: BTreeMap<String, String>,
    #[serde(default)]
    pub contraptions: BTreeMap<String, String>,
    #[serde(default)]
    pub facility_upgrades: BTreeMap<String, String>,
    #[serde(default)]
    pub facility_actions: BTreeMap<String, String>,
    #[serde(default)]
    pub starters: BTreeMap<String, String>,
}

impl AliasesCatalog {
    #[must_use]
    pub fn unit<'a>(&'a self, name: &'a str) -> &'a str {
        self.units.get(name).map_or(name, String::as_str)
    }

    #[must_use]
    pub fn technology<'a>(&'a self, unit: &str, tech: &'a str) -> &'a str {
        self.technologies
            .get(unit)
            .and_then(|map| map.get(tech))
            .map_or(tech, String::as_str)
    }

    #[must_use]
    pub fn variant<'a>(&'a self, unit: &str, variant: &'a str) -> &'a str {
        self.variants
            .get(unit)
            .and_then(|map| map.get(variant))
            .map_or(variant, String::as_str)
    }

    #[must_use]
    pub fn equipment<'a>(&'a self, name: &'a str) -> &'a str {
        self.equipments.get(name).map_or(name, String::as_str)
    }

    #[must_use]
    pub fn perk<'a>(&'a self, name: &'a str) -> &'a str {
        self.perks.get(name).map_or(name, String::as_str)
    }

    #[must_use]
    pub fn legacy_specialist<'a>(&'a self, name: &'a str) -> &'a str {
        self.perks
            .get(name)
            .or_else(|| self.legacy_specialists.get(name))
            .map_or(name, String::as_str)
    }

    /// Resolves a historical officer/specialist alias to its current perk slug
    /// or `<unit>.<variant>` reference.
    #[must_use]
    pub fn officer<'a>(&'a self, name: &'a str) -> &'a str {
        self.legacy_specialist(name)
    }

    #[must_use]
    pub fn power<'a>(&'a self, name: &'a str) -> &'a str {
        self.tactics.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::power`] used by document migration code.
    #[must_use]
    pub fn commander_skill<'a>(&'a self, name: &'a str) -> &'a str {
        self.power(name)
    }

    #[must_use]
    pub fn structure<'a>(&'a self, name: &'a str) -> &'a str {
        self.structures.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::structure`] used by document migration code.
    #[must_use]
    pub fn construction<'a>(&'a self, name: &'a str) -> &'a str {
        self.structure(name)
    }

    #[must_use]
    pub fn contraption<'a>(&'a self, name: &'a str) -> &'a str {
        self.contraptions.get(name).map_or(name, String::as_str)
    }

    #[must_use]
    pub fn facility_upgrade<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_upgrades
            .get(name)
            .map_or(name, String::as_str)
    }

    /// Alias for [`Self::facility_upgrade`] used by document migration code.
    #[must_use]
    pub fn blueprint<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_upgrade(name)
    }

    #[must_use]
    pub fn facility_action<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_actions.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::facility_action`] used by document migration code.
    #[must_use]
    pub fn energy_tower_skill<'a>(&'a self, name: &'a str) -> &'a str {
        self.facility_action(name)
    }

    #[must_use]
    pub fn starter<'a>(&'a self, name: &'a str) -> &'a str {
        self.starters.get(name).map_or(name, String::as_str)
    }

    /// Alias for [`Self::starter`] used by document migration code.
    #[must_use]
    pub fn advance_team<'a>(&'a self, name: &'a str) -> &'a str {
        self.starter(name)
    }
}

// ============================================================================
// Derived Semantic Bindings & Deterministic ID Resolution
// ============================================================================

/// Semantic rule bindings derived directly from `ModPack` v2 inline properties.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SemanticBindings {
    pub chain_blueprints: Vec<(i32, i32)>,
    pub mobility_equipments: Vec<i32>,
    pub mobility_techs: Vec<(i32, String)>,
    pub mobility_variants: Vec<(i32, String)>,
    pub redeploy_skills: Vec<i32>,
    pub recovery_skills: Vec<i32>,
    pub training_skills: Vec<i32>,
    pub fight_visible_energy_tower_skills: Vec<i32>,
    pub standing_shield_skills: Vec<i32>,
    pub standing_oil_skills: Vec<i32>,
    pub default_research_limit: usize,
}

/// Complete resolved numeric IDs for every static entity and map namespace of
/// a compiled pack (independent of game modes).
///
/// Uses explicit IDs from `compat/native_ids.yaml` when provided, or synthesizes
/// deterministic, collision-free positive integer IDs in sorted slug order when
/// omitted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedIds {
    pub units: BTreeMap<String, u32>,
    pub units_by_id: BTreeMap<u32, String>,
    pub towers: BTreeMap<String, u32>,
    pub fortifications: BTreeMap<String, i32>,
    pub contraptions: BTreeMap<String, i32>,
    pub buffs: BTreeMap<String, u32>,
    pub buffs_by_id: BTreeMap<u32, String>,
    pub technologies: BTreeMap<(String, String), i32>,
    pub technologies_by_id: BTreeMap<i32, (String, String)>,
    pub variants: BTreeMap<(String, String), i32>,
    pub variants_by_id: BTreeMap<i32, (String, String)>,
    /// Deterministic positive mutual-exclusion group IDs keyed by owning unit
    /// slug for every unit declaring at least one variant.
    pub variant_groups: BTreeMap<String, i32>,
    pub skill_production_sources: BTreeMap<(String, String), i32>,
    pub equipments: BTreeMap<String, i32>,
    pub perks: BTreeMap<String, i32>,
    pub perks_by_id: BTreeMap<i32, String>,
    pub facility_upgrade_officers: BTreeMap<String, i32>,
    pub tactics: BTreeMap<String, i32>,
    pub facility_actions: BTreeMap<String, i32>,
    pub facility_upgrades: BTreeMap<String, i32>,
    /// Physical map IDs synthesized deterministically from `rules.maps`
    /// independently of game modes.
    pub maps: BTreeMap<String, i32>,
    pub maps_by_id: BTreeMap<i32, String>,
    pub legacy: LegacyCompatIds,
    shared_card_used: BTreeSet<i32>,
    shared_card_next: i32,
}

/// Mode-scoped resolved numeric IDs (`starters`, `scenarios`, opening groups,
/// unit round pools, and unit cards) built on top of a static [`ResolvedIds`]
/// while keeping the shared card/officer/starter ID space collision-free.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModeResolvedIds {
    pub starters: BTreeMap<String, i32>,
    pub scenarios: BTreeMap<String, i32>,
    pub scenarios_by_id: BTreeMap<i32, String>,
    pub structure_groups: BTreeMap<String, i32>,
    pub unit_round_pools: BTreeMap<String, i32>,
    pub unit_cards: BTreeMap<String, i32>,
}

impl ModeResolvedIds {
    /// Resolves mode-scoped IDs for one explicit `mode`, preserving the shared
    /// card/officer/starter/unit-card ID space established by `static_ids`.
    ///
    /// # Errors
    ///
    /// Returns an error on duplicate IDs within a shared or mode namespace.
    pub fn resolve(
        static_ids: &ResolvedIds,
        mode: &ModeRulesSpec,
        native: Option<&NativeIds>,
    ) -> Result<Self, String> {
        let mut shared_used = static_ids.shared_card_used.clone();
        let mut shared_next = static_ids.shared_card_next.max(1);
        let mut out = Self {
            starters: resolve_i32_shared(
                "starters",
                mode.opening.starters.keys(),
                native.map(|n| &n.starters),
                &mut shared_used,
                &mut shared_next,
            )?,
            scenarios: resolve_i32_namespace(
                "maps",
                mode.opening.scenarios.keys(),
                native.map(|n| &n.maps),
                1,
            )?,
            structure_groups: resolve_i32_namespace(
                "opening_groups.structure_groups",
                mode.opening.opening_structures.keys(),
                native.map(|n| &n.opening_groups.structure_groups),
                1,
            )?,
            unit_round_pools: resolve_i32_namespace(
                "unit_round_pools",
                mode.reinforcements.pools.keys(),
                native.map(|n| &n.unit_round_pools),
                1,
            )?,
            ..Self::default()
        };
        for (slug, &id) in &out.scenarios {
            out.scenarios_by_id.insert(id, slug.clone());
        }
        let unit_card_slugs: BTreeSet<&String> = mode
            .reinforcements
            .unit_cards
            .iter()
            .map(|c| &c.slug)
            .collect();
        out.unit_cards = resolve_i32_shared(
            "unit_cards",
            unit_card_slugs.into_iter(),
            native.map(|n| &n.unit_cards),
            &mut shared_used,
            &mut shared_next,
        )?;
        Ok(out)
    }

    /// Resolves mode-scoped IDs for the sole mode in `rules`, returning
    /// `Ok(None)` when `rules` defines no modes and failing closed when
    /// multiple modes are configured.
    ///
    /// # Errors
    ///
    /// Returns an error if multiple modes are configured or ID resolution fails.
    pub fn resolve_single(
        static_ids: &ResolvedIds,
        rules: &PackRules,
        native: Option<&NativeIds>,
    ) -> Result<Option<Self>, String> {
        let Some((_, mode)) = rules.single_mode()? else {
            return Ok(None);
        };
        Self::resolve(static_ids, mode, native).map(Some)
    }
}

impl ResolvedIds {
    /// Resolves all entity IDs for `rules`, honoring `native_ids` when present
    /// and synthesizing collision-free deterministic IDs otherwise.
    ///
    /// # Errors
    ///
    /// Returns an error on duplicate IDs within a shared namespace or invalid
    /// numeric ranges.
    #[allow(clippy::too_many_lines)]
    pub fn resolve(rules: &PackRules, native: Option<&NativeIds>) -> Result<Self, String> {
        let mut out = Self {
            legacy: native.map(|n| n.legacy.clone()).unwrap_or_default(),
            ..Self::default()
        };

        // Independent dense namespaces
        out.units = resolve_u32_namespace("units", rules.units.keys(), native.map(|n| &n.units))?;
        for (slug, &id) in &out.units {
            out.units_by_id.insert(id, slug.clone());
        }

        let tower_slugs: Vec<&String> = rules
            .structures
            .iter()
            .filter_map(|(k, v)| matches!(v, StructureSpec::Tower { .. }).then_some(k))
            .collect();
        out.towers = resolve_u32_namespace(
            "structures.towers",
            tower_slugs.into_iter(),
            native.map(|n| &n.structures.towers),
        )?;

        let fort_slugs: Vec<&String> = rules
            .structures
            .iter()
            .filter_map(|(k, v)| matches!(v, StructureSpec::Fortification { .. }).then_some(k))
            .collect();
        out.fortifications = resolve_i32_namespace(
            "structures.fortifications",
            fort_slugs.into_iter(),
            native.map(|n| &n.structures.fortifications),
            1,
        )?;

        out.contraptions = resolve_i32_namespace(
            "contraptions",
            rules.contraptions.keys(),
            native.map(|n| &n.contraptions),
            1,
        )?;

        let all_buff_slugs = rules.collect_all_buff_slugs();
        out.buffs =
            resolve_u32_namespace("buffs", all_buff_slugs.iter(), native.map(|n| &n.buffs))?;
        for (slug, &id) in &out.buffs {
            out.buffs_by_id.insert(id, slug.clone());
        }

        // Technologies (globally unique across all units)
        {
            let mut used = BTreeSet::new();
            let mut next_id: i32 = 1;
            for (unit_slug, unit) in &rules.units {
                let native_unit_techs = native.and_then(|n| n.technologies.get(unit_slug));
                for tech_slug in unit.technologies.keys() {
                    let id = if let Some(&pinned) = native_unit_techs.and_then(|m| m.get(tech_slug))
                    {
                        pinned
                    } else {
                        while used.contains(&next_id) {
                            next_id += 1;
                        }
                        let assigned = next_id;
                        next_id += 1;
                        assigned
                    };
                    if !used.insert(id) {
                        return Err(format!(
                            "duplicate technology id {id} on {unit_slug}.{tech_slug}"
                        ));
                    }
                    out.technologies
                        .insert((unit_slug.clone(), tech_slug.clone()), id);
                    out.technologies_by_id
                        .insert(id, (unit_slug.clone(), tech_slug.clone()));
                }
            }
        }

        let facility_actions = rules.facility_actions();
        let facility_upgrades = rules.facility_upgrades();
        let action_slugs: Vec<String> = facility_actions.keys().map(|s| (*s).to_owned()).collect();
        let upgrade_slugs: Vec<String> =
            facility_upgrades.keys().map(|s| (*s).to_owned()).collect();
        out.facility_actions = resolve_i32_namespace(
            "facility_actions",
            action_slugs.iter(),
            native.map(|n| &n.facility_actions),
            1,
        )?;
        out.facility_upgrades = resolve_i32_namespace(
            "facility_upgrades",
            upgrade_slugs.iter(),
            native.map(|n| &n.facility_upgrades),
            1,
        )?;

        // Shared card/officer/opening ID space: keep synthesized IDs mutually
        // disjoint across perks, variants, facility_upgrade_officers,
        // starters, equipments, tactics, and unit_cards so Economy.cards,
        // Economy.officers, Economy.advance_teams, and ReinforcementConfig.cards
        // never collide.
        let mut shared_used = BTreeSet::new();
        let mut shared_next: i32 = 1;

        out.perks = resolve_i32_shared(
            "perks",
            rules.perks.keys(),
            native.map(|n| &n.perks),
            &mut shared_used,
            &mut shared_next,
        )?;
        for (slug, &id) in &out.perks {
            out.perks_by_id.insert(id, slug.clone());
        }
        // Track production source IDs across actual producing technologies,
        // producing variants, producing equipments, and `gate_production` skill
        // slots so distinct production sources never collide in MCFR snapshots
        // or conversion caches.
        let mut used_prod_sources: BTreeSet<i32> = BTreeSet::new();
        for (unit_slug, unit) in &rules.units {
            for (tech_slug, tech) in &unit.technologies {
                if tech
                    .effects
                    .iter()
                    .any(|e| matches!(e, Effect::Production(_)))
                    && let Some(&tid) = out
                        .technologies
                        .get(&(unit_slug.clone(), tech_slug.clone()))
                {
                    used_prod_sources.insert(tid);
                }
            }
        }
        out.variants = resolve_variants_shared(
            rules,
            native.map(|n| &n.variants),
            &mut shared_used,
            &mut shared_next,
            &mut used_prod_sources,
        )?;
        for ((unit_slug, variant_slug), &id) in &out.variants {
            out.variants_by_id
                .insert(id, (unit_slug.clone(), variant_slug.clone()));
        }
        out.variant_groups =
            resolve_variant_groups(rules, native.map(|n| &n.opening_groups.variant_groups))?;
        let chain_upgrade_slugs: Vec<String> = facility_upgrades
            .iter()
            .filter(|(_, (_, v))| v.grants_chain_officer())
            .map(|(k, _)| (*k).to_owned())
            .collect();
        out.facility_upgrade_officers = resolve_i32_shared(
            "facility_upgrade_officers",
            chain_upgrade_slugs.iter(),
            native.map(|n| &n.facility_upgrade_officers),
            &mut shared_used,
            &mut shared_next,
        )?;
        out.equipments = resolve_equipments_with_production_sources(
            rules,
            native.map(|n| &n.equipments),
            &mut shared_used,
            &mut shared_next,
            &mut used_prod_sources,
        )?;
        out.tactics = resolve_i32_shared(
            "tactics",
            rules.tactics.keys(),
            native.map(|n| &n.tactics),
            &mut shared_used,
            &mut shared_next,
        )?;

        // Skill-gated production line source IDs (e.g. GateProduction slots).
        // Honors explicit `native_ids.skill_production_sources`, reusing the
        // unlocking technology ID when free of production-source conflicts,
        // and otherwise synthesizes a deterministic conflict-free ID.
        {
            let mut next_synth = out
                .technologies_by_id
                .keys()
                .chain(used_prod_sources.iter())
                .chain(shared_used.iter())
                .copied()
                .max()
                .unwrap_or(0)
                .saturating_add(1)
                .max(1);
            for (unit_slug, unit) in &rules.units {
                let native_slots = native.and_then(|n| n.skill_production_sources.get(unit_slug));
                for (slot_id, slot) in &unit.skill_slots {
                    let is_gate_prod = slot.skill.as_ref().is_some_and(|s| {
                        matches!(
                            s.delivery,
                            crate::skills::SkillDelivery::GateProduction { .. }
                        )
                    });
                    if !is_gate_prod {
                        continue;
                    }
                    let id = if let Some(&pinned) = native_slots.and_then(|m| m.get(slot_id)) {
                        if !used_prod_sources.insert(pinned) {
                            return Err(format!(
                                "production source_id conflict: unit {unit_slug:?} slot {slot_id:?} pinned id {pinned} collides with another production source"
                            ));
                        }
                        pinned
                    } else if let crate::skills::SlotUnlock::Tech { tech } = &slot.unlock
                        && let Some(&tid) = out.technologies.get(&(unit_slug.clone(), tech.clone()))
                        && used_prod_sources.insert(tid)
                    {
                        tid
                    } else if let crate::skills::SlotUnlock::Variant { variant } = &slot.unlock
                        && let Some(&vid) = out.variants.get(&(unit_slug.clone(), variant.clone()))
                        && used_prod_sources.insert(vid)
                    {
                        vid
                    } else {
                        while used_prod_sources.contains(&next_synth)
                            || out.technologies_by_id.contains_key(&next_synth)
                            || shared_used.contains(&next_synth)
                        {
                            next_synth = next_synth.saturating_add(1);
                        }
                        let assigned = next_synth;
                        next_synth = next_synth.saturating_add(1);
                        used_prod_sources.insert(assigned);
                        assigned
                    };
                    out.skill_production_sources
                        .insert((unit_slug.clone(), slot_id.clone()), id);
                }
            }
        }

        out.maps = resolve_i32_namespace("maps", rules.maps.keys(), None, 1)?;
        for (slug, &id) in &out.maps {
            out.maps_by_id.insert(id, slug.clone());
        }
        out.shared_card_used = shared_used;
        out.shared_card_next = shared_next;

        Ok(out)
    }

    /// Resolves a buff slug to its numeric runtime buff ID.
    #[must_use]
    pub fn buff_id(&self, slug: &str) -> Option<u32> {
        self.buffs.get(slug).copied()
    }

    /// Resolves a numeric runtime buff ID to its canonical buff slug.
    #[must_use]
    pub fn buff_slug(&self, id: u32) -> Option<&str> {
        self.buffs_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a `(unit_slug, tech_slug)` pair to its numeric technology ID.
    #[must_use]
    pub fn technology_id(&self, unit_slug: &str, tech_slug: &str) -> Option<i32> {
        self.technologies
            .get(&(unit_slug.to_owned(), tech_slug.to_owned()))
            .copied()
    }

    /// Resolves a perk slug to its numeric ID.
    #[must_use]
    pub fn perk_id(&self, perk_slug: &str) -> Option<i32> {
        self.perks.get(perk_slug).copied()
    }

    /// Resolves a numeric perk ID to its canonical perk slug.
    #[must_use]
    pub fn perk_slug(&self, id: i32) -> Option<&str> {
        self.perks_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a `(unit_slug, variant_slug)` pair to its numeric variant ID.
    #[must_use]
    pub fn variant_id(&self, unit_slug: &str, variant_slug: &str) -> Option<i32> {
        self.variants
            .get(&(unit_slug.to_owned(), variant_slug.to_owned()))
            .copied()
    }

    /// Resolves a numeric variant ID to its `(unit_slug, variant_slug)` pair.
    #[must_use]
    pub fn variant_slug(&self, id: i32) -> Option<(&str, &str)> {
        self.variants_by_id
            .get(&id)
            .map(|(u, v)| (u.as_str(), v.as_str()))
    }

    /// Resolves a canonical `<unit>.<variant>` reference to its numeric ID.
    #[must_use]
    pub fn variant_ref_id(&self, variant_ref: &str) -> Option<i32> {
        let (unit, variant) = parse_variant_ref(variant_ref)?;
        self.variant_id(unit, variant)
    }

    /// Resolves either a `<perk>` slug or a `<unit>.<variant>` reference to its
    /// numeric ID.
    #[must_use]
    pub fn perk_or_variant_id(&self, reference: &str) -> Option<i32> {
        if let Some((unit, variant)) = parse_variant_ref(reference) {
            self.variant_id(unit, variant)
        } else {
            self.perk_id(reference)
        }
    }

    /// Resolves a numeric perk or variant ID to its canonical `<perk>` or
    /// `<unit>.<variant>` reference string.
    #[must_use]
    pub fn perk_or_variant_ref(&self, id: i32) -> Option<String> {
        if let Some(slug) = self.perk_slug(id) {
            return Some(slug.to_owned());
        }
        let (unit, variant) = self.variant_slug(id)?;
        Some(format_variant_ref(unit, variant))
    }

    /// Resolves a `(unit_slug, slot_id)` pair to its production-line source ID
    /// for `gate_production` skill slots.
    #[must_use]
    pub fn skill_production_source_id(&self, unit_slug: &str, slot_id: &str) -> Option<i32> {
        self.skill_production_sources
            .get(&(unit_slug.to_owned(), slot_id.to_owned()))
            .copied()
    }

    /// Resolves a unit slug to its `u32` unit type ID.
    #[must_use]
    pub fn unit_id(&self, unit_slug: &str) -> Option<u32> {
        self.units.get(unit_slug).copied()
    }

    /// Resolves an owning unit slug to its positive variant mutual-exclusion
    /// group ID (present for every unit declaring at least one variant).
    #[must_use]
    pub fn variant_group_id(&self, unit_slug: &str) -> Option<i32> {
        self.variant_groups.get(unit_slug).copied()
    }
}

/// Resolves unit-keyed variant mutual-exclusion group IDs for every unit
/// declaring at least one variant.
///
/// Pinned positive IDs from `compat/native_ids.yaml` (`opening_groups.variant_groups`)
/// are honored verbatim, preserving non-contiguous historical numbering holes.
/// Unpinned variant-owning units receive deterministic collision-free positive
/// IDs starting after the highest pinned ID in sorted unit slug order.
fn resolve_variant_groups(
    rules: &PackRules,
    native: Option<&BTreeMap<String, i32>>,
) -> Result<BTreeMap<String, i32>, String> {
    let variant_units: BTreeSet<&String> = rules
        .units
        .iter()
        .filter_map(|(slug, unit)| (!unit.variants.is_empty()).then_some(slug))
        .collect();
    let mut out = BTreeMap::new();
    let mut used = BTreeSet::new();
    if let Some(map) = native {
        for slug in &variant_units {
            if let Some(&id) = map.get(*slug) {
                if id <= 0 {
                    return Err(format!(
                        "invalid non-positive id {id} for {slug:?} in native_ids.opening_groups.variant_groups"
                    ));
                }
                if !used.insert(id) {
                    return Err(format!(
                        "duplicate id {id} in native_ids.opening_groups.variant_groups"
                    ));
                }
                out.insert((*slug).clone(), id);
            }
        }
    }
    let mut next_id: Option<i32> = None;
    for slug in variant_units {
        if out.contains_key(slug) {
            continue;
        }
        let mut candidate = match next_id {
            Some(id) => id,
            None => used
                .iter()
                .next_back()
                .copied()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| "variant_groups id space overflowed i32::MAX".to_owned())?,
        };
        while used.contains(&candidate) {
            candidate = candidate
                .checked_add(1)
                .ok_or_else(|| "variant_groups id space overflowed i32::MAX".to_owned())?;
        }
        used.insert(candidate);
        out.insert(slug.clone(), candidate);
        next_id = candidate.checked_add(1);
    }
    Ok(out)
}

fn resolve_u32_namespace<'a>(
    namespace: &str,
    slugs: impl Iterator<Item = &'a String>,
    native: Option<&BTreeMap<String, u32>>,
) -> Result<BTreeMap<String, u32>, String> {
    let sorted: BTreeSet<&String> = slugs.collect();
    let mut out = BTreeMap::new();
    let mut used = BTreeSet::new();
    let mut next_id: u32 = 1;
    // First register all pinned IDs so synthesized fallbacks skip them.
    if let Some(map) = native {
        for slug in &sorted {
            if let Some(&id) = map.get(*slug) {
                if !used.insert(id) {
                    return Err(format!("duplicate id {id} in native_ids.{namespace}"));
                }
                out.insert((*slug).clone(), id);
            }
        }
    }
    for slug in sorted {
        if out.contains_key(slug) {
            continue;
        }
        while used.contains(&next_id) {
            next_id += 1;
        }
        used.insert(next_id);
        out.insert(slug.clone(), next_id);
        next_id += 1;
    }
    Ok(out)
}

fn resolve_i32_namespace<'a>(
    namespace: &str,
    slugs: impl Iterator<Item = &'a String>,
    native: Option<&BTreeMap<String, i32>>,
    start: i32,
) -> Result<BTreeMap<String, i32>, String> {
    let mut used = BTreeSet::new();
    let mut next_id = start;
    resolve_i32_shared(namespace, slugs, native, &mut used, &mut next_id)
}

fn resolve_i32_shared<'a>(
    namespace: &str,
    slugs: impl Iterator<Item = &'a String>,
    native: Option<&BTreeMap<String, i32>>,
    used: &mut BTreeSet<i32>,
    next_id: &mut i32,
) -> Result<BTreeMap<String, i32>, String> {
    let sorted: BTreeSet<&String> = slugs.collect();
    let mut out = BTreeMap::new();
    if let Some(map) = native {
        for slug in &sorted {
            if let Some(&id) = map.get(*slug) {
                if id <= 0 {
                    return Err(format!(
                        "invalid non-positive id {id} for {slug:?} in native_ids.{namespace}"
                    ));
                }
                if !used.insert(id) {
                    return Err(format!("duplicate id {id} in native_ids.{namespace}"));
                }
                out.insert((*slug).clone(), id);
            }
        }
    }
    for slug in sorted {
        if out.contains_key(slug) {
            continue;
        }
        while used.contains(next_id) {
            *next_id += 1;
        }
        used.insert(*next_id);
        out.insert(slug.clone(), *next_id);
        *next_id += 1;
    }
    Ok(out)
}

fn resolve_variants_shared(
    rules: &PackRules,
    native: Option<&BTreeMap<String, BTreeMap<String, i32>>>,
    shared_used: &mut BTreeSet<i32>,
    shared_next: &mut i32,
    used_prod_sources: &mut BTreeSet<i32>,
) -> Result<BTreeMap<(String, String), i32>, String> {
    let mut out = BTreeMap::new();
    // First register all pinned IDs so synthesized fallbacks skip them.
    if let Some(native_units) = native {
        for (unit_slug, unit) in &rules.units {
            let Some(native_variants) = native_units.get(unit_slug) else {
                continue;
            };
            for (variant_slug, variant) in &unit.variants {
                if let Some(&id) = native_variants.get(variant_slug) {
                    if id <= 0 {
                        return Err(format!(
                            "invalid non-positive id {id} for {unit_slug}.{variant_slug} in native_ids.variants"
                        ));
                    }
                    if !shared_used.insert(id) {
                        return Err(format!(
                            "duplicate id {id} on variant {unit_slug}.{variant_slug} in native_ids.variants"
                        ));
                    }
                    let has_prod = variant
                        .effects
                        .iter()
                        .any(|e| matches!(e, Effect::Production(_)));
                    if has_prod && !used_prod_sources.insert(id) {
                        return Err(format!(
                            "production source_id conflict: variant {unit_slug}.{variant_slug} pinned id {id} collides with another production source"
                        ));
                    }
                    out.insert((unit_slug.clone(), variant_slug.clone()), id);
                }
            }
        }
    }
    for (unit_slug, unit) in &rules.units {
        for (variant_slug, variant) in &unit.variants {
            let key = (unit_slug.clone(), variant_slug.clone());
            if out.contains_key(&key) {
                continue;
            }
            let has_prod = variant
                .effects
                .iter()
                .any(|e| matches!(e, Effect::Production(_)));
            let id = if has_prod {
                let mut candidate = *shared_next;
                while shared_used.contains(&candidate) || used_prod_sources.contains(&candidate) {
                    candidate = candidate.saturating_add(1);
                }
                if candidate == *shared_next {
                    *shared_next = candidate.saturating_add(1);
                }
                shared_used.insert(candidate);
                used_prod_sources.insert(candidate);
                candidate
            } else {
                while shared_used.contains(shared_next) {
                    *shared_next = shared_next.saturating_add(1);
                }
                let assigned = *shared_next;
                shared_used.insert(assigned);
                *shared_next = assigned.saturating_add(1);
                assigned
            };
            out.insert(key, id);
        }
    }
    Ok(out)
}

fn resolve_equipments_with_production_sources(
    rules: &PackRules,
    native: Option<&BTreeMap<String, i32>>,
    shared_used: &mut BTreeSet<i32>,
    shared_next: &mut i32,
    used_prod_sources: &mut BTreeSet<i32>,
) -> Result<BTreeMap<String, i32>, String> {
    let sorted: BTreeSet<&String> = rules.equipments.keys().collect();
    let mut out = BTreeMap::new();
    if let Some(map) = native {
        for slug in &sorted {
            if let Some(&id) = map.get(*slug) {
                if !shared_used.insert(id) {
                    return Err(format!("duplicate id {id} in native_ids.equipments"));
                }
                let has_prod = rules.equipments[*slug]
                    .effects
                    .iter()
                    .any(|e| matches!(e, Effect::Production(_)));
                if has_prod && !used_prod_sources.insert(id) {
                    return Err(format!(
                        "production source_id conflict: equipment {slug:?} pinned id {id} collides with another production source"
                    ));
                }
                out.insert((*slug).clone(), id);
            }
        }
    }
    for slug in sorted {
        if out.contains_key(slug) {
            continue;
        }
        let has_prod = rules.equipments[slug]
            .effects
            .iter()
            .any(|e| matches!(e, Effect::Production(_)));
        let id = if has_prod {
            let mut candidate = *shared_next;
            while shared_used.contains(&candidate) || used_prod_sources.contains(&candidate) {
                candidate = candidate.saturating_add(1);
            }
            if candidate == *shared_next {
                *shared_next = candidate.saturating_add(1);
            }
            shared_used.insert(candidate);
            used_prod_sources.insert(candidate);
            candidate
        } else {
            while shared_used.contains(shared_next) {
                *shared_next = shared_next.saturating_add(1);
            }
            let assigned = *shared_next;
            shared_used.insert(assigned);
            *shared_next = assigned.saturating_add(1);
            assigned
        };
        out.insert(slug.clone(), id);
    }
    Ok(out)
}

/// Derives all [`SemanticBindings`] directly from `ModPack` v2 inline properties.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn derive_semantic_bindings(rules: &PackRules, ids: &ResolvedIds) -> SemanticBindings {
    let mut chain_blueprints: Vec<(i32, i32)> = rules
        .facility_upgrades()
        .into_iter()
        .filter_map(|(slug, (_, upg))| {
            if !upg.grants_chain_officer() {
                return None;
            }
            let upg_id = *ids.facility_upgrades.get(slug)?;
            let off_id = *ids.facility_upgrade_officers.get(slug)?;
            Some((upg_id, off_id))
        })
        .collect();
    chain_blueprints.sort_by_key(|(bp, _)| *bp);

    let mut mobility_equipments: Vec<i32> = rules
        .equipments
        .iter()
        .filter_map(|(slug, eq)| {
            let has_mobility = eq.effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::DeploymentTrait {
                        trait_kind: DeploymentTraitKind::FreeRedeploy
                    }
                )
            });
            has_mobility
                .then(|| ids.equipments.get(slug).copied())
                .flatten()
        })
        .collect();
    mobility_equipments.sort_unstable();

    let mut mobility_techs: Vec<(i32, String)> = Vec::new();
    let mut mobility_variants: Vec<(i32, String)> = Vec::new();
    for (unit_slug, unit) in &rules.units {
        for (tech_slug, tech) in &unit.technologies {
            let has_mobility = tech.effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::DeploymentTrait {
                        trait_kind: DeploymentTraitKind::FreeRedeploy
                    }
                )
            });
            if has_mobility && let Some(tid) = ids.technology_id(unit_slug, tech_slug) {
                mobility_techs.push((tid, unit_slug.clone()));
            }
        }
        for (variant_slug, variant) in &unit.variants {
            let has_mobility = variant.effects.iter().any(|e| {
                matches!(
                    e,
                    Effect::DeploymentTrait {
                        trait_kind: DeploymentTraitKind::FreeRedeploy
                    }
                )
            });
            if has_mobility && let Some(vid) = ids.variant_id(unit_slug, variant_slug) {
                mobility_variants.push((vid, unit_slug.clone()));
            }
        }
    }
    mobility_techs.sort();
    mobility_variants.sort();

    let mut redeploy_skills = Vec::new();
    let mut recovery_skills = ids.legacy.recovery_powers_extra.clone();
    let mut training_skills = Vec::new();
    let mut standing_shield_skills = Vec::new();
    let mut standing_oil_skills = Vec::new();
    for (slug, power) in &rules.tactics {
        let Some(&pid) = ids.tactics.get(slug) else {
            continue;
        };
        match power.effect {
            TacticEffectSpec::DeploymentAction { action } => match action {
                DeploymentActionKind::Redeploy => redeploy_skills.push(pid),
                DeploymentActionKind::Recovery => recovery_skills.push(pid),
                DeploymentActionKind::Training => training_skills.push(pid),
            },
            TacticEffectSpec::Shield { .. } => standing_shield_skills.push(pid),
            TacticEffectSpec::Terrain { .. } if power.is_recoverable_standing_oil() => {
                standing_oil_skills.push(pid);
            }
            _ => {}
        }
    }
    redeploy_skills.sort_unstable();
    recovery_skills.sort_unstable();
    recovery_skills.dedup();
    training_skills.sort_unstable();
    standing_shield_skills.sort_unstable();
    standing_shield_skills.dedup();
    standing_oil_skills.sort_unstable();
    standing_oil_skills.dedup();

    let mut fight_visible_energy_tower_skills = Vec::new();
    for (slug, (_, action)) in rules.facility_actions() {
        let Some(&aid) = ids.facility_actions.get(slug) else {
            continue;
        };
        if action.is_fight_visible() {
            fight_visible_energy_tower_skills.push(aid);
        }
    }
    fight_visible_energy_tower_skills.sort_unstable();

    SemanticBindings {
        chain_blueprints,
        mobility_equipments,
        mobility_techs,
        mobility_variants,
        redeploy_skills,
        recovery_skills,
        training_skills,
        fight_visible_energy_tower_skills,
        standing_shield_skills,
        standing_oil_skills,
        default_research_limit: rules.world.default_research_limit,
    }
}
