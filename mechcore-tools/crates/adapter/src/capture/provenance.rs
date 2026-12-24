//! The native deployment owns the index spaces. Resolve native references
//! while the objects are alive and retain only their immutable identities.

use super::{
    Api, BattleSkillEntry, CaptureState, FIXED_ONE_RAW, Layout, NativeTrace, Object, ObjectKind,
    ObjectRef, Position, QVec3, RawUnit, Runtime, ShieldSourceKind, Side, Standing, WorldSnapshot,
    allocate, buff_field, capture_match, invoke_object, invoke_value, list_count, list_item,
    object_argument, object_ref_from_pointer, read_contraption_record_indices,
    read_native_battle_skills,
};
use mechcore_mcfr::{
    BuildingIdentity, BuildingKind, FormationIdentity, Identities, MissileIdentity, OilOrigin,
    ProductionCause, ShieldIdentity, ShieldOrigin, SkillIdentity, TerrainIdentity, TerrainOrigin,
    TerrainType, UnitIdentity, UnitOrigin,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy, Debug)]
pub(super) enum Birth {
    Summon(u64),
    Produced {
        parent: usize,
        cause: ProductionCause,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Cause {
    Known(ObjectRef),
    Pending(usize),
}

impl Cause {
    pub(super) fn resolve(self, capture: &CaptureState) -> Result<ObjectRef, String> {
        match self {
            Self::Known(reference) => Ok(reference),
            Self::Pending(pointer) => object_ref_from_pointer(pointer, capture)
                .ok_or_else(|| format!("unresolved creation or damage source {pointer:#x}")),
        }
    }

    pub(super) fn remap(
        self,
        map: impl FnOnce(ObjectRef) -> Result<ObjectRef, String>,
    ) -> Result<Self, String> {
        match self {
            Self::Known(reference) => map(reference).map(Self::Known),
            Self::Pending(_) => Ok(self),
        }
    }
}

#[derive(Default)]
pub(super) struct Bindings {
    pub(super) identities: Identities,
    pub(super) skills: BTreeMap<usize, u64>,
    pub(super) births: BTreeMap<usize, Birth>,
    pub(super) summoned_life: BTreeMap<usize, i32>,
    pub(super) landed: BTreeSet<usize>,
    airdrop_energy: BTreeMap<usize, i32>,
    pub(super) exit_recovery: BTreeMap<usize, u32>,
    pub(super) tick: u32,
    pub(super) buff_effects: BTreeMap<usize, Cause>,
    pub(super) deaths: BTreeMap<usize, super::causes::Death>,
    pub(super) terrain_sources: BTreeMap<u64, TerrainSource>,
    oils: BTreeMap<(usize, i64, i64), OilSource>,
    pub(super) shields: BTreeMap<usize, ShieldSource>,
    mines: BTreeMap<usize, (u32, i32)>,
}

impl Bindings {
    /// Buff.Init supplies either an actor or an enclosing effect. Only the
    /// latter is absent from Buff.source. Acid Attack can apply the same row
    /// directly or through its terrain. Buff.Reset leaves the clock and the
    /// periodic cause intact even when this application has a different source.
    pub(super) fn buff_applied(
        &mut self,
        buff: usize,
        reset: bool,
        actor: usize,
        effect: Option<Cause>,
    ) {
        if reset {
            return;
        }
        if let Some(cause) = effect.filter(|_| actor == 0) {
            self.buff_effects.insert(buff, cause);
        } else {
            self.buff_effects.remove(&buff);
        }
    }
}

pub(super) fn level(api: Api, unit: *mut Object) -> Result<u32, String> {
    u32::try_from(invoke_value::<i32>(api, unit, "GetLevel")?)
        .map(|level| level + 1)
        .map_err(|_| "invalid native unit level".to_owned())
}

fn world(team: u32, p: Position) -> QVec3 {
    let scale = if team == 0 {
        FIXED_ONE_RAW
    } else {
        -FIXED_ONE_RAW
    };
    QVec3 {
        x: i64::from(p.x) * scale,
        y: 0,
        z: i64::from(p.y) * scale,
    }
}

fn index(api: Api, manager: *mut Object, object: *mut Object, method: &str) -> Result<i32, String> {
    api.invoke_value(manager, method, &mut [object_argument(object)])
        .map_err(|error| error.to_string())
}

pub(super) fn bind(
    runtime: &Runtime,
    state: &mut CaptureState,
    layout: &Layout,
    initial: &WorldSnapshot,
) -> Result<(), String> {
    let catalog = super::adapter_catalog()?;
    mechcore_document::CompiledCatalog::scope(catalog, || {
        bind_scoped(runtime, state, layout, initial)
    })
}

fn bind_scoped(
    runtime: &Runtime,
    state: &mut CaptureState,
    layout: &Layout,
    initial: &WorldSnapshot,
) -> Result<(), String> {
    let api = runtime.api;
    let players = invoke_object(api, capture_match(runtime), "GetPlayerManager")?;
    let controllers = invoke_object(api, players, "GetPlayerControllers")?;
    for (team, side) in [(0, &layout.blue), (1, &layout.red)] {
        let mut player = None;
        for i in 0..list_count(api, controllers, 32)? {
            let controller = list_item(api, controllers, i)?;
            if invoke_value::<i32>(api, controller, "GetTeamIndex")? == team {
                player = Some(controller);
            }
        }
        let player = player.ok_or("missing deployment team")?;
        let team = u32::try_from(team).map_err(|_| "invalid native team")?;
        formations(api, state, player, team, side)?;
        structures(api, state, player, team, side, initial)?;
        skills(api, state, player, team, side)?;
        standing(runtime, state, player, team, side)?;
    }
    let identities = &mut state.provenance.identities;
    identities.units.sort_unstable_by_key(|u| u.unit_id);
    identities
        .formations
        .sort_unstable_by_key(|f| f.formation_id);
    identities
        .buildings
        .sort_unstable_by_key(|b| b.members.iter().copied().min());
    identities.terrains.sort_unstable_by_key(|t| t.terrain_id);
    if identities.units.len() != state.unit_ids.len()
        || identities.formations.len() != state.formation_ids.len()
    {
        return Err("native deployment and S(0) differ in unit or formation membership".into());
    }
    Ok(())
}

fn formations(
    api: Api,
    state: &mut CaptureState,
    player: *mut Object,
    team_id: u32,
    side: &Side,
) -> Result<(), String> {
    let manager = invoke_object(api, player, "GetUnitManager")?;
    let cards = invoke_object(api, manager, "GetUnits")?;
    for i in 0..list_count(api, cards, 100_000)? {
        let card = list_item(api, cards, i)?;
        let placement_index = index(api, manager, card, "GetUnitIndex")?;
        let placement = side
            .units
            .iter()
            .find(|u| u.index == placement_index)
            .ok_or("unknown deployment index")?;
        let unit_type_id = u32::try_from(invoke_value::<i32>(api, card, "GetID")?)
            .map_err(|_| "invalid deployment type")?;
        let formation = invoke_object(api, card, "GetMechTeam")?;
        let formation_id = *state
            .formation_ids
            .get(&(formation as usize))
            .ok_or("deployed MechTeam missing at S(0)")?;
        let level = level(api, card)?;
        let list = invoke_object(api, formation, "GetMeches")?;
        let mut members = Vec::new();
        for slot in 0..list_count(api, list, 100_000)? {
            let unit = list_item(api, list, slot)?;
            if index(api, formation, unit, "GetMechIndex")? != slot {
                return Err("MechTeam slot disagrees with GetMechIndex".into());
            }
            let unit_id = *state
                .unit_ids
                .get(&(unit as usize))
                .ok_or("deployment member missing at S(0)")?;
            members.push(unit_id);
            state.provenance.identities.units.push(UnitIdentity {
                initial_max_life: None,
                level,
                original_team_id: team_id,
                unit_id,
                unit_type_id,
                origin: UnitOrigin::Deployed { formation_id },
            });
        }
        state
            .provenance
            .identities
            .formations
            .push(FormationIdentity {
                formation_id,
                level,
                members,
                name: placement.type_name.clone(),
                placement_index,
                team_id,
                unit_type_id,
            });
    }
    Ok(())
}

fn structures(
    api: Api,
    state: &mut CaptureState,
    player: *mut Object,
    team_id: u32,
    side: &Side,
    initial: &WorldSnapshot,
) -> Result<(), String> {
    let building = |ptr: usize| {
        let id = *state
            .building_ids
            .get(&ptr)
            .ok_or("unknown deployment building")?;
        initial
            .buildings
            .iter()
            .find(|b| b.building_id == id && b.team_id == team_id)
            .ok_or("building absent at S(0)")
    };
    let manager = invoke_object(api, player, "GetConstructionManager")?;
    let elements = invoke_object(api, manager, "GetConstructionElements")?;
    for i in 0..list_count(api, elements, 10_000)? {
        let element = list_item(api, elements, i)?;
        let construction_index = index(api, manager, element, "GetConstructionIndex")?;
        let placement = side
            .constructions
            .iter()
            .find(|c| c.index == construction_index)
            .ok_or("unknown construction index")?;
        let children = invoke_object(api, element, "GetFightConstructions")?;
        let mut group = BTreeMap::new();
        for j in 0..list_count(api, children, 10_000)? {
            let child = list_item(api, children, j)?;
            let slot = invoke_value::<i32>(api, child, "GetConstructionChildIndex")?;
            if group.insert(slot, building(child as usize)?).is_some() {
                return Err("duplicate construction child index".into());
            }
        }
        let building_type_id = group
            .values()
            .next()
            .ok_or("empty construction")?
            .building_type_id;
        let members: Vec<_> = group.values().map(|b| b.building_id).collect();
        let recorder_id = *members.iter().min().ok_or("empty construction")?;
        state
            .provenance
            .identities
            .buildings
            .push(BuildingIdentity {
                building_type_id,
                kind: BuildingKind::Construction {
                    construction_index,
                    recorder_id,
                },
                members,
                name: placement.type_name.clone(),
                team_id,
            });
    }
    for (ptr, contraption_index) in read_contraption_record_indices(api, player)? {
        let Some(placement) = side
            .contraptions
            .iter()
            .find(|c| c.index == contraption_index)
        else {
            continue;
        };
        match placement.type_name.as_str() {
            "interceptor" => {
                let ptr = invoke_object(api, ptr as *mut Object, "get_Building")?;
                let b = building(ptr as usize)?;
                state
                    .provenance
                    .identities
                    .buildings
                    .push(BuildingIdentity {
                        building_type_id: b.building_type_id,
                        kind: BuildingKind::Interceptor { contraption_index },
                        members: vec![b.building_id],
                        name: placement.type_name.clone(),
                        team_id,
                    });
            }
            "missile" => {
                state
                    .provenance
                    .mines
                    .insert(ptr, (team_id, contraption_index));
            }
            "shield" => {
                state.provenance.shields.insert(
                    ptr,
                    ShieldSource::Bound(ShieldOrigin::Contraption { contraption_index }),
                );
            }
            _ => return Err("unrecognized contraption".into()),
        }
    }
    towers(state, team_id, initial);
    Ok(())
}

fn towers(state: &mut CaptureState, team_id: u32, initial: &WorldSnapshot) {
    for b in initial.buildings.iter().filter(|b| b.team_id == team_id) {
        let name = match b.building_type_id {
            1 => "energy_tower",
            2 => "research_center",
            _ => continue,
        };
        state
            .provenance
            .identities
            .buildings
            .push(BuildingIdentity {
                building_type_id: b.building_type_id,
                kind: BuildingKind::Tower,
                members: vec![b.building_id],
                name: name.to_owned(),
                team_id,
            });
    }
}

fn skills(
    api: Api,
    state: &mut CaptureState,
    player: *mut Object,
    team_id: u32,
    side: &Side,
) -> Result<(), String> {
    let mut releases = read_native_battle_skills(api, player, team_id as usize)?.into_iter();
    for (ordinal, entry) in side.battle_skills.iter().enumerate() {
        let BattleSkillEntry::Release(release) = entry else {
            continue;
        };
        let (pointer, skill_type_id, native) =
            releases.next().ok_or("missing native skill release")?;
        if &native != release {
            return Err("native skill release order changed during deployment".into());
        }
        let skill_id = state.provenance.identities.skills.len() as u64 + 1;
        state.provenance.skills.insert(pointer, skill_id);
        state
            .object_teams
            .insert(ObjectRef::new(ObjectKind::BattleSkill, skill_id), team_id);
        state.provenance.identities.skills.push(SkillIdentity {
            layout_ordinal: u32::try_from(ordinal).map_err(|_| "skill ordinal overflow")?,
            name: native.type_name,
            positions: native
                .positions
                .into_iter()
                .map(|p| world(team_id, p))
                .collect(),
            skill_id,
            skill_type_id,
            team_id,
            trigger_tick: None,
        });
    }
    Ok(())
}

fn standing(
    runtime: &Runtime,
    state: &mut CaptureState,
    player: *mut Object,
    team_id: u32,
    side: &Side,
) -> Result<(), String> {
    let api = runtime.api;
    let mut oil_origins = BTreeMap::new();
    let mut used = BTreeSet::new();
    if state
        .terrain_last_states
        .values()
        .any(|t| t.team_id == Some(team_id))
    {
        let system = super::find_match_module(
            api,
            runtime.current_fight(),
            "GameRiver.Fight",
            "RangeItemSystem",
        )?;
        // The start point alone does not identify the area. Match both
        // normalized endpoints and every surviving grid to its provider.
        for (provider, area) in
            super::read_native_standing_oil(api, player, system, team_id as usize, &state.metadata)?
        {
            let ordinal = side
                .battle_skills
                .iter()
                .enumerate()
                .find_map(|(n, entry)| match entry {
                    BattleSkillEntry::Standing(Standing::Oil(candidate))
                        if *candidate == area && !used.contains(&n) =>
                    {
                        Some(n)
                    }
                    _ => None,
                })
                .ok_or("standing oil has no layout entry")?;
            used.insert(ordinal);
            oil_origins.insert(
                provider,
                u32::try_from(ordinal).map_err(|_| "oil ordinal overflow")?,
            );
        }
    }
    for (&pointer, terrain) in &state.terrain_last_states {
        if terrain.team_id != Some(team_id) {
            continue;
        }
        let item = pointer as *mut Object;
        let provider = invoke_object(api, item, "GetProvider")? as usize;
        let sub_index = u32::try_from(invoke_value::<i32>(api, item, "get_Index")?)
            .map_err(|_| "invalid oil point")?;
        let layout_ordinal = *oil_origins
            .get(&provider)
            .ok_or("standing oil provider has no layout entry")?;
        state.provenance.oils.insert(
            (provider, terrain.position.x, terrain.position.z),
            OilSource::Known(OilOrigin::StandingOil {
                team_id,
                layout_ordinal,
                sub_index,
            }),
        );
        state.provenance.identities.terrains.push(TerrainIdentity {
            origin: TerrainOrigin::StandingOil {
                layout_ordinal,
                sub_index,
            },
            team_id: Some(team_id),
            terrain_id: terrain.terrain_id,
            terrain_type: terrain.terrain_type,
        });
    }
    let mut shields: Vec<_> = state.shield_last_states.iter().collect();
    shields.sort_unstable_by_key(|(_, shield)| shield.shield_id);
    for (&pointer, shield) in shields {
        if shield.team_id != team_id || shield.source_kind != ShieldSourceKind::CommanderSkill {
            continue;
        }
        let ordinal = side
            .battle_skills
            .iter()
            .enumerate()
            .find_map(|(n, entry)| match entry {
                BattleSkillEntry::Standing(Standing::Shield { position })
                    if world(team_id, *position) == shield.position && !used.contains(&n) =>
                {
                    Some(n)
                }
                _ => None,
            })
            .ok_or("standing shield has no layout entry")?;
        used.insert(ordinal);
        state.provenance.shields.insert(
            pointer,
            ShieldSource::Bound(ShieldOrigin::CommanderSkill {
                layout_ordinal: Some(
                    u32::try_from(ordinal).map_err(|_| "shield ordinal overflow")?,
                ),
                skill_id: None,
            }),
        );
    }
    Ok(())
}

pub(super) fn order_units(
    state: &CaptureState,
    units: &mut [RawUnit],
    initial: bool,
) -> Result<(), String> {
    let created: BTreeMap<_, _> = state
        .traces
        .iter()
        .enumerate()
        .filter_map(|(ordinal, trace)| match trace {
            NativeTrace::UnitCreated { unit, .. } => Some((*unit, ordinal)),
            _ => None,
        })
        .collect();
    let key = |unit: &RawUnit| {
        (
            unit.state.team_id,
            unit.state.position.z,
            unit.state.position.x,
        )
    };
    units.sort_by_key(|unit| (key(unit), created.get(&unit.pointer).copied()));
    if initial && units.windows(2).any(|pair| key(&pair[0]) == key(&pair[1])) {
        return Err("two initial same-team units have equal world coordinates".into());
    }
    if !initial
        && units.iter().any(|unit| {
            !state.unit_ids.contains_key(&unit.pointer) && !created.contains_key(&unit.pointer)
        })
    {
        return Err("a new live unit has no unit_created boundary".into());
    }
    Ok(())
}

pub(super) fn births(state: &mut CaptureState) -> Result<(), String> {
    let mut created = Vec::new();
    for trace in &state.traces {
        if let NativeTrace::UnitCreated {
            unit,
            team_id,
            unit_type_id,
            level,
            origin,
            ..
        } = *trace
        {
            let id = if let Some(&id) = state.unit_ids.get(&unit) {
                id
            } else {
                let id = allocate(&mut state.next_unit_id, "unit")?;
                state.unit_ids.insert(unit, id);
                id
            };
            state.original_unit_teams.insert(unit, team_id);
            state
                .object_teams
                .entry(ObjectRef::new(ObjectKind::Unit, id))
                .or_insert(team_id);
            let initial_max_life = state.provenance.summoned_life.remove(&unit);
            created.push((id, team_id, unit_type_id, level, origin, initial_max_life));
        }
    }
    created.sort_unstable_by_key(|entry| entry.0);
    for (unit_id, original_team_id, unit_type_id, level, birth, initial_max_life) in created {
        let origin = match birth {
            Birth::Summon(skill_id) => UnitOrigin::Summon { skill_id },
            Birth::Produced { parent, cause } => UnitOrigin::Produced {
                parent_unit_id: *state
                    .unit_ids
                    .get(&parent)
                    .ok_or("production parent has no unit ID")?,
                cause,
            },
        };
        state.provenance.identities.units.push(UnitIdentity {
            initial_max_life,
            unit_id,
            original_team_id,
            unit_type_id,
            level,
            origin,
        });
    }
    Ok(())
}

/// An airdrop can enter combat much later than `CreateMech`. The unit
/// already has its deployment modifiers when `PerformAirDropDamage` starts.
pub(super) fn summon_landed(
    state: &mut CaptureState,
    pointer: usize,
    maximum: i32,
) -> Result<(), String> {
    if let Some(pending) = state.provenance.summoned_life.get_mut(&pointer) {
        *pending = maximum;
    } else {
        let id = *state
            .unit_ids
            .get(&pointer)
            .ok_or("landing unit missing from identities")?;
        let identity = unit_identity(state, id)?;
        if identity.initial_max_life.is_some() {
            identity.initial_max_life = Some(maximum);
        }
    }
    Ok(())
}

fn unit_identity(state: &mut CaptureState, id: u64) -> Result<&mut UnitIdentity, String> {
    let index = usize::try_from(id - 1).map_err(|_| "unit index overflow")?;
    state
        .provenance
        .identities
        .units
        .get_mut(index)
        .filter(|identity| identity.unit_id == id)
        .ok_or_else(|| "sampled unit missing from identities".to_owned())
}

/// Keep the original maximum only for a summon with no serialized live row.
/// A support unit can join the actor list several ticks after creation.
pub(super) fn sampled_units(
    state: &mut CaptureState,
    units: &[super::LiveUnitState],
) -> Result<(), String> {
    for unit in units {
        unit_identity(state, unit.unit_id)?.initial_max_life = None;
    }
    Ok(())
}

pub(super) fn missile(
    api: Api,
    state: &mut CaptureState,
    projectile: *mut Object,
    projectile_id: u64,
) -> Result<(), String> {
    let mine = invoke_object(api, projectile, "GetDataSource")?;
    let &(team_id, contraption_index) = state
        .provenance
        .mines
        .get(&(mine as usize))
        .ok_or("ownerless projectile has no deployed mine")?;
    state.object_teams.insert(
        ObjectRef::new(ObjectKind::Projectile, projectile_id),
        team_id,
    );
    state.provenance.identities.missiles.push(MissileIdentity {
        projectile_id,
        team_id,
        contraption_index,
    });
    Ok(())
}

pub(super) fn shield_recovery(api: Api, data: *mut Object) -> Result<Option<u32>, String> {
    if invoke_value::<i32>(api, data, "GetRecoverInterval")? == 0 {
        return Ok(None);
    }
    let raw = buff_field::<i32>(api, data, "recoverTick")?;
    if raw == 0 {
        return Ok(None);
    }
    Ok(Some(
        u32::try_from(raw / 100).map_err(|_| "invalid shield recovery tick")?,
    ))
}

#[derive(Clone, Copy)]
pub(super) enum ShieldSource {
    Bound(ShieldOrigin),
    Temporary(usize),
    Advanced(usize),
}

pub(super) fn witness_shield(
    api: Api,
    state: &mut CaptureState,
    shield: *mut Object,
    data: *mut Object,
    kind: ShieldSourceKind,
) -> Result<(), String> {
    let source = match kind {
        ShieldSourceKind::Contraption => return Err("unexpected combat contraption".into()),
        ShieldSourceKind::CommanderSkill => {
            let id = state
                .provenance
                .skills
                .get(&(data as usize))
                .copied()
                .or_else(super::causes::active_skill)
                .ok_or("commander shield has no release")?;
            state
                .provenance
                .airdrop_energy
                .insert(shield as usize, invoke_value(api, shield, "GetMaxEnergy")?);
            ShieldSource::Bound(ShieldOrigin::CommanderSkill {
                skill_id: Some(id),
                layout_ordinal: None,
            })
        }
        ShieldSourceKind::OwnerAdvanced => {
            ShieldSource::Advanced(invoke_object(api, shield, "GetOwner")? as usize)
        }
        ShieldSourceKind::SpawnedTemporary => {
            ShieldSource::Temporary(buff_field::<*mut Object>(api, data, "skillOwner")? as usize)
        }
    };
    state.provenance.shields.insert(shield as usize, source);
    Ok(())
}

pub(super) fn shields(state: &mut CaptureState) -> Result<(), String> {
    let mut pending = Vec::new();
    for (&pointer, &shield_id) in &state.shield_ids {
        if shield_id <= state.provenance.identities.shields.len() as u64 {
            continue;
        }
        let team_id = *state
            .object_teams
            .get(&ObjectRef::new(ObjectKind::Shield, shield_id))
            .ok_or("shield has no team")?;
        let source = match state.provenance.shields.get(&pointer) {
            Some(ShieldSource::Bound(origin)) => *origin,
            Some(ShieldSource::Temporary(owner)) => ShieldOrigin::SpawnedTemporary {
                owner: Cause::Pending(*owner).resolve(state)?,
            },
            Some(ShieldSource::Advanced(owner)) => ShieldOrigin::OwnerAdvanced {
                owner: Cause::Pending(*owner).resolve(state)?,
            },
            None => {
                let shield = state
                    .shield_last_states
                    .get(&pointer)
                    .ok_or("missing initial shield")?;
                if shield.source_kind != ShieldSourceKind::OwnerAdvanced {
                    return Err("unbound initial shield".into());
                }
                ShieldOrigin::OwnerAdvanced {
                    owner: shield.owner.ok_or("carried shield has no owner")?,
                }
            }
        };
        // A deployed shield can disappear before S(1). An airdrop can
        // arrive and break in one update. Neither has a serialized row.
        let airdrop = state.provenance.airdrop_energy.remove(&pointer);
        let initial_max_energy = if state.retired_shield_pointers.contains(&pointer)
            && matches!(
                source,
                ShieldOrigin::Contraption { .. } | ShieldOrigin::CommanderSkill { .. }
            ) {
            Some(
                airdrop
                    .or_else(|| {
                        state
                            .shield_last_states
                            .get(&pointer)
                            .map(|s| s.energy.maximum)
                    })
                    .ok_or("unobserved shield has no initial maximum")?,
            )
        } else {
            None
        };
        pending.push(ShieldIdentity {
            initial_max_energy,
            shield_id,
            team_id,
            source,
        });
    }
    pending.sort_unstable_by_key(|s| s.shield_id);
    state.provenance.identities.shields.extend(pending);
    Ok(())
}

#[derive(Clone, Copy)]
pub(super) enum OilSource {
    Known(OilOrigin),
    Pending { by: Cause, sub_index: u32 },
}

#[derive(Clone, Copy)]
pub(super) enum TerrainSource {
    Direct { by: Cause, sub_index: u32 },
    Ignited { by: Cause, oil: OilSource },
}

fn resolve_direct_origin(owner: ObjectRef, sub_index: u32) -> Result<TerrainOrigin, String> {
    match owner.kind {
        ObjectKind::BattleSkill => Ok(TerrainOrigin::BattleSkill {
            skill_id: owner.id,
            sub_index,
        }),
        ObjectKind::Unit => Ok(TerrainOrigin::Unit { owner }),
        _ => Err("invalid terrain creator".into()),
    }
}

fn resolve_oil_origin(owner: ObjectRef, sub_index: u32) -> Result<OilOrigin, String> {
    match owner.kind {
        ObjectKind::BattleSkill => Ok(OilOrigin::BattleSkill {
            skill_id: owner.id,
            sub_index,
        }),
        ObjectKind::Unit => Ok(OilOrigin::Unit { owner }),
        _ => Err("invalid oil creator".into()),
    }
}

pub(super) fn terrain_birth(
    api: Api,
    capture: &mut CaptureState,
    item: *mut Object,
    source: Option<Cause>,
) -> Result<(), String> {
    let pointer = item as usize;
    if !capture.live_terrain_pointers.insert(pointer) {
        return Err(format!("RangeItem at 0x{pointer:x} already live on birth"));
    }
    let provider = invoke_object(api, item, "GetProvider")? as usize;
    let position = super::vec3(invoke_value::<super::FixedVec3>(api, item, "GetPosition")?);
    let key = (provider, position.x, position.z);
    let sub_index = u32::try_from(invoke_value::<i32>(api, item, "get_Index")?)
        .map_err(|_| "invalid terrain index")?;
    let kind = super::decode_terrain_type(invoke_value(api, item, "GetRangeItemType")?)?;
    let team_controller = api
        .invoke(item, "GetTeamController", &mut [])
        .map_err(|error| format!("terrain GetTeamController: {error}"))?;
    let team_id = if team_controller.is_null() {
        None
    } else {
        let native = invoke_value::<i32>(api, team_controller, "GetTeamIndex")
            .map_err(|error| format!("terrain GetTeamIndex: {error}"))?;
        Some(u32::try_from(native).map_err(|_| format!("invalid terrain team index {native}"))?)
    };
    let radius = invoke_value::<super::FixedPoint>(api, item, "GetRange")
        .map_err(|error| format!("terrain GetRange: {error}"))?
        .raw;
    let by = source
        .or_else(|| {
            capture
                .provenance
                .skills
                .get(&provider)
                .map(|id| Cause::Known(ObjectRef::new(ObjectKind::BattleSkill, *id)))
        })
        .ok_or_else(|| format!("unbound terrain source for {kind:?}"))?;
    let source = if kind == TerrainType::Fire
        && invoke_value::<bool>(api, item, "IsConvertFromOtherType")?
    {
        let oil = capture
            .provenance
            .oils
            .remove(&key)
            .ok_or("converted fire has no originating oil")?;
        TerrainSource::Ignited { by, oil }
    } else {
        if kind == TerrainType::Oil {
            capture
                .provenance
                .oils
                .insert(key, OilSource::Pending { by, sub_index });
        }
        TerrainSource::Direct { by, sub_index }
    };
    let terrain_id = allocate(&mut capture.next_terrain_id, "terrain")?;
    capture.terrain_ids.insert(pointer, terrain_id);
    if let Some(team_id) = team_id {
        capture
            .object_teams
            .insert(ObjectRef::new(ObjectKind::Terrain, terrain_id), team_id);
    }
    capture
        .provenance
        .terrain_sources
        .insert(terrain_id, source);
    capture.terrain_births.push(super::TerrainBirth {
        terrain_id,
        team_id,
        terrain_type: kind,
        position,
        radius,
    });
    Ok(())
}

pub(super) fn terrains(
    state: &mut CaptureState,
    births: &[super::TerrainBirth],
) -> Result<(), String> {
    for birth in births {
        let source = state
            .provenance
            .terrain_sources
            .remove(&birth.terrain_id)
            .ok_or("missing terrain creation boundary")?;
        let origin = match source {
            TerrainSource::Direct { by, sub_index } => {
                resolve_direct_origin(by.resolve(state)?, sub_index)?
            }
            TerrainSource::Ignited { by, oil } => {
                let oil_origin = match oil {
                    OilSource::Known(origin) => origin,
                    OilSource::Pending { by, sub_index } => {
                        resolve_oil_origin(by.resolve(state)?, sub_index)?
                    }
                };
                TerrainOrigin::IgnitedOil {
                    ignited_by: by.resolve(state)?,
                    oil_origin,
                }
            }
        };
        state.provenance.identities.terrains.push(TerrainIdentity {
            origin,
            team_id: birth.team_id,
            terrain_id: birth.terrain_id,
            terrain_type: birth.terrain_type,
        });
    }
    // Resolve pending oil providers before a creator unit pointer can be reused.
    let mut oils = std::mem::take(&mut state.provenance.oils);
    for oil in oils.values_mut() {
        if let OilSource::Pending { by, sub_index } = *oil {
            *oil = OilSource::Known(resolve_oil_origin(by.resolve(state)?, sub_index)?);
        }
    }
    state.provenance.oils = oils;
    // Keep the initializing effect even if its terrain later disappears
    // and the pointer is recycled before the next periodic hit.
    let mut effects = std::mem::take(&mut state.provenance.buff_effects);
    for cause in effects.values_mut() {
        if matches!(*cause, Cause::Pending(_)) {
            *cause = Cause::Known(cause.resolve(state)?);
        }
    }
    state.provenance.buff_effects = effects;
    Ok(())
}

pub(super) fn terrain_event_source(state: &CaptureState, id: u64) -> Result<ObjectRef, String> {
    match state
        .provenance
        .identities
        .terrains
        .iter()
        .find(|t| t.terrain_id == id)
        .ok_or("missing terrain identity")?
        .origin
    {
        TerrainOrigin::Unit { owner } => Ok(owner),
        TerrainOrigin::IgnitedOil { ignited_by, .. } => Ok(ignited_by),
        TerrainOrigin::BattleSkill { skill_id, .. } => {
            Ok(ObjectRef::new(ObjectKind::BattleSkill, skill_id))
        }
        TerrainOrigin::StandingOil { .. } => Err("standing oil created during combat".into()),
    }
}

pub(super) fn shield_event_source(state: &CaptureState, id: u64) -> Result<ObjectRef, String> {
    match state
        .provenance
        .identities
        .shields
        .iter()
        .find(|s| s.shield_id == id)
        .ok_or("missing shield identity")?
        .source
    {
        ShieldOrigin::OwnerAdvanced { owner } | ShieldOrigin::SpawnedTemporary { owner } => {
            Ok(owner)
        }
        ShieldOrigin::CommanderSkill {
            skill_id: Some(id), ..
        } => Ok(ObjectRef::new(ObjectKind::BattleSkill, id)),
        _ => Err("deployed shield created during combat".into()),
    }
}

pub(super) fn birth_source(state: &CaptureState, id: u64) -> Result<ObjectRef, String> {
    match state
        .provenance
        .identities
        .units
        .iter()
        .find(|u| u.unit_id == id)
        .ok_or("missing birth identity")?
        .origin
    {
        UnitOrigin::Produced { parent_unit_id, .. } => {
            Ok(ObjectRef::new(ObjectKind::Unit, parent_unit_id))
        }
        UnitOrigin::Summon { skill_id } => Ok(ObjectRef::new(ObjectKind::BattleSkill, skill_id)),
        UnitOrigin::Deployed { .. } => Err("deployment unit created during combat".into()),
    }
}
