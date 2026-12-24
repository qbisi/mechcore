//! Instrument channels: diagnostic tables stored alongside a recording's hashed
//! state and event tracks.
//!
//! A channel is one Parquet member, `instrument/<channel>.parquet`, beside the
//! recording's own tables. Its rows are a Rust type, whose Arrow schema is traced
//! from the type, and every row carries the tick it was observed on. The hash never
//! reads a channel: what the fight did is the recording, and a channel is what a
//! diagnostic consumer asked to observe, so asking for one never changes a pin.

#[cfg(feature = "archive")]
use std::sync::Arc;

#[cfg(feature = "archive")]
use arrow_array::{Array, ArrayRef, RecordBatch, UInt32Array};
#[cfg(feature = "archive")]
use arrow_schema::{DataType, Field, FieldRef, Schema, SchemaRef};
use serde::{Serialize, de::DeserializeOwned};
#[cfg(feature = "archive")]
use serde_arrow::schema::{SchemaLike, TracingOptions};

#[cfg(feature = "archive")]
use crate::{Error, Result};

/// The column every channel starts with.
pub const INSTRUMENT_TICK_COLUMN: &str = "tick";

/// A row of one channel.
pub trait InstrumentRow: Serialize + DeserializeOwned {
    /// The channel's name, which is also its member's file stem.
    const CHANNEL: &'static str;
}

/// Whether a name can be a channel: a lowercase identifier, which is what
/// keeps a member name inside `instrument/`.
#[must_use]
pub fn valid_channel_name(name: &str) -> bool {
    name.len() <= 64
        && name.starts_with(|first: char| first.is_ascii_lowercase())
        && name
            .chars()
            .all(|next| next.is_ascii_lowercase() || next.is_ascii_digit() || next == '_')
}

#[cfg(feature = "archive")]
pub(crate) struct ChannelSchema {
    pub(crate) fields: Vec<FieldRef>,
    pub(crate) schema: SchemaRef,
}

#[cfg(feature = "archive")]
impl ChannelSchema {
    pub(crate) fn of<R: InstrumentRow>() -> Result<Self> {
        if !valid_channel_name(R::CHANNEL) {
            return Err(Error::invalid(format!(
                "{:?} is not a channel name",
                R::CHANNEL
            )));
        }
        let fields = Vec::<FieldRef>::from_type::<R>(
            TracingOptions::default().enums_without_data_as_strings(true),
        )?;
        if fields
            .iter()
            .any(|field| field.name() == INSTRUMENT_TICK_COLUMN)
        {
            return Err(Error::invalid(format!(
                "channel {} has its own {INSTRUMENT_TICK_COLUMN} field",
                R::CHANNEL
            )));
        }
        let mut columns = vec![Arc::new(Field::new(
            INSTRUMENT_TICK_COLUMN,
            DataType::UInt32,
            false,
        ))];
        columns.extend(fields.iter().cloned());
        Ok(Self {
            fields,
            schema: Arc::new(Schema::new(columns)),
        })
    }

    pub(crate) fn batch<R: InstrumentRow>(&self, tick: u32, rows: &[R]) -> Result<RecordBatch> {
        let body = serde_arrow::to_record_batch(&self.fields, &rows)?;
        let mut columns: Vec<ArrayRef> = vec![Arc::new(UInt32Array::from(vec![tick; rows.len()]))];
        columns.extend(body.columns().iter().cloned());
        Ok(RecordBatch::try_new(Arc::clone(&self.schema), columns)?)
    }
}

/// The rows of one stored batch, each with its tick.
#[cfg(feature = "archive")]
pub(crate) fn batch_rows<R: InstrumentRow>(batch: &RecordBatch) -> Result<Vec<(u32, R)>> {
    if batch.num_columns() == 0 || batch.schema().field(0).name() != INSTRUMENT_TICK_COLUMN {
        return Err(Error::invalid(format!(
            "channel {} does not start with {INSTRUMENT_TICK_COLUMN}",
            R::CHANNEL
        )));
    }
    let ticks = batch
        .column(0)
        .as_any()
        .downcast_ref::<UInt32Array>()
        .filter(|ticks| ticks.null_count() == 0)
        .ok_or_else(|| {
            Error::invalid(format!(
                "channel {} has a {INSTRUMENT_TICK_COLUMN} that is not a u32 on every row",
                R::CHANNEL
            ))
        })?;
    let body = batch.project(&(1..batch.num_columns()).collect::<Vec<_>>())?;
    let rows: Vec<R> = serde_arrow::from_record_batch(&body)?;
    Ok(ticks.values().iter().copied().zip(rows).collect())
}
