//! What a reader of one fight reads, wherever the fight is held.
//!
//! A fight the game played is read off an MCFR on disk; a fight the simulator
//! just ran is still in memory, and writing it out only to read it back would
//! make every reader pay for a file nobody keeps. Both answer [`Recording`],
//! so what reads a fight is written once against it.

use std::borrow::Cow;

#[cfg(feature = "archive")]
use crate::McfrReader;
use crate::{
    DurableContext, Error, Hashes, Identities, Meta, Producer, Result, TransitionEvents,
    WorldSnapshot,
};
use mechcore_document::Layout;

/// One fight's timeline: the layout it started from, and each tick's state
/// and the events that led to it, from `S(0)` to the terminal tick.
pub trait Recording {
    fn meta(&self) -> &Meta;
    fn layout(&self) -> &Layout;
    fn identities(&self) -> &Identities;
    fn hashes(&self) -> &Hashes;

    fn producer(&self) -> Producer {
        self.meta().producer
    }
    fn game_build(&self) -> &str {
        &self.meta().game_build
    }
    fn settlement(&self) -> &crate::Settlement {
        &self.meta().settlement
    }
    fn terminal_tick(&self) -> u32 {
        self.meta().terminal_tick
    }

    /// Reconstructs the recording's [`DurableContext`] from `meta.json` and
    /// `layout.json.seed`.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if the embedded layout is missing its seed.
    fn context(&self) -> Result<DurableContext> {
        let seed = self
            .layout()
            .seed
            .ok_or_else(|| Error::invalid("missing seed"))?;
        Ok(self.meta().durable_context.with_match_seed(seed))
    }

    /// The state at one tick.
    ///
    /// In-memory recordings borrow directly without cloning; disk readers
    /// decode an owned snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error when `tick` is out of range or a stored value is
    /// malformed.
    fn state(&self, tick: u32) -> Result<Cow<'_, WorldSnapshot>>;

    /// The events that led to one tick's state.
    ///
    /// In-memory recordings borrow directly without cloning; disk readers
    /// decode an owned batch.
    ///
    /// # Errors
    ///
    /// Returns an error when `tick` is out of range or a stored value is
    /// malformed.
    fn events(&self, tick: u32) -> Result<Cow<'_, TransitionEvents>>;
}

// Each method is the reader's own, which a path through the type names ahead
// of the trait's.
#[cfg(feature = "archive")]
impl Recording for McfrReader {
    fn meta(&self) -> &Meta {
        self.meta()
    }
    fn layout(&self) -> &Layout {
        self.layout()
    }
    fn identities(&self) -> &Identities {
        self.identities()
    }
    fn hashes(&self) -> &Hashes {
        self.hashes()
    }

    fn state(&self, tick: u32) -> Result<Cow<'_, WorldSnapshot>> {
        McfrReader::state(self, tick).map(Cow::Owned)
    }

    fn events(&self, tick: u32) -> Result<Cow<'_, TransitionEvents>> {
        McfrReader::events(self, tick).map(Cow::Owned)
    }
}

/// A timeline an [`crate::McfrWriter`] kept in memory instead of writing it:
/// what the MCFR would hold, as the writer had it before storing it.
#[derive(Debug)]
pub struct MemoryRecording {
    pub(crate) meta: Meta,
    pub(crate) layout: Layout,
    pub(crate) identities: Identities,
    pub(crate) hashes: Hashes,
    /// Tick `t`'s state and events at index `t` (`0..=terminal_tick`).
    pub(crate) ticks: Vec<(WorldSnapshot, TransitionEvents)>,
}

impl MemoryRecording {
    fn tick(&self, tick: u32) -> Result<&(WorldSnapshot, TransitionEvents)> {
        usize::try_from(tick)
            .ok()
            .and_then(|index| self.ticks.get(index))
            .ok_or_else(|| {
                Error::invalid(format!(
                    "tick {tick} is outside 0..={}",
                    self.ticks.len().saturating_sub(1)
                ))
            })
    }
}

impl Recording for MemoryRecording {
    fn meta(&self) -> &Meta {
        &self.meta
    }
    fn layout(&self) -> &Layout {
        &self.layout
    }
    fn identities(&self) -> &Identities {
        &self.identities
    }
    fn hashes(&self) -> &Hashes {
        &self.hashes
    }

    fn state(&self, tick: u32) -> Result<Cow<'_, WorldSnapshot>> {
        Ok(Cow::Borrowed(&self.tick(tick)?.0))
    }

    fn events(&self, tick: u32) -> Result<Cow<'_, TransitionEvents>> {
        Ok(Cow::Borrowed(&self.tick(tick)?.1))
    }
}
