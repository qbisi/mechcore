//! Immutable deployment and creation records for an entire fight.

use serde::{Deserialize, Serialize};

use crate::{ObjectRef, QVec3, TerrainType};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identities {
    pub buildings: Vec<BuildingIdentity>,
    pub formations: Vec<FormationIdentity>,
    pub missiles: Vec<MissileIdentity>,
    pub shields: Vec<ShieldIdentity>,
    pub skills: Vec<SkillIdentity>,
    pub terrains: Vec<TerrainIdentity>,
    pub units: Vec<UnitIdentity>,
}

impl Identities {
    /// Looks up the owning team of a triggered missile contraption projectile.
    #[must_use]
    pub fn missile_team(&self, projectile_id: u64) -> Option<u32> {
        let index = self
            .missiles
            .binary_search_by_key(&projectile_id, |m| m.projectile_id)
            .ok()?;
        Some(self.missiles[index].team_id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildingIdentity {
    pub building_type_id: u32,
    #[serde(flatten)]
    pub kind: BuildingKind,
    pub members: Vec<u64>,
    pub name: String,
    pub team_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BuildingKind {
    Tower,
    Construction {
        construction_index: i32,
        recorder_id: u64,
    },
    Interceptor {
        contraption_index: i32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FormationIdentity {
    pub formation_id: u64,
    pub level: u32,
    pub members: Vec<u64>,
    pub name: String,
    pub placement_index: i32,
    pub team_id: u32,
    pub unit_type_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MissileIdentity {
    pub contraption_index: i32,
    pub projectile_id: u64,
    pub team_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShieldIdentity {
    /// Deployed or airdropped shield destroyed before its first snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_max_energy: Option<i32>,
    pub shield_id: u64,
    pub team_id: u32,
    #[serde(flatten)]
    pub source: ShieldOrigin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source_kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShieldOrigin {
    Contraption {
        contraption_index: i32,
    },
    CommanderSkill {
        #[serde(skip_serializing_if = "Option::is_none")]
        skill_id: Option<u64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        layout_ordinal: Option<u32>,
    },
    OwnerAdvanced {
        owner: ObjectRef,
    },
    SpawnedTemporary {
        owner: ObjectRef,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillIdentity {
    pub layout_ordinal: u32,
    pub name: String,
    pub positions: Vec<QVec3>,
    pub skill_id: u64,
    pub skill_type_id: u32,
    pub team_id: u32,
    pub trigger_tick: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerrainIdentity {
    pub origin: TerrainOrigin,
    pub team_id: Option<u32>,
    pub terrain_id: u64,
    pub terrain_type: TerrainType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TerrainOrigin {
    BattleSkill {
        skill_id: u64,
        sub_index: u32,
    },
    StandingOil {
        layout_ordinal: u32,
        sub_index: u32,
    },
    Unit {
        owner: ObjectRef,
    },
    IgnitedOil {
        ignited_by: ObjectRef,
        oil_origin: OilOrigin,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum OilOrigin {
    Unit {
        owner: ObjectRef,
    },
    BattleSkill {
        skill_id: u64,
        sub_index: u32,
    },
    StandingOil {
        layout_ordinal: u32,
        sub_index: u32,
        team_id: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitIdentity {
    /// Battle skill summon that never appeared in a live snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub initial_max_life: Option<i32>,
    pub level: u32,
    pub origin: UnitOrigin,
    pub original_team_id: u32,
    pub unit_id: u64,
    pub unit_type_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum UnitOrigin {
    Deployed {
        formation_id: u64,
    },
    Summon {
        skill_id: u64,
    },
    Produced {
        cause: ProductionCause,
        parent_unit_id: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProductionCause {
    Production,
    DeathSplit,
    BuffSummon,
}
