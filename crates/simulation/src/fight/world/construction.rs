//! Deployed fortification structure combat side-table (`ConstructionSystem`).
//!
//! Structure health, bounding box, and liveness live in [`BuildingState`],
//! while armed turret weapons run through the shared [`SkillManager`] and
//! [`Attacker`] view without adding locomotion or extra fields to unit
//! [`Actor`]s.

use super::*;
use crate::fight::math::{
    fpoint_equal, fpoint_greater_or_equal, fpoint_greater_than, fpoint_less_or_equal,
    fpoint_less_than,
};
use crate::fight::skill::Flow;
use crate::layout::StructureBlock;
use mechcore_modpack::{
    BehaviorHook, BehaviorTimerSlot, CompareOp, CompiledBehavior, CompiledBehaviorAction,
    CompiledGuard, CompiledTrigger,
};

/// Live behavior state-machine instance owned by an armed [`Construction`].
#[derive(Debug, Clone)]
pub(in crate::fight) struct ConstructionBehavior {
    machine: std::sync::Arc<CompiledBehavior>,
    pub(in crate::fight) locals: behavior::Locals,
    current_state: usize,
    pub(in crate::fight) counter: i32,
    timer_q32: i64,
    delay_timer_q32: i64,
}

impl ConstructionBehavior {
    fn new(machine: &std::sync::Arc<CompiledBehavior>) -> Self {
        let current_state = machine.initial_state;
        let mut inst = Self {
            locals: behavior::Locals::new(machine.local_count),
            machine: machine.clone(),
            current_state,
            counter: 0,
            timer_q32: 0,
            delay_timer_q32: 0,
        };
        inst.apply_local_actions(&machine.states[current_state].on_enter);
        inst
    }

    const fn timer(&self, slot: BehaviorTimerSlot) -> i64 {
        match slot {
            BehaviorTimerSlot::Primary => self.timer_q32,
            BehaviorTimerSlot::Delay => self.delay_timer_q32,
        }
    }

    const fn timer_mut(&mut self, slot: BehaviorTimerSlot) -> &mut i64 {
        match slot {
            BehaviorTimerSlot::Primary => &mut self.timer_q32,
            BehaviorTimerSlot::Delay => &mut self.delay_timer_q32,
        }
    }

    fn eval_guard(&self, guard: &CompiledGuard, slot_reloading: bool) -> bool {
        match guard {
            CompiledGuard::Always => true,
            CompiledGuard::All(gs) => gs.iter().all(|g| self.eval_guard(g, slot_reloading)),
            CompiledGuard::Any(gs) => gs.iter().any(|g| self.eval_guard(g, slot_reloading)),
            CompiledGuard::Not(g) => !self.eval_guard(g, slot_reloading),
            CompiledGuard::SlotIs { slot } => slot == "main",
            CompiledGuard::SlotReloading => slot_reloading,
            CompiledGuard::Counter { op, value } => compare_i32(self.counter, *op, *value),
            CompiledGuard::Compare {
                left,
                right,
                op,
                approx,
            } => compare_q32(
                self.locals.eval(left),
                *op,
                self.locals.eval(right),
                !*approx,
            ),
            CompiledGuard::Timer {
                slot,
                op,
                value_q32,
                exact,
                after_step,
            } => {
                let lhs = if *after_step {
                    self.timer(*slot).saturating_add(NATIVE_LOGIC_DELTA_Q32)
                } else {
                    self.timer(*slot)
                };
                compare_q32(lhs, *op, *value_q32, *exact)
            }
            _ => false,
        }
    }

    fn apply_local_actions(&mut self, actions: &[CompiledBehaviorAction]) {
        for action in actions {
            match action {
                CompiledBehaviorAction::Assign { slot, value } => self.locals.assign(*slot, value),
                CompiledBehaviorAction::SetCounter { value } => self.counter = *value,
                CompiledBehaviorAction::SetCounterSteps { duration_q32 } => {
                    self.counter =
                        i32::try_from(crate::fight::math::seconds_q32_to_steps(*duration_q32))
                            .unwrap_or(i32::MAX);
                }
                CompiledBehaviorAction::AddCounter { by } => {
                    self.counter = self.counter.saturating_add(*by);
                }
                CompiledBehaviorAction::SetTimer { slot, value_q32 } => {
                    *self.timer_mut(*slot) = *value_q32;
                }
                CompiledBehaviorAction::AdvanceTimer { slot } => {
                    let t = self.timer_mut(*slot);
                    *t = t.saturating_add(NATIVE_LOGIC_DELTA_Q32);
                }
                _ => {}
            }
        }
    }
}

const fn compare_i32(lhs: i32, op: CompareOp, rhs: i32) -> bool {
    match op {
        CompareOp::Lt => lhs < rhs,
        CompareOp::Le => lhs <= rhs,
        CompareOp::Eq => lhs == rhs,
        CompareOp::Ne => lhs != rhs,
        CompareOp::Ge => lhs >= rhs,
        CompareOp::Gt => lhs > rhs,
    }
}

fn compare_q32(lhs: i64, op: CompareOp, rhs: i64, exact: bool) -> bool {
    if exact {
        return match op {
            CompareOp::Lt => lhs < rhs,
            CompareOp::Le => lhs <= rhs,
            CompareOp::Eq => lhs == rhs,
            CompareOp::Ne => lhs != rhs,
            CompareOp::Ge => lhs >= rhs,
            CompareOp::Gt => lhs > rhs,
        };
    }
    match op {
        CompareOp::Lt => fpoint_less_than(lhs, rhs),
        CompareOp::Le => fpoint_less_or_equal(lhs, rhs),
        CompareOp::Eq => fpoint_equal(lhs, rhs),
        CompareOp::Ne => !fpoint_equal(lhs, rhs),
        CompareOp::Ge => fpoint_greater_or_equal(lhs, rhs),
        CompareOp::Gt => fpoint_greater_than(lhs, rhs),
    }
}

/// One armed fortification structure capable of running a weapon skill.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Construction {
    pub(in crate::fight) team: u32,
    pub(in crate::fight) x: i64,
    pub(in crate::fight) z: i64,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    /// Collision radius used for edge-to-edge reach calculations, in space units.
    pub(in crate::fight) radius: i64,
    /// Static weapon configuration compiled from the structure spec.
    pub(in crate::fight) attack: AttackConfig,
    /// Effective attack damage after active building buff overlays.
    pub(in crate::fight) attack_damage: i64,
    /// Per-tick weapon turn increment in Q32.32 degrees.
    pub(in crate::fight) turn_q32: i64,
    /// Whether target searching is enabled for this structure.
    pub(in crate::fight) searches: bool,
    pub(in crate::fight) skills: SkillManager,
    /// Live behavior FSM instances declared on this fortification (e.g. magazine reload).
    pub(in crate::fight) behaviors: Vec<ConstructionBehavior>,
}

impl Construction {
    pub(in crate::fight) fn new(
        building: &BuildingState,
        attack: AttackConfig,
        rotate_speed_mdeg: i64,
        searches: bool,
        behaviors: &[std::sync::Arc<CompiledBehavior>],
    ) -> Self {
        let kind = SkillKind::of(&attack.path);
        Self {
            team: building.team_id,
            x: building_x(building),
            z: building_z(building),
            x_q32: building.position.x,
            z_q32: building.position.z,
            radius: building_radius(building),
            attack_damage: attack.base_damage,
            attack,
            turn_q32: q32_mul(
                mdeg_to_degrees_q32(rotate_speed_mdeg),
                NATIVE_LOGIC_DELTA_Q32,
            ),
            searches,
            // Blue faces +Z (0 degrees) and Red faces -Z (180 degrees).
            skills: SkillManager::new(Skill::new(
                vec![if building.team_id == 0 {
                    0
                } else {
                    180_i64 << 32
                }],
                None,
                kind,
            )),
            behaviors: behaviors.iter().map(ConstructionBehavior::new).collect(),
        }
    }
}

/// Side-table owning all deployed fortification structure state outside unit
/// [`Actor`]s and map towers.
#[derive(Debug, Default)]
pub(in crate::fight) struct ConstructionSystem {
    /// Armed firing constructions keyed by normalized building ID.
    pub(in crate::fight) active: BTreeMap<u64, Construction>,
    /// All deployed fortification structure building IDs (walls and turrets).
    pub(in crate::fight) blocks: BTreeSet<u64>,
    /// Buildings excluded from normal target selection (passive walls).
    pub(in crate::fight) unsearchable: BTreeSet<u64>,
    /// Structures eligible to receive tower-destruction debuffs.
    pub(in crate::fight) tower_buffed: BTreeSet<u64>,
}

/// Initializes the firing constructions map from compiled [`StructureBlock`]s
/// and normalized [`BuildingState`]s.
pub(in crate::fight) fn initialize_constructions(
    buildings: &[BuildingState],
    placed: &[StructureBlock],
) -> Result<BTreeMap<u64, Construction>> {
    let mut active = BTreeMap::new();
    for block in placed {
        let Some(attack) = &block.skill else {
            continue;
        };
        let building = buildings
            .iter()
            .find(|building| {
                building.team_id == block.team
                    && building.building_type_id == block.building_type_id
                    && building.position.x == space_to_q32(block.x)
                    && building.position.z == space_to_q32(block.z)
            })
            .ok_or_else(|| Error::new("an armed structure block is absent from the board"))?;
        active.insert(
            building.building_id,
            Construction::new(
                building,
                attack.clone(),
                block.rotate_speed_mdeg,
                block.searchable,
                &block.behaviors,
            ),
        );
    }
    Ok(active)
}

impl Simulation {
    /// Returns whether `target` is a deployed fortification structure block
    /// (as opposed to a map tower).
    pub(in crate::fight) fn is_construction(&self, target: FightActorRef) -> bool {
        matches!(target, FightActorRef::Building(id) if self.constructions.blocks.contains(&id))
    }

    /// Projects a searchable firing construction's weapon and lock state for
    /// MCFR snapshots; returns `None` for towers and passive walls.
    pub(in crate::fight) fn building_skill(
        &self,
        building_id: u64,
    ) -> Option<mechcore_frame::BuildingSkill> {
        let construction = self
            .constructions
            .active
            .get(&building_id)
            .filter(|construction| construction.searches)?;
        let skill = &construction.skills.main;
        Some(mechcore_frame::BuildingSkill {
            lock_target: skill.lock_target.map(FightActorRef::object_ref),
            weapons: skill
                .weapon_rotations_q32
                .iter()
                .enumerate()
                .map(|(weapon, &rotation)| mechcore_frame::BuildingWeapon {
                    rotation,
                    weapon_index: construction.attack.weapons.index(weapon),
                })
                .collect(),
        })
    }

    /// Steps one armed construction for the current tick: updates its skill
    /// state machine, starts/releases attacks in reach, and turns its weapon
    /// toward its lock target.
    pub(in crate::fight) fn step_construction(
        &mut self,
        building_id: u64,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let owner = FightActorRef::Building(building_id);
        if !self.fight_actor_is_alive(owner) {
            let skill = self.skill_mut(SkillRef::main(owner));
            skill.drop_lock();
            skill.set_phase(FightSkillPhase::Idle);
            return Ok(());
        }
        let attack_state_before = matches!(
            self.skill(SkillRef::main(owner)).state,
            super::skill::SkillState::Attack(_)
        );
        if let Some(update) =
            self.update_skill(SkillRef::main(owner), step, target_search_order, events)?
        {
            self.attack_in_reach(SkillRef::main(owner), step, update, events)?;
        }
        let skill = self.skill_mut(SkillRef::main(owner));
        if attack_state_before && matches!(skill.state, super::skill::SkillState::Attack(_)) {
            skill.refresh_search_target_time();
        }
        self.turn_construction_weapon(building_id);
        Ok(())
    }

    /// Starts or continues an attack for a stationary construction skill whose
    /// target is in reach, releasing immediately if its attack point is due.
    pub(in crate::fight) fn attack_in_reach(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        update: SkillUpdate,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let skill = self.skill(skill_ref);
        let Some(target) = skill
            .attack_target()
            .or_else(|| skill.active_shield_target().and(skill.lock_target))
        else {
            return Ok(());
        };
        // Standard and area skills require the target to be in attack range;
        // support skills only require a living lock target.
        if self.skill(skill_ref).kind != SkillKind::Support
            && !self.target_in_attack_range(skill_ref, target)
        {
            return Ok(());
        }
        // Idle skills must pass their start-attack precondition before entering attack.
        if matches!(
            self.skill(skill_ref).state,
            super::skill::SkillState::Idle { .. }
        ) && !self.may_start_attack(skill_ref)?
        {
            return Ok(());
        }
        let entered_attack = self.skill(skill_ref).phase() == FightSkillPhase::Idle;
        let in_attack_angle = self.target_in_attack_angle(skill_ref, target);
        self.try_start_attack(
            skill_ref,
            step,
            target,
            entered_attack,
            in_attack_angle,
            update.prepare_finished,
        )?;
        if self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| pending.step == step)
        {
            let _ = self.release(skill_ref, events)?;
        }
        Ok(())
    }

    /// Dispatches `OnSlotBlowCommitted` to all behavior FSMs on `building_id`.
    pub(in crate::fight) fn on_construction_slot_blow_committed(&mut self, building_id: u64) {
        let Some(construction) = self.constructions.active.get_mut(&building_id) else {
            return;
        };
        for beh in &mut construction.behaviors {
            let machine = beh.machine.clone();
            let matched = machine.transitions.iter().find_map(|tr| {
                (tr.on == CompiledTrigger::Hook(BehaviorHook::OnSlotBlowCommitted)
                    && tr.from.matches(beh.current_state)
                    && beh.eval_guard(&tr.guard, false))
                .then_some((tr.to, &tr.actions))
            });
            let Some((next_state, actions)) = matched else {
                continue;
            };
            beh.apply_local_actions(actions);
            if next_state != beh.current_state {
                beh.current_state = next_state;
                beh.apply_local_actions(&machine.states[next_state].on_enter);
            }
        }
    }

    /// Dispatches `OnSlotPreUpdate` to all behavior FSMs on `building_id`.
    /// Returns [`Flow::Done`] when the construction is reloading or just
    /// completed reloading on this tick (preserving lock and skipping firing).
    pub(in crate::fight) fn on_construction_slot_pre_update(&mut self, building_id: u64) -> Flow {
        let Some(construction) = self.constructions.active.get_mut(&building_id) else {
            return Flow::Next;
        };
        let mut consumed = false;
        for beh in &mut construction.behaviors {
            let slot_reloading =
                matches!(construction.skills.main.state, skill::SkillState::Reloading);
            let machine = beh.machine.clone();
            let matched = machine.transitions.iter().find_map(|tr| {
                (tr.on == CompiledTrigger::Hook(BehaviorHook::OnSlotPreUpdate)
                    && tr.from.matches(beh.current_state)
                    && beh.eval_guard(&tr.guard, slot_reloading))
                .then_some((tr.to, &tr.actions))
            });
            let Some((next_state, actions)) = matched else {
                continue;
            };
            beh.apply_local_actions(actions);
            for action in actions {
                match action {
                    CompiledBehaviorAction::BeginSlotReload { slot } if slot == "main" => {
                        construction.skills.main.enter(skill::SkillState::Reloading);
                        consumed = true;
                    }
                    CompiledBehaviorAction::FinishSlotReload { slot } if slot == "main" => {
                        construction
                            .skills
                            .main
                            .enter(skill::SkillState::Idle { ready_step: None });
                        construction.skills.main.search_target_time =
                            crate::fight::SEARCH_TARGET_RESET_TICKS;
                        consumed = true;
                    }
                    _ => {}
                }
            }
            if next_state != beh.current_state {
                beh.current_state = next_state;
                beh.apply_local_actions(&machine.states[next_state].on_enter);
            }
        }
        if consumed || matches!(construction.skills.main.state, skill::SkillState::Reloading) {
            Flow::Done
        } else {
            Flow::Next
        }
    }

    /// Rotates the construction's weapon toward its locked target at its
    /// configured turn speed.
    fn turn_construction_weapon(&mut self, building_id: u64) {
        let owner = FightActorRef::Building(building_id);
        let Some(target) = self
            .skill(SkillRef::main(owner))
            .lock_target
            .and_then(|target| self.fight_actor(target))
        else {
            return;
        };
        let bearing_q32 = self
            .attacker(owner)
            .expect("construction identity is stable")
            .bearing_q32(target.x_q32, target.z_q32);
        self.turn_weapons_towards(SkillRef::main(owner), bearing_q32);
    }
}
