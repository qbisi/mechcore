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
//! [`crate::coverage`] measures it against a match's recorded positions.

use crate::catalog::{contraption_type_from_id, unit_id_from_type, unit_type_from_id};
use crate::economy::{CardKind, CompiledGrantPayload, CompiledGrantTiming, Economy, OpeningKind};
use crate::layout::{ContraptionPlacement, Experience, Position, Region, StaticPlacement};
use crate::ledger::Purse;
use crate::r#match::{
    Action, Offers, PanelSkill, ReinforceChoice, Release, SideState, SkillTarget, StateUnit,
};
use crate::opening::Stream;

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
    economy: &Economy,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
) -> Result<SideState, Unsettled> {
    step_placing(economy, state, action, offers, &mut |_, _| None)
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
    Purse::new(economy, &state.officers).technology(tech, unit, count)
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
    economy: &Economy,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<SideState, Unsettled> {
    let next = step_placing_inner(economy, None, state, action, offers, placement, &mut |_| {})?;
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
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    red: bool,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<SideState, Unsettled> {
    let next = step_placing_inner(
        economy,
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
    economy: &Economy,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    granted: &mut dyn FnMut(&[i32]),
) -> Result<SideState, Unsettled> {
    let next = step_placing_inner(economy, None, state, action, offers, placement, granted)?;
    afford(&next)?;
    Ok(next)
}

/// Native replay actions resolved against an explicit bound 1v1 `map` and seat
/// (`red`), preserving per-tower strengthen curves and equipment grant order.
#[cfg(feature = "convert")]
#[allow(clippy::too_many_arguments)]
pub(crate) fn step_with_grants_on_map(
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    red: bool,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    granted: &mut dyn FnMut(&[i32]),
) -> Result<SideState, Unsettled> {
    let next = step_placing_inner(
        economy,
        Some((map, red)),
        state,
        action,
        offers,
        placement,
        granted,
    )?;
    afford(&next)?;
    Ok(next)
}

/// Like [`step_placing_on_map`], except a negative post-step `supply` is clamped
/// to `0` and returned as the minimum supply deficit for that step while all
/// other legality and allowance checks remain strict.
pub(crate) fn step_placing_with_supply_top_up_on_map(
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    red: bool,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(SideState, i32), Unsettled> {
    let mut next = step_placing_inner(
        economy,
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

#[allow(clippy::too_many_lines)] // Thirteen decisions, each one short.
fn step_placing_inner(
    economy: &Economy,
    tower_context: Option<(&crate::territory::Standard1v1Map, bool)>,
    state: &SideState,
    action: &Action,
    offers: Option<&Offers>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    granted: &mut dyn FnMut(&[i32]),
) -> Result<SideState, Unsettled> {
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
                Some(CardKind::Officer) => {
                    if let Some(officer) = economy.officer(*card) {
                        apply_acquire_grants(economy, &mut next, officer, placement, granted)?;
                        if officer.shop_buy_count != 0 {
                            next.shop.buys_remaining =
                                (next.shop.buys_remaining + officer.shop_buy_count).max(0);
                        }
                    }
                    next.officers.push(*card);
                    next.officers.sort_unstable();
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
                    economy,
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
            next.officers.push(*specialist);
            next.officers.sort_unstable();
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
                place(&mut next, *unit, level, Some(price), &mut |_, _| {
                    Some(*position)
                })?;
            } else {
                if *rotated {
                    return Err(Unsettled::Refused("a default purchase cannot be rotated"));
                }
                place(&mut next, *unit, level, Some(price), placement)?;
            }
            // The position is where the formation's moves this round end, and
            // one that ends on a flank arrived there from the main half.
            let created = next.next_index.unit - 1;
            let formation = formation_mut(&mut next, created)?;
            formation.rotated = Some(*rotated).filter(|rotated| *rotated);
            formation.travelling = formation
                .position
                .filter(|position| Region::of(*position).is_flank())
                .map(|_| true);
        }
        Action::UpgradeUnit { index } => {
            let formation = formation_mut(&mut next, *index)?;
            let level = formation.level.unwrap_or(1);
            let max_level = crate::CompiledCatalog::with_current(|catalog| {
                catalog.unit_max_level(&formation.type_name)
            })
            .unwrap_or(crate::experience::MAX_LEVEL);
            if level >= max_level {
                return Err(Unsettled::Refused("upgrading a unit at the last level"));
            }
            if !formation.exp.is_some_and(Experience::is_full) {
                return Err(Unsettled::Refused(
                    "upgrading a unit whose experience bar is not full",
                ));
            }
            let unit =
                unit_id_from_type(&formation.type_name).ok_or(Unsettled::Unpriced("unit"))?;
            formation.level = Some(level + 1);
            formation.exp = Experience::at_level(0, &formation.type_name, level + 1);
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
            if usize::try_from(researched).unwrap_or(usize::MAX)
                >= crate::r#match::research_limit(unit)
            {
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
            let price = resolve_tower_strengthen_price(economy, tower_context, tower_idx, *level)?;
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
            let slots = economy.equipment_slots(&next.officers);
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
            if !held.movable(state) {
                return Err(Unsettled::Refused("moving a unit fixed in place"));
            }
            let formation = formation_mut(&mut next, *index)?;
            let left = Region::of(
                formation
                    .position
                    .ok_or(Unsettled::Missing("formation position"))?,
            );
            let arrived = Region::of(*position);
            formation.position = Some(*position);
            formation.rotated = Some(*rotated).filter(|rotated| *rotated);
            if left != arrived {
                formation.travelling = arrived.is_flank().then_some(true);
            }
        }
        Action::ReleaseCommanderSkill { index, id, target } => {
            release(economy, &mut next, *index, *id, target)?;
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
            let type_name =
                contraption_type_from_id(*contraption).ok_or(Unsettled::Unpriced("contraption"))?;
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
    economy: &Economy,
    tower_context: Option<(&crate::territory::Standard1v1Map, bool)>,
    tower_idx: usize,
    level: i32,
) -> Result<i32, Unsettled> {
    if let Some((map, red)) = tower_context {
        let structure = map
            .doc_structures(red)
            .get(tower_idx)
            .ok_or(Unsettled::Missing("tower"))?;
        return economy
            .tower_strengthen_for(&structure.structure_type, level)
            .ok_or(Unsettled::Unpriced("tower level"));
    }
    if let Some(map) = crate::territory::default_1v1_map() {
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
    economy: &Economy,
    next: &mut SideState,
    slot: i32,
    named: i32,
    target: &SkillTarget,
) -> Result<(), Unsettled> {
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
    let (is_redeploy, is_training, is_recovery) = crate::CompiledCatalog::with_current(|c| {
        (
            c.is_redeploy_skill(id),
            c.is_training_skill(id),
            c.is_recovery_skill(id),
        )
    });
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
        let max_level = crate::CompiledCatalog::with_current(|catalog| {
            catalog.unit_max_level(&formation.type_name)
        })
        .unwrap_or(crate::experience::MAX_LEVEL);
        // Training takes neither a formation at the last level nor one whose
        // bar is already full.
        if level >= max_level {
            return Err(Unsettled::Refused("training a unit at the last level"));
        }
        // A unit the experience table does not name has no bar to fill.
        let maximum = crate::experience::full(&formation.type_name, level)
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
            SkillTarget::Unit(index) => recover_formation(economy, next, *index)?,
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
    let order = next_battle_release_order(next, id, replaced_order);
    let normalized_target = normalize_release_target(id, target);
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
    next: &mut SideState,
    id: i32,
    replaced_order: Option<i32>,
) -> Option<i32> {
    if Release::is_deployment(id) {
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

fn normalize_release_target(id: i32, target: &SkillTarget) -> SkillTarget {
    match target {
        SkillTarget::Area(positions) => SkillTarget::Area(
            crate::compile::project_battle_skill_positions_by_id(id, positions),
        ),
        other => other.clone(),
    }
}

/// Takes one of the side's own formations away and pays back what it cost.
///
/// What it cost is the price paid for it, at the prices its officers made at
/// the time, plus one upgrade for every level above the first. What it wore
/// goes back into the stock, in time to be fitted again in the same round.
fn recover_formation(economy: &Economy, next: &mut SideState, index: i32) -> Result<(), Unsettled> {
    let purse = Purse::new(economy, &next.officers);
    let entry = next
        .units
        .iter_mut()
        .find(|unit| unit.index == index && !unit.recovered)
        .ok_or(Unsettled::Missing("unit"))?;
    let unit = unit_id_from_type(&entry.type_name).ok_or(Unsettled::Unpriced("unit"))?;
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
    economy: &Economy,
    next: &mut SideState,
    unit: i32,
    squads: i32,
    level: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(), Unsettled> {
    // Recovering one pays back the unit's own base price (0 for a reward-only
    // unpriced unit, matching replay snapshot serialization): the side never
    // bought it, so no officer discount ever applied to it.
    let price = economy.unit(unit).map_or(0, |row| row.supply);
    for _ in 0..squads {
        place(next, unit, level, Some(price), placement)?;
    }
    Ok(())
}

/// Puts one formation on the board under the next index.
fn place(
    next: &mut SideState,
    unit: i32,
    level: i32,
    value: Option<i32>,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(), Unsettled> {
    let (type_name, _) = unit_type_from_id(unit).ok_or(Unsettled::Unpriced("unit"))?;
    let (deployable, max_level) = crate::CompiledCatalog::with_current(|catalog| {
        let deployable = catalog
            .rules
            .units
            .get(&type_name)
            .is_some_and(|spec| spec.deployable);
        let max_level = catalog
            .unit_max_level(&type_name)
            .unwrap_or(crate::experience::MAX_LEVEL);
        (deployable, max_level)
    });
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
    let exp = Experience::at_level(0, &type_name, level);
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
        source: crate::layout::UnitSource::Joined,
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
    economy: &Economy,
    map: &crate::territory::Standard1v1Map,
    state: &SideState,
    actions: &[Action],
    red: bool,
    offers: Option<&Offers>,
) -> Result<SideState, Unsettled> {
    let mut placement = crate::landing::placement_on_map(map.clone(), red);
    let mut position = state.clone();
    for action in actions {
        check_place_on_map(map, red, &position, action)?;
        position =
            step_placing_on_map(economy, map, red, &position, action, offers, &mut placement)?;
    }
    Ok(position)
}

/// The position a round's decisions reach on the default 1v1 map.
///
/// # Errors
///
/// The same as [`deployed_on_map`].
pub fn deployed(
    economy: &Economy,
    state: &SideState,
    actions: &[Action],
    red: bool,
    offers: Option<&Offers>,
) -> Result<SideState, Unsettled> {
    if let Some(map) = crate::territory::default_1v1_map() {
        return deployed_on_map(economy, &map, state, actions, red, offers);
    }
    let mut placement = crate::landing::placement(red);
    let mut position = state.clone();
    for action in actions {
        check_place(&position, action)?;
        position = step_placing(economy, &position, action, offers, &mut placement)?;
    }
    Ok(position)
}

/// Checks native prerequisites when accepting a new operation. Historical
/// actions can still be evaluated by `step_placing` before normalization.
///
/// # Errors
/// Refuses research without its formation type and repeated research.
pub fn check_operation(state: &SideState, action: &Action) -> Result<(), Unsettled> {
    if let Action::UpgradeTechnology { unit, tech } = action {
        let (name, _) = unit_type_from_id(*unit).ok_or(Unsettled::Unpriced("unit"))?;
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
    map: &crate::territory::Standard1v1Map,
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
            let (type_name, _) = unit_type_from_id(*unit).ok_or(Unsettled::Unpriced("unit"))?;
            crate::landing::unit_fits_on_map(
                map,
                red,
                state,
                state.next_index.unit,
                &type_name,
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
            crate::landing::unit_fits_on_map(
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
            let type_name =
                contraption_type_from_id(*contraption).ok_or(Unsettled::Unpriced("contraption"))?;
            crate::landing::contraption_fits_on_map(map, red, state, &type_name, *position)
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
/// something, as the game does.
///
/// A move, and a purchase's move to where it ends up, is refused unless the
/// unit's footprint lies inside its target region and overlaps nothing
/// standing there except itself. A contraption is placed under the same test.
/// A purchase itself always lands wherever the main region is free, so its
/// place is the one it moves to. `landing` holds the board.
///
/// # Errors
///
/// [`Unsettled::Refused`] for a taken place, and [`Unsettled::Missing`] or
/// [`Unsettled::Unpriced`] for a formation or type the position cannot name.
pub fn check_place(state: &SideState, action: &Action) -> Result<(), Unsettled> {
    let free = match action {
        Action::BuyUnit {
            unit,
            position: Some(position),
            rotated,
            ..
        } => {
            let (type_name, _) = unit_type_from_id(*unit).ok_or(Unsettled::Unpriced("unit"))?;
            crate::landing::unit_fits(
                state,
                state.next_index.unit,
                &type_name,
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
            crate::landing::unit_fits(state, *index, &formation.type_name, *position, *rotated)
        }
        Action::ReleaseContraption {
            contraption,
            position,
        } => {
            let type_name =
                contraption_type_from_id(*contraption).ok_or(Unsettled::Unpriced("contraption"))?;
            crate::landing::contraption_fits(state, &type_name, *position)
        }
        _ => true,
    };
    if free {
        Ok(())
    } else {
        Err(Unsettled::Refused("placing where something already stands"))
    }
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
    economy: &Economy,
    state: &SideState,
    round: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    stream: Option<Stream>,
) -> Result<SideState, Unsettled> {
    open_round_with_spent(economy, state, round, placement, stream, &[], &mut |_| {})
}

/// Opens from a native snapshot, whose active slots have no release targets.
pub(crate) fn open_round_with_spent(
    economy: &Economy,
    state: &SideState,
    round: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    mut stream: Option<Stream>,
    spent: &[i32],
    granted: &mut dyn FnMut(&[i32]),
) -> Result<SideState, Unsettled> {
    let mut next = state.clone();
    reset(economy, &mut next, round, spent)?;
    for officer in state.officers.clone() {
        let Some(row) = economy.officer(officer) else {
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
                hand_out(economy, &mut next, unit, 1, level, placement)?;
                formation_mut(&mut next, index)?.source = crate::layout::UnitSource::Delivered;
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
    economy: &Economy,
    next: &mut SideState,
    officer: &crate::economy::Officer,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
    granted: &mut dyn FnMut(&[i32]),
) -> Result<(), Unsettled> {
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
                hand_out(economy, next, *unit, 1, *level, placement)?;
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
pub fn open_allowances(next: &mut SideState) {
    let delta: i32 = crate::CompiledCatalog::with_current(|catalog| {
        next.officers
            .iter()
            .map(|&officer| catalog.officer_shop_buy_count(officer))
            .sum()
    });
    next.shop.buys_remaining = (BUY_COUNT_PER_ROUND + delta).max(0);
    next.shop.unlocks_remaining = UNLOCK_COUNT_PER_ROUND;
    next.shop.contraptions_remaining = CONTRAPTION_RELEASES_PER_ROUND;
}

/// Resets what lasts one round, as `round` opens, and pays its income.
///
/// A panel slot spent in the previous round, by a release or as a deployment
/// skill, restarts at its skill's cooldown; every other counts down by one to
/// no lower than zero. The shop allows two purchases, one more for every
/// Extra Deployment card the side holds, and one unlock. Every energy tower
/// skill lasts one round, and one that defers part of its price is paid for
/// out of this round's income. The income is the map's schedule, the officers
/// the side holds, and the equipment its formations wear; standard 1v1 pays
/// nothing during a fight, so nothing else reaches the supply between rounds. A formation on the board was there last round, so
/// it is fixed unless [`crate::mobility::free`] frees it, except in round 1,
/// whose whole board arrived with the opening.
fn reset(
    economy: &Economy,
    next: &mut SideState,
    round: i32,
    spent: &[i32],
) -> Result<(), Unsettled> {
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
    open_allowances(next);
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
    let income =
        crate::ledger::round_income(economy, round, &next.officers, economy.round_supply());
    next.supply += income + worn - owed;
    next.energy_tower_skills.clear();
    next.units.retain(|unit| !unit.recovered);
    for entry in &mut next.units {
        entry.source = if round <= 1 {
            crate::layout::UnitSource::Joined
        } else {
            crate::layout::UnitSource::Legacy
        };
    }
    Ok(())
}

/// The position a side takes its opening decision from.
///
/// A standard 1v1 map unlocks no unit and hands out no commander skill before
/// the opening, so the position holds only what the header deals it: the map's
/// reactor core, which [`crate::opening::reactor_core`] reads, the dealt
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
    economy: &Economy,
    next: &mut SideState,
    team: i32,
    placement: &mut dyn FnMut(&SideState, &str) -> Option<Position>,
) -> Result<(), Unsettled> {
    let team = economy
        .advance_team(team)
        .ok_or(Unsettled::Unpriced("opening"))?;
    if team.kind != OpeningKind::Units {
        return Err(Unsettled::Refused(
            "an opening pairs a team of units with a specialist officer",
        ));
    }
    for unit in &team.units {
        unlock(next, *unit);
        hand_out(economy, next, *unit, 1, 1, placement)?;
    }
    Ok(())
}

/// Predicts the position a side opens `round + 1` with, from the position it
/// opened `round` with and the decisions it took there.
///
/// The decisions are stepped in order, and then the next round opens on the
/// result. What a fight changes in between is not applied, and neither is any
/// opening rule [`open_round`] does not hold yet; [`crate::coverage`] names
/// those fields rather than reading them from the recorded next position.
/// `red` names the side, because where the board lands a formation depends on
/// it, and `stream` is the side's own stream as `round + 1` opens.
///
/// # Errors
///
/// Returns [`Unsettled`] for the first decision, or the first delivery, this
/// build's tables cannot settle from the position it meets.
pub fn predict(
    economy: &Economy,
    round: i32,
    state: &SideState,
    actions: &[Action],
    red: bool,
    offers: Option<&Offers>,
    stream: Option<Stream>,
) -> Result<SideState, Unsettled> {
    let mut placement = crate::landing::placement(red);
    let mut position = deployed(economy, state, actions, red, offers)?;
    // Whatever else the fight does, it empties the travelling set: a
    // formation's crossing is over once the fight has run.
    for entry in &mut position.units {
        entry.travelling = None;
    }
    // Round zero has no fight. The team it chose arrives as round 1 opens,
    // and a position that picked a team of formations keeps no trace of which
    // one, so it is delivered from the decision here.
    if round == 0 {
        for action in actions {
            if let Action::ChooseAdvanceTeam { id, .. } = action {
                deliver_team(economy, &mut position, *id, &mut placement)?;
            }
        }
    }
    open_round(economy, &position, round + 1, &mut placement, stream)
}

/// The position a side opens `round + 1` with after a fight: the position
/// its decisions deployed, with what the fight decided written onto it, and
/// the next round opened on the result.
///
/// It is [`predict`] with the fight's result in: the travelling set emptied,
/// [`fought`] applied, and [`open_round`] as the round opens. `position` is
/// the deployed position the fight was fought from, and `fight` the fight
/// document's side for it.
///
/// # Errors
///
/// Returns [`Unsettled`] when the fight names what the position does not
/// hold, or the next round's opening cannot be settled.
pub fn settle(
    economy: &Economy,
    round: i32,
    position: &SideState,
    layout: &crate::layout::Side,
    outcome: &crate::fight::OutcomeSide,
    red: bool,
    stream: Option<Stream>,
) -> Result<SideState, Unsettled> {
    let mut position = fought(position, layout, outcome)?;
    for entry in &mut position.units {
        entry.travelling = None;
    }
    let mut placement = crate::landing::placement(red);
    open_round(economy, &position, round + 1, &mut placement, stream)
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
    position: &SideState,
    layout: &crate::layout::Side,
    outcome: &crate::fight::OutcomeSide,
) -> Result<SideState, Unsettled> {
    let mut next = position.clone();
    next.reactor_core -= outcome.core_damage;
    apply_unit_outcomes(&mut next, layout, outcome)?;
    retain_contraptions(&mut next, layout, outcome)?;
    apply_battle_skill_outcomes(&mut next, layout, outcome)?;
    Ok(next)
}

fn apply_unit_outcomes(
    next: &mut SideState,
    layout: &crate::layout::Side,
    outcome: &crate::fight::OutcomeSide,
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
        entry.exp = Experience::at_level(final_exp, &entry.type_name, entry.level.unwrap_or(1));
    }
    Ok(())
}

fn retain_contraptions(
    next: &mut SideState,
    layout: &crate::layout::Side,
    outcome: &crate::fight::OutcomeSide,
) -> Result<(), Unsettled> {
    use crate::fight::ShieldSource;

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
    next: &mut SideState,
    layout: &crate::layout::Side,
    outcome: &crate::fight::OutcomeSide,
) -> Result<(), Unsettled> {
    use crate::fight::ShieldSource;
    use crate::layout::{BattleSkillEntry, OilArea, Standing};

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
        let slot_name = crate::catalog::battle_skill_type_from_id(slot.id);
        let mut remaining = Vec::new();
        for object in std::mem::take(&mut slot.standing) {
            let at = standing
                .iter()
                .position(|(_, item)| {
                    slot_name.as_deref() == Some(item.type_name.as_str()) && item.standing == object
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
        let name = crate::catalog::battle_skill_type_from_id(slot.id);
        if name.as_deref() != Some(release.type_name.as_str()) {
            return Err(Unsettled::Missing("release of the fight"));
        }
        let (is_shield, is_oil) = crate::CompiledCatalog::with_current(|catalog| {
            (
                catalog.is_standing_shield_skill(slot.id),
                catalog.is_standing_oil_skill(slot.id),
            )
        });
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
    use super::{EXTRA_DEPLOYMENT_CARD, Stream, Unsettled, step_placing};
    use crate::economy::Economy;
    use crate::layout::{Experience, Position};
    use crate::r#match::{
        Action, Offers, PanelSkill, ReinforceChoice, Release, SideState, SkillTarget, StateUnit,
    };

    /// [`super::step`] without a reinforcement deal.
    fn step(economy: &Economy, state: &SideState, action: &Action) -> Result<SideState, Unsettled> {
        super::step(economy, state, action, None)
    }

    /// Steps `actions` in order from `state` in an ordinary round, landing
    /// whatever a decision hands out at the main region's centre.
    /// A position that can pay for what a test asks of it.
    ///
    /// A decision is refused when it spends supply the side does not hold,
    /// buys past the round's allowance or buys a type the shop has not
    /// unlocked, so a test about anything else starts from a side that can
    /// afford what it asks for and has unlocked every type this build sells.
    fn solvent() -> SideState {
        SideState {
            supply: 100_000,
            unlocked_units: (1..=31).chain([2002]).collect(),
            shop: crate::r#match::Allowances {
                buys_remaining: 99,
                unlocks_remaining: 99,
                contraptions_remaining: 99,
            },
            ..SideState::default()
        }
    }

    fn fold(
        economy: &Economy,
        state: &SideState,
        actions: &[Action],
    ) -> Result<SideState, Unsettled> {
        let mut state = state.clone();
        let offers = if let Some(Action::ChooseReinforceItem { id, .. }) = actions.first() {
            state.reinforce_choice = Some(Offers::UNANSWERED);
            Some(Offers {
                dealt: id.card().into_iter().collect(),
                refund: economy.reinforce_decline(),
            })
        } else {
            None
        };
        actions.iter().try_fold(state, |position, action| {
            step_placing(economy, &position, action, offers.as_ref(), &mut |_, _| {
                Some(Position { x: 0, y: -160 })
            })
        })
    }

    /// The indices of the formations `state` holds travelling.
    fn travelling(state: &SideState) -> Vec<i32> {
        state
            .units
            .iter()
            .filter(|entry| entry.travelling == Some(true))
            .map(|entry| entry.index)
            .collect()
    }

    /// A side holding the given formations and nothing else.
    fn side_holding(placed: &[(i32, Position)]) -> SideState {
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
                    exp: Experience::at_level(0, "marksman", 1),
                    rotated: None,
                    equipments: Vec::new(),
                    travelling: None,
                    source: crate::layout::UnitSource::Joined,
                    recovered: false,
                    value: None,
                })
                .collect(),
            ..solvent()
        }
    }

    /// The position [`fought_fixture`]'s fight is blue's projection of.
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
            source: crate::layout::UnitSource::Joined,
            recovered: false,
            value: None,
        };
        let contraption = |type_name: &str, index, x| crate::layout::ContraptionPlacement {
            type_name: type_name.into(),
            index,
            position: Position { x, y: -95 },
        };
        let shield = |x| crate::layout::Standing::Shield {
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
                    standing: vec![crate::layout::Standing::Oil(crate::layout::OilArea {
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

    /// A fight whose blue side carries every kind of result, and the position
    /// blue deployed that it was fought from.
    fn fought_fixture() -> (crate::layout::Side, crate::fight::OutcomeSide, SideState) {
        let fight = crate::fight::parse_yaml(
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
        // The fixture is what the position projects to.
        assert_eq!(
            crate::project::project_side(&position, crate::Team::Blue, "blue").unwrap(),
            *crate::fight::project(&fight).blue().unwrap()
        );
        (fight.blue().unwrap().clone(), fight.outcome.blue, position)
    }

    /// Each field a fight decides is written back onto the position it was
    /// fought from.
    #[test]
    fn a_fight_writes_what_it_decided_onto_its_position() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let (layout_side, outcome_side, position) = fought_fixture();
        let next = super::fought(&position, &layout_side, &outcome_side).unwrap();
        assert_eq!(next.reactor_core, 2963);
        let exp: Vec<Option<(i32, i32)>> = next
            .units
            .iter()
            .map(|entry| entry.exp.map(|exp| (exp.current, exp.maximum)))
            .collect();
        assert_eq!(exp, [Some((170, 650)), Some((40, 750)), Some((0, 750))]);
        let kept: Vec<i32> = next.contraptions.iter().map(|entry| entry.index).collect();
        assert_eq!(kept, [1]);
        // The destroyed shield is gone, the airdrop joins what stands, and the
        // oil in its last round gives way to this round's.
        let shield = |x| crate::layout::Standing::Shield {
            position: Position { x, y: -150 },
        };
        assert_eq!(next.battle_skills[0].standing, [shield(0), shield(150)]);
        let [crate::layout::Standing::Oil(oil)] = &next.battle_skills[1].standing[..] else {
            panic!("{:?}", next.battle_skills[1].standing)
        };
        assert_eq!(oil.control_points[0], Position { x: -30, y: 150 });
        assert_eq!(oil.grid_rows.keys().copied().collect::<Vec<_>>(), [2, 3, 4]);
    }

    /// A fight is read back onto the position it was fought from, and one
    /// that states what the position does not hold is refused.
    #[test]
    fn a_fight_of_another_position_is_refused() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let (layout_side, outcome_side, mut position) = fought_fixture();
        position.units.pop();
        assert_eq!(
            super::fought(&position, &layout_side, &outcome_side),
            Err(Unsettled::Missing("formation of the fight"))
        );
        let (layout_side, outcome_side, mut position) = fought_fixture();
        position.battle_skills[0].standing.pop();
        assert_eq!(
            super::fought(&position, &layout_side, &outcome_side),
            Err(Unsettled::Missing("standing object of the fight"))
        );
        let (layout_side, outcome_side, mut position) = fought_fixture();
        position.battle_skills[1].release = None;
        assert_eq!(
            super::fought(&position, &layout_side, &outcome_side),
            Err(Unsettled::Missing("release of the fight"))
        );
    }

    /// A round lets a side release eight contraptions, and refuses a ninth.
    #[test]
    fn a_round_releases_eight_contraptions() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let opened = super::open_round(economy, &solvent(), 3, &mut |_, _| None, None).unwrap();
        assert_eq!(opened.shop.contraptions_remaining, 8);
        let shield = |x| Action::ReleaseContraption {
            contraption: 10_001,
            position: Position { x, y: -100 },
        };
        let eight: Vec<_> = (0..8).map(|at| shield(at * 20)).collect();
        let released = fold(economy, &opened, &eight).unwrap();
        assert_eq!(released.shop.contraptions_remaining, 0);
        assert!(matches!(
            step_placing(economy, &released, &shield(200), None, &mut |_, _| None),
            Err(Unsettled::Refused(_))
        ));
    }

    #[test]
    fn purchase_level_is_derived_from_the_current_shop() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = solvent();
        let buy = Action::BuyUnit {
            unit: 1,
            position: Some(Position { x: 0, y: -160 }),
            rotated: false,
        };
        let low = step(economy, &state, &buy).unwrap();
        let mut elite = state.clone();
        elite.energy_tower_skills.push(4);
        let high = step(economy, &elite, &buy).unwrap();
        assert_eq!(low.units[0].level, None);
        assert_eq!(high.units[0].level, Some(2));
        assert_eq!(
            low.supply - high.supply,
            economy.unit(1).unwrap().upgrade_supply
        );
    }

    /// Native `GetSupply` uses `CardData`'s level price; Subsidized Crawler's
    /// upgrade discount is used only by `GetUpgradeSupply`. Both shop-level
    /// sources charge 150 for a level-2 Crawler, while a later upgrade is free.
    #[test]
    fn a_purchase_does_not_use_formation_upgrade_discounts() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let buy = Action::BuyUnit {
            unit: 10,
            position: Some(Position { x: 0, y: -160 }),
            rotated: false,
        };
        for (officers, energy_tower_skills) in
            [(vec![31_001, 20_032], vec![]), (vec![31_001], vec![4])]
        {
            let state = SideState {
                energy_tower_skills,
                officers,
                ..solvent()
            };
            let bought = step(economy, &state, &buy).unwrap();
            assert_eq!(state.supply - bought.supply, 150);
            assert_eq!(bought.units[0].value, Some(100));
        }
        let state = SideState {
            officers: vec![31_001],
            ..solvent()
        };
        let bought = step(
            economy,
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
            step(economy, &bought, &upgrade),
            Err(Unsettled::Refused(_))
        ));
        let mut earned = bought.clone();
        earned.units[0].exp = Some(Experience {
            current: 450,
            ..bar
        });
        let upgraded = step(economy, &earned, &upgrade).unwrap();
        assert_eq!(bought.supply, upgraded.supply);
        assert_eq!(upgraded.units[0].level, Some(2));
    }

    /// Two Enhancement Modules on one formation both take their 100 off its
    /// level price, and the price stops at zero rather than paying back.
    #[test]
    fn two_enhancement_modules_both_take_off_an_upgrade() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let paid = |modules: usize| {
            let mut state = side_holding(&[(0, Position { x: 0, y: -160 })]);
            state.units[0].type_name = "fortress".into();
            let maximum = crate::experience::full("fortress", 1).unwrap();
            state.units[0].exp = Some(Experience {
                current: maximum,
                maximum,
            });
            state.units[0].equipments = vec![13_030_004; modules];
            let before = state.supply;
            let next = step_placing(
                economy,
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

    /// A repeatable officer card stacks rather than replacing itself.
    ///
    /// `20022` may be taken again, and one side in the local set holds three
    /// copies of it. Deduplicating the officer list would hide that, so the
    /// list is a multiset and this pins it without needing a replay.
    #[test]
    fn a_repeatable_officer_card_stacks() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            officers: vec![20022],
            ..solvent()
        };
        let taken = Action::ChooseReinforceItem {
            index: 0,
            id: ReinforceChoice::Card(20022),
        };
        let next = fold(economy, &state, std::slice::from_ref(&taken)).unwrap();
        let opened = super::open_round(economy, &next, 4, &mut |_, _| None, None).unwrap();
        assert_eq!(opened.reinforce_choice, None);
        let next = fold(economy, &opened, &[taken]).unwrap();
        assert_eq!(next.officers, vec![20022, 20022, 20022]);
    }

    /// A decline pays what the round says it does: the ordinary figure, a unit
    /// round's own, or, when the caller cannot say, nothing it would guess.
    #[test]
    fn a_decline_pays_the_round_figure() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            reinforce_choice: Some(Offers::UNANSWERED),
            ..SideState::default()
        };
        let ordinary = crate::reinforcement::decline_supply(economy, 1, 3).unwrap();
        let unit = crate::reinforcement::decline_supply(economy, 1, 8).unwrap();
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
            let next = super::step(economy, &state, &choice, Some(&offers)).unwrap();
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
                    super::step(economy, position, action, deal),
                    Err(Unsettled::Refused(_))
                ));
            }
        }
    }

    /// Declining is the same decision, and it hands out nothing.
    ///
    /// The two answers share one action, so the only thing separating them is
    /// the refund rather than a card ID. A decline falling through would
    /// look up a card that does not exist.
    #[test]
    fn a_declined_offer_hands_out_nothing() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState::default();
        let declined = [Action::ChooseReinforceItem {
            index: 0,
            id: crate::r#match::ReinforceChoice::Refund(50),
        }];
        let next = fold(economy, &state, &declined).unwrap();
        // A decline pays supply back, which is all it hands out.
        assert_eq!(
            SideState {
                supply: state.supply,
                reinforce_choice: None,
                ..next
            },
            state
        );
    }

    /// A card taken and not fitted stays in the side's stock.
    #[test]
    fn an_unfitted_card_stays_in_stock() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let taken = [Action::ChooseReinforceItem {
            index: 0,
            id: crate::r#match::ReinforceChoice::Card(13_030_001),
        }];
        let next = fold(economy, &solvent(), &taken).unwrap();
        assert_eq!(next.equipments, vec![13_030_001]);
    }

    /// Fitting the card taken in the same round leaves the stock where it was.
    ///
    /// This is the only shape the tracked replays exercise, and it is the one
    /// that hides a missing term: a grant and a fit that cancel look the same
    /// as neither being applied.
    #[test]
    fn taking_and_fitting_in_one_round_leaves_the_stock_alone() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let taken = [
            Action::ChooseReinforceItem {
                index: 0,
                id: crate::r#match::ReinforceChoice::Card(13_030_001),
            },
            Action::UseEquipment {
                equipment: 13_030_001,
                index: 4,
            },
        ];
        let state = side_holding(&[(4, Position { x: 0, y: -160 })]);
        let next = fold(economy, &state, &taken).unwrap();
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

    /// A slot the round spent restarts at its skill's cooldown, however it was
    /// spent; every other counts down, and none goes below zero.
    #[test]
    fn an_opening_restarts_spent_slots_and_counts_the_rest_down() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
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
        let opened = super::open_round(economy, &state, 4, &mut |_, _| None, None).unwrap();
        let restart = |id| economy.cooldown(id).unwrap().spent;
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

    /// Skills added by a reinforcement card start at their `initial_cooldown`,
    /// and an unspent initial cooldown counts down to zero when the next round
    /// opens.
    #[test]
    fn a_newly_added_skill_starts_at_its_initial_cooldown() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        for (skill_id, expected_initial) in [(300_001, 0), (300_004, 1), (300_005, 1), (300_006, 1)]
        {
            let state = solvent();
            let taken = Action::ChooseReinforceItem {
                index: 0,
                id: ReinforceChoice::Card(skill_id),
            };
            let next = fold(economy, &state, &[taken]).unwrap();
            assert_eq!(
                next.battle_skills,
                vec![slot(0, skill_id, expected_initial)]
            );

            let opened = super::open_round(economy, &next, 5, &mut |_, _| None, None).unwrap();
            assert_eq!(opened.battle_skills, vec![slot(0, skill_id, 0)]);
        }
    }

    /// The shop refills to two purchases and one unlock, plus one purchase for
    /// every Extra Deployment card held, and energy tower skills lapse.
    #[test]
    fn an_opening_refills_the_shop_and_lapses_tower_skills() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            unlocked_units: Vec::new(),
            shop: crate::r#match::Allowances {
                buys_remaining: 0,
                unlocks_remaining: 0,
                contraptions_remaining: 0,
            },
            energy_tower_skills: vec![1],
            officers: vec![EXTRA_DEPLOYMENT_CARD, EXTRA_DEPLOYMENT_CARD],
            ..SideState::default()
        };
        let opened = super::open_round(economy, &state, 4, &mut |_, _| None, None).unwrap();
        assert_eq!(
            (opened.shop.buys_remaining, opened.shop.unlocks_remaining),
            (4, 1)
        );
        assert_eq!(opened.energy_tower_skills, [] as [i32; 0]);
    }

    /// What was on the board last round is fixed, unless something frees it;
    /// round 1's whole board arrived with the opening.
    #[test]
    fn an_opening_fixes_the_board_unless_something_frees_it() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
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
            source: crate::layout::UnitSource::Joined,
            recovered: false,
            value: Some(100),
        };
        let mut units = vec![formation(0), formation(1)];
        units[1].equipments = vec![crate::mobility::DEPLOYMENT_MODULE];
        let state = SideState {
            units,
            ..SideState::default()
        };
        let movable = |round| {
            super::open_round(economy, &state, round, &mut |_, _| None, None)
                .unwrap()
                .units
                .iter()
                .map(|entry| entry.movable(&state))
                .collect::<Vec<_>>()
        };
        assert_eq!(movable(1), [true, true]);
        assert_eq!(movable(2), [false, true]);
        let inherited = super::open_round(economy, &state, 2, &mut |_, _| None, None).unwrap();
        assert!(
            inherited
                .units
                .iter()
                .all(|unit| unit.source == crate::layout::UnitSource::Legacy)
        );
        assert!(
            !yaml_serde::to_string(&inherited)
                .unwrap()
                .contains("source:")
        );
    }

    /// Opening source tags replace movement flags and survive a document round trip.
    #[test]
    fn opening_sources_survive_serialization_and_preserve_movement() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            officers: vec![20_029], // Marksman Specialist delivers in round 2.
            next_index: crate::r#match::NextIndex {
                unit: 1,
                ..Default::default()
            },
            ..side_holding(&[(0, Position { x: 0, y: -160 })])
        };
        let opened = |round| {
            super::open_round(
                economy,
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
        let first_yaml = yaml_serde::to_string(&first).unwrap();
        assert_eq!(first_yaml.matches("source: joined").count(), 1);
        assert!(!first_yaml.contains("movable"));
        assert!(!first_yaml.contains("redeployed"));
        let first_read: SideState = yaml_serde::from_str(&first_yaml).unwrap();
        assert_eq!(first_read.units, first.units);
        assert!(step(economy, &first_read, &shift(0)).is_ok());

        let second = opened(2);
        assert_eq!(second.units.len(), 2);
        let second_yaml = yaml_serde::to_string(&second).unwrap();
        assert!(!second_yaml.contains("source: legacy"));
        assert!(!second_yaml.contains("source: joined"));
        assert_eq!(second_yaml.matches("source: delivered").count(), 1);
        assert!(!second_yaml.contains("movable"));
        let second_read: SideState = yaml_serde::from_str(&second_yaml).unwrap();
        assert_eq!(second_read.units, second.units);
        assert!(step(economy, &second_read, &shift(0)).is_err());
        assert!(step(economy, &second_read, &shift(1)).is_ok());
        let third = super::open_round(economy, &second_read, 3, &mut |_, _| None, None).unwrap();
        assert!(
            third
                .units
                .iter()
                .all(|entry| entry.source == crate::layout::UnitSource::Legacy)
        );
        assert!(!yaml_serde::to_string(&third).unwrap().contains("source:"));
        assert!(step(economy, &third, &shift(1)).is_err());
    }

    /// The opening pays the map's schedule, the officers' income and what
    /// worn equipment pays, less what a Rapid Supply activated in the previous
    /// round still owes.
    #[test]
    fn an_opening_pays_the_income_less_what_rapid_supply_owes() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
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
            source: crate::layout::UnitSource::Joined,
            recovered: false,
            value: Some(100),
        };
        let mut units = vec![worn(0), worn(1)];
        // Command Core pays 50 a round to the side wearing it.
        units[0].equipments = vec![13_030_010];
        units[1].equipments = vec![13_030_010];
        let state = SideState {
            supply: 10,
            // Supply Specialist adds 50 a round.
            officers: vec![10002],
            units,
            // Rapid Supply and one skill that owes nothing.
            energy_tower_skills: vec![1, 3],
            ..SideState::default()
        };
        let opened = super::open_round(economy, &state, 3, &mut |_, _| None, None).unwrap();
        // Round 3 of the shared schedule pays 200 + 2 × 200.
        assert_eq!(opened.supply, 10 + 600 + 50 + 2 * 50 - 300);
        assert_eq!(opened.energy_tower_skills, [] as [i32; 0]);
    }

    /// Round zero opens round 1 on the chosen team: its unit types join the
    /// shop, its formations land at level 1 in the team's order, and both
    /// halves of the opening move the map's reactor core.
    #[test]
    fn round_zero_opens_round_one_on_the_chosen_team() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let before = super::before_opening(4500, Vec::new());
        let choice = Action::ChooseAdvanceTeam {
            index: 2,
            id: 9891,
            specialist: 10002,
        };
        let opened = super::predict(economy, 0, &before, &[choice], true, None, None).unwrap();
        assert_eq!(opened.reactor_core, 4500 - 300 - 600);
        assert_eq!(opened.unlocked_units, [10, 24]);
        assert_eq!(opened.next_index.unit, 5);
        assert_eq!(opened.officers, [10002]);
        let team: Vec<_> = opened
            .units
            .iter()
            .map(|entry| {
                (
                    entry.type_name.as_str(),
                    entry.level,
                    entry.movable(&opened),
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

    /// The fight empties the travelling set whatever else it does, so a
    /// prediction carries no crossing into the next round.
    #[test]
    fn a_prediction_carries_no_crossing_into_the_next_round() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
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
            source: crate::layout::UnitSource::Joined,
            recovered: false,
            value: Some(100),
        });
        let predicted = super::predict(economy, 3, &state, &[], false, None, None).unwrap();
        assert_eq!(predicted.units[0].travelling, None);
    }

    /// An officer delivers in its own round, not when it arrives.
    ///
    /// Missile Specialist `10011` puts `300016` on the panel as round 3 opens.
    #[test]
    fn an_officer_delivers_on_its_own_schedule() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            officers: vec![10011],
            ..SideState::default()
        };
        let panel = |round| {
            super::open_round(economy, &state, round, &mut |_, _| None, None)
                .unwrap()
                .battle_skills
                .iter()
                .map(|skill| skill.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(panel(2), [] as [i32; 0]);
        assert_eq!(panel(3), vec![300_016]);
    }

    /// An officer that lists no round hands out as it is taken, in time to
    /// fit what it handed out in the same round.
    #[test]
    fn an_officer_with_no_round_hands_out_as_it_is_taken() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            supply: 1_000,
            ..side_holding(&[(0, Position { x: 0, y: -160 })])
        };
        let taken = [
            Action::ChooseReinforceItem {
                index: 0,
                id: crate::r#match::ReinforceChoice::Card(10_524),
            },
            Action::UseEquipment {
                equipment: 13_030_521,
                index: 0,
            },
        ];
        let next = fold(economy, &state, &taken).unwrap();
        assert_eq!(next.officers, vec![10_524]);
        assert_eq!(next.equipments, vec![13_030_521; 2]);
        assert_eq!(next.worn_equipment(0), [13_030_521]);
    }

    /// Secondary Equipment Expert hands out one of its four items a round,
    /// drawn from the side's own stream: `长期素食导致无法演奏`'s side, seed
    /// 846184650, was handed Small Amplifying Core as round 1 opened and
    /// Secondary Fire Control System as round 2 did.
    #[test]
    fn an_officer_that_draws_hands_out_one_item_from_the_side_stream() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            officers: vec![10_015],
            ..SideState::default()
        };
        let mut stream = Stream::seeded(846_184_650);
        let handed = |stream: Stream, round| {
            super::open_round(economy, &state, round, &mut |_, _| None, Some(stream))
                .unwrap()
                .equipments
        };
        assert_eq!(handed(stream, 1), vec![13_030_009]);
        assert_eq!(super::player_draws(economy, &state.officers, 1), 1);
        stream.skip(1);
        assert_eq!(handed(stream, 2), vec![13_030_522]);
        let first = super::open_round(
            economy,
            &state,
            1,
            &mut |_, _| None,
            Some(Stream::seeded(846_184_650)),
        )
        .unwrap();
        let yaml = yaml_serde::to_string(&first).unwrap();
        let checkpoint: SideState = yaml_serde::from_str(&yaml).unwrap();
        let continued = Stream::from_state(checkpoint.random_state).unwrap();
        let second =
            super::open_round(economy, &checkpoint, 2, &mut |_, _| None, Some(continued)).unwrap();
        assert_eq!(second.equipments, vec![13_030_009, 13_030_522]);
        stream.skip(1);
        assert_eq!(second.random_state, stream.state());
        assert!(super::open_round(economy, &state, 1, &mut |_, _| None, None).is_err());
    }

    /// Fitting one of several copies takes exactly one out.
    #[test]
    fn fitting_takes_one_copy_out_of_a_stack() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            equipments: vec![13_030_521; 3],
            ..side_holding(&[(0, Position { x: 0, y: -160 })])
        };
        let actions = [Action::UseEquipment {
            equipment: 13_030_521,
            index: 0,
        }];
        let next = fold(economy, &state, &actions).unwrap();
        assert_eq!(next.equipments, [13_030_521; 2]);
        assert_eq!(next.units[0].equipments, [13_030_521]);
    }

    /// Recovering a formation hands back what it wore, in time to re-fit it.
    ///
    /// Round 5 of `[你是蓬莱花仙]VS[crower]` is this shape: blue takes an
    /// Upgrade Kit, fits it to formation 5, upgrades that formation, recovers
    /// it with Field Recovery, and fits the same item to formation 7. Without
    /// the return the second fit has nothing to take.
    #[test]
    fn recovering_a_formation_returns_what_it_wore() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            battle_skills: vec![crate::r#match::PanelSkill {
                index: 0,
                id: 900_001,
                cooldown: 0,
                standing: Vec::new(),
                release: None,
            }],
            units: vec![crate::r#match::StateUnit {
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
                source: crate::layout::UnitSource::Joined,
                recovered: false,
                value: Some(100),
            }],
            ..SideState::default()
        };
        let mut state = state;
        state
            .units
            .extend(side_holding(&[(7, Position { x: 0, y: -160 })]).units);
        let recovered = [Action::ReleaseCommanderSkill {
            index: 0,
            id: 900_001,
            target: crate::r#match::SkillTarget::Unit(5),
        }];
        assert_eq!(
            fold(economy, &state, &recovered).unwrap().equipments,
            vec![13_030_004]
        );
        let refitted = [
            Action::ReleaseCommanderSkill {
                index: 0,
                id: 900_001,
                target: crate::r#match::SkillTarget::Unit(5),
            },
            Action::UseEquipment {
                equipment: 13_030_004,
                index: 7,
            },
        ];
        let next = fold(economy, &state, &refitted).unwrap();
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

    /// A fit with nothing to take is refused rather than clamped away.
    ///
    /// An empty stock is where a balanced round and an impossible one both end,
    /// so a fit that found nothing has to stop the round rather than leave a
    /// position that compares equal to a recorded one.
    #[test]
    fn a_fit_with_nothing_in_stock_is_refused() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let fitted = Action::UseEquipment {
            equipment: 13_030_004,
            index: 0,
        };
        let state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        assert_eq!(
            step(economy, &state, &fitted),
            Err(Unsettled::Missing("equipment"))
        );
    }

    /// A blueprint or an energy tower skill already active is not activated
    /// again: the game answers `RepeatAction`, where stepping it would pay a
    /// second Rapid Resupply or put a second skill on the panel.
    #[test]
    fn an_active_item_is_not_activated_again() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        for activated in [
            Action::ActiveEnergyTowerSkill { skill: 1 },
            Action::ActiveBlueprint { id: 2 },
        ] {
            let once = step(economy, &solvent(), &activated).unwrap();
            assert!(
                matches!(step(economy, &once, &activated), Err(Unsettled::Refused(_))),
                "{activated:?}"
            );
        }
    }

    /// A chain's second level follows its first, and the first is not taken
    /// again once the second has replaced it.
    #[test]
    fn a_chain_is_activated_in_order() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let first = Action::ActiveBlueprint { id: 4 };
        let second = Action::ActiveBlueprint { id: 401 };
        assert!(matches!(
            step(economy, &solvent(), &second),
            Err(Unsettled::Refused(_))
        ));
        let started = step(economy, &solvent(), &first).unwrap();
        let replaced = step(economy, &started, &second).unwrap();
        assert!(matches!(
            step(economy, &replaced, &first),
            Err(Unsettled::Refused(_))
        ));
    }

    /// A type the shop has unlocked is not unlocked again, where stepping it
    /// would pay the unlock and spend the round's allowance a second time.
    #[test]
    fn an_unlocked_unit_is_not_unlocked_again() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let unlocked = Action::UnlockUnit { unit: 2 };
        assert!(matches!(
            step(economy, &solvent(), &unlocked),
            Err(Unsettled::Refused(_))
        ));
    }

    /// A release is the only decision that moves the contraption allocator.
    ///
    /// The fight consumes a contraption, but the index it took is never handed
    /// out again, which is what makes the allocator a decision's to settle
    /// rather than a maximum over whatever survived.
    #[test]
    fn releasing_a_contraption_advances_its_allocator() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            next_index: crate::r#match::NextIndex {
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
                position: crate::layout::Position { x: 10, y: 10 },
            },
        ];
        assert_eq!(
            fold(economy, &state, &released)
                .unwrap()
                .next_index
                .contraption,
            5
        );
    }

    /// A purchase prices the unit, takes a slot and files it under the next
    /// index.
    #[test]
    fn a_purchase_files_the_formation_it_creates() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            supply: 1000,
            unlocked_units: vec![9],
            shop: crate::r#match::Allowances {
                buys_remaining: 2,
                unlocks_remaining: 1,
                contraptions_remaining: 8,
            },
            next_index: crate::r#match::NextIndex {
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
        let next = step(economy, &state, &bought).unwrap();
        assert_eq!(next.next_index.unit, 8);
        assert_eq!(next.shop.buys_remaining, 1);
        assert_eq!(next.units.len(), 1);
        let placed = &next.units[0];
        assert_eq!(placed.index, 7);
        assert_eq!(placed.position, Some(Position { x: 0, y: -160 }));
        // What it is worth to recover is what this side paid for it.
        assert_eq!(placed.value, Some(state.supply - next.supply));
    }

    /// Upgrading a formation starts its new rank with no experience.
    ///
    /// The recorded decision carries an `expRecord` for its undo, which is the
    /// clue: the experience it saves is the experience the upgrade discards.
    #[test]
    fn an_upgrade_clears_the_experience_it_replaces() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        state.supply = 1000;
        state.units[0].exp = Some(Experience {
            current: 650,
            maximum: 650,
        });
        let next = step(economy, &state, &Action::UpgradeUnit { index: 0 }).unwrap();
        assert_eq!(next.units[0].level, Some(2));
        assert_eq!(next.units[0].exp, Experience::at_level(0, "marksman", 2));
        assert!(next.supply < state.supply);
        assert!(matches!(
            step(economy, &next, &Action::UpgradeUnit { index: 0 }),
            Err(Unsettled::Refused(_))
        ));
    }

    /// A formation partway along its bar does not buy its next level.
    #[test]
    fn an_upgrade_waits_for_a_full_bar() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        state.supply = 1000;
        state.units[0].exp = Some(Experience {
            current: 157,
            maximum: 650,
        });
        assert!(matches!(
            step(economy, &state, &Action::UpgradeUnit { index: 0 }),
            Err(Unsettled::Refused(_))
        ));
    }

    /// A card that hands out squads also puts their unit in the shop.
    ///
    /// The squads take the next indices as the card is taken, which is what
    /// every later purchase of the round is counted from.
    #[test]
    fn a_squad_card_unlocks_its_unit_and_takes_its_indices() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState {
            supply: 1000,
            reinforce_choice: Some(Offers::UNANSWERED),
            next_index: crate::r#match::NextIndex {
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
        let reinforcement = economy.unit_reinforcement(card).expect("a squad card");
        let taken = Action::ChooseReinforceItem {
            index: 0,
            id: crate::r#match::ReinforceChoice::Card(card),
        };
        // Where a squad lands is the board's to decide, so the plain step
        // stops at the position and names why.
        assert_eq!(
            super::step(economy, &state, &taken, Some(&offers)),
            Err(crate::transition::Unsettled::GrantedPosition)
        );
        let mut placed = vec![Position { x: 0, y: -160 }, Position { x: -20, y: -160 }];
        placed.reverse();
        let next =
            crate::transition::step_placing(economy, &state, &taken, Some(&offers), &mut |_, _| {
                placed.pop()
            })
            .unwrap();
        assert_eq!(next.next_index.unit, 4 + reinforcement.squads);
        assert_eq!(next.unlocked_units, vec![reinforcement.unit]);
        assert_eq!(next.units.len(), 2);
        assert_eq!(next.units[0].index, 4);
        assert_eq!(next.units[1].index, 5);
    }

    /// An opening of formations delivers nothing at the moment it is chosen.
    ///
    /// Its squads arrive when the first deployment round opens, which is not a
    /// decision. What the choice does settle is the reactor core, and both
    /// halves of it price that: round 0 of `[你是蓬莱花仙]VS[crower]` takes team
    /// `9890` with specialist `20005` and moves the core by `100`, which is the
    /// team's own `100` and the specialist's `0`.
    #[test]
    fn an_opening_settles_the_core_and_delivers_nothing() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = SideState::default();
        let chosen = Action::ChooseAdvanceTeam {
            index: 2,
            id: 9890,
            specialist: 20005,
        };
        let next = step(economy, &state, &chosen).unwrap();
        assert_eq!(next.reactor_core, 100);
        assert_eq!(next.units.as_slice(), []);
        assert_eq!(next.next_index.unit, 0);
        assert_eq!(next.officers, vec![20005]);
    }

    /// An opening is a team of units and a specialist officer, and a decision
    /// pairing anything else is refused rather than settled.
    #[test]
    fn an_opening_pairs_a_team_with_a_specialist() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        for (id, specialist) in [(20005, 9890), (9890, 9891), (20005, 20032)] {
            let chosen = Action::ChooseAdvanceTeam {
                index: 0,
                id,
                specialist,
            };
            assert_eq!(
                step(economy, &SideState::default(), &chosen),
                Err(Unsettled::Refused(
                    "an opening pairs a team of units with a specialist officer"
                )),
                "{id} with {specialist}"
            );
        }
    }

    /// The specialist half prices the core as well as the team half.
    #[test]
    fn both_halves_of_an_opening_price_the_core() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let chosen = Action::ChooseAdvanceTeam {
            index: 0,
            id: 9890,
            specialist: 20032,
        };
        let next = step(economy, &SideState::default(), &chosen).unwrap();
        assert_eq!(next.reactor_core, 600);
    }

    /// A release names its slot and the skill in it, and a slot holding another
    /// skill is not the panel the decision was taken from.
    #[test]
    fn deployment_releases_do_not_take_battle_ordinals() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(0, Position { x: 0, y: -160 })]);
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
        let closed = fold(economy, &state, &actions).unwrap();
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
        let projected = crate::project::project_side(&closed, crate::Team::Blue, "blue").unwrap();
        assert_eq!(projected.tactics.len(), 2);
    }

    #[test]
    fn line_skill_action_projects_bot_aim_and_preserves_recorded_endpoints() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        state.battle_skills = vec![slot(0, 100_002, 0)]; // incendiary_bomb (140 m)

        // Bot submits arbitrary aim point; transition auto-projects to 140 m.
        let bot_action = Action::ReleaseCommanderSkill {
            index: 0,
            id: 100_002,
            target: SkillTarget::Area(vec![
                Position { x: 115, y: 85 },
                Position { x: -165, y: -70 },
            ]),
        };
        let after_bot = step(economy, &state, &bot_action).unwrap();
        assert_eq!(
            after_bot.battle_skills[0].release.as_ref().unwrap().target,
            SkillTarget::Area(vec![Position { x: 115, y: 85 }, Position { x: -7, y: 17 }])
        );

        // Recorded replay endpoint already in the truncation cell stays bit-exact.
        let recorded = vec![Position { x: 115, y: 85 }, Position { x: -7, y: 17 }];
        let replay_action = Action::ReleaseCommanderSkill {
            index: 0,
            id: 100_002,
            target: SkillTarget::Area(recorded.clone()),
        };
        let after_replay = step(economy, &state, &replay_action).unwrap();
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
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(5, Position { x: 0, y: -160 })]);
        state.battle_skills = vec![crate::r#match::PanelSkill {
            index: 0,
            id: 900_001,
            cooldown: 0,
            standing: Vec::new(),
            release: None,
        }];
        let released = Action::ReleaseCommanderSkill {
            index: 0,
            id: 1_100_001,
            target: crate::r#match::SkillTarget::Unit(5),
        };
        assert_eq!(
            step(economy, &state, &released),
            Err(Unsettled::Missing("panel skill"))
        );
    }

    /// A slot aimed at a formation is not released again in its round, nor
    /// while it cools.
    #[test]
    fn an_active_or_cooling_slot_is_not_released_at_a_formation() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[
            (5, Position { x: 0, y: -160 }),
            (6, Position { x: 40, y: -160 }),
        ]);
        state.battle_skills = vec![slot(0, 900_001, 0)];
        let at = |unit| Action::ReleaseCommanderSkill {
            index: 0,
            id: 900_001,
            target: crate::r#match::SkillTarget::Unit(unit),
        };
        let once = step(economy, &state, &at(5)).unwrap();
        assert!(matches!(
            step(economy, &once, &at(6)),
            Err(Unsettled::Refused(_))
        ));
        state.battle_skills = vec![slot(0, 900_001, 1)];
        assert!(matches!(
            step(economy, &state, &at(5)),
            Err(Unsettled::Refused(_))
        ));
    }

    /// Field Recovery pays back what a formation cost and returns what it wore.
    #[test]
    fn recovering_a_formation_pays_and_returns() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(5, Position { x: 0, y: -160 })]);
        state.battle_skills = vec![crate::r#match::PanelSkill {
            index: 0,
            id: 900_001,
            cooldown: 0,
            standing: Vec::new(),
            release: None,
        }];
        state.next_index.unit = 6;
        state.units[0].value = Some(400);
        state.units[0].source = crate::layout::UnitSource::Delivered;
        state.units[0].exp = Experience::of(40, "marksman", 1).unwrap();
        state.units[0].equipments = vec![13_030_004];
        let released = Action::ReleaseCommanderSkill {
            index: 0,
            id: 900_001,
            target: crate::r#match::SkillTarget::Unit(5),
        };
        let next = step(economy, &state, &released).unwrap();
        assert!(next.units[0].recovered);
        assert_eq!(next.units[0].equipments, [] as [i32; 0]);
        assert_eq!(next.units[0].position, None);
        assert_eq!(next.supply, state.supply + 400);
        assert_eq!(next.equipments, vec![13_030_004]);
        assert!(next.battle_skills[0].release.is_some());
        assert_eq!(next.units[0].exp, None);
        assert_eq!(next.units[0].value, Some(400));
        let layout = crate::project::project_side(&next, crate::Team::Blue, "blue").unwrap();
        assert_eq!(layout.units.as_slice(), []);
        assert_ne!(
            crate::landing::landing(&state, "marksman", false),
            crate::landing::landing(&next, "marksman", false)
        );
        let opened = super::open_round(economy, &next, 3, &mut |_, _| None, None).unwrap();
        assert_eq!(opened.units.as_slice(), []);
        assert_eq!(opened.next_index.unit, 6);
    }

    /// Intensive Training fills its formation's bar and spends its slot, and
    /// leaves no release behind: its work is done before the fight.
    #[test]
    fn training_fills_the_bar_and_spends_the_slot() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        state.units[0].exp = Some(Experience {
            current: 54,
            maximum: 650,
        });
        state.battle_skills = vec![crate::r#match::PanelSkill {
            index: 0,
            id: 1_100_001,
            cooldown: 0,
            standing: Vec::new(),
            release: None,
        }];
        let train = Action::ReleaseCommanderSkill {
            index: 0,
            id: 1_100_001,
            target: crate::r#match::SkillTarget::Unit(0),
        };
        let next = step(economy, &state, &train).unwrap();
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

        // Training refuses a full formation.
        state.units[0].exp = next.units[0].exp;
        assert_eq!(
            step(economy, &state, &train),
            Err(crate::transition::Unsettled::Refused(
                "training a unit at full strength"
            ))
        );

        // It refuses the last level too, full or not.
        state.units[0].level = Some(9);
        state.units[0].exp = Some(Experience {
            current: 12,
            maximum: 4373,
        });
        assert_eq!(
            step(economy, &state, &train),
            Err(crate::transition::Unsettled::Refused(
                "training a unit at the last level"
            ))
        );
    }

    #[test]
    fn default_purchase_avoids_standing_formations() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let vacant_landing =
            crate::landing::landing(&side_holding(&[]), "marksman", false).unwrap();
        let mut opened = side_holding(&[(0, vacant_landing)]);
        opened.next_index.unit = 1;
        let landing = crate::landing::landing(&opened, "marksman", false).unwrap();
        assert_ne!(landing, vacant_landing);

        let buy = Action::BuyUnit {
            unit: 2,
            position: None,
            rotated: false,
        };
        let after =
            super::deployed(economy, &opened, std::slice::from_ref(&buy), false, None).unwrap();
        assert_eq!(after.units[1].position, Some(landing));
        assert_eq!(after.units[0].position, opened.units[0].position);
    }

    /// A formation on the board since an earlier round stays where it is,
    /// until something frees it: a Deployment Module, its unit's Jump Drive,
    /// or a Redeploy release. Each frees it for good or for the round, and a
    /// move after any of them is allowed.
    #[test]
    fn only_a_formation_free_to_move_moves() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut fixed = side_holding(&[(0, Position { x: 0, y: -160 })]);
        fixed.units[0].source = crate::layout::UnitSource::Legacy;
        fixed.supply = 1000;
        let shift = Action::MoveUnit {
            index: 0,
            position: Position { x: 20, y: -160 },
            rotated: false,
        };
        assert_eq!(
            step(economy, &fixed, &shift),
            Err(crate::transition::Unsettled::Refused(
                "moving a unit fixed in place"
            ))
        );

        // A Deployment Module frees the formation that wears it.
        let mut worn = fixed.clone();
        worn.equipments = vec![crate::mobility::DEPLOYMENT_MODULE];
        let fitted = step(
            economy,
            &worn,
            &Action::UseEquipment {
                equipment: crate::mobility::DEPLOYMENT_MODULE,
                index: 0,
            },
        )
        .unwrap();
        assert!(fitted.units[0].movable(&fitted));
        let fitted: SideState =
            yaml_serde::from_str(&yaml_serde::to_string(&fitted).unwrap()).unwrap();
        assert!(step(economy, &fitted, &shift).is_ok());

        // Redeploy's recorded target can move even after the position is read back.
        let mut panel = fixed.clone();
        panel.battle_skills = vec![slot(0, crate::mobility::REDEPLOY_SKILLS[0], 0)];
        let redeployed = step(
            economy,
            &panel,
            &Action::ReleaseCommanderSkill {
                index: 0,
                id: crate::mobility::REDEPLOY_SKILLS[0],
                target: crate::r#match::SkillTarget::Unit(0),
            },
        )
        .unwrap();
        assert!(redeployed.units[0].movable(&redeployed));
        assert_eq!(
            redeployed.battle_skills[0].release,
            Some(Release {
                order: None,
                target: SkillTarget::Unit(0)
            })
        );
        let redeployed =
            yaml_serde::from_str(&yaml_serde::to_string(&redeployed).unwrap()).unwrap();
        let moved = step(economy, &redeployed, &shift).unwrap();
        assert!(moved.units[0].movable(&moved));
        let next_round =
            super::open_round(economy, &redeployed, 2, &mut |_, _| None, None).unwrap();
        assert!(!next_round.units[0].movable(&next_round));

        // A Jump Drive frees every formation of its unit, and no other.
        let mut wasps = side_holding(&[
            (0, Position { x: 0, y: -160 }),
            (1, Position { x: 40, y: -160 }),
        ]);
        wasps.supply = 1000;
        wasps.units[0].type_name = "wasp".into();
        for entry in &mut wasps.units {
            entry.source = crate::layout::UnitSource::Legacy;
        }
        let researched = step(
            economy,
            &wasps,
            &Action::UpgradeTechnology {
                unit: 6,
                tech: 1606,
            },
        )
        .unwrap();
        assert!(researched.units[0].movable(&researched));
        assert!(!researched.units[1].movable(&researched));
        let researched: SideState =
            yaml_serde::from_str(&yaml_serde::to_string(&researched).unwrap()).unwrap();
        assert!(step(economy, &researched, &shift).is_ok());
        assert!(
            step(
                economy,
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

    /// A move writes the board and nothing else, travelling included.
    #[test]
    fn a_move_writes_the_board_alone() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        state.supply = 700;
        let next = step(
            economy,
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

    /// A move into a flank is what puts a formation in the travelling set.
    ///
    /// The formation starts in the main half, so the move changes region and
    /// the region it arrives in decides.
    #[test]
    fn arriving_on_a_flank_starts_travelling() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        let moved = [Action::MoveUnit {
            index: 0,
            position: Position { x: 310, y: 20 },
            rotated: false,
        }];
        assert_eq!(travelling(&fold(economy, &state, &moved).unwrap()), vec![0]);
        assert_eq!(travelling(&state), [] as [i32; 0]);
    }

    /// Shuffling a formation about inside one region leaves the set alone.
    ///
    /// Both directions matter. A settled formation moved about the main half
    /// does not join the set, and a travelling one moved about its own flank
    /// does not leave it.
    #[test]
    fn a_move_inside_one_region_settles_nothing() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = side_holding(&[(0, Position { x: 0, y: -160 })]);
        let about_the_main_half = [Action::MoveUnit {
            index: 0,
            position: Position { x: 200, y: -40 },
            rotated: false,
        }];
        assert_eq!(
            travelling(&fold(economy, &state, &about_the_main_half).unwrap()),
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
        assert_eq!(
            travelling(&fold(economy, &state, &arrived).unwrap()),
            vec![0]
        );
    }

    /// Crossing from one flank to the other is a change of region.
    ///
    /// Round 6 of `[oolly]VS[二阶唐Cirno]` is the shape: blue's formation 14
    /// sits settled on the left flank at `(-330, 85)`, crosses to `(350, 285)`
    /// on the right one, and travels again. Treating the two flanks as one
    /// ambush zone would leave it settled, and this is the only crossing in
    /// the tracked set that starts from a settled formation.
    #[test]
    fn crossing_between_flanks_travels_again() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let state = side_holding(&[(0, Position { x: -330, y: 100 })]);
        let crossed = [Action::MoveUnit {
            index: 0,
            position: Position { x: 330, y: 100 },
            rotated: false,
        }];
        assert_eq!(
            travelling(&fold(economy, &state, &crossed).unwrap()),
            vec![0]
        );
    }

    /// Coming back to the main half takes a formation out of the set.
    #[test]
    fn returning_to_the_main_half_settles() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mut state = side_holding(&[(0, Position { x: -330, y: 100 })]);
        state.units[0].travelling = Some(true);
        assert_eq!(travelling(&state), vec![0]);
        let returned = [Action::MoveUnit {
            index: 0,
            position: Position { x: 0, y: -160 },
            rotated: false,
        }];
        assert_eq!(
            travelling(&fold(economy, &state, &returned).unwrap()),
            [] as [i32; 0]
        );
    }

    /// A formation this round created starts in the main half.
    ///
    /// A purchase and a card both put their formation there, and neither names
    /// a position the state already holds, so the index is unknown until the
    /// round hands it out. Starting it anywhere else would make its first move
    /// look like a change of region.
    #[test]
    fn a_formation_created_this_round_starts_settled() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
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
            travelling(&fold(economy, &solvent(), &bought).unwrap()),
            [] as [i32; 0]
        );
    }

    /// Mining Outpost (`10541`, `shop_buy_count = -1`) reduces the per-round
    /// shop purchase allowance both on card selection and on round opening,
    /// clamping at zero rather than going negative.
    #[test]
    fn mining_outpost_reduces_round_buy_allowance_and_clamps_at_zero() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let economy = &crate::CompiledCatalog::test_mechabellum().economy;
        let mining_outpost = 10_541;
        assert_eq!(economy.officer(mining_outpost).unwrap().shop_buy_count, -1);

        let opened = super::open_round(
            economy,
            &SideState {
                officers: vec![mining_outpost],
                ..solvent()
            },
            3,
            &mut |_, _| None,
            None,
        )
        .unwrap();
        assert_eq!(opened.shop.buys_remaining, 1);

        let clamped = super::open_round(
            economy,
            &SideState {
                officers: vec![mining_outpost, mining_outpost, mining_outpost],
                ..solvent()
            },
            3,
            &mut |_, _| None,
            None,
        )
        .unwrap();
        assert_eq!(clamped.shop.buys_remaining, 0);

        let mid_round = fold(
            economy,
            &SideState {
                shop: crate::r#match::Allowances {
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
