//! The immutable deployment, slot and creation relationships of the recording.
//! Keep runtime IDs until the recording has assigned every dynamic unit.
use super::*;
use mechcore_mcfr::{
    BuildingIdentity, BuildingKind, FormationIdentity, ShieldIdentity, ShieldOrigin, TerrainOrigin,
    UnitIdentity, UnitNumbering, UnitOrigin,
};

impl Simulation {
    pub(super) fn seed_identities(&mut self, layout: &CompiledLayout) {
        self.manifest.skills.clone_from(&layout.skills);
        let mut formations = BTreeMap::new();
        // The placement loop generates the native grid in slot order, before
        // jitter, facing and the separate position-based S(0) numbering.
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
        self.manifest.shields = self
            .shield
            .standing
            .iter()
            .map(|shield| ShieldIdentity {
                initial_max_energy: None,
                team_id: shield.team,
                shield_id: shield.id,
                source: shield.origin,
            })
            .collect();
        self.seed_building_identities(layout);
    }

    fn seed_building_identities(&mut self, layout: &CompiledLayout) {
        // initialize_buildings keeps the compiled placement order. Public
        // IDs and the slots inside one construction are independent of it.
        let (built, interceptors) = self
            .buildings
            .split_at(self.buildings.len() - layout.interceptors.len());
        let (towers, blocks) = built.split_at(built.len() - layout.constructions.len());
        let ids = &mut self.manifest.buildings;
        for tower in towers {
            ids.push(BuildingIdentity {
                building_type_id: tower.building_type_id,
                kind: BuildingKind::Tower,
                members: vec![tower.building_id],
                name: match tower.building_type_id {
                    1 => "energy_tower",
                    2 => "research_center",
                    _ => unreachable!("unknown tower type"),
                }
                .into(),
                team_id: tower.team_id,
            });
        }
        let mut groups = BTreeMap::new();
        for (state, block) in blocks.iter().zip(&layout.constructions) {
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
            // construction_offsets lays each odd row in increasing world x.
            // GetConstructionChildIndex on both sides of a Defensive Wall reports
            // centre, +12, -12, +24, -24. A turret has just the centre slot.
            let middle = group.members.len() / 2;
            let mut slots = vec![group.members[middle]];
            for delta in 1..=middle {
                slots.extend([group.members[middle + delta], group.members[middle - delta]]);
            }
            group.members = slots;
            ids.push(group);
        }
        for (state, placement) in interceptors.iter().zip(&layout.interceptors) {
            ids.push(BuildingIdentity {
                building_type_id: state.building_type_id,
                team_id: state.team_id,
                kind: BuildingKind::Interceptor {
                    contraption_index: placement.deployment_index,
                },
                members: vec![state.building_id],
                name: "interceptor".into(),
            });
        }
        ids.sort_by_key(|entry| entry.members.iter().min().copied());
    }

    pub(super) fn record_joiner(&mut self, actor: &Actor, origin: UnitOrigin) -> ObjectRef {
        self.manifest.units.push(UnitIdentity {
            // A delayed air drop can die as it lands. Keep the original
            // maximum only until the first snapshot that holds the unit.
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

    pub(super) fn identities(&self, numbering: &UnitNumbering) -> mechcore_mcfr::Identities {
        let mut manifest = self.manifest.clone();
        for unit in &mut manifest.units {
            unit.unit_id = numbering.unit(unit.unit_id);
            if let UnitOrigin::Produced { parent_unit_id, .. } = &mut unit.origin {
                *parent_unit_id = numbering.unit(*parent_unit_id);
            }
        }
        manifest.units.sort_by_key(|unit| unit.unit_id);
        for shield in &mut manifest.shields {
            shield.shield_id = self.shield.recorded_id(shield.shield_id);
            if let ShieldOrigin::SpawnedTemporary { owner }
            | ShieldOrigin::OwnerAdvanced { owner } = &mut shield.source
            {
                owner.id = numbering.unit(owner.id);
            }
        }
        manifest.shields.sort_by_key(|shield| shield.shield_id);
        for terrain in &mut manifest.terrains {
            match &mut terrain.origin {
                TerrainOrigin::Unit { owner } => owner.id = numbering.unit(owner.id),
                TerrainOrigin::IgnitedOil {
                    ignited_by,
                    oil_origin,
                } => {
                    if let mechcore_mcfr::OilOrigin::Unit { owner } = oil_origin {
                        owner.id = numbering.unit(owner.id);
                    }
                    if ignited_by.kind == ObjectKind::Unit {
                        ignited_by.id = numbering.unit(ignited_by.id);
                    } else if ignited_by.kind == ObjectKind::Terrain {
                        ignited_by.id = self.terrain.ids[&ignited_by.id];
                    }
                }
                _ => {}
            }
        }
        manifest
    }
}
