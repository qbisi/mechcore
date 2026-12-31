//! Ordinary pool script capabilities. Stage all writes, including RNG, until
//! the whole operation succeeds. Script values never escape their evaluator.
use std::cell::RefCell;
use std::sync::{Arc, LazyLock};

use anyhow::{Context as _, Result, ensure};
use starlark::any::ProvidesStaticType;
use starlark::environment::{Globals, GlobalsBuilder};
use starlark::eval::Evaluator;
use starlark::starlark_module;
use starlark::values::{Value, list::ListRef};

use super::{
    BTreeSet, CompiledRules, Context, Dealer, Investment, OrdinaryCardEntry, OrdinaryCatalog,
    Stream,
};

#[derive(ProvidesStaticType)]
struct Transaction {
    catalog: Arc<OrdinaryCatalog>,
    rules: Arc<CompiledRules>,
    players: Vec<Investment>,
    snapshot: Vec<i32>,
    live: RefCell<BTreeSet<i32>>,
    log: RefCell<Vec<(i32, i32)>>,
    stream: RefCell<Stream>,
}

impl Transaction {
    fn new(dealer: &Dealer, players: &[Investment]) -> Self {
        Self {
            catalog: dealer.mode.ordinary_catalog.clone(),
            rules: dealer.mode.rules.clone(),
            players: players.to_vec(),
            snapshot: dealer.pools.values().flatten().copied().collect(),
            live: RefCell::new(dealer.members()),
            log: RefCell::default(),
            stream: RefCell::new(dealer.stream),
        }
    }

    fn card(&self, name: &str) -> Result<&OrdinaryCardEntry> {
        self.catalog
            .get(name)
            .with_context(|| format!("unknown ordinary card {name:?}"))
    }

    fn unit(&self, name: &str) -> Result<i32> {
        Ok(self
            .rules
            .ids
            .unit_id(name)
            .with_context(|| format!("unknown unit {name:?}"))?
            .try_into()?)
    }

    fn names(&self, ids: &[i32]) -> Vec<String> {
        ids.iter()
            .map(|&id| {
                self.catalog
                    .canonical_id(id)
                    .expect("validated member")
                    .to_owned()
            })
            .collect()
    }

    fn change(&self, name: &str, add: bool) -> Result<bool> {
        let id = self.card(name)?.native_id;
        let mut live = self.live.borrow_mut();
        if live.contains(&id) == add {
            return Ok(false);
        }
        if add {
            ensure!(
                !self
                    .catalog
                    .group_member_ids(id)
                    .iter()
                    .any(|other| live.contains(other)),
                "pool already holds another member of the group of {name}"
            );
            live.insert(id);
        } else {
            live.remove(&id);
        }
        self.log.borrow_mut().push((i32::from(add), id));
        Ok(true)
    }

    fn commit(self, dealer: &mut Dealer) {
        dealer.pools.clear();
        for id in self.live.into_inner() {
            dealer
                .pools
                .entry(dealer.config.cards[&id].level)
                .or_default()
                .push(id);
        }
        dealer.log.extend(self.log.into_inner());
        dealer.stream = self.stream.into_inner();
    }

    fn eligible(&self, value: Value) -> Result<BTreeSet<i32>> {
        let list = ListRef::from_value(value).context("eligible_cards must return a list")?;
        let mut ids = BTreeSet::new();
        for item in list.iter() {
            let name = item.unpack_str().context("expected a card name")?;
            let id = self.card(name)?.native_id;
            ensure!(self.live.borrow().contains(&id), "inactive card {name}");
            ensure!(ids.insert(id), "duplicate card {name}");
        }
        Ok(ids)
    }
}

fn tx<'a>(eval: &'a Evaluator) -> Result<&'a Transaction> {
    eval.extra
        .and_then(|x| x.downcast_ref())
        .context("outside ordinary pool transaction")
}

#[starlark_module]
fn pool_api(builder: &mut GlobalsBuilder) {
    fn cards(eval: &mut Evaluator) -> anyhow::Result<Vec<String>> {
        let t = tx(eval)?;
        Ok(t.names(&t.snapshot))
    }
    fn contains(card: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        let t = tx(eval)?;
        Ok(t.live.borrow().contains(&t.card(card)?.native_id))
    }
    fn add(card: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        tx(eval)?.change(card, true)
    }
    fn remove(card: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        tx(eval)?.change(card, false)
    }
}

#[starlark_module]
fn catalog_api(builder: &mut GlobalsBuilder) {
    fn group(card: &str, eval: &mut Evaluator) -> anyhow::Result<Vec<String>> {
        let t = tx(eval)?;
        t.card(card)?;
        Ok(t.catalog.group_members(card).to_vec())
    }
    fn owner(card: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        tx(eval)?
            .card(card)?
            .owner_unit
            .clone()
            .context("card has no owner")
    }
    fn repeatable(card: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
        Ok(tx(eval)?.card(card)?.repeatable)
    }
    fn category(card: &str, eval: &mut Evaluator) -> anyhow::Result<String> {
        Ok(tx(eval)?.card(card)?.category.as_str().to_owned())
    }
    fn level(card: &str, eval: &mut Evaluator) -> anyhow::Result<i32> {
        Ok(tx(eval)?.card(card)?.level)
    }
}

#[starlark_module]
fn rng_api(builder: &mut GlobalsBuilder) {
    fn index(n: i32, eval: &mut Evaluator) -> anyhow::Result<i32> {
        ensure!(n > 0, "rng.index requires a positive i32");
        Ok(tx(eval)?
            .stream
            .borrow_mut()
            .pick(0, usize::try_from(n)?)
            .try_into()?)
    }
}

macro_rules! player_api {
    ($name:ident, $index:literal) => {
        #[starlark_module]
        fn $name(builder: &mut GlobalsBuilder) {
            fn has_unit(unit: &str, eval: &mut Evaluator) -> anyhow::Result<bool> {
                let t = tx(eval)?;
                let id = t.unit(unit)?;
                Ok(t.players
                    .get($index)
                    .is_some_and(|p| p.deployed.contains(&id)))
            }
            fn investment(unit: &str, eval: &mut Evaluator) -> anyhow::Result<i64> {
                let t = tx(eval)?;
                let id = t.unit(unit)?;
                Ok(t.players
                    .get($index)
                    .and_then(|p| p.values.get(&id))
                    .copied()
                    .unwrap_or(0))
            }
            fn total_investment(eval: &mut Evaluator) -> anyhow::Result<i64> {
                Ok(tx(eval)?.players.get($index).map_or(0, |p| p.total))
            }
        }
    };
}
player_api!(blue, 0);
player_api!(red, 1);

static API: LazyLock<Globals> = LazyLock::new(|| {
    GlobalsBuilder::new()
        .with_namespace("catalog", catalog_api)
        .with_namespace("pool", pool_api)
        .with_namespace("rng", rng_api)
        .with_namespace("blue", blue)
        .with_namespace("red", red)
        .build()
});

fn api<'v>(name: &str) -> Value<'v> {
    API.iter()
        .find(|(key, _)| *key == name)
        .expect("registered host namespace")
        .1
        .to_value()
}

impl Dealer<'_> {
    pub(super) fn choose(&mut self, id: i32) -> Result<()> {
        let Some(card) = self.mode.ordinary_catalog.canonical_id(id) else {
            return Ok(());
        };
        let t = Transaction::new(self, &[]);
        self.mode.script.invoke(
            "on_choose",
            &t,
            |m| vec![api("catalog"), api("pool"), m.heap().alloc(card)],
            void,
        )?;
        t.commit(self);
        Ok(())
    }

    pub(super) fn refresh(&mut self, round: i32, context: &Context) -> Result<BTreeSet<i32>> {
        let t = Transaction::new(self, &context.investments);
        self.mode.script.invoke(
            "refresh",
            &t,
            |m| {
                vec![
                    api("catalog"),
                    api("pool"),
                    m.heap().alloc(vec![api("blue"), api("red")]),
                    api("rng"),
                    m.heap().alloc(round),
                ]
            },
            void,
        )?;
        let mut members: Vec<_> = t.live.borrow().iter().copied().collect();
        members.sort_unstable_by_key(|id| (self.config.cards[id].level, *id));
        let previous: Vec<_> = self
            .previous
            .iter()
            .map(|&id| {
                if let Some(entry) = t.catalog.by_id(id) {
                    (entry.category.as_str(), entry.level)
                } else if t.catalog.level_four_excluded_ids().contains(&id) {
                    ("tactic", 4)
                } else {
                    ("unit", 0)
                }
            })
            .collect();
        let allowed = self.mode.script.invoke(
            "eligible_cards",
            &t,
            |m| {
                vec![
                    api("catalog"),
                    m.heap().alloc(t.names(&members)),
                    m.heap().alloc(round),
                    m.heap().alloc(previous),
                ]
            },
            |v| t.eligible(v),
        )?;
        t.commit(self);
        Ok(allowed)
    }
}

fn void(value: Value) -> Result<()> {
    ensure!(value.is_none(), "pool mutation hook must return None");
    Ok(())
}
