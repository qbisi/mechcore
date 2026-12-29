//! Frontend-independent playback [`Timeline`] projection aligned with MCFR.
//!
//! See `docs/spec/engine/timeline.md` for the authoritative schema contract.

pub mod arsenal;
mod builder;
pub mod deployment;
mod keys;
pub mod opening;
pub mod roster;
pub mod session;
pub mod skills;
pub mod tower;
pub mod track;

pub use arsenal::{Arsenal, HeldItem, SkillSlot, arsenal, released_with as released_arsenal_with};
pub use builder::TimelineBuilder;
pub use deployment::{Deployment, DeploymentGeometry};
pub use opening::{
    AppliedDeploymentSkill, DeploymentSkillKind, EquippedItem, NewContraption, Opening,
    OpeningAction, OpeningFormation, OpeningOrigin, OpeningReinforceChoice, OpeningSide,
    RecoveredConstruction, Stance, opening_from_layout, opening_from_match, placement_stance,
};
pub use roster::{RosterEntry, RosterTechnology, unit_roster_with};
pub use session::{
    ComputedRound, PreparedSession, RoundSpec, compute_round, compute_round_cancellable,
};
pub(crate) use session::{
    prepare_session_with, timeline_from_layout_with, timeline_from_recording_with,
    timeline_from_state_with,
};
pub use skills::{
    AttackCycle, CadenceGateKind, PreemptiveSpan, SkillDeliveryKind, SkillRole, SkillSlotMeta,
    SkillSlotStatus, SkillStateSpan, SkillTargetSpan, SkillTiming, SlotSchedulingKind, SweepStroke,
};
pub use tower::{TowerCards, TowerChoice, tower_cards_with, tower_cards_with_opening};
pub use track::{Step, Track};

use mechcore_document::{CompiledCatalog, Layout, Region};
use mechcore_mcfr::{
    BuffDataRef, BuffRemovedReason, BuildingDestroyedReason, ObjectRef, QVec3, RecorderKind,
    Recording, ShieldDestroyedReason, ShieldOrigin, ShieldRoundPolicy, ShieldSourceKind,
    TerrainGridState, TerrainOrigin, TerrainRemovedReason, TerrainType, UnitDeathReason,
    UnitOrigin,
};
use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = "mechcore.timeline";
pub const SCHEMA_VERSION: u32 = 2;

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

/// Controls how much of the MCFR event stream is retained in a [`Timeline`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TimelineView {
    /// Default view for interactive playback: preserves all entity tracks
    /// (including `Unit.buffs` `BuffSpan` intervals) while omitting
    /// high-frequency per-pulse `buff_applied` / `buff_removed` events from
    /// `events[]`.
    #[default]
    Playback,
    /// Lossless `Timeline` payload retaining all 15 MCFR event variants.
    Full,
}

/// Complete playback timeline projected from an MCFR [`Recording`] and
/// optional match context (`docs/spec/engine/timeline.md`).
#[derive(Debug, Serialize)]
pub struct Timeline {
    pub schema: &'static str,
    pub schema_version: u32,
    pub game_build: String,
    /// Who fought it: `game` or `simulator`.
    pub producer: &'static str,
    pub round: i32,
    /// The last tick; state tracks cover `0..=ticks` (`S(0)..S(ticks)`) and events cover `1..=ticks`.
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

/// Player core health, supply, officers, and tower cards.
#[derive(Debug, Serialize)]
pub struct Core {
    pub seat: crate::Side,
    pub begin: Option<i32>,
    pub damage: i32,
    /// Remaining supply after deployment; zero when the input has no economy.
    pub supply: i32,
    pub officers: Vec<Officer>,
    pub tower_cards: TowerCards,
}

/// Officer held in this deployment, identified solely by its `ModPack` semantic key.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Officer {
    pub key: String,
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
/// skill slot metadata, attack cycles, buffs, mind-control, and production.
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
    pub underground: Option<Underground>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fly_transitions: Vec<FlyTransition>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub siege_elapsed: Option<Track>,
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

/// Reserved extension span `[from, to]` for declarative custom state machines
/// (`behaviors`), emitted in `(machine, from, state)` order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CustomStateSpan {
    pub machine: String,
    pub state: String,
    pub from: u32,
    pub to: u32,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlyTransitionKind {
    Ascend,
    Descend,
}

/// One contiguous vertical domain transition `[from, to)` in world ticks for
/// domain-toggling technologies (`flyTechDatas`), capturing both the EMP-on
/// lead window before the physical domain snap and the EMP-off landing/ascent
/// window after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct FlyTransition {
    pub kind: FlyTransitionKind,
    pub from: u32,
    pub to: u32,
    pub duration: u32,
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

/// Lossless 15-variant event payload mirroring MCFR `EventPayload`.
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

/// Projects a [`Recording`] into a [`Timeline`] against an explicit
/// [`CompiledCatalog`] by replaying the recording into [`TimelineBuilder`].
///
/// # Errors
///
/// Returns an error when a tick of the recording cannot be read.
pub fn timeline_with(
    catalog: &CompiledCatalog,
    recording: &dyn Recording,
) -> Result<Timeline, Error> {
    mechcore_mcfr::replay_recording_into(recording, TimelineBuilder::new(catalog))?
        .ok_or_else(|| Error("timeline builder stopped replay early".into()))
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
pub(crate) fn ticks_from_seconds(seconds: f64) -> u32 {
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

pub(crate) fn layout_side_techs(layout: &Layout, original_team: u32) -> &[i32] {
    match original_team {
        0 => layout.blue.techs.as_slice(),
        1 => layout.red.techs.as_slice(),
        _ => &[],
    }
}

pub(crate) fn tech_ignores_emp(catalog: &CompiledCatalog, unit_kind: &str, tech_id: i32) -> bool {
    catalog
        .ids
        .technologies_by_id
        .get(&tech_id)
        .is_some_and(|(owner, tech_slug)| {
            owner == unit_kind && catalog.is_tech_emp_immune(unit_kind, tech_slug)
        })
}

pub(crate) fn underground_for_unit(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    spans: &[UnitSpan],
    layout: Option<&Layout>,
) -> Option<Underground> {
    let config = catalog.unit_underground(unit_kind)?;
    let side_techs = layout.map_or(&[][..], |layout| layout_side_techs(layout, original_team));
    let exit_factor: f64 = side_techs
        .iter()
        .filter_map(|id| catalog.exit_time_factors.get(id))
        .filter(|(tech_unit, _)| tech_unit == unit_kind)
        .map(|(_, factor)| *factor)
        .product();
    let enter_ticks = ticks_from_seconds(config.enter);
    let exit_ticks = ticks_from_seconds((config.exit * exit_factor).max(0.05));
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

#[allow(
    clippy::cast_precision_loss,
    reason = "Q32.32 transition delays are small durations exact enough in f64 for tick rounding"
)]
fn q32_seconds_to_ticks(raw: i64) -> u32 {
    if raw <= 0 {
        0
    } else {
        ticks_from_seconds(raw as f64 / mechcore_modpack::fixed::Q32_ONE as f64)
    }
}

/// Projects declarative custom state machines from catalog behavior IR and
/// recorded tracks (e.g. `siege_mode_fsm`: `entrenched`, `unpacking`, `mobile`).
pub(crate) fn custom_states_for_unit(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    spans: &[UnitSpan],
    layout: &Layout,
) -> Vec<CustomStateSpan> {
    let side_techs = layout_side_techs(layout, original_team);
    if side_techs.is_empty() {
        return Vec::new();
    }
    let Some(unit_spec) = catalog.rules.units.get(unit_kind) else {
        return Vec::new();
    };
    let Some(unpack_delay_q32) = unit_spec.technologies.iter().find_map(|(tech_slug, tech)| {
        let tid = catalog.ids.technology_id(unit_kind, tech_slug)?;
        if !side_techs.contains(&tid) {
            return None;
        }
        tech.effects
            .iter()
            .enumerate()
            .find_map(|(effect_index, _)| {
                catalog
                    .behaviors
                    .technology_behavior(unit_kind, tech_slug, effect_index)?
                    .siege_unpack_delay_q32()
            })
    }) else {
        return Vec::new();
    };
    let unpack_ticks = q32_seconds_to_ticks(unpack_delay_q32);
    let mut out = Vec::new();
    for span in spans {
        out.extend(classify_siege_mode_states(
            span.siege_elapsed.as_ref().map(Track::values),
            span.motion.values(),
            span.from,
            unpack_ticks,
        ));
    }
    out.sort_by(|a, b| {
        a.machine
            .cmp(&b.machine)
            .then_with(|| a.from.cmp(&b.from))
            .then_with(|| a.state.cmp(&b.state))
    });
    out
}

fn classify_siege_mode_states(
    siege_elapsed: Option<&[i64]>,
    motion: &[i64],
    from: u32,
    unpack_ticks: u32,
) -> Vec<CustomStateSpan> {
    const STOPPED: i64 = 3;

    let n = motion.len();
    if n == 0 {
        return Vec::new();
    }
    let elapsed_at = |idx: usize| {
        siege_elapsed
            .and_then(|track| track.get(idx))
            .copied()
            .unwrap_or(-1)
    };
    let mut out: Vec<CustomStateSpan> = Vec::new();
    let mut saw_entrenched = false;
    let mut unpack_seen: u32 = 0;

    for (i, &m) in motion.iter().enumerate() {
        let tick = from + u32::try_from(i).unwrap_or(0);
        let state = if elapsed_at(i) >= 0 {
            saw_entrenched = true;
            unpack_seen = 0;
            "entrenched"
        } else if saw_entrenched && unpack_seen < unpack_ticks && m == STOPPED {
            unpack_seen += 1;
            "unpacking"
        } else {
            if saw_entrenched {
                unpack_seen = unpack_ticks;
            }
            "mobile"
        };
        if let Some(last) = out.last_mut()
            && last.state == state
            && last.to + 1 == tick
        {
            last.to = tick;
        } else {
            out.push(CustomStateSpan {
                machine: "siege_mode_fsm".to_owned(),
                state: state.to_owned(),
                from: tick,
                to: tick,
            });
        }
    }
    out
}

/// Projects vertical domain transitions (`fly_transitions`) for units with an
/// active domain-toggling behavior technology, reconciling EMP-on delayed
/// domain flips and EMP-off immediate domain snaps.
pub(crate) fn fly_transitions_for_unit(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    unit_air: bool,
    spans: &[UnitSpan],
    tech_disabled: &[TickSpan],
    layout: &Layout,
) -> Vec<FlyTransition> {
    let side_techs = layout_side_techs(layout, original_team);
    if side_techs.is_empty() {
        return Vec::new();
    }
    let Some(unit_spec) = catalog.rules.units.get(unit_kind) else {
        return Vec::new();
    };
    let Some(duration_q32) = unit_spec.technologies.iter().find_map(|(tech_slug, tech)| {
        let tid = catalog.ids.technology_id(unit_kind, tech_slug)?;
        if !side_techs.contains(&tid) {
            return None;
        }
        tech.effects
            .iter()
            .enumerate()
            .find_map(|(effect_index, _)| {
                catalog
                    .behaviors
                    .technology_behavior(unit_kind, tech_slug, effect_index)?
                    .domain_transition_delay_q32()
            })
    }) else {
        return Vec::new();
    };
    let duration = q32_seconds_to_ticks(duration_q32);
    let base_air = unit_spec.domain == mechcore_modpack::pack_rules::UnitDomain::Air;
    let mut out = Vec::new();
    for span in spans {
        out.extend(classify_fly_transitions(
            span.domain.as_ref().map(Track::values),
            unit_air,
            base_air,
            span.from,
            span.to,
            tech_disabled,
            duration,
        ));
    }
    out
}

fn classify_fly_transitions(
    domain: Option<&[i64]>,
    unit_air: bool,
    base_air: bool,
    span_from: u32,
    span_to: u32,
    tech_disabled: &[TickSpan],
    duration: u32,
) -> Vec<FlyTransition> {
    if duration == 0 || span_to < span_from {
        return Vec::new();
    }
    let is_air_at = |tick: u32| -> bool {
        let idx = usize::try_from(tick.saturating_sub(span_from)).unwrap_or(usize::MAX);
        domain
            .and_then(|track| track.get(idx))
            .map_or(unit_air, |&v| v != 0)
    };
    let mut out: Vec<FlyTransition> = Vec::new();
    let revert_kind = if base_air {
        FlyTransitionKind::Ascend
    } else {
        FlyTransitionKind::Descend
    };
    let restore_kind = if base_air {
        FlyTransitionKind::Descend
    } else {
        FlyTransitionKind::Ascend
    };

    for td in tech_disabled {
        if td.to < span_from || td.from > span_to {
            continue;
        }
        // EMP onset inside this span: native `FlyTechBehaviour.DoDisableTech`
        // begins the 1.0s tween immediately while `FlyTechEffectProvider`
        // delays the physical domain flip by `duration`.
        if td.from >= span_from && is_air_at(td.from) != base_air {
            if let Some(prev) = out.last_mut()
                && prev.to > td.from
            {
                prev.to = td.from;
            }
            let end = td.from.saturating_add(duration).min(span_to + 1);
            if end > td.from {
                out.push(FlyTransition {
                    kind: revert_kind,
                    from: td.from,
                    to: end,
                    duration,
                });
            }
        }
        // EMP release inside this span: native `DoEnableInFight` snaps physical
        // domain back to `!base_air` immediately on `t_end` ONLY if the unit
        // had already flipped to `base_air`; `FlyTechBehaviour.DoEnableTech`
        // simultaneously begins its 1.0s tween to `!base_air`.
        let t_end = td.to.saturating_add(1);
        if t_end > span_from
            && t_end <= span_to
            && is_air_at(t_end - 1) == base_air
            && is_air_at(t_end) != base_air
        {
            if let Some(prev) = out.last_mut()
                && prev.to > t_end
            {
                prev.to = t_end;
            }
            let end = t_end.saturating_add(duration).min(span_to + 1);
            if end > t_end {
                out.push(FlyTransition {
                    kind: restore_kind,
                    from: t_end,
                    to: end,
                    duration,
                });
            }
        }
    }
    out
}

/// Computes the on-death detonation splash radius (in centimetres, including
/// unit collision radius) when `unit`'s death triggers an explosion skill or
/// `death_explosion` technology.
#[allow(
    clippy::cast_possible_truncation,
    reason = "explosion radii in centimetres stay well within i64"
)]
pub(crate) fn unit_death_explosion_radius(
    catalog: &CompiledCatalog,
    layout: &Layout,
    unit: &Unit,
    emp_disabled: bool,
    reason: UnitDeathReason,
) -> Option<i64> {
    let profile = catalog.unit_timeline_profile(&unit.kind)?;
    let side_techs = layout_side_techs(layout, unit.original_team);
    let side_tech_set: std::collections::HashSet<i32> = side_techs.iter().copied().collect();
    let collision_cm = (profile.collision_radius * 100.0).round() as i64;

    let resolved_slots = catalog.resolve_unit_skill_slots(&unit.kind, &side_tech_set);

    // 1. Main-skill self-destruct explosion: always detonates.
    if let Some(main) = resolved_slots
        .iter()
        .find(|s| s.role == mechcore_modpack::skills::SkillSlotRole::Main)
        && main.skill.is_self_destruct()
    {
        let splash_cm = (main.skill.impact.splash_radius * 100.0).round() as i64;
        return Some(splash_cm.saturating_add(collision_cm));
    }

    // 2. Extra-skill self-destruct explosion (e.g. a suicide charge tech):
    // detonates on suicide or any non-EMP death (or when EMP-immune).
    if let Some(extra) = resolved_slots.iter().find(|s| {
        s.role == mechcore_modpack::skills::SkillSlotRole::Extra && s.skill.is_self_destruct()
    }) {
        if reason == UnitDeathReason::Suicide || !emp_disabled || extra.emp_immune {
            let splash_cm = (extra.skill.impact.splash_radius * 100.0).round() as i64;
            return Some(splash_cm.saturating_add(collision_cm));
        }
        return None;
    }

    // 3. On-death self-detonation behavior technology (`detonate_self`).
    if let Some(unit_spec) = catalog.rules.units.get(&unit.kind)
        && let Some(radius_q32) = unit_spec.technologies.iter().find_map(|(tech_slug, tech)| {
            let tid = catalog.ids.technology_id(&unit.kind, tech_slug)?;
            if !side_techs.contains(&tid) || (emp_disabled && !tech.emp_immune) {
                return None;
            }
            tech.effects
                .iter()
                .enumerate()
                .find_map(|(effect_index, _)| {
                    catalog
                        .behaviors
                        .technology_behavior(&unit.kind, tech_slug, effect_index)?
                        .self_detonation_radius_q32()
                })
        })
    {
        return Some(centimetres(radius_q32).saturating_add(collision_cm));
    }

    None
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "mechabellum-tests")]
    use super::{CompiledCatalog, ticks_from_seconds, unit_kind_with};
    use super::{
        CustomStateSpan, FlyTransition, FlyTransitionKind, TickSpan, UndergroundTransition,
        UndergroundTransitionKind, centimetres, classify_fly_transitions,
        classify_siege_mode_states, classify_underground_transitions, tenths_of_a_degree,
        terrain_grid,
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

    #[cfg(feature = "mechabellum-tests")]
    #[test]
    fn unit_kind_resolves_standard_and_summoned_units() {
        let catalog = CompiledCatalog::test_mechabellum();
        assert_eq!(unit_kind_with(catalog, 23), "sandworm");
        assert_eq!(unit_kind_with(catalog, 1001), "larva");
        assert_eq!(unit_kind_with(catalog, 1002), "spider_mine");
        for id in (1..=32).chain([2002]) {
            let (expected, _) = catalog.unit_type_from_id(id).unwrap();
            assert_eq!(
                unit_kind_with(catalog, u32::try_from(id).unwrap()),
                expected
            );
        }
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

    #[test]
    fn classify_siege_mode_states_emits_entrenched_unpacking_and_mobile() {
        let mut siege_elapsed = vec![-1_i64; 20];
        let mut motion = vec![1_i64; 20];
        for i in 0..8 {
            siege_elapsed[i] = i64::try_from(i).unwrap() * 50;
            motion[i] = 3;
        }
        // 6-tick unpack window where siege_elapsed drops to -1 while motion stays Stopped (3).
        for cell in &mut motion[8..14] {
            *cell = 3;
        }
        assert_eq!(
            classify_siege_mode_states(Some(&siege_elapsed), &motion, 0, 6),
            vec![
                CustomStateSpan {
                    machine: "siege_mode_fsm".to_owned(),
                    state: "entrenched".to_owned(),
                    from: 0,
                    to: 7,
                },
                CustomStateSpan {
                    machine: "siege_mode_fsm".to_owned(),
                    state: "unpacking".to_owned(),
                    from: 8,
                    to: 13,
                },
                CustomStateSpan {
                    machine: "siege_mode_fsm".to_owned(),
                    state: "mobile".to_owned(),
                    from: 14,
                    to: 19,
                },
            ]
        );
    }

    #[test]
    fn classify_fly_transitions_handles_full_and_short_emp() {
        // Base Air unit with ground-cruiser tech: starts Ground (0), EMP at 10..=50
        // delays physical flip to Air (1) until tick 30, EMP ends at 51 and snaps back to Ground.
        let mut domain = vec![0_i64; 80];
        for cell in &mut domain[30..51] {
            *cell = 1;
        }
        let full_emp = classify_fly_transitions(
            Some(&domain),
            false,
            true,
            0,
            79,
            &[TickSpan { from: 10, to: 50 }],
            20,
        );
        assert_eq!(
            full_emp,
            vec![
                FlyTransition {
                    kind: FlyTransitionKind::Ascend,
                    from: 10,
                    to: 30,
                    duration: 20,
                },
                FlyTransition {
                    kind: FlyTransitionKind::Descend,
                    from: 51,
                    to: 71,
                    duration: 20,
                },
            ]
        );

        // Short <1s EMP (ticks 10..=18): domain still flips to Air at tick 30,
        // and no spurious Descend is emitted at tick 19.
        let mut short_domain = vec![0_i64; 50];
        for cell in &mut short_domain[30..50] {
            *cell = 1;
        }
        let short_emp = classify_fly_transitions(
            Some(&short_domain),
            false,
            true,
            0,
            49,
            &[TickSpan { from: 10, to: 18 }],
            20,
        );
        assert_eq!(
            short_emp,
            vec![FlyTransition {
                kind: FlyTransitionKind::Ascend,
                from: 10,
                to: 30,
                duration: 20,
            }]
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn underground_emerge_time_factors_multiply_across_behaviors_and_techs() {
        use super::{Track, UnitSpan, underground_for_unit};
        use mechcore_document::CompiledCatalog;
        use mechcore_modpack::behaviors::{
            BehaviorActionSpec, BehaviorEffect, BehaviorEmpPolicy, BehaviorHook,
            BehaviorMachineSpec, BehaviorStartPhase, BehaviorStateSpec, BehaviorTransitionSpec,
            TransitionFrom,
        };
        use mechcore_modpack::pack_rules::{Effect, TechSpec, UndergroundConfig};
        use std::collections::BTreeMap;
        use std::path::Path;
        use std::sync::Arc;

        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
        let base_catalog = CompiledCatalog::load_pack(dir).expect("reference pack loads");
        let mut rules = (*base_catalog.rules).clone();
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.underground = Some(UndergroundConfig {
            enter: 1.0,
            exit: 2.0,
            exit_keep: 0.5,
            attack_range: 10.0,
        });
        let reduce_half = || {
            Effect::Behavior(BehaviorEffect::Inline(BehaviorMachineSpec {
                initial: "ready".to_owned(),
                emp_policy: BehaviorEmpPolicy::Suspend,
                start_phase: BehaviorStartPhase::default(),
                states: BTreeMap::from([("ready".to_owned(), BehaviorStateSpec::default())]),
                transitions: vec![BehaviorTransitionSpec {
                    from: TransitionFrom::Single("ready".to_owned()),
                    on: BehaviorHook::OnEmergeStart,
                    guard: None,
                    actions: vec![BehaviorActionSpec::ScaleEmergeTime {
                        rate: (-0.5).into(),
                    }],
                    to: "ready".to_owned(),
                }],
            }))
        };
        guardian.technologies.insert(
            "fast_emerge_a".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![reduce_half(), reduce_half()],
            },
        );
        guardian.technologies.insert(
            "fast_emerge_b".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![reduce_half()],
            },
        );
        let catalog =
            Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).expect("compiles"));
        let tech_a = catalog
            .ids
            .technology_id("guardian", "fast_emerge_a")
            .unwrap();
        let tech_b = catalog
            .ids
            .technology_id("guardian", "fast_emerge_b")
            .unwrap();

        let make_track = |vals: &[i64]| {
            let mut t = Track::default();
            for &v in vals {
                t.push(v);
            }
            t
        };
        let make_span = || UnitSpan {
            from: 0,
            to: 3,
            rebirth_count: 0,
            x: Track::default(),
            y: Track::default(),
            z: Track::default(),
            vx: Track::default(),
            vz: Track::default(),
            body: Track::default(),
            turret: None,
            weapon_rotations: Vec::new(),
            life: Track::default(),
            max_life: Track::default(),
            personal_shield: None,
            motion: make_track(&[4, 4, 4, 4]),
            move_speed: Track::default(),
            domain: None,
            visibility: Some(make_track(&[3, 3, 3, 3])),
            active: None,
            targetable: None,
            siege_elapsed: None,
        };

        // Two -50% behaviors in one tech -> 2.0s * 0.5 * 0.5 = 0.5s = 10 ticks.
        let mut layout = catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse test layout");
        layout.blue.techs = vec![tech_a];
        let ug_a =
            underground_for_unit(&catalog, "guardian", 0, &[make_span()], Some(&layout)).unwrap();
        assert_eq!(ug_a.transitions[0].duration, 10);

        // Plus third -50% from second tech -> 2.0s * 0.5^3 = 0.25s = 5 ticks.
        layout.blue.techs.push(tech_b);
        let ug_ab =
            underground_for_unit(&catalog, "guardian", 0, &[make_span()], Some(&layout)).unwrap();
        assert_eq!(ug_ab.transitions[0].duration, 5);
    }
}
