//! Immutable deployment, formation, and map-tower identity manifest for MCFR.
//!
//! Runtime unit IDs are translated via [`UnitNumbering`] at recording close.

use super::*;
use mechcore_frame::{
    BuildingIdentity, BuildingKind, FormationIdentity, UnitIdentity, UnitNumbering, UnitOrigin,
};

impl Simulation {
    pub(in crate::fight) fn seed_identities(&mut self, layout: &CompiledLayout) {
        let mut formations = BTreeMap::new();
        // Preserve formation grid slot order from deployment initialization.
        let mut actors = self.actors.values().collect::<Vec<_>>();
        actors.sort_by_key(|actor| actor.preparation_order);
        for actor in actors {
            let placement = &actor.placement;
            let formation_id = placement.formation_id;
            let level = u32::try_from(placement.level).expect("positive unit level");
            let unit_type_id = actor.rules.unit_type_id;
            formations
                .entry(formation_id)
                .or_insert_with(|| FormationIdentity {
                    formation_id,
                    level,
                    members: Vec::new(),
                    name: placement.type_name.clone(),
                    placement_index: placement.formation_index,
                    team_id: placement.team,
                    unit_type_id,
                })
                .members
                .push(placement.unit_id);
            self.manifest.units.push(UnitIdentity {
                initial_max_life: None,
                unit_id: placement.unit_id,
                original_team_id: placement.team,
                level,
                unit_type_id,
                origin: UnitOrigin::Deployed { formation_id },
            });
        }
        self.manifest.formations = formations.into_values().collect();
        self.manifest.units.sort_by_key(|unit| unit.unit_id);
        self.seed_building_identities(layout);
    }

    fn seed_building_identities(&mut self, layout: &CompiledLayout) {
        let deployed_count = layout.structures.len() + layout.interceptors.len();
        let tower_count = self.buildings.len() - deployed_count;
        let towers = &self.buildings[..tower_count];
        let blocks = &self.buildings[tower_count..tower_count + layout.structures.len()];
        let interceptors = &self.buildings[tower_count + layout.structures.len()..];
        let ids = &mut self.manifest.buildings;
        for tower in towers {
            ids.push(BuildingIdentity {
                building_type_id: tower.building_type_id,
                kind: BuildingKind::Tower,
                members: vec![tower.building_id],
                name: self
                    .towers
                    .config
                    .building_name(tower.building_type_id)
                    .map_or_else(
                        || format!("building_type_{}", tower.building_type_id),
                        str::to_owned,
                    ),
                team_id: tower.team_id,
            });
        }
        let mut groups = BTreeMap::new();
        for (state, block) in blocks.iter().zip(&layout.structures) {
            let group = groups
                .entry((state.team_id, block.group))
                .or_insert_with(|| BuildingIdentity {
                    building_type_id: state.building_type_id,
                    kind: BuildingKind::Construction {
                        construction_index: block.placement_index,
                        recorder_id: state.building_id,
                    },
                    members: Vec::new(),
                    name: block.name.clone(),
                    team_id: state.team_id,
                });
            group.members.push(state.building_id);
            if let BuildingKind::Construction { recorder_id, .. } = &mut group.kind {
                *recorder_id = (*recorder_id).min(state.building_id);
            }
        }
        for mut group in groups.into_values() {
            // Segment offsets emit blocks in increasing world X; MCFR slot
            // order radiates outward from centre: [mid, mid+1, mid-1, ...].
            let len = group.members.len();
            let middle = len / 2;
            let mut slots = Vec::with_capacity(len);
            slots.push(group.members[middle]);
            for delta in 1..=middle {
                if middle + delta < len {
                    slots.push(group.members[middle + delta]);
                }
                slots.push(group.members[middle - delta]);
            }
            group.members = slots;
            ids.push(group);
        }
        for (state, spec) in interceptors.iter().zip(&layout.interceptors) {
            ids.push(BuildingIdentity {
                building_type_id: state.building_type_id,
                kind: BuildingKind::Interceptor {
                    contraption_index: spec.contraption_index,
                },
                members: vec![state.building_id],
                name: spec.name.clone(),
                team_id: state.team_id,
            });
        }
        ids.sort_by_key(|entry| entry.members.iter().min().copied());
    }

    pub(in crate::fight) fn record_joiner(
        &mut self,
        actor: &Actor,
        origin: UnitOrigin,
    ) -> ObjectRef {
        self.manifest.units.push(UnitIdentity {
            // A delayed air drop can die as it lands; retain its original
            // maximum only until the first live snapshot that holds the unit.
            initial_max_life: matches!(origin, UnitOrigin::Summon { .. })
                .then(|| i32::try_from(actor.stats.max_life()).expect("unit max life fits i32")),
            unit_id: actor.placement.unit_id,
            original_team_id: actor.placement.team,
            level: u32::try_from(actor.placement.level).expect("positive unit level"),
            unit_type_id: actor.rules.unit_type_id,
            origin,
        });
        match origin {
            UnitOrigin::Produced { parent_unit_id, .. } => {
                ObjectRef::new(ObjectKind::Unit, parent_unit_id)
            }
            UnitOrigin::Summon { skill_id } => ObjectRef::new(ObjectKind::BattleSkill, skill_id),
            UnitOrigin::Deployed { .. } => unreachable!("deployment creates no dynamic unit"),
        }
    }

    pub(in crate::fight) fn identities(
        &self,
        numbering: &UnitNumbering,
    ) -> mechcore_frame::Identities {
        let mut manifest = self.manifest.clone();
        for unit in &mut manifest.units {
            unit.unit_id = numbering.unit(unit.unit_id);
            if let UnitOrigin::Produced { parent_unit_id, .. } = &mut unit.origin {
                *parent_unit_id = numbering.unit(*parent_unit_id);
            }
        }
        manifest.units.sort_by_key(|unit| unit.unit_id);
        for shield in &mut manifest.shields {
            match &mut shield.source {
                mechcore_frame::ShieldOrigin::OwnerAdvanced { owner }
                | mechcore_frame::ShieldOrigin::SpawnedTemporary { owner }
                    if owner.kind == ObjectKind::Unit =>
                {
                    owner.id = numbering.unit(owner.id);
                }
                _ => {}
            }
        }
        manifest.shields.sort_by_key(|shield| shield.shield_id);
        for terrain in &mut manifest.terrains {
            match &mut terrain.origin {
                mechcore_frame::TerrainOrigin::Unit { owner } if owner.kind == ObjectKind::Unit => {
                    owner.id = numbering.unit(owner.id);
                }
                mechcore_frame::TerrainOrigin::IgnitedOil {
                    ignited_by,
                    oil_origin,
                } => {
                    if let mechcore_frame::OilOrigin::Unit { owner } = oil_origin
                        && owner.kind == ObjectKind::Unit
                    {
                        owner.id = numbering.unit(owner.id);
                    }
                    if ignited_by.kind == ObjectKind::Unit {
                        ignited_by.id = numbering.unit(ignited_by.id);
                    }
                }
                _ => {}
            }
        }
        manifest
    }
}
