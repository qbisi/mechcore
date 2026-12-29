//! L0 immutable core kernel: fixed-point math, spatial indexing, deployment,
//! motion and RVO steering, pathfinding, callback timers, identities,
//! transition-gated movement abilities, and neutral crystal collisions.

pub(in crate::fight) use super::*;

pub(in crate::fight) mod crystal_collide;
pub(in crate::fight) mod crystal_damage;
pub(in crate::fight) mod deploy;
pub(in crate::fight) mod identities;
pub(in crate::fight) mod line_range;
pub(in crate::fight) mod math;
pub(in crate::fight) mod motion;
pub(in crate::fight) mod movement_ability;
pub(in crate::fight) mod path_finding;
pub(in crate::fight) mod rvo;
pub(in crate::fight) mod search;
pub(in crate::fight) mod timers;
