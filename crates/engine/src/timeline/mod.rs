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
    BuffDataRef, BuffRemovedReason, BuildingDestroyedReason, ObjectKind, ObjectRef, QVec3,
    RecorderKind, Recording, ShieldDestroyedReason, ShieldOrigin, ShieldRoundPolicy,
    ShieldSourceKind, TerrainGridState, TerrainOrigin, TerrainRemovedReason, TerrainType,
    UnitDeathReason, UnitOrigin,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locomotion: Option<Locomotion>,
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

/// Generic transition-gated locomotion metadata for units declaring
/// `UnitSpec.locomotion` (both `burrow` presets and custom `transition` specs).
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

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "validated positive locomotion durations on the 1/2000 s grid fit u64 and i64 Q32.32"
)]
fn locomotion_seconds_to_q32(secs: f64) -> i64 {
    const TIME_UNITS_PER_SECOND: f64 = 2_000.0;
    const TIME_UNITS_PER_SECOND_SCALE: i128 = 2_000;
    let units = (secs.max(0.0) * TIME_UNITS_PER_SECOND).round() as u64;
    i64::try_from(
        i128::from(units) * i128::from(mechcore_modpack::fixed::Q32_ONE)
            / TIME_UNITS_PER_SECOND_SCALE,
    )
    .unwrap_or(i64::MAX)
}

/// Computes the exact logic-tick count required for `update_transition` to
/// finish a timed movement transition of `duration_q32` under the kernel's
/// `fpoint_greater_or_equal(elapsed_q32, duration_q32)` completion semantics.
fn locomotion_completion_ticks(duration_q32: i64) -> u32 {
    use mechcore_modpack::fixed::{LOGIC_DELTA_RAW, fpoint_less_than};

    if duration_q32 <= 43 {
        return 1;
    }
    let threshold = duration_q32.saturating_sub(43);
    let mut ticks = (threshold - 1) / LOGIC_DELTA_RAW + 1;
    while ticks > 1 && !fpoint_less_than((ticks - 1).saturating_mul(LOGIC_DELTA_RAW), duration_q32)
    {
        ticks -= 1;
    }
    while fpoint_less_than(ticks.saturating_mul(LOGIC_DELTA_RAW), duration_q32) {
        ticks = ticks.saturating_add(1);
    }
    u32::try_from(ticks.max(1)).unwrap_or(u32::MAX)
}

/// Exact tick offset from exit start at which movement visibility releases
/// (`0` when `fpoint_greater_or_equal(0, reveal_q32)` releases on exit start).
fn locomotion_reveal_ticks(reveal_q32: i64) -> u32 {
    if mechcore_modpack::fixed::fpoint_less_than(0, reveal_q32) {
        locomotion_completion_ticks(reveal_q32)
    } else {
        0
    }
}

fn is_tick_in_spans(spans: &[TickSpan], tick: u32) -> bool {
    spans
        .iter()
        .any(|span| span.from <= tick && tick <= span.to)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ExitOutcome {
    duration_ticks: u32,
    reveal_ticks: Option<u32>,
}

#[derive(Clone, Copy)]
struct ObservedExitRun {
    from: u32,
    to: u32,
    len: u32,
    reveal_offset: Option<u32>,
    vis_dropped_at_next: bool,
}

trait LocomotionTracker {
    fn on_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        len: u32,
        completed: bool,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32;
    /// Evaluates a 1-tick `Transitioning` run that could otherwise be an
    /// `Idle -> Attacking` pass-through (when `idle_to_attack_passthrough` is
    /// enabled and `next_motion` is neither `Moving` nor `Attacking`). Returns
    /// `Some(duration)` when the run is a completed 1-tick Enter whose
    /// `enter_finish` callback overrode motion to `Stopped` or `Idle` (advancing
    /// deterministic callback state), or `None` to discard it as a pass-through
    /// without mutating tracker state.
    fn on_ambiguous_one_tick_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> Option<u32>;
    fn on_exit(
        &mut self,
        run: ObservedExitRun,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32;
}

fn guard_is_trackable(
    machine: &mechcore_modpack::CompiledBehavior,
    loco: &mechcore_modpack::CompiledMovementMachine,
    allow_movement_states: bool,
    allow_from_travel: bool,
    guard: &mechcore_modpack::CompiledGuard,
) -> bool {
    use mechcore_modpack::{CompiledGuard, behaviors::BehaviorMachineKind};
    match guard {
        CompiledGuard::Always
        | CompiledGuard::EmpDisabled
        | CompiledGuard::OddTick
        | CompiledGuard::Counter { .. }
        | CompiledGuard::Cycles { .. } => true,
        CompiledGuard::FromTravel => allow_from_travel,
        CompiledGuard::InState { slot } if allow_movement_states => machine
            .machine_states
            .get(usize::from(*slot))
            .is_some_and(|st| {
                st.machine == BehaviorMachineKind::Movement
                    && loco.exported_states.iter().any(|name| name == &st.state)
            }),
        CompiledGuard::Not(inner) => guard_is_trackable(
            machine,
            loco,
            allow_movement_states,
            allow_from_travel,
            inner,
        ),
        CompiledGuard::All(list) | CompiledGuard::Any(list) => list.iter().all(|g| {
            guard_is_trackable(machine, loco, allow_movement_states, allow_from_travel, g)
        }),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_trackable_guard(
    machine: &mechcore_modpack::CompiledBehavior,
    guard: &mechcore_modpack::CompiledGuard,
    counter: i32,
    cycles: i32,
    emp_disabled: bool,
    from_travel: bool,
    tick: u32,
    state_values: &[(&str, bool)],
) -> bool {
    use mechcore_modpack::{
        CompiledGuard,
        behaviors::{BehaviorMachineKind, CompareOp},
    };
    let compare_i32 = |op: CompareOp, lhs: i32, rhs: i32| match op {
        CompareOp::Lt => lhs < rhs,
        CompareOp::Le => lhs <= rhs,
        CompareOp::Eq => lhs == rhs,
        CompareOp::Ne => lhs != rhs,
        CompareOp::Ge => lhs >= rhs,
        CompareOp::Gt => lhs > rhs,
    };
    match guard {
        CompiledGuard::Always => true,
        CompiledGuard::EmpDisabled => emp_disabled,
        CompiledGuard::OddTick => tick % 2 == 1,
        CompiledGuard::FromTravel => from_travel,
        CompiledGuard::InState { slot } => machine
            .machine_states
            .get(usize::from(*slot))
            .is_some_and(|st| {
                st.machine == BehaviorMachineKind::Movement
                    && state_values
                        .iter()
                        .find_map(|&(name, val)| (name == st.state).then_some(val))
                        .unwrap_or(false)
            }),
        CompiledGuard::Counter { op, value } => compare_i32(*op, counter, *value),
        CompiledGuard::Cycles { op, value } => compare_i32(*op, cycles, *value),
        CompiledGuard::Not(inner) => !eval_trackable_guard(
            machine,
            inner,
            counter,
            cycles,
            emp_disabled,
            from_travel,
            tick,
            state_values,
        ),
        CompiledGuard::All(list) => list.iter().all(|g| {
            eval_trackable_guard(
                machine,
                g,
                counter,
                cycles,
                emp_disabled,
                from_travel,
                tick,
                state_values,
            )
        }),
        CompiledGuard::Any(list) => list.iter().any(|g| {
            eval_trackable_guard(
                machine,
                g,
                counter,
                cycles,
                emp_disabled,
                from_travel,
                tick,
                state_values,
            )
        }),
        _ => false,
    }
}

fn extract_scale_multipliers_from_actions(
    machine: &mechcore_modpack::CompiledBehavior,
    actions: &[mechcore_modpack::CompiledBehaviorAction],
    scale_action: &str,
) -> Vec<i64> {
    use mechcore_modpack::{
        CompiledBehaviorAction, CompiledMachineArg, behaviors::BehaviorMachineKind,
    };
    let mut out = Vec::new();
    for act in actions {
        if let CompiledBehaviorAction::MachineAction { slot } = *act
            && let Some(call) = machine.machine_actions.get(usize::from(slot))
            && call.machine == BehaviorMachineKind::Movement
            && call.action == scale_action
            && let Some(rate_arg) = call.params.get("rate")
        {
            let rate_q32 = match *rate_arg {
                CompiledMachineArg::ScalarQ32 { q32, .. } => q32,
                CompiledMachineArg::Int(v) if (-1..=0).contains(&v) => v << 32,
                CompiledMachineArg::Int(_) | CompiledMachineArg::Bool(_) => continue,
            };
            let remaining = mechcore_modpack::fixed::Q32_ONE
                .saturating_add(rate_q32.clamp(-mechcore_modpack::fixed::Q32_ONE, 0));
            out.push(remaining);
        }
    }
    out
}

fn apply_counter_actions(
    actions: &[mechcore_modpack::CompiledBehaviorAction],
    counter: &mut i32,
    cycles: &mut i32,
) {
    use mechcore_modpack::CompiledBehaviorAction;
    for act in actions {
        match *act {
            CompiledBehaviorAction::SetCounter { value } => *counter = value,
            CompiledBehaviorAction::AddCounter { by } => *counter = counter.saturating_add(by),
            CompiledBehaviorAction::SetCounterLinear { base, step } => {
                *counter = base.saturating_add(cycles.saturating_mul(step));
            }
            CompiledBehaviorAction::AddCycles { by } => *cycles = cycles.saturating_add(by),
            _ => {}
        }
    }
}

#[derive(Clone)]
struct DeterministicScaleBehavior<'a> {
    machine: &'a mechcore_modpack::CompiledBehavior,
    affected_by_emp: bool,
    state: usize,
    counter: i32,
    cycles: i32,
    emp_disabled: bool,
}

impl DeterministicScaleBehavior<'_> {
    fn is_trackable(
        machine: &mechcore_modpack::CompiledBehavior,
        loco: &mechcore_modpack::CompiledMovementMachine,
    ) -> bool {
        use mechcore_modpack::{
            CompiledTrigger,
            behaviors::{BehaviorHook, BehaviorMachineKind},
        };
        // Only timed Enter/Exit transitions emit observable `TRANSITIONING` frames
        // in `motion[]`; behaviors subscribing to immediate (0-tick) movement events
        // fall back to conservative static analysis instead of silently desyncing.
        let exported_events = [
            loco.enter_duration().and_then(|_| loco.enter_start_event()),
            loco.enter_duration()
                .and_then(|_| loco.enter_finish_event()),
            loco.exit_duration().and_then(|_| loco.exit_start_event()),
            loco.exit_duration().and_then(|_| loco.exit_finish_event()),
        ];
        machine.transitions.iter().all(|tr| {
            let (trigger_ok, allow_movement_states, allow_from_travel) = match tr.on {
                CompiledTrigger::MachineEvent { slot } => (
                    machine
                        .machine_events
                        .get(usize::from(slot))
                        .is_some_and(|ev| {
                            ev.machine == BehaviorMachineKind::Movement
                                && exported_events.contains(&Some(ev.event.as_str()))
                        }),
                    true,
                    false,
                ),
                CompiledTrigger::Hook(
                    BehaviorHook::OnEmpDisabled
                    | BehaviorHook::OnEmpEnabled
                    | BehaviorHook::OnFightStart,
                ) => (true, false, false),
                CompiledTrigger::Hook(BehaviorHook::OnUnitJoined) => (true, false, true),
                CompiledTrigger::Hook(_) => (false, false, false),
            };
            trigger_ok
                && guard_is_trackable(
                    machine,
                    loco,
                    allow_movement_states,
                    allow_from_travel,
                    &tr.guard,
                )
        })
    }

    const fn is_paused(&self) -> bool {
        self.emp_disabled
            && !matches!(
                self.machine.emp_policy,
                mechcore_modpack::behaviors::BehaviorEmpPolicy::Explicit
            )
    }

    fn reset(
        &mut self,
        initial_emp_raw: bool,
        activation_tick: u32,
        activation_hook: Option<mechcore_modpack::behaviors::BehaviorHook>,
        from_travel: bool,
    ) {
        self.state = self.machine.initial_state;
        self.counter = 0;
        self.cycles = 0;
        self.emp_disabled = initial_emp_raw && self.affected_by_emp;
        if !self.is_paused()
            && let Some(st) = self.machine.states.get(self.state)
        {
            apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
        }
        if self.emp_disabled
            && self.machine.emp_policy == mechcore_modpack::behaviors::BehaviorEmpPolicy::Explicit
        {
            self.fire_hook(
                mechcore_modpack::behaviors::BehaviorHook::OnEmpDisabled,
                false,
                activation_tick,
            );
        }
        if let Some(hook) = activation_hook
            && !self.is_paused()
        {
            self.fire_hook(hook, from_travel, activation_tick);
        }
    }

    fn sync_emp(&mut self, new_emp_raw: bool, tick: u32) {
        use mechcore_modpack::behaviors::{BehaviorEmpPolicy, BehaviorHook};
        let new_emp = new_emp_raw && self.affected_by_emp;
        if new_emp == self.emp_disabled {
            return;
        }
        self.emp_disabled = new_emp;
        match self.machine.emp_policy {
            BehaviorEmpPolicy::Suspend => {}
            BehaviorEmpPolicy::Reset => {
                if new_emp {
                    self.state = self.machine.initial_state;
                    self.counter = 0;
                    self.cycles = 0;
                } else if let Some(st) = self.machine.states.get(self.state) {
                    apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
                }
            }
            BehaviorEmpPolicy::Explicit => {
                let hook = if new_emp {
                    BehaviorHook::OnEmpDisabled
                } else {
                    BehaviorHook::OnEmpEnabled
                };
                self.fire_hook(hook, false, tick);
            }
        }
    }

    fn fire_hook(
        &mut self,
        hook: mechcore_modpack::behaviors::BehaviorHook,
        from_travel: bool,
        tick: u32,
    ) {
        use mechcore_modpack::{CompiledTransitionFrom, CompiledTrigger};
        let matched = self.machine.transitions.iter().find(|tr| {
            let from_ok = match &tr.from {
                CompiledTransitionFrom::Any => true,
                CompiledTransitionFrom::States(list) => list.contains(&self.state),
            };
            from_ok
                && tr.on == CompiledTrigger::Hook(hook)
                && eval_trackable_guard(
                    self.machine,
                    &tr.guard,
                    self.counter,
                    self.cycles,
                    self.emp_disabled,
                    from_travel,
                    tick,
                    &[],
                )
        });
        if let Some(tr) = matched {
            apply_counter_actions(&tr.actions, &mut self.counter, &mut self.cycles);
            let prev = self.state;
            self.state = tr.to;
            if tr.to != prev
                && let Some(st) = self.machine.states.get(tr.to)
            {
                apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
            }
        }
    }

    fn fire_movement_event(
        &mut self,
        event: &str,
        scale_action: Option<&str>,
        state_values: &[(&str, bool)],
        tick: u32,
    ) -> Vec<i64> {
        use mechcore_modpack::{
            CompiledTransitionFrom, CompiledTrigger, behaviors::BehaviorMachineKind,
        };
        if self.is_paused() {
            return Vec::new();
        }
        let matched = self.machine.transitions.iter().find(|tr| {
            let from_ok = match &tr.from {
                CompiledTransitionFrom::Any => true,
                CompiledTransitionFrom::States(list) => list.contains(&self.state),
            };
            let on_ok = matches!(
                tr.on,
                CompiledTrigger::MachineEvent { slot }
                    if self.machine.machine_events.get(usize::from(slot)).is_some_and(|ev| {
                        ev.machine == BehaviorMachineKind::Movement && ev.event == event
                    })
            );
            from_ok
                && on_ok
                && eval_trackable_guard(
                    self.machine,
                    &tr.guard,
                    self.counter,
                    self.cycles,
                    self.emp_disabled,
                    false,
                    tick,
                    state_values,
                )
        });
        let Some(tr) = matched else {
            return Vec::new();
        };
        let multipliers = scale_action.map_or_else(Vec::new, |act| {
            extract_scale_multipliers_from_actions(self.machine, &tr.actions, act)
        });
        apply_counter_actions(&tr.actions, &mut self.counter, &mut self.cycles);
        let prev = self.state;
        self.state = tr.to;
        if tr.to != prev
            && let Some(st) = self.machine.states.get(tr.to)
        {
            apply_counter_actions(&st.on_enter, &mut self.counter, &mut self.cycles);
        }
        multipliers
    }
}

#[derive(Clone)]
enum TrackedScaleEntry<'a> {
    Deterministic(DeterministicScaleBehavior<'a>),
    Static {
        machine: &'a mechcore_modpack::CompiledBehavior,
        affected_by_emp: bool,
    },
}

fn build_emp_edges(tech_disabled: &[TickSpan]) -> Vec<(u32, bool)> {
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for span in tech_disabled {
        if let Some(last) = merged.last_mut()
            && span.from <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(span.to);
        } else {
            merged.push((span.from, span.to));
        }
    }
    let mut edges = Vec::with_capacity(merged.len() * 2);
    for (from, to) in merged {
        edges.push((from, true));
        if let Some(after) = to.checked_add(1) {
            edges.push((after, false));
        }
    }
    edges
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EmpBoundaryClass {
    Unchanged,
    Shifted,
    Ambiguous,
}

fn classify_emp_start_tick(
    tick_events: &[TimelineEvent],
    unit_ref: ObjectRef,
    emp_buff_ids: &std::collections::BTreeSet<u32>,
) -> EmpBoundaryClass {
    let mut in_projectile_phase = false;
    let mut any_pre = false;
    let mut any_post = false;
    let mut any_ambiguous = false;
    for ev in tick_events {
        if matches!(ev.payload, TimelineEventPayload::ProjectileRemoved { .. })
            || (matches!(ev.payload, TimelineEventPayload::Damage { .. })
                && ev.subject.is_some_and(|s| s.kind == ObjectKind::Projectile))
        {
            in_projectile_phase = true;
        }
        if ev.target == Some(unit_ref)
            && let TimelineEventPayload::BuffApplied { buff_id, .. } = ev.payload
            && emp_buff_ids.contains(&buff_id)
        {
            if ev
                .source
                .is_some_and(|s| matches!(s.kind, ObjectKind::BattleSkill | ObjectKind::Terrain))
            {
                any_pre = true;
            } else if in_projectile_phase {
                any_post = true;
            } else {
                any_ambiguous = true;
            }
        }
    }
    if any_pre {
        EmpBoundaryClass::Unchanged
    } else if any_post && !any_ambiguous {
        EmpBoundaryClass::Shifted
    } else if any_ambiguous {
        EmpBoundaryClass::Ambiguous
    } else {
        EmpBoundaryClass::Unchanged
    }
}

fn classify_emp_end_tick(
    tick_events: &[TimelineEvent],
    unit_ref: ObjectRef,
    emp_buff_ids: &std::collections::BTreeSet<u32>,
) -> EmpBoundaryClass {
    let mut saw_expired = false;
    let mut saw_other_removed = false;
    let mut saw_applied = false;
    for ev in tick_events {
        if ev.target != Some(unit_ref) {
            continue;
        }
        match ev.payload {
            TimelineEventPayload::BuffRemoved {
                buff_id, reason, ..
            } if emp_buff_ids.contains(&buff_id) => {
                if reason == BuffRemovedReason::Expired {
                    saw_expired = true;
                } else {
                    saw_other_removed = true;
                }
            }
            TimelineEventPayload::BuffApplied { buff_id, .. }
                if emp_buff_ids.contains(&buff_id) =>
            {
                saw_applied = true;
            }
            _ => {}
        }
    }
    if saw_expired && !saw_applied {
        // `step_actor_buffs` expires buffs strictly after `step_actor_before_buffs`,
        // so pre-motion EMP at this tick was still active.
        EmpBoundaryClass::Shifted
    } else if saw_other_removed || (saw_expired && saw_applied) {
        EmpBoundaryClass::Ambiguous
    } else {
        EmpBoundaryClass::Unchanged
    }
}

/// Reconciles end-of-tick `tech_disabled` snapshots against same-tick
/// `BuffApplied` / `BuffRemoved` events into the EMP state visible to
/// `step_actor_before_buffs` (where movement transitions run), returning
/// `(pre_motion_tech_disabled, ambiguous_emp_ticks)`.
fn reconcile_pre_motion_emp_spans(
    unit_id: u64,
    spans: &[UnitSpan],
    tech_disabled: &[TickSpan],
    events: &[TimelineEvent],
    emp_buff_ids: &std::collections::BTreeSet<u32>,
) -> (Vec<TickSpan>, std::collections::BTreeSet<u32>) {
    if tech_disabled.is_empty() || events.is_empty() || emp_buff_ids.is_empty() {
        return (tech_disabled.to_vec(), std::collections::BTreeSet::new());
    }
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for span in tech_disabled {
        if let Some(last) = merged.last_mut()
            && span.from <= last.1.saturating_add(1)
        {
            last.1 = last.1.max(span.to);
        } else {
            merged.push((span.from, span.to));
        }
    }
    let events_at = |tick: u32| -> &[TimelineEvent] {
        let start = events.partition_point(|ev| ev.tick < tick);
        let len = events[start..].partition_point(|ev| ev.tick == tick);
        &events[start..start + len]
    };
    let unit_alive_at = |tick: u32| spans.iter().any(|sp| sp.from <= tick && tick <= sp.to);
    let unit_ref = ObjectRef::new(ObjectKind::Unit, unit_id);

    let mut adjusted: Vec<TickSpan> = Vec::with_capacity(merged.len());
    let mut ambiguous = std::collections::BTreeSet::new();
    for (from, to) in merged {
        let mut adj_from = from;
        let mut adj_to = to;
        if from >= 1 {
            match classify_emp_start_tick(events_at(from), unit_ref, emp_buff_ids) {
                EmpBoundaryClass::Unchanged => {}
                EmpBoundaryClass::Shifted => adj_from = from.saturating_add(1),
                EmpBoundaryClass::Ambiguous => {
                    ambiguous.insert(from);
                    adj_from = from.saturating_add(1);
                }
            }
        }
        if let Some(after) = to.checked_add(1)
            && unit_alive_at(after)
        {
            match classify_emp_end_tick(events_at(after), unit_ref, emp_buff_ids) {
                EmpBoundaryClass::Unchanged => {}
                EmpBoundaryClass::Shifted => adj_to = after,
                EmpBoundaryClass::Ambiguous => {
                    ambiguous.insert(after);
                }
            }
        }
        if adj_from <= adj_to {
            if let Some(last) = adjusted.last_mut()
                && adj_from <= last.to.saturating_add(1)
            {
                last.to = last.to.max(adj_to);
            } else {
                adjusted.push(TickSpan {
                    from: adj_from,
                    to: adj_to,
                });
            }
        }
    }
    ambiguous.retain(|&tick| !is_tick_in_spans(&adjusted, tick));
    (adjusted, ambiguous)
}

fn collect_specialist_behaviors<'a>(
    catalog: &'a CompiledCatalog,
    unit_category: Option<&mechcore_modpack::Category<'_>>,
    original_team: u32,
    layout: Option<&Layout>,
    out: &mut Vec<(&'a mechcore_modpack::CompiledBehavior, bool)>,
) {
    let Some(side) = layout.and_then(|l| match original_team {
        0 => Some(&l.blue),
        1 => Some(&l.red),
        _ => None,
    }) else {
        return;
    };
    let mut officer_ids = side.officers.clone();
    officer_ids.extend(
        side.blueprints
            .iter()
            .filter_map(|&bp| catalog.chain_officer(bp)),
    );
    officer_ids.sort_unstable();
    for spec_id in officer_ids {
        let Some((slug, _)) = catalog
            .ids
            .specialists
            .iter()
            .find(|&(_, &id)| id == spec_id)
        else {
            continue;
        };
        let Some(spec) = catalog.rules.specialists.get(slug) else {
            continue;
        };
        if spec.deferred
            || spec
                .filter
                .as_ref()
                .is_some_and(|filter| unit_category.is_none_or(|cat| !filter.matches(cat)))
        {
            continue;
        }
        for idx in 0..spec.effects.len() {
            if let Some(machine) = catalog.behaviors.specialist_behavior(slug, idx) {
                out.push((machine, false));
            }
        }
    }
}

fn collect_unit_active_behaviors<'a>(
    catalog: &'a CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    unit_equipments: &[i32],
    layout: Option<&Layout>,
) -> Vec<(&'a mechcore_modpack::CompiledBehavior, bool)> {
    let Some(unit_spec) = catalog.rules.units.get(unit_kind) else {
        return Vec::new();
    };
    let unit_category = catalog.unit_category(unit_kind);
    let mut active_behaviors: Vec<(&'a mechcore_modpack::CompiledBehavior, bool)> = Vec::new();

    // Mirror `Simulation::compile_formation` overlay order:
    // 1. Specialists (layout officers + chain-blueprint officers, sorted ascending)
    // 2. Unit technologies (dropping `BehaviorEffect::Template` superseded by worn equipment)
    // 3. Worn equipments (preserving exact order and duplicate multiplicity)
    collect_specialist_behaviors(
        catalog,
        unit_category.as_ref(),
        original_team,
        layout,
        &mut active_behaviors,
    );

    let mut equip_behavior_templates: std::collections::BTreeSet<&'a str> =
        std::collections::BTreeSet::new();
    let mut equipment_behaviors: Vec<(&'a mechcore_modpack::CompiledBehavior, bool)> = Vec::new();
    let wears_equipment = unit_spec.price.as_ref().is_none_or(|p| p.wears_equipment);
    if wears_equipment && !unit_equipments.is_empty() {
        for &equip_id in unit_equipments {
            let Some((slug, _)) = catalog
                .ids
                .equipments
                .iter()
                .find(|&(_, &id)| id == equip_id)
            else {
                continue;
            };
            let Some(equip) = catalog.rules.equipments.get(slug) else {
                continue;
            };
            if equip.filter.as_ref().is_some_and(|filter| {
                unit_category
                    .as_ref()
                    .is_none_or(|cat| !filter.matches(cat))
            }) {
                continue;
            }
            for (idx, effect) in equip.effects.iter().enumerate() {
                if let Some(machine) = catalog.behaviors.equipment_behavior(slug, idx) {
                    if let mechcore_modpack::pack_rules::Effect::Behavior(
                        mechcore_modpack::BehaviorEffect::Template(tpl),
                    ) = effect
                    {
                        equip_behavior_templates.insert(tpl.template.as_str());
                    }
                    equipment_behaviors.push((machine, false));
                }
            }
        }
    }

    let side_techs = layout.map_or(&[][..], |l| layout_side_techs(l, original_team));
    for tech_id in side_techs {
        let Some((owner, tech_slug)) = catalog.ids.technologies_by_id.get(tech_id) else {
            continue;
        };
        if owner != unit_kind {
            continue;
        }
        let Some(tech) = unit_spec.technologies.get(tech_slug) else {
            continue;
        };
        for (idx, effect) in tech.effects.iter().enumerate() {
            if let mechcore_modpack::pack_rules::Effect::Behavior(
                mechcore_modpack::BehaviorEffect::Template(tpl),
            ) = effect
                && equip_behavior_templates.contains(tpl.template.as_str())
            {
                continue;
            }
            if let Some(machine) = catalog
                .behaviors
                .technology_behavior(unit_kind, tech_slug, idx)
            {
                active_behaviors.push((machine, !tech.emp_immune));
            }
        }
    }
    active_behaviors.extend(equipment_behaviors);
    active_behaviors
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum EnterFinishOverride {
    None,
    WhenNotEmp,
    Always,
}

impl EnterFinishOverride {
    fn from_behaviors(
        active_behaviors: &[(&mechcore_modpack::CompiledBehavior, bool)],
        event: Option<&str>,
        predicate: impl Fn(&mechcore_modpack::CompiledBehavior, &str) -> bool,
    ) -> Self {
        let Some(ev) = event else {
            return Self::None;
        };
        let mut any = false;
        let mut active_under_emp = false;
        for &(machine, affected_by_emp) in active_behaviors {
            if predicate(machine, ev) {
                any = true;
                if !affected_by_emp
                    || machine.emp_policy
                        == mechcore_modpack::behaviors::BehaviorEmpPolicy::Explicit
                {
                    active_under_emp = true;
                }
            }
        }
        if active_under_emp {
            Self::Always
        } else if any {
            Self::WhenNotEmp
        } else {
            Self::None
        }
    }

    const fn active(self, definitively_emp: bool) -> bool {
        match self {
            Self::None => false,
            Self::WhenNotEmp => !definitively_emp,
            Self::Always => true,
        }
    }
}

struct SpanLocomotionTracker<'a> {
    loco: &'a mechcore_modpack::CompiledMovementMachine,
    entries: Vec<TrackedScaleEntry<'a>>,
    base_enter_q32: i64,
    base_exit_q32: i64,
    base_reveal_q32: Option<i64>,
    may_cancel_to_idle: bool,
    has_preemption_enter_motion_idle: bool,
    has_visibility_overlay: bool,
    enter_finish_motion_stop: EnterFinishOverride,
    tech_disabled: Vec<TickSpan>,
    ambiguous_emp_ticks: std::collections::BTreeSet<u32>,
    preemptive: &'a [PreemptiveSpan],
    emp_edges: Vec<(u32, bool)>,
    next_emp_edge: usize,
}

impl<'a> SpanLocomotionTracker<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        catalog: &'a CompiledCatalog,
        unit_id: u64,
        unit_kind: &str,
        original_team: u32,
        spans: &[UnitSpan],
        unit_equipments: &[i32],
        base_enter_q32: i64,
        base_exit_q32: i64,
        base_reveal_q32: Option<i64>,
        raw_tech_disabled: &[TickSpan],
        preemptive: &'a [PreemptiveSpan],
        events: &[TimelineEvent],
        layout: Option<&Layout>,
    ) -> Option<Self> {
        use mechcore_modpack::behaviors::BehaviorMachineKind;
        let loco = catalog.resolved_unit_locomotion(unit_kind)?;
        let active_behaviors = collect_unit_active_behaviors(
            catalog,
            unit_kind,
            original_team,
            unit_equipments,
            layout,
        );

        let may_cancel_to_idle = active_behaviors
            .iter()
            .any(|(m, _)| m.has_enter_motion_idle());
        let has_preemption_enter_motion_idle = active_behaviors
            .iter()
            .any(|(m, _)| m.has_preemption_enter_motion_idle());
        let has_visibility_overlay = active_behaviors
            .iter()
            .any(|(m, _)| m.has_visibility_overlay());
        let enter_finish_motion_stop = EnterFinishOverride::from_behaviors(
            &active_behaviors,
            loco.enter_finish_event(),
            mechcore_modpack::CompiledBehavior::has_movement_event_motion_stop,
        );

        let scale_enter_action = loco.enter_scale_pair().map(|(_, act)| act);
        let scale_exit_action = loco.exit_scale_pair().map(|(_, act)| act);
        let mut entries = Vec::new();
        for (machine, affected_by_emp) in active_behaviors {
            let has_scale_action = machine.machine_actions.iter().any(|call| {
                call.machine == BehaviorMachineKind::Movement
                    && (scale_enter_action == Some(call.action.as_str())
                        || scale_exit_action == Some(call.action.as_str()))
            });
            if !has_scale_action {
                continue;
            }
            if DeterministicScaleBehavior::is_trackable(machine, loco) {
                entries.push(TrackedScaleEntry::Deterministic(
                    DeterministicScaleBehavior {
                        machine,
                        affected_by_emp,
                        state: machine.initial_state,
                        counter: 0,
                        cycles: 0,
                        emp_disabled: false,
                    },
                ));
            } else {
                entries.push(TrackedScaleEntry::Static {
                    machine,
                    affected_by_emp,
                });
            }
        }

        let (tech_disabled, ambiguous_emp_ticks) = reconcile_pre_motion_emp_spans(
            unit_id,
            spans,
            raw_tech_disabled,
            events,
            catalog.emp_buff_ids(),
        );
        let emp_edges = build_emp_edges(&tech_disabled);

        Some(Self {
            loco,
            entries,
            base_enter_q32,
            base_exit_q32,
            base_reveal_q32,
            may_cancel_to_idle,
            has_preemption_enter_motion_idle,
            has_visibility_overlay,
            enter_finish_motion_stop,
            tech_disabled,
            ambiguous_emp_ticks,
            preemptive,
            emp_edges,
            next_emp_edge: 0,
        })
    }

    fn begin_span(&mut self, span: &UnitSpan) {
        use mechcore_modpack::behaviors::BehaviorHook;
        let started_travelling = span.from == 0
            && span.rebirth_count == 0
            && span
                .active
                .as_ref()
                .and_then(|a| a.values().first().copied())
                == Some(0);
        let (activation_tick, activation_hook, from_travel) = if started_travelling {
            let arrival_offset = span
                .active
                .as_ref()
                .and_then(|a| a.values().iter().position(|&v| v != 0))
                .and_then(|idx| u32::try_from(idx).ok());
            match arrival_offset {
                Some(offset) => (
                    span.from.saturating_add(offset),
                    Some(BehaviorHook::OnUnitJoined),
                    true,
                ),
                None => (span.from, None, true),
            }
        } else if span.from == 0 && span.rebirth_count == 0 {
            (0, Some(BehaviorHook::OnFightStart), false)
        } else {
            (span.from, Some(BehaviorHook::OnUnitJoined), false)
        };
        let initial_emp = is_tick_in_spans(&self.tech_disabled, activation_tick);
        for entry in &mut self.entries {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                det.reset(initial_emp, activation_tick, activation_hook, from_travel);
            }
        }
        self.next_emp_edge = self
            .emp_edges
            .partition_point(|&(edge_tick, _)| edge_tick <= activation_tick);
    }

    fn advance_entries_emp(
        entries: &mut [TrackedScaleEntry<'a>],
        emp_edges: &[(u32, bool)],
        next_emp_edge: &mut usize,
        tick: u32,
    ) {
        while *next_emp_edge < emp_edges.len() && emp_edges[*next_emp_edge].0 <= tick {
            let (edge_tick, new_emp) = emp_edges[*next_emp_edge];
            for entry in entries.iter_mut() {
                if let TrackedScaleEntry::Deterministic(det) = entry {
                    det.sync_emp(new_emp, edge_tick);
                }
            }
            *next_emp_edge += 1;
        }
    }

    fn advance_emp_to(&mut self, tick: u32) {
        Self::advance_entries_emp(
            &mut self.entries,
            &self.emp_edges,
            &mut self.next_emp_edge,
            tick,
        );
    }

    fn fire_deterministic_finish(&mut self, tick: u32, event: Option<&str>, is_exit: bool) {
        self.advance_emp_to(tick);
        let Some(ev) = event else {
            return;
        };
        let state_values = self.loco.finish_event_state_values(is_exit);
        for entry in &mut self.entries {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                let _ = det.fire_movement_event(ev, None, &state_values, tick);
            }
        }
    }

    fn expand_exit_scale_states(
        states: &mut Option<Vec<(i64, Option<i64>)>>,
        choices: &[Vec<i64>],
    ) {
        const MAX_EXIT_OUTCOME_STATES: usize = 256;
        if choices.len() == 1 && choices[0].is_empty() {
            return;
        }
        let Some(cur) = states.take() else {
            return;
        };
        let mut next = std::collections::BTreeSet::new();
        for &(dur_q32, rev_q32) in &cur {
            for mults in choices {
                let mut d = dur_q32;
                let mut r = rev_q32;
                for &m in mults {
                    d = mechcore_modpack::fixed::q32_raw_mul(d, m);
                    if let Some(rv) = &mut r {
                        *rv = mechcore_modpack::fixed::q32_raw_mul(*rv, m);
                    }
                }
                next.insert((d, r));
                if next.len() > MAX_EXIT_OUTCOME_STATES {
                    return;
                }
            }
        }
        *states = Some(next.into_iter().collect());
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_exit_start_entries(
        loco: &'a mechcore_modpack::CompiledMovementMachine,
        base_exit_q32: i64,
        base_reveal_q32: Option<i64>,
        entries: &mut [TrackedScaleEntry<'a>],
        emp: bool,
        tick: u32,
        exit_states: &[(&str, bool)],
    ) -> (u32, Option<Vec<ExitOutcome>>) {
        let exit_start = loco.exit_start_event();
        let exit_scale = loco.exit_scale_pair();
        let scale_exit_action = exit_scale.map(|(_, act)| act);
        let mut default_dur_q32 = base_exit_q32;
        let mut states = Some(vec![(base_exit_q32, base_reveal_q32)]);
        for entry in entries.iter_mut() {
            match entry {
                TrackedScaleEntry::Deterministic(det) => {
                    let mults = exit_start
                        .map(|ev| det.fire_movement_event(ev, scale_exit_action, exit_states, tick))
                        .unwrap_or_default();
                    for &m in &mults {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    if !mults.is_empty()
                        && let Some(cur) = states.as_mut()
                    {
                        for (d, r) in cur.iter_mut() {
                            for &m in &mults {
                                *d = mechcore_modpack::fixed::q32_raw_mul(*d, m);
                                if let Some(rv) = r.as_mut() {
                                    *rv = mechcore_modpack::fixed::q32_raw_mul(*rv, m);
                                }
                            }
                        }
                    }
                }
                TrackedScaleEntry::Static {
                    machine,
                    affected_by_emp,
                } => {
                    let Some((exit_ev, exit_act)) = exit_scale else {
                        continue;
                    };
                    let eff_emp = emp && *affected_by_emp;
                    for m in machine.movement_transition_scale_multipliers_q32_with_states(
                        exit_ev,
                        exit_act,
                        eff_emp,
                        exit_states,
                    ) {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    let choices = machine
                        .possible_movement_transition_scale_multipliers_q32_with_states(
                            exit_ev,
                            exit_act,
                            eff_emp,
                            exit_states,
                        );
                    Self::expand_exit_scale_states(&mut states, &choices);
                }
            }
        }
        let outcomes = states.map(|cur| {
            let set: std::collections::BTreeSet<ExitOutcome> = cur
                .into_iter()
                .map(|(d, r)| ExitOutcome {
                    duration_ticks: locomotion_completion_ticks(d),
                    reveal_ticks: r.map(locomotion_reveal_ticks),
                })
                .collect();
            set.into_iter().collect()
        });
        (locomotion_completion_ticks(default_dur_q32), outcomes)
    }

    fn step_exit_start(&mut self, run: ObservedExitRun) -> (u32, Option<Vec<ExitOutcome>>) {
        let tr_from = run.from;
        let exit_states = self.loco.start_event_state_values(true);
        if !self.ambiguous_emp_ticks.contains(&tr_from) {
            self.advance_emp_to(tr_from);
            let emp = is_tick_in_spans(&self.tech_disabled, tr_from);
            return Self::eval_exit_start_entries(
                self.loco,
                self.base_exit_q32,
                self.base_reveal_q32,
                &mut self.entries,
                emp,
                tr_from,
                &exit_states,
            );
        }
        self.advance_emp_to(tr_from.saturating_sub(1));
        let mut entries_false = self.entries.clone();
        let mut next_false = self.next_emp_edge;
        Self::advance_entries_emp(
            &mut entries_false,
            &self.emp_edges,
            &mut next_false,
            tr_from,
        );
        let (default_false, outcomes_false) = Self::eval_exit_start_entries(
            self.loco,
            self.base_exit_q32,
            self.base_reveal_q32,
            &mut entries_false,
            false,
            tr_from,
            &exit_states,
        );

        let mut entries_true = self.entries.clone();
        let mut next_true = self.next_emp_edge;
        for entry in &mut entries_true {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                det.sync_emp(true, tr_from);
            }
        }
        let (default_true, outcomes_true) = Self::eval_exit_start_entries(
            self.loco,
            self.base_exit_q32,
            self.base_reveal_q32,
            &mut entries_true,
            true,
            tr_from,
            &exit_states,
        );
        Self::advance_entries_emp(&mut entries_true, &self.emp_edges, &mut next_true, tr_from);
        let post_emp = tr_from
            .checked_add(1)
            .is_some_and(|next_tick| is_tick_in_spans(&self.tech_disabled, next_tick));
        if !post_emp {
            for entry in &mut entries_true {
                if let TrackedScaleEntry::Deterministic(det) = entry {
                    det.sync_emp(false, tr_from.saturating_add(1));
                }
            }
        }

        let matches_false = self.exit_run_matches_completed(run, outcomes_false.as_deref());
        let matches_true = self.exit_run_matches_completed(run, outcomes_true.as_deref());
        let select_true = if matches_true == matches_false {
            let feasible_false = self.exit_run_feasible(run, outcomes_false.as_deref());
            let feasible_true = self.exit_run_feasible(run, outcomes_true.as_deref());
            feasible_true && !feasible_false
        } else {
            matches_true
        };
        let selected_default = if select_true {
            self.entries = entries_true;
            self.next_emp_edge = next_true;
            default_true
        } else {
            self.entries = entries_false;
            self.next_emp_edge = next_false;
            default_false
        };
        let merged_outcomes = match (outcomes_false, outcomes_true) {
            (Some(a), Some(b)) => {
                let mut set: std::collections::BTreeSet<ExitOutcome> = a.into_iter().collect();
                set.extend(b);
                Some(set.into_iter().collect())
            }
            _ => None,
        };
        (selected_default, merged_outcomes)
    }

    fn exit_outcome_feasible(&self, run: ObservedExitRun, outcome: ExitOutcome) -> bool {
        let check_vis = !self.has_visibility_overlay;
        outcome.duration_ticks >= run.len
            && (!check_vis
                || match run.reveal_offset {
                    Some(obs) => outcome.reveal_ticks == Some(obs),
                    None => outcome.reveal_ticks.is_none_or(|r| r >= run.len),
                })
    }

    fn exit_run_feasible(&self, run: ObservedExitRun, outcomes: Option<&[ExitOutcome]>) -> bool {
        let Some(outcomes) = outcomes else {
            return true;
        };
        outcomes
            .iter()
            .any(|&outcome| self.exit_outcome_feasible(run, outcome))
    }

    fn exit_run_matches_completed(
        &self,
        run: ObservedExitRun,
        outcomes: Option<&[ExitOutcome]>,
    ) -> bool {
        let Some(outcomes) = outcomes else {
            return true;
        };
        let check_vis = !self.has_visibility_overlay;
        outcomes.iter().any(|outcome| {
            outcome.duration_ticks == run.len
                && (!check_vis
                    || match run.reveal_offset {
                        Some(obs) => outcome.reveal_ticks == Some(obs),
                        None if run.vis_dropped_at_next => {
                            outcome.reveal_ticks.is_none_or(|r| r >= run.len)
                        }
                        None => true,
                    })
        })
    }

    fn is_idle_exit_cancelled(
        &self,
        run: ObservedExitRun,
        outcomes: Option<&[ExitOutcome]>,
    ) -> bool {
        if !self.may_cancel_to_idle {
            return false;
        }
        if self.has_preemption_enter_motion_idle
            && self
                .preemptive
                .iter()
                .any(|p| p.from == run.to || p.ready_tick == Some(run.to))
        {
            return true;
        }
        !self.exit_run_matches_completed(run, outcomes)
    }

    fn eval_enter_start_entries(
        loco: &'a mechcore_modpack::CompiledMovementMachine,
        base_enter_q32: i64,
        entries: &mut [TrackedScaleEntry<'a>],
        emp: bool,
        tick: u32,
        enter_states: &[(&str, bool)],
    ) -> (u32, Option<Vec<u32>>) {
        const MAX_ENTER_OUTCOME_STATES: usize = 256;
        let enter_start = loco.enter_start_event();
        let enter_scale = loco.enter_scale_pair();
        let scale_enter_action = enter_scale.map(|(_, act)| act);
        let mut default_dur_q32 = base_enter_q32;
        let mut durations = Some(vec![base_enter_q32]);
        for entry in entries.iter_mut() {
            match entry {
                TrackedScaleEntry::Deterministic(det) => {
                    let mults = enter_start
                        .map(|ev| {
                            det.fire_movement_event(ev, scale_enter_action, enter_states, tick)
                        })
                        .unwrap_or_default();
                    for &m in &mults {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    if !mults.is_empty()
                        && let Some(cur) = durations.as_mut()
                    {
                        for d in cur.iter_mut() {
                            for &m in &mults {
                                *d = mechcore_modpack::fixed::q32_raw_mul(*d, m);
                            }
                        }
                    }
                }
                TrackedScaleEntry::Static {
                    machine,
                    affected_by_emp,
                } => {
                    let Some((enter_ev, enter_act)) = enter_scale else {
                        continue;
                    };
                    let eff_emp = emp && *affected_by_emp;
                    for m in machine.movement_transition_scale_multipliers_q32_with_states(
                        enter_ev,
                        enter_act,
                        eff_emp,
                        enter_states,
                    ) {
                        default_dur_q32 = mechcore_modpack::fixed::q32_raw_mul(default_dur_q32, m);
                    }
                    let choices = machine
                        .possible_movement_transition_scale_multipliers_q32_with_states(
                            enter_ev,
                            enter_act,
                            eff_emp,
                            enter_states,
                        );
                    if choices.len() == 1 && choices[0].is_empty() {
                        continue;
                    }
                    if let Some(cur) = durations.take() {
                        let mut next = std::collections::BTreeSet::new();
                        let mut overflowed = false;
                        for &dur_q32 in &cur {
                            for mults in &choices {
                                let mut d = dur_q32;
                                for &m in mults {
                                    d = mechcore_modpack::fixed::q32_raw_mul(d, m);
                                }
                                next.insert(d);
                                if next.len() > MAX_ENTER_OUTCOME_STATES {
                                    overflowed = true;
                                    break;
                                }
                            }
                            if overflowed {
                                break;
                            }
                        }
                        if !overflowed {
                            durations = Some(next.into_iter().collect());
                        }
                    }
                }
            }
        }
        let ticks = durations.map(|cur| {
            let set: std::collections::BTreeSet<u32> =
                cur.into_iter().map(locomotion_completion_ticks).collect();
            set.into_iter().collect()
        });
        (locomotion_completion_ticks(default_dur_q32), ticks)
    }

    fn step_enter_start(&mut self, tr_from: u32, observed_len: u32) -> (u32, Option<Vec<u32>>) {
        let enter_states = self.loco.start_event_state_values(false);
        if !self.ambiguous_emp_ticks.contains(&tr_from) {
            self.advance_emp_to(tr_from);
            let emp = is_tick_in_spans(&self.tech_disabled, tr_from);
            return Self::eval_enter_start_entries(
                self.loco,
                self.base_enter_q32,
                &mut self.entries,
                emp,
                tr_from,
                &enter_states,
            );
        }
        self.advance_emp_to(tr_from.saturating_sub(1));
        let mut entries_false = self.entries.clone();
        let mut next_false = self.next_emp_edge;
        Self::advance_entries_emp(
            &mut entries_false,
            &self.emp_edges,
            &mut next_false,
            tr_from,
        );
        let (default_false, ticks_false) = Self::eval_enter_start_entries(
            self.loco,
            self.base_enter_q32,
            &mut entries_false,
            false,
            tr_from,
            &enter_states,
        );

        let mut entries_true = self.entries.clone();
        let mut next_true = self.next_emp_edge;
        for entry in &mut entries_true {
            if let TrackedScaleEntry::Deterministic(det) = entry {
                det.sync_emp(true, tr_from);
            }
        }
        let (default_true, ticks_true) = Self::eval_enter_start_entries(
            self.loco,
            self.base_enter_q32,
            &mut entries_true,
            true,
            tr_from,
            &enter_states,
        );
        Self::advance_entries_emp(&mut entries_true, &self.emp_edges, &mut next_true, tr_from);
        let post_emp = tr_from
            .checked_add(1)
            .is_some_and(|next_tick| is_tick_in_spans(&self.tech_disabled, next_tick));
        if !post_emp {
            for entry in &mut entries_true {
                if let TrackedScaleEntry::Deterministic(det) = entry {
                    det.sync_emp(false, tr_from.saturating_add(1));
                }
            }
        }

        let matches_false = ticks_false
            .as_deref()
            .is_some_and(|ticks| ticks.contains(&observed_len));
        let matches_true = ticks_true
            .as_deref()
            .is_some_and(|ticks| ticks.contains(&observed_len));
        let select_true = if matches_true == matches_false {
            let feasible_false = ticks_false
                .as_deref()
                .is_none_or(|ticks| ticks.iter().any(|&t| t >= observed_len));
            let feasible_true = ticks_true
                .as_deref()
                .is_none_or(|ticks| ticks.iter().any(|&t| t >= observed_len));
            feasible_true && !feasible_false
        } else {
            matches_true
        };
        let selected_default = if select_true {
            self.entries = entries_true;
            self.next_emp_edge = next_true;
            default_true
        } else {
            self.entries = entries_false;
            self.next_emp_edge = next_false;
            default_false
        };
        let merged_ticks = match (ticks_false, ticks_true) {
            (Some(a), Some(b)) => {
                let mut set: std::collections::BTreeSet<u32> = a.into_iter().collect();
                set.extend(b);
                Some(set.into_iter().collect())
            }
            _ => None,
        };
        (selected_default, merged_ticks)
    }

    fn select_feasible_duration(feasible: &[u32], observed_len: u32, default_ticks: u32) -> u32 {
        if feasible.is_empty() {
            return observed_len.max(default_ticks);
        }
        if feasible.len() == 1 {
            return feasible[0];
        }
        if feasible.contains(&default_ticks) {
            return default_ticks;
        }
        *feasible.iter().max().expect("non-empty feasible outcomes")
    }

    fn resolve_interrupted_exit_ticks(
        &self,
        run: ObservedExitRun,
        default_exit_ticks: u32,
        outcomes: Option<&[ExitOutcome]>,
    ) -> u32 {
        if let Some(outcomes) = outcomes {
            let mut vis_feasible: Vec<u32> = outcomes
                .iter()
                .copied()
                .filter(|&outcome| self.exit_outcome_feasible(run, outcome))
                .map(|outcome| outcome.duration_ticks)
                .collect();
            vis_feasible.sort_unstable();
            vis_feasible.dedup();
            if !vis_feasible.is_empty() {
                return Self::select_feasible_duration(&vis_feasible, run.len, default_exit_ticks);
            }
            let mut len_feasible: Vec<u32> = outcomes
                .iter()
                .copied()
                .filter(|outcome| outcome.duration_ticks >= run.len)
                .map(|outcome| outcome.duration_ticks)
                .collect();
            len_feasible.sort_unstable();
            len_feasible.dedup();
            if !len_feasible.is_empty() {
                return Self::select_feasible_duration(&len_feasible, run.len, default_exit_ticks);
            }
        }
        run.len.max(default_exit_ticks)
    }
}

impl LocomotionTracker for SpanLocomotionTracker<'_> {
    fn on_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        len: u32,
        completed: bool,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32 {
        const STOPPED: i64 = 3;
        let (default_ticks, possible_ticks) = self.step_enter_start(tr_from, len);
        let completed_via_finish_override = !completed
            && !truncated_at_tail
            && next_motion == Some(STOPPED)
            && possible_ticks
                .as_deref()
                .is_some_and(|ticks| ticks.contains(&len));
        if completed || completed_via_finish_override {
            self.fire_deterministic_finish(tr_to, self.loco.enter_finish_event(), false);
            len
        } else {
            let feasible: Vec<u32> = possible_ticks
                .as_deref()
                .map(|ticks| ticks.iter().copied().filter(|&d| d >= len).collect())
                .unwrap_or_default();
            Self::select_feasible_duration(&feasible, len, default_ticks)
        }
    }

    fn on_ambiguous_one_tick_enter(
        &mut self,
        tr_from: u32,
        tr_to: u32,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> Option<u32> {
        const STOPPED: i64 = 3;
        if truncated_at_tail || next_motion != Some(STOPPED) {
            return None;
        }
        let definitively_emp_at_finish = is_tick_in_spans(&self.tech_disabled, tr_to)
            && !self.ambiguous_emp_ticks.contains(&tr_to);
        if !self
            .enter_finish_motion_stop
            .active(definitively_emp_at_finish)
        {
            return None;
        }
        // Speculatively step `enter_start` and commit only when a 1-tick Enter
        // is actually feasible at `tr_from`; otherwise roll back tracker state
        // so pass-through filtering leaves deterministic behaviors untouched.
        let saved_entries = self.entries.clone();
        let saved_next_emp_edge = self.next_emp_edge;
        let (_default_ticks, possible_ticks) = self.step_enter_start(tr_from, 1);
        if possible_ticks
            .as_deref()
            .is_some_and(|ticks| ticks.contains(&1))
        {
            self.fire_deterministic_finish(tr_to, self.loco.enter_finish_event(), false);
            Some(1)
        } else {
            self.entries = saved_entries;
            self.next_emp_edge = saved_next_emp_edge;
            None
        }
    }

    fn on_exit(
        &mut self,
        run: ObservedExitRun,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32 {
        const IDLE: i64 = 0;
        const STOPPED: i64 = 3;
        let (default_ticks, outcomes) = self.step_exit_start(run);
        let cancelled_mid_fight = match next_motion {
            Some(STOPPED) => !self.exit_run_matches_completed(run, outcomes.as_deref()),
            Some(IDLE) => self.is_idle_exit_cancelled(run, outcomes.as_deref()),
            _ => false,
        };
        if truncated_at_tail || cancelled_mid_fight {
            self.resolve_interrupted_exit_ticks(run, default_ticks, outcomes.as_deref())
        } else {
            self.fire_deterministic_finish(run.to, self.loco.exit_finish_event(), true);
            run.len
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn locomotion_for_unit_with_events(
    catalog: &CompiledCatalog,
    unit_id: u64,
    unit_kind: &str,
    original_team: u32,
    spans: &[UnitSpan],
    tech_disabled: &[TickSpan],
    unit_equipments: &[i32],
    preemptive: &[PreemptiveSpan],
    events: &[TimelineEvent],
    layout: Option<&Layout>,
) -> (Option<Locomotion>, Option<Underground>) {
    let Some(config) = catalog.unit_locomotion(unit_kind) else {
        return (None, None);
    };
    let base_enter_q32 = locomotion_seconds_to_q32(config.enter);
    let base_exit_q32 = locomotion_seconds_to_q32(config.exit);
    let base_reveal_q32 = config.exit_reveal_at.map(locomotion_seconds_to_q32);
    let Some(mut tracker) = SpanLocomotionTracker::new(
        catalog,
        unit_id,
        unit_kind,
        original_team,
        spans,
        unit_equipments,
        base_enter_q32,
        base_exit_q32,
        base_reveal_q32,
        tech_disabled,
        preemptive,
        events,
        layout,
    ) else {
        return (None, None);
    };

    let active_vis = config.active_visibility.map(|vis| match vis {
        mechcore_modpack::pack_rules::LocomotionVisibility::Disappear => 1_i64,
        mechcore_modpack::pack_rules::LocomotionVisibility::Stealth => 2_i64,
        mechcore_modpack::pack_rules::LocomotionVisibility::Hide => 3_i64,
    });
    let mut transitions = Vec::new();
    for span in spans {
        tracker.begin_span(span);
        transitions.extend(classify_locomotion_transitions_with(
            span.motion.values(),
            span.visibility.as_ref().map(Track::values),
            span.from,
            active_vis,
            config.idle_to_attack_passthrough,
            &mut tracker,
        ));
    }
    let underground = config.is_subterranean.then(|| Underground {
        transitions: transitions
            .iter()
            .map(|tr| UndergroundTransition {
                kind: match tr.kind {
                    LocomotionTransitionKind::Enter => UndergroundTransitionKind::Burrow,
                    LocomotionTransitionKind::Exit => UndergroundTransitionKind::Emerge,
                },
                from: tr.from,
                to: tr.to,
                duration: tr.duration,
            })
            .collect(),
    });
    (Some(Locomotion { transitions }), underground)
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn locomotion_for_unit(
    catalog: &CompiledCatalog,
    unit_kind: &str,
    original_team: u32,
    spans: &[UnitSpan],
    tech_disabled: &[TickSpan],
    unit_equipments: &[i32],
    preemptive: &[PreemptiveSpan],
    layout: Option<&Layout>,
) -> (Option<Locomotion>, Option<Underground>) {
    locomotion_for_unit_with_events(
        catalog,
        0,
        unit_kind,
        original_team,
        spans,
        tech_disabled,
        unit_equipments,
        preemptive,
        &[],
        layout,
    )
}

#[cfg(test)]
struct FixedLocomotionTracker {
    enter_ticks: u32,
    exit_ticks: u32,
    cancel_idle_exits: bool,
}

#[cfg(test)]
impl LocomotionTracker for FixedLocomotionTracker {
    fn on_enter(
        &mut self,
        _tr_from: u32,
        _tr_to: u32,
        len: u32,
        completed: bool,
        _truncated_at_tail: bool,
        _next_motion: Option<i64>,
    ) -> u32 {
        if completed {
            len
        } else {
            len.max(self.enter_ticks)
        }
    }

    fn on_ambiguous_one_tick_enter(
        &mut self,
        _tr_from: u32,
        _tr_to: u32,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> Option<u32> {
        const IDLE: i64 = 0;
        const STOPPED: i64 = 3;
        if !truncated_at_tail
            && self.enter_ticks == 1
            && (next_motion == Some(STOPPED)
                || (next_motion == Some(IDLE) && self.cancel_idle_exits))
        {
            Some(1)
        } else {
            None
        }
    }

    fn on_exit(
        &mut self,
        run: ObservedExitRun,
        truncated_at_tail: bool,
        next_motion: Option<i64>,
    ) -> u32 {
        let cancelled =
            next_motion == Some(3) || (self.cancel_idle_exits && next_motion == Some(0));
        if truncated_at_tail || cancelled {
            run.len.max(self.exit_ticks)
        } else {
            run.len
        }
    }
}

#[cfg(test)]
fn classify_locomotion_transitions(
    motion: &[i64],
    visibility: Option<&[i64]>,
    from: u32,
    enter_ticks: u32,
    exit_ticks: u32,
    active_vis: Option<i64>,
    idle_to_attack_passthrough: bool,
) -> Vec<LocomotionTransition> {
    let mut tracker = FixedLocomotionTracker {
        enter_ticks,
        exit_ticks,
        cancel_idle_exits: false,
    };
    classify_locomotion_transitions_with(
        motion,
        visibility,
        from,
        active_vis,
        idle_to_attack_passthrough,
        &mut tracker,
    )
}

#[allow(
    clippy::too_many_lines,
    reason = "single-pass motion-track transition classifier"
)]
fn classify_locomotion_transitions_with(
    motion: &[i64],
    visibility: Option<&[i64]>,
    from: u32,
    active_vis: Option<i64>,
    idle_to_attack_passthrough: bool,
    tracker: &mut impl LocomotionTracker,
) -> Vec<LocomotionTransition> {
    const IDLE: i64 = 0;
    const MOVING: i64 = 1;
    const ATTACKING: i64 = 2;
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
        let next_motion = motion.get(next).copied();
        let next_is_moving = next_motion == Some(MOVING);
        // On the battle's terminal tick, `exit_fight()` transitions surviving
        // units to `Idle (0)` before recording `S(ticks)`, so a fight-end
        // truncated run ends at `next == n - 1` with `motion[next] == IDLE`.
        let truncated_at_tail = next == n || (next + 1 == n && next_motion == Some(IDLE));
        let reveal_offset = active_vis.and_then(|v| {
            if vis(start) == v {
                ((start + 1)..=end)
                    .find(|&j| vis(j) != v)
                    .map(|j| u32::try_from(j - start).unwrap_or(u32::MAX))
            } else if start > 0 && vis(start - 1) == v {
                Some(0)
            } else {
                None
            }
        });
        let vis_dropped_at_next =
            active_vis.is_some_and(|v| next < n && vis(end) == v && vis(next) != v);
        let starts_in_hide = active_vis == Some(HIDE) && vis(start) == HIDE;
        let is_exit = if start > 0 {
            motion[start - 1] == MOVING || (starts_in_hide && !next_is_moving)
        } else {
            starts_in_hide && !next_is_moving
        };

        if is_exit {
            let exit_run = ObservedExitRun {
                from: tr_from,
                to: tr_to,
                len,
                reveal_offset,
                vis_dropped_at_next,
            };
            let duration = tracker.on_exit(exit_run, truncated_at_tail, next_motion);
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Exit,
                from: tr_from,
                to: tr_to,
                duration,
            });
        } else if next_is_moving
            || (next < n
                && active_vis == Some(HIDE)
                && (vis(next) == HIDE || (start..=end).any(|j| vis(j) == HIDE)))
        {
            let duration =
                tracker.on_enter(tr_from, tr_to, len, true, truncated_at_tail, next_motion);
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: tr_from,
                to: tr_to,
                duration,
            });
        } else if (next == n || next_motion != Some(ATTACKING))
            && (len >= 2
                || !idle_to_attack_passthrough
                || (start > 0 && motion[start - 1] != IDLE)
                || (active_vis == Some(HIDE) && vis(end) == HIDE))
        {
            let duration =
                tracker.on_enter(tr_from, tr_to, len, false, truncated_at_tail, next_motion);
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: tr_from,
                to: tr_to,
                duration,
            });
        } else if len == 1
            && idle_to_attack_passthrough
            && next_motion != Some(ATTACKING)
            && let Some(duration) =
                tracker.on_ambiguous_one_tick_enter(tr_from, tr_to, truncated_at_tail, next_motion)
        {
            out.push(LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: tr_from,
                to: tr_to,
                duration,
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
        CustomStateSpan, FlyTransition, FlyTransitionKind, LocomotionTransition,
        LocomotionTransitionKind, TickSpan, centimetres, classify_fly_transitions,
        classify_locomotion_transitions, classify_siege_mode_states, tenths_of_a_degree,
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
            ticks_from_seconds(catalog.unit_locomotion("sandworm").unwrap().enter),
            20
        );
        assert_eq!(
            ticks_from_seconds(catalog.unit_locomotion("larva").unwrap().exit),
            30
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn classify_locomotion_transitions_handles_burrow_visible_noop_and_truncation() {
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

        // Hidden burrow locomotion (`active_vis = Some(3)`, `idle_to_attack_passthrough = true`).
        assert_eq!(
            classify_locomotion_transitions(&motion, Some(&vis), 1, 20, 30, Some(3), true),
            vec![
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 1,
                    to: 21,
                    duration: 20,
                },
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Exit,
                    from: 41,
                    to: 71,
                    duration: 30,
                },
            ]
        );

        // Visible-throughout locomotion (`visibility = None`, `active_vis = None`):
        // distinguishes Enter vs Exit purely from MotionState edges without Visibility::Hide.
        assert_eq!(
            classify_locomotion_transitions(&motion, None, 1, 20, 30, None, true),
            vec![
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 1,
                    to: 21,
                    duration: 20,
                },
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Exit,
                    from: 41,
                    to: 71,
                    duration: 30,
                },
            ]
        );

        // Truncated visible exit after Moving, plus 1-tick truncated Enter when Immediate.
        let visible_truncated_exit = [0_i64, 4, 4, 1, 1, 4, 4, 4];
        assert_eq!(
            classify_locomotion_transitions(&visible_truncated_exit, None, 10, 10, 20, None, false),
            vec![
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 11,
                    to: 13,
                    duration: 2,
                },
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Exit,
                    from: 15,
                    to: 18,
                    duration: 20,
                },
            ]
        );
        let visible_one_tick_enter = [0_i64, 4];
        assert_eq!(
            classify_locomotion_transitions(&visible_one_tick_enter, None, 5, 12, 20, None, false),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 6,
                to: 7,
                duration: 12,
            }]
        );
        assert_eq!(
            classify_locomotion_transitions(&visible_one_tick_enter, None, 5, 12, 20, None, true),
            vec![]
        );

        // Synthetic mid-span truncated emerge starting at index 0 while hidden.
        let truncated_emerge = vec![4; 10];
        let truncated_vis = vec![3; 10];
        assert_eq!(
            classify_locomotion_transitions(
                &truncated_emerge,
                Some(&truncated_vis),
                50,
                20,
                30,
                Some(3),
                true
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Exit,
                from: 50,
                to: 60,
                duration: 30,
            }]
        );

        // Fight-end `exit_fight()` writes a trailing `Idle (0)` tick on `S(ticks)`:
        // 1) surviving unit mid-Enter (`[0, 4..4, 0]`) must emit truncated Enter;
        let fight_end_enter = [0_i64, 4, 4, 4, 4, 4, 4, 0];
        assert_eq!(
            classify_locomotion_transitions(&fight_end_enter, None, 0, 20, 30, None, true),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 1,
                to: 7,
                duration: 20,
            }]
        );
        // 2) newly spawned/reborn unit mid-Enter at fight end (`[4..4, 0]`, start == 0, vis == 0)
        //    must emit Enter (NOT Exit);
        let spawned_fight_end_enter = [4_i64, 4, 4, 4, 4, 0];
        assert_eq!(
            classify_locomotion_transitions(
                &spawned_fight_end_enter,
                None,
                100,
                20,
                30,
                Some(3),
                true
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 100,
                to: 105,
                duration: 20,
            }]
        );
        // 3) surviving unit mid-Exit at fight end (`[..., 1, 4, 4, 4, 0]`) must emit full exit_ticks;
        let fight_end_exit = [0_i64, 4, 4, 1, 4, 4, 4, 0];
        assert_eq!(
            classify_locomotion_transitions(&fight_end_exit, None, 0, 20, 30, None, false),
            vec![
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 1,
                    to: 3,
                    duration: 2,
                },
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Exit,
                    from: 4,
                    to: 7,
                    duration: 30,
                },
            ]
        );
        // 4) cloaked `Stealth (2)` unit at `start == 0` doing 1-tick PassThrough (`[4, 2]`)
        //    must NOT be misclassified as Exit.
        let cloaked_passthrough = [4_i64, 2];
        let cloak_vis = [2_i64, 2];
        assert_eq!(
            classify_locomotion_transitions(
                &cloaked_passthrough,
                Some(&cloak_vis),
                0,
                20,
                30,
                Some(2),
                true
            ),
            vec![]
        );
        // 5) mid-fight cancellation by `MotionStop (3)` or `EnterMotionIdle (0)`:
        //    cancelled Enter emits full `enter_ticks`, cancelled Exit emits full `exit_ticks`.
        let mid_fight_cancelled_enter = [0_i64, 4, 4, 4, 3, 3, 0];
        assert_eq!(
            classify_locomotion_transitions(
                &mid_fight_cancelled_enter,
                None,
                0,
                20,
                30,
                None,
                false
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 1,
                to: 4,
                duration: 20,
            }]
        );
        let mid_fight_cancelled_exit = [1_i64, 4, 4, 4, 3, 3, 0];
        assert_eq!(
            classify_locomotion_transitions(
                &mid_fight_cancelled_exit,
                None,
                0,
                20,
                30,
                None,
                false
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Exit,
                from: 1,
                to: 4,
                duration: 30,
            }]
        );
        // Completed Moving->Idle exit (e.g. conditionally scaled from 20 -> 10 ticks)
        // on a unit without `EnterMotionIdle` must preserve its observed 10-tick duration.
        let mut completed_scaled_idle_exit = vec![1_i64];
        completed_scaled_idle_exit.extend(std::iter::repeat_n(4_i64, 10));
        completed_scaled_idle_exit.extend([0_i64, 0]);
        assert_eq!(
            classify_locomotion_transitions(
                &completed_scaled_idle_exit,
                None,
                0,
                20,
                20,
                None,
                false
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Exit,
                from: 1,
                to: 11,
                duration: 10,
            }]
        );
        // Mid-fight cancellation of Exit by `EnterMotionIdle (0)` (`[1, 4, 4, 0, 0]`)
        // when the cancellation predicate flags it preserves full `exit_ticks`.
        let mid_fight_idle_cancelled_exit = [1_i64, 4, 4, 0, 0];
        let mut cancel_tracker = super::FixedLocomotionTracker {
            enter_ticks: 20,
            exit_ticks: 30,
            cancel_idle_exits: true,
        };
        assert_eq!(
            super::classify_locomotion_transitions_with(
                &mid_fight_idle_cancelled_exit,
                None,
                0,
                None,
                false,
                &mut cancel_tracker,
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Exit,
                from: 1,
                to: 3,
                duration: 30,
            }]
        );
        // 6) interrupted 1-tick Enter starting from `Attacking (2)` must NOT be
        //    dropped as an `Idle -> Attacking` pass-through even when
        //    `idle_to_attack_passthrough` is true (e.g. interrupted by MotionStop
        //    or unit death on tick 1 of Enter).
        let one_tick_attacking_enter_stopped = [2_i64, 4, 3, 3];
        assert_eq!(
            classify_locomotion_transitions(
                &one_tick_attacking_enter_stopped,
                None,
                0,
                20,
                30,
                None,
                true
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 1,
                to: 2,
                duration: 20,
            }]
        );
        let one_tick_attacking_enter_death = [2_i64, 4];
        assert_eq!(
            classify_locomotion_transitions(
                &one_tick_attacking_enter_death,
                None,
                0,
                20,
                30,
                None,
                true
            ),
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 1,
                to: 2,
                duration: 20,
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

    fn test_reference_pack() -> &'static mechcore_modpack::ModPack {
        static PACK: std::sync::OnceLock<mechcore_modpack::ModPack> = std::sync::OnceLock::new();
        PACK.get_or_init(|| {
            let dir =
                std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packs/reference");
            mechcore_modpack::ModPack::load(&dir).expect("reference pack loads")
        })
    }

    fn test_burrow_movement_template() -> mechcore_modpack::behaviors::BehaviorTemplate {
        serde_json::from_str(
            r#"{
                "kind": "movement",
                "params": {
                    "enter": "seconds",
                    "exit": "seconds",
                    "exit_keep": "seconds",
                    "attack_range": "meters"
                },
                "initial": "surface",
                "states": {
                    "surface": {},
                    "burrowing": {
                        "phase": "transitioning",
                        "overlays": [{"type": "lock_agent"}, {"type": "suspend_skills"}],
                        "on_enter": [
                            {"kind": "start_timer", "duration": {"param": "enter"}},
                            {"kind": "emit_event", "event": "burrow_start"}
                        ]
                    },
                    "underground": {
                        "phase": "active",
                        "export_states": ["underground"],
                        "overlays": [
                            {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                            {"type": "visibility", "visibility": "hide"},
                            {"type": "suppress_main_attack"}
                        ]
                    },
                    "emerging_hidden": {
                        "phase": "transitioning",
                        "overlays": [
                            {"type": "lock_agent"},
                            {"type": "suspend_skills"},
                            {"type": "rvo_channel", "channel": {"kind": "subterranean"}},
                            {"type": "visibility", "visibility": "hide"}
                        ],
                        "on_enter": [
                            {"kind": "start_timer", "duration": {"param": "exit"}, "milestone": {"param": "exit_keep"}},
                            {"kind": "emit_event", "event": "emerge_start"}
                        ]
                    },
                    "emerging_visible": {
                        "phase": "transitioning",
                        "overlays": [
                            {"type": "lock_agent"},
                            {"type": "suspend_skills"},
                            {"type": "rvo_channel", "channel": {"kind": "subterranean"}}
                        ]
                    }
                },
                "transitions": [
                    {"from": "surface", "on": "enter_moving", "to": "burrowing"},
                    {"from": "burrowing", "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "burrow_finish"}], "to": "underground"},
                    {"from": "underground", "on": "leave_moving", "to": "emerging_hidden"},
                    {"from": "emerging_hidden", "on": "timer_milestone", "to": "emerging_visible"},
                    {"from": ["emerging_hidden", "emerging_visible"], "on": "timer_complete", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                    {"from": ["emerging_hidden", "emerging_visible"], "on": "death", "actions": [{"kind": "emit_event", "event": "emerge_finish"}], "to": "surface"},
                    {"from": "burrowing", "on": "death", "to": "surface"},
                    {"from": "underground", "on": "fight_exit", "actions": [{"kind": "keep_agent_locked"}], "to": "surface"},
                    {"from": "surface", "on": "idle_to_attack", "mode": "pass_through", "to": "surface"}
                ],
                "exposed_actions": {
                    "scale_transition_time": {"op": "scale_active_timer", "allowed_on_event": "emerge_start"}
                },
                "arrival": {"exit_range": {"param": "attack_range"}, "check_lock_under_waypoint": true},
                "combat": {
                    "idle_touch_radius_multiplier": 10,
                    "reaches_hidden_non_stealth": true,
                    "waypoint_immediate_research": true,
                    "defer_fight_end_drain": true
                }
            }"#,
        )
        .expect("burrow movement template parses")
    }

    struct TestMovementSpec {
        enter: f64,
        exit: f64,
        exit_reveal_at: Option<f64>,
        visibility: Option<mechcore_modpack::pack_rules::LocomotionVisibility>,
        rvo_channel: Option<mechcore_modpack::pack_rules::LocomotionRvoChannel>,
        retain_through_exit: bool,
        pass_through: bool,
        exit_range: Option<f64>,
        enter_start: &'static str,
        enter_finish: &'static str,
        exit_start: &'static str,
        exit_finish: &'static str,
        active_state: &'static str,
        layer_held_state: Option<&'static str>,
        scale_enter_action: Option<&'static str>,
        scale_exit_action: Option<&'static str>,
    }

    impl TestMovementSpec {
        fn new(enter: f64, exit: f64) -> Self {
            Self {
                enter,
                exit,
                exit_reveal_at: None,
                visibility: None,
                rvo_channel: None,
                retain_through_exit: false,
                pass_through: false,
                exit_range: None,
                enter_start: "enter_start",
                enter_finish: "enter_finish",
                exit_start: "exit_start",
                exit_finish: "exit_finish",
                active_state: "active",
                layer_held_state: None,
                scale_enter_action: None,
                scale_exit_action: None,
            }
        }

        #[allow(clippy::too_many_lines)]
        fn build(self) -> mechcore_modpack::pack_rules::UnitLocomotionSpec {
            use mechcore_modpack::{
                MovementActionSpec, MovementArrivalSpec, MovementCombatSpec,
                MovementExposedActionSpec, MovementExposedOp, MovementMachineSpec,
                MovementOverlaySpec, MovementStatePhase, MovementStateSpec, MovementTransitionMode,
                MovementTransitionSpec, MovementTrigger, ParamSlot, behaviors::TransitionFrom,
                pack_rules::UnitLocomotionSpec,
            };
            use std::collections::BTreeMap;

            let mut states = BTreeMap::new();
            states.insert("idle".to_owned(), MovementStateSpec::default());
            states.insert(
                "entering".to_owned(),
                MovementStateSpec {
                    phase: MovementStatePhase::Transitioning,
                    export_states: Vec::new(),
                    overlays: vec![
                        MovementOverlaySpec::LockAgent {},
                        MovementOverlaySpec::SuspendSkills {},
                    ],
                    on_enter: vec![
                        MovementActionSpec::StartTimer {
                            duration: ParamSlot::lit(self.enter),
                            milestone: None,
                        },
                        MovementActionSpec::EmitEvent {
                            event: self.enter_start.to_owned(),
                        },
                    ],
                },
            );

            let mut active_overlays = vec![MovementOverlaySpec::SuppressMainAttack {}];
            if let Some(ch) = &self.rvo_channel {
                active_overlays.push(MovementOverlaySpec::RvoChannel {
                    channel: ch.clone(),
                });
            }
            if let Some(vis) = self.visibility {
                active_overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
            }
            let mut active_exports = vec![self.active_state.to_owned()];
            if let Some(lh) = self.layer_held_state {
                active_exports.push(lh.to_owned());
            }
            states.insert(
                "active".to_owned(),
                MovementStateSpec {
                    phase: MovementStatePhase::Active,
                    export_states: active_exports,
                    overlays: active_overlays,
                    on_enter: Vec::new(),
                },
            );

            let mut exit_base_overlays = vec![
                MovementOverlaySpec::LockAgent {},
                MovementOverlaySpec::SuspendSkills {},
            ];
            let mut exit_exports = Vec::new();
            if self.retain_through_exit {
                if let Some(ch) = &self.rvo_channel {
                    exit_base_overlays.push(MovementOverlaySpec::RvoChannel {
                        channel: ch.clone(),
                    });
                }
                if let Some(lh) = self.layer_held_state {
                    exit_exports.push(lh.to_owned());
                }
            }

            let mut transitions = vec![
                MovementTransitionSpec {
                    from: TransitionFrom::Single("idle".to_owned()),
                    on: MovementTrigger::EnterMoving,
                    mode: MovementTransitionMode::Normal,
                    actions: Vec::new(),
                    to: "entering".to_owned(),
                },
                MovementTransitionSpec {
                    from: TransitionFrom::Single("entering".to_owned()),
                    on: MovementTrigger::TimerComplete,
                    mode: MovementTransitionMode::Normal,
                    actions: vec![MovementActionSpec::EmitEvent {
                        event: self.enter_finish.to_owned(),
                    }],
                    to: "active".to_owned(),
                },
            ];

            if let (Some(vis), Some(reveal)) = (self.visibility, self.exit_reveal_at) {
                let mut exit_hidden_overlays = exit_base_overlays.clone();
                exit_hidden_overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
                states.insert(
                    "exiting_hidden".to_owned(),
                    MovementStateSpec {
                        phase: MovementStatePhase::Transitioning,
                        export_states: exit_exports.clone(),
                        overlays: exit_hidden_overlays,
                        on_enter: vec![
                            MovementActionSpec::StartTimer {
                                duration: ParamSlot::lit(self.exit),
                                milestone: Some(ParamSlot::lit(reveal)),
                            },
                            MovementActionSpec::EmitEvent {
                                event: self.exit_start.to_owned(),
                            },
                        ],
                    },
                );
                states.insert(
                    "exiting_visible".to_owned(),
                    MovementStateSpec {
                        phase: MovementStatePhase::Transitioning,
                        export_states: exit_exports,
                        overlays: exit_base_overlays,
                        on_enter: Vec::new(),
                    },
                );
                transitions.push(MovementTransitionSpec {
                    from: TransitionFrom::Single("active".to_owned()),
                    on: MovementTrigger::LeaveMoving,
                    mode: MovementTransitionMode::Normal,
                    actions: Vec::new(),
                    to: "exiting_hidden".to_owned(),
                });
                transitions.push(MovementTransitionSpec {
                    from: TransitionFrom::Single("exiting_hidden".to_owned()),
                    on: MovementTrigger::TimerMilestone,
                    mode: MovementTransitionMode::Normal,
                    actions: Vec::new(),
                    to: "exiting_visible".to_owned(),
                });
                transitions.push(MovementTransitionSpec {
                    from: TransitionFrom::Many(vec![
                        "exiting_hidden".to_owned(),
                        "exiting_visible".to_owned(),
                    ]),
                    on: MovementTrigger::TimerComplete,
                    mode: MovementTransitionMode::Normal,
                    actions: vec![MovementActionSpec::EmitEvent {
                        event: self.exit_finish.to_owned(),
                    }],
                    to: "idle".to_owned(),
                });
            } else {
                let mut exit_overlays = exit_base_overlays;
                if let Some(vis) = self.visibility {
                    exit_overlays.push(MovementOverlaySpec::Visibility { visibility: vis });
                }
                states.insert(
                    "exiting".to_owned(),
                    MovementStateSpec {
                        phase: MovementStatePhase::Transitioning,
                        export_states: exit_exports,
                        overlays: exit_overlays,
                        on_enter: vec![
                            MovementActionSpec::StartTimer {
                                duration: ParamSlot::lit(self.exit),
                                milestone: None,
                            },
                            MovementActionSpec::EmitEvent {
                                event: self.exit_start.to_owned(),
                            },
                        ],
                    },
                );
                transitions.push(MovementTransitionSpec {
                    from: TransitionFrom::Single("active".to_owned()),
                    on: MovementTrigger::LeaveMoving,
                    mode: MovementTransitionMode::Normal,
                    actions: Vec::new(),
                    to: "exiting".to_owned(),
                });
                transitions.push(MovementTransitionSpec {
                    from: TransitionFrom::Single("exiting".to_owned()),
                    on: MovementTrigger::TimerComplete,
                    mode: MovementTransitionMode::Normal,
                    actions: vec![MovementActionSpec::EmitEvent {
                        event: self.exit_finish.to_owned(),
                    }],
                    to: "idle".to_owned(),
                });
            }

            if self.pass_through {
                transitions.push(MovementTransitionSpec {
                    from: TransitionFrom::Single("idle".to_owned()),
                    on: MovementTrigger::IdleToAttack,
                    mode: MovementTransitionMode::PassThrough,
                    actions: Vec::new(),
                    to: "idle".to_owned(),
                });
            }

            let mut exposed_actions = BTreeMap::new();
            if let Some(act) = self.scale_enter_action {
                exposed_actions.insert(
                    act.to_owned(),
                    MovementExposedActionSpec {
                        op: MovementExposedOp::ScaleActiveTimer,
                        allowed_on_event: self.enter_start.to_owned(),
                    },
                );
            }
            if let Some(act) = self.scale_exit_action {
                exposed_actions.insert(
                    act.to_owned(),
                    MovementExposedActionSpec {
                        op: MovementExposedOp::ScaleActiveTimer,
                        allowed_on_event: self.exit_start.to_owned(),
                    },
                );
            }

            UnitLocomotionSpec::Inline(Box::new(MovementMachineSpec {
                initial: "idle".to_owned(),
                states,
                transitions,
                exposed_actions,
                arrival: MovementArrivalSpec {
                    exit_range: self.exit_range.map(ParamSlot::lit),
                    check_lock_under_waypoint: ParamSlot::lit(false),
                },
                combat: MovementCombatSpec::default(),
            }))
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn locomotion_transition_time_factors_multiply_across_behaviors_and_techs() {
        use super::{LocomotionTransitionKind, Track, UnitSpan, locomotion_for_unit};
        use mechcore_document::CompiledCatalog;
        use mechcore_modpack::behaviors::{
            BehaviorActionSpec, BehaviorEffect, BehaviorEmpPolicy, BehaviorMachineKind,
            BehaviorMachineSpec, BehaviorStartPhase, BehaviorStateSpec, BehaviorTransitionSpec,
            BehaviorTrigger, TransitionFrom,
        };
        use mechcore_modpack::pack_rules::{Effect, TechSpec};
        use std::collections::BTreeMap;
        use std::sync::Arc;

        let mut rules = (*test_reference_pack().rules).clone();
        rules
            .behaviors
            .insert("burrow".to_owned(), test_burrow_movement_template());
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.locomotion = Some(
            serde_json::from_str(
                r#"{"template":"burrow","params":{"enter":1.0,"exit":2.0,"exit_keep":0.5,"attack_range":10.0}}"#,
            )
            .unwrap(),
        );
        let reduce_half = |ev: &str, act: &str| {
            Effect::Behavior(BehaviorEffect::Inline(BehaviorMachineSpec {
                initial: "ready".to_owned(),
                emp_policy: BehaviorEmpPolicy::Suspend,
                start_phase: BehaviorStartPhase::default(),
                states: BTreeMap::from([("ready".to_owned(), BehaviorStateSpec::default())]),
                transitions: vec![BehaviorTransitionSpec {
                    from: TransitionFrom::Single("ready".to_owned()),
                    on: BehaviorTrigger::machine_event(BehaviorMachineKind::Movement, ev),
                    guard: None,
                    actions: vec![BehaviorActionSpec::MachineAction {
                        machine: BehaviorMachineKind::Movement,
                        action: act.to_owned(),
                        params: BTreeMap::from([("rate".to_owned(), (-0.5_f64).into())]),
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
                effects: vec![
                    reduce_half("emerge_start", "scale_transition_time"),
                    reduce_half("emerge_start", "scale_transition_time"),
                ],
            },
        );
        guardian.technologies.insert(
            "fast_emerge_b".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![reduce_half("emerge_start", "scale_transition_time")],
            },
        );

        // Also configure a visible-throughout declarative `transition` unit with
        // custom `enter_start` windup scaling!
        let brawler = rules.units.get_mut("brawler").unwrap();
        let mut jump_spec = TestMovementSpec::new(2.0, 1.0);
        jump_spec.enter_start = "jump_start";
        jump_spec.scale_enter_action = Some("scale_windup");
        brawler.locomotion = Some(jump_spec.build());
        brawler.technologies.insert(
            "quick_jump".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![reduce_half("jump_start", "scale_windup")],
            },
        );
        rules.equipments.insert(
            "jump_booster".to_owned(),
            mechcore_modpack::pack_rules::EquipmentSpec {
                card: None,
                deferred: false,
                filter: None,
                effects: vec![reduce_half("jump_start", "scale_windup")],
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
        let jump_tech = catalog.ids.technology_id("brawler", "quick_jump").unwrap();
        let jump_booster = *catalog.ids.equipments.get("jump_booster").unwrap();

        let make_track = |vals: &[i64]| {
            let mut t = Track::default();
            for &v in vals {
                t.push(v);
            }
            t
        };
        let make_span = |motion_vals: &[i64], vis_vals: Option<&[i64]>| UnitSpan {
            from: 0,
            to: u32::try_from(motion_vals.len() - 1).unwrap(),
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
            motion: make_track(motion_vals),
            move_speed: Track::default(),
            domain: None,
            visibility: vis_vals.map(make_track),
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
        let (loco_a, ug_a) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&[4, 4, 4, 4], Some(&[3, 3, 3, 3]))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(ug_a.unwrap().transitions[0].duration, 10);
        assert_eq!(loco_a.unwrap().transitions[0].duration, 10);

        // Plus third -50% from second tech -> 2.0s * 0.5^3 = 0.25s = 5 ticks.
        layout.blue.techs.push(tech_b);
        let (loco_ab, ug_ab) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&[4, 4, 4, 4], Some(&[3, 3, 3, 3]))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(ug_ab.unwrap().transitions[0].duration, 5);
        assert_eq!(loco_ab.unwrap().transitions[0].duration, 5);

        // Under EMP at transition start (`tr_from = 0`), `Suspend` scaling techs do
        // not execute -> truncated emerge falls back to unscaled 2.0s = 40 ticks!
        let (loco_emp, ug_emp) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&[4, 4, 4, 4], Some(&[3, 3, 3, 3]))],
            &[TickSpan { from: 0, to: 10 }],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(ug_emp.unwrap().transitions[0].duration, 40);
        assert_eq!(loco_emp.unwrap().transitions[0].duration, 40);

        // Visible declarative transition unit: 2.0s * 0.5 = 1.0s = 20 ticks enter windup,
        // `underground` stays None because it is not a burrow preset.
        layout.blue.techs = vec![jump_tech];
        let (jump_loco, jump_ug) = locomotion_for_unit(
            &catalog,
            "brawler",
            0,
            &[make_span(&[0, 4, 4, 4], None)],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert!(jump_ug.is_none());
        let jump_tr = &jump_loco.unwrap().transitions[0];
        assert_eq!(jump_tr.kind, LocomotionTransitionKind::Enter);
        assert_eq!(jump_tr.from, 1);
        assert_eq!(jump_tr.to, 4);
        assert_eq!(jump_tr.duration, 20);

        // Same visible transition starting under EMP (`tr_from = 1` inside `[0, 5]`):
        // `Suspend` windup scaling tech is suppressed -> unscaled 2.0s = 40 ticks!
        let (jump_emp_loco, _) = locomotion_for_unit(
            &catalog,
            "brawler",
            0,
            &[make_span(&[0, 4, 4, 4], None)],
            &[TickSpan { from: 0, to: 5 }],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(jump_emp_loco.unwrap().transitions[0].duration, 40);

        // Equipment-provided scaling applies ONLY to equipped units and stays active
        // even under EMP (tech suspended -> 2.0s * 0.5 = 20 ticks; without EMP -> 10 ticks).
        let (jump_equip_loco, _) = locomotion_for_unit(
            &catalog,
            "brawler",
            0,
            &[make_span(&[0, 4, 4, 4], None)],
            &[],
            &[jump_booster],
            &[],
            Some(&layout),
        );
        assert_eq!(jump_equip_loco.unwrap().transitions[0].duration, 10);
        let (jump_equip_emp_loco, _) = locomotion_for_unit(
            &catalog,
            "brawler",
            0,
            &[make_span(&[0, 4, 4, 4], None)],
            &[TickSpan { from: 0, to: 5 }],
            &[jump_booster],
            &[],
            Some(&layout),
        );
        assert_eq!(jump_equip_emp_loco.unwrap().transitions[0].duration, 20);

        // Non-tick-aligned durations round UP under kernel completion semantics:
        // 0.11s requires 3 ticks (`0.15s >= 0.11s`), NOT nearest-tick 2 (`0.10s < 0.11s`).
        assert_eq!(
            super::locomotion_completion_ticks(super::locomotion_seconds_to_q32(0.11)),
            3
        );
        assert_eq!(
            super::locomotion_completion_ticks(super::locomotion_seconds_to_q32(0.10)),
            2
        );
        assert_eq!(
            super::locomotion_completion_ticks(super::locomotion_seconds_to_q32(0.0505)),
            2
        );
        assert_eq!(
            super::locomotion_completion_ticks(super::locomotion_seconds_to_q32(0.0)),
            1
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn timeline_projects_visible_declarative_locomotion_and_burrow_end_to_end() {
        use super::{LocomotionTransitionKind, TimelineBuilder, UndergroundTransitionKind};
        use crate::{MechEngine, SimulationOptions};
        use std::sync::atomic::AtomicBool;

        let mut pack = test_reference_pack().clone();
        let rules = std::sync::Arc::make_mut(&mut pack.rules);

        // 1. Configure `brawler` as a visible-throughout custom transition unit
        //    with enter windup scaling (-50%: 1.0s -> 0.5s = 10 ticks).
        let brawler = rules.units.get_mut("brawler").unwrap();
        brawler.has_body = true;
        let mut glide_spec = TestMovementSpec::new(1.0, 0.5);
        glide_spec.rvo_channel = Some(
            mechcore_modpack::pack_rules::LocomotionRvoChannel::Isolated {
                channel: "glide".to_owned(),
            },
        );
        glide_spec.exit_range = Some(20.0);
        glide_spec.enter_start = "glide_start";
        glide_spec.scale_enter_action = Some("scale_glide_windup");
        brawler.locomotion = Some(glide_spec.build());
        brawler.technologies.insert(
            "swift_glide".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "ready",
                        "states": {"ready": {}},
                        "transitions": [{
                            "from": "ready",
                            "on": {"machine": "movement", "event": "glide_start"},
                            "actions": [{
                                "kind": "machine_action",
                                "machine": "movement",
                                "action": "scale_glide_windup",
                                "params": {"rate": -0.5}
                            }],
                            "to": "ready"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );

        // 2. Configure `guardian` with a subterranean movement template.
        rules
            .behaviors
            .insert("burrow".to_owned(), test_burrow_movement_template());
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.has_body = true;
        guardian.locomotion = Some(
            serde_json::from_str(
                r#"{"template": "burrow", "params": {"enter": 0.5, "exit": 0.5, "exit_keep": 0.25, "attack_range": 20}}"#,
            )
            .unwrap(),
        );

        let manifest_json = serde_json::to_string(&pack.manifest).unwrap();
        let rules_json = serde_json::to_string(pack.rules.as_ref()).unwrap();
        let engine = MechEngine::from_pack_json(Some(&manifest_json), &rules_json, None)
            .expect("engine builds");

        let layout_yaml = br"
kind: layout
seed: 7
round: 1
blue:
  techs:
    brawler: [swift_glide]
  units:
  - {name: brawler, index: 0, position: {x: 5, y: -125}}
red:
  units:
  - {name: guardian, index: 0, position: {x: 0, y: -120}}
";
        let layout = engine.parse_layout(layout_yaml).unwrap();
        let mut warnings = Vec::new();
        let cancel = AtomicBool::new(false);
        let streamed = mechcore_simulation::simulate_into_pipelined(
            engine.simulation_catalog(),
            &layout,
            &SimulationOptions::default().with_cancel(&cancel),
            TimelineBuilder::new(engine.catalog()).with_warnings(&mut warnings),
        )
        .unwrap();
        let timeline = streamed.output.expect("timeline built");

        // Visible-throughout custom locomotion unit (`brawler`):
        // - `underground` is None (not subterranean),
        // - `spans[0].visibility` is None (stays Visibility::Normal throughout!),
        // - `locomotion` still accurately classifies Enter (10 ticks scaled!) and Exit (10 ticks)!
        let brawler_unit = timeline
            .units
            .iter()
            .find(|u| u.kind == "brawler")
            .expect("brawler present");
        assert!(
            brawler_unit.underground.is_none(),
            "visible custom transition unit must not emit underground field"
        );
        assert!(
            brawler_unit.spans[0].visibility.is_none(),
            "visible custom transition unit must remain Visibility::Normal throughout"
        );
        let brawler_loco = brawler_unit
            .locomotion
            .as_ref()
            .expect("brawler locomotion projected");
        assert!(
            brawler_loco
                .transitions
                .iter()
                .any(|t| t.kind == LocomotionTransitionKind::Enter && t.duration == 10),
            "expected 10-tick scaled Enter transition, got {:?}",
            brawler_loco.transitions
        );
        assert!(
            brawler_loco
                .transitions
                .iter()
                .any(|t| t.kind == LocomotionTransitionKind::Exit && t.duration == 10),
            "expected 10-tick Exit transition, got {:?}",
            brawler_loco.transitions
        );

        // Subterranean movement template unit (`guardian`):
        // - emits BOTH `locomotion` (`enter`/`exit`) AND `underground` (`burrow`/`emerge`) in lockstep.
        let guardian_unit = timeline
            .units
            .iter()
            .find(|u| u.kind == "guardian")
            .expect("guardian present");
        let guardian_loco = guardian_unit
            .locomotion
            .as_ref()
            .expect("guardian locomotion projected");
        let guardian_ug = guardian_unit
            .underground
            .as_ref()
            .expect("guardian underground projected");
        assert_eq!(
            guardian_loco.transitions.len(),
            guardian_ug.transitions.len()
        );
        assert!(
            guardian_ug
                .transitions
                .iter()
                .any(|t| t.kind == UndergroundTransitionKind::Burrow),
            "expected Burrow transition, got {:?}",
            guardian_ug.transitions
        );
        assert!(
            guardian_ug
                .transitions
                .iter()
                .any(|t| t.kind == UndergroundTransitionKind::Emerge),
            "expected Emerge transition, got {:?}",
            guardian_ug.transitions
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn locomotion_for_unit_preserves_conditional_idle_exit_despite_unrelated_enter_motion_idle() {
        use super::{PreemptiveSpan, Track, UnitSpan, locomotion_for_unit};
        use mechcore_document::CompiledCatalog;
        use mechcore_modpack::pack_rules::{LocomotionVisibility, TechSpec};
        use std::sync::Arc;

        let mut rules = (*test_reference_pack().rules).clone();

        // 1. Burrow-style hidden unit (`guardian`: exit 1.5s = 30 ticks, reveal 1.0s = 20 ticks)
        //    with BOTH a runtime-unobservable conditional -50% exit scale (`has_lock_target`
        //    -> 15 ticks / reveal 10) AND an unrelated tech containing `enter_motion_idle`.
        let conditional_exit_scale = |event: &str, action: &str| {
            serde_json::from_value(serde_json::json!({
                "type": "behavior",
                "initial": "ready",
                "states": { "ready": {} },
                "transitions": [{
                    "from": "ready",
                    "on": { "machine": "movement", "event": event },
                    "guard": { "kind": "has_lock_target" },
                    "actions": [
                        {
                            "kind": "machine_action",
                            "machine": "movement",
                            "action": action,
                            "params": { "rate": -0.5 }
                        }
                    ],
                    "to": "ready"
                }]
            }))
            .expect("conditional scale effect")
        };
        let unrelated_idle_action = serde_json::from_value(serde_json::json!({
            "type": "behavior",
            "initial": "ready",
            "states": { "ready": {} },
            "transitions": [{
                "from": "ready",
                "on": "on_timer_fired",
                "actions": [{ "kind": "enter_motion_idle" }],
                "to": "ready"
            }]
        }))
        .expect("unrelated idle effect");

        rules
            .behaviors
            .insert("burrow".to_owned(), test_burrow_movement_template());
        let guardian = rules.units.get_mut("guardian").unwrap();
        guardian.locomotion = Some(
            serde_json::from_str(
                r#"{"template":"burrow","params":{"enter":1.0,"exit":1.5,"exit_keep":1.0,"attack_range":30.0}}"#,
            )
            .unwrap(),
        );
        guardian.technologies.insert(
            "strike_cond".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![conditional_exit_scale(
                    "emerge_start",
                    "scale_transition_time",
                )],
            },
        );
        guardian.technologies.insert(
            "unrelated_idle".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![unrelated_idle_action],
            },
        );

        // 2. Visible-throughout unit (`brawler`: exit 1.5s = 30 ticks, no visibility)
        //    with BOTH a conditional -50% exit scale AND a permanent-preemption
        //    `enter_motion_idle` behavior.
        let brawler = rules.units.get_mut("brawler").unwrap();
        let mut vis_spec = TestMovementSpec::new(1.0, 1.5);
        vis_spec.visibility = None;
        vis_spec.exit_start = "land_start";
        vis_spec.scale_exit_action = Some("scale_land");
        brawler.locomotion = Some(vis_spec.build());
        brawler.technologies.insert(
            "fast_land_cond".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![conditional_exit_scale("land_start", "scale_land")],
            },
        );
        brawler.technologies.insert(
            "preempt_idle".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "initial": "ready",
                        "states": { "ready": {}, "active": {} },
                        "transitions": [{
                            "from": "ready",
                            "on": "on_preemptive_check",
                            "actions": [
                                { "kind": "try_preempt", "slot": "main", "mode": "permanent" },
                                { "kind": "enter_motion_idle" }
                            ],
                            "to": "active"
                        }]
                    }))
                    .expect("preempt idle effect"),
                ],
            },
        );
        // Also verify hidden unit with exit_reveal_at: 0 reveals immediately (`vis(start) == 0`).
        let mut zero_rev_spec = TestMovementSpec::new(1.0, 1.5);
        zero_rev_spec.visibility = Some(LocomotionVisibility::Hide);
        zero_rev_spec.exit_reveal_at = Some(0.0);
        rules.units.get_mut("sniper").unwrap().locomotion = Some(zero_rev_spec.build());

        let catalog =
            Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).expect("compiles"));
        let g_strike = catalog
            .ids
            .technology_id("guardian", "strike_cond")
            .unwrap();
        let g_idle = catalog
            .ids
            .technology_id("guardian", "unrelated_idle")
            .unwrap();
        let b_cond = catalog
            .ids
            .technology_id("brawler", "fast_land_cond")
            .unwrap();
        let b_preempt = catalog
            .ids
            .technology_id("brawler", "preempt_idle")
            .unwrap();

        let make_track = |vals: &[i64]| {
            let mut t = Track::default();
            for &v in vals {
                t.push(v);
            }
            t
        };
        let make_span = |motion_vals: &[i64], vis_vals: Option<&[i64]>| UnitSpan {
            from: 0,
            to: u32::try_from(motion_vals.len() - 1).unwrap(),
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
            motion: make_track(motion_vals),
            move_speed: Track::default(),
            domain: None,
            visibility: vis_vals.map(make_track),
            active: None,
            targetable: None,
            siege_elapsed: None,
        };

        let mut layout = catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\n",
            )
            .expect("parse test layout");
        layout.blue.techs = vec![g_strike, g_idle];
        layout.red.techs = vec![b_cond, b_preempt];

        // Case 1: Completed conditionally scaled Moving->Idle exit on guardian
        // (15 ticks, revealed at tick 10 -> last 5 transition ticks have vis=0).
        // Unrelated `enter_motion_idle` did NOT cancel it -> duration MUST stay 15!
        let mut completed_15_motion = vec![1_i64];
        completed_15_motion.extend(std::iter::repeat_n(4_i64, 15));
        completed_15_motion.extend([0_i64, 0]);
        let mut completed_15_vis = vec![3_i64];
        completed_15_vis.extend(std::iter::repeat_n(3_i64, 10));
        completed_15_vis.extend(std::iter::repeat_n(0_i64, 5));
        completed_15_vis.extend([0_i64, 0]);
        let (loco, ug) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&completed_15_motion, Some(&completed_15_vis))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(loco.unwrap().transitions[0].duration, 15);
        assert_eq!(ug.unwrap().transitions[0].duration, 15);

        // Case 2: Actual mid-fight cancellation at tick 4 (impossible completed duration)
        // -> duration MUST expand to full unscaled 30 ticks!
        let cancelled_4_motion = [1_i64, 4, 4, 4, 4, 0, 0];
        let cancelled_4_vis = [3_i64, 3, 3, 3, 3, 0, 0];
        let (loco_c4, _) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&cancelled_4_motion, Some(&cancelled_4_vis))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(loco_c4.unwrap().transitions[0].duration, 30);

        // Case 3: Unscaled exit cancelled on exact tick 15 BEFORE reveal (still Hide on
        // tick 15, abruptly dropping to Normal at tick 16, whereas a completed 15-tick
        // scaled exit would have revealed at tick 10) -> detected as cancelled -> 30 ticks!
        let mut pre_reveal_cancel_vis = vec![3_i64];
        pre_reveal_cancel_vis.extend(std::iter::repeat_n(3_i64, 15));
        pre_reveal_cancel_vis.extend([0_i64, 0]);
        let (loco_pre_rev, _) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(
                &completed_15_motion,
                Some(&pre_reveal_cancel_vis),
            )],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(loco_pre_rev.unwrap().transitions[0].duration, 30);

        // Case 4: Visible-throughout unit completing a conditional 15-tick Moving->Idle
        // exit with NO preemption edge at `tr_to = 16` -> preserves 15 ticks!
        let (b_completed, _) = locomotion_for_unit(
            &catalog,
            "brawler",
            1,
            &[make_span(&completed_15_motion, None)],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(b_completed.unwrap().transitions[0].duration, 15);

        // Case 5: Same visible-throughout unit when permanent preemption actually fires
        // `enter_motion_idle` on exact tick `tr_to = 16` -> detected as cancelled -> 30 ticks!
        let (b_preempted, _) = locomotion_for_unit(
            &catalog,
            "brawler",
            1,
            &[make_span(&completed_15_motion, None)],
            &[],
            &[],
            &[PreemptiveSpan {
                slot: 0,
                skill_key: "main".to_owned(),
                from: 16,
                to: 30,
                duration_ticks: 0,
                ready_tick: Some(16),
            }],
            Some(&layout),
        );
        assert_eq!(b_preempted.unwrap().transitions[0].duration, 30);

        // Case 6: Conditionally scaled 30 -> 15 tick exit (reveal at tick 10) interrupted
        // at tick 12 (by death, fight-end, MotionStop, or EnterMotionIdle):
        // the recorded reveal edge at offset 10 uniquely identifies the 15-tick outcome!
        let mut interrupted_12_vis = vec![3_i64];
        interrupted_12_vis.extend(std::iter::repeat_n(3_i64, 10));
        interrupted_12_vis.extend(std::iter::repeat_n(0_i64, 2));

        // 6a. Death truncation (span ends after 12 transition ticks) — even WITHOUT
        //     any `enter_motion_idle` tech on the unit!
        layout.blue.techs = vec![g_strike];
        let mut death_12_motion = vec![1_i64];
        death_12_motion.extend(std::iter::repeat_n(4_i64, 12));
        let (g_death_12, g_death_12_ug) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&death_12_motion, Some(&interrupted_12_vis))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(g_death_12.unwrap().transitions[0].duration, 15);
        assert_eq!(g_death_12_ug.unwrap().transitions[0].duration, 15);

        // 6b. Mid-fight cancellation by MotionStop (3) at tick 12 after reveal at tick 10.
        let mut stop_12_motion = death_12_motion.clone();
        stop_12_motion.extend([3_i64, 3]);
        let mut stop_12_vis = interrupted_12_vis.clone();
        stop_12_vis.extend([0_i64, 0]);
        let (g_stop_12, _) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&stop_12_motion, Some(&stop_12_vis))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(g_stop_12.unwrap().transitions[0].duration, 15);

        // 6c. Mid-fight cancellation by EnterMotionIdle (0) at tick 12 after reveal at tick 10.
        layout.blue.techs = vec![g_strike, g_idle];
        let mut idle_12_motion = death_12_motion.clone();
        idle_12_motion.extend([0_i64, 0]);
        let (g_idle_12, _) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&idle_12_motion, Some(&stop_12_vis))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(g_idle_12.unwrap().transitions[0].duration, 15);

        // 6d. Unscaled 30-tick exit interrupted at tick 24 after revealing at tick 20
        //     uniquely identifies the 30-tick outcome.
        let mut death_24_motion = vec![1_i64];
        death_24_motion.extend(std::iter::repeat_n(4_i64, 24));
        let mut death_24_vis = vec![3_i64];
        death_24_vis.extend(std::iter::repeat_n(3_i64, 20));
        death_24_vis.extend(std::iter::repeat_n(0_i64, 4));
        let (g_death_24, _) = locomotion_for_unit(
            &catalog,
            "guardian",
            0,
            &[make_span(&death_24_motion, Some(&death_24_vis))],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(g_death_24.unwrap().transitions[0].duration, 30);

        // Case 7: Deterministic state-tracked conditional Enter scaling
        // (`initial: ready -> spent` and `counter < 1` on `enter_start`):
        // interrupted 1st Enter preserves scaled 10-tick duration; 2nd Enter
        // uses unscaled 20-tick duration; EMP deferral keeps `ready` until EMP clears.
        let mut enter_rules = (*test_reference_pack().rules).clone();
        let sniper = enter_rules.units.get_mut("sniper").unwrap();
        let mut enter_spec = TestMovementSpec::new(1.0, 1.0);
        enter_spec.enter_start = "windup_start";
        enter_spec.enter_finish = "windup_finish";
        enter_spec.exit_start = "land_start";
        enter_spec.exit_finish = "land_finish";
        enter_spec.scale_enter_action = Some("scale_windup");
        enter_spec.scale_exit_action = Some("scale_land");
        sniper.locomotion = Some(enter_spec.build());
        sniper.technologies.insert(
            "finish_resets_scale".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "initial": "ready",
                        "states": { "ready": {}, "spent": {} },
                        "transitions": [
                            {
                                "from": "ready",
                                "on": { "machine": "movement", "event": "windup_start" },
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_windup",
                                    "params": { "rate": -0.5 }
                                }],
                                "to": "spent"
                            },
                            {
                                "from": "spent",
                                "on": { "machine": "movement", "event": "windup_finish" },
                                "to": "ready"
                            },
                            {
                                "from": "ready",
                                "on": { "machine": "movement", "event": "land_start" },
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": { "rate": -0.5 }
                                }],
                                "to": "spent"
                            },
                            {
                                "from": "spent",
                                "on": { "machine": "movement", "event": "land_finish" },
                                "to": "ready"
                            }
                        ]
                    }))
                    .expect("finish resets scale"),
                ],
            },
        );
        sniper.technologies.insert(
            "initial_emp_hook_scale".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "initial": "ready",
                        "emp_policy": "explicit",
                        "states": { "ready": {}, "emp_boosted": {} },
                        "transitions": [
                            {
                                "from": "ready",
                                "on": "on_emp_disabled",
                                "to": "emp_boosted"
                            },
                            {
                                "from": "emp_boosted",
                                "on": { "machine": "movement", "event": "windup_start" },
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_windup",
                                    "params": { "rate": -0.5 }
                                }],
                                "to": "emp_boosted"
                            }
                        ]
                    }))
                    .expect("initial emp hook scale"),
                ],
            },
        );
        sniper.technologies.insert(
            "oneshot_state_enter".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "initial": "ready",
                        "states": { "ready": {}, "spent": {} },
                        "transitions": [{
                            "from": "ready",
                            "on": { "machine": "movement", "event": "windup_start" },
                            "actions": [{
                                "kind": "machine_action",
                                "machine": "movement",
                                "action": "scale_windup",
                                "params": { "rate": -0.5 }
                            }],
                            "to": "spent"
                        }]
                    }))
                    .expect("oneshot state enter"),
                ],
            },
        );
        sniper.technologies.insert(
            "oneshot_counter_enter".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "initial": "ready",
                        "states": { "ready": {} },
                        "transitions": [{
                            "from": "ready",
                            "on": { "machine": "movement", "event": "windup_start" },
                            "guard": { "kind": "counter", "op": "lt", "value": 1 },
                            "actions": [
                                {
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_windup",
                                    "params": { "rate": -0.5 }
                                },
                                { "kind": "add_counter", "by": 1 }
                            ],
                            "to": "ready"
                        }]
                    }))
                    .expect("oneshot counter enter"),
                ],
            },
        );
        let enter_catalog =
            Arc::new(CompiledCatalog::from_rules(Arc::new(enter_rules), None).expect("compiles"));
        let state_tech = enter_catalog
            .ids
            .technology_id("sniper", "oneshot_state_enter")
            .unwrap();
        let counter_tech = enter_catalog
            .ids
            .technology_id("sniper", "oneshot_counter_enter")
            .unwrap();
        let mut enter_layout = enter_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse enter layout");
        // Two interrupted 5-tick Enters separated by Stopped (3) and Idle (0):
        // Enter 1 at [1, 6), Enter 2 at [9, 14).
        let two_interrupted_enters = [0_i64, 4, 4, 4, 4, 4, 3, 3, 0, 4, 4, 4, 4, 4, 3, 3];

        // 7a. `ready -> spent` one-shot: 1st Enter = 10 ticks, 2nd Enter = 20 ticks.
        enter_layout.blue.techs = vec![state_tech];
        let (s_state, _) = locomotion_for_unit(
            &enter_catalog,
            "sniper",
            0,
            &[make_span(&two_interrupted_enters, None)],
            &[],
            &[],
            &[],
            Some(&enter_layout),
        );
        let s_state_trs = s_state.unwrap().transitions;
        assert_eq!(s_state_trs.len(), 2);
        assert_eq!(s_state_trs[0].duration, 10);
        assert_eq!(s_state_trs[1].duration, 20);

        // 7b. EMP suspends 1st Enter (stays in `ready`, duration = 20), then 2nd Enter
        //     after EMP clears consumes `ready -> spent` (duration = 10)!
        let (s_emp, _) = locomotion_for_unit(
            &enter_catalog,
            "sniper",
            0,
            &[make_span(&two_interrupted_enters, None)],
            &[TickSpan { from: 0, to: 7 }],
            &[],
            &[],
            Some(&enter_layout),
        );
        let s_emp_trs = s_emp.unwrap().transitions;
        assert_eq!(s_emp_trs.len(), 2);
        assert_eq!(s_emp_trs[0].duration, 20);
        assert_eq!(s_emp_trs[1].duration, 10);

        // 7c. Counter-gated `counter < 1` one-shot: 1st Enter = 10 ticks, 2nd = 20 ticks.
        enter_layout.blue.techs = vec![counter_tech];
        let (s_counter, _) = locomotion_for_unit(
            &enter_catalog,
            "sniper",
            0,
            &[make_span(&two_interrupted_enters, None)],
            &[],
            &[],
            &[],
            Some(&enter_layout),
        );
        let s_counter_trs = s_counter.unwrap().transitions;
        assert_eq!(s_counter_trs.len(), 2);
        assert_eq!(s_counter_trs[0].duration, 10);
        assert_eq!(s_counter_trs[1].duration, 20);

        // 7d. Completion-time `motion_stop` inside `enter_finish` / `exit_finish`:
        //     full 10-tick Enter followed by Stopped (3) MUST replay `windup_finish`
        //     (`spent -> ready`), so a subsequent interrupted 5-tick Enter still gets
        //     the 10-tick scaled duration (and identically for full 10-tick Exit -> Stopped).
        let finish_reset_tech = enter_catalog
            .ids
            .technology_id("sniper", "finish_resets_scale")
            .unwrap();
        enter_layout.blue.techs = vec![finish_reset_tech];
        let mut completed_enter_stop_then_interrupted = vec![0_i64];
        completed_enter_stop_then_interrupted.extend(std::iter::repeat_n(4_i64, 10));
        completed_enter_stop_then_interrupted.extend([3_i64, 3, 0]);
        completed_enter_stop_then_interrupted.extend(std::iter::repeat_n(4_i64, 5));
        completed_enter_stop_then_interrupted.extend([3_i64, 3]);
        let (s_enter_fin, _) = locomotion_for_unit(
            &enter_catalog,
            "sniper",
            0,
            &[make_span(&completed_enter_stop_then_interrupted, None)],
            &[],
            &[],
            &[],
            Some(&enter_layout),
        );
        let s_enter_fin_trs = s_enter_fin.unwrap().transitions;
        assert_eq!(s_enter_fin_trs.len(), 2);
        assert_eq!(s_enter_fin_trs[0].duration, 10);
        assert_eq!(
            s_enter_fin_trs[1].duration, 10,
            "completion-time Stopped after full Enter must replay enter_finish (`spent -> ready`)"
        );

        let mut completed_exit_stop_then_interrupted = vec![1_i64];
        completed_exit_stop_then_interrupted.extend(std::iter::repeat_n(4_i64, 10));
        completed_exit_stop_then_interrupted.extend([3_i64, 3, 1]);
        completed_exit_stop_then_interrupted.extend(std::iter::repeat_n(4_i64, 5));
        completed_exit_stop_then_interrupted.extend([3_i64, 3]);
        let (s_exit_fin, _) = locomotion_for_unit(
            &enter_catalog,
            "sniper",
            0,
            &[make_span(&completed_exit_stop_then_interrupted, None)],
            &[],
            &[],
            &[],
            Some(&enter_layout),
        );
        let s_exit_fin_trs = s_exit_fin.unwrap().transitions;
        assert_eq!(s_exit_fin_trs.len(), 2);
        assert_eq!(s_exit_fin_trs[0].duration, 10);
        assert_eq!(
            s_exit_fin_trs[1].duration, 10,
            "completion-time Stopped after full Exit must replay exit_finish (`spent -> ready`)"
        );

        // 7e. Explicit-EMP behavior starting its span already under EMP must
        //     dispatch `on_emp_disabled` during reset (`ready -> emp_boosted`),
        //     so a truncated 5-tick Enter at tick 1 projects scaled duration 10!
        let initial_emp_tech = enter_catalog
            .ids
            .technology_id("sniper", "initial_emp_hook_scale")
            .unwrap();
        enter_layout.blue.techs = vec![initial_emp_tech];
        let initial_emp_enter = [0_i64, 4, 4, 4, 4, 4, 3, 3];
        let (s_init_emp, _) = locomotion_for_unit(
            &enter_catalog,
            "sniper",
            0,
            &[make_span(&initial_emp_enter, None)],
            &[TickSpan { from: 0, to: 10 }],
            &[],
            &[],
            Some(&enter_layout),
        );
        assert_eq!(
            s_init_emp.unwrap().transitions[0].duration,
            10,
            "span starting under EMP must dispatch initial on_emp_disabled for explicit behaviors"
        );

        // 7f. Movement-state `in_state` guard (`layer_held_state` on `exit_start`):
        //     on a visible `through_exit` unit (`rvo_channel` configured), `layer_held`
        //     is true at `exit_start` -> interrupted 4-tick exit resolves to scaled 10 ticks;
        //     on an `active_only` unit, `layer_held` is false at `exit_start` -> 20 ticks!
        for (retain_through_exit, expected_exit_ticks) in [(true, 10_u32), (false, 20_u32)] {
            let mut st_rules = (*test_reference_pack().rules).clone();
            let st_sniper = st_rules.units.get_mut("sniper").unwrap();
            let mut st_spec = TestMovementSpec::new(1.0, 1.0);
            st_spec.rvo_channel = Some(mechcore_modpack::pack_rules::LocomotionRvoChannel::Air {});
            st_spec.retain_through_exit = retain_through_exit;
            st_spec.exit_start = "land_start";
            st_spec.layer_held_state = Some("layer_held");
            st_spec.scale_exit_action = Some("scale_land");
            st_sniper.locomotion = Some(st_spec.build());
            st_sniper.technologies.insert(
                "layer_guarded_exit".to_owned(),
                TechSpec {
                    supply: 100,
                    emp_immune: false,
                    deferred: false,
                    init_order: None,
                    effects: vec![
                        serde_json::from_value(serde_json::json!({
                            "type": "behavior",
                            "initial": "ready",
                            "states": { "ready": {} },
                            "transitions": [{
                                "from": "ready",
                                "on": { "machine": "movement", "event": "land_start" },
                                "guard": {
                                    "kind": "in_state",
                                    "machine": "movement",
                                    "state": "layer_held"
                                },
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": { "rate": -0.5 }
                                }],
                                "to": "ready"
                            }]
                        }))
                        .expect("layer guarded exit"),
                    ],
                },
            );
            let st_catalog =
                Arc::new(CompiledCatalog::from_rules(Arc::new(st_rules), None).expect("compiles"));
            let st_tech = st_catalog
                .ids
                .technology_id("sniper", "layer_guarded_exit")
                .unwrap();
            let mut st_layout = st_catalog
                .parse_layout_yaml(
                    b"kind: layout\nround: 1\nblue:\n  units: [{name: sniper, index: 0, position: {x: 0, y: -50}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
                )
                .expect("parse st layout");
            st_layout.blue.techs = vec![st_tech];
            // Visible unit dies midway through Exit (`[1, 4, 4, 4, 4]`, no reveal milestone).
            let interrupted_vis_exit = [1_i64, 4, 4, 4, 4];
            let (st_loco, _) = locomotion_for_unit(
                &st_catalog,
                "sniper",
                0,
                &[make_span(&interrupted_vis_exit, None)],
                &[],
                &[],
                &[],
                Some(&st_layout),
            );
            assert_eq!(
                st_loco.unwrap().transitions[0].duration,
                expected_exit_ticks,
                "layer_held guard at exit_start must match retain_through_exit={retain_through_exit:?}"
            );
        }
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn span_locomotion_tracker_mirrors_specialist_duplicate_equipment_template_supersession_and_pre_motion_emp()
     {
        use super::{
            CompiledCatalog, ObjectKind, ObjectRef, TickSpan, TimelineEvent, TimelineEventPayload,
            Track, UnitSpan, locomotion_for_unit_with_events,
        };
        use mechcore_modpack::pack_rules::{EquipmentSpec, SpecialistSpec, TechSpec};
        use std::sync::Arc;

        let make_span = |from: u32, motion: &[i64]| UnitSpan {
            from,
            to: from + u32::try_from(motion.len()).unwrap() - 1,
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
            motion: {
                let mut t = Track::default();
                for &v in motion {
                    t.push(v);
                }
                t
            },
            move_speed: Track::default(),
            domain: None,
            visibility: None,
            active: None,
            targetable: None,
            siege_elapsed: None,
        };

        let mut rules = (*test_reference_pack().rules).clone();
        // Register a shared behavior template (`scale_half`) scaling enter by -50%,
        // plus an EMP buff so `catalog.emp_buff_ids()` is populated.
        rules.behaviors.insert(
            "scale_half_tpl".to_owned(),
            serde_json::from_value(serde_json::json!({
                "initial": "ready",
                "states": { "ready": {} },
                "transitions": [{
                    "from": "ready",
                    "on": { "machine": "movement", "event": "leap_start" },
                    "actions": [{
                        "kind": "machine_action",
                        "machine": "movement",
                        "action": "scale_leap",
                        "params": { "rate": -0.5 }
                    }],
                    "to": "ready"
                }]
            }))
            .expect("template behavior"),
        );

        let brawler = rules.units.get_mut("brawler").unwrap();
        let mut loco = TestMovementSpec::new(4.0, 2.0); // base enter = 80 ticks
        loco.enter_start = "leap_start";
        loco.scale_enter_action = Some("scale_leap");
        brawler.locomotion = Some(loco.build());
        brawler.technologies.insert(
            "tpl_leap_tech".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "template": "scale_half_tpl"
                    }))
                    .unwrap(),
                ],
            },
        );
        brawler.technologies.insert(
            "emp_hit_tech".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "buff_trigger",
                        "trigger": "on_hit",
                        "target": "enemies",
                        "buff": {
                            "slug": "test_emp_debuff",
                            "duration": 5.0,
                            "debuff": true,
                            "disable_technology": true
                        }
                    }))
                    .unwrap(),
                ],
            },
        );
        rules.equipments.insert(
            "tpl_leap_equip".to_owned(),
            EquipmentSpec {
                card: None,
                filter: None,
                deferred: false,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "template": "scale_half_tpl"
                    }))
                    .unwrap(),
                ],
            },
        );
        rules.specialists.insert(
            "leap_specialist".to_owned(),
            SpecialistSpec {
                opening_core_hp: None,
                card: None,
                economy: None,
                filter: Some(
                    serde_json::from_value(serde_json::json!({ "units": ["brawler"] })).unwrap(),
                ),
                deferred: false,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "template": "scale_half_tpl"
                    }))
                    .unwrap(),
                ],
            },
        );

        let catalog =
            Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).expect("compiles"));
        let tech_id = catalog
            .ids
            .technology_id("brawler", "tpl_leap_tech")
            .unwrap();
        let equip_id = *catalog.ids.equipments.get("tpl_leap_equip").unwrap();
        let spec_id = *catalog.ids.specialists.get("leap_specialist").unwrap();
        let emp_buff_id = catalog.ids.buff_id("test_emp_debuff").unwrap();

        let mut layout = catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");

        // 1. Specialist scaling (EMP-immune): 80 * 0.5 = 40 ticks even under EMP.
        layout.blue.officers = vec![spec_id];
        let (spec_loco, _) = locomotion_for_unit_with_events(
            &catalog,
            7,
            "brawler",
            0,
            &[make_span(0, &[0, 4, 4, 4])],
            &[TickSpan { from: 0, to: 10 }],
            &[],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(spec_loco.unwrap().transitions[0].duration, 40);

        // 2. Duplicate worn equipment `[equip_id, equip_id]` stacks multiplicatively
        //    (80 * 0.5 * 0.5 = 20 ticks), AND worn equipment supersedes `tpl_leap_tech`
        //    sharing `scale_half_tpl` (so adding `tech_id` does NOT triple-stack to 10!).
        layout.blue.officers.clear();
        layout.blue.techs = vec![tech_id];
        let (dup_loco, _) = locomotion_for_unit_with_events(
            &catalog,
            7,
            "brawler",
            0,
            &[make_span(0, &[0, 4, 4, 4])],
            &[],
            &[equip_id, equip_id],
            &[],
            &[],
            Some(&layout),
        );
        assert_eq!(
            dup_loco.unwrap().transitions[0].duration,
            20,
            "two worn copies must stack (0.5^2 = 20 ticks) while superseding the shared-template tech"
        );

        // 3. Pre-motion EMP reconciliation against same-tick events (tech only, no equipment):
        //    Base enter = 80 ticks (under EMP), scaled = 40 ticks (without EMP).
        let unit_ref = ObjectRef::new(ObjectKind::Unit, 7);
        let proj_ref = ObjectRef::new(ObjectKind::Projectile, 99);
        let attacker_ref = ObjectRef::new(ObjectKind::Unit, 2);
        let terrain_ref = ObjectRef::new(ObjectKind::Terrain, 5);

        // 3a. EMP hit by projectile on tick 5 (`tech_disabled: 5..=9`, expires on tick 10):
        //     - On tick 5, projectile hit ran AFTER `step_actor_before_buffs(5)` ->
        //       pre-motion EMP at tick 5 is FALSE -> transition starting at tick 5 is scaled (40 ticks)!
        //     - On tick 10, `BuffRemoved { Expired }` ran AFTER `step_actor_before_buffs(10)` ->
        //       pre-motion EMP at tick 10 is TRUE -> transition starting at tick 10 is unscaled (80 ticks)!
        let proj_events = vec![
            TimelineEvent {
                tick: 5,
                ordinal: 0,
                subject: Some(proj_ref),
                source: Some(attacker_ref),
                source_team: Some(1),
                target: Some(unit_ref),
                payload: TimelineEventPayload::Damage {
                    amount: 10,
                    skill_slot: Some(0),
                    splash: None,
                },
            },
            TimelineEvent {
                tick: 5,
                ordinal: 1,
                subject: None,
                source: Some(attacker_ref),
                source_team: Some(1),
                target: Some(unit_ref),
                payload: TimelineEventPayload::BuffApplied {
                    buff_key: Some("test_emp_debuff".to_owned()),
                    buff_id: emp_buff_id,
                    duration: 100,
                },
            },
            TimelineEvent {
                tick: 5,
                ordinal: 2,
                subject: Some(proj_ref),
                source: Some(attacker_ref),
                source_team: Some(1),
                target: Some(unit_ref),
                payload: TimelineEventPayload::ProjectileRemoved {
                    x: 0,
                    y: 0,
                    z: 0,
                    intercepted: false,
                    absorbed_by: None,
                },
            },
            TimelineEvent {
                tick: 10,
                ordinal: 0,
                subject: None,
                source: None,
                source_team: None,
                target: Some(unit_ref),
                payload: TimelineEventPayload::BuffRemoved {
                    buff_key: Some("test_emp_debuff".to_owned()),
                    buff_id: emp_buff_id,
                    reason: mechcore_mcfr::BuffRemovedReason::Expired,
                },
            },
        ];
        // Transition starts at tick 5 (`span.from = 4`, motion `[0, 4, 4, 4]` -> tr_from = 5).
        let (t5_loco, _) = locomotion_for_unit_with_events(
            &catalog,
            7,
            "brawler",
            0,
            &[make_span(4, &[0, 4, 4, 4])],
            &[TickSpan { from: 5, to: 9 }],
            &[],
            &[],
            &proj_events,
            Some(&layout),
        );
        assert_eq!(
            t5_loco.unwrap().transitions[0].duration,
            40,
            "post-motion projectile EMP on tick 5 must not suppress transition started on tick 5"
        );
        // Transition starts at tick 10 (`span.from = 9`, motion `[0, 4, 4, 4]` -> tr_from = 10).
        // Under Q32.32 `LOGIC_DELTA_RAW`, `4.0s` requires 81 ticks (`80 * 0.8 = 64 > 43` eps).
        let (t10_loco, _) = locomotion_for_unit_with_events(
            &catalog,
            7,
            "brawler",
            0,
            &[make_span(9, &[0, 4, 4, 4])],
            &[TickSpan { from: 5, to: 9 }],
            &[],
            &[],
            &proj_events,
            Some(&layout),
        );
        assert_eq!(
            t10_loco.unwrap().transitions[0].duration,
            81,
            "EMP expiring in step_actor_buffs on tick 10 was still active during tick 10 motion"
        );

        // 3b. Terrain EMP on tick 5 (`step_terrains` runs BEFORE all units):
        //     pre-motion EMP at tick 5 is TRUE -> unscaled 81 ticks!
        let terrain_events = vec![TimelineEvent {
            tick: 5,
            ordinal: 0,
            subject: None,
            source: Some(terrain_ref),
            source_team: Some(1),
            target: Some(unit_ref),
            payload: TimelineEventPayload::BuffApplied {
                buff_key: Some("test_emp_debuff".to_owned()),
                buff_id: emp_buff_id,
                duration: 100,
            },
        }];
        let (terrain_loco, _) = locomotion_for_unit_with_events(
            &catalog,
            7,
            "brawler",
            0,
            &[make_span(4, &[0, 4, 4, 4])],
            &[TickSpan { from: 5, to: 9 }],
            &[],
            &[],
            &terrain_events,
            Some(&layout),
        );
        assert_eq!(
            terrain_loco.unwrap().transitions[0].duration,
            81,
            "pre-unit terrain EMP on tick 5 must already be active during tick 5 motion"
        );

        // 3c. Stage-2 direct unit EMP on tick 5 (may occur before OR after unit 7's motion):
        //     Use an `emp_policy: "explicit"` behavior that transitions into `emp_fast`
        //     on `on_emp_disabled` and applies `rate: -0.5` (`20` ticks under EMP vs
        //     `40` ticks without EMP). Thus a 20-tick exit ending into `Stopped` would
        //     be falsely stretched to `40` if the `emp = true` branch were missing!
        let mut explicit_rules = (*test_reference_pack().rules).clone();
        let sb = explicit_rules.units.get_mut("brawler").unwrap();
        let mut explicit_loco = TestMovementSpec::new(4.0, 2.0);
        explicit_loco.exit_start = "land_start";
        explicit_loco.scale_exit_action = Some("scale_land");
        sb.locomotion = Some(explicit_loco.build());
        sb.technologies.insert(
            "emp_fast_land_tech".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "behavior",
                        "emp_policy": "explicit",
                        "initial": "normal",
                        "states": { "normal": {}, "emp_fast": {} },
                        "transitions": [
                            {
                                "from": "normal",
                                "on": "on_emp_disabled",
                                "to": "emp_fast"
                            },
                            {
                                "from": "emp_fast",
                                "on": "on_emp_enabled",
                                "to": "normal"
                            },
                            {
                                "from": "emp_fast",
                                "on": { "machine": "movement", "event": "land_start" },
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": { "rate": -0.5 }
                                }],
                                "to": "emp_fast"
                            }
                        ]
                    }))
                    .unwrap(),
                ],
            },
        );
        sb.technologies.insert(
            "emp_hit_tech".to_owned(),
            TechSpec {
                supply: 100,
                emp_immune: false,
                deferred: false,
                init_order: None,
                effects: vec![
                    serde_json::from_value(serde_json::json!({
                        "type": "buff_trigger",
                        "trigger": "on_hit",
                        "target": "enemies",
                        "buff": {
                            "slug": "test_emp_debuff",
                            "duration": 5.0,
                            "debuff": true,
                            "disable_technology": true
                        }
                    }))
                    .unwrap(),
                ],
            },
        );
        let explicit_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(explicit_rules), None).expect("compiles"),
        );
        let explicit_tech = explicit_catalog
            .ids
            .technology_id("brawler", "emp_fast_land_tech")
            .unwrap();
        let explicit_emp_id = explicit_catalog.ids.buff_id("test_emp_debuff").unwrap();
        let mut explicit_layout = explicit_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse explicit layout");
        explicit_layout.blue.techs = vec![explicit_tech];
        let direct_emp_events = vec![
            TimelineEvent {
                tick: 5,
                ordinal: 0,
                subject: None,
                source: Some(attacker_ref),
                source_team: Some(1),
                target: Some(unit_ref),
                payload: TimelineEventPayload::Damage {
                    amount: 10,
                    skill_slot: Some(0),
                    splash: None,
                },
            },
            TimelineEvent {
                tick: 5,
                ordinal: 1,
                subject: None,
                source: Some(attacker_ref),
                source_team: Some(1),
                target: Some(unit_ref),
                payload: TimelineEventPayload::BuffApplied {
                    buff_key: Some("test_emp_debuff".to_owned()),
                    buff_id: explicit_emp_id,
                    duration: 100,
                },
            },
        ];
        // 20-tick exit ending into `Stopped` (3) succeeds under `emp = true` -> duration 20
        // (would be stretched to 40 if only `emp = false` were considered!).
        let mut exit_20 = vec![1_i64];
        exit_20.extend(std::iter::repeat_n(4_i64, 20));
        exit_20.push(3);
        let (amb_exit_20, _) = locomotion_for_unit_with_events(
            &explicit_catalog,
            7,
            "brawler",
            0,
            &[make_span(4, &exit_20)],
            &[TickSpan { from: 5, to: 10 }],
            &[],
            &[],
            &direct_emp_events,
            Some(&explicit_layout),
        );
        assert_eq!(amb_exit_20.unwrap().transitions[0].duration, 20);

        // 40-tick exit ending into `Stopped` (3) succeeds under `emp = false` -> duration 40!
        let mut exit_40 = vec![1_i64];
        exit_40.extend(std::iter::repeat_n(4_i64, 40));
        exit_40.push(3);
        let (amb_exit_40, _) = locomotion_for_unit_with_events(
            &explicit_catalog,
            7,
            "brawler",
            0,
            &[make_span(4, &exit_40)],
            &[TickSpan { from: 5, to: 10 }],
            &[],
            &[],
            &direct_emp_events,
            Some(&explicit_layout),
        );
        assert_eq!(amb_exit_40.unwrap().transitions[0].duration, 40);

        // 15-tick exit ending into `Stopped` (3) matches NEITHER branch -> cancelled -> 40!
        let mut exit_15 = vec![1_i64];
        exit_15.extend(std::iter::repeat_n(4_i64, 15));
        exit_15.push(3);
        let (amb_exit_15, _) = locomotion_for_unit_with_events(
            &explicit_catalog,
            7,
            "brawler",
            0,
            &[make_span(4, &exit_15)],
            &[TickSpan { from: 5, to: 10 }],
            &[],
            &[],
            &direct_emp_events,
            Some(&explicit_layout),
        );
        assert_eq!(amb_exit_15.unwrap().transitions[0].duration, 40);

        // 3d. Interrupted transition on an ambiguous Stage-2 direct-EMP tick whose
        //     observed length exceeds `emp = false` (`40`) but stays within `emp = true`
        //     (`81`): feasibility proves `emp = true` was active -> projects `81`, NOT `50`!
        let direct_emp_base = vec![
            TimelineEvent {
                tick: 5,
                ordinal: 0,
                subject: None,
                source: Some(attacker_ref),
                source_team: Some(1),
                target: Some(unit_ref),
                payload: TimelineEventPayload::Damage {
                    amount: 10,
                    skill_slot: Some(0),
                    splash: None,
                },
            },
            TimelineEvent {
                tick: 5,
                ordinal: 1,
                subject: None,
                source: Some(attacker_ref),
                source_team: Some(1),
                target: Some(unit_ref),
                payload: TimelineEventPayload::BuffApplied {
                    buff_key: Some("test_emp_debuff".to_owned()),
                    buff_id: emp_buff_id,
                    duration: 100,
                },
            },
        ];
        // Truncated 50-tick enter starting at tick 5 (`emp = false` would finish at 40 < 50;
        // only `emp = true` at 81 is feasible!).
        let mut enter_50 = vec![0_i64];
        enter_50.extend(std::iter::repeat_n(4_i64, 50));
        let (amb_interrupted_50, _) = locomotion_for_unit_with_events(
            &catalog,
            7,
            "brawler",
            0,
            &[make_span(4, &enter_50)],
            &[TickSpan { from: 5, to: 10 }],
            &[],
            &[],
            &direct_emp_base,
            Some(&layout),
        );
        assert_eq!(
            amb_interrupted_50.unwrap().transitions[0].duration,
            81,
            "interrupted transition longer than emp=false duration must select feasible emp=true default"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn timeline_preserves_one_tick_enter_finish_overrides_under_passthrough() {
        use super::{
            CompiledCatalog, LocomotionTransitionKind, TickSpan, Track, UnitSpan,
            locomotion_for_unit_with_events,
        };
        use std::sync::Arc;

        let make_span = |from: u32, motion: &[i64]| UnitSpan {
            from,
            to: from + u32::try_from(motion.len()).unwrap() - 1,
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
            motion: {
                let mut t = Track::default();
                for &v in motion {
                    t.push(v);
                }
                t
            },
            move_speed: Track::default(),
            domain: None,
            visibility: None,
            active: None,
            targetable: None,
            siege_elapsed: None,
        };

        let mut rules = (*test_reference_pack().rules).clone();
        let brawler = rules.units.get_mut("brawler").unwrap();
        let mut dash_pt_spec = TestMovementSpec::new(1.0, 1.0);
        dash_pt_spec.pass_through = true;
        dash_pt_spec.enter_start = "dash_start";
        dash_pt_spec.enter_finish = "dash_finish";
        dash_pt_spec.exit_start = "land_start";
        dash_pt_spec.exit_finish = "land_finish";
        dash_pt_spec.scale_enter_action = Some("scale_dash");
        brawler.locomotion = Some(dash_pt_spec.build());
        // Tech 1: `enter_finish` applies `MotionStop` (`Stopped = 3`).
        brawler.technologies.insert(
            "pin_on_finish".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "ready",
                        "states": {
                            "ready": {},
                            "pinned": {"overlays": [{"type": "motion_stop"}]}
                        },
                        "transitions": [
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_finish"},
                                "to": "pinned"
                            },
                            {
                                "from": "pinned",
                                "on": "on_timer_fired",
                                "to": "ready"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        // Tech 2 (EMP-immune): `enter_finish` applies `MotionStop` even under EMP.
        brawler.technologies.insert(
            "emp_immune_pin_on_finish".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "emp_immune": true,
                    "effects": [{
                        "type": "behavior",
                        "initial": "ready",
                        "states": {
                            "ready": {},
                            "pinned": {"overlays": [{"type": "motion_stop"}]}
                        },
                        "transitions": [
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_finish"},
                                "to": "pinned"
                            },
                            {
                                "from": "pinned",
                                "on": "on_timer_fired",
                                "to": "ready"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        // Tech 3 (deterministic scaler): in `phase1`, `enter_start` scales the
        // 1.0 s (20-tick) base enter by `-0.95` down to 0.05 s (1 tick);
        // `enter_finish` advances `phase1 -> phase2`, where subsequent Enters
        // run unscaled at 20 ticks.
        brawler.technologies.insert(
            "scale_after_first".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "emp_immune": true,
                    "effects": [{
                        "type": "behavior",
                        "initial": "phase1",
                        "states": {"phase1": {}, "phase2": {}},
                        "transitions": [
                            {
                                "from": "phase1",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_dash",
                                    "params": {"rate": -0.95}
                                }],
                                "to": "phase1"
                            },
                            {
                                "from": "phase1",
                                "on": {"machine": "movement", "event": "dash_finish"},
                                "to": "phase2"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );

        let catalog =
            Arc::new(CompiledCatalog::from_rules(Arc::new(rules), None).expect("catalog builds"));
        let pin_tid = catalog
            .ids
            .technology_id("brawler", "pin_on_finish")
            .unwrap();
        let immune_pin_tid = catalog
            .ids
            .technology_id("brawler", "emp_immune_pin_on_finish")
            .unwrap();
        let scale_tid = catalog
            .ids
            .technology_id("brawler", "scale_after_first")
            .unwrap();

        let make_layout = |techs: Vec<i32>| {
            let mut layout = catalog
                .parse_layout_yaml(
                    b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
                )
                .expect("parse layout");
            layout.blue.techs = techs;
            layout
        };

        // 1. Genuine `Idle -> Attacking` pass-through `[0, 4, 2, 2]` followed by
        //    a real 1-tick scaled Enter whose `enter_finish` applies `MotionStop`
        //    `[0, 4, 3, 3]`, then a truncated 5-tick second Enter `[0, 4..4]`:
        //    - Pass-through must be discarded without advancing `scale_after_first`.
        //    - 1-tick Enter `[5..6]` MUST be preserved (duration = 1) AND advance
        //      `scale_after_first` to `phase2` so the truncated Enter projects duration = 20!
        let layout_pin = make_layout(vec![pin_tid, scale_tid]);
        let motion_pin = [0_i64, 4, 2, 2, 0, 4, 3, 3, 0, 4, 4, 4, 4, 4];
        let (loco_pin, _) = locomotion_for_unit_with_events(
            &catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &motion_pin)],
            &[],
            &[],
            &[],
            &[],
            Some(&layout_pin),
        );
        let trs_pin = loco_pin.expect("locomotion projected").transitions;
        assert_eq!(
            trs_pin,
            vec![
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 5,
                    to: 6,
                    duration: 1,
                },
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 9,
                    to: 14,
                    duration: 20,
                },
            ],
            "1-tick Enter interrupted by enter_finish MotionStop must be preserved and advance deterministic callbacks"
        );

        // 2. Under EMP at `tr_to = 2`, EMP-sensitive `pin_on_finish` cannot fire
        //    `enter_finish -> MotionStop`, so `[0, 4, 3, 3]` must NOT be misclassified
        //    as a completed 1-tick Enter and must leave `scale_after_first` in `phase1`
        //    (subsequent truncated Enter stays scaled to 1 tick -> `len.max(1) == 3`).
        let motion_emp = [0_i64, 4, 3, 3, 0, 4, 4, 4];
        let (loco_emp, _) = locomotion_for_unit_with_events(
            &catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &motion_emp)],
            &[TickSpan { from: 1, to: 3 }],
            &[],
            &[],
            &[],
            Some(&layout_pin),
        );
        let trs_emp = loco_emp.expect("locomotion projected").transitions;
        assert_eq!(
            trs_emp,
            vec![LocomotionTransition {
                kind: LocomotionTransitionKind::Enter,
                from: 5,
                to: 8,
                duration: 3,
            }],
            "EMP-disabled enter_finish MotionStop must not advance deterministic state"
        );

        // 3. With EMP-immune `emp_immune_pin_on_finish`, `[0, 4, 3, 3]` under
        //    EMP at `tr_to = 2` STILL fires `enter_finish -> MotionStop`, so
        //    the 1-tick Enter is preserved and advances `scale_after_first` to
        //    `phase2` (subsequent truncated Enter projects duration = 20).
        let layout_immune = make_layout(vec![immune_pin_tid, scale_tid]);
        let (loco_immune, _) = locomotion_for_unit_with_events(
            &catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &motion_emp)],
            &[TickSpan { from: 1, to: 3 }],
            &[],
            &[],
            &[],
            Some(&layout_immune),
        );
        let trs_immune = loco_immune.expect("locomotion projected").transitions;
        assert_eq!(
            trs_immune,
            vec![
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 1,
                    to: 2,
                    duration: 1,
                },
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 5,
                    to: 8,
                    duration: 20,
                },
            ],
            "EMP-immune enter_finish MotionStop under EMP must preserve 1-tick Enter and advance deterministic callbacks"
        );

        // 4. `SetCounterLinear` and `AddCycles` (plus `BehaviorEmpPolicy::Reset`
        //    clearing both `counter` and `cycles`) must track identically to
        //    simulation when projecting interrupted transition durations:
        //    - initial `on_enter` sets `counter = 1 + 0 * 2 = 1`
        //    - Enter #1 (`counter == 1`): scales by `-0.5` (20 -> 10 ticks),
        //      adds `cycles += 1` (`cycles = 1`), sets `counter = 1 + 1 * 2 = 3`
        //    - Enter #2 (`counter == 3` & `cycles == 1`): scales by `-0.75` (20 -> 5 ticks)
        //    - After EMP Reset (`emp_policy = "reset"`), `cycles` and `counter` reset to 0,
        //      and upon EMP release `on_enter` re-runs `SetCounterLinear` -> `counter = 1`
        //      so Enter #3 scales by `-0.5` (10 ticks) again!
        let mut linear_rules = (*test_reference_pack().rules).clone();
        let lb = linear_rules.units.get_mut("brawler").unwrap();
        let mut lb_spec = TestMovementSpec::new(1.0, 1.0);
        lb_spec.enter_start = "dash_start";
        lb_spec.scale_enter_action = Some("scale_dash");
        lb.locomotion = Some(lb_spec.build());
        lb.technologies.insert(
            "linear_cycle_scale".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "emp_policy": "reset",
                        "initial": "ready",
                        "states": {
                            "ready": {
                                "on_enter": [{"kind": "set_counter_linear", "base": 1, "step": 2}]
                            }
                        },
                        "transitions": [
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "guard": {"kind": "counter", "op": "eq", "value": 1},
                                "actions": [
                                    {
                                        "kind": "machine_action",
                                        "machine": "movement",
                                        "action": "scale_dash",
                                        "params": {"rate": -0.5}
                                    },
                                    {"kind": "add_cycles", "by": 1},
                                    {"kind": "set_counter_linear", "base": 1, "step": 2}
                                ],
                                "to": "ready"
                            },
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "guard": {
                                    "kind": "all",
                                    "guards": [
                                        {"kind": "counter", "op": "eq", "value": 3},
                                        {"kind": "cycles", "op": "eq", "value": 1}
                                    ]
                                },
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_dash",
                                    "params": {"rate": -0.75}
                                }],
                                "to": "ready"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let linear_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(linear_rules), None).expect("catalog builds"),
        );
        let linear_tid = linear_catalog
            .ids
            .technology_id("brawler", "linear_cycle_scale")
            .unwrap();
        let mut linear_layout = linear_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");
        linear_layout.blue.techs = vec![linear_tid];
        // Three 2-tick interrupted enters:
        // - tick 1..3: counter=1 -> 10 ticks (advances cycles=1, counter=3)
        // - tick 5..7: counter=3, cycles=1 -> 5 ticks
        // - EMP on ticks 8..9 resets cycles/counter and re-runs `on_enter` on release at tick 10
        // - tick 11..13: counter=1 again -> 10 ticks!
        let linear_motion = [0_i64, 4, 4, 3, 0, 4, 4, 3, 0, 0, 0, 4, 4, 3];
        let (linear_loco, _) = locomotion_for_unit_with_events(
            &linear_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &linear_motion)],
            &[TickSpan { from: 8, to: 9 }],
            &[],
            &[],
            &[],
            Some(&linear_layout),
        );
        let linear_durations: Vec<u32> = linear_loco
            .expect("locomotion projected")
            .transitions
            .iter()
            .map(|t| t.duration)
            .collect();
        assert_eq!(
            linear_durations,
            vec![10, 5, 10],
            "SetCounterLinear, AddCycles, Cycles guard, and EMP Reset must match simulation"
        );

        // 5. An EMP-sensitive tech (`emp_immune: false`) whose behavior uses
        //    `emp_policy: "explicit"` is NOT paused under EMP, so its
        //    `enter_finish -> MotionStop` override must still preserve 1-tick
        //    Enter `[0, 4, 3, 3]` under EMP and advance deterministic callbacks.
        let mut explicit_rules = (*test_reference_pack().rules).clone();
        let eb = explicit_rules.units.get_mut("brawler").unwrap();
        let mut eb_spec = TestMovementSpec::new(1.0, 1.0);
        eb_spec.pass_through = true;
        eb_spec.enter_start = "dash_start";
        eb_spec.enter_finish = "dash_finish";
        eb_spec.scale_enter_action = Some("scale_dash");
        eb.locomotion = Some(eb_spec.build());
        eb.technologies.insert(
            "explicit_pin_on_finish".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "emp_immune": false,
                    "effects": [{
                        "type": "behavior",
                        "emp_policy": "explicit",
                        "initial": "ready",
                        "states": {
                            "ready": {},
                            "pinned": {"overlays": [{"type": "motion_stop"}]}
                        },
                        "transitions": [
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_finish"},
                                "to": "pinned"
                            },
                            {
                                "from": "pinned",
                                "on": "on_timer_fired",
                                "to": "ready"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        eb.technologies.insert(
            "scale_after_first".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "emp_immune": true,
                    "effects": [{
                        "type": "behavior",
                        "initial": "phase1",
                        "states": {"phase1": {}, "phase2": {}},
                        "transitions": [
                            {
                                "from": "phase1",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_dash",
                                    "params": {"rate": -0.95}
                                }],
                                "to": "phase1"
                            },
                            {
                                "from": "phase1",
                                "on": {"machine": "movement", "event": "dash_finish"},
                                "to": "phase2"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let explicit_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(explicit_rules), None).expect("catalog builds"),
        );
        let exp_pin_tid = explicit_catalog
            .ids
            .technology_id("brawler", "explicit_pin_on_finish")
            .unwrap();
        let exp_scale_tid = explicit_catalog
            .ids
            .technology_id("brawler", "scale_after_first")
            .unwrap();
        let mut exp_layout = explicit_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");
        exp_layout.blue.techs = vec![exp_pin_tid, exp_scale_tid];
        let (exp_loco, _) = locomotion_for_unit_with_events(
            &explicit_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &motion_emp)],
            &[TickSpan { from: 1, to: 3 }],
            &[],
            &[],
            &[],
            Some(&exp_layout),
        );
        assert_eq!(
            exp_loco.expect("locomotion projected").transitions,
            vec![
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 1,
                    to: 2,
                    duration: 1,
                },
                LocomotionTransition {
                    kind: LocomotionTransitionKind::Enter,
                    from: 5,
                    to: 8,
                    duration: 20,
                },
            ],
            "emp_policy=explicit enter_finish MotionStop under EMP must preserve 1-tick Enter and advance deterministic state"
        );

        // 6. Uniquely feasible duration for interrupted Enter & Exit under a
        //    non-trackable scaling behavior: two reachable states scale a
        //    20-tick enter/exit to either 5 ticks (`-0.75`) or 10 ticks (`-0.5`),
        //    so `default_ticks = 20` is impossible. An interruption after 7 ticks
        //    uniquely identifies `10` for both Enter and visible Exit!
        let mut feasible_rules = (*test_reference_pack().rules).clone();
        let fb = feasible_rules.units.get_mut("brawler").unwrap();
        let mut fb_spec = TestMovementSpec::new(1.0, 1.0);
        fb_spec.enter_start = "dash_start";
        fb_spec.exit_start = "land_start";
        fb_spec.scale_enter_action = Some("scale_dash");
        fb_spec.scale_exit_action = Some("scale_land");
        fb.locomotion = Some(fb_spec.build());
        fb.technologies.insert(
            "dual_scale".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "fast",
                        "states": {"fast": {}, "medium": {}},
                        "transitions": [
                            {
                                "from": "fast",
                                "on": "on_primary_hit",
                                "to": "medium"
                            },
                            {
                                "from": "fast",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_dash",
                                    "params": {"rate": -0.75}
                                }],
                                "to": "fast"
                            },
                            {
                                "from": "medium",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_dash",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "medium"
                            },
                            {
                                "from": "fast",
                                "on": {"machine": "movement", "event": "land_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": {"rate": -0.75}
                                }],
                                "to": "fast"
                            },
                            {
                                "from": "medium",
                                "on": {"machine": "movement", "event": "land_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "medium"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let feasible_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(feasible_rules), None).expect("catalog builds"),
        );
        let dual_tid = feasible_catalog
            .ids
            .technology_id("brawler", "dual_scale")
            .unwrap();
        let mut feasible_layout = feasible_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");
        feasible_layout.blue.techs = vec![dual_tid];
        // Truncated 7-tick Enter: possible = {5, 10}, unique >= 7 is 10!
        let enter_7 = [0_i64, 4, 4, 4, 4, 4, 4, 4];
        let (f_enter, _) = locomotion_for_unit_with_events(
            &feasible_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &enter_7)],
            &[],
            &[],
            &[],
            &[],
            Some(&feasible_layout),
        );
        assert_eq!(
            f_enter.expect("enter projected").transitions[0].duration,
            10,
            "interrupted 7-tick Enter with possible outcomes {{5, 10}} must resolve to uniquely feasible 10"
        );
        // Truncated 7-tick visible Exit (no reveal observation): possible = {5, 10}, unique >= 7 is 10!
        let exit_7 = [1_i64, 4, 4, 4, 4, 4, 4, 4];
        let (f_exit, _) = locomotion_for_unit_with_events(
            &feasible_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &exit_7)],
            &[],
            &[],
            &[],
            &[],
            Some(&feasible_layout),
        );
        assert_eq!(
            f_exit.expect("exit projected").transitions[0].duration,
            10,
            "interrupted 7-tick Exit without reveal observation and outcomes {{5, 10}} must resolve to uniquely feasible 10"
        );
        // Ambiguous 3-tick Enter & Exit with possible outcomes `{5, 10}` while
        // unscaled `default_ticks = 20` is impossible: must select a feasible
        // outcome (`10`), never impossible `20`!
        let enter_3 = [0_i64, 4, 4, 4];
        let (f_enter_3, _) = locomotion_for_unit_with_events(
            &feasible_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &enter_3)],
            &[],
            &[],
            &[],
            &[],
            Some(&feasible_layout),
        );
        assert_eq!(
            f_enter_3.expect("enter projected").transitions[0].duration,
            10,
            "interrupted 3-tick Enter with feasible outcomes {{5, 10}} must stay within feasible outcomes instead of returning impossible 20"
        );
        let exit_3 = [1_i64, 4, 4, 4];
        let (f_exit_3, _) = locomotion_for_unit_with_events(
            &feasible_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &exit_3)],
            &[],
            &[],
            &[],
            &[],
            Some(&feasible_layout),
        );
        assert_eq!(
            f_exit_3.expect("exit projected").transitions[0].duration,
            10,
            "interrupted 3-tick Exit with feasible outcomes {{5, 10}} must stay within feasible outcomes instead of returning impossible 20"
        );

        // 7. Hidden interrupted Exit without reveal excludes outcomes whose
        //    reveal milestone already elapsed: base exit 20 ticks (`exit_reveal_at`
        //    = 0.5 s = 10 ticks), scaled to `(10, reveal=5)` (`-0.5`) or
        //    `(15, reveal=8)` (`-0.25`). A 7-tick Exit remaining hidden (`vis=3`)
        //    rules out `(10, 5)` because reveal at tick 5 never occurred -> uniquely `15`!
        let mut hidden_rules = (*test_reference_pack().rules).clone();
        let hb = hidden_rules.units.get_mut("brawler").unwrap();
        let mut hb_spec = TestMovementSpec::new(1.0, 1.0);
        hb_spec.visibility = Some(mechcore_modpack::pack_rules::LocomotionVisibility::Hide);
        hb_spec.exit_reveal_at = Some(0.5);
        hb_spec.exit_start = "land_start";
        hb_spec.scale_exit_action = Some("scale_land");
        hb.locomotion = Some(hb_spec.build());
        hb.technologies.insert(
            "dual_hidden_exit".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "fast",
                        "states": {"fast": {}, "slow": {}},
                        "transitions": [
                            {
                                "from": "fast",
                                "on": "on_primary_hit",
                                "to": "slow"
                            },
                            {
                                "from": "fast",
                                "on": {"machine": "movement", "event": "land_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "fast"
                            },
                            {
                                "from": "slow",
                                "on": {"machine": "movement", "event": "land_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_land",
                                    "params": {"rate": -0.25}
                                }],
                                "to": "slow"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let hidden_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(hidden_rules), None).expect("catalog builds"),
        );
        let hidden_tid = hidden_catalog
            .ids
            .technology_id("brawler", "dual_hidden_exit")
            .unwrap();
        let mut hidden_layout = hidden_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");
        hidden_layout.blue.techs = vec![hidden_tid];
        let mut hidden_exit_span = make_span(0, &[1, 4, 4, 4, 4, 4, 4, 4]);
        hidden_exit_span.visibility = Some({
            let mut t = Track::default();
            for _ in 0..8 {
                t.push(3);
            }
            t
        });
        let (h_exit, _) = locomotion_for_unit_with_events(
            &hidden_catalog,
            1,
            "brawler",
            0,
            &[hidden_exit_span],
            &[],
            &[],
            &[],
            &[],
            Some(&hidden_layout),
        );
        assert_eq!(
            h_exit.expect("hidden exit projected").transitions[0].duration,
            15,
            "7-tick hidden Exit without reveal must exclude (10, reveal=5) and resolve uniquely to 15"
        );

        // 8. Deterministic activation hooks (`on_fight_start` for deployed
        //    units, `on_unit_joined` with `from_travel` guard for arriving /
        //    reborn / summoned units) keep state deterministic so an early
        //    interrupted first Enter projects the exact scaled duration (`10`)
        //    instead of falling back to unscaled `20`.
        let mut init_rules = (*test_reference_pack().rules).clone();
        let ib = init_rules.units.get_mut("brawler").unwrap();
        let mut init_spec = TestMovementSpec::new(1.0, 1.0);
        init_spec.enter_start = "dash_start";
        init_spec.scale_enter_action = Some("scale_dash");
        ib.locomotion = Some(init_spec.build());
        ib.technologies.insert(
            "fight_start_scale".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "init",
                        "states": {"init": {}, "ready": {}},
                        "transitions": [
                            {
                                "from": "init",
                                "on": "on_fight_start",
                                "to": "ready"
                            },
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_dash",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "ready"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        ib.technologies.insert(
            "travel_join_scale".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "init",
                        "states": {"init": {}, "ready": {}},
                        "transitions": [
                            {
                                "from": "init",
                                "on": "on_unit_joined",
                                "guard": {"kind": "from_travel"},
                                "to": "ready"
                            },
                            {
                                "from": "ready",
                                "on": {"machine": "movement", "event": "dash_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_dash",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "ready"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let init_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(init_rules), None).expect("catalog builds"),
        );
        let fight_start_tid = init_catalog
            .ids
            .technology_id("brawler", "fight_start_scale")
            .unwrap();
        let travel_join_tid = init_catalog
            .ids
            .technology_id("brawler", "travel_join_scale")
            .unwrap();
        let mut init_layout = init_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");
        // 8a. Deployed unit (`from == 0`, `active == None`) fires `on_fight_start` ->
        //     4-tick interrupted Enter projects `10` (not `20`).
        init_layout.blue.techs = vec![fight_start_tid];
        let (fs_deployed, _) = locomotion_for_unit_with_events(
            &init_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &[0, 4, 4, 4, 4])],
            &[],
            &[],
            &[],
            &[],
            Some(&init_layout),
        );
        assert_eq!(
            fs_deployed.expect("deployed enter projected").transitions[0].duration,
            10,
            "deployed unit on_fight_start transition must be tracked deterministically"
        );
        // 8b. Mid-battle spawned unit (`from == 10`) does NOT fire `on_fight_start` ->
        //     remains in `init` and projects unscaled `20`.
        let (fs_spawned, _) = locomotion_for_unit_with_events(
            &init_catalog,
            1,
            "brawler",
            0,
            &[make_span(10, &[0, 4, 4, 4, 4])],
            &[],
            &[],
            &[],
            &[],
            Some(&init_layout),
        );
        assert_eq!(
            fs_spawned.expect("spawned enter projected").transitions[0].duration,
            20,
            "mid-battle spawned unit must not fire on_fight_start"
        );
        // 8c. Travelling unit (`from == 0`, `active = [0, 0, 1, 1, 1, 1, 1]`) fires
        //     `on_unit_joined` with `from_travel = true` upon arrival -> projects `10`!
        init_layout.blue.techs = vec![travel_join_tid];
        let mut travel_span = make_span(0, &[0, 0, 0, 4, 4, 4, 4]);
        travel_span.active = Some({
            let mut t = Track::default();
            for v in [0, 0, 1, 1, 1, 1, 1] {
                t.push(v);
            }
            t
        });
        let (tj_arrived, _) = locomotion_for_unit_with_events(
            &init_catalog,
            1,
            "brawler",
            0,
            &[travel_span],
            &[],
            &[],
            &[],
            &[],
            Some(&init_layout),
        );
        assert_eq!(
            tj_arrived.expect("arrived enter projected").transitions[0].duration,
            10,
            "travelling unit on_unit_joined(from_travel=true) must be tracked deterministically"
        );

        // 9. `CompiledGuard::OddTick` evaluates deterministically against the
        //    transition start tick: an enter halved on odd ticks interrupted
        //    after 3 ticks projects `10` on odd start tick `1` and `20` on
        //    even start tick `2`.
        let mut odd_rules = (*test_reference_pack().rules).clone();
        let ob = odd_rules.units.get_mut("brawler").unwrap();
        let mut ob_spec = TestMovementSpec::new(1.0, 1.0);
        ob_spec.enter_start = "dash_start";
        ob_spec.scale_enter_action = Some("scale_dash");
        ob.locomotion = Some(ob_spec.build());
        ob.technologies.insert(
            "odd_tick_scale".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "ready",
                        "states": {"ready": {}},
                        "transitions": [{
                            "from": "ready",
                            "on": {"machine": "movement", "event": "dash_start"},
                            "guard": {"kind": "odd_tick"},
                            "actions": [{
                                "kind": "machine_action",
                                "machine": "movement",
                                "action": "scale_dash",
                                "params": {"rate": -0.5}
                            }],
                            "to": "ready"
                        }]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let odd_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(odd_rules), None).expect("catalog builds"),
        );
        let odd_tid = odd_catalog
            .ids
            .technology_id("brawler", "odd_tick_scale")
            .unwrap();
        let mut odd_layout = odd_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");
        odd_layout.blue.techs = vec![odd_tid];
        // Odd start tick `1` (`[0, 4, 4, 4]`): halved to 10 ticks!
        let (odd_res, _) = locomotion_for_unit_with_events(
            &odd_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &[0, 4, 4, 4])],
            &[],
            &[],
            &[],
            &[],
            Some(&odd_layout),
        );
        assert_eq!(
            odd_res.expect("odd tick enter projected").transitions[0].duration,
            10,
            "odd-tick guarded enter starting on odd tick 1 must project scaled 10 ticks"
        );
        // Even start tick `2` (`[0, 0, 4, 4, 4]`): unscaled 20 ticks!
        let (even_res, _) = locomotion_for_unit_with_events(
            &odd_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &[0, 0, 4, 4, 4])],
            &[],
            &[],
            &[],
            &[],
            Some(&odd_layout),
        );
        assert_eq!(
            even_res.expect("even tick enter projected").transitions[0].duration,
            20,
            "odd-tick guarded enter starting on even tick 2 must project unscaled 20 ticks"
        );

        // 10. Asymmetric immediate-exit movement machine where a scaling tech
        //     subscribes to the immediate `leave_moving` event (`dash_end`) must
        //     NOT desynchronize `DeterministicScaleBehavior` (invisible 0-tick
        //     exit transitions cannot be observed on the motion track, so it
        //     falls back safely to static duration projection).
        let mut asym_rules = (*test_reference_pack().rules).clone();
        let ab = asym_rules.units.get_mut("brawler").unwrap();
        ab.locomotion = Some(
            serde_json::from_str(
                r#"{
                    "initial": "ready",
                    "states": {
                        "ready": {},
                        "charging": {
                            "phase": "transitioning",
                            "on_enter": [
                                {"kind": "start_timer", "duration": 1.0},
                                {"kind": "emit_event", "event": "charge_start"}
                            ]
                        },
                        "dashing": {"phase": "active"}
                    },
                    "transitions": [
                        {"from": "ready", "on": "enter_moving", "to": "charging"},
                        {"from": "charging", "on": "timer_complete", "to": "dashing"},
                        {"from": "dashing", "on": "leave_moving", "actions": [{"kind": "emit_event", "event": "dash_end"}], "to": "ready"}
                    ],
                    "exposed_actions": {
                        "scale_charge": {"op": "scale_active_timer", "allowed_on_event": "charge_start"}
                    }
                }"#,
            )
            .unwrap(),
        );
        ab.technologies.insert(
            "after_dash_unboost".to_owned(),
            serde_json::from_str(
                r#"{
                    "supply": 100,
                    "effects": [{
                        "type": "behavior",
                        "initial": "armed",
                        "states": {"armed": {}, "idle": {}},
                        "transitions": [
                            {
                                "from": "armed",
                                "on": {"machine": "movement", "event": "charge_start"},
                                "actions": [{
                                    "kind": "machine_action",
                                    "machine": "movement",
                                    "action": "scale_charge",
                                    "params": {"rate": -0.5}
                                }],
                                "to": "armed"
                            },
                            {
                                "from": "armed",
                                "on": {"machine": "movement", "event": "dash_end"},
                                "to": "idle"
                            }
                        ]
                    }]
                }"#,
            )
            .unwrap(),
        );
        let asym_catalog = Arc::new(
            CompiledCatalog::from_rules(Arc::new(asym_rules), None).expect("catalog builds"),
        );
        let asym_tid = asym_catalog
            .ids
            .technology_id("brawler", "after_dash_unboost")
            .unwrap();
        let mut asym_layout = asym_catalog
            .parse_layout_yaml(
                b"kind: layout\nround: 1\nblue:\n  units: [{name: brawler, index: 0, position: {x: 5, y: -55}}]\nred:\n  units: [{name: guardian, index: 0, position: {x: 0, y: -50}}]\n",
            )
            .expect("parse layout");
        asym_layout.blue.techs = vec![asym_tid];
        // Motion shows Enter (10 ticks) -> Moving -> Attacking (0-tick immediate exit)
        // -> second Enter interrupted after 12 ticks (> 10). If `DeterministicScaleBehavior`
        // wrongly tracked `dash_end`, it would miss the 0-tick exit, stay in `armed` (10),
        // and clamp the second enter to `12`; with `Static` fallback it recognizes 20 as the
        // only feasible outcome >= 12.
        let mut motion = vec![0];
        motion.extend(std::iter::repeat_n(4, 10));
        motion.extend([1, 1, 2, 0]);
        motion.extend(std::iter::repeat_n(4, 12));
        let (asym_res, _) = locomotion_for_unit_with_events(
            &asym_catalog,
            1,
            "brawler",
            0,
            &[make_span(0, &motion)],
            &[],
            &[],
            &[],
            &[],
            Some(&asym_layout),
        );
        let asym_loco = asym_res.expect("asymmetric machine projected");
        assert_eq!(asym_loco.transitions.len(), 2);
        assert_eq!(asym_loco.transitions[0].duration, 10);
        assert_eq!(
            asym_loco.transitions[1].duration, 20,
            "Static fallback must project 20 (not desynced 12) after unobservable 0-tick exit"
        );
    }
}
