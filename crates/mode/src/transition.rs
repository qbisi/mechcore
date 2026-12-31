//! Moves a side's position from one decision, and one round, to the next.
//!
//! [`step`] applies one decision to the position it was taken from and returns
//! the whole next position, board included. [`open_round`] is what a round's
//! opening does before any decision: it resets what lasts one round, pays the
//! income and makes the officers' deliveries. [`predict`] composes them: a
//! round's decisions stepped in order, the travelling set the fight empties,
//! and the next round opened on the result, which is the position the next
//! round opens with in everything the fight does not decide.
//!
//! `docs/spec/document/match.md` states what a transition reproduces, and
//! match coverage measures it against a match's recorded positions.

use super::StandardMode;
use super::economy::{CardKind, CompiledGrantPayload, CompiledGrantTiming, Economy, OpeningKind};
use super::landing;
use super::ledger::{self, Purse};
use super::mobility;
use super::opening::Stream;
use mechcore_document::compile::project_battle_skill_positions_in;
use mechcore_document::fight::{OutcomeSide, ShieldSource};
use mechcore_document::layout::{
    BattleSkillEntry, ContraptionPlacement, Experience, OilArea, Position, Region, Side, Standing,
    StaticPlacement, UnitSource,
};
use mechcore_document::r#match::{
    Action, Offers, PanelSkill, ReinforceChoice, Release, SideState, SkillTarget, StateUnit,
};
use mechcore_document::territory::Standard1v1Map;
use mechcore_modpack::CompiledRules;
use mechcore_modpack::experience::MAX_LEVEL;

/// What one decision's application could not settle.
///
/// A position that reaches one of these is not a position the transition got
/// wrong; it is one this build's tables cannot decide, or a decision the game
/// does not allow from it. Reporting the reason rather than a guess is what
/// keeps an unsupported sample out of the closed count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unsettled {
    /// The build's tables carry no price or catalogue row for the decision.
    Unpriced(&'static str),
    /// The decision names a formation, panel slot or construction the position
    /// does not hold.
    Missing(&'static str),
    /// Where the formations a card or an opening hands out arrive is decided by
    /// the board they arrive on, not by the decision that summoned them, and
    /// the caller did not say which side's board that is, or the board has no
    /// room. `landing` holds the board's placement rule.
    GrantedPosition,
    /// The game does not allow the decision from this position.
    ///
    /// The fault is the decision's, not the tables': a recording never holds
    /// one, and a decision written by anything else is refused rather than
    /// applied.
    Refused(&'static str),
}

impl std::fmt::Display for Unsettled {
    /// Says the reason to whoever took the decision, which is a player as
    /// often as it is a checker.
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unpriced(what) => write!(out, "this build's tables state no {what}"),
            Self::Missing(what) => write!(out, "this position holds no such {what}"),
            Self::GrantedPosition => write!(
                out,
                "the board says where what a decision hands out lands, and this \
                 caller named no board or the board has no room"
            ),
            Self::Refused(why) => write!(out, "{why}"),
        }
    }
}

#[cfg(all(test, feature = "mechabellum-tests"))]
pub(crate) const EXTRA_DEPLOYMENT_CARD: i32 = 10_004;

/// Applies one decision to the position it was taken from.
///
/// This is the deployment's own transition: it answers what the position looks
/// like after one decision, while the round is still running, board included.
/// What the next round opens with is [`predict`]'s.
///
/// The result is a position, not an edit: a decision that cannot be settled
/// leaves the caller the position it started from rather than half of the one
/// it was reaching for.
///
/// `offers` is the round's full deal, including the refund, if it deals one.
///
/// # Errors
///
/// Returns the reason the decision could not be settled. Every arm of
/// [`Unsettled`] is a boundary of this build's tables rather than a failure of
/// the caller's position.
pub fn step(
    mode: &StandardMode,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
) -> Result<SideState, Unsettled> {
    step_placing(mode, state, action, offers, &mut |_, _| None)
}

pub(crate) fn reinforcement_after(
    choice: Option<i32>,
    action: &Action,
    offers: Option<&Offers>,
) -> Result<Option<i32>, Unsettled> {
    match action {
        Action::ChooseReinforceItem { index, id } => {
            let offers = offers.ok_or(Unsettled::Refused(
                "this round deals no reinforcement offer",
            ))?;
            if choice != Some(Offers::UNANSWERED) {
                return Err(Unsettled::Refused(
                    "a round takes one answer to its reinforcement offer",
                ));
            }
            if offers.choice(*index) != Some(*id) {
                return Err(Unsettled::Refused(
                    "reinforcement choice is not what this round offers at that index",
                ));
            }
            Ok(Some(*index))
        }
        Action::Concede => Ok(choice),
        _ if choice == Some(Offers::UNANSWERED) => Err(Unsettled::Refused(
            "the reinforcement answer must be the side's first decision",
        )),
        _ => Ok(choice),
    }
}

/// Checks that a side has answered any offer before it finishes deploying.
///
/// # Errors
/// Refuses an unanswered offer unless the deployment ended in a concession.
pub fn check_reinforcement_finished(choice: Option<i32>, conceded: bool) -> Result<(), Unsettled> {
    if choice == Some(Offers::UNANSWERED) && !conceded {
        return Err(Unsettled::Refused(
            "this round deals a reinforcement offer, and a side answers it before it commits",
        ));
    }
    Ok(())
}

/// The current research price, including officers and previous research.
#[must_use]
pub fn technology_price(economy: &Economy, state: &SideState, tech: i32) -> Option<i32> {
    let unit = economy.technology_owner(tech)?;
    let count = i32::try_from(
        state
            .techs
            .iter()
            .filter(|id| economy.technology_owner(**id) == Some(unit))
            .count(),
    )
    .ok()?;
    Purse::new(economy, &state.perks, &state.variants).technology(tech, unit, count)
}

/// [`step`], told where the formations a decision hands out arrive.
///
/// A card and an opening summon formations that no decision gives a position
/// to, and the board places each one clear of what already stands, so the same
/// card lands differently in two matches. `landing::placement` is the
/// board's rule, and it needs to know the side. `placement` is asked, for each
/// formation handed out and in order, with the position just before it arrives
/// and its unit type; answering `None` is what makes [`step`] report
/// [`Unsettled::GrantedPosition`] rather than invent one.
///
/// # Errors
///
/// The same as [`step`].
#[allow(clippy::too_many_lines)] // Thirteen decisions, each one short.
pub fn step_placing(
    mode: &StandardMode,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<SideState, Unsettled> {
    let next = step_placing_inner(mode, None, state, action, offers, placement, &mut |_| {})?;
    afford(&next)?;
    Ok(next)
}

/// [`step_placing`] resolved against an explicit bound 1v1 `map` and seat
/// (`red`), so per-tower strengthen curves and prices use the active map's
/// tower structure types.
///
/// # Errors
///
/// The same as [`step`].
pub fn step_placing_on_map(
    mode: &StandardMode,
    map: &Standard1v1Map,
    red: bool,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<SideState, Unsettled> {
    let next = step_placing_inner(
        mode,
        Some((map, red)),
        state,
        action,
        offers,
        placement,
        &mut |_| {},
    )?;
    afford(&next)?;
    Ok(next)
}

/// Native replay actions refer to equipment in grant order, before sorting stock.
#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn step_with_grants(
    mode: &StandardMode,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    granted: &mut dyn FnMut(&[i32]),
) -> Result<SideState, Unsettled> {
    let next = step_placing_inner(mode, None, state, action, offers, placement, granted)?;
    afford(&next)?;
    Ok(next)
}

/// Like [`step_placing_on_map`], except a negative post-step `supply` is clamped
/// to `0` and returned as the minimum supply deficit for that step while all
/// other legality and allowance checks remain strict.
pub(crate) fn step_placing_with_supply_top_up_on_map(
    mode: &StandardMode,
    map: &Standard1v1Map,
    red: bool,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(SideState, i32), Unsettled> {
    let mut next = step_placing_inner(
        mode,
        Some((map, red)),
        state,
        action,
        offers,
        placement,
        &mut |_| {},
    )?;
    afford_allowances(&next)?;
    let deficit = if next.supply < 0 {
        let shortfall = -next.supply;
        next.supply = 0;
        shortfall
    } else {
        0
    };
    Ok((next, deficit))
}

fn region_for(
    mode: &StandardMode,
    tower_context: Option<(&Standard1v1Map, bool)>,
    position: Position,
) -> Region {
    if let Some((map, red)) = tower_context {
        map.region_of(red, position)
    } else {
        mode.maps
            .default_1v1
            .as_ref()
            .map_or(Region::Main, |m| m.region_of(false, position))
    }
}

#[allow(clippy::too_many_lines)] // Thirteen decisions, each one short.
fn step_placing_inner(
    mode: &StandardMode,
    tower_context: Option<(&Standard1v1Map, bool)>,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    granted: &mut dyn FnMut(&[i32]),
) -> Result<SideState, Unsettled> {
    let economy = &mode.economy;
    let rules = &mode.rules;
    let mut next = state.clone();
    next.reinforce_choice = reinforcement_after(state.reinforce_choice, action, offers)?;
    let purse = Purse::for_side(economy, state);
    match action {
        // Declining is one of this decision's two answers, and the one that
        // pays: the item it takes is a supply grant of its own, whose size
        // the round decides.
        Action::ChooseReinforceItem {
            id: ReinforceChoice::Refund(amount),
            ..
        } => {
            next.supply += amount;
        }
        Action::ChooseReinforceItem {
            id: ReinforceChoice::Card(card),
            ..
        } => {
            let price = economy.card(*card).ok_or(Unsettled::Unpriced("card"))?;
            next.supply -= price;
            // An officer card joins the list whether or not this build gives
            // it an effect: the list is what the side holds, and only the
            // supply it hands over comes from the effects table.
            match economy.card_kind(*card) {
                Some(CardKind::Perk) => {
                    if let Some(officer) = economy.officer(*card) {
                        apply_acquire_grants(mode, &mut next, officer, placement, granted)?;
                        if officer.shop_buy_count != 0 {
                            next.shop.buys_remaining =
                                (next.shop.buys_remaining + officer.shop_buy_count).max(0);
                        }
                    }
                    next.perks.push(*card);
                    next.perks.sort_unstable();
                }
                Some(CardKind::Variant) => {
                    if next.variants.contains(card) {
                        return Err(Unsettled::Refused("side already holds this unit variant"));
                    }
                    if let Some(officer) = economy.officer(*card)
                        && officer.shop_buy_count != 0
                    {
                        next.shop.buys_remaining =
                            (next.shop.buys_remaining + officer.shop_buy_count).max(0);
                    }
                    next.variants.push(*card);
                    next.variants.sort_unstable();
                }
                Some(CardKind::CommanderSkill) => panel_add(economy, &mut next, *card)?,
                Some(CardKind::Equipment) => {
                    granted(std::slice::from_ref(card));
                    next.equipments.push(*card);
                    next.equipments.sort_unstable();
                }
                _ => {}
            }
            if let Some(reinforcement) = economy.unit_reinforcement(*card) {
                // A card that hands out squads puts their unit in the shop.
                unlock(&mut next, reinforcement.unit);
                hand_out(
                    mode,
                    &mut next,
                    reinforcement.unit,
                    reinforcement.squads,
                    reinforcement.level,
                    placement,
                )?;
            }
        }
        Action::ChooseAdvanceTeam { id, specialist, .. } => {
            next.supply -= economy.card(*id).ok_or(Unsettled::Unpriced("opening"))?;
            let team = economy
                .advance_team(*id)
                .ok_or(Unsettled::Unpriced("opening"))?;
            let officer = economy
                .advance_team(*specialist)
                .ok_or(Unsettled::Unpriced("opening"))?;
            // The deal draws the team half from teams of units and the other
            // half from specialist officers, so nothing else is an opening.
            if team.kind != OpeningKind::Units || officer.kind != OpeningKind::Officer {
                return Err(Unsettled::Refused(
                    "an opening pairs a team of units with a specialist officer",
                ));
            }
            // The opening is one choice with two halves and each half prices
            // the reactor core, so a team and its specialist both move it.
            next.reactor_core += team.reactor_core + officer.reactor_core;
            // The team delivers nothing now. Its squads and the shop rows they
            // unlock arrive when the first deployment round opens, which is
            // not a decision and so not a step.
            next.perks.push(*specialist);
            next.perks.sort_unstable();
        }
        Action::BuyUnit {
            unit,
            position,
            rotated,
        } => {
            // The shop sells what it has unlocked, and a side unlocks a type
            // before it buys one.
            if !state.unlocked_units.contains(unit) {
                return Err(Unsettled::Refused(
                    "buying a unit the shop has not unlocked",
                ));
            }
            let price = purse.buy(*unit).ok_or(Unsettled::Unpriced("unit"))?;
            let level = purse.shop_level(*unit);
            next.supply -= purse
                .buy_at_level(*unit, level)
                .ok_or(Unsettled::Unpriced("unit"))?;
            next.shop.buys_remaining -= 1;
            if let Some(position) = position {
                place(rules, &mut next, *unit, level, Some(price), &mut |_, _| {
                    Some(*position)
                })?;
            } else {
                if *rotated {
                    return Err(Unsettled::Refused("a default purchase cannot be rotated"));
                }
                place(rules, &mut next, *unit, level, Some(price), placement)?;
            }
            // The position is where the formation's moves this round end, and
            // one that ends on a flank arrived there from the main half.
            let created = next.next_index.unit - 1;
            let formation = formation_mut(&mut next, created)?;
            formation.rotated = Some(*rotated).filter(|rotated| *rotated);
            formation.travelling = formation
                .position
                .filter(|position| region_for(mode, tower_context, *position).is_flank())
                .map(|_| true);
        }
        Action::UpgradeUnit { index } => {
            let formation = formation_mut(&mut next, *index)?;
            let level = formation.level.unwrap_or(1);
            let max_level = rules
                .unit_max_level(&formation.type_name)
                .unwrap_or(MAX_LEVEL);
            if level >= max_level {
                return Err(Unsettled::Refused("upgrading a unit at the last level"));
            }
            if !formation.exp.is_some_and(Experience::is_full) {
                return Err(Unsettled::Refused(
                    "upgrading a unit whose experience bar is not full",
                ));
            }
            let unit = rules
                .unit_id_from_type(&formation.type_name)
                .ok_or(Unsettled::Unpriced("unit"))?;
            formation.level = Some(level + 1);
            formation.exp = Experience::at_level_in(rules, 0, &formation.type_name, level + 1);
            // A discount can exceed the price, and an upgrade is never paid
            // backwards.
            let worn: i32 = formation
                .equipments
                .iter()
                .map(|&id| economy.equipment_upgrade_supply(id))
                .sum();
            next.supply -= purse
                .upgrade_wearing(unit, worn)
                .ok_or(Unsettled::Unpriced("upgrade"))?;
        }
        Action::UnlockUnit { unit } => {
            // The shop unlocks out of what it holds locked, and a type it has
            // unlocked is no longer there to unlock.
            if state.unlocked_units.contains(unit) {
                return Err(Unsettled::Refused(
                    "unlocking a unit the shop has already unlocked",
                ));
            }
            next.supply -= purse.unlock(*unit).ok_or(Unsettled::Unpriced("unlock"))?;
            next.shop.unlocks_remaining -= 1;
            unlock(&mut next, *unit);
        }
        Action::UpgradeTechnology { tech, .. } => {
            let unit = economy
                .technology_owner(*tech)
                .ok_or(Unsettled::Unpriced("technology"))?;
            // Each technology already on the unit makes the next one dearer.
            let researched = i32::try_from(
                state
                    .techs
                    .iter()
                    .filter(|held| economy.technology_owner(**held) == Some(unit))
                    .count(),
            )
            .unwrap_or(0);
            if usize::try_from(researched).unwrap_or(usize::MAX) >= mode.research_limit(unit) {
                return Err(Unsettled::Refused(
                    "unit has reached its technology research limit",
                ));
            }
            next.supply -= purse
                .technology(*tech, unit, researched)
                .ok_or(Unsettled::Unpriced("technology"))?;
            next.techs.push(*tech);
            next.techs.sort_unstable();
        }
        Action::ActiveBlueprint { id } => {
            // Reject duplicate activation of an already active blueprint.
            if state.blueprints.contains(id) {
                return Err(Unsettled::Refused("activating a blueprint already active"));
            }
            // The Research Center offers a chain's first level, and offers its
            // second in its place once the first is active.
            if economy
                .blueprint_predecessor(*id)
                .is_some_and(|first| !state.blueprints.contains(&first))
            {
                return Err(Unsettled::Refused(
                    "activating a chain's second level before its first",
                ));
            }
            if economy.blueprint_has_held_successor(*id, &state.blueprints) {
                return Err(Unsettled::Refused(
                    "activating a chain's first level after its second replaced it",
                ));
            }
            next.supply -= economy
                .blueprint(*id)
                .ok_or(Unsettled::Unpriced("blueprint"))?;
            // A chain's second level replaces its first rather than joining it.
            next.blueprints
                .retain(|held| economy.blueprint_successor(*held) != Some(*id));
            next.blueprints.push(*id);
            next.blueprints.sort_unstable();
            for &skill in economy.blueprint_skills(*id) {
                panel_add(economy, &mut next, skill)?;
            }
        }
        Action::ActiveEnergyTowerSkill { skill } => {
            // Reject duplicate activation of an energy tower skill already
            // active this round.
            if state.energy_tower_skills.contains(skill) {
                return Err(Unsettled::Refused(
                    "activating an energy tower skill already active this round",
                ));
            }
            let row = economy
                .energy_tower_skill(*skill)
                .ok_or(Unsettled::Unpriced("energy tower skill"))?;
            next.supply -= row.supply - row.granted;
            if row.shop_buy_count != 0 {
                next.shop.buys_remaining = next
                    .shop
                    .buys_remaining
                    .checked_add(row.shop_buy_count)
                    .ok_or(Unsettled::Refused("shop buy count overflow"))?;
            }
            next.energy_tower_skills.push(*skill);
            next.energy_tower_skills.sort_unstable();
        }
        Action::StrengthenTower { tower } => {
            let tower_idx = usize::try_from(*tower).map_err(|_| Unsettled::Missing("tower"))?;
            let level = next
                .tower_strengthen_levels
                .get_mut(tower_idx)
                .ok_or(Unsettled::Missing("tower"))?;
            *level += 1;
            let price = resolve_tower_strengthen_price(mode, tower_context, tower_idx, *level)?;
            next.supply -= price;
        }
        // Fitting is free; the card was paid for when it was taken. A formation
        // wears as many as its side's officers give it slots, one without any.
        Action::UseEquipment { equipment, index } => {
            let position = next
                .equipments
                .iter()
                .position(|id| *id == *equipment)
                .ok_or(Unsettled::Missing("equipment"))?;
            let slots = economy.equipment_slots(&next.perks, &next.variants);
            let formation = formation_mut(&mut next, *index)?;
            if formation.equipments.len() >= slots {
                return Err(Unsettled::Refused(
                    "equipment on a formation with no free slot",
                ));
            }
            formation.equipments.push(*equipment);
            next.equipments.remove(position);
        }
        Action::MoveUnit {
            index,
            position,
            rotated,
        } => {
            let held = state
                .active_units()
                .find(|entry| entry.index == *index)
                .ok_or(Unsettled::Missing("unit"))?;
            if !mobility::is_unit_movable(rules, held, state) {
                return Err(Unsettled::Refused("moving a unit fixed in place"));
            }
            let formation = formation_mut(&mut next, *index)?;
            let left = region_for(
                mode,
                tower_context,
                formation
                    .position
                    .ok_or(Unsettled::Missing("formation position"))?,
            );
            let arrived = region_for(mode, tower_context, *position);
            formation.position = Some(*position);
            formation.rotated = Some(*rotated).filter(|rotated| *rotated);
            if left != arrived {
                formation.travelling = arrived.is_flank().then_some(true);
            }
        }
        Action::ReleaseCommanderSkill { index, id, target } => {
            release(mode, &mut next, *index, *id, target)?;
        }
        // Giving up ends the match without moving the position.
        Action::Concede => {}
        // A contraption is bought from the shop as it is placed.
        Action::ReleaseContraption {
            contraption,
            position,
        } => {
            next.supply -= economy
                .contraption(*contraption)
                .ok_or(Unsettled::Unpriced("contraption"))?;
            next.shop.contraptions_remaining -= 1;
            let type_name = rules
                .contraption_type_from_id(*contraption)
                .ok_or(Unsettled::Unpriced("contraption"))?
                .to_owned();
            next.contraptions.push(ContraptionPlacement {
                type_name,
                index: next.next_index.contraption,
                position: *position,
            });
            next.next_index.contraption += 1;
        }
    }
    Ok(next)
}

fn resolve_tower_strengthen_price(
    mode: &StandardMode,
    tower_context: Option<(&Standard1v1Map, bool)>,
    tower_idx: usize,
    level: i32,
) -> Result<i32, Unsettled> {
    let economy = &mode.economy;
    if let Some((map, red)) = tower_context {
        let structure = map
            .doc_structures(red)
            .get(tower_idx)
            .ok_or(Unsettled::Missing("tower"))?;
        return economy
            .tower_strengthen_for(&structure.structure_type, level)
            .ok_or(Unsettled::Unpriced("tower level"));
    }
    if let Some(ref map) = mode.maps.default_1v1 {
        let structure = map
            .doc_structures(false)
            .get(tower_idx)
            .ok_or(Unsettled::Missing("tower"))?;
        return economy
            .tower_strengthen_for(&structure.structure_type, level)
            .ok_or(Unsettled::Unpriced("tower level"));
    }
    economy
        .tower_strengthen(level)
        .ok_or(Unsettled::Unpriced("tower level"))
}

/// Refuses a decision the position could not pay for.
///
/// A side spends supply it holds and buys within the allowance the round
/// gives it, so a decision that leaves either below zero is rejected.
/// Additional action-specific preconditions are checked by the action handlers
/// and placement validators.
fn afford(next: &SideState) -> Result<(), Unsettled> {
    if next.supply < 0 {
        return Err(Unsettled::Refused(
            "spending more supply than the side holds",
        ));
    }
    afford_allowances(next)
}

fn afford_allowances(next: &SideState) -> Result<(), Unsettled> {
    if next.shop.buys_remaining < 0 {
        return Err(Unsettled::Refused("buying past the round's allowance"));
    }
    if next.shop.unlocks_remaining < 0 {
        return Err(Unsettled::Refused("unlocking past the round's allowance"));
    }
    if next.shop.contraptions_remaining < 0 {
        return Err(Unsettled::Refused(
            "releasing contraptions past the round's allowance",
        ));
    }
    Ok(())
}

/// Records a release on the panel, and applies what it does to the board.
///
/// Most releases write nothing but the slot: what they do belongs to the fight.
/// Field Recovery, Redeploy and Intensive Training affect deployment itself.
fn release(
    mode: &StandardMode,
    next: &mut SideState,
    slot: i32,
    named: i32,
    target: &SkillTarget,
) -> Result<(), Unsettled> {
    let economy = &mode.economy;
    let rules = &mode.rules;
    let held = next
        .battle_skills
        .iter()
        .find(|skill| skill.index == slot)
        .ok_or(Unsettled::Missing("panel slot"))?;
    let id = held.id;
    // The slot is what the game releases; a decision naming another skill
    // there describes a panel this position does not hold.
    if id != named {
        return Err(Unsettled::Missing("panel skill"));
    }
    // A release aimed at an object is refused while its slot is active or
    // cooling; one aimed at an area is checked for where it falls alone.
    if !matches!(target, SkillTarget::Area(_)) {
        if held.release.is_some() {
            return Err(Unsettled::Refused(
                "releasing a skill already released this round",
            ));
        }
        if held.cooldown > 0 {
            return Err(Unsettled::Refused("releasing a skill still cooling"));
        }
    }
    let replaced_order = held.battle_order();
    let is_redeploy = rules.is_redeploy_skill(id);
    let is_training = rules.is_training_skill(id);
    let is_recovery = rules.is_recovery_skill(id);
    if is_redeploy {
        let SkillTarget::Unit(index) = target else {
            return Err(Unsettled::Missing("redeploy target"));
        };
        formation_mut(next, *index)?;
    } else if is_training {
        let SkillTarget::Unit(index) = target else {
            return Err(Unsettled::Missing("training target"));
        };
        let formation = formation_mut(next, *index)?;
        let level = formation.level.unwrap_or(1);
        let max_level = rules
            .unit_max_level(&formation.type_name)
            .unwrap_or(MAX_LEVEL);
        // Training takes neither a formation at the last level nor one whose
        // bar is already full.
        if level >= max_level {
            return Err(Unsettled::Refused("training a unit at the last level"));
        }
        // A unit the experience table does not name has no bar to fill.
        let maximum = rules
            .experience_full(&formation.type_name, level)
            .ok_or(Unsettled::Unpriced("experience"))?;
        if formation.exp.is_some_and(Experience::is_full) {
            return Err(Unsettled::Refused("training a unit at full strength"));
        }
        formation.exp = Some(Experience {
            current: maximum,
            maximum,
        });
    } else if is_recovery {
        match target {
            SkillTarget::Unit(index) => recover_formation(mode, next, *index)?,
            SkillTarget::Construction(index) => {
                let position = next
                    .constructions
                    .iter()
                    .position(|placement| placement.index == *index)
                    .ok_or(Unsettled::Missing("construction"))?;
                let placement = next.constructions.remove(position);
                next.supply += economy
                    .construction_recovery(&placement.type_name)
                    .ok_or(Unsettled::Unpriced("construction"))?;
            }
            SkillTarget::Area(_) => return Err(Unsettled::Missing("recovery target")),
        }
    }
    let order = next_battle_release_order(rules, next, id, replaced_order);
    let normalized_target = normalize_release_target(rules, id, target);
    let held = next
        .battle_skills
        .iter_mut()
        .find(|skill| skill.index == slot)
        .ok_or(Unsettled::Missing("panel slot"))?;
    held.release = Some(Release {
        order,
        target: normalized_target,
    });
    Ok(())
}

/// Computes the next battle-skill release sequence index for `id`.
///
/// An area release may replace an earlier one in the same slot; when it does,
/// later releases shift down by one and the replacement moves to the end.
fn next_battle_release_order(
    rules: &CompiledRules,
    next: &mut SideState,
    id: i32,
    replaced_order: Option<i32>,
) -> Option<i32> {
    if rules.is_recovery_skill(id) || rules.is_redeploy_skill(id) || rules.is_training_skill(id) {
        return None;
    }
    if let Some(replaced) = replaced_order {
        for release in next
            .battle_skills
            .iter_mut()
            .filter_map(|held| held.release.as_mut())
        {
            if let Some(order) = &mut release.order
                && *order > replaced
            {
                *order -= 1;
            }
        }
    }
    let active = next
        .battle_skills
        .iter()
        .filter_map(PanelSkill::battle_order)
        .count();
    Some(i32::try_from(active - usize::from(replaced_order.is_some())).unwrap_or(0))
}

fn normalize_release_target(rules: &CompiledRules, id: i32, target: &SkillTarget) -> SkillTarget {
    match target {
        SkillTarget::Area(positions) => {
            SkillTarget::Area(project_battle_skill_positions_in(rules, id, positions))
        }
        other => other.clone(),
    }
}

/// Takes one of the side's own formations away and pays back what it cost.
///
/// What it cost is the price paid for it, at the prices its officers made at
/// the time, plus one upgrade for every level above the first. What it wore
/// goes back into the stock, in time to be fitted again in the same round.
fn recover_formation(
    mode: &StandardMode,
    next: &mut SideState,
    index: i32,
) -> Result<(), Unsettled> {
    let economy = &mode.economy;
    let purse = Purse::new(economy, &next.perks, &next.variants);
    let entry = next
        .units
        .iter_mut()
        .find(|unit| unit.index == index && !unit.recovered)
        .ok_or(Unsettled::Missing("unit"))?;
    let unit = mode
        .rules
        .unit_id_from_type(&entry.type_name)
        .ok_or(Unsettled::Unpriced("unit"))?;
    let upgrade_refund = if economy.unit(unit).is_some() {
        let upgrade = purse.upgrade(unit).ok_or(Unsettled::Unpriced("upgrade"))?;
        (entry.level.unwrap_or(1) - 1) * upgrade
    } else {
        0
    };
    next.supply += entry.value.unwrap_or(0) + upgrade_refund;
    let returned = std::mem::take(&mut entry.equipments);
    entry.mark_recovered();
    next.equipments.extend(returned);
    next.equipments.sort_unstable();
    Ok(())
}

/// Files the formations a card or an opening hands out.
///
/// Each takes the next index, which is what everything bought afterwards is
/// counted from, so they are filed even though where they land is not settled.
fn hand_out(
    mode: &StandardMode,
    next: &mut SideState,
    unit: i32,
    squads: i32,
    level: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(), Unsettled> {
    // Recovering one pays back the unit's own base price (0 for a reward-only
    // unpriced unit, matching replay snapshot serialization): the side never
    // bought it, so no officer discount ever applied to it.
    let price = mode.economy.unit(unit).map_or(0, |row| row.supply);
    for _ in 0..squads {
        place(&mode.rules, next, unit, level, Some(price), placement)?;
    }
    Ok(())
}

/// Puts one formation on the board under the next index.
fn place(
    rules: &CompiledRules,
    next: &mut SideState,
    unit: i32,
    level: i32,
    value: Option<i32>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(), Unsettled> {
    let (type_name, _) = rules
        .unit_type_from_id(unit)
        .ok_or(Unsettled::Unpriced("unit"))?;
    let type_name = type_name.to_owned();
    let deployable = rules
        .rules
        .units
        .get(&type_name)
        .is_some_and(|spec| spec.deployable);
    let max_level = rules.unit_max_level(&type_name).unwrap_or(MAX_LEVEL);
    if !deployable {
        return Err(Unsettled::Refused("placing a non-deployable unit"));
    }
    if !(1..=max_level).contains(&level) {
        return Err(Unsettled::Refused(
            "placing a unit outside its allowed levels",
        ));
    }
    let Some(position) = placement(next, &type_name) else {
        return Err(Unsettled::GrantedPosition);
    };
    let index = next.next_index.unit;
    next.next_index.unit += 1;
    let exp = Experience::at_level_in(rules, 0, &type_name, level);
    next.units.push(StateUnit {
        record_position: None,
        record_rotated: None,
        type_name,
        index,
        position: Some(position),
        level: Some(level).filter(|level| *level != 1),
        exp,
        rotated: None,
        equipments: Vec::new(),
        travelling: None,
        source: UnitSource::Joined,
        recovered: false,
        value,
    });
    next.units.sort_by_key(|entry| entry.index);
    Ok(())
}

/// Adds a skill to the panel, under the first slot index nothing holds,
/// starting at its skill's initial cooldown.
fn panel_add(economy: &Economy, next: &mut SideState, id: i32) -> Result<(), Unsettled> {
    let cooldown = economy
        .cooldown(id)
        .ok_or(Unsettled::Unpriced("cooldown"))?
        .initial;
    // A panel is short and its slots are dense, so the first index nothing
    // holds is at most one past the end.
    let index = (0..=i32::try_from(next.battle_skills.len()).unwrap_or(i32::MAX))
        .find(|candidate| {
            !next
                .battle_skills
                .iter()
                .any(|skill| skill.index == *candidate)
        })
        .unwrap_or(0);
    next.battle_skills.push(PanelSkill {
        index,
        id,
        cooldown,
        standing: Vec::new(),
        release: None,
    });
    next.battle_skills.sort_by_key(|skill| skill.index);
    Ok(())
}

fn unlock(next: &mut SideState, unit: i32) {
    if !next.unlocked_units.contains(&unit) {
        next.unlocked_units.push(unit);
        next.unlocked_units.sort_unstable();
    }
}

fn formation_mut(next: &mut SideState, index: i32) -> Result<&mut StateUnit, Unsettled> {
    next.units
        .iter_mut()
        .find(|entry| entry.index == index && !entry.recovered)
        .ok_or(Unsettled::Missing("unit"))
}

/// The position an opening is taken from.
///
/// A match states the opening under `sides` rather than as a round, so the
/// position it moves is not a document field. It is the same for every side of
/// every match: nothing bought, nothing researched, and two towers at level
/// zero. [`before_opening`] adds what the header deals to it.
pub(crate) fn opening_position() -> SideState {
    SideState {
        tower_strengthen_levels: vec![0, 0],
        ..SideState::default()
    }
}

/// Base unit purchases allowed per round before officer or tower modifiers.
pub(crate) const BUY_COUNT_PER_ROUND: i32 = 2;
/// Base unit unlocks allowed per round.
pub(crate) const UNLOCK_COUNT_PER_ROUND: i32 = 1;
/// Base contraption/construction releases allowed per round, reset as each
/// round opens.
pub(crate) const CONTRAPTION_RELEASES_PER_ROUND: i32 = 8;

/// The position a round's decisions reach, which is what the fight starts
/// from.
///
/// It is the first half of [`predict`]: every decision applied in the order
/// the side took them, and nothing of the round after. A fight is run over
/// this, and `convert --to layout` writes the layout of it.
///
/// # Errors
///
/// The same as [`step_placing`].
/// Like [`deployed`], resolved against an explicit bound 1v1 `map` and seat
/// (`red`) so per-tower strengthen curves and board placement use the active
/// map's geometry and structures.
///
/// # Errors
///
/// The same as [`step_placing_on_map`].
pub fn deployed_on_map(
    mode: &StandardMode,
    map: &Standard1v1Map,
    state: &SideState,
    actions: &[Action],
    red: bool,
    offers: Option<&Offers>,
) -> Result<SideState, Unsettled> {
    let mut placement = landing::placement_on_map(&mode.rules, map.clone(), red);
    let mut position = state.clone();
    for action in actions {
        check_place_on_map(&mode.rules, map, red, &position, action)?;
        position = step_placing_on_map(mode, map, red, &position, action, offers, &mut placement)?;
    }
    Ok(position)
}

/// The position a round's decisions reach on the default 1v1 map.
///
/// # Errors
///
/// The same as [`deployed_on_map`].
pub fn deployed(
    mode: &StandardMode,
    state: &SideState,
    actions: &[Action],
    red: bool,
    offers: Option<&Offers>,
) -> Result<SideState, Unsettled> {
    if let Some(ref map) = mode.maps.default_1v1 {
        return deployed_on_map(mode, map, state, actions, red, offers);
    }
    let mut placement = |_: &SideState, _: &str| None;
    let mut position = state.clone();
    for action in actions {
        check_place(mode, &position, action)?;
        position = step_placing(mode, &position, action, offers, &mut placement)?;
    }
    Ok(position)
}

/// Checks native prerequisites when accepting a new operation. Historical
/// actions can still be evaluated by `step_placing` before normalization.
///
/// # Errors
/// Refuses research without its formation type and repeated research.
pub fn check_operation(
    rules: &CompiledRules,
    state: &SideState,
    action: &Action,
) -> Result<(), Unsettled> {
    if let Action::UpgradeTechnology { unit, tech } = action {
        let (name, _) = rules
            .unit_type_from_id(*unit)
            .ok_or(Unsettled::Unpriced("unit"))?;
        if !state.active_units().any(|entry| entry.type_name == name) {
            return Err(Unsettled::Refused(
                "researching without a formation of this type",
            ));
        }
        if state.techs.contains(tech) {
            return Err(Unsettled::Refused(
                "researching a technology already active",
            ));
        }
    }
    Ok(())
}

/// Refuses a decision that puts something where the board already has
/// something on `map` for the given seat (`red`).
///
/// # Errors
///
/// [`Unsettled::Refused`] for a taken place, and [`Unsettled::Missing`] or
/// [`Unsettled::Unpriced`] for a formation or type the position cannot name.
pub fn check_place_on_map(
    rules: &CompiledRules,
    map: &Standard1v1Map,
    red: bool,
    state: &SideState,
    action: &Action,
) -> Result<(), Unsettled> {
    let free = match action {
        Action::BuyUnit {
            unit,
            position: Some(position),
            rotated,
            ..
        } => {
            let (type_name, _) = rules
                .unit_type_from_id(*unit)
                .ok_or(Unsettled::Unpriced("unit"))?;
            landing::unit_fits_on_map(
                rules,
                map,
                red,
                state,
                state.next_index.unit,
                type_name,
                *position,
                *rotated,
            )
        }
        Action::MoveUnit {
            index,
            position,
            rotated,
        } => {
            let formation = state
                .active_units()
                .find(|entry| entry.index == *index)
                .ok_or(Unsettled::Missing("formation"))?;
            landing::unit_fits_on_map(
                rules,
                map,
                red,
                state,
                *index,
                &formation.type_name,
                *position,
                *rotated,
            )
        }
        Action::ReleaseContraption {
            contraption,
            position,
        } => {
            let type_name = rules
                .contraption_type_from_id(*contraption)
                .ok_or(Unsettled::Unpriced("contraption"))?;
            landing::contraption_fits_on_map(rules, map, red, state, type_name, *position)
        }
        _ => true,
    };
    if free {
        Ok(())
    } else {
        Err(Unsettled::Refused("placing where something already stands"))
    }
}

/// Refuses a decision that puts something where the board already has
/// something on the mode's default 1v1 map.
///
/// # Errors
///
/// [`Unsettled::Refused`] for a taken place, and [`Unsettled::Missing`] or
/// [`Unsettled::Unpriced`] for a formation or type the position cannot name.
pub fn check_place(
    mode: &StandardMode,
    state: &SideState,
    action: &Action,
) -> Result<(), Unsettled> {
    let Some(ref map) = mode.maps.default_1v1 else {
        return Err(Unsettled::Refused("placing where something already stands"));
    };
    check_place_on_map(&mode.rules, map, false, state, action)
}

/// Opens `round` on the position the previous round left.
///
/// Two things happen, in this order, before either side takes a decision, so
/// both belong to the position a round opens with. First the round resets what
/// lasts one round and pays its income: the skill panel counts down, the
/// shop's allowances refill, the income arrives less what an energy tower skill
/// still owes, the energy tower skills lapse, and the board's formations are
/// fixed again unless something frees them. Then the officers deliver: an officer's squad,
/// its commander skills and its equipment arrive in each of its `active_round`s, and its
/// unit joins the shop in its `unlock_round`. The squad lands where the board
/// puts it, which `placement` supplies; it arrived this round, so it may move,
/// and a delivered skill starts after the count-down rather than inside it.
/// An officer that draws what it hands out draws from `stream`, the side's
/// own stream as the round opens.
///
/// # Errors
///
/// Returns [`Unsettled`] when a spent skill has no cooldown, an activated
/// energy tower skill has no price, a delivered unit has no price or no
/// landing, or an officer draws and no `stream` is given.
pub fn open_round(
    mode: &StandardMode,
    state: &SideState,
    round: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    stream: Option<Stream>,
) -> Result<SideState, Unsettled> {
    open_round_with_spent(mode, state, round, placement, stream, &[], &mut |_| {})
}

/// Opens from a native snapshot, whose active slots have no release targets.
pub(crate) fn open_round_with_spent(
    mode: &StandardMode,
    state: &SideState,
    round: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    mut stream: Option<Stream>,
    spent: &[i32],
    granted: &mut dyn FnMut(&[i32]),
) -> Result<SideState, Unsettled> {
    let economy = &mode.economy;
    let mut next = state.clone();
    reset(mode, &mut next, round, spent)?;
    for perk in state.perks.clone() {
        let Some(row) = economy.officer(perk) else {
            continue;
        };
        for grant in &row.grants {
            if grant.timing.fires_on_round(round)
                && let CompiledGrantPayload::Unlock { unit } = grant.payload
            {
                unlock(&mut next, unit);
            }
        }
        for grant in &row.grants {
            if !grant.timing.fires_on_round(round) {
                continue;
            }
            match &grant.payload {
                CompiledGrantPayload::Tactic { tactic } => {
                    panel_add(economy, &mut next, *tactic)?;
                }
                CompiledGrantPayload::Equipment { equipment, count } => {
                    let items = vec![*equipment; *count];
                    granted(&items);
                    next.equipments.extend_from_slice(&items);
                    next.equipments.sort_unstable();
                }
                CompiledGrantPayload::RandomEquipment { pool } => {
                    let stream = stream
                        .as_mut()
                        .ok_or(Unsettled::Unpriced("player stream"))?;
                    let item = pool[stream.pick(0, pool.len())];
                    granted(std::slice::from_ref(&item));
                    next.equipments.push(item);
                    next.equipments.sort_unstable();
                }
                CompiledGrantPayload::Unlock { .. } | CompiledGrantPayload::Unit { .. } => {}
            }
        }
        for grant in &row.grants {
            if grant.timing.fires_on_round(round)
                && let CompiledGrantPayload::Unit { unit, level } = grant.payload
            {
                let index = next.next_index.unit;
                hand_out(mode, &mut next, unit, 1, level, placement)?;
                formation_mut(&mut next, index)?.source = UnitSource::Delivered;
            }
        }
    }
    if let Some(stream) = stream {
        next.random_state = stream.state();
    }
    Ok(next)
}

/// Applies an officer's `on: "acquire"` grants when the card is taken during a
/// deployment round.
fn apply_acquire_grants(
    mode: &StandardMode,
    next: &mut SideState,
    officer: &super::economy::Officer,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    granted: &mut dyn FnMut(&[i32]),
) -> Result<(), Unsettled> {
    let economy = &mode.economy;
    for grant in &officer.grants {
        if grant.timing != CompiledGrantTiming::OnAcquire {
            continue;
        }
        match &grant.payload {
            CompiledGrantPayload::Unlock { unit } => unlock(next, *unit),
            CompiledGrantPayload::Tactic { tactic } => panel_add(economy, next, *tactic)?,
            CompiledGrantPayload::Equipment { equipment, count } => {
                let items = vec![*equipment; *count];
                granted(&items);
                next.equipments.extend_from_slice(&items);
                next.equipments.sort_unstable();
            }
            CompiledGrantPayload::Unit { unit, level } => {
                hand_out(mode, next, *unit, 1, *level, placement)?;
            }
            CompiledGrantPayload::RandomEquipment { .. } => {
                return Err(Unsettled::Unpriced("player stream"));
            }
        }
    }
    Ok(())
}

/// How many values the side's own stream gives up as `round` opens on a
/// side holding `officers`: one for each `random_equipment` grant firing in
/// that round. Nothing else in a standard match draws from it.
#[must_use]
pub fn player_draws(economy: &Economy, officers: &[i32], round: i32) -> u32 {
    let drawing = officers
        .iter()
        .filter_map(|officer| economy.officer(*officer))
        .flat_map(|row| row.grants.iter())
        .filter(|grant| {
            grant.timing.fires_on_round(round)
                && matches!(grant.payload, CompiledGrantPayload::RandomEquipment { .. })
        })
        .count();
    u32::try_from(drawing).unwrap_or(u32::MAX)
}

/// Sets the allowances a round opens with: two purchases and one more for
/// every Additional Deployment Slot the side holds, one unlock, and eight
/// contraption releases. They follow from the officers alone, which is why a
/// match does not write them and a reader sets them this way.
pub fn open_allowances(mode: &StandardMode, next: &mut SideState) {
    let delta: i32 = next
        .all_modifier_ids()
        .map(|id| mode.officer_shop_buy_count(id))
        .sum();
    next.shop.buys_remaining = (BUY_COUNT_PER_ROUND + delta).max(0);
    next.shop.unlocks_remaining = UNLOCK_COUNT_PER_ROUND;
    next.shop.contraptions_remaining = CONTRAPTION_RELEASES_PER_ROUND;
}

/// Resets what lasts one round, as `round` opens, and pays its income.
fn reset(
    mode: &StandardMode,
    next: &mut SideState,
    round: i32,
    spent: &[i32],
) -> Result<(), Unsettled> {
    let economy = &mode.economy;
    for slot in &mut next.battle_skills {
        slot.cooldown = if slot.release.is_some() || spent.contains(&slot.index) {
            economy
                .cooldown(slot.id)
                .ok_or(Unsettled::Unpriced("cooldown"))?
                .spent
        } else {
            (slot.cooldown - 1).max(0)
        };
        slot.release = None;
    }
    next.reinforce_choice = None;
    open_allowances(mode, next);
    // The round's income: the map's schedule and what the side's officers add
    // to it, what the equipment on the board pays, and less what an energy
    // tower skill the previous round activated still owes.
    let mut owed = 0;
    for skill in &next.energy_tower_skills {
        owed += economy
            .energy_tower_skill(*skill)
            .ok_or(Unsettled::Unpriced("energy tower skill"))?
            .owed;
    }
    let worn: i32 = next
        .active_units()
        .flat_map(|unit| unit.equipments.iter().copied())
        .map(|id| economy.equipment_round_supply(id))
        .sum();
    let income = ledger::round_income(
        economy,
        round,
        &next.perks,
        &next.variants,
        economy.round_supply(),
    );
    next.supply += income + worn - owed;
    next.energy_tower_skills.clear();
    next.units.retain(|unit| !unit.recovered);
    for entry in &mut next.units {
        entry.source = if round <= 1 {
            UnitSource::Joined
        } else {
            UnitSource::Legacy
        };
    }
    Ok(())
}

/// The position a side takes its opening decision from.
///
/// A standard 1v1 map unlocks no unit and hands out no commander skill before
/// the opening, so the position holds only what the header deals it: the map's
/// reactor core, which [`super::opening::reactor_core`] reads, the dealt
/// constructions, and two towers at level zero.
#[must_use]
pub fn before_opening(reactor_core: i32, constructions: Vec<StaticPlacement>) -> SideState {
    SideState {
        reactor_core,
        constructions,
        ..opening_position()
    }
}

/// Hands out an opening's team, as round 1 opens: each unit type the team is
/// made of joins the shop, and each of its formations lands at level 1 where
/// the board puts it, in the team's order. The specialist taken with it hands
/// out nothing here; its officer delivers on its own schedule.
fn deliver_team(
    mode: &StandardMode,
    next: &mut SideState,
    team: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(), Unsettled> {
    let team = mode
        .economy
        .advance_team(team)
        .ok_or(Unsettled::Unpriced("opening"))?;
    if team.kind != OpeningKind::Units {
        return Err(Unsettled::Refused(
            "an opening pairs a team of units with a specialist officer",
        ));
    }
    for unit in &team.units {
        unlock(next, *unit);
        hand_out(mode, next, *unit, 1, 1, placement)?;
    }
    Ok(())
}

/// Predicts the position a side opens `round + 1` with, from the position it
/// opened `round` with and the decisions it took there.
///
/// # Errors
///
/// Returns [`Unsettled`] for the first decision, or the first delivery, this
/// build's tables cannot settle from the position it meets.
pub fn predict(
    mode: &StandardMode,
    round: i32,
    state: &SideState,
    actions: &[Action],
    red: bool,
    offers: Option<&Offers>,
    stream: Option<Stream>,
) -> Result<SideState, Unsettled> {
    let mut position = deployed(mode, state, actions, red, offers)?;
    // Whatever else the fight does, it empties the travelling set: a
    // formation's crossing is over once the fight has run.
    for entry in &mut position.units {
        entry.travelling = None;
    }
    let mut placement = |s: &SideState, type_name: &str| {
        mode.maps
            .default_1v1
            .as_ref()
            .and_then(|map| landing::landing_on_map(&mode.rules, map, s, type_name, red))
    };
    // Round zero has no fight. The team it chose arrives as round 1 opens,
    // and a position that picked a team of formations keeps no trace of which
    // one, so it is delivered from the decision here.
    if round == 0 {
        for action in actions {
            if let Action::ChooseAdvanceTeam { id, .. } = action {
                deliver_team(mode, &mut position, *id, &mut placement)?;
            }
        }
    }
    open_round(mode, &position, round + 1, &mut placement, stream)
}

/// The position a side opens `round + 1` with after a fight: the position
/// its decisions deployed, with what the fight decided written onto it, and
/// the next round opened on the result.
///
/// # Errors
///
/// Returns [`Unsettled`] when the fight names what the position does not
/// hold, or the next round's opening cannot be settled.
pub fn settle(
    mode: &StandardMode,
    round: i32,
    position: &SideState,
    layout: &Side,
    outcome: &OutcomeSide,
    red: bool,
    stream: Option<Stream>,
) -> Result<SideState, Unsettled> {
    let mut position = fought(&mode.rules, position, layout, outcome)?;
    for entry in &mut position.units {
        entry.travelling = None;
    }
    let mut placement = |s: &SideState, type_name: &str| {
        mode.maps
            .default_1v1
            .as_ref()
            .and_then(|map| landing::landing_on_map(&mode.rules, map, s, type_name, red))
    };
    open_round(mode, &position, round + 1, &mut placement, stream)
}

/// Writes what a fight decided onto the position it was fought from.
///
/// `docs/spec/document/match.md` names the four fields a fight decides, and
/// `docs/spec/document/fight.md` how `outcome` states them alongside the
/// projected layout.
///
/// # Errors
///
/// Returns [`Unsettled::Missing`] when the layout/outcome states an entry the
/// position does not hold, or holds one the layout does not state.
pub fn fought(
    rules: &CompiledRules,
    position: &SideState,
    layout: &Side,
    outcome: &OutcomeSide,
) -> Result<SideState, Unsettled> {
    let mut next = position.clone();
    next.reactor_core -= outcome.core_damage;
    apply_unit_outcomes(rules, &mut next, layout, outcome)?;
    retain_contraptions(&mut next, layout, outcome)?;
    apply_battle_skill_outcomes(rules, &mut next, layout, outcome)?;
    Ok(next)
}

fn apply_unit_outcomes(
    rules: &CompiledRules,
    next: &mut SideState,
    layout: &Side,
    outcome: &OutcomeSide,
) -> Result<(), Unsettled> {
    if next.active_units().count() != layout.units.len() {
        return Err(Unsettled::Missing("formation of the fight"));
    }
    for entry in next.units.iter_mut().filter(|unit| !unit.recovered) {
        let layout_unit = layout
            .units
            .iter()
            .find(|unit| unit.index == entry.index)
            .ok_or(Unsettled::Missing("formation of the fight"))?;
        let final_exp = outcome
            .units
            .iter()
            .find(|u| u.index == entry.index)
            .map_or_else(|| layout_unit.exp.map_or(0, |e| e.current), |u| u.exp);
        entry.exp =
            Experience::at_level_in(rules, final_exp, &entry.type_name, entry.level.unwrap_or(1));
    }
    Ok(())
}

fn retain_contraptions(
    next: &mut SideState,
    layout: &Side,
    outcome: &OutcomeSide,
) -> Result<(), Unsettled> {
    if next.contraptions.len() != layout.contraptions.len() {
        return Err(Unsettled::Missing("contraption of the fight"));
    }
    let mut kept = Vec::new();
    for contraption in &next.contraptions {
        if !layout
            .contraptions
            .iter()
            .any(|placed| placed.index == contraption.index)
        {
            return Err(Unsettled::Missing("contraption of the fight"));
        }
        let destroyed = match contraption.type_name.as_str() {
            "shield" => outcome.shields.iter().any(|s| {
                s.source == ShieldSource::Contraption
                    && s.index == Some(contraption.index)
                    && !s.retained
            }),
            "interceptor" => outcome
                .interceptors
                .iter()
                .any(|i| i.index == contraption.index && !i.retained),
            "missile" => outcome
                .missiles
                .iter()
                .any(|m| m.index == contraption.index && !m.retained),
            _ => false,
        };
        if !destroyed {
            kept.push(contraption.clone());
        }
    }
    next.contraptions = kept;
    Ok(())
}

fn apply_battle_skill_outcomes(
    rules: &CompiledRules,
    next: &mut SideState,
    layout: &Side,
    outcome: &OutcomeSide,
) -> Result<(), Unsettled> {
    // Match standing and released tactics from the layout side using
    // their original 0-based `layout.tactics` ordinals.
    let mut standing = Vec::new();
    let mut fought_releases = Vec::new();
    for (ordinal, entry) in layout.tactics.iter().enumerate() {
        match entry {
            BattleSkillEntry::Standing(object) => standing.push((ordinal, object)),
            BattleSkillEntry::Release(release) => fought_releases.push((ordinal, release)),
        }
    }
    for slot in &mut next.battle_skills {
        let slot_name = rules.battle_skill_type_from_id(slot.id);
        let mut remaining = Vec::new();
        for object in std::mem::take(&mut slot.standing) {
            let at = standing
                .iter()
                .position(|(_, item)| {
                    slot_name == Some(item.type_name.as_str()) && item.standing == object
                })
                .ok_or(Unsettled::Missing("standing object of the fight"))?;
            let (ordinal, _) = standing.remove(at);
            let shield_lost = outcome.shields.iter().any(|s| {
                s.source == ShieldSource::BattleSkill && s.ordinal == Some(ordinal) && !s.retained
            });
            if matches!(object, Standing::Shield { .. }) && !shield_lost {
                remaining.push(object);
            }
        }
        slot.standing = remaining;
    }
    if !standing.is_empty() {
        return Err(Unsettled::Missing("standing object of the fight"));
    }
    let mut slots: Vec<&mut PanelSkill> = next
        .battle_skills
        .iter_mut()
        .filter(|slot| slot.battle_order().is_some())
        .collect();
    slots.sort_by_key(|slot| slot.battle_order());
    if slots.len() != fought_releases.len() {
        return Err(Unsettled::Missing("release of the fight"));
    }
    for (slot, (ordinal, release)) in slots.into_iter().zip(fought_releases) {
        let name = rules.battle_skill_type_from_id(slot.id);
        if name != Some(release.type_name.as_str()) {
            return Err(Unsettled::Missing("release of the fight"));
        }
        let is_shield = rules.is_standing_shield_skill(slot.id);
        let is_oil = rules.is_standing_oil_skill(slot.id);
        let positions = release.positions.clone();
        let left = if is_shield {
            let shield_lost = outcome.shields.iter().any(|s| {
                s.source == ShieldSource::BattleSkill && s.ordinal == Some(ordinal) && !s.retained
            });
            if shield_lost {
                continue;
            }
            match positions[..] {
                [position] => Standing::Shield { position },
                _ => return Err(Unsettled::Missing("release of the fight")),
            }
        } else if is_oil {
            let oil_out = outcome.oils.iter().find(|o| o.ordinal == ordinal);
            if oil_out.is_some_and(|o| !o.retained) {
                continue;
            }
            let grid_rows =
                oil_out.map_or_else(std::collections::BTreeMap::new, |o| o.grid_rows.clone());
            Standing::Oil(OilArea {
                control_points: positions,
                grid_rows,
            })
        } else {
            continue;
        };
        slot.standing.push(left);
    }
    for slot in &mut next.battle_skills {
        slot.standing.sort_by_cached_key(Standing::sort_key);
    }
    Ok(())
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::super::{StandardMode, landing, mobility, project, reinforcement};
    use super::{EXTRA_DEPLOYMENT_CARD, Stream, Unsettled, step_placing};
    use mechcore_document::layout::{
        ContraptionPlacement, Experience, OilArea, Position, Side, Standing, UnitSource,
    };
    use mechcore_document::r#match::{
        Action, Allowances, NextIndex, Offers, PanelSkill, ReinforceChoice, Release, SideState,
        SkillTarget, StateUnit,
    };
    use mechcore_document::{OutcomeSide, Team, fight, parse_fight_yaml_with};

    fn mode() -> &'static StandardMode {
        StandardMode::test_mechabellum()
    }

    fn step(
        mode: &StandardMode,
        state: &SideState,
        action: &Action,
    ) -> Result<SideState, Unsettled> {
        super::step(mode, state, action, None)
    }

    fn solvent() -> SideState {
        SideState {
            supply: 100_000,
            unlocked_units: (1..=31).chain([2002]).collect(),
            shop: Allowances {
                buys_remaining: 99,
                unlocks_remaining: 99,
                contraptions_remaining: 99,
            },
            ..SideState::default()
        }
    }

    fn fold(
        mode: &StandardMode,
        state: &SideState,
        actions: &[Action],
    ) -> Result<SideState, Unsettled> {
        let mut state = state.clone();
        let offers = if let Some(Action::ChooseReinforceItem { id, .. }) = actions.first() {
            state.reinforce_choice = Some(Offers::UNANSWERED);
            Some(Offers {
                dealt: id.card().into_iter().collect(),
                refund: mode.economy.reinforce_decline(),
            })
        } else {
            None
        };
        actions.iter().try_fold(state, |position, action| {
            step_placing(mode, &position, action, offers.as_ref(), &mut |_, _| {
                Some(Position { x: 0, y: -160 })
            })
        })
    }

    fn travelling(state: &SideState) -> Vec<i32> {
        state
            .units
            .iter()
            .filter(|entry| entry.travelling == Some(true))
            .map(|entry| entry.index)
            .collect()
    }

    fn side_holding(mode: &StandardMode, placed: &[(i32, Position)]) -> SideState {
        SideState {
            units: placed
                .iter()
                .map(|(index, position)| StateUnit {
                    record_position: None,
                    record_rotated: None,
                    type_name: "marksman".into(),
                    index: *index,
                    position: Some(*position),
                    level: None,
                    exp: Experience::at_level_in(&mode.rules, 0, "marksman", 1),
                    rotated: None,
                    equipments: Vec::new(),
                    travelling: None,
                    source: UnitSource::Joined,
                    recovered: false,
                    value: None,
                })
                .collect(),
            ..solvent()
        }
    }

    fn fixture_position() -> SideState {
        let unit = |type_name: &str, index, x, exp| StateUnit {
            record_position: None,
            record_rotated: None,
            type_name: type_name.into(),
            index,
            position: Some(Position { x, y: -50 }),
            level: None,
            exp,
            rotated: None,
            equipments: Vec::new(),
            travelling: None,
            source: UnitSource::Joined,
            recovered: false,
            value: None,
        };
        let contraption = |type_name: &str, index, x| ContraptionPlacement {
            type_name: type_name.into(),
            index,
            position: Position { x, y: -95 },
        };
        let shield = |x| Standing::Shield {
            position: Position { x, y: -150 },
        };
        let area = |target: &[(i32, i32)]| {
            target
                .iter()
                .map(|(x, y)| Position { x: *x, y: *y })
                .collect::<Vec<_>>()
        };
        SideState {
            reactor_core: 3000,
            units: vec![
                unit(
                    "marksman",
                    0,
                    0,
                    Some(Experience {
                        current: 12,
                        maximum: 650,
                    }),
                ),
                unit("arclight", 1, 60, None),
                unit("arclight", 2, -60, None),
            ],
            contraptions: vec![
                contraption("interceptor", 0, 5),
                contraption("missile", 1, -95),
            ],
            battle_skills: vec![
                PanelSkill {
                    index: 0,
                    id: 800_001,
                    cooldown: 0,
                    standing: vec![shield(-150), shield(150)],
                    release: Some(Release {
                        order: Some(0),
                        target: SkillTarget::Area(area(&[(0, -150)])),
                    }),
                },
                PanelSkill {
                    index: 1,
                    id: 400_002,
                    cooldown: 0,
                    standing: vec![Standing::Oil(OilArea {
                        control_points: area(&[(-24, 11), (80, 1)]),
                        grid_rows: std::collections::BTreeMap::new(),
                    })],
                    release: Some(Release {
                        order: Some(1),
                        target: SkillTarget::Area(area(&[(-30, 150), (75, 150)])),
                    }),
                },
            ],
            ..SideState::default()
        }
    }

    fn fought_fixture(mode: &StandardMode) -> (Side, OutcomeSide, SideState) {
        let fight = parse_fight_yaml_with(
            &mode.rules,
            b"\
kind: fight
source: game
seed: 4242
round: 3
sides:
  south:
    team: blue
    units:
    - {name: marksman, index: 0, position: {x: 0, y: -50}, exp: 12/650, source: joined}
    - {name: arclight, index: 1, position: {x: 60, y: -50}, source: joined}
    - {name: arclight, index: 2, position: {x: -60, y: -50}, source: joined}
    contraptions:
    - {name: interceptor, index: 0, position: {x: 5, y: -95}}
    - {name: missile, index: 1, position: {x: -95, y: -95}}
    tactics:
    - {name: shield_airdrop, standing: {position: {x: -150, y: -150}}}
    - {name: shield_airdrop, standing: {position: {x: 150, y: -150}}}
    - {name: sticky_oil_bomb, standing: {control_points: [{x: -24, y: 11}, {x: 80, y: 1}]}}
    - {name: shield_airdrop, positions: [{x: 0, y: -150}]}
    - {name: sticky_oil_bomb, positions: [{x: -30, y: 150}, {x: 75, y: 150}]}
  north:
    team: red
    units:
    - {name: arclight, index: 0, position: {x: 0, y: -100}, source: joined}
outcome:
  blue:
    core_damage: 37
    units:
    - {index: 0, exp: 170}
    - {index: 1, exp: 40}
    shields:
    - {source: battle_skill, ordinal: 0, retained: false}
    interceptors:
    - {index: 0, retained: false}
    oils:
    - {ordinal: 4, grid_rows: {2: [], 3: [], 4: []}}
  red:
    core_damage: 0
ticks: 870
hash: 23:0000000000000000000000000000000000000000000000000000000000000000
",
        )
        .unwrap();
        let position = fixture_position();
        assert_eq!(
            project::project_side(mode, &position, Team::Blue, "blue").unwrap(),
            *fight::project(&fight).blue().unwrap()
        );
        (fight.blue().unwrap().clone(), fight.outcome.blue, position)
    }

    #[test]
    fn a_fight_writes_what_it_decided_onto_its_position() {
        let mode = mode();
        let (layout_side, outcome_side, position) = fought_fixture(mode);
        let next = super::fought(&mode.rules, &position, &layout_side, &outcome_side).unwrap();
        assert_eq!(next.reactor_core, 2963);
        let exp: Vec<Option<(i32, i32)>> = next
            .units
            .iter()
            .map(|entry| entry.exp.map(|exp| (exp.current, exp.maximum)))
            .collect();
        assert_eq!(exp, [Some((170, 650)), Some((40, 750)), Some((0, 750))]);
        let kept: Vec<i32> = next.contraptions.iter().map(|entry| entry.index).collect();
        assert_eq!(kept, [1]);
        let shield = |x| Standing::Shield {
            position: Position { x, y: -150 },
        };
        assert_eq!(next.battle_skills[0].standing, [shield(0), shield(150)]);
        let [Standing::Oil(oil)] = &next.battle_skills[1].standing[..] else {
            panic!("{:?}", next.battle_skills[1].standing)
        };
        assert_eq!(oil.control_points[0], Position { x: -30, y: 150 });
        assert_eq!(oil.grid_rows.keys().copied().collect::<Vec<_>>(), [2, 3, 4]);
    }

    #[test]
    fn a_fight_of_another_position_is_refused() {
        let mode = mode();
        let (layout_side, outcome_side, mut position) = fought_fixture(mode);
        position.units.pop();
        assert_eq!(
            super::fought(&mode.rules, &position, &layout_side, &outcome_side),
            Err(Unsettled::Missing("formation of the fight"))
        );
        let (layout_side, outcome_side, mut position) = fought_fixture(mode);
        position.battle_skills[0].standing.pop();
        assert_eq!(
            super::fought(&mode.rules, &position, &layout_side, &outcome_side),
            Err(Unsettled::Missing("standing object of the fight"))
        );
        let (layout_side, outcome_side, mut position) = fought_fixture(mode);
        position.battle_skills[1].release = None;
        assert_eq!(
            super::fought(&mode.rules, &position, &layout_side, &outcome_side),
            Err(Unsettled::Missing("release of the fight"))
        );
    }

    #[test]
    fn a_round_releases_eight_contraptions() {
        let mode = mode();
        let opened = super::open_round(mode, &solvent(), 3, &mut |_, _| None, None).unwrap();
        assert_eq!(opened.shop.contraptions_remaining, 8);
        let shield = |x| Action::ReleaseContraption {
            contraption: 10_001,
            position: Position { x, y: -100 },
        };
        let eight: Vec<_> = (0..8).map(|at| shield(at * 20)).collect();
        let released = fold(mode, &opened, &eight).unwrap();
        assert_eq!(released.shop.contraptions_remaining, 0);
        assert!(matches!(
            step_placing(mode, &released, &shield(200), None, &mut |_, _| None),
            Err(Unsettled::Refused(_))
        ));
    }

    #[test]
    fn purchase_level_is_derived_from_the_current_shop() {
        let mode = mode();
        let state = solvent();
        let buy = Action::BuyUnit {
            unit: 1,
            position: Some(Position { x: 0, y: -160 }),
            rotated: false,
        };
        let low = step(mode, &state, &buy).unwrap();
        let mut elite = state.clone();
        elite.energy_tower_skills.push(4);
        let high = step(mode, &elite, &buy).unwrap();
        assert_eq!(low.units[0].level, None);
        assert_eq!(high.units[0].level, Some(2));
        assert_eq!(
            low.supply - high.supply,
            mode.economy.unit(1).unwrap().upgrade_supply
        );
    }

    #[test]
    fn a_purchase_does_not_use_formation_upgrade_discounts() {
        let mode = mode();
        let buy = Action::BuyUnit {
            unit: 10,
            position: Some(Position { x: 0, y: -160 }),
            rotated: false,
        };
        for (perks, variants, energy_tower_skills) in [
            (vec![20_032], vec![31_001], vec![]),
            (vec![], vec![31_001], vec![4]),
        ] {
            let state = SideState {
                energy_tower_skills,
                perks,
                variants,
                ..solvent()
            };
            let bought = step(mode, &state, &buy).unwrap();
            assert_eq!(state.supply - bought.supply, 150);
            assert_eq!(bought.units[0].value, Some(100));
        }
        let state = SideState {
            variants: vec![31_001],
            ..solvent()
        };
        let bought = step(
            mode,
            &state,
            &Action::BuyUnit {
                unit: 10,
                position: Some(Position { x: 0, y: -160 }),
                rotated: false,
            },
        )
        .unwrap();
        let upgrade = Action::UpgradeUnit { index: 0 };
        let bar = bought.units[0].exp.unwrap();
        assert_eq!(
            bar,
            Experience {
                current: 0,
                maximum: 450
            }
        );
        assert!(matches!(
            step(mode, &bought, &upgrade),
            Err(Unsettled::Refused(_))
        ));
        let mut earned = bought.clone();
        earned.units[0].exp = Some(Experience {
            current: 450,
            ..bar
        });
        let upgraded = step(mode, &earned, &upgrade).unwrap();
        assert_eq!(bought.supply, upgraded.supply);
        assert_eq!(upgraded.units[0].level, Some(2));
    }

    #[test]
    fn two_enhancement_modules_both_take_off_an_upgrade() {
        let mode = mode();
        let paid = |modules: usize| {
            let mut state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
            state.units[0].type_name = "fortress".into();
            let maximum = mode.rules.experience_full("fortress", 1).unwrap();
            state.units[0].exp = Some(Experience {
                current: maximum,
                maximum,
            });
            state.units[0].equipments = vec![13_030_004; modules];
            let before = state.supply;
            let next = step_placing(
                mode,
                &state,
                &Action::UpgradeUnit { index: 0 },
                None,
                &mut |_, _| None,
            )
            .unwrap();
            before - next.supply
        };
        assert_eq!([paid(0), paid(1), paid(2)], [200, 100, 0]);
    }

    #[test]
    fn a_repeatable_officer_card_stacks() {
        let mode = mode();
        let state = SideState {
            perks: vec![20022],
            ..solvent()
        };
        let taken = Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Card(20022),
        };
        let next = fold(mode, &state, std::slice::from_ref(&taken)).unwrap();
        let opened = super::open_round(mode, &next, 4, &mut |_, _| None, None).unwrap();
        assert_eq!(opened.reinforce_choice, None);
        let next = fold(mode, &opened, &[taken]).unwrap();
        assert_eq!(next.perks, vec![20022, 20022, 20022]);
    }

    #[test]
    fn a_decline_pays_the_round_figure() {
        let mode = mode();
        let state = SideState {
            reinforce_choice: Some(Offers::UNANSWERED),
            ..SideState::default()
        };
        let ordinary = reinforcement::decline_supply(mode, 1, 3).unwrap();
        let unit = reinforcement::decline_supply(mode, 1, 8).unwrap();
        assert_eq!((ordinary, unit), (50, 400));
        for figure in [ordinary, unit] {
            let offers = Offers {
                dealt: vec![20022],
                refund: figure,
            };
            let choice = Action::ChooseReinforceItem {
                index: 1,
                id: ReinforceChoice::Refund(figure),
            };
            let next = super::step(mode, &state, &choice, Some(&offers)).unwrap();
            assert_eq!(next.supply, state.supply + figure);
            assert_eq!(next.reinforce_choice, Some(1));
            for (position, action, deal) in [
                (&next, &choice, Some(&offers)),
                (&state, &choice, None),
                (
                    &state,
                    &Action::ChooseReinforceItem {
                        index: 0,
                        id: ReinforceChoice::Refund(figure),
                    },
                    Some(&offers),
                ),
                (
                    &state,
                    &Action::ChooseReinforceItem {
                        index: 1,
                        id: ReinforceChoice::Refund(figure + 1),
                    },
                    Some(&offers),
                ),
                (
                    &state,
                    &Action::ActiveEnergyTowerSkill { skill: 1 },
                    Some(&offers),
                ),
            ] {
                assert!(matches!(
                    super::step(mode, position, action, deal),
                    Err(Unsettled::Refused(_))
                ));
            }
        }
    }

    #[test]
    fn a_declined_offer_hands_out_nothing() {
        let mode = mode();
        let state = SideState::default();
        let declined = [Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Refund(50),
        }];
        let next = fold(mode, &state, &declined).unwrap();
        assert_eq!(
            SideState {
                supply: state.supply,
                reinforce_choice: None,
                ..next
            },
            state
        );
    }

    #[test]
    fn an_unfitted_card_stays_in_stock() {
        let mode = mode();
        let taken = [Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Card(13_030_001),
        }];
        let next = fold(mode, &solvent(), &taken).unwrap();
        assert_eq!(next.equipments, vec![13_030_001]);
    }

    #[test]
    fn taking_and_fitting_in_one_round_leaves_the_stock_alone() {
        let mode = mode();
        let taken = [
            Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(13_030_001),
            },
            Action::UseEquipment {
                equipment: 13_030_001,
                index: 4,
            },
        ];
        let state = side_holding(mode, &[(4, Position { x: 0, y: -160 })]);
        let next = fold(mode, &state, &taken).unwrap();
        assert_eq!(next.equipments, [] as [i32; 0]);
        assert_eq!(next.worn_equipment(4), [13_030_001]);
    }

    fn slot(index: i32, id: i32, cooldown: i32) -> PanelSkill {
        PanelSkill {
            index,
            id,
            cooldown,
            standing: Vec::new(),
            release: None,
        }
    }

    #[test]
    fn an_opening_restarts_spent_slots_and_counts_the_rest_down() {
        let mode = mode();
        let released = PanelSkill {
            release: Some(Release {
                order: Some(0),
                target: SkillTarget::Area(Vec::new()),
            }),
            ..slot(0, 300_001, 0)
        };
        let trained = PanelSkill {
            release: Some(Release {
                order: None,
                target: SkillTarget::Unit(0),
            }),
            ..slot(1, 1_100_001, 0)
        };
        let state = SideState {
            battle_skills: vec![released, trained, slot(2, 300_004, 3), slot(3, 200_001, 0)],
            ..SideState::default()
        };
        let opened = super::open_round(mode, &state, 4, &mut |_, _| None, None).unwrap();
        let restart = |id| mode.economy.cooldown(id).unwrap().spent;
        assert_eq!(
            opened.battle_skills,
            vec![
                slot(0, 300_001, restart(300_001)),
                slot(1, 1_100_001, restart(1_100_001)),
                slot(2, 300_004, 2),
                slot(3, 200_001, 0),
            ]
        );
    }

    #[test]
    fn a_newly_added_skill_starts_at_its_initial_cooldown() {
        let mode = mode();
        for (skill_id, expected_initial) in [(300_001, 0), (300_004, 1), (300_005, 1), (300_006, 1)]
        {
            let state = solvent();
            let taken = Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(skill_id),
            };
            let next = fold(mode, &state, &[taken]).unwrap();
            assert_eq!(
                next.battle_skills,
                vec![slot(0, skill_id, expected_initial)]
            );

            let opened = super::open_round(mode, &next, 5, &mut |_, _| None, None).unwrap();
            assert_eq!(opened.battle_skills, vec![slot(0, skill_id, 0)]);
        }
    }

    #[test]
    fn an_opening_refills_the_shop_and_lapses_tower_skills() {
        let mode = mode();
        let state = SideState {
            unlocked_units: Vec::new(),
            shop: Allowances {
                buys_remaining: 0,
                unlocks_remaining: 0,
                contraptions_remaining: 0,
            },
            energy_tower_skills: vec![1],
            perks: vec![EXTRA_DEPLOYMENT_CARD, EXTRA_DEPLOYMENT_CARD],
            ..SideState::default()
        };
        let opened = super::open_round(mode, &state, 4, &mut |_, _| None, None).unwrap();
        assert_eq!(
            (opened.shop.buys_remaining, opened.shop.unlocks_remaining),
            (4, 1)
        );
        assert_eq!(opened.energy_tower_skills, [] as [i32; 0]);
    }

    #[test]
    fn an_opening_fixes_the_board_unless_something_frees_it() {
        let mode = mode();
        let formation = |index| StateUnit {
            record_position: None,
            record_rotated: None,
            type_name: "crawler".into(),
            index,
            position: Some(Position { x: 0, y: -160 }),
            level: None,
            exp: None,
            rotated: None,
            equipments: Vec::new(),
            travelling: None,
            source: UnitSource::Joined,
            recovered: false,
            value: Some(100),
        };
        let mut units = vec![formation(0), formation(1)];
        units[1].equipments = vec![mobility::DEPLOYMENT_MODULE];
        let state = SideState {
            units,
            ..SideState::default()
        };
        let movable = |round| {
            super::open_round(mode, &state, round, &mut |_, _| None, None)
                .unwrap()
                .units
                .iter()
                .map(|entry| mobility::is_unit_movable(&mode.rules, entry, &state))
                .collect::<Vec<_>>()
        };
        assert_eq!(movable(1), [true, true]);
        assert_eq!(movable(2), [false, true]);
        let inherited = super::open_round(mode, &state, 2, &mut |_, _| None, None).unwrap();
        assert!(
            inherited
                .units
                .iter()
                .all(|unit| unit.source == UnitSource::Legacy)
        );
        mode.scope(|| {
            assert!(
                !yaml_serde::to_string(&inherited)
                    .unwrap()
                    .contains("source:")
            );
        });
    }

    #[test]
    fn opening_sources_survive_serialization_and_preserve_movement() {
        let mode = mode();
        let state = SideState {
            perks: vec![20_029],
            next_index: NextIndex {
                unit: 1,
                ..Default::default()
            },
            ..side_holding(mode, &[(0, Position { x: 0, y: -160 })])
        };
        let opened = |round| {
            super::open_round(
                mode,
                &state,
                round,
                &mut |_, _| Some(Position { x: 60, y: -160 }),
                None,
            )
            .unwrap()
        };
        let shift = |index| Action::MoveUnit {
            index,
            position: Position { x: 20, y: -160 },
            rotated: false,
        };
        let first = opened(1);
        let (first_yaml, first_read): (String, SideState) = mode.scope(|| {
            let y = yaml_serde::to_string(&first).unwrap();
            let r = yaml_serde::from_str(&y).unwrap();
            (y, r)
        });
        assert_eq!(first_yaml.matches("source: joined").count(), 1);
        assert!(!first_yaml.contains("movable"));
        assert!(!first_yaml.contains("redeployed"));
        assert_eq!(first_read.units, first.units);
        assert!(step(mode, &first_read, &shift(0)).is_ok());

        let second = opened(2);
        assert_eq!(second.units.len(), 2);
        let (second_yaml, second_read): (String, SideState) = mode.scope(|| {
            let y = yaml_serde::to_string(&second).unwrap();
            let r = yaml_serde::from_str(&y).unwrap();
            (y, r)
        });
        assert!(!second_yaml.contains("source: legacy"));
        assert!(!second_yaml.contains("source: joined"));
        assert_eq!(second_yaml.matches("source: delivered").count(), 1);
        assert!(!second_yaml.contains("movable"));
        assert_eq!(second_read.units, second.units);
        assert!(step(mode, &second_read, &shift(0)).is_err());
        assert!(step(mode, &second_read, &shift(1)).is_ok());
        let third = super::open_round(mode, &second_read, 3, &mut |_, _| None, None).unwrap();
        assert!(
            third
                .units
                .iter()
                .all(|entry| entry.source == UnitSource::Legacy)
        );
        mode.scope(|| {
            assert!(!yaml_serde::to_string(&third).unwrap().contains("source:"));
        });
        assert!(step(mode, &third, &shift(1)).is_err());
    }

    #[test]
    fn an_opening_pays_the_income_less_what_rapid_supply_owes() {
        let mode = mode();
        let worn = |index| StateUnit {
            record_position: None,
            record_rotated: None,
            type_name: "crawler".into(),
            index,
            position: Some(Position { x: 0, y: -160 }),
            level: None,
            exp: None,
            rotated: None,
            equipments: Vec::new(),
            travelling: None,
            source: UnitSource::Joined,
            recovered: false,
            value: Some(100),
        };
        let mut units = vec![worn(0), worn(1)];
        units[0].equipments = vec![13_030_010];
        units[1].equipments = vec![13_030_010];
        let state = SideState {
            supply: 10,
            perks: vec![10002],
            units,
            energy_tower_skills: vec![1, 3],
            ..SideState::default()
        };
        let opened = super::open_round(mode, &state, 3, &mut |_, _| None, None).unwrap();
        assert_eq!(opened.supply, 10 + 600 + 50 + 2 * 50 - 300);
        assert_eq!(opened.energy_tower_skills, [] as [i32; 0]);
    }

    #[test]
    fn round_zero_opens_round_one_on_the_chosen_team() {
        let mode = mode();
        let before = super::before_opening(4500, Vec::new());
        let choice = Action::ChooseAdvanceTeam {
            index: 2,
            id: 9891,
            specialist: 10002,
        };
        let opened = super::predict(mode, 0, &before, &[choice], true, None, None).unwrap();
        assert_eq!(opened.reactor_core, 4500 - 300 - 600);
        assert_eq!(opened.unlocked_units, [10, 24]);
        assert_eq!(opened.next_index.unit, 5);
        assert_eq!(opened.perks, [10002]);
        let team: Vec<_> = opened
            .units
            .iter()
            .map(|entry| {
                (
                    entry.type_name.as_str(),
                    entry.level,
                    mobility::is_unit_movable(&mode.rules, entry, &opened),
                )
            })
            .collect();
        assert_eq!(
            team,
            [
                ("crawler", None, true),
                ("crawler", None, true),
                ("crawler", None, true),
                ("tarantula", None, true),
                ("tarantula", None, true),
            ]
        );
    }

    #[test]
    fn a_prediction_carries_no_crossing_into_the_next_round() {
        let mode = mode();
        let mut state = SideState::default();
        state.units.push(StateUnit {
            record_position: None,
            record_rotated: None,
            type_name: "crawler".into(),
            index: 0,
            position: Some(Position { x: 0, y: -160 }),
            level: None,
            exp: None,
            rotated: None,
            equipments: Vec::new(),
            travelling: Some(true),
            source: UnitSource::Joined,
            recovered: false,
            value: Some(100),
        });
        let predicted = super::predict(mode, 3, &state, &[], false, None, None).unwrap();
        assert_eq!(predicted.units[0].travelling, None);
    }

    #[test]
    fn an_officer_delivers_on_its_own_schedule() {
        let mode = mode();
        let state = SideState {
            perks: vec![10011],
            ..SideState::default()
        };
        let panel = |round| {
            super::open_round(mode, &state, round, &mut |_, _| None, None)
                .unwrap()
                .battle_skills
                .iter()
                .map(|skill| skill.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(panel(2), [] as [i32; 0]);
        assert_eq!(panel(3), vec![300_016]);
    }

    #[test]
    fn an_officer_with_no_round_hands_out_as_it_is_taken() {
        let mode = mode();
        let state = SideState {
            supply: 1_000,
            ..side_holding(mode, &[(0, Position { x: 0, y: -160 })])
        };
        let taken = [
            Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(10_524),
            },
            Action::UseEquipment {
                equipment: 13_030_521,
                index: 0,
            },
        ];
        let next = fold(mode, &state, &taken).unwrap();
        assert_eq!(next.perks, vec![10_524]);
        assert_eq!(next.equipments, vec![13_030_521; 2]);
        assert_eq!(next.worn_equipment(0), [13_030_521]);
    }

    #[test]
    fn an_officer_that_draws_hands_out_one_item_from_the_side_stream() {
        let mode = mode();
        let state = SideState {
            perks: vec![10_015],
            ..SideState::default()
        };
        let mut stream = Stream::seeded(846_184_650);
        let handed = |stream: Stream, round| {
            super::open_round(mode, &state, round, &mut |_, _| None, Some(stream))
                .unwrap()
                .equipments
        };
        assert_eq!(handed(stream, 1), vec![13_030_009]);
        assert_eq!(super::player_draws(&mode.economy, &state.perks, 1), 1);
        stream.skip(1);
        assert_eq!(handed(stream, 2), vec![13_030_522]);
        let first = super::open_round(
            mode,
            &state,
            1,
            &mut |_, _| None,
            Some(Stream::seeded(846_184_650)),
        )
        .unwrap();
        let checkpoint: SideState = mode.scope(|| {
            let yaml = yaml_serde::to_string(&first).unwrap();
            yaml_serde::from_str(&yaml).unwrap()
        });
        let continued = Stream::from_state(checkpoint.random_state).unwrap();
        let second =
            super::open_round(mode, &checkpoint, 2, &mut |_, _| None, Some(continued)).unwrap();
        assert_eq!(second.equipments, vec![13_030_009, 13_030_522]);
        stream.skip(1);
        assert_eq!(second.random_state, stream.state());
        assert!(super::open_round(mode, &state, 1, &mut |_, _| None, None).is_err());
    }

    #[test]
    fn fitting_takes_one_copy_out_of_a_stack() {
        let mode = mode();
        let state = SideState {
            equipments: vec![13_030_521; 3],
            ..side_holding(mode, &[(0, Position { x: 0, y: -160 })])
        };
        let actions = [Action::UseEquipment {
            equipment: 13_030_521,
            index: 0,
        }];
        let next = fold(mode, &state, &actions).unwrap();
        assert_eq!(next.equipments, [13_030_521; 2]);
        assert_eq!(next.units[0].equipments, [13_030_521]);
    }

    #[test]
    fn recovering_a_formation_returns_what_it_wore() {
        let mode = mode();
        let mut state = SideState {
            battle_skills: vec![PanelSkill {
                index: 0,
                id: 900_001,
                cooldown: 0,
                standing: Vec::new(),
                release: None,
            }],
            units: vec![StateUnit {
                record_position: None,
                record_rotated: None,
                type_name: "marksman".into(),
                index: 5,
                position: Some(Position { x: 0, y: 0 }),
                level: None,
                exp: None,
                rotated: None,
                equipments: vec![13_030_004],
                travelling: None,
                source: UnitSource::Joined,
                recovered: false,
                value: Some(100),
            }],
            ..SideState::default()
        };
        state
            .units
            .extend(side_holding(mode, &[(7, Position { x: 0, y: -160 })]).units);
        let recovered = [Action::ReleaseCommanderSkill {
            index: 0,
            id: 900_001,
            target: SkillTarget::Unit(5),
        }];
        assert_eq!(
            fold(mode, &state, &recovered).unwrap().equipments,
            vec![13_030_004]
        );
        let refitted = [
            Action::ReleaseCommanderSkill {
                index: 0,
                id: 900_001,
                target: SkillTarget::Unit(5),
            },
            Action::UseEquipment {
                equipment: 13_030_004,
                index: 7,
            },
        ];
        let next = fold(mode, &state, &refitted).unwrap();
        assert!(next.units[0].recovered);
        assert_eq!(
            next.active_units()
                .map(|unit| unit.index)
                .collect::<Vec<_>>(),
            [7]
        );
        assert_eq!(next.equipments, [] as [i32; 0]);
        assert_eq!(next.units[1].equipments, [13_030_004]);
    }

    #[test]
    fn a_fit_with_nothing_in_stock_is_refused() {
        let mode = mode();
        let fitted = Action::UseEquipment {
            equipment: 13_030_004,
            index: 0,
        };
        let state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        assert_eq!(
            step(mode, &state, &fitted),
            Err(Unsettled::Missing("equipment"))
        );
    }

    #[test]
    fn an_active_item_is_not_activated_again() {
        let mode = mode();
        for activated in [
            Action::ActiveEnergyTowerSkill { skill: 1 },
            Action::ActiveBlueprint { id: 2 },
        ] {
            let once = step(mode, &solvent(), &activated).unwrap();
            assert!(
                matches!(step(mode, &once, &activated), Err(Unsettled::Refused(_))),
                "{activated:?}"
            );
        }
    }

    #[test]
    fn a_chain_is_activated_in_order() {
        let mode = mode();
        let first = Action::ActiveBlueprint { id: 4 };
        let second = Action::ActiveBlueprint { id: 401 };
        assert!(matches!(
            step(mode, &solvent(), &second),
            Err(Unsettled::Refused(_))
        ));
        let started = step(mode, &solvent(), &first).unwrap();
        let replaced = step(mode, &started, &second).unwrap();
        assert!(matches!(
            step(mode, &replaced, &first),
            Err(Unsettled::Refused(_))
        ));
    }

    #[test]
    fn an_unlocked_unit_is_not_unlocked_again() {
        let mode = mode();
        let unlocked = Action::UnlockUnit { unit: 2 };
        assert!(matches!(
            step(mode, &solvent(), &unlocked),
            Err(Unsettled::Refused(_))
        ));
    }

    #[test]
    fn releasing_a_contraption_advances_its_allocator() {
        let mode = mode();
        let state = SideState {
            next_index: NextIndex {
                unit: 7,
                contraption: 3,
            },
            ..solvent()
        };
        let released = [
            Action::ReleaseContraption {
                contraption: 20001,
                position: Position { x: 0, y: 0 },
            },
            Action::ReleaseContraption {
                contraption: 10001,
                position: Position { x: 10, y: 10 },
            },
        ];
        assert_eq!(
            fold(mode, &state, &released)
                .unwrap()
                .next_index
                .contraption,
            5
        );
    }

    #[test]
    fn a_purchase_files_the_formation_it_creates() {
        let mode = mode();
        let state = SideState {
            supply: 1000,
            unlocked_units: vec![9],
            shop: Allowances {
                buys_remaining: 2,
                unlocks_remaining: 1,
                contraptions_remaining: 8,
            },
            next_index: NextIndex {
                unit: 7,
                contraption: 0,
            },
            ..SideState::default()
        };
        let bought = Action::BuyUnit {
            unit: 9,
            position: Some(Position { x: 0, y: -160 }),
            rotated: false,
        };
        let next = step(mode, &state, &bought).unwrap();
        assert_eq!(next.next_index.unit, 8);
        assert_eq!(next.shop.buys_remaining, 1);
        assert_eq!(next.units.len(), 1);
        let placed = &next.units[0];
        assert_eq!(placed.index, 7);
        assert_eq!(placed.position, Some(Position { x: 0, y: -160 }));
        assert_eq!(placed.value, Some(state.supply - next.supply));
    }

    #[test]
    fn an_upgrade_clears_the_experience_it_replaces() {
        let mode = mode();
        let mut state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        state.supply = 1000;
        state.units[0].exp = Some(Experience {
            current: 650,
            maximum: 650,
        });
        let next = step(mode, &state, &Action::UpgradeUnit { index: 0 }).unwrap();
        assert_eq!(next.units[0].level, Some(2));
        assert_eq!(
            next.units[0].exp,
            Experience::at_level_in(&mode.rules, 0, "marksman", 2)
        );
        assert!(next.supply < state.supply);
        assert!(matches!(
            step(mode, &next, &Action::UpgradeUnit { index: 0 }),
            Err(Unsettled::Refused(_))
        ));
    }

    #[test]
    fn an_upgrade_waits_for_a_full_bar() {
        let mode = mode();
        let mut state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        state.supply = 1000;
        state.units[0].exp = Some(Experience {
            current: 157,
            maximum: 650,
        });
        assert!(matches!(
            step(mode, &state, &Action::UpgradeUnit { index: 0 }),
            Err(Unsettled::Refused(_))
        ));
    }

    #[test]
    fn a_squad_card_unlocks_its_unit_and_takes_its_indices() {
        let mode = mode();
        let state = SideState {
            supply: 1000,
            reinforce_choice: Some(Offers::UNANSWERED),
            next_index: NextIndex {
                unit: 4,
                contraption: 0,
            },
            ..SideState::default()
        };
        let card = 102_212;
        let offers = Offers {
            dealt: vec![card],
            refund: 400,
        };
        let reinforcement = mode.economy.unit_reinforcement(card).expect("a squad card");
        let taken = Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Card(card),
        };
        assert_eq!(
            super::step(mode, &state, &taken, Some(&offers)),
            Err(Unsettled::GrantedPosition)
        );
        let mut placed = vec![Position { x: 0, y: -160 }, Position { x: -20, y: -160 }];
        placed.reverse();
        let next = step_placing(mode, &state, &taken, Some(&offers), &mut |_, _| {
            placed.pop()
        })
        .unwrap();
        assert_eq!(next.next_index.unit, 4 + reinforcement.squads);
        assert_eq!(next.unlocked_units, vec![reinforcement.unit]);
        assert_eq!(next.units.len(), 2);
        assert_eq!(next.units[0].index, 4);
        assert_eq!(next.units[1].index, 5);
    }

    #[test]
    fn an_opening_settles_the_core_and_delivers_nothing() {
        let mode = mode();
        let state = SideState::default();
        let chosen = Action::ChooseAdvanceTeam {
            index: 2,
            id: 9890,
            specialist: 20005,
        };
        let next = step(mode, &state, &chosen).unwrap();
        assert_eq!(next.reactor_core, 100);
        assert_eq!(next.units.as_slice(), []);
        assert_eq!(next.next_index.unit, 0);
        assert_eq!(next.perks, vec![20005]);
    }

    #[test]
    fn an_opening_pairs_a_team_with_a_specialist() {
        let mode = mode();
        for (id, specialist) in [(20005, 9890), (9890, 9891), (20005, 20032)] {
            let chosen = Action::ChooseAdvanceTeam {
                index: 0,
                id,
                specialist,
            };
            assert_eq!(
                step(mode, &SideState::default(), &chosen),
                Err(Unsettled::Refused(
                    "an opening pairs a team of units with a specialist officer"
                )),
                "{id} with {specialist}"
            );
        }
    }

    #[test]
    fn both_halves_of_an_opening_price_the_core() {
        let mode = mode();
        let chosen = Action::ChooseAdvanceTeam {
            index: 0,
            id: 9890,
            specialist: 20032,
        };
        let next = step(mode, &SideState::default(), &chosen).unwrap();
        assert_eq!(next.reactor_core, 600);
    }

    #[test]
    fn deployment_releases_do_not_take_battle_ordinals() {
        let mode = mode();
        let mut state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        state.battle_skills = vec![
            slot(0, 300_001, 0),
            slot(1, 900_001, 0),
            slot(2, 300_004, 0),
        ];
        let released = |index, id, target| Action::ReleaseCommanderSkill { index, id, target };
        let area = SkillTarget::Area(vec![Position { x: 0, y: 160 }]);
        let actions = [
            released(0, 300_001, area.clone()),
            released(1, 900_001, SkillTarget::Unit(0)),
            released(2, 300_004, area.clone()),
            released(0, 300_001, area),
        ];
        let closed = fold(mode, &state, &actions).unwrap();
        let orders: Vec<_> = closed
            .battle_skills
            .iter()
            .map(PanelSkill::battle_order)
            .collect();
        assert_eq!(orders, [Some(1), None, Some(0)]);
        assert_eq!(
            closed.battle_skills[1].release.as_ref().unwrap().target,
            SkillTarget::Unit(0)
        );
        let projected = project::project_side(mode, &closed, Team::Blue, "blue").unwrap();
        assert_eq!(projected.tactics.len(), 2);
    }

    #[test]
    fn line_skill_action_projects_bot_aim_and_preserves_recorded_endpoints() {
        let mode = mode();
        let mut state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        state.battle_skills = vec![slot(0, 100_002, 0)];

        let bot_action = Action::ReleaseCommanderSkill {
            index: 0,
            id: 100_002,
            target: SkillTarget::Area(vec![
                Position { x: 115, y: 85 },
                Position { x: -165, y: -70 },
            ]),
        };
        let after_bot = step(mode, &state, &bot_action).unwrap();
        assert_eq!(
            after_bot.battle_skills[0].release.as_ref().unwrap().target,
            SkillTarget::Area(vec![Position { x: 115, y: 85 }, Position { x: -7, y: 17 }])
        );

        let recorded = vec![Position { x: 115, y: 85 }, Position { x: -7, y: 17 }];
        let replay_action = Action::ReleaseCommanderSkill {
            index: 0,
            id: 100_002,
            target: SkillTarget::Area(recorded.clone()),
        };
        let after_replay = step(mode, &state, &replay_action).unwrap();
        assert_eq!(
            after_replay.battle_skills[0]
                .release
                .as_ref()
                .unwrap()
                .target,
            SkillTarget::Area(recorded)
        );
    }

    #[test]
    fn a_release_naming_another_skill_is_refused() {
        let mode = mode();
        let mut state = side_holding(mode, &[(5, Position { x: 0, y: -160 })]);
        state.battle_skills = vec![PanelSkill {
            index: 0,
            id: 900_001,
            cooldown: 0,
            standing: Vec::new(),
            release: None,
        }];
        let released = Action::ReleaseCommanderSkill {
            index: 0,
            id: 1_100_001,
            target: SkillTarget::Unit(5),
        };
        assert_eq!(
            step(mode, &state, &released),
            Err(Unsettled::Missing("panel skill"))
        );
    }

    #[test]
    fn an_active_or_cooling_slot_is_not_released_at_a_formation() {
        let mode = mode();
        let mut state = side_holding(
            mode,
            &[
                (5, Position { x: 0, y: -160 }),
                (6, Position { x: 40, y: -160 }),
            ],
        );
        state.battle_skills = vec![slot(0, 900_001, 0)];
        let at = |unit| Action::ReleaseCommanderSkill {
            index: 0,
            id: 900_001,
            target: SkillTarget::Unit(unit),
        };
        let once = step(mode, &state, &at(5)).unwrap();
        assert!(matches!(
            step(mode, &once, &at(6)),
            Err(Unsettled::Refused(_))
        ));
        state.battle_skills = vec![slot(0, 900_001, 1)];
        assert!(matches!(
            step(mode, &state, &at(5)),
            Err(Unsettled::Refused(_))
        ));
    }

    #[test]
    fn recovering_a_formation_pays_and_returns() {
        let mode = mode();
        let map = mode.resolve_1v1_map(None).unwrap();
        let mut state = side_holding(mode, &[(5, Position { x: 0, y: -160 })]);
        state.battle_skills = vec![PanelSkill {
            index: 0,
            id: 900_001,
            cooldown: 0,
            standing: Vec::new(),
            release: None,
        }];
        state.next_index.unit = 6;
        state.units[0].value = Some(400);
        state.units[0].source = UnitSource::Delivered;
        state.units[0].exp = Experience::at_level_in(&mode.rules, 40, "marksman", 1);
        state.units[0].equipments = vec![13_030_004];
        let released = Action::ReleaseCommanderSkill {
            index: 0,
            id: 900_001,
            target: SkillTarget::Unit(5),
        };
        let next = step(mode, &state, &released).unwrap();
        assert!(next.units[0].recovered);
        assert_eq!(next.units[0].equipments, [] as [i32; 0]);
        assert_eq!(next.units[0].position, None);
        assert_eq!(next.supply, state.supply + 400);
        assert_eq!(next.equipments, vec![13_030_004]);
        assert!(next.battle_skills[0].release.is_some());
        assert_eq!(next.units[0].exp, None);
        assert_eq!(next.units[0].value, Some(400));
        let layout = project::project_side(mode, &next, Team::Blue, "blue").unwrap();
        assert_eq!(layout.units.as_slice(), []);
        assert_ne!(
            landing::landing_on_map(&mode.rules, &map, &state, "marksman", false),
            landing::landing_on_map(&mode.rules, &map, &next, "marksman", false)
        );
        let opened = super::open_round(mode, &next, 3, &mut |_, _| None, None).unwrap();
        assert_eq!(opened.units.as_slice(), []);
        assert_eq!(opened.next_index.unit, 6);
    }

    #[test]
    fn training_fills_the_bar_and_spends_the_slot() {
        let mode = mode();
        let mut state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        state.units[0].exp = Some(Experience {
            current: 54,
            maximum: 650,
        });
        state.battle_skills = vec![PanelSkill {
            index: 0,
            id: 1_100_001,
            cooldown: 0,
            standing: Vec::new(),
            release: None,
        }];
        let train = Action::ReleaseCommanderSkill {
            index: 0,
            id: 1_100_001,
            target: SkillTarget::Unit(0),
        };
        let next = step(mode, &state, &train).unwrap();
        assert_eq!(
            next.units[0].exp,
            Some(Experience {
                current: 650,
                maximum: 650,
            })
        );
        assert_eq!(
            next.battle_skills[0].release,
            Some(Release {
                order: None,
                target: SkillTarget::Unit(0)
            })
        );
        assert_eq!(next.supply, state.supply);

        state.units[0].exp = next.units[0].exp;
        assert_eq!(
            step(mode, &state, &train),
            Err(Unsettled::Refused("training a unit at full strength"))
        );

        state.units[0].level = Some(9);
        state.units[0].exp = Some(Experience {
            current: 12,
            maximum: 4373,
        });
        assert_eq!(
            step(mode, &state, &train),
            Err(Unsettled::Refused("training a unit at the last level"))
        );
    }

    #[test]
    fn default_purchase_avoids_standing_formations() {
        let mode = mode();
        let map = mode.resolve_1v1_map(None).unwrap();
        let vacant_landing = landing::landing_on_map(
            &mode.rules,
            &map,
            &side_holding(mode, &[]),
            "marksman",
            false,
        )
        .unwrap();
        let mut opened = side_holding(mode, &[(0, vacant_landing)]);
        opened.next_index.unit = 1;
        let landing_pos =
            landing::landing_on_map(&mode.rules, &map, &opened, "marksman", false).unwrap();
        assert_ne!(landing_pos, vacant_landing);

        let buy = Action::BuyUnit {
            unit: 2,
            position: None,
            rotated: false,
        };
        let after =
            super::deployed(mode, &opened, std::slice::from_ref(&buy), false, None).unwrap();
        assert_eq!(after.units[1].position, Some(landing_pos));
        assert_eq!(after.units[0].position, opened.units[0].position);
    }

    #[test]
    fn only_a_formation_free_to_move_moves() {
        let mode = mode();
        let mut fixed = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        fixed.units[0].source = UnitSource::Legacy;
        fixed.supply = 1000;
        let shift = Action::MoveUnit {
            index: 0,
            position: Position { x: 20, y: -160 },
            rotated: false,
        };
        assert_eq!(
            step(mode, &fixed, &shift),
            Err(Unsettled::Refused("moving a unit fixed in place"))
        );

        let mut worn = fixed.clone();
        worn.equipments = vec![mobility::DEPLOYMENT_MODULE];
        let fitted = step(
            mode,
            &worn,
            &Action::UseEquipment {
                equipment: mobility::DEPLOYMENT_MODULE,
                index: 0,
            },
        )
        .unwrap();
        assert!(mobility::is_unit_movable(
            &mode.rules,
            &fitted.units[0],
            &fitted
        ));
        let fitted: SideState =
            mode.scope(|| yaml_serde::from_str(&yaml_serde::to_string(&fitted).unwrap()).unwrap());
        assert!(step(mode, &fitted, &shift).is_ok());

        let mut panel = fixed.clone();
        panel.battle_skills = vec![slot(0, mobility::REDEPLOY_SKILLS[0], 0)];
        let redeployed = step(
            mode,
            &panel,
            &Action::ReleaseCommanderSkill {
                index: 0,
                id: mobility::REDEPLOY_SKILLS[0],
                target: SkillTarget::Unit(0),
            },
        )
        .unwrap();
        assert!(mobility::is_unit_movable(
            &mode.rules,
            &redeployed.units[0],
            &redeployed
        ));
        assert_eq!(
            redeployed.battle_skills[0].release,
            Some(Release {
                order: None,
                target: SkillTarget::Unit(0)
            })
        );
        let redeployed: SideState = mode
            .scope(|| yaml_serde::from_str(&yaml_serde::to_string(&redeployed).unwrap()).unwrap());
        let moved = step(mode, &redeployed, &shift).unwrap();
        assert!(mobility::is_unit_movable(
            &mode.rules,
            &moved.units[0],
            &moved
        ));
        let next_round = super::open_round(mode, &redeployed, 2, &mut |_, _| None, None).unwrap();
        assert!(!mobility::is_unit_movable(
            &mode.rules,
            &next_round.units[0],
            &next_round
        ));
    }

    #[test]
    fn mobile_deployment_tech_allows_moving_only_matching_unit() {
        let mode = mode();
        let shift = Action::MoveUnit {
            index: 0,
            position: Position { x: 20, y: -160 },
            rotated: false,
        };
        let mut wasps = side_holding(
            mode,
            &[
                (0, Position { x: 0, y: -160 }),
                (1, Position { x: 40, y: -160 }),
            ],
        );
        wasps.supply = 1000;
        wasps.units[0].type_name = "wasp".into();
        for entry in &mut wasps.units {
            entry.source = UnitSource::Legacy;
        }
        let researched = step(
            mode,
            &wasps,
            &Action::UpgradeTechnology {
                unit: 6,
                tech: 1606,
            },
        )
        .unwrap();
        assert!(mobility::is_unit_movable(
            &mode.rules,
            &researched.units[0],
            &researched
        ));
        assert!(!mobility::is_unit_movable(
            &mode.rules,
            &researched.units[1],
            &researched
        ));
        let researched: SideState = mode
            .scope(|| yaml_serde::from_str(&yaml_serde::to_string(&researched).unwrap()).unwrap());
        assert!(step(mode, &researched, &shift).is_ok());
        assert!(
            step(
                mode,
                &researched,
                &Action::MoveUnit {
                    index: 1,
                    position: Position { x: 20, y: -160 },
                    rotated: false
                }
            )
            .is_err()
        );
    }

    #[test]
    fn a_move_writes_the_board_alone() {
        let mode = mode();
        let mut state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        state.supply = 700;
        let next = step(
            mode,
            &state,
            &Action::MoveUnit {
                index: 0,
                position: Position { x: 310, y: 20 },
                rotated: true,
            },
        )
        .unwrap();
        assert_eq!(next.supply, 700);
        assert_eq!(next.units[0].travelling, Some(true));
        assert_eq!(next.units[0].rotated, Some(true));
    }

    #[test]
    fn arriving_on_a_flank_starts_travelling() {
        let mode = mode();
        let state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        let moved = [Action::MoveUnit {
            index: 0,
            position: Position { x: 310, y: 20 },
            rotated: false,
        }];
        assert_eq!(travelling(&fold(mode, &state, &moved).unwrap()), vec![0]);
        assert_eq!(travelling(&state), [] as [i32; 0]);
    }

    #[test]
    fn a_move_inside_one_region_settles_nothing() {
        let mode = mode();
        let state = side_holding(mode, &[(0, Position { x: 0, y: -160 })]);
        let about_the_main_half = [Action::MoveUnit {
            index: 0,
            position: Position { x: 200, y: -40 },
            rotated: false,
        }];
        assert_eq!(
            travelling(&fold(mode, &state, &about_the_main_half).unwrap()),
            [] as [i32; 0]
        );

        let arrived = [
            Action::MoveUnit {
                index: 0,
                position: Position { x: 310, y: 20 },
                rotated: false,
            },
            Action::MoveUnit {
                index: 0,
                position: Position { x: 330, y: 290 },
                rotated: false,
            },
        ];
        assert_eq!(travelling(&fold(mode, &state, &arrived).unwrap()), vec![0]);
    }

    #[test]
    fn crossing_between_flanks_travels_again() {
        let mode = mode();
        let state = side_holding(mode, &[(0, Position { x: -330, y: 100 })]);
        let crossed = [Action::MoveUnit {
            index: 0,
            position: Position { x: 330, y: 100 },
            rotated: false,
        }];
        assert_eq!(travelling(&fold(mode, &state, &crossed).unwrap()), vec![0]);
    }

    #[test]
    fn returning_to_the_main_half_settles() {
        let mode = mode();
        let mut state = side_holding(mode, &[(0, Position { x: -330, y: 100 })]);
        state.units[0].travelling = Some(true);
        assert_eq!(travelling(&state), vec![0]);
        let returned = [Action::MoveUnit {
            index: 0,
            position: Position { x: 0, y: -160 },
            rotated: false,
        }];
        assert_eq!(
            travelling(&fold(mode, &state, &returned).unwrap()),
            [] as [i32; 0]
        );
    }

    #[test]
    fn a_formation_created_this_round_starts_settled() {
        let mode = mode();
        let bought = [
            Action::BuyUnit {
                unit: 1,
                position: Some(Position { x: 0, y: -160 }),
                rotated: false,
            },
            Action::MoveUnit {
                index: 0,
                position: Position { x: 100, y: -60 },
                rotated: false,
            },
        ];
        assert_eq!(
            travelling(&fold(mode, &solvent(), &bought).unwrap()),
            [] as [i32; 0]
        );
    }

    #[test]
    fn mining_outpost_reduces_round_buy_allowance_and_clamps_at_zero() {
        let mode = mode();
        let mining_outpost = 10_541;
        assert_eq!(
            mode.economy.officer(mining_outpost).unwrap().shop_buy_count,
            -1
        );

        let opened = super::open_round(
            mode,
            &SideState {
                perks: vec![mining_outpost],
                ..solvent()
            },
            3,
            &mut |_, _| None,
            None,
        )
        .unwrap();
        assert_eq!(opened.shop.buys_remaining, 1);

        let clamped = super::open_round(
            mode,
            &SideState {
                perks: vec![mining_outpost, mining_outpost, mining_outpost],
                ..solvent()
            },
            3,
            &mut |_, _| None,
            None,
        )
        .unwrap();
        assert_eq!(clamped.shop.buys_remaining, 0);

        let mid_round = fold(
            mode,
            &SideState {
                shop: Allowances {
                    buys_remaining: 2,
                    ..solvent().shop
                },
                ..solvent()
            },
            &[Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(mining_outpost),
            }],
        )
        .unwrap();
        assert_eq!(mid_round.shop.buys_remaining, 1);
    }
}
