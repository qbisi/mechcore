mod around;
mod check;
mod extra;
mod group;
mod perform;
mod preemptive;
mod side_arm;

pub(in crate::fight) use perform::Launch;

use super::*;

/// What `SkillAttackController` holds as its attack count while no attack
/// has begun: its constructor's and `Exit`'s value.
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
    /// Where the burst aimed this projectile when it began: the target's
    /// position then, held within the skill's reach
    /// ([`Simulation::attack_position`]), plus the offset, and the height
    /// that point stands at.
    pub(in crate::fight) target_x_q32: i64,
    pub(in crate::fight) target_y_q32: i64,
    pub(in crate::fight) target_z_q32: i64,
    /// The offset alone. A homing projectile applies it relative to where the
    /// target stands when that projectile is released.
    pub(in crate::fight) offset_x_q32: i64,
    pub(in crate::fight) offset_z_q32: i64,
    /// The range-limited aim before scattering, in Q32 (x, z, y), used by
    /// projectile creation to scale the climb. An evenly allocated
    /// burst replaces it with the controller's current or last aiming point.
    pub(in crate::fight) climb_target: (i64, i64, i64),
    /// Whether each subsequent shot leaves for where its target stands on the
    /// preceding tick rather than where the burst initially aimed (bursts
    /// without scatter offsets draw no initial points).
    pub(in crate::fight) aims_at_release: bool,
    /// Whether it leaves for no unit: an evenly allocated burst whose every
    /// unit is gone fires on at the point it last aimed at,
    /// `target` naming the last unit it fired at, dead.
    pub(in crate::fight) targetless: bool,
    pub(in crate::fight) weapon_index: usize,
    /// The skill of the unit that fires it: a standalone weapon's own.
    pub(in crate::fight) skill_slot: usize,
}

/// Dispatch kind for a skill's attack path: direct strike, laser, projectile,
/// or control beam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum SkillKind {
    Strike,
    /// `SuicideEffect`: a blow that takes its own unit's life.
    Suicide,
    /// `FightAroundSkill`: a preemptive strike about its own unit.
    Around,
    /// `FightSupportSkill`: a preemptive skill whose blow does nothing.
    Support,
    Laser,
    Projectile,
    ControlBeam,
    Sweep,
}

impl SkillKind {
    pub(in crate::fight) const fn of(path: &AttackPath) -> Self {
        match path {
            AttackPath::Direct => Self::Strike,
            AttackPath::Suicide => Self::Suicide,
            AttackPath::Support => Self::Support,
            AttackPath::Around { .. } => Self::Around,
            AttackPath::Laser { .. } => Self::Laser,
            AttackPath::Projectile { .. } => Self::Projectile,
            AttackPath::ControlBeam { .. } => Self::ControlBeam,
            AttackPath::Sweep { .. } => Self::Sweep,
        }
    }
}

/// What carries an attack blow out once it is released.
#[derive(Debug, Clone)]
pub(in crate::fight) enum Performer {
    /// `NormalAttackPerformer`: a strike or a beam, which lands as the blow
    /// is released.
    Normal,
    /// A `ProjectileAttackPerformer`: a burst's projectiles, the first
    /// released with the blow and the rest still to come. A count change
    /// replaces it through `ProjectileSkillAttackController`'s listener.
    Projectile {
        pending: Vec<PendingProjectileRelease>,
        /// A count-property notification replaced an attacking performer;
        /// its first perform is due on the next controller update.
        restart: bool,
        /// The burst's `EvenlyAllocatedAttackTargetPositionController`, for
        /// a skill whose row allocates its projectiles evenly.
        evenly: Option<Box<EvenlyAllocated>>,
    },
    /// A `SweepAttackPerformer` under way: the strip it sweeps and what it
    /// has struck.
    Sweep(Box<super::sweep::Sweep>),
}

impl Performer {
    /// The performer a skill of this kind starts with.
    pub(in crate::fight) const fn of(kind: SkillKind) -> Self {
        match kind {
            SkillKind::Projectile => Self::Projectile {
                pending: Vec::new(),
                restart: false,
                evenly: None,
            },
            SkillKind::Strike
            | SkillKind::Suicide
            | SkillKind::Around
            | SkillKind::Support
            | SkillKind::Laser
            | SkillKind::ControlBeam
            | SkillKind::Sweep => Self::Normal,
        }
    }

    /// Whether the performer's work is done: no projectile of a burst left
    /// to release, no sweep under way.
    pub(in crate::fight) fn done(&self) -> bool {
        match self {
            Self::Normal => true,
            Self::Projectile {
                pending, restart, ..
            } => pending.is_empty() && !restart,
            Self::Sweep(sweep) => sweep.over(),
        }
    }

    /// The burst's projectiles still to be released.
    pub(in crate::fight) fn pending(&self) -> &[PendingProjectileRelease] {
        match self {
            Self::Normal | Self::Sweep(_) => &[],
            Self::Projectile { pending, .. } => pending,
        }
    }

    /// Whether a sweep is under way: target checking is disabled until it
    /// finishes, and an invalid target does not interrupt it.
    pub(in crate::fight) const fn sweeping(&self) -> bool {
        matches!(self, Self::Sweep(_))
    }

    /// Stops the burst: `StopAttack` ends a performer's work.
    pub(in crate::fight) fn stop(&mut self) {
        match self {
            Self::Projectile {
                pending,
                restart,
                evenly,
            } => {
                pending.clear();
                *restart = false;
                *evenly = None;
            }
            Self::Sweep(_) => *self = Self::Normal,
            Self::Normal => {}
        }
    }

    /// Takes out the projectiles due by this step, in order.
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

/// Evenly allocated burst target state: the units a burst shares its
/// projectiles among, and the scatter offsets drawn for each as the burst began.
#[derive(Debug, Clone)]
pub(in crate::fight) struct EvenlyAllocated {
    /// `targets`: what it fires at, the next one first: the units within its
    /// reach, or, with none, the skill's target, a building as a unit. Each
    /// projectile takes the first that lives and puts it last.
    pub(in crate::fight) targets: Vec<FightActorRef>,
    /// `positionOffsets`: what is left of each unit's offsets, the next one
    /// first.
    pub(in crate::fight) offsets: BTreeMap<FightActorRef, Vec<(i64, i64)>>,
    /// `WeaponIndex`: the weapon the next projectile leaves, of the two.
    pub(in crate::fight) weapon: usize,
    /// `lastAttackPos`: where the last projectile was aimed, before its
    /// offset; before the first, where the skill aimed at its target as the
    /// burst began (`Prepare`).
    pub(in crate::fight) last_attack: (i64, i64, i64),
    /// What the last projectile was fired at, if one was.
    pub(in crate::fight) last_target: Option<FightActorRef>,
}

/// The skill's state, as `SkillStateController` holds it.
///
/// Every combination of phase, wind-up, backswing and cooling the kernel
/// used to carry apart is one of these, which the unit pairings were
/// counted against before they were folded: a wind-up and a backswing never
/// run together, and neither does anything else with a cooling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum SkillState {
    /// `SkillIdleState`, with the step a finished attack's recovery runs
    /// until, if one still runs: the idle state waits it out before it
    /// starts another.
    Idle { ready_step: Option<u64> },
    /// `SkillPrepareState`, until its prepare time is over.
    Prepare { finish_step: u64 },
    /// `SkillAttackState`, and where in its blow it is.
    Attack(Blow),
    /// `SkillCoolingState`: when it began, and what the weapons still name.
    Cooling {
        started: u64,
        candidate: Option<FightActorRef>,
    },
    /// `SkillReloadingState`: a skill that fires from a magazine and has
    /// emptied it, until the step its reload is over.
    Reloading { finish_step: u64 },
    /// `SkillLockState`: a permanent preemptive skill not yet active, or the
    /// main skill one has replaced. It does not update.
    Locked,
}

/// Where `SkillAttackController` is in a blow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum Blow {
    /// No phase runs: the blow has not begun, or the last one is over.
    Waiting,
    /// The wait before the blow lands, and what it will land on.
    Before(PendingRelease),
    /// The backswing, until its last step.
    After { finish_step: u64 },
}

/// Whether an actor's update goes on to its next part or ends here.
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

/// Shared state for a grouped unit's skills; the core skill holds it and its
/// siblings share it.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Group {
    /// The core's siblings, slot 1 first.
    pub(in crate::fight) siblings: Vec<Skill>,
    /// The rotation of each sibling's weapon, slot 1 first, where the
    /// weapons are fixed to the body: the weapon's own transform, which
    /// outlives what its skill does.
    pub(in crate::fight) sibling_weapon_rotations_q32: Vec<i64>,
    /// What the unit's body is directed at: every lock a slot takes or drops
    /// updates the owner, so this holds the latest lock from core or sibling.
    pub(in crate::fight) mech_lock: Option<FightActorRef>,
    /// The tick the core last started a blow on, which a fusillade's siblings
    /// wait for before they may fire.
    pub(in crate::fight) core_blow_step: Option<u64>,
    pub(in crate::fight) behaviour: GroupBehaviour,
    /// Search timer for a unit that searches for itself: its own search writes
    /// `mech_lock`, and no individual skill overwrites it.
    pub(in crate::fight) mech_search_time: Option<i32>,
    /// For a batch of standalone weapons, the slot whose skill drives motion:
    /// initially the first slot, then whichever searched last while the
    /// current holder held no lock.
    pub(in crate::fight) motion_slot: usize,
    /// Per-slot extra-row config (slot 1 first) for joined rows, or `None` for
    /// main-row slots. A joined slot uses its own row's extra range, attack
    /// angle, and climbing projectile trajectory.
    pub(in crate::fight) joined: Vec<Option<JoinedSlot>>,
}

/// Per-slot configuration for a joined extra-skill row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct JoinedSlot {
    /// The row's own range, in space units, beyond its parent's.
    pub(in crate::fight) range: i64,
    /// The row's attack angle, or the whole circle where the row sets none,
    /// in millidegrees either side.
    pub(in crate::fight) half_angle_mdeg: i64,
    /// Owning technology ID, used to toggle this slot together with the row's
    /// other skills (`None` for `unlock: "always"`).
    pub(in crate::fight) technology: Option<i32>,
    /// Index into `placement.effects.extra_weapons` for slot identity queries.
    pub(in crate::fight) extra_weapon_index: usize,
}

/// Attack-range bonus for a main row's grouped slot: ten metres beyond its
/// parent's range.
pub(in crate::fight) const MAIN_SLOT_RANGE_ADDEND: i64 = 10_000;

/// Turn-taking policy among a skill group's weapons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum GroupBehaviour {
    /// `GroupedSkillAttackBehaviour`: each skill attacks on its own.
    Each,
    /// A `GroupedSkillFusilladeBehaviour`: the siblings fire with the core.
    Fusillade,
    /// Unlinked batch of standalone weapons, each searching and attacking
    /// independently.
    Standalone,
}

/// Kind of main-slot preemption lease held on a unit's [`SkillManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum PreemptionKind {
    /// Temporary takeover: holds `main` in [`SkillState::Locked`] until the
    /// holder returns to idle and releases the lock.
    Transient,
    /// Permanent takeover: locks `main` for the rest of the fight and replaces
    /// it as the unit's primary searcher and motion driver.
    Permanent,
}

/// Identity of the subsystem currently holding a unit's main-slot preemption lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum PreemptionHolder {
    /// An extra skill (transient around/support/rocket-punch or permanent takeover).
    Extra(usize),
    /// A preemptive unit missile interceptor identified by its stable registration key.
    Interceptor(u64),
}

/// Active main-slot preemption lease tracked by [`SkillManager`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct MainPreemption {
    pub(in crate::fight) holder: PreemptionHolder,
    pub(in crate::fight) kind: PreemptionKind,
}

/// The skills an owner (unit or construction) runs: its main skill plus any
/// extra skills added by technologies, kept in ascending skill ID order.
#[derive(Debug, Clone)]
pub(in crate::fight) struct SkillManager {
    /// Primary attack skill.
    pub(in crate::fight) main: Skill,
    /// Additional skills granted by technologies or abilities.
    pub(in crate::fight) extras: Vec<ExtraSkill>,
    /// Active main-slot preemption lease, arbitrated across transient extra
    /// skills, permanent takeovers, and preemptive unit interceptors.
    preemption: Option<MainPreemption>,
}

impl SkillManager {
    /// The live `SkillHitEffectController` lists. A grouped skill shares its
    /// registration order across the slots represented by its core.
    pub(in crate::fight) fn hit_provider_orders_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut Vec<crate::modifier::EffectProvider>> {
        std::iter::once(&mut self.main.hit_provider_order).chain(
            self.extras
                .iter_mut()
                .map(|extra| &mut extra.skill.hit_provider_order),
        )
    }

    /// Pauses skill clocks during a tick with no skill update (pending summons
    /// can resume a fight after temporarily having no enemy).
    pub(in crate::fight) fn hold_attack_clocks(&mut self) {
        let skills = std::iter::once(&mut self.main)
            .chain(self.extras.iter_mut().map(|extra| &mut extra.skill));
        for skill in skills {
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
        }
    }

    /// A unit rising where it fell enters the fight with every skill's
    /// `attackTime` at its interval: the first blow is due at once.
    pub(in crate::fight) fn ready_attack_clocks(&mut self, step: u64) {
        let now = i64::try_from(step).unwrap_or(i64::MAX);
        let skills = std::iter::once(&mut self.main)
            .chain(self.extras.iter_mut().map(|extra| &mut extra.skill));
        for skill in skills {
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

    /// Shifts all attack schedules forward by one tick when no skill updates
    /// (for example while a unit is burrowing or surfacing).
    pub(in crate::fight) fn pause_attack_intervals(&mut self) {
        let skills = std::iter::once(&mut self.main)
            .chain(self.extras.iter_mut().map(|extra| &mut extra.skill));
        for skill in skills {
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
        }
    }
}

/// One extra skill added by an extra-weapon technology (one entry per weapon
/// for a standalone row).
#[derive(Debug, Clone)]
pub(in crate::fight) struct ExtraSkill {
    pub(in crate::fight) skill: Skill,
    /// The technology's row, which the skill is run from.
    pub(in crate::fight) rules: ExtraWeaponConfig,
    /// The terrain its hit leaves, a fire or an oil, if its row leaves one.
    pub(in crate::fight) terrain: Option<crate::layout::TerrainSpec>,
    /// The buff its hit writes on what it struck.
    pub(in crate::fight) buff: Option<crate::layout::SkillBuff>,
    /// The fire its unit's death leaves, for an explosion.
    pub(in crate::fight) dead_fire: Option<crate::layout::TerrainSpec>,
    /// Base damage from this skill's own stat set when it carries no damage
    /// rate.
    pub(in crate::fight) skill_corrections: Vec<crate::data::Entry>,
    /// The first of the row's weapons this skill fires: the first of its own
    /// for a standalone row, the first of every other.
    pub(in crate::fight) weapon: usize,
}

impl SkillManager {
    pub(in crate::fight) const fn new(main: Skill) -> Self {
        Self {
            main,
            extras: Vec::new(),
            preemption: None,
        }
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

    /// Returns the extra-skill index currently preempting the main skill
    /// (transient or permanent), if an extra skill holds the lease.
    pub(in crate::fight) const fn active_preemptive_extra(&self) -> Option<usize> {
        match self.preemption {
            Some(MainPreemption {
                holder: PreemptionHolder::Extra(index),
                ..
            }) => Some(index),
            _ => None,
        }
    }

    /// Locks `slot`, clearing its targets and stopping any running performer.
    pub(in crate::fight) fn lock_slot(&mut self, slot: SkillSlot) {
        preemptive::lock(self.get_mut(slot));
    }

    /// Unlocks `slot` into idle, clearing stale targets and resetting search time.
    pub(in crate::fight) fn unlock_slot(&mut self, slot: SkillSlot) {
        preemptive::unlock(self.get_mut(slot));
    }

    /// Resets `slot` through lock -> unlock so targets clear and search restarts.
    pub(in crate::fight) fn reset_slot(&mut self, slot: SkillSlot) {
        let skill = self.get_mut(slot);
        preemptive::lock(skill);
        preemptive::unlock(skill);
    }

    /// Attempts to acquire the unique main-slot preemption lock for `holder`.
    ///
    /// `Transient` succeeds only when no preemption lease is held. `Permanent`
    /// succeeds unless another `Permanent` takeover is already active,
    /// superseding any running `Transient` holder. On success, puts `main`
    /// into [`SkillState::Locked`].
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

    /// How many of `GetSkills()`' slots the main skill holds: one, or one
    /// for each skill of its group.
    pub(in crate::fight) fn main_slots(&self) -> usize {
        self.main.group_size().max(1)
    }

    /// The first of `GetSkills()`' slots an extra skill holds: after the
    /// main skill's and every earlier extra skill's, one each or one for
    /// each skill of its group.
    pub(in crate::fight) fn extra_first_slot(&self, index: usize) -> usize {
        self.main_slots()
            + self.extras[..index]
                .iter()
                .map(|extra| extra.skill.group_size().max(1))
                .sum::<usize>()
    }

    /// The skill holding a slot of `GetSkills()`, and which of its group's
    /// skills the slot is: the main skill's for a slot among its group's, an
    /// extra skill's after them.
    pub(in crate::fight) fn at_slot(&self, slot: usize) -> (SkillSlot, usize) {
        let main_slots = self.main_slots();
        if slot < main_slots {
            return (SkillSlot::Main, slot);
        }
        let mut first = main_slots;
        for (index, extra) in self.extras.iter().enumerate() {
            let held = extra.skill.group_size().max(1);
            if slot < first + held {
                return (SkillSlot::Extra(index), slot - first);
            }
            first += held;
        }
        (SkillSlot::Extra(slot - first + self.extras.len()), 0)
    }

    pub(in crate::fight) fn get(&self, slot: SkillSlot) -> &Skill {
        match slot {
            SkillSlot::Main => &self.main,
            SkillSlot::Extra(index) => &self.extras[index].skill,
        }
    }

    pub(in crate::fight) fn get_mut(&mut self, slot: SkillSlot) -> &mut Skill {
        match slot {
            SkillSlot::Main => &mut self.main,
            SkillSlot::Extra(index) => &mut self.extras[index].skill,
        }
    }
}

impl ExtraSkill {
    /// The arc one of its weapons turns within, if its row gives one.
    pub(in crate::fight) fn arc(&self, offset: usize) -> Option<&WeaponArc> {
        self.rules
            .attack
            .weapons
            .arcs
            .as_ref()
            .and_then(|arcs| arcs.get(self.weapon + offset))
    }

    /// Whether its weapon rotates on an independent transform: weapons with a
    /// limited arc, standalone rows, and side arms all have an independent
    /// transform (turning freely when unconstrained).
    pub(in crate::fight) fn own_transform(&self) -> bool {
        let weapons = &self.rules.attack.weapons;
        weapons.arcs.is_some()
            || weapons.layout == crate::rules::WeaponLayout::Standalone
            || weapons.is_side_arm
    }
}

/// Identifies one of an owner's skills: its main skill or an extra skill by
/// index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::fight) enum SkillSlot {
    Main,
    Extra(usize),
}

/// One skill of one owner: what the skill machine runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::fight) struct SkillRef {
    pub(in crate::fight) owner: FightActorRef,
    pub(in crate::fight) slot: SkillSlot,
}

impl SkillRef {
    /// An owner's main skill.
    pub(in crate::fight) const fn main(owner: FightActorRef) -> Self {
        Self {
            owner,
            slot: SkillSlot::Main,
        }
    }
}

/// Runtime state of one combat skill: target lock, weapon target, state
/// machine, and in-progress attack performer.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a separate field of `FightSkill` or its controllers"
)]
#[derive(Debug, Clone)]
pub(in crate::fight) struct Skill {
    /// `SkillHitEffectController`'s live registration list.
    /// A newly created skill has no previously registered hit effects.
    pub(in crate::fight) hit_provider_order: Vec<crate::modifier::EffectProvider>,
    /// Kill count tracked per extra skill (the main skill uses `Actor.stats`);
    /// each clears independently at fight exit.
    pub(in crate::fight) kill_count: i64,
    pub(in crate::fight) weapon_rotations_q32: Vec<i64>,
    pub(in crate::fight) next_attack_step: u64,
    /// Scheduled interval for this cycle in logic ticks (base interval plus
    /// sampled stagger). Before the first attack this reflects the initial
    /// deployment draw.
    pub(in crate::fight) current_attack_interval: u64,
    /// Reference step from which elapsed attack time is measured (reset when a
    /// blow starts, or snapped to the interval on refresh); scheduling uses
    /// `next_attack_step`.
    pub(in crate::fight) attack_time_anchor: i64,
    /// The last clock boundary this skill reached. Before its update, a
    /// data refresh reads the preceding boundary, not this tick's future
    /// increment. Held clocks advance this boundary with their anchor.
    pub(in crate::fight) attack_time_step: i64,
    /// What the mech's body is directed at: the target its search found, which
    /// it moves toward and which a unit with a body keeps facing while it
    /// attacks. A recording carries it as `mech_lock_target`.
    ///
    /// When an enemy construction blocks the line of fire,
    /// [`Skill::attack_target`] can redirect the weapons while the lock holds.
    pub(in crate::fight) lock_target: Option<FightActorRef>,
    /// Enemy construction obstructing the line of fire, paired with the lock
    /// it was found for so it invalidates automatically once `lock_target`
    /// changes.
    pub(in crate::fight) in_the_way: Option<(u64, FightActorRef)>,
    /// First obstructing wall found during the current skill update, reused
    /// even if the lock changes within that update.
    pub(in crate::fight) nearest_wall: Option<u64>,
    /// Cached attack target retained across a lock change until the next
    /// attack-target search, paired with the new lock. An empty actor target
    /// (when targeting a shield) is retained as well.
    pub(in crate::fight) kept_attack_target: Option<(Option<FightActorRef>, FightActorRef)>,
    /// Active energy shield covering the lock, paired with that lock, targeted
    /// in place of the locked actor while the lock holds.
    pub(in crate::fight) target_shield: Option<(u64, FightActorRef)>,
    pub(in crate::fight) search_target_time: i32,
    pub(in crate::fight) searched_this_tick: bool,
    /// Nearest candidate recorded by the most recent target selector query, or
    /// `None` if no candidate was measured.
    pub(in crate::fight) nearest_actor: Option<FightActorRef>,
    /// Whether this skill was prepared on the tick-start query snapshot. See
    /// [`Simulation::prepared_at_tick_start`].
    pub(in crate::fight) search_prepared: bool,
    /// The step a bodyless skill whose motion already attacks started its
    /// attack state on, from its own update: the state is not updated on the
    /// tick it is entered, so its first blow waits for the next.
    pub(in crate::fight) started_from_idle: Option<u64>,
    /// Which `SkillStateController` state the skill is in, with what that
    /// state carries.
    pub(in crate::fight) state: SkillState,
    /// Unit skill group held by the core skill (`None` for ungrouped skills,
    /// or a core-only group when grouped with no siblings).
    pub(in crate::fight) group: Option<Group>,
    /// Whether `ChangeLockTarget` wrote this skill's lock on the current
    /// update, whether or not the lock it wrote is new: a grouped core's
    /// search that finds the unit it already holds still hands it to the
    /// owner.
    pub(in crate::fight) lock_written: bool,
    /// True when an extra skill has been disabled by a technology-disabling buff.
    pub(in crate::fight) disabled: bool,
    /// Whether this skill's death-explosion hook is currently registered;
    /// cleared on fight exit even if pending summons later resume combat.
    pub(in crate::fight) death_effect_enabled: bool,
    /// Whether secondary damage is active on this skill until its provider
    /// deactivates.
    pub(in crate::fight) secondary_damage_enabled: bool,
    pub(in crate::fight) kind: SkillKind,
    pub(in crate::fight) performer: Performer,
    /// Zero-based index of blows started since entering the attack state
    /// (initialized to [`ATTACK_COUNT_RESET`], incremented as each blow passes
    /// its attack point, e.g. for ramping beam damage multipliers).
    pub(in crate::fight) attack_count: i32,
    /// Total blows started this fight; reset on fight enter/exit, preserved
    /// across attack-state exits.
    pub(in crate::fight) total_attack_count: i32,
    /// Completed blow cycles (including backswing) since entering the attack
    /// state; cleared on leaving the attack state.
    pub(in crate::fight) perform_count: u32,
    /// Tracks a zero-backswing blow whose active phase (burst or sweep) is
    /// still running until completion increments `perform_count`.
    pub(in crate::fight) attacking_unfinished: bool,
    /// Whether a multi-projectile burst was still releasing when this skill's
    /// last update began (keeping its target name active on the final shot).
    pub(in crate::fight) burst_releasing: bool,
    /// Remaining rounds in a magazine-fed skill, or `None` for non-magazine
    /// skills.
    pub(in crate::fight) rounds: Option<u32>,
    /// Weapon attack target retained after `lock_target` clears (for instance
    /// when a grouped core steals a sibling's target or a move ability stops
    /// attacks) until the skill searches again.
    pub(in crate::fight) attack_target_left: Option<FightActorRef>,
    /// True when the last lock search found no attackable enemy and fell back
    /// to any live enemy ([`Simulation::select_alive_target`]); the attack
    /// target is cleared so the lock only guides movement.
    pub(in crate::fight) idle: bool,
    /// A main skill's `shouldSideArmFire`: the turn is its side arm's.
    pub(in crate::fight) side_arm_fires: bool,
    /// A main skill's `sideArmFireDelayTicks`: the ticks its side arm waits
    /// in its turn before it may begin a blow.
    pub(in crate::fight) side_arm_fire_delay: u64,
    /// Previous lock target saved across lock changes so a side arm can search
    /// around it while the main skill holds no lock.
    pub(in crate::fight) prev_lock_for_side_arm: Option<FightActorRef>,
    /// The effect a control beam's attack holds, while it attacks
    /// (`NormalAttackPerformer`'s effect).
    pub(in crate::fight) beam: Option<super::control::Beam>,
}

impl Skill {
    /// Increments the skill's target-search cooldown counter by one tick.
    pub(in crate::fight) fn refresh_search_target_time(&mut self) {
        self.search_target_time -= 1;
    }

    /// A skill entering the fight: idle, no lock, nothing scheduled.
    pub(in crate::fight) fn new(
        weapon_rotations_q32: Vec<i64>,
        group: Option<(usize, GroupBehaviour)>,
        magazine: Option<Magazine>,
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
            joined: Vec::new(),
        });
        Self {
            weapon_rotations_q32,
            next_attack_step: 0,
            current_attack_interval: 0,
            kill_count: 0,
            hit_provider_order: Vec::new(),
            attack_time_anchor: 0,
            attack_time_step: -1,
            lock_target: None,
            in_the_way: None,
            nearest_wall: None,
            kept_attack_target: None,
            target_shield: None,
            // Prepare replaces this initial value with the presearch batch
            // ordinal before the fight opens.
            search_target_time: SEARCH_TARGET_RESET_TICKS,
            searched_this_tick: false,
            nearest_actor: None,
            search_prepared: false,
            started_from_idle: None,
            state: SkillState::Idle { ready_step: None },
            group,
            lock_written: false,
            disabled: false,
            death_effect_enabled: true,
            secondary_damage_enabled: false,
            kind,
            performer,
            attack_count: ATTACK_COUNT_RESET,
            total_attack_count: 0,
            perform_count: 0,
            attacking_unfinished: false,
            burst_releasing: false,
            rounds: magazine.map(|magazine| magazine.capacity),
            attack_target_left: None,
            idle: false,
            side_arm_fires: false,
            side_arm_fire_delay: 0,
            prev_lock_for_side_arm: None,
            beam: None,
        }
    }

    /// A grouped core's sibling as it enters the fight, and as leaving the
    /// fight or failing a check leaves it: idle, with no lock and nothing
    /// scheduled. Its weapon's pose and its group live on the core.
    pub(in crate::fight) fn sibling_entering(kind: SkillKind) -> Self {
        Self {
            search_target_time: 0,
            ..Self::new(Vec::new(), None, None, kind)
        }
    }

    /// Whether at least one blow in this attack cycle has been performed.
    pub(in crate::fight) const fn performed(&self) -> bool {
        self.attack_count > ATTACK_COUNT_RESET
    }

    /// Reported attack count including any blow currently winding up before
    /// its attack point.
    pub(in crate::fight) fn started_attack_count(&self) -> i32 {
        self.attack_count + i32::from(matches!(self.state, SkillState::Attack(Blow::Before(_))))
    }

    /// A blow performed takes a round from the magazine, if the skill has one.
    pub(in crate::fight) fn fire_round(&mut self) {
        if let Some(rounds) = &mut self.rounds {
            *rounds = rounds.saturating_sub(1);
        }
    }

    /// Refreshes the attack interval, discarding sampled stagger. A clock
    /// exactly at its previous interval follows the new interval; any other
    /// clock keeps its elapsed time.
    pub(in crate::fight) fn refresh_datas(&mut self, interval: u64, step: u64) {
        let now = self.attack_time_step;
        let ready = now - self.attack_time_anchor
            == i64::try_from(self.current_attack_interval).unwrap_or(i64::MAX);
        self.current_attack_interval = interval;
        if ready {
            self.attack_time_anchor = now - i64::try_from(interval).unwrap_or(i64::MAX);
            self.next_attack_step = step;
        } else {
            // RefreshDatas preserves elapsed attackTime. Recompute its due
            // step even when the old deadline was clamped to zero: a longer
            // interval can put an initially ready clock back into its wait.
            self.next_attack_step = u64::try_from(
                self.attack_time_anchor
                    .saturating_add(i64::try_from(interval).unwrap_or(i64::MAX))
                    .max(0),
            )
            .unwrap_or_default();
        }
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

    /// Rotates every weapon toward a bearing by at most one tick's turn rate.
    pub(in crate::fight) fn turn_weapons_towards(&mut self, bearing_q32: i64, turn_q32: i64) {
        for rotation in &mut self.weapon_rotations_q32 {
            *rotation = rotate_towards_q32(*rotation, bearing_q32, turn_q32);
        }
    }

    /// The coarse phase: idle (a cooling reads idle), preparing, attacking.
    pub(in crate::fight) const fn phase(&self) -> FightSkillPhase {
        match self.state {
            SkillState::Idle { .. }
            | SkillState::Cooling { .. }
            | SkillState::Reloading { .. }
            | SkillState::Locked => FightSkillPhase::Idle,
            SkillState::Prepare { finish_step } => FightSkillPhase::Prepare { finish_step },
            SkillState::Attack(_) => FightSkillPhase::Attack,
        }
    }

    /// Moves to a coarse phase, carrying a running backswing across, as the
    /// fields this replaces did.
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

    /// Transitions the skill state machine; leaving the attack state resets
    /// the attack count to [`ATTACK_COUNT_RESET`] and stops any active
    /// performer.
    pub(in crate::fight) fn enter(&mut self, state: SkillState) {
        // Leaving idle resets the search clock before the newly entered state
        // can check whether a limited weapon may search again.
        if matches!(self.state, SkillState::Idle { .. })
            && !matches!(state, SkillState::Idle { .. })
        {
            self.search_target_time = SEARCH_TARGET_RESET_TICKS;
        }
        if matches!(self.state, SkillState::Attack(_)) && !matches!(state, SkillState::Attack(_)) {
            self.attack_count = ATTACK_COUNT_RESET;
            self.perform_count = 0;
            self.attacking_unfinished = false;
            // Leaving the attack state also clears any active burst/sweep so
            // it cannot resume after cooling.
            self.performer.stop();
        }
        if matches!(self.state, SkillState::Attack(Blow::After { .. }))
            && state == SkillState::Attack(Blow::Waiting)
        {
            self.perform_count += 1;
        }
        self.state = state;
    }

    /// Completed blow count at `step`, counting a blow whose backswing ends on
    /// this step even though the state transitions out of backswing on the
    /// next tick.
    pub(in crate::fight) fn performed_count(&self, step: u64) -> u32 {
        self.perform_count
            + u32::from(matches!(
                self.state,
                SkillState::Attack(Blow::After { finish_step }) if step >= finish_step
            ))
    }

    /// The blow being wound up, if one is.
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

    /// The last step of a running backswing, in an attack or waited out in
    /// idle.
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

    /// Pauses cooling during a tick when the skill state does not update, so
    /// an active cooling state finishes one tick later.
    fn hold_cooling(&mut self) {
        if let SkillState::Cooling { started, .. } = &mut self.state {
            *started = started.saturating_add(1);
        }
    }

    /// When the cooling began, and what the weapons name through it.
    pub(in crate::fight) const fn cooling(&self) -> Option<(u64, Option<FightActorRef>)> {
        match self.state {
            SkillState::Cooling { started, candidate } => Some((started, candidate)),
            _ => None,
        }
    }

    /// Starts, updates or ends a cooling; ending it leaves the skill idle.
    pub(in crate::fight) fn set_cooling(&mut self, cooling: Option<(u64, Option<FightActorRef>)>) {
        self.enter(match (cooling, self.state) {
            (Some((started, candidate)), _) => SkillState::Cooling { started, candidate },
            (None, SkillState::Cooling { .. }) => SkillState::Idle { ready_step: None },
            (None, state) => state,
        });
    }
}

impl Skill {
    /// The shield the skill fires at in place of its lock, while the lock is
    /// the one it was found for.
    pub(in crate::fight) fn shield_target(&self) -> Option<u64> {
        if self.idle {
            return None;
        }
        match self.target_shield {
            Some((shield, found_for)) if self.lock_target == Some(found_for) => Some(shield),
            _ => None,
        }
    }

    /// What this actor's weapons fire at: the construction in the way if one
    /// stands there for the current lock, the lock itself otherwise, and
    /// nothing while the skill is [`Skill::idle`].
    ///
    /// Range, attack angle, release and the question of whether the target
    /// is still alive are all asked of this. Where to move and where a body
    /// faces are asked of `lock_target`.
    pub(in crate::fight) fn attack_target(&self) -> Option<FightActorRef> {
        if self.idle {
            return None;
        }
        self.checked_attack_target()
    }

    /// Underlying actor target behind any shield target: the obstructing
    /// construction if any, or the lock itself, even when an alive-only
    /// fallback left the skill idle.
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

    /// Current attack target: a shield replacement clears it even when an
    /// alive-only fallback set `idle`, and the shield target persists until
    /// the next attack-target search.
    pub(in crate::fight) fn checked_actor_target(&self) -> Option<FightActorRef> {
        self.checked_attack_target().filter(|_| {
            self.target_shield
                .is_none_or(|(_, found_for)| self.lock_target != Some(found_for))
        })
    }

    /// Drops the unit's target along with all grouped slots (siblings are
    /// reallocated once the core resumes attacking; no-op for ungrouped
    /// units).
    pub(in crate::fight) fn drop_lock(&mut self) {
        self.write_lock(None);
        self.set_mech_lock(None);
    }

    /// Every sibling slot left idle, with no allocation and nothing
    /// scheduled, as leaving the fight leaves them; each keeps its interval
    /// and its clock.
    pub(in crate::fight) fn clear_slots(&mut self) {
        self.clear_slots_cooling_before(None, false);
    }

    /// [`Self::clear_slots`] while a decided fight continues: slots already
    /// cooling before `step` continue cooling on their previous target without
    /// a lock. If the core was already stopped, every cooling predates this
    /// update even if clock-holding shifted its stored start onto this tick.
    pub(in crate::fight) fn clear_slots_cooling_before(
        &mut self,
        step: Option<u64>,
        core_stopped_before_update: bool,
    ) {
        let kind = self.kind;
        for sibling in self.siblings_mut() {
            // Updates skip every flattened skill without a lock, including an
            // idle sibling retaining an old target; only fight exit clears it.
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
                death_effect_enabled: sibling.death_effect_enabled,
                current_attack_interval: sibling.current_attack_interval,
                attack_time_anchor: sibling.attack_time_anchor,
                attack_time_step: sibling.attack_time_step,
                beam: sibling.beam,
                ..Self::sibling_entering(kind)
            };
        }
    }

    /// Updates the skill's lock target and propagates lock-change hooks.
    pub(in crate::fight) fn write_lock(&mut self, lock: Option<FightActorRef>) {
        let changed = lock != self.lock_target;
        if lock.is_some() {
            self.attack_target_left = None;
        }
        if lock != self.lock_target && self.lock_target.is_some() {
            self.prev_lock_for_side_arm = self.lock_target;
        }
        self.lock_target = lock;
        self.lock_written |= changed;
    }

    pub(in crate::fight) const fn is_grouped(&self) -> bool {
        self.group.is_some()
    }

    /// Target followed by unit movement: the skill's attack target, or for a
    /// batch of standalone weapons the attack target of the first slot holding
    /// a lock.
    pub(in crate::fight) fn batch_attack_target(&self) -> Option<FightActorRef> {
        if !self.standalone() {
            return self.attack_target();
        }
        (0..self.group_size())
            .find(|&slot| self.slot_lock(slot).is_some())
            .and_then(|slot| self.group_attack_target(slot))
    }

    /// Whether this unit uses an unlinked batch of standalone weapons.
    pub(in crate::fight) fn standalone(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.behaviour == GroupBehaviour::Standalone)
    }

    /// Total number of skills in the group (including the core), or zero if
    /// ungrouped.
    pub(in crate::fight) fn group_size(&self) -> usize {
        self.group
            .as_ref()
            .map_or(0, |group| group.siblings.len() + 1)
    }

    /// Whether the group fires its siblings with its core.
    pub(in crate::fight) fn fusillade(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.behaviour == GroupBehaviour::Fusillade)
    }

    /// A joined row's own numbers for a slot of it, `None` for a slot of the
    /// main row or a skill no row joined.
    pub(in crate::fight) fn joined(&self, slot: usize) -> Option<JoinedSlot> {
        slot.checked_sub(1).and_then(|sibling| {
            self.group
                .as_ref()
                .and_then(|group| group.joined.get(sibling).copied().flatten())
        })
    }

    /// The core's siblings, none for a skill that is not grouped.
    pub(in crate::fight) fn siblings(&self) -> &[Self] {
        self.group.as_ref().map_or(&[], |group| &group.siblings)
    }

    pub(in crate::fight) fn siblings_mut(&mut self) -> &mut [Self] {
        self.group
            .as_mut()
            .map_or(&mut [], |group| &mut group.siblings)
    }

    /// The rotation of a sibling's weapon fixed to the body.
    pub(in crate::fight) fn sibling_weapon_rotation_q32(&self, slot: usize) -> i64 {
        self.group
            .as_ref()
            .expect("only a grouped skill has siblings")
            .sibling_weapon_rotations_q32[slot - 1]
    }

    /// Hands the owner a lock, where a group keeps one for it and the unit
    /// does not search for itself.
    pub(in crate::fight) fn set_mech_lock(&mut self, lock: Option<FightActorRef>) {
        if let Some(group) = &mut self.group
            && group.mech_search_time.is_none()
        {
            group.mech_lock = lock;
        }
    }

    /// Whether the unit searches for itself (`MechSearchTargetController`).
    pub(in crate::fight) fn mech_searches(&self) -> bool {
        self.group
            .as_ref()
            .is_some_and(|group| group.mech_search_time.is_some())
    }

    /// `RefreshAttackData` from the core to every sibling: each is due when
    /// the core is.
    pub(in crate::fight) fn align_slots_to_core(&mut self, siblings_to_update: bool) {
        // `RefreshAttackData(core, true)`: the core's interval and clock. In
        // the core's update, each sibling's own update this tick then adds
        // one to it.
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

    /// Returns the `index`th skill of the group (core at 0, followed by
    /// siblings).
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

    /// A slot of the group, the core's siblings only.
    pub(in crate::fight) fn sibling(&self, slot: usize) -> &Self {
        &self.siblings()[slot - 1]
    }

    pub(in crate::fight) fn sibling_mut(&mut self, slot: usize) -> &mut Self {
        &mut self.siblings_mut()[slot - 1]
    }

    /// What a slot has locked.
    pub(in crate::fight) fn slot_lock(&self, slot: usize) -> Option<FightActorRef> {
        if slot < self.group_size().max(1) {
            self.group_skill(slot).lock_target
        } else {
            None
        }
    }

    /// What a slot's weapon names.
    pub(in crate::fight) fn group_attack_target(&self, slot: usize) -> Option<FightActorRef> {
        if slot < self.group_size().max(1) {
            self.group_skill(slot).weapon_target()
        } else {
            None
        }
    }

    /// What the weapon names: the attack target while the skill holds a
    /// lock, and once it holds none, what a cooling still names or what
    /// the lock's loss left it firing at.
    pub(in crate::fight) fn weapon_target(&self) -> Option<FightActorRef> {
        if self.lock_target.is_some() {
            return self.attack_target();
        }
        match self.state {
            SkillState::Cooling { candidate, .. } => candidate,
            _ => self.attack_target_left,
        }
    }

    /// What an ungrouped skill's weapon names: its attack target, none while
    /// it fires at a shield, which the recording cannot name, and once it
    /// holds no lock, what a cooling still names or what `StopAttack` left.
    pub(in crate::fight) fn named_attack_target(&self) -> Option<FightActorRef> {
        self.attack_target()
            .filter(|_| self.shield_target().is_none())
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

    /// Each slot's lock, the core first.
    pub(in crate::fight) fn slot_locks(&self) -> Vec<Option<FightActorRef>> {
        (0..self.group_size())
            .map(|slot| self.slot_lock(slot))
            .collect()
    }

    /// The lock a recording reads as the unit's: a grouped unit's latest
    /// slot lock, and any other skill's own.
    pub(in crate::fight) fn unit_lock(&self) -> Option<FightActorRef> {
        self.group
            .as_ref()
            .map_or(self.lock_target, |group| group.mech_lock)
    }
}

/// What a skill's update hands on to the rest of its owner's update.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a separate fact the motion update reads"
)]
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::fight) struct SkillUpdate {
    /// A backswing ended before this update.
    pub(in crate::fight) backswing_just_finished: bool,
    /// A prepare ended on this update.
    pub(in crate::fight) prepare_finished: bool,
    /// The blow due on this update was rejected at its attack point.
    pub(in crate::fight) attack_point_rejected: bool,
    /// The main skill released its blow in its own update
    /// ([`Simulation::perform_main_blow`]).
    pub(in crate::fight) blow_released: bool,
}

impl Simulation {
    /// Holds a finished skill in cooling without a lock for its cooling
    /// duration while keeping its weapon aimed at the previous target, then
    /// clears the weapon and returns to idle. Returns whether cooling held.
    /// Only `finish_attack` starts cooling.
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
        // While cooling counts down, weapons retain their previous attack
        // target; a skill that targeted a shield keeps no actor target until
        // it searches again.
        let candidate = held.filter(|_| step < started.saturating_add(cooling_steps));
        let skill = self.skill_mut(skill_ref);
        // Cooling holds no lock; it hands the owner nothing while it has
        // none to drop, so a grouped unit keeps what a sibling took.
        if skill.lock_target.is_some() {
            skill.write_lock(None);
        }
        skill.set_cooling(Some((started, candidate)));
        // Enter idle on the final cooling tick so later skills in this tick
        // observe the idle state even though it updates next tick.
        if step == started.saturating_add(cooling_steps) {
            skill.set_cooling(None);
        }
        skill.search_target_time = 0;
        // A standalone weapon's skill leaves the motion to the batch, which
        // may hold a lock through another weapon.
        if self.skill(skill_ref).standalone() {
            return true;
        }
        self.cool_motion(skill_ref);
        true
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the search timer's update, to be split with the attack state"
    )]
    pub(in crate::fight) fn update_fight_skill_target_search(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<()> {
        if self.is_side_arm(skill_ref) {
            return self.update_side_arm_idle_search(skill_ref, target_search_order);
        }
        // Unit-level periodic search is disabled for standard non-supergiant
        // units, so live periodic selection belongs to the main skill. Prepare
        // and Attack retain this counter; Attack only enters the selector when
        // its private attack target is no longer alive.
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
        // Target validity checks team affiliation too: a converted target on
        // the attacker's own side triggers a fresh search.
        let target_alive =
            target.is_some_and(|target| target.alive && target.targetable && target.team != team);
        if !target_alive
            && skill
                .backswing_finish_step()
                .is_some_and(|finish_step| finish_step >= step)
        {
            // The after-wait disables target checks until its own controller
            // finishes, even when the attack interval has already elapsed.
            return Ok(());
        }
        // Self-splash skills do not re-check targets during wind-up
        // ([`Self::self_splash_winding_up`]), nor does a multi-projectile
        // burst while releasing subsequent shots.
        let skill = self.skill(skill_ref);
        if (matches!(skill.phase(), FightSkillPhase::Prepare { .. })
            || skill.phase() == FightSkillPhase::Attack)
            && (!quick_switch_target
                || target_alive
                || !skill.performer.pending().is_empty()
                || self.self_splash_winding_up(skill_ref, step))
        {
            return Ok(());
        }
        // Idle search eligibility checks the lock rather than the weapon's
        // attack target: a dead lock triggers a fresh search immediately even
        // while an obstructing construction still stands.
        let lock_alive = skill
            .lock_target
            .and_then(|lock| self.fight_actor(lock))
            .is_some_and(|lock| lock.alive && lock.team != team);
        // A skill left idle by its last search fires at nothing by design,
        // so only its lock's life and the search timer are checked, not the
        // previous attack target's life.
        let idle_state = matches!(skill.state, SkillState::Idle { .. });
        if (idle_state || target_alive || skill.idle) && lock_alive && skill.search_target_time > 0
        {
            self.skill_mut(skill_ref).refresh_search_target_time();
            return Ok(());
        }

        self.skill_mut(skill_ref).searched_this_tick = true;

        // With no enemy units left, target selection still includes the
        // defeated side's towers, so a unit updating after the last enemy dies
        // can lock a tower on the deciding tick.
        let located = |error: Error| {
            error.context(format!("logic step {step} actor {}", skill_ref.owner.id()))
        };
        let grouped_core = skill_ref.owner.unit_id().is_some()
            && self.skill(skill_ref).is_grouped()
            && self
                .skill(skill_ref)
                .siblings()
                .iter()
                .any(|slot| slot.lock_target.is_some());
        let side_arm_lock = self.side_arm_lock_for_main(skill_ref);
        let mut selected_candidate = if side_arm_lock.is_some() {
            side_arm_lock
        } else if grouped_core {
            // A grouped core's search is `PerformGroupedSkillSearch` as its
            // siblings' is: around what they hold, and among it when
            // nothing else answers in reach.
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
        // SearchLockTarget clears the attack target on its IsIdle branch,
        // independently of whether ChangeLockTarget changes the lock.
        if idle {
            skill.attack_target_left = None;
        }
        if let Some(FightActorRef::Building(building_id)) = selected_candidate {
            let skill = self.skill_mut(skill_ref);
            // A building lock immediately checks for obstructing constructions
            // in the line of fire.
            skill.write_lock(Some(FightActorRef::Building(building_id)));
            skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
            skill.set_phase(FightSkillPhase::Idle);
            if !idle {
                self.search_attack_target(skill_ref);
            }
            self.hand_motion_after_lock_search(skill_ref);
            return Ok(());
        }
        let selected = selected_candidate;
        let skill = self.skill_mut(skill_ref);
        skill.write_lock(selected);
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

    /// Runs one unit's tick update: skill, then motion, then buffs while the
    /// fight is active. The caller steps the body's RVO position
    /// ([`Self::step_actor_rvo_position`]) between motion and buffs, so this
    /// returns whether buffs should still run ([`Self::step_actor_buffs`]).
    ///
    /// Skills enter attack once their target is in range/arc; motion attacks
    /// an in-range target or walks toward an out-of-range one; buffs update
    /// afterward regardless.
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
            // Team updates run only for living units. A unit killed earlier in
            // this tick retains its buffs and skill until end-of-tick death
            // resolution so same-tick projectiles land with their stats intact.
            let died_this_tick = actor.target_query_alive;
            if !died_this_tick {
                actor.exit_fight_on_death();
            }
            self.sync_beam(actor_id);
            return Ok(false);
        }
        // Run unit-level target search before updating individual skills.
        self.update_mech_search(actor_id, target_search_order)?;
        self.step_actor_skill_and_motion(actor_id, step, target_search_order, events)?;
        self.sync_beam(actor_id);
        // Once the fight is over, return before buff updates so no buffs
        // advance, step, or expire.
        Ok(self.ending.stop_step.is_none())
    }

    /// Runs unit buff updates last in the unit tick, after motion updates the
    /// body's position so a buff-step kill happens at the new position.
    pub(in crate::fight) fn step_actor_buffs(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.update_buffs(actor_id, events)?;
        self.invoke_delayed_buffs(actor_id, events)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "SkillManager's ordered skills followed by MotionController form one unit update"
    )]
    fn step_actor_skill_and_motion(
        &mut self,
        actor_id: u64,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.actors[&actor_id].skills_active {
            // Inactive skill managers return immediately while motion still
            // updates; skill interval clocks pause for this tick.
            self.actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .skills
                .pause_attack_intervals();
            self.update_transition(actor_id)?;
            return Ok(());
        }
        // Update the unit's skills in ascending ID order, then update motion.
        let (extras_before, extras_after) = self.extra_skills_around_main(actor_id);
        self.step_extra_skills(actor_id, &extras_before, step, target_search_order, events)?;
        let performed_before = self.actors[&actor_id].skills.main.perform_count;
        let core_lock = self.actors[&actor_id].skills.main.lock_target;
        let motion_before = self.actors[&actor_id].motion.state;
        let motion = &self.actors[&actor_id].motion;
        let target_before = (
            motion.next_target_x_q32,
            motion.next_target_z_q32,
            motion.next_speed_q32,
            motion.next_max_speed_q32,
        );
        let core_attack_state_before = matches!(
            self.actors[&actor_id].skills.main.state,
            SkillState::Attack(_)
        );
        let core_was_attacking =
            self.actors[&actor_id].skills.main.phase() == FightSkillPhase::Attack;
        let body_rotation_q32 = self.actors[&actor_id].body_rotation_q32;
        self.skill_mut(SkillRef::main(FightActorRef::Unit(actor_id)))
            .lock_written = false;
        self.count_side_arm_fire_delay(FightActorRef::Unit(actor_id));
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
        // Every independent gun starts and fires in its own skill update even
        // when another gun holds motion on a different target.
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
        // Notify slot-cycle FSM listeners before subsequent skills update.
        self.notify_slot_cycle_completed(
            SkillRef::main(FightActorRef::Unit(actor_id)),
            performed_before,
            events,
        )?;
        // Increment the search clock after the attack check and blow, before
        // the next skill or motion updates.
        let core = &mut self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable")
            .skills
            .main;
        if core_attack_state_before && matches!(core.state, SkillState::Attack(_)) {
            core.refresh_search_target_time();
        }
        let fusillade = self.actors[&actor_id].skills.main.fusillade();
        // Active fusillade siblings update before motion so their kills affect
        // this tick's motion update; a core first entered by motion below
        // still forwards its entry to siblings along that path.
        let group_updated_before_motion =
            self.actors[&actor_id].skills.main.is_grouped() && (!fusillade || core_was_attacking);
        if group_updated_before_motion {
            // The core's `ChangeLockTarget` reaches the owner first; its
            // siblings update after it and may overwrite it.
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
        self.step_extra_skills(actor_id, &extras_after, step, target_search_order, events)?;
        // A unit whose own blow took its life updates no further.
        if !self.actors[&actor_id].alive() {
            return Ok(());
        }
        // Rotate weapons after updating the skill state and before motion
        // turns the body, so checks in this tick saw the prior weapon bearing
        // and parent arc.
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

    /// Updates unit motion after skills: runs an active transition, or drives
    /// motion from the main skill, an active extra skill, a standalone weapon
    /// batch, or a movement command path.
    fn step_motion(
        &mut self,
        actor_id: u64,
        step: u64,
        events: &mut Vec<Event>,
        update: Option<SkillUpdate>,
        motion_before: MotionState,
        target_before: (i64, i64, i64, i64),
    ) -> Result<()> {
        let was_moving = motion_before == MotionState::Moving;
        if let SkillSlot::Extra(_) = self.actors[&actor_id].motion.attacker
            // A permanent preemptive takeover that locked itself to stop motion
            // for a transition (`ChangeToStopState`) keeps that stop even if
            // another extra skill searches and claims `motion.attacker` in the
            // same tick.
            && self.actors[&actor_id]
                .skills
                .permanent_preemptive_extra()
                .is_none_or(|p| {
                    self.actors[&actor_id].skills.extras[p].skill.state != SkillState::Locked
                })
        {
            // The main skill letting its target go idles the motion in its
            // own update here, where the build's motion asks its attacker as
            // it updates: an extra skill that took the motion since finds it
            // in the state the skills found it.
            let motion = &mut self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .motion;
            motion.state = motion_before;
            // Preserve the original target request and FSM state when an extra
            // skill takes over before motion runs.
            (
                motion.next_target_x_q32,
                motion.next_target_z_q32,
                motion.next_speed_q32,
                motion.next_max_speed_q32,
            ) = target_before;
        }
        // Preemptive-skill transitions resolve at the end of skill updates,
        // before motion updates.
        self.fsm_preemptive_check(actor_id, events)?;
        if let Flow::Done = self.update_transition(actor_id)? {
            // A running transition handles the entire motion update.
        } else if let Some(update) = update {
            self.update_motion(actor_id, step, events, update)?;
        } else if let SkillSlot::Extra(_) = self.actors[&actor_id].motion.attacker {
            // Motion follows an extra skill that claimed it regardless of the
            // main skill's outcome.
            self.update_motion(actor_id, step, events, SkillUpdate::default())?;
        } else if self.actors[&actor_id].skills.main.state == SkillState::Locked {
            // Motion queries the locked main skill (which dropped its lock),
            // leaving the unit idle while the preemptive extra skill prepares.
            self.update_motion(actor_id, step, events, SkillUpdate::default())?;
        } else if self.actors[&actor_id].skills.main.standalone()
            && (self.ending.stop_step.is_none()
                || self.actors[&actor_id].skills.main.mech_searches())
        {
            // Motion queries the weapon batch (cooling on the first weapon
            // does not block another weapon's lock), or the unit's own search
            // lock when self-searching is enabled.
            self.update_motion(actor_id, step, events, SkillUpdate::default())?;
        } else if self.actors[&actor_id].command.is_some()
            && self.actors[&actor_id].motion.state == MotionState::Attacking
        {
            // A command keeps the motion active even when the skill's
            // update ended by entering idle. That entry may already have
            // searched again; the motion still checks the new target and
            // leaves through the move ability's transition when necessary.
            self.update_motion(actor_id, step, events, SkillUpdate::default())?;
        } else if was_moving && self.actors[&actor_id].command.is_some() {
            // Motion runs regardless of skill state: a command advances along
            // its path during cooling, reload, or after fight end unless the
            // cooling target enters range. A newly entered move state waits
            // until next tick to advance; a burst still naming a dead target
            // keeps rotating toward that retained lock while moving.
            if let Flow::Next = self.move_into_cooled_target(actor_id)? {
                self.follow_command(actor_id)?;
            }
        }
        Ok(())
    }

    /// Runs one skill's tick update for its owner: magazine reloading,
    /// cooling/prepare/attack target checks, grouped slots, burst completion,
    /// idle target search, state transitions, and due blows. Returns `None`
    /// when a phase finishes the skill's update early.
    pub(in crate::fight) fn update_skill(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<Option<SkillUpdate>> {
        // Clear cached wall-obstruction state before updating the skill FSM.
        self.skill_mut(skill_ref).nearest_wall = None;
        self.skill_mut(skill_ref).attack_time_step = i64::try_from(step).unwrap_or(i64::MAX);
        // `SkillLockState` does not update.
        if self.skill(skill_ref).state == SkillState::Locked {
            return Ok(None);
        }
        let backswing_just_finished = self
            .skill(skill_ref)
            .backswing_finish_step()
            .is_some_and(|finish_step| finish_step < step);
        let burst_releasing = !self.skill(skill_ref).performer.pending().is_empty();
        self.skill_mut(skill_ref).burst_releasing = burst_releasing;
        // A sweep that struck its last stretch on the update before is over.
        if let Performer::Sweep(sweep) = &self.skill(skill_ref).performer
            && sweep.over()
        {
            self.skill_mut(skill_ref).performer = Performer::Normal;
        }
        if let Flow::Done = self.exit_fight_when_over(skill_ref)? {
            return Ok(None);
        }
        if let Flow::Done = self.update_reload(skill_ref, step) {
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
        // A disabled skill performs no idle search or attack start and keeps
        // its existing target fields.
        if self.skill(skill_ref).disabled
            && matches!(self.skill(skill_ref).state, SkillState::Idle { .. })
        {
            self.try_side_arm_reset_fire_mark(skill_ref);
            return Ok(None);
        }
        if let Flow::Done = self.projectile_burst_lost_target(skill_ref, step, events)? {
            // A burst at a block that fell in the way of a live lock leaves
            // the motion's update to it, which holds the block and turns past
            // it to the lock.
            let lock_lives = self
                .skill(skill_ref)
                .lock_target
                .is_some_and(|lock| self.fight_actor_is_alive(lock));
            return Ok(lock_lives.then(SkillUpdate::default));
        }
        // Idle search resolves a lock before checking walls, so a wall along
        // the line to a dead lock cannot suppress searching for a live target.
        self.update_fight_skill_target_search(skill_ref, step, target_search_order)?;
        // It then reaches `SearchAttackTarget` on every idle update with a
        // lock. A side arm first resets its
        // fire mark against the previous attack target; its idle search path
        // refreshes the attack target only after that reset.
        if self.skill(skill_ref).phase() == FightSkillPhase::Idle
            && !self.skill(skill_ref).idle
            && !self.is_side_arm(skill_ref)
        {
            self.search_attack_target(skill_ref);
        }
        self.try_perform_main(skill_ref, step);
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

    /// Handles magazine reloading: an empty magazine enters reloading on the
    /// next tick regardless of state, retains the lock for its reload
    /// duration, then refills and returns to idle with a reset search timer.
    /// Consumes the entire skill update while active; no-op without a magazine.
    fn update_reload(&mut self, skill_ref: SkillRef, step: u64) -> Flow {
        let Some(magazine) = self
            .skill_attack_rules(skill_ref)
            .expect("skill owner identity is stable")
            .magazine
        else {
            return Flow::Next;
        };
        let skill = self.skill_mut(skill_ref);
        match skill.state {
            SkillState::Reloading { finish_step } => {
                if step >= finish_step {
                    // Returning to idle preserves the pre-reload lock rather
                    // than forcing a fresh weapon-bearing search.
                    skill.rounds = Some(magazine.capacity);
                    skill.enter(SkillState::Idle { ready_step: None });
                    skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
                }
                Flow::Done
            }
            _ if skill.rounds == Some(0) => {
                skill.enter(SkillState::Reloading {
                    finish_step: step
                        .saturating_add(native_time_units_to_steps(magazine.reload_time_units())),
                });
                Flow::Done
            }
            _ => Flow::Next,
        }
    }

    /// Starts or continues an attack for a skill whose target is in reach: an
    /// idle skill enters prepare or attack, and an attacking skill schedules
    /// the next blow once its interval has elapsed.
    ///
    /// `entered_attack` indicates entering attack on this tick (newly entered
    /// states do not fire until the following tick).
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
        // Check turn-taking eligibility before starting or firing a blow.
        let in_turn = self.can_fire_by_take_turns(skill_ref);
        let side_arm = self.is_side_arm(skill_ref);
        let skill = self.skill_mut(skill_ref);
        let mut entered_skill_phase = false;
        // Enter attack or prepare on the tick the target enters the attack
        // area; the newly entered state starts its first blow on the next
        // tick. A bodyless unit still turning enters the state immediately and
        // waits only for facing before releasing the blow.
        if in_turn
            && in_attack_angle
            && skill.pending().is_none()
            && skill.backswing_finish_step().is_none()
            && skill.phase() == FightSkillPhase::Idle
        {
            let from_idle_state = matches!(skill.state, SkillState::Idle { ready_step: None });
            let from = step;
            skill.set_phase(if prepare_steps == 0 {
                FightSkillPhase::Attack
            } else {
                FightSkillPhase::Prepare {
                    finish_step: from.saturating_add(prepare_steps),
                }
            });
            // Transitioning from idle to attack waits one tick before firing
            // even if motion is already attacking; leaving cooling does not.
            entered_skill_phase = prepare_steps > 0 || entered_attack || from_idle_state;
        }
        // A skill already in attack state begins its next blow as soon as its
        // interval elapses and the target is within attack angle, regardless
        // of motion state.
        let blow_due = in_turn
            && skill.pending().is_none()
            && skill.backswing_finish_step().is_none()
            // `TryPerformAttack` requires the attack controller to be idle,
            // including while a burst or sweep still has work to perform.
            && skill.performer.done()
            // It runs before the controller update: a burst ending this
            // tick cannot start the next blow until the next skill update.
            && !skill.burst_releasing
            && skill.phase() == FightSkillPhase::Attack
            && !entered_skill_phase
            && skill.started_from_idle != Some(step)
            // A state is not updated on the tick it is entered: the
            // first blow waits for the tick after the prepare ends.
            && !prepare_finished
            && step >= skill.next_attack_step;
        // A side arm whose turn has come with its target out of its angle
        // gives the turn back.
        if blow_due && !in_attack_angle && side_arm {
            self.force_side_arm_end_fire_turn(skill_ref);
        }
        if blow_due && in_attack_angle {
            // Draw the next interval before fitting the blow into it.
            let interval = self
                .draw_attack_interval(skill_ref)
                .expect("every skill owner's team owns one attack random stream");
            let timing = fitted_attack_timing(attack_point_steps, backswing_steps, interval);
            // Apply listener corrections before this blow reads its stats.
            if let (SkillSlot::Main, Some(actor_id)) = (skill_ref.slot, skill_ref.owner.unit_id()) {
                self.fsm_notify(actor_id, mechcore_document::FsmEvent::MainAttackStarted)?;
            }
            self.skill_mut(skill_ref)
                .schedule_blow(step, interval, timing, target);
            self.set_fire_turns_mark(skill_ref);
        }
        Ok(())
    }

    /// The checks the skill's state runs at the start of its update:
    /// `SkillCoolingState` holding, `SkillPrepareState` and `SkillAttackState`
    /// asking `CheckAttackable`.
    fn update_skill_checks(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
    ) -> Result<Flow> {
        // While cooling, a side arm first checks whether it keeps its turn.
        if matches!(self.skill(skill_ref).state, SkillState::Cooling { .. }) {
            self.try_side_arm_reset_fire_mark(skill_ref);
        }
        if self.hold_through_cooling(skill_ref, step) {
            return Ok(Flow::Done);
        }
        // Prepare checks attackability every tick (re-evaluating blocking
        // walls along the way) and drops back to idle with cleared targets on
        // failure.
        if matches!(
            self.skill(skill_ref).phase(),
            FightSkillPhase::Prepare { .. }
        ) && !self.check_attackable(skill_ref, target_search_order)?
        {
            self.force_side_arm_end_fire_turn(skill_ref);
            self.enter_idle_clearing_targets(skill_ref, target_search_order)?;
            return Ok(Flow::Done);
        }
        // While attacking, a side arm re-checks its lock before other checks.
        if matches!(self.skill(skill_ref).state, SkillState::Attack(_))
            && self.is_side_arm(skill_ref)
            && self.need_refresh_side_arm_target(skill_ref)
        {
            self.search_skill_lock_target(skill_ref, target_search_order)?;
        }
        // Check attackability between blows; failure finishes the attack.
        if self.between_blows(skill_ref, None, step) {
            if !self.attack_state_check_attackable(skill_ref, None, target_search_order)? {
                self.finish_attack(skill_ref, step, target_search_order)?;
                return Ok(Flow::Done);
            }
            // The blow being wound up is performed on the skill's attack
            // target, which the check may just have changed.
            let skill = self.skill_mut(skill_ref);
            if !skill.is_grouped()
                && let Some(target) = skill.attack_target()
                && let Some(pending) = skill.pending_mut()
            {
                pending.target = target;
            }
        }
        Ok(Flow::Next)
    }

    /// Updates a unit's skills once the fight is decided: state machines pause,
    /// skills holding a lock exit the fight (stopping bursts and clearing
    /// locks), and skills without a lock (such as cooling skills) stay as they
    /// are.
    fn exit_fight_when_over(&mut self, skill_ref: SkillRef) -> Result<Flow> {
        if self.ending.stop_step.is_none() {
            return Ok(Flow::Next);
        }
        // A hold-fire unit still updates its main skill after fight end so it
        // can continue searching and walking toward remaining structures.
        if let (FightActorRef::Unit(actor_id), SkillSlot::Main) = (skill_ref.owner, skill_ref.slot)
            && self.actors[&actor_id]
                .underground
                .as_ref()
                .is_some_and(|underground| underground.below)
        {
            return Ok(Flow::Next);
        }
        if self.skill(skill_ref).lock_target.is_some() {
            let clear_velocity = self.ending.terminal_drain_pending;
            let skill = self.skill_mut(skill_ref);
            skill.death_effect_enabled = false;
            skill.target_shield = None;
            skill.drop_lock();
            // ExitFight forces idle after stopping the attack controller;
            // a pending backswing cannot hold a later resumed fight.
            skill.enter(SkillState::Idle { ready_step: None });
            skill.performer.stop();
            skill.kill_count = 0;
            // `ExitFight` calls `ResetInFightAttackData`, including the
            // total count that chooses a resumed sweep's direction.
            skill.total_attack_count = 0;
            if let (FightActorRef::Unit(actor_id), SkillSlot::Main) =
                (skill_ref.owner, skill_ref.slot)
            {
                self.fsm_notify(actor_id, mechcore_document::FsmEvent::MainSkillReset)?;
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                // Fight exit clears each extra skill's kill counter too.
                actor.stats.clear_kills(&actor.rules)?;
            }
            if let Some(actor) = self.moving_mut(skill_ref) {
                if clear_velocity {
                    actor.motion.current_velocity_x_q32 = 0;
                    actor.motion.current_velocity_z_q32 = 0;
                }
                // The skill letting its target go leaves a command active.
                let entered_idle = actor.motion.state != MotionState::Idle;
                actor.lose_target_motion(entered_idle);
            }
        }
        Ok(Flow::Done)
    }

    /// Checks whether an attacking skill's target is still attackable before
    /// the next blow (skipped during backswing). A dead lock triggers a
    /// re-search: quick-switching skills adopt the new target in place, while
    /// others end the attack. Because skills update before motion and deaths
    /// do not clear locks immediately, a skill observes its own kill on the
    /// following tick.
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
        // Active sweeps and in-progress bursts continue on their current
        // target ([`Self::projectile_burst_lost_target`]). Support skills check
        // only that their lock is alive, not the cached attack target.
        let dead_target = skill.kind != SkillKind::Support
            && !quick_switch_target
            && skill.phase() == FightSkillPhase::Attack
            && skill.backswing_finish_step().is_none()
            && !skill.performer.sweeping()
            && skill.performer.pending().is_empty()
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
    /// The newly entered state does not fire until the next tick.
    fn try_perform_main(&mut self, skill_ref: SkillRef, step: u64) {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return;
        };
        if skill_ref.slot != SkillSlot::Main {
            return;
        }
        let actor = &self.actors[&actor_id];
        let skill = &actor.skills.main;
        if skill.standalone()
            || skill.mech_searches()
            || skill.is_grouped()
            || actor.travelling
            // A unit moving below starts nothing until it has surfaced.
            || actor
                .underground
                .as_ref()
                .is_some_and(|underground| underground.state == super::underground::AbilityState::Moving)
            || skill.idle
            || skill.phase() != FightSkillPhase::Idle
            || !matches!(skill.state, SkillState::Idle { ready_step: None })
            || skill.pending().is_some()
            || skill.backswing_finish_step().is_some()
        {
            return;
        }
        let Some(target) = skill.attack_target() else {
            return;
        };
        if !self.can_fire_by_take_turns(skill_ref)
            || !self.target_in_attack_area(skill_ref, target)
            || !self.may_start_attack(skill_ref)
        {
            return;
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
    }

    /// Whether a side still has an enemy target during this tick's updates:
    /// alive, rebirthing, or killed earlier this tick (removed only at
    /// end-of-tick death resolution), so remaining weapons can still fire on
    /// the same tick.
    pub(in crate::fight) fn enemy_left(&self, team: u32) -> bool {
        self.actors.values().any(|actor| {
            actor.placement.team != team
                && (actor.alive() || actor.rebirthing || actor.target_query_alive)
        })
    }

    /// A burst whose target died while it was still firing: with no enemy
    /// left it stops, and otherwise the rest of it is fired where it was aimed
    /// while the unit stands.
    fn projectile_burst_lost_target(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        events: &mut Vec<Event>,
    ) -> Result<Flow> {
        let skill = self.skill(skill_ref);
        let active_projectile_burst_lost_target = !skill.performer.pending().is_empty()
            && skill
                .attack_target()
                .is_some_and(|target| !self.fight_actor_is_alive(target));
        if active_projectile_burst_lost_target {
            // The skill still names its dead target. Without a command, motion
            // stops idle on a dead lock; under a command (`attack_under_command`),
            // motion stays attacking until the burst finishes and clears the
            // target. If an obstructing block falls while the underlying lock
            // remains alive, motion stays attacking toward that live lock.
            let lock_lives = self
                .skill(skill_ref)
                .lock_target
                .is_some_and(|lock| self.fight_actor_is_alive(lock));
            // Idle publishes its hold position once on entry rather than every
            // tick of a continuing burst, so RVO nudges return to the stop
            // point.
            if let Some(actor) = self.moving_mut(skill_ref)
                && actor.command.is_none()
                && !lock_lives
                && !actor.skills.main.standalone()
            {
                let entered_idle = actor.motion.state != MotionState::Idle;
                actor.lose_target_motion(entered_idle);
            }
            // The multi performer ignores its invalid target after the
            // first release. The core's next non-fighting update stops it,
            // rather than the current enemy count ending its phase early.
            self.perform_projectile_burst(skill_ref, 0, step, events)?;
            self.finish_attacking(skill_ref);
            return Ok(Flow::Done);
        }
        Ok(Flow::Next)
    }

    /// Moves the skill's state on where its time is up: a backswing that has
    /// ended, a prepare that has ended. Answers whether the prepare ended.
    fn advance_skill_state(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        backswing_just_finished: bool,
    ) -> bool {
        let skill = self.skill_mut(skill_ref);
        if backswing_just_finished {
            skill.set_backswing_finish_step(None);
            // The attack state outlives the backswing: `SkillAttackController`
            // has no phase running until the next blow's wait begins, and the
            // checker is asked in that gap. An idle skill stays idle instead;
            // ending its controller's backswing does not enter an attack state.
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

    /// The blow being wound up follows what the skill fires at, and a bodyless
    /// one whose target left its attack area is dropped.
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
            // The build's SkillPrepareState and SkillAttackState both run
            // CheckAttackable before advancing their current attack phase.
            // A failed check enters SkillIdleState in the same update.
            let skill = self.skill_mut(skill_ref);
            skill.drop_lock();
            skill.set_pending(None);
            skill.set_phase(FightSkillPhase::Idle);
            if let Some(actor) = self.moving_mut(skill_ref) {
                actor.lose_target_motion(true);
            }
            return Flow::Done;
        }
        Flow::Next
    }

    /// Performs what is due this update: the blow wound up, the shots of a
    /// burst, a grouped skill's core and its slots. Answers whether the blow
    /// was rejected at its attack point.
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
        if released_this_step && self.motion_state(skill_ref.owner) != MotionState::Attacking {
            return Ok((Flow::Done, attack_point_rejected));
        }
        self.perform_projectile_burst(skill_ref, 0, step, events)?;
        if self.skill(skill_ref).performer.sweeping()
            && let Some(actor_id) = skill_ref.owner.unit_id()
        {
            self.update_sweep(actor_id, events)?;
        }
        self.finish_attacking(skill_ref);
        if self.skill(skill_ref).is_grouped() {
            let actor_id = skill_ref
                .owner
                .unit_id()
                .expect("only a unit's skill is grouped");
            self.perform_group_blows(actor_id, step, entered_attack, events)?;
        }
        Ok((Flow::Next, attack_point_rejected))
    }

    /// Whether a blow wound up by an owner without a body has lost what it
    /// was wound up for: at the attack point `SkillAttackState` checks the
    /// attack area again, measured from the root, where an owner whose weapons
    /// turn on their own goes on.
    pub(in crate::fight) fn bodyless_attackable_invalid(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        let Some(attacker) = self.skill_attacker(skill_ref) else {
            return false;
        };
        // Uninterruptible-windup skills skip target checks throughout their
        // blow even if their initial lock dies during wind-up.
        !attacker.has_body
            && attacker.attack.impact.windup_interrupt
                != mechcore_document::skills::WindupInterrupt::Uninterruptible
            && !self.target_in_attack_area(skill_ref, target)
    }

    /// Schedules the next attack and remembers the interval it used.
    pub(in crate::fight) fn sample_attack_interval(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
    ) -> Result<u64> {
        let sampled = self.draw_attack_interval(skill_ref)?;
        let skill = self.skill_mut(skill_ref);
        skill.current_attack_interval = sampled;
        skill.attack_time_anchor = i64::try_from(step).unwrap_or(i64::MAX);
        Ok(step.saturating_add(sampled))
    }
}
