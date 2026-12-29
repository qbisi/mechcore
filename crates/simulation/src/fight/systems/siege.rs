//! L1 stationary siege-stance side-table (`SiegeSystem`).
//!
//! Declaratively executes [`BoundSiegeMode`] effects without adding fields to
//! [`Actor`] or [`Placement`]:
//! - Non-travelling units enter `Entrenched` before `S(0)` (writing reversible
//!   `SIEGE_SOURCE` overlays, scaling full life, locking motion to `Stopped`,
//!   and reporting `siege_elapsed = Some(0)`).
//! - Travelling units enter `Entrenched` upon flank arrival (`finish_travel`).
//! - While `Entrenched`, the idle timer resets to `0` on every main-skill
//!   attack blow or whenever any living opposing **unit** (excluding buildings)
//!   lies within main effective attack range; otherwise it advances by
//!   `NATIVE_LOGIC_DELTA_Q32` per tick.
//! - Once `elapsed >= duration` (checked before incrementing, or forced
//!   immediately by EMP disable on non-`emp_immune` technologies), the stance
//!   withdraws its overlay, scales life proportionally via `refresh_life_data`,
//!   clears `siege_elapsed`, and holds `MotionState::Stopped` through
//!   `animation_delay` before releasing the unit to move.

use std::collections::BTreeMap;

use mechcore_mcfr::MotionState;

use crate::{
    Result,
    data::{Channel, Correction, Entry, Index},
    modifier::BoundSiegeMode,
};

use super::{
    ActorMap, FightActorRef, NATIVE_LOGIC_DELTA_Q32, Simulation, SkillRef,
    math::{fpoint_greater_or_equal, space_to_q32},
};

/// Overlay source tag written by active stationary siege stances.
pub(in crate::fight) const SIEGE_SOURCE: &str = "SiegeMode";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SiegePhase {
    WaitingArrival,
    Entrenched {
        elapsed_q32: i64,
        emp_forced_exit: bool,
    },
    Unpacking {
        elapsed_q32: i64,
    },
    Done,
}

#[derive(Debug, Clone)]
struct SiegeInstance {
    spec: BoundSiegeMode,
    phase: SiegePhase,
}

/// Side-table managing stationary siege-stance units across a fight.
#[derive(Debug, Default)]
pub(in crate::fight) struct SiegeSystem {
    units: BTreeMap<u64, SiegeInstance>,
}

impl SiegeSystem {
    /// Seeds siege-stance entries from compiled per-formation siege specs,
    /// failing closed if a formation declares multiple conflicting siege modes.
    pub(in crate::fight) fn enter(
        actors: &ActorMap,
        formation_sieges: &BTreeMap<(u32, i32), Vec<BoundSiegeMode>>,
    ) -> Result<Self> {
        let mut system = Self::default();
        if formation_sieges.is_empty() {
            return Ok(system);
        }
        for (&unit_id, actor) in actors {
            let key = (actor.placement.team, actor.placement.formation_index);
            if let Some(specs) = formation_sieges.get(&key)
                && !specs.is_empty()
            {
                if specs.len() > 1 {
                    return Err(crate::Error::new(
                        "a formation cannot declare multiple siege_mode effects",
                    ));
                }
                let spec = specs[0];
                let phase = if actor.placement.travelling {
                    SiegePhase::WaitingArrival
                } else {
                    SiegePhase::Entrenched {
                        elapsed_q32: 0,
                        emp_forced_exit: false,
                    }
                };
                system.units.insert(unit_id, SiegeInstance { spec, phase });
            }
        }
        Ok(system)
    }

    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.units.is_empty()
    }

    /// Returns whether `unit_id` is currently immobilized in siege stance
    /// (either `Entrenched` or `Unpacking`).
    #[inline]
    pub(in crate::fight) fn is_immobilized(&self, unit_id: u64) -> bool {
        !self.units.is_empty()
            && self.units.get(&unit_id).is_some_and(|inst| {
                matches!(
                    inst.phase,
                    SiegePhase::Entrenched { .. } | SiegePhase::Unpacking { .. }
                )
            })
    }

    /// Returns MCFR `siege_elapsed` when `unit_id` is actively `Entrenched`.
    #[inline]
    pub(in crate::fight) fn siege_elapsed(&self, unit_id: u64) -> Option<i64> {
        if self.units.is_empty() {
            return None;
        }
        match self.units.get(&unit_id)?.phase {
            SiegePhase::Entrenched { elapsed_q32, .. } => Some(elapsed_q32),
            SiegePhase::WaitingArrival | SiegePhase::Unpacking { .. } | SiegePhase::Done => None,
        }
    }
}

fn siege_entries(spec: BoundSiegeMode) -> Vec<(Channel, Entry)> {
    let mut entries = Vec::new();
    let push_rate = |out: &mut Vec<(Channel, Entry)>, raw: i64, channel: Channel, index: Index| {
        if raw == 0 {
            return;
        }
        let correction = if raw > 0 {
            Correction::Rate {
                add: raw,
                reduce: 0,
            }
        } else {
            Correction::Rate {
                add: 0,
                reduce: -raw,
            }
        };
        out.push((
            channel,
            Entry {
                index,
                source: SIEGE_SOURCE.into(),
                correction,
            },
        ));
    };
    push_rate(
        &mut entries,
        spec.max_life_rate_q32,
        Channel::Unit,
        Index::MaxLife,
    );
    push_rate(
        &mut entries,
        spec.attack_interval_rate_q32,
        Channel::Skill,
        Index::AttackInterval,
    );
    if spec.attack_range_add_mm != 0 {
        entries.push((
            Channel::Skill,
            Entry {
                index: Index::AttackRange,
                source: SIEGE_SOURCE.into(),
                correction: Correction::Value(spec.attack_range_add_mm),
            },
        ));
    }
    entries
}

impl Simulation {
    /// Applies initial siege-stance overlays and `MotionState::Stopped` to all
    /// non-travelling siege units before `deploy_attack_intervals` and `S(0)`.
    pub(in crate::fight) fn enter_initial_siege_modes(&mut self) -> Result<()> {
        if self.siege.is_empty() {
            return Ok(());
        }
        let unit_ids: Vec<(u64, BoundSiegeMode)> = self
            .siege
            .units
            .iter()
            .filter_map(|(&uid, inst)| {
                matches!(inst.phase, SiegePhase::Entrenched { .. }).then_some((uid, inst.spec))
            })
            .collect();
        for (unit_id, spec) in unit_ids {
            self.apply_siege_overlay(unit_id, spec)?;
            let actor = self.actors.get_mut(&unit_id).expect("siege unit exists");
            actor.life = actor.stats.max_life();
            actor.motion.state = MotionState::Stopped;
            actor.motion.next_target_x_q32 = actor.x_q32;
            actor.motion.next_target_z_q32 = actor.z_q32;
            actor.motion.next_speed_q32 = 0;
        }
        Ok(())
    }

    fn apply_siege_overlay(&mut self, unit_id: u64, spec: BoundSiegeMode) -> Result<()> {
        {
            let actor = self.actors.get_mut(&unit_id).expect("siege unit exists");
            for (channel, entry) in siege_entries(spec) {
                actor.stats.overlays.channel(channel).write(entry);
            }
        }
        self.refresh_unit_life_data(unit_id)
    }

    fn withdraw_siege_overlay(&mut self, unit_id: u64) -> Result<()> {
        {
            let actor = self.actors.get_mut(&unit_id).expect("siege unit exists");
            actor
                .stats
                .overlays
                .channel(Channel::Unit)
                .withdraw(SIEGE_SOURCE);
            actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .withdraw(SIEGE_SOURCE);
        }
        self.refresh_unit_life_data(unit_id)
    }

    /// Registers and activates a siege stance for a mid-battle joining summoned unit.
    pub(in crate::fight) fn join_siege_unit(
        &mut self,
        unit_id: u64,
        specs: &[BoundSiegeMode],
    ) -> Result<()> {
        if specs.is_empty() {
            return Ok(());
        }
        if specs.len() > 1 {
            return Err(crate::Error::new(
                "a unit cannot declare multiple siege_mode effects",
            ));
        }
        self.siege.units.insert(
            unit_id,
            SiegeInstance {
                spec: specs[0],
                phase: SiegePhase::WaitingArrival,
            },
        );
        self.on_siege_unit_arrived(unit_id)
    }

    /// Activates siege stance on an arriving flank-travelling unit (its
    /// arrival-tick entrenched check runs immediately afterwards in
    /// `step_all_siege_entrenched`).
    pub(in crate::fight) fn on_siege_unit_arrived(&mut self, unit_id: u64) -> Result<()> {
        let Some(spec) =
            self.siege.units.get(&unit_id).and_then(|inst| {
                matches!(inst.phase, SiegePhase::WaitingArrival).then_some(inst.spec)
            })
        else {
            return Ok(());
        };
        if !self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
            return Ok(());
        }
        if spec.affected_by_emp() && self.is_tech_disabled(unit_id) {
            if let Some(inst) = self.siege.units.get_mut(&unit_id) {
                inst.phase = SiegePhase::Done;
            }
            return Ok(());
        }
        if let Some(inst) = self.siege.units.get_mut(&unit_id) {
            inst.phase = SiegePhase::Entrenched {
                elapsed_q32: 0,
                emp_forced_exit: false,
            };
        }
        self.apply_siege_overlay(unit_id, spec)?;
        let actor = self.actors.get_mut(&unit_id).expect("siege unit exists");
        actor.motion.state = MotionState::Stopped;
        actor.motion.next_target_x_q32 = actor.x_q32;
        actor.motion.next_target_z_q32 = actor.z_q32;
        actor.motion.next_speed_q32 = 0;
        Ok(())
    }

    /// Re-entrenches a reborn unit that owns a siege stance, resetting its
    /// phase from `Done` back to `WaitingArrival` and restoring full entrenched
    /// life after overlays apply.
    pub(in crate::fight) fn on_siege_unit_reborn(&mut self, unit_id: u64) -> Result<()> {
        let Some(inst) = self.siege.units.get_mut(&unit_id) else {
            return Ok(());
        };
        inst.phase = SiegePhase::WaitingArrival;
        self.on_siege_unit_arrived(unit_id)?;
        if matches!(
            self.siege.units.get(&unit_id).map(|i| i.phase),
            Some(SiegePhase::Entrenched { .. })
        ) {
            let actor = self.actors.get_mut(&unit_id).expect("siege unit exists");
            actor.life = actor.stats.max_life();
        }
        Ok(())
    }

    /// Pre-unit unpacking timer advance: unlocks `MotionState::Stopped` once
    /// `animation_delay` has elapsed so motion transitions to `Moving` on that
    /// same tick.
    pub(in crate::fight) fn step_siege_unpacking(&mut self) {
        if self.siege.is_empty() || self.ending.stop_step.is_some() {
            return;
        }
        let unit_ids: Vec<u64> = self
            .siege
            .units
            .iter()
            .filter_map(|(&uid, inst)| {
                matches!(inst.phase, SiegePhase::Unpacking { .. }).then_some(uid)
            })
            .collect();
        for unit_id in unit_ids {
            if !self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
                continue;
            }
            let finished = {
                let inst = self.siege.units.get_mut(&unit_id).expect("unit exists");
                let SiegePhase::Unpacking { elapsed_q32 } = &mut inst.phase else {
                    continue;
                };
                *elapsed_q32 = elapsed_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                if fpoint_greater_or_equal(*elapsed_q32, inst.spec.animation_delay_q32) {
                    inst.phase = SiegePhase::Done;
                    true
                } else {
                    false
                }
            };
            if finished {
                let actor = self.actors.get_mut(&unit_id).expect("siege unit exists");
                if actor.motion.state == MotionState::Stopped {
                    actor.motion.state = MotionState::Idle;
                }
            }
        }
    }

    /// Resets an actively entrenched unit's idle countdown when its main skill
    /// releases an attack blow, unless an EMP-forced withdrawal is already pending.
    pub(in crate::fight) fn on_siege_unit_attacked(&mut self, unit_id: u64) {
        if self.siege.is_empty() {
            return;
        }
        let tech_disabled = self.is_tech_disabled(unit_id);
        if let Some(inst) = self.siege.units.get_mut(&unit_id)
            && let SiegePhase::Entrenched {
                elapsed_q32,
                emp_forced_exit,
            } = &mut inst.phase
            && !*emp_forced_exit
            && !(inst.spec.affected_by_emp() && tech_disabled)
        {
            *elapsed_q32 = 0;
        }
    }

    /// Post-deployment siege pass: steps every entrenched unit in deterministic
    /// update order (including flank arrivals and projectile-drain ticks).
    pub(in crate::fight) fn step_all_siege_entrenched(&mut self) -> Result<()> {
        if self.siege.is_empty() {
            return Ok(());
        }
        let unit_ids: Vec<u64> = self
            .units_in_update_order()
            .into_iter()
            .filter(|uid| {
                self.siege
                    .units
                    .get(uid)
                    .is_some_and(|inst| matches!(inst.phase, SiegePhase::Entrenched { .. }))
            })
            .collect();
        for unit_id in unit_ids {
            self.step_siege_entrenched(unit_id)?;
        }
        Ok(())
    }

    /// Per-unit post-deployment siege tick: checks `elapsed >= duration` first,
    /// then either resets `elapsed = 0` when an opposing living unit stands in
    /// main range or increments `elapsed += NATIVE_LOGIC_DELTA_Q32`.
    fn step_siege_entrenched(&mut self, unit_id: u64) -> Result<()> {
        let Some((spec, elapsed_q32, emp_forced_exit)) =
            self.siege
                .units
                .get(&unit_id)
                .and_then(|inst| match inst.phase {
                    SiegePhase::Entrenched {
                        elapsed_q32,
                        emp_forced_exit,
                    } => Some((inst.spec, elapsed_q32, emp_forced_exit)),
                    _ => None,
                })
        else {
            return Ok(());
        };
        if !self.actors.get(&unit_id).is_some_and(super::Actor::alive) {
            return Ok(());
        }
        if emp_forced_exit || fpoint_greater_or_equal(elapsed_q32, spec.duration_q32) {
            self.withdraw_siege_overlay(unit_id)?;
            if spec.animation_delay_q32 > 0 {
                if let Some(inst) = self.siege.units.get_mut(&unit_id) {
                    inst.phase = SiegePhase::Unpacking { elapsed_q32: 0 };
                }
            } else {
                if let Some(inst) = self.siege.units.get_mut(&unit_id) {
                    inst.phase = SiegePhase::Done;
                }
                let actor = self.actors.get_mut(&unit_id).expect("siege unit exists");
                if actor.motion.state == MotionState::Stopped {
                    actor.motion.state = MotionState::Idle;
                }
            }
            return Ok(());
        }
        let enemy_in_range = self.siege_enemy_unit_in_range(unit_id);
        if let Some(inst) = self.siege.units.get_mut(&unit_id)
            && let SiegePhase::Entrenched { elapsed_q32, .. } = &mut inst.phase
        {
            if enemy_in_range {
                *elapsed_q32 = 0;
            } else {
                *elapsed_q32 = elapsed_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            }
        }
        Ok(())
    }

    /// Returns whether any visible enemy unit or crystal (towers and
    /// interceptors, excluding fortification constructions) matching this unit's
    /// main-skill target domains stands within main effective attack range.
    fn siege_enemy_unit_in_range(&self, unit_id: u64) -> bool {
        let Some(attacker) = self.skill_attacker(SkillRef::main(FightActorRef::Unit(unit_id)))
        else {
            return false;
        };
        let enemies = self.range_targets(
            attacker.team,
            (attacker.x_q32, attacker.z_q32),
            space_to_q32(attacker.radius),
            space_to_q32(attacker.attack_range),
            attacker.targets,
        );
        enemies.into_iter().any(|candidate| match candidate {
            FightActorRef::Building(id) => !self.constructions.blocks.contains(&id),
            FightActorRef::Unit(_) => true,
        })
    }

    /// EMP hook: forces an entrenched non-`emp_immune` unit's `elapsed` to
    /// `duration` so it exits on its next siege tick check.
    pub(in crate::fight) fn on_siege_tech_disabled(&mut self, unit_id: u64) {
        if self.siege.is_empty() {
            return;
        }
        if let Some(inst) = self.siege.units.get_mut(&unit_id)
            && inst.spec.affected_by_emp()
            && let SiegePhase::Entrenched {
                elapsed_q32,
                emp_forced_exit,
            } = &mut inst.phase
        {
            *elapsed_q32 = inst.spec.duration_q32;
            *emp_forced_exit = true;
        }
    }

    /// Withdraws siege overlays when the host unit dies.
    pub(in crate::fight) fn on_siege_unit_dead(&mut self, unit_id: u64) -> Result<()> {
        if self.siege.is_empty() {
            return Ok(());
        }
        let was_entrenched = self.siege.units.get_mut(&unit_id).is_some_and(|inst| {
            let active = matches!(inst.phase, SiegePhase::Entrenched { .. });
            inst.phase = SiegePhase::Done;
            active
        });
        if was_entrenched {
            self.withdraw_siege_overlay(unit_id)?;
        }
        Ok(())
    }

    /// Withdraws all remaining entrenched siege overlays as the fight ends.
    pub(in crate::fight) fn on_siege_fight_ending(&mut self) -> Result<()> {
        if self.siege.is_empty() {
            return Ok(());
        }
        let entrenched: Vec<u64> = self
            .siege
            .units
            .iter()
            .filter_map(|(&uid, inst)| {
                matches!(inst.phase, SiegePhase::Entrenched { .. }).then_some(uid)
            })
            .collect();
        for unit_id in entrenched {
            if let Some(inst) = self.siege.units.get_mut(&unit_id) {
                inst.phase = SiegePhase::Done;
            }
            self.withdraw_siege_overlay(unit_id)?;
        }
        Ok(())
    }
}
