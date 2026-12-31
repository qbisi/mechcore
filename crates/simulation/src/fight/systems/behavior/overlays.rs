//! Reversible state-overlay application, retraction, and atomic transition
//! helpers for [`BehaviorSystem`].

use mechcore_frame::Visibility;
use mechcore_modpack::{BehaviorVisibility, CompiledBehaviorOverlay, skills::ModifierGroup};

use crate::{
    Error, Result,
    data::{Channel, Correction, Entry, Index, OverlaySource},
    modifier::{RuleSourceKind, evaluate_behavior_stat_overlay},
};

use super::{InstanceLifecycle, Simulation};

pub(in crate::fight) const fn to_mcfr_visibility(vis: BehaviorVisibility) -> Visibility {
    match vis {
        BehaviorVisibility::Normal => Visibility::Normal,
        BehaviorVisibility::Disappear => Visibility::Disappear,
        BehaviorVisibility::Stealth => Visibility::Stealth,
    }
}

fn overlay_has_stats(overlay: &CompiledBehaviorOverlay) -> bool {
    matches!(
        overlay,
        CompiledBehaviorOverlay::StatModifiers(_)
            | CompiledBehaviorOverlay::ScaledStatModifiers { .. }
    )
}

pub(super) fn state_has_scaled_stats(overlays: &[CompiledBehaviorOverlay]) -> bool {
    overlays
        .iter()
        .any(|ov| matches!(ov, CompiledBehaviorOverlay::ScaledStatModifiers { .. }))
}

fn push_scaled_damage_rate(
    out: &mut Vec<(Channel, Entry)>,
    damage_rate_per_counter_q32: i64,
    counter: i32,
    source: OverlaySource,
) {
    let rate = damage_rate_per_counter_q32.saturating_mul(i64::from(counter));
    if rate == 0 {
        return;
    }
    let correction = if rate > 0 {
        Correction::Rate {
            add: rate,
            reduce: 0,
        }
    } else {
        Correction::Rate {
            add: 0,
            reduce: -rate,
        }
    };
    out.push((
        Channel::Skill,
        Entry {
            index: Index::AttackDamage,
            source,
            correction,
        },
    ));
}

impl Simulation {
    fn refresh_behavior_actor_stats(&mut self, unit_id: u64) -> Result<()> {
        self.refresh_unit_life_data(unit_id)?;
        let actor = &self.actors[&unit_id];
        if i32::try_from(actor.stats.max_life()).is_err() || i32::try_from(actor.life).is_err() {
            return Err(Error::new(format!(
                "unit {unit_id}: behavior overlay resolved life outside i32 range"
            )));
        }
        Ok(())
    }

    /// Mirrors or withdraws `Channel::Skill` entries from an equipment-sourced
    /// behavior overlay onto extra skills that opt into equipment modifiers
    /// with independent (`Own`) attribute channels.
    fn sync_equipment_behavior_extra_skill_entries(
        &mut self,
        unit_id: u64,
        source_kind: RuleSourceKind,
        source: OverlaySource,
        withdraw: bool,
        entries: &[(Channel, Entry)],
    ) {
        if source_kind != RuleSourceKind::Equipment {
            return;
        }
        let Some(extras) = self.extra_skills.get_mut(&unit_id) else {
            return;
        };
        for extra in extras {
            if extra.policy.modifiers.group != ModifierGroup::Extra {
                continue;
            }
            if withdraw {
                extra
                    .skill_corrections
                    .retain(|entry| entry.source != source);
            }
            for &(channel, entry) in entries {
                if channel == Channel::Skill {
                    extra.skill_corrections.push(entry);
                }
            }
        }
    }

    /// Re-evaluates all stat overlays (`StatModifiers` and `ScaledStatModifiers`)
    /// for the currently active state of `(unit_id, idx)` after `counter` changed.
    pub(super) fn refresh_behavior_stat_overlays(
        &mut self,
        unit_id: u64,
        idx: usize,
    ) -> Result<()> {
        let machine = self.behaviors.instances[&unit_id][idx].machine.clone();
        let (source_kind, overlays, counter) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.source_kind,
                &machine.states[inst.current_state].overlays,
                inst.scaled_count(inst.current_state),
            )
        };
        let instance_index =
            u32::try_from(idx).map_err(|_| Error::new("behavior instance index exceeds u32"))?;
        let source = OverlaySource::Behavior {
            unit_id,
            instance_index,
        };
        let mut entries = Vec::new();
        for overlay in overlays {
            match overlay {
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(stats, source, &mut entries);
                }
                CompiledBehaviorOverlay::ScaledStatModifiers {
                    damage_rate_per_counter_q32,
                } => {
                    push_scaled_damage_rate(
                        &mut entries,
                        *damage_rate_per_counter_q32,
                        counter,
                        source,
                    );
                }
                _ => {}
            }
        }
        {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("behavior owner exists");
            actor.stats.overlays.channel(Channel::Unit).withdraw(source);
            actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .withdraw(source);
            for &(channel, entry) in &entries {
                actor.stats.overlays.channel(channel).write(entry);
            }
        }
        self.sync_equipment_behavior_extra_skill_entries(
            unit_id,
            source_kind,
            source,
            true,
            &entries,
        );
        self.refresh_behavior_actor_stats(unit_id)
    }

    /// Atomically swaps state overlays from `current_state` to `next_state`
    /// with at most one [`Actor::refresh_life_data`] call, preventing double
    /// rounding loss when `max_life` is unchanged across states.
    #[allow(clippy::too_many_lines)]
    pub(super) fn transition_behavior_overlays(
        &mut self,
        unit_id: u64,
        idx: usize,
        next_state: usize,
    ) -> Result<bool> {
        let machine = self.behaviors.instances[&unit_id][idx].machine.clone();
        let (source_kind, was_applied, counter, old_overlays, new_overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.source_kind,
                inst.overlays_applied(),
                inst.scaled_count(next_state),
                &machine.states[inst.current_state].overlays,
                &machine.states[next_state].overlays,
            )
        };
        let instance_index =
            u32::try_from(idx).map_err(|_| Error::new("behavior instance index exceeds u32"))?;
        let source = OverlaySource::Behavior {
            unit_id,
            instance_index,
        };
        let mut new_rvo_radius = None;
        let mut new_visibility = None;
        let mut new_team_anchor = false;
        let mut new_motion_stop = false;
        let mut new_siege_elapsed = false;
        let mut new_entries = Vec::new();
        for overlay in new_overlays {
            match overlay {
                CompiledBehaviorOverlay::RvoTeamRadius { radius_q32 } => {
                    if let Some(&(owner, _)) = self.behaviors.active_rvo_radius.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous rvo_team_radius overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_rvo_radius = Some(*radius_q32);
                }
                CompiledBehaviorOverlay::Visibility { visibility } => {
                    if let Some(&(owner, _)) = self.behaviors.active_visibility.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous visibility overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_visibility = Some(*visibility);
                }
                CompiledBehaviorOverlay::TeamAnchor => {
                    new_team_anchor = true;
                }
                CompiledBehaviorOverlay::MotionStop => {
                    new_motion_stop = true;
                }
                CompiledBehaviorOverlay::ExportSiegeElapsed => {
                    if let Some(&owner) = self.behaviors.active_siege_elapsed.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous export_siege_elapsed overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_siege_elapsed = true;
                }
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(stats, source, &mut new_entries);
                }
                CompiledBehaviorOverlay::ScaledStatModifiers {
                    damage_rate_per_counter_q32,
                } => {
                    push_scaled_damage_rate(
                        &mut new_entries,
                        *damage_rate_per_counter_q32,
                        counter,
                        source,
                    );
                }
            }
        }
        let had_old_stats = was_applied && old_overlays.iter().any(overlay_has_stats);
        let stats_changed = had_old_stats || !new_entries.is_empty();
        if stats_changed {
            {
                let actor = self
                    .actors
                    .get_mut(&unit_id)
                    .expect("behavior owner exists");
                if had_old_stats {
                    actor.stats.overlays.channel(Channel::Unit).withdraw(source);
                    actor
                        .stats
                        .overlays
                        .channel(Channel::Skill)
                        .withdraw(source);
                }
                for &(channel, entry) in &new_entries {
                    actor.stats.overlays.channel(channel).write(entry);
                }
            }
            self.sync_equipment_behavior_extra_skill_entries(
                unit_id,
                source_kind,
                source,
                had_old_stats,
                &new_entries,
            );
            self.refresh_behavior_actor_stats(unit_id)?;
        }
        if was_applied
            && self
                .behaviors
                .active_rvo_radius
                .get(&unit_id)
                .is_some_and(|&(owner, _)| owner == idx)
        {
            self.behaviors.active_rvo_radius.remove(&unit_id);
        }
        if let Some(radius_q32) = new_rvo_radius {
            self.behaviors
                .active_rvo_radius
                .insert(unit_id, (idx, radius_q32));
        }
        if was_applied
            && let Some(&(owner, _)) = self.behaviors.active_visibility.get(&unit_id)
            && owner == idx
            && new_visibility.is_none()
        {
            self.behaviors.active_visibility.remove(&unit_id);
            self.sync_actor_visibility(unit_id);
        }
        if let Some(vis) = new_visibility {
            self.behaviors.active_visibility.insert(unit_id, (idx, vis));
            self.sync_actor_visibility(unit_id);
        }
        if was_applied
            && !new_team_anchor
            && let Some(team) = self.behaviors.anchor_teams.remove(&(unit_id, idx))
            && let Some(anchors) = self.behaviors.team_anchors.get_mut(&team)
        {
            anchors.remove(&(unit_id, idx));
        }
        if new_team_anchor && !self.behaviors.anchor_teams.contains_key(&(unit_id, idx)) {
            let team = self.actors[&unit_id].placement.team;
            self.behaviors
                .team_anchors
                .entry(team)
                .or_default()
                .insert((unit_id, idx));
            self.behaviors.anchor_teams.insert((unit_id, idx), team);
        }
        if was_applied && !new_motion_stop {
            self.release_behavior_motion_stop(unit_id, idx);
        }
        if new_motion_stop {
            self.behaviors
                .active_motion_stop
                .entry(unit_id)
                .or_default()
                .insert(idx);
            self.cancel_movement_ability_for_motion_override(unit_id);
            if let Some(actor) = self.actors.get_mut(&unit_id) {
                actor.motion.state = mechcore_frame::MotionState::Stopped;
                actor.motion.next_target_x_q32 = actor.x_q32;
                actor.motion.next_target_z_q32 = actor.z_q32;
                actor.motion.next_speed_q32 = 0;
            }
        }
        if was_applied
            && !new_siege_elapsed
            && self
                .behaviors
                .active_siege_elapsed
                .get(&unit_id)
                .is_some_and(|&owner| owner == idx)
        {
            self.behaviors.active_siege_elapsed.remove(&unit_id);
        }
        if new_siege_elapsed {
            self.behaviors.active_siege_elapsed.insert(unit_id, idx);
        }
        let inst = &mut self.behaviors.instances.get_mut(&unit_id).unwrap()[idx];
        inst.current_state = next_state;
        inst.lifecycle = InstanceLifecycle::Active {
            overlays_applied: true,
        };
        Ok(stats_changed)
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn apply_behavior_overlays(&mut self, unit_id: u64, idx: usize) -> Result<bool> {
        let machine = self.behaviors.instances[&unit_id][idx].machine.clone();
        let (source_kind, already_applied, counter, overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.source_kind,
                inst.overlays_applied(),
                inst.scaled_count(inst.current_state),
                &machine.states[inst.current_state].overlays,
            )
        };
        if already_applied {
            return Ok(false);
        }
        let instance_index =
            u32::try_from(idx).map_err(|_| Error::new("behavior instance index exceeds u32"))?;
        let source = OverlaySource::Behavior {
            unit_id,
            instance_index,
        };
        let mut new_rvo_radius = None;
        let mut new_visibility = None;
        let mut new_team_anchor = false;
        let mut new_motion_stop = false;
        let mut new_siege_elapsed = false;
        let mut entries = Vec::new();
        for overlay in overlays {
            match overlay {
                CompiledBehaviorOverlay::RvoTeamRadius { radius_q32 } => {
                    if let Some(&(owner, _)) = self.behaviors.active_rvo_radius.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous rvo_team_radius overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_rvo_radius = Some(*radius_q32);
                }
                CompiledBehaviorOverlay::Visibility { visibility } => {
                    if let Some(&(owner, _)) = self.behaviors.active_visibility.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous visibility overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_visibility = Some(*visibility);
                }
                CompiledBehaviorOverlay::TeamAnchor => {
                    new_team_anchor = true;
                }
                CompiledBehaviorOverlay::MotionStop => {
                    new_motion_stop = true;
                }
                CompiledBehaviorOverlay::ExportSiegeElapsed => {
                    if let Some(&owner) = self.behaviors.active_siege_elapsed.get(&unit_id)
                        && owner != idx
                    {
                        return Err(Error::new(format!(
                            "unit {unit_id}: conflicting simultaneous export_siege_elapsed overlays from behavior instances {owner} and {idx}"
                        )));
                    }
                    new_siege_elapsed = true;
                }
                CompiledBehaviorOverlay::StatModifiers(stats) => {
                    evaluate_behavior_stat_overlay(stats, source, &mut entries);
                }
                CompiledBehaviorOverlay::ScaledStatModifiers {
                    damage_rate_per_counter_q32,
                } => {
                    push_scaled_damage_rate(
                        &mut entries,
                        *damage_rate_per_counter_q32,
                        counter,
                        source,
                    );
                }
            }
        }
        let had_prior_stats = {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("behavior owner exists");
            let had_unit = actor
                .stats
                .overlays
                .channel(Channel::Unit)
                .has_source(source);
            let had_skill = actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .has_source(source);
            if had_unit {
                actor.stats.overlays.channel(Channel::Unit).withdraw(source);
            }
            if had_skill {
                actor
                    .stats
                    .overlays
                    .channel(Channel::Skill)
                    .withdraw(source);
            }
            for &(channel, entry) in &entries {
                actor.stats.overlays.channel(channel).write(entry);
            }
            had_unit || had_skill
        };
        let had_prior_extra = source_kind == RuleSourceKind::Equipment
            && self.extra_skills.get(&unit_id).is_some_and(|extras| {
                extras
                    .iter()
                    .any(|extra| extra.skill_corrections.iter().any(|e| e.source == source))
            });
        let stats_changed = had_prior_stats || had_prior_extra || !entries.is_empty();
        if stats_changed {
            self.sync_equipment_behavior_extra_skill_entries(
                unit_id,
                source_kind,
                source,
                had_prior_extra,
                &entries,
            );
            self.refresh_behavior_actor_stats(unit_id)?;
        }
        if let Some(radius_q32) = new_rvo_radius {
            self.behaviors
                .active_rvo_radius
                .insert(unit_id, (idx, radius_q32));
        }
        if let Some(vis) = new_visibility {
            self.behaviors.active_visibility.insert(unit_id, (idx, vis));
            self.sync_actor_visibility(unit_id);
        }
        if new_team_anchor {
            let team = self.actors[&unit_id].placement.team;
            self.behaviors
                .team_anchors
                .entry(team)
                .or_default()
                .insert((unit_id, idx));
            self.behaviors.anchor_teams.insert((unit_id, idx), team);
        }
        if new_motion_stop {
            self.behaviors
                .active_motion_stop
                .entry(unit_id)
                .or_default()
                .insert(idx);
            self.cancel_movement_ability_for_motion_override(unit_id);
            if let Some(actor) = self.actors.get_mut(&unit_id) {
                actor.motion.state = mechcore_frame::MotionState::Stopped;
                actor.motion.next_target_x_q32 = actor.x_q32;
                actor.motion.next_target_z_q32 = actor.z_q32;
                actor.motion.next_speed_q32 = 0;
            }
        }
        if new_siege_elapsed {
            self.behaviors.active_siege_elapsed.insert(unit_id, idx);
        }
        self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
            InstanceLifecycle::Active {
                overlays_applied: true,
            };
        Ok(stats_changed)
    }

    pub(super) fn retract_behavior_overlays(&mut self, unit_id: u64, idx: usize) -> Result<bool> {
        let machine = self.behaviors.instances[&unit_id][idx].machine.clone();
        let (source_kind, applied, overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.source_kind,
                inst.overlays_applied(),
                &machine.states[inst.current_state].overlays,
            )
        };
        if !applied {
            return Ok(false);
        }
        let mut had_stats = false;
        for overlay in overlays {
            match overlay {
                CompiledBehaviorOverlay::RvoTeamRadius { .. } => {
                    if self
                        .behaviors
                        .active_rvo_radius
                        .get(&unit_id)
                        .is_some_and(|&(owner, _)| owner == idx)
                    {
                        self.behaviors.active_rvo_radius.remove(&unit_id);
                    }
                }
                CompiledBehaviorOverlay::Visibility { .. } => {
                    if let Some(&(owner, _)) = self.behaviors.active_visibility.get(&unit_id)
                        && owner == idx
                    {
                        self.behaviors.active_visibility.remove(&unit_id);
                        self.sync_actor_visibility(unit_id);
                    }
                }
                CompiledBehaviorOverlay::TeamAnchor => {
                    if let Some(team) = self.behaviors.anchor_teams.remove(&(unit_id, idx))
                        && let Some(anchors) = self.behaviors.team_anchors.get_mut(&team)
                    {
                        anchors.remove(&(unit_id, idx));
                    }
                }
                CompiledBehaviorOverlay::MotionStop => {
                    self.release_behavior_motion_stop(unit_id, idx);
                }
                CompiledBehaviorOverlay::ExportSiegeElapsed => {
                    if self
                        .behaviors
                        .active_siege_elapsed
                        .get(&unit_id)
                        .is_some_and(|&owner| owner == idx)
                    {
                        self.behaviors.active_siege_elapsed.remove(&unit_id);
                    }
                }
                CompiledBehaviorOverlay::StatModifiers(_)
                | CompiledBehaviorOverlay::ScaledStatModifiers { .. } => {
                    had_stats = true;
                }
            }
        }
        if had_stats {
            let instance_index = u32::try_from(idx)
                .map_err(|_| Error::new("behavior instance index exceeds u32"))?;
            let source = OverlaySource::Behavior {
                unit_id,
                instance_index,
            };
            {
                let actor = self
                    .actors
                    .get_mut(&unit_id)
                    .expect("behavior owner exists");
                actor.stats.overlays.channel(Channel::Unit).withdraw(source);
                actor
                    .stats
                    .overlays
                    .channel(Channel::Skill)
                    .withdraw(source);
            }
            self.sync_equipment_behavior_extra_skill_entries(
                unit_id,
                source_kind,
                source,
                true,
                &[],
            );
            self.refresh_behavior_actor_stats(unit_id)?;
        }
        self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
            InstanceLifecycle::Active {
                overlays_applied: false,
            };
        Ok(had_stats)
    }

    /// Retracts only non-stat transient overlays (`rvo_team_radius`,
    /// `visibility`, `team_anchor`) on exit while preserving persistent
    /// equipment stat overlays (e.g. `team_collapse_on_loss` after death or at
    /// fight end).
    pub(super) fn retract_behavior_non_stat_overlays(&mut self, unit_id: u64, idx: usize) {
        let machine = self.behaviors.instances[&unit_id][idx].machine.clone();
        let (applied, overlays) = {
            let inst = &self.behaviors.instances[&unit_id][idx];
            (
                inst.overlays_applied(),
                &machine.states[inst.current_state].overlays,
            )
        };
        if !applied {
            return;
        }
        for overlay in overlays {
            match overlay {
                CompiledBehaviorOverlay::RvoTeamRadius { .. } => {
                    if self
                        .behaviors
                        .active_rvo_radius
                        .get(&unit_id)
                        .is_some_and(|&(owner, _)| owner == idx)
                    {
                        self.behaviors.active_rvo_radius.remove(&unit_id);
                    }
                }
                CompiledBehaviorOverlay::Visibility { .. } => {
                    if let Some(&(owner, _)) = self.behaviors.active_visibility.get(&unit_id)
                        && owner == idx
                    {
                        self.behaviors.active_visibility.remove(&unit_id);
                        self.sync_actor_visibility(unit_id);
                    }
                }
                CompiledBehaviorOverlay::TeamAnchor => {
                    if let Some(team) = self.behaviors.anchor_teams.remove(&(unit_id, idx))
                        && let Some(anchors) = self.behaviors.team_anchors.get_mut(&team)
                    {
                        anchors.remove(&(unit_id, idx));
                    }
                }
                CompiledBehaviorOverlay::MotionStop => {
                    self.release_behavior_motion_stop(unit_id, idx);
                }
                CompiledBehaviorOverlay::ExportSiegeElapsed => {
                    if self
                        .behaviors
                        .active_siege_elapsed
                        .get(&unit_id)
                        .is_some_and(|&owner| owner == idx)
                    {
                        self.behaviors.active_siege_elapsed.remove(&unit_id);
                    }
                }
                CompiledBehaviorOverlay::StatModifiers(_)
                | CompiledBehaviorOverlay::ScaledStatModifiers { .. } => {}
            }
        }
        self.behaviors.instances.get_mut(&unit_id).unwrap()[idx].lifecycle =
            InstanceLifecycle::Active {
                overlays_applied: false,
            };
    }

    fn release_behavior_motion_stop(&mut self, unit_id: u64, idx: usize) {
        let mut removed = false;
        let mut remaining = false;
        if let Some(owners) = self.behaviors.active_motion_stop.get_mut(&unit_id) {
            removed = owners.remove(&idx);
            remaining = !owners.is_empty();
            if !remaining {
                self.behaviors.active_motion_stop.remove(&unit_id);
            }
        }
        if removed
            && !remaining
            && let Some(actor) = self.actors.get_mut(&unit_id)
            && actor.alive()
            && actor.motion.state == mechcore_frame::MotionState::Stopped
        {
            actor.motion.state = mechcore_frame::MotionState::Idle;
        }
    }
}
