//! Owner-agnostic combat view ([`Attacker`]) consumed by skill state machines.
//!
//! Units and firing constructions share a single skill update and weapon
//! rotation machine. Differences between owner kinds—world position and
//! collision radius, attack/minimum range, attack-angle reference facing,
//! weapon rotation speed, and search eligibility—are projected into
//! [`Attacker`] once per query so `skill/` logic remains uniform.

use super::*;
use crate::data::{
    Index, Overlay, ProjectileBurstAdd, ProjectileLifeRate, lock_target, switched_targets,
};

/// Fallback interval between projectiles in a burst when the configured
/// release interval is non-positive: 0.2 seconds in Q32.32.
const PROJECTILE_INTERVAL_Q32: i64 = 0x3333_3333;

/// Reference facing against which attack-angle checks are measured.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) enum Facing<'a> {
    /// Owner's root body rotation (units without an independent turret/body).
    Root(i64),
    /// Per-weapon rotations (bodied units and constructions).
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
    reason = "a view mirrors the native attacker's independent answers"
)]
pub(in crate::fight) struct Attacker<'a> {
    pub(in crate::fight) owner: FightActorRef,
    /// The skill whose view of its owner this is.
    pub(in crate::fight) skill: SkillRef,
    pub(in crate::fight) team: u32,
    /// Where it stands, in space units and in Q32.32.
    pub(in crate::fight) x: i64,
    pub(in crate::fight) z: i64,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    /// Where the tick's searches measure it from, and the rotation they score
    /// against: what the target trees held at the tick's start.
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
    /// Whether weapons rotate on their own transform (bodied units and
    /// constructions); non-bodied units measure attack angles from root facing.
    pub(in crate::fight) has_body: bool,
    /// Per-tick weapon turn speed in Q32.32 degrees.
    pub(in crate::fight) turn_q32: i64,
    /// Optional `(left, right)` angular search window around `query_rotation_q32`:
    /// candidates in range outside this window receive the out-of-range score
    /// penalty. `None` represents a full 360-degree window (standard units);
    /// constructions use `±attack_half_angle`, and arc-limited weapons use
    /// their arc widened by `attack_half_angle`.
    pub(in crate::fight) rotation_window_q32: Option<(i64, i64)>,
    /// Whether target searching is enabled for this owner.
    pub(in crate::fight) searches: bool,
    /// Whether the main skill uses highest-current-life target selection.
    pub(in crate::fight) life_priority: bool,
    /// Per-domain distance score offsets (in space units) applied by
    /// distance-intensified target selectors; zero for standard selectors.
    pub(in crate::fight) score_offsets: ScoreOffsets,
}

/// Per-domain distance score offsets in space units.
#[derive(Debug, Clone, Copy, Default)]
pub(in crate::fight) struct ScoreOffsets {
    air: i64,
    ground: i64,
}

impl ScoreOffsets {
    /// Returns the distance score offset for a candidate of `domain` and
    /// `visible` state, subtracting `INVISIBLE_DISTANCE_SCORE_OFFSET` (40 m)
    /// when not visible.
    pub(in crate::fight) fn for_candidate(self, domain: UnitDomain, visible: bool) -> i64 {
        let offset = match domain {
            UnitDomain::Air => self.air,
            UnitDomain::Ground => self.ground,
        };
        if visible {
            offset
        } else {
            offset.saturating_sub(INVISIBLE_DISTANCE_SCORE_OFFSET)
        }
    }
}

impl Attacker<'_> {
    /// Returns whether a target of `radius` at `(x_q32, z_q32)` is within
    /// edge-to-edge attack range.
    pub(in crate::fight) fn reaches(&self, x_q32: i64, z_q32: i64, radius: i64) -> bool {
        self.reaches_within(x_q32, z_q32, radius, self.attack_range)
    }

    /// Returns whether a shield surface point at `(x_q32, z_q32)` lies within
    /// `shield_range()` of the owner's edge.
    pub(in crate::fight) fn reaches_shield(&self, x_q32: i64, z_q32: i64) -> bool {
        self.reaches_within(x_q32, z_q32, 0, self.shield_range())
    }

    /// Effective attack range against shields (`attack_range + extra_shield_range`),
    /// in space units.
    pub(in crate::fight) fn shield_range(&self) -> i64 {
        self.attack_range
            .saturating_add(self.attack.extra_shield_range())
    }

    fn reaches_within(&self, x_q32: i64, z_q32: i64, radius: i64, range: i64) -> bool {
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

    /// The bearing from the owner to a point.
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

    /// Where its shot leaves from and what it carries.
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
    /// Returns the deterministic PRNG stream for `team`.
    pub(in crate::fight) fn side_random(&mut self, team: u32) -> Result<&mut GrRandom> {
        self.team_random
            .get_mut(&team)
            .ok_or_else(|| Error::new(format!("side {team} has no random stream")))
    }

    /// Moves `unit_id` to the end of `active_actors` when it changes teams so
    /// it updates after units already on its new side.
    pub(in crate::fight) fn joins_side_last(&mut self, unit_id: u64) {
        let unit = FightActorRef::Unit(unit_id);
        self.active_actors.retain(|&actor| actor != unit);
        self.active_actors.push(unit);
    }

    /// Returns all units in deterministic update order: initially deployed
    /// units, followed by summoned and team-converted units in join order,
    /// then any other dynamically created units in ID order.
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
    /// position and body rotation, 360-degree window, `RangeCheck::Mech`, and
    /// default score selector (no distance offsets or life-priority override).
    pub(in crate::fight) fn mech_attacker(&self, actor_id: u64) -> Option<Attacker<'_>> {
        let actor = self.actors.get(&actor_id)?;
        let mut source = self.attacker(FightActorRef::Unit(actor_id))?;
        source.query_x_q32 = actor.x_q32;
        source.query_z_q32 = actor.z_q32;
        source.query_rotation_q32 = actor.body_rotation_q32;
        source.rotation_window_q32 = None;
        source.range_check = RangeCheck::Mech;
        // Unit-level self-search retains default scoring without skill overrides.
        source.score_offsets = ScoreOffsets::default();
        source.life_priority = false;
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

    /// Effective attack damage of `actor_id`'s main skill against its named
    /// attack target's domain (which can persist through cooling after the
    /// lock clears).
    pub(in crate::fight) fn main_attack_damage(&self, actor_id: u64) -> i64 {
        let actor = &self.actors[&actor_id];
        actor
            .stats
            .attack_damage_against(self.attack_domain(actor.skills.main.named_attack_target()))
    }

    /// Returns the domain of `actor`'s main-skill lock target (defaulting to ground).
    fn main_lock_domain(&self, actor: &Actor) -> UnitDomain {
        self.attack_domain(actor.skills.main.lock_target)
    }

    /// Whether a skill's target flies, none standing on the ground.
    pub(in crate::fight) fn attack_domain(&self, target: Option<FightActorRef>) -> UnitDomain {
        target.map_or(UnitDomain::Ground, |target| self.domain_of(target))
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one answer per field, for a unit and for a construction"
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
                    facing: if actor.has_body() && actor.skills.main.standalone() {
                        Facing::Weapons(&actor.skills.main.weapon_rotations_q32[..1])
                    } else if actor.has_body() {
                        Facing::Weapons(&actor.skills.main.weapon_rotations_q32)
                    } else {
                        Facing::Root(actor.body_rotation_q32)
                    },
                    has_body: actor.has_body(),
                    turn_q32: actor.turn_q32(),
                    rotation_window_q32: default_frame.and_then(|(_, window)| window),
                    searches: true,
                    life_priority: actor.life_priority,
                    score_offsets: actor.main_score_offsets(),
                })
            }
            FightActorRef::Building(id) => {
                let construction = self.constructions.get(&id)?;
                // A construction does not move, and its weapon turns only
                // after its own skill has searched, so where it stood and
                // pointed at the tick's start is where it stands and points.
                let rotation = construction
                    .skills
                    .main
                    .weapon_rotations_q32
                    .first()
                    .copied()
                    .unwrap_or(0);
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
                    rotation_window_q32: Some({
                        let half =
                            mdeg_to_degrees_q32(construction.attack.attack_half_angle_mdeg());
                        (half, half)
                    }),
                    searches: construction.searches,
                    life_priority: false,
                    score_offsets: ScoreOffsets::default(),
                })
            }
        }
    }

    /// Returns effective damage stats for `skill_ref` at group offset `slot`.
    /// When a technology is disabled, its base damage reduction is removed
    /// from the main skill only; a disabled extra skill finishing an in-flight
    /// attack still retains its own base damage-reduction entry.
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
        let technology = match skill_ref.slot {
            SkillSlot::Main => self.skill(skill_ref).joined(slot).map(|row| row.technology),
            SkillSlot::Extra(index) => Some(actor.skills.extras[index].rules.technology),
        };
        let mut stats = std::borrow::Cow::Borrowed(&actor.stats);
        if matches!(skill_ref.slot, SkillSlot::Extra(_)) {
            if stats.kills != skill.kill_count {
                stats.to_mut().kills = skill.kill_count;
            }
            // Related equipment writes to the main skill only. Keep other
            // modifiers, including the wearer's own equipment, on extras.
            let source = crate::modifier::RELATED_SOURCE;
            if stats.overlays.has_skill_source(source) {
                stats
                    .to_mut()
                    .overlays
                    .channel(crate::data::Channel::Skill)
                    .withdraw(source);
            }
        }
        if skill.disabled
            && let Some(source) = actor
                .placement
                .effects
                .technology_disable
                .sources
                .iter()
                .find(|source| Some(source.technology) == technology)
        {
            for &(channel, entry) in &source.corrections {
                if entry.index == Index::DamageReduceRateBase {
                    stats.to_mut().overlays.channel(channel).write(entry);
                }
            }
            if let std::borrow::Cow::Owned(stats) = &mut stats {
                stats.refresh(&actor.rules)?;
            }
        }
        Ok(stats)
    }

    /// Looks up a skill's static [`AttackConfig`] without
    /// constructing a full [`Attacker`] view.
    #[inline]
    pub(in crate::fight) fn skill_attack_rules(
        &self,
        skill_ref: SkillRef,
    ) -> Option<&AttackConfig> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => Some(&self.actors.get(&id)?.rules.attack),
            (FightActorRef::Unit(id), SkillSlot::Extra(index)) => {
                Some(&self.actors.get(&id)?.skills.extras.get(index)?.rules.attack)
            }
            (FightActorRef::Building(id), SkillSlot::Main) => {
                Some(&self.constructions.get(&id)?.attack)
            }
            (FightActorRef::Building(_), SkillSlot::Extra(_)) => None,
        }
    }

    #[inline]
    pub(in crate::fight) fn skill_owner_team(&self, skill_ref: SkillRef) -> Option<u32> {
        match skill_ref.owner {
            FightActorRef::Unit(id) => Some(self.actors.get(&id)?.placement.team),
            FightActorRef::Building(id) => Some(self.constructions.get(&id)?.team),
        }
    }

    #[inline]
    pub(in crate::fight) fn skill_has_body(&self, skill_ref: SkillRef) -> Option<bool> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => Some(self.actors.get(&id)?.has_body()),
            (FightActorRef::Unit(id), SkillSlot::Extra(index)) => {
                let actor = self.actors.get(&id)?;
                let extra = actor.skills.extras.get(index)?;
                Some(actor.has_body() || extra.own_transform())
            }
            (FightActorRef::Building(id), SkillSlot::Main) => {
                self.constructions.get(&id).map(|_| true)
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
                Some(self.constructions.get(&id)?.attack.range())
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
                Some(self.constructions.get(&id)?.attack.targets)
            }
            _ => self
                .skill_attacker(skill_ref)
                .map(|attacker| attacker.targets),
        }
    }

    #[inline]
    pub(in crate::fight) fn skill_shield_range(&self, skill_ref: SkillRef) -> i64 {
        match (
            self.skill_attack_range(skill_ref),
            self.skill_attack_rules(skill_ref),
        ) {
            (Some(range), Some(attack)) => range.saturating_add(attack.extra_shield_range()),
            _ => 0,
        }
    }

    #[inline]
    pub(in crate::fight) fn actor_faces_point(
        &self,
        actor_id: u64,
        x_q32: i64,
        z_q32: i64,
    ) -> bool {
        let actor = &self.actors[&actor_id];
        let facing = if actor.has_body() && actor.skills.main.standalone() {
            Facing::Weapons(&actor.skills.main.weapon_rotations_q32[..1])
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
    ///
    /// Main skills delegate to [`Self::attacker`]. Extra skills use their own
    /// weapon transform and configured range, damage, splash, and interval;
    /// rows with `damage_rate > 0.0` inherit the main skill's stat overlays,
    /// while independent extra skills read their own `skill_corrections`.
    #[allow(
        clippy::too_many_lines,
        reason = "one answer per field of the owner's, each with why it differs"
    )]
    pub(in crate::fight) fn skill_attacker(&self, skill_ref: SkillRef) -> Option<Attacker<'_>> {
        let SkillSlot::Extra(index) = skill_ref.slot else {
            return self.attacker(skill_ref.owner);
        };
        let FightActorRef::Unit(id) = skill_ref.owner else {
            return None;
        };
        let actor = self.actors.get(&id)?;
        let extra = actor.skills.extras.get(index)?;
        let rules = &extra.rules;
        let mut attacker = self.attacker(skill_ref.owner)?;
        attacker.skill = skill_ref;
        attacker.attack = &rules.attack;
        // Extra skills with `damage_rate > 0.0` share the main skill's stat
        // overlays; independent extras read only their own corrections.
        (
            attacker.targets,
            attacker.projectile_speed_add,
            attacker.projectile_life_rate,
            attacker.projectile_burst_add,
            attacker.lock_target,
            attacker.min_range,
        ) = if rules.damage_rate > 0.0 {
            (
                actor.stats.targets(rules.attack.targets),
                actor.stats.projectile_speed_add(),
                actor.stats.projectile_life_rate(),
                actor.stats.projectile_burst_add(),
                actor
                    .stats
                    .lock_target(actor.rules.attack.lock_target, rules.attack.lock_target),
                rules
                    .attack
                    .min_range()
                    .saturating_add(actor.stats.min_range_add()),
            )
        } else {
            let own = Overlay::of(&extra.skill_corrections);
            (
                switched_targets(rules.attack.targets, &own),
                own.value(Index::ProjectileSpeed),
                own.projectile_life_rate(),
                own.projectile_burst_add(),
                lock_target(
                    &own,
                    actor.rules.attack.lock_target,
                    rules.attack.lock_target,
                ),
                rules
                    .attack
                    .min_range()
                    .saturating_add(own.value(Index::MinAttackRange)),
            )
        };
        // Only the main skill uses distance-intensified or life-priority selectors.
        attacker.score_offsets = ScoreOffsets::default();
        attacker.life_priority = false;
        // Effective range is computed via `slot_attack_range_q32` (covering
        // main-range inheritance, grouped-skill parent offsets, independent
        // extra-skill overlays, and uncorrected melee ranges).
        attacker.attack_range = q32_to_space_rounded(self.slot_attack_range_q32(skill_ref, 0));
        let against = self.attack_domain(extra.skill.named_attack_target());
        attacker.attack_damage = self
            .extra_skill_damage(actor, extra, skill_ref, Some(against))
            .ok()?;
        // Splash and interval inherit main overlays when `damage_rate > 0.0`,
        // or use the extra skill's own corrections otherwise.
        let own = (rules.damage_rate <= 0.0).then_some(extra.skill_corrections.as_slice());
        attacker.splash_radius = actor
            .stats
            .splash_of(rules.attack.splash_radius(), own)
            .ok()?
            .max(0);
        attacker.attack_interval_q32 = actor
            .stats
            .interval_of(rules.attack.interval_time_units(), own)
            .ok()?;
        // Weapons with an independent transform face along their own first
        // weapon rotation; others inherit their mount rotation (turret or root).
        let mount_rotation = actor.mount_rotation_q32(rules.attack.weapons.mount);
        let rotation = if extra.own_transform() {
            attacker.facing = Facing::Weapons(&extra.skill.weapon_rotations_q32);
            attacker.has_body = true;
            extra.skill.weapon_rotations_q32[0]
        } else {
            attacker.facing = Facing::Root(mount_rotation);
            mount_rotation
        };
        // Extra skills score from the actor's live position and weapon
        // rotation; arc-limited weapons bound the search window to the arc
        // around their rest angle widened by the attack half-angle on each side.
        attacker.query_x_q32 = actor.x_q32;
        attacker.query_z_q32 = actor.z_q32;
        attacker.query_rotation_q32 = rotation;
        attacker.rotation_window_q32 = extra.arc(0).and_then(|arc| {
            let (left, right) = arc.left.zip(arc.right)?;
            let parent = match (rules.attack.weapons.mount, actor.turret_rotation()) {
                (WeaponMount::MechBody, Some(turret)) => turret,
                _ => actor.body_rotation_q32,
            };
            let rest = parent.saturating_add(i64::from(arc.default) << 32);
            let angle = mdeg_to_degrees_q32(rules.attack.attack_half_angle_mdeg());
            search_rotation_window(rotation, rest, left, right, angle)
        });
        Some(attacker)
    }

    /// Returns whether `skill_ref` may attack a tower or crystal `target`:
    /// main skills always may; extra skills require explosion behavior,
    /// nonzero attack damage, or bonus shield damage while `target` is inside
    /// a battlefield shield.
    pub(in crate::fight) fn tower_attackable(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        let SkillSlot::Extra(index) = skill_ref.slot else {
            return true;
        };
        let FightActorRef::Unit(id) = skill_ref.owner else {
            return true;
        };
        let rules = &self.actors[&id].skills.extras[index].rules;
        rules.explosion.is_some()
            || self
                .skill_attacker(skill_ref)
                .is_some_and(|attacker| attacker.attack_damage != 0)
            || (self.skill_shield_damage(skill_ref).is_some()
                && self.shield_around(target).is_some())
    }

    /// Returns the flat skill slot index (main skill and its group first,
    /// followed by extra skills) used in MCFR skill snapshots.
    pub(in crate::fight) fn skill_slot(&self, skill_ref: SkillRef) -> usize {
        match skill_ref.slot {
            SkillSlot::Main => 0,
            SkillSlot::Extra(index) => self.skills(skill_ref.owner).extra_first_slot(index),
        }
    }

    /// Maps a flat skill slot index back to its [`SkillRef`].
    pub(in crate::fight) fn skill_at_slot(&self, owner: FightActorRef, slot: usize) -> SkillRef {
        SkillRef {
            owner,
            slot: self.skills(owner).at_slot(slot).0,
        }
    }

    /// An owner's skills.
    pub(in crate::fight) fn skills(&self, owner: FightActorRef) -> &SkillManager {
        match owner {
            FightActorRef::Unit(id) => &self.actors[&id].skills,
            FightActorRef::Building(id) => &self.constructions[&id].skills,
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
                .get_mut(&id)
                .expect("construction identity is stable")
                .skills
                .get_mut(skill_ref.slot),
        }
    }

    /// The row a skill runs from: its owner's for the main skill, its
    /// technology's for an extra one.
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
    /// unit's main skill (the only skill that drives unit motion; constructions
    /// do not run motion and extra skills do not act as main searchers).
    pub(in crate::fight) fn moving_mut(&mut self, skill_ref: SkillRef) -> Option<&mut Actor> {
        match (skill_ref.owner, skill_ref.slot) {
            (FightActorRef::Unit(id), SkillSlot::Main) => self.actors.get_mut(&id),
            _ => None,
        }
    }

    /// The state of the owner's motion: a construction's reads idle.
    pub(in crate::fight) fn motion_state(&self, owner: FightActorRef) -> MotionState {
        match owner {
            FightActorRef::Unit(id) => self.actors[&id].motion.state,
            FightActorRef::Building(_) => MotionState::Idle,
        }
    }

    /// Returns whether `target` is alive, targetable (or covered by the
    /// skill's current shield target), and within attack range.
    pub(in crate::fight) fn target_in_attack_range(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        let Some(view) = self.fight_actor(target) else {
            return false;
        };
        let at_shield = self.skill(skill_ref).shield_target().is_some()
            && Some(target) == self.skill(skill_ref).lock_target;
        view.alive
            && (at_shield || view.targetable)
            && self.attack_target_in_range(skill_ref, target)
    }

    /// Checks target visibility and distance without checking target liveness
    /// (allowing command-driven motion to remain in attack state against a
    /// target that died in range).
    pub(in crate::fight) fn attack_target_in_range(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
        let (Some(attacker), Some(view)) =
            (self.skill_attacker(skill_ref), self.fight_actor(target))
        else {
            return false;
        };
        // A skill firing at a shield reaches it once the point of the
        // shield's surface on its way to the lock is in range, from the
        // owner's edge.
        if let Some(shield) = self.skill(skill_ref).shield_target()
            && Some(target) == self.skill(skill_ref).lock_target
        {
            return self
                .shield_attack_point(shield, skill_ref, Some(target))
                .is_some_and(|(x_q32, z_q32)| attacker.reaches_shield(x_q32, z_q32));
        }
        self.skill_reaches_hidden(skill_ref, view.visibility)
            && attacker.reaches(view.x_q32, view.z_q32, view.radius)
    }

    /// Checks whether the skill driving motion has its current target (or
    /// cached shield target) in attack range, redirecting to any running or
    /// active permanent preemptive skill while one is active.
    pub(in crate::fight) fn skill_attacker_target_in_range(&self, skill_ref: SkillRef) -> bool {
        let skills = self.skills(skill_ref.owner);
        let running = skills.running_preemptive.or_else(|| {
            skills.preemptive_active.then(|| {
                skills
                    .extras
                    .iter()
                    .position(|extra| extra.rules.preemptive.is_some())
                    .expect("an active permanent preemptive skill exists")
            })
        });
        let checked = running.map_or(skill_ref, |index| SkillRef {
            owner: skill_ref.owner,
            slot: SkillSlot::Extra(index),
        });
        let skill = self.skill(checked);
        // Check a cached shield target before the actor target: a preemptive
        // skill can retain a shield target even after its actor attack target clears.
        if let Some((shield, _)) = skill.target_shield {
            return self
                .shield_attack_point(shield, checked, skill.lock_target)
                .zip(self.skill_attacker(checked))
                .is_some_and(|((x, z), attacker)| attacker.reaches_shield(x, z));
        }
        // Retain the target found by the previous search while cooling, even
        // after `lock_target` has cleared.
        skill
            .cooling()
            .and_then(|(_, target)| target)
            .or_else(|| skill.attack_target())
            .is_some_and(|target| self.attack_target_in_range(checked, target))
    }

    /// Visibility gate for range checks: non-normal visibility is out of range
    /// except for units with underground movement, which can reach non-stealth
    /// hidden targets.
    pub(in crate::fight) fn reaches_hidden(
        &self,
        owner: FightActorRef,
        target_visibility: Visibility,
    ) -> bool {
        target_visibility == Visibility::Normal
            || (target_visibility != Visibility::Stealth
                && matches!(owner, FightActorRef::Unit(id)
                    if self.actors[&id].rules.underground.is_some()))
    }

    /// Skill-level visibility gate: self-splash skills still check distance to
    /// their retained target even while hidden or stealthed.
    pub(in crate::fight) fn skill_reaches_hidden(
        &self,
        skill_ref: SkillRef,
        visibility: Visibility,
    ) -> bool {
        self.skill_rules(skill_ref).self_splash || self.reaches_hidden(skill_ref.owner, visibility)
    }

    /// Returns whether `target` is alive and within the skill's attack half-angle.
    pub(in crate::fight) fn target_in_attack_angle(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
    ) -> bool {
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

    /// Tests whether `target` itself is in attack range and angle, bypassing
    /// any cached shield target override.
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

    /// Rotates every weapon of `skill_ref` toward `bearing_q32` by one tick's
    /// rotation step.
    pub(in crate::fight) fn turn_weapons_towards(&mut self, skill_ref: SkillRef, bearing_q32: i64) {
        let turn_q32 = self
            .skill_attacker(skill_ref)
            .expect("skill owner identity is stable")
            .turn_q32;
        self.skill_mut(skill_ref)
            .turn_weapons_towards(bearing_q32, turn_q32);
    }

    /// Draws an attack interval for an owner's skill from its side's stream:
    /// the description plus a stagger, never under one tick. A skill without a
    /// stagger leaves the stream to the next owner.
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

    /// Draws the initial staggered attack interval for every unit (in update
    /// order) and then every firing construction, seeded from `(round + team) * 4444`.
    pub(in crate::fight) fn deploy_attack_intervals(&mut self) -> Result<()> {
        let owners = self
            .units_in_update_order()
            .into_iter()
            .map(FightActorRef::Unit)
            .chain(
                self.constructions
                    .keys()
                    .map(|&id| FightActorRef::Building(id)),
            )
            .collect::<Vec<_>>();
        for owner in owners {
            self.draw_owner_first_intervals(owner)?;
        }
        Ok(())
    }

    /// Draws initial intervals for every skill on `owner` in ascending skill ID order.
    pub(in crate::fight) fn draw_owner_first_intervals(
        &mut self,
        owner: FightActorRef,
    ) -> Result<()> {
        let (before, after) = match owner {
            FightActorRef::Unit(id) => self.extra_skills_around_main(id),
            FightActorRef::Building(_) => (Vec::new(), Vec::new()),
        };
        let extra = |index| SkillRef {
            owner,
            slot: SkillSlot::Extra(index),
        };
        for index in before {
            self.draw_first_intervals(extra(index))?;
        }
        self.draw_first_intervals(SkillRef::main(owner))?;
        for index in after {
            self.draw_first_intervals(extra(index))?;
        }
        Ok(())
    }

    /// Draws initial intervals for one skill (and any grouped sibling skills)
    /// and initializes each skill clock as ready to attack immediately.
    pub(in crate::fight) fn draw_first_intervals(&mut self, skill_ref: SkillRef) -> Result<()> {
        let attacker = self
            .skill_attacker(skill_ref)
            .expect("skill owner identity is stable");
        // Grouped rows draw once per `per_skill` weapons; standalone extra
        // rows are already split into individual `ExtraSkill` entries.
        let weapons = &attacker.attack.weapons;
        let skills = match (weapons.mode, skill_ref.slot) {
            (WeaponMode::Normal | WeaponMode::SideArm, _)
            | (WeaponMode::Standalone, SkillSlot::Extra(_)) => 1,
            _ => weapons.count() / weapons.per_skill,
        };
        // Position each skill's clock at its sampled interval so it is ready
        // to attack on its first update.
        let step = self.step_now;
        let now = i64::try_from(step).unwrap_or(i64::MAX);
        for index in 0..skills {
            let interval = self.draw_attack_interval(skill_ref)?;
            let index = usize::try_from(index).expect("u32 skill count fits the supported host");
            let skill = self.skill_mut(skill_ref);
            let skill = if index > 0 && index < skill.group_size() {
                skill.sibling_mut(index)
            } else if index == 0 {
                skill
            } else {
                continue;
            };
            skill.current_attack_interval = interval;
            skill.attack_time_anchor = now - 1 - i64::try_from(interval).unwrap_or(i64::MAX);
            skill.attack_time_step = now - 1;
            // Entering combat resets any pre-entry wait deadline so the skill is ready immediately.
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

impl Actor {
    /// Returns per-domain distance score offsets for the main skill while
    /// distance-intensified targeting is active and the unit is not travelling.
    pub(in crate::fight) fn main_score_offsets(&self) -> ScoreOffsets {
        if self.placement.effects.distance_intensify && !self.travelling {
            ScoreOffsets {
                air: self.stats.score_offset_for(UnitDomain::Air),
                ground: self.stats.score_offset_for(UnitDomain::Ground),
            }
        } else {
            ScoreOffsets::default()
        }
    }

    /// Returns whether the skill at flat slot index `slot` is melee.
    pub(in crate::fight) fn skill_melee(&self, slot: u16) -> bool {
        self.skill_attack(slot).melee
    }

    /// Returns the static [`AttackConfig`] for the skill at flat slot index `slot`.
    pub(in crate::fight) fn skill_attack(&self, slot: u16) -> &AttackConfig {
        match self.skills.at_slot(usize::from(slot)).0 {
            SkillSlot::Main => &self.rules.attack,
            SkillSlot::Extra(index) => &self.skills.extras[index].rules.attack,
        }
    }
}
