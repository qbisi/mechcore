//! Important-unit collapse rule (`deployment_trait: important_unit`).
//!
//! Units equipped with an important-unit modifier register with their side at
//! battle start in [`ImportantUnitSystem`] without adding state fields to
//! [`Actor`]. When the last registered important unit leaves its side (by dying
//! or switching teams while alive), every remaining active unit on that side
//! self-destructs in deterministic update order, bypassing damage resolution.
//! Live capture strips `IMPORTANT_SOURCE` stat overlays and emits collapse
//! deaths on the conversion tick; death of a converted important unit restores
//! those overlays upon returning to its original side.

use super::*;
use crate::modifier::IMPORTANT_SOURCE;

/// Side-table tracking `important_unit` registration and active overlay state.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct ImportantUnitSystem {
    /// Deployed units carrying the `important_unit` deployment trait.
    important: BTreeSet<u64>,
    /// Important units currently registered on their original side.
    registered: BTreeSet<u64>,
    /// Important units whose `IMPORTANT_SOURCE` stat overlays are currently applied.
    effect_enabled: BTreeSet<u64>,
}

impl ImportantUnitSystem {
    /// Seeds tracking sets from deployed actors at battle initialization.
    pub(in crate::fight) fn from_actors(actors: &ActorMap) -> Self {
        let mut system = Self::default();
        for (&unit_id, actor) in actors {
            if actor.placement.important {
                system.important.insert(unit_id);
                system.registered.insert(unit_id);
                system.effect_enabled.insert(unit_id);
            }
        }
        system
    }
}

impl Actor {
    /// Removes the important-unit stat overlays while preserving its modifier
    /// identity, scaling current life and refreshing skill intervals.
    fn remove_important_unit_effect(&mut self, step: u64) -> Result<()> {
        for &(channel, entry) in &self.placement.corrections {
            if entry.source == IMPORTANT_SOURCE {
                self.stats.overlays.channel(channel).remove(entry);
            }
        }
        self.refresh_life_data()?;
        self.refresh_common_skill_data(step);
        Ok(())
    }

    /// Restores the important-unit stat overlays when a converted unit dies and
    /// returns to its original team.
    fn add_important_unit_effect(&mut self, step: u64) -> Result<()> {
        for &(channel, entry) in &self.placement.corrections {
            if entry.source == IMPORTANT_SOURCE {
                self.stats.overlays.channel(channel).write(entry);
            }
        }
        self.refresh_life_data()?;
        self.refresh_common_skill_data(step);
        Ok(())
    }
}

impl Simulation {
    /// Handles team changes for an important unit: unregisters a living unit
    /// leaving its original team (stripping `IMPORTANT_SOURCE` overlays and
    /// triggering collapse if none remain), or restores overlays when a dead
    /// converted unit returns to its original side.
    pub(in crate::fight) fn important_unit_change_team(
        &mut self,
        unit_id: u64,
        old_team: u32,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if !self.important_units.important.contains(&unit_id) {
            return Ok(());
        }
        let actor = &self.actors[&unit_id];
        if actor.alive() {
            if actor.original_team == old_team
                && self.important_units.effect_enabled.remove(&unit_id)
            {
                if self.important_units.registered.remove(&unit_id) {
                    self.actors
                        .get_mut(&unit_id)
                        .expect("actor identity is stable")
                        .remove_important_unit_effect(self.step_now)?;
                }
                self.check_team_important_unit(old_team, unit_id, events);
            }
        } else if self.important_units.effect_enabled.insert(unit_id) {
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
    pub(in crate::fight) fn try_process_dead_important_unit(&mut self, dead_id: u64) {
        if !self.important_units.registered.remove(&dead_id) {
            return;
        }
        let team = self.actors[&dead_id].placement.team;
        let mut recorded = Vec::new();
        self.check_team_important_unit(team, dead_id, &mut recorded);
        self.fallen_buildings.extend(recorded);
    }

    /// Destroys all remaining active units on `team` if no registered important
    /// units remain. Already-dead important units stay registered until their
    /// death is processed in the dead-effect phase.
    fn check_team_important_unit(&mut self, team: u32, trigger: u64, events: &mut Vec<Event>) {
        if self.important_units.registered.iter().any(|&id| {
            self.actors
                .get(&id)
                .is_some_and(|actor| actor.placement.team == team)
        }) {
            return;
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
            // Immediately detach any active control beam owned by the collapsed
            // unit so it cannot convert an enemy later in the same tick's
            // `update_translations` pass before end-of-tick dead cleanup runs.
            self.sync_beam(unit_id);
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
    }
}

#[cfg(test)]
mod tests {
    use std::{path::Path, sync::OnceLock};

    use mechcore_document::{ModPack, pack_rules};
    use mechcore_mcfr::{EventPayload, ObjectRef, Recording, UnitDeathReason};

    use crate::{Record, SimulationCatalog, SimulationOptions, simulate};

    fn reference_pack_with_core() -> &'static SimulationCatalog {
        static CATALOG: OnceLock<SimulationCatalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            let mut pack = ModPack::load(pack_dir).expect("load reference pack");
            std::sync::Arc::make_mut(&mut pack.rules).equipments.insert(
                "command_core".to_owned(),
                pack_rules::EquipmentSpec {
                    card: None,
                    filter: None,
                    deferred: false,
                    effects: vec![
                        pack_rules::Effect::StatModifiers(pack_rules::StatModifiersEffect {
                            max_life_rate: Some(pack_rules::ScalarOrByLevel::Scalar(1.0)),
                            damage_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.5)),
                            ..pack_rules::StatModifiersEffect::default()
                        }),
                        pack_rules::Effect::DeploymentTrait {
                            trait_kind: pack_rules::DeploymentTraitKind::ImportantUnit,
                        },
                    ],
                },
            );
            SimulationCatalog::from_pack(&pack).expect("reference pack with command_core")
        })
    }

    #[test]
    fn last_important_unit_death_collapses_surviving_allies_in_same_tick() {
        let sim = reference_pack_with_core();
        // Blue fields two command_core snipers in front and a distant brawler behind;
        // red fields three level-3 snipers. First core death must NOT collapse the
        // brawler; second core death must collapse it on the same tick with
        // UnitDeathReason::DominionCore and the dying core as source.
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units:
  - {name: sniper, index: 0, position: {x: -20, y: -50}, equipments: [command_core]}
  - {name: sniper, index: 1, position: {x: 20, y: -100}, equipments: [command_core]}
  - {name: brawler, index: 2, position: {x: 5, y: -275}}
red:
  units:
  - {name: sniper, index: 0, level: 3, position: {x: 0, y: -50}}
  - {name: sniper, index: 1, level: 3, position: {x: -30, y: -50}}
  - {name: sniper, index: 2, level: 3, position: {x: 30, y: -50}}
";
        let layout = sim.document.parse_layout_yaml(yaml).expect("parse layout");
        let result = simulate(sim, &layout, Record::Memory, &SimulationOptions::default())
            .expect("simulate two-core fight");
        let recording = result.recording.expect("memory recording");

        let s0 = recording.state(0).expect("S(0)");
        let core_ids: Vec<u64> = s0
            .live_units
            .iter()
            .filter(|u| u.team_id == 0 && u.life.maximum == 3000)
            .map(|u| u.unit_id)
            .collect();
        let brawler = s0
            .live_units
            .iter()
            .find(|u| u.team_id == 0 && u.life.maximum == 15_000)
            .map(|u| u.unit_id)
            .expect("blue brawler in S(0)");
        // command_core doubles both snipers' max life (1500 -> 3000).
        assert_eq!(core_ids.len(), 2);
        let core_a = core_ids[0];
        let core_b = core_ids[1];

        let mut core_deaths = Vec::new();
        let mut collapse_death = None;
        for tick in 1..=recording.terminal_tick() {
            let transition = recording.events(tick).unwrap();
            for event in &transition.events {
                if let EventPayload::UnitDied { reason, .. } = event.payload {
                    let id = event.subject.unwrap().id;
                    if id == core_a || id == core_b {
                        core_deaths.push((tick, id, reason));
                    } else if id == brawler {
                        collapse_death = Some((tick, reason, event.source, event.source_team_id));
                    }
                }
            }
        }
        assert_eq!(core_deaths.len(), 2);
        assert!(
            core_deaths
                .iter()
                .all(|(_, _, r)| *r == UnitDeathReason::Combat)
        );
        let (last_tick, last_core, _) = core_deaths[1];
        assert!(
            core_deaths[0].0 < last_tick,
            "first core should die before the second core"
        );
        assert_eq!(
            collapse_death,
            Some((
                last_tick,
                UnitDeathReason::DominionCore,
                Some(ObjectRef::new(mechcore_mcfr::ObjectKind::Unit, last_core)),
                Some(0),
            )),
            "brawler must collapse on the last core's death tick with DominionCore reason"
        );
    }

    #[test]
    fn live_capture_strips_important_overlays_collapses_side_and_death_return_restores() {
        let sim = reference_pack_with_core();
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [command_core]}
  - {name: brawler, index: 1, position: {x: 5, y: -255}}
red:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}}
";
        let parsed = sim.document.parse_layout_yaml(yaml).expect("parse layout");
        let (_, compiled) =
            crate::layout::compile_deployment(parsed, sim, false).expect("compile layout");
        let mut fight =
            super::Simulation::new_unprepared_with_catalog(&compiled, sim, 42).expect("sim");
        fight.prepare_and_enter_fight().expect("prepare");

        let core_id = fight
            .actors
            .iter()
            .find(|(_, a)| a.placement.team == 0 && a.placement.important)
            .map(|(&id, _)| id)
            .unwrap();
        let ally_id = fight
            .actors
            .iter()
            .find(|(_, a)| a.placement.team == 0 && !a.placement.important)
            .map(|(&id, _)| id)
            .unwrap();

        // Starts with doubled life (3000) and +50% damage (3000).
        assert_eq!(fight.actors[&core_id].stats.max_life(), 3000);
        assert_eq!(fight.actors[&core_id].life, 3000);
        assert_eq!(
            fight.actors[&core_id]
                .stats
                .attack_damage_against(crate::rules::UnitDomain::Ground),
            3000
        );

        // Deployment staggers the initial attack interval; capture's
        // refresh_common_skill_data must normalize it back to the un-staggered
        // base interval (3.0s = 60 ticks).
        let base_interval =
            super::seconds_q32_to_steps(fight.actors[&core_id].stats.attack_interval_q32()).max(1);
        fight
            .actors
            .get_mut(&core_id)
            .unwrap()
            .skills
            .main
            .current_attack_interval = base_interval + 7;

        let mut events = Vec::new();
        assert!(
            fight
                .change_team(core_id, (1, &[]), 1, &mut events)
                .expect("capture")
        );

        // Overlays stripped, life rescaled to base (1500), interval normalized,
        // and surviving original-side ally collapsed immediately with DominionCore.
        assert_eq!(fight.actors[&core_id].stats.max_life(), 1500);
        assert_eq!(fight.actors[&core_id].life, 1500);
        assert_eq!(
            fight.actors[&core_id]
                .stats
                .attack_damage_against(crate::rules::UnitDomain::Ground),
            2000
        );
        assert_eq!(
            fight.actors[&core_id].skills.main.current_attack_interval,
            base_interval
        );
        assert_eq!(fight.actors[&ally_id].life, 0);
        assert!(events.iter().any(|ev| {
            ev.subject == Some(ObjectRef::new(mechcore_mcfr::ObjectKind::Unit, ally_id))
                && ev.source == Some(ObjectRef::new(mechcore_mcfr::ObjectKind::Unit, core_id))
                && ev.source_team_id == Some(0)
                && matches!(
                    ev.payload,
                    EventPayload::UnitDied {
                        reason: UnitDeathReason::DominionCore,
                        ..
                    }
                )
        }));

        // When the captured core later dies and returns to its original team,
        // IMPORTANT_SOURCE overlays restore cleanly without triggering collapse on red.
        fight.actors.get_mut(&core_id).unwrap().life = 0;
        let mut death_events = Vec::new();
        fight
            .turned_unit_died(core_id, &mut death_events)
            .expect("death return");
        assert_eq!(fight.actors[&core_id].placement.team, 0);
        assert_eq!(fight.actors[&core_id].stats.max_life(), 3000);
        assert_eq!(
            fight.actors[&core_id]
                .stats
                .attack_damage_against(crate::rules::UnitDomain::Ground),
            3000
        );
        assert_eq!(death_events.as_slice(), []);
    }

    #[test]
    fn collapsed_unit_detaches_control_beam_before_same_tick_enemy_conversion() {
        let sim = reference_pack_with_core();
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}, equipments: [command_core]}
  - {name: sniper, index: 1, position: {x: 30, y: -50}}
red:
  units:
  - {name: sniper, index: 0, position: {x: 0, y: -50}}
";
        let parsed = sim.document.parse_layout_yaml(yaml).expect("parse layout");
        let (_, compiled) =
            crate::layout::compile_deployment(parsed, sim, false).expect("compile layout");
        let mut fight =
            super::Simulation::new_unprepared_with_catalog(&compiled, sim, 42).expect("sim");
        fight.prepare_and_enter_fight().expect("prepare");

        let blue_core = fight
            .actors
            .iter()
            .find(|(_, a)| a.placement.team == 0 && a.placement.important)
            .map(|(&id, _)| id)
            .unwrap();
        let blue_ally = fight
            .actors
            .iter()
            .find(|(_, a)| a.placement.team == 0 && !a.placement.important)
            .map(|(&id, _)| id)
            .unwrap();
        let red_unit = fight
            .actors
            .iter()
            .find(|(_, a)| a.placement.team == 1)
            .map(|(&id, _)| id)
            .unwrap();

        // Simulate both sides reaching conversion threshold on the same tick:
        // red converts blue_core first, collapsing blue_ally; blue_ally's active
        // control beam on red_unit must be detached immediately so red_unit is
        // NOT converted by the collapsed dead unit later in update_translations.
        fight.actors.get_mut(&blue_ally).unwrap().skills.main.kind = super::SkillKind::ControlBeam;
        fight.actors.get_mut(&blue_ally).unwrap().skills.main.beam = Some(super::control::Beam {
            target: super::FightActorRef::Unit(red_unit),
            control: true,
        });
        fight.translations.push(super::control::Translation {
            target: blue_core,
            progress: i32::MAX,
            sources: vec![super::control::BeamSource {
                owner: red_unit,
                slot: super::SkillSlot::Main,
                offset: 0,
            }],
        });
        fight.translations.push(super::control::Translation {
            target: red_unit,
            progress: i32::MAX,
            sources: vec![super::control::BeamSource {
                owner: blue_ally,
                slot: super::SkillSlot::Main,
                offset: 0,
            }],
        });

        let mut events = Vec::new();
        fight.update_translations(1, &mut events).expect("update");
        assert_eq!(fight.actors[&blue_core].placement.team, 1);
        assert_eq!(fight.actors[&blue_ally].life, 0);
        assert_eq!(
            fight.actors[&red_unit].placement.team, 1,
            "collapsed unit must not convert an enemy on the same tick"
        );
        assert!(
            fight.translations.iter().all(|t| t.target != red_unit),
            "collapsed unit's translation entry must be cleared"
        );
    }
}
