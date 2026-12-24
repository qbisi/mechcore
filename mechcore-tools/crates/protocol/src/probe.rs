//! Sidecar diagnostic probe channels stored beside `.mcfr` recordings.
//!
//! Each probe capture writes a sibling `<stem>.probes/` directory containing
//! canonical `manifest.json` metadata bound to the recording's `result_hash`
//! and one ZSTD-compressed Parquet file (`<channel>.parquet`) per requested
//! channel. Core `mechcore-mcfr` stays completely free of reverse-engineering
//! schemas and `serde_arrow`.

use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use arrow_array::{Array, ArrayRef, RecordBatch, UInt32Array};
use arrow_schema::{DataType, Field, FieldRef, Schema, SchemaRef};
use mechcore_mcfr::{ObjectRef, QVec3};
use parquet::{
    arrow::{
        ArrowWriter, arrow_reader::ParquetRecordBatchReaderBuilder,
        arrow_writer::ArrowWriterOptions,
    },
    basic::{Compression, Encoding, ZstdLevel},
    file::properties::{EnabledStatistics, WriterProperties},
    schema::types::ColumnPath,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_arrow::schema::{SchemaLike, TracingOptions};
use tempfile::TempDir;

/// The column every probe channel Parquet file starts with.
pub const PROBE_TICK_COLUMN: &str = "tick";

/// Current sidecar probe manifest schema version.
pub const PROBE_SCHEMA_VERSION: u32 = 1;

const MANIFEST_FILE: &str = "manifest.json";
const TICKS_PER_ROW_GROUP: u64 = 1024;
const MAX_ROW_GROUP_ROWS: usize = 1_000_000;

/// Errors returned while writing or reading sidecar probe directories.
#[derive(Debug)]
pub enum ProbeError {
    Io(io::Error),
    Json(serde_json::Error),
    SerdeArrow(serde_arrow::Error),
    Arrow(arrow_schema::ArrowError),
    Parquet(parquet::errors::ParquetError),
    Invalid(String),
}

impl ProbeError {
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid(message.into())
    }
}

impl fmt::Display for ProbeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(formatter, "probe I/O error: {error}"),
            Self::Json(error) => write!(formatter, "probe JSON error: {error}"),
            Self::SerdeArrow(error) => write!(formatter, "probe schema/row error: {error}"),
            Self::Arrow(error) => write!(formatter, "probe Arrow error: {error}"),
            Self::Parquet(error) => write!(formatter, "probe Parquet error: {error}"),
            Self::Invalid(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for ProbeError {}

impl From<io::Error> for ProbeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for ProbeError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<serde_arrow::Error> for ProbeError {
    fn from(error: serde_arrow::Error) -> Self {
        Self::SerdeArrow(error)
    }
}

impl From<arrow_schema::ArrowError> for ProbeError {
    fn from(error: arrow_schema::ArrowError) -> Self {
        Self::Arrow(error)
    }
}

impl From<parquet::errors::ParquetError> for ProbeError {
    fn from(error: parquet::errors::ParquetError) -> Self {
        Self::Parquet(error)
    }
}

pub type ProbeResult<T> = std::result::Result<T, ProbeError>;

/// A row of one diagnostic probe channel.
pub trait ProbeRow: Serialize + DeserializeOwned {
    /// The channel's name, which is also its Parquet file stem.
    const CHANNEL: &'static str;
}

/// Whether a name is a valid probe channel identifier (`[a-z][a-z0-9_]*`, <= 64 bytes).
#[must_use]
pub fn valid_channel_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|next| next.is_ascii_lowercase() || next.is_ascii_digit() || next == '_')
}

/// Computes the sibling sidecar probe directory for a recording path.
///
/// If `recording` ends with `.mcfr`, returns `<parent>/<file_stem>.probes`;
/// otherwise returns `<parent>/<file_name>.probes`.
#[must_use]
pub fn sidecar_dir_for_recording(recording: &Path) -> PathBuf {
    let parent = recording.parent().unwrap_or_else(|| Path::new(""));
    let mut name: OsString = if recording.extension().and_then(OsStr::to_str) == Some("mcfr") {
        recording
            .file_stem()
            .map_or_else(|| OsString::from("recording"), OsStr::to_os_string)
    } else {
        recording
            .file_name()
            .map_or_else(|| OsString::from("recording"), OsStr::to_os_string)
    };
    name.push(".probes");
    parent.join(name)
}

/// Canonical manifest stored as `manifest.json` inside `<stem>.probes/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProbeManifest {
    pub schema_version: u32,
    pub recording_result_hash: String,
    pub game_build: String,
    pub producer: String,
    pub tick_count: u32,
    pub channels: Vec<String>,
}

impl ProbeManifest {
    fn validate(&self) -> ProbeResult<()> {
        if self.schema_version != PROBE_SCHEMA_VERSION {
            return Err(ProbeError::invalid(format!(
                "unsupported probe manifest schema_version {} (expected {PROBE_SCHEMA_VERSION})",
                self.schema_version
            )));
        }
        if self.recording_result_hash.trim().is_empty() {
            return Err(ProbeError::invalid(
                "probe manifest recording_result_hash must not be empty",
            ));
        }
        if self.game_build.trim().is_empty() {
            return Err(ProbeError::invalid(
                "probe manifest game_build must not be empty",
            ));
        }
        if self.producer.trim().is_empty() {
            return Err(ProbeError::invalid(
                "probe manifest producer must not be empty",
            ));
        }
        if self.tick_count == 0 {
            return Err(ProbeError::invalid(
                "probe manifest tick_count must be at least 1",
            ));
        }
        for channel in &self.channels {
            if !valid_channel_name(channel) {
                return Err(ProbeError::invalid(format!(
                    "probe manifest contains invalid channel name {channel:?}"
                )));
            }
        }
        if self.channels.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err(ProbeError::invalid(
                "probe manifest channels must be strictly sorted and unique",
            ));
        }
        Ok(())
    }
}

struct ChannelSchema {
    fields: Vec<FieldRef>,
    schema: SchemaRef,
}

impl ChannelSchema {
    fn of<R: ProbeRow>() -> ProbeResult<Self> {
        if !valid_channel_name(R::CHANNEL) {
            return Err(ProbeError::invalid(format!(
                "{:?} is not a valid probe channel name",
                R::CHANNEL
            )));
        }
        let fields = Vec::<FieldRef>::from_type::<R>(
            TracingOptions::default().enums_without_data_as_strings(true),
        )?;
        if fields.iter().any(|field| field.name() == PROBE_TICK_COLUMN) {
            return Err(ProbeError::invalid(format!(
                "probe channel {} defines its own {PROBE_TICK_COLUMN} field",
                R::CHANNEL
            )));
        }
        let mut columns = vec![Arc::new(Field::new(
            PROBE_TICK_COLUMN,
            DataType::UInt32,
            false,
        ))];
        columns.extend(fields.iter().cloned());
        Ok(Self {
            fields,
            schema: Arc::new(Schema::new(columns)),
        })
    }

    fn batch<R: ProbeRow>(&self, tick: u32, rows: &[R]) -> ProbeResult<RecordBatch> {
        let body = serde_arrow::to_record_batch(&self.fields, &rows)?;
        let mut columns: Vec<ArrayRef> = vec![Arc::new(UInt32Array::from(vec![tick; rows.len()]))];
        columns.extend(body.columns().iter().cloned());
        Ok(RecordBatch::try_new(Arc::clone(&self.schema), columns)?)
    }
}

struct ChannelWriter {
    schema: ChannelSchema,
    writer: Option<ArrowWriter<File>>,
}

/// Streaming writer for a sidecar `<stem>.probes/` directory.
///
/// Writes ZSTD-compressed `<channel>.parquet` files into a sibling temporary
/// directory, writes canonical `manifest.json` on [`Self::finish`], verifies
/// the staged directory with [`ProbeReader`], and atomically publishes it to
/// the target path. Dropping or calling [`Self::abort`] before [`Self::finish`]
/// deletes the temporary directory without touching the target.
pub struct ProbeWriter {
    target: PathBuf,
    force: bool,
    staging: Option<TempDir>,
    channels: BTreeMap<String, ChannelWriter>,
    last_tick: u32,
    poisoned: bool,
}

impl ProbeWriter {
    /// Creates a new streaming sidecar probe writer targeting `target_dir`.
    ///
    /// # Errors
    ///
    /// Fails if `target_dir` already exists and `force` is false, or if the
    /// sibling temporary staging directory cannot be created.
    pub fn create(target_dir: impl AsRef<Path>, force: bool) -> ProbeResult<Self> {
        let target = target_dir.as_ref().to_path_buf();
        if path_exists_no_follow(&target) && !force {
            return Err(ProbeError::invalid(format!(
                "refusing to overwrite existing probe directory {}",
                target.display()
            )));
        }
        let parent = target
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let staging = tempfile::Builder::new()
            .prefix(".probes-")
            .tempdir_in(parent)?;
        Ok(Self {
            target,
            force,
            staging: Some(staging),
            channels: BTreeMap::new(),
            last_tick: 0,
            poisoned: false,
        })
    }

    /// Streams one tick's rows for channel `R`.
    ///
    /// Even if `rows` is empty, opening the channel guarantees an empty
    /// schema-bearing `<channel>.parquet` file is published on [`Self::finish`].
    ///
    /// # Errors
    ///
    /// Fails if the writer is poisoned, `tick == 0`, `tick` moves backwards,
    /// or Parquet encoding fails.
    pub fn append<R: ProbeRow>(&mut self, tick: u32, rows: &[R]) -> ProbeResult<()> {
        if self.poisoned || self.staging.is_none() {
            return Err(ProbeError::invalid(
                "cannot append to a poisoned or aborted ProbeWriter",
            ));
        }
        self.poisoned = true;
        let result = self.append_inner(tick, rows);
        if result.is_ok() {
            self.poisoned = false;
        }
        result
    }

    fn append_inner<R: ProbeRow>(&mut self, tick: u32, rows: &[R]) -> ProbeResult<()> {
        if tick == 0 {
            return Err(ProbeError::invalid("probe row tick must be at least 1"));
        }
        if tick < self.last_tick {
            return Err(ProbeError::invalid(format!(
                "probe row tick {tick} precedes previous tick {}",
                self.last_tick
            )));
        }
        if self.last_tick > 0
            && u64::from(tick - 1) / TICKS_PER_ROW_GROUP
                > u64::from(self.last_tick - 1) / TICKS_PER_ROW_GROUP
        {
            for channel in self.channels.values_mut() {
                channel
                    .writer
                    .as_mut()
                    .ok_or_else(|| ProbeError::invalid("probe channel writer is closed"))?
                    .flush()?;
            }
        }
        let staging_path = self
            .staging
            .as_ref()
            .ok_or_else(|| ProbeError::invalid("probe staging directory is unavailable"))?
            .path()
            .to_path_buf();
        if !self.channels.contains_key(R::CHANNEL) {
            let schema = ChannelSchema::of::<R>()?;
            let writer = create_parquet_writer(
                staging_path.join(format!("{}.parquet", R::CHANNEL)),
                Arc::clone(&schema.schema),
            )?;
            self.channels.insert(
                R::CHANNEL.to_owned(),
                ChannelWriter {
                    schema,
                    writer: Some(writer),
                },
            );
        }
        if !rows.is_empty() {
            let channel = self
                .channels
                .get_mut(R::CHANNEL)
                .ok_or_else(|| ProbeError::invalid("probe channel was not opened"))?;
            let batch = channel.schema.batch(tick, rows)?;
            channel
                .writer
                .as_mut()
                .ok_or_else(|| ProbeError::invalid("probe channel writer is closed"))?
                .write(&batch)?;
        }
        self.last_tick = tick;
        Ok(())
    }

    /// Aborts the write and removes the temporary staging directory.
    pub fn abort(mut self) {
        self.poisoned = true;
        self.channels.clear();
        drop(self.staging.take());
    }

    /// Finalizes all Parquet files, writes canonical `manifest.json`, validates
    /// the staged directory, and atomically publishes it to the target path.
    ///
    /// # Errors
    ///
    /// Fails if the writer is poisoned, metadata is invalid, target already
    /// exists with `force == false`, or publishing fails.
    pub fn finish(
        mut self,
        recording_result_hash: impl Into<String>,
        game_build: impl Into<String>,
        producer: impl Into<String>,
        tick_count: u32,
    ) -> ProbeResult<PathBuf> {
        if self.poisoned || self.staging.is_none() {
            return Err(ProbeError::invalid(
                "cannot finish a poisoned or aborted ProbeWriter",
            ));
        }
        if self.last_tick > tick_count {
            return Err(ProbeError::invalid(format!(
                "probe rows reached tick {}, exceeding tick_count {tick_count}",
                self.last_tick
            )));
        }
        for channel in self.channels.values_mut() {
            channel
                .writer
                .take()
                .ok_or_else(|| ProbeError::invalid("probe channel writer is closed"))?
                .close()?;
        }
        let manifest = ProbeManifest {
            schema_version: PROBE_SCHEMA_VERSION,
            recording_result_hash: recording_result_hash.into(),
            game_build: game_build.into(),
            producer: producer.into(),
            tick_count,
            channels: self.channels.keys().cloned().collect(),
        };
        manifest.validate()?;
        let staging = self
            .staging
            .as_ref()
            .ok_or_else(|| ProbeError::invalid("probe staging directory is unavailable"))?;
        let manifest_bytes = encode_canonical_json(&manifest)?;
        let mut manifest_file = File::create(staging.path().join(MANIFEST_FILE))?;
        manifest_file.write_all(&manifest_bytes)?;
        manifest_file.sync_all()?;

        // Self-check staged directory before publishing.
        let _ = ProbeReader::open(staging.path())?;

        if path_exists_no_follow(&self.target) && !self.force {
            return Err(ProbeError::invalid(format!(
                "refusing to overwrite existing probe directory {}",
                self.target.display()
            )));
        }

        let staging_dir = self
            .staging
            .take()
            .ok_or_else(|| ProbeError::invalid("probe staging directory is unavailable"))?;
        publish_directory(staging_dir, &self.target, self.force)?;
        Ok(self.target)
    }
}

fn path_exists_no_follow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn publish_directory(staging: TempDir, target: &Path, force: bool) -> ProbeResult<()> {
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    if let Ok(target_meta) = fs::symlink_metadata(target) {
        if !force {
            return Err(ProbeError::invalid(format!(
                "refusing to overwrite existing probe directory {}",
                target.display()
            )));
        }
        // Allocate backup location before persisting staging so any tempdir
        // creation failure still cleans up `staging` automatically on drop.
        let backup = tempfile::Builder::new()
            .prefix(".probes-old-")
            .tempdir_in(parent)?;
        let backup_path = backup.keep();
        let _ = fs::remove_dir(&backup_path);
        let staged_path = staging.keep();
        if let Err(error) = fs::rename(target, &backup_path) {
            let _ = fs::remove_dir_all(&staged_path);
            return Err(error.into());
        }
        if let Err(error) = fs::rename(&staged_path, target) {
            let _ = fs::rename(&backup_path, target);
            let _ = fs::remove_dir_all(&staged_path);
            return Err(error.into());
        }
        if target_meta.file_type().is_dir() {
            let _ = fs::remove_dir_all(&backup_path);
        } else {
            let _ = fs::remove_file(&backup_path);
        }
        return Ok(());
    }

    let staged_path = staging.keep();
    if let Err(error) = fs::rename(&staged_path, target) {
        let _ = fs::remove_dir_all(&staged_path);
        return Err(error.into());
    }
    Ok(())
}

fn create_parquet_writer(path: PathBuf, schema: SchemaRef) -> ProbeResult<ArrowWriter<File>> {
    let properties = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::try_new(6)?))
        .set_dictionary_enabled(false)
        .set_max_row_group_row_count(Some(MAX_ROW_GROUP_ROWS))
        .set_statistics_enabled(EnabledStatistics::Chunk)
        .set_offset_index_disabled(true)
        .set_column_encoding(
            ColumnPath::from(PROBE_TICK_COLUMN),
            Encoding::DELTA_BINARY_PACKED,
        )
        .build();
    Ok(ArrowWriter::try_new_with_options(
        File::create(path)?,
        schema,
        ArrowWriterOptions::new()
            .with_properties(properties)
            .with_skip_arrow_metadata(true),
    )?)
}

fn encode_canonical_json<T: Serialize>(value: &T) -> ProbeResult<Vec<u8>> {
    let mut json = serde_json::to_value(value)?;
    json.sort_all_objects();
    Ok(serde_json::to_vec(&json)?)
}

struct OpenedChannel {
    file: File,
    schema: SchemaRef,
}

/// Validated reader for a sidecar `<stem>.probes/` directory.
pub struct ProbeReader {
    dir: PathBuf,
    manifest: ProbeManifest,
    channels: BTreeMap<String, OpenedChannel>,
}

impl ProbeReader {
    /// Opens and validates a sidecar probe directory.
    ///
    /// Rejects invalid or unsupported manifests, unexpected files or
    /// subdirectories, missing channel Parquet files, non-ZSTD compression, or
    /// channel schemas that do not start with required `tick: UINT32`.
    ///
    /// # Errors
    ///
    /// Returns [`ProbeError`] when the directory structure, manifest, or any
    /// Parquet channel fails validation.
    pub fn open(dir: impl AsRef<Path>) -> ProbeResult<Self> {
        let dir = dir.as_ref().to_path_buf();
        if !dir.is_dir() {
            return Err(ProbeError::invalid(format!(
                "probe directory does not exist or is not a directory: {}",
                dir.display()
            )));
        }
        // Scan directory entries first without following symlinks so no
        // symlinked `manifest.json` or `.parquet` file is ever read.
        let mut entries = BTreeSet::new();
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| ProbeError::invalid("probe directory contains non-UTF-8 filename"))?;
            let file_type = entry.file_type()?;
            if !file_type.is_file() {
                return Err(ProbeError::invalid(format!(
                    "probe directory {} contains unexpected non-file entry {name:?}",
                    dir.display()
                )));
            }
            entries.insert(name);
        }
        if !entries.remove(MANIFEST_FILE) {
            return Err(ProbeError::invalid(format!(
                "probe directory {} is missing {MANIFEST_FILE}",
                dir.display()
            )));
        }
        let manifest_path = dir.join(MANIFEST_FILE);
        if !fs::symlink_metadata(&manifest_path)?.file_type().is_file() {
            return Err(ProbeError::invalid(format!(
                "probe directory {} {MANIFEST_FILE} is not a regular file",
                dir.display()
            )));
        }
        let manifest_bytes = fs::read(&manifest_path)?;
        let manifest: ProbeManifest = serde_json::from_slice(&manifest_bytes)?;
        manifest.validate()?;

        let expected: BTreeSet<String> = manifest
            .channels
            .iter()
            .map(|channel| format!("{channel}.parquet"))
            .collect();
        if let Some(unexpected) = entries.difference(&expected).next() {
            return Err(ProbeError::invalid(format!(
                "probe directory {} contains unexpected file {unexpected:?}",
                dir.display()
            )));
        }
        if let Some(missing) = expected.difference(&entries).next() {
            return Err(ProbeError::invalid(format!(
                "probe directory {} is missing declared channel file {missing:?}",
                dir.display()
            )));
        }

        let mut channels = BTreeMap::new();
        for channel in &manifest.channels {
            let file_path = dir.join(format!("{channel}.parquet"));
            if !fs::symlink_metadata(&file_path)?.file_type().is_file() {
                return Err(ProbeError::invalid(format!(
                    "probe channel {channel} file is not a regular file"
                )));
            }
            let file = File::open(&file_path)?;
            let builder = ParquetRecordBatchReaderBuilder::try_new(file.try_clone()?)?;
            validate_channel_parquet(&builder, channel)?;
            channels.insert(
                channel.clone(),
                OpenedChannel {
                    file,
                    schema: Arc::clone(builder.schema()),
                },
            );
        }

        Ok(Self {
            dir,
            manifest,
            channels,
        })
    }

    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    #[must_use]
    pub const fn manifest(&self) -> &ProbeManifest {
        &self.manifest
    }

    #[must_use]
    pub fn channels(&self) -> &[String] {
        &self.manifest.channels
    }

    /// Returns the validated Arrow schema for `channel`.
    ///
    /// # Errors
    ///
    /// Fails if `channel` is not present in this probe directory.
    pub fn schema(&self, channel: &str) -> ProbeResult<SchemaRef> {
        self.channels
            .get(channel)
            .map(|opened| Arc::clone(&opened.schema))
            .ok_or_else(|| {
                ProbeError::invalid(format!(
                    "probe directory {} has no channel {channel:?}",
                    self.dir.display()
                ))
            })
    }

    /// Reads all Arrow record batches for `channel` from the file handle
    /// validated at [`Self::open`], checking that every row's `tick` falls
    /// within `1..=manifest.tick_count`.
    ///
    /// # Errors
    ///
    /// Fails if `channel` is absent, its Parquet file fails to decode, or any
    /// row carries a `tick` outside `1..=manifest.tick_count`.
    pub fn batches(&self, channel: &str) -> ProbeResult<Vec<RecordBatch>> {
        let opened = self.channels.get(channel).ok_or_else(|| {
            ProbeError::invalid(format!(
                "probe directory {} has no channel {channel:?}",
                self.dir.display()
            ))
        })?;
        let builder = ParquetRecordBatchReaderBuilder::try_new(opened.file.try_clone()?)?;
        validate_channel_parquet(&builder, channel)?;
        let tick_count = self.manifest.tick_count;
        let batches = builder
            .build()?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for batch in &batches {
            validate_batch_ticks(batch, channel, tick_count)?;
        }
        Ok(batches)
    }

    /// Decodes all typed rows for channel `R`, returning `Ok(None)` if the
    /// probe directory does not contain `R::CHANNEL`.
    ///
    /// # Errors
    ///
    /// Fails if decoding fails or any row carries a tick outside
    /// `1..=manifest.tick_count`.
    pub fn read_rows<R: ProbeRow>(&self) -> ProbeResult<Option<Vec<(u32, R)>>> {
        if !self.channels.contains_key(R::CHANNEL) {
            return Ok(None);
        }
        let tick_count = self.manifest.tick_count;
        let mut rows = Vec::new();
        for batch in self.batches(R::CHANNEL)? {
            for (tick, row) in decode_batch_rows::<R>(&batch)? {
                if tick == 0 || tick > tick_count {
                    return Err(ProbeError::invalid(format!(
                        "probe channel {} has a row at tick {tick}, outside 1..={tick_count}",
                        R::CHANNEL
                    )));
                }
                rows.push((tick, row));
            }
        }
        Ok(Some(rows))
    }
}

fn validate_channel_parquet(
    builder: &ParquetRecordBatchReaderBuilder<File>,
    channel: &str,
) -> ProbeResult<()> {
    let schema = builder.schema();
    let Some(first) = schema.fields().first() else {
        return Err(ProbeError::invalid(format!(
            "probe channel {channel} has no columns"
        )));
    };
    if first.name() != PROBE_TICK_COLUMN
        || *first.data_type() != DataType::UInt32
        || first.is_nullable()
    {
        return Err(ProbeError::invalid(format!(
            "probe channel {channel} must start with non-null UINT32 {PROBE_TICK_COLUMN} column"
        )));
    }
    for row_group in builder.metadata().row_groups() {
        for column in row_group.columns() {
            if !matches!(column.compression(), Compression::ZSTD(_)) {
                return Err(ProbeError::invalid(format!(
                    "probe channel {channel} column {} is not ZSTD compressed",
                    column.column_path().string()
                )));
            }
        }
    }
    Ok(())
}

fn validate_batch_ticks(batch: &RecordBatch, channel: &str, tick_count: u32) -> ProbeResult<()> {
    if batch.num_columns() == 0 || batch.schema().field(0).name() != PROBE_TICK_COLUMN {
        return Err(ProbeError::invalid(format!(
            "probe channel {channel} does not start with {PROBE_TICK_COLUMN}"
        )));
    }
    let ticks = batch
        .column(0)
        .as_any()
        .downcast_ref::<UInt32Array>()
        .filter(|ticks| ticks.null_count() == 0)
        .ok_or_else(|| {
            ProbeError::invalid(format!(
                "probe channel {channel} has a {PROBE_TICK_COLUMN} column that is not non-null u32"
            ))
        })?;
    for &tick in ticks.values() {
        if tick == 0 || tick > tick_count {
            return Err(ProbeError::invalid(format!(
                "probe channel {channel} has a row at tick {tick}, outside 1..={tick_count}"
            )));
        }
    }
    Ok(())
}

fn decode_batch_rows<R: ProbeRow>(batch: &RecordBatch) -> ProbeResult<Vec<(u32, R)>> {
    if batch.num_columns() == 0 || batch.schema().field(0).name() != PROBE_TICK_COLUMN {
        return Err(ProbeError::invalid(format!(
            "probe channel {} does not start with {PROBE_TICK_COLUMN}",
            R::CHANNEL
        )));
    }
    let ticks = batch
        .column(0)
        .as_any()
        .downcast_ref::<UInt32Array>()
        .filter(|ticks| ticks.null_count() == 0)
        .ok_or_else(|| {
            ProbeError::invalid(format!(
                "probe channel {} has a {PROBE_TICK_COLUMN} column that is not non-null u32",
                R::CHANNEL
            ))
        })?;
    let body = batch.project(&(1..batch.num_columns()).collect::<Vec<_>>())?;
    let rows: Vec<R> = serde_arrow::from_record_batch(&body)?;
    Ok(ticks.values().iter().copied().zip(rows).collect())
}

/// A diagnostic probe channel written to a sidecar `<stem>.probes/` directory
/// beside a recording. Channels combine freely, so one capture answers every
/// question asked of it without touching the `.mcfr` archive or content hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProbeChannel {
    /// Each unit's lock and its main skill's targets and state, every tick.
    TargetRefs,
    /// Every `SkillAttackableChecker.Check` call, with the skill before and after.
    SkillAttackableChecker,
    /// Every target search: its source, path and choice.
    TargetSearch,
    /// Each target search's best-scored candidates, a bounded few per search.
    TargetCandidate,
    /// One row per RVO solve: the agent's inputs, bias, traces and output.
    RvoSolve,
    /// Each solve's neighbour list, at most `maxNeighbours` rows per solve.
    RvoNeighbour,
    /// Each solve's VOs, field by field.
    RvoVo,
    /// Each projectile's reach check: how far from its owner it may be and
    /// still land, against where it stands.
    ProjectileReach,
    /// Each kill's search for the formations standing near enough to share its
    /// experience: which formations shared already, and which it added.
    ExpRange,
}

impl ProbeChannel {
    pub const ALL: [Self; 9] = [
        Self::TargetRefs,
        Self::SkillAttackableChecker,
        Self::TargetSearch,
        Self::TargetCandidate,
        Self::RvoSolve,
        Self::RvoNeighbour,
        Self::RvoVo,
        Self::ProjectileReach,
        Self::ExpRange,
    ];

    /// The channel's name, which is also its Parquet file stem in `<stem>.probes/`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetRefs => "target_refs",
            Self::SkillAttackableChecker => "skill_attackable_checker",
            Self::TargetSearch => "target_search",
            Self::TargetCandidate => "target_candidate",
            Self::RvoSolve => "rvo_solve",
            Self::RvoNeighbour => "rvo_neighbour",
            Self::RvoVo => "rvo_vo",
            Self::ProjectileReach => "projectile_reach",
            Self::ExpRange => "exp_range",
        }
    }
}

impl fmt::Display for ProbeChannel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// What a unit and its main skill were aiming at, and where the skill's state
/// machine stood, at a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetRefs {
    pub unit: ObjectRef,
    pub mech_lock_target: Option<ObjectRef>,
    pub normal_skill_fields_available: bool,
    pub skill_lock_target: Option<ObjectRef>,
    pub skill_attack_target: Option<ObjectRef>,
    /// The main skill's `SkillStateController` state, by class name.
    pub skill_state: Option<String>,
    /// Which of `SkillAttackController`'s phases is current: `before`,
    /// `attacking` or `after`, while the skill attacks.
    pub skill_attack_phase: Option<String>,
    /// `FightSkillBase.IsIdle`.
    pub skill_is_idle: Option<bool>,
}

impl ProbeRow for TargetRefs {
    const CHANNEL: &'static str = "target_refs";
}

/// One `SkillAttackableChecker.Check` call: whose skill, and what the skill
/// held and which state it was in on either side of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillAttackableCheck {
    pub invocation_ordinal: u64,
    pub source_actor: ObjectRef,
    /// The checked skill's index in its owner's `GetSkills()`: which of a
    /// grouped unit's slots made the call.
    pub skill_slot: Option<u16>,
    pub is_attacking_check: bool,
    pub before: CheckedSkill,
    pub after: CheckedSkill,
    pub check_return: bool,
}

impl ProbeRow for SkillAttackableCheck {
    const CHANNEL: &'static str = "skill_attackable_checker";
}

/// One projectile's reach check: the `FightCalculator.IsInRange3D` that
/// `FightProjectile.Update` asks right after `CalculateMaxMoveDistance`,
/// against what that returned. A projectile out of reach is released with no
/// damage, so this is what decides a shot spent on nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectileReach {
    pub projectile: ObjectRef,
    /// The `ISkillOwner` that released it, if the capture names it.
    pub owner: Option<ObjectRef>,
    /// `FightProjectile.moveRange`, raw `FPoint`.
    pub move_range_raw: i64,
    /// What `CalculateMaxMoveDistance` returned, raw, which is the range
    /// `IsInRange3D` is asked against.
    pub max_move_raw: i64,
    /// The `FightTransform.position3D` it measures from.
    pub transform_position: QVec3,
    /// The radius it subtracts, raw.
    pub radius_raw: i64,
    /// Where the projectile stands.
    pub position: QVec3,
    pub in_range: bool,
}

impl ProbeRow for ProjectileReach {
    const CHANNEL: &'static str = "projectile_reach";
}

/// One kill's search for the formations near enough to share its experience:
/// a call of `ExpSystem.AddRangeUnit`, which asks the killer's side's
/// `mechQuadtree` for a square `assistExpRange` wide around the target and
/// adds the formation of each unit it finds whose edge stands in range.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpRange {
    /// The unit or building killed.
    pub target: Option<ObjectRef>,
    /// The formations sharing before the search, those that hit the target,
    /// in the order the build lists them.
    pub before: Vec<u64>,
    /// The formations the search added, in the order it added them.
    pub added: Vec<u64>,
}

impl ProbeRow for ExpRange {
    const CHANNEL: &'static str = "exp_range";
}

/// A skill's lock, attack target, state and attack phase, read field by field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckedSkill {
    pub lock_target: Option<ObjectRef>,
    pub attack_target: Option<ObjectRef>,
    pub skill_state: Option<String>,
    pub skill_attack_phase: Option<String>,
    /// `FightSkill.attackTime`: the updates since the attack clock was last
    /// reset, which `CanPerformAttack` holds against `attackInterval`.
    pub attack_time: Option<i32>,
    /// `FightSkill.attackInterval`, in logic ticks.
    pub attack_interval: Option<i32>,
    /// `SkillAttackController.performCount`.
    pub perform_count: Option<i32>,
}

/// Which of the build's three ways a target search took.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetSearchPath {
    /// `ScoreRatingTargetSelector.Select` scoring on the main thread.
    Select,
    /// `Select` over 51 or more actors, scored by `ScoreRatingTargetSelectJob`
    /// on worker threads: the score terms are not seen, only the scores.
    SelectJob,
    /// A main skill's search batched for its whole team by
    /// `TeamScoreRatingTargetSelectJob` and read back by `TrySelect`.
    Team,
}

/// One target search: who searched, how, and what it chose. Its best
/// candidates are `target_candidate` rows with the same `search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetSearch {
    /// The search's ordinal within its tick, in the order searches returned.
    pub search: u32,
    /// The unit or building that searched; null for an attacker the
    /// recording does not hold.
    pub source: Option<ObjectRef>,
    /// The searching skill's index in its owner's `GetSkills()`; null when the
    /// unit or construction searched for itself.
    pub skill_slot: Option<u16>,
    pub path: TargetSearchPath,
    /// How many candidates were scored.
    pub candidates: u32,
    /// What the search returned, which may be the second best when the best
    /// is not visible.
    pub target: Option<ObjectRef>,
    pub nearest: Option<ObjectRef>,
}

impl ProbeRow for TargetSearch {
    const CHANNEL: &'static str = "target_search";
}

/// One of a search's best-scored candidates, lowest score first; at most
/// [`TARGET_CANDIDATES`] of them per search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetCandidate {
    pub search: u32,
    /// 0 for the lowest score, which the build calls best.
    pub rank: u32,
    /// Null for an actor the recording does not hold.
    pub candidate: Option<ObjectRef>,
    pub score_raw: i64,
    /// `CalculateScore`'s per-candidate arguments; null on the `select_job`
    /// path, whose worker threads compute them unseen.
    pub distance_raw: Option<i64>,
    pub distance_score_raw: Option<i64>,
    pub angle_raw: Option<i64>,
    pub angle_score_raw: Option<i64>,
    pub is_left_side: Option<bool>,
    /// `CalculateScore`'s per-search arguments: the range past which a
    /// candidate is penalised, and the rotation window a candidate in range
    /// must lie in (`Selector.CalculateRotationData`).
    pub max_attack_range_raw: Option<i64>,
    pub source_rotation_raw: Option<i64>,
    pub min_rotation_raw: Option<i64>,
    pub max_rotation_raw: Option<i64>,
}

impl ProbeRow for TargetCandidate {
    const CHANNEL: &'static str = "target_candidate";
}

/// How many of a search's candidates `target_candidate` keeps.
pub const TARGET_CANDIDATES: usize = 5;

/// A horizontal vector in RVO space, raw Q32.32 on each axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RvoVec {
    pub x: i64,
    pub y: i64,
}

/// How an RVO solve ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RvoExit {
    /// `locked`: speed 0, target the agent's own position; no neighbour is read.
    Locked,
    /// `manuallyControlled`: the solve returns before writing anything.
    Manual,
    /// The desired velocity lies outside every VO and is kept, biased.
    Free,
    /// The desired velocity lies inside a VO, and two gradient traces avoid it.
    Avoided,
}

/// One `RVOAgentFixed.CalculateVelocity`: what the agent brought to the solve
/// and what it left with. Its neighbours are `rvo_neighbour` rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RvoSolve {
    pub agent: ObjectRef,
    pub exit: RvoExit,
    pub position: RvoVec,
    pub elevation_raw: i64,
    pub height_raw: i64,
    pub current_velocity: RvoVec,
    /// `sync_desiredVelocity`, which the bias and both traces read.
    pub desired_velocity: RvoVec,
    /// `desiredTargetPointInVelocitySpace`.
    pub desired_target: RvoVec,
    pub desired_speed_raw: i64,
    pub max_speed_raw: i64,
    pub radius_outer_raw: i64,
    pub radius_inner_raw: i64,
    pub size: i32,
    pub priority_raw: i64,
    pub layer: i32,
    pub collides_with: i32,
    pub group: i32,
    pub ignore_same_group: bool,
    pub team_id: i32,
    pub team_radius_raw: i64,
    pub max_neighbours: i32,
    pub neighbour_count: u32,
    /// The desired velocity and target after `BiasDesiredVelocity`; absent
    /// for a locked or manual exit.
    pub biased_velocity: Option<RvoVec>,
    pub biased_target: Option<RvoVec>,
    /// The two `Trace`s of an avoided solve, each its best point and score.
    /// The first starts from the current velocity, the second from the biased
    /// desired one; the solve keeps the first only when it scores lower.
    pub first_trace_point: Option<RvoVec>,
    pub first_trace_score_raw: Option<i64>,
    pub second_trace_point: Option<RvoVec>,
    pub second_trace_score_raw: Option<i64>,
    /// `calculatedTargetPoint` and `calculatedSpeed` after the solve; absent
    /// for a manual exit, which writes neither.
    pub output_target: Option<RvoVec>,
    pub output_speed_raw: Option<i64>,
}

impl ProbeRow for RvoSolve {
    const CHANNEL: &'static str = "rvo_solve";
}

/// What `GenerateNeighbourAgentVOs` made of one neighbour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RvoNeighbourKind {
    /// Another RVO group: `GenerateOpponentVOs`.
    Opponent,
    /// The same group, both in one positive RVO team: the team radii summed.
    TeamRadius,
    /// The same group otherwise: inner or outer radii summed by size.
    SameGroup,
    /// The same group, and the neighbour lets it pass: no VO.
    IgnoredSameGroup,
    /// The vertical ranges do not overlap: no VO.
    OtherElevation,
}

/// One entry of an agent's neighbour list at a solve, at most
/// `max_neighbours` of them per solve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RvoNeighbour {
    pub agent: ObjectRef,
    /// Position in the neighbour list, nearest first.
    pub slot: u32,
    /// Null for an agent the recording does not hold: a map `FightCrystal`
    /// in neither side's building lists.
    pub neighbour: Option<ObjectRef>,
    pub distance_sq_raw: i64,
    pub kind: RvoNeighbourKind,
    /// The VO's index in the agent's buffer, for a kind that makes one.
    pub vo: Option<u32>,
    pub radius_raw: Option<i64>,
    pub colliding: Option<bool>,
    /// `VO.Gradient`'s weight at the desired velocity before the bias: how
    /// far it lies inside this VO. The largest positive one sets the bias.
    pub penetration_raw: Option<i64>,
    /// `VO.ScaledGradient`'s weight at the solve's output velocity, for an
    /// avoided solve. The largest is the VO that bound the solution.
    pub weight_raw: Option<i64>,
}

impl ProbeRow for RvoNeighbour {
    const CHANNEL: &'static str = "rvo_neighbour";
}

/// One VO of an agent's buffer at a solve, field by field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RvoVo {
    pub agent: ObjectRef,
    pub vo: u32,
    pub line1: RvoVec,
    pub line2: RvoVec,
    pub dir1: RvoVec,
    pub dir2: RvoVec,
    pub cutoff_line: RvoVec,
    pub cutoff_dir: RvoVec,
    pub circle_center: RvoVec,
    pub colliding: bool,
    pub radius_raw: i64,
    pub weight_factor_raw: i64,
    pub weight_bonus_raw: i64,
    pub segment_start: RvoVec,
    pub segment_end: RvoVec,
    pub segment: bool,
}

impl ProbeRow for RvoVo {
    const CHANNEL: &'static str = "rvo_vo";
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_mcfr::ObjectKind;

    #[test]
    fn channel_names_match_probe_row_constants() {
        let row_channels = [
            (ProbeChannel::TargetRefs, TargetRefs::CHANNEL),
            (
                ProbeChannel::SkillAttackableChecker,
                SkillAttackableCheck::CHANNEL,
            ),
            (ProbeChannel::TargetSearch, TargetSearch::CHANNEL),
            (ProbeChannel::TargetCandidate, TargetCandidate::CHANNEL),
            (ProbeChannel::RvoSolve, RvoSolve::CHANNEL),
            (ProbeChannel::RvoNeighbour, RvoNeighbour::CHANNEL),
            (ProbeChannel::RvoVo, RvoVo::CHANNEL),
            (ProbeChannel::ProjectileReach, ProjectileReach::CHANNEL),
            (ProbeChannel::ExpRange, ExpRange::CHANNEL),
        ];
        assert_eq!(row_channels.len(), ProbeChannel::ALL.len());
        for (channel, row_name) in row_channels {
            assert_eq!(channel.as_str(), row_name);
            assert!(valid_channel_name(row_name));
        }
    }

    #[test]
    fn sidecar_dir_derives_expected_paths() {
        assert_eq!(
            sidecar_dir_for_recording(Path::new("/tmp/fight.mcfr")),
            PathBuf::from("/tmp/fight.probes")
        );
        assert_eq!(
            sidecar_dir_for_recording(Path::new("/tmp/a.b.mcfr")),
            PathBuf::from("/tmp/a.b.probes")
        );
        assert_eq!(
            sidecar_dir_for_recording(Path::new("/tmp/fight.bin")),
            PathBuf::from("/tmp/fight.bin.probes")
        );
        assert_eq!(
            sidecar_dir_for_recording(Path::new("fight.mcfr")),
            PathBuf::from("fight.probes")
        );
    }

    #[test]
    fn writer_and_reader_roundtrip_including_empty_channels_and_force_replace() {
        let temp = tempfile::tempdir().unwrap();
        let target = sidecar_dir_for_recording(&temp.path().join("sample.mcfr"));

        let mut writer = ProbeWriter::create(&target, false).unwrap();
        let refs = [TargetRefs {
            unit: ObjectRef::new(ObjectKind::Unit, 1),
            mech_lock_target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            normal_skill_fields_available: true,
            skill_lock_target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            skill_attack_target: None,
            skill_state: Some("SkillIdleState".into()),
            skill_attack_phase: None,
            skill_is_idle: Some(true),
        }];
        let exp = [ExpRange {
            target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
            before: vec![1],
            added: vec![2, 3],
        }];
        writer.append(1, &refs).unwrap();
        writer.append(2, &exp).unwrap();
        writer.append::<ProjectileReach>(2, &[]).unwrap();
        let published = writer
            .finish("abc123", "2.0.0", "game", 5)
            .expect("publish probe dir");
        assert_eq!(published, target);

        let reader = ProbeReader::open(&target).unwrap();
        assert_eq!(
            reader.manifest(),
            &ProbeManifest {
                schema_version: 1,
                recording_result_hash: "abc123".into(),
                game_build: "2.0.0".into(),
                producer: "game".into(),
                tick_count: 5,
                channels: vec![
                    "exp_range".into(),
                    "projectile_reach".into(),
                    "target_refs".into(),
                ],
            }
        );
        assert_eq!(
            reader.read_rows::<TargetRefs>().unwrap(),
            Some(vec![(1, refs[0].clone())])
        );
        assert_eq!(
            reader.read_rows::<ExpRange>().unwrap(),
            Some(vec![(2, exp[0].clone())])
        );
        assert_eq!(
            reader.read_rows::<ProjectileReach>().unwrap(),
            Some(Vec::new())
        );
        assert_eq!(reader.read_rows::<RvoSolve>().unwrap(), None);

        // Without force, overwriting fails.
        assert!(ProbeWriter::create(&target, false).is_err());

        // With force, replaces cleanly.
        let mut overwrite_writer = ProbeWriter::create(&target, true).unwrap();
        overwrite_writer.append::<RvoVo>(1, &[]).unwrap();
        overwrite_writer
            .finish("def456", "2.0.0", "simulator", 3)
            .unwrap();
        let reopened = ProbeReader::open(&target).unwrap();
        assert_eq!(reopened.channels(), ["rvo_vo"]);
        assert_eq!(reopened.manifest().recording_result_hash, "def456");
    }

    #[test]
    fn abort_and_drop_clean_up_staging_directory() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("aborted.probes");
        let mut writer = ProbeWriter::create(&target, false).unwrap();
        writer.append::<TargetRefs>(1, &[]).unwrap();
        writer.abort();
        assert!(!target.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);

        // Drop without finish also cleans up.
        {
            let mut dropped = ProbeWriter::create(&target, false).unwrap();
            dropped.append::<TargetRefs>(1, &[]).unwrap();
        }
        assert!(!target.exists());
        assert_eq!(fs::read_dir(temp.path()).unwrap().count(), 0);
    }

    #[test]
    fn reader_rejects_unexpected_files_missing_channels_and_bad_manifest() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("bad.probes");
        let mut writer = ProbeWriter::create(&target, false).unwrap();
        writer.append::<TargetRefs>(1, &[]).unwrap();
        writer.finish("abc123", "2.0.0", "game", 1).unwrap();

        // Unexpected file is rejected.
        fs::write(target.join("stray.txt"), b"nope").unwrap();
        assert!(ProbeReader::open(&target).is_err());
        fs::remove_file(target.join("stray.txt")).unwrap();
        assert!(ProbeReader::open(&target).is_ok());

        // Missing declared channel file is rejected.
        fs::remove_file(target.join("target_refs.parquet")).unwrap();
        assert!(ProbeReader::open(&target).is_err());

        // Bad schema_version is rejected.
        let bad_manifest = serde_json::json!({
            "schema_version": 99,
            "recording_result_hash": "abc",
            "game_build": "2.0.0",
            "producer": "game",
            "tick_count": 1,
            "channels": []
        });
        fs::write(
            target.join(MANIFEST_FILE),
            serde_json::to_vec(&bad_manifest).unwrap(),
        )
        .unwrap();
        assert!(ProbeReader::open(&target).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn writer_and_reader_handle_symlinks_safely() {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir().unwrap();

        // 1. Dangling symlink at target is refused without force and replaced with force.
        let dangling = temp.path().join("dangling.probes");
        symlink(temp.path().join("nonexistent"), &dangling).unwrap();
        assert!(ProbeWriter::create(&dangling, false).is_err());
        let mut writer = ProbeWriter::create(&dangling, true).unwrap();
        writer.append::<TargetRefs>(1, &[]).unwrap();
        writer.finish("abc", "2.0.0", "game", 1).unwrap();
        assert!(
            fs::symlink_metadata(&dangling)
                .unwrap()
                .file_type()
                .is_dir()
        );
        assert!(ProbeReader::open(&dangling).is_ok());

        // 2. Live symlink-to-directory at target is unlinked on force replace without
        //    deleting the target directory's contents or leaking `.probes-old-*`.
        let real_dir = temp.path().join("real-target");
        fs::create_dir_all(&real_dir).unwrap();
        fs::write(real_dir.join("keep.txt"), b"important").unwrap();
        let sym_target = temp.path().join("sym.probes");
        symlink(&real_dir, &sym_target).unwrap();
        let mut writer = ProbeWriter::create(&sym_target, true).unwrap();
        writer.append::<TargetRefs>(1, &[]).unwrap();
        writer.finish("abc", "2.0.0", "game", 1).unwrap();
        assert!(
            fs::symlink_metadata(&sym_target)
                .unwrap()
                .file_type()
                .is_dir()
        );
        assert_eq!(fs::read(real_dir.join("keep.txt")).unwrap(), b"important");
        for entry in fs::read_dir(temp.path()).unwrap() {
            let name = entry.unwrap().file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".probes-old-"), "leaked backup {name}");
        }

        // 3. Symlinked manifest.json inside a probe dir is rejected before reading.
        let outside_manifest = temp.path().join("outside-manifest.json");
        fs::write(
            &outside_manifest,
            serde_json::to_vec(&ProbeManifest {
                schema_version: 1,
                recording_result_hash: "abc".into(),
                game_build: "2.0.0".into(),
                producer: "game".into(),
                tick_count: 1,
                channels: Vec::new(),
            })
            .unwrap(),
        )
        .unwrap();
        let sym_manifest_dir = temp.path().join("sym-manifest.probes");
        fs::create_dir_all(&sym_manifest_dir).unwrap();
        symlink(&outside_manifest, sym_manifest_dir.join(MANIFEST_FILE)).unwrap();
        let err = ProbeReader::open(&sym_manifest_dir)
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("non-file entry"), "{err}");
    }

    #[test]
    fn batches_rejects_rows_with_ticks_outside_manifest_range() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("oob-tick.probes");
        let mut writer = ProbeWriter::create(&target, false).unwrap();
        writer
            .append(
                2,
                &[ExpRange {
                    target: None,
                    before: vec![1],
                    added: vec![2],
                }],
            )
            .unwrap();
        writer.finish("abc", "2.0.0", "game", 2).unwrap();

        // Lower manifest.tick_count to 1 so the stored tick=2 row is out of bounds.
        let manifest_path = target.join(MANIFEST_FILE);
        let mut manifest: ProbeManifest =
            serde_json::from_slice(&fs::read(&manifest_path).unwrap()).unwrap();
        manifest.tick_count = 1;
        fs::write(&manifest_path, encode_canonical_json(&manifest).unwrap()).unwrap();

        let reader = ProbeReader::open(&target).unwrap();
        let err = reader.batches("exp_range").unwrap_err().to_string();
        assert!(err.contains("outside 1..=1"), "{err}");
    }

    #[test]
    fn reader_retains_validated_file_handles_across_concurrent_replace() {
        let temp = tempfile::tempdir().unwrap();
        let target = temp.path().join("toctou.probes");

        let mut writer = ProbeWriter::create(&target, false).unwrap();
        writer
            .append(
                1,
                &[ExpRange {
                    target: None,
                    before: vec![1],
                    added: vec![10],
                }],
            )
            .unwrap();
        writer.finish("hash_a", "2.0.0", "game", 1).unwrap();

        let reader = ProbeReader::open(&target).unwrap();

        // Concurrently replace the directory on disk after open().
        let mut replacer = ProbeWriter::create(&target, true).unwrap();
        replacer
            .append(
                1,
                &[ExpRange {
                    target: None,
                    before: vec![2],
                    added: vec![99],
                }],
            )
            .unwrap();
        replacer.finish("hash_b", "2.0.0", "game", 1).unwrap();

        // The already-opened reader still reads the original handle's rows.
        assert_eq!(reader.manifest().recording_result_hash, "hash_a");
        assert_eq!(
            reader.read_rows::<ExpRange>().unwrap(),
            Some(vec![(
                1,
                ExpRange {
                    target: None,
                    before: vec![1],
                    added: vec![10],
                }
            )])
        );
    }
}
