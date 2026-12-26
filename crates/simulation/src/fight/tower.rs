//! Tower strengthening and tower-loss team buff mechanics.
//!
//! The catalog's `tower` table, read as [`TowersConfig`], holds the map's
//! towers along with strengthen and loss-buff rows. A tower's strengthen level
//! increases its life and selects the duration row of the buff applied when it
//! falls.
//!
//! When a tower falls, its buff is applied to every live eligible actor on its
//! side (deployed units, eligible constructions, then spawned units in join
//! order). A buff already running in the same `buff_divide` group is refreshed
//! (extending duration in additive mode or restarting otherwise) rather than
//! duplicated. Buff updates run last on each unit and construction tick,
//! expiring once elapsed ticks reach duration.
//!
//! Events emitted: `buff_applied` after `building_destroyed`, `buff_removed`
//! on expiration, and `cleared` right after `unit_died` or right before
//! `building_destroyed`.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, Index, Overlays},
    rules::{BuffSpec, TowerLevel, TowersConfig, UnitDomain},
};

use super::{
    FightActorRef, LOGIC_TICK_TIME_UNITS, Simulation, TIME_UNITS_PER_SECOND, event, math::q32_div,
};
use crate::modifier::{DeadSummon, StackCondition};
use mechcore_mcfr::{BuffRemovedReason, Event, EventPayload, ObjectKind, ObjectRef};

/// What tags a tower's loss writes, so that its end takes it away.
pub(in crate::fight) const SOURCE: &str = "BuffSystem";

/// An active buff on an actor, tracking elapsed ticks against duration ticks.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the buff row's flags are independent fields"
)]
pub(in crate::fight) struct RunningBuff {
    /// The `buffDatas` row it was added with, which a later one it merges
    /// into does not change, or the technology that is its own data.
    buff_id: u32,
    /// Whether `buff_id` names a technology used as buff data rather than a
    /// `buffDatas` row.
    technology: bool,
    divide: i32,
    additive: bool,
    elapsed: u32,
    duration: u32,
    /// Elapsed ticks in the current periodic step cycle; resets to zero and
    /// fires periodic controllers on reaching `step_ticks`.
    step: u32,
    step_ticks: u32,
    /// Owning team of the buff (preserved across refreshes), credited for
    /// sourceless buffs and periodic life-change damage.
    team: u32,
    /// What tags the entries it writes.
    source: &'static str,
    /// What it writes among the buffs': its row's entries, or one stack's
    /// when it stacks. Its end takes away these and leaves every other
    /// buff's, whatever module wrote them.
    entries: Vec<Entry>,
    /// Entries left unwritten at application because the target ignored their
    /// effect type; applied on a subsequent refresh once no longer ignored.
    held: Vec<Entry>,
    /// Actor that originally applied the buff (preserved across refreshes
    /// unless the buff triggers death summons).
    source_actor: Option<ObjectRef>,
    /// Causal source fixed when the life-change controller is initialized.
    cause: Option<ObjectRef>,
    /// Disables the unit's switchable technologies while this buff runs.
    disables_technology: bool,
    /// Grants invincibility while this buff runs.
    invincible: bool,
    /// Disables life recovery while this buff runs.
    disables_recover: bool,
    /// Periodic life-change rate in Q32.32 (nonzero enables periodic life
    /// damage/healing).
    life_change_rate: i64,
    /// Maximum-life change rate applied to the unit's own life rate on entry.
    max_life_rate: i64,
    /// Stacking-buff controller state, when the buff accumulates stacks.
    stack: Option<StackStep>,
    /// Death-summon controller state, when the buff summons units on death.
    summons: Option<DeadSummon>,
    /// `IsClearSelfBuffWhenDisableTech`: a buff its own unit added is
    /// cleared as that unit's technologies are disabled.
    clears_when_technologies_disabled: bool,
}

impl RunningBuff {
    /// The buff as a unit's state records it.
    pub(in crate::fight) fn state(&self) -> mechcore_mcfr::BuffState {
        let ticks = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
        mechcore_mcfr::BuffState {
            data: mechcore_mcfr::BuffDataRef {
                kind: if self.technology {
                    mechcore_mcfr::BuffDataKind::Technology
                } else {
                    mechcore_mcfr::BuffDataKind::Buff
                },
                id: self.buff_id,
            },
            source: self.source_actor,
            source_team: self.team,
            elapsed: ticks(self.elapsed),
            duration: ticks(self.duration),
            step: ticks(self.step),
            stacks: ticks(self.stack.map_or(0, |stack| stack.count)),
        }
    }

    /// Death-summon configuration and source actor for this buff.
    pub(in crate::fight) const fn dead_summon(&self) -> Option<(DeadSummon, Option<ObjectRef>)> {
        match self.summons {
            Some(summon) => Some((summon, self.source_actor)),
            None => None,
        }
    }

    /// The stacks it has written among the buffs': one for a buff that does
    /// not stack, and none before a stacking one's first step.
    fn stacks(&self) -> u32 {
        self.stack.map_or(1, |stack| stack.written)
    }

    /// Effective maximum-life rate currently applied to the unit's own life
    /// rate (initial rate on entry, then `rate * stack` on each step, or zero
    /// at stack 0).
    fn life_entry(&self) -> Option<Entry> {
        self.life_entry_at(
            self.stack
                .map_or(1, |stack| if stack.life_held { 0 } else { stack.life }),
        )
    }

    /// Its life rate times `stacks`, none at none.
    fn life_entry_at(&self, stacks: u32) -> Option<Entry> {
        (self.max_life_rate != 0 && stacks > 0).then(|| Entry {
            index: Index::MaxLife,
            source: self.source.into(),
            correction: rate(self.max_life_rate.saturating_mul(i64::from(stacks))),
        })
    }

    /// Whether `ClearSelfResourceBuffByDisableTech` clears it from `unit`:
    /// `unit` added it, and its row says so.
    fn cleared_from(&self, unit: ObjectRef) -> bool {
        self.clears_when_technologies_disabled && self.source_actor == Some(unit)
    }

    /// What it wrote taken out of `overlays`: each of its entries among the
    /// buffs' once a stack, and its life rate.
    fn withdraw_from(&self, overlays: &mut Overlays) {
        for _ in 0..self.stacks() {
            for entry in &self.entries {
                overlays.channel(Channel::Buff).remove(*entry);
            }
        }
        if let Some(entry) = self.life_entry() {
            overlays.channel(Channel::Unit).remove(entry);
        }
    }
}

/// Runtime state for a stacking buff: current stack count, applied stat stack
/// (zeroed while disabled without clearing `stack`), applied max-life stack
/// (starts at 1 on entry), and whether a technology disable currently withholds
/// the max-life rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StackStep {
    rule: StackRule,
    count: u32,
    written: u32,
    life: u32,
    life_held: bool,
}

/// How a buff row stacks: what a step's stack counts, and
/// `maxAdditiveStack`, none for no bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct StackRule {
    pub(in crate::fight) max: u32,
    pub(in crate::fight) condition: StackCondition,
    /// Whether damage by the unit's projectile resets its stack.
    pub(in crate::fight) resets_on_projectile_hit: bool,
}

/// Guaranteed buff probability threshold: chances above 999 skip RNG draws.
pub(in crate::fight) const CERTAIN: i32 = 1_000;

/// Runtime buff application descriptor wrapping a shared [`BuffSpec`] with
/// resolved tick timing, overlay entries, probability, stacking, and exclusions.
#[derive(Debug, Clone)]
pub(in crate::fight) struct BuffRow {
    pub(in crate::fight) spec: BuffSpec,
    /// Whether `spec.id` names a technology that acts as its own buff row.
    pub(in crate::fight) technology: bool,
    pub(in crate::fight) ticks: u32,
    /// Periodic step interval in ticks.
    pub(in crate::fight) step_ticks: u32,
    pub(in crate::fight) source: &'static str,
    pub(in crate::fight) entries: Vec<Entry>,
    /// Application probability in thousandths ([`CERTAIN`] or more is never drawn).
    pub(in crate::fight) probability: i32,
    /// Optional stacking rule for additive-effect buffs.
    pub(in crate::fight) stacking: Option<StackRule>,
    /// Optional unit summoned on death while this buff is active.
    pub(in crate::fight) summons: Option<DeadSummon>,
    /// Unit type IDs excluded before probability evaluation.
    pub(in crate::fight) exclude_mechs: Vec<i32>,
}

impl BuffRow {
    pub(in crate::fight) fn from_spec(
        spec: BuffSpec,
        ticks: u32,
        step_ticks: u32,
        source: &'static str,
        entries: Vec<Entry>,
    ) -> Self {
        Self {
            spec,
            technology: false,
            ticks,
            step_ticks,
            source,
            entries,
            probability: CERTAIN,
            stacking: None,
            summons: None,
            exclude_mechs: Vec::new(),
        }
    }

    /// Builds standard stat modifier entries from `spec`'s rate and range-value fields.
    pub(in crate::fight) fn spec_entries(spec: &BuffSpec, source: &'static str) -> Vec<Entry> {
        [
            (Index::MoveSpeed, spec.move_speed_rate),
            (Index::AttackDamage, spec.damage_rate),
            (Index::AmplifyDamage, spec.amplify_damage_rate),
            (Index::AttackRange, spec.attack_range_rate),
            (Index::ExtraAttackRange, spec.extra_attack_range_rate),
        ]
        .into_iter()
        .filter(|&(_, value)| value != 0)
        .map(|(index, value)| Entry {
            index,
            source: source.into(),
            correction: rate(value),
        })
        .chain((spec.attack_range_value != 0).then(|| Entry {
            index: Index::AttackRange,
            source: source.into(),
            correction: Correction::Value(
                spec.attack_range_value * crate::rules::SPACE_UNITS_PER_METER_SCALE,
            ),
        }))
        .collect()
    }
}

/// The towers of both sides: what their table says and what each loss
/// writes.
pub(in crate::fight) struct TowerSystem {
    /// The tower table: what a strengthen level adds, what a loss writes.
    pub(in crate::fight) config: TowersConfig,
    /// What each tower's fall writes, by building.
    pub(in crate::fight) losses: BTreeMap<u64, TowerLoss>,
    /// The constructions a tower's loss would reach, by building.
    pub(in crate::fight) buffed_constructions: BTreeSet<u64>,
}

/// Fight-level buff state kept outside individual units: construction buffs
/// and deferred buff events.
#[derive(Default)]
pub(in crate::fight) struct BuffState {
    /// The buffs on constructions, by building.
    pub(in crate::fight) building_buffs: BTreeMap<u64, BuildingBuffs>,
    /// Buffs dropped during a dead unit's tick update, emitted in the
    /// `cleared` event following `unit_died`.
    pub(in crate::fight) dropped: BTreeMap<u64, Vec<u32>>,
    /// The `buff_applied` events a tower's loss wrote this tick, by tower, to
    /// follow its `building_destroyed`.
    pub(in crate::fight) tower_events: BTreeMap<u64, Vec<Event>>,
}

/// What one tower's fall writes: on whom, and for how many ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) struct TowerLoss {
    pub(in crate::fight) team: u32,
    pub(in crate::fight) buff_id: u32,
    pub(in crate::fight) ticks: u32,
}

impl TowersConfig {
    fn level(&self, level: u8) -> Result<&TowerLevel> {
        self.levels
            .get(usize::from(level))
            .ok_or_else(|| Error::new(format!("a tower has no strengthen level {level}")))
    }

    /// The life a tower of this level has beyond the map's own: every level
    /// up to it adds its row's.
    pub(in crate::fight) fn life_added(&self, level: u8) -> Result<i64> {
        self.level(level)?;
        Ok(self.levels[..=usize::from(level)]
            .iter()
            .map(|row| row.life)
            .sum())
    }

    /// How many ticks the loss of a tower of this level writes its buff for.
    pub(in crate::fight) fn loss_ticks(&self, level: u8) -> Result<u32> {
        let seconds = u64::from(self.level(level)?.duration);
        u32::try_from(seconds * TIME_UNITS_PER_SECOND / LOGIC_TICK_TIME_UNITS)
            .map_err(|_| Error::new("a tower's loss lasts longer than a fight holds"))
    }

    /// The `buffDatas` row the loss of a tower of this level writes.
    pub(in crate::fight) fn loss_buff(&self, level: u8) -> Result<u32> {
        Ok(self.level(level)?.buff)
    }

    /// Whether the buff reaches a construction whose row lets a tower's buff
    /// reach it.
    pub(in crate::fight) const fn reaches_constructions(&self) -> bool {
        self.destroyed_buff.can_affect_construction
    }

    /// What the buff writes, in the buff channel.
    fn entries(&self) -> Vec<Entry> {
        [
            (Index::MoveSpeed, self.destroyed_buff.move_speed_rate),
            (Index::AttackDamage, self.destroyed_buff.damage_rate),
            (
                Index::AmplifyDamage,
                self.destroyed_buff.amplify_damage_rate,
            ),
        ]
        .into_iter()
        .filter(|(_, raw)| *raw != 0)
        .map(|(index, raw)| Entry {
            index,
            source: SOURCE.into(),
            correction: rate(raw),
        })
        .collect()
    }
}

impl super::Actor {
    /// Whether any active buff renders this actor invincible.
    pub(in crate::fight) fn invincible(&self) -> bool {
        self.buffs.iter().any(|running| running.invincible)
    }

    /// Whether any active buff currently disables this unit's technologies.
    pub(in crate::fight) fn technology_disabled(&self) -> bool {
        self.buffs.iter().any(|running| running.disables_technology)
    }

    /// `IsRecoverDisabled`: whether a running buff holds the unit's
    /// recovery off.
    pub(in crate::fight) fn recover_disabled(&self) -> bool {
        self.buffs.iter().any(|running| running.disables_recover)
    }
}

impl super::Actor {
    /// Advances the `index`th stacking buff on its periodic step: evaluates
    /// stack gain up to its cap, rewrites stacked stat rates when changed,
    /// pauses self-cleared stacks while technologies are disabled, and updates
    /// its max-life rate via [`Self::step_max_life`].
    fn step_stack(&mut self, index: usize) -> Result<()> {
        let moved_q32 = self.moved_q32;
        let held = self.technology_disabled() && self.buffs[index].cleared_from(self.object_ref());
        let running = &mut self.buffs[index];
        let Some(stack) = running.stack.as_mut() else {
            return Ok(());
        };
        if !held {
            if stack.rule.max > 0 && stack.count >= stack.rule.max {
                return Ok(());
            }
            let count = match stack.rule.condition {
                StackCondition::Time => stack.count + 1,
                // Distance stack condition: floor(distance / metres), capped
                // at max stacks.
                StackCondition::Distance { metres_q32 } => {
                    u32::try_from(q32_div(moved_q32, metres_q32) >> 32)
                        .unwrap_or(0)
                        .min(stack.rule.max)
                }
            };
            if count == stack.count {
                return Ok(());
            }
            stack.count = count;
            self.write_stacks(index, count);
        }
        if self.buffs[index].max_life_rate == 0 {
            return self.stats.refresh(&self.rules);
        }
        self.step_max_life(index, held)
    }

    /// Updates a stacking buff's maximum-life modifier by removing the old
    /// rate, refreshing life, and re-applying `rate * applied_stack` with
    /// another life refresh. On the first step while disabled, removes the
    /// rate and refreshes life; skips subsequent disabled steps; restores the
    /// rate on the first step after re-enabling.
    fn step_max_life(&mut self, index: usize, held: bool) -> Result<()> {
        let Some(stack) = self.buffs[index].stack else {
            return Ok(());
        };
        if stack.life_held && held {
            return self.stats.refresh(&self.rules);
        }
        let held_entry = self.buffs[index].life_entry_at(stack.life);
        if let Some(step) = self.buffs[index].stack.as_mut() {
            step.life_held = held;
        }
        if stack.life_held {
            if let Some(entry) = held_entry {
                self.stats.overlays.channel(Channel::Unit).write(entry);
            }
            self.refresh_life_data()?;
        }
        if let Some(entry) = held_entry {
            self.stats.overlays.channel(Channel::Unit).remove(entry);
        }
        self.refresh_life_data()?;
        if held {
            return self.share_life(self.stats.max_life(), self.stats.max_life());
        }
        let written = stack.written;
        if let Some(step) = self.buffs[index].stack.as_mut() {
            step.life = written;
        }
        if let Some(entry) = self.buffs[index].life_entry_at(written) {
            self.stats.overlays.channel(Channel::Unit).write(entry);
            self.refresh_life_data()?;
        }
        Ok(())
    }

    /// Rewrites the `index`th active buff's stat rates at `stacks`.
    fn write_stacks(&mut self, index: usize, stacks: u32) {
        let running = &mut self.buffs[index];
        let Some(stack) = running.stack.as_mut() else {
            return;
        };
        let written = std::mem::replace(&mut stack.written, stacks);
        let buffs = self.stats.overlays.channel(Channel::Buff);
        for _ in stacks..written {
            for entry in &running.entries {
                buffs.remove(*entry);
            }
        }
        for _ in written..stacks {
            for entry in &running.entries {
                buffs.write(*entry);
            }
        }
    }

    /// Resets stacking buffs configured to clear on hit after a projectile
    /// deals damage, zeroing stack counts and applied rates while letting the
    /// periodic step timer continue.
    pub(in crate::fight) fn reset_stacks_on_projectile_hit(&mut self) -> Result<()> {
        let mut reset = false;
        for index in 0..self.buffs.len() {
            let Some(stack) = self.buffs[index].stack.as_mut() else {
                continue;
            };
            if !stack.rule.resets_on_projectile_hit {
                continue;
            }
            stack.count = 0;
            self.write_stacks(index, 0);
            reset = true;
        }
        if reset {
            self.stats.refresh(&self.rules)?;
        }
        Ok(())
    }

    /// Clears self-applied buffs marked for removal when technologies are
    /// disabled, in reverse order. Stacking buffs zero their applied stat
    /// rates while retaining their stack count and max-life rate until the
    /// next step; non-stacking buffs are removed immediately with life
    /// refreshed and recorded as `technology_disabled`.
    pub(in crate::fight) fn clear_self_buffs(&mut self, events: &mut Vec<Event>) -> Result<()> {
        let unit = self.object_ref();
        for index in (0..self.buffs.len()).rev() {
            if !self.buffs[index].cleared_from(unit) {
                continue;
            }
            if self.buffs[index].stack.is_some() {
                self.write_stacks(index, 0);
                continue;
            }
            let buff = self.buffs.remove(index);
            events.push(buff_removed(
                unit,
                buff.buff_id,
                BuffRemovedReason::TechnologyDisabled,
            ));
            self.withdraw_buff(&buff)?;
            self.refresh_life_data()?;
        }
        self.stats.refresh(&self.rules)
    }
    /// What a running buff wrote taken away: its entries among the buffs',
    /// and its rate in the unit's own life rate.
    fn withdraw_buff(&mut self, buff: &RunningBuff) -> Result<()> {
        let before = self.stats.max_life();
        buff.withdraw_from(&mut self.stats.overlays);
        if buff.max_life_rate != 0 {
            // Removing a max-life buff still refreshes life share and personal
            // shield even if a disable already withdrew its rate.
            self.stats.refresh(&self.rules)?;
            self.share_life(before, self.stats.max_life())?;
            self.refresh_shield();
        }
        Ok(())
    }

    /// Recomputes unit stats and scales current life when max life changes:
    /// full life stays full, otherwise preserves the Q32.32 life ratio
    /// (minimum 1 while alive).
    pub(in crate::fight) fn refresh_life_data(&mut self) -> Result<()> {
        let before = self.stats.max_life();
        self.stats.refresh(&self.rules)?;
        self.life_to_new_maximum(before)
    }

    /// Rescales current life from `before` max life to the current max life
    /// via rounded Q32.32 ratio multiplied and truncated.
    fn life_to_new_maximum(&mut self, before: i64) -> Result<()> {
        let after = self.stats.max_life();
        if after == before {
            return Ok(());
        }
        self.share_life(before, after)?;
        self.refresh_shield();
        Ok(())
    }

    /// Refreshes a unit's personal shield capacity and energy after a max-life
    /// change (skipped only by stacking-buff max-life steps): derives the new
    /// max from max life times shield rate, keeping full energy if full or
    /// preserving the rounded Q32.32 energy ratio truncated to the new max.
    /// Applies while the shield is active (from activation until unit death),
    /// regardless of whether it is currently enabled.
    fn refresh_shield(&mut self) {
        let active = self.alive() && !self.travelling;
        let max_life = self.stats.max_life();
        let Some(rate_q32) = self
            .placement
            .effects
            .energy_shield
            .map(|source| source.life_rate_q32)
        else {
            return;
        };
        let Some(shield) = self.shield.as_mut().filter(|_| active) else {
            return;
        };
        if shield.maximum < 1 {
            return;
        }
        let maximum = super::q32_mul(max_life << 32, rate_q32) >> 32;
        shield.energy = if shield.energy == shield.maximum {
            maximum
        } else {
            let old = i128::from(shield.maximum);
            let share = ((i128::from(shield.energy) << 32) + old / 2) / old;
            i64::try_from((share * i128::from(maximum)) >> 32).expect("a share of the maximum fits")
        };
        shield.maximum = maximum;
    }

    /// Computes rescaled life when maximum life changes from `before` to
    /// `after`: full life maps to `after`, otherwise scales by the rounded
    /// Q32.32 ratio (which can drop by 1 even if `before == after`).
    fn share_life(&mut self, before: i64, after: i64) -> Result<()> {
        self.life = if self.life >= before {
            after
        } else {
            let share =
                ((i128::from(self.life) << 32) + i128::from(before) / 2) / i128::from(before);
            let life = i64::try_from((share * i128::from(after)) >> 32)
                .map_err(|_| Error::new("a unit's life is outside i64"))?;
            if self.life > 0 { life.max(1) } else { life }
        };
        Ok(())
    }
}

impl Simulation {
    /// Whether this target is one of the map's towers (an independent actor
    /// rather than a construction block).
    pub(in crate::fight) fn is_tower(&self, target: super::FightActorRef) -> bool {
        matches!(target, super::FightActorRef::Building(id) if self.towers.losses.contains_key(&id))
    }

    /// Applies a fallen tower's loss buff to every live eligible actor on its
    /// side in join order (units, then eligible constructions).
    pub(in crate::fight) fn lose_tower(&mut self, building_id: u64) -> Result<()> {
        let Some(loss) = self.towers.losses.get(&building_id).copied() else {
            return Ok(());
        };
        // Non-tower, non-construction buildings (such as interceptors) are not
        // buff targets and receive nothing.
        let row = BuffRow::from_spec(
            BuffSpec::from_destroyed_buff(loss.buff_id, &self.towers.config.destroyed_buff),
            loss.ticks,
            0,
            SOURCE,
            self.towers.config.entries(),
        );
        let mut applied = Vec::new();
        // `activeActors` holds a side's units and constructions in the order
        // they joined it: the units deployed, then the constructions, then
        // every unit made or turned onto the side since.
        let reaches_constructions = self.towers.config.reaches_constructions();
        let reached = self
            .active_actors
            .iter()
            .copied()
            .filter(|&actor| match actor {
                FightActorRef::Unit(id) => self
                    .actors
                    .get(&id)
                    .is_some_and(|actor| actor.placement.team == loss.team && actor.alive()),
                FightActorRef::Building(id) => {
                    reaches_constructions
                        && self.towers.buffed_constructions.contains(&id)
                        && self.buildings.iter().any(|building| {
                            building.building_id == id
                                && building.team_id == loss.team
                                && building.life.current > 0
                        })
                }
            })
            .collect::<Vec<_>>();
        for actor in reached {
            match actor {
                FightActorRef::Unit(actor_id) => {
                    if self.buff_reaches(actor_id, &row)? {
                        self.write_buff(actor_id, None, loss.team, &row, &mut applied)?;
                    }
                }
                FightActorRef::Building(construction_id) => {
                    let buffed = self
                        .buffs
                        .building_buffs
                        .entry(construction_id)
                        .or_default();
                    let (running, added, written) =
                        add_buff(&mut buffed.buffs, &row, (None, false), loss.team, false);
                    applied.push(buff_applied(
                        ObjectRef::new(ObjectKind::Building, construction_id),
                        &running,
                    ));
                    if added {
                        for entry in &written {
                            buffed.overlays.channel(Channel::Buff).write(*entry);
                        }
                        self.refresh_construction(construction_id)?;
                    }
                }
            }
        }
        self.buffs.tower_events.insert(building_id, applied);
        Ok(())
    }

    /// Rejects ignored buffs or zero-probability sources, applies guaranteed
    /// buffs outright, and otherwise rolls against the target side's RNG
    /// stream. Invincibility rejects harmful buffs only after the probability
    /// roll, so the attempt still consumes its RNG draw.
    pub(in crate::fight) fn buff_reaches(&mut self, actor_id: u64, row: &BuffRow) -> Result<bool> {
        let actor = &self.actors[&actor_id];
        if (!row.technology && actor.placement.effects.ignored_buffs.contains(&row.spec.id))
            || i32::try_from(actor.rules.unit_type_id)
                .is_ok_and(|unit_id| row.exclude_mechs.contains(&unit_id))
            || row.probability <= 0
        {
            return Ok(false);
        }
        // Probability roll runs before debuff/invincibility filtering so the
        // side's random stream advances identically even when blocked.
        let blocked = row.spec.debuff && actor.invincible();
        if row.probability >= CERTAIN {
            return Ok(!blocked);
        }
        let team = actor.placement.team;
        let draw = self
            .side_random(team)?
            .next_between_inclusive(0, CERTAIN - 1);
        Ok(draw < row.probability && !blocked)
    }

    /// Applies or refreshes a buff on a unit and emits `buff_applied` after
    /// running entry / re-enable one-shot effects.
    pub(in crate::fight) fn write_buff(
        &mut self,
        actor_id: u64,
        source: Option<ObjectRef>,
        team: u32,
        row: &BuffRow,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        // Refreshing a death-summon buff replaces its source only when the new
        // applicator has a strictly higher level.
        let level = |unit: Option<ObjectRef>| {
            unit.filter(|unit| unit.kind == ObjectKind::Unit)
                .and_then(|unit| self.actors.get(&unit.id))
                .map(|actor| actor.placement.level)
        };
        let takes_source = row.summons.is_some()
            && self.actors[&actor_id]
                .buffs
                .iter()
                .find(|running| same_buff(running, row))
                .is_some_and(|running| {
                    matches!((level(running.source_actor), level(source)), (Some(was), Some(now)) if was < now)
                });
        let unmeasured = &self.actors[&actor_id]
            .placement
            .effects
            .technology_disable
            .unmeasured;
        if row.spec.disables_technology && !unmeasured.is_empty() {
            return Err(Error::new(format!(
                "buff {} disables the technologies of unit {actor_id}, which carries {}, and \
                 switching that off mid-fight is not measured",
                row.spec.id,
                unmeasured.join(" and ")
            )));
        }
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if row.stacking.is_some()
            && actor.ignores_speed_rate
            && row.entries.iter().any(is_speed_rate)
        {
            return Err(Error::new(format!(
                "buff {} stacks a speed rate on unit {actor_id}, which ignores speed rates, \
                 and refreshing over it is not measured",
                row.spec.id
            )));
        }
        let was_disabled = actor.technology_disabled();
        // Technology disable activates before buff effects are written so a
        // disabling buff still writes effects that a disabled technology ignored.
        let ignores_speed_rate = actor.ignores_speed_rate
            && !(row.spec.disables_technology
                && !was_disabled
                && actor
                    .placement
                    .effects
                    .technology_disable
                    .providers
                    .contains(&crate::modifier::EffectProvider::IgnoreBuff));
        let (running, added, written) = add_buff(
            &mut actor.buffs,
            row,
            (source, takes_source),
            team,
            ignores_speed_rate,
        );
        if row.stacking.is_none() {
            for entry in &written {
                actor.stats.overlays.channel(Channel::Buff).write(*entry);
            }
            if !added && !written.is_empty() {
                actor.stats.refresh(&actor.rules)?;
            }
        }
        if added {
            // Apply the max-life rate once into the unit's own stat set on
            // entry, regardless of whether the buff stacks.
            if let Some(entry) = running.life_entry() {
                actor.stats.overlays.channel(Channel::Unit).write(entry);
            }
            actor.refresh_life_data()?;
        }
        // The first technology-disabling buff switches the unit's technologies
        // off on entry.
        if !was_disabled && self.actors[&actor_id].technology_disabled() {
            self.switch_technologies(actor_id, false)?;
            self.actors
                .get_mut(&actor_id)
                .expect("actor identity is stable")
                .clear_self_buffs(events)?;
        }
        if row.spec.current_life_rate != 0 {
            // One-shot life change runs before reset, so it attributes to the
            // existing buff's team/cause while the event below records the renewal.
            self.change_current_life(
                actor_id,
                (running.team, running.cause),
                row.spec.current_life_rate,
                events,
            )?;
        }
        let mut application = buff_applied(ObjectRef::new(ObjectKind::Unit, actor_id), &running);
        application.source = source;
        events.push(application);
        Ok(())
    }

    /// Applies an immediate current-life percentage change (truncated to an
    /// integer): losses bypass damage amplification and are applied as
    /// sourceless hits under the buff's side.
    fn change_current_life(
        &mut self,
        actor_id: u64,
        cause: (u32, Option<ObjectRef>),
        rate: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let change = self.actors[&actor_id].life.saturating_mul(rate) >> 32;
        match change.cmp(&0) {
            std::cmp::Ordering::Less => {
                let target = super::FightActorRef::Unit(actor_id);
                self.hit_with_no_object(target, cause, (-change, false), true, events)
            }
            std::cmp::Ordering::Equal => Ok(()),
            std::cmp::Ordering::Greater => Err(Error::new(format!(
                "a buff heals unit {actor_id}, and a buff's healing is not measured"
            ))),
        }
    }

    /// A firing construction's damage, as its buffs leave it.
    fn refresh_construction(&mut self, building_id: u64) -> Result<()> {
        let Some(construction) = self.constructions.get_mut(&building_id) else {
            return Ok(());
        };
        let base = construction.attack.base_damage;
        construction.attack_damage = match self.buffs.building_buffs.get(&building_id) {
            Some(buffed) => buffed.overlays.resolve(Index::AttackDamage, base)?,
            None => base,
        };
        Ok(())
    }

    /// What one hit of `amount` takes off a construction, and what it counts
    /// as taken: the hit scaled by its buffs' rate on damage taken, as a
    /// unit's is.
    pub(in crate::fight) fn construction_damage_taken(
        &self,
        building_id: u64,
        amount: i64,
    ) -> Result<(i64, i64)> {
        match self.buffs.building_buffs.get(&building_id) {
            Some(buffed) => Ok((
                buffed.overlays.resolve(Index::AmplifyDamage, amount)?,
                buffed
                    .overlays
                    .resolve_raised(Index::AmplifyDamage, amount)?,
            )),
            None => Ok((amount, amount)),
        }
    }

    /// Advances a construction's active buffs by one tick (at the end of its
    /// update) and removes expired buffs.
    pub(in crate::fight) fn update_construction_buffs(
        &mut self,
        building_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(buffed) = self.buffs.building_buffs.get_mut(&building_id) else {
            return Ok(());
        };
        let subject = ObjectRef::new(ObjectKind::Building, building_id);
        let mut changed = false;
        for index in (0..buffed.buffs.len()).rev() {
            buffed.buffs[index].elapsed = buffed.buffs[index].elapsed.saturating_add(1);
            if let Some(buff) = take_expired_buff(&mut buffed.buffs, index, subject, events) {
                buff.withdraw_from(&mut buffed.overlays);
                changed = true;
            }
        }
        if changed {
            if buffed.buffs.is_empty() {
                self.buffs.building_buffs.remove(&building_id);
            }
            self.refresh_construction(building_id)?;
        }
        Ok(())
    }

    /// Clears a fallen construction's buffs in reverse order and emits
    /// `cleared` events prior to `building_destroyed`.
    pub(in crate::fight) fn construction_buffs_cleared(&mut self, building_id: u64) -> Vec<Event> {
        // Clearing withdraws each buff modifier from the construction's stats
        // as well, so its in-flight projectiles read the unbuffed damage.
        if let Some(construction) = self.constructions.get_mut(&building_id) {
            construction.attack_damage = construction.attack.base_damage;
        }
        let subject = ObjectRef::new(ObjectKind::Building, building_id);
        self.buffs
            .building_buffs
            .remove(&building_id)
            .map(|buffed| {
                buffed
                    .buffs
                    .iter()
                    .rev()
                    .map(|buff| buff_removed(subject, buff.buff_id, BuffRemovedReason::Cleared))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Removes every active buff (in reverse order) except those listed in
    /// `kept` when a unit changes teams, recording `team_changed`, refreshing
    /// life, and re-enabling technologies if the last disabling buff leaves.
    /// Kept rows have distinct divides so matching by ID is equivalent.
    pub(in crate::fight) fn remove_buffs_on_turn(
        &mut self,
        actor_id: u64,
        kept: &[u32],
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let was_disabled = actor.technology_disabled();
        let subject = ObjectRef::new(ObjectKind::Unit, actor_id);
        let mut removed = false;
        for index in (0..actor.buffs.len()).rev() {
            if !actor.buffs[index].technology && kept.contains(&actor.buffs[index].buff_id) {
                continue;
            }
            let buff = actor.buffs.remove(index);
            events.push(buff_removed(
                subject,
                buff.buff_id,
                BuffRemovedReason::TeamChanged,
            ));
            actor.withdraw_buff(&buff)?;
            removed = true;
        }
        if !removed {
            return Ok(());
        }
        actor.refresh_life_data()?;
        if was_disabled && !actor.technology_disabled() {
            self.switch_technologies(actor_id, true)?;
        }
        Ok(())
    }

    /// Emits `cleared` events (in reverse order) after `unit_died` for buffs
    /// still active on a unit that died this tick or already dropped during
    /// its update.
    pub(in crate::fight) fn buffs_cleared_by_death(&mut self, actor_id: u64) -> Vec<Event> {
        let running = self
            .actors
            .get(&actor_id)
            .map(|actor| {
                actor
                    .buffs
                    .iter()
                    .rev()
                    .map(|buff| buff.buff_id)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let dropped = self.buffs.dropped.remove(&actor_id).unwrap_or_default();
        let ids = if running.is_empty() { dropped } else { running };
        ids.into_iter()
            .map(|buff_id| {
                buff_removed(
                    ObjectRef::new(ObjectKind::Unit, actor_id),
                    buff_id,
                    BuffRemovedReason::Cleared,
                )
            })
            .collect()
    }

    /// Clears all remaining buffs on surviving actors at fight end (in team
    /// order: units then constructions, each actor's buffs in reverse order).
    pub(in crate::fight) fn clear_buffs_as_the_fight_ends(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let unit_order = self.units_in_update_order();
        let teams = self.team_random.keys().copied().collect::<Vec<_>>();
        for team in teams {
            // Each side's units in join order (including death-summoned units
            // in the order they joined, regardless of identity).
            for actor_id in unit_order.iter().copied() {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                if actor.placement.team != team || !actor.alive() || actor.buffs.is_empty() {
                    continue;
                }
                while let Some(buff) = self.actors.get_mut(&actor_id).unwrap().buffs.pop() {
                    let actor = self.actors.get_mut(&actor_id).unwrap();
                    let was_disabled = buff.disables_technology;
                    events.push(buff_removed(
                        ObjectRef::new(ObjectKind::Unit, actor_id),
                        buff.buff_id,
                        BuffRemovedReason::Cleared,
                    ));
                    actor.withdraw_buff(&buff)?;
                    if was_disabled && !actor.technology_disabled() {
                        // Removing a technology-disabling buff re-enables
                        // technologies before the next buff is removed, so
                        // restored effects still see subsequent buffs' rates.
                        self.switch_technologies(actor_id, true)?;
                    }
                }
                // Removing a max-life buff withdraws its rate and refreshes
                // life against the unit's bare maximum.
                self.actors
                    .get_mut(&actor_id)
                    .unwrap()
                    .refresh_life_data()?;
            }
            let buildings = self
                .buffs
                .building_buffs
                .keys()
                .copied()
                .filter(|id| {
                    self.buildings
                        .iter()
                        .any(|building| building.building_id == *id && building.team_id == team)
                })
                .collect::<Vec<_>>();
            for building_id in buildings {
                let buffed = self
                    .buffs
                    .building_buffs
                    .remove(&building_id)
                    .expect("selected buffed building exists");
                let subject = ObjectRef::new(ObjectKind::Building, building_id);
                events.extend(
                    buffed.buffs.iter().rev().map(|buff| {
                        buff_removed(subject, buff.buff_id, BuffRemovedReason::Cleared)
                    }),
                );
                self.refresh_construction(building_id)?;
            }
        }
        Ok(())
    }

    /// Clears a dead unit's buffs at fight exit, after the tick's projectiles
    /// and death explosions resolve but before deactivation, so same-tick
    /// projectiles see the unit's active buffs while later-tick projectiles
    /// see cleared stats and re-enabled technologies.
    pub(in crate::fight) fn drop_buffs_of_the_dead(&mut self, actor_id: u64) -> Result<()> {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        if actor.buffs.is_empty() {
            return Ok(());
        }
        self.buffs.dropped.insert(
            actor_id,
            actor.buffs.iter().rev().map(|buff| buff.buff_id).collect(),
        );
        let was_disabled = actor.technology_disabled();
        for buff in std::mem::take(&mut actor.buffs).into_iter().rev() {
            actor.withdraw_buff(&buff)?;
        }
        actor.refresh_life_data()?;
        if was_disabled {
            self.switch_technologies(actor_id, true)?;
        }
        Ok(())
    }

    /// Advances one buff's duration and periodic step timer by one tick;
    /// triggers periodic life-change effects when the step counter reaches
    /// `step_ticks` (refreshes preserve the step timer).
    fn update_buff(&mut self, actor_id: u64, index: usize, events: &mut Vec<Event>) -> Result<()> {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        // Advance the periodic step counter and trigger periodic controllers
        // when it reaches `step_ticks`.
        let running = &mut actor.buffs[index];
        running.elapsed = running.elapsed.saturating_add(1);
        running.step += 1;
        if running.step < running.step_ticks {
            return Ok(());
        }
        running.step = 0;
        actor.step_stack(index)?;
        let running = &actor.buffs[index];
        let (rate, cause) = (running.life_change_rate, (running.team, running.cause));
        if rate == 0 {
            return Ok(());
        }
        // Periodic life change: truncated `max_life * rate`; losses apply as
        // direct sourceless hits under the buff's side, bypassing damage-taken
        // rates and personal shields.
        let change = actor.stats.max_life().saturating_mul(rate) >> 32;
        match change.cmp(&0) {
            std::cmp::Ordering::Less => {
                let target = super::FightActorRef::Unit(actor_id);
                self.hit_with_no_object(target, cause, (-change, false), true, events)?;
            }
            std::cmp::Ordering::Equal => {}
            std::cmp::Ordering::Greater => {
                return Err(Error::new(format!(
                    "a buff heals unit {actor_id}, and a buff's healing is not measured"
                )));
            }
        }
        Ok(())
    }

    /// Advances every running buff on a unit by one tick and removes expired
    /// buffs.
    pub(in crate::fight) fn update_buffs(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let subject = ObjectRef::new(ObjectKind::Unit, actor_id);
        for index in (0..self.actors[&actor_id].buffs.len()).rev() {
            self.update_buff(actor_id, index, events)?;
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            let was_disabled = actor.technology_disabled();
            if let Some(buff) = take_expired_buff(&mut actor.buffs, index, subject, events) {
                // A buff's end takes what it wrote, among the buffs' and in the
                // unit's own life rate, and every other buff's entries stay.
                actor.withdraw_buff(&buff)?;
                actor.refresh_life_data()?;
                // Re-enable technologies when the last disabling buff expires.
                if was_disabled && !actor.technology_disabled() {
                    self.switch_technologies(actor_id, true)?;
                }
            }
            // The manager checks its owner's life after each buff's update
            // and removal, before visiting the preceding buff.
            if !self.actors[&actor_id].alive() {
                break;
            }
        }
        Ok(())
    }

    /// Disables or re-enables a unit's switchable technologies, removing or
    /// re-applying their stat modifiers, refreshing current life to the new
    /// maximum, and refreshing skill attack intervals without stagger.
    pub(in crate::fight) fn switch_technologies(&mut self, actor_id: u64, on: bool) -> Result<()> {
        // During super deployment only permanent effects are active;
        // technologies are non-permanent so neither direction acts.
        if self.actors[&actor_id].travelling {
            return Ok(());
        }
        let owner = super::FightActorRef::Unit(actor_id);
        let projectile_counts = self.projectile_counts(owner);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        // Permanent preemptive skills backed by switchable sources are
        // disabled alongside their sources; sources ignoring EMP stay active
        // because `TechnologyDisable` holds only switchable sources.
        let preemptive_switches = actor
            .skills
            .permanent_preemptive_extra()
            .is_some_and(|index| {
                let technology = actor.skills.extras[index].rules.technology;
                actor
                    .placement
                    .effects
                    .technology_disable
                    .sources
                    .iter()
                    .any(|source| Some(source.technology) == technology)
            });
        if !on && preemptive_switches {
            return Err(Error::new(format!(
                "unit {actor_id}'s technologies are disabled while its permanent preemptive \
                 skill is active, and giving it up is not measured"
            )));
        }
        // Toggle every non-stat provider attached to the unit's technologies.
        for provider in actor.placement.effects.technology_disable.providers.clone() {
            self.switch_provider(actor_id, provider, on)?;
        }
        let mut sources = self.actors[&actor_id]
            .placement
            .effects
            .technology_disable
            .sources
            .clone();
        // Only a source the provider actually switches emits its data change.
        // A superseded shield technology leaves no source to refresh; a
        // switching provider without numeric corrections still refreshes.
        if sources.is_empty() {
            return Ok(());
        }
        // Re-enabling visits unit-state modifiers (such as flight toggles)
        // first so conditional officer stats update before ordinary life rates
        // return; disabling visits them last.
        sources.sort_by_key(|source| source.changes_domain != on);
        for source in sources {
            if on {
                self.fsm_technology_corrections(actor_id, source.technology, true)?;
            }
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            for (channel, entry) in source.corrections {
                let channel = actor.stats.overlays.channel(channel);
                if on {
                    channel.write(entry);
                } else {
                    channel.remove(entry);
                }
                // Life-rate modifiers refresh the life gauge immediately
                // before the next source modifies it.
                if entry.index == Index::MaxLife {
                    actor.refresh_life_data()?;
                }
                if entry.index == Index::AttackValueFor(UnitDomain::Air)
                    && source.inverse_air_extra_skills
                {
                    for extra in actor.skills.extras.iter_mut().filter(|extra| {
                        extra.rules.policy.modifiers.attributes
                            == mechcore_document::skills::AttributeChannelScope::Own
                            && extra.rules.policy.modifiers.invert_air
                    }) {
                        if on {
                            extra.skill_corrections.push(entry);
                        } else if let Some(index) = extra
                            .skill_corrections
                            .iter()
                            .position(|candidate| *candidate == entry)
                        {
                            extra.skill_corrections.remove(index);
                        }
                    }
                }
            }
            if !on {
                self.fsm_technology_corrections(actor_id, source.technology, false)?;
            }
            let actor = self
                .actors
                .get_mut(&actor_id)
                .expect("actor identity is stable");
            actor.refresh_life_data()?;
            // Inherited-data extra skills refresh even while disabled;
            // independent extra skills refresh only when the source targets
            // extra skills.
            actor.refresh_common_skill_data(self.step_now, source.inverse_air_extra_skills)?;
        }
        self.refresh_projectile_performers(projectile_counts);
        Ok(())
    }
}

/// A buff's rate as the correction it writes: an increase adds, a decrease
/// impairs.
pub(in crate::fight) const fn rate(raw: i64) -> Correction {
    if raw >= 0 {
        Correction::Rate {
            add: raw,
            reduce: 0,
        }
    } else {
        Correction::Rate {
            add: 0,
            reduce: -raw,
        }
    }
}

/// A construction's running buffs and the stat modifiers they apply.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct BuildingBuffs {
    buffs: Vec<RunningBuff>,
    pub(in crate::fight) overlays: Overlays,
}

/// Adds a new buff or refreshes an existing matching buff (same row ID or
/// same nonzero `buff_divide`), extending duration in additive mode or
/// restarting otherwise. Returns the running buff, whether it is new, and the
/// entries to apply now (skipping ignored effect types on new buffs, and
/// applying previously deferred entries once no longer ignored on refresh).
fn add_buff(
    buffs: &mut Vec<RunningBuff>,
    row: &BuffRow,
    (source_actor, takes_source): (Option<ObjectRef>, bool),
    team: u32,
    ignores_speed_rate: bool,
) -> (RunningBuff, bool, Vec<Entry>) {
    if let Some(running) = buffs.iter_mut().find(|running| same_buff(running, row)) {
        if takes_source {
            running.source_actor = source_actor;
        }
        if running.additive {
            running.duration = running.duration.saturating_add(row.ticks);
        } else {
            running.elapsed = 0;
        }
        let (held, written) = std::mem::take(&mut running.held)
            .into_iter()
            .partition::<Vec<_>, _>(|entry| ignores_speed_rate && is_speed_rate(entry));
        running.held = held;
        running.entries.extend(written.iter().copied());
        return (running.clone(), false, written);
    }
    let (held, entries) = row
        .entries
        .iter()
        .partition::<Vec<Entry>, _>(|entry| ignores_speed_rate && is_speed_rate(entry));
    let running = RunningBuff {
        buff_id: row.spec.id,
        technology: row.technology,
        divide: row.spec.divide,
        additive: row.spec.additive,
        elapsed: 0,
        duration: row.ticks,
        step: 0,
        step_ticks: row.step_ticks,
        team,
        source: row.source,
        entries: entries.clone(),
        held,
        cause: source_actor,
        source_actor: source_actor
            .filter(|source| matches!(source.kind, ObjectKind::Unit | ObjectKind::Building)),
        disables_technology: row.spec.disables_technology,
        invincible: row.spec.invincible,
        disables_recover: row.spec.disables_recover,
        life_change_rate: row.spec.life_change_rate,
        max_life_rate: row.spec.max_life_rate,
        summons: row.summons,
        stack: row.stacking.map(|rule| StackStep {
            rule,
            count: 0,
            written: 0,
            life: 1,
            life_held: false,
        }),
        clears_when_technologies_disabled: row.spec.clears_when_technologies_disabled,
    };
    buffs.push(running.clone());
    (running, true, entries)
}

/// Whether an entry modifies movement speed rate, which units ignoring
/// movement-speed buffs leave unwritten.
fn is_speed_rate(entry: &Entry) -> bool {
    entry.index == Index::MoveSpeed && matches!(entry.correction, Correction::Rate { .. })
}

/// Two buffs match when they share the same row ID or the same nonzero divide.
fn same_buff(running: &RunningBuff, row: &BuffRow) -> bool {
    (running.technology == row.technology && running.buff_id == row.spec.id)
        || (row.spec.divide != 0 && running.divide == row.spec.divide)
}

/// Immediately removes a zero-duration buff after its own update.
fn take_expired_buff(
    buffs: &mut Vec<RunningBuff>,
    index: usize,
    subject: ObjectRef,
    events: &mut Vec<Event>,
) -> Option<RunningBuff> {
    if buffs[index].elapsed < buffs[index].duration {
        return None;
    }
    let running = buffs.remove(index);
    events.push(buff_removed(
        subject,
        running.buff_id,
        BuffRemovedReason::Expired,
    ));
    Some(running)
}

fn buff_applied(subject: ObjectRef, running: &RunningBuff) -> Event {
    event(
        None,
        running.source_actor,
        Some(running.team),
        Some(subject),
        EventPayload::BuffApplied {
            buff_id: running.buff_id,
            duration: i32::try_from(running.duration.saturating_sub(running.elapsed))
                .unwrap_or(i32::MAX),
        },
    )
}

fn buff_removed(subject: ObjectRef, buff_id: u32, reason: BuffRemovedReason) -> Event {
    event(
        None,
        None,
        None,
        Some(subject),
        EventPayload::BuffRemoved { buff_id, reason },
    )
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {

    /// Rows 1 to 5 last 9, 7, 5, 3 and 1 seconds, and the tower-loss fights
    /// read 180, 140, 100, 60 and 20 ticks; a level's life adds up its row and
    /// every row below it on top of the map's 3400.
    #[test]
    fn a_level_chooses_the_loss_and_adds_the_life() {
        let towers = crate::rules::SimulationConfig::load().unwrap().towers;
        let ticks = (0..=4)
            .map(|level| towers.loss_ticks(level).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ticks, [180, 140, 100, 60, 20]);
        let life = (0..=4)
            .map(|level| 3400 + towers.life_added(level).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(life, [3_400, 23_400, 59_400, 131_400, 235_400]);
        assert!(towers.loss_ticks(5).is_err());
    }
}
