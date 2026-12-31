//! Non-combat deterministic game rules: dynamic shop pricing, board placement
//! geometry, commander skill area legality, single-side deployment validation,
//! and cross-round match result evaluation.
//!
//! Everything here is pure rule evaluation with zero combat-simulation
//! dependency, sharing the exact same single source of truth as [`crate::transition`],
//! [`crate::compile`], and [`crate::landing`].

use std::collections::BTreeMap;

use mechcore_modpack::ContraptionKind;

use crate::{
    CompiledCatalog, Position, Region,
    catalog::unit_id_from_type,
    compile::{compile_side_placement, validate_battle_skill_area_by_name},
    economy::Economy,
    landing::{
        GRID, Occupant, Rect, bounds_in, local, occupants_for, occupants_on_map, placement_on_map,
        unit_size,
    },
    ledger::Purse,
    r#match::{Action, FinalCore, MatchResult, Offers, OpeningOffer, SideState, Winner},
    project::{InitializationHistory, project_side_with_opening, record_legacy_pose},
    territory::{Standard1v1Map, Territory},
    transition,
};

pub use crate::compile::project_line_endpoints;
pub use crate::transition::technology_price;

/// Projects a commander skill's target coordinates to canonical placement
/// endpoints (for fixed-length `line` skills, projects `[start, aim]` onto the
/// skill's native fixed length while leaving points already inside the
/// toward-zero truncation cell untouched).
///
/// # Errors
///
/// Returns an error if `skill_id` is unknown or `area` has the wrong point count.
pub fn project_battle_skill_area(
    skill_id: i32,
    area: &[Position],
) -> Result<Vec<Position>, String> {
    CompiledCatalog::with_current(|catalog| {
        let type_name = catalog
            .battle_skill_type_from_id(skill_id)
            .ok_or_else(|| format!("unknown battle skill id {skill_id}"))?;
        let spec = catalog
            .battle_skill_spec(type_name)
            .ok_or_else(|| format!("unknown battle skill {type_name:?}"))?;
        crate::compile::validate_battle_skill_position_count(
            &format!("battle skill {type_name:?}"),
            area.len(),
            spec,
        )?;
        Ok(crate::compile::project_battle_skill_positions(
            area, spec.shape,
        ))
    })
}

/// Effective shop prices and starting level for one deployable unit given a
/// side's active officers and energy tower skills.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShopPrice {
    /// Level at which a freshly bought squad of this unit arrives.
    pub level: i32,
    /// Base level-1 supply cost after officer discounts.
    pub base_buy: i32,
    /// Actual purchase cost at `level`.
    pub buy: i32,
    /// Supply required to unlock the unit in the shop.
    pub unlock: i32,
    /// Base upgrade cost per level for an unequipped squad of this unit.
    pub upgrade: i32,
    /// Officer supply modifier applied to this unit's technology research costs.
    pub tech_modifier: i32,
}

/// Resolves the effective [`ShopPrice`] for `unit` on a side holding `state`.
#[must_use]
pub fn unit_shop_price(economy: &Economy, state: &SideState, unit: i32) -> Option<ShopPrice> {
    let purse = Purse::for_side(economy, state);
    let level = purse.shop_level(unit);
    let max_level = CompiledCatalog::try_with_current(|catalog| {
        Ok(catalog
            .unit_type_from_id(unit)
            .and_then(|(type_name, _)| catalog.unit_max_level(type_name))
            .unwrap_or(crate::experience::MAX_LEVEL))
    })
    .unwrap_or(crate::experience::MAX_LEVEL);
    if !(1..=max_level).contains(&level) {
        return None;
    }
    Some(ShopPrice {
        level,
        base_buy: purse.buy(unit)?,
        buy: purse.buy_at_level(unit, level)?,
        unlock: purse.unlock(unit)?,
        upgrade: purse.upgrade(unit)?,
        tech_modifier: purse.tech_modifier(unit),
    })
}

/// Resolves the effective upgrade cost for the active formation `index` in
/// `state`, accounting for officers and any worn equipment upgrade modifiers.
#[must_use]
pub fn formation_upgrade_price(
    economy: &Economy,
    state: &SideState,
    formation_index: i32,
) -> Option<i32> {
    let formation = state.active_units().find(|u| u.index == formation_index)?;
    let unit = unit_id_from_type(&formation.type_name)?;
    let worn: i32 = formation
        .equipments
        .iter()
        .map(|&item| economy.equipment_upgrade_supply(item))
        .sum();
    Purse::for_side(economy, state).upgrade_wearing(unit, worn)
}

/// Validates whether `area` (in side-local coordinates) is a legal target for
/// commander skill `skill_id`, checking point count, path range, map rule, and
/// enemy-tower exclusion.
///
/// # Errors
///
/// Returns a human-readable rule violation when the skill ID is unknown or
/// `area` violates any placement constraint.
pub fn validate_battle_skill_area(skill_id: i32, area: &[Position]) -> Result<(), String> {
    let type_name = CompiledCatalog::with_current(|catalog| {
        catalog
            .battle_skill_type_from_id(skill_id)
            .map(str::to_owned)
    })
    .ok_or_else(|| format!("unknown battle skill id {skill_id}"))?;
    validate_battle_skill_area_by_name(&type_name, area)
}

/// Boolean convenience wrapper over [`validate_battle_skill_area`].
#[must_use]
pub fn battle_skill_area_legal(skill_id: i32, area: &[Position]) -> bool {
    validate_battle_skill_area(skill_id, area).is_ok()
}

/// Cached deployment occupancy snapshot for one side, enabling fast legality
/// checks and 10 m grid enumeration for unit buys, moves, and contraptions.
#[derive(Clone, Debug)]
pub struct BoardGeometry {
    territory: Territory,
    occupants: Vec<Occupant>,
}

impl BoardGeometry {
    /// Captures all current deployment collision footprints (units, constructions,
    /// towers, and solid contraptions) from `state` on the default 1v1 map.
    #[must_use]
    pub fn new(state: &SideState) -> Self {
        Self {
            territory: crate::territory::territory(),
            occupants: occupants_for(state, false),
        }
    }

    /// Captures all current deployment collision footprints from `state` on the
    /// resolved `map` for the specified seat (`red`).
    #[must_use]
    pub fn for_map(map: &Standard1v1Map, red: bool, state: &SideState) -> Self {
        Self {
            territory: map.side_territory(red),
            occupants: occupants_on_map(map, red, state),
        }
    }

    const fn region_bounds(&self, region: Region) -> Rect {
        bounds_in(self.territory, region)
    }

    fn region_open(&self, round: i32, region: Region) -> bool {
        if region.is_flank() {
            round >= 2 && self.territory.has_flanks()
        } else {
            true
        }
    }

    fn overlaps(&self, region: Region, rect: Rect, ignore_unit: Option<i32>) -> bool {
        self.occupants.iter().any(|other| {
            other.region == region
                && (ignore_unit.is_none() || other.unit != ignore_unit)
                && other.rect.overlaps(rect)
        })
    }

    /// Whether placing or moving deployable unit `unit_id` at `position` with
    /// `rotated` in `round` fits on the native 10 m grid without overlapping any
    /// other occupant (ignoring `ignore_unit_index` when moving an existing squad).
    #[must_use]
    pub fn unit_position_legal(
        &self,
        round: i32,
        unit_id: i32,
        position: Position,
        rotated: bool,
        ignore_unit_index: Option<i32>,
    ) -> bool {
        let Some(type_name) = CompiledCatalog::with_current(|c| {
            c.unit_type_from_id(unit_id)
                .map(|(name, _)| name.to_owned())
        }) else {
            return false;
        };
        let region = self.territory.region_of(position);
        if !self.region_open(round, region) {
            return false;
        }
        let Some(size) = unit_size(&type_name, rotated, region) else {
            return false;
        };
        let rect = Rect::around(local(position), size);
        rect.grid_aligned()
            && rect.within(self.region_bounds(region))
            && !self.overlaps(region, rect, ignore_unit_index)
    }

    fn enumerate_grid_positions(
        &self,
        round: i32,
        ignore_unit: Option<i32>,
        size_for: impl Fn(Region) -> Option<(i64, i64)>,
    ) -> Vec<Position> {
        let regions: &[Region] = if round >= 2 && self.territory.has_flanks() {
            &Region::ALL
        } else {
            &[Region::Main]
        };
        let mut positions = Vec::new();
        for &region in regions {
            let Some(size) = size_for(region) else {
                continue;
            };
            let region_rect = self.region_bounds(region);
            let mut x = region_rect.min.0;
            while x + size.0 <= region_rect.max.0 {
                let mut y = region_rect.min.1;
                while y + size.1 <= region_rect.max.1 {
                    let rect = Rect {
                        min: (x, y),
                        max: (x + size.0, y + size.1),
                    };
                    if rect.within(region_rect) && !self.overlaps(region, rect, ignore_unit) {
                        let center = (x + size.0 / 2, y + size.1 / 2);
                        if let (Ok(cx), Ok(cy)) = (i32::try_from(center.0), i32::try_from(center.1))
                        {
                            positions.push(Position { x: cx, y: cy });
                        }
                    }
                    y += GRID;
                }
                x += GRID;
            }
        }
        positions
    }

    fn enumerate_stepped_grid(min_x: i64, max_x: i64, min_y: i64, max_y: i64) -> Vec<Position> {
        let align = |v: i64| {
            let aligned = v.div_euclid(GRID) * GRID;
            if aligned < v { aligned + GRID } else { aligned }
        };
        let mut positions = Vec::new();
        let mut x = align(min_x);
        while x <= max_x {
            let mut y = align(min_y);
            while y <= max_y {
                if let (Ok(cx), Ok(cy)) = (i32::try_from(x), i32::try_from(y)) {
                    positions.push(Position { x: cx, y: cy });
                }
                y += GRID;
            }
            x += GRID;
        }
        positions
    }

    /// Enumerates every legal 10 m grid center for placing or moving `unit_id`
    /// with `rotated` in `round`.
    #[must_use]
    pub fn legal_unit_positions(
        &self,
        round: i32,
        unit_id: i32,
        rotated: bool,
        ignore_unit_index: Option<i32>,
    ) -> Vec<Position> {
        let Some(type_name) = CompiledCatalog::with_current(|c| {
            c.unit_type_from_id(unit_id)
                .map(|(name, _)| name.to_owned())
        }) else {
            return Vec::new();
        };
        self.enumerate_grid_positions(round, ignore_unit_index, |region| {
            unit_size(&type_name, rotated, region)
        })
    }

    /// Whether `position` is a legal release coordinate for `contraption_id` in
    /// `round`. Shields and missiles skip deployment collision and grid
    /// alignment while staying inside the main deployment region (shields inset
    /// by their radius).
    #[must_use]
    pub fn contraption_position_legal(
        &self,
        round: i32,
        contraption_id: i32,
        position: Position,
    ) -> bool {
        let Some((kind, footprint, shield_radius)) = CompiledCatalog::with_current(|c| {
            let name = c.contraption_type_from_id(contraption_id)?;
            let entry = c.contraptions.get(name)?;
            Some((
                entry.kind,
                entry.footprint,
                entry
                    .shield_radius
                    .unwrap_or_else(|| c.default_shield_radius()),
            ))
        }) else {
            return false;
        };
        let main = self.region_bounds(Region::Main);
        let (x, y) = local(position);
        match kind {
            ContraptionKind::Shield => {
                x >= main.min.0 + shield_radius
                    && x <= main.max.0 - shield_radius
                    && y >= main.min.1 + shield_radius
                    && y <= main.max.1 - shield_radius
            }
            ContraptionKind::Missile => {
                x >= main.min.0 && x <= main.max.0 && y >= main.min.1 && y <= main.max.1
            }
            ContraptionKind::Interceptor => {
                let Some(size) = footprint else {
                    return false;
                };
                let region = self.territory.region_of(position);
                if !self.region_open(round, region) {
                    return false;
                }
                let rect = Rect::around((x, y), size);
                rect.grid_aligned()
                    && rect.within(self.region_bounds(region))
                    && !self.overlaps(region, rect, None)
            }
        }
    }

    /// Enumerates legal 10 m grid positions for releasing `contraption_id` in
    /// `round`.
    #[must_use]
    pub fn legal_contraption_positions(&self, round: i32, contraption_id: i32) -> Vec<Position> {
        let Some((kind, footprint, shield_radius)) = CompiledCatalog::with_current(|c| {
            let name = c.contraption_type_from_id(contraption_id)?;
            let entry = c.contraptions.get(name)?;
            Some((
                entry.kind,
                entry.footprint,
                entry
                    .shield_radius
                    .unwrap_or_else(|| c.default_shield_radius()),
            ))
        }) else {
            return Vec::new();
        };
        let main = self.region_bounds(Region::Main);
        match kind {
            ContraptionKind::Shield => Self::enumerate_stepped_grid(
                main.min.0 + shield_radius,
                main.max.0 - shield_radius,
                main.min.1 + shield_radius,
                main.max.1 - shield_radius,
            ),
            ContraptionKind::Missile => {
                Self::enumerate_stepped_grid(main.min.0, main.max.0, main.min.1, main.max.1)
            }
            ContraptionKind::Interceptor => {
                let Some(size) = footprint else {
                    return Vec::new();
                };
                self.enumerate_grid_positions(round, None, |_| Some(size))
            }
        }
    }
}

/// Complete single-side deployment validator and state machine spanning both
/// round 0 (advance team opening) and round `>= 1` deployment phases.
///
/// Unlike calling [`transition::step_placing`] alone, [`SideDeployer`] enforces
/// every deployment rule in one place: opening offer matching, technology
/// loadout membership, `concede` sequencing, economy/shop/reinforcement
/// transitions, landing collision, and full single-side placement compilation
/// (10 m grid, ambush round rules, and commander skill area/path/tower rules).
#[derive(Clone)]
pub struct SideDeployer<'a> {
    economy: &'a Economy,
    round: i32,
    red: bool,
    map_id: Option<i32>,
    opened: SideState,
    state: SideState,
    offers: Option<&'a Offers>,
    loadout: Option<&'a BTreeMap<i32, Vec<i32>>>,
    opening_offers: Option<&'a [OpeningOffer]>,
    opening_chosen: bool,
    conceded: bool,
    actions_taken: usize,
    history: InitializationHistory,
}

impl<'a> SideDeployer<'a> {
    /// Creates a new single-side deployment session starting from `opened`.
    #[must_use]
    pub fn new(economy: &'a Economy, round: i32, red: bool, opened: SideState) -> Self {
        Self {
            economy,
            round,
            red,
            map_id: None,
            state: opened.clone(),
            opened,
            offers: None,
            loadout: None,
            opening_offers: None,
            opening_chosen: false,
            conceded: false,
            actions_taken: 0,
            history: InitializationHistory::default(),
        }
    }

    /// Binds this deployment session to a specific scenario or physical `map_id`.
    #[must_use]
    pub const fn with_map_id(mut self, map_id: Option<i32>) -> Self {
        self.map_id = map_id;
        self
    }

    /// Attaches this round's reinforcement offers.
    #[must_use]
    pub const fn with_offers(mut self, offers: Option<&'a Offers>) -> Self {
        self.offers = offers;
        self
    }

    /// Attaches this side's carried technology loadout (`unit_id -> tech_ids`).
    #[must_use]
    pub const fn with_loadout(mut self, loadout: Option<&'a BTreeMap<i32, Vec<i32>>>) -> Self {
        self.loadout = loadout;
        self
    }

    /// Attaches round-zero opening offers and whether this side has already
    /// committed its opening choice prior to this session.
    #[must_use]
    pub const fn with_opening_offers(
        mut self,
        offers: &'a [OpeningOffer],
        already_chosen: bool,
    ) -> Self {
        self.opening_offers = Some(offers);
        self.opening_chosen = already_chosen;
        self
    }

    #[must_use]
    pub const fn round(&self) -> i32 {
        self.round
    }

    #[must_use]
    pub const fn red(&self) -> bool {
        self.red
    }

    #[must_use]
    pub const fn side_name(&self) -> &'static str {
        if self.red { "red" } else { "blue" }
    }

    #[must_use]
    pub const fn state(&self) -> &SideState {
        &self.state
    }

    #[must_use]
    pub fn into_state(self) -> SideState {
        self.state
    }

    #[must_use]
    pub const fn conceded(&self) -> bool {
        self.conceded
    }

    #[must_use]
    pub const fn opening_chosen(&self) -> bool {
        self.opening_chosen
    }

    /// Snapshot of current deployment occupancy for fast legal-move queries.
    #[must_use]
    pub fn geometry(&self) -> BoardGeometry {
        if let Ok(map) = CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(self.map_id)) {
            BoardGeometry::for_map(&map, self.red, &self.state)
        } else {
            BoardGeometry::new(&self.state)
        }
    }

    /// Effective shop prices for `unit_id` at the current deployment state.
    #[must_use]
    pub fn unit_price(&self, unit_id: i32) -> Option<ShopPrice> {
        unit_shop_price(self.economy, &self.state, unit_id)
    }

    /// Order-sensitivity warnings accumulated across the actions applied so far.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        if self.round <= 0 {
            return Vec::new();
        }
        crate::compiled_catalog::with_active_rules(|rules| {
            self.history
                .warnings_with(rules.init_order(), &self.opened, &self.state)
                .into_iter()
                .map(|warning| format!("round {} {}: {warning}", self.round, self.side_name()))
                .collect()
        })
    }

    /// Validates and applies one [`Action`] in place.
    ///
    /// On error, `self` is left completely unchanged.
    ///
    /// # Errors
    ///
    /// Returns a rule violation message if the action is illegal in the current
    /// round, violates loadout/economy/shop/reinforcement rules, or produces an
    /// invalid board placement.
    pub fn step(&mut self, action: &Action) -> Result<(), String> {
        if self.conceded {
            return Err("concede ends the sequence".to_owned());
        }
        self.check_allowed(action)?;
        transition::check_operation(&self.state, action).map_err(|err| err.to_string())?;
        let active_map = CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(self.map_id))?;
        let mut after = {
            let mut place = placement_on_map(active_map.clone(), self.red);
            transition::step_placing_on_map(
                self.economy,
                &active_map,
                self.red,
                &self.state,
                action,
                self.offers,
                &mut place,
            )
            .map_err(|err| err.to_string())?
        };
        record_legacy_pose(&self.state, &mut after);
        self.validate_side_placement(&after)?;
        transition::check_place_on_map(&active_map, self.red, &self.state, action)
            .map_err(|err| err.to_string())?;
        if self.round > 0 {
            crate::compiled_catalog::with_active_rules(|rules| {
                self.history
                    .record_with(rules.init_order(), &self.state, &after, action);
            });
        }
        if matches!(action, Action::ChooseAdvanceTeam { .. }) {
            self.opening_chosen = true;
        }
        if *action == Action::Concede {
            self.conceded = true;
        }
        self.actions_taken += 1;
        self.state = after;
        Ok(())
    }

    /// Functional variant of [`Self::step`] for search/rollout callers.
    ///
    /// # Errors
    ///
    /// Returns the same validation errors as [`Self::step`].
    pub fn after(&self, action: &Action) -> Result<Self, String> {
        let mut next = self.clone();
        next.step(action)?;
        Ok(next)
    }

    /// Checks end-of-round completeness for this side given whether either side
    /// conceded.
    ///
    /// # Errors
    ///
    /// Returns a rule violation if a required round-0 opening choice or
    /// reinforcement choice was left unanswered, or if the final placement fails
    /// compilation.
    pub fn finish(&self, either_conceded: bool) -> Result<(), String> {
        transition::check_reinforcement_finished(self.state.reinforce_choice, either_conceded)
            .map_err(|err| err.to_string())?;
        if self.round == 0 {
            if !self.opening_chosen {
                return Err(
                    "an opening is one decision, and this side has taken another number of them"
                        .to_owned(),
                );
            }
        } else {
            self.validate_side_placement(&self.state)?;
        }
        Ok(())
    }

    /// Validates an externally supplied post-deployment `position` against this
    /// session's round-opening state without re-stepping its actions.
    ///
    /// # Errors
    ///
    /// Returns a rule violation if the reinforcement choice was left unanswered
    /// or the projected side placement fails compilation.
    pub fn finish_position(
        &self,
        position: &SideState,
        either_conceded: bool,
    ) -> Result<(), String> {
        transition::check_reinforcement_finished(position.reinforce_choice, either_conceded)
            .map_err(|err| err.to_string())?;
        self.validate_side_placement(position)
    }

    fn check_allowed(&self, action: &Action) -> Result<(), String> {
        let opening = self.round == 0;
        match action {
            Action::ChooseAdvanceTeam {
                index: offer,
                id,
                specialist,
            } => {
                if !opening {
                    return Err(
                        "an opening is round zero's decision, and this round is not round zero"
                            .to_owned(),
                    );
                }
                if self.opening_chosen {
                    return Err(format!(
                        "{} has already chosen its round zero advance team",
                        self.side_name()
                    ));
                }
                let offers = self
                    .opening_offers
                    .ok_or_else(|| "no opening offers present".to_owned())?;
                let dealt = usize::try_from(*offer)
                    .ok()
                    .and_then(|at| offers.get(at))
                    .ok_or_else(|| {
                        format!(
                            "offer {offer} is not one of the {} {} was dealt",
                            offers.len(),
                            self.side_name()
                        )
                    })?;
                if dealt.team != *id || dealt.specialist != *specialist {
                    let held = serde_json::to_string(dealt).unwrap_or_default();
                    return Err(format!(
                        "offer {offer} holds {held}, and the decision names another"
                    ));
                }
                Ok(())
            }
            _ if opening => Err("round zero holds one decision, and it is the opening".to_owned()),
            Action::UpgradeTechnology { unit, tech } => {
                let Some(loadout) = self.loadout else {
                    return Ok(());
                };
                if loadout.get(unit).is_some_and(|techs| techs.contains(tech)) {
                    return Ok(());
                }
                Err(format!(
                    "technology {tech} is not in the loadout {} brought for unit {unit}",
                    self.side_name()
                ))
            }
            _ => Ok(()),
        }
    }

    fn validate_side_placement(&self, position: &SideState) -> Result<(), String> {
        if self.round <= 0 {
            return Ok(());
        }
        let active_map = CompiledCatalog::try_with_current(|c| c.resolve_1v1_map(self.map_id))?;
        position
            .check_flank_round(self.round, &active_map, self.red)
            .map_err(|e| format!("side {}: {e}", self.side_name()))?;
        let team = if self.red {
            crate::Team::Red
        } else {
            crate::Team::Blue
        };
        let slot_name = &active_map.slots[usize::from(self.red)];
        let projected = project_side_with_opening(&self.opened, position, team, self.side_name())?;
        let structure_levels = if self.red {
            active_map.structure_levels_from_sides(&[], &position.tower_strengthen_levels)?
        } else {
            active_map.structure_levels_from_sides(&position.tower_strengthen_levels, &[])?
        };
        compile_side_placement(slot_name, projected, &active_map, &structure_levels).map(|_| ())
    }
}

/// Evaluates whether a match concludes after `round` given post-settlement
/// reactor core HP and the effective `max_round` limit.
///
/// Returns `(result, stop_without_next_turn)`:
/// - Core knockout (`<= 0`): returns `Some(result)` and `stop_without_next_turn = false`
///   so callers may still emit the terminal `round + 1` state carrying the final HP.
/// - Round limit reached with both cores still positive: returns `Some(Draw)` and
///   `stop_without_next_turn = true`.
#[must_use]
pub fn evaluate_match_result(
    round: i32,
    effective_max_round: Option<i32>,
    blue_core: i32,
    red_core: i32,
) -> (Option<MatchResult>, bool) {
    let core_winner = Winner::from_cores(blue_core, red_core);
    let at_limit = effective_max_round.is_some_and(|max| round >= max);
    let winner = core_winner.or_else(|| at_limit.then_some(Winner::Draw));
    let result = winner.map(|winner| MatchResult {
        round,
        winner,
        blue: FinalCore {
            reactor_core: blue_core,
        },
        red: FinalCore {
            reactor_core: red_core,
        },
    });
    (result, at_limit && core_winner.is_none())
}

#[cfg(all(test, feature = "mechabellum-tests"))]
mod tests {
    use super::*;

    #[test]
    fn unit_shop_price_reflects_officers_and_elite_recruitment() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let catalog = CompiledCatalog::test_mechabellum();
        let economy = &catalog.economy;
        let marksman_id = catalog.unit_id_from_type("marksman").unwrap();
        let base_state = SideState::default();
        let base = unit_shop_price(economy, &base_state, marksman_id).unwrap();
        assert_eq!(base.level, 1);
        assert_eq!(base.buy, base.base_buy);

        let mut raised_state = SideState::default();
        // Energy tower skill 4 = Elite Recruitment (+1 shop level).
        raised_state.energy_tower_skills.push(4);
        let raised = unit_shop_price(economy, &raised_state, marksman_id).unwrap();
        assert_eq!(raised.level, 2);
        assert_eq!(raised.buy, base.base_buy + base.upgrade);
    }

    #[test]
    fn board_geometry_matches_grid_flanks_towers_and_contraptions() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let catalog = CompiledCatalog::test_mechabellum();
        let marksman_id = catalog.unit_id_from_type("marksman").unwrap();
        let state = SideState::default();
        let geom = BoardGeometry::new(&state);

        let r1 = geom.legal_unit_positions(1, marksman_id, false, None);
        assert_ne!(r1.as_slice(), []);
        assert!(
            r1.iter()
                .all(|&p| !crate::territory::region_of(p).is_flank())
        );
        assert!(
            r1.iter()
                .all(|&p| geom.unit_position_legal(1, marksman_id, p, false, None))
        );
        // Own tower at (-140, -170) blocks overlapping placements.
        assert!(!geom.unit_position_legal(
            1,
            marksman_id,
            Position { x: -140, y: -170 },
            false,
            None
        ));
        // Off-grid position is rejected.
        assert!(!geom.unit_position_legal(
            1,
            marksman_id,
            Position {
                x: r1[0].x + 3,
                y: r1[0].y,
            },
            false,
            None
        ));

        let r2 = geom.legal_unit_positions(2, marksman_id, false, None);
        assert!(
            r2.iter()
                .any(|&p| crate::territory::region_of(p).is_flank())
        );

        let shield_id = catalog.contraptions["shield"].id;
        assert!(geom.contraption_position_legal(1, shield_id, Position { x: -37, y: -89 }));
        assert!(!geom.contraption_position_legal(1, shield_id, Position { x: -300, y: -200 }));
        let missile_id = catalog.contraptions["missile"].id;
        assert!(geom.contraption_position_legal(1, missile_id, Position { x: -37, y: -10 }));
        assert!(!geom.contraption_position_legal(1, missile_id, Position { x: 0, y: 50 }));
    }

    #[test]
    fn battle_skill_area_legality_checks_map_path_and_tower_rules() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        // Underground Threat: radius 32, contained, enemy tower exclusion 32.
        assert!(battle_skill_area_legal(
            1_200_001,
            &[Position { x: 0, y: -200 }]
        ));
        assert!(!battle_skill_area_legal(
            1_200_001,
            &[Position { x: 140, y: 170 }]
        ));
        assert!(!battle_skill_area_legal(
            1_200_001,
            &[Position { x: 400, y: 0 }]
        ));
        // Mobile Beacon: 3-point path, max segment 200.
        assert!(battle_skill_area_legal(
            1_500_001,
            &[
                Position { x: 0, y: -200 },
                Position { x: 100, y: -200 },
                Position { x: 100, y: -100 },
            ]
        ));
        assert!(!battle_skill_area_legal(
            1_500_001,
            &[
                Position { x: 0, y: -200 },
                Position { x: 300, y: -200 },
                Position { x: 300, y: -100 },
            ]
        ));
    }

    #[test]
    fn side_deployer_validates_economy_loadout_geometry_and_concede() {
        let _scope =
            crate::CompiledCatalog::enter_scope(crate::CompiledCatalog::test_mechabellum());
        let catalog = CompiledCatalog::test_mechabellum();
        let economy = &catalog.economy;
        let marksman_id = catalog.unit_id_from_type("marksman").unwrap();
        let mut opened = SideState {
            supply: 1000,
            tower_strengthen_levels: vec![0, 0],
            unlocked_units: vec![marksman_id],
            ..SideState::default()
        };
        transition::open_allowances(&mut opened);

        let loadout = BTreeMap::new();
        let deployer = SideDeployer::new(economy, 1, false, opened).with_loadout(Some(&loadout));

        // Tech not in loadout is refused.
        assert!(
            deployer
                .after(&Action::UpgradeTechnology {
                    unit: marksman_id,
                    tech: 10_202,
                })
                .is_err()
        );

        // Off-grid buy is refused.
        assert!(
            deployer
                .after(&Action::BuyUnit {
                    unit: marksman_id,
                    position: Some(Position { x: 3, y: -50 }),
                    rotated: false,
                })
                .is_err()
        );

        // Legal grid buy succeeds and deducts supply.
        let pos = deployer
            .geometry()
            .legal_unit_positions(1, marksman_id, false, None)[0];
        let bought = deployer
            .after(&Action::BuyUnit {
                unit: marksman_id,
                position: Some(pos),
                rotated: false,
            })
            .unwrap();
        assert_eq!(bought.state().units.len(), 1);
        assert!(bought.state().supply < 1000);
        assert!(bought.finish(false).is_ok());

        // Concede ends the sequence.
        let conceded = bought.after(&Action::Concede).unwrap();
        assert!(conceded.conceded());
        assert!(conceded.after(&Action::Concede).is_err());
    }
}

#[cfg(test)]
mod match_result_tests {
    use super::*;

    #[test]
    fn evaluate_match_result_timeout_is_always_draw() {
        for (blue, red) in [(320, 1266), (402, 12), (500, 500)] {
            let (result, stop_without_next) = evaluate_match_result(13, Some(13), blue, red);
            let result = result.expect("round limit produces a match result");
            assert_eq!(result.round, 13);
            assert_eq!(result.winner, Winner::Draw);
            assert_eq!(result.blue.reactor_core, blue);
            assert_eq!(result.red.reactor_core, red);
            assert!(stop_without_next);
        }
        let (result, stop_without_next) = evaluate_match_result(13, Some(13), 0, 500);
        let result = result.expect("core knockout produces a match result");
        assert_eq!(result.winner, Winner::Red);
        assert!(!stop_without_next);
    }

    #[test]
    fn evaluate_match_result_double_ko_is_always_draw() {
        for (round, blue, red) in [(8, 0, -200), (13, -300, -50), (5, 0, 0)] {
            let (result, stop_without_next) = evaluate_match_result(round, Some(13), blue, red);
            let result = result.expect("mutual knockout produces a match result");
            assert_eq!(result.round, round);
            assert_eq!(result.winner, Winner::Draw);
            assert!(!stop_without_next);
        }
    }

    #[test]
    fn evaluate_match_result_single_ko_and_ongoing() {
        let (blue_win, stop_blue) = evaluate_match_result(10, Some(13), 100, -50);
        assert_eq!(blue_win.expect("blue wins").winner, Winner::Blue);
        assert!(!stop_blue);

        let (red_win, stop_red) = evaluate_match_result(13, Some(13), 0, 50);
        assert_eq!(red_win.expect("red wins").winner, Winner::Red);
        assert!(!stop_red);

        let (ongoing, stop_ongoing) = evaluate_match_result(12, Some(13), 402, 12);
        assert!(ongoing.is_none());
        assert!(!stop_ongoing);
    }
}
