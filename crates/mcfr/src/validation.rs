//! Cross-checks for facts that live in more than one recording member.
//! The checks do not compute any content hashes.

use crate::{
    BuildingKind, Error, EventPayload, Identities, Meta, ObjectKind, ObjectRef, OilOrigin,
    RecorderKind, Result, ShieldOrigin, ShieldSourceKind, TerrainOrigin, TerrainType,
    TransitionEvents, UnitOrigin, WorldSnapshot,
    scene::{self, ContraptionRole},
};
use mechcore_document::{
    BattleSkillEntry, CompiledCatalog, ContraptionPlacement, Layout, Side, Standing,
};
use std::collections::{BTreeMap, BTreeSet};

fn row<'a, T>(rows: &'a [T], id: u64, name: &str) -> Result<&'a T> {
    id.checked_sub(1)
        .and_then(|n| usize::try_from(n).ok())
        .and_then(|i| rows.get(i))
        .ok_or_else(|| Error::invalid(format!("unknown {name} ID {id}")))
}

fn side(layout: &Layout, team: u32) -> Result<&Side> {
    match team {
        0 => layout.blue().map_err(Error::invalid),
        1 => layout.red().map_err(Error::invalid),
        _ => Err(Error::invalid(format!("unknown team {team}"))),
    }
}

fn sequential(ids: impl Iterator<Item = u64>, name: &str) -> Result<()> {
    for (id, expected) in ids.zip(1_u64..) {
        if id != expected {
            return Err(Error::invalid(format!(
                "{name} expected ID {expected}, found {id}"
            )));
        }
    }
    Ok(())
}

fn check_device<'a>(
    catalog: Option<&CompiledCatalog>,
    layout: &'a Layout,
    team: u32,
    index: i32,
    role: ContraptionRole,
) -> Result<&'a ContraptionPlacement> {
    let contraption = side(layout, team)?
        .contraptions
        .iter()
        .find(|c| c.index == index)
        .ok_or_else(|| {
            Error::invalid(format!("unknown team {team} {role:?} contraption {index}"))
        })?;
    if catalog.is_some_and(|c| scene::contraption_role(c, &contraption.type_name) != Some(role)) {
        return Err(Error::invalid(format!(
            "unknown team {team} {role:?} contraption {index}"
        )));
    }
    Ok(contraption)
}

fn release(layout: &Layout, team: u32, ordinal: u32) -> Result<&BattleSkillEntry> {
    side(layout, team)?
        .tactics
        .get(ordinal as usize)
        .ok_or_else(|| Error::invalid("battle skill ordinal is out of range"))
}

pub(crate) fn validate_identities(
    identities: &Identities,
    catalog: Option<&CompiledCatalog>,
    layout: &Layout,
    meta: &Meta,
) -> Result<()> {
    IdentitiesValidator(identities).validate(catalog, layout, meta)
}

struct IdentitiesValidator<'a>(&'a Identities);

impl std::ops::Deref for IdentitiesValidator<'_> {
    type Target = Identities;

    fn deref(&self) -> &Self::Target {
        self.0
    }
}

impl IdentitiesValidator<'_> {
    fn validate(
        &self,
        catalog: Option<&CompiledCatalog>,
        layout: &Layout,
        meta: &Meta,
    ) -> Result<()> {
        if let Some(catalog) = catalog {
            catalog
                .require_build(Some(&layout.game_build))
                .map_err(Error::invalid)?;
        }
        self.check_deployments(catalog, layout, meta)?;
        self.check_skills(catalog, layout, meta)?;
        self.check_buildings(catalog, layout)?;
        self.check_devices(catalog, layout, meta)?;
        self.check_terrains(catalog, layout)
    }

    fn check_deployments(
        &self,
        catalog: Option<&CompiledCatalog>,
        layout: &Layout,
        meta: &Meta,
    ) -> Result<()> {
        sequential(self.units.iter().map(|u| u.unit_id), "unit")?;
        sequential(self.formations.iter().map(|f| f.formation_id), "formation")?;
        let blue = layout.blue().map_err(Error::invalid)?;
        let red = layout.red().map_err(Error::invalid)?;
        if self.formations.len() != blue.units.len() + red.units.len()
            || self
                .formations
                .iter()
                .map(|f| (f.formation_id, f.team_id))
                .ne(meta
                    .settlement
                    .formations
                    .iter()
                    .map(|f| (f.formation_id, f.team_id)))
        {
            return Err(Error::invalid(
                "formation identities disagree with layout or settlement",
            ));
        }
        let mut members = BTreeSet::new();
        let mut slots = BTreeSet::new();
        for f in &self.formations {
            let placement = side(layout, f.team_id)?
                .units
                .iter()
                .find(|u| u.index == f.placement_index)
                .ok_or_else(|| Error::invalid("missing formation placement"))?;
            if !slots.insert((f.team_id, f.placement_index))
                || f.members.is_empty()
                || f.name != placement.type_name
                || u32::try_from(placement.level.unwrap_or(1)).ok() != Some(f.level)
                || catalog.is_some_and(|c| {
                    c.any_unit_name_from_id(f.unit_type_id) != Some(f.name.as_str())
                })
            {
                return Err(Error::invalid(format!(
                    "formation {} disagrees with its placement",
                    f.formation_id
                )));
            }
            for &id in &f.members {
                let u = row(&self.units, id, "formation member")?;
                if !members.insert(id)
                    || (u.original_team_id, u.level, u.unit_type_id)
                        != (f.team_id, f.level, f.unit_type_id)
                    || u.origin
                        != (UnitOrigin::Deployed {
                            formation_id: f.formation_id,
                        })
                {
                    return Err(Error::invalid(format!(
                        "invalid member {id} of formation {}",
                        f.formation_id
                    )));
                }
            }
        }
        sequential(members.iter().copied(), "deployed unit")?;
        let mut formations = BTreeSet::new();
        let mut team = 0;
        for u in &self.units {
            side(layout, u.original_team_id)?;
            if u.level == 0 || u.unit_type_id == 0 {
                return Err(Error::invalid("unit level and type must be positive"));
            }
            match u.origin {
                UnitOrigin::Deployed { formation_id } => {
                    if !members.contains(&u.unit_id)
                        || u.original_team_id < team
                        || (formations.insert(formation_id)
                            && formation_id != formations.len() as u64)
                    {
                        return Err(Error::invalid(
                            "invalid deployed unit or first formation order",
                        ));
                    }
                    team = u.original_team_id;
                }
                UnitOrigin::Summon { skill_id } => {
                    if row(&self.skills, skill_id, "summoning skill")?.team_id != u.original_team_id
                    {
                        return Err(Error::invalid("summon and skill teams differ"));
                    }
                }
                UnitOrigin::Produced { parent_unit_id, .. } => {
                    row(&self.units, parent_unit_id, "parent unit")?;
                    if parent_unit_id == u.unit_id {
                        return Err(Error::invalid("unit is its own parent"));
                    }
                }
            }
        }
        Ok(())
    }

    fn check_skills(
        &self,
        catalog: Option<&CompiledCatalog>,
        layout: &Layout,
        meta: &Meta,
    ) -> Result<()> {
        sequential(self.skills.iter().map(|s| s.skill_id), "battle skill")?;
        let mut skills = self.skills.iter();
        let blue = layout.blue().map_err(Error::invalid)?;
        let red = layout.red().map_err(Error::invalid)?;
        for (team_id, side) in [(0, blue), (1, red)] {
            for (ordinal, entry) in side.tactics.iter().enumerate() {
                let BattleSkillEntry::Release(r) = entry else {
                    continue;
                };
                let skill = skills
                    .next()
                    .ok_or_else(|| Error::invalid("missing battle skill identity"))?;
                if skill.team_id != team_id
                    || skill.layout_ordinal as usize != ordinal
                    || skill.name != r.type_name
                    || catalog.is_some_and(|c| {
                        c.battle_skill_id(&skill.name)
                            .and_then(|id| u32::try_from(id).ok())
                            != Some(skill.skill_type_id)
                    })
                    || skill
                        .positions
                        .iter()
                        .copied()
                        .ne(r.positions.iter().map(|p| {
                            let sign = if team_id == 0 { 1 } else { -1 };
                            crate::QVec3 {
                                x: (sign * i64::from(p.x)) << 32,
                                y: 0,
                                z: (sign * i64::from(p.y)) << 32,
                            }
                        }))
                    || skill.trigger_tick.is_some_and(|t| {
                        t == 0
                            || t > meta.tick_count
                            || catalog.is_some_and(|c| scene::is_waypoint_skill(c, &skill.name))
                    })
                {
                    return Err(Error::invalid(format!(
                        "battle skill {} disagrees with its release",
                        skill.skill_id
                    )));
                }
            }
        }
        if skills.next().is_some() {
            return Err(Error::invalid("unexpected battle skill identity"));
        }
        Ok(())
    }

    fn check_buildings(&self, catalog: Option<&CompiledCatalog>, layout: &Layout) -> Result<()> {
        let mut ids = BTreeSet::new();
        let mut previous = 0;
        let mut slots = BTreeSet::new();
        for b in &self.buildings {
            let s = side(layout, b.team_id)?;
            let minimum = b
                .members
                .iter()
                .copied()
                .min()
                .ok_or_else(|| Error::invalid("empty building group"))?;
            if minimum <= previous || b.members.iter().any(|id| !ids.insert(*id)) {
                return Err(Error::invalid("duplicate or unordered building identity"));
            }
            previous = minimum;
            let valid = match b.kind {
                BuildingKind::Tower => {
                    b.members.len() == 1
                        && !b.name.is_empty()
                        && catalog.is_none_or(|c| c.is_tower_structure(&b.name))
                        && slots.insert((
                            b.team_id,
                            b.name.as_str(),
                            i32::try_from(minimum).unwrap_or(-1),
                        ))
                }
                BuildingKind::Construction {
                    construction_index,
                    recorder_id,
                } => {
                    recorder_id == minimum
                        && s.constructions
                            .iter()
                            .any(|c| c.type_name == b.name && c.index == construction_index)
                        && slots.insert((b.team_id, b.name.as_str(), construction_index))
                        && catalog.is_none_or(|c| {
                            c.construction_segment_count(&b.name)
                                .is_some_and(|n| n as usize == b.members.len())
                        })
                }
                BuildingKind::Interceptor { contraption_index } => {
                    let contraption = check_device(
                        catalog,
                        layout,
                        b.team_id,
                        contraption_index,
                        ContraptionRole::Interceptor,
                    )?;
                    b.members.len() == 1
                        && b.name == contraption.type_name
                        && slots.insert((b.team_id, b.name.as_str(), contraption_index))
                }
            };
            if !valid {
                return Err(Error::invalid(format!(
                    "invalid building group starting at {minimum}"
                )));
            }
        }
        sequential(ids.into_iter(), "building")
    }

    fn check_devices(
        &self,
        catalog: Option<&CompiledCatalog>,
        layout: &Layout,
        meta: &Meta,
    ) -> Result<()> {
        let mut last = 0;
        let mut devices = BTreeSet::new();
        for missile in &self.missiles {
            if missile.projectile_id <= last
                || !devices.insert((missile.team_id, missile.contraption_index))
            {
                return Err(Error::invalid("duplicate or unordered missile identity"));
            }
            last = missile.projectile_id;
            check_device(
                catalog,
                layout,
                missile.team_id,
                missile.contraption_index,
                ContraptionRole::Missile,
            )?;
            // A fired missile is spent. The converse does not hold: a mine
            // can also be cleared without firing.
            if meta.settlement.teams[missile.team_id as usize]
                .retained_contraptions
                .binary_search(&missile.contraption_index)
                .is_ok()
            {
                return Err(Error::invalid(format!(
                    "fired missile {} is retained at settlement",
                    missile.projectile_id
                )));
            }
        }
        sequential(self.shields.iter().map(|s| s.shield_id), "shield")?;
        for s in &self.shields {
            side(layout, s.team_id)?;
            let valid = match s.source {
                ShieldOrigin::Contraption { contraption_index } => {
                    check_device(
                        catalog,
                        layout,
                        s.team_id,
                        contraption_index,
                        ContraptionRole::Shield,
                    )?;
                    devices.insert((s.team_id, contraption_index))
                }
                ShieldOrigin::CommanderSkill {
                    skill_id: Some(id),
                    layout_ordinal: None,
                } => {
                    let skill = row(&self.skills, id, "shield skill")?;
                    skill.team_id == s.team_id
                        && catalog.is_none_or(|c| scene::is_standing_shield_skill(c, &skill.name))
                }
                ShieldOrigin::CommanderSkill {
                    skill_id: None,
                    layout_ordinal: Some(ordinal),
                } => match release(layout, s.team_id, ordinal)? {
                    BattleSkillEntry::Standing(entry)
                        if matches!(entry.standing, Standing::Shield { .. }) =>
                    {
                        catalog.is_none_or(|c| scene::is_standing_shield_skill(c, &entry.type_name))
                    }
                    _ => false,
                },
                ShieldOrigin::CommanderSkill { .. } => false,
                ShieldOrigin::OwnerAdvanced { owner }
                | ShieldOrigin::SpawnedTemporary { owner } => {
                    owner.kind == ObjectKind::Unit
                        && row(&self.units, owner.id, "shield owner").is_ok()
                }
            };
            if !valid {
                return Err(Error::invalid(format!(
                    "invalid shield {} origin",
                    s.shield_id
                )));
            }
        }
        Ok(())
    }

    fn check_oil_skill_sub(
        catalog: Option<&CompiledCatalog>,
        skill_name: &str,
        sub_index: u32,
    ) -> Result<bool> {
        if let Some(c) = catalog {
            Ok(c.oil_power_spec(skill_name)
                .map_err(Error::invalid)?
                .is_some_and(|spec| sub_index < spec.count))
        } else {
            Ok(sub_index < mechcore_modpack::pack_rules::MAX_POWER_SUB_EFFECT_COUNT)
        }
    }

    fn check_standing_oil(
        catalog: Option<&CompiledCatalog>,
        layout: &Layout,
        team: u32,
        ordinal: u32,
        sub: u32,
    ) -> Result<bool> {
        let BattleSkillEntry::Standing(entry) = release(layout, team, ordinal)? else {
            return Ok(false);
        };
        if !matches!(entry.standing, Standing::Oil(_)) {
            return Ok(false);
        }
        if let Some(c) = catalog {
            let Some(spec) = c.oil_power_spec(&entry.type_name).map_err(Error::invalid)? else {
                return Ok(false);
            };
            Ok(spec.recoverable && sub < spec.count)
        } else {
            Ok(sub < mechcore_modpack::pack_rules::MAX_POWER_SUB_EFFECT_COUNT)
        }
    }

    fn check_terrains(&self, catalog: Option<&CompiledCatalog>, layout: &Layout) -> Result<()> {
        sequential(self.terrains.iter().map(|t| t.terrain_id), "terrain")?;
        for t in &self.terrains {
            if let Some(team) = t.team_id {
                side(layout, team)?;
            }
            let valid = match t.origin {
                TerrainOrigin::BattleSkill {
                    skill_id,
                    sub_index,
                } => {
                    let skill = row(&self.skills, skill_id, "terrain skill")?;
                    let sub_ok = t.terrain_type != TerrainType::Oil
                        || Self::check_oil_skill_sub(catalog, &skill.name, sub_index)?;
                    Some(skill.team_id) == t.team_id && sub_ok
                }
                TerrainOrigin::StandingOil {
                    layout_ordinal,
                    sub_index,
                } => {
                    let team = t
                        .team_id
                        .ok_or_else(|| Error::invalid("standing oil lacks team"))?;
                    t.terrain_type == TerrainType::Oil
                        && Self::check_standing_oil(
                            catalog,
                            layout,
                            team,
                            layout_ordinal,
                            sub_index,
                        )?
                }
                TerrainOrigin::Unit { owner } => {
                    owner.kind == ObjectKind::Unit
                        && row(&self.units, owner.id, "terrain owner").is_ok()
                }
                TerrainOrigin::IgnitedOil {
                    ignited_by,
                    oil_origin,
                } => {
                    let igniter = match ignited_by.kind {
                        ObjectKind::Unit => row(&self.units, ignited_by.id, "oil igniter").is_ok(),
                        ObjectKind::BattleSkill => {
                            row(&self.skills, ignited_by.id, "oil igniter").is_ok()
                        }
                        ObjectKind::Terrain => {
                            ignited_by.id < t.terrain_id
                                && row(&self.terrains, ignited_by.id, "oil igniter")?.terrain_type
                                    == TerrainType::Fire
                        }
                        _ => false,
                    };
                    let oil = match oil_origin {
                        OilOrigin::Unit { owner } => {
                            owner.kind == ObjectKind::Unit
                                && row(&self.units, owner.id, "oil provider").is_ok()
                        }
                        OilOrigin::BattleSkill {
                            skill_id,
                            sub_index,
                        } => {
                            let skill = row(&self.skills, skill_id, "oil skill")?;
                            Self::check_oil_skill_sub(catalog, &skill.name, sub_index)?
                        }
                        OilOrigin::StandingOil {
                            layout_ordinal,
                            sub_index,
                            team_id,
                        } => Self::check_standing_oil(
                            catalog,
                            layout,
                            team_id,
                            layout_ordinal,
                            sub_index,
                        )?,
                    };
                    igniter && oil && t.terrain_type == TerrainType::Fire
                }
            };
            if !valid {
                return Err(Error::invalid(format!(
                    "invalid terrain {} origin",
                    t.terrain_id
                )));
            }
        }
        Ok(())
    }
}

pub(crate) struct Observed<'a> {
    ids: &'a Identities,
    buildings: BTreeMap<u64, &'a crate::BuildingIdentity>,
    seen: BTreeSet<ObjectRef>,
    live_units: Vec<bool>,
    live_shields: Vec<bool>,
    created_terrains: Vec<bool>,
    removed_terrains: Vec<bool>,
    triggers: BTreeMap<u64, u32>,
    resolved: BTreeSet<(u64, u32)>,
    units: u64,
    projectiles: u64,
}

impl Observed<'_> {
    fn check_initial_gauges(&self) -> Result<()> {
        for (unit, live) in self.ids.units.iter().zip(&self.live_units) {
            let needed = !live && matches!(unit.origin, UnitOrigin::Summon { .. });
            if unit.initial_max_life.is_some() != needed
                || unit.initial_max_life.is_some_and(|n| n <= 0)
            {
                return Err(Error::invalid(format!(
                    "invalid initial_max_life for unit {}",
                    unit.unit_id
                )));
            }
        }
        for (shield, live) in self.ids.shields.iter().zip(&self.live_shields) {
            let needed = !live
                && matches!(
                    shield.source,
                    ShieldOrigin::Contraption { .. } | ShieldOrigin::CommanderSkill { .. }
                );
            if shield.initial_max_energy.is_some() != needed
                || shield.initial_max_energy.is_some_and(|n| n <= 0)
            {
                return Err(Error::invalid(format!(
                    "invalid initial_max_energy for shield {}",
                    shield.shield_id
                )));
            }
        }
        Ok(())
    }

    fn reference(&self, object: ObjectRef) -> Result<()> {
        let id = object.id;
        let known = match object.kind {
            ObjectKind::Unit => id <= self.ids.units.len() as u64,
            ObjectKind::Building => self.buildings.contains_key(&id),
            ObjectKind::Projectile => id <= self.projectiles,
            ObjectKind::Terrain => id <= self.ids.terrains.len() as u64,
            ObjectKind::Shield => id <= self.ids.shields.len() as u64,
            ObjectKind::BattleSkill => id <= self.ids.skills.len() as u64,
        };
        if id == 0 || !known {
            return Err(Error::invalid(format!(
                "unknown object reference {object:?}"
            )));
        }
        Ok(())
    }

    fn projectile_snapshot(&mut self, state: &WorldSnapshot) -> Result<()> {
        for p in &state.projectiles {
            let id = p.projectile_id;
            if let Some(team) = self.ids.missile_team(id) {
                if id > self.projectiles {
                    return Err(Error::invalid(format!(
                        "missile {id} lacks projectile release"
                    )));
                }
                if p.owner.is_some() || p.team_id != team {
                    return Err(Error::invalid(format!(
                        "missile {id} disagrees with its snapshot"
                    )));
                }
            } else if id > self.projectiles {
                // External recorders may also allocate IDs on first sight in a snapshot.
                // An absent owner there alone does not establish a mine launch.
                if id != self.projectiles + 1 {
                    return Err(Error::invalid("nonsequential projectile observation"));
                }
                self.projectiles = id;
            }
        }
        Ok(())
    }

    fn snapshot(&mut self, state: &WorldSnapshot) -> Result<()> {
        if !state.is_canonical() {
            return Err(Error::invalid("unordered snapshot"));
        }
        self.seen.extend(
            state
                .object_keys()?
                .into_iter()
                .filter(|o| o.kind != ObjectKind::Projectile),
        );
        for unit in &state.live_units {
            let u = row(&self.ids.units, unit.unit_id, "unit")?;
            self.live_units[usize::try_from(unit.unit_id - 1).expect("checked by row")] = true;
            let expected = match u.origin {
                UnitOrigin::Deployed { formation_id } if unit.team_id == u.original_team_id => {
                    Some(formation_id)
                }
                _ => None,
            };
            if unit.unit_id > self.units
                || unit.unit_type_id != u.unit_type_id
                || unit.original_team_id != u.original_team_id
                || unit.formation_id != expected
            {
                return Err(Error::invalid(format!(
                    "unit {} disagrees with its identity",
                    unit.unit_id
                )));
            }
        }
        for task in &state.rebirths {
            row(&self.ids.units, task.unit_id, "rebirth unit")?;
            if let Some(target) = task.follow_target {
                row(&self.ids.units, target, "rebirth follow target")?;
            }
        }
        self.projectile_snapshot(state)?;
        for b in &state.buildings {
            if !self
                .buildings
                .get(&b.building_id)
                .is_some_and(|i| i.team_id == b.team_id && i.building_type_id == b.building_type_id)
            {
                return Err(Error::invalid(format!(
                    "building {} disagrees with its identity",
                    b.building_id
                )));
            }
        }
        for s in &state.shields {
            let identity = row(&self.ids.shields, s.shield_id, "shield")?;
            self.live_shields[usize::try_from(s.shield_id - 1).expect("checked by row")] = true;
            let pair = match identity.source {
                ShieldOrigin::Contraption { .. } => (ShieldSourceKind::Contraption, None),
                ShieldOrigin::CommanderSkill { .. } => (ShieldSourceKind::CommanderSkill, None),
                ShieldOrigin::OwnerAdvanced { owner } => {
                    (ShieldSourceKind::OwnerAdvanced, Some(owner))
                }
                // The creator belongs to the identity and birth event;
                // the runtime owner reference only identifies a carried shield's carrier.
                ShieldOrigin::SpawnedTemporary { .. } => (ShieldSourceKind::SpawnedTemporary, None),
            };
            if s.team_id != identity.team_id || (s.source_kind, s.owner) != pair {
                return Err(Error::invalid(format!(
                    "shield {} disagrees with its identity",
                    s.shield_id
                )));
            }
        }
        for t in &state.terrains {
            let identity = row(&self.ids.terrains, t.terrain_id, "terrain")?;
            let slot = usize::try_from(t.terrain_id - 1).expect("checked by row");
            if self.removed_terrains[slot] {
                return Err(Error::invalid(format!(
                    "removed terrain {} reappeared in snapshot",
                    t.terrain_id
                )));
            }
            if identity.team_id != t.team_id || identity.terrain_type != t.terrain_type {
                return Err(Error::invalid(format!(
                    "terrain {} disagrees with its identity",
                    t.terrain_id
                )));
            }
        }
        if state
            .formations
            .iter()
            .map(|f| (f.team_id, f.formation_id))
            .ne(self
                .ids
                .formations
                .iter()
                .map(|f| (f.team_id, f.formation_id)))
        {
            return Err(Error::invalid("formation rows disagree with identities"));
        }
        self.recorders(state)
    }

    fn recorders(&self, state: &WorldSnapshot) -> Result<()> {
        let mut recorders = 0;
        for stat in &state.statistics {
            let valid=match stat.recorder {
                RecorderKind::Unit=> row(&self.ids.units,stat.recorder_id,"statistic unit").is_ok(),
                RecorderKind::Formation=>{
                    recorders+=1;
                    row(&self.ids.formations,stat.recorder_id,"formation recorder")?.team_id==stat.team_id
                }
                RecorderKind::Construction=>self.buildings.get(&stat.recorder_id).is_some_and(|b|b.team_id==stat.team_id && matches!(b.kind,BuildingKind::Construction{recorder_id,..} if recorder_id==stat.recorder_id)),
            };
            if !valid {
                return Err(Error::invalid(format!(
                    "invalid statistic recorder {:?}",
                    stat.key()
                )));
            }
        }
        if recorders != self.ids.formations.len() {
            return Err(Error::invalid("missing formation statistics"));
        }
        Ok(())
    }

    fn events(&mut self, tick: u32, state: &WorldSnapshot, batch: &TransitionEvents) -> Result<()> {
        let mut created = Vec::new();
        for event in &batch.events {
            if matches!(event.payload, EventPayload::ProjectileReleased { .. }) {
                self.projectiles += 1;
                if event.subject.map(|o| o.id) != Some(self.projectiles) {
                    return Err(Error::invalid("nonsequential projectile release"));
                }
                if self.ids.missile_team(self.projectiles).is_some() != event.source.is_none() {
                    return Err(Error::invalid(format!(
                        "projectile {} release disagrees with missile identities",
                        self.projectiles
                    )));
                }
            }
            if let Some(source) = event.source
                && source.kind == ObjectKind::Projectile
                && let Some(team) = self.ids.missile_team(source.id)
                && event.source_team_id != Some(team)
            {
                return Err(Error::invalid(format!(
                    "wrong source team for missile {}",
                    source.id
                )));
            }
            if matches!(event.payload, EventPayload::Damage { .. })
                && let Some(subject) = event.subject
                && self.ids.missile_team(subject.id).is_some()
                && event.source != Some(subject)
            {
                return Err(Error::invalid(format!(
                    "wrong damage source for missile {}",
                    subject.id
                )));
            }
            for object in [event.subject, event.source, event.target]
                .into_iter()
                .flatten()
            {
                self.reference(object)?;
            }
            let Some(subject) = event.subject else {
                continue;
            };
            if subject.kind != ObjectKind::Projectile {
                self.seen.insert(subject);
            }
            self.creation_or_resolution(event, subject.id, tick, &mut created)?;
        }
        created.sort_by_key(|id| {
            let unit = state
                .live_units
                .binary_search_by_key(id, |u| u.unit_id)
                .ok()
                .map(|i| &state.live_units[i]);
            crate::creation_key(unit)
        });
        for id in created {
            self.units += 1;
            if id != self.units {
                return Err(Error::invalid(format!(
                    "expected created unit {}, got {id}",
                    self.units
                )));
            }
        }
        Ok(())
    }
    fn creation_or_resolution(
        &mut self,
        event: &crate::Event,
        id: u64,
        tick: u32,
        created: &mut Vec<u64>,
    ) -> Result<()> {
        match event.payload {
            EventPayload::UnitCreated {
                team_id,
                unit_type_id,
                ..
            } => {
                let u = row(&self.ids.units, id, "created unit")?;
                let source = match u.origin {
                    UnitOrigin::Deployed { .. } => {
                        return Err(Error::invalid("deployment has unit_created event"));
                    }
                    UnitOrigin::Summon { skill_id } => {
                        ObjectRef::new(ObjectKind::BattleSkill, skill_id)
                    }
                    UnitOrigin::Produced { parent_unit_id, .. } => {
                        ObjectRef::new(ObjectKind::Unit, parent_unit_id)
                    }
                };
                if event.source != Some(source)
                    || u.original_team_id != team_id
                    || u.unit_type_id != unit_type_id
                {
                    return Err(Error::invalid(format!(
                        "unit_created disagrees with unit {id}"
                    )));
                }
                created.push(id);
            }
            EventPayload::BattleSkillResolved {
                sub_index,
                interrupted_by,
                ..
            } => {
                if let Some(shield) = interrupted_by {
                    self.reference(shield)?;
                }
                let skill = row(&self.ids.skills, id, "resolved battle skill")?;
                if event.source_team_id != Some(skill.team_id)
                    || !self.resolved.insert((id, sub_index))
                {
                    return Err(Error::invalid(format!(
                        "invalid resolution for skill {id} effect {sub_index}"
                    )));
                }
                self.triggers.entry(id).or_insert(tick);
            }
            EventPayload::TerrainCreated {
                team_id,
                terrain_type,
                ..
            } => self.terrain_created(event, id, team_id, terrain_type)?,
            EventPayload::TerrainRemoved { .. } => {
                let _ = row(&self.ids.terrains, id, "removed terrain")?;
                let slot = usize::try_from(id - 1).expect("checked by row");
                if self.removed_terrains[slot] {
                    return Err(Error::invalid(format!(
                        "duplicate terrain_removed for {id}"
                    )));
                }
                self.removed_terrains[slot] = true;
            }
            EventPayload::ShieldCreated { team_id, .. } => {
                let s = row(&self.ids.shields, id, "created shield")?;
                let source = match s.source {
                    ShieldOrigin::CommanderSkill {
                        skill_id: Some(skill_id),
                        ..
                    } => ObjectRef::new(ObjectKind::BattleSkill, skill_id),
                    ShieldOrigin::OwnerAdvanced { owner }
                    | ShieldOrigin::SpawnedTemporary { owner } => owner,
                    _ => return Err(Error::invalid("deployed shield has a creation event")),
                };
                if s.team_id != team_id || event.source != Some(source) {
                    return Err(Error::invalid(format!(
                        "shield_created disagrees with shield {id}"
                    )));
                }
            }
            EventPayload::ProjectileRemoved {
                absorbed_by: Some(shield),
                ..
            } => self.reference(shield)?,
            _ => {}
        }
        Ok(())
    }

    fn terrain_created(
        &mut self,
        event: &crate::Event,
        id: u64,
        team_id: Option<u32>,
        terrain_type: TerrainType,
    ) -> Result<()> {
        let t = row(&self.ids.terrains, id, "created terrain")?;
        let slot = usize::try_from(id - 1).expect("checked by row");
        if self.created_terrains[slot] {
            return Err(Error::invalid(format!(
                "duplicate terrain_created for {id}"
            )));
        }
        if self.removed_terrains[slot] {
            return Err(Error::invalid(format!(
                "terrain_created after terrain_removed for {id}"
            )));
        }
        self.created_terrains[slot] = true;
        let source = match t.origin {
            TerrainOrigin::Unit { owner } => owner,
            TerrainOrigin::BattleSkill { skill_id, .. } => {
                ObjectRef::new(ObjectKind::BattleSkill, skill_id)
            }
            TerrainOrigin::IgnitedOil { ignited_by, .. } => ignited_by,
            TerrainOrigin::StandingOil { .. } => {
                return Err(Error::invalid("standing oil has a creation event"));
            }
        };
        if event.source != Some(source) || team_id != t.team_id || terrain_type != t.terrain_type {
            return Err(Error::invalid(format!(
                "terrain_created disagrees with terrain {id}"
            )));
        }
        Ok(())
    }
}

pub(crate) fn timeline(
    ids: &Identities,
    meta: &Meta,
    ticks: &[(WorldSnapshot, TransitionEvents)],
) -> Result<()> {
    let mut observed = Observed::new(ids);
    for (tick, (state, events)) in (0u32..).zip(ticks) {
        observed.tick(tick, state, events)?;
    }
    observed.finish(meta, ticks.last().map(|(state, _)| state))
}

impl<'a> Observed<'a> {
    pub(crate) fn new(ids: &'a Identities) -> Self {
        Self {
            ids,
            buildings: ids
                .buildings
                .iter()
                .flat_map(|b| b.members.iter().map(move |id| (*id, b)))
                .collect(),
            seen: BTreeSet::new(),
            live_units: vec![false; ids.units.len()],
            live_shields: vec![false; ids.shields.len()],
            created_terrains: vec![false; ids.terrains.len()],
            removed_terrains: vec![false; ids.terrains.len()],
            triggers: BTreeMap::new(),
            resolved: BTreeSet::new(),
            units: ids.formations.iter().map(|f| f.members.len() as u64).sum(),
            projectiles: 0,
        }
    }

    pub(crate) fn tick(
        &mut self,
        tick: u32,
        state: &WorldSnapshot,
        events: &TransitionEvents,
    ) -> Result<()> {
        if tick == 0 {
            self.initial_state(state, events)
                .and_then(|()| self.snapshot(state))
                .map_err(|e| Error::invalid(format!("tick 0: {e}")))
        } else {
            self.events(tick, state, events)
                .and_then(|()| self.snapshot(state))
                .map_err(|e| Error::invalid(format!("tick {tick}: {e}")))
        }
    }

    fn initial_state(&self, state: &WorldSnapshot, events: &TransitionEvents) -> Result<()> {
        if !events.events.is_empty() {
            return Err(Error::invalid("tick 0 must have no events"));
        }
        if !state.projectiles.is_empty() || !state.rebirths.is_empty() {
            return Err(Error::invalid(
                "tick 0 must have no projectiles or rebirths",
            ));
        }
        if state.live_units.len() as u64 != self.units {
            return Err(Error::invalid(
                "tick 0 live_units must contain every deployed unit and no dynamic units",
            ));
        }
        if state.live_units.windows(2).any(|pair| {
            (pair[0].team_id, pair[0].position.z, pair[0].position.x)
                >= (pair[1].team_id, pair[1].position.z, pair[1].position.x)
        }) {
            return Err(Error::invalid(
                "tick 0 deployed units must be strictly ordered by (team_id, position.z, position.x)",
            ));
        }
        Ok(())
    }

    pub(crate) fn finish(self, meta: &Meta, terminal: Option<&WorldSnapshot>) -> Result<()> {
        let ids = self.ids;
        self.check_initial_gauges()?;
        let terminal = terminal.ok_or_else(|| Error::invalid("missing terminal snapshot"))?;
        if terminal
            .formations
            .iter()
            .map(|f| (f.formation_id, f.team_id, f.max_experience))
            .ne(meta
                .settlement
                .formations
                .iter()
                .map(|f| (f.formation_id, f.team_id, f.max_experience)))
        {
            return Err(Error::invalid(
                "settlement formation identities or bars differ from the terminal snapshot",
            ));
        }
        for skill in &ids.skills {
            if self.triggers.get(&skill.skill_id).copied() != skill.trigger_tick {
                return Err(Error::invalid(format!(
                    "wrong trigger_tick on skill {}",
                    skill.skill_id
                )));
            }
        }
        if self.units != ids.units.len() as u64 {
            return Err(Error::invalid("unit lacks creation event"));
        }
        for missile in &ids.missiles {
            if missile.projectile_id > self.projectiles {
                return Err(Error::invalid("missile lacks projectile release"));
            }
        }
        for (kind, count) in [
            (ObjectKind::Unit, ids.units.len()),
            (ObjectKind::Building, self.buildings.len()),
            (ObjectKind::Terrain, ids.terrains.len()),
            (ObjectKind::Shield, ids.shields.len()),
        ] {
            for id in 1..=count as u64 {
                if !self.seen.contains(&ObjectRef::new(kind, id)) {
                    return Err(Error::invalid(format!(
                        "unobserved {kind:?} {id} in identities.json"
                    )));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::{SkillIdentity, TerrainIdentity};

    fn multi_oil_catalog() -> Arc<CompiledCatalog> {
        let base = mechcore_modpack::testing::sandbox_pack();
        let mut rules = (*base.rules).clone();
        rules.tactics.insert(
            "aa_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":60},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":4,"rounds":2,"start_time":0,"fire_life_time":8}}"#,
            )
            .unwrap(),
        );
        rules.tactics.insert(
            "wide_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":100},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":10,"rounds":2,"start_time":0,"fire_life_time":8}}"#,
            )
            .unwrap(),
        );
        rules.tactics.insert(
            "single_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":20},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":2,"rounds":1,"start_time":0,"fire_life_time":5}}"#,
            )
            .unwrap(),
        );
        Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).unwrap())
    }

    fn oil_identities(catalog: &CompiledCatalog, terrains: Vec<TerrainIdentity>) -> Identities {
        let skill_id = u32::try_from(catalog.battle_skill_id("single_oil").unwrap()).unwrap();
        Identities {
            formations: Vec::new(),
            units: Vec::new(),
            buildings: Vec::new(),
            shields: Vec::new(),
            skills: vec![SkillIdentity {
                skill_id: 1,
                team_id: 0,
                skill_type_id: skill_id,
                name: "single_oil".to_owned(),
                layout_ordinal: 2,
                positions: Vec::new(),
                trigger_tick: Some(0),
            }],
            terrains,
            missiles: Vec::new(),
        }
    }

    #[test]
    fn check_terrains_enforces_source_power_count_and_allows_single_round_oil_ignition() {
        let catalog = multi_oil_catalog();
        let layout = catalog
            .parse_layout_yaml(
                br"kind: layout
round: 2
sides:
  south:
    team: blue
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
    tactics:
      - {name: aa_oil, standing: {control_points: [{x: -30, y: 20}, {x: 30, y: 20}]}}
      - {name: wide_oil, standing: {control_points: [{x: -50, y: 40}, {x: 50, y: 40}]}}
      - {name: single_oil, positions: [{x: 0, y: 0}]}
  north:
    team: red
    units: [{name: sniper, index: 0, position: {x: 0, y: -150}}]
",
            )
            .unwrap()
            .normalized();
        let valid = oil_identities(
            &catalog,
            vec![
                TerrainIdentity {
                    terrain_id: 1,
                    team_id: Some(0),
                    terrain_type: TerrainType::Oil,
                    origin: TerrainOrigin::StandingOil {
                        layout_ordinal: 0,
                        sub_index: 3,
                    },
                },
                TerrainIdentity {
                    terrain_id: 2,
                    team_id: Some(0),
                    terrain_type: TerrainType::Oil,
                    origin: TerrainOrigin::StandingOil {
                        layout_ordinal: 1,
                        sub_index: 9,
                    },
                },
                TerrainIdentity {
                    terrain_id: 3,
                    team_id: Some(0),
                    terrain_type: TerrainType::Fire,
                    origin: TerrainOrigin::IgnitedOil {
                        ignited_by: ObjectRef::new(ObjectKind::BattleSkill, 1),
                        oil_origin: OilOrigin::BattleSkill {
                            skill_id: 1,
                            sub_index: 1,
                        },
                    },
                },
            ],
        );
        IdentitiesValidator(&valid)
            .check_terrains(Some(&catalog), &layout)
            .unwrap();

        for (terrain_type, origin) in [
            (
                TerrainType::Oil,
                TerrainOrigin::StandingOil {
                    layout_ordinal: 0,
                    sub_index: 4,
                },
            ),
            (
                TerrainType::Oil,
                TerrainOrigin::StandingOil {
                    layout_ordinal: 1,
                    sub_index: 10,
                },
            ),
            (
                TerrainType::Fire,
                TerrainOrigin::IgnitedOil {
                    ignited_by: ObjectRef::new(ObjectKind::BattleSkill, 1),
                    oil_origin: OilOrigin::BattleSkill {
                        skill_id: 1,
                        sub_index: 2,
                    },
                },
            ),
        ] {
            let invalid = oil_identities(
                &catalog,
                vec![TerrainIdentity {
                    terrain_id: 1,
                    team_id: Some(0),
                    terrain_type,
                    origin,
                }],
            );
            assert!(
                IdentitiesValidator(&invalid)
                    .check_terrains(Some(&catalog), &layout)
                    .is_err()
            );
        }
    }
}
