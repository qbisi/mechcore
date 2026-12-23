//! Frontend-independent playback [`Timeline`] projection aligned with MCFR.
//!
//! See `docs/spec/engine/timeline.md` for the authoritative schema contract.

pub mod arsenal;
mod builder;
pub mod deployment;
pub mod opening;
pub mod roster;
pub mod session;
pub mod skills;
pub mod tower;
pub mod track;

pub use arsenal::{Arsenal, HeldItem, SkillSlot, arsenal, released_with as released_arsenal_with};
pub use deployment::{Deployment, DeploymentGeometry};
pub use opening::{
    AppliedDeploymentSkill, DeploymentSkillKind, EquippedItem, NewContraption, Opening,
    OpeningAction, OpeningFormation, OpeningOrigin, OpeningReinforceChoice, OpeningSide,
    RecoveredConstruction, Stance, opening_from_layout, opening_from_match, placement_stance,
};
pub use roster::{RosterEntry, RosterTechnology, unit_roster_with};
pub use session::{
    ComputedRound, PreparedSession, RoundSpec, compute_round, compute_round_cancellable,
    prepare_session, timeline_from_recording,
};
pub use skills::{
    AttackCycle, PreemptiveSpan, SkillPathKind, SkillRole, SkillSlotMeta, SkillSlotStatus,
    SkillStateSpan, SkillTargetSpan, SkillTiming, SweepStroke,
};
pub use tower::{TowerCards, TowerChoice, tower_cards_with, tower_cards_with_opening};
pub use track::{Step, Track};

use mechcore_document::{CompiledCatalog, Layout, Region};
use mechcore_mcfr::{
    BuffDataRef, BuffRemovedReason, BuildingDestroyedReason, ObjectRef, QVec3, RecorderKind,
    Recording, ShieldDestroyedReason, ShieldOrigin, ShieldRoundPolicy, ShieldSourceKind,
    TerrainGridState, TerrainOrigin, TerrainRemovedReason, TerrainType, UnitDeathReason,
    UnitOrigin, UnitPose,
};
use serde::{Deserialize, Serialize};

use builder::Builder;

pub const SCHEMA: &str = "mechcore.timeline";

/// Logic ticks per second: the `1/20` logic step MCFR's `DurableContext`
/// fixes for every producer.
pub(crate) const TICKS_PER_SECOND: u32 = 20;

/// Room left around the six deployment regions and the farthest object, 25
/// metres.
pub(crate) const MARGIN: i64 = 2_500;

#[derive(Debug)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<mechcore_mcfr::Error> for Error {
    fn from(error: mechcore_mcfr::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self(message)
    }
}

/// Complete playback timeline projected from an MCFR [`Recording`] and
/// optional match context (`docs/spec/engine/timeline.md`).
#[derive(Debug, Serialize)]
pub struct Timeline {
    pub schema: &'static str,
    pub game_build: String,
    /// Who fought it: `game` or `simulator`.
    pub producer: &'static str,
    pub round: i32,
    /// The last tick; combat plays ticks `1..=ticks`.
    pub ticks: u32,
    pub ticks_per_second: u32,
    pub cores: [Core; 2],
    pub rosters: [Vec<RosterEntry>; 2],
    pub arsenals: [Arsenal; 2],
    /// Survivors' score contributions, checked against recorded settlement.
    pub score_sources: Vec<ScoreSource>,
    pub field: Field,
    pub regions: Vec<DeploymentRegion>,
    /// Pre-combat opening (`S(0)`) state and net round deployment operations.
    pub opening: Opening,
    pub units: Vec<Unit>,
    pub rebirths: Vec<Rebirth>,
    pub buildings: Vec<Building>,
    pub projectiles: Vec<Projectile>,
    pub shields: Vec<Shield>,
    pub terrains: Vec<Terrain>,
    pub deployments: Vec<Deployment>,
    pub formations: Vec<FormationTrack>,
    pub statistics: Vec<StatisticTrack>,
    pub events: Vec<TimelineEvent>,
    /// Clip names referenced by [`Pose::clip`]; omitted when no pose channel exists.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<String>,
}

/// Player core health, supply, officers, and tower cards.
#[derive(Debug, Serialize)]
pub struct Core {
    pub name: String,
    pub begin: Option<i32>,
    pub maximum: Option<i32>,
    pub damage: i32,
    /// Remaining supply after deployment; zero when the input has no economy.
    pub supply: i32,
    pub officers: Vec<Officer>,
    pub tower_cards: TowerCards,
}

/// Officer held in this deployment.
///
/// The engine fills `id` and `name` from the active build catalog; `effect` is
/// optional presentation text omitted when empty.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Officer {
    pub id: i32,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effect: String,
}

#[derive(Debug, Serialize)]
pub struct ScoreSource {
    pub unit: u64,
    pub team: u32,
    pub score: i64,
    pub x: i64,
    pub y: i64,
    pub z: i64,
}

/// One of a side's three deployment regions, in world centimetres.
#[derive(Debug, Serialize)]
pub struct DeploymentRegion {
    pub team: u32,
    pub flank: bool,
    pub x0: i64,
    pub z0: i64,
    pub x1: i64,
    pub z1: i64,
}

pub(crate) fn deployment_regions() -> Vec<DeploymentRegion> {
    let mut regions = Vec::new();
    for team in [0, 1] {
        let turn = if team == 0 { 100 } else { -100 };
        for region in Region::ALL {
            let ((x0, y0), (x1, y1)) = region.bounds();
            let (xa, xb) = (x0 * turn, x1 * turn);
            let (za, zb) = (y0 * turn, y1 * turn);
            regions.push(DeploymentRegion {
                team,
                flank: region.is_flank(),
                x0: xa.min(xb),
                z0: za.min(zb),
                x1: xa.max(xb),
                z1: za.max(zb),
            });
        }
    }
    regions
}

/// The rectangle the viewport frames, centred on the map's centre.
#[derive(Debug, Serialize)]
pub struct Field {
    pub half_width: i64,
    pub half_depth: i64,
}

/// One combat unit with multi-span alive segments, authoritative identity,
/// skill slot metadata, attack cycles, buffs, mind-control, and production.
#[derive(Debug, Serialize)]
pub struct Unit {
    pub id: u64,
    pub unit_type: u32,
    pub kind: String,
    pub level: u32,
    pub original_team: u32,
    pub origin: UnitOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formation: Option<u64>,
    pub air: bool,
    pub radius: i64,
    pub max_life: i32,
    pub skills: Vec<SkillSlotMeta>,
    pub spans: Vec<UnitSpan>,
    pub teams: Vec<TeamSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attack_cycles: Vec<AttackCycle>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_states: Vec<SkillStateSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_targets: Vec<SkillTargetSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skill_lock_targets: Vec<SkillTargetSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lock_targets: Vec<TargetSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub preemptive: Vec<PreemptiveSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tech_disabled: Vec<TickSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub buffs: Vec<BuffSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<ControlSpan>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub production_lines: Vec<ProductionLineTrack>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underground: Option<Underground>,
}

/// One contiguous alive lifetime segment `[from, to]` of a [`Unit`].
#[derive(Debug, Serialize)]
pub struct UnitSpan {
    pub from: u32,
    pub to: u32,
    pub rebirth_count: u32,
    pub x: Track,
    pub y: Track,
    pub z: Track,
    pub vx: Track,
    pub vz: Track,
    pub body: Track,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turret: Option<Track>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub weapon_rotations: Vec<WeaponRotationTrack>,
    pub life: Track,
    pub max_life: Track,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub personal_shield: Option<PersonalShieldTrack>,
    pub motion: Track,
    pub move_speed: Track,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domain: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub targetable: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub siege_elapsed: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pose: Option<Pose>,
}

/// Personal shield tracks (`LiveUnitState.personal_shield`).
#[derive(Debug, Serialize)]
pub struct PersonalShieldTrack {
    pub energy: Track,
    pub max_energy: Track,
    pub active: Track,
    pub enabled: Track,
}

/// Contiguous inclusive tick span `[from, to]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TickSpan {
    pub from: u32,
    pub to: u32,
}

/// Contiguous team ownership segment `[from, to]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TeamSpan {
    pub from: u32,
    pub to: u32,
    pub team: u32,
}

/// Contiguous target lock segment `[from, to]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct TargetSpan {
    pub from: u32,
    pub to: u32,
    pub target: ObjectRef,
}

/// Independent weapon rotation track (`WeaponState.pose.rotation` or
/// `BuildingWeapon.rotation`), in tenths of a degree.
#[derive(Debug, Serialize)]
pub struct WeaponRotationTrack {
    pub slot: u16,
    pub weapon_index: i32,
    pub rotation: Track,
}

/// Active buff span `[from, to]` with per-tick stack counts.
#[derive(Debug, Serialize)]
pub struct BuffSpan {
    pub data: BuffDataRef,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ObjectRef>,
    pub source_team: u32,
    pub from: u32,
    pub to: u32,
    pub duration: i32,
    pub stacks: Track,
}

/// Mind-control progress span `[from, to]` for a constant set of control sources.
#[derive(Debug, Serialize)]
pub struct ControlSpan {
    pub from: u32,
    pub to: u32,
    pub progress: Track,
    pub sources: Vec<ObjectRef>,
}

/// Production line interval counter track `[from, to]`.
#[derive(Debug, Serialize)]
pub struct ProductionLineTrack {
    pub source_id: i32,
    pub from: u32,
    pub to: u32,
    pub counter: Track,
}

/// Burrowing transition metadata for underground-capable units.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Underground {
    pub transitions: Vec<UndergroundTransition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UndergroundTransitionKind {
    Burrow,
    Emerge,
}

/// One contiguous burrow or emerge transition `[from, to)` in world ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct UndergroundTransition {
    pub kind: UndergroundTransitionKind,
    pub from: u32,
    pub to: u32,
    pub duration: u32,
}

/// A unit's animated base-layer pose from the `unit_pose` instrument channel.
#[derive(Debug, Serialize)]
pub struct Pose {
    pub clip: Track,
    pub time: Track,
}

/// Rebirth waiting tasks for one `unit_id` (from `rebirths.parquet`).
#[derive(Debug, Serialize)]
pub struct Rebirth {
    pub unit_id: u64,
    pub spans: Vec<RebirthSpan>,
}

/// One contiguous rebirth waiting task `[from, to]`.
#[derive(Debug, Serialize)]
pub struct RebirthSpan {
    pub from: u32,
    pub to: u32,
    pub team: u32,
    pub duration: i32,
    pub x: Track,
    pub y: Track,
    pub z: Track,
    pub action: Track,
    pub elapsed: Track,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub follow_targets: Vec<FollowTargetSpan>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FollowTargetSpan {
    pub from: u32,
    pub to: u32,
    pub unit_id: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BuildingCategory {
    Tower,
    Construction,
    Interceptor,
}

/// One building's life and optional turret weapon tracks.
#[derive(Debug, Serialize)]
pub struct Building {
    pub id: u64,
    pub team: u32,
    pub building_type: u32,
    pub category: BuildingCategory,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recorder_id: Option<u64>,
    pub x: i64,
    pub y: i64,
    pub z: i64,
    pub width: i64,
    pub depth: i64,
    pub max_life: i32,
    pub from: u32,
    pub to: u32,
    pub life: Track,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub targetable: Option<Track>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub weapon_rotations: Vec<WeaponRotationTrack>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub lock_targets: Vec<TargetSpan>,
}

/// One projectile's flight tracks and release metadata.
#[derive(Debug, Serialize)]
pub struct Projectile {
    pub id: u64,
    pub team: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<ObjectRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<ObjectRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_slot: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub weapon_index: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contraption_index: Option<i32>,
    pub fired_tick: u32,
    pub from: u32,
    pub to: u32,
    pub move_range: i64,
    pub max_life: i32,
    pub x: Track,
    pub y: Track,
    pub z: Track,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub life: Option<Track>,
    pub target_x: Track,
    pub target_y: Track,
    pub target_z: Track,
}

/// One battlefield spherical shield's tracks.
#[derive(Debug, Serialize)]
pub struct Shield {
    pub id: u64,
    pub team: u32,
    pub source: ShieldSourceKind,
    pub origin: ShieldOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner: Option<ObjectRef>,
    pub round_policy: ShieldRoundPolicy,
    pub from: u32,
    pub to: u32,
    pub x: Track,
    pub z: Track,
    pub radius: Track,
    pub energy: Track,
    pub max_energy: Track,
    pub active: Track,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recover_due_tick: Option<Track>,
}

/// A terrain's authoritative origin and coalesced recorded shapes.
#[derive(Debug, Serialize)]
pub struct Terrain {
    pub id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub team: Option<u32>,
    pub origin: TerrainOrigin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining_rounds: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lifetime_ticks: Option<i32>,
    pub frames: Vec<TerrainFrame>,
}

#[derive(Debug, Serialize)]
pub struct TerrainFrame {
    pub from: u32,
    pub to: u32,
    #[serde(flatten)]
    pub shape: TerrainShape,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct TerrainShape {
    pub kind: TerrainType,
    pub x: i64,
    pub z: i64,
    pub radius: i64,
    pub grid: Option<TerrainGrid>,
}

/// Five-metre cells in world axes: row `z`'s bit `x` marks cell `(x, z)`.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct TerrainGrid {
    pub x: i64,
    pub z: i64,
    pub width: u32,
    pub height: u32,
    pub rows: Vec<u32>,
}

/// Per-tick cumulative formation experience track (`formations.parquet` +
/// `identities.formations` + `settlement.formations`).
#[derive(Debug, Serialize)]
pub struct FormationTrack {
    pub formation_id: u64,
    pub team: u32,
    pub placement_index: i32,
    pub unit_type: u32,
    pub kind: String,
    pub level: u32,
    pub members: Vec<u64>,
    pub from: u32,
    pub to: u32,
    /// Cumulative experience in hundredths (`0.01` exp; sentinel normalized to `0`).
    pub experience: Track,
    /// Full-bar experience cap in hundredths (`0.01` exp).
    pub max_experience: i64,
    /// Post-settlement truncated whole experience from `meta.json.settlement`.
    pub settled_experience: i64,
}

/// Per-tick cumulative combat damage and kill statistics (`statistics.parquet`).
#[derive(Debug, Serialize)]
pub struct StatisticTrack {
    pub team: u32,
    pub recorder: RecorderKind,
    pub recorder_id: u64,
    pub from: u32,
    pub to: u32,
    pub damage: Track,
    pub damage_real: Track,
    pub kills: Track,
    pub damage_taken: Track,
}

/// One discrete transition event aligned 1:1 with MCFR `events.parquet`.
#[derive(Debug)]
pub struct TimelineEvent {
    pub tick: u32,
    pub ordinal: u32,
    pub subject: Option<ObjectRef>,
    pub source: Option<ObjectRef>,
    pub source_team: Option<u32>,
    pub target: Option<ObjectRef>,
    pub payload: TimelineEventPayload,
}

impl Serialize for TimelineEvent {
    #[allow(
        clippy::too_many_lines,
        reason = "flat manual serialization avoids serde(flatten) buffering overhead across 15 event variants"
    )]
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap as _;

        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("tick", &self.tick)?;
        map.serialize_entry("ordinal", &self.ordinal)?;
        if let Some(ref subject) = self.subject {
            map.serialize_entry("subject", subject)?;
        }
        if let Some(ref source) = self.source {
            map.serialize_entry("source", source)?;
        }
        if let Some(source_team) = self.source_team {
            map.serialize_entry("source_team", &source_team)?;
        }
        if let Some(ref target) = self.target {
            map.serialize_entry("target", target)?;
        }
        match &self.payload {
            TimelineEventPayload::ProjectileReleased {
                skill_slot,
                weapon_index,
                splash,
            } => {
                map.serialize_entry("kind", "projectile_released")?;
                if let Some(skill_slot) = skill_slot {
                    map.serialize_entry("skill_slot", skill_slot)?;
                }
                if let Some(weapon_index) = weapon_index {
                    map.serialize_entry("weapon_index", weapon_index)?;
                }
                if let Some(splash) = splash {
                    map.serialize_entry("splash", splash)?;
                }
            }
            TimelineEventPayload::ProjectileRemoved {
                x,
                y,
                z,
                intercepted,
                absorbed_by,
            } => {
                map.serialize_entry("kind", "projectile_removed")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                if *intercepted {
                    map.serialize_entry("intercepted", intercepted)?;
                }
                if let Some(absorbed_by) = absorbed_by {
                    map.serialize_entry("absorbed_by", absorbed_by)?;
                }
            }
            TimelineEventPayload::Damage {
                amount,
                skill_slot,
                splash,
            } => {
                map.serialize_entry("kind", "damage")?;
                map.serialize_entry("amount", amount)?;
                if let Some(skill_slot) = skill_slot {
                    map.serialize_entry("skill_slot", skill_slot)?;
                }
                if let Some(splash) = splash {
                    map.serialize_entry("splash", splash)?;
                }
            }
            TimelineEventPayload::Healing { amount } => {
                map.serialize_entry("kind", "healing")?;
                map.serialize_entry("amount", amount)?;
            }
            TimelineEventPayload::UnitCreated {
                x,
                y,
                z,
                team,
                unit_type,
            } => {
                map.serialize_entry("kind", "unit_created")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("team", team)?;
                map.serialize_entry("unit_type", unit_type)?;
            }
            TimelineEventPayload::UnitDied { x, y, z, reason } => {
                map.serialize_entry("kind", "unit_died")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("reason", reason)?;
            }
            TimelineEventPayload::BuildingDestroyed { x, y, z, reason } => {
                map.serialize_entry("kind", "building_destroyed")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("reason", reason)?;
            }
            TimelineEventPayload::UnitTeamChanged {
                previous_team,
                new_team,
            } => {
                map.serialize_entry("kind", "unit_team_changed")?;
                map.serialize_entry("previous_team", previous_team)?;
                map.serialize_entry("new_team", new_team)?;
            }
            TimelineEventPayload::ShieldCreated {
                x,
                y,
                z,
                team,
                source_kind,
            } => {
                map.serialize_entry("kind", "shield_created")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("team", team)?;
                map.serialize_entry("source_kind", source_kind)?;
            }
            TimelineEventPayload::ShieldDestroyed { x, y, z, reason } => {
                map.serialize_entry("kind", "shield_destroyed")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("reason", reason)?;
            }
            TimelineEventPayload::TerrainCreated {
                x,
                y,
                z,
                radius,
                team,
                terrain_type,
            } => {
                map.serialize_entry("kind", "terrain_created")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("radius", radius)?;
                if let Some(team) = team {
                    map.serialize_entry("team", team)?;
                }
                map.serialize_entry("terrain_type", terrain_type)?;
            }
            TimelineEventPayload::TerrainRemoved { x, y, z, reason } => {
                map.serialize_entry("kind", "terrain_removed")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("reason", reason)?;
            }
            TimelineEventPayload::BuffApplied { buff_id, duration } => {
                map.serialize_entry("kind", "buff_applied")?;
                map.serialize_entry("buff_id", buff_id)?;
                map.serialize_entry("duration", duration)?;
            }
            TimelineEventPayload::BuffRemoved { buff_id, reason } => {
                map.serialize_entry("kind", "buff_removed")?;
                map.serialize_entry("buff_id", buff_id)?;
                map.serialize_entry("reason", reason)?;
            }
            TimelineEventPayload::BattleSkillResolved {
                skill_id,
                team,
                layout_ordinal,
                sub_index,
                x,
                y,
                z,
                radius,
                interrupted_by,
            } => {
                map.serialize_entry("kind", "battle_skill_resolved")?;
                map.serialize_entry("skill_id", skill_id)?;
                map.serialize_entry("team", team)?;
                map.serialize_entry("layout_ordinal", layout_ordinal)?;
                map.serialize_entry("sub_index", sub_index)?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("radius", radius)?;
                if let Some(interrupted_by) = interrupted_by {
                    map.serialize_entry("interrupted_by", interrupted_by)?;
                }
            }
        }
        map.end()
    }
}

/// Lossless 15-variant event payload mirroring MCFR `EventPayload`.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TimelineEventPayload {
    ProjectileReleased {
        #[serde(skip_serializing_if = "Option::is_none")]
        skill_slot: Option<u16>,
        #[serde(skip_serializing_if = "Option::is_none")]
        weapon_index: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        splash: Option<i64>,
    },
    ProjectileRemoved {
        x: i64,
        y: i64,
        z: i64,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        intercepted: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        absorbed_by: Option<ObjectRef>,
    },
    Damage {
        amount: i32,
        #[serde(skip_serializing_if = "Option::is_none")]
        skill_slot: Option<u16>,
        #[serde(skip_serializing_if = "Option::is_none")]
        splash: Option<i64>,
    },
    Healing {
        amount: i32,
    },
    UnitCreated {
        x: i64,
        y: i64,
        z: i64,
        team: u32,
        unit_type: u32,
    },
    UnitDied {
        x: i64,
        y: i64,
        z: i64,
        reason: UnitDeathReason,
    },
    BuildingDestroyed {
        x: i64,
        y: i64,
        z: i64,
        reason: BuildingDestroyedReason,
    },
    UnitTeamChanged {
        previous_team: u32,
        new_team: u32,
    },
    ShieldCreated {
        x: i64,
        y: i64,
        z: i64,
        team: u32,
        source_kind: ShieldSourceKind,
    },
    ShieldDestroyed {
        x: i64,
        y: i64,
        z: i64,
        reason: ShieldDestroyedReason,
    },
    TerrainCreated {
        x: i64,
        y: i64,
        z: i64,
        radius: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        team: Option<u32>,
        terrain_type: TerrainType,
    },
    TerrainRemoved {
        x: i64,
        y: i64,
        z: i64,
        reason: TerrainRemovedReason,
    },
    BuffApplied {
        buff_id: u32,
        duration: i32,
    },
    BuffRemoved {
        buff_id: u32,
        reason: BuffRemovedReason,
    },
    BattleSkillResolved {
        skill_id: u64,
        team: u32,
        layout_ordinal: u32,
        sub_index: u32,
        x: i64,
        y: i64,
        z: i64,
        radius: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        interrupted_by: Option<ObjectRef>,
    },
}

/// Projects a [`Recording`] into a [`Timeline`] using the active embedded
/// catalog.
///
/// # Errors
///
/// Returns an error when the recording's build mismatches `GAME_VERSION`, the
/// embedded catalog fails to load, or a tick cannot be read.
pub fn timeline(
    recording: &dyn Recording,
    poses: Option<&[(u32, UnitPose)]>,
) -> Result<Timeline, Error> {
    mechcore_document::economy::require_current_build(Some(recording.game_build()))
        .map_err(|error| Error(format!("cannot load build catalog: {error}")))?;
    let catalog = CompiledCatalog::embedded()
        .map_err(|error| Error(format!("cannot load build catalog: {error}")))?;
    timeline_with(catalog, recording, poses)
}

/// Projects a [`Recording`] into a [`Timeline`] against an explicit
/// [`CompiledCatalog`].
///
/// # Errors
///
/// Returns an error when a tick of the recording cannot be read.
pub fn timeline_with(
    catalog: &CompiledCatalog,
    recording: &dyn Recording,
    poses: Option<&[(u32, UnitPose)]>,
) -> Result<Timeline, Error> {
    let mut builder = Builder::new(catalog, recording);
    builder.init_deployments();
    if let Some(poses) = poses {
        builder.poses(poses);
    }
    for tick in 1..=recording.terminal_tick() {
        builder.ingest_tick(tick)?;
    }
    Ok(builder.finish())
}

/// Undoes MCFR's transposed `TerrainGridState` storage into spatial rows.
pub(crate) fn terrain_grid(grid: &TerrainGridState) -> TerrainGrid {
    let mut rows = vec![0_u32; usize::try_from(grid.size_x).unwrap_or_default()];
    for (x, column) in grid.rows.iter().copied().enumerate().take(32) {
        for (z, row) in rows.iter_mut().enumerate().take(32) {
            if column & (1 << z) != 0 {
                *row |= 1 << x;
            }
        }
    }
    TerrainGrid {
        x: centimetres(grid.origin_x),
        z: centimetres(grid.origin_y),
        width: grid.size_y,
        height: grid.size_x,
        rows,
    }
}

/// A Q32.32 length in whole centimetres, rounded to nearest.
pub(crate) fn centimetres(raw: i64) -> i64 {
    scaled(raw, 100)
}

pub(crate) fn centimetres3(position: QVec3) -> (i64, i64, i64) {
    (
        centimetres(position.x),
        centimetres(position.y),
        centimetres(position.z),
    )
}

/// A Q32.32 angle in degrees as tenths of a degree in `0..3600`.
pub(crate) fn tenths_of_a_degree(raw: i64) -> i64 {
    scaled(raw, 10).rem_euclid(3600)
}

pub(crate) fn scaled(raw: i64, scale: i64) -> i64 {
    let value = (i128::from(raw) * i128::from(scale) + (1_i128 << 31)) >> 32;
    i64::try_from(value).unwrap_or(if value < 0 { i64::MIN } else { i64::MAX })
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped positive tick duration fits comfortably in u32"
)]
fn ticks_from_seconds(seconds: f64) -> u32 {
    (seconds * f64::from(TICKS_PER_SECOND))
        .round()
        .clamp(1.0, f64::from(u32::MAX)) as u32
}

pub(crate) fn unit_kind_with(catalog: &CompiledCatalog, unit_type: u32) -> String {
    if let Some(name) = catalog.any_unit_name_from_id(unit_type) {
        return name.to_owned();
    }
    i32::try_from(unit_type)
        .ok()
        .and_then(|id| catalog.unit_type_from_id(id))
        .map_or_else(|| format!("unit_{unit_type}"), |(name, _)| name.to_owned())
}

#[cfg(test)]
fn unit_kind(unit_type: u32) -> String {
    CompiledCatalog::with_current(|catalog| unit_kind_with(catalog, unit_type))
}

pub(crate) fn underground_for_unit(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    spans: &[UnitSpan],
    layout: Option<&Layout>,
) -> Option<Underground> {
    let config = catalog.unit_underground(unit_kind)?;
    let side_techs = layout.and_then(|layout| match original_team {
        0 => Some(layout.blue.techs.as_slice()),
        1 => Some(layout.red.techs.as_slice()),
        _ => None,
    });
    let exit_rate: f64 = side_techs
        .into_iter()
        .flatten()
        .filter_map(|id| catalog.exit_time_rates.get(id))
        .filter(|(tech_unit, _)| tech_unit == unit_kind)
        .map(|(_, rate)| *rate)
        .sum();
    let enter_ticks = ticks_from_seconds(config.enter);
    let exit_ticks = ticks_from_seconds(config.exit * (1.0 + exit_rate).max(0.05));
    let mut transitions = Vec::new();
    for span in spans {
        transitions.extend(classify_underground_transitions(
            span.motion.values(),
            span.visibility.as_ref().map(Track::values),
            span.from,
            enter_ticks,
            exit_ticks,
        ));
    }
    Some(Underground { transitions })
}

fn classify_underground_transitions(
    motion: &[i64],
    visibility: Option<&[i64]>,
    from: u32,
    enter_ticks: u32,
    exit_ticks: u32,
) -> Vec<UndergroundTransition> {
    const MOVING: i64 = 1;
    const TRANSITIONING: i64 = 4;
    const HIDE: i64 = 3;

    let n = motion.len();
    let vis = |idx: usize| {
        visibility
            .and_then(|track| track.get(idx))
            .copied()
            .unwrap_or(0)
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if motion[i] != TRANSITIONING {
            i += 1;
            continue;
        }
        let start = i;
        while i + 1 < n && motion[i + 1] == TRANSITIONING {
            i += 1;
        }
        let end = i;
        let next = end + 1;
        let len = u32::try_from(next - start).unwrap_or(u32::MAX);
        let tr_from = from + u32::try_from(start).unwrap_or(0);
        let tr_to = from + u32::try_from(next).unwrap_or(0);
        if vis(start) == HIDE {
            let duration = if next == n { len.max(exit_ticks) } else { len };
            out.push(UndergroundTransition {
                kind: UndergroundTransitionKind::Emerge,
                from: tr_from,
                to: tr_to,
                duration,
            });
        } else if next < n {
            let enters = vis(next) == HIDE
                || motion[next] == MOVING
                || (start..=end).any(|j| vis(j) == HIDE);
            if enters {
                out.push(UndergroundTransition {
                    kind: UndergroundTransitionKind::Burrow,
                    from: tr_from,
                    to: tr_to,
                    duration: len,
                });
            }
        } else if len >= 2 || vis(end) == HIDE {
            out.push(UndergroundTransition {
                kind: UndergroundTransitionKind::Burrow,
                from: tr_from,
                to: tr_to,
                duration: len.max(enter_ticks),
            });
        }
        i = next;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        CompiledCatalog, UndergroundTransition, UndergroundTransitionKind, centimetres,
        classify_underground_transitions, tenths_of_a_degree, terrain_grid, ticks_from_seconds,
        unit_kind,
    };
    use mechcore_mcfr::TerrainGridState;

    const METRE: i64 = 1 << 32;

    #[test]
    fn terrain_masks_return_to_world_axes() {
        let grid = terrain_grid(&TerrainGridState {
            origin_x: -10 * METRE,
            origin_y: 20 * METRE,
            size_x: 2,
            size_y: 3,
            rows: vec![1, 2, 1],
        });
        assert_eq!((grid.x, grid.z), (-1000, 2000));
        assert_eq!((grid.width, grid.height), (3, 2));
        assert_eq!(grid.rows, [0b101, 0b010]);
    }

    #[test]
    fn right_hand_oil_is_cut_toward_the_shield() {
        let grid = terrain_grid(&TerrainGridState {
            origin_x: 65 * METRE / 2,
            origin_y: -135 * METRE / 2,
            size_x: 12,
            size_y: 12,
            rows: vec![0, 0, 6, 14, 31, 63, 255, 1023, 2046, 2046, 1020, 240],
        });
        assert_eq!(grid.rows[10] & (1 << 4), 0);
        assert_ne!(grid.rows[4] & (1 << 10), 0);
    }

    #[test]
    fn lengths_round_to_the_nearest_centimetre() {
        assert_eq!(centimetres(140 * METRE), 14_000);
        assert_eq!(centimetres(-170 * METRE), -17_000);
        assert_eq!(centimetres(METRE / 3), 33);
        assert_eq!(centimetres(-METRE / 3), -33);
    }

    #[test]
    fn angles_wrap_into_one_turn() {
        assert_eq!(tenths_of_a_degree(90 * METRE), 900);
        assert_eq!(tenths_of_a_degree(-90 * METRE), 2700);
        assert_eq!(tenths_of_a_degree(360 * METRE), 0);
    }

    #[test]
    fn unit_kind_resolves_standard_and_summoned_units() {
        assert_eq!(unit_kind(23), "sandworm");
        assert_eq!(unit_kind(1001), "larva");
        assert_eq!(unit_kind(1002), "spider_mine");
        for id in (1..=32).chain([2002]) {
            let (expected, _) = mechcore_document::unit_type_from_id(id).unwrap();
            assert_eq!(unit_kind(u32::try_from(id).unwrap()), expected.as_str());
        }
        let catalog = CompiledCatalog::embedded().unwrap();
        assert_eq!(
            ticks_from_seconds(catalog.unit_underground("sandworm").unwrap().enter),
            20
        );
        assert_eq!(
            ticks_from_seconds(catalog.unit_underground("larva").unwrap().exit),
            30
        );
    }

    #[test]
    fn classify_underground_transitions_handles_burrow_emerge_noop_and_truncation() {
        let mut motion = vec![0_i64; 90];
        let mut vis = vec![0_i64; 90];
        for i in 0..20 {
            motion[i] = 4;
            if i >= 10 {
                vis[i] = 3;
            }
        }
        for i in 20..40 {
            motion[i] = 1;
            vis[i] = 3;
        }
        for i in 40..70 {
            motion[i] = 4;
            if i < 60 {
                vis[i] = 3;
            }
        }
        motion[71] = 4;
        for cell in &mut motion[72..] {
            *cell = 2;
        }

        assert_eq!(
            classify_underground_transitions(&motion, Some(&vis), 1, 20, 30),
            vec![
                UndergroundTransition {
                    kind: UndergroundTransitionKind::Burrow,
                    from: 1,
                    to: 21,
                    duration: 20,
                },
                UndergroundTransition {
                    kind: UndergroundTransitionKind::Emerge,
                    from: 41,
                    to: 71,
                    duration: 30,
                },
            ]
        );

        let truncated_emerge = vec![4; 10];
        let truncated_vis = vec![3; 10];
        assert_eq!(
            classify_underground_transitions(&truncated_emerge, Some(&truncated_vis), 50, 20, 30),
            vec![UndergroundTransition {
                kind: UndergroundTransitionKind::Emerge,
                from: 50,
                to: 60,
                duration: 30,
            }]
        );
    }
}
