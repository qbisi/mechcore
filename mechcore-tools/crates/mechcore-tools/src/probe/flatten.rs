//! Arrow-to-SQLite flattener shared by MCFR tables and sidecar probe channels.
//!
//! Flattening rules match `mechcore query`:
//! - Scalar fields become columns under their own names.
//! - Struct fields flatten into `<struct>__<field>` columns; nullable structs
//!   add `has_<struct>` (0/1).
//! - List fields split into child tables `<table>__<list>` keyed by the parent
//!   row's key plus `ordinal` (deeper lists rename parent `ordinal` to
//!   `<list>_ordinal`).
//! - MCFR tables are keyed by `tick` plus the format's row identity; probe
//!   channel tables are keyed by `row` (0-based row index in the channel).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use arrow_array::{
    Array, ArrayRef, ListArray, RecordBatch, StructArray,
    cast::AsArray,
    types::{
        Float32Type, Float64Type, Int8Type, Int16Type, Int32Type, Int64Type, UInt8Type, UInt16Type,
        UInt32Type, UInt64Type,
    },
};
use arrow_schema::{DataType, Fields, Schema};
use mechcore_mcfr::column_tags;
use rusqlite::{Transaction, types::Value as Sql};

pub(super) struct Table {
    pub(super) name: String,
    columns: Vec<Column>,
    key: Vec<usize>,
    children: Vec<(Vec<usize>, Self)>,
}

pub(super) struct Column {
    pub(super) name: String,
    pub(super) nullable: bool,
    pub(super) path: String,
    data_type: DataType,
    tags: Option<BTreeMap<u8, String>>,
    source: Source,
}

enum Source {
    Inherited(usize),
    Ordinal,
    Row,
    Field(Vec<usize>),
    Has(Vec<usize>),
}

impl Column {
    pub(super) const fn sql_type(&self) -> &'static str {
        if self.tags.is_some() {
            return "TEXT";
        }
        match self.data_type {
            DataType::Float16 | DataType::Float32 | DataType::Float64 => "REAL",
            DataType::Utf8
            | DataType::LargeUtf8
            | DataType::FixedSizeBinary(_)
            | DataType::Binary
            | DataType::LargeBinary => "TEXT",
            _ => "INTEGER",
        }
    }

    pub(super) fn tag_names(&self) -> Option<Vec<String>> {
        self.tags.as_ref().map(|tags| {
            tags.iter()
                .map(|(tag, name)| format!("{tag}={name}"))
                .collect()
        })
    }
}

impl Table {
    pub(super) fn columns(&self) -> impl Iterator<Item = &Column> {
        self.columns.iter()
    }

    pub(super) fn key(&self) -> impl Iterator<Item = &Column> {
        self.key.iter().map(|index| &self.columns[*index])
    }

    pub(super) fn create(&self) -> String {
        let columns = self
            .columns
            .iter()
            .map(|column| {
                format!(
                    "\"{}\" {}{}",
                    column.name,
                    column.sql_type(),
                    if column.nullable { "" } else { " NOT NULL" }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("CREATE TABLE \"{}\" ({columns});", self.name)
    }

    pub(super) fn index(&self) -> String {
        let key = self
            .key()
            .map(|column| format!("\"{}\"", column.name))
            .collect::<Vec<_>>()
            .join(", ");
        format!("CREATE INDEX \"{0}__key\" ON \"{0}\" ({key});", self.name)
    }

    pub(super) fn all(&self) -> Vec<&Self> {
        let mut tables = vec![self];
        for (_, child) in &self.children {
            tables.extend(child.all());
        }
        tables
    }
}

fn mcfr_identity(member: &str) -> Result<&'static [&'static str], String> {
    Ok(match member {
        "ticks" => &[],
        "units" | "rebirths" => &["unit_id"],
        "projectiles" => &["projectile_id"],
        "buildings" => &["building_id"],
        "shields" => &["shield_id"],
        "terrains" => &["terrain_id"],
        "statistics" => &["team_id", "recorder", "recorder_id"],
        "formations" => &["formation_id"],
        "events" => &["ordinal"],
        _ => return Err(format!("unknown MCFR member {member:?}")),
    })
}

/// Builds relational table definitions for one pure MCFR Parquet member.
pub(super) fn mcfr_tables(member: &str, schema: &Schema) -> Result<Table, String> {
    let label = format!("{member}.parquet");
    let identity = mcfr_identity(member)?;
    let mut table = element_table(
        Some(member),
        member.to_owned(),
        &label,
        Vec::new(),
        schema.fields(),
        &Layout::default(),
    )?;
    table.key = ["tick"]
        .iter()
        .chain(identity)
        .map(|name| {
            table
                .columns
                .iter()
                .position(|column| column.name == *name)
                .ok_or_else(|| format!("{label} has no key column {name}"))
        })
        .collect::<Result<_, _>>()?;
    for (_, child) in &mut table.children {
        inherit(child, &table.columns, &table.key, None)?;
    }
    Ok(table)
}

/// Builds relational table definitions for one sidecar probe channel Parquet file.
pub(super) fn probe_tables(
    sql_name: &str,
    channel: &str,
    schema: &Schema,
) -> Result<Table, String> {
    let label = format!("{channel}.parquet");
    let columns = vec![Column {
        name: "row".to_owned(),
        nullable: false,
        path: format!("{label}:<row>"),
        data_type: DataType::UInt64,
        tags: None,
        source: Source::Row,
    }];
    let mut table = element_table(
        None,
        sql_name.to_owned(),
        &label,
        columns,
        schema.fields(),
        &Layout::default(),
    )?;
    table.key = vec![0];
    for (_, child) in &mut table.children {
        inherit(child, &table.columns, &table.key, None)?;
    }
    Ok(table)
}

#[derive(Default, Clone)]
struct Layout {
    indices: Vec<usize>,
    prefix: String,
    names: Vec<String>,
    shown: String,
    nullable: bool,
}

fn element_table(
    mcfr_member: Option<&str>,
    name: String,
    label: &str,
    mut columns: Vec<Column>,
    fields: &Fields,
    layout: &Layout,
) -> Result<Table, String> {
    let mut children = Vec::new();
    lay_out(
        mcfr_member,
        &name,
        label,
        fields,
        layout,
        &mut columns,
        &mut children,
    )?;
    let mut seen = BTreeSet::new();
    for column in &columns {
        if !seen.insert(column.name.as_str()) {
            return Err(format!("{name} lays out column {} twice", column.name));
        }
    }
    Ok(Table {
        name,
        columns,
        key: Vec::new(),
        children,
    })
}

#[allow(clippy::too_many_lines)]
fn lay_out(
    mcfr_member: Option<&str>,
    table: &str,
    label: &str,
    fields: &Fields,
    layout: &Layout,
    columns: &mut Vec<Column>,
    children: &mut Vec<(Vec<usize>, Table)>,
) -> Result<(), String> {
    for (index, field) in fields.iter().enumerate() {
        if field.name().contains("__") {
            return Err(format!(
                "{label} names a field {:?}, which holds the path separator",
                field.name()
            ));
        }
        let mut here = layout.clone();
        here.indices.push(index);
        here.names.push(field.name().clone());
        let name = format!("{}{}", layout.prefix, field.name());
        let shown = if layout.shown.is_empty() {
            field.name().clone()
        } else {
            format!("{}.{}", layout.shown, field.name())
        };
        match field.data_type() {
            DataType::Struct(inner) => {
                if field.is_nullable() {
                    columns.push(Column {
                        name: format!("has_{name}"),
                        nullable: layout.nullable,
                        path: format!("{label}:{shown}"),
                        data_type: DataType::Boolean,
                        tags: None,
                        source: Source::Has(here.indices.clone()),
                    });
                }
                here.prefix = format!("{name}__");
                here.shown = shown;
                here.nullable |= field.is_nullable();
                lay_out(mcfr_member, table, label, inner, &here, columns, children)?;
            }
            DataType::List(item) | DataType::LargeList(item) => {
                let child_name = format!("{table}__{name}");
                let element = Layout {
                    indices: Vec::new(),
                    prefix: String::new(),
                    names: here.names.clone(),
                    shown: format!("{shown}[]"),
                    nullable: false,
                };
                let ordinal = Column {
                    name: "ordinal".to_owned(),
                    nullable: false,
                    path: format!("{label}:{shown}[]#"),
                    data_type: DataType::UInt32,
                    tags: None,
                    source: Source::Ordinal,
                };
                let child = match item.data_type() {
                    DataType::Struct(inner) => element_table(
                        mcfr_member,
                        child_name,
                        label,
                        vec![ordinal],
                        inner,
                        &element,
                    )?,
                    DataType::List(_) | DataType::LargeList(_) => {
                        return Err(format!("{label}:{shown} is a list of lists"));
                    }
                    scalar => {
                        let names = element.names.iter().map(String::as_str).collect::<Vec<_>>();
                        Table {
                            name: child_name,
                            columns: vec![
                                ordinal,
                                Column {
                                    name: "value".to_owned(),
                                    nullable: item.is_nullable(),
                                    path: format!("{label}:{shown}[]"),
                                    data_type: scalar.clone(),
                                    tags: tags(mcfr_member, &names, &Fields::empty()),
                                    source: Source::Field(Vec::new()),
                                },
                            ],
                            key: Vec::new(),
                            children: Vec::new(),
                        }
                    }
                };
                children.push((here.indices.clone(), child));
            }
            DataType::FixedSizeList(..) | DataType::Map(..) => {
                return Err(format!(
                    "{label}:{shown} has a type the layout does not take"
                ));
            }
            scalar => {
                let names = here.names.iter().map(String::as_str).collect::<Vec<_>>();
                columns.push(Column {
                    name,
                    nullable: field.is_nullable() || layout.nullable,
                    path: format!("{label}:{shown}"),
                    data_type: scalar.clone(),
                    tags: tags(mcfr_member, &names, fields),
                    source: Source::Field(here.indices.clone()),
                });
            }
        }
    }
    Ok(())
}

fn tags(
    mcfr_member: Option<&str>,
    names: &[&str],
    parent: &Fields,
) -> Option<BTreeMap<u8, String>> {
    let member = mcfr_member?;
    column_tags(member, names, parent).map(|tags| tags.into_iter().collect())
}

fn inherit(
    table: &mut Table,
    parent_columns: &[Column],
    parent_key: &[usize],
    parent_list: Option<&str>,
) -> Result<(), String> {
    let inherited = parent_key
        .iter()
        .enumerate()
        .map(|(at, index)| {
            let column = &parent_columns[*index];
            let name = match (column.name.as_str(), parent_list) {
                ("ordinal", Some(list)) => format!("{list}_ordinal"),
                (name, _) => name.to_owned(),
            };
            Column {
                name,
                nullable: false,
                path: column.path.clone(),
                data_type: column.data_type.clone(),
                tags: column.tags.clone(),
                source: Source::Inherited(at),
            }
        })
        .collect::<Vec<_>>();
    let count = inherited.len();
    let mut columns = inherited;
    columns.append(&mut table.columns);
    table.columns = columns;
    table.key = (0..=count).collect();
    let mut seen = BTreeSet::new();
    for column in &table.columns {
        if !seen.insert(column.name.as_str()) {
            return Err(format!(
                "{} lays out column {} twice",
                table.name, column.name
            ));
        }
    }
    let list = table
        .name
        .rsplit("__")
        .next()
        .map(str::to_owned)
        .unwrap_or_default();
    let (columns, key) = (&table.columns, &table.key);
    for (_, child) in &mut table.children {
        inherit(child, columns, key, Some(&list))?;
    }
    Ok(())
}

pub(super) fn insert(
    transaction: &Transaction<'_>,
    table: &Table,
    batches: &[RecordBatch],
    wanted: &BTreeSet<String>,
) -> Result<(), String> {
    let mut statements = BTreeMap::new();
    for each in table.all() {
        if wanted.contains(&each.name) {
            let marks = (1..=each.columns.len())
                .map(|index| format!("?{index}"))
                .collect::<Vec<_>>()
                .join(", ");
            let statement = transaction
                .prepare(&format!("INSERT INTO \"{}\" VALUES ({marks})", each.name))
                .map_err(|error| error.to_string())?;
            statements.insert(each.name.clone(), statement);
        }
    }
    let mut writer = Writer {
        statements,
        wanted,
        row: 0,
    };
    for batch in batches {
        let element: ArrayRef = std::sync::Arc::new(StructArray::from(batch.clone()));
        for index in 0..batch.num_rows() {
            writer.row(table, &element, index, &[], 0)?;
            writer.row += 1;
        }
    }
    Ok(())
}

struct Writer<'t, 'w> {
    statements: BTreeMap<String, rusqlite::Statement<'t>>,
    wanted: &'w BTreeSet<String>,
    row: u64,
}

impl Writer<'_, '_> {
    fn row(
        &mut self,
        table: &Table,
        element: &ArrayRef,
        index: usize,
        inherited: &[Sql],
        ordinal: usize,
    ) -> Result<(), String> {
        let values = table
            .columns
            .iter()
            .map(|column| self.value(column, element, index, inherited, ordinal))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(statement) = self.statements.get_mut(&table.name) {
            statement
                .execute(rusqlite::params_from_iter(&values))
                .map_err(|error| error.to_string())?;
        }
        let key = table
            .key
            .iter()
            .map(|at| values[*at].clone())
            .collect::<Vec<_>>();
        for (path, child) in &table.children {
            if !child
                .all()
                .iter()
                .any(|each| self.wanted.contains(&each.name))
            {
                continue;
            }
            let Some(list) = walk(element, index, path) else {
                continue;
            };
            if let Some(list) = list.as_any().downcast_ref::<ListArray>() {
                let offsets = list.value_offsets();
                let (start, end) = (offsets[index], offsets[index + 1]);
                let values = list.values();
                for at in start..end {
                    let at = usize::try_from(at).map_err(|_| "a list offset is negative")?;
                    let start = usize::try_from(start).map_err(|_| "a list offset is negative")?;
                    self.row(child, values, at, &key, at - start)?;
                }
            } else if let Some(list) = list.as_any().downcast_ref::<arrow_array::LargeListArray>() {
                let offsets = list.value_offsets();
                let (start, end) = (offsets[index], offsets[index + 1]);
                let values = list.values();
                for at in start..end {
                    let at = usize::try_from(at).map_err(|_| "a list offset is negative")?;
                    let start = usize::try_from(start).map_err(|_| "a list offset is negative")?;
                    self.row(child, values, at, &key, at - start)?;
                }
            } else {
                return Err("a list column is not a list".to_owned());
            }
        }
        Ok(())
    }

    fn value(
        &self,
        column: &Column,
        element: &ArrayRef,
        index: usize,
        inherited: &[Sql],
        ordinal: usize,
    ) -> Result<Sql, String> {
        Ok(match &column.source {
            Source::Inherited(at) => inherited[*at].clone(),
            Source::Ordinal => Sql::Integer(i64::try_from(ordinal).map_err(|_| "ordinal")?),
            Source::Row => Sql::Integer(i64::try_from(self.row).map_err(|_| "row")?),
            Source::Has(path) => Sql::Integer(i64::from(walk(element, index, path).is_some())),
            Source::Field(path) => match walk(element, index, path) {
                None => Sql::Null,
                Some(array) => {
                    let value = scalar(&array, index)?;
                    match (&column.tags, value) {
                        (Some(tags), Sql::Integer(tag)) => u8::try_from(tag)
                            .ok()
                            .and_then(|tag| tags.get(&tag))
                            .map_or_else(
                                || Sql::Text(format!("<{tag}>")),
                                |name| Sql::Text(name.clone()),
                            ),
                        (_, value) => value,
                    }
                }
            },
        })
    }
}

fn walk(element: &ArrayRef, index: usize, path: &[usize]) -> Option<ArrayRef> {
    let mut array = element.clone();
    for child in path {
        if array.is_null(index) {
            return None;
        }
        array = array.as_struct().column(*child).clone();
    }
    (!array.is_null(index)).then_some(array)
}

fn scalar(array: &ArrayRef, index: usize) -> Result<Sql, String> {
    let integer = Sql::Integer;
    Ok(match array.data_type() {
        DataType::Boolean => integer(i64::from(array.as_boolean().value(index))),
        DataType::Int8 => integer(i64::from(array.as_primitive::<Int8Type>().value(index))),
        DataType::Int16 => integer(i64::from(array.as_primitive::<Int16Type>().value(index))),
        DataType::Int32 => integer(i64::from(array.as_primitive::<Int32Type>().value(index))),
        DataType::Int64 => integer(array.as_primitive::<Int64Type>().value(index)),
        DataType::UInt8 => integer(i64::from(array.as_primitive::<UInt8Type>().value(index))),
        DataType::UInt16 => integer(i64::from(array.as_primitive::<UInt16Type>().value(index))),
        DataType::UInt32 => integer(i64::from(array.as_primitive::<UInt32Type>().value(index))),
        #[allow(clippy::cast_possible_wrap)]
        DataType::UInt64 => integer(array.as_primitive::<UInt64Type>().value(index) as i64),
        DataType::Float32 => Sql::Real(f64::from(array.as_primitive::<Float32Type>().value(index))),
        DataType::Float64 => Sql::Real(array.as_primitive::<Float64Type>().value(index)),
        DataType::Utf8 => Sql::Text(array.as_string::<i32>().value(index).to_owned()),
        DataType::LargeUtf8 => Sql::Text(array.as_string::<i64>().value(index).to_owned()),
        DataType::FixedSizeBinary(_) => Sql::Text(hex(array.as_fixed_size_binary().value(index))),
        DataType::Binary => Sql::Text(hex(array.as_binary::<i32>().value(index))),
        DataType::LargeBinary => Sql::Text(hex(array.as_binary::<i64>().value(index))),
        other => return Err(format!("a {other} column has no SQL value")),
    })
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, byte| {
        let _ = write!(text, "{byte:02x}");
        text
    })
}
