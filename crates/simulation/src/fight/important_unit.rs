//! Important-unit collapse rule: active friendly units self-destruct when
//! their side's last registered important unit dies or changes team.
//!
//! Units equipped with an important-unit modifier register with their side at
//! battle start. When the last registered important unit leaves its side
//! (by dying or switching teams while alive), every remaining active unit on
//! that side self-destructs in deterministic update order, bypassing damage
//! resolution and queueing after earlier deaths in the same tick.

use super::*;
use crate::modifier::IMPORTANT_SOURCE;

impl Actor {
    /// Removes the important-unit stat overlays while preserving its modifier identity.
    fn remove_important_unit_effect(&mut self, step: u64) -> Result<()> {
        self.important_effect_enabled = false;
        for &(channel, entry) in &self.placement.effects.corrections {
            if entry.source == IMPORTANT_SOURCE {
                self.stats.overlays.channel(channel).remove(entry);
            }
        }
        for extra in &mut self.skills.extras {
            extra
                .skill_corrections
                .retain(|entry| entry.source != IMPORTANT_SOURCE);
        }
        self.refresh_life_data()?;
        self.refresh_common_skill_data(step, true)
    }

    /// Restores the important-unit stat overlays when a converted unit dies and
    /// returns to its original team.
    fn add_important_unit_effect(&mut self, step: u64) -> Result<()> {
        self.important_effect_enabled = true;
        for &(channel, entry) in &self.placement.effects.corrections {
            if entry.source == IMPORTANT_SOURCE {
                self.stats.overlays.channel(channel).write(entry);
            }
        }
        for extra in &mut self.skills.extras {
            if let Some(source) = self
                .placement
                .effects
                .extra_weapons
                .iter()
                .find(|source| source.rules.technology == extra.rules.technology)
            {
                extra.skill_corrections.extend(
                    source
                        .skill_corrections
                        .iter()
                        .copied()
                        .filter(|entry| entry.source == IMPORTANT_SOURCE),
                );
            }
        }
        self.refresh_life_data()?;
        self.refresh_common_skill_data(step, true)
    }
}

impl Simulation {
    /// Handles team changes for an important unit: unregisters a living unit
    /// leaving its original team (triggering collapse if none remain), or
    /// restores overlays when a dead converted unit returns to its original side.
    pub(in crate::fight) fn important_unit_change_team(
        &mut self,
        unit_id: u64,
        old_team: u32,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor = &self.actors[&unit_id];
        if !actor.placement.effects.important {
            return Ok(());
        }
        if actor.alive() {
            if actor.original_team == old_team && actor.important_effect_enabled {
                let actor = self
                    .actors
                    .get_mut(&unit_id)
                    .expect("actor identity is stable");
                if actor.important_registered {
                    actor.important_registered = false;
                    actor.remove_important_unit_effect(self.step_now)?;
                }
                self.check_team_important_unit(old_team, unit_id, events)?;
            }
        } else if !actor.important_effect_enabled {
            self.actors
                .get_mut(&unit_id)
                .expect("actor identity is stable")
                .add_important_unit_effect(self.step_now)?;
        }
        Ok(())
    }

    /// Processes the death of a registered important unit after its death
    /// transition. Any units destroyed by the resulting collapse queue after
    /// all other deaths of the current tick.
    pub(in crate::fight) fn try_process_dead_important_unit(&mut self, dead_id: u64) -> Result<()> {
        let actor = self
            .actors
            .get_mut(&dead_id)
            .expect("actor identity is stable");
        if actor.summoned || !actor.important_registered || actor.rebirthing {
            return Ok(());
        }
        actor.important_registered = false;
        let team = actor.placement.team;
        let mut recorded = Vec::new();
        self.check_team_important_unit(team, dead_id, &mut recorded)?;
        self.fallen_buildings.extend(recorded);
        Ok(())
    }

    /// Destroys all remaining active units on `team` if no registered important
    /// units remain. Already-dead important units stay registered until their
    /// death is processed in the dead-effect phase.
    fn check_team_important_unit(
        &mut self,
        team: u32,
        trigger: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if self
            .actors
            .values()
            .any(|actor| actor.placement.team == team && actor.important_registered)
        {
            return Ok(());
        }
        // Only active units currently on the board are destroyed; pending
        // summons (tracked separately from `self.actors`) are not destroyed
        // and may still spawn afterward. Fail closed if any teammate is still
        // travelling in.
        if self
            .actors
            .values()
            .any(|actor| actor.placement.team == team && actor.alive() && actor.travelling)
        {
            return Err(Error::new(format!(
                "unit {trigger}, its side's last important unit, leaves while a unit of its \
                    side is still travelling, which is not measured"
            )));
        }
        let side = self
            .units_in_update_order()
            .into_iter()
            .filter(|id| {
                let actor = &self.actors[id];
                actor.placement.team == team && actor.alive()
            })
            .collect::<Vec<_>>();
        for unit_id in side {
            let unit = self
                .actors
                .get_mut(&unit_id)
                .expect("actor identity is stable");
            // Self-destruction bypasses damage resolution; the departing
            // important unit is recorded as the cause.
            unit.life = 0;
            let position = QVec3 {
                x: unit.x_q32,
                y: space_to_q32(unit_height(unit.domain)),
                z: unit.z_q32,
            };
            // Self-destruction follows the same death registration path as
            // lethal damage, including deferred dead effects and returning
            // converted units to their original side.
            if unit.placement.team != unit.original_team {
                self.turned_fallen.push(unit_id);
            }
            self.on_actor_dead(unit_id);
            events.push(event(
                Some(ObjectRef::new(ObjectKind::Unit, unit_id)),
                Some(ObjectRef::new(ObjectKind::Unit, trigger)),
                Some(team),
                None,
                EventPayload::UnitDied {
                    position,
                    reason: mechcore_mcfr::UnitDeathReason::DominionCore,
                },
            ));
        }
        Ok(())
    }
}
