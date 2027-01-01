//! Project live and recorded settlement evidence into compact or expanded fights.

mod scene;
mod stats;

use std::{collections::BTreeMap, sync::Arc};

use crate::{Error, Side};
use mechcore_document::{
    CompiledRules, Fight, FightHash, FightKind, FightOutcome, InterceptorOutcome, Layout,
    MissileOutcome, OilOutcome, OutcomeSide, ShieldOutcome, ShieldSource, Source, UnitOutcome,
    reactor_damage, validate_fight_with,
};
use mechcore_frame::{
    Identities, SettlementEvidence, ShieldOrigin, ShieldRoundPolicy, TerrainOrigin, TerrainType,
    WorldSnapshot,
};
use mechcore_modpack::ContraptionKind;
use stats::{ExpandedContext, OilOutcomeMap, build_expanded_outcome};

/// Q32.32 fixed-point unit (`1.0`).
const ONE: i64 = 1 << 32;

type BattleSkillOutcomeReading = (bool, BTreeMap<u32, Vec<u32>>);

/// One side's share of the reading, each result beside the layout entry it
/// belongs to; `None` is a result `unresolved` names.
struct SideReading {
    core_damage: Option<i64>,
    /// Post-fight final experience for each `units` placement in layout order.
    exp: Vec<Option<i32>>,
    /// Retention per `contraptions` entry in layout order.
    contraptions: Vec<Option<bool>>,
    /// `(retained, grid_rows)` per `battle_skills` entry in layout order.
    battle_skills: Vec<Option<BattleSkillOutcomeReading>>,
}

pub(crate) fn observed_with(
    catalog: &Arc<CompiledRules>,
    layout: Layout,
    facts: SettlementEvidence,
    tick: u32,
) -> Result<Fight, Error> {
    project(catalog, layout, facts, tick, Source::Simulator, None, false)
}

pub(crate) fn observed_expanded_with(
    catalog: &Arc<CompiledRules>,
    layout: Layout,
    facts: SettlementEvidence,
    tick: u32,
) -> Result<Fight, Error> {
    project(catalog, layout, facts, tick, Source::Simulator, None, true)
}

pub(crate) fn project(
    catalog: &Arc<CompiledRules>,
    layout: Layout,
    mut facts: SettlementEvidence,
    last: u32,
    source: Source,
    hash: Option<FightHash>,
    expanded: bool,
) -> Result<Fight, Error> {
    catalog
        .check_document_build(&layout.game_build)
        .map_err(Error::refused)?;
    let settlement = &facts.settlement;
    facts.last.formations.clone_from(&settlement.formations);
    let formations = scene::formations(&facts.identities);
    let mut unresolved = Vec::new();
    let scores = scores(settlement)?;
    let damage = match scores {
        [Some(blue), Some(red)] => {
            let (blue, red) = reactor_damage::damage(blue, red);
            [Some(blue), Some(red)]
        }
        _ => [None, None],
    };
    let scene = Scene {
        formations: &formations,
        opened: &facts.first,
        ended: &facts.last,
        identities: &facts.identities,
    };
    let blue = scene::side_of(&layout, Side::Blue)?;
    let red = scene::side_of(&layout, Side::Red)?;
    let [blue_reading, red_reading] =
        [(Side::Blue, blue), (Side::Red, red)].map(|(side, side_layout)| SideReading {
            core_damage: damage[side.seat()],
            exp: experience(catalog, side_layout, side, &scene, &mut unresolved),
            contraptions: contraptions(side_layout, side, settlement),
            battle_skills: battle_skills(catalog, side_layout, side, &scene, &mut unresolved),
        });
    if !unresolved.is_empty() {
        return Err(Error::refused(format!(
            "unresolved settlement evidence: {}",
            unresolved.join("; ")
        )));
    }
    let seed = layout
        .seed
        .ok_or_else(|| Error::refused("fight layout has no seed"))?;
    let outcome = if expanded {
        let stats = facts.expanded.as_ref().ok_or_else(|| {
            Error::refused("expanded outcome requires expanded settlement evidence")
        })?;
        let (blue_exps, blue_oils) = side_exp_and_oils(catalog, blue, &blue_reading)?;
        let (red_exps, red_oils) = side_exp_and_oils(catalog, red, &red_reading)?;
        let blue_side = outcome_side(catalog, blue, blue_reading)?;
        let red_side = outcome_side(catalog, red, red_reading)?;
        let ctx = ExpandedContext {
            catalog,
            identities: &facts.identities,
            layout: &layout,
            formations: &formations,
            opened: &facts.first,
            ended: &facts.last,
            shields: &stats.shields,
            settlement: &facts.settlement,
            expanded: stats,
            last,
        };
        build_expanded_outcome(
            &ctx,
            [blue_side.core_damage, red_side.core_damage],
            [&blue_exps, &red_exps],
            [&blue_oils, &red_oils],
        )?
    } else {
        FightOutcome {
            blue: outcome_side(catalog, blue, blue_reading)?,
            red: outcome_side(catalog, red, red_reading)?,
        }
    };
    let fight = Fight {
        kind: FightKind::Fight,
        game_build: layout.game_build,
        map: layout.map,
        seed,
        round: layout.round,
        source,
        trajectory: hash.map(|hash| mechcore_document::fight::Trajectory { ticks: last, hash }),
        // A recording answers queries; which ones a fixture asks is the
        // fixture's.
        asserts: Vec::new(),
        outcome,
        sides: layout.sides,
        structure_levels: layout.structure_levels,
    };
    validate_fight_with(catalog, &fight)
        .map_err(|error| Error::failed(format!("the fight read is not a valid fight: {error}")))?;
    Ok(fight.normalized())
}

fn side_exp_and_oils(
    catalog: &CompiledRules,
    side: &mechcore_document::Side,
    read: &SideReading,
) -> Result<(Vec<i32>, OilOutcomeMap), Error> {
    let answered = || Error::failed("a result was left unanswered with nothing unresolved");
    let exps = read
        .exp
        .iter()
        .map(|exp| exp.ok_or_else(answered))
        .collect::<Result<Vec<_>, _>>()?;
    let mut oils = BTreeMap::new();
    for ((ordinal, entry), outcome) in side.tactics.iter().enumerate().zip(&read.battle_skills) {
        let (retained, grid_rows) = outcome.as_ref().ok_or_else(answered)?;
        if scene::is_oil_release_entry(catalog, entry) {
            oils.insert(ordinal, (*retained, grid_rows.clone()));
        }
    }
    Ok((exps, oils))
}

/// Builds one side's `OutcomeSide` from the layout side and recorded readings.
fn outcome_side(
    catalog: &CompiledRules,
    side: &mechcore_document::Side,
    read: SideReading,
) -> Result<OutcomeSide, Error> {
    let answered = || Error::failed("a result was left unanswered with nothing unresolved");
    let core_damage = read.core_damage.ok_or_else(answered)?;
    let core_damage = i32::try_from(core_damage)
        .map_err(|_| Error::failed(format!("core damage {core_damage} is out of range")))?;

    let mut units = Vec::new();
    for (unit, exp) in side.units.iter().zip(read.exp) {
        let after = exp.ok_or_else(answered)?;
        let before = unit.exp.map_or(0, |e| e.current);
        if after != before {
            units.push(UnitOutcome {
                index: unit.index,
                exp: after,
                stats: None,
            });
        }
    }

    let mut shields = Vec::new();
    let mut interceptors = Vec::new();
    let mut missiles = Vec::new();
    for (contraption, retained) in side.contraptions.iter().zip(read.contraptions) {
        let retained = retained.ok_or_else(answered)?;
        if !retained {
            match catalog.contraption_kind(&contraption.type_name) {
                Some(ContraptionKind::Shield) => shields.push(ShieldOutcome {
                    source: ShieldSource::Contraption,
                    index: Some(contraption.index),
                    ordinal: None,
                    retained: false,
                    stats: None,
                }),
                Some(ContraptionKind::Interceptor) => interceptors.push(InterceptorOutcome {
                    index: contraption.index,
                    retained: false,
                    stats: None,
                }),
                Some(ContraptionKind::Missile) => missiles.push(MissileOutcome {
                    index: contraption.index,
                    retained: false,
                    stats: None,
                }),
                None => {
                    return Err(Error::failed(format!(
                        "unsupported contraption type {:?} in outcome",
                        contraption.type_name
                    )));
                }
            }
        }
    }

    let mut oils = Vec::new();
    for ((ordinal, entry), outcome) in side.tactics.iter().enumerate().zip(read.battle_skills) {
        let (retained, grid_rows) = outcome.ok_or_else(answered)?;
        if scene::is_shield_battle_skill_entry(catalog, entry) {
            if !retained {
                shields.push(ShieldOutcome {
                    source: ShieldSource::BattleSkill,
                    index: None,
                    ordinal: Some(ordinal),
                    retained: false,
                    stats: None,
                });
            }
            continue;
        }
        if scene::is_oil_release_entry(catalog, entry) {
            oils.push(OilOutcome {
                ordinal,
                grid_rows,
                retained,
            });
        }
    }

    Ok(OutcomeSide {
        core_damage,
        score: None,
        dynamic_score: None,
        turned_score: None,
        units,
        summons: Vec::new(),
        towers: Vec::new(),
        constructions: Vec::new(),
        shields,
        interceptors,
        missiles,
        oils,
    })
}

/// What every reading of one side is taken against.
struct Scene<'a> {
    formations: &'a BTreeMap<u64, (Side, i32)>,
    opened: &'a WorldSnapshot,
    ended: &'a WorldSnapshot,
    identities: &'a Identities,
}

/// The team a side is recorded under.
const fn team(side: Side) -> u32 {
    match side {
        Side::Blue => 0,
        Side::Red => 1,
    }
}

/// The native scores, recorded after exit independently of combat ticks.
fn scores(settlement: &mechcore_frame::Settlement) -> Result<[Option<i64>; 2], Error> {
    settlement
        .validate()
        .map_err(|error| Error::refused(error.to_string()))?;
    Ok([
        Some(i64::from(settlement.teams[0].score)),
        Some(i64::from(settlement.teams[1].score)),
    ])
}

/// Each unit's experience: layout before, recorded settlement after and maximum.
/// The first snapshot checks the layout pairing; no final value is inferred
/// from a combat snapshot or truncated by the consumer.
fn experience(
    catalog: &CompiledRules,
    side_layout: &mechcore_document::Side,
    side: Side,
    scene: &Scene,
    unresolved: &mut Vec<String>,
) -> Vec<Option<i32>> {
    let recorded = |snapshot: &WorldSnapshot, formation: u64| {
        snapshot
            .formations
            .iter()
            .find(|row| row.formation_id == formation)
            .copied()
    };
    let whole = |raw: i64| (raw % ONE == 0).then_some(raw / ONE);
    let gained = |raw: i64| if raw == -ONE { Some(0) } else { whole(raw) };
    side_layout
        .units
        .iter()
        .map(|placement| {
            let at = format!(
                "{} units index {} ({}) exp",
                side.name(),
                placement.index,
                placement.type_name
            );
            let answer = unit_experience(
                catalog,
                placement,
                side,
                scene,
                &recorded,
                [&gained, &gained, &whole],
            );
            answer
                .map_err(|reason| unresolved.push(format!("{at}: {reason}")))
                .ok()
        })
        .collect()
}

fn unit_experience(
    catalog: &CompiledRules,
    placement: &mechcore_document::UnitPlacement,
    side: Side,
    scene: &Scene,
    recorded: &dyn Fn(&WorldSnapshot, u64) -> Option<mechcore_frame::FormationState>,
    [gained, final_value, whole]: [&dyn Fn(i64) -> Option<i64>; 3],
) -> Result<i32, String> {
    let formation = scene
        .formations
        .iter()
        .find(|(_, owner)| **owner == (side, placement.index))
        .map(|(formation, _)| *formation)
        .ok_or("no recorded formation is this placement's")?;
    let (Some(opened), Some(ended)) = (
        recorded(scene.opened, formation),
        recorded(scene.ended, formation),
    ) else {
        return Err(format!(
            "formation {formation} has no experience row at the first or the last tick"
        ));
    };
    let level = placement.level.unwrap_or(1);
    let bar = catalog
        .experience_full(&placement.type_name, level)
        .ok_or_else(|| format!("the table holds no bar for level {level}"))?;
    let before = placement.exp.map_or(0, |exp| exp.current);
    let to_i32 = |value: i64| i32::try_from(value).ok();
    let opened_with = gained(opened.experience).and_then(to_i32);
    if opened_with != Some(before) {
        return Err(format!(
            "formation {formation} opens the fight holding {} raw, and the layout says {before}",
            opened.experience
        ));
    }
    let maximum = whole(ended.max_experience).and_then(to_i32);
    if maximum != Some(bar) {
        return Err(format!(
            "formation {formation}'s bar is {} raw, and level {level}'s is {bar}",
            ended.max_experience
        ));
    }
    let after = final_value(ended.experience)
        .and_then(to_i32)
        .ok_or_else(|| {
            format!(
                "formation {formation} ends holding {} raw, which is no experience",
                ended.experience
            )
        })?;
    if after > bar {
        return Err(format!(
            "formation {formation} ends holding {after}, past its bar {bar}, which the build \
             does not allow"
        ));
    }
    if after < before {
        return Err(format!(
            "formation {formation} ends holding {after}, less than the {before} it opened with"
        ));
    }
    Ok(after)
}

/// Each deployment's retention, from the native final contraption records.
fn contraptions(
    side_layout: &mechcore_document::Side,
    side: Side,
    settlement: &mechcore_frame::Settlement,
) -> Vec<Option<bool>> {
    let retained = &settlement.teams[side.seat()].retained_contraptions;
    side_layout
        .contraptions
        .iter()
        .map(|placed| Some(retained.binary_search(&placed.index).is_ok()))
        .collect()
}

/// Whether a shield stands at the end and carries into the next round.
fn stands(ended: &WorldSnapshot, shield: u64) -> bool {
    ended.shields.iter().any(|standing| {
        standing.shield_id == shield
            && standing.round_policy != ShieldRoundPolicy::DestroyAtRoundEnd
    })
}

/// Identify each standing object by its layout ordinal, including repeated
/// releases at exactly the same point.
fn battle_skills(
    catalog: &CompiledRules,
    side_layout: &mechcore_document::Side,
    side: Side,
    scene: &Scene,
    unresolved: &mut Vec<String>,
) -> Vec<Option<BattleSkillOutcomeReading>> {
    let ids = scene.identities;
    side_layout
        .tactics
        .iter()
        .enumerate()
        .map(|(at, entry)| {
            let answer = if scene::is_shield_battle_skill_entry(catalog, entry) {
                let retained = skill_shield(ids, team(side), at)
                    .is_some_and(|s| stands(scene.ended, s.shield_id));
                Ok((retained, BTreeMap::new()))
            } else if scene::is_oil_release_entry(catalog, entry) {
                oil(catalog, scene, side, at)
            } else {
                Ok((true, BTreeMap::new()))
            };
            answer
                .map_err(|reason| {
                    unresolved.push(format!(
                        "{} battle_skills[{at}] ({}): {reason}",
                        side.name(),
                        scene::battle_skill_label(entry)
                    ));
                })
                .ok()
        })
        .collect()
}

#[must_use]
fn skill_shield(
    ids: &Identities,
    team: u32,
    ordinal: usize,
) -> Option<&mechcore_frame::ShieldIdentity> {
    let skill = ids
        .skills
        .iter()
        .find(|s| s.team_id == team && s.layout_ordinal as usize == ordinal);
    ids.shields.iter().find(|s| {
        s.team_id == team
            && match s.source {
                ShieldOrigin::CommanderSkill {
                    layout_ordinal: Some(at),
                    ..
                } => at as usize == ordinal,
                ShieldOrigin::CommanderSkill {
                    skill_id: Some(id), ..
                } => skill.is_some_and(|skill| skill.skill_id == id),
                _ => false,
            }
    })
}

fn oil(
    catalog: &CompiledRules,
    scene: &Scene,
    side: Side,
    ordinal: usize,
) -> Result<BattleSkillOutcomeReading, String> {
    let ids = scene.identities;
    let release = ids
        .skills
        .iter()
        .find(|s| s.team_id == team(side) && s.layout_ordinal as usize == ordinal)
        .ok_or("missing skill identity")?;
    let oil_spec = catalog.oil_power_spec(&release.name)?.ok_or_else(|| {
        format!(
            "battle skill {:?} is not an oil terrain power",
            release.name
        )
    })?;
    let expected_x = oil_spec.grid_size_x;
    let expected_y = oil_spec.grid_size_y;
    let mut grid_rows = BTreeMap::new();
    for terrain in &scene.ended.terrains {
        if terrain.terrain_type != TerrainType::Oil || terrain.remaining_rounds.unwrap_or(0) == 0 {
            continue;
        }
        let identity = ids
            .terrains
            .iter()
            .find(|t| t.terrain_id == terrain.terrain_id)
            .ok_or("missing terrain identity")?;
        let TerrainOrigin::BattleSkill {
            skill_id,
            sub_index: point,
        } = identity.origin
        else {
            continue;
        };
        if skill_id != release.skill_id {
            continue;
        }
        if point >= oil_spec.count {
            return Err(format!(
                "point {point} exceeds oil skill {:?} count {}",
                release.name, oil_spec.count
            ));
        }
        let rows = match &terrain.grid {
            None => Vec::new(),
            Some(grid)
                if grid.size_x == expected_x
                    && grid.size_y == expected_y
                    && grid.rows.len() == expected_x as usize =>
            {
                match side {
                    Side::Blue => grid.rows.clone(),
                    Side::Red => {
                        mechcore_document::rotate_oil_grid_rows_sized(&grid.rows, expected_y)
                    }
                }
            }
            Some(grid) => {
                return Err(format!(
                    "point {point}'s grid is {}x{}, expected {expected_x}x{expected_y} for {:?}",
                    grid.size_x, grid.size_y, release.name
                ));
            }
        };
        if grid_rows.insert(point, rows).is_some() {
            return Err(format!("point {point} is left twice"));
        }
    }
    Ok((!grid_rows.is_empty(), grid_rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_frame::{QVec3, SkillIdentity, TerrainGridState, TerrainIdentity, TerrainState};

    fn make_oil_scene(
        skill_type_id: u32,
        side: Side,
        sub_index: u32,
        grid_dim: u32,
        rows: Vec<u32>,
    ) -> (Identities, WorldSnapshot) {
        let identities = Identities {
            formations: Vec::new(),
            units: Vec::new(),
            buildings: Vec::new(),
            shields: Vec::new(),
            skills: vec![SkillIdentity {
                skill_id: 1,
                team_id: team(side),
                skill_type_id,
                name: "aa_oil".to_owned(),
                layout_ordinal: 0,
                positions: Vec::new(),
                trigger_tick: Some(0),
            }],
            terrains: vec![TerrainIdentity {
                terrain_id: 1,
                team_id: Some(team(side)),
                terrain_type: TerrainType::Oil,
                origin: TerrainOrigin::BattleSkill {
                    skill_id: 1,
                    sub_index,
                },
            }],
            missiles: Vec::new(),
        };
        let ended = WorldSnapshot {
            terrains: vec![TerrainState {
                applications: Vec::new(),
                terrain_id: 1,
                team_id: Some(team(side)),
                terrain_type: TerrainType::Oil,
                position: QVec3 { x: 0, y: 0, z: 0 },
                radius: 20 << 32,
                logic_lifetime: None,
                remaining_rounds: Some(1),
                grid: Some(TerrainGridState {
                    origin_x: 0,
                    origin_y: 0,
                    size_x: grid_dim,
                    size_y: grid_dim,
                    rows,
                }),
            }],
            ..WorldSnapshot::default()
        };
        (identities, ended)
    }

    #[test]
    fn oil_outcome_uses_source_power_grid_dimensions_and_count() {
        let mut rules = (*mechcore_modpack::testing::sandbox_pack().rules).clone();
        rules.tactics.insert(
            "aa_oil".to_owned(),
            serde_json::from_str(
                r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":2,"shape":{"type":"line","width":20,"length":60},"map_rule":"overlap"},"effect":{"category":"terrain","kind":"oil","count":4,"rounds":2,"start_time":0,"fire_life_time":8}}"#,
            )
            .unwrap(),
        );
        let catalog = CompiledRules::from_rules(Arc::new(rules), None).unwrap();
        let skill_type_id = u32::try_from(catalog.battle_skill_id("aa_oil").unwrap()).unwrap();
        let formations = BTreeMap::new();
        let empty = WorldSnapshot::default();
        let run = |side, sub_index, grid_dim, rows| {
            let (identities, ended) =
                make_oil_scene(skill_type_id, side, sub_index, grid_dim, rows);
            let scene = Scene {
                formations: &formations,
                opened: &empty,
                ended: &ended,
                identities: &identities,
            };
            oil(&catalog, &scene, side, 0)
        };

        let (retained, rows_b) = run(Side::Blue, 3, 8, vec![1, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert!(retained);
        assert_eq!(rows_b[&3], vec![1, 0, 0, 0, 0, 0, 0, 0]);
        let (_, rows_r) = run(Side::Red, 0, 8, vec![1, 0, 0, 0, 0, 0, 0, 0]).unwrap();
        assert_eq!(rows_r[&0], vec![0, 0, 0, 0, 0, 0, 0, 1 << 7]);
        assert!(
            run(Side::Blue, 0, 12, vec![1; 12])
                .unwrap_err()
                .contains("expected 8x8")
        );
        assert!(
            run(Side::Blue, 4, 8, vec![1; 8])
                .unwrap_err()
                .contains("exceeds oil skill")
        );
    }
}
