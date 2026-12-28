//! Unified combat damage pipeline (`DamageHit` -> `damage_targets` -> `strike` -> `perform_damage`).
//!
//! Every combat hit enters through [`DamageHit`] and resolves through a single
//! target-collection and life-deduction path. Staged combat modifiers (shields,
//! executes, damage sharing, flat armor, reactive triggers, lifesteal, chain
//! hits, hit buffs/terrains, and secondary waves) attach at the marked hook
//! points without duplicating deduction or splash iteration.

use super::*;

/// Per-target damage re-evaluation source when a splash hit computes damage
/// per struck actor (selecting each target's physical domain).
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) enum SkillDamage {
    /// Standard skill or skill-backed projectile damage.
    Skill { skill_ref: SkillRef },
    /// Ramped laser skill damage at ramp step `blow`.
    Laser { skill_ref: SkillRef, blow: usize },
}

/// Distinguishes primary hits from follow-up hits (chain hops and secondary
/// splashes) so reactive damage rules do not recurse unintentionally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum HitKind {
    /// Standard primary skill, projectile, laser, or sweep hit.
    Primary,
    /// Delayed chain-bounce hit (runs hit callbacks, never starts nested chains).
    ChainHop,
    /// Secondary splash hit (skips hit callbacks and nested secondary splashes).
    SecondarySplash,
}

/// Unified descriptor for a single combat hit entering the damage pipeline.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a hit carries independent boolean routing flags"
)]
pub(in crate::fight) struct DamageHit {
    /// Direct cause recorded in MCFR events even when `source` is `None`.
    pub(in crate::fight) cause: Option<ObjectRef>,
    /// Owning attacker object, or `None` for unowned team hits.
    pub(in crate::fight) source: Option<ObjectRef>,
    /// Team under which the hit is recorded.
    pub(in crate::fight) source_team: u32,
    /// Team whose opponents are targeted (read from the owner at impact time).
    pub(in crate::fight) team: u32,
    /// Which teams' actors can be struck (opponents only or both sides).
    pub(in crate::fight) effect: EffectTarget,
    pub(in crate::fight) amount: i64,
    /// Damage source classification used for mitigation rules.
    pub(in crate::fight) provider: Provider,
    /// Projectile carrying this hit, if any.
    pub(in crate::fight) projectile: Option<ObjectRef>,
    /// Flat skill slot index on the owning attacker, if any.
    pub(in crate::fight) skill_slot: Option<u16>,
    /// Primary aimed target, or `None` for pure area hits.
    pub(in crate::fight) aimed: Option<FightActorRef>,
    /// 2D splash centre in raw Q32.32 metres.
    pub(in crate::fight) center_q32: (i64, i64),
    /// Optional 3D altitude of the detonation centre (Q32.32 metres), used for
    /// exact 3D shield containment checks on shield-surface detonations.
    pub(in crate::fight) center_y_q32: Option<i64>,
    /// Whether splash damage can hit buildings in addition to units.
    pub(in crate::fight) strikes_buildings: bool,
    pub(in crate::fight) splash_radius: i64,
    pub(in crate::fight) reach: Reach,
    /// Optional per-target damage evaluator re-run for each struck actor.
    pub(in crate::fight) skill_damage: Option<SkillDamage>,
    /// Pipeline classification gating reactive follow-up rules.
    pub(in crate::fight) kind: HitKind,
    /// Pre-selected enemy battlefield shield intercepted by this hit (e.g.
    /// projectile surface collision or skill shield targeting).
    pub(in crate::fight) shield: Option<u64>,
}

impl DamageHit {
    pub(in crate::fight) fn recorded_source(&self) -> Option<ObjectRef> {
        self.cause.or(self.source)
    }

    /// Constructs a direct skill hit owned by `attacker` at `skill_slot`,
    /// targeting `aimed_domain`.
    pub(in crate::fight) fn of_skill(
        attacker: &Actor,
        skill_slot: u16,
        (aimed, aimed_domain): (FightActorRef, UnitDomain),
        amount: i64,
    ) -> Self {
        Self {
            cause: None,
            source: Some(attacker.object_ref()),
            source_team: attacker.placement.team,
            team: attacker.placement.team,
            effect: EffectTarget::Opponent,
            amount,
            provider: Provider::Skill {
                melee: attacker.rules.attack.melee,
            },
            projectile: None,
            skill_slot: Some(skill_slot),
            aimed: Some(aimed),
            center_q32: (attacker.x_q32, attacker.z_q32),
            center_y_q32: None,
            strikes_buildings: true,
            splash_radius: attacker.stats.splash_radius(),
            reach: Reach::Domain(aimed_domain),
            skill_damage: None,
            kind: HitKind::Primary,
            shield: None,
        }
    }

    /// Constructs a projectile impact hit at the projectile's current 3D
    /// coordinates.
    pub(in crate::fight) fn of_projectile(
        projectile: &Projectile,
        aimed: FightActorRef,
        amount: i64,
        reach: Reach,
    ) -> Self {
        Self {
            cause: None,
            source: Some(projectile.object_ref()),
            source_team: projectile.team,
            team: projectile.team,
            effect: EffectTarget::Opponent,
            amount,
            provider: Provider::Projectile,
            projectile: Some(projectile.object_ref()),
            skill_slot: None,
            aimed: Some(aimed),
            center_q32: (projectile.x_q32, projectile.z_q32),
            center_y_q32: None,
            strikes_buildings: true,
            splash_radius: 0,
            reach,
            skill_damage: None,
            kind: HitKind::Primary,
            shield: None,
        }
    }

    /// 2D circle reach test using Q32.32 fast-sqrt magnitude: true when
    /// `distance(center, (x, z)) - radius_q32 <= range_q32`.
    fn reaches(&self, x_q32: i64, z_q32: i64, radius_q32: i64, range_q32: i64) -> bool {
        let (center_x_q32, center_z_q32) = self.center_q32;
        native_q32_magnitude(
            x_q32.saturating_sub(center_x_q32),
            z_q32.saturating_sub(center_z_q32),
        )
        .saturating_sub(radius_q32)
            <= range_q32
    }

    /// Returns whether a non-hidden unit falls within `splash_q32` edge distance.
    fn splashes(&self, unit: &Actor, splash_q32: i64) -> bool {
        unit.visibility != Visibility::Hide
            && self.reaches(
                unit.x_q32,
                unit.z_q32,
                space_to_q32(unit.rules.collision_radius()),
                splash_q32,
            )
    }
}

/// Classification of the damage source for mitigation rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum Provider {
    /// Projectile impact.
    Projectile,
    /// Direct skill hit, distinguishing melee vs. ranged skills.
    Skill { melee: bool },
    /// Battlefield power (`battle_skill`) area hit.
    BattleSkill {
        /// Bypasses personal energy shields (`direct_hit` in `ModPack`).
        direct_hit: bool,
        /// Ignores battlefield dome shields (`crosses_shields` in `ModPack`).
        crosses_shields: bool,
    },
}

impl Provider {
    /// Returns whether this hit counts as ranged/remote for remote
    /// damage-reduction modifiers.
    const fn remote(self) -> bool {
        matches!(self, Self::Projectile | Self::Skill { melee: false })
    }
}

/// Team filter for area damage: opposing teams only, or all teams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub(in crate::fight) enum EffectTarget {
    Opponent,
    Both,
}

impl EffectTarget {
    const fn strikes(self, hitter: u32, team: u32) -> bool {
        match self {
            Self::Opponent => hitter != team,
            Self::Both => true,
        }
    }
}

/// Domain filter specifying which units a hit can affect.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub(in crate::fight) enum Reach {
    /// Attacker's configured target domains (ground, air, or both).
    Targets(AttackTargets),
    /// Single domain only (used when a dual-domain shot locks onto a target's
    /// domain so its splash remains in that domain).
    Domain(UnitDomain),
}

impl Reach {
    pub(in crate::fight) const fn touches(self, domain: UnitDomain) -> bool {
        match (self, domain) {
            (Self::Targets(targets), UnitDomain::Ground) => targets.ground,
            (Self::Targets(targets), UnitDomain::Air) => targets.air,
            (Self::Domain(UnitDomain::Ground), UnitDomain::Ground)
            | (Self::Domain(UnitDomain::Air), UnitDomain::Air) => true,
            (Self::Domain(_), _) => false,
        }
    }
}

/// Per-target outcome of applying a hit.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct Stroke {
    /// Actual life removed (recorded in `Damage` events).
    pub(in crate::fight) actual: i64,
    /// Mitigated damage before clamping to remaining life (counted in damage dealt).
    pub(in crate::fight) dealt: i64,
    /// Amplified damage before flat reduction (counted in damage taken stats).
    pub(in crate::fight) taken: i64,
    /// Whether the target is dead/destroyed after this stroke.
    pub(in crate::fight) killed: bool,
    /// Whether the target was alive when the hit arrived (dead targets are skipped).
    pub(in crate::fight) reached_alive: bool,
    /// Death position when this stroke killed a unit.
    pub(in crate::fight) death: Option<QVec3>,
    /// Destruction position when this stroke destroyed a building.
    pub(in crate::fight) fallen: Option<QVec3>,
}

/// Aggregate result returned by a performed hit for caller event ordering.
#[derive(Debug, Default)]
pub(in crate::fight) struct Struck {
    /// All struck targets in strike order.
    pub(in crate::fight) targets: Vec<FightActorRef>,
    /// Combined deaths and building destructions in strike order.
    pub(in crate::fight) ends: Vec<(FightActorRef, QVec3)>,
    /// Total life removed across the hit (units and buildings).
    pub(in crate::fight) lost: i64,
    /// Life removed from non-building unit targets across the hit.
    pub(in crate::fight) unit_lost: i64,
    /// Battlefield shield that intercepted or absorbed part of this hit (e.g.
    /// splash overlap beside a shield), recorded on `ProjectileRemoved`.
    pub(in crate::fight) absorbed_by: Option<ObjectRef>,
}

impl Simulation {
    /// Returns the domain of `target` (buildings are always `UnitDomain::Ground`).
    pub(in crate::fight) fn domain_of(&self, target: FightActorRef) -> UnitDomain {
        match target {
            FightActorRef::Unit(id) => self
                .actors
                .get(&id)
                .map_or(UnitDomain::Ground, |actor| actor.domain),
            FightActorRef::Building(_) => UnitDomain::Ground,
        }
    }

    /// Collects all actors struck by `hit` in deterministic strike order.
    ///
    /// Single-target hits (`splash_radius == 0`) take their living aimed target
    /// without a spatial query; splash hits gather all eligible units and
    /// targetable buildings within `splash_radius` in target-tree order.
    pub(in crate::fight) fn damage_targets(&self, hit: &DamageHit) -> Result<Vec<FightActorRef>> {
        if hit.splash_radius == 0 {
            return Ok(hit
                .aimed
                .filter(|&target| self.fight_actor_is_alive(target))
                .into_iter()
                .collect());
        }
        let splash_q32 = space_to_q32(hit.splash_radius);
        if let Some(FightActorRef::Building(building_id)) = hit.aimed {
            let building = self
                .buildings
                .iter()
                .find(|building| building.building_id == building_id)
                .ok_or_else(|| Error::new("damage target building is absent"))?;
            let reached = hit.reaches(
                building.position.x,
                building.position.z,
                building.bounds_width / 2,
                splash_q32,
            );
            if !hit.reach.touches(UnitDomain::Ground) {
                return Ok(if reached {
                    vec![FightActorRef::Building(building_id)]
                } else {
                    Vec::new()
                });
            }
            let struck = self
                .target_search_order()
                .into_iter()
                .filter(|(team, _)| hit.effect.strikes(hit.team, *team))
                .flat_map(|(_, candidates)| candidates)
                .filter(|candidate| match *candidate {
                    FightActorRef::Unit(unit_id) => {
                        let unit = &self.actors[&unit_id];
                        unit.alive()
                            && hit.reach.touches(unit.domain)
                            && hit.splashes(unit, splash_q32)
                    }
                    FightActorRef::Building(other_id) => self
                        .buildings
                        .iter()
                        .find(|other| other.building_id == other_id)
                        .is_some_and(|other| {
                            building_alive(other)
                                && other.targetable
                                && hit.reaches(
                                    other.position.x,
                                    other.position.z,
                                    other.bounds_width / 2,
                                    splash_q32,
                                )
                        }),
                })
                .collect::<Vec<_>>();
            return Ok(struck);
        }
        let splash_reaches_buildings =
            hit.strikes_buildings && hit.splash_radius > 0 && hit.reach.touches(UnitDomain::Ground);
        let strikes_towers = !matches!(hit.provider, Provider::BattleSkill { .. });
        let struck = self
            .target_search_order()
            .into_iter()
            .filter(|(team, _)| hit.effect.strikes(hit.team, *team))
            .flat_map(|(_, candidates)| candidates)
            .filter(|candidate_ref| match *candidate_ref {
                FightActorRef::Unit(candidate_id) => {
                    let candidate = &self.actors[&candidate_id];
                    candidate.alive()
                        && hit.reach.touches(candidate.domain)
                        && hit.splashes(candidate, splash_q32)
                }
                FightActorRef::Building(building_id) => {
                    splash_reaches_buildings
                        && (strikes_towers || !self.is_tower(FightActorRef::Building(building_id)))
                        && self
                            .buildings
                            .iter()
                            .find(|building| building.building_id == building_id)
                            .is_some_and(|building| {
                                building_alive(building)
                                    && building.targetable
                                    && hit.reaches(
                                        building.position.x,
                                        building.position.z,
                                        building.bounds_width / 2,
                                        splash_q32,
                                    )
                            })
                }
            })
            .collect::<Vec<_>>();
        Ok(struck)
    }

    /// Applies one hit to `target` (unit or building), splitting damage across
    /// any active `ShareDamage` squad link group before applying mitigation.
    pub(in crate::fight) fn strike(
        &mut self,
        target: FightActorRef,
        source: Option<ObjectRef>,
        source_team: u32,
        hit: (i64, bool),
        provider: Provider,
    ) -> Result<Vec<(FightActorRef, Stroke)>> {
        if self.fight_actor(target).is_some_and(|actor| !actor.alive) {
            return Ok(Vec::new());
        }
        if let FightActorRef::Unit(unit_id) = target
            && let Some(members) = self.squad_links.shared_damage_members(unit_id)
        {
            // Divide by the full active group size until end-of-tick death
            // cleanup removes fallen members: a same-tick follow-up hit still
            // uses the pre-cleanup denominator and skips already-dead members.
            let count = i64::try_from(members.len())
                .map_err(|_| Error::new("squad link group size exceeds i64"))?;
            let (amount, amplified) = hit;
            let share = amount / count;
            if share < 1 {
                return Ok(Vec::new());
            }
            let mut strokes = Vec::with_capacity(members.len());
            for member_id in members {
                if !self.actors.get(&member_id).is_some_and(Actor::alive) {
                    continue;
                }
                let member = FightActorRef::Unit(member_id);
                let stroke =
                    self.strike_target(member, source, source_team, (share, amplified), provider)?;
                strokes.push((member, stroke));
            }
            return Ok(strokes);
        }
        let stroke = self.strike_target(target, source, source_team, hit, provider)?;
        // Future hook: reactive on-be-hit callbacks.
        Ok(vec![(target, stroke)])
    }

    /// Computes `(damage_taken_stat, mitigated_damage)` for a unit hit,
    /// applying multiplicative damage-taken modifiers, flat armor (withheld
    /// while travelling in from a flank, floored at 1 for positive hits), and
    /// stealth zeroing.
    fn first_hit(
        &self,
        unit_id: u64,
        (amount, amplified): (i64, bool),
        provider: Provider,
    ) -> Result<(i64, i64)> {
        let unit = self
            .actors
            .get(&unit_id)
            .ok_or_else(|| Error::new("damage target unit is absent"))?;
        let (taken, mut amount) = if amplified {
            let terrain_remote_reduction_q32 = self.terrains.remote_damage_reduction_q32(unit_id);
            unit.stats.apply_damage_taken_rate_with_terrain(
                amount,
                provider.remote(),
                terrain_remote_reduction_q32,
            )?
        } else {
            (amount, amount)
        };
        if amount >= 1 && !self.is_travelling(unit_id) {
            let armor = unit.stats.flat_armor(self.is_tech_disabled(unit_id));
            if armor > 0 {
                amount = amount.saturating_sub(armor).max(1);
            }
        }
        let amount = if unit.visibility == Visibility::Stealth {
            0
        } else {
            amount
        };
        Ok((taken, amount))
    }

    /// Deducts resolved damage from a unit's life (or absorbs it in an active
    /// personal energy shield when `!bypass_personal_shield`), recording
    /// attribution, firing `OnDamaged` behavior transitions on HP loss, and
    /// queueing death cleanup when life reaches zero.
    pub(in crate::fight) fn land(
        &mut self,
        unit_id: u64,
        recorded_source: Option<(Option<ObjectRef>, u32)>,
        (amount, taken): (i64, i64),
        bypass_personal_shield: bool,
    ) -> Result<Stroke> {
        let (previous_life, visibility) = {
            let unit = self
                .actors
                .get(&unit_id)
                .ok_or_else(|| Error::new("damage target unit is absent"))?;
            (unit.life, unit.visibility)
        };
        if !bypass_personal_shield
            && visibility != Visibility::Stealth
            && let Some(actual) = self.absorb_personal_shield(unit_id, amount)
        {
            return Ok(Stroke {
                actual,
                dealt: amount,
                taken,
                killed: false,
                reached_alive: previous_life > 0,
                death: None,
                fallen: None,
            });
        }
        let unit = self
            .actors
            .get_mut(&unit_id)
            .ok_or_else(|| Error::new("damage target unit is absent"))?;
        if unit.visibility != Visibility::Stealth {
            unit.life = unit.life.saturating_sub(amount).max(0);
        }
        let actual = previous_life - unit.life;
        if actual > 0 {
            unit.last_damage_source = recorded_source.or(unit.last_damage_source);
        }
        let killed = unit.life == 0 && previous_life > 0;
        let death = (unit.life == 0).then(|| QVec3 {
            x: unit.x_q32,
            y: space_to_q32(unit_height(unit.domain)),
            z: unit.z_q32,
        });
        if killed {
            self.on_actor_dead(unit_id);
            let lethal_attacker = recorded_source
                .and_then(|(src, _)| src)
                .filter(|src| src.kind == ObjectKind::Unit)
                .map(|src| src.id);
            self.on_behaviors_target_killed(unit_id, lethal_attacker)?;
        } else if actual > 0 {
            self.on_behaviors_unit_damaged(unit_id)?;
        }
        Ok(Stroke {
            actual,
            dealt: amount,
            taken,
            killed: death.is_some(),
            reached_alive: previous_life > 0,
            death,
            fallen: None,
        })
    }

    pub(in crate::fight) fn strike_target(
        &mut self,
        target: FightActorRef,
        source: Option<ObjectRef>,
        source_team: u32,
        (amount, amplified): (i64, bool),
        provider: Provider,
    ) -> Result<Stroke> {
        match target {
            FightActorRef::Unit(unit_id) => {
                let (taken, amount) = self.first_hit(unit_id, (amount, amplified), provider)?;
                let bypass_personal_shield = matches!(
                    provider,
                    Provider::BattleSkill {
                        direct_hit: true,
                        ..
                    }
                );
                self.land(
                    unit_id,
                    Some((source, source_team)),
                    (amount, taken),
                    bypass_personal_shield,
                )
            }
            FightActorRef::Building(building_id) => {
                let (amount, taken) = if amplified {
                    self.construction_damage_taken(building_id, amount)?
                } else {
                    (amount, amount)
                };
                let building = self
                    .buildings
                    .iter_mut()
                    .find(|building| building.building_id == building_id)
                    .ok_or_else(|| Error::new("damage target building is absent"))?;
                let damage =
                    i32::try_from(amount).map_err(|_| Error::new("building damage exceeds i32"))?;
                let previous_life = building.life.current;
                building.life.current = building.life.current.saturating_sub(damage).max(0);
                let destroyed = previous_life > 0 && building.life.current == 0;
                if destroyed {
                    building.targetable = false;
                }
                let stroke = Stroke {
                    actual: i64::from(previous_life - building.life.current),
                    dealt: amount,
                    taken,
                    killed: building.life.current == 0,
                    reached_alive: previous_life > 0,
                    death: None,
                    fallen: destroyed.then_some(building.position),
                };
                if destroyed {
                    self.dead_actors.push(target);
                }
                Ok(stroke)
            }
        }
    }

    /// Resolves `hit` against all reached targets, emitting `Damage` events in
    /// strike order and returning deaths/falls for phase-ordered emission.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn perform_damage(
        &mut self,
        hit: DamageHit,
        events: &mut Vec<Event>,
    ) -> Result<Struck> {
        let attacker_unit_id = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)
            .map(|source| source.id);
        let crosses_shields = matches!(
            hit.provider,
            Provider::BattleSkill {
                crosses_shields: true,
                ..
            }
        ) || attacker_unit_id
            .and_then(|id| self.actors.get(&id))
            .is_some_and(|actor| actor.rules.attack.crosses_shields);
        if self.shields.has_battle_shields() && !crosses_shields && hit.splash_radius == 0 {
            let blocking_shield = hit
                .shield
                .filter(|&sid| self.shields.is_active(sid))
                .or_else(|| {
                    if hit.projectile.is_some() {
                        return None;
                    }
                    let attacker_id = attacker_unit_id?;
                    let target = hit.aimed.filter(|&t| self.fight_actor_is_alive(t))?;
                    let pos = self.fight_actor_3d_pos(target)?;
                    self.blocking_shield_for_hit(attacker_id, hit.team, pos)
                });
            if let Some(shield_id) = blocking_shield {
                let amount = match hit.aimed {
                    Some(aimed) => self.target_hit_damage(&hit, aimed)?,
                    None => hit.amount,
                };
                let mut struck = Struck::default();
                let actual = self.damage_battle_shield(
                    shield_id,
                    hit.projectile,
                    hit.recorded_source(),
                    hit.source_team,
                    hit.skill_slot,
                    amount,
                    events,
                )?;
                if actual > 0 {
                    struck.absorbed_by = Some(ObjectRef::new(ObjectKind::Shield, shield_id));
                }
                self.dispatch_post_hit_rules(&hit, &mut struck, actual, events)?;
                if hit.kind == HitKind::Primary
                    && let Some(attacker_id) = attacker_unit_id
                {
                    self.dispatch_on_hit_buff_triggers(
                        attacker_id,
                        hit.source_team,
                        &[],
                        hit.center_q32,
                        true,
                        events,
                    )?;
                }
                if hit.kind == HitKind::Primary
                    && hit.skill_slot.is_some()
                    && let Some(attacker_id) = attacker_unit_id
                {
                    self.on_behaviors_primary_hit(attacker_id)?;
                }
                return Ok(struck);
            }
        }
        let mut targets = self.damage_targets(&hit)?;
        let (shield_absorbed, splash_absorbed_by, hit_any_shield) =
            self.resolve_splash_shields(&hit, crosses_shields, &mut targets, None, events)?;
        let had_targets = !targets.is_empty();
        let mut struck =
            self.strike_targets_with_shield_absorbed(&hit, targets, shield_absorbed, events)?;
        struck.absorbed_by = splash_absorbed_by;
        if hit.kind == HitKind::Primary
            && hit.splash_radius > 0
            && self.hit_ignites_oil(&hit)
            && let Some(igniter) = hit.recorded_source()
        {
            self.ignite_oils_in_circle(
                igniter,
                hit.source_team,
                hit.center_q32,
                space_to_q32(hit.splash_radius),
            )?;
        }
        if had_targets || !hit_any_shield {
            self.dispatch_secondary_splashes(&hit, &mut struck, events)?;
        }
        if (had_targets || hit_any_shield)
            && hit.kind == HitKind::Primary
            && hit.skill_slot.is_some()
            && let Some(attacker_id) = attacker_unit_id
        {
            self.on_behaviors_primary_hit(attacker_id)?;
        }
        Ok(struck)
    }

    /// Filters `targets` against active enemy battlefield shields not containing
    /// `hit`'s center, optionally drops `excluded_targets` (for secondary splash
    /// main-target exclusion), and drains every intersecting enemy shield in
    /// standing/active-list order BEFORE exposed targets are struck.
    pub(in crate::fight) fn resolve_splash_shields(
        &mut self,
        hit: &DamageHit,
        crosses_shields: bool,
        targets: &mut Vec<FightActorRef>,
        excluded_targets: Option<&[FightActorRef]>,
        events: &mut Vec<Event>,
    ) -> Result<(i64, Option<ObjectRef>, bool)> {
        if !self.shields.has_battle_shields() || crosses_shields || hit.splash_radius <= 0 {
            if let Some(excluded) = excluded_targets {
                targets.retain(|target| !excluded.contains(target));
            }
            return Ok((0, None, false));
        }
        let center_y_q32 = hit.center_y_q32.unwrap_or_else(|| {
            hit.aimed.map_or(0, |target| {
                space_to_q32(unit_height(self.domain_of(target)))
            })
        });
        let center_pos = (hit.center_q32.0, center_y_q32, hit.center_q32.1);
        let mut aimed_blocker = None;
        let primary_shield = hit.shield.filter(|&sid| self.shields.is_active(sid));
        targets.retain(|&target| {
            let Some(tpos) = self.fight_actor_3d_pos(target) else {
                return false;
            };
            if let Some(sid) = primary_shield
                && self
                    .shields
                    .get(sid)
                    .is_some_and(|s| s.contains_3d(tpos.0, tpos.1, tpos.2))
            {
                return false;
            }
            if let Some(sid) = self
                .shields
                .first_blocking_enemy_shield(hit.team, center_pos, tpos)
            {
                // A secondary target's body can overlap the splash even when
                // its shield does not. Only a block on the aimed target can
                // drain a shield beyond the blast radius.
                if hit.aimed == Some(target) {
                    aimed_blocker = Some(sid);
                }
                false
            } else {
                true
            }
        });
        if let Some(excluded) = excluded_targets {
            targets.retain(|target| !excluded.contains(target));
        }
        let shields_to_hit = self.shields.enemy_shields_for_splash(
            hit.team,
            center_pos,
            space_to_q32(hit.splash_radius),
            primary_shield,
            aimed_blocker.as_slice(),
        );
        let mut shield_absorbed = 0_i64;
        let mut last_absorbed_by = None;
        let mut hit_any_shield = false;
        for shield_id in shields_to_hit {
            let amount = match hit.aimed {
                Some(aimed) => self.target_hit_damage(hit, aimed)?,
                None => hit.amount,
            };
            let actual = self.damage_battle_shield(
                shield_id,
                hit.projectile,
                hit.recorded_source(),
                hit.source_team,
                hit.skill_slot,
                amount,
                events,
            )?;
            hit_any_shield = true;
            shield_absorbed = shield_absorbed.saturating_add(actual);
            if actual > 0 {
                last_absorbed_by = Some(ObjectRef::new(ObjectKind::Shield, shield_id));
            }
        }
        Ok((shield_absorbed, last_absorbed_by, hit_any_shield))
    }

    pub(in crate::fight) fn strike_targets_with_shield_absorbed(
        &mut self,
        hit: &DamageHit,
        targets: Vec<FightActorRef>,
        shield_absorbed: i64,
        events: &mut Vec<Event>,
    ) -> Result<Struck> {
        let mut struck = Struck::default();
        for target in targets {
            if self.try_pre_damage(hit, target, &mut struck, events)? {
                if let FightActorRef::Unit(target_id) = target {
                    self.record_behavior_hit(hit, target_id);
                }
                continue;
            }
            let amount = self.target_hit_damage(hit, target)?;
            if amount < 1 {
                struck.targets.push(target);
                continue;
            }
            let strokes = self.strike(
                target,
                hit.source,
                hit.source_team,
                (amount, true),
                hit.provider,
            )?;
            struck.targets.push(target);
            for (reached, stroke) in strokes {
                self.count_hit(hit.source, hit.source_team, reached, &stroke)?;
                self.turned_unit_fell(reached, &stroke);
                struck.lost += stroke.actual;
                if let FightActorRef::Unit(reached_id) = reached {
                    struck.unit_lost += stroke.actual;
                    if stroke.reached_alive {
                        self.record_behavior_hit(hit, reached_id);
                    }
                }
                if stroke.actual > 0 {
                    self.trace_cause(reached, hit.recorded_source(), hit.source_team, &stroke);
                    events.push(event(
                        hit.projectile,
                        hit.recorded_source(),
                        Some(hit.source_team),
                        Some(reached.object_ref()),
                        EventPayload::Damage {
                            amount: i32::try_from(stroke.actual)
                                .map_err(|_| Error::new("damage exceeds i32"))?,
                            skill_slot: hit.skill_slot,
                        },
                    ));
                }
                if let Some(position) = stroke.death {
                    struck.ends.push((reached, position));
                }
                if let Some(position) = stroke.fallen {
                    struck.ends.push((reached, position));
                }
            }
        }
        self.dispatch_post_hit_rules(hit, &mut struck, shield_absorbed, events)?;
        self.on_behaviors_lethal_hit(hit, &mut struck, events)?;
        if hit.kind != HitKind::SecondarySplash
            && let Some(attacker_id) = hit
                .source
                .filter(|source| source.kind == ObjectKind::Unit)
                .map(|source| source.id)
        {
            let struck_targets = struck.targets.clone();
            for &target in &struck_targets {
                if let FightActorRef::Unit(target_id) = target {
                    self.dispatch_on_be_hit_buff_triggers(target_id, attacker_id, events)?;
                }
            }
            self.dispatch_on_hit_buff_triggers(
                attacker_id,
                hit.source_team,
                &struck_targets,
                hit.center_q32,
                hit.kind == HitKind::Primary,
                events,
            )?;
        }
        Ok(struck)
    }

    /// Preserves MCFR damage-cause attribution through deferred death callbacks.
    pub(in crate::fight) fn trace_cause(
        &mut self,
        target: FightActorRef,
        source: Option<ObjectRef>,
        team: u32,
        stroke: &Stroke,
    ) {
        match target {
            FightActorRef::Unit(id) => {
                self.actors
                    .get_mut(&id)
                    .expect("damaged unit")
                    .last_damage_source = Some((source, team));
            }
            FightActorRef::Building(id) if stroke.fallen.is_some() => {
                self.fallen_sources.insert(id, (source, team));
            }
            FightActorRef::Building(_) => {}
        }
    }

    pub(in crate::fight) fn record_deaths(
        &self,
        deaths: Vec<(u64, QVec3)>,
        events: &mut Vec<Event>,
    ) {
        for (dead_id, position) in deaths {
            let (source, source_team_id) = self.actors[&dead_id]
                .last_damage_source
                .map_or((None, None), |(source, team_id)| (source, Some(team_id)));
            events.push(event(
                Some(ObjectRef::new(ObjectKind::Unit, dead_id)),
                source,
                source_team_id,
                None,
                EventPayload::UnitDied {
                    position,
                    reason: mechcore_mcfr::UnitDeathReason::Combat,
                },
            ));
        }
    }

    /// Returns whether `hit` originates from a skill whose damage ignites oil.
    fn hit_ignites_oil(&self, hit: &DamageHit) -> bool {
        match hit.skill_damage {
            Some(SkillDamage::Skill { skill_ref } | SkillDamage::Laser { skill_ref, .. }) => self
                .skill_attack_rules(skill_ref)
                .is_some_and(|attack| attack.fire_damage),
            None => hit.source.is_some_and(|src| {
                let owner = match src.kind {
                    ObjectKind::Unit => FightActorRef::Unit(src.id),
                    ObjectKind::Building => FightActorRef::Building(src.id),
                    _ => return false,
                };
                let slot = usize::from(hit.skill_slot.unwrap_or(0));
                let skill_ref = self.skill_at_slot(owner, slot);
                self.skill_attack_rules(skill_ref)
                    .is_some_and(|attack| attack.fire_damage)
            }),
        }
    }

    /// Computes `skill_ref`'s hit damage against a target in `domain`.
    pub(in crate::fight) fn skill_damage_against(
        &self,
        skill_ref: SkillRef,
        domain: UnitDomain,
    ) -> Result<i64> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Building(id), _) => Ok(self
                .constructions
                .active
                .get(&id)
                .map_or(0, |construction| construction.attack_damage)),
            (FightActorRef::Unit(actor_id), SkillSlot::Main) => {
                let actor = self
                    .actors
                    .get(&actor_id)
                    .ok_or_else(|| Error::new("skill owner is absent"))?;
                Ok(actor.stats.attack_damage_against(domain))
            }
            (FightActorRef::Unit(actor_id), SkillSlot::Extra(idx)) => Ok(self
                .extra_skills
                .get(&actor_id)
                .and_then(|list| list.get(idx))
                .map_or(0, |cfg| cfg.attack.base_damage)),
        }
    }

    fn target_hit_damage(&self, hit: &DamageHit, target: FightActorRef) -> Result<i64> {
        let Some(skill_damage) = hit.skill_damage else {
            return Ok(hit.amount);
        };
        let domain = self.domain_of(target);
        match skill_damage {
            SkillDamage::Skill { skill_ref } => self.skill_damage_against(skill_ref, domain),
            SkillDamage::Laser { skill_ref, blow } => {
                self.laser_damage_against(skill_ref, blow, domain)
            }
        }
    }

    pub(in crate::fight) fn direct_effect(
        &mut self,
        actor_id: u64,
        target: FightActorRef,
        skill_slot: usize,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let skill_ref = SkillRef::main(FightActorRef::Unit(actor_id));
        let amount = self.skill_damage_against(skill_ref, self.domain_of(target))?;
        self.blow(
            skill_ref,
            0,
            skill_slot,
            target,
            amount,
            Some(SkillDamage::Skill { skill_ref }),
            events,
        )
    }

    /// Resolves a direct strike dealing an explicit `amount` under the group
    /// slot at `offset` (e.g., control-beam direct damage).
    pub(in crate::fight) fn direct_effect_dealing(
        &mut self,
        (skill_ref, offset): (SkillRef, usize),
        target: FightActorRef,
        amount: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let skill_slot = self.skill_slot(skill_ref) + offset;
        self.blow(skill_ref, offset, skill_slot, target, amount, None, events)
    }

    /// Resolves a direct skill blow through the single damage pipeline.
    #[allow(clippy::too_many_arguments)]
    fn blow(
        &mut self,
        skill_ref: SkillRef,
        slot_offset: usize,
        skill_slot: usize,
        target: FightActorRef,
        amount: i64,
        skill_damage: Option<SkillDamage>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a building strike is not supported"))?;
        let skill = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("a striking skill's owner is absent"))?;
        let (splash_radius, impact) = (skill.splash_radius, skill.attack.impact);
        let (attacker_team, attacker_pos) = {
            let attacker = &self.actors[&actor_id];
            (
                attacker.placement.team,
                (
                    attacker.x_q32,
                    space_to_q32(unit_height(attacker.domain)),
                    attacker.z_q32,
                ),
            )
        };
        let target_pos = self.fight_actor_3d_pos(target);
        let selected_shield = target_pos.and_then(|pos| {
            self.blocking_shield_for_skill_hit(skill_ref, slot_offset, actor_id, attacker_team, pos)
        });
        let (center_q32, center_y_q32, hit_shield) = if splash_radius > 0
            && impact.shield_blocks_center
            && let Some(shield_id) = selected_shield
            && let Some(tpos) = target_pos
        {
            let surface = self
                .shields
                .get(shield_id)
                .expect("selected active shield exists")
                .surface_point(tpos, attacker_pos);
            ((surface.0, surface.2), Some(surface.1), Some(shield_id))
        } else if impact.origin == mechcore_modpack::skills::ImpactOrigin::SelfOrigin
            && splash_radius > 0
        {
            ((attacker_pos.0, attacker_pos.2), None, None)
        } else {
            let center = match target {
                FightActorRef::Unit(target_id) => {
                    let aimed = &self.actors[&target_id];
                    (aimed.x_q32, aimed.z_q32)
                }
                FightActorRef::Building(building_id) => self
                    .buildings
                    .iter()
                    .find(|building| building.building_id == building_id)
                    .map(|building| (building.position.x, building.position.z))
                    .ok_or_else(|| Error::new("direct attack target is absent"))?,
            };
            (
                center,
                None,
                (splash_radius == 0).then_some(selected_shield).flatten(),
            )
        };
        let attacker = &self.actors[&actor_id];
        let hit = DamageHit {
            center_q32,
            center_y_q32,
            splash_radius,
            skill_damage,
            shield: hit_shield,
            ..DamageHit::of_skill(
                attacker,
                u16::try_from(skill_slot).expect("skill slot fits u16"),
                (target, self.domain_of(target)),
                amount,
            )
        };
        let struck = self.perform_damage(hit, events)?;
        self.record_ends(struck.ends, events);
        Ok(())
    }

    /// Queues a unit killed this tick for end-of-tick death cleanup.
    pub(in crate::fight) fn on_actor_dead(&mut self, unit_id: u64) {
        self.dead_actors.push(FightActorRef::Unit(unit_id));
        // Future hook: fatal-damage deferred death listeners.
    }

    /// Emits `UnitDied` and `BuildingDestroyed` events in strike order.
    pub(in crate::fight) fn record_ends(
        &self,
        ends: Vec<(FightActorRef, QVec3)>,
        events: &mut Vec<Event>,
    ) {
        for (target, position) in ends {
            match target {
                FightActorRef::Unit(dead_id) => {
                    self.record_deaths(vec![(dead_id, position)], events);
                }
                FightActorRef::Building(building_id) => events.push(event(
                    Some(ObjectRef::new(ObjectKind::Building, building_id)),
                    self.fallen_sources[&building_id].0,
                    Some(self.fallen_sources[&building_id].1),
                    None,
                    EventPayload::BuildingDestroyed {
                        position,
                        reason: mechcore_mcfr::BuildingDestroyedReason::Combat,
                    },
                )),
            }
        }
    }

    fn laser_damage_against(
        &self,
        skill_ref: SkillRef,
        blow: usize,
        against: UnitDomain,
    ) -> Result<i64> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a building laser is not supported"))?;
        let actor = &self.actors[&actor_id];
        Ok(actor.stats.laser_damage(&actor.rules, blow, against))
    }

    /// Resolves the `blow`th ramped laser hit from `skill_ref` at group `member`.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn laser_effect(
        &mut self,
        skill_ref: SkillRef,
        member: usize,
        blow: usize,
        target: FightActorRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a building laser is not supported"))?;
        let damage = self.laser_damage_against(skill_ref, blow, self.domain_of(target))?;
        let skill_slot = u16::try_from(self.skill_slot(skill_ref) + member)
            .map_err(|_| Error::new("a skill slot is outside u16"))?;
        let (attacker_ref, attacker_team, attacker_pos) = {
            let attacker = &self.actors[&actor_id];
            (
                attacker.object_ref(),
                attacker.placement.team,
                (
                    attacker.x_q32,
                    space_to_q32(unit_height(attacker.domain)),
                    attacker.z_q32,
                ),
            )
        };
        let splash_radius = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("laser owner is absent"))?
            .splash_radius;
        let target_pos = self.fight_actor_3d_pos(target);
        let selected_shield = target_pos.and_then(|pos| {
            self.blocking_shield_for_skill_hit(skill_ref, member, actor_id, attacker_team, pos)
        });
        if splash_radius > 0 {
            let (center_q32, center_y_q32, hit_shield) = if let Some(shield_id) = selected_shield
                && let Some(tpos) = target_pos
            {
                let surface = self
                    .shields
                    .get(shield_id)
                    .expect("selected active shield exists")
                    .surface_point(tpos, attacker_pos);
                ((surface.0, surface.2), Some(surface.1), Some(shield_id))
            } else {
                let center = match target {
                    FightActorRef::Unit(target_id) => {
                        let aimed = &self.actors[&target_id];
                        (aimed.x_q32, aimed.z_q32)
                    }
                    FightActorRef::Building(building_id) => self
                        .buildings
                        .iter()
                        .find(|building| building.building_id == building_id)
                        .map(|building| (building.position.x, building.position.z))
                        .ok_or_else(|| Error::new("laser target is absent"))?,
                };
                (center, None, None)
            };
            let attacker = &self.actors[&actor_id];
            let hit = DamageHit {
                center_q32,
                center_y_q32,
                splash_radius,
                skill_damage: Some(SkillDamage::Laser { skill_ref, blow }),
                shield: hit_shield,
                ..DamageHit::of_skill(
                    attacker,
                    skill_slot,
                    (target, self.domain_of(target)),
                    damage,
                )
            };
            let struck = self.perform_damage(hit, events)?;
            self.record_ends(struck.ends, events);
            return Ok(());
        }
        if let Some(shield_id) = selected_shield
            && let Some(tpos) = target_pos
        {
            if damage < 1 {
                return Ok(());
            }
            let actual = self.damage_battle_shield(
                shield_id,
                None,
                Some(attacker_ref),
                attacker_team,
                Some(skill_slot),
                damage,
                events,
            )?;
            let hit = DamageHit {
                center_q32: (tpos.0, tpos.2),
                splash_radius: 0,
                shield: Some(shield_id),
                ..DamageHit::of_skill(
                    &self.actors[&actor_id],
                    skill_slot,
                    (target, self.domain_of(target)),
                    damage,
                )
            };
            let mut struck = Struck::default();
            self.dispatch_post_hit_rules(&hit, &mut struck, actual, events)?;
            self.on_behaviors_primary_hit(actor_id)?;
            self.record_ends(struck.ends, events);
            return Ok(());
        }
        // Non-splashing lasers strike a single target directly: unit death is
        // emitted before `Damage`, building destruction after it.
        if damage < 1 {
            return Ok(());
        }
        let target_domain = self.domain_of(target);
        let center_q32 = match target {
            FightActorRef::Unit(target_id) => {
                let aimed = &self.actors[&target_id];
                (aimed.x_q32, aimed.z_q32)
            }
            FightActorRef::Building(building_id) => self
                .buildings
                .iter()
                .find(|building| building.building_id == building_id)
                .map_or((0, 0), |building| {
                    (building.position.x, building.position.z)
                }),
        };
        let hit = DamageHit {
            center_q32,
            splash_radius: 0,
            ..DamageHit::of_skill(
                &self.actors[&actor_id],
                skill_slot,
                (target, target_domain),
                damage,
            )
        };
        let mut struck = Struck::default();
        if self.try_pre_damage(&hit, target, &mut struck, events)? {
            if let FightActorRef::Unit(target_id) = target {
                self.record_behavior_hit(&hit, target_id);
            }
            self.dispatch_post_hit_rules(&hit, &mut struck, 0, events)?;
            self.on_behaviors_lethal_hit(&hit, &mut struck, events)?;
            self.dispatch_secondary_splashes(&hit, &mut struck, events)?;
            self.record_ends(struck.ends, events);
            return Ok(());
        }
        let strokes = self.strike(
            target,
            Some(attacker_ref),
            attacker_team,
            (damage, true),
            Provider::Skill {
                melee: self.actors[&actor_id].rules.attack.melee,
            },
        )?;
        struck.targets.push(target);
        let mut fallen = Vec::new();
        for (reached, stroke) in strokes {
            self.count_hit(Some(attacker_ref), attacker_team, reached, &stroke)?;
            self.turned_unit_fell(reached, &stroke);
            struck.lost += stroke.actual;
            if let FightActorRef::Unit(reached_id) = reached {
                struck.unit_lost += stroke.actual;
                if stroke.reached_alive {
                    self.record_behavior_hit(&hit, reached_id);
                }
            }
            if let Some(position) = stroke.death {
                events.push(event(
                    Some(reached.object_ref()),
                    Some(attacker_ref),
                    Some(attacker_team),
                    None,
                    EventPayload::UnitDied {
                        position,
                        reason: mechcore_mcfr::UnitDeathReason::Combat,
                    },
                ));
            }
            if stroke.actual > 0 {
                events.push(event(
                    None,
                    Some(attacker_ref),
                    Some(attacker_team),
                    Some(reached.object_ref()),
                    EventPayload::Damage {
                        amount: i32::try_from(stroke.actual)
                            .map_err(|_| Error::new("laser damage exceeds i32"))?,
                        skill_slot: Some(skill_slot),
                    },
                ));
            }
            fallen.extend(stroke.fallen.map(|position| (reached, position)));
        }
        self.dispatch_post_hit_rules(&hit, &mut struck, 0, events)?;
        self.on_behaviors_lethal_hit(&hit, &mut struck, events)?;
        self.dispatch_secondary_splashes(&hit, &mut struck, events)?;
        self.on_behaviors_primary_hit(actor_id)?;
        self.record_ends(struck.ends, events);
        for (reached, position) in fallen {
            events.push(event(
                Some(reached.object_ref()),
                Some(attacker_ref),
                Some(attacker_team),
                None,
                EventPayload::BuildingDestroyed {
                    position,
                    reason: mechcore_mcfr::BuildingDestroyedReason::Combat,
                },
            ));
        }
        Ok(())
    }
}
