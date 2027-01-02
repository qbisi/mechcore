//! Lower the expanded catalog to the static tables consumed by the simulator.
//! No mode callback or deployment economy participates in this compilation.
use super::{
    CatalogBindings, CombatEffect, Identity, NativeSpace, Object, PerkCatalog, Value, pack,
};
use crate::{ModPack, PackRules};
use serde_json::json;
use std::{collections::BTreeMap, path::Path};

pub struct CombatPack {
    pub catalog: PerkCatalog,
    pub bindings: CatalogBindings,
    pub pack: ModPack,
    levels: BTreeMap<(String, String), usize>,
}

impl CombatPack {
    /// Compile one dependency closure for both deployment and combat.
    /// # Errors
    /// Rejects invalid sources and effects unsupported by the static backend.
    pub fn load(paths: &[impl AsRef<Path>]) -> Result<Self, String> {
        let sources = paths
            .iter()
            .map(|p| pack::PackSource::open(p.as_ref()))
            .collect::<Result<_, _>>()?;
        let src = pack::SourceRules::read(sources)?;
        let catalog = PerkCatalog::compile(src.root)?;
        let bindings = catalog.bind(src.native_ids.as_deref(), src.aliases.clone())?;
        let mut root = catalog.expanded().clone();
        root["modes"] = json!({});
        let mut levels = BTreeMap::new();
        for (owner, unit) in entries(&mut root["units"])? {
            for (name, raw) in take_perks(unit)? {
                let kind = if pinned(&bindings, NativeSpace::Technology, owner, &name) {
                    "technologies"
                } else {
                    "variants"
                };
                let mut lowered = lower(raw)?;
                if kind == "variants" && lowered.get("emp_immune").is_none() {
                    lowered["emp_immune"] = json!(false);
                }
                unit[kind][name] = lowered;
            }
        }
        for (owner, tower) in entries(&mut root["structures"])? {
            if tower["kind"] != "tower" {
                continue;
            }
            let (table, indices) = tower_levels(&catalog, owner, &tower["destroyed_buff"])?;
            tower["levels"] = table;
            entries(tower)?.remove("singleton");
            let buff = entries(&mut tower["destroyed_buff"])?;
            buff.remove("name");
            buff.remove("duration");
            for (name, raw) in take_perks(tower)? {
                if let Some(index) = indices.get(&name) {
                    levels.insert((owner.clone(), name), *index);
                } else {
                    let kind = if pinned(&bindings, NativeSpace::FacilityAction, "global", &name) {
                        "actions"
                    } else {
                        "upgrades"
                    };
                    tower[kind][name] = lower(raw)?;
                }
            }
        }
        for raw in entries(&mut root["perks"])?.values_mut() {
            *raw = lower(raw.take())?;
            if raw.get("supply").is_none() {
                raw["core_hp_delta"] = json!(0);
            }
        }
        for raw in entries(&mut root["equipments"])?.values_mut() {
            *raw = lower(raw.take())?;
            if let Some(price) = entries(raw)?.remove("supply") {
                raw["card"] = json!({"supply":price});
            }
        }
        let rules: PackRules =
            serde_json::from_value(root).map_err(|e| format!("combat tables: {e}"))?;
        rules.validate()?;
        let pack = ModPack::finalize(
            src.manifests.last().ok_or("empty closure")?.clone(),
            src.manifests,
            src.compat_build,
            rules,
            src.native_ids,
            src.aliases,
            false,
        )?;
        Ok(Self {
            catalog,
            bindings,
            pack,
            levels,
        })
    }

    #[must_use]
    pub fn tower_level(&self, scope: &str, name: &str) -> Option<usize> {
        self.levels
            .get(&(scope.to_owned(), name.to_owned()))
            .copied()
    }
}

pub(super) fn pinned(
    bindings: &CatalogBindings,
    space: NativeSpace,
    owner: &str,
    slug: &str,
) -> bool {
    bindings
        .pins(space)
        .any(|(_, id)| matches!(id,Identity::Perk{scope,name} if scope==owner && name==slug))
}
fn entries(value: &mut Value) -> Result<&mut Object, String> {
    value
        .as_object_mut()
        .ok_or_else(|| "expected combat mapping".into())
}
fn take_perks(value: &mut Value) -> Result<Object, String> {
    match entries(value)?.remove("perks") {
        Some(Value::Object(map)) => Ok(map),
        None => Ok(Object::new()),
        _ => Err("invalid perks".into()),
    }
}

fn lower(mut raw: Value) -> Result<Value, String> {
    let fields = entries(&mut raw)?;
    for field in ["template", "scope", "mode_data"] {
        fields.remove(field);
    }
    let mut effects = Vec::new();
    let mut non_unit = false;
    if let Some(Value::Array(list)) = fields.remove("effects") {
        for mut e in list {
            match e["type"].as_str() {
                Some("weapon") => {
                    entries(&mut e)?.remove("type");
                    raw["weapon"] = e;
                    continue;
                }
                Some("deferred") => {
                    raw["deferred"] = json!(true);
                    continue;
                }
                Some("rvo_team_group") => {
                    e = json!({"type":"deployment_trait","trait":"rvo_team_group"});
                }
                Some("flank_modifiers" | "contraption_modifiers") => {
                    non_unit = true;
                    e["type"] = json!("stat_modifiers");
                    if let Some(rate) = entries(&mut e)?.remove("travel_time_rate") {
                        e["flank_travel_time_rate"] = rate;
                    }
                }
                _ => {}
            }
            effects.push(e);
        }
    }
    if non_unit
        && effects.iter().all(|e| {
            [
                "mine_damage_rate",
                "shield_energy_rate",
                "flank_travel_time_rate",
            ]
            .iter()
            .any(|key| e.get(key).is_some())
        })
    {
        raw["filter"] = json!({"non_unit":true});
    }
    raw["effects"] = Value::Array(effects);
    Ok(raw)
}

// Table indices are private to the static simulator. Neither template names
// nor a mode's purchase order define the identity of a fortification.
pub(super) fn tower_levels(
    catalog: &PerkCatalog,
    owner: &str,
    base: &Value,
) -> Result<(Value, BTreeMap<String, usize>), String> {
    let mut rows =
        vec![json!({"life_add":0,"loss_buff":base["name"],"loss_duration":base["duration"]})];
    let mut upgrades = Vec::new();
    for (scope, name, def) in catalog.perks().filter(|(s, _, _)| *s == owner) {
        let (mut life, mut loss) = (None, None);
        for e in &def.effects {
            match e {
                CombatEffect::MaxLifeAdd(n) if life.is_none() => life = Some(*n),
                CombatEffect::DestroyedBuff { name, duration } if loss.is_none() => {
                    loss = Some((name, duration));
                }
                _ => return Err(format!("unsupported tower effect {scope}.{name}")),
            }
        }
        if def.effects.is_empty() {
            continue;
        }
        upgrades.push((
            life.ok_or("missing tower life")?,
            name,
            loss.ok_or("missing tower buff")?,
            def.supply.unwrap_or(0),
        ));
    }
    upgrades.sort_by_key(|v| v.0);
    let mut indices = BTreeMap::new();
    let mut previous = 0;
    for (hp, name, (buff, duration), supply) in upgrades {
        indices.insert(name.to_owned(), rows.len());
        rows.push(json!({"life_add":hp.checked_sub(previous).ok_or("tower life overflow")?,"loss_buff":buff,"loss_duration":duration,"supply":supply}));
        previous = hp;
    }
    Ok((Value::Array(rows), indices))
}
