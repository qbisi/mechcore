//! `probe query`: runs SQL queries over pure MCFR recordings joined with
//! sidecar `<stem>.probes/` directories (or over standalone probe directories)
//! in an in-memory SQLite database.

mod flatten;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use mechcore_document::Layout;
use mechcore_mcfr::{McfrTables, event_kinds};
use mechcore_protocol::{ProbeReader, sidecar_dir_for_recording, valid_channel_name};
use rusqlite::{
    Connection, Transaction, TransactionBehavior,
    functions::FunctionFlags,
    hooks::{AuthAction, AuthContext, Authorization},
    params,
    types::Value as Sql,
};
use serde::Serialize;
use serde_json::Value;

use crate::cli::{Args, Failure, Format, Outcome, Verdict};
use flatten::{Column, Table};

const DEFAULT_PROBE_ALIAS: &str = "probe";

/// Dispatches `mechcore-tools probe <subcommand>`.
pub(crate) fn run(mut arguments: Args) -> Outcome {
    let subcommand = arguments.operand("a probe subcommand: query")?;
    if subcommand != "query" {
        return Err(Failure::usage(format!(
            "probe has no subcommand {subcommand:?}; expected \"query\""
        )))
        .map_err(|failure| failure.at("probe"));
    }
    run_query(arguments).map_err(|failure| failure.at("probe.query"))
}

struct QueryOptions {
    recording: Option<PathBuf>,
    probes: Vec<(String, PathBuf)>,
    asked: Asked,
    parameters: BTreeMap<String, String>,
    allow_hash_mismatch: bool,
    format: Format,
}

enum Asked {
    Sql(String),
    Schema,
}

fn run_query(arguments: Args) -> Outcome {
    let options = parse_query_options(arguments)?;
    let mut database = ProbeDatabase::open(&options)?;
    match (&options.asked, options.format) {
        (Asked::Schema, Format::Text) => {
            print!("{}", schema_text(&database.schema()?));
        }
        (Asked::Schema, format) => {
            crate::cli::emit(&database.schema()?, format)?;
        }
        (Asked::Sql(sql), Format::Text) => {
            print!("{}", database.query(sql, &options.parameters)?.text());
        }
        (Asked::Sql(sql), format) => {
            crate::cli::emit(&database.query(sql, &options.parameters)?.json(), format)?;
        }
    }
    Ok(Verdict::Yes)
}

fn parse_query_options(mut arguments: Args) -> Result<QueryOptions, Failure> {
    let format = arguments.optional_format()?.unwrap_or(Format::Text);
    let sql = arguments.value("--sql")?;
    let sql_file = arguments.value("--sql-file")?.map(PathBuf::from);
    let schema = arguments.flag("--schema")?;
    let allow_hash_mismatch = arguments.flag("--allow-hash-mismatch")?;
    let probe_specs = arguments.values("--probes")?;
    let mut parameters = BTreeMap::new();
    for raw in arguments.values("--param")? {
        let Some((name, value)) = raw.split_once('=') else {
            return Err(Failure::usage(format!("--param {raw:?} is not name=value")));
        };
        if name.is_empty() {
            return Err(Failure::usage(format!("--param {raw:?} has an empty name")));
        }
        if parameters
            .insert(name.to_owned(), value.to_owned())
            .is_some()
        {
            return Err(Failure::usage(format!(
                "--param {name:?} is given more than once"
            )));
        }
    }

    let operands = arguments.operands()?;
    if operands.len() > 1 {
        return Err(Failure::usage(
            "expected at most one positional recording (.mcfr) or probe directory",
        ));
    }

    let asked = parse_asked(sql, sql_file.as_deref(), schema)?;
    if matches!(asked, Asked::Schema) && !parameters.is_empty() {
        return Err(Failure::usage("--param belongs to --sql and --sql-file"));
    }

    let mut recording = None;
    let mut probes: Vec<(String, PathBuf)> = Vec::new();
    let mut seen_aliases = BTreeSet::new();

    if let Some(target) = operands.into_iter().next() {
        let path = PathBuf::from(&target);
        let meta = std::fs::metadata(&path)
            .map_err(|error| Failure::failed(format!("{}: {error}", path.display())))?;
        if meta.is_dir() {
            seen_aliases.insert(DEFAULT_PROBE_ALIAS.to_owned());
            probes.push((DEFAULT_PROBE_ALIAS.to_owned(), path));
        } else if meta.is_file() {
            recording = Some(path);
        } else {
            return Err(Failure::refused(format!(
                "{} is neither a regular file nor a directory",
                path.display()
            )));
        }
    }

    for spec in probe_specs {
        let (alias, dir) = parse_probe_spec(&spec)?;
        if !seen_aliases.insert(alias.clone()) {
            return Err(Failure::usage(format!(
                "probe alias {alias:?} is given more than once"
            )));
        }
        probes.push((alias, dir));
    }

    if let Some(rec_path) = &recording
        && probes.is_empty()
    {
        let sibling = sidecar_dir_for_recording(rec_path);
        if sibling.is_dir() {
            probes.push((DEFAULT_PROBE_ALIAS.to_owned(), sibling));
        }
    }

    if recording.is_none() && probes.is_empty() {
        return Err(Failure::usage(
            "expected <recording.mcfr>, <probe-dir>, or --probes [<alias>=]<dir>",
        ));
    }

    Ok(QueryOptions {
        recording,
        probes,
        asked,
        parameters,
        allow_hash_mismatch,
        format,
    })
}

fn parse_asked(
    sql: Option<String>,
    sql_file: Option<&Path>,
    schema: bool,
) -> Result<Asked, Failure> {
    let sql = match (sql, sql_file) {
        (Some(_), Some(_)) => {
            return Err(Failure::usage(
                "expected exactly one of --sql, --sql-file, and --schema",
            ));
        }
        (sql, None) => sql,
        (None, Some(path)) => Some(
            std::fs::read_to_string(path)
                .map_err(|error| Failure::failed(format!("{}: {error}", path.display())))?,
        ),
    };
    match (sql, schema) {
        (Some(sql), false) => Ok(Asked::Sql(sql)),
        (None, true) => Ok(Asked::Schema),
        _ => Err(Failure::usage(
            "expected exactly one of --sql <sql>, --sql-file <path>, and --schema",
        )),
    }
}

fn parse_probe_spec(spec: &str) -> Result<(String, PathBuf), Failure> {
    let as_path = Path::new(spec);
    if as_path.is_dir() {
        return Ok((DEFAULT_PROBE_ALIAS.to_owned(), as_path.to_path_buf()));
    }
    if let Some((alias, dir)) = spec.split_once('=') {
        if dir.is_empty() {
            return Err(Failure::usage(format!(
                "--probes {spec:?} has an empty directory path"
            )));
        }
        if !valid_probe_alias(alias) {
            return Err(Failure::usage(format!(
                "invalid probe alias {alias:?}; use lowercase letters, digits and '_' (not a reserved MCFR prefix)"
            )));
        }
        return Ok((alias.to_owned(), PathBuf::from(dir)));
    }
    Ok((DEFAULT_PROBE_ALIAS.to_owned(), as_path.to_path_buf()))
}

fn valid_probe_alias(alias: &str) -> bool {
    valid_channel_name(alias)
        && !matches!(
            alias,
            "main"
                | "temp"
                | "ev"
                | "meta"
                | "fight"
                | "layout"
                | "identities"
                | "settlement"
                | "ticks"
                | "units"
                | "rebirths"
                | "projectiles"
                | "buildings"
                | "shields"
                | "terrains"
                | "statistics"
                | "formations"
                | "events"
        )
}

enum LazySource {
    Mcfr { member: String },
    Probe { probe_index: usize, channel: String },
}

struct LazyTable {
    source: LazySource,
    member_label: String,
    origin: &'static str,
    table: Table,
}

struct ProbeDatabase {
    connection: Connection,
    recording: Option<McfrTables>,
    probes: Vec<(String, ProbeReader)>,
    lazy: Vec<LazyTable>,
    filled: BTreeSet<String>,
    read: Arc<Mutex<BTreeSet<String>>>,
}

impl ProbeDatabase {
    #[allow(clippy::too_many_lines)]
    fn open(options: &QueryOptions) -> Result<Self, Failure> {
        let recording = match &options.recording {
            Some(path) => Some(
                McfrTables::open_self_contained(path)
                    .map_err(|error| Failure::failed(format!("{}: {error}", path.display())))?,
            ),
            None => None,
        };

        let mut probes = Vec::with_capacity(options.probes.len());
        for (alias, dir) in &options.probes {
            let reader = ProbeReader::open(dir)
                .map_err(|error| Failure::failed(format!("{}: {error}", dir.display())))?;
            if let Some(mcfr) = &recording
                && reader.manifest().recording_result_hash != mcfr.meta().result_hash
                && !options.allow_hash_mismatch
            {
                return Err(Failure::refused(format!(
                    "probe directory {} result_hash {} does not match recording {} result_hash {}; \
                     pass --allow-hash-mismatch to query anyway",
                    dir.display(),
                    reader.manifest().recording_result_hash,
                    options
                        .recording
                        .as_ref()
                        .expect("recording path present")
                        .display(),
                    mcfr.meta().result_hash,
                )));
            }
            probes.push((alias.clone(), reader));
        }

        let mut connection = Connection::open_in_memory().map_err(sqlite)?;
        register_functions(&connection)?;

        let mut lazy = Vec::new();
        let mut defined_names = BTreeSet::new();
        defined_names.insert("probe_manifests".to_owned());

        if let Some(mcfr) = &recording {
            for reserved in [
                "meta",
                "fight",
                "settlement_teams",
                "settlement_contraptions",
                "settlement_formations",
            ] {
                defined_names.insert(reserved.to_owned());
            }
            for table in HEADER_TABLES {
                defined_names.insert(table.name.to_owned());
            }
            for kind in event_kinds() {
                defined_names.insert(format!("ev_{}", kind.name));
            }
            for member in mcfr.tables() {
                let schema = mcfr
                    .schema(&member)
                    .map_err(|error| Failure::failed(format!("{member}: {error}")))?;
                let table = flatten::mcfr_tables(&member, &schema)
                    .map_err(|error| Failure::failed(format!("{member}: {error}")))?;
                for each in table.all() {
                    defined_names.insert(each.name.clone());
                }
                lazy.push(LazyTable {
                    source: LazySource::Mcfr {
                        member: member.clone(),
                    },
                    member_label: format!("{member}.parquet"),
                    origin: "hashed",
                    table,
                });
            }
        }

        for (probe_index, (alias, reader)) in probes.iter().enumerate() {
            for channel in reader.channels() {
                let schema = reader
                    .schema(channel)
                    .map_err(|error| Failure::failed(format!("{channel}: {error}")))?;
                let sql_name = format!("{alias}_{channel}");
                let table = flatten::probe_tables(&sql_name, channel, &schema)
                    .map_err(|error| Failure::failed(format!("{sql_name}: {error}")))?;
                for each in table.all() {
                    if !defined_names.insert(each.name.clone()) {
                        return Err(Failure::usage(format!(
                            "probe table name {:?} collides with an existing table",
                            each.name
                        )));
                    }
                }
                lazy.push(LazyTable {
                    source: LazySource::Probe {
                        probe_index,
                        channel: channel.clone(),
                    },
                    member_label: format!("{}/{channel}.parquet", reader.dir().display()),
                    origin: "probe",
                    table,
                });
            }
        }

        let tx = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sqlite)?;
        for item in &lazy {
            for each in item.table.all() {
                tx.execute_batch(&each.create()).map_err(sqlite)?;
            }
        }
        if let (Some(mcfr), Some(rec_path)) = (&recording, &options.recording) {
            let events_table = lazy
                .iter()
                .find(|item| matches!(&item.source, LazySource::Mcfr { member } if member == "events"))
                .map(|item| &item.table);
            init_mcfr_headers(&tx, rec_path, mcfr, events_table)?;
        }
        if !probes.is_empty() {
            init_probe_manifests(&tx, &probes)?;
        }
        tx.commit().map_err(sqlite)?;

        let read = Arc::new(Mutex::new(BTreeSet::new()));
        let seen = Arc::clone(&read);
        connection
            .authorizer(Some(move |context: AuthContext<'_>| {
                if let AuthAction::Read { table_name, .. } = context.action {
                    seen.lock()
                        .expect("authorizer runs on query thread")
                        .insert(table_name.to_owned());
                }
                Authorization::Allow
            }))
            .map_err(sqlite)?;

        Ok(Self {
            connection,
            recording,
            probes,
            lazy,
            filled: BTreeSet::new(),
            read,
        })
    }

    fn query(
        &mut self,
        sql: &str,
        parameters: &BTreeMap<String, String>,
    ) -> Result<Answer, Failure> {
        let statements = statements(sql);
        let Some((last, earlier)) = statements.split_last() else {
            return Err(Failure::usage("the query holds no statement"));
        };
        let mut unused = parameters.keys().cloned().collect::<BTreeSet<_>>();
        for statement in earlier {
            self.fill_for(statement)?;
            let mut prepared = self.connection.prepare(statement).map_err(sqlite)?;
            bind(&mut prepared, parameters, &mut unused)?;
            let mut rows = prepared.raw_query();
            while rows.next().map_err(sqlite)?.is_some() {}
        }
        self.fill_for(last)?;
        let mut statement = self.connection.prepare(last).map_err(sqlite)?;
        bind(&mut statement, parameters, &mut unused)?;
        if let Some(name) = unused.first() {
            return Err(Failure::usage(format!(
                "the query takes no parameter {name}"
            )));
        }
        let columns = statement
            .column_names()
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let mut rows = Vec::new();
        let mut cursor = statement.raw_query();
        while let Some(row) = cursor.next().map_err(sqlite)? {
            rows.push(
                (0..columns.len())
                    .map(|index| row.get::<_, Sql>(index))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(sqlite)?,
            );
        }
        Ok(Answer { columns, rows })
    }

    fn fill_for(&mut self, statement: &str) -> Result<(), Failure> {
        self.read.lock().expect("single thread").clear();
        let explain = self
            .connection
            .prepare(statement)
            .map_err(sqlite)?
            .is_explain();
        let mut read = std::mem::take(&mut *self.read.lock().expect("single thread"));
        if explain == 0 {
            self.scanned_tables(statement, &mut read).map_err(sqlite)?;
        }
        for item in &self.lazy {
            let tables = item.table.all();
            let wanted = tables
                .iter()
                .map(|table| table.name.clone())
                .filter(|name| read.contains(name) && !self.filled.contains(name))
                .collect::<BTreeSet<_>>();
            if wanted.is_empty() {
                continue;
            }
            let batches = match &item.source {
                LazySource::Mcfr { member } => self
                    .recording
                    .as_ref()
                    .expect("MCFR source requires recording")
                    .batches(member)
                    .map_err(|error| Failure::failed(format!("{member}: {error}")))?,
                LazySource::Probe {
                    probe_index,
                    channel,
                } => self.probes[*probe_index]
                    .1
                    .batches(channel)
                    .map_err(|error| Failure::failed(format!("{channel}: {error}")))?,
            };
            let tx = self
                .connection
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(sqlite)?;
            flatten::insert(&tx, &item.table, &batches, &wanted)
                .map_err(|error| Failure::failed(format!("{}: {error}", item.table.name)))?;
            for table in tables.iter().filter(|table| wanted.contains(&table.name)) {
                tx.execute_batch(&table.index()).map_err(sqlite)?;
            }
            tx.commit().map_err(sqlite)?;
            self.filled.extend(wanted);
        }
        Ok(())
    }

    fn scanned_tables(&self, sql: &str, read: &mut BTreeSet<String>) -> rusqlite::Result<()> {
        let mut plan = self.connection.prepare(&format!("EXPLAIN {sql}"))?;
        let mut operations = plan.raw_query();
        let mut roots = BTreeSet::new();
        while let Some(op) = operations.next()? {
            if matches!(op.get_ref(1)?.as_str()?, "OpenRead" | "ReopenIdx") {
                roots.insert(op.get::<_, i64>(3)?);
            }
        }
        if roots.is_empty() {
            return Ok(());
        }
        let mut objects = self
            .connection
            .prepare("SELECT rootpage, tbl_name FROM main.sqlite_schema WHERE rootpage > 0")?;
        let mut pages = objects.query([])?;
        while let Some(page) = pages.next()? {
            if roots.contains(&page.get(0)?) {
                read.insert(page.get(1)?);
            }
        }
        Ok(())
    }

    fn schema(&self) -> Result<SchemaReport, Failure> {
        let mut tables = Vec::new();
        for item in &self.lazy {
            for each in item.table.all() {
                tables.push(SchemaTable {
                    name: each.name.clone(),
                    member: item.member_label.clone(),
                    origin: item.origin,
                    key: each.key().map(|column| column.name.clone()).collect(),
                    columns: each.columns().map(SchemaColumn::of).collect(),
                });
            }
        }
        if self.recording.is_some() {
            if let Some(events_item) = self.lazy.iter().find(
                |item| matches!(&item.source, LazySource::Mcfr { member } if member == "events"),
            ) {
                for view in event_views(&events_item.table) {
                    tables.push(SchemaTable {
                        name: view.name,
                        member: "events.parquet".to_owned(),
                        origin: "view",
                        key: vec!["tick".to_owned(), "ordinal".to_owned()],
                        columns: view.columns,
                    });
                }
            }
            tables.extend(settlement_schema());
            for (name, origin, key) in HEADER_TABLES
                .iter()
                .map(|table| (table.name, table.origin(), table.key))
                .chain([("meta", "meta", &["key"][..]), ("fight", "meta", &[][..])])
            {
                let member = format!("{origin}.json");
                let columns = pragma_columns(&self.connection, name, &member)?;
                tables.push(SchemaTable {
                    name: name.to_owned(),
                    member,
                    origin,
                    key: key.iter().map(|key| (*key).to_owned()).collect(),
                    columns,
                });
            }
        }
        if !self.probes.is_empty() {
            let columns = pragma_columns(&self.connection, "probe_manifests", "manifest.json")?;
            tables.push(SchemaTable {
                name: "probe_manifests".to_owned(),
                member: "manifest.json".to_owned(),
                origin: "probe_meta",
                key: vec!["alias".to_owned()],
                columns,
            });
        }
        Ok(SchemaReport {
            schema: "mechcore.probe.query.schema",
            tables,
        })
    }
}

fn pragma_columns(
    connection: &Connection,
    table_name: &str,
    member: &str,
) -> Result<Vec<SchemaColumn>, Failure> {
    let mut statement = connection
        .prepare(&format!("PRAGMA table_info(\"{table_name}\")"))
        .map_err(sqlite)?;
    let columns = statement
        .query_map([], |row| {
            let col_name: String = row.get(1)?;
            let raw_type: String = row.get(2)?;
            let sql_type = match raw_type.as_str() {
                _ if table_name == "fight" => match col_name.as_str() {
                    "tick_count" | "terminal_tick" | "combat_round" => "INTEGER",
                    _ => "TEXT",
                },
                "INTEGER" => "INTEGER",
                "TEXT" => "TEXT",
                _ => "ANY",
            };
            Ok(SchemaColumn {
                name: col_name,
                sql_type,
                nullable: table_name != "fight" && row.get::<_, i64>(3)? == 0,
                path: member.to_owned(),
                tags: None,
            })
        })
        .map_err(sqlite)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(sqlite)?;
    Ok(columns)
}

fn register_functions(connection: &Connection) -> Result<(), Failure> {
    let numeric = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    connection
        .create_scalar_function("q32", 1, numeric, |context| {
            let raw = context.get::<Option<i64>>(0)?;
            #[allow(clippy::cast_precision_loss)]
            Ok(raw.map(|raw| raw as f64 / 4_294_967_296.0))
        })
        .map_err(sqlite)?;
    connection
        .create_scalar_function("sqrt", 1, numeric, |context| {
            Ok(context.get::<Option<f64>>(0)?.map(f64::sqrt))
        })
        .map_err(sqlite)?;
    connection
        .create_scalar_function("hypot", 2, numeric, |context| {
            let x = context.get::<Option<f64>>(0)?;
            let y = context.get::<Option<f64>>(1)?;
            Ok(x.zip(y).map(|(x, y)| x.hypot(y)))
        })
        .map_err(sqlite)?;
    Ok(())
}

fn init_probe_manifests(
    tx: &Transaction<'_>,
    probes: &[(String, ProbeReader)],
) -> Result<(), Failure> {
    tx.execute_batch(
        "CREATE TABLE probe_manifests (
            alias TEXT NOT NULL PRIMARY KEY,
            path TEXT NOT NULL,
            schema_version INTEGER NOT NULL,
            recording_result_hash TEXT NOT NULL,
            game_build TEXT NOT NULL,
            producer TEXT NOT NULL,
            tick_count INTEGER NOT NULL,
            channels TEXT NOT NULL
        );",
    )
    .map_err(sqlite)?;
    let mut insert = tx
        .prepare(
            "INSERT INTO probe_manifests (
                alias, path, schema_version, recording_result_hash, game_build, producer, tick_count, channels
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )
        .map_err(sqlite)?;
    for (alias, reader) in probes {
        let manifest = reader.manifest();
        let channels = serde_json::to_string(&manifest.channels)
            .map_err(|error| Failure::failed(error.to_string()))?;
        insert
            .execute(params![
                alias,
                reader.dir().display().to_string(),
                manifest.schema_version,
                manifest.recording_result_hash,
                manifest.game_build,
                manifest.producer,
                manifest.tick_count,
                channels,
            ])
            .map_err(sqlite)?;
    }
    Ok(())
}

fn init_mcfr_headers(
    tx: &Transaction<'_>,
    input: &Path,
    recording: &McfrTables,
    events: Option<&Table>,
) -> Result<(), Failure> {
    tx.execute_batch(
        "CREATE TABLE meta (key TEXT NOT NULL PRIMARY KEY, value TEXT NOT NULL);
         CREATE VIEW fight AS SELECT
           (SELECT value FROM meta WHERE key = 'producer') AS producer,
           (SELECT value FROM meta WHERE key = 'game_build') AS game_build,
           (SELECT value FROM meta WHERE key = 'format') AS format,
           (SELECT value FROM meta WHERE key = 'hash_profile') AS hash_profile,
           (SELECT value FROM meta WHERE key = 'result_hash') AS result_hash,
           CAST((SELECT value FROM meta WHERE key = 'tick_count') AS INTEGER) AS tick_count,
           CAST((SELECT value FROM meta WHERE key = 'terminal_tick') AS INTEGER) AS terminal_tick,
           json_extract((SELECT value FROM meta WHERE key = 'durable_context'), '$.combat_round') AS combat_round;
         CREATE VIEW settlement_teams AS
         SELECT json_extract(value, '$.team_id') AS team_id,
                json_extract(value, '$.score') AS score,
                json_extract((SELECT value FROM meta WHERE key = 'settlement'),
                    '$.teams[' || (1 - json_extract(value, '$.team_id')) || '].score') AS core_damage
         FROM json_each((SELECT value FROM meta WHERE key = 'settlement'), '$.teams');
         CREATE VIEW settlement_contraptions AS
         SELECT json_extract(t.value, '$.team_id') AS team_id, c.value AS deployment_index
         FROM json_each((SELECT value FROM meta WHERE key = 'settlement'), '$.teams') t,
              json_each(t.value, '$.retained_contraptions') c;
         CREATE VIEW settlement_formations AS
         SELECT json_extract(value, '$.formation_id') AS formation_id,
                json_extract(value, '$.team_id') AS team_id,
                json_extract(value, '$.experience') AS experience,
                json_extract(value, '$.max_experience') AS max_experience
         FROM json_each((SELECT value FROM meta WHERE key = 'settlement'), '$.formations');",
    )
    .map_err(sqlite)?;
    if let Some(events) = events {
        for view in event_views(events) {
            tx.execute_batch(&view.create).map_err(sqlite)?;
        }
    }
    let mut insert = tx
        .prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)")
        .map_err(sqlite)?;
    let encode = |error: serde_json::Error| Failure::failed(error.to_string());
    let mut meta = serde_json::to_value(recording.meta()).map_err(encode)?;
    meta.sort_all_objects();
    let Value::Object(meta) = meta else {
        return Err(Failure::failed("meta.json must be an object"));
    };
    for (key, value) in meta {
        let text = if let Value::String(text) = value {
            text
        } else {
            value.to_string()
        };
        insert.execute((key, text)).map_err(sqlite)?;
    }
    let layout_json = recording
        .layout_json()
        .map_err(|error| Failure::failed(error.to_string()))?;
    insert
        .execute(("layout.json", layout_json))
        .map_err(sqlite)?;
    let mut identities = serde_json::to_value(recording.identities()).map_err(encode)?;
    identities.sort_all_objects();
    insert
        .execute(("identities.json", identities.to_string()))
        .map_err(sqlite)?;
    insert
        .execute(("path", input.display().to_string()))
        .map_err(sqlite)?;
    for table in HEADER_TABLES {
        table.create(tx).map_err(sqlite)?;
        table.fill(tx, recording.layout()).map_err(sqlite)?;
    }
    Ok(())
}

struct EventView {
    name: String,
    columns: Vec<SchemaColumn>,
    create: String,
}

const EVENT_COMMON_COLUMNS: &[&str] = &[
    "tick",
    "ordinal",
    "object__kind",
    "object__id",
    "source__kind",
    "source__id",
    "source_team_id",
    "target__kind",
    "target__id",
];

fn event_views(events: &Table) -> Vec<EventView> {
    let column = |name: &str| events.columns().find(|column| column.name == name);
    event_kinds()
        .into_iter()
        .map(|kind| {
            let name = format!("ev_{}", kind.name);
            let mut columns = Vec::new();
            let mut select = Vec::new();
            for common in EVENT_COMMON_COLUMNS {
                if let Some(column) = column(common) {
                    select.push(format!("\"{}\"", column.name));
                    columns.push(SchemaColumn::of(column));
                }
            }
            for field in kind.payload {
                let carried = events.columns().filter(|column| {
                    column.name == *field
                        || column.name == format!("has_{field}")
                        || column
                            .name
                            .strip_prefix(*field)
                            .is_some_and(|rest| rest.starts_with("__"))
                });
                for column in carried {
                    if let (Some(tags), "reason") = (&kind.reason_tags, column.name.as_str()) {
                        let cases = tags
                            .iter()
                            .map(|(tag, name)| format!("WHEN {tag} THEN '{name}'"))
                            .collect::<Vec<_>>()
                            .join(" ");
                        select.push(format!("CASE reason {cases} ELSE reason END AS reason"));
                        columns.push(SchemaColumn {
                            name: column.name.clone(),
                            sql_type: "TEXT",
                            nullable: false,
                            path: column.path.clone(),
                            tags: Some(
                                tags.iter()
                                    .map(|(tag, name)| format!("{tag}={name}"))
                                    .collect(),
                            ),
                        });
                    } else {
                        select.push(format!("\"{}\"", column.name));
                        columns.push(SchemaColumn::of(column));
                    }
                }
            }
            let create = format!(
                "CREATE VIEW \"{name}\" AS SELECT {} FROM events WHERE type = '{}';",
                select.join(", "),
                kind.name
            );
            EventView {
                name,
                columns,
                create,
            }
        })
        .collect()
}

struct HeaderTable {
    name: &'static str,
    key: &'static [&'static str],
    columns: &'static str,
    projection: &'static str,
}

impl HeaderTable {
    fn origin(&self) -> &'static str {
        if self.name.starts_with("identities_") {
            "identities"
        } else {
            "layout"
        }
    }

    fn create(&self, connection: &Connection) -> rusqlite::Result<()> {
        let primary = if self.key.is_empty() {
            String::new()
        } else {
            format!(", PRIMARY KEY ({})", self.key.join(", "))
        };
        connection.execute_batch(&format!(
            "CREATE TABLE {} ({}{primary});",
            self.name, self.columns
        ))
    }

    fn fill(&self, transaction: &Transaction<'_>, layout: &Layout) -> rusqlite::Result<()> {
        if self.name == "layout" {
            transaction.execute(
                "INSERT INTO layout VALUES (?1, ?2, ?3, ?4)",
                params![layout.game_build, layout.map_id, layout.seed, layout.round],
            )?;
        } else {
            let path = self
                .name
                .strip_prefix("identities_")
                .unwrap_or("formations");
            let (section, nested) = path
                .split_once("__")
                .map_or((path, String::new()), |(section, list)| {
                    (section, format!(", json_each(a.value, '$.{list}') m"))
                });
            transaction.execute(
                &format!(
                    "INSERT INTO {} SELECT {} FROM json_each((SELECT value FROM meta WHERE key = 'identities.json'), '$.{section}') a{nested}",
                    self.name, self.projection
                ),
                [],
            )?;
        }
        Ok(())
    }
}

const HEADER_TABLES: &[HeaderTable] = &[
    HeaderTable {
        name: "layout",
        key: &[],
        columns: "game_build TEXT NOT NULL, map_id INTEGER, seed INTEGER NOT NULL, round INTEGER NOT NULL",
        projection: "",
    },
    HeaderTable {
        name: "layout_units",
        key: &["side", "placement"],
        columns: "side TEXT NOT NULL, team_id INTEGER NOT NULL, placement INTEGER NOT NULL, name TEXT NOT NULL, formation_id INTEGER NOT NULL",
        projection: "CASE a.value ->> 'team_id' WHEN 0 THEN 'blue' ELSE 'red' END, a.value ->> 'team_id',
                     a.value ->> 'placement_index', a.value ->> 'name', a.value ->> 'formation_id'",
    },
    HeaderTable {
        name: "identities_units",
        key: &["unit_id"],
        columns: "unit_id INTEGER NOT NULL, original_team_id INTEGER NOT NULL, unit_type_id INTEGER NOT NULL,
                  level INTEGER NOT NULL, origin TEXT NOT NULL, formation_id INTEGER, skill_id INTEGER,
                  parent_unit_id INTEGER, cause TEXT, initial_max_life INTEGER",
        projection: "a.value ->> 'unit_id', a.value ->> 'original_team_id', a.value ->> 'unit_type_id',
                     a.value ->> 'level', a.value ->> '$.origin.kind', a.value ->> '$.origin.formation_id',
                     a.value ->> '$.origin.skill_id', a.value ->> '$.origin.parent_unit_id', a.value ->> '$.origin.cause', a.value ->> 'initial_max_life'",
    },
    HeaderTable {
        name: "identities_formations",
        key: &["formation_id"],
        columns: "formation_id INTEGER NOT NULL, team_id INTEGER NOT NULL, placement_index INTEGER NOT NULL,
                  name TEXT NOT NULL, unit_type_id INTEGER NOT NULL, level INTEGER NOT NULL",
        projection: "a.value ->> 'formation_id', a.value ->> 'team_id', a.value ->> 'placement_index',
                     a.value ->> 'name', a.value ->> 'unit_type_id', a.value ->> 'level'",
    },
    HeaderTable {
        name: "identities_formations__members",
        key: &["formation_id", "ordinal"],
        columns: "formation_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, value INTEGER NOT NULL",
        projection: "a.value ->> 'formation_id', m.key, m.value",
    },
    HeaderTable {
        name: "identities_buildings",
        key: &["building_id"],
        columns: "building_id INTEGER NOT NULL, team_id INTEGER NOT NULL, building_type_id INTEGER NOT NULL, kind TEXT NOT NULL,
                  name TEXT NOT NULL, construction_index INTEGER, contraption_index INTEGER, recorder_id INTEGER",
        projection: "(SELECT min(value) FROM json_each(a.value, '$.members')), a.value ->> 'team_id', a.value ->> 'building_type_id',
                     a.value ->> 'kind', a.value ->> 'name', a.value ->> 'construction_index',
                     a.value ->> 'contraption_index', a.value ->> 'recorder_id'",
    },
    HeaderTable {
        name: "identities_buildings__members",
        key: &["building_id", "ordinal"],
        columns: "building_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, value INTEGER NOT NULL",
        projection: "(SELECT min(value) FROM json_each(a.value, '$.members')), m.key, m.value",
    },
    HeaderTable {
        name: "identities_missiles",
        key: &["projectile_id"],
        columns: "projectile_id INTEGER NOT NULL, team_id INTEGER NOT NULL, contraption_index INTEGER NOT NULL",
        projection: "a.value ->> 'projectile_id', a.value ->> 'team_id', a.value ->> 'contraption_index'",
    },
    HeaderTable {
        name: "identities_shields",
        key: &["shield_id"],
        columns: "shield_id INTEGER NOT NULL, team_id INTEGER NOT NULL, source_kind TEXT NOT NULL, contraption_index INTEGER,
                  skill_id INTEGER, layout_ordinal INTEGER, owner__kind TEXT, owner__id INTEGER, initial_max_energy INTEGER",
        projection: "a.value ->> 'shield_id', a.value ->> 'team_id', a.value ->> 'source_kind',
                     a.value ->> 'contraption_index', a.value ->> 'skill_id', a.value ->> 'layout_ordinal',
                     a.value ->> '$.owner.kind', a.value ->> '$.owner.id', a.value ->> 'initial_max_energy'",
    },
    HeaderTable {
        name: "identities_skills",
        key: &["skill_id"],
        columns: "skill_id INTEGER NOT NULL, team_id INTEGER NOT NULL, layout_ordinal INTEGER NOT NULL,
                  name TEXT NOT NULL, skill_type_id INTEGER NOT NULL, trigger_tick INTEGER",
        projection: "a.value ->> 'skill_id', a.value ->> 'team_id', a.value ->> 'layout_ordinal',
                     a.value ->> 'name', a.value ->> 'skill_type_id', a.value ->> 'trigger_tick'",
    },
    HeaderTable {
        name: "identities_skills__positions",
        key: &["skill_id", "ordinal"],
        columns: "skill_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, x INTEGER NOT NULL, y INTEGER NOT NULL, z INTEGER NOT NULL",
        projection: "a.value ->> 'skill_id', m.key, m.value ->> 'x', m.value ->> 'y', m.value ->> 'z'",
    },
    HeaderTable {
        name: "identities_terrains",
        key: &["terrain_id"],
        columns: "terrain_id INTEGER NOT NULL, team_id INTEGER, terrain_type TEXT NOT NULL, origin TEXT NOT NULL,
                  owner__kind TEXT, owner__id INTEGER, skill_id INTEGER, sub_index INTEGER, layout_ordinal INTEGER,
                  ignited_by__kind TEXT, ignited_by__id INTEGER, oil_origin__kind TEXT, oil_origin__team_id INTEGER,
                  oil_origin__layout_ordinal INTEGER, oil_origin__sub_index INTEGER, oil_origin__skill_id INTEGER,
                  oil_origin__owner__kind TEXT, oil_origin__owner__id INTEGER",
        projection: "a.value ->> 'terrain_id', a.value ->> 'team_id', a.value ->> 'terrain_type', a.value ->> '$.origin.kind',
                     a.value ->> '$.origin.owner.kind', a.value ->> '$.origin.owner.id', a.value ->> '$.origin.skill_id',
                     a.value ->> '$.origin.sub_index', a.value ->> '$.origin.layout_ordinal', a.value ->> '$.origin.ignited_by.kind',
                     a.value ->> '$.origin.ignited_by.id', a.value ->> '$.origin.oil_origin.kind',
                     a.value ->> '$.origin.oil_origin.team_id', a.value ->> '$.origin.oil_origin.layout_ordinal',
                     a.value ->> '$.origin.oil_origin.sub_index', a.value ->> '$.origin.oil_origin.skill_id',
                     a.value ->> '$.origin.oil_origin.owner.kind', a.value ->> '$.origin.oil_origin.owner.id'",
    },
];

fn settlement_schema() -> Vec<SchemaTable> {
    let mut tables = Vec::new();
    for (name, key, columns) in [
        (
            "settlement_teams",
            &["team_id"][..],
            &["team_id", "score", "core_damage"][..],
        ),
        (
            "settlement_formations",
            &["formation_id"][..],
            &["formation_id", "team_id", "experience", "max_experience"][..],
        ),
        (
            "settlement_contraptions",
            &["team_id", "deployment_index"][..],
            &["team_id", "deployment_index"][..],
        ),
    ] {
        tables.push(SchemaTable {
            name: name.to_owned(),
            member: "meta.json".to_owned(),
            origin: "settlement",
            key: key.iter().map(|key| (*key).to_owned()).collect(),
            columns: columns
                .iter()
                .map(|name| SchemaColumn {
                    name: (*name).to_owned(),
                    sql_type: "INTEGER",
                    nullable: false,
                    path: (*name).to_owned(),
                    tags: None,
                })
                .collect(),
        });
    }
    tables
}

fn bind(
    statement: &mut rusqlite::Statement<'_>,
    parameters: &BTreeMap<String, String>,
    unused: &mut BTreeSet<String>,
) -> Result<(), Failure> {
    for index in 1..=statement.parameter_count() {
        let name = statement
            .parameter_name(index)
            .ok_or_else(|| Failure::usage("a query's parameters are named, :name"))?;
        let key = name.trim_start_matches([':', '@', '$']).to_owned();
        let value = parameters
            .get(&key)
            .ok_or_else(|| Failure::usage(format!("the query takes --param {key}=<value>")))?;
        statement
            .raw_bind_parameter(index, parameter(value))
            .map_err(sqlite)?;
        unused.remove(&key);
    }
    Ok(())
}

fn parameter(value: &str) -> Sql {
    value
        .parse::<i64>()
        .map(Sql::Integer)
        .or_else(|_| value.parse::<f64>().map(Sql::Real))
        .unwrap_or_else(|_| Sql::Text(value.to_owned()))
}

fn statements(sql: &str) -> Vec<&str> {
    let bytes = sql.as_bytes();
    let mut statements = Vec::new();
    let (mut start, mut at) = (0, 0);
    while at < bytes.len() {
        match bytes[at] {
            quote @ (b'\'' | b'"' | b'`') => {
                at += 1;
                while at < bytes.len() {
                    if bytes[at] == quote {
                        if bytes.get(at + 1) == Some(&quote) {
                            at += 1;
                        } else {
                            break;
                        }
                    }
                    at += 1;
                }
            }
            b'[' => {
                while at < bytes.len() && bytes[at] != b']' {
                    at += 1;
                }
            }
            b'-' if bytes.get(at + 1) == Some(&b'-') => {
                while at < bytes.len() && bytes[at] != b'\n' {
                    at += 1;
                }
            }
            b'/' if bytes.get(at + 1) == Some(&b'*') => {
                at += 2;
                while at + 1 < bytes.len() && !(bytes[at] == b'*' && bytes[at + 1] == b'/') {
                    at += 1;
                }
                at += 1;
            }
            b';' => {
                statements.push(&sql[start..at]);
                start = at + 1;
            }
            _ => {}
        }
        at += 1;
    }
    statements.push(&sql[start.min(sql.len())..]);
    statements
        .into_iter()
        .filter(|statement| !is_blank(statement))
        .collect()
}

fn is_blank(sql: &str) -> bool {
    let mut rest = sql.trim_start();
    loop {
        if let Some(line) = rest.strip_prefix("--") {
            rest = line
                .split_once('\n')
                .map_or("", |(_, after)| after)
                .trim_start();
        } else if let Some(block) = rest.strip_prefix("/*") {
            rest = block
                .split_once("*/")
                .map_or("", |(_, after)| after)
                .trim_start();
        } else {
            return rest.is_empty();
        }
    }
}

#[allow(clippy::needless_pass_by_value)]
fn sqlite(error: rusqlite::Error) -> Failure {
    Failure::failed(format!("sqlite: {error}"))
}

struct Answer {
    columns: Vec<String>,
    rows: Vec<Vec<Sql>>,
}

impl Answer {
    fn json(&self) -> Value {
        let cell = |value: &Sql| match value {
            Sql::Null => Value::Null,
            Sql::Integer(integer) => Value::from(*integer),
            Sql::Real(real) => Value::from(*real),
            Sql::Text(text) => Value::from(text.clone()),
            Sql::Blob(blob) => Value::from(flatten::hex(blob)),
        };
        serde_json::json!({
            "schema": "mechcore.probe.query",
            "columns": self.columns,
            "rows": self.rows.iter().map(|row| row.iter().map(cell).collect::<Vec<_>>()).collect::<Vec<_>>(),
        })
    }

    fn text(&self) -> String {
        let cells = self
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|value| match value {
                        Sql::Null => (String::new(), false),
                        Sql::Integer(integer) => (integer.to_string(), true),
                        Sql::Real(real) => (real.to_string(), true),
                        Sql::Text(text) => (text.clone(), false),
                        Sql::Blob(blob) => (flatten::hex(blob), false),
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let widths = self
            .columns
            .iter()
            .enumerate()
            .map(|(index, name)| {
                cells
                    .iter()
                    .map(|row| row[index].0.chars().count())
                    .chain([name.chars().count()])
                    .max()
                    .unwrap_or(0)
            })
            .collect::<Vec<_>>();
        let line = |values: Vec<(String, bool)>| {
            values
                .iter()
                .zip(&widths)
                .map(|((value, right), width)| {
                    if *right {
                        format!("{value:>width$}")
                    } else {
                        format!("{value:<width$}")
                    }
                })
                .collect::<Vec<_>>()
                .join("  ")
                .trim_end()
                .to_owned()
        };
        let mut text = line(
            self.columns
                .iter()
                .map(|name| (name.clone(), false))
                .collect(),
        );
        text.push('\n');
        for row in cells {
            text.push_str(&line(row));
            text.push('\n');
        }
        text
    }
}

#[derive(Serialize)]
#[allow(clippy::struct_field_names)]
struct SchemaReport {
    schema: &'static str,
    tables: Vec<SchemaTable>,
}

#[derive(Serialize)]
struct SchemaTable {
    name: String,
    member: String,
    origin: &'static str,
    key: Vec<String>,
    columns: Vec<SchemaColumn>,
}

#[derive(Serialize)]
struct SchemaColumn {
    name: String,
    #[serde(rename = "type")]
    sql_type: &'static str,
    nullable: bool,
    path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tags: Option<Vec<String>>,
}

impl SchemaColumn {
    fn of(column: &Column) -> Self {
        Self {
            name: column.name.clone(),
            sql_type: column.sql_type(),
            nullable: column.nullable,
            path: column.path.clone(),
            tags: column.tag_names(),
        }
    }
}

fn schema_text(schema: &SchemaReport) -> String {
    let mut text = String::new();
    for table in &schema.tables {
        let _ = writeln!(
            text,
            "{} ({}, {}) key {}",
            table.name,
            table.member,
            table.origin,
            table.key.join(", ")
        );
        for column in &table.columns {
            let _ = writeln!(
                text,
                "  {} {}{}{}",
                column.name,
                column.sql_type,
                if column.nullable { " null" } else { "" },
                column
                    .tags
                    .as_ref()
                    .map(|tags| format!(" [{}]", tags.join(" ")))
                    .unwrap_or_default()
            );
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use mechcore_mcfr::{
        DamageStatistics, Domain, DurableContext, FormationIdentity, FormationState, GaugeI32,
        Identities, LiveUnitState, McfrWriter, MotionState, ObjectKind, ObjectRef,
        PersonalShieldState, Producer, QPlanar, QVec3, Rational, RecorderKind, Settlement,
        TeamSettlement, TransitionEvents, UnitIdentity, UnitOrigin, Visibility, WorldSnapshot,
    };
    use mechcore_protocol::{ExpRange, ProbeWriter, RvoExit, RvoSolve, RvoVec, TargetRefs};

    fn args(items: &[&str]) -> Args {
        Args::new(items.iter().map(|item| (*item).to_owned()))
    }

    #[allow(clippy::too_many_lines)]
    fn write_sample_recording(path: &Path) -> (String, String) {
        let catalog = crate::pack::load_catalog().expect("load active catalog");
        let unit_type_id =
            u32::try_from(catalog.unit_id_from_type("marksman").expect("marksman")).unwrap();
        let layout = catalog
            .parse_layout_yaml(
                br"kind: layout
seed: 42
round: 1
blue:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}}
red:
  units:
  - {name: marksman, index: 0, position: {x: 0, y: -50}}
",
            )
            .unwrap();
        let context = DurableContext {
            logic_step: Rational {
                numerator: 1,
                denominator: 20,
            },
            time_units_per_second: 2_000,
            combat_round: 1,
            match_seed: 42,
        };
        let unit = |unit_id: u64, team_id: u32, x_m: i64| LiveUnitState {
            unit_id,
            team_id,
            original_team_id: team_id,
            formation_id: Some(unit_id),
            unit_type_id,
            domain: Domain::Ground,
            position: QVec3 {
                x: x_m << 32,
                y: 0,
                z: 0,
            },
            body_rotation: 0,
            turret_rotation: None,
            velocity: QPlanar { x: 0, z: 0 },
            motion_state: MotionState::Moving,
            mech_lock_target: Some(ObjectRef::new(ObjectKind::Unit, 3 - unit_id)),
            collision_radius: 1 << 32,
            life: GaugeI32 {
                current: 100,
                maximum: 100,
            },
            active: true,
            targetable: true,
            visibility: Visibility::Normal,
            buffs: Vec::new(),
            personal_shield: PersonalShieldState {
                active: false,
                enabled: false,
                energy: GaugeI32 {
                    current: 0,
                    maximum: 0,
                },
            },
            move_speed: 6 << 32,
            skills: Vec::new(),
            control: None,
            rebirth_count: 0,
            siege_elapsed: None,
            production_lines: Vec::new(),
        };
        let mut snapshot = WorldSnapshot {
            live_units: vec![unit(1, 0, -10), unit(2, 1, 10)],
            rebirths: Vec::new(),
            projectiles: Vec::new(),
            buildings: Vec::new(),
            shields: Vec::new(),
            terrains: Vec::new(),
            statistics: vec![
                DamageStatistics {
                    team_id: 0,
                    recorder: RecorderKind::Formation,
                    recorder_id: 1,
                    damage: 0,
                    damage_real: 0,
                    kills: 0,
                    damage_taken: 0,
                },
                DamageStatistics {
                    team_id: 1,
                    recorder: RecorderKind::Formation,
                    recorder_id: 2,
                    damage: 0,
                    damage_real: 0,
                    kills: 0,
                    damage_taken: 0,
                },
            ],
            formations: vec![
                FormationState {
                    team_id: 0,
                    formation_id: 1,
                    experience: 0,
                    max_experience: 100 << 32,
                },
                FormationState {
                    team_id: 1,
                    formation_id: 2,
                    experience: 0,
                    max_experience: 100 << 32,
                },
            ],
        };
        snapshot.canonicalize();
        let identities = Identities {
            buildings: Vec::new(),
            formations: vec![
                FormationIdentity {
                    formation_id: 1,
                    level: 1,
                    members: vec![1],
                    name: "marksman".into(),
                    placement_index: 0,
                    team_id: 0,
                    unit_type_id,
                },
                FormationIdentity {
                    formation_id: 2,
                    level: 1,
                    members: vec![2],
                    name: "marksman".into(),
                    placement_index: 0,
                    team_id: 1,
                    unit_type_id,
                },
            ],
            missiles: Vec::new(),
            shields: Vec::new(),
            skills: Vec::new(),
            terrains: Vec::new(),
            units: vec![
                UnitIdentity {
                    initial_max_life: None,
                    level: 1,
                    origin: UnitOrigin::Deployed { formation_id: 1 },
                    original_team_id: 0,
                    unit_id: 1,
                    unit_type_id,
                },
                UnitIdentity {
                    initial_max_life: None,
                    level: 1,
                    origin: UnitOrigin::Deployed { formation_id: 2 },
                    original_team_id: 1,
                    unit_id: 2,
                    unit_type_id,
                },
            ],
        };
        let settlement = Settlement {
            formations: snapshot.formations.clone(),
            teams: vec![
                TeamSettlement {
                    team_id: 0,
                    score: 0,
                    retained_contraptions: Vec::new(),
                },
                TeamSettlement {
                    team_id: 1,
                    score: 0,
                    retained_contraptions: Vec::new(),
                },
            ],
        };
        let mut writer =
            McfrWriter::create_with(path, Producer::Game, &catalog, &context, &layout).unwrap();
        let empty = TransitionEvents { events: Vec::new() };
        writer.append_tick(snapshot.clone(), &empty).unwrap();
        writer.append_tick(snapshot, &empty).unwrap();
        let hashes = writer.finish(&settlement, &identities).unwrap();
        (hashes.result_hash, catalog.build.clone())
    }

    fn sample_rvo_solve(unit_id: u64, speed_m: i64) -> RvoSolve {
        RvoSolve {
            agent: ObjectRef::new(ObjectKind::Unit, unit_id),
            exit: RvoExit::Free,
            position: RvoVec { x: -10 << 32, y: 0 },
            elevation_raw: 0,
            height_raw: 1 << 32,
            current_velocity: RvoVec { x: 0, y: 0 },
            desired_velocity: RvoVec {
                x: speed_m << 32,
                y: 0,
            },
            desired_target: RvoVec {
                x: speed_m << 32,
                y: 0,
            },
            desired_speed_raw: speed_m << 32,
            max_speed_raw: speed_m << 32,
            radius_outer_raw: 1 << 32,
            radius_inner_raw: 1 << 32,
            size: 1,
            priority_raw: 1 << 32,
            layer: 1,
            collides_with: 1,
            group: 0,
            ignore_same_group: false,
            team_id: 0,
            team_radius_raw: 0,
            max_neighbours: 20,
            neighbour_count: 0,
            biased_velocity: Some(RvoVec {
                x: speed_m << 32,
                y: 0,
            }),
            biased_target: Some(RvoVec {
                x: speed_m << 32,
                y: 0,
            }),
            first_trace_point: None,
            first_trace_score_raw: None,
            second_trace_point: None,
            second_trace_score_raw: None,
            output_target: Some(RvoVec {
                x: speed_m << 32,
                y: 0,
            }),
            output_speed_raw: Some(speed_m << 32),
        }
    }

    #[test]
    fn joins_pure_mcfr_with_autodiscovered_sidecar_and_flattens_nested_lists() {
        let dir = tempfile::tempdir().unwrap();
        let rec = dir.path().join("battle.mcfr");
        let (result_hash, build) = write_sample_recording(&rec);

        let sidecar = sidecar_dir_for_recording(&rec);
        let mut pw = ProbeWriter::create(&sidecar, false).unwrap();
        pw.append(1, &[sample_rvo_solve(1, 6)]).unwrap();
        pw.append(
            1,
            &[ExpRange {
                target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                before: vec![1],
                added: vec![2],
            }],
        )
        .unwrap();
        pw.finish(&result_hash, &build, "game", 1).unwrap();

        let opts = parse_query_options(args(&[
            rec.to_str().unwrap(),
            "--sql",
            "SELECT u.unit_id, i.name, p.exit, q32(p.output_speed_raw) AS spd, e.value AS added_f \
             FROM units u \
             JOIN identities_units iu ON iu.unit_id = u.unit_id \
             JOIN identities_formations i ON i.formation_id = iu.formation_id \
             JOIN probe_rvo_solve p ON p.tick = u.tick AND p.agent__id = u.unit_id \
             JOIN probe_exp_range__added e ON e.row = 0 \
             WHERE u.tick = :t",
            "--param",
            "t=1",
        ]))
        .unwrap();
        let mut db = ProbeDatabase::open(&opts).unwrap();
        let Asked::Sql(sql) = &opts.asked else {
            unreachable!()
        };
        let answer = db.query(sql, &opts.parameters).unwrap().json();
        assert_eq!(
            answer["columns"],
            serde_json::json!(["unit_id", "name", "exit", "spd", "added_f"])
        );
        assert_eq!(
            answer["rows"],
            serde_json::json!([[1, "marksman", "free", 6.0, 2]])
        );

        // Verify --schema lists both MCFR and probe tables.
        let schema_report = db.schema().unwrap();
        let table_names: Vec<&str> = schema_report
            .tables
            .iter()
            .map(|t| t.name.as_str())
            .collect();
        assert!(table_names.contains(&"units"));
        assert!(table_names.contains(&"identities_units"));
        assert!(table_names.contains(&"probe_rvo_solve"));
        assert!(table_names.contains(&"probe_exp_range__added"));
        assert!(table_names.contains(&"probe_manifests"));
    }

    #[test]
    fn hash_mismatch_fails_closed_unless_overridden() {
        let dir = tempfile::tempdir().unwrap();
        let rec = dir.path().join("battle.mcfr");
        let (_result_hash, build) = write_sample_recording(&rec);

        let sidecar = sidecar_dir_for_recording(&rec);
        let mut pw = ProbeWriter::create(&sidecar, false).unwrap();
        pw.append(1, &[sample_rvo_solve(1, 6)]).unwrap();
        pw.finish("deadbeef".repeat(8), &build, "game", 1).unwrap();

        let strict_opts = parse_query_options(args(&[
            rec.to_str().unwrap(),
            "--sql",
            "SELECT count(*) FROM probe_rvo_solve",
        ]))
        .unwrap();
        let err = ProbeDatabase::open(&strict_opts).err().unwrap();
        assert!(
            err.reason().contains("does not match recording"),
            "{}",
            err.reason()
        );

        let override_opts = parse_query_options(args(&[
            rec.to_str().unwrap(),
            "--allow-hash-mismatch",
            "--sql",
            "SELECT count(*) FROM probe_rvo_solve",
        ]))
        .unwrap();
        let mut db = ProbeDatabase::open(&override_opts).unwrap();
        let Asked::Sql(sql) = &override_opts.asked else {
            unreachable!()
        };
        let answer = db.query(sql, &override_opts.parameters).unwrap().json();
        assert_eq!(answer["rows"], serde_json::json!([[1]]));
    }

    #[test]
    fn standalone_probe_dir_and_multi_probe_aliases_work() {
        let dir = tempfile::tempdir().unwrap();
        let game_dir = dir.path().join("game.probes");
        let sim_dir = dir.path().join("sim.probes");

        let mut gpw = ProbeWriter::create(&game_dir, false).unwrap();
        gpw.append(1, &[sample_rvo_solve(1, 6)]).unwrap();
        gpw.append(
            1,
            &[TargetRefs {
                unit: ObjectRef::new(ObjectKind::Unit, 1),
                mech_lock_target: Some(ObjectRef::new(ObjectKind::Unit, 2)),
                normal_skill_fields_available: true,
                skill_lock_target: None,
                skill_attack_target: None,
                skill_state: Some("SkillIdleState".into()),
                skill_attack_phase: None,
                skill_is_idle: Some(true),
            }],
        )
        .unwrap();
        gpw.finish("aaa", "2.0.0", "game", 1).unwrap();

        let mut spw = ProbeWriter::create(&sim_dir, false).unwrap();
        spw.append(1, &[sample_rvo_solve(1, 7)]).unwrap();
        spw.finish("bbb", "2.0.0", "simulator", 1).unwrap();

        // Standalone probe directory query.
        let standalone = parse_query_options(args(&[
            game_dir.to_str().unwrap(),
            "--sql",
            "SELECT unit__kind, unit__id, skill_state FROM probe_target_refs",
        ]))
        .unwrap();
        let mut db = ProbeDatabase::open(&standalone).unwrap();
        let Asked::Sql(sql) = &standalone.asked else {
            unreachable!()
        };
        assert_eq!(
            db.query(sql, &standalone.parameters).unwrap().json()["rows"],
            serde_json::json!([["unit", 1, "SkillIdleState"]])
        );

        // Multi-probe query via --probes game=... --probes sim=...
        let sql_file = dir.path().join("compare.sql");
        std::fs::write(
            &sql_file,
            "SELECT q32(g.output_speed_raw) AS game_spd, q32(s.output_speed_raw) AS sim_spd \
             FROM game_rvo_solve g JOIN sim_rvo_solve s ON g.tick = s.tick AND g.agent__id = s.agent__id;",
        )
        .unwrap();
        let multi = parse_query_options(args(&[
            "--probes",
            &format!("game={}", game_dir.display()),
            "--probes",
            &format!("sim={}", sim_dir.display()),
            "--sql-file",
            sql_file.to_str().unwrap(),
        ]))
        .unwrap();
        let mut db = ProbeDatabase::open(&multi).unwrap();
        let Asked::Sql(sql) = &multi.asked else {
            unreachable!()
        };
        assert_eq!(
            db.query(sql, &multi.parameters).unwrap().json()["rows"],
            serde_json::json!([[6.0, 7.0]])
        );
    }

    #[test]
    fn probe_channel_colliding_with_reserved_table_name_is_refused_cleanly() {
        #[derive(serde::Serialize, serde::Deserialize)]
        struct ManifestCollisionRow {
            marker: u32,
        }
        impl mechcore_protocol::ProbeRow for ManifestCollisionRow {
            const CHANNEL: &'static str = "manifests";
        }

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("collide.probes");
        let mut pw = ProbeWriter::create(&target, false).unwrap();
        pw.append(1, &[ManifestCollisionRow { marker: 1 }]).unwrap();
        pw.finish("aaa", "2.0.0", "game", 1).unwrap();

        let opts = parse_query_options(args(&[
            target.to_str().unwrap(),
            "--sql",
            "SELECT * FROM probe_manifests",
        ]))
        .unwrap();
        let err = ProbeDatabase::open(&opts).err().unwrap();
        assert!(
            err.reason().contains("collides with an existing table"),
            "{}",
            err.reason()
        );
    }
}
