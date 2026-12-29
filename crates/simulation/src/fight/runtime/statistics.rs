//! Per-round combat damage and kill statistics counters.
//!
//! Every hit credits the attacker's recorder and charges the target's recorder.
//! Deployed formations aggregate across their members, team-converted units
//! record individually, and map towers are excluded from statistics tracking.

use super::*;

/// Statistics entry key: `(team, recorder_kind, recorder_id)`.
pub(in crate::fight) type RecorderKey = (u32, RecorderKind, u64);

/// Current-round statistics counters and construction-block-to-recorder index.
#[derive(Default)]
pub(in crate::fight) struct StatisticsSystem {
    /// Damage and kill counters keyed by recorder.
    pub(in crate::fight) recorders: BTreeMap<RecorderKey, DamageStatistics>,
    /// Mapping from fortification block building ID to its combined recorder key.
    pub(in crate::fight) construction_recorders: BTreeMap<u64, RecorderKey>,
}

impl Simulation {
    /// Seeds every deployed formation's and fortification construction's
    /// statistics entry at zero, and builds the block-to-recorder index.
    pub(in crate::fight) fn seed_statistics(&mut self, groups: &BTreeMap<u64, (u32, usize)>) {
        let formations = self
            .actors
            .values()
            .map(|actor| {
                (
                    actor.placement.team,
                    RecorderKind::Formation,
                    actor.placement.formation_id,
                )
            })
            .collect::<Vec<_>>();
        let mut lowest = BTreeMap::<(u32, usize), u64>::new();
        for (building, group) in groups {
            let entry = lowest.entry(*group).or_insert(*building);
            *entry = (*entry).min(*building);
        }
        self.statistics.construction_recorders = groups
            .iter()
            .map(|(building, group)| {
                (
                    *building,
                    (group.0, RecorderKind::Construction, lowest[group]),
                )
            })
            .collect();
        let constructions = self
            .statistics
            .construction_recorders
            .values()
            .copied()
            .collect::<Vec<_>>();
        for key in formations.into_iter().chain(constructions) {
            self.statistics
                .recorders
                .entry(key)
                .or_insert(DamageStatistics {
                    team_id: key.0,
                    recorder: key.1,
                    recorder_id: key.2,
                    damage: 0,
                    damage_real: 0,
                    kills: 0,
                    damage_taken: 0,
                });
        }
    }

    /// Team-converted and dynamically summoned units record individually
    /// rather than under a deployed formation; constructions aggregate across
    /// their blocks; map towers are excluded from statistics tracking.
    fn recorder(&self, object: ObjectRef) -> Option<RecorderKey> {
        match object.kind {
            ObjectKind::Unit => self.actors.get(&object.id).map(|actor| {
                if !self.is_summoned(object.id) && actor.placement.team == actor.original_team {
                    (
                        actor.placement.team,
                        RecorderKind::Formation,
                        actor.placement.formation_id,
                    )
                } else {
                    (actor.placement.team, RecorderKind::Unit, object.id)
                }
            }),
            ObjectKind::Building => self
                .statistics
                .construction_recorders
                .get(&object.id)
                .copied(),
            _ => None,
        }
    }

    /// Moves a unit-level recorder entry when a converted unit changes side
    /// (including returning to its original side on death) while preserving its
    /// counters; formation entries never move.
    pub(in crate::fight) fn unit_recorder_changes_side(
        &mut self,
        unit_id: u64,
        from: u32,
        to: u32,
    ) {
        if let Some(mut row) =
            self.statistics
                .recorders
                .remove(&(from, RecorderKind::Unit, unit_id))
        {
            row.team_id = to;
            self.statistics
                .recorders
                .insert((to, RecorderKind::Unit, unit_id), row);
        }
    }

    fn row(&mut self, key: RecorderKey) -> Option<&mut DamageStatistics> {
        if key.1 == RecorderKind::Unit {
            return Some(
                self.statistics
                    .recorders
                    .entry(key)
                    .or_insert(DamageStatistics {
                        team_id: key.0,
                        recorder: key.1,
                        recorder_id: key.2,
                        damage: 0,
                        damage_real: 0,
                        kills: 0,
                        damage_taken: 0,
                    }),
            );
        }
        self.statistics.recorders.get_mut(&key)
    }

    /// Charges self-inflicted air-drop landing damage to the summoned unit
    /// with no attacking source credited.
    pub(in crate::fight) fn count_self_hit(&mut self, unit_id: u64, taken: i64) -> Result<()> {
        let taken = i32::try_from(taken).map_err(|_| Error::new("a counted hit exceeds i32"))?;
        let key = self
            .recorder(ObjectRef::new(ObjectKind::Unit, unit_id))
            .ok_or_else(|| Error::new("a summon has no recorder"))?;
        if let Some(row) = self.row(key) {
            row.damage_taken = row.damage_taken.wrapping_add(taken);
        }
        Ok(())
    }

    /// Credits one hit to its attacker and charges its target.
    pub(in crate::fight) fn count_hit(
        &mut self,
        source: Option<ObjectRef>,
        source_team: u32,
        target: FightActorRef,
        stroke: &Stroke,
    ) -> Result<()> {
        if !stroke.reached_alive {
            return Ok(());
        }
        self.count_experience(source, source_team, target, stroke.killed)?;
        if stroke.actual > 0
            && let FightActorRef::Unit(id) = target
        {
            self.on_behaviors_unit_damaged(id)?;
        }
        let narrow =
            |value: i64| i32::try_from(value).map_err(|_| Error::new("a counted hit exceeds i32"));
        if let Some(key) = source.and_then(|source| self.recorder(source)) {
            let (dealt, actual) = (narrow(stroke.dealt)?, narrow(stroke.actual)?);
            if let Some(row) = self.row(key) {
                row.damage = row.damage.wrapping_add(dealt);
                row.damage_real = row.damage_real.wrapping_add(actual);
                row.kills = row.kills.wrapping_add(i32::from(stroke.killed));
            }
        }
        if let Some(key) = self.recorder(target.object_ref()) {
            let taken = narrow(stroke.taken)?;
            if let Some(row) = self.row(key) {
                row.damage_taken = row.damage_taken.wrapping_add(taken);
            }
        }
        Ok(())
    }
}
