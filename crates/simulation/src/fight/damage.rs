use super::*;
use crate::{
    data::Index,
    modifier::{EffectProvider, SecondaryDamage},
};

/// Per-target damage re-evaluation source when a hit computes damage per
/// struck actor during splash resolution (updating kill counts mid-splash and
/// selecting each target's domain).
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) enum SkillDamage {
    /// Standard skill or skill-backed projectile damage.
    Skill { skill_ref: SkillRef },
    /// Ramped laser skill damage at ramp step `blow`.
    Laser {
        skill_ref: SkillRef,
        member: usize,
        blow: usize,
    },
}

/// Unified descriptor for a single combat hit entering the damage pipeline.
///
/// Covers direct strikes, projectile impacts, lasers, commander skills, mines,
/// and explosions against both units and buildings via [`Simulation::damage_targets`]
/// and [`Simulation::strike`].
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "a hit's flags are its provider's, independent of each other"
)]
pub(in crate::fight) struct DamageHit {
    /// Direct cause recorded in MCFR events even when `source` is `None`.
    pub(in crate::fight) cause: Option<ObjectRef>,
    /// Owning attacker object, or `None` for team-only unowned hits.
    pub(in crate::fight) source: Option<ObjectRef>,
    /// Team under which the hit is recorded.
    pub(in crate::fight) source_team: u32,
    /// Team whose opponents are targeted (read from the owner at impact time).
    pub(in crate::fight) team: u32,
    /// Which teams' actors can be struck (opponents only or both sides).
    pub(in crate::fight) effect: EffectTarget,
    pub(in crate::fight) amount: i64,
    /// Damage provider classification used for mitigation and tower filtering.
    pub(in crate::fight) provider: Provider,
    /// When true, bypasses personal shields and reactive `BeHit` triggers.
    pub(in crate::fight) direct_hit: bool,
    /// Projectile carrying this hit, if any.
    pub(in crate::fight) projectile: Option<ObjectRef>,
    /// Flat skill slot index on the owning attacker, if any.
    pub(in crate::fight) skill_slot: Option<u16>,
    /// Primary aimed target, or `None` for pure area hits.
    pub(in crate::fight) aimed: Option<FightActorRef>,
    /// 2D splash centre in raw Q32.32 metres.
    pub(in crate::fight) center_q32: (i64, i64),
    /// 3D altitude of the impact point in raw Q32.32 metres (for shield containment).
    pub(in crate::fight) center_y_q32: i64,
    /// Battlefield shield directly struck by this hit (absorbs the entire hit
    /// when `splash_radius == 0`, or acts as the primary shield on splash).
    pub(in crate::fight) shield: Option<u64>,
    /// Whether this hit ignores battlefield shields.
    pub(in crate::fight) crosses_shields: bool,
    /// Whether splash targets are checked against battlefield shields at all
    /// (independent of `crosses_shields`).
    pub(in crate::fight) intercept_shields: bool,
    /// Whether splash damage can hit buildings in addition to units.
    pub(in crate::fight) strikes_buildings: bool,
    pub(in crate::fight) splash_radius: i64,
    /// Whether this hit deals fire damage (igniting oil terrain in its splash).
    pub(in crate::fight) fire: bool,
    /// Override damage dealt to battlefield shields and active personal shields
    /// in place of `amount`.
    pub(in crate::fight) shield_damage: Option<i64>,
    pub(in crate::fight) reach: Reach,
    /// Optional per-target damage evaluator re-run for each struck actor
    /// during `strike_targets` (reflecting mid-splash kills and target domain).
    pub(in crate::fight) skill_damage: Option<SkillDamage>,
}

impl DamageHit {
    pub(super) fn recorded_source(&self) -> Option<ObjectRef> {
        self.cause.or(self.source)
    }

    /// Constructs a direct skill hit owned by `attacker` at `skill_slot`,
    /// targeting `aimed_domain` (non-diffusing splashes affect only the aimed
    /// target's domain).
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
                melee: attacker.skill_melee(skill_slot),
            },
            direct_hit: false,
            projectile: None,
            skill_slot: Some(skill_slot),
            aimed: Some(aimed),
            center_q32: (attacker.x_q32, attacker.z_q32),
            center_y_q32: 0,
            shield: None,
            intercept_shields: true,
            crosses_shields: attacker.skill_attack(skill_slot).crosses_shields,
            strikes_buildings: true,
            splash_radius: attacker.stats.splash_radius(),
            fire: usize::from(skill_slot) < attacker.skills.main_slots()
                && attacker.rules.attack.fire_damage,
            shield_damage: None,
            reach: Reach::Domain(aimed_domain),
            skill_damage: None,
        }
    }

    /// Constructs a projectile impact hit at the projectile's current 3D
    /// coordinates (initially single-target and blocked by shields).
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
            direct_hit: false,
            projectile: Some(projectile.object_ref()),
            skill_slot: None,
            aimed: Some(aimed),
            center_q32: (projectile.x_q32, projectile.z_q32),
            center_y_q32: projectile.y_q32,
            shield: None,
            intercept_shields: true,
            crosses_shields: false,
            strikes_buildings: true,
            splash_radius: 0,
            fire: false,
            shield_damage: None,
            reach,
            skill_damage: None,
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

    /// A hit no object deals, recorded under its team alone: it strikes both
    /// sides, of either domain, over a circle, and aims at nothing.
    pub(in crate::fight) fn unowned(
        team: u32,
        amount: i64,
        center_q32: (i64, i64),
        center_y_q32: i64,
        splash_radius: i64,
    ) -> Self {
        Self {
            cause: None,
            source: None,
            source_team: team,
            team,
            effect: EffectTarget::Both,
            amount,
            provider: Provider::Other,
            direct_hit: false,
            projectile: None,
            skill_slot: None,
            aimed: None,
            center_q32,
            center_y_q32,
            shield: None,
            intercept_shields: true,
            crosses_shields: false,
            strikes_buildings: true,
            splash_radius,
            fire: false,
            shield_damage: None,
            reach: Reach::Targets(AttackTargets {
                ground: true,
                air: true,
            }),
            skill_damage: None,
        }
    }
}

/// Classification of the damage source for mitigation and target-filtering rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum Provider {
    /// Support-unit deployment drop impact.
    SupportUnit,
    /// Commander battle-skill strike.
    CommanderSkill,
    /// Projectile impact.
    Projectile,
    /// Direct skill hit, distinguishing melee vs. ranged skills.
    Skill { melee: bool },
    /// Any other damage source (terrain, buffs, explosions, chains, etc.).
    Other,
}

impl Provider {
    /// Returns whether this hit counts as ranged/remote for remote-damage
    /// reduction modifiers (projectiles and non-melee skills).
    const fn remote(self) -> bool {
        matches!(self, Self::Projectile | Self::Skill { melee: false })
    }

    /// Returns whether this hit is a special attack (battle skills and support
    /// drops), which skips towers during splash target iteration.
    const fn special_attack(self) -> bool {
        matches!(self, Self::SupportUnit | Self::CommanderSkill)
    }
}

/// Team filter for area damage: opposing teams only, or all teams.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::fight) enum EffectTarget {
    Opponent,
    Both,
}

impl EffectTarget {
    /// Whether a hit of this team's strikes an object of that one.
    const fn strikes(self, hitter: u32, team: u32) -> bool {
        match self {
            Self::Opponent => hitter != team,
            Self::Both => true,
        }
    }
}

/// Domain filter specifying which units a hit can affect.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) enum Reach {
    /// Attacker's configured target domains (ground, air, or both).
    Targets(AttackTargets),
    /// Single domain only (used when a dual-domain shot locks onto a target's
    /// domain so its splash remains in that domain).
    Domain(UnitDomain),
}

/// Per-target outcome of applying a hit.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct Stroke {
    /// Actual life or shield energy removed (recorded in `Damage` events).
    pub(in crate::fight) actual: i64,
    /// Mitigated damage before clamping to remaining life (counted in max damage dealt).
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
///
/// Deaths and building destructions are returned rather than emitted inline so
/// callers (e.g. projectiles) can emit removal events in their required order.
#[derive(Debug, Default)]
pub(in crate::fight) struct Struck {
    /// All struck targets in strike order, passed to hit-effect callbacks.
    pub(in crate::fight) targets: Vec<FightActorRef>,
    pub(in crate::fight) deaths: Vec<(u64, QVec3)>,
    pub(in crate::fight) fallen: Vec<(u64, QVec3)>,
    /// Combined deaths and building destructions in strike order.
    pub(in crate::fight) ends: Vec<(FightActorRef, QVec3)>,
    /// Total life and shield energy removed across the hit.
    pub(in crate::fight) lost: i64,
    /// Last battlefield shield that absorbed energy from this hit chain.
    pub(in crate::fight) shield: Option<u64>,
}

impl Struck {
    /// Takes on another hit's deaths and falls after its own: those a hit
    /// effect's hits dealt.
    pub(in crate::fight) fn absorb_ends(&mut self, other: Self) {
        self.deaths.extend(other.deaths);
        self.fallen.extend(other.fallen);
        self.ends.extend(other.ends);
    }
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
    ///
    /// # Errors
    ///
    /// Refuses an aimed building absent from the fight.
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
            // Splash aimed at a building hits eligible units and targetable
            // buildings interleaved in target-tree order.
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
        // Splash hits gather all eligible non-hidden units and (when ground is
        // touched and `strikes_buildings` is set) targetable buildings in
        // target-tree order.
        let splash_reaches_buildings =
            hit.strikes_buildings && hit.splash_radius > 0 && hit.reach.touches(UnitDomain::Ground);
        let struck = self
            .target_search_order()
            .into_iter()
            .filter(|(team, _)| hit.effect.strikes(hit.team, *team))
            .flat_map(|(_, candidates)| candidates)
            .filter(|candidate_ref| match *candidate_ref {
                FightActorRef::Unit(candidate_id) => {
                    let candidate = &self.actors[&candidate_id];
                    candidate.alive()
                        // Splash hits strike only targets actually within the
                        // splash radius (an off-target splash can miss its aimed unit).
                        && hit.reach.touches(candidate.domain)
                        && hit.splashes(candidate, splash_q32)
                }
                FightActorRef::Building(building_id) => {
                    splash_reaches_buildings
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

    /// Applies an unowned team-attributed hit (e.g., from fire terrain or a
    /// periodic buff tick) to `target`, updating stats and emitting damage and
    /// death events while preserving the caller's `direct_hit` flag.
    pub(in crate::fight) fn hit_with_no_object(
        &mut self,
        target: FightActorRef,
        (team, cause): (u32, Option<ObjectRef>),
        hit: (i64, bool),
        direct_hit: bool,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        for (struck, stroke) in self.strike(
            target,
            None,
            team,
            hit,
            (Provider::Other, false, direct_hit),
            events,
        )? {
            self.count_hit(None, team, struck, &stroke)?;
            self.turned_unit_fell(struck, &stroke);
            if stroke.actual > 0 {
                self.trace_cause(struck, cause, team, &stroke);
                events.push(event(
                    None,
                    cause,
                    Some(team),
                    Some(struck.object_ref()),
                    EventPayload::Damage {
                        amount: i32::try_from(stroke.actual)
                            .map_err(|_| Error::new("damage exceeds i32"))?,
                        skill_slot: None,
                    },
                ));
            }
            if let Some(position) = stroke.death {
                self.record_ends(vec![(struck, position)], events);
            }
        }
        Ok(())
    }

    /// Applies one hit to `target` (unit or building), returning the resulting
    /// [`Stroke`]s (either for `target` alone, or split across living members
    /// of a `DamageShare` group in group order).
    ///
    /// `hit.1` (`amplified`) controls whether target damage-taken rate
    /// modifiers apply.
    pub(in crate::fight) fn strike(
        &mut self,
        target: FightActorRef,
        source: Option<ObjectRef>,
        source_team: u32,
        hit: (i64, bool),
        (provider, can_disable_tech, direct_hit): (Provider, bool, bool),
        events: &mut Vec<Event>,
    ) -> Result<Vec<(FightActorRef, Stroke)>> {
        // Ignore already-dead targets (e.g. overlapping terrain ticks before
        // deferred death cleanup removes them).
        if self.fight_actor(target).is_some_and(|actor| !actor.alive) {
            return Ok(Vec::new());
        }
        // For a living unit in a `DamageShare` group: compute mitigated damage
        // on the primary target, divide by total group size (including dead
        // members), and apply the integer share to each living member in group
        // order without further mitigation or re-sharing (dead shares are lost).
        if let FightActorRef::Unit(unit_id) = target
            && self.actors.get(&unit_id).is_some_and(Actor::alive)
            && let Some(members) = self.sharing_group(unit_id)
        {
            let (_, amount) = self.first_hit(unit_id, hit, provider)?;
            let count = i64::try_from(members.len()).map_err(|_| Error::new("group too large"))?;
            let share = math::q32_div(amount << 32, count << 32) >> 32;
            let mut strokes = Vec::with_capacity(members.len());
            for member in members {
                if !self.actors[&member].alive() {
                    continue;
                }
                let stroke = self.land(
                    member,
                    Some((source, source_team)),
                    // Shared damage creates a fresh non-direct hit even when
                    // triggered by a direct buff tick.
                    (share, share, false),
                    events,
                )?;
                self.after_hit(
                    FightActorRef::Unit(member),
                    source,
                    can_disable_tech,
                    false,
                    &stroke,
                    events,
                )?;
                strokes.push((FightActorRef::Unit(member), stroke));
            }
            return Ok(strokes);
        }
        let stroke = self.strike_target(
            target,
            source,
            source_team,
            hit,
            (provider, direct_hit),
            events,
        )?;
        self.after_hit(
            target,
            source,
            can_disable_tech,
            direct_hit,
            &stroke,
            events,
        )?;
        Ok(vec![(target, stroke)])
    }

    /// Invokes reactive `BeHit` callbacks on a living unit after a non-direct
    /// hit from `source`.
    fn after_hit(
        &mut self,
        target: FightActorRef,
        source: Option<ObjectRef>,
        can_disable_tech: bool,
        direct_hit: bool,
        stroke: &Stroke,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if let (FightActorRef::Unit(id), Some(attacker)) = (target, source)
            && stroke.reached_alive
            && !direct_hit
        {
            self.on_mech_be_hit(id, attacker, can_disable_tech, events)?;
        }
        Ok(())
    }

    /// Computes `(damage_taken_stat, mitigated_damage)` for a unit hit:
    /// applies amplify-damage and matching remote damage-taken modifiers when
    /// `amplified` is set, then applies flat damage reduction (clamped to >= 1
    /// for positive hits, bypassed for `SupportUnit` drops) and zeroes actual
    /// damage dealt to stealthed units while retaining `taken`.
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
        let (taken, amount) = if amplified {
            unit.stats
                .apply_damage_taken_rate(amount, provider.remote())?
        } else {
            (amount, amount)
        };
        let amount = if unit.visibility == Visibility::Stealth {
            0
        } else {
            reduced(amount, unit.stats.reduce_damage(), provider)
        };
        Ok((taken, amount))
    }

    /// Deducts resolved damage from a unit's personal shield (when available
    /// and `!direct_hit`) or life (skipping stealthed units), firing life-change
    /// and death hooks. `recorded_source` updates `last_damage_source` only
    /// when the caller emits a traced hit (untraced life-share hits pass `None`).
    pub(in crate::fight) fn land(
        &mut self,
        unit_id: u64,
        recorded_source: Option<(Option<ObjectRef>, u32)>,
        (amount, taken, direct_hit): (i64, i64, bool),
        events: &mut Vec<Event>,
    ) -> Result<Stroke> {
        let unit = self
            .actors
            .get_mut(&unit_id)
            .ok_or_else(|| Error::new("damage target unit is absent"))?;
        let previous_life = unit.life;
        if let Some(shield) = unit.shield.as_mut()
            && !direct_hit
            && amount >= 1
            && shield.available()
        {
            let absorbed = shield.energy.min(amount);
            shield.energy -= absorbed;
            // Record last-damage attribution even when the personal shield absorbs the hit.
            unit.last_damage_source = recorded_source.or(unit.last_damage_source);
            return Ok(Stroke {
                actual: absorbed,
                dealt: amount,
                taken,
                killed: false,
                reached_alive: previous_life > 0,
                death: None,
                fallen: None,
            });
        }
        if unit.visibility != Visibility::Stealth {
            unit.life = unit.life.saturating_sub(amount).max(0);
        }
        let actual = previous_life - unit.life;
        if actual > 0 {
            unit.last_damage_source = recorded_source.or(unit.last_damage_source);
        }
        let killed = unit.life == 0 && previous_life > 0;
        // Fire life-change hooks immediately after life deduction, before death queueing.
        if actual > 0 {
            self.on_life_change(unit_id, events)?;
        }
        let unit = &self.actors[&unit_id];
        let death = (unit.life == 0).then(|| QVec3 {
            x: unit.x_q32,
            y: space_to_q32(unit_height(unit.domain)),
            z: unit.z_q32,
        });
        if killed {
            self.on_actor_dead(unit_id)?;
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
        (provider, direct_hit): (Provider, bool),
        events: &mut Vec<Event>,
    ) -> Result<Stroke> {
        match target {
            FightActorRef::Unit(unit_id) => {
                let (taken, amount) = self.first_hit(unit_id, (amount, amplified), provider)?;
                self.land(
                    unit_id,
                    Some((source, source_team)),
                    (amount, taken, direct_hit),
                    events,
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
                // Queue destroyed buildings for deferred end-of-tick death
                // cleanup (including tower-loss debuff application).
                if destroyed {
                    self.dead_actors.push(target);
                }
                Ok(stroke)
            }
        }
    }

    /// Runs post-life-loss callbacks on `unit_id`: on-damaged buff triggers
    /// and immediate life-change listeners.
    pub(in crate::fight) fn on_life_change(
        &mut self,
        unit_id: u64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        self.add_damaged_buffs(unit_id, events)?;
        self.fsm_on_life_changed(unit_id)
    }

    /// Resolves `hit` against battlefield shields, all reached targets, hit
    /// effects, and any secondary damage wave.
    ///
    /// Emits `Damage` events in strike order and returns deaths and building
    /// destructions for the caller to emit at the appropriate point.
    pub(in crate::fight) fn perform_damage(
        &mut self,
        hit: DamageHit,
        events: &mut Vec<Event>,
    ) -> Result<Struck> {
        // Single-target hit absorbed by a shield: deal damage to the shield,
        // dispatch hit effects with an empty actor list, then run secondary damage.
        if let Some(shield) = hit.shield
            && hit.splash_radius == 0
        {
            let mut struck = Struck::default();
            let damage = self.hit_shield(shield, &hit, events)?;
            struck.lost = damage;
            if damage > 0 {
                struck.shield = Some(shield);
            }
            // Dispatch shield energy removed with an empty target slice so
            // hit effects (e.g., lifesteal, projectile stack resets) still run.
            let effects = self.dispatch_hit_damage(&hit, (&[], damage, false), events)?;
            struck.absorb_ends(effects);
            if let Some(secondary) = self.secondary_damage_of(&hit) {
                self.perform_secondary(&hit, secondary, &mut struck, events)?;
            }
            return Ok(struck);
        }
        let mut targets = self.damage_targets(&hit)?;
        let mut shield = None;
        let mut energy_taken = 0;
        if hit.splash_radius > 0 {
            for standing in self.shields_in_the_way(&hit, &mut targets) {
                let taken = self.hit_shield(standing, &hit, events)?;
                energy_taken += taken;
                if taken > 0 {
                    shield = Some(standing);
                }
            }
        }
        let mut struck = self.strike_targets(&hit, targets, energy_taken, events)?;
        struck.shield = shield;
        if let Some(secondary) = self.secondary_damage_of(&hit) {
            self.perform_secondary(&hit, secondary, &mut struck, events)?;
        }
        Ok(struck)
    }

    /// Returns a skill's override damage against shields, if configured.
    pub(in crate::fight) fn skill_shield_damage(&self, skill_ref: SkillRef) -> Option<i64> {
        let FightActorRef::Unit(actor_id) = skill_ref.owner else {
            return None;
        };
        let actor = self.actors.get(&actor_id)?;
        match skill_ref.slot {
            SkillSlot::Main => actor.rules.main_shield_damage,
            SkillSlot::Extra(index) => actor
                .skills
                .extras
                .get(index)
                .and_then(|extra| extra.rules.shield_damage),
        }
    }

    /// Returns whether the skill originating `hit` can disable target technologies.
    fn hit_can_disable_tech(&self, hit: &DamageHit, secondary: bool) -> bool {
        let (Some(owner), Some(slot)) = (hit.source, hit.skill_slot) else {
            return false;
        };
        if owner.kind != ObjectKind::Unit {
            return false;
        }
        self.can_disable_target_tech(
            self.skill_at_slot(FightActorRef::Unit(owner.id), usize::from(slot)),
            secondary,
        )
    }

    /// Applies `hit` to each target in `targets` in order, ignites oil if
    /// `hit.fire` is set, and dispatches skill hit-effect callbacks.
    pub(in crate::fight) fn strike_targets(
        &mut self,
        hit: &DamageHit,
        targets: Vec<FightActorRef>,
        energy_taken: i64,
        events: &mut Vec<Event>,
    ) -> Result<Struck> {
        // Combine actor life removed with shield energy already taken for
        // downstream hit effects such as lifesteal.
        let mut struck = Struck {
            lost: energy_taken,
            ..Struck::default()
        };
        for target in targets {
            // Special attacks (battle skills and support drops) skip towers.
            if hit.provider.special_attack() && self.is_tower(target) {
                continue;
            }
            // Pre-hit execute/cull effects run before normal damage; a culled
            // target takes no further damage from this hit.
            let culled = self.cull(hit, target, events)?;
            let (carrier, skill_slot) = if culled.is_some() {
                (None, None)
            } else {
                (hit.projectile, hit.skill_slot)
            };
            let strokes = if let Some(stroke) = culled {
                vec![(target, stroke)]
            } else {
                // Skip damage application and attacker registration when
                // effective damage is below 1. Units with an active personal
                // shield take `shield_damage` when set.
                let amount = match (hit.shield_damage, target) {
                    (Some(damage), FightActorRef::Unit(id))
                        if self.actors[&id]
                            .shield
                            .as_ref()
                            .is_some_and(PersonalShield::available) =>
                    {
                        damage
                    }
                    _ => self.target_hit_damage(hit, target)?,
                };
                if amount < 1 {
                    struck.targets.push(target);
                    continue;
                }
                self.strike(
                    target,
                    hit.source,
                    hit.source_team,
                    (amount, true),
                    (
                        hit.provider,
                        self.hit_can_disable_tech(hit, false),
                        hit.direct_hit,
                    ),
                    events,
                )?
            };
            struck.targets.push(target);
            for (reached, stroke) in strokes {
                self.count_hit(hit.source, hit.source_team, reached, &stroke)?;
                self.turned_unit_fell(reached, &stroke);
                struck.lost += stroke.actual;
                if stroke.actual > 0 {
                    self.trace_cause(reached, hit.recorded_source(), hit.source_team, &stroke);
                    events.push(event(
                        carrier,
                        hit.recorded_source(),
                        Some(hit.source_team),
                        Some(reached.object_ref()),
                        EventPayload::Damage {
                            amount: i32::try_from(stroke.actual)
                                .map_err(|_| Error::new("damage exceeds i32"))?,
                            skill_slot,
                        },
                    ));
                }
                let id = match reached {
                    FightActorRef::Unit(id) | FightActorRef::Building(id) => id,
                };
                if let Some(position) = stroke.death {
                    struck.deaths.push((id, position));
                    struck.ends.push((reached, position));
                }
                if let Some(position) = stroke.fallen {
                    struck.fallen.push((id, position));
                    struck.ends.push((reached, position));
                }
            }
        }
        // Ignite oil patches within splash before dispatching hit-effect
        // callbacks (such as spawning new ground fire).
        if hit.fire {
            let (x_q32, z_q32) = hit.center_q32;
            self.ignite_oils_hit(
                (x_q32, z_q32, space_to_q32(hit.splash_radius)),
                hit.team,
                hit.recorded_source()
                    .ok_or_else(|| Error::new("fire hit has no source"))?,
            )?;
        }
        let effects =
            self.dispatch_hit_damage(hit, (&struck.targets, struck.lost, false), events)?;
        struck.absorb_ends(effects);
        Ok(struck)
    }

    /// Pre-hit execution (dead-line) effect for a unit's main skill: instantly
    /// destroys a living target whose remaining life is `<= line.life` (unless
    /// technologies are disabled, or the target has personal shield energy
    /// remaining and `!line.ignores_shield`). Bypasses shields, stealth, and
    /// mitigation, records `line.life` as `taken`, and emits an unattributed
    /// `Damage` event without projectile or skill slot.
    fn cull(
        &mut self,
        hit: &DamageHit,
        target: FightActorRef,
        events: &mut Vec<Event>,
    ) -> Result<Option<Stroke>> {
        let (Some(source), Some(slot), FightActorRef::Unit(unit_id)) =
            (hit.source, hit.skill_slot, target)
        else {
            return Ok(None);
        };
        let Some(owner) = self
            .actors
            .get(&source.id)
            .filter(|_| source.kind == ObjectKind::Unit)
        else {
            return Ok(None);
        };
        let Some(line) = owner.placement.effects.dead_line else {
            return Ok(None);
        };
        if usize::from(slot) >= owner.skills.main_slots() || owner.technology_disabled() {
            return Ok(None);
        }
        let unit = &self.actors[&unit_id];
        // Checks remaining personal shield energy regardless of whether the
        // shield is currently enabled: a disabled shield with energy still blocks culling.
        let shielded = unit.shield.as_ref().is_some_and(|shield| shield.energy > 0);
        if (shielded && !line.ignores_shield) || !unit.alive() || unit.life > line.life {
            return Ok(None);
        }
        let unit = self
            .actors
            .get_mut(&unit_id)
            .expect("actor identity is stable");
        let life = unit.life;
        unit.life = 0;
        unit.last_damage_source = Some((hit.source, hit.source_team));
        let death = QVec3 {
            x: unit.x_q32,
            y: space_to_q32(unit_height(unit.domain)),
            z: unit.z_q32,
        };
        self.on_life_change(unit_id, events)?;
        self.on_actor_dead(unit_id)?;
        Ok(Some(Stroke {
            actual: life,
            dealt: life,
            taken: line.life,
            killed: true,
            reached_alive: true,
            death: Some(death),
            fallen: None,
        }))
    }

    /// Returns the active secondary-damage configuration for a unit's main
    /// skill hit when enabled and technologies are not disabled (remains
    /// enabled until death deactivation).
    fn secondary_damage_of(&self, hit: &DamageHit) -> Option<SecondaryDamage> {
        let source = hit
            .source
            .filter(|source| source.kind == ObjectKind::Unit)?;
        let owner = self.actors.get(&source.id)?;
        (hit.skill_slot == Some(0)
            && owner.skills.main.secondary_damage_enabled
            && !owner.technology_disabled())
        .then_some(owner.placement.effects.secondary_damage)
        .flatten()
    }

    /// Executes secondary splash damage around the primary impact point in the
    /// aimed target's current domain (excluding targets already hit by the
    /// primary wave unless `secondary.hits_main_target` is set). Optionally
    /// scales damage by tower attack-damage buffs and propagates `buffed` as
    /// the target-amplification flag.
    fn perform_secondary(
        &mut self,
        hit: &DamageHit,
        secondary: SecondaryDamage,
        struck: &mut Struck,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let owner = hit.source.expect("a second damage has its unit").id;
        let amount = if secondary.buffed {
            self.actors[&owner].stats.overlays.scaled_by_buffs_of(
                super::tower::SOURCE,
                Index::AttackDamage,
                secondary.damage,
            )
        } else {
            secondary.damage
        };
        let around = DamageHit {
            amount,
            splash_radius: secondary.splash_radius,
            reach: hit
                .aimed
                .map_or(hit.reach, |target| Reach::Domain(self.domain_of(target))),
            skill_damage: None,
            ..*hit
        };
        // Filter out shield-covered actors, drop already-struck primary
        // targets unless `hits_main_target` is set, and damage intersecting
        // shields before damaging actors.
        let mut targets = self.damage_targets(&around)?;
        let shields = self.shields_in_the_way(&around, &mut targets);
        targets.retain(|target| secondary.hits_main_target || !struck.targets.contains(target));
        for shield in shields {
            if self.hit_shield(shield, &around, events)? > 0 {
                // A projectile removal names the last shield its damage
                // chain took energy from, including secondary damage.
                struck.shield = Some(shield);
            }
        }
        let mut lost = 0;
        for &target in &targets {
            if amount < 1 {
                continue;
            }
            let strokes = self.strike(
                target,
                hit.source,
                hit.source_team,
                (amount, secondary.buffed),
                (
                    hit.provider,
                    self.hit_can_disable_tech(hit, true),
                    hit.direct_hit,
                ),
                events,
            )?;
            for (reached, stroke) in strokes {
                self.count_hit(hit.source, hit.source_team, reached, &stroke)?;
                self.turned_unit_fell(reached, &stroke);
                lost += stroke.actual;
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
                let id = match reached {
                    FightActorRef::Unit(id) | FightActorRef::Building(id) => id,
                };
                if let Some(position) = stroke.death {
                    struck.deaths.push((id, position));
                    struck.ends.push((reached, position));
                }
                if let Some(position) = stroke.fallen {
                    struck.fallen.push((id, position));
                    struck.ends.push((reached, position));
                }
            }
        }
        // Dispatch hit-effect callbacks for the secondary wave (`secondary = true`).
        let effects = self.dispatch_hit_damage(&around, (&targets, lost, true), events)?;
        struck.absorb_ends(effects);
        Ok(())
    }

    /// Dispatches registered skill hit-effect callbacks on the owning unit's
    /// skill in `hit_provider_order` (returning any deaths/falls caused by
    /// follow-up hit effects).
    ///
    /// For primary projectile hits (`!secondary && hit.provider == Projectile`)
    /// that dealt positive total damage (including shield energy), resets
    /// projectile-hit buff stacks on the owner after running skill callbacks.
    /// Secondary hits (`secondary == true`) update hit history and run lifesteal,
    /// lethal-hit listeners, and secondary-damage buff sources only, skipping chain
    /// hits, additional life-share damage, main-skill ground fire, declarative
    /// main-hit listeners, and projectile stack resets.
    pub(in crate::fight) fn dispatch_hit_damage(
        &mut self,
        hit: &DamageHit,
        (targets, damage, secondary): (&[FightActorRef], i64, bool),
        events: &mut Vec<Event>,
    ) -> Result<Struck> {
        match (hit.source, hit.skill_slot) {
            (Some(owner), Some(slot)) if owner.kind == ObjectKind::Unit => {
                let center = (hit.center_q32.0, hit.center_y_q32, hit.center_q32.1);
                let skill = self.skill_at_slot(FightActorRef::Unit(owner.id), usize::from(slot));
                let main = skill.slot == SkillSlot::Main;
                let mut ends = Struck::default();
                for provider in self.skill(skill).hit_provider_order.clone() {
                    match provider {
                        EffectProvider::Fsm => {
                            self.record_fsm_hits(owner.id, slot, targets);
                        }
                        EffectProvider::LifeSteal => {
                            self.steal_life(owner.id, slot, damage, events)?;
                        }
                        EffectProvider::Buff => self.add_hit_buffs(
                            owner.id,
                            slot,
                            (targets, center),
                            secondary,
                            false,
                            events,
                        )?,
                        EffectProvider::SecondaryDamageIntensify
                            if main
                                && self.actors[&owner.id].secondary_buff_controller
                                    == Some(false) =>
                        {
                            self.add_hit_buffs(
                                owner.id,
                                slot,
                                (targets, center),
                                secondary,
                                true,
                                events,
                            )?;
                        }
                        EffectProvider::IterationHit if !secondary => {
                            let point = self.hit_point(skill, targets, center);
                            self.start_chain(owner.id, slot, targets, (point.0, point.2));
                        }
                        EffectProvider::AdditionalDamage if !secondary => {
                            ends.absorb_ends(
                                self.take_life_share(owner.id, slot, targets, events)?,
                            );
                        }
                        EffectProvider::FireIntensify if main && !secondary => {
                            self.leave_main_fire(skill, hit.aimed, targets, center)?;
                        }
                        EffectProvider::FsmLethalHit => {
                            self.fsm_lethal_hits(owner.id, slot, targets, &mut ends, events)?;
                        }
                        EffectProvider::FsmMainHit if main && !secondary => {
                            self.fsm_notify(owner.id, mechcore_document::FsmEvent::MainHit)?;
                        }
                        _ => {}
                    }
                }
                // Run skill hit callbacks before checking total damage for
                // projectile-hit stack resets (shield hits count toward `damage`).
                if damage > 0
                    && !secondary
                    && hit.provider == Provider::Projectile
                    && let Some(actor) = self.actors.get_mut(&owner.id)
                {
                    actor.reset_stacks_on_projectile_hit()?;
                }
                Ok(ends)
            }
            _ => Ok(Struck::default()),
        }
    }

    /// Spawns ground fire terrain on a primary main-skill hit when the unit
    /// has a main-fire modifier, technologies are enabled, and the aimed target
    /// is not airborne.
    fn leave_main_fire(
        &mut self,
        skill: SkillRef,
        aimed: Option<FightActorRef>,
        targets: &[FightActorRef],
        center: (i64, i64, i64),
    ) -> Result<()> {
        let FightActorRef::Unit(owner) = skill.owner else {
            return Ok(());
        };
        let Some(actor) = self.actors.get(&owner) else {
            return Ok(());
        };
        let Some(fire) = actor.placement.effects.main_fire else {
            return Ok(());
        };
        if actor.technology_disabled() {
            return Ok(());
        }
        // Skip spawning ground fire when the aimed primary target is airborne.
        if aimed
            .and_then(|target| self.fight_actor(target))
            .is_some_and(|view| view.domain == UnitDomain::Air)
        {
            return Ok(());
        }
        let team = actor.placement.team;
        let point = self.hit_point(skill, targets, center);
        let fire = self.unit_fire(owner, fire)?;
        self.add_terrain(
            (team, &format!("unit {owner}")),
            team,
            fire,
            point,
            mechcore_mcfr::TerrainOrigin::Unit {
                owner: ObjectRef::new(ObjectKind::Unit, owner),
            },
        )
    }

    /// Resolves the 3D impact point passed to skill hit effects: returns
    /// `center` if no targets were struck or if `skill`'s lock is on the same
    /// team as the first struck target; otherwise returns the shield entry
    /// point (when targeting a shield), the lock's position (when `lock_target`
    /// is set), or `center`.
    pub(in crate::fight) fn hit_point(
        &self,
        skill: SkillRef,
        targets: &[FightActorRef],
        center: (i64, i64, i64),
    ) -> (i64, i64, i64) {
        match targets.first() {
            None => center,
            Some(&first) => {
                let side = |target| self.fight_actor(target).map(|view| view.team);
                let lock = self.skill(skill).lock_target;
                if lock.is_some_and(|lock| side(lock) == side(first)) {
                    center
                } else {
                    let shield = self.skill(skill).target_shield.map(|(shield, _)| shield);
                    let owner_at = self.position_3d(skill.owner);
                    let locks = self
                        .skill_attacker(skill)
                        .is_some_and(|attacker| attacker.lock_target);
                    match (shield, lock) {
                        (None, Some(lock)) if locks => self.position_3d(lock).unwrap_or(center),
                        (None, _) => center,
                        (Some(shield), lock) => {
                            let inside = lock
                                .and_then(|lock| self.position_3d(lock))
                                .unwrap_or(center);
                            owner_at.map_or(center, |outside| {
                                self.shield_entry_point(shield, inside, outside)
                            })
                        }
                    }
                }
            }
        }
    }

    /// Applies lifesteal healing to `owner_id` equal to
    /// `floor(damage * multiplier_q32)` when lifesteal is registered for `slot`,
    /// the owner is alive and below max life, and not disabled.
    fn steal_life(
        &mut self,
        owner_id: u64,
        slot: u16,
        damage: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let Some(owner) = self.actors.get_mut(&owner_id) else {
            return Ok(());
        };
        let (held_by, _) = owner.skills.at_slot(usize::from(slot));
        if !owner
            .skills
            .get(held_by)
            .hit_provider_order
            .contains(&EffectProvider::LifeSteal)
        {
            return Ok(());
        }
        let Some(lifesteal) = owner.placement.effects.lifesteal else {
            return Ok(());
        };
        // Check whether lifesteal's skill-scope filter admits `slot`.
        let registered = owner.skill_modifier_scope_applies(
            usize::from(slot),
            lifesteal.main_skill_effect,
            lifesteal.extra_skill_effect,
        );
        if !registered {
            return Ok(());
        }
        if lifesteal.can_disable && owner.technology_disabled() {
            return Ok(());
        }
        let max_life = owner.stats.max_life();
        if !owner.alive() || owner.life >= max_life {
            return Ok(());
        }
        let stolen = q32_mul(damage << 32, lifesteal.multiplier_q32) >> 32;
        if stolen < 1 {
            return Ok(());
        }
        self.add_life(owner_id, stolen, events)
    }

    /// Filters battlefield-shield-protected actors out of `targets` and
    /// returns the enemy shields intersecting the hit's splash (plus the main
    /// shield covering the aimed target if present in `targets`). Returns
    /// immediately without modifying `targets` if `!hit.intercept_shields` or
    /// `hit.crosses_shields`.
    pub(in crate::fight) fn shields_in_the_way(
        &self,
        hit: &DamageHit,
        targets: &mut Vec<FightActorRef>,
    ) -> Vec<u64> {
        if !hit.intercept_shields || hit.crosses_shields {
            return Vec::new();
        }
        let (x_q32, z_q32) = hit.center_q32;
        let mut main = hit.shield;
        let mut listed = Vec::new();
        for shield in &self.shield.standing {
            if !shield.active
                || !hit.effect.strikes(hit.team, shield.group)
                || shield.contains(x_q32, hit.center_y_q32, z_q32)
            {
                continue;
            }
            let covered = |target: &FightActorRef| {
                self.fight_actor(*target)
                    .is_some_and(|actor| actor.team == shield.group)
                    && self.shield_holds(shield.id, *target)
            };
            // Only an aimed target actually reached by the hit identifies the
            // primary shield; a missed splash does not adopt a distant target's shield.
            if main.is_none()
                && hit
                    .aimed
                    .is_some_and(|aimed| targets.contains(&aimed) && covered(&aimed))
            {
                main = Some(shield.id);
            }
            targets.retain(|target| !covered(target));
            listed.push(shield);
        }
        listed
            .into_iter()
            .filter(|shield| {
                Some(shield.id) == main
                    || native_q32_magnitude(
                        shield.x_q32.saturating_sub(x_q32),
                        shield.z_q32.saturating_sub(z_q32),
                    )
                    .saturating_sub(shield.radius_q32)
                        <= space_to_q32(hit.splash_radius)
            })
            .map(|shield| shield.id)
            .collect()
    }

    /// Preserves MCFR damage-cause attribution through deferred death callbacks
    /// without polluting combat attacker accounting with terrains or skills.
    fn trace_cause(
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

    /// Records the units a hit killed, each credited to whoever last hurt it.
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

    /// Computes effective damage for an extra skill from its `damage_amount`
    /// (`Flat`, `ByLevel`, `RateOfMain`, or `self_destruct.attack_base`) and
    /// routes it through `policy.modifiers.attributes` (`Main` vs `Own`).
    /// Passing `target = Some(domain)` computes hit damage; `None` computes
    /// normal snapshot damage.
    pub(in crate::fight) fn extra_skill_damage(
        &self,
        actor: &Actor,
        extra: &ExtraSkill,
        skill_ref: SkillRef,
        target: Option<UnitDomain>,
    ) -> Result<i64> {
        use mechcore_document::skills::{AttributeChannelScope, DamageAmount};
        let rules = &extra.rules;
        let base = match &rules.damage_amount {
            Some(DamageAmount::RateOfMain { rate }) => {
                // Truncate Q32.32 scaled base damage before applying stat overlays.
                let unit_base = actor
                    .rules
                    .attack
                    .base_damage
                    .saturating_mul(actor.placement.level);
                q32_mul(unit_base << 32, crate::rules::metres_q32(*rate)) >> 32
            }
            Some(DamageAmount::Flat { value }) => value.saturating_mul(actor.placement.level),
            Some(DamageAmount::ByLevel { values }) => usize::try_from(actor.placement.level - 1)
                .ok()
                .and_then(|level| values.get(level))
                .or_else(|| values.last())
                .copied()
                .unwrap_or(0),
            None => rules.explosion.as_ref().map_or(0, |exp| {
                exp.attack_base.saturating_mul(actor.placement.level)
            }),
        };
        if rules.policy.modifiers.attributes == AttributeChannelScope::Main {
            let stats = self.skill_damage_stats(skill_ref, 0)?;
            match target {
                Some(domain) => stats.damage_from(base, domain),
                None => stats.normal_damage_from(base),
            }
        } else {
            match target {
                Some(domain) => actor
                    .stats
                    .damage_with(base, &extra.skill_corrections, domain),
                None => actor
                    .stats
                    .normal_damage_with(base, &extra.skill_corrections),
            }
        }
    }

    /// Computes `skill_ref`'s hit damage against a target in `domain`.
    pub(in crate::fight) fn skill_damage_against(
        &self,
        skill_ref: SkillRef,
        domain: UnitDomain,
    ) -> Result<i64> {
        match skill_ref.owner {
            FightActorRef::Building(id) => Ok(self
                .constructions
                .get(&id)
                .map_or(0, |construction| construction.attack_damage)),
            FightActorRef::Unit(actor_id) => {
                let actor = self
                    .actors
                    .get(&actor_id)
                    .ok_or_else(|| Error::new("skill owner is absent"))?;
                match skill_ref.slot {
                    SkillSlot::Main => Ok(actor.stats.attack_damage_against(domain)),
                    SkillSlot::Extra(index) => {
                        let extra = actor
                            .skills
                            .extras
                            .get(index)
                            .ok_or_else(|| Error::new("extra skill slot is absent"))?;
                        self.extra_skill_damage(actor, extra, skill_ref, Some(domain))
                    }
                }
            }
        }
    }

    fn target_hit_damage(&self, hit: &DamageHit, target: FightActorRef) -> Result<i64> {
        let Some(skill_damage) = hit.skill_damage else {
            return Ok(hit.amount);
        };
        let domain = self.domain_of(target);
        match skill_damage {
            SkillDamage::Skill { skill_ref } => self.skill_damage_against(skill_ref, domain),
            SkillDamage::Laser {
                skill_ref,
                member,
                blow,
            } => self.laser_damage_against(skill_ref, member, blow, domain),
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
            skill_slot,
            target,
            amount,
            Some(SkillDamage::Skill { skill_ref }),
            events,
        )
    }

    /// Resolves a direct strike from an extra skill at its own flat slot index.
    pub(in crate::fight) fn extra_direct_effect(
        &mut self,
        skill_ref: SkillRef,
        target: FightActorRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let amount = self.skill_damage_against(skill_ref, self.domain_of(target))?;
        let skill_slot = self.skill_slot(skill_ref);
        self.blow(
            skill_ref,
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
        self.blow(skill_ref, skill_slot, target, amount, None, events)
    }

    /// Resolves a direct skill blow: centres splash at the shield entry point
    /// (when `impact.shield_blocks_center` and blocked), the attacker (when
    /// `impact.origin == SelfOrigin`), or the target; starts an expanding wave
    /// when `impact.wave` is configured, otherwise applies damage immediately.
    fn blow(
        &mut self,
        skill_ref: SkillRef,
        skill_slot: usize,
        target: FightActorRef,
        amount: i64,
        skill_damage: Option<SkillDamage>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a construction's strike is not supported"))?;
        let skill = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("a striking skill's owner is absent"))?;
        let (splash_radius, impact) = (skill.splash_radius, skill.attack.impact);
        let shield = if impact.shield_blocks_center {
            self.slot_blow_shield(skill_ref, skill_slot, target)
        } else {
            None
        };
        let attacker = &self.actors[&actor_id];
        let (center_q32, center_y_q32) = if let Some(shield) = shield {
            self.shield_hit_center(skill_ref.owner, target, shield)
        } else if impact.origin == mechcore_document::skills::ImpactOrigin::SelfOrigin
            && splash_radius > 0
        {
            (
                (attacker.x_q32, attacker.z_q32),
                space_to_q32(unit_height(attacker.domain)),
            )
        } else {
            let center_q32 = match target {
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
            (center_q32, self.target_height_q32(target))
        };
        // Construct the direct skill hit.
        let hit = DamageHit {
            center_q32,
            center_y_q32,
            shield,
            splash_radius,
            shield_damage: self.skill_shield_damage(skill_ref),
            skill_damage,
            ..DamageHit::of_skill(
                attacker,
                u16::try_from(skill_slot).expect("skill slot fits u16"),
                (target, self.domain_of(target)),
                amount,
            )
        };
        if let Some(wave) = impact.wave.filter(|_| splash_radius > 0) {
            return self.start_diffusion(skill_ref, hit, wave);
        }
        let center = (hit.center_q32.0, hit.center_y_q32, hit.center_q32.1);
        let struck = self.perform_damage(hit, events)?;
        self.extra_hit_effect(skill_ref, &struck.targets, center, events)?;
        // Record deaths and building destructions in strike order; end-of-tick
        // ordering moves them into the deferred death-cleanup phase.
        self.record_ends(struck.ends, events);
        Ok(())
    }

    /// A beam that a shield takes in place of its target.
    pub(in crate::fight) fn beam_at_shield(
        &mut self,
        (skill_ref, skill_slot): (SkillRef, u16),
        target: FightActorRef,
        shield: u64,
        damage: i64,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a construction's beam is not supported"))?;
        let splash_radius = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("beam owner is absent"))?
            .splash_radius;
        let (center_q32, center_y_q32) = self.shield_hit_center(skill_ref.owner, target, shield);
        let attacker = &self.actors[&actor_id];
        let hit = DamageHit {
            center_q32,
            center_y_q32,
            shield: Some(shield),
            intercept_shields: true,
            crosses_shields: false,
            splash_radius,
            // Apply the skill's override shield damage when configured.
            shield_damage: self.skill_shield_damage(skill_ref),
            ..DamageHit::of_skill(
                attacker,
                skill_slot,
                (target, self.domain_of(target)),
                damage,
            )
        };
        let struck = self.perform_damage(hit, events)?;
        self.record_ends(struck.ends, events);
        Ok(())
    }

    /// Computes the 3D outer surface point on `shield` along the line from
    /// `target` toward `owner` (used as splash centre when a skill hits a shield).
    fn shield_hit_center(
        &self,
        owner: FightActorRef,
        target: FightActorRef,
        shield: u64,
    ) -> ((i64, i64), i64) {
        let inside = self.position_3d(target);
        let outside = self.position_3d(owner);
        let (x_q32, y_q32, z_q32) = match (inside, outside) {
            (Some(inside), Some(outside)) => self.shield_entry_point(shield, inside, outside),
            _ => (0, 0, 0),
        };
        ((x_q32, z_q32), y_q32)
    }

    /// Returns the enemy battlefield shield protecting `target` from `actor_id`'s
    /// main skill (unless the attack crosses shields or `actor_id` is inside it).
    pub(in crate::fight) fn blow_shield(
        &self,
        actor_id: u64,
        target: FightActorRef,
    ) -> Option<u64> {
        self.search_target_shield(FightActorRef::Unit(actor_id), target)
    }

    /// Returns the enemy battlefield shield protecting `target` from `skill_ref`
    /// using `skill_ref`'s own range and `crosses_shields` flag.
    pub(in crate::fight) fn skill_blow_shield(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> Option<u64> {
        let attacker = self.skill_attacker(skill_ref)?;
        if attacker.attack.crosses_shields {
            return None;
        }
        let shield = self.target_energy_shield(&attacker, target, attacker.shield_range())?;
        (!self.shield_holds(shield, skill_ref.owner)).then_some(shield)
    }

    /// Returns the enemy battlefield shield protecting `target` from `skill_slot`
    /// of `skill_ref`, using that slot's own effective attack range.
    pub(in crate::fight) fn slot_blow_shield(
        &self,
        skill_ref: SkillRef,
        skill_slot: usize,
        target: FightActorRef,
    ) -> Option<u64> {
        let attacker = self.skill_attacker(skill_ref)?;
        if attacker.attack.crosses_shields {
            return None;
        }
        let range = self
            .slot_attack_range(skill_ref, Some(skill_slot))
            .saturating_add(self.skill_rules(skill_ref).extra_shield_range());
        let shield = self.target_energy_shield(&attacker, target, range)?;
        (!self.shield_holds(shield, skill_ref.owner)).then_some(shield)
    }

    /// Target altitude in raw Q32.32 metres (0 for buildings).
    pub(in crate::fight) fn target_height_q32(&self, target: FightActorRef) -> i64 {
        match target {
            FightActorRef::Unit(id) => self
                .actors
                .get(&id)
                .map_or(0, |actor| space_to_q32(unit_height(actor.domain))),
            FightActorRef::Building(_) => 0,
        }
    }

    /// Schedule cleanup before listeners enqueue deferred effects.
    pub(in crate::fight) fn on_actor_dead(&mut self, unit_id: u64) -> Result<()> {
        self.dead_exits.push(unit_id);
        self.dead_actors.push(FightActorRef::Unit(unit_id));
        self.fsm_notify(unit_id, mechcore_document::FsmEvent::FatalDamage)
    }

    /// Emits `UnitDied` and `BuildingDestroyed` events in strike order (later
    /// moved into the tick's deferred death-cleanup phase).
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

    /// Computes the `blow`th ramped laser hit damage against `against` for a
    /// main or rated extra laser skill.
    fn laser_damage_against(
        &self,
        skill_ref: SkillRef,
        member: usize,
        blow: usize,
        against: UnitDomain,
    ) -> Result<i64> {
        let actor_id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a construction's laser is not supported"))?;
        let actor = &self.actors[&actor_id];
        let stats = self.skill_damage_stats(skill_ref, member)?;
        let SkillSlot::Extra(index) = skill_ref.slot else {
            return Ok(stats.laser_damage(&actor.rules, blow, against));
        };
        let rules = &actor.skills.extras[index].rules;
        let AttackPath::Laser { damage_multipliers } = &rules.attack.path else {
            return Err(Error::new("a laser blow from a skill that is no laser"));
        };
        let Some(mechcore_document::skills::DamageAmount::RateOfMain { rate }) =
            rules.damage_amount
        else {
            return Err(Error::new(
                "an extra laser skill without rate_of_main damage is not measured",
            ));
        };
        Ok(stats.ramped_laser_damage(
            actor.rules.attack.base_damage,
            damage_multipliers,
            (rate, blow),
            (0, against),
            false,
        ))
    }

    /// A beam's blow: the `blow`th of its skill's attack, from the skill
    /// `skill_ref` holds or the `member`th skill of its group, which the
    /// recording names by its own slot.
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
            .ok_or_else(|| Error::new("a construction's laser is not supported"))?;
        let damage = self.laser_damage_against(skill_ref, member, blow, self.domain_of(target))?;
        let skill_slot = u16::try_from(self.skill_slot(skill_ref) + member)
            .map_err(|_| Error::new("a skill slot is outside u16"))?;
        let (attacker_ref, attacker_team) = {
            let attacker = &self.actors[&actor_id];
            (attacker.object_ref(), attacker.placement.team)
        };
        // Splashing lasers resolve through the standard range damage pipeline
        // in target-tree order.
        let splash_radius = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("laser owner is absent"))?
            .splash_radius;
        // Redirect to any enemy battlefield shield protecting `target`.
        if let Some(shield) = self.skill_blow_shield(skill_ref, target) {
            return self.beam_at_shield((skill_ref, skill_slot), target, shield, damage, events);
        }
        if splash_radius > 0 {
            let attacker = &self.actors[&actor_id];
            let center_q32 = match target {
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
            let hit = DamageHit {
                center_q32,
                center_y_q32: self.target_height_q32(target),
                splash_radius,
                skill_damage: Some(SkillDamage::Laser {
                    skill_ref,
                    member,
                    blow,
                }),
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
        // Non-splashing lasers strike a single target directly: unit death is
        // emitted before `Damage`, building destruction after it, and hits
        // below 1 damage are skipped without registering attacker credit.
        if damage < 1 {
            return Ok(());
        }
        let strokes = self.strike(
            target,
            Some(attacker_ref),
            attacker_team,
            (damage, true),
            (
                Provider::Skill {
                    melee: self.actors[&actor_id].skill_melee(skill_slot),
                },
                self.can_disable_target_tech(skill_ref, false),
                false,
            ),
            events,
        )?;
        let (mut lost, mut fallen) = (0, Vec::new());
        for (reached, stroke) in strokes {
            self.count_hit(Some(attacker_ref), attacker_team, reached, &stroke)?;
            self.turned_unit_fell(reached, &stroke);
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
            lost += stroke.actual;
            fallen.extend(stroke.fallen.map(|position| (reached, position)));
        }
        // Apply skill lifesteal from the beam's dealt damage.
        self.steal_life(actor_id, skill_slot, lost, events)?;
        // Emit building destruction (moved into end-of-tick death ordering).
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

/// Applies flat damage reduction to a unit hit: clamps positive hits to at
/// least 1, and skips reduction for `Provider::SupportUnit` drops.
fn reduced(amount: i64, reduction: i64, provider: Provider) -> i64 {
    if amount > 0 && amount - reduction < 1 {
        1
    } else if amount != 0 && provider != Provider::SupportUnit {
        amount - reduction
    } else {
        amount
    }
}
