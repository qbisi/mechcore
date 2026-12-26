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
                for extra in &mut actor.skills.extras {
                    if extra.rules.policy.modifiers.attributes
                        == mechcore_document::skills::AttributeChannelScope::Main
                    {
                        extra.skill.kill_count = extra.skill.kill_count.saturating_add(1);
                        for sibling in extra.skill.siblings_mut() {
                            sibling.kill_count = sibling.kill_count.saturating_add(1);
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Resets kill counts across all units when combat ends so final state
    /// reports base attack damage without battle kill bonuses.
    pub(in crate::fight) fn clear_kills(&mut self) -> Result<()> {
        for actor in self.actors.values_mut() {
            actor.stats.clear_kills(&actor.rules)?;
            for extra in &mut actor.skills.extras {
                extra.skill.kill_count = 0;
                for sibling in extra.skill.siblings_mut() {
                    sibling.kill_count = 0;
                }
            }
        }
        Ok(())
    }
}
