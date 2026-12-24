use std::{collections::BTreeMap, fs, path::Path, sync::Arc};

use mechcore_document::CompiledCatalog;

use crate::{
    DurableContext, Error, FrameSink, Hashes, Identities, InstrumentRow, Meta, Producer, Result,
    TickSlice, TransitionEvents, WorldSnapshot, canonical, parquet_storage::StorageReader,
    replay_recording_into,
};

pub struct McfrReader {
    file_size_bytes: u64,
    context: DurableContext,
    tick_count: u32,
    terminal_tick: u32,
    hashes: Hashes,
    storage: StorageReader,
}

/// What [`McfrReader::published`] reads of a container.
#[derive(Debug, Clone)]
pub struct Published {
    pub hashes: Hashes,
    pub file_size_bytes: u64,
    pub member_sizes_bytes: BTreeMap<String, u64>,
}

impl McfrReader {
    /// Opens an MCFR and validates its ZIP64/Parquet structure and metadata
    /// against an explicit [`CompiledCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error for I/O failures, unsupported formats, malformed metadata, or invalid
    /// Parquet tracks.
    pub fn open_with(path: impl AsRef<Path>, catalog: &Arc<CompiledCatalog>) -> Result<Self> {
        let path = path.as_ref();
        let file_size_bytes = fs::metadata(path)?.len();
        let storage = StorageReader::open_with(path, catalog)?;
        let context = storage.metadata.durable_context.with_match_seed(
            storage
                .layout
                .seed
                .ok_or_else(|| Error::invalid("missing seed"))?,
        );
        Ok(Self {
            file_size_bytes,
            context,
            tick_count: storage.metadata.tick_count,
            terminal_tick: storage.metadata.terminal_tick,
            hashes: storage.metadata.hashes(),
            storage,
        })
    }

    /// Opens a self-contained MCFR without consulting any active
    /// [`CompiledCatalog`], validating container structure, hashes, and
    /// cross-table identities independently of any loaded pack.
    ///
    /// # Errors
    ///
    /// Returns an error for I/O failures, unsupported formats, malformed metadata, or invalid
    /// Parquet tracks.
    pub fn open_self_contained(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file_size_bytes = fs::metadata(path)?.len();
        let storage = StorageReader::open_self_contained(path)?;
        let context = storage.metadata.durable_context.with_match_seed(
            storage
                .layout
                .seed
                .ok_or_else(|| Error::invalid("missing seed"))?,
        );
        Ok(Self {
            file_size_bytes,
            context,
            tick_count: storage.metadata.tick_count,
            terminal_tick: storage.metadata.terminal_tick,
            hashes: storage.metadata.hashes(),
            storage,
        })
    }

    /// Opens an MCFR and validates its ZIP64/Parquet structure and metadata.
    /// The result hash is checked against settlement and the stored tick hashes; the tick
    /// hashes are trusted, and timeline content is not rehashed until
    /// [`Self::tick`] reads it.
    ///
    /// # Errors
    ///
    /// Returns an error for I/O failures, unsupported formats, malformed metadata, or invalid
    /// Parquet tracks.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let catalog = CompiledCatalog::active().map_err(Error::invalid)?;
        Self::open_with(path, &catalog)
    }

    /// A published container's hashes and sizes, read from its
    /// `meta.json` and `ticks.parquet`. The result hash is held to the
    /// tick hash column and settlement, and neither is held to the states and events.
    ///
    /// # Errors
    ///
    /// Returns an error for I/O failures, an unsupported format, or a
    /// malformed metadata or tick hash column.
    pub fn published(path: impl AsRef<Path>) -> Result<Published> {
        let path = path.as_ref();
        let file_size_bytes = fs::metadata(path)?.len();
        let (hashes, member_sizes_bytes) = crate::parquet_storage::published(path)?;
        Ok(Published {
            hashes,
            file_size_bytes,
            member_sizes_bytes,
        })
    }

    /// What wrote the recording: the game or the simulator.
    #[must_use]
    pub const fn producer(&self) -> Producer {
        self.storage.metadata.producer
    }

    #[must_use]
    pub fn game_build(&self) -> &str {
        &self.storage.metadata.game_build
    }

    #[must_use]
    pub const fn context(&self) -> &DurableContext {
        &self.context
    }

    /// Returns the canonical replay layout embedded in the container.
    #[must_use]
    pub const fn layout(&self) -> &mechcore_document::Layout {
        &self.storage.layout
    }

    /// Returns the verbatim canonical `layout.json` text embedded in the
    /// container, including all pack-defined name fields.
    #[must_use]
    pub fn layout_json(&self) -> &str {
        &self.storage.layout_json
    }

    #[must_use]
    pub const fn identities(&self) -> &Identities {
        &self.storage.identities
    }

    #[must_use]
    pub const fn meta(&self) -> &Meta {
        &self.storage.metadata
    }

    #[must_use]
    pub fn settlement(&self) -> &crate::Settlement {
        &self.storage.metadata.settlement
    }

    #[must_use]
    pub const fn hashes(&self) -> &Hashes {
        &self.hashes
    }

    #[must_use]
    pub const fn tick_count(&self) -> u32 {
        self.tick_count
    }

    #[must_use]
    pub const fn terminal_tick(&self) -> u32 {
        self.terminal_tick
    }

    /// The instrument channels the recording holds, in name order.
    pub fn instrument_channels(&self) -> impl Iterator<Item = &str> {
        self.storage.instrument_channels()
    }

    /// Every row of one instrument channel with the tick it was observed on,
    /// or `None` when the recording did not ask for the channel.
    ///
    /// # Errors
    ///
    /// Returns an error when the channel's member does not decode as its rows,
    /// or holds a row outside the recording's ticks.
    pub fn instrument<R: InstrumentRow>(&self) -> Result<Option<Vec<(u32, R)>>> {
        self.storage.instrument()
    }

    #[must_use]
    pub const fn file_size_bytes(&self) -> u64 {
        self.file_size_bytes
    }

    #[must_use]
    pub const fn member_sizes_bytes(&self) -> &BTreeMap<String, u64> {
        self.storage.member_sizes()
    }

    /// Returns one stored tick hash as canonical lowercase hexadecimal.
    ///
    /// The value is read from `ticks.parquet`, not recomputed; [`Self::tick`]
    /// is what checks it against the tick's state and events.
    ///
    /// # Errors
    ///
    /// Returns an error when `tick` is out of range.
    pub fn tick_hash(&self, tick: u32) -> Result<String> {
        Ok(canonical::hex(&self.storage.tick_hash(tick)?))
    }

    /// Reads one authoritative snapshot.
    ///
    /// # Errors
    ///
    /// Returns an error when `tick` is out of range or a stored value is malformed.
    pub fn state(&self, tick: u32) -> Result<WorldSnapshot> {
        self.storage.state(tick)
    }

    /// Reads the native event batch associated with one tick. Events at tick
    /// `t > 1` occurred while advancing from `S(t-1)` to `S(t)`. `E(1)` is the
    /// first observed native update; `S(0)` is deliberately not persisted.
    ///
    /// # Errors
    ///
    /// Returns an error when `tick` is out of range or a stored value is malformed.
    pub fn events(&self, tick: u32) -> Result<TransitionEvents> {
        self.storage.events(tick)
    }

    /// Reads the state, events, and hash for one logical tick, and checks
    /// that the stored hash is the hash of that state and those events.
    ///
    /// # Errors
    ///
    /// Returns an error when `tick` is out of range, its data is malformed, or
    /// its stored hash does not match its content.
    pub fn tick(&self, tick: u32) -> Result<TickSlice> {
        let state = self.state(tick)?;
        let events = self.events(tick)?;
        let stored = self.storage.tick_hash(tick)?;
        let computed = canonical::tick_hash(
            tick,
            &canonical::encode(&state)?,
            &canonical::encode(&events)?,
        );
        if stored != computed {
            return Err(Error::invalid(format!(
                "tick {tick} stored tick_hash does not match its state and events"
            )));
        }
        Ok(TickSlice {
            tick,
            state,
            events,
            tick_hash: canonical::hex(&stored),
        })
    }

    /// Returns the first tick whose stored hashes differ. A prefix-only length difference
    /// diverges at the first missing tick.
    ///
    /// # Errors
    ///
    /// Returns an error when an index cannot be represented.
    pub fn first_divergence(&self, other: &Self) -> Result<Option<u32>> {
        for (index, (left, right)) in self
            .storage
            .tick_hashes()
            .iter()
            .zip(other.storage.tick_hashes())
            .enumerate()
        {
            if left != right {
                return Ok(Some(
                    u32::try_from(index + 1).map_err(|_| Error::invalid("tick index overflow"))?,
                ));
            }
        }
        if self.tick_count == other.tick_count {
            Ok(None)
        } else {
            Ok(Some(
                self.tick_count
                    .min(other.tick_count)
                    .checked_add(1)
                    .ok_or_else(|| Error::invalid("tick index overflow"))?,
            ))
        }
    }

    /// Replays this archive's ticks (`1..=terminal_tick`), identities, and
    /// settlement into `sink` via [`FrameSink`].
    ///
    /// Returns `Ok(None)` if the sink requests an early stop with
    /// `ControlFlow::Break(())` (after invoking `on_abort(AbortReason::EarlyStop)`).
    ///
    /// # Errors
    ///
    /// Aborts `sink` with [`crate::AbortReason::ProducerFailed`] and returns
    /// any decoding or sink error.
    pub fn replay_into<S: FrameSink>(&self, sink: S) -> Result<Option<S::Output>> {
        replay_recording_into(self, sink)
    }
}
