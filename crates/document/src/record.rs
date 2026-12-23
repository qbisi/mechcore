//! Typed reader for the `BattleRecord` XML embedded in a GRBR.
//!
//! The file is a .NET `BinaryFormatter` graph wrapping one XML document. This
//! module locates that document and deserializes the parts the match, turn and
//! state documents are built from. Fields those documents exclude are simply not
//! declared here; `serde` ignores what it is not asked for.
//!
//! Element names, and the two spellings of a position, are the game's own.

use serde::Deserialize;

/// One recorded match.
#[derive(Debug, Deserialize)]
#[serde(rename = "BattleRecord")]
pub struct BattleRecord {
    #[serde(default, rename = "MechcoreMatch")]
    pub metadata: Option<MatchMetadata>,
    #[serde(rename = "Version")]
    pub version: String,
    #[serde(rename = "BattleInfo")]
    pub info: BattleInfo,
    #[serde(rename = "playerRecords")]
    pub players: PlayerRecords,
    #[serde(rename = "matchDatas")]
    pub match_rounds: MatchRounds,
}

/// Lossless match metadata carried by synthesized replays.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchMetadata {
    #[serde(rename = "Source")]
    pub source: crate::r#match::Source,
    #[serde(rename = "Reinforcements")]
    pub reinforcements: bool,
}

fn enabled() -> bool {
    true
}

impl BattleRecord {
    pub(crate) fn match_rules(&self) -> Result<(crate::r#match::Source, bool), String> {
        if self.info.reinforcements != self.info.unit_reinforcements {
            return Err("ordinary and unit reinforcement flags disagree".into());
        }
        let reinforce = self.info.reinforcements;
        if let Some(meta) = &self.metadata {
            if meta.reinforcements != reinforce {
                return Err("MechcoreMatch reinforcement marker contradicts BattleInfo".into());
            }
            return Ok((meta.source, reinforce));
        }
        Ok((crate::r#match::Source::Game, reinforce))
    }
}

/// The match header, constant across every round.
#[derive(Debug, Deserialize)]
pub struct BattleInfo {
    #[serde(default = "enabled", rename = "EnableReinforcement")]
    pub reinforcements: bool,
    #[serde(default = "enabled", rename = "EnableUnitReinforcement")]
    pub unit_reinforcements: bool,
    #[serde(rename = "SystemSeed")]
    pub system_seed: i32,
    #[serde(rename = "MapID")]
    pub map_id: i32,
    #[serde(default, rename = "MaxRound")]
    pub max_round: Option<i32>,
    /// How long a side has to deploy a round, in seconds.
    #[serde(rename = "DeployTime")]
    pub deploy_time: i32,
    #[serde(rename = "BattleID")]
    pub battle_id: String,
    #[serde(rename = "MatchMode")]
    pub match_mode: String,
    /// Present only outside a ranked match, where it reads `Test`.
    #[serde(default, rename = "MatchType")]
    pub match_type: Option<String>,
    #[serde(default, rename = "gameRules")]
    pub game_rules: IntList,
}

#[derive(Debug, Deserialize)]
pub struct PlayerRecords {
    #[serde(default, rename = "PlayerRecord")]
    pub entries: Vec<PlayerRecord>,
}

#[derive(Debug, Deserialize)]
pub struct PlayerRecord {
    pub name: Option<String>,
    pub seed: i32,
    pub data: PlayerSetup,
    #[serde(rename = "playerRoundRecords")]
    pub rounds: PlayerRoundRecords,
}

/// The per-player match-level record: supply settings and the tech loadout.
#[derive(Debug, Deserialize)]
pub struct PlayerSetup {
    #[serde(default, rename = "reactorCore")]
    pub reactor_core: Option<i32>,
    #[serde(rename = "maxRoundSupply")]
    pub max_round_supply: i32,
    #[serde(rename = "firstRoundSupply")]
    pub first_round_supply: i32,
    #[serde(rename = "roundSupplyIncreaseValue")]
    pub round_supply_increase: i32,
    #[serde(default, rename = "unitDatas")]
    pub unit_datas: UnitTechRows,
}

#[derive(Debug, Default, Deserialize)]
pub struct UnitTechRows {
    #[serde(default, rename = "unitData")]
    pub entries: Vec<UnitTechRow>,
}

#[derive(Debug, Deserialize)]
pub struct UnitTechRow {
    pub id: i32,
    #[serde(default)]
    pub techs: TechList,
}

#[derive(Debug, Default, Deserialize)]
pub struct TechList {
    #[serde(default, rename = "tech")]
    pub entries: Vec<TechRef>,
}

#[derive(Debug, Deserialize)]
pub struct TechRef {
    #[serde(rename = "@data")]
    pub data: i32,
}

#[derive(Debug, Deserialize)]
pub struct PlayerRoundRecords {
    #[serde(default, rename = "PlayerRoundRecord")]
    pub entries: Vec<PlayerRoundRecord>,
}

#[derive(Debug, Deserialize)]
pub struct PlayerRoundRecord {
    pub round: i32,
    #[serde(rename = "playerData")]
    pub data: PlayerData,
    #[serde(default, rename = "actionRecords")]
    pub actions: ActionRecords,
}

/// One side's snapshot, taken at the start of the round and before its reset.
#[derive(Debug, Deserialize)]
pub struct PlayerData {
    /// Server snapshots include the coming income and lock the next payment.
    #[serde(default, rename = "IsSpecialSupply")]
    pub special_supply: bool,
    #[serde(rename = "reactorCore")]
    pub reactor_core: i32,
    pub supply: i32,
    #[serde(default)]
    pub units: UnitRecords,
    #[serde(rename = "unitIndex")]
    pub unit_index: i32,
    #[serde(default)]
    pub officers: IntList,
    #[serde(default, rename = "commanderSkills")]
    pub commander_skills: CommanderSkills,
    #[serde(default, rename = "activeTechnologies")]
    pub active_technologies: ActiveTechnologies,
    #[serde(default, rename = "equipmentDatas")]
    pub equipment: EquipmentDatas,
    #[serde(default, rename = "equipmentIndex")]
    pub next_equipment_index: i32,
    /// `Player.random` as the round's snapshot was taken, which only an
    /// officer that draws its hand-out reads.
    #[serde(default, rename = "randomStateData")]
    pub random_state: RandomStateData,
    pub shop: ShopData,
    #[serde(default)]
    pub contraptions: ContraptionRecords,
    #[serde(rename = "contraptionIndex")]
    pub contraption_index: i32,
    /// The game's own spelling.
    #[serde(default, rename = "bluepints")]
    pub blueprints: IntList,
    #[serde(default, rename = "energyTowerSkills")]
    pub energy_tower_skills: IntList,
    #[serde(default, rename = "towerStrengthenLevels")]
    pub tower_strengthen_levels: IntList,
    #[serde(default, rename = "constructionSnapshotDatas")]
    pub constructions: ConstructionRecords,
}

#[derive(Debug, Default, Deserialize)]
pub struct UnitRecords {
    #[serde(default, rename = "NewUnitData")]
    pub entries: Vec<UnitRecord>,
}

#[derive(Debug, Deserialize)]
pub struct UnitRecord {
    pub id: i32,
    #[serde(rename = "Index")]
    pub index: i32,
    #[serde(rename = "Exp")]
    pub exp: i32,
    #[serde(rename = "Level")]
    pub level: i32,
    #[serde(rename = "Position")]
    pub position: PositionRecord,
    /// What the formation wears, in fitting order. The single `EquipmentID`
    /// beside it is always 0.
    #[serde(default)]
    pub equipments: UnitEquipments,
    #[serde(rename = "IsRotate")]
    pub rotated: bool,
    /// What recovering the formation pays back, at the prices actually paid.
    #[serde(rename = "SellSupply")]
    pub sell_supply: i32,
}

#[derive(Debug, Default, Deserialize)]
pub struct UnitEquipments {
    #[serde(default, rename = "equipment")]
    pub entries: Vec<UnitEquipment>,
}

#[derive(Debug, Deserialize)]
pub struct UnitEquipment {
    /// Instance index in indexed snapshots, catalog ID in ID-only snapshots.
    #[serde(rename = "@data")]
    pub data: i32,
}

#[derive(Debug, Default, Deserialize)]
pub struct CommanderSkills {
    #[serde(default, rename = "CommanderSkillData")]
    pub entries: Vec<CommanderSkill>,
}

#[derive(Debug, Deserialize)]
pub struct CommanderSkill {
    pub index: i32,
    pub id: i32,
    /// Whether the previous round spent the slot, for the opening to restart.
    #[serde(rename = "isActive")]
    pub active: bool,
    #[serde(rename = "coolingRound")]
    pub cooling_round: i32,
}

#[derive(Debug, Default, Deserialize)]
pub struct ActiveTechnologies {
    #[serde(default, rename = "UnitData")]
    pub entries: Vec<UnitTechRow>,
}

#[derive(Debug, Default, Deserialize)]
pub struct EquipmentDatas {
    #[serde(default, rename = "EquipmentData")]
    pub entries: Vec<EquipmentRecord>,
}

#[derive(Debug, Deserialize)]
pub struct EquipmentRecord {
    #[serde(default)]
    pub index: Option<i32>,
    pub id: i32,
    pub durability: i32,
}

#[derive(Debug, Deserialize)]
pub struct ShopData {
    #[serde(default, rename = "unlockedUnits")]
    pub unlocked_units: IntList,
    #[serde(rename = "BuyCount")]
    pub buy_count: i32,
    #[serde(rename = "UnlockCount")]
    pub unlock_count: i32,
}

#[derive(Debug, Default, Deserialize)]
pub struct ContraptionRecords {
    #[serde(default, rename = "ContraptionData")]
    pub entries: Vec<ContraptionRecord>,
}

#[derive(Debug, Deserialize)]
pub struct ContraptionRecord {
    pub index: i32,
    pub id: i32,
    pub position: PositionRecord,
}

#[derive(Debug, Default, Deserialize)]
pub struct ConstructionRecords {
    #[serde(default, rename = "ConstructionSnapshotData")]
    pub entries: Vec<ConstructionRecord>,
}

#[derive(Debug, Deserialize)]
pub struct ConstructionRecord {
    #[serde(rename = "Index")]
    pub index: i32,
    #[serde(rename = "ID")]
    pub id: i32,
    #[serde(rename = "Position")]
    pub position: PositionRecord,
}

#[derive(Debug, Default, Deserialize)]
pub struct ActionRecords {
    #[serde(default, rename = "MatchActionData")]
    pub entries: Vec<ActionRecord>,
}

/// Every player action, read as one shape.
///
/// The record distinguishes the sixteen kinds by an `xsi:type` attribute rather
/// than by element name, so one struct with optional fields reads them all and
/// the [`match` module](mod@crate::match) resolves the kind.
#[derive(Debug, Deserialize)]
pub struct ActionRecord {
    #[serde(rename = "@type", alias = "@xsi:type")]
    pub kind: String,
    #[serde(default, rename = "ID")]
    pub id: Option<i32>,
    #[serde(default, rename = "Index")]
    pub index: Option<i32>,
    #[serde(default, rename = "UID")]
    pub unit_id: Option<i32>,
    #[serde(default, rename = "UIDX")]
    pub unit_index_allocated: Option<i32>,
    #[serde(default, rename = "TechID")]
    pub tech_id: Option<i32>,
    #[serde(default, rename = "SkillID")]
    pub skill_id: Option<i32>,
    #[serde(default, rename = "SkillIndex")]
    pub skill_index: Option<i32>,
    #[serde(default, rename = "UnitIndex")]
    pub unit_index: Option<i32>,
    #[serde(default, rename = "ConstructionIndex")]
    pub construction_index: Option<i32>,
    #[serde(default, rename = "EIDX")]
    pub equipment_index: Option<i32>,
    #[serde(default, rename = "EquipmentID")]
    pub equipment_id: Option<i32>,
    #[serde(default, rename = "ContraptionID")]
    pub contraption_id: Option<i32>,
    /// `PAD_BuyUnit` spells its position in lower case.
    #[serde(default, rename = "position")]
    pub buy_position: Option<PositionRecord>,
    /// `PAD_ReleaseContraption` spells it in upper case.
    #[serde(default, rename = "Position")]
    pub release_position: Option<PositionRecord>,
    #[serde(default, rename = "Positions")]
    pub positions: Option<MapVectors>,
    #[serde(default, rename = "moveUnitDatas")]
    pub moves: Option<MoveUnitDatas>,
    /// A layout replay restores joining units and travelling through test commands.
    #[serde(default, rename = "Command")]
    pub command: Option<Box<ActionRecord>>,
    #[serde(default, rename = "Level")]
    pub level: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MapVectors {
    #[serde(default, rename = "MapVector")]
    pub entries: Vec<PositionRecord>,
}

#[derive(Debug, Default, Deserialize)]
pub struct MoveUnitDatas {
    #[serde(default, rename = "MoveUnitData")]
    pub entries: Vec<MoveUnitData>,
}

#[derive(Debug, Deserialize)]
pub struct MoveUnitData {
    #[serde(rename = "unitIndex")]
    pub unit_index: i32,
    pub position: PositionRecord,
    #[serde(rename = "isRotate")]
    pub rotated: bool,
    #[serde(default, rename = "superDeployRecord")]
    pub travelling: bool,
}

#[derive(Debug, Deserialize)]
pub struct PositionRecord {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Deserialize)]
pub struct MatchRounds {
    #[serde(default, rename = "MatchSnapshotData")]
    pub entries: Vec<MatchRound>,
}

#[derive(Debug, Deserialize)]
pub struct MatchRound {
    pub round: i32,
    #[serde(default, rename = "reinforceItems")]
    pub reinforce_items: ReinforceItems,
    /// The match's reinforcement random stream as the round opened.
    ///
    /// This snapshot precedes the deal; the match document carries the stream
    /// after the deal instead. The opening is rebuilt from round zero's state.
    #[serde(default, rename = "randomStateData")]
    pub random_state: RandomStateData,
    /// The reinforcement pool's log as the round opened, which a restored
    /// round replays onto the pool the seed initializes. The converter checks
    /// it against the deal the match's own rounds make.
    #[serde(default, rename = "poolOPs")]
    pub pool_operations: PoolOperations,
    /// The rounds excluding the level-4 commander skills, each with them.
    #[serde(default, rename = "RoundExcludeReinforce")]
    pub excluded_rounds: ExcludedRounds,
}

#[derive(Debug, Default, Deserialize)]
pub struct PoolOperations {
    #[serde(default, rename = "ValueTupleOfInt32Int32")]
    pub entries: Vec<PoolOperation>,
}

/// `(0, id)` removes a card from the pool and `(1, id)` adds one.
#[derive(Debug, Deserialize)]
pub struct PoolOperation {
    #[serde(rename = "Item1")]
    pub operation: i32,
    #[serde(rename = "Item2")]
    pub id: i32,
}

#[derive(Debug, Default, Deserialize)]
pub struct ExcludedRounds {
    #[serde(default, rename = "DictItem")]
    pub entries: Vec<ExcludedRound>,
}

#[derive(Debug, Deserialize)]
pub struct ExcludedRound {
    #[serde(rename = "Key")]
    pub round: i32,
    #[serde(default, rename = "Values")]
    pub ids: ExcludedIds,
}

#[derive(Debug, Default, Deserialize)]
pub struct ExcludedIds {
    #[serde(default, rename = "Value")]
    pub values: Vec<i32>,
}

#[derive(Debug, Default, Deserialize)]
pub struct RandomStateData {
    #[serde(default, rename = "randomStates")]
    pub states: RandomStates,
}

#[derive(Debug, Default, Deserialize)]
pub struct RandomStates {
    #[serde(default, rename = "unsignedLong")]
    pub values: Vec<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ReinforceItems {
    #[serde(default, rename = "ArrayOfInt")]
    pub arrays: Vec<IntList>,
}

#[derive(Debug, Default, Deserialize)]
pub struct IntList {
    #[serde(default, rename = "int")]
    pub values: Vec<i32>,
}

/// Reads the `BattleRecord` embedded in a GRBR file.
///
/// # Errors
///
/// Returns an error when the file carries no embedded XML payload, carries more
/// than one, or when that payload does not deserialize as a `BattleRecord`.
pub fn read(grbr: &[u8]) -> Result<BattleRecord, String> {
    let xml = embedded_xml(grbr)?;
    quick_xml::de::from_str(xml).map_err(|error| format!("GRBR XML is not a BattleRecord: {error}"))
}

/// A round shared by the match snapshot and both players. Synthetic layout
/// replays have only their final round; earlier entries are empty placeholders.
pub struct ReplayRound {
    pub round: i32,
    pub synthetic: bool,
}

/// Selects an available round without interpreting units, decisions or RNG.
/// The native game path uses this index even for content the match converter
/// cannot represent.
///
/// # Errors
///
/// Refuses malformed indices, a missing selected round, or no positive round.
pub fn select_round(grbr: &[u8], requested: Option<i32>) -> Result<ReplayRound, String> {
    let index: RoundIndex = quick_xml::de::from_str(embedded_xml(grbr)?)
        .map_err(|error| format!("cannot read the replay's round index: {error}"))?;
    let [blue, red] = index.players.entries.as_slice() else {
        return Err("a replay round requires exactly two players".into());
    };
    let rounds = |entries: &[RoundNumber]| -> Result<std::collections::BTreeSet<i32>, String> {
        let set: std::collections::BTreeSet<i32> =
            entries.iter().map(|entry| entry.round).collect();
        if set.len() != entries.len() {
            return Err("the replay repeats a round in its index".into());
        }
        Ok(set)
    };
    let mut available = rounds(&index.rounds.entries)?;
    available.retain(|round| *round > 0);
    for player in [blue, red] {
        let held = rounds(&player.rounds.entries)?;
        available.retain(|round| held.contains(round));
    }
    let synthetic = index.info.battle_id == "layout"
        && [
            index.info.advance,
            index.info.reinforcement,
            index.info.unit_reinforcement,
        ]
        .into_iter()
        .all(|flag| flag == Some(false));
    let last = available
        .last()
        .copied()
        .ok_or("the replay holds no positive round shared by both players")?;
    let round = requested.unwrap_or(last);
    if !available.contains(&round) || (synthetic && round != last) {
        return Err(format!("the replay holds no available round {round}"));
    }
    Ok(ReplayRound { round, synthetic })
}

#[derive(Deserialize)]
struct RoundIndex {
    #[serde(rename = "playerRecords")]
    players: PlayerIndices,
    #[serde(rename = "matchDatas")]
    rounds: MatchIndex,
    #[serde(rename = "BattleInfo")]
    info: ReplayHeader,
}

#[derive(Deserialize)]
struct ReplayHeader {
    #[serde(rename = "BattleID")]
    battle_id: String,
    #[serde(default, rename = "EnableAdvanceTeam")]
    advance: Option<bool>,
    #[serde(default, rename = "EnableReinforcement")]
    reinforcement: Option<bool>,
    #[serde(default, rename = "EnableUnitReinforcement")]
    unit_reinforcement: Option<bool>,
}

#[derive(Deserialize)]
struct PlayerIndices {
    #[serde(default, rename = "PlayerRecord")]
    entries: Vec<PlayerIndex>,
}

#[derive(Deserialize)]
struct PlayerIndex {
    #[serde(rename = "playerRoundRecords")]
    rounds: PlayerIndexRounds,
}

#[derive(Deserialize)]
struct PlayerIndexRounds {
    #[serde(default, rename = "PlayerRoundRecord")]
    entries: Vec<RoundNumber>,
}

#[derive(Deserialize)]
struct MatchIndex {
    #[serde(default, rename = "MatchSnapshotData")]
    entries: Vec<RoundNumber>,
}

#[derive(Deserialize)]
struct RoundNumber {
    round: i32,
}

/// Locates the single embedded XML document inside the `BinaryFormatter` graph.
pub(crate) fn embedded_xml(grbr: &[u8]) -> Result<&str, String> {
    const START: &[u8] = b"<?xml version=\"1.0\" encoding=\"utf-8\"?>";
    const END: &[u8] = b"</BattleRecord>";
    let start = find(grbr, START).ok_or_else(|| "GRBR has no embedded XML payload".to_owned())?;
    if find(&grbr[start + START.len()..], START).is_some() {
        return Err("GRBR contains more than one embedded XML payload".into());
    }
    let end = find(&grbr[start..], END)
        .map(|offset| start + offset + END.len())
        .ok_or_else(|| "GRBR embedded XML has no BattleRecord terminator".to_owned())?;
    std::str::from_utf8(&grbr[start..end])
        .map_err(|error| format!("GRBR embedded XML is not UTF-8: {error}"))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::select_round;
    use std::fmt::Write as _;

    /// The index deliberately carries none of the fields the match reader
    /// needs: selecting a native replay round must not require converting it.
    fn index(blue: &[i32], red: &[i32], rounds: &[i32]) -> Vec<u8> {
        let entries = |rounds: &[i32], tag: &str| {
            rounds.iter().fold(String::new(), |mut xml, round| {
                write!(xml, "<{tag}><round>{round}</round></{tag}>").unwrap();
                xml
            })
        };
        let players = [blue, red]
            .into_iter()
            .fold(String::new(), |mut xml, rounds| {
                write!(
                    xml,
                    "<PlayerRecord><playerRoundRecords>{}</playerRoundRecords></PlayerRecord>",
                    entries(rounds, "PlayerRoundRecord")
                )
                .unwrap();
                xml
            });
        format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><BattleRecord>\
            <playerRecords>{players}</playerRecords><matchDatas>{}</matchDatas>\
            <BattleInfo><BattleID>native</BattleID></BattleInfo></BattleRecord>",
            entries(rounds, "MatchSnapshotData")
        )
        .into_bytes()
    }

    #[test]
    fn round_selection_uses_actual_numbers_shared_by_both_players() {
        let grbr = index(&[0, 4, 7], &[4, 7, 9], &[0, 4, 7, 9]);
        let selected = select_round(&grbr, None).unwrap();
        assert_eq!(selected.round, 7);
        assert!(!selected.synthetic);
        assert_eq!(select_round(&grbr, Some(4)).unwrap().round, 4);
        assert!(select_round(&grbr, Some(9)).is_err());
        assert!(select_round(&grbr, Some(0)).is_err());
        assert!(select_round(&index(&[0], &[0], &[0]), None).is_err());
        assert!(select_round(&index(&[4, 4], &[4], &[4]), None).is_err());
    }
}
