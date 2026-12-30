//! Inverse of the synthetic layout writer, not a general test-command player.
//! Re-encoding must reproduce the embedded XML exactly, so ignored native
//! fields or unrecognized restoration commands cannot silently lose state.

use std::collections::BTreeMap;

use crate::layout_replay::{LayoutReplayContext, LayoutReplaySideContext};
use crate::record::{ActionRecord, PlayerRoundRecord, PositionRecord};
use crate::{
    BattleSkillEntry, BattleSkillRelease, Layout, Position, Side, UnitPlacement, UnitSource,
};

/// Restores the layout encoded by this crate's synthetic replay writer.
///
/// # Errors
///
/// Refuses another build, an unavailable round, unknown restoration commands,
/// or an XML document this writer cannot reproduce from the restored layout
/// and replay provenance context.
pub fn read(grbr: &[u8], round: i32) -> Result<Layout, String> {
    read_with_context(grbr, round).map(|(layout, _)| layout)
}

/// Restores both the pure [`Layout`] and its non-combat [`LayoutReplayContext`]
/// (scenario `map_id`, pure-economic officers, and recovered squad indices)
/// from a canonical synthetic layout replay.
///
/// # Errors
///
/// Refuses another build, an unavailable round, unknown restoration commands,
/// or an XML document this writer cannot reproduce losslessly.
pub fn read_with_context(grbr: &[u8], round: i32) -> Result<(Layout, LayoutReplayContext), String> {
    let selected = crate::record::select_round(grbr, Some(round))?;
    if !selected.synthetic {
        return Err("this is not a synthetic layout replay".into());
    }
    let record = crate::record::read(grbr)?;
    let catalog = crate::CompiledCatalog::active()?;
    let version = super::build_number(&catalog.build)?.to_string();
    if record.version != version {
        return Err(format!(
            "layout replay version {} differs from {version}",
            record.version
        ));
    }
    let map = catalog.resolve_1v1_map(Some(record.info.map_id))?;
    let retained = crate::grbr::retained_from_grbr_round(
        grbr,
        u32::try_from(round).map_err(|_| "layout replay round must be positive")?,
    )?;
    let side = |at: usize, red: bool, standing: Vec<crate::grbr::GrbrStanding>| {
        let turn = record.players.entries[at]
            .rounds
            .entries
            .iter()
            .find(|turn| turn.round == round)
            .ok_or("layout replay has no selected snapshot")?;
        restored_side(&catalog, &map, turn, red, round, standing)
    };
    let (blue, blue_ctx, blue_levels) = side(0, false, retained.blue)?;
    let (red, red_ctx, red_levels) = side(1, true, retained.red)?;
    let structure_levels = map.structure_levels_from_sides(&blue_levels, &red_levels)?;
    let sides = BTreeMap::from([(map.slots[0].clone(), blue), (map.slots[1].clone(), red)]);
    let layout = Layout {
        kind: crate::DocumentKind::Layout,
        game_build: catalog.build.clone(),
        map: Some(map.map_slug),
        seed: Some(record.info.system_seed),
        round,
        sides,
        structure_levels,
    };
    let context = LayoutReplayContext {
        map_id: Some(record.info.map_id),
        blue: blue_ctx,
        red: red_ctx,
    };
    let plan = crate::compile_layout(layout.clone())?;
    let encoded = super::layout_replay_with_context(&plan, &catalog.build, &context)?;
    if crate::record::embedded_xml(&encoded)? != crate::record::embedded_xml(grbr)? {
        return Err(
            "synthetic replay is not a canonical layout replay: its restored layout \
                does not reproduce the native snapshot and commands"
                .into(),
        );
    }
    Ok((layout, context))
}

fn restored_side(
    catalog: &crate::CompiledCatalog,
    map: &crate::territory::Standard1v1Map,
    turn: &PlayerRoundRecord,
    red: bool,
    round: i32,
    standing: Vec<crate::grbr::GrbrStanding>,
) -> Result<(Side, LayoutReplaySideContext, Vec<i32>), String> {
    let economy = &catalog.economy;
    let (mut side, extra_officers, doc_levels) =
        crate::convert::layout_snapshot(&turn.data, map, red)?;
    side.tactics = standing
        .into_iter()
        .map(|entry| {
            BattleSkillEntry::Standing(crate::layout::StandingBattleSkill {
                type_name: entry.type_name,
                standing: entry.standing,
            })
        })
        .collect();
    let mut next = turn.data.unit_index;
    for officer in &turn.data.officers.values {
        let Some(row) = economy.officer(*officer) else {
            continue;
        };
        for grant in &row.grants {
            if grant.timing.fires_on_round(round)
                && let crate::economy::CompiledGrantPayload::Unit { unit, level } = grant.payload
            {
                side.units
                    .push(added(unit, next, level, UnitSource::Delivered)?);
                next = next
                    .checked_add(1)
                    .ok_or("layout replay unit index overflow")?;
            }
        }
    }
    let mut recovered = Vec::new();
    for action in &turn.actions.entries {
        restore_action(
            catalog,
            map,
            &mut side,
            &mut recovered,
            turn,
            action,
            red,
            &mut next,
        )?;
    }
    recovered.sort_unstable();
    side.modifiers.sort();
    for unit in &mut side.units {
        if unit.record_position == Some(unit.position) {
            unit.record_position = None;
        }
        if unit.record_rotated == Some(unit.rotated.unwrap_or(false)) {
            unit.record_rotated = None;
        }
    }
    let ctx = LayoutReplaySideContext {
        extra_officers,
        recovered,
    };
    Ok((side, ctx, doc_levels))
}

fn added(id: i32, index: i32, level: i32, source: UnitSource) -> Result<UnitPlacement, String> {
    let (name, _) = crate::unit_type_from_id(id)
        .ok_or_else(|| format!("layout replay unit {id} has no layout type"))?;
    Ok(UnitPlacement {
        record_position: None,
        record_rotated: None,
        type_name: name,
        index,
        position: Position { x: 0, y: 0 },
        level: Some(level).filter(|level| *level != 1),
        exp: None,
        rotated: None,
        equipments: Vec::new(),
        travelling: None,
        source,
    })
}

fn field(value: Option<i32>, name: &str) -> Result<i32, String> {
    value.ok_or_else(|| format!("layout restoration command has no {name}"))
}

fn unit(side: &mut Side, index: Option<i32>) -> Result<&mut UnitPlacement, String> {
    let index = field(index, "unit index")?;
    side.units
        .iter_mut()
        .find(|unit| unit.index == index)
        .ok_or_else(|| format!("layout restoration names absent unit {index}"))
}

fn position(record: &PositionRecord, red: bool) -> Position {
    let sign = if red { -1 } else { 1 };
    Position {
        x: sign * record.x,
        y: sign * record.y,
    }
}

#[allow(clippy::too_many_arguments)]
fn restore_action(
    catalog: &crate::CompiledCatalog,
    map: &crate::territory::Standard1v1Map,
    side: &mut Side,
    recovered: &mut Vec<i32>,
    turn: &PlayerRoundRecord,
    action: &ActionRecord,
    red: bool,
    next: &mut i32,
) -> Result<(), String> {
    match action.kind.as_str() {
        "PAD_TestCommand" => restore_test(map, side, action, red, next)?,
        "PAD_MoveUnit" => restore_moves(map, side, action, red, false)?,
        "PAD_UpgradeUnit" => {
            let unit = unit(side, action.unit_index_allocated)?;
            unit.level = Some(unit.level.unwrap_or(1) + 1);
            unit.exp = None;
        }
        "PAD_UseEquipment" => {
            unit(side, action.unit_index)?
                .equipments
                .push(field(action.equipment_id, "equipment ID")?);
        }
        "PAD_ActiveEnergyTowerSkill" => {
            let skill_id = field(action.skill_id, "skill ID")?;
            let slug = catalog.side_modifier_for_action(skill_id).ok_or_else(|| {
                format!("layout restoration energy tower skill {skill_id} is not a combat modifier")
            })?;
            side.modifiers.push(slug.to_owned());
        }
        "PAD_ReleaseCommanderSkill" => restore_skill(side, recovered, turn, action, red)?,
        "PAD_FinishDeploy" => (),
        name => return Err(format!("layout replay restoration does not admit {name}")),
    }
    Ok(())
}

fn restore_test(
    map: &crate::territory::Standard1v1Map,
    side: &mut Side,
    action: &ActionRecord,
    red: bool,
    next: &mut i32,
) -> Result<(), String> {
    let command = action
        .command
        .as_ref()
        .ok_or("PAD_TestCommand has no Command")?;
    match command.kind.as_str() {
        "MAD_AddUnit" => {
            let level = command
                .level
                .as_deref()
                .and_then(|level| level.strip_prefix("Level"))
                .and_then(|level| level.parse().ok())
                .ok_or("MAD_AddUnit has no native level")?;
            let index = field(command.unit_index_allocated, "allocated index")?;
            let index = if index == -1 {
                let allocated = *next;
                *next = next
                    .checked_add(1)
                    .ok_or("layout replay unit index overflow")?;
                allocated
            } else {
                index
            };
            side.units.push(added(
                field(command.unit_id, "unit ID")?,
                index,
                level,
                UnitSource::Joined,
            )?);
        }
        "MAD_MoveUnit" => restore_moves(map, side, command, red, true)?,
        name => {
            return Err(format!(
                "layout replay restoration does not admit test command {name}"
            ));
        }
    }
    Ok(())
}

fn restore_moves(
    map: &crate::territory::Standard1v1Map,
    side: &mut Side,
    action: &ActionRecord,
    red: bool,
    forced: bool,
) -> Result<(), String> {
    let moves = action
        .moves
        .as_ref()
        .ok_or("layout restoration move has no moveUnitDatas")?;
    for movement in &moves.entries {
        let unit = unit(side, Some(movement.unit_index))?;
        if unit.source == UnitSource::Legacy && unit.record_position.is_none() {
            unit.record_position = Some(unit.position);
        }
        if unit.source == UnitSource::Legacy && unit.record_rotated.is_none() {
            unit.record_rotated = Some(unit.rotated.unwrap_or(false));
        }
        unit.position = position(&movement.position, red);
        unit.rotated = Some(movement.rotated).filter(|rotated| *rotated);
        let travelling = if forced {
            movement.travelling
        } else {
            unit.source != UnitSource::Legacy && map.region_of(red, unit.position).is_flank()
        };
        unit.travelling = Some(travelling).filter(|travelling| *travelling);
    }
    Ok(())
}

fn restore_skill(
    side: &mut Side,
    recovered: &mut Vec<i32>,
    turn: &PlayerRoundRecord,
    action: &ActionRecord,
    red: bool,
) -> Result<(), String> {
    let slot = field(action.skill_index, "commander skill index")?;
    let id = turn
        .data
        .commander_skills
        .entries
        .iter()
        .find(|skill| skill.index == slot)
        .ok_or_else(|| format!("layout restoration names absent commander skill {slot}"))?
        .id;
    let (is_recovery, is_training) = crate::CompiledCatalog::with_current(|catalog| {
        (catalog.is_recovery_skill(id), catalog.is_training_skill(id))
    });
    if is_recovery {
        let index = field(action.unit_index, "recovered unit index")?;
        let at = side
            .units
            .iter()
            .position(|unit| unit.index == index)
            .ok_or_else(|| format!("layout restoration recovers absent unit {index}"))?;
        side.units.remove(at);
        recovered.push(index);
    } else if is_training {
        let unit = unit(side, action.unit_index)?;
        let level = unit.level.unwrap_or(1);
        let full = crate::experience::full(&unit.type_name, level)
            .ok_or("no experience bar for training")?;
        unit.exp = crate::Experience::of(full, &unit.type_name, level)?;
    } else {
        let name = crate::battle_skill_type_from_id(id)
            .ok_or_else(|| format!("layout restoration commander skill {id} has no layout type"))?;
        let positions = action
            .positions
            .as_ref()
            .ok_or("battle skill release has no Positions")?;
        side.tactics
            .push(BattleSkillEntry::Release(BattleSkillRelease {
                type_name: name,
                positions: positions
                    .entries
                    .iter()
                    .map(|entry| position(entry, red))
                    .collect(),
            }));
    }
    Ok(())
}
