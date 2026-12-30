//! Per-unit runtime actor construction, transform/rotation helpers, and MCFR
//! state projection.

use super::*;

impl Actor {
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(in crate::fight) fn new(placement: Placement, rules: UnitConfig, seed: i32) -> Self {
        let (x_q32, z_q32) = generate_formation_positions(&placement, &rules, seed)
            .expect("embedded test config has a valid formation definition")[0];
        Self::at_generated_position(placement, rules, x_q32, z_q32)
    }

    /// Replaces the unit's configuration in tests and recomputes derived stats
    /// and skill performer state.
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(in crate::fight) fn describe(&mut self, rules: UnitConfig) {
        self.stats = crate::data::Stats::of(&rules).expect("an uncorrected description resolves");
        self.skills.main.kind = SkillKind::of(&rules.attack.path);
        self.skills.main.performer = Performer::of(self.skills.main.kind);
        self.rules = rules;
    }

    pub(in crate::fight) fn at_generated_position(
        placement: Placement,
        rules: UnitConfig,
        x_q32: i64,
        z_q32: i64,
    ) -> Self {
        let main_order = rules.main_order;
        let main_skill = main_skill(&rules, &placement);
        let stats = crate::data::Stats::corrected(&rules, placement.level, &placement.corrections)
            .expect("the layout verified this loadout resolves");
        let max_life = stats.max_life();
        let x = q32_to_space_rounded(x_q32);
        let z = q32_to_space_rounded(z_q32);
        let max_speed_q32 = stats.move_speed_q32();
        let movement_ability = movement_ability::MovementAbilityState::of_unit(&rules);
        let original_team = placement.team;
        let original_formation = placement.formation_id;
        let path_finding = path_finding::PathFinding::of(&rules);
        let mut actor = Self {
            preparation_order: 0,
            x,
            z,
            x_q32,
            z_q32,
            target_query_x_q32: x_q32,
            target_query_z_q32: z_q32,
            target_query_source_rotation_q32: mdeg_to_degrees_q32(placement.rotation),
            target_query_alive: true,
            target_query_visibility: Visibility::Normal,
            target_query_domain: rules.domain,
            target_query_ranges: (0, 0),
            target_query_targets: rules.attack.targets,
            target_query_score_offsets: [0; 2],
            body_rotation: placement.rotation,
            body_rotation_q32: mdeg_to_degrees_q32(placement.rotation),
            aim_rotation: placement.rotation,
            turret_q32: rules
                .attack
                .weapons
                .arcs
                .is_some()
                .then(|| mdeg_to_degrees_q32(placement.rotation)),
            turret_aim_q32: None,
            domain: rules.domain,
            placed_domain: rules.domain,
            placement,
            rules,
            stats,
            life: max_life,
            last_damage_source: None,
            searched_attack: false,
            buffs: Vec::new(),
            rvo_max_speed_q32: max_speed_q32,
            visibility: Visibility::Normal,
            skills_active: true,
            movement_ability,
            original_team,
            last_snapshot_team: original_team,
            original_formation,
            motion: Motion {
                rvo_tree_x_q32: x_q32,
                rvo_tree_z_q32: z_q32,
                current_velocity_x_q32: 0,
                current_velocity_z_q32: 0,
                next_target_x_q32: x_q32,
                next_target_z_q32: z_q32,
                next_speed_q32: 0,
                next_max_speed_q32: max_speed_q32,
                solver_target_x_q32: x_q32,
                solver_target_z_q32: z_q32,
                solver_speed_q32: 0,
                published_target_x_q32: x_q32,
                published_target_z_q32: z_q32,
                published_speed_q32: 0,
                rvo_stopped_snap_since_boundary: false,
                state: MotionState::Idle,
                transition_to: None,
                attack_hold_fire: false,
                body_disabled: false,
                moved_mark_set: false,
                behavior_motion_override: false,
                path_finding,
            },
            skills: SkillManager::with_main_order(main_skill, main_order),
        };
        if actor.rules.mech_search
            && let Some(group) = &mut actor.skills.main.group
        {
            group.mech_search_time = Some(0);
        }
        actor
    }

    /// Rotates a bodied unit's shared turret toward `aimed` (or current
    /// movement velocity when `aimed` is `None`) during movement under an
    /// extra skill.
    pub(in crate::fight) fn turn_extra_weapons_to(&mut self, aimed: Option<(i64, i64)>) {
        if !self.has_body() {
            return;
        }
        let bearing_q32 = aimed.map_or_else(
            || {
                let (vx, vz) = (
                    self.motion.current_velocity_x_q32,
                    self.motion.current_velocity_z_q32,
                );
                (vx != 0 || vz != 0).then(|| direction_degrees_q32_raw(vx, vz))
            },
            |(x_q32, z_q32)| {
                Some(direction_degrees_q32_raw(
                    x_q32.saturating_sub(self.x_q32),
                    z_q32.saturating_sub(self.z_q32),
                ))
            },
        );
        if let Some(bearing_q32) = bearing_q32 {
            self.rotate_weapons_towards(bearing_q32);
        }
    }

    /// Rotates the unit body toward its current velocity vector before
    /// turn-limited movement speed is computed.
    pub(in crate::fight) fn turn_to_move_direction(&mut self) {
        if self.motion.current_velocity_x_q32 != 0 || self.motion.current_velocity_z_q32 != 0 {
            self.rotate_body_towards(direction_degrees_q32_raw(
                self.motion.current_velocity_x_q32,
                self.motion.current_velocity_z_q32,
            ));
        }
    }

    /// Rotates a unit while attacking under an extra skill: bodied units turn
    /// their turret toward `direction` and their body toward velocity;
    /// non-bodied units turn their root toward velocity on free-fire commands
    /// or toward `direction` otherwise.
    pub(in crate::fight) fn extra_attack_rotate(
        &mut self,
        direction: (i64, i64),
        has_command: bool,
    ) {
        let bearing = (!fpoint_equal(direction.0, 0) || !fpoint_equal(direction.1, 0))
            .then(|| direction_degrees_q32_raw(direction.0, direction.1));
        if self.has_body() {
            if let Some(bearing) = bearing {
                self.rotate_weapons_towards(bearing);
            }
            self.turn_to_move_direction();
        } else {
            // Free-fire command movement checks the unit's main-skill 360-degree
            // firing arc regardless of which skill currently drives motion.
            if has_command && self.rules.attack.attack_half_angle_mdeg() >= 360_000 {
                self.turn_to_move_direction();
            } else if let Some(bearing) = bearing {
                self.rotate_body_towards(bearing);
            }
            self.aim_rotation = self.body_rotation;
        }
    }

    /// Publishes a movement target point and turn-limited speed to the RVO
    /// agent on ticks where an RVO solve is due (`solve_due`); otherwise keeps
    /// the previously published target and speed.
    pub(in crate::fight) fn move_to(
        &mut self,
        target_x_q32: i64,
        target_z_q32: i64,
        solve_due: bool,
    ) {
        if !self.has_body() {
            self.aim_rotation = self.body_rotation;
        }
        if !solve_due {
            return;
        }
        self.motion.next_target_x_q32 = target_x_q32;
        self.motion.next_target_z_q32 = target_z_q32;
        self.motion.next_speed_q32 = turn_limited_move_speed_q32(
            self.stats.move_speed_q32(),
            self.rules.free_move,
            self.rules.rotate_speed_mdeg_per_second(),
            self.body_rotation_q32,
            self.motion.current_velocity_x_q32,
            self.motion.current_velocity_z_q32,
        );
        self.motion.next_max_speed_q32 = self.motion.next_speed_q32;
    }

    /// Returns the unit-level lock target supplied by its active main searcher:
    /// an active permanent preemptive skill's lock if active, otherwise the
    /// main skill's unit lock.
    pub(in crate::fight) fn mech_lock(&self) -> Option<FightActorRef> {
        if let Some(index) = self.skills.permanent_preemptive_extra() {
            return self.skills.extras[index].lock_target;
        }
        self.skills.main.unit_lock()
    }

    /// Returns whether this unit currently has an independent turret/body.
    pub(in crate::fight) const fn has_body(&self) -> bool {
        self.rules.has_body && !self.motion.body_disabled
    }

    pub(in crate::fight) fn alive(&self) -> bool {
        self.life > 0
    }

    pub(in crate::fight) fn exit_fight_on_death(&mut self) {
        self.motion.state = MotionState::Idle;
        self.reset_movement_ability_on_death();
        let skill = &mut self.skills.main;
        skill.set_pending(None);
        skill.lock_target = None;
        skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
        skill.set_phase(FightSkillPhase::Idle);
        skill.clear_slots();
        skill.performer.stop();
        for extra in &mut self.skills.extras {
            extra.set_pending(None);
            extra.lock_target = None;
            extra.search_target_time = SEARCH_TARGET_RESET_TICKS;
            extra.set_phase(FightSkillPhase::Idle);
            extra.clear_slots();
            extra.performer.stop();
        }
        self.skills.motion_attacker = SkillSlot::Main;
        self.skills.reset_alternating_motion_slot();
        self.skills.main_cooled_motion = false;
        self.motion.attack_hold_fire = false;
        self.motion.current_velocity_x_q32 = 0;
        self.motion.current_velocity_z_q32 = 0;
        self.motion.next_target_x_q32 = self.x_q32;
        self.motion.next_target_z_q32 = self.z_q32;
        self.motion.next_speed_q32 = 0;
        self.motion.solver_target_x_q32 = self.x_q32;
        self.motion.solver_target_z_q32 = self.z_q32;
        self.motion.solver_speed_q32 = 0;
        self.motion.published_target_x_q32 = self.x_q32;
        self.motion.published_target_z_q32 = self.z_q32;
        self.motion.published_speed_q32 = 0;
    }

    /// Exits combat state after the tick's motion update (used on combat end):
    /// deactivates velocity, transitions motion to `Idle` without publishing a
    /// new stop point, clears any movement ability state (even if drain already
    /// entered `Idle`), and restores normal visibility.
    /// Returns `true` if an active timed movement transition was interrupted.
    pub(in crate::fight) fn exit_fight(&mut self) -> bool {
        let was_timed = self.has_active_timed_movement_transition();
        self.motion.current_velocity_x_q32 = 0;
        self.motion.current_velocity_z_q32 = 0;
        if self.motion.state != MotionState::Idle {
            if self.motion.state == MotionState::Transitioning {
                let _ = self.finish_movement_transition_state();
            }
            self.motion.state = MotionState::Idle;
            self.motion.transition_to = None;
            self.motion.attack_hold_fire = false;
        }
        let cleared_timed = self.clear_movement_ability_on_fight_exit();
        self.visibility = Visibility::Normal;
        was_timed || cleared_timed
    }

    /// Updates motion when a skill loses its target: stops in place under
    /// automatic movement, or switches `Attacking` -> `Moving` under an active
    /// waypoint command. Self-searching units, `Stopped` units, and active
    /// timed movement transitions ignore skill target loss.
    pub(in crate::fight) fn lose_target_motion(&mut self, publish_point: bool, has_command: bool) {
        if self.skills.main.mech_searches()
            || self.motion.state == MotionState::Stopped
            || self.has_active_timed_movement_transition()
        {
            return;
        }
        if has_command {
            if self.motion.state == MotionState::Attacking && self.rules.movement_ability.is_none()
            {
                self.motion.state = MotionState::Moving;
            }
            return;
        }
        self.stop_in_place(publish_point);
    }

    /// Transitions motion to `Idle` and publishes zero speed (optionally
    /// updating the target point to the unit's current position).
    pub(in crate::fight) fn stop_in_place(&mut self, publish_point: bool) {
        self.motion.state = MotionState::Idle;
        if publish_point {
            self.motion.next_target_x_q32 = self.x_q32;
            self.motion.next_target_z_q32 = self.z_q32;
        }
        self.motion.next_speed_q32 = 0;
        self.motion.next_max_speed_q32 = self.rvo_max_speed_q32;
    }

    pub(in crate::fight) fn object_ref(&self) -> ObjectRef {
        ObjectRef::new(ObjectKind::Unit, self.placement.unit_id)
    }

    pub(in crate::fight) fn set_weapon_rotation(&mut self, rotation_q32: i64) {
        self.skills.main.weapon_rotations_q32.fill(rotation_q32);
        if let Some(turret) = &mut self.turret_q32 {
            *turret = rotation_q32;
        }
    }

    pub(in crate::fight) fn face(&mut self, rotation_q32: i64) {
        self.set_body_rotation(rotation_q32);
        self.aim_rotation = self.body_rotation;
        self.set_weapon_rotation(rotation_q32);
        self.target_query_source_rotation_q32 = self.body_rotation_q32;
    }

    /// Moves the unit directly to `(x_q32, z_q32)`, resetting query and RVO
    /// position buffers (used for delayed `coming_out` spawns and pilot rebirth).
    pub(in crate::fight) fn set_position(&mut self, x_q32: i64, z_q32: i64) {
        self.x_q32 = x_q32;
        self.placed_domain = self.domain;
        self.z_q32 = z_q32;
        self.x = q32_to_space_rounded(x_q32);
        self.z = q32_to_space_rounded(z_q32);
        self.target_query_x_q32 = x_q32;
        self.target_query_z_q32 = z_q32;
        let motion = &mut self.motion;
        motion.rvo_tree_x_q32 = x_q32;
        motion.rvo_tree_z_q32 = z_q32;
        motion.next_target_x_q32 = x_q32;
        motion.next_target_z_q32 = z_q32;
        motion.solver_target_x_q32 = x_q32;
        motion.solver_target_z_q32 = z_q32;
        motion.published_target_x_q32 = x_q32;
        motion.published_target_z_q32 = z_q32;
    }

    pub(in crate::fight) fn set_body_rotation(&mut self, rotation_q32: i64) {
        self.body_rotation_q32 = rotation_q32.rem_euclid(360_i64 << 32);
        self.body_rotation = degrees_q32_to_mdeg(self.body_rotation_q32);
    }

    pub(in crate::fight) fn rotate_body_towards(&mut self, target_q32: i64) {
        let maximum = q32_mul(
            mdeg_to_degrees_q32(self.rules.rotate_speed_mdeg_per_second()),
            NATIVE_LOGIC_DELTA_Q32,
        );
        let rate_limited = rotation_distance_q32(self.body_rotation_q32, target_q32) > maximum;
        let unwrapped = rotate_towards_q32_unwrapped(self.body_rotation_q32, target_q32, maximum);
        self.set_body_rotation(unwrapped);
        if rate_limited
            && unwrapped < 360_i64 << 32
            && degrees_q32_to_unwrapped_mdeg(unwrapped) == 360_000
        {
            self.body_rotation = 360_000;
        }
    }

    /// Per-tick rotation increment in Q32.32 degrees from the unit's rotate speed.
    pub(in crate::fight) fn turn_q32(&self) -> i64 {
        q32_mul(
            mdeg_to_degrees_q32(self.rules.rotate_speed_mdeg_per_second()),
            NATIVE_LOGIC_DELTA_Q32,
        )
    }

    /// Per-tick rotation increment in Q32.32 degrees for an arc-limited weapon,
    /// using the weapon's own rotate speed when configured or the unit's otherwise.
    pub(in crate::fight) fn arc_weapon_turn_q32(&self) -> i64 {
        self.rules
            .attack
            .weapons
            .rotation_speed_mdeg_per_second()
            .map_or_else(
                || self.turn_q32(),
                |speed| q32_mul(mdeg_to_degrees_q32(speed), NATIVE_LOGIC_DELTA_Q32),
            )
    }

    pub(in crate::fight) fn rotate_weapons_towards(&mut self, target_q32: i64) {
        let turn_q32 = self.turn_q32();
        // Motion rotates the turret/body; arc-limited weapons turn during
        // their own skill updates (`Simulation::turn_arc_weapons`). For a
        // standalone weapon batch, the turret aims at `turret_aim_q32`.
        if let Some(turret) = &mut self.turret_q32 {
            let aim = if self.skills.main.standalone()
                && self.skills.motion_attacker == SkillSlot::Main
            {
                let Some(aim) = self.turret_aim_q32 else {
                    return;
                };
                aim
            } else {
                target_q32
            };
            *turret = rotate_towards_q32(*turret, aim, turn_q32);
            return;
        }
        let per_skill = self.rules.attack.weapons.weapons_per_member();
        let main = &mut self.skills.main;
        for (weapon_idx, rotation) in main.weapon_rotations_q32.iter_mut().enumerate() {
            let member = weapon_idx / per_skill;
            let own_transform = main
                .group
                .as_ref()
                .and_then(|group| member.checked_sub(1).and_then(|idx| group.joined.get(idx)))
                .and_then(Option::as_ref)
                .is_some_and(|joined| joined.own_transform);
            if !own_transform {
                *rotation = rotate_towards_q32(*rotation, target_q32, turn_q32);
            }
        }
    }

    /// Returns the unit's turret rotation when it has an independent body.
    pub(in crate::fight) fn turret_rotation(&self) -> Option<i64> {
        if self.turret_q32.is_some() {
            return self.turret_q32;
        }
        self.rules
            .has_body
            .then(|| self.skills.main.weapon_rotations_q32.first().copied())
            .flatten()
    }

    /// Returns the reference rotation for target search on grouped skill `slot`:
    /// body-fixed sibling weapons use their own sibling rotation; all others
    /// use their mount rotation.
    pub(in crate::fight) fn slot_main_rotation_q32(
        &self,
        attack: &AttackConfig,
        skill: &Skill,
        slot: usize,
    ) -> i64 {
        if attack.weapons.fixed_to_body && slot > 0 {
            skill.sibling_weapon_rotation_q32(slot)
        } else {
            self.mount_rotation_q32(attack.weapons.mount)
        }
    }

    /// Returns the rotation of the mount point (`turret_rotation` when mounted
    /// on an active body, otherwise `body_rotation_q32`).
    pub(in crate::fight) fn mount_rotation_q32(&self, mount: WeaponMount) -> i64 {
        match (mount, self.turret_rotation()) {
            (WeaponMount::MechBody | WeaponMount::Default, Some(turret)) if self.has_body() => {
                turret
            }
            _ => self.body_rotation_q32,
        }
    }

    /// Returns the rest-angle reference rotation and optional asymmetric
    /// `(left, right)` angular search window for a weapon using default-rotation
    /// target search (arc limits widened on each side by the attack half-angle).
    pub(in crate::fight) fn default_search_frame(
        &self,
        attack: &AttackConfig,
        slot: usize,
    ) -> Option<(i64, Option<(i64, i64)>)> {
        if !attack.default_rotation_search {
            return None;
        }
        let arc = attack.weapons.arcs.as_ref()?.get(slot)?;
        let rest = self
            .arc_parent_q32()?
            .saturating_add(i64::from(arc.default) << 32)
            .rem_euclid(360_i64 << 32);
        let window = arc.left.zip(arc.right).and_then(|(left, right)| {
            let angle = mdeg_to_degrees_q32(attack.attack_half_angle_mdeg());
            search_rotation_window(rest, rest, left, right, angle)
        });
        Some((rest, window))
    }

    /// Returns the parent rotation about which arc-limited weapons pivot
    /// (turret rotation when mounted on `MechBody`, body rotation otherwise,
    /// or `None` if the unit has no arc-limited weapons).
    pub(in crate::fight) fn arc_parent_q32(&self) -> Option<i64> {
        let turret = self.turret_q32?;
        Some(
            if self.rules.attack.weapons.mount == WeaponMount::MechBody {
                turret
            } else {
                self.body_rotation_q32
            },
        )
    }

    /// Returns an independent weapon pose for arc-limited or body-fixed weapons.
    fn fixed_weapon_pose(&self, weapon_index: usize, position: QVec3) -> Option<QPose> {
        if self.rules.attack.weapons.arcs.is_some() {
            return Some(QPose {
                position,
                rotation: self.skills.main.weapon_rotations_q32[weapon_index],
            });
        }
        self.rules.attack.weapons.fixed_to_body.then(|| QPose {
            position,
            rotation: match weapon_index {
                0 => self.body_rotation_q32,
                slot => self.skills.main.sibling_weapon_rotation_q32(slot),
            },
        })
    }

    /// Recorded 3D position of the unit for MCFR snapshots and events.
    pub(in crate::fight) fn recorded_position(&self) -> QVec3 {
        QVec3 {
            x: self.x_q32,
            y: space_to_q32(unit_height(self.placed_domain)),
            z: self.z_q32,
        }
    }

    /// Builds the MCFR snapshot for this unit given its serialized skill states.
    pub(in crate::fight) fn snapshot(&self, skills: Vec<SkillState>) -> LiveUnitState {
        let position = self.recorded_position();
        LiveUnitState {
            production_lines: Vec::new(),
            unit_id: self.placement.unit_id,
            team_id: self.placement.team,
            original_team_id: self.original_team,
            formation_id: (self.placement.formation_id != 0).then_some(self.placement.formation_id),
            unit_type_id: self.rules.unit_type_id,
            domain: match self.domain {
                UnitDomain::Ground => Domain::Ground,
                UnitDomain::Air => Domain::Air,
            },
            position,
            body_rotation: self.body_rotation_q32,
            turret_rotation: self.turret_rotation(),
            velocity: QPlanar {
                x: self.motion.current_velocity_x_q32,
                z: self.motion.current_velocity_z_q32,
            },
            motion_state: self.motion.state,
            mech_lock_target: self.mech_lock().map(FightActorRef::object_ref),
            collision_radius: space_to_q32(self.rules.collision_radius()),
            life: GaugeI32 {
                current: i32::try_from(self.life).expect("unit life fits i32"),
                maximum: i32::try_from(self.stats.max_life()).expect("unit max life fits i32"),
            },
            active: true,
            rebirth_count: 0,
            siege_elapsed: None,
            targetable: self.visibility == Visibility::Normal,
            visibility: self.visibility,
            buffs: self.buffs.iter().map(RunningBuff::state).collect(),
            personal_shield: PersonalShieldState {
                active: false,
                enabled: true,
                energy: GaugeI32 {
                    current: 0,
                    maximum: 0,
                },
            },
            move_speed: self.stats.move_speed_q32(),
            skills,
            control: None,
        }
    }

    /// Collects recorded weapon states paired with their owning skill slot index.
    pub(in crate::fight) fn slot_weapons(
        &self,
        extra_skills: Option<&[skill::ExtraSkillRuntime]>,
    ) -> Vec<(usize, WeaponState)> {
        let position = self.recorded_position();
        let group_mode = self.rules.attack.weapons.layout != WeaponLayout::Single;
        let mut weapons: Vec<(usize, WeaponState)> =
            (0..self.skills.main.weapon_rotations_q32.len())
                .map(|weapon_index| {
                    let member = if group_mode {
                        self.rules.attack.weapons.member_for_weapon(weapon_index)
                    } else {
                        0
                    };
                    let own_transform = self
                        .skills
                        .main
                        .joined(member)
                        .is_some_and(|j| j.own_transform);
                    let pose = if own_transform {
                        Some(QPose {
                            position,
                            rotation: self.skills.main.weapon_rotations_q32[weapon_index],
                        })
                    } else {
                        self.fixed_weapon_pose(weapon_index, position)
                    };
                    (
                        self.skills.flat_slot_of(SkillSlot::Main, member),
                        WeaponState {
                            weapon_index: self.rules.attack.weapons.index(weapon_index),
                            pose,
                        },
                    )
                })
                .collect();
        if let Some(extras) = extra_skills {
            for (extra_idx, extra_cfg) in extras.iter().enumerate() {
                let extra_skill = &self.skills.extras[extra_idx];
                let grouped = extra_skill.is_grouped();
                let own_transform = extra_cfg.own_transform();
                for (offset, &rotation) in extra_skill.weapon_rotations_q32.iter().enumerate() {
                    let member = if grouped {
                        extra_cfg.attack.weapons.member_for_weapon(offset)
                    } else {
                        0
                    };
                    weapons.push((
                        self.skills
                            .flat_slot_of(SkillSlot::Extra(extra_idx), member),
                        WeaponState {
                            weapon_index: extra_cfg.attack.weapons.index(extra_cfg.weapon + offset),
                            pose: own_transform.then_some(QPose { position, rotation }),
                        },
                    ));
                }
            }
        }
        weapons
    }

    /// Returns the named attack target of the skill at `slot` (hiding targets
    /// before a unit's first active attack search or while targeting a shield).
    pub(in crate::fight) fn slot_attack_target(&self, slot: usize) -> Option<FightActorRef> {
        let (held_by, offset) = self.skills.at_slot(slot);
        let holder = self.skills.get(held_by);
        if holder.group_skill(offset).active_shield_target().is_some() {
            return None;
        }
        let target = match held_by {
            SkillSlot::Main => {
                if self.rules.attack.weapons.layout == WeaponLayout::Single {
                    self.skills.main.named_attack_target()
                } else {
                    self.skills.main.group_attack_target(offset)
                }
            }
            SkillSlot::Extra(_) => {
                if holder.is_grouped() {
                    holder.group_attack_target(offset)
                } else {
                    holder.named_attack_target()
                }
            }
        };
        // Units have not yet run an attack-target search until their first active tick.
        target.filter(|_| self.searched_attack)
    }
}

/// Constructs the unit's main [`Skill`].
pub(in crate::fight) fn main_skill(rules: &UnitConfig, placement: &Placement) -> Skill {
    let count = usize::try_from(rules.attack.weapons.count())
        .expect("u32 weapon count fits the supported host");
    Skill::new(
        vec![mdeg_to_degrees_q32(placement.rotation); count],
        group_shape(&rules.attack),
        SkillKind::of(&rules.attack.path),
    )
}

/// Returns `(skill_count, GroupBehaviour)` for non-`Single` weapon layouts, or
/// `None` for a single ungrouped skill.
pub(in crate::fight) fn group_shape(attack: &AttackConfig) -> Option<(usize, GroupBehaviour)> {
    let weapons = &attack.weapons;
    if let Some(policy) = weapons.group {
        let behaviour = match policy.firing {
            crate::rules::CompiledGroupFiring::Alternating {
                fire_delay_time_units,
            } => {
                let search_range_mm = match policy.targeting {
                    crate::rules::CompiledGroupTargeting::AroundMainTarget { search_range_mm } => {
                        search_range_mm
                    }
                    crate::rules::CompiledGroupTargeting::Spread { .. } => 0,
                };
                GroupBehaviour::Alternating {
                    fire_delay_steps: native_time_units_to_steps(fire_delay_time_units),
                    search_range_mm,
                }
            }
            crate::rules::CompiledGroupFiring::Fusillade => GroupBehaviour::Fusillade,
            crate::rules::CompiledGroupFiring::Each => GroupBehaviour::Each,
        };
        return Some((
            usize::try_from(weapons.count() / weapons.per_skill.max(1))
                .expect("u32 weapon count fits the supported host"),
            behaviour,
        ));
    }
    // Each skill in the group controls `per_skill` weapons.
    (weapons.layout != WeaponLayout::Single).then(|| {
        (
            usize::try_from(weapons.count() / weapons.per_skill)
                .expect("u32 weapon count fits the supported host"),
            if weapons.layout == WeaponLayout::Standalone {
                GroupBehaviour::Standalone
            } else if weapons.fusillade == Some(true) {
                GroupBehaviour::Fusillade
            } else {
                GroupBehaviour::Each
            },
        )
    })
}
