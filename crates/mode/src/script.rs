//! Pack-local Starlark modules. No loader or mutable state survives a call.
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, ensure};
use starlark::environment::{FrozenModule, Globals, Module};
use starlark::eval::{Evaluator, ReturnFileLoader};
use starlark::syntax::{AstModule, Dialect};
use starlark::values::Value;
pub(crate) mod catalog;
#[cfg(test)]
mod tests;

static BUILTINS: LazyLock<Globals> = LazyLock::new(Globals::standard);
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
