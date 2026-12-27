//! Pre-combat opening (`S(0)`) state and net round deployment operations.
//!
//! Captures pure, presentation-independent semantic facts anchored at logical
//! frame `0`:
//!
//! - Every formation standing at combat start (with its origin, optional
//!   pre-move stance for moved legacy formations, pre-upgrade level, applied
//!   deployment-phase commander skills, and worn equipments with new-item
//!   flags), plus any formation recovered during this round at its pre-recovery
//!   stance.
//! - Constructions recovered by `field_recovery` during this round.
//! - Contraptions newly deployed during this round.
//! - Per-side opening economy/shop deltas (opening supply, reinforcement
//!   choice, newly unlocked units, and tower strengthen levels/deltas).
//!
//! Standalone inputs (`layout`, `fight`) degrade gracefully using the
//! layout's `UnitSource` and `record_position`/`record_rotated` fields.

use std::collections::{BTreeMap, HashMap};

use mechcore_document::{
    CompiledCatalog, Layout, Position, Region,
    compile::unit_footprint_with,
    layout::UnitSource,
    r#match::{Action, Offers, ReinforceChoice, SideState, SkillTarget, StateUnit, TurnActions},
};
use serde::Serialize;

use super::keys::{commander_skill_key, equipment_key, reinforce_card_key, technology_key};

/// Where a formation stands and its level, in world centimetres.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Stance {
    pub x: i64,
    pub z: i64,
    /// Occupied extents along the world's x and z axes.
    pub width: i64,
    pub depth: i64,
    /// The way its region faces, in tenths of a degree: toward the enemy in
    /// the main region, toward the map's centre line in a flank.
    pub facing: i64,
    pub level: i32,
}

impl Stance {
    #[must_use]
    pub const fn same_pose(self, other: Self) -> bool {
        self.x == other.x
            && self.z == other.z
            && self.width == other.width
            && self.depth == other.depth
            && self.facing == other.facing
    }
}

/// How a formation entered the board relative to this round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OpeningOrigin {
    /// Carried over from an earlier round.
    Legacy,
    /// Purchased via `buy_unit` during this round.
    Bought,
    /// Granted by a reinforcement card (`choose_reinforce_item`) during this round.
    Reinforced,
    /// Delivered by an officer as this round opened.
    Delivered,
    /// Joined this round without finer action attribution (round-1 advance team
    /// or standalone `layout`/`fight`/`mcfr` `UnitSource::Joined`).
    Joined,
}

/// Native deployment-phase commander skill acting on an object rather than an
/// area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentSkillKind {
    Redeployment,
    IntensiveTraining,
    FieldRecovery,
}

/// One deployment-phase commander skill applied to a formation this round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AppliedDeploymentSkill {
    pub skill_key: String,
    pub kind: DeploymentSkillKind,
}

/// One equipment worn by a formation at combat start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EquippedItem {
    pub key: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub added_this_round: bool,
}

/// One formation's `S(0)` opening state and net round deployment changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpeningFormation {
    pub team: u32,
    /// The formation's index in its side's state/layout.
    pub placement_index: i32,
    /// Recorded MCFR `formation_id` when the formation entered combat; absent
    /// when recovered before combat.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formation_id: Option<u64>,
    pub kind: String,
    /// Final standing pose at combat start (or pose immediately before recovery
    /// when `recovered` is `true`).
    pub stance: Stance,
    pub origin: OpeningOrigin,
    /// Round-opening pose when a `legacy` formation changed position or
    /// rotation during this round.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub moved_from: Option<Stance>,
    /// Level before this round's upgrades (present only when `stance.level > level_before`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level_before: Option<i32>,
    /// True when recovered by `field_recovery` during this round.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub recovered: bool,
    /// Deployment-phase commander skills applied to this formation this round.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_skills: Vec<AppliedDeploymentSkill>,
    /// Equipments worn at combat start (omitted when empty).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipments: Vec<EquippedItem>,
}

/// A map construction recovered via `field_recovery` during this round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecoveredConstruction {
    pub team: u32,
    pub index: i32,
    pub kind: String,
    pub x: i64,
    pub z: i64,
    pub width: i64,
    pub depth: i64,
    pub facing: i64,
    /// World-x segment offsets in centimetres relative to `x` (`[0]` for a
    /// turret; `[-2400, -1200, 0, 1200, 2400]` for a five-segment wall).
    pub segment_offsets: Vec<i64>,
    pub skill_key: String,
}

/// A contraption newly placed via `release_contraption` during this round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NewContraption {
    pub team: u32,
    pub index: i32,
    pub kind: String,
    pub x: i64,
    pub z: i64,
}

/// The reinforcement offer answer chosen during a match round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum OpeningReinforceChoice {
    Card { key: String },
    Refund { amount: i32 },
}

/// One deployment-phase decision recorded for a side during a match round, in
/// chronological order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OpeningAction {
    /// Document action type (e.g. `choose_reinforce_item`, `buy_unit`,
    /// `move_unit`, `upgrade_unit`, `unlock_unit`, `upgrade_technology`,
    /// `active_blueprint`, `active_energy_tower_skill`, `strengthen_tower`,
    /// `use_equipment`, `release_commander_skill`, `release_contraption`).
    #[serde(rename = "type")]
    pub action: String,
    /// Semantic key of the card, unit, technology, blueprint, tower skill,
    /// equipment, commander skill, contraption, or fortified tower.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Unit kind targeted or affected by the decision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    /// Researched technology semantic key (`upgrade_technology`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tech: Option<String>,
    /// Formation placement index acted upon when the decision creates or
    /// targets a formation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement_index: Option<i32>,
    /// Resulting formation or tower level when upgraded, fortified, or bought
    /// above level 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<i32>,
    /// True when a `buy_unit` or `move_unit` lands in a flank region.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flank: bool,
    /// Available supply after applying this decision.
    pub supply: i32,
    /// Supply spent by this decision (negative when gaining supply).
    pub spent: i32,
}

/// Per-side opening economy, reinforcement, shop unlock, tower deltas, and
/// chronological deployment decisions.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct OpeningSide {
    /// Supply available when the round's deployment opened (match rounds only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opening_supply: Option<i32>,
    /// Reinforcement answer taken this round, when the round dealt an offer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reinforce_choice: Option<OpeningReinforceChoice>,
    /// Unit kinds newly unlocked in the shop during this round.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unlocked_units: Vec<String>,
    /// Tower strengthen levels (indexed by pack tower slot order) at combat
    /// start (omitted when all zero or absent).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tower_strengthen_levels: Vec<i32>,
    /// Net tower strengthen level increases (indexed by pack tower slot order)
    /// during this round (omitted when all zero).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tower_strengthened: Vec<i32>,
    /// Chronological deployment actions taken during this round (match rounds only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<OpeningAction>,
}

/// Pre-combat opening (`S(0)`) semantic snapshot and net round deployment diff.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Opening {
    pub sides: [OpeningSide; 2],
    pub formations: Vec<OpeningFormation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovered_constructions: Vec<RecoveredConstruction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_contraptions: Vec<NewContraption>,
}

impl Opening {
    /// Returns the farthest `(abs_x, abs_z)` centimetres touched by any opening
    /// formation stance, pre-move stance, recovered construction, or new
    /// contraption.
    #[must_use]
    pub fn reach(&self) -> (i64, i64) {
        let mut reach = (0_i64, 0_i64);
        let mut include = |x: i64, z: i64| {
            reach.0 = reach.0.max(x.abs());
            reach.1 = reach.1.max(z.abs());
        };
        for f in &self.formations {
            include(
                f.stance.x.abs() + f.stance.width / 2,
                f.stance.z.abs() + f.stance.depth / 2,
            );
            if let Some(prev) = f.moved_from {
                include(prev.x.abs() + prev.width / 2, prev.z.abs() + prev.depth / 2);
            }
        }
        for c in &self.recovered_constructions {
            include(c.x.abs() + c.width / 2, c.z.abs() + c.depth / 2);
        }
        for c in &self.new_contraptions {
            include(c.x, c.z);
        }
        reach
    }
}

/// Builds a degraded [`Opening`] from a standalone [`Layout`] and recorded
/// formation IDs (used for standalone `layout` and `fight` inputs).
#[must_use]
pub fn opening_from_layout(
    catalog: &CompiledCatalog,
    layout: &Layout,
    formation_ids: &BTreeMap<(u32, i32), u64>,
) -> Opening {
    let mut sides = [OpeningSide::default(), OpeningSide::default()];
    let mut formations = Vec::new();
    for (team, side) in [(0_u32, &layout.blue), (1_u32, &layout.red)] {
        if side.tower_strengthen_levels.iter().any(|&lvl| lvl > 0) {
            sides[team as usize]
                .tower_strengthen_levels
                .clone_from(&side.tower_strengthen_levels);
        }
        for unit in &side.units {
            let rotated = unit.rotated.unwrap_or(false);
            let Some(extents) =
                unit_footprint_with(catalog, &unit.type_name, unit.position, rotated)
            else {
                continue;
            };
            let level = unit.level.unwrap_or(1);
            let stance = placement_stance_with(catalog, team, unit.position, extents, level);
            let origin = match unit.source {
                UnitSource::Legacy => OpeningOrigin::Legacy,
                UnitSource::Delivered => OpeningOrigin::Delivered,
                UnitSource::Joined => OpeningOrigin::Joined,
            };
            let moved_from = if unit.source == UnitSource::Legacy
                && (unit.record_position.is_some() || unit.record_rotated.is_some())
            {
                let prev_pos = unit.record_position.unwrap_or(unit.position);
                let prev_rot = unit.record_rotated.unwrap_or(rotated);
                unit_footprint_with(catalog, &unit.type_name, prev_pos, prev_rot)
                    .map(|prev_extents| {
                        placement_stance_with(catalog, team, prev_pos, prev_extents, level)
                    })
                    .filter(|prev| !prev.same_pose(stance))
            } else {
                None
            };
            formations.push(OpeningFormation {
                team,
                placement_index: unit.index,
                formation_id: formation_ids.get(&(team, unit.index)).copied(),
                kind: unit.type_name.clone(),
                stance,
                origin,
                moved_from,
                level_before: None,
                recovered: false,
                applied_skills: Vec::new(),
                equipments: unit
                    .equipments
                    .iter()
                    .map(|&id| EquippedItem {
                        key: equipment_key(catalog, id),
                        added_this_round: false,
                    })
                    .collect(),
            });
        }
    }
    formations.sort_by_key(|f| (f.team, f.placement_index));
    Opening {
        sides,
        formations,
        recovered_constructions: Vec::new(),
        new_contraptions: Vec::new(),
    }
}

struct TrackedFormation {
    kind: String,
    origin: OpeningOrigin,
    /// Opening stance for legacy formations (used for net `moved_from` diff).
    opening_stance: Option<Stance>,
    /// Level when this formation first appeared on the board in this round.
    initial_level: i32,
    /// Equipments already worn before this round's actions.
    initial_equipments: Vec<i32>,
    /// Most recent known active stance (preserved if recovered later).
    last_stance: Option<Stance>,
}

/// Builds a complete [`Opening`] by stepping a match round's actions from its
/// opening state to its closing deployment state.
///
/// # Errors
///
/// Refuses a decision the opening state does not admit.
#[allow(clippy::too_many_lines)]
pub fn opening_from_match(
    catalog: &CompiledCatalog,
    opening: [&SideState; 2],
    actions: &TurnActions,
    offers: Option<&Offers>,
    formation_ids: &BTreeMap<(u32, i32), u64>,
) -> Result<Opening, String> {
    let economy = &catalog.economy;
    let mut sides = [OpeningSide::default(), OpeningSide::default()];
    let mut formations = Vec::new();
    let mut recovered_constructions = Vec::new();
    let mut new_contraptions = Vec::new();

    for (team, (open_side, decisions)) in
        (0_u32..).zip(opening.into_iter().zip([&actions.blue, &actions.red]))
    {
        let mut tracked: BTreeMap<i32, TrackedFormation> = BTreeMap::new();
        for entry in open_side.active_units() {
            let origin = match entry.source {
                UnitSource::Legacy => OpeningOrigin::Legacy,
                UnitSource::Delivered => OpeningOrigin::Delivered,
                UnitSource::Joined => OpeningOrigin::Joined,
            };
            let st = unit_stance(catalog, team, entry);
            tracked.insert(
                entry.index,
                TrackedFormation {
                    kind: entry.type_name.clone(),
                    origin,
                    opening_stance: (origin == OpeningOrigin::Legacy).then_some(st).flatten(),
                    initial_level: entry.level.unwrap_or(1),
                    initial_equipments: entry.equipments.clone(),
                    last_stance: st,
                },
            );
        }

        let mut state = open_side.clone();
        let mut reinforce_choice = None;
        let mut side_actions = Vec::new();
        for action in decisions {
            if matches!(action, Action::ChooseAdvanceTeam { .. } | Action::Concede) {
                continue;
            }
            if let Action::ChooseReinforceItem { id, .. } = action {
                reinforce_choice = Some(match *id {
                    ReinforceChoice::Card(card) => OpeningReinforceChoice::Card {
                        key: reinforce_card_key(catalog, card),
                    },
                    ReinforceChoice::Refund(amount) => OpeningReinforceChoice::Refund { amount },
                });
            }
            let next = mechcore_document::transition::deployed(
                economy,
                &state,
                std::slice::from_ref(action),
                team == 1,
                offers,
            )
            .map_err(|error| error.to_string())?;
            side_actions.push(record_opening_action(catalog, team, action, &state, &next)?);
            for entry in next.active_units() {
                let st = unit_stance(catalog, team, entry);
                if let Some(existing) = tracked.get_mut(&entry.index) {
                    if st.is_some() {
                        existing.last_stance = st;
                    }
                } else {
                    let origin = match action {
                        Action::BuyUnit { .. } => OpeningOrigin::Bought,
                        Action::ChooseReinforceItem { .. } => OpeningOrigin::Reinforced,
                        _ => OpeningOrigin::Joined,
                    };
                    tracked.insert(
                        entry.index,
                        TrackedFormation {
                            kind: entry.type_name.clone(),
                            origin,
                            opening_stance: None,
                            initial_level: entry.level.unwrap_or(1),
                            initial_equipments: Vec::new(),
                            last_stance: st,
                        },
                    );
                }
            }
            state = next;
        }

        if reinforce_choice.is_none()
            && let Some(choice_idx) = state.reinforce_choice
            && choice_idx != Offers::UNANSWERED
            && let Some(choice) = offers.and_then(|deal| deal.choice(choice_idx))
        {
            reinforce_choice = Some(match choice {
                ReinforceChoice::Card(id) => OpeningReinforceChoice::Card {
                    key: reinforce_card_key(catalog, id),
                },
                ReinforceChoice::Refund(amount) => OpeningReinforceChoice::Refund { amount },
            });
        }

        // Collect deployment-phase commander skills applied this round.
        let mut skills_by_unit: HashMap<i32, Vec<AppliedDeploymentSkill>> = HashMap::new();
        let mut panel_slots: Vec<_> = state.battle_skills.iter().collect();
        panel_slots.sort_by_key(|slot| slot.index);
        for slot in panel_slots {
            let Some(release) = &slot.release else {
                continue;
            };
            if release.order.is_some() {
                continue;
            }
            let Some(kind) = deployment_skill_kind(catalog, slot.id) else {
                continue;
            };
            let skill_key = commander_skill_key(catalog, slot.id);
            match release.target {
                SkillTarget::Unit(idx) => {
                    skills_by_unit
                        .entry(idx)
                        .or_default()
                        .push(AppliedDeploymentSkill { skill_key, kind });
                }
                SkillTarget::Construction(idx) if kind == DeploymentSkillKind::FieldRecovery => {
                    if let Some(placement) = open_side.constructions.iter().find(|c| c.index == idx)
                    {
                        recovered_constructions.push(recovered_construction(
                            catalog,
                            team,
                            placement.index,
                            &placement.type_name,
                            placement.position,
                            skill_key,
                        ));
                    }
                }
                SkillTarget::Area(_) | SkillTarget::Construction(_) => {}
            }
        }

        let closing_units: HashMap<i32, &StateUnit> =
            state.units.iter().map(|u| (u.index, u)).collect();
        for (placement_index, info) in tracked {
            let closing = closing_units.get(&placement_index).copied();
            let recovered = closing.is_none_or(|u| u.recovered);
            let Some(stance) = (if recovered {
                info.last_stance
            } else {
                closing
                    .and_then(|u| unit_stance(catalog, team, u))
                    .or(info.last_stance)
            }) else {
                continue;
            };
            let moved_from = info.opening_stance.filter(|prev| !prev.same_pose(stance));
            let level_before = (stance.level > info.initial_level).then_some(info.initial_level);
            let mut applied_skills = skills_by_unit.remove(&placement_index).unwrap_or_default();
            applied_skills.sort_by(|a, b| {
                a.kind
                    .cmp(&b.kind)
                    .then_with(|| a.skill_key.cmp(&b.skill_key))
            });
            let equipments = if recovered {
                Vec::new()
            } else {
                closing.map_or_else(Vec::new, |u| {
                    diff_equipments(catalog, &info.initial_equipments, &u.equipments)
                })
            };
            formations.push(OpeningFormation {
                team,
                placement_index,
                formation_id: if recovered {
                    None
                } else {
                    formation_ids.get(&(team, placement_index)).copied()
                },
                kind: info.kind,
                stance,
                origin: info.origin,
                moved_from,
                level_before,
                recovered,
                applied_skills,
                equipments,
            });
        }

        // Newly deployed contraptions this round.
        let turn_cm = if team == 0 { 100 } else { -100 };
        for c in &state.contraptions {
            let existed = open_side
                .contraptions
                .iter()
                .any(|old| old.index == c.index);
            if !existed {
                new_contraptions.push(NewContraption {
                    team,
                    index: c.index,
                    kind: c.type_name.clone(),
                    x: i64::from(c.position.x) * turn_cm,
                    z: i64::from(c.position.y) * turn_cm,
                });
            }
        }

        // Per-side summary deltas.
        let mut unlocked_units: Vec<String> = state
            .unlocked_units
            .iter()
            .filter(|id| !open_side.unlocked_units.contains(id))
            .filter_map(|&id| {
                catalog
                    .unit_type_from_id(id)
                    .map(|(name, _)| name.to_owned())
            })
            .collect();
        unlocked_units.sort();
        unlocked_units.dedup();

        let tower_strengthen_levels = if state.tower_strengthen_levels.iter().any(|&lvl| lvl > 0) {
            state.tower_strengthen_levels.clone()
        } else {
            Vec::new()
        };
        let tower_deltas: Vec<i32> = state
            .tower_strengthen_levels
            .iter()
            .enumerate()
            .map(|(i, &after)| {
                let before = open_side
                    .tower_strengthen_levels
                    .get(i)
                    .copied()
                    .unwrap_or(0);
                (after - before).max(0)
            })
            .collect();
        let tower_strengthened = if tower_deltas.iter().any(|&d| d > 0) {
            tower_deltas
        } else {
            Vec::new()
        };

        sides[team as usize] = OpeningSide {
            opening_supply: Some(open_side.supply),
            reinforce_choice,
            unlocked_units,
            tower_strengthen_levels,
            tower_strengthened,
            actions: side_actions,
        };
    }

    formations.sort_by_key(|f| (f.team, f.placement_index));
    recovered_constructions.sort_by_key(|c| (c.team, c.index));
    new_contraptions.sort_by_key(|c| (c.team, c.index));

    Ok(Opening {
        sides,
        formations,
        recovered_constructions,
        new_contraptions,
    })
}

fn record_opening_action(
    catalog: &CompiledCatalog,
    team: u32,
    action: &Action,
    before: &SideState,
    after: &SideState,
) -> Result<OpeningAction, String> {
    let fields = serde_json::to_value(action).map_err(|error| error.to_string())?;
    let text = |field: &str| {
        fields
            .get(field)
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    };
    let action_type = text("type").unwrap_or_default();
    let mut key = text("name").or_else(|| text("tech"));
    let mut unit = None;
    let mut tech = None;
    let mut placement_index = None;
    let mut level = None;
    let mut flank = false;

    match action {
        Action::BuyUnit { .. } => {
            if let Some(created) = after
                .active_units()
                .find(|e| before.active_units().all(|prev| prev.index != e.index))
            {
                unit = Some(created.type_name.clone());
                key = Some(created.type_name.clone());
                placement_index = Some(created.index);
                level = created.level.filter(|&lvl| lvl > 1);
                flank = unit_stance(catalog, team, created).is_some_and(|st| st.facing % 1800 != 0);
            } else {
                unit.clone_from(&key);
            }
        }
        Action::MoveUnit { index, .. } => {
            placement_index = Some(*index);
            if let Some(moved) = after.active_units().find(|e| e.index == *index) {
                unit = Some(moved.type_name.clone());
                flank = unit_stance(catalog, team, moved).is_some_and(|st| st.facing % 1800 != 0);
            }
        }
        Action::UpgradeUnit { index } => {
            placement_index = Some(*index);
            if let Some(upgraded) = after.active_units().find(|e| e.index == *index) {
                unit = Some(upgraded.type_name.clone());
                level = upgraded.level;
            }
        }
        Action::UnlockUnit { .. } => {
            unit.clone_from(&key);
        }
        Action::UpgradeTechnology { tech: tech_id, .. } => {
            unit = text("unit");
            let tech_key = text("tech")
                .or_else(|| {
                    technology_key(catalog, unit.as_deref(), *tech_id).map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| format!("tech_{tech_id}"));
            key = Some(tech_key.clone());
            tech = Some(tech_key);
        }
        Action::StrengthenTower { tower } => {
            key = Some(tower_name_for_slot(catalog, *tower).to_owned());
            level = usize::try_from(*tower)
                .ok()
                .and_then(|slot| after.tower_strengthen_levels.get(slot).copied());
        }
        Action::UseEquipment { index, .. } => {
            placement_index = Some(*index);
            unit = after
                .active_units()
                .find(|e| e.index == *index)
                .map(|e| e.type_name.clone());
        }
        Action::ReleaseCommanderSkill { target, .. } => {
            if let SkillTarget::Unit(index) = target {
                placement_index = Some(*index);
                unit = before
                    .active_units()
                    .find(|e| e.index == *index)
                    .map(|e| e.type_name.clone());
            }
        }
        Action::ChooseReinforceItem { .. }
        | Action::ChooseAdvanceTeam { .. }
        | Action::ActiveBlueprint { .. }
        | Action::ActiveEnergyTowerSkill { .. }
        | Action::ReleaseContraption { .. }
        | Action::Concede => {}
    }

    Ok(OpeningAction {
        action: action_type,
        key,
        unit,
        tech,
        placement_index,
        level,
        flank,
        supply: after.supply,
        spent: before.supply - after.supply,
    })
}

fn tower_name_for_slot(catalog: &CompiledCatalog, slot: i32) -> &str {
    usize::try_from(slot)
        .ok()
        .and_then(|idx| catalog.rules.world.tower_slots.get(idx))
        .map_or("tower", String::as_str)
}

fn deployment_skill_kind(catalog: &CompiledCatalog, skill_id: i32) -> Option<DeploymentSkillKind> {
    if catalog.is_redeploy_skill(skill_id) {
        Some(DeploymentSkillKind::Redeployment)
    } else if catalog.is_training_skill(skill_id) {
        Some(DeploymentSkillKind::IntensiveTraining)
    } else if catalog.is_recovery_skill(skill_id) {
        Some(DeploymentSkillKind::FieldRecovery)
    } else {
        None
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "structure segment offsets in centimetres stay well within i64"
)]
fn recovered_construction(
    catalog: &CompiledCatalog,
    team: u32,
    index: i32,
    kind: &str,
    position: Position,
    skill_key: String,
) -> RecoveredConstruction {
    let turn = if team == 0 { 100 } else { -100 };
    let entry = catalog.constructions.get(kind);
    let (width, depth) = entry
        .and_then(|s| s.footprint)
        .map_or((2_000, 2_000), |(w, d)| (w * 100, d * 100));
    let mut segment_offsets: Vec<i64> = catalog.structure_segment_offsets(kind).map_or_else(
        || vec![0],
        |offsets| {
            offsets
                .iter()
                .map(|&m| (m * (turn as f64)).round() as i64)
                .collect()
        },
    );
    segment_offsets.sort_unstable();
    RecoveredConstruction {
        team,
        index,
        kind: kind.to_owned(),
        x: i64::from(position.x) * turn,
        z: i64::from(position.y) * turn,
        width,
        depth,
        facing: if team == 0 { 0 } else { 1800 },
        segment_offsets,
        skill_key,
    }
}

fn diff_equipments(catalog: &CompiledCatalog, before: &[i32], after: &[i32]) -> Vec<EquippedItem> {
    let mut remaining: HashMap<i32, usize> = HashMap::new();
    for &id in before {
        *remaining.entry(id).or_default() += 1;
    }
    after
        .iter()
        .map(|&id| {
            let existed = remaining.get_mut(&id).is_some_and(|count| {
                if *count > 0 {
                    *count -= 1;
                    true
                } else {
                    false
                }
            });
            EquippedItem {
                key: equipment_key(catalog, id),
                added_this_round: !existed,
            }
        })
        .collect()
}

fn unit_stance(catalog: &CompiledCatalog, team: u32, unit: &StateUnit) -> Option<Stance> {
    let position = unit.position?;
    let rotated = unit.rotated.unwrap_or(false);
    let extents = unit_footprint_with(catalog, &unit.type_name, position, rotated)?;
    Some(placement_stance_with(
        catalog,
        team,
        position,
        extents,
        unit.level.unwrap_or(1),
    ))
}

/// Computes a formation's world-space [`Stance`] in centimetres and tenths of a
/// degree against an explicit [`CompiledCatalog`].
#[must_use]
pub fn placement_stance_with(
    catalog: &CompiledCatalog,
    team: u32,
    position: Position,
    (width, depth): (i64, i64),
    level: i32,
) -> Stance {
    let turn = if team == 0 { 100 } else { -100 };
    let x = i64::from(position.x) * turn;
    let z = i64::from(position.y) * turn;
    let facing = match catalog.region_of(position) {
        Region::Main if team == 0 => 0,
        Region::Main => 1800,
        _ if x < 0 => 900,
        _ => 2700,
    };
    Stance {
        x,
        z,
        width: width * 100,
        depth: depth * 100,
        facing,
        level,
    }
}

/// Computes a formation's world-space [`Stance`] in centimetres and tenths of a
/// degree. Red's coordinates turn half a turn around the origin.
#[must_use]
pub fn placement_stance(
    team: u32,
    position: Position,
    (width, depth): (i64, i64),
    level: i32,
) -> Stance {
    CompiledCatalog::with_current(|catalog| {
        placement_stance_with(catalog, team, position, (width, depth), level)
    })
}

#[cfg(test)]
#[cfg(feature = "mechabellum-tests")]
mod tests {
    use super::*;
    use mechcore_document::{
        layout::StaticPlacement,
        r#match::{Allowances, NextIndex, PanelSkill},
    };

    fn state_unit(type_name: &str, index: i32, x: i32, y: i32, source: &str) -> StateUnit {
        serde_json::from_str(&format!(
            r#"{{"name": "{type_name}", "index": {index}, "position": {{"x": {x}, "y": {y}}}, "level": 1, "source": "{source}", "value": 100}}"#
        ))
        .unwrap()
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn match_opening_tracks_net_buys_moves_upgrades_skills_recoveries_and_contraptions() {
        let catalog = CompiledCatalog::test_mechabellum();
        let _scope = CompiledCatalog::enter_scope(catalog);
        let shop = Allowances {
            buys_remaining: 5,
            unlocks_remaining: 2,
            contraptions_remaining: 3,
        };
        let mut blue_legacy = state_unit("crawler", 0, 0, -100, "legacy");
        blue_legacy.exp = Some("450/450".parse().unwrap());
        let mut blue_still = state_unit("fang", 1, -80, -100, "legacy");
        blue_still.exp = Some("450/450".parse().unwrap());
        let blue_sold = state_unit("rhino", 2, 100, -100, "legacy");

        let blue = SideState {
            supply: 5000,
            unlocked_units: vec![9, 10], // fang, crawler
            shop: shop.clone(),
            next_index: NextIndex {
                unit: 3,
                contraption: 0,
            },
            tower_strengthen_levels: vec![0, 0],
            equipments: vec![13_030_001],
            battle_skills: vec![
                PanelSkill {
                    index: 0,
                    id: 1_000_001, // redeployment
                    cooldown: 0,
                    standing: Vec::new(),
                    release: None,
                },
                PanelSkill {
                    index: 1,
                    id: 1_100_001, // intensive_training
                    cooldown: 0,
                    standing: Vec::new(),
                    release: None,
                },
                PanelSkill {
                    index: 2,
                    id: 900_001, // field_recovery
                    cooldown: 0,
                    standing: Vec::new(),
                    release: None,
                },
                PanelSkill {
                    index: 3,
                    id: 900_001, // second field_recovery for construction
                    cooldown: 0,
                    standing: Vec::new(),
                    release: None,
                },
            ],
            units: vec![blue_legacy, blue_still, blue_sold],
            constructions: vec![StaticPlacement {
                type_name: "defensive_wall".into(),
                index: 0,
                position: Position { x: 0, y: -40 },
            }],
            ..SideState::default()
        };
        let red = SideState {
            supply: 4000,
            unlocked_units: vec![9],
            shop,
            next_index: NextIndex {
                unit: 0,
                contraption: 0,
            },
            tower_strengthen_levels: vec![1, 0],
            ..SideState::default()
        };
        let actions = TurnActions {
            blue: vec![
                Action::UnlockUnit { unit: 1 }, // fortress
                Action::BuyUnit {
                    unit: 9,
                    position: Some(Position { x: -330, y: 100 }),
                    rotated: false,
                },
                // Redeploy & move legacy crawler 0, then upgrade it.
                Action::ReleaseCommanderSkill {
                    index: 0,
                    id: 1_000_001,
                    target: SkillTarget::Unit(0),
                },
                Action::MoveUnit {
                    index: 0,
                    position: Position { x: 140, y: -100 },
                    rotated: false,
                },
                Action::UpgradeUnit { index: 0 },
                // Upgrade legacy fang 1 without moving — must NOT emit moved_from!
                Action::UpgradeUnit { index: 1 },
                // Intensive training + upgrade + equipment on newly bought fang 3.
                Action::ReleaseCommanderSkill {
                    index: 1,
                    id: 1_100_001,
                    target: SkillTarget::Unit(3),
                },
                Action::UpgradeUnit { index: 3 },
                Action::UseEquipment {
                    equipment: 13_030_001,
                    index: 3,
                },
                // Recover legacy rhino 2 and defensive wall 0.
                Action::ReleaseCommanderSkill {
                    index: 2,
                    id: 900_001,
                    target: SkillTarget::Unit(2),
                },
                Action::ReleaseCommanderSkill {
                    index: 3,
                    id: 900_001,
                    target: SkillTarget::Construction(0),
                },
                Action::ReleaseContraption {
                    contraption: 10_001, // shield
                    position: Position { x: -40, y: -80 },
                },
                Action::StrengthenTower { tower: 0 },
            ],
            red: vec![Action::BuyUnit {
                unit: 9,
                position: Some(Position { x: 0, y: -120 }),
                rotated: false,
            }],
        };
        let ids = BTreeMap::from([((0, 0), 10), ((0, 1), 11), ((0, 3), 13), ((1, 0), 20)]);
        let opening = opening_from_match(catalog, [&blue, &red], &actions, None, &ids).unwrap();

        assert_eq!(opening.sides[0].opening_supply, Some(5000));
        assert_eq!(opening.sides[0].unlocked_units, ["fortress"]);
        assert_eq!(opening.sides[0].tower_strengthen_levels, [1, 0]);
        assert_eq!(opening.sides[0].tower_strengthened, [1, 0]);
        assert_eq!(opening.sides[0].actions.len(), 13);
        assert_eq!(opening.sides[0].actions[0].action, "unlock_unit");
        assert_eq!(
            opening.sides[0].actions[0].unit.as_deref(),
            Some("fortress")
        );
        assert_eq!(opening.sides[0].actions[1].action, "buy_unit");
        assert_eq!(opening.sides[0].actions[1].unit.as_deref(), Some("fang"));
        assert!(opening.sides[0].actions[1].flank);
        assert_eq!(opening.sides[0].actions[4].action, "upgrade_unit");
        assert_eq!(opening.sides[0].actions[4].level, Some(2));
        assert_eq!(
            opening.sides[0].actions[9].action,
            "release_commander_skill"
        );
        assert_eq!(opening.sides[0].actions[9].unit.as_deref(), Some("rhino"));
        assert!(opening.sides[0].actions[9].spent < 0);
        assert_eq!(opening.sides[0].actions[12].action, "strengthen_tower");
        assert_eq!(
            opening.sides[0].actions[12].key.as_deref(),
            Some("energy_tower")
        );
        assert_eq!(opening.sides[0].actions[12].level, Some(1));
        assert_eq!(opening.sides[1].opening_supply, Some(4000));
        assert_eq!(opening.sides[1].actions.len(), 1);
        assert!(!opening.sides[1].actions[0].flank);
        assert_eq!(opening.sides[1].tower_strengthen_levels, [1, 0]);
        assert_eq!(opening.sides[1].tower_strengthened, [] as [i32; 0]);

        let by_idx = |team: u32, idx: i32| {
            opening
                .formations
                .iter()
                .find(|f| f.team == team && f.placement_index == idx)
                .unwrap()
        };

        // Crawler 0: legacy, moved, upgraded, redeployed.
        let f0 = by_idx(0, 0);
        assert_eq!(f0.origin, OpeningOrigin::Legacy);
        assert_eq!(f0.formation_id, Some(10));
        assert_eq!(f0.stance.x, 14_000);
        assert_eq!(f0.stance.level, 2);
        assert_eq!(f0.level_before, Some(1));
        assert_eq!(f0.moved_from.unwrap().x, 0);
        assert_eq!(
            f0.applied_skills,
            [AppliedDeploymentSkill {
                skill_key: "redeployment".into(),
                kind: DeploymentSkillKind::Redeployment,
            }]
        );

        // Fang 1: upgraded without moving -> moved_from MUST be None!
        let f1 = by_idx(0, 1);
        assert_eq!(f1.origin, OpeningOrigin::Legacy);
        assert_eq!(f1.moved_from, None);
        assert_eq!(f1.level_before, Some(1));
        assert_eq!(f1.stance.level, 2);

        // Rhino 2: recovered -> formation_id None, recovered true, preserves pre-recovery stance.
        let f2 = by_idx(0, 2);
        assert_eq!(f2.origin, OpeningOrigin::Legacy);
        assert_eq!(f2.formation_id, None);
        assert!(f2.recovered);
        assert_eq!((f2.stance.x, f2.stance.z), (10_000, -10_000));
        assert_eq!(
            f2.applied_skills,
            [AppliedDeploymentSkill {
                skill_key: "field_recovery".into(),
                kind: DeploymentSkillKind::FieldRecovery,
            }]
        );

        // Bought Fang 3: bought + intensive_training + upgraded + new equipment, flank facing.
        let f3 = by_idx(0, 3);
        assert_eq!(f3.origin, OpeningOrigin::Bought);
        assert_eq!(f3.formation_id, Some(13));
        assert_eq!(f3.moved_from, None);
        assert_eq!(f3.stance.facing, 900);
        assert_eq!(f3.level_before, Some(1));
        assert_eq!(f3.stance.level, 2);
        assert_eq!(
            f3.applied_skills,
            [AppliedDeploymentSkill {
                skill_key: "intensive_training".into(),
                kind: DeploymentSkillKind::IntensiveTraining,
            }]
        );
        assert_eq!(
            f3.equipments,
            [EquippedItem {
                key: "laser_sights".into(),
                added_this_round: true,
            }]
        );

        // Recovered defensive wall preserves 5 segments.
        assert_eq!(opening.recovered_constructions.len(), 1);
        let wall = &opening.recovered_constructions[0];
        assert_eq!(wall.kind, "defensive_wall");
        assert_eq!(wall.skill_key, "field_recovery");
        assert_eq!(
            (wall.x, wall.z, wall.width, wall.depth),
            (0, -4_000, 6_000, 1_000)
        );
        assert_eq!(wall.segment_offsets, [-2400, -1200, 0, 1200, 2400]);

        // New shield contraption recorded.
        assert_eq!(opening.new_contraptions.len(), 1);
        assert_eq!(opening.new_contraptions[0].kind, "shield");
        assert_eq!(
            (opening.new_contraptions[0].x, opening.new_contraptions[0].z),
            (-4_000, -8_000)
        );
    }

    #[test]
    fn standalone_layout_degrades_gracefully_preserving_source_and_record_pose() {
        let catalog = CompiledCatalog::test_mechabellum();
        let _scope = CompiledCatalog::enter_scope(catalog);
        let layout = mechcore_document::parse_embedded_yaml(
            br"
kind: layout
round: 3
blue:
  units:
  - {name: fang, index: 0, position: {x: 40, y: -100}, recordPosition: {x: 0, y: -100}}
  - {name: rhino, index: 1, position: {x: -60, y: -100}, source: delivered}
  - {name: crawler, index: 2, position: {x: 100, y: -100}, source: joined}
red:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -120}, rotated: true, recordRotated: false}
",
        )
        .unwrap();
        let ids = BTreeMap::from([((0, 0), 1), ((0, 1), 2), ((0, 2), 3), ((1, 0), 4)]);
        let opening = opening_from_layout(catalog, &layout, &ids);
        assert_eq!(opening.formations.len(), 4);
        assert_eq!(opening.formations[0].origin, OpeningOrigin::Legacy);
        assert_eq!(opening.formations[0].moved_from.unwrap().x, 0);
        assert_eq!(opening.formations[1].origin, OpeningOrigin::Delivered);
        assert_eq!(opening.formations[2].origin, OpeningOrigin::Joined);
        // Red marksman is 20×20 square, so rotating doesn't change footprint extents;
        // check a non-square unit (fang) rotation too.
        assert_eq!(opening.formations[3].origin, OpeningOrigin::Legacy);
        assert_eq!(opening.formations[3].moved_from, None);
    }

    #[test]
    fn moving_back_to_opening_pose_leaves_no_moved_from_marker() {
        let catalog = CompiledCatalog::test_mechabellum();
        let _scope = CompiledCatalog::enter_scope(catalog);
        let shop = Allowances {
            buys_remaining: 2,
            unlocks_remaining: 1,
            contraptions_remaining: 2,
        };
        let blue = SideState {
            supply: 500,
            shop,
            next_index: NextIndex {
                unit: 1,
                contraption: 0,
            },
            battle_skills: vec![PanelSkill {
                index: 0,
                id: 1_000_001,
                cooldown: 0,
                standing: Vec::new(),
                release: None,
            }],
            units: vec![state_unit("crawler", 0, 0, -100, "legacy")],
            ..SideState::default()
        };
        let actions = TurnActions {
            blue: vec![
                Action::ReleaseCommanderSkill {
                    index: 0,
                    id: 1_000_001,
                    target: SkillTarget::Unit(0),
                },
                Action::MoveUnit {
                    index: 0,
                    position: Position { x: 80, y: -100 },
                    rotated: false,
                },
                Action::MoveUnit {
                    index: 0,
                    position: Position { x: 0, y: -100 },
                    rotated: false,
                },
            ],
            red: vec![],
        };
        let opening = opening_from_match(
            catalog,
            [&blue, &SideState::default()],
            &actions,
            None,
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(opening.formations[0].moved_from, None);
        assert_eq!(opening.formations[0].applied_skills.len(), 1);
    }
}
