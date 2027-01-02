//! Pack-local Starlark modules. No loader or mutable state survives a call.
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, ensure};
use mechcore_document::Position;
use starlark::any::ProvidesStaticType;
use starlark::environment::{FrozenModule, Globals, GlobalsBuilder, Module};
use starlark::eval::{Evaluator, ReturnFileLoader};
use starlark::starlark_module;
use starlark::syntax::{AstModule, Dialect};
use starlark::values::Value;
use starlark::values::list_or_tuple::UnpackListOrTuple;
use starlark::values::none::{NoneOr, NoneType};
use starlark::values::structs::AllocStruct;

use crate::config::{
    ModeDraft, OpeningSpecialistSpec, OpeningStructureSpec, ScenarioDefaultsSpec, ScenarioSpec,
    StarterSpec, UnitCardSpec, UnitCostSpec, UnitPoolSpec,
};

pub(crate) mod catalog;
#[cfg(test)]
mod tests;

static BUILTINS: LazyLock<Globals> = LazyLock::new(Globals::standard);
static INITIALIZE: LazyLock<Globals> = LazyLock::new(|| {
    GlobalsBuilder::new()
        .with_namespace("economy", economy_api)
        .with_namespace("opening", opening_api)
        .with_namespace("reinforcements", reinforcements_api)
        .with_namespace("catalog", catalog_api)
        .build()
});

fn init_ns<'v>(name: &str) -> Value<'v> {
    INITIALIZE
        .iter()
        .find(|(key, _)| *key == name)
        .expect("registered initialize namespace")
        .1
        .to_value()
}

fn limit(eval: &mut Evaluator) -> Result<()> {
    eval.set_max_tick_count(1_000_000)?;
    eval.set_max_heap_size(16 * 1024 * 1024)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct Script(FrozenModule);

impl Script {
    pub(crate) fn compile(slug: &str, sources: &BTreeMap<String, String>) -> Result<Self> {
        let mut cache = HashMap::new();
        let root = compile_module(slug, sources, "mode.star", &mut cache, &mut Vec::new())?;
        ensure!(
            cache.len() == sources.len(),
            "unreachable mode scripts: {:?}",
            sources
                .keys()
                .filter(|key| !cache.contains_key(*key))
                .collect::<Vec<_>>()
        );
        Ok(Self(root))
    }

    pub(crate) fn invoke<T>(
        &self,
        hook: &str,
        transaction: &dyn starlark::any::AnyLifetime<'static>,
        args: impl for<'v> FnOnce(&Module<'v>) -> Vec<Value<'v>>,
        read: impl FnOnce(Value) -> Result<T>,
    ) -> Result<T> {
        let function = self.0.get(hook)?;
        Module::with_temp_heap(|module| {
            let mut eval = Evaluator::new(&module);
            limit(&mut eval)?;
            eval.extra = Some(transaction);
            let result = eval
                .eval_function(
                    module.frozen_heap().alloc(function).to_value(),
                    &args(&module),
                    &[],
                )
                .map_err(starlark::Error::into_anyhow)?;
            read(result)
        })
    }

    pub(crate) fn validate_hooks(&self) -> Result<()> {
        use starlark::typing::Ty;
        for (name, arity) in [
            ("initialize", 1),
            ("refresh", 5),
            ("eligible_cards", 4),
            ("on_choose", 3),
        ] {
            let any = Ty::any();
            self.0
                .get(name)?
                .value()
                .check_callable_with(std::iter::repeat_n(&any, arity), [], None, None, &any)
                .map_err(starlark::Error::into_anyhow)
                .with_context(|| format!("invalid hook {name}"))?;
        }
        Ok(())
    }

    // The caller only receives the draft after a successful, void-returning call.
    pub(crate) fn initialize(&self, draft: ModeDraft) -> Result<ModeDraft> {
        let tx = Initialization(RefCell::new(draft));
        self.invoke(
            "initialize",
            &tx,
            |module| {
                let mode = module.heap().alloc(AllocStruct([
                    ("economy", init_ns("economy")),
                    ("opening", init_ns("opening")),
                    ("reinforcements", init_ns("reinforcements")),
                    ("catalog", init_ns("catalog")),
                ]));
                vec![mode]
            },
            |result| {
                ensure!(result.is_none(), "initialize must return None");
                Ok(())
            },
        )?;
        Ok(tx.0.into_inner())
    }
}

fn compile_module(
    slug: &str,
    sources: &BTreeMap<String, String>,
    name: &str,
    cache: &mut HashMap<String, FrozenModule>,
    stack: &mut Vec<String>,
) -> Result<FrozenModule> {
    if let Some(frozen) = cache.get(name) {
        return Ok(frozen.clone());
    }
    ensure!(stack.len() < 32, "mode load depth exceeded at {name}");
    ensure!(
        !stack.iter().any(|s| s == name),
        "cyclic load {stack:?} -> {name}"
    );
    let source = sources
        .get(name)
        .with_context(|| format!("unknown local module {name:?} loaded from {stack:?}"))?;
    let path = format!("modes/{slug}/{name}");
    let ast = AstModule::parse(&path, source.clone(), &Dialect::Standard)
        .map_err(starlark::Error::into_anyhow)?;
    stack.push(name.to_owned());
    let mut imports = HashMap::new();
    for load in ast.loads() {
        let child = compile_module(slug, sources, load.module_id, cache, stack)?;
        imports.insert(load.module_id.to_owned(), child);
    }
    stack.pop();
    let modules = imports.iter().map(|(k, v)| (k.as_str(), v)).collect();
    let loader = ReturnFileLoader { modules: &modules };
    let frozen = Module::with_temp_heap(|module| -> Result<_> {
        {
            let mut eval = Evaluator::new(&module);
            limit(&mut eval)?;
            eval.set_loader(&loader);
            eval.eval_module(ast, &BUILTINS)
                .map_err(starlark::Error::into_anyhow)?;
        }
        module
            .freeze()
            .map_err(|e| anyhow!("freezing {path}: {e:?}"))
    })?;
    cache.insert(name.to_owned(), frozen.clone());
    Ok(frozen)
}

#[derive(ProvidesStaticType)]
struct Initialization(RefCell<ModeDraft>);

fn draft<'a>(eval: &'a Evaluator) -> Result<std::cell::RefMut<'a, ModeDraft>> {
    Ok(eval
        .extra
        .and_then(|x| x.downcast_ref::<Initialization>())
        .context("outside initialize")?
        .0
        .try_borrow_mut()?)
}

fn unpack_slots(slots: NoneOr<UnpackListOrTuple<String>>) -> Result<Option<[String; 2]>> {
    match slots {
        NoneOr::None => Ok(None),
        NoneOr::Other(list) => {
            let items = list.items;
            ensure!(
                items.len() == 2,
                "slots must contain exactly 2 slot names (got {})",
                items.len()
            );
            let mut iter = items.into_iter();
            Ok(Some([iter.next().unwrap(), iter.next().unwrap()]))
        }
    }
}

fn unpack_centers(
    centers: NoneOr<UnpackListOrTuple<UnpackListOrTuple<i32>>>,
) -> Result<Option<[Position; 2]>> {
    match centers {
        NoneOr::None => Ok(None),
        NoneOr::Other(list) => {
            let items = list.items;
            ensure!(
                items.len() == 2,
                "centers must contain exactly 2 (x, y) pairs (got {})",
                items.len()
            );
            let mut parsed = Vec::with_capacity(2);
            for pair in items {
                ensure!(
                    pair.items.len() == 2,
                    "each center must be an (x, y) pair of 2 integers (got {})",
                    pair.items.len()
                );
                parsed.push(Position {
                    x: pair.items[0],
                    y: pair.items[1],
                });
            }
            Ok(Some([parsed[0], parsed[1]]))
        }
    }
}

#[starlark_module]
fn economy_api(builder: &mut GlobalsBuilder) {
    fn set_technology_repeat_step(step: i32, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        draft(eval)?
            .set_technology_repeat_step(step)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn set_reinforce_decline(supply: i32, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        draft(eval)?
            .set_reinforce_decline(supply)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn set_round_supply(
        first: i32,
        increase: i32,
        max: i32,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .set_round_supply(first, increase, max)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }
}

#[starlark_module]
fn opening_api(builder: &mut GlobalsBuilder) {
    fn set_default_scenario(scenario: String, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        draft(eval)?
            .set_default_scenario(scenario)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn set_scenario_defaults(
        #[starlark(require = named, default = NoneOr::None)] slots: NoneOr<
            UnpackListOrTuple<String>,
        >,
        #[starlark(require = named, default = NoneOr::None)] structure_groups: NoneOr<
            UnpackListOrTuple<String>,
        >,
        #[starlark(require = named, default = NoneOr::None)] centers: NoneOr<
            UnpackListOrTuple<UnpackListOrTuple<i32>>,
        >,
        #[starlark(require = named, default = NoneOr::None)] core_hp: NoneOr<
            UnpackListOrTuple<i32>,
        >,
        #[starlark(require = named, default = NoneOr::None)] max_round: NoneOr<i32>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let defaults = ScenarioDefaultsSpec {
            slots: unpack_slots(slots)?,
            structure_groups: structure_groups
                .into_option()
                .map_or_else(Vec::new, |v| v.items),
            centers: unpack_centers(centers)?,
            core_hp: core_hp.into_option().map_or_else(Vec::new, |v| v.items),
            max_round: max_round.into_option(),
        };
        draft(eval)?
            .set_scenario_defaults(defaults)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_scenario(
        slug: String,
        #[starlark(require = named)] map: String,
        #[starlark(require = named, default = NoneOr::None)] slots: NoneOr<
            UnpackListOrTuple<String>,
        >,
        #[starlark(require = named, default = NoneOr::None)] structure_groups: NoneOr<
            UnpackListOrTuple<String>,
        >,
        #[starlark(require = named, default = NoneOr::None)] centers: NoneOr<
            UnpackListOrTuple<UnpackListOrTuple<i32>>,
        >,
        #[starlark(require = named, default = NoneOr::None)] core_hp: NoneOr<
            UnpackListOrTuple<i32>,
        >,
        #[starlark(require = named, default = NoneOr::None)] max_round: NoneOr<i32>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let spec = ScenarioSpec {
            map,
            slots: unpack_slots(slots)?,
            structure_groups: structure_groups.into_option().map(|v| v.items),
            centers: unpack_centers(centers)?,
            core_hp: core_hp.into_option().map(|v| v.items),
            max_round: max_round.into_option(),
        };
        draft(eval)?
            .add_scenario(slug, spec)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn add_structure_group(
        slug: String,
        structures: UnpackListOrTuple<(String, i32, i32)>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let entries = structures
            .items
            .into_iter()
            .map(|(structure, x, y)| OpeningStructureSpec {
                structure,
                position: Position { x, y },
            })
            .collect();
        draft(eval)?
            .add_structure_group(slug, entries)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn add_starter(
        slug: String,
        units: UnpackListOrTuple<String>,
        #[starlark(default = 0)] core_hp_delta: i32,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .add_starter(
                slug,
                StarterSpec {
                    units: units.items,
                    core_hp_delta,
                },
            )
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn add_specialist(
        perk: String,
        #[starlark(default = NoneOr::None)] core_hp_delta: NoneOr<i32>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .add_specialist(
                perk,
                OpeningSpecialistSpec {
                    core_hp_delta: core_hp_delta.into_option(),
                },
            )
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }
}

#[starlark_module]
fn reinforcements_api(builder: &mut GlobalsBuilder) {
    fn set_counts(
        #[starlark(require = named)] ordinary: i32,
        #[starlark(require = named)] unit: i32,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .set_counts(ordinary, unit)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_unit_card(
        unit: String,
        squads: i32,
        level: i32,
        from_round: i32,
        supply: i32,
        #[starlark(require = named, default = NoneOr::None)] slug: NoneOr<String>,
        #[starlark(require = named, default = false)] retired: bool,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        let slug = slug
            .into_option()
            .unwrap_or_else(|| format!("{unit}_{squads}x_lv{level}@{from_round}"));
        draft(eval)?
            .add_unit_card(UnitCardSpec {
                slug,
                unit,
                squads,
                level,
                from_round,
                supply,
                retired,
            })
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn set_unit_decline_supply(
        round: i32,
        supply: i32,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .set_unit_decline_supply(round, supply)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn add_unit_pool(
        slug: String,
        rounds: UnpackListOrTuple<i32>,
        #[starlark(default = NoneOr::None)] decline_supply: NoneOr<UnpackListOrTuple<i32>>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .add_unit_pool(
                slug,
                UnitPoolSpec {
                    rounds: rounds.items,
                    decline_supply: decline_supply
                        .into_option()
                        .map_or_else(Vec::new, |v| v.items),
                },
            )
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn set_weights(
        round: i32,
        weights: UnpackListOrTuple<i32>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        ensure!(
            weights.items.len() == 4,
            "reinforcement weights for round {round} must have 4 elements (got {})",
            weights.items.len()
        );
        let row = [
            weights.items[0],
            weights.items[1],
            weights.items[2],
            weights.items[3],
        ];
        draft(eval)?
            .set_weights(round, row)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn add_prevented(
        card: String,
        units: UnpackListOrTuple<String>,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .add_prevented(card, units.items)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    #[allow(clippy::too_many_arguments)]
    fn override_unit_cost(
        unit: String,
        #[starlark(require = named)] supply: i32,
        #[starlark(require = named)] upgrade: i32,
        #[starlark(require = named, default = 0)] unlock: i32,
        #[starlark(require = named, default = 0)] tech_step: i32,
        #[starlark(require = named, default = 0)] tech_cap: i32,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .override_unit_cost(
                unit,
                UnitCostSpec {
                    supply,
                    unlock,
                    upgrade,
                    tech_step,
                    tech_cap,
                },
            )
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }
}

#[starlark_module]
fn catalog_api(builder: &mut GlobalsBuilder) {
    fn cards(eval: &mut Evaluator) -> anyhow::Result<Vec<String>> {
        Ok(draft(eval)?.catalog.cards().map(|c| c.id.clone()).collect())
    }

    fn category(card: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        Ok(draft(eval)?
            .catalog
            .get(card)
            .context("unknown ordinary card")?
            .category
            .as_str()
            .to_owned())
    }

    fn owner(card: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        draft(eval)?
            .catalog
            .get(card)
            .context("unknown ordinary card")?
            .owner_unit
            .clone()
            .context("card has no owner")
    }

    fn supply(card: &str, eval: &mut Evaluator) -> anyhow::Result<i32> {
        Ok(draft(eval)?
            .catalog
            .get(card)
            .context("unknown ordinary card")?
            .supply)
    }

    fn level(card: &str, eval: &mut Evaluator) -> anyhow::Result<i32> {
        Ok(draft(eval)?
            .catalog
            .get(card)
            .context("unknown ordinary card")?
            .level)
    }

    fn repeatable(card: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        Ok(draft(eval)?
            .catalog
            .get(card)
            .context("unknown ordinary card")?
            .repeatable)
    }

    fn contains(card: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        Ok(draft(eval)?.catalog.contains(card))
    }

    fn exclude(card: &str, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        draft(eval)?
            .catalog
            .exclude(card)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn override_supply(card: &str, supply: i32, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        draft(eval)?
            .catalog
            .override_supply(card, supply)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }

    fn override_repeatable(
        card: &str,
        repeatable: bool,
        eval: &mut Evaluator,
    ) -> anyhow::Result<NoneType> {
        draft(eval)?
            .catalog
            .override_repeatable(card, repeatable)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }
}
