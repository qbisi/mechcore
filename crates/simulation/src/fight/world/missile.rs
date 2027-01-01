//! Sentry missile contraption runtime side-table (`MissileSystem`).
//!
//! Armed sentry missiles persist across ticks without RVO or targeting presence
//! until an enemy unit (visibility below stealth) or non-tower targetable
//! deployed structure enters `trigger_range`, at which point they launch an
//! ownerless interceptable projectile from 60 m altitude and are consumed.

use std::collections::BTreeMap;

use mechcore_frame::{Event, EventPayload, MissileIdentity, ObjectKind, Visibility};

use super::{
    FightActorRef, Projectile, ProjectileOwner, Reach, Simulation, building_alive, building_radius,
    event,
    math::{fpoint_less_than, native_q32_magnitude, q32_to_space_rounded, space_to_q32},
    unit_height,
};
use crate::{
    Result,
    layout::{CompiledContraptionBuff, CompiledMissileContraption},
    rules::UnitDomain,
};

/// Altitude above placement `(x, z)` from which a sentry missile launches, in
/// space units (60 m).
pub(in crate::fight) const MISSILE_LAUNCH_HEIGHT: i64 = 60_000;

/// Collision strength used by sentry missile projectiles against neutral map
/// crystals (matches the default `ModPack` `projectile_strength`).
pub(in crate::fight) const MISSILE_PROJECTILE_STRENGTH: i32 = 3;

/// Impact payload carried inside [`ProjectileOwner::Missile`].
#[derive(Debug, Clone)]
pub(in crate::fight) struct MissilePayload {
    pub(in crate::fight) damage: i64,
    pub(in crate::fight) splash_radius: i64,
    pub(in crate::fight) buff: Option<CompiledContraptionBuff>,
}

#[derive(Debug, Clone)]
struct ArmedMissile {
    contraption_index: i32,
    x: i64,
    z: i64,
    x_q32: i64,
    z_q32: i64,
    damage: i64,
    max_life: i64,
    trigger_range_q32: i64,
    splash_radius: i64,
    speed: i64,
    interceptible: bool,
    buff: Option<CompiledContraptionBuff>,
    triggered: bool,
}

/// Side-table managing armed sentry missile contraptions across both sides.
#[derive(Debug, Default)]
pub(in crate::fight) struct MissileSystem {
    /// Armed missiles per team in layout deployment order (scanned in reverse).
    teams: BTreeMap<u32, Vec<ArmedMissile>>,
}

impl MissileSystem {
    /// Seeds armed sentry missiles from compiled layout contraptions.
    pub(in crate::fight) fn enter(missiles: &[CompiledMissileContraption]) -> Self {
        let mut system = Self::default();
        for missile in missiles {
            system
                .teams
                .entry(missile.team)
                .or_default()
                .push(ArmedMissile {
                    contraption_index: missile.contraption_index,
                    x: missile.x,
                    z: missile.z,
                    x_q32: missile.x_q32,
                    z_q32: missile.z_q32,
                    damage: missile.damage,
                    max_life: missile.max_life,
                    trigger_range_q32: missile.trigger_range_q32,
                    splash_radius: missile.splash_radius,
                    speed: missile.speed,
                    interceptible: missile.interceptible,
                    buff: missile.buff.clone(),
                    triggered: false,
                });
        }
        system
    }

    /// Returns untriggered missile contraption indices retained by `team`.
    pub(in crate::fight) fn retained_indices(&self, team: u32) -> Vec<i32> {
        self.teams
            .get(&team)
            .map(|list| {
                list.iter()
                    .filter(|missile| !missile.triggered)
                    .map(|missile| missile.contraption_index)
                    .collect()
            })
            .unwrap_or_default()
    }

    #[inline]
    pub(in crate::fight) fn is_empty(&self) -> bool {
        self.teams.is_empty()
    }
}

impl Simulation {
    /// Scans armed sentry missiles per team ascending (`0` then `1`) in reverse
    /// placement order and launches ownerless projectiles when an eligible enemy
    /// target is strictly within `trigger_range`.
    pub(in crate::fight) fn step_missiles(&mut self, events: &mut Vec<Event>) -> Result<()> {
        if self.missiles.is_empty() {
            return Ok(());
        }
        let teams: Vec<u32> = self.missiles.teams.keys().copied().collect();
        for team in teams {
            let count = self.missiles.teams.get(&team).map_or(0, Vec::len);
            for idx in (0..count).rev() {
                let (triggered, x_q32, z_q32, trigger_range_q32) = {
                    let missile = &self.missiles.teams[&team][idx];
                    (
                        missile.triggered,
                        missile.x_q32,
                        missile.z_q32,
                        missile.trigger_range_q32,
                    )
                };
                if triggered {
                    continue;
                }
                let Some(target) = self.find_missile_target(team, x_q32, z_q32, trigger_range_q32)
                else {
                    continue;
                };
                let launched = {
                    let missile =
                        &mut self.missiles.teams.get_mut(&team).expect("team exists")[idx];
                    missile.triggered = true;
                    missile.clone()
                };
                self.launch_sentry_missile(team, &launched, target, events)?;
            }
        }
        Ok(())
    }

    /// Finds the nearest enemy air/ground unit (visibility below stealth,
    /// without rechecking same-tick queued liveness) or targetable non-tower
    /// deployed building strictly within `trigger_range_q32`.
    pub(in crate::fight) fn find_missile_target(
        &self,
        team: u32,
        x_q32: i64,
        z_q32: i64,
        trigger_range_q32: i64,
    ) -> Option<FightActorRef> {
        let enemy_team = team ^ 1;
        let tree = self.target_quadtrees.get(&enemy_team)?;
        let query_width = trigger_range_q32.saturating_mul(2);
        let mut best: Option<(i64, FightActorRef)> = None;
        tree.query_square_visit(x_q32, z_q32, query_width, &mut |candidate| {
            let (cand_x_q32, cand_z_q32, cand_radius_q32) = match candidate {
                FightActorRef::Unit(uid) => {
                    let Some(actor) = self.actors.get(&uid) else {
                        return;
                    };
                    if !matches!(actor.visibility, Visibility::Normal | Visibility::Disappear) {
                        return;
                    }
                    (
                        actor.x_q32,
                        actor.z_q32,
                        space_to_q32(actor.rules.collision_radius()),
                    )
                }
                FightActorRef::Building(bid) => {
                    if self.is_tower(candidate) {
                        return;
                    }
                    let Some(building) = self
                        .buildings
                        .iter()
                        .find(|b| b.building_id == bid && building_alive(b) && b.targetable)
                    else {
                        return;
                    };
                    (
                        building.position.x,
                        building.position.z,
                        building.bounds_width / 2,
                    )
                }
            };
            let edge_dist = native_q32_magnitude(
                cand_x_q32.saturating_sub(x_q32),
                cand_z_q32.saturating_sub(z_q32),
            )
            .saturating_sub(cand_radius_q32);
            if !fpoint_less_than(edge_dist, trigger_range_q32) {
                return;
            }
            if best.is_none_or(|(best_dist, _)| fpoint_less_than(edge_dist, best_dist)) {
                best = Some((edge_dist, candidate));
            }
        });
        best.map(|(_, target)| target)
    }

    fn launch_sentry_missile(
        &mut self,
        team: u32,
        missile: &ArmedMissile,
        target: FightActorRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let projectile_id = self.ids.objects.allocate_object(ObjectKind::Projectile)?.id;
        let launch = MissileIdentity {
            contraption_index: missile.contraption_index,
            projectile_id,
            team_id: team,
        };
        if let Some(annotations) = &mut self.tick_annotations {
            annotations.missile_launches.push(launch);
        }
        self.manifest.missiles.push(launch);
        let (target_x_q32, target_y, target_z_q32, target_radius, target_domain) = match target {
            FightActorRef::Unit(uid) => {
                let actor = &self.actors[&uid];
                (
                    actor.x_q32,
                    unit_height(actor.domain),
                    actor.z_q32,
                    actor.rules.collision_radius(),
                    actor.domain,
                )
            }
            FightActorRef::Building(bid) => {
                let building = self
                    .buildings
                    .iter()
                    .find(|b| b.building_id == bid)
                    .expect("missile building target exists");
                (
                    building.position.x,
                    0,
                    building.position.z,
                    building_radius(building),
                    UnitDomain::Ground,
                )
            }
        };
        let spawn_y_q32 = space_to_q32(MISSILE_LAUNCH_HEIGHT);
        let spawn_containing_shields =
            self.shields
                .enemy_shields_containing(team, missile.x_q32, spawn_y_q32, missile.z_q32);
        let mut projectile = Projectile {
            hit_buildings: Vec::new(),
            id: projectile_id,
            team,
            owner: ProjectileOwner::Missile(MissilePayload {
                damage: missile.damage,
                splash_radius: missile.splash_radius,
                buff: missile.buff.clone(),
            }),
            target_kind: target.kind(),
            target: target.id(),
            target_reach: Reach::Domain(target_domain),
            targetless: false,
            x: missile.x,
            y: MISSILE_LAUNCH_HEIGHT,
            z: missile.z,
            x_q32: missile.x_q32,
            y_q32: spawn_y_q32,
            z_q32: missile.z_q32,
            cached_target_x: q32_to_space_rounded(target_x_q32),
            cached_target_y: target_y,
            cached_target_z: q32_to_space_rounded(target_z_q32),
            cached_target_x_q32: target_x_q32,
            cached_target_y_q32: space_to_q32(target_y),
            cached_target_z_q32: target_z_q32,
            cached_target_radius: target_radius,
            speed: missile.speed,
            life: missile.max_life,
            max_life: missile.max_life,
            interceptible: missile.interceptible,
            lock_target: true,
            offset_x_q32: 0,
            offset_z_q32: 0,
            climb_to_q32: None,
            move_range_q32: missile
                .trigger_range_q32
                .saturating_add(space_to_q32(target_radius)),
            spawn_containing_shields,
            last_step_q32: (0, 0, 0),
        };
        self.generate_projectile_buildings(&mut projectile);
        let projectile_ref = projectile.object_ref();
        events.push(event(
            Some(projectile_ref),
            None,
            None,
            Some(target.object_ref()),
            EventPayload::ProjectileReleased {
                skill_slot: None,
                weapon_index: None,
            },
        ));
        self.projectiles.push(projectile);
        Ok(())
    }
}
