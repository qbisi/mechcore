use std::borrow::Cow;
use std::sync::Arc;
#[cfg(feature = "archive")]
use std::{
    fs,
    path::{Path, PathBuf},
};

use mechcore_document::{CompiledCatalog, Layout};
#[cfg(feature = "archive")]
use tempfile::TempPath;

#[cfg(feature = "archive")]
use crate::parquet_storage::{self, StorageWriter};
use crate::{
    DurableContext, Error, Hashes, Identities, InstrumentRow, MemoryRecording, Meta, Producer,
    Result, TickHashes, TransitionEvents, WorldSnapshot, canonical,
};

/// A failed append invalidates the recording. No further tick, instrument
/// rows or final result can be accepted after that failure.
pub struct McfrWriter {
    #[cfg(feature = "archive")]
    target: Option<PathBuf>,
    #[cfg(feature = "archive")]
    temporary: Option<TempPath>,
    #[cfg(feature = "archive")]
    storage: Option<StorageWriter>,
    producer: Option<Producer>,
    catalog: Option<Arc<CompiledCatalog>>,
    layout: Option<Layout>,
    context: DurableContext,
    /// Every tick appended, for a writer that keeps the timeline in memory.
    memory: Option<Vec<(WorldSnapshot, TransitionEvents)>>,
    tick_hashes: Vec<[u8; canonical::HASH_BYTES]>,
    /// The canonical bytes of the tick last hashed, kept to reuse.
    state_bytes: Vec<u8>,
    event_bytes: Vec<u8>,
    poisoned: bool,
    last_formations: Vec<crate::FormationState>,
}

impl McfrWriter {
    /// Starts an empty MCFR container validated against an explicit [`CompiledCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error for invalid context, an existing target, or a Parquet initialization
    /// failure.
    #[cfg(feature = "archive")]
    pub fn create_with(
        path: impl AsRef<Path>,
        producer: Producer,
        catalog: &Arc<CompiledCatalog>,
        context: &DurableContext,
        layout: &Layout,
    ) -> Result<Self> {
        let target = path.as_ref().to_path_buf();
        if target.exists() {
            return Err(Error::invalid(format!(
                "refusing to overwrite existing MCFR {}",
                target.display()
            )));
        }
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let layout = embedded_layout(catalog, context, layout)?;
        let temporary = tempfile::Builder::new()
            .prefix(".mcfr-")
            .suffix(".zip.part")
            .tempfile_in(parent)?
            .into_temp_path();
        let storage = StorageWriter::create(parent)?;
        Ok(Self {
            target: Some(target),
            temporary: Some(temporary),
            storage: Some(storage),
            producer: Some(producer),
            catalog: Some(Arc::clone(catalog)),
            layout: Some(layout),
            context: context.clone(),
            memory: None,
            tick_hashes: Vec::new(),
            state_bytes: Vec::new(),
            event_bytes: Vec::new(),
            poisoned: false,
            last_formations: Vec::new(),
        })
    }

    /// Starts an empty MCFR container. The first appended state is `S(1)`.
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
        let catalog = CompiledCatalog::active().map_err(Error::invalid)?;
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
            context: context.clone(),
            memory: None,
            tick_hashes: Vec::new(),
            state_bytes: Vec::new(),
            event_bytes: Vec::new(),
            poisoned: false,
            last_formations: Vec::new(),
        })
    }

    /// Starts an in-memory timeline validated against an explicit [`CompiledCatalog`].
    ///
    /// # Errors
    ///
    /// Returns an error for invalid context or layout.
    pub fn in_memory_with(
        producer: Producer,
        catalog: &Arc<CompiledCatalog>,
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
            context: context.clone(),
            memory: Some(Vec::new()),
            tick_hashes: Vec::new(),
            state_bytes: Vec::new(),
            event_bytes: Vec::new(),
            poisoned: false,
            last_formations: Vec::new(),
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
        let catalog = CompiledCatalog::active().map_err(Error::invalid)?;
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
        if self.poisoned {
            return Err(Error::invalid(
                "cannot use an MCFR writer after a failed append",
            ));
        }
        Ok(())
    }

    // Only a successful append clears the flag, including when validation
    // fails before the first storage operation.
    fn begin_append(&mut self) -> Result<()> {
        self.ensure_writable()?;
        self.poisoned = true;
        Ok(())
    }

    /// Appends one logical tick, where the first state and event batch are `S(1)` and `E(1)`.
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
    /// `S(1)` and `E(1)`.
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
        self.record_canonical_tick(Cow::Owned(state), events)
    }

    /// Appends one already-canonicalized logical tick without taking ownership of `state`.
    ///
    /// Intended for hash-only comparison paths that may need to retain `state` on divergence
    /// without cloning it on every matching tick.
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
        self.record_canonical_tick(Cow::Borrowed(state), events)
    }

    fn record_canonical_tick(
        &mut self,
        state: Cow<'_, WorldSnapshot>,
        events: &TransitionEvents,
    ) -> Result<TickHashes> {
        self.begin_append()?;
        if !state.is_canonical() {
            return Err(Error::invalid("snapshot is not in canonical order"));
        }
        let tick = u32::try_from(self.tick_hashes.len())
            .map_err(|_| Error::invalid("tick count overflow"))?
            .checked_add(1)
            .ok_or_else(|| Error::invalid("tick count overflow"))?;
        state.object_keys()?;
        for event in &events.events {
            crate::validation::validate_event_refs(event)?;
        }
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
        self.poisoned = false;
        Ok(TickHashes {
            tick_hash: canonical::hex(&tick_hash),
        })
    }

    /// Adds rows of an instrument channel to the tick last appended.
    ///
    /// A channel is published once it has been appended to, rows or not, and
    /// the hash does not read it. A hash-only writer keeps nothing.
    ///
    /// # Errors
    ///
    /// Returns an error before the first tick, for a channel whose rows cannot be
    /// stored, or if the backing storage cannot append them.
    pub fn append_instrument<R: InstrumentRow>(&mut self, rows: &[R]) -> Result<()> {
        self.begin_append()?;
        let tick = u32::try_from(self.tick_hashes.len())
            .map_err(|_| Error::invalid("tick count overflow"))?;
        if tick == 0 {
            return Err(Error::invalid(
                "an instrument row belongs to a tick, and none has been appended",
            ));
        }
        #[cfg(feature = "archive")]
        if let Some(storage) = &mut self.storage {
            storage.append_instrument(tick, rows)?;
        }
        #[cfg(not(feature = "archive"))]
        let _ = rows;
        self.poisoned = false;
        Ok(())
    }

    fn final_hashes(&self, settlement: &crate::Settlement) -> Result<Hashes> {
        self.ensure_writable()?;
        settlement.validate()?;
        if settlement
            .formations
            .iter()
            .map(|f| (f.formation_id, f.team_id, f.max_experience))
            .ne(self
                .last_formations
                .iter()
                .map(|f| (f.formation_id, f.team_id, f.max_experience)))
        {
            return Err(Error::invalid(
                "settlement must contain every terminal formation with its identity and bar",
            ));
        }
        let settlement_bytes = canonical::encode(settlement)?;
        if self.tick_hashes.is_empty() {
            return Err(Error::invalid("an MCFR must contain at least tick 1"));
        }
        Ok(Hashes::from_raw(canonical::result_hash(
            &self.tick_hashes,
            &settlement_bytes,
        )))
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
        settlement: crate::Settlement,
        identities: Identities,
    ) -> Result<MemoryRecording> {
        let hashes = self.final_hashes(&settlement)?;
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
        identities.validate(Some(&catalog), &layout, &meta)?;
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

    fn meta(&self, settlement: crate::Settlement, hashes: &Hashes) -> Result<Meta> {
        let producer = self
            .producer
            .ok_or_else(|| Error::invalid("writer producer is unavailable"))?;
        let layout = self
            .layout
            .as_ref()
            .ok_or_else(|| Error::invalid("writer layout is unavailable"))?;
        let tick_count = u32::try_from(self.tick_hashes.len())
            .map_err(|_| Error::invalid("tick count overflow"))?;
        Meta::new(
            producer,
            layout.game_build.clone(),
            &self.context,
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
    pub fn finish(
        mut self,
        settlement: &crate::Settlement,
        identities: &Identities,
    ) -> Result<Hashes> {
        let hashes = self.final_hashes(settlement)?;
        if self.memory.is_some() {
            return Err(Error::invalid(
                "an in-memory recording requires finish_in_memory",
            ));
        }
        #[cfg(not(feature = "archive"))]
        {
            let _ = identities;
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

/// The layout a recording embeds, in canonical form, once it is checked
/// against the build and the durable context: its seed is the match seed and
/// its round the combat round.
fn embedded_layout(
    catalog: &Arc<CompiledCatalog>,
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
    catalog
        .canonical_layout_json(layout)
        .map_err(Error::invalid)?;
    Ok(layout.clone().normalized())
}
