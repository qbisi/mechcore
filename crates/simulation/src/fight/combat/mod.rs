//! L1 core combat pipeline: lean unit state, unified attacker view, skill
//! state machines, delivery pipelines (projectiles, sweeps, control beams),
//! unified damage resolution, and reactive damage-pipeline rules.

pub(in crate::fight) use super::*;

pub(in crate::fight) mod attacker;
pub(in crate::fight) mod control;
pub(in crate::fight) mod damage;
pub(in crate::fight) mod damage_rules;
pub(in crate::fight) mod diffusion;
pub(in crate::fight) mod mech;
pub(in crate::fight) mod projectile;
pub(in crate::fight) mod skill;
pub(in crate::fight) mod sweep;
