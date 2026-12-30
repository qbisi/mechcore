//! Deployments and formations keep the identities assigned before the first
//! update. A producer may assign units born during one update in creation
//! order. The recording puts the ones visible at its end first.

use std::collections::{BTreeMap, BTreeSet};

use crate::model::{
    Event, EventPayload, LiveUnitState, ObjectKind, ObjectRef, RecorderKind, WorldSnapshot,
};

/// Both numbering and validation stable-sort creations by this key. Units
/// missing at the end of the tick follow all live units in event order.
#[must_use]
pub fn creation_key(unit: Option<&LiveUnitState>) -> (bool, u32, i64, i64) {
    unit.map_or((true, 0, 0, 0), |unit| {
        (false, unit.team_id, unit.position.z, unit.position.x)
    })
}

/// A stable renaming of dynamically created units.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitNumbering {
    units: BTreeMap<u64, u64>,
    seen_units: BTreeSet<u64>,
}

impl UnitNumbering {
    /// Record the producer's preassigned deployment IDs from `S(0)`.
    #[must_use]
    pub fn of_initial_snapshot(snapshot: &WorldSnapshot) -> Self {
        let mut numbering = Self::default();
        numbering
            .seen_units
            .extend(snapshot.live_units.iter().map(|unit| unit.unit_id));
        numbering
    }

    /// Number the tick's creations. The stable sort breaks equal positions
    /// by creation ordinal. Delayed or already dead units follow in that
    /// same event order, even if they never occur in a live snapshot.
    pub fn number_new_units(&mut self, snapshot: &WorldSnapshot, events: &[Event]) {
        let mut created = Vec::new();
        for event in events {
            if let (Some(subject), EventPayload::UnitCreated { .. }) =
                (event.subject, &event.payload)
                && subject.kind == ObjectKind::Unit
                && self.seen_units.insert(subject.id)
            {
                created.push(subject.id);
            }
        }
        if created.len() < 2 {
            return;
        }
        let joined: BTreeMap<_, _> = snapshot
            .live_units
            .iter()
            .map(|unit| (unit.unit_id, unit))
            .collect();
        let mut ids = created.clone();
        ids.sort_unstable();
        created.sort_by_key(|id| creation_key(joined.get(id).copied()));
        for (old, new) in created.into_iter().zip(ids) {
            if old != new {
                self.units.insert(old, new);
            }
        }
    }

    /// A producer unit ID in the recording's identity space.
    #[must_use]
    pub fn unit(&self, id: u64) -> u64 {
        self.units.get(&id).copied().unwrap_or(id)
    }

    /// Whether the recording already assigned this producer unit an identity.
    #[must_use]
    pub fn has_unit(&self, id: u64) -> bool {
        self.seen_units.contains(&id)
    }

    /// Whether it renames nothing.
    #[must_use]
    pub fn is_identity(&self) -> bool {
        self.units.is_empty()
    }

    /// Apply the renaming to the snapshot and all references, preserving
    /// event order and restoring the canonical order of state rows.
    pub fn apply(&self, snapshot: &mut WorldSnapshot, events: &mut [Event]) {
        if self.is_identity() {
            return;
        }
        let unit = |id: &mut u64| *id = self.units.get(id).copied().unwrap_or(*id);
        let reference = |reference: &mut ObjectRef| {
            if reference.kind == ObjectKind::Unit {
                unit(&mut reference.id);
            }
        };
        let optional = |value: &mut Option<ObjectRef>| {
            if let Some(value) = value {
                reference(value);
            }
        };
        for live in &mut snapshot.live_units {
            unit(&mut live.unit_id);
            optional(&mut live.mech_lock_target);
            for buff in &mut live.buffs {
                optional(&mut buff.source);
            }
            for skill in &mut live.skills {
                if let Some(enabled) = &mut skill.enabled {
                    optional(&mut enabled.lock_target);
                    optional(&mut enabled.attack_target);
                }
            }
            if let Some(control) = &mut live.control {
                control.sources.iter_mut().for_each(reference);
            }
        }
        for rebirth in &mut snapshot.rebirths {
            unit(&mut rebirth.unit_id);
            if let Some(target) = &mut rebirth.follow_target {
                unit(target);
            }
        }
        for building in &mut snapshot.buildings {
            if let Some(skill) = &mut building.skill {
                optional(&mut skill.lock_target);
            }
        }
        for projectile in &mut snapshot.projectiles {
            optional(&mut projectile.owner);
            optional(&mut projectile.target);
        }
        for shield in &mut snapshot.shields {
            optional(&mut shield.owner);
        }
        for terrain in &mut snapshot.terrains {
            for application in &mut terrain.applications {
                unit(&mut application.unit_id);
            }
            // The normal form holds them by unit, which a renaming reorders.
            terrain
                .applications
                .sort_by_key(|application| application.unit_id);
        }
        for row in &mut snapshot.statistics {
            if row.recorder == RecorderKind::Unit {
                unit(&mut row.recorder_id);
            }
        }
        for event in events {
            optional(&mut event.subject);
            optional(&mut event.source);
            optional(&mut event.target);
        }
        snapshot.canonicalize();
    }

    /// Applies the same canonical unit-ID renaming to [`crate::TickAnnotations`]
    /// so every annotation's `unit_id` matches the canonicalized [`WorldSnapshot`].
    pub fn apply_annotations(&self, annotations: &mut crate::TickAnnotations) {
        if self.is_identity() {
            return;
        }
        let unit = |id: &mut u64| *id = self.units.get(id).copied().unwrap_or(*id);
        for binding in &mut annotations.unit_skills {
            unit(&mut binding.unit_id);
        }
        for entry in &mut annotations.locomotion {
            match entry {
                crate::annotations::LocomotionAnnotation::Started { unit_id, .. }
                | crate::annotations::LocomotionAnnotation::DurationUpdated { unit_id, .. }
                | crate::annotations::LocomotionAnnotation::Ended { unit_id, .. } => unit(unit_id),
            }
        }
        for entry in &mut annotations.behavior_states {
            unit(&mut entry.unit_id);
        }
        for entry in &mut annotations.sweeps {
            unit(&mut entry.unit_id);
        }
        for entry in &mut annotations.death_detonations {
            unit(&mut entry.unit_id);
        }
        for entry in &mut annotations.preemptions {
            unit(&mut entry.unit_id);
        }
    }
}
