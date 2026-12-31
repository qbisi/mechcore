//! Shared Level 0 entity-level expanded `outcome` extraction for both
//! on-disk/in-memory [`crate::Recording`] and streaming
//! [`crate::SettlementEvidence`].

use std::collections::BTreeMap;

use crate::ExpandedEvidence;
use crate::{
    BuildingKind, DamageStatistics, Identities, LiveUnitState, ObjectKind, ObjectRef, RecorderKind,
    Settlement, ShieldOrigin, ShieldState, UnitOrigin, WorldSnapshot,
};
use mechcore_document::{
    BattleSkillEntry, CompiledRules, ConstructionOutcome, FightOutcome, InterceptorOutcome,
    InterceptorOutcomeStats, Layout, MissileOutcome, MissileOutcomeStats, MissileStatus,
    MissileTarget, OilOutcome, OutcomeSide, ShieldOutcome, ShieldOutcomeStats, ShieldSource,
    SummonOutcome, TowerName, TowerOutcome, UnitOutcome, UnitOutcomeStats, reactor_damage,
};

use crate::{
    Error,
    scene::{self, ContraptionRole, Side},
};

pub(crate) type OilOutcomeMap = BTreeMap<usize, (bool, BTreeMap<u32, Vec<u32>>)>;

#[derive(Clone, Copy)]
pub(crate) struct ExpandedContext<'a> {
    pub(crate) catalog: &'a CompiledRules,
    pub(crate) identities: &'a Identities,
    pub(crate) layout: &'a Layout,
    pub(crate) formations: &'a BTreeMap<u64, (Side, i32)>,
    pub(crate) opened: &'a WorldSnapshot,
    pub(crate) ended: &'a WorldSnapshot,
    pub(crate) shields: &'a BTreeMap<u64, ShieldState>,
    pub(crate) settlement: &'a Settlement,
    pub(crate) expanded: &'a ExpandedEvidence,
    pub(crate) last: u32,
}

#[derive(Clone, Copy, Debug)]
enum UnitOwner {
    Initial(Side, i32),
    Summon(Side, usize),
    Dynamic(Side, u32),
}

#[derive(Clone, Copy, Debug)]
enum BuildingOwner {
    Tower(Side, TowerName),
    Construction(Side, i32),
    Interceptor(Side, i32),
}

struct DraftSide {
    core_damage: i32,
    raw_score: i32,
    units: Vec<UnitOutcome>,
    units_turned_score: i32,
    summons: Vec<SummonOutcome>,
    summons_turned_score: i32,
    towers: Vec<TowerOutcome>,
    constructions: Vec<ConstructionOutcome>,
    shields: Vec<ShieldOutcome>,
    interceptors: Vec<InterceptorOutcome>,
    missiles: Vec<MissileOutcome>,
    oils: Vec<OilOutcome>,
}

const fn team_of(side: Side) -> u32 {
    match side {
        Side::Blue => 0,
        Side::Red => 1,
    }
}

const fn side_from_team(team: u32) -> Option<Side> {
    match team {
        0 => Some(Side::Blue),
        1 => Some(Side::Red),
        _ => None,
    }
}

fn to_i32(value: i64, label: &str) -> Result<i32, Error> {
    i32::try_from(value)
        .map_err(|_| Error::internal(format!("{label} value {value} exceeds i32 range")))
}

/// Extracts dense, invariant-checked expanded `FightOutcome` from unified evidence.
pub(crate) fn build_expanded_outcome(
    ctx: &ExpandedContext<'_>,
    base_core_damage: [i32; 2],
    base_exp: [&[i32]; 2],
    base_oils: [&OilOutcomeMap; 2],
) -> Result<FightOutcome, Error> {
    let unit_owners = classify_units(ctx)?;
    let building_owners = classify_buildings(ctx)?;

    let blue = build_draft_side(
        ctx,
        Side::Blue,
        base_core_damage[0],
        base_exp[0],
        base_oils[0],
        &unit_owners,
        &building_owners,
    )?;
    let red = build_draft_side(
        ctx,
        Side::Red,
        base_core_damage[1],
        base_exp[1],
        base_oils[1],
        &unit_owners,
        &building_owners,
    )?;

    let (blue_dyn, blue_turned) = resolve_side_scores(
        ctx,
        Side::Blue,
        &blue,
        red.units_turned_score + red.summons_turned_score,
        &unit_owners,
    )?;
    let (red_dyn, red_turned) = resolve_side_scores(
        ctx,
        Side::Red,
        &red,
        blue.units_turned_score + blue.summons_turned_score,
        &unit_owners,
    )?;

    Ok(FightOutcome {
        blue: finalize_side(blue, blue_dyn, blue_turned),
        red: finalize_side(red, red_dyn, red_turned),
    })
}

fn finalize_side(draft: DraftSide, dynamic_score: i32, turned_score: i32) -> OutcomeSide {
    OutcomeSide {
        core_damage: draft.core_damage,
        score: Some(draft.raw_score),
        dynamic_score: Some(dynamic_score),
        turned_score: Some(turned_score),
        units: draft.units,
        summons: draft.summons,
        towers: draft.towers,
        constructions: draft.constructions,
        shields: draft.shields,
        interceptors: draft.interceptors,
        missiles: draft.missiles,
        oils: draft.oils,
    }
}

fn classify_units(ctx: &ExpandedContext<'_>) -> Result<BTreeMap<u64, UnitOwner>, Error> {
    let mut owners = BTreeMap::new();
    for u in &ctx.identities.units {
        let side = side_from_team(u.original_team_id)
            .ok_or_else(|| Error::invalid("invalid original team"))?;
        let owner = match u.origin {
            UnitOrigin::Deployed { formation_id } => {
                let &(s, index) = ctx
                    .formations
                    .get(&formation_id)
                    .ok_or_else(|| Error::invalid(format!("unknown formation {formation_id}")))?;
                UnitOwner::Initial(s, index)
            }
            UnitOrigin::Summon { skill_id } => {
                let skill = ctx
                    .identities
                    .skills
                    .iter()
                    .find(|s| s.skill_id == skill_id)
                    .ok_or_else(|| Error::invalid(format!("unknown skill {skill_id}")))?;
                UnitOwner::Summon(side, skill.layout_ordinal as usize)
            }
            UnitOrigin::Produced { .. } => UnitOwner::Dynamic(side, u.unit_type_id),
        };
        owners.insert(u.unit_id, owner);
    }
    Ok(owners)
}

fn classify_buildings(ctx: &ExpandedContext<'_>) -> Result<BTreeMap<u64, BuildingOwner>, Error> {
    let slots = ctx.layout.team_slots().ok();
    let map = mechcore_document::territory::resolve_1v1_physical(
        ctx.catalog,
        ctx.layout.map.as_deref(),
        slots.as_ref(),
    )
    .map_err(Error::invalid)?;
    let opened_pos: BTreeMap<u64, (i64, i64)> = ctx
        .opened
        .buildings
        .iter()
        .map(|b| (b.building_id, (b.position.x >> 32, b.position.z >> 32)))
        .collect();
    let mut owners = BTreeMap::new();
    for b in &ctx.identities.buildings {
        let side =
            side_from_team(b.team_id).ok_or_else(|| Error::invalid("invalid building team"))?;
        let owner = match b.kind {
            BuildingKind::Tower => {
                let bid = b
                    .members
                    .first()
                    .copied()
                    .ok_or_else(|| Error::invalid("empty tower building members"))?;
                let (wx, wy) = opened_pos.get(&bid).copied().ok_or_else(|| {
                    Error::invalid(format!("tower building {bid} missing from tick 0 snapshot"))
                })?;
                let tower_name = scene::tower_name_on_map(&map, side == Side::Red, wx, wy)
                    .ok_or_else(|| {
                        Error::invalid(format!(
                            "unknown tower {} at ({wx}, {wy}) on map {:?}",
                            b.name, map.map_slug
                        ))
                    })?;
                BuildingOwner::Tower(side, tower_name)
            }
            BuildingKind::Construction {
                construction_index, ..
            } => BuildingOwner::Construction(side, construction_index),
            BuildingKind::Interceptor { contraption_index } => {
                BuildingOwner::Interceptor(side, contraption_index)
            }
        };
        owners.extend(b.members.iter().map(|id| (*id, owner)));
    }
    Ok(owners)
}

#[derive(Default)]
struct LifecycleStats {
    alive: u32,
    alive_reborn: u32,
    alive_turned: u32,
    score: i64,
    turned_score: i64,
    hp: i64,
    max_hp: i64,
    death_ticks: Vec<u32>,
    rebirth_death_ticks: Vec<u32>,
    reborn_death_ticks: Vec<u32>,
}

enum LifecycleEvent {
    TeamChange(u32, u32, u32),
    Death(u32),
}

impl LifecycleEvent {
    const fn tick_and_rank(&self) -> (u32, u8) {
        match *self {
            // Team changes can be recorded on the same tick as a later death; team change precedes death.
            Self::TeamChange(t, _, _) => (t, 0),
            Self::Death(t) => (t, 1),
        }
    }
}

fn last_exit_tick(ctx: &ExpandedContext<'_>, uid: u64, orig_team: u32) -> Option<u32> {
    let mut events = Vec::new();
    if let Some(changes) = ctx.expanded.unit_team_changes.get(&uid) {
        for &(t, prev, new) in changes {
            events.push(LifecycleEvent::TeamChange(t, prev, new));
        }
    }
    if let Some(deaths) = ctx.expanded.unit_deaths.get(&uid) {
        for &t in deaths {
            events.push(LifecycleEvent::Death(t));
        }
    }
    events.sort_by_key(LifecycleEvent::tick_and_rank);

    let mut on_orig = true;
    let mut last_exit = None;
    for ev in events {
        match ev {
            LifecycleEvent::TeamChange(t, prev, new) => {
                if prev == orig_team && new != orig_team {
                    on_orig = false;
                    last_exit = Some(t);
                } else if new == orig_team {
                    on_orig = true;
                }
            }
            LifecycleEvent::Death(t) => {
                if on_orig {
                    last_exit = Some(t);
                }
            }
        }
    }
    last_exit
}

fn summarize_members(
    ctx: &ExpandedContext<'_>,
    member_ids: &[u64],
    orig_team: u32,
    level: i32,
    support: bool,
    ended_units: &BTreeMap<u64, &LiveUnitState>,
) -> Result<LifecycleStats, Error> {
    let mut stats = LifecycleStats::default();
    for &uid in member_ids {
        let end_state = ended_units.get(&uid).copied();
        let member_max = end_state
            .map(|u| u.life.maximum)
            .or_else(|| ctx.expanded.unit_max_life.get(&uid).copied())
            .or_else(|| {
                ctx.identities
                    .units
                    .iter()
                    .find(|u| u.unit_id == uid)?
                    .initial_max_life
            })
            .ok_or_else(|| Error::invalid(format!("missing max_hp for unit {uid}")))?;
        stats.max_hp += i64::from(member_max);

        let reborn_on_orig = ctx.expanded.units_seen_reborn_on_orig.contains(&uid);
        if reborn_on_orig {
            let first_death = ctx
                .expanded
                .unit_deaths
                .get(&uid)
                .and_then(|ticks| ticks.first().copied())
                .ok_or_else(|| {
                    Error::internal(format!("reborn unit {uid} missing first death tick"))
                })?;
            stats.rebirth_death_ticks.push(first_death);
        }

        match end_state {
            Some(u) if u.team_id == orig_team => {
                stats.alive += 1;
                if u.rebirth_count > 0 {
                    stats.alive_reborn += 1;
                }
                stats.hp += i64::from(u.life.current);
                let s = ctx
                    .catalog
                    .reactor_damage_score(reactor_damage::Survivor {
                        unit_type: u.unit_type_id,
                        level: Some(level),
                        support,
                        reborn: u.rebirth_count > 0,
                        team_changed: false,
                    })
                    .map_err(Error::internal)?;
                stats.score += s;
            }
            Some(u) => {
                stats.alive_turned += 1;
                let exit = last_exit_tick(ctx, uid, orig_team).ok_or_else(|| {
                    Error::internal(format!("turned unit {uid} missing team-change tick"))
                })?;
                if reborn_on_orig {
                    stats.reborn_death_ticks.push(exit);
                } else {
                    stats.death_ticks.push(exit);
                }
                let ts = ctx
                    .catalog
                    .reactor_damage_score(reactor_damage::Survivor {
                        unit_type: u.unit_type_id,
                        level: Some(level),
                        support,
                        reborn: u.rebirth_count > 0,
                        team_changed: true,
                    })
                    .map_err(Error::internal)?;
                stats.turned_score += ts;
            }
            None => {
                let exit = last_exit_tick(ctx, uid, orig_team).ok_or_else(|| {
                    Error::internal(format!("dead unit {uid} missing exit/death tick"))
                })?;
                if reborn_on_orig {
                    stats.reborn_death_ticks.push(exit);
                } else {
                    stats.death_ticks.push(exit);
                }
            }
        }
    }
    stats.death_ticks.sort_unstable();
    stats.rebirth_death_ticks.sort_unstable();
    stats.reborn_death_ticks.sort_unstable();
    Ok(stats)
}

fn find_stat(
    ended: &WorldSnapshot,
    team_id: u32,
    recorder: RecorderKind,
    recorder_id: u64,
) -> Option<&DamageStatistics> {
    ended.statistics.iter().find(|row| {
        row.team_id == team_id && row.recorder == recorder && row.recorder_id == recorder_id
    })
}

fn build_draft_side(
    ctx: &ExpandedContext<'_>,
    side: Side,
    core_damage: i32,
    unit_exps: &[i32],
    oils_map: &OilOutcomeMap,
    unit_owners: &BTreeMap<u64, UnitOwner>,
    building_owners: &BTreeMap<u64, BuildingOwner>,
) -> Result<DraftSide, Error> {
    let side_layout = scene::side_of(ctx.layout, side)?;
    let ended_units: BTreeMap<u64, &LiveUnitState> = ctx
        .ended
        .live_units
        .iter()
        .map(|u| (u.unit_id, u))
        .collect();
    let ended_buildings: BTreeMap<u64, &crate::BuildingState> = ctx
        .ended
        .buildings
        .iter()
        .map(|b| (b.building_id, b))
        .collect();

    let (units, units_turned_score) =
        build_units(ctx, side, side_layout, unit_exps, unit_owners, &ended_units)?;
    let (summons, summons_turned_score) =
        build_summons(ctx, side, side_layout, unit_owners, &ended_units)?;
    let towers = build_towers(ctx, side, building_owners, &ended_buildings)?;
    let constructions =
        build_constructions(ctx, side, side_layout, building_owners, &ended_buildings)?;
    let shields = build_shields(ctx, side, side_layout)?;
    let interceptors =
        build_interceptors(ctx, side, side_layout, building_owners, &ended_buildings)?;
    let missiles = build_missiles(
        ctx,
        side,
        side_layout,
        unit_owners,
        building_owners,
        &ended_units,
    )?;
    let oils = oils_map
        .iter()
        .map(|(&ordinal, (retained, grid_rows))| OilOutcome {
            ordinal,
            retained: *retained,
            grid_rows: grid_rows.clone(),
        })
        .collect();

    let raw_score = to_i32(
        i64::from(ctx.settlement.teams[side.seat()].score),
        &format!("{}.score", side.name()),
    )?;

    Ok(DraftSide {
        core_damage,
        raw_score,
        units,
        units_turned_score,
        summons,
        summons_turned_score,
        towers,
        constructions,
        shields,
        interceptors,
        missiles,
        oils,
    })
}

fn build_units(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
    unit_exps: &[i32],
    unit_owners: &BTreeMap<u64, UnitOwner>,
    ended_units: &BTreeMap<u64, &LiveUnitState>,
) -> Result<(Vec<UnitOutcome>, i32), Error> {
    let team = team_of(side);
    let mut out = Vec::with_capacity(side_layout.units.len());
    let mut turned_total = 0_i64;

    for (placement, &exp) in side_layout.units.iter().zip(unit_exps) {
        let mut member_ids: Vec<u64> = unit_owners
            .iter()
            .filter_map(|(&uid, owner)| {
                matches!(*owner, UnitOwner::Initial(s, idx) if s == side && idx == placement.index)
                    .then_some(uid)
            })
            .collect();
        member_ids.sort_unstable();

        let formation_id = ctx
            .formations
            .iter()
            .find_map(|(&fid, &(s, idx))| (s == side && idx == placement.index).then_some(fid))
            .ok_or_else(|| {
                Error::internal(format!(
                    "{} unit {} missing formation mapping",
                    side.name(),
                    placement.index
                ))
            })?;
        let stats_row = find_stat(ctx.ended, team, RecorderKind::Formation, formation_id);
        let level = placement.level.unwrap_or(1);
        let lc = summarize_members(ctx, &member_ids, team, level, false, ended_units)?;
        turned_total += lc.turned_score;

        out.push(UnitOutcome {
            index: placement.index,
            exp,
            stats: Some(UnitOutcomeStats {
                alive: lc.alive,
                alive_reborn: lc.alive_reborn,
                alive_turned: lc.alive_turned,
                score: to_i32(lc.score, "unit score")?,
                turned_score: to_i32(lc.turned_score, "unit turned_score")?,
                hp: to_i32(lc.hp, "unit hp")?,
                max_hp: to_i32(lc.max_hp, "unit max_hp")?,
                damage: stats_row.map_or(0, |r| r.damage),
                damage_real: stats_row.map_or(0, |r| r.damage_real),
                damage_taken: stats_row.map_or(0, |r| r.damage_taken),
                kills: stats_row.map_or(0, |r| r.kills),
                death_ticks: lc.death_ticks,
                rebirth_death_ticks: lc.rebirth_death_ticks,
                reborn_death_ticks: lc.reborn_death_ticks,
            }),
        });
    }

    Ok((out, to_i32(turned_total, "units_turned_score")?))
}

fn build_summons(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
    unit_owners: &BTreeMap<u64, UnitOwner>,
    ended_units: &BTreeMap<u64, &LiveUnitState>,
) -> Result<(Vec<SummonOutcome>, i32), Error> {
    let team = team_of(side);
    let mut out = Vec::new();
    let mut turned_total = 0_i64;

    for (ordinal, entry) in side_layout.tactics.iter().enumerate() {
        let BattleSkillEntry::Release(release) = entry else {
            continue;
        };
        let Some(skill_id) = ctx.catalog.battle_skill_id(&release.type_name) else {
            continue;
        };
        if ctx
            .catalog
            .summon_skill_info(skill_id)
            .map_err(Error::internal)?
            .is_none()
        {
            continue;
        }
        let mut spawned_ids: Vec<u64> = unit_owners
            .iter()
            .filter_map(|(&uid, owner)| {
                let UnitOwner::Summon(s, ord) = *owner else {
                    return None;
                };
                (s == side
                    && ord == ordinal
                    && (ctx.expanded.units_seen_live.contains(&uid)
                        || ctx.expanded.unit_deaths.contains_key(&uid)))
                .then_some(uid)
            })
            .collect();
        spawned_ids.sort_unstable();

        let spawned = u32::try_from(spawned_ids.len()).unwrap_or(u32::MAX);
        let lc = summarize_members(ctx, &spawned_ids, team, 1, true, ended_units)?;
        turned_total += lc.turned_score;

        let (mut damage, mut damage_real, mut damage_taken, mut kills) = (0_i64, 0, 0, 0);
        for &uid in &spawned_ids {
            if let Some(row) = find_stat(ctx.ended, team, RecorderKind::Unit, uid) {
                damage += i64::from(row.damage);
                damage_real += i64::from(row.damage_real);
                damage_taken += i64::from(row.damage_taken);
                kills += i64::from(row.kills);
            }
        }

        out.push(SummonOutcome {
            ordinal,
            spawned,
            alive: lc.alive,
            alive_reborn: lc.alive_reborn,
            alive_turned: lc.alive_turned,
            score: to_i32(lc.score, "summon score")?,
            turned_score: to_i32(lc.turned_score, "summon turned_score")?,
            hp: to_i32(lc.hp, "summon hp")?,
            max_hp: to_i32(lc.max_hp, "summon max_hp")?,
            damage: to_i32(damage, "summon damage")?,
            damage_real: to_i32(damage_real, "summon damage_real")?,
            damage_taken: to_i32(damage_taken, "summon damage_taken")?,
            kills: to_i32(kills, "summon kills")?,
            death_ticks: lc.death_ticks,
            rebirth_death_ticks: lc.rebirth_death_ticks,
            reborn_death_ticks: lc.reborn_death_ticks,
        });
    }

    Ok((out, to_i32(turned_total, "summons_turned_score")?))
}

fn build_towers(
    ctx: &ExpandedContext<'_>,
    side: Side,
    building_owners: &BTreeMap<u64, BuildingOwner>,
    ended_buildings: &BTreeMap<u64, &crate::BuildingState>,
) -> Result<Vec<TowerOutcome>, Error> {
    let mut towers = Vec::with_capacity(2);
    for wanted_name in [TowerName::EnergyTower, TowerName::ResearchCenter] {
        let bid = building_owners
            .iter()
            .find_map(|(&bid, owner)| {
                matches!(*owner, BuildingOwner::Tower(s, name) if s == side && name == wanted_name)
                    .then_some(bid)
            })
            .ok_or_else(|| {
                Error::internal(format!("{} tower {:?} unmapped", side.name(), wanted_name))
            })?;
        let end_b = ended_buildings.get(&bid).copied();
        let alive = end_b.is_some();
        let hp = end_b.map_or(0, |b| b.life.current);
        let max_hp = end_b
            .map(|b| b.life.maximum)
            .or_else(|| ctx.expanded.building_max_life.get(&bid).copied())
            .ok_or_else(|| Error::internal(format!("missing max_hp for tower {bid}")))?;
        let destroyed_tick = (!alive).then(|| {
            ctx.expanded
                .building_destroyed_tick
                .get(&bid)
                .copied()
                .unwrap_or(ctx.last)
        });
        towers.push(TowerOutcome {
            name: wanted_name,
            alive,
            hp,
            max_hp,
            destroyed_tick,
        });
    }
    Ok(towers)
}

fn build_constructions(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
    building_owners: &BTreeMap<u64, BuildingOwner>,
    ended_buildings: &BTreeMap<u64, &crate::BuildingState>,
) -> Result<Vec<ConstructionOutcome>, Error> {
    let team = team_of(side);
    let mut out = Vec::with_capacity(side_layout.constructions.len());

    for con in &side_layout.constructions {
        let mut segment_ids: Vec<u64> = building_owners
            .iter()
            .filter_map(|(&bid, owner)| {
                matches!(*owner, BuildingOwner::Construction(s, idx) if s == side && idx == con.index)
                    .then_some(bid)
            })
            .collect();
        segment_ids.sort_unstable();
        let min_bid = *segment_ids.first().ok_or_else(|| {
            Error::internal(format!(
                "{} construction {} has no buildings",
                side.name(),
                con.index
            ))
        })?;
        let mut alive_segments = 0_u32;
        let mut hp = 0_i64;
        let mut max_hp = 0_i64;
        let mut destroyed_ticks = Vec::new();
        for bid in segment_ids {
            if let Some(end_b) = ended_buildings.get(&bid).copied() {
                alive_segments += 1;
                hp += i64::from(end_b.life.current);
                max_hp += i64::from(end_b.life.maximum);
            } else {
                let seg_max = ctx
                    .expanded
                    .building_max_life
                    .get(&bid)
                    .copied()
                    .ok_or_else(|| {
                        Error::internal(format!("missing max_hp for construction segment {bid}"))
                    })?;
                max_hp += i64::from(seg_max);
                destroyed_ticks.push(
                    ctx.expanded
                        .building_destroyed_tick
                        .get(&bid)
                        .copied()
                        .unwrap_or(ctx.last),
                );
            }
        }
        destroyed_ticks.sort_unstable();
        let stats_row = find_stat(ctx.ended, team, RecorderKind::Construction, min_bid);
        out.push(ConstructionOutcome {
            index: con.index,
            alive_segments,
            hp: to_i32(hp, "construction hp")?,
            max_hp: to_i32(max_hp, "construction max_hp")?,
            destroyed_ticks,
            damage: stats_row.map_or(0, |r| r.damage),
            damage_real: stats_row.map_or(0, |r| r.damage_real),
            damage_taken: stats_row.map_or(0, |r| r.damage_taken),
            kills: stats_row.map_or(0, |r| r.kills),
        });
    }

    Ok(out)
}

fn summarize_shield_state(
    ctx: &ExpandedContext<'_>,
    identity: &crate::ShieldIdentity,
) -> Result<(bool, i32, i32, Option<u32>), Error> {
    let id = identity.shield_id;
    if let Some(s) = ctx.ended.shields.iter().find(|s| s.shield_id == id) {
        let retained = s.round_policy != crate::ShieldRoundPolicy::DestroyAtRoundEnd;
        return Ok((retained, s.energy.current, s.energy.maximum, None));
    }
    let maximum = ctx
        .shields
        .get(&id)
        .map(|s| s.energy.maximum)
        .or(identity.initial_max_energy)
        .ok_or_else(|| Error::invalid(format!("missing energy maximum for shield {id}")))?;
    let destroyed = ctx
        .expanded
        .shield_destroyed_tick
        .get(&id)
        .copied()
        .ok_or_else(|| Error::invalid(format!("missing destruction of shield {id}")))?;
    Ok((false, 0, maximum, Some(destroyed)))
}

fn build_shields(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
) -> Result<Vec<ShieldOutcome>, Error> {
    let mut out = collect_contraption_shields(ctx, side, side_layout)?;
    out.extend(collect_battle_skill_shields(ctx, side, side_layout)?);
    Ok(out)
}

fn collect_contraption_shields(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
) -> Result<Vec<ShieldOutcome>, Error> {
    let team = team_of(side);
    let mut out = Vec::new();
    for contraption in side_layout.contraptions.iter().filter(|c| {
        scene::contraption_role(ctx.catalog, &c.type_name) == Some(ContraptionRole::Shield)
    }) {
        let identity = ctx
            .identities
            .shields
            .iter()
            .find(|s| {
                s.team_id == team
                    && s.source
                        == ShieldOrigin::Contraption {
                            contraption_index: contraption.index,
                        }
            })
            .ok_or_else(|| {
                Error::invalid(format!("missing team {team} shield {}", contraption.index))
            })?;
        let (retained, energy, max_energy, destroyed_tick) = summarize_shield_state(ctx, identity)?;
        out.push(ShieldOutcome {
            source: ShieldSource::Contraption,
            index: Some(contraption.index),
            ordinal: None,
            retained,
            stats: Some(ShieldOutcomeStats {
                energy,
                max_energy,
                destroyed_tick,
            }),
        });
    }
    Ok(out)
}

fn collect_battle_skill_shields(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
) -> Result<Vec<ShieldOutcome>, Error> {
    let team = team_of(side);
    let mut out = Vec::new();
    for (ordinal, entry) in side_layout.tactics.iter().enumerate() {
        if !scene::is_shield_battle_skill_entry(ctx.catalog, entry) {
            continue;
        }
        let (retained, energy, max_energy, destroyed_tick) =
            crate::outcome::skill_shield(ctx.identities, team, ordinal)
                .map(|s| summarize_shield_state(ctx, s))
                .transpose()?
                .unwrap_or((false, 0, 0, None));
        out.push(ShieldOutcome {
            source: ShieldSource::BattleSkill,
            index: None,
            ordinal: Some(ordinal),
            retained,
            stats: Some(ShieldOutcomeStats {
                energy,
                max_energy,
                destroyed_tick,
            }),
        });
    }

    Ok(out)
}

fn build_interceptors(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
    building_owners: &BTreeMap<u64, BuildingOwner>,
    ended_buildings: &BTreeMap<u64, &crate::BuildingState>,
) -> Result<Vec<InterceptorOutcome>, Error> {
    let retained_list = &ctx.settlement.teams[side.seat()].retained_contraptions;
    let mut out = Vec::new();
    for c in side_layout.contraptions.iter().filter(|c| {
        scene::contraption_role(ctx.catalog, &c.type_name) == Some(ContraptionRole::Interceptor)
    }) {
        let bid = building_owners
            .iter()
            .find_map(|(&bid, owner)| {
                matches!(*owner, BuildingOwner::Interceptor(s, idx) if s == side && idx == c.index)
                    .then_some(bid)
            })
            .ok_or_else(|| {
                Error::internal(format!("{} interceptor {} unmapped", side.name(), c.index))
            })?;
        let end_b = ended_buildings.get(&bid).copied();
        let retained = retained_list.binary_search(&c.index).is_ok();
        let hp = end_b.map_or(0, |b| b.life.current);
        let max_hp = end_b
            .map(|b| b.life.maximum)
            .or_else(|| ctx.expanded.building_max_life.get(&bid).copied())
            .ok_or_else(|| Error::internal(format!("missing max_hp for interceptor {bid}")))?;
        let destroyed_tick = (!retained).then(|| {
            ctx.expanded
                .building_destroyed_tick
                .get(&bid)
                .copied()
                .unwrap_or(ctx.last)
        });
        out.push(InterceptorOutcome {
            index: c.index,
            retained,
            stats: Some(InterceptorOutcomeStats {
                hp,
                max_hp,
                destroyed_tick,
            }),
        });
    }
    Ok(out)
}

fn resolve_missile_target(
    ctx: &ExpandedContext<'_>,
    opp: Side,
    target: Option<ObjectRef>,
    unit_owners: &BTreeMap<u64, UnitOwner>,
    building_owners: &BTreeMap<u64, BuildingOwner>,
    ended_units: &BTreeMap<u64, &LiveUnitState>,
) -> Result<MissileTarget, Error> {
    let target = target.ok_or_else(|| Error::internal("triggered missile missing target"))?;
    match target.kind {
        ObjectKind::Unit => match unit_owners.get(&target.id).copied() {
            Some(UnitOwner::Initial(s, idx)) if s == opp => Ok(MissileTarget::Unit(idx)),
            Some(UnitOwner::Summon(s, ord)) if s == opp => Ok(MissileTarget::Summon(ord)),
            Some(UnitOwner::Dynamic(s, utype)) if s == opp => {
                let name = ctx
                    .catalog
                    .any_unit_name_from_id(utype)
                    .ok_or_else(|| {
                        Error::internal(format!("unknown unit_type_id {utype} for missile target"))
                    })?
                    .to_owned();
                Ok(MissileTarget::Dynamic(name))
            }
            _ => {
                // Fallback if a live/created unit type can be looked up directly.
                let utype = ended_units
                    .get(&target.id)
                    .map(|u| u.unit_type_id)
                    .or_else(|| {
                        ctx.opened
                            .live_units
                            .iter()
                            .find(|u| u.unit_id == target.id)
                            .map(|u| u.unit_type_id)
                    })
                    .or_else(|| {
                        ctx.expanded
                            .unit_created
                            .iter()
                            .find(|c| c.unit_id == target.id)
                            .map(|c| c.unit_type_id)
                    })
                    .ok_or_else(|| {
                        Error::internal(format!(
                            "missile target unit {} could not be resolved",
                            target.id
                        ))
                    })?;
                let name = ctx
                    .catalog
                    .any_unit_name_from_id(utype)
                    .ok_or_else(|| {
                        Error::internal(format!("unknown unit_type_id {utype} for missile target"))
                    })?
                    .to_owned();
                Ok(MissileTarget::Dynamic(name))
            }
        },
        ObjectKind::Building => match building_owners.get(&target.id).copied() {
            Some(BuildingOwner::Construction(s, idx)) if s == opp => {
                Ok(MissileTarget::Construction(idx))
            }
            Some(BuildingOwner::Interceptor(s, idx)) if s == opp => {
                Ok(MissileTarget::Interceptor(idx))
            }
            other => Err(Error::internal(format!(
                "missile target building {} resolved unexpectedly to {other:?}",
                target.id
            ))),
        },
        other => Err(Error::internal(format!(
            "missile target has unsupported object kind {other:?}"
        ))),
    }
}

fn build_missiles(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
    unit_owners: &BTreeMap<u64, UnitOwner>,
    building_owners: &BTreeMap<u64, BuildingOwner>,
    ended_units: &BTreeMap<u64, &LiveUnitState>,
) -> Result<Vec<MissileOutcome>, Error> {
    let team = team_of(side);
    let opp = match side {
        Side::Blue => Side::Red,
        Side::Red => Side::Blue,
    };
    let retained_list = &ctx.settlement.teams[side.seat()].retained_contraptions;

    let mut out = Vec::new();

    for c in side_layout.contraptions.iter().filter(|c| {
        scene::contraption_role(ctx.catalog, &c.type_name) == Some(ContraptionRole::Missile)
    }) {
        let retained = retained_list.binary_search(&c.index).is_ok();
        if retained {
            out.push(MissileOutcome {
                index: c.index,
                retained: true,
                stats: Some(MissileOutcomeStats {
                    status: MissileStatus::Untriggered,
                    triggered_tick: None,
                    resolved_tick: None,
                    target: None,
                    damage_real: None,
                    kills: None,
                }),
            });
            continue;
        }
        let ev = ctx
            .identities
            .missiles
            .iter()
            .find(|m| m.team_id == team && m.contraption_index == c.index)
            .and_then(|m| {
                ctx.expanded
                    .missiles
                    .iter()
                    .find(|e| e.projectile_id == m.projectile_id)
            })
            .ok_or_else(|| {
                Error::invalid(format!(
                    "{} spent missile {} has no release event",
                    side.name(),
                    c.index
                ))
            })?;
        let status = match ev.resolved_tick {
            None => MissileStatus::InFlight,
            Some(_) if ev.intercepted => MissileStatus::Intercepted,
            Some(_) if ev.absorbed_by.is_some() => MissileStatus::Absorbed,
            Some(_) => MissileStatus::Hit,
        };
        let target = resolve_missile_target(
            ctx,
            opp,
            ev.target,
            unit_owners,
            building_owners,
            ended_units,
        )?;
        out.push(MissileOutcome {
            index: c.index,
            retained: false,
            stats: Some(MissileOutcomeStats {
                status,
                triggered_tick: Some(ev.triggered_tick),
                resolved_tick: ev.resolved_tick,
                target: Some(target),
                damage_real: Some(ev.damage_real),
                kills: Some(ev.kills),
            }),
        });
    }

    Ok(out)
}

fn resolve_side_scores(
    ctx: &ExpandedContext<'_>,
    side: Side,
    draft: &DraftSide,
    known_turned_from_opp: i32,
    unit_owners: &BTreeMap<u64, UnitOwner>,
) -> Result<(i32, i32), Error> {
    let team = team_of(side);
    let own_units_sum: i64 = draft
        .units
        .iter()
        .filter_map(|u| u.stats.as_ref().map(|s| i64::from(s.score)))
        .sum();
    let own_summons_sum: i64 = draft.summons.iter().map(|s| i64::from(s.score)).sum();
    let residual = i64::from(draft.raw_score)
        - own_units_sum
        - own_summons_sum
        - i64::from(known_turned_from_opp);

    let mut own_dynamic_alive = false;
    let mut turned_dynamic = Vec::new();
    for unit in &ctx.ended.live_units {
        if unit.team_id != team {
            continue;
        }
        if matches!(
            unit_owners.get(&unit.unit_id),
            Some(UnitOwner::Dynamic(_, _))
        ) {
            if unit.original_team_id == team {
                own_dynamic_alive = true;
            } else {
                turned_dynamic.push(unit);
            }
        }
    }

    let (dynamic_score, dyn_turned_score) = if turned_dynamic.is_empty() {
        (residual, 0_i64)
    } else if !own_dynamic_alive {
        (0_i64, residual)
    } else {
        let mut turned_sum = 0_i64;
        for u in turned_dynamic {
            let level = if ctx
                .catalog
                .reactor_damage_scores(u.unit_type_id)
                .is_some_and(|row| row.iter().all(|v| *v == row[0]))
            {
                None
            } else {
                Some(1)
            };
            turned_sum += ctx
                .catalog
                .reactor_damage_score(reactor_damage::Survivor {
                    unit_type: u.unit_type_id,
                    level,
                    support: true,
                    reborn: u.rebirth_count > 0,
                    team_changed: true,
                })
                .map_err(Error::internal)?;
        }
        (residual - turned_sum, turned_sum)
    };

    Ok((
        to_i32(dynamic_score, &format!("{}.dynamic_score", side.name()))?,
        to_i32(
            i64::from(known_turned_from_opp) + dyn_turned_score,
            &format!("{}.turned_score", side.name()),
        )?,
    ))
}
