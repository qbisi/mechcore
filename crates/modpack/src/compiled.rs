//! Shared immutable static rule tables compiled once per loaded [`ModPack`].
//!
//! [`CompiledRules`] owns every mode-independent static index, physical map,
//! entity catalog entry, skill/tactic table, experience/reactor-damage table,
//! resolved movement state machine, and compiled behavior IR set. Consumers
//! (`document`, `simulation`, `mcfr`, and `mechcore-mode`) share a single
//! `Arc<CompiledRules>` without re-compiling behaviors or selecting a mode.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::{Arc, OnceLock};

use crate::behaviors::{BehaviorSet, CompiledBehaviorSet, CompiledMovementMachine};
use crate::experience::ExperienceTable;
use crate::maps::{CompiledMap, PhysicalMapRegistry};
use crate::pack::{ModPack, compute_fingerprint};
use crate::pack_rules::{
    AliasesCatalog, BattleSkillMapRuleSpec, BattleSkillShapeSpec, ContraptionKind, ModeResolvedIds,
    ModeSlugInventory, NativeIds, PACK_RULES_SCHEMA_VERSION, PackRules, ResolvedIds,
    SemanticBindings, SideModifierOrigin, StructureSpec, TacticEffectSpec, TechInitOrder,
    TerrainKind, UnitDomain, decimal_to_q32_trunc, derive_semantic_bindings, format_variant_ref,
    int_to_q32,
};
use crate::reactor_damage::{ReactorDamageTable, Survivor};
use crate::skills::{ResolvedSkillSlot, SkillSlotRole, SlotUnlock, resolve_unit_skill_slots};
use crate::tactics::{
    BattleSkillMapRule, BattleSkillShape, BattleSkillSpec, EquipmentTargetRow, OilTacticSpec,
    SkillEffectsTable, SkillPresentation, SkillPresentationGeometry, SummonSkillInfo,
    circle_grid_template, equipment_rows_from_rules,
};
use crate::targets::{UnitRow, unit_rows_from_rules};
use crate::types::Category;

/// Build-static identity and deployment geometry for a unit type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnitCatalogEntry {
    pub id: i32,
    pub name: String,
    pub deployable: bool,
    pub wears_equipment: bool,
    pub max_level: i32,
    pub footprint: Option<(i64, i64)>,
    pub members: u32,
    pub research_limit: usize,
}

/// Build-static identity and deployment geometry for a construction type.
#[derive(Clone, Debug, PartialEq)]
pub struct ConstructionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub footprint: Option<(i64, i64)>,
    pub count: u32,
    pub segment_offsets: Vec<f64>,
}

/// Static unit metadata exposed to timeline builders and playback hosts.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitTimelineProfile {
    pub domain: UnitDomain,
    pub collision_radius: f64,
}

/// Build-static identity and deployment geometry for a contraption type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContraptionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub kind: ContraptionKind,
    pub footprint: Option<(i64, i64)>,
    pub shield_radius: Option<i64>,
}

/// One technology and owning unit whose activation order relative to flank
/// deployment affects runtime initialization.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitOrderTech {
    pub tech_id: i32,
    pub tech_name: String,
    pub unit_slug: String,
    pub unit_label: String,
}

/// An air-to-ground domain-switching technology paired with an extra-weapon
/// technology on the same air unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LandedExtraWeaponPair {
    pub land_tech_id: i32,
    pub land_tech_name: String,
    pub extra_weapon_tech_id: i32,
    pub extra_weapon_tech_name: String,
    pub unit_slug: String,
    pub unit_label: String,
}

/// Generic initialization-order sensitivity metadata derived from catalog
/// unit, technology, and officer effect fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitOrderMetadata {
    /// Cloak technologies whose activation order relative to flank deployment
    /// affects travelling formations.
    pub cloak_techs: Vec<InitOrderTech>,
    /// Ground-to-air domain-switching technologies whose travelling life
    /// corrections depend on research order when paired with air officers.
    pub ground_to_air_techs: Vec<InitOrderTech>,
    /// Terrain-clearing technologies whose activation order relative to flank
    /// deployment affects travelling formations.
    pub terrain_clear_techs: Vec<InitOrderTech>,
    /// Air-to-ground + extra-weapon technology pairs on the same air unit
    /// whose research order interacts with air-unit officers.
    pub landed_extra_weapon_pairs: Vec<LandedExtraWeaponPair>,
    /// Officers whose combat effect targets air units (`mech_type == 1`).
    pub air_officers: Vec<(i32, String)>,
}

/// One choice in the top HUD Energy Tower or Research Center card list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerCardChoiceEntry {
    pub id: i32,
    pub name: String,
    pub supply: i32,
    pub granted: i32,
}

/// Build-configured HUD choices for the Energy Tower and Research Center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerCardCatalog {
    pub energy_tower_skills: Vec<TowerCardChoiceEntry>,
    pub blueprints: Vec<TowerCardChoiceEntry>,
}

/// Auto-derived combat side modifier compiled from a perk,
/// tower-hosted facility upgrade, or tower-hosted facility action with
/// non-empty combat effects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledSideModifier {
    pub slug: String,
    pub origin: SideModifierOrigin,
    /// Stable numeric source ID (`ids.perks`,
    /// `ids.facility_upgrade_officers`, or `ids.facility_actions`) preserving
    /// behavior source identity and overlay order.
    pub source_id: i32,
    /// Facility upgrade ID (`ids.facility_upgrades`) when `origin == FacilityUpgrade`.
    pub upgrade_id: Option<i32>,
}

/// Bidirectional static numeric ID <-> canonical slug table.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Named {
    pub names: BTreeMap<i32, String>,
    ids: BTreeMap<String, i32>,
}

impl Named {
    pub fn insert(&mut self, id: i32, name: String) {
        self.ids.insert(name.clone(), id);
        self.names.insert(id, name);
    }

    #[must_use]
    pub fn name(&self, id: i32) -> Option<&str> {
        self.names.get(&id).map(String::as_str)
    }

    #[must_use]
    pub fn id(&self, name: &str) -> Option<i32> {
        self.ids.get(name).copied()
    }
}

/// Static bidirectional entity name tables (independent of any game mode).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StaticNames {
    /// Combined perk (`<perk>`) and variant (`<unit>.<variant>`) name lookup.
    pub officers: Named,
    /// Global perk names keyed by perk ID.
    pub perks: Named,
    /// A unit's variants by unit ID: a local variant slug is only unique within one unit.
    pub variants: BTreeMap<i32, Named>,
    /// Which unit ID each variant ID belongs to.
    pub variant_owners: BTreeMap<i32, i32>,
    pub blueprints: Named,
    pub energy_tower_skills: Named,
    pub commander_skills: Named,
    pub equipment: Named,
    /// A unit's technologies by unit ID: a name is only unique within one unit.
    pub technologies: BTreeMap<i32, Named>,
    /// Which unit ID each technology ID belongs to.
    pub owners: BTreeMap<i32, i32>,
}

impl StaticNames {
    fn from_pack_rules(
        rules: &PackRules,
        ids: &ResolvedIds,
        deployable_unit_ids: &BTreeMap<String, i32>,
    ) -> Result<Self, String> {
        let mut officers = Named::default();
        let mut perks = Named::default();
        for name in rules.perks.keys() {
            let &id = ids
                .perks
                .get(name)
                .ok_or_else(|| format!("missing resolved id for perk {name:?}"))?;
            perks.insert(id, name.clone());
            officers.insert(id, name.clone());
        }
        let (technologies, owners, variants, variant_owners) =
            collect_unit_static_names(rules, ids, deployable_unit_ids, &mut officers)?;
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
        Ok(Self {
            officers,
            perks,
            variants,
            variant_owners,
            blueprints,
            energy_tower_skills,
            commander_skills,
            equipment,
            technologies,
            owners,
        })
    }
}

/// Complete compiled immutable static rule tables for one [`ModPack`].
///
/// Mode-agnostic: compiles cleanly for packs with zero, one, or multiple modes
/// without choosing a mode or holding a back-reference to [`ModPack`].
pub struct CompiledRules {
    pub rules: Arc<PackRules>,
    pub native_ids: Option<Arc<NativeIds>>,
    pub ids: Arc<ResolvedIds>,
    pub pack_id: String,
    pub compat_build: Option<String>,
    pub fingerprint: String,
    pub aliases: AliasesCatalog,
    pub behaviors: Arc<CompiledBehaviorSet>,
    pub units: BTreeMap<String, UnitCatalogEntry>,
    units_by_id: BTreeMap<i32, String>,
    pub constructions: BTreeMap<String, ConstructionCatalogEntry>,
    constructions_by_id: BTreeMap<i32, String>,
    pub contraptions: BTreeMap<String, ContraptionCatalogEntry>,
    contraptions_by_id: BTreeMap<i32, String>,
    pub battle_skills: BTreeMap<String, BattleSkillSpec>,
    battle_skills_by_id: BTreeMap<i32, String>,
    side_modifiers: BTreeMap<String, CompiledSideModifier>,
    perk_modifier_by_id: BTreeMap<i32, String>,
    upgrade_modifier_by_id: BTreeMap<i32, String>,
    action_modifier_by_id: BTreeMap<i32, String>,
    combat_variants: BTreeSet<i32>,
    combat_techs: BTreeSet<i32>,
    pub bindings: SemanticBindings,
    pub names: StaticNames,
    pub maps: PhysicalMapRegistry,
    pub experience: ExperienceTable,
    pub reactor_damage: ReactorDamageTable,
    pub skill_effects: SkillEffectsTable,
    pub equipment_targets: Vec<EquipmentTargetRow>,
    pub unit_categories: BTreeMap<String, UnitRow>,
    pub init_order: InitOrderMetadata,
    blueprint_successors: Vec<(i32, i32)>,
    emp_buff_ids: BTreeSet<u32>,
    unit_timeline_profiles: BTreeMap<String, UnitTimelineProfile>,
    resolved_locomotions: BTreeMap<String, CompiledMovementMachine>,
    pub tower_cards: TowerCardCatalog,
    pub skill_presentations: BTreeMap<String, SkillPresentation>,
    rules_json_cache: OnceLock<serde_json::Value>,
}

impl fmt::Debug for CompiledRules {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompiledRules")
            .field("pack_id", &self.pack_id)
            .field("compat_build", &self.compat_build)
            .finish_non_exhaustive()
    }
}

impl CompiledRules {
    /// Returns the shared [`Arc<CompiledRules>`] already compiled on `pack`.
    #[must_use]
    pub fn from_pack(pack: &ModPack) -> Arc<Self> {
        pack.compiled_rules()
    }

    /// Compiles standalone [`CompiledRules`] directly from [`PackRules`] and
    /// optional [`NativeIds`].
    ///
    /// # Errors
    ///
    /// Returns an error if validation, behavior compilation, or static table
    /// assembly fails.
    pub fn from_rules(
        rules: Arc<PackRules>,
        native_ids: Option<&NativeIds>,
    ) -> Result<Arc<Self>, String> {
        rules.validate()?;
        let behavior_set = BehaviorSet::from_rules(&rules)?;
        let behaviors = Arc::new(behavior_set.compile_for_rules(&rules)?);
        let fingerprint = compute_fingerprint(&rules, native_ids, &behavior_set)?;
        let compat_build = rules.build.clone();
        Self::from_validated_parts(
            rules,
            native_ids.cloned().map(Arc::new),
            "inline".to_owned(),
            compat_build,
            fingerprint,
            AliasesCatalog::default(),
            behaviors,
        )
        .map(Arc::new)
    }

    #[allow(clippy::too_many_lines, clippy::too_many_arguments)]
    pub(crate) fn from_validated_parts(
        rules: Arc<PackRules>,
        native_ids: Option<Arc<NativeIds>>,
        pack_id: String,
        compat_build: Option<String>,
        fingerprint: String,
        aliases: AliasesCatalog,
        behaviors: Arc<CompiledBehaviorSet>,
    ) -> Result<Self, String> {
        let native_ref = native_ids.as_deref();
        let ids = Arc::new(ResolvedIds::resolve(&rules, native_ref)?);
        for (slug, tpl) in &rules.behaviors {
            tpl.validate(slug)?;
        }

        // 1. Units (deployable + spawned-only), locomotions, & timeline profiles.
        let mut units = BTreeMap::new();
        let mut units_by_id = BTreeMap::new();
        let mut unit_timeline_profiles = BTreeMap::new();
        let mut resolved_locomotions = BTreeMap::new();
        for (name, spec) in &rules.units {
            let max_level = i32::try_from(spec.max_level)
                .ok()
                .filter(|&lvl| lvl >= 1)
                .ok_or_else(|| {
                    format!(
                        "unit {name:?} max_level must be in 1..={} (got {})",
                        i32::MAX,
                        spec.max_level
                    )
                })?;
            let raw_id = ids
                .unit_id(name)
                .ok_or_else(|| format!("missing resolved id for unit {name:?}"))?;
            let id = i32::try_from(raw_id)
                .map_err(|_| format!("unit {name} id {raw_id} overflows i32"))?;
            #[allow(
                clippy::cast_possible_truncation,
                reason = "deployable formation footprints are validated positive whole metres"
            )]
            let footprint = spec.deployable.then_some((
                spec.formation.footprint.width.round() as i64,
                spec.formation.footprint.depth.round() as i64,
            ));
            if let Some(resolved) = rules.resolve_unit_locomotion(name)? {
                resolved_locomotions.insert(name.clone(), resolved);
            }
            let research_limit = spec
                .research_limit
                .unwrap_or(rules.world.default_research_limit);
            units_by_id.insert(id, name.clone());
            units.insert(
                name.clone(),
                UnitCatalogEntry {
                    id,
                    name: name.clone(),
                    deployable: spec.deployable,
                    wears_equipment: spec.wears_equipment,
                    max_level,
                    footprint,
                    members: spec.formation.members,
                    research_limit,
                },
            );
            unit_timeline_profiles.insert(
                name.clone(),
                UnitTimelineProfile {
                    domain: spec.domain,
                    collision_radius: spec.collision_radius,
                },
            );
        }

        // 2. Constructions (fortifications).
        let mut constructions = BTreeMap::new();
        let mut constructions_by_id = BTreeMap::new();
        for (name, spec) in &rules.structures {
            let StructureSpec::Fortification {
                footprint,
                segment_offsets,
                ..
            } = spec
            else {
                continue;
            };
            let &id = ids
                .fortifications
                .get(name)
                .ok_or_else(|| format!("missing resolved id for fortification {name:?}"))?;
            let count = u32::try_from(segment_offsets.len()).map_err(|_| {
                format!("fortification {name:?} segment_offsets count overflows u32")
            })?;
            constructions_by_id.insert(id, name.clone());
            constructions.insert(
                name.clone(),
                ConstructionCatalogEntry {
                    id,
                    name: name.clone(),
                    footprint: Some((footprint.width, footprint.depth)),
                    count,
                    segment_offsets: segment_offsets.clone(),
                },
            );
        }

        // 3. Contraptions.
        let mut contraptions = BTreeMap::new();
        let mut contraptions_by_id = BTreeMap::new();
        for (name, spec) in &rules.contraptions {
            let &id = ids
                .contraptions
                .get(name)
                .ok_or_else(|| format!("missing resolved id for contraption {name:?}"))?;
            let kind = spec.kind();
            let shield_radius = spec.shield_radius_metres();
            let footprint = spec.footprint().map(|fp| (fp.width, fp.depth));
            contraptions_by_id.insert(id, name.clone());
            contraptions.insert(
                name.clone(),
                ContraptionCatalogEntry {
                    id,
                    name: name.clone(),
                    kind,
                    footprint,
                    shield_radius,
                },
            );
        }

        // 4. Battle skills & presentation geometry.
        let mut battle_skills = BTreeMap::new();
        let mut battle_skills_by_id = BTreeMap::new();
        let mut skill_presentations = BTreeMap::new();
        for (name, power) in &rules.tactics {
            let Some(deploy) = power.deployment else {
                continue;
            };
            let &power_id = ids
                .tactics
                .get(name)
                .ok_or_else(|| format!("missing resolved id for power {name:?}"))?;
            let shape = match deploy.shape {
                BattleSkillShapeSpec::Circle { radius } => BattleSkillShape::Circle { radius },
                BattleSkillShapeSpec::RandomCircle {
                    outer_radius,
                    radius,
                } => BattleSkillShape::RandomCircle {
                    outer_radius,
                    radius,
                },
                BattleSkillShapeSpec::Line { width, length } => {
                    BattleSkillShape::Line { width, length }
                }
                BattleSkillShapeSpec::Path { width, max_segment } => {
                    BattleSkillShape::Path { width, max_segment }
                }
            };
            let map_rule = match deploy.map_rule {
                BattleSkillMapRuleSpec::Overlap => BattleSkillMapRule::Overlap,
                BattleSkillMapRuleSpec::Center => BattleSkillMapRule::Center,
                BattleSkillMapRuleSpec::Contained => BattleSkillMapRule::Contained,
            };
            let spec = BattleSkillSpec {
                commander_skill_id: power_id,
                positions: deploy.positions,
                shape,
                map_rule,
                tower_exclusion_radius: deploy.tower_exclusion_radius,
            };
            battle_skills_by_id.insert(power_id, name.clone());
            battle_skills.insert(name.clone(), spec);

            let geometry = match shape {
                BattleSkillShape::Line { .. } => SkillPresentationGeometry::Line,
                BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                    SkillPresentationGeometry::Circle
                }
                BattleSkillShape::Path { .. } => SkillPresentationGeometry::Path,
            };
            let outer_radius_q32 = int_to_q32(deploy.shape.outer_span_metres());
            let sub_radius_q32 = int_to_q32(deploy.shape.sub_radius_metres());
            if power.is_recoverable_standing_oil() {
                let _ = circle_grid_template(sub_radius_q32)
                    .map_err(|e| format!("power {name:?}: {e}"))?;
            }
            let presentation = match &power.effect {
                TacticEffectSpec::Terrain {
                    start_time,
                    interval,
                    count,
                    ..
                } => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: sub_radius_q32,
                    start_time_q32: decimal_to_q32_trunc(*start_time)?,
                    interval_time_q32: decimal_to_q32_trunc(*interval)?,
                    count: *count,
                }),
                TacticEffectSpec::Damage {
                    start_time,
                    interval,
                    count,
                    ..
                } => {
                    let radius = match shape {
                        BattleSkillShape::Line { .. } | BattleSkillShape::Path { .. } => {
                            sub_radius_q32
                        }
                        BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                            outer_radius_q32
                        }
                    };
                    Some(SkillPresentation {
                        id: power_id,
                        geometry,
                        radius_q32: radius,
                        start_time_q32: decimal_to_q32_trunc(*start_time)?,
                        interval_time_q32: decimal_to_q32_trunc(*interval)?,
                        count: *count,
                    })
                }
                TacticEffectSpec::Support { start_time, .. } => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: outer_radius_q32,
                    start_time_q32: decimal_to_q32_trunc(*start_time)? + (1_i64 << 32),
                    interval_time_q32: 0,
                    count: 1,
                }),
                TacticEffectSpec::Buff { start_time, .. }
                | TacticEffectSpec::Shield { start_time, .. } => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: outer_radius_q32,
                    start_time_q32: decimal_to_q32_trunc(*start_time)?,
                    interval_time_q32: 0,
                    count: 1,
                }),
                TacticEffectSpec::Waypoint => Some(SkillPresentation {
                    id: power_id,
                    geometry,
                    radius_q32: sub_radius_q32,
                    start_time_q32: 0,
                    interval_time_q32: 0,
                    count: 1,
                }),
                TacticEffectSpec::DeploymentAction { .. } => None,
            };
            if let Some(pres) = presentation {
                skill_presentations.insert(name.clone(), pres);
            }
        }

        // 5. Semantic bindings & static sub-tables.
        let bindings = derive_semantic_bindings(&rules, &ids);
        let deployable_unit_ids: BTreeMap<String, i32> = units
            .values()
            .filter(|entry| entry.deployable)
            .map(|entry| (entry.name.clone(), entry.id))
            .collect();
        let names = StaticNames::from_pack_rules(&rules, &ids, &deployable_unit_ids)?;
        let maps = PhysicalMapRegistry::from_pack_rules(&rules, &ids)?;
        let experience = ExperienceTable::from_pack_rules(&rules)?;
        let reactor_damage = ReactorDamageTable::from_pack_rules(&rules, &ids)?;
        let skill_effects = SkillEffectsTable::from_pack_rules(&rules, &ids)?;
        let equipment_targets = equipment_rows_from_rules(&rules, &ids);
        let unit_categories: BTreeMap<String, UnitRow> = unit_rows_from_rules(&rules)
            .into_iter()
            .map(|row| (row.type_name.clone(), row))
            .collect();
        let init_order = build_init_order_metadata(&rules, &ids);

        let mut blueprint_successors = Vec::new();
        for (slug, (_, upg)) in rules.facility_upgrades() {
            let Some(&pred_id) = ids.facility_upgrades.get(slug) else {
                continue;
            };
            if let Some(succ) = &upg.successor
                && let Some(&succ_id) = ids.facility_upgrades.get(succ)
            {
                blueprint_successors.push((pred_id, succ_id));
            }
        }
        blueprint_successors.sort_unstable();

        let emp_buff_ids: BTreeSet<u32> = rules
            .collect_emp_buff_slugs()
            .iter()
            .filter_map(|slug| ids.buff_id(slug))
            .collect();

        // 6. Tower HUD cards (sorted by ID).
        let mut energy_tower_cards: Vec<TowerCardChoiceEntry> = rules
            .facility_actions()
            .into_iter()
            .filter_map(|(slug, (_, action))| {
                let &id = ids.facility_actions.get(slug)?;
                Some(TowerCardChoiceEntry {
                    id,
                    name: slug.to_owned(),
                    supply: action.supply,
                    granted: action.granted(),
                })
            })
            .collect();
        energy_tower_cards.sort_by_key(|row| row.id);

        let mut blueprint_cards: Vec<TowerCardChoiceEntry> = rules
            .facility_upgrades()
            .into_iter()
            .filter_map(|(slug, (_, upg))| {
                let &id = ids.facility_upgrades.get(slug)?;
                Some(TowerCardChoiceEntry {
                    id,
                    name: slug.to_owned(),
                    supply: upg.supply,
                    granted: 0,
                })
            })
            .collect();
        blueprint_cards.sort_by_key(|row| row.id);

        let tower_cards = TowerCardCatalog {
            energy_tower_skills: energy_tower_cards,
            blueprints: blueprint_cards,
        };

        // 7. Side modifiers and combat-visible unit variants / technologies.
        let mut side_modifiers = BTreeMap::new();
        let mut perk_modifier_by_id = BTreeMap::new();
        let mut upgrade_modifier_by_id = BTreeMap::new();
        let mut action_modifier_by_id = BTreeMap::new();
        for (slug, entry) in rules.side_modifiers()? {
            let (source_id, upgrade_id) = match entry.origin {
                SideModifierOrigin::Perk => {
                    let &id = ids
                        .perks
                        .get(&slug)
                        .ok_or_else(|| format!("missing resolved id for perk {slug:?}"))?;
                    perk_modifier_by_id.insert(id, slug.clone());
                    (id, None)
                }
                SideModifierOrigin::FacilityUpgrade => {
                    let &officer_id =
                        ids.facility_upgrade_officers.get(&slug).ok_or_else(|| {
                            format!("missing resolved officer id for facility upgrade {slug:?}")
                        })?;
                    let &upg_id = ids.facility_upgrades.get(&slug).ok_or_else(|| {
                        format!("missing resolved id for facility upgrade {slug:?}")
                    })?;
                    upgrade_modifier_by_id.insert(upg_id, slug.clone());
                    (officer_id, Some(upg_id))
                }
                SideModifierOrigin::FacilityAction => {
                    let &id = ids.facility_actions.get(&slug).ok_or_else(|| {
                        format!("missing resolved id for facility action {slug:?}")
                    })?;
                    action_modifier_by_id.insert(id, slug.clone());
                    (id, None)
                }
            };
            side_modifiers.insert(
                slug.clone(),
                CompiledSideModifier {
                    slug,
                    origin: entry.origin,
                    source_id,
                    upgrade_id,
                },
            );
        }

        let mut combat_variants = BTreeSet::new();
        let mut combat_techs = BTreeSet::new();
        for (unit_slug, unit) in &rules.units {
            for (variant_slug, variant) in &unit.variants {
                if variant.has_combat_presence(unit, variant_slug)
                    && let Some(variant_id) = ids.variant_id(unit_slug, variant_slug)
                {
                    combat_variants.insert(variant_id);
                }
            }
            for (tech_slug, tech) in &unit.technologies {
                if tech.has_combat_presence(unit, tech_slug)
                    && let Some(tech_id) = ids.technology_id(unit_slug, tech_slug)
                {
                    combat_techs.insert(tech_id);
                }
            }
        }

        Ok(Self {
            rules,
            native_ids,
            ids,
            pack_id,
            compat_build,
            fingerprint,
            aliases,
            behaviors,
            units,
            units_by_id,
            constructions,
            constructions_by_id,
            contraptions,
            contraptions_by_id,
            battle_skills,
            battle_skills_by_id,
            side_modifiers,
            perk_modifier_by_id,
            upgrade_modifier_by_id,
            action_modifier_by_id,
            combat_variants,
            combat_techs,
            bindings,
            names,
            maps,
            experience,
            reactor_damage,
            skill_effects,
            equipment_targets,
            unit_categories,
            init_order,
            blueprint_successors,
            emp_buff_ids,
            unit_timeline_profiles,
            resolved_locomotions,
            tower_cards,
            skill_presentations,
            rules_json_cache: OnceLock::new(),
        })
    }

    /// Exports this pack's lossless [`PackRules`] as cached JSON with
    /// `schema_version: 2` and `build` populated.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization fails.
    pub fn export_json(&self) -> Result<serde_json::Value, String> {
        if let Some(cached) = self.rules_json_cache.get() {
            return Ok(cached.clone());
        }
        let mut exported = (*self.rules).clone();
        exported.schema_version = PACK_RULES_SCHEMA_VERSION;
        exported.build.clone_from(&self.compat_build);
        let value = serde_json::to_value(&exported)
            .map_err(|error| format!("cannot serialize pack rules catalog: {error}"))?;
        let _ = self.rules_json_cache.set(value.clone());
        Ok(value)
    }

    /// Resolves mode-scoped IDs for a mode's declared [`ModeSlugInventory`],
    /// preserving the shared card/officer/starter ID space and honoring any
    /// pinned [`NativeIds`].
    ///
    /// # Errors
    ///
    /// Returns an error if ID resolution detects a collision or invalid pin.
    pub fn resolve_mode_ids(&self, slugs: &ModeSlugInventory) -> Result<ModeResolvedIds, String> {
        ModeResolvedIds::resolve(&self.ids, slugs, self.native_ids.as_deref())
    }

    /// Effective native compatibility build, if declared by the closure.
    #[must_use]
    pub fn compat_build(&self) -> Option<&str> {
        self.compat_build.as_deref()
    }

    /// Effective native compatibility build, or `""` when no package in the
    /// closure declares `compat_build`.
    #[must_use]
    pub fn build_or_empty(&self) -> &str {
        self.compat_build.as_deref().unwrap_or("")
    }

    /// Requires that this pack closure declares a `compat_build`.
    ///
    /// # Errors
    ///
    /// Returns an error if no package in the closure declares `compat_build`.
    pub fn require_compat_build(&self) -> Result<&str, String> {
        self.compat_build.as_deref().ok_or_else(|| {
            format!(
                "loaded pack {} declares no compat_build; native compatibility operations require compat_build",
                self.pack_id
            )
        })
    }

    /// Validates an already-parsed document build string (`""` represents an
    /// omitted build on a buildless pack).
    ///
    /// # Errors
    ///
    /// Returns an error if the build is empty when this pack requires a
    /// `compat_build`, or if it differs from this pack's `compat_build`.
    pub fn check_document_build(&self, doc_build: &str) -> Result<(), String> {
        let stated = (!doc_build.is_empty()).then_some(doc_build);
        match (&self.compat_build, stated) {
            (Some(expected), Some(build)) if build == expected => Ok(()),
            (Some(expected), None) => Err(format!(
                "game build must not be empty (supported build: {expected})"
            )),
            (Some(expected), Some(other)) => Err(format!(
                "unsupported game build {other}: loaded pack {} targets {expected}; run `mechcore migrate` to migrate older documents",
                self.pack_id
            )),
            (None, None) => Ok(()),
            (None, Some(other)) => Err(format!(
                "unsupported game build {other}: loaded pack {} declares no compat_build",
                self.pack_id
            )),
        }
    }

    /// Returns whether an optional stated build matches this pack's `compat_build`.
    #[must_use]
    pub fn is_current_build(&self, stated: Option<&str>) -> bool {
        match (&self.compat_build, stated) {
            (Some(_expected), None) => true,
            (Some(expected), Some(build)) => build == expected,
            (None, None) => true,
            (None, Some(_)) => false,
        }
    }

    /// Checks that an optional stated build matches this pack's `compat_build`.
    ///
    /// # Errors
    ///
    /// Returns an error if `stated` is empty or does not match `self.compat_build`.
    pub fn require_build(&self, stated: Option<&str>) -> Result<Option<String>, String> {
        match (&self.compat_build, stated) {
            (Some(expected), None) => Ok(Some(expected.clone())),
            (Some(expected), Some(build)) if build == expected => Ok(Some(expected.clone())),
            (Some(expected), Some(build)) if build.trim().is_empty() => Err(format!(
                "game build must not be empty (supported build: {expected})"
            )),
            (Some(expected), Some(other)) => Err(format!(
                "unsupported game build {other}: loaded pack {} targets {expected}; run `mechcore migrate` to migrate older documents",
                self.pack_id
            )),
            (None, None) => Ok(None),
            (None, Some(build)) if build.trim().is_empty() => {
                Err("game build must not be empty".to_owned())
            }
            (None, Some(other)) => Err(format!(
                "unsupported game build {other}: loaded pack {} declares no compat_build",
                self.pack_id
            )),
        }
    }

    /// Generic initialization-order sensitivity rules derived from catalog effects.
    #[must_use]
    pub const fn init_order(&self) -> &InitOrderMetadata {
        &self.init_order
    }

    /// Every technology this pack defines per deployable unit ID, sorted by ID.
    #[must_use]
    pub fn unit_technologies(&self) -> BTreeMap<i32, Vec<i32>> {
        let mut rows: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for (&technology, &unit) in &self.names.owners {
            rows.entry(unit).or_default().push(technology);
        }
        rows
    }

    // ---- Static entity & side-modifier queries ----

    #[must_use]
    pub const fn side_modifiers(&self) -> &BTreeMap<String, CompiledSideModifier> {
        &self.side_modifiers
    }

    #[must_use]
    pub fn side_modifier(&self, slug: &str) -> Option<&CompiledSideModifier> {
        self.side_modifiers.get(slug)
    }

    #[must_use]
    pub fn side_modifier_for_perk(&self, id: i32) -> Option<&str> {
        self.perk_modifier_by_id.get(&id).map(String::as_str)
    }

    #[must_use]
    pub fn side_modifier_for_upgrade(&self, id: i32) -> Option<&str> {
        self.upgrade_modifier_by_id.get(&id).map(String::as_str)
    }

    #[must_use]
    pub fn side_modifier_for_action(&self, id: i32) -> Option<&str> {
        self.action_modifier_by_id.get(&id).map(String::as_str)
    }

    #[must_use]
    pub fn is_economy_only_side_entity(&self, slug: &str) -> bool {
        self.rules.is_economy_only_side_entity(slug)
    }

    #[must_use]
    pub fn is_combat_variant(&self, id: i32) -> bool {
        self.combat_variants.contains(&id)
    }

    #[must_use]
    pub fn is_economy_only_variant(&self, id: i32) -> bool {
        self.names.variant_owners.contains_key(&id) && !self.combat_variants.contains(&id)
    }

    #[must_use]
    pub fn is_combat_tech(&self, id: i32) -> bool {
        self.combat_techs.contains(&id)
    }

    #[must_use]
    pub fn unit_type_from_id(&self, id: i32) -> Option<(&str, (i64, i64))> {
        let name = self.units_by_id.get(&id)?;
        let entry = self.units.get(name)?;
        if !entry.deployable {
            return None;
        }
        Some((entry.name.as_str(), entry.footprint?))
    }

    #[must_use]
    pub fn any_unit_name_from_id(&self, id: u32) -> Option<&str> {
        let id = i32::try_from(id).ok()?;
        self.units_by_id.get(&id).map(String::as_str)
    }

    #[must_use]
    pub fn unit_id_from_type(&self, type_name: &str) -> Option<i32> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(entry.id)
    }

    #[must_use]
    pub fn is_known_unit_name(&self, name: &str) -> bool {
        self.units.contains_key(name)
    }

    #[must_use]
    pub fn unit_member_count(&self, type_name: &str) -> Option<u32> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(entry.members)
    }

    #[must_use]
    pub fn unit_max_level(&self, type_name: &str) -> Option<i32> {
        self.units.get(type_name).map(|entry| entry.max_level)
    }

    #[must_use]
    pub fn unit_wears_equipment(&self, unit_id: i32) -> bool {
        self.units_by_id
            .get(&unit_id)
            .and_then(|name| self.units.get(name))
            .is_some_and(|entry| entry.wears_equipment)
    }

    /// Checks whether unit `type_name` (`unit_id`) may wear `equipment_id`.
    ///
    /// # Errors
    ///
    /// Returns a reason if the unit cannot wear equipment, `equipment_id` is
    /// unknown, or its target filter excludes `type_name`.
    pub fn check_unit_wears_equipment(
        &self,
        type_name: &str,
        unit_id: i32,
        equipment_id: i32,
    ) -> Result<(), String> {
        if !self.unit_wears_equipment(unit_id) {
            return Err(format!("the {type_name} card wears no equipment"));
        }
        let row = self
            .equipment_targets
            .iter()
            .find(|row| row.id == equipment_id)
            .ok_or_else(|| format!("equipment {equipment_id} is not in the equipment table"))?;
        let category = self
            .unit_category(type_name)
            .ok_or_else(|| format!("unit type {type_name:?} has no unit file"))?;
        let who = format!("equipment {} ({})", row.id, row.name);
        if row
            .filter
            .as_ref()
            .is_none_or(|filter| filter.matches(&category))
        {
            Ok(())
        } else {
            Err(format!("{who} does not reach a {type_name}"))
        }
    }

    #[must_use]
    pub fn resolved_unit_locomotion(&self, type_name: &str) -> Option<&CompiledMovementMachine> {
        self.resolved_locomotions.get(type_name)
    }

    #[must_use]
    pub fn construction_type_from_id(&self, id: i32) -> Option<(&str, (i64, i64))> {
        let name = self.constructions_by_id.get(&id)?;
        let entry = self.constructions.get(name)?;
        Some((entry.name.as_str(), entry.footprint?))
    }

    #[must_use]
    pub fn construction_segment_count(&self, type_name: &str) -> Option<u32> {
        Some(self.constructions.get(type_name)?.count)
    }

    #[must_use]
    pub fn structure_segment_offsets(&self, name: &str) -> Option<&[f64]> {
        self.constructions
            .get(name)
            .map(|entry| entry.segment_offsets.as_slice())
    }

    #[must_use]
    pub fn contraption_type_from_id(&self, id: i32) -> Option<&str> {
        self.contraptions_by_id.get(&id).map(String::as_str)
    }

    #[must_use]
    pub fn contraption_kind(&self, type_name: &str) -> Option<ContraptionKind> {
        self.contraptions.get(type_name).map(|entry| entry.kind)
    }

    #[must_use]
    pub fn contraption_kind_from_id(&self, id: i32) -> Option<ContraptionKind> {
        let name = self.contraptions_by_id.get(&id)?;
        self.contraptions.get(name).map(|entry| entry.kind)
    }

    #[must_use]
    pub fn contraption_shield_radius(&self, id: i32) -> Option<i64> {
        let name = self.contraptions_by_id.get(&id)?;
        self.contraptions.get(name)?.shield_radius
    }

    #[must_use]
    pub fn default_shield_radius(&self) -> i64 {
        self.contraptions
            .values()
            .find_map(|entry| entry.shield_radius)
            .unwrap_or(70)
    }

    #[must_use]
    pub fn missile_contraption_slug(&self) -> Option<&str> {
        self.contraptions
            .values()
            .find(|entry| entry.kind == ContraptionKind::Missile)
            .map(|entry| entry.name.as_str())
    }

    #[must_use]
    pub fn battle_skill_type_from_id(&self, id: i32) -> Option<&str> {
        self.battle_skills_by_id.get(&id).map(String::as_str)
    }

    #[must_use]
    pub fn battle_skill_spec(&self, type_name: &str) -> Option<BattleSkillSpec> {
        self.battle_skills.get(type_name).copied()
    }

    #[must_use]
    pub fn battle_skill_id(&self, type_name: &str) -> Option<i32> {
        self.battle_skills
            .get(type_name)
            .map(|spec| spec.commander_skill_id)
    }

    // ---- Semantic bindings & facility chains ----

    #[must_use]
    pub fn research_limit(&self, unit_id: i32) -> usize {
        self.units_by_id
            .get(&unit_id)
            .and_then(|name| self.units.get(name))
            .map_or(self.bindings.default_research_limit, |entry| {
                entry.research_limit
            })
    }

    #[must_use]
    pub fn chain_officer(&self, blueprint: i32) -> Option<i32> {
        self.bindings
            .chain_blueprints
            .iter()
            .find(|(chain, _)| *chain == blueprint)
            .map(|(_, officer)| *officer)
    }

    #[must_use]
    pub fn chain_blueprint(&self, officer: i32) -> Option<i32> {
        self.bindings
            .chain_blueprints
            .iter()
            .find(|(_, granted)| *granted == officer)
            .map(|(blueprint, _)| *blueprint)
    }

    #[must_use]
    pub fn blueprint_successor(&self, blueprint: i32) -> Option<i32> {
        self.blueprint_successors
            .iter()
            .find(|(pred, _)| *pred == blueprint)
            .map(|(_, succ)| *succ)
    }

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

    #[must_use]
    pub fn is_mobility_equipment(&self, equipment_id: i32) -> bool {
        self.bindings.mobility_equipments.contains(&equipment_id)
    }

    #[must_use]
    pub fn is_mobility_tech_for(&self, tech_id: i32, unit_type_name: &str) -> bool {
        self.bindings
            .mobility_techs
            .iter()
            .any(|(id, unit)| *id == tech_id && unit == unit_type_name)
    }

    #[must_use]
    pub fn is_mobility_variant_for(&self, variant_id: i32, unit_type_name: &str) -> bool {
        self.bindings
            .mobility_variants
            .iter()
            .any(|(id, unit)| *id == variant_id && unit == unit_type_name)
    }

    #[must_use]
    pub fn is_redeploy_skill(&self, skill_id: i32) -> bool {
        self.bindings.redeploy_skills.contains(&skill_id)
    }

    #[must_use]
    pub fn is_recovery_skill(&self, skill_id: i32) -> bool {
        self.bindings.recovery_skills.contains(&skill_id)
    }

    #[must_use]
    pub fn is_training_skill(&self, skill_id: i32) -> bool {
        self.bindings.training_skills.contains(&skill_id)
    }

    #[must_use]
    pub fn fight_visible_energy_tower_skills(&self) -> &[i32] {
        &self.bindings.fight_visible_energy_tower_skills
    }

    #[must_use]
    pub fn is_fight_visible_energy_tower_skill(&self, skill_id: i32) -> bool {
        self.bindings
            .fight_visible_energy_tower_skills
            .contains(&skill_id)
    }

    #[must_use]
    pub fn standing_shield_skills(&self) -> &[i32] {
        &self.bindings.standing_shield_skills
    }

    #[must_use]
    pub fn standing_oil_skills(&self) -> &[i32] {
        &self.bindings.standing_oil_skills
    }

    #[must_use]
    pub fn is_standing_shield_skill(&self, skill_id: i32) -> bool {
        self.bindings.standing_shield_skills.contains(&skill_id)
    }

    #[must_use]
    pub fn is_standing_oil_skill(&self, skill_id: i32) -> bool {
        self.bindings.standing_oil_skills.contains(&skill_id)
    }

    // ---- Maps, tactics, skills, experience, reactor damage ----

    #[must_use]
    pub fn is_tower_structure(&self, name: &str) -> bool {
        matches!(
            self.rules.structures.get(name),
            Some(StructureSpec::Tower { .. })
        )
    }

    #[must_use]
    pub fn map(&self, slug: &str) -> Option<&CompiledMap> {
        self.maps.get(slug)
    }

    #[must_use]
    pub fn default_physical_map(&self) -> &str {
        &self.maps.default_physical_map
    }

    #[must_use]
    pub fn physical_map_id_for_slug(&self, map_slug: &str) -> Option<i32> {
        self.maps.physical_map_id_for_slug(map_slug)
    }

    #[must_use]
    pub fn is_standing_shield_skill_name(&self, type_name: &str) -> bool {
        self.rules
            .tactics
            .get(type_name)
            .is_some_and(crate::pack_rules::TacticSpec::is_standing_shield)
    }

    #[must_use]
    pub fn is_standing_oil_skill_name(&self, type_name: &str) -> bool {
        self.rules
            .tactics
            .get(type_name)
            .is_some_and(crate::pack_rules::TacticSpec::is_recoverable_standing_oil)
    }

    #[must_use]
    pub fn is_oil_terrain_skill_name(&self, type_name: &str) -> bool {
        self.rules
            .tactics
            .get(type_name)
            .is_some_and(crate::pack_rules::TacticSpec::is_oil_terrain)
    }

    /// Derives grid dimensions and point count for an oil terrain power.
    ///
    /// # Errors
    ///
    /// Returns an error if the power lacks a valid deployment radius or exceeds
    /// the 32-cell grid template limit.
    pub fn oil_power_spec(&self, type_name: &str) -> Result<Option<OilTacticSpec>, String> {
        let Some(power) = self.rules.tactics.get(type_name) else {
            return Ok(None);
        };
        let TacticEffectSpec::Terrain {
            kind: TerrainKind::Oil,
            count,
            rounds,
            ..
        } = &power.effect
        else {
            return Ok(None);
        };
        let deploy = power
            .deployment
            .ok_or_else(|| format!("oil power {type_name:?} is missing deployment"))?;
        let radius_metres = deploy.shape.sub_radius_metres();
        if radius_metres <= 0 {
            return Err(format!("oil power {type_name:?} radius must be > 0"));
        }
        let tpl = circle_grid_template(int_to_q32(radius_metres))
            .map_err(|e| format!("oil power {type_name:?}: {e}"))?;
        Ok(Some(OilTacticSpec {
            count: *count,
            radius_metres,
            grid_size_x: tpl.size.0,
            grid_size_y: tpl.size.1,
            rounds: *rounds,
            recoverable: power.is_recoverable_standing_oil(),
        }))
    }

    #[must_use]
    pub fn is_waypoint_skill_name(&self, type_name: &str) -> bool {
        matches!(
            self.rules.tactics.get(type_name).map(|p| &p.effect),
            Some(TacticEffectSpec::Waypoint)
        )
    }

    #[must_use]
    pub fn resolve_unit_skill_slots<S: std::hash::BuildHasher>(
        &self,
        unit_slug: &str,
        researched_techs: &HashSet<i32, S>,
    ) -> Vec<ResolvedSkillSlot<'_>> {
        resolve_unit_skill_slots(&self.rules, &self.ids, unit_slug, researched_techs)
    }

    #[must_use]
    pub fn buff_id(&self, slug: &str) -> Option<u32> {
        self.ids.buff_id(slug)
    }

    #[must_use]
    pub fn buff_slug(&self, id: u32) -> Option<&str> {
        self.ids.buff_slug(id)
    }

    #[must_use]
    pub const fn emp_buff_ids(&self) -> &BTreeSet<u32> {
        &self.emp_buff_ids
    }

    #[must_use]
    pub fn unit_timeline_profile(&self, unit_slug: &str) -> Option<&UnitTimelineProfile> {
        self.unit_timeline_profiles.get(unit_slug)
    }

    #[must_use]
    pub fn perk_key(&self, id: i32) -> Option<&str> {
        self.names.perks.name(id)
    }

    #[must_use]
    pub fn variant_key(&self, unit_id: i32, variant_id: i32) -> Option<&str> {
        self.names.variants.get(&unit_id)?.name(variant_id)
    }

    #[must_use]
    pub fn variant_owner(&self, variant_id: i32) -> Option<i32> {
        self.names.variant_owners.get(&variant_id).copied()
    }

    #[must_use]
    pub fn variant_ref_key(&self, variant_id: i32) -> Option<&str> {
        self.names
            .variant_owners
            .contains_key(&variant_id)
            .then(|| self.names.officers.name(variant_id))
            .flatten()
    }

    #[must_use]
    pub fn specialist_key(&self, id: i32) -> Option<&str> {
        self.names.officers.name(id)
    }

    #[must_use]
    pub fn power_key(&self, id: i32) -> Option<&str> {
        self.names.commander_skills.name(id)
    }

    #[must_use]
    pub fn equipment_key(&self, id: i32) -> Option<&str> {
        self.names.equipment.name(id)
    }

    #[must_use]
    pub fn technology_key(&self, unit_id: i32, tech_id: i32) -> Option<&str> {
        self.names.technologies.get(&unit_id)?.name(tech_id)
    }

    #[must_use]
    pub fn technology_owner(&self, tech_id: i32) -> Option<i32> {
        self.names.owners.get(&tech_id).copied()
    }

    #[must_use]
    pub fn facility_action_key(&self, id: i32) -> Option<&str> {
        self.names.energy_tower_skills.name(id)
    }

    #[must_use]
    pub fn facility_upgrade_key(&self, id: i32) -> Option<&str> {
        self.names.blueprints.name(id)
    }

    #[must_use]
    pub fn buff_key(&self, id: u32) -> Option<&str> {
        self.ids.buff_slug(id)
    }

    #[must_use]
    pub fn unit_category(&self, type_name: &str) -> Option<Category<'_>> {
        self.unit_categories
            .get(type_name)
            .map(UnitRow::as_category)
    }

    #[must_use]
    pub fn experience_full(&self, type_name: &str, level: i32) -> Option<i32> {
        let max_level = self.unit_max_level(type_name)?;
        self.experience.full(type_name, level, max_level)
    }

    /// Evaluates one surviving unit's reactor score against this pack.
    ///
    /// # Errors
    ///
    /// Returns an error if the unit type has no score table or requires a level.
    pub fn reactor_damage_score(&self, unit: Survivor) -> Result<i64, String> {
        self.reactor_damage.score(unit)
    }

    #[must_use]
    pub fn reactor_damage_scores(&self, unit_id: u32) -> Option<&[i32]> {
        self.reactor_damage.scores(unit_id)
    }

    /// Static summon schedule and spawn geometry for an airdrop support skill.
    ///
    /// # Errors
    ///
    /// Returns an error if landing ticks fail validation.
    pub fn summon_skill_info(&self, skill_id: i32) -> Result<Option<SummonSkillInfo>, String> {
        self.skill_effects.summon_skill_info(skill_id)
    }
}

fn slug_to_display_label(slug: &str) -> String {
    slug.split('_')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[must_use]
pub fn build_init_order_metadata(rules: &PackRules, ids: &ResolvedIds) -> InitOrderMetadata {
    let mut meta = InitOrderMetadata::default();
    for (unit_slug, unit) in &rules.units {
        let unit_label = slug_to_display_label(unit_slug);
        let mut air_to_ground: Vec<(i32, String)> = Vec::new();
        let mut extra_weapons: Vec<(i32, String)> = Vec::new();

        for (tech_slug, tech) in &unit.technologies {
            let Some(tech_id) = ids.technology_id(unit_slug, tech_slug) else {
                continue;
            };
            let tech_label = slug_to_display_label(tech_slug);
            match tech.init_order {
                Some(TechInitOrder::Cloak) => {
                    meta.cloak_techs.push(InitOrderTech {
                        tech_id,
                        tech_name: tech_label,
                        unit_slug: unit_slug.clone(),
                        unit_label: unit_label.clone(),
                    });
                }
                Some(TechInitOrder::DomainTransition) => match unit.domain {
                    UnitDomain::Ground => {
                        meta.ground_to_air_techs.push(InitOrderTech {
                            tech_id,
                            tech_name: tech_label,
                            unit_slug: unit_slug.clone(),
                            unit_label: unit_label.clone(),
                        });
                    }
                    UnitDomain::Air => {
                        air_to_ground.push((tech_id, tech_label));
                    }
                },
                Some(TechInitOrder::TerrainClear) => {
                    meta.terrain_clear_techs.push(InitOrderTech {
                        tech_id,
                        tech_name: tech_label,
                        unit_slug: unit_slug.clone(),
                        unit_label: unit_label.clone(),
                    });
                }
                Some(TechInitOrder::ExtraWeapon) if unit.domain == UnitDomain::Air => {
                    extra_weapons.push((tech_id, tech_label));
                }
                Some(TechInitOrder::ExtraWeapon) | None => {}
            }
        }

        if unit.domain == UnitDomain::Air {
            for slot in unit.skill_slots.values() {
                if slot.role() == SkillSlotRole::Extra
                    && let SlotUnlock::Tech { tech } = &slot.unlock
                    && let Some(tech_id) = ids.technology_id(unit_slug, tech)
                    && !extra_weapons.iter().any(|(id, _)| *id == tech_id)
                {
                    extra_weapons.push((tech_id, slug_to_display_label(tech)));
                }
            }
        }

        for (land_tech_id, land_tech_name) in &air_to_ground {
            for (extra_weapon_tech_id, extra_weapon_tech_name) in &extra_weapons {
                meta.landed_extra_weapon_pairs.push(LandedExtraWeaponPair {
                    land_tech_id: *land_tech_id,
                    land_tech_name: land_tech_name.clone(),
                    extra_weapon_tech_id: *extra_weapon_tech_id,
                    extra_weapon_tech_name: extra_weapon_tech_name.clone(),
                    unit_slug: unit_slug.clone(),
                    unit_label: unit_label.clone(),
                });
            }
        }
    }
    meta.cloak_techs.sort_by_key(|entry| entry.tech_id);
    meta.ground_to_air_techs.sort_by_key(|entry| entry.tech_id);
    meta.terrain_clear_techs.sort_by_key(|entry| entry.tech_id);
    meta.landed_extra_weapon_pairs
        .sort_by_key(|entry| (entry.land_tech_id, entry.extra_weapon_tech_id));
    meta.air_officers = collect_air_officers(rules, ids);
    meta
}

fn collect_air_officers(rules: &PackRules, ids: &ResolvedIds) -> Vec<(i32, String)> {
    let mut air_officers = Vec::new();
    for (slug, perk) in &rules.perks {
        if perk
            .filter
            .as_ref()
            .is_some_and(|filter| filter.domain == Some(UnitDomain::Air))
            && let Some(&id) = ids.perks.get(slug)
        {
            air_officers.push((id, slug_to_display_label(slug)));
        }
    }
    for (unit_slug, variant_slug, variant) in rules.all_variants() {
        if variant
            .filter
            .as_ref()
            .is_some_and(|filter| filter.domain == Some(UnitDomain::Air))
            && let Some(id) = ids.variant_id(unit_slug, variant_slug)
        {
            air_officers.push((
                id,
                format!(
                    "{} {}",
                    slug_to_display_label(variant_slug),
                    slug_to_display_label(unit_slug)
                ),
            ));
        }
    }
    air_officers.sort_by_key(|(id, _)| *id);
    air_officers
}

type UnitStaticNameMaps = (
    BTreeMap<i32, Named>,
    BTreeMap<i32, i32>,
    BTreeMap<i32, Named>,
    BTreeMap<i32, i32>,
);

fn collect_unit_static_names(
    rules: &PackRules,
    ids: &ResolvedIds,
    deployable_unit_ids: &BTreeMap<String, i32>,
    officers: &mut Named,
) -> Result<UnitStaticNameMaps, String> {
    let mut technologies = BTreeMap::new();
    let mut owners = BTreeMap::new();
    let mut variants = BTreeMap::new();
    let mut variant_owners = BTreeMap::new();
    for (unit_slug, unit) in &rules.units {
        if !unit.technologies.is_empty() {
            let unit_id = deployable_unit_ids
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
        if !unit.variants.is_empty() {
            let unit_id = deployable_unit_ids
                .get(unit_slug)
                .copied()
                .ok_or_else(|| format!("{unit_slug} is not a deployable unit type"))?;
            let mut named = Named::default();
            for variant_slug in unit.variants.keys() {
                let variant_id = ids.variant_id(unit_slug, variant_slug).ok_or_else(|| {
                    format!("missing resolved id for variant {unit_slug}.{variant_slug}")
                })?;
                variant_owners.insert(variant_id, unit_id);
                named.insert(variant_id, variant_slug.clone());
                officers.insert(variant_id, format_variant_ref(unit_slug, variant_slug));
            }
            variants.insert(unit_id, named);
        }
    }
    Ok((technologies, owners, variants, variant_owners))
}
