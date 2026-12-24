//! Chained secondary hit effect that jumps between nearby enemies.
//!
//! On a first hit (not a secondary damage hit) from the unit's main skill, all
//! struck targets are added to the unit's per-skill exclusion records. If no
//! chain jump is already active for that skill, a delayed jump timer starts
//! from the impact point. When the timer fires, it randomly draws (from the
//! owner side's RNG stream) one fully visible enemy unit or construction of
//! either domain not yet in the exclusion records—preferring targets whose
//! edge is within `preferred_range_q32`, or falling back to `select_range_q32`.
//! It deals the integer part of the skill's current damage times
//! `damage_rate_q32^(jump_index + 1)` in Q32.32 arithmetic as a hit attributed
//! to the owner, then schedules the next jump from that target until `count`
//! jumps have started or no valid target remains. When a chain finishes, its
//! skill is removed from the active list; once no skill on the unit has an
//! active chain, all exclusion records are cleared.

use super::*;

/// One active chain jump timer awaiting its next hop.
#[derive(Debug, Clone)]
pub(in crate::fight) struct ChainJump {
    timer: u64,
    owner: u64,
    /// Index of the skill among its owner's skills.
    slot: u16,
    /// Owner's team cached when the chain started.
    team: u32,
    /// Origin coordinates in Q32.32 for the next jump search.
    from_q32: (i64, i64),
    /// Zero-based hop index within the chain.
    index: u32,
    /// Number of hops started so far.
    started: u32,
    /// Elapsed steps and target delay interval for the hop timer.
    time: u64,
    interval: u64,
}

/// Per-unit target exclusion records for active chain effects, tracking targets
/// struck per skill slot and which skill slots still have active chains.
#[derive(Debug, Clone, Default)]
pub(in crate::fight) struct ChainRecords {
    struck: Vec<(u16, Vec<FightActorRef>)>,
    attacking: Vec<u16>,
}

impl ChainRecords {
    /// Clears exclusion records when the owner exits combat without cancelling
    /// jump timers already in flight.
    pub(in crate::fight) fn exit_fight(&mut self) {
        self.struck.clear();
        self.attacking.clear();
    }

    /// Records a struck target for `slot`, marking `slot` active on its first entry.
    fn add(&mut self, slot: u16, target: FightActorRef) {
        if let Some((_, list)) = self.struck.iter_mut().find(|(skill, _)| *skill == slot) {
            list.push(target);
        } else {
            self.struck.push((slot, vec![target]));
            self.attacking.push(slot);
        }
    }

    /// Returns whether any skill's exclusion list contains `target`.
    fn contains(&self, target: FightActorRef) -> bool {
        self.struck.iter().any(|(_, list)| list.contains(&target))
    }

    /// Marks `slot` as finished and clears all records once no skill remains active.
    fn end(&mut self, slot: u16) {
        self.attacking.retain(|&skill| skill != slot);
        if self.attacking.is_empty() {
            self.struck.clear();
        }
    }
}

impl Simulation {
    /// Records targets from a first hit of `owner`'s skill at `slot` landed at
    /// `point`, and starts a chain timer if one is not already active for that slot.
    pub(in crate::fight) fn start_chain(
        &mut self,
        owner: u64,
        slot: u16,
        targets: &[FightActorRef],
        point: (i64, i64),
    ) {
        let Some(actor) = self.actors.get_mut(&owner) else {
            return;
        };
        let Some(source) = actor.placement.effects.single.chain else {
            return;
        };
        if (source.can_disable && actor.technology_disabled())
            || usize::from(slot) >= actor.skills.main_slots()
            || targets.is_empty()
        {
            return;
        }
        for &target in targets {
            actor.chain_records.add(slot, target);
        }
        let team = actor.placement.team;
        if self
            .chains
            .iter()
            .any(|jump| jump.owner == owner && jump.slot == slot)
        {
            return;
        }
        let timer = self.timers.start(timers::Callback::Chain);
        self.chains.push(ChainJump {
            timer,
            owner,
            slot,
            team,
            from_q32: point,
            index: 0,
            started: 1,
            time: 0,
            interval: seconds_q32_to_steps(source.delay_q32),
        });
    }

    /// Advances one chain timer step and triggers its jump when the interval elapses.
    pub(in crate::fight) fn update_chain(
        &mut self,
        timer: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let Some(index) = self.chains.iter().position(|value| value.timer == timer) else {
            return Ok(false);
        };
        let jump = &mut self.chains[index];
        jump.time += 1;
        if jump.time < jump.interval {
            return Ok(true);
        }
        // Keep this control registered while it strikes, so its own hit
        // cannot start another chain of the same skill.
        let jump = jump.clone();
        let next = self.jump(&jump, events)?;
        self.chains.remove(index);
        if let Some(mut next) = next {
            next.timer = self.timers.start(timers::Callback::Chain);
            self.chains.push(next);
        }
        Ok(false)
    }

    /// Resolves one chain hop, deals its damage, and returns the next hop if
    /// more jumps remain, otherwise ends the chain.
    fn jump(&mut self, jump: &ChainJump, events: &mut Vec<Event>) -> Result<Option<ChainJump>> {
        let source = self.actors[&jump.owner]
            .placement
            .effects
            .single
            .chain
            .expect("a chain under way has its source");
        let preferred_q32 = source.preferred_range_q32.min(source.select_range_q32);
        let Some(aimed) = self.chain_target(jump, source.select_range_q32, preferred_q32)? else {
            self.end_chain(jump);
            return Ok(None);
        };
        let shield = self
            .shield_around(aimed)
            .filter(|&shield| !self.shield_holds(shield, FightActorRef::Unit(jump.owner)));
        let owner = &self.actors[&jump.owner];
        let skill = self.skill_at_slot(FightActorRef::Unit(jump.owner), usize::from(jump.slot));
        let damage = self.skill_damage_against(skill, self.domain_of(aimed))?;
        let rate_q32 = math::q32_pow(source.damage_rate_q32, i64::from(jump.index + 1) << 32);
        let amount = q32_mul(damage << 32, rate_q32) >> 32;
        let struck_actor = self
            .fight_actor(aimed)
            .expect("the selected actor is present");
        let (x_q32, z_q32) = (struck_actor.x_q32, struck_actor.z_q32);
        let hit = DamageHit {
            cause: None,
            source: Some(owner.object_ref()),
            source_team: jump.team,
            team: jump.team,
            effect: EffectTarget::Opponent,
            amount,
            provider: Provider::Other,
            direct_hit: false,
            projectile: None,
            skill_slot: Some(jump.slot),
            aimed: Some(aimed),
            center_q32: (x_q32, z_q32),
            center_y_q32: self.position_3d(aimed).map_or(0, |(_, y, _)| y),
            shield,
            intercept_shields: true,
            crosses_shields: false,
            strikes_buildings: true,
            splash_radius: 0,
            fire: false,
            shield_damage: None,
            reach: Reach::Domain(struck_actor.domain),
            skill_damage: None,
        };
        let struck = self.perform_damage(hit, events)?;
        self.record_ends(struck.ends, events);
        if source.count == 0 {
            return Ok(None);
        }
        if jump.started < source.count {
            return Ok(Some(ChainJump {
                from_q32: (x_q32, z_q32),
                index: jump.index + 1,
                started: jump.started + 1,
                time: 0,
                ..jump.clone()
            }));
        }
        self.end_chain(jump);
        Ok(None)
    }

    /// Selects a random eligible enemy unit or construction in target-search
    /// order using the chain's side RNG stream, preferring targets whose edge
    /// lies within `preferred_q32` before falling back to `range_q32`.
    fn chain_target(
        &mut self,
        jump: &ChainJump,
        range_q32: i64,
        preferred_q32: i64,
    ) -> Result<Option<FightActorRef>> {
        let order = self.target_search_order();
        let records = &self.actors[&jump.owner].chain_records;
        let within = |limit_q32: i64| {
            order
                .iter()
                .filter(|(team, _)| **team != jump.team)
                .flat_map(|(_, candidates)| candidates)
                .filter_map(|&candidate| {
                    if matches!(candidate, FightActorRef::Building(_))
                        && !self.is_construction(candidate)
                    {
                        return None;
                    }
                    let actor = self.fight_actor(candidate)?;
                    let distance = native_q32_magnitude(
                        actor.x_q32.saturating_sub(jump.from_q32.0),
                        actor.z_q32.saturating_sub(jump.from_q32.1),
                    )
                    .saturating_sub(space_to_q32(actor.radius));
                    (actor.alive
                        && actor.team != jump.team
                        && actor.visibility == Visibility::Normal
                        && fpoint_less_or_equal(distance, limit_q32)
                        && !records.contains(candidate))
                    .then_some(candidate)
                })
                .collect::<Vec<_>>()
        };
        let mut drawn = within(preferred_q32);
        if drawn.is_empty() {
            drawn = within(range_q32);
        }
        if drawn.is_empty() {
            return Ok(None);
        }
        let last = i32::try_from(drawn.len() - 1).map_err(|_| Error::new("too many targets"))?;
        let index = self.side_random(jump.team)?.next_between_inclusive(0, last);
        Ok(Some(
            drawn[usize::try_from(index).expect("a draw within the list is an index")],
        ))
    }

    /// Finalizes a chain and updates the owner's exclusion records.
    fn end_chain(&mut self, jump: &ChainJump) {
        if let Some(actor) = self.actors.get_mut(&jump.owner) {
            actor.chain_records.end(jump.slot);
        }
    }
}
