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
            spawn_containing_shields: Vec::new(),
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
                retained.push(projectile);
                continue;
            }
            match &projectile.owner {
                ProjectileOwner::Actor { owner, skill_slot } => {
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
                // Future hook: arrival shield absorption.
                self.impact(&projectile, events)?;
                self.projectile_hit_building(&mut projectile, last_position)?;
            } else {
                let (last_x_q32, last_y_q32, last_z_q32) =
                    (projectile.x_q32, projectile.y_q32, projectile.z_q32);
                let step_q32 = projectile_step_q32(&projectile);
                if distance_q32 > 0 {
                    let move_q32 = step_q32.min(distance_q32);
                    let reciprocal = q32_div(Q32_ONE, distance_q32);
                    projectile.x_q32 = projectile
                        .x_q32
                        .saturating_add(q32_mul(q32_mul(dx_q32, reciprocal), move_q32));
                    projectile.y_q32 = projectile
                        .y_q32
                        .saturating_add(q32_mul(q32_mul(dy_q32, reciprocal), move_q32));
                    projectile.z_q32 = projectile
                        .z_q32
                        .saturating_add(q32_mul(q32_mul(dz_q32, reciprocal), move_q32));
                }
                projectile.x = q32_to_space_rounded(projectile.x_q32);
                projectile.y = q32_to_space_rounded(projectile.y_q32);
                projectile.z = q32_to_space_rounded(projectile.z_q32);
                // Future hook: mid-flight shield absorption.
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
            ProjectileOwner::Actor { owner, skill_slot } => {
                let skill_ref = self.skill_at_slot(*owner, usize::from(*skill_slot));
                let struck = self.actor_hit(
                    projectile,
                    skill_ref,
                    *skill_slot,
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
                absorbed_by: None,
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
        let hit = DamageHit {
            splash_radius: payload.splash_radius,
            ..DamageHit::of_projectile(projectile, aimed, payload.damage, projectile.target_reach)
        };
        let struck = self.perform_damage(hit, events)?;
        if let Some(buff) = &payload.buff {
            let row = super::buff::BuffRow::from_spec(
                crate::rules::BuffSpec {
                    id: buff.buff_id,
                    divide: 0,
                    additive: false,
                },
                buff.ticks,
                buff.entries.clone(),
            );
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

    /// Resolves a unit projectile impact through the single damage pipeline.
    fn actor_hit(
        &mut self,
        projectile: &Projectile,
        skill_ref: SkillRef,
        skill_slot: u16,
        aimed: FightActorRef,
        reach: Reach,
        events: &mut Vec<Event>,
    ) -> Result<super::damage::Struck> {
        let splash_radius = self
            .skill_attacker(skill_ref)
            .map(|attacker| attacker.splash_radius)
            .ok_or_else(|| Error::new("projectile owner is absent"))?;
        let amount = self.skill_damage_against(skill_ref, self.domain_of(aimed))?;
        let hit = DamageHit {
            source: Some(skill_ref.owner.object_ref()),
            skill_slot: Some(skill_slot),
            splash_radius,
            skill_damage: Some(super::damage::SkillDamage::Skill { skill_ref }),
            ..DamageHit::of_projectile(projectile, aimed, amount, reach)
        };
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
            // Future hook: on-hit direct skill buff and ground terrain.
            self.perform_damage(hit, events)?
        };
        Ok(struck)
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
