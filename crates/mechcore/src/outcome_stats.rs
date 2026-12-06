//! Shared Level 0 entity-level expanded `outcome` extraction for both
//! on-disk/in-memory [`mechcore_mcfr::Recording`] and streaming
//! [`mechcore_simulation::SettlementEvidence`].

use std::collections::{BTreeMap, BTreeSet};

use mechcore_document::{
    BattleSkillEntry, ConstructionOutcome, FightOutcome, InterceptorOutcome,
    InterceptorOutcomeStats, Layout, MissileOutcome, MissileOutcomeStats, MissileStatus,
    MissileTarget, OilOutcome, OutcomeSide, Position, SHIELD_AIRDROP_SKILL, ShieldOutcome,
    ShieldOutcomeStats, ShieldSource, Standing, SummonOutcome, TowerName, TowerOutcome,
    UnitOutcome, UnitOutcomeStats, catalog, reactor_damage, skill_effects,
};
use mechcore_mcfr::{
    DamageStatistics, LiveUnitState, ObjectKind, ObjectRef, RecorderKind, Settlement,
    ShieldSourceKind, ShieldState, WorldSnapshot,
};
use mechcore_simulation::ExpandedEvidence;

use crate::{cli::Failure, scene, side::Side};

pub(crate) type OilOutcomeMap = BTreeMap<usize, (bool, BTreeMap<u32, Vec<u32>>)>;

const ONE: i64 = 1 << 32;

#[derive(Clone, Copy)]
pub(crate) struct ExpandedContext<'a> {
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

fn raw_pos(position: Position, side: Side) -> (i64, i64) {
    let (x, z) = scene::world(position, side);
    (x * ONE, z * ONE)
}

fn dist_sq_q32(a: (i64, i64), b: (i64, i64)) -> i128 {
    let dx = i128::from(a.0) - i128::from(b.0);
    let dz = i128::from(a.1) - i128::from(b.1);
    dx * dx + dz * dz
}

fn to_i32(value: i64, label: &str) -> Result<i32, Failure> {
    i32::try_from(value)
        .map_err(|_| Failure::failed(format!("{label} value {value} exceeds i32 range")))
}

/// Extracts dense, invariant-checked expanded `FightOutcome` from unified evidence.
pub(crate) fn build_expanded_outcome(
    ctx: &ExpandedContext<'_>,
    base_core_damage: [i32; 2],
    base_exp: [&[i32]; 2],
    base_oils: [&OilOutcomeMap; 2],
) -> Result<FightOutcome, Failure> {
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

struct SummonSlot {
    side: Side,
    ordinal: usize,
    unit_type_id: u32,
    center: (i64, i64),
    lands_tick: u64,
    interval_ticks: u64,
    max_count: u32,
    half_span: i128,
    assigned: u32,
}

fn collect_summon_slots(layout: &Layout) -> Result<Vec<SummonSlot>, Failure> {
    let mut summon_slots = Vec::new();
    for side in Side::BOTH {
        for (ordinal, entry) in scene::side_of(layout, side)
            .battle_skills
            .iter()
            .enumerate()
        {
            let BattleSkillEntry::Release(release) = entry else {
                continue;
            };
            let Some(skill_id) = mechcore_document::catalog::battle_skill_id(&release.type_name)
            else {
                continue;
            };
            let Some(info) = skill_effects::summon_skill_info(skill_id).map_err(Failure::failed)?
            else {
                continue;
            };
            let [pos] = release.positions.as_slice() else {
                return Err(Failure::failed(format!(
                    "{} summon battle_skills[{ordinal}] has {} positions",
                    side.name(),
                    release.positions.len()
                )));
            };
            let half_span = i128::from(info.spawn_radius_q32.saturating_add(ONE));
            summon_slots.push(SummonSlot {
                side,
                ordinal,
                unit_type_id: info.unit_type_id,
                center: raw_pos(*pos, side),
                lands_tick: info.lands_tick,
                interval_ticks: info.interval_ticks,
                max_count: info.max_count,
                half_span,
                assigned: 0,
            });
        }
    }
    Ok(summon_slots)
}

fn classify_units(ctx: &ExpandedContext<'_>) -> Result<BTreeMap<u64, UnitOwner>, Failure> {
    let mut owners = BTreeMap::new();
    for unit in &ctx.opened.live_units {
        if let Some(&(side, index)) = ctx.formations.get(&unit.formation_id) {
            owners.insert(unit.unit_id, UnitOwner::Initial(side, index));
        }
    }

    let mut summon_slots = collect_summon_slots(ctx.layout)?;

    for created in &ctx.expanded.unit_created {
        if owners.contains_key(&created.unit_id) {
            continue;
        }
        let Some(side) = side_from_team(created.team_id) else {
            return Err(Failure::refused(format!(
                "unit {} created on invalid team {}",
                created.unit_id, created.team_id
            )));
        };
        let created_tick = u64::from(created.tick);
        let mut best: Option<(usize, i128, usize)> = None;
        for (slot_idx, slot) in summon_slots.iter().enumerate() {
            if slot.side != side
                || slot.unit_type_id != created.unit_type_id
                || slot.assigned >= slot.max_count
                || created_tick < slot.lands_tick
            {
                continue;
            }
            let tick_ok = if slot.interval_ticks > 0 {
                (created_tick - slot.lands_tick).is_multiple_of(slot.interval_ticks)
            } else {
                created_tick == slot.lands_tick
            };
            if !tick_ok {
                continue;
            }
            let dx = (i128::from(created.position.x) - i128::from(slot.center.0)).abs();
            let dz = (i128::from(created.position.z) - i128::from(slot.center.1)).abs();
            let d2 = dx * dx + dz * dz;
            if dx <= slot.half_span
                && dz <= slot.half_span
                && best.is_none_or(|(_, best_d2, best_ord)| {
                    d2 < best_d2 || (d2 == best_d2 && slot.ordinal < best_ord)
                })
            {
                best = Some((slot_idx, d2, slot.ordinal));
            }
        }
        if let Some((slot_idx, _, ord)) = best {
            summon_slots[slot_idx].assigned += 1;
            owners.insert(created.unit_id, UnitOwner::Summon(side, ord));
        } else {
            owners.insert(
                created.unit_id,
                UnitOwner::Dynamic(side, created.unit_type_id),
            );
        }
    }

    Ok(owners)
}

fn classify_buildings(ctx: &ExpandedContext<'_>) -> Result<BTreeMap<u64, BuildingOwner>, Failure> {
    let mut owners = BTreeMap::new();
    let mut used = BTreeSet::new();

    for side in Side::BOTH {
        let team = team_of(side);
        let side_layout = scene::side_of(ctx.layout, side);

        // Towers: exactly 2 buildings with building_type_id 1 (EnergyTower) and 2 (ResearchCenter).
        for (bt_id, name) in [
            (1_u32, TowerName::EnergyTower),
            (2, TowerName::ResearchCenter),
        ] {
            let found: Vec<u64> = ctx
                .opened
                .buildings
                .iter()
                .filter(|b| b.team_id == team && b.building_type_id == bt_id)
                .map(|b| b.building_id)
                .collect();
            let [bid] = found[..] else {
                return Err(Failure::refused(format!(
                    "{} holds {} buildings for tower {:?}, expected 1",
                    side.name(),
                    found.len(),
                    name
                )));
            };
            used.insert(bid);
            owners.insert(bid, BuildingOwner::Tower(side, name));
        }

        // Constructions: match exact world segment coordinates in building_type_id == 3.
        for con in &side_layout.constructions {
            let offsets =
                catalog::construction_segment_offsets(&con.type_name).ok_or_else(|| {
                    Failure::failed(format!("unknown construction type {:?}", con.type_name))
                })?;
            let center = raw_pos(con.position, side);
            for &offset in offsets {
                let target_pos = (center.0 + offset * ONE, center.1);
                let found = ctx.opened.buildings.iter().find(|b| {
                    b.team_id == team
                        && b.building_type_id == 3
                        && !used.contains(&b.building_id)
                        && (b.position.x, b.position.z) == target_pos
                });
                let Some(b) = found else {
                    return Err(Failure::refused(format!(
                        "{} construction {} segment missing from opened buildings",
                        side.name(),
                        con.index
                    )));
                };
                used.insert(b.building_id);
                owners.insert(b.building_id, BuildingOwner::Construction(side, con.index));
            }
        }

        // Interceptors: remaining contraptions matched by exact world position.
        for contraption in side_layout
            .contraptions
            .iter()
            .filter(|c| c.type_name == "interceptor")
        {
            let target_pos = raw_pos(contraption.position, side);
            let found = ctx.opened.buildings.iter().find(|b| {
                b.team_id == team
                    && b.building_type_id == 3
                    && !used.contains(&b.building_id)
                    && (b.position.x, b.position.z) == target_pos
            });
            let Some(b) = found else {
                return Err(Failure::refused(format!(
                    "{} interceptor {} missing from opened buildings",
                    side.name(),
                    contraption.index
                )));
            };
            used.insert(b.building_id);
            owners.insert(
                b.building_id,
                BuildingOwner::Interceptor(side, contraption.index),
            );
        }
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
) -> Result<LifecycleStats, Failure> {
    let mut stats = LifecycleStats::default();
    for &uid in member_ids {
        let end_state = ended_units.get(&uid).copied();
        let member_max = end_state
            .map(|u| u.life.maximum)
            .or_else(|| ctx.expanded.unit_max_life.get(&uid).copied())
            .ok_or_else(|| Failure::refused(format!("missing max_hp for unit {uid}")))?;
        stats.max_hp += i64::from(member_max);

        let reborn_on_orig = ctx.expanded.units_seen_reborn_on_orig.contains(&uid);
        if reborn_on_orig {
            let first_death = ctx
                .expanded
                .unit_deaths
                .get(&uid)
                .and_then(|ticks| ticks.first().copied())
                .ok_or_else(|| {
                    Failure::failed(format!("reborn unit {uid} missing first death tick"))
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
                let s = reactor_damage::score(reactor_damage::Survivor {
                    unit_type: u.unit_type_id,
                    level: Some(level),
                    support,
                    reborn: u.rebirth_count > 0,
                    team_changed: false,
                })
                .map_err(Failure::failed)?;
                stats.score += s;
            }
            Some(u) => {
                stats.alive_turned += 1;
                let exit = last_exit_tick(ctx, uid, orig_team).ok_or_else(|| {
                    Failure::failed(format!("turned unit {uid} missing team-change tick"))
                })?;
                if reborn_on_orig {
                    stats.reborn_death_ticks.push(exit);
                } else {
                    stats.death_ticks.push(exit);
                }
                let ts = reactor_damage::score(reactor_damage::Survivor {
                    unit_type: u.unit_type_id,
                    level: Some(level),
                    support,
                    reborn: u.rebirth_count > 0,
                    team_changed: true,
                })
                .map_err(Failure::failed)?;
                stats.turned_score += ts;
            }
            None => {
                let exit = last_exit_tick(ctx, uid, orig_team).ok_or_else(|| {
                    Failure::failed(format!("dead unit {uid} missing exit/death tick"))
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
) -> Result<DraftSide, Failure> {
    let side_layout = scene::side_of(ctx.layout, side);
    let ended_units: BTreeMap<u64, &LiveUnitState> = ctx
        .ended
        .live_units
        .iter()
        .map(|u| (u.unit_id, u))
        .collect();
    let ended_buildings: BTreeMap<u64, &mechcore_mcfr::BuildingState> = ctx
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
) -> Result<(Vec<UnitOutcome>, i32), Failure> {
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
                Failure::failed(format!(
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
) -> Result<(Vec<SummonOutcome>, i32), Failure> {
    let team = team_of(side);
    let mut out = Vec::new();
    let mut turned_total = 0_i64;

    for (ordinal, entry) in side_layout.battle_skills.iter().enumerate() {
        let BattleSkillEntry::Release(release) = entry else {
            continue;
        };
        let Some(skill_id) = mechcore_document::catalog::battle_skill_id(&release.type_name) else {
            continue;
        };
        if skill_effects::summon_skill_info(skill_id)
            .map_err(Failure::failed)?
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
    ended_buildings: &BTreeMap<u64, &mechcore_mcfr::BuildingState>,
) -> Result<Vec<TowerOutcome>, Failure> {
    let mut towers = Vec::with_capacity(2);
    for wanted_name in [TowerName::EnergyTower, TowerName::ResearchCenter] {
        let bid = building_owners
            .iter()
            .find_map(|(&bid, owner)| {
                matches!(*owner, BuildingOwner::Tower(s, name) if s == side && name == wanted_name)
                    .then_some(bid)
            })
            .ok_or_else(|| {
                Failure::failed(format!("{} tower {:?} unmapped", side.name(), wanted_name))
            })?;
        let end_b = ended_buildings.get(&bid).copied();
        let alive = end_b.is_some();
        let hp = end_b.map_or(0, |b| b.life.current);
        let max_hp = end_b
            .map(|b| b.life.maximum)
            .or_else(|| ctx.expanded.building_max_life.get(&bid).copied())
            .ok_or_else(|| Failure::failed(format!("missing max_hp for tower {bid}")))?;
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
    ended_buildings: &BTreeMap<u64, &mechcore_mcfr::BuildingState>,
) -> Result<Vec<ConstructionOutcome>, Failure> {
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
            Failure::failed(format!(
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
                        Failure::failed(format!("missing max_hp for construction segment {bid}"))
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
    fs: &ShieldState,
) -> (bool, i32, i32, Option<u32>) {
    let end_s = ctx
        .ended
        .shields
        .iter()
        .find(|s| s.shield_id == fs.shield_id);
    let retained = end_s
        .is_some_and(|s| s.round_policy != mechcore_mcfr::ShieldRoundPolicy::DestroyAtRoundEnd);
    if let Some(s) = end_s {
        (retained, s.energy.current, s.energy.maximum, None)
    } else {
        let destroyed_tick = ctx
            .expanded
            .shield_destroyed_tick
            .get(&fs.shield_id)
            .copied()
            .unwrap_or(ctx.last);
        (retained, 0, fs.energy.maximum, Some(destroyed_tick))
    }
}

fn build_shields(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
) -> Result<Vec<ShieldOutcome>, Failure> {
    let mut out = collect_contraption_shields(ctx, side, side_layout)?;
    out.extend(collect_battle_skill_shields(ctx, side, side_layout)?);
    Ok(out)
}

fn collect_contraption_shields(
    ctx: &ExpandedContext<'_>,
    side: Side,
    side_layout: &mechcore_document::Side,
) -> Result<Vec<ShieldOutcome>, Failure> {
    let team = team_of(side);
    let mut out = Vec::new();
    for contraption in side_layout
        .contraptions
        .iter()
        .filter(|c| c.type_name == "shield")
    {
        let pos = raw_pos(contraption.position, side);
        let found: Vec<&ShieldState> = ctx
            .opened
            .shields
            .iter()
            .filter(|s| {
                s.team_id == team
                    && s.source_kind == ShieldSourceKind::Contraption
                    && (s.position.x, s.position.z) == pos
            })
            .collect();
        let [first_s] = found[..] else {
            return Err(Failure::refused(format!(
                "{} contraption shield {} matched {} opened shields",
                side.name(),
                contraption.index,
                found.len()
            )));
        };
        let (retained, energy, max_energy, destroyed_tick) = summarize_shield_state(ctx, first_s);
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
) -> Result<Vec<ShieldOutcome>, Failure> {
    let team = team_of(side);
    let mut out = Vec::new();
    let mut standing_ids = Vec::new();

    for entry in &side_layout.battle_skills {
        if let BattleSkillEntry::Standing(Standing::Shield { position }) = entry {
            let pos = raw_pos(*position, side);
            standing_ids.extend(
                ctx.opened
                    .shields
                    .iter()
                    .filter(|s| {
                        s.team_id == team
                            && s.source_kind == ShieldSourceKind::CommanderSkill
                            && (s.position.x, s.position.z) == pos
                    })
                    .map(|s| s.shield_id),
            );
        }
    }

    for (ordinal, entry) in side_layout.battle_skills.iter().enumerate() {
        let first_s: Option<&ShieldState> = match entry {
            BattleSkillEntry::Standing(Standing::Shield { position }) => {
                let pos = raw_pos(*position, side);
                let found: Vec<&ShieldState> = ctx
                    .opened
                    .shields
                    .iter()
                    .filter(|s| {
                        s.team_id == team
                            && s.source_kind == ShieldSourceKind::CommanderSkill
                            && (s.position.x, s.position.z) == pos
                    })
                    .collect();
                let [shield] = found[..] else {
                    return Err(Failure::refused(format!(
                        "{} standing shield [{ordinal}] matched {} opened shields",
                        side.name(),
                        found.len()
                    )));
                };
                Some(shield)
            }
            BattleSkillEntry::Release(r)
                if mechcore_document::catalog::battle_skill_id(&r.type_name)
                    == Some(SHIELD_AIRDROP_SKILL) =>
            {
                let [pos] = r.positions.as_slice() else {
                    return Err(Failure::failed("shield_airdrop release expects 1 position"));
                };
                let pos = raw_pos(*pos, side);
                let made: Vec<&ShieldState> = ctx
                    .shields
                    .values()
                    .filter(|s| {
                        s.team_id == team
                            && s.source_kind == ShieldSourceKind::CommanderSkill
                            && (s.position.x, s.position.z) == pos
                            && !standing_ids.contains(&s.shield_id)
                    })
                    .collect();
                if made.len() > 1 {
                    return Err(Failure::refused(format!(
                        "{} shield_airdrop [{ordinal}] matched {} shields",
                        side.name(),
                        made.len()
                    )));
                }
                made.into_iter().next()
            }
            _ => continue,
        };

        let (retained, energy, max_energy, destroyed_tick) = if let Some(fs) = first_s {
            summarize_shield_state(ctx, fs)
        } else {
            (false, 0, 0, None)
        };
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
    ended_buildings: &BTreeMap<u64, &mechcore_mcfr::BuildingState>,
) -> Result<Vec<InterceptorOutcome>, Failure> {
    let retained_list = &ctx.settlement.teams[side.seat()].retained_contraptions;
    let mut out = Vec::new();
    for c in side_layout
        .contraptions
        .iter()
        .filter(|c| c.type_name == "interceptor")
    {
        let bid = building_owners
            .iter()
            .find_map(|(&bid, owner)| {
                matches!(*owner, BuildingOwner::Interceptor(s, idx) if s == side && idx == c.index)
                    .then_some(bid)
            })
            .ok_or_else(|| {
                Failure::failed(format!("{} interceptor {} unmapped", side.name(), c.index))
            })?;
        let end_b = ended_buildings.get(&bid).copied();
        let retained = retained_list.binary_search(&c.index).is_ok();
        let hp = end_b.map_or(0, |b| b.life.current);
        let max_hp = end_b
            .map(|b| b.life.maximum)
            .or_else(|| ctx.expanded.building_max_life.get(&bid).copied())
            .ok_or_else(|| Failure::failed(format!("missing max_hp for interceptor {bid}")))?;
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
) -> Result<MissileTarget, Failure> {
    let target = target.ok_or_else(|| Failure::failed("triggered missile missing target"))?;
    match target.kind {
        ObjectKind::Unit => match unit_owners.get(&target.id).copied() {
            Some(UnitOwner::Initial(s, idx)) if s == opp => Ok(MissileTarget::Unit(idx)),
            Some(UnitOwner::Summon(s, ord)) if s == opp => Ok(MissileTarget::Summon(ord)),
            Some(UnitOwner::Dynamic(s, utype)) if s == opp => {
                let name = catalog::any_unit_name_from_id(utype).ok_or_else(|| {
                    Failure::failed(format!("unknown unit_type_id {utype} for missile target"))
                })?;
                Ok(MissileTarget::Dynamic(name.to_owned()))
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
                        Failure::failed(format!(
                            "missile target unit {} could not be resolved",
                            target.id
                        ))
                    })?;
                let name = catalog::any_unit_name_from_id(utype).ok_or_else(|| {
                    Failure::failed(format!("unknown unit_type_id {utype} for missile target"))
                })?;
                Ok(MissileTarget::Dynamic(name.to_owned()))
            }
        },
        ObjectKind::Building => match building_owners.get(&target.id).copied() {
            Some(BuildingOwner::Construction(s, idx)) if s == opp => {
                Ok(MissileTarget::Construction(idx))
            }
            Some(BuildingOwner::Interceptor(s, idx)) if s == opp => {
                Ok(MissileTarget::Interceptor(idx))
            }
            other => Err(Failure::failed(format!(
                "missile target building {} resolved unexpectedly to {other:?}",
                target.id
            ))),
        },
        other => Err(Failure::failed(format!(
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
) -> Result<Vec<MissileOutcome>, Failure> {
    let team = team_of(side);
    let opp = match side {
        Side::Blue => Side::Red,
        Side::Red => Side::Blue,
    };
    let retained_list = &ctx.settlement.teams[side.seat()].retained_contraptions;
    let mut used_projectiles = BTreeSet::new();
    let mut out = Vec::new();

    for c in side_layout
        .contraptions
        .iter()
        .filter(|c| c.type_name == "missile")
    {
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
        let pos = raw_pos(c.position, side);
        let ev = ctx
            .expanded
            .missiles
            .iter()
            .filter(|m| m.team_id == team && !used_projectiles.contains(&m.projectile_id))
            .min_by_key(|m| {
                (
                    dist_sq_q32((m.spawn_position.x, m.spawn_position.z), pos),
                    m.triggered_tick,
                    m.projectile_id,
                )
            })
            .ok_or_else(|| {
                Failure::refused(format!(
                    "{} spent missile {} has no triggered projectile event",
                    side.name(),
                    c.index
                ))
            })?;
        used_projectiles.insert(ev.projectile_id);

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
) -> Result<(i32, i32), Failure> {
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
            let level = if reactor_damage::scores(u.unit_type_id)
                .is_some_and(|row| row.iter().all(|v| *v == row[0]))
            {
                None
            } else {
                Some(1)
            };
            turned_sum += reactor_damage::score(reactor_damage::Survivor {
                unit_type: u.unit_type_id,
                level,
                support: true,
                reborn: u.rebirth_count > 0,
                team_changed: true,
            })
            .map_err(Failure::failed)?;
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
