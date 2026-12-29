//! L1/L3 pluggable combat side-tables and declarative rules: timed buffs,
//! proximity squad links, unit spawners, delayed rebirth, and minimal L3
//! behavior state machines.

pub(in crate::fight) use super::*;

pub(in crate::fight) mod behavior;
pub(in crate::fight) mod buff;
pub(in crate::fight) mod rebirth;
pub(in crate::fight) mod siege;
pub(in crate::fight) mod spawner;
pub(in crate::fight) mod squad_link;
