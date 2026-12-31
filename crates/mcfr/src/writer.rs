use std::borrow::Cow;
use std::ops::ControlFlow;
use std::sync::Arc;
#[cfg(feature = "archive")]
use std::{
    fs,
    path::{Path, PathBuf},
};

use mechcore_document::{CompiledRules, Layout};
#[cfg(feature = "archive")]
use tempfile::TempPath;

#[cfg(feature = "archive")]
use crate::parquet_storage::{self, StorageWriter};
use crate::{
    AbortReason, DurableContext, Error, FrameHeader, FrameSink, Hashes, Identities, IdentityDelta,
    IdentityDeltaTracker, MemoryRecording, Meta, Producer, Result, Settlement, TickFrame,
    TickHashes, TransitionEvents, WorldSnapshot, canonical, stream::finalize_hashes,
    validate_tick_parts,
};
use mechcore_frame::SinkState;

/// A failed append invalidates the recording. No further tick or final result
/// can be accepted after that failure.
pub struct McfrWriter {
    #[cfg(feature = "archive")]
    target: Option<PathBuf>,
    #[cfg(feature = "archive")]
    temporary: Option<TempPath>,
    #[cfg(feature = "archive")]
    storage: Option<StorageWriter>,
    producer: Option<Producer>,
    catalog: Option<Arc<CompiledRules>>,
    layout: Option<Layout>,
    context: Option<DurableContext>,
    /// Every tick appended, for a writer that keeps the timeline in memory.
    memory: Option<Vec<(WorldSnapshot, TransitionEvents)>>,
    tick_hashes: Vec<[u8; canonical::HASH_BYTES]>,
    /// The canonical bytes of the tick last hashed, kept to reuse.
    state_bytes: Vec<u8>,
    event_bytes: Vec<u8>,
    state: SinkState,
    last_formations: Vec<crate::FormationState>,
    deltas: IdentityDeltaTracker,
}

impl McfrWriter {
    /// Creates an unstarted archive writer ready to be driven via [`FrameSink`].
    ///
    /// No temporary files are created until [`FrameSink::on_start`] succeeds;
    /// aborting or dropping before [`FrameSink::on_finish`] never publishes
    /// `path`.
    #[cfg(feature = "archive")]
    #[must_use]
    pub fn for_archive(
        path: impl AsRef<Path>,
        catalog: Arc<CompiledRules>,
        layout: Layout,
    ) -> Self {
        Self {
            target: Some(path.as_ref().to_path_buf()),
            temporary: None,
            storage: None,
            producer: None,
            catalog: Some(catalog),
            layout: Some(layout),
            context: None,
            memory: None,
            tick_hashes: Vec::new(),
            state_bytes: Vec::new(),
            event_bytes: Vec::new(),
            state: SinkState::Ready,
            last_formations: Vec::new(),
            deltas: IdentityDeltaTracker::default(),
        }
    }

    /// Starts an empty MCFR container validated against an explicit [`CompiledRules`].
    ///
    /// # Errors
    ///
    /// Returns an error for invalid context, an existing target, or a Parquet initialization
    /// failure.
    #[cfg(feature = "archive")]
    pub fn create_with(
        path: impl AsRef<Path>,
        producer: Producer,
        catalog: &Arc<CompiledRules>,
        context: &DurableContext,
        layout: &Layout,
    ) -> Result<Self> {
        let embedded = embedded_layout(catalog, context, layout)?;
        let mut writer = Self::for_archive(path, Arc::clone(catalog), embedded);
        let header = FrameHeader {
            producer,
            game_build: catalog.build.clone(),
            pack_fingerprint: Some(catalog.fingerprint.clone()),
            context: context.clone(),
        };
        writer.on_start(&header)?;
        Ok(writer)
    }

    /// Starts an empty MCFR container. The first appended state is `S(0)`.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid context, an existing target, or a Parquet initialization
    /// failure.
    #[cfg(feature = "archive")]
    pub fn create(
        path: impl AsRef<Path>,
        producer: Producer,
        game_build: &str,
        context: &DurableContext,
        layout: &Layout,
    ) -> Result<Self> {
        let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
        if game_build.trim().is_empty() {
            return Err(Error::invalid("game_build must not be empty"));
        }
        if layout.game_build != game_build {
            return Err(Error::invalid(
                "layout game_build differs from the writer's build",
            ));
        }
        Self::create_with(path, producer, &catalog, context, layout)
    }

    /// Starts a canonical hash-only timeline without creating MCFR storage.
    ///
    /// # Errors
    ///
    /// Returns an error when the durable context is invalid or cannot be encoded.
    pub fn hash_only(context: &DurableContext) -> Result<Self> {
        context.validate()?;
        Ok(Self {
            #[cfg(feature = "archive")]
            target: None,
            #[cfg(feature = "archive")]
            temporary: None,
            #[cfg(feature = "archive")]
            storage: None,
            producer: None,
            catalog: None,
            layout: None,
            context: Some(context.clone()),
            memory: None,
            tick_hashes: Vec::new(),
            state_bytes: Vec::new(),
            event_bytes: Vec::new(),
            state: SinkState::Streaming,
            last_formations: Vec::new(),
            deltas: IdentityDeltaTracker::default(),
        })
    }

    /// Starts an in-memory timeline validated against an explicit [`CompiledRules`].
    ///
    /// # Errors
    ///
    /// Returns an error for invalid context or layout.
    pub fn in_memory_with(
        producer: Producer,
        catalog: &Arc<CompiledRules>,
        context: &DurableContext,
        layout: &Layout,
    ) -> Result<Self> {
        let layout = embedded_layout(catalog, context, layout)?;
        Ok(Self {
            #[cfg(feature = "archive")]
            target: None,
            #[cfg(feature = "archive")]
            temporary: None,
            #[cfg(feature = "archive")]
            storage: None,
            producer: Some(producer),
            catalog: Some(Arc::clone(catalog)),
            layout: Some(layout),
            context: Some(context.clone()),
            memory: Some(Vec::new()),
            tick_hashes: Vec::new(),
            state_bytes: Vec::new(),
            event_bytes: Vec::new(),
            state: SinkState::Streaming,
            last_formations: Vec::new(),
            deltas: IdentityDeltaTracker::default(),
        })
    }

    /// Starts a timeline kept in memory: what `create` would write,
    /// checked the same way, handed back by [`Self::finish_in_memory`] for a
    /// reader that has no use for the file.
    ///
    /// # Errors
    ///
    /// Returns an error for invalid context or layout.
    pub fn in_memory(
        producer: Producer,
        game_build: &str,
        context: &DurableContext,
        layout: &Layout,
    ) -> Result<Self> {
        let catalog = mechcore_document::active_rules().map_err(Error::invalid)?;
        if game_build.trim().is_empty() {
            return Err(Error::invalid("game_build must not be empty"));
        }
        if layout.game_build != game_build {
            return Err(Error::invalid(
                "layout game_build differs from the writer's build",
            ));
        }
        Self::in_memory_with(producer, &catalog, context, layout)
    }

    fn ensure_writable(&self) -> Result<()> {
        match self.state {
            SinkState::Streaming => Ok(()),
            SinkState::Ready => Err(Error::invalid("FrameSink::on_start has not been called")),
            SinkState::Stopped | SinkState::Poisoned => Err(Error::invalid(
                "cannot use an MCFR writer after a failed append or abort",
            )),
        }
    }

    // Only a successful append clears the poisoned flag, including when
    // validation fails before the first storage operation.
    fn begin_append(&mut self) -> Result<()> {
        if self.state == SinkState::Ready {
            self.state = SinkState::Poisoned;
            return Err(Error::invalid("FrameSink::on_start has not been called"));
        }
        self.ensure_writable()?;
        self.state = SinkState::Poisoned;
        Ok(())
    }

    /// Appends one logical tick, where the first state and event batch are `S(0)` and empty `E(0)`.
    ///
    /// # Errors
    ///
    /// Returns an error if the state or events are invalid, the tick count overflows, or the
    /// backing storage cannot append the tick.
    pub fn append_tick(
        &mut self,
        mut state: WorldSnapshot,
        events: &TransitionEvents,
    ) -> Result<TickHashes> {
        state.canonicalize();
        self.append_canonical_tick(state, events)
    }

    /// Appends one already-canonicalized logical tick, where the first state and event batch are
    /// `S(0)` and empty `E(0)`.
    ///
    /// Callers must pass a snapshot that has already been put in canonical order via
    /// [`WorldSnapshot::canonicalize`].
    ///
    /// # Errors
    ///
    /// Returns an error if the state or events are invalid, the tick count overflows, or the
    /// backing storage cannot append the tick.
    pub fn append_canonical_tick(
        &mut self,
        state: WorldSnapshot,
        events: &TransitionEvents,
    ) -> Result<TickHashes> {
        let next = self.next_tick()?;
        self.record_canonical_tick(next, Cow::Owned(state), events)
    }

    /// Appends one already-canonicalized logical tick without taking ownership of `state`.
    ///
    /// # Errors
    ///
    /// Returns an error if the state or events are invalid, the tick count overflows, or the
    /// backing storage cannot append the tick.
    pub fn append_canonical_tick_ref(
        &mut self,
        state: &WorldSnapshot,
        events: &TransitionEvents,
    ) -> Result<TickHashes> {
        let next = self.next_tick()?;
        self.record_canonical_tick(next, Cow::Borrowed(state), events)
    }

    fn next_tick(&self) -> Result<u32> {
        u32::try_from(self.tick_hashes.len()).map_err(|_| Error::invalid("tick count overflow"))
    }

    fn record_canonical_tick(
        &mut self,
        tick: u32,
        state: Cow<'_, WorldSnapshot>,
        events: &TransitionEvents,
    ) -> Result<TickHashes> {
        self.begin_append()?;
        let expected = self.next_tick()?;
        validate_tick_parts(tick, expected, state.as_ref(), events)?;
        canonical::encode_into(&mut self.state_bytes, state.as_ref())?;
        canonical::encode_into(&mut self.event_bytes, events)?;
        let tick_hash = canonical::tick_hash(tick, &self.state_bytes, &self.event_bytes);
        self.last_formations.clone_from(&state.formations);
        #[cfg(feature = "archive")]
        if let Some(storage) = &mut self.storage {
            storage.append_tick(tick, state.into_owned(), events, tick_hash)?;
        } else if let Some(memory) = &mut self.memory {
            memory.push((state.into_owned(), events.clone()));
        }
        #[cfg(not(feature = "archive"))]
        if let Some(memory) = &mut self.memory {
            memory.push((state.into_owned(), events.clone()));
        }
        self.tick_hashes.push(tick_hash);
        self.state = SinkState::Streaming;
        Ok(TickHashes {
            tick_hash: canonical::hex(&tick_hash),
        })
    }

    fn final_hashes(&self, settlement: &Settlement) -> Result<Hashes> {
        self.ensure_writable()?;
        finalize_hashes(&self.tick_hashes, &self.last_formations, settlement)
    }

    /// Finalizes the timeline hash and hands back the timeline a writer made
    /// by [`Self::in_memory`] kept.
    ///
    /// # Errors
    ///
    /// Returns an error for a writer that keeps no timeline, when no tick was
    /// written, and after any append failure.
    pub fn finish_in_memory(
        mut self,
        settlement: Settlement,
        identities: Identities,
    ) -> Result<MemoryRecording> {
        let hashes = self.final_hashes(&settlement)?;
        self.deltas.verify_subset_of(&identities)?;
        let meta = self.meta(settlement, &hashes)?;
        let layout = self
            .layout
            .take()
            .ok_or_else(|| Error::invalid("writer layout is unavailable"))?;
        let ticks = self
            .memory
            .take()
            .ok_or_else(|| Error::invalid("this writer does not keep its timeline in memory"))?;
        let catalog = self
            .catalog
            .take()
            .ok_or_else(|| Error::invalid("writer catalog is unavailable"))?;
        crate::validation::validate_identities(&identities, Some(&catalog), &layout, &meta)?;
        let recording = MemoryRecording {
            meta,
            layout,
            identities,
            hashes,
            ticks,
        };
        crate::validation::timeline(&recording.identities, &recording.meta, &recording.ticks)?;
        Ok(recording)
    }

    fn meta(&self, settlement: Settlement, hashes: &Hashes) -> Result<Meta> {
        let producer = self
            .producer
            .ok_or_else(|| Error::invalid("writer producer is unavailable"))?;
        let layout = self
            .layout
            .as_ref()
            .ok_or_else(|| Error::invalid("writer layout is unavailable"))?;
        let context = self
            .context
            .as_ref()
            .ok_or_else(|| Error::invalid("writer context is unavailable"))?;
        let tick_count = self
            .tick_hashes
            .len()
            .checked_sub(1)
            .and_then(|count| u32::try_from(count).ok())
            .ok_or_else(|| Error::invalid("an MCFR must contain T(0) and at least T(1)"))?;
        Meta::new(
            producer,
            layout.game_build.clone(),
            context,
            settlement,
            hashes,
            tick_count,
        )
    }

    /// Finalizes the timeline hash and atomically publishes the container.
    ///
    /// # Errors
    ///
    /// Returns an error when no tick was written, after any append failure, or if metadata
    /// finalization and atomic publication fail.
    #[allow(unused_mut)]
    pub fn finish(mut self, settlement: &Settlement, identities: &Identities) -> Result<Hashes> {
        let hashes = self.final_hashes(settlement)?;
        self.deltas.verify_subset_of(identities)?;
        if self.memory.is_some() {
            return Err(Error::invalid(
                "an in-memory recording requires finish_in_memory",
            ));
        }
        #[cfg(not(feature = "archive"))]
        {
            Ok(hashes)
        }
        #[cfg(feature = "archive")]
        {
            let Some(storage) = self.storage.take() else {
                return Ok(hashes);
            };
            let meta = self.meta(settlement.clone(), &hashes)?;
            let layout = self
                .layout
                .as_ref()
                .ok_or_else(|| Error::invalid("writer layout is unavailable"))?;
            let temporary = self
                .temporary
                .as_ref()
                .ok_or_else(|| Error::invalid("writer temporary output is unavailable"))?;
            let catalog = self
                .catalog
                .as_ref()
                .ok_or_else(|| Error::invalid("writer catalog is unavailable"))?;
            let directory = storage.finish(catalog, &meta, layout, identities)?;
            parquet_storage::package_members(directory.path(), temporary)?;
            if parquet_storage::StorageReader::verify_with(temporary, catalog)? != hashes {
                return Err(Error::invalid(
                    "published MCFR hashes differ after structural verification",
                ));
            }
            self.temporary
                .take()
                .ok_or_else(|| Error::invalid("writer temporary output is unavailable"))?
                .persist_noclobber(
                    self.target
                        .as_ref()
                        .ok_or_else(|| Error::invalid("writer target is unavailable"))?,
                )
                .map_err(|error| Error::Io(error.error))?;
            Ok(hashes)
        }
    }
}

impl FrameSink for McfrWriter {
    type Output = Hashes;

    fn on_start(&mut self, header: &FrameHeader) -> mechcore_frame::Result<()> {
        if self.state != SinkState::Ready {
            self.state = SinkState::Poisoned;
            return Err(mechcore_frame::Error::invalid(
                "FrameSink::on_start called on an already-started or poisoned McfrWriter",
            ));
        }
        self.state = SinkState::Poisoned;
        header.validate()?;
        #[cfg(feature = "archive")]
        if let Some(target) = self.target.as_ref() {
            if target.exists() {
                return Err(mechcore_frame::Error::invalid(format!(
                    "refusing to overwrite existing MCFR {}",
                    target.display()
                )));
            }
            let catalog = self.catalog.as_ref().ok_or_else(|| {
                mechcore_frame::Error::invalid("archive writer catalog is unavailable")
            })?;
            let raw_layout = self.layout.as_ref().ok_or_else(|| {
                mechcore_frame::Error::invalid("archive writer layout is unavailable")
            })?;
            let layout = embedded_layout_for_header(catalog, header, raw_layout)
                .map_err(Error::into_frame_error)?;
            let parent = target.parent().unwrap_or_else(|| Path::new("."));
            fs::create_dir_all(parent)
                .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?;
            let temporary = tempfile::Builder::new()
                .prefix(".mcfr-")
                .suffix(".zip.part")
                .tempfile_in(parent)
                .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?
                .into_temp_path();
            let storage = StorageWriter::create(parent).map_err(Error::into_frame_error)?;
            self.temporary = Some(temporary);
            self.storage = Some(storage);
            self.producer = Some(header.producer);
            self.layout = Some(layout);
            self.context = Some(header.context.clone());
            self.state = SinkState::Streaming;
            return Ok(());
        }
        self.producer = Some(header.producer);
        self.context = Some(header.context.clone());
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(
        &mut self,
        tick: u32,
        delta: &IdentityDelta,
    ) -> mechcore_frame::Result<()> {
        self.begin_append().map_err(Error::into_frame_error)?;
        let current = u32::try_from(self.tick_hashes.len().saturating_sub(1))
            .map_err(|_| mechcore_frame::Error::invalid("tick count overflow"))?;
        self.deltas.record(tick, current, delta)?;
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_tick(&mut self, frame: &TickFrame) -> mechcore_frame::Result<ControlFlow<()>> {
        self.record_canonical_tick(frame.tick, Cow::Borrowed(&frame.state), &frame.events)
            .map_err(Error::into_frame_error)?;
        Ok(ControlFlow::Continue(()))
    }

    fn on_finish(
        self,
        identities: &Identities,
        settlement: &Settlement,
    ) -> mechcore_frame::Result<Hashes> {
        self.finish(settlement, identities)
            .map_err(Error::into_frame_error)
    }

    fn on_abort(mut self, _reason: AbortReason) {
        self.state = SinkState::Poisoned;
        #[cfg(feature = "archive")]
        {
            drop(self.storage.take());
            drop(self.temporary.take());
        }
        self.memory = None;
        self.tick_hashes.clear();
        self.last_formations.clear();
    }
}

/// Validates `layout` against `header` and `catalog`, stamping `header.context.match_seed`
/// when `layout.seed` was omitted by a streaming producer.
pub(crate) fn embedded_layout_for_header(
    catalog: &Arc<CompiledRules>,
    header: &FrameHeader,
    layout: &Layout,
) -> Result<Layout> {
    if layout.game_build != header.game_build {
        return Err(Error::invalid(
            "layout game_build differs from frame header game_build",
        ));
    }
    let mut resolved = layout.clone();
    if resolved.seed.is_none() {
        resolved.seed = Some(header.context.match_seed);
    }
    embedded_layout(catalog, &header.context, &resolved)
}

/// The layout a recording embeds, in canonical form, once it is checked
/// against the build and the durable context: its seed is the match seed and
/// its round the combat round.
pub(crate) fn embedded_layout(
    catalog: &Arc<CompiledRules>,
    context: &DurableContext,
    layout: &Layout,
) -> Result<Layout> {
    if catalog.build.trim().is_empty() {
        return Err(Error::invalid("game_build must not be empty"));
    }
    context.validate()?;
    if layout.game_build != catalog.build {
        return Err(Error::invalid(
            "layout game_build differs from the writer's build",
        ));
    }
    match layout.seed {
        None => {
            return Err(Error::invalid(
                "layout has no seed; a recording embeds the resolved match seed",
            ));
        }
        Some(seed) if seed != context.match_seed => {
            return Err(Error::invalid(format!(
                "layout seed {seed} differs from durable context match_seed {}",
                context.match_seed
            )));
        }
        Some(_) => {}
    }
    if u32::try_from(layout.round).ok() != Some(context.combat_round) {
        return Err(Error::invalid(format!(
            "layout round {} differs from durable context combat_round {}",
            layout.round, context.combat_round
        )));
    }
    mechcore_document::canonical_layout_json_with(catalog, layout).map_err(Error::invalid)?;
    let mut normalized = layout.clone().normalized();
    if normalized.map.is_none() {
        normalized.map = Some(catalog.default_physical_map().to_owned());
    }
    Ok(normalized)
}
