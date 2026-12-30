use crate::layout::{OilArea, Position, Standing};
use crate::record::{IntList, PositionRecord, embedded_xml};
use crate::skill_effects::rotate_oil_grid_rows;
use serde::Deserialize;
use std::collections::BTreeMap;

/// The objects earlier releases left standing, as one GRBR round snapshot
/// holds them, each side's in that side's own frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct GrbrRoundRetained {
    pub(crate) blue: Vec<GrbrStanding>,
    pub(crate) red: Vec<GrbrStanding>,
}

/// One standing object, and the panel slot whose skill's release left it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct GrbrStanding {
    /// The panel slot's index.
    pub(crate) index: i32,
    pub(crate) type_name: String,
    pub(crate) standing: Standing,
}

#[derive(Deserialize)]
#[serde(rename = "BattleRecord")]
struct BattleRecordRetained {
    #[serde(rename = "playerRecords")]
    players: PlayerRecordsXml,
}

#[derive(Deserialize)]
struct PlayerRecordsXml {
    #[serde(default, rename = "PlayerRecord")]
    entries: Vec<PlayerRecordXml>,
}

#[derive(Deserialize)]
struct PlayerRecordXml {
    #[serde(rename = "playerRoundRecords")]
    rounds: PlayerRoundRecordsXml,
}

#[derive(Deserialize)]
struct PlayerRoundRecordsXml {
    #[serde(default, rename = "PlayerRoundRecord")]
    entries: Vec<PlayerRoundRecordXml>,
}

#[derive(Deserialize)]
struct PlayerRoundRecordXml {
    round: i32,
    #[serde(rename = "playerData")]
    player_data: PlayerDataXml,
}

#[derive(Deserialize)]
struct PlayerDataXml {
    #[serde(default, rename = "commanderSkills")]
    commander_skills: CommanderSkillsXml,
}

#[derive(Default, Deserialize)]
struct CommanderSkillsXml {
    #[serde(default, rename = "CommanderSkillData")]
    entries: Vec<CommanderSkillXml>,
}

#[derive(Deserialize)]
struct CommanderSkillXml {
    index: i32,
    id: i32,
    #[serde(default, rename = "rangeItems")]
    range_items: RangeItemsXml,
}

#[derive(Default, Deserialize)]
struct RangeItemsXml {
    #[serde(default, rename = "CommanderSkillRangeItemData")]
    entries: Vec<RangeItemXml>,
}

#[derive(Deserialize)]
struct RangeItemXml {
    positions: PositionsXml,
    #[serde(rename = "activeState")]
    active_state: i32,
    #[serde(rename = "gridInfo")]
    grid_info: IntList,
    round: i32,
}

#[derive(Deserialize)]
struct PositionsXml {
    #[serde(default, rename = "Vector2Int")]
    entries: Vec<PositionRecord>,
}

/// Read the standing Sticky Oil Bomb areas and Shield Airdrops from the
/// BinaryFormatter-embedded `BattleRecord` XML in a GRBR.
///
/// Both live in the same place, the `rangeItems` of the panel slot whose skill
/// released them, and the snapshot is taken at the round's start, so an entry
/// is an object that outlived the round that made it. What the two kinds do
/// with `round` differs: an oil area counts its remaining lifetime down, while
/// a shield is not time-limited and its entry simply disappears once the
/// object is gone.
///
/// This is deliberately independent from live `RangeItemSystem`
/// enumeration. A future `mechcore grbr layout` command can compose this narrow
/// parser with the other GRBR layout fields.
///
/// # Errors
///
/// Returns an error when the GRBR carries no embedded `BattleRecord` XML, when
/// that XML does not describe exactly two players, when the requested round is
/// missing, or when a retained entry is malformed or belongs to a skill that
/// leaves nothing standing.
pub(crate) fn retained_from_grbr_round(
    grbr: &[u8],
    round: u32,
) -> Result<GrbrRoundRetained, String> {
    let xml = embedded_xml(grbr)?;
    let record: BattleRecordRetained = quick_xml::de::from_str(xml)
        .map_err(|error| format!("GRBR retained-object XML is malformed: {error}"))?;
    let players = record.players.entries;
    if players.len() != 2 {
        return Err(format!(
            "GRBR retained-object extraction requires exactly two PlayerRecord entries, got {}",
            players.len()
        ));
    }
    let catalog = crate::CompiledCatalog::active()?;
    let mut sides: [Vec<GrbrStanding>; 2] = Default::default();
    for (team, player) in players.into_iter().enumerate() {
        let selected = player
            .rounds
            .entries
            .into_iter()
            .find(|entry| u32::try_from(entry.round) == Ok(round))
            .ok_or_else(|| format!("GRBR has no player round snapshot {round} for team {team}"))?;
        for skill in selected.player_data.commander_skills.entries {
            for item in skill.range_items.entries {
                let standing = if catalog.is_standing_shield_skill(skill.id) {
                    Standing::Shield {
                        position: airdrop_shield_center(&item, team)?,
                    }
                } else {
                    // An area counts its remaining lifetime down and is gone
                    // at zero, unlike a shield, which carries none.
                    if item.round <= 0 {
                        continue;
                    }
                    if !catalog.is_standing_oil_skill(skill.id) {
                        return Err(format!(
                            "GRBR round {round} contains unsupported retained commander-skill \
                             object {}",
                            skill.id
                        ));
                    }
                    let Some(area) = range_item_oil(&item, team)? else {
                        continue;
                    };
                    Standing::Oil(area)
                };
                let type_name = catalog
                    .battle_skill_type_from_id(skill.id)
                    .ok_or_else(|| {
                        format!(
                            "GRBR round {round} references unknown commander skill id {}",
                            skill.id
                        )
                    })?
                    .to_owned();
                sides[team].push(GrbrStanding {
                    index: skill.index,
                    type_name,
                    standing,
                });
            }
        }
    }
    let [blue, red] = sides;
    Ok(GrbrRoundRetained { blue, red })
}

/// One standing Sticky Oil Bomb area, or nothing when no point of it is still
/// active.
fn range_item_oil(item: &RangeItemXml, team: usize) -> Result<Option<OilArea>, String> {
    let positions = item_positions(item);
    if positions.len() != 2 {
        return Err(format!(
            "retained oil GRBR snapshot requires two line endpoints, got {}",
            positions.len()
        ));
    }
    let active = decode_grbr_byte_mask(item.active_state)?;
    if active.len() != 7 {
        return Err(format!(
            "retained oil GRBR activeState has {} points, expected seven",
            active.len()
        ));
    }
    let point_count = active.len();
    let grids = decode_grbr_grid_groups(&item.grid_info.values)?;
    let active_count = active.iter().filter(|&&value| value).count();
    if active_count == 0 {
        return Ok(None);
    }
    if grids.len() != active_count {
        return Err(format!(
            "retained oil GRBR snapshot has {active_count} active points but {} grids",
            grids.len()
        ));
    }
    let mut grid_index = 0;
    let mut grid_rows = BTreeMap::new();
    for (point_index, is_active) in active.into_iter().enumerate() {
        if !is_active {
            continue;
        }
        let mut rows = grids[grid_index].clone();
        grid_index += 1;
        if team != 0 {
            rows = rotate_oil_grid_rows(&rows);
        }
        grid_rows.insert(
            u32::try_from(point_index)
                .map_err(|_| "retained oil point index exceeds u32".to_owned())?,
            rows,
        );
    }
    let control_points = positions
        .into_iter()
        .map(|point| side_local(point, team))
        .collect::<Result<Vec<_>, String>>()?;
    if grid_rows.len() == point_count && grid_rows.values().all(Vec::is_empty) {
        grid_rows.clear();
    }
    Ok(Some(OilArea {
        control_points,
        grid_rows,
    }))
}

/// The centre of one retained Shield Airdrop.
///
/// A shield carries no lifetime and no grid. The generic `round` field is
/// ignored: client snapshots write zero, while server reconstructions can
/// write one. Presence in the snapshot is the whole statement: the object
/// stands, at full energy, since a retained airdrop resets between rounds.
fn airdrop_shield_center(item: &RangeItemXml, team: usize) -> Result<Position, String> {
    let positions = item_positions(item);
    let [center] = <[Position; 1]>::try_from(positions).map_err(|positions| {
        format!(
            "shield-airdrop GRBR snapshot requires one centre, got {}",
            positions.len()
        )
    })?;
    let active = decode_grbr_byte_mask(item.active_state)?;
    if active != [true] {
        return Err(format!(
            "shield-airdrop GRBR activeState decodes to {active:?}, expected one active point"
        ));
    }
    let grids = decode_grbr_grid_groups(&item.grid_info.values)?;
    if !matches!(grids.as_slice(), [grid] if grid.is_empty()) {
        return Err(format!(
            "shield-airdrop GRBR snapshot carries {} grids, and the object has none",
            grids.len()
        ));
    }
    side_local(center, team)
}

fn item_positions(item: &RangeItemXml) -> Vec<Position> {
    item.positions
        .entries
        .iter()
        .map(|position| Position {
            x: position.x,
            y: position.y,
        })
        .collect()
}

/// Red's recorded coordinates are the blue frame turned half a turn.
fn side_local(position: Position, team: usize) -> Result<Position, String> {
    if team == 0 {
        return Ok(position);
    }
    let turn = |value: i32| {
        value
            .checked_neg()
            .ok_or_else(|| "red GRBR coordinate cannot be converted to side-local space".to_owned())
    };
    Ok(Position {
        x: turn(position.x)?,
        y: turn(position.y)?,
    })
}

pub(crate) fn decode_grbr_byte_mask(value: i32) -> Result<Vec<bool>, String> {
    if value == 0 {
        return Err("serialized ByteMask value is zero".into());
    }
    let raw = value.cast_unsigned();
    let length = if value < 0 {
        31
    } else {
        usize::try_from(u32::BITS - 1 - raw.leading_zeros())
            .map_err(|_| "ByteMask length exceeds usize".to_owned())?
    };
    Ok((0..length)
        .rev()
        .map(|bit| raw & (1_u32 << bit) != 0)
        .collect())
}

pub(crate) fn decode_grbr_grid_groups(values: &[i32]) -> Result<Vec<Vec<u32>>, String> {
    let mut offset = 0;
    let mut grids = Vec::new();
    while offset < values.len() {
        let count = usize::try_from(values[offset])
            .map_err(|_| "GRBR gridInfo contains a negative mask count".to_owned())?;
        offset += 1;
        let end = offset
            .checked_add(count)
            .filter(|&end| end <= values.len())
            .ok_or_else(|| "GRBR gridInfo mask group exceeds its payload".to_owned())?;
        if count == 0 {
            grids.push(Vec::new());
            continue;
        }
        let bits = values[offset..end]
            .iter()
            .copied()
            .map(decode_grbr_byte_mask)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        offset = end;
        if bits.len() != 12 * 12 {
            return Err(format!(
                "GRBR oil grid decodes to {} bits, expected 144",
                bits.len()
            ));
        }
        let mut rows = vec![0_u32; 12];
        for (bit_index, active) in bits.into_iter().enumerate() {
            if active {
                rows[bit_index % 12] |= 1_u32 << (bit_index / 12);
            }
        }
        grids.push(rows);
    }
    Ok(grids)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One well-formed Shield Airdrop range item, as the tracked set writes it.
    fn shield_item_xml(x: i32, y: i32) -> String {
        format!(
            "<CommanderSkillRangeItemData>\
             <positions><Vector2Int><x>{x}</x><y>{y}</y></Vector2Int></positions>\
             <activeState>3</activeState><gridInfo><int>0</int></gridInfo><round>0</round>\
             </CommanderSkillRangeItemData>"
        )
    }

    fn parse_item(xml: &str) -> RangeItemXml {
        quick_xml::de::from_str(xml).unwrap()
    }

    #[test]
    fn a_red_shield_center_turns_half_a_turn() {
        let item = parse_item(&shield_item_xml(235, 74));
        assert_eq!(
            airdrop_shield_center(&item, 0).unwrap(),
            Position { x: 235, y: 74 }
        );
        assert_eq!(
            airdrop_shield_center(&item, 1).unwrap(),
            Position { x: -235, y: -74 }
        );
    }

    /// A server's generic round counter does not give a shield a lifetime;
    /// malformed positions, masks and grids still cannot describe a shield.
    #[test]
    fn a_shield_carrying_an_oil_areas_fields_is_refused() {
        let lifetime =
            parse_item(&shield_item_xml(1, 2).replace("<round>0</round>", "<round>1</round>"));
        assert_eq!(
            airdrop_shield_center(&lifetime, 0).unwrap(),
            Position { x: 1, y: 2 }
        );
        let pair = parse_item(&shield_item_xml(1, 2).replace(
            "</positions>",
            "<Vector2Int><x>3</x><y>4</y></Vector2Int></positions>",
        ));
        assert!(
            airdrop_shield_center(&pair, 0)
                .unwrap_err()
                .contains("requires one centre, got 2")
        );
        let points = parse_item(&shield_item_xml(1, 2).replace(
            "<activeState>3</activeState>",
            "<activeState>7</activeState>",
        ));
        assert!(
            airdrop_shield_center(&points, 0)
                .unwrap_err()
                .contains("expected one active point")
        );
        let grid = parse_item(
            &shield_item_xml(1, 2).replace("<int>0</int>", "<int>1</int><int>255</int>"),
        );
        assert!(airdrop_shield_center(&grid, 0).is_err());
    }

    #[test]
    fn rejects_missing_grbr_xml() {
        assert_eq!(
            retained_from_grbr_round(b"not a replay", 2).unwrap_err(),
            "GRBR has no embedded XML payload"
        );
    }

    #[test]
    fn parses_retained_shield_and_oil_across_both_players() {
        let catalog = crate::CompiledCatalog::test_reference();
        let _scope = crate::CompiledCatalog::enter_scope(catalog);
        let shield_skill = catalog.standing_shield_skills()[0];
        let oil_skill = catalog.standing_oil_skills()[0];
        let shield = shield_item_xml(120, -40);
        let oil = "<CommanderSkillRangeItemData>\
            <positions><Vector2Int><x>-60</x><y>40</y></Vector2Int>\
            <Vector2Int><x>60</x><y>40</y></Vector2Int></positions>\
            <activeState>255</activeState>\
            <gridInfo><int>0</int><int>0</int><int>0</int><int>0</int>\
            <int>0</int><int>0</int><int>0</int></gridInfo>\
            <round>1</round></CommanderSkillRangeItemData>";
        let expired_oil = oil.replace("<round>1</round>", "<round>0</round>");
        let xml = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
            <BattleRecord><playerRecords>\
            <PlayerRecord><playerRoundRecords>\
              <PlayerRoundRecord><round>2</round><playerData>\
                <commanderSkills>\
                  <CommanderSkillData><index>0</index><id>{shield_skill}</id>\
                    <rangeItems>{shield}</rangeItems></CommanderSkillData>\
                  <CommanderSkillData><index>1</index><id>{oil_skill}</id>\
                    <rangeItems /></CommanderSkillData>\
                </commanderSkills>\
              </playerData></PlayerRoundRecord>\
            </playerRoundRecords></PlayerRecord>\
            <PlayerRecord><playerRoundRecords>\
              <PlayerRoundRecord><round>2</round><playerData>\
                <commanderSkills>\
                  <CommanderSkillData><index>3</index><id>{oil_skill}</id>\
                    <rangeItems>{oil}{expired_oil}</rangeItems></CommanderSkillData>\
                </commanderSkills>\
              </playerData></PlayerRoundRecord>\
            </playerRoundRecords></PlayerRecord>\
            </playerRecords></BattleRecord>"
        );
        let retained = retained_from_grbr_round(xml.as_bytes(), 2).unwrap();
        assert_eq!(
            retained.blue,
            vec![GrbrStanding {
                index: 0,
                type_name: "shield_drop".to_owned(),
                standing: Standing::Shield {
                    position: Position { x: 120, y: -40 },
                },
            }]
        );
        assert_eq!(
            retained.red,
            vec![GrbrStanding {
                index: 3,
                type_name: "oil_drop".to_owned(),
                standing: Standing::Oil(OilArea {
                    control_points: vec![Position { x: 60, y: -40 }, Position { x: -60, y: -40 }],
                    grid_rows: BTreeMap::new(),
                }),
            }]
        );
    }
}
