use super::*;

/// A combat-capable construction building that owns a skill.
///
/// Its health, bounding box, and liveness live in its `BuildingState`, while
/// its weapon runs through the same `SkillManager` used by units. Unlike units,
/// constructions have no locomotion or body rotation.
///
/// The skill maintains its own lock and performs its own target search;
/// `searches` controls whether target searching is enabled for this building.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Construction {
    pub(in crate::fight) team: u32,
    pub(in crate::fight) x: i64,
    pub(in crate::fight) z: i64,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    /// The row's `radius`, which reach is measured from.
    pub(in crate::fight) radius: i64,
    /// The skill row, with the construction's own damage.
    pub(in crate::fight) attack: AttackConfig,
    /// The damage it deals, which a tower's loss on its side corrects.
    pub(in crate::fight) attack_damage: i64,
    /// How far its weapon turns in one update.
    pub(in crate::fight) turn_q32: i64,
    /// Whether target searching is enabled for this construction.
    pub(in crate::fight) searches: bool,
    pub(in crate::fight) skills: SkillManager,
}

impl Construction {
    pub(in crate::fight) fn new(
        building: &BuildingState,
        attack: AttackConfig,
        rotate_speed: i32,
        searches: bool,
    ) -> Self {
        let magazine = attack.magazine;
        let kind = SkillKind::of(&attack.path);
        Self {
            team: building.team_id,
            x: building_x(building),
            z: building_z(building),
            x_q32: building.position.x,
            z_q32: building.position.z,
            radius: building_radius(building),
            attack_damage: attack.base_damage,
            attack,
            turn_q32: q32_mul(i64::from(rotate_speed) << 32, NATIVE_LOGIC_DELTA_Q32),
            searches,
            // A side's board faces the other side: blue's weapons rest at 0
            // degrees and red's at 180, as its units' bodies do.
            skills: SkillManager::new(Skill::new(
                vec![if building.team_id == 0 {
                    0
                } else {
                    180_i64 << 32
                }],
                None,
                magazine,
                kind,
            )),
        }
    }
}

/// The constructions of a layout that fire, by building.
pub(in crate::fight) fn initialize_constructions(
    buildings: &[BuildingState],
    placed: &[ConstructionBuilding],
) -> Result<BTreeMap<u64, Construction>> {
    let mut constructions = BTreeMap::new();
    for placed in placed {
        let Some(attack) = &placed.skill else {
            continue;
        };
        let building = buildings
            .iter()
            .find(|building| {
                building.team_id == placed.team
                    && building.position.x == space_to_q32(placed.x)
                    && building.position.z == space_to_q32(placed.z)
            })
            .ok_or_else(|| Error::new("a construction that fires is not on the board"))?;
        constructions.insert(
            building.building_id,
            Construction::new(
                building,
                attack.clone(),
                placed.rotate_speed,
                placed.searchable,
            ),
        );
    }
    Ok(constructions)
}

impl Simulation {
    /// Whether `target` is a combat construction block (as opposed to a tower
    /// or neutral crystal obstacle).
    pub(in crate::fight) fn is_construction(&self, target: FightActorRef) -> bool {
        matches!(target, FightActorRef::Building(id) if self.construction_blocks.contains(&id))
    }

    /// Steps one construction for the current tick: updates its skill manager
    /// and then rotates its weapon toward its locked target.
    pub(in crate::fight) fn step_construction(
        &mut self,
        building_id: u64,
        step: u64,
        target_search_order: &BTreeMap<u32, Vec<FightActorRef>>,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let owner = FightActorRef::Building(building_id);
        if !self.fight_actor_is_alive(owner) {
            let skill = self.skill_mut(SkillRef::main(owner));
            skill.drop_lock();
            skill.set_phase(FightSkillPhase::Idle);
            return Ok(());
        }
        let attack_state_before = matches!(
            self.skill(SkillRef::main(owner)).state,
            super::skill::SkillState::Attack(_)
        );
        if let Some(update) =
            self.update_skill(SkillRef::main(owner), step, target_search_order, events)?
        {
            self.attack_in_reach(SkillRef::main(owner), step, update, events)?;
        }
        let skill = self.skill_mut(SkillRef::main(owner));
        if attack_state_before && matches!(skill.state, super::skill::SkillState::Attack(_)) {
            skill.refresh_search_target_time();
        }
        self.turn_construction_weapon(building_id);
        Ok(())
    }

    /// Attempts to start or perform an attack for a skill whose target is in
    /// reach, releasing the blow immediately if it is due on the current step.
    ///
    /// For units, the motion attack state drives this check when a target is
    /// in range; constructions lack motion state and invoke it directly here.
    pub(in crate::fight) fn attack_in_reach(
        &mut self,
        skill_ref: SkillRef,
        step: u64,
        update: SkillUpdate,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let skill = self.skill(skill_ref);
        // Attack-angle checking falls back to `lock_target` when no actor
        // target is cached, allowing a retained shield target to be struck.
        let Some(target) = skill
            .attack_target()
            .or_else(|| skill.shield_target().and(skill.lock_target))
        else {
            return Ok(());
        };
        // Standard and area skills require the target to be in attack range;
        // support skills only require a living lock target.
        if self.skill(skill_ref).kind != super::skill::SkillKind::Support
            && !self.target_in_attack_range(skill_ref, target)
        {
            return Ok(());
        }
        // Idle skills must pass their start-attack precondition before entering attack.
        if matches!(
            self.skill(skill_ref).state,
            super::skill::SkillState::Idle { .. }
        ) && !self.may_start_attack(skill_ref)
        {
            return Ok(());
        }
        // The attack is entered from idle; the state is not updated on the
        // tick it is entered.
        let entered_attack = self.skill(skill_ref).phase() == FightSkillPhase::Idle;
        let in_attack_angle = self.target_in_attack_angle(skill_ref, target);
        self.try_start_attack(
            skill_ref,
            step,
            target,
            entered_attack,
            in_attack_angle,
            update.prepare_finished,
        )?;
        if self
            .skill(skill_ref)
            .pending()
            .is_some_and(|pending| pending.step == step)
        {
            self.release(skill_ref, events)?;
        }
        Ok(())
    }

    /// Rotates the construction's weapon toward its locked target at its
    /// configured rotation speed.
    pub(in crate::fight) fn turn_construction_weapon(&mut self, building_id: u64) {
        let owner = FightActorRef::Building(building_id);
        let Some(target) = self
            .skill(SkillRef::main(owner))
            .lock_target
            .and_then(|target| self.fight_actor(target))
        else {
            return;
        };
        let bearing_q32 = self
            .attacker(owner)
            .expect("construction identity is stable")
            .bearing_q32(target.x_q32, target.z_q32);
        self.turn_weapons_towards(SkillRef::main(owner), bearing_q32);
    }
}
