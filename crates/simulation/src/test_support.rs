//! Shared lightweight Zero-Pack test harness for `crates/simulation` unit tests.
//!
//! Replaces copy-pasted `sandbox_pack().clone()`, verbose `TechSpec`/`TacticSpec`/
//! `BuffSpec` struct literals, raw YAML layout blocks, and actor lookup loops.

#![allow(dead_code)]

use std::{
    borrow::Cow,
    collections::BTreeMap,
    fmt::Write as _,
    ops::ControlFlow,
    sync::{Arc, OnceLock},
};

use mechcore_frame::{
    FrameHeader, FrameSink, Identities, Settlement, TickFrame, TransitionEvents, WorldSnapshot,
    validate_settlement_formations, validate_tick_frame,
};
use mechcore_modpack::{
    ModPack,
    behaviors::BehaviorEffect,
    pack_rules::{
        BattleSkillDeploymentSpec, BuffDuration, BuffSpec, BuffTargetScope, BuffTriggerEffect,
        BuffTriggerKind, Effect, EquipmentSpec, PackRules, TacticCooldownSpec, TacticEffectSpec,
        TacticSpec, TechSpec,
    },
};

use crate::{SimulationCatalog, SimulationOptions, StreamSimulationResult, fight::Simulation};

/// Lightweight in-memory frame recording for Zero-Pack simulation unit tests.
pub(crate) struct MemoryFrames {
    pub(crate) layout: mechcore_document::Layout,
    pub(crate) identities: Identities,
    pub(crate) settlement: Settlement,
    pub(crate) ticks: Vec<TickFrame>,
    pub(crate) hash: [u8; 32],
}

impl MemoryFrames {
    pub(crate) fn terminal_tick(&self) -> u32 {
        u32::try_from(self.ticks.len().saturating_sub(1)).unwrap_or(0)
    }

    pub(crate) fn state(&self, tick: u32) -> mechcore_frame::Result<Cow<'_, WorldSnapshot>> {
        self.ticks
            .get(usize::try_from(tick).unwrap_or(usize::MAX))
            .map(|frame| Cow::Borrowed(&frame.state))
            .ok_or_else(|| mechcore_frame::Error::invalid(format!("tick {tick} out of range")))
    }

    pub(crate) fn events(&self, tick: u32) -> mechcore_frame::Result<Cow<'_, TransitionEvents>> {
        self.ticks
            .get(usize::try_from(tick).unwrap_or(usize::MAX))
            .map(|frame| Cow::Borrowed(&frame.events))
            .ok_or_else(|| mechcore_frame::Error::invalid(format!("tick {tick} out of range")))
    }

    pub(crate) const fn identities(&self) -> &Identities {
        &self.identities
    }

    pub(crate) const fn settlement(&self) -> &Settlement {
        &self.settlement
    }

    pub(crate) const fn layout(&self) -> &mechcore_document::Layout {
        &self.layout
    }
}

pub(crate) fn tick_digest(tick: u32, state: &WorldSnapshot, events: &TransitionEvents) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&tick.to_le_bytes());
    let state_bytes = serde_json::to_vec(state).expect("serialize snapshot");
    let event_bytes = serde_json::to_vec(events).expect("serialize events");
    hasher.update(&(state_bytes.len() as u64).to_le_bytes());
    hasher.update(&state_bytes);
    hasher.update(&(event_bytes.len() as u64).to_le_bytes());
    hasher.update(&event_bytes);
    *hasher.finalize().as_bytes()
}

struct MemoryFrameSink {
    layout: mechcore_document::Layout,
    ticks: Vec<TickFrame>,
    hasher: blake3::Hasher,
}

impl FrameSink for MemoryFrameSink {
    type Output = MemoryFrames;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        header.validate()
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        let expected = u32::try_from(self.ticks.len()).unwrap_or(u32::MAX);
        validate_tick_frame(frame, expected)?;
        self.hasher
            .update(&tick_digest(frame.tick, &frame.state, &frame.events));
        self.ticks.push(frame.clone());
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        mut self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<MemoryFrames> {
        let last = self
            .ticks
            .last()
            .ok_or_else(|| mechcore_frame::Error::invalid("empty fight"))?;
        validate_settlement_formations(&last.state.formations, settlement)?;
        let settlement_bytes = serde_json::to_vec(settlement)
            .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?;
        self.hasher.update(&settlement_bytes);
        Ok(MemoryFrames {
            layout: self.layout,
            identities: identities.clone(),
            settlement: settlement.clone(),
            ticks: self.ticks,
            hash: *self.hasher.finalize().as_bytes(),
        })
    }
}

struct HashFrameSink {
    expected: u32,
    last_formations: Vec<mechcore_frame::FormationState>,
    hasher: blake3::Hasher,
}

impl FrameSink for HashFrameSink {
    type Output = [u8; 32];

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        header.validate()
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        validate_tick_frame(frame, self.expected)?;
        self.expected = self.expected.saturating_add(1);
        self.last_formations.clone_from(&frame.state.formations);
        self.hasher
            .update(&tick_digest(frame.tick, &frame.state, &frame.events));
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        mut self,
        _identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<[u8; 32]> {
        validate_settlement_formations(&self.last_formations, settlement)?;
        let settlement_bytes = serde_json::to_vec(settlement)
            .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?;
        self.hasher.update(&settlement_bytes);
        Ok(*self.hasher.finalize().as_bytes())
    }
}

pub(crate) fn record_layout(
    catalog: &SimulationCatalog,
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
) -> crate::Result<StreamSimulationResult<MemoryFrames>> {
    crate::simulate_into_pipelined(
        catalog,
        layout,
        options,
        MemoryFrameSink {
            layout: layout.clone(),
            ticks: Vec::new(),
            hasher: blake3::Hasher::new(),
        },
    )
}

pub(crate) fn hash_layout(
    catalog: &SimulationCatalog,
    layout: &mechcore_document::Layout,
    options: &SimulationOptions<'_>,
) -> crate::Result<StreamSimulationResult<[u8; 32]>> {
    crate::simulate_into_pipelined(
        catalog,
        layout,
        options,
        HashFrameSink {
            expected: 0,
            last_formations: Vec::new(),
            hasher: blake3::Hasher::new(),
        },
    )
}

/// Shared compiled catalog backed by the in-memory `mechcore_modpack::testing` sandbox pack.
pub(crate) fn sandbox_catalog() -> &'static SimulationCatalog {
    static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        SimulationCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
            .expect("compile sandbox catalog")
    })
}

/// Fluent mutable builder over a cloned in-memory sandbox [`ModPack`].
#[derive(Clone)]
pub(crate) struct PackDraft {
    pack: ModPack,
}

impl PackDraft {
    pub(crate) fn sandbox() -> Self {
        Self {
            pack: mechcore_modpack::testing::sandbox_pack().clone(),
        }
    }

    pub(crate) fn into_pack(self) -> ModPack {
        self.pack
    }

    pub(crate) fn rules_mut(&mut self, f: impl FnOnce(&mut PackRules)) -> &mut Self {
        f(Arc::make_mut(&mut self.pack.rules));
        self
    }

    pub(crate) fn tech(&mut self, unit: &str, slug: &str, effects: Vec<Effect>) -> &mut Self {
        self.rules_mut(|rules| {
            rules
                .units
                .get_mut(unit)
                .unwrap_or_else(|| panic!("unknown unit {unit}"))
                .technologies
                .insert(slug.to_owned(), tech_spec(effects));
        })
    }

    pub(crate) fn tech_spec(&mut self, unit: &str, slug: &str, spec: TechSpec) -> &mut Self {
        self.rules_mut(|rules| {
            rules
                .units
                .get_mut(unit)
                .unwrap_or_else(|| panic!("unknown unit {unit}"))
                .technologies
                .insert(slug.to_owned(), spec);
        })
    }

    pub(crate) fn tech_json(&mut self, unit: &str, slug: &str, json: &str) -> &mut Self {
        let spec: TechSpec = serde_json::from_str(json).expect("parse TechSpec JSON");
        self.tech_spec(unit, slug, spec)
    }

    pub(crate) fn behavior_tech(&mut self, unit: &str, slug: &str, json: &str) -> &mut Self {
        let effect: BehaviorEffect = serde_json::from_str(json).expect("parse BehaviorEffect JSON");
        self.tech(unit, slug, vec![Effect::Behavior(effect)])
    }

    pub(crate) fn equipment(&mut self, slug: &str, effects: Vec<Effect>) -> &mut Self {
        self.rules_mut(|rules| {
            rules.equipments.insert(
                slug.to_owned(),
                EquipmentSpec {
                    card: None,
                    economy: None,
                    filter: None,
                    deferred: false,
                    effects,
                },
            );
        })
    }

    pub(crate) fn behavior_equipment(&mut self, slug: &str, json: &str) -> &mut Self {
        let effect: BehaviorEffect = serde_json::from_str(json).expect("parse BehaviorEffect JSON");
        self.equipment(slug, vec![Effect::Behavior(effect)])
    }

    pub(crate) fn power(
        &mut self,
        slug: &str,
        deployment: Option<BattleSkillDeploymentSpec>,
        effect: TacticEffectSpec,
    ) -> &mut Self {
        self.rules_mut(|rules| {
            rules.tactics.insert(
                slug.to_owned(),
                TacticSpec {
                    cooldown: TacticCooldownSpec {
                        initial: 0,
                        spent: 2,
                    },
                    card: None,
                    deployment,
                    effect,
                },
            );
        })
    }

    pub(crate) fn compile(&self) -> SimulationCatalog {
        SimulationCatalog::from_pack(&self.pack).expect("compile draft pack")
    }

    pub(crate) fn try_compile(&self) -> Result<SimulationCatalog, String> {
        SimulationCatalog::from_pack(&self.pack).map_err(|e| e.to_string())
    }
}

/// Concise constructor for a standard non-deferred [`TechSpec`].
pub(crate) fn tech_spec(effects: Vec<Effect>) -> TechSpec {
    TechSpec {
        supply: 100,
        emp_immune: false,
        deferred: false,
        init_order: None,
        effects,
    }
}

/// Concise constructor for a zeroed [`BuffSpec`] with explicit slug and duration.
pub(crate) fn base_buff(slug: &str, duration: f64) -> BuffSpec {
    BuffSpec {
        slug: slug.to_owned(),
        duration: BuffDuration::Seconds(duration),
        step_time: 0.0,
        debuff: false,
        invincible: false,
        disable_technology: false,
        disable_recover: false,
        clear_on_emp: false,
        exclude_units: Vec::new(),
        damage_rate: 0.0,
        amplify_damage_rate: 0.0,
        max_life_rate: 0.0,
        life_change_rate: 0.0,
        current_life_rate: 0.0,
        move_speed_rate: 0.0,
        move_speed_value: 0.0,
        attack_range_value: 0.0,
        attack_range_rate: 0.0,
        extra_attack_range_rate: 0.0,
        stacking: None,
        on_death_summon: None,
    }
}

/// Concise constructor for an EMP debuff [`BuffSpec`].
pub(crate) fn emp_buff(slug: &str, duration: f64, move_speed_rate: f64) -> BuffSpec {
    BuffSpec {
        debuff: true,
        disable_technology: true,
        move_speed_rate,
        ..base_buff(slug, duration)
    }
}

/// Concise constructor for a [`BuffTriggerEffect`] with common defaults.
pub(crate) fn buff_trigger(
    trigger: BuffTriggerKind,
    target: BuffTargetScope,
    buff: BuffSpec,
) -> BuffTriggerEffect {
    BuffTriggerEffect {
        trigger,
        target,
        filter: None,
        probability: 1.0,
        range: None,
        include_target_radius: false,
        delay: 0.0,
        interval: 0.0,
        continuous: false,
        queued: false,
        buff,
        spawn_terrain: None,
    }
}

#[derive(Default)]
struct SideDraft {
    units: Vec<String>,
    techs: BTreeMap<String, Vec<String>>,
    battle_skills: Vec<String>,
    contraptions: Vec<String>,
    constructions: Vec<String>,
    extra_lines: Vec<String>,
    next_index: usize,
}

impl SideDraft {
    fn add_unit(&mut self, name: &str, x: i64, y: i64, extra: Option<&str>) {
        let idx = self.next_index;
        self.next_index += 1;
        let suffix = extra.map_or_else(String::new, |s| format!(", {s}"));
        self.units.push(format!(
            "{{name: {name}, index: {idx}, position: {{x: {x}, y: {y}}}{suffix}}}"
        ));
    }

    fn write_yaml(&self, out: &mut String, label: &str) {
        if self.units.is_empty()
            && self.techs.is_empty()
            && self.battle_skills.is_empty()
            && self.contraptions.is_empty()
            && self.constructions.is_empty()
            && self.extra_lines.is_empty()
        {
            return;
        }
        let _ = writeln!(out, "{label}:");
        if !self.techs.is_empty() {
            let _ = writeln!(out, "  techs:");
            for (unit, list) in &self.techs {
                let _ = writeln!(out, "    {unit}: [{}]", list.join(", "));
            }
        }
        if !self.units.is_empty() {
            let _ = writeln!(out, "  units:");
            for entry in &self.units {
                let _ = writeln!(out, "    - {entry}");
            }
        }
        if !self.battle_skills.is_empty() {
            let _ = writeln!(out, "  battle_skills:");
            for entry in &self.battle_skills {
                let _ = writeln!(out, "    - {entry}");
            }
        }
        if !self.contraptions.is_empty() {
            let _ = writeln!(out, "  contraptions:");
            for entry in &self.contraptions {
                let _ = writeln!(out, "    - {entry}");
            }
        }
        if !self.constructions.is_empty() {
            let _ = writeln!(out, "  constructions:");
            for entry in &self.constructions {
                let _ = writeln!(out, "    - {entry}");
            }
        }
        for line in &self.extra_lines {
            let _ = writeln!(out, "  {line}");
        }
    }
}

/// Concise builder for `kind: layout` test documents.
pub(crate) struct LayoutDraft {
    round: u32,
    seed: i32,
    blue: SideDraft,
    red: SideDraft,
}

impl LayoutDraft {
    pub(crate) fn new() -> Self {
        Self {
            round: 1,
            seed: 42,
            blue: SideDraft::default(),
            red: SideDraft::default(),
        }
    }

    pub(crate) fn round(mut self, round: u32) -> Self {
        self.round = round;
        self
    }

    pub(crate) fn seed(mut self, seed: i32) -> Self {
        self.seed = seed;
        self
    }

    pub(crate) fn blue(mut self, name: &str, x: i64, y: i64) -> Self {
        self.blue.add_unit(name, x, y, None);
        self
    }

    pub(crate) fn blue_opts(mut self, name: &str, x: i64, y: i64, opts: &str) -> Self {
        self.blue.add_unit(name, x, y, Some(opts));
        self
    }

    pub(crate) fn red(mut self, name: &str, x: i64, y: i64) -> Self {
        self.red.add_unit(name, x, y, None);
        self
    }

    pub(crate) fn red_opts(mut self, name: &str, x: i64, y: i64, opts: &str) -> Self {
        self.red.add_unit(name, x, y, Some(opts));
        self
    }

    pub(crate) fn blue_tech(mut self, unit: &str, techs: &[&str]) -> Self {
        self.blue
            .techs
            .entry(unit.to_owned())
            .or_default()
            .extend(techs.iter().map(|s| (*s).to_owned()));
        self
    }

    pub(crate) fn red_tech(mut self, unit: &str, techs: &[&str]) -> Self {
        self.red
            .techs
            .entry(unit.to_owned())
            .or_default()
            .extend(techs.iter().map(|s| (*s).to_owned()));
        self
    }

    pub(crate) fn blue_power(mut self, entry: &str) -> Self {
        self.blue.battle_skills.push(entry.to_owned());
        self
    }

    pub(crate) fn red_power(mut self, entry: &str) -> Self {
        self.red.battle_skills.push(entry.to_owned());
        self
    }

    pub(crate) fn blue_contraption(mut self, entry: &str) -> Self {
        self.blue.contraptions.push(entry.to_owned());
        self
    }

    pub(crate) fn red_contraption(mut self, entry: &str) -> Self {
        self.red.contraptions.push(entry.to_owned());
        self
    }

    pub(crate) fn blue_construction(mut self, entry: &str) -> Self {
        self.blue.constructions.push(entry.to_owned());
        self
    }

    pub(crate) fn red_construction(mut self, entry: &str) -> Self {
        self.red.constructions.push(entry.to_owned());
        self
    }

    pub(crate) fn blue_raw(mut self, line: &str) -> Self {
        self.blue.extra_lines.push(line.to_owned());
        self
    }

    pub(crate) fn red_raw(mut self, line: &str) -> Self {
        self.red.extra_lines.push(line.to_owned());
        self
    }

    pub(crate) fn to_yaml(&self) -> String {
        let mut out = format!("kind: layout\nround: {}\nseed: {}\n", self.round, self.seed);
        self.blue.write_yaml(&mut out, "blue");
        self.red.write_yaml(&mut out, "red");
        out
    }

    pub(crate) fn sim(&self, catalog: &SimulationCatalog) -> Simulation {
        build_sim(catalog, self.to_yaml().as_bytes())
    }

    pub(crate) fn record(&self, catalog: &SimulationCatalog) -> MemoryFrames {
        let layout = catalog
            .document
            .parse_layout_yaml(self.to_yaml().as_bytes())
            .expect("parse draft layout");
        record_layout(catalog, &layout, &SimulationOptions::default())
            .expect("simulate draft layout")
            .output
            .expect("memory frames")
    }
}

/// Parses `yaml`, prepares the fight, enters tick 0, and returns the live [`Simulation`].
pub(crate) fn build_sim(catalog: &SimulationCatalog, yaml: &[u8]) -> Simulation {
    Simulation::test_build(catalog, yaml)
}

/// Returns the first actor `unit_id` belonging to `team`.
pub(crate) fn unit_on(sim: &Simulation, team: u32) -> u64 {
    sim.test_unit_on(team)
}

/// Returns the first actor `unit_id` matching `(team, type_name)`.
pub(crate) fn unit_of(sim: &Simulation, team: u32, type_name: &str) -> u64 {
    sim.test_unit_of(team, type_name)
}

/// Returns the first actor `unit_id` matching `(team, formation_index)`.
pub(crate) fn unit_by_index(sim: &Simulation, team: u32, formation_index: i32) -> u64 {
    sim.test_unit_by_index(team, formation_index)
}

/// Returns sorted actor `unit_id`s belonging to `team`.
pub(crate) fn units_on(sim: &Simulation, team: u32) -> Vec<u64> {
    sim.test_units_on(team)
}

/// Advances `sim` through `from..=to`, asserting every tick succeeds.
pub(crate) fn step_ticks(sim: &mut Simulation, from: u32, to: u32) {
    sim.test_step_ticks(from, to);
}
