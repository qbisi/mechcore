//! Frontend-independent playback [`Timeline`] v3 projection from live
//! simulation [`mechcore_frame::AnnotatedTick`] streams.
//!
//! See `docs/spec/engine/timeline.md` for the authoritative schema contract.

mod builder;
pub mod deployment;
mod keys;
pub mod session;
pub mod skills;
pub mod track;

pub use builder::TimelineBuilder;
pub use deployment::{Deployment, DeploymentGeometry};
pub use session::{
    ComputedRound, PreparedSession, RoundSpec, compute_round, compute_round_cancellable,
};
pub(crate) use session::{prepare_session_with, timeline_from_layout_with};
pub use skills::{
    AttackCycle, PreemptiveSpan, SkillDeliveryKind, SkillRole, SkillSlotMeta, SkillSlotStatus,
    SkillStateSpan, SkillTargetSpan, SkillTiming, SlotSchedulingKind, SweepStroke,
};
pub use track::{Step, Track};

use mechcore_document::{CompiledCatalog, Region};
use mechcore_frame::{
    BuffDataRef, BuffRemovedReason, BuildingDestroyedReason, ObjectRef, QVec3, RecorderKind,
    ShieldDestroyedReason, ShieldOrigin, ShieldRoundPolicy, ShieldSourceKind, TerrainGridState,
    TerrainOrigin, TerrainRemovedReason, TerrainType, UnitDeathReason, UnitOrigin,
};
use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = "mechcore.timeline";
pub const SCHEMA_VERSION: u32 = 3;

/// Logic ticks per second: the `1/20` logic step fixed by `DurableContext`.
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

impl From<mechcore_frame::Error> for Error {
    fn from(error: mechcore_frame::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<String> for Error {
    fn from(message: String) -> Self {
        Self(message)
    }
}

/// Controls how much of the transition event stream is retained in a [`Timeline`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineView {
    /// Default view for interactive playback: preserves all entity tracks
    /// (including `Unit.buffs` `BuffSpan` intervals) while omitting
    /// high-frequency per-pulse `buff_applied` / `buff_removed` events from
    /// `events[]`.
    #[default]
    Playback,
    /// Lossless `Timeline` payload retaining all 15 event variants.
    Full,
}

/// Complete single-round `S(0)`-based playback timeline projected directly from
/// a live simulation [`mechcore_frame::AnnotatedTick`] stream
/// (`docs/spec/engine/timeline.md`).
#[derive(Debug, Serialize)]
pub struct Timeline {
    pub schema: &'static str,
    pub schema_version: u32,
    pub game_build: String,
    /// Who fought it: `simulator`.
    pub producer: &'static str,
    pub round: i32,
    /// The last tick; state tracks cover `0..=ticks` (`S(0)..S(ticks)`) and events cover `1..=ticks`.
    pub ticks: u32,
    pub ticks_per_second: u32,
    pub cores: [Core; 2],
    /// Survivors' score contributions, checked against recorded settlement.
    pub score_sources: Vec<ScoreSource>,
    pub field: Field,
    pub regions: Vec<DeploymentRegion>,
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
}

impl Timeline {
    /// Applies a [`TimelineView`] projection in place.
    pub fn apply_view(&mut self, view: TimelineView) {
        if view == TimelineView::Playback {
            self.events.retain(|event| {
                !matches!(
                    event.payload,
                    TimelineEventPayload::BuffApplied { .. }
                        | TimelineEventPayload::BuffRemoved { .. }
                )
            });
        }
    }
}

/// Per-side combat settlement core damage.
#[derive(Debug, Serialize)]
pub struct Core {
    pub seat: crate::Side,
    pub damage: i32,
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

pub(crate) fn deployment_regions(catalog: &CompiledCatalog) -> Vec<DeploymentRegion> {
    let mut regions = Vec::new();
    for team in [0, 1] {
        let turn = if team == 0 { 100 } else { -100 };
        for region in Region::ALL {
            let ((x0, y0), (x1, y1)) = catalog.region_bounds(region);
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
/// skill slot metadata, attack cycles, buffs, mind-control, production,
/// locomotion transitions, and stateful declarative behavior spans.
#[derive(Debug, Serialize)]
pub struct Unit {
    pub id: u64,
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
    pub locomotion: Option<Locomotion>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub custom_states: Vec<CustomStateSpan>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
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
    pub source_key: String,
    pub from: u32,
    pub to: u32,
    pub counter: Track,
}

/// Contiguous inclusive state span `[from, to]` for any stateful declarative
/// behavior FSM (`states.len() > 1`), emitted in `(machine, from, state)` order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CustomStateSpan {
    pub machine: String,
    pub state: String,
    pub from: u32,
    pub to: u32,
    /// Optional scheduled timer duration in logic ticks upon entering `state`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
}

/// Generic transition-gated locomotion metadata for units declaring
/// `UnitSpec.locomotion`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Locomotion {
    pub transitions: Vec<LocomotionTransition>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LocomotionTransitionKind {
    Enter,
    Exit,
}

/// One contiguous enter or exit locomotion transition `[from, to)` in world ticks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct LocomotionTransition {
    pub kind: LocomotionTransitionKind,
    pub from: u32,
    pub to: u32,
    pub duration: u32,
}

/// Rebirth waiting tasks for one `unit_id`.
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

/// Per-tick cumulative formation experience track.
#[derive(Debug, Serialize)]
pub struct FormationTrack {
    pub formation_id: u64,
    pub team: u32,
    pub placement_index: i32,
    pub kind: String,
    pub level: u32,
    pub members: Vec<u64>,
    pub from: u32,
    pub to: u32,
    /// Cumulative experience in hundredths (`0.01` exp; sentinel normalized to `0`).
    pub experience: Track,
    /// Full-bar experience cap in hundredths (`0.01` exp).
    pub max_experience: i64,
    /// Post-settlement truncated whole experience.
    pub settled_experience: i64,
}

/// Per-tick cumulative combat damage and kill statistics.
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

/// One discrete transition event aligned 1:1 with `TransitionEvents`.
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
                unit_key,
            } => {
                map.serialize_entry("kind", "unit_created")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("team", team)?;
                map.serialize_entry("unit_key", unit_key)?;
            }
            TimelineEventPayload::UnitDied {
                x,
                y,
                z,
                reason,
                explosion_radius,
            } => {
                map.serialize_entry("kind", "unit_died")?;
                map.serialize_entry("x", x)?;
                map.serialize_entry("y", y)?;
                map.serialize_entry("z", z)?;
                map.serialize_entry("reason", reason)?;
                if let Some(radius) = explosion_radius {
                    map.serialize_entry("explosion_radius", radius)?;
                }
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
            TimelineEventPayload::BuffApplied {
                buff_key,
                buff_id,
                duration,
            } => {
                map.serialize_entry("kind", "buff_applied")?;
                if let Some(buff_key) = buff_key {
                    map.serialize_entry("buff_key", buff_key)?;
                }
                map.serialize_entry("buff_id", buff_id)?;
                map.serialize_entry("duration", duration)?;
            }
            TimelineEventPayload::BuffRemoved {
                buff_key,
                buff_id,
                reason,
            } => {
                map.serialize_entry("kind", "buff_removed")?;
                if let Some(buff_key) = buff_key {
                    map.serialize_entry("buff_key", buff_key)?;
                }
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

/// Lossless 15-variant event payload mirroring `EventPayload`.
#[derive(Debug)]
pub enum TimelineEventPayload {
    ProjectileReleased {
        skill_slot: Option<u16>,
        weapon_index: Option<i32>,
        splash: Option<i64>,
    },
    ProjectileRemoved {
        x: i64,
        y: i64,
        z: i64,
        intercepted: bool,
        absorbed_by: Option<ObjectRef>,
    },
    Damage {
        amount: i32,
        skill_slot: Option<u16>,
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
        unit_key: String,
    },
    UnitDied {
        x: i64,
        y: i64,
        z: i64,
        reason: UnitDeathReason,
        explosion_radius: Option<i64>,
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
        buff_key: Option<String>,
        buff_id: u32,
        duration: i32,
    },
    BuffRemoved {
        buff_key: Option<String>,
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
        interrupted_by: Option<ObjectRef>,
    },
}

/// Undoes transposed `TerrainGridState` storage into spatial rows.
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

pub(crate) fn unit_kind_with(catalog: &CompiledCatalog, unit_type: u32) -> String {
    if let Some(name) = catalog.any_unit_name_from_id(unit_type) {
        name.to_owned()
    } else {
        format!("unit_{unit_type}")
    }
}

#[cfg(test)]
mod tests;
