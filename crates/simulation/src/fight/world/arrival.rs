//! Delayed flank/ambush deployment arrival state.
//!
//! Units deployed with `travelling = true` start on the battlefield at their
//! configured fraction of maximum life, without an RVO steering agent, and
//! with their skills disabled until arrival. While travelling they remain
//! targetable and damageable, recover life once per second in transit, and
//! activate their RVO agents and skills together once their team's travel
//! timer completes.

use std::collections::{BTreeMap, BTreeSet};

use crate::{
    data::{Channel, Entry, Index},
    modifier::TECH_MODIFIER_SOURCE,
    rules::{ExtraSkillConfig, SuperDeploymentConfig},
};

use super::{
    ActorMap, FightActorRef, NATIVE_LOGIC_DELTA_Q32, Q32_ONE, Simulation, SkillRef,
    math::{fpoint_greater_or_equal, q32_div, q32_raw_mul as q32_mul},
};

/// Per-team delayed deployment travel state.
#[derive(Debug, Clone)]
struct TeamTravel {
    /// Units still travelling for this team, in ascending unit-ID activation order.
    units: Vec<u64>,
    /// Elapsed travel time in Q32.32 seconds.
    travelled_q32: i64,
    /// Periodic 1-second healing accumulator in Q32.32 seconds.
    recovery_q32: i64,
    /// Total travel duration in Q32.32 seconds.
    duration_q32: i64,
    /// Initial life share on fight start in Q32.32.
    life_rate_q32: i64,
}

/// Side-table tracking flank/ambush travelling units without enlarging `Actor`.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct SuperDeploymentSystem {
    teams: BTreeMap<u32, TeamTravel>,
    /// Fast membership table of currently travelling unit IDs.
    travelling: BTreeSet<u64>,
    /// Extra skill slots withheld while a unit is travelling and installed on arrival.
    pub(in crate::fight) deferred_extra_slots: BTreeMap<u64, (Vec<ExtraSkillConfig>, [i64; 2])>,
    /// Technology targeting-rule overlays withheld while a unit is travelling
    /// and restored upon arrival.
    withheld: BTreeMap<u64, Vec<(Channel, Entry)>>,
}

impl SuperDeploymentSystem {
    /// Initializes delayed deployment state for all travelling units, setting
    /// their opening life share from `config` and scaling each side's transit
    /// duration by `(1 + travel_time_rates[team])`.
    pub(in crate::fight) fn enter(
        actors: &mut ActorMap,
        travel_time_rates: &BTreeMap<u32, i64>,
        config: SuperDeploymentConfig,
    ) -> crate::Result<Self> {
        let mut system = Self::default();
        for actor in actors.values_mut() {
            if !actor.placement.travelling {
                continue;
            }
            let unit_id = actor.placement.unit_id;
            actor.searched_attack = false;
            let withheld: Vec<(Channel, Entry)> = actor
                .stats
                .overlays
                .channel(Channel::Skill)
                .take_where(|entry| {
                    entry.source == TECH_MODIFIER_SOURCE
                        && matches!(
                            entry.index,
                            Index::RangeAgainst(_) | Index::ScoreOffsetFor(_)
                        )
                })
                .into_iter()
                .map(|entry| (Channel::Skill, entry))
                .collect();
            if !withheld.is_empty() {
                actor.stats.refresh(&actor.rules)?;
                system.withheld.insert(unit_id, withheld);
            }
            let max_life_q32 = actor.stats.max_life() << 32;
            actor.life = q32_mul(max_life_q32, config.life_rate_q32) >> 32;
            let team = actor.placement.team;
            let duration_q32 = q32_mul(
                config.travel_time_q32,
                Q32_ONE.saturating_add(travel_time_rates.get(&team).copied().unwrap_or(0)),
            );
            system
                .teams
                .entry(team)
                .or_insert_with(|| TeamTravel {
                    units: Vec::new(),
                    travelled_q32: 0,
                    recovery_q32: 0,
                    duration_q32,
                    life_rate_q32: config.life_rate_q32,
                })
                .units
                .push(unit_id);
            system.travelling.insert(unit_id);
        }
        Ok(system)
    }

    /// Returns whether `unit_id` is still in deployment travel.
    #[inline]
    pub(in crate::fight) fn is_travelling(&self, unit_id: u64) -> bool {
        !self.travelling.is_empty() && self.travelling.contains(&unit_id)
    }

    /// Returns whether no units are currently travelling.
    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.travelling.is_empty()
    }
}

impl Simulation {
    /// Initializes opening life for all travelling units from their finalized
    /// pre-battle `max_life()` (after initial behavior overlays such as
    /// equipment max-life rates have been applied) without double-rounding.
    pub(in crate::fight) fn initialize_travelling_life(&mut self) {
        if self.super_deployment.is_empty() {
            return;
        }
        for travel in self.super_deployment.teams.values() {
            let life_rate_q32 = travel.life_rate_q32;
            for &unit_id in &travel.units {
                if let Some(actor) = self.actors.get_mut(&unit_id) {
                    actor.life = q32_mul(actor.stats.max_life() << 32, life_rate_q32) >> 32;
                }
            }
        }
    }

    /// Returns whether `unit_id` is still in delayed flank/ambush travel.
    #[inline]
    pub(in crate::fight) fn is_travelling(&self, unit_id: u64) -> bool {
        self.super_deployment.is_travelling(unit_id)
    }

    /// Advances travel timers, applies 1-second transit healing to living
    /// travelling units, and finishes travel when duration is reached.
    pub(in crate::fight) fn step_super_deployment(&mut self) -> crate::Result<()> {
        if self.super_deployment.is_empty() {
            return Ok(());
        }
        let teams = self
            .super_deployment
            .teams
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for team in teams {
            let travel = self
                .super_deployment
                .teams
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
                    // Zero-life units remain listed until death callbacks run,
                    // but transit healing skips dead units.
                    if !actor.alive() {
                        continue;
                    }
                    let max_life = actor.stats.max_life();
                    let healed =
                        q32_div(q32_mul(max_life << 32, Q32_ONE - life_rate), travel_time) >> 32;
                    actor.life = actor.life.saturating_add(healed).min(max_life);
                }
            }
            let finished = {
                let travel = &self.super_deployment.teams[&team];
                fpoint_greater_or_equal(travel.travelled_q32, travel.duration_q32)
            };
            if finished {
                self.finish_travel(team)?;
            }
        }
        Ok(())
    }

    /// Exits travel and removes a unit when its death callback runs.
    pub(in crate::fight) fn super_deployment_on_dead(&mut self, unit_id: u64) {
        if !self.super_deployment.is_travelling(unit_id) {
            return;
        }
        let team = self
            .super_deployment
            .teams
            .iter()
            .find_map(|(&team, travel)| travel.units.contains(&unit_id).then_some(team));
        if let Some(team) = team {
            self.exit_travel(unit_id);
            self.super_deployment
                .teams
                .get_mut(&team)
                .expect("a side's travel is kept")
                .units
                .retain(|&id| id != unit_id);
        }
    }

    /// Activates RVO agents and exits travel for all arriving units on `team`.
    pub(in crate::fight) fn finish_travel(&mut self, team: u32) -> crate::Result<()> {
        let units = std::mem::take(
            &mut self
                .super_deployment
                .teams
                .get_mut(&team)
                .expect("a side's travel is kept")
                .units,
        );
        for unit_id in units {
            let actor = self
                .actors
                .get_mut(&unit_id)
                .expect("a travelling unit is an actor");
            actor.rvo_max_speed_q32 = actor.stats.move_speed_q32();
            actor.motion.next_max_speed_q32 = actor.rvo_max_speed_q32;
            actor.motion.rvo_tree_x_q32 = actor.x_q32;
            actor.motion.rvo_tree_z_q32 = actor.z_q32;
            self.rvo.new_agents.insert(unit_id);
            self.rvo.added_units.push(unit_id);
            self.exit_travel(unit_id);
            self.activate_deferred_slots(unit_id)?;
            self.on_interceptor_unit_arrived(unit_id);
            self.on_shield_unit_arrived(unit_id);
            self.on_behaviors_unit_arrived(unit_id)?;
            self.on_buff_sources_unit_arrived(unit_id);
            self.on_spawner_unit_arrived(unit_id);
            self.damage_rules.on_unit_arrived(unit_id);
            let mut arrival_events = Vec::new();
            self.sync_unit_emp_state(unit_id, &mut arrival_events)?;
        }
        Ok(())
    }

    /// Installs any `deferred_on_travel` extra slots on `unit_id` in ascending
    /// `(order, slot_id)` position and seeds their initial attack intervals.
    fn activate_deferred_slots(&mut self, unit_id: u64) -> crate::Result<()> {
        let Some((configs, air_toggles)) =
            self.super_deployment.deferred_extra_slots.remove(&unit_id)
        else {
            return Ok(());
        };
        let mut added_indices = Vec::new();
        {
            let actor = self.actors.get_mut(&unit_id).expect("arriving unit exists");
            let mut built_skills = Vec::new();
            let built_runtimes =
                super::build_deferred_extra_skills(actor, &configs, air_toggles, &mut built_skills);
            let runtimes = self.extra_skills.entry(unit_id).or_default();
            for (skill, runtime) in built_skills.into_iter().zip(built_runtimes) {
                let insert_pos = runtimes
                    .iter()
                    .position(|existing| {
                        (runtime.order, runtime.slot_id.as_str())
                            < (existing.order, existing.slot_id.as_str())
                    })
                    .unwrap_or(runtimes.len());
                actor.skills.extras.insert(insert_pos, skill);
                actor.skills.extra_orders.insert(insert_pos, runtime.order);
                runtimes.insert(insert_pos, runtime);
                for prev in &mut added_indices {
                    if *prev >= insert_pos {
                        *prev += 1;
                    }
                }
                added_indices.push(insert_pos);
            }
            actor.skills.rebuild_flat_slots();
        }
        self.emit_unit_skill_binding(unit_id);
        let step = i64::try_from(self.step_now).unwrap_or(i64::MAX);
        for index in added_indices {
            let skill_ref = SkillRef::extra(FightActorRef::Unit(unit_id), index);
            let interval = self.draw_attack_interval(skill_ref)?;
            let skill = self.skill_mut(skill_ref);
            skill.current_attack_interval = interval;
            skill.attack_time_step = step;
            skill.attack_time_anchor = step - i64::try_from(interval).unwrap_or(i64::MAX);
        }
        Ok(())
    }

    /// Exits travel for all remaining travelling units on fight end without
    /// activating RVO agents.
    pub(in crate::fight) fn end_super_deployment(&mut self) {
        if self.super_deployment.is_empty() {
            return;
        }
        let teams = self
            .super_deployment
            .teams
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for team in teams {
            let units = std::mem::take(
                &mut self
                    .super_deployment
                    .teams
                    .get_mut(&team)
                    .expect("a side's travel is kept")
                    .units,
            );
            for unit_id in units {
                self.exit_travel(unit_id);
                self.on_shield_unit_arrived(unit_id);
            }
        }
    }

    /// Clears a unit's travelling state upon arrival, death, or fight end,
    /// restoring any withheld targeting-rule overlays.
    fn exit_travel(&mut self, unit_id: u64) {
        self.super_deployment.travelling.remove(&unit_id);
        if let Some(withheld) = self.super_deployment.withheld.remove(&unit_id)
            && let Some(actor) = self.actors.get_mut(&unit_id)
        {
            for (channel, entry) in withheld {
                actor.stats.overlays.channel(channel).write(entry);
            }
            let _ = actor.stats.refresh(&actor.rules);
        }
        let _ = self.on_squad_link_arrived(unit_id);
    }
}

#[cfg(test)]
mod tests {
    use super::Simulation;
    use crate::{SimulationCatalog, SimulationOptions, test_support::record_layout};

    fn reference_catalog() -> SimulationCatalog {
        SimulationCatalog::from_pack(mechcore_modpack::testing::sandbox_pack())
            .expect("sandbox pack compiles")
    }

    #[test]
    fn flank_travel_time_rate_halves_transit_duration_and_doubles_each_heal() {
        let mut pack = mechcore_modpack::testing::sandbox_pack().clone();
        std::sync::Arc::make_mut(&mut pack.rules)
            .specialists
            .insert(
                "fast_flank".to_owned(),
                mechcore_modpack::pack_rules::SpecialistSpec {
                    opening_core_hp: None,
                    card: None,
                    economy: None,
                    grants: Vec::new(),
                    filter: Some(mechcore_modpack::pack_rules::UnitFilter {
                        non_unit: true,
                        ..mechcore_modpack::pack_rules::UnitFilter::default()
                    }),
                    deferred: false,
                    effects: vec![mechcore_modpack::pack_rules::Effect::StatModifiers(
                        mechcore_modpack::pack_rules::StatModifiersEffect {
                            flank_travel_time_rate: Some(
                                mechcore_modpack::pack_rules::ScalarOrByLevel::Scalar(-0.5),
                            ),
                            ..mechcore_modpack::pack_rules::StatModifiersEffect::default()
                        },
                    )],
                },
            );
        let sim = SimulationCatalog::from_pack(&pack).expect("reference pack with fast_flank");
        let yaml = br"kind: layout
round: 2
seed: 42
sides:
  south:
    team: blue
    modifiers: [fast_flank]
    units:
    - {name: sniper, index: 0, position: {x: -330, y: 260}, travelling: true}
  north:
    team: red
    units:
    - {name: brawler, index: 0, position: {x: -265, y: -285}}
";
        let layout = mechcore_document::parse_layout_yaml_with(&sim.rules, yaml).unwrap();
        let result = record_layout(&sim, &layout, &SimulationOptions::default())
            .expect("fast_flank fight succeeds");
        let recording = result.output.expect("memory frames");

        let s0 = recording.state(0).expect("S(0)");
        let blue_s0 = s0.live_units.iter().find(|u| u.team_id == 0).unwrap();
        let max_life = blue_s0.life.maximum;
        let life_rate = 1_717_986_918_i64;
        let expected_start = i32::try_from((i64::from(max_life) * life_rate) >> 32).unwrap();
        let expected_heal = i32::try_from(
            super::q32_div(
                super::q32_mul(i64::from(max_life) << 32, super::Q32_ONE - life_rate),
                4_i64 << 32,
            ) >> 32,
        )
        .unwrap();

        let blue_at = |tick: u32| {
            recording
                .state(tick)
                .unwrap()
                .live_units
                .iter()
                .find(|u| u.unit_id == blue_s0.unit_id)
                .cloned()
                .unwrap()
        };
        assert_eq!(blue_at(20).life.current, expected_start + expected_heal);
        assert!(blue_at(80).skills.iter().all(|s| s.enabled.is_none()));
        let arrived = blue_at(81);
        assert!(arrived.skills.iter().all(|s| s.enabled.is_some()));
        assert_eq!(
            arrived.life.current,
            (expected_start + 4 * expected_heal).min(max_life)
        );
    }

    #[test]
    fn travelling_unit_starts_at_configured_life_heals_per_second_and_arrives_at_tick_161() {
        let sim = reference_catalog();
        // Blue sniper deploys on the left flank (travelling: true); red brawler
        // starts far away on the opposite edge so the traveller survives transit.
        let yaml = br"kind: layout
round: 2
seed: 42
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: -330, y: 260}, travelling: true}
  north:
    team: red
    units:
    - {name: brawler, index: 0, position: {x: -265, y: -285}}
";
        let layout = mechcore_document::parse_layout_yaml_with(&sim.rules, yaml).unwrap();

        let (_, compiled) =
            crate::layout::compile_deployment(layout.clone().normalized(), &sim, false)
                .expect("compile travelling layout");
        let mut initial_sim = Simulation::new_unprepared_with_catalog(&compiled, &sim, 42)
            .expect("initialize travelling simulation");
        initial_sim
            .prepare_and_enter_fight()
            .expect("enter travelling fight");
        let blue_id = initial_sim
            .actors
            .values()
            .find(|a| a.placement.team == 0)
            .expect("blue formation in initial simulation")
            .placement
            .unit_id;
        assert!(initial_sim.is_travelling(blue_id));
        assert!(
            !initial_sim.actors[&blue_id].searched_attack,
            "travelling units must not run initial attack-target search"
        );
        assert!(
            initial_sim.actors[&blue_id].slot_attack_target(0).is_none(),
            "travelling units must not expose an initial attack target"
        );

        let result = record_layout(&sim, &layout, &SimulationOptions::default())
            .expect("travelling fight succeeds");
        let recording = result.output.expect("memory frames");
        assert!(
            recording.terminal_tick() > 161,
            "expected fight to pass arrival tick 161, ended at {}",
            recording.terminal_tick()
        );

        let s0 = recording.state(0).expect("S(0)");
        let blue_s0 = s0
            .live_units
            .iter()
            .find(|u| u.team_id == 0)
            .expect("blue sniper in S(0)");
        let max_life = blue_s0.life.maximum;
        // 0.4 in Q32.32 is 0x6666_6666 = 1_717_986_918; each 1s heal adds
        // floor(max_life * (1 - 0.4_q32) / 8).
        let life_rate = 1_717_986_918_i64;
        let expected_start = i32::try_from((i64::from(max_life) * life_rate) >> 32).unwrap();
        let expected_heal = i32::try_from(
            super::q32_div(
                super::q32_mul(i64::from(max_life) << 32, super::Q32_ONE - life_rate),
                8_i64 << 32,
            ) >> 32,
        )
        .unwrap();
        assert_eq!(blue_s0.life.current, expected_start);
        assert!(blue_s0.active);
        assert!(blue_s0.targetable);
        assert!(
            blue_s0.skills.iter().all(|slot| slot.enabled.is_none()),
            "skills must be disabled while travelling"
        );

        let unit_at = |tick: u32, unit_id: u64| {
            recording
                .state(tick)
                .unwrap()
                .live_units
                .iter()
                .find(|u| u.unit_id == unit_id)
                .cloned()
                .expect("traveller alive at tick")
        };

        // First 1-second transit heal fires at tick 20 (with FPoint tolerance).
        assert_eq!(unit_at(19, blue_s0.unit_id).life.current, expected_start);
        assert_eq!(
            unit_at(20, blue_s0.unit_id).life.current,
            expected_start + expected_heal
        );

        // Arrival completes on tick 161 (160 * 0.05_q32 is 128 raw units short of 8.0).
        let blue_160 = unit_at(160, blue_s0.unit_id);
        assert!(
            blue_160.skills.iter().all(|slot| slot.enabled.is_none()),
            "still travelling at tick 160"
        );

        let blue_161 = unit_at(161, blue_s0.unit_id);
        assert!(
            blue_161.skills.iter().all(|slot| slot.enabled.is_some()),
            "skills must activate upon arrival at tick 161"
        );
        assert_eq!(
            blue_161.life.current,
            (expected_start + 8 * expected_heal).min(max_life),
            "8 fixed-point transit heals apply by arrival"
        );
    }

    #[test]
    fn travelling_unit_can_die_mid_travel_and_early_victory_exits_remaining_travellers() {
        let sim = reference_catalog();

        // Case 1: travelling unit placed right next to an enemy dies mid-travel.
        let struck_yaml = br"kind: layout
round: 2
seed: 42
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: -330, y: 150}, travelling: true}
  north:
    team: red
    units:
    - {name: sniper, index: 0, position: {x: 280, y: -150}}
";
        let struck_layout = mechcore_document::parse_layout_yaml_with(&sim.rules, struck_yaml)
            .expect("parse struck layout");
        let struck = record_layout(&sim, &struck_layout, &SimulationOptions::default())
            .expect("struck-while-travelling fight succeeds");
        assert_eq!(struck.winner, Some("red"));
        assert!(
            struck.steps < 161,
            "expected traveller to die before arrival tick 161, ended at {}",
            struck.steps
        );

        // Case 2: non-travelling ally wins before tick 161; surviving traveller
        // exits travel cleanly on battle end so its final snapshot enables skills.
        let early_end_yaml = br"kind: layout
round: 2
seed: 42
sides:
  south:
    team: blue
    units:
    - {name: sniper, index: 0, position: {x: -330, y: 260}, travelling: true}
    - {name: guardian, index: 1, position: {x: 0, y: -30}}
  north:
    team: red
    units:
    - {name: sniper, index: 0, position: {x: 0, y: -30}}
";
        let early_layout = mechcore_document::parse_layout_yaml_with(&sim.rules, early_end_yaml)
            .expect("parse early-end layout");
        let early = record_layout(&sim, &early_layout, &SimulationOptions::default())
            .expect("early-victory fight succeeds");
        assert_eq!(early.winner, Some("blue"));
        assert!(
            early.steps < 161,
            "expected early victory before tick 161, ended at {}",
            early.steps
        );
        let rec = early.output.expect("memory frames");
        let final_state = rec.state(rec.terminal_tick()).expect("S(T)");
        assert!(
            final_state
                .live_units
                .iter()
                .all(|unit| unit.skills.iter().all(|slot| slot.enabled.is_some())),
            "surviving travelling units must exit travel on fight end"
        );
    }

    #[test]
    fn super_deployment_config_rejects_invalid_world_parameters() {
        let base_pack = mechcore_modpack::testing::sandbox_pack().clone();

        let mut bad_time = base_pack.clone();
        std::sync::Arc::make_mut(&mut bad_time.rules)
            .world
            .super_deployment
            .travel_time = 0.0;
        let err = SimulationCatalog::from_pack(&bad_time).unwrap_err();
        assert!(
            err.to_string().contains("travel_time"),
            "unexpected error: {err}"
        );

        let mut bad_rate = base_pack;
        std::sync::Arc::make_mut(&mut bad_rate.rules)
            .world
            .super_deployment
            .life_rate = 1.5;
        let err = SimulationCatalog::from_pack(&bad_rate).unwrap_err();
        assert!(
            err.to_string().contains("life_rate"),
            "unexpected error: {err}"
        );
    }
}
