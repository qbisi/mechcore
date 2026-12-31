//! Mode scenario-to-physical-map binding registry.
//!
//! Maps mode-scoped legacy scenario `map_id` values onto compiled physical maps
//! and optional explicit `[blue_slot, red_slot]` seat assignments, delegating
//! physical 1v1 slot binding to [`mechcore_document::territory::bind_1v1`].

use std::collections::BTreeMap;

use crate::config::ModeConfig;
use mechcore_document::territory::{Standard1v1Map, bind_1v1, resolve_1v1_physical};
use mechcore_modpack::CompiledRules;
use mechcore_modpack::maps::CompiledMap;
use mechcore_modpack::pack_rules::ModeResolvedIds;

/// Registry of mode scenario bindings layered over a pack's physical maps.
#[derive(Clone, Debug)]
pub struct ScenarioMapRegistry {
    /// Default scenario `map_id` for match/state documents that omit `map_id`.
    pub default_map_id: i32,
    /// Scenario ID -> `(physical_map_slug, optional_scenario_slots)` populated
    /// strictly from the active mode's opening scenarios.
    pub scenario_bindings: BTreeMap<i32, (String, Option<[String; 2]>)>,
    /// Cached 1v1 binding for the default scenario map when 1v1-executable.
    pub default_1v1: Option<Standard1v1Map>,
}

impl ScenarioMapRegistry {
    /// Builds a scenario map registry for a concrete mode against `static_rules`.
    ///
    /// # Errors
    ///
    /// Returns an error if any scenario ID or `default_scenario` is missing.
    pub fn from_config(
        static_rules: &CompiledRules,
        mode: &ModeConfig,
        mode_ids: &ModeResolvedIds,
    ) -> Result<Self, String> {
        let mut scenario_bindings = BTreeMap::new();
        for (sc_slug, sc) in &mode.opening.scenarios {
            let &id = mode_ids
                .scenarios
                .get(sc_slug)
                .ok_or_else(|| format!("missing resolved id for scenario {sc_slug:?}"))?;
            let slots = sc
                .slots
                .clone()
                .or_else(|| mode.opening.scenario_defaults.slots.clone());
            scenario_bindings.insert(id, (sc.map.clone(), slots));
        }
        let default_map_id = *mode_ids
            .scenarios
            .get(&mode.opening.default_scenario)
            .ok_or_else(|| {
                format!(
                    "default_scenario {:?} is not listed in scenarios",
                    mode.opening.default_scenario
                )
            })?;

        let mut registry = Self {
            default_map_id,
            scenario_bindings,
            default_1v1: None,
        };
        // Eagerly cache the default 1v1 binding when the default scenario map
        // is 1v1-executable; non-1v1 maps still compile cleanly and fail closed
        // only when 1v1 execution is requested.
        registry.default_1v1 = registry
            .resolve_1v1(static_rules, None)
            .or_else(|_| resolve_1v1_physical(static_rules, None, None))
            .ok();
        Ok(registry)
    }

    /// Resolves a compiled physical map and optional seat assignment for `map_id`.
    ///
    /// # Errors
    ///
    /// Returns an error when `map_id` does not name a configured scenario or
    /// references an unknown physical map.
    pub fn resolve_map_for_id<'a>(
        &'a self,
        static_rules: &'a CompiledRules,
        map_id: Option<i32>,
    ) -> Result<(&'a CompiledMap, Option<&'a [String; 2]>), String> {
        let id = map_id.unwrap_or(self.default_map_id);
        if let Some((slug, slots)) = self.scenario_bindings.get(&id) {
            let map = static_rules
                .map(slug)
                .ok_or_else(|| format!("scenario {id} references unknown map {slug:?}"))?;
            return Ok((map, slots.as_ref()));
        }
        Err(format!(
            "map_id {id} is not a configured scenario; known ids are {}",
            self.scenario_bindings
                .keys()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ))
    }

    /// Resolves and binds a physical map to the standard 1v1 executor from an
    /// optional scenario `map_id`.
    ///
    /// # Errors
    ///
    /// Returns an error if `map_id` is unknown or the target map cannot execute
    /// under standard 1v1 rules.
    pub fn resolve_1v1(
        &self,
        static_rules: &CompiledRules,
        map_id: Option<i32>,
    ) -> Result<Standard1v1Map, String> {
        let (map, slots) = self.resolve_map_for_id(static_rules, map_id)?;
        bind_1v1(map, slots)
    }

    /// Returns all mode scenario IDs that reference physical `map_slug`.
    #[must_use]
    pub fn scenario_ids_for_physical_map(&self, map_slug: &str) -> Vec<i32> {
        self.scenario_bindings
            .iter()
            .filter_map(|(&id, (slug, _))| (slug == map_slug).then_some(id))
            .collect()
    }

    /// Returns the cached default 1v1 map binding, or the binding failure reason.
    ///
    /// # Errors
    ///
    /// Returns an error if the default scenario map cannot bind as a standard 1v1 map.
    pub fn require_default_1v1(
        &self,
        static_rules: &CompiledRules,
    ) -> Result<&Standard1v1Map, String> {
        if let Some(ref map) = self.default_1v1 {
            Ok(map)
        } else {
            self.resolve_1v1(static_rules, None).map(|_| unreachable!())
        }
    }
}
