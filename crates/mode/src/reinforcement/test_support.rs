#![cfg(test)]
//! Shared zero-pack in-memory builders for `standard` ordinary reinforcement
//! baseline tests. Zero disk I/O; every card, group, unit, and pool ID is
//! pinned explicitly through `NativeIds`.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::Arc;

use mechcore_document::layout::{Position, UnitSource};
use mechcore_document::r#match::{
    Action, Allowances, Match, MatchSide, NextIndex, Offers, Opening, PoolDelta, ReinforceChoice,
    SideState, Source, State, StateUnit, Stated, StatedSide, Turn, TurnActions,
};
use mechcore_modpack::CompiledRules;
use mechcore_modpack::pack_rules::{
    CardEconomy, EquipmentSpec, GrantSpec, NativeIds, PackRules, PerkSpec, VariantSpec,
    format_variant_ref,
};

use super::super::StandardMode;
use super::super::opening;
use super::super::transition;
use crate::config::{
    EconomySpec, ModeConfig, OpeningSpec, OpeningSpecialistSpec, OpeningStructureSpec,
    ReinforcementSpec, RoundSupply, ScenarioDefaultsSpec, ScenarioSpec, StarterSpec, UnitCardSpec,
    UnitCostSpec, UnitPoolSpec,
};

pub(crate) const MAP_ID: i32 = 1001;
pub(crate) const POOL_ID: i32 = 1;

pub(crate) const UNIT_TANK: i32 = 5;
pub(crate) const UNIT_GUARDIAN: i32 = 7;

pub(crate) const OPEN_SPEC_IDS: [i32; 8] = [8001, 8002, 8003, 8004, 8005, 8006, 8007, 8008];

pub(crate) struct BaselinePack {
    pub(crate) rules: PackRules,
    pub(crate) native: NativeIds,
    pub(crate) config: ModeConfig,
    pub(crate) pool_script: String,
}

impl BaselinePack {
    pub(crate) fn new() -> Self {
        let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
        let rules = Arc::make_mut(&mut pack.rules).clone();
        let config = ModeConfig {
            economy: EconomySpec {
                technology_repeat_step: 200,
                reinforce_decline: 50,
                round_supply: RoundSupply {
                    first: 200,
                    increase: 200,
                    max: 4000,
                },
            },
            opening: OpeningSpec {
                default_scenario: "arena_default".to_owned(),
                starters: BTreeMap::new(),
                specialists: BTreeMap::new(),
                scenario_defaults: ScenarioDefaultsSpec {
                    slots: Some(["south".to_owned(), "north".to_owned()]),
                    structure_groups: vec!["group_71".to_owned()],
                    centers: Some([Position { x: 0, y: -160 }, Position { x: 0, y: -160 }]),
                    core_hp: vec![4000],
                    max_round: Some(40),
                },
                scenarios: BTreeMap::from([(
                    "arena_default".to_owned(),
                    ScenarioSpec {
                        map: "arena_default".to_owned(),
                        slots: None,
                        structure_groups: None,
                        centers: None,
                        core_hp: None,
                        max_round: None,
                    },
                )]),
                opening_structures: BTreeMap::from([(
                    "group_71".to_owned(),
                    vec![OpeningStructureSpec {
                        structure: "defensive_wall".to_owned(),
                        position: Position { x: 140, y: 105 },
                    }],
                )]),
            },
            reinforcements: ReinforcementSpec {
                ordinary_count: 4,
                unit_count: 4,
                unit_cards: Vec::new(),
                unit_decline_supply: BTreeMap::new(),
                pools: BTreeMap::new(),
                weights: BTreeMap::new(),
                prevented: BTreeMap::new(),
                unit_cost_overrides: BTreeMap::new(),
            },
        };
        let mut builder = Self {
            rules,
            native: NativeIds::default(),
            config,
            pool_script: TEST_POLICY.to_owned(),
        };
        builder.init_units_and_openings();
        builder.init_unit_reinforcements();
        builder
    }

    fn init_units_and_openings(&mut self) {
        let scout = self.rules.units["trooper"].clone();
        self.rules.units.insert("scout".to_owned(), scout.clone());
        self.rules.units.insert("ranger".to_owned(), scout);
        let striker = self.rules.units["brawler"].clone();
        self.rules.units.insert("striker".to_owned(), striker);
        for (slug, id) in [
            ("trooper", 1u32),
            ("sniper", 2),
            ("scout", 3),
            ("brawler", 4),
            ("tank", 5),
            ("gunship", 6),
            ("guardian", 7),
            ("ranger", 8),
            ("striker", 9),
        ] {
            self.native.units.insert(slug.to_owned(), id);
        }
        self.native.maps.insert("arena_default".to_owned(), MAP_ID);

        for unit in self.rules.units.values_mut() {
            unit.variants.clear();
        }
        self.rules.perks.clear();
        self.rules.equipments.clear();
        for tactic in self.rules.tactics.values_mut() {
            tactic.card = None;
        }
        self.config.opening.specialists.clear();
        for (idx, id) in OPEN_SPEC_IDS.into_iter().enumerate() {
            let slug = format!("open_spec_{}", idx + 1);
            self.rules.perks.insert(
                slug.clone(),
                PerkSpec {
                    core_hp_delta: Some(0),
                    supply: None,
                    economy: None,
                    grants: Vec::new(),
                    filter: None,
                    deferred: false,
                    effects: Vec::new(),
                },
            );
            self.native.perks.insert(slug.clone(), id);
            self.config
                .opening
                .specialists
                .insert(slug, OpeningSpecialistSpec::default());
        }

        self.config.opening.starters.clear();
        let mut idx = 0i32;
        for u1 in ["trooper", "sniper", "scout", "ranger"] {
            for u2 in ["brawler", "tank", "gunship", "striker"] {
                let slug = format!("starter_{idx}");
                self.config.opening.starters.insert(
                    slug.clone(),
                    StarterSpec {
                        units: vec![u1.to_owned(), u2.to_owned()],
                        core_hp_delta: 0,
                    },
                );
                self.native.starters.insert(slug, 9001 + idx);
                idx += 1;
            }
        }
        self.config.reinforcements.prevented.clear();
        self.config.reinforcements.unit_cost_overrides.clear();
    }

    fn init_unit_reinforcements(&mut self) {
        self.config.reinforcements.unit_count = 4;
        self.config.reinforcements.ordinary_count = 4;
        self.config.reinforcements.unit_cards.clear();
        for (round, base) in [(2, 10200), (5, 10500)] {
            for (unit, offset, supply) in [
                ("trooper", 1, 50),
                ("sniper", 2, 50),
                ("brawler", 4, 100),
                ("tank", 5, 100),
                ("gunship", 6, 100),
            ] {
                let slug = format!("{unit}_1x_lv1@{round}");
                self.config.reinforcements.unit_cards.push(UnitCardSpec {
                    slug: slug.clone(),
                    unit: unit.to_owned(),
                    squads: 1,
                    level: 1,
                    from_round: round,
                    supply,
                    retired: false,
                });
                self.native.unit_cards.insert(slug, base + offset);
            }
        }
        self.config.reinforcements.pools.clear();
        self.config.reinforcements.pools.insert(
            "pool_1".to_owned(),
            UnitPoolSpec {
                rounds: vec![2, 5, 8, 11],
                decline_supply: Vec::new(),
            },
        );
        self.native
            .unit_round_pools
            .insert("pool_1".to_owned(), POOL_ID);
        self.config.reinforcements.unit_decline_supply =
            BTreeMap::from([(2, 50), (5, 150), (8, 400), (11, 700)]);
        self.config.reinforcements.weights = BTreeMap::from([
            (2, [70, 30, 0, 0]),
            (3, [30, 40, 30, 0]),
            (4, [25, 25, 25, 25]),
        ]);
    }

    pub(crate) fn ordinary_count(mut self, count: usize) -> Self {
        self.config.reinforcements.ordinary_count = count;
        self
    }

    pub(crate) fn weights(mut self, weights: BTreeMap<i32, [i32; 4]>) -> Self {
        self.config.reinforcements.weights = weights;
        self
    }

    pub(crate) fn unit_rounds(mut self, rounds: Vec<i32>, decline: BTreeMap<i32, i32>) -> Self {
        self.config
            .reinforcements
            .pools
            .get_mut("pool_1")
            .unwrap()
            .rounds = rounds;
        self.config.reinforcements.unit_decline_supply = decline;
        self
    }

    pub(crate) fn add_specialist_card(
        mut self,
        slug: &str,
        id: i32,
        supply: i32,
        card: TestPolicy,
    ) -> Self {
        self.rules.perks.insert(
            slug.to_owned(),
            PerkSpec {
                core_hp_delta: None,
                supply: Some(supply),
                economy: None,
                grants: Vec::new(),
                filter: None,
                deferred: false,
                effects: Vec::new(),
            },
        );
        self.native.perks.insert(slug.to_owned(), id);
        self.policy(slug, card);
        self
    }

    pub(crate) fn add_variant_card(
        mut self,
        unit: &str,
        variant_slug: &str,
        id: i32,
        group_id: i32,
        supply: i32,
        card: TestPolicy,
    ) -> Self {
        self.rules
            .units
            .get_mut(unit)
            .expect("baseline unit exists")
            .variants
            .insert(
                variant_slug.to_owned(),
                VariantSpec {
                    supply: Some(supply),
                    ..VariantSpec::default()
                },
            );
        self.native
            .variants
            .entry(unit.to_owned())
            .or_default()
            .insert(variant_slug.to_owned(), id);
        self.native
            .opening_groups
            .variant_groups
            .insert(unit.to_owned(), group_id);
        self.policy(&format_variant_ref(unit, variant_slug), card);
        self
    }

    pub(crate) fn add_equipment_card(
        mut self,
        slug: &str,
        id: i32,
        supply: i32,
        card: TestPolicy,
    ) -> Self {
        self.rules.equipments.insert(
            slug.to_owned(),
            EquipmentSpec {
                card: Some(CardEconomy { supply }),
                economy: None,
                filter: None,
                deferred: false,
                effects: Vec::new(),
            },
        );
        self.native.equipments.insert(slug.to_owned(), id);
        self.policy(slug, card);
        self
    }

    pub(crate) fn add_tactic_card(
        mut self,
        slug: &str,
        id: i32,
        supply: i32,
        card: TestPolicy,
    ) -> Self {
        let mut tactic = self.rules.tactics["orbital_strike"].clone();
        tactic.card = Some(CardEconomy { supply });
        self.rules.tactics.insert(slug.to_owned(), tactic);
        self.native.tactics.insert(slug.to_owned(), id);
        self.policy(slug, card);
        self
    }

    pub(crate) fn add_grant_officer(mut self, slug: &str, id: i32, grants: Vec<GrantSpec>) -> Self {
        // Opening-style perk (core_hp_delta: Some(0), supply: None, omitted from
        // `opening.specialists`) so it fires round-timed grants without entering
        // the auto-discovered ordinary card catalog.
        self.rules.perks.insert(
            slug.to_owned(),
            PerkSpec {
                core_hp_delta: Some(0),
                supply: None,
                economy: None,
                grants,
                filter: None,
                deferred: false,
                effects: Vec::new(),
            },
        );
        self.native.perks.insert(slug.to_owned(), id);
        self
    }

    pub(crate) fn unit_cost_override(mut self, unit: &str, cost: UnitCostSpec) -> Self {
        self.config
            .reinforcements
            .unit_cost_overrides
            .insert(unit.to_owned(), cost);
        self
    }

    fn policy(&mut self, name: &str, policy: TestPolicy) {
        let TestPolicy {
            single,
            start,
            end,
            condition,
        } = policy;
        let single = u8::from(single);
        writeln!(
            self.pool_script,
            "\n_policy[{name:?}] = ({single}, {start}, {end}, {condition})"
        )
        .unwrap();
    }

    pub(crate) fn compile_rules(mut self) -> Arc<CompiledRules> {
        let scripts = &mut self.rules.modes.get_mut("standard").unwrap().scripts;
        scripts.clear();
        scripts.insert("config.star".into(), render_config_star(&self.config));
        scripts.insert("pool.star".into(), self.pool_script);
        scripts.insert(
            "mode.star".into(),
            concat!(
                "load(\"config.star\", _init_cfg = \"configure\")\n",
                "load(\"pool.star\", _init_pool = \"initialize\", _refresh = \"refresh\", _eligible = \"eligible_cards\", _choose = \"on_choose\")\n",
                "\n",
                "def initialize(mode):\n",
                "    _init_cfg(mode)\n",
                "    _init_pool(mode.catalog)\n",
                "\n",
                "refresh = _refresh\n",
                "eligible_cards = _eligible\n",
                "on_choose = _choose\n",
            )
            .into(),
        );
        self.rules.build.get_or_insert_with(|| "1.0.0".to_owned());
        self.rules.validate().expect("baseline pack validates");
        CompiledRules::from_rules(Arc::new(self.rules), Some(&self.native))
            .expect("baseline pack compiles")
    }

    pub(crate) fn build(self) -> Arc<StandardMode> {
        let compiled = self.compile_rules();
        Arc::new(StandardMode::from_compiled_rules(compiled).expect("baseline mode compiles"))
    }
}

fn render_config_star(cfg: &ModeConfig) -> String {
    let mut s = String::from("def configure(mode):\n");
    let e = &cfg.economy;
    writeln!(
        s,
        "    mode.economy.set_technology_repeat_step({})",
        e.technology_repeat_step
    )
    .unwrap();
    writeln!(
        s,
        "    mode.economy.set_reinforce_decline({})",
        e.reinforce_decline
    )
    .unwrap();
    writeln!(
        s,
        "    mode.economy.set_round_supply(first = {}, increase = {}, max = {})",
        e.round_supply.first, e.round_supply.increase, e.round_supply.max
    )
    .unwrap();
    render_opening_star(&mut s, &cfg.opening);
    render_reinforcements_star(&mut s, &cfg.reinforcements);
    s
}

fn render_opening_star(s: &mut String, op: &OpeningSpec) {
    writeln!(
        s,
        "    mode.opening.set_default_scenario({:?})",
        op.default_scenario
    )
    .unwrap();
    let sd = &op.scenario_defaults;
    let slots = sd
        .slots
        .as_ref()
        .map_or_else(|| "None".to_owned(), |[a, b]| format!("[{a:?}, {b:?}]"));
    let centers = sd.centers.map_or_else(
        || "None".to_owned(),
        |[a, b]| format!("[({}, {}), ({}, {})]", a.x, a.y, b.x, b.y),
    );
    let max_round = sd
        .max_round
        .map_or_else(|| "None".to_owned(), |v| v.to_string());
    writeln!(
        s,
        "    mode.opening.set_scenario_defaults(slots = {slots}, structure_groups = {:?}, centers = {centers}, core_hp = {:?}, max_round = {max_round})",
        sd.structure_groups, sd.core_hp
    )
    .unwrap();
    for (slug, sc) in &op.scenarios {
        writeln!(
            s,
            "    mode.opening.add_scenario({slug:?}, map = {:?})",
            sc.map
        )
        .unwrap();
    }
    for (slug, entries) in &op.opening_structures {
        let items: Vec<String> = entries
            .iter()
            .map(|it| format!("({:?}, {}, {})", it.structure, it.position.x, it.position.y))
            .collect();
        writeln!(
            s,
            "    mode.opening.add_structure_group({slug:?}, [{}])",
            items.join(", ")
        )
        .unwrap();
    }
    for (slug, st) in &op.starters {
        writeln!(
            s,
            "    mode.opening.add_starter({slug:?}, {:?}, core_hp_delta = {})",
            st.units, st.core_hp_delta
        )
        .unwrap();
    }
    for (slug, sp) in &op.specialists {
        match sp.core_hp_delta {
            Some(delta) => writeln!(
                s,
                "    mode.opening.add_specialist({slug:?}, core_hp_delta = {delta})"
            )
            .unwrap(),
            None => writeln!(s, "    mode.opening.add_specialist({slug:?})").unwrap(),
        }
    }
}

fn render_reinforcements_star(s: &mut String, r: &ReinforcementSpec) {
    writeln!(
        s,
        "    mode.reinforcements.set_counts(ordinary = {}, unit = {})",
        r.ordinary_count, r.unit_count
    )
    .unwrap();
    for c in &r.unit_cards {
        let ret = if c.retired { "True" } else { "False" };
        writeln!(
            s,
            "    mode.reinforcements.add_unit_card({:?}, {}, {}, {}, {}, slug = {:?}, retired = {ret})",
            c.unit, c.squads, c.level, c.from_round, c.supply, c.slug
        )
        .unwrap();
    }
    for (&rnd, &sup) in &r.unit_decline_supply {
        writeln!(
            s,
            "    mode.reinforcements.set_unit_decline_supply({rnd}, {sup})"
        )
        .unwrap();
    }
    for (slug, pool) in &r.pools {
        if pool.decline_supply.is_empty() {
            writeln!(
                s,
                "    mode.reinforcements.add_unit_pool({slug:?}, {:?})",
                pool.rounds
            )
            .unwrap();
        } else {
            writeln!(
                s,
                "    mode.reinforcements.add_unit_pool({slug:?}, {:?}, decline_supply = {:?})",
                pool.rounds, pool.decline_supply
            )
            .unwrap();
        }
    }
    for (&rnd, row) in &r.weights {
        writeln!(s, "    mode.reinforcements.set_weights({rnd}, {row:?})").unwrap();
    }
    for (card, units) in &r.prevented {
        writeln!(
            s,
            "    mode.reinforcements.add_prevented({card:?}, {units:?})"
        )
        .unwrap();
    }
    for (unit, cost) in &r.unit_cost_overrides {
        writeln!(
            s,
            "    mode.reinforcements.override_unit_cost({unit:?}, supply = {}, upgrade = {}, unlock = {}, tech_step = {}, tech_cap = {})",
            cost.supply, cost.upgrade, cost.unlock, cost.tech_step, cost.tech_cap
        )
        .unwrap();
    }
}

// Synthetic policy exercises mixed conditions, positive lower bounds and
// windows on arbitrary categories, independently of the shipped pack.
const TEST_POLICY: &str = r#"
_policy = {}

def initialize(catalog):
    for card, (single, start, end, condition) in _policy.items():
        if single and catalog.category(card) != "variant":
            catalog.override_repeatable(card, False)

def _ok(card, players):
    cond = _policy.get(card, (0, 0, 0, None))[3]
    if not cond:
        return True
    units, low, high = cond
    for p in players:
        if low == None:
            if any([p.has_unit(u) for u in units]):
                return False
        else:
            if low > high:
                fail("above its floor")
            total = p.total_investment()
            held = 0
            for u in units:
                held += p.investment(u) * 100
            if (not total and low > 0) or held < low * total or held > high * total:
                return False
    return True

def refresh(catalog, pool, players, rng, round):
    for card in pool.cards():
        if not _ok(card, players):
            pool.remove(card)
            choices = [x for x in catalog.group(card) if _ok(x, players)]
            if choices:
                pool.add(choices[rng.index(len(choices))])

def eligible_cards(catalog, cards, round, previous):
    out = []
    for card in cards:
        single, first, last, cond = _policy.get(card, (0, 0, 0, None))
        if first > round or (last and last < round):
            continue
        if ("tactic", 4) in previous and (catalog.category(card), catalog.level(card)) == ("tactic", 4):
            continue
        out.append(card)
    return out

def on_choose(catalog, pool, card):
    if not catalog.repeatable(card):
        pool.remove(card)
"#;

pub(crate) struct TestPolicy {
    single: bool,
    start: i32,
    end: i32,
    condition: String,
}

impl Default for TestPolicy {
    fn default() -> Self {
        card_spec(true)
    }
}

pub(crate) fn card_spec(repeated: bool) -> TestPolicy {
    card_window(0, 0, repeated)
}
pub(crate) fn card_window(start: i32, end: i32, repeated: bool) -> TestPolicy {
    TestPolicy {
        single: !repeated,
        start,
        end,
        condition: "None".into(),
    }
}
pub(crate) fn card_absent(units: &[&str]) -> TestPolicy {
    TestPolicy {
        condition: format!("({units:?}, None, None)"),
        ..card_spec(false)
    }
}
pub(crate) fn card_share(low: i32, high: i32, units: &[&str]) -> TestPolicy {
    TestPolicy {
        condition: format!("({units:?}, {low}, {high})"),
        ..card_spec(false)
    }
}

pub(crate) fn formation(index: i32, type_name: &str, level: i32) -> StateUnit {
    StateUnit {
        type_name: type_name.to_owned(),
        index,
        value: Some(100),
        level: Some(level),
        exp: None,
        position: Some(Position {
            x: -200 + index * 60,
            y: -120,
        }),
        rotated: None,
        record_position: None,
        record_rotated: None,
        equipments: Vec::new(),
        travelling: None,
        source: UnitSource::Legacy,
        recovered: false,
    }
}

pub(crate) fn side_with(units: Vec<StateUnit>) -> SideState {
    let next_unit = units.iter().map(|u| u.index + 1).max().unwrap_or(0);
    SideState {
        random_state: [1, 2, 3, 4],
        reactor_core: 4000,
        supply: 400,
        shop: Allowances {
            buys_remaining: 2,
            unlocks_remaining: 1,
            contraptions_remaining: 8,
        },
        next_index: NextIndex {
            unit: next_unit,
            contraption: 0,
        },
        tower_strengthen_levels: vec![0, 0],
        units,
        ..SideState::default()
    }
}

pub(crate) fn refund_action(dealt_len: usize, refund: i32) -> Action {
    Action::ChooseReinforceItem {
        index: i32::try_from(dealt_len).unwrap(),
        id: ReinforceChoice::Refund(refund),
    }
}

pub(crate) fn card_action(index: i32, card_id: i32) -> Action {
    Action::ChooseReinforceItem {
        index,
        id: ReinforceChoice::Card(card_id),
    }
}

pub(crate) fn make_turn(
    round: i32,
    random_state: [u64; 4],
    reinforce_pool: PoolDelta,
    reinforce_offers: Option<Offers>,
    blue: SideState,
    red: SideState,
    actions: TurnActions,
) -> Turn {
    let mut state = State {
        random_state,
        reinforce_pool,
        reinforce_offers,
        blue,
        red,
    };
    state.open_reinforcement();
    Turn {
        round,
        state,
        actions,
    }
}

pub(crate) fn make_stated(
    mode: &StandardMode,
    seed: i32,
    reinforce: bool,
    has_opening: bool,
    turns: Vec<Turn>,
) -> Stated {
    let pred = opening::predict(mode, seed, MAP_ID).expect("opening predicts");
    let loadout = mode.economy.unit_technologies();
    let stated_side = |offers, constructions| StatedSide {
        name: Some("side".to_owned()),
        elo_score: None,
        seed: None,
        opening: None,
        offers,
        constructions,
        tech_loadout: loadout.clone(),
        reactor_core: Some(4000),
    };
    Stated {
        has_opening,
        build: mode.rules.build_or_empty().to_owned(),
        source: Source::Simulator,
        reinforce,
        max_round: 40,
        map_id: MAP_ID,
        seed,
        blue: stated_side(pred.deal.blue, pred.constructions.blue),
        red: stated_side(pred.deal.red, pred.constructions.red),
        turns,
        opening: TurnActions::default(),
        ends_on_actions: false,
        result: None,
    }
}

pub(crate) fn make_match(
    mode: &StandardMode,
    seed: i32,
    reinforce: bool,
    has_opening: bool,
    turns: Vec<Turn>,
) -> Match {
    let pred = opening::predict(mode, seed, MAP_ID).expect("opening predicts");
    let loadout = mode.economy.unit_technologies();
    let make_side = |name: &str, offers, constructions| MatchSide {
        name: name.to_owned(),
        elo_score: None,
        opening: Opening {
            choose: None,
            offers,
        },
        constructions,
        tech_loadout: loadout.clone(),
        reactor_core: Some(4000),
        seed: None,
    };
    let mut normalized_turns = turns;
    for turn in &mut normalized_turns {
        transition::open_allowances(mode, &mut turn.state.blue);
        transition::open_allowances(mode, &mut turn.state.red);
    }
    Match {
        has_opening,
        game_build: mode.rules.build_or_empty().to_owned(),
        source: Source::Simulator,
        reinforce,
        max_round: 40,
        map_id: MAP_ID,
        seed,
        blue: make_side("blue", pred.deal.blue, pred.constructions.blue),
        red: make_side("red", pred.deal.red, pred.constructions.red),
        turns: normalized_turns,
        result: None,
    }
}

/// Applies ordered `(0 = remove, 1 = add)` pool log entries to `initial` to
/// derive the resulting sorted pool membership for trace verification.
pub(crate) fn replay_log(initial: &[i32], log: &[(i32, i32)]) -> Vec<i32> {
    let mut active: std::collections::BTreeSet<i32> = initial.iter().copied().collect();
    for &(op, id) in log {
        match op {
            0 => assert!(active.remove(&id), "log removes absent card {id}"),
            1 => assert!(active.insert(id), "log inserts duplicate card {id}"),
            other => panic!("unexpected pool log op {other}"),
        }
    }
    active.into_iter().collect()
}
