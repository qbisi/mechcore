//! Combat skill state machine, weapon group orchestration, and blow timing.

mod check;
mod group;
mod perform;
mod preemptive;
#[cfg(test)]
mod tests;

pub(in crate::fight) use perform::Launch;
pub(in crate::fight) use preemptive::{MainPreemption, PreemptionHolder, PreemptionKind};

use super::*;

/// Sentinel attack count while no attack cycle has begun.
pub(in crate::fight) const ATTACK_COUNT_RESET: i32 = -1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct PendingRelease {
    pub(in crate::fight) step: u64,
    pub(in crate::fight) target: FightActorRef,
    /// Backswing wait duration fitted when this blow began.
    pub(in crate::fight) backswing_steps: u64,
}

#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct PendingProjectileRelease {
    pub(in crate::fight) step: u64,
    pub(in crate::fight) target_kind: ObjectKind,
    pub(in crate::fight) target: u64,
    /// Initial aimed landing coordinates (range-clamped target position plus scatter offset).
    pub(in crate::fight) target_x_q32: i64,
    pub(in crate::fight) target_y_q32: i64,
    pub(in crate::fight) target_z_q32: i64,
    /// Scatter offset alone, applied relative to the live target position for homing shots.
    pub(in crate::fight) offset_x_q32: i64,
    pub(in crate::fight) offset_z_q32: i64,
    /// Range-limited aim before scattering `(x, z, y)` in Q32.32, used to scale pre-flight climb.
    pub(in crate::fight) climb_target: (i64, i64, i64),
    /// Whether each subsequent shot re-aims at the target's live position at release
    /// (bursts without scatter offsets draw no initial points).
    pub(in crate::fight) aims_at_release: bool,
    /// True when an evenly-allocated burst ran out of living targets and fires targetless.
    pub(in crate::fight) targetless: bool,
    pub(in crate::fight) weapon_index: usize,
    /// Flat skill slot index firing this projectile.
    pub(in crate::fight) skill_slot: usize,
    /// Captured 0-based `attack_count` for the blow that launched this burst.
    pub(in crate::fight) attack_index: usize,
}

/// Live target-allocation state for an evenly-allocated multi-target burst.
#[derive(Debug, Clone)]
pub(in crate::fight) struct EvenlyAllocated {
    pub(in crate::fight) targets: Vec<FightActorRef>,
    pub(in crate::fight) offsets: BTreeMap<FightActorRef, Vec<(i64, i64)>>,
    pub(in crate::fight) weapon: usize,
    pub(in crate::fight) last_attack: (i64, i64, i64),
    pub(in crate::fight) last_target: Option<FightActorRef>,
}

/// Dispatch kind for a skill's attack delivery path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum SkillKind {
    Strike,
    Laser,
    Projectile,
    ControlBeam,
    Sweep,
    Around,
    Suicide,
    Support,
}

impl SkillKind {
    pub(in crate::fight) fn of(path: &AttackPath) -> Self {
        match path {
            AttackPath::Direct => Self::Strike,
            AttackPath::Laser => Self::Laser,
            AttackPath::Projectile { .. } => Self::Projectile,
            AttackPath::ControlBeam { .. } => Self::ControlBeam,
            AttackPath::Sweep { .. } => Self::Sweep,
            AttackPath::Around => Self::Around,
            AttackPath::Suicide { .. } => Self::Suicide,
            AttackPath::GateProduction(_) => Self::Support,
            AttackPath::Unsupported { .. } => {
                unreachable!("deferred attack path rejected during layout compilation")
            }
        }
    }
}

/// Active multi-tick attack performer once a blow passes its attack point.
#[derive(Debug, Clone)]
pub(in crate::fight) enum Performer {
    /// Instant strike, laser, or control beam completing on release.
    Normal,
    /// Multi-projectile burst queue with remaining scheduled shots.
    Projectile {
        pending: Vec<PendingProjectileRelease>,
        evenly: Option<Box<EvenlyAllocated>>,
    },
    /// A count change invalidated scatter. Re-aim on the next performer tick.
    RestartProjectile { target: FightActorRef },
    /// Multi-tick corridor sweep.
    Sweep(Box<super::sweep::Sweep>),
}

impl Performer {
    /// Initial performer for a skill of `kind`.
    pub(in crate::fight) const fn of(kind: SkillKind) -> Self {
        match kind {
            SkillKind::Projectile => Self::Projectile {
                pending: Vec::new(),
                evenly: None,
            },
            SkillKind::Strike
            | SkillKind::Laser
            | SkillKind::ControlBeam
            | SkillKind::Sweep
            | SkillKind::Around
            | SkillKind::Suicide
            | SkillKind::Support => Self::Normal,
        }
    }

    /// Returns whether no multi-tick burst or sweep remains active.
    pub(in crate::fight) fn done(&self) -> bool {
        match self {
            Self::Normal => true,
            Self::Projectile { pending, .. } => pending.is_empty(),
            Self::RestartProjectile { .. } => false,
            Self::Sweep(sweep) => sweep.over(),
        }
    }

    fn burst_active(&self) -> bool {
        matches!(
            self,
            Self::Projectile { .. } | Self::RestartProjectile { .. }
        ) && !self.done()
    }

    /// Whether no queued burst projectiles remain (true for `RestartProjectile`,
    /// which lets between-blow attackability checks run before restarting).
    pub(in crate::fight) fn pending_empty(&self) -> bool {
        match self {
            Self::Projectile { pending, .. } => pending.is_empty(),
            Self::Normal | Self::RestartProjectile { .. } | Self::Sweep(_) => true,
        }
    }

    pub(in crate::fight) fn restart_burst(&mut self) {
        if let Self::Projectile { pending, .. } = self
            && let Some(next) = pending.first()
        {
            let target = match next.target_kind {
                ObjectKind::Building => FightActorRef::Building(next.target),
                _ => FightActorRef::Unit(next.target),
            };
            *self = Self::RestartProjectile { target };
        }
    }

    /// Whether a sweep corridor is currently in progress.
    pub(in crate::fight) const fn sweeping(&self) -> bool {
        matches!(self, Self::Sweep(_))
    }

    /// Cancels any active burst queue or sweep.
    pub(in crate::fight) fn stop(&mut self) {
        match self {
            Self::Projectile { pending, evenly } => {
                pending.clear();
                *evenly = None;
            }
            Self::RestartProjectile { .. } => *self = Self::of(SkillKind::Projectile),
            Self::Sweep(_) => *self = Self::Normal,
            Self::Normal => {}
        }
    }

    /// Drains burst projectiles whose release step is due at or before `step`.
    pub(in crate::fight) fn take_due(&mut self, step: u64) -> Vec<PendingProjectileRelease> {
        let Self::Projectile { pending, .. } = self else {
            return Vec::new();
        };
        let mut due = Vec::new();
        pending.retain(|release| {
            if release.step <= step {
                due.push(*release);
                false
            } else {
                true
            }
        });
        due
    }
}

/// Finite state of a combat skill controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum SkillState {
    /// Idle state, optionally waiting out a prior blow's recovery (`ready_step`).
    Idle { ready_step: Option<u64> },
    /// Pre-attack preparation windup until `finish_step`.
    Prepare { finish_step: u64 },
    /// Active attack state and current sub-phase within the blow cycle.
    Attack(Blow),
    /// Post-attack cooling starting at `started`, retaining weapon aim `candidate`.
    Cooling {
        started: u64,
        candidate: Option<FightActorRef>,
    },
    /// Magazine reload pause driven by the owning behavior FSM.
    Reloading,
    /// Preemptively locked by an active interception or higher-priority action.
    Lock,
}

/// Sub-phase within [`SkillState::Attack`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum Blow {
    /// Ready for the next blow once the attack interval elapses.
    Waiting,
    /// Winding up to the attack point.
    Before(PendingRelease),
    /// Post-release backswing until `finish_step`.
    After { finish_step: u64 },
}

/// Control-flow signal between sequential update stages of one unit tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum Flow {
    Next,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum FightSkillPhase {
    Idle,
    Prepare { finish_step: u64 },
    Attack,
}

/// Shared state for a grouped or standalone multi-weapon skill; owned by slot 0.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Group {
    /// Sibling weapon skills (slot 1 first).
    pub(in crate::fight) siblings: Vec<Skill>,
    /// Independent rotations of body-fixed sibling weapons (slot 1 first).
    pub(in crate::fight) sibling_weapon_rotations_q32: Vec<i64>,
    /// Unit-level lock updated by slot lock changes (or self-search).
    pub(in crate::fight) mech_lock: Option<FightActorRef>,
    /// Tick on which slot 0 last started a blow (synchronized by fusillade siblings).
    pub(in crate::fight) core_blow_step: Option<u64>,
    pub(in crate::fight) behaviour: GroupBehaviour,
    /// Search timer for self-searching units; when `Some`, unit-level search owns `mech_lock`.
    pub(in crate::fight) mech_search_time: Option<i32>,
    /// Slot currently driving movement for standalone weapon batches.
    pub(in crate::fight) motion_slot: usize,
    /// Per-slot configuration (slot 1 first) for `join_group` slots appended
    /// to the main group, or `None` for native main-group siblings.
    pub(in crate::fight) joined: Vec<Option<JoinedSlot>>,
    /// Turn-taking state for [`GroupBehaviour::Alternating`].
    pub(in crate::fight) alternating_secondary_turn: bool,
    pub(in crate::fight) alternating_fire_delay: u64,
    pub(in crate::fight) alternating_prev_core_lock: Option<FightActorRef>,
}

/// Per-slot overrides for a technology-unlocked `join_group` slot appended to
/// the unit's main weapon group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) struct JoinedSlot {
    /// Logical slot identifier declared in the pack (e.g. `"floating_artillery_array"`).
    pub(in crate::fight) slot_id: String,
    /// Declaration order used for MCFR slot ordering and initial interval draw order.
    pub(in crate::fight) order: i32,
    /// Additional attack range beyond the main skill's effective range, in millimetres.
    pub(in crate::fight) range: i64,
    /// Attack half-angle override in millidegrees.
    pub(in crate::fight) half_angle_mdeg: i64,
    /// Whether this joined slot stays active while technologies are EMP-disabled.
    pub(in crate::fight) emp_immune: bool,
    /// Owning technology ID, if any.
    pub(in crate::fight) tech_id: Option<i32>,
    /// Damage-rule scope matching hits from this joined member.
    pub(in crate::fight) skill_effects: mechcore_modpack::skills::SkillEffectScope,
    /// Whether this joined weapon rotates independently and emits its own pose.
    pub(in crate::fight) own_transform: bool,
}

/// Runtime metadata for one expanded extra skill slot held in the sparse
/// `Simulation::extra_skills` side-table (1-to-1 with `actor.skills.extras`).
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "runtime extra-skill flags are orthogonal compiled properties"
)]
pub(in crate::fight) struct ExtraSkillRuntime {
    pub(in crate::fight) slot_id: String,
    pub(in crate::fight) order: i32,
    pub(in crate::fight) initially_locked: bool,
    pub(in crate::fight) transient_preemptive: bool,
    pub(in crate::fight) emp_immune: bool,
    /// Whether this slot was installed after travel arrival (`deferred_on_travel`),
    /// which starts without pre-existing unit hit-effect provider registrations.
    pub(in crate::fight) deferred_installed: bool,
    pub(in crate::fight) tech_damage_reduce_rate_base: Vec<crate::data::Entry>,
    pub(in crate::fight) policy: mechcore_modpack::skills::ResolvedSlotPolicy,
    pub(in crate::fight) damage_amount: Option<mechcore_modpack::skills::DamageAmount>,
    pub(in crate::fight) shield_override: Option<i64>,
    pub(in crate::fight) attack: AttackConfig,
    pub(in crate::fight) direct_buff: Option<crate::modifier::CompiledBuff>,
    pub(in crate::fight) spawn_terrain: Option<crate::rules::CompiledSkillTerrain>,
    /// First weapon offset within `attack.weapons.indices` owned by this subslot.
    pub(in crate::fight) weapon: usize,
    /// Independent skill-local attribute corrections for `AttributeChannelScope::Own`.
    pub(in crate::fight) skill_corrections: Vec<crate::data::Entry>,
}

impl ExtraSkillRuntime {
    /// Whether this extra skill rotates on its own weapon transform rather than
    /// inheriting the unit's root or turret facing.
    pub(in crate::fight) fn own_transform(&self) -> bool {
        let weapons = &self.attack.weapons;
        weapons.arcs.is_some() || weapons.layout == WeaponLayout::Standalone
    }

    /// Returns the weapon arc for sub-weapon `offset` of this runtime slot.
    pub(in crate::fight) fn arc(&self, offset: usize) -> Option<&WeaponArc> {
        self.attack
            .weapons
            .arcs
            .as_ref()
            .and_then(|arcs| arcs.get(self.weapon + offset))
    }
}

/// Attack-range bonus for a grouped sibling slot: 10 metres beyond slot 0's range.
pub(in crate::fight) const MAIN_SLOT_RANGE_ADDEND: i64 = 10_000;

/// Coordination policy among a multi-weapon group's slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum GroupBehaviour {
    /// Each slot attacks independently once the group is attacking.
    Each,
    /// Sibling slots synchronize their firing cadence with slot 0.
    Fusillade,
    /// Unlinked batch of standalone weapons searching and attacking independently.
    Standalone,
    /// Two-member turn-taking group with secondary search around core lock.
    Alternating {
        fire_delay_steps: u64,
        search_range_mm: i64,
    },
}

/// Skills owned by a combatant.
#[derive(Debug, Clone)]
pub(in crate::fight) struct SkillManager {
    /// Primary attack skill.
    pub(in crate::fight) main: Skill,
    /// Declaration order of native main-skill members.
    pub(in crate::fight) main_order: i32,
    /// Independent technology-granted extra skills in `(order, slot_id)` order.
    pub(in crate::fight) extras: Vec<Skill>,
    /// Declaration order for each entry in `extras` (1-to-1 with `extras`).
    pub(in crate::fight) extra_orders: Vec<i32>,
    /// Cached flat MCFR slot layout sorted by ascending declaration `order`.
    flat_slots: Vec<(SkillSlot, usize)>,
    /// Active main-slot preemption lease shared by extra skills and interceptors.
    pub(in crate::fight) preemption: Option<MainPreemption>,
    /// Skill slot currently driving unit motion transitions and facing.
    pub(in crate::fight) motion_attacker: SkillSlot,
    /// Deferred main-skill cool-motion request applied in `step_motion` unless
    /// an ungrouped extra skill claims `motion_attacker` on the same tick.
    pub(in crate::fight) main_cooled_motion: bool,
}

impl SkillManager {
    pub(in crate::fight) fn new(main: Skill) -> Self {
        Self::with_main_order(main, 0)
    }

    pub(in crate::fight) fn with_main_order(main: Skill, main_order: i32) -> Self {
        let mut mgr = Self {
            main,
            main_order,
            extras: Vec::new(),
            extra_orders: Vec::new(),
            flat_slots: Vec::new(),
            preemption: None,
            motion_attacker: SkillSlot::Main,
            main_cooled_motion: false,
        };
        mgr.rebuild_flat_slots();
        mgr
    }

    /// Rebuilds the cached flat MCFR slot table ordered by ascending declaration `order`.
    pub(in crate::fight) fn rebuild_flat_slots(&mut self) {
        let mut entries: Vec<(i32, u8, usize, SkillSlot, usize)> = Vec::new();
        for member in 0..self.main_slots() {
            let order = self
                .main
                .joined(member)
                .map_or(self.main_order, |joined| joined.order);
            entries.push((order, 0, member, SkillSlot::Main, member));
        }
        for (extra_idx, extra) in self.extras.iter().enumerate() {
            let order = self.extra_orders.get(extra_idx).copied().unwrap_or(0);
            for member in 0..extra.group_size().max(1) {
                entries.push((order, 1, extra_idx, SkillSlot::Extra(extra_idx), member));
            }
        }
        entries.sort_by_key(|&(order, kind, idx, _, member)| (order, kind, idx, member));
        self.flat_slots = entries
            .into_iter()
            .map(|(_, _, _, slot, member)| (slot, member))
            .collect();
    }

    /// Returns whether no preemptor currently holds the main-slot lock.
    pub(in crate::fight) const fn can_preempt(&self) -> bool {
        self.preemption.is_none()
    }

    /// Returns whether a permanent takeover currently holds the main-slot lock.
    pub(in crate::fight) const fn has_permanent_preemption(&self) -> bool {
        matches!(
            self.preemption,
            Some(MainPreemption {
                kind: PreemptionKind::Permanent,
                ..
            })
        )
    }

    /// Returns the extra-skill index holding a permanent takeover, if any.
    pub(in crate::fight) const fn permanent_preemptive_extra(&self) -> Option<usize> {
        match self.preemption {
            Some(MainPreemption {
                holder: PreemptionHolder::Extra(index),
                kind: PreemptionKind::Permanent,
            }) => Some(index),
            _ => None,
        }
    }

    /// Returns the extra-skill index currently preempting `main` (transient or permanent).
    pub(in crate::fight) const fn active_preemptive_extra(&self) -> Option<usize> {
        match self.preemption {
            Some(MainPreemption {
                holder: PreemptionHolder::Extra(index),
                ..
            }) => Some(index),
            _ => None,
        }
    }

    /// Locks `slot`, clearing its targets and performer until explicitly unlocked.
    pub(in crate::fight) fn lock_slot(&mut self, slot: SkillSlot) {
        preemptive::lock(self.get_mut(slot));
    }

    /// Unlocks `slot` into idle, clearing stale targets and resetting search timer.
    pub(in crate::fight) fn unlock_slot(&mut self, slot: SkillSlot) {
        preemptive::unlock(self.get_mut(slot));
    }

    /// Resets `slot` through lock -> unlock so targets clear and search restarts.
    pub(in crate::fight) fn reset_slot(&mut self, slot: SkillSlot) {
        let skill = self.get_mut(slot);
        preemptive::lock(skill);
        preemptive::unlock(skill);
    }

    /// Locks a single attack member (`member == 0` for the core/non-grouped skill,
    /// `member > 0` for a grouped sibling).
    pub(in crate::fight) fn lock_member(&mut self, slot: SkillSlot, member: usize) {
        if member == 0 {
            self.lock_slot(slot);
        } else if let Some(sibling) = self
            .get_mut(slot)
            .group
            .as_mut()
            .and_then(|g| g.siblings.get_mut(member - 1))
        {
            preemptive::lock(sibling);
        }
    }

    /// Unlocks a single attack member into idle.
    pub(in crate::fight) fn unlock_member(&mut self, slot: SkillSlot, member: usize) {
        if member == 0 {
            self.unlock_slot(slot);
        } else if let Some(sibling) = self
            .get_mut(slot)
            .group
            .as_mut()
            .and_then(|g| g.siblings.get_mut(member - 1))
        {
            preemptive::unlock(sibling);
        }
    }

    /// Resets a single attack member through lock -> unlock.
    pub(in crate::fight) fn reset_member(&mut self, slot: SkillSlot, member: usize) {
        if member == 0 {
            self.reset_slot(slot);
        } else if let Some(sibling) = self
            .get_mut(slot)
            .group
            .as_mut()
            .and_then(|g| g.siblings.get_mut(member - 1))
        {
            preemptive::lock(sibling);
            preemptive::unlock(sibling);
        }
    }

    /// Returns whether an alternating secondary member (member 1) currently
    /// drives unit motion in place of member 0.
    pub(in crate::fight) fn alternating_member_drives_motion(&self) -> bool {
        self.motion_attacker == SkillSlot::Main
            && self.main.is_alternating()
            && self
                .main
                .group
                .as_ref()
                .is_some_and(|group| group.motion_slot > 0)
    }

    /// Resets any alternating secondary motion ownership back to member 0.
    pub(in crate::fight) fn reset_alternating_motion_slot(&mut self) {
        if self.main.is_alternating()
            && let Some(group) = &mut self.main.group
        {
            group.motion_slot = 0;
        }
    }

    /// Attempts to acquire the unique main-slot preemption lock for `holder`.
    ///
    /// `Transient` succeeds only when no preemption lease is held. `Permanent`
    /// succeeds unless another `Permanent` takeover is already active,
    /// superseding any running `Transient` holder.
    pub(in crate::fight) fn try_preempt(
        &mut self,
        holder: PreemptionHolder,
        kind: PreemptionKind,
    ) -> bool {
        let allowed = matches!(
            (self.preemption, kind),
            (None, _)
                | (
                    Some(MainPreemption {
                        kind: PreemptionKind::Transient,
                        ..
                    }),
                    PreemptionKind::Permanent,
                )
        );
        if !allowed {
            return false;
        }
        self.preemption = Some(MainPreemption { holder, kind });
        preemptive::lock(&mut self.main);
        true
    }

    /// Releases a `Transient` main-slot preemption lock owned by `holder` and
    /// unlocks `main`. Returns `false` without mutating `main` if no lease is
    /// held, a different holder owns it, or the lease is `Permanent`.
    pub(in crate::fight) fn release_preemption(&mut self, holder: PreemptionHolder) -> bool {
        let owns_transient = matches!(
            self.preemption,
            Some(MainPreemption {
                holder: current,
                kind: PreemptionKind::Transient,
            }) if current == holder
        );
        if !owns_transient {
            return false;
        }
        self.preemption = None;
        preemptive::unlock(&mut self.main);
        true
    }

    /// Pauses skill clocks during a tick with no skill update.
    pub(in crate::fight) fn hold_attack_clocks(&mut self) {
        let skill = &mut self.main;
        skill.next_attack_step = skill.next_attack_step.saturating_add(1);
        skill.attack_time_anchor += 1;
        skill.attack_time_step += 1;
        skill.hold_cooling();
        for sibling in skill.siblings_mut() {
            sibling.next_attack_step = sibling.next_attack_step.saturating_add(1);
            sibling.attack_time_anchor += 1;
            sibling.attack_time_step += 1;
            sibling.hold_cooling();
        }
        for extra in &mut self.extras {
            extra.next_attack_step = extra.next_attack_step.saturating_add(1);
            extra.attack_time_anchor += 1;
            extra.attack_time_step += 1;
            extra.hold_cooling();
            for sibling in extra.siblings_mut() {
                sibling.next_attack_step = sibling.next_attack_step.saturating_add(1);
                sibling.attack_time_anchor += 1;
                sibling.attack_time_step += 1;
                sibling.hold_cooling();
            }
        }
    }

    /// Shifts attack schedules forward by one tick while skills are paused
    /// (for example during movement-ability transitions).
    pub(in crate::fight) fn pause_attack_intervals(&mut self) {
        self.hold_attack_clocks();
    }

    /// Suspends all skills for a movement-ability transition, stopping active
    /// attacks and clearing locks while preserving an already-idle attack target
    /// and respecting main-vs-extra slot cleanup differences.
    pub(in crate::fight) fn suspend_for_movement_transition(&mut self) {
        let was_idle = matches!(self.main.state, SkillState::Idle { .. });
        self.main.attack_target_left = was_idle.then(|| self.main.attack_target()).flatten();
        self.main.set_pending(None);
        self.main.drop_lock();
        if !was_idle {
            self.main.enter(SkillState::Idle { ready_step: None });
        }
        self.main.clear_slots();
        self.main.performer.stop();
        for extra in &mut self.extras {
            let extra_was_idle = matches!(extra.state, SkillState::Idle { .. });
            extra.attack_target_left = extra_was_idle.then(|| extra.attack_target()).flatten();
            extra.set_pending(None);
            extra.drop_lock();
            if !extra_was_idle {
                extra.enter(SkillState::Idle { ready_step: None });
            }
            extra.performer.stop();
        }
    }

    /// Sets every skill clock ready to fire immediately at `step` (used when a
    /// unit revives via rebirth).
    pub(in crate::fight) fn ready_attack_clocks(&mut self, step: u64) {
        let now = i64::try_from(step).unwrap_or(i64::MAX);
        for skill in std::iter::once(&mut self.main).chain(self.extras.iter_mut()) {
            skill.attack_time_anchor =
                now - i64::try_from(skill.current_attack_interval).unwrap_or(i64::MAX);
            skill.attack_time_step = now;
            skill.next_attack_step = step;
            for sibling in skill.siblings_mut() {
                sibling.attack_time_anchor =
                    now - i64::try_from(sibling.current_attack_interval).unwrap_or(i64::MAX);
                sibling.attack_time_step = now;
                sibling.next_attack_step = step;
            }
        }
    }

    /// Number of flat skill slots owned by the main skill (1, or group size).
    pub(in crate::fight) fn main_slots(&self) -> usize {
        self.main.group_size().max(1)
    }

    /// Flat MCFR slot index occupied by `(slot, member)`.
    pub(in crate::fight) fn flat_slot_of(&self, slot: SkillSlot, member: usize) -> usize {
        self.flat_slots
            .iter()
            .position(|&(s, m)| s == slot && m == member)
            .unwrap_or(0)
    }

    /// Total flat skill slots recorded in MCFR snapshots (`main_slots + extras`).
    pub(in crate::fight) fn total_slots(&self) -> usize {
        self.flat_slots.len()
    }

    /// Maps flat slot index to `(SkillSlot, group_offset)`.
    pub(in crate::fight) fn at_slot(&self, slot: usize) -> (SkillSlot, usize) {
        self.flat_slots
            .get(slot)
            .copied()
            .unwrap_or((SkillSlot::Extra(self.extras.len()), 0))
    }

    pub(in crate::fight) fn get(&self, slot: SkillSlot) -> &Skill {
        match slot {
            SkillSlot::Main => &self.main,
            SkillSlot::Extra(idx) => &self.extras[idx],
        }
    }

    pub(in crate::fight) fn get_mut(&mut self, slot: SkillSlot) -> &mut Skill {
        match slot {
            SkillSlot::Main => &mut self.main,
            SkillSlot::Extra(idx) => &mut self.extras[idx],
        }
    }
}

/// Identifies one skill slot on an owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::fight) enum SkillSlot {
    Main,
    Extra(usize),
}

/// Reference to a single skill on a specific owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::fight) struct SkillRef {
    pub(in crate::fight) owner: FightActorRef,
    pub(in crate::fight) slot: SkillSlot,
}

impl SkillRef {
    pub(in crate::fight) const fn main(owner: FightActorRef) -> Self {
        Self {
            owner,
            slot: SkillSlot::Main,
        }
    }

    pub(in crate::fight) const fn extra(owner: FightActorRef, index: usize) -> Self {
        Self {
            owner,
            slot: SkillSlot::Extra(index),
        }
    }
}

/// Runtime state of one combat skill: target lock, state machine, and active performer.
#[allow(
    clippy::struct_excessive_bools,
    reason = "skill state tracks independent search, burst, and idle flags"
)]
#[derive(Debug, Clone)]
pub(in crate::fight) struct Skill {
    pub(in crate::fight) weapon_rotations_q32: Vec<i64>,
    pub(in crate::fight) next_attack_step: u64,
    /// Scheduled interval for this cycle in logic ticks (base interval plus sampled stagger).
    pub(in crate::fight) current_attack_interval: u64,
    /// Reference step from which elapsed attack time is measured.
    pub(in crate::fight) attack_time_anchor: i64,
    /// Last clock boundary reached by this skill.
    pub(in crate::fight) attack_time_step: i64,
    /// Current target lock driving movement and weapon aim.
    pub(in crate::fight) lock_target: Option<FightActorRef>,
    /// Enemy blocking wall obstructing line of fire, paired with the lock it
    /// was found for so it invalidates automatically once `lock_target` changes.
    pub(in crate::fight) in_the_way: Option<(u64, FightActorRef)>,
    /// Cached attack target retained across a lock change until the next
    /// attack-target search, paired with the new lock.
    pub(in crate::fight) kept_attack_target: Option<(Option<FightActorRef>, FightActorRef)>,
    /// Active enemy battlefield shield blocking line of fire toward `lock_target`,
    /// paired with the lock it was found for.
    pub(in crate::fight) shield_target: Option<(u64, FightActorRef)>,
    /// First obstructing wall found during the current skill update, reused
    /// within the same update even if the lock changes.
    pub(in crate::fight) nearest_wall: Option<u64>,
    pub(in crate::fight) search_target_time: i32,
    pub(in crate::fight) searched_this_tick: bool,
    /// Nearest candidate recorded by the most recent target selector query.
    pub(in crate::fight) nearest_actor: Option<FightActorRef>,
    /// Whether this skill's search was prepared on the tick-start query snapshot.
    pub(in crate::fight) search_prepared: bool,
    /// Step on which an idle skill entered attack from its own update (waiting one tick to fire).
    pub(in crate::fight) started_from_idle: Option<u64>,
    pub(in crate::fight) state: SkillState,
    /// Multi-weapon group state held on slot 0 (`None` for single-weapon skills).
    pub(in crate::fight) group: Option<Group>,
    /// Whether `write_lock` modified this skill's lock on the current update.
    pub(in crate::fight) lock_written: bool,
    pub(in crate::fight) kind: SkillKind,
    pub(in crate::fight) performer: Performer,
    /// Zero-based index of blows started since entering attack state (`ATTACK_COUNT_RESET` when idle).
    pub(in crate::fight) attack_count: i32,
    /// Total blows started this fight (used by alternating sweeps).
    pub(in crate::fight) total_attack_count: i32,
    /// Completed blow cycles since entering attack state.
    pub(in crate::fight) perform_count: u32,
    /// Tracks a zero-backswing blow whose multi-tick performer is still finishing.
    pub(in crate::fight) attacking_unfinished: bool,
    /// Whether a multi-projectile burst was still releasing when this tick's update began.
    pub(in crate::fight) burst_releasing: bool,
    /// Weapon attack target retained after `lock_target` clears until next search.
    pub(in crate::fight) attack_target_left: Option<FightActorRef>,
    /// True when lock search fell back to a non-attackable live enemy (movement only).
    pub(in crate::fight) idle: bool,
    /// Active control-beam binding while attacking.
    pub(in crate::fight) beam: Option<super::control::Beam>,
    /// True while this technology-backed skill slot is suppressed by EMP.
    pub(in crate::fight) disabled: bool,
}

impl Skill {
    /// Decrements the skill's target-search cooldown counter by one tick.
    pub(in crate::fight) fn refresh_search_target_time(&mut self) {
        self.search_target_time -= 1;
    }

    /// Initializes an idle skill entering combat with no lock or pending blow.
    pub(in crate::fight) fn new(
        weapon_rotations_q32: Vec<i64>,
        group: Option<(usize, GroupBehaviour)>,
        kind: SkillKind,
    ) -> Self {
        let performer = Performer::of(kind);
        let group = group.map(|(skills, behaviour)| Group {
            siblings: (1..skills).map(|_| Self::sibling_entering(kind)).collect(),
            sibling_weapon_rotations_q32: vec![0; skills.saturating_sub(1)],
            mech_lock: None,
            core_blow_step: None,
            behaviour,
            mech_search_time: None,
            motion_slot: 0,
            joined: vec![None; skills.saturating_sub(1)],
            alternating_secondary_turn: false,
            alternating_fire_delay: 0,
            alternating_prev_core_lock: None,
        });
        Self {
            weapon_rotations_q32,
            next_attack_step: 0,
            current_attack_interval: 0,
            attack_time_anchor: 0,
            attack_time_step: -1,
            lock_target: None,
            in_the_way: None,
            kept_attack_target: None,
            shield_target: None,
            nearest_wall: None,
            search_target_time: SEARCH_TARGET_RESET_TICKS,
            searched_this_tick: false,
            nearest_actor: None,
            search_prepared: false,
            started_from_idle: None,
            state: SkillState::Idle { ready_step: None },
            group,
            lock_written: false,
            kind,
            performer,
            attack_count: ATTACK_COUNT_RESET,
            total_attack_count: 0,
            perform_count: 0,
            attacking_unfinished: false,
            burst_releasing: false,
            attack_target_left: None,
            idle: false,
            beam: None,
            disabled: false,
        }
    }

    /// Returns joined extra-slot overrides for sibling `slot` (1-based), if joined.
    pub(in crate::fight) fn joined(&self, slot: usize) -> Option<&JoinedSlot> {
        if slot == 0 {
            return None;
        }
        self.group
            .as_ref()
            .and_then(|group| group.joined.get(slot - 1))
            .and_then(Option::as_ref)
    }

    /// Initializes a grouped sibling slot (weapon poses and group metadata live on slot 0).
    pub(in crate::fight) fn sibling_entering(kind: SkillKind) -> Self {
        Self {
            search_target_time: 0,
            ..Self::new(Vec::new(), None, kind)
        }
    }

    /// Whether this skill has committed at least one blow since entering attack state.
    pub(in crate::fight) const fn performed(&self) -> bool {
        self.attack_count > ATTACK_COUNT_RESET
    }

    /// Reported attack count including any blow currently winding up before its attack point.
    pub(in crate::fight) fn started_attack_count(&self) -> i32 {
        self.attack_count + i32::from(matches!(self.state, SkillState::Attack(Blow::Before(_))))
    }

    /// Schedules the next attack using a freshly sampled interval and begins
    /// winding up a blow that lands after the attack point.
    pub(in crate::fight) fn schedule_blow(
        &mut self,
        step: u64,
        interval: u64,
        (attack_point_steps, backswing_steps): (u64, u64),
        target: FightActorRef,
    ) {
        self.next_attack_step = step.saturating_add(interval);
        self.current_attack_interval = interval;
        self.attack_time_anchor = i64::try_from(step).unwrap_or(i64::MAX);
        if let Some(group) = &mut self.group {
            group.core_blow_step = Some(step);
        }
        self.set_pending(Some(PendingRelease {
            step: step.saturating_add(attack_point_steps),
            target,
            backswing_steps,
        }));
    }

    /// Rotates every weapon toward `bearing_q32` by at most `turn_q32`.
    pub(in crate::fight) fn turn_weapons_towards(&mut self, bearing_q32: i64, turn_q32: i64) {
        for rotation in &mut self.weapon_rotations_q32 {
            *rotation = rotate_towards_q32(*rotation, bearing_q32, turn_q32);
        }
    }

    /// Coarse skill phase (`Cooling`, `Reloading`, and `Lock` map to `Idle`).
    pub(in crate::fight) const fn phase(&self) -> FightSkillPhase {
        match self.state {
            SkillState::Idle { .. }
            | SkillState::Cooling { .. }
            | SkillState::Reloading
            | SkillState::Lock => FightSkillPhase::Idle,
            SkillState::Prepare { finish_step } => FightSkillPhase::Prepare { finish_step },
            SkillState::Attack(_) => FightSkillPhase::Attack,
        }
    }

    /// Transitions coarse phase while preserving any active backswing across `Idle <-> Attack`.
    pub(in crate::fight) fn set_phase(&mut self, phase: FightSkillPhase) {
        self.enter(match (phase, self.state) {
            (FightSkillPhase::Idle, SkillState::Attack(Blow::After { finish_step })) => {
                SkillState::Idle {
                    ready_step: Some(finish_step),
                }
            }
            (
                FightSkillPhase::Idle,
                state @ (SkillState::Idle { .. } | SkillState::Cooling { .. }),
            )
            | (FightSkillPhase::Attack, state @ SkillState::Attack(_)) => state,
            (FightSkillPhase::Idle, _) => SkillState::Idle { ready_step: None },
            (FightSkillPhase::Prepare { finish_step }, state) => {
                debug_assert!(
                    !matches!(
                        state,
                        SkillState::Idle {
                            ready_step: Some(_)
                        }
                    ),
                    "a skill prepares while recovering: {state:?}"
                );
                SkillState::Prepare { finish_step }
            }
            (
                FightSkillPhase::Attack,
                SkillState::Idle {
                    ready_step: Some(finish_step),
                },
            ) => SkillState::Attack(Blow::After { finish_step }),
            (FightSkillPhase::Attack, state) => {
                debug_assert!(
                    !matches!(state, SkillState::Cooling { .. }),
                    "a cooling skill attacks: {state:?}"
                );
                SkillState::Attack(Blow::Waiting)
            }
        });
    }

    /// Transitions the skill state machine; leaving `Attack` resets attack
    /// counters and stops any active performer.
    pub(in crate::fight) fn enter(&mut self, state: SkillState) {
        if matches!(self.state, SkillState::Idle { .. })
            && !matches!(state, SkillState::Idle { .. })
        {
            self.search_target_time = SEARCH_TARGET_RESET_TICKS;
        }
        if matches!(self.state, SkillState::Attack(_)) && !matches!(state, SkillState::Attack(_)) {
            self.attack_count = ATTACK_COUNT_RESET;
            self.perform_count = 0;
            self.attacking_unfinished = false;
            self.performer.stop();
        }
        if matches!(self.state, SkillState::Attack(Blow::After { .. }))
            && state == SkillState::Attack(Blow::Waiting)
        {
            self.perform_count += 1;
        }
        self.state = state;
    }

    /// Completed blow count at `step` (including a backswing ending on this step).
    pub(in crate::fight) fn performed_count(&self, step: u64) -> u32 {
        self.perform_count
            + u32::from(matches!(
                self.state,
                SkillState::Attack(Blow::After { finish_step }) if step >= finish_step
            ))
    }

    pub(in crate::fight) const fn pending(&self) -> Option<PendingRelease> {
        match self.state {
            SkillState::Attack(Blow::Before(pending)) => Some(pending),
            _ => None,
        }
    }

    pub(in crate::fight) const fn pending_mut(&mut self) -> Option<&mut PendingRelease> {
        match &mut self.state {
            SkillState::Attack(Blow::Before(pending)) => Some(pending),
            _ => None,
        }
    }

    pub(in crate::fight) fn set_pending(&mut self, pending: Option<PendingRelease>) {
        match (pending, self.state) {
            (Some(pending), SkillState::Attack(_)) => {
                self.state = SkillState::Attack(Blow::Before(pending));
            }
            (Some(_), state) => panic!("a blow is wound up outside an attack: {state:?}"),
            (None, SkillState::Attack(Blow::Before(_))) => {
                self.state = SkillState::Attack(Blow::Waiting);
            }
            (None, _) => {}
        }
    }

    pub(in crate::fight) const fn backswing_finish_step(&self) -> Option<u64> {
        match self.state {
            SkillState::Attack(Blow::After { finish_step })
            | SkillState::Idle {
                ready_step: Some(finish_step),
            } => Some(finish_step),
            _ => None,
        }
    }

    pub(in crate::fight) fn set_backswing_finish_step(&mut self, finish_step: Option<u64>) {
        self.enter(match (finish_step, self.state) {
            (Some(finish_step), SkillState::Attack(_)) => {
                SkillState::Attack(Blow::After { finish_step })
            }
            (Some(finish_step), SkillState::Idle { .. }) => SkillState::Idle {
                ready_step: Some(finish_step),
            },
            (Some(_), state) => panic!("a backswing runs outside an attack or idle: {state:?}"),
            (None, SkillState::Attack(Blow::After { .. })) => SkillState::Attack(Blow::Waiting),
            (None, SkillState::Idle { .. }) => SkillState::Idle { ready_step: None },
            (None, state) => state,
        });
    }

    fn hold_cooling(&mut self) {
        if let SkillState::Cooling { started, .. } = &mut self.state {
            *started = started.saturating_add(1);
        }
    }

    pub(in crate::fight) const fn cooling(&self) -> Option<(u64, Option<FightActorRef>)> {
        match self.state {
            SkillState::Cooling { started, candidate } => Some((started, candidate)),
            _ => None,
        }
    }

    pub(in crate::fight) fn set_cooling(&mut self, cooling: Option<(u64, Option<FightActorRef>)>) {
        self.enter(match (cooling, self.state) {
            (Some((started, candidate)), _) => SkillState::Cooling { started, candidate },
            (None, SkillState::Cooling { .. }) => SkillState::Idle { ready_step: None },
            (None, state) => state,
        });
    }

    /// Current attack target for this skill (`None` while [`Self::idle`] is true).
    pub(in crate::fight) fn attack_target(&self) -> Option<FightActorRef> {
        if self.idle {
            return None;
        }
        self.checked_attack_target()
    }

    /// Underlying actor target: the obstructing wall construction if one is
    /// recorded for the current lock, or `lock_target` itself, even when an
    /// alive-only fallback left the skill idle.
    pub(in crate::fight) fn checked_attack_target(&self) -> Option<FightActorRef> {
        if let Some((kept, under)) = self.kept_attack_target
            && self.lock_target == Some(under)
        {
            return kept;
        }
        match self.in_the_way {
            Some((building, found_for)) if self.lock_target == Some(found_for) => {
                Some(FightActorRef::Building(building))
            }
            _ => self.lock_target,
        }
    }

    /// Underlying actor target excluding any active shield replacement.
    pub(in crate::fight) fn checked_actor_target(&self) -> Option<FightActorRef> {
        self.checked_attack_target().filter(|_| {
            self.shield_target
                .is_none_or(|(_, found_for)| self.lock_target != Some(found_for))
        })
    }

    /// Returns `(shield_id, lock)` when this skill currently targets an enemy
    /// battlefield shield blocking its current `lock_target`.
    pub(in crate::fight) fn active_shield_target(&self) -> Option<(u64, FightActorRef)> {
        match self.shield_target {
            Some((shield_id, found_for)) if self.lock_target == Some(found_for) => {
                Some((shield_id, found_for))
            }
            _ => None,
        }
    }

    /// Drops the skill's lock target and propagates to unit-level group lock.
    pub(in crate::fight) fn drop_lock(&mut self) {
        self.write_lock(None);
        self.set_mech_lock(None);
    }

    /// Resets every sibling slot to idle while retaining its interval clock.
    pub(in crate::fight) fn clear_slots(&mut self) {
        self.clear_slots_cooling_before(None, false);
    }

    /// Clears sibling slots while preserving any cooling started before `step`.
    pub(in crate::fight) fn clear_slots_cooling_before(
        &mut self,
        step: Option<u64>,
        core_stopped_before_update: bool,
    ) {
        let kind = self.kind;
        for sibling in self.siblings_mut() {
            if step.is_some() && core_stopped_before_update && sibling.lock_target.is_none() {
                continue;
            }
            if step.is_some_and(|step| {
                sibling
                    .cooling()
                    .is_some_and(|(started, _)| core_stopped_before_update || started < step)
            }) {
                sibling.drop_lock();
                sibling.attack_target_left = None;
                continue;
            }
            *sibling = Self {
                disabled: sibling.disabled,
                current_attack_interval: sibling.current_attack_interval,
                attack_time_anchor: sibling.attack_time_anchor,
                attack_time_step: sibling.attack_time_step,
                beam: sibling.beam,
                ..Self::sibling_entering(kind)
            };
        }
    }

    /// Updates this skill's attack interval without losing elapsed attack time,
    /// preserving readiness when the clock had already reached the old interval.
    pub(in crate::fight) fn refresh_datas(&mut self, interval: u64, step: u64) {
        let now = self.attack_time_step;
        let ready = now - self.attack_time_anchor
            == i64::try_from(self.current_attack_interval).unwrap_or(i64::MAX);
        self.current_attack_interval = interval;
        if ready {
            self.attack_time_anchor = now - i64::try_from(interval).unwrap_or(i64::MAX);
            self.next_attack_step = step;
        } else {
            self.next_attack_step = u64::try_from(
                self.attack_time_anchor
                    .saturating_add(i64::try_from(interval).unwrap_or(i64::MAX))
                    .max(0),
            )
            .unwrap_or_default();
        }
    }

    /// Updates the skill's lock target and sets `lock_written` on change.
    /// Updates the skill's lock target and records previous lock for side-arm anchoring.
    pub(in crate::fight) fn write_lock(&mut self, lock: Option<FightActorRef>) {
        let changed = lock != self.lock_target;
        if lock.is_some() {
            self.attack_target_left = None;
        }
        if lock != self.lock_target
            && self.lock_target.is_some()
            && let Some(group) = &mut self.group
        {
            group.alternating_prev_core_lock = self.lock_target;
        }
        self.lock_target = lock;
        self.lock_written |= changed;
    }

    pub(in crate::fight) const fn is_grouped(&self) -> bool {
        self.group.is_some()
    }

    pub(in crate::fight) fn is_alternating(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| matches!(group.behaviour, GroupBehaviour::Alternating { .. }))
    }

    /// True for spread/fusillade/standalone multi-target groups (excluding alternating turn groups).
    pub(in crate::fight) fn is_multi_target_group(&self) -> bool {
        self.is_grouped() && !self.is_alternating()
    }

    /// Target followed by movement (the first locked slot's target for standalone batches).
    pub(in crate::fight) fn batch_attack_target(&self) -> Option<FightActorRef> {
        if !self.standalone() {
            return self.attack_target();
        }
        (0..self.group_size())
            .find(|&slot| self.slot_lock(slot).is_some())
            .and_then(|slot| self.group_attack_target(slot))
    }

    pub(in crate::fight) fn standalone(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.behaviour == GroupBehaviour::Standalone)
    }

    /// Total number of skills in the group (including slot 0), or 0 if ungrouped.
    pub(in crate::fight) fn group_size(&self) -> usize {
        self.group
            .as_ref()
            .map_or(0, |group| group.siblings.len() + 1)
    }

    pub(in crate::fight) fn fusillade(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.behaviour == GroupBehaviour::Fusillade)
    }

    pub(in crate::fight) fn siblings(&self) -> &[Self] {
        self.group.as_ref().map_or(&[], |group| &group.siblings)
    }

    pub(in crate::fight) fn siblings_mut(&mut self) -> &mut [Self] {
        self.group
            .as_mut()
            .map_or(&mut [], |group| &mut group.siblings)
    }

    pub(in crate::fight) fn sibling_weapon_rotation_q32(&self, slot: usize) -> i64 {
        self.group
            .as_ref()
            .expect("only a grouped skill has siblings")
            .sibling_weapon_rotations_q32[slot - 1]
    }

    pub(in crate::fight) fn set_mech_lock(&mut self, lock: Option<FightActorRef>) {
        if let Some(group) = &mut self.group
            && group.mech_search_time.is_none()
        {
            group.mech_lock = lock;
        }
    }

    pub(in crate::fight) fn mech_searches(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.mech_search_time.is_some())
    }

    /// Synchronizes sibling interval schedules to slot 0 for fusillade groups.
    pub(in crate::fight) fn align_slots_to_core(&mut self, siblings_to_update: bool) {
        let (due, interval, anchor) = (
            self.next_attack_step,
            self.current_attack_interval,
            self.attack_time_anchor,
        );
        let clock_step = self.attack_time_step;
        for sibling in self.siblings_mut() {
            sibling.next_attack_step = due;
            sibling.current_attack_interval = interval;
            sibling.attack_time_anchor = anchor - i64::from(siblings_to_update);
            sibling.attack_time_step = clock_step.saturating_sub(i64::from(siblings_to_update));
        }
    }

    pub(in crate::fight) fn group_skill(&self, slot: usize) -> &Self {
        if slot == 0 {
            self
        } else {
            &self.siblings()[slot - 1]
        }
    }

    pub(in crate::fight) fn group_skill_mut(&mut self, slot: usize) -> &mut Self {
        if slot == 0 {
            self
        } else {
            &mut self.siblings_mut()[slot - 1]
        }
    }

    pub(in crate::fight) fn sibling(&self, slot: usize) -> &Self {
        &self.siblings()[slot - 1]
    }

    pub(in crate::fight) fn sibling_mut(&mut self, slot: usize) -> &mut Self {
        &mut self.siblings_mut()[slot - 1]
    }

    pub(in crate::fight) fn slot_lock(&self, slot: usize) -> Option<FightActorRef> {
        if slot < self.group_size().max(1) {
            self.group_skill(slot).lock_target
        } else {
            None
        }
    }

    pub(in crate::fight) fn group_attack_target(&self, slot: usize) -> Option<FightActorRef> {
        if slot < self.group_size().max(1) {
            self.group_skill(slot).weapon_target()
        } else {
            None
        }
    }

    /// Weapon aim target: active attack target while locked, otherwise retained
    /// cooling or post-lock aim target.
    pub(in crate::fight) fn weapon_target(&self) -> Option<FightActorRef> {
        if self.lock_target.is_some() {
            return self.attack_target();
        }
        match self.state {
            SkillState::Cooling { candidate, .. } => candidate,
            _ => self.attack_target_left,
        }
    }

    /// Named weapon target for ungrouped skills (for snapshots and domain lookups).
    pub(in crate::fight) fn named_attack_target(&self) -> Option<FightActorRef> {
        self.attack_target()
            .or_else(|| {
                self.cooling()
                    .and_then(|(_, candidate)| candidate)
                    .filter(|_| self.lock_target.is_none())
            })
            .or_else(|| {
                self.attack_target_left
                    .filter(|_| self.lock_target.is_none())
            })
    }

    pub(in crate::fight) fn slot_locks(&self) -> Vec<Option<FightActorRef>> {
        (0..self.group_size())
            .map(|slot| self.slot_lock(slot))
            .collect()
    }

    pub(in crate::fight) fn unit_lock(&self) -> Option<FightActorRef> {
        self.group
            .as_ref()
            .map_or(self.lock_target, |group| group.mech_lock)
    }
}

/// Facts produced by a skill's tick update and consumed by motion.
#[allow(
    clippy::struct_excessive_bools,
    reason = "skill update conveys independent phase-transition flags to motion"
)]
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::fight) struct SkillUpdate {
    pub(in crate::fight) backswing_just_finished: bool,
    pub(in crate::fight) prepare_finished: bool,
    pub(in crate::fight) attack_point_rejected: bool,
    pub(in crate::fight) blow_released: bool,
}

impl Simulation {
    /// Holds a finished skill in cooling without a lock for its cooling
    /// duration while keeping its weapon aimed at the previous target, then
    /// returns to idle.
    pub(in crate::fight) fn hold_through_cooling(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
    ) -> bool {
        let Some((started, held)) = self.skill(skill_ref).cooling() else {
            return false;
        };
        let cooling_steps = native_time_units_to_steps(
            self.skill_attack_rules(skill_ref)
                .expect("skill owner identity is stable")
                .cooling_time_units(),
        );
        if step > started.saturating_add(cooling_steps) {
            self.skill_mut(skill_ref).set_cooling(None);
            return false;
        }
        let candidate = held.filter(|_| step < started.saturating_add(cooling_steps));
        let skill = self.skill_mut(skill_ref);
        if skill.lock_target.is_some() {
            skill.write_lock(None);
        }
        skill.set_cooling(Some((started, candidate)));
        if step == started.saturating_add(cooling_steps) {
            skill.set_cooling(None);
        }
        skill.search_target_time = 0;
        if self.skill(skill_ref).standalone() {
            return true;
        }
        self.cool_motion(skill_ref);
        true
    }

    #[allow(
        clippy::too_many_lines,
        reason = "target-search timer, side-arm, grouped-core, and fallback selection share local lock state"
    )]
    pub(in crate::fight) fn update_fight_skill_target_search(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        let quick_switch_target = self
            .skill_attack_rules(skill_ref)
            .expect("skill owner identity is stable")
            .quick_switch_target;
        let team = self
            .skill_owner_team(skill_ref)
            .expect("skill owner identity is stable");
        let skill = self.skill(skill_ref);
        let target = skill
            .attack_target()
            .and_then(|target| self.fight_actor(target));
        let target_alive =
            target.is_some_and(|target| target.alive && target.targetable && target.team != team);
        if !target_alive
            && skill
                .backswing_finish_step()
                .is_some_and(|finish_step| finish_step >= step)
        {
            return Ok(());
        }
        let skill = self.skill(skill_ref);
        if (matches!(skill.phase(), FightSkillPhase::Prepare { .. })
            || skill.phase() == FightSkillPhase::Attack)
            && (!quick_switch_target
                || target_alive
                || skill.performer.burst_active()
                || self.self_splash_winding_up(skill_ref, step))
        {
            return Ok(());
        }
        let lock_alive = skill
            .lock_target
            .and_then(|lock| self.fight_actor(lock))
            .is_some_and(|lock| lock.alive && lock.team != team);
        let idle_state = matches!(skill.state, SkillState::Idle { .. });
        if (idle_state || target_alive || skill.idle) && lock_alive && skill.search_target_time > 0
        {
            self.skill_mut(skill_ref).refresh_search_target_time();
            return Ok(());
        }

        self.skill_mut(skill_ref).searched_this_tick = true;

        let located = |error: Error| {
            error.context(format!("logic step {step} actor {}", skill_ref.owner.id()))
        };
        let grouped_core = skill_ref.owner.unit_id().is_some()
            && self.skill(skill_ref).is_multi_target_group()
            && self
                .skill(skill_ref)
                .siblings()
                .iter()
                .any(|slot| slot.lock_target.is_some());
        let alternating_lock = self.alternating_lock_for_main(skill_ref);
        let mut selected_candidate = if alternating_lock.is_some() {
            alternating_lock
        } else if grouped_core {
            self.select_group_lock_replacement(skill_ref, 0, target_search_order)
                .map_err(located)?
        } else {
            self.select_normal_target_with_order(
                skill_ref,
                target_search_order,
                !self.prepared_at_tick_start(skill_ref),
            )
            .map_err(located)?
        };
        if grouped_core {
            self.take_from_siblings(skill_ref, selected_candidate);
        }
        let idle = selected_candidate.is_none();
        if idle {
            selected_candidate = self
                .select_alive_target(skill_ref, grouped_core.then_some(0))
                .map_err(located)?;
        }
        let skill = self.skill_mut(skill_ref);
        skill.idle = idle;
        if idle {
            skill.attack_target_left = None;
        }
        if let Some(FightActorRef::Building(building_id)) = selected_candidate {
            let skill = self.skill_mut(skill_ref);
            skill.write_lock(Some(FightActorRef::Building(building_id)));
            skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
            skill.set_phase(FightSkillPhase::Idle);
            if !idle {
                self.search_attack_target(skill_ref);
            }
            self.hand_motion_after_lock_search(skill_ref);
            return Ok(());
        }
        let skill = self.skill_mut(skill_ref);
        skill.write_lock(selected_candidate);
        skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
        if !idle {
            self.search_attack_target(skill_ref);
        }
        self.hand_motion_after_lock_search(skill_ref);
        Ok(())
    }

    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(in crate::fight) fn step_actor(
        &mut self,
        actor_id: u64,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.refresh_target_query_snapshot();
        self.refresh_opponent_actor_lists();
        let target_search_order = self.target_search_order();
        if self.step_actor_before_buffs(actor_id, step, &target_search_order, events)? {
            self.step_actor_buffs(actor_id, events)?;
        }
        Ok(())
    }

    /// Runs one unit's tick update before RVO position integration and buffs.
    pub(in crate::fight) fn step_actor_before_buffs(
        &mut self,
        actor_id: u64,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        if !self.actors[&actor_id].alive() {
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let died_this_tick = actor.target_query_alive;
            if !died_this_tick {
                actor.exit_fight_on_death();
            }
            self.sync_beam(actor_id);
            return Ok(false);
        }
        self.update_mech_search(actor_id, target_search_order)?;
        self.step_actor_skill_and_motion(actor_id, step, target_search_order, events)?;
        self.sync_beam(actor_id);
        Ok(self.ending.stop_step.is_none())
    }

    /// Runs unit buff updates last in the unit tick, after RVO position integration.
    pub(in crate::fight) fn step_actor_buffs(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.update_buffs(actor_id, events)
    }

    /// Partitions a unit's extra skills into those updating before vs. after
    /// its main skill, ordered by ascending slot `order`.
    pub(in crate::fight) fn extra_skills_around_main(
        &self,
        actor_id: u64,
    ) -> (Vec<usize>, Vec<usize>) {
        let Some(extras) = self.extra_skills.get(&actor_id) else {
            return (Vec::new(), Vec::new());
        };
        let main_order = self.actors[&actor_id].rules.main_order;
        (0..extras.len()).partition(|&index| extras[index].order < main_order)
    }

    #[allow(clippy::too_many_lines)]
    fn step_actor_skill_and_motion(
        &mut self,
        actor_id: u64,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.actors[&actor_id].skills_active {
            self.actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .skills
                .pause_attack_intervals();
            self.update_transition(actor_id, events)?;
            return Ok(());
        }
        let (extras_before, extras_after) = self.extra_skills_around_main(actor_id);
        if !extras_before.is_empty() {
            self.step_extra_skills(actor_id, &extras_before, step, target_search_order, events)?;
            if !self.actors[&actor_id].alive() {
                return Ok(());
            }
        }
        let core_lock = self.actors[&actor_id].skills.main.lock_target;
        let (motion_before, target_before) = {
            let motion = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .motion;
            motion.behavior_motion_override = false;
            (
                motion.state,
                (
                    motion.next_target_x_q32,
                    motion.next_target_z_q32,
                    motion.next_speed_q32,
                    motion.next_max_speed_q32,
                ),
            )
        };
        let core_attack_state_before = matches!(
            self.actors[&actor_id].skills.main.state,
            SkillState::Attack(_)
        );
        let core_was_attacking =
            self.actors[&actor_id].skills.main.phase() == FightSkillPhase::Attack;
        let body_rotation_q32 = self.actors[&actor_id].body_rotation_q32;
        {
            let skills = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .skills;
            skills.main.lock_written = false;
            skills.main_cooled_motion = false;
        }
        let performed_before = self.actors[&actor_id].skills.main.perform_count;
        let update = self.update_skill(
            SkillRef::main(FightActorRef::Unit(actor_id)),
            step,
            target_search_order,
            events,
        )?;
        let update = match update {
            Some(update) => Some(self.perform_main_blow(actor_id, step, events, update)?),
            None => None,
        };
        // Standalone and self-searching units start and fire slot 0 during its own update.
        if (self.actors[&actor_id].skills.main.standalone()
            || self.actors[&actor_id].skills.main.mech_searches())
            && matches!(
                self.actors[&actor_id].skills.main.phase(),
                FightSkillPhase::Idle | FightSkillPhase::Attack
            )
            && let Some(update) = update
        {
            self.start_standalone_core(actor_id, step, false, update.prepare_finished)?;
            if self.actors[&actor_id]
                .skills
                .main
                .pending()
                .is_some_and(|pending| pending.step == step)
            {
                let _attack_point_rejected =
                    self.release(SkillRef::main(FightActorRef::Unit(actor_id)), events)?;
            }
        }
        self.notify_slot_cycle_completed(
            SkillRef::main(FightActorRef::Unit(actor_id)),
            0,
            performed_before,
            events,
        )?;
        let core = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .main;
        if core_attack_state_before && matches!(core.state, SkillState::Attack(_)) {
            core.refresh_search_target_time();
        }
        let alternating = self.actors[&actor_id].skills.main.is_alternating();
        let fusillade = self.actors[&actor_id].skills.main.fusillade();
        let group_updated_before_motion =
            self.actors[&actor_id].skills.main.is_multi_target_group()
                && (!fusillade || core_was_attacking);
        if group_updated_before_motion {
            let skill = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .skills
                .main;
            if skill.lock_written || skill.lock_target != core_lock {
                skill.set_mech_lock(skill.lock_target);
            }
            let core_entered_attack =
                !core_was_attacking && skill.phase() == FightSkillPhase::Attack;
            self.update_group_slots(
                SkillRef::main(FightActorRef::Unit(actor_id)),
                step,
                core_entered_attack,
                body_rotation_q32,
                target_search_order,
                events,
            )?;
        }
        if !self.actors[&actor_id].alive() {
            return Ok(());
        }
        if alternating {
            let alt_order = self.actors[&actor_id]
                .skills
                .main
                .joined(1)
                .map_or(i32::MAX, |joined| joined.order);
            let (extras_before_alt, extras_after_alt): (Vec<usize>, Vec<usize>) =
                extras_after.into_iter().partition(|&index| {
                    self.extra_skills
                        .get(&actor_id)
                        .and_then(|v| v.get(index))
                        .is_some_and(|extra| extra.order < alt_order)
                });
            if !extras_before_alt.is_empty() {
                self.step_extra_skills(
                    actor_id,
                    &extras_before_alt,
                    step,
                    target_search_order,
                    events,
                )?;
                if !self.actors[&actor_id].alive() {
                    return Ok(());
                }
            }
            self.update_alternating_group_slot(actor_id, step, target_search_order, events)?;
            if !self.actors[&actor_id].alive() {
                return Ok(());
            }
            if !extras_after_alt.is_empty() {
                self.step_extra_skills(
                    actor_id,
                    &extras_after_alt,
                    step,
                    target_search_order,
                    events,
                )?;
            }
        } else if !extras_after.is_empty() {
            self.step_extra_skills(actor_id, &extras_after, step, target_search_order, events)?;
        }
        if !self.actors[&actor_id].alive() {
            return Ok(());
        }
        let arc_parent_before = self.actors[&actor_id].arc_parent_q32();
        self.aim_standalone_turret(actor_id);
        self.step_motion(actor_id, step, events, update, motion_before, target_before)?;
        self.turn_arc_weapons(actor_id, arc_parent_before);
        if self.actors[&actor_id].skills.main.is_grouped()
            && fusillade
            && !group_updated_before_motion
        {
            let skill = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .skills
                .main;
            if skill.lock_written || skill.lock_target != core_lock {
                skill.set_mech_lock(skill.lock_target);
            }
            let core_entered_attack =
                !core_was_attacking && skill.phase() == FightSkillPhase::Attack;
            self.update_group_slots(
                SkillRef::main(FightActorRef::Unit(actor_id)),
                step,
                core_entered_attack,
                body_rotation_q32,
                target_search_order,
                events,
            )?;
        }
        Ok(())
    }

    /// Steps the requested extra skill indices on `actor_id` in order.
    fn step_extra_skills(
        &mut self,
        actor_id: u64,
        indices: &[usize],
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        for &extra_idx in indices {
            if !self.actors[&actor_id].alive() {
                break;
            }
            self.step_extra_skill(actor_id, extra_idx, step, target_search_order, events)?;
        }
        Ok(())
    }

    /// Steps one extra skill: runs its state machine, starts attacks in reach,
    /// advances grouped siblings, and rotates independently mounted weapons.
    fn step_extra_skill(
        &mut self,
        actor_id: u64,
        extra_idx: usize,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let skill_ref = SkillRef::extra(FightActorRef::Unit(actor_id), extra_idx);
        if self.skill(skill_ref).state == SkillState::Lock {
            return Ok(());
        }
        let parent = self.actors[&actor_id].body_rotation_q32;
        let was_idle = matches!(self.skill(skill_ref).state, SkillState::Idle { .. });
        self.skill_mut(skill_ref).lock_written = false;
        let was_attacking = self.skill(skill_ref).phase() == FightSkillPhase::Attack;
        let attack_state_before = matches!(self.skill(skill_ref).state, SkillState::Attack(_));
        let performed_before = self.skill(skill_ref).perform_count;
        if let Some(update) = self.update_skill(skill_ref, step, target_search_order, events)? {
            self.attack_in_reach(skill_ref, step, update, events)?;
        }
        if self.skill(skill_ref).state == SkillState::Lock {
            return Ok(());
        }
        self.notify_slot_cycle_completed(skill_ref, 0, performed_before, events)?;
        if self.skill(skill_ref).state == SkillState::Lock {
            return Ok(());
        }
        if attack_state_before && matches!(self.skill(skill_ref).state, SkillState::Attack(_)) {
            self.skill_mut(skill_ref).refresh_search_target_time();
        }
        if self.skill(skill_ref).is_grouped() && self.actors[&actor_id].alive() {
            let core_entered_attack =
                !was_attacking && self.skill(skill_ref).phase() == FightSkillPhase::Attack;
            self.update_group_slots(
                skill_ref,
                step,
                core_entered_attack,
                parent,
                target_search_order,
                events,
            )?;
        }
        // Non-permanent preemptive hooks: take over main skill on leaving idle,
        // restore it on returning to idle (fast-path transient_preemptive or FSM).
        let is_idle = matches!(self.skill(skill_ref).state, SkillState::Idle { .. });
        if self.takes_main_place(skill_ref) {
            if was_idle && !is_idle {
                self.preemptive_leaves_idle(skill_ref, target_search_order)?;
            } else if !was_idle && is_idle {
                self.preemptive_enters_idle(actor_id, extra_idx);
            }
        } else if was_idle && !is_idle {
            self.on_behaviors_slot_leave_idle(skill_ref, target_search_order)?;
        } else if !was_idle && is_idle {
            self.on_behaviors_slot_enter_idle(actor_id, skill_ref.slot)?;
        }
        if !self.actors[&actor_id].alive() {
            return Ok(());
        }
        self.turn_extra_weapon(actor_id, extra_idx, parent);
        Ok(())
    }

    /// Rotates an extra skill's independently mounted weapons toward its lock,
    /// clamped within any configured firing arc relative to its parent mount.
    fn turn_extra_weapon(&mut self, actor_id: u64, index: usize, chassis: i64) {
        if self.ending.stop_step.is_some() {
            return;
        }
        let Some(extra) = self.extra_skills.get(&actor_id).and_then(|v| v.get(index)) else {
            return;
        };
        if !extra.own_transform() {
            return;
        }
        let actor = &self.actors[&actor_id];
        let Some(view) = actor.skills.extras[index]
            .lock_target
            .and_then(|target| self.fight_actor(target))
        else {
            return;
        };
        let weapons = &extra.attack.weapons;
        let turn = weapons.rotation_speed_mdeg_per_second().map_or_else(
            || actor.turn_q32(),
            |speed| q32_mul(mdeg_to_degrees_q32(speed), NATIVE_LOGIC_DELTA_Q32),
        );
        let parent = match (weapons.mount, actor.turret_rotation()) {
            (crate::rules::WeaponMount::MechBody, Some(turret)) => turret,
            _ => chassis,
        };
        let weapon_count = actor.skills.extras[index].weapon_rotations_q32.len();
        let arcs = (0..weapon_count)
            .map(|offset| extra.arc(offset).copied())
            .collect::<Vec<_>>();
        let bearing = turn_direction_q32(
            view.x_q32.saturating_sub(actor.x_q32),
            view.z_q32.saturating_sub(actor.z_q32),
        );
        let skill = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .extras[index];
        for (rotation, arc) in skill.weapon_rotations_q32.iter_mut().zip(arcs) {
            let turned = bearing.map_or(*rotation, |bearing| {
                rotate_towards_q32(*rotation, bearing, turn)
            });
            *rotation = arc.map_or(turned, |arc| group::held_within_arc(turned, parent, &arc));
        }
    }

    /// Updates unit motion after skills: steps any active movement transition
    /// or delegates to [`Simulation::update_motion`] / extra-skill motion.
    pub(in crate::fight) fn step_motion(
        &mut self,
        actor_id: u64,
        step: u64,
        events: &mut Vec<Event>,
        update: Option<SkillUpdate>,
        motion_before: MotionState,
        target_before: (i64, i64, i64, i64),
    ) -> Result<()> {
        let was_moving = motion_before == MotionState::Moving;
        let behavior_overrode_motion = std::mem::take(
            &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .motion
                .behavior_motion_override,
        );
        let secondary_drives_motion = matches!(
            self.actors[&actor_id].skills.motion_attacker,
            SkillSlot::Extra(_)
        ) || self.actors[&actor_id]
            .skills
            .alternating_member_drives_motion();
        if !behavior_overrode_motion
            && secondary_drives_motion
            && self.actors[&actor_id]
                .skills
                .permanent_preemptive_extra()
                .is_none_or(|p| self.actors[&actor_id].skills.extras[p].state != SkillState::Lock)
            && self.actors[&actor_id].motion.state != MotionState::Stopped
            && (motion_before != MotionState::Transitioning
                || self.actors[&actor_id].motion.transition_to.is_some())
        {
            // The main skill dropping its target idles motion during its own
            // update; an extra skill that claimed motion since finds motion in
            // the pre-skill state.
            let motion = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .motion;
            motion.state = motion_before;
            (
                motion.next_target_x_q32,
                motion.next_target_z_q32,
                motion.next_speed_q32,
                motion.next_max_speed_q32,
            ) = target_before;
        }
        // Preemptive-skill transitions resolve at the end of skill updates,
        // before motion updates.
        self.on_behaviors_preemptive_check(actor_id, events)?;
        if let Flow::Done = self.update_transition(actor_id, events)? {
            // A running transition handles the entire motion update.
            return Ok(());
        }
        if let Some(update) = update {
            self.update_motion(actor_id, step, events, update)?;
        } else if matches!(
            self.actors[&actor_id].skills.motion_attacker,
            SkillSlot::Extra(_)
        ) || self.actors[&actor_id]
            .skills
            .alternating_member_drives_motion()
        {
            self.update_motion(actor_id, step, events, SkillUpdate::default())?;
        } else if self.actors[&actor_id].skills.main.state == SkillState::Lock {
            // Motion queries the locked main skill (which dropped its lock),
            // leaving the unit idle while the preemptive extra skill prepares.
            self.update_motion(actor_id, step, events, SkillUpdate::default())?;
        } else if self.actors[&actor_id].skills.main_cooled_motion {
            self.apply_cool_motion(actor_id);
        } else if (self.actors[&actor_id].skills.main.standalone()
            && (self.ending.stop_step.is_none()
                || self.actors[&actor_id].skills.main.mech_searches()))
            || (self.has_waypoint_command(actor_id)
                && self.actors[&actor_id].motion.state == MotionState::Attacking)
        {
            self.update_motion(actor_id, step, events, SkillUpdate::default())?;
        } else if was_moving
            && self.has_waypoint_command(actor_id)
            && let Flow::Next = self.move_into_cooled_target(actor_id, events)?
        {
            self.follow_command(actor_id, events)?;
        }
        // If skill target-loss (`retarget_pending_blow`, `projectile_burst_lost_target`,
        // or `apply_cool_motion`) idled a unit that began the tick in `Moving` while
        // `MovementPhase::Active`, route `Moving -> Idle` through `begin_transition`
        // here (after `update_transition`) so `Exit` runs its full duration with no
        // same-tick double-step or mid-tick extra-skill suspension.
        if was_moving
            && self.actors[&actor_id].motion.state == MotionState::Idle
            && self.actors[&actor_id].movement_ability_is_active()
            && self.transits(actor_id, MotionState::Moving, MotionState::Idle)
        {
            let motion = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .motion;
            (
                motion.next_target_x_q32,
                motion.next_target_z_q32,
                motion.next_speed_q32,
                motion.next_max_speed_q32,
            ) = target_before;
            self.begin_transition(actor_id, MotionState::Moving, MotionState::Idle, events)?;
        }
        Ok(())
    }

    /// Runs one skill's tick update: cooling/prepare/attack checks, burst
    /// completion, idle target search, state transitions, and due blows.
    pub(in crate::fight) fn update_skill(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<Option<SkillUpdate>> {
        self.skill_mut(skill_ref).nearest_wall = None;
        self.skill_mut(skill_ref).attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
        let backswing_just_finished = self
            .skill(skill_ref)
            .backswing_finish_step()
            .is_some_and(|finish_step| finish_step < step);
        let burst_releasing = self.skill(skill_ref).performer.burst_active();
        self.skill_mut(skill_ref).burst_releasing = burst_releasing;
        if let Performer::Sweep(sweep) = &self.skill(skill_ref).performer
            && sweep.over()
        {
            self.skill_mut(skill_ref).performer = Performer::Normal;
        }
        if let Flow::Done = self.exit_fight_when_over(skill_ref)? {
            return Ok(None);
        }
        if matches!(self.skill(skill_ref).state, SkillState::Lock) {
            return Ok(Some(SkillUpdate::default()));
        }
        if skill_ref.slot == SkillSlot::Main {
            self.tick_alternating_fire_delay(skill_ref);
        }
        if let Flow::Done = self.on_slot_pre_update(skill_ref)? {
            return Ok(None);
        }
        if let Flow::Done = self.update_skill_checks(skill_ref, step, target_search_order)? {
            return Ok(None);
        }
        if let Flow::Done =
            self.finish_attack_at_dead_target(skill_ref, step, target_search_order)?
        {
            return Ok(None);
        }
        if let Flow::Done = self.projectile_burst_lost_target(skill_ref, step, events)? {
            let lock_lives = self
                .skill(skill_ref)
                .lock_target
                .is_some_and(|lock| self.fight_actor_is_alive(lock));
            return Ok(lock_lives.then(SkillUpdate::default));
        }
        // A disabled skill performs no idle search or attack start and keeps
        // its existing target fields.
        if self.skill(skill_ref).disabled
            && matches!(self.skill(skill_ref).state, SkillState::Idle { .. })
        {
            return Ok(None);
        }
        self.update_fight_skill_target_search(skill_ref, step, target_search_order)?;
        if self.skill(skill_ref).phase() == FightSkillPhase::Idle && !self.skill(skill_ref).idle {
            self.search_attack_target(skill_ref);
        }
        self.try_perform_main(skill_ref, step)?;
        let prepare_finished = self.advance_skill_state(skill_ref, step, backswing_just_finished);
        if let Flow::Done = self.retarget_pending_blow(skill_ref) {
            return Ok(None);
        }
        let (flow, attack_point_rejected) =
            self.perform_due_blows(skill_ref, step, prepare_finished, events)?;
        if let Flow::Done = flow {
            return Ok(None);
        }
        Ok(Some(SkillUpdate {
            backswing_just_finished,
            prepare_finished,
            attack_point_rejected,
            blow_released: false,
        }))
    }

    /// Evaluates pre-update slot behaviors (such as magazine reload FSMs) for
    /// both unit skills and armed constructions. Returns `Flow::Done` when the
    /// skill is currently in `Reloading` or transitioned out of `Reloading` on
    /// this tick (ending the skill's tick update while preserving its lock).
    fn on_slot_pre_update(&mut self, skill_ref: SkillRef) -> Result<Flow> {
        match skill_ref.owner {
            FightActorRef::Building(building_id) => {
                Ok(self.on_construction_slot_pre_update(building_id))
            }
            FightActorRef::Unit(unit_id) => {
                let consumed = self.on_behaviors_slot_pre_update(unit_id, skill_ref.slot, 0)?;
                if consumed || matches!(self.skill(skill_ref).state, SkillState::Reloading) {
                    Ok(Flow::Done)
                } else {
                    Ok(Flow::Next)
                }
            }
        }
    }

    /// Starts or continues an attack for a skill whose target is in reach.
    pub(in crate::fight) fn try_start_attack(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target: FightActorRef,
        entered_attack: bool,
        in_attack_angle: bool,
        prepare_finished: bool,
    ) -> Result<()> {
        let attack = self
            .skill_attack_rules(skill_ref)
            .expect("skill owner identity is stable");
        let prepare_steps = native_time_units_to_steps(attack.prepare_time_units());
        let attack_point_steps = native_time_units_to_steps(attack.attack_point_time_units());
        let backswing_steps = native_time_units_to_steps(attack.backswing_time_units());
        let in_turn = self.can_fire_by_take_turns(skill_ref, 0);
        let main_attack_suppressed = skill_ref.slot == SkillSlot::Main
            && matches!(
                skill_ref.owner,
                FightActorRef::Unit(actor_id)
                    if self.actors[&actor_id].movement_suppresses_main_attack_start()
            );
        let skill = self.skill_mut(skill_ref);
        let mut entered_skill_phase = false;
        if !main_attack_suppressed
            && in_turn
            && in_attack_angle
            && skill.pending().is_none()
            && skill.backswing_finish_step().is_none()
            && skill.phase() == FightSkillPhase::Idle
        {
            let from_idle_state = matches!(skill.state, SkillState::Idle { ready_step: None });
            skill.set_phase(if prepare_steps == 0 {
                FightSkillPhase::Attack
            } else {
                FightSkillPhase::Prepare {
                    finish_step: step.saturating_add(prepare_steps),
                }
            });
            entered_skill_phase = prepare_steps > 0 || entered_attack || from_idle_state;
        }
        let blow_due = in_turn
            && skill.pending().is_none()
            && skill.backswing_finish_step().is_none()
            && skill.performer.done()
            && !skill.burst_releasing
            && skill.phase() == FightSkillPhase::Attack
            && !entered_skill_phase
            && skill.started_from_idle != Some(step)
            && !prepare_finished
            && step >= skill.next_attack_step;
        if blow_due && in_attack_angle {
            let interval = self
                .draw_attack_interval(skill_ref)
                .expect("every skill owner's team owns one attack random stream");
            let timing = fitted_attack_timing(attack_point_steps, backswing_steps, interval);
            if let FightActorRef::Unit(actor_id) = skill_ref.owner {
                self.on_behaviors_slot_attack_started(actor_id, skill_ref.slot, 0)?;
            }
            self.skill_mut(skill_ref)
                .schedule_blow(step, interval, timing, target);
            self.handoff_alternating_turn(skill_ref, 0);
        }
        Ok(())
    }

    /// Runs opening state checks: cooling countdown, prepare attackability, and
    /// between-blow attackability.
    fn update_skill_checks(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<Flow> {
        if self.hold_through_cooling(skill_ref, step) {
            return Ok(Flow::Done);
        }
        if matches!(
            self.skill(skill_ref).phase(),
            FightSkillPhase::Prepare { .. }
        ) && !self.check_attackable(skill_ref, target_search_order)?
        {
            self.enter_idle_clearing_targets(skill_ref, target_search_order)?;
            return Ok(Flow::Done);
        }
        if self.between_blows(skill_ref, None, step) {
            if !self.attack_state_check_attackable(skill_ref, None, target_search_order)? {
                self.finish_attack(skill_ref, step, target_search_order)?;
                return Ok(Flow::Done);
            }
            let skill = self.skill_mut(skill_ref);
            if !skill.is_multi_target_group()
                && let Some(target) = skill.attack_target()
                && let Some(pending) = skill.pending_mut()
            {
                pending.target = target;
            }
        }
        Ok(Flow::Next)
    }

    /// Pauses skills once battle end is decided, clearing any active lock and performer.
    pub(in crate::fight) fn exit_fight_when_over(&mut self, skill_ref: SkillRef) -> Result<Flow> {
        if self.ending.stop_step.is_none() {
            return Ok(Flow::Next);
        }
        // Units deferring fight-end drain keep updating their main skill until final exit.
        if let (FightActorRef::Unit(actor_id), SkillSlot::Main) = (skill_ref.owner, skill_ref.slot)
            && self.actors[&actor_id].movement_defers_fight_end_drain()
        {
            return Ok(Flow::Next);
        }
        if self.skill(skill_ref).lock_target.is_some() {
            let clear_velocity = self.ending.terminal_drain_pending;
            let skill = self.skill_mut(skill_ref);
            skill.shield_target = None;
            skill.drop_lock();
            skill.enter(SkillState::Idle { ready_step: None });
            skill.performer.stop();
            skill.total_attack_count = 0;
            if let FightActorRef::Unit(actor_id) = skill_ref.owner {
                self.on_behaviors_slot_reset(actor_id, skill_ref.slot, 0)?;
                let has_command = self.has_waypoint_command(actor_id);
                let mut need_vis_sync = false;
                let mut interrupted_timed = false;
                if let Some(actor) = self.actors.get_mut(&actor_id)
                    && actor.skills.motion_attacker == skill_ref.slot
                {
                    if clear_velocity {
                        actor.motion.current_velocity_x_q32 = 0;
                        actor.motion.current_velocity_z_q32 = 0;
                    }
                    let was_moving = actor.motion.state == MotionState::Moving;
                    let entered_idle = actor.motion.state != MotionState::Idle;
                    actor.lose_target_motion(entered_idle, has_command);
                    actor.skills.motion_attacker = SkillSlot::Main;
                    if was_moving
                        && actor.motion.state == MotionState::Idle
                        && actor.movement_ability_is_active()
                    {
                        interrupted_timed = actor.clear_movement_ability_on_fight_exit();
                        need_vis_sync = true;
                    }
                }
                if interrupted_timed && let Some(ann) = self.tick_annotations.as_mut() {
                    ann.locomotion
                        .push(mechcore_frame::annotations::LocomotionAnnotation::Ended {
                            unit_id: actor_id,
                            reason: mechcore_frame::annotations::LocomotionEndReason::Interrupted,
                        });
                }
                if need_vis_sync {
                    self.sync_actor_visibility(actor_id);
                }
            }
        }
        Ok(Flow::Done)
    }

    /// Ends an attack when its non-quick-switching target dies between blows.
    fn finish_attack_at_dead_target(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<Flow> {
        let quick_switch_target = self
            .skill_attack_rules(skill_ref)
            .expect("skill owner identity is stable")
            .quick_switch_target;
        let skill = self.skill(skill_ref);
        let dead_target = skill.kind != SkillKind::Support
            && !quick_switch_target
            && skill.phase() == FightSkillPhase::Attack
            && skill.backswing_finish_step().is_none()
            && !skill.performer.sweeping()
            && !skill.performer.burst_active()
            && !self.self_splash_winding_up(skill_ref, step)
            && skill
                .attack_target()
                .is_some_and(|target| !self.fight_actor_is_alive(target));
        if dead_target {
            self.finish_attack(skill_ref, step, target_search_order)?;
            return Ok(Flow::Done);
        }
        Ok(Flow::Next)
    }

    /// Advances an idle main skill into prepare or attack when its attack
    /// target is in the attack area, regardless of subsequent motion updates.
    fn try_perform_main(&mut self, skill_ref: SkillRef, step: u64) -> Result<()> {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return Ok(());
        };
        if skill_ref.slot != SkillSlot::Main {
            return Ok(());
        }
        let actor = &self.actors[&actor_id];
        let skill = &actor.skills.main;
        if skill.standalone()
            || skill.mech_searches()
            || skill.is_multi_target_group()
            || self.is_travelling(actor_id)
            || actor.movement_suppresses_main_attack_start()
            || skill.idle
            || skill.phase() != FightSkillPhase::Idle
            || !matches!(skill.state, SkillState::Idle { ready_step: None })
            || skill.pending().is_some()
            || skill.backswing_finish_step().is_some()
        {
            return Ok(());
        }
        let Some(target) = skill.attack_target() else {
            return Ok(());
        };
        if !self.can_fire_by_take_turns(skill_ref, 0)
            || !self.target_in_attack_area(skill_ref, target)
            || !self.may_start_attack(skill_ref)?
        {
            return Ok(());
        }
        let prepare_steps = native_time_units_to_steps(
            self.skill_attack_rules(skill_ref)
                .expect("skill owner identity is stable")
                .prepare_time_units(),
        );
        let skill = self.skill_mut(skill_ref);
        skill.started_from_idle = Some(step);
        skill.set_phase(if prepare_steps == 0 {
            FightSkillPhase::Attack
        } else {
            FightSkillPhase::Prepare {
                finish_step: step.saturating_add(prepare_steps),
            }
        });
        Ok(())
    }

    /// Whether an opposing side still has an active, rebirthing, or
    /// same-tick-fallen unit.
    pub(in crate::fight) fn enemy_left(&self, team: u32) -> bool {
        self.actors.values().any(|actor| {
            actor.placement.team != team
                && (actor.alive()
                    || self.is_rebirthing(actor.placement.unit_id)
                    || actor.target_query_alive)
        })
    }

    /// Finishes releasing remaining projectiles of an active burst after its
    /// target dies mid-burst while idling motion.
    fn projectile_burst_lost_target(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<Flow> {
        let skill = self.skill(skill_ref);
        let active_projectile_burst_lost_target = skill.performer.burst_active()
            && skill
                .attack_target()
                .is_some_and(|target| !self.fight_actor_is_alive(target));
        if active_projectile_burst_lost_target {
            let lock_lives = self
                .skill(skill_ref)
                .lock_target
                .is_some_and(|lock| self.fight_actor_is_alive(lock));
            let has_command = skill_ref
                .owner
                .unit_id()
                .is_some_and(|id| self.has_waypoint_command(id));
            if let Some(actor) = self.moving_mut(skill_ref)
                && !has_command
                && !lock_lives
                && !actor.skills.main.standalone()
            {
                let entered_idle = actor.motion.state != MotionState::Idle;
                actor.lose_target_motion(entered_idle, false);
            }
            self.perform_projectile_burst(skill_ref, 0, step, events)?;
            self.finish_attacking(skill_ref);
            return Ok(Flow::Done);
        }
        Ok(Flow::Next)
    }

    /// Advances expired backswing or prepare phases; returns whether prepare ended.
    fn advance_skill_state(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        backswing_just_finished: bool,
    ) -> bool {
        let skill = self.skill_mut(skill_ref);
        if backswing_just_finished {
            skill.set_backswing_finish_step(None);
        }
        let prepare_finished = matches!(
            skill.phase(),
            FightSkillPhase::Prepare { finish_step } if finish_step <= step
        );
        if prepare_finished {
            skill.set_phase(FightSkillPhase::Attack);
        }
        prepare_finished
    }

    /// Retargets a quick-switching bodied windup or cancels a bodyless windup
    /// whose target left the attack area.
    fn retarget_pending_blow(&mut self, skill_ref: SkillRef) -> Flow {
        let follows = self
            .skill_has_body(skill_ref)
            .expect("skill owner identity is stable")
            && self
                .skill_attack_rules(skill_ref)
                .expect("skill owner identity is stable")
                .quick_switch_target;
        let skill = self.skill(skill_ref);
        let bodyful_quick_switch_target = (follows && skill.pending().is_some())
            .then_some(skill.attack_target())
            .flatten()
            .filter(|&target_id| self.target_in_attack_area(skill_ref, target_id));
        if let Some(target_id) = bodyful_quick_switch_target {
            self.skill_mut(skill_ref)
                .pending_mut()
                .expect("pending attack identity is stable")
                .target = target_id;
        }
        let active_attack_rejected = self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| self.bodyless_attackable_invalid(skill_ref, pending.target));
        if active_attack_rejected {
            let skill = self.skill_mut(skill_ref);
            skill.drop_lock();
            skill.set_pending(None);
            skill.set_phase(FightSkillPhase::Idle);
            let has_command = skill_ref
                .owner
                .unit_id()
                .is_some_and(|id| self.has_waypoint_command(id));
            if let Some(actor) = self.moving_mut(skill_ref) {
                actor.lose_target_motion(true, has_command);
            }
            return Flow::Done;
        }
        Flow::Next
    }

    /// Releases due blows, advances active projectile bursts and sweeps, and
    /// triggers grouped core blows.
    fn perform_due_blows(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        entered_attack: bool,
        events: &mut Vec<Event>,
    ) -> Result<(Flow, bool)> {
        let released_this_step = self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| pending.step <= step);
        let attack_point_rejected = if released_this_step {
            self.release(skill_ref, events)?
        } else {
            false
        };
        if released_this_step
            && skill_ref.slot == SkillSlot::Main
            && self.motion_state(skill_ref.owner) != MotionState::Attacking
        {
            return Ok((Flow::Done, attack_point_rejected));
        }
        self.perform_projectile_burst(skill_ref, 0, step, events)?;
        if self.skill(skill_ref).performer.sweeping()
            && let Some(actor_id) = skill_ref.owner.unit_id()
        {
            self.update_sweep(actor_id, events)?;
        }
        self.finish_attacking(skill_ref);
        if skill_ref.slot == SkillSlot::Main && self.skill(skill_ref).is_multi_target_group() {
            let actor_id = skill_ref
                .owner
                .unit_id()
                .expect("only a unit's skill is grouped");
            self.perform_group_blows(actor_id, step, entered_attack, events)?;
        }
        Ok((Flow::Next, attack_point_rejected))
    }

    /// Checks whether a bodyless unit's wound-up target has left its root
    /// attack area before release.
    pub(in crate::fight) fn bodyless_attackable_invalid(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        let Some(attacker) = self.skill_attacker(skill_ref) else {
            return false;
        };
        !attacker.has_body
            && attacker.attack.impact.windup_interrupt
                != mechcore_modpack::skills::WindupInterrupt::Uninterruptible
            && !self.target_in_attack_area(skill_ref, target)
    }
}
