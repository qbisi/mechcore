use super::*;

#[derive(Debug, Clone)]
pub(in crate::fight) struct Projectile {
    pub(in crate::fight) id: u64,
    pub(in crate::fight) hit_buildings: Vec<building_damage::HitBuilding>,
    pub(in crate::fight) team: u32,
    /// Who released it.
    pub(in crate::fight) shooter: Shooter,
    /// The owner's skill that released it.
    pub(in crate::fight) skill_slot: u16,
    pub(in crate::fight) target_kind: ObjectKind,
    pub(in crate::fight) target: u64,
    /// Target domain reach captured at launch for splash damage resolution,
    /// preserved even if the target changes domain in flight.
    pub(in crate::fight) target_reach: Reach,
    /// Whether this projectile was launched without a live target (recorded
    /// with no target reference).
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
    /// What is left of its life, which only an interceptor takes.
    pub(in crate::fight) life: i64,
    pub(in crate::fight) max_life: i64,
    pub(in crate::fight) interceptible: bool,
    /// The interceptors whose reach it is in, as it last moved.
    pub(in crate::fight) sources: Vec<u64>,
    /// The data source's tracking setting, refreshed before each flying
    /// update, shared by its target refresh, reach check and impact.
    pub(in crate::fight) lock_target: bool,
    /// Where a projectile that follows its target lands relative to it.
    pub(in crate::fight) offset_x_q32: i64,
    pub(in crate::fight) offset_z_q32: i64,
    /// The height a projectile still climbs to before it flies at its
    /// target, if it has not reached it.
    pub(in crate::fight) climb_to_q32: Option<i64>,
    /// Enemy shields containing the projectile at spawn time, ignored for the
    /// remainder of its flight.
    pub(in crate::fight) spawn_shields: Vec<u64>,
    /// Shield that intercepted this projectile, if any.
    pub(in crate::fight) absorbed_by: Option<u64>,
    /// Last non-zero 3D displacement vector; zero before the first move.
    pub(in crate::fight) move_direction: (i64, i64, i64),
    /// Maximum travel reach (source attack range plus target radius), fixed at launch.
    pub(in crate::fight) move_range_q32: i64,
}

/// Entity or contraption that launched a projectile.
#[derive(Debug, Clone)]
pub(in crate::fight) enum Shooter {
    /// A unit or attacking construction.
    Actor(FightActorRef),
    /// An unowned missile contraption whose payload resolves on impact.
    Missile(MissileShot),
}

impl Shooter {
    /// The unit or construction that released it, if one did.
    pub(in crate::fight) const fn actor(&self) -> Option<FightActorRef> {
        match self {
            Self::Actor(owner) => Some(*owner),
            Self::Missile(_) => None,
        }
    }
}

impl Projectile {
    /// What a recording names as its target: none for one released at no
    /// target.
    pub(in crate::fight) fn target_ref(&self) -> Option<ObjectRef> {
        (!self.targetless).then(|| ObjectRef::new(self.target_kind, self.target))
    }

    pub(in crate::fight) fn object_ref(&self) -> ObjectRef {
        ObjectRef::new(ObjectKind::Projectile, self.id)
    }

    pub(in crate::fight) fn snapshot(&self) -> ProjectileState {
        ProjectileState {
            projectile_id: self.id,
            team_id: self.team,
            owner: self.shooter.actor().map(FightActorRef::object_ref),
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
            spawn_containing_shields: self
                .spawn_shields
                .iter()
                .map(|&id| ObjectRef::new(ObjectKind::Shield, id))
                .collect(),
        }
    }
}

/// How far a projectile travels in one update.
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
        // Update active projectiles in reverse registration order while
        // preserving forward registration order for subsequent ticks.
        for mut projectile in std::mem::take(&mut self.projectiles).into_iter().rev() {
            // Climbing projectiles ascend vertically until reaching climb height
            // before tracking targets or registering with interceptors.
            if let Some(height_q32) = projectile.climb_to_q32 {
                let dy_q32 = height_q32.saturating_sub(projectile.y_q32);
                let distance_q32 = native_q32_magnitude_3d(0, dy_q32, 0);
                let move_q32 = projectile_step_q32(&projectile);
                if distance_q32 > 0 {
                    let reciprocal = q32_div(Q32_ONE, distance_q32);
                    let climbed = q32_mul(q32_mul(dy_q32, reciprocal), move_q32);
                    projectile.y_q32 = projectile.y_q32.saturating_add(climbed);
                    if climbed != 0 {
                        projectile.move_direction = (0, climbed, 0);
                    }
                }
                projectile.y = q32_to_space_rounded(projectile.y_q32);
                if projectile.y_q32 >= height_q32 {
                    projectile.climb_to_q32 = None;
                }
                // Climbing projectiles do not enter interceptor tracking yet.
                retained.push(projectile);
                continue;
            }
            // Refresh target-locking flag each tick so mid-flight tech changes take effect.
            if let Some(owner) = projectile.shooter.actor() {
                let source = self
                    .skill_attacker(self.skill_at_slot(owner, usize::from(projectile.skill_slot)))
                    .ok_or_else(|| Error::new("projectile data source is absent"))?;
                projectile.lock_target = !projectile.targetless && source.lock_target;
            }
            // Lock-tracking projectiles update their cached impact coordinates while the target lives.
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
                self.leave_interceptors(&projectile);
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
                self.leave_interceptors(&projectile);
                // Check enemy shield interception on arrival even without moving
                // this tick (e.g., a shield arriving over the impact point).
                let last_position = (projectile.x_q32, projectile.y_q32, projectile.z_q32);
                self.absorb_on_arrival(&mut projectile, distance_q32);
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
                // Record last non-zero displacement for shield-entry backtracing.
                let moved = (
                    projectile.x_q32.wrapping_sub(last_x_q32),
                    projectile.y_q32.wrapping_sub(last_y_q32),
                    projectile.z_q32.wrapping_sub(last_z_q32),
                );
                if moved != (0, 0, 0) {
                    projectile.move_direction = moved;
                }
                projectile.x = q32_to_space_rounded(projectile.x_q32);
                projectile.y = q32_to_space_rounded(projectile.y_q32);
                projectile.z = q32_to_space_rounded(projectile.z_q32);
                // Intercept against the first enemy shield entered since launch.
                if let Some(shield) = self.absorbing_shield(&projectile) {
                    let (x_q32, y_q32, z_q32) = self.shield_entry_point(
                        shield,
                        (projectile.x_q32, projectile.y_q32, projectile.z_q32),
                        (last_x_q32, last_y_q32, last_z_q32),
                    );
                    projectile.x_q32 = x_q32;
                    projectile.y_q32 = y_q32;
                    projectile.z_q32 = z_q32;
                    projectile.x = q32_to_space_rounded(x_q32);
                    projectile.y = q32_to_space_rounded(y_q32);
                    projectile.z = q32_to_space_rounded(z_q32);
                    projectile.absorbed_by = Some(shield);
                    self.leave_interceptors(&projectile);
                    self.impact(&projectile, events)?;
                    self.projectile_hit_building(
                        &mut projectile,
                        (last_x_q32, last_y_q32, last_z_q32),
                    )?;
                    continue;
                }
                // Update interceptor tracking at the projectile's new position.
                self.track_interceptors(&mut projectile);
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

    /// Checks shield absorption on projectile arrival for projectiles that will
    /// still resolve damage (live valid target, or non-simulated splash).
    fn absorb_on_arrival(&self, projectile: &mut Projectile, distance_q32: i64) {
        let target = match projectile.target_kind {
            ObjectKind::Building => FightActorRef::Building(projectile.target),
            _ => FightActorRef::Unit(projectile.target),
        };
        if !self
            .fight_actor(target)
            .is_some_and(|view| view.alive && view.visibility != Visibility::Hide)
        {
            let (splash_radius, simulated) = match &projectile.shooter {
                Shooter::Actor(owner) => self
                    .skill_attacker(self.skill_at_slot(*owner, usize::from(projectile.skill_slot)))
                    .map_or((0, false), |attacker| {
                        (
                            attacker.splash_radius,
                            matches!(
                                attacker.attack.path,
                                crate::rules::AttackPath::Projectile {
                                    simulated_motion: true,
                                    ..
                                }
                            ),
                        )
                    }),
                Shooter::Missile(shot) => (shot.splash_radius, false),
            };
            if splash_radius <= 0 || simulated {
                return;
            }
        }
        let Some(shield) = self.absorbing_shield(projectile) else {
            return;
        };
        let inside = (projectile.x_q32, projectile.y_q32, projectile.z_q32);
        let outside = self.arrival_outside_point(projectile, distance_q32);
        let (x_q32, y_q32, z_q32) = self.shield_entry_point(shield, inside, outside);
        projectile.x_q32 = x_q32;
        projectile.y_q32 = y_q32;
        projectile.z_q32 = z_q32;
        projectile.x = q32_to_space_rounded(x_q32);
        projectile.y = q32_to_space_rounded(y_q32);
        projectile.z = q32_to_space_rounded(z_q32);
        projectile.absorbed_by = Some(shield);
    }

    /// Backtracks one step along `move_direction` to find the exterior point
    /// for shield-surface intersection on an unmoved arrival tick.
    fn arrival_outside_point(&self, projectile: &Projectile, distance_q32: i64) -> (i64, i64, i64) {
        let (x, y, z) = (projectile.x_q32, projectile.y_q32, projectile.z_q32);
        if projectile.move_direction == (0, 0, 0) {
            return match projectile.shooter {
                Shooter::Actor(owner) => self
                    .fight_actor(owner)
                    .map_or((x, y, z), |view| (view.x_q32, y, view.z_q32)),
                Shooter::Missile(_) => (x, y, z),
            };
        }
        let step_q32 = projectile_step_q32(projectile);
        let step_q32 = if distance_q32 == 0 {
            step_q32
        } else {
            step_q32.min(distance_q32)
        };
        let (dx, dy, dz) = projectile.move_direction;
        let back = super::shield::scale(super::shield::normalized((-dx, -dy, -dz)), step_q32);
        (
            x.saturating_add(back.0),
            y.saturating_add(back.1),
            z.saturating_add(back.2),
        )
    }

    /// Checks 3D edge-to-edge reach from the projectile's owner (using its last
    /// position even if dead) for target-locking projectiles.
    fn within_owner_reach(&self, projectile: &Projectile) -> bool {
        let (Shooter::Actor(owner), move_range_q32, true) = (
            &projectile.shooter,
            projectile.move_range_q32,
            projectile.lock_target,
        ) else {
            return true;
        };
        let Some(view) = self.fight_actor(*owner) else {
            return true;
        };
        let owner_height = match owner {
            FightActorRef::Unit(id) => unit_height(self.actors[id].domain),
            FightActorRef::Building(_) => 0,
        };
        // Reach uses the target's current domain height even after death,
        // while the cached destination stops updating once the target dies.
        let target_height = match projectile.target_kind {
            ObjectKind::Unit => unit_height(self.actors[&projectile.target].domain),
            _ => 0,
        };
        let radius_q32 = space_to_q32(view.radius);
        let reach_q32 = radius_q32.saturating_add(move_range_q32);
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

    #[allow(clippy::too_many_lines)]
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
        let reach = projectile.target_reach;
        let (struck, source) = match &projectile.shooter {
            Shooter::Actor(owner) => (
                self.actor_hit(
                    projectile,
                    self.skill_at_slot(*owner, usize::from(projectile.skill_slot)),
                    aimed,
                    reach,
                    events,
                )?,
                // The recording boundary resolves this provisional source
                // side from the owner's most recent live snapshot.
                Some((
                    owner.object_ref(),
                    self.fight_actor(*owner)
                        .filter(|owner| owner.alive)
                        .map_or(projectile.team, |owner| owner.team),
                )),
            ),
            Shooter::Missile(shot) => (
                self.missile_hit(projectile, shot, aimed, reach, events)?,
                None,
            ),
        };
        events.push(event(
            Some(projectile.object_ref()),
            source.map(|(source, _)| source),
            source.map(|(_, team)| team),
            Some(aimed.object_ref()),
            EventPayload::ProjectileRemoved {
                position: QVec3 {
                    x: projectile.x_q32,
                    y: projectile.y_q32,
                    z: projectile.z_q32,
                },
                intercepted: false,
                absorbed_by: struck
                    .shield
                    .map(|shield| ObjectRef::new(ObjectKind::Shield, shield)),
            },
        ));
        // Deaths and building falls wait for every shot the tick resolves and
        // emit in the order shots struck them: a splash killing units and a
        // wall block interleaves them in hit order, and multiple shots hitting
        // a wall emit both removals before the block falls.
        let mut ends = Vec::new();
        self.record_ends(struck.ends, &mut ends);
        self.fallen_buildings.extend(ends);
        Ok(())
    }

    /// A unit's or a construction's projectile landing.
    fn actor_hit(
        &mut self,
        projectile: &Projectile,
        skill_ref: SkillRef,
        aimed: FightActorRef,
        reach: Reach,
        events: &mut Vec<Event>,
    ) -> Result<super::damage::Struck> {
        let splash_radius = self
            .skill_attacker(skill_ref)
            .map(|attacker| attacker.splash_radius)
            .ok_or_else(|| Error::new("projectile owner is absent"))?;
        // Evaluate damage dynamically at impact time against each struck actor
        // (or against `aimed` when hitting a shield).
        let amount = self.skill_damage_against(skill_ref, self.domain_of(aimed))?;
        let crosses_shields = self
            .skill_attacker(skill_ref)
            .is_some_and(|attacker| attacker.attack.crosses_shields);
        let fire = self
            .skill_attacker(skill_ref)
            .is_some_and(|attacker| attacker.attack.fire_damage);
        // Non-splash projectiles not already absorbed are still caught by a
        // shield covering the target unless the shooter stands inside it.
        let mut shield = projectile.absorbed_by;
        if shield.is_none() && splash_radius == 0 && !crosses_shields {
            shield = self.shield_around(aimed);
        }
        if splash_radius == 0
            && let Some(covering) = shield
            && self.shield_holds(covering, skill_ref.owner)
        {
            shield = None;
        }
        // Projectiles keep their launch-time team even if the owner changes
        // teams mid-flight.
        let hit = DamageHit {
            source: Some(skill_ref.owner.object_ref()),
            skill_slot: Some(projectile.skill_slot),
            shield,
            crosses_shields,
            splash_radius,
            fire,
            shield_damage: self.skill_shield_damage(skill_ref),
            skill_damage: Some(super::damage::SkillDamage::Skill { skill_ref }),
            ..DamageHit::of_projectile(projectile, aimed, amount, reach)
        };
        // Simulated-motion projectiles resolve nothing (including splash) if
        // their target died in flight.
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
        // Non-splash projectiles with an invalid target also fizzle unless
        // already absorbed by a shield in flight.
        let lands_on_nothing = (simulated || splash_radius == 0)
            && projectile.absorbed_by.is_none()
            && !self
                .fight_actor(target)
                .is_some_and(|view| view.alive && view.visibility != Visibility::Hide);
        let center = (hit.center_q32.0, hit.center_y_q32, hit.center_q32.1);
        // Reject non-splash arrivals whose target now belongs to the
        // projectile's team.
        let lands_on_friendly = splash_radius == 0
            && self
                .fight_actor(target)
                .is_some_and(|view| view.team == projectile.team);
        let struck = if lands_on_nothing || lands_on_friendly {
            super::damage::Struck::default()
        } else {
            let struck = self.perform_damage(hit, events)?;
            self.extra_hit_effect(skill_ref, &struck.targets, center, events)?;
            struck
        };
        Ok(struck)
    }

    /// Applies a skill's on-hit direct buff and/or ground terrain at impact.
    pub(in crate::fight) fn extra_hit_effect(
        &mut self,
        skill_ref: SkillRef,
        struck: &[FightActorRef],
        center: (i64, i64, i64),
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let FightActorRef::Unit(id) = skill_ref.owner else {
            return Ok(());
        };
        let Some(actor) = self.actors.get(&id) else {
            return Ok(());
        };
        let team = actor.placement.team;
        let (buff, terrain) = match skill_ref.slot {
            SkillSlot::Main => (
                actor.placement.effects.main_skill_buff,
                actor.placement.effects.main_skill_terrain,
            ),
            SkillSlot::Extra(index) => {
                let extra = &actor.skills.extras[index];
                (extra.buff, extra.terrain)
            }
        };
        if buff.is_none() && terrain.is_none() {
            return Ok(());
        }
        let name = format!("unit {id}");
        if let Some(buff) = buff {
            let units = struck
                .iter()
                .filter_map(|target| target.unit_id())
                .collect::<Vec<_>>();
            self.write_skill_buff(
                team,
                Some(ObjectRef::new(ObjectKind::Unit, id)),
                &buff,
                &units,
                events,
            )?;
        }
        if let Some(terrain) = terrain {
            let terrain = if terrain.kind == crate::layout::TerrainKind::Fire {
                self.unit_fire(id, terrain)?
            } else {
                terrain
            };
            self.add_terrain(
                (team, &name),
                team,
                terrain,
                center,
                mechcore_mcfr::TerrainOrigin::Unit {
                    owner: ObjectRef::new(ObjectKind::Unit, id),
                },
            )?;
        }
        Ok(())
    }
}

/// Emits a projectile removal event when a projectile expires without impact.
fn spent_on_nothing(projectile: &Projectile) -> Event {
    let source = projectile.shooter.actor().map(FightActorRef::object_ref);
    event(
        Some(projectile.object_ref()),
        source,
        source.map(|_| projectile.team),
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
