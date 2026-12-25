//! Triggered land-mine missile system.
//!
//! A mine waits at its placed coordinates and fires once. It is neither
//! targetable nor part of unit locomotion. Mines update before core unit
//! combat each tick: each mine scans for the nearest enemy unit (either domain)
//! or non-tower building whose edge lies strictly within its 2D trigger range,
//! ignoring stealth/hidden actors. Once triggered, the mine launches a homing
//! projectile from `MINE_FLY_HEIGHT` above its position and is consumed. The
//! projectile deals its configured damage and splash and applies its buff to
//! every surviving unit it strikes.

use super::*;
use crate::data::{Entry, Index};

/// Launch altitude for triggered mine projectiles: 60 metres in space units.
const MINE_FLY_HEIGHT: i64 = 60_000;

/// Overlay source key tagging buffs applied by mine projectiles.
const MISSILE_SOURCE: &str = "BuffSystem.LandMine";

/// One armed mine waiting on the battlefield.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Mine {
    pub(in crate::fight) deployment_index: i32,
    team: u32,
    x: i64,
    z: i64,
    x_q32: i64,
    z_q32: i64,
    trigger_range_q32: i64,
    shot: MissileShot,
}

impl Mine {
    pub(in crate::fight) const fn team(&self) -> u32 {
        self.team
    }

    pub(in crate::fight) fn new(placed: &MissileMine) -> Self {
        Self {
            team: placed.team,
            deployment_index: placed.deployment_index,
            x: placed.x,
            z: placed.z,
            x_q32: space_to_q32(placed.x),
            z_q32: space_to_q32(placed.z),
            trigger_range_q32: placed.trigger_range_q32,
            shot: placed.shot.clone(),
        }
    }
}

impl Simulation {
    /// Steps all armed mines per team in reverse placement order, firing each
    /// mine at most once when a valid enemy enters trigger range.
    pub(in crate::fight) fn step_mines(&mut self, events: &mut Vec<Event>) -> Result<()> {
        let teams = self
            .mines
            .iter()
            .map(Mine::team)
            .collect::<std::collections::BTreeSet<_>>();
        for team in teams {
            let mut index = self.mines.len();
            while index > 0 {
                index -= 1;
                if self.mines[index].team != team {
                    continue;
                }
                if let Some(target) = self.nearest_mine_target(&self.mines[index]) {
                    let mine = self.mines.remove(index);
                    self.fire_mine(&mine, target, events)?;
                }
            }
        }
        Ok(())
    }

    /// Finds the nearest enemy unit or non-tower building whose edge lies
    /// strictly within `mine.trigger_range_q32` (breaking ties by first visited).
    pub(in crate::fight) fn nearest_mine_target(&self, mine: &Mine) -> Option<FightActorRef> {
        let mut chosen = None;
        let mut nearest = i64::MAX;
        for (_, tree) in self
            .target_quadtrees
            .iter()
            .filter(|(team, _)| **team != mine.team)
        {
            // Query a square twice the trigger range wide; whole intersecting
            // quadtree nodes are returned, not every actor whose radius alone
            // reaches the trigger circle.
            for candidate in tree.query_square(
                mine.x_q32,
                mine.z_q32,
                mine.trigger_range_q32.saturating_mul(2),
            ) {
                // Do not re-check liveness here: an actor still present in the
                // quadtree before deferred death removal can still trigger the mine.
                if self.is_tower(candidate) {
                    continue;
                }
                let Some(view) = self.fight_actor(candidate) else {
                    continue;
                };
                // Require visibility below `Stealth`: neither stealthed nor
                // hidden units can trigger a mine.
                if matches!(view.visibility, Visibility::Stealth | Visibility::Hide) {
                    continue;
                }
                let distance = native_q32_magnitude(
                    view.x_q32.saturating_sub(mine.x_q32),
                    view.z_q32.saturating_sub(mine.z_q32),
                )
                .saturating_sub(space_to_q32(view.radius));
                if distance < mine.trigger_range_q32 && distance < nearest {
                    nearest = distance;
                    chosen = Some(candidate);
                }
            }
        }
        chosen
    }

    /// Spawns a homing mine projectile from `MINE_FLY_HEIGHT` above `mine`
    /// locked onto `target`.
    fn fire_mine(
        &mut self,
        mine: &Mine,
        target: FightActorRef,
        events: &mut Vec<Event>,
    ) -> Result<()> {
        let view = self
            .fight_actor(target)
            .ok_or_else(|| Error::new("a missile's target is not on the board"))?;
        let (target_kind, target_id, target_y) = match target {
            FightActorRef::Unit(id) => (ObjectKind::Unit, id, unit_height(self.actors[&id].domain)),
            FightActorRef::Building(id) => (ObjectKind::Building, id, 0),
        };
        let projectile_id = self.ids.objects.allocate_object(ObjectKind::Projectile)?.id;
        self.manifest.missiles.push(mechcore_mcfr::MissileIdentity {
            projectile_id,
            team_id: mine.team,
            contraption_index: mine.deployment_index,
        });
        let mut projectile = Projectile {
            hit_buildings: Vec::new(),
            id: projectile_id,
            team: mine.team,
            shooter: Shooter::Missile(mine.shot.clone()),
            skill_slot: 0,
            target_kind,
            target: target_id,
            target_reach: Reach::Domain(self.domain_of(target)),
            targetless: false,
            x: mine.x,
            y: MINE_FLY_HEIGHT,
            z: mine.z,
            x_q32: mine.x_q32,
            y_q32: space_to_q32(MINE_FLY_HEIGHT),
            z_q32: mine.z_q32,
            cached_target_x: q32_to_space_rounded(view.x_q32),
            cached_target_y: target_y,
            cached_target_z: q32_to_space_rounded(view.z_q32),
            cached_target_x_q32: view.x_q32,
            cached_target_y_q32: space_to_q32(target_y),
            cached_target_z_q32: view.z_q32,
            cached_target_radius: view.radius,
            speed: mine.shot.speed,
            life: mine.shot.life,
            max_life: mine.shot.life,
            interceptible: mine.shot.interceptible,
            sources: Vec::new(),
            lock_target: true,
            offset_x_q32: 0,
            offset_z_q32: 0,
            climb_to_q32: None,
            // Enemy shields already containing the launch point.
            spawn_shields: self.enemy_shields_at(
                mine.team,
                mine.x_q32,
                space_to_q32(MINE_FLY_HEIGHT),
                mine.z_q32,
            ),
            absorbed_by: None,
            move_direction: (0, 0, 0),
            move_range_q32: mine
                .trigger_range_q32
                .saturating_add(space_to_q32(view.radius)),
        };
        self.generate_projectile_buildings(&mut projectile);
        events.push(event(
            Some(projectile.object_ref()),
            None,
            None,
            Some(ObjectRef::new(target_kind, target_id)),
            EventPayload::ProjectileReleased {
                skill_slot: None,
                weapon_index: None,
            },
        ));
        self.projectiles.push(projectile);
        Ok(())
    }

    /// Resolves a mine projectile impact: applies its damage and splash
    /// attributed to the projectile, then applies its debuff to every
    /// surviving struck unit.
    pub(in crate::fight) fn missile_hit(
        &mut self,
        projectile: &Projectile,
        shot: &MissileShot,
        aimed: FightActorRef,
        reach: Reach,
        events: &mut Vec<Event>,
    ) -> Result<super::damage::Struck> {
        // Mine projectiles cannot cross enemy shields: an intercepting shield
        // absorbs the hit, and a zero-splash hit is absorbed by any shield
        // covering its target. A zero-splash projectile whose target is gone
        // or hidden deals no damage.
        if shot.splash_radius == 0
            && projectile.absorbed_by.is_none()
            && !self
                .fight_actor(aimed)
                .is_some_and(|view| view.alive && view.visibility != Visibility::Hide)
        {
            return Ok(super::damage::Struck::default());
        }
        let mut shield = projectile.absorbed_by;
        if shield.is_none() && shot.splash_radius == 0 {
            shield = self.shield_around(aimed);
        }
        let hit = DamageHit {
            shield,
            splash_radius: shot.splash_radius,
            ..DamageHit::of_projectile(projectile, aimed, shot.damage, reach)
        };
        let struck = self.perform_damage(hit, events)?;
        let row = super::tower::BuffRow::from_spec(
            shot.buff.spec,
            shot.buff.ticks,
            0,
            MISSILE_SOURCE,
            vec![Entry {
                index: Index::MoveSpeed,
                source: MISSILE_SOURCE.into(),
                correction: super::tower::rate(shot.buff.spec.move_speed_rate),
            }],
        );
        for &target in &struck.targets {
            if let FightActorRef::Unit(id) = target
                && self.actors[&id].alive()
                && self.buff_reaches(id, &row)?
            {
                self.write_buff(id, None, projectile.team, &row, events)?;
            }
        }
        Ok(struck)
    }
}
