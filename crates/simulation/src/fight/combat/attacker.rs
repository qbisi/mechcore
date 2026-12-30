//! Owner-agnostic combat view ([`Attacker`]) consumed by skill state machines.
//!
//! Unit coordinates, collision radius, attack/minimum range, attack-angle
//! reference facing, weapon rotation speed, and search eligibility are
//! projected into [`Attacker`] once per query so `skill/` logic remains
//! uniform and extensible to future attacker kinds.

use super::*;
use crate::data::{ProjectileBurstAdd, ProjectileLifeRate};

/// Fallback interval between projectiles in a burst when the configured
/// release interval is non-positive: 0.2 seconds in Q32.32.
const PROJECTILE_INTERVAL_Q32: i64 = 0x3333_3333;

/// Reference facing against which attack-angle checks are measured.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) enum Facing<'a> {
    /// Owner's root body rotation (units without an independent turret/body).
    Root(i64),
    /// Per-weapon rotations (bodied units).
    Weapons(&'a [i64]),
}

impl Facing<'_> {
    /// Returns whether offset `(dx, dz)` lies within `half_angle_mdeg` of the
    /// root rotation or every weapon rotation; empty weapon slices return false.
    pub(in crate::fight) fn faces_offset(self, dx: i64, dz: i64, half_angle_mdeg: i64) -> bool {
        let half_angle_q32 = mdeg_to_degrees_q32(half_angle_mdeg);
        match self {
            Self::Root(rotation) => calculate_angle_q32(rotation, dx, dz).0 <= half_angle_q32,
            Self::Weapons(rotations) => {
                !rotations.is_empty()
                    && rotations
                        .iter()
                        .all(|&rotation| calculate_angle_q32(rotation, dx, dz).0 <= half_angle_q32)
            }
        }
    }
}

/// Edge-to-edge distance check semantics for range queries.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) enum RangeCheck {
    /// Skill range check: inclusive `[min_range, attack_range]`.
    Skill,
    /// Unit self-search range check: strictly inside `attack_range - 1 m`.
    Mech,
}

/// A skill's owner as the skill sees it.
#[derive(Debug, Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "attacker view exposes independent targeting and transform flags"
)]
pub(in crate::fight) struct Attacker<'a> {
    pub(in crate::fight) owner: FightActorRef,
    /// The skill whose view of its owner this is.
    pub(in crate::fight) skill: SkillRef,
    pub(in crate::fight) team: u32,
    /// Current position in space units and Q32.32 metres.
    pub(in crate::fight) x: i64,
    pub(in crate::fight) z: i64,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    /// Tick-start snapshot position and facing used by prepared target searches.
    pub(in crate::fight) query_x_q32: i64,
    pub(in crate::fight) query_z_q32: i64,
    pub(in crate::fight) query_rotation_q32: i64,
    /// Collision radius used for edge-to-edge reach calculations, in space units.
    pub(in crate::fight) radius: i64,
    /// Launch altitude for shots, in space units.
    pub(in crate::fight) y: i64,
    /// Static skill configuration.
    pub(in crate::fight) attack: &'a AttackConfig,
    /// Effective targetable domains after overlay modifiers.
    pub(in crate::fight) targets: AttackTargets,
    /// Per-domain target-search distance score offsets `[ground, air]` in millimetres.
    pub(in crate::fight) score_offset: [i64; 2],
    /// Optional non-default target selection priority policy (side-table backed).
    pub(in crate::fight) target_priority: Option<mechcore_modpack::pack_rules::TargetPriority>,
    /// Additive projectile speed bonus from overlays, in space units per second.
    pub(in crate::fight) projectile_speed_add: i64,
    /// Projectile lifetime multiplier from overlays.
    pub(in crate::fight) projectile_life_rate: ProjectileLifeRate,
    /// Additive burst count, interval, and scatter modifiers from overlays.
    pub(in crate::fight) projectile_burst_add: ProjectileBurstAdd,
    /// Effective homing/target-lock flag after overlay overrides.
    pub(in crate::fight) lock_target: bool,
    /// Effective minimum attack range (base plus overlay bonus), in space units.
    pub(in crate::fight) min_range: i64,
    /// Effective maximum attack range after overlays, in space units.
    pub(in crate::fight) attack_range: i64,
    range_check: RangeCheck,
    /// Effective per-hit damage after overlays.
    pub(in crate::fight) attack_damage: i64,
    /// Effective splash radius (base plus overlay bonus), in space units.
    pub(in crate::fight) splash_radius: i64,
    /// Effective attack interval after overlays, in Q32.32 seconds.
    pub(in crate::fight) attack_interval_q32: i64,
    pub(in crate::fight) facing: Facing<'a>,
    /// Whether weapons rotate on their own transform; non-bodied units measure
    /// attack angles from root facing.
    pub(in crate::fight) has_body: bool,
    /// Per-tick weapon turn speed in Q32.32 degrees.
    pub(in crate::fight) turn_q32: i64,
    /// Optional `(left, right)` angular search window around `query_rotation_q32`:
    /// candidates in range outside this window receive the out-of-range score
    /// penalty. `None` represents a full 360-degree window; arc-limited weapons
    /// use their arc widened by `attack_half_angle`.
    pub(in crate::fight) rotation_window_q32: Option<(i64, i64)>,
    /// Whether target searching is enabled for this owner.
    pub(in crate::fight) searches: bool,
}

impl Attacker<'_> {
    /// Returns whether a target of `radius` at `(x_q32, z_q32)` is within
    /// edge-to-edge attack range.
    pub(in crate::fight) fn reaches(&self, x_q32: i64, z_q32: i64, radius: i64) -> bool {
        self.reaches_within(x_q32, z_q32, radius, self.attack_range)
    }

    pub(in crate::fight) fn reaches_within(
        &self,
        x_q32: i64,
        z_q32: i64,
        radius: i64,
        range: i64,
    ) -> bool {
        let edge_distance_q32 = native_q32_magnitude(
            x_q32.saturating_sub(self.x_q32),
            z_q32.saturating_sub(self.z_q32),
        )
        .saturating_sub(space_to_q32(self.radius))
        .saturating_sub(space_to_q32(radius))
        .max(0);
        match self.range_check {
            RangeCheck::Skill => {
                edge_distance_q32 >= space_to_q32(self.min_range)
                    && edge_distance_q32 <= space_to_q32(range)
            }
            RangeCheck::Mech => fpoint_less_than(
                edge_distance_q32,
                space_to_q32(range).saturating_sub(1_i64 << 32),
            ),
        }
    }

    /// Returns whether `(x_q32, z_q32)` lies within the attack half-angle; a
    /// co-located point yields angle 0 and is always in front.
    pub(in crate::fight) fn faces_point(&self, x_q32: i64, z_q32: i64) -> bool {
        self.facing.faces_offset(
            x_q32.saturating_sub(self.x_q32),
            z_q32.saturating_sub(self.z_q32),
            self.attack.attack_half_angle_mdeg(),
        )
    }

    /// Bearing from this attacker's position to `(x_q32, z_q32)` in Q32.32 degrees.
    pub(in crate::fight) fn bearing_q32(&self, x_q32: i64, z_q32: i64) -> i64 {
        direction_degrees_q32_raw(
            x_q32.saturating_sub(self.x_q32),
            z_q32.saturating_sub(self.z_q32),
        )
    }

    /// Effective number of projectiles fired in one burst.
    pub(in crate::fight) fn projectile_count(&self) -> usize {
        self.projectile_burst_add
            .count(self.attack.projectile_count())
    }

    /// Inter-projectile burst delay in whole logic steps (falling back to
    /// `PROJECTILE_INTERVAL_Q32` when non-positive).
    pub(in crate::fight) fn projectile_interval_steps(&self) -> u64 {
        let duration = self
            .projectile_burst_add
            .duration_q32(time_units_to_seconds_q32(
                self.attack.projectile_release_interval_time_units(),
            ));
        seconds_q32_to_steps(if duration <= 0 {
            PROJECTILE_INTERVAL_Q32
        } else {
            duration
        })
    }

    /// Random target landing scatter radius around the target, in space units.
    pub(in crate::fight) fn projectile_target_offset_radius(&self) -> i64 {
        self.projectile_burst_add
            .random_range(self.attack.projectile_target_offset_radius())
    }

    /// Launch parameters for a projectile fired by this attacker.
    pub(in crate::fight) fn launch(&self) -> Launch {
        Launch {
            owner: self.owner,
            team: self.team,
            x: self.x,
            z: self.z,
            x_q32: self.x_q32,
            y: self.y,
            z_q32: self.z_q32,
            speed: self
                .attack
                .projectile_speed()
                .saturating_add(self.projectile_speed_add),
            life: self
                .projectile_life_rate
                .life(self.attack.projectile_life()),
            interceptible: self.attack.projectile_interceptible(),
            lock_target: self.lock_target,
            climb: self.attack.projectile_pre_flight_height(),
            range: self.attack_range,
        }
    }
}

impl Simulation {
    /// Moves `unit_id` to the end of `active_actors` when it changes teams so
    /// it updates after units already on its new side.
    pub(in crate::fight) fn joins_side_last(&mut self, unit_id: u64) {
        let unit = FightActorRef::Unit(unit_id);
        self.active_actors.retain(|&actor| actor != unit);
        self.active_actors.push(unit);
    }

    /// Returns all units in deterministic update order: initially deployed
    /// units, followed by team-converted units in join order, then any other
    /// dynamically created units in ID order.
    pub(in crate::fight) fn units_in_update_order(&self) -> Vec<u64> {
        let active_units = self
            .active_actors
            .iter()
            .filter_map(|&actor| match actor {
                FightActorRef::Unit(id) => Some(id),
                FightActorRef::Building(_) => None,
            })
            .collect::<BTreeSet<_>>();
        let listed = self.active_actors.iter().filter_map(|&actor| match actor {
            FightActorRef::Unit(id) if self.actors.contains_key(&id) => Some(id),
            _ => None,
        });
        let made = self
            .actors
            .keys()
            .copied()
            .filter(|id| !active_units.contains(id));
        listed.chain(made).collect()
    }

    /// Builds the unit-level [`Attacker`] view used for self-search: live
    /// position and body rotation, 360-degree window, and `RangeCheck::Mech`.
    pub(in crate::fight) fn mech_attacker(&self, actor_id: u64) -> Option<Attacker<'_>> {
        let actor = self.actors.get(&actor_id)?;
        let mut source = self.attacker(FightActorRef::Unit(actor_id))?;
        source.query_x_q32 = actor.x_q32;
        source.query_z_q32 = actor.z_q32;
        source.query_rotation_q32 = actor.body_rotation_q32;
        source.rotation_window_q32 = None;
        source.range_check = RangeCheck::Mech;
        Some(source)
    }

    /// Effective attack range of `actor_id`'s main skill against its currently
    /// locked target's domain (air range when locking an air target, ground
    /// range otherwise), in space units.
    pub(in crate::fight) fn main_attack_range(&self, actor_id: u64) -> i64 {
        let actor = &self.actors[&actor_id];
        actor
            .stats
            .attack_range_against(self.main_lock_domain(actor))
    }

    /// Effective minimum attack range of `actor_id`'s main skill, in space units.
    pub(in crate::fight) fn main_min_range(&self, actor_id: u64) -> i64 {
        let actor = &self.actors[&actor_id];
        actor
            .rules
            .attack
            .min_range()
            .saturating_add(actor.stats.min_range_add())
    }

    /// [`Self::main_attack_range`] in Q32.32 metres.
    pub(in crate::fight) fn main_attack_range_q32(&self, actor_id: u64) -> i64 {
        let actor = &self.actors[&actor_id];
        actor
            .stats
            .attack_range_q32_against(self.main_lock_domain(actor))
    }

    /// Returns the domain of `actor`'s main-skill lock target (defaulting to ground).
    fn main_lock_domain(&self, actor: &Actor) -> UnitDomain {
        self.attack_domain(actor.skills.main.lock_target)
    }

    /// Returns the combat domain of `target` (defaulting to ground when absent).
    pub(in crate::fight) fn attack_domain(&self, target: Option<FightActorRef>) -> UnitDomain {
        target.map_or(UnitDomain::Ground, |target| self.domain_of(target))
    }

    /// Builds the primary [`Attacker`] view for `owner` (unit or armed structure).
    #[allow(
        clippy::too_many_lines,
        reason = "populates attacker view fields for both units and armed structures"
    )]
    pub(in crate::fight) fn attacker(&self, owner: FightActorRef) -> Option<Attacker<'_>> {
        match owner {
            FightActorRef::Unit(id) => {
                let actor = self.actors.get(&id)?;
                let default_frame = actor.default_search_frame(&actor.rules.attack, 0);
                let lock_domain = self.main_lock_domain(actor);
                let attack_domain =
                    if actor.skills.main.named_attack_target() == actor.skills.main.lock_target {
                        lock_domain
                    } else {
                        self.attack_domain(actor.skills.main.named_attack_target())
                    };
                Some(Attacker {
                    owner,
                    skill: SkillRef::main(owner),
                    team: actor.placement.team,
                    x: actor.x,
                    z: actor.z,
                    x_q32: actor.x_q32,
                    z_q32: actor.z_q32,
                    query_x_q32: actor.target_query_x_q32,
                    query_z_q32: actor.target_query_z_q32,
                    query_rotation_q32: default_frame
                        .map_or(actor.target_query_source_rotation_q32, |(rotation, _)| {
                            rotation
                        }),
                    radius: actor.rules.collision_radius(),
                    y: unit_height(actor.domain),
                    attack: &actor.rules.attack,
                    targets: actor.stats.targets(actor.rules.attack.targets),
                    score_offset: if self.is_travelling(id) {
                        [0; 2]
                    } else {
                        actor.stats.score_offset()
                    },
                    target_priority: if self.is_travelling(id) {
                        None
                    } else {
                        self.effective_target_priority(id)
                    },
                    projectile_speed_add: actor.stats.projectile_speed_add(),
                    projectile_life_rate: actor.stats.projectile_life_rate(),
                    projectile_burst_add: actor.stats.projectile_burst_add(),
                    lock_target: actor.stats.lock_target(
                        actor.rules.attack.lock_target,
                        actor.rules.attack.lock_target,
                    ),
                    min_range: actor
                        .rules
                        .attack
                        .min_range()
                        .saturating_add(actor.stats.min_range_add()),
                    attack_range: actor.stats.attack_range_against(lock_domain),
                    range_check: RangeCheck::Skill,
                    attack_damage: actor.stats.attack_damage_against(attack_domain),
                    splash_radius: actor.stats.splash_radius(),
                    attack_interval_q32: actor.stats.attack_interval_q32(),
                    // A standalone weapon's skill faces with its own weapon:
                    // the unit's main skill is the first gun's.
                    facing: if actor.has_body()
                        && (actor.skills.main.standalone() || actor.skills.main.is_alternating())
                    {
                        Facing::Weapons(
                            &actor.skills.main.weapon_rotations_q32
                                [..actor.rules.attack.weapons.weapons_per_member()],
                        )
                    } else if actor.has_body() {
                        Facing::Weapons(&actor.skills.main.weapon_rotations_q32)
                    } else {
                        Facing::Root(actor.body_rotation_q32)
                    },
                    has_body: actor.has_body(),
                    turn_q32: actor.turn_q32(),
                    rotation_window_q32: default_frame.and_then(|(_, window)| window),
                    searches: true,
                })
            }
            FightActorRef::Building(id) => {
                let construction = self.constructions.active.get(&id)?;
                let rotation = construction
                    .skills
                    .main
                    .weapon_rotations_q32
                    .first()
                    .copied()
                    .unwrap_or(0);
                let half = mdeg_to_degrees_q32(construction.attack.attack_half_angle_mdeg());
                Some(Attacker {
                    owner,
                    skill: SkillRef::main(owner),
                    team: construction.team,
                    x: construction.x,
                    z: construction.z,
                    x_q32: construction.x_q32,
                    z_q32: construction.z_q32,
                    query_x_q32: construction.x_q32,
                    query_z_q32: construction.z_q32,
                    query_rotation_q32: rotation,
                    radius: construction.radius,
                    y: 0,
                    attack: &construction.attack,
                    targets: construction.attack.targets,
                    score_offset: [0; 2],
                    target_priority: None,
                    projectile_speed_add: 0,
                    projectile_life_rate: ProjectileLifeRate::default(),
                    projectile_burst_add: ProjectileBurstAdd::default(),
                    lock_target: construction.attack.lock_target,
                    min_range: construction.attack.min_range(),
                    attack_range: construction.attack.range(),
                    range_check: RangeCheck::Skill,
                    attack_damage: construction.attack_damage,
                    splash_radius: construction.attack.splash_radius(),
                    attack_interval_q32: crate::data::attack_interval_property(
                        time_units_to_seconds_q32(construction.attack.interval_time_units()),
                    ),
                    facing: Facing::Weapons(&construction.skills.main.weapon_rotations_q32),
                    has_body: true,
                    turn_q32: construction.turn_q32,
                    rotation_window_q32: Some((half, half)),
                    searches: construction.searches,
                })
            }
        }
    }

    /// Returns effective damage stats for `skill_ref` at group offset `slot`.
    /// Related equipment writes to the main skill only; an EMP-disabled extra
    /// or joined slot finishing an in-flight attack retains its owning
    /// technology's `DamageReduceRateBase` entry.
    pub(in crate::fight) fn skill_damage_stats(
        &self,
        skill_ref: SkillRef,
        slot: usize,
    ) -> Result<std::borrow::Cow<'_, crate::data::Stats>> {
        let id = skill_ref
            .owner
            .unit_id()
            .ok_or_else(|| Error::new("a construction has no unit damage data"))?;
        let actor = &self.actors[&id];
        let skill = self.skill(skill_ref).group_skill(slot);
        let mut stats = std::borrow::Cow::Borrowed(&actor.stats);
        if matches!(skill_ref.slot, SkillSlot::Extra(_)) {
            let source = crate::modifier::RELATED_SOURCE;
            if stats.overlays.has_skill_source(source) {
                stats
                    .to_mut()
                    .overlays
                    .channel(crate::data::Channel::Skill)
                    .withdraw(source);
            }
        }
        if skill.disabled {
            let entries: &[crate::data::Entry] = match skill_ref.slot {
                SkillSlot::Main => &[],
                SkillSlot::Extra(index) => self
                    .extra_skills
                    .get(&id)
                    .and_then(|v| v.get(index))
                    .map_or(&[], |extra| extra.tech_damage_reduce_rate_base.as_slice()),
            };
            if !entries.is_empty() {
                let owned = stats.to_mut();
                for &entry in entries {
                    owned
                        .overlays
                        .channel(crate::data::Channel::Skill)
                        .write(entry);
                }
                owned.refresh(&actor.rules)?;
            } else if let std::borrow::Cow::Owned(owned) = &mut stats {
                owned.refresh(&actor.rules)?;
            }
        } else if let std::borrow::Cow::Owned(owned) = &mut stats {
            owned.refresh(&actor.rules)?;
        }
        Ok(stats)
    }

    /// Looks up a skill's static [`AttackConfig`] without constructing a full
    /// [`Attacker`] view.
    #[inline]
    pub(in crate::fight) fn skill_attack_rules(
        &self,
        skill_ref: SkillRef,
    ) -> Option<&AttackConfig> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => Some(&self.actors.get(&id)?.rules.attack),
            (FightActorRef::Unit(id), SkillSlot::Extra(idx)) => {
                Some(&self.extra_skills.get(&id)?.get(idx)?.attack)
            }
            (FightActorRef::Building(id), SkillSlot::Main) => {
                Some(&self.constructions.active.get(&id)?.attack)
            }
            (FightActorRef::Building(_), SkillSlot::Extra(_)) => None,
        }
    }

    #[inline]
    pub(in crate::fight) fn skill_owner_team(&self, skill_ref: SkillRef) -> Option<u32> {
        match skill_ref.owner {
            FightActorRef::Unit(id) => Some(self.actors.get(&id)?.placement.team),
            FightActorRef::Building(id) => Some(self.constructions.active.get(&id)?.team),
        }
    }

    #[inline]
    pub(in crate::fight) fn skill_has_body(&self, skill_ref: SkillRef) -> Option<bool> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => Some(self.actors.get(&id)?.has_body()),
            (FightActorRef::Unit(id), SkillSlot::Extra(idx)) => {
                let actor = self.actors.get(&id)?;
                let extra = self.extra_skills.get(&id)?.get(idx)?;
                Some(actor.has_body() || extra.own_transform())
            }
            (FightActorRef::Building(id), SkillSlot::Main) => {
                self.constructions.active.contains_key(&id).then_some(true)
            }
            (FightActorRef::Building(_), SkillSlot::Extra(_)) => None,
        }
    }

    #[inline]
    pub(in crate::fight) fn skill_attack_range(&self, skill_ref: SkillRef) -> Option<i64> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => {
                let actor = self.actors.get(&id)?;
                Some(
                    actor
                        .stats
                        .attack_range_against(self.main_lock_domain(actor)),
                )
            }
            (FightActorRef::Building(id), SkillSlot::Main) => {
                Some(self.constructions.active.get(&id)?.attack.range())
            }
            _ => self
                .skill_attacker(skill_ref)
                .map(|attacker| attacker.attack_range),
        }
    }

    #[inline]
    pub(in crate::fight) fn skill_targets(&self, skill_ref: SkillRef) -> Option<AttackTargets> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => {
                let actor = self.actors.get(&id)?;
                Some(actor.stats.targets(actor.rules.attack.targets))
            }
            (FightActorRef::Building(id), SkillSlot::Main) => {
                Some(self.constructions.active.get(&id)?.attack.targets)
            }
            _ => self
                .skill_attacker(skill_ref)
                .map(|attacker| attacker.targets),
        }
    }

    /// Returns whether `skill_ref` may attack a tower or wall `target`.
    /// Main skills always may; extra skills require nonzero attack damage or
    /// bonus shield damage while `target` stands inside a battlefield shield.
    pub(in crate::fight) fn tower_attackable(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        let SkillSlot::Extra(_) = skill_ref.slot else {
            return true;
        };
        self.skill_attacker(skill_ref)
            .is_some_and(|attacker| attacker.attack_damage != 0)
            || (self.skill_shield_damage(skill_ref).is_some()
                && self.shield_around(target).is_some())
    }

    #[inline]
    pub(in crate::fight) fn actor_faces_point(
        &self,
        actor_id: u64,
        x_q32: i64,
        z_q32: i64,
    ) -> bool {
        let actor = &self.actors[&actor_id];
        let facing = if actor.has_body()
            && (actor.skills.main.standalone() || actor.skills.main.is_alternating())
        {
            Facing::Weapons(
                &actor.skills.main.weapon_rotations_q32
                    [..actor.rules.attack.weapons.weapons_per_member()],
            )
        } else if actor.has_body() {
            Facing::Weapons(&actor.skills.main.weapon_rotations_q32)
        } else {
            Facing::Root(actor.body_rotation_q32)
        };
        facing.faces_offset(
            x_q32.saturating_sub(actor.x_q32),
            z_q32.saturating_sub(actor.z_q32),
            actor.rules.attack.attack_half_angle_mdeg(),
        )
    }

    /// Builds an [`Attacker`] view for `skill_ref`.
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn skill_attacker(&self, skill_ref: SkillRef) -> Option<Attacker<'_>> {
        let SkillSlot::Extra(idx) = skill_ref.slot else {
            return self.attacker(skill_ref.owner);
        };
        let FightActorRef::Unit(id) = skill_ref.owner else {
            return None;
        };
        let actor = self.actors.get(&id)?;
        let extra = self.extra_skills.get(&id)?.get(idx)?;
        let extra_skill = actor.skills.extras.get(idx)?;
        let attack = &extra.attack;
        let mut attacker = self.attacker(skill_ref.owner)?;
        attacker.skill = skill_ref;
        attacker.attack = attack;
        let uses_main_attrs = extra.policy.modifiers.attributes
            == mechcore_modpack::skills::AttributeChannelScope::Main;
        (
            attacker.targets,
            attacker.projectile_speed_add,
            attacker.projectile_life_rate,
            attacker.projectile_burst_add,
            attacker.lock_target,
            attacker.min_range,
        ) = if uses_main_attrs {
            (
                actor.stats.targets(attack.targets),
                actor.stats.projectile_speed_add(),
                actor.stats.projectile_life_rate(),
                actor.stats.projectile_burst_add(),
                actor
                    .stats
                    .lock_target(actor.rules.attack.lock_target, attack.lock_target),
                attack
                    .min_range()
                    .saturating_add(actor.stats.min_range_add()),
            )
        } else {
            let own = crate::data::Overlay::of(&extra.skill_corrections);
            (
                crate::data::switched_targets(attack.targets, &own),
                own.value(crate::data::Index::ProjectileSpeed),
                own.projectile_life_rate(),
                own.projectile_burst_add(),
                crate::data::lock_target(&own, actor.rules.attack.lock_target, attack.lock_target),
                attack
                    .min_range()
                    .saturating_add(own.value(crate::data::Index::MinAttackRange)),
            )
        };
        attacker.score_offset = [0; 2];
        attacker.target_priority = None;
        attacker.attack_range = q32_to_space_rounded(self.slot_attack_range_q32(skill_ref, 0));
        let against = self.attack_domain(extra_skill.named_attack_target());
        attacker.attack_damage = self
            .extra_skill_damage(actor, idx, skill_ref, 0, Some(against))
            .ok()?;
        let own = (!uses_main_attrs).then_some(extra.skill_corrections.as_slice());
        attacker.splash_radius = actor
            .stats
            .splash_of(attack.splash_radius(), own)
            .ok()?
            .max(0);
        attacker.attack_interval_q32 = actor
            .stats
            .interval_of(attack.interval_time_units(), own)
            .ok()?;
        let mount_rotation = actor.mount_rotation_q32(attack.weapons.mount);
        let rotation = if extra.own_transform() {
            attacker.facing = Facing::Weapons(&extra_skill.weapon_rotations_q32);
            attacker.has_body = true;
            extra_skill
                .weapon_rotations_q32
                .first()
                .copied()
                .unwrap_or(mount_rotation)
        } else {
            attacker.facing = Facing::Root(mount_rotation);
            mount_rotation
        };
        attacker.query_x_q32 = actor.x_q32;
        attacker.query_z_q32 = actor.z_q32;
        attacker.query_rotation_q32 = rotation;
        attacker.rotation_window_q32 = extra.arc(0).and_then(|arc| {
            let (left, right) = arc.left.zip(arc.right)?;
            let parent = match (attack.weapons.mount, actor.turret_rotation()) {
                (crate::rules::WeaponMount::MechBody, Some(turret)) => turret,
                _ => actor.body_rotation_q32,
            };
            let rest = parent.saturating_add(i64::from(arc.default) << 32);
            let angle = mdeg_to_degrees_q32(attack.attack_half_angle_mdeg());
            search_rotation_window(rotation, rest, left, right, angle)
        });
        Some(attacker)
    }

    /// Returns the flat skill slot index used in MCFR skill snapshots for member 0.
    pub(in crate::fight) fn skill_slot(&self, skill_ref: SkillRef) -> usize {
        self.flat_skill_slot(skill_ref, 0)
    }

    /// Returns the flat skill slot index used in MCFR skill snapshots for `(skill_ref, member)`.
    pub(in crate::fight) fn flat_skill_slot(&self, skill_ref: SkillRef, member: usize) -> usize {
        self.skills(skill_ref.owner)
            .flat_slot_of(skill_ref.slot, member)
    }

    /// Maps a flat skill slot index back to its [`SkillRef`].
    pub(in crate::fight) fn skill_at_slot(&self, owner: FightActorRef, slot: usize) -> SkillRef {
        let (held_by, _) = self.skills(owner).at_slot(slot);
        SkillRef {
            owner,
            slot: held_by,
        }
    }

    /// Resolves a runtime attack member `(slot, member)` on `unit_id` back to
    /// its declared logical `slot_id` (distinguishing `join_group` members from
    /// `"main"`).
    pub(in crate::fight) fn member_slot_id(
        &self,
        unit_id: u64,
        slot: SkillSlot,
        member: usize,
    ) -> Option<&str> {
        match slot {
            SkillSlot::Main => {
                let actor = self.actors.get(&unit_id)?;
                if member >= actor.skills.main_slots() {
                    return None;
                }
                Some(
                    actor
                        .skills
                        .main
                        .joined(member)
                        .map_or("main", |joined| joined.slot_id.as_str()),
                )
            }
            SkillSlot::Extra(index) => self
                .extra_skills
                .get(&unit_id)
                .and_then(|list| list.get(index))
                .map(|extra| extra.slot_id.as_str()),
        }
    }

    /// Maps an MCFR flat skill slot index on `unit_id` back to its
    /// `(logical_slot_id, SkillSlot, member_offset)` identity.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(in crate::fight) fn flat_slot_identity(
        &self,
        unit_id: u64,
        flat_slot: usize,
    ) -> Option<(&str, SkillSlot, usize)> {
        let actor = self.actors.get(&unit_id)?;
        if flat_slot >= actor.skills.total_slots() {
            return None;
        }
        let (held_by, member) = actor.skills.at_slot(flat_slot);
        let slot_id = self.member_slot_id(unit_id, held_by, member)?;
        Some((slot_id, held_by, member))
    }

    /// Returns all MCFR flat skill slot indices on `unit_id` belonging to the
    /// declared logical `slot_id` (in ascending MCFR order).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(in crate::fight) fn slot_mcfr_indices(&self, unit_id: u64, slot_id: &str) -> Vec<usize> {
        let Some(actor) = self.actors.get(&unit_id) else {
            return Vec::new();
        };
        (0..actor.skills.total_slots())
            .filter(|&flat_slot| {
                self.flat_slot_identity(unit_id, flat_slot)
                    .is_some_and(|(id, _, _)| id == slot_id)
            })
            .collect()
    }

    /// An owner's skill manager.
    pub(in crate::fight) fn skills(&self, owner: FightActorRef) -> &SkillManager {
        match owner {
            FightActorRef::Unit(id) => &self.actors[&id].skills,
            FightActorRef::Building(id) => &self.constructions.active[&id].skills,
        }
    }

    /// One skill an owner runs.
    pub(in crate::fight) fn skill(&self, skill_ref: SkillRef) -> &Skill {
        self.skills(skill_ref.owner).get(skill_ref.slot)
    }

    pub(in crate::fight) fn skill_mut(&mut self, skill_ref: SkillRef) -> &mut Skill {
        match skill_ref.owner {
            FightActorRef::Unit(id) => self
                .actors
                .get_mut(&id)
                .expect("actor identity is stable")
                .skills
                .get_mut(skill_ref.slot),
            FightActorRef::Building(id) => self
                .constructions
                .active
                .get_mut(&id)
                .expect("construction identity is stable")
                .skills
                .get_mut(skill_ref.slot),
        }
    }

    /// Rotates every weapon of `skill_ref` toward `bearing_q32` by its per-tick turn speed.
    pub(in crate::fight) fn turn_weapons_towards(&mut self, skill_ref: SkillRef, bearing_q32: i64) {
        let turn_q32 = self
            .skill_attacker(skill_ref)
            .expect("skill owner identity is stable")
            .turn_q32;
        self.skill_mut(skill_ref)
            .turn_weapons_towards(bearing_q32, turn_q32);
    }

    /// Static attack rules for `skill_ref`.
    pub(in crate::fight) fn skill_rules(&self, skill_ref: SkillRef) -> &AttackConfig {
        self.skill_attacker(skill_ref)
            .expect("skill owner identity is stable")
            .attack
    }

    /// Returns whether `skill_ref` may switch targets mid-attack.
    pub(in crate::fight) fn quick_switch_target(&self, skill_ref: SkillRef) -> bool {
        self.skill_attacker(skill_ref)
            .expect("skill owner identity is stable")
            .attack
            .quick_switch_target
    }

    /// Returns a mutable reference to the owning unit if `skill_ref` is a
    /// unit's main skill.
    pub(in crate::fight) fn moving_mut(&mut self, skill_ref: SkillRef) -> Option<&mut Actor> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => self.actors.get_mut(&id),
            (FightActorRef::Unit(_), SkillSlot::Extra(_)) | (FightActorRef::Building(_), _) => None,
        }
    }

    /// The state of the owner's motion.
    pub(in crate::fight) fn motion_state(&self, owner: FightActorRef) -> MotionState {
        match owner {
            FightActorRef::Unit(id) => self.actors[&id].motion.state,
            FightActorRef::Building(_) => MotionState::Idle,
        }
    }

    /// Returns whether `target` is alive, targetable, and within attack range.
    pub(in crate::fight) fn target_in_attack_range(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        if let Some((shield_id, _)) = self.skill(skill_ref).active_shield_target() {
            return self.skill_shield_in_attack_range(skill_ref, None, shield_id, Some(target));
        }
        let Some(view) = self.fight_actor(target) else {
            return false;
        };
        view.alive && view.targetable && self.attack_target_in_range(skill_ref, target)
    }

    /// Checks target visibility and distance without checking target liveness.
    pub(in crate::fight) fn attack_target_in_range(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        if let Some((shield_id, _)) = self.skill(skill_ref).active_shield_target()
            && Some(target) == self.skill(skill_ref).lock_target
        {
            return self.skill_shield_in_attack_range(skill_ref, None, shield_id, Some(target));
        }
        let (Some(attacker), Some(view)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        self.skill_reaches_hidden(skill_ref, view.visibility)
            && attacker.reaches(view.x_q32, view.z_q32, view.radius)
    }

    /// Checks whether the skill driving motion has its current target (or
    /// cached shield target) in attack range, redirecting to any active
    /// preemptive extra skill while one holds the main preemption lease.
    pub(in crate::fight) fn skill_attacker_target_in_range(&self, skill_ref: SkillRef) -> bool {
        self.member_attacker_target_in_range(skill_ref, 0)
    }

    pub(in crate::fight) fn member_attacker_target_in_range(
        &self,
        skill_ref: SkillRef,
        member: usize,
    ) -> bool {
        let (checked, member) = if member == 0 {
            match self.skills(skill_ref.owner).active_preemptive_extra() {
                Some(index) => (
                    SkillRef {
                        owner: skill_ref.owner,
                        slot: SkillSlot::Extra(index),
                    },
                    0,
                ),
                None => (skill_ref, 0),
            }
        } else {
            (skill_ref, member)
        };
        let slot_opt = (member > 0).then_some(member);
        let skill = self.skill(checked).group_skill(member);
        if let Some((shield_id, _)) = skill.active_shield_target() {
            return self.skill_shield_in_attack_range(
                checked,
                slot_opt,
                shield_id,
                skill.lock_target,
            );
        }
        skill
            .cooling()
            .and_then(|(_, target)| target)
            .or_else(|| skill.attack_target())
            .is_some_and(|target| {
                if member == 0 {
                    self.attack_target_in_range(checked, target)
                } else {
                    self.slot_target_in_attack_range(checked, slot_opt, target)
                }
            })
    }

    /// Visibility gate for range checks: non-normal visibility is out of range
    /// except for units whose movement capability grants non-stealth hidden reach.
    pub(in crate::fight) fn reaches_hidden(
        &self,
        owner: FightActorRef,
        target_visibility: Visibility,
    ) -> bool {
        target_visibility == Visibility::Normal
            || (target_visibility != Visibility::Stealth
                && matches!(owner, FightActorRef::Unit(id)
                    if self.actors[&id].movement_reaches_hidden_non_stealth()))
    }

    /// Skill-level visibility gate: skills with `impact.retained_reaches_stealth`
    /// still check distance to their retained target even while hidden or stealthed.
    pub(in crate::fight) fn skill_reaches_hidden(
        &self,
        skill_ref: SkillRef,
        visibility: Visibility,
    ) -> bool {
        self.skill_rules(skill_ref).impact.retained_reaches_stealth
            || self.reaches_hidden(skill_ref.owner, visibility)
    }

    /// Returns whether `target` is alive and within the skill's attack half-angle.
    pub(in crate::fight) fn target_in_attack_angle(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        if let Some((shield_id, _)) = self.skill(skill_ref).active_shield_target() {
            return self.skill_shield_in_attack_angle(skill_ref, None, shield_id, Some(target));
        }
        let (Some(attacker), Some(view)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        view.alive && attacker.faces_point(view.x_q32, view.z_q32)
    }

    /// Returns whether `target` is both in attack range and within attack angle.
    pub(in crate::fight) fn target_in_attack_area(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        self.target_in_attack_range(skill_ref, target)
            && self.target_in_attack_angle(skill_ref, target)
    }

    /// Direct actor-geometry area check (ignoring any cached shield target),
    /// used by side-arm target search and turn-retention checks.
    pub(in crate::fight) fn actor_in_attack_area(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        let (Some(attacker), Some(view)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        view.alive
            && self.skill_reaches_hidden(skill_ref, view.visibility)
            && attacker.reaches(view.x_q32, view.z_q32, view.radius)
            && attacker.faces_point(view.x_q32, view.z_q32)
    }

    /// Draws an attack interval for an owner's skill from its side's stream:
    /// the description plus a stagger, never under one tick. A skill without a
    /// stagger leaves the stream untouched for the next owner.
    pub(in crate::fight) fn draw_attack_interval(&mut self, skill_ref: SkillRef) -> Result<u64> {
        let attacker = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("attack interval owner is absent"))?;
        let team = attacker.team;
        let interval_steps = seconds_q32_to_steps(attacker.attack_interval_q32);
        let offset_steps = native_time_units_to_steps(attacker.attack.interval_offset_time_units());
        let random = self
            .team_random
            .get_mut(&team)
            .ok_or_else(|| Error::new("attack interval team random stream is absent"))?;
        Ok(draw_interval(random, interval_steps, offset_steps))
    }
}

impl Simulation {
    /// Seeds each side's deterministic PRNG stream from `(round, team)` at battle start.
    pub(in crate::fight) fn start_side_streams(&mut self, round: u32) {
        for team in [0_u32, 1] {
            self.team_random
                .entry(team)
                .or_insert_with(|| GrRandom::team_stream(round, team));
        }
    }

    /// Returns mutable access to `team`'s deterministic PRNG stream.
    pub(in crate::fight) fn side_random(&mut self, team: u32) -> Result<&mut GrRandom> {
        self.team_random
            .get_mut(&team)
            .ok_or_else(|| Error::new(format!("team {team} random stream is absent")))
    }

    /// Draws the initial staggered attack interval for every unit in update
    /// order, followed by armed constructions in ascending building ID order.
    pub(in crate::fight) fn deploy_attack_intervals(&mut self) -> Result<()> {
        let owners = self
            .units_in_update_order()
            .into_iter()
            .map(FightActorRef::Unit)
            .chain(
                self.constructions
                    .active
                    .keys()
                    .copied()
                    .map(FightActorRef::Building),
            )
            .collect::<Vec<_>>();
        for owner in owners {
            self.draw_owner_first_intervals(owner)?;
        }
        Ok(())
    }

    /// Draws initial intervals for every assembled skill member on `owner` in
    /// ascending MCFR flat-slot (`order`) order (used at deployment and for
    /// mid-battle joiners/rebirths).
    pub(in crate::fight) fn draw_owner_first_intervals(
        &mut self,
        owner: FightActorRef,
    ) -> Result<()> {
        let total = self.skills(owner).total_slots();
        let step = self.step_now;
        let now = i64::try_from(step).unwrap_or(i64::MAX);
        for flat_slot in 0..total {
            let (held_by, member) = self.skills(owner).at_slot(flat_slot);
            let skill_ref = SkillRef {
                owner,
                slot: held_by,
            };
            let interval = self.draw_attack_interval(skill_ref)?;
            let skill = self.skill_mut(skill_ref).group_skill_mut(member);
            skill.current_attack_interval = interval;
            skill.attack_time_anchor = now - 1 - i64::try_from(interval).unwrap_or(i64::MAX);
            skill.attack_time_step = now - 1;
            skill.next_attack_step = step;
        }
        Ok(())
    }
}

/// Samples a staggered attack interval in `interval_steps + [-offset_steps, offset_steps]`,
/// clamped to at least 1 tick (or returns `interval_steps` untouched when `offset_steps == 0`).
pub(in crate::fight) fn draw_interval(
    random: &mut GrRandom,
    interval_steps: u64,
    offset_steps: u64,
) -> u64 {
    if offset_steps == 0 {
        return interval_steps;
    }
    let sample = i64::from(random.next_in_range(i32::try_from(offset_steps).unwrap_or(i32::MAX)));
    i64::try_from(interval_steps)
        .unwrap_or(i64::MAX)
        .saturating_add(sample)
        .max(1)
        .cast_unsigned()
}
