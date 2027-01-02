//! Combat-only projection of scoped perks. The static path never initializes a mode.
use crate::{Error, MechEngine};
use mechcore_document::battle::filter_side;
use mechcore_document::{FightOutcome, Layout, scope_rules};
use mechcore_mode::{ModeCatalog, ModeSnapshot, RoundTransition};
use mechcore_modpack::perks::CombatPack;
use serde_json::{Value, json};
use std::{path::Path, sync::atomic::AtomicBool};

pub struct PerkBattle {
    source: std::sync::Arc<CombatPack>,
    engine: MechEngine,
}

impl PerkBattle {
    /// # Errors
    /// Returns a source or simulator compilation error.
    pub fn load(paths: &[impl AsRef<Path>]) -> Result<Self, Error> {
        let pack = mechcore_modpack::ModPack::load_closure(paths).map_err(Error::refused)?;
        let engine = MechEngine::from_pack(&pack)?;
        Self::from_engine(engine)
    }

    pub(crate) fn from_engine(engine: MechEngine) -> Result<Self, Error> {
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
        self.project_board(state, &slug).map(Some)
    }

    pub(crate) fn project_board(&self, state: &ModeSnapshot, slug: &str) -> Result<Value, String> {
        let map = self
            .engine
            .rules()
            .map(slug)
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
        Ok(layout)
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
    pub fn compile(&self, doc: Value) -> Result<Layout, String> {
        let rules = self.engine.rules();
        let layout = mechcore_document::scope_rules(rules, || {
            mechcore_document::battle::parse_layout_value(doc)
        })?;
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
