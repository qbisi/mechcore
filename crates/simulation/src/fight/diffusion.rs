//! Expanding (diffusing) splash damage waves driven by repeating timers.
//!
//! A diffusing splash fires every configured interval starting after the
//! initial impact. The `n`th pulse expands to `min(n * step_radius, splash_radius)`
//! and damages only targets within that radius that have not been struck by an
//! earlier pulse. The timer repeats `ceil(splash_radius / step_radius) + 1`
//! times, with the final completion tick dealing no damage.

use super::damage::{DamageHit, Reach};
use super::*;

/// State for one active diffusing splash wave and its previously struck targets.
#[derive(Debug, Clone)]
pub(in crate::fight) struct Diffusion {
    timer: u64,
    /// The skill that originated the wave.
    skill_ref: SkillRef,
    /// Base damage parameters at impact (location, amount, team, filters).
    hit: DamageHit,
    /// Original primary target: any battlefield shield covering it takes
    /// damage on every pulse regardless of distance.
    aimed: Option<FightActorRef>,
    /// Maximum splash radius and per-pulse expansion increment, in space units.
    splash_radius: i64,
    step_radius: i64,
    /// Step interval and total repeat count (including the final empty completion tick).
    interval: u64,
    repeat: u64,
    /// Elapsed steps in the current interval and number of pulses fired so far.
    time: u64,
    count: u64,
    /// Targets already struck by previous pulses, in strike order.
    struck: Vec<FightActorRef>,
}

impl Simulation {
    /// Starts a diffusing splash timer upon impact. Total step pulses equal
    /// `ceil(splash_radius / step_radius)`, plus one trailing completion tick.
    pub(in crate::fight) fn start_diffusion(
        &mut self,
        skill_ref: SkillRef,
        hit: DamageHit,
        diffusion: crate::rules::Diffusion,
    ) -> Result<()> {
        let targets = self
            .skill_attacker(skill_ref)
            .ok_or_else(|| Error::new("a diffusing skill's owner is absent"))?
            .targets;
        let step_radius = diffusion.step_radius();
        if step_radius <= 0 {
            return Err(Error::new("a diffusing splash that does not grow"));
        }
        let steps =
            hit.splash_radius / step_radius + i64::from(hit.splash_radius % step_radius != 0);
        let timer = self.timers.start(timers::Callback::Diffusion);
        self.diffusions.push(Diffusion {
            timer,
            skill_ref,
            // Diffusing pulses select only splash targets matching the skill's
            // targetable domains, without re-including the aimed actor directly.
            hit: DamageHit {
                aimed: None,
                reach: Reach::Targets(targets),
                ..hit
            },
            aimed: hit.aimed,
            splash_radius: hit.splash_radius,
            step_radius,
            interval: seconds_q32_to_steps(crate::rules::metres_q32(diffusion.interval)),
            repeat: u64::try_from(steps).unwrap_or(0) + 1,
            time: 0,
            count: 0,
            struck: Vec::new(),
        });
        Ok(())
    }

    /// Advances one diffusing splash timer by a step and executes its pulse
    /// when the interval elapses.
    pub(in crate::fight) fn update_diffusion(
        &mut self,
        timer: u64,
        events: &mut Vec<Event>,
    ) -> Result<bool> {
        let Some(index) = self
            .diffusions
            .iter()
            .position(|value| value.timer == timer)
        else {
            return Ok(false);
        };
        let diffusion = &mut self.diffusions[index];
        diffusion.time += 1;
        if diffusion.time < diffusion.interval {
            return Ok(true);
        }
        diffusion.count += 1;
        if diffusion.count >= diffusion.repeat {
            self.diffusions.remove(index);
            return Ok(false);
        }
        diffusion.time -= diffusion.interval;
        self.diffuse(index, events)?;
        Ok(true)
    }

    /// Executes one diffusing pulse: skipped if the owning unit is dead;
    /// otherwise damages newly reached targets and applies the skill's extra
    /// hit effects to them.
    ///
    /// Enemy battlefield shields block targets inside them without marking
    /// those targets as struck, so a subsequent pulse can hit them if the
    /// shield collapses. Each pulse damages the shield covering the originally
    /// aimed target plus every other shield intersecting the full splash radius.
    fn diffuse(&mut self, index: usize, events: &mut Vec<Event>) -> Result<()> {
        let diffusion = &self.diffusions[index];
        let (skill_ref, struck) = (diffusion.skill_ref, &diffusion.struck);
        let owner_alive = skill_ref
            .owner
            .unit_id()
            .and_then(|id| self.actors.get(&id))
            .is_some_and(|actor| actor.life > 0);
        if !owner_alive {
            return Ok(());
        }
        let count = i64::try_from(diffusion.count).unwrap_or(i64::MAX);
        let hit = DamageHit {
            splash_radius: count
                .saturating_mul(diffusion.step_radius)
                .min(diffusion.splash_radius),
            ..diffusion.hit
        };
        let mut targets = self
            .damage_targets(&hit)?
            .into_iter()
            .filter(|target| !struck.contains(target))
            .collect::<Vec<_>>();
        let shields = if hit.crosses_shields {
            Vec::new()
        } else {
            let whole = DamageHit {
                aimed: diffusion.aimed,
                splash_radius: diffusion.splash_radius,
                ..hit
            };
            self.shields_in_the_way(&whole, &mut targets)
        };
        self.diffusions[index].struck.extend(&targets);
        for shield in shields {
            self.hit_shield(shield, &hit, events)?;
        }
        let struck = self.strike_targets(&hit, targets, 0, events)?;
        let center = (hit.center_q32.0, hit.center_y_q32, hit.center_q32.1);
        self.extra_hit_effect(skill_ref, &struck.targets, center, events)?;
        self.record_ends(struck.ends, events);
        Ok(())
    }
}
