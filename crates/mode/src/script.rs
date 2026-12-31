//! Pack-local Starlark modules. No loader or mutable state survives a call.
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use anyhow::{Context, Result, ensure};
use starlark::any::ProvidesStaticType;
use starlark::environment::{FrozenModule, Globals, GlobalsBuilder, Module};
use starlark::eval::{Evaluator, ReturnFileLoader};
use starlark::starlark_module;
use starlark::syntax::{AstModule, Dialect};
use starlark::values::Value;
use starlark::values::none::NoneType;

use crate::reinforcement::OrdinaryCatalogBuilder;

#[cfg(test)]
mod tests;

static BUILTINS: LazyLock<Globals> = LazyLock::new(Globals::standard);
static INITIALIZE: LazyLock<Globals> = LazyLock::new(|| {
    GlobalsBuilder::new()
        .with_namespace("catalog", catalog_api)
        .build()
});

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
    pub(crate) fn initialize(
        &self,
        draft: OrdinaryCatalogBuilder,
    ) -> Result<OrdinaryCatalogBuilder> {
        let tx = Initialization(RefCell::new(draft));
        let (_, catalog) = INITIALIZE.iter().next().context("missing catalog API")?;
        self.invoke(
            "initialize",
            &tx,
            |_| vec![catalog.to_value()],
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
            .map_err(|e| anyhow::anyhow!("freezing {path}: {e:?}"))
    })?;
    cache.insert(name.to_owned(), frozen.clone());
    Ok(frozen)
}

#[derive(ProvidesStaticType)]
struct Initialization(RefCell<OrdinaryCatalogBuilder>);

fn draft<'a>(eval: &'a Evaluator) -> Result<std::cell::RefMut<'a, OrdinaryCatalogBuilder>> {
    Ok(eval
        .extra
        .and_then(|x| x.downcast_ref::<Initialization>())
        .context("outside initialize")?
        .0
        .try_borrow_mut()?)
}

#[starlark_module]
fn catalog_api(builder: &mut GlobalsBuilder) {
    fn category(card: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        Ok(draft(eval)?
            .get(card)
            .context("unknown ordinary card")?
            .category
            .as_str()
            .to_owned())
    }
    fn contains(card: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        Ok(draft(eval)?.contains(card))
    }
    fn exclude(card: &str, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        draft(eval)?.exclude(card).map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }
    fn override_supply(card: &str, supply: i32, eval: &mut Evaluator) -> anyhow::Result<NoneType> {
        draft(eval)?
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
            .override_repeatable(card, repeatable)
            .map_err(anyhow::Error::msg)?;
        Ok(NoneType)
    }
}
