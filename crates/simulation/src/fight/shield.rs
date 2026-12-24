//! Battlefield energy shields.
//!
//! A placed shield contraption belongs to its side as a stationary ground
//! sphere holding its configured energy. It is not an actor: nothing moves
//! around it or targets it directly. A hit meant for a unit of its side that
//! it covers lands on it instead for up to its remaining energy, and a hit
//! that empties it destroys it for the rest of the fight while being absorbed
//! whole.
//!
//! A carried shield has an owning unit: it tracks its owner's position and
//! stays where its owner last stood upon death. When emptied, a carried shield
//! deactivates rather than being destroyed, remaining on the board with zero
//! energy.

use super::math::{q32_acos, q32_asin, q32_cos, q32_sin, q32_sqrt};
use super::*;
use crate::layout::{ShieldKind, ShieldPlacement};
use mechcore_mcfr::{ShieldDestroyedReason, ShieldRoundPolicy, ShieldSourceKind, ShieldState};

/// One standing energy shield.
#[derive(Debug, Clone)]
pub(in crate::fight) struct EnergyShield {
    pub(in crate::fight) origin: mechcore_mcfr::ShieldOrigin,
    pub(in crate::fight) deployment_index: Option<i32>,
    pub(in crate::fight) id: u64,
    /// Team that created the shield, fixed at creation.
    pub(in crate::fight) team: u32,
    /// Active shield group membership; a converted owner's active shield moves
    /// groups without changing its creating team.
    pub(in crate::fight) group: u32,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    pub(in crate::fight) radius_q32: i64,
    pub(in crate::fight) energy: i64,
    max_energy: i64,
    source_kind: ShieldSourceKind,
    /// Owning unit when carried; `None` for a stationary placed shield.
    owner: Option<u64>,
    /// False once a hit empties a carried shield or its owner's technologies
    /// are switched off.
    pub(in crate::fight) active: bool,
    /// False while the owner's shield-granting technologies are disabled.
    enabled: bool,
    /// Energy saved when disabled, restored upon re-enabling.
    energy_record: i64,
    /// Ticks before a depleted carried shield reactivates at full energy (`0` = never).
    recover_ticks: u32,
    /// Next tick at which a depleted carried shield may reactivate (`None`
    /// before the first update schedules it or when `recover_ticks == 0`).
    recover_due_tick: Option<u64>,
}

/// A shield a unit carries into the fight: its side, where it starts, how
/// large and how full, and its owner.
#[derive(Debug, Clone, Copy)]
pub(in crate::fight) struct CarriedShieldPlacement {
    pub(in crate::fight) team: u32,
    pub(in crate::fight) x_q32: i64,
    pub(in crate::fight) z_q32: i64,
    pub(in crate::fight) radius_q32: i64,
    pub(in crate::fight) energy: i64,
    pub(in crate::fight) owner: u64,
    /// Whether its owner opens the fight travelling in from a flank.
    pub(in crate::fight) travelling: bool,
    /// Ticks before a depleted carried shield reactivates full (`0` = never).
    pub(in crate::fight) recover_ticks: u32,
}

/// `AdvancedEnergyShieldSystem`: every battlefield shield standing, and what
/// the tick did to them, which the recording reads at the tick's end.
pub(in crate::fight) struct ShieldSystem {
    /// Only IDs differing from the runtime creation order need a translation.
    recorded: BTreeMap<u64, u64>,
    /// Every battlefield shield still standing, each side's in its active
    /// order.
    pub(in crate::fight) standing: Vec<EnergyShield>,
    /// The `shield_destroyed` events of the tick, which the recording reads
    /// off the shields standing at its end, after everything else.
    pub(in crate::fight) destroyed: Vec<Event>,
    /// The `shield_created` events of the tick, which the recording reads
    /// off the shields standing at its end, before the destroyed.
    pub(in crate::fight) created: Vec<Event>,
    /// The identity the next shield made in the fight takes.
    pub(in crate::fight) next_id: u64,
    /// The shields broken in the fight, where they stood: a skill firing at
    /// one still aims at it until its next check.
    pub(in crate::fight) broken: Vec<EnergyShield>,
}

impl ShieldSystem {
    pub(super) fn recorded_id(&self, id: u64) -> u64 {
        self.recorded.get(&id).copied().unwrap_or(id)
    }

    /// Finalizes initial battlefield shield IDs once at `S(0)` (before the
    /// first combat tick) in `(team_id, active_order)` order, with inactive
    /// shields following each team's active shields by deterministic key.
    pub(super) fn number_initial(&mut self) -> Result<()> {
        let key = |s: &&EnergyShield| {
            (
                s.team,
                s.source_kind as u8,
                s.owner,
                s.x_q32,
                s.z_q32,
                s.radius_q32,
                s.max_energy,
                s.energy,
            )
        };
        let mut ordered = self.standing.iter().collect::<Vec<_>>();
        // Stable sort keeps active order. Height is zero for all shields
        // and the round policy is determined by the source kind.
        ordered.sort_by_key(|s| (s.team, !s.active, (!s.active).then(|| key(s))));
        if ordered
            .windows(2)
            .any(|pair| !pair[0].active && !pair[1].active && key(&pair[0]) == key(&pair[1]))
        {
            return Err(Error::new("ambiguous initial shield identity"));
        }
        for (shield, id) in ordered.into_iter().zip(1_u64..) {
            if shield.id != id {
                self.recorded.insert(shield.id, id);
            }
        }
        Ok(())
    }

    /// The simulation keeps creation IDs in locks and projectile caches.
    /// Translate at recording boundaries only, including references to a
    /// shield destroyed before its first snapshot.
    pub(super) fn publish(&mut self, events: &mut Vec<Event>) {
        if !self.created.is_empty() {
            self.number_new();
        }
        if !self.recorded.is_empty() {
            self.translate_events(events);
            self.created.sort_by_key(|event| event.subject);
        }
        self.destroyed.sort_by_key(|event| event.subject);
        events.append(&mut self.created);
        events.append(&mut self.destroyed);
    }

    fn translate_events(&mut self, events: &mut [Event]) {
        for event in events
            .iter_mut()
            .chain(&mut self.created)
            .chain(&mut self.destroyed)
        {
            let payload = match &mut event.payload {
                EventPayload::ProjectileRemoved { absorbed_by, .. } => absorbed_by.as_mut(),
                EventPayload::BattleSkillResolved { interrupted_by, .. } => interrupted_by.as_mut(),
                _ => None,
            };
            for reference in [
                event.subject.as_mut(),
                event.source.as_mut(),
                event.target.as_mut(),
                payload,
            ]
            .into_iter()
            .flatten()
            {
                if reference.kind == ObjectKind::Shield
                    && let Some(id) = self.recorded.get(&reference.id)
                {
                    reference.id = *id;
                }
            }
        }
    }

    fn number_new(&mut self) {
        let start = self.next_id - u64::try_from(self.created.len()).expect("shield count");
        let ordered = self.standing.iter().filter(|s| s.id >= start);
        let mut removed = self
            .broken
            .iter()
            .filter(|s| s.id >= start)
            .collect::<Vec<_>>();
        removed.sort_by_key(|s| s.id);
        for (shield, id) in ordered.chain(removed).zip(start..) {
            if shield.id != id {
                self.recorded.insert(shield.id, id);
            }
        }
    }

    /// The shields a layout stands, before the first tick.
    pub(in crate::fight) fn new(
        placed: &[ShieldPlacement],
        carried: &[CarriedShieldPlacement],
    ) -> Self {
        Self {
            recorded: BTreeMap::new(),
            standing: initialize_shields(placed, carried),
            destroyed: Vec::new(),
            created: Vec::new(),
            next_id: u64::try_from(placed.len() + carried.len()).expect("shield count fits u64")
                + 1,
            broken: Vec::new(),
        }
    }
}

/// Initializes all placed and carried shields per side, sorted by centre x,
/// centre z, energy, and radius, assigning sequential identities side by side.
fn initialize_shields(
    placed: &[ShieldPlacement],
    carried: &[CarriedShieldPlacement],
) -> Vec<EnergyShield> {
    let mut ordinals = BTreeMap::<u32, u32>::new();
    let mut shields = placed
        .iter()
        .map(|shield| EnergyShield {
            id: 0,
            deployment_index: shield.deployment_index,
            origin: if let Some(contraption_index) = shield.deployment_index {
                mechcore_mcfr::ShieldOrigin::Contraption { contraption_index }
            } else {
                let ordinal = ordinals.entry(shield.team).or_default();
                let layout_ordinal = *ordinal;
                *ordinal += 1;
                mechcore_mcfr::ShieldOrigin::CommanderSkill {
                    skill_id: None,
                    layout_ordinal: Some(layout_ordinal),
                }
            },
            team: shield.team,
            group: shield.team,
            x_q32: space_to_q32(shield.x),
            z_q32: space_to_q32(shield.z),
            radius_q32: shield.radius_q32,
            energy: shield.energy,
            max_energy: shield.energy,
            source_kind: match shield.kind {
                ShieldKind::Contraption => ShieldSourceKind::Contraption,
                ShieldKind::CommanderSkill => ShieldSourceKind::CommanderSkill,
            },
            owner: None,
            active: true,
            enabled: true,
            energy_record: 0,
            recover_ticks: 0,
            recover_due_tick: None,
        })
        .chain(carried.iter().map(|shield| EnergyShield {
            deployment_index: None,
            origin: mechcore_mcfr::ShieldOrigin::OwnerAdvanced {
                owner: ObjectRef::new(ObjectKind::Unit, shield.owner),
            },
            id: 0,
            team: shield.team,
            group: shield.team,
            x_q32: shield.x_q32,
            z_q32: shield.z_q32,
            radius_q32: shield.radius_q32,
            // A unit placed on a flank has its effects deactivated while
            // travelling: its shield holds nothing until it arrives.
            energy: if shield.travelling { 0 } else { shield.energy },
            max_energy: shield.energy,
            source_kind: ShieldSourceKind::OwnerAdvanced,
            owner: Some(shield.owner),
            active: !shield.travelling,
            enabled: true,
            energy_record: 0,
            recover_ticks: shield.recover_ticks,
            recover_due_tick: None,
        }))
        .collect::<Vec<_>>();
    // A shield whose owner travels in comes after its side's others: of 14
    // seed-5 recordings with one, each numbers it after every shield its side
    // stood, the others still by place.
    shields.sort_by_key(|shield| {
        (
            shield.team,
            !shield.active,
            shield.x_q32,
            shield.z_q32,
            shield.energy,
            shield.radius_q32,
        )
    });
    for (index, shield) in shields.iter_mut().enumerate() {
        shield.id = u64::try_from(index + 1).expect("shield count fits u64");
    }
    shields
}

impl EnergyShield {
    pub(in crate::fight) const fn object_ref(&self) -> ObjectRef {
        ObjectRef::new(ObjectKind::Shield, self.id)
    }

    /// Whether a point lies strictly inside an active shield with energy left.
    pub(in crate::fight) fn contains(&self, x_q32: i64, y_q32: i64, z_q32: i64) -> bool {
        self.active
            && self.energy > 0
            && fpoint_less_than(
                native_q32_magnitude_3d(
                    x_q32.saturating_sub(self.x_q32),
                    y_q32,
                    z_q32.saturating_sub(self.z_q32),
                ),
                self.radius_q32,
            )
    }

    /// Whether a circle of `range` around a point lies within an active shield
    /// with energy left (distance strictly less than `radius - range`).
    pub(in crate::fight) fn holds_circle(
        &self,
        (x_q32, y_q32, z_q32): (i64, i64, i64),
        range_q32: i64,
    ) -> bool {
        self.active
            && self.energy > 0
            && fpoint_less_than(
                native_q32_magnitude_3d(
                    x_q32.saturating_sub(self.x_q32),
                    y_q32,
                    z_q32.saturating_sub(self.z_q32),
                ),
                self.radius_q32.saturating_sub(range_q32),
            )
    }
}

impl Simulation {
    /// Moves a converted owner's carried shield between active group lists
    /// while keeping its creating team unchanged.
    pub(in crate::fight) fn shields_change_side(&mut self, actor_id: u64) {
        let Some(index) = self.shield.standing.iter().position(|shield| {
            shield.owner == Some(actor_id)
                && shield.active
                && shield.source_kind == ShieldSourceKind::OwnerAdvanced
        }) else {
            return;
        };
        let mut shield = self.shield.standing.remove(index);
        shield.group = self.actors[&actor_id].placement.team;
        let after = self
            .shield
            .standing
            .iter()
            .rposition(|standing| standing.group <= shield.group)
            .map_or(0, |index| index + 1);
        self.shield.standing.insert(after, shield);
    }

    /// The shields a unit carries stand where it stands: each is moved with
    /// it, as its owner's position is set.
    pub(in crate::fight) fn follow_owner(&mut self, actor_id: u64) {
        let Some(actor) = self.actors.get(&actor_id) else {
            return;
        };
        let (x_q32, z_q32) = (actor.x_q32, actor.z_q32);
        for shield in &mut self.shield.standing {
            if shield.owner == Some(actor_id) {
                shield.x_q32 = x_q32;
                shield.z_q32 = z_q32;
            }
        }
    }

    /// Disables or re-enables a unit's personal shield: disabling records its
    /// rounded Q32.32 energy ratio without changing stored energy; enabling
    /// restores that truncated share of maximum energy.
    pub(in crate::fight) fn switch_energy_shield(&mut self, actor_id: u64, on: bool) {
        let actor = self
            .actors
            .get_mut(&actor_id)
            .expect("actor identity is stable");
        let Some(shield) = actor.shield.as_mut() else {
            return;
        };
        shield.enabled = on;
        if shield.maximum <= 0 {
            return;
        }
        let maximum = i128::from(shield.maximum);
        if on {
            shield.energy = i64::try_from((maximum * i128::from(shield.record_rate_q32)) >> 32)
                .expect("a share of the maximum fits");
        } else {
            shield.record_rate_q32 =
                i64::try_from(((i128::from(shield.energy) << 32) + maximum / 2) / maximum)
                    .expect("a share of the maximum fits");
        }
    }

    /// Disables or re-enables a unit's carried energy shield.
    ///
    /// When switched off, an available shield (active, enabled, and holding
    /// energy) records its energy, clears it to zero, and leaves its side's
    /// active shields. When switched on, a disabled shield restores its
    /// recorded energy and, while its owner lives, rejoins the end of its
    /// side's active shields without refilling.
    pub(in crate::fight) fn switch_carried_shield(&mut self, actor_id: u64, on: bool) {
        let alive = self.actors.get(&actor_id).is_some_and(Actor::alive);
        let Some(index) = self
            .shield
            .standing
            .iter()
            .position(|shield| shield.owner == Some(actor_id))
        else {
            return;
        };
        let shield = &mut self.shield.standing[index];
        if !on {
            if !(shield.active && shield.enabled && shield.energy > 0) {
                return;
            }
            shield.enabled = false;
            shield.energy_record = shield.energy;
            self.deactivate_carried_shield(actor_id);
            return;
        }
        if shield.enabled {
            return;
        }
        shield.enabled = true;
        shield.energy = shield.energy_record;
        if !alive {
            return;
        }
        shield.active = true;
        shield.group = self.actors[&actor_id].placement.team;
        let shield = self.shield.standing.remove(index);
        let after = self
            .shield
            .standing
            .iter()
            .rposition(|standing| standing.group <= shield.group)
            .map_or(0, |index| index + 1);
        self.shield.standing.insert(after, shield);
    }

    /// Clears a carried shield's energy and removes it from its side's active
    /// shield list.
    pub(in crate::fight) fn deactivate_carried_shield(&mut self, actor_id: u64) {
        if let Some(shield) = self
            .shield
            .standing
            .iter_mut()
            .find(|shield| shield.owner == Some(actor_id))
        {
            shield.active = false;
            shield.energy = 0;
        }
    }

    /// Activates and refills a carried shield when its unit's effects activate
    /// (for example on flank arrival), appending it to the side's active list.
    /// Does not test EMP directly; newly activated technologies are disabled
    /// afterward during effect refresh, preserving the full recorded energy.
    pub(in crate::fight) fn activate_carried_shield(&mut self, actor_id: u64) {
        let Some(index) = self
            .shield
            .standing
            .iter()
            .position(|shield| shield.owner == Some(actor_id) && !shield.active)
        else {
            return;
        };
        let mut shield = self.shield.standing.remove(index);
        shield.active = true;
        shield.group = self.actors[&actor_id].placement.team;
        shield.energy = shield.max_energy;
        let after = self
            .shield
            .standing
            .iter()
            .rposition(|standing| standing.group <= shield.group)
            .map_or(0, |index| index + 1);
        self.shield.standing.insert(after, shield);
    }

    /// Advances carried-shield recovery timers: while holding energy, pushes
    /// `recover_due_tick` to `step + recover_ticks`; once depleted, reactivates
    /// at full energy when `step >= recover_due_tick` and the owner's
    /// technologies are enabled.
    pub(in crate::fight) fn step_carried_shield_recovery(&mut self, step: u64) {
        let mut reactivate = Vec::new();
        for shield in &mut self.shield.standing {
            let Some(owner) = shield.owner else {
                continue;
            };
            if shield.recover_ticks == 0 || !shield.enabled {
                continue;
            }
            let Some(actor) = self.actors.get(&owner) else {
                continue;
            };
            if !actor.alive() || actor.travelling {
                continue;
            }
            let interval = u64::from(shield.recover_ticks);
            if shield.energy > 0 {
                shield.recover_due_tick = Some(step.saturating_add(interval));
            } else if step >= shield.recover_due_tick.unwrap_or(0) && !actor.technology_disabled() {
                shield.recover_due_tick = Some(step.saturating_add(interval));
                reactivate.push(owner);
            }
        }
        for owner in reactivate {
            self.activate_carried_shield(owner);
        }
    }

    /// Every standing shield as the snapshot holds it.
    pub(in crate::fight) fn shield_states(&self) -> Vec<ShieldState> {
        let mut order = BTreeMap::<u32, u32>::new();
        self.shield
            .standing
            .iter()
            .map(|shield| {
                let active_order = order.entry(shield.group).or_insert(0);
                let state = ShieldState {
                    shield_id: self.shield.recorded_id(shield.id),
                    controller: shield.owner.map(|_| mechcore_mcfr::ShieldControllerState {
                        enabled: shield.enabled,
                        recover_due_tick: shield.recover_due_tick.map(|due| {
                            u32::try_from(due + 1).expect("shield recovery fits the fight clock")
                        }),
                        energy_record: i32::try_from(shield.energy_record)
                            .expect("shield energy fits i32"),
                    }),
                    team_id: shield.team,
                    source_kind: shield.source_kind,
                    owner: shield
                        .owner
                        .map(|owner| ObjectRef::new(ObjectKind::Unit, owner)),
                    position: QVec3 {
                        x: shield.x_q32,
                        y: 0,
                        z: shield.z_q32,
                    },
                    radius: shield.radius_q32,
                    energy: GaugeI32 {
                        current: i32::try_from(shield.energy).expect("shield energy fits i32"),
                        maximum: i32::try_from(shield.max_energy).expect("shield energy fits i32"),
                    },
                    // A spawned temporary shield ends with the round; any
                    // other resets to full next round.
                    round_policy: if shield.source_kind == ShieldSourceKind::SpawnedTemporary {
                        ShieldRoundPolicy::DestroyAtRoundEnd
                    } else {
                        ShieldRoundPolicy::ResetToMax
                    },
                    active: shield.active,
                    active_order: shield.active.then_some(*active_order),
                };
                if shield.active {
                    *active_order += 1;
                }
                state
            })
            .collect()
    }

    /// A Shield Airdrop that lands, where it lands, in space units.
    pub(in crate::fight) fn drop_shield(
        &mut self,
        team: u32,
        skill_id: u64,
        x: i64,
        z: i64,
        radius_q32: i64,
        energy: i64,
    ) {
        self.create_shield(
            (
                team,
                ShieldSourceKind::CommanderSkill,
                ObjectRef::new(ObjectKind::BattleSkill, skill_id),
            ),
            space_to_q32(x),
            space_to_q32(z),
            radius_q32,
            energy,
        );
    }

    /// Spawns a new unowned active shield at full energy (for airdrops or
    /// unit-spawned barriers), appending it to its side's active shields with
    /// the next sequential identity.
    pub(in crate::fight) fn create_shield(
        &mut self,
        (team, source_kind, source): (u32, ShieldSourceKind, ObjectRef),
        x_q32: i64,
        z_q32: i64,
        radius_q32: i64,
        energy: i64,
    ) {
        let id = self.shield.next_id;
        self.shield.next_id += 1;
        let origin = match source_kind {
            ShieldSourceKind::CommanderSkill => mechcore_mcfr::ShieldOrigin::CommanderSkill {
                skill_id: Some(source.id),
                layout_ordinal: None,
            },
            ShieldSourceKind::SpawnedTemporary => {
                mechcore_mcfr::ShieldOrigin::SpawnedTemporary { owner: source }
            }
            _ => unreachable!("only skills and units create a new shield during combat"),
        };
        self.manifest.shields.push(mechcore_mcfr::ShieldIdentity {
            initial_max_energy: None,
            shield_id: id,
            team_id: team,
            source: origin,
        });
        let shield = EnergyShield {
            origin,
            deployment_index: None,
            id,
            team,
            group: team,
            x_q32,
            z_q32,
            radius_q32,
            energy,
            max_energy: energy,
            source_kind,
            owner: None,
            active: true,
            enabled: true,
            energy_record: 0,
            recover_ticks: 0,
            recover_due_tick: None,
        };
        self.shield.created.push(event(
            Some(shield.object_ref()),
            Some(source),
            Some(team),
            None,
            EventPayload::ShieldCreated {
                team_id: team,
                source_kind,
                position: QVec3 {
                    x: shield.x_q32,
                    y: 0,
                    z: shield.z_q32,
                },
            },
        ));
        let after = self
            .shield
            .standing
            .iter()
            .rposition(|standing| standing.group <= team)
            .map_or(0, |index| index + 1);
        self.shield.standing.insert(after, shield);
    }

    /// Every shield of the other side that holds the point, a projectile's
    /// `inEnergyShields` as it is made.
    pub(in crate::fight) fn enemy_shields_at(
        &self,
        team: u32,
        x_q32: i64,
        y_q32: i64,
        z_q32: i64,
    ) -> Vec<u64> {
        self.shield
            .standing
            .iter()
            .filter(|shield| shield.group != team && shield.contains(x_q32, y_q32, z_q32))
            .map(|shield| shield.id)
            .collect()
    }

    /// Returns the first active shield of the actor's side containing its
    /// centre (applies to towers as well as units).
    pub(in crate::fight) fn shield_around(&self, target: FightActorRef) -> Option<u64> {
        let team = self.fight_actor(target)?.team;
        let (x_q32, y_q32, z_q32) = self.position_3d(target)?;
        self.shield
            .standing
            .iter()
            .find(|shield| shield.group == team && shield.contains(x_q32, y_q32, z_q32))
            .map(|shield| shield.id)
    }

    /// Returns the shield's world position (the owner's transform when
    /// carried, or the placed shield's fixed position); the spherical coverage
    /// radius is stored separately.
    pub(in crate::fight) fn shield_transform(&self, shield_id: u64) -> Option<(i64, i64, i64)> {
        let shield = self
            .shield
            .standing
            .iter()
            .find(|shield| shield.id == shield_id)?;
        if let Some(owner) = shield.owner {
            let actor = self.fight_actor(FightActorRef::Unit(owner))?;
            Some((actor.x_q32, actor.z_q32, actor.radius))
        } else {
            Some((shield.x_q32, shield.z_q32, 0))
        }
    }

    pub(in crate::fight) fn shield_holds(&self, shield_id: u64, actor: FightActorRef) -> bool {
        let (Some(shield), Some((x_q32, y_q32, z_q32))) = (
            self.shield
                .standing
                .iter()
                .find(|shield| shield.id == shield_id),
            self.position_3d(actor),
        ) else {
            return false;
        };
        shield.contains(x_q32, y_q32, z_q32)
    }

    /// Applies damage to a shield up to its remaining energy, destroying an
    /// unowned shield or deactivating a carried shield when emptied, and
    /// returns the amount absorbed.
    pub(in crate::fight) fn hit_shield(
        &mut self,
        shield_id: u64,
        hit: &DamageHit,
        events: &mut Vec<Event>,
    ) -> Result<i64> {
        let index = self
            .shield
            .standing
            .iter()
            .position(|shield| shield.id == shield_id)
            .ok_or_else(|| Error::new("a hit shield is absent"))?;
        let shield = &mut self.shield.standing[index];
        // `CalculateHitEnergyShieldDamage`: what the hit deals a shield.
        let taken = hit
            .shield_damage
            .unwrap_or(hit.amount)
            .min(shield.energy)
            .max(0);
        shield.energy -= taken;
        // A hit that takes nothing records nothing, as a unit's does: a
        // Disintegration wave strikes a shield every firing for none.
        if taken > 0 {
            events.push(event(
                hit.projectile,
                hit.recorded_source(),
                Some(hit.source_team),
                Some(shield.object_ref()),
                EventPayload::Damage {
                    amount: i32::try_from(taken).map_err(|_| Error::new("damage exceeds i32"))?,
                    skill_slot: hit.skill_slot,
                },
            ));
        }
        if shield.energy <= 0 && shield.owner.is_some() {
            // Deactivate the carried shield rather than destroying it.
            shield.active = false;
        } else if shield.energy <= 0 {
            let shield = self.shield.standing.remove(index);
            // A starting shield lost on tick one and an airdrop lost on
            // landing never have an energy gauge in the recording.
            if matches!(
                shield.source_kind,
                ShieldSourceKind::CommanderSkill | ShieldSourceKind::Contraption
            ) && (self.step_now == 0
                || self
                    .shield
                    .created
                    .iter()
                    .any(|e| e.subject == Some(shield.object_ref())))
            {
                let index = usize::try_from(shield.id - 1).expect("shield index");
                self.manifest.shields[index].initial_max_energy =
                    Some(i32::try_from(shield.max_energy).expect("shield energy fits i32"));
            }
            self.shield.broken.push(shield.clone());
            self.shield.destroyed.push(event(
                Some(shield.object_ref()),
                hit.recorded_source(),
                Some(hit.source_team),
                None,
                EventPayload::ShieldDestroyed {
                    position: QVec3 {
                        x: shield.x_q32,
                        y: 0,
                        z: shield.z_q32,
                    },
                    reason: ShieldDestroyedReason::EnergyDepleted,
                },
            ));
        }
        Ok(taken)
    }

    /// The shield a projectile flies into: none for a shot that crosses
    /// shields, and otherwise the first enemy shield that holds it now and
    /// did not as it was made. A missile's shot crosses none.
    pub(in crate::fight) fn absorbing_shield(&self, projectile: &Projectile) -> Option<u64> {
        if let Shooter::Actor(owner) = projectile.shooter
            && self
                .attacker(owner)
                .is_some_and(|attacker| attacker.attack.crosses_shields)
        {
            return None;
        }
        self.shield
            .standing
            .iter()
            .find(|shield| {
                shield.group != projectile.team
                    && !projectile.spawn_shields.contains(&shield.id)
                    && shield.contains(projectile.x_q32, projectile.y_q32, projectile.z_q32)
            })
            .map(|shield| shield.id)
    }

    /// 3D world position in Q32.32 metres: a unit's centre at its height, or a
    /// building's on the ground.
    pub(in crate::fight) fn position_3d(&self, object: FightActorRef) -> Option<(i64, i64, i64)> {
        let view = self.fight_actor(object)?;
        Some((view.x_q32, self.target_height_q32(object), view.z_q32))
    }

    /// Returns the nearest active shield covering `target` whose surface, seen
    /// from `owner`, falls within the calling skill's minimum and maximum
    /// reach (including `extra_shield_attack_range`). Both bounds belong to
    /// the calling skill.
    pub(in crate::fight) fn target_energy_shield(
        &self,
        attacker: &super::attacker::Attacker<'_>,
        target: FightActorRef,
        range: i64,
    ) -> Option<u64> {
        let owner = attacker.owner;
        // Applies to any fight actor, including towers covered by a shield.
        let target_actor = self.fight_actor(target)?;
        let (owner_x, owner_y, owner_z) = self.position_3d(owner)?;
        let (target_x, target_y, target_z) = self.position_3d(target)?;
        let mut best: Option<(u64, i64)> = None;
        for shield in self
            .shield
            .standing
            .iter()
            .filter(|shield| shield.group == target_actor.team)
        {
            if !shield.contains(target_x, target_y, target_z) {
                continue;
            }
            let distance = native_q32_magnitude_3d(
                shield.x_q32.saturating_sub(owner_x),
                owner_y,
                shield.z_q32.saturating_sub(owner_z),
            );
            match best {
                None => {
                    let gap = distance
                        .saturating_sub(space_to_q32(attacker.radius))
                        .saturating_sub(shield.radius_q32)
                        .saturating_sub(space_to_q32(target_actor.radius))
                        .max(0);
                    if gap >= space_to_q32(attacker.min_range) && gap <= space_to_q32(range) {
                        best = Some((shield.id, distance));
                    }
                }
                Some((_, nearest)) if distance < nearest => best = Some((shield.id, distance)),
                Some(_) => {}
            }
        }
        best.map(|(shield, _)| shield)
    }

    /// Returns the shield a skill targets in place of its locked actor, unless
    /// its hits bypass shields or the owner stands inside that shield.
    pub(in crate::fight) fn search_target_shield(
        &self,
        owner: FightActorRef,
        target: FightActorRef,
    ) -> Option<u64> {
        let range = self.attacker(owner)?.shield_range();
        self.search_target_shield_in(SkillRef::main(owner), target, range)
    }

    /// The same for a skill of the given range: a grouped unit's slot reaches
    /// further than its core, and asks with its own.
    pub(in crate::fight) fn search_target_shield_in(
        &self,
        skill_ref: SkillRef,
        target: FightActorRef,
        range: i64,
    ) -> Option<u64> {
        let attacker = self.skill_attacker(skill_ref)?;
        if attacker.attack.crosses_shields {
            return None;
        }
        let shield = self.target_energy_shield(&attacker, target, range)?;
        (!self.shield_holds(shield, skill_ref.owner)).then_some(shield)
    }

    /// `GetAttackPositionOnEnergyShield`: the point of a shield's surface on
    /// the way from the lock, or its centre without a lock, towards the owner,
    /// half a metre out.
    pub(in crate::fight) fn shield_attack_point(
        &self,
        shield_id: u64,
        skill_ref: SkillRef,
        target: Option<FightActorRef>,
    ) -> Option<(i64, i64)> {
        let center = self
            .shield
            .standing
            .iter()
            .chain(&self.shield.broken)
            .find(|shield| shield.id == shield_id)
            .map(|shield| (shield.x_q32, 0, shield.z_q32));
        // A cooling skill retains its shield after StopAttack drops its
        // lock. The range checker then intersects from the shield's centre
        // towards the owner, rather than treating it as no attack target.
        let inside = match target {
            Some(target) => self.position_3d(target)?,
            None => center?,
        };
        // A sweep measures range to whichever of the shield's centre or the
        // locked actor is nearer in 3D, falling back to the lock once the
        // shield is gone while the sweep continues.
        if self.skill(skill_ref).kind == SkillKind::Sweep {
            let outside = self.position_3d(skill_ref.owner)?;
            let (x, _, z) = match center {
                Some(center)
                    if magnitude(sub(center, outside)) <= magnitude(sub(inside, outside)) =>
                {
                    center
                }
                _ => inside,
            };
            return Some((x, z));
        }
        // A broken shield remains the skill's shield target until the skill's
        // next target check.
        center?;
        let outside = self.position_3d(skill_ref.owner)?;
        let (x, _, z) = self.shield_entry_point(shield_id, inside, outside);
        Some((x, z))
    }

    /// Returns the active shield (of either side) entered by a falling
    /// sub-effect whose surface its previous point was nearest, together with
    /// the surface entry point.
    pub(in crate::fight) fn falling_into_shield(
        &self,
        now: (i64, i64, i64),
        last: (i64, i64, i64),
    ) -> Option<(u64, (i64, i64, i64))> {
        let shield = self
            .shield
            .standing
            .iter()
            .filter(|shield| shield.contains(now.0, now.1, now.2))
            .min_by_key(|shield| {
                magnitude(sub(last, (shield.x_q32, 0, shield.z_q32)))
                    .saturating_sub(shield.radius_q32)
            })?;
        Some((
            shield.id,
            point_on_circle(
                (shield.x_q32, 0, shield.z_q32),
                shield.radius_q32,
                now,
                last,
                HALF_METRE,
            ),
        ))
    }

    /// Computes where the ray from a point inside a shield towards one outside
    /// exits the sphere, offset half a metre beyond its surface.
    pub(in crate::fight) fn shield_entry_point(
        &self,
        shield_id: u64,
        inside: (i64, i64, i64),
        outside: (i64, i64, i64),
    ) -> (i64, i64, i64) {
        let Some(shield) = self
            .shield
            .standing
            .iter()
            .chain(&self.shield.broken)
            .find(|shield| shield.id == shield_id)
        else {
            return inside;
        };
        point_on_circle(
            (shield.x_q32, 0, shield.z_q32),
            shield.radius_q32,
            inside,
            outside,
            HALF_METRE,
        )
    }
}

/// Half a metre in Q32.32, used as the standard shield surface offset.
const HALF_METRE: i64 = 0x8000_0000;
/// 180 degrees in Q32.32.
const ANGLE_180: i64 = 180 << 32;
/// Degree/radian Q32.32 conversion constants.
const DEG_TO_RAD: i64 = 0x0477_D1A9;
const RAD_TO_DEG: i64 = 0x39_4BB8_34C8;
/// Normalization epsilon (`1e-5`) and angle-comparison epsilon (`1e-9`) in Q32.32.
const NORMALIZE_EPSILON: i64 = 0xA7C5;
const ANGLE_EPSILON: i64 = 4;

pub(in crate::fight) type Vector = (i64, i64, i64);

const fn sub(left: Vector, right: Vector) -> Vector {
    (
        left.0.wrapping_sub(right.0),
        left.1.wrapping_sub(right.1),
        left.2.wrapping_sub(right.2),
    )
}

const fn add(left: Vector, right: Vector) -> Vector {
    (
        left.0.wrapping_add(right.0),
        left.1.wrapping_add(right.1),
        left.2.wrapping_add(right.2),
    )
}

pub(in crate::fight) fn scale(vector: Vector, factor: i64) -> Vector {
    (
        q32_raw_mul(vector.0, factor),
        q32_raw_mul(vector.1, factor),
        q32_raw_mul(vector.2, factor),
    )
}

/// Squared magnitude in Q32.32: `(y² + x²) + z²`.
fn square_magnitude(vector: Vector) -> i64 {
    q32_raw_mul(vector.1, vector.1)
        .wrapping_add(q32_raw_mul(vector.0, vector.0))
        .wrapping_add(q32_raw_mul(vector.2, vector.2))
}

fn magnitude(vector: Vector) -> i64 {
    native_q32_magnitude_3d(vector.0, vector.1, vector.2)
}

/// Returns the normalized 3D Q32.32 vector, or zero below `NORMALIZE_EPSILON`.
pub(in crate::fight) fn normalized(vector: Vector) -> Vector {
    let length = magnitude(vector);
    if length < NORMALIZE_EPSILON {
        return (0, 0, 0);
    }
    scale(vector, q32_div(Q32_ONE, length))
}

/// Angle between two 3D vectors in Q32.32 degrees.
fn angle(from: Vector, to: Vector) -> i64 {
    q32_raw_mul(angle_rad(from, to), RAD_TO_DEG)
}

/// Angle between two 3D vectors in Q32.32 radians, shared by shield and
/// building intersections.
pub(in crate::fight) fn angle_rad(from: Vector, to: Vector) -> i64 {
    let (first, second) = (square_magnitude(from), square_magnitude(to));
    let denominator = if first.wrapping_add(second) < 0x1_6A09_0000_0001 {
        q32_sqrt(q32_raw_mul(first, second))
    } else {
        q32_raw_mul(q32_sqrt(first), q32_sqrt(second))
    };
    if denominator <= ANGLE_EPSILON {
        return 0;
    }
    let dot = q32_raw_mul(from.1, to.1)
        .wrapping_add(q32_raw_mul(from.0, to.0))
        .wrapping_add(q32_raw_mul(from.2, to.2));
    let cosine = q32_div(dot, denominator).clamp(-Q32_ONE, Q32_ONE);
    q32_acos(cosine)
}

/// Clamps a 3D vector to `length`; `None` leaves the vector unchanged.
fn clamp_magnitude(vector: Vector, length: Option<i64>) -> Vector {
    let Some(length) = length else {
        return vector;
    };
    let square = square_magnitude(vector);
    if !fpoint_greater_than(square, q32_raw_mul(length, length)) {
        return vector;
    }
    let inverse = q32_div(Q32_ONE, q32_sqrt(square));
    scale(scale(vector, inverse), length)
}

/// Projects from `inside` towards `outside` to `offset` beyond the sphere
/// surface, capping step iteration at 100 steps for short segments.
fn point_on_circle(
    center: Vector,
    radius: i64,
    inside: Vector,
    outside: Vector,
    offset: i64,
) -> Vector {
    let to_center = sub(center, inside);
    let way = sub(outside, inside);
    let distance = magnitude(to_center);
    if fpoint_less_or_equal(distance, 0) {
        return add(center, scale(normalized(way), offset.wrapping_add(radius)));
    }
    let theta = angle(to_center, way);
    if fpoint_less_than(theta, ANGLE_180) {
        let sine = q32_sin(q32_raw_mul(theta, DEG_TO_RAD));
        let across = q32_raw_mul(sine, distance);
        let length = q32_asin(q32_div(across, radius)).map(|chord| {
            let chord = q32_raw_mul(q32_raw_mul(chord, RAD_TO_DEG), DEG_TO_RAD);
            let along = q32_raw_mul(q32_cos(q32_raw_mul(theta, DEG_TO_RAD)), distance);
            along
                .wrapping_add(q32_raw_mul(radius, q32_cos(chord)))
                .wrapping_add(offset)
        });
        return add(inside, clamp_magnitude(scale(way, 100 << 32), length));
    }
    add(
        center,
        clamp_magnitude(
            scale(sub(outside, center), 100 << 32),
            Some(offset.wrapping_add(radius)),
        ),
    )
}
