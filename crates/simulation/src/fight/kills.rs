//! Kill-credit tracking for damage-per-kill scaling.
//!
//! Records every distinct attacker that hits a target in first-hit order. When
//! a hit kills the target, every surviving unit in that target's attacker list
//! receives kill credit (whether or not it dealt the fatal blow), and the list
//! is cleared. Kill counts scale unit skills carrying a kill-count damage rate;
//! building attackers do not use kill counts.

use super::*;

/// Per-target list of unique attackers in first-hit order.
#[derive(Default)]
pub(in crate::fight) struct KillCounts {
    attackers: BTreeMap<ObjectRef, Vec<ObjectRef>>,
}

impl Simulation {
    /// Records `source` as an attacker of `target`, and on kill credits every
    /// surviving unit attacker on `target`'s list.
    pub(in crate::fight) fn count_kill(
        &mut self,
        source: Option<ObjectRef>,
        target: FightActorRef,
        killed: bool,
    ) -> Result<()> {
        let key = target.object_ref();
        let attackers = self.kills.attackers.entry(key).or_default();
        if let Some(source) = source
            && !attackers.contains(&source)
        {
            attackers.push(source);
        }
        if !killed {
            return Ok(());
        }
        for attacker in self.kills.attackers.remove(&key).unwrap_or_default() {
            if attacker.kind != ObjectKind::Unit {
                continue;
            }
            if let Some(actor) = self.actors.get_mut(&attacker.id)
                && actor.alive()
            {
                actor.stats.add_kill(&actor.rules)?;
            }
        }
        Ok(())
    }

    /// Resets kill counts across all units when combat ends so final state
    /// reports base attack damage without battle kill bonuses.
    pub(in crate::fight) fn clear_kills(&mut self) -> Result<()> {
        for actor in self.actors.values_mut() {
            actor.stats.clear_kills(&actor.rules)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mechcore_document::{ModPack, pack_rules};
    use mechcore_mcfr::Recording;

    use crate::{Record, SimulationCatalog, SimulationOptions, simulate};

    #[test]
    fn damage_per_kill_credits_assisting_attackers_and_clears_on_fight_end() {
        let pack_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let mut pack = ModPack::load(pack_dir).expect("load reference pack");
        std::sync::Arc::make_mut(&mut pack.rules)
            .specialists
            .insert(
                "berserk_sniper".to_owned(),
                pack_rules::SpecialistSpec {
                    opening_core_hp: None,
                    card: None,
                    economy: None,
                    filter: Some(pack_rules::UnitFilter {
                        units: vec!["sniper".to_owned()],
                        ..pack_rules::UnitFilter::default()
                    }),
                    deferred: false,
                    effects: vec![pack_rules::Effect::StatModifiers(
                        pack_rules::StatModifiersEffect {
                            damage_per_kill_rate: Some(pack_rules::ScalarOrByLevel::Scalar(0.5)),
                            ..pack_rules::StatModifiersEffect::default()
                        },
                    )],
                },
            );
        let sim = SimulationCatalog::from_pack(&pack).expect("reference pack with berserk_sniper");

        // Two level-3 blue snipers focus-fire a red brawler so both hit it before
        // it dies, plus a second distant brawler so we observe the boosted damage
        // mid-fight before fight-end clears kills back to base damage.
        let yaml = br"kind: layout
round: 1
seed: 42
blue:
  officers: [berserk_sniper]
  units:
  - {name: sniper, index: 0, level: 3, position: {x: -10, y: -110}}
  - {name: sniper, index: 1, level: 3, position: {x: 10, y: -110}}
red:
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -25}}
  - {name: brawler, index: 1, position: {x: 5, y: -255}}
";
        let layout = sim.document.parse_layout_yaml(yaml).expect("parse layout");
        let result = simulate(&sim, &layout, Record::Memory, &SimulationOptions::default())
            .expect("simulate berserk_sniper fight");
        let recording = result.recording.expect("memory recording");

        let s0 = recording.state(0).expect("S(0)");
        let blue_ids: Vec<u64> = s0
            .live_units
            .iter()
            .filter(|u| u.team_id == 0)
            .map(|u| u.unit_id)
            .collect();
        assert_eq!(blue_ids.len(), 2);
        let base_damage = s0
            .live_units
            .iter()
            .find(|u| u.unit_id == blue_ids[0])
            .unwrap()
            .skills[0]
            .enabled
            .as_ref()
            .unwrap()
            .attack_damage;

        let mut both_boosted = false;
        let terminal = recording.terminal_tick();
        for tick in 1..terminal {
            let state = recording.state(tick).unwrap();
            let damages: Vec<i32> = blue_ids
                .iter()
                .filter_map(|id| {
                    state
                        .live_units
                        .iter()
                        .find(|u| u.unit_id == *id)
                        .and_then(|u| u.skills[0].enabled.as_ref())
                        .map(|s| s.attack_damage)
                })
                .collect();
            if damages.len() == 2 && damages.iter().all(|&d| d > base_damage) {
                both_boosted = true;
                break;
            }
        }
        assert!(
            both_boosted,
            "expected both assisting snipers to gain damage-per-kill bonus mid-fight"
        );

        let final_state = recording.state(terminal).unwrap();
        for id in &blue_ids {
            if let Some(unit) = final_state.live_units.iter().find(|u| u.unit_id == *id) {
                assert_eq!(
                    unit.skills[0].enabled.as_ref().unwrap().attack_damage,
                    base_damage,
                    "fight end must clear kill counts before the final snapshot"
                );
            }
        }
    }
}
