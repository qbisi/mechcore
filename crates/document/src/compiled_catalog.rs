//! Unified compiled catalog for one game build.
//!
//! All build-static document tables, entity specs, semantic bindings, and
//! presentation metadata live in [`CompiledCatalog`] rather than in scattered
//! process-wide singletons or hardcoded Rust constants.
//!
//! Callers with explicit catalog handles query `&CompiledCatalog` directly.
//! Serde hooks and free-function facades resolve against the active
//! thread-local scope established by [`CompiledCatalog::scope`], falling back
//! to [`CompiledCatalog::embedded`] when no scope is active.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

pub use crate::build_catalog::SemanticBindings;
use crate::build_catalog::{
    BattleSkillMapRuleSpec, BattleSkillShapeSpec, BuildCatalog, CommanderSkillEffectSpec,
    ContraptionSpec,
};
use crate::catalog::{BattleSkillMapRule, BattleSkillShape, BattleSkillSpec, NativeFormation};
use crate::compile::EquipmentRow;
use crate::economy::Economy;
use crate::layout::{MAX_TOWER_STRENGTHEN_LEVEL, Position, TOWER_COUNT};
use crate::names::{Names, TechLoadoutCatalog};
use crate::opening::Setup as OpeningSetup;
use crate::reactor_damage::Table as ReactorDamageTable;
use crate::reinforcement::Config as ReinforcementConfig;
use crate::skill_effects::EffectsTable as SkillEffectsTable;
use crate::targets::{Category, UnitRow};
use crate::territory::{MapDefaults, Territory};

thread_local! {
    static SCOPED_CATALOGS: RefCell<Vec<Arc<CompiledCatalog>>> = const { RefCell::new(Vec::new()) };
}

struct ScopeGuard;

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        SCOPED_CATALOGS.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

/// Burrowing transition timings for an underground unit type, in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UnitUndergroundTiming {
    pub enter: f64,
    pub exit: f64,
    pub exit_keep: f64,
    pub attack_range: f64,
}

/// Build-static identity and deployment geometry for a unit type.
#[derive(Clone, Debug, PartialEq)]
pub struct UnitCatalogEntry {
    pub id: i32,
    pub name: String,
    pub deployable: bool,
    pub footprint: Option<(i64, i64)>,
    pub members: u32,
    pub research_limit: usize,
    pub underground: Option<UnitUndergroundTiming>,
}

/// Build-static identity and deployment geometry for a construction type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConstructionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub footprint: Option<(i64, i64)>,
    pub count: u32,
    pub segment_offsets: Vec<i64>,
}

/// Build-static identity and deployment geometry for a contraption type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContraptionCatalogEntry {
    pub id: i32,
    pub name: String,
    pub footprint: Option<(i64, i64)>,
}

/// Fixed side tower metadata in canonical document order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerLocalPosition {
    pub name: String,
    pub index: i32,
    pub position: Position,
}

/// Static tower geometry and limits for a build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TowerCatalog {
    pub footprint: (i64, i64),
    pub local_positions: Vec<TowerLocalPosition>,
    pub count: usize,
    pub max_strengthen_level: i32,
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

/// Shape of a committed commander skill deployment preview.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkillPresentationGeometry {
    Line,
    Circle,
    Path,
}

/// Presentation timing and radius (in raw Q32.32 units) for one battle skill.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SkillPresentation {
    pub id: i32,
    pub geometry: SkillPresentationGeometry,
    pub radius_q32: i64,
    pub start_time_q32: i64,
    pub interval_time_q32: i64,
    pub count: u32,
}

/// Complete compiled static catalog for one game build.
pub struct CompiledCatalog {
    pub raw: Arc<BuildCatalog>,
    pub build: String,
    pub units: BTreeMap<String, UnitCatalogEntry>,
    units_by_id: BTreeMap<i32, String>,
    pub constructions: BTreeMap<String, ConstructionCatalogEntry>,
    constructions_by_id: BTreeMap<i32, String>,
    pub contraptions: BTreeMap<String, ContraptionCatalogEntry>,
    contraptions_by_id: BTreeMap<i32, String>,
    battle_skills: BTreeMap<String, BattleSkillSpec>,
    battle_skills_by_id: BTreeMap<i32, String>,
    pub towers: TowerCatalog,
    pub bindings: SemanticBindings,
    pub(crate) names: Names,
    pub(crate) loadout: TechLoadoutCatalog,
    pub economy: Economy,
    pub(crate) opening: OpeningSetup,
    pub(crate) reinforcement: ReinforcementConfig,
    pub(crate) territory: MapDefaults,
    pub(crate) experience: BTreeMap<String, Vec<i32>>,
    pub(crate) reactor_damage: ReactorDamageTable,
    pub(crate) skill_effects: SkillEffectsTable,
    pub(crate) equipment_targets: Vec<EquipmentRow>,
    pub(crate) unit_categories: BTreeMap<String, UnitRow>,
    pub tower_cards: TowerCardCatalog,
    pub skill_presentations: BTreeMap<String, SkillPresentation>,
    pub exit_time_rates: BTreeMap<i32, (String, f64)>,
}

impl fmt::Debug for CompiledCatalog {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompiledCatalog")
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}

impl CompiledCatalog {
    /// Returns the default embedded build's compiled catalog via [`crate::CatalogRegistry`].
    ///
    /// # Errors
    ///
    /// Returns an error if any embedded configuration table fails to parse or validate.
    pub fn embedded() -> Result<&'static Arc<Self>, String> {
        crate::CatalogRegistry::embedded()?.default_catalog()
    }

    /// Returns the innermost active thread-local scoped catalog, if a scope is active.
    #[must_use]
    pub fn active() -> Option<Arc<Self>> {
        SCOPED_CATALOGS.with(|stack| stack.borrow().last().cloned())
    }

    /// Returns the currently scoped catalog on this thread, or the embedded default.
    ///
    /// # Panics
    ///
    /// Panics if no scope is active and the embedded catalog fails to load.
    #[must_use]
    pub fn current() -> Arc<Self> {
        Self::active().unwrap_or_else(|| {
            Arc::clone(
                Self::embedded()
                    .unwrap_or_else(|error| panic!("embedded compiled catalog failed: {error}")),
            )
        })
    }

    /// Runs `f` with a shared reference to the currently active catalog on this thread.
    ///
    /// # Panics
    ///
    /// Panics if no scope is active and the embedded catalog fails to load.
    pub fn with_current<R>(f: impl FnOnce(&Self) -> R) -> R {
        if let Some(catalog) = Self::active() {
            f(&catalog)
        } else {
            let catalog = Self::embedded()
                .unwrap_or_else(|error| panic!("embedded compiled catalog failed: {error}"));
            f(catalog)
        }
    }

    /// Fallible variant of [`Self::with_current`].
    ///
    /// # Errors
    ///
    /// Returns an error if the embedded catalog fails to load or if `f` returns an error.
    pub fn try_with_current<R>(f: impl FnOnce(&Self) -> Result<R, String>) -> Result<R, String> {
        if let Some(catalog) = Self::active() {
            f(&catalog)
        } else {
            let catalog = Self::embedded()?;
            f(catalog)
        }
    }

    /// Installs `self` as the active catalog on the current thread for the duration of `f`.
    ///
    /// Nested scopes are supported and restored automatically even if `f` unwinds.
    pub fn scope<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        SCOPED_CATALOGS.with(|stack| {
            stack.borrow_mut().push(Arc::clone(self));
        });
        let _guard = ScopeGuard;
        f()
    }

    /// Runs `f` with `self` active on this thread, skipping redundant stack push when
    /// `self` is already the innermost active catalog.
    pub fn scope_if_needed<R>(self: &Arc<Self>, f: impl FnOnce() -> R) -> R {
        let already_active = SCOPED_CATALOGS.with(|stack| {
            stack
                .borrow()
                .last()
                .is_some_and(|active| Arc::ptr_eq(active, self))
        });
        if already_active { f() } else { self.scope(f) }
    }

    /// Builds a fresh [`CompiledCatalog`] from the build's embedded JSON catalog.
    ///
    /// # Errors
    ///
    /// Returns an error if the embedded catalog fails to parse or fails cross-table validation.
    pub fn load_embedded() -> Result<Self, String> {
        let raw = Arc::new(BuildCatalog::embedded()?);
        Self::from_build_catalog(raw)
    }

    /// Compiles a [`CompiledCatalog`] from a parsed [`BuildCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error if any section of `raw` fails cross-table validation.
    #[allow(clippy::too_many_lines)]
    pub fn from_build_catalog(raw: Arc<BuildCatalog>) -> Result<Self, String> {
        let build = raw.build.clone();

        // 1. Units (deployable + spawned-only).
        let mut units = BTreeMap::new();
        let mut units_by_id = BTreeMap::new();
        for (name, spec) in &raw.units {
            let id = i32::try_from(spec.id)
                .map_err(|_| format!("unit {name} id {} overflows i32", spec.id))?;
            let footprint = spec.footprint.map(|fp| (fp.width, fp.depth));
            let underground = spec.underground.map(|u| UnitUndergroundTiming {
                enter: u.enter,
                exit: u.exit,
                exit_keep: u.exit_keep,
                attack_range: u.attack_range,
            });
            units_by_id.insert(id, name.clone());
            units.insert(
                name.clone(),
                UnitCatalogEntry {
                    id,
                    name: name.clone(),
                    deployable: spec.deployable,
                    footprint,
                    members: spec.formation.members,
                    research_limit: spec.research_limit,
                    underground,
                },
            );
        }

        // 2. Constructions.
        let mut constructions = BTreeMap::new();
        let mut constructions_by_id = BTreeMap::new();
        for (name, spec) in &raw.constructions {
            let count = u32::try_from(spec.row.count)
                .map_err(|_| format!("construction {name} count {} is negative", spec.row.count))?;
            constructions_by_id.insert(spec.row.id, name.clone());
            constructions.insert(
                name.clone(),
                ConstructionCatalogEntry {
                    id: spec.row.id,
                    name: name.clone(),
                    footprint: Some((spec.footprint.width, spec.footprint.depth)),
                    count,
                    segment_offsets: spec.segment_offsets.clone(),
                },
            );
        }

        // 3. Contraptions.
        let mut contraptions = BTreeMap::new();
        let mut contraptions_by_id = BTreeMap::new();
        for (name, spec) in &raw.contraptions {
            let (id, footprint) = match spec {
                ContraptionSpec::Shield { id, footprint, .. }
                | ContraptionSpec::Missile { id, footprint, .. }
                | ContraptionSpec::Interceptor { id, footprint, .. } => {
                    (*id, footprint.map(|fp| (fp.width, fp.depth)))
                }
            };
            contraptions_by_id.insert(id, name.clone());
            contraptions.insert(
                name.clone(),
                ContraptionCatalogEntry {
                    id,
                    name: name.clone(),
                    footprint,
                },
            );
        }

        // 4. Battle skills & player presentation geometry.
        let mut battle_skills = BTreeMap::new();
        let mut battle_skills_by_id = BTreeMap::new();
        let mut skill_presentations = BTreeMap::new();
        for (name, skill) in &raw.commander_skills {
            let Some(deploy) = skill.deployment else {
                continue;
            };
            let shape = match deploy.shape {
                BattleSkillShapeSpec::Circle { radius } => BattleSkillShape::Circle { radius },
                BattleSkillShapeSpec::RandomCircle {
                    outer_radius,
                    radius,
                } => BattleSkillShape::RandomCircle {
                    outer_radius,
                    radius,
                },
                BattleSkillShapeSpec::Line { width } => BattleSkillShape::Line { width },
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
                commander_skill_id: skill.id,
                positions: deploy.positions,
                shape,
                map_rule,
                tower_exclusion_radius: deploy.tower_exclusion_radius,
            };
            battle_skills_by_id.insert(skill.id, name.clone());
            battle_skills.insert(name.clone(), spec);

            let geometry = match shape {
                BattleSkillShape::Line { .. } => SkillPresentationGeometry::Line,
                BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                    SkillPresentationGeometry::Circle
                }
                BattleSkillShape::Path { .. } => SkillPresentationGeometry::Path,
            };
            let presentation = match &skill.effect {
                CommanderSkillEffectSpec::Terrain {
                    start_time,
                    sub_effect_interval_time,
                    sub_effect_count,
                    sub_effect_range,
                    ..
                } => Some(SkillPresentation {
                    id: skill.id,
                    geometry,
                    radius_q32: *sub_effect_range,
                    start_time_q32: *start_time,
                    interval_time_q32: *sub_effect_interval_time,
                    count: *sub_effect_count,
                }),
                CommanderSkillEffectSpec::Damage {
                    effect_range,
                    start_time,
                    sub_effect_interval_time,
                    sub_effect_count,
                    sub_effect_range,
                    ..
                } => {
                    let radius = match shape {
                        BattleSkillShape::Line { .. } | BattleSkillShape::Path { .. } => {
                            *sub_effect_range
                        }
                        BattleSkillShape::Circle { .. } | BattleSkillShape::RandomCircle { .. } => {
                            *effect_range
                        }
                    };
                    Some(SkillPresentation {
                        id: skill.id,
                        geometry,
                        radius_q32: radius,
                        start_time_q32: *start_time,
                        interval_time_q32: *sub_effect_interval_time,
                        count: *sub_effect_count,
                    })
                }
                CommanderSkillEffectSpec::Support {
                    start_time,
                    effect_range,
                    ..
                } => Some(SkillPresentation {
                    id: skill.id,
                    geometry,
                    radius_q32: *effect_range,
                    // CS_SupportUnit.GetCountDownEffectLifeTime adds APPEAR_DURATION (1s = 1 << 32).
                    start_time_q32: *start_time + (1_i64 << 32),
                    interval_time_q32: 0,
                    count: 1,
                }),
                CommanderSkillEffectSpec::Buff {
                    start_time,
                    effect_range,
                    ..
                }
                | CommanderSkillEffectSpec::Shield {
                    start_time,
                    effect_range,
                    ..
                } => Some(SkillPresentation {
                    id: skill.id,
                    geometry,
                    radius_q32: *effect_range,
                    start_time_q32: *start_time,
                    interval_time_q32: 0,
                    count: 1,
                }),
                CommanderSkillEffectSpec::Waypoint { sub_effect_range } => {
                    Some(SkillPresentation {
                        id: skill.id,
                        geometry,
                        radius_q32: *sub_effect_range,
                        start_time_q32: 0,
                        interval_time_q32: 0,
                        count: 1,
                    })
                }
                CommanderSkillEffectSpec::Other { .. } => None,
            };
            if let Some(pres) = presentation {
                skill_presentations.insert(name.clone(), pres);
            }
        }

        // 5. Towers.
        let towers = TowerCatalog {
            footprint: (raw.tower.footprint.width, raw.tower.footprint.depth),
            local_positions: raw
                .tower
                .local_positions
                .iter()
                .map(|pos| TowerLocalPosition {
                    name: pos.name.clone(),
                    index: pos.index,
                    position: pos.position,
                })
                .collect(),
            count: TOWER_COUNT,
            max_strengthen_level: MAX_TOWER_STRENGTHEN_LEVEL,
        };

        // 6. Semantic bindings.
        let bindings = raw.bindings.clone();

        // 7. Sub-tables.
        let economy = Economy::from_build_catalog(&raw)?;
        let deployable_unit_ids: BTreeMap<String, i32> = units
            .values()
            .filter(|entry| entry.deployable)
            .map(|entry| (entry.name.clone(), entry.id))
            .collect();
        let deployable_units_by_id: BTreeMap<i32, String> = units
            .values()
            .filter(|entry| entry.deployable)
            .map(|entry| (entry.id, entry.name.clone()))
            .collect();
        let names = Names::from_build_catalog(&raw, &deployable_unit_ids, &deployable_units_by_id)?;
        let loadout = TechLoadoutCatalog::from_economy(&economy)?;
        let opening = OpeningSetup::from_build_catalog(&raw);
        let reinforcement = ReinforcementConfig::from_build_catalog(&raw);
        let territory = MapDefaults::from_build_catalog(&raw)?;
        let experience = crate::experience::from_build_catalog(&raw)?;
        let reactor_damage = ReactorDamageTable::from_build_catalog(&raw);
        let skill_effects = SkillEffectsTable::from_build_catalog(&raw);
        let equipment_targets = crate::compile::equipment_rows_from_catalog(&raw, &units_by_id);
        let unit_categories = crate::targets::unit_rows_from_catalog(&raw)
            .into_iter()
            .map(|row| (row.type_name.clone(), row))
            .collect();

        // 8. Player presentation tables (sorted by ID to match HUD order).
        let mut energy_tower_cards: Vec<TowerCardChoiceEntry> = raw
            .energy_tower_skills
            .values()
            .map(|row| TowerCardChoiceEntry {
                id: row.id,
                name: row.name.clone(),
                supply: row.supply,
                granted: row.granted,
            })
            .collect();
        energy_tower_cards.sort_by_key(|row| row.id);

        let mut blueprint_cards: Vec<TowerCardChoiceEntry> = raw
            .blueprints
            .values()
            .map(|row| TowerCardChoiceEntry {
                id: row.id,
                name: row.name.clone(),
                supply: row.supply,
                granted: 0,
            })
            .collect();
        blueprint_cards.sort_by_key(|row| row.id);

        let tower_cards = TowerCardCatalog {
            energy_tower_skills: energy_tower_cards,
            blueprints: blueprint_cards,
        };

        #[allow(
            clippy::cast_precision_loss,
            reason = "Q32.32 rate values fit cleanly within f64 mantissa"
        )]
        let mut exit_time_rates = BTreeMap::new();
        for (unit_name, tech_map) in &raw.technologies {
            for tech in tech_map.values() {
                if tech.effect.exit_time_rate != 0 {
                    #[allow(
                        clippy::cast_precision_loss,
                        reason = "Q32.32 rate values fit cleanly within f64 mantissa"
                    )]
                    let rate = (tech.effect.exit_time_rate as f64) / 4_294_967_296.0;
                    exit_time_rates.insert(tech.id, (unit_name.clone(), rate));
                }
            }
        }

        Ok(Self {
            raw,
            build,
            units,
            units_by_id,
            constructions,
            constructions_by_id,
            contraptions,
            contraptions_by_id,
            battle_skills,
            battle_skills_by_id,
            towers,
            bindings,
            names,
            loadout,
            economy,
            opening,
            reinforcement,
            territory,
            experience,
            reactor_damage,
            skill_effects,
            equipment_targets,
            unit_categories,
            tower_cards,
            skill_presentations,
            exit_time_rates,
        })
    }

    // ---- Entity lookups ----

    /// Resolves a deployable unit type ID to its canonical name and deployment footprint.
    #[must_use]
    pub fn unit_type_from_id(&self, id: i32) -> Option<(&str, (i64, i64))> {
        let name = self.units_by_id.get(&id)?;
        let entry = self.units.get(name)?;
        if !entry.deployable {
            return None;
        }
        Some((entry.name.as_str(), entry.footprint?))
    }

    /// Resolves any unit type ID (including spawned-only units) to its canonical name.
    #[must_use]
    pub fn any_unit_name_from_id(&self, id: u32) -> Option<&str> {
        let id = i32::try_from(id).ok()?;
        self.units_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a deployable unit type name to its native unit ID.
    #[must_use]
    pub fn unit_id_from_type(&self, type_name: &str) -> Option<i32> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(entry.id)
    }

    /// Resolves a deployable unit type name to its formation spec.
    #[must_use]
    pub(crate) fn resolve_unit_type(
        &self,
        type_name: &str,
    ) -> Option<crate::catalog::FormationSpec> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(crate::catalog::FormationSpec {
            native: NativeFormation::Unit(entry.id),
            footprint: entry.footprint,
        })
    }

    /// Returns whether `name` identifies any unit type in this build (deployable or spawned).
    #[must_use]
    pub fn is_known_unit_name(&self, name: &str) -> bool {
        self.units.contains_key(name)
    }

    /// Returns static member count per placement for a deployable unit type.
    #[must_use]
    pub fn unit_member_count(&self, type_name: &str) -> Option<u32> {
        let entry = self.units.get(type_name)?;
        entry.deployable.then_some(entry.members)
    }

    /// Returns burrowing timing metadata for an underground unit type, if applicable.
    #[must_use]
    pub fn unit_underground(&self, type_name: &str) -> Option<UnitUndergroundTiming> {
        self.units.get(type_name)?.underground
    }

    /// Resolves a native construction type ID to its canonical name and footprint.
    #[must_use]
    pub fn construction_type_from_id(&self, id: i32) -> Option<(&str, (i64, i64))> {
        let name = self.constructions_by_id.get(&id)?;
        let entry = self.constructions.get(name)?;
        Some((entry.name.as_str(), entry.footprint?))
    }

    /// Resolves a construction type name to its formation spec.
    #[must_use]
    pub(crate) fn resolve_construction_type(
        &self,
        type_name: &str,
    ) -> Option<crate::catalog::FormationSpec> {
        let entry = self.constructions.get(type_name)?;
        Some(crate::catalog::FormationSpec {
            native: NativeFormation::Construction(entry.id),
            footprint: entry.footprint,
        })
    }

    /// Static unrotated deployment footprint `(width, depth)` for a construction type.
    #[must_use]
    pub fn construction_footprint(&self, type_name: &str) -> Option<(i64, i64)> {
        self.constructions.get(type_name)?.footprint
    }

    /// Static segment count per placement for a construction type.
    #[must_use]
    pub fn construction_segment_count(&self, type_name: &str) -> Option<u32> {
        Some(self.constructions.get(type_name)?.count)
    }

    /// World-x segment offsets relative to construction center.
    #[must_use]
    pub fn construction_segment_offsets(&self, type_name: &str) -> Option<&[i64]> {
        Some(
            self.constructions
                .get(type_name)?
                .segment_offsets
                .as_slice(),
        )
    }

    /// Resolves a native contraption type ID to its canonical name.
    #[must_use]
    pub fn contraption_type_from_id(&self, id: i32) -> Option<&str> {
        self.contraptions_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a contraption type name to its formation spec.
    #[must_use]
    pub(crate) fn resolve_contraption_type(
        &self,
        type_name: &str,
    ) -> Option<crate::catalog::FormationSpec> {
        let entry = self.contraptions.get(type_name)?;
        Some(crate::catalog::FormationSpec {
            native: NativeFormation::Contraption(entry.id),
            footprint: entry.footprint,
        })
    }

    /// Static unrotated deployment footprint `(width, depth)` for a contraption type, if any.
    #[must_use]
    pub fn contraption_footprint(&self, type_name: &str) -> Option<(i64, i64)> {
        self.contraptions.get(type_name)?.footprint
    }

    /// Resolves a native commander-skill ID to its public battle-skill name.
    #[must_use]
    pub fn battle_skill_type_from_id(&self, id: i32) -> Option<&str> {
        self.battle_skills_by_id.get(&id).map(String::as_str)
    }

    /// Resolves a public battle-skill name to its spec.
    #[must_use]
    pub(crate) fn resolve_battle_skill_type(&self, type_name: &str) -> Option<BattleSkillSpec> {
        self.battle_skills.get(type_name).copied()
    }

    /// Resolves a public battle-skill name to its native commander-skill ID.
    #[must_use]
    pub fn battle_skill_id(&self, type_name: &str) -> Option<i32> {
        self.battle_skills
            .get(type_name)
            .map(|spec| spec.commander_skill_id)
    }

    // ---- Semantic bindings ----

    /// Maximum researched technologies for one unit type on one side.
    #[must_use]
    pub fn research_limit(&self, unit_id: i32) -> usize {
        self.units_by_id
            .get(&unit_id)
            .and_then(|name| self.units.get(name))
            .map_or(self.bindings.default_research_limit, |entry| {
                entry.research_limit
            })
    }

    /// The officer a chain blueprint grants.
    #[must_use]
    pub fn chain_officer(&self, blueprint: i32) -> Option<i32> {
        self.bindings
            .chain_blueprints
            .iter()
            .find(|(chain, _)| *chain == blueprint)
            .map(|(_, officer)| *officer)
    }

    /// The chain blueprint that grants an officer.
    #[must_use]
    pub fn chain_blueprint(&self, officer: i32) -> Option<i32> {
        self.bindings
            .chain_blueprints
            .iter()
            .find(|(_, granted)| *granted == officer)
            .map(|(blueprint, _)| *blueprint)
    }

    /// Whether an equipment item grants persistent mobility.
    #[must_use]
    pub fn is_mobility_equipment(&self, equipment_id: i32) -> bool {
        self.bindings.mobility_equipments.contains(&equipment_id)
    }

    /// Whether a technology grants persistent mobility to `unit_type_name`.
    #[must_use]
    pub fn is_mobility_tech_for(&self, tech_id: i32, unit_type_name: &str) -> bool {
        self.bindings
            .mobility_techs
            .iter()
            .any(|(id, unit)| *id == tech_id && unit == unit_type_name)
    }

    /// Whether a technology ID grants persistent mobility to its owner unit.
    #[must_use]
    pub fn is_mobility_tech(&self, tech_id: i32) -> bool {
        self.bindings
            .mobility_techs
            .iter()
            .any(|(id, _)| *id == tech_id)
    }

    /// Whether a commander skill is a redeploy skill.
    #[must_use]
    pub fn is_redeploy_skill(&self, skill_id: i32) -> bool {
        self.bindings.redeploy_skills.contains(&skill_id)
    }

    /// Whether a commander skill is a formation recovery skill.
    #[must_use]
    pub fn is_recovery_skill(&self, skill_id: i32) -> bool {
        self.bindings.recovery_skills.contains(&skill_id)
    }

    /// Whether a commander skill is a formation training skill.
    #[must_use]
    pub fn is_training_skill(&self, skill_id: i32) -> bool {
        self.bindings.training_skills.contains(&skill_id)
    }

    /// Whether an energy tower skill grants an extra unit buy this round.
    #[must_use]
    pub fn is_mass_recruit_skill(&self, skill_id: i32) -> bool {
        self.bindings.mass_recruit_skills.contains(&skill_id)
    }

    /// Whether an officer grants a persistent extra unit buy each round.
    #[must_use]
    pub fn is_extra_deployment_officer(&self, officer_id: i32) -> bool {
        self.bindings
            .extra_deployment_officers
            .contains(&officer_id)
    }

    /// Whether an energy tower skill has combat-visible effects.
    #[must_use]
    pub fn is_fight_visible_energy_tower_skill(&self, skill_id: i32) -> bool {
        self.bindings
            .fight_visible_energy_tower_skills
            .contains(&skill_id)
    }

    // ---- Sub-table accessors ----

    /// Standard 1v1 territory geometry.
    #[must_use]
    pub const fn territory(&self) -> &Territory {
        &self.territory.territory
    }

    /// Unit target category used by `IsEffectTarget` checks.
    #[must_use]
    pub fn unit_category(&self, type_name: &str) -> Option<Category<'_>> {
        self.unit_categories
            .get(type_name)
            .map(UnitRow::as_category)
    }

    /// Experience bar threshold for `(type_name, level)`.
    #[must_use]
    pub fn experience_full(&self, type_name: &str, level: i32) -> Option<i32> {
        if !(1..=crate::experience::MAX_LEVEL).contains(&level) {
            return None;
        }
        let row = self.experience.get(type_name)?;
        let at = usize::try_from(level - 1)
            .ok()?
            .min(row.len().checked_sub(1)?);
        row.get(at).copied()
    }

    /// Lv1..Lv9 per-member reactor damage scores for a unit type ID.
    #[must_use]
    pub fn reactor_scores(&self, unit_id: u32) -> Option<&[i32]> {
        self.reactor_damage.scores(unit_id)
    }

    /// Raw Q32.32 reactor damage multipliers for `(support, rebirth, team_changed)`.
    #[must_use]
    pub const fn reactor_score_rates(&self) -> (i64, i64, i64) {
        self.reactor_damage.score_rates()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_overrides_current_catalog_and_restores_on_exit_and_panic() {
        let embedded_build = CompiledCatalog::with_current(|c| c.build.clone());
        let mut custom = CompiledCatalog::load_embedded().unwrap();
        custom.build = "9.9.9.9.test".to_owned();
        custom.bindings.default_research_limit = 7;
        let custom = Arc::new(custom);

        custom.scope(|| {
            assert_eq!(
                CompiledCatalog::with_current(|c| c.build.clone()),
                "9.9.9.9.test"
            );
            assert_eq!(
                CompiledCatalog::with_current(|c| c.bindings.default_research_limit),
                7
            );
            // Sibling thread stays isolated on the embedded default.
            let sibling_build =
                std::thread::spawn(|| CompiledCatalog::with_current(|c| c.build.clone()))
                    .join()
                    .unwrap();
            assert_eq!(sibling_build, embedded_build);
        });

        assert_eq!(
            CompiledCatalog::with_current(|c| c.build.clone()),
            embedded_build
        );

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            custom.scope(|| {
                assert_eq!(
                    CompiledCatalog::with_current(|c| c.build.clone()),
                    "9.9.9.9.test"
                );
                panic!("simulated unwind inside catalog scope");
            });
        }));
        assert!(panicked.is_err());
        assert_eq!(
            CompiledCatalog::with_current(|c| c.build.clone()),
            embedded_build
        );
    }

    #[test]
    fn compiled_catalog_covers_all_player_presentation_and_semantic_bindings() {
        let catalog = CompiledCatalog::embedded().unwrap();
        assert_eq!(catalog.units.len(), 35);
        assert_eq!(catalog.constructions.len(), 3);
        assert_eq!(catalog.contraptions.len(), 3);
        assert_eq!(catalog.skill_presentations.len(), 22);
        assert!(!catalog.tower_cards.energy_tower_skills.is_empty());
        assert!(!catalog.tower_cards.blueprints.is_empty());
        assert!(catalog.unit_underground("sandworm").is_some());
        assert!(catalog.unit_underground("larva").is_some());
        assert!(!catalog.exit_time_rates.is_empty());
        assert_eq!(catalog.research_limit(17), 6);
        assert_eq!(catalog.research_limit(29), 6);
        assert_eq!(catalog.research_limit(2002), 6);
        assert_eq!(catalog.research_limit(2), 4);
    }
}
