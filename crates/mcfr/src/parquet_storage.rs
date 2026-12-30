use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use crate::{
    Identities, Meta,
    metadata::{MAX_HEADER_BYTES, decode_json, encode_json},
};
use arrow_array::{
    Array, ArrayRef, BooleanArray, FixedSizeBinaryArray, Int32Array, Int64Array, ListArray,
    RecordBatch, StructArray, UInt8Array, UInt16Array, UInt32Array, UInt64Array,
};
use arrow_buffer::{NullBuffer, OffsetBuffer, ScalarBuffer};
use arrow_schema::{DataType, Field, Fields, Schema, SchemaRef};
use bytes::Bytes;
use mechcore_document::{CompiledCatalog, Layout};
use parquet::{
    arrow::{
        ArrowWriter, arrow_reader::ParquetRecordBatchReaderBuilder,
        arrow_writer::ArrowWriterOptions,
    },
    basic::{Compression, Encoding, ZstdLevel},
    file::{
        properties::{EnabledStatistics, WriterProperties},
        reader::{ChunkReader, Length},
    },
    schema::types::ColumnPath,
};
use tempfile::TempDir;
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{
    AttackPhase, BuffDataKind, BuffDataRef, BuffState, BuildingSkill, BuildingState,
    BuildingWeapon, ControlState, DamageStatistics, Domain, EnabledSkill, Error, Event,
    FormationState, GaugeI32, Hashes, LiveUnitState, MCFR_FORMAT, MotionState, ObjectKind,
    ObjectRef, PersonalShieldState, ProjectileState, QPlanar, QPose, QVec3, RebirthState,
    RecorderKind, Result, ShieldControllerState, ShieldRoundPolicy, ShieldSourceKind, ShieldState,
    SkillMachineState, SkillState, TerrainApplicationState, TerrainEffectClock, TerrainGridState,
    TerrainLogicLifetime, TerrainState, TerrainType, TransitionEvents, Visibility, WeaponState,
    WorldSnapshot, canonical,
    event_table::{batch_events, event_batch, event_schema},
};

pub(crate) mod tables;

/// The members every recording holds.
const REQUIRED_MEMBERS: [&str; 4] = [
    "meta.json",
    "layout.json",
    "identities.json",
    "ticks.parquet",
];

/// The per-tick tables, in container order. A table no row was written to is
/// left out, and reads as having none.
const TABLE_MEMBERS: [&str; 9] = [
    "units.parquet",
    "rebirths.parquet",
    "projectiles.parquet",
    "buildings.parquet",
    "shields.parquet",
    "terrains.parquet",
    "statistics.parquet",
    "formations.parquet",
    "events.parquet",
];

const TICKS_PER_ROW_GROUP: u64 = 1024;
#[cfg(not(test))]
const ROWS_PER_TICK_GROUP: usize = 1024;

/// Hand each table to Arrow in bounded batches while the simulation is
/// running. Only tick boundaries and the Parquet row limit end a row group.
const ROWS_PER_BATCH: usize = 8192;

#[cfg(not(test))]
const fn ticks_per_row_group() -> u64 {
    TICKS_PER_ROW_GROUP
}

#[cfg(not(test))]
const fn rows_per_tick_group() -> usize {
    ROWS_PER_TICK_GROUP
}

#[cfg(not(test))]
const fn rows_per_batch() -> usize {
    ROWS_PER_BATCH
}

#[cfg(test)]
thread_local! {
    static TEST_LIMITS: std::cell::Cell<(u64, usize)> =
        const { std::cell::Cell::new((TICKS_PER_ROW_GROUP, ROWS_PER_BATCH)) };
}

#[cfg(test)]
fn ticks_per_row_group() -> u64 {
    TEST_LIMITS.with(|limits| limits.get().0)
}

#[cfg(test)]
fn rows_per_tick_group() -> usize {
    usize::try_from(ticks_per_row_group()).unwrap()
}

#[cfg(test)]
fn rows_per_batch() -> usize {
    TEST_LIMITS.with(|limits| limits.get().1)
}

pub(crate) struct StorageWriter {
    directory: TempDir,
    units: Option<ArrowWriter<File>>,
    rebirths: Option<ArrowWriter<File>>,
    projectiles: Option<ArrowWriter<File>>,
    buildings: Option<ArrowWriter<File>>,
    shields: Option<ArrowWriter<File>>,
    statistics: Option<ArrowWriter<File>>,
    formations: Option<ArrowWriter<File>>,
    terrains: Option<ArrowWriter<File>>,
    unit_rows: Vec<(u32, LiveUnitState)>,
    rebirth_rows: Vec<(u32, RebirthState)>,
    projectile_rows: Vec<(u32, ProjectileState)>,
    building_rows: Vec<(u32, BuildingState)>,
    shield_rows: Vec<(u32, ShieldState)>,
    statistic_rows: Vec<(u32, DamageStatistics)>,
    formation_rows: Vec<(u32, FormationState)>,
    terrain_rows: Vec<(u32, TerrainState)>,
    event_rows: Vec<(u32, u32, Event)>,
    events: Option<ArrowWriter<File>>,
    tick_hashes: Vec<[u8; canonical::HASH_BYTES]>,
}

impl StorageWriter {
    pub(crate) fn create(parent: &Path) -> Result<Self> {
        let directory = tempfile::Builder::new()
            .prefix(".mcfr-members-")
            .tempdir_in(parent)?;
        Ok(Self {
            directory,
            units: None,
            rebirths: None,
            projectiles: None,
            buildings: None,
            shields: None,
            statistics: None,
            formations: None,
            terrains: None,
            unit_rows: Vec::new(),
            rebirth_rows: Vec::new(),
            projectile_rows: Vec::new(),
            building_rows: Vec::new(),
            shield_rows: Vec::new(),
            statistic_rows: Vec::new(),
            formation_rows: Vec::new(),
            terrain_rows: Vec::new(),
            event_rows: Vec::new(),
            events: None,
            tick_hashes: Vec::new(),
        })
    }

    fn append_state(&mut self, tick: u32, state: WorldSnapshot) {
        self.unit_rows
            .extend(state.live_units.into_iter().map(|row| (tick, row)));
        self.rebirth_rows
            .extend(state.rebirths.into_iter().map(|row| (tick, row)));
        self.projectile_rows
            .extend(state.projectiles.into_iter().map(|row| (tick, row)));
        self.building_rows
            .extend(state.buildings.into_iter().map(|row| (tick, row)));
        self.shield_rows
            .extend(state.shields.into_iter().map(|row| (tick, row)));
        self.terrain_rows
            .extend(state.terrains.into_iter().map(|row| (tick, row)));
        self.statistic_rows
            .extend(state.statistics.into_iter().map(|row| (tick, row)));
        self.formation_rows
            .extend(state.formations.into_iter().map(|row| (tick, row)));
    }

    pub(crate) fn append_tick(
        &mut self,
        tick: u32,
        state: WorldSnapshot,
        events: &TransitionEvents,
        tick_hash: [u8; canonical::HASH_BYTES],
    ) -> Result<()> {
        self.append_state(tick, state);
        for (ordinal, event) in events.events.iter().cloned().enumerate() {
            self.event_rows.push((
                tick,
                u32::try_from(ordinal).map_err(|_| Error::invalid("event ordinal overflow"))?,
                event,
            ));
        }
        self.tick_hashes.push(tick_hash);
        self.write_batches((u64::from(tick) + 1).is_multiple_of(ticks_per_row_group()))
    }

    fn write_batches(&mut self, end_group: bool) -> Result<()> {
        let directory = self.directory.path();
        write_buffer(
            directory,
            &mut self.units,
            Track::Units,
            &mut self.unit_rows,
            unit_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.rebirths,
            Track::Rebirths,
            &mut self.rebirth_rows,
            rebirth_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.projectiles,
            Track::Projectiles,
            &mut self.projectile_rows,
            projectile_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.buildings,
            Track::Buildings,
            &mut self.building_rows,
            building_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.shields,
            Track::Shields,
            &mut self.shield_rows,
            shield_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.terrains,
            Track::Terrains,
            &mut self.terrain_rows,
            terrain_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.statistics,
            Track::Statistics,
            &mut self.statistic_rows,
            statistic_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.formations,
            Track::Formations,
            &mut self.formation_rows,
            formation_batch,
            end_group,
        )?;
        write_buffer(
            directory,
            &mut self.events,
            Track::Events,
            &mut self.event_rows,
            event_batch,
            end_group,
        )?;
        Ok(())
    }

    pub(crate) fn finish(
        mut self,
        catalog: &Arc<CompiledCatalog>,
        meta: &Meta,
        layout: &Layout,
        identities: &Identities,
    ) -> Result<TempDir> {
        self.write_batches(true)?;
        // A table nothing was written to is left out of the container.
        for table in [
            &mut self.units,
            &mut self.rebirths,
            &mut self.projectiles,
            &mut self.buildings,
            &mut self.shields,
            &mut self.terrains,
            &mut self.statistics,
            &mut self.formations,
            &mut self.events,
        ] {
            if let Some(writer) = table.take() {
                writer.close()?;
            }
        }
        for (name, bytes) in [
            ("meta.json", encode_json(meta)?),
            (
                "layout.json",
                catalog
                    .canonical_layout_json(layout)
                    .map_err(Error::invalid)?
                    .into_bytes(),
            ),
            ("identities.json", encode_json(identities)?),
        ] {
            let mut file = File::create(self.directory.path().join(name))?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        let mut ticks = create_member(
            self.directory.path().join("ticks.parquet"),
            Arc::new(Schema::new(tick_fields())),
            Track::Ticks,
        )?;
        let tick_group = rows_per_tick_group();
        for start in (0..self.tick_hashes.len()).step_by(tick_group) {
            let end = (start + tick_group).min(self.tick_hashes.len());
            let batch = tick_batch(start, &self.tick_hashes[start..end])?;
            ticks.write(&batch)?;
            ticks.flush()?;
        }
        ticks.close()?;
        Ok(self.directory)
    }
}

/// Feed a table independently of the others, opening its member on the
/// first rows. A group can end exactly on a previous batch boundary.
fn write_buffer<T>(
    directory: &Path,
    writer: &mut Option<ArrowWriter<File>>,
    track: Track,
    rows: &mut Vec<T>,
    encode: fn(&[T]) -> Result<Option<RecordBatch>>,
    end_group: bool,
) -> Result<()> {
    if !end_group && rows.len() < rows_per_batch() {
        return Ok(());
    }
    if let Some(batch) = encode(rows)? {
        if writer.is_none() {
            let (name, schema) = track
                .table()
                .ok_or_else(|| Error::invalid("a row group was written to a non-table member"))?;
            *writer = Some(create_member(directory.join(name), schema, track)?);
        }
        writer
            .as_mut()
            .ok_or_else(|| Error::invalid("Parquet member writer is closed"))?
            .write(&batch)?;
        rows.clear();
    }
    if end_group && let Some(writer) = writer {
        writer.flush()?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Track {
    Ticks,
    Units,
    Rebirths,
    Projectiles,
    Buildings,
    Shields,
    Terrains,
    Statistics,
    Formations,
    Events,
}

impl Track {
    /// The member a table is stored in and its schema; `None` for the members
    /// that are not a per-tick table.
    fn table(self) -> Option<(&'static str, SchemaRef)> {
        match self {
            Self::Units => Some(("units.parquet", unit_schema())),
            Self::Rebirths => Some(("rebirths.parquet", rebirth_schema())),
            Self::Projectiles => Some(("projectiles.parquet", projectile_schema())),
            Self::Buildings => Some(("buildings.parquet", building_schema())),
            Self::Shields => Some(("shields.parquet", shield_schema())),
            Self::Terrains => Some(("terrains.parquet", terrain_schema())),
            Self::Statistics => Some(("statistics.parquet", statistic_schema())),
            Self::Formations => Some(("formations.parquet", formation_schema())),
            Self::Events => Some(("events.parquet", event_schema())),
            Self::Ticks => None,
        }
    }
}

fn create_member(path: PathBuf, schema: SchemaRef, track: Track) -> Result<ArrowWriter<File>> {
    let properties = writer_properties(track)?;
    Ok(ArrowWriter::try_new_with_options(
        File::create(path)?,
        schema,
        ArrowWriterOptions::new()
            .with_properties(properties)
            .with_skip_arrow_metadata(true),
    )?)
}

fn writer_properties(track: Track) -> Result<WriterProperties> {
    let mut builder = WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::try_new(6)?))
        .set_dictionary_enabled(false)
        .set_max_row_group_row_count(Some(1_000_000))
        // Statistics per column chunk, not per page: no reader seeks by page,
        // and the page index repeated in every row group of a short recording.
        .set_statistics_enabled(EnabledStatistics::Chunk)
        .set_offset_index_disabled(true);
    for path in dictionary_paths(track) {
        builder = builder.set_column_dictionary_enabled(ColumnPath::from(*path), true);
    }
    for path in delta_paths(track) {
        builder =
            builder.set_column_encoding(ColumnPath::from(*path), Encoding::DELTA_BINARY_PACKED);
    }
    Ok(builder.build())
}

fn dictionary_paths(track: Track) -> &'static [&'static str] {
    match track {
        Track::Ticks | Track::Rebirths => &[],
        Track::Events => &["type", "object.kind", "source.kind", "target.kind"],
        Track::Units => &[
            "team_id",
            "original_team_id",
            "unit_type_id",
            "domain",
            "motion_state",
            "mech_lock_target.kind",
            "collision_radius",
            "visibility",
            "life.maximum",
            "personal_shield.energy.maximum",
        ],
        Track::Projectiles => &[
            "team_id",
            "owner.kind",
            "target.kind",
            "cached_target_radius",
            "life.maximum",
        ],
        Track::Buildings => &[
            "team_id",
            "building_type_id",
            "rotation",
            "bounds_width",
            "bounds_height",
            "life.maximum",
        ],
        Track::Shields => &["team_id", "source_kind", "energy.maximum", "round_policy"],
        Track::Terrains => &["team_id", "terrain_type", "remaining_rounds"],
        Track::Statistics => &["team_id", "recorder"],
        Track::Formations => &["team_id", "max_experience"],
    }
}

fn delta_paths(track: Track) -> &'static [&'static str] {
    match track {
        Track::Ticks
        | Track::Units
        | Track::Rebirths
        | Track::Projectiles
        | Track::Buildings
        | Track::Shields
        | Track::Terrains
        | Track::Statistics
        | Track::Formations
        | Track::Events => &["tick"],
    }
}

fn tick_batch(start: usize, tick_hashes: &[[u8; canonical::HASH_BYTES]]) -> Result<RecordBatch> {
    let start_tick =
        u32::try_from(start).map_err(|_| Error::invalid("tick row offset exceeds u32"))?;
    let tick_count = u32::try_from(tick_hashes.len())
        .map_err(|_| Error::invalid("tick batch length exceeds u32"))?;
    let end_tick = start_tick
        .checked_add(tick_count)
        .ok_or_else(|| Error::invalid("tick batch range exceeds u32"))?;
    let ticks = UInt32Array::from_iter_values(start_tick..end_tick);
    let tick_hashes = FixedSizeBinaryArray::try_from_iter(
        tick_hashes
            .iter()
            .map(<[u8; canonical::HASH_BYTES]>::as_slice),
    )?;
    Ok(RecordBatch::try_new(
        Arc::new(Schema::new(tick_fields())),
        vec![Arc::new(ticks), Arc::new(tick_hashes)],
    )?)
}

fn unit_batch(rows: &[(u32, LiveUnitState)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let units = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        unit_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u64_values(units.iter().map(|row| row.unit_id)),
            u32_values(units.iter().map(|row| row.team_id)),
            u32_values(units.iter().map(|row| row.original_team_id)),
            optional_u64_values(units.iter().map(|row| row.formation_id)),
            u32_values(units.iter().map(|row| row.unit_type_id)),
            u8_values(units.iter().map(|row| encode_domain(row.domain))),
            vec3_values(units.iter().map(|row| row.position)),
            i64_values(units.iter().map(|row| row.body_rotation)),
            optional_i64_values(units.iter().map(|row| row.turret_rotation)),
            planar_values(units.iter().map(|row| row.velocity)),
            u8_values(units.iter().map(|row| encode_motion(row.motion_state))),
            object_ref_values(units.iter().map(|row| row.mech_lock_target)),
            i64_values(units.iter().map(|row| row.collision_radius)),
            gauge_values(units.iter().map(|row| row.life)),
            bool_values(units.iter().map(|row| row.active)),
            bool_values(units.iter().map(|row| row.targetable)),
            u8_values(units.iter().map(|row| encode_visibility(row.visibility))),
            buff_list_values(units.iter().map(|row| &row.buffs))?,
            shield_values(units.iter().map(|row| row.personal_shield)),
            i64_values(units.iter().map(|row| row.move_speed)),
            skill_list_values(units.iter().map(|row| &row.skills))?,
            control_values(units.iter().map(|row| row.control.as_ref()))?,
            optional_u32_values(
                units
                    .iter()
                    .map(|row| (row.rebirth_count != 0).then_some(row.rebirth_count)),
            ),
            optional_i64_values(units.iter().map(|row| row.siege_elapsed)),
            production_line_values(units.iter().map(|row| &row.production_lines))?,
        ],
    )?))
}

fn projectile_batch(rows: &[(u32, ProjectileState)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        projectile_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u64_values(values.iter().map(|row| row.projectile_id)),
            u32_values(values.iter().map(|row| row.team_id)),
            object_ref_values(values.iter().map(|row| row.owner)),
            vec3_values(values.iter().map(|row| row.position)),
            object_ref_values(values.iter().map(|row| row.target)),
            vec3_values(values.iter().map(|row| row.cached_target_position)),
            i64_values(values.iter().map(|row| row.cached_target_radius)),
            i64_values(values.iter().map(|row| row.move_range)),
            gauge_values(values.iter().map(|row| row.life)),
            object_ref_list_values(values.iter().map(|row| &row.spawn_containing_shields))?,
        ],
    )?))
}

fn statistic_batch(rows: &[(u32, DamageStatistics)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        statistic_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u32_values(values.iter().map(|row| row.team_id)),
            u8_values(values.iter().map(|row| encode_recorder(row.recorder))),
            u64_values(values.iter().map(|row| row.recorder_id)),
            i32_values(values.iter().map(|row| row.damage)),
            i32_values(values.iter().map(|row| row.damage_real)),
            i32_values(values.iter().map(|row| row.kills)),
            i32_values(values.iter().map(|row| row.damage_taken)),
        ],
    )?))
}

const RECORDER_KINDS: [RecorderKind; 3] = [
    RecorderKind::Formation,
    RecorderKind::Construction,
    RecorderKind::Unit,
];

fn encode_recorder(kind: RecorderKind) -> u8 {
    RECORDER_KINDS
        .iter()
        .position(|candidate| *candidate == kind)
        .and_then(|index| u8::try_from(index).ok())
        .expect("every recorder kind has a tag")
}

/// A statistics row's identity within its tick, for the ordering check.
fn statistic_identity(row: &DamageStatistics) -> u64 {
    (u64::from(row.team_id) << 56)
        | (u64::from(encode_recorder(row.recorder)) << 48)
        | row.recorder_id
}

const REBIRTH_ACTIONS: [crate::RebirthAction; 3] = [
    crate::RebirthAction::Standing,
    crate::RebirthAction::Following,
    crate::RebirthAction::Rebirthing,
];

fn encode_rebirth_action(action: crate::RebirthAction) -> u8 {
    REBIRTH_ACTIONS
        .iter()
        .position(|candidate| *candidate == action)
        .and_then(|index| u8::try_from(index).ok())
        .expect("every rebirth action has a tag")
}

fn rebirth_batch(rows: &[(u32, RebirthState)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        rebirth_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u64_values(values.iter().map(|row| row.unit_id)),
            u32_values(values.iter().map(|row| row.team_id)),
            vec3_values(values.iter().map(|row| row.position)),
            u8_values(values.iter().map(|row| encode_rebirth_action(row.action))),
            i32_values(values.iter().map(|row| row.elapsed)),
            i32_values(values.iter().map(|row| row.duration)),
            optional_u64_values(values.iter().map(|row| row.follow_target)),
        ],
    )?))
}

fn formation_batch(rows: &[(u32, FormationState)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        formation_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u64_values(values.iter().map(|row| row.formation_id)),
            u32_values(values.iter().map(|row| row.team_id)),
            i64_values(values.iter().map(|row| row.experience)),
            i64_values(values.iter().map(|row| row.max_experience)),
        ],
    )?))
}

fn shield_batch(rows: &[(u32, ShieldState)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        shield_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u64_values(values.iter().map(|row| row.shield_id)),
            u32_values(values.iter().map(|row| row.team_id)),
            u8_values(
                values
                    .iter()
                    .map(|row| encode_shield_source(row.source_kind)),
            ),
            object_ref_values(values.iter().map(|row| row.owner)),
            vec3_values(values.iter().map(|row| row.position)),
            i64_values(values.iter().map(|row| row.radius)),
            gauge_values(values.iter().map(|row| row.energy)),
            u8_values(
                values
                    .iter()
                    .map(|row| encode_shield_round_policy(row.round_policy)),
            ),
            bool_values(values.iter().map(|row| row.active)),
            optional_u32_values(values.iter().map(|row| row.active_order)),
            shield_controller_values(values.iter().map(|row| row.controller)),
        ],
    )?))
}

fn terrain_batch(rows: &[(u32, TerrainState)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        terrain_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u64_values(values.iter().map(|row| row.terrain_id)),
            optional_u32_values(values.iter().map(|row| row.team_id)),
            u8_values(
                values
                    .iter()
                    .map(|row| encode_terrain_type(row.terrain_type)),
            ),
            vec3_values(values.iter().map(|row| row.position)),
            i64_values(values.iter().map(|row| row.radius)),
            terrain_grid_values(values.iter().map(|row| row.grid.as_ref()))?,
            optional_u32_values(values.iter().map(|row| row.remaining_rounds)),
            terrain_lifetime_values(values.iter().map(|row| row.logic_lifetime)),
            terrain_application_list_values(values.iter().map(|row| &row.applications))?,
        ],
    )?))
}

fn building_batch(rows: &[(u32, BuildingState)]) -> Result<Option<RecordBatch>> {
    if rows.is_empty() {
        return Ok(None);
    }
    let values = rows.iter().map(|(_, row)| row).collect::<Vec<_>>();
    Ok(Some(RecordBatch::try_new(
        building_schema(),
        vec![
            u32_values(rows.iter().map(|(tick, _)| *tick)),
            u64_values(values.iter().map(|row| row.building_id)),
            u32_values(values.iter().map(|row| row.team_id)),
            u32_values(values.iter().map(|row| row.building_type_id)),
            vec3_values(values.iter().map(|row| row.position)),
            i64_values(values.iter().map(|row| row.bounds_width)),
            i64_values(values.iter().map(|row| row.bounds_height)),
            gauge_values(values.iter().map(|row| row.life)),
            bool_values(values.iter().map(|row| row.available)),
            bool_values(values.iter().map(|row| row.targetable)),
            bool_values(values.iter().map(|row| row.collision_enabled)),
            building_skill_values(values.iter().map(|row| row.skill.as_ref()))?,
        ],
    )?))
}

fn building_skill_fields() -> Fields {
    vec![
        struct_field("lock_target", object_ref_fields(), true),
        list_field("weapons", building_weapon_fields()),
    ]
    .into()
}

fn building_weapon_fields() -> Fields {
    vec![
        Field::new("weapon_index", DataType::Int32, false),
        Field::new("rotation", DataType::Int64, false),
    ]
    .into()
}

fn building_skill_values<'a>(
    values: impl IntoIterator<Item = Option<&'a BuildingSkill>>,
) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let weapons = values
        .iter()
        .flat_map(|value| value.map_or(&[][..], |skill| &skill.weapons[..]))
        .copied()
        .collect::<Vec<_>>();
    let items = StructArray::new(
        building_weapon_fields(),
        vec![
            i32_values(weapons.iter().map(|weapon| weapon.weapon_index)),
            i64_values(weapons.iter().map(|weapon| weapon.rotation)),
        ],
        None,
    );
    let weapon_lists = ListArray::new(
        Arc::new(Field::new(
            "item",
            DataType::Struct(building_weapon_fields()),
            false,
        )),
        list_offsets(
            values
                .iter()
                .map(|value| value.map_or(0, |skill| skill.weapons.len())),
        )?,
        Arc::new(items),
        None,
    );
    Ok(Arc::new(StructArray::new(
        building_skill_fields(),
        vec![
            object_ref_values(
                values
                    .iter()
                    .map(|value| value.and_then(|skill| skill.lock_target)),
            ),
            Arc::new(weapon_lists),
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    )))
}

fn read_building_skill(array: &StructArray, index: usize) -> Result<Option<BuildingSkill>> {
    let weapons = struct_child::<ListArray>(array, "weapons")?;
    let lock_target = struct_child::<StructArray>(array, "lock_target")?;
    if array.is_null(index) {
        if weapons.value_length(index) != 0 || !lock_target.is_null(index) {
            return Err(Error::invalid(
                "a building with no searching skill carries a skill's lock or weapons",
            ));
        }
        return Ok(None);
    }
    let range = list_range(weapons, index, "building skill weapons")?;
    let items = list_values::<StructArray>(weapons, "building skill weapons")?;
    let weapon_index = struct_child::<Int32Array>(items, "weapon_index")?;
    let rotation = struct_child::<Int64Array>(items, "rotation")?;
    Ok(Some(BuildingSkill {
        lock_target: read_optional_ref(lock_target, index)?,
        weapons: range
            .map(|item| BuildingWeapon {
                weapon_index: weapon_index.value(item),
                rotation: rotation.value(item),
            })
            .collect(),
    }))
}

fn u8_values(values: impl IntoIterator<Item = u8>) -> ArrayRef {
    Arc::new(UInt8Array::from_iter_values(values))
}

fn u16_values(values: impl IntoIterator<Item = u16>) -> ArrayRef {
    Arc::new(UInt16Array::from_iter_values(values))
}

fn u32_values(values: impl IntoIterator<Item = u32>) -> ArrayRef {
    Arc::new(UInt32Array::from_iter_values(values))
}

fn optional_u32_values(values: impl IntoIterator<Item = Option<u32>>) -> ArrayRef {
    Arc::new(UInt32Array::from_iter(values))
}

fn u64_values(values: impl IntoIterator<Item = u64>) -> ArrayRef {
    Arc::new(UInt64Array::from_iter_values(values))
}

fn optional_u64_values(values: impl IntoIterator<Item = Option<u64>>) -> ArrayRef {
    Arc::new(UInt64Array::from_iter(values))
}

fn i32_values(values: impl IntoIterator<Item = i32>) -> ArrayRef {
    Arc::new(Int32Array::from_iter_values(values))
}

fn i64_values(values: impl IntoIterator<Item = i64>) -> ArrayRef {
    Arc::new(Int64Array::from_iter_values(values))
}

fn optional_i64_values(values: impl IntoIterator<Item = Option<i64>>) -> ArrayRef {
    Arc::new(Int64Array::from_iter(values))
}

fn bool_values(values: impl IntoIterator<Item = bool>) -> ArrayRef {
    Arc::new(BooleanArray::from(values.into_iter().collect::<Vec<_>>()))
}

fn vec3_values(values: impl IntoIterator<Item = QVec3>) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        vec3_fields(),
        vec![
            i64_values(values.iter().map(|value| value.x)),
            i64_values(values.iter().map(|value| value.y)),
            i64_values(values.iter().map(|value| value.z)),
        ],
        None,
    ))
}

fn planar_values(values: impl IntoIterator<Item = QPlanar>) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        planar_fields(),
        vec![
            i64_values(values.iter().map(|value| value.x)),
            i64_values(values.iter().map(|value| value.z)),
        ],
        None,
    ))
}

fn optional_vec3_values(values: impl IntoIterator<Item = Option<QVec3>>) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        vec3_fields(),
        vec![
            i64_values(values.iter().map(|value| value.map_or(0, |value| value.x))),
            i64_values(values.iter().map(|value| value.map_or(0, |value| value.y))),
            i64_values(values.iter().map(|value| value.map_or(0, |value| value.z))),
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    ))
}

fn shield_values(values: impl IntoIterator<Item = PersonalShieldState>) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        shield_fields(),
        vec![
            bool_values(values.iter().map(|value| value.active)),
            bool_values(values.iter().map(|value| value.enabled)),
            gauge_values(values.iter().map(|value| value.energy)),
        ],
        None,
    ))
}

fn shield_controller_values(
    values: impl IntoIterator<Item = Option<ShieldControllerState>>,
) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        shield_controller_fields(),
        vec![
            bool_values(
                values
                    .iter()
                    .map(|value| value.is_some_and(|value| value.enabled)),
            ),
            i32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.energy_record)),
            ),
            optional_u32_values(
                values
                    .iter()
                    .map(|value| value.and_then(|controller| controller.recover_due_tick)),
            ),
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    ))
}

fn shield_controller_fields() -> Fields {
    vec![
        Field::new("enabled", DataType::Boolean, false),
        Field::new("energy_record", DataType::Int32, false),
        Field::new("recover_due_tick", DataType::UInt32, true),
    ]
    .into()
}

fn gauge_values(values: impl IntoIterator<Item = GaugeI32>) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        gauge_fields(),
        vec![
            i32_values(values.iter().map(|value| value.current)),
            i32_values(values.iter().map(|value| value.maximum)),
        ],
        None,
    ))
}

fn object_ref_values(values: impl IntoIterator<Item = Option<ObjectRef>>) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        object_ref_fields(),
        vec![
            u8_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| encode_kind(value.kind))),
            ),
            u64_values(values.iter().map(|value| value.map_or(0, |value| value.id))),
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    ))
}

fn object_ref_list_values<'a>(
    values: impl IntoIterator<Item = &'a Vec<ObjectRef>>,
) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let flat = values
        .iter()
        .flat_map(|value| value.iter().copied())
        .collect::<Vec<_>>();
    let items = StructArray::new(
        object_ref_fields(),
        vec![
            u8_values(flat.iter().map(|value| encode_kind(value.kind))),
            u64_values(flat.iter().map(|value| value.id)),
        ],
        None,
    );
    Ok(Arc::new(ListArray::new(
        Arc::new(Field::new(
            "item",
            DataType::Struct(object_ref_fields()),
            false,
        )),
        list_offsets(values.iter().map(|value| value.len()))?,
        Arc::new(items),
        None,
    )))
}

fn u32_list_values<'a>(values: impl IntoIterator<Item = &'a Vec<u32>>) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let flat = values
        .iter()
        .flat_map(|value| value.iter().copied())
        .collect::<Vec<_>>();
    Ok(Arc::new(ListArray::new(
        Arc::new(Field::new("item", DataType::UInt32, false)),
        list_offsets(values.iter().map(|value| value.len()))?,
        Arc::new(UInt32Array::from_iter_values(flat)),
        None,
    )))
}

fn terrain_grid_values<'a>(
    values: impl IntoIterator<Item = Option<&'a TerrainGridState>>,
) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let empty = Vec::new();
    let rows = values
        .iter()
        .map(|value| value.map_or(&empty, |value| &value.rows))
        .collect::<Vec<_>>();
    Ok(Arc::new(StructArray::new(
        terrain_grid_fields(),
        vec![
            i64_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.origin_x)),
            ),
            i64_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.origin_y)),
            ),
            u32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.size_x)),
            ),
            u32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.size_y)),
            ),
            u32_list_values(rows)?,
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    )))
}

fn terrain_lifetime_values(
    values: impl IntoIterator<Item = Option<TerrainLogicLifetime>>,
) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        terrain_lifetime_fields(),
        vec![
            i32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.elapsed)),
            ),
            i32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.limit)),
            ),
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    ))
}

fn terrain_application_list_values<'a>(
    values: impl IntoIterator<Item = &'a Vec<TerrainApplicationState>>,
) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let flat = values
        .iter()
        .flat_map(|value| value.iter().copied())
        .collect::<Vec<_>>();
    let items = StructArray::new(
        terrain_application_fields(),
        vec![
            u64_values(flat.iter().map(|value| value.unit_id)),
            terrain_effect_clock_values(flat.iter().map(|value| value.periodic_clock)),
        ],
        None,
    );
    Ok(Arc::new(ListArray::new(
        Arc::new(Field::new(
            "item",
            DataType::Struct(terrain_application_fields()),
            false,
        )),
        list_offsets(values.iter().map(|value| value.len()))?,
        Arc::new(items),
        None,
    )))
}

fn terrain_effect_clock_values(
    values: impl IntoIterator<Item = Option<TerrainEffectClock>>,
) -> ArrayRef {
    let values = values.into_iter().collect::<Vec<_>>();
    Arc::new(StructArray::new(
        terrain_effect_clock_fields(),
        vec![
            i32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.elapsed)),
            ),
            i32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.duration)),
            ),
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    ))
}

fn list_offsets(lengths: impl IntoIterator<Item = usize>) -> Result<OffsetBuffer<i32>> {
    let mut offsets = vec![0_i32];
    for length in lengths {
        let next = offsets
            .last()
            .copied()
            .unwrap_or(0)
            .checked_add(i32::try_from(length).map_err(|_| Error::invalid("list is too long"))?)
            .ok_or_else(|| Error::invalid("list offset overflow"))?;
        offsets.push(next);
    }
    Ok(OffsetBuffer::new(ScalarBuffer::from(offsets)))
}

fn production_line_fields() -> Fields {
    vec![
        Field::new("interval_time_counter", DataType::Int32, false),
        Field::new("source_id", DataType::Int32, false),
    ]
    .into()
}

fn production_line_values<'a>(
    values: impl IntoIterator<Item = &'a Vec<crate::ProductionLineState>>,
) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let flat = values
        .iter()
        .flat_map(|value| value.iter())
        .collect::<Vec<_>>();
    let fields = production_line_fields();
    let items = StructArray::new(
        fields.clone(),
        vec![
            i32_values(flat.iter().map(|v| v.interval_time_counter)),
            i32_values(flat.iter().map(|v| v.source_id)),
        ],
        None,
    );
    Ok(Arc::new(ListArray::new(
        Arc::new(Field::new("item", DataType::Struct(fields), false)),
        list_offsets(values.iter().map(|v| v.len()))?,
        Arc::new(items),
        None,
    )))
}

fn production_lines_reader(
    array: &ListArray,
) -> Result<impl Fn(usize) -> Result<Vec<crate::ProductionLineState>> + '_> {
    let items = list_values::<StructArray>(array, "production_lines")?;
    let counters = struct_child::<Int32Array>(items, "interval_time_counter")?;
    let sources = struct_child::<Int32Array>(items, "source_id")?;
    Ok(move |index| {
        let range = list_range(array, index, "production_lines")?;
        Ok(range
            .map(|item| crate::ProductionLineState {
                interval_time_counter: counters.value(item),
                source_id: sources.value(item),
            })
            .collect())
    })
}

fn buff_list_values<'a>(values: impl IntoIterator<Item = &'a Vec<BuffState>>) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let flat = values
        .iter()
        .flat_map(|value| value.iter())
        .collect::<Vec<_>>();
    let data = StructArray::new(
        buff_data_fields(),
        vec![
            u8_values(
                flat.iter()
                    .map(|value| encode_buff_data_kind(value.data.kind)),
            ),
            Arc::new(UInt32Array::from(
                flat.iter().map(|value| value.data.id).collect::<Vec<_>>(),
            )),
        ],
        None,
    );
    let items = StructArray::new(
        buff_fields(),
        vec![
            Arc::new(data),
            object_ref_values(flat.iter().map(|value| value.source)),
            Arc::new(UInt32Array::from(
                flat.iter()
                    .map(|value| value.source_team)
                    .collect::<Vec<_>>(),
            )),
            i32_values(flat.iter().map(|value| value.elapsed)),
            i32_values(flat.iter().map(|value| value.duration)),
            i32_values(flat.iter().map(|value| value.step)),
            i32_values(flat.iter().map(|value| value.stacks)),
        ],
        None,
    );
    Ok(Arc::new(ListArray::new(
        Arc::new(Field::new("item", DataType::Struct(buff_fields()), false)),
        list_offsets(values.iter().map(|value| value.len()))?,
        Arc::new(items),
        None,
    )))
}

const BUFF_DATA_KINDS: [BuffDataKind; 2] = [BuffDataKind::Buff, BuffDataKind::Technology];

fn encode_buff_data_kind(kind: BuffDataKind) -> u8 {
    BUFF_DATA_KINDS
        .iter()
        .position(|candidate| *candidate == kind)
        .and_then(|index| u8::try_from(index).ok())
        .expect("every buff data kind has a tag")
}

fn skill_list_values<'a>(
    values: impl IntoIterator<Item = &'a Vec<SkillState>>,
) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let flat = values
        .iter()
        .flat_map(|value| value.iter())
        .collect::<Vec<_>>();
    let enabled = flat
        .iter()
        .map(|skill| skill.enabled.as_ref())
        .collect::<Vec<_>>();
    let enabled_items = enabled_skill_values(&enabled)?;
    let items = StructArray::new(
        skill_fields(),
        vec![
            u16_values(flat.iter().map(|skill| skill.skill_slot)),
            Arc::new(enabled_items),
        ],
        None,
    );
    Ok(Arc::new(ListArray::new(
        Arc::new(Field::new("item", DataType::Struct(skill_fields()), false)),
        list_offsets(values.iter().map(|value| value.len()))?,
        Arc::new(items),
        None,
    )))
}

/// The `enabled` struct of each skill, null for a switched-off one.
fn enabled_skill_values(enabled: &[Option<&EnabledSkill>]) -> Result<StructArray> {
    let weapons = enabled
        .iter()
        .flat_map(|skill| skill.map_or(&[][..], |skill| skill.weapons.as_slice()))
        .collect::<Vec<_>>();
    let weapon_items = StructArray::new(
        weapon_fields(),
        vec![
            i32_values(weapons.iter().map(|weapon| weapon.weapon_index)),
            optional_vec3_values(
                weapons
                    .iter()
                    .map(|weapon| weapon.pose.map(|pose| pose.position)),
            ),
            optional_i64_values(
                weapons
                    .iter()
                    .map(|weapon| weapon.pose.map(|pose| pose.rotation)),
            ),
        ],
        None,
    );
    let weapon_lists = ListArray::new(
        Arc::new(Field::new("item", DataType::Struct(weapon_fields()), false)),
        list_offsets(
            enabled
                .iter()
                .map(|skill| skill.map_or(0, |skill| skill.weapons.len())),
        )?,
        Arc::new(weapon_items),
        None,
    );
    let field = |read: fn(&EnabledSkill) -> i64| {
        enabled
            .iter()
            .map(move |skill| skill.map_or(0, read))
            .collect::<Vec<_>>()
    };
    let enabled_items = StructArray::new(
        enabled_skill_fields(),
        vec![
            object_ref_values(
                enabled
                    .iter()
                    .map(|skill| skill.and_then(|skill| skill.lock_target)),
            ),
            object_ref_values(
                enabled
                    .iter()
                    .map(|skill| skill.and_then(|skill| skill.attack_target)),
            ),
            u8_values(
                enabled
                    .iter()
                    .map(|skill| skill.map_or(0, |skill| encode_skill_machine_state(skill.state))),
            ),
            Arc::new(UInt8Array::from(
                enabled
                    .iter()
                    .map(|skill| {
                        skill
                            .and_then(|skill| skill.attack_phase)
                            .map(encode_attack_phase)
                    })
                    .collect::<Vec<_>>(),
            )),
            i32_values(
                enabled
                    .iter()
                    .map(|skill| skill.map_or(0, |skill| skill.attack_time)),
            ),
            i32_values(
                enabled
                    .iter()
                    .map(|skill| skill.map_or(0, |skill| skill.current_attack_interval)),
            ),
            i32_values(
                enabled
                    .iter()
                    .map(|skill| skill.map_or(0, |skill| skill.attack_count)),
            ),
            i32_values(
                enabled
                    .iter()
                    .map(|skill| skill.map_or(0, |skill| skill.perform_count)),
            ),
            i64_values(field(|skill| skill.attack_range)),
            i64_values(field(|skill| skill.splash_range)),
            i32_values(
                enabled
                    .iter()
                    .map(|skill| skill.map_or(0, |skill| skill.attack_damage)),
            ),
            Arc::new(weapon_lists),
        ],
        Some(enabled.iter().map(Option::is_some).collect::<NullBuffer>()),
    );
    Ok(enabled_items)
}

const SKILL_MACHINE_STATES: [SkillMachineState; 6] = [
    SkillMachineState::Idle,
    SkillMachineState::Prepare,
    SkillMachineState::Attack,
    SkillMachineState::Cooling,
    SkillMachineState::Reloading,
    SkillMachineState::Lock,
];

const ATTACK_PHASES: [AttackPhase; 3] = [
    AttackPhase::Before,
    AttackPhase::Attacking,
    AttackPhase::After,
];

fn encode_skill_machine_state(state: SkillMachineState) -> u8 {
    SKILL_MACHINE_STATES
        .iter()
        .position(|candidate| *candidate == state)
        .and_then(|index| u8::try_from(index).ok())
        .expect("every skill state has a tag")
}

fn encode_attack_phase(phase: AttackPhase) -> u8 {
    ATTACK_PHASES
        .iter()
        .position(|candidate| *candidate == phase)
        .and_then(|index| u8::try_from(index).ok())
        .expect("every attack phase has a tag")
}

fn tick_fields() -> Vec<Field> {
    vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("tick_hash", DataType::FixedSizeBinary(32), false),
    ]
}

fn unit_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("unit_id", DataType::UInt64, false),
        Field::new("team_id", DataType::UInt32, false),
        Field::new("original_team_id", DataType::UInt32, false),
        Field::new("formation_id", DataType::UInt64, true),
        Field::new("unit_type_id", DataType::UInt32, false),
        Field::new("domain", DataType::UInt8, false),
        struct_field("position", vec3_fields(), false),
        Field::new("body_rotation", DataType::Int64, false),
        Field::new("turret_rotation", DataType::Int64, true),
        struct_field("velocity", planar_fields(), false),
        Field::new("motion_state", DataType::UInt8, false),
        struct_field("mech_lock_target", object_ref_fields(), true),
        Field::new("collision_radius", DataType::Int64, false),
        struct_field("life", gauge_fields(), false),
        Field::new("active", DataType::Boolean, false),
        Field::new("targetable", DataType::Boolean, false),
        Field::new("visibility", DataType::UInt8, false),
        list_field("buffs", buff_fields()),
        struct_field("personal_shield", shield_fields(), false),
        Field::new("move_speed", DataType::Int64, false),
        list_field("skills", skill_fields()),
        struct_field("control", control_fields(), true),
        Field::new("rebirth_count", DataType::UInt32, true),
        Field::new("siege_elapsed", DataType::Int64, true),
        list_field("production_lines", production_line_fields()),
    ]))
}

fn statistic_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("team_id", DataType::UInt32, false),
        Field::new("recorder", DataType::UInt8, false),
        Field::new("recorder_id", DataType::UInt64, false),
        Field::new("damage", DataType::Int32, false),
        Field::new("damage_real", DataType::Int32, false),
        Field::new("kills", DataType::Int32, false),
        Field::new("damage_taken", DataType::Int32, false),
    ]))
}

fn rebirth_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("unit_id", DataType::UInt64, false),
        Field::new("team_id", DataType::UInt32, false),
        struct_field("position", vec3_fields(), false),
        Field::new("action", DataType::UInt8, false),
        Field::new("elapsed", DataType::Int32, false),
        Field::new("duration", DataType::Int32, false),
        Field::new("follow_target", DataType::UInt64, true),
    ]))
}

fn formation_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("formation_id", DataType::UInt64, false),
        Field::new("team_id", DataType::UInt32, false),
        Field::new("experience", DataType::Int64, false),
        Field::new("max_experience", DataType::Int64, false),
    ]))
}

fn shield_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("shield_id", DataType::UInt64, false),
        Field::new("team_id", DataType::UInt32, false),
        Field::new("source_kind", DataType::UInt8, false),
        struct_field("owner", object_ref_fields(), true),
        struct_field("position", vec3_fields(), false),
        Field::new("radius", DataType::Int64, false),
        struct_field("energy", gauge_fields(), false),
        Field::new("round_policy", DataType::UInt8, false),
        Field::new("active", DataType::Boolean, false),
        Field::new("active_order", DataType::UInt32, true),
        struct_field("controller", shield_controller_fields(), true),
    ]))
}

fn terrain_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("terrain_id", DataType::UInt64, false),
        Field::new("team_id", DataType::UInt32, true),
        Field::new("terrain_type", DataType::UInt8, false),
        struct_field("position", vec3_fields(), false),
        Field::new("radius", DataType::Int64, false),
        struct_field("grid", terrain_grid_fields(), true),
        Field::new("remaining_rounds", DataType::UInt32, true),
        struct_field("logic_lifetime", terrain_lifetime_fields(), true),
        list_field("applications", terrain_application_fields()),
    ]))
}

fn projectile_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("projectile_id", DataType::UInt64, false),
        Field::new("team_id", DataType::UInt32, false),
        struct_field("owner", object_ref_fields(), true),
        struct_field("position", vec3_fields(), false),
        struct_field("target", object_ref_fields(), true),
        struct_field("cached_target_position", vec3_fields(), false),
        Field::new("cached_target_radius", DataType::Int64, false),
        Field::new("move_range", DataType::Int64, false),
        struct_field("life", gauge_fields(), false),
        list_field("spawn_containing_shields", object_ref_fields()),
    ]))
}

fn building_schema() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("tick", DataType::UInt32, false),
        Field::new("building_id", DataType::UInt64, false),
        Field::new("team_id", DataType::UInt32, false),
        Field::new("building_type_id", DataType::UInt32, false),
        struct_field("position", vec3_fields(), false),
        Field::new("bounds_width", DataType::Int64, false),
        Field::new("bounds_height", DataType::Int64, false),
        struct_field("life", gauge_fields(), false),
        Field::new("available", DataType::Boolean, false),
        Field::new("targetable", DataType::Boolean, false),
        Field::new("collision_enabled", DataType::Boolean, false),
        struct_field("skill", building_skill_fields(), true),
    ]))
}

fn vec3_fields() -> Fields {
    vec![
        Field::new("x", DataType::Int64, false),
        Field::new("y", DataType::Int64, false),
        Field::new("z", DataType::Int64, false),
    ]
    .into()
}

fn planar_fields() -> Fields {
    vec![
        Field::new("x", DataType::Int64, false),
        Field::new("z", DataType::Int64, false),
    ]
    .into()
}

fn object_ref_fields() -> Fields {
    vec![
        Field::new("kind", DataType::UInt8, false),
        Field::new("id", DataType::UInt64, false),
    ]
    .into()
}

fn shield_fields() -> Fields {
    vec![
        Field::new("active", DataType::Boolean, false),
        Field::new("enabled", DataType::Boolean, false),
        struct_field("energy", gauge_fields(), false),
    ]
    .into()
}

fn gauge_fields() -> Fields {
    vec![
        Field::new("current", DataType::Int32, false),
        Field::new("maximum", DataType::Int32, false),
    ]
    .into()
}

fn terrain_grid_fields() -> Fields {
    vec![
        Field::new("origin_x", DataType::Int64, false),
        Field::new("origin_y", DataType::Int64, false),
        Field::new("size_x", DataType::UInt32, false),
        Field::new("size_y", DataType::UInt32, false),
        Field::new(
            "rows",
            DataType::List(Arc::new(Field::new("item", DataType::UInt32, false))),
            false,
        ),
    ]
    .into()
}

fn terrain_lifetime_fields() -> Fields {
    vec![
        Field::new("elapsed", DataType::Int32, false),
        Field::new("limit", DataType::Int32, false),
    ]
    .into()
}

fn terrain_application_fields() -> Fields {
    vec![
        Field::new("unit_id", DataType::UInt64, false),
        struct_field("periodic_clock", terrain_effect_clock_fields(), true),
    ]
    .into()
}

fn terrain_effect_clock_fields() -> Fields {
    vec![
        Field::new("elapsed", DataType::Int32, false),
        Field::new("duration", DataType::Int32, false),
    ]
    .into()
}

fn buff_data_fields() -> Fields {
    vec![
        Field::new("kind", DataType::UInt8, false),
        Field::new("id", DataType::UInt32, false),
    ]
    .into()
}

fn buff_fields() -> Fields {
    vec![
        struct_field("data", buff_data_fields(), false),
        struct_field("source", object_ref_fields(), true),
        Field::new("source_team", DataType::UInt32, false),
        Field::new("elapsed", DataType::Int32, false),
        Field::new("duration", DataType::Int32, false),
        Field::new("step", DataType::Int32, false),
        Field::new("stacks", DataType::Int32, false),
    ]
    .into()
}

fn skill_fields() -> Fields {
    vec![
        Field::new("skill_slot", DataType::UInt16, false),
        struct_field("enabled", enabled_skill_fields(), true),
    ]
    .into()
}

fn enabled_skill_fields() -> Fields {
    vec![
        struct_field("lock_target", object_ref_fields(), true),
        struct_field("attack_target", object_ref_fields(), true),
        Field::new("state", DataType::UInt8, false),
        Field::new("attack_phase", DataType::UInt8, true),
        Field::new("attack_time", DataType::Int32, false),
        Field::new("current_attack_interval", DataType::Int32, false),
        Field::new("attack_count", DataType::Int32, false),
        Field::new("perform_count", DataType::Int32, false),
        Field::new("attack_range", DataType::Int64, false),
        Field::new("splash_range", DataType::Int64, false),
        Field::new("attack_damage", DataType::Int32, false),
        list_field("weapons", weapon_fields()),
    ]
    .into()
}

fn weapon_fields() -> Fields {
    vec![
        Field::new("weapon_index", DataType::Int32, false),
        struct_field("position", vec3_fields(), true),
        Field::new("rotation", DataType::Int64, true),
    ]
    .into()
}

fn control_fields() -> Fields {
    vec![
        Field::new("progress", DataType::Int32, false),
        list_field("sources", object_ref_fields()),
    ]
    .into()
}

fn control_values<'a>(
    values: impl IntoIterator<Item = Option<&'a ControlState>>,
) -> Result<ArrayRef> {
    let values = values.into_iter().collect::<Vec<_>>();
    let empty = Vec::new();
    Ok(Arc::new(StructArray::new(
        control_fields(),
        vec![
            i32_values(
                values
                    .iter()
                    .map(|value| value.map_or(0, |value| value.progress)),
            ),
            object_ref_list_values(
                values
                    .iter()
                    .map(|value| value.map_or(&empty, |value| &value.sources)),
            )?,
        ],
        Some(values.iter().map(Option::is_some).collect::<NullBuffer>()),
    )))
}

fn read_control(array: &StructArray, index: usize) -> Result<Option<ControlState>> {
    let sources = struct_child::<ListArray>(array, "sources")?;
    if array.is_null(index) {
        if sources.value_length(index) != 0 {
            return Err(Error::invalid(
                "a unit no beam turns carries control sources",
            ));
        }
        return Ok(None);
    }
    Ok(Some(ControlState {
        progress: struct_child::<Int32Array>(array, "progress")?.value(index),
        sources: read_object_ref_list(sources, index, "control sources")?,
    }))
}

fn struct_field(name: &str, fields: Fields, nullable: bool) -> Field {
    Field::new(name, DataType::Struct(fields), nullable)
}

fn list_field(name: &str, fields: Fields) -> Field {
    Field::new(
        name,
        DataType::List(Arc::new(Field::new(
            "item",
            DataType::Struct(fields),
            false,
        ))),
        false,
    )
}

fn read_json(members: &BTreeMap<String, MemberSlice>, name: &str) -> Result<Bytes> {
    let slice = member(members, name)?;
    let length =
        usize::try_from(slice.len()).map_err(|_| Error::invalid("invalid member length"))?;
    if length == 0 || (name != "identities.json" && length > MAX_HEADER_BYTES) {
        return Err(Error::invalid(format!("invalid {name} size {length}")));
    }
    Ok(slice.get_bytes(0, length)?)
}

fn read_meta(members: &BTreeMap<String, MemberSlice>) -> Result<Meta> {
    let meta: Meta = decode_json(&read_json(members, "meta.json")?, "meta.json")?;
    meta.validate()?;
    Ok(meta)
}

fn read_headers(
    members: &BTreeMap<String, MemberSlice>,
    catalog: Option<&Arc<CompiledCatalog>>,
) -> Result<(Meta, Layout, Identities)> {
    let meta = read_meta(members)?;
    let layout_bytes = read_json(members, "layout.json")?;
    let layout = match catalog {
        Some(catalog) => catalog
            .parse_layout_json(&layout_bytes)
            .map_err(Error::invalid)?,
        None => mechcore_document::layout::parse_json_self_contained(&layout_bytes)
            .map_err(Error::invalid)?,
    };
    if meta.game_build != layout.game_build
        || u32::try_from(layout.round).ok() != Some(meta.durable_context.combat_round)
    {
        return Err(Error::invalid(
            "layout.json build or round differs from meta.json",
        ));
    }
    let identities: Identities =
        decode_json(&read_json(members, "identities.json")?, "identities.json")?;
    crate::validation::validate_identities(&identities, catalog.map(Arc::as_ref), &layout, &meta)?;
    Ok((meta, layout, identities))
}

#[allow(
    clippy::match_same_arms,
    reason = "the event-type table stays in schema order so each event's columns read in one place"
)]
pub(crate) fn package_members(directory: &Path, output: &Path) -> Result<()> {
    let file = File::create(output)?;
    let mut archive = ZipWriter::new(file);
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Stored)
        .large_file(true)
        .last_modified_time(zip::DateTime::default());
    let mut names = REQUIRED_MEMBERS.map(str::to_owned).to_vec();
    names.extend(
        TABLE_MEMBERS
            .iter()
            .filter(|name| directory.join(name).exists())
            .map(|name| (*name).to_owned()),
    );
    for name in names {
        archive.start_file(name.as_str(), options)?;
        let mut member = File::open(directory.join(&name))?;
        io::copy(&mut member, &mut archive)?;
    }
    archive.finish()?.sync_all()?;
    Ok(())
}

pub(crate) struct StorageReader {
    pub(crate) metadata: Meta,
    pub(crate) layout: Layout,
    pub(crate) layout_json: String,
    pub(crate) identities: Identities,
    member_sizes: BTreeMap<String, u64>,
    tick_hashes: Vec<[u8; canonical::HASH_BYTES]>,
    pub(crate) ticks: Vec<(WorldSnapshot, TransitionEvents)>,
}

/// Validate the published summary without reading the timeline.
pub(crate) fn published(path: &Path) -> Result<(Hashes, BTreeMap<String, u64>)> {
    let members = open_members(path)?;
    let member_sizes = members
        .iter()
        .map(|(name, member)| (name.clone(), member.len()))
        .collect();
    let meta = read_meta(&members)?;
    read_ticks(member(&members, "ticks.parquet")?, &meta)?;
    Ok((meta.hashes(), member_sizes))
}

impl StorageReader {
    pub(crate) fn open_with(path: &Path, catalog: &Arc<CompiledCatalog>) -> Result<Self> {
        Self::read(path, Some(catalog), true)
    }

    pub(crate) fn open_self_contained(path: &Path) -> Result<Self> {
        Self::read(path, None, true)
    }

    /// Publication checks the entire timeline but has no subsequent reader.
    pub(crate) fn verify_with(path: &Path, catalog: &Arc<CompiledCatalog>) -> Result<Hashes> {
        Self::read(path, Some(catalog), false).map(|storage| storage.metadata.hashes())
    }

    fn read(
        path: &Path,
        catalog: Option<&Arc<CompiledCatalog>>,
        retain_units: bool,
    ) -> Result<Self> {
        let members = open_members(path)?;
        let member_sizes = members
            .iter()
            .map(|(name, member)| (name.clone(), member.len()))
            .collect();
        let (metadata, layout, identities) = read_headers(&members, catalog)?;
        let layout_json = std::str::from_utf8(&read_json(&members, "layout.json")?)
            .map(str::to_owned)
            .map_err(|error| Error::invalid(format!("layout.json is not UTF-8: {error}")))?;
        let tick_hashes = read_ticks(member(&members, "ticks.parquet")?, &metadata)?;
        let mut ticks = vec![
            (
                WorldSnapshot::default(),
                TransitionEvents { events: Vec::new() }
            );
            tick_hashes.len()
        ];
        // A missing table contributes no rows. Each decoder validates
        // its ordering across batches and writes straight into the ticks.
        let mut read =
            |name: &str, decode: fn(MemberSlice, &mut Timeline) -> Result<()>| -> Result<()> {
                if let Some(member) = members.get(name) {
                    decode(member.clone(), &mut ticks)?;
                }
                Ok(())
            };
        read("rebirths.parquet", read_rebirths)?;
        read("projectiles.parquet", read_projectiles)?;
        read("buildings.parquet", read_buildings)?;
        read("shields.parquet", read_shields)?;
        read("terrains.parquet", read_terrains)?;
        read("statistics.parquet", read_statistics)?;
        read("formations.parquet", read_formations)?;
        read("events.parquet", read_events)?;

        // Read the largest table last. When the unit cursor advances, all
        // tracks of each earlier tick are complete, even across batch
        // boundaries and gaps. Reuse its vector when checking publication.
        let mut observed = crate::validation::Observed::new(&identities);
        let mut checked = 0;
        let mut through = |ticks: &mut Timeline, end: usize| -> Result<()> {
            while checked < end {
                let (state, events) = &ticks[checked];
                let tick = u32::try_from(checked)
                    .map_err(|_| Error::invalid("tick index is too large"))?;
                observed.tick(tick, state, events)?;
                if !retain_units && checked + 1 < ticks.len() {
                    let mut units = std::mem::take(&mut ticks[checked].0.live_units);
                    units.clear();
                    ticks[checked + 1].0.live_units = units;
                }
                checked += 1;
            }
            Ok(())
        };
        if let Some(member) = members.get("units.parquet") {
            read_units(member.clone(), &mut ticks, &mut through)?;
        }
        through(&mut ticks, tick_hashes.len())?;
        observed.finish(&metadata, ticks.last().map(|(state, _)| state))?;
        Ok(Self {
            metadata,
            layout,
            layout_json,
            identities,
            member_sizes,
            tick_hashes,
            ticks,
        })
    }

    pub(crate) const fn member_sizes(&self) -> &BTreeMap<String, u64> {
        &self.member_sizes
    }

    pub(crate) fn tick_hash(&self, tick: u32) -> Result<[u8; canonical::HASH_BYTES]> {
        if tick > self.metadata.tick_count {
            return Err(Error::invalid(format!("tick {tick} is out of range")));
        }
        self.tick_hashes
            .get(usize::try_from(tick).map_err(|_| Error::invalid("tick is too large"))?)
            .copied()
            .ok_or_else(|| Error::invalid(format!("tick {tick} is out of range")))
    }

    pub(crate) fn tick_hashes(&self) -> &[[u8; canonical::HASH_BYTES]] {
        &self.tick_hashes
    }

    pub(crate) fn state(&self, tick: u32) -> Result<WorldSnapshot> {
        let index = state_tick_index(tick, self.ticks.len())?;
        Ok(self.ticks[index].0.clone())
    }

    pub(crate) fn events(&self, tick: u32) -> Result<TransitionEvents> {
        let index = state_tick_index(tick, self.ticks.len())?;
        Ok(self.ticks[index].1.clone())
    }
}

fn member(members: &BTreeMap<String, MemberSlice>, name: &str) -> Result<MemberSlice> {
    members
        .get(name)
        .cloned()
        .ok_or_else(|| Error::invalid(format!("missing {name}")))
}

fn state_tick_index(tick: u32, tick_slots: usize) -> Result<usize> {
    let index = usize::try_from(tick).map_err(|_| Error::invalid("tick index is too large"))?;
    if index >= tick_slots {
        return Err(Error::invalid(format!("tick {tick} is out of range")));
    }
    Ok(index)
}

fn read_ticks(member: MemberSlice, meta: &Meta) -> Result<Vec<[u8; canonical::HASH_BYTES]>> {
    let builder = checked_builder(member, &Schema::new(tick_fields()), "ticks")?;
    let settlement_bytes = canonical::encode(&meta.settlement)?;
    let tick_count = meta.tick_count;
    let mut tick_hashes_out = Vec::new();
    let mut expected_tick = 0_u32;
    for batch in builder.build()? {
        let batch = batch?;
        let ticks = column::<UInt32Array>(&batch, "tick")?;
        let tick_hashes = column::<FixedSizeBinaryArray>(&batch, "tick_hash")?;
        for index in 0..batch.num_rows() {
            if ticks.value(index) != expected_tick {
                return Err(Error::invalid(format!(
                    "ticks.parquet expected tick {expected_tick}, found {}",
                    ticks.value(index)
                )));
            }
            let value: [u8; canonical::HASH_BYTES] = tick_hashes
                .value(index)
                .try_into()
                .map_err(|_| Error::invalid("tick_hash is not 32 bytes"))?;
            tick_hashes_out.push(value);
            expected_tick = expected_tick
                .checked_add(1)
                .ok_or_else(|| Error::invalid("tick count overflow"))?;
        }
    }
    let expected_rows = tick_count
        .checked_add(1)
        .ok_or_else(|| Error::invalid("tick count overflow"))?;
    if expected_tick != expected_rows {
        return Err(Error::invalid(format!(
            "tick_count metadata is {tick_count} (expecting {expected_rows} rows for 0..={tick_count}), found {expected_tick} tick rows",
        )));
    }
    if canonical::hex(&canonical::result_hash(&tick_hashes_out, &settlement_bytes))
        != meta.result_hash
    {
        return Err(Error::invalid(
            "result_hash metadata is not the hash of the tick_hash column",
        ));
    }
    Ok(tick_hashes_out)
}

type Timeline = [(WorldSnapshot, TransitionEvents)];

/// Check and append one table in (tick, id) order, keeping the last
/// key across Arrow batches. The snapshot owns each row as it decodes.
fn state_rows<T>(
    label: &'static str,
    select: fn(&mut WorldSnapshot) -> &mut Vec<T>,
    identity: fn(&T) -> u64,
) -> impl FnMut(&mut Timeline, &UInt32Array, usize, T) -> Result<()> {
    let mut previous = None;
    move |ticks, column, offset, row| {
        let tick = column.value(offset);
        let index = state_tick_index(tick, ticks.len())?;
        let key = (tick, identity(&row));
        if previous.is_some_and(|old| key <= old) {
            return Err(Error::invalid(format!(
                "{label} rows are not strictly ordered by (tick, id)"
            )));
        }
        let output = select(&mut ticks[index].0);
        if offset == 0 || previous.is_none_or(|(last, _)| last != tick) {
            // A tick may straddle batches. Reserve just its contiguous
            // run here, keeping the timeline's many large rows compact.
            let remaining = column.values()[offset..]
                .iter()
                .take_while(|&&t| t == tick)
                .count();
            output.reserve_exact(remaining);
        }
        previous = Some(key);
        output.push(row);
        Ok(())
    }
}

fn read_events(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut previous_tick = None;
    let mut expected_ordinal = 0_u32;
    for batch in checked_builder(member, event_schema().as_ref(), "events")?.build()? {
        for (tick, ordinal, event) in batch_events(&batch?)? {
            crate::validate_event_refs(&event)?;
            if tick == 0 {
                return Err(Error::invalid("events.parquet contains E(0)"));
            }
            let index = state_tick_index(tick, ticks.len())?;
            if previous_tick != Some(tick) {
                if previous_tick.is_some_and(|old| tick <= old) {
                    return Err(Error::invalid("event rows are not ordered by tick"));
                }
                previous_tick = Some(tick);
                expected_ordinal = 0;
            }
            if ordinal != expected_ordinal {
                return Err(Error::invalid(format!(
                    "event tick {tick} expected ordinal {expected_ordinal}, found {ordinal}"
                )));
            }
            expected_ordinal = expected_ordinal
                .checked_add(1)
                .ok_or_else(|| Error::invalid("event ordinal overflow"))?;
            ticks[index].1.events.push(event);
        }
    }
    Ok(())
}

fn read_units(
    member: MemberSlice,
    ticks: &mut Timeline,
    mut through: impl FnMut(&mut Timeline, usize) -> Result<()>,
) -> Result<()> {
    let mut append = state_rows("unit", |s| &mut s.live_units, |r| r.unit_id);
    for batch in checked_builder(member, unit_schema().as_ref(), "units")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let id = column::<UInt64Array>(&batch, "unit_id")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let original_team = column::<UInt32Array>(&batch, "original_team_id")?;
        let formation = column::<UInt64Array>(&batch, "formation_id")?;
        let type_id = column::<UInt32Array>(&batch, "unit_type_id")?;
        let domain = column::<UInt8Array>(&batch, "domain")?;
        let position = struct_column(&batch, "position")?;
        let body_rotation = column::<Int64Array>(&batch, "body_rotation")?;
        let turret_rotation = column::<Int64Array>(&batch, "turret_rotation")?;
        let velocity = struct_column(&batch, "velocity")?;
        let motion = column::<UInt8Array>(&batch, "motion_state")?;
        let target = struct_column(&batch, "mech_lock_target")?;
        let radius = column::<Int64Array>(&batch, "collision_radius")?;
        let life = struct_column(&batch, "life")?;
        let active = column::<BooleanArray>(&batch, "active")?;
        let targetable = column::<BooleanArray>(&batch, "targetable")?;
        let visibility = column::<UInt8Array>(&batch, "visibility")?;
        let buffs = buff_list_reader(column::<ListArray>(&batch, "buffs")?)?;
        let shield = struct_column(&batch, "personal_shield")?;
        let move_speed = column::<Int64Array>(&batch, "move_speed")?;
        let skills = skill_list_reader(column::<ListArray>(&batch, "skills")?)?;
        let control = struct_column(&batch, "control")?;
        let rebirth_count = column::<UInt32Array>(&batch, "rebirth_count")?;
        let siege_elapsed = column::<Int64Array>(&batch, "siege_elapsed")?;
        let production_lines =
            production_lines_reader(column::<ListArray>(&batch, "production_lines")?)?;
        for index in 0..batch.num_rows() {
            if index == 0 || tick.value(index - 1) != tick.value(index) {
                let next = state_tick_index(tick.value(index), ticks.len())?;
                through(ticks, next)?;
            }
            append(
                ticks,
                tick,
                index,
                LiveUnitState {
                    unit_id: id.value(index),
                    team_id: team.value(index),
                    original_team_id: original_team.value(index),
                    formation_id: formation.is_valid(index).then(|| formation.value(index)),
                    unit_type_id: type_id.value(index),
                    domain: decode_domain(domain.value(index))?,
                    position: read_vec3(position, index)?,
                    body_rotation: body_rotation.value(index),
                    turret_rotation: turret_rotation
                        .is_valid(index)
                        .then(|| turret_rotation.value(index)),
                    velocity: read_planar(velocity, index)?,
                    motion_state: decode_motion(motion.value(index))?,
                    mech_lock_target: read_optional_ref(target, index)?,
                    collision_radius: radius.value(index),
                    life: read_gauge(life, index)?,
                    active: active.value(index),
                    targetable: targetable.value(index),
                    visibility: decode_visibility(visibility.value(index))?,
                    buffs: buffs(index)?,
                    personal_shield: read_shield(shield, index)?,
                    move_speed: move_speed.value(index),
                    skills: skills(index)?,
                    control: read_control(control, index)?,
                    rebirth_count: read_rebirth_count(rebirth_count, index)?,
                    siege_elapsed: siege_elapsed
                        .is_valid(index)
                        .then(|| siege_elapsed.value(index)),
                    production_lines: production_lines(index)?,
                },
            )?;
        }
    }
    Ok(())
}

fn read_statistics(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut append = state_rows("statistics", |s| &mut s.statistics, statistic_identity);
    for batch in checked_builder(member, statistic_schema().as_ref(), "statistics")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let recorder = column::<UInt8Array>(&batch, "recorder")?;
        let recorder_id = column::<UInt64Array>(&batch, "recorder_id")?;
        let damage = column::<Int32Array>(&batch, "damage")?;
        let damage_real = column::<Int32Array>(&batch, "damage_real")?;
        let kills = column::<Int32Array>(&batch, "kills")?;
        let damage_taken = column::<Int32Array>(&batch, "damage_taken")?;
        for index in 0..batch.num_rows() {
            append(
                ticks,
                tick,
                index,
                DamageStatistics {
                    team_id: team.value(index),
                    recorder: *RECORDER_KINDS
                        .get(usize::from(recorder.value(index)))
                        .ok_or_else(|| {
                            Error::invalid(format!("recorder tag {}", recorder.value(index)))
                        })?,
                    recorder_id: recorder_id.value(index),
                    damage: damage.value(index),
                    damage_real: damage_real.value(index),
                    kills: kills.value(index),
                    damage_taken: damage_taken.value(index),
                },
            )?;
        }
    }
    Ok(())
}

/// A unit's `rebirth_count`, which the table leaves null for 0, its one
/// form.
fn read_rebirth_count(column: &UInt32Array, index: usize) -> Result<u32> {
    if !column.is_valid(index) {
        return Ok(0);
    }
    match column.value(index) {
        0 => Err(Error::invalid("rebirth_count 0 is written as null")),
        count => Ok(count),
    }
}

fn read_rebirths(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut append = state_rows("rebirth", |s| &mut s.rebirths, |r| r.unit_id);
    for batch in checked_builder(member, rebirth_schema().as_ref(), "rebirths")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let id = column::<UInt64Array>(&batch, "unit_id")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let position = struct_column(&batch, "position")?;
        let action = column::<UInt8Array>(&batch, "action")?;
        let elapsed = column::<Int32Array>(&batch, "elapsed")?;
        let duration = column::<Int32Array>(&batch, "duration")?;
        let follow = column::<UInt64Array>(&batch, "follow_target")?;
        for index in 0..batch.num_rows() {
            append(
                ticks,
                tick,
                index,
                RebirthState {
                    unit_id: id.value(index),
                    team_id: team.value(index),
                    position: read_vec3(position, index)?,
                    action: *REBIRTH_ACTIONS
                        .get(usize::from(action.value(index)))
                        .ok_or_else(|| Error::invalid("invalid rebirth action"))?,
                    elapsed: elapsed.value(index),
                    duration: duration.value(index),
                    follow_target: follow.is_valid(index).then(|| follow.value(index)),
                },
            )?;
        }
    }
    Ok(())
}

fn read_formations(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut append = state_rows("formation", |s| &mut s.formations, |r| r.formation_id);
    for batch in checked_builder(member, formation_schema().as_ref(), "formations")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let id = column::<UInt64Array>(&batch, "formation_id")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let experience = column::<Int64Array>(&batch, "experience")?;
        let max_experience = column::<Int64Array>(&batch, "max_experience")?;
        for index in 0..batch.num_rows() {
            append(
                ticks,
                tick,
                index,
                FormationState {
                    formation_id: id.value(index),
                    team_id: team.value(index),
                    experience: experience.value(index),
                    max_experience: max_experience.value(index),
                },
            )?;
        }
    }
    Ok(())
}

fn read_shields(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut append = state_rows("shield", |s| &mut s.shields, |r| r.shield_id);
    for batch in checked_builder(member, shield_schema().as_ref(), "shields")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let id = column::<UInt64Array>(&batch, "shield_id")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let source_kind = column::<UInt8Array>(&batch, "source_kind")?;
        let owner = struct_column(&batch, "owner")?;
        let position = struct_column(&batch, "position")?;
        let radius = column::<Int64Array>(&batch, "radius")?;
        let energy = struct_column(&batch, "energy")?;
        let round_policy = column::<UInt8Array>(&batch, "round_policy")?;
        let active = column::<BooleanArray>(&batch, "active")?;
        let active_order = column::<UInt32Array>(&batch, "active_order")?;
        let controller = struct_column(&batch, "controller")?;
        let controller_enabled = struct_child::<BooleanArray>(controller, "enabled")?;
        let controller_energy = struct_child::<Int32Array>(controller, "energy_record")?;
        let recover_due = struct_child::<UInt32Array>(controller, "recover_due_tick")?;
        for index in 0..batch.num_rows() {
            append(
                ticks,
                tick,
                index,
                ShieldState {
                    shield_id: id.value(index),
                    team_id: team.value(index),
                    source_kind: decode_shield_source(source_kind.value(index))?,
                    owner: read_optional_ref(owner, index)?,
                    position: read_vec3(position, index)?,
                    radius: radius.value(index),
                    energy: read_gauge(energy, index)?,
                    round_policy: decode_shield_round_policy(round_policy.value(index))?,
                    active: active.value(index),
                    active_order: (!active_order.is_null(index)).then(|| active_order.value(index)),
                    controller: (!controller.is_null(index)).then(|| ShieldControllerState {
                        enabled: controller_enabled.value(index),
                        energy_record: controller_energy.value(index),
                        recover_due_tick: recover_due
                            .is_valid(index)
                            .then(|| recover_due.value(index)),
                    }),
                },
            )?;
        }
    }
    Ok(())
}

fn read_terrains(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut append = state_rows("terrain", |s| &mut s.terrains, |r| r.terrain_id);
    for batch in checked_builder(member, terrain_schema().as_ref(), "terrains")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let id = column::<UInt64Array>(&batch, "terrain_id")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let terrain_type = column::<UInt8Array>(&batch, "terrain_type")?;
        let position = struct_column(&batch, "position")?;
        let radius = column::<Int64Array>(&batch, "radius")?;
        let grid = struct_column(&batch, "grid")?;
        let remaining_rounds = column::<UInt32Array>(&batch, "remaining_rounds")?;
        let logic_lifetime = struct_column(&batch, "logic_lifetime")?;
        let applications = column::<ListArray>(&batch, "applications")?;
        for index in 0..batch.num_rows() {
            append(
                ticks,
                tick,
                index,
                TerrainState {
                    terrain_id: id.value(index),
                    team_id: (!team.is_null(index)).then(|| team.value(index)),
                    terrain_type: decode_terrain_type(terrain_type.value(index))?,
                    position: read_vec3(position, index)?,
                    radius: radius.value(index),
                    grid: read_terrain_grid(grid, index)?,
                    remaining_rounds: (!remaining_rounds.is_null(index))
                        .then(|| remaining_rounds.value(index)),
                    logic_lifetime: read_terrain_lifetime(logic_lifetime, index)?,
                    applications: read_terrain_applications(applications, index)?,
                },
            )?;
        }
    }
    Ok(())
}

fn read_terrain_grid(array: &StructArray, index: usize) -> Result<Option<TerrainGridState>> {
    if array.is_null(index) {
        return Ok(None);
    }
    let origin_x = struct_child::<Int64Array>(array, "origin_x")?.value(index);
    let origin_y = struct_child::<Int64Array>(array, "origin_y")?.value(index);
    let size_x = struct_child::<UInt32Array>(array, "size_x")?.value(index);
    let size_y = struct_child::<UInt32Array>(array, "size_y")?.value(index);
    let rows = struct_child::<ListArray>(array, "rows")?;
    Ok(Some(TerrainGridState {
        origin_x,
        origin_y,
        size_x,
        size_y,
        rows: read_u32_list(rows, index, "terrain grid rows")?,
    }))
}

fn read_terrain_lifetime(
    array: &StructArray,
    index: usize,
) -> Result<Option<TerrainLogicLifetime>> {
    if array.is_null(index) {
        return Ok(None);
    }
    Ok(Some(TerrainLogicLifetime {
        elapsed: struct_child::<Int32Array>(array, "elapsed")?.value(index),
        limit: struct_child::<Int32Array>(array, "limit")?.value(index),
    }))
}

fn read_terrain_applications(
    array: &ListArray,
    index: usize,
) -> Result<Vec<TerrainApplicationState>> {
    let range = list_range(array, index, "terrain applications")?;
    let items = list_values::<StructArray>(array, "terrain applications")?;
    let unit_id = struct_child::<UInt64Array>(items, "unit_id")?;
    let periodic_clock = struct_child::<StructArray>(items, "periodic_clock")?;
    range
        .map(|item| {
            Ok(TerrainApplicationState {
                unit_id: unit_id.value(item),
                periodic_clock: if periodic_clock.is_null(item) {
                    None
                } else {
                    Some(TerrainEffectClock {
                        elapsed: struct_child::<Int32Array>(periodic_clock, "elapsed")?.value(item),
                        duration: struct_child::<Int32Array>(periodic_clock, "duration")?
                            .value(item),
                    })
                },
            })
        })
        .collect()
}

fn read_u32_list(array: &ListArray, index: usize, label: &str) -> Result<Vec<u32>> {
    let range = list_range(array, index, label)?;
    let values = list_values::<UInt32Array>(array, label)?;
    Ok(values.values()[range].to_vec())
}

fn read_projectiles(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut append = state_rows("projectile", |s| &mut s.projectiles, |r| r.projectile_id);
    for batch in checked_builder(member, projectile_schema().as_ref(), "projectiles")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let id = column::<UInt64Array>(&batch, "projectile_id")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let owner = struct_column(&batch, "owner")?;
        let position = struct_column(&batch, "position")?;
        let target = struct_column(&batch, "target")?;
        let cached = struct_column(&batch, "cached_target_position")?;
        let radius = column::<Int64Array>(&batch, "cached_target_radius")?;
        let move_range = column::<Int64Array>(&batch, "move_range")?;
        let life = struct_column(&batch, "life")?;
        let spawn_containing_shields = column::<ListArray>(&batch, "spawn_containing_shields")?;
        for index in 0..batch.num_rows() {
            append(
                ticks,
                tick,
                index,
                ProjectileState {
                    projectile_id: id.value(index),
                    team_id: team.value(index),
                    owner: read_optional_ref(owner, index)?,
                    position: read_vec3(position, index)?,
                    target: read_optional_ref(target, index)?,
                    cached_target_position: read_vec3(cached, index)?,
                    cached_target_radius: radius.value(index),
                    move_range: move_range.value(index),
                    life: read_gauge(life, index)?,
                    spawn_containing_shields: read_object_ref_list(
                        spawn_containing_shields,
                        index,
                        "spawn_containing_shields",
                    )?,
                },
            )?;
        }
    }
    Ok(())
}

fn read_buildings(member: MemberSlice, ticks: &mut Timeline) -> Result<()> {
    let mut append = state_rows("building", |s| &mut s.buildings, |r| r.building_id);
    for batch in checked_builder(member, building_schema().as_ref(), "buildings")?.build()? {
        let batch = batch?;
        let tick = column::<UInt32Array>(&batch, "tick")?;
        let id = column::<UInt64Array>(&batch, "building_id")?;
        let team = column::<UInt32Array>(&batch, "team_id")?;
        let type_id = column::<UInt32Array>(&batch, "building_type_id")?;
        let position = struct_column(&batch, "position")?;
        let width = column::<Int64Array>(&batch, "bounds_width")?;
        let height = column::<Int64Array>(&batch, "bounds_height")?;
        let life = struct_column(&batch, "life")?;
        let available = column::<BooleanArray>(&batch, "available")?;
        let targetable = column::<BooleanArray>(&batch, "targetable")?;
        let collision = column::<BooleanArray>(&batch, "collision_enabled")?;
        let skill = struct_column(&batch, "skill")?;
        for index in 0..batch.num_rows() {
            append(
                ticks,
                tick,
                index,
                BuildingState {
                    building_id: id.value(index),
                    team_id: team.value(index),
                    building_type_id: type_id.value(index),
                    position: read_vec3(position, index)?,
                    bounds_width: width.value(index),
                    bounds_height: height.value(index),
                    life: read_gauge(life, index)?,
                    available: available.value(index),
                    targetable: targetable.value(index),
                    collision_enabled: collision.value(index),
                    skill: read_building_skill(skill, index)?,
                },
            )?;
        }
    }
    Ok(())
}

fn read_vec3(array: &StructArray, index: usize) -> Result<QVec3> {
    Ok(QVec3 {
        x: struct_child::<Int64Array>(array, "x")?.value(index),
        y: struct_child::<Int64Array>(array, "y")?.value(index),
        z: struct_child::<Int64Array>(array, "z")?.value(index),
    })
}

fn read_planar(array: &StructArray, index: usize) -> Result<QPlanar> {
    Ok(QPlanar {
        x: struct_child::<Int64Array>(array, "x")?.value(index),
        z: struct_child::<Int64Array>(array, "z")?.value(index),
    })
}

fn read_shield(array: &StructArray, index: usize) -> Result<PersonalShieldState> {
    Ok(PersonalShieldState {
        active: struct_child::<BooleanArray>(array, "active")?.value(index),
        enabled: struct_child::<BooleanArray>(array, "enabled")?.value(index),
        energy: read_gauge(struct_child::<StructArray>(array, "energy")?, index)?,
    })
}

fn read_gauge(array: &StructArray, index: usize) -> Result<GaugeI32> {
    Ok(GaugeI32 {
        current: struct_child::<Int32Array>(array, "current")?.value(index),
        maximum: struct_child::<Int32Array>(array, "maximum")?.value(index),
    })
}

fn buff_list_reader(array: &ListArray) -> Result<impl Fn(usize) -> Result<Vec<BuffState>> + '_> {
    let items = list_values::<StructArray>(array, "buffs")?;
    let data = struct_child::<StructArray>(items, "data")?;
    let kinds = struct_child::<UInt8Array>(data, "kind")?;
    let ids = struct_child::<UInt32Array>(data, "id")?;
    let sources = struct_child::<StructArray>(items, "source")?;
    let teams = struct_child::<UInt32Array>(items, "source_team")?;
    let elapsed = struct_child::<Int32Array>(items, "elapsed")?;
    let durations = struct_child::<Int32Array>(items, "duration")?;
    let steps = struct_child::<Int32Array>(items, "step")?;
    let stacks = struct_child::<Int32Array>(items, "stacks")?;
    Ok(move |index| {
        let range = list_range(array, index, "buffs")?;
        range
            .map(|item| {
                Ok(BuffState {
                    data: BuffDataRef {
                        kind: *BUFF_DATA_KINDS
                            .get(usize::from(kinds.value(item)))
                            .ok_or_else(|| {
                                Error::invalid(format!("buff data kind tag {}", kinds.value(item)))
                            })?,
                        id: ids.value(item),
                    },
                    source: read_optional_ref(sources, item)?,
                    source_team: teams.value(item),
                    elapsed: elapsed.value(item),
                    duration: durations.value(item),
                    step: steps.value(item),
                    stacks: stacks.value(item),
                })
            })
            .collect()
    })
}

fn skill_list_reader(array: &ListArray) -> Result<impl Fn(usize) -> Result<Vec<SkillState>> + '_> {
    let items = list_values::<StructArray>(array, "skills")?;
    let slots = struct_child::<UInt16Array>(items, "skill_slot")?;
    let enabled = struct_child::<StructArray>(items, "enabled")?;
    let locks = struct_child::<StructArray>(enabled, "lock_target")?;
    let targets = struct_child::<StructArray>(enabled, "attack_target")?;
    let states = struct_child::<UInt8Array>(enabled, "state")?;
    let phases = struct_child::<UInt8Array>(enabled, "attack_phase")?;
    let times = struct_child::<Int32Array>(enabled, "attack_time")?;
    let intervals = struct_child::<Int32Array>(enabled, "current_attack_interval")?;
    let counts = struct_child::<Int32Array>(enabled, "attack_count")?;
    let performed = struct_child::<Int32Array>(enabled, "perform_count")?;
    let ranges = struct_child::<Int64Array>(enabled, "attack_range")?;
    let splashes = struct_child::<Int64Array>(enabled, "splash_range")?;
    let damages = struct_child::<Int32Array>(enabled, "attack_damage")?;
    let weapons = struct_child::<ListArray>(enabled, "weapons")?;
    let read_weapons = weapon_list_reader(weapons)?;
    Ok(move |index| {
        let range = list_range(array, index, "skills")?;
        range
            .map(|item| {
                let tag = |tags: &UInt8Array, what: &str| {
                    Error::invalid(format!("skill {what} tag {}", tags.value(item)))
                };
                let read = if enabled.is_null(item) {
                    if weapons.value_length(item) != 0 {
                        return Err(Error::invalid("a switched-off skill carries weapons"));
                    }
                    None
                } else {
                    Some(EnabledSkill {
                        lock_target: read_optional_ref(locks, item)?,
                        attack_target: read_optional_ref(targets, item)?,
                        state: *SKILL_MACHINE_STATES
                            .get(usize::from(states.value(item)))
                            .ok_or_else(|| tag(states, "state"))?,
                        attack_phase: if phases.is_null(item) {
                            None
                        } else {
                            Some(
                                *ATTACK_PHASES
                                    .get(usize::from(phases.value(item)))
                                    .ok_or_else(|| tag(phases, "attack phase"))?,
                            )
                        },
                        attack_time: times.value(item),
                        current_attack_interval: intervals.value(item),
                        attack_count: counts.value(item),
                        perform_count: performed.value(item),
                        attack_range: ranges.value(item),
                        splash_range: splashes.value(item),
                        attack_damage: damages.value(item),
                        weapons: read_weapons(item)?,
                    })
                };
                Ok(SkillState {
                    skill_slot: slots.value(item),
                    enabled: read,
                })
            })
            .collect()
    })
}

fn weapon_list_reader(
    array: &ListArray,
) -> Result<impl Fn(usize) -> Result<Vec<WeaponState>> + '_> {
    let items = list_values::<StructArray>(array, "weapons")?;
    let weapon_indexes = struct_child::<Int32Array>(items, "weapon_index")?;
    let positions = struct_child::<StructArray>(items, "position")?;
    let rotations = struct_child::<Int64Array>(items, "rotation")?;
    Ok(move |index| {
        let range = list_range(array, index, "weapons")?;
        range
            .map(|item| {
                let position_is_null = positions.is_null(item);
                if position_is_null != rotations.is_null(item) {
                    return Err(Error::invalid(
                        "weapon position and rotation nullability differ",
                    ));
                }
                Ok(WeaponState {
                    weapon_index: weapon_indexes.value(item),
                    pose: if position_is_null {
                        None
                    } else {
                        Some(QPose {
                            position: read_vec3(positions, item)?,
                            rotation: rotations.value(item),
                        })
                    },
                })
            })
            .collect()
    })
}

fn read_object_ref_list(array: &ListArray, index: usize, label: &str) -> Result<Vec<ObjectRef>> {
    let range = list_range(array, index, label)?;
    let items = list_values::<StructArray>(array, label)?;
    range.map(|item| read_required_ref(items, item)).collect()
}

/// Borrow the child column and index it with the row's range. Calling
/// `ListArray::value` slices every nested child for each unit and skill.
fn list_values<'a, T: Array + 'static>(array: &'a ListArray, label: &str) -> Result<&'a T> {
    array
        .values()
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| Error::invalid(format!("{label} items have the wrong type")))
}

fn list_range(array: &ListArray, index: usize, label: &str) -> Result<std::ops::Range<usize>> {
    if array.is_null(index) {
        return Err(Error::invalid(format!("{label} list is null")));
    }
    let offsets = array.value_offsets();
    let offset = |i| {
        usize::try_from(offsets[i])
            .map_err(|_| Error::invalid(format!("{label} list offset is negative")))
    };
    Ok(offset(index)?..offset(index + 1)?)
}

fn read_optional_ref(array: &StructArray, index: usize) -> Result<Option<ObjectRef>> {
    if array.is_null(index) {
        Ok(None)
    } else {
        Ok(Some(read_required_ref(array, index)?))
    }
}

fn read_required_ref(array: &StructArray, index: usize) -> Result<ObjectRef> {
    if array.is_null(index) {
        return Err(Error::invalid("required ObjectRef is null"));
    }
    let kind = struct_child::<UInt8Array>(array, "kind")?.value(index);
    let id = struct_child::<UInt64Array>(array, "id")?.value(index);
    Ok(ObjectRef::new(decode_kind(kind)?, id))
}

fn column<'a, T: Array + 'static>(batch: &'a RecordBatch, name: &str) -> Result<&'a T> {
    batch
        .column_by_name(name)
        .ok_or_else(|| Error::invalid(format!("missing Parquet column {name}")))?
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| Error::invalid(format!("Parquet column {name} has the wrong type")))
}

fn struct_column<'a>(batch: &'a RecordBatch, name: &str) -> Result<&'a StructArray> {
    column(batch, name)
}

fn struct_child<'a, T: Array + 'static>(array: &'a StructArray, name: &str) -> Result<&'a T> {
    array
        .column_by_name(name)
        .ok_or_else(|| Error::invalid(format!("missing Parquet struct field {name}")))?
        .as_any()
        .downcast_ref::<T>()
        .ok_or_else(|| Error::invalid(format!("Parquet struct field {name} has the wrong type")))
}

fn checked_builder(
    member: MemberSlice,
    expected: &Schema,
    label: &str,
) -> Result<ParquetRecordBatchReaderBuilder<MemberSlice>> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(member)?;
    if builder.schema().fields() != expected.fields() {
        return Err(Error::invalid(format!(
            "{label}.parquet schema does not match format {MCFR_FORMAT}"
        )));
    }
    check_physical(&builder, label)?;
    Ok(builder.with_batch_size(rows_per_batch()))
}

fn check_physical(
    builder: &ParquetRecordBatchReaderBuilder<MemberSlice>,
    label: &str,
) -> Result<()> {
    use parquet::file::statistics::Statistics;
    let file = builder.metadata().file_metadata();
    if file
        .key_value_metadata()
        .is_some_and(|pairs| !pairs.is_empty())
    {
        return Err(Error::invalid(format!(
            "{label}.parquet carries key/value metadata"
        )));
    }
    if file.num_rows() == 0 {
        return Err(Error::invalid(format!("{label}.parquet is empty")));
    }
    let mut previous = None;
    for row_group in builder.metadata().row_groups() {
        if !(1..=1_000_000).contains(&row_group.num_rows()) {
            return Err(Error::invalid(format!("invalid {label} row group size")));
        }
        for column in row_group.columns() {
            if column.column_index_offset().is_some()
                || column.offset_index_offset().is_some()
                || column.statistics().is_none()
            {
                return Err(Error::invalid(format!(
                    "invalid {label} column statistics or page index"
                )));
            }
            if column.column_path().string() == "tick" {
                let Some(Statistics::Int32(stats)) = column.statistics() else {
                    return Err(Error::invalid("missing tick statistics"));
                };
                let (Some(&min), Some(&max)) = (stats.min_opt(), stats.max_opt()) else {
                    return Err(Error::invalid("missing tick range"));
                };
                let (min, max) = (
                    u64::from(min.cast_unsigned()),
                    u64::from(max.cast_unsigned()),
                );
                let window_size = ticks_per_row_group();
                let window = |t: u64| t / window_size;
                if (label == "events" && min == 0)
                    || min > max
                    || window(min) != window(max)
                    || previous.is_some_and(|(last, rows)| {
                        min < last || window(min) == window(last) && rows != 1_000_000
                    })
                {
                    return Err(Error::invalid(format!(
                        "invalid {label} row group tick window {min}..{max}"
                    )));
                }
                previous = Some((max, row_group.num_rows()));
            }
            if !matches!(column.compression(), Compression::ZSTD(_)) {
                return Err(Error::invalid(format!(
                    "{label}.parquet column {} is not ZSTD compressed",
                    column.column_path().string()
                )));
            }
        }
    }
    Ok(())
}

fn open_members(path: &Path) -> Result<BTreeMap<String, MemberSlice>> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file.try_clone()?)?;
    let directory = archive.central_directory_start();
    let shared = Arc::new(Mutex::new(file));
    let mut central = directory;
    let mut end = 0;
    let mut names = Vec::new();
    let mut ranges = BTreeMap::new();
    for index in 0..archive.len() {
        let entry = archive.by_index(index)?;
        let name = entry.name()?.into_owned();
        if !entry.is_file()
            || entry.encrypted()
            || entry.compression() != CompressionMethod::Stored
            || entry.size() != entry.compressed_size()
            || entry.last_modified() != Some(zip::DateTime::default())
        {
            return Err(Error::invalid(format!(
                "MCFR member {name:?} must be a STORE file with fixed timestamp"
            )));
        }
        // The zip crate indexes by name and can silently coalesce duplicates.
        // Walk the directory offsets as well so no hidden entry is skipped.
        if entry.central_header_start() != central || entry.header_start() < end {
            return Err(Error::invalid(
                "duplicate, overlapping or unordered ZIP member",
            ));
        }
        let mut header = [0u8; 46];
        read_exact_at(&shared, central, &mut header)?;
        let lengths = header[28..34]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u64::from(u16::from_le_bytes(*pair)))
            .sum::<u64>();
        central = central
            .checked_add(46 + lengths)
            .ok_or_else(|| Error::invalid("invalid ZIP directory offset"))?;
        let start = entry
            .data_start()
            .ok_or_else(|| Error::invalid("invalid ZIP member bounds"))?;
        end = start
            .checked_add(entry.size())
            .filter(|n| *n <= directory)
            .ok_or_else(|| Error::invalid("invalid ZIP member bounds"))?;
        let mut local = [0u8; 30];
        read_exact_at(&shared, entry.header_start(), &mut local)?;
        let mut local_name = vec![0u8; usize::from(u16::from_le_bytes([local[26], local[27]]))];
        read_exact_at(&shared, entry.header_start() + 30, &mut local_name)?;
        if local_name != entry.name_raw() || local[8..14] != header[10..16] {
            return Err(Error::invalid("ZIP local header disagrees with directory"));
        }
        names.push(name.clone());
        ranges.insert(name, (start, entry.size()));
    }
    let mut signature = [0u8; 4];
    read_exact_at(&shared, central, &mut signature)?;
    if signature == *b"PK\x01\x02" {
        return Err(Error::invalid("duplicate ZIP directory entry"));
    }
    let expected = REQUIRED_MEMBERS.into_iter().chain(
        TABLE_MEMBERS
            .into_iter()
            .filter(|name| ranges.contains_key(*name)),
    );
    if names.iter().map(String::as_str).ne(expected) {
        return Err(Error::invalid(
            "unexpected, missing or unordered MCFR members",
        ));
    }
    Ok(ranges
        .into_iter()
        .map(|(name, (offset, length))| {
            (
                name,
                MemberSlice {
                    file: Arc::clone(&shared),
                    offset,
                    length,
                },
            )
        })
        .collect())
}

#[derive(Clone)]
struct MemberSlice {
    file: Arc<Mutex<File>>,
    offset: u64,
    length: u64,
}

impl Length for MemberSlice {
    fn len(&self) -> u64 {
        self.length
    }
}

impl ChunkReader for MemberSlice {
    type T = SliceReader;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        if start > self.length {
            return Err(parquet::errors::ParquetError::EOF(format!(
                "member read offset {start} exceeds {}",
                self.length
            )));
        }
        Ok(SliceReader {
            file: Arc::clone(&self.file),
            offset: self.offset + start,
            remaining: self.length - start,
        })
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<Bytes> {
        let requested = u64::try_from(length).map_err(|_| {
            parquet::errors::ParquetError::General("member byte range is too large".into())
        })?;
        if start
            .checked_add(requested)
            .is_none_or(|end| end > self.length)
        {
            return Err(parquet::errors::ParquetError::EOF(format!(
                "member byte range {start}+{length} exceeds {}",
                self.length
            )));
        }
        let mut buffer = vec![0; length];
        read_exact_at(&self.file, self.offset + start, &mut buffer)?;
        Ok(buffer.into())
    }
}

struct SliceReader {
    file: Arc<Mutex<File>>,
    offset: u64,
    remaining: u64,
}

impl Read for SliceReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Ok(0);
        }
        let limit =
            usize::try_from(self.remaining.min(buffer.len() as u64)).unwrap_or(buffer.len());
        let read = {
            let mut file = self
                .file
                .lock()
                .map_err(|_| io::Error::other("MCFR file lock is poisoned"))?;
            file.seek(io::SeekFrom::Start(self.offset))?;
            file.read(&mut buffer[..limit])?
        };
        self.offset += read as u64;
        self.remaining -= read as u64;
        Ok(read)
    }
}

fn read_exact_at(file: &Arc<Mutex<File>>, offset: u64, buffer: &mut [u8]) -> io::Result<()> {
    let mut file = file
        .lock()
        .map_err(|_| io::Error::other("MCFR file lock is poisoned"))?;
    file.seek(io::SeekFrom::Start(offset))?;
    file.read_exact(buffer)
}

pub(crate) const fn encode_kind(value: ObjectKind) -> u8 {
    match value {
        ObjectKind::Unit => 0,
        ObjectKind::Projectile => 1,
        ObjectKind::Building => 2,
        ObjectKind::Shield => 3,
        ObjectKind::Terrain => 4,
        ObjectKind::BattleSkill => 5,
    }
}

pub(crate) fn decode_kind(value: u8) -> Result<ObjectKind> {
    match value {
        0 => Ok(ObjectKind::Unit),
        1 => Ok(ObjectKind::Projectile),
        2 => Ok(ObjectKind::Building),
        3 => Ok(ObjectKind::Shield),
        4 => Ok(ObjectKind::Terrain),
        5 => Ok(ObjectKind::BattleSkill),
        _ => Err(Error::invalid(format!("invalid ObjectKind tag {value}"))),
    }
}

pub(crate) const fn encode_terrain_type(value: TerrainType) -> u8 {
    match value {
        TerrainType::Fire => 0,
        TerrainType::Oil => 1,
        TerrainType::Fog => 2,
        TerrainType::Acid => 3,
        TerrainType::RecoveryZone => 4,
        TerrainType::FogSand => 5,
    }
}

pub(crate) fn decode_terrain_type(value: u8) -> Result<TerrainType> {
    match value {
        0 => Ok(TerrainType::Fire),
        1 => Ok(TerrainType::Oil),
        2 => Ok(TerrainType::Fog),
        3 => Ok(TerrainType::Acid),
        4 => Ok(TerrainType::RecoveryZone),
        5 => Ok(TerrainType::FogSand),
        _ => Err(Error::invalid(format!("invalid TerrainType tag {value}"))),
    }
}

pub(crate) const fn encode_shield_source(value: ShieldSourceKind) -> u8 {
    match value {
        ShieldSourceKind::Contraption => 0,
        ShieldSourceKind::CommanderSkill => 1,
        ShieldSourceKind::OwnerAdvanced => 2,
        ShieldSourceKind::SpawnedTemporary => 3,
    }
}

pub(crate) fn decode_shield_source(value: u8) -> Result<ShieldSourceKind> {
    match value {
        0 => Ok(ShieldSourceKind::Contraption),
        1 => Ok(ShieldSourceKind::CommanderSkill),
        2 => Ok(ShieldSourceKind::OwnerAdvanced),
        3 => Ok(ShieldSourceKind::SpawnedTemporary),
        _ => Err(Error::invalid(format!(
            "invalid ShieldSourceKind tag {value}"
        ))),
    }
}

const fn encode_shield_round_policy(value: ShieldRoundPolicy) -> u8 {
    match value {
        ShieldRoundPolicy::DestroyAtRoundEnd => 0,
        ShieldRoundPolicy::ResetToMax => 1,
        ShieldRoundPolicy::RetainState => 2,
    }
}

fn decode_shield_round_policy(value: u8) -> Result<ShieldRoundPolicy> {
    match value {
        0 => Ok(ShieldRoundPolicy::DestroyAtRoundEnd),
        1 => Ok(ShieldRoundPolicy::ResetToMax),
        2 => Ok(ShieldRoundPolicy::RetainState),
        _ => Err(Error::invalid(format!(
            "invalid ShieldRoundPolicy tag {value}"
        ))),
    }
}

const fn encode_domain(value: Domain) -> u8 {
    match value {
        Domain::Ground => 0,
        Domain::Air => 1,
    }
}

fn decode_domain(value: u8) -> Result<Domain> {
    match value {
        0 => Ok(Domain::Ground),
        1 => Ok(Domain::Air),
        _ => Err(Error::invalid(format!("invalid Domain tag {value}"))),
    }
}

const fn encode_motion(value: MotionState) -> u8 {
    match value {
        MotionState::Idle => 0,
        MotionState::Moving => 1,
        MotionState::Attacking => 2,
        MotionState::Stopped => 3,
        MotionState::Transitioning => 4,
    }
}

fn decode_motion(value: u8) -> Result<MotionState> {
    match value {
        0 => Ok(MotionState::Idle),
        1 => Ok(MotionState::Moving),
        2 => Ok(MotionState::Attacking),
        3 => Ok(MotionState::Stopped),
        4 => Ok(MotionState::Transitioning),
        _ => Err(Error::invalid(format!("invalid MotionState tag {value}"))),
    }
}

const fn encode_visibility(value: Visibility) -> u8 {
    match value {
        Visibility::Normal => 0,
        Visibility::Disappear => 1,
        Visibility::Stealth => 2,
        Visibility::Hide => 3,
    }
}

fn decode_visibility(value: u8) -> Result<Visibility> {
    match value {
        0 => Ok(Visibility::Normal),
        1 => Ok(Visibility::Disappear),
        2 => Ok(Visibility::Stealth),
        3 => Ok(Visibility::Hide),
        _ => Err(Error::invalid(format!("invalid Visibility tag {value}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FormationState, ListArray, ObjectKind, ObjectRef, TransitionEvents, UInt32Array,
        WorldSnapshot, object_ref_list_values, read_object_ref_list, read_u32_list, state_rows,
    };

    #[test]
    fn state_rows_validate_keys_across_batches_and_tick_boundaries() {
        let mut ticks = vec![
            (
                WorldSnapshot::default(),
                TransitionEvents { events: vec![] }
            );
            2
        ];
        let row = |formation_id| FormationState {
            formation_id,
            team_id: 0,
            experience: 0,
            max_experience: 1,
        };
        {
            let mut append = state_rows("formation", |s| &mut s.formations, |r| r.formation_id);
            let first = UInt32Array::from(vec![0, 0]);
            let second = UInt32Array::from(vec![0, 1]);
            append(&mut ticks, &first, 0, row(1)).unwrap();
            append(&mut ticks, &first, 1, row(2)).unwrap();
            assert!(append(&mut ticks, &second, 0, row(2)).is_err());
            append(&mut ticks, &second, 0, row(3)).unwrap();
            append(&mut ticks, &second, 1, row(1)).unwrap();
            assert!(append(&mut ticks, &first, 0, row(4)).is_err());
            for invalid in [2, 3] {
                assert!(append(&mut ticks, &UInt32Array::from(vec![invalid]), 0, row(1)).is_err());
            }
        }
        assert_eq!(ticks[0].0.formations, [row(1), row(2), row(3)]);
        assert_eq!(ticks[1].0.formations, [row(1)]);
    }

    #[test]
    fn sliced_lists_keep_absolute_offsets_and_distinguish_null_from_empty() {
        let rows = [
            vec![ObjectRef::new(ObjectKind::Unit, 1)],
            vec![],
            vec![
                ObjectRef::new(ObjectKind::Unit, 2),
                ObjectRef::new(ObjectKind::Building, 3),
            ],
        ];
        let values = object_ref_list_values(&rows).unwrap();
        let slice = values
            .as_any()
            .downcast_ref::<ListArray>()
            .unwrap()
            .slice(1, 2);
        assert_eq!(
            read_object_ref_list(&slice, 0, "refs").unwrap().as_slice(),
            []
        );
        assert_eq!(read_object_ref_list(&slice, 1, "refs").unwrap(), rows[2]);

        let numbers = ListArray::from_iter_primitive::<arrow_array::types::UInt32Type, _, _>([
            Some(vec![Some(1)]),
            None,
            Some(vec![]),
            Some(vec![Some(2), Some(3)]),
        ])
        .slice(1, 3);
        assert!(read_u32_list(&numbers, 0, "ids").is_err());
        assert_eq!(read_u32_list(&numbers, 1, "ids").unwrap(), [] as [u32; 0]);
        assert_eq!(read_u32_list(&numbers, 2, "ids").unwrap(), [2, 3]);
    }

    fn with_batch_limits<R>(
        ticks_per_group: u64,
        rows_per_batch: usize,
        f: impl FnOnce() -> R,
    ) -> R {
        struct Reset((u64, usize));
        impl Drop for Reset {
            fn drop(&mut self) {
                super::TEST_LIMITS.with(|limits| limits.set(self.0));
            }
        }
        let previous =
            super::TEST_LIMITS.with(|limits| limits.replace((ticks_per_group, rows_per_batch)));
        let _guard = Reset(previous);
        f()
    }

    fn ref_catalog() -> &'static std::sync::Arc<mechcore_document::CompiledCatalog> {
        static CATALOG: std::sync::OnceLock<std::sync::Arc<mechcore_document::CompiledCatalog>> =
            std::sync::OnceLock::new();
        CATALOG.get_or_init(|| {
            std::sync::Arc::new(
                mechcore_document::CompiledCatalog::from_pack(
                    mechcore_modpack::testing::sandbox_pack(),
                )
                .expect("sandbox pack compiles"),
            )
        })
    }

    fn sample_context() -> crate::DurableContext {
        crate::DurableContext {
            combat_round: 1,
            logic_step: crate::Rational {
                numerator: 1,
                denominator: 10,
            },
            time_units_per_second: 10,
            match_seed: 42,
        }
    }

    fn sample_layout() -> mechcore_document::Layout {
        let catalog = ref_catalog();
        let yaml = format!(
            "kind: layout\ngame_build: {}\nseed: 42\nround: 1\nsides:\n  south:\n    team: blue\n    units:\n    - {{name: sniper, index: 0, position: {{x: 0, y: -50}}}}\n  north:\n    team: red\n    units:\n    - {{name: trooper, index: 0, position: {{x: 5, y: -50}}}}\n",
            catalog.build
        );
        catalog.parse_layout_yaml(yaml.as_bytes()).unwrap()
    }

    fn sample_unit(unit_id: u64, team_id: u32, unit_type_id: u32) -> crate::LiveUnitState {
        crate::LiveUnitState {
            active: true,
            body_rotation: 0,
            buffs: vec![],
            collision_radius: 1,
            control: None,
            domain: crate::Domain::Ground,
            formation_id: Some(u64::from(team_id) + 1),
            life: crate::GaugeI32 {
                current: 100,
                maximum: 100,
            },
            mech_lock_target: None,
            motion_state: crate::MotionState::Idle,
            move_speed: 0,
            original_team_id: team_id,
            personal_shield: crate::PersonalShieldState {
                active: false,
                enabled: false,
                energy: crate::GaugeI32 {
                    current: 0,
                    maximum: 0,
                },
            },
            position: crate::QVec3 {
                x: i64::try_from(unit_id).unwrap() * 100,
                y: 0,
                z: if team_id == 0 { -50 } else { 50 } << 32,
            },
            production_lines: vec![],
            rebirth_count: 0,
            siege_elapsed: None,
            skills: vec![],
            targetable: true,
            team_id,
            turret_rotation: None,
            unit_id,
            unit_type_id,
            velocity: crate::QPlanar { x: 0, z: 0 },
            visibility: crate::Visibility::Normal,
        }
    }

    fn sample_formations() -> Vec<FormationState> {
        (0..=1)
            .map(|team_id| FormationState {
                formation_id: u64::from(team_id) + 1,
                team_id,
                experience: 0,
                max_experience: 1150_i64 << 32,
            })
            .collect()
    }

    fn sample_statistics() -> Vec<crate::DamageStatistics> {
        (0..=1)
            .map(|team_id| crate::DamageStatistics {
                team_id,
                recorder: crate::RecorderKind::Formation,
                recorder_id: u64::from(team_id) + 1,
                damage: 0,
                damage_real: 0,
                damage_taken: 0,
                kills: 0,
            })
            .collect()
    }

    fn sample_settlement() -> crate::Settlement {
        crate::Settlement {
            formations: sample_formations(),
            teams: vec![
                crate::TeamSettlement {
                    retained_contraptions: Vec::new(),
                    score: 0,
                    team_id: 0,
                },
                crate::TeamSettlement {
                    retained_contraptions: Vec::new(),
                    score: 0,
                    team_id: 1,
                },
            ],
        }
    }

    fn sample_identities(snapshot: &WorldSnapshot) -> crate::Identities {
        let mut ids = crate::Identities::default();
        for (team_id, name) in [(0_u32, "sniper"), (1_u32, "trooper")] {
            let formation_id = u64::from(team_id) + 1;
            let mut members = Vec::new();
            let mut unit_type_id = 0;
            for u in snapshot.live_units.iter().filter(|u| u.team_id == team_id) {
                unit_type_id = u.unit_type_id;
                members.push(u.unit_id);
                ids.units.push(crate::UnitIdentity {
                    initial_max_life: None,
                    unit_id: u.unit_id,
                    unit_type_id: u.unit_type_id,
                    original_team_id: u.team_id,
                    level: 1,
                    origin: crate::UnitOrigin::Deployed { formation_id },
                });
            }
            ids.formations.push(crate::FormationIdentity {
                formation_id,
                members,
                name: name.into(),
                placement_index: 0,
                unit_type_id,
                team_id,
                level: 1,
            });
        }
        ids
    }

    #[test]
    fn table_batches_stay_in_their_tick_window() {
        use std::io::Read as _;
        with_batch_limits(8, 16, || {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("tick-window.mcfr");
            let catalog = ref_catalog();
            let sniper_id = u32::try_from(catalog.unit_id_from_type("sniper").unwrap()).unwrap();
            let trooper_id = u32::try_from(catalog.unit_id_from_type("trooper").unwrap()).unwrap();
            let snapshot = WorldSnapshot {
                live_units: vec![sample_unit(1, 0, sniper_id), sample_unit(2, 1, trooper_id)],
                formations: sample_formations(),
                statistics: sample_statistics(),
                ..WorldSnapshot::default()
            };
            let ids = sample_identities(&snapshot);
            let empty = TransitionEvents { events: Vec::new() };
            let one = TransitionEvents {
                events: vec![crate::Event {
                    subject: None,
                    source: Some(ObjectRef::new(ObjectKind::Unit, 1)),
                    source_team_id: Some(0),
                    target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                    payload: crate::EventPayload::Damage {
                        amount: 25,
                        skill_slot: Some(0),
                    },
                }],
            };
            let batch = TransitionEvents {
                events: vec![one.events[0].clone(); 16],
            };
            let mut writer = crate::McfrWriter::create_with(
                &path,
                crate::Producer::Game,
                catalog,
                &sample_context(),
                &sample_layout(),
            )
            .unwrap();
            // Two full batches in the first window (`0..=7`), then one event in
            // the next window at tick 8.
            writer.append_canonical_tick_ref(&snapshot, &empty).unwrap();
            for tick in 1..=8 {
                let events = match tick {
                    1 | 2 => &batch,
                    8 => &one,
                    _ => &empty,
                };
                writer.append_canonical_tick_ref(&snapshot, events).unwrap();
            }
            writer.finish(&sample_settlement(), &ids).unwrap();
            let reader = crate::McfrReader::open_with(&path, catalog).unwrap();
            assert_eq!(reader.events(2).unwrap(), batch);
            assert_eq!(reader.events(7).unwrap(), empty);
            assert_eq!(reader.events(8).unwrap(), one);
            let mut archive = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
            for (member, expected) in [
                ("ticks.parquet", [8, 1]),
                ("units.parquet", [2 * 8, 2]),
                ("events.parquet", [32, 1]),
            ] {
                let mut bytes = Vec::new();
                archive
                    .by_name(member)
                    .unwrap()
                    .read_to_end(&mut bytes)
                    .unwrap();
                let builder =
                    parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(
                        bytes::Bytes::from(bytes),
                    )
                    .unwrap();
                assert_eq!(
                    builder
                        .metadata()
                        .row_groups()
                        .iter()
                        .map(parquet::file::metadata::RowGroupMetaData::num_rows)
                        .collect::<Vec<_>>(),
                    expected,
                    "{member}"
                );
            }
        });
    }

    #[test]
    fn publication_checks_a_split_unit_tick_and_preserves_empty_ticks() {
        with_batch_limits(32, 16, || {
            let directory = tempfile::tempdir().unwrap();
            let catalog = ref_catalog();
            let sniper_id = u32::try_from(catalog.unit_id_from_type("sniper").unwrap()).unwrap();
            let trooper_id = u32::try_from(catalog.unit_id_from_type("trooper").unwrap()).unwrap();
            let mut full = WorldSnapshot {
                live_units: vec![sample_unit(1, 0, sniper_id)],
                formations: sample_formations(),
                statistics: sample_statistics(),
                ..WorldSnapshot::default()
            };
            for unit_id in 2..=6 {
                full.live_units.push(sample_unit(unit_id, 1, trooper_id));
            }
            let ids = sample_identities(&full);
            let mut empty = full.clone();
            empty.live_units.clear();
            let events = TransitionEvents { events: Vec::new() };
            for invalid in [false, true] {
                let path = directory.path().join(format!("split-{invalid}.mcfr"));
                let mut writer = crate::McfrWriter::create_with(
                    &path,
                    crate::Producer::Game,
                    catalog,
                    &sample_context(),
                    &sample_layout(),
                )
                .unwrap();
                // Ticks 0, 1, 2 hold 6 units each (18 rows across batch size 16):
                // ticks 0..=1 fill 12 rows, and tick 2 splits with unit 6 in the
                // second batch.
                writer.append_canonical_tick_ref(&full, &events).unwrap();
                writer.append_canonical_tick_ref(&full, &events).unwrap();
                let mut split = full.clone();
                if invalid {
                    split.live_units.last_mut().unwrap().formation_id = Some(1);
                }
                for state in [&split, &empty, &empty, &full, &empty] {
                    writer.append_canonical_tick_ref(state, &events).unwrap();
                }
                let result = writer.finish(&sample_settlement(), &ids);
                if invalid {
                    let error = result.unwrap_err().to_string();
                    assert!(
                        error.contains("tick 2") && error.contains("unit 6"),
                        "{error}"
                    );
                    assert!(!path.exists());
                } else {
                    let hashes = result.unwrap();
                    let reader = crate::McfrReader::open_with(&path, catalog).unwrap();
                    assert_eq!(reader.hashes(), &hashes);
                    for (tick, expected) in (2..).zip([&full, &empty, &empty, &full, &empty]) {
                        assert_eq!(&reader.state(tick).unwrap(), expected);
                    }
                }
            }
        });
    }
}
