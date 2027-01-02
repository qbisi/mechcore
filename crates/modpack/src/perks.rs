//! Mode-independent scoped perk and equipment compilation.
use crate::{
    BehaviorTemplate, pack,
    pack_rules::UnitFilter,
    skills::{
        AuthorWeaponSpec, SkillSlotSpec, SlotScheduling, expand_unit_weapons, is_valid_skill_slug,
    },
};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

#[path = "perk_bindings.rs"]
mod bindings;
#[path = "perk_combat.rs"]
mod combat;
pub use combat::CombatPack;
#[path = "perk_effects.rs"]
mod effects;
pub use bindings::{CatalogBindings, Identity, NativeSpace};
#[path = "perk_templates.rs"]
mod templates;
use effects::Target;
pub use effects::{CombatEffect, WeaponGroups};
#[cfg(test)]
#[path = "perks_tests.rs"]
mod tests;

type Object = Map<String, Value>;

#[derive(Debug, PartialEq)]
pub struct Definition {
    pub owner: Option<String>,
    pub template: Option<String>,
    pub supply: Option<u32>,
    pub emp_immune: bool,
    pub filter: UnitFilter,
    pub mode_data: Object,
    pub effects: Vec<CombatEffect>,
    /// Only installed while this scoped definition is active.
    pub weapon_slot: Option<SkillSlotSpec>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    template: Option<String>,
    scope: Option<String>,
    supply: Option<u32>,
    #[serde(default)]
    emp_immune: bool,
    #[serde(default)]
    filter: UnitFilter,
    #[serde(default)]
    mode_data: Object,
    #[serde(default)]
    effects: Vec<Value>,
}

/// A validated index over an expanded rule tree. The tree retains author
/// fields needed for lossless export, including absent versus free prices.
#[derive(Debug, PartialEq)]
pub struct PerkCatalog {
    expanded: Value,
    perks: BTreeMap<String, BTreeMap<String, Definition>>,
    equipment: BTreeMap<String, Definition>,
}

struct Context {
    targets: BTreeMap<String, Target>,
    behaviors: BTreeMap<String, BehaviorTemplate>,
    templates: Option<Object>,
}

fn object(value: &Value) -> Result<&Object, String> {
    value.as_object().ok_or_else(|| "expected a mapping".into())
}

impl Context {
    fn register(
        &self,
        catalog: &mut PerkCatalog,
        owner: Option<&str>,
        name: &str,
        raw: &mut Value,
        equipment: bool,
    ) -> Result<(), String> {
        if !is_valid_skill_slug(name) {
            return Err("invalid name".into());
        }
        if equipment {
            if ["scope", "template", "emp_immune"]
                .iter()
                .any(|k| raw.get(k).is_some())
            {
                return Err("invalid equipment metadata".into());
            }
        } else if let Some(tpls) = &self.templates {
            templates::expand(raw, tpls)?;
            if raw["scope"] == "owner" {
                raw["scope"] = Value::from(owner.ok_or("missing owner")?);
            }
        }
        if raw["filter"].get("non_unit").is_some() || object(raw)?.values().any(Value::is_null) {
            return Err("invalid non_unit filter or null field".into());
        }
        let f: Fields = serde_json::from_value(raw.clone()).map_err(|e| e.to_string())?;
        if f.template
            .as_deref()
            .is_some_and(|n| !is_valid_skill_slug(n))
        {
            return Err("invalid template slug".into());
        }
        let scope = f.scope.as_deref().unwrap_or_default();
        let target = if equipment {
            Target::Equipment
        } else {
            *self
                .targets
                .get(scope)
                .ok_or_else(|| format!("unknown scope {scope:?}"))?
        };
        if target == Target::Tower && !f.filter.is_empty() {
            return Err("unit filter on tower".into());
        }
        for unit in &f.filter.units {
            if self.targets.get(unit) != Some(&Target::Unit) {
                return Err(format!("unknown filter unit {unit}"));
            }
        }
        let effects = f
            .effects
            .into_iter()
            .enumerate()
            .map(|(i, v)| {
                effects::compile(v, target, &self.behaviors)
                    .map_err(|e| format!("effects[{i}]: {e}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if effects
            .iter()
            .filter(|e| matches!(e, CombatEffect::Weapon(_)))
            .count()
            > 1
        {
            return Err("duplicate perk weapon slot".into());
        }
        let definition = Definition {
            owner: owner.map(str::to_owned),
            template: f.template,
            supply: f.supply,
            emp_immune: f.emp_immune,
            filter: f.filter,
            mode_data: f.mode_data,
            effects,
            weapon_slot: None,
        };
        let index = if equipment {
            &mut catalog.equipment
        } else {
            catalog.perks.entry(scope.to_owned()).or_default()
        };
        if index.insert(name.to_owned(), definition).is_some() {
            return Err(format!("duplicate identity ({scope}, {name})"));
        }
        Ok(())
    }
}

fn targets(root: &Value) -> Result<BTreeMap<String, Target>, String> {
    let mut result = BTreeMap::from([("global".into(), Target::Global)]);
    let mut singleton = BTreeSet::new();
    let mut names = BTreeSet::new();
    for category in ["units", "structures"] {
        if let Some(entries) = root.get(category) {
            for (name, entity) in object(entries)? {
                if !is_valid_skill_slug(name)
                    || matches!(name.as_str(), "global" | "owner")
                    || !names.insert(name)
                {
                    return Err(format!("reserved or ambiguous scope {name}"));
                }
                let tower = category == "structures" && entity["kind"] == "tower";
                if let Some(flag) = entity.get("singleton") {
                    if !tower || !flag.is_boolean() {
                        return Err(format!("{name}: singleton requires a fixed tower"));
                    }
                    if flag == true {
                        singleton.insert(name.as_str());
                    }
                }
                if category == "units" {
                    result.insert(name.clone(), Target::Unit);
                }
                if tower {
                    result.insert(name.clone(), Target::Tower);
                }
            }
        }
    }
    if let Some(maps) = root.get("maps") {
        for (map, body) in object(maps)? {
            let mut seen = BTreeSet::new();
            if let Some(placements) = body.get("structures") {
                for item in object(placements)?.values() {
                    let kind = item["type"].as_str().ok_or("missing structure type")?;
                    let slot = item["slot"].as_str().ok_or("missing structure slot")?;
                    if singleton.contains(kind) && !seen.insert((slot, kind)) {
                        return Err(format!("{map}: duplicate singleton {kind} in {slot}"));
                    }
                }
            }
        }
    }
    Ok(result)
}

impl PerkCatalog {
    /// Load a dependency-first closure using the pack YAML and archive readers.
    /// # Errors
    /// Rejects source, template, identity or effect errors.
    pub fn load_closure(paths: &[impl AsRef<Path>]) -> Result<Self, String> {
        Self::load_bound(paths).map(|(catalog, _)| catalog)
    }

    /// Load the catalog and its separate native identity and migration tables.
    /// # Errors
    /// Rejects ambiguous or missing binding targets and invalid closures.
    pub fn load_bound(paths: &[impl AsRef<Path>]) -> Result<(Self, CatalogBindings), String> {
        let sources = paths
            .iter()
            .map(|p| pack::PackSource::open(p.as_ref()))
            .collect::<Result<_, _>>()?;
        let source = pack::SourceRules::read(sources)?;
        let catalog = Self::compile(source.root)?;
        let bindings = catalog.bind(source.native_ids.as_deref(), source.aliases)?;
        Ok((catalog, bindings))
    }

    /// Compile an assembled source rule tree.
    /// # Errors
    /// Rejects unresolved templates and invalid catalog definitions.
    pub fn compile(mut root: Value) -> Result<Self, String> {
        let tpls = root
            .get_mut("templates")
            .and_then(Value::as_object_mut)
            .and_then(|t| t.remove("perks"))
            .unwrap_or_else(|| Value::Object(Object::new()));
        let tpls = object(&tpls)?;
        templates::validate(tpls)?;
        pack::expand_rules_templates(&mut root)?;
        Self::build(root, Some(tpls.clone()))
    }

    /// Rebuild indices without interpreting template names as references.
    /// # Errors
    /// Rejects source templates, unexpanded parameters or invalid definitions.
    pub fn reload(root: Value) -> Result<Self, String> {
        if root.get("templates").is_some() {
            return Err("unexpected templates in expanded rules".into());
        }
        Self::build(root, None)
    }

    fn build(mut root: Value, templates: Option<Object>) -> Result<Self, String> {
        object(&root)?;
        let ctx = Context {
            targets: targets(&root)?,
            templates,
            behaviors: root
                .get("behaviors")
                .map(|b| serde_json::from_value(b.clone()))
                .transpose()
                .map_err(|e| e.to_string())?
                .unwrap_or_default(),
        };
        let mut catalog = Self {
            expanded: Value::Null,
            perks: BTreeMap::new(),
            equipment: BTreeMap::new(),
        };
        for category in ["perks", "equipments", "units", "structures"] {
            let Some(entries) = root.get_mut(category) else {
                continue;
            };
            for (name, raw) in entries
                .as_object_mut()
                .ok_or_else(|| format!("invalid {category}"))?
            {
                if matches!(category, "perks" | "equipments") {
                    ctx.register(&mut catalog, None, name, raw, category == "equipments")
                        .map_err(|e| format!("{category}.{name}: {e}"))?;
                    continue;
                }
                if raw.get("template").is_some() {
                    return Err(format!("unexpanded {category}.{name} template"));
                }
                if !raw.is_object()
                    || ["technologies", "variants", "actions", "upgrades", "levels"]
                        .iter()
                        .any(|k| raw.get(k).is_some())
                {
                    return Err(format!("{category}.{name}: expected scoped perk source"));
                }
                if let Some(local) = raw.get_mut("perks") {
                    for (key, val) in local.as_object_mut().ok_or("invalid perks")? {
                        ctx.register(&mut catalog, Some(name), key, val, false)
                            .map_err(|e| format!("{category}.{name}.perks.{key}: {e}"))?;
                    }
                }
            }
        }
        if let Some(units) = root.get("units") {
            for (name, unit) in object(units)? {
                catalog
                    .compile_slots(name, unit)
                    .map_err(|e| format!("units.{name}: {e}"))?;
            }
        }
        catalog.expanded = root;
        Ok(catalog)
    }

    fn compile_slots(&mut self, name: &str, unit: &Value) -> Result<(), String> {
        let main = unit
            .get("main_weapon")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|e| e.to_string())?;
        let mut explicit: BTreeMap<String, AuthorWeaponSpec> = unit
            .get("skill_slots")
            .map(|v| serde_json::from_value(v.clone()))
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        let Some(local) = self.perks.get_mut(name) else {
            return Ok(());
        };
        let mut bindings = Vec::new();
        for (key, definition) in local {
            for effect in &definition.effects {
                if let CombatEffect::Weapon(weapon) = effect {
                    if key == "main"
                        || weapon.unlock.is_some()
                        || weapon.scheduling == Some(SlotScheduling::Primary)
                    {
                        return Err(format!("invalid perk weapon binding {key}"));
                    }
                    if explicit.insert(key.clone(), *weapon.clone()).is_some() {
                        return Err(format!("duplicate weapon slot {key}"));
                    }
                    bindings.push((key, &mut definition.weapon_slot));
                    break;
                }
            }
        }
        let (mut slots, _, _) =
            expand_unit_weapons(main, explicit, BTreeMap::new(), BTreeMap::new())?;
        let mut orders = BTreeSet::new();
        for slot in slots.values() {
            if !orders.insert(slot.order) {
                return Err(format!("duplicate slot order {}", slot.order));
            }
        }
        for (key, dest) in bindings {
            *dest = Some(
                slots
                    .remove(key)
                    .ok_or_else(|| format!("missing weapon slot {key}"))?,
            );
        }
        Ok(())
    }

    #[must_use]
    pub fn expanded(&self) -> &Value {
        &self.expanded
    }
    #[must_use]
    pub fn fingerprint(&self) -> blake3::Hash {
        blake3::hash(self.expanded.to_string().as_bytes())
    }
    #[must_use]
    pub fn perk(&self, scope: &str, name: &str) -> Option<&Definition> {
        self.perks.get(scope)?.get(name)
    }
    #[must_use]
    pub fn equipment(&self, name: &str) -> Option<&Definition> {
        self.equipment.get(name)
    }
    pub fn perks(&self) -> impl Iterator<Item = (&str, &str, &Definition)> {
        self.perks
            .iter()
            .flat_map(|(s, defs)| defs.iter().map(move |(k, v)| (s.as_str(), k.as_str(), v)))
    }
    pub fn equipments(&self) -> impl Iterator<Item = (&str, &Definition)> {
        self.equipment.iter().map(|(k, v)| (k.as_str(), v))
    }
}
