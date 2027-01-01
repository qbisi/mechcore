use std::borrow::Cow;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::{
    fs,
    path::{Path, PathBuf},
};

use mechcore_document::{CompiledRules, Layout};
use tempfile::TempPath;

use crate::parquet_storage::{self, StorageWriter};
use crate::{
    DurableContext, Error, FrameHeader, FrameSink, Hashes, Identities, IdentityDelta,
    IdentityDeltaTracker, Meta, Producer, Result, Settlement, TickFrame, TickHashes,
    TransitionEvents, WorldSnapshot,
};
use mechcore_frame::{
    SinkState,
    hash::{self, TrajectoryHasher},
};

/// A failed append invalidates the recording. No further tick or final result
/// can be accepted after that failure.
pub struct McfrWriter {
    target: PathBuf,
    catalog: Arc<CompiledRules>,
    layout: Layout,
    archive: Option<Archive>,
    hasher: TrajectoryHasher,
    state: SinkState,
    deltas: IdentityDeltaTracker,
}

/// Created together on start and dropped together on abort.
struct Archive {
    storage: StorageWriter,
    temporary: TempPath,
    producer: Producer,
    context: DurableContext,
}

impl McfrWriter {
    /// Creates an unstarted archive writer ready to be driven via [`FrameSink`].
    ///
    /// No temporary files are created until [`FrameSink::on_start`] succeeds;
    /// aborting or dropping before [`FrameSink::on_finish`] never publishes
    /// `path`.
    #[must_use]
    pub fn for_archive(
        path: impl AsRef<Path>,
        catalog: Arc<CompiledRules>,
        layout: Layout,
    ) -> Self {
        Self {
            target: path.as_ref().to_path_buf(),
            catalog,
            layout,
            archive: None,
            hasher: TrajectoryHasher::default(),
            state: SinkState::Ready,
            deltas: IdentityDeltaTracker::default(),
        }
    }

    /// Starts an empty MCFR container validated against an explicit [`CompiledRules`].
    ///
    /// # Errors
    ///
    /// Returns an error for invalid context, an existing target, or a Parquet initialization
    /// failure.
    pub fn create_with(
        path: impl AsRef<Path>,
        producer: Producer,
        catalog: &Arc<CompiledRules>,
        context: &DurableContext,
        layout: &Layout,
    ) -> Result<Self> {
        let embedded = embedded_layout(catalog, context, layout)?;
        let mut writer = Self::for_archive(path, Arc::clone(catalog), embedded);
        let build = catalog
            .require_compat_build()
            .map_err(Error::invalid)?
            .to_owned();
        let header = FrameHeader {
            producer,
            game_build: build,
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
        let next = self.hasher.next_tick()?;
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
        let next = self.hasher.next_tick()?;
        self.record_canonical_tick(next, Cow::Borrowed(state), events)
    }

    fn record_canonical_tick(
        &mut self,
        tick: u32,
        state: Cow<'_, WorldSnapshot>,
        events: &TransitionEvents,
    ) -> Result<TickHashes> {
        self.begin_append()?;
        let tick_hash = self.hasher.append(tick, state.as_ref(), events)?;
        self.archive
            .as_mut()
            .ok_or_else(|| Error::invalid("archive has not started"))?
            .storage
            .append_tick(tick, state.into_owned(), events, tick_hash)?;
        self.state = SinkState::Streaming;
        Ok(TickHashes {
            tick_hash: hash::hex(&tick_hash),
        })
    }

    /// Finalizes the timeline hash and atomically publishes the container.
    ///
    /// # Errors
    ///
    /// Returns an error when no tick was written, after any append failure, or if metadata
    /// finalization and atomic publication fail.
    pub fn finish(self, settlement: &Settlement, identities: &Identities) -> Result<Hashes> {
        self.ensure_writable()?;
        let hashes = self.hasher.finish(settlement)?;
        self.deltas.verify_subset_of(identities)?;
        let archive = self
            .archive
            .ok_or_else(|| Error::invalid("archive has not started"))?;
        let meta = Meta::new(
            archive.producer,
            self.layout.game_build.clone(),
            &archive.context,
            settlement.clone(),
            &hashes,
            self.hasher.tick_count(),
        )?;
        let directory = archive
            .storage
            .finish(&self.catalog, &meta, &self.layout, identities)?;
        parquet_storage::package_members(directory.path(), &archive.temporary)?;
        if parquet_storage::StorageReader::verify_with(&archive.temporary, &self.catalog)? != hashes
        {
            return Err(Error::invalid(
                "published MCFR hashes differ after structural verification",
            ));
        }
        archive
            .temporary
            .persist_noclobber(self.target)
            .map_err(|error| Error::Io(error.error))?;
        Ok(hashes)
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
        let target = &self.target;
        if target.exists() {
            return Err(mechcore_frame::Error::invalid(format!(
                "refusing to overwrite existing MCFR {}",
                target.display()
            )));
        }
        self.layout = embedded_layout_for_header(&self.catalog, header, &self.layout)
            .map_err(Error::into_frame_error)?;
        let parent = target.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|e| mechcore_frame::Error::internal(e.to_string()))?;
        let temporary = tempfile::Builder::new()
            .prefix(".mcfr-")
            .suffix(".zip.part")
            .tempfile_in(parent)
            .map_err(|e| mechcore_frame::Error::internal(e.to_string()))?
            .into_temp_path();
        let storage = StorageWriter::create(parent).map_err(Error::into_frame_error)?;
        self.archive = Some(Archive {
            temporary,
            storage,
            producer: header.producer,
            context: header.context.clone(),
        });
        self.state = SinkState::Streaming;
        Ok(())
    }

    fn on_identity_delta(
        &mut self,
        tick: u32,
        delta: &IdentityDelta,
    ) -> mechcore_frame::Result<()> {
        self.begin_append().map_err(Error::into_frame_error)?;
        let current = self.hasher.tick_count();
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
    let expected = catalog.require_compat_build().map_err(Error::invalid)?;
    context.validate()?;
    if layout.game_build != expected {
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
