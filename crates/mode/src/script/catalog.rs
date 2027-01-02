//! Frozen rule inputs, transactional script registrations and read-only queries.
use super::Script;
use anyhow::{Context, Result, ensure};
use mechcore_modpack::perks::{CatalogBindings, Identity, NativeSpace, PerkCatalog};
use serde_json::{Value as Json, json};
use starlark::any::ProvidesStaticType;
use starlark::environment::{FrozenModule, Globals, GlobalsBuilder, Module};
use starlark::eval::Evaluator;
use starlark::starlark_module;
use starlark::values::{Value, none::NoneType, structs::AllocStruct};
use starlark::values::{dict::DictRef, list::ListRef, tuple::TupleRef};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[cfg(test)]
#[path = "action_tests.rs"]
mod action_tests;
#[path = "actions.rs"]
mod actions;
#[path = "state.rs"]
mod state;
#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
pub use state::{ModeSnapshot, RoundTransition};
#[path = "stream.rs"]
mod stream;
pub use stream::{MatchRound, MatchStream};

#[derive(ProvidesStaticType, Default)]
struct Draft {
    actions: RefCell<BTreeMap<String, actions::Action>>,
    data: RefCell<BTreeMap<String, Json>>,
    size: Cell<usize>,
}

// Bound the expanded output too: repeated references to the same list in
// Starlark can otherwise expand exponentially during JSON serialization.
fn plain(value: Value, depth: u32, size: &Cell<usize>) -> Result<Json> {
    ensure!(depth < 64, "catalog data nesting limit exceeded");
    let charge = |n: usize| -> Result<()> {
        let next = size.get().saturating_add(n);
        ensure!(next <= 16 * 1024 * 1024, "catalog data limit exceeded");
        size.set(next);
        Ok(())
    };
    charge(std::mem::size_of::<Json>())?;
    if let Some(dict) = DictRef::from_value(value) {
        let mut obj = serde_json::Map::new();
        for (key, item) in dict.iter() {
            let k = key.unpack_str().context("catalog keys must be strings")?;
            charge(k.len())?;
            obj.insert(k.to_owned(), plain(item, depth + 1, size)?);
        }
        return Ok(Json::Object(obj));
    }
    if let Some(items) = ListRef::from_value(value)
        .map(ListRef::content)
        .or_else(|| TupleRef::from_value(value).map(TupleRef::content))
    {
        let mut out = Vec::new();
        for &item in items {
            out.push(plain(item, depth + 1, size)?);
        }
        return Ok(Json::Array(out));
    }
    if let Some(s) = value.unpack_str() {
        charge(s.len())?;
    }
    ensure!(
        value.is_none() || matches!(value.get_type(), "string" | "bool" | "int" | "float"),
        "unsupported catalog value {}",
        value.get_type()
    );
    let result = value.to_json_value()?;
    ensure!(
        value.is_none() || !result.is_null(),
        "non-finite catalog number"
    );
    Ok(result)
}

#[starlark_module]
fn registration(builder: &mut GlobalsBuilder) {
    fn action<'v>(
        name: &str,
        #[starlark(require=named)] fields: Value<'v>,
        #[starlark(require=named)] apply: Value<'v>,
        #[starlark(require=named)] normalize: Option<Value<'v>>,
        eval: &mut Evaluator<'v, '_, '_>,
    ) -> anyhow::Result<NoneType> {
        let tx = eval
            .extra
            .and_then(|x| x.downcast_ref::<Draft>())
            .context("action outside initialize")?;
        ensure!(
            mechcore_modpack::skills::is_valid_skill_slug(name),
            "invalid action name {name:?}"
        );
        let mut actions = tx.actions.try_borrow_mut()?;
        ensure!(!actions.contains_key(name), "duplicate action {name}");
        let any = starlark::typing::Ty::any();
        apply
            .check_callable_with([&any, &any], [], None, None, &any)
            .map_err(starlark::Error::into_anyhow)?;
        let order = DictRef::from_value(fields)
            .context("expected action fields")?
            .iter()
            .map(|(k, _)| {
                k.unpack_str()
                    .map(str::to_owned)
                    .context("expected string field")
            })
            .collect::<Result<_>>()?;
        let spec = actions::Action::compile(
            plain(fields, 0, &tx.size)?,
            order,
            plain(normalize.unwrap_or_else(Value::new_none), 0, &tx.size)?,
            name,
        )?;
        actions.insert(name.into(), spec);
        eval.module().set(&format!("apply_{name}"), apply);
        Ok(NoneType)
    }
    fn register(name: &str, value: Value, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        let tx = eval
            .extra
            .and_then(|x| x.downcast_ref::<Draft>())
            .context("registration outside initialize")?;
        ensure!(
            mechcore_modpack::skills::is_valid_skill_slug(name),
            "invalid registration {name:?}"
        );
        let mut draft = tx.data.try_borrow_mut()?;
        ensure!(!draft.contains_key(name), "duplicate registration {name}");
        draft.insert(
            name.to_owned(),
            plain(value, 0, &tx.size).with_context(|| format!("invalid registration {name}"))?,
        );
        Ok(NoneType)
    }
}

static API: LazyLock<Globals> = LazyLock::new(|| GlobalsBuilder::new().with(registration).build());

fn rules_view(catalog: &PerkCatalog, bindings: &CatalogBindings) -> Result<Json> {
    let root = catalog.expanded();
    let mut rules = json!({"perks":{},"equipments":{},"units":{},"structures":{},"tactics":{},"maps":{},"contraptions":{}});
    for category in [
        "units",
        "structures",
        "tactics",
        "maps",
        "equipments",
        "contraptions",
    ] {
        if let Some(entries) = root[category].as_object() {
            for (name, item) in entries {
                let mut item = item.clone();
                if let Some(obj) = item.as_object_mut() {
                    obj.remove("perks");
                }
                rules[category][name] = item;
            }
        }
    }
    for (scope, name, def) in catalog.perks() {
        let mut raw = match def.owner.as_deref() {
            None => root["perks"][name].clone(),
            Some(owner) => {
                let category = if root["units"].get(owner).is_some() {
                    "units"
                } else {
                    "structures"
                };
                root[category][owner]["perks"][name].clone()
            }
        };
        raw["owner"] = json!(def.owner);
        rules["perks"][scope][name] = raw;
    }
    rules["mode_pins"] = json!(bindings.mode_pins);
    rules["variant_groups"] = json!(bindings.variant_groups);
    for (id, identity) in bindings.pins(NativeSpace::Card) {
        let entry = match identity {
            Identity::Perk { scope, name } => &mut rules["perks"][scope][name],
            Identity::Equipment(name) => &mut rules["equipments"][name],
            Identity::Tactic(name) => &mut rules["tactics"][name],
        };
        ensure!(
            entry.is_object(),
            "card binding belongs to a different rule catalog"
        );
        entry["card_id"] = Json::from(id);
    }
    Ok(rules)
}

/// Initialized script with a private, immutable catalog. No game state is retained.
#[derive(Debug, Clone)]
pub struct ModeCatalog {
    build: Option<String>,
    actions: BTreeMap<String, actions::Action>,
    handlers: Script,
    slug: String,
    script: Script,
    frozen: FrozenModule,
}

impl ModeCatalog {
    /// Run the mode entry point once. All registrations commit together.
    /// # Errors
    /// Rejects missing modules, invalid registrations and initialization failures.
    pub fn compile(catalog: &PerkCatalog, bindings: &CatalogBindings, slug: &str) -> Result<Self> {
        let scripts = &catalog.expanded()["modes"][slug]["scripts"];
        let sources: BTreeMap<String, String> = serde_json::from_value(scripts.clone())
            .with_context(|| format!("missing or invalid mode {slug}"))?;
        Self::initialize(slug, &sources, &rules_view(catalog, bindings)?)
    }

    /// Bind a mode from the same compiled tables used by the simulator.
    /// # Errors
    /// Rejects missing modes or failed initialization.
    pub fn bind(rules: &mechcore_modpack::CompiledRules, slug: &str) -> Result<Self> {
        let mut mode = if let Some(source) = &rules.combat {
            Self::compile(&source.catalog, &source.bindings, slug)?
        } else {
            let mode = rules.rules.modes.get(slug).with_context(|| {
                format!(
                    "missing mode {slug}, available modes: {:?}",
                    rules.rules.modes.keys()
                )
            })?;
            Self::initialize(
                slug,
                &mode.scripts,
                &rules.export_json().map_err(anyhow::Error::msg)?,
            )?
        };
        mode.build = rules.compat_build().map(str::to_owned);
        Ok(mode)
    }

    #[must_use]
    pub fn slug(&self) -> &str {
        &self.slug
    }

    fn initialize(slug: &str, sources: &BTreeMap<String, String>, rules: &Json) -> Result<Self> {
        let script = Script::compile(slug, sources)?;
        let tx = Draft::default();
        let library = actions::library()?;
        let init = script.0.get("initialize")?;
        let frozen = Module::with_temp_heap(|module| {
            let rules_value = module.frozen_heap().alloc(rules).to_value();
            let mut fields = vec![
                ("types", actions::types(&module, &library)?),
                ("rules", rules_value),
            ];
            fields.extend(API.iter().map(|(name, value)| (name, value.to_value())));
            let mut eval = Evaluator::new(&module);
            super::limit(&mut eval)?;
            eval.extra = Some(&tx);
            let value = eval
                .eval_function(
                    module.frozen_heap().alloc(init).to_value(),
                    &[module.heap().alloc(AllocStruct(fields))],
                    &[],
                )
                .map_err(starlark::Error::into_anyhow)?;
            ensure!(value.is_none(), "initialize must return None");
            drop(eval);
            let registrations = serde_json::to_value(&*tx.data.borrow())?;
            module.set("rules", rules_value);
            module.set(
                "catalog",
                module.frozen_heap().alloc(&registrations).to_value(),
            );
            module
                .freeze()
                .map_err(|e| anyhow::anyhow!("freeze catalog: {e:?}"))
        })?;
        Ok(Self {
            build: None,
            script,
            actions: tx.actions.into_inner(),
            handlers: Script(frozen.clone()),
            frozen,
            slug: slug.to_owned(),
        })
    }

    /// Inspect a copy of all registered data.
    /// # Errors
    /// Returns an error if the frozen registry cannot be serialized.
    pub fn registrations(&self) -> Result<Json> {
        self.frozen.get("catalog")?.value().to_json_value()
    }

    /// Evaluate the mode's pure `query(catalog, request)` hook.
    /// # Errors
    /// Rejects script failures, invalid output or resource limit violations.
    pub fn query(&self, request: &Json) -> Result<Json> {
        let frozen = self.frozen.get("catalog")?;
        self.script.invoke(
            "query",
            &(),
            |module| {
                vec![
                    module.frozen_heap().alloc(frozen).to_value(),
                    module.frozen_heap().alloc(request).to_value(),
                ]
            },
            |v| plain(v, 0, &Cell::new(0)),
        )
    }
}
