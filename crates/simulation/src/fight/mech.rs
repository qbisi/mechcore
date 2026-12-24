use super::*;

impl Actor {
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(in crate::fight) fn new(placement: Placement, rules: UnitConfig, seed: i32) -> Self {
        let (x_q32, z_q32) = generate_formation_positions(&placement, &rules, seed)
            .expect("embedded test config has a valid formation definition")[0];
        Self::at_generated_position(placement, rules, x_q32, z_q32)
    }

    /// Gives this actor another description, and recomputes what the fight
    /// reads from it.
    ///
    /// The build never swaps a description; a test does, and a derived number
    /// that kept the old one would be a cache telling a lie.
    #[cfg(all(test, feature = "mechabellum-tests"))]
    pub(in crate::fight) fn describe(&mut self, rules: UnitConfig) {
        self.stats = crate::data::Stats::of(&rules).expect("an uncorrected description resolves");
        self.skills.main.kind = SkillKind::of(&rules.attack.path);
        self.skills.main.performer = Performer::of(self.skills.main.kind);
        self.rules = rules;
    }

    #[allow(clippy::too_many_lines)]
    pub(in crate::fight) fn at_generated_position(
        placement: Placement,
        rules: UnitConfig,
        x_q32: i64,
        z_q32: i64,
    ) -> Self {
        let rules = joined_main_group(rules, &placement);
        let main_skill = main_skill(&rules, &placement);
        // The layout resolved these when it compiled the placement, which is
        // where a refusal can name the side and the officer; reaching here
        // means they resolve.
        let stats =
            crate::data::Stats::corrected(&rules, placement.level, &placement.effects.corrections)
                .expect("the layout verified this loadout resolves");
        let max_life = stats.max_life();
        let x = q32_to_space_rounded(x_q32);
        let z = q32_to_space_rounded(z_q32);
        let max_speed_q32 = stats.move_speed_q32();
        // Initialize reset auto-recovery clock if the unit has one.
        let recovery = placement
            .effects
            .auto_recovery
            .as_ref()
            .map(super::recovery::RecoveryClock::reset);
        let shield = placement.effects.energy_shield.map(|source| {
            let maximum = q32_mul(max_life << 32, source.life_rate_q32) >> 32;
            PersonalShield {
                energy: maximum,
                maximum,
                enabled: true,
                record_rate_q32: 0,
            }
        });
        let underground = underground::Underground::of_unit(&rules, &placement);
        let original_team = placement.team;
        let original_formation = placement.formation_id;
        let path_finding = path_finding::PathFinding::of(&rules);
        let rvo_radius_change = RvoRadiusChangeState::of(
            placement.effects.single.rvo_radius_change,
            placement.travelling,
        );
        // Main-skill ammo capacity for units with a melee-mode transition.
        let ammo = placement
            .effects
            .single
            .melee
            .as_ref()
            .map(|melee| crate::layout::melee_rounds(melee, &placement.effects.extra_weapons));
        let mut actor = Self {
            preparation_order: 0,
            record_position: (x_q32, z_q32),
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
            target_query_score_offsets: super::attacker::ScoreOffsets::default(),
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
            // Read before the placement moves in.
            buff_cycles: super::buff_cycle::BuffCycle::of(
                &placement.effects.buff_sources,
                placement.travelling,
            ),
            buff_cycles_available: vec![true; placement.effects.buff_sources.len()],
            secondary_buff_controller: (!placement.travelling
                && placement
                    .effects
                    .buff_sources
                    .iter()
                    .any(|source| source.on_second_damage))
            .then_some(true),
            secondary_buff_origin_registered: placement
                .effects
                .buff_sources
                .iter()
                .any(|source| source.on_second_damage),
            dead_effects_active: !placement.travelling,
            sweep_intensified: true,
            sand_fog_held: true,
            surfacing_line_held: true,
            domain: rules.domain,
            modifier_domain: rules.domain,
            placed_domain: rules.domain,
            fly_transition: None,
            ignores_speed_rate: false,
            life_priority: false,
            chain_records: super::chain::ChainRecords::default(),
            cloak: None,
            shield_hits: 0,
            spawned_shields: 0,
            ammo,
            melee_transition_at: None,
            melee_written: false,
            body_disabled: false,
            reactive_armor: super::reactive_armor::ReactiveArmorState::of(&placement),
            important_effect_enabled: placement.effects.important,
            important_registered: placement.effects.important,
            placement,
            rules,
            stats,
            life: max_life,
            last_damage_source: None,
            summoned: false,
            cleared_summon_effects: None,
            travelling: false,
            searched_attack: true,
            last_life_before_suicide: 0,
            command: None,
            buffs: Vec::new(),
            delayed_buffs: Vec::new(),
            parasitic: false,
            created: false,
            rebirth_count: 0,
            rebirthing: false,
            moved_q32: 0,
            move_mark_q32: (0, 0),
            shield,
            recovery,
            rvo_max_speed_q32: max_speed_q32,
            visibility: Visibility::Normal,
            skills_active: true,
            underground,
            original_team,
            last_snapshot_team: original_team,
            original_formation,
            motion: Motion {
                rvo_tree_x_q32: x_q32,
                rvo_tree_z_q32: z_q32,
                rvo_new_agent: false,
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
                attacker: SkillSlot::Main,
                path_finding,
                rvo_radius_change,
            },
            skills: SkillManager::new(main_skill),
        };
        let melee = actor
            .placement
            .travelling
            .then(|| {
                actor
                    .placement
                    .effects
                    .single
                    .melee
                    .as_ref()
                    .map(|row| row.skill)
            })
            .flatten();
        actor.skills.extras = extra_skills(
            &actor.placement,
            actor
                .placement
                .effects
                .extra_weapons
                .iter()
                .filter(|weapon| Some(weapon.rules.skill) != melee),
        );
        // Hit-effect providers register only on skills existing at activation;
        // a melee skill added after travel starts with an empty provider order.
        let order = if actor.placement.effects.hit_provider_order.is_empty() {
            crate::modifier::EffectProvider::ALL.to_vec()
        } else {
            actor.placement.effects.hit_provider_order.clone()
        };
        for providers in actor.skills.hit_provider_orders_mut() {
            providers.clone_from(&order);
        }
        if actor.rules.mech_search
            && let Some(group) = &mut actor.skills.main.group
        {
            group.mech_search_time = Some(0);
        }
        actor
    }

    /// Adds the unit's melee extra skill upon activation (e.g. after travel),
    /// keeping extra skills sorted by skill ID.
    pub(in crate::fight) fn add_melee_skill(&mut self) -> Option<usize> {
        let melee = self.placement.effects.single.melee.as_ref()?.skill;
        if self
            .skills
            .extras
            .iter()
            .any(|extra| extra.rules.skill == melee)
        {
            return None;
        }
        self.skills.extras.extend(extra_skills(
            &self.placement,
            self.placement
                .effects
                .extra_weapons
                .iter()
                .filter(|weapon| weapon.rules.skill == melee),
        ));
        self.skills.extras.sort_by_key(|extra| extra.rules.skill);
        self.skills
            .extras
            .iter()
            .position(|extra| extra.rules.skill == melee)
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
    pub(in crate::fight) fn extra_attack_rotate(&mut self, direction: (i64, i64)) {
        // Reject near-zero direction vectors under Q32.32 tolerance before
        // converting to an angle.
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
            if self.command.is_some() && self.rules.attack.attack_half_angle_mdeg() >= 360_000 {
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
        self.count_move_distance();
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

    /// Accumulates 2D distance travelled since the last movement update while
    /// technologies are enabled.
    fn count_move_distance(&mut self) {
        let position = (self.x_q32, self.z_q32);
        if self.move_mark_q32 != (0, 0) && !self.technology_disabled() {
            let moved = native_q32_magnitude_3d(
                position.0.saturating_sub(self.move_mark_q32.0),
                0,
                position.1.saturating_sub(self.move_mark_q32.1),
            );
            self.moved_q32 = self.moved_q32.saturating_add(moved);
        }
        self.move_mark_q32 = position;
    }

    /// Evaluates whether a skill-modifier scope (`main_skill_effect` /
    /// `extra_skill_effect`) applies to `slot`: non-standalone grouped extras
    /// use the main scope, while other extras match `extra_skill_effect` or
    /// inherit `main_skill_effect` when `damage_rate > 0.0`.
    pub(in crate::fight) fn skill_modifier_scope_applies(
        &self,
        slot: usize,
        main_skill_effect: bool,
        extra_skill_effect: bool,
    ) -> bool {
        let (held_by, _) = self.skills.at_slot(slot);
        match held_by {
            SkillSlot::Main => main_skill_effect,
            SkillSlot::Extra(index) => {
                let extra = &self.skills.extras[index];
                if extra.skill.is_grouped() && !extra.skill.standalone() {
                    main_skill_effect
                } else {
                    extra_skill_effect || main_skill_effect && extra.rules.damage_rate > 0.0
                }
            }
        }
    }

    /// Returns skill slot indices that receive main-skill stat overlays: all
    /// main-skill slots plus extra skills with `damage_rate > 0.0`.
    pub(in crate::fight) fn corrected_skill_slots(&self) -> Vec<usize> {
        (0..self.skills.main_slots())
            .chain(
                self.skills
                    .extras
                    .iter()
                    .enumerate()
                    .filter(|(_, extra)| extra.rules.damage_rate > 0.0)
                    .flat_map(|(index, extra)| self.extra_slots(index, extra)),
            )
            .collect()
    }

    /// Returns skill slot indices reached by a technology hit effect: main
    /// skill slots, plus all extra skill slots when `extra` is true.
    pub(in crate::fight) fn technology_skill_slots(&self, extra: bool) -> Vec<usize> {
        (0..self.skills.main_slots())
            .chain(
                self.skills
                    .extras
                    .iter()
                    .enumerate()
                    .filter(|_| extra)
                    .flat_map(|(index, skill)| self.extra_slots(index, skill)),
            )
            .collect()
    }

    /// Returns the contiguous skill-slot range occupied by extra skill `index`
    /// and its grouped siblings.
    fn extra_slots(&self, index: usize, extra: &ExtraSkill) -> std::ops::Range<usize> {
        let first = self.skills.extra_first_slot(index);
        first..first + extra.skill.group_size().max(1)
    }

    /// Returns the unit-level lock target supplied by its active main searcher:
    /// an active permanent preemptive skill's lock if active, otherwise the
    /// main skill's unit lock.
    pub(in crate::fight) fn mech_lock(&self) -> Option<FightActorRef> {
        if self.skills.preemptive_active
            && let Some(extra) = self
                .skills
                .extras
                .iter()
                .find(|extra| extra.rules.preemptive.is_some())
        {
            return extra.skill.lock_target;
        }
        self.skills.main.unit_lock()
    }

    /// Refreshes attack intervals across main skills and eligible extra skills
    /// (extras with `damage_rate > 0.0`, plus independent extras when
    /// `extra_effect` is true), including disabled skills.
    pub(in crate::fight) fn refresh_common_skill_data(
        &mut self,
        step: u64,
        extra_effect: bool,
    ) -> Result<()> {
        let refresh = |skill: &mut super::skill::Skill, interval| {
            skill.refresh_datas(interval, step);
            for sibling in skill.siblings_mut() {
                sibling.refresh_datas(interval, step);
            }
        };
        refresh(
            &mut self.skills.main,
            math::seconds_q32_to_steps(self.stats.attack_interval_q32()).max(1),
        );
        for extra in &mut self.skills.extras {
            if !extra_effect && extra.rules.damage_rate <= 0.0 {
                continue;
            }
            let own =
                (extra.rules.damage_rate <= 0.0).then_some(extra.skill_corrections.as_slice());
            let interval = self
                .stats
                .interval_of(extra.rules.attack.interval_time_units(), own)?;
            refresh(
                &mut extra.skill,
                math::seconds_q32_to_steps(interval).max(1),
            );
        }
        Ok(())
    }

    /// Returns whether this unit has an active independent turret/body (i.e.
    /// configured with a body and not temporarily disabled by a melee mode).
    pub(in crate::fight) const fn has_body(&self) -> bool {
        self.rules.has_body && !self.body_disabled
    }

    pub(in crate::fight) fn alive(&self) -> bool {
        self.life > 0
    }

    pub(in crate::fight) fn exit_fight_on_death(&mut self) {
        self.reset_attack_count();
        self.motion.state = MotionState::Idle;
        // Clear combat state across main and extra skills on death.
        for skill in std::iter::once(&mut self.skills.main)
            .chain(self.skills.extras.iter_mut().map(|extra| &mut extra.skill))
        {
            skill.set_pending(None);
            skill.lock_target = None;
            // Clear cached shield target alongside attack target so subsequent
            // projectiles cannot reuse it.
            skill.target_shield = None;
            skill.search_target_time = SEARCH_TARGET_RESET_TICKS;
            skill.set_phase(FightSkillPhase::Idle);
            skill.clear_slots();
            skill.performer.stop();
        }
        self.chain_records.exit_fight();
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
        self.exit_pilot();
    }

    /// Exits combat state after the tick's motion update (used on death or
    /// combat end): deactivates velocity, transitions motion to `Idle` without
    /// publishing a new stop point, clears any move ability only when leaving
    /// a non-idle state, cancels commands, and restores normal visibility.
    pub(in crate::fight) fn exit_fight(&mut self) {
        self.reset_attack_count();
        for skill in std::iter::once(&mut self.skills.main)
            .chain(self.skills.extras.iter_mut().map(|extra| &mut extra.skill))
        {
            skill.target_shield = None;
        }
        self.chain_records.exit_fight();
        // Zero current velocity after agent deactivation (final movement was already applied).
        self.motion.current_velocity_x_q32 = 0;
        self.motion.current_velocity_z_q32 = 0;
        if self.motion.state != MotionState::Idle {
            if self.motion.state == MotionState::Transitioning {
                self.end_move_ability_transition();
            }
            self.motion.state = MotionState::Idle;
            self.motion.transition_to = None;
            self.motion.attack_hold_fire = false;
            self.clear_move_ability();
        }
        // Reset pilot command and visibility after motion exits.
        self.exit_pilot();
        self.visibility = Visibility::Normal;
    }

    /// Cancels any active waypoint command so revival resumes automatic movement.
    fn exit_pilot(&mut self) {
        self.command = None;
    }

    /// Updates motion when a skill loses its target: stops in place under
    /// automatic movement, or switches `Attacking` -> `Moving` under a command.
    /// Self-searching units and `Stopped` units ignore skill target loss.
    pub(in crate::fight) fn lose_target_motion(&mut self, publish_point: bool) {
        if self.skills.main.mech_searches() || self.motion.state == MotionState::Stopped {
            return;
        }
        if self.command.is_some() {
            if self.motion.state == MotionState::Attacking {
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

    /// Teleports the unit and synchronizes its target-query and RVO positions.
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

    pub(in crate::fight) fn face(&mut self, rotation_q32: i64) {
        self.set_body_rotation(rotation_q32);
        self.aim_rotation = self.body_rotation;
        self.set_weapon_rotation(rotation_q32);
        self.target_query_source_rotation_q32 = self.body_rotation_q32;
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
        // standalone weapon batch driven by the main skill, the turret aims
        // at `turret_aim_q32` (the active batch weapon's lock); under an extra
        // skill, it turns toward `target_q32`.
        if let Some(turret) = &mut self.turret_q32 {
            let aim = if self.skills.main.standalone() && self.motion.attacker == SkillSlot::Main {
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
        // A main skill locked by a permanent preemptive skill stops rotating its weapons.
        if self.skills.preemptive_active {
            return;
        }
        self.skills.main.turn_weapons_towards(target_q32, turn_q32);
    }

    /// A unit with a body turns its turret, whose rotation every weapon of
    /// it shares; one without a body has none.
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

    /// A weapon fixed to the body stands where the unit stands; the core's
    /// takes the body's rotation whenever the body turns, a sibling's only
    /// when its own skill updates holding a lock. Any other weapon has no
    /// transform of its own.
    fn fixed_weapon_pose(&self, weapon_index: usize, position: QVec3) -> Option<QPose> {
        // Arc-limited weapons maintain independent transforms and rotations.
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

    /// Where a recording stands the unit: its weapons stand there too.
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
            rebirth_count: self.rebirth_count,
            siege_elapsed: None,
            targetable: self.visibility == Visibility::Normal,
            visibility: self.visibility,
            buffs: self.buffs.iter().map(RunningBuff::state).collect(),
            personal_shield: PersonalShieldState {
                active: self.shield.is_some(),
                // Cleared while technologies are disabled; units without a shield report enabled.
                enabled: self.shield.is_none_or(|shield| shield.enabled),
                energy: GaugeI32 {
                    current: self.shield.map_or(0, |shield| {
                        i32::try_from(shield.energy).expect("shield energy fits i32")
                    }),
                    maximum: self.shield.map_or(0, |shield| {
                        i32::try_from(shield.maximum).expect("shield energy fits i32")
                    }),
                },
            },
            move_speed: self.stats.move_speed_q32(),
            skills,
            control: None,
        }
    }
}

impl Actor {
    /// Collects recorded weapon states paired with their owning skill slot
    /// index (main skill slots followed by extra skill slots).
    pub(in crate::fight) fn slot_weapons(&self) -> Vec<(usize, WeaponState)> {
        let position = self.recorded_position();
        let group_mode = self.rules.attack.weapons.mode != WeaponMode::Normal;
        let main = (0..self.skills.main.weapon_rotations_q32.len()).map(|weapon_index| {
            (
                if group_mode { weapon_index } else { 0 },
                WeaponState {
                    weapon_index: self.rules.attack.weapons.index(weapon_index),
                    pose: self.fixed_weapon_pose(weapon_index, position),
                },
            )
        });
        let extras = self
            .skills
            .extras
            .iter()
            .enumerate()
            .flat_map(move |(index, extra)| {
                let first = self.skills.extra_first_slot(index);
                let grouped = extra.skill.is_grouped();
                // Only a weapon with a transform of its own records a pose.
                let arcs = extra.own_transform();
                extra.skill.weapon_rotations_q32.iter().enumerate().map(
                    move |(offset, &rotation)| {
                        (
                            if grouped { first + offset } else { first },
                            WeaponState {
                                weapon_index: extra
                                    .rules
                                    .attack
                                    .weapons
                                    .index(extra.weapon + offset),
                                pose: arcs.then_some(QPose { position, rotation }),
                            },
                        )
                    },
                )
            });
        main.chain(extras).collect()
    }

    /// Returns the named attack target of the skill at `slot` (hiding shield
    /// targets and targets before a travelling unit's first attack search).
    pub(in crate::fight) fn slot_attack_target(&self, slot: usize) -> Option<FightActorRef> {
        let (held_by, offset) = self.skills.at_slot(slot);
        let target = match held_by {
            SkillSlot::Main if self.rules.attack.weapons.mode != WeaponMode::Normal => {
                // A slot firing at a shield names no target the recording
                // can.
                let main = &self.skills.main;
                main.group_attack_target(offset).filter(|_| {
                    offset >= main.group_size().max(1)
                        || main.group_skill(offset).shield_target().is_none()
                })
            }
            SkillSlot::Main => self.skills.main.named_attack_target(),
            SkillSlot::Extra(index) => {
                let skill = &self.skills.extras[index].skill;
                if skill.is_grouped() {
                    skill
                        .group_attack_target(offset)
                        .filter(|_| skill.group_skill(offset).shield_target().is_none())
                } else {
                    skill.named_attack_target()
                }
            }
        };
        // Travelling units have not yet run an attack-target search until their first active tick.
        target.filter(|_| self.searched_attack)
    }
}

/// Builds extra skills added by unit technologies in ascending skill ID order
/// (excluding rows that join the main skill group). Standalone rows emit one
/// skill per `per_skill` weapons; grouped rows with more than one skill create
/// a grouped skill; permanent preemptive skills start in `Locked`.
fn extra_skills<'a>(
    placement: &Placement,
    weapons: impl Iterator<Item = &'a crate::layout::ExtraWeapon>,
) -> Vec<ExtraSkill> {
    let mut weapons: Vec<&crate::layout::ExtraWeapon> =
        weapons.filter(|weapon| !weapon.joins_main_group).collect();
    weapons.sort_by_key(|weapon| weapon.rules.skill);
    weapons
        .into_iter()
        .flat_map(|weapon| {
            let rules = &weapon.rules;
            let count = usize::try_from(rules.attack.weapons.count())
                .expect("u32 weapon count fits the supported host");
            // Standalone rows create one skill per `per_skill` weapons; other
            // modes create a single skill (optionally grouped).
            let (skills, per_skill, group) = match rules.attack.weapons.mode {
                WeaponMode::Standalone => {
                    let per_skill = usize::try_from(rules.attack.weapons.per_skill)
                        .expect("u32 weapon count fits the supported host");
                    (count / per_skill, per_skill, None)
                }
                // A grouped row with only one resulting skill stays ungrouped.
                WeaponMode::Group => (
                    1,
                    count,
                    group_shape(&rules.attack).filter(|&(skills, _)| skills > 1),
                ),
                WeaponMode::Normal | WeaponMode::SideArm => (1, count, None),
            };
            (0..skills).map(move |index| {
                let mut skill = Skill::new(
                    vec![mdeg_to_degrees_q32(placement.rotation); per_skill],
                    group,
                    rules.attack.magazine,
                    SkillKind::of(&rules.attack.path),
                );
                // Permanent preemptive skills start locked until their activation condition holds.
                if rules.preemptive.is_some() {
                    skill.enter(super::skill::SkillState::Locked);
                }
                ExtraSkill {
                    skill,
                    rules: rules.clone(),
                    terrain: weapon.terrain,
                    buff: weapon.buff,
                    dead_fire: weapon.dead_fire,
                    skill_corrections: weapon.skill_corrections.clone(),
                    weapon: index * per_skill,
                    punches: 0,
                }
            })
        })
        .collect()
}

/// Extends `rules` with weapon indices from any extra-weapon rows configured
/// to join the main skill group, ordered by ascending skill ID.
fn joined_main_group(mut rules: UnitConfig, placement: &Placement) -> UnitConfig {
    let mut joined = placement
        .effects
        .extra_weapons
        .iter()
        .filter(|weapon| weapon.joins_main_group)
        .collect::<Vec<_>>();
    joined.sort_by_key(|weapon| weapon.rules.skill);
    for weapon in joined {
        rules
            .attack
            .weapons
            .indices
            .extend(&weapon.rules.attack.weapons.indices);
    }
    rules
}

/// Constructs the unit's main [`Skill`], attaching joined group-slot overrides
/// (range, attack half-angle, and owning technology) and linkers.
fn main_skill(rules: &UnitConfig, placement: &Placement) -> Skill {
    let count = usize::try_from(rules.attack.weapons.count())
        .expect("u32 weapon count fits the supported host");
    let mut skill = Skill::new(
        vec![mdeg_to_degrees_q32(placement.rotation); count],
        group_shape(&rules.attack),
        rules.attack.magazine,
        SkillKind::of(&rules.attack.path),
    );
    if let Some(group) = skill.group.as_mut() {
        let mut joined = placement
            .effects
            .extra_weapons
            .iter()
            .filter(|weapon| weapon.joins_main_group)
            .collect::<Vec<_>>();
        joined.sort_by_key(|weapon| weapon.rules.skill);
        let own = count.saturating_sub(
            joined
                .iter()
                .map(|weapon| weapon.rules.attack.weapons.indices.len())
                .sum(),
        );
        group.joined = (1..own)
            .map(|_| None)
            .chain(joined.iter().flat_map(|weapon| {
                let slot = JoinedSlot {
                    range: weapon.rules.attack.range(),
                    half_angle_mdeg: weapon.rules.attack.attack_half_angle_mdeg(),
                    technology: weapon.rules.technology,
                };
                vec![Some(slot); weapon.rules.attack.weapons.indices.len()]
            }))
            .collect();
    }
    skill.attack_count_linker = super::attack_count::AttackCountLinker::of(rules, placement);
    skill.secondary_damage_enabled =
        !placement.travelling && placement.effects.secondary_damage.is_some();
    skill
}

/// Returns `(skill_count, GroupBehaviour)` for non-`Normal` weapon modes, or
/// `None` for a single ungrouped skill.
fn group_shape(attack: &AttackConfig) -> Option<(usize, GroupBehaviour)> {
    let weapons = &attack.weapons;
    // Each skill in the group controls `per_skill` weapons.
    (weapons.mode != WeaponMode::Normal).then(|| {
        (
            usize::try_from(weapons.count() / weapons.per_skill)
                .expect("u32 weapon count fits the supported host"),
            if weapons.mode == WeaponMode::Standalone {
                GroupBehaviour::Standalone
            } else if weapons.fusillade == Some(true) {
                GroupBehaviour::Fusillade
            } else {
                GroupBehaviour::Each
            },
        )
    })
}
