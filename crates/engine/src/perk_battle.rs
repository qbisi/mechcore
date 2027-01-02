//! Combat-only projection of scoped perks. The static path never initializes a mode.
use crate::{Error, MechEngine};
use mechcore_document::{FightOutcome, Layout, scope_rules};
use mechcore_mode::{ModeCatalog, ModeSnapshot, RoundTransition};
use mechcore_modpack::perks::{CombatEffect, CombatPack, PerkCatalog};
use serde_json::{Value, json};
use std::{path::Path, sync::atomic::AtomicBool};

#[cfg(test)]
#[path = "perk_battle_tests.rs"]
mod tests;

pub struct PerkBattle {
    source: std::sync::Arc<CombatPack>,
    engine: MechEngine,
}

fn combat(effects: &[CombatEffect], project: bool, name: &str) -> Result<bool, String> {
    if !project {
        if effects.is_empty() {
            return Err(format!("mode-only definition {name}"));
        }
        for e in effects {
            if let CombatEffect::Deferred(reason) = e {
                return Err(format!("deferred {name}: {reason}"));
            }
        }
    }
    Ok(!effects.is_empty())
}

fn filter_side(catalog: &PerkCatalog, side: &mut Value, project: bool) -> Result<Value, String> {
    let obj = side.as_object_mut().ok_or("expected combat side")?;
    let mut groups = json!({});
    if let Some(raw) = obj.remove("perks") {
        for (scope, items) in raw.as_object().ok_or("expected scoped perks")? {
            let mut kept = Vec::new();
            if !catalog.perks().any(|(s, _, _)| s == scope) {
                return Err(format!("unknown scope {scope}"));
            }
            for item in items.as_array().ok_or("expected perk list")? {
                let name = item.as_str().ok_or("invalid perk")?;
                let def = catalog
                    .perk(scope, name)
                    .ok_or_else(|| format!("unknown perk {scope}.{name}"))?;
                if combat(&def.effects, project, name)? {
                    kept.push(name);
                }
            }
            if !kept.is_empty() {
                groups[scope] = json!(kept);
            }
        }
    }
    if let Some(items) = obj.get_mut("units") {
        let units = items.as_array_mut().ok_or("expected units")?;
        if project {
            units.retain(|u| u["recovered"] != true);
        }
        for u in units {
            let fields = u.as_object_mut().ok_or("expected formation")?;
            if project {
                fields.remove("value");
                fields.remove("recovered");
            }
            if let Some(raw) = fields.remove("equipments") {
                let mut worn = Vec::new();
                for item in raw.as_array().ok_or("expected equipment list")? {
                    let name = item.as_str().ok_or("invalid equipment")?;
                    let def = catalog
                        .equipment(name)
                        .ok_or_else(|| format!("unknown equipment {name}"))?;
                    if combat(&def.effects, project, name)? {
                        worn.push(name);
                    }
                }
                if !worn.is_empty() {
                    fields.insert("equipments".into(), json!(worn));
                }
            }
        }
    }
    Ok(groups)
}

impl PerkBattle {
    /// # Errors
    /// Returns a source or simulator compilation error.
    pub fn load(paths: &[impl AsRef<Path>]) -> Result<Self, Error> {
        let pack = mechcore_modpack::ModPack::load_closure(paths).map_err(Error::refused)?;
        let engine = MechEngine::from_pack(&pack)?;
        let source = engine
            .rules()
            .combat
            .clone()
            .ok_or_else(|| Error::refused("expected scoped rules"))?;
        Ok(Self { source, engine })
    }

    /// # Errors
    /// Returns a script compilation or registration error.
    pub fn mode(&self, slug: &str) -> Result<ModeCatalog, String> {
        ModeCatalog::compile(&self.source.catalog, &self.source.bindings, slug)
            .map_err(|e| format!("{e:#}"))
    }

    /// # Errors
    /// Rejects incomplete deployment, unknown identities or missing map bindings.
    pub fn project(
        &self,
        mode: &ModeCatalog,
        state: &ModeSnapshot,
    ) -> Result<Option<Value>, String> {
        let Some(slug) = mode.battle_map(state).map_err(|e| format!("{e:#}"))? else {
            return Ok(None);
        };
        let map = self
            .engine
            .rules()
            .map(&slug)
            .ok_or("unknown physical map")?;
        if state.board()["map"] != slug
            || map.slots.len() != 2
            || !["blue", "red"].iter().all(|s| map.slots.contains_key(*s))
        {
            return Err("deployment map or slots do not match".into());
        }
        let board = state.board();
        let mut layout = json!({"kind":"layout","round":board["round"],"map":slug});
        for (key, target) in [("build", "game_build"), ("seed", "seed")] {
            if let Some(v) = board.get(key) {
                layout[target] = v.clone();
            }
        }
        for slot in ["blue", "red"] {
            let mut side = json!({});
            for key in ["units", "tactics", "constructions", "contraptions", "perks"] {
                if let Some(v) = board[slot].get(key) {
                    side[key] = v.clone();
                }
            }
            let groups = filter_side(&self.source.catalog, &mut side, true)?;
            if groups != json!({}) {
                side["perks"] = groups;
            }
            side.as_object_mut()
                .ok_or("invalid side")?
                .retain(|_, v| !v.as_array().is_some_and(Vec::is_empty));
            layout[slot] = side;
        }
        Ok(Some(layout))
    }

    /// Run combat if requested by the mode, then settle from the same snapshot.
    /// # Errors
    /// A failed projection, simulation or settlement publishes no continuation.
    pub fn advance(
        &self,
        mode: &ModeCatalog,
        state: &ModeSnapshot,
        cancel: &AtomicBool,
    ) -> Result<BattleTransition, Error> {
        let battle = self
            .project(mode, state)
            .map_err(Error::refused)?
            .map(|layout| {
                self.simulate(layout.clone(), cancel)
                    .map(|report| (layout, report))
            })
            .transpose()?;
        let outcome = battle
            .as_ref()
            .map(|(_, r)| serde_json::to_value(&r.outcome))
            .transpose()
            .map_err(|e| Error::failed(e.to_string()))?
            .unwrap_or_default();
        let next = mode
            .settle_round(state, &outcome)
            .map_err(|e| Error::refused(format!("{e:#}")))?;
        Ok(BattleTransition { battle, next })
    }

    /// Compile a standalone scoped Layout into the simulator's static placement tables.
    /// # Errors
    /// Rejects invalid placements, legacy fields and unsupported activations.
    pub fn compile(&self, mut doc: Value) -> Result<Layout, String> {
        let rules = self.engine.rules();
        if doc.get("structure_levels").is_some() {
            return Err("unexpected structure_levels".into());
        }
        let slug = doc
            .get("map")
            .map_or(Ok(rules.default_physical_map()), |m| {
                m.as_str().ok_or("invalid map")
            })?;
        let map = rules.map(slug).ok_or("unknown physical map")?;
        let mut levels = json!({});
        if doc["kind"] != "layout" || doc.get("sides").is_some() {
            return Err("expected layout with top-level slots".into());
        }
        let mut sides = json!({});
        for slot in map.slots.keys() {
            sides[slot] = doc
                .as_object_mut()
                .and_then(|obj| obj.remove(slot))
                .ok_or_else(|| format!("missing slot {slot}"))?;
            let side = &mut sides[slot];
            if side.is_object() && side.get("team").is_none() {
                side["team"] = json!(slot);
            }
            if ["modifiers", "techs", "variants"]
                .iter()
                .any(|k| side.get(k).is_some())
            {
                return Err("expected scoped perks".into());
            }
            let groups = filter_side(&self.source.catalog, side, false)?;
            if side.get("units").is_none() {
                side["units"] = json!([]);
            }
            for (scope, items) in groups.as_object().ok_or("expected groups")? {
                if scope == "global" {
                    side["modifiers"] = items.clone();
                    continue;
                }
                for item in items.as_array().ok_or("expected list")? {
                    let name = item.as_str().ok_or("invalid perk")?;
                    if let Some(level) = self.source.tower_level(scope, name) {
                        let mut found = false;
                        for s in map
                            .structures
                            .iter()
                            .filter(|s| s.slot == *slot && s.structure_type == *scope)
                        {
                            if levels.get(&s.id).is_some() {
                                return Err(format!("multiple fortifications for {scope}"));
                            }
                            levels[&s.id] = json!(level);
                            found = true;
                        }
                        if !found {
                            return Err(format!("missing {scope} on {slot}"));
                        }
                    } else {
                        let kind = if rules
                            .rules
                            .units
                            .get(scope)
                            .is_some_and(|u| u.technologies.contains_key(name))
                        {
                            "techs"
                        } else {
                            "variants"
                        };
                        let group = &mut side[kind][scope];
                        if group.is_null() {
                            *group = json!([]);
                        }
                        group
                            .as_array_mut()
                            .ok_or("invalid group")?
                            .push(item.clone());
                    }
                }
            }
        }
        doc["sides"] = sides;
        doc["structure_levels"] = levels;
        let layout: Layout = mechcore_document::scope_rules(rules, || serde_json::from_value(doc))
            .map_err(|e| e.to_string())?;
        mechcore_document::compile_layout_with(rules, layout.clone())?;
        Ok(layout)
    }

    /// Run a standalone battle. Outcome ordinals address the original layout,
    /// even when canonical Fight ordering sorts standing objects differently.
    /// # Errors
    /// Returns a placement, simulation, cancellation or evidence error.
    pub fn simulate(&self, doc: Value, cancel: &AtomicBool) -> Result<BattleReport, Error> {
        let layout = self.compile(doc).map_err(Error::refused)?;
        let options = crate::simulate::SimulationOptions::default()
            .with_cancel(cancel)
            .allow_generated_seed();
        let rules = self.engine.rules();
        let normalized = scope_rules(rules, || layout.clone().normalized());
        let fight = self.engine.simulate_fight(&normalized, &options, true)?;
        scope_rules(rules, || {
            let expanded = fight.outcome_for(&layout).map_err(Error::failed)?;
            let seed = fight.seed;
            let trajectory = fight
                .trajectory
                .clone()
                .ok_or_else(|| Error::failed("missing trajectory"))?;
            let outcome = fight
                .into_compact()
                .outcome_for(&layout)
                .map_err(Error::failed)?;
            Ok(BattleReport {
                seed,
                ticks: trajectory.ticks,
                hash: trajectory.hash,
                outcome,
                expanded,
            })
        })
    }
}

/// Both views derive from the same stream of combat evidence.
#[derive(serde::Serialize)]
pub struct BattleReport {
    pub seed: i32,
    pub ticks: u32,
    pub hash: mechcore_document::FightHash,
    pub outcome: FightOutcome,
    pub expanded: FightOutcome,
}

pub struct BattleTransition {
    pub battle: Option<(Value, BattleReport)>,
    pub next: RoundTransition,
}
