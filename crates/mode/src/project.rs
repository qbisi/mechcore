//! Projects a match position onto the layout a fight simulates.
//!
//! `docs/spec/document/state.md` defines the projection: what a fight cannot observe is
//! dropped, most of what it can is copied, and three fields are translated.
//! A supply, a shop, a reinforcement offer and the two allocators do not
//! survive; formations, constructions, contraptions and the tower levels do,
//! and the units inherited from earlier rounds are the legacy ones.
//!
//! The three that are neither dropped nor copied are the Research Center's
//! blueprints, of which a layout keeps only the two enhancement chains, the
//! Energy Tower's skills, of which it keeps only the two a fight can see, and
//! the skill panel, of which it keeps what earlier releases left standing and
//! what this round released.

use std::collections::BTreeMap;

use mechcore_document::layout::{
    BattleSkillEntry, BattleSkillRelease, Layout, Side, StandingBattleSkill, Team, UnitSource,
};
use mechcore_document::r#match::{
    Action, Offers, SideState, SkillTarget, State, StateUnit, TurnActions,
};
use mechcore_document::migrate::{
    migrate_fight_layout_in, migrate_layout_with_report_in, peek_build,
};
use mechcore_document::standalone::StandaloneBody;
use mechcore_document::territory::Standard1v1Map;
use mechcore_document::{
    DocumentKind, compile_layout_with, fight, parse_fight_yaml_with, parse_layout_yaml_with,
};
use mechcore_modpack::CompiledRules;
use mechcore_modpack::compiled::InitOrderMetadata;

use super::StandardMode;
use super::codec::{
    check_flank_round, check_side_board, parse_standalone_yaml_bytes, stated_match,
};
use super::economy::CompiledGrantPayload;
use super::migrate::migrate_match_turn;
use super::opening::{self, Stated};
use super::{reinforcement, transition};

/// Reads and projects a standalone state, preserving its resolved physical map
/// and seed. Unit reinforcement names are interpreted in the state's stated round.
///
/// # Errors
///
/// Returns a malformed state or a side whose effects cannot be projected.
pub fn read_state(mode: &StandardMode, bytes: &[u8]) -> Result<Layout, String> {
    let standalone = parse_standalone_yaml_bytes(mode, bytes)?;
    let build = mode
        .rules
        .require_build(standalone.build.as_deref())?
        .unwrap_or_default();
    let StandaloneBody::Round(round_body) = standalone.body else {
        return Err("state needs round >= 1".into());
    };
    project_state(
        mode,
        &round_body.state,
        standalone.round,
        &build,
        standalone.map_id,
        Some(standalone.seed),
    )
}

fn project_state(
    mode: &StandardMode,
    state: &State,
    round: i32,
    build: &str,
    map_id: Option<i32>,
    seed: Option<i32>,
) -> Result<Layout, String> {
    let map = mode.resolve_1v1_map(map_id)?;
    check_flank_round(&state.blue, round, &map, false).map_err(|e| format!("side blue: {e}"))?;
    check_flank_round(&state.red, round, &map, true).map_err(|e| format!("side red: {e}"))?;
    let structure_levels = map.structure_levels_from_sides(
        &state.blue.tower_strengthen_levels,
        &state.red.tower_strengthen_levels,
    )?;
    let blue = project_side(mode, &state.blue, Team::Blue, "blue")?;
    let red = project_side(mode, &state.red, Team::Red, "red")?;
    let sides = BTreeMap::from([(map.slots[0].clone(), blue), (map.slots[1].clone(), red)]);
    Ok(Layout {
        kind: DocumentKind::Layout,
        game_build: build.to_owned(),
        map: Some(map.map_slug),
        seed,
        round,
        sides,
        structure_levels,
    })
}

/// A deployment state, its projected layout, and any projection warnings.
pub struct Deployment {
    pub state: State,
    pub layout: Layout,
    pub warnings: Vec<String>,
}

/// A projected combat [`Layout`] together with any order-sensitivity warnings
/// collected while replaying match deployment history.
pub struct ProjectedLayout {
    pub layout: Layout,
    pub warnings: Vec<String>,
}

/// Projects one round of a match YAML document (`kind: match`) into its
/// starting combat [`Layout`], transparently migrating older builds and
/// verifying opening and reinforcement deals for current-build matches.
///
/// # Errors
///
/// Returns an error if the document is not a valid match, lacks the requested
/// round, fails opening/reinforcement verification, or cannot be projected.
pub fn match_layout_bytes(
    mode: &StandardMode,
    bytes: &[u8],
    round: Option<i32>,
) -> Result<ProjectedLayout, String> {
    let stated_build = peek_build(bytes)?;
    if !mode.rules.is_current_build(stated_build.as_deref()) {
        let migrated = migrate_match_turn(mode, bytes, round)?;
        let turn = migrated
            .game
            .turns
            .first()
            .ok_or("this match holds no deployment round")?;
        let deployed = deployment(
            mode,
            &turn.state,
            &turn.actions,
            turn.round,
            migrated.game.map_id,
            migrated.game.seed,
        )?;
        return Ok(ProjectedLayout {
            layout: deployed.layout,
            warnings: deployed.warnings,
        });
    }
    let stated =
        stated_match(mode, bytes)?.ok_or("the document names itself a match and holds none")?;
    let round = round
        .or_else(|| {
            stated
                .turns
                .iter()
                .map(|turn| turn.round)
                .filter(|round| *round > 0)
                .max()
        })
        .ok_or("this match holds no deployment round")?;
    let turn = stated
        .turns
        .iter()
        .find(|turn| turn.round == round)
        .ok_or_else(|| {
            format!(
                "this match holds no round {round}; it holds {} of them",
                stated.turns.len()
            )
        })?;
    mode.rules.require_build(Some(&stated.build))?;
    opening::verify(mode, &stated)
        .and_then(|opening| reinforcement::verify(mode, &stated, &opening))?;
    let deployed = deployment(
        mode,
        &turn.state,
        &turn.actions,
        round,
        stated.map_id,
        stated.seed,
    )?;
    Ok(ProjectedLayout {
        layout: deployed.layout,
        warnings: deployed.warnings,
    })
}

/// Projects a YAML battle document (`layout`, `fight`, or `match`) into its
/// starting combat [`Layout`], migrating older builds automatically.
///
/// # Errors
///
/// Returns an error when `kind` is not one of `Layout`, `Fight`, or `Match`,
/// or when parsing, migrating, or projecting fails.
pub fn layout_from_document(
    mode: &StandardMode,
    kind: DocumentKind,
    bytes: &[u8],
    round: Option<i32>,
) -> Result<ProjectedLayout, String> {
    match kind {
        DocumentKind::Layout => {
            let stated = peek_build(bytes)?;
            let layout = if mode.rules.is_current_build(stated.as_deref()) {
                parse_layout_yaml_with(&mode.rules, bytes)?
            } else {
                migrate_layout_with_report_in(&mode.rules, bytes)?.0
            };
            Ok(ProjectedLayout {
                layout,
                warnings: Vec::new(),
            })
        }
        DocumentKind::Fight => {
            let stated = peek_build(bytes)?;
            let layout = if mode.rules.is_current_build(stated.as_deref()) {
                parse_fight_yaml_with(&mode.rules, bytes).map(|f| fight::project(&f))?
            } else {
                migrate_fight_layout_in(&mode.rules, bytes)?
            };
            Ok(ProjectedLayout {
                layout,
                warnings: Vec::new(),
            })
        }
        DocumentKind::Match => match_layout_bytes(mode, bytes, round),
        other => Err(format!(
            "a {} document has no layout projection",
            other.name()
        )),
    }
}

/// Projects an ordered deployment, warning when technology initialization
/// history cannot be represented by the resulting layout.
///
/// # Errors
///
/// Returns a deployment or projection error; warnings do not refuse a layout.
pub fn deployment(
    mode: &StandardMode,
    opening: &State,
    actions: &TurnActions,
    round: i32,
    map_id: i32,
    seed: i32,
) -> Result<Deployment, String> {
    let map = mode.resolve_1v1_map(Some(map_id))?;
    let mut warnings = Vec::new();
    let mut deploy = |opened: &SideState, actions: &[Action], red| {
        let (position, side_warnings) = deploy_side(
            mode,
            &map,
            opened,
            actions,
            red,
            opening.reinforce_offers.as_ref(),
        )?;
        let side = if red { "red" } else { "blue" };
        warnings.extend(
            side_warnings
                .into_iter()
                .map(|warning| format!("round {round} {side}: {warning}")),
        );
        Ok::<_, String>(position)
    };
    let state = State {
        random_state: opening.random_state,
        reinforce_pool: opening.reinforce_pool.clone(),
        reinforce_offers: opening.reinforce_offers.clone(),
        blue: deploy(&opening.blue, &actions.blue, false)?,
        red: deploy(&opening.red, &actions.red, true)?,
    };
    let layout = project(mode, opening, &state, round, map_id, seed)?;
    Ok(Deployment {
        state,
        layout,
        warnings,
    })
}

/// Apply one side's decisions and identify history that a layout cannot carry.
/// Conversion and formatting use the same boundary as battle verification.
fn deploy_side(
    mode: &StandardMode,
    map: &Standard1v1Map,
    opened: &SideState,
    actions: &[Action],
    red: bool,
    offers: Option<&Offers>,
) -> Result<(SideState, Vec<String>), String> {
    let mut position = opened.clone();
    let mut history = InitializationHistory::default();
    let meta = mode.rules.init_order();
    for action in actions {
        let next = transition::deployed_on_map(
            mode,
            map,
            &position,
            std::slice::from_ref(action),
            red,
            offers,
        )
        .map_err(|error| error.to_string())?;
        history.record_with(meta, &position, &next, action);
        position = next;
    }
    let warnings = history.warnings_with(meta, opened, &position);
    Ok((position, warnings))
}

/// Initialization effects that cannot be reconstructed from endpoint state.
/// Record these while stepping the actual history, before normalizing actions.
#[derive(Clone, Default)]
pub struct InitializationHistory {
    cloak_after_flank: std::collections::BTreeMap<i32, std::collections::BTreeSet<i32>>,
    landed_extra_weapons: std::collections::BTreeSet<(i32, i32)>,
}

impl InitializationHistory {
    pub(crate) fn record_with(
        &mut self,
        meta: &InitOrderMetadata,
        before: &SideState,
        after: &SideState,
        action: &Action,
    ) {
        if let Action::UpgradeTechnology { tech, .. } = *action {
            for cloak in &meta.cloak_techs {
                if cloak.tech_id == tech {
                    self.cloak_after_flank.entry(tech).or_default().extend(
                        before
                            .active_units()
                            .filter(|entry| {
                                entry.type_name == cloak.unit_slug && entry.travelling == Some(true)
                            })
                            .map(|entry| entry.index),
                    );
                }
            }
            for pair in &meta.landed_extra_weapon_pairs {
                if pair.extra_weapon_tech_id == tech && before.techs.contains(&pair.land_tech_id) {
                    self.landed_extra_weapons
                        .insert((pair.land_tech_id, pair.extra_weapon_tech_id));
                }
            }
        }
        for indices in self.cloak_after_flank.values_mut() {
            indices.retain(|index| {
                after
                    .active_units()
                    .any(|entry| entry.index == *index && entry.travelling == Some(true))
            });
        }
        self.cloak_after_flank
            .retain(|_, indices| !indices.is_empty());
    }

    #[must_use]
    pub(crate) fn warnings_with(
        &self,
        meta: &InitOrderMetadata,
        opened: &SideState,
        position: &SideState,
    ) -> Vec<String> {
        let mut warnings = Vec::new();
        for cloak in &meta.cloak_techs {
            if let Some(indices) = self.cloak_after_flank.get(&cloak.tech_id)
                && !indices.is_empty()
            {
                warnings.push(format!(
                    "{} activated after flank deployment of {} formations {indices:?}. The layout activates technologies before flank deployment and cannot preserve that native initialization order. The match retains the historical operation order instead of reconstructing the standard sequence.",
                    cloak.tech_name, cloak.unit_label
                ));
            }
        }
        for g2a in &meta.ground_to_air_techs {
            let affected =
                travelling_research_formations(opened, position, g2a.tech_id, &g2a.unit_slug);
            if !affected.is_empty()
                && let Some((_, officer_name)) = meta
                    .air_officers
                    .iter()
                    .find(|(id, _)| position.all_modifier_ids().any(|held| held == *id))
            {
                warnings.push(format!(
                    "{} acquired with {officer_name} and travelling {} formations {affected:?}. Native life corrections depend on whether research follows flank deployment. State/layout does not preserve this initialization history, including after match normalization; the projected fight may differ.",
                    g2a.tech_name, g2a.unit_label
                ));
            }
        }
        for clear in &meta.terrain_clear_techs {
            let affected =
                travelling_research_formations(opened, position, clear.tech_id, &clear.unit_slug);
            if !affected.is_empty() {
                warnings.push(format!(
                    "{} acquired with travelling {} formations {affected:?}. Native terrain-clearing activation depends on whether research follows flank deployment. State/layout does not preserve this initialization history, including after match normalization; the projected fight may differ.",
                    clear.tech_name, clear.unit_label
                ));
            }
        }
        for pair in &meta.landed_extra_weapon_pairs {
            if (opened.techs.contains(&pair.land_tech_id)
                || self
                    .landed_extra_weapons
                    .contains(&(pair.land_tech_id, pair.extra_weapon_tech_id)))
                && position.techs.contains(&pair.extra_weapon_tech_id)
                && let Some((_, officer_name)) = meta
                    .air_officers
                    .iter()
                    .find(|(id, _)| position.all_modifier_ids().any(|held| held == *id))
            {
                let affected = position
                    .active_units()
                    .filter(|entry| entry.type_name == pair.unit_slug)
                    .map(|entry| entry.index)
                    .collect::<Vec<_>>();
                if !affected.is_empty() {
                    warnings.push(format!(
                        "{} formations {affected:?} have {}, {officer_name} and {}. Native extra-weapon officer corrections can retain cross-round initialization history or differ when {} is researched after {} in this round. State/layout does not preserve those corrections; the projected fight may differ.",
                        pair.unit_label,
                        pair.extra_weapon_tech_name,
                        pair.land_tech_name,
                        pair.extra_weapon_tech_name,
                        pair.land_tech_name
                    ));
                }
            }
        }
        warnings
    }
}

/// Travelling formations exposed to a technology's acquisition this deployment.
fn travelling_research_formations(
    opening: &SideState,
    deployed: &SideState,
    technology: i32,
    unit_type: &str,
) -> Vec<i32> {
    if opening.techs.contains(&technology) || !deployed.techs.contains(&technology) {
        return Vec::new();
    }
    deployed
        .active_units()
        .filter(|entry| entry.type_name == unit_type && entry.travelling == Some(true))
        .map(|entry| entry.index)
        .collect()
}

/// Projects one round's position onto a layout: `state`, which the round
/// opened with as `opening` or reached from it.
///
/// # Errors
///
/// Returns an error when a released skill has no layout type or aims at a
/// target a layout cannot state.
pub fn project(
    mode: &StandardMode,
    opening: &State,
    state: &State,
    round: i32,
    map_id: i32,
    seed: i32,
) -> Result<Layout, String> {
    project_standalone(
        mode,
        opening,
        state,
        round,
        mode.rules.build_or_empty(),
        Some(map_id),
        Some(seed),
    )
}

/// Projects one round's position onto a layout for standalone `state` inputs
/// where `map_id` and `seed` may be omitted.
///
/// # Errors
///
/// Returns an error when a released skill has no layout type or aims at a
/// target a layout cannot state.
pub fn project_standalone(
    mode: &StandardMode,
    opening: &State,
    state: &State,
    round: i32,
    build: &str,
    map_id: Option<i32>,
    seed: Option<i32>,
) -> Result<Layout, String> {
    mode.rules.require_build(Some(build))?;
    let map = mode.resolve_1v1_map(map_id)?;
    check_flank_round(&state.blue, round, &map, false).map_err(|e| format!("side blue: {e}"))?;
    check_flank_round(&state.red, round, &map, true).map_err(|e| format!("side red: {e}"))?;
    let structure_levels = map.structure_levels_from_sides(
        &state.blue.tower_strengthen_levels,
        &state.red.tower_strengthen_levels,
    )?;
    let blue = with_opening(mode, &opening.blue, &state.blue, Team::Blue, "blue")?;
    let red = with_opening(mode, &opening.red, &state.red, Team::Red, "red")?;
    let sides = BTreeMap::from([(map.slots[0].clone(), blue), (map.slots[1].clone(), red)]);
    Ok(Layout {
        kind: DocumentKind::Layout,
        game_build: build.to_owned(),
        map: Some(map.map_slug),
        seed,
        round,
        sides,
        structure_levels,
    })
}

/// Projects one side's deployed state against its round-opening state.
pub(crate) fn project_side_with_opening(
    mode: &StandardMode,
    opening: &SideState,
    state: &SideState,
    team: Team,
    side: &str,
) -> Result<Side, String> {
    with_opening(mode, opening, state, team, side)
}

/// Preserves original round-opening pose on moved `Legacy` units across
/// intermediate deployment states (`act` chaining).
pub fn record_legacy_pose(before: &SideState, after: &mut SideState) {
    let earlier: std::collections::BTreeMap<_, _> = before
        .active_units()
        .map(|unit| (unit.index, unit))
        .collect();
    for unit in &mut after.units {
        if !unit.recovered
            && unit.source == UnitSource::Legacy
            && let Some(prev) = earlier.get(&unit.index)
        {
            let orig_pos = prev.record_position.or(prev.position);
            let orig_rot = prev
                .record_rotated
                .unwrap_or_else(|| prev.rotated.unwrap_or(false));
            unit.record_position = orig_pos.filter(|pos| Some(*pos) != unit.position);
            unit.record_rotated =
                Some(orig_rot).filter(|rot| *rot != unit.rotated.unwrap_or(false));
        }
    }
}

/// Assigns unit sources (`legacy` / `delivered` / `joined`) on a [`Side`] from
/// where the unit allocator stood as its round opened, given the full set of
/// officers (including pure-economic delivering specialists) held by that side,
/// and returns any delivered squad indices that were recovered during deployment.
#[must_use]
pub fn assign_sources(
    mode: &StandardMode,
    side: &mut Side,
    officers: &[i32],
    allocator: i32,
    round: i32,
) -> Vec<i32> {
    let economy = &mode.economy;
    let deliveries = officers
        .iter()
        .filter_map(|officer| economy.officer(*officer))
        .flat_map(|row| row.grants.iter())
        .filter(|grant| {
            grant.timing.fires_on_round(round)
                && matches!(grant.payload, CompiledGrantPayload::Unit { .. })
        })
        .count();
    let delivered_from = allocator - i32::try_from(deliveries).unwrap_or(i32::MAX);
    for unit in &mut side.units {
        unit.source = if unit.index >= allocator || (round == 1 && unit.index < delivered_from) {
            UnitSource::Joined
        } else if unit.index >= delivered_from {
            UnitSource::Delivered
        } else {
            UnitSource::Legacy
        };
    }
    (delivered_from..allocator)
        .filter(|index| side.units.iter().all(|unit| unit.index != *index))
        .collect()
}

fn with_opening(
    mode: &StandardMode,
    opening: &SideState,
    closed: &SideState,
    team: Team,
    side_name: &str,
) -> Result<Side, String> {
    let mut side = project_side(mode, closed, team, side_name)?;
    let earlier: std::collections::BTreeMap<_, _> = opening
        .units
        .iter()
        .map(|unit| (unit.index, unit))
        .collect();
    for unit in &closed.units {
        match earlier.get(&unit.index) {
            Some(before)
                if before.source == unit.source
                    && before.type_name == unit.type_name
                    && (!before.recovered || unit.recovered) => {}
            None if unit.index >= opening.next_index.unit && unit.source == UnitSource::Joined => {}
            _ => {
                return Err(format!(
                    "side {side_name} formation {} disagrees with its opening source",
                    unit.index
                ));
            }
        }
    }
    for index in earlier.keys() {
        if !closed.units.iter().any(|unit| unit.index == *index) {
            return Err(format!(
                "side {side_name} opening formation {index} has no closing unit or tombstone"
            ));
        }
    }
    for unit in &mut side.units {
        if unit.source == UnitSource::Legacy
            && let Some(before) = earlier.get(&unit.index)
        {
            let orig_pos = before.record_position.or(before.position);
            let orig_rot = before
                .record_rotated
                .unwrap_or_else(|| before.rotated.unwrap_or(false));
            unit.record_position = orig_pos.filter(|position| *position != unit.position);
            unit.record_rotated =
                Some(orig_rot).filter(|rotated| *rotated != unit.rotated.unwrap_or(false));
        }
    }
    Ok(side)
}

/// Projects every round of a match both ways and compiles each layout.
///
/// # Errors
///
/// Names the round and the projection that does not project, does not
/// deploy, or does not compile.
pub fn every_round(mode: &StandardMode, stated: &Stated) -> Result<usize, String> {
    let compiled = |opening: &State, state: &State, round: i32, which: &str| {
        project(mode, opening, state, round, stated.map_id, stated.seed)
            .and_then(|layout| compile_layout_with(&mode.rules, layout))
            .map_err(|error| format!("round {round}'s {which} position: {error}"))
    };
    let map = mode.resolve_1v1_map(Some(stated.map_id))?;
    let mut layouts = 0;
    for turn in &stated.turns {
        compiled(&turn.state, &turn.state, turn.round, "opening")?;
        let offers = turn.state.reinforce_offers.as_ref();
        let deployed = |state, actions, red| {
            transition::deployed_on_map(mode, &map, state, actions, red, offers)
                .map_err(|unsettled| format!("round {} does not deploy: {unsettled}", turn.round))
        };
        let state = State {
            random_state: turn.state.random_state,
            reinforce_pool: turn.state.reinforce_pool.clone(),
            reinforce_offers: turn.state.reinforce_offers.clone(),
            blue: deployed(&turn.state.blue, &turn.actions.blue, false)?,
            red: deployed(&turn.state.red, &turn.actions.red, true)?,
        };
        compiled(&turn.state, &state, turn.round, "deployed")?;
        layouts += 2;
    }
    Ok(layouts)
}

/// Projects one side of a position into a combat layout [`Side`], merging
/// combat-visible specialists, facility upgrades, and facility actions into
/// `modifiers` while filtering pure-economic entries out.
///
/// # Errors
///
/// Returns an error when the side violates board invariants or a released skill
/// has no layout type or aims at a target a layout cannot state.
pub fn project_side(
    mode: &StandardMode,
    state: &SideState,
    team: Team,
    side_name: &str,
) -> Result<Side, String> {
    check_side_board(mode, state, false).map_err(|error| format!("side {side_name}: {error}"))?;
    let mut variants: Vec<i32> = state
        .variants
        .iter()
        .copied()
        .filter(|&id| mode.rules.is_combat_variant(id))
        .collect();
    variants.sort_unstable();
    let mut techs: Vec<i32> = state
        .techs
        .iter()
        .copied()
        .filter(|&id| mode.rules.is_combat_tech(id))
        .collect();
    techs.sort_unstable();
    let modifiers = project_modifiers(
        &mode.rules,
        &state.perks,
        &state.blueprints,
        &state.energy_tower_skills,
    );

    Ok(Side {
        team,
        modifiers,
        variants,
        techs,
        units: state
            .active_units()
            .map(StateUnit::placement)
            .collect::<Result<_, _>>()?,
        constructions: state.constructions.clone(),
        contraptions: state.contraptions.clone(),
        tactics: project_battle_skills(&mode.rules, state, side_name)?,
    })
}

/// Projects combat-visible perks, facility upgrades, and facility actions
/// into sorted named `modifiers`, filtering out pure-economic entries.
#[must_use]
pub fn project_modifiers(
    rules: &CompiledRules,
    perks: &[i32],
    blueprints: &[i32],
    energy_tower_skills: &[i32],
) -> Vec<String> {
    let mut modifiers = Vec::new();
    for &id in perks {
        if let Some(slug) = rules.side_modifier_for_perk(id) {
            modifiers.push(slug.to_owned());
        }
    }
    for &id in blueprints {
        if let Some(slug) = rules.side_modifier_for_upgrade(id) {
            modifiers.push(slug.to_owned());
        }
    }
    for &id in energy_tower_skills {
        if let Some(slug) = rules.side_modifier_for_action(id) {
            modifiers.push(slug.to_owned());
        }
    }
    modifiers.sort();
    modifiers
}

/// The blueprints a layout carries: the Research Center's enhancement chains,
/// which a fight sees as the officer each hands out.
#[must_use]
pub fn chain_blueprints(rules: &CompiledRules, blueprints: &[i32]) -> Vec<i32> {
    let mut kept: Vec<i32> = blueprints
        .iter()
        .copied()
        .filter(|blueprint| rules.chain_officer(*blueprint).is_some())
        .collect();
    kept.sort_unstable();
    kept
}

/// The Energy Tower skills a layout carries: the two a fight can see.
#[must_use]
pub fn energy_tower_skills(rules: &CompiledRules, activated: &[i32]) -> Vec<i32> {
    let mut kept: Vec<i32> = activated
        .iter()
        .copied()
        .filter(|&skill| rules.is_fight_visible_energy_tower_skill(skill))
        .collect();
    kept.sort_unstable();
    kept
}

/// The tower levels a layout carries, in normal form.
#[must_use]
pub fn tower_strengthen_levels(levels: &[i32]) -> Vec<i32> {
    if levels.iter().all(|level| *level == 0) {
        Vec::new()
    } else {
        levels.to_vec()
    }
}

/// The panel's battle skills a layout carries: one standing entry per object
/// a slot's earlier releases left standing, in normal-form order, then the
/// slots this round released, in release order.
fn project_battle_skills(
    rules: &CompiledRules,
    state: &SideState,
    side_name: &str,
) -> Result<Vec<BattleSkillEntry>, String> {
    let mut standing = Vec::new();
    for slot in &state.battle_skills {
        if slot.standing.is_empty() {
            continue;
        }
        let type_name = rules
            .battle_skill_type_from_id(slot.id)
            .ok_or_else(|| {
                format!(
                    "side {side_name} standing commander skill {}, which has no layout type",
                    slot.id
                )
            })?
            .to_owned();
        for object in &slot.standing {
            object.require_skill_in(rules, slot.id)?;
            standing.push(StandingBattleSkill {
                type_name: type_name.clone(),
                standing: object.clone(),
            });
        }
    }
    standing.sort_by_cached_key(StandingBattleSkill::sort_key);
    let mut entries: Vec<BattleSkillEntry> = standing
        .into_iter()
        .map(BattleSkillEntry::Standing)
        .collect();
    entries.extend(
        project_releases(rules, state, side_name)?
            .into_iter()
            .map(BattleSkillEntry::Release),
    );
    Ok(entries)
}

/// Keeps the panel entries this round released, in release order.
fn project_releases(
    rules: &CompiledRules,
    state: &SideState,
    side_name: &str,
) -> Result<Vec<BattleSkillRelease>, String> {
    let mut released: Vec<_> = state
        .battle_skills
        .iter()
        .filter_map(|slot| Some((slot.battle_order()?, slot.id, slot.release.as_ref()?)))
        .collect();
    released.sort_by_key(|(order, _, _)| *order);
    released
        .into_iter()
        .map(|(_, id, release)| {
            let type_name = rules
                .battle_skill_type_from_id(id)
                .ok_or_else(|| {
                    format!(
                        "side {side_name} released commander skill {id}, which has no layout type"
                    )
                })?
                .to_owned();
            let SkillTarget::Area(positions) = &release.target else {
                return Err(format!(
                    "side {side_name} released commander skill {id} at one object, which a layout \
                     cannot state"
                ));
            };
            Ok(BattleSkillRelease {
                type_name,
                positions: positions.clone(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_document::layout::{Position, UnitPlacement};
    use mechcore_document::r#match::{Allowances, NextIndex, PoolDelta};
    use serde_json::json;

    fn side(mode: &StandardMode) -> Side {
        mode.scope(|| {
            serde_json::from_value(json!({
                "team": "blue",
                "units": [
                    {"name": "marksman", "index": 0, "position": {"x": 0, "y": -100}},
                    {"name": "marksman", "index": 4, "position": {"x": 40, "y": -100}},
                    {"name": "marksman", "index": 5, "position": {"x": 80, "y": -100}},
                    {"name": "marksman", "index": 6, "position": {"x": 120, "y": -100}}
                ]
            }))
            .unwrap()
        })
    }

    #[test]
    fn legacy_record_pose_comes_from_the_round_opening_by_index() {
        let mode = StandardMode::test_mechabellum();
        let units = side(mode).units;
        let as_state = |unit: &UnitPlacement| {
            mode.scope(|| {
                yaml_serde::from_value::<StateUnit>(yaml_serde::to_value(unit).unwrap()).unwrap()
            })
        };
        let opening = SideState {
            units: units[..3].iter().map(as_state).collect(),
            next_index: NextIndex {
                unit: 6,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut moved = side(mode);
        moved.units[0].rotated = Some(true);
        moved.units[1].position.x = 200;
        moved.units[1].rotated = Some(true);
        moved.units[3].position.x = 240;
        moved.units[3].rotated = Some(true);
        moved.units[3].source = UnitSource::Joined;
        let closed = SideState {
            units: moved.units.iter().map(as_state).collect(),
            ..Default::default()
        };
        let projected = with_opening(mode, &opening, &closed, Team::Blue, "blue").unwrap();
        assert_eq!(projected.units[1].record_position, Some(units[1].position));
        assert!(projected.units[0].record_position.is_none());
        assert_eq!(projected.units[0].record_rotated, Some(false));
        assert_eq!(projected.units[1].record_rotated, Some(false));
        assert!(projected.units[2].record_rotated.is_none());
        assert_eq!(projected.units[3].source, UnitSource::Joined);
        assert!(projected.units[3].record_position.is_none());
        assert!(projected.units[3].record_rotated.is_none());
    }

    #[test]
    fn deployment_warns_for_historical_cloak_after_flank_movement() {
        let mode = StandardMode::test_mechabellum();
        let mut opening = State {
            blue: SideState {
                supply: 100_000,
                unlocked_units: vec![25],
                shop: Allowances {
                    buys_remaining: 9,
                    ..Default::default()
                },
                ..Default::default()
            },
            red: SideState::default(),
            random_state: [0; 4],
            reinforce_pool: PoolDelta::default(),
            reinforce_offers: None,
        };
        let bought = Action::BuyUnit {
            unit: 25,
            position: Some(Position { x: -100, y: -160 }),
            rotated: false,
        };
        let moved = Action::MoveUnit {
            index: 0,
            position: Position { x: 310, y: 50 },
            rotated: false,
        };
        let cloak = Action::UpgradeTechnology {
            unit: 25,
            tech: 3925,
        };
        opening.blue = transition::deployed(
            mode,
            &opening.blue,
            std::slice::from_ref(&bought),
            false,
            None,
        )
        .unwrap();
        let check = |blue| {
            deployment(
                mode,
                &opening,
                &TurnActions { blue, red: vec![] },
                5,
                1012,
                1,
            )
            .unwrap()
        };
        let warned = check(vec![moved.clone(), cloak.clone()]);
        assert_eq!(warned.warnings.len(), 1);
        assert!(warned.warnings[0].contains("round 5 blue"));
        let canonical = check(vec![cloak.clone(), moved.clone()]);
        assert_eq!(canonical.warnings, [] as [String; 0]);
        assert_eq!(warned.layout, canonical.layout);
        let returned = Action::MoveUnit {
            index: 0,
            position: Position { x: -100, y: -160 },
            rotated: false,
        };
        assert_eq!(
            check(vec![moved, cloak, returned]).warnings,
            [] as [String; 0]
        );
    }

    #[test]
    fn aerial_mode_history_warning_survives_canonical_order_and_stays_scoped() {
        let mode = StandardMode::test_mechabellum();
        let mut opening = State {
            blue: SideState {
                supply: 100_000,
                unlocked_units: vec![30],
                perks: vec![20021],
                next_index: NextIndex {
                    unit: 1,
                    ..Default::default()
                },
                shop: Allowances {
                    buys_remaining: 9,
                    ..Default::default()
                },
                units: vec![mode.scope(|| {
                    serde_json::from_value(json!({"name": "void_eye", "index": 0,
                        "position": {"x": -100, "y": -160}}))
                    .unwrap()
                })],
                ..Default::default()
            },
            red: SideState::default(),
            random_state: [0; 4],
            reinforce_pool: PoolDelta::default(),
            reinforce_offers: None,
        };
        let bought = Action::BuyUnit {
            unit: 30,
            position: None,
            rotated: false,
        };
        let moved = Action::MoveUnit {
            index: 1,
            position: Position { x: 310, y: 50 },
            rotated: false,
        };
        let research = Action::UpgradeTechnology {
            unit: 30,
            tech: 4430,
        };
        let check = |opening: &State, blue| {
            deployment(
                mode,
                opening,
                &TurnActions { blue, red: vec![] },
                5,
                1012,
                1,
            )
            .unwrap()
        };
        let historical = check(
            &opening,
            vec![bought.clone(), moved.clone(), research.clone()],
        );
        let canonical = check(
            &opening,
            vec![research.clone(), bought.clone(), moved.clone()],
        );
        assert_eq!(historical.layout, canonical.layout);
        assert_eq!(canonical.warnings.len(), 1);
        assert!(canonical.warnings[0].contains("round 5 blue: Aerial Mode"));
        assert!(canonical.warnings[0].contains("[1]"));
        assert_eq!(
            check(&opening, vec![research.clone(), bought.clone()]).warnings,
            [] as [String; 0]
        );
        opening.blue.perks.clear();
        assert_eq!(
            check(
                &opening,
                vec![research.clone(), bought.clone(), moved.clone()]
            )
            .warnings,
            [] as [String; 0]
        );
        opening.blue.perks.push(20021);
        opening.blue.techs.push(4430);
        assert_eq!(
            check(&opening, vec![bought, moved]).warnings,
            [] as [String; 0]
        );
    }

    #[test]
    fn landed_wraith_extra_weapon_history_warning_stays_scoped() {
        let mode = StandardMode::test_mechabellum();
        let opening = State {
            blue: SideState {
                supply: 100_000,
                unlocked_units: vec![18],
                perks: vec![20021],
                techs: vec![4418, 110_181],
                units: vec![mode.scope(|| {
                    serde_json::from_value(json!({"name": "wraith", "index": 0,
                        "position": {"x": -100, "y": -160}}))
                    .unwrap()
                })],
                ..Default::default()
            },
            ..Default::default()
        };
        let check = |opening: &State, blue| {
            deployment(
                mode,
                opening,
                &TurnActions { blue, red: vec![] },
                9,
                1012,
                1,
            )
            .unwrap()
        };
        let warned = check(&opening, vec![]);
        assert_eq!(warned.warnings.len(), 1);
        assert!(warned.warnings[0].contains("round 9 blue: Wraith formations [0]"));
        for absent in [20021, 4418, 110_181] {
            let mut other = opening.clone();
            other.blue.perks.retain(|id| *id != absent);
            other.blue.techs.retain(|id| *id != absent);
            assert_eq!(check(&other, vec![]).warnings, [] as [String; 0]);
        }
        let mut just_researched = opening.clone();
        just_researched.blue.techs.retain(|id| *id != 4418);
        assert_eq!(
            check(
                &just_researched,
                vec![Action::UpgradeTechnology {
                    unit: 18,
                    tech: 4418
                }],
            )
            .warnings,
            [] as [String; 0]
        );
        let mut both_researched = opening.clone();
        both_researched.blue.techs.clear();
        let land_cruiser = Action::UpgradeTechnology {
            unit: 18,
            tech: 4418,
        };
        let artillery = Action::UpgradeTechnology {
            unit: 18,
            tech: 110_181,
        };
        assert_eq!(
            check(
                &both_researched,
                vec![land_cruiser.clone(), artillery.clone()]
            )
            .warnings
            .len(),
            1
        );
        assert_eq!(
            check(&both_researched, vec![artillery, land_cruiser]).warnings,
            [] as [String; 0]
        );
        let mut no_wraith = opening;
        no_wraith.blue.units.clear();
        assert_eq!(check(&no_wraith, vec![]).warnings, [] as [String; 0]);
    }

    #[test]
    fn the_advance_team_joins_round_one_and_is_legacy_later() {
        let mode = StandardMode::test_mechabellum();
        let mut side = side(mode);
        let recovered = assign_sources(mode, &mut side, &[], 5, 1);
        assert!(
            side.units
                .iter()
                .all(|unit| unit.source == UnitSource::Joined)
        );
        assert_eq!(recovered, [] as [i32; 0]);

        let _ = assign_sources(mode, &mut side, &[], 6, 2);
        assert_eq!(
            side.units
                .iter()
                .map(|unit| unit.source)
                .collect::<Vec<_>>(),
            [
                UnitSource::Legacy,
                UnitSource::Legacy,
                UnitSource::Legacy,
                UnitSource::Joined
            ]
        );
    }

    #[test]
    fn deliveries_and_recoveries_keep_their_allocator_boundary() {
        let mode = StandardMode::test_mechabellum();
        let mut side = side(mode);
        let officers = [20029]; // Marksman Specialist delivers in round 2.
        let recovered = assign_sources(mode, &mut side, &officers, 6, 2);
        assert_eq!(
            side.units
                .iter()
                .map(|unit| unit.source)
                .collect::<Vec<_>>(),
            [
                UnitSource::Legacy,
                UnitSource::Legacy,
                UnitSource::Delivered,
                UnitSource::Joined
            ]
        );
        assert_eq!(recovered, [] as [i32; 0]);
        side.units.retain(|unit| unit.index != 5);
        let recovered = assign_sources(mode, &mut side, &officers, 6, 2);
        assert_eq!(recovered, [5]);
    }

    #[test]
    fn standalone_state_accepts_public_header_loadout_and_shop() {
        let mode = StandardMode::test_mechabellum();
        let base_side = "random_state: [1, 2, 3, 4]\n  reactor_core: 4500\n  supply: 200\n  unlocked_units: [fang]\n  next_index: {unit: 1, contraption: 0}\n  units: []\n";
        let yaml = format!(
            "kind: state\nbuild: {}\nreinforce: false\nmax_round: 13\nmap_id: 1012\nseed: 42\nround: 3\nrandom_state: [5, 6, 7, 8]\nblue:\n  tech_loadout: full\n  shop: {{buys_remaining: 2, unlocks_remaining: 1, contraptions_remaining: 8}}\n  {base_side}red:\n  tech_loadout: {{}}\n  {base_side}",
            mode.rules.build_or_empty()
        );
        let foreign = yaml.replacen(mode.rules.build_or_empty(), "another-version", 1);
        let error = super::read_state(mode, foreign.as_bytes()).unwrap_err();
        assert!(
            error.contains("unsupported game build another-version"),
            "{error}"
        );
        let layout = super::read_state(mode, yaml.as_bytes()).unwrap();
        assert_eq!(layout.game_build, mode.rules.build_or_empty());
        assert_eq!(layout.map.as_deref(), Some("forest_eye"));
        assert_eq!(layout.seed, Some(42));
        assert_eq!(layout.round, 3);

        let first_card = mode.scope(|| {
            mechcore_document::names::card_name(
                reinforcement::initial_members(mode, 42).unwrap()[0],
            )
            .unwrap()
        });
        let expanded_state = yaml.replace("reinforce: false", "reinforce: true").replace(
            "round: 3\n",
            &format!("round: 3\nmode_state: {{reinforce: {{pool: [{first_card}]}}}}\n"),
        );
        assert_eq!(
            super::read_state(mode, expanded_state.as_bytes())
                .unwrap()
                .round,
            3
        );
        let seedless_expanded = expanded_state.replace("seed: 42\n", "");
        assert_eq!(
            super::read_state(mode, seedless_expanded.as_bytes())
                .unwrap()
                .round,
            3
        );

        for invalid in [
            yaml.replace("max_round: 13", "max_round: 0"),
            yaml.replace("tech_loadout: full", "tech_loadout: bad"),
            yaml.replace("buys_remaining: 2", "buys_remaining: -1"),
            yaml.replace(
                "round: 3\n",
                &format!("round: 3\nmode_state: {{reinforce: {{pool: [{first_card}]}}}}\n"),
            ),
            expanded_state.replace(
                &format!("[{first_card}]"),
                &format!("[{first_card}, {first_card}]"),
            ),
        ] {
            assert!(
                super::read_state(mode, invalid.as_bytes()).is_err(),
                "{invalid}"
            );
        }
    }
}
