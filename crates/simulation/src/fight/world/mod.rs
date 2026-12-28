//! L1 battlefield structures and physical world entities: map towers,
//! deployed fortifications, sentry missiles, missile interceptors, and delayed
//! flank/ambush arrival state.

pub(in crate::fight) use super::*;

pub(in crate::fight) mod arrival;
pub(in crate::fight) mod construction;
pub(in crate::fight) mod interceptor;
pub(in crate::fight) mod missile;
pub(in crate::fight) mod tower;
