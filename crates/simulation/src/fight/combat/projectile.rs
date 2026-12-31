//! Flying projectile kinematics, reach tracking, impact resolution, and
//! neutral map crystal collisions.

use super::world::missile::MissilePayload;
use super::*;

/// Source ownership of an in-flight projectile: either a unit/construction
/// skill slot or an ownerless sentry missile contraption.
#[derive(Debug, Clone)]
pub(in crate::fight) enum ProjectileOwner {
    Actor {
        owner: FightActorRef,
        skill_slot: u16,
        /// Captured 0-based `attack_count` from blow commit for `damage_multipliers`.
        attack_index: usize,
    },
    Missile(MissilePayload),
}

#[derive(Debug, Clone)]
pub(in crate::fight) struct Projectile {
    pub(in crate::fight) id: u64,
    pub(in crate::fight) hit_buildings: Vec<crystal_damage::HitBuilding>,
    pub(in crate::fight) team: u32,
    /// Owning attacker skill or ownerless sentry missile payload.
    pub(in crate::fight) owner: ProjectileOwner,
    pub(in crate::fight) target_kind: ObjectKind,
    pub(in crate::fight) target: u64,
    /// Target domain reach captured at launch for splash damage resolution.
    pub(in crate::fight) target_reach: Reach,
    /// Whether launched without a live target (recorded with no target ref).
    pub(in crate::fight) targetless: bool,
    pub(in crate::fight) x: i64,
    pub(in crate::fight) y: i64,
    pub(in crate::fight) z: i64,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) y_q32: i64,
    pub(in crate::fight) z_q32: i64,
    pub(in crate::fight) cached_target_x: i64,
    pub(in crate::fight) cached_target_y: i64,
    pub(in crate::fight) cached_target_z: i64,
    pub(in crate::fight) cached_target_x_q32: i64,
    pub(in crate::fight) cached_target_y_q32: i64,
    pub(in crate::fight) cached_target_z_q32: i64,
    pub(in crate::fight) cached_target_radius: i64,
    pub(in crate::fight) speed: i64,
    pub(in crate::fight) life: i64,
    pub(in crate::fight) max_life: i64,
    /// Whether anti-missile interceptors may target and destroy this projectile.
    pub(in crate::fight) interceptible: bool,
    /// Refreshed before each flight step from the owning skill (always true for
    /// sentry missiles).
    pub(in crate::fight) lock_target: bool,
    /// Landing offset relative to a tracked target, in Q32.32 metres.
    pub(in crate::fight) offset_x_q32: i64,
    pub(in crate::fight) offset_z_q32: i64,
    /// Remaining vertical climb target before horizontal flight begins.
    pub(in crate::fight) climb_to_q32: Option<i64>,
    /// Maximum travel reach (source attack range plus target radius), fixed at launch.
    pub(in crate::fight) move_range_q32: i64,
    /// Active enemy shields containing the projectile's spawn point (sorted ascending).
    pub(in crate::fight) spawn_containing_shields: Vec<ObjectRef>,
    /// Last non-zero 3D displacement step in Q32.32 metres (for arrival surface backtrack).
    pub(in crate::fight) last_step_q32: (i64, i64, i64),
}

impl Projectile {
    pub(in crate::fight) fn target_ref(&self) -> Option<ObjectRef> {
        (!self.targetless).then(|| ObjectRef::new(self.target_kind, self.target))
    }

    pub(in crate::fight) fn object_ref(&self) -> ObjectRef {
        ObjectRef::new(ObjectKind::Projectile, self.id)
    }

    pub(in crate::fight) const fn actor_owner(&self) -> Option<FightActorRef> {
        match self.owner {
            ProjectileOwner::Actor { owner, .. } => Some(owner),
            ProjectileOwner::Missile(_) => None,
        }
    }

    pub(in crate::fight) fn event_source(&self) -> Option<ObjectRef> {
        self.actor_owner().map(FightActorRef::object_ref)
    }

    pub(in crate::fight) fn event_source_team(&self, simulation: &Simulation) -> Option<u32> {
        self.actor_owner().map(|owner| {
            simulation
                .fight_actor(owner)
                .filter(|view| view.alive)
                .map_or(self.team, |view| view.team)
        })
    }

    pub(in crate::fight) fn snapshot(&self) -> ProjectileState {
        ProjectileState {
            projectile_id: self.id,
            team_id: self.team,
            owner: self.event_source(),
            position: QVec3 {
                x: self.x_q32,
                y: self.y_q32,
                z: self.z_q32,
            },
            target: self.target_ref(),
            cached_target_position: QVec3 {
                x: self.cached_target_x_q32,
                y: self.cached_target_y_q32,
                z: self.cached_target_z_q32,
            },
            cached_target_radius: space_to_q32(self.cached_target_radius),
            move_range: self.move_range_q32,
            life: GaugeI32 {
                current: i32::try_from(self.life).expect("projectile life fits i32"),
                maximum: i32::try_from(self.max_life).expect("projectile life fits i32"),
            },
            spawn_containing_shields: self.spawn_containing_shields.clone(),
        }
    }
}

/// Distance travelled by a projectile in one logic tick, in Q32.32 metres.
fn projectile_step_q32(projectile: &Projectile) -> i64 {
    q32_mul(
        space_to_q32(projectile.speed),
        Q32_ONE.saturating_mul(LOGIC_TICK_TIME_UNITS.cast_signed())
            / TIME_UNITS_PER_SECOND.cast_signed(),
    )
}

impl Simulation {
    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn step_projectiles(&mut self, events: &mut Vec<Event>) -> Result<()> {
        let mut retained = Vec::with_capacity(self.projectiles.len());
        // Step active projectiles in reverse registration order while
        // preserving forward registration order for subsequent ticks.
        for mut projectile in std::mem::take(&mut self.projectiles).into_iter().rev() {
            if let Some(height_q32) = projectile.climb_to_q32 {
                if projectile.y_q32 >= height_q32 {
                    projectile.climb_to_q32 = None;
                } else {
                    let dy_q32 = height_q32.saturating_sub(projectile.y_q32);
                    let distance_q32 = native_q32_magnitude_3d(0, dy_q32, 0);
                    let move_q32 = projectile_step_q32(&projectile);
                    if distance_q32 > 0 {
                        let reciprocal = q32_div(Q32_ONE, distance_q32);
                        let climbed = q32_mul(q32_mul(dy_q32, reciprocal), move_q32);
                        projectile.y_q32 = projectile.y_q32.saturating_add(climbed);
                    }
                    projectile.y = q32_to_space_rounded(projectile.y_q32);
                    if projectile.y_q32 >= height_q32 {
                        projectile.climb_to_q32 = None;
                    }
                }
                retained.push(projectile);
                continue;
            }
            match &projectile.owner {
                ProjectileOwner::Actor {
                    owner, skill_slot, ..
                } => {
                    let source = self
                        .skill_attacker(self.skill_at_slot(*owner, usize::from(*skill_slot)))
                        .ok_or_else(|| Error::new("projectile data source is absent"))?;
                    projectile.lock_target = !projectile.targetless && source.lock_target;
                }
                ProjectileOwner::Missile(_) => {
                    projectile.lock_target = !projectile.targetless;
                }
            }
            let followed = if projectile.lock_target {
                match projectile.target_kind {
                    ObjectKind::Unit => self
                        .actors
                        .get(&projectile.target)
                        .filter(|actor| actor.alive())
                        .map(|target| {
                            (
                                target.x_q32,
                                unit_height(target.domain),
                                target.z_q32,
                                target.rules.collision_radius(),
                            )
                        }),
                    ObjectKind::Building => self
                        .buildings
                        .iter()
                        .find(|building| {
                            building.building_id == projectile.target && building_alive(building)
                        })
                        .map(|building| {
                            (
                                building.position.x,
                                0,
                                building.position.z,
                                building_radius(building),
                            )
                        }),
                    _ => None,
                }
            } else {
                None
            };
            if let Some((x_q32, y, z_q32, radius)) = followed {
                projectile.cached_target_x_q32 = x_q32.saturating_add(projectile.offset_x_q32);
                projectile.cached_target_z_q32 = z_q32.saturating_add(projectile.offset_z_q32);
                projectile.cached_target_x = q32_to_space_rounded(projectile.cached_target_x_q32);
                projectile.cached_target_y = y;
                projectile.cached_target_z = q32_to_space_rounded(projectile.cached_target_z_q32);
                projectile.cached_target_y_q32 = space_to_q32(projectile.cached_target_y);
                projectile.cached_target_radius = radius;
            }
            if !self.within_owner_reach(&projectile) {
                self.on_projectile_removed(projectile.id);
                events.push(spent_on_nothing(&projectile));
                continue;
            }
            let dx_q32 = projectile
                .cached_target_x_q32
                .saturating_sub(projectile.x_q32);
            let dz_q32 = projectile
                .cached_target_z_q32
                .saturating_sub(projectile.z_q32);
            let dy_q32 = projectile
                .cached_target_y_q32
                .saturating_sub(projectile.y_q32);
            let distance_q32 = native_q32_magnitude_3d(dx_q32, dy_q32, dz_q32);
            if distance_q32 < space_to_q32(projectile.cached_target_radius) {
                let last_position = (projectile.x_q32, projectile.y_q32, projectile.z_q32);
                self.on_projectile_removed(projectile.id);
                if self.try_absorb_projectile_on_arrival(&projectile, distance_q32, events)? {
                    self.projectile_hit_building(&mut projectile, last_position)?;
                } else {
                    self.impact(&projectile, events)?;
                    self.projectile_hit_building(&mut projectile, last_position)?;
                }
            } else {
                let (last_x_q32, last_y_q32, last_z_q32) =
                    (projectile.x_q32, projectile.y_q32, projectile.z_q32);
                let step_q32 = projectile_step_q32(&projectile);
                if distance_q32 > 0 {
                    let move_q32 = step_q32.min(distance_q32);
                    let reciprocal = q32_div(Q32_ONE, distance_q32);
                    let sx = q32_mul(q32_mul(dx_q32, reciprocal), move_q32);
                    let sy = q32_mul(q32_mul(dy_q32, reciprocal), move_q32);
                    let sz = q32_mul(q32_mul(dz_q32, reciprocal), move_q32);
                    if sx != 0 || sy != 0 || sz != 0 {
                        projectile.last_step_q32 = (sx, sy, sz);
                    }
                    projectile.x_q32 = projectile.x_q32.saturating_add(sx);
                    projectile.y_q32 = projectile.y_q32.saturating_add(sy);
                    projectile.z_q32 = projectile.z_q32.saturating_add(sz);
                }
                projectile.x = q32_to_space_rounded(projectile.x_q32);
                projectile.y = q32_to_space_rounded(projectile.y_q32);
                projectile.z = q32_to_space_rounded(projectile.z_q32);
                if self.try_absorb_projectile_in_flight(
                    &projectile,
                    (last_x_q32, last_y_q32, last_z_q32),
                    events,
                )? {
                    self.on_projectile_removed(projectile.id);
                    self.projectile_hit_building(
                        &mut projectile,
                        (last_x_q32, last_y_q32, last_z_q32),
                    )?;
                    continue;
                }
                if projectile.interceptible {
                    self.on_projectile_moved(
                        projectile.id,
                        projectile.team,
                        projectile.x_q32,
                        projectile.y_q32,
                        projectile.z_q32,
                    );
                }
                self.projectile_hit_building(
                    &mut projectile,
                    (last_x_q32, last_y_q32, last_z_q32),
                )?;
                retained.push(projectile);
            }
        }
        retained.reverse();
        self.projectiles = retained;
        Ok(())
    }

    /// Absorbs `projectile` mid-flight if its new 3D position entered an active
    /// enemy shield that did not contain its spawn point.
    pub(in crate::fight) fn try_absorb_projectile_in_flight(
        &mut self,
        projectile: &Projectile,
        outside_pos: math::Vector,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        if !self.shields.has_battle_shields() {
            return Ok(false);
        }
        if let ProjectileOwner::Actor {
            owner, skill_slot, ..
        } = projectile.owner
        {
            let skill_ref = self.skill_at_slot(owner, usize::from(skill_slot));
            if self
                .skill_attacker(skill_ref)
                .is_some_and(|source| source.attack.crosses_shields)
            {
                return Ok(false);
            }
        }
        let Some(shield_id) = self.shields.first_enemy_shield_containing(
            projectile.team,
            projectile.x_q32,
            projectile.y_q32,
            projectile.z_q32,
            &projectile.spawn_containing_shields,
        ) else {
            return Ok(false);
        };
        self.absorb_projectile_by_shield(projectile, shield_id, outside_pos, events)?;
        Ok(true)
    }

    /// Absorbs `projectile` on its arrival tick if the impact would resolve and
    /// its position lies inside a non-spawn active enemy shield.
    pub(in crate::fight) fn try_absorb_projectile_on_arrival(
        &mut self,
        projectile: &Projectile,
        distance_q32: i64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        if !self.shields.has_battle_shields() {
            return Ok(false);
        }
        let (splash_radius, simulated) = match &projectile.owner {
            ProjectileOwner::Actor {
                owner, skill_slot, ..
            } => {
                let skill_ref = self.skill_at_slot(*owner, usize::from(*skill_slot));
                let Some(attacker) = self.skill_attacker(skill_ref) else {
                    return Ok(false);
                };
                if attacker.attack.crosses_shields {
                    return Ok(false);
                }
                let simulated = matches!(
                    attacker.attack.path,
                    crate::rules::AttackPath::Projectile {
                        simulated_motion: true,
                        ..
                    }
                );
                (attacker.splash_radius, simulated)
            }
            ProjectileOwner::Missile(payload) => (payload.splash_radius, false),
        };
        let target = match projectile.target_kind {
            ObjectKind::Building => FightActorRef::Building(projectile.target),
            _ => FightActorRef::Unit(projectile.target),
        };
        let lands_on_nothing = (simulated || splash_radius == 0)
            && !self
                .fight_actor(target)
                .is_some_and(|view| view.alive && view.visibility != Visibility::Hide);
        let lands_on_friendly = splash_radius == 0
            && self
                .fight_actor(target)
                .is_some_and(|view| view.team == projectile.team);
        if lands_on_nothing || lands_on_friendly {
            return Ok(false);
        }
        let Some(shield_id) = self.shields.first_enemy_shield_containing(
            projectile.team,
            projectile.x_q32,
            projectile.y_q32,
            projectile.z_q32,
            &projectile.spawn_containing_shields,
        ) else {
            return Ok(false);
        };
        let outside_pos = if projectile.last_step_q32 != (0, 0, 0) {
            let step_q32 = projectile_step_q32(projectile);
            let back_dist = if distance_q32 == 0 {
                step_q32
            } else {
                step_q32.min(distance_q32)
            };
            let negated = (
                projectile.last_step_q32.0.wrapping_neg(),
                projectile.last_step_q32.1.wrapping_neg(),
                projectile.last_step_q32.2.wrapping_neg(),
            );
            let back = math::scale(math::normalized(negated), back_dist);
            (
                projectile.x_q32.saturating_add(back.0),
                projectile.y_q32.saturating_add(back.1),
                projectile.z_q32.saturating_add(back.2),
            )
        } else if let Some(owner) = projectile
            .actor_owner()
            .and_then(|owner| self.fight_actor(owner))
        {
            (owner.x_q32, projectile.y_q32, owner.z_q32)
        } else {
            (projectile.x_q32, projectile.y_q32, projectile.z_q32)
        };
        self.absorb_projectile_by_shield(projectile, shield_id, outside_pos, events)?;
        Ok(true)
    }

    /// Executes shield detonation for an intercepted projectile: computes the
    /// `radius + 0.5m` surface point, routes through `perform_damage` (draining
    /// the shield and resolving area splash against exposed targets outside the
    /// domes when `splash_radius > 0`), and emits `ProjectileRemoved`.
    fn absorb_projectile_by_shield(
        &mut self,
        projectile: &Projectile,
        shield_id: u64,
        outside_pos: math::Vector,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let aimed = if projectile.target_kind == ObjectKind::Building {
            FightActorRef::Building(projectile.target)
        } else {
            FightActorRef::Unit(projectile.target)
        };
        let inside_pos = (projectile.x_q32, projectile.y_q32, projectile.z_q32);
        let surface = self
            .shields
            .get(shield_id)
            .expect("matched active shield exists")
            .surface_point(inside_pos, outside_pos);
        let (struck, removed_source, removed_source_team) = match &projectile.owner {
            ProjectileOwner::Actor {
                owner,
                skill_slot,
                attack_index,
            } => {
                let (held_by, slot_offset) = self.skills(*owner).at_slot(usize::from(*skill_slot));
                let skill_ref = SkillRef {
                    owner: *owner,
                    slot: held_by,
                };
                let (splash_radius, crosses_shields) = self
                    .skill_attacker(skill_ref)
                    .map_or((0, false), |attacker| {
                        (attacker.splash_radius, attacker.attack.crosses_shields)
                    });
                let amount = self.skill_damage_against_slot_blow(
                    skill_ref,
                    slot_offset,
                    self.domain_of(aimed),
                    *attack_index,
                )?;
                let source_team = self
                    .fight_actor(*owner)
                    .filter(|view| view.alive)
                    .map_or(projectile.team, |view| view.team);
                let hit = DamageHit {
                    source: Some(skill_ref.owner.object_ref()),
                    skill_slot: Some(*skill_slot),
                    center_q32: (surface.0, surface.2),
                    center_y_q32: Some(surface.1),
                    splash_radius,
                    crosses_shields,
                    shield_damage: self.skill_shield_damage(skill_ref),
                    skill_damage: Some(super::damage::SkillDamage::Skill {
                        skill_ref,
                        slot_offset,
                        attack_index: *attack_index,
                    }),
                    shield: self.projectile_impact_shield(*owner, splash_radius, shield_id),
                    ..DamageHit::of_projectile(projectile, aimed, amount, projectile.target_reach)
                };
                let struck = self.perform_damage(hit, events)?;
                self.extra_hit_effect(
                    skill_ref,
                    &struck.targets,
                    surface,
                    projectile.team,
                    events,
                )?;
                (struck, Some(owner.object_ref()), Some(source_team))
            }
            ProjectileOwner::Missile(payload) => {
                let struck = self.missile_hit_at(
                    projectile,
                    payload,
                    aimed,
                    (surface.0, surface.2),
                    Some(surface.1),
                    Some(shield_id),
                    events,
                )?;
                (struck, None, None)
            }
        };
        let absorbed_by = struck.absorbed_by;
        events.push(event(
            Some(projectile.object_ref()),
            removed_source,
            removed_source_team,
            Some(aimed.object_ref()),
            EventPayload::ProjectileRemoved {
                position: QVec3 {
                    x: surface.0,
                    y: surface.1,
                    z: surface.2,
                },
                intercepted: false,
                absorbed_by,
            },
        ));
        let mut ends = Vec::new();
        self.record_ends(struck.ends, &mut ends);
        self.fallen_buildings.extend(ends);
        Ok(())
    }

    /// Checks 3D edge-to-edge reach from the projectile's owner (using its last
    /// position even if dead) for target-locking projectiles. Ownerless sentry
    /// missiles skip this check and fly until impact or interception.
    fn within_owner_reach(&self, projectile: &Projectile) -> bool {
        if !projectile.lock_target {
            return true;
        }
        let ProjectileOwner::Actor { owner, .. } = projectile.owner else {
            return true;
        };
        let Some(view) = self.fight_actor(owner) else {
            return true;
        };
        let owner_height = match owner {
            FightActorRef::Unit(id) => unit_height(self.actors[&id].domain),
            FightActorRef::Building(_) => 0,
        };
        let target_height = match projectile.target_kind {
            ObjectKind::Unit => unit_height(self.actors[&projectile.target].domain),
            _ => 0,
        };
        let radius_q32 = space_to_q32(view.radius);
        let reach_q32 = radius_q32.saturating_add(projectile.move_range_q32);
        let rise_q32 = space_to_q32(target_height.saturating_sub(owner_height));
        let reach_q32 = if rise_q32 == 0 {
            reach_q32
        } else {
            q32_sqrt(q32_mul(reach_q32, reach_q32).saturating_add(q32_mul(rise_q32, rise_q32)))
        };
        native_q32_magnitude_3d(
            projectile.x_q32.saturating_sub(view.x_q32),
            projectile.y_q32.saturating_sub(space_to_q32(owner_height)),
            projectile.z_q32.saturating_sub(view.z_q32),
        )
        .saturating_sub(radius_q32)
            <= reach_q32
    }

    pub(in crate::fight) fn impact(
        &mut self,
        projectile: &Projectile,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let aimed = if projectile.target_kind == ObjectKind::Building {
            FightActorRef::Building(projectile.target)
        } else {
            FightActorRef::Unit(projectile.target)
        };
        let (struck, source, source_team) = match &projectile.owner {
            ProjectileOwner::Actor {
                owner,
                skill_slot,
                attack_index,
            } => {
                let skill_ref = self.skill_at_slot(*owner, usize::from(*skill_slot));
                let struck = self.actor_hit(
                    projectile,
                    skill_ref,
                    *skill_slot,
                    *attack_index,
                    aimed,
                    projectile.target_reach,
                    events,
                )?;
                let source_team = self
                    .fight_actor(*owner)
                    .filter(|view| view.alive)
                    .map_or(projectile.team, |view| view.team);
                (struck, Some(owner.object_ref()), Some(source_team))
            }
            ProjectileOwner::Missile(payload) => {
                let struck = self.missile_hit(projectile, payload, aimed, events)?;
                (struck, None, None)
            }
        };
        events.push(event(
            Some(projectile.object_ref()),
            source,
            source_team,
            Some(aimed.object_ref()),
            EventPayload::ProjectileRemoved {
                position: QVec3 {
                    x: projectile.x_q32,
                    y: projectile.y_q32,
                    z: projectile.z_q32,
                },
                intercepted: false,
                absorbed_by: struck.absorbed_by,
            },
        ));
        let mut ends = Vec::new();
        self.record_ends(struck.ends, &mut ends);
        self.fallen_buildings.extend(ends);
        Ok(())
    }

    /// Resolves a sentry missile contraption impact through the single damage
    /// pipeline and applies any configured impact buff to surviving hit units.
    fn missile_hit(
        &mut self,
        projectile: &Projectile,
        payload: &MissilePayload,
        aimed: FightActorRef,
        events: &mut Vec<Event>,
    ) -> Result<super::damage::Struck> {
        self.missile_hit_at(
            projectile,
            payload,
            aimed,
            (projectile.x_q32, projectile.z_q32),
            None,
            None,
            events,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn missile_hit_at(
        &mut self,
        projectile: &Projectile,
        payload: &MissilePayload,
        aimed: FightActorRef,
        center_q32: (i64, i64),
        center_y_q32: Option<i64>,
        shield: Option<u64>,
        events: &mut Vec<Event>,
    ) -> Result<super::damage::Struck> {
        let hit = DamageHit {
            center_q32,
            center_y_q32,
            splash_radius: payload.splash_radius,
            shield,
            ..DamageHit::of_projectile(projectile, aimed, payload.damage, projectile.target_reach)
        };
        let struck = self.perform_damage(hit, events)?;
        if let Some(buff) = &payload.buff {
            let mut row = super::buff::BuffRow::from_spec(
                crate::rules::BuffSpec {
                    id: buff.buff_id,
                    divide: 0,
                    additive: false,
                },
                buff.ticks,
                buff.entries.clone(),
            );
            row.debuff = buff.debuff;
            for &target in &struck.targets {
                if let FightActorRef::Unit(unit_id) = target
                    && self.actors.get(&unit_id).is_some_and(Actor::alive)
                {
                    self.write_buff(unit_id, None, projectile.team, &row, events)?;
                }
            }
        }
        Ok(struck)
    }

    // The shooter can enter the dome between launch and detonation. Keep the
    // surface collision point, but resolve a direct hit against the target.
    fn projectile_impact_shield(
        &self,
        owner: FightActorRef,
        splash_radius: i64,
        shield_id: u64,
    ) -> Option<u64> {
        if splash_radius == 0
            && let Some((x, y, z)) = self.fight_actor_3d_pos(owner)
            && self
                .shields
                .get(shield_id)
                .is_some_and(|shield| shield.contains_3d(x, y, z))
        {
            return None;
        }
        Some(shield_id)
    }

    /// Resolves a unit projectile impact through the single damage pipeline.
    #[allow(clippy::too_many_arguments)]
    fn actor_hit(
        &mut self,
        projectile: &Projectile,
        skill_ref: SkillRef,
        skill_slot: u16,
        attack_index: usize,
        aimed: FightActorRef,
        reach: Reach,
        events: &mut Vec<Event>,
    ) -> Result<super::damage::Struck> {
        let (splash_radius, crosses_shields) = self
            .skill_attacker(skill_ref)
            .map(|attacker| (attacker.splash_radius, attacker.attack.crosses_shields))
            .ok_or_else(|| Error::new("projectile owner is absent"))?;
        let (_, slot_offset) = self
            .skills(skill_ref.owner)
            .at_slot(usize::from(skill_slot));
        let amount = self.skill_damage_against_slot_blow(
            skill_ref,
            slot_offset,
            self.domain_of(aimed),
            attack_index,
        )?;
        let simulated = self.skill_attacker(skill_ref).is_some_and(|attacker| {
            matches!(
                attacker.attack.path,
                crate::rules::AttackPath::Projectile {
                    simulated_motion: true,
                    ..
                }
            )
        });
        let target = match projectile.target_kind {
            ObjectKind::Building => FightActorRef::Building(projectile.target),
            _ => FightActorRef::Unit(projectile.target),
        };
        let lands_on_nothing = (simulated || splash_radius == 0)
            && !self
                .fight_actor(target)
                .is_some_and(|view| view.alive && view.visibility != Visibility::Hide);
        let lands_on_friendly = splash_radius == 0
            && self
                .fight_actor(target)
                .is_some_and(|view| view.team == projectile.team);
        let struck = if lands_on_nothing || lands_on_friendly {
            super::damage::Struck::default()
        } else {
            let shield =
                if splash_radius == 0 && !crosses_shields && self.shields.has_battle_shields() {
                    self.fight_actor_3d_pos(target)
                        .and_then(|pos| {
                            self.shields.first_enemy_shield_containing(
                                projectile.team,
                                pos.0,
                                pos.1,
                                pos.2,
                                &projectile.spawn_containing_shields,
                            )
                        })
                        .and_then(|id| {
                            self.projectile_impact_shield(skill_ref.owner, splash_radius, id)
                        })
                } else {
                    None
                };
            let hit = DamageHit {
                source: Some(skill_ref.owner.object_ref()),
                skill_slot: Some(skill_slot),
                splash_radius,
                crosses_shields,
                shield_damage: self.skill_shield_damage(skill_ref),
                skill_damage: Some(super::damage::SkillDamage::Skill {
                    skill_ref,
                    slot_offset,
                    attack_index,
                }),
                shield,
                ..DamageHit::of_projectile(projectile, aimed, amount, reach)
            };
            let struck = self.perform_damage(hit, events)?;
            let center = (projectile.x_q32, projectile.y_q32, projectile.z_q32);
            self.extra_hit_effect(skill_ref, &struck.targets, center, projectile.team, events)?;
            struck
        };
        Ok(struck)
    }

    /// Applies an extra skill's direct on-hit buff and/or ground terrain at `center`.
    pub(in crate::fight) fn extra_hit_effect(
        &mut self,
        skill_ref: SkillRef,
        struck_targets: &[FightActorRef],
        center: (i64, i64, i64),
        fallback_team: u32,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        if let (FightActorRef::Unit(owner_id), SkillSlot::Extra(extra_idx)) =
            (skill_ref.owner, skill_ref.slot)
            && let Some((direct_buff, spawn_terrain)) = self
                .extra_skills
                .get(&owner_id)
                .and_then(|list| list.get(extra_idx))
                .map(|cfg| (cfg.direct_buff.clone(), cfg.spawn_terrain.clone()))
        {
            let source_team = self
                .fight_actor(skill_ref.owner)
                .filter(|view| view.alive)
                .map_or(fallback_team, |view| view.team);
            let owner_ref = skill_ref.owner.object_ref();
            if let Some(buff) = direct_buff {
                self.apply_struck_buff(
                    struck_targets,
                    Some(owner_ref),
                    source_team,
                    &buff,
                    events,
                )?;
            }
            if let Some(st) = spawn_terrain {
                let terrain_type = super::terrain::map_terrain_type(st.kind);
                let (radius_q32, life_time_q32) =
                    if st.kind == mechcore_modpack::pack_rules::TerrainKind::Fire {
                        let (r, lt) = self.resolve_unit_ground_fire_params(owner_id, false);
                        (r, Some(lt))
                    } else {
                        (st.radius_q32, st.life_time_q32)
                    };
                self.spawn_terrain(super::terrain::TerrainSpawn {
                    source: owner_ref,
                    origin: mechcore_frame::TerrainOrigin::Unit { owner: owner_ref },
                    provider: super::terrain::TerrainProvider::Unit {
                        team: source_team,
                        owner: owner_ref,
                    },
                    team_id: source_team,
                    terrain_type,
                    position_q32: center,
                    radius_q32,
                    life_time_q32,
                    fire_life_time_q32: st.fire_life_time_q32,
                    remote_damage_reduction_q32: 0,
                    buff: st.buff,
                    spec_rounds: st.rounds.max(1),
                    elapsed_rounds: 0,
                    cut_by_shields: st.kind != mechcore_modpack::pack_rules::TerrainKind::Sandstorm,
                    converted: false,
                    initial_grid: None,
                })?;
            }
        }
        Ok(())
    }
}

/// Emits a projectile removal event when a projectile expires without impact.
fn spent_on_nothing(projectile: &Projectile) -> Event {
    event(
        Some(projectile.object_ref()),
        projectile.event_source(),
        projectile.actor_owner().map(|_| projectile.team),
        projectile.target_ref(),
        EventPayload::ProjectileRemoved {
            position: QVec3 {
                x: projectile.x_q32,
                y: projectile.y_q32,
                z: projectile.z_q32,
            },
            intercepted: false,
            absorbed_by: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use mechcore_frame::TerrainType;

    use crate::{
        fight::{FightActorRef, SkillRef},
        test_support::{LayoutDraft, PackDraft, unit_on},
    };

    fn burning_extra_weapon_catalog() -> crate::SimulationCatalog {
        let mut draft = PackDraft::sandbox();
        draft
            .rules_mut(|rules| {
                let g = rules.units.get_mut("guardian").unwrap();
                for (slot, order, terrain_json) in [
                    (
                        "fire_bomb",
                        1,
                        r#"{"type":"spawn_terrain","kind":"fire","radius":18,"life_time":12}"#,
                    ),
                    (
                        "oil_bomb",
                        2,
                        r#"{"type":"spawn_terrain","kind":"oil","radius":18,"fire_life_time":12,"rounds":1,"buff":{"slug":"oil_slow","duration":1,"move_speed_rate":-0.5}}"#,
                    ),
                ] {
                    g.skill_slots.insert(
                        slot.to_owned(),
                        mechcore_modpack::testing::decode_rule(&format!(
                            r#"{{"order":{order},"unlock":{{"tech":"{slot}"}},"scheduling":"independent","mounts":[0],"targets":"ground","range":160,"attack_half_angle":180,"timing":{{"interval":16}},"delivery":{{"type":"projectile","speed":100}},"splash_radius":18,"on_hit":[{{"type":"damage","amount":{{"kind":"flat","value":0}}}},{terrain_json}]}}"#
                        ))
                        .unwrap(),
                    );
                }
                rules.tactics.insert(
                    "drop_guardian".to_owned(),
                    mechcore_modpack::testing::decode_rule(
                        r#"{"cooldown":{"initial":0,"spent":2},"deployment":{"positions":1,"shape":{"type":"circle","radius":20},"map_rule":"overlap"},"effect":{"category":"support","unit":"guardian","max_count":1,"per_time":1,"appear":"transition","start_time":0,"create_interval":0.1}}"#,
                    )
                    .unwrap(),
                );
            })
            .tech("guardian", "fire_bomb", Vec::new())
            .tech("guardian", "oil_bomb", Vec::new());
        draft.compile()
    }

    #[test]
    fn extra_weapon_ground_fire_sums_burns_and_caches_first_request_across_summon_death() {
        let catalog = burning_extra_weapon_catalog();
        let spawn_summon = || {
            let mut sim = LayoutDraft::new()
                .blue_tech("guardian", &["fire_bomb", "oil_bomb"])
                .blue("sniper", 0, -250)
                .blue_power("{name: drop_guardian, positions: [{x: 0, y: -100}]}")
                .red("sniper", 0, -250)
                .sim(&catalog);
            for step in 0..80 {
                sim.step(step).unwrap();
                if let Some(&id) = sim
                    .spawner
                    .summoned_units
                    .iter()
                    .find(|id| sim.actors.contains_key(id))
                {
                    return (sim, id);
                }
            }
            panic!("summoned guardian never joined");
        };

        // 1. First fire BEFORE summon dies caches summed (36m, 480 ticks);
        //    oil still spawns at its own 18m; post-death fire reuses cached (36m, 480 ticks).
        let (mut sim_alive, summon_id) = spawn_summon();
        let mut events = Vec::new();
        sim_alive
            .extra_hit_effect(
                SkillRef::extra(FightActorRef::Unit(summon_id), 0),
                &[],
                (0, 0, 0),
                0,
                &mut events,
            )
            .unwrap();
        sim_alive
            .extra_hit_effect(
                SkillRef::extra(FightActorRef::Unit(summon_id), 1),
                &[],
                (200 << 32, 0, 0),
                0,
                &mut events,
            )
            .unwrap();
        let snaps = sim_alive.terrains.snapshots();
        let fire1 = snaps
            .iter()
            .find(|t| t.terrain_type == TerrainType::Fire)
            .unwrap();
        let oil1 = snaps
            .iter()
            .find(|t| t.terrain_type == TerrainType::Oil)
            .unwrap();
        assert_eq!(
            (fire1.radius >> 32, fire1.logic_lifetime.unwrap().limit),
            (36, 480)
        );
        assert_eq!(oil1.radius >> 32, 18);

        sim_alive.actors.get_mut(&summon_id).unwrap().life = 0;
        sim_alive.clear_dead_summon(summon_id).unwrap();
        sim_alive
            .extra_hit_effect(
                SkillRef::extra(FightActorRef::Unit(summon_id), 0),
                &[],
                (100 << 32, 0, 0),
                0,
                &mut events,
            )
            .unwrap();
        let fire2 = sim_alive
            .terrains
            .snapshots()
            .into_iter()
            .find(|t| t.position.x == (100 << 32))
            .unwrap();
        assert_eq!(
            (fire2.radius >> 32, fire2.logic_lifetime.unwrap().limit),
            (36, 480)
        );

        // 2. First fire AFTER summon dies reads cleared overlays and caches (0m, 0 ticks)
        //    without falling back to the projectile's 18m / 12s parameters.
        let (mut sim_dead, dead_id) = spawn_summon();
        sim_dead.actors.get_mut(&dead_id).unwrap().life = 0;
        sim_dead.clear_dead_summon(dead_id).unwrap();
        sim_dead
            .extra_hit_effect(
                SkillRef::extra(FightActorRef::Unit(dead_id), 0),
                &[],
                (0, 0, 0),
                0,
                &mut Vec::new(),
            )
            .unwrap();
        let zero_fire = sim_dead.terrains.snapshots().pop().unwrap();
        assert_eq!(zero_fire.terrain_type, TerrainType::Fire);
        assert_eq!((zero_fire.radius, zero_fire.logic_lifetime), (0, None));
    }

    #[test]
    fn extra_weapon_in_flight_fire_keeps_derived_params_under_emp() {
        let mut draft = PackDraft::sandbox();
        draft
            .rules_mut(|rules| {
                let g = rules.units.get_mut("guardian").unwrap();
                for (slot, order, terrain_json) in [
                    (
                        "fire_bomb",
                        1,
                        r#"{"type":"spawn_terrain","kind":"fire","radius":18,"life_time":12}"#,
                    ),
                    (
                        "oil_bomb",
                        2,
                        r#"{"type":"spawn_terrain","kind":"oil","radius":18,"fire_life_time":12,"rounds":1,"buff":{"slug":"oil_slow","duration":1,"move_speed_rate":-0.5}}"#,
                    ),
                ] {
                    g.skill_slots.insert(
                        slot.to_owned(),
                        mechcore_modpack::testing::decode_rule(&format!(
                            r#"{{"order":{order},"unlock":{{"tech":"{slot}"}},"scheduling":"independent","mounts":[0],"targets":"ground","range":160,"attack_half_angle":180,"timing":{{"interval":16}},"delivery":{{"type":"projectile","speed":100}},"splash_radius":18,"on_hit":[{{"type":"damage","amount":{{"kind":"flat","value":0}}}},{terrain_json}]}}"#
                        ))
                        .unwrap(),
                    );
                }
            })
            .tech("guardian", "fire_bomb", Vec::new())
            .tech("guardian", "oil_bomb", Vec::new())
            .tech_json(
                "guardian",
                "self_emp",
                r#"{"supply":100,"effects":[{"type":"buff_trigger","trigger":"on_battle_start","target":"self","buff":{"slug":"emp_lock","duration":10,"debuff":true,"disable_technology":true}}]}"#,
            );
        let catalog = draft.compile();
        let mut sim = LayoutDraft::new()
            .blue_tech("guardian", &["fire_bomb", "oil_bomb", "self_emp"])
            .blue("guardian", 0, -200)
            .red("sniper", 0, -200)
            .sim(&catalog);
        let blue = unit_on(&sim, 0);
        sim.step(0).unwrap();
        assert!(sim.is_tech_disabled(blue));
        sim.extra_hit_effect(
            SkillRef::extra(FightActorRef::Unit(blue), 0),
            &[],
            (0, 0, 0),
            0,
            &mut Vec::new(),
        )
        .unwrap();
        let fire = sim.terrains.snapshots().pop().unwrap();
        assert_eq!(fire.terrain_type, TerrainType::Fire);
        assert_eq!(
            (fire.radius >> 32, fire.logic_lifetime.unwrap().limit),
            (36, 480)
        );
    }
}
