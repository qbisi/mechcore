//! Recording headers as relational tables. Layout placements use their
//! permanent formation IDs even if every member dies on the first update.
//! The three JSON headers are ready when the cache is initialized.

use mechcore_document::Layout;
use rusqlite::{Connection, Transaction, params};

/// A projection of one header array, or one nested array with its ordinal.
/// SQL fragments here are constants. All recording data stays in bound
/// parameters or the database's `meta` table.
pub(super) struct Table {
    pub name: &'static str,
    pub key: &'static [&'static str],
    columns: &'static str,
    projection: &'static str,
}

impl Table {
    pub(super) fn origin(&self) -> &'static str {
        if self.name.starts_with("identities_") {
            "identities"
        } else {
            "layout"
        }
    }

    pub(super) fn create(&self, connection: &Connection) -> rusqlite::Result<()> {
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

    pub(super) fn fill(
        &self,
        transaction: &Transaction<'_>,
        layout: &Layout,
    ) -> rusqlite::Result<()> {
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
            transaction.execute(&format!(
                "INSERT INTO {} SELECT {} FROM json_each((SELECT value FROM meta WHERE key = 'identities.json'), '$.{section}') a{nested}",
                self.name, self.projection
            ), [])?;
        }
        Ok(())
    }
}

pub(super) const TABLES: &[Table] = &[
    Table {
        name: "layout", key: &[],
        columns: "game_build TEXT NOT NULL, map_id INTEGER, seed INTEGER NOT NULL, round INTEGER NOT NULL",
        projection: "",
    },
    Table {
        name: "layout_units", key: &["side", "placement"],
        columns: "side TEXT NOT NULL, team_id INTEGER NOT NULL, placement INTEGER NOT NULL, name TEXT NOT NULL, formation_id INTEGER NOT NULL",
        projection: "CASE a.value ->> 'team_id' WHEN 0 THEN 'blue' ELSE 'red' END, a.value ->> 'team_id',
                     a.value ->> 'placement_index', a.value ->> 'name', a.value ->> 'formation_id'",
    },
    Table {
        name: "identities_units", key: &["unit_id"],
        columns: "unit_id INTEGER NOT NULL, original_team_id INTEGER NOT NULL, unit_type_id INTEGER NOT NULL,
                  level INTEGER NOT NULL, origin TEXT NOT NULL, formation_id INTEGER, skill_id INTEGER,
                  parent_unit_id INTEGER, cause TEXT, initial_max_life INTEGER",
        projection: "a.value ->> 'unit_id', a.value ->> 'original_team_id', a.value ->> 'unit_type_id',
                     a.value ->> 'level', a.value ->> '$.origin.kind', a.value ->> '$.origin.formation_id',
                     a.value ->> '$.origin.skill_id', a.value ->> '$.origin.parent_unit_id', a.value ->> '$.origin.cause', a.value ->> 'initial_max_life'",
    },
    Table {
        name: "identities_formations", key: &["formation_id"],
        columns: "formation_id INTEGER NOT NULL, team_id INTEGER NOT NULL, placement_index INTEGER NOT NULL,
                  name TEXT NOT NULL, unit_type_id INTEGER NOT NULL, level INTEGER NOT NULL",
        projection: "a.value ->> 'formation_id', a.value ->> 'team_id', a.value ->> 'placement_index',
                     a.value ->> 'name', a.value ->> 'unit_type_id', a.value ->> 'level'",
    },
    Table {
        name: "identities_formations__members", key: &["formation_id", "ordinal"],
        columns: "formation_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, value INTEGER NOT NULL",
        projection: "a.value ->> 'formation_id', m.key, m.value",
    },
    Table {
        name: "identities_buildings", key: &["building_id"],
        columns: "building_id INTEGER NOT NULL, team_id INTEGER NOT NULL, building_type_id INTEGER NOT NULL, kind TEXT NOT NULL,
                  name TEXT NOT NULL, construction_index INTEGER, contraption_index INTEGER, recorder_id INTEGER",
        projection: "(SELECT min(value) FROM json_each(a.value, '$.members')), a.value ->> 'team_id', a.value ->> 'building_type_id',
                     a.value ->> 'kind', a.value ->> 'name', a.value ->> 'construction_index',
                     a.value ->> 'contraption_index', a.value ->> 'recorder_id'",
    },
    Table {
        name: "identities_buildings__members", key: &["building_id", "ordinal"],
        columns: "building_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, value INTEGER NOT NULL",
        projection: "(SELECT min(value) FROM json_each(a.value, '$.members')), m.key, m.value",
    },
    Table {
        name: "identities_missiles", key: &["projectile_id"],
        columns: "projectile_id INTEGER NOT NULL, team_id INTEGER NOT NULL, contraption_index INTEGER NOT NULL",
        projection: "a.value ->> 'projectile_id', a.value ->> 'team_id', a.value ->> 'contraption_index'",
    },
    Table {
        name: "identities_shields", key: &["shield_id"],
        columns: "shield_id INTEGER NOT NULL, team_id INTEGER NOT NULL, source_kind TEXT NOT NULL, contraption_index INTEGER,
                  skill_id INTEGER, layout_ordinal INTEGER, owner__kind TEXT, owner__id INTEGER, initial_max_energy INTEGER",
        projection: "a.value ->> 'shield_id', a.value ->> 'team_id', a.value ->> 'source_kind',
                     a.value ->> 'contraption_index', a.value ->> 'skill_id', a.value ->> 'layout_ordinal',
                     a.value ->> '$.owner.kind', a.value ->> '$.owner.id', a.value ->> 'initial_max_energy'",
    },
    Table {
        name: "identities_skills", key: &["skill_id"],
        columns: "skill_id INTEGER NOT NULL, team_id INTEGER NOT NULL, layout_ordinal INTEGER NOT NULL,
                  name TEXT NOT NULL, skill_type_id INTEGER NOT NULL, trigger_tick INTEGER",
        projection: "a.value ->> 'skill_id', a.value ->> 'team_id', a.value ->> 'layout_ordinal',
                     a.value ->> 'name', a.value ->> 'skill_type_id', a.value ->> 'trigger_tick'",
    },
    Table {
        name: "identities_skills__positions", key: &["skill_id", "ordinal"],
        columns: "skill_id INTEGER NOT NULL, ordinal INTEGER NOT NULL, x INTEGER NOT NULL, y INTEGER NOT NULL, z INTEGER NOT NULL",
        projection: "a.value ->> 'skill_id', m.key, m.value ->> 'x', m.value ->> 'y', m.value ->> 'z'",
    },
    Table {
        name: "identities_terrains", key: &["terrain_id"],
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
