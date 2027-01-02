//! Static ordinary reinforcement card catalog for standard match modes.
//!
//! Separates four layers cleanly:
//! 1. **All static pack entities** (`CompiledRules`: perks, unit variants,
//!    equipments, tactics, technologies, structures, unit cards).
//! 2. **Mode ordinary card candidate universe** ([`OrdinaryCatalog`]):
//!    auto-discovered from static entities (`Perk` with `supply`, `Variant`
//!    with `supply`, `Equipment` with `card`, `Tactic` with `card`), shaped at
//!    mode construction time through [`OrdinaryCatalogBuilder`] (`exclude`,
//!    `override_supply`, `override_repeatable`), then frozen read-only.
//! 3. **Seed-initialized pool members** (`reinforcement::initial_members`):
//!    all ungrouped ordinary cards plus one member selected per active
//!    [`VariantGroup`] in ascending native group ID / card ID order.
//! 4. **Per-round active pool members** (`Dealer` / `PoolDelta`): mutated only
//!    during ordinary round refreshes and non-repeatable picks.
//!
//! Historical offer decoding never queries active pool membership; it relies on
//! static entity tables in `CompiledRules` and passive `ModeReferenceTable`.

use std::collections::{BTreeMap, BTreeSet};

use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{PackRules, ResolvedIds, format_variant_ref};

/// Category of an ordinary reinforcement card discovered from static pack rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OrdinaryCardCategory {
    Perk,
    Variant,
    Equipment,
    Tactic,
}

impl OrdinaryCardCategory {
    /// Category default for whether picking the card leaves it in the ordinary
    /// reinforcement pool (R3 pool repeatability, orthogonal to holder stacking).
    #[must_use]
    pub const fn default_repeatable(self) -> bool {
        match self {
            Self::Perk | Self::Equipment | Self::Tactic => true,
            Self::Variant => false,
        }
    }

    /// Stable lowercase category label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Perk => "perk",
            Self::Variant => "variant",
            Self::Equipment => "equipment",
            Self::Tactic => "tactic",
        }
    }
}

/// Derives an ordinary reinforcement card's tier (`1..=4`) from its effective
/// supply cost.
///
/// Tier lower bounds:
/// - `0..50` -> Level `1`
/// - `50..100` -> Level `2`
/// - `100..200` -> Level `3` (including `100` and `150`)
/// - `>= 200` -> Level `4` (including `200`, `250`, `300`, `350`, `400`, ...)
///
/// Never apply this helper to `unit_cards.level`, which denotes unit combat
/// level.
///
/// # Errors
///
/// Fails closed if `supply < 0`.
pub fn derive_ordinary_level(supply: i32) -> Result<i32, String> {
    if supply < 0 {
        return Err(format!(
            "ordinary reinforcement card supply must be non-negative (got {supply})"
        ));
    }
    Ok(match supply {
        0..50 => 1,
        50..100 => 2,
        100..200 => 3,
        _ => 4,
    })
}

/// One ordinary reinforcement card entry in [`OrdinaryCatalog`] (or draft in
/// [`OrdinaryCatalogBuilder`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrdinaryCardEntry {
    /// Canonical script-facing card reference (`<perk>`, `<unit>.<variant>`,
    /// `<equipment>`, or `<tactic>`).
    pub id: String,
    /// Resolved positive native numeric card ID.
    pub native_id: i32,
    pub category: OrdinaryCardCategory,
    /// Owning unit slug for [`OrdinaryCardCategory::Variant`]; `None` otherwise.
    pub owner_unit: Option<String>,
    /// Resolved owning unit numeric ID for [`OrdinaryCardCategory::Variant`]; `None` otherwise.
    pub owner_unit_id: Option<i32>,
    /// Local variant slug (without `<unit>.`) for [`OrdinaryCardCategory::Variant`]; `None` otherwise.
    pub variant_slug: Option<String>,
    /// Resolved positive variant mutual-exclusion group ID for
    /// [`OrdinaryCardCategory::Variant`]; `None` otherwise.
    pub group_id: Option<i32>,
    /// Effective supply cost governing derived level, offer display, and charge.
    pub supply: i32,
    /// Derived tier (`1..=4`) computed from `supply` via [`derive_ordinary_level`].
    pub level: i32,
    /// Whether picking the card leaves it in the active ordinary pool.
    pub repeatable: bool,
}

/// One effective unit-owned variant mutual-exclusion group in a frozen
/// [`OrdinaryCatalog`].
///
/// Groups are ordered by ascending `group_id`; members within each group are
/// ordered by ascending native card ID (never by slug lexicographic order or
/// unit ID).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariantGroup {
    pub group_id: i32,
    pub unit: String,
    pub unit_id: i32,
    /// Canonical `<unit>.<variant>` member references in ascending native card ID order.
    pub member_refs: Vec<String>,
    /// Native card IDs in ascending order (1-to-1 aligned with `member_refs`).
    pub member_ids: Vec<i32>,
}

/// Mutable construction-time builder for [`OrdinaryCatalog`].
///
/// Auto-discovers every eligible ordinary card from static pack rules, lets
/// mode initialization inspect candidates, exclude cards, or override effective
/// `supply` and `repeatable` with fail-closed validation, and freezes into a
/// shared read-only [`OrdinaryCatalog`].
#[derive(Clone, Debug)]
pub struct OrdinaryCatalogBuilder {
    drafts_by_ref: BTreeMap<String, OrdinaryCardEntry>,
    ref_by_native_id: BTreeMap<i32, String>,
    excluded: BTreeSet<String>,
    supply_overrides: BTreeMap<String, i32>,
    repeatable_overrides: BTreeMap<String, bool>,
    legacy_level_four_powers_extra: Vec<i32>,
}

impl OrdinaryCatalogBuilder {
    /// Auto-discovers the ordinary card candidate universe from compiled static
    /// rules.
    ///
    /// # Errors
    ///
    /// Fails closed on negative supply, missing or non-positive resolved IDs,
    /// opening perks carrying `supply`, or duplicate canonical/native card
    /// identities across categories.
    pub fn from_rules(rules: &CompiledRules) -> Result<Self, String> {
        // The flat match codec resolves offers by name alone, including
        // non-purchasable officers. Combat and typed cards do not use it.
        let names = &rules.names;
        let mut seen = BTreeSet::new();
        for name in names
            .officers
            .names
            .values()
            .chain(names.commander_skills.names.values())
            .chain(names.equipment.names.values())
        {
            if !seen.insert(name) {
                return Err(format!("{name} names two reinforcement cards"));
            }
        }
        Self::from_pack_rules(&rules.rules, &rules.ids)
    }

    /// Auto-discovers the ordinary card candidate universe from raw `PackRules`
    /// and resolved static `ResolvedIds`.
    ///
    /// # Errors
    ///
    /// Fails closed on negative supply, missing or non-positive resolved IDs,
    /// opening perks carrying `supply`, or duplicate canonical/native card
    /// identities across categories.
    #[allow(clippy::too_many_lines)]
    pub fn from_pack_rules(rules: &PackRules, ids: &ResolvedIds) -> Result<Self, String> {
        let mut drafts_by_ref: BTreeMap<String, OrdinaryCardEntry> = BTreeMap::new();
        let mut ref_by_native_id: BTreeMap<i32, String> = BTreeMap::new();

        let mut register = |entry: OrdinaryCardEntry| -> Result<(), String> {
            if entry.native_id <= 0 {
                return Err(format!(
                    "ordinary card {:?} has non-positive native id {}",
                    entry.id, entry.native_id
                ));
            }
            if let Some(prev) = drafts_by_ref.get(&entry.id) {
                return Err(format!(
                    "duplicate ordinary card identity {:?} across {} and {}",
                    entry.id,
                    prev.category.as_str(),
                    entry.category.as_str()
                ));
            }
            if let Some(prev_ref) = ref_by_native_id.get(&entry.native_id) {
                return Err(format!(
                    "duplicate ordinary card native id {} across {:?} and {:?}",
                    entry.native_id, prev_ref, entry.id
                ));
            }
            ref_by_native_id.insert(entry.native_id, entry.id.clone());
            drafts_by_ref.insert(entry.id.clone(), entry);
            Ok(())
        };

        for (slug, perk) in &rules.perks {
            let Some(supply) = perk.supply else {
                continue;
            };
            if perk.is_opening() {
                return Err(format!(
                    "opening perk {slug:?} cannot also declare ordinary reinforcement `supply`"
                ));
            }
            let &native_id = ids
                .perks
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for ordinary perk {slug:?}"))?;
            let level = derive_ordinary_level(supply)?;
            register(OrdinaryCardEntry {
                id: slug.clone(),
                native_id,
                category: OrdinaryCardCategory::Perk,
                owner_unit: None,
                owner_unit_id: None,
                variant_slug: None,
                group_id: None,
                supply,
                level,
                repeatable: OrdinaryCardCategory::Perk.default_repeatable(),
            })?;
        }

        for (unit_slug, variant_slug, variant) in rules.all_variants() {
            let Some(supply) = variant.supply else {
                continue;
            };
            let canonical = format_variant_ref(unit_slug, variant_slug);
            let native_id = ids
                .variant_id(unit_slug, variant_slug)
                .ok_or_else(|| format!("missing resolved id for ordinary variant {canonical:?}"))?;
            let raw_unit_id = ids
                .unit_id(unit_slug)
                .ok_or_else(|| format!("missing resolved unit id for {unit_slug:?}"))?;
            let unit_id = i32::try_from(raw_unit_id)
                .map_err(|_| format!("unit id {raw_unit_id} overflows i32"))?;
            let group_id = ids.variant_group_id(unit_slug).ok_or_else(|| {
                format!("missing resolved variant group id for unit {unit_slug:?}")
            })?;
            if group_id <= 0 {
                return Err(format!(
                    "variant group id for unit {unit_slug:?} must be positive (got {group_id})"
                ));
            }
            let level = derive_ordinary_level(supply)?;
            register(OrdinaryCardEntry {
                id: canonical,
                native_id,
                category: OrdinaryCardCategory::Variant,
                owner_unit: Some(unit_slug.to_owned()),
                owner_unit_id: Some(unit_id),
                variant_slug: Some(variant_slug.to_owned()),
                group_id: Some(group_id),
                supply,
                level,
                repeatable: OrdinaryCardCategory::Variant.default_repeatable(),
            })?;
        }

        for (slug, equip) in &rules.equipments {
            let Some(card) = equip.card else {
                continue;
            };
            let &native_id = ids
                .equipments
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for ordinary equipment {slug:?}"))?;
            let level = derive_ordinary_level(card.supply)?;
            register(OrdinaryCardEntry {
                id: slug.clone(),
                native_id,
                category: OrdinaryCardCategory::Equipment,
                owner_unit: None,
                owner_unit_id: None,
                variant_slug: None,
                group_id: None,
                supply: card.supply,
                level,
                repeatable: OrdinaryCardCategory::Equipment.default_repeatable(),
            })?;
        }

        for (slug, tactic) in &rules.tactics {
            let Some(card) = tactic.card else {
                continue;
            };
            let &native_id = ids
                .tactics
                .get(slug)
                .ok_or_else(|| format!("missing resolved id for ordinary tactic {slug:?}"))?;
            let level = derive_ordinary_level(card.supply)?;
            register(OrdinaryCardEntry {
                id: slug.clone(),
                native_id,
                category: OrdinaryCardCategory::Tactic,
                owner_unit: None,
                owner_unit_id: None,
                variant_slug: None,
                group_id: None,
                supply: card.supply,
                level,
                repeatable: OrdinaryCardCategory::Tactic.default_repeatable(),
            })?;
        }

        let mut legacy_level_four_powers_extra = ids.legacy.level_four_powers_extra.clone();
        legacy_level_four_powers_extra.sort_unstable();
        legacy_level_four_powers_extra.dedup();

        Ok(Self {
            drafts_by_ref,
            ref_by_native_id,
            excluded: BTreeSet::new(),
            supply_overrides: BTreeMap::new(),
            repeatable_overrides: BTreeMap::new(),
            legacy_level_four_powers_extra,
        })
    }

    /// Inspects an active (non-excluded) draft ordinary card by canonical ref.
    #[must_use]
    pub fn get(&self, card_ref: &str) -> Option<&OrdinaryCardEntry> {
        if self.excluded.contains(card_ref) {
            return None;
        }
        self.drafts_by_ref.get(card_ref)
    }

    /// Inspects an active (non-excluded) draft ordinary card by native ID.
    #[must_use]
    pub fn by_id(&self, native_id: i32) -> Option<&OrdinaryCardEntry> {
        let card_ref = self.ref_by_native_id.get(&native_id)?;
        self.get(card_ref)
    }

    /// Whether `card_ref` is currently an active (non-excluded) draft candidate.
    #[must_use]
    pub fn contains(&self, card_ref: &str) -> bool {
        self.get(card_ref).is_some()
    }

    /// Whether `card_ref` has been excluded during construction.
    #[must_use]
    pub fn is_excluded(&self, card_ref: &str) -> bool {
        self.excluded.contains(card_ref)
    }

    /// Whether `card_ref` already has an explicit `override_repeatable` call.
    #[must_use]
    pub fn has_repeatable_override(&self, card_ref: &str) -> bool {
        self.repeatable_overrides.contains_key(card_ref)
    }

    /// Number of currently active (non-excluded) draft candidates.
    #[must_use]
    pub fn len(&self) -> usize {
        self.drafts_by_ref.len() - self.excluded.len()
    }

    /// Whether no active draft candidates remain.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Iterates active (non-excluded) draft candidates in ascending native ID order.
    pub fn cards(&self) -> impl Iterator<Item = &OrdinaryCardEntry> {
        self.ref_by_native_id.values().filter_map(|card_ref| {
            (!self.excluded.contains(card_ref))
                .then(|| self.drafts_by_ref.get(card_ref))
                .flatten()
        })
    }

    /// Excludes an auto-discovered ordinary card before variant groups and the
    /// initial pool are formed.
    ///
    /// # Errors
    ///
    /// Fails closed if `card_ref` is not an auto-discovered ordinary card, was
    /// already excluded, or already has a supply/repeatable override.
    pub fn exclude(&mut self, card_ref: &str) -> Result<&mut Self, String> {
        if !self.drafts_by_ref.contains_key(card_ref) {
            return Err(format!(
                "cannot exclude unknown or non-ordinary reinforcement card {card_ref:?}"
            ));
        }
        if self.excluded.contains(card_ref) {
            return Err(format!(
                "conflicting duplicate exclude for ordinary reinforcement card {card_ref:?}"
            ));
        }
        if self.supply_overrides.contains_key(card_ref)
            || self.repeatable_overrides.contains_key(card_ref)
        {
            return Err(format!(
                "conflicting exclude on ordinary reinforcement card {card_ref:?} that already has an override"
            ));
        }
        self.excluded.insert(card_ref.to_owned());
        Ok(self)
    }

    /// Overrides an ordinary card's effective supply cost and recomputes its
    /// derived level (`1..=4`).
    ///
    /// # Errors
    ///
    /// Fails closed if `card_ref` is not an auto-discovered ordinary card, was
    /// excluded, already received a supply override, or `supply < 0`.
    pub fn override_supply(&mut self, card_ref: &str, supply: i32) -> Result<&mut Self, String> {
        if !self.drafts_by_ref.contains_key(card_ref) {
            return Err(format!(
                "cannot override supply on unknown or non-ordinary reinforcement card {card_ref:?}"
            ));
        }
        if self.excluded.contains(card_ref) {
            return Err(format!(
                "conflicting supply override on excluded ordinary reinforcement card {card_ref:?}"
            ));
        }
        if self.supply_overrides.contains_key(card_ref) {
            return Err(format!(
                "conflicting duplicate supply override for ordinary reinforcement card {card_ref:?}"
            ));
        }
        let level = derive_ordinary_level(supply)?;
        let entry = self
            .drafts_by_ref
            .get_mut(card_ref)
            .ok_or_else(|| format!("missing draft card {card_ref:?}"))?;
        entry.supply = supply;
        entry.level = level;
        self.supply_overrides.insert(card_ref.to_owned(), supply);
        Ok(self)
    }

    /// Overrides an ordinary card's pool repeatability flag (R3 semantics).
    ///
    /// # Errors
    ///
    /// Fails closed if `card_ref` is not an auto-discovered ordinary card, was
    /// excluded, or already received a repeatable override.
    pub fn override_repeatable(
        &mut self,
        card_ref: &str,
        repeatable: bool,
    ) -> Result<&mut Self, String> {
        if !self.drafts_by_ref.contains_key(card_ref) {
            return Err(format!(
                "cannot override repeatable on unknown or non-ordinary reinforcement card {card_ref:?}"
            ));
        }
        if self.excluded.contains(card_ref) {
            return Err(format!(
                "conflicting repeatable override on excluded ordinary reinforcement card {card_ref:?}"
            ));
        }
        if self.repeatable_overrides.contains_key(card_ref) {
            return Err(format!(
                "conflicting duplicate repeatable override for ordinary reinforcement card {card_ref:?}"
            ));
        }
        let entry = self
            .drafts_by_ref
            .get_mut(card_ref)
            .ok_or_else(|| format!("missing draft card {card_ref:?}"))?;
        entry.repeatable = repeatable;
        self.repeatable_overrides
            .insert(card_ref.to_owned(), repeatable);
        Ok(self)
    }

    /// Applies exclusions first, derives effective unit-owned variant groups in
    /// ascending native group ID and ascending native card ID order, computes
    /// derived level-4 tactics, and freezes into an immutable [`OrdinaryCatalog`].
    ///
    /// # Errors
    ///
    /// Fails closed on internal group ID inconsistency across distinct owning
    /// units.
    pub fn freeze(self) -> Result<OrdinaryCatalog, String> {
        let mut entries_by_id: BTreeMap<i32, OrdinaryCardEntry> = BTreeMap::new();
        let mut id_by_ref: BTreeMap<String, i32> = BTreeMap::new();

        for (card_ref, entry) in self.drafts_by_ref {
            if self.excluded.contains(&card_ref) {
                continue;
            }
            id_by_ref.insert(card_ref, entry.native_id);
            entries_by_id.insert(entry.native_id, entry);
        }

        // Build effective variant groups ONLY from active non-excluded variants.
        // Iterating `entries_by_id` visits members in ascending native card ID order;
        // keying by `group_id` orders groups in ascending native group ID order.
        let mut grouped: BTreeMap<i32, VariantGroup> = BTreeMap::new();
        let mut level_four_tactics = Vec::new();
        for entry in entries_by_id.values() {
            if entry.category == OrdinaryCardCategory::Tactic && entry.level == 4 {
                level_four_tactics.push(entry.native_id);
            }
            if entry.category != OrdinaryCardCategory::Variant {
                continue;
            }
            let group_id = entry.group_id.ok_or_else(|| {
                format!("active ordinary variant {:?} missing group_id", entry.id)
            })?;
            let unit = entry.owner_unit.as_deref().ok_or_else(|| {
                format!("active ordinary variant {:?} missing owner_unit", entry.id)
            })?;
            let unit_id = entry.owner_unit_id.ok_or_else(|| {
                format!(
                    "active ordinary variant {:?} missing owner_unit_id",
                    entry.id
                )
            })?;
            let group = grouped.entry(group_id).or_insert_with(|| VariantGroup {
                group_id,
                unit: unit.to_owned(),
                unit_id,
                member_refs: Vec::new(),
                member_ids: Vec::new(),
            });
            if group.unit != unit {
                return Err(format!(
                    "variant group id {group_id} collides between units {:?} and {unit:?}",
                    group.unit
                ));
            }
            group.member_refs.push(entry.id.clone());
            group.member_ids.push(entry.native_id);
        }

        let groups: Vec<VariantGroup> = grouped.into_values().collect();
        let group_index_by_id: BTreeMap<i32, usize> = groups
            .iter()
            .enumerate()
            .map(|(idx, g)| (g.group_id, idx))
            .collect();

        let mut level_four_excluded_ids = level_four_tactics.clone();
        level_four_excluded_ids.extend_from_slice(&self.legacy_level_four_powers_extra);
        level_four_excluded_ids.sort_unstable();
        level_four_excluded_ids.dedup();

        Ok(OrdinaryCatalog {
            entries_by_id,
            id_by_ref,
            groups,
            group_index_by_id,
            level_four_tactics,
            level_four_excluded_ids,
            excluded_refs: self.excluded,
        })
    }
}

/// Frozen read-only ordinary reinforcement card catalog shared by opening
/// initialization, dealing, economy charging, offer display, validation, and
/// pool compression/restoration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrdinaryCatalog {
    entries_by_id: BTreeMap<i32, OrdinaryCardEntry>,
    id_by_ref: BTreeMap<String, i32>,
    groups: Vec<VariantGroup>,
    group_index_by_id: BTreeMap<i32, usize>,
    level_four_tactics: Vec<i32>,
    level_four_excluded_ids: Vec<i32>,
    excluded_refs: BTreeSet<String>,
}

impl OrdinaryCatalog {
    /// Looks up an active ordinary card by canonical ref (`<perk>`,
    /// `<unit>.<variant>`, `<equipment>`, `<tactic>`).
    #[must_use]
    pub fn get(&self, card_ref: &str) -> Option<&OrdinaryCardEntry> {
        let id = self.id_by_ref.get(card_ref)?;
        self.entries_by_id.get(id)
    }

    /// Looks up an active ordinary card by resolved native ID.
    #[must_use]
    pub fn by_id(&self, native_id: i32) -> Option<&OrdinaryCardEntry> {
        self.entries_by_id.get(&native_id)
    }

    /// Whether `card_ref` is an active ordinary card candidate.
    #[must_use]
    pub fn contains(&self, card_ref: &str) -> bool {
        self.id_by_ref.contains_key(card_ref)
    }

    /// Whether `native_id` is an active ordinary card candidate.
    #[must_use]
    pub fn contains_id(&self, native_id: i32) -> bool {
        self.entries_by_id.contains_key(&native_id)
    }

    /// Resolves a canonical card ref to its native numeric ID.
    #[must_use]
    pub fn native_id(&self, card_ref: &str) -> Option<i32> {
        self.id_by_ref.get(card_ref).copied()
    }

    /// Resolves a native numeric ID to its canonical card ref.
    #[must_use]
    pub fn canonical_id(&self, native_id: i32) -> Option<&str> {
        self.entries_by_id.get(&native_id).map(|e| e.id.as_str())
    }

    /// Total number of active ordinary card candidates in this mode.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries_by_id.len()
    }

    /// Whether the catalog holds no active ordinary card candidates.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries_by_id.is_empty()
    }

    /// Iterates all active ordinary cards in ascending native card ID order.
    pub fn cards(&self) -> impl Iterator<Item = &OrdinaryCardEntry> {
        self.entries_by_id.values()
    }

    /// All effective unit-owned variant groups in ascending native `group_id` order.
    #[must_use]
    pub fn groups(&self) -> &[VariantGroup] {
        &self.groups
    }

    /// Looks up a variant group by its native `group_id`.
    #[must_use]
    pub fn group_by_id(&self, group_id: i32) -> Option<&VariantGroup> {
        let &idx = self.group_index_by_id.get(&group_id)?;
        self.groups.get(idx)
    }

    /// Looks up the variant group containing `card_ref`, or `None` for
    /// non-variants and unknown cards.
    #[must_use]
    pub fn group_of(&self, card_ref: &str) -> Option<&VariantGroup> {
        let group_id = self.get(card_ref)?.group_id?;
        self.group_by_id(group_id)
    }

    /// Looks up the variant group containing `native_id`, or `None` for
    /// non-variants and unknown cards.
    #[must_use]
    pub fn group_of_id(&self, native_id: i32) -> Option<&VariantGroup> {
        let group_id = self.by_id(native_id)?.group_id?;
        self.group_by_id(group_id)
    }

    /// Ordered canonical member refs of `card_ref`'s variant group (ascending
    /// native card ID order), or an empty slice for non-variants/unknown refs.
    #[must_use]
    pub fn group_members(&self, card_ref: &str) -> &[String] {
        self.group_of(card_ref)
            .map_or(&[], |group| group.member_refs.as_slice())
    }

    /// Ordered native member IDs of `native_id`'s variant group (ascending
    /// native card ID order), or an empty slice for non-variants/unknown IDs.
    #[must_use]
    pub fn group_member_ids(&self, native_id: i32) -> &[i32] {
        self.group_of_id(native_id)
            .map_or(&[], |group| group.member_ids.as_slice())
    }

    /// Effective supply cost for active ordinary card `native_id`.
    #[must_use]
    pub fn effective_supply(&self, native_id: i32) -> Option<i32> {
        self.by_id(native_id).map(|entry| entry.supply)
    }

    /// Derived level (`1..=4`) for active ordinary card `native_id`.
    #[must_use]
    pub fn effective_level(&self, native_id: i32) -> Option<i32> {
        self.by_id(native_id).map(|entry| entry.level)
    }

    /// Pool repeatability flag for active ordinary card `native_id`.
    #[must_use]
    pub fn repeatable(&self, native_id: i32) -> Option<bool> {
        self.by_id(native_id).map(|entry| entry.repeatable)
    }

    /// Pool repeatability flag for active ordinary card `card_ref`.
    #[must_use]
    pub fn repeatable_by_ref(&self, card_ref: &str) -> Option<bool> {
        self.get(card_ref).map(|entry| entry.repeatable)
    }

    /// Active ordinary tactics whose derived effective level is 4, in ascending
    /// native ID order.
    #[must_use]
    pub fn level_four_tactics(&self) -> &[i32] {
        &self.level_four_tactics
    }

    /// Canonical refs of active ordinary tactics whose derived effective level
    /// is 4, in ascending native ID order.
    #[must_use]
    pub fn level_four_tactic_refs(&self) -> Vec<&str> {
        self.level_four_tactics
            .iter()
            .filter_map(|id| self.canonical_id(*id))
            .collect()
    }

    /// Complete level-4 tactic exclusion set combining [`Self::level_four_tactics`]
    /// with historical `compat.legacy.level_four_powers_extra` IDs (sorted,
    /// deduplicated). Legacy extra IDs are never registered as candidate cards.
    #[must_use]
    pub fn level_four_excluded_ids(&self) -> &[i32] {
        &self.level_four_excluded_ids
    }

    /// Canonical refs explicitly excluded during catalog construction.
    #[must_use]
    pub fn excluded_refs(&self) -> &BTreeSet<String> {
        &self.excluded_refs
    }
}
