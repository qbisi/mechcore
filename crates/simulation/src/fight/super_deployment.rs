//! `SuperDeploymentSystem`: the units a side deployed into an ambush zone,
//! which open the fight travelling and arrive together.
//!
//! A travelling unit is on the field from the first tick, where its layout
//! put it: it counts alive, it can be found and struck, and it can die. It is
//! not updated (`FightCoreSystem.TeamUpdate` skips `FightMech.Update`) and it
//! has no RVO agent (`MotionController.EnterFight` skips
//! `RVOControllerFixed.Active`). `SuperDeploymentController.EnterTravel`
//! starts it on part of its life, and the side's controller heals it once a
//! second until the travel time is up. Then `FinishTranvel` activates each
//! unit's movement where it stands and takes it out of travel.
//! `docs/rules/super_deployment.md` is the rule.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::data::{Channel, Entry};
use crate::{Error, Result};

use super::{
    ActorMap, NATIVE_LOGIC_DELTA_Q32, Q32_ONE, Simulation,
    rvo::{fpoint_greater_or_equal, q32_div, q32_mul},
};

const DEFAULT_SUPER_DEPLOYMENT: &str = include_str!("../../../../config/super_deployment.yaml");

/// `Config`'s two numbers.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
struct SuperDeploymentConfig {
    #[allow(dead_code, reason = "the schema tag is checked on load")]
    schema: Schema,
    /// `superDeploymentTravelTime`, whole seconds.
    travel_time: i64,
    /// `superDeploymentLifeRate`, Q32.32.
    life_rate: i64,
}

#[derive(Debug, Clone, Copy, Deserialize)]
enum Schema {
    #[serde(rename = "mechcore.super_deployment")]
    SuperDeployment,
}

impl SuperDeploymentConfig {
    fn load() -> Result<Self> {
        serde_yaml::from_str(DEFAULT_SUPER_DEPLOYMENT)
            .map_err(|error| Error::new(format!("cannot read the super deployment table: {error}")))
    }
}

/// Returns `(travel_time_seconds, initial_life_rate_q32)` from `config/super_deployment.yaml`.
pub(crate) fn config() -> Result<(i64, i64)> {
    let loaded = SuperDeploymentConfig::load()?;
    Ok((loaded.travel_time, loaded.life_rate))
}

/// One side's `SuperDeploymentController`.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Travel {
    /// `fightMeches`: the side's units still travelling, in the order the
    /// fight activated them.
    units: Vec<u64>,
    /// `travelTime`, Q32.32 seconds.
    travelled_q32: i64,
    /// `recoveryTime`, Q32.32 seconds.
    recovery_q32: i64,
    /// `TravelTime()`: the travel time scaled by the side's
    /// `superDeploymentTimeChangeRate`.
    duration_q32: i64,
    /// `superDeploymentLifeRate`.
    life_rate_q32: i64,
    /// What each unit's effect providers write, which
    /// `FightEffectSystem.ActiveEffect` enables only as the unit leaves its
    /// travel (`ExitTravel`): its armour and the search provider's domain
    /// ranges and offsets.
    withheld: BTreeMap<u64, Vec<(Channel, Entry)>>,
}

/// `SuperDeploymentController.EnterTravel` for every travelling unit: each
/// side's controller, and each unit on the share of its life it starts with.
pub(in crate::fight) fn enter_travel(
    actors: &mut ActorMap,
    travel_time_rates: &BTreeMap<u32, i64>,
    (travel_time, life_rate): (i64, i64),
) -> Result<BTreeMap<u32, Travel>> {
    let config = SuperDeploymentConfig {
        schema: Schema::SuperDeployment,
        travel_time,
        life_rate,
    };
    let mut travels = BTreeMap::<u32, Travel>::new();
    for (&unit_id, actor) in actors.iter_mut() {
        if !actor.placement.travelling {
            continue;
        }
        actor.travelling = true;
        actor.searched_attack = false;
        // Its effects are deactivated as it is placed, and its own shield
        // closes with them (`EnergyShieldProvider.DoDeactive`): it holds
        // nothing until the unit arrives.
        if let Some(shield) = actor.shield.as_mut() {
            shield.energy = 0;
        }
        // Its repair leaves its side's with them
        // (`AutoRecoveryEffectProvider.DoDeactive`, `AutoRecoverySystem.
        // RemoveMech`) and comes back as it arrives.
        actor.recovery = None;
        let mut withheld = actor
            .stats
            .overlays
            .channel(Channel::Unit)
            .take(crate::modifier::ARMOR_SOURCE)
            .into_iter()
            .map(|entry| (Channel::Unit, entry))
            .collect::<Vec<_>>();
        withheld.extend(
            actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .take(crate::modifier::SEARCH_TARGET_SOURCE)
                .into_iter()
                .map(|entry| (Channel::Skill, entry)),
        );
        actor.stats.refresh(&actor.rules)?;
        let max_life_q32 = actor.stats.max_life() << 32;
        actor.life = q32_mul(max_life_q32, config.life_rate) >> 32;
        travels
            .entry(actor.placement.team)
            .or_insert_with(|| Travel {
                units: Vec::new(),
                travelled_q32: 0,
                recovery_q32: 0,
                // `TravelTime()`: the time scaled by one plus the side's rate.
                duration_q32: q32_mul(
                    config.travel_time << 32,
                    Q32_ONE.saturating_add(
                        travel_time_rates
                            .get(&actor.placement.team)
                            .copied()
                            .unwrap_or(0),
                    ),
                ),
                life_rate_q32: config.life_rate,
                withheld: BTreeMap::new(),
            });
        let travel = travels
            .get_mut(&actor.placement.team)
            .expect("the side's travel was just made");
        travel.units.push(unit_id);
        if !withheld.is_empty() {
            travel.withheld.insert(unit_id, withheld);
        }
    }
    Ok(travels)
}

impl Simulation {
    /// `SuperDeploymentSystem.Update`: each side's controller, while it holds
    /// a unit still travelling. It counts the travel and the recovery time,
    /// heals every travelling unit once a second, and brings them all in once
    /// the travel time is up.
    pub(in crate::fight) fn step_super_deployment(&mut self) -> Result<()> {
        let teams = self.travels.keys().copied().collect::<Vec<_>>();
        for team in teams {
            let travel = self
                .travels
                .get_mut(&team)
                .expect("a side's travel is kept");
            if travel.units.is_empty() {
                continue;
            }
            travel.travelled_q32 = travel.travelled_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            travel.recovery_q32 = travel.recovery_q32.saturating_add(NATIVE_LOGIC_DELTA_Q32);
            if fpoint_greater_or_equal(travel.recovery_q32, Q32_ONE) {
                travel.recovery_q32 -= Q32_ONE;
                let (units, life_rate, travel_time) = (
                    travel.units.clone(),
                    travel.life_rate_q32,
                    travel.duration_q32,
                );
                for unit_id in units {
                    let actor = self
                        .actors
                        .get_mut(&unit_id)
                        .expect("a travelling unit is an actor");
                    // The controller keeps zero-life units until OnMechDead,
                    // but its recovery loop checks IsAlive before AddLife.
                    if !actor.alive() {
                        continue;
                    }
                    let max_life = actor.stats.max_life();
                    let healed =
                        q32_div(q32_mul(max_life << 32, Q32_ONE - life_rate), travel_time) >> 32;
                    actor.life = actor.life.saturating_add(healed).min(max_life);
                }
            }
            let travel = &self.travels[&team];
            if fpoint_greater_or_equal(travel.travelled_q32, travel.duration_q32) {
                self.finish_travel(team)?;
            }
        }
        Ok(())
    }

    /// `SuperDeploymentController.OnMechDead`: exit travel and remove the
    /// unit only when its death callback runs, after this tick's travel update.
    pub(in crate::fight) fn super_deployment_on_dead(&mut self, unit: u64) -> Result<()> {
        let team = self
            .travels
            .iter()
            .find_map(|(&team, travel)| travel.units.contains(&unit).then_some(team));
        if let Some(team) = team {
            self.exit_travel(team, unit)?;
            self.travels
                .get_mut(&team)
                .unwrap()
                .units
                .retain(|&id| id != unit);
        }
        Ok(())
    }

    /// `FinishTranvel`: activates movement, exits travel, and notifies the
    /// travel-finished listener. Fight exit instead uses `ExitTravel` alone.
    fn finish_travel(&mut self, team: u32) -> Result<()> {
        let units = std::mem::take(
            &mut self
                .travels
                .get_mut(&team)
                .expect("a side's travel is kept")
                .units,
        );
        for unit_id in units {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("a travelling unit is an actor");
            actor.motion.rvo_new_agent = true;
            actor.rvo_max_speed_q32 = actor.stats.move_speed_q32();
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
            actor.motion.rvo_tree_x_q32 = actor.x_q32;
            actor.motion.rvo_tree_z_q32 = actor.z_q32;
            self.rvo.added_units.push(unit_id);
            self.exit_travel(team, unit_id)?;
        }
        Ok(())
    }

    /// `SuperDeploymentController.OnExitFight`: exits every remaining unit's
    /// travel and clears the list, without activating its movement.
    pub(in crate::fight) fn end_super_deployment(&mut self) -> Result<()> {
        let teams = self.travels.keys().copied().collect::<Vec<_>>();
        for team in teams {
            let units = std::mem::take(
                &mut self
                    .travels
                    .get_mut(&team)
                    .expect("a side's travel is kept")
                    .units,
            );
            for unit_id in units {
                self.exit_travel(team, unit_id)?;
            }
        }
        Ok(())
    }

    /// `SuperDeploymentController.ExitTravel`: enables the unit's effects
    /// and takes it out of travel. Providers read its current side, which may
    /// differ from the side whose travel list holds it.
    fn exit_travel(&mut self, team: u32, unit_id: u64) -> Result<()> {
        let withheld = self
            .travels
            .get_mut(&team)
            .expect("a side's travel is kept")
            .withheld
            .remove(&unit_id)
            .unwrap_or_default();
        let actor = self
            .actors
            .get_mut(&unit_id)
            .expect("a travelling unit is an actor");
        for (channel, entry) in withheld {
            actor.stats.overlays.channel(channel).write(entry);
        }
        actor.stats.refresh(&actor.rules)?;
        actor.travelling = false;
        self.active_effect(unit_id)?;
        // Provider activation refreshes the owner's current state; an EMP
        // acquired in transit can still disable non-permanent technologies.
        if self.actors[&unit_id].technology_disabled() {
            self.switch_technologies(unit_id, false)?;
        }
        Ok(())
    }
}
