//! Minimal runtime timed-buff channel for active round combat.
//!
//! Phase 1 supports basic timed stat-overlay buffs (used by tower destruction
//! debuffs), including `buff_divide` additive/restart refresh, per-tick
//! duration expiry, team-conversion cleanup, death clearing, and fight-end
//! clearing. Stacking, periodic damage/healing, EMP technology disabling,
//! invincibility, and death-summon buffs attach cleanly onto this channel in
//! later stages.

use std::collections::BTreeMap;

use crate::{
    Result,
    data::{Channel, Correction, Entry, Index, Overlays},
    rules::BuffSpec,
};

use super::{Simulation, event};
use mechcore_mcfr::{BuffRemovedReason, Event, EventPayload, ObjectKind, ObjectRef};

/// Overlay source tag for active runtime buffs.
pub(in crate::fight) const SOURCE: &str = "BuffSystem";

/// An active timed buff on a unit, tracking elapsed ticks against duration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::fight) struct RunningBuff {
    pub(in crate::fight) buff_id: u32,
    pub(in crate::fight) divide: i32,
    pub(in crate::fight) additive: bool,
    pub(in crate::fight) elapsed: u32,
    pub(in crate::fight) duration: u32,
    pub(in crate::fight) team: u32,
    pub(in crate::fight) source_actor: Option<ObjectRef>,
    pub(in crate::fight) entries: Vec<Entry>,
}

impl RunningBuff {
    /// Projects this active buff to its MCFR state snapshot.
    pub(in crate::fight) fn state(&self) -> mechcore_mcfr::BuffState {
        let ticks = |value: u32| i32::try_from(value).unwrap_or(i32::MAX);
        mechcore_mcfr::BuffState {
            data: mechcore_mcfr::BuffDataRef {
                kind: mechcore_mcfr::BuffDataKind::Buff,
                id: self.buff_id,
            },
            source: self.source_actor,
            source_team: self.team,
            elapsed: ticks(self.elapsed),
            duration: ticks(self.duration),
            step: 0,
            stacks: 0,
        }
    }

    /// Removes every overlay entry written by this buff from `overlays`.
    fn withdraw_from(&self, overlays: &mut Overlays) {
        for entry in &self.entries {
            overlays.channel(Channel::Buff).remove(*entry);
        }
    }
}

/// Runtime buff application descriptor carrying resolved tick duration and
/// overlay entries.
#[derive(Debug, Clone)]
pub(in crate::fight) struct BuffRow {
    pub(in crate::fight) spec: BuffSpec,
    pub(in crate::fight) ticks: u32,
    pub(in crate::fight) entries: Vec<Entry>,
}

impl BuffRow {
    pub(in crate::fight) const fn from_spec(
        spec: BuffSpec,
        ticks: u32,
        entries: Vec<Entry>,
    ) -> Self {
        Self {
            spec,
            ticks,
            entries,
        }
    }
}

/// Active timed buffs and buff-channel overlays held on one fortification
/// construction building.
#[derive(Debug, Default, Clone)]
pub(in crate::fight) struct BuildingBuffs {
    pub(in crate::fight) buffs: Vec<RunningBuff>,
    pub(in crate::fight) overlays: Overlays,
}

/// Fight-level deferred buff event queues and construction buff side-table.
#[derive(Default)]
pub(in crate::fight) struct BuffState {
    /// Active buffs on deployed structures, keyed by normalized building ID.
    pub(in crate::fight) building_buffs: BTreeMap<u64, BuildingBuffs>,
    /// Buffs dropped during a dead unit's cleanup, emitted in the `cleared`
    /// event following `unit_died`.
    pub(in crate::fight) dropped: BTreeMap<u64, Vec<u32>>,
    /// `buff_applied` events produced by a tower's destruction, emitted right
    /// after its `building_destroyed` event.
    pub(in crate::fight) tower_events: BTreeMap<u64, Vec<Event>>,
}

/// Converts a signed Q32.32 buff rate into an additive enhancement or
/// multiplicative impairment correction.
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

impl super::Actor {
    fn withdraw_buff(&mut self, buff: &RunningBuff) {
        buff.withdraw_from(&mut self.stats.overlays);
    }

    /// Recomputes derived unit stats and scales current life if max life
    /// changed (full life stays full; otherwise preserves the rounded Q32.32
    /// life ratio, floored at 1 while alive).
    pub(in crate::fight) fn refresh_life_data(&mut self) -> Result<()> {
        let before = self.stats.max_life();
        self.stats.refresh(&self.rules)?;
        let after = self.stats.max_life();
        if after == before {
            return Ok(());
        }
        self.life = if self.life >= before {
            after
        } else {
            let share =
                ((i128::from(self.life) << 32) + i128::from(before) / 2) / i128::from(before);
            let life = i64::try_from((share * i128::from(after)) >> 32)
                .map_err(|_| crate::Error::new("a unit's life is outside i64"))?;
            if self.life > 0 { life.max(1) } else { life }
        };
        Ok(())
    }
}

impl Simulation {
    /// Applies or refreshes a buff on a unit and emits `buff_applied`.
    pub(in crate::fight) fn write_buff(
        &mut self,
        actor_id: u64,
        source: Option<ObjectRef>,
        team: u32,
        row: &BuffRow,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let (running, added, written) = add_buff(&mut actor.buffs, row, source, team);
        for entry in &written {
            actor.stats.overlays.channel(Channel::Buff).write(*entry);
        }
        if added {
            actor.refresh_life_data()?;
        } else if !written.is_empty() {
            actor.stats.refresh(&actor.rules)?;
        }
        let mut application = buff_applied(ObjectRef::new(ObjectKind::Unit, actor_id), &running);
        application.source = source;
        events.push(application);
        Ok(())
    }

    /// Removes every active buff (in reverse order) except those listed in
    /// `kept` when a unit changes teams, emitting `team_changed` events and
    /// refreshing stats.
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
        let subject = ObjectRef::new(ObjectKind::Unit, actor_id);
        let mut removed = false;
        for index in (0..actor.buffs.len()).rev() {
            if kept.contains(&actor.buffs[index].buff_id) {
                continue;
            }
            let buff = actor.buffs.remove(index);
            events.push(buff_removed(
                subject,
                buff.buff_id,
                BuffRemovedReason::TeamChanged,
            ));
            actor.withdraw_buff(&buff);
            removed = true;
        }
        if removed {
            actor.refresh_life_data()?;
        }
        Ok(())
    }

    /// Emits `cleared` events (in reverse order) after `unit_died` for buffs
    /// still active on a unit that died this tick or already dropped during
    /// death cleanup.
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

    /// Applies or refreshes a buff on a fortification structure, updating its
    /// attack damage overlay if newly added, and emits `buff_applied`.
    pub(in crate::fight) fn write_building_buff(
        &mut self,
        building_id: u64,
        team: u32,
        row: &BuffRow,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let buffed = self.buffs.building_buffs.entry(building_id).or_default();
        let (running, added, written) = add_buff(&mut buffed.buffs, row, None, team);
        events.push(buff_applied(
            ObjectRef::new(ObjectKind::Building, building_id),
            &running,
        ));
        if added {
            for entry in &written {
                buffed.overlays.channel(Channel::Buff).write(*entry);
            }
            self.refresh_construction(building_id)?;
        }
        Ok(())
    }

    /// Recomputes a firing construction's effective attack damage from its base
    /// damage and any active building buff overlays.
    fn refresh_construction(&mut self, building_id: u64) -> Result<()> {
        let Some(construction) = self.constructions.active.get_mut(&building_id) else {
            return Ok(());
        };
        let base = construction.attack.base_damage;
        construction.attack_damage = match self.buffs.building_buffs.get(&building_id) {
            Some(buffed) => buffed.overlays.resolve(Index::AttackDamage, base)?,
            None => base,
        };
        Ok(())
    }

    /// Resolves `(dealt_after_amplification, taken_stat_raised)` for incoming
    /// damage against building `building_id`.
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

    /// Advances every running buff on a construction by one tick and withdraws
    /// expired buffs.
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

    /// Clears buffs on a destroyed construction before `BuildingDestroyed`
    /// emits, restoring unbuffed `attack_damage` for in-flight projectiles.
    pub(in crate::fight) fn construction_buffs_cleared(&mut self, building_id: u64) -> Vec<Event> {
        if let Some(construction) = self.constructions.active.get_mut(&building_id) {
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

    /// Clears all remaining buffs on surviving units and constructions at fight
    /// end (per team: units first, then constructions in ascending building ID
    /// order, each entity's buffs in reverse order).
    pub(in crate::fight) fn clear_buffs_as_the_fight_ends(
        &mut self,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let unit_order = self.units_in_update_order();
        let teams = self.team_random.keys().copied().collect::<Vec<_>>();
        for team in teams {
            for actor_id in unit_order.iter().copied() {
                let actor = self
                    .actors
                    .get_mut(&actor_id)
                    .expect("actor identity is stable");
                if actor.placement.team != team || !actor.alive() || actor.buffs.is_empty() {
                    continue;
                }
                while let Some(buff) = actor.buffs.pop() {
                    events.push(buff_removed(
                        ObjectRef::new(ObjectKind::Unit, actor_id),
                        buff.buff_id,
                        BuffRemovedReason::Cleared,
                    ));
                    actor.withdraw_buff(&buff);
                }
                actor.refresh_life_data()?;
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

    /// Clears a dead unit's buffs during end-of-tick death cleanup, after the
    /// tick's projectiles resolve so same-tick projectiles see active buffs
    /// while later-tick projectiles read cleared stats.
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
        for buff in std::mem::take(&mut actor.buffs).into_iter().rev() {
            actor.withdraw_buff(&buff);
        }
        actor.refresh_life_data()
    }

    /// Advances every running buff on a unit by one tick and removes expired
    /// buffs.
    pub(in crate::fight) fn update_buffs(
        &mut self,
        actor_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let subject = ObjectRef::new(ObjectKind::Unit, actor_id);
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        for index in (0..actor.buffs.len()).rev() {
            actor.buffs[index].elapsed = actor.buffs[index].elapsed.saturating_add(1);
            if let Some(buff) = take_expired_buff(&mut actor.buffs, index, subject, events) {
                actor.withdraw_buff(&buff);
                actor.refresh_life_data()?;
            }
            if !actor.alive() {
                break;
            }
        }
        Ok(())
    }
}

/// Adds a new buff or refreshes an existing matching buff (same ID or same
/// nonzero `divide`), extending duration in additive mode or restarting
/// otherwise.
fn add_buff(
    buffs: &mut Vec<RunningBuff>,
    row: &BuffRow,
    source_actor: Option<ObjectRef>,
    team: u32,
) -> (RunningBuff, bool, Vec<Entry>) {
    if let Some(running) = buffs.iter_mut().find(|running| same_buff(running, row)) {
        if running.additive {
            running.duration = running.duration.saturating_add(row.ticks);
        } else {
            running.elapsed = 0;
        }
        return (running.clone(), false, Vec::new());
    }
    let running = RunningBuff {
        buff_id: row.spec.id,
        divide: row.spec.divide,
        additive: row.spec.additive,
        elapsed: 0,
        duration: row.ticks,
        team,
        source_actor: source_actor
            .filter(|source| matches!(source.kind, ObjectKind::Unit | ObjectKind::Building)),
        entries: row.entries.clone(),
    };
    buffs.push(running.clone());
    (running, true, row.entries.clone())
}

/// Two buffs match when they share the same ID or the same nonzero divide.
const fn same_buff(running: &RunningBuff, row: &BuffRow) -> bool {
    running.buff_id == row.spec.id || (row.spec.divide != 0 && running.divide == row.spec.divide)
}

/// Removes an expired buff once elapsed ticks reach duration.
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
